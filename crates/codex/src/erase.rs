//! Codex is the only writer of its databases. It gets a private home with
//! the files of one session, since its own rollout search can match other ids.

mod program;
mod server;

use std::collections::HashMap;
use std::collections::HashSet;
use std::env;
use std::fs::File;
use std::fs::TryLockError;
use std::fs::{self};
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;
use std::time::Instant;

use anyhow::ensure;
use hh_core::Context;
use hh_core::Eraser;
use hh_core::Result;
use hh_core::Traces;
use rusqlite::Connection;
use rusqlite::OpenFlags;
use rusqlite::backup::Backup;
use rusqlite::backup::StepResult;
use uuid::Uuid;

use self::server::Server;
use crate::discovery;

pub(super) fn traces(home: &Path) -> Result<Traces> {
    if external_databases(home, env::var("CODEX_SQLITE_HOME").ok().as_deref())? {
        return Ok(Traces::OutOfReach);
    }
    let Some(state) = discovery::state_path(home)? else {
        return Ok(Traces::None);
    };
    let Some(program) = program::find() else {
        return Ok(Traces::OutOfReach);
    };
    ensure!(
        state.ends_with("state_5.sqlite"),
        "unsupported Codex state database, update Codex and Harness History"
    );
    Ok(Traces::Erasable(Box::new(Batch {
        databases: std::path::absolute(home)?,
        program: Some(program),
        server: None,
    })))
}

// Config paths are relative to config.toml. An environment path is relative
// to the working directory. Never give the server a separate database home.
fn external_databases(home: &Path, sqlite_home: Option<&str>) -> Result<bool> {
    let local = |path: &Path| {
        path == home
            || matches!((path.canonicalize(), home.canonicalize()), (Ok(p), Ok(h)) if p == h)
    };
    if let Some(dir) = sqlite_home.map(str::trim)
        && !dir.is_empty()
        && !local(Path::new(dir))
    {
        return Ok(true);
    }
    let config = match fs::read_to_string(home.join("config.toml")) {
        Ok(config) => config,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e.into()),
    };
    for line in config.trim_start_matches('\u{feff}').lines().map(str::trim) {
        if line.starts_with('[') {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        if !matches!(
            key.trim().trim_matches(['"', '\'']),
            "sqlite_home" | "log_dir"
        ) {
            continue;
        }
        let value = value.trim();
        let path = if let Some(raw) = value.strip_prefix('\'') {
            raw.split_once('\'').map(|(path, _)| path.to_owned())
        } else {
            serde_json::Deserializer::from_str(value)
                .into_iter::<String>()
                .next()
                .and_then(Result::ok)
        };
        if !path.is_some_and(|path| !path.is_empty() && local(&home.join(path))) {
            return Ok(true);
        }
    }
    Ok(false)
}

// A fresh server would rebuild a damaged database or finish an incomplete
// scan from just the files in the private home. Include committed WAL changes.
fn ready(home: &Path) -> Result<Connection> {
    let state = home.join("state_5.sqlite");
    ensure!(
        state.symlink_metadata()?.is_file(),
        "unexpected Codex state database"
    );
    let db = Connection::open_with_flags(state, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    // SQLite skips CHECK constraints on a read-only connection. Check a
    // snapshot so a violation Codex would treat as corruption is visible.
    let mut snapshot = Connection::open_in_memory()?;
    let copied = Backup::new(&db, &mut snapshot)?.step(-1)?;
    ensure!(
        matches!(copied, StepResult::Done),
        "Codex is busy, try again"
    );
    let check: String = snapshot.query_row("PRAGMA quick_check(1)", [], |row| row.get(0))?;
    ensure!(
        check == "ok",
        "the Codex state database is damaged, open Codex to repair it"
    );
    let complete: bool = db
        .query_row(
            "SELECT status = 'complete' FROM backfill_state WHERE id = 1",
            [],
            |row| row.get(0),
        )
        .context("cannot check whether Codex has finished indexing sessions")?;
    ensure!(complete, "Codex is still indexing sessions");
    Ok(db)
}

struct Batch {
    databases: PathBuf,
    program: Option<PathBuf>,
    server: Option<(Server, Connection)>,
}

impl Eraser for Batch {
    fn erase(&mut self, home: &Path, threads: &[&str]) -> Result<()> {
        ensure!(!threads.is_empty(), "missing Codex thread");
        let ids = partitions(home, threads)?;
        if let Some(program) = self.program.take() {
            let db = ready(&self.databases)?;
            self.server = Some((Server::start(&program, home, &self.databases)?, db));
        }
        let (server, db) = self.server.as_mut().context("Codex failed to start")?;
        ensure!(
            discovery::state_path(&self.databases)? == Some(self.databases.join("state_5.sqlite")),
            "the Codex state database changed, open Codex and try again"
        );
        let _locks = idle(&self.databases, threads)?;
        let mut query = db.prepare("SELECT 1 FROM threads WHERE id = ?")?;
        for id in &ids {
            ensure!(
                threads.contains(&id.as_str()) || !query.exists([id])?,
                "a rollout id belongs to another Codex session"
            );
        }
        for id in roots(db, home, threads)? {
            ensure!(
                !discovery::rollout_ids(&self.databases)?
                    .any(|(thread, rollout)| ids.contains(&thread) || ids.contains(&rollout)),
                "a rollout of this session is back in the Codex home"
            );
            server.delete(id)?;
        }
        for id in threads {
            ensure!(
                !query.exists([id])?,
                "Codex did not delete the entire session"
            );
        }
        Ok(())
    }
}

// History partitions are keyed by rollout id. A segment can have an id
// different from that of the thread whose metadata Codex deletes.
fn partitions(home: &Path, threads: &[&str]) -> Result<HashSet<String>> {
    let mut ids: HashSet<_> = threads.iter().map(|id| id.to_string()).collect();
    for (thread, rollout) in discovery::rollout_ids(home)? {
        ensure!(
            threads.contains(&thread.as_str()),
            "unexpected Codex rollout"
        );
        ids.insert(rollout);
    }
    for id in &ids {
        ensure!(
            Uuid::try_parse(id).is_ok_and(|uuid| uuid.to_string() == *id),
            "invalid Codex thread or rollout id"
        );
    }
    Ok(ids)
}

// Only hold coordination while opening the thread locks. Codex needs it
// exclusively to publish compressed rollouts, even for unrelated sessions.
fn idle(home: &Path, threads: &[&str]) -> Result<Vec<File>> {
    let mut locks = Vec::new();
    let folder = home.join("thread-writer-locks");
    let _coordination = lock(folder.join(".coordination.lock"), Duration::from_secs(2))?;
    for id in threads {
        if let Some(file) = lock(folder.join(format!("{id}.lock")), Duration::ZERO)? {
            locks.push(file);
        }
    }
    Ok(locks)
}

fn lock(path: PathBuf, wait: Duration) -> Result<Option<File>> {
    let file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let deadline = Instant::now() + wait;
    loop {
        match file.try_lock_shared() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(25));
            }
            Err(TryLockError::WouldBlock) => anyhow::bail!("Codex is using the session"),
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

// One request per connected subtree. When an edge is missing the detached
// agent can still read a parent's rollout, so delete readers first.
fn roots<'a>(db: &Connection, home: &Path, threads: &[&'a str]) -> Result<Vec<&'a str>> {
    let mut parents = HashMap::new();
    let mut query =
        db.prepare("SELECT child_thread_id FROM thread_spawn_edges WHERE parent_thread_id = ?")?;
    let mut attached = db
        .prepare("SELECT * FROM threads")?
        .column_names()
        .contains(&"attached_thread_parent_id")
        .then(|| db.prepare("SELECT id FROM threads WHERE attached_thread_parent_id = ?"))
        .transpose()?;
    for &id in threads {
        if let Some(attached) = &mut attached {
            let mut rows = attached.query([id])?;
            while let Some(row) = rows.next()? {
                let child: String = row.get(0)?;
                ensure!(
                    threads.contains(&child.as_str()),
                    "another Codex session is attached to this one, delete it first"
                );
            }
        }
        let mut rows = query.query([id])?;
        while let Some(row) = rows.next()? {
            let child: String = row.get(0)?;
            ensure!(
                threads.contains(&child.as_str()),
                "Codex would also delete a thread outside this session"
            );
            parents.insert(child, id);
        }
    }
    let mut pending = Vec::new();
    let mut groups = HashMap::new();
    for &id in threads {
        let mut root = id;
        let mut depth = 0;
        while let Some(parent) = parents.get(root) {
            depth += 1;
            ensure!(depth < threads.len(), "cycle in Codex thread ancestry");
            root = parent;
        }
        groups.insert(id, root);
        if root == id {
            pending.push(id);
        }
    }
    if pending.len() == 1 {
        return Ok(pending);
    }
    let mut links = Vec::new();
    for (reader, base) in discovery::history_links(home)? {
        let reader = groups
            .get(reader.as_str())
            .context("unknown Codex reader")?;
        let base = groups.get(base.as_str()).context("unknown Codex base")?;
        if reader != base {
            links.push((*reader, *base));
        }
    }
    let mut order = Vec::new();
    while !pending.is_empty() {
        let next = pending
            .iter()
            .position(|id| !links.iter().any(|(_, base)| base == id))
            .context("cycle in Codex rollout references")?;
        let id = pending.remove(next);
        links.retain(|(reader, _)| *reader != id);
        order.push(id);
    }
    Ok(order)
}

#[test]
fn a_detached_agent_can_read_another_subtrees_segment() {
    use serde_json::json;

    let db = Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE threads(id TEXT);
         CREATE TABLE thread_spawn_edges(parent_thread_id TEXT, child_thread_id TEXT);
         INSERT INTO thread_spawn_edges VALUES ('main','agent');",
    )
    .unwrap();
    let home = tempfile::tempdir().unwrap();
    let dir = home.path().join("sessions");
    fs::create_dir(&dir).unwrap();
    for (name, id, base) in [
        ("agent_segment", "agent", "main"),
        ("reader", "reader", "segment"),
    ] {
        let meta = json!({"id":id,"history_base":{"thread_id":base,"end_byte_offset":1}});
        fs::write(dir.join(format!("rollout-{name}.jsonl")), meta.to_string()).unwrap();
    }
    let threads = ["main", "agent", "reader"];
    assert_eq!(
        roots(&db, home.path(), &threads).unwrap(),
        ["reader", "main"]
    );
    db.execute("INSERT INTO thread_spawn_edges VALUES ('agent','main')", [])
        .unwrap();
    assert!(roots(&db, home.path(), &threads).is_err());
}

#[test]
fn every_writer_must_be_idle() {
    let home = tempfile::tempdir().unwrap();
    let folder = home.path().join("thread-writer-locks");
    fs::create_dir(&folder).unwrap();
    let writer = File::create(folder.join("agent.lock")).unwrap();
    writer.lock().unwrap();
    assert!(idle(home.path(), &["main", "agent"]).is_err());
    drop(writer);
    let path = folder.join(".coordination.lock");
    let coordination = File::create(&path).unwrap();
    coordination.lock().unwrap();
    let unlock = thread::spawn(move || {
        thread::sleep(Duration::from_millis(100));
        drop(coordination);
    });
    let _locks = idle(home.path(), &["main", "agent"]).unwrap();
    unlock.join().unwrap();
    File::open(path).unwrap().try_lock().unwrap();
    assert!(matches!(
        File::open(folder.join("agent.lock")).unwrap().try_lock(),
        Err(TryLockError::WouldBlock)
    ));
}

#[test]
fn separate_database_and_log_directories_are_out_of_reach() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    assert!(external_databases(home, Some("elsewhere")).unwrap());
    let config = home.join("config.toml");
    fs::write(&config, "  log_dir = 'logs' # elsewhere").unwrap();
    assert!(external_databases(home, None).unwrap());
    fs::write(
        &config,
        format!(
            "sqlite_home = {} # home\nlog_dir = '.'\n[other]\nlog_dir = 'logs'",
            serde_json::to_string(home).unwrap()
        ),
    )
    .unwrap();
    assert!(!external_databases(home, home.to_str()).unwrap());
}

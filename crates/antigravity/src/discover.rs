//! Discovering Antigravity conversations, sub agents, live state, and owned
//! files.

use std::collections::HashMap;
use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::time::UNIX_EPOCH;

use anyhow::Context;
use anyhow::ensure;
use hh_core::Agent;
use hh_core::Millis;
use hh_core::Result;
use hh_core::Source;
use hh_core::disk;
use hh_core::process;
use rayon::prelude::*;
use serde::Deserialize;

use crate::db;
use crate::proto;

/// Whether a conversation id is safe to join onto subdirectories of `home`.
pub fn is_safe_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 128
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Sidecar files that SQLite and Antigravity keep next to
/// `conversations/<id>.db`.
const DB_SUFFIXES: [&str; 5] = [".db", ".db-wal", ".db-shm", ".db-journal", ".meta"];

/// List all conversation ids present under `conversations/*.db`.
fn conversation_ids(home: &Path, strict: bool) -> Result<Vec<String>> {
    let entries = disk::entries(&home.join("conversations"))?;
    let mut ids: Vec<String> = Vec::new();
    for entry in entries {
        let file_type = match entry.file_type() {
            Ok(ft) => ft,
            Err(err) if strict => return Err(err.into()),
            Err(_) => continue,
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if path.extension() != Some(OsStr::new("db")) {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(OsStr::to_str) else {
            continue;
        };
        if is_safe_id(stem) {
            ids.push(stem.to_owned());
        }
    }
    ids.sort();
    ids.dedup();
    Ok(ids)
}

/// Parent links discovered from one conversation's session-owned files.
struct ThreadLinks {
    id: String,
    children: Vec<(String, Agent)>,
    root_hint: Option<String>,
}

fn read_thread_links(home: &Path, id: &str, strict: bool) -> Result<ThreadLinks> {
    let mut children = Vec::new();
    collect_subagents(home, id, &mut children, strict)?;
    collect_swarm_members(home, id, &mut children, strict)?;
    let db_path = home.join("conversations").join(format!("{id}.db"));
    let meta = if strict {
        db::read_meta_strict(&db_path)?
    } else {
        db::read_meta(&db_path)
    };
    for child in meta.invoke_children {
        if is_safe_id(&child.conversation_id) && child.conversation_id != *id {
            children.push((
                child.conversation_id,
                Agent {
                    kind: child.role,
                    task: child.prompt.map(|p| hh_core::text::one_line(&p, 120)),
                },
            ));
        }
    }
    Ok(ThreadLinks {
        id: id.to_owned(),
        children,
        root_hint: meta.root_cascade_id.filter(|r| is_safe_id(r) && r != id),
    })
}

fn build_parent_map(
    links: &[ThreadLinks],
    present: &HashSet<String>,
    summaries: &HashMap<String, db::SummaryRow>,
) -> HashMap<String, (String, Agent)> {
    let mut parent_of: HashMap<String, (String, Agent)> = HashMap::new();
    for item in links {
        for (child_id, agent) in &item.children {
            if present.contains(child_id) && child_id != &item.id {
                parent_of
                    .entry(child_id.clone())
                    .and_modify(|(_, existing)| {
                        if existing.kind.is_none() {
                            existing.kind = agent.kind.clone();
                        }
                        if existing.task.is_none() {
                            existing.task = agent.task.clone();
                        }
                    })
                    .or_insert_with(|| (item.id.clone(), agent.clone()));
            }
        }
    }
    for item in links {
        if !parent_of.contains_key(&item.id)
            && let Some(root) = &item.root_hint
            && present.contains(root)
        {
            let kind = summaries.get(&item.id).and_then(|s| s.agent_name.clone());
            parent_of.insert(item.id.clone(), (root.clone(), Agent { kind, task: None }));
        }
    }
    parent_of
}

/// List all conversations on disk, linking sub agents and swarm workers from
/// session-owned files so discovery produces the same graph after unpacking a
/// pack into an empty home.
pub fn sources(home: &Path) -> Result<Vec<Source>> {
    let ids = conversation_ids(home, false)?;
    if ids.is_empty() {
        return Ok(Vec::new());
    }

    let (active_seeds, live_summaries) = live_seeds(home).unwrap_or_default();
    let summaries = if live_summaries.is_empty() {
        db::read_summaries(home, false).unwrap_or_default()
    } else {
        live_summaries
    };

    struct Discovered {
        source: Source,
        links: ThreadLinks,
    }

    let discovered: Vec<Discovered> = ids
        .par_iter()
        .filter_map(|id| {
            let path = thread_path(home, id)?;
            let (bytes, modified) = thread_stamp(home, id, &path).ok()?;
            let ann = read_annotation(home, id);
            let summary_title = summaries.get(id).and_then(|s| s.title.clone());
            let links = read_thread_links(home, id, false).ok()?;
            let source = Source {
                id: id.clone(),
                session: id.clone(),
                parent: None,
                base: None,
                path,
                bytes,
                modified,
                title: ann.title.or(summary_title),
                agent: None,
                live: false,
                archived: ann.archived,
            };
            Some(Discovered { source, links })
        })
        .collect();

    let present: HashSet<String> = discovered.iter().map(|d| d.source.id.clone()).collect();
    let links: Vec<ThreadLinks> = discovered
        .iter()
        .map(|d| ThreadLinks {
            id: d.links.id.clone(),
            children: d.links.children.clone(),
            root_hint: d.links.root_hint.clone(),
        })
        .collect();
    let parent_of = build_parent_map(&links, &present, &summaries);
    let live = propagate_live(active_seeds, &summaries, &parent_of);

    let mut out = Vec::with_capacity(discovered.len());
    for mut item in discovered {
        if let Some((parent, agent)) = parent_of.get(&item.source.id) {
            let root = resolve_root(&item.source.id, &parent_of);
            if root != item.source.id {
                item.source.parent = Some(parent.clone());
                item.source.session = root;
                item.source.agent = Some(agent.clone());
            }
        }
        item.source.live = live.contains(&item.source.session) || live.contains(&item.source.id);
        out.push(item.source);
    }
    Ok(out)
}

/// Walk parent links with cycle protection to find the root session id.
fn resolve_root(id: &str, parent_of: &HashMap<String, (String, Agent)>) -> String {
    let mut cur = id;
    let mut seen = HashSet::new();
    seen.insert(cur);
    while let Some((parent, _)) = parent_of.get(cur) {
        if !seen.insert(parent.as_str()) {
            return id.to_owned();
        }
        cur = parent.as_str();
    }
    cur.to_owned()
}

/// Sessions that an active Antigravity language server is currently running.
/// Fails closed if a daemon marker or the summary database cannot be read while
/// a server is alive, and propagates live state from running sub agents up to
/// their root session through both summary links and session-owned links.
pub fn live_sessions(home: &Path) -> Result<HashSet<String>> {
    let (seeds, summaries) = live_seeds(home)?;
    if seeds.is_empty() {
        return Ok(seeds);
    }
    let ids = conversation_ids(home, true)?;
    let present: HashSet<String> = ids.iter().cloned().collect();
    let links: Vec<ThreadLinks> = ids
        .par_iter()
        .map(|id| read_thread_links(home, id, true))
        .collect::<Result<_>>()?;
    let owned_parents = build_parent_map(&links, &present, &summaries);
    Ok(propagate_live(seeds, &summaries, &owned_parents))
}

/// Directly active conversation ids from `conversation_summaries.db` when a
/// daemon process is alive.
fn live_seeds(home: &Path) -> Result<(HashSet<String>, HashMap<String, db::SummaryRow>)> {
    #[derive(Deserialize)]
    struct Daemon {
        pid: u32,
    }
    let mut has_live_daemon = false;
    for entry in disk::entries(&home.join("daemon"))? {
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        let bytes = fs::read(&path)?;
        let daemon: Daemon = serde_json::from_slice(&bytes).map_err(|error| {
            anyhow::anyhow!(
                "cannot read Antigravity daemon marker {}: {error}",
                path.display()
            )
        })?;
        if process::is_alive(daemon.pid) {
            has_live_daemon = true;
        }
    }
    if !has_live_daemon {
        return Ok((HashSet::new(), HashMap::new()));
    }
    let summaries = db::read_summaries(home, true)?;
    let mut active = HashSet::new();
    for (id, row) in &summaries {
        if row.not_fully_idle || (!row.status.is_empty() && row.status != "CASCADE_RUN_STATUS_IDLE")
        {
            active.insert(id.clone());
        }
    }
    Ok((active, summaries))
}

fn propagate_live(
    seeds: HashSet<String>,
    summaries: &HashMap<String, db::SummaryRow>,
    owned_parents: &HashMap<String, (String, Agent)>,
) -> HashSet<String> {
    let mut live = HashSet::new();
    for seed in seeds {
        let mut stack = vec![seed];
        let mut visited = HashSet::new();
        while let Some(cur) = stack.pop() {
            if !visited.insert(cur.clone()) {
                continue;
            }
            live.insert(cur.clone());
            if let Some(parent) = summaries.get(&cur).and_then(|row| row.parent_id.as_ref()) {
                stack.push(parent.clone());
            }
            if let Some((parent, _)) = owned_parents.get(&cur) {
                stack.push(parent.clone());
            }
        }
    }
    live
}

/// All files and directories owned by a session, relative to `home`.
pub fn footprint(home: &Path, sources: &[&Source]) -> Result<Vec<PathBuf>> {
    let mut paths = Vec::new();
    let mut seen = HashSet::new();
    let mut push_if_present = |rel: PathBuf| -> Result<()> {
        match fs::symlink_metadata(home.join(&rel)) {
            Ok(_) => {
                if seen.insert(rel.clone()) {
                    paths.push(rel);
                }
                Ok(())
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(err.into()),
        }
    };
    for source in sources {
        ensure!(
            is_safe_id(&source.id),
            "invalid Antigravity id {}",
            source.id
        );
        for suffix in DB_SUFFIXES {
            push_if_present(PathBuf::from("conversations").join(format!("{}{suffix}", source.id)))?;
        }
        push_if_present(PathBuf::from("brain").join(&source.id))?;
        push_if_present(PathBuf::from("annotations").join(format!("{}.pbtxt", source.id)))?;
    }
    paths.sort();
    Ok(paths)
}

/// Prefer `transcript_full.jsonl`, then `transcript.jsonl`, then the canonical
/// SQLite conversation database.
pub fn thread_path(home: &Path, id: &str) -> Option<PathBuf> {
    let logs = home
        .join("brain")
        .join(id)
        .join(".system_generated")
        .join("logs");
    for name in ["transcript_full.jsonl", "transcript.jsonl"] {
        let candidate = logs.join(name);
        if fs::symlink_metadata(&candidate).is_ok_and(|m| m.is_file()) {
            return Some(candidate);
        }
    }
    let db_path = home.join("conversations").join(format!("{id}.db"));
    fs::symlink_metadata(&db_path)
        .is_ok_and(|m| m.is_file())
        .then_some(db_path)
}

/// Combined `(bytes, modified)` stamp covering `path`, `conversations/<id>.db`,
/// and `conversations/<id>.db-wal` so WAL writes and checkpoints invalidate
/// both the index and opened-thread caches.
pub fn thread_stamp(home: &Path, id: &str, path: &Path) -> Result<(u64, Millis)> {
    let (mut bytes, mut modified) = file_stamp(path)?;
    let db_path = home.join("conversations").join(format!("{id}.db"));
    if path != db_path
        && let Ok((db_bytes, db_mod)) = file_stamp(&db_path)
    {
        bytes = bytes.saturating_add(db_bytes);
        modified = modified.max(db_mod);
    }
    let wal_path = home.join("conversations").join(format!("{id}.db-wal"));
    if let Ok((wal_bytes, wal_mod)) = file_stamp(&wal_path) {
        bytes = bytes.saturating_add(wal_bytes);
        modified = modified.max(wal_mod);
    }
    Ok((bytes, modified))
}

fn file_stamp(path: &Path) -> Result<(u64, Millis)> {
    let metadata = fs::metadata(path)?;
    ensure!(metadata.is_file(), "{} is not a file", path.display());
    let modified = metadata
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_millis() as Millis);
    Ok((metadata.len(), modified))
}

fn read_annotation(home: &Path, id: &str) -> proto::Annotation {
    let path = home.join("annotations").join(format!("{id}.pbtxt"));
    fs::read_to_string(path)
        .map(|text| proto::parse_annotation(&text))
        .unwrap_or_default()
}

fn collect_subagents(
    home: &Path,
    parent_id: &str,
    out: &mut Vec<(String, Agent)>,
    strict: bool,
) -> Result<()> {
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct SubagentRecord {
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        subagent_descriptor: Option<Descriptor>,
    }
    #[derive(Deserialize)]
    struct Descriptor {
        #[serde(default)]
        role: Option<String>,
    }
    let dir = home
        .join("brain")
        .join(parent_id)
        .join(".system_generated")
        .join("subagents");
    let entries = match disk::entries(&dir) {
        Ok(entries) => entries,
        Err(err) if strict => return Err(err.into()),
        Err(_) => return Ok(()),
    };
    for entry in entries {
        let path = entry.path();
        if path.extension() != Some(OsStr::new("json")) {
            continue;
        }
        let stem = path.file_stem().and_then(OsStr::to_str).map(str::to_owned);
        let parsed: Option<SubagentRecord> = if strict {
            let bytes = fs::read(&path)
                .with_context(|| format!("read subagent descriptor {}", path.display()))?;
            let record = serde_json::from_slice(&bytes)
                .with_context(|| format!("parse subagent descriptor {}", path.display()))?;
            Some(record)
        } else {
            fs::read(&path)
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        };
        let child_id = parsed
            .as_ref()
            .and_then(|r| r.conversation_id.clone())
            .or(stem);
        let Some(child_id) = child_id.filter(|id| is_safe_id(id) && id != parent_id) else {
            continue;
        };
        let role = parsed
            .and_then(|r| r.subagent_descriptor)
            .and_then(|d| d.role)
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty());
        out.push((
            child_id,
            Agent {
                kind: role,
                task: None,
            },
        ));
    }
    Ok(())
}

fn collect_swarm_members(
    home: &Path,
    parent_id: &str,
    out: &mut Vec<(String, Agent)>,
    strict: bool,
) -> Result<()> {
    #[derive(Deserialize)]
    struct Roster {
        #[serde(default)]
        members: HashMap<String, Member>,
    }
    #[derive(Deserialize)]
    struct Member {
        #[serde(default)]
        conversation_id: Option<String>,
        #[serde(default)]
        role: Option<String>,
    }
    let swarm_dir = home
        .join("brain")
        .join(parent_id)
        .join(".system_generated")
        .join("swarm");
    match fs::metadata(&swarm_dir) {
        Ok(meta) if !meta.is_dir() => {
            if strict {
                anyhow::bail!("{} is not a directory", swarm_dir.display());
            }
            return Ok(());
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) if strict => return Err(err.into()),
        Err(_) => return Ok(()),
        Ok(_) => {}
    }
    let path = swarm_dir.join("members.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) if strict => {
            return Err(err).with_context(|| format!("read swarm roster {}", path.display()));
        }
        Err(_) => return Ok(()),
    };
    let roster: Roster = match serde_json::from_slice(&bytes) {
        Ok(roster) => roster,
        Err(err) if strict => {
            return Err(err).with_context(|| format!("parse swarm roster {}", path.display()));
        }
        Err(_) => return Ok(()),
    };
    for (name, member) in roster.members {
        let Some(child_id) = member
            .conversation_id
            .filter(|id| is_safe_id(id) && id != parent_id)
        else {
            continue;
        };
        let kind = member
            .role
            .map(|r| r.trim().to_owned())
            .filter(|r| !r.is_empty())
            .or_else(|| Some("swarm".into()));
        let task = (!name.trim().is_empty()).then(|| format!("@{}", name.trim()));
        out.push((child_id, Agent { kind, task }));
    }
    Ok(())
}

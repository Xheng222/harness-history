use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::File;
use std::fs::TryLockError;
use std::fs::{self};
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::UNIX_EPOCH;

use hh_core::Agent;
use hh_core::Result;
use hh_core::Source;
use rayon::prelude::*;
use rusqlite::Connection;
use rusqlite::OpenFlags;
use serde::Deserialize;
use serde_json::Value;
use walkdir::WalkDir;

use crate::Codex;
use crate::rollout::Segment;
use crate::rollout::Thread;
use crate::rollout::{self};

#[derive(Default, Deserialize)]
#[serde(default)]
struct Meta {
    id: String,
    cwd: Option<String>,
    #[serde(skip)]
    has_ordinal: bool,
    session_id: Option<String>,
    parent_thread_id: Option<String>,
    forked_from_id: Option<String>,
    forked_from_ordinal_exclusive: Option<u64>,
    subagent_history_start_ordinal: Option<u64>,
    source: Value,
    agent_role: Option<String>,
    agent_nickname: Option<String>,
    agent_path: Option<String>,
    history_base: Option<Base>,
}

impl Meta {
    fn is_agent(&self) -> bool {
        !self.source["subagent"].is_null() || self.parent_thread_id.is_some()
    }
}

#[derive(Deserialize)]
struct Base {
    thread_id: String,
    end_byte_offset: u64,
}

struct FileInfo {
    path: PathBuf,
    rollout: String,
    bytes: u64,
    modified: i64,
    has_header: bool,
    meta: Meta,
}

fn filename(path: &Path) -> &str {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    name.strip_suffix(".zst").unwrap_or(name)
}

fn component(id: &str) -> bool {
    !id.is_empty()
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
}

fn stem(path: &Path) -> Option<&str> {
    filename(path)
        .strip_prefix("rollout-")?
        .strip_suffix(".jsonl")
}

fn thread_id(stem: &str) -> &str {
    let suffix = stem
        .get(20..)
        .filter(|_| stem.as_bytes().get(19) == Some(&b'-'))
        .unwrap_or(stem);
    suffix.split_once('_').map_or(suffix, |(id, _)| id)
}

fn rollouts(home: &Path) -> Result<impl Iterator<Item = PathBuf>> {
    let mut entries = Vec::new();
    for name in ["sessions", "archived_sessions"] {
        entries.extend(hh_core::disk::entries(&home.join(name))?);
    }
    Ok(entries
        .into_iter()
        .flat_map(|entry| WalkDir::new(entry.path()).follow_root_links(false))
        .flatten()
        .filter(|e| e.file_type().is_file() && stem(e.path()).is_some())
        .map(|e| e.into_path()))
}

pub(super) fn rollout_ids(home: &Path) -> Result<impl Iterator<Item = (String, String)>> {
    Ok(rollouts(home)?.filter_map(|path| {
        let name = stem(&path)?;
        let id = thread_id(name);
        let rollout = name.rsplit_once('_').map_or(id, |(_, suffix)| suffix);
        Some((id.to_owned(), rollout.to_owned()))
    }))
}

pub(super) fn history_links(home: &Path) -> Result<Vec<(String, String)>> {
    let mut owners = HashMap::new();
    let mut links = Vec::new();
    for path in rollouts(home)? {
        let file = inspect(path).ok_or_else(|| hh_core::Error::msg("unreadable Codex rollout"))?;
        if let Some(base) = file.meta.history_base {
            links.push((file.meta.id.clone(), base.thread_id));
        }
        owners.insert(file.rollout, file.meta.id);
    }
    Ok(links
        .into_iter()
        .filter_map(|(reader, base)| Some((reader, owners.get(&base)?.clone())))
        .collect())
}

fn inspect(path: PathBuf) -> Option<FileInfo> {
    #[derive(Deserialize)]
    struct Header {
        ordinal: Option<u64>,
        payload: Meta,
    }
    let metadata = path.metadata().ok()?;
    let modified = metadata
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis() as i64;
    let line = rollout::header(&path).ok()?;
    let mut meta = serde_json::from_slice::<Header>(&line)
        .map(|h| Meta {
            has_ordinal: h.ordinal.is_some(),
            ..h.payload
        })
        .or_else(|_| serde_json::from_slice::<Meta>(&line))
        .unwrap_or_default();
    let stem = stem(&path)?;
    let has_header = !meta.id.is_empty();
    if !has_header {
        meta.id = thread_id(stem).to_owned();
    }
    if !component(&meta.id) {
        return None;
    }
    let rollout = stem
        .rsplit_once('_')
        .map_or(&meta.id[..], |(_, id)| id)
        .to_owned();
    Some(FileInfo {
        path,
        rollout,
        bytes: metadata.len(),
        modified,
        has_header,
        meta,
    })
}

fn lineage(meta: &Meta) -> (Option<String>, Option<Agent>) {
    if !meta.is_agent() {
        return (None, None);
    }
    let sub = &meta.source["subagent"];
    let spawn = &sub["thread_spawn"];
    let parent = meta
        .parent_thread_id
        .clone()
        .or_else(|| spawn["parent_thread_id"].as_str().map(str::to_owned))
        .or_else(|| meta.forked_from_id.clone())
        .or_else(|| meta.session_id.clone())
        .filter(|id| *id != meta.id);
    let kind = meta
        .agent_role
        .as_deref()
        .or_else(|| spawn["agent_role"].as_str())
        .or_else(|| sub.as_str())
        .or_else(|| sub["other"].as_str())
        .unwrap_or("subagent");
    let task = meta
        .agent_path
        .as_deref()
        .or_else(|| spawn["agent_path"].as_str())
        .and_then(|p| p.rsplit('/').next())
        .filter(|s| !s.is_empty() && *s != "root")
        .or(meta.agent_nickname.as_deref())
        .or_else(|| spawn["agent_nickname"].as_str());
    (
        parent,
        Some(Agent {
            kind: Some(kind.to_owned()),
            task: task.map(str::to_owned),
        }),
    )
}

#[derive(Default)]
struct State {
    path: String,
    name: Option<String>,
    title: Option<String>,
}

pub(super) fn state_path(home: &Path) -> Result<Option<PathBuf>> {
    Ok(hh_core::disk::entries(home)?
        .into_iter()
        .filter_map(|entry| {
            let name = entry.file_name();
            let version = name
                .to_str()?
                .strip_prefix("state_")?
                .strip_suffix(".sqlite")?
                .parse::<u32>()
                .ok()?;
            Some((version, entry.path()))
        })
        .max()
        .map(|(_, path)| path))
}

fn state(home: &Path) -> Option<HashMap<String, State>> {
    let path = state_path(home).ok()??;
    // Even a read-only SQLite connection can create a WAL shared-memory file.
    let path = path
        .to_str()?
        .replace('\\', "/")
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23");
    let db = Connection::open_with_flags(
        format!("file:{path}?immutable=1"),
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .ok()?;
    let mut stmt = db.prepare("SELECT * FROM threads").ok()?;
    let rows = stmt
        .query_map([], |r| {
            let field = |key: &str| {
                r.get::<_, String>(key)
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            };
            let title = field("title").filter(|s| Some(s) != field("first_user_message").as_ref());
            Ok((
                r.get::<_, String>("id")?,
                State {
                    path: field("rollout_path").unwrap_or_default(),
                    name: field("name"),
                    title,
                },
            ))
        })
        .ok()?;
    Some(rows.flatten().collect())
}

fn titles(home: &Path) -> HashMap<String, String> {
    #[derive(Deserialize)]
    struct Entry {
        id: String,
        thread_name: String,
    }
    let mut map = HashMap::new();
    if let Ok(data) = fs::read(home.join("session_index.jsonl")) {
        for line in data.split(|b| *b == b'\n') {
            if let Ok(row) = serde_json::from_slice::<Entry>(line) {
                if row.thread_name.trim().is_empty() {
                    map.remove(&row.id);
                } else {
                    map.insert(row.id, row.thread_name);
                }
            }
        }
    }
    map
}

fn locked_threads(home: &Path) -> Result<HashSet<String>> {
    let mut locked = HashSet::new();
    let entries = match fs::read_dir(home.join("thread-writer-locks")) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(locked),
        Err(e) => return Err(e.into()),
    };
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let Some(id) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".lock"))
            .filter(|id| component(id))
        else {
            continue;
        };
        let file = match File::open(entry.path()) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::NotFound => continue,
            Err(e) => return Err(e.into()),
        };
        match file.try_lock_shared() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                locked.insert(id.to_owned());
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
    Ok(locked)
}

fn root(id: &str, mut parent: impl FnMut(&str) -> Option<String>) -> String {
    let mut seen = HashSet::new();
    let mut current = id.to_owned();
    while let Some(next) = parent(&current) {
        if !seen.insert(current) {
            return id.to_owned();
        }
        current = next;
    }
    current
}

pub(crate) fn live(adapter: &Codex) -> Result<HashSet<String>> {
    let mut sessions = adapter.sessions.lock().unwrap();
    let locked = locked_threads(&adapter.home)?;
    // A writer may have started a new agent since discovery. Only read its
    // ancestry.
    let paths = if locked.iter().any(|id| !sessions.contains_key(id)) {
        rollouts(&adapter.home)?
            .filter_map(|p| Some((thread_id(stem(&p)?).to_owned(), p)))
            .collect::<HashMap<_, _>>()
    } else {
        HashMap::new()
    };
    Ok(locked
        .iter()
        .map(|id| {
            if let Some(session) = sessions.get(id) {
                return session.clone();
            }
            let mut resolved = false;
            let session = root(id, |current| {
                if let Some(session) = sessions.get(current) {
                    resolved = true;
                    return (session != current).then(|| session.clone());
                }
                let file = inspect(paths.get(current)?.clone())?;
                let parent = lineage(&file.meta).0;
                // The writer acquires its lock before publishing the first line.
                resolved = file.has_header && parent.is_none();
                parent.filter(|parent| sessions.contains_key(parent) || paths.contains_key(parent))
            });
            if resolved {
                sessions.insert(id.to_owned(), session.clone());
            }
            session
        })
        .collect())
}

fn assemble(
    mut files: Vec<FileInfo>,
    selected: &str,
    owners: &HashMap<String, String>,
) -> (FileInfo, Thread, Option<String>) {
    let index = files
        .iter()
        .enumerate()
        .max_by_key(|(_, f)| {
            (
                !selected.is_empty() && filename(&f.path) == filename(Path::new(selected)),
                f.meta.history_base.is_some(),
                &f.rollout,
                !rollout::compressed(&f.path),
            )
        })
        .unwrap()
        .0;
    let latest = files.swap_remove(index);
    let mut thread = Thread::single(&latest.path);
    let mut first = &latest.meta;
    let mut used = HashSet::new();
    while let Some(link) = &first.history_base {
        let Some(file) = files.iter().find(|f| f.rollout == link.thread_id) else {
            break;
        };
        if !used.insert(file.path.clone()) {
            break;
        }
        thread.segments.push(Segment {
            path: file.path.clone(),
            end: Some(link.end_byte_offset),
        });
        first = &file.meta;
    }
    thread.segments.reverse();
    thread.cwd = first.cwd.clone().or_else(|| latest.meta.cwd.clone());
    thread.forked_from = first
        .forked_from_id
        .as_ref()
        .or(latest.meta.forked_from_id.as_ref())
        .filter(|id| {
            !first.is_agent() && !latest.meta.is_agent() && *id != &first.id && component(id)
        })
        .cloned();
    // history_base.thread_id names a rollout, including after a rewind.
    let base = first
        .history_base
        .as_ref()
        .and_then(|link| owners.get(&link.thread_id))
        .filter(|owner| *owner != &latest.meta.id)
        .cloned();
    thread.skip = first
        .subagent_history_start_ordinal
        .or(first.forked_from_ordinal_exclusive)
        .unwrap_or_default();
    thread.legacy_skip = !first.has_ordinal && thread.skip > 0;
    files.retain(|f| !used.contains(&f.path));
    thread.other_files = files.into_iter().map(|f| f.path).collect();
    (latest, thread, base)
}

pub(crate) fn discover(adapter: &Codex) -> Result<Vec<Source>> {
    let home = &adapter.home;
    let paths: Vec<_> = rollouts(home)?.collect();
    let mut groups = HashMap::<String, Vec<FileInfo>>::new();
    let mut owners = HashMap::new();
    for file in paths
        .into_par_iter()
        .filter_map(inspect)
        .collect::<Vec<_>>()
    {
        owners.insert(file.rollout.clone(), file.meta.id.clone());
        groups.entry(file.meta.id.clone()).or_default().push(file);
    }
    let mut titles = titles(home);
    let mut db = state(home).unwrap_or_default();
    let mut threads = HashMap::new();
    let mut agents = HashMap::new();
    let mut mailboxes = HashMap::<String, crate::mail::Mailbox>::new();
    let mut parents = HashMap::new();
    let mut pending = HashSet::new();
    let mut sources = Vec::new();
    for (id, files) in groups {
        let state = db.remove(&id).unwrap_or_default();
        let bytes = files.iter().map(|f| f.bytes).sum();
        let (file, thread, base) = assemble(files, &state.path, &owners);
        if !file.has_header {
            pending.insert(id.clone());
        }
        let (parent, agent) = lineage(&file.meta);
        let title = state.name.or_else(|| titles.remove(&id)).or(state.title);
        if let Some(path) = file
            .meta
            .agent_path
            .or_else(|| parent.is_none().then(|| "/root".into()))
        {
            agents.insert(id.clone(), path);
        }
        threads.insert(file.path.clone(), thread);
        parents.insert(id.clone(), parent.clone());
        sources.push(Source {
            session: String::new(),
            live: false,
            id,
            parent,
            base,
            agent,
            title,
            archived: file.path.starts_with(home.join("archived_sessions")),
            path: file.path,
            modified: file.modified,
            bytes,
        });
    }
    let mut sessions = HashMap::new();
    for source in &mut sources {
        source.session = root(&source.id, |id| {
            parents
                .get(id)?
                .as_ref()
                .filter(|p| parents.contains_key(*p))
                .cloned()
        });
        if source.session == source.id {
            source.parent = None;
            source.agent = None;
        }
        if !pending.contains(&source.id) {
            sessions.insert(source.id.clone(), source.session.clone());
        }
        let mailbox = mailboxes.entry(source.session.clone()).or_default();
        if let Some(path) = agents.remove(&source.id) {
            mailbox.register(path, &threads[&source.path]);
        }
        if let Some(agent) = &source.agent
            && let Some(label) = agent.task.as_ref().or(agent.kind.as_ref())
        {
            mailbox.labels.insert(source.id.clone(), label.clone());
        }
    }
    let mailboxes: HashMap<_, _> = mailboxes
        .into_iter()
        .map(|(s, m)| (s, Arc::new(m)))
        .collect();
    let live: HashSet<_> = locked_threads(home)?
        .into_iter()
        .map(|id| sessions.get(&id).cloned().unwrap_or(id))
        .collect();
    for source in &mut sources {
        source.live = live.contains(&source.session);
        if let Some(mailbox) = mailboxes.get(&source.session) {
            threads.get_mut(&source.path).unwrap().mailbox = mailbox.clone();
        }
    }
    *adapter.sessions.lock().unwrap() = sessions;
    let mut existing = adapter.threads.write().unwrap();
    for (path, thread) in &mut threads {
        if let Some(previous) = existing.get(path) {
            thread.image_indices = previous.image_indices.clone();
        }
    }
    *existing = threads
        .into_iter()
        .map(|(path, t)| (path, Arc::new(t)))
        .collect();
    Ok(sources)
}

pub(crate) fn footprint(adapter: &Codex, sources: &[&Source]) -> Result<Vec<PathBuf>> {
    let mut files = Vec::new();
    let images = Path::new("generated_images");
    let has_images = adapter
        .home
        .join(images)
        .symlink_metadata()
        .is_ok_and(|m| m.is_dir());
    for source in sources {
        let thread = adapter.thread(source);
        for path in thread
            .segments
            .iter()
            .map(|s| &s.path)
            .chain(&thread.other_files)
        {
            files.push(path.strip_prefix(&adapter.home)?.to_owned());
        }
        if has_images && component(&source.id) {
            let images = images.join(&source.id);
            if adapter
                .home
                .join(&images)
                .symlink_metadata()
                .is_ok_and(|m| m.is_dir())
            {
                files.push(images);
            }
        }
    }
    files.sort();
    files.dedup();
    Ok(files)
}

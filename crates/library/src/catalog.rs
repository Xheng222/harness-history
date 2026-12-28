//! Every session of every harness, wherever it is kept.

use std::collections::BTreeMap;
use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::panic::AssertUnwindSafe;
use std::panic::catch_unwind;
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use hh_core::Adapter;
use hh_core::Delta;
use hh_core::LoadOptions;
use hh_core::Millis;
use hh_core::Result;
use hh_core::Source;
use hh_core::Summary;
use hh_core::Usage;
use rayon::prelude::*;
use serde::Serialize;
use ts_rs::TS;
use walkdir::WalkDir;

use crate::Library;
use crate::index::Index;
use crate::index::thread_key;
use crate::pack::Pack;
use crate::pack::Thread;
use crate::prices::Cost;
use crate::vault::Shelf;

/// A session as the list shows it.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Session {
    /// Identifies the session on its shelf.
    pub key: String,
    pub harness: String,
    pub id: String,
    pub shelf: Shelf,
    /// The harness itself filed the session as archived.
    pub archived: bool,
    pub title: String,
    pub preview: String,
    /// Working directory, normalized so that the same project compares equal.
    pub project: String,
    pub branch: Option<String>,
    pub client: Option<String>,
    pub version: Option<String>,
    pub models: Vec<String>,
    #[ts(type = "number | null")]
    pub started_at: Option<Millis>,
    #[ts(type = "number")]
    pub updated_at: Millis,
    #[ts(type = "number | null")]
    pub stored_at: Option<Millis>,
    pub prompts: u32,
    pub tools: u32,
    pub agents: u32,
    pub delta: Delta,
    /// Tokens of the main thread and all sub agents.
    pub usage: Usage,
    /// Of the same tokens. Prices change on their own, so `Library::snapshot`
    /// fills it in.
    pub cost: Option<Cost>,
    /// Size on disk of everything the session owns.
    #[ts(type = "number")]
    pub bytes: u64,
    /// Size of the pack, for a session in the trash.
    #[ts(type = "number | null")]
    pub packed_bytes: Option<u64>,
    pub live: bool,
    /// Command that continues the session. Missing for one in the trash.
    pub resume: Option<String>,
    pub relations: Vec<Relation>,
}

/// A direct link to another session, including one on the other shelf.
/// `blocks` means the linked session still needs files that deletion would
/// remove.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[ts(export)]
pub struct Relation {
    pub key: String,
    pub kind: RelationKind,
    pub blocks: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum RelationKind {
    ForkedFrom,
    Fork,
    /// File dependencies without a recorded fork.
    Base,
    Dependent,
}

#[derive(Default)]
pub struct Catalog {
    pub sessions: Vec<Session>,
    pub records: HashMap<String, Record>,
    needed_by: HashMap<String, Vec<String>>,
    pub stats: Stats,
    /// What could not be read of the harnesses and the vault. A session in
    /// there may need others.
    pub unreadable: Vec<String>,
}

/// What stands behind a session in the list.
pub struct Record {
    pub adapter: Arc<dyn Adapter>,
    pub harness: String,
    pub session: String,
    /// The main thread comes first.
    pub threads: Vec<Thread>,
    pub pack: Option<Pack>,
    /// Threads with this session id came from more than one home directory.
    pub cross_home: bool,
}

/// How the last refresh went.
#[derive(Debug, Clone, Default, Serialize, TS)]
#[ts(export)]
pub struct Stats {
    pub threads: u32,
    #[ts(type = "number")]
    pub bytes: u64,
    /// Threads that were new or had changed.
    pub parsed: u32,
    #[ts(type = "number")]
    pub parsed_bytes: u64,
    pub ms: u32,
    /// Harness homes or threads that could not be read.
    pub problems: Vec<String>,
}

struct Found {
    adapter: Arc<dyn Adapter>,
    harness: String,
    revision: u32,
    source: Source,
}

impl Found {
    /// A thread that cannot be read stays in the list with what is known about
    /// it. Its files still belong to the session.
    fn read(self, index: &Index) -> Read {
        let Self {
            adapter,
            harness,
            revision,
            source,
        } = self;
        let key = thread_key(&harness, &source);
        let mut problem = None;
        let mut is_new = false;
        let summary = index.get(&key, revision).unwrap_or_else(|| {
            is_new = true;
            match parse(&*adapter, &source) {
                Ok(transcript) => {
                    let summary = Summary::of(&transcript);
                    let kept = index.put(&key, revision, summary.clone(), &transcript);
                    problem = kept.err();
                    summary
                }
                Err(error) => {
                    problem = Some(error);
                    Summary::default()
                }
            }
        });
        Read {
            adapter,
            harness,
            thread: Thread { source, summary },
            problem: problem.map(|error| format!("{}: {error:#}", key)),
            is_new,
        }
    }
}

struct Read {
    adapter: Arc<dyn Adapter>,
    harness: String,
    thread: Thread,
    problem: Option<String>,
    is_new: bool,
}

/// Parse a thread for the index. Harnesses change their formats at any time,
/// and one file that trips a parser must not take the app down.
pub fn parse(adapter: &dyn Adapter, source: &Source) -> Result<hh_core::Transcript> {
    let options = LoadOptions { tool_text: true };
    catch_unwind(AssertUnwindSafe(|| adapter.load(source, options)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("the parser failed")))
}

impl Catalog {
    pub fn build(library: &Library) -> Result<Self> {
        let started = Instant::now();
        let mut stats = Stats::default();
        let mut unreadable = Vec::new();
        let mut found = Vec::new();
        for adapter in &library.adapters {
            let info = adapter.info();
            match adapter.discover() {
                Ok(sources) => found.extend(sources.into_iter().map(|source| Found {
                    adapter: adapter.clone(),
                    harness: info.id.clone(),
                    revision: info.revision,
                    source,
                })),
                Err(error) => unreadable.push(format!("{}: {error:#}", info.name)),
            }
        }
        stats.threads = found.len() as u32;
        stats.bytes = found.iter().map(|found| found.source.bytes).sum();

        // Largest first, so that one long parse does not start when all others are
        // done.
        found.sort_by_key(|found| std::cmp::Reverse(found.source.bytes));
        let read: Vec<Read> = found
            .into_par_iter()
            .map(|found| found.read(&library.index))
            .collect();

        let mut groups: HashMap<(String, String), Record> = HashMap::new();
        for read in read {
            stats.problems.extend(read.problem);
            if read.is_new {
                stats.parsed += 1;
                stats.parsed_bytes += read.thread.source.bytes;
            }
            let session = read.thread.source.session.clone();
            let is_main = read.thread.source.parent.is_none();
            let record = groups
                .entry((read.harness.clone(), session.clone()))
                .or_insert_with(|| Record {
                    adapter: read.adapter.clone(),
                    harness: read.harness,
                    session,
                    threads: Vec::new(),
                    pack: None,
                    cross_home: false,
                });
            let has_main = record
                .threads
                .iter()
                .any(|thread| thread.source.parent.is_none());
            if !crate::same_home(record.adapter.home(), read.adapter.home()) {
                record.cross_home = true;
            }
            if is_main && !has_main {
                record.adapter = read.adapter;
            }
            record.threads.push(read.thread);
        }

        let mut records: Vec<Record> = groups.into_values().collect();
        let (packs, broken) = library.vault.list();
        unreadable.extend(broken);
        stats.problems.extend_from_slice(&unreadable);
        for pack in packs {
            let harness = pack.manifest.harness.clone();
            let Some(adapter) = library.adapter_for_pack(&harness, &pack.manifest.home) else {
                let path = pack.path.display();
                stats
                    .problems
                    .push(format!("{path}: unknown harness {harness}"));
                continue;
            };
            let mut threads = pack.manifest.threads.clone();
            if let Err(error) = library.index_pack(&**adapter, &pack, &mut threads) {
                stats
                    .problems
                    .push(format!("{}: {error:#}", pack.manifest.session));
            }
            records.push(Record {
                adapter: adapter.clone(),
                harness,
                session: pack.manifest.session.clone(),
                threads,
                pack: Some(pack),
                cross_home: false,
            });
        }

        let mut entries: Vec<(Session, Record)> = records
            .into_par_iter()
            .map(|mut record| {
                record.threads.sort_by(|a, b| {
                    let order = |thread: &Thread| {
                        (
                            thread.source.parent.is_some(),
                            thread.summary.head.started_at,
                        )
                    };
                    order(a).cmp(&order(b))
                });
                (Session::of(&record), record)
            })
            .collect();
        entries.sort_by(|(a, _), (b, _)| {
            b.updated_at
                .cmp(&a.updated_at)
                .then_with(|| a.key.cmp(&b.key))
        });
        let mut sessions: Vec<_> = entries.iter().map(|(session, _)| session.clone()).collect();
        let records = entries
            .into_iter()
            .map(|(session, record)| (session.key, record))
            .collect();
        let needed_by = link_sessions(&mut sessions, &records);
        stats.ms = started.elapsed().as_millis() as u32;
        Ok(Self {
            sessions,
            records,
            needed_by,
            stats,
            unreadable,
        })
    }

    /// Every state of a thread that is on some shelf.
    pub fn thread_keys(&self) -> HashSet<String> {
        let keys = self.records.values().flat_map(|record| {
            let threads = record.threads.iter();
            threads.map(|thread| thread_key(&record.harness, &thread.source))
        });
        keys.collect()
    }

    /// Sessions that continue from the files of this one and would lose them if
    /// it took the next step, into the trash or away for good. Only what the
    /// harness has replaces such a file: other copies may be older.
    pub fn needing(&self, key: &str) -> Vec<String> {
        self.needed_by.get(key).cloned().unwrap_or_default()
    }

    /// Sessions that this one continues from, each on its closest shelf.
    pub fn bases(&self, key: &str) -> Vec<String> {
        let Some(record) = self.records.get(key) else {
            return Vec::new();
        };
        let mut bases: Vec<_> = self
            .records
            .iter()
            .filter(|(other, base)| *other != key && record.reads(base))
            .collect();
        bases.sort_by_key(|(_, base)| (&base.session, base.shelf()));
        bases.dedup_by_key(|(_, base)| &base.session);
        bases.into_iter().map(|(other, _)| other.clone()).collect()
    }

    /// Whether the harness has everything that a session continues from, once
    /// the sessions in `arrived` are back. What is on no shelf at all is lost,
    /// which `or_lost` accepts.
    pub fn is_complete(&self, record: &Record, arrived: &HashSet<String>, or_lost: bool) -> bool {
        record.bases().all(|base| {
            let owners = self.records.iter();
            let mut owners = owners
                .filter(|(_, other)| other.harness == record.harness && other.owns(base))
                .peekable();
            (or_lost && owners.peek().is_none())
                || owners.any(|(key, other)| other.pack.is_none() || arrived.contains(key))
        })
    }

    /// Whether another session has a thread too, on whatever shelf. The ones in
    /// `gone` were deleted since.
    pub fn shares(&self, key: &str, thread: &str, gone: &HashSet<String>) -> bool {
        let Some(record) = self.records.get(key) else {
            return false;
        };
        let mut others = self
            .records
            .iter()
            .filter(|(other, _)| *other != key && !gone.contains(*other));
        others.any(|(_, other)| other.harness == record.harness && other.owns(thread))
    }

    /// Threads of the same session that the harness has already.
    pub fn present(&self, record: &Record) -> Vec<&Source> {
        let same = self.records.values().filter(|other| {
            other.pack.is_none()
                && other.harness == record.harness
                && other.session == record.session
        });
        same.flat_map(|other| other.threads.iter().map(|thread| &thread.source))
            .collect()
    }

    /// Threads of the same session that are already active in `record`'s home.
    pub fn present_in_home(&self, record: &Record) -> Vec<&Source> {
        let home = record.adapter.home();
        let canonical = fs::canonicalize(home).ok();
        let in_home = |path: &Path| {
            path.starts_with(home)
                || canonical
                    .as_ref()
                    .is_some_and(|base| fs::canonicalize(path).is_ok_and(|p| p.starts_with(base)))
        };
        self.present(record)
            .into_iter()
            .filter(|source| in_home(&source.path))
            .collect()
    }
}

type Owners<'a> = HashMap<(&'a str, &'a str), Vec<usize>>;

/// Resolve references to individual threads once, in session list order.
fn link_sessions(
    sessions: &mut [Session],
    records: &HashMap<String, Record>,
) -> HashMap<String, Vec<String>> {
    let mut owners = Owners::new();
    for (index, session) in sessions.iter().enumerate() {
        let record = &records[&session.key];
        for thread in &record.threads {
            let id = (record.harness.as_str(), thread.source.id.as_str());
            let copies = owners.entry(id).or_default();
            if copies.last() != Some(&index) {
                copies.push(index);
            }
        }
    }

    let mut needed_by: HashMap<_, Vec<String>> = HashMap::new();
    for reader in 0..sessions.len() {
        let record = &records[&sessions[reader].key];
        for (owner, link) in record.links(sessions, &owners) {
            let source = sessions[owner].key.clone();
            let child = sessions[reader].key.clone();
            if link.blocks {
                needed_by
                    .entry(source.clone())
                    .or_default()
                    .push(child.clone());
            }
            let (from, to) = if link.fork {
                (RelationKind::ForkedFrom, RelationKind::Fork)
            } else {
                (RelationKind::Base, RelationKind::Dependent)
            };
            sessions[reader].relations.push(Relation {
                key: source,
                kind: from,
                blocks: false,
            });
            sessions[owner].relations.push(Relation {
                key: child,
                kind: to,
                blocks: link.blocks,
            });
        }
    }
    for session in sessions {
        session.relations.sort_by_key(|relation| {
            let origin = matches!(relation.kind, RelationKind::ForkedFrom | RelationKind::Base);
            (!origin, !relation.blocks)
        });
    }
    needed_by
}

#[derive(Default)]
struct Link {
    fork: bool,
    blocks: bool,
}

impl Record {
    /// Several threads can point to the same session, for different reasons.
    fn links<'a>(&'a self, sessions: &[Session], index: &Owners<'a>) -> BTreeMap<usize, Link> {
        let mut links = BTreeMap::<usize, Link>::new();
        let copies = |id: &'a str| {
            index
                .get(&(self.harness.as_str(), id))
                .map_or(&[][..], Vec::as_slice)
        };
        let owners = |id: &'a str| {
            let all = copies(id);
            all.iter().copied().filter(move |&i| {
                let owner = &sessions[i];
                owner.shelf == Shelf::Active
                    || !all
                        .iter()
                        .any(|&j| sessions[j].shelf == Shelf::Active && sessions[j].id == owner.id)
            })
        };
        for thread in &self.threads {
            if let Some(id) = &thread.summary.head.forked_from
                && !self.owns(id)
            {
                for owner in owners(id) {
                    links.entry(owner).or_default().fork = true;
                }
            }
        }
        for base in self.bases() {
            for owner in owners(base) {
                let other_active = copies(base)
                    .iter()
                    .any(|&i| i != owner && sessions[i].shelf == Shelf::Active);
                // A packed reader can still use a base moved to the trash.
                let leaves = sessions[owner].shelf == Shelf::Trash || self.pack.is_none();
                links.entry(owner).or_default().blocks |= leaves && !other_active;
            }
        }
        links
    }

    pub fn shelf(&self) -> Shelf {
        if self.pack.is_some() {
            Shelf::Trash
        } else {
            Shelf::Active
        }
    }

    /// Whether two files claim to be the main thread, as after copying a
    /// project folder, or threads of one session span two homes.
    pub fn is_ambiguous(&self) -> bool {
        let mains = self.threads.iter();
        self.cross_home
            || mains
                .filter(|thread| thread.source.parent.is_none())
                .count()
                > 1
    }

    fn owns(&self, thread: &str) -> bool {
        self.threads.iter().any(|known| known.source.id == thread)
    }

    /// Threads of other sessions that this one continues from.
    fn bases(&self) -> impl Iterator<Item = &str> {
        let bases = self.threads.iter();
        bases
            .filter_map(|thread| thread.source.base.as_deref())
            .filter(|base| !self.owns(base))
    }

    /// Whether this session continues from the files of another one.
    fn reads(&self, other: &Self) -> bool {
        other.harness == self.harness && self.bases().any(|base| other.owns(base))
    }
}

impl Session {
    fn of(record: &Record) -> Self {
        let harness = record.harness.clone();
        let main = &record.threads[0];
        let head = &main.summary.head;
        let title = main.source.title.as_ref().or(head.title.as_ref());
        let title = title.map(|title| hh_core::text::one_line(title, 200));
        let mut usage = Usage::default();
        let mut delta = Delta::default();
        let mut tools = 0;
        for thread in &record.threads {
            usage += thread.summary.head.usage;
            delta += thread.summary.delta;
            tools += thread.summary.tools;
        }
        let updated = record
            .threads
            .iter()
            .filter_map(|thread| thread.summary.head.updated_at);
        let shelf = record.shelf();
        let bytes = match &record.pack {
            Some(pack) => pack.manifest.files.iter().map(|file| file.bytes).sum(),
            None => footprint_bytes(record),
        };
        Self {
            key: session_key(shelf, &harness, &record.session),
            harness,
            id: record.session.clone(),
            shelf,
            archived: main.source.archived,
            title: title
                .filter(|title| !title.is_empty())
                .unwrap_or(main.summary.preview.clone()),
            preview: main.summary.preview.clone(),
            project: head.cwd.as_deref().map(project).unwrap_or_default(),
            branch: head.branch.clone().filter(|branch| branch != "HEAD"),
            client: head.client.clone(),
            version: head.version.clone(),
            models: head.models.clone(),
            started_at: head.started_at,
            updated_at: updated.max().unwrap_or(main.source.modified),
            stored_at: record.pack.as_ref().map(|pack| pack.stored_at),
            prompts: main.summary.prompts,
            tools,
            agents: record
                .threads
                .iter()
                .filter(|thread| thread.source.parent.is_some())
                .count() as u32,
            delta,
            usage,
            cost: None,
            bytes,
            packed_bytes: record.pack.as_ref().map(|pack| pack.bytes),
            // The id becomes part of a command, so it must not mean anything to a shell.
            resume: (record.pack.is_none() && is_plain(&record.session))
                .then(|| record.adapter.resume_command(&record.session))
                .flatten(),
            live: record.pack.is_none() && record.threads.iter().any(|thread| thread.source.live),
            relations: Vec::new(),
        }
    }
}

pub fn session_key(shelf: Shelf, harness: &str, session: &str) -> String {
    format!("{}:{harness}:{session}", shelf.name())
}

fn is_plain(id: &str) -> bool {
    id.chars()
        .all(|char| char.is_ascii_alphanumeric() || char == '-' || char == '_')
}

fn footprint_bytes(record: &Record) -> u64 {
    let sources: Vec<&Source> = record.threads.iter().map(|thread| &thread.source).collect();
    let Ok(paths) = record.adapter.footprint(&sources) else {
        return sources.iter().map(|source| source.bytes).sum();
    };
    let home = record.adapter.home();
    paths.iter().map(|path| tree_bytes(&home.join(path))).sum()
}

fn tree_bytes(path: &Path) -> u64 {
    let entries = WalkDir::new(path).into_iter().flatten();
    entries
        .filter(|entry| entry.file_type().is_file())
        .filter_map(|entry| entry.metadata().ok())
        .map(|metadata| metadata.len())
        .sum()
}

/// Working directories of one project are written in different ways: with
/// either case of the drive letter, with a `\\?\` prefix, or with a trailing
/// separator.
pub fn project(cwd: &str) -> String {
    let path = cwd.strip_prefix(r"\\?\").unwrap_or(cwd);
    let mut path = path.to_owned();
    if path.as_bytes().get(1) == Some(&b':') {
        path = path.replace('/', "\\");
        path[..1].make_ascii_uppercase();
        if path.len() > 3 {
            path.truncate(path.trim_end_matches('\\').len());
        }
    } else if path.len() > 1 {
        path.truncate(path.trim_end_matches('/').len());
    }
    path
}

#[cfg(test)]
mod tests {
    use super::project;

    #[test]
    fn normalizes_projects() {
        for cwd in [
            "f:\\work\\atlas",
            "F:/work/atlas/",
            "\\\\?\\F:\\work\\atlas\\",
        ] {
            assert_eq!(project(cwd), "F:\\work\\atlas");
        }
        assert_eq!(project("C:\\"), "C:\\");
        assert_eq!(project("/home/me/atlas/"), "/home/me/atlas");
        assert_eq!(project("/"), "/");
    }
}

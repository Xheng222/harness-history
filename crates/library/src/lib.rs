//! All sessions of all harnesses in one place: listing, reading, searching and
//! keeping.

mod catalog;
mod export;
mod farewell;
mod files;
mod index;
mod pack;
mod prices;
mod search;
mod state;
mod transit;
mod vault;
mod view;
mod watch;

use std::cell::RefCell;
use std::collections::HashSet;
use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;
use std::sync::atomic::AtomicBool;
use std::sync::atomic::AtomicU64;
use std::sync::atomic::Ordering;

use anyhow::ensure;
use catalog::Catalog;
use catalog::Record;
pub use catalog::Relation;
pub use catalog::RelationKind;
pub use catalog::Session;
pub use catalog::Stats;
use catalog::parse;
use catalog::session_key;
use farewell::Farewell;
use hh_core::Adapter;
use hh_core::Body;
use hh_core::Context;
use hh_core::HarnessInfo;
use hh_core::LoadOptions;
use hh_core::Millis;
use hh_core::Request;
use hh_core::Result;
use hh_core::Source;
use hh_core::Spending;
use hh_core::Summary;
use hh_core::Transcript;
use hh_core::blob::Blob;
use hh_core::text;
pub use index::Field;
use index::Index;
use index::thread_key;
use pack::Pack;
use pack::Thread;
pub use prices::Cost;
pub use prices::Download;
pub use prices::PRICES_URL;
use prices::Prices;
use rayon::prelude::*;
pub use search::Found;
use search::Query;
use serde::Serialize;
use state::State;
use ts_rs::TS;
pub use vault::Shelf;
use vault::Vault;
use vault::pack_name;
pub use view::BlockView;
use view::ImageAddress;
pub use view::ThreadView;
pub use watch::watch;

/// Parsed threads kept in memory, so that expanding a tool call does not parse
/// again.
const KEPT_OPEN: usize = 4;

pub struct Library {
    adapters: Vec<Arc<dyn Adapter>>,
    index: Index,
    vault: Vault,
    /// Packed sessions that were opened, laid out like a home directory.
    unpacked: PathBuf,
    /// For the files of sessions that are deleted for good.
    erasing: PathBuf,
    state: Mutex<State>,
    prices: Mutex<Arc<Prices>>,
    catalog: RwLock<Arc<Catalog>>,
    opened: Mutex<VecDeque<Arc<Opened>>>,
    /// Held while files move between a harness and the vault, and while the
    /// catalog is built.
    changing: Mutex<()>,
    unpacking: Mutex<()>,
    /// What went wrong when moves of an earlier run were settled.
    unsettled: Vec<String>,
    /// The trash is emptied once per run, so that a wrong setting can be
    /// corrected.
    emptied: AtomicBool,
    searches: AtomicU64,
}

/// A thread that was parsed for reading.
struct Opened {
    key: String,
    adapter: Arc<dyn Adapter>,
    source: Source,
    transcript: Transcript,
}

#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Snapshot {
    pub harnesses: Vec<HarnessInfo>,
    pub sessions: Vec<Session>,
    pub stats: Stats,
    /// Days until a session in the trash is deleted for good.
    pub keep_days: Option<u32>,
    /// Whether costs are estimated.
    pub estimates: bool,
    /// When the prices were last looked up.
    #[ts(type = "number | null")]
    pub prices_at: Option<Millis>,
}

/// What happened to one session in a batch.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct Outcome {
    pub key: String,
    pub error: Option<String>,
    /// Set when the session was left alone on purpose.
    pub refusal: Option<Refusal>,
    /// The session was deleted, but its harness still has records of it.
    pub leftover: bool,
}

impl Outcome {
    fn new(key: String, result: Result<()>) -> Self {
        let error = result.err();
        Self {
            key,
            refusal: error
                .as_ref()
                .and_then(|error| error.downcast_ref().copied()),
            error: error.map(|error| format!("{error:#}")),
            leftover: false,
        }
    }
}

/// Why a session was left where it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Refusal {
    InUse,
    /// Another session continues from its files.
    Needed,
    /// Another copy of the session is in the place it would go to.
    Taken,
    /// Two files of the harness claim to be this session.
    Ambiguous,
    /// The session it continues from is missing.
    Incomplete,
}

impl std::error::Error for Refusal {}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(match self {
            Self::InUse => "the session is open in its harness",
            Self::Needed => "another session continues from the files of this one",
            Self::Taken => "another copy of the session is there already",
            Self::Ambiguous => "two files claim to be this session",
            Self::Incomplete => "the session it continues from is missing",
        })
    }
}

/// An item that contains the words searched for in a thread.
#[derive(Debug, Clone, Serialize, TS)]
#[ts(export)]
pub struct FoundItem {
    pub item: u32,
    pub count: u32,
}

impl Library {
    /// `data` holds what cannot be rebuilt: the vault and the state. `cache`
    /// can be deleted.
    pub fn open(adapters: Vec<Arc<dyn Adapter>>, data: &Path, cache: &Path) -> Self {
        let (unpacked, erasing) = (cache.join("unpacked"), cache.join("erasing"));
        for folder in [&unpacked, &erasing] {
            let _ = fs::remove_dir_all(folder);
        }
        let vault = Vault::new(data.join("vault"));
        Self {
            unsettled: vault.settle(&adapters),
            adapters,
            index: Index::open(cache),
            vault,
            unpacked,
            erasing,
            state: Mutex::new(State::open(data)),
            prices: Mutex::new(Arc::new(Prices::open(cache))),
            catalog: RwLock::default(),
            opened: Mutex::default(),
            changing: Mutex::default(),
            unpacking: Mutex::default(),
            emptied: AtomicBool::default(),
            searches: AtomicU64::default(),
        }
    }

    pub fn watch_roots(&self) -> Vec<PathBuf> {
        self.adapters
            .iter()
            .flat_map(|adapter| adapter.watch_roots())
            .collect()
    }

    /// Read what is on disk. Returns whether the list changed.
    pub fn refresh(&self) -> Result<bool> {
        let _changing = self.changing.lock().unwrap();
        self.rebuild()
    }

    fn rebuild(&self) -> Result<bool> {
        let mut catalog = Catalog::build(self)?;
        catalog.stats.problems.extend_from_slice(&self.unsettled);
        catalog.unreadable.extend_from_slice(&self.unsettled);
        let unpacked: HashSet<_> = catalog
            .records
            .values()
            .filter_map(|record| record.pack.as_ref())
            .map(|pack| self.unpacked_home(pack))
            .collect();
        // Without the cache everything still works, only slower.
        if let Err(error) = self.index.save(&catalog.thread_keys()) {
            catalog.stats.problems.push(format!("{error:#}"));
        }
        let before = std::mem::replace(&mut *self.catalog.write().unwrap(), Arc::new(catalog));
        // A deleted session is not left behind in the cache.
        let _unpacking = self.unpacking.lock().unwrap();
        let folders = fs::read_dir(&self.unpacked).into_iter().flatten().flatten();
        for folder in folders.map(|entry| entry.path()) {
            if !unpacked.contains(&folder) {
                let _ = fs::remove_dir_all(folder);
            }
        }
        Ok(before.sessions != self.catalog().sessions)
    }

    /// The search text of a session stays when it is packed. It is missing for
    /// an imported pack or after the cache was deleted. Summaries in a pack can
    /// be older than the adapter.
    fn index_pack(&self, adapter: &dyn Adapter, pack: &Pack, threads: &mut [Thread]) -> Result<()> {
        let revision = adapter.info().revision;
        let mut missing: Vec<(&mut Thread, String)> = threads
            .iter_mut()
            .filter_map(|thread| {
                let key = thread_key(&pack.manifest.harness, &thread.source);
                if let Some(summary) = self.index.get(&key, revision) {
                    thread.summary = summary;
                    None
                } else {
                    Some((thread, key))
                }
            })
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        for (Thread { summary, .. }, _) in &mut missing {
            // Unless the thread can be read again, nobody knows what these cost.
            if summary.spending == Spending::default() {
                summary.spending.add(Request {
                    usage: summary.head.usage,
                    ..Request::default()
                });
            }
        }
        let scratch = self.scratch();
        let _ = fs::remove_dir_all(&scratch);
        let adapter = pack.unpack(adapter, &scratch)?;
        let index = |sources: Vec<Source>| {
            let mut all = Ok(());
            for (thread, key) in missing {
                let source = sources.iter().find(|source| source.id == thread.source.id);
                let source = source.context("a thread is missing");
                let transcript = source.and_then(|source| parse(&*adapter, source));
                // One that fails does not stop the others.
                all = all.and(transcript.and_then(|transcript| {
                    thread.summary = Summary::of(&transcript);
                    self.index
                        .put(&key, revision, thread.summary.clone(), &transcript)
                }));
            }
            all
        };
        let result = adapter.discover().and_then(index);
        let _ = fs::remove_dir_all(&scratch);
        result
    }

    fn catalog(&self) -> Arc<Catalog> {
        self.catalog.read().unwrap().clone()
    }

    pub fn snapshot(&self) -> Snapshot {
        let catalog = self.catalog();
        let mut sessions = catalog.sessions.clone();
        if let Some(prices) = self.prices() {
            for session in &mut sessions {
                let threads = &catalog.records[&session.key].threads;
                session.cost = prices.cost(threads.iter().map(|thread| &thread.summary.spending));
            }
        }
        let State {
            keep_days,
            estimates,
            ..
        } = *self.state.lock().unwrap();
        let mut seen = HashSet::new();
        let harnesses = self
            .adapters
            .iter()
            .map(|adapter| adapter.info())
            .filter(|info| seen.insert(info.id.clone()))
            .collect();
        Snapshot {
            harnesses,
            sessions,
            stats: catalog.stats.clone(),
            keep_days,
            estimates,
            prices_at: self.prices.lock().unwrap().checked_at(),
        }
    }

    /// Adapter matching a pack's harness and original home, falling back to an
    /// adapter with the same folder name, then the first adapter for that
    /// harness (e.g. for backups from another machine).
    pub(crate) fn adapter_for_pack(&self, harness: &str, home: &Path) -> Option<&Arc<dyn Adapter>> {
        self.adapters
            .iter()
            .find(|adapter| adapter.info().id == harness && same_home(adapter.home(), home))
            .or_else(|| {
                let name = home.file_name()?;
                self.adapters.iter().find(|adapter| {
                    adapter.info().id == harness && adapter.home().file_name() == Some(name)
                })
            })
            .or_else(|| {
                self.adapters
                    .iter()
                    .find(|adapter| adapter.info().id == harness)
            })
    }

    /// Prices for estimates, unless the user does not want any.
    fn prices(&self) -> Option<Arc<Prices>> {
        let estimates = self.state.lock().unwrap().estimates;
        estimates.then(|| self.prices.lock().unwrap().clone())
    }

    // Reading

    /// Open a thread of a session; the main thread when none is named.
    pub fn thread(&self, key: &str, thread: Option<&str>) -> Result<ThreadView> {
        let catalog = self.catalog();
        let record = catalog.records.get(key).context("the session is gone")?;
        let thread = thread.unwrap_or(&record.threads[0].source.id);
        let opened = self.opened(key, thread)?;
        // The list may be a moment behind the file that was just read.
        let mut threads = record.threads.clone();
        for known in threads
            .iter_mut()
            .filter(|known| known.source.id == opened.source.id)
        {
            known.summary = Summary::of(&opened.transcript);
        }
        Ok(ThreadView::new(
            key,
            &threads,
            &opened.source,
            &opened.transcript,
            self.prices().as_deref(),
        ))
    }

    fn opened(&self, key: &str, thread: &str) -> Result<Arc<Opened>> {
        let catalog = self.catalog();
        let record = catalog.records.get(key).context("the session is gone")?;
        let known = record
            .threads
            .iter()
            .find(|known| known.source.id == thread);
        let mut source = known.context("no such thread")?.source.clone();
        if record.pack.is_none() {
            let metadata = fs::metadata(&source.path)?;
            source.bytes = metadata.len();
            source.modified = files::millis(metadata.modified()?);
        }
        let mut kept = self.opened.lock().unwrap();
        let same = |opened: &Arc<Opened>| opened.key == key && opened.source.id == thread;
        if let Some(at) = kept.iter().position(same) {
            let opened = kept.remove(at).unwrap();
            let is_current = record.pack.is_some()
                || opened.source.bytes == source.bytes && opened.source.modified == source.modified;
            if is_current {
                kept.push_front(opened.clone());
                return Ok(opened);
            }
        }
        drop(kept);

        let adapter = match &record.pack {
            Some(pack) => {
                let adapter = self.unpack(pack, &*record.adapter)?;
                let sources = adapter.discover()?;
                source = sources
                    .into_iter()
                    .find(|source| source.id == thread)
                    .context("the thread is missing in the pack")?;
                adapter
            }
            None => record.adapter.clone(),
        };
        let transcript = adapter.load(&source, LoadOptions::default())?;
        let opened = Arc::new(Opened {
            key: key.to_owned(),
            adapter,
            source,
            transcript,
        });
        let mut kept = self.opened.lock().unwrap();
        kept.push_front(opened.clone());
        kept.truncate(KEPT_OPEN);
        Ok(opened)
    }

    /// The adapter of a pack over its unpacked files.
    fn unpack(&self, pack: &Pack, adapter: &dyn Adapter) -> Result<Arc<dyn Adapter>> {
        let _unpacking = self.unpacking.lock().unwrap();
        let home = self.unpacked_home(pack);
        if home.is_dir() {
            return Ok(adapter.at(&home));
        }
        let draft = home.with_extension(files::DRAFT);
        if draft.exists() {
            fs::remove_dir_all(&draft)?;
        }
        pack.unpack(adapter, &draft)?;
        fs::rename(&draft, &home)?;
        Ok(adapter.at(&home))
    }

    /// Where a new pack is tried out.
    fn scratch(&self) -> PathBuf {
        self.unpacked.join(format!("scratch.{}", files::DRAFT))
    }

    fn unpacked_home(&self, pack: &Pack) -> PathBuf {
        let name = pack_name(&pack.manifest.harness, &pack.manifest.session);
        self.unpacked.join(format!("{name}-{}", pack.stored_at))
    }

    /// Everything behind one item. Long texts are cut unless `full` is set.
    pub fn detail(&self, key: &str, thread: &str, item: u32, full: bool) -> Result<Vec<BlockView>> {
        let opened = self.opened(key, thread)?;
        let item = opened
            .transcript
            .items
            .get(item as usize)
            .context("no such item")?;
        let blocks = opened.adapter.detail(&opened.source, item)?;
        let cwd = opened.transcript.head.cwd.as_deref();
        Ok(view::blocks(key, thread, cwd, blocks, full))
    }

    /// Output that the harness saved to a separate file.
    pub fn saved_output(&self, key: &str, thread: &str, item: u32) -> Result<String> {
        let opened = self.opened(key, thread)?;
        let item = opened
            .transcript
            .items
            .get(item as usize)
            .context("no such item")?;
        let blocks = opened.adapter.detail(&opened.source, item)?;
        let file = blocks.into_iter().find_map(|block| match block {
            hh_core::Block::File { path, .. } => Some(path),
            _ => None,
        });
        let file = file.context("no saved output")?.canonicalize()?;
        let home = opened.adapter.home().canonicalize()?;
        ensure!(file.starts_with(home), "the output is not in the harness");
        let bytes = fs::read(file)?;
        Ok(hh_render::ansi(&String::from_utf8_lossy(&bytes)))
    }

    /// The original text of a message.
    pub fn text(&self, key: &str, thread: &str, item: u32) -> Result<String> {
        let opened = self.opened(key, thread)?;
        let item = opened
            .transcript
            .items
            .get(item as usize)
            .context("no such item")?;
        Ok(match &item.body {
            Body::Prompt(prompt) => prompt.text.clone(),
            Body::Reply { text } | Body::Thinking { text, .. } => text.clone(),
            Body::Tool(call) => call.title.clone(),
            Body::Notice(notice) => notice.text.clone(),
        })
    }

    pub fn image(&self, src: &str) -> Result<Blob> {
        let address = ImageAddress::parse(src).context("not an image address")?;
        let opened = self.opened(&address.key, &address.thread)?;
        opened.adapter.blob(&opened.source, &address.blob)
    }

    pub fn export_markdown(&self, key: &str, thread: &str) -> Result<String> {
        let opened = self.opened(key, thread)?;
        let catalog = self.catalog();
        let session = catalog.sessions.iter().find(|session| session.key == key);
        let title = session
            .map(|session| session.title.as_str())
            .unwrap_or_default();
        Ok(export::markdown(
            title,
            &opened.adapter.info().name,
            &opened.transcript,
        ))
    }

    // Searching

    /// Search some sessions, best matches first. Returns nothing when a newer
    /// search was started in the meantime.
    pub fn search(&self, text: &str, field: Option<Field>, keys: &[String]) -> Option<Vec<Found>> {
        let ticket = self.searches.fetch_add(1, Ordering::Relaxed) + 1;
        let is_current = || self.searches.load(Ordering::Relaxed) == ticket;
        let Some(query) = Query::parse(text, field) else {
            return Some(Vec::new());
        };
        let catalog = self.catalog();
        let mut found: Vec<(usize, Found)> = keys
            .par_iter()
            .enumerate()
            .filter(|_| is_current())
            .filter_map(|(position, key)| {
                let record = catalog.records.get(key)?;
                let session = catalog
                    .sessions
                    .iter()
                    .find(|session| session.key == *key)?;
                let in_title = field.is_none() && query.matches_title(&session.title);
                let mut found = Found {
                    key: key.clone(),
                    in_title,
                    ..Found::default()
                };
                for Thread { source, .. } in &record.threads {
                    if let Some(text) = self.index.text(&thread_key(&session.harness, source)) {
                        query.collect(&source.id, &text, &mut found);
                    }
                }
                found.finish();
                (!found.is_empty()).then_some((position, found))
            })
            .collect();
        found.sort_by_key(|(position, found)| (found.rank(), *position));
        is_current().then(|| found.into_iter().map(|(_, found)| found).collect())
    }

    /// Search one thread. Returns the matching items in order.
    pub fn find(&self, key: &str, thread: &str, text: &str) -> Result<Vec<FoundItem>> {
        let Some(query) = Query::parse(text, None) else {
            return Ok(Vec::new());
        };
        let catalog = self.catalog();
        let record = catalog.records.get(key).context("the session is gone")?;
        let known = record
            .threads
            .iter()
            .find(|known| known.source.id == thread);
        let source = &known.context("no such thread")?.source;
        let text = self.index.text(&thread_key(&record.harness, source));
        let Some(text) = text else {
            return Ok(Vec::new());
        };
        let hits = query.items(&text).into_iter();
        Ok(hits
            .map(|hit| FoundItem {
                item: text.piece(hit.piece).item,
                count: hit.count,
            })
            .collect())
    }

    // Keeping

    /// Move sessions out of their harness into the trash.
    pub fn discard(&self, keys: &[String], progress: impl Fn(usize)) -> Result<Vec<Outcome>> {
        let first = needing_among(keys);
        self.change(keys, progress, first, |batch, session, record| {
            ensure!(record.pack.is_none(), "the session is in the trash");
            let needing = batch.catalog.needing(&session.key);
            ensure!(batch.has_done(&needing), Refusal::Needed);
            ensure!(!record.is_ambiguous(), Refusal::Ambiguous);
            let (adapter, threads) = (&*record.adapter, record.threads.clone());
            let scratch = self.scratch();
            self.vault
                .store(adapter, &record.session, threads, &scratch)
        })
    }

    /// Put sessions back into their harness, with those they continue from.
    pub fn restore(&self, keys: &[String], progress: impl Fn(usize)) -> Result<Vec<Outcome>> {
        let _changing = self.changing.lock().unwrap();
        let _lock = self.vault.lock()?;
        // A session that had lost what it continues from returns as it was.
        self.bring_back(keys, progress, true)
    }

    fn bring_back(
        &self,
        keys: &[String],
        progress: impl Fn(usize),
        or_lost: bool,
    ) -> Result<Vec<Outcome>> {
        let packed_bases = |catalog: &Catalog, key: &str| {
            let mut bases = catalog.bases(key);
            bases.retain(|key| catalog.records[key].pack.is_some());
            bases
        };
        self.change_locked(keys, progress, packed_bases, |batch, _, record| {
            let pack = record.pack.as_ref();
            let pack = pack.context("the session is not in the trash")?;
            let is_complete = batch.catalog.is_complete(record, &batch.done, or_lost);
            ensure!(is_complete, Refusal::Incomplete);
            let present = batch.catalog.present(record);
            self.vault.restore(pack, &*record.adapter, &present)
        })
    }

    /// Delete sessions in the trash for good.
    pub fn delete(&self, keys: &[String], progress: impl Fn(usize)) -> Result<Vec<Outcome>> {
        let first = needing_among(keys);
        let farewell = RefCell::new(Farewell::new(&self.erasing));
        let mut outcomes = self.change(keys, progress, first, |batch, session, record| {
            let pack = record.pack.as_ref();
            let pack = pack.context("move the session to the trash first")?;
            let needing = batch.catalog.needing(&session.key);
            ensure!(batch.has_done(&needing), Refusal::Needed);
            if self.vault.give_way(pack)? {
                return Ok(());
            }
            if let Some(unreadable) = batch.catalog.unreadable.first() {
                anyhow::bail!("something that may depend on it cannot be read: {unreadable}");
            }
            farewell.borrow_mut().delete(&session.key, batch.catalog)
        })?;
        for outcome in &mut outcomes {
            outcome.leftover = farewell.borrow().left_records_of(&outcome.key);
        }
        Ok(outcomes)
    }

    /// Write copies of sessions into a folder, with those they continue from.
    /// The sessions stay where they are. A copy that is there already is not
    /// written again, and one of an older state is kept next to the new one.
    pub fn back_up(
        &self,
        keys: &[String],
        folder: &Path,
        progress: impl Fn(usize),
    ) -> Result<Vec<Outcome>> {
        self.change(keys, progress, Catalog::bases, |batch, session, record| {
            let bases = batch.catalog.bases(&session.key);
            ensure!(batch.has_done(&bases), Refusal::Incomplete);
            let (adapter, threads) = (&*record.adapter, record.threads.clone());
            let files = match &record.pack {
                Some(pack) => pack.manifest.files.clone(),
                None => {
                    ensure!(!record.is_ambiguous(), Refusal::Ambiguous);
                    let sources = threads.iter().map(|thread| &thread.source);
                    pack::session_files(adapter, &sources.collect::<Vec<_>>())?
                }
            };
            let mut number = 1;
            let target = loop {
                let target = folder.join(backup_name(session, number));
                if !target.try_exists()? {
                    break target;
                }
                let is_same = Pack::read(target)
                    .is_ok_and(|pack| pack.manifest.files == files && pack.verify().is_ok());
                if is_same {
                    return Ok(());
                }
                number += 1;
            };
            if let Some(pack) = &record.pack {
                return pack.copy(&target);
            }
            let sources: Vec<_> = threads.iter().map(|thread| &thread.source).collect();
            let scratch = self.scratch();
            let (draft, _) =
                pack::write(adapter, &record.session, threads.clone(), folder, &scratch)?;
            ensure!(
                pack::session_files(adapter, &sources)? == files,
                Refusal::InUse
            );
            draft.publish(&target)
        })
    }

    /// Put backups into their harness, by way of the trash. The outcome is
    /// keyed by path.
    pub fn import(&self, paths: &[PathBuf]) -> Result<Vec<Outcome>> {
        let _changing = self.changing.lock().unwrap();
        let _lock = self.vault.lock()?;
        let admit = |path: &PathBuf| {
            let (draft, pack) = self.vault.receive(path)?;
            let harness = &pack.manifest.harness;
            let adapter = self
                .adapter_for_pack(harness, &pack.manifest.home)
                .with_context(|| format!("unknown harness {harness}"))?;
            self.unpack(&pack, &**adapter)?;
            self.vault.admit(draft, &pack)?;
            Ok(session_key(Shelf::Trash, harness, &pack.manifest.session))
        };
        let admitted: Vec<Result<String>> = paths.iter().map(admit).collect();
        let keys: Vec<String> = admitted.iter().flatten().cloned().collect();
        let restored = self.bring_back(&keys, |_| {}, false)?;
        let catalog = self.catalog();
        let mut outcomes = Vec::new();
        for (path, admitted) in paths.iter().zip(admitted) {
            let path = path.to_string_lossy().into_owned();
            let outcome = admitted.map(|key| {
                let mut restored = restored.iter();
                let outcome = restored.find(|outcome| outcome.key == key).unwrap();
                // The backup itself is still there.
                if let Some(pack) = catalog.records.get(&key).and_then(|it| it.pack.as_ref()) {
                    let _ = fs::remove_file(&pack.path);
                }
                Outcome {
                    key: path.clone(),
                    ..outcome.clone()
                }
            });
            outcomes.push(outcome.unwrap_or_else(|error| Outcome::new(path, Err(error))));
        }
        self.rebuild()?;
        Ok(outcomes)
    }

    /// Apply an action to sessions one by one. `first` names those that have to
    /// go before a session; they join the batch when they are not in it.
    fn change(
        &self,
        keys: &[String],
        progress: impl Fn(usize),
        first: impl Fn(&Catalog, &str) -> Vec<String>,
        action: impl Fn(&Batch, &Session, &Record) -> Result<()>,
    ) -> Result<Vec<Outcome>> {
        let _changing = self.changing.lock().unwrap();
        let _lock = self.vault.lock()?;
        self.change_locked(keys, progress, first, action)
    }

    fn change_locked(
        &self,
        keys: &[String],
        progress: impl Fn(usize),
        first: impl Fn(&Catalog, &str) -> Vec<String>,
        action: impl Fn(&Batch, &Session, &Record) -> Result<()>,
    ) -> Result<Vec<Outcome>> {
        // The list may be old, and sessions may have been opened since.
        self.rebuild()?;
        let catalog = self.catalog();
        let mut batch = Batch {
            catalog: &catalog,
            done: HashSet::new(),
        };
        let mut outcomes = Vec::new();
        for key in in_order(keys, |key| first(&catalog, key)) {
            let session = catalog.sessions.iter().find(|session| session.key == key);
            let result = session
                .zip(catalog.records.get(&key))
                .context("the session is gone")
                .and_then(|(session, record)| action(&batch, session, record));
            if result.is_ok() {
                batch.done.insert(key.clone());
            }
            outcomes.push(Outcome::new(key, result));
            progress(outcomes.len().min(keys.len()));
        }
        self.opened
            .lock()
            .unwrap()
            .retain(|opened| !batch.done.contains(&opened.key));
        self.rebuild()?;
        Ok(outcomes)
    }

    pub fn set_keep_days(&self, days: Option<u32>) -> Result<()> {
        self.decide(|state| state.keep_days = days)
    }

    pub fn set_estimates(&self, estimates: bool) -> Result<()> {
        self.decide(|state| state.estimates = estimates)
    }

    /// A setting that cannot be saved is not used.
    fn decide(&self, change: impl FnOnce(&mut State)) -> Result<()> {
        let mut state = self.state.lock().unwrap();
        let mut changed = state.clone();
        change(&mut changed);
        changed.save()?;
        *state = changed;
        Ok(())
    }

    /// Whether to look for new prices, which is never without the consent of
    /// the user. Gives the tag of the table that is there already. With `now`
    /// fresh prices are looked up again too.
    pub fn prices_due(&self, now: bool) -> Option<Option<String>> {
        let prices = self.prices()?;
        (now || !prices.is_fresh()).then(|| prices.etag().map(str::to_owned))
    }

    /// Take over a new table, or note that the one that is there is current.
    /// Does nothing when the user changed their mind during the download.
    pub fn update_prices(&self, download: Option<Download>) -> Result<()> {
        if let Some(prices) = self.prices() {
            let updated = Arc::new(prices.updated(download)?);
            *self.prices.lock().unwrap() = updated;
        }
        Ok(())
    }

    /// Delete what has been in the trash for longer than the user wants to keep
    /// it, as far as the last refresh knows. Returns whether something was
    /// deleted. A harness may have to start its program for this.
    pub fn empty_expired(&self) -> Result<bool> {
        let days = self.state.lock().unwrap().keep_days;
        let has_run = self.emptied.swap(true, Ordering::Relaxed);
        let Some(days) = days.filter(|_| !has_run) else {
            return Ok(false);
        };
        let oldest = files::now() - Millis::from(days) * 24 * 60 * 60 * 1000;
        let is_expired = |record: &Record| {
            let pack = record.pack.as_ref();
            pack.is_some_and(|pack| pack.stored_at < oldest)
        };
        if !self.catalog().records.values().any(is_expired) {
            return Ok(false);
        }
        let _changing = self.changing.lock().unwrap();
        let _lock = self.vault.lock()?;
        self.rebuild()?;
        let catalog = self.catalog();
        // Something that could not be read may depend on what is in the trash.
        if !catalog.stats.problems.is_empty() {
            return Ok(false);
        }
        let expired = catalog.records.iter();
        let expired =
            expired.filter(|(key, record)| is_expired(record) && catalog.needing(key).is_empty());
        let mut farewell = Farewell::new(&self.erasing);
        let deleted = expired.filter(|(key, _)| farewell.delete(key, &catalog).is_ok());
        let has_deleted = deleted.count() > 0;
        if has_deleted {
            self.rebuild()?;
        }
        Ok(has_deleted)
    }
}

/// A batch on its way.
struct Batch<'a> {
    catalog: &'a Catalog,
    done: HashSet<String>,
}

impl Batch<'_> {
    fn has_done(&self, keys: &[String]) -> bool {
        keys.iter().all(|key| self.done.contains(key))
    }
}

/// Sessions of a batch that have to go before another one of it.
fn needing_among(keys: &[String]) -> impl Fn(&Catalog, &str) -> Vec<String> {
    move |catalog, key| {
        let mut needing = catalog.needing(key);
        needing.retain(|key| keys.contains(key));
        needing
    }
}

/// Each key once, after all that `first` names for it.
fn in_order(keys: &[String], first: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    fn visit(
        key: &str,
        first: &dyn Fn(&str) -> Vec<String>,
        seen: &mut HashSet<String>,
        order: &mut Vec<String>,
    ) {
        if seen.insert(key.to_owned()) {
            for before in first(key) {
                visit(&before, first, seen, order);
            }
            order.push(key.to_owned());
        }
    }
    let (mut seen, mut order) = (HashSet::new(), Vec::new());
    for key in keys {
        visit(key, &first, &mut seen, &mut order);
    }
    order
}

/// Readable and unique file name for a copy of a session.
fn backup_name(session: &Session, number: u32) -> String {
    let title = text::one_line(&session.title, 60);
    let is_safe = |char: char| !char.is_control() && !"\\/:*?\"<>|…".contains(char);
    let title: String = title
        .chars()
        .map(|char| if is_safe(char) { char } else { ' ' })
        .collect();
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    let number = if number > 1 {
        format!(" {number}")
    } else {
        String::new()
    };
    let name = pack_name(&session.harness, &session.id);
    format!("{title}{number} {name}").trim().to_owned()
}

/// Whether two home paths refer to the same directory.
pub(crate) fn same_home(a: &Path, b: &Path) -> bool {
    if a == b {
        return true;
    }
    matches!((fs::canonicalize(a), fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

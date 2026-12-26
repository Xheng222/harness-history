//! Codex history.

mod detail;
mod discovery;
mod erase;
mod mail;
mod output;
mod patch;
mod records;
mod rollout;
mod timeline;
mod tools;

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::RwLock;

use hh_core::blob::Blob;
use hh_core::*;

pub struct Codex {
    home: PathBuf,
    threads: RwLock<HashMap<PathBuf, Arc<rollout::Thread>>>,
    sessions: Mutex<HashMap<String, String>>,
}

impl Codex {
    pub fn new(home: PathBuf) -> Self {
        Self {
            home,
            threads: RwLock::default(),
            sessions: Mutex::default(),
        }
    }

    fn thread(&self, source: &Source) -> Arc<rollout::Thread> {
        self.threads
            .read()
            .unwrap()
            .get(&source.path)
            .cloned()
            .unwrap_or_else(|| Arc::new(rollout::Thread::single(&source.path)))
    }

    /// `$CODEX_HOME`, or `~/.codex`.
    pub fn default_home() -> Option<PathBuf> {
        match std::env::var_os("CODEX_HOME") {
            Some(home) => Some(home.into()),
            None => Some(dirs::home_dir()?.join(".codex")),
        }
    }
}

impl Adapter for Codex {
    fn info(&self) -> HarnessInfo {
        HarnessInfo {
            id: "codex".into(),
            name: "Codex".into(),
            revision: 2,
        }
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn at(&self, home: &Path) -> Arc<dyn Adapter> {
        Arc::new(Self::new(home.to_owned()))
    }

    fn watch_roots(&self) -> Vec<PathBuf> {
        ["sessions", "archived_sessions", "thread-writer-locks"]
            .map(|dir| self.home.join(dir))
            .into_iter()
            .filter(|dir| dir.is_dir())
            .collect()
    }

    fn discover(&self) -> Result<Vec<Source>> {
        discovery::discover(self)
    }

    fn live(&self) -> Result<HashSet<String>> {
        discovery::live(self)
    }

    fn load(&self, source: &Source, options: LoadOptions) -> Result<Transcript> {
        timeline::load(source, &self.thread(source), options)
    }

    fn detail(&self, source: &Source, item: &Item) -> Result<Vec<Block>> {
        detail::blocks(source, &self.thread(source), item)
    }

    fn blob(&self, source: &Source, blob: &BlobRef) -> Result<Blob> {
        detail::blob(source, &self.thread(source), blob)
    }

    fn footprint(&self, sources: &[&Source]) -> Result<Vec<PathBuf>> {
        discovery::footprint(self, sources)
    }

    fn traces(&self) -> Result<Traces> {
        erase::traces(&self.home)
    }

    fn resume_command(&self, session: &str) -> Option<String> {
        Some(format!("codex resume {session}"))
    }
}

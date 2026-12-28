//! Antigravity history.
//!
//! Each Antigravity app data directory holds conversations under
//! `conversations/<id>.db`, per-conversation transcripts and media under
//! `brain/<id>/`, and annotations under `annotations/<id>.pbtxt`.

mod db;
mod detail;
mod discover;
mod prompt;
mod proto;
mod timeline;
mod tools;

use std::collections::HashSet;
use std::ffi::OsStr;
use std::fs;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use hh_core::blob::Blob;
use hh_core::*;

pub struct Antigravity {
    home: PathBuf,
}

impl Antigravity {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    /// Primary Antigravity home directory (`$ANTIGRAVITY_HOME`, or the first
    /// discovered home on disk).
    pub fn default_home() -> Option<PathBuf> {
        Self::default_homes().into_iter().next()
    }

    /// All Antigravity data directories to read.
    ///
    /// When `$ANTIGRAVITY_HOME` is set, only that directory is used so tests
    /// and trials on copies never touch real history. Otherwise every existing
    /// Antigravity directory under `~/.gemini`, `~/.config/antigravity`, and T3
    /// Code's managed profiles is returned; if none exist yet,
    /// `~/.gemini/antigravity-cli` is returned as the default destination.
    pub fn default_homes() -> Vec<PathBuf> {
        if let Some(home) = std::env::var_os("ANTIGRAVITY_HOME")
            && !home.is_empty()
        {
            return vec![PathBuf::from(home)];
        }
        let Some(user_home) = dirs::home_dir() else {
            return Vec::new();
        };
        let mut candidates = vec![
            user_home.join(".gemini").join("antigravity"),
            user_home.join(".gemini").join("antigravity-cli"),
            user_home.join(".gemini").join("antigravity-acp"),
            user_home.join(".gemini").join("antigravity-ide"),
            user_home.join(".config").join("antigravity"),
        ];
        // T3 Code isolates each Antigravity instance under
        // `~/.t3/userdata/providers/antigravity/<hash>/antigravity-acp`.
        let t3_profiles = user_home
            .join(".t3")
            .join("userdata")
            .join("providers")
            .join("antigravity");
        if let Ok(entries) = fs::read_dir(&t3_profiles) {
            let mut profiles: Vec<PathBuf> = entries
                .flatten()
                .map(|entry| entry.path().join("antigravity-acp"))
                .filter(|path| path.is_dir())
                .collect();
            profiles.sort();
            candidates.extend(profiles);
        }

        let mut seen = HashSet::new();
        let mut homes = Vec::new();
        for candidate in candidates {
            if !candidate.is_dir() {
                continue;
            }
            let key = fs::canonicalize(&candidate).unwrap_or_else(|_| candidate.clone());
            if seen.insert(key) {
                homes.push(candidate);
            }
        }
        if homes.is_empty() {
            homes.push(user_home.join(".gemini").join("antigravity-cli"));
        }
        homes
    }
}

impl Adapter for Antigravity {
    fn info(&self) -> HarnessInfo {
        HarnessInfo {
            id: "antigravity".into(),
            name: "Antigravity".into(),
            revision: 1,
        }
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn at(&self, home: &Path) -> Arc<dyn Adapter> {
        Arc::new(Self::new(home.to_owned()))
    }

    fn watch_roots(&self) -> Vec<PathBuf> {
        ["conversations", "brain", "annotations", "daemon"]
            .map(|dir| self.home.join(dir))
            .into_iter()
            .filter(|dir| dir.is_dir())
            .collect()
    }

    fn discover(&self) -> Result<Vec<Source>> {
        discover::sources(&self.home)
    }

    fn stamp(&self, source: &Source) -> Result<(u64, Millis)> {
        discover::thread_stamp(&self.home, &source.id, &source.path)
    }

    fn live(&self) -> Result<HashSet<String>> {
        discover::live_sessions(&self.home)
    }

    fn load(&self, source: &Source, options: LoadOptions) -> Result<Transcript> {
        timeline::load(&self.home, source, options)
    }

    fn detail(&self, source: &Source, item: &Item) -> Result<Vec<Block>> {
        detail::blocks(&self.home, source, item)
    }

    fn blob(&self, source: &Source, blob: &BlobRef) -> Result<Blob> {
        detail::image(&self.home, source, blob)
    }

    fn footprint(&self, sources: &[&Source]) -> Result<Vec<PathBuf>> {
        discover::footprint(&self.home, sources)
    }

    fn traces(&self) -> Result<Traces> {
        if self.home.join("conversation_summaries.db").is_file() {
            Ok(Traces::OutOfReach)
        } else {
            Ok(Traces::None)
        }
    }

    fn resume_command(&self, session: &str) -> Option<String> {
        (self.home.file_name() == Some(OsStr::new("antigravity-cli")))
            .then(|| format!("agy --conversation {session}"))
    }
}

//! Claude Code history.
//!
//! A session is `projects/<project>/<id>.jsonl` with an optional directory
//! `<id>/` next to it that holds the sub agent threads and large tool outputs.

mod detail;
mod discover;
mod prompt;
mod record;
mod timeline;
mod tools;

use std::collections::HashSet;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use hh_core::blob::Blob;
use hh_core::*;
use serde::Deserialize;

pub struct Claude {
    home: PathBuf,
}

impl Claude {
    pub fn new(home: PathBuf) -> Self {
        Self { home }
    }

    /// `$CLAUDE_CONFIG_DIR`, or `~/.claude`.
    pub fn default_home() -> Option<PathBuf> {
        match std::env::var_os("CLAUDE_CONFIG_DIR") {
            Some(home) => Some(home.into()),
            None => Some(dirs::home_dir()?.join(".claude")),
        }
    }
}

impl Adapter for Claude {
    fn info(&self) -> HarnessInfo {
        HarnessInfo {
            id: "claude".into(),
            name: "Claude Code".into(),
            revision: 4,
        }
    }

    fn home(&self) -> &Path {
        &self.home
    }

    fn at(&self, home: &Path) -> Arc<dyn Adapter> {
        Arc::new(Self::new(home.to_owned()))
    }

    fn watch_roots(&self) -> Vec<PathBuf> {
        let roots = [self.home.join("projects"), self.home.join("sessions")];
        roots.into_iter().filter(|root| root.is_dir()).collect()
    }

    fn discover(&self) -> Result<Vec<Source>> {
        discover::sources(&self.home)
    }

    fn live(&self) -> Result<HashSet<String>> {
        discover::live_sessions(&self.home)
    }

    fn load(&self, source: &Source, options: LoadOptions) -> Result<Transcript> {
        timeline::load(source, options)
    }

    fn detail(&self, source: &Source, item: &Item) -> Result<Vec<Block>> {
        detail::blocks(&self.home, source, item)
    }

    fn blob(&self, source: &Source, blob: &BlobRef) -> Result<Blob> {
        detail::image(&source.path, blob)
    }

    fn footprint(&self, sources: &[&Source]) -> Result<Vec<PathBuf>> {
        discover::footprint(&self.home, sources)
    }

    /// `cleanupPeriodDays` in the settings, 30 by default.
    fn retention(&self) -> Option<Duration> {
        #[derive(Default, Deserialize)]
        #[serde(rename_all = "camelCase", default)]
        struct Settings {
            cleanup_period_days: Option<u32>,
        }
        let settings = std::fs::read(self.home.join("settings.json")).ok();
        let settings = settings.and_then(|json| serde_json::from_slice::<Settings>(&json).ok());
        let days = settings.unwrap_or_default().cleanup_period_days;
        Some(Duration::from_hours(24) * days.unwrap_or(30))
    }

    fn resume_command(&self, session: &str) -> Option<String> {
        Some(format!("claude --resume {session}"))
    }
}

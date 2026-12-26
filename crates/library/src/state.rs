//! What the user decided, as opposed to what can be read from the harnesses.

use std::collections::BTreeSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;

use hh_core::Result;
use serde::Deserialize;
use serde::Serialize;

use crate::files::write_json;

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(skip)]
    file: PathBuf,
    /// The file exists but could not be read, so it must not be replaced.
    #[serde(skip)]
    locked: bool,
    pinned: BTreeSet<String>,
    /// Days until a session in the trash is deleted. Zero keeps it.
    pub trash_days: u32,
}

impl Default for State {
    fn default() -> Self {
        Self {
            file: PathBuf::new(),
            locked: false,
            pinned: BTreeSet::new(),
            trash_days: 30,
        }
    }
}

impl State {
    /// When the decisions of the user cannot be read, nothing in the trash is
    /// deleted.
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("state.json");
        let unknown = Self {
            trash_days: 0,
            ..Self::default()
        };
        let state = match fs::read(&file) {
            Ok(json) => {
                if let Ok(state) = serde_json::from_slice(&json) {
                    return Self { file, ..state };
                }
                // The next start has to find that nothing is known.
                let is_kept = fs::write(folder.join("state.broken.json"), json).is_ok();
                let state = Self { file, ..unknown };
                let _ = is_kept.then(|| state.save());
                return state;
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Self::default(),
            Err(_) => Self {
                locked: true,
                ..unknown
            },
        };
        Self { file, ..state }
    }

    pub fn is_pinned(&self, harness: &str, session: &str) -> bool {
        self.pinned.contains(&key(harness, session))
    }

    pub fn pin(&mut self, harness: &str, session: &str, pinned: bool) {
        let key = key(harness, session);
        if pinned {
            self.pinned.insert(key);
        } else {
            self.pinned.remove(&key);
        }
    }

    pub fn save(&self) -> Result<()> {
        anyhow::ensure!(!self.locked, "{} could not be read", self.file.display());
        write_json(&self.file, self)
    }
}

fn key(harness: &str, session: &str) -> String {
    format!("{harness}:{session}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_trash_when_the_settings_are_unreadable() {
        let folder = tempfile::tempdir().unwrap();
        assert_eq!(State::open(folder.path()).trash_days, 30);
        fs::write(folder.path().join("state.json"), "{\"trash_days\":").unwrap();
        assert_eq!(State::open(folder.path()).trash_days, 0);
        assert_eq!(State::open(folder.path()).trash_days, 0);
        assert!(folder.path().join("state.broken.json").exists());
    }
}

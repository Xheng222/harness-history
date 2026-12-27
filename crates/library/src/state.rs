//! What the user decided, as opposed to what can be read from the harnesses.

use std::fs;
use std::path::Path;
use std::path::PathBuf;

use hh_core::Result;
use serde::Deserialize;
use serde::Serialize;

use crate::files::write_json;

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct State {
    #[serde(skip)]
    file: PathBuf,
    /// Days until a session in the trash is deleted for good. Without them
    /// everything is kept.
    pub keep_days: Option<u32>,
    /// Estimate costs, which needs a table of prices from the internet.
    pub estimates: bool,
}

impl State {
    /// Settings that cannot be read count as not made, so that nothing is
    /// deleted because of them.
    pub fn open(folder: &Path) -> Self {
        let file = folder.join("state.json");
        let json = fs::read(&file).unwrap_or_default();
        let state = serde_json::from_slice(&json).unwrap_or_default();
        Self { file, ..state }
    }

    pub fn save(&self) -> Result<()> {
        write_json(&self.file, self)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_the_trash_when_the_settings_are_unreadable() {
        let folder = tempfile::tempdir().unwrap();
        let mut state = State::open(folder.path());
        assert_eq!(state.keep_days, None);
        state.keep_days = Some(30);
        state.save().unwrap();
        assert_eq!(State::open(folder.path()).keep_days, Some(30));
        fs::write(folder.path().join("state.json"), "{\"keep_days\":").unwrap();
        assert_eq!(State::open(folder.path()).keep_days, None);
    }
}

//! Small file helpers shared by the modules.

use std::fs::File;
use std::fs::{self};
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::AtomicU32;
use std::sync::atomic::Ordering;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use hh_core::Context;
use hh_core::Millis;
use hh_core::Result;
use hh_core::disk::move_new;
use serde::Serialize;
use serde::de::DeserializeOwned;

/// Extension of files that are still being written.
pub const DRAFT: &str = "tmp";

pub fn read_json<T: DeserializeOwned>(path: &Path) -> Option<T> {
    serde_json::from_slice(&fs::read(path).ok()?).ok()
}

pub fn write_json<T: Serialize>(path: &Path, value: &T) -> Result<()> {
    write_atomic(path, &serde_json::to_vec(value)?)
}

/// Replace a file so that a crash leaves either the old or the new content.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("file without a folder")?;
    fs::create_dir_all(folder)?;
    let draft = path.with_extension(DRAFT);
    fs::write(&draft, bytes).with_context(|| format!("write {}", draft.display()))?;
    fs::rename(&draft, path).with_context(|| format!("replace {}", path.display()))
}

/// A file under a temporary name, removed again unless it is published.
pub struct Draft(PathBuf);

impl Draft {
    pub fn create(folder: &Path) -> Result<(Self, File)> {
        static NEXT: AtomicU32 = AtomicU32::new(0);
        fs::create_dir_all(folder)?;
        loop {
            let number = NEXT.fetch_add(1, Ordering::Relaxed);
            let name = format!("{}-{number}.{DRAFT}", std::process::id());
            let path = folder.join(name);
            match File::create_new(&path) {
                Ok(file) => return Ok((Self(path), file)),
                Err(error) if error.kind() == ErrorKind::AlreadyExists => {}
                Err(error) => {
                    return Err(error).with_context(|| format!("create {}", path.display()));
                }
            }
        }
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// Give the file its name. Whatever has that name already stays.
    pub fn publish(self, target: &Path) -> Result<()> {
        move_new(&self.0, target).with_context(|| format!("create {}", target.display()))
    }
}

impl Drop for Draft {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

pub fn millis(time: SystemTime) -> Millis {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as Millis)
}

pub fn now() -> Millis {
    millis(SystemTime::now())
}

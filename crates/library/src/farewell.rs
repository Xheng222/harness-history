//! Deleting sessions for good.
//!
//! A harness can know more about a session than its files, in databases that
//! only it can change safely. It finds a session by its files, so it gets them
//! in a folder that stands in for its home and holds nothing else. Whatever it
//! deletes there, it cannot reach another session.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::Path;
use std::path::PathBuf;

use hh_core::Adapter;
use hh_core::Context;
use hh_core::Eraser;
use hh_core::Result;
use hh_core::Traces;

use crate::catalog::Catalog;
use crate::files;
use crate::pack::Pack;
use crate::pack::PackedFile;
use crate::transit;

/// Deletes a batch of sessions. Each harness is asked once whether it can help,
/// since its program may have to be started.
pub struct Farewell {
    folder: PathBuf,
    harnesses: HashMap<(String, PathBuf), (usize, Result<Traces>)>,
    /// Keys of the sessions that are deleted, and of those among them that the
    /// harness still has records of.
    gone: HashSet<String>,
    leftovers: HashSet<String>,
}

impl Farewell {
    /// `folder` is for temporary files.
    pub fn new(folder: &Path) -> Self {
        Self {
            folder: folder.join(files::now().to_string()),
            harnesses: HashMap::new(),
            gone: HashSet::new(),
            leftovers: HashSet::new(),
        }
    }

    /// Delete a session in the trash. The pack goes last, so that everything
    /// can be tried again after an error.
    pub fn delete(&mut self, key: &str, catalog: &Catalog) -> Result<()> {
        let record = catalog.records.get(key).context("the session is gone")?;
        let pack = record.pack.as_ref();
        let pack = pack.context("move the session to the trash first")?;
        let mut is_clean = true;
        // What the harness knows belongs to the copy that it has in this home,
        // if there is one.
        if catalog.present_in_home(record).is_empty() {
            let next_slot = self.harnesses.len();
            let home_key = (record.harness.clone(), record.adapter.home().to_owned());
            let (slot, traces) = self
                .harnesses
                .entry(home_key)
                .or_insert_with(|| (next_slot, record.adapter.traces()));
            match traces {
                Ok(Traces::None) => {}
                Ok(Traces::Erasable(eraser)) => {
                    let home = self.folder.join(format!("{}-{slot}", record.harness));
                    let is_shared = |thread: &str| catalog.shares(key, thread, &self.gone);
                    let adapter = record.adapter.at(&home);
                    is_clean = erase(pack, &*adapter, &mut **eraser, is_shared)?;
                }
                Ok(Traces::OutOfReach) => is_clean = false,
                Err(error) => anyhow::bail!("{error:#}"),
            }
        }
        fs::remove_file(&pack.path)?;
        self.gone.insert(key.to_owned());
        if !is_clean {
            self.leftovers.insert(key.to_owned());
        }
        Ok(())
    }

    /// Whether the harness still has records of a session that was deleted.
    pub fn left_records_of(&self, key: &str) -> bool {
        self.leftovers.contains(key)
    }
}

impl Drop for Farewell {
    fn drop(&mut self) {
        // The programs work in the folder until they are dropped.
        self.harnesses.clear();
        let _ = fs::remove_dir_all(&self.folder);
    }
}

/// `adapter` is one over the folder that stands in for the home. Returns
/// `false` when nothing was erased, because another session has one of the
/// threads too.
fn erase(
    pack: &Pack,
    adapter: &dyn Adapter,
    eraser: &mut dyn Eraser,
    is_shared: impl Fn(&str) -> bool,
) -> Result<bool> {
    let home = adapter.home();
    let arrived = transit::arrive(pack, adapter, Path::new("erasing/session"), &[]);
    let erased = arrived.and_then(|threads| {
        if threads.iter().any(|thread| is_shared(thread)) {
            return Ok(false);
        }
        let threads: Vec<&str> = threads.iter().map(String::as_str).collect();
        eraser.erase(home, &threads).map(|()| true)
    });
    // The next session must not find anything of this one.
    let files = pack.manifest.files.iter();
    let mut removed = Ok(());
    for file in files.clone().map(PackedFile::relative) {
        match fs::remove_file(home.join(file)) {
            Err(error) if error.kind() != ErrorKind::NotFound => removed = Err(error),
            _ => {}
        }
    }
    transit::remove_empty_folders(home, files);
    let erased = erased?;
    removed?;
    Ok(erased)
}

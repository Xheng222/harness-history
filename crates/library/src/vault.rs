//! The trash, where sessions are kept that were taken out of their harness.

use std::fs::DirEntry;
use std::fs::File;
use std::fs::{self};
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::SystemTime;

use anyhow::ensure;
use hh_core::Adapter;
use hh_core::Context;
use hh_core::Result;
use hh_core::Source;
use hh_core::disk::entries;
use hh_core::disk::move_new;
use rayon::iter::Either;
use rayon::prelude::*;
use serde::Serialize;
use ts_rs::TS;

use crate::Refusal;
use crate::files::DRAFT;
use crate::files::Draft;
use crate::pack::Pack;
use crate::pack::Thread;
use crate::pack::{self};
use crate::transit::Leaving;
use crate::transit::{self};

const EXTENSION: &str = ".tar.zst";

/// Where a session is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum Shelf {
    /// In its harness.
    Active,
    /// Packed by this app.
    Trash,
}

impl Shelf {
    pub fn name(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Trash => "trash",
        }
    }
}

pub struct Vault {
    folder: PathBuf,
}

impl Vault {
    pub fn new(folder: PathBuf) -> Self {
        Self { folder }
    }

    /// Clean up after an earlier run that did not end. Returns what went wrong.
    pub fn settle(&self, adapters: &[Arc<dyn Adapter>]) -> Vec<String> {
        // Without the lock another instance may still be at work.
        let _lock = match self.lock() {
            Ok(lock) => lock,
            Err(error) => return vec![format!("{}: {error:#}", self.folder.display())],
        };
        for entry in entries(&self.trash()).unwrap_or_default() {
            if entry.path().extension().is_some_and(|kind| kind == DRAFT) {
                let _ = fs::remove_file(entry.path());
            }
        }
        let recover = |adapter: &Arc<dyn Adapter>| {
            let find = |place: &Path| Pack::read(self.folder.join(place)).ok();
            let result = transit::recover(adapter.home(), find);
            Some(format!("{}: {:#}", adapter.info().name, result.err()?))
        };
        adapters.iter().filter_map(recover).collect()
    }

    /// Version 0.1 had an archive next to the trash. Its packs count as deleted
    /// now. Returns what could not be moved.
    fn adopt_archive(&self) -> Result<Vec<String>> {
        let archive = self.archive();
        let adopt = |entry: DirEntry| {
            let from = entry.path();
            let to = self.trash().join(entry.file_name());
            if to.exists() {
                let from = from.display();
                return Some(format!(
                    "{from}: the trash has another copy of this session"
                ));
            }
            let file = File::options().write(true).open(&from);
            let moved = file
                .and_then(|file| file.set_modified(SystemTime::now()))
                .and_then(|()| fs::create_dir_all(self.trash()))
                .and_then(|()| move_new(&from, &to));
            Some(format!("{}: {}", from.display(), moved.err()?))
        };
        let packs = entries(&archive).with_context(|| archive.display().to_string())?;
        let problems = packs.into_iter().filter_map(adopt).collect();
        let _ = fs::remove_dir(archive);
        Ok(problems)
    }

    /// Keep other instances of the app from moving sessions while the result is
    /// kept.
    pub fn lock(&self) -> Result<File> {
        fs::create_dir_all(&self.folder)?;
        let mut options = File::options();
        let options = options.create(true).truncate(false).write(true);
        let file = options.open(self.folder.join("lock"))?;
        file.lock()?;
        Ok(file)
    }

    fn archive(&self) -> PathBuf {
        self.folder.join("archive")
    }

    fn trash(&self) -> PathBuf {
        self.folder.join(Shelf::Trash.name())
    }

    /// All packs, and what is wrong with files that are none.
    pub fn list(&self) -> (Vec<Pack>, Vec<String>) {
        let mut paths = Vec::new();
        let mut problems = self
            .adopt_archive()
            .unwrap_or_else(|error| vec![format!("{error:#}")]);
        match entries(&self.trash()) {
            Ok(entries) => paths.extend(entries.into_iter().map(|entry| entry.path())),
            Err(error) => problems.push(format!("{}: {error}", self.trash().display())),
        }
        paths.retain(|path| path.to_string_lossy().ends_with(EXTENSION));
        let (packs, broken): (Vec<Pack>, Vec<String>) =
            paths
                .into_par_iter()
                .partition_map(|path| match read_named(&path) {
                    Ok(pack) => Either::Left(pack),
                    Err(error) => Either::Right(format!("{}: {error:#}", path.display())),
                });
        problems.extend(broken);
        (packs, problems)
    }

    /// Move a session out of its harness.
    ///
    /// The originals are deleted only when the pack is complete in the trash,
    /// and only if they are what was packed. Until then every failure puts them
    /// back. The pack is tried out in `scratch`.
    pub fn store(
        &self,
        adapter: &dyn Adapter,
        session: &str,
        threads: Vec<Thread>,
        scratch: &Path,
    ) -> Result<()> {
        let place = Path::new(Shelf::Trash.name()).join(pack_name(&adapter.info().id, session));
        let target = self.folder.join(&place);
        ensure!(!target.exists(), Refusal::Taken);
        let home = adapter.home();
        let sources: Vec<&Source> = threads.iter().map(|thread| &thread.source).collect();
        let owned = adapter.footprint(&sources)?;
        for path in &owned {
            transit::refuse_links(home, &path.join("inside"))?;
        }

        let thread_ids: Vec<String> = threads
            .iter()
            .map(|thread| thread.source.id.clone())
            .collect();
        let is_live = |live: &std::collections::HashSet<String>| {
            live.contains(session) || thread_ids.iter().any(|id| live.contains(id))
        };

        ensure!(!is_live(&adapter.live()?), Refusal::InUse);
        let (draft, manifest) = pack::write(adapter, session, threads, &self.trash(), scratch)?;
        let leaving = Leaving::take(home, &place, &manifest.files)?;
        let stored = leaving.hold(&manifest.files).and_then(|_held| {
            ensure!(!is_live(&adapter.live()?), Refusal::InUse);
            draft.publish(&target)
        });
        if let Err(error) = stored {
            return Err(leaving.put_back(error));
        }
        leaving.discard();
        transit::remove_empty_folders(home, manifest.files.iter());
        for folder in owned {
            // Harnesses also create folders that stay empty.
            let _ = fs::remove_dir(home.join(folder));
        }
        Ok(())
    }

    /// Delete a pack if the former archive has another one of the session,
    /// which takes its place.
    pub fn give_way(&self, pack: &Pack) -> Result<bool> {
        let name = pack.path.file_name().context("no file name")?;
        let has_other = self.archive().join(name).try_exists()?;
        if has_other {
            fs::remove_file(&pack.path)?;
        }
        Ok(has_other)
    }

    /// Put a session back into its harness and remove the pack. `present` are
    /// threads of it that are there already.
    pub fn restore(&self, pack: &Pack, adapter: &dyn Adapter, present: &[&Source]) -> Result<()> {
        let place = pack.path.strip_prefix(&self.folder)?;
        transit::arrive(pack, adapter, place, present)?;
        fs::remove_file(&pack.path).context("the session was restored, but its pack remains")
    }

    /// Copy a backup next to the packs. It has to be checked before it is
    /// admitted.
    pub fn receive(&self, path: &Path) -> Result<(Draft, Pack)> {
        let draft = pack::copy_to_draft(path, &self.trash())?;
        let pack = Pack::read(draft.path().to_owned())?;
        Ok((draft, pack))
    }

    pub fn admit(&self, draft: Draft, pack: &Pack) -> Result<()> {
        let name = pack_name(&pack.manifest.harness, &pack.manifest.session);
        let target = self.trash().join(name);
        ensure!(!target.exists(), Refusal::Taken);
        draft.publish(&target)
    }
}

/// The name of a pack tells which session it is, so that no two packs can be
/// the same one.
fn read_named(path: &Path) -> Result<Pack> {
    let pack = Pack::read(path.to_owned())?;
    let expected = pack_name(&pack.manifest.harness, &pack.manifest.session);
    ensure!(
        path.file_name() == Some(expected.as_ref()),
        "the file name should be {expected}"
    );
    Ok(pack)
}

pub fn pack_name(harness: &str, session: &str) -> String {
    let safe = |text: &str| -> String {
        text.chars()
            .map(|char| {
                if char.is_alphanumeric() || char == '-' {
                    char
                } else {
                    '_'
                }
            })
            .collect()
    };
    format!("{}-{}{EXTENSION}", safe(harness), safe(session))
}

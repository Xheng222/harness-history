//! Files on their way between a harness and the vault.
//!
//! They pass through a folder inside the harness home, so that every step is a
//! rename on one disk. A session is either in its harness or out of it, and a
//! move that was interrupted can be undone at the next start.

use std::fs::File;
use std::fs::{self};
use std::io::ErrorKind;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use std::time::SystemTime;

use anyhow::ensure;
use hh_core::Adapter;
use hh_core::Context;
use hh_core::Error;
use hh_core::Result;
use hh_core::Source;
use hh_core::disk::move_new;
use hh_core::disk::open_alone;
use rayon::prelude::*;
use walkdir::WalkDir;

use crate::Refusal;
use crate::pack::Pack;
use crate::pack::PackedFile;
use crate::pack::session_files;

const FOLDER: &str = ".harness-history";
const LEAVING: &str = "leaving";
const ARRIVING: &str = "arriving";
const FILES: &str = "home";
/// Marks originals that are no longer needed.
const DONE: &str = "done";

/// The original files of a session, taken out of the harness but not deleted
/// yet.
pub struct Leaving<'a> {
    home: &'a Path,
    folder: PathBuf,
}

impl<'a> Leaving<'a> {
    /// `place` names the pack that will hold the files. All of them are taken,
    /// or none.
    pub fn take(home: &'a Path, place: &Path, files: &[PackedFile]) -> Result<Self> {
        let folder = Path::new(FOLDER).join(LEAVING).join(place);
        refuse_links(home, &folder.join(FILES))?;
        let leaving = Self {
            home,
            folder: home.join(folder),
        };
        ensure!(
            !leaving.folder.exists(),
            "files of the session are still in {}",
            leaving.folder.display()
        );
        let taken = files.iter().try_for_each(|file| {
            let path = file.relative();
            refuse_links(home, &path)?;
            let to = leaving.folder.join(FILES).join(&path);
            fs::create_dir_all(to.parent().context("no folder")?)?;
            fs::rename(home.join(&path), to)
                .with_context(|| format!("{} is in use", path.display()))
        });
        match taken {
            Ok(()) => Ok(leaving),
            Err(error) => Err(leaving.put_back(error)),
        }
    }

    /// Make sure that the files are what was packed and stay so as long as the
    /// result is kept. A program that has one of them open could still write to
    /// it.
    pub fn hold(&self, files: &[PackedFile]) -> Result<Vec<File>> {
        let hold = |file: &PackedFile| {
            let path = file.relative();
            let held = open_alone(&self.folder.join(FILES).join(&path))
                .with_context(|| format!("{} is in use", path.display()))?;
            ensure!(
                file.is_unchanged(&held)?,
                "the session changed while it was being packed"
            );
            Ok(held)
        };
        files.iter().map(hold).collect()
    }

    /// Return the files to the harness because of an error.
    pub fn put_back(self, error: anyhow::Error) -> anyhow::Error {
        match put_back(self.home, &self.folder) {
            Ok(()) => error,
            Err(stuck) => error.context(format!("{stuck:#}")),
        }
    }

    /// Delete the files, which are in the vault now. What cannot be deleted at
    /// the moment is deleted at the next start.
    pub fn discard(self) {
        let _ = File::create(self.folder.join(DONE));
        clear(self.home, &self.folder);
    }
}

/// Put the files of a pack into the harness. `present` are threads of the
/// session that are there already.
///
/// Nothing is placed when a file would meet another one with different content.
/// Files with the same content are accepted, so that a restore that was
/// interrupted can be repeated. The main thread comes last, because the harness
/// ignores the other files without it.
///
/// Returns the ids of the threads that are in these files, the main one first.
/// The manifest may name others.
pub fn arrive(
    pack: &Pack,
    adapter: &dyn Adapter,
    place: &Path,
    present: &[&Source],
) -> Result<Vec<String>> {
    let home = adapter.home();
    let folder = Path::new(FOLDER).join(ARRIVING).join(place);
    refuse_links(home, &folder.join(FILES))?;
    let folder = home.join(folder);
    if folder.exists() {
        fs::remove_dir_all(&folder)?;
    }
    let from = folder.join(FILES);
    let result = pack.unpack(adapter, &from).and_then(|unpacked| {
        let mut threads = unpacked.discover()?;
        threads.retain(|thread| thread.session == pack.manifest.session);
        threads.sort_by_key(|thread| thread.parent.is_some());
        place_files(pack, adapter, &from, present)?;
        Ok(threads.into_iter().map(|thread| thread.id).collect())
    });
    clear(home, &folder);
    result
}

fn place_files(pack: &Pack, adapter: &dyn Adapter, from: &Path, present: &[&Source]) -> Result<()> {
    let home = adapter.home();
    let paths: Vec<PathBuf> = pack
        .manifest
        .files
        .iter()
        .map(PackedFile::relative)
        .collect();
    if !present.is_empty() {
        ensure!(
            present.iter().all(|source| source.path.starts_with(home)),
            Refusal::Taken
        );
        for file in session_files(adapter, present)? {
            let path = file.relative();
            let is_known = paths.contains(&path) && is_same(&from.join(&path), &home.join(&path))?;
            ensure!(is_known, Refusal::Taken);
        }
    }
    for path in &paths {
        refuse_links(home, path)?;
        let to = home.join(path);
        ensure!(
            !to.try_exists()? || is_same(&from.join(path), &to)?,
            "{} already exists",
            to.display()
        );
    }
    let retention = adapter.retention();
    paths.par_iter().try_for_each(|path| {
        let file = File::options().write(true).open(from.join(path))?;
        let age = file.metadata()?.modified()?.elapsed().unwrap_or_default();
        // An old session would be deleted by the harness soon after it is back.
        if retention.is_some_and(|retention| age > retention / 2) {
            file.set_modified(SystemTime::now())?;
        }
        file.sync_all()
    })?;
    let mut last = paths.iter().rev();
    last.try_for_each(|path| put(&from.join(path), &home.join(path)))
}

/// Finish or undo what an earlier run left behind. `find` looks up the pack for
/// a place.
pub fn recover(home: &Path, find: impl Fn(&Path) -> Option<Pack>) -> Result<()> {
    let transit = Path::new(FOLDER);
    for folder in [LEAVING, ARRIVING] {
        refuse_links(home, &transit.join(folder).join(FILES))?;
    }
    let transit = home.join(transit);
    if !transit.exists() {
        return Ok(());
    }
    // Everything in there is still in its pack.
    let _ = fs::remove_dir_all(transit.join(ARRIVING));
    let leaving = transit.join(LEAVING);
    let mut result = Ok(());
    let places = WalkDir::new(&leaving).min_depth(2).max_depth(2);
    for folder in places.into_iter().filter(|_| leaving.exists()) {
        let folder = folder?;
        let folder = folder.path();
        let is_done = || -> Result<bool> {
            let files = folder.join(FILES);
            Ok(folder.join(DONE).exists()
                || match find(folder.strip_prefix(&leaving)?) {
                    Some(pack) => pack.holds(&files).unwrap_or(false),
                    None => false,
                })
        };
        if is_done()? {
            clear(home, folder);
        } else {
            result = put_back(home, folder).and(result);
        }
    }
    let _ = fs::remove_dir(&leaving);
    let _ = fs::remove_dir(&transit);
    result
}

/// Move everything in a transit folder back. A folder is removed only when it
/// is empty.
fn put_back(home: &Path, folder: &Path) -> Result<()> {
    let files = folder.join(FILES);
    let mut result = Ok(());
    if files.try_exists()? {
        for entry in WalkDir::new(&files).contents_first(true) {
            let moved = entry.map_err(Error::from).and_then(|entry| {
                if entry.file_type().is_dir() {
                    return Ok(fs::remove_dir(entry.path())?);
                }
                let path = entry.path().strip_prefix(&files)?;
                refuse_links(home, path)?;
                put(entry.path(), &home.join(path))
            });
            result = result.and(moved);
        }
    }
    result.with_context(|| format!("files of the session are still in {}", folder.display()))?;
    clear(home, folder);
    Ok(())
}

/// Move a file to its place. One that is there already with the same content is
/// left.
fn put(from: &Path, to: &Path) -> Result<()> {
    fs::create_dir_all(to.parent().context("no folder")?)?;
    match move_new(from, to) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == ErrorKind::AlreadyExists && is_same(from, to)? => {
            Ok(fs::remove_file(from)?)
        }
        Err(error) => Err(error).with_context(|| format!("create {}", to.display())),
    }
}

fn is_same(a: &Path, b: &Path) -> Result<bool> {
    if fs::symlink_metadata(a)?.len() != fs::symlink_metadata(b)?.len() {
        return Ok(false);
    }
    let (mut a, mut b) = (File::open(a)?, File::open(b)?);
    let (mut left, mut right) = (vec![0; 1 << 16], vec![0; 1 << 16]);
    loop {
        let read = a.read(&mut left)?;
        if read == 0 {
            return Ok(true);
        }
        if b.read_exact(&mut right[..read]).is_err() || left[..read] != right[..read] {
            return Ok(false);
        }
    }
}

/// Files behind a link are somewhere else, where they may belong to something
/// else too. The path itself is not looked at.
pub fn refuse_links(home: &Path, path: &Path) -> Result<()> {
    let folders = path.ancestors().skip(1).map(|folder| home.join(folder));
    for folder in folders.take_while(|folder| folder != home) {
        match fs::symlink_metadata(&folder) {
            Ok(metadata) => ensure!(!metadata.is_symlink(), "{} is a link", folder.display()),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

/// Remove folders that files were taken from, as far as they are empty now. The
/// folders directly in the home belong to the harness.
pub fn remove_empty_folders<'a>(home: &Path, files: impl Iterator<Item = &'a PackedFile>) {
    let mut folders: Vec<PathBuf> = files
        .flat_map(|file| {
            let path = file.relative();
            let folders = path.ancestors().skip(1).map(Path::to_owned);
            folders.collect::<Vec<_>>()
        })
        .filter(|folder| folder.components().count() > 1)
        .collect();
    folders.sort_by_key(|folder| std::cmp::Reverse(folder.components().count()));
    folders.dedup();
    for folder in folders {
        let _ = fs::remove_dir(home.join(folder));
    }
}

/// Remove a transit folder and those above it when nothing else is in them. The
/// mark goes last, so that a file that cannot be deleted now is still known to
/// be of no use.
fn clear(home: &Path, folder: &Path) {
    let files = folder.join(FILES);
    if !files.exists() || fs::remove_dir_all(files).is_ok() {
        let _ = fs::remove_dir_all(folder);
    }
    for folder in folder
        .ancestors()
        .skip(1)
        .take_while(|folder| *folder != home)
    {
        let _ = fs::remove_dir(folder);
    }
}

//! A session in one `.tar.zst` file that ordinary tools can open.
//!
//! `manifest.json` comes first, then the files of the session under `home/`,
//! laid out as in the home directory of the harness. A pack is complete on its
//! own: it can be copied away as a backup and imported on another machine.
//!
//! Packs can come from elsewhere. One is accepted only when it holds exactly
//! the files its manifest names, and when the adapter agrees that they belong
//! to the session.

use std::collections::HashMap;
use std::collections::HashSet;
use std::fs::File;
use std::fs::{self};
use std::io::BufReader;
use std::io::BufWriter;
use std::io::Read;
use std::io::Write;
use std::io::{self};
use std::path::Component;
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use std::time::SystemTime;
use std::time::UNIX_EPOCH;

use anyhow::ensure;
use hh_core::Adapter;
use hh_core::Context;
use hh_core::Millis;
use hh_core::Result;
use hh_core::Source;
use hh_core::Summary;
use serde::Deserialize;
use serde::Serialize;
use walkdir::WalkDir;
use xxhash_rust::xxh3::Xxh3Default;

use crate::files::Draft;
use crate::files::millis;
use crate::vault::Shelf;

const FORMAT: u32 = 1;
const MANIFEST: &str = "manifest.json";
const HOME: &str = "home";
/// Enough for history, which repeats itself a lot. Higher levels gain little.
const LEVEL: i32 = 6;
/// Matches are searched 128 MB back, so that contexts repeated across a session
/// collapse.
const WINDOW_LOG: u32 = 27;
/// Below this size threads and a large window cost more than they gain.
const LARGE: u64 = 4 << 20;

#[derive(Clone, Serialize, Deserialize)]
pub struct Manifest {
    format: u32,
    pub harness: String,
    pub session: String,
    /// Home directory the session was taken from.
    pub home: PathBuf,
    /// The main thread comes first.
    pub threads: Vec<Thread>,
    /// The file of the main thread comes first.
    pub files: Vec<PackedFile>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Thread {
    pub source: Source,
    pub summary: Summary,
}

#[derive(Clone, PartialEq, Serialize, Deserialize)]
pub struct PackedFile {
    /// Relative to the home directory, with forward slashes.
    path: String,
    pub bytes: u64,
    /// Nanoseconds since the Unix epoch.
    modified: i64,
}

#[derive(Clone)]
pub struct Pack {
    pub path: PathBuf,
    pub shelf: Shelf,
    pub manifest: Manifest,
    pub bytes: u64,
    /// When the session was put on this shelf.
    pub stored_at: Millis,
}

impl Pack {
    pub fn read(path: PathBuf, shelf: Shelf) -> Result<Self> {
        let metadata = fs::metadata(&path)?;
        let mut archive = open(&path)?;
        let mut first = archive.entries()?.next().context("empty pack")??;
        ensure!(
            first.path()?.as_ref() == Path::new(MANIFEST),
            "not a session pack"
        );
        let mut json = Vec::new();
        first.read_to_end(&mut json)?;
        let manifest: Manifest = serde_json::from_slice(&json)?;
        ensure!(manifest.format == FORMAT, "made by a newer version");
        ensure!(
            !manifest.threads.is_empty() && !manifest.files.is_empty(),
            "the pack is empty"
        );
        for file in &manifest.files {
            relative(&file.path)?;
        }
        Ok(Self {
            path,
            shelf,
            manifest,
            bytes: metadata.len(),
            stored_at: millis(metadata.modified()?),
        })
    }

    /// Extract the files into a new folder that mirrors the home, and read them
    /// through the adapter there. Nothing is left behind when the pack is not
    /// in order.
    pub fn unpack(&self, adapter: &dyn Adapter, folder: &Path) -> Result<Arc<dyn Adapter>> {
        let unpacked = adapter.at(folder);
        let result = self
            .extract(folder)
            .and_then(|_| self.belongs_to_session(&*unpacked));
        if result.is_err() {
            let _ = fs::remove_dir_all(folder);
        }
        result.map(|()| unpacked)
    }

    /// Returns a hash per file.
    fn extract(&self, folder: &Path) -> Result<Vec<u64>> {
        read_files(&self.path, &self.manifest, |file, content| {
            let target = folder.join(file.relative());
            fs::create_dir_all(target.parent().context("no folder")?)?;
            let mut out = File::create_new(&target)
                .with_context(|| format!("create {}", target.display()))?;
            io::copy(content, &mut out)?;
            let modified = Duration::from_nanos(file.modified.max(0) as u64);
            Ok(out.set_modified(UNIX_EPOCH + modified)?)
        })
    }

    fn belongs_to_session(&self, unpacked: &dyn Adapter) -> Result<()> {
        let mut sources = unpacked.discover()?;
        sources.retain(|source| source.session == self.manifest.session);
        let sources: Vec<&Source> = sources.iter().collect();
        let mains = sources.iter().filter(|source| source.parent.is_none());
        ensure!(mains.count() == 1, "the pack needs one main thread");
        let owned = session_files(unpacked, &sources)?;
        let owned: HashSet<&str> = owned.iter().map(|file| file.path.as_str()).collect();
        let foreign = |file: &&PackedFile| !owned.contains(file.path.as_str());
        match self.manifest.files.iter().find(foreign) {
            Some(file) => anyhow::bail!("{} does not belong to the session", file.path),
            None => Ok(()),
        }
    }

    /// Read the whole pack to see that nothing is missing.
    pub fn verify(&self) -> Result<Vec<u64>> {
        read_files(&self.path, &self.manifest, drain)
    }

    /// Whether the pack is in order and has every file in a folder that mirrors
    /// the home.
    pub fn holds(&self, folder: &Path) -> Result<bool> {
        let files = self.manifest.files.iter().map(PackedFile::relative);
        let packed: HashMap<PathBuf, u64> = files.zip(self.verify()?).collect();
        for entry in WalkDir::new(folder) {
            let entry = entry?;
            if entry.file_type().is_dir() {
                continue;
            }
            let mut content = Hashing::new(File::open(entry.path())?);
            io::copy(&mut content, &mut io::sink())?;
            if packed.get(entry.path().strip_prefix(folder)?) != Some(&content.hash.digest()) {
                return Ok(false);
            }
        }
        Ok(true)
    }

    /// Write a copy with another name.
    pub fn copy(&self, target: &Path) -> Result<()> {
        let draft = copy_to_draft(&self.path, target.parent().context("no folder")?)?;
        Self::read(draft.path().to_owned(), self.shelf)?.verify()?;
        draft.publish(target)
    }
}

impl PackedFile {
    /// The path is checked when a manifest is read.
    pub fn relative(&self) -> PathBuf {
        self.path.split('/').collect()
    }

    /// Whether an open file is still what was packed.
    pub fn is_unchanged(&self, file: &File) -> Result<bool> {
        let metadata = file.metadata()?;
        Ok(metadata.len() == self.bytes && nanos(metadata.modified()?) == self.modified)
    }
}

/// Write the pack of a session, and unpack it into `scratch` to see that it can
/// be restored. It has no name yet.
pub fn write(
    adapter: &dyn Adapter,
    session: &str,
    threads: Vec<Thread>,
    folder: &Path,
    scratch: &Path,
) -> Result<(Draft, Manifest)> {
    let sources: Vec<&Source> = threads.iter().map(|thread| &thread.source).collect();
    let manifest = Manifest {
        format: FORMAT,
        harness: adapter.info().id,
        session: session.to_owned(),
        home: adapter.home().to_owned(),
        files: session_files(adapter, &sources)?,
        threads,
    };
    let (draft, file) = Draft::create(folder)?;
    let written = write_tar(adapter.home(), &manifest, file)?;
    let pack = Pack::read(draft.path().to_owned(), Shelf::Archive)?;
    let _ = fs::remove_dir_all(scratch);
    let read = pack.extract(scratch).and_then(|read| {
        pack.belongs_to_session(&*adapter.at(scratch))?;
        Ok(read)
    });
    let _ = fs::remove_dir_all(scratch);
    ensure!(written == read?, "the pack could not be verified");
    Ok((draft, manifest))
}

pub fn copy_to_draft(pack: &Path, folder: &Path) -> Result<Draft> {
    let mut source = File::open(pack).with_context(|| format!("open {}", pack.display()))?;
    let (draft, mut file) = Draft::create(folder)?;
    io::copy(&mut source, &mut file)?;
    file.sync_all()?;
    Ok(draft)
}

/// The files of a session, the one of the main thread first. Links are left
/// out.
pub fn session_files(adapter: &dyn Adapter, sources: &[&Source]) -> Result<Vec<PackedFile>> {
    let home = adapter.home();
    let main = sources.iter().find(|source| source.parent.is_none());
    let main = main.context("the main thread is missing")?;
    let main = main.path.strip_prefix(home)?.to_owned();
    let footprint = adapter.footprint(sources)?;
    let mut seen = HashSet::new();
    let mut files = Vec::new();
    for path in std::iter::once(&main).chain(&footprint) {
        for entry in WalkDir::new(home.join(path))
            .follow_root_links(false)
            .sort_by_file_name()
        {
            let entry = entry?;
            if !entry.file_type().is_file() || !seen.insert(entry.path().to_owned()) {
                continue;
            }
            let metadata = entry.metadata()?;
            let path = entry.path().strip_prefix(home)?;
            let parts: Option<Vec<&str>> = path.iter().map(|part| part.to_str()).collect();
            files.push(PackedFile {
                path: parts.context("a file name is not Unicode")?.join("/"),
                bytes: metadata.len(),
                modified: nanos(metadata.modified()?),
            });
        }
    }
    let first = files.first().map(PackedFile::relative);
    ensure!(first == Some(main), "the thread file is a link");
    Ok(files)
}

/// Returns a hash per file, in order. A file that grows meanwhile is packed as
/// it was.
fn write_tar(home: &Path, manifest: &Manifest, target: File) -> Result<Vec<u64>> {
    let mut encoder = zstd::Encoder::new(BufWriter::new(target), LEVEL)?;
    encoder.include_checksum(true)?;
    if manifest.files.iter().map(|file| file.bytes).sum::<u64>() > LARGE {
        encoder.long_distance_matching(true)?;
        encoder.window_log(WINDOW_LOG)?;
        let workers = std::thread::available_parallelism().map_or(1, |count| count.get() / 2);
        encoder.multithread(workers.max(1) as u32)?;
    }
    let mut archive = tar::Builder::new(encoder);
    let json = serde_json::to_vec(manifest)?;
    append(
        &mut archive,
        MANIFEST,
        json.len() as u64,
        nanos(SystemTime::now()),
        &json[..],
    )?;
    let mut hashes = Vec::new();
    for file in &manifest.files {
        let path = home.join(file.relative());
        let source = File::open(&path).with_context(|| format!("open {}", path.display()))?;
        let mut source = Hashing::new(BufReader::with_capacity(1 << 20, source).take(file.bytes));
        append(
            &mut archive,
            &format!("{HOME}/{}", file.path),
            file.bytes,
            file.modified,
            &mut source,
        )?;
        ensure!(
            source.bytes == file.bytes,
            "{} was shortened",
            path.display()
        );
        hashes.push(source.hash.digest());
    }
    let mut writer = archive.into_inner()?.finish()?;
    writer.flush()?;
    writer.get_ref().sync_all()?;
    Ok(hashes)
}

fn append(
    archive: &mut tar::Builder<impl Write>,
    path: &str,
    bytes: u64,
    modified: i64,
    content: impl Read,
) -> Result<()> {
    let mut header = tar::Header::new_gnu();
    header.set_size(bytes);
    header.set_mode(0o644);
    header.set_mtime((modified / 1_000_000_000).max(0) as u64);
    Ok(archive.append_data(&mut header, path, content)?)
}

/// Read a pack to its very end, which checks the zstd checksum, and hand out
/// its files. They must be exactly those of the manifest. Returns a hash per
/// file.
fn read_files(
    path: &Path,
    manifest: &Manifest,
    mut take: impl FnMut(&PackedFile, &mut dyn Read) -> Result<()>,
) -> Result<Vec<u64>> {
    let mut archive = open(path)?;
    let mut expected = manifest.files.iter();
    let mut hashes = Vec::new();
    for entry in archive.entries()?.skip(1) {
        let entry = entry?;
        let file = expected
            .next()
            .context("the pack holds more than its manifest names")?;
        let is_expected = entry.header().entry_type().is_file()
            && entry.path()?.as_ref() == Path::new(HOME).join(file.relative());
        ensure!(is_expected, "the pack does not match its manifest");
        let mut content = Hashing::new(entry);
        take(file, &mut content)?;
        ensure!(content.bytes == file.bytes, "{} is incomplete", file.path);
        hashes.push(content.hash.digest());
    }
    ensure!(expected.next().is_none(), "files are missing in the pack");
    io::copy(&mut archive.into_inner(), &mut io::sink())?;
    Ok(hashes)
}

fn drain(_: &PackedFile, content: &mut dyn Read) -> Result<()> {
    Ok(io::copy(content, &mut io::sink()).map(drop)?)
}

fn open(path: &Path) -> Result<tar::Archive<impl Read + use<>>> {
    let file = File::open(path).with_context(|| format!("open {}", path.display()))?;
    let mut decoder = zstd::Decoder::new(file)?;
    decoder.window_log_max(WINDOW_LOG)?;
    Ok(tar::Archive::new(decoder))
}

/// Refuses a path that would lead out of the home.
fn relative(path: &str) -> Result<()> {
    let is_plain = |part: &str| {
        let mut components = Path::new(part).components();
        matches!(components.next(), Some(Component::Normal(name)) if name == part)
            && components.next().is_none()
            && !part.contains(['\\', ':'])
    };
    ensure!(path.split('/').all(is_plain), "unsafe path in pack");
    Ok(())
}

fn nanos(time: SystemTime) -> i64 {
    time.duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_nanos() as i64)
}

struct Hashing<R> {
    inner: R,
    hash: Xxh3Default,
    bytes: u64,
}

impl<R> Hashing<R> {
    fn new(inner: R) -> Self {
        Self {
            inner,
            hash: Xxh3Default::new(),
            bytes: 0,
        }
    }
}

impl<R: Read> Read for Hashing<R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let read = self.inner.read(buffer)?;
        self.hash.update(&buffer[..read]);
        self.bytes += read as u64;
        Ok(read)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_paths_out_of_the_home() {
        assert!(relative("projects/a/b.jsonl").is_ok());
        for path in [
            "../x",
            "a/../../x",
            "/etc/x",
            "C:\\x",
            "C:/x",
            "a//b",
            "a/.",
            "",
        ] {
            assert!(relative(path).is_err(), "{path}");
        }
    }
}

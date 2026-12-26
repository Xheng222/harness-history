//! File operations that the standard library does not have.

use std::fs::DirEntry;
use std::fs::File;
use std::fs::{self};
use std::io;
use std::path::Path;

/// What is in a folder. One that does not exist is empty, but one that cannot
/// be read is an error: what is in it may matter.
pub fn entries(folder: &Path) -> io::Result<Vec<DirEntry>> {
    match fs::read_dir(folder) {
        Ok(entries) => entries.collect(),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error),
    }
}

/// Rename a file, but fail when the new name is taken. The new name is on disk
/// when this returns.
#[cfg(windows)]
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;

    use windows_sys::Win32::Storage::FileSystem::MOVEFILE_WRITE_THROUGH;
    use windows_sys::Win32::Storage::FileSystem::MoveFileExW;

    /// Paths of any length have to be absolute and carry a prefix.
    fn wide(path: &Path) -> io::Result<Vec<u16>> {
        let path = std::path::absolute(path)?;
        let text: Vec<u16> = path.as_os_str().encode_wide().collect();
        let slashes = |count| {
            text.iter()
                .take(count)
                .all(|char| *char == u16::from(b'\\'))
        };
        let (prefix, rest) = match &text[..] {
            [_, _, mark, _, ..] if slashes(2) && b"?.".map(u16::from).contains(mark) => ("", 0),
            _ if slashes(2) => (r"\\?\UNC\", 2),
            _ => (r"\\?\", 0),
        };
        let prefix = prefix.encode_utf16();
        Ok(prefix
            .chain(text[rest..].iter().copied())
            .chain([0])
            .collect())
    }

    let (from, to) = (wide(from)?, wide(to)?);
    // SAFETY: both are null terminated and outlive the call.
    match unsafe { MoveFileExW(from.as_ptr(), to.as_ptr(), MOVEFILE_WRITE_THROUGH) } {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Rename a file, but fail when the new name is taken. The new name is on disk
/// when this returns.
#[cfg(unix)]
pub fn move_new(from: &Path, to: &Path) -> io::Result<()> {
    fs::hard_link(from, to)?;
    fs::remove_file(from)?;
    match to.parent() {
        Some(folder) => File::open(folder)?.sync_all(),
        None => Ok(()),
    }
}

/// Open a file that nobody else has open, and keep it that way. Only Windows
/// can tell.
pub fn open_alone(path: &Path) -> io::Result<File> {
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.share_mode(0);
    }
    options.open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn moves_only_to_a_free_name() {
        let folder = tempfile::tempdir().unwrap();
        // Longer than the classic limit of Windows.
        let deep = folder.path().join("a".repeat(120)).join("b".repeat(120));
        fs::create_dir_all(&deep).unwrap();
        let (one, two) = (deep.join("one.txt"), deep.join("two.txt"));
        fs::write(&one, "1").unwrap();
        move_new(&one, &two).unwrap();
        assert_eq!(fs::read_to_string(&two).unwrap(), "1");
        fs::write(&one, "new").unwrap();
        let error = move_new(&one, &two).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&two).unwrap(), "1");
    }

    #[cfg(windows)]
    #[test]
    fn notices_other_handles() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("log.jsonl");
        let writer = File::create(&path).unwrap();
        assert!(open_alone(&path).is_err());
        drop(writer);
        let _alone = open_alone(&path).unwrap();
        assert!(File::open(&path).is_err());
    }
}

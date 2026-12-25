//! The private folder of one check or read: where git's new objects go, and the copy of the
//! index a read works on. The daemon's own file work is bounded as git is: only regular files
//! are read, and no open waits.

use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::process::{Halt, Limit};
use super::program::os;

const INDEX_MAX_BYTES: u64 = 512 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;

/// Makes `root` empty and only the daemon's: what an earlier daemon left goes.
pub(super) fn clear(root: &Path) -> io::Result<()> {
    match fs::remove_dir_all(root) {
        Err(error) if error.kind() != ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    DirBuilder::new().recursive(true).mode(0o700).create(root)
}

/// Removed when the check or read ends.
pub(super) struct PrivateFolder {
    folder: PathBuf,
}

impl PrivateFolder {
    pub fn new(root: &Path) -> io::Result<PrivateFolder> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let folder = root.join(NEXT.fetch_add(1, Ordering::Relaxed).to_string());
        DirBuilder::new().mode(0o700).create(&folder)?;
        let private = PrivateFolder { folder };
        DirBuilder::new().mode(0o700).create(private.objects())?;
        Ok(private)
    }

    pub fn objects(&self) -> PathBuf {
        self.folder.join("objects")
    }

    pub fn index(&self) -> PathBuf {
        self.folder.join("index")
    }

    /// Copies the repository's index, if it has one, with its modified time: git decides by it
    /// whether to look into a file saved in the same instant.
    pub fn copy_index(&self, source: &Path, limit: &Limit<'_>) -> Result<(), Halt> {
        let mut from = match open(source, 0) {
            Ok(from) => from,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(_) => return Err(Halt::Broken),
        };
        let about = from.metadata().map_err(|_| Halt::Broken)?;
        if !about.is_file() || about.len() > INDEX_MAX_BYTES {
            return Err(Halt::Broken);
        }
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(self.index())
            .map_err(|_| Halt::Broken)?;
        let mut buffer = vec![0; CHUNK];
        let mut copied = 0;
        loop {
            limit.check()?;
            let read = from.read(&mut buffer).map_err(|_| Halt::Broken)?;
            if read == 0 {
                break;
            }
            copied += read as u64;
            if copied > INDEX_MAX_BYTES {
                return Err(Halt::Broken);
            }
            to.write_all(&buffer[..read]).map_err(|_| Halt::Broken)?;
        }
        let modified = about.modified().map_err(|_| Halt::Broken)?;
        to.set_modified(modified).map_err(|_| Halt::Broken)
    }
}

impl Drop for PrivateFolder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.folder);
    }
}

fn open(path: &Path, flags: i32) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | flags)
        .open(path)
}

/// What the daemon finds at a path git listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    /// A file git can read, with its index mode, or a link, which needs no opening.
    Readable(&'static str),
    Folder,
    /// It isn't there any more.
    Gone,
    /// Something that can't be opened, or that opening would wait on.
    Unreadable,
}

/// Looks at `path`, given from `top` in git's bytes, without following a link.
pub(super) fn look(top: &Path, path: &[u8]) -> Found {
    let path = top.join(os(path));
    let about = match fs::symlink_metadata(&path) {
        Ok(about) => about,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Found::Gone
        }
        Err(_) => return Found::Unreadable,
    };
    if about.is_symlink() {
        return Found::Readable("120000");
    }
    if about.is_dir() {
        return Found::Folder;
    }
    if !about.is_file() {
        return Found::Unreadable;
    }
    let opened = open(&path, libc::O_NOFOLLOW).and_then(|file| file.metadata());
    match opened {
        Ok(about) if about.is_file() => {
            let runs = std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o111 != 0;
            Found::Readable(if runs { "100755" } else { "100644" })
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Found::Gone,
        _ => Found::Unreadable,
    }
}

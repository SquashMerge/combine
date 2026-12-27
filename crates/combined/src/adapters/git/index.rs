//! The private folder of one check or read: where git's new objects go, and the copy of the
//! index a read works on. The daemon's own file work is bounded as git is: only regular files
//! are read, no open waits, and no link a repository holds is followed.

use std::fs::{self, DirBuilder, File, Metadata, OpenOptions};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::process::{Halt, Limit};
use super::program::os;

const INDEX_MAX_BYTES: u64 = 512 * 1024 * 1024;
const CHUNK: usize = 1024 * 1024;
/// Refuses to open through a link: on macOS in any part of the path, elsewhere in its last,
/// with the parts before it walked by [`reach`].
#[cfg(target_os = "macos")]
const UNLINKED: i32 = libc::O_NOFOLLOW_ANY;
#[cfg(not(target_os = "macos"))]
const UNLINKED: i32 = libc::O_NOFOLLOW;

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
    /// whether to look into a file saved in the same instant. A link there isn't followed.
    pub fn copy_index(&self, source: &Path, limit: &Limit<'_>) -> Result<(), Halt> {
        let mut from = match open(source, UNLINKED) {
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

/// A path git listed, reached from the top folder. `folder` holds open what `path` goes
/// through.
struct Reached {
    path: PathBuf,
    _folder: Option<File>,
}

/// Steps from `top` to the folder of `path`, opening each from the one before it, so that none
/// can be a link, also one put there meanwhile.
#[cfg(target_os = "linux")]
fn reach(top: &Path, path: &[u8]) -> io::Result<Reached> {
    use std::os::fd::AsRawFd;

    let through = |folder: &File| PathBuf::from(format!("/proc/self/fd/{}", folder.as_raw_fd()));
    let step = |folder: &Path, flags: i32| {
        OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_PATH | libc::O_DIRECTORY | flags)
            .open(folder)
    };
    let mut names = path.split(|byte| *byte == b'/');
    let name = names.next_back().unwrap_or_default();
    let mut folder = step(top, 0)?;
    for part in names {
        folder = step(&through(&folder).join(os(part)), libc::O_NOFOLLOW)?;
    }
    Ok(Reached {
        path: through(&folder).join(os(name)),
        _folder: Some(folder),
    })
}

/// Looks at each folder from `top` to the one of `path`. macOS has no way to a file from an
/// open folder, so only an open of the path itself is safe from a link put there meanwhile.
#[cfg(not(target_os = "linux"))]
fn reach(top: &Path, path: &[u8]) -> io::Result<Reached> {
    let mut folder = top.to_path_buf();
    let mut names = path.split(|byte| *byte == b'/');
    let name = names.next_back().unwrap_or_default();
    for part in names {
        folder.push(os(part));
        if !fs::symlink_metadata(&folder)?.is_dir() {
            return Err(ErrorKind::NotADirectory.into());
        }
    }
    folder.push(os(name));
    Ok(Reached {
        path: folder,
        _folder: None,
    })
}

/// What `lstat` says of a path git listed. Behind a link there is nothing, as git sees it.
pub(super) fn metadata(top: &Path, path: &[u8]) -> io::Result<Metadata> {
    fs::symlink_metadata(reach(top, path)?.path)
}

/// What the daemon finds at a path git listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Found {
    /// A file git can read or a link, which needs no opening, with its index mode and its
    /// length.
    Readable(&'static str, u64),
    Folder,
    /// It isn't there any more.
    Gone,
    /// Something that can't be opened, or that opening would wait on.
    Unreadable,
}

/// Looks at `path`, given from `top` in git's bytes, without following a link.
pub(super) fn look(top: &Path, path: &[u8]) -> Found {
    let looked = reach(top, path).and_then(|reached| {
        let about = fs::symlink_metadata(&reached.path)?;
        Ok((reached, about))
    });
    let (reached, about) = match looked {
        Ok(looked) => looked,
        Err(error) if matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Found::Gone
        }
        Err(_) => return Found::Unreadable,
    };
    if about.is_symlink() {
        return Found::Readable("120000", about.len());
    }
    if about.is_dir() {
        return Found::Folder;
    }
    if !about.is_file() {
        return Found::Unreadable;
    }
    let opened = open(&reached.path, UNLINKED).and_then(|file| file.metadata());
    match opened {
        Ok(about) if about.is_file() => {
            let runs = std::os::unix::fs::PermissionsExt::mode(&about.permissions()) & 0o111 != 0;
            Found::Readable(if runs { "100755" } else { "100644" }, about.len())
        }
        Err(error) if error.kind() == ErrorKind::NotFound => Found::Gone,
        _ => Found::Unreadable,
    }
}

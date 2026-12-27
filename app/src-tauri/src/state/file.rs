//! One file of the app's state on disk: the lock its writers share, and the write that replaces it.

use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAX_TEMP_ATTEMPTS: u64 = 16;

pub(super) static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Reads at most one byte past `limit`, so an oversized file is seen without reading it whole.
/// `None` means there is no file.
pub(super) fn read_bounded(path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let file = match fs::File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

pub(super) struct StateFile {
    path: PathBuf,
}

impl StateFile {
    pub(super) fn new(path: PathBuf) -> StateFile {
        StateFile { path }
    }

    pub(super) fn path(&self) -> &Path {
        &self.path
    }

    fn name(&self) -> String {
        self.path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default()
    }

    /// `<state file>.lock`, next to the state file.
    pub(super) fn lock_path(&self) -> PathBuf {
        self.path.with_file_name(format!("{}.lock", self.name()))
    }

    /// Takes an exclusive advisory lock on the lock file, so concurrent stores and processes
    /// serialize their whole read and write, including the first write to a missing state file.
    /// The lock file is created (mode 0600), with its directory, on first use and is never renamed
    /// or removed, so every writer locks the same inode. A symlink or anything but a regular file
    /// at its path is refused. The lock is held until the returned file is dropped.
    pub(super) fn lock(&self) -> io::Result<fs::File> {
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir)?;
        }
        let path = self.lock_path();
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)?;
        let held = file.metadata()?;
        let at_path = fs::symlink_metadata(&path)?;
        if !at_path.file_type().is_file()
            || (at_path.dev(), at_path.ino()) != (held.dev(), held.ino())
        {
            return Err(io::Error::other("its lock file is not a regular file"));
        }
        file.lock()?;
        Ok(file)
    }

    pub(super) fn temp_path(&self, n: u64) -> PathBuf {
        let name = self.name();
        self.path
            .with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
    }

    /// Replaces the file with `bytes`; the caller holds the lock. They go to a new, uniquely named
    /// temp file next to the state file (`O_EXCL`, mode 0600, so an existing entry at a candidate
    /// name is skipped and never followed), which is synced and renamed over the state file; then
    /// the directory is synced.
    pub(super) fn write(&self, bytes: &[u8]) -> io::Result<()> {
        let first = NEXT_TEMP.fetch_add(MAX_TEMP_ATTEMPTS, Ordering::Relaxed);
        for n in first..first + MAX_TEMP_ATTEMPTS {
            let temp = self.temp_path(n);
            let mut file = match OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)
            {
                Ok(file) => file,
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            };
            let result = file
                .write_all(bytes)
                .and_then(|()| file.sync_all())
                .and_then(|()| {
                    drop(file);
                    fs::rename(&temp, &self.path)
                })
                .and_then(|()| self.sync_dir());
            return result.inspect_err(|_| {
                let _ = fs::remove_file(&temp);
            });
        }
        Err(io::Error::other("no free temporary file name next to it"))
    }

    fn sync_dir(&self) -> io::Result<()> {
        match self.path.parent() {
            Some(dir) => fs::File::open(dir)?.sync_all(),
            None => Ok(()),
        }
    }
}

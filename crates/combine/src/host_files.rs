//! The files `combine` writes beside `daemon.json` (settings.json, trust.json): where they are,
//! the lock that serializes their writers, a bounded read and an atomic 0600 write. Each
//! writer holds the lock, writes and syncs the new file beside the old, then re-reads the old,
//! compares it with what it was shown, and only then renames the new one over it.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

/// The folder of the daemon.json in use: `--config`'s folder, else `$HOME/.config/combine/`.
/// `file` names what the caller looks for, for the message when neither is known.
pub fn config_dir(
    config: Option<PathBuf>,
    home: Option<&Path>,
    file: &str,
) -> Result<PathBuf, String> {
    if let Some(config) = config {
        return Ok(parent_dir(&config).to_path_buf());
    }
    home.map(|home| home.join(".config/combine"))
        .ok_or_else(|| {
            format!(
                "HOME is not set, so {file} can't be found; pass --config <path of daemon.json>"
            )
        })
}

/// The folder holding `path`, or `.` when it has none.
pub fn parent_dir(path: &Path) -> &Path {
    match path.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    }
}

/// The lock file named `lock_name` beside `path`.
pub fn lock_path(path: &Path, lock_name: &str) -> PathBuf {
    parent_dir(path).join(lock_name)
}

/// Opens the lock file beside `path` (mode 0600, never removed) and takes it, waiting while
/// another writer holds it. It is released when the returned file is dropped, or when the
/// process ends.
pub fn lock_beside(path: &Path, lock_name: &str) -> io::Result<File> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path(path, lock_name))?;
    lock.lock()?;
    Ok(lock)
}

/// Stages a replacement under the writer lock, then compares the observed bytes (or
/// observed absence) immediately before committing. A losing writer leaves the target alone.
pub fn replace_if_unchanged(
    path: &Path,
    lock_name: &str,
    original: Option<&[u8]>,
    bytes: &[u8],
    max_bytes: usize,
) -> io::Result<bool> {
    std::fs::create_dir_all(parent_dir(path))?;
    let _lock = lock_beside(path, lock_name)?;
    let staged = stage_0600(path, bytes)?;
    let now = read_bytes(path, max_bytes)?;
    if now.as_deref() != original {
        return Ok(false);
    }
    staged.commit()?;
    Ok(true)
}

/// At most `max_bytes` + 1 bytes of the file, so a caller's size check still sees a file that is
/// too large, or `None` when there is none. Only a regular file is read: the open doesn't wait
/// on a FIFO (`O_NONBLOCK`), and the opened file's type is checked before anything is read, as
/// the daemon reads trust.json.
pub fn read_bytes(path: &Path, max_bytes: usize) -> io::Result<Option<Vec<u8>>> {
    let file = match open_for_read(path, true) {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !file.metadata()?.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "it isn't a regular file",
        ));
    }
    let cap = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::new();
    file.take(cap).read_to_end(&mut bytes)?;
    Ok(Some(bytes))
}

/// Opens `path` for reading with `O_NONBLOCK`, so opening a FIFO never waits for a writer, and
/// with `follow` false also `O_NOFOLLOW`, so a symlink fails (`ELOOP`) rather than being
/// followed. The caller checks the opened file's type before reading.
pub fn open_for_read(path: &Path, follow: bool) -> io::Result<File> {
    let flags = if follow {
        libc::O_NONBLOCK
    } else {
        libc::O_NONBLOCK | libc::O_NOFOLLOW
    };
    OpenOptions::new().read(true).custom_flags(flags).open(path)
}

/// A new file written and synced beside its target, not yet renamed over it. Dropping it
/// removes the temp file.
pub struct Staged {
    temp: PathBuf,
    target: PathBuf,
    done: bool,
}

/// Writes `bytes` to a temp file beside `path` (mode 0600) and syncs it. The caller compares
/// the target with what it was shown, then calls [`Staged::commit`], so an edit made while the
/// temp file was written and synced is still seen.
pub fn stage_0600(path: &Path, bytes: &[u8]) -> io::Result<Staged> {
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let temp = parent_dir(path).join(format!(".{name}.{}.tmp", std::process::id()));
    let staged = Staged {
        temp,
        target: path.to_path_buf(),
        done: false,
    };
    write_temp(&staged.temp, bytes)?;
    Ok(staged)
}

impl Staged {
    /// Renames the temp file over the target and syncs the folder.
    pub fn commit(mut self) -> io::Result<()> {
        std::fs::rename(&self.temp, &self.target)?;
        self.done = true;
        if let Ok(dir) = File::open(parent_dir(&self.target)) {
            let _ = dir.sync_all();
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = std::fs::remove_file(&self.temp);
        }
    }
}

fn write_temp(temp: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp)?;
    file.write_all(bytes)?;
    #[cfg(test)]
    staging::run();
    file.sync_all()
}

/// A test's stand-in for another program editing the file while the new one is staged.
#[cfg(test)]
pub(crate) mod staging {
    use std::cell::RefCell;

    thread_local! {
        static DURING: RefCell<Option<Box<dyn FnOnce()>>> = RefCell::new(None);
    }

    /// Runs `edit` once, on this thread, while the next temp file is being written.
    pub(crate) fn during(edit: impl FnOnce() + 'static) {
        DURING.with(|during| *during.borrow_mut() = Some(Box::new(edit)));
    }

    pub(super) fn run() {
        if let Some(edit) = DURING.with(|during| during.borrow_mut().take()) {
            edit();
        }
    }
}

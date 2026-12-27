//! The files `combine` writes beside `daemon.json` (settings.json, trust.json): where they are,
//! the lock that serializes their writers, a bounded read and an atomic 0600 write. Each
//! writer holds the lock, writes and syncs the new file beside the old, then re-reads the old,
//! compares it with what it was shown, and only then renames the new one over it.

use std::fs::{File, OpenOptions, TryLockError};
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

/// [`lock_beside`] without the wait: `None` when another writer holds the lock.
pub fn try_lock_beside(path: &Path, lock_name: &str) -> io::Result<Option<File>> {
    let lock = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(lock_path(path, lock_name))?;
    match lock.try_lock() {
        Ok(()) => Ok(Some(lock)),
        Err(TryLockError::WouldBlock) => Ok(None),
        Err(TryLockError::Error(e)) => Err(e),
    }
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

/// Stricter path, snapshot and staging operations used by the two-document setup writer.
pub(crate) mod setup {
    use super::{open_for_read, parent_dir};
    use std::fmt;
    use std::fs::{self, File, Metadata, OpenOptions, TryLockError};
    use std::io::{self, Read, Seek, Write};
    use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
    use std::path::{Path, PathBuf};

    #[derive(Clone, Copy, Debug, Eq, PartialEq)]
    pub(crate) struct Identity(u64, u64);

    impl Identity {
        pub(crate) fn of(meta: &Metadata) -> Self {
            Self(meta.dev(), meta.ino())
        }
    }

    pub(crate) fn stat(path: &Path) -> io::Result<Option<Metadata>> {
        match fs::symlink_metadata(path) {
            Ok(meta) => Ok(Some(meta)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn invalid(message: &'static str) -> io::Error {
        io::Error::new(io::ErrorKind::InvalidData, message)
    }

    pub(crate) fn changed() -> io::Error {
        io::Error::new(io::ErrorKind::WouldBlock, "path or contents changed")
    }

    /// Another writer holds the lock. It reads as any other wait that would be needed, and
    /// [`is_held`] tells it apart from a changed path.
    #[derive(Debug)]
    struct Held;

    impl fmt::Display for Held {
        fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
            io::Error::from(io::ErrorKind::WouldBlock).fmt(f)
        }
    }

    impl std::error::Error for Held {}

    pub(crate) fn is_held(error: &io::Error) -> bool {
        error.get_ref().is_some_and(|inner| inner.is::<Held>())
    }

    pub(crate) fn regular(path: &Path) -> io::Result<Option<Identity>> {
        stat(path)?
            .map(|meta| {
                if !meta.is_file() {
                    return Err(invalid(
                        "expected a regular file, not a link or special file",
                    ));
                }
                Ok(Identity::of(&meta))
            })
            .transpose()
    }

    pub(crate) fn directory(path: &Path) -> io::Result<Option<Identity>> {
        stat(path)?
            .map(|meta| {
                if !meta.is_dir() {
                    return Err(invalid(
                        "expected a real directory, not a link or special file",
                    ));
                }
                Ok(Identity::of(&meta))
            })
            .transpose()
    }

    pub(crate) fn open_directory(path: &Path, id: Identity) -> io::Result<File> {
        let file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        if Identity::of(&file.metadata()?) != id || directory(path)? != Some(id) {
            return Err(changed());
        }
        Ok(file)
    }

    #[derive(Debug, Eq, PartialEq)]
    pub(crate) struct Config {
        selected: PathBuf,
        ancestor: PathBuf,
        id: Identity,
        path: PathBuf,
    }

    impl Config {
        pub(crate) fn pin(selected: &Path) -> io::Result<Self> {
            let selected = std::path::absolute(selected)?;
            let mut ancestor = selected.as_path();
            while stat(ancestor)?.is_none() {
                if ancestor.file_name().is_none() {
                    return Err(invalid("unresolved config directory traversal"));
                }
                ancestor = ancestor
                    .parent()
                    .ok_or_else(|| invalid("no existing config ancestor"))?;
            }
            // canonicalize refuses a dangling alias; only already-resolved directories may
            // be symbolic. A missing suffix is created literally, one component at a time.
            let suffix = selected.strip_prefix(ancestor).map_err(io::Error::other)?;
            let ancestor = ancestor.canonicalize()?;
            let id = directory(&ancestor)?.ok_or_else(changed)?;
            let mut path = ancestor.clone();
            path.push(suffix);
            if suffix.as_os_str().is_empty() {
                path = ancestor.clone();
            }
            Ok(Self {
                selected,
                ancestor,
                id,
                path,
            })
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }

        pub(crate) fn check(&self) -> io::Result<()> {
            if Self::pin(&self.selected).map_err(|_| changed())? != *self {
                return Err(changed());
            }
            Ok(())
        }

        pub(crate) fn materialize(&self) -> io::Result<Self> {
            self.check()?;
            let mut path = self.ancestor.clone();
            let mut id = self.id;
            let suffix = self
                .path
                .strip_prefix(&self.ancestor)
                .map_err(io::Error::other)?;
            for piece in suffix.components() {
                let parent = open_directory(&path, id)?;
                path.push(piece);
                fs::DirBuilder::new()
                    .mode(0o700)
                    .create(&path)
                    .map_err(|e| {
                        if e.kind() == io::ErrorKind::AlreadyExists {
                            changed()
                        } else {
                            e
                        }
                    })?;
                id = directory(&path)?.ok_or_else(changed)?;
                parent.sync_all()?;
            }
            let ready = Self::pin(&self.selected).map_err(|_| changed())?;
            if ready.ancestor != self.path || ready.id != id {
                return Err(changed());
            }
            Ok(ready)
        }

        pub(crate) fn open(&self) -> io::Result<File> {
            open_directory(&self.path, self.id)
        }
    }

    #[derive(Debug, Eq, PartialEq)]
    pub(crate) struct Snapshot {
        pub id: Identity,
        pub bytes: Vec<u8>,
    }

    impl Snapshot {
        pub(crate) fn read(path: &Path, max: usize) -> io::Result<Option<Self>> {
            let Some(id) = regular(path)? else {
                return Ok(None);
            };
            let file = open_for_read(path, false)?;
            let meta = file.metadata()?;
            if !meta.is_file() || Identity::of(&meta) != id {
                return Err(changed());
            }
            let mut bytes = Vec::new();
            (&file).take(max as u64 + 1).read_to_end(&mut bytes)?;
            if bytes.len() > max {
                return Err(invalid("document exceeds its byte limit"));
            }
            if regular(path)? != Some(id) {
                return Err(changed());
            }
            Ok(Some(Self { id, bytes }))
        }
    }

    pub(crate) struct Lock {
        path: PathBuf,
        id: Identity,
        _file: File,
    }

    impl Lock {
        pub(crate) fn take(path: PathBuf) -> io::Result<Self> {
            let prior = regular(&path)?;
            let mut options = OpenOptions::new();
            options
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
            if prior.is_none() {
                options.create_new(true);
            }
            let file = options.open(&path).map_err(|e| match e.kind() {
                io::ErrorKind::AlreadyExists | io::ErrorKind::NotFound => changed(),
                _ => e,
            })?;
            let meta = file.metadata()?;
            let id = Identity::of(&meta);
            if !meta.is_file() || prior.is_some_and(|prior| prior != id) {
                return Err(changed());
            }
            let lock = Self {
                path,
                id,
                _file: file,
            };
            lock.check()?;
            lock._file.try_lock().map_err(|e| match e {
                TryLockError::WouldBlock => io::Error::new(io::ErrorKind::WouldBlock, Held),
                TryLockError::Error(e) => e,
            })?;
            lock.check()?;
            Ok(lock)
        }

        pub(crate) fn check(&self) -> io::Result<()> {
            if regular(&self.path)? != Some(self.id) {
                return Err(changed());
            }
            Ok(())
        }
    }

    pub(crate) struct Stage<'a> {
        temp: PathBuf,
        target: PathBuf,
        id: Identity,
        file: File,
        expected: &'a [u8],
        published: bool,
    }

    impl<'a> Stage<'a> {
        pub(crate) fn write(target: &Path, bytes: &'a [u8]) -> io::Result<Self> {
            let name = target.file_name().unwrap().to_string_lossy();
            let temp = parent_dir(target).join(format!(".{name}.{}.tmp", std::process::id()));
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&temp)?;
            let mut stage = Self {
                temp,
                target: target.to_owned(),
                id: Identity::of(&file.metadata()?),
                file,
                expected: bytes,
                published: false,
            };
            stage.file.write_all(bytes)?;
            stage.file.sync_all()?;
            Ok(stage)
        }

        fn owns_path(&self) -> io::Result<bool> {
            Ok(stat(&self.temp)?
                .is_some_and(|meta| meta.is_file() && Identity::of(&meta) == self.id))
        }

        /// Check the bytes through the original, exclusively created file descriptor. The
        /// target and stage checks don't exclude edits in the final comparison/rename window.
        /// The caller must separately sync the parent after a successful rename.
        pub(crate) fn publish(mut self) -> io::Result<Identity> {
            self.file.rewind()?;
            let mut actual = Vec::with_capacity(self.expected.len());
            (&self.file)
                .take(self.expected.len() as u64 + 1)
                .read_to_end(&mut actual)?;
            if actual != self.expected || !self.owns_path()? {
                return Err(changed());
            }
            fs::rename(&self.temp, &self.target)?;
            self.published = true;
            Ok(self.id)
        }
    }

    impl Drop for Stage<'_> {
        fn drop(&mut self) {
            if !self.published && self.owns_path().unwrap_or(false) {
                let _ = fs::remove_file(&self.temp);
            }
        }
    }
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

//! Crash-safe file replacement.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Makes each call's temp name unique within the process.
static NEXT_TEMP: AtomicU64 = AtomicU64::new(0);

/// Replaces `path` with `bytes`: writes `.<name>.tmp-<pid>-<n>` beside it, where `n` is unique to the call with `mode`, syncs it and
/// renames it over `path`, then syncs the directory on a best-effort basis.
pub fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> io::Result<()> {
    stage(path, bytes, mode)?.commit()
}

/// A new file written and synced beside its target, not yet renamed over it. Dropping it
/// removes the temp file.
pub struct Staged {
    temp: PathBuf,
    target: PathBuf,
    dir: PathBuf,
    done: bool,
}

/// Writes and syncs `bytes` to `.<name>.tmp-<pid>-<n>` beside `path` with `mode`, without
/// replacing `path`. A writer that compares the target before replacing it stages first and
/// compares after, so an edit made while the temp file was written and synced is still seen.
pub fn stage(path: &Path, bytes: &[u8], mode: u32) -> io::Result<Staged> {
    let name = path.file_name().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("{} has no file name", path.display()),
        )
    })?;
    let dir = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };
    let temp = dir.join(format!(
        ".{}.tmp-{}-{}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT_TEMP.fetch_add(1, Ordering::Relaxed)
    ));

    let mut file = create_temp(&temp, mode)?;
    let staged = Staged {
        temp,
        target: path.to_path_buf(),
        dir: dir.to_path_buf(),
        done: false,
    };
    file.write_all(bytes)?;
    #[cfg(test)]
    staging::run();
    file.sync_all()?;
    Ok(staged)
}

impl Staged {
    /// Gives the new file `permissions` exactly: the mode it was created with is cut by the umask.
    pub fn set_permissions(&self, permissions: fs::Permissions) -> io::Result<()> {
        fs::set_permissions(&self.temp, permissions)
    }

    /// Renames the temp file over the target, then syncs the directory on a best-effort basis.
    pub fn commit(mut self) -> io::Result<()> {
        fs::rename(&self.temp, &self.target)?;
        self.done = true;
        if let Ok(directory) = File::open(&self.dir) {
            let _ = directory.sync_all();
        }
        Ok(())
    }
}

impl Drop for Staged {
    fn drop(&mut self) {
        if !self.done {
            let _ = fs::remove_file(&self.temp);
        }
    }
}

/// A leftover from an earlier process with the same PID is removed and the create retried once.
fn create_temp(temp: &PathBuf, mode: u32) -> io::Result<File> {
    let open = || {
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode)
            .open(temp)
    };
    match open() {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
            fs::remove_file(temp)?;
            open()
        }
        other => other,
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

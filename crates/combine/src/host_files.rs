//! The files `combine` writes beside `daemon.json` (settings.json, trust.json): where they are,
//! the lock that serializes their writers, a whole-file read and an atomic 0600 write. Each
//! writer holds the lock, re-reads the file, compares it with what it was shown, and only then
//! writes.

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

/// The whole file, or `None` when there is none.
pub fn read_bytes(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match File::open(path) {
        Ok(mut file) => {
            let mut bytes = Vec::new();
            file.read_to_end(&mut bytes)?;
            Ok(Some(bytes))
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

/// Writes `bytes` to a temp file beside `path` (mode 0600), syncs it, renames it over `path`
/// and syncs the folder. A failure leaves no temp file.
pub fn write_atomic_0600(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let dir = parent_dir(path);
    let name = path
        .file_name()
        .map_or_else(String::new, |n| n.to_string_lossy().into_owned());
    let temp = dir.join(format!(".{name}.{}.tmp", std::process::id()));
    let written = write_temp(&temp, bytes).and_then(|()| std::fs::rename(&temp, path));
    if written.is_err() {
        let _ = std::fs::remove_file(&temp);
        return written;
    }
    if let Ok(dir) = File::open(dir) {
        let _ = dir.sync_all();
    }
    Ok(())
}

fn write_temp(temp: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(temp)?;
    file.write_all(bytes)?;
    file.sync_all()
}

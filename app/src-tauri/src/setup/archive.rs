//! Unpacks the daemon archive into a folder of the app's cache.

use std::ffi::OsString;
use std::fs::{self, DirBuilder, File};
use std::io::{self, ErrorKind, Read};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, SystemTime};

/// No run lasts that long, so an older folder is nobody's.
const OLD: Duration = Duration::from_secs(24 * 60 * 60);

/// The archive's name for a version and a target, which is also its folder's.
pub fn release_name(version: &str, target: &str) -> String {
    format!("combined-{version}-{target}")
}

/// The daemon archive in the app.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Archive {
    pub path: PathBuf,
    pub version: String,
    pub target: String,
}

/// An unpacked archive: `dir` is a folder of its own, and `release` the archive's in it.
#[derive(Debug)]
pub struct Unpacked {
    pub dir: PathBuf,
    pub release: PathBuf,
    /// A run got it. It is the helper's then, which may have left it to something that still reads it.
    pub handed_over: bool,
}

impl Unpacked {
    /// Whether the helper is there, in the archive's own folder: neither is a link to elsewhere.
    pub fn is_whole(&self) -> bool {
        let at = |path: &Path| fs::symlink_metadata(path);
        at(&self.release).is_ok_and(|meta| meta.is_dir())
            && at(&self.release.join("combine")).is_ok_and(|meta| meta.is_file())
    }

    /// Makes it a new one again for [`delete_old`], also that of another app. If it is gone,
    /// [`Self::is_whole`] says so.
    pub fn renew(&self) {
        let _ = File::open(&self.dir).and_then(|dir| dir.set_modified(SystemTime::now()));
    }

    pub fn delete(self) {
        if let Err(error) = fs::remove_dir_all(&self.dir) {
            if error.kind() != ErrorKind::NotFound {
                eprintln!("combine: could not delete the unpacked archive: {error}");
            }
        }
    }
}

/// Unpacks `archive` into a new folder in `cache`, which only the user can read.
///
/// `tar` gets the bytes through a pipe. By the file's name, or with the file as its input, it would
/// copy the app's quarantine flag onto the programs (#562), and macOS would hold them back.
pub fn unpack(
    archive: &Archive,
    cache: &Path,
    tar: &Path,
    env: &[(OsString, OsString)],
) -> Result<Unpacked, String> {
    let name = release_name(&archive.version, &archive.target);
    let mut bytes = File::open(&archive.path).map_err(|e| format!("the daemon archive: {e}"))?;
    let dir = new_folder(cache).map_err(|e| format!("{}: {e}", cache.display()))?;
    let unpacked = Unpacked {
        release: dir.join(name),
        dir,
        handed_over: false,
    };
    let done = untar(&mut bytes, &unpacked.dir, tar, env).and_then(|()| {
        if unpacked.is_whole() {
            Ok(())
        } else {
            Err("it isn't a daemon archive".to_owned())
        }
    });
    if let Err(why) = done {
        unpacked.delete();
        return Err(format!("the daemon archive can't be unpacked: {why}"));
    }
    Ok(unpacked)
}

fn untar(
    bytes: &mut File,
    dir: &Path,
    tar: &Path,
    env: &[(OsString, OsString)],
) -> Result<(), String> {
    let mut child = Command::new(tar)
        .args(["-xzf", "-"])
        .env_clear()
        .envs(env.iter().cloned())
        .current_dir(dir)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("tar can't be run: {e}"))?;
    let mut stdin = child.stdin.take().expect("a pipe");
    let stderr = child.stderr.take().expect("a pipe");
    let mut said = String::new();
    // Both at once, so that neither side waits for the other to read.
    let sent = std::thread::scope(|scope| {
        scope.spawn(|| stderr.take(4096).read_to_string(&mut said));
        let sent = io::copy(bytes, &mut stdin);
        drop(stdin);
        sent
    });
    let status = child.wait().map_err(|e| e.to_string())?;
    if !status.success() {
        return Err(said.lines().next().unwrap_or("tar failed").to_owned());
    }
    sent.map(drop).map_err(|e| e.to_string())
}

fn new_folder(cache: &Path) -> io::Result<PathBuf> {
    let mut private = DirBuilder::new();
    private.mode(0o700);
    private.recursive(true).create(cache)?;
    private.recursive(false);
    let mut number = 0;
    loop {
        let dir = cache.join(format!("{}-{number}", std::process::id()));
        match private.create(&dir) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists && number < 1000 => number += 1,
            made => return made.map(|()| dir),
        }
    }
}

/// Deletes the folders in `cache` that a run which was cut short, or an app that quit, left behind.
/// A younger one may be in use by a helper that goes on after its app quit.
pub fn delete_old(cache: &Path) {
    let Ok(entries) = fs::read_dir(cache) else {
        return;
    };
    for entry in entries.flatten() {
        let old = entry.metadata().is_ok_and(|meta| {
            let age = meta
                .modified()
                .ok()
                .and_then(|at| SystemTime::now().duration_since(at).ok());
            meta.is_dir() && age.is_some_and(|age| age > OLD)
        });
        if old {
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

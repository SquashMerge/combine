//! Compares Combine's files on this Mac with the archive's, and checks the folders a setup
//! writes to. It only reads.

use std::collections::BTreeSet;
use std::fs;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The starter plugins' folder, beside the programs.
pub const STARTERS: &str = "combine-starters";

/// A file of Combine's on this Mac.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Missing,
    /// Byte for byte the archive's.
    Same,
    /// Something else, also when it can't be read.
    Other,
}

/// Whether the error says that nothing is there, also because a folder of the path is a file.
fn is_missing(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory)
}

/// Whether anything is at `path`, a link to nowhere too. What can't be looked at counts.
pub fn is_there(path: &Path) -> bool {
    !matches!(fs::symlink_metadata(path), Err(error) if is_missing(&error))
}

/// Compares the file at `path` with `bytes`. A program must also be executable.
pub fn compare(path: &Path, bytes: &[u8], program: bool) -> State {
    let meta = match fs::symlink_metadata(path) {
        Err(error) if is_missing(&error) => return State::Missing,
        Err(_) => return State::Other,
        Ok(meta) => meta,
    };
    let same = meta.is_file()
        && meta.len() == bytes.len() as u64
        && (!program || meta.permissions().mode() & 0o100 != 0)
        && fs::read(path).is_ok_and(|found| found == bytes);
    if same {
        State::Same
    } else {
        State::Other
    }
}

fn names(dir: &Path) -> io::Result<BTreeSet<std::ffi::OsString>> {
    fs::read_dir(dir)?
        .map(|entry| Ok(entry?.file_name()))
        .collect()
}

/// Compares two trees: the same names, and each file the same.
pub fn compare_tree(path: &Path, release: &Path) -> io::Result<State> {
    let meta = match fs::symlink_metadata(path) {
        Err(error) if is_missing(&error) => return Ok(State::Missing),
        Err(_) => return Ok(State::Other),
        Ok(meta) => meta,
    };
    let wanted = names(release)?;
    if !meta.is_dir() || !names(path).is_ok_and(|found| found == wanted) {
        return Ok(State::Other);
    }
    for name in wanted {
        let (path, release) = (path.join(&name), release.join(&name));
        let state = if release.is_dir() {
            compare_tree(&path, &release)?
        } else {
            compare(&path, &fs::read(&release)?, false)
        };
        if state != State::Same {
            return Ok(State::Other);
        }
    }
    Ok(State::Same)
}

/// The device and the inode of what is at `path`, which tell a file from one put in its place.
pub(super) fn file_id(path: &Path) -> io::Result<(u64, u64)> {
    fs::symlink_metadata(path).map(|now| (now.dev(), now.ino()))
}

/// Why a setup can't write to `home`'s folder `below`, if it can't: each part of it that exists
/// must be a real folder, and the last of them the user's own and writable. There is no write to
/// try it: what an access list says shows when the setup writes.
pub fn folder_problem(home: &Path, below: &str, uid: u32) -> Option<String> {
    let mut path = home.to_path_buf();
    let mut last = home.to_path_buf();
    for part in below.split('/') {
        path.push(part);
        match fs::symlink_metadata(&path) {
            Err(error) if error.kind() == ErrorKind::NotFound => break,
            Err(error) => return Some(format!("{} can't be looked at: {error}", path.display())),
            Ok(meta) if meta.is_dir() => last.clone_from(&path),
            Ok(meta) if meta.is_symlink() => {
                return Some(format!("{} is a link, not a real folder", path.display()))
            }
            Ok(_) => return Some(format!("{} isn't a folder", path.display())),
        }
    }
    match fs::metadata(&last) {
        Err(error) => Some(format!("{} can't be looked at: {error}", last.display())),
        Ok(meta) if meta.uid() != uid => Some(format!("{} isn't yours", last.display())),
        Ok(meta) if meta.permissions().mode() & 0o300 != 0o300 => {
            Some(format!("{} isn't writable", last.display()))
        }
        Ok(_) => None,
    }
}

/// The last lines of a log, as plain text.
pub fn last_lines(path: &Path, count: usize) -> Vec<String> {
    const TAIL: u64 = 16 * 1024;
    let read = || -> io::Result<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut file = fs::File::open(path)?;
        let len = file.metadata()?.len();
        file.seek(SeekFrom::Start(len.saturating_sub(TAIL)))?;
        let mut bytes = Vec::new();
        file.take(TAIL).read_to_end(&mut bytes)?;
        Ok(bytes)
    };
    let is_file = fs::metadata(path).is_ok_and(|meta| meta.is_file());
    let bytes = if is_file {
        read().unwrap_or_default()
    } else {
        Vec::new()
    };
    let text = String::from_utf8_lossy(&bytes);
    let lines: Vec<String> = text
        .lines()
        .map(|line| line.chars().filter(|c| !c.is_control()).collect())
        .collect();
    lines[lines.len().saturating_sub(count)..].to_vec()
}

/// `dirs` without repeats, in order, the ones that are the same folder under two names too.
pub fn distinct(dirs: impl IntoIterator<Item = PathBuf>) -> Vec<PathBuf> {
    let mut seen = BTreeSet::new();
    dirs.into_iter()
        .filter(|dir| dir.is_absolute())
        .filter(|dir| seen.insert(fs::canonicalize(dir).unwrap_or_else(|_| dir.clone())))
        .collect()
}

//! A test's folder: everything that belongs to one phone, and the lock that says whether anybody
//! still looks after it.

mod bundle;

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use bundle::{take, NoApp};

use crate::run::note;

/// A folder that is being made has this before its name until it is locked.
const NEW: &str = "new-";
/// After this long an unlocked one without a lock file was left as it was made.
const MAKING: Duration = Duration::from_secs(60);
const NAME_LEN: usize = 16;
/// All that a helper puts into a test's folder besides its lock.
const PARTS: [&str; 7] = ["phones", "app", "logs", "made", "why", "why.new", NEW_LOCK];
/// A lock that isn't in its place yet.
const NEW_LOCK: &str = "lock.new";

/// What a sweep finds.
pub enum Found {
    Test(PathBuf),
    /// One that is being made, or was.
    New(PathBuf),
    Unread(io::Error),
}

/// A folder that a sweep wants.
pub enum Taken {
    Ours(Folder),
    /// A helper looks after it, or a call is still under way.
    Held,
    Gone,
}

pub struct Folder {
    path: PathBuf,
    lock: File,
}

/// The path without links, as `ps` shows it and as Apple's programs get it. What isn't there yet will be
/// made as it is called here.
pub fn resolve(path: &Path) -> io::Result<PathBuf> {
    let mut rest = Vec::new();
    let mut there = path;
    loop {
        match fs::canonicalize(there) {
            Ok(real) => return Ok(rest.iter().rev().fold(real, |path, name| path.join(name))),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        // `..` after something that isn't there has no name.
        let (Some(name), Some(above)) = (there.file_name(), there.parent()) else {
            return Err(ErrorKind::InvalidInput.into());
        };
        rest.push(name);
        there = above;
    }
}

impl Folder {
    /// Makes a folder for a new test, and holds it.
    pub fn make(all: &Path) -> io::Result<Folder> {
        let private = |path: &Path| DirBuilder::new().mode(0o700).create(path);
        DirBuilder::new().mode(0o700).recursive(true).create(all)?;
        let all = &fs::canonicalize(all)?;
        let name = random_name()?;
        let (new, path) = (all.join(format!("{NEW}{name}")), all.join(name));
        private(&new)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(new.join("lock"))?;
        lock.try_lock().map_err(io::Error::from)?;
        for part in ["phones", "app", "logs"] {
            private(&new.join(part))?;
        }
        // Only now it is a test's: nobody sees one that isn't locked.
        fs::rename(&new, &path)?;
        Ok(Folder { path, lock })
    }

    /// Takes over a folder nobody looks after any more. Where the lock is gone nothing shows that the
    /// calls are over, so `is_called` is asked whether one is under way.
    pub fn take_over(
        path: &Path,
        is_called: &mut dyn FnMut(&Folder) -> io::Result<bool>,
    ) -> io::Result<Taken> {
        match Folder::try_take_over(path, is_called) {
            // Another sweep, or the helper itself, took it away meanwhile.
            Err(_) if !path.exists() => Ok(Taken::Gone),
            taken => taken,
        }
    }

    fn try_take_over(
        path: &Path,
        is_called: &mut dyn FnMut(&Folder) -> io::Result<bool>,
    ) -> io::Result<Taken> {
        let lock = match File::open(path.join("lock")) {
            Ok(lock) => lock,
            Err(error) if error.kind() == ErrorKind::NotFound => {
                return Folder::take_without_lock(path, is_called)
            }
            Err(error) => return Err(error),
        };
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Taken::Held),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let folder = Folder {
            path: path.to_path_buf(),
            lock,
        };
        // Another sweep may have taken all away between the two.
        if folder.has_its_lock() {
            Ok(Taken::Ours(folder))
        } else {
            Ok(Taken::Gone)
        }
    }

    /// Its new lock gets its place only when all is known, so the next sweep asks again.
    fn take_without_lock(
        path: &Path,
        is_called: &mut dyn FnMut(&Folder) -> io::Result<bool>,
    ) -> io::Result<Taken> {
        // Anybody can have a folder with such a name.
        for entry in fs::read_dir(path)? {
            let name = entry?.file_name();
            if name == "lock" {
                // Another sweep was faster.
                return Ok(Taken::Held);
            }
            if !PARTS.iter().any(|part| name == *part) {
                return Err(io::Error::other(format!(
                    "it has no lock, and {name:?} in it is not of a test"
                )));
            }
        }
        let (new, file) = (path.join(NEW_LOCK), path.join("lock"));
        // One that a broken-off sweep left is used again.
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&new)?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(Taken::Held),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        let folder = Folder {
            path: path.to_path_buf(),
            lock,
        };
        // Another sweep may have given it its place, or taken all away, between the two.
        if file.exists() || !folder.has_lock_at(&new) {
            return Ok(Taken::Held);
        }
        DirBuilder::new()
            .mode(0o700)
            .recursive(true)
            .create(folder.logs())?;
        let is_called = is_called(&folder);
        if !matches!(is_called, Ok(false)) {
            fs::remove_file(new)?;
            return is_called.map(|_| Taken::Held);
        }
        fs::rename(new, file)?;
        Ok(Taken::Ours(folder))
    }

    /// Whether the locked file is the one in the folder.
    fn has_its_lock(&self) -> bool {
        self.has_lock_at(&self.path.join("lock"))
    }

    fn has_lock_at(&self, path: &Path) -> bool {
        let ours = self.lock.metadata();
        let there = fs::symlink_metadata(path);
        matches!((ours, there), (Ok(ours), Ok(there))
            if (ours.dev(), ours.ino()) == (there.dev(), there.ino()))
    }

    /// What there is, each on its own: one that can't be read says nothing about the others.
    pub fn all(all: &Path) -> io::Result<Vec<Found>> {
        let entries = match fs::canonicalize(all).and_then(fs::read_dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(error) => {
                    found.push(Found::Unread(error));
                    continue;
                }
            };
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            if is_name(name) {
                found.push(Found::Test(entry.path()));
            } else if name.strip_prefix(NEW).is_some_and(is_name) {
                found.push(Found::New(entry.path()));
            }
        }
        Ok(found)
    }

    /// Removes what was left as it was being made. It has no phone yet: that is made only under the
    /// folder's final name. Whether it is gone, or somebody still makes it.
    pub fn remove_new(path: &Path) -> io::Result<bool> {
        // The age first: a lock taken here would stop the one who makes it.
        if !is_old(path) {
            return Ok(!path.exists());
        }
        if File::open(path.join("lock")).is_ok_and(|lock| lock.try_lock().is_err()) {
            return Ok(false);
        }
        gone(fs::remove_dir_all(path)).map(|()| true)
    }

    pub fn lock(&self) -> io::Result<File> {
        self.lock.try_clone()
    }

    pub fn phones(&self) -> PathBuf {
        self.path.join("phones")
    }

    pub fn logs(&self) -> PathBuf {
        self.path.join("logs")
    }

    pub fn app(&self) -> PathBuf {
        self.path.join("app")
    }

    /// Where `simctl create` prints the phone's ID.
    pub fn made(&self) -> PathBuf {
        self.path.join("made")
    }

    /// What `simctl create` printed. `None` when it was never called.
    pub fn read_made(&self) -> io::Result<Option<String>> {
        let mut text = String::new();
        match File::open(self.made()) {
            Ok(file) => {
                file.take(4096).read_to_string(&mut text)?;
                Ok(Some(text.trim().to_owned()))
            }
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// Whether the folder and its phone's are where they were made.
    pub fn is_whole(&self, phone: &str) -> bool {
        self.has_its_lock() && self.phones().join(phone).is_dir()
    }

    /// Makes again what somebody deleted of it, as far as the clean-up needs it. So a phone that is
    /// left is found again, by its ID.
    pub fn mend(&mut self, phone: Option<&str>) -> io::Result<()> {
        for part in [self.phones(), self.logs()] {
            DirBuilder::new().mode(0o700).recursive(true).create(part)?;
        }
        if let (Some(phone), None) = (phone, self.read_made()?) {
            fs::write(self.made(), phone)?;
        }
        let path = self.path.join("lock");
        if !path.exists() {
            let new = self.path.join(NEW_LOCK);
            let lock = File::create(&new)?;
            lock.try_lock().map_err(io::Error::from)?;
            fs::rename(new, path)?;
            self.lock = lock;
        }
        Ok(())
    }

    /// Whether there is nothing in the device set: `simctl create` was never called, or its phone's
    /// files were deleted.
    pub fn has_empty_set(&self) -> io::Result<bool> {
        Ok(fs::read_dir(self.phones())?.next().is_none())
    }

    /// Notes why it couldn't be taken away.
    pub fn keep(&self, why: &str) {
        let write = || -> io::Result<()> {
            let new = self.path.join("why.new");
            let mut file = File::create(&new)?;
            file.write_all(why.as_bytes())?;
            fs::rename(new, self.path.join("why"))
        };
        if let Err(error) = write() {
            note(format_args!("{}: no note: {error}", self.path.display()));
        }
    }

    /// Removes the folder. Its phone must be gone. The lock's own file goes last, so what a broken-off
    /// removal leaves is found again.
    pub fn remove(&self) -> io::Result<()> {
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            if entry.file_name() == "lock" {
                continue;
            }
            gone(if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())
            } else {
                fs::remove_file(entry.path())
            })?;
        }
        gone(fs::remove_dir_all(&self.path))
    }
}

/// Another one may be faster.
fn gone(removed: io::Result<()>) -> io::Result<()> {
    match removed {
        Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

fn is_name(name: &str) -> bool {
    name.len() == NAME_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_old(path: &Path) -> bool {
    fs::symlink_metadata(path)
        .and_then(|facts| facts.modified())
        .is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|age| age > MAKING)
        })
}

fn random_name() -> io::Result<String> {
    let mut bytes = [0; NAME_LEN / 2];
    File::open("/dev/urandom")?.read_exact(&mut bytes)?;
    Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tests(all: &Path) -> Vec<PathBuf> {
        let found = Folder::all(all).unwrap().into_iter();
        found
            .filter_map(|found| match found {
                Found::Test(path) => Some(path),
                _ => None,
            })
            .collect()
    }

    #[test]
    fn a_folder_is_held_until_nobody_has_it_open() {
        let all = std::env::temp_dir().join(format!("combine-try-folder-{}", std::process::id()));
        let folder = Folder::make(&all).unwrap();
        let path = tests(&all).remove(0);
        let take_over = || Folder::take_over(&path, &mut |_| Ok(false)).unwrap();
        let is_held = || matches!(take_over(), Taken::Held);
        assert!(is_held());

        // As a call has it, through its standard input.
        let of_a_call = folder.lock().unwrap();
        drop(folder);
        assert!(is_held());
        drop(of_a_call);

        // A program that another test starts has every open file for a moment.
        let free = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            match take_over() {
                Taken::Ours(folder) => Some(folder),
                _ => None,
            }
        });
        free.unwrap().remove().unwrap();
        assert!(matches!(take_over(), Taken::Gone));
        assert!(tests(&all).is_empty());
        fs::remove_dir(&all).unwrap();
    }
}

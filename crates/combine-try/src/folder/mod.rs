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

impl Folder {
    /// Makes a folder for a new test, and holds it.
    pub fn make(all: &Path) -> io::Result<Folder> {
        let private = |path: &Path| DirBuilder::new().mode(0o700).create(path);
        DirBuilder::new().mode(0o700).recursive(true).create(all)?;
        // `ps` shows the real path of the set.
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

    /// Takes over a folder nobody looks after any more. Whoever lost its lock looks after it no more.
    pub fn take_over(path: &Path) -> io::Result<Taken> {
        match Folder::try_take_over(path) {
            // Another sweep, or the helper itself, took it away meanwhile.
            Err(_) if !path.exists() => Ok(Taken::Gone),
            taken => taken,
        }
    }

    fn try_take_over(path: &Path) -> io::Result<Taken> {
        let file = path.join("lock");
        let lock = match File::open(&file) {
            Ok(lock) => lock,
            Err(error) if error.kind() == ErrorKind::NotFound => OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&file)?,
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

    /// Whether the locked file is the one in the folder.
    fn has_its_lock(&self) -> bool {
        let ours = self.lock.metadata();
        let there = fs::symlink_metadata(self.path.join("lock"));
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
            let new = self.path.join("lock.new");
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
        let is_held = || matches!(Folder::take_over(&path).unwrap(), Taken::Held);
        assert!(is_held());

        // As a call has it, through its standard input.
        let of_a_call = folder.lock().unwrap();
        drop(folder);
        assert!(is_held());
        drop(of_a_call);

        // A program that another test starts has every open file for a moment.
        let free = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            match Folder::take_over(&path).unwrap() {
                Taken::Ours(folder) => Some(folder),
                _ => None,
            }
        });
        free.unwrap().remove().unwrap();
        assert!(matches!(Folder::take_over(&path).unwrap(), Taken::Gone));
        assert!(tests(&all).is_empty());
        fs::remove_dir(&all).unwrap();
    }
}

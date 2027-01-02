//! A test's folder: everything that belongs to one phone, and the lock that says whether anybody
//! still looks after it.

mod bundle;

use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, ErrorKind, Read, Write};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub use bundle::{take, NoApp};

/// A folder that is being made has this before its name until it is locked.
const NEW: &str = "new-";
/// After this long an unlocked one without a lock file was left as it was made.
const MAKING: Duration = Duration::from_secs(60);
const NAME_LEN: usize = 16;

pub struct Folder {
    path: PathBuf,
    lock: File,
}

impl Folder {
    /// Makes a folder for a new test, and holds it.
    pub fn make(all: &Path) -> io::Result<Folder> {
        let private = |path: &Path| DirBuilder::new().mode(0o700).create(path);
        DirBuilder::new().mode(0o700).recursive(true).create(all)?;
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

    /// Takes over a folder nobody looks after any more. `None` where somebody does, or it is gone.
    pub fn take_over(path: &Path) -> io::Result<Option<Folder>> {
        let lock = match File::open(path.join("lock")) {
            Ok(lock) => lock,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Ok(None),
            Err(TryLockError::Error(error)) => return Err(error),
        }
        // Another sweep may have taken all away between the two.
        let (ours, there) = (lock.metadata()?, fs::symlink_metadata(path.join("lock")));
        match there {
            Ok(there) if (there.dev(), there.ino()) == (ours.dev(), ours.ino()) => {
                Ok(Some(Folder {
                    path: path.to_path_buf(),
                    lock,
                }))
            }
            Ok(_) => Ok(None),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error),
        }
    }

    /// The tests' folders there are. What was left as it was being made is removed.
    pub fn all(all: &Path) -> io::Result<Vec<PathBuf>> {
        let entries = match fs::read_dir(all) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(error),
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            let name = entry.file_name();
            let Some(name) = name.to_str() else { continue };
            if !entry.file_type()?.is_dir() {
                continue;
            }
            if is_name(name) {
                found.push(entry.path());
            } else if name.strip_prefix(NEW).is_some_and(is_name) && is_left(&entry.path()) {
                // It has no phone yet: that is made only under its final name.
                fs::remove_dir_all(entry.path())?;
            }
        }
        found.sort();
        Ok(found)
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
        self.path.join("lock").is_file() && self.phones().join(phone).is_dir()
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

    /// Notes why it couldn't be taken away.
    pub fn keep(&self, why: &str) {
        let note = || -> io::Result<()> {
            let new = self.path.join("why.new");
            let mut file = File::create(&new)?;
            file.write_all(why.as_bytes())?;
            fs::rename(new, self.path.join("why"))
        };
        if let Err(error) = note() {
            eprintln!("combine-try: {}: no note: {error}", self.path.display());
        }
    }

    /// Removes the folder. Its phone must be gone. The lock's own file goes last, so what a broken-off
    /// removal leaves is found again.
    pub fn remove(self) -> io::Result<()> {
        for entry in fs::read_dir(&self.path)? {
            let entry = entry?;
            if entry.file_name() == "lock" {
                continue;
            }
            if entry.file_type()?.is_dir() {
                fs::remove_dir_all(entry.path())?;
            } else {
                fs::remove_file(entry.path())?;
            }
        }
        fs::remove_dir_all(&self.path)
    }
}

fn is_name(name: &str) -> bool {
    name.len() == NAME_LEN
        && name
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether the one who made it is gone.
fn is_left(path: &Path) -> bool {
    match File::open(path.join("lock")) {
        Ok(lock) => lock.try_lock().is_ok() && is_old(path),
        Err(_) => is_old(path),
    }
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

    #[test]
    fn a_folder_is_held_until_nobody_has_it_open() {
        let all = std::env::temp_dir().join(format!("combine-try-folder-{}", std::process::id()));
        let folder = Folder::make(&all).unwrap();
        let path = Folder::all(&all).unwrap().remove(0);
        assert!(Folder::take_over(&path).unwrap().is_none());

        // As a call has it, through its standard input.
        let of_a_call = folder.lock().unwrap();
        drop(folder);
        assert!(Folder::take_over(&path).unwrap().is_none());
        drop(of_a_call);

        // A program that another test starts has every open file for a moment.
        let free = (0..200).find_map(|_| {
            std::thread::sleep(Duration::from_millis(10));
            Folder::take_over(&path).unwrap()
        });
        free.unwrap().remove().unwrap();
        assert!(Folder::take_over(&path).unwrap().is_none());
        assert!(Folder::all(&all).unwrap().is_empty());
        fs::remove_dir(&all).unwrap();
    }
}

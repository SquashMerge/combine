//! The app: it is copied first, and the copy is what is checked and installed.

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};
use std::time::UNIX_EPOCH;

use serde::Deserialize;
use sha2::{Digest, Sha256};

const SIZE_MAX: u64 = 4 << 30;
const FILES_MAX: usize = 100_000;
const DEPTH_MAX: usize = 64;
const INFO_MAX: u64 = 1 << 20;

/// An app that can be installed.
#[derive(Debug)]
pub struct Bundle {
    pub path: PathBuf,
    pub id: String,
    /// When its program was built, in seconds since 1970.
    pub built_at: u64,
    pub sha256: String,
}

/// Why it can't.
#[derive(Debug)]
pub enum NoApp {
    /// It is no app, or can't be read.
    Unfit(String),
    NotForSimulator,
    /// The test ends.
    BrokenOff,
}

impl From<io::Error> for NoApp {
    fn from(error: io::Error) -> Self {
        NoApp::Unfit(format!("The app can't be read: {error}."))
    }
}

impl fmt::Display for NoApp {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            NoApp::Unfit(why) => f.write_str(why),
            NoApp::BrokenOff => f.write_str("Copying the app was broken off: the test ends."),
            NoApp::NotForSimulator => {
                f.write_str("This build is for a device. Build the app for the simulator.")
            }
        }
    }
}

fn unfit<T>(why: impl Into<String>) -> Result<T, NoApp> {
    Err(NoApp::Unfit(why.into()))
}

#[derive(Deserialize)]
struct Info {
    #[serde(rename = "CFBundleExecutable")]
    program: String,
    #[serde(rename = "CFBundleIdentifier")]
    id: String,
    #[serde(rename = "CFBundleSupportedPlatforms", default)]
    platforms: Vec<String>,
}

/// Copies the app at `from` into `into`, which is emptied first, and looks at the copy. `break_off` is
/// asked all the while.
pub fn take(
    from: &Path,
    into: &Path,
    break_off: &mut dyn FnMut() -> bool,
) -> Result<Bundle, NoApp> {
    take_up_to(SIZE_MAX, from, into, break_off)
}

fn take_up_to(
    most: u64,
    from: &Path,
    into: &Path,
    break_off: &mut dyn FnMut() -> bool,
) -> Result<Bundle, NoApp> {
    if !from.is_absolute() {
        return unfit("The app's path isn't a full one.");
    }
    let from = fs::canonicalize(from)?;
    if from.extension().is_none_or(|end| end != "app") || !from.is_dir() {
        return unfit(format!("{} is no app.", from.display()));
    }
    for old in fs::read_dir(into)? {
        fs::remove_dir_all(old?.path())?;
    }
    // Its own name could be anything; the folder's doesn't matter to the simulator.
    let path = into.join("Test.app");
    let mut copy = Copy {
        hash: Sha256::new(),
        left: most,
        files: 0,
        links: Vec::new(),
        break_off,
    };
    copy.folder(&from, &path, Path::new(""), 0)?;
    copy.check_links(&path)?;
    let info = read_info(&path)?;
    if !info
        .platforms
        .iter()
        .any(|platform| platform == "iPhoneSimulator")
    {
        return Err(NoApp::NotForSimulator);
    }
    // The copy has the build's time.
    let built_at = fs::metadata(path.join(&info.program))?
        .modified()?
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs());
    let sha256 = copy
        .hash
        .finalize()
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    Ok(Bundle {
        path,
        id: info.id,
        built_at,
        sha256,
    })
}

fn read_info(app: &Path) -> Result<Info, NoApp> {
    let mut bytes = Vec::new();
    File::open(app.join("Info.plist"))?
        .take(INFO_MAX)
        .read_to_end(&mut bytes)?;
    let info: Info = match plist::from_bytes(&bytes) {
        Ok(info) => info,
        Err(why) => return unfit(format!("The app's Info.plist can't be read: {why}.")),
    };
    let is_plain = |id: &str| {
        !id.is_empty()
            && id.len() <= 255
            && !id.starts_with('-')
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b".-_".contains(&byte))
    };
    if !is_plain(&info.id) {
        return unfit("The app has no usable bundle ID.");
    }
    let program = Path::new(&info.program);
    if program.components().count() != 1
        || !matches!(program.components().next(), Some(Component::Normal(_)))
    {
        return unfit("The app names no program of its own.");
    }
    Ok(info)
}

/// Copies and hashes at once: the same files give the same hash.
struct Copy<'a> {
    hash: Sha256,
    /// How many bytes may still come.
    left: u64,
    files: usize,
    /// Where in the app the links are.
    links: Vec<PathBuf>,
    break_off: &'a mut dyn FnMut() -> bool,
}

impl Copy<'_> {
    fn folder(&mut self, from: &Path, to: &Path, inside: &Path, depth: usize) -> Result<(), NoApp> {
        if depth > DEPTH_MAX {
            return unfit("The app's folders are too deep.");
        }
        DirBuilder::new().mode(0o755).create(to)?;
        let mut names = fs::read_dir(from)?
            .map(|entry| entry.map(|entry| entry.file_name()))
            .collect::<io::Result<Vec<_>>>()?;
        names.sort();
        for name in names {
            self.files += 1;
            if self.files > FILES_MAX {
                return unfit("The app has too many files.");
            }
            let (from, to, inside) = (from.join(&name), to.join(&name), inside.join(&name));
            let facts = fs::symlink_metadata(&from)?;
            if facts.is_dir() {
                self.name(b"folder", &inside);
                self.folder(&from, &to, &inside, depth + 1)?;
            } else if facts.is_symlink() {
                let target = fs::read_link(&from)?;
                self.name(b"link", &inside);
                self.name(b"to", &target);
                symlink(target, &to)?;
                self.links.push(inside);
            } else if facts.is_file() {
                self.name(b"file", &inside);
                let hash = self.file(&from, &to)?;
                self.hash.update(hash);
            } else {
                return unfit(format!(
                    "The app has something that is no file: {}.",
                    inside.display()
                ));
            }
        }
        Ok(())
    }

    /// Copies what is in a file, its time and who may run it. Nothing else: a lock on it (`uchg`) would
    /// keep the copy from being deleted.
    fn file(&mut self, from: &Path, to: &Path) -> Result<[u8; 32], NoApp> {
        let mut from = File::open(from)?;
        let facts = from.metadata()?;
        let mut to = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600 | (facts.mode() & 0o755))
            .open(to)?;
        let (mut hash, mut part) = (Sha256::new(), vec![0; 1 << 18]);
        loop {
            if (self.break_off)() {
                return Err(NoApp::BrokenOff);
            }
            let read = from.read(&mut part)?;
            if read == 0 {
                break;
            }
            let Some(left) = self.left.checked_sub(read as u64) else {
                return unfit("The app is larger than 4 GB.");
            };
            self.left = left;
            hash.update(&part[..read]);
            to.write_all(&part[..read])?;
        }
        to.set_modified(facts.modified()?)?;
        Ok(hash.finalize().into())
    }

    /// A link that leads out of the copy leads to what somebody can still change, and what nobody
    /// counted or hashed.
    fn check_links(&self, copy: &Path) -> Result<(), NoApp> {
        let root = fs::canonicalize(copy)?;
        for link in &self.links {
            if !fs::canonicalize(copy.join(link)).is_ok_and(|end| end.starts_with(&root)) {
                return unfit(format!(
                    "The app has a link that leads out of it or nowhere: {}.",
                    link.display()
                ));
            }
        }
        Ok(())
    }

    fn name(&mut self, kind: &[u8], path: &Path) {
        let path = path.as_os_str().as_bytes();
        self.hash.update(kind);
        self.hash.update((path.len() as u64).to_be_bytes());
        self.hash.update(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_is_copied_counts_and_can_be_broken_off() {
        let dir = std::env::temp_dir().join(format!("combine-try-bundle-{}", std::process::id()));
        let (app, into) = (dir.join("A.app"), dir.join("into"));
        fs::create_dir_all(&app).unwrap();
        fs::create_dir_all(&into).unwrap();
        fs::write(app.join("one"), [1; 600]).unwrap();
        fs::write(app.join("two"), [2; 600]).unwrap();
        let why = |most, ends| {
            take_up_to(most, &app, &into, &mut || ends)
                .unwrap_err()
                .to_string()
        };
        assert!(why(1199, false).contains("4 GB"));
        assert!(why(1200, false).contains("can't be read"), "no Info.plist");
        assert!(why(1200, true).contains("broken off"));
        fs::remove_dir_all(dir).unwrap();
    }
}

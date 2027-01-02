//! The app: it is copied first, and the copy is what is checked and installed.

use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io::{self, Read};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, DirBuilderExt};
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

/// Copies the app at `from` into `into`, which is emptied first, and looks at the copy.
pub fn take(from: &Path, into: &Path) -> Result<Bundle, NoApp> {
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
        size: 0,
        files: 0,
    };
    copy.folder(&from, &path, Path::new(""), 0)?;
    let info = read_info(&path)?;
    if !info
        .platforms
        .iter()
        .any(|platform| platform == "iPhoneSimulator")
    {
        return Err(NoApp::NotForSimulator);
    }
    let built = fs::metadata(path.join(&info.program))?;
    // A copy has its own time, so ask the build.
    let built_at = fs::metadata(from.join(&info.program))
        .unwrap_or(built)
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
struct Copy {
    hash: Sha256,
    size: u64,
    files: usize,
}

impl Copy {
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
            } else if facts.is_file() {
                self.size = self.size.saturating_add(facts.len());
                if self.size > SIZE_MAX {
                    return unfit("The app is larger than 4 GB.");
                }
                fs::copy(&from, &to)?;
                self.name(b"file", &inside);
                self.hash.update(hash_of(&to)?);
            } else {
                return unfit(format!(
                    "The app has something that is no file: {}.",
                    inside.display()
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

fn hash_of(path: &Path) -> io::Result<[u8; 32]> {
    let (mut file, mut hash, mut part) = (File::open(path)?, Sha256::new(), vec![0; 1 << 16]);
    loop {
        match file.read(&mut part)? {
            0 => return Ok(hash.finalize().into()),
            read => hash.update(&part[..read]),
        }
    }
}

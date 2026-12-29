//! The files of web pages, at `<space>/.workspace/panels/<id>/page/`.
//!
//! A pulled repository can hold a page, so nothing in it is trusted to be a plain file: every
//! folder on the way and every entry is checked with `lstat`, a symbolic link, pipe, socket or
//! device is refused by name, and a file is opened with `O_NOFOLLOW` and `O_NONBLOCK` and checked
//! again on the open handle. As in the file store, a process that swaps a folder while a call
//! runs isn't stopped: the paths are opened by name, not from a handle on the folder above. The
//! panel's folder is held open and its identity compared before and after every scan and read, and
//! a file goes to a client only when its bytes have the hash of the version that was approved.

use std::collections::hash_map::DefaultHasher;
use std::fs::{self, File, Metadata};
use std::hash::{Hash as _, Hasher as _};
use std::io::{self, Read as _};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::UNIX_EPOCH;

use super::file_store::{content_hash, read_bounded, Bounded};
use super::file_watch::Stamp;
use crate::core::valid_panel_folder;
use crate::model::SpaceId;
use crate::ports::{
    PageFile, PageFiles, PageProblem, PageScan, PanelIdentity, PAGE_DEPTH_MAX, PAGE_DIR,
    PAGE_FILES_MAX, PAGE_FILE_MAX_BYTES, PAGE_INDEX, PAGE_MAX_BYTES, PAGE_PATH_MAX_BYTES,
};

/// The most entries a look at a page reads, folders and dot names included.
const ENTRIES_MAX: usize = 4 * PAGE_FILES_MAX;
/// How often a scan starts again when the panel's folder was replaced under it.
const SCAN_TRIES: usize = 3;

/// The pages on the real file system.
#[derive(Debug, Clone, Copy, Default)]
pub struct FsPageFiles;

fn unreadable(error: &io::Error) -> PageProblem {
    PageProblem::Unreadable(error.kind().to_string())
}

/// The folder of `panel`, when it and every folder down to it from the space's is a real one.
pub(super) fn panel_folder(space: &SpaceId, panel: &str) -> Option<(PathBuf, Metadata)> {
    if !valid_panel_folder(panel) || !Path::new(&space.0).is_absolute() {
        return None;
    }
    let mut folder = PathBuf::from(&space.0);
    let mut found = None;
    for name in [".workspace", "panels", panel] {
        folder.push(name);
        let meta = fs::symlink_metadata(&folder).ok()?;
        if !meta.is_dir() {
            return None;
        }
        found = Some(meta);
    }
    Some((folder, found?))
}

/// What tells a folder from every other this disk has held: its inode number, which can be used
/// again, with the time it was made.
pub(super) fn identity(meta: &Metadata) -> Option<String> {
    let made = meta.created().ok()?.duration_since(UNIX_EPOCH).ok()?;
    Some(format!(
        "{}-{}-{:09}",
        meta.ino(),
        made.as_secs(),
        made.subsec_nanos()
    ))
}

/// A handle on a folder, never through a link.
pub(super) fn open_folder(path: &Path) -> io::Result<File> {
    fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(path)
}

/// Walks a page and hands every file to `each` with its path and size. The limits on names,
/// counts and sizes are checked before anything is read.
struct Walk {
    entries: usize,
    total: u64,
    files: Vec<(String, u64)>,
}

impl Walk {
    fn folder(&mut self, folder: &Path, prefix: &str, depth: usize) -> Result<(), PageProblem> {
        if depth > PAGE_DEPTH_MAX {
            return Err(PageProblem::BadName);
        }
        for entry in fs::read_dir(folder).map_err(|error| unreadable(&error))? {
            let entry = entry.map_err(|error| unreadable(&error))?;
            self.entries += 1;
            if self.entries > ENTRIES_MAX {
                return Err(PageProblem::TooManyFiles);
            }
            let name = entry.file_name();
            if name.as_encoded_bytes().starts_with(b".") {
                continue;
            }
            let name = name
                .to_str()
                .filter(|name| !name.contains('\\') && !name.chars().any(char::is_control))
                .ok_or(PageProblem::BadName)?;
            let path = format!("{prefix}{name}");
            if path.len() > PAGE_PATH_MAX_BYTES {
                return Err(PageProblem::BadName);
            }
            // The entry's own type and size: a link is never followed.
            let meta = entry.metadata().map_err(|error| unreadable(&error))?;
            if meta.file_type().is_symlink() {
                return Err(PageProblem::Link(path));
            }
            if meta.is_dir() {
                if path == PAGE_INDEX {
                    return Err(PageProblem::NotRegular(path));
                }
                self.folder(&entry.path(), &format!("{path}/"), depth + 1)?;
                continue;
            }
            if !meta.is_file() {
                return Err(PageProblem::NotRegular(path));
            }
            if meta.len() > PAGE_FILE_MAX_BYTES {
                return Err(PageProblem::FileTooLarge(path));
            }
            self.total += meta.len();
            if self.total > PAGE_MAX_BYTES {
                return Err(PageProblem::TooLarge);
            }
            self.files.push((path, meta.len()));
            if self.files.len() > PAGE_FILES_MAX {
                return Err(PageProblem::TooManyFiles);
            }
        }
        Ok(())
    }
}

/// Reads one file of the page at `page`, whose folders were just walked.
fn read_file(page: &Path, path: &str) -> Result<Vec<u8>, PageProblem> {
    let bound = usize::try_from(PAGE_FILE_MAX_BYTES).unwrap_or(usize::MAX);
    match read_bounded(&page.join(path), bound) {
        Ok(Bounded::Bytes(bytes)) => Ok(bytes),
        Ok(Bounded::TooLarge(_)) => Err(PageProblem::FileTooLarge(path.to_owned())),
        Ok(Bounded::NotRegular) => Err(PageProblem::NotRegular(path.to_owned())),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Err(PageProblem::Changing),
        Err(error) => Err(unreadable(&error)),
    }
}

fn scan_files(folder: &Path) -> Result<Vec<PageFile>, PageProblem> {
    let page = folder.join(PAGE_DIR);
    match fs::symlink_metadata(&page) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(PageProblem::Link(PAGE_DIR.to_owned()))
        }
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return Err(PageProblem::NoIndex),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Err(PageProblem::NoIndex),
        Err(error) => return Err(unreadable(&error)),
    }
    let mut walk = Walk {
        entries: 0,
        total: 0,
        files: Vec::new(),
    };
    walk.folder(&page, "", 1)?;
    if !walk.files.iter().any(|(path, _)| path == PAGE_INDEX) {
        return Err(PageProblem::NoIndex);
    }
    walk.files.sort();
    let mut total = 0;
    let mut files = Vec::with_capacity(walk.files.len());
    for (path, _) in walk.files {
        let bytes = read_file(&page, &path)?;
        let size = bytes.len() as u64;
        // A file can have grown since it was listed.
        total += size;
        if total > PAGE_MAX_BYTES {
            return Err(PageProblem::TooLarge);
        }
        files.push(PageFile {
            path,
            size,
            hash: content_hash(&bytes),
        });
    }
    Ok(files)
}

/// The page's folder and the path of `file` in it, when every folder between is a real one.
fn file_place(folder: &Path, file: &str) -> Option<PathBuf> {
    // No file of a page has such a name, and `..` leads out of it.
    if file
        .split('/')
        .any(|step| step.is_empty() || step.starts_with('.'))
    {
        return None;
    }
    let mut at = folder.join(PAGE_DIR);
    let (folders, name) = match file.rsplit_once('/') {
        Some((folders, name)) => (Some(folders), name),
        None => (None, file),
    };
    for step in std::iter::once("").chain(folders.into_iter().flat_map(|path| path.split('/'))) {
        if !step.is_empty() {
            at.push(step);
        }
        if !fs::symlink_metadata(&at).is_ok_and(|meta| meta.is_dir()) {
            return None;
        }
    }
    Some(at.join(name))
}

fn read_same(folder: &Path, file: &PageFile) -> Option<(PathBuf, Vec<u8>)> {
    let path = file_place(folder, &file.path)?;
    let bound = usize::try_from(file.size).ok()?;
    match read_bounded(&path, bound).ok()? {
        Bounded::Bytes(bytes) if content_hash(&bytes) == file.hash => Some((path, bytes)),
        _ => None,
    }
}

/// A digest of what `page`, a panel's page folder, holds, from the `lstat` of each entry whose
/// name doesn't start with a dot: it differs when a file was written, added, removed or
/// replaced. It takes each entry it looks at from `budget`, and is `None` once that is used up.
/// A `page` that isn't a real folder is its own stamp.
pub(super) fn page_digest(page: &Path, budget: &mut usize) -> Option<u64> {
    let own = Stamp::lstat(page);
    let mut digest = stamp_digest("", &own.identity());
    if own.is_dir() {
        folder_digest(page, "", 1, budget, &mut digest)?;
    }
    Some(digest)
}

fn stamp_digest(path: &str, stamp: &Stamp) -> u64 {
    let mut hasher = DefaultHasher::new();
    path.hash(&mut hasher);
    stamp.hash(&mut hasher);
    hasher.finish()
}

fn folder_digest(
    folder: &Path,
    prefix: &str,
    depth: usize,
    budget: &mut usize,
    digest: &mut u64,
) -> Option<()> {
    if depth > PAGE_DEPTH_MAX {
        return Some(());
    }
    for entry in fs::read_dir(folder).ok().into_iter().flatten().flatten() {
        *budget = budget.checked_sub(1)?;
        let name = entry.file_name();
        if name.as_encoded_bytes().starts_with(b".") {
            continue;
        }
        let path = format!("{prefix}{}", name.to_string_lossy());
        let stamp = Stamp::of(&entry.metadata());
        // A folder's own times change with the dot names in it, which don't count.
        let seen = if stamp.is_dir() {
            stamp.identity()
        } else {
            stamp.clone()
        };
        // Added up, so the order a folder lists its entries in doesn't matter.
        *digest = digest.wrapping_add(stamp_digest(&path, &seen));
        if stamp.is_dir() {
            folder_digest(
                &entry.path(),
                &format!("{path}/"),
                depth + 1,
                budget,
                digest,
            )?;
        }
    }
    Some(())
}

/// Removes the folders of a page that hold no file, the deepest first. One that still holds
/// something stays, and a link is never followed.
fn prune(folder: &Path, depth: usize) {
    if depth > PAGE_DEPTH_MAX || !fs::symlink_metadata(folder).is_ok_and(|meta| meta.is_dir()) {
        return;
    }
    for entry in fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .take(ENTRIES_MAX)
        .filter(|entry| !entry.file_name().as_encoded_bytes().starts_with(b"."))
    {
        prune(&entry.path(), depth + 1);
    }
    let _ = fs::remove_file(folder.join(".DS_Store"));
    let _ = fs::remove_dir(folder);
}

impl PageFiles for FsPageFiles {
    fn scan(&self, space: &SpaceId, panel: &str) -> PageScan {
        for _ in 0..SCAN_TRIES {
            let Some((folder, meta)) = panel_folder(space, panel) else {
                return PageScan {
                    folder: None,
                    files: Err(PageProblem::NoIndex),
                };
            };
            // Held open over the scan, so its inode number can't go to another folder meanwhile.
            let open = open_folder(&folder);
            let files = scan_files(&folder);
            // The files must be those of the folder the answer names.
            let same = panel_folder(space, panel).is_some_and(|(_, after)| {
                (after.dev(), after.ino()) == (meta.dev(), meta.ino())
                    && identity(&after) == identity(&meta)
            });
            drop(open);
            if same && files != Err(PageProblem::Changing) {
                return PageScan {
                    folder: identity(&meta),
                    files,
                };
            }
        }
        PageScan {
            folder: panel_folder(space, panel).and_then(|(_, meta)| identity(&meta)),
            files: Err(PageProblem::Changing),
        }
    }

    fn identity(&self, space: &SpaceId, panel: &str) -> PanelIdentity {
        match panel_folder(space, panel) {
            None => PanelIdentity::Missing,
            Some((_, meta)) => identity(&meta).map_or(PanelIdentity::Unknown, PanelIdentity::Is),
        }
    }

    fn read(&self, space: &SpaceId, panel: &str, folder: &str, file: &PageFile) -> Option<Vec<u8>> {
        let (at, _) = panel_folder(space, panel)?;
        let same = |meta: &Metadata| identity(meta).as_deref() == Some(folder);
        // Held open over the read, so its inode number can't go to another folder meanwhile.
        let open = open_folder(&at).ok()?;
        if !same(&open.metadata().ok()?) {
            return None;
        }
        let (_, bytes) = read_same(&at, file)?;
        let (_, after) = panel_folder(space, panel)?;
        same(&after).then_some(bytes)
    }

    fn remove(&self, space: &SpaceId, panel: &str, files: &[PageFile]) {
        let Some((folder, _)) = panel_folder(space, panel) else {
            return;
        };
        for file in files {
            if let Some((path, _)) = read_same(&folder, file) {
                if let Err(error) = fs::remove_file(&path) {
                    eprintln!("combined: cannot remove a file of the page {panel}: {error}");
                }
            }
        }
        prune(&folder.join(PAGE_DIR), 1);
        let _ = fs::remove_dir(&folder);
    }

    fn random_key(&self) -> io::Result<String> {
        let mut bytes = [0u8; 32];
        File::open("/dev/urandom")?.read_exact(&mut bytes)?;
        Ok(bytes.iter().map(|byte| format!("{byte:02x}")).collect())
    }
}

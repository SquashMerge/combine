//! The per-space file store on disk, at `<space>/.workspace/<path>`.
//!
//! Panel reads use `read`, which looks at the fallback copy first; `list_dir` lists only the
//! project's folder.
//!
//! A pulled repository can put a symlink at `.workspace`, at any directory under it or at the
//! file itself, so the store refuses every symlink on the way: each component is checked with
//! `symlink_metadata`, the verified directory is canonicalized and must still lie under the
//! canonical `.workspace`, and the read or the atomic write then uses that canonical path.
//!
//! The write that creates `.workspace` also has git ignore it ([`exclude_workspace`]).
//!
//! When the project can't be written (`PermissionDenied` or `ReadOnlyFilesystem`, whether from
//! the folder check, from creating the folders or from the write itself) and the store has a fallback root, the bytes
//! go to `<root>/<sha256(space) in hex>/<path>` and the write reports `read_only`. A refusal
//! for a symlink, a path outside `.workspace` or a relative space is not such a failure: it
//! stays `Unavailable` and never reaches the fallback.
//!
//! A read takes only a regular file. A FIFO, device, socket or directory at the file's path,
//! in the project or as the fallback copy, is refused with "is not a regular file" and never
//! read: the daemon's file work runs on lane threads, and a blocking open or read of a FIFO would
//! hold its lane, and every client waiting on it, forever. The file is opened with `O_NONBLOCK`, so even a FIFO swapped in after
//! the type check doesn't block the open, and `O_NOFOLLOW`; its type is then checked again on
//! the opened handle, before any byte is read.
//!
//! The directory checks are not race-free. Std offers no descriptor-relative open without
//! `unsafe`, so a process that can modify the space's folder while a call runs can still swap
//! a directory component for a symlink between the check and the open. The checks close the
//! case of a symlink already present in the working tree, not a concurrent attacker.

use std::collections::BTreeMap;
use std::io::{self, Read as _};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
#[cfg(feature = "test-support")]
use std::sync::Arc;
use std::sync::{Mutex, PoisonError};

use async_trait::async_trait;
use futures::stream::{self, BoxStream, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::{self, UnboundedReceiver};

use super::git_exclude::exclude_workspace;
use super::safe_write::write_atomic;
use super::watcher::{FolderUse, FoldersUsed, ServedPanels, SpaceWatcher};
use crate::model::{ContentHash, SpaceId};
use crate::ports::{
    valid_store_path, DirListing, EntryKind, FileChange, FileStore, ListedEntry, StoreError,
    StoreRevision, StoredFile, WriteOutcome,
};

/// Called by `read` with the space and path, right after the revision is taken.
#[cfg(feature = "test-support")]
type ReadHook = Arc<dyn Fn(&SpaceId, &str) + Send + Sync>;

/// Files under each space's `.workspace/` folder. Revisions are kept in memory: each space's
/// starts at 0 and goes up by 1 on every successful write by this store. The revisions lock
/// guards only the counter and is never held across file I/O, so a slow call holds no other.
pub struct FsFileStore {
    revisions: Mutex<BTreeMap<SpaceId, u64>>,
    #[cfg(feature = "test-support")]
    read_hook: Mutex<Option<ReadHook>>,
    fallback: Option<PathBuf>,
    watcher: Mutex<Option<SpaceWatcher>>,
    /// The panels the daemon serves, by space, shared with the watcher once it starts, so
    /// [`FileStore::served_panels`] never waits on a watch setup.
    served: ServedPanels,
    /// Which `.workspace/` each call found, shared with the watcher in the same way.
    used: FoldersUsed,
    /// The watcher's notify events are dropped, so only its check of the disk reports a change.
    #[cfg(feature = "test-support")]
    without_events: bool,
    changes_tx: mpsc::UnboundedSender<FileChange>,
    changes_rx: Mutex<Option<UnboundedReceiver<FileChange>>>,
}

impl Default for FsFileStore {
    fn default() -> Self {
        let (changes_tx, changes_rx) = mpsc::unbounded_channel();
        FsFileStore {
            revisions: Mutex::new(BTreeMap::new()),
            #[cfg(feature = "test-support")]
            read_hook: Mutex::new(None),
            fallback: None,
            watcher: Mutex::new(None),
            served: ServedPanels::default(),
            used: FoldersUsed::default(),
            #[cfg(feature = "test-support")]
            without_events: false,
            changes_tx,
            changes_rx: Mutex::new(Some(changes_rx)),
        }
    }
}

impl FsFileStore {
    /// A store without a fallback: a project that can't be written gives `ReadOnly`.
    pub fn new() -> Self {
        Self::default()
    }

    /// A store that writes to `<root>/<hash of the space>/<path>` when the project can't be
    /// written.
    pub fn with_fallback(root: impl Into<PathBuf>) -> Self {
        FsFileStore {
            fallback: Some(root.into()),
            ..Self::default()
        }
    }

    /// A store whose watcher never reports a notify event, as when `fseventsd` holds the events
    /// back: only its check of the disk every second reports a change made outside it.
    #[cfg(feature = "test-support")]
    pub fn without_events() -> Self {
        FsFileStore {
            without_events: true,
            ..Self::default()
        }
    }

    /// Sets a hook that `read` calls with its space and path once it has taken the revision, and
    /// before any file work.
    #[cfg(feature = "test-support")]
    pub fn on_read(&self, hook: impl Fn(&SpaceId, &str) + Send + Sync + 'static) {
        *self
            .read_hook
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Arc::new(hook));
    }

    /// Sets a hook called with the space as each read, listing, write and removal starts, once its
    /// space and path are accepted, and with `true` as it ends, before the daemon has the outcome.
    #[cfg(feature = "test-support")]
    pub fn on_call(&self, hook: impl Fn(&SpaceId, bool) + Send + Sync + 'static) {
        self.used.set_hook(Arc::new(hook));
    }

    /// The space's counter now. The lock is held only to copy it.
    fn revision_of(&self, space: &SpaceId) -> StoreRevision {
        let revisions = self
            .revisions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        StoreRevision(revisions.get(space).copied().unwrap_or(0))
    }

    /// Adds 1 to the space's counter after a successful write, and gives the new value.
    fn bump_revision(&self, space: &SpaceId) -> StoreRevision {
        let mut revisions = self
            .revisions
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let revision = revisions.entry(space.clone()).or_insert(0);
        *revision += 1;
        StoreRevision(*revision)
    }

    fn fallback_file(&self, space: &SpaceId, path: &str) -> Option<PathBuf> {
        if !valid_store_path(path) {
            return None;
        }
        let root = self.fallback.as_ref()?;
        Some(root.join(space.sha256_hex()).join(path))
    }
}

pub(super) fn content_hash(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

fn file_path(space: &SpaceId, path: &str) -> Result<PathBuf, StoreError> {
    if !valid_store_path(path) {
        return Err(StoreError::InvalidPath);
    }
    let folder = Path::new(&space.0);
    if !folder.is_absolute() {
        return Err(StoreError::Unavailable(format!(
            "space {} is not an absolute folder",
            space.0
        )));
    }
    Ok(folder.join(".workspace").join(path))
}

fn unavailable(error: io::Error) -> StoreError {
    StoreError::Unavailable(error.to_string())
}

fn refused(what: &Path, why: &str) -> StoreError {
    StoreError::Unavailable(format!("{} {why}", what.display()))
}

/// The project can't be written, as opposed to being refused or broken.
fn is_denied(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
    )
}

/// Why [`checked_folder`] gave up: the store refused the path, or creating a folder was denied.
enum Checked {
    Refused(StoreError),
    Denied(io::Error),
}

impl Checked {
    fn into_store(self) -> StoreError {
        match self {
            Checked::Refused(error) => error,
            Checked::Denied(error) => unavailable(error),
        }
    }
}

impl From<StoreError> for Checked {
    fn from(error: StoreError) -> Checked {
        Checked::Refused(error)
    }
}

/// A failure to create a folder: denied when the project can't be written there.
fn created(error: io::Error) -> Checked {
    if is_denied(&error) {
        Checked::Denied(error)
    } else {
        Checked::Refused(unavailable(error))
    }
}

/// Verifies `<space>/.workspace` and every directory in `folders` below it, and returns the
/// canonical path of the last one. `None` means a component is missing, which only a call
/// without `create` reaches. A symlink or non-directory at any component is refused, and the
/// canonical folder must still lie under the canonical `.workspace`. `used` notes which `.workspace`
/// it found.
///
/// The checks and the later open are separate steps: see the module note on the race.
fn checked_folder(
    space: &SpaceId,
    folders: &[&str],
    create: bool,
    used: &mut FolderUse,
) -> Result<Option<PathBuf>, Checked> {
    let folder = Path::new(&space.0);
    if !folder.is_absolute() {
        return Err(StoreError::Unavailable(format!(
            "space {} is not an absolute folder",
            space.0
        ))
        .into());
    }
    let workspace = folder.join(".workspace");
    let mut dir = workspace.clone();
    for step in std::iter::once(None).chain(folders.iter().map(Some)) {
        match step {
            None if create => {
                let new = std::fs::symlink_metadata(&dir)
                    .is_err_and(|error| error.kind() == io::ErrorKind::NotFound);
                std::fs::create_dir_all(&dir).map_err(created)?;
                if new {
                    eprintln!("combined: {}", exclude_workspace(folder));
                }
            }
            None => {}
            Some(segment) => {
                dir.push(segment);
                if create {
                    match std::fs::create_dir(&dir) {
                        Err(error) if error.kind() != io::ErrorKind::AlreadyExists => {
                            return Err(created(error))
                        }
                        _ => {}
                    }
                }
            }
        }
        let found = std::fs::symlink_metadata(&dir);
        if step.is_none() {
            used.checked(&found);
        }
        match found {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(refused(&dir, "is a symlink; the file store does not follow it").into())
            }
            Ok(meta) if meta.is_dir() => {}
            Ok(_) => return Err(refused(&dir, "is not a directory").into()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(created(error)),
        }
    }
    let root = std::fs::canonicalize(&workspace).map_err(created)?;
    let canonical = std::fs::canonicalize(&dir).map_err(created)?;
    if !canonical.starts_with(&root) {
        return Err(refused(&dir, "resolves outside .workspace").into());
    }
    Ok(Some(canonical))
}

/// Verifies the folders down to the file's parent with [`checked_folder`] and returns the
/// file's path inside the canonical parent. `None` means a folder is missing. A symlink at the
/// file itself is refused too.
fn checked_file(
    space: &SpaceId,
    path: &str,
    create: bool,
    used: &mut FolderUse,
) -> Result<Option<PathBuf>, Checked> {
    file_path(space, path)?;
    let segments: Vec<&str> = path.split('/').collect();
    let (name, folders) = segments.split_last().ok_or(StoreError::InvalidPath)?;
    let Some(parent) = checked_folder(space, folders, create, used)? else {
        return Ok(None);
    };
    let file = parent.join(name);
    match std::fs::symlink_metadata(&file) {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(refused(&file, "is a symlink; the file store does not follow it").into())
        }
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(created(error)),
    }
    Ok(Some(file))
}

/// Lists the entries of `dir`, skipping names that aren't UTF-8. Stops after `max_entries + 1`
/// kept entries, sorts them by name and cuts the list to `max_entries`. The watcher's check of
/// `panels/` lists through this too, so both see the same entries.
pub(super) fn read_listing(dir: &Path, max_entries: usize) -> Result<DirListing, StoreError> {
    let keep = max_entries.saturating_add(1);
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(dir).map_err(unavailable)? {
        let entry = entry.map_err(unavailable)?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let file_type = entry.file_type().map_err(unavailable)?;
        let kind = if file_type.is_symlink() {
            EntryKind::Symlink
        } else if file_type.is_dir() {
            EntryKind::Directory
        } else if file_type.is_file() {
            EntryKind::File
        } else {
            EntryKind::Other
        };
        entries.push(ListedEntry { name, kind });
        if entries.len() >= keep {
            break;
        }
    }
    entries.sort_by(|a, b| a.name.as_bytes().cmp(b.name.as_bytes()));
    let truncated = entries.len() > max_entries;
    entries.truncate(max_entries);
    Ok(DirListing { entries, truncated })
}

/// What a bounded read found.
pub(super) enum Bounded {
    Bytes(Vec<u8>),
    /// More than the bound: the file's size, as far as is known.
    TooLarge(u64),
    /// Not a regular file: nothing was read.
    NotRegular,
}

/// Reads `path`, but never more than `max_bytes + 1` bytes of it, so a huge file, or one that
/// grows during the read, costs at most that. Only a regular file is read, and neither the
/// open nor the read waits on a FIFO: see the module note.
pub(super) fn read_bounded(path: &Path, max_bytes: usize) -> io::Result<Bounded> {
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Ok(Bounded::NotRegular);
    }
    let file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK | libc::O_NOFOLLOW)
        .open(path)?;
    read_opened(file, max_bytes)
}

/// [`read_bounded`] of a file that is open already.
pub(super) fn read_opened(file: std::fs::File, max_bytes: usize) -> io::Result<Bounded> {
    let meta = file.metadata()?;
    if !meta.file_type().is_file() {
        return Ok(Bounded::NotRegular);
    }
    let len = meta.len();
    let cap = u64::try_from(max_bytes)
        .unwrap_or(u64::MAX)
        .saturating_add(1);
    let mut bytes = Vec::with_capacity(usize::try_from(len.min(cap)).unwrap_or(0));
    file.take(cap).read_to_end(&mut bytes)?;
    if bytes.len() > max_bytes {
        let read = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        return Ok(Bounded::TooLarge(len.max(read)));
    }
    Ok(Bounded::Bytes(bytes))
}

#[async_trait]
impl FileStore for FsFileStore {
    async fn read(
        &self,
        space: &SpaceId,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<StoredFile>, StoreError> {
        let revision = self.revision_of(space);
        #[cfg(feature = "test-support")]
        {
            let hook = self
                .read_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if let Some(hook) = hook {
                hook(space, path);
            }
        }
        file_path(space, path)?;
        let mut used = self.used.start(space);
        if let Some(copy) = self.fallback_file(space, path) {
            match read_bounded(&copy, max_bytes) {
                Ok(found) => {
                    let what = format!("the fallback copy of {path}");
                    return found_file(found, revision, true, &what).map(Some);
                }
                Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                Err(error) => return Err(unavailable(error)),
            }
        }
        let Some(file) =
            checked_file(space, path, false, &mut used).map_err(Checked::into_store)?
        else {
            return Ok(None);
        };
        match read_bounded(&file, max_bytes) {
            Ok(found) => {
                found_file(found, revision, false, &format!(".workspace/{path}")).map(Some)
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(unavailable(error)),
        }
    }

    async fn write(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        file_path(space, path)?;
        let mut used = self.used.start(space);
        let copy = self.fallback_file(space, path);
        let mut aside = copy
            .as_ref()
            .filter(|copy| copy.is_file())
            .map(|_| "the fallback copy is authoritative".to_string());
        if aside.is_none() {
            aside = match checked_file(space, path, true, &mut used) {
                Ok(Some(file)) => match write_atomic(&file, &bytes, 0o644) {
                    Ok(()) => None,
                    Err(error) if is_denied(&error) => Some(error.to_string()),
                    Err(error) => return Err(unavailable(error)),
                },
                Ok(None) => {
                    return Err(StoreError::Unavailable(
                        "the folder could not be created".to_string(),
                    ))
                }
                Err(Checked::Denied(error)) => Some(error.to_string()),
                Err(Checked::Refused(error)) => return Err(error),
            };
        }
        if let Some(detail) = &aside {
            let Some(copy) = copy else {
                return Err(StoreError::ReadOnly(detail.clone()));
            };
            if let Some(parent) = copy.parent() {
                std::fs::create_dir_all(parent).map_err(unavailable)?;
            }
            write_atomic(&copy, &bytes, 0o644).map_err(unavailable)?;
        }
        Ok(WriteOutcome {
            revision: self.bump_revision(space),
            hash: content_hash(&bytes),
            read_only: aside.is_some(),
        })
    }

    async fn write_project(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        file_path(space, path)?;
        let mut used = self.used.start(space);
        match checked_file(space, path, true, &mut used) {
            Ok(Some(file)) => match write_atomic(&file, &bytes, 0o644) {
                Ok(()) => {}
                Err(error) if is_denied(&error) => {
                    return Err(StoreError::ReadOnly(error.to_string()))
                }
                Err(error) => return Err(unavailable(error)),
            },
            Ok(None) => {
                return Err(StoreError::Unavailable(
                    "the folder could not be created".to_string(),
                ))
            }
            Err(Checked::Denied(error)) => return Err(StoreError::ReadOnly(error.to_string())),
            Err(Checked::Refused(error)) => return Err(error),
        }
        Ok(WriteOutcome {
            revision: self.bump_revision(space),
            hash: content_hash(&bytes),
            read_only: false,
        })
    }

    async fn remove_file(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        file_path(space, path)?;
        let mut used = self.used.start(space);
        let file = match checked_file(space, path, false, &mut used) {
            Ok(Some(file)) => file,
            Ok(None) => return Ok(()),
            Err(Checked::Denied(error)) => return Err(StoreError::ReadOnly(error.to_string())),
            Err(Checked::Refused(error)) => return Err(error),
        };
        match std::fs::remove_file(&file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(error) if is_denied(&error) => Err(StoreError::ReadOnly(error.to_string())),
            Err(error) => Err(unavailable(error)),
        }
    }

    async fn remove_dir(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        file_path(space, path)?;
        let mut used = self.used.start(space);
        let folders: Vec<&str> = path.split('/').collect();
        let dir = match checked_folder(space, &folders, false, &mut used) {
            Ok(Some(dir)) => dir,
            Ok(None) => return Ok(()),
            Err(Checked::Denied(error)) => return Err(StoreError::ReadOnly(error.to_string())),
            Err(Checked::Refused(error)) => return Err(error),
        };
        match std::fs::remove_dir(&dir) {
            Ok(()) => Ok(()),
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::DirectoryNotEmpty
                ) =>
            {
                Ok(())
            }
            Err(error) if is_denied(&error) => Err(StoreError::ReadOnly(error.to_string())),
            Err(error) => Err(unavailable(error)),
        }
    }

    async fn list_dir(
        &self,
        space: &SpaceId,
        path: &str,
        max_entries: usize,
    ) -> Result<Option<DirListing>, StoreError> {
        file_path(space, path)?;
        let mut used = self.used.start(space);
        let folders: Vec<&str> = path.split('/').collect();
        let Some(dir) =
            checked_folder(space, &folders, false, &mut used).map_err(Checked::into_store)?
        else {
            return Ok(None);
        };
        read_listing(&dir, max_entries).map(Some)
    }

    async fn revision(&self, space: &SpaceId) -> Result<StoreRevision, StoreError> {
        Ok(self.revision_of(space))
    }

    async fn watch(&self, space: &SpaceId) -> Result<(), StoreError> {
        let mut slot = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        if slot.is_none() {
            #[cfg(feature = "test-support")]
            let events = !self.without_events;
            #[cfg(not(feature = "test-support"))]
            let events = true;
            let started = SpaceWatcher::serving(
                self.changes_tx.clone(),
                self.served.clone(),
                self.used.clone(),
                events,
            );
            let watcher = started.map_err(|error| StoreError::Unavailable(error.to_string()))?;
            *slot = Some(watcher);
        }
        match slot.as_ref() {
            Some(watcher) => watcher
                .watch(space)
                .map_err(|error| StoreError::Unavailable(error.to_string())),
            None => Ok(()),
        }
    }

    async fn unwatch(&self, space: &SpaceId) {
        let slot = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(watcher) = slot.as_ref() {
            watcher.unwatch(space);
        }
    }

    fn served_panels(&self, space: &SpaceId, ids: &[String]) {
        self.served.set(space, ids);
    }

    fn changes(&self) -> BoxStream<'static, FileChange> {
        let receiver = self
            .changes_rx
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        match receiver {
            Some(receiver) => stream::unfold(receiver, |mut receiver| async move {
                receiver.recv().await.map(|change| (change, receiver))
            })
            .boxed(),
            None => stream::empty().boxed(),
        }
    }
}

/// `what` names the file in the refusal of one that isn't regular.
fn found_file(
    found: Bounded,
    revision: StoreRevision,
    read_only: bool,
    what: &str,
) -> Result<StoredFile, StoreError> {
    match found {
        Bounded::Bytes(bytes) => Ok(stored(bytes, revision, read_only)),
        Bounded::TooLarge(size) => Err(StoreError::TooLarge { size, read_only }),
        Bounded::NotRegular => Err(StoreError::Unavailable(format!(
            "{what} is not a regular file"
        ))),
    }
}

fn stored(bytes: Vec<u8>, revision: StoreRevision, read_only: bool) -> StoredFile {
    StoredFile {
        hash: content_hash(&bytes),
        bytes,
        revision,
        read_only,
    }
}

/// Enumerates host directory metadata without opening any child for reading.
pub struct FsHostDirectories {
    /// The daemon's own home folder, which a browse may name as `~`.
    pub home: Option<PathBuf>,
}

impl FsHostDirectories {
    /// The absolute path of `~` and `~/…`. Every other path, `~name` among them, stays as it is.
    fn absolute(&self, path: String) -> Option<String> {
        let below = match path.strip_prefix('~') {
            Some("") => "",
            Some(rest) if rest.starts_with('/') => rest.trim_matches('/'),
            _ => return Some(path),
        };
        let home = self.home.as_deref()?;
        let folder = if below.is_empty() {
            home.to_owned()
        } else {
            home.join(below)
        };
        folder.into_os_string().into_string().ok()
    }
}

impl crate::ports::HostDirectories for FsHostDirectories {
    fn read(
        &self,
        path: String,
        mode: crate::ports::DirectoryRead,
    ) -> Result<crate::ports::HostDirectory, combine_protocol::SpaceManagementRefusalCode> {
        use crate::ports::{DirectoryRead, HostDirectory};
        use combine_protocol::{SpaceDirectoryEntry, SpaceManagementRefusalCode::InvalidDirectory};

        const PATH_LIMIT: usize = 4 * 1024;
        const SCAN_LIMIT: usize = 1024;
        const ENTRY_LIMIT: usize = 200;

        // Only to look around: what creates a space names its folder in full.
        let path = match mode {
            DirectoryRead::Browse => self.absolute(path).ok_or(InvalidDirectory)?,
            DirectoryRead::Check => path,
        };
        let folder = std::path::Path::new(&path);
        if path.len() > PATH_LIMIT || path.contains('\0') || !folder.is_absolute() {
            return Err(InvalidDirectory);
        }
        // Opening the directory (not just statting it) also checks readability. The caller's
        // spelling is retained even if this explicit path traverses a symlink.
        let listing = std::fs::read_dir(folder).map_err(|_| InvalidDirectory)?;
        let parent = folder
            .parent()
            .and_then(std::path::Path::to_str)
            .map(str::to_owned);
        let mut entries = Vec::new();
        let mut truncated = false;
        if matches!(mode, DirectoryRead::Browse) {
            for (i, entry) in listing.take(SCAN_LIMIT + 1).enumerate() {
                let entry = entry.map_err(|_| InvalidDirectory)?;
                if i == SCAN_LIMIT {
                    truncated = true;
                    break;
                }
                if !entry.file_type().map_err(|_| InvalidDirectory)?.is_dir() {
                    continue;
                }
                let Ok(name) = entry.file_name().into_string() else {
                    continue;
                };
                let child = folder.join(&name);
                let Some(child) = child.to_str().filter(|child| child.len() <= PATH_LIMIT) else {
                    truncated = true;
                    continue;
                };
                entries.push(SpaceDirectoryEntry {
                    name,
                    path: child.to_owned(),
                });
            }
            entries.sort_unstable_by(|a, b| a.name.cmp(&b.name));
            truncated |= entries.len() > ENTRY_LIMIT;
            entries.truncate(ENTRY_LIMIT);
        }
        Ok(HostDirectory {
            path,
            parent,
            entries,
            truncated,
        })
    }
}

#![cfg(feature = "test-support")]
//! An in-memory [`FileStore`] with one revision counter per space.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use futures::stream::{self, BoxStream, StreamExt};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::model::{ContentHash, SpaceId};
use crate::ports::{
    valid_store_path, DirListing, EntryKind, FileChange, FileStore, ListedEntry, StoreError,
    StoreRevision, StoredFile, WriteOutcome,
};

#[derive(Default)]
struct SpaceFiles {
    revision: u64,
    files: BTreeMap<String, Vec<u8>>,
    /// Where writes go while the space is read-only.
    fallback: BTreeMap<String, Vec<u8>>,
    read_only: bool,
    watched: bool,
    /// The paths changed since the space was unwatched; none before its first watch.
    unreported: Option<BTreeSet<String>>,
    write_counts: BTreeMap<String, u64>,
    remove_counts: BTreeMap<String, u64>,
    read_counts: BTreeMap<String, u64>,
    list_counts: BTreeMap<String, u64>,
    fail_next_write: Option<StoreError>,
    /// Every write to the space fails with this until it is cleared.
    write_error: Option<StoreError>,
    /// Every watch of the space fails with this until it is cleared.
    watch_error: Option<StoreError>,
    watch_count: u64,
    unwatch_count: u64,
}

struct State {
    spaces: BTreeMap<SpaceId, SpaceFiles>,
    changes: UnboundedSender<FileChange>,
}

impl State {
    /// Queues a change for a watched space, or keeps it for the next watch of one that was
    /// unwatched. Called with the state's lock held, so a change is in the stream before the
    /// call that caused it returns.
    fn notify(&mut self, space: &SpaceId, path: &str) {
        let Some(entry) = self.spaces.get_mut(space) else {
            return;
        };
        if let Some(unreported) = &mut entry.unreported {
            unreported.insert(path.to_string());
        } else if entry.watched {
            let _ = self.changes.send(FileChange {
                space: space.clone(),
                path: path.to_string(),
            });
        }
    }
}

/// Files by space and path. A write bumps its space's revision; reads report the revision the
/// space has at the time. A write to a watched space queues a [`FileChange`], and so does
/// [`MemoryFileStore::write_outside`] and [`MemoryFileStore::remove_outside`], which stand for
/// someone else editing the file. Any path counts, so `settings.json` and `plugins.lock.json` are
/// reported as the real watcher reports them.
pub struct MemoryFileStore {
    state: Mutex<State>,
    changes: Mutex<Option<UnboundedReceiver<FileChange>>>,
    fallback: bool,
}

impl Default for MemoryFileStore {
    fn default() -> Self {
        let (changes_tx, changes_rx) = mpsc::unbounded_channel();
        MemoryFileStore {
            state: Mutex::new(State {
                spaces: BTreeMap::new(),
                changes: changes_tx,
            }),
            changes: Mutex::new(Some(changes_rx)),
            fallback: true,
        }
    }
}

fn content_hash(bytes: &[u8]) -> ContentHash {
    ContentHash(Sha256::digest(bytes).into())
}

impl MemoryFileStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// A read-only space then answers writes with `ReadOnly`, as a store with no fallback does.
    pub fn without_fallback(mut self) -> Self {
        self.fallback = false;
        self
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// While set, writes to `space` go to the fallback copy, or fail with `ReadOnly` without one.
    pub fn set_read_only(&self, space: &SpaceId, read_only: bool) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .read_only = read_only;
    }

    /// The next write to `space` fails with `error`.
    pub fn fail_next_write(&self, space: &SpaceId, error: StoreError) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .fail_next_write = Some(error);
    }

    /// While `error` is set, every write to `space` fails with it.
    pub fn fail_writes(&self, space: &SpaceId, error: Option<StoreError>) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .write_error = error;
    }

    /// While `error` is set, every watch of `space` fails with it and the space is not watched.
    pub fn fail_watch(&self, space: &SpaceId, error: Option<StoreError>) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .watch_error = error;
    }

    /// How many watches of the space reached the store.
    pub fn watch_count(&self, space: &SpaceId) -> u64 {
        self.state()
            .spaces
            .get(space)
            .map_or(0, |entry| entry.watch_count)
    }

    /// How many times the space was asked to be unwatched.
    pub fn unwatch_count(&self, space: &SpaceId) -> u64 {
        self.state()
            .spaces
            .get(space)
            .map_or(0, |entry| entry.unwatch_count)
    }

    /// Whether the space's changes are reported now.
    pub fn is_watched(&self, space: &SpaceId) -> bool {
        self.state()
            .spaces
            .get(space)
            .is_some_and(|entry| entry.watched)
    }

    /// Replaces a file as someone else would, without the store's own bookkeeping, and queues a
    /// change.
    pub fn write_outside(&self, space: &SpaceId, path: &str, bytes: Vec<u8>) {
        let mut state = self.state();
        state
            .spaces
            .entry(space.clone())
            .or_default()
            .files
            .insert(path.to_string(), bytes);
        state.notify(space, path);
    }

    /// Replaces a file as someone else would, and queues no change: the edit is seen only
    /// through a later event or rescan.
    pub fn write_quiet(&self, space: &SpaceId, path: &str, bytes: Vec<u8>) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .files
            .insert(path.to_string(), bytes);
    }

    /// Queues a change for `path` on a watched space and touches no file, as a folder event or a
    /// rescan would.
    pub fn notify_outside(&self, space: &SpaceId, path: &str) {
        self.state().notify(space, path);
    }

    /// Puts a fallback copy of a file by hand. The fallback copy is not watched, so no change is
    /// queued.
    pub fn put_fallback(&self, space: &SpaceId, path: &str, bytes: Vec<u8>) {
        self.state()
            .spaces
            .entry(space.clone())
            .or_default()
            .fallback
            .insert(path.to_string(), bytes);
    }

    /// Deletes a file as someone else would, and queues a change.
    pub fn remove_outside(&self, space: &SpaceId, path: &str) {
        let mut state = self.state();
        if let Some(entry) = state.spaces.get_mut(space) {
            entry.files.remove(path);
        }
        state.notify(space, path);
    }

    /// Deletes a file as someone else would, and queues no change.
    pub fn remove_quiet(&self, space: &SpaceId, path: &str) {
        if let Some(entry) = self.state().spaces.get_mut(space) {
            entry.files.remove(path);
        }
    }

    /// The project's copy of a file.
    pub fn bytes(&self, space: &SpaceId, path: &str) -> Option<Vec<u8>> {
        let state = self.state();
        state.spaces.get(space)?.files.get(path).cloned()
    }

    /// The fallback copy of a file.
    pub fn fallback_bytes(&self, space: &SpaceId, path: &str) -> Option<Vec<u8>> {
        let state = self.state();
        state.spaces.get(space)?.fallback.get(path).cloned()
    }

    /// How many writes to the file succeeded, to the project or the fallback.
    pub fn write_count(&self, space: &SpaceId, path: &str) -> u64 {
        let state = self.state();
        state
            .spaces
            .get(space)
            .and_then(|entry| entry.write_counts.get(path))
            .copied()
            .unwrap_or(0)
    }

    /// How many removals of the file succeeded.
    pub fn remove_count(&self, space: &SpaceId, path: &str) -> u64 {
        let state = self.state();
        state
            .spaces
            .get(space)
            .and_then(|entry| entry.remove_counts.get(path))
            .copied()
            .unwrap_or(0)
    }

    /// How many reads of the file reached the store, found or not.
    pub fn read_count(&self, space: &SpaceId, path: &str) -> u64 {
        let state = self.state();
        state
            .spaces
            .get(space)
            .and_then(|entry| entry.read_counts.get(path))
            .copied()
            .unwrap_or(0)
    }

    /// How many listings of the folder reached the store, after the path check.
    pub fn list_count(&self, space: &SpaceId, path: &str) -> u64 {
        let state = self.state();
        state
            .spaces
            .get(space)
            .and_then(|entry| entry.list_counts.get(path))
            .copied()
            .unwrap_or(0)
    }
}

#[async_trait]
impl FileStore for MemoryFileStore {
    async fn read(
        &self,
        space: &SpaceId,
        path: &str,
        max_bytes: usize,
    ) -> Result<Option<StoredFile>, StoreError> {
        if !valid_store_path(path) {
            return Err(StoreError::InvalidPath);
        }
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        *entry.read_counts.entry(path.to_string()).or_default() += 1;
        let revision = StoreRevision(entry.revision);
        let (bytes, read_only) = match entry.fallback.get(path) {
            Some(bytes) => (bytes, true),
            None => match entry.files.get(path) {
                Some(bytes) => (bytes, false),
                None => return Ok(None),
            },
        };
        if bytes.len() > max_bytes {
            return Err(StoreError::TooLarge {
                size: u64::try_from(bytes.len()).unwrap_or(u64::MAX),
                read_only,
            });
        }
        Ok(Some(StoredFile {
            bytes: bytes.clone(),
            revision,
            hash: content_hash(bytes),
            read_only,
        }))
    }

    async fn write(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        if !valid_store_path(path) {
            return Err(StoreError::InvalidPath);
        }
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        if let Some(error) = entry.fail_next_write.take().or(entry.write_error.clone()) {
            return Err(error);
        }
        if entry.read_only && !self.fallback {
            return Err(StoreError::ReadOnly(format!("{} is read-only", space.0)));
        }
        let hash = content_hash(&bytes);
        let read_only = entry.read_only || entry.fallback.contains_key(path);
        entry.revision += 1;
        let revision = StoreRevision(entry.revision);
        *entry.write_counts.entry(path.to_string()).or_default() += 1;
        if read_only {
            entry.fallback.insert(path.to_string(), bytes);
        } else {
            entry.files.insert(path.to_string(), bytes);
            state.notify(space, path);
        }
        Ok(WriteOutcome {
            revision,
            hash,
            read_only,
        })
    }

    async fn write_project(
        &self,
        space: &SpaceId,
        path: &str,
        bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        if !valid_store_path(path) {
            return Err(StoreError::InvalidPath);
        }
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        if entry.read_only {
            return Err(StoreError::ReadOnly(format!("{} is read-only", space.0)));
        }
        if let Some(error) = entry.fail_next_write.take().or(entry.write_error.clone()) {
            return Err(error);
        }
        let hash = content_hash(&bytes);
        entry.revision += 1;
        let revision = StoreRevision(entry.revision);
        *entry.write_counts.entry(path.to_string()).or_default() += 1;
        entry.files.insert(path.to_string(), bytes);
        state.notify(space, path);
        Ok(WriteOutcome {
            revision,
            hash,
            read_only: false,
        })
    }

    async fn remove_file(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        if !valid_store_path(path) {
            return Err(StoreError::InvalidPath);
        }
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        if entry.read_only {
            return Err(StoreError::ReadOnly(format!("{} is read-only", space.0)));
        }
        entry.files.remove(path);
        entry.revision += 1;
        *entry.remove_counts.entry(path.to_string()).or_default() += 1;
        state.notify(space, path);
        Ok(())
    }

    async fn remove_dir(&self, space: &SpaceId, path: &str) -> Result<(), StoreError> {
        let _ = (space, path);
        Ok(())
    }

    async fn list_dir(
        &self,
        space: &SpaceId,
        path: &str,
        max_entries: usize,
    ) -> Result<Option<DirListing>, StoreError> {
        if !valid_store_path(path) {
            return Err(StoreError::InvalidPath);
        }
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        *entry.list_counts.entry(path.to_string()).or_default() += 1;
        let prefix = format!("{path}/");
        let mut found: BTreeMap<&str, EntryKind> = BTreeMap::new();
        for key in entry.files.keys() {
            let Some(rest) = key.strip_prefix(&prefix) else {
                continue;
            };
            match rest.split_once('/') {
                Some((name, _)) => {
                    found.insert(name, EntryKind::Directory);
                }
                None => {
                    found.entry(rest).or_insert(EntryKind::File);
                }
            }
        }
        if found.is_empty() {
            return Ok(None);
        }
        let truncated = found.len() > max_entries;
        let entries = found
            .into_iter()
            .take(max_entries)
            .map(|(name, kind)| ListedEntry {
                name: name.to_string(),
                kind,
            })
            .collect();
        Ok(Some(DirListing { entries, truncated }))
    }

    async fn revision(&self, space: &SpaceId) -> Result<StoreRevision, StoreError> {
        let state = self.state();
        Ok(StoreRevision(
            state.spaces.get(space).map_or(0, |entry| entry.revision),
        ))
    }

    async fn watch(&self, space: &SpaceId) -> Result<(), StoreError> {
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        entry.watch_count += 1;
        if let Some(error) = &entry.watch_error {
            return Err(error.clone());
        }
        entry.watched = true;
        for path in entry.unreported.take().unwrap_or_default() {
            state.notify(space, &path);
        }
        Ok(())
    }

    async fn unwatch(&self, space: &SpaceId) {
        let mut state = self.state();
        let entry = state.spaces.entry(space.clone()).or_default();
        entry.unwatch_count += 1;
        if std::mem::take(&mut entry.watched) {
            entry.unreported = Some(BTreeSet::new());
        }
    }

    fn changes(&self) -> BoxStream<'static, FileChange> {
        let receiver = self
            .changes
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

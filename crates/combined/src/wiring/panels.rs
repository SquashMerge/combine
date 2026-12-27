//! What the panels run on: the diagram check, the wall clock, the scratch area, the timing and the
//! loader engine.

use std::sync::{atomic::AtomicBool, Arc};
use std::time::Instant;

use super::clock::SystemWallClock;
use super::StartError;
use crate::core::{check_kind_view, shipped_kinds, PanelTiming, KIND_VIEW_BUDGET};
use crate::ports::{DiagramCheck, LoaderEngine, LocalChanges, ScratchStore, ViewCheck, WallClock};

/// Check the compiled kinds before the production daemon makes any available to panels.
pub(super) fn check_shipped(
    checker: &dyn ViewCheck,
    stop: &Arc<AtomicBool>,
    now: impl Fn() -> Instant + Send + Sync + 'static,
) -> Result<(), StartError> {
    let kinds = shipped_kinds()
        .map_err(|_| StartError::Runtime("a shipped kind failed its structural checks".into()))?;
    let deadline = now() + KIND_VIEW_BUDGET;
    let expired: Arc<dyn Fn() -> bool + Send + Sync> = Arc::new(move || now() >= deadline);
    for kind in kinds {
        check_kind_view(kind, checker, Arc::clone(&expired), stop)
            .map_err(|refusal| StartError::Runtime(refusal.reason()))?;
    }
    Ok(())
}

/// The panel parts of [`crate::rpc::ServerParts`].
pub struct PanelParts {
    pub diagram_check: Arc<dyn DiagramCheck>,
    pub wall_clock: Arc<dyn WallClock>,
    pub scratch: Arc<dyn ScratchStore>,
    pub timing: PanelTiming,
    pub loader: Arc<dyn LoaderEngine>,
}

/// The panel parts of a server nobody configured: fakes for the in-process test servers, and
/// the real check with no scratch area otherwise. `run_serve` passes its own.
#[cfg(feature = "test-support")]
pub fn default_parts() -> PanelParts {
    use crate::adapters::loader::LoaderLimits;
    use crate::testing::{FakeDiagramCheck, MemoryScratchStore};

    let wall: Arc<dyn WallClock> = Arc::new(SystemWallClock);
    PanelParts {
        diagram_check: Arc::new(FakeDiagramCheck::new()),
        wall_clock: Arc::clone(&wall),
        scratch: Arc::new(MemoryScratchStore::new()),
        timing: PanelTiming::default(),
        loader: super::loader::build(LoaderLimits::default(), wall),
    }
}

/// The panel parts of a server nobody configured: the real check with no scratch area. Call
/// inside the tokio runtime.
#[cfg(not(feature = "test-support"))]
pub fn default_parts() -> PanelParts {
    use crate::adapters::loader::{DiagramLimits, LoaderLimits};

    let wall: Arc<dyn WallClock> = Arc::new(SystemWallClock);
    PanelParts {
        diagram_check: super::diagram::build(DiagramLimits::default()),
        wall_clock: Arc::clone(&wall),
        scratch: Arc::new(NoScratch),
        timing: PanelTiming::default(),
        loader: super::loader::build(LoaderLimits::default(), wall),
    }
}

#[cfg(not(feature = "test-support"))]
use crate::model::{
    BaseName, Changes, ChangesCount, ChangesError, ChangesTarget, Fingerprint, FollowedPath,
    Worktrees,
};
#[cfg(not(feature = "test-support"))]
use crate::ports::{
    Cancel, CommitFile, FileBase, ScratchDir, ScratchListing, StoreError, StoredFile, WriteOutcome,
};

/// A scratch store that holds nothing and refuses every write.
#[cfg(not(feature = "test-support"))]
struct NoScratch;

#[cfg(not(feature = "test-support"))]
#[async_trait::async_trait]
impl ScratchStore for NoScratch {
    async fn list(&self, _max_dirs: usize) -> Result<ScratchListing, StoreError> {
        Ok(ScratchListing {
            dirs: Vec::new(),
            truncated: false,
        })
    }

    async fn read(
        &self,
        _dir: &ScratchDir,
        _file: &str,
        _max_bytes: usize,
    ) -> Result<Option<StoredFile>, StoreError> {
        Ok(None)
    }

    async fn write(
        &self,
        _dir: &ScratchDir,
        _file: &str,
        _bytes: Vec<u8>,
    ) -> Result<WriteOutcome, StoreError> {
        Err(unavailable())
    }

    async fn remove(&self, _dir: &ScratchDir) -> Result<(), StoreError> {
        Err(unavailable())
    }
}

#[cfg(not(feature = "test-support"))]
fn unavailable() -> StoreError {
    StoreError::Unavailable("this daemon has no scratch area".into())
}

/// The git of a server nobody gave one: a fake for the in-process test servers, and none
/// otherwise. `run_serve` passes the real one.
#[cfg(feature = "test-support")]
pub(super) fn default_local_changes() -> Arc<dyn LocalChanges> {
    Arc::new(crate::testing::FakeLocalChanges::default())
}

#[cfg(not(feature = "test-support"))]
pub(super) fn default_local_changes() -> Arc<dyn LocalChanges> {
    Arc::new(NoLocalChanges)
}

#[cfg(not(feature = "test-support"))]
struct NoLocalChanges;

#[cfg(not(feature = "test-support"))]
impl LocalChanges for NoLocalChanges {
    fn check(
        &self,
        _folder: &str,
        _target: &ChangesTarget,
        _cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn read(
        &self,
        _folder: &str,
        _target: &ChangesTarget,
        _cancel: &Cancel,
    ) -> Result<Changes, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn count(
        &self,
        _folder: &str,
        _target: &ChangesTarget,
        _files: bool,
        _cancel: &Cancel,
    ) -> Result<ChangesCount, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn worktrees(&self, _folder: &str, _cancel: &Cancel) -> Result<Worktrees, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn worktree(
        &self,
        _folder: &str,
        _path: &str,
        _cancel: &Cancel,
    ) -> Result<Option<String>, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn file_base(
        &self,
        _folder: &str,
        _path: &FollowedPath,
        _base: Option<&BaseName>,
        _known: Option<&str>,
        _max_bytes: usize,
        _cancel: &Cancel,
    ) -> Result<FileBase, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn commit_file(
        &self,
        _folder: &str,
        _commit: &str,
        _path: &str,
        _max_bytes: usize,
        _cancel: &Cancel,
    ) -> Result<CommitFile, ChangesError> {
        Err(ChangesError::NoGit)
    }

    fn shutdown(&self) {}
}

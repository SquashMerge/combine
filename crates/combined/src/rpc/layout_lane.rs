//! The layout lane: the layouts' reads and writes, the template reads and the space file reads of
//! the run scheduler run on a blocking thread, one at a time, beside the panel lane, so a slow
//! layout, template or space file never holds the server loop. The loop applies each outcome
//! before the next item starts. The starts and stops of the spaces' watches run on their own
//! blocking thread, one at a time and in the order asked, so a slow one holds neither the loop
//! nor the lane, and the last one asked for a space decides.
//!
//! A space setting's save runs here too: one read of `settings.json` decides it, the write goes
//! through `write_project` (never the fallback copy), and the value's approval is recorded on the
//! same blocking thread, so the outcome the loop applies already holds all three.

use std::sync::Arc;

use combine_protocol::RequestId;
use futures::future::BoxFuture;
use serde_json::Value;
use tokio::task::JoinError;

use crate::core::{
    edit_setting, ConnectionId, LayoutRead, LayoutWritten, PanelRead, SaveRefusal, SpawnTicket,
    LAYOUT_FILE, LAYOUT_MAX_BYTES, PANELS_DIR, PANEL_FILE, PANEL_LIST_MAX, PANEL_MAX_BYTES,
};
use crate::model::{ContentHash, SpaceFile, SpaceId, SpaceSettings, ValueApproval};
use crate::ports::{
    DirListing, FileMark, FileStore, HostTrust, StoreError, StoredFile, TrustWriteError,
};

/// A `save_setting` the layout lane has been asked to run.
pub(super) struct SaveJob {
    pub conn: ConnectionId,
    pub request: RequestId,
    pub space: SpaceId,
    pub key: String,
    pub value: Value,
    pub expected: Option<Value>,
    /// The wall time the value's approval is stamped with.
    pub at_ms: u64,
}

/// A save that wrote (or found) the value in the file.
pub(super) struct SavedSetting {
    /// The settings as the file now holds them.
    pub settings: SpaceSettings,
    /// The hash of the file's bytes.
    pub hash: ContentHash,
    /// Whether `trust.json` took the value's approval.
    pub approved: Result<(), TrustWriteError>,
}

/// Layout and template work the server has asked for and not started. A write carries no bytes:
/// they are taken from the layouts when it starts.
pub(super) enum LayoutQueued {
    Read(SpaceId),
    Write(SpaceId),
    ListPanels {
        ticket: SpawnTicket,
        space: SpaceId,
    },
    ReadPanels {
        ticket: SpawnTicket,
        space: SpaceId,
        panels: Vec<String>,
    },
    /// A read of the space's `settings.json` or `plugins.lock.json` for the run scheduler.
    SpaceFile {
        space: SpaceId,
        file: SpaceFile,
    },
    /// A client's `save_setting`.
    SaveSetting(SaveJob),
}

/// One item of work for the lane's thread.
pub(super) enum LayoutWork {
    Read {
        space: SpaceId,
    },
    /// Compares the file with `expected`, then writes `bytes` if it still matches.
    Write {
        space: SpaceId,
        bytes: Vec<u8>,
        expected: FileMark,
    },
    ListPanels {
        ticket: SpawnTicket,
        space: SpaceId,
    },
    ReadPanels {
        ticket: SpawnTicket,
        space: SpaceId,
        panels: Vec<String>,
    },
    SpaceFile {
        space: SpaceId,
        file: SpaceFile,
    },
    SaveSetting(SaveJob),
}

/// What one item found, for the layouts' or the spawns' `apply_*` call.
pub(super) enum LayoutOutcome {
    Read {
        space: SpaceId,
        read: LayoutRead,
    },
    /// The comparing read of a write found something else, or failed.
    Conflict {
        space: SpaceId,
        read: LayoutRead,
    },
    Written {
        space: SpaceId,
        written: LayoutWritten,
    },
    Listing {
        ticket: SpawnTicket,
        listing: Result<Option<DirListing>, StoreError>,
    },
    Panels {
        ticket: SpawnTicket,
        reads: Vec<(String, PanelRead)>,
    },
    SpaceFile {
        space: SpaceId,
        file: SpaceFile,
        read: Result<Option<StoredFile>, StoreError>,
    },
    SettingSaved {
        job: SaveJob,
        outcome: Result<SavedSetting, SaveRefusal>,
    },
}

/// One item of work for the watch-setup thread.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum SetupWork {
    Watch(SpaceId),
    Unwatch(SpaceId),
}

impl SetupWork {
    pub(super) fn space(&self) -> &SpaceId {
        match self {
            SetupWork::Watch(space) | SetupWork::Unwatch(space) => space,
        }
    }
}

/// What a watch setup found, for the server's `watched` call.
pub(super) struct WatchSetup {
    pub space: SpaceId,
    pub result: Result<(), StoreError>,
}

/// The store the lane's work uses.
pub(super) struct LayoutIo {
    store: Arc<dyn FileStore>,
    trust: Arc<dyn HostTrust>,
}

impl LayoutIo {
    pub(super) fn new(store: Arc<dyn FileStore>, trust: Arc<dyn HostTrust>) -> LayoutIo {
        LayoutIo { store, trust }
    }

    /// Starts `work` on a blocking thread, which drives the store's futures to the end.
    ///
    /// It must be called inside the server's runtime.
    pub(super) fn start(
        &self,
        work: LayoutWork,
    ) -> BoxFuture<'static, Result<LayoutOutcome, JoinError>> {
        let store = Arc::clone(&self.store);
        let trust = Arc::clone(&self.trust);
        let work = async move { run(&*store, &*trust, work).await };
        let handle = tokio::runtime::Handle::current();
        Box::pin(tokio::task::spawn_blocking(move || handle.block_on(work)))
    }

    /// Starts or stops the watch of a space on a blocking thread of its own, beside the lane's.
    /// A stop finds nothing to report.
    ///
    /// It must be called inside the server's runtime.
    pub(super) fn setup(
        &self,
        work: SetupWork,
    ) -> BoxFuture<'static, Result<Option<WatchSetup>, JoinError>> {
        let store = Arc::clone(&self.store);
        let work = async move {
            match work {
                SetupWork::Watch(space) => {
                    let result = store.watch(&space).await;
                    Some(WatchSetup { space, result })
                }
                SetupWork::Unwatch(space) => {
                    store.unwatch(&space).await;
                    None
                }
            }
        };
        let handle = tokio::runtime::Handle::current();
        Box::pin(tokio::task::spawn_blocking(move || handle.block_on(work)))
    }
}

async fn run(store: &dyn FileStore, trust: &dyn HostTrust, work: LayoutWork) -> LayoutOutcome {
    match work {
        LayoutWork::Read { space } => {
            let read = layout_read(store.read(&space, LAYOUT_FILE, LAYOUT_MAX_BYTES).await);
            LayoutOutcome::Read { space, read }
        }
        LayoutWork::Write {
            space,
            bytes,
            expected,
        } => {
            // The file must still be what the daemon last saw. The window between this read
            // and the write's rename can't be closed: an outside write landing in it is
            // overwritten.
            let current = store.read(&space, LAYOUT_FILE, LAYOUT_MAX_BYTES).await;
            if !expected.matches(&current) {
                return LayoutOutcome::Conflict {
                    space,
                    read: layout_read(current),
                };
            }
            let written = match store.write(&space, LAYOUT_FILE, bytes).await {
                Ok(outcome) => LayoutWritten::from(outcome),
                Err(error) => LayoutWritten::from(error),
            };
            LayoutOutcome::Written { space, written }
        }
        LayoutWork::ListPanels { ticket, space } => LayoutOutcome::Listing {
            ticket,
            listing: store.list_dir(&space, PANELS_DIR, PANEL_LIST_MAX).await,
        },
        LayoutWork::ReadPanels {
            ticket,
            space,
            panels,
        } => {
            let limit = usize::try_from(PANEL_MAX_BYTES).unwrap_or(usize::MAX);
            let mut reads = Vec::with_capacity(panels.len());
            for panel in panels {
                let path = format!("{PANELS_DIR}/{panel}/{PANEL_FILE}");
                let read = store.read(&space, &path, limit).await;
                reads.push((panel, PanelRead::from(read)));
            }
            LayoutOutcome::Panels { ticket, reads }
        }
        LayoutWork::SpaceFile { space, file } => {
            let read = store.read(&space, file.path(), file.max_bytes() + 1).await;
            LayoutOutcome::SpaceFile { space, file, read }
        }
        LayoutWork::SaveSetting(job) => {
            let outcome = save_setting(store, trust, &job).await;
            LayoutOutcome::SettingSaved { job, outcome }
        }
    }
}

/// Saves `job`'s value. The one read of `settings.json` here is the comparing read: the edit is
/// decided on it, and a read of the fallback copy is refused, so nothing is decided on one. The
/// window between that read and the write's rename can't be closed: an outside write landing in
/// it is overwritten. The write never goes to the fallback copy.
async fn save_setting(
    store: &dyn FileStore,
    trust: &dyn HostTrust,
    job: &SaveJob,
) -> Result<SavedSetting, SaveRefusal> {
    let file = SpaceFile::Settings;
    let read = store
        .read(&job.space, file.path(), file.max_bytes() + 1)
        .await;
    let edit = edit_setting(&read, &job.key, &job.value, job.expected.as_ref())?;
    let hash = match edit.bytes {
        Some(bytes) => match store.write_project(&job.space, file.path(), bytes).await {
            Ok(written) => written.hash,
            Err(StoreError::ReadOnly(detail)) => return Err(SaveRefusal::ReadOnly(detail)),
            Err(error) => return Err(SaveRefusal::Failed(error.to_string())),
        },
        None => match read {
            Ok(Some(found)) => found.hash,
            _ => return Err(SaveRefusal::Failed("settings.json is gone".to_owned())),
        },
    };
    let value = edit
        .settings
        .values
        .get(&job.key)
        .cloned()
        .unwrap_or_else(|| job.value.clone());
    let approved = trust.record_value(ValueApproval {
        space: job.space.0.clone(),
        key: job.key.clone(),
        value,
        at_ms: job.at_ms,
    });
    Ok(SavedSetting {
        settings: edit.settings,
        hash,
        approved,
    })
}

fn layout_read(read: Result<Option<StoredFile>, StoreError>) -> LayoutRead {
    match read {
        Ok(file) => LayoutRead::from(file),
        Err(error) => LayoutRead::from(error),
    }
}

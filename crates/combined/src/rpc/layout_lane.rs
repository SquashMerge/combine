//! The layout lane: the layouts' reads and writes, the template reads and the space file reads of
//! the run scheduler run on a blocking thread, one at a time, beside the panel lane, so a slow
//! layout, template or space file never holds the server loop. The loop applies each outcome
//! before the next item starts. A space's watch setups run on their own blocking thread, one at a
//! time, so a slow setup holds neither the loop nor the lane.

use std::sync::Arc;

use futures::future::BoxFuture;
use tokio::task::JoinError;

use crate::core::{
    LayoutRead, LayoutWritten, PanelRead, SpawnTicket, LAYOUT_FILE, LAYOUT_MAX_BYTES, PANELS_DIR,
    PANEL_FILE, PANEL_LIST_MAX, PANEL_MAX_BYTES,
};
use crate::model::{SpaceFile, SpaceId};
use crate::ports::{DirListing, FileMark, FileStore, StoreError, StoredFile};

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
}

/// What a watch setup found, for the server's `watched` call.
pub(super) struct WatchSetup {
    pub space: SpaceId,
    pub result: Result<(), StoreError>,
}

/// The store the lane's work uses.
pub(super) struct LayoutIo {
    store: Arc<dyn FileStore>,
}

impl LayoutIo {
    pub(super) fn new(store: Arc<dyn FileStore>) -> LayoutIo {
        LayoutIo { store }
    }

    /// Starts `work` on a blocking thread, which drives the store's futures to the end.
    ///
    /// It must be called inside the server's runtime.
    pub(super) fn start(
        &self,
        work: LayoutWork,
    ) -> BoxFuture<'static, Result<LayoutOutcome, JoinError>> {
        let store = Arc::clone(&self.store);
        let work = async move { run(&*store, work).await };
        let handle = tokio::runtime::Handle::current();
        Box::pin(tokio::task::spawn_blocking(move || handle.block_on(work)))
    }

    /// Sets up the watch of `space` on a blocking thread of its own, beside the lane's.
    ///
    /// It must be called inside the server's runtime.
    pub(super) fn watch(
        &self,
        space: SpaceId,
    ) -> BoxFuture<'static, Result<WatchSetup, JoinError>> {
        let store = Arc::clone(&self.store);
        let work = async move {
            let result = store.watch(&space).await;
            WatchSetup { space, result }
        };
        let handle = tokio::runtime::Handle::current();
        Box::pin(tokio::task::spawn_blocking(move || handle.block_on(work)))
    }
}

async fn run(store: &dyn FileStore, work: LayoutWork) -> LayoutOutcome {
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
    }
}

fn layout_read(read: Result<Option<StoredFile>, StoreError>) -> LayoutRead {
    match read {
        Ok(file) => LayoutRead::from(file),
        Err(error) => LayoutRead::from(error),
    }
}

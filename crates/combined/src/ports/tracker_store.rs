//! Where the Tracker's items are kept: the daemon's own data, never a project's.

use crate::model::TrackerItem;

/// One file for the items of every space.
pub trait TrackerStore: Send + Sync {
    /// The items kept, none when there is no file or it can't be used. Read once, before the
    /// daemon serves and before the first `put`.
    fn load(&self) -> Vec<TrackerItem>;
    /// Stores all items in place of those before. Returns at once; only the newest state is sure
    /// to be written. A write that fails is tried again until it works or a newer one replaces it.
    fn put(&self, items: &[TrackerItem]);
}

/// Keeps nothing.
pub struct NoTrackerStore;

impl TrackerStore for NoTrackerStore {
    fn load(&self) -> Vec<TrackerItem> {
        Vec::new()
    }

    fn put(&self, _items: &[TrackerItem]) {}
}

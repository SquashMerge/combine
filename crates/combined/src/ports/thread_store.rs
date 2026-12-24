//! Where the threads of panels are kept: the daemon's own data, never a project's.

use crate::model::{SpaceId, Thread};

/// One file for each panel's thread.
pub trait ThreadStore: Send + Sync {
    /// Every thread that can be read. Read once, before the daemon serves.
    fn load(&self) -> Vec<Thread>;
    /// Stores the thread. Returns at once; writes happen in the order of the calls.
    fn put(&self, thread: &Thread);
    /// Removes the thread of a panel, after the writes asked for before. Returns at once.
    fn remove(&self, space: &SpaceId, panel: &str);
}

/// Keeps nothing.
pub struct NoThreadStore;

impl ThreadStore for NoThreadStore {
    fn load(&self) -> Vec<Thread> {
        Vec::new()
    }

    fn put(&self, _thread: &Thread) {}

    fn remove(&self, _space: &SpaceId, _panel: &str) {}
}

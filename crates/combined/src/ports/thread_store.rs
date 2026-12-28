//! Where the threads of panels are kept: the daemon's own data, never a project's.

use futures::future::{self, BoxFuture, FutureExt};

use crate::model::{SpaceId, Thread};

/// One file for each panel's thread.
pub trait ThreadStore: Send + Sync {
    /// Every thread that can be read. Read once, before the daemon serves.
    fn load(&self) -> Vec<Thread>;
    /// Stores the thread. Returns at once; writes happen in the order of the calls. A write
    /// that fails is tried again until it works or a later one for the panel replaces it.
    fn put(&self, thread: &Thread);
    /// Removes the thread of a panel, after the writes asked for before. Returns at once.
    fn remove(&self, space: &SpaceId, panel: &str);
    /// Whether the writes asked for this panel before have reached the disk, once they have
    /// been tried.
    fn stored(&self, space: &SpaceId, panel: &str) -> BoxFuture<'static, bool>;
    /// Resolves once no write of this panel is waiting to be tried again, or to
    /// `false` when the store writes no more.
    fn recovered(&self, space: &SpaceId, panel: &str) -> BoxFuture<'static, bool>;
}

/// Keeps nothing.
pub struct NoThreadStore;

impl ThreadStore for NoThreadStore {
    fn load(&self) -> Vec<Thread> {
        Vec::new()
    }

    fn put(&self, _thread: &Thread) {}

    fn remove(&self, _space: &SpaceId, _panel: &str) {}

    fn stored(&self, _space: &SpaceId, _panel: &str) -> BoxFuture<'static, bool> {
        future::ready(true).boxed()
    }

    fn recovered(&self, _space: &SpaceId, _panel: &str) -> BoxFuture<'static, bool> {
        future::ready(true).boxed()
    }
}

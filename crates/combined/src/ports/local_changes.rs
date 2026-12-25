//! What differs between a space's folder and a base commit of its git repository. Nothing a
//! repository sets up runs, and nothing in it is written.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use crate::model::{BaseName, Changes, ChangesError, Fingerprint};

/// Stops a check or a read from another thread. Its clones are one handle.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

pub trait LocalChanges: Send + Sync {
    /// A cheap look at `folder`, to tell whether a read would differ. `base` is `None` for the
    /// automatic one. Blocking, within the adapter's own time limits.
    fn check(
        &self,
        folder: &str,
        base: Option<&BaseName>,
        cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError>;

    /// The whole diff of `folder` against `base`. Blocking, as [`LocalChanges::check`].
    fn read(
        &self,
        folder: &str,
        base: Option<&BaseName>,
        cancel: &Cancel,
    ) -> Result<Changes, ChangesError>;

    /// Stops the checks and reads still running and waits for them to end. No other starts.
    fn shutdown(&self);
}

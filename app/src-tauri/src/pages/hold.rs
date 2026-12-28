//! An agent's hold on a page, from the first of its steps to the last. Whatever ends it, the user's
//! own click above all, ends it once and for good, and is asked before every single event.

use std::sync::{Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

/// Why an agent may do no more in a page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldEnd {
    /// The user clicked or typed in the page.
    UserTookOver,
    /// The user pressed Stop.
    Stopped,
    /// It was closed, loaded anew, or crashed.
    PageGone,
    /// It may not run any more.
    NotApproved,
    /// Its tab isn't in sight any more.
    NotShown,
    /// Nobody waits for the agent's run.
    GivenUp,
}

#[derive(Debug, Default)]
pub struct Hold {
    end: Mutex<Option<HoldEnd>>,
    changed: Condvar,
}

impl Hold {
    /// Ends it. What ended it first counts.
    pub fn end(&self, why: HoldEnd) {
        let mut end = self.end.lock().unwrap_or_else(PoisonError::into_inner);
        end.get_or_insert(why);
        self.changed.notify_all();
    }

    pub fn ended(&self) -> Option<HoldEnd> {
        *self.end.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Waits, but no longer than it lasts.
    pub fn wait(&self, time: Duration) -> Result<(), HoldEnd> {
        let until = Instant::now() + time;
        let mut end = self.end.lock().unwrap_or_else(PoisonError::into_inner);
        loop {
            if let Some(why) = *end {
                return Err(why);
            }
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Ok(());
            }
            let waited = self.changed.wait_timeout(end, left);
            end = waited.unwrap_or_else(PoisonError::into_inner).0;
        }
    }
}

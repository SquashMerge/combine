//! When a connection's status-only `terminals` push is due.

use std::time::Duration;

use crate::model::Millis;

/// The shortest time between a connection's `terminals` messages when only agent status or
/// titles changed (a starting value).
pub const STATUS_PUSH_INTERVAL: Duration = Duration::from_millis(250);

/// What to do about a status-only change.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusPush {
    /// Send it now.
    Now,
    /// Send it at this time, with whatever the status is then.
    At(Millis),
}

/// When to push a status-only change to a connection whose last `terminals` message went out at
/// `last_terminals`: now when it has had none or `interval` has passed, else when `interval`
/// has. Reads no clock.
pub fn status_push(last_terminals: Option<Millis>, interval: Duration, now: Millis) -> StatusPush {
    let Some(last) = last_terminals else {
        return StatusPush::Now;
    };
    let due = last.saturating_add(Millis(
        u64::try_from(interval.as_millis()).unwrap_or(u64::MAX),
    ));
    if now >= due {
        StatusPush::Now
    } else {
        StatusPush::At(due)
    }
}

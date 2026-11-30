//! The daemon's monotonic clock.

use crate::model::Millis;

/// The daemon's monotonic clock, for work off the server loop (the CLI source broker).
pub trait Monotonic: Send + Sync {
    /// Whole milliseconds since the clock's origin.
    fn now(&self) -> Millis;
}

//! The time of day.

/// The time of day, for what must survive a restart or be shown as a time. The server passes it
/// to core as a `u64`; the CLI source broker is core's one reader, to stamp each fetch (SPEC.md,
/// Loader output).
pub trait WallClock: Send + Sync {
    /// Milliseconds since the Unix epoch.
    fn now_unix_ms(&self) -> u64;
}

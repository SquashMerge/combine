//! The MCP timeline: one process-wide monotonic origin that the broker and every MCP runner
//! share. Core and ports carry and compare [`McpTime`] points on it and never turn them into
//! clock readings; only this module does, so an execution deadline core admitted is the very
//! instant the runner and the cancellation signals compare against, with no rebasing.

use std::sync::OnceLock;
use std::time::Instant;

use crate::ports::McpTime;

static ORIGIN: OnceLock<Instant> = OnceLock::new();

fn origin() -> Instant {
    *ORIGIN.get_or_init(Instant::now)
}

/// Now, on the MCP timeline.
pub fn mcp_now() -> McpTime {
    let origin = origin();
    McpTime(Instant::now().saturating_duration_since(origin))
}

/// `at`, on the MCP timeline. An instant before the origin is the origin.
pub fn mcp_time(at: Instant) -> McpTime {
    McpTime(at.saturating_duration_since(origin()))
}

/// The instant `time` names.
pub fn mcp_instant(time: McpTime) -> Instant {
    origin() + time.0
}

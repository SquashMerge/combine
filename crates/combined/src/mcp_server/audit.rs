//! Where the audit line of a mutating tool call goes.

use std::sync::Arc;

/// Takes one audit line per create, update, show, remove, emit_event, run_loader, list_sources,
/// subscribe_events, unsubscribe_events, refresh_panel, respond, tracker_add, tracker_update or tracker_remove call, and the server loop's event
/// delivery lines. The line never holds the source, the title, an event payload, params, a
/// record, an error or any other argument, except that an emit_event line holds its topic, a
/// run_loader line its record type, a list_sources line its count, a subscribe_events line its
/// accepted patterns, a refresh_panel line its panel and the run's generation and a respond line
/// its panel, request numbers and phase, never its text, and a tracker line its item's number and
/// status, never its words. list_event_topics, list_kinds, get_kind and tracker_list write none. The server loop writes the `events/stream` lines, one when a
/// stream opens and one when it ends, with the space, the terminal and the event type and no
/// payload or cursor; `events/list` and `events/poll` write none.
pub trait McpAudit: Send + Sync {
    fn record(&self, line: &str);
}

/// Prints each line to the daemon's stderr.
pub struct StderrAudit;

impl McpAudit for StderrAudit {
    fn record(&self, line: &str) {
        eprintln!("combined: {line}");
    }
}

/// The audit of one call whose terminal claim was ignored: its line says so.
pub(super) struct IgnoredClaimAudit(pub Arc<dyn McpAudit>);

impl McpAudit for IgnoredClaimAudit {
    fn record(&self, line: &str) {
        self.0.record(&format!("{line} claim=ignored"));
    }
}

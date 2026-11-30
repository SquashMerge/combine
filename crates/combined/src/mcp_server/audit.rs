//! Where the audit line of a mutating tool call goes.

/// Takes one audit line per create, update, show, remove, emit_event, run_loader or list_sources
/// call. The line never holds the source, the title, an event payload, params, a record, an error
/// or any other argument, except that an emit_event line holds its topic, a run_loader line its
/// record type and a list_sources line its count. list_event_topics writes none.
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

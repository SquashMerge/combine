//! Where the audit line of a mutating tool call goes.

/// Takes one audit line per create, update, show, remove or emit_event call. The line never holds
/// the source, the title, an event payload or any other argument, except that an emit_event line
/// holds its topic. list_event_topics writes none.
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

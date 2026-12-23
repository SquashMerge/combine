//! A conversation of an agent's harness, and what Combine knows to reach its inbox.

use std::fmt;

/// One session of an agent's harness, as the harness itself names it.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum AgentSession {
    /// Claude Code: the message socket its MCP server's environment names.
    ClaudeCode { socket: String },
    /// OpenCode: the session ID stamped on the call.
    OpenCode { session: String },
}

impl AgentSession {
    /// `app` in the status reports of the session's program.
    pub fn app(&self) -> &'static str {
        match self {
            AgentSession::ClaudeCode { .. } => "claude-code",
            AgentSession::OpenCode { .. } => "opencode",
        }
    }
}

/// The program only: the socket and the session ID stay out of logs and panics.
impl fmt::Debug for AgentSession {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let program = match self {
            AgentSession::ClaudeCode { .. } => "ClaudeCode",
            AgentSession::OpenCode { .. } => "OpenCode",
        };
        write!(f, "AgentSession({program})")
    }
}

/// The program in the foreground of a terminal.
#[derive(Clone, PartialEq, Eq)]
pub struct Foreground {
    pub pid: u32,
    pub argv: Vec<String>,
}

/// The pid only: an argument can hold a secret.
impl fmt::Debug for Foreground {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Foreground")
            .field("pid", &self.pid)
            .finish_non_exhaustive()
    }
}

/// Everything one check or delivery needs.
pub struct InboxTarget {
    pub session: AgentSession,
    /// The terminal's foreground program, for Claude Code.
    pub foreground: Option<Foreground>,
}

//! The agent inbox port: a harness's own message queue for one of its sessions.

use std::fmt;

use async_trait::async_trait;

use crate::model::InboxTarget;

#[async_trait]
pub trait AgentInbox: Send + Sync {
    /// Whether the session can take a message now, and its title. Writes nothing.
    async fn check(&self, to: &InboxTarget) -> Result<SessionFacts, NoInbox>;
    /// Hands `text` over at most once. Never retries.
    async fn deliver(&self, to: &InboxTarget, text: &str) -> InboxOutcome;
}

/// What a check learned of a session.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct SessionFacts {
    pub title: Option<String>,
}

/// The title is the agent's own text and stays out of logs.
impl fmt::Debug for SessionFacts {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionFacts").finish_non_exhaustive()
    }
}

/// Why an inbox takes nothing. The words are fixed, so nothing read from a file or a reply can
/// reach a log or an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoInbox {
    /// The harness no longer knows the session.
    Gone,
    /// The session belongs to a subagent.
    Subagent,
    /// Proof that the caller isn't its terminal's session.
    OtherSession,
    /// The linked terminal runs `opencode --standalone`.
    StandaloneWindow,
    /// The session would hold an unverified message.
    HoldsMessages,
    /// A check couldn't be made or failed; the word is a log code.
    Unproven(&'static str),
    /// No file, a refused connect or login, or a program that can't start.
    Unavailable(&'static str),
}

impl NoInbox {
    /// The word the log names it by.
    pub fn reason(&self) -> &'static str {
        match self {
            NoInbox::Gone => "gone",
            NoInbox::Subagent => "subagent",
            NoInbox::OtherSession => "other_session",
            NoInbox::StandaloneWindow => "standalone_window",
            NoInbox::HoldsMessages => "holds_messages",
            NoInbox::Unproven(word) | NoInbox::Unavailable(word) => word,
        }
    }
}

/// What became of one delivery.
#[derive(Clone, PartialEq, Eq)]
pub enum InboxOutcome {
    /// The harness answered that it queued the message.
    Queued { title: Option<String> },
    /// Every byte was written; nothing confirms it.
    Written,
    /// The inbox certainly received nothing.
    NotDelivered(NoInbox),
    /// The inbox may have received it.
    Unknown,
}

impl fmt::Debug for InboxOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            InboxOutcome::Queued { .. } => f.write_str("Queued"),
            InboxOutcome::Written => f.write_str("Written"),
            InboxOutcome::NotDelivered(why) => write!(f, "NotDelivered({why:?})"),
            InboxOutcome::Unknown => f.write_str("Unknown"),
        }
    }
}

/// The inbox of a daemon with no adapter: none is available.
pub struct NoAgentInbox;

#[async_trait]
impl AgentInbox for NoAgentInbox {
    async fn check(&self, _to: &InboxTarget) -> Result<SessionFacts, NoInbox> {
        Err(NoInbox::Unavailable("none"))
    }

    async fn deliver(&self, _to: &InboxTarget, _text: &str) -> InboxOutcome {
        InboxOutcome::NotDelivered(NoInbox::Unavailable("none"))
    }
}

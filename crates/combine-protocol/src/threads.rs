//! The request threads of panels (version 24): what the user asks about a panel, the agent's
//! answers and why a request waits. Request numbers come from the daemon.

use serde::{Deserialize, Serialize};

use crate::{RequestId, TermId};

/// A new request on a panel, or with `reply_to` the answer to that request's question. A
/// `terminal` binds the thread to it. Answered `panel_thread_done` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPanelRequest {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub text: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub terminal: Option<TermId>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub reply_to: Option<u64>,
}

/// Something the user does to a panel's thread. Answered `panel_thread_done` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelThreadAction {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub action: ThreadAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ThreadAction {
    /// Binds the thread to `terminal`, which releases every queued message, and queues again
    /// the last message of each of `requests` that was sent or may have been.
    Send {
        requests: Vec<u64>,
        terminal: TermId,
    },
    Close {
        id: u64,
    },
}

/// The request or action was accepted and queued to be saved; nothing says it was delivered.
/// `id` is the new request's, else `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelThreadDone {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub id: Option<u64>,
}

/// A panel's thread as it is now, pushed to every connection watching its space when it
/// changes, and after a watch's `panels`. `thread` is `null` when it was removed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelThreadPush {
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub thread: Option<PanelThread>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelThread {
    /// The bound agent; `null` also for one of another backend instance.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub agent: Option<ThreadAgent>,
    /// Why queued messages wait.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub hold: Option<ThreadHold>,
    pub requests: Vec<ThreadRequest>,
    /// The program now in the bound agent's terminal when it is another than the agent's `app`,
    /// empty when no program there names itself. `null` for the same program, and with no bound
    /// agent or a terminal that is gone.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub other_app: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAgent {
    pub terminal: TermId,
    pub app: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadHold {
    PanelUnavailable,
    NoAgent,
    Gone,
    OtherProgram,
    Old,
    Blocked,
    Busy,
    NotSaved,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadRequest {
    pub id: u64,
    pub origin: ThreadOrigin,
    pub reached: bool,
    pub phase: ThreadPhase,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub progress: Option<String>,
    pub messages: Vec<ThreadMessage>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadOrigin {
    User,
    Panel,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadPhase {
    Open,
    Working,
    Waiting,
    Done,
    Error,
    Closed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum ThreadMessage {
    User {
        text: String,
        at_ms: u64,
        queued_ms: u64,
        delivery: ThreadDelivery,
    },
    Agent {
        text: String,
        at_ms: u64,
        kind: ThreadReplyKind,
        /// The agent that answered, when the daemon could prove it and it is of this backend
        /// instance.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        by: Option<ThreadAgent>,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadDelivery {
    Queued,
    Sending,
    Sent,
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ThreadReplyKind {
    Reply,
    Question,
    Done,
    Error,
}

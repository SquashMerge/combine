//! A request thread (#378) as it crosses to the webview: a panel's in a `panels-changed` event, and
//! a tracker item's Start and answer in the hosts snapshot. Request IDs cross as `DecimalU64`; times are
//! milliseconds since the epoch and cross as numbers.
//!
//! What the user and the agent wrote crosses unchanged, line breaks included, because the
//! webview draws it as plain text. The agent's program name is trimmed.

use combine_protocol::{
    Anchor, PanelThread, TermId, ThreadAgent, ThreadDelivery, ThreadDraft, ThreadHold,
    ThreadMessage, ThreadOrigin, ThreadPhase, ThreadReplyKind, ThreadRequest,
};
use serde::{Deserialize, Serialize};

use super::model::DecimalU64;
use super::text::{display_text, is_blank};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcPanelThread {
    pub agent: Option<IpcThreadAgent>,
    pub hold: Option<ThreadHold>,
    pub other_app: Option<String>,
    pub requests: Vec<IpcThreadRequest>,
    pub drafts: Vec<IpcThreadDraft>,
}

/// An anchor crosses as the protocol has it, whatever it is on: every field is one word, and its line
/// numbers are far below 2^53.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadDraft {
    pub id: DecimalU64,
    pub text: String,
    pub anchor: Anchor,
    pub created_ms: u64,
    pub updated_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadAgent {
    pub terminal: TermId,
    pub app: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IpcThreadRequest {
    pub id: DecimalU64,
    pub origin: ThreadOrigin,
    pub reached: bool,
    pub phase: ThreadPhase,
    pub progress: Option<String>,
    pub messages: Vec<IpcThreadMessage>,
    pub created_ms: u64,
    pub updated_ms: u64,
    pub anchor: Option<Anchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "from",
    rename_all = "snake_case",
    rename_all_fields = "camelCase"
)]
pub enum IpcThreadMessage {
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
        by: Option<IpcThreadAgent>,
    },
}

/// A terminal that reports no program leaves the name empty: the webview has words of its own.
pub(super) fn program(app: &str) -> String {
    if is_blank(app) {
        String::new()
    } else {
        display_text(app)
    }
}

impl From<ThreadAgent> for IpcThreadAgent {
    fn from(agent: ThreadAgent) -> Self {
        IpcThreadAgent {
            terminal: agent.terminal,
            app: program(&agent.app),
        }
    }
}

impl From<ThreadMessage> for IpcThreadMessage {
    fn from(message: ThreadMessage) -> Self {
        match message {
            ThreadMessage::User {
                text,
                at_ms,
                queued_ms,
                delivery,
            } => IpcThreadMessage::User {
                text,
                at_ms,
                queued_ms,
                delivery,
            },
            ThreadMessage::Agent {
                text,
                at_ms,
                kind,
                by,
            } => IpcThreadMessage::Agent {
                text,
                at_ms,
                kind,
                by: by.map(Into::into),
            },
        }
    }
}

impl From<ThreadRequest> for IpcThreadRequest {
    fn from(request: ThreadRequest) -> Self {
        IpcThreadRequest {
            id: DecimalU64(request.id),
            origin: request.origin,
            reached: request.reached,
            phase: request.phase,
            progress: request.progress,
            messages: request.messages.into_iter().map(Into::into).collect(),
            created_ms: request.created_ms,
            updated_ms: request.updated_ms,
            anchor: request.anchor,
        }
    }
}

impl From<ThreadDraft> for IpcThreadDraft {
    fn from(draft: ThreadDraft) -> Self {
        IpcThreadDraft {
            id: DecimalU64(draft.id),
            text: draft.text,
            anchor: draft.anchor,
            created_ms: draft.created_ms,
            updated_ms: draft.updated_ms,
        }
    }
}

impl From<PanelThread> for IpcPanelThread {
    fn from(thread: PanelThread) -> Self {
        IpcPanelThread {
            agent: thread.agent.map(Into::into),
            hold: thread.hold,
            other_app: thread.other_app.as_deref().map(program),
            requests: thread.requests.into_iter().map(Into::into).collect(),
            drafts: thread.drafts.into_iter().map(Into::into).collect(),
        }
    }
}

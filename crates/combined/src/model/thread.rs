//! The requests a user makes about one panel, and the agent's answers.

use combine_protocol::TermId;
use serde::{Deserialize, Serialize};

use super::SpaceId;

/// All requests of one panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Thread {
    #[serde(with = "space_path")]
    pub space: SpaceId,
    pub panel: String,
    /// The bound agent: where the thread sends by default.
    pub agent: Option<ThreadAgent>,
    pub requests: Vec<PanelRequest>,
}

impl Thread {
    pub fn new(space: SpaceId, panel: String) -> Thread {
        Thread {
            space,
            panel,
            agent: None,
            requests: Vec::new(),
        }
    }
}

/// A program in a terminal of one backend instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadAgent {
    pub instance: String,
    pub terminal: TermId,
    pub app: String,
}

/// One thing the user asks.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRequest {
    pub id: u64,
    pub origin: RequestOrigin,
    /// The first message was, or may have been, typed once.
    pub reached: bool,
    pub phase: RequestPhase,
    pub progress: Option<String>,
    pub messages: Vec<ThreadMessage>,
    pub created_ms: u64,
    pub updated_ms: u64,
}

/// Who wrote a request. `Panel` is text a panel's content generated; nothing makes one yet.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestOrigin {
    User,
    Panel,
}

/// Where a request stands. `Closed` is closed by the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestPhase {
    Open,
    Working,
    Waiting,
    Done,
    Error,
    Closed,
}

impl RequestPhase {
    pub fn finished(self) -> bool {
        matches!(
            self,
            RequestPhase::Done | RequestPhase::Error | RequestPhase::Closed
        )
    }
}

/// One text of a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "from", rename_all = "snake_case")]
pub enum ThreadMessage {
    User {
        text: String,
        at_ms: u64,
        /// When it was last queued.
        queued_ms: u64,
        delivery: Delivery,
    },
    Agent {
        text: String,
        at_ms: u64,
        kind: ReplyKind,
        /// Set only for a proven terminal.
        by: Option<ThreadAgent>,
    },
}

/// Where one user message stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Delivery {
    Queued,
    Sending,
    Sent,
    /// It may have been typed.
    Unsure,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReplyKind {
    Reply,
    Question,
    Done,
    Error,
}

/// Whether the daemon can see a thread's panel. Computed, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PanelPresence {
    Shown,
    Away,
    Gone,
}

mod space_path {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::SpaceId;

    pub fn serialize<S: Serializer>(space: &SpaceId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&space.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SpaceId, D::Error> {
        String::deserialize(deserializer).map(SpaceId)
    }
}

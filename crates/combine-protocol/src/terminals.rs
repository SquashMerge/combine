//! The terminal list on the wire: terminals and the spaces that group them.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::ids::TermId;

/// Whether a terminal's process is still running.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalState {
    Running,
    Exited,
}

/// One terminal of the host. `exit_code` is `null` while it runs, and also
/// when it exited without a code. `name` is the daemon's one-line name for it (version 16).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalInfo {
    pub id: TermId,
    pub cwd: String,
    pub argv: Vec<String>,
    pub state: TerminalState,
    pub exit_code: Option<i32>,
    pub labels: BTreeMap<String, String>,
    pub cols: u16,
    pub rows: u16,
    /// The program's terminal title, `null` when it set none. Always present on the wire.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    /// `null` when the terminal never reported, exited, or the backend lacks agent status.
    /// Always present on the wire.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub agent: Option<AgentInfo>,
    /// `null` when no subscription delivers to the terminal's agent. Always present on the wire.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub subscribed: Option<SubscriptionDelivery>,
    /// Why Describe can't reach the terminal's agent, in the daemon's words (version 24):
    /// `null` when it can, with no agent status and once exited. Always present on the wire.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub prompt_refusal: Option<String>,
    /// What the client calls the terminal: its `name` label, else the tab part of its `where`
    /// label, else the file name of `argv[0]`, else its ID, made one plain line and cut to 64
    /// characters by the daemon. Required.
    pub name: String,
}

/// The delivery of the event subscription of a terminal's agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SubscriptionDelivery {
    /// Events are typed into the terminal as prompts.
    Prompt,
    /// Reserved for streamed delivery (#176); no daemon sends it yet.
    Stream,
    /// Events go to the agent's own inbox (version 24).
    Inbox,
}

/// What an agent program says it is doing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentState {
    Idle,
    Working,
    Done,
    Blocked,
    Error,
    Unknown,
}

/// Why a blocked program waits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AgentKind {
    Permission,
    Question,
    Auth,
}

/// A terminal program's self-reported status. Every field is present on the wire. `word` is
/// the program's own word for `unknown`, else `null`; `progress` is 0 to 100; `changed_ms` is
/// when the state word last changed, or `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AgentInfo {
    pub state: AgentState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub word: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub kind: Option<AgentKind>,
    #[serde(deserialize_with = "progress")]
    pub progress: Option<u8>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub msg: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub app: Option<String>,
    pub turn: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub changed_ms: Option<u64>,
}

/// A required, nullable progress of 0 to 100; a larger value is malformed.
fn progress<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<u8>, D::Error> {
    let value = Option::<u8>::deserialize(deserializer)?;
    match value {
        Some(over) if over > 100 => Err(serde::de::Error::custom("progress above 100")),
        other => Ok(other),
    }
}

/// What a space's folder is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceKind {
    Repository,
    Worktree,
    Folder,
}

/// A group of terminals. `id` is the space's folder path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpaceInfo {
    pub id: String,
    pub kind: SpaceKind,
    pub terminals: Vec<TermId>,
    /// What the client calls the space: the space part of a terminal's `where` label, else the
    /// folder's last path part, made one plain line and cut to 64 characters by the daemon.
    /// Required (version 16).
    pub name: String,
    /// The space's subscribed agent sessions that are matched to no terminal (version 24).
    /// Required.
    pub sessions: Vec<SessionInfo>,
}

/// One subscribed agent session with no terminal. `id` is the daemon's own name for it, not the
/// harness's session ID; `agent` is the program's name, and `title` the session's, one plain line
/// of at most 64 characters, `null` when it has none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInfo {
    pub id: String,
    pub agent: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
}

/// The backend that owns the host's terminals. `id` names the kind of
/// backend; `instance` names which one of that kind, and is `None` when the
/// backend names no instance, as when it reports no usable instance ID.
/// Terminal IDs are only meaningful within one instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BackendInfo {
    pub id: String,
    /// Always present on the wire, `null` when the backend names none: a field with
    /// `deserialize_with` gets no implicit `None` when it is missing.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub instance: Option<String>,
    /// The version of the backend the daemon is connected to, as it says it itself. Left out when it
    /// names none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
}

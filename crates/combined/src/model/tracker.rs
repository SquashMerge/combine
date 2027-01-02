//! What agents register for the user in the Tracker.

use serde::{Deserialize, Serialize};

use super::thread::space_path;
use super::{SpaceId, ThreadAgent};

/// One thing an agent registers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerItem {
    /// From the daemon's ID counter, never used again.
    pub id: u64,
    #[serde(with = "space_path")]
    pub space: SpaceId,
    /// One line of plain text.
    pub title: String,
    pub status: ItemStatus,
    /// Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<ItemLink>,
    /// The agent's own name for the item, once per space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The agent that can be told to start it. Whether it is there now is computed, never stored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<ThreadAgent>,
    /// When an agent last changed something of it. Each other change adds a millisecond, so that it
    /// is never the same again.
    pub written_ms: u64,
    /// When an agent last wrote it or said that it is still right.
    pub checked_ms: u64,
    /// Since when it has its status.
    pub status_ms: u64,
    /// The last time it waited for the user, from the daemon's ID counter: the user's answer is to
    /// that. `None` when it never waited, and until a new time has its number.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    /// Until when the user has put an open item off, as the client gave it. The daemon never acts
    /// on the time.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "shown_time"
    )]
    pub postponed_until_ms: Option<u64>,
    /// Set exactly while the status is `Done`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub done: Option<ItemDone>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    /// The agent can do it once the user says so.
    Todo,
    InProgress,
    WaitingOnOperator,
    /// It waits for something that isn't the user.
    Blocked,
    Done,
}

/// How an item was finished.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemDone {
    pub by: DoneBy,
    /// The status that reopening gives it back.
    pub before: ItemStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DoneBy {
    Agent,
    User,
}

/// Where an item leads, written as `{"url": "https://…"}`, `{"panel": {"id": …, "title": …}}` or
/// `{"file": "docs/plan.md"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemLink {
    Url(String),
    /// A panel of the item's space. The title is as it was when the link was given: a client has
    /// no panel list of the spaces it doesn't show.
    Panel {
        id: String,
        title: Option<String>,
    },
    /// A Markdown file of the space's folder, as a file panel names it.
    File(String),
}

/// A stored time no client's date can hold is dropped, so it never hides the item.
fn shown_time<'de, D: serde::Deserializer<'de>>(from: D) -> Result<Option<u64>, D::Error> {
    let time = <Option<u64> as serde::Deserialize>::deserialize(from)?;
    Ok(time.filter(|time| *time <= combine_protocol::MAX_TIME_MS))
}

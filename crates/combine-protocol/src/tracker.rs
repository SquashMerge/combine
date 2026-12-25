//! The Tracker (version 24): what the agents of a host registered for the user, and what the
//! user does with it.

use serde::{Deserialize, Serialize};

use crate::{PanelThread, RequestId, TermId};

/// Every item of the host, sent whole to each connection that watches terminals: before its
/// `terminals` answer when there is something to tell, then at each change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Tracker {
    /// In the order they were added. `null` when they don't fit one frame, so that a client never
    /// takes a list it can't be sent for an empty one.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub items: Option<Vec<TrackerItem>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TrackerItem {
    pub id: u64,
    pub space: String,
    pub title: String,
    pub status: ItemStatus,
    /// Markdown.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub detail: Option<String>,
    pub links: Vec<ItemLink>,
    /// The agent that can be told to start it.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub owner: Option<ItemOwner>,
    /// When an agent last changed it.
    pub written_ms: u64,
    /// When an agent last wrote it or said that it is still right.
    pub checked_ms: u64,
    /// Since when it has its status.
    pub status_ms: u64,
    /// Who finished it, set for the status `done`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub done_by: Option<ItemDoneBy>,
    /// The Start the user pressed, as the thread that carries it.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub start: Option<PanelThread>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Todo,
    InProgress,
    WaitingOnOperator,
    Blocked,
    Done,
}

/// Where an item leads: `{"url": "https://…"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemLink {
    Url(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemOwner {
    pub terminal: TermId,
    pub app: String,
    pub presence: OwnerPresence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnerPresence {
    Here,
    /// Its terminal is in another space now.
    Moved,
    /// Its terminal runs another program, or none that reports.
    OtherProgram,
    /// Its terminal ended or is no longer listed, or is of another backend instance.
    Gone,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemDoneBy {
    Agent,
    User,
}

/// Something the user does to an item. Needs `watch_terminals`. Answered `item_set` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActOnItem {
    pub request: RequestId,
    pub item: u64,
    pub action: ItemAction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatAction")]
pub enum ItemAction {
    /// Tells the owner, whose terminal the user saw as `terminal`, to start the item.
    Start {
        terminal: TermId,
    },
    /// Withdraws a Start that still waits.
    DropStart,
    Done,
    /// Gives a done item the status it had before.
    Reopen,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionTag {
    Start,
    DropStart,
    Done,
    Reopen,
}

// Flat, as the thread actions are: serde's decoder for a tagged enum keeps the whole object in a
// tree many times the frame's size.
#[derive(Deserialize)]
struct FlatAction {
    #[serde(rename = "type")]
    tag: ActionTag,
    terminal: Option<TermId>,
}

impl TryFrom<FlatAction> for ItemAction {
    type Error = &'static str;

    fn try_from(flat: FlatAction) -> Result<ItemAction, Self::Error> {
        Ok(match flat.tag {
            ActionTag::Start => ItemAction::Start {
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
            },
            ActionTag::DropStart => ItemAction::DropStart,
            ActionTag::Done => ItemAction::Done,
            ActionTag::Reopen => ItemAction::Reopen,
        })
    }
}

/// The action was done, or had been already. The item as it is now comes in `tracker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSet {
    pub request: RequestId,
    pub item: u64,
}

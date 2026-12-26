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
    /// Until when the user has put it off. A time that has passed stays here: the client decides
    /// by its own clock what is due.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub postponed_until_ms: Option<u64>,
    /// The Start the user pressed, as the thread that carries it.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub start: Option<PanelThread>,
}

/// The questions agents of the host have asked the user about panels and that wait for an answer,
/// sent as [`Tracker`] is. Such a request's thread is pushed only to who watches its space.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Questions {
    /// All that wait, also those `questions` leaves out.
    pub total: u64,
    /// The oldest first, as many as one message carries.
    pub questions: Vec<Question>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Question {
    pub space: String,
    pub panel: String,
    pub request: u64,
    /// The panel's title, cut to one short line.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    /// What the agent asked, cut to one short line.
    pub text: String,
    pub asked_ms: u64,
    /// The agent an answer goes to.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub agent: Option<ItemOwner>,
    /// The panel is closed: its thread is seen once it is reopened.
    pub closed: bool,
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

/// Where an item leads: `{"url": "https://…"}`, `{"panel": {"id": "plan", "title": "The plan"}}`
/// or `{"file": "docs/plan.md"}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemLink {
    Url(String),
    /// A panel of the item's space, which may be gone by now.
    Panel {
        id: String,
        /// As it was when the agent gave the link, cut to one short line.
        #[serde(deserialize_with = "Deserialize::deserialize")]
        title: Option<String>,
    },
    /// The path of a Markdown file in the item's space, as `open_file` takes it.
    File(String),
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
        /// The item's `postponed_until_ms` as the user saw it.
        #[serde(skip_serializing_if = "Option::is_none")]
        postponed_until_ms: Option<u64>,
    },
    /// Withdraws a Start that still waits.
    DropStart,
    Done,
    /// Gives a done item the status it had before.
    Reopen,
    /// Puts an open item off until then, and withdraws a Start that waits.
    Postpone {
        until_ms: u64,
    },
    /// Ends that at once.
    BringBack,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionTag {
    Start,
    DropStart,
    Done,
    Reopen,
    Postpone,
    BringBack,
}

// Flat, as the thread actions are: serde's decoder for a tagged enum keeps the whole object in a
// tree many times the frame's size.
#[derive(Deserialize)]
struct FlatAction {
    #[serde(rename = "type")]
    tag: ActionTag,
    terminal: Option<TermId>,
    until_ms: Option<u64>,
    postponed_until_ms: Option<u64>,
}

/// The last millisecond a JavaScript date holds, so a client can show every time it is sent.
pub const MAX_TIME_MS: u64 = 8_640_000_000_000_000;

fn shown(time_ms: u64) -> Result<u64, &'static str> {
    (time_ms <= MAX_TIME_MS)
        .then_some(time_ms)
        .ok_or("the time is out of range")
}

impl TryFrom<FlatAction> for ItemAction {
    type Error = &'static str;

    fn try_from(flat: FlatAction) -> Result<ItemAction, Self::Error> {
        Ok(match flat.tag {
            ActionTag::Start => ItemAction::Start {
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
                postponed_until_ms: flat.postponed_until_ms.map(shown).transpose()?,
            },
            ActionTag::DropStart => ItemAction::DropStart,
            ActionTag::Done => ItemAction::Done,
            ActionTag::Reopen => ItemAction::Reopen,
            ActionTag::Postpone => ItemAction::Postpone {
                until_ms: shown(flat.until_ms.ok_or("missing field `until_ms`")?)?,
            },
            ActionTag::BringBack => ItemAction::BringBack,
        })
    }
}

/// The action was done, or had been already. The item as it is now comes in `tracker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSet {
    pub request: RequestId,
    pub item: u64,
}

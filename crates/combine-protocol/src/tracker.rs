//! The Tracker (version 24): what the agents of a host registered for the user, and what the
//! user does with it.

use serde::{Deserialize, Serialize};

use crate::{PanelThread, RequestId, TermId, ThreadDelivery};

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
    /// When an agent last changed it. Later after any other change too, at least by a millisecond
    /// (version 36).
    pub written_ms: u64,
    /// When an agent last wrote it or said that it is still right.
    pub checked_ms: u64,
    /// Since when it has its status.
    pub status_ms: u64,
    /// The number of the last time it waited for the user, which an `answer` names (version 29).
    /// Each time it waits anew has another, and none is ever used again.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub wait: Option<u64>,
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
    /// The user's answer to it, as the thread that carries it (version 29). Its one message is the
    /// user's own words, which end in `…` where the list had no room for all of them.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub answer: Option<PanelThread>,
    /// The `wait` that `answer` is for: another than the item's once the item has asked anew.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub answer_to: Option<u64>,
    /// Which press `start` is of, and `answer` (version 36). Each press has another, larger one,
    /// whatever the clock says, and none is ever used again. Absent without one, to leave the list
    /// room.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_press: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer_press: Option<u64>,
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
    /// Which of the request's questions it is, higher for each later one (version 29).
    pub asking: u64,
    /// The panel's title, cut to one short line.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    /// What the agent asked, with its lines.
    pub text: String,
    /// `text` is only the start of it, for want of room (version 29).
    pub cut: bool,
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
    /// The item as the user saw it (version 36). When it is another by now, the answer is
    /// `item_changed`, unless it is as `action` wants it already.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen: Option<ItemSeen>,
    /// The client's own name of this press, of 1 to 64 bytes and never used again (version 36). It
    /// is kept with the Start or the answer, so that the same press made again does nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub action: ItemAction,
}

/// What tells an item from what it was before (version 36).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSeen {
    pub written_ms: u64,
    pub status_ms: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub wait: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub postponed_until_ms: Option<u64>,
}

/// A Start or an answer as the user saw it (version 36): its request, the press it was last sent
/// with, and how it stood. An action on one that isn't so any more is answered `item_changed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SentPress {
    pub request: u64,
    pub press: u64,
    pub delivery: ThreadDelivery,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatAction")]
pub enum ItemAction {
    /// Tells the owner, whose terminal the user saw as `terminal`, to start the item. For one that
    /// has no Start yet.
    Start {
        terminal: TermId,
        /// The program of the owner as the user saw it (version 36). When it is another by now, the
        /// answer is `item_changed`.
        #[serde(skip_serializing_if = "Option::is_none")]
        app: Option<String>,
        /// The item's `postponed_until_ms` as the user saw it.
        #[serde(skip_serializing_if = "Option::is_none")]
        postponed_until_ms: Option<u64>,
    },
    /// Has the Start `sent` sent again (version 36).
    StartAgain {
        terminal: TermId,
        sent: SentPress,
        /// The item's `postponed_until_ms` as the user saw it.
        #[serde(skip_serializing_if = "Option::is_none")]
        postponed_until_ms: Option<u64>,
    },
    /// Withdraws the Start `sent`, and no other one. What was typed stays typed.
    DropStart {
        sent: SentPress,
    },
    Done,
    /// Gives a done item the status it had before.
    Reopen,
    /// Puts an open item off until then, and withdraws a Start that waits.
    Postpone {
        until_ms: u64,
    },
    /// Ends that at once.
    BringBack,
    /// Tells the owner, whose terminal the user saw as `terminal`, the user's answer to an item
    /// that waits for them (version 29).
    Answer {
        terminal: TermId,
        /// The item's `wait` as the user saw it. Refused when the item has asked anew since.
        wait: u64,
        text: String,
        /// The answer that this one takes the place of (version 36).
        #[serde(skip_serializing_if = "Option::is_none")]
        replaces: Option<SentPress>,
        /// The item's `postponed_until_ms` as the user saw it.
        #[serde(skip_serializing_if = "Option::is_none")]
        postponed_until_ms: Option<u64>,
    },
    /// Has the answer `sent` sent again, which only waits or may have been sent.
    SendAnswerAgain {
        terminal: TermId,
        sent: SentPress,
        /// The item's `postponed_until_ms` as the user saw it.
        #[serde(skip_serializing_if = "Option::is_none")]
        postponed_until_ms: Option<u64>,
    },
    /// Withdraws the answer `sent`, and no other one.
    DropAnswer {
        sent: SentPress,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionTag {
    Start,
    StartAgain,
    DropStart,
    Done,
    Reopen,
    Postpone,
    BringBack,
    Answer,
    SendAnswerAgain,
    DropAnswer,
}

// Flat, as the thread actions are: serde's decoder for a tagged enum keeps the whole object in a
// tree many times the frame's size.
#[derive(Deserialize)]
struct FlatAction {
    #[serde(rename = "type")]
    tag: ActionTag,
    terminal: Option<TermId>,
    app: Option<String>,
    wait: Option<u64>,
    sent: Option<SentPress>,
    replaces: Option<SentPress>,
    text: Option<String>,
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
                app: flat.app,
                postponed_until_ms: flat.postponed_until_ms.map(shown).transpose()?,
            },
            ActionTag::StartAgain => ItemAction::StartAgain {
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
                sent: flat.sent.ok_or("missing field `sent`")?,
                postponed_until_ms: flat.postponed_until_ms.map(shown).transpose()?,
            },
            ActionTag::DropStart => ItemAction::DropStart {
                sent: flat.sent.ok_or("missing field `sent`")?,
            },
            ActionTag::Done => ItemAction::Done,
            ActionTag::Reopen => ItemAction::Reopen,
            ActionTag::Postpone => ItemAction::Postpone {
                until_ms: shown(flat.until_ms.ok_or("missing field `until_ms`")?)?,
            },
            ActionTag::BringBack => ItemAction::BringBack,
            ActionTag::Answer => ItemAction::Answer {
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
                wait: flat.wait.ok_or("missing field `wait`")?,
                text: flat.text.ok_or("missing field `text`")?,
                replaces: flat.replaces,
                postponed_until_ms: flat.postponed_until_ms.map(shown).transpose()?,
            },
            ActionTag::SendAnswerAgain => ItemAction::SendAnswerAgain {
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
                sent: flat.sent.ok_or("missing field `sent`")?,
                postponed_until_ms: flat.postponed_until_ms.map(shown).transpose()?,
            },
            ActionTag::DropAnswer => ItemAction::DropAnswer {
                sent: flat.sent.ok_or("missing field `sent`")?,
            },
        })
    }
}

/// The action was done, or had been already. The item as it is now comes in `tracker`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemSet {
    pub request: RequestId,
    pub item: u64,
}

/// The user's answer to a question of `questions` (version 29): `question` is its `request`, and
/// `asking` which one of that, and
/// `terminal` its agent's as the user saw it. Needs `watch_terminals`, not the space. Answered `question_answered` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnswerQuestion {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub question: u64,
    pub asking: u64,
    pub terminal: TermId,
    pub text: String,
}

/// The answer was taken into the panel's thread, which types it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuestionAnswered {
    pub request: RequestId,
}

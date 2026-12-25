//! The request threads of panels (version 24): what the user asks about a panel, the agent's
//! answers and why a request waits. Request numbers come from the daemon.

use crate::codec::deserialize_present;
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
    /// The client's key of a new request, 32 hex digits: one request is stored per key, so that
    /// the send can be made again after a lost reply. `null` with `reply_to`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub key: Option<String>,
}

/// A new comment on lines of a diff, kept unsent, or with `id` new text for one. A new one
/// names its `anchor`; an edit keeps the lines it has. Answered `panel_thread_done` with the
/// draft's number, or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavePanelDraft {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub id: Option<u64>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub anchor: Option<Box<Anchor>>,
    pub text: String,
    /// The client's key of a new comment, sent with its `anchor`: 32 hex digits. One comment is
    /// stored per key, and a save that finds it sets its text and lines. `null` with `id`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub key: Option<String>,
}

/// What a comment is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", from = "FlatAnchor")]
pub enum Anchor {
    Diff(DiffAnchor),
}

// The tagged types a client sends are read through flat records: serde's own decoder for a tagged
// enum keeps every value of the object, unknown fields included, in a tree many times the frame's
// size.

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnchorTag {
    Diff,
}

#[derive(Deserialize)]
struct FlatAnchor {
    #[serde(rename = "type")]
    tag: AnchorTag,
    path: String,
    side: DiffSide,
    section: u32,
    start: u64,
    end: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    blob: Option<String>,
    lines: Vec<QuotedLine>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    subject: Option<Subject>,
    lost: bool,
    #[serde(default)]
    about: Option<AboutThread>,
}

impl From<FlatAnchor> for Anchor {
    fn from(flat: FlatAnchor) -> Anchor {
        match flat.tag {
            AnchorTag::Diff => Anchor::Diff(DiffAnchor {
                path: flat.path,
                side: flat.side,
                section: flat.section,
                start: flat.start,
                end: flat.end,
                blob: flat.blob,
                lines: flat.lines,
                subject: flat.subject,
                lost: flat.lost,
                about: flat.about,
            }),
        }
    }
}

/// Lines of one side of one hunk of a diff, `start` to `end` inclusive. `lines` are their text
/// from `start`, and may stop before `end`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffAnchor {
    pub path: String,
    pub side: DiffSide,
    pub section: u32,
    pub start: u64,
    pub end: u64,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub blob: Option<String>,
    pub lines: Vec<QuotedLine>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub subject: Option<Subject>,
    /// The lines weren't found when the comment was sent. A client sends `false`.
    pub lost: bool,
    /// Set when the comment hands over a review thread, and left out otherwise.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<AboutThread>,
}

/// A review thread a comment is about: what other people wrote, never the user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutThread {
    /// It starts with `https://`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub url: Option<String>,
    /// The thread's first comment, and its latest when there is another.
    pub said: Vec<Said>,
    /// How many of its comments aren't in `said`.
    pub left: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Said {
    pub author: String,
    pub text: String,
    /// The text is only the start of the comment.
    pub cut: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DiffSide {
    Old,
    New,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuotedLine {
    pub text: String,
    /// Removed on the old side, added on the new.
    pub changed: bool,
    pub cut: bool,
}

/// What a diff is of: the selection it was loaded for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    pub id: String,
    pub label: String,
}

/// Where a draft's lines are when it is sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatPlace")]
pub enum DraftPlace {
    At {
        start: u64,
        end: u64,
        section: u32,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        blob: Option<String>,
    },
    /// Looked for and not found.
    Lost,
    /// Nobody looked.
    Unchecked,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlaceTag {
    At,
    Lost,
    Unchecked,
}

#[derive(Deserialize)]
struct FlatPlace {
    #[serde(rename = "type")]
    tag: PlaceTag,
    start: Option<u64>,
    end: Option<u64>,
    section: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_present")]
    blob: Option<Option<String>>,
}

impl TryFrom<FlatPlace> for DraftPlace {
    type Error = &'static str;

    fn try_from(flat: FlatPlace) -> Result<DraftPlace, Self::Error> {
        Ok(match flat.tag {
            PlaceTag::At => DraftPlace::At {
                start: flat.start.ok_or("missing field `start`")?,
                end: flat.end.ok_or("missing field `end`")?,
                section: flat.section.ok_or("missing field `section`")?,
                blob: flat.blob.ok_or("missing field `blob`")?,
            },
            PlaceTag::Lost => DraftPlace::Lost,
            PlaceTag::Unchecked => DraftPlace::Unchecked,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DraftSend {
    pub id: u64,
    pub place: DraftPlace,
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
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatAction")]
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
    /// Turns drafts into requests, in this order, all or none. A `terminal` binds the thread.
    SendDrafts {
        drafts: Vec<DraftSend>,
        #[serde(deserialize_with = "Deserialize::deserialize")]
        terminal: Option<TermId>,
    },
    /// Removes a draft or a finished request.
    Remove {
        id: u64,
    },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ActionTag {
    Send,
    Close,
    SendDrafts,
    Remove,
}

#[derive(Deserialize)]
struct FlatAction {
    #[serde(rename = "type")]
    tag: ActionTag,
    requests: Option<Vec<u64>>,
    drafts: Option<Vec<DraftSend>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    terminal: Option<Option<TermId>>,
    id: Option<u64>,
}

impl TryFrom<FlatAction> for ThreadAction {
    type Error = &'static str;

    fn try_from(flat: FlatAction) -> Result<ThreadAction, Self::Error> {
        Ok(match flat.tag {
            ActionTag::Send => ThreadAction::Send {
                requests: flat.requests.ok_or("missing field `requests`")?,
                terminal: flat.terminal.flatten().ok_or("missing field `terminal`")?,
            },
            ActionTag::Close => ThreadAction::Close {
                id: flat.id.ok_or("missing field `id`")?,
            },
            ActionTag::SendDrafts => ThreadAction::SendDrafts {
                drafts: flat.drafts.ok_or("missing field `drafts`")?,
                terminal: flat.terminal.ok_or("missing field `terminal`")?,
            },
            ActionTag::Remove => ThreadAction::Remove {
                id: flat.id.ok_or("missing field `id`")?,
            },
        })
    }
}

/// The request or action was accepted and queued to be saved; nothing says it was delivered.
/// `id` is the new request's or the saved draft's, else `null`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelThreadDone {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub id: Option<u64>,
    /// The comment, or the request of that key, had been sent already, with other words or
    /// lines than these: nothing was stored. The same ones are plain success.
    pub differs: bool,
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
    pub drafts: Vec<ThreadDraft>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThreadDraft {
    pub id: u64,
    pub text: String,
    pub anchor: Anchor,
    pub created_ms: u64,
    pub updated_ms: u64,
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
    /// Set for a comment.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub anchor: Option<Anchor>,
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

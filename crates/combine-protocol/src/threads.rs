//! The request threads of panels (version 24): what the user asks about a panel, the agent's
//! answers and why a request waits. Request numbers come from the daemon.

use crate::codec::{deserialize_present, is_false};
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
    /// The worktree whose changes the user was looking at in a local changes panel, as the
    /// result's `changes` names it; omitted for the space's folder and for any other panel
    /// (version 25). Refused for a worktree the panel hasn't read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// A new comment on a part of what a panel shows, kept unsent, or with `id` new text for one. A
/// new one names its `anchor`; an edit keeps the one it has. Answered `panel_thread_done` with the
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
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatAnchor")]
pub enum Anchor {
    Diff(DiffAnchor),
    Passage(PassageAnchor),
    Part(PartAnchor),
}

// The tagged types a client sends are read through flat records: serde's own decoder for a tagged
// enum keeps every value of the object, unknown fields included, in a tree many times the frame's
// size.

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum AnchorTag {
    Diff,
    Passage,
    Part,
}

#[derive(Deserialize)]
struct FlatAnchor {
    #[serde(rename = "type")]
    tag: AnchorTag,
    path: Option<String>,
    side: Option<DiffSide>,
    section: Option<u32>,
    start: Option<u64>,
    end: Option<u64>,
    #[serde(default, deserialize_with = "deserialize_present")]
    blob: Option<Option<String>>,
    lines: Option<Vec<QuotedLine>>,
    #[serde(default, deserialize_with = "deserialize_present")]
    subject: Option<Option<Subject>>,
    lost: Option<bool>,
    about: Option<AboutThread>,
    #[serde(default, deserialize_with = "deserialize_present")]
    file: Option<Option<String>>,
    text: Option<String>,
    cut: Option<bool>,
    before: Option<String>,
    after: Option<String>,
    only: Option<Only>,
    #[serde(default)]
    whole: bool,
    of: Option<ItemText>,
    kind: Option<PartKind>,
    id: Option<String>,
    note: Option<NoteBlock>,
}

impl TryFrom<FlatAnchor> for Anchor {
    type Error = &'static str;

    fn try_from(flat: FlatAnchor) -> Result<Anchor, Self::Error> {
        let lost = flat.lost.ok_or("missing field `lost`")?;
        Ok(match flat.tag {
            AnchorTag::Diff => Anchor::Diff(DiffAnchor {
                path: flat.path.ok_or("missing field `path`")?,
                side: flat.side.ok_or("missing field `side`")?,
                section: flat.section.ok_or("missing field `section`")?,
                start: flat.start.ok_or("missing field `start`")?,
                end: flat.end.ok_or("missing field `end`")?,
                blob: flat.blob.ok_or("missing field `blob`")?,
                lines: flat.lines.ok_or("missing field `lines`")?,
                subject: flat.subject.ok_or("missing field `subject`")?,
                lost,
                about: flat.about,
            }),
            AnchorTag::Passage => Anchor::Passage(PassageAnchor {
                file: flat.file.ok_or("missing field `file`")?,
                start: flat.start.ok_or("missing field `start`")?,
                end: flat.end.ok_or("missing field `end`")?,
                text: flat.text.ok_or("missing field `text`")?,
                cut: flat.cut.ok_or("missing field `cut`")?,
                before: flat.before.ok_or("missing field `before`")?,
                after: flat.after.ok_or("missing field `after`")?,
                only: flat.only.ok_or("missing field `only`")?,
                lost,
                whole: flat.whole,
                of: flat.of,
            }),
            AnchorTag::Part => Anchor::Part(PartAnchor {
                kind: flat.kind.ok_or("missing field `kind`")?,
                id: flat.id.ok_or("missing field `id`")?,
                text: flat.text.ok_or("missing field `text`")?,
                cut: flat.cut.ok_or("missing field `cut`")?,
                lost,
                note: flat.note,
            }),
        })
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

/// A passage of a panel's Markdown as it is drawn, or of one of the texts of the record it shows,
/// with the source lines it comes from, `start` to `end` inclusive.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassageAnchor {
    /// The project file the panel shows, as its `panels` entry has it. `null` for Markdown of the
    /// panel's own.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub file: Option<String>,
    pub start: u64,
    pub end: u64,
    pub text: String,
    /// The text is only the start of what was picked.
    pub cut: bool,
    /// The drawn text around it, by which one of several alike is known.
    pub before: String,
    pub after: String,
    pub only: Only,
    /// It wasn't found when the comment was sent. A client sends `false`.
    pub lost: bool,
    /// It was one or more whole blocks of prose, with no table cell or code in it, so it can be found
    /// where they were moved. Left out when it wasn't.
    #[serde(default, skip_serializing_if = "is_false")]
    pub whole: bool,
    /// Set when the text is one of a record's, which `start` and `end` then count the lines of, and
    /// left out otherwise. `file` is `null` with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<ItemText>,
}

/// One of the texts of an issue or a pull request, which other people may have written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemText {
    /// The selection the record was loaded for.
    pub subject: Subject,
    pub part: TextPart,
    /// The source's own ID of a comment or a review. `null` for the description.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub id: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub author: Option<String>,
    /// It starts with `https://`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TextPart {
    Description,
    Comment,
    Review,
}

/// What stood in one place only when a passage was picked: its text, that text after `before`, that
/// text before `after`, that text between the two, and the `gap` between the two whatever is in it.
/// Of a passage kept only by its start, `gap` says that `after` stood once, right after its end.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Only {
    pub text: bool,
    pub before: bool,
    pub after: bool,
    pub both: bool,
    pub gap: bool,
}

/// A part of a Mermaid diagram.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PartAnchor {
    pub kind: PartKind,
    /// Its ID in the diagram's source.
    pub id: String,
    /// Its label, which may be empty.
    pub text: String,
    pub cut: bool,
    /// It wasn't found when the comment was sent. A client sends `false`.
    pub lost: bool,
    /// Set for a diagram in a Markdown document, and left out for a Mermaid panel's.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<NoteBlock>,
}

/// A Mermaid block of a Markdown document, and what tells it from the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteBlock {
    /// As a passage's.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub file: Option<String>,
    /// The source lines of its code, `start` to `end` inclusive.
    pub start: u64,
    pub end: u64,
    /// Of its source: 16 hex digits, by the client's own rule.
    pub hash: String,
    /// The drawn text around it.
    pub before: String,
    pub after: String,
    /// What was so of this block alone when the part was picked: its source, standing between these two
    /// texts, and having the part's ID.
    pub once: bool,
    pub between: bool,
    pub alone: bool,
    /// The part had another label when the comment was sent. A client sends `false`.
    pub relabelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Node,
    Group,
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
    /// The git worktree a local changes panel's files are in, when it isn't the space's own: the
    /// folder a comment's agent is told to work in (version 25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// Where what a draft is on is when it is sent. `at` gives a passage its lines, and nothing else of
/// it applies there, and a part of a document's diagram those of its block; a part of a Mermaid
/// panel has none.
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
    /// A part of a document's diagram, found with another label, and the lines of its block.
    Relabelled { start: u64, end: u64 },
    /// Looked for and not found.
    Lost,
    /// Nobody looked.
    Unchecked,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum PlaceTag {
    At,
    Relabelled,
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
            PlaceTag::Relabelled => DraftPlace::Relabelled {
                start: flat.start.ok_or("missing field `start`")?,
                end: flat.end.ok_or("missing field `end`")?,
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

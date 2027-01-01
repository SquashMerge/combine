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
    /// Comments not sent yet. They are never typed and no agent can answer them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub drafts: Vec<Draft>,
    /// When its panel was found gone. A hidden thread isn't pushed, typed or answered; it is
    /// shown again if the panel comes back.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hidden_ms: Option<u64>,
    /// The panel's title when an agent last asked about it: a space at rest hasn't read its
    /// panels, and the question is listed all the same. Of the user's answer to a Tracker item:
    /// the item's title when they gave it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Of the user's answer to a Tracker item: the item's `wait` it answers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wait: Option<u64>,
    /// Of a Tracker item's Start or answer that was sent again: which press that was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub press: Option<u64>,
    /// The client's own name of the last press, when it gave one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pressed_as: Option<String>,
}

impl Thread {
    pub fn new(space: SpaceId, panel: String) -> Thread {
        Thread {
            space,
            panel,
            agent: None,
            requests: Vec::new(),
            drafts: Vec::new(),
            hidden_ms: None,
            title: None,
            wait: None,
            press: None,
            pressed_as: None,
        }
    }

    /// Which press a Tracker item's Start or answer was last sent with. Its first is its request.
    pub fn last_press(&self) -> Option<u64> {
        Some(self.press.unwrap_or(self.requests.first()?.id))
    }
}

/// A comment the user has written and not sent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Draft {
    /// The number the request keeps once sent.
    pub id: u64,
    pub text: String,
    pub anchor: Anchor,
    pub created_ms: u64,
    pub updated_ms: u64,
    /// The client's key of it; the request made from it keeps it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
}

/// What a comment is about.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Anchor {
    Diff(DiffAnchor),
    Passage(PassageAnchor),
    Part(PartAnchor),
}

/// Lines of one side of one hunk of a diff, with their text as the user picked it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DiffAnchor {
    pub path: String,
    pub side: DiffSide,
    pub section: u32,
    /// The first and last line numbers on `side`.
    pub start: u64,
    pub end: u64,
    /// The blob ID of that side.
    pub blob: Option<String>,
    /// The lines from `start`, which may stop before `end`.
    pub lines: Vec<QuotedLine>,
    pub subject: Option<Subject>,
    /// The lines were looked for at the send and not found.
    pub lost: bool,
    /// The review thread the comment is about.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<AboutThread>,
}

/// A passage of a panel's Markdown as it is drawn, or of one of the texts of the record it shows,
/// with the source lines it comes from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PassageAnchor {
    /// The project file the panel shows, as `panel.json` has it. `None` for Markdown of the panel's
    /// own.
    pub file: Option<String>,
    pub start: u64,
    pub end: u64,
    pub text: String,
    /// The text is only the start of what was picked.
    pub cut: bool,
    /// The drawn text around it.
    pub before: String,
    pub after: String,
    pub only: Only,
    /// It was looked for at the send and not found.
    pub lost: bool,
    /// It was one or more whole blocks of prose.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub whole: bool,
    /// The text of a record it is in, whose lines `start` and `end` are.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub of: Option<ItemText>,
}

/// One of the texts of an issue or a pull request, which other people may have written.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemText {
    /// The selection the record was loaded for.
    pub subject: Subject,
    pub part: TextPart,
    /// The source's own ID of a comment or a review. `None` for the description.
    pub id: Option<String>,
    pub author: Option<String>,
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
    pub lost: bool,
    /// The block of the panel's Markdown that draws the diagram. `None` for a Mermaid panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<NoteBlock>,
}

/// A Mermaid block of a Markdown document, and what tells it from the others.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NoteBlock {
    pub file: Option<String>,
    /// The source lines of its code.
    pub start: u64,
    pub end: u64,
    /// Of its source, by the client's own rule.
    pub hash: String,
    /// The drawn text around it.
    pub before: String,
    pub after: String,
    /// What was so of this block alone when the part was picked: its source, standing between these
    /// two texts, and having the part's ID.
    pub once: bool,
    pub between: bool,
    pub alone: bool,
    /// The part had another label at the send.
    pub relabelled: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PartKind {
    Node,
    Group,
}

/// A review thread, by what other people wrote in it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AboutThread {
    pub url: Option<String>,
    /// The first comment, and the latest when there is another.
    pub said: Vec<Said>,
    /// How many comments of the thread aren't in `said`.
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
    /// The text is only the start of the line.
    pub cut: bool,
}

/// What a diff is of: the selection it was loaded for.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Subject {
    /// 16 hex digits.
    pub id: String,
    /// Such as `acme/widgets#12`; empty when the selection has no name.
    pub label: String,
    /// The git worktree the diff's files are in, when it isn't the one the space's folder is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// Where what a draft is on is when it is sent, as the app that sends it sees them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DraftPlace {
    At {
        start: u64,
        end: u64,
        section: u32,
        blob: Option<String>,
    },
    /// A part of a document's diagram with another label, and the lines of its block.
    Relabelled {
        start: u64,
        end: u64,
    },
    Lost,
    Unchecked,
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
    /// Set for a comment.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<Anchor>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// The git worktree a request with no `anchor` is about: the one the panel showed when it was
    /// made, unless that was the one the space's folder is in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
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

pub(super) mod space_path {
    use serde::{Deserialize, Deserializer, Serializer};

    use super::SpaceId;

    pub fn serialize<S: Serializer>(space: &SpaceId, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&space.0)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(deserializer: D) -> Result<SpaceId, D::Error> {
        String::deserialize(deserializer).map(SpaceId)
    }
}

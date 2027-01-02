//! Daemon-to-client messages.

use std::sync::Arc;

use serde::de::IgnoredAny;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::app_urls::{
    AppUrlApproved, AppUrls, AppUrlsSaved, ForwardEnded, ForwardStarted, StreamClosed, StreamData,
    StreamEnd, StreamOpened, StreamRoom, StreamsArrived,
};
use crate::client::{validate_selection_key, SelectionJson};
use crate::codec::{bad_json, deserialize_present, floor_char_boundary, parse};
use crate::display::Display;
use crate::error::{DecodeError, EncodeError};
use crate::frame::{MAX_DATA_CHUNK, MAX_ERROR_DETAIL};
use crate::ids::{
    AttachmentId, BackendGeneration, Cursor, HostId, OwnershipGeneration, RequestId, Seq, TermId,
};
use crate::layout::LayoutSnapshot;
use crate::mcp::Mcp;
use crate::page_drives::{DrivePage, PageAgentGone, PagePartArrived, StopPageDrive};
use crate::page_store::{PageDataArrived, PageDataSaved};
use crate::pages::{PageApproved, PageChanged, PageData, PageFiles, PageProblem, PageRevoked};
use crate::panels::{ClosedPanel, PanelError, PanelState, PanelSummary, Renderer};
use crate::plugin_management::{PluginManagementResult, PluginTarget};
use crate::plugins::SpacePlugins;
use crate::results::{ManifestParam, RecordsJson, ResultDescriptor, ResultJson, ResultStream};
use crate::space_management::SpaceManagementResult;
use crate::spawn::{SkippedPanel, TemplateInfo};
use crate::terminals::{BackendInfo, SpaceInfo, TerminalInfo};
use crate::threads::{PanelThreadDone, PanelThreadPush};
use crate::tracker::{ItemSet, QuestionAnswered, Questions, Tracker};

/// The daemon's answer to `hello`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Welcome {
    pub protocol_version: u32,
    pub host_id: HostId,
}

/// Answers an `attach`. Sent before the attachment's first `started`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attached {
    pub request: RequestId,
    pub attachment: AttachmentId,
}

/// Answers a `resume`, before the first replayed event. `replay_through` is
/// `null` when nothing is replayed, and everything after it is live.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resumed {
    pub request: RequestId,
    pub attachment: AttachmentId,
    pub replay_through: Option<Cursor>,
}

/// The attachment can no longer be served exactly.
///
/// With `request: Some(..)` it answers a resume the daemon can't serve (the
/// log hit its bound, the grace period ended, or the attachment is unknown,
/// for example after a daemon restart) and is control traffic. With
/// `request: None` it is the in-order gap that ends a live stream, after the
/// attachment's last event. After either, the attachment ID is finished and
/// the client attaches fresh.
///
/// It has no cursor: it is never acked or resumed from, and when it answers a
/// resume the daemon may no longer have a log to take a position from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Gap {
    pub attachment: AttachmentId,
    pub request: Option<RequestId>,
}

/// Input ownership state. Sent to an attachment after `attached` and after
/// `resumed`, and to every attachment of the terminal on each change.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ownership {
    pub attachment: AttachmentId,
    pub ownership_generation: OwnershipGeneration,
    /// `None` means no owner.
    pub owner: Option<AttachmentId>,
}

/// What an [`ErrorMessage`] reports.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    /// The hello named another version. The daemon closes.
    VersionMismatch,
    /// The daemon couldn't decode a client frame. The daemon closes.
    Malformed,
    /// Sent in place of `attached` for a terminal the backend doesn't have, and
    /// for an `end_terminal`, `remove_terminal`, `rename_terminal`, `send_prompt`, `paste_image`
    /// or `end_subscription` naming a terminal the space or host doesn't list.
    UnknownTerminal,
    /// The backend couldn't attach. Sent in place of `attached`.
    AttachFailed,
    /// The connection doesn't hold that attachment. Also answers a `paste_image`
    /// naming an attachment that isn't live.
    UnknownAttachment,
    /// A `resize` with an older ownership generation.
    StaleGeneration,
    /// The attachment is `observe`, and the message (an `input` or a
    /// `paste_image`) needs an input half.
    WatchOnly,
    /// A well-formed message the daemon refuses, for example 0 columns.
    InvalidRequest,
    /// A layout request named a space the host doesn't list.
    UnknownSpace,
    /// A `mutate_layout` made against a layout revision that is no longer
    /// current.
    StaleLayout,
    /// A `close_panel` made against a panel revision that is no longer
    /// current; nothing was closed.
    StalePanel,
    /// The named panel has no usable terminal template.
    UnknownTemplate,
    /// The panel's file changed since the client listed it: its hash no
    /// longer matches the one the request carries. Nothing was started.
    TemplateChanged,
    /// The directory a terminal would start in is refused.
    CwdRefused,
    /// The backend couldn't start the terminal.
    SpawnFailed,
    /// A panel request named a panel the space doesn't have.
    UnknownPanel,
    /// `mcp_open` named a caller that no terminal or space matches.
    UnknownCaller,
    /// Creating a panel would take its space past the panel limit.
    PanelLimit,
    /// An `attach` or `resume` named a backend instance that isn't the daemon's. Sent in place
    /// of `attached` or `resumed`; nothing was opened.
    BackendMismatch,
    /// A remove_terminal named a terminal whose program still runs; nothing was removed.
    StillRunning,
    /// The backend refused an end_terminal, remove_terminal, rename_terminal or paste_image because the terminal is another machine's.
    RemoteTerminal,
    /// A `get_panel_result` named a result that is no longer the panel's current one.
    ResultGone,
    /// An `approve_panel` named a manifest hash that isn't the panel's current one; nothing was
    /// approved.
    ManifestChanged,
    /// A page is at another version than the request named, or its files changed while they were
    /// read; nothing was approved, and what was sent of a file is to be dropped.
    VersionChanged,
    /// The version of a page waits for the user, so its files aren't sent.
    NotApproved,
    /// The page's files, as they are on disk now, aren't a page that can be shown: the entry's
    /// `problem` says why. The version it is at, if any, stays, and its files aren't sent until
    /// the page has no `problem` again.
    PageProblem,
    /// A `save_setting` whose `expected` value isn't the one the file holds; nothing was written.
    SettingConflict,
    /// Combine can't write the project's files, so a `save_setting` wrote nothing anywhere.
    ReadOnly,
    /// A `send_prompt` the terminal's backend or agent can't take: the backend can't type a
    /// prompt, or the agent isn't one verified to submit a multi-line paste once. Also a
    /// `paste_image` the host's backend can't write a file for.
    NotSupported,
    /// An `act_on_item` whose item, Start or answer isn't as the client saw it; nothing was done
    /// (version 37).
    ItemChanged,
    /// A `send_prompt` naming a terminal that reports no agent status.
    NoAgentStatus,
    /// A `send_prompt` naming a terminal that already has a send in flight, or whose agent's
    /// message box can't take a prompt now (a menu, a draft); nothing was typed.
    TerminalBusy,
    /// A `paste_image` from an attachment that isn't the terminal's input owner;
    /// nothing was written.
    NotOwner,
    /// Anything else.
    Internal,
}

/// A protocol error, daemon to client only. `request` or `attachment` names
/// what it answers.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorMessage {
    pub code: ErrorCode,
    pub message: String,
    pub request: Option<RequestId>,
    pub attachment: Option<AttachmentId>,
}

impl ErrorMessage {
    /// The message cut to at most [`MAX_ERROR_DETAIL`] bytes on a char
    /// boundary. A receiver shows or logs this, never the raw text: the text
    /// is a peer's.
    pub fn trimmed_message(&self) -> &str {
        &self.message
            [..floor_char_boundary(&self.message, self.message.len().min(MAX_ERROR_DETAIL))]
    }
}

/// A full snapshot of the host's terminals and spaces. It answers a
/// `watch_terminals` with that `request`, and is pushed with `request: None`
/// after a change, at most once per flush. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminals {
    pub request: Option<RequestId>,
    pub terminals: Vec<TerminalInfo>,
    pub spaces: Vec<SpaceInfo>,
    /// The backend that owns these terminals.
    pub backend: BackendInfo,
    /// The daemon's own version, for the user to read (protocol 32, #561).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_version: Option<String>,
}

/// A space's layout. With `request: Some(..)` it answers a `watch_layout` or
/// an accepted `mutate_layout`; with `request: None` it is a push to the
/// space's watchers, at most once per flush. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Layout {
    pub request: Option<RequestId>,
    pub layout: LayoutSnapshot,
}

/// The terminal templates of a space's panels, answering a `list_templates`
/// with that `request`. `skipped` names the panel folders that offer none.
/// `error` is set when the panels couldn't be listed at all. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Templates {
    pub request: RequestId,
    pub space: String,
    pub templates: Vec<TemplateInfo>,
    pub skipped: Vec<SkippedPanel>,
    pub error: Option<String>,
}

/// A terminal the daemon started, answering a `spawn_terminal` with that
/// `request`. `terminal` is its ID, such as `t12`. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Spawned {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
    /// The backend instance that started the terminal, as `terminals.backend.instance` names it;
    /// `null` when the backend names none. Always present on the wire.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub instance: Option<String>,
}

/// A space's panels, for a connection watching its layout. With
/// `request: Some(..)` it follows the `layout` that answers a `watch_layout`
/// with that request; with `request: None` it is a push after a change, at
/// most once per flush. `panels` is sorted by `id`; `closed` lists the
/// space's closed persistent panels, sorted by `id`, and is cut before any
/// panel when the list doesn't fit one frame; `skipped` names the panel
/// folders that offer no panel, sorted by `panel`. `error` is set when the
/// panels couldn't be listed. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Panels {
    pub request: Option<RequestId>,
    pub space: String,
    pub panels: Vec<PanelSummary>,
    pub closed: Vec<ClosedPanel>,
    pub skipped: Vec<SkippedPanel>,
    pub error: Option<String>,
}

/// One panel's current revision, answering a `get_panel` with that `request`.
/// `source` is the revision's full text; `error` is set while `state` is
/// `failed`. `descriptor` and `result` are set only for a validated records
/// panel, whose `source` is then `""`; they are boxed so a `panel` stays no larger than the other
/// messages. A file panel's text may take several: `source` is then one part, and `next` the byte
/// offset of the part after it, left out on the last. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Panel {
    pub request: RequestId,
    pub space: String,
    pub id: String,
    pub revision: u64,
    pub renderer: Renderer,
    pub source: String,
    pub state: PanelState,
    pub error: Option<PanelError>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub descriptor: Option<Box<ResultDescriptor>>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub result: Option<Box<ResultJson>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<u32>,
}

/// A plugin panel's current result, answering a `get_panel_result` with that `request`.
/// `descriptor_hash` is the hash its `panels` entry announced for `descriptor`, and `result` is
/// the envelope object or bare array of records the loader returned, as exact JSON text.
/// `appended` is how many records streamed onto it so far (the next append's `from_seq`) and
/// `lines_dropped` how many stream lines were dropped; both are 0 for a result no stream
/// extends. For a table a stream replaces whole, `appended` is how often it did (the last
/// `panel_result_replace`'s `seq`). `stream` is there for a chart or a table with a stream, and
/// belongs to the same moment as `result` (version 34). It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelResult {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub result_id: u64,
    pub descriptor_hash: String,
    /// The producing kind, independent of the panel's current fill.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub kind_hash: Option<Box<str>>,
    pub descriptor: ResultDescriptor,
    pub result: ResultJson,
    pub appended: u64,
    pub lines_dropped: u64,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub stream: Option<Box<ResultStream>>,
}

/// An exact JSON object span, without decoding into a tree or escaping the text again.
#[derive(Debug, Clone)]
pub struct KindDefinition(Arc<RawValue>);

impl KindDefinition {
    pub fn new(json: String) -> Result<Self, DecodeError> {
        let raw = RawValue::from_string(json).map_err(|e| bad_json(&e))?;
        Self::from_raw(raw).map_err(|detail| DecodeError::BadJson {
            detail: detail.to_owned(),
        })
    }

    pub fn as_str(&self) -> &str {
        self.0.get()
    }

    fn from_raw(raw: Box<RawValue>) -> Result<Self, &'static str> {
        if raw.get().starts_with('{') {
            Ok(Self(raw.into()))
        } else {
            Err("a kind definition must be a JSON object")
        }
    }
}

impl PartialEq for KindDefinition {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || self.as_str() == other.as_str()
    }
}

impl Eq for KindDefinition {}

impl Serialize for KindDefinition {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for KindDefinition {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_raw(Box::<RawValue>::deserialize(deserializer)?)
            .map_err(<D::Error as serde::de::Error>::custom)
    }
}

/// Answers a `get_kind` with the accepted definition for that hash.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Kind {
    pub request: RequestId,
    pub hash: String,
    pub definition: KindDefinition,
}

/// Records streamed onto a plugin panel's result `result_id`, a push with no request. The
/// records are the exact JSON text of an array, and `from_seq` is the count of records appended
/// to that result before them. `lines_dropped` is the stream's running count of dropped lines, as
/// of these records: one that waited can come after a [`PanelStreamState`] with a higher count, so
/// a client keeps the highest it has heard for the result.
///
/// Both optional fields are there for a chart's points and absent for a log (version 34).
/// `kept` is how many records the result holds after this append: a client drops the oldest
/// until that many are left. It is never a position. `updated_ms` is when the newest line behind
/// the records was read, in milliseconds since the epoch. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelResultAppend {
    pub space: String,
    pub panel: String,
    pub result_id: u64,
    pub from_seq: u64,
    pub records: RecordsJson,
    pub lines_dropped: u64,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub kept: Option<u64>,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub updated_ms: Option<u64>,
}

/// The records a stream put in place of all records of the plugin panel's result `result_id`: a
/// table or a category chart (version 34). A push with no request. `seq` counts the
/// replacements of that result from 1; a client takes one only when its `seq` is higher than
/// what it has, and a skipped number is no gap. No records is an empty table. `updated_ms` is
/// when the newest line behind the records was read, in milliseconds since the epoch. It is
/// control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelResultReplace {
    pub space: String,
    pub panel: String,
    pub result_id: u64,
    pub seq: u64,
    pub records: RecordsJson,
    pub updated_ms: u64,
}

/// Where the stream behind a chart's or a table's result `result_id` stands (version 34). A push
/// with no request, sent when one of the three changed. It touches neither the records nor their
/// age. The counts only grow under one result ID, and `live` never turns true again under it. It
/// is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelStreamState {
    pub space: String,
    pub panel: String,
    pub result_id: u64,
    /// As in [`ResultStream`].
    pub live: bool,
    /// The stream's running count of lines that gave no update.
    pub lines_dropped: u64,
    /// As in [`ResultStream`].
    pub points_skipped: u64,
}

/// A plugin panel's execution manifest, answering a `get_execution_manifest` with that `request`.
/// `manifest` is the canonical manifest text and `manifest_hash` its hash; `approved` says whether
/// any approval covers it. `params` are its resolved parameters, `unapproved_settings` the space
/// settings it reads that no approval covers, and `also` the other panels of the space with the
/// same hash, sorted. `every_space` says that approving it counts for every space on this host,
/// for a View of the detail popup only; a placed panel's counts for its space. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExecutionManifest {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub manifest_hash: String,
    pub approved: bool,
    pub manifest: String,
    pub params: Vec<ManifestParam>,
    pub unapproved_settings: Vec<String>,
    pub also: Vec<String>,
    pub every_space: bool,
}

/// The approval is recorded, answering an `approve_panel` with that `request`. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelApproved {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub manifest_hash: String,
}

/// The panel is created and placed, answering a `create_and_place` or an `open_file` with that
/// `request`. `panel` is the panel's ID; after an `open_file` it may be a panel that was there
/// before. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelCreated {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// The project's Markdown files, answering a `list_files` with that `request`. Each path is relative
/// to the project's folder, those in shallower folders first. `truncated` is true when a bound left
/// files out, or may have. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Files {
    pub request: RequestId,
    pub space: String,
    pub files: Vec<String>,
    pub truncated: bool,
}

/// What a file panel's file is at the base commit, answering a `get_file_base` with that
/// `request`. `path` is the file, as the panel's `file` names it. `base` is the name compared with, null when the automatic one couldn't be told, and
/// `commit` the commit, null before the first commit and beside a problem git had. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileBase {
    pub request: RequestId,
    pub path: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub base: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub commit: Option<String>,
    pub result: FileBaseResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatBaseResult")]
pub enum FileBaseResult {
    /// The blob the client named as `known`.
    Same,
    /// A part of the text. `next` is where the part after it starts, for `from`; the last part
    /// has none.
    Text {
        blob: String,
        part: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        next: Option<u32>,
    },
    /// The base has no such file.
    Absent,
    /// The text can't be shown. `code` matches `[a-z][a-z0-9_]{0,63}`, and `message` is for the
    /// user.
    Problem { code: String, message: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum BaseResultTag {
    Same,
    Text,
    Absent,
    Problem,
}

// Flat, as the thread actions are: serde's decoder for a tagged enum keeps the whole object in a
// tree.
#[derive(Deserialize)]
struct FlatBaseResult {
    #[serde(rename = "type")]
    tag: BaseResultTag,
    blob: Option<String>,
    part: Option<String>,
    next: Option<u32>,
    code: Option<String>,
    message: Option<String>,
}

impl TryFrom<FlatBaseResult> for FileBaseResult {
    type Error = &'static str;

    fn try_from(flat: FlatBaseResult) -> Result<FileBaseResult, Self::Error> {
        Ok(match flat.tag {
            BaseResultTag::Same => FileBaseResult::Same,
            BaseResultTag::Text => FileBaseResult::Text {
                blob: flat.blob.ok_or("missing field `blob`")?,
                part: flat.part.ok_or("missing field `part`")?,
                next: flat.next,
            },
            BaseResultTag::Absent => FileBaseResult::Absent,
            BaseResultTag::Problem => FileBaseResult::Problem {
                code: flat.code.ok_or("missing field `code`")?,
                message: flat.message.ok_or("missing field `message`")?,
            },
        })
    }
}

/// The worktrees of a space's repository, answering a `list_worktrees` with that `request`. It is
/// control traffic, as the two answers after it are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktrees {
    pub request: RequestId,
    pub result: WorktreesResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    try_from = "FlatWorktreesResult"
)]
pub enum WorktreesResult {
    /// The space's own first, then the newest first, at most 200. `left_out` counts the others:
    /// older ones, and ones whose folder has a name that can't be sent.
    List {
        worktrees: Vec<Worktree>,
        left_out: u64,
    },
    /// Git couldn't list them. `code` matches `[a-z][a-z0-9_]{0,63}`, and `message` is for the
    /// user.
    Problem { code: String, message: String },
}

/// One worktree of a repository.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    /// Its top folder, as git lists it.
    pub path: String,
    /// `null` when no branch is checked out.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub branch: Option<String>,
    /// `null` before the first commit.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub commit: Option<String>,
    /// When it last changed as far as the daemon knows, in Unix milliseconds: when git last wrote
    /// its index or its `HEAD`, or a later time a `count_worktree` found.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub changed_ms: Option<u64>,
    /// The user locked it against removal.
    pub locked: bool,
    /// The space's folder is in it.
    pub own: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum WorktreesResultTag {
    List,
    Problem,
}

#[derive(Deserialize)]
struct FlatWorktreesResult {
    #[serde(rename = "type")]
    tag: WorktreesResultTag,
    worktrees: Option<Vec<Worktree>>,
    left_out: Option<u64>,
    code: Option<String>,
    message: Option<String>,
}

impl TryFrom<FlatWorktreesResult> for WorktreesResult {
    type Error = &'static str;

    fn try_from(flat: FlatWorktreesResult) -> Result<WorktreesResult, Self::Error> {
        Ok(match flat.tag {
            WorktreesResultTag::List => WorktreesResult::List {
                worktrees: flat.worktrees.ok_or("missing field `worktrees`")?,
                left_out: flat.left_out.ok_or("missing field `left_out`")?,
            },
            WorktreesResultTag::Problem => WorktreesResult::Problem {
                code: flat.code.ok_or("missing field `code`")?,
                message: flat.message.ok_or("missing field `message`")?,
            },
        })
    }
}

/// When a worktree last changed and how many files differ in it, answering a `count_worktree` with that `request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeCount {
    pub request: RequestId,
    pub result: WorktreeCountResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatCountResult")]
pub enum WorktreeCountResult {
    /// `files` is how many a local changes panel would list there, against the base of the space;
    /// `null` when the request didn't ask. `changed_ms` is when a file with uncommitted changes,
    /// the index or `HEAD` was last written, in Unix milliseconds.
    Count {
        files: Option<u64>,
        changed_ms: Option<u64>,
    },
    /// Another request, or the client, stopped it.
    Stopped,
    /// As in `worktrees`.
    Problem { code: String, message: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum CountResultTag {
    Count,
    Stopped,
    Problem,
}

#[derive(Deserialize)]
struct FlatCountResult {
    #[serde(rename = "type")]
    tag: CountResultTag,
    #[serde(default, deserialize_with = "deserialize_present")]
    files: Option<Option<u64>>,
    changed_ms: Option<u64>,
    code: Option<String>,
    message: Option<String>,
}

impl TryFrom<FlatCountResult> for WorktreeCountResult {
    type Error = &'static str;

    fn try_from(flat: FlatCountResult) -> Result<WorktreeCountResult, Self::Error> {
        Ok(match flat.tag {
            CountResultTag::Count => WorktreeCountResult::Count {
                files: flat.files.ok_or("missing field `files`")?,
                changed_ms: flat.changed_ms,
            },
            CountResultTag::Stopped => WorktreeCountResult::Stopped,
            CountResultTag::Problem => WorktreeCountResult::Problem {
                code: flat.code.ok_or("missing field `code`")?,
                message: flat.message.ok_or("missing field `message`")?,
            },
        })
    }
}

/// What became of a `choose_worktree` with that `request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeChosen {
    pub request: RequestId,
    pub result: WorktreeChosenResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "FlatChosenResult")]
pub enum WorktreeChosenResult {
    /// The panel shows it, or is about to.
    Chosen,
    /// The panel shows what it did before. As in `worktrees`.
    Problem { code: String, message: String },
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum ChosenResultTag {
    Chosen,
    Problem,
}

#[derive(Deserialize)]
struct FlatChosenResult {
    #[serde(rename = "type")]
    tag: ChosenResultTag,
    code: Option<String>,
    message: Option<String>,
}

impl TryFrom<FlatChosenResult> for WorktreeChosenResult {
    type Error = &'static str;

    fn try_from(flat: FlatChosenResult) -> Result<WorktreeChosenResult, Self::Error> {
        Ok(match flat.tag {
            ChosenResultTag::Chosen => WorktreeChosenResult::Chosen,
            ChosenResultTag::Problem => WorktreeChosenResult::Problem {
                code: flat.code.ok_or("missing field `code`")?,
                message: flat.message.ok_or("missing field `message`")?,
            },
        })
    }
}

/// The lines a permalink names, answering a `get_snippet` with that `request`. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snippet {
    pub request: RequestId,
    pub result: SnippetResult,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    try_from = "FlatSnippetResult"
)]
pub enum SnippetResult {
    /// The file's lines from `first`, up to the link's `last` one or the file's. `lines` may stop
    /// before `last`.
    Lines {
        first: u32,
        last: u32,
        from: SnippetFrom,
        lines: Vec<String>,
    },
    /// The lines can't be shown. `code` matches `[a-z][a-z0-9_]{0,63}`, and `message` is for the
    /// user. `target` is the plugin whose sources the user has yet to approve.
    Problem {
        code: String,
        message: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        target: Option<PluginTarget>,
    },
}

/// Where a snippet's lines were read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SnippetFrom {
    /// The project's own commits.
    Project,
    /// GitHub, through the host's `gh`.
    Github,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum SnippetResultTag {
    Lines,
    Problem,
}

#[derive(Deserialize)]
struct FlatSnippetResult {
    #[serde(rename = "type")]
    tag: SnippetResultTag,
    first: Option<u32>,
    last: Option<u32>,
    from: Option<SnippetFrom>,
    lines: Option<Vec<String>>,
    code: Option<String>,
    message: Option<String>,
    target: Option<PluginTarget>,
}

impl TryFrom<FlatSnippetResult> for SnippetResult {
    type Error = &'static str;

    fn try_from(flat: FlatSnippetResult) -> Result<SnippetResult, Self::Error> {
        Ok(match flat.tag {
            SnippetResultTag::Lines => SnippetResult::Lines {
                first: flat.first.ok_or("missing field `first`")?,
                last: flat.last.ok_or("missing field `last`")?,
                from: flat.from.ok_or("missing field `from`")?,
                lines: flat.lines.ok_or("missing field `lines`")?,
            },
            SnippetResultTag::Problem => SnippetResult::Problem {
                code: flat.code.ok_or("missing field `code`")?,
                message: flat.message.ok_or("missing field `message`")?,
                target: flat.target,
            },
        })
    }
}

/// The setting is saved, answering a `save_setting` with that `request`. `approved` is false
/// only when the file holds the value but `trust.json` refused its approval. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingSaved {
    pub request: RequestId,
    pub space: String,
    pub key: String,
    pub approved: bool,
}

/// Why the daemon refused a well-formed `set_selection` without changing the held value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionRefusalCode {
    UnknownKey,
    SchemaMismatch,
    SchemaDisagreement,
}

/// A successful or ignored operation reports the value now held (`null` if none).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum SelectionSetOutcome {
    Applied {
        value: SelectionJson,
    },
    Ignored {
        value: SelectionJson,
    },
    Refused {
        code: SelectionRefusalCode,
        message: String,
    },
}

/// The correlated semantic answer to `set_selection`. Operational failures use `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionSet {
    pub request: RequestId,
    pub space: String,
    pub key: String,
    #[serde(flatten)]
    pub outcome: SelectionSetOutcome,
}

impl SelectionSet {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Outcome {
            Applied,
            Ignored,
            Refused,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            key: String,
            outcome: Outcome,
            #[serde(default, deserialize_with = "deserialize_present")]
            value: Option<SelectionJson>,
            #[serde(default, deserialize_with = "deserialize_present")]
            code: Option<SelectionRefusalCode>,
            #[serde(default, deserialize_with = "deserialize_present")]
            message: Option<String>,
        }

        let frame: Frame = parse(text)?;
        validate_selection_key(&frame.key).map_err(|detail| bad_json(&detail))?;
        let outcome = match (frame.outcome, frame.value, frame.code, frame.message) {
            (Outcome::Applied, Some(value), None, None) => SelectionSetOutcome::Applied { value },
            (Outcome::Ignored, Some(value), None, None) => SelectionSetOutcome::Ignored { value },
            (Outcome::Refused, None, Some(code), Some(message)) => {
                SelectionSetOutcome::Refused { code, message }
            }
            _ => return Err(bad_json(&"selection reply fields do not match the outcome")),
        };
        Ok(Self {
            request: frame.request,
            space: frame.space,
            key: frame.key,
            outcome,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailOutcome {
    Opened,
    Pinned,
    Unavailable,
    StaleSource,
    NotReady,
    Busy,
    Superseded,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum DetailRowSelectedOutcome {
    Applied {
        value: SelectionJson,
        detail_outcome: DetailOutcome,
    },
    Ignored {
        value: SelectionJson,
        detail_outcome: DetailOutcome,
    },
    Refused {
        code: SelectionRefusalCode,
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetailRowSelected {
    pub request: RequestId,
    pub space: String,
    pub key: String,
    #[serde(flatten)]
    pub outcome: DetailRowSelectedOutcome,
}

impl DetailRowSelected {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(rename_all = "snake_case")]
        enum Outcome {
            Applied,
            Ignored,
            Refused,
        }
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            key: String,
            outcome: Outcome,
            #[serde(default, deserialize_with = "deserialize_present")]
            value: Option<SelectionJson>,
            #[serde(default, deserialize_with = "deserialize_present")]
            detail_outcome: Option<DetailOutcome>,
            #[serde(default, deserialize_with = "deserialize_present")]
            code: Option<SelectionRefusalCode>,
            #[serde(default, deserialize_with = "deserialize_present")]
            message: Option<String>,
        }
        let frame: Frame = parse(text)?;
        validate_selection_key(&frame.key).map_err(|detail| bad_json(&detail))?;
        let outcome = match (
            frame.outcome,
            frame.value,
            frame.detail_outcome,
            frame.code,
            frame.message,
        ) {
            (Outcome::Applied, Some(value), Some(detail_outcome), None, None) => {
                DetailRowSelectedOutcome::Applied {
                    value,
                    detail_outcome,
                }
            }
            (Outcome::Ignored, Some(value), Some(detail_outcome), None, None) => {
                DetailRowSelectedOutcome::Ignored {
                    value,
                    detail_outcome,
                }
            }
            (Outcome::Refused, None, None, Some(code), Some(message)) => {
                DetailRowSelectedOutcome::Refused { code, message }
            }
            _ => {
                return Err(bad_json(
                    &"detail selection reply fields do not match the outcome",
                ))
            }
        };
        Ok(Self {
            request: frame.request,
            space: frame.space,
            key: frame.key,
            outcome,
        })
    }
}

/// What fills Reviews beside the Local changes panels of the watched space, sent whole after each
/// watch that has any and on each change. Without a `view` or an `error` the space's own folder has
/// none.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChangesReviews {
    pub space: String,
    /// The branch `view` and its result are of; `None` without one (version 27).
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub branch: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub view: Option<crate::panels::DetailModalView>,
    /// `git.reviews` names nothing that could be run, or the folder's changes can't be read.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub error: Option<crate::panels::PanelError>,
    /// Those of the other worktrees that watched panels show, by path (version 27).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub worktrees: Vec<WorktreeReviews>,
}

/// What fills Reviews beside the panels that show the worktree at `worktree`, as the entries of
/// `panels` name it. Exactly one of `view` and `error` is there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorktreeReviews {
    pub worktree: String,
    /// The branch `view` and its result are of; `None` without one.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub branch: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub view: Option<crate::panels::DetailModalView>,
    /// `git.reviews` names nothing that could be run, or the worktree can't have a view now.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub error: Option<crate::panels::PanelError>,
}

/// A complete owner-only snapshot. Empty `views` retires the activation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DetailModalState {
    pub space: String,
    pub activation: RequestId,
    pub views: Vec<crate::panels::DetailModalView>,
}

impl DetailModalState {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        // Keep the ordinary framing cap and reject excess views before reading a fourth.
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Snapshot {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            space: String,
            activation: RequestId,
            #[serde(deserialize_with = "detail_views")]
            views: Vec<crate::panels::DetailModalView>,
        }
        let Snapshot {
            space,
            activation,
            views,
            ..
        } = parse(text)?;
        let message = Self {
            space,
            activation,
            views,
        };
        message.validate().map_err(|detail| bad_json(&detail))?;
        Ok(message)
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        use crate::panels::{detail_handle_parts, DETAIL_TITLE_MAX};
        use crate::results::LATER_PAGES_MAX;
        if self.views.len() > 3 {
            return Err("a detail modal has at most three views");
        }
        let mut serial = None;
        for (index, view) in self.views.iter().enumerate() {
            let Some((id, slot)) = detail_handle_parts(&view.panel) else {
                return Err("invalid detail panel handle");
            };
            if slot != index || serial.is_some_and(|serial| serial != id) {
                return Err("detail views must be in contiguous slot order");
            }
            serial = Some(id);
            if view.title.len() > DETAIL_TITLE_MAX
                || view
                    .error
                    .as_ref()
                    .is_some_and(|e| e.message.len() > MAX_ERROR_DETAIL)
            {
                return Err("detail view text exceeds its limit");
            }
            if let Some(announcement) = &view.plugin.announcement {
                if view.plugin.selection_empty {
                    return Err("a selection-empty panel cannot announce a result");
                }
                if announcement.later_pages.len() > LATER_PAGES_MAX {
                    return Err("later_pages lists more than 64 pages");
                }
            }
        }
        Ok(())
    }
}

fn detail_views<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Vec<crate::panels::DetailModalView>, D::Error> {
    use serde::de::{Error, SeqAccess, Visitor};
    struct Views;
    impl<'de> Visitor<'de> for Views {
        type Value = Vec<crate::panels::DetailModalView>;
        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("at most three detail views")
        }
        fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<Self::Value, A::Error> {
            let mut views = Vec::new();
            for _ in 0..3 {
                let Some(view) = seq.next_element()? else {
                    return Ok(views);
                };
                views.push(view);
            }
            if seq.next_element::<IgnoredAny>()?.is_some() {
                return Err(A::Error::invalid_length(4, &self));
            }
            Ok(views)
        }
    }
    d.deserialize_seq(Views)
}

/// Why the daemon refused a well-formed `request_page` without starting a page run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageRefusalCode {
    NotPaged,
    NotOffered,
    Busy,
    Full,
    NotRunnable,
}

/// How an admitted page run ended, or why the request was refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum PageRequestedOutcome {
    /// The page was kept; pull it with `get_panel_result`.
    Published { result_id: u64 },
    /// The page run failed. `code` matches `[a-z][a-z0-9_]{0,63}`.
    Failed { code: String, message: String },
    /// The run was dropped because its target moved on.
    Superseded,
    Refused {
        code: PageRefusalCode,
        message: String,
    },
}

/// The correlated semantic answer to `request_page`. Operational failures use `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageRequested {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(flatten)]
    pub outcome: PageRequestedOutcome,
}

impl PageRequested {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            panel: String,
            outcome: String,
            #[serde(default, deserialize_with = "deserialize_present")]
            result_id: Option<u64>,
            #[serde(default, deserialize_with = "deserialize_present")]
            code: Option<String>,
            #[serde(default, deserialize_with = "deserialize_present")]
            message: Option<String>,
        }

        let frame: Frame = parse(text)?;
        let mismatch = || bad_json(&"page_requested fields do not match the outcome");
        let outcome = match (
            frame.outcome.as_str(),
            frame.result_id,
            frame.code,
            frame.message,
        ) {
            ("published", Some(result_id), None, None) => {
                PageRequestedOutcome::Published { result_id }
            }
            ("failed", None, Some(code), Some(message)) => {
                PageRequestedOutcome::Failed { code, message }
            }
            ("superseded", None, None, None) => PageRequestedOutcome::Superseded,
            ("refused", None, Some(code), Some(message)) => {
                let code = serde_json::from_value(serde_json::Value::String(code))
                    .map_err(|_| mismatch())?;
                PageRequestedOutcome::Refused { code, message }
            }
            _ => return Err(mismatch()),
        };
        let message = Self {
            request: frame.request,
            space: frame.space,
            panel: frame.panel,
            outcome,
        };
        message.validate().map_err(|detail| bad_json(&detail))?;
        Ok(message)
    }

    /// Checks what the types can't say: a failed run's code is a lowercase identifier.
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        match &self.outcome {
            PageRequestedOutcome::Failed { code, .. } => validate_selection_key(code)
                .map_err(|_| "a failed page's code must match [a-z][a-z0-9_]{0,63}"),
            _ => Ok(()),
        }
    }
}

/// Whether the daemon accepted first-page work, not whether it ran or published.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelRefreshRequestedOutcome {
    Admitted,
    Ignored,
}

impl<'de> Deserialize<'de> for PanelRefreshRequestedOutcome {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "admitted" => Ok(Self::Admitted),
            "ignored" => Ok(Self::Ignored),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["admitted", "ignored"],
            )),
        }
    }
}

/// The correlated answer to `request_panel_refresh`. Operational refusals use `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PanelRefreshRequested {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub outcome: PanelRefreshRequestedOutcome,
}

impl PanelRefreshRequested {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            panel: String,
            outcome: PanelRefreshRequestedOutcome,
        }

        let frame: Frame = parse(text)?;
        Ok(Self {
            request: frame.request,
            space: frame.space,
            panel: frame.panel,
            outcome: frame.outcome,
        })
    }
}

/// A position in the space event ring, not in a terminal attachment.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct EventCursor {
    pub epoch: u64,
    pub seq: u64,
}

/// The correlated receipt for an appended space event.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventEmitted {
    pub request: RequestId,
    pub space: String,
    pub cursor: EventCursor,
}

impl EventEmitted {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame<'a> {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            #[serde(borrow)]
            cursor: &'a RawValue,
        }

        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct CursorFields {
            epoch: u64,
            seq: u64,
        }

        let frame: Frame<'_> = parse(text)?;
        let cursor = frame.cursor.get();
        // Serde's derived struct decoder also accepts positional arrays.
        if !cursor.starts_with('{') {
            return Err(bad_json(&"event cursor is not a JSON object"));
        }
        let CursorFields { epoch, seq } = parse(cursor)?;
        Ok(Self {
            request: frame.request,
            space: frame.space,
            cursor: EventCursor { epoch, seq },
        })
    }
}

/// The binding change that cleared a previously held value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionClearReason {
    NoSetter,
    SchemaChanged,
    SchemaDisagreement,
}

/// A push to the connection whose value was cleared, not a reply to a request.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SelectionCleared {
    pub space: String,
    pub key: String,
    pub reason: SelectionClearReason,
}

impl SelectionCleared {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            space: String,
            key: String,
            reason: SelectionClearReason,
        }

        let frame: Frame = parse(text)?;
        validate_selection_key(&frame.key).map_err(|detail| bad_json(&detail))?;
        Ok(Self {
            space: frame.space,
            key: frame.key,
            reason: frame.reason,
        })
    }
}

/// The panel is closed, answering a `close_panel` with that `request`. It is
/// control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelClosed {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// The panel is kept in the project, answering a `pin_panel` with that
/// `request`. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelPinned {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// The panel is shown again, answering a `reopen_panel` with that `request`.
/// It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelReopened {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// The terminal's program was ended, answering an `end_terminal` with that
/// `request`. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalEnded {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
}

/// What became of a `send_prompt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptOutcome {
    /// The prompt was typed and submitted.
    Sent,
    /// The agent is waiting on something; nothing was typed.
    Held,
    /// The prompt was typed, and the agent didn't start on it: it may not have been submitted.
    Unsubmitted,
}

/// The prompt was handled, answering a `send_prompt` with that `request`. It
/// is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PromptSent {
    pub request: RequestId,
    pub outcome: PromptOutcome,
}

/// The image was written beside the terminal, answering a `paste_image` with
/// that `request`. `path` is where the terminal's host put it. It is control
/// traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImagePasted {
    pub request: RequestId,
    pub path: String,
}

/// The subscription is ended, answering an `end_subscription` with that
/// `request` and naming the terminal or session as it did (version 24).
/// `ended` is false when it had none. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SubscriptionEnded {
    pub request: RequestId,
    pub space: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub terminal: Option<TermId>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub session: Option<String>,
    pub ended: bool,
}

/// The terminal was removed, answering a `remove_terminal` with that
/// `request`. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRemoved {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
}

/// The terminal's name was set or taken away, answering a `rename_terminal`
/// with that `request` (version 33). The host's list brings the name it has
/// now. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TerminalRenamed {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
}

/// The MCP channel is open, answering an `mcp_open` with that `request`.
/// `space` is the space the caller's panels go to. It is control traffic.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOpened {
    pub request: RequestId,
    pub space: String,
}

/// Whether the backend reproduced the screen exactly.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Fidelity {
    Exact,
    Inexact,
}

/// Why an attachment closed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CloseReason {
    Detached,
    Exited,
}

/// Opens every epoch; its cursor carries the new epoch. `ordered_resizes`
/// sits here because it can change when a backend pair is rebuilt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Started {
    pub cursor: Cursor,
    pub backend_generation: BackendGeneration,
    pub cols: u16,
    pub rows: u16,
    pub fidelity: Fidelity,
    pub ordered_resizes: bool,
}

/// Terminal output: frame kind 2, never JSON. Each frame is its own event with
/// its own `seq`; nothing reassembles split output.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Data {
    pub cursor: Cursor,
    pub bytes: Vec<u8>,
}

impl Data {
    /// Cuts `bytes` into events of at most [`MAX_DATA_CHUNK`] bytes, keeping
    /// `first`'s attachment and epoch. Seqs run `first.seq`, `+1`, `+2`, and
    /// so on. Empty input gives no events and uses no seq.
    pub fn split(first: Cursor, bytes: &[u8]) -> Result<Vec<Data>, EncodeError> {
        let mut events = Vec::with_capacity(bytes.len().div_ceil(MAX_DATA_CHUNK));
        let mut seq = first.seq.0;
        for (index, chunk) in bytes.chunks(MAX_DATA_CHUNK).enumerate() {
            if index > 0 {
                seq = seq.checked_add(1).ok_or(EncodeError::SeqOverflow)?;
            }
            events.push(Data {
                cursor: Cursor {
                    seq: Seq(seq),
                    ..first
                },
                bytes: chunk.to_vec(),
            });
        }
        Ok(events)
    }
}

/// The terminal's size changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resized {
    pub cursor: Cursor,
    pub cols: u16,
    pub rows: u16,
}

/// Display facts changed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Facts {
    pub cursor: Cursor,
    pub display: Display,
}

/// The terminal's state was resynchronised.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resynced {
    pub cursor: Cursor,
}

/// The attachment ended: the final event of its stream.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Closed {
    pub cursor: Cursor,
    pub reason: CloseReason,
}

/// The backend lost the terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lost {
    pub cursor: Cursor,
}

/// Every message a daemon sends. `Data` and `PageData` are binary frames; the rest are JSON
/// control frames tagged by `type`.
///
/// There is no `Deserialize`: [`WireMessage::decode`](crate::WireMessage::decode)
/// decodes each struct directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DaemonMessage {
    Welcome(Welcome),
    Attached(Attached),
    Resumed(Resumed),
    Gap(Gap),
    Ownership(Ownership),
    Error(ErrorMessage),
    Terminals(Terminals),
    Layout(Layout),
    Templates(Templates),
    Spawned(Spawned),
    SpaceManagementResult(SpaceManagementResult),
    PluginManagementResult(PluginManagementResult),
    Panels(Panels),
    Panel(Panel),
    PanelResult(PanelResult),
    Kind(Kind),
    PanelResultAppend(PanelResultAppend),
    PanelResultReplace(PanelResultReplace),
    PanelStreamState(PanelStreamState),
    ExecutionManifest(ExecutionManifest),
    PanelApproved(PanelApproved),
    PanelCreated(PanelCreated),
    Files(Files),
    FileBase(FileBase),
    Snippet(Snippet),
    Worktrees(Worktrees),
    WorktreeCount(WorktreeCount),
    WorktreeChosen(WorktreeChosen),
    SettingSaved(SettingSaved),
    SelectionSet(SelectionSet),
    DetailRowSelected(DetailRowSelected),
    DetailModalState(DetailModalState),
    ChangesReviews(Box<ChangesReviews>),
    SelectionCleared(SelectionCleared),
    PageRequested(PageRequested),
    PanelRefreshRequested(PanelRefreshRequested),
    EventEmitted(EventEmitted),
    SpacePlugins(SpacePlugins),
    PanelClosed(PanelClosed),
    PanelPinned(PanelPinned),
    PanelReopened(PanelReopened),
    TerminalEnded(TerminalEnded),
    TerminalRemoved(TerminalRemoved),
    TerminalRenamed(TerminalRenamed),
    PromptSent(PromptSent),
    PanelThreadDone(PanelThreadDone),
    PanelThread(PanelThreadPush),
    Tracker(Tracker),
    Questions(Questions),
    ItemSet(ItemSet),
    QuestionAnswered(QuestionAnswered),
    PageFiles(PageFiles),
    PageProblem(PageProblem),
    PageApproved(PageApproved),
    PageRevoked(PageRevoked),
    PageDataSaved(PageDataSaved),
    PageDataArrived(PageDataArrived),
    PageChanged(PageChanged),
    DrivePage(Box<DrivePage>),
    StopPageDrive(StopPageDrive),
    PageAgentGone(PageAgentGone),
    PagePartArrived(PagePartArrived),
    AppUrls(AppUrls),
    AppUrlsSaved(AppUrlsSaved),
    AppUrlApproved(AppUrlApproved),
    ForwardStarted(ForwardStarted),
    ForwardEnded(ForwardEnded),
    StreamOpened(StreamOpened),
    StreamRoom(StreamRoom),
    StreamsArrived(StreamsArrived),
    StreamEnd(StreamEnd),
    StreamClosed(StreamClosed),
    ImagePasted(ImagePasted),
    SubscriptionEnded(SubscriptionEnded),
    McpOpened(McpOpened),
    /// One JSON-RPC message from the daemon's MCP server.
    Mcp(Mcp),
    Started(Started),
    #[serde(skip)]
    PageData(PageData),
    #[serde(skip)]
    StreamData(StreamData),
    #[serde(skip)]
    Data(Data),
    Resized(Resized),
    Facts(Facts),
    Resynced(Resynced),
    Closed(Closed),
    Lost(Lost),
}

impl DaemonMessage {
    /// The JSON `type` tag, or `"data"` / `"page_data"` for the binary messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Welcome(_) => "welcome",
            Self::Attached(_) => "attached",
            Self::Resumed(_) => "resumed",
            Self::Gap(_) => "gap",
            Self::Ownership(_) => "ownership",
            Self::Error(_) => "error",
            Self::Terminals(_) => "terminals",
            Self::Layout(_) => "layout",
            Self::Templates(_) => "templates",
            Self::Spawned(_) => "spawned",
            Self::SpaceManagementResult(_) => "space_management_result",
            Self::PluginManagementResult(_) => "plugin_management_result",
            Self::Panels(_) => "panels",
            Self::Panel(_) => "panel",
            Self::PanelResult(_) => "panel_result",
            Self::Kind(_) => "kind",
            Self::PanelResultAppend(_) => "panel_result_append",
            Self::PanelResultReplace(_) => "panel_result_replace",
            Self::PanelStreamState(_) => "panel_stream_state",
            Self::ExecutionManifest(_) => "execution_manifest",
            Self::PanelApproved(_) => "panel_approved",
            Self::PanelCreated(_) => "panel_created",
            Self::Files(_) => "files",
            Self::FileBase(_) => "file_base",
            Self::Snippet(_) => "snippet",
            Self::Worktrees(_) => "worktrees",
            Self::WorktreeCount(_) => "worktree_count",
            Self::WorktreeChosen(_) => "worktree_chosen",
            Self::SettingSaved(_) => "setting_saved",
            Self::SelectionSet(_) => "selection_set",
            Self::DetailRowSelected(_) => "detail_row_selected",
            Self::DetailModalState(_) => "detail_modal_state",
            Self::ChangesReviews(_) => "changes_reviews",
            Self::SelectionCleared(_) => "selection_cleared",
            Self::PageRequested(_) => "page_requested",
            Self::PanelRefreshRequested(_) => "panel_refresh_requested",
            Self::EventEmitted(_) => "event_emitted",
            Self::SpacePlugins(_) => "space_plugins",
            Self::PanelClosed(_) => "panel_closed",
            Self::PanelPinned(_) => "panel_pinned",
            Self::PanelReopened(_) => "panel_reopened",
            Self::TerminalEnded(_) => "terminal_ended",
            Self::TerminalRemoved(_) => "terminal_removed",
            Self::TerminalRenamed(_) => "terminal_renamed",
            Self::PromptSent(_) => "prompt_sent",
            Self::PanelThreadDone(_) => "panel_thread_done",
            Self::PanelThread(_) => "panel_thread",
            Self::Tracker(_) => "tracker",
            Self::Questions(_) => "questions",
            Self::ItemSet(_) => "item_set",
            Self::QuestionAnswered(_) => "question_answered",
            Self::PageFiles(_) => "page_files",
            Self::PageProblem(_) => "page_problem",
            Self::PageApproved(_) => "page_approved",
            Self::PageRevoked(_) => "page_revoked",
            Self::PageDataSaved(_) => "page_data_saved",
            Self::PageDataArrived(_) => "page_data_arrived",
            Self::PageChanged(_) => "page_changed",
            Self::DrivePage(_) => "drive_page",
            Self::StopPageDrive(_) => "stop_page_drive",
            Self::PageAgentGone(_) => "page_agent_gone",
            Self::PagePartArrived(_) => "page_part_arrived",
            Self::AppUrls(_) => "app_urls",
            Self::AppUrlsSaved(_) => "app_urls_saved",
            Self::AppUrlApproved(_) => "app_url_approved",
            Self::ForwardStarted(_) => "forward_started",
            Self::ForwardEnded(_) => "forward_ended",
            Self::StreamOpened(_) => "stream_opened",
            Self::StreamRoom(_) => "stream_room",
            Self::StreamsArrived(_) => "streams_arrived",
            Self::StreamEnd(_) => "stream_end",
            Self::StreamClosed(_) => "stream_closed",
            Self::StreamData(_) => "stream_data",
            Self::PageData(_) => "page_data",
            Self::ImagePasted(_) => "image_pasted",
            Self::SubscriptionEnded(_) => "subscription_ended",
            Self::McpOpened(_) => "mcp_opened",
            Self::Mcp(_) => "mcp",
            Self::Started(_) => "started",
            Self::Data(_) => "data",
            Self::Resized(_) => "resized",
            Self::Facts(_) => "facts",
            Self::Resynced(_) => "resynced",
            Self::Closed(_) => "closed",
            Self::Lost(_) => "lost",
        }
    }

    /// The cursor of an attachment event: `Some` for `started`, data,
    /// `resized`, `facts`, `resynced`, `closed` and `lost`, and `None` for
    /// every other message.
    ///
    /// A `gap` has no cursor, including the in-order one that ends a stream.
    /// To tell stream messages from control traffic, use
    /// [`stream_attachment`](Self::stream_attachment).
    pub fn cursor(&self) -> Option<Cursor> {
        match self {
            Self::Started(m) => Some(m.cursor),
            Self::Data(m) => Some(m.cursor),
            Self::Resized(m) => Some(m.cursor),
            Self::Facts(m) => Some(m.cursor),
            Self::Resynced(m) => Some(m.cursor),
            Self::Closed(m) => Some(m.cursor),
            Self::Lost(m) => Some(m.cursor),
            _ => None,
        }
    }

    /// The attachment whose ordered stream carries this message, or `None` for
    /// control traffic.
    ///
    /// The stream is an attachment's seven events, in cursor order, plus the
    /// in-order `gap { request: None }` after the last of them. Control
    /// traffic (`welcome`, `attached`, `resumed`, a `gap` answering a resume,
    /// `ownership`, `error`, `terminals`, `layout`, `templates`, `spawned`, `space_management_result`, `plugin_management_result`,
    /// `panels`, `panel`, `panel_result`, `panel_result_append`, `panel_result_replace`, `panel_stream_state`, `execution_manifest`, `panel_approved`,
    /// `panel_created`, `files`, `setting_saved`, `selection_set`, `selection_cleared`, `event_emitted`, `space_plugins`,
    /// `panel_closed`, `panel_pinned`, `panel_reopened`, `terminal_ended`, `terminal_removed`, `terminal_renamed`,
    /// `prompt_sent`, `page_files`, `page_problem`, `page_data`, `page_approved`, `page_revoked`, `page_changed`, `drive_page`, `stop_page_drive`, `page_agent_gone`, `page_part_arrived`, `app_urls`, the answers
    /// about them, every message of a forwarded stream, `image_pasted`, `subscription_ended`, `mcp_opened` and `mcp`) is queued ahead
    /// of output.
    pub fn stream_attachment(&self) -> Option<AttachmentId> {
        match self {
            Self::Gap(gap) if gap.request.is_none() => Some(gap.attachment),
            _ => self.cursor().map(|cursor| cursor.attachment),
        }
    }
}

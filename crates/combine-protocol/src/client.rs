//! Client-to-daemon messages.

use std::fmt;

use serde::de::{IgnoredAny, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::app_urls::{
    ApproveAppUrl, OpenStream, SaveAppUrls, StartForward, StopForward, StreamClosed, StreamData,
    StreamEnd, StreamRoom, StreamsArrived,
};
use crate::codec::{bad_json, deserialize_present, parse};
use crate::display::Display;
use crate::error::DecodeError;
use crate::ids::{AttachmentId, Cursor, Epoch, OwnershipGeneration, RequestId, TermId};
use crate::layout::LayoutOp;
use crate::mcp::{Mcp, McpCaller};
use crate::page_drives::{AppUsed, PageDriven, PagePart};
use crate::page_store::{LoadPageData, PageDataPart, SavePageData};
use crate::pages::{AllowPageChanges, ApprovePage, PageVersion, ReadPageFile, RevokePage};
use crate::panels::{PanelError, RenderStatus};
use crate::plugin_management::PluginManagement;
use crate::plugins::{CreateParams, ScalarValue};
use crate::space_management::SpaceManagement;
use crate::spawn::SpawnSource;
use crate::threads::{PanelThreadAction, SavePanelDraft, SendPanelRequest};
use crate::tracker::{ActOnItem, AnswerQuestion};

/// The client's first frame. See the handshake in [`crate::client_handshake`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Hello {
    pub protocol_version: u32,
}

/// The attach options on the wire.
///
/// These are the backend trait's `AttachOptions` without `resumed`, which the
/// separate [`Resume`] request replaces. They have their own name because the
/// daemon, which converts one into the other, would otherwise hold two types
/// called `AttachOptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AttachRequestOptions {
    pub cols: u16,
    pub rows: u16,
    pub display: Display,
    pub observe: bool,
    pub history: u32,
}

/// A fresh attach. The daemon answers `attached` (before the attachment's first
/// `started`) or an `error` naming this request.
///
/// `instance` is the backend instance the client expects `terminal` to belong to: a pinned
/// panel names one, and the daemon refuses with `backend_mismatch` when its own differs. It is
/// absent (and not serialized) for a panel that follows the active terminal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Attach {
    pub request: RequestId,
    pub terminal: TermId,
    pub options: AttachRequestOptions,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

/// Resumes an attachment from the last *applied* event. The daemon answers
/// `resumed` before the first replayed event, or `gap` carrying this request
/// when it cannot serve the resume exactly.
///
/// `instance` is as for [`Attach`]: a mismatch gets `backend_mismatch` before the attachment
/// is looked up.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resume {
    pub request: RequestId,
    pub cursor: Cursor,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
}

/// Detaches. The daemon answers with the attachment's final `closed` event
/// with reason `detached`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Detach {
    pub attachment: AttachmentId,
}

/// Acknowledges the last applied event. This is the client's only
/// flow-control signal; no credit message crosses the wire.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ack {
    pub cursor: Cursor,
}

/// Resizes the terminal. A stale `ownership_generation` gets an `error` with
/// code `stale_generation`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Resize {
    pub attachment: AttachmentId,
    pub cols: u16,
    pub rows: u16,
    pub ownership_generation: OwnershipGeneration,
}

/// Reports that the attachment's panel has focus.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Focus {
    pub attachment: AttachmentId,
}

/// Replaces the attachment's display facts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SetDisplay {
    pub attachment: AttachmentId,
    pub display: Display,
}

/// Asks for input ownership without typing. Typed input from a non-owner is
/// itself the request.
///
/// With `if_vacant: None` (a manual "Take input") the daemon grants it whoever owns the
/// terminal. With `if_vacant: Some(generation)` (a panel claiming a terminal it saw with no
/// owner) the daemon grants it only if the terminal still has no owner and its ownership
/// generation is still `generation`; otherwise the request does nothing, with no error.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RequestOwnership {
    pub attachment: AttachmentId,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub if_vacant: Option<OwnershipGeneration>,
}

/// Subscribes the connection to the host's terminals and spaces. The daemon
/// answers `terminals` carrying this `request`, then pushes a fresh snapshot
/// after each change. Asking again re-answers; there is no unwatch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchTerminals {
    pub request: RequestId,
}

/// Subscribes the connection to one space's layout. The daemon answers
/// `layout` carrying this `request` once it has read the file, then pushes the
/// newest layout after each change. A connection watches one space at most:
/// watching another replaces the first. An unknown `space` gets
/// `unknown_space`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WatchLayout {
    pub request: RequestId,
    pub space: String,
}

/// Stops the layout watch. It has no `request` and gets no reply.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct UnwatchLayout {}

/// Changes the watched space's layout. The batch holds 1 to 32 ops and applies
/// whole or not at all. A `base_layout_revision` that isn't the current one
/// gets `stale_layout`; an op the layout can't take gets `invalid_request`.
/// The daemon answers `layout` carrying this `request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MutateLayout {
    pub request: RequestId,
    pub space: String,
    pub base_layout_revision: u64,
    pub ops: Vec<LayoutOp>,
}

/// Asks for the terminal templates of a space's panels. The daemon answers
/// `templates` carrying this `request`. An unknown `space` gets
/// `unknown_space`, and a connection that already has 4 `list_templates` and
/// `spawn_terminal` requests unanswered gets `invalid_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListTemplates {
    pub request: RequestId,
    pub space: String,
}

/// Starts a terminal in a space. The daemon answers `spawned` carrying this
/// `request`, or an `error` with `unknown_space`, `unknown_template`,
/// `template_changed`, `cwd_refused`, `spawn_failed`, or `invalid_request`
/// (4 requests already unanswered, or a template's panel ID that isn't
/// valid).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpawnTerminal {
    pub request: RequestId,
    pub space: String,
    pub source: SpawnSource,
}

/// Asks for one panel of a space, with its source. The daemon answers `panel`
/// carrying this `request`, or an `error` with `unknown_space`,
/// `unknown_panel` or `invalid_request`. `from` asks for a later part of a file panel's text, and
/// is ignored for any other panel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetPanel {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<PanelPart>,
}

/// Where a part of a file panel's text starts: the revision being read and the byte `offset` its
/// last part gave as `next`. The answer is the first part of the current revision when that is
/// another one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelPart {
    pub revision: u64,
    pub offset: u32,
}

/// Asks for the current result of a plugin panel. `result_id` is the one the panel's `panels`
/// entry announced. The daemon answers `panel_result` carrying this `request`, or an `error`
/// with `unknown_space`, `unknown_panel`, `invalid_request` (4 result requests already
/// unanswered, a space the connection doesn't watch, or a panel that isn't a plugin panel),
/// `result_gone` (that result is no longer the panel's current one) or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetPanelResult {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub result_id: u64,
}

/// Asks for an exact definition available in the connection's watched space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetKind {
    pub request: RequestId,
    pub hash: String,
}

/// Asks for the execution manifest of a plugin panel: what approving it would approve. The daemon
/// answers `execution_manifest` carrying this `request`, or an `error` with `unknown_space`,
/// `unknown_panel`, `invalid_request` (a space the connection doesn't watch, a panel that runs no
/// code, or one with no manifest yet) or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetExecutionManifest {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// Approves a plugin panel's execution manifest as the user. `manifest_hash` is the one the
/// `execution_manifest` showed: the daemon refuses with `manifest_changed` when the panel's
/// current manifest has another. The daemon answers `panel_approved` carrying this `request`
/// once the approval is recorded, or an `error` with `unknown_space`, `unknown_panel`,
/// `invalid_request` (4 approvals already waiting, a hash that isn't 64 lowercase hex digits, a
/// panel that runs no code, or one with no manifest yet), `manifest_changed` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovePanel {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub manifest_hash: String,
}

/// Creates a persistent plugin panel for the user and places it in the layout. `plugin` is
/// `<plugin>@<major>/<panel type>`; `params` holds at most 32 scalars, `{}` for none. `title` and
/// `tile` are required and may be `null`: `tile` is the placement hint, and the panel goes in the
/// first tile when it is gone. The daemon answers `panel_created` carrying this `request` once
/// the create's file work has ended, or an `error` with `invalid_request` (a malformed plugin
/// reference, parameter name or tile ID, a space the connection doesn't watch, a plugin or
/// parameter problem, or a title the store refuses), `unknown_space` or `panel_limit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreateAndPlace {
    pub request: RequestId,
    pub space: String,
    pub plugin: String,
    pub params: CreateParams,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub title: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub tile: Option<String>,
}

/// Opens a Markdown file of the project in a panel and places the panel. `path` is relative to the
/// project's folder, or absolute and under it. A file has at most one open panel: when it has one
/// already, that panel is the answer, and one that is in a tile stays there. `tile` is required and
/// may be `null`; it is the placement hint, as in `create_and_place`. The file needn't exist yet.
/// The daemon answers `panel_created` carrying this `request`, or an `error` with
/// `invalid_request` (a path a panel can't show, a malformed tile ID, a space the connection
/// doesn't watch, a panel that couldn't be written, or one closed or changed meanwhile),
/// `unknown_space` or `panel_limit`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OpenFile {
    pub request: RequestId,
    pub space: String,
    pub path: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub tile: Option<String>,
}

/// Asks for the project's Markdown files, for a person to choose from. The daemon answers `files`
/// carrying this `request`, or an `error` with `invalid_request` (a space the connection doesn't
/// watch, a listing of this connection still running, or a project folder that can't be read) or
/// `unknown_space`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListFiles {
    pub request: RequestId,
    pub space: String,
}

/// Asks for the text a file panel's file has at the base commit its space compares with
/// (`git.base`). `known` is a blob the client has: the answer is then `same` if it is still that
/// one. `from` asks for a later part of a text, and `known` is then ignored. The daemon answers
/// `file_base` carrying this `request`, or an `error` with `unknown_space`, `unknown_panel` or
/// `invalid_request` (a space the connection doesn't watch, a panel that is closed or shows no
/// project file, 4 of these requests unanswered, or a `from` that is no place in the text).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetFileBase {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub known: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<BasePart>,
}

/// Where a part of a text at the base starts: the blob being read and the byte `offset` its last
/// part gave as `next`. The answer is the first part of the current blob when that is another one.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BasePart {
    pub blob: String,
    pub offset: u32,
}

/// Asks for the lines a permalink in a Markdown panel names. `url` is the link as the panel draws
/// it, and the panel's text must hold it. The daemon answers `snippet` carrying this `request`,
/// or an `error` with `unknown_space`, `unknown_panel` or `invalid_request` (a space the
/// connection doesn't watch, a panel that is closed, draws no Markdown or doesn't hold the link,
/// a `url` that is no permalink, or 16 of these requests unanswered).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GetSnippet {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub url: String,
}

/// Asks for the worktrees of the space's git repository, for the user to choose what a local
/// changes panel shows. The daemon answers `worktrees` carrying this `request`, or an `error` with
/// `unknown_space` or `invalid_request` (a space the connection doesn't watch, or 8 of these and
/// `choose_worktree` requests unanswered).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ListWorktrees {
    pub request: RequestId,
    pub space: String,
}

/// Asks when the worktree at `path` last changed and, with `files`, how many files differ there,
/// for the local changes panel `panel`, which has one such request at a time: another one stops
/// the one unanswered, which is answered `stopped`. A `null` `path` only stops it, and is answered `stopped` too. The daemon answers
/// `worktree_count` carrying this `request`, or an `error` with `unknown_space`, `unknown_panel`
/// or `invalid_request` (a space the connection doesn't watch, a panel that is closed or shows no
/// local changes, or a connection counting for 4 other panels).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountWorktree {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub path: Option<String>,
    /// Without it only the time is looked up, in less than half the time.
    pub files: bool,
}

/// Makes the local changes panel `panel` show the worktree at `path`, or the space's folder for
/// `null`. The choice is the `worktree` of the panel's `panel.json`, and git must list the
/// worktree when it is made. The daemon answers `worktree_chosen` carrying this `request` once the
/// file is written, or an `error` as for `count_worktree`, or with `read_only` or `internal`. A
/// connection may have 8 of these and `list_worktrees` unanswered.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChooseWorktree {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub path: Option<String>,
}

/// Saves one space setting, compare before replace. `expected` is the value the client showed
/// for `key`, or `null` when the key was absent: the daemon refuses with `setting_conflict` when
/// the file holds another. The daemon answers `setting_saved` carrying this `request` once the
/// file is written and the value is approved, or an `error` with `invalid_request` (4 saves
/// already waiting, a key that isn't `<namespace>.<name>`, a reserved key, a string value over
/// 4096 bytes, a space the connection doesn't watch, or a settings file that is unusable or would
/// pass its limits), `unknown_space`, `setting_conflict`, `read_only` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveSetting {
    pub request: RequestId,
    pub space: String,
    pub key: String,
    pub value: ScalarValue,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub expected: Option<ScalarValue>,
}

/// One selection value as exact JSON text, including `null` for a clear or an empty slot.
#[derive(Debug, Clone)]
pub struct SelectionJson(Box<RawValue>);

impl SelectionJson {
    pub fn new(json: String) -> Result<Self, DecodeError> {
        let raw = RawValue::from_string(json).map_err(|e| bad_json(&e))?;
        Self::from_raw(raw).map_err(|e| bad_json(&e))
    }

    pub fn as_str(&self) -> &str {
        self.0.get()
    }

    pub fn is_null(&self) -> bool {
        self.as_str() == "null"
    }

    fn from_raw(raw: Box<RawValue>) -> serde_json::Result<Self> {
        // RawValue alone skips serde_json's recursion and numeric checks.
        serde_json::from_str::<CheckedSelectionJson>(raw.get())?;
        Ok(Self(raw))
    }
}

impl PartialEq for SelectionJson {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for SelectionJson {}

impl Serialize for SelectionJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for SelectionJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        Self::from_raw(Box::<RawValue>::deserialize(deserializer)?)
            .map_err(serde::de::Error::custom)
    }
}

// Walk without allocating a JSON tree; let serde_json check strings, numbers and nesting.
struct CheckedSelectionJson;

impl<'de> Deserialize<'de> for CheckedSelectionJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        deserializer.deserialize_any(Self)
    }
}

impl<'de> Visitor<'de> for CheckedSelectionJson {
    type Value = Self;

    fn expecting(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("a JSON value")
    }

    fn visit_unit<E>(self) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_bool<E>(self, _: bool) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_i64<E>(self, _: i64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_u64<E>(self, _: u64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_f64<E>(self, _: f64) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_str<E>(self, _: &str) -> Result<Self, E> {
        Ok(self)
    }

    fn visit_seq<A: SeqAccess<'de>>(self, mut items: A) -> Result<Self, A::Error> {
        while items.next_element::<Self>()?.is_some() {}
        Ok(self)
    }

    fn visit_map<A: MapAccess<'de>>(self, mut entries: A) -> Result<Self, A::Error> {
        while entries.next_entry::<IgnoredAny, Self>()?.is_some() {}
        Ok(self)
    }
}

pub(crate) fn validate_selection_key(key: &str) -> Result<(), &'static str> {
    if key.len() <= 64
        && key.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && key
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        Ok(())
    } else {
        Err("a selection key must match [a-z][a-z0-9_]{0,63}")
    }
}

/// Asks for the page after the one the client last drew, by the `next_cursor` of that page.
/// The daemon answers `page_requested` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestPage {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub cursor: String,
}

impl RequestPage {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            panel: String,
            cursor: String,
        }

        let Frame {
            _type: _,
            request,
            space,
            panel,
            cursor,
        } = parse(text)?;
        Ok(Self {
            request,
            space,
            panel,
            cursor,
        })
    }
}

/// The source of a refresh action on a drawn View.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelRefreshProvenance {
    Automatic,
    Gesture,
}

impl<'de> Deserialize<'de> for PanelRefreshProvenance {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        match String::deserialize(deserializer)?.as_str() {
            "automatic" => Ok(Self::Automatic),
            "gesture" => Ok(Self::Gesture),
            other => Err(serde::de::Error::unknown_variant(
                other,
                &["automatic", "gesture"],
            )),
        }
    }
}

/// Asks to refresh the first page currently drawn by the client. Forward the draw's
/// `target_generation` when announced. The daemon chooses the target: a client target
/// requires its exact current generation, while a shared target also accepts omission.
/// The daemon answers at admission, not when the loader finishes.
///
/// With no `result_id` (protocol 23), it asks to retry a panel the client holds no result
/// for, such as one whose first run failed: only a `gesture`, whose `target_generation` is the
/// `failed_generation` the panel was shown with. A placed panel's retry also names the
/// `revision` it was shown failing; a private handle, which names one target for its life,
/// names none. A named draw carries no `revision`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RequestPanelRefresh {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result_id: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub revision: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_generation: Option<u64>,
    pub provenance: PanelRefreshProvenance,
}

impl RequestPanelRefresh {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            panel: String,
            #[serde(default, deserialize_with = "deserialize_present")]
            result_id: Option<u64>,
            #[serde(default, deserialize_with = "deserialize_present")]
            revision: Option<u64>,
            #[serde(default, deserialize_with = "deserialize_present")]
            target_generation: Option<u64>,
            provenance: PanelRefreshProvenance,
        }

        let frame: Frame = parse(text)?;
        let message = Self {
            request: frame.request,
            space: frame.space,
            panel: frame.panel,
            result_id: frame.result_id,
            revision: frame.revision,
            target_generation: frame.target_generation,
            provenance: frame.provenance,
        };
        message.validate().map_err(|detail| bad_json(&detail))?;
        Ok(message)
    }

    /// A refresh that names no drawn result is a retry: a gesture naming the failed run's
    /// target generation. Only a retry names a revision.
    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.result_id.is_some() {
            if self.revision.is_some() {
                return Err("a refresh with result_id can't carry revision");
            }
            return Ok(());
        }
        if self.target_generation.is_none() {
            return Err("a refresh without result_id must name the failed target_generation");
        }
        if self.provenance != PanelRefreshProvenance::Gesture {
            return Err("a refresh without result_id must be a gesture");
        }
        Ok(())
    }
}

/// Maximum raw JSON bytes in an `emit_event` payload.
pub const MAX_EVENT_PAYLOAD_BYTES: usize = 16_384;

const EVENT_PAYLOAD_TOO_LARGE: &str = "event payload exceeds 16384 bytes";

/// Syntactically valid, unparsed event payload. Object shape and schema are checked at admission.
#[derive(Clone)]
pub struct EventPayload(Option<Box<RawValue>>);

impl EventPayload {
    /// Builds an outgoing payload from one JSON value, discarding whitespace outside the value.
    pub fn new(json: &str) -> Result<Self, DecodeError> {
        let payload = Self::from_raw(parse(json)?);
        if payload.0.is_none() {
            return Err(bad_json(&EVENT_PAYLOAD_TOO_LARGE));
        }
        Ok(payload)
    }

    /// The exact JSON value span, or `None` when the incoming span exceeded the byte limit.
    pub fn as_str(&self) -> Option<&str> {
        self.0.as_deref().map(RawValue::get)
    }

    fn from_raw(raw: &RawValue) -> Self {
        Self((raw.get().len() <= MAX_EVENT_PAYLOAD_BYTES).then(|| raw.to_owned()))
    }
}

impl fmt::Debug for EventPayload {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.as_str() {
            Some(raw) => write!(f, "EventPayload({} bytes)", raw.len()),
            None => f.write_str("EventPayload(over limit)"),
        }
    }
}

impl PartialEq for EventPayload {
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for EventPayload {}

impl Serialize for EventPayload {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0
            .as_deref()
            .ok_or_else(|| serde::ser::Error::custom(EVENT_PAYLOAD_TOO_LARGE))?
            .serialize(serializer)
    }
}

/// Asks to emit an event from a displayed panel result. Operational refusals use `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EmitEvent {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub result_id: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub target_generation: Option<u64>,
    pub topic: String,
    pub payload: EventPayload,
}

impl EmitEvent {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame<'a> {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            panel: String,
            result_id: u64,
            #[serde(default, deserialize_with = "deserialize_present")]
            target_generation: Option<u64>,
            topic: String,
            #[serde(borrow)]
            payload: &'a RawValue,
        }

        let frame: Frame<'_> = parse(text)?;
        Ok(Self {
            request: frame.request,
            space: frame.space,
            panel: frame.panel,
            result_id: frame.result_id,
            target_generation: frame.target_generation,
            topic: frame.topic,
            payload: EventPayload::from_raw(frame.payload),
        })
    }
}

/// The source of a selection change proposed by the client.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SelectionReason {
    Gesture,
    Cleared,
    Restore,
}

/// The record a selection was chosen in: its place in one result of a panel, a first or a later
/// page. It says what the user saw, and proves nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ChosenIn {
    pub panel: String,
    pub result_id: u64,
    pub row: u16,
}

/// Sets or clears the connection's selection. The daemon answers `selection_set` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SetSelection {
    pub request: RequestId,
    pub space: String,
    pub key: String,
    pub value: SelectionJson,
    pub reason: SelectionReason,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expected: Option<SelectionJson>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chosen_in: Option<ChosenIn>,
}

impl SetSelection {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            request: RequestId,
            space: String,
            key: String,
            value: SelectionJson,
            reason: SelectionReason,
            #[serde(default, deserialize_with = "deserialize_present")]
            expected: Option<SelectionJson>,
            #[serde(default, deserialize_with = "deserialize_present")]
            chosen_in: Option<ChosenIn>,
        }

        let Frame {
            _type: _,
            request,
            space,
            key,
            value,
            reason,
            expected,
            chosen_in,
        } = parse(text)?;
        let message = Self {
            request,
            space,
            key,
            value,
            reason,
            expected,
            chosen_in,
        };
        message.validate().map_err(|detail| bad_json(&detail))?;
        Ok(message)
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        validate_selection_key(&self.key)?;
        if self.chosen_in.is_some()
            && (self.reason != SelectionReason::Gesture || self.value.is_null())
        {
            return Err("only a gesture that sets a value may say where it was chosen");
        }
        match self.reason {
            SelectionReason::Cleared
                if !self.value.is_null()
                    || self.expected.as_ref().is_none_or(SelectionJson::is_null) =>
            {
                Err("a conditional clear needs a null value and a non-null expected value")
            }
            SelectionReason::Cleared => Ok(()),
            _ if self.expected.is_some() => Err("only a conditional clear may carry expected"),
            SelectionReason::Restore if self.value.is_null() => {
                Err("a restore needs a non-null value")
            }
            _ => Ok(()),
        }
    }
}

/// A gesture with the original, unmerged row position in the connection's offered draw.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectDetailRow {
    #[serde(rename = "type", skip_serializing)]
    tag: DetailRowTag,
    pub request: RequestId,
    pub space: String,
    pub key: String,
    pub value: SelectionJson,
    pub source_panel: String,
    pub first_result_id: u64,
    pub row_result_id: u64,
    pub row_index: u16,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_generation: Option<u64>,
    /// The layout tab the clicking window shows (#289): only a detail panel in it counts as visible.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub layout_tab: Option<String>,
    /// The panels the clicking window shows, which are the shown tabs of its tiles (version 26):
    /// only these can count as visible. Without it every panel of `layout_tab` can.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub shown_panels: Option<Vec<String>>,
}

/// How many panels a detail gesture can name as shown: as many as a space can have.
pub const SHOWN_PANELS_MAX: usize = 100;

fn validate_shown(tab: Option<&str>, panels: Option<&[String]>) -> Result<(), &'static str> {
    let unnamed =
        |id: &str, max| id.is_empty() || id.len() > max || id.chars().any(char::is_control);
    if tab.is_some_and(|tab| unnamed(tab, 256)) {
        return Err("layout_tab must be 1 to 256 bytes with no control character");
    }
    if panels.is_some_and(|panels| {
        panels.len() > SHOWN_PANELS_MAX || panels.iter().any(|panel| unnamed(panel, 255))
    }) {
        return Err(
            "shown_panels must be at most 100 IDs of 1 to 255 bytes with no control character",
        );
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum DetailRowTag {
    SelectDetailRow,
}

impl SelectDetailRow {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        request: RequestId,
        space: String,
        key: String,
        value: SelectionJson,
        source_panel: String,
        first_result_id: u64,
        row_result_id: u64,
        row_index: u16,
        target_generation: Option<u64>,
    ) -> Self {
        Self {
            tag: DetailRowTag::SelectDetailRow,
            request,
            space,
            key,
            value,
            source_panel,
            first_result_id,
            row_result_id,
            row_index,
            target_generation,
            layout_tab: None,
            shown_panels: None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        validate_selection_key(&self.key)?;
        if self.value.is_null() {
            return Err("a detail gesture needs a non-null value");
        }
        if self.row_index >= 1000 {
            return Err("row_index must be less than 1000");
        }
        validate_shown(self.layout_tab.as_deref(), self.shown_panels.as_deref())
    }
}

/// A locator in the unmerged first result of a starter detail View, not a selection value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectRelatedDetail {
    #[serde(rename = "type", skip_serializing)]
    tag: DetailRowTag,
    pub request: RequestId,
    pub space: String,
    pub source_panel: String,
    pub first_result_id: u64,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_generation: Option<u64>,
    #[serde(deserialize_with = "related_locator")]
    pub related: RelatedDetailLocator,
    /// As on `SelectDetailRow`.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub layout_tab: Option<String>,
    /// As on `SelectDetailRow`.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub shown_panels: Option<Vec<String>>,
}

fn related_locator<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<RelatedDetailLocator, D::Error> {
    let raw = <&RawValue>::deserialize(deserializer)?;
    if !raw.get().starts_with('{') {
        return Err(serde::de::Error::custom(
            "related locator must be an object",
        ));
    }
    serde_json::from_str(raw.get()).map_err(serde::de::Error::custom)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RelatedDetailLocator {
    pub list: RelatedDetailList,
    pub index: u8,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub source_activation: Option<RequestId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelatedDetailList {
    Detail,
    Record,
}

impl SelectRelatedDetail {
    pub fn new(
        request: RequestId,
        space: String,
        source_panel: String,
        first_result_id: u64,
        target_generation: Option<u64>,
        related: RelatedDetailLocator,
    ) -> Self {
        Self {
            tag: DetailRowTag::SelectDetailRow,
            request,
            space,
            source_panel,
            first_result_id,
            target_generation,
            related,
            layout_tab: None,
            shown_panels: None,
        }
    }

    pub(crate) fn validate(&self) -> Result<(), &'static str> {
        if self.related.index >= 32 {
            return Err("related index must be less than 32");
        }
        validate_shown(self.layout_tab.as_deref(), self.shown_panels.as_deref())
    }
}

/// Withdraws a modal on the connection that owns it. There is no reply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RetireDetailModal {
    pub space: String,
    pub activation: RequestId,
}

impl RetireDetailModal {
    pub(crate) fn decode(text: &str) -> Result<Self, DecodeError> {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Frame {
            #[serde(rename = "type")]
            _type: IgnoredAny,
            space: String,
            activation: RequestId,
        }
        let Frame {
            space, activation, ..
        } = parse(text)?;
        Ok(Self { space, activation })
    }
}

/// Reports whether this client drew a panel's revision. `error` says why when
/// `status` is `render_failed`. It has no `request` and gets no reply, not
/// even an `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportRender {
    pub space: String,
    pub panel: String,
    pub revision: u64,
    pub status: RenderStatus,
    pub error: Option<PanelError>,
}

/// Closes a panel. `revision` is the one the client's question showed: the
/// daemon refuses a close of any other with `stale_panel`. The daemon answers
/// `panel_closed` carrying this `request`, or an `error` with `unknown_space`,
/// `unknown_panel`, `stale_panel` or `invalid_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosePanel {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub revision: u64,
}

/// Shows a closed panel again. `tile` is the tile to place it in: with
/// `None` the daemon uses the panel's stored placement, then the first tile.
/// Senders always write `tile`; a missing one reads as `None`. The daemon
/// answers `panel_reopened` carrying this `request`, or an `error` with
/// `unknown_space`, `unknown_panel` or `invalid_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReopenPanel {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    #[serde(default)]
    pub tile: Option<String>,
}

/// Keeps a scratch panel in the project. The daemon answers `panel_pinned`
/// carrying this `request`, or an `error` with `unknown_space`,
/// `unknown_panel` or `invalid_request`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PinPanel {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// Ends a running terminal's program. The daemon answers `terminal_ended`
/// carrying this `request`, or an `error` with `unknown_space`,
/// `invalid_request`, `unknown_terminal`, `remote_terminal` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndTerminal {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
}

/// Types `text` into an agent's terminal as one pasted prompt and submits it.
/// Answered `prompt_sent` or `error`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SendPrompt {
    pub request: RequestId,
    pub terminal: TermId,
    pub text: String,
}

/// The most bytes of one pasted image.
pub const MAX_IMAGE_PASTE_BYTES: u64 = 8_000_000;

/// The format of a pasted image. Any other value is a malformed frame.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageFormat {
    Png,
    Jpeg,
}

/// Starts an image paste into the terminal `attachment` holds. `size` is the
/// image's byte count; [`ImageData`] frames carrying `request` follow, in
/// order, and the upload is complete when they add up to `size`. The daemon
/// writes the image beside the terminal under a name it picks, and answers
/// `image_pasted` carrying this `request`, or an `error` with
/// `invalid_request`, `unknown_attachment`, `watch_only`, `not_owner`,
/// `not_supported`, `unknown_terminal`, `remote_terminal` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PasteImage {
    pub request: RequestId,
    pub attachment: AttachmentId,
    pub format: ImageFormat,
    pub size: u64,
}

/// Takes an exited terminal off the host's list. The daemon answers
/// `terminal_removed` carrying this `request`, or an `error` with
/// `unknown_space`, `invalid_request`, `unknown_terminal`, `still_running`,
/// `remote_terminal` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoveTerminal {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
}

/// Sets the name a terminal is listed under, or takes it away with an empty
/// one, so that the terminal has the name it had without it (version 33). The
/// daemon trims it; it is at most 256 bytes and has no control characters. The
/// daemon answers `terminal_renamed` carrying this `request`, or an `error`
/// with `unknown_space`, `invalid_request`, `unknown_terminal`,
/// `remote_terminal` or `internal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenameTerminal {
    pub request: RequestId,
    pub space: String,
    pub terminal: TermId,
    pub name: String,
}

/// Ends the event subscription of a terminal, or of a session with no
/// terminal, in the space the connection watches. Exactly one of the two is
/// named; both are always present on the wire (version 24). The daemon answers
/// `subscription_ended` carrying this `request`, or an `error` with
/// `unknown_space`, `invalid_request` or `unknown_terminal`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EndSubscription {
    pub request: RequestId,
    pub space: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub terminal: Option<TermId>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub session: Option<String>,
}

/// Opens the MCP channel on this connection for the agent `caller`
/// describes. The daemon answers `mcp_opened` carrying this `request`, or an
/// `error` with `unknown_caller` or `invalid_request`. After `mcp_opened`,
/// [`Mcp`] frames carry the agent's JSON-RPC messages.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct McpOpen {
    pub request: RequestId,
    pub caller: McpCaller,
}

/// Typed input: frame kind 3, never JSON. A caller with more than
/// [`MAX_INPUT_CHUNK`](crate::MAX_INPUT_CHUNK) bytes splits it, in order, with
/// `chunks`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Input {
    pub attachment: AttachmentId,
    pub bytes: Vec<u8>,
}

/// Image bytes for the [`PasteImage`] with that `request`: frame kind 5, never
/// JSON. A caller with more than [`MAX_IMAGE_CHUNK`](crate::MAX_IMAGE_CHUNK)
/// bytes splits them across frames, in order. Over the limit is an encode
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageData {
    pub request: RequestId,
    pub bytes: Vec<u8>,
}

/// An emulator's reply to a terminal query, or a focus report (mode 1004) or
/// pointer-motion report that must reach the program without taking input:
/// frame kind 4, never JSON. The daemon drops one whose epoch or ownership
/// generation is stale, or that isn't the owner's, with no error. Over
/// [`MAX_AUTOMATIC_REPLY`](crate::MAX_AUTOMATIC_REPLY) bytes is an encode
/// error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AutomaticReply {
    pub attachment: AttachmentId,
    pub epoch: Epoch,
    pub ownership_generation: OwnershipGeneration,
    pub bytes: Vec<u8>,
}

/// Every message a client sends. `Input`, `AutomaticReply`, `ImageData`, `StreamData` and
/// `PageDataPart` are binary frames; the rest are JSON control frames tagged by `type`.
///
/// There is no `Deserialize`: [`WireMessage::decode`](crate::WireMessage::decode)
/// decodes each struct directly.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Hello(Hello),
    Attach(Attach),
    Resume(Resume),
    Detach(Detach),
    Ack(Ack),
    Resize(Resize),
    Focus(Focus),
    SetDisplay(SetDisplay),
    RequestOwnership(RequestOwnership),
    WatchTerminals(WatchTerminals),
    WatchLayout(WatchLayout),
    UnwatchLayout(UnwatchLayout),
    MutateLayout(MutateLayout),
    ListTemplates(ListTemplates),
    SpawnTerminal(SpawnTerminal),
    SpaceManagement(SpaceManagement),
    PluginManagement(PluginManagement),
    GetPanel(GetPanel),
    GetPanelResult(GetPanelResult),
    GetKind(GetKind),
    GetExecutionManifest(GetExecutionManifest),
    ApprovePanel(ApprovePanel),
    CreateAndPlace(CreateAndPlace),
    OpenFile(OpenFile),
    ListFiles(ListFiles),
    GetFileBase(GetFileBase),
    GetSnippet(GetSnippet),
    ListWorktrees(ListWorktrees),
    CountWorktree(CountWorktree),
    ChooseWorktree(ChooseWorktree),
    SaveSetting(SaveSetting),
    SetSelection(SetSelection),
    SelectDetailRow(SelectDetailRow),
    #[serde(rename = "select_detail_row")]
    SelectRelatedDetail(SelectRelatedDetail),
    RetireDetailModal(RetireDetailModal),
    RequestPage(RequestPage),
    RequestPanelRefresh(RequestPanelRefresh),
    EmitEvent(EmitEvent),
    ReportRender(ReportRender),
    ClosePanel(ClosePanel),
    PinPanel(PinPanel),
    ReopenPanel(ReopenPanel),
    EndTerminal(EndTerminal),
    SendPrompt(SendPrompt),
    SendPanelRequest(SendPanelRequest),
    PanelThreadAction(PanelThreadAction),
    SavePanelDraft(SavePanelDraft),
    ActOnItem(ActOnItem),
    AnswerQuestion(AnswerQuestion),
    PageVersion(PageVersion),
    ReadPageFile(ReadPageFile),
    ApprovePage(ApprovePage),
    AllowPageChanges(AllowPageChanges),
    RevokePage(RevokePage),
    LoadPageData(LoadPageData),
    SavePageData(SavePageData),
    PageDriven(PageDriven),
    AppUsed(AppUsed),
    SaveAppUrls(SaveAppUrls),
    ApproveAppUrl(ApproveAppUrl),
    StartForward(StartForward),
    StopForward(StopForward),
    OpenStream(OpenStream),
    StreamRoom(StreamRoom),
    StreamsArrived(StreamsArrived),
    StreamEnd(StreamEnd),
    StreamClosed(StreamClosed),
    PasteImage(PasteImage),
    RemoveTerminal(RemoveTerminal),
    RenameTerminal(RenameTerminal),
    EndSubscription(EndSubscription),
    McpOpen(McpOpen),
    /// One JSON-RPC message for the daemon's MCP server, after `mcp_opened`.
    Mcp(Mcp),
    #[serde(skip)]
    Input(Input),
    #[serde(skip)]
    AutomaticReply(AutomaticReply),
    #[serde(skip)]
    ImageData(ImageData),
    #[serde(skip)]
    StreamData(StreamData),
    #[serde(skip)]
    PageDataPart(PageDataPart),
    #[serde(skip)]
    PagePart(PagePart),
}

impl ClientMessage {
    /// The JSON `type` tag, or `"input"` / `"automatic_reply"` / `"image_data"`
    /// for the binary messages.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Hello(_) => "hello",
            Self::Attach(_) => "attach",
            Self::Resume(_) => "resume",
            Self::Detach(_) => "detach",
            Self::Ack(_) => "ack",
            Self::Resize(_) => "resize",
            Self::Focus(_) => "focus",
            Self::SetDisplay(_) => "set_display",
            Self::RequestOwnership(_) => "request_ownership",
            Self::WatchTerminals(_) => "watch_terminals",
            Self::WatchLayout(_) => "watch_layout",
            Self::UnwatchLayout(_) => "unwatch_layout",
            Self::MutateLayout(_) => "mutate_layout",
            Self::ListTemplates(_) => "list_templates",
            Self::SpawnTerminal(_) => "spawn_terminal",
            Self::SpaceManagement(_) => "space_management",
            Self::PluginManagement(_) => "plugin_management",
            Self::GetPanel(_) => "get_panel",
            Self::GetPanelResult(_) => "get_panel_result",
            Self::GetKind(_) => "get_kind",
            Self::GetExecutionManifest(_) => "get_execution_manifest",
            Self::ApprovePanel(_) => "approve_panel",
            Self::CreateAndPlace(_) => "create_and_place",
            Self::OpenFile(_) => "open_file",
            Self::ListFiles(_) => "list_files",
            Self::GetFileBase(_) => "get_file_base",
            Self::GetSnippet(_) => "get_snippet",
            Self::ListWorktrees(_) => "list_worktrees",
            Self::CountWorktree(_) => "count_worktree",
            Self::ChooseWorktree(_) => "choose_worktree",
            Self::SaveSetting(_) => "save_setting",
            Self::SetSelection(_) => "set_selection",
            Self::SelectDetailRow(_) | Self::SelectRelatedDetail(_) => "select_detail_row",
            Self::RetireDetailModal(_) => "retire_detail_modal",
            Self::RequestPage(_) => "request_page",
            Self::RequestPanelRefresh(_) => "request_panel_refresh",
            Self::EmitEvent(_) => "emit_event",
            Self::ReportRender(_) => "report_render",
            Self::ClosePanel(_) => "close_panel",
            Self::PinPanel(_) => "pin_panel",
            Self::ReopenPanel(_) => "reopen_panel",
            Self::EndTerminal(_) => "end_terminal",
            Self::SendPrompt(_) => "send_prompt",
            Self::SendPanelRequest(_) => "send_panel_request",
            Self::PanelThreadAction(_) => "panel_thread_action",
            Self::ActOnItem(_) => "act_on_item",
            Self::AnswerQuestion(_) => "answer_question",
            Self::SavePanelDraft(_) => "save_panel_draft",
            Self::PageVersion(_) => "page_version",
            Self::ReadPageFile(_) => "read_page_file",
            Self::ApprovePage(_) => "approve_page",
            Self::AllowPageChanges(_) => "allow_page_changes",
            Self::RevokePage(_) => "revoke_page",
            Self::LoadPageData(_) => "load_page_data",
            Self::SavePageData(_) => "save_page_data",
            Self::PageDataPart(_) => "page_data_part",
            Self::PageDriven(_) => "page_driven",
            Self::AppUsed(_) => "app_used",
            Self::PagePart(_) => "page_part",
            Self::SaveAppUrls(_) => "save_app_urls",
            Self::ApproveAppUrl(_) => "approve_app_url",
            Self::StartForward(_) => "start_forward",
            Self::StopForward(_) => "stop_forward",
            Self::OpenStream(_) => "open_stream",
            Self::StreamRoom(_) => "stream_room",
            Self::StreamsArrived(_) => "streams_arrived",
            Self::StreamEnd(_) => "stream_end",
            Self::StreamClosed(_) => "stream_closed",
            Self::StreamData(_) => "stream_data",
            Self::PasteImage(_) => "paste_image",
            Self::RemoveTerminal(_) => "remove_terminal",
            Self::RenameTerminal(_) => "rename_terminal",
            Self::EndSubscription(_) => "end_subscription",
            Self::McpOpen(_) => "mcp_open",
            Self::Mcp(_) => "mcp",
            Self::Input(_) => "input",
            Self::AutomaticReply(_) => "automatic_reply",
            Self::ImageData(_) => "image_data",
        }
    }
}

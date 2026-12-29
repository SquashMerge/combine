//! The panel store: view panels kept in a space's `.workspace/panels/` folders, their revisions
//! and their validation. No I/O.
//!
//! The store answers the panel API synchronously and asks its caller for work through
//! [`PanelEffect`]s: reads, saves, deletes and diagram checks. The caller reports each result
//! back through the matching `apply_*` method. Time arrives as [`Millis`] and as a plain `u64`
//! wall-clock value; the store reads no clock.
//!
//! A panel's revision comes from the same counter as every other ID ([`IdSource`]), so
//! revisions never repeat. A check result is applied only to the revision it was asked for.

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fmt;
use std::mem::take;

use combine_protocol::{
    CreatedBy, PageHosts, PanelError, PanelState, Renderer, SkippedPanel, MAX_FRAME_LEN,
};

use crate::core::event_bus::{BuiltIn, BuiltInNote};
use crate::core::layout_sync::store_error_detail;
use crate::core::machine::Core;
use crate::core::panel_file::{
    clip_text, content_name, created_by_refusal, encode_view_panel, panel_reply_len,
    parse_view_panel, valid_idempotency_key, valid_placement, valid_title, CONTENT_READ_MAX_BYTES,
    KEY_RULE, PAGE_INDEX_FILE, PANEL_ERROR_TEXT_MAX, PLACEMENT_RULE, SCRATCH_FILE,
    SOURCE_MAX_BYTES, TITLE_RULE,
};
use crate::core::panels::{
    panel_folder_refusal, valid_panel_folder, PanelSkip, MAX_PANELS, PANELS_DIR, PANELS_ENTRIES,
    PANEL_FILE, PANEL_LIST_MAX, PANEL_MAX_BYTES,
};
use crate::core::plugins::{chosen_worktree, is_changes_reference, WORKTREE_PARAM};
use crate::core::records::RecordTypeRegistry;
use crate::core::records_panel::check_records_file;
use crate::core::spawn::PanelRead;
use crate::core::web_pages::PAGE_QUIET_MS;
use crate::model::{
    ContentHash, FollowedPath, Lifetime, Millis, PanelBody, PanelPresence, PluginPanelFile,
    PluginRef, SpaceId, ViewPanelFile,
};
use crate::ports::{
    DiagramCheckError, DiagramVerdict, DirListing, EntryKind, FileMark, FileProblem, FollowedText,
    ScratchDir, ScratchListing, StoreError, PAGE_FILE_MAX_BYTES,
};

mod followed;
mod scratch;

use followed::FollowState;

/// The most diagram checks that run at once.
pub const MAX_CHECKS_IN_FLIGHT: usize = 2;
/// How long a scratch panel lives after its last change.
pub const SCRATCH_TTL_MS: u64 = 604_800_000;
/// How many removed panel IDs a space remembers.
pub const REMOVED_IDS_MAX: usize = 1_000;
/// The most scratch folders one listing returns.
pub const SCRATCH_LIST_MAX: usize = 4_096;
/// Why a `.workspace/panels/<id>` folder is skipped while a scratch panel holds its ID.
pub const SCRATCH_ID_OPEN: &str = "a scratch panel with this ID is open; close or pin it first";

const HUNDRED_REASON: &str = "the space already has 100 panels; this folder isn't read";

/// Where the next ID comes from. Panel revisions and daemon-made panel IDs use it.
pub trait IdSource {
    fn take_id(&mut self) -> u64;
}

impl IdSource for Core {
    fn take_id(&mut self) -> u64 {
        Core::take_id(self)
    }
}

/// How long the store waits before it acts. The `check_retry_ms` values are successive delays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PanelTiming {
    pub debounce_ms: u64,
    pub max_wait_ms: u64,
    pub retry_ms: u64,
    pub check_retry_ms: [u64; 3],
    pub sweep_every_ms: u64,
}

impl Default for PanelTiming {
    fn default() -> PanelTiming {
        PanelTiming {
            debounce_ms: 500,
            max_wait_ms: 2_000,
            retry_ms: 5_000,
            check_retry_ms: [1_000, 5_000, 30_000],
            sweep_every_ms: 3_600_000,
        }
    }
}

/// A created panel, and whether this call made it.
#[derive(Debug, Clone, PartialEq)]
pub struct CreateOutcome {
    pub view: PanelView,
    /// False when the answer is a panel the space already had.
    pub created: bool,
    /// That panel was found by the project file the call asked for, not by its idempotency key.
    pub same_file: bool,
}

/// Where a create's first write stands ([`PanelStore::create_landing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateLanding {
    Writing,
    Landed,
    Lost,
}

/// How an opened file's panel stands ([`PanelStore::open_landing`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenLanding {
    /// Open, and in its file.
    Landed,
    /// Open, with its first write still to land.
    Writing,
    /// Closed, gone or showing something else.
    Gone,
}

/// A request to make a panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelCreate {
    pub id: Option<String>,
    pub lifetime: Lifetime,
    pub body: PanelBody,
    pub title: Option<String>,
    pub idempotency_key: Option<String>,
    pub created_by: Option<CreatedBy>,
    pub placement: Option<String>,
    /// The source of a static panel; ignored for a plugin or file panel.
    pub content: String,
}

/// A request to change a panel. `title: Some(None)` clears the title.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelUpdate {
    pub content: Option<String>,
    pub title: Option<Option<String>>,
}

/// One panel as the API shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelView {
    pub space: SpaceId,
    pub id: String,
    pub lifetime: Lifetime,
    pub file: ViewPanelFile,
    pub revision: u64,
    pub state: PanelState,
    pub error: Option<PanelError>,
    /// Why the file a file panel follows can't be shown now, while its last text still is.
    pub followed_problem: Option<PanelError>,
    pub file_error: Option<String>,
    pub dropped: Option<u64>,
    /// The latest read of the panel's files came from the fallback copy.
    pub read_only: bool,
}

/// A space's panels, its closed panels, the folders that offer none, and why the listing is
/// incomplete.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelList {
    pub panels: Vec<PanelView>,
    /// The closed persistent panels, in ID order: each is also a `Removed` entry of `panels`.
    pub closed: Vec<PanelView>,
    pub skipped: Vec<SkippedPanel>,
    pub error: Option<String>,
}

/// Where a panel's files are.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelFolder {
    Workspace { space: SpaceId, panel: String },
    Scratch(ScratchDir),
}

/// Names one save or delete while the caller runs it. It never goes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct SaveTicket(pub u64);

/// One file of a save. `expected` is what the file must be right before it is written; `None`
/// means it is not compared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileWrite {
    pub file: &'static str,
    pub bytes: Vec<u8>,
    pub expected: Option<FileMark>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SaveReport {
    /// The files written before the save ended, with the hashes written.
    pub written: Vec<(&'static str, ContentHash)>,
    pub end: SaveEnd,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SaveEnd {
    Done,
    /// `file` was not what the save expected, and nothing further was written.
    Conflict {
        file: &'static str,
    },
    Failed {
        file: &'static str,
        error: StoreError,
    },
}

/// Work for the server to do.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEffect {
    /// Start reporting changes in the space; answer nothing. The effects after it
    /// wait until it ends.
    Watch {
        space: SpaceId,
    },
    /// List `.workspace/panels`; answer with [`PanelStore::apply_listing`].
    ListWorkspace {
        space: SpaceId,
    },
    /// List the scratch folders; answer with [`PanelStore::apply_scratch_listing`].
    ListScratch,
    /// Read `file` of the folder with its bound; answer with [`PanelStore::apply_read`].
    Read {
        at: PanelFolder,
        file: &'static str,
    },
    /// Write the files in order; answer with [`PanelStore::apply_saved`].
    Save {
        ticket: SaveTicket,
        at: PanelFolder,
        files: Vec<FileWrite>,
    },
    /// Workspace: compare every file, then remove them in order, then `.DS_Store`, then the
    /// folder if it is empty. Scratch: `files` is empty and the whole folder goes. Answer with
    /// [`PanelStore::apply_deleted`].
    Delete {
        ticket: SaveTicket,
        at: PanelFolder,
        files: Vec<(&'static str, FileMark)>,
    },
    /// Read the project file a panel follows; answer with [`PanelStore::apply_followed`].
    ReadFollowed {
        space: SpaceId,
        panel: String,
        path: FollowedPath,
    },
    /// Check a Mermaid source; answer with [`PanelStore::apply_check`].
    Check {
        space: SpaceId,
        panel: String,
        revision: u64,
        source: String,
    },
    Log {
        text: String,
    },
}

/// A live plugin panel as the scheduler reads it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginPanelEntry {
    pub id: String,
    pub revision: u64,
    /// The last good `panel.json`, while the file on disk can't be used.
    pub file: PluginPanelFile,
    pub created_by: Option<CreatedBy>,
}

/// An accepted selection-membership episode, independent of the panel's revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct SelectionIncarnation(u64);

impl SelectionIncarnation {
    pub(crate) fn number(self) -> u64 {
        self.0
    }
}

pub(crate) struct SelectionMember<'a> {
    pub(crate) id: &'a str,
    pub(crate) incarnation: SelectionIncarnation,
    pub(crate) revision: u64,
    pub(crate) reference: &'a PluginRef,
    pub(crate) visible: bool,
}

/// What changed, for the caller to tell its clients.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEvent {
    /// A panel's revision, state, error, file, lifetime, file error, read-only flag, closed mark,
    /// or its removal changed, before or after which the panel was a static panel. A change
    /// from a static to a plugin body reads as a removal.
    Changed {
        space: SpaceId,
        panel: String,
        revision: u64,
        state: PanelState,
    },
    /// The folders skipped, or the listing error, changed.
    Listing { space: SpaceId },
    /// A plugin panel changed, and it was hidden from the client before the change and after
    /// it. Nothing is pushed to the client and no note is made.
    PluginChanged { space: SpaceId, panel: String },
}

/// Why the panel API refused a call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelApiError {
    UnknownSpace,
    SpaceLoading,
    SelectionLoading,
    /// The space's layout hasn't had its first read, so a placement can't be checked.
    LayoutLoading,
    /// The space's layout file is invalid or can't be read.
    LayoutUnusable {
        why: String,
    },
    UnknownPanel {
        id: String,
    },
    Removed {
        id: String,
    },
    ReadOnly,
    InvalidId {
        why: String,
    },
    /// A close made against a revision the panel no longer has.
    StalePanel {
        id: String,
        revision: u64,
    },
    /// A reopen that didn't show the panel.
    NotReopened {
        id: String,
        why: ReopenRefusal,
    },
    IdTaken {
        id: String,
    },
    InvalidField {
        field: &'static str,
        rule: String,
    },
    PanelLimit {
        count: usize,
        limit: usize,
    },
    TooLarge {
        encoded: usize,
    },
    NotScratch {
        id: String,
    },
    ListingFailed {
        detail: String,
    },
    ScratchListingFailed {
        detail: String,
    },
    PanelFileInvalid {
        reason: String,
    },
    Unreadable {
        path: String,
        detail: String,
    },
    DeleteFailed {
        id: String,
        detail: String,
    },
    /// A field a plugin panel doesn't take, or takes only as another value.
    InvalidPluginField {
        field: &'static str,
        why: String,
    },
    Stopped,
}

impl fmt::Display for PanelApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PanelApiError::UnknownSpace => f.write_str("the host lists no such space"),
            PanelApiError::SpaceLoading => {
                f.write_str("the space's panels are still being read; try again")
            }
            PanelApiError::SelectionLoading =>
                f.write_str("the space's selection bindings are still loading; try again"),
            PanelApiError::LayoutLoading => {
                f.write_str("this space's layout is still being read; try again")
            }
            PanelApiError::LayoutUnusable { why } => f.write_str(why),
            PanelApiError::UnknownPanel { id } => write!(f, "the space has no panel {id}"),
            PanelApiError::Removed { id } => write!(f, "the panel {id} was removed"),
            PanelApiError::ReadOnly => {
                f.write_str("the panel's folder is read-only; its files can't be changed")
            }
            PanelApiError::InvalidId { why } => write!(f, "the panel ID isn't valid: {why}"),
            PanelApiError::StalePanel { id, revision } => write!(
                f,
                "the panel {id} has changed since revision {revision}, so it wasn't closed"
            ),
            PanelApiError::NotReopened { id, why } => f.write_str(&why.text(id)),
            PanelApiError::IdTaken { id } => {
                write!(f, "the space already has a panel folder {id}")
            }
            PanelApiError::InvalidField { field, rule } => write!(f, "{field} {rule}"),
            PanelApiError::PanelLimit { count, limit } => {
                write!(f, "the space already has {count} panels; the limit is {limit}")
            }
            PanelApiError::TooLarge { encoded } => write!(
                f,
                "the source can't be sent in one frame: its panel reply would be {encoded} bytes; the limit is {MAX_FRAME_LEN}"
            ),
            PanelApiError::NotScratch { id } => {
                write!(f, "the panel {id} is already in .workspace/")
            }
            PanelApiError::ListingFailed { detail } => {
                write!(f, "the space's panels couldn't be listed: {detail}")
            }
            PanelApiError::ScratchListingFailed { detail } => {
                write!(f, "the scratch panels couldn't be listed: {detail}")
            }
            PanelApiError::PanelFileInvalid { reason } => write!(
                f,
                "panel.json can't be used ({reason}), so the daemon doesn't rewrite it"
            ),
            PanelApiError::Unreadable { path, detail } => write!(
                f,
                "couldn't read {path} ({detail}), so the panel isn't changed until it can be read"
            ),
            PanelApiError::DeleteFailed { id, detail } => write!(
                f,
                "couldn't delete the scratch panel {id} ({detail}), so it is kept"
            ),
            PanelApiError::InvalidPluginField { why, .. } => f.write_str(why),
            PanelApiError::Stopped => f.write_str("the server has stopped"),
        }
    }
}

impl std::error::Error for PanelApiError {}

/// Why a reopen didn't show the panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReopenRefusal {
    /// The panel is live already.
    Open,
    /// `panel.json` is gone.
    Missing,
    /// The content file is gone while `panel.json` is there.
    ContentMissing { file: &'static str },
    /// `panel.json` can't be used.
    Unusable { reason: String },
    /// A file couldn't be read.
    Unreadable { file: &'static str, detail: String },
    /// The content fails a check a load makes before showing a panel.
    Content { file: &'static str, message: String },
    /// The reopen's reads didn't answer; defensive only.
    NotRead,
}

impl ReopenRefusal {
    /// The refusal as the request's error shows it.
    pub fn text(&self, id: &str) -> String {
        match self {
            ReopenRefusal::Open => format!("the panel {id} is already open"),
            ReopenRefusal::Missing => format!("{} is missing", file_path(id, "panel.json")),
            ReopenRefusal::ContentMissing { file } => format!("{} is missing", file_path(id, file)),
            ReopenRefusal::Unusable { reason } => {
                format!("{} can't be used: {reason}", file_path(id, "panel.json"))
            }
            ReopenRefusal::Unreadable { file, detail } => {
                format!("couldn't read {} ({detail})", file_path(id, file))
            }
            ReopenRefusal::Content { file, message } => {
                format!("{} can't be shown: {message}", file_path(id, file))
            }
            ReopenRefusal::NotRead => {
                format!("the panel {id}'s files weren't read; try again")
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FolderState {
    Reading,
    Unreadable,
    Panel,
    Empty,
    Symlink,
    NotRead,
    /// Its ID is held by a scratch panel: it is never read and never counted.
    Shadowed {
        symlink: bool,
    },
}

pub(crate) enum DetailMembership {
    Pending,
    Excluded,
    Member(SelectionIncarnation, u64),
}

/// What `scratch.json` of a folder said when it was last written or read.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Stamp {
    space: SpaceId,
    changed_at_ms: u64,
}

/// A scratch panel being loaded at start: its `panel.json`, once parsed, waits for the content.
struct ScratchLoad {
    dir: ScratchDir,
    file: Option<(ViewPanelFile, FileMark)>,
}

/// The scratch state that belongs to no one space.
#[derive(Default)]
struct ScratchGlobal {
    listed: bool,
    list_failed: Option<String>,
    pending: BTreeSet<ScratchDir>,
    stamped: BTreeMap<ScratchDir, Stamp>,
    /// Closes whose delete failed, until the server answers them.
    failures: Vec<DeleteFailure>,
    /// The scratch panels that ended for good since the server last asked.
    ended: Vec<(SpaceId, String)>,
    /// The panels made since the server last asked.
    made: Vec<(SpaceId, String)>,
}

impl ScratchGlobal {
    /// The scratch folders were listed and every `scratch.json` was answered.
    fn done(&self) -> bool {
        self.listed && self.list_failed.is_none() && self.pending.is_empty()
    }
}

struct UnreadInfo {
    file: &'static str,
    detail: String,
}

struct Record {
    lifetime: Lifetime,
    file: ViewPanelFile,
    source: String,
    /// The source is kept for saving but never served.
    hidden: bool,
    core_error: Option<PanelError>,
    revision: u64,
    state: PanelState,
    error: Option<PanelError>,
    file_error: Option<String>,
    save_failed: bool,
    dropped: Option<u64>,
    known: (FileMark, FileMark),
    invalid: Option<String>,
    unread: Option<UnreadInfo>,
    read_only: bool,
    pending: BTreeSet<&'static str>,
    busy: Option<SaveTicket>,
    save_retry_at: Option<Millis>,
    conflict_read: bool,
    delete_wanted: bool,
    wants_check: bool,
    retries_done: usize,
    check_retry_at: Option<Millis>,
    pinning: bool,
    /// A pin was accepted while the scratch folder might lack some of the panel: the rollback
    /// of that pin saves all of it again.
    scratch_unsaved: bool,
    /// The scratch Save error, as it was first shown, while it stands: a pin accept clears
    /// `file_error` and a rollback shows this again.
    scratch_failure: Option<String>,
    before_remove: Option<(PanelState, Option<PanelError>)>,
    selection_member: Option<SelectionIncarnation>,
    /// Complete discovery excluded this retained record. A directory observation must
    /// arrange a read again, even if the ordinary omission read left the record in place.
    selection_omitted: bool,
    /// A symlink observed during a provisional delete ends membership even if a directory
    /// was observed again before the delete conflicted.
    selection_delete_symlink: bool,
    /// Closed by a close of a live persistent record, with its files kept: `Removed`, listed in
    /// `PanelList.closed`, and reopenable. Never set on a scratch record or by a remove.
    closed: bool,
    /// The next read is a reopen's.
    reopen_wanted: bool,
    /// Why that read didn't show the panel.
    reopen_refused: Option<ReopenRefusal>,
    /// The last body a `Changed` or `PluginChanged` event told the caller about was a plugin's.
    wire_plugin: bool,
    /// What is known of the file a file panel follows; unused for the others.
    follow: FollowState,
    /// The first file of a web panel's page while it waits to be written ([`PAGE_INDEX_FILE`] is
    /// then pending); a page is never read back here.
    index: Option<String>,
}

impl Record {
    fn new(file: ViewPanelFile, source: String, revision: u64) -> Record {
        let wire_plugin = matches!(file.body, PanelBody::Plugin(_));
        Record {
            lifetime: Lifetime::Persistent,
            file,
            source,
            hidden: false,
            core_error: None,
            revision,
            state: PanelState::Validating,
            error: None,
            file_error: None,
            save_failed: false,
            dropped: None,
            known: (FileMark::Missing, FileMark::Missing),
            invalid: None,
            unread: None,
            read_only: false,
            pending: BTreeSet::new(),
            busy: None,
            save_retry_at: None,
            conflict_read: false,
            delete_wanted: false,
            wants_check: false,
            retries_done: 0,
            check_retry_at: None,
            pinning: false,
            scratch_unsaved: false,
            scratch_failure: None,
            before_remove: None,
            selection_member: None,
            selection_omitted: false,
            selection_delete_symlink: false,
            closed: false,
            reopen_wanted: false,
            reopen_refused: None,
            wire_plugin,
            follow: FollowState::default(),
            index: None,
        }
    }

    /// Drops what waits to be written.
    fn drop_pending(&mut self) {
        self.pending.clear();
        self.index = None;
    }

    /// The content file of a static panel; the others have none.
    fn content(&self) -> Option<&'static str> {
        content_name(&self.file.body)
    }

    fn live(&self) -> bool {
        self.state != PanelState::Removed
    }

    fn selection_reference(&self) -> Option<&PluginRef> {
        match &self.file.body {
            PanelBody::Plugin(file) if self.lifetime == Lifetime::Persistent => {
                Some(&file.reference)
            }
            _ => None,
        }
    }

    fn admit_selection(&mut self, counter: &mut u64, symlink: bool) {
        if self.selection_member.is_none()
            && !symlink
            && self.live()
            && !self.closed
            && !self.is_create_save()
            && self.selection_reference().is_some()
        {
            let Some(next) = counter.checked_add(1) else {
                return;
            };
            *counter = next;
            self.selection_member = Some(SelectionIncarnation(next));
            self.selection_omitted = false;
        }
    }

    /// A create's first save, or a retry of it.
    fn is_create_save(&self) -> bool {
        self.lifetime == Lifetime::Persistent && !self.pinning && self.known.0 == FileMark::Missing
    }
}

struct Parsed {
    file: ViewPanelFile,
    json_mark: FileMark,
    json_fallback: bool,
}

/// Workspace results arrive in panel-lane order. A write can abandon a prefix of reads;
/// a content read or an abandoned JSON read cannot serve in place of a fresh JSON read.
#[derive(Default)]
struct WorkspaceReads {
    pending: VecDeque<&'static str>,
    abandoned: usize,
}

impl WorkspaceReads {
    fn has_eligible_json(&self) -> bool {
        self.pending
            .iter()
            .skip(self.abandoned)
            .any(|file| *file == PANEL_FILE)
    }
}

struct RemovedId {
    id: String,
    lifetime: Lifetime,
    file: ViewPanelFile,
    revision: u64,
}

enum OpKind {
    Save,
    Remove,
    ScratchSave,
    /// A scratch folder goes. `swept` is the stamp a sweep acted on.
    ScratchGone {
        dir: ScratchDir,
        swept: Option<Stamp>,
        /// A close or remove keeps what it dropped, to put it back when the delete fails.
        restore: Option<Box<Restore>>,
    },
    /// The undo of a pin that failed.
    Cleanup,
}

/// A scratch panel a close dropped: its record and the stamp of its folder.
struct Restore {
    record: Record,
    stamp: Option<Stamp>,
}

/// A close or remove of a scratch panel whose folder couldn't be deleted.
pub struct DeleteFailure {
    pub space: SpaceId,
    pub panel: String,
    pub detail: String,
}

struct SaveOp {
    space: SpaceId,
    panel: String,
    kind: OpKind,
}

/// What a panel looked like when a `Changed` event was pushed, for the notes derived from it.
#[derive(Debug, Clone)]
struct PanelMark {
    revision: u64,
    state: PanelState,
    error: Option<PanelError>,
    persistent: bool,
    renderer: Renderer,
    created_by: Option<CreatedBy>,
}

/// The events `[from, to)` pushed during one close of a panel.
struct CloseSpan {
    from: usize,
    to: usize,
    space: SpaceId,
    panel: String,
}

/// What the notes last said about a panel.
struct Noted {
    revision: u64,
    state: PanelState,
    error: Option<PanelError>,
    persistent: bool,
    /// Found while its space first loaded: its state changes at the same revision are silent.
    quiet: bool,
}

#[derive(Default)]
struct Out {
    effects: Vec<PanelEffect>,
    events: Vec<PanelEvent>,
    marks: Vec<(usize, PanelMark)>,
    closes: Vec<CloseSpan>,
    loaded_at: BTreeMap<SpaceId, usize>,
    queue: VecDeque<(SpaceId, String)>,
    queued: BTreeSet<(SpaceId, String)>,
    in_flight: BTreeMap<(SpaceId, String), u64>,
    saves: BTreeMap<SaveTicket, SaveOp>,
    next_ticket: u64,
    scratch: ScratchGlobal,
}

impl Out {
    fn enqueue(&mut self, key: (SpaceId, String)) {
        if self.queued.insert(key.clone()) {
            self.queue.push_back(key);
        }
    }

    fn ticket(&mut self, space: &SpaceId, panel: &str, kind: OpKind) -> SaveTicket {
        self.next_ticket += 1;
        let ticket = SaveTicket(self.next_ticket);
        self.saves.insert(
            ticket,
            SaveOp {
                space: space.clone(),
                panel: panel.to_owned(),
                kind,
            },
        );
        ticket
    }
}

/// What the store read of one file.
enum Got {
    Missing,
    Bytes { bytes: Vec<u8>, hash: ContentHash },
    TooLarge { size: u64 },
    Failed(String),
}

fn split_read(read: PanelRead) -> (Got, bool) {
    let fallback = read.is_fallback();
    let got = match read {
        PanelRead::Missing => Got::Missing,
        PanelRead::Found { bytes, hash } | PanelRead::FallbackFound { bytes, hash } => {
            Got::Bytes { bytes, hash }
        }
        PanelRead::TooLarge { size } | PanelRead::FallbackTooLarge { size } => {
            Got::TooLarge { size }
        }
        PanelRead::Failed(detail) => Got::Failed(detail),
    };
    (got, fallback)
}

fn clip_error(mut error: PanelError) -> PanelError {
    error.message = clip_text(&error.message, PANEL_ERROR_TEXT_MAX).to_owned();
    error.snippet = error
        .snippet
        .map(|snippet| clip_text(&snippet, PANEL_ERROR_TEXT_MAX).to_owned());
    error
}

fn plain_error(code: &str, message: String) -> PanelError {
    clip_error(PanelError {
        code: code.to_owned(),
        message,
        line: None,
        column: None,
        snippet: None,
    })
}

fn too_large_source(size: u64) -> PanelError {
    plain_error(
        "too_large",
        format!("the source is {size} bytes; the limit is {SOURCE_MAX_BYTES}"),
    )
}

fn too_large_records(size: u64) -> PanelError {
    plain_error(
        "too_large",
        format!("the records file is {size} bytes; the limit is {CONTENT_READ_MAX_BYTES}"),
    )
}

/// What the records check makes of the text of a records file: why it failed, if it did.
fn records_error(text: &str) -> Option<PanelError> {
    match RecordTypeRegistry::shipped() {
        Ok(registry) => check_records_file(registry, text).err(),
        Err(_) => Some(plain_error(
            "internal",
            "the record types failed to load".to_owned(),
        )),
    }
}

/// The check a records panel's file gets in place of the source cap: a static panel's source is
/// refused past [`SOURCE_MAX_BYTES`], a records file is checked as a loader's result is.
fn content_error(renderer: Renderer, content: &str) -> Option<PanelError> {
    match renderer {
        Renderer::Records => records_error(content),
        Renderer::Web => None,
        Renderer::Mermaid | Renderer::Markdown => {
            (content.len() > SOURCE_MAX_BYTES).then(|| too_large_source(content.len() as u64))
        }
    }
}

fn too_large_frame(encoded: usize) -> PanelError {
    plain_error(
        "too_large",
        format!(
            "the source can't be sent in one frame: its panel reply would be {encoded} bytes; the limit is {MAX_FRAME_LEN}"
        ),
    )
}

/// What the core checks make of a source read from disk: the source to serve, and why it
/// failed, if it did.
fn outside_source(
    space: &SpaceId,
    id: &str,
    renderer: Renderer,
    bytes: Vec<u8>,
) -> (String, Option<PanelError>) {
    if renderer != Renderer::Records && bytes.len() > SOURCE_MAX_BYTES {
        return (String::new(), Some(too_large_source(bytes.len() as u64)));
    }
    match String::from_utf8(bytes) {
        Err(_) => (
            String::new(),
            Some(plain_error(
                "invalid_utf8",
                "the content is not valid UTF-8".to_owned(),
            )),
        ),
        Ok(text) => {
            if renderer == Renderer::Records {
                if let Some(error) = records_error(&text) {
                    return (String::new(), Some(error));
                }
            }
            let encoded = panel_reply_len(space, id, renderer, &text);
            if encoded > MAX_FRAME_LEN as usize {
                (String::new(), Some(too_large_frame(encoded)))
            } else {
                (text, None)
            }
        }
    }
}

fn file_path(id: &str, file: &str) -> String {
    format!(".workspace/{PANELS_DIR}/{id}/{file}")
}

type Debounce = BTreeMap<String, (Millis, Millis)>;

fn bump(map: &mut Debounce, id: &str, now: Millis) {
    let entry = map.entry(id.to_owned()).or_insert((now, now));
    entry.1 = now;
}

struct SpaceState {
    id: SpaceId,
    timing: PanelTiming,
    listed: bool,
    loaded: bool,
    listing_failed: Option<String>,
    list_note: Option<String>,
    over_hundred: bool,
    relist_at: Option<Millis>,
    relist_debounce: Option<(Millis, Millis)>,
    folders: BTreeMap<String, FolderState>,
    /// The panel folders the last listing found, less those deleted since. A folder isn't kept
    /// as empty or as not read unless it is one of these: its read may come after it went.
    on_disk: BTreeSet<String>,
    records: BTreeMap<String, Record>,
    selection_incarnation: u64,
    /// Typed observations survive shadow release and partial omission, independently of
    /// the ordinary folder state.
    selection_symlinks: BTreeSet<String>,
    skipped: BTreeMap<String, String>,
    reading: BTreeMap<String, Parsed>,
    debounce: Debounce,
    reread_at: BTreeMap<String, Millis>,
    deferred: BTreeSet<String>,
    reads_out: BTreeMap<String, WorkspaceReads>,
    removed: VecDeque<RemovedId>,
    /// Scratch folders of this space waiting for its first listing, or for workspace reads that
    /// may still free a slot. `loaded` waits until this is empty.
    waiting_scratch: Vec<ScratchDir>,
    /// Scratch folders of this space whose files are being read.
    scratch_reading: BTreeMap<String, ScratchLoad>,
    /// The space rests: no followed file is read for a change or to try again.
    follow_rests: bool,
}

type Signature = (BTreeMap<String, String>, Option<String>);

impl SpaceState {
    fn new(id: SpaceId, timing: PanelTiming) -> SpaceState {
        SpaceState {
            id,
            timing,
            listed: false,
            loaded: false,
            listing_failed: None,
            list_note: None,
            over_hundred: false,
            relist_at: None,
            relist_debounce: None,
            folders: BTreeMap::new(),
            on_disk: BTreeSet::new(),
            records: BTreeMap::new(),
            selection_incarnation: 0,
            selection_symlinks: BTreeSet::new(),
            skipped: BTreeMap::new(),
            reading: BTreeMap::new(),
            debounce: BTreeMap::new(),
            reread_at: BTreeMap::new(),
            deferred: BTreeSet::new(),
            reads_out: BTreeMap::new(),
            removed: VecDeque::new(),
            waiting_scratch: Vec::new(),
            scratch_reading: BTreeMap::new(),
            follow_rests: false,
        }
    }

    fn list_error(&self) -> Option<String> {
        match &self.listing_failed {
            Some(detail) => Some(format!("Couldn't list .workspace/{PANELS_DIR} ({detail})")),
            None => self.list_note.clone(),
        }
    }

    fn signature(&self) -> Signature {
        (self.skipped.clone(), self.list_error())
    }

    fn debounce_due(&self, range: (Millis, Millis)) -> Millis {
        let by_quiet = range.1.saturating_add(Millis(self.timing.debounce_ms));
        let by_wait = range.0.saturating_add(Millis(self.timing.max_wait_ms));
        by_quiet.min(by_wait)
    }

    /// When a changed panel folder is read. The sites of a web panel are part of its page, which
    /// is read sooner than another panel's files.
    fn panel_due(&self, id: &str, range: (Millis, Millis)) -> Millis {
        let web = |rec: &Record| matches!(rec.file.body, PanelBody::Web(_));
        let due = self.debounce_due(range);
        if self.records.get(id).is_some_and(web) {
            return due.min(range.1.saturating_add(Millis(PAGE_QUIET_MS)));
        }
        due
    }

    fn update_loaded(&mut self, scratch: &ScratchGlobal) {
        let scratch_settled = scratch.list_failed.is_some()
            || (scratch.done()
                && self.waiting_scratch.is_empty()
                && self.scratch_reading.is_empty());
        if !self.loaded
            && self.listed
            && !self.folders.values().any(|f| *f == FolderState::Reading)
            && self.reading.is_empty()
            && scratch_settled
        {
            self.loaded = true;
        }
    }

    /// The panels the space holds or has promised to: folders holding a panel or being read
    /// (an empty folder only while a read of it is out), symlinked folders, live Scratch records and Scratch folders being read. Every admission
    /// path checks this one budget, so a read that is asked for but not yet answered already
    /// takes its place.
    fn held(&self) -> usize {
        self.held_with(true)
    }

    /// `held`, with or without the workspace reads that are out. Without them it is what the
    /// space keeps whichever way those reads end: a read that finds no `panel.json` frees its slot.
    fn held_with(&self, reads: bool) -> usize {
        let folders = self
            .folders
            .iter()
            .filter(|(id, state)| match state {
                FolderState::Panel | FolderState::Unreadable | FolderState::Symlink => true,
                FolderState::Reading => reads,
                FolderState::Empty => reads && self.reads_out.contains_key(id.as_str()),
                FolderState::NotRead | FolderState::Shadowed { .. } => false,
            })
            .count();
        let scratch = self
            .records
            .values()
            .filter(|rec| rec.lifetime == Lifetime::Scratch && rec.live())
            .count();
        folders + scratch + self.scratch_reading.len()
    }

    /// `held`, at least 100 when the listing had more.
    fn count(&self) -> usize {
        self.count_with(true)
    }

    fn count_with(&self, reads: bool) -> usize {
        let count = self.held_with(reads);
        if self.over_hundred {
            count.max(MAX_PANELS)
        } else {
            count
        }
    }

    fn id_taken(&self, id: &str) -> bool {
        let folder = matches!(
            self.folders.get(id),
            Some(
                FolderState::Panel
                    | FolderState::Unreadable
                    | FolderState::Symlink
                    | FolderState::Reading
                    | FolderState::NotRead
                    | FolderState::Shadowed { .. }
            )
        );
        folder || self.records.contains_key(id) || self.reading.contains_key(id)
    }

    fn view_of(&self, id: &str, rec: &Record) -> PanelView {
        PanelView {
            space: self.id.clone(),
            id: id.to_owned(),
            lifetime: rec.lifetime,
            file: shown_file(&rec.file),
            revision: rec.revision,
            state: rec.state,
            error: if rec.live() { rec.error.clone() } else { None },
            followed_problem: rec
                .follow
                .problem_beside_text()
                .filter(|_| rec.live())
                .cloned(),
            file_error: rec.file_error.clone(),
            dropped: rec.dropped,
            read_only: rec.read_only,
        }
    }

    fn removed_view(&self, entry: &RemovedId) -> PanelView {
        PanelView {
            space: self.id.clone(),
            id: entry.id.clone(),
            lifetime: entry.lifetime,
            file: shown_file(&entry.file),
            revision: entry.revision,
            state: PanelState::Removed,
            error: None,
            followed_problem: None,
            file_error: None,
            dropped: None,
            read_only: false,
        }
    }

    fn remembered(&self, id: &str) -> Option<&RemovedId> {
        self.removed.iter().find(|entry| entry.id == id)
    }

    fn remember(&mut self, id: &str, lifetime: Lifetime, file: ViewPanelFile, revision: u64) {
        self.forget(id);
        self.removed.push_back(RemovedId {
            id: id.to_owned(),
            lifetime,
            file,
            revision,
        });
        while self.removed.len() > REMOVED_IDS_MAX {
            self.removed.pop_front();
        }
    }

    fn forget(&mut self, id: &str) {
        self.removed.retain(|entry| entry.id != id);
    }

    fn changed(&mut self, out: &mut Out, id: &str) {
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        let was_plugin = std::mem::replace(
            &mut rec.wire_plugin,
            matches!(rec.file.body, PanelBody::Plugin(_)),
        );
        let (revision, state) = (rec.revision, rec.state);
        match rec.file.body.renderer() {
            None if was_plugin => out.events.push(PanelEvent::PluginChanged {
                space: self.id.clone(),
                panel: id.to_owned(),
            }),
            None => out.events.push(PanelEvent::Changed {
                space: self.id.clone(),
                panel: id.to_owned(),
                revision,
                state: PanelState::Removed,
            }),
            Some(renderer) => {
                out.marks.push((
                    out.events.len(),
                    PanelMark {
                        revision,
                        state,
                        error: if rec.live() { rec.error.clone() } else { None },
                        persistent: rec.lifetime == Lifetime::Persistent && !rec.pinning,
                        renderer,
                        created_by: rec.file.created_by.clone(),
                    },
                ));
                out.events.push(PanelEvent::Changed {
                    space: self.id.clone(),
                    panel: id.to_owned(),
                    revision,
                    state,
                });
            }
        }
    }

    /// The event for a panel dropped from the space's records: a removal for a static panel,
    /// and a change nobody is told about for a plugin panel.
    fn dropped_event(&self, id: &str, rec: &Record) -> PanelEvent {
        match rec.file.body {
            PanelBody::Plugin(_) if rec.wire_plugin => PanelEvent::PluginChanged {
                space: self.id.clone(),
                panel: id.to_owned(),
            },
            PanelBody::Static(_)
            | PanelBody::Plugin(_)
            | PanelBody::File(_)
            | PanelBody::Web(_) => PanelEvent::Changed {
                space: self.id.clone(),
                panel: id.to_owned(),
                revision: rec.revision,
                state: PanelState::Removed,
            },
        }
    }

    fn emit_read(&mut self, out: &mut Out, id: &str, file: &'static str) {
        self.reads_out
            .entry(id.to_owned())
            .or_default()
            .pending
            .push_back(file);
        out.effects.push(PanelEffect::Read {
            at: PanelFolder::Workspace {
                space: self.id.clone(),
                panel: id.to_owned(),
            },
            file,
        });
    }

    fn log(&self, out: &mut Out, text: String) {
        out.effects.push(PanelEffect::Log { text });
    }

    /// The gate for a call about `id` when the space holds no such record.
    fn missing(
        &self,
        scratch: &ScratchGlobal,
        id: &str,
        answer: Missing,
    ) -> Result<PanelView, PanelApiError> {
        if let Some(detail) = &self.listing_failed {
            return Err(PanelApiError::ListingFailed {
                detail: detail.clone(),
            });
        }
        if !self.loaded {
            return Err(PanelApiError::SpaceLoading);
        }
        if let Some(entry) = self.remembered(id) {
            return match answer {
                Missing::Get | Missing::Close => Ok(self.removed_view(entry)),
                Missing::Refuse => Err(PanelApiError::Removed { id: id.to_owned() }),
            };
        }
        if let Some(detail) = &scratch.list_failed {
            return Err(scratch_list_refusal(detail));
        }
        if self.scratch_loading(scratch, Some(id)) {
            return Err(PanelApiError::SpaceLoading);
        }
        Err(PanelApiError::UnknownPanel { id: id.to_owned() })
    }

    // ---- validation

    /// Starts validating the record's current source. `core_error` is what the core's own
    /// checks found; Markdown ends validated at once and Mermaid is queued. A file panel's state
    /// comes from what was read of its file.
    fn begin_validation(&mut self, out: &mut Out, id: &str, core_error: Option<PanelError>) {
        let renderer = {
            let Some(rec) = self.records.get_mut(id) else {
                return;
            };
            rec.core_error = core_error.clone();
            rec.state = PanelState::Validating;
            rec.error = None;
            rec.wants_check = false;
            rec.retries_done = 0;
            rec.check_retry_at = None;
            rec.closed = false;
            rec.reopen_wanted = false;
            rec.reopen_refused = None;
            rec.file.body.renderer()
        };
        if self.settle_followed(out, id) {
            self.changed(out, id);
            return;
        }
        let Some(renderer) = renderer else {
            // A plugin panel has no source to check; it is usable as soon as its file is read.
            if let Some(rec) = self.records.get_mut(id) {
                rec.core_error = None;
                rec.state = PanelState::Validated;
            }
            self.changed(out, id);
            return;
        };
        self.changed(out, id);
        if let Some(rec) = self.records.get_mut(id) {
            match core_error {
                Some(error) => {
                    rec.state = PanelState::Failed;
                    rec.error = Some(error);
                }
                None => match renderer {
                    Renderer::Markdown | Renderer::Records | Renderer::Web => {
                        rec.state = PanelState::Validated
                    }
                    Renderer::Mermaid => {
                        rec.wants_check = true;
                        out.enqueue((self.id.clone(), id.to_owned()));
                        return;
                    }
                },
            }
        }
        self.changed(out, id);
    }

    // ---- create, update, close, remove, pin

    fn create(
        &mut self,
        out: &mut Out,
        create: PanelCreate,
        ids: &mut dyn IdSource,
        wall_ms: u64,
        placement: impl FnOnce() -> Result<(), PanelApiError>,
        guard: impl FnOnce(&PluginPanelFile) -> Result<(), PanelApiError>,
    ) -> Result<CreateOutcome, PanelApiError> {
        if let Some(detail) = &self.listing_failed {
            return Err(PanelApiError::ListingFailed {
                detail: detail.clone(),
            });
        }
        if !self.loaded {
            return Err(PanelApiError::SpaceLoading);
        }
        if create.lifetime == Lifetime::Scratch && create.body.renderer().is_none() {
            return Err(PanelApiError::InvalidPluginField {
                field: "lifetime",
                why: "a plugin panel is persistent".to_owned(),
            });
        }
        if create.lifetime == Lifetime::Scratch && matches!(create.body, PanelBody::File(_)) {
            return Err(invalid_field("lifetime", FILE_LIFETIME_RULE));
        }
        if create.lifetime == Lifetime::Scratch && matches!(create.body, PanelBody::Web(_)) {
            return Err(invalid_field("lifetime", WEB_LIFETIME_RULE));
        }
        if create.lifetime == Lifetime::Persistent
            && create.body.renderer() == Some(Renderer::Records)
        {
            return Err(invalid_field("lifetime", RECORDS_LIFETIME_RULE));
        }
        if create.lifetime == Lifetime::Scratch {
            if let Some(detail) = &out.scratch.list_failed {
                return Err(scratch_list_refusal(detail));
            }
        }
        if self.scratch_loading(&out.scratch, None) {
            return Err(PanelApiError::SpaceLoading);
        }
        if let Some(title) = &create.title {
            if !valid_title(title) {
                return Err(invalid_field("title", TITLE_RULE));
            }
        }
        if let Some(key) = &create.idempotency_key {
            if !valid_idempotency_key(key) {
                return Err(invalid_field("idempotency_key", KEY_RULE));
            }
        }
        if let Some(created_by) = &create.created_by {
            if let Some((field, rule)) = created_by_refusal(created_by) {
                return Err(invalid_field(field, rule));
            }
        }
        if let Some(tile) = &create.placement {
            if !valid_placement(tile) {
                return Err(invalid_field("placement", PLACEMENT_RULE));
            }
        }
        if let Some(key) = &create.idempotency_key {
            let same = self.records.iter().find(|(_, rec)| {
                rec.live() && rec.file.idempotency_key.as_deref() == Some(key.as_str())
            });
            if let Some((id, rec)) = same {
                return Ok(CreateOutcome {
                    view: self.view_of(id, rec),
                    created: false,
                    same_file: false,
                });
            }
        }
        let followed = match &create.body {
            PanelBody::File(path) => Some(path.clone()),
            PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
        };
        let same_file = |view| CreateOutcome {
            view,
            created: false,
            same_file: true,
        };
        if let Some(view) = followed
            .as_ref()
            .and_then(|path| self.live_file_panel(path))
        {
            return Ok(same_file(view));
        }
        placement()?;
        if let Some(id) = followed
            .as_ref()
            .and_then(|path| self.closed_file_panel(path))
        {
            return self.show_closed(out, &id, ids).map(same_file);
        }
        let file = ViewPanelFile {
            body: create.body,
            title: create.title,
            idempotency_key: create.idempotency_key,
            created_by: create.created_by,
            placement: create.placement,
        };
        if let Some(id) = &create.id {
            if let Some(why) = panel_folder_refusal(id) {
                return Err(PanelApiError::InvalidId { why });
            }
            if self.id_taken(id) {
                return Err(PanelApiError::IdTaken { id: id.clone() });
            }
        }
        let plugin = matches!(file.body, PanelBody::Plugin(_));
        if plugin {
            let count = self.count();
            if count >= MAX_PANELS {
                return Err(PanelApiError::PanelLimit {
                    count,
                    limit: MAX_PANELS,
                });
            }
            plugin_file_size(&file, "params")?;
            if let PanelBody::Plugin(candidate) = &file.body {
                guard(candidate)?;
            }
        }
        let id = match create.id {
            Some(id) => id,
            None => loop {
                let id = format!("panel-{}", ids.take_id());
                if !self.id_taken(&id) && valid_panel_folder(&id) {
                    break id;
                }
            },
        };
        if !plugin {
            let count = self.count();
            if count >= MAX_PANELS {
                return Err(PanelApiError::PanelLimit {
                    count,
                    limit: MAX_PANELS,
                });
            }
        }
        if let PanelBody::Static(renderer) = file.body {
            let encoded = panel_reply_len(&self.id, &id, renderer, &create.content);
            if encoded > MAX_FRAME_LEN as usize {
                return Err(PanelApiError::TooLarge { encoded });
            }
        }
        if matches!(file.body, PanelBody::Web(_)) {
            index_size(&create.content)?;
            plugin_file_size(&file, "hosts")?;
        }

        let revision = ids.take_id();
        let mut index = None;
        let content = match file.body {
            PanelBody::Static(_) => create.content,
            PanelBody::Web(_) => {
                index = Some(create.content);
                String::new()
            }
            PanelBody::Plugin(_) | PanelBody::File(_) => String::new(),
        };
        let core_error = file
            .body
            .renderer()
            .and_then(|renderer| content_error(renderer, &content));
        let content_name = content_name(&file.body);
        let mut rec = Record::new(file, content, revision);
        rec.hidden = core_error.is_some();
        rec.pending.extend(content_name);
        rec.pending
            .extend(index.is_some().then_some(PAGE_INDEX_FILE));
        rec.index = index;
        rec.pending.insert(PANEL_FILE);
        self.forget(&id);
        self.skipped.remove(&id);
        match create.lifetime {
            Lifetime::Persistent => {
                self.folders.insert(id.clone(), FolderState::Panel);
            }
            Lifetime::Scratch => {
                rec.lifetime = Lifetime::Scratch;
                rec.pending.insert(SCRATCH_FILE);
                let stamp = Stamp {
                    space: self.id.clone(),
                    changed_at_ms: wall_ms,
                };
                out.scratch.stamped.insert(self.scratch_dir(&id), stamp);
            }
        }
        self.records.insert(id.clone(), rec);
        self.service(out, &id);
        self.begin_validation(out, &id, core_error);
        self.view_now(&id).map(|view| CreateOutcome {
            view,
            created: true,
            same_file: false,
        })
    }

    fn view_now(&self, id: &str) -> Result<PanelView, PanelApiError> {
        match self.records.get(id) {
            Some(rec) => Ok(self.view_of(id, rec)),
            None => Err(PanelApiError::UnknownPanel { id: id.to_owned() }),
        }
    }

    fn update(
        &mut self,
        out: &mut Out,
        id: &str,
        update: PanelUpdate,
        hosts: Option<PageHosts>,
        ids: &mut dyn IdSource,
        wall_ms: u64,
    ) -> Result<PanelView, PanelApiError> {
        let Some(rec) = self.records.get(id) else {
            return self.missing(&out.scratch, id, Missing::Refuse);
        };
        if !rec.live() {
            return Err(PanelApiError::Removed { id: id.to_owned() });
        }
        if update.content.is_some() && rec.file.body.renderer().is_none() {
            return Err(PanelApiError::InvalidPluginField {
                field: "content",
                why: "a plugin panel has no content; its data comes from its loader".to_owned(),
            });
        }
        if update.content.is_some() && rec.file.body.renderer() == Some(Renderer::Records) {
            return Err(invalid_field("content", RECORDS_CONTENT_RULE));
        }
        if update.content.is_some() && matches!(rec.file.body, PanelBody::File(_)) {
            return Err(invalid_field("content", FILE_CONTENT_RULE));
        }
        let web = matches!(rec.file.body, PanelBody::Web(_));
        if hosts.is_some() && !web {
            return Err(invalid_field("hosts", "goes only with a web panel"));
        }
        if rec.read_only {
            return Err(PanelApiError::ReadOnly);
        }
        if let Some(unread) = &rec.unread {
            return Err(unread_refusal(id, unread));
        }
        if let Some(Some(title)) = &update.title {
            if !valid_title(title) {
                return Err(invalid_field("title", TITLE_RULE));
            }
        }
        if update.content.is_none() && update.title.is_none() && hosts.is_none() {
            return Err(invalid_field(
                "update",
                "must change the content or the title, or a web panel's hosts",
            ));
        }
        if update.title.is_some() || hosts.is_some() {
            if let Some(reason) = &rec.invalid {
                return Err(PanelApiError::PanelFileInvalid {
                    reason: reason.clone(),
                });
            }
        }
        if let (Some(content), Some(renderer)) = (&update.content, rec.file.body.renderer()) {
            let encoded = panel_reply_len(&self.id, id, renderer, content);
            if encoded > MAX_FRAME_LEN as usize {
                return Err(PanelApiError::TooLarge { encoded });
            }
        }
        if let (Some(title), PanelBody::Plugin(_)) = (&update.title, &rec.file.body) {
            let mut file = rec.file.clone();
            file.title = title.clone();
            plugin_file_size(&file, "title")?;
        }
        if web {
            let mut file = rec.file.clone();
            if let Some(title) = &update.title {
                file.title = title.clone();
            }
            if let Some(hosts) = &hosts {
                file.body = PanelBody::Web(hosts.clone());
            }
            let field = if hosts.is_some() { "hosts" } else { "title" };
            plugin_file_size(&file, field)?;
            index_size(update.content.as_deref().unwrap_or_default())?;
        }

        let revision = ids.take_id();
        let mut core_error = None;
        let dir = self.scratch_dir(id);
        if let Some(rec) = self.records.get_mut(id) {
            if rec.lifetime == Lifetime::Scratch || rec.pinning {
                if let Some(stamp) = out.scratch.stamped.get_mut(&dir) {
                    stamp.changed_at_ms = wall_ms;
                }
                if rec.lifetime == Lifetime::Scratch {
                    rec.pending.insert(SCRATCH_FILE);
                }
            }
            rec.revision = revision;
            rec.dropped = None;
            rec.save_retry_at = None;
            core_error = rec.core_error.clone();
            if web {
                if let Some(content) = update.content {
                    rec.index = Some(content);
                    rec.pending.insert(PAGE_INDEX_FILE);
                }
            } else if let Some(content) = update.content {
                core_error = rec
                    .file
                    .body
                    .renderer()
                    .and_then(|renderer| content_error(renderer, &content));
                rec.hidden = core_error.is_some();
                rec.source = content;
                rec.pending.extend(rec.content());
            }
            if let Some(title) = update.title {
                if rec.file.title != title {
                    rec.file.title = title;
                    rec.pending.insert(PANEL_FILE);
                }
            }
            if let Some(body) = hosts.map(PanelBody::Web) {
                // Written even when it says so already: the sites widen once this save has landed.
                rec.file.body = body;
                rec.pending.insert(PANEL_FILE);
            }
        }
        self.service(out, id);
        self.begin_validation(out, id, core_error);
        self.view_now(id)
    }

    /// Makes the local changes panel `id` show `worktree`, its `panel.json`'s parameter.
    fn show_worktree(
        &mut self,
        out: &mut Out,
        id: &str,
        worktree: Option<&str>,
        ids: &mut dyn IdSource,
        wall_ms: u64,
    ) -> Result<PanelView, PanelApiError> {
        let Some(rec) = self.records.get(id) else {
            return self.missing(&out.scratch, id, Missing::Refuse);
        };
        if !rec.live() {
            return Err(PanelApiError::Removed { id: id.to_owned() });
        }
        if rec.read_only {
            return Err(PanelApiError::ReadOnly);
        }
        if let Some(unread) = &rec.unread {
            return Err(unread_refusal(id, unread));
        }
        if let Some(reason) = &rec.invalid {
            return Err(PanelApiError::PanelFileInvalid {
                reason: reason.clone(),
            });
        }
        let mut file = rec.file.clone();
        let params = match &mut file.body {
            PanelBody::Plugin(plugin) if is_changes_reference(&plugin.reference) => {
                &mut plugin.params
            }
            _ => {
                let why = "only a local changes panel shows a worktree";
                return Err(invalid_field("worktree", why));
            }
        };
        match worktree {
            Some(path) => params.insert(WORKTREE_PARAM.to_owned(), path.into()),
            None => params.remove(WORKTREE_PARAM),
        };
        if file == rec.file {
            return self.view_now(id);
        }
        plugin_file_size(&file, "worktree")?;

        let revision = ids.take_id();
        let dir = self.scratch_dir(id);
        if let Some(rec) = self.records.get_mut(id) {
            if rec.lifetime == Lifetime::Scratch || rec.pinning {
                if let Some(stamp) = out.scratch.stamped.get_mut(&dir) {
                    stamp.changed_at_ms = wall_ms;
                }
                if rec.lifetime == Lifetime::Scratch {
                    rec.pending.insert(SCRATCH_FILE);
                }
            }
            rec.revision = revision;
            rec.dropped = None;
            rec.save_retry_at = None;
            rec.file = file;
            rec.pending.insert(PANEL_FILE);
        }
        self.service(out, id);
        self.view_now(id)
    }

    /// Closes the panel. With `expected`, a panel at any other revision is refused first, before
    /// anything is changed or deleted.
    fn close(
        &mut self,
        out: &mut Out,
        id: &str,
        expected: Option<u64>,
    ) -> Result<PanelView, PanelApiError> {
        let Some(rec) = self.records.get_mut(id) else {
            let view = self.missing(&out.scratch, id, Missing::Close)?;
            return match expected {
                Some(revision) if revision != view.revision => Err(PanelApiError::StalePanel {
                    id: id.to_owned(),
                    revision,
                }),
                _ => Ok(view),
            };
        };
        if let Some(revision) = expected.filter(|revision| *revision != rec.revision) {
            return Err(PanelApiError::StalePanel {
                id: id.to_owned(),
                revision,
            });
        }
        if !rec.live() {
            return self.view_now(id);
        }
        if rec.lifetime == Lifetime::Scratch {
            return self.end_scratch(out, id);
        }
        rec.state = PanelState::Removed;
        rec.closed = true;
        rec.drop_followed();
        rec.selection_member = None;
        // What is dropped here is written if the panel is shown again as it is kept.
        rec.save_failed |= rec.pending.contains(PANEL_FILE);
        rec.drop_pending();
        rec.save_retry_at = None;
        rec.wants_check = false;
        rec.check_retry_at = None;
        self.changed(out, id);
        self.view_now(id)
    }

    /// Asks for a closed panel's files to be read again, as a load does. The panel is shown
    /// again, or the refusal is kept for [`SpaceState::reopen_refusal`], once the reads are
    /// applied.
    fn reopen(&mut self, out: &mut Out, id: &str) -> Result<(), PanelApiError> {
        let Some(rec) = self.records.get_mut(id) else {
            return self.missing(&out.scratch, id, Missing::Refuse).map(drop);
        };
        if rec.live() {
            return Err(PanelApiError::NotReopened {
                id: id.to_owned(),
                why: ReopenRefusal::Open,
            });
        }
        if !rec.closed {
            return Err(PanelApiError::Removed { id: id.to_owned() });
        }
        rec.reopen_wanted = true;
        rec.reopen_refused = None;
        self.request_read(out, id);
        Ok(())
    }

    /// How a reopen ended, once its reads were applied.
    fn reopen_outcome(&mut self, id: &str) -> Result<PanelView, PanelApiError> {
        let Some(rec) = self.records.get_mut(id) else {
            return if self.remembered(id).is_some() {
                Err(PanelApiError::NotReopened {
                    id: id.to_owned(),
                    why: ReopenRefusal::Missing,
                })
            } else {
                Err(PanelApiError::UnknownPanel { id: id.to_owned() })
            };
        };
        rec.reopen_wanted = false;
        let refused = rec.reopen_refused.take();
        if rec.live() {
            return self.view_now(id);
        }
        Err(PanelApiError::NotReopened {
            id: id.to_owned(),
            why: refused.unwrap_or(ReopenRefusal::NotRead),
        })
    }

    fn remove(&mut self, out: &mut Out, id: &str) -> Result<PanelView, PanelApiError> {
        let Some(rec) = self.records.get(id) else {
            return self.missing(&out.scratch, id, Missing::Close);
        };
        if !rec.live() {
            return self.view_now(id);
        }
        if rec.read_only {
            return Err(PanelApiError::ReadOnly);
        }
        if let Some(unread) = &rec.unread {
            return Err(unread_refusal(id, unread));
        }
        if rec.lifetime == Lifetime::Scratch {
            return self.end_scratch(out, id);
        }
        let (file, revision) = (rec.file.clone(), rec.revision);
        if let Some(rec) = self.records.get_mut(id) {
            rec.before_remove = Some((rec.state, rec.error.take()));
            rec.state = PanelState::Removed;
            rec.drop_pending();
            rec.save_retry_at = None;
            rec.wants_check = false;
            rec.check_retry_at = None;
            rec.closed = false;
            rec.delete_wanted = true;
        }
        self.remember(id, Lifetime::Persistent, file, revision);
        self.changed(out, id);
        self.service(out, id);
        self.view_now(id)
    }

    // ---- saving

    /// Starts the next Delete or Save of a panel, if it may run now.
    fn service(&mut self, out: &mut Out, id: &str) {
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        if rec.busy.is_some() || rec.unread.is_some() || rec.read_only {
            return;
        }
        if rec.lifetime == Lifetime::Scratch {
            self.service_scratch(out, id);
            return;
        }
        let at = PanelFolder::Workspace {
            space: self.id.clone(),
            panel: id.to_owned(),
        };
        if rec.delete_wanted {
            rec.delete_wanted = false;
            let ticket = out.ticket(&self.id, id, OpKind::Remove);
            rec.busy = Some(ticket);
            out.effects.push(PanelEffect::Delete {
                ticket,
                at,
                files: match rec.content() {
                    Some(content) => vec![(PANEL_FILE, rec.known.0), (content, rec.known.1)],
                    None => vec![(PANEL_FILE, rec.known.0)],
                },
            });
            self.abandon_reads(id);
            return;
        }
        if !rec.live() {
            return;
        }
        if rec.invalid.is_some() {
            rec.pending.remove(PANEL_FILE);
        }
        if rec.pending.is_empty() {
            return;
        }
        let content = rec.content();
        let create = rec.is_create_save();
        let mut files = Vec::new();
        if let Some(content) = content.filter(|content| rec.pending.contains(content)) {
            files.push(FileWrite {
                file: content,
                bytes: rec.source.as_bytes().to_vec(),
                expected: if create { None } else { Some(rec.known.1) },
            });
        }
        if let Some(index) = &rec.index {
            files.push(FileWrite {
                file: PAGE_INDEX_FILE,
                bytes: index.as_bytes().to_vec(),
                expected: None,
            });
        }
        if rec.pending.contains(PANEL_FILE) {
            files.push(FileWrite {
                file: PANEL_FILE,
                bytes: encode_view_panel(&rec.file),
                expected: Some(rec.known.0),
            });
        }
        rec.save_retry_at = None;
        let ticket = out.ticket(&self.id, id, OpKind::Save);
        rec.busy = Some(ticket);
        out.effects.push(PanelEffect::Save { ticket, at, files });
        self.abandon_reads(id);
    }

    /// A Save or Delete of the panel starts: a half-read pair is dropped, the results of the
    /// reads already asked for are never applied, and the folder is read again once the report
    /// is applied.
    fn abandon_reads(&mut self, id: &str) {
        let half = self.reading.remove(id).is_some();
        if let Some(reads) = self.reads_out.get_mut(id) {
            reads.abandoned = reads.pending.len();
        }
        if half || self.reads_out.contains_key(id) {
            self.deferred.insert(id.to_owned());
        }
    }

    /// Reads `panel.json` of a folder the store holds a record for, or defers the read until
    /// the record's save or delete ends.
    fn request_read(&mut self, out: &mut Out, id: &str) {
        if let Some(rec) = self.records.get(id) {
            if rec.lifetime == Lifetime::Persistent {
                if rec.busy.is_some() || rec.delete_wanted {
                    self.deferred.insert(id.to_owned());
                } else if self.folders.get(id) == Some(&FolderState::Symlink) {
                    self.drop_persistent(out, id);
                } else {
                    self.emit_read(out, id, PANEL_FILE);
                }
                return;
            }
        }
        if self.scratch_held(id) {
            let symlink = self.shadow_symlink(id);
            self.shadow(id, symlink);
            if !self.on_disk.contains(id) {
                // The change may be that the folder went.
                self.list(out);
            }
            return;
        }
        match self.folders.get(id).copied() {
            Some(FolderState::Symlink | FolderState::Reading | FolderState::Shadowed { .. }) => {}
            Some(FolderState::Panel | FolderState::Unreadable) => {
                self.emit_read(out, id, PANEL_FILE)
            }
            Some(FolderState::Empty) if self.count() < MAX_PANELS => {
                self.emit_read(out, id, PANEL_FILE);
            }
            Some(FolderState::Empty | FolderState::NotRead) | None => self.first_sight(out, id),
        }
    }

    /// A folder no listing found isn't noted as not read in a full space: it may be gone, so the
    /// space is listed instead.
    fn first_sight(&mut self, out: &mut Out, id: &str) {
        let held = self.count();
        if held < MAX_PANELS || self.on_disk.contains(id) {
            self.admit_folder(out, id, held);
        } else {
            self.folders.remove(id);
            self.list(out);
        }
    }

    /// Asks for a listing, unless one is about to start.
    fn list(&self, out: &mut Out) {
        let list = PanelEffect::ListWorkspace {
            space: self.id.clone(),
        };
        if !out.effects.contains(&list) {
            out.effects.push(list);
        }
    }

    /// A folder the store doesn't read yet becomes `Reading` while the space holds fewer than
    /// 100 panels, counting the reads already asked for. Otherwise it gets the 100-folder reason.
    fn admit_folder(&mut self, out: &mut Out, id: &str, held: usize) {
        if held < MAX_PANELS {
            self.folders.insert(id.to_owned(), FolderState::Reading);
            self.skipped.remove(id);
            self.emit_read(out, id, PANEL_FILE);
        } else {
            self.folders.insert(id.to_owned(), FolderState::NotRead);
            self.skipped
                .insert(id.to_owned(), HUNDRED_REASON.to_owned());
        }
    }

    fn release_deferred(&mut self, out: &mut Out, id: &str) {
        if self.deferred.remove(id) {
            self.request_read(out, id);
        }
    }

    fn apply_report(
        &mut self,
        out: &mut Out,
        id: &str,
        ticket: SaveTicket,
        op: OpKind,
        report: SaveReport,
        now: Millis,
    ) {
        match op {
            OpKind::Save => self.saved(out, id, report, now),
            OpKind::Remove => self.deleted(out, id, report),
            OpKind::ScratchSave => self.scratch_saved(out, id, ticket, report, now),
            OpKind::Cleanup => self.cleanup_ended(id, report, out),
            OpKind::ScratchGone { .. } => {}
        }
    }

    /// A Save ended. Every file it wrote leaves `pending`, so an update made while the Save was
    /// in flight would never be written. None can be: the server takes a panel call only while
    /// the panel lane is idle (`rpc/server.rs`, `panel_call`). Revisit if that changes.
    fn saved(&mut self, out: &mut Out, id: &str, report: SaveReport, now: Millis) {
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        let creating = rec.is_create_save();
        rec.busy = None;
        for (file, hash) in &report.written {
            if *file == PANEL_FILE {
                rec.known.0 = FileMark::Hash(*hash);
            } else if *file == PAGE_INDEX_FILE {
                rec.index = None;
            } else {
                rec.known.1 = FileMark::Hash(*hash);
            }
            rec.pending.remove(file);
        }
        if rec.pinning {
            self.pin_ended(out, id, report, now);
            return;
        }
        if creating {
            rec.admit_selection(
                &mut self.selection_incarnation,
                self.selection_symlinks.contains(id),
            );
        }
        let create_conflict = matches!(&report.end, SaveEnd::Conflict { file } if matches!(*file, PANEL_FILE | PAGE_INDEX_FILE))
            && rec.is_create_save();
        match report.end {
            SaveEnd::Done => {
                if rec.save_failed {
                    rec.save_failed = false;
                    rec.file_error = None;
                    self.changed(out, id);
                }
                self.service(out, id);
                self.release_deferred(out, id);
            }
            SaveEnd::Conflict { .. } if create_conflict => {
                self.create_gives_way(out, id);
            }
            SaveEnd::Conflict { .. } if rec.delete_wanted => {
                self.service(out, id);
                self.release_deferred(out, id);
            }
            SaveEnd::Conflict { .. } => {
                rec.conflict_read = true;
                self.deferred.remove(id);
                self.emit_read(out, id, PANEL_FILE);
            }
            SaveEnd::Failed { file, error } => {
                let text = match error {
                    StoreError::ReadOnly(detail) => format!(
                        "Can't write .workspace/ ({detail}). The change isn't saved, and is lost if the daemon restarts."
                    ),
                    other => format!(
                        "Couldn't save {} ({}); retrying.",
                        file_path(id, file),
                        store_error_detail(other)
                    ),
                };
                rec.file_error = Some(text);
                rec.save_failed = true;
                rec.save_retry_at = Some(now.saturating_add(Millis(self.timing.retry_ms)));
                self.changed(out, id);
                self.release_deferred(out, id);
            }
        }
    }

    /// A create found a `panel.json`, or a page: the record is dropped as an outside removal drops it, and
    /// the folder is read as found.
    fn create_gives_way(&mut self, out: &mut Out, id: &str) {
        let Some(rec) = self.records.remove(id) else {
            return;
        };
        self.selection_symlinks.remove(id);
        self.remember(id, Lifetime::Persistent, rec.file.clone(), rec.revision);
        out.events.push(self.dropped_event(id, &rec));
        self.log(
            out,
            format!(
                "the panel {id} of {} isn't created: .workspace/{PANELS_DIR}/{id} already holds a panel's files; the folder is read instead",
                self.id.0
            ),
        );
        self.debounce.remove(id);
        self.reread_at.remove(id);
        self.deferred.remove(id);
        self.reading.remove(id);
        self.skipped.remove(id);
        self.folders.remove(id);
        self.first_sight(out, id);
    }

    fn deleted(&mut self, out: &mut Out, id: &str, report: SaveReport) {
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        rec.busy = None;
        match report.end {
            SaveEnd::Done => {
                self.records.remove(id);
                self.selection_symlinks.remove(id);
                self.debounce.remove(id);
                self.reread_at.remove(id);
                self.deferred.remove(id);
                // The folder isn't known any more, so the listing has it read if it is still
                // there: files may have been written again since they were deleted (#487).
                self.folders.remove(id);
                self.on_disk.remove(id);
                self.skipped.remove(id);
                out.scratch.ended.push((self.id.clone(), id.to_owned()));
                self.list(out);
            }
            SaveEnd::Conflict { .. } => {
                if take(&mut rec.selection_delete_symlink) {
                    rec.selection_member = None;
                }
                if let Some((state, error)) = rec.before_remove.take() {
                    rec.state = state;
                    rec.error = error;
                }
                let (state, revision) = (rec.state, rec.revision);
                if !self.settle_followed(out, id) && state == PanelState::Validating {
                    let key = (self.id.clone(), id.to_owned());
                    if out.in_flight.get(&key) != Some(&revision) {
                        if let Some(rec) = self.records.get_mut(id) {
                            rec.wants_check = true;
                        }
                        out.enqueue(key);
                    }
                }
                self.forget(id);
                self.changed(out, id);
                self.deferred.remove(id);
                self.emit_read(out, id, PANEL_FILE);
            }
            SaveEnd::Failed { file, error } => {
                rec.selection_member = None;
                rec.selection_delete_symlink = false;
                rec.before_remove = None;
                let detail = store_error_detail(error);
                let text = format!(
                    "couldn't remove {} of {} ({detail})",
                    file_path(id, file),
                    self.id.0
                );
                self.log(out, text);
                self.release_deferred(out, id);
            }
        }
    }

    // ---- reads

    fn on_read(
        &mut self,
        out: &mut Out,
        id: &str,
        file: &str,
        read: PanelRead,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        let stale = self.stale_result(id);
        if self.scratch_held(id) {
            self.drop_held_read(id);
            return;
        }
        if stale {
            return;
        }
        if self.folders.get(id) == Some(&FolderState::Symlink) {
            // Asked for before the listing that found the symlink, or by a write's conflict.
            self.drop_persistent(out, id);
            return;
        }
        let (got, fallback) = split_read(read);
        if file == PANEL_FILE {
            self.on_json(out, id, got, fallback, now, ids);
        } else {
            self.on_content(out, id, file, got, fallback, now, ids);
        }
    }

    /// Counts a result in and tells whether it must be dropped: it was asked for before a Save
    /// or Delete began, or the panel is busy or has a remove pending.
    fn stale_result(&mut self, id: &str) -> bool {
        let mut stale = false;
        if let Some(reads) = self.reads_out.get_mut(id) {
            reads.pending.pop_front();
            stale = reads.abandoned != 0;
            reads.abandoned = reads.abandoned.saturating_sub(1);
            if reads.pending.is_empty() {
                self.reads_out.remove(id);
            }
        }
        stale
            || self.records.get(id).is_some_and(|rec| {
                rec.lifetime == Lifetime::Persistent && (rec.busy.is_some() || rec.delete_wanted)
            })
    }

    fn on_json(
        &mut self,
        out: &mut Out,
        id: &str,
        got: Got,
        fallback: bool,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        match got {
            Got::Missing => self.json_missing(out, id),
            Got::Failed(detail) => self.read_failed(out, id, PANEL_FILE, detail, now),
            Got::TooLarge { size } => {
                self.json_unusable(out, id, FileMark::TooLarge, PanelSkip::TooLarge { size });
            }
            Got::Bytes { bytes, hash } => match parse_view_panel(id, &bytes) {
                Ok(file) => {
                    let parsed = Parsed {
                        json_mark: FileMark::Hash(hash),
                        json_fallback: fallback,
                        file,
                    };
                    if !self.records.contains_key(id) {
                        self.folders.insert(id.to_owned(), FolderState::Reading);
                        self.skipped.remove(id);
                    }
                    match content_name(&parsed.file.body) {
                        Some(content) => {
                            self.reading.insert(id.to_owned(), parsed);
                            self.emit_read(out, id, content);
                        }
                        None => {
                            self.reading.remove(id);
                            self.finish_read(out, id, parsed, Got::Missing, false, now, ids);
                        }
                    }
                }
                Err(skip) => self.json_unusable(out, id, FileMark::Hash(hash), skip),
            },
        }
    }

    /// The folder no longer offers a panel: a record of it leaves the space, remembered as
    /// removed. Whether there was one. A change that still waits to settle is kept: it can be
    /// newer than the read that found no panel (#487).
    fn drop_persistent(&mut self, out: &mut Out, id: &str) -> bool {
        self.reading.remove(id);
        self.reread_at.remove(id);
        self.deferred.remove(id);
        let Some(rec) = self.records.remove(id) else {
            return false;
        };
        let listed = rec.live() || rec.closed;
        self.remember(id, rec.lifetime, rec.file.clone(), rec.revision);
        if listed {
            out.events.push(self.dropped_event(id, &rec));
        }
        true
    }

    fn json_missing(&mut self, out: &mut Out, id: &str) {
        self.skipped.remove(id);
        if self.drop_persistent(out, id) {
            self.selection_symlinks.remove(id);
            self.list(out);
        }
        if self.on_disk.contains(id) {
            self.folders.insert(id.to_owned(), FolderState::Empty);
        } else {
            self.folders.remove(id);
        }
    }

    /// `panel.json` can't be used: invalid, or too large.
    fn json_unusable(&mut self, out: &mut Out, id: &str, mark: FileMark, skip: PanelSkip) {
        self.reading.remove(id);
        let reason = skip.reason();
        match self.records.get_mut(id) {
            Some(rec) => {
                let file_error =
                    format!("panel.json can't be used: {reason}. Showing the last good spec.");
                let unchanged = rec.invalid.as_deref() == Some(reason.as_str())
                    && rec.known.0 == mark
                    && rec.unread.is_none();
                if take(&mut rec.reopen_wanted) {
                    rec.reopen_refused = Some(ReopenRefusal::Unusable {
                        reason: reason.clone(),
                    });
                }
                rec.invalid = Some(reason);
                rec.file_error = Some(file_error);
                rec.save_failed = false;
                rec.known.0 = mark;
                if rec
                    .unread
                    .as_ref()
                    .is_some_and(|unread| unread.file == PANEL_FILE)
                {
                    rec.unread = None;
                }
                if rec.pending.remove(PANEL_FILE) {
                    rec.dropped = Some(rec.revision);
                }
                if !unchanged {
                    self.changed(out, id);
                }
            }
            None => {
                self.skipped.insert(id.to_owned(), reason);
                self.folders.insert(id.to_owned(), FolderState::Panel);
            }
        }
    }

    fn read_failed(
        &mut self,
        out: &mut Out,
        id: &str,
        file: &'static str,
        detail: String,
        now: Millis,
    ) {
        self.reading.remove(id);
        match self.records.get_mut(id) {
            Some(rec) => {
                if take(&mut rec.reopen_wanted) {
                    rec.reopen_refused = Some(ReopenRefusal::Unreadable { file, detail });
                    return;
                }
                rec.file_error = Some(format!(
                    "Couldn't read {} ({detail}). Showing the last good revision. Changes can't be saved until it can be read.",
                    file_path(id, file)
                ));
                rec.save_failed = false;
                rec.unread = Some(UnreadInfo { file, detail });
                self.reread_at.insert(
                    id.to_owned(),
                    now.saturating_add(Millis(self.timing.retry_ms)),
                );
                self.changed(out, id);
            }
            None => {
                self.skipped
                    .insert(id.to_owned(), PanelSkip::ReadFailed(detail).reason());
                self.folders.insert(id.to_owned(), FolderState::Unreadable);
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn on_content(
        &mut self,
        out: &mut Out,
        id: &str,
        file: &str,
        got: Got,
        fallback: bool,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        let Some(parsed) = self.reading.get(id) else {
            return;
        };
        if content_name(&parsed.file.body) != Some(file) {
            return;
        }
        let Some(parsed) = self.reading.remove(id) else {
            return;
        };
        self.finish_read(out, id, parsed, got, fallback, now, ids);
    }

    /// Both files of the panel were read: `got` is the content file's result, and `Missing` for a
    /// plugin or file panel, which has none.
    #[allow(clippy::too_many_arguments)]
    fn finish_read(
        &mut self,
        out: &mut Out,
        id: &str,
        parsed: Parsed,
        got: Got,
        fallback: bool,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        let renderer = parsed.file.body.renderer();
        let content = content_name(&parsed.file.body);
        let reopening = self.records.get(id).is_some_and(|rec| rec.reopen_wanted);
        let (mark, source, core_error) = match got {
            Got::Failed(detail) => {
                if reopening {
                    // The reopen read panel.json: it counts as seen. The content
                    // wasn't read, so its last known mark stays.
                    if let Some(rec) = self.records.get_mut(id) {
                        rec.known.0 = parsed.json_mark;
                    }
                }
                if let Some(content) = content {
                    self.read_failed(out, id, content, detail, now);
                }
                return;
            }
            Got::Missing => (
                FileMark::Missing,
                String::new(),
                (renderer == Some(Renderer::Records))
                    .then(|| records_error(""))
                    .flatten(),
            ),
            Got::TooLarge { size } => (
                FileMark::TooLarge,
                String::new(),
                Some(match renderer {
                    Some(Renderer::Records) => too_large_records(size),
                    Some(Renderer::Mermaid | Renderer::Markdown | Renderer::Web) | None => {
                        too_large_source(size)
                    }
                }),
            ),
            Got::Bytes { bytes, hash } => match renderer {
                Some(renderer) => {
                    let (source, error) = outside_source(&self.id, id, renderer, bytes);
                    (FileMark::Hash(hash), source, error)
                }
                None => (FileMark::Missing, String::new(), None),
            },
        };
        let pair = (parsed.json_mark, mark);
        let fallback = parsed.json_fallback || fallback;
        let symlink = self.selection_symlinks.contains(id);
        let revision_for_new = match self.records.contains_key(id) {
            true => None,
            false => Some(ids.take_id()),
        };
        match self.records.get_mut(id) {
            Some(rec) => {
                let unread = rec.unread.take().is_some();
                let read_only_changed = rec.read_only != fallback;
                rec.read_only = fallback;
                let ignored = !rec.reopen_wanted
                    && pair == rec.known
                    && (rec.closed
                        || (!unread
                            && rec.known.0 != FileMark::TooLarge
                            && rec.known.1 != FileMark::TooLarge));
                if ignored {
                    rec.admit_selection(&mut self.selection_incarnation, symlink);
                    if rec.closed && unread {
                        self.reread_at.remove(id);
                        rec.file_error = None;
                    }
                    let retry_later = rec.conflict_read && !rec.pending.is_empty();
                    if retry_later {
                        rec.save_retry_at = Some(now.saturating_add(Millis(self.timing.retry_ms)));
                    }
                    rec.conflict_read = false;
                    if read_only_changed {
                        self.changed(out, id);
                    }
                    if !retry_later {
                        self.service(out, id);
                    }
                    return;
                }
                if rec.reopen_wanted {
                    // A reopen shows a panel only when a load would: missing
                    // content is refused here, though discovery reads it as empty.
                    let refusal = match (content, &core_error, &pair.1) {
                        (Some(file), _, FileMark::Missing) => {
                            Some(ReopenRefusal::ContentMissing { file })
                        }
                        (Some(file), Some(error), _) => Some(ReopenRefusal::Content {
                            file,
                            message: error.message.clone(),
                        }),
                        (Some(_) | None, _, _) => None,
                    };
                    if let Some(refusal) = refusal {
                        rec.reopen_wanted = false;
                        rec.reopen_refused = Some(refusal);
                        rec.known = pair;
                        self.reread_at.remove(id);
                        if unread {
                            rec.file_error = None;
                        }
                        if read_only_changed {
                            self.changed(out, id);
                        }
                        return;
                    }
                }
                let old_revision = rec.revision;
                if !matches!((&rec.file.body, &parsed.file.body),
                    (PanelBody::Plugin(old), PanelBody::Plugin(new)) if old.reference == new.reference)
                {
                    rec.selection_member = None;
                }
                rec.conflict_read = false;
                rec.revision = ids.take_id();
                let same_file = matches!((&rec.file.body, &parsed.file.body),
                    (PanelBody::File(old), PanelBody::File(new)) if old == new);
                rec.file = parsed.file;
                if rec.selection_reference().is_none() {
                    rec.selection_omitted = false;
                }
                if !same_file {
                    rec.source = source;
                    rec.follow = FollowState::default();
                }
                rec.hidden = false;
                rec.known = pair;
                rec.file_error = None;
                rec.save_failed = false;
                rec.invalid = None;
                rec.save_retry_at = None;
                if !rec.pending.is_empty() {
                    rec.dropped = Some(old_revision);
                    rec.drop_pending();
                }
                self.reread_at.remove(id);
                self.begin_validation(out, id, core_error);
                if let Some(rec) = self.records.get_mut(id) {
                    rec.admit_selection(&mut self.selection_incarnation, symlink);
                }
                self.service(out, id);
                self.release_deferred(out, id);
            }
            None => {
                let revision = revision_for_new.unwrap_or_default();
                let mut rec = Record::new(parsed.file, source, revision);
                rec.known = pair;
                rec.read_only = fallback;
                rec.admit_selection(&mut self.selection_incarnation, symlink);
                self.forget(id);
                self.skipped.remove(id);
                self.folders.insert(id.to_owned(), FolderState::Panel);
                self.records.insert(id.to_owned(), rec);
                self.begin_validation(out, id, core_error);
            }
        }
    }

    // ---- outside changes

    fn on_change(&mut self, path: &str, now: Millis) {
        if path == PANELS_ENTRIES {
            bump_range(&mut self.relist_debounce, now);
            return;
        }
        if path == PANELS_DIR {
            bump_range(&mut self.relist_debounce, now);
            let known: Vec<String> = self
                .folders
                .iter()
                .filter(|(_, state)| {
                    matches!(
                        state,
                        FolderState::Reading
                            | FolderState::Unreadable
                            | FolderState::Panel
                            | FolderState::Empty
                    )
                })
                .map(|(id, _)| id.clone())
                .chain(
                    self.records
                        .iter()
                        .filter(|(_, rec)| rec.lifetime == Lifetime::Persistent)
                        .map(|(id, _)| id.clone()),
                )
                .collect();
            for id in known {
                bump(&mut self.debounce, &id, now);
            }
            return;
        }
        let Some(rest) = path
            .strip_prefix(PANELS_DIR)
            .and_then(|r| r.strip_prefix('/'))
        else {
            return;
        };
        let Some((id, file)) = rest.split_once('/') else {
            return;
        };
        if !matches!(file, PANEL_FILE | "diagram.mmd" | "content.md") {
            return;
        }
        if !valid_panel_folder(id)
            || matches!(
                self.folders.get(id),
                Some(FolderState::Symlink | FolderState::Shadowed { .. })
            )
        {
            return;
        }
        bump(&mut self.debounce, id, now);
    }

    /// Asks for the panel folder and every known panel now, where a change waits to settle.
    fn reread(&mut self, out: &mut Out, now: Millis) {
        self.on_change(PANELS_DIR, now);
        self.relist_debounce = None;
        self.relist_at = None;
        out.effects.push(PanelEffect::ListWorkspace {
            space: self.id.clone(),
        });
        for id in std::mem::take(&mut self.debounce).into_keys() {
            self.reread_at.remove(&id);
            self.request_read(out, &id);
        }
    }

    fn on_listing(
        &mut self,
        out: &mut Out,
        listing: Result<Option<DirListing>, StoreError>,
        now: Millis,
    ) {
        let listing = match listing {
            Err(error) => {
                self.listing_failed = Some(store_error_detail(error));
                self.relist_at = Some(now.saturating_add(Millis(self.timing.retry_ms)));
                return;
            }
            Ok(listing) => listing,
        };
        self.listed = true;
        self.listing_failed = None;
        self.relist_at = None;
        let (entries, truncated) = match listing {
            Some(listing) => (listing.entries, listing.truncated),
            None => (Vec::new(), false),
        };
        let mut names: Vec<(String, EntryKind)> = entries
            .into_iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Directory | EntryKind::Symlink))
            .filter(|entry| valid_panel_folder(&entry.name))
            .map(|entry| (entry.name, entry.kind))
            .collect();
        names.sort_by(|a, b| a.0.cmp(&b.0));
        let listed: BTreeSet<String> = names.iter().map(|(name, _)| name.clone()).collect();
        self.on_disk.clone_from(&listed);
        let complete = !truncated
            && names
                .iter()
                .filter(|(name, _)| !self.scratch_held(name))
                .count()
                <= MAX_PANELS;
        let returned = self.observe_selection_listing(&names, &listed, complete);
        let (shadowed, names): (Vec<_>, Vec<_>) = names
            .into_iter()
            .partition(|(name, _)| self.scratch_held(name));
        let mut notes = Vec::new();
        if truncated {
            notes.push(format!(
                ".workspace/{PANELS_DIR} has more than {PANEL_LIST_MAX} entries; only some were read"
            ));
        }
        if names.len() > MAX_PANELS {
            notes.push(format!(
                ".workspace/{PANELS_DIR} has more than {MAX_PANELS} panel folders; only the first {MAX_PANELS} by name were read"
            ));
        }
        self.over_hundred = truncated || names.len() > MAX_PANELS;
        self.list_note = (!notes.is_empty()).then(|| notes.join("; "));

        let gone: Vec<String> = self
            .folders
            .iter()
            .filter(|(name, state)| {
                !listed.contains(name.as_str()) && **state != FolderState::Reading
            })
            .map(|(name, _)| name.clone())
            .collect();
        for name in gone {
            let persistent = self
                .records
                .get(&name)
                .is_some_and(|rec| rec.lifetime == Lifetime::Persistent);
            if persistent {
                if self.folders.get(&name) == Some(&FolderState::Symlink) {
                    // The link went while a save or delete ran: the read after it decides.
                    self.folders.insert(name.clone(), FolderState::Panel);
                    self.skipped.remove(&name);
                }
                self.request_read(out, &name);
            } else {
                self.folders.remove(&name);
                self.skipped.remove(&name);
            }
        }
        for (name, kind) in &names {
            if *kind == EntryKind::Symlink {
                self.folders.insert(name.clone(), FolderState::Symlink);
                self.skipped
                    .insert(name.clone(), PanelSkip::Symlink.reason());
                if self.records.contains_key(name) {
                    // The panel leaves the space now, or once its save or delete ends.
                    self.request_read(out, name);
                }
                continue;
            }
            if self.folders.get(name) == Some(&FolderState::Symlink) {
                self.skipped.remove(name);
                if self.records.contains_key(name) {
                    self.folders.insert(name.clone(), FolderState::Panel);
                } else {
                    self.folders.remove(name);
                }
            }
            let known = self.records.contains_key(name)
                || self
                    .folders
                    .get(name)
                    .is_some_and(|state| *state != FolderState::NotRead);
            if !known {
                self.admit_folder(out, name, self.held());
            } else if returned.contains(name)
                && self.records.contains_key(name)
                && !self
                    .reads_out
                    .get(name)
                    .is_some_and(WorkspaceReads::has_eligible_json)
            {
                self.request_read(out, name);
            }
        }
        for (name, kind) in &shadowed {
            self.shadow(name, *kind == EntryKind::Symlink);
        }
        self.admit_waiting(out);
    }

    fn observe_selection_listing(
        &mut self,
        entries: &[(String, EntryKind)],
        listed: &BTreeSet<String>,
        complete: bool,
    ) -> BTreeSet<String> {
        if complete {
            self.selection_symlinks.retain(|id| listed.contains(id));
            for (id, rec) in &mut self.records {
                if !listed.contains(id)
                    && rec.before_remove.is_none()
                    && rec.selection_reference().is_some()
                {
                    rec.selection_member = None;
                    rec.selection_omitted = true;
                }
            }
        }
        let mut returned = BTreeSet::new();
        for (id, kind) in entries {
            if *kind == EntryKind::Symlink {
                self.selection_symlinks.insert(id.clone());
                if let Some(rec) = self.records.get_mut(id) {
                    rec.selection_omitted = false;
                    if rec.before_remove.is_some() {
                        rec.selection_delete_symlink = true;
                    } else {
                        rec.selection_member = None;
                    }
                }
            } else {
                let symlink = self.selection_symlinks.remove(id);
                let omitted = self
                    .records
                    .get_mut(id)
                    .is_some_and(|rec| take(&mut rec.selection_omitted));
                if symlink || omitted {
                    returned.insert(id.clone());
                }
            }
        }
        returned
    }

    // ---- time

    fn tick(&mut self, out: &mut Out, now: Millis) {
        let relist_due = self
            .relist_debounce
            .is_some_and(|range| self.debounce_due(range) <= now)
            || self.relist_at.is_some_and(|at| at <= now);
        if relist_due {
            self.relist_debounce = None;
            self.relist_at = None;
            out.effects.push(PanelEffect::ListWorkspace {
                space: self.id.clone(),
            });
        }
        let mut due: BTreeSet<String> = self
            .debounce
            .iter()
            .filter(|(id, range)| self.panel_due(id, **range) <= now)
            .map(|(id, _)| id.clone())
            .collect();
        due.extend(
            self.reread_at
                .iter()
                .filter(|(_, at)| **at <= now)
                .map(|(id, _)| id.clone()),
        );
        for id in due {
            self.debounce.remove(&id);
            self.reread_at.remove(&id);
            self.request_read(out, &id);
        }
        self.tick_followed(out, now);
        let retries: Vec<String> = self
            .records
            .iter()
            .filter(|(_, rec)| rec.save_retry_at.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in retries {
            if let Some(rec) = self.records.get_mut(&id) {
                rec.save_retry_at = None;
            }
            self.service(out, &id);
        }
        let checks: Vec<String> = self
            .records
            .iter()
            .filter(|(_, rec)| rec.check_retry_at.is_some_and(|at| at <= now))
            .map(|(id, _)| id.clone())
            .collect();
        for id in checks {
            if let Some(rec) = self.records.get_mut(&id) {
                rec.check_retry_at = None;
                rec.wants_check = rec.live();
                if rec.wants_check {
                    out.enqueue((self.id.clone(), id.clone()));
                }
            }
        }
    }

    fn next_deadline(&self) -> Option<Millis> {
        let debounces = self
            .debounce
            .iter()
            .map(|(id, range)| self.panel_due(id, *range));
        let relist = self
            .relist_debounce
            .map(|range| self.debounce_due(range))
            .into_iter()
            .chain(self.relist_at);
        let rereads = self.reread_at.values().copied();
        let saves = self.records.values().filter_map(|rec| rec.save_retry_at);
        let checks = self.records.values().filter_map(|rec| rec.check_retry_at);
        debounces
            .chain(relist)
            .chain(rereads)
            .chain(saves)
            .chain(checks)
            .chain(self.followed_deadline())
            .min()
    }

    // ---- listing and checks

    fn apply_verdict(
        &mut self,
        out: &mut Out,
        id: &str,
        result: Result<DiagramVerdict, DiagramCheckError>,
        now: Millis,
    ) {
        let timing = self.timing;
        let Some(rec) = self.records.get_mut(id) else {
            return;
        };
        match result {
            Ok(DiagramVerdict::Validated) => {
                rec.state = PanelState::Validated;
                rec.error = None;
            }
            Ok(DiagramVerdict::ValidatedParserOnly) => {
                rec.state = PanelState::ValidatedParserOnly;
                rec.error = None;
            }
            Ok(DiagramVerdict::Failed(failure)) => {
                rec.state = PanelState::Failed;
                rec.error = Some(clip_error(PanelError {
                    code: failure.code.as_str().to_owned(),
                    message: failure.message,
                    line: failure.line,
                    column: failure.column,
                    snippet: failure.snippet,
                }));
            }
            Err(DiagramCheckError::NoVerdict(detail)) => {
                let message = if detail.is_empty() {
                    "the diagram validator gave no verdict".to_owned()
                } else {
                    detail
                };
                rec.state = PanelState::Failed;
                rec.error = Some(plain_error("no_verdict", message));
            }
            Err(DiagramCheckError::Unavailable(reason)) => {
                match timing.check_retry_ms.get(rec.retries_done) {
                    Some(delay) => {
                        rec.check_retry_at = Some(now.saturating_add(Millis(*delay)));
                        rec.retries_done += 1;
                        return;
                    }
                    None => {
                        rec.state = PanelState::Failed;
                        rec.error = Some(plain_error(
                            "unavailable",
                            format!("validation is unavailable: {reason}"),
                        ));
                    }
                }
            }
        }
        self.changed(out, id);
    }
}

enum Missing {
    Get,
    Close,
    Refuse,
}

fn bump_range(range: &mut Option<(Millis, Millis)>, now: Millis) {
    let first = range.map_or(now, |(first, _)| first);
    *range = Some((first, now));
}

const WEB_LIFETIME_RULE: &str = "a web page is persistent";
const INDEX_SIZE_RULE: &str = "must be at most 10 MB, as any file of a page";
const RECORDS_LIFETIME_RULE: &str =
    "a records panel is a scratch panel; the user pins it to keep it";
const RECORDS_CONTENT_RULE: &str = "a records panel's records can't be changed; create a new panel";

const FILE_LIFETIME_RULE: &str = "must be persistent: a file panel is never a scratch panel";
const FILE_CONTENT_RULE: &str =
    "can't be changed: a file panel has no content; edit the file itself";

/// `file` as it is shown: a file panel without a title has its path as one.
fn shown_file(file: &ViewPanelFile) -> ViewPanelFile {
    let mut shown = file.clone();
    if let (None, PanelBody::File(path)) = (&shown.title, &shown.body) {
        shown.title = Some(path.as_str().to_owned());
    }
    shown
}

fn invalid_field(field: &'static str, rule: &str) -> PanelApiError {
    PanelApiError::InvalidField {
        field,
        rule: rule.to_owned(),
    }
}

/// Refuses a plugin panel's `panel.json` when it would be too large to read back.
fn plugin_file_size(file: &ViewPanelFile, field: &'static str) -> Result<(), PanelApiError> {
    let encoded = encode_view_panel(file).len();
    if encoded > PANEL_MAX_BYTES as usize {
        return Err(PanelApiError::InvalidPluginField {
            field,
            why: format!(
                "{field} would make panel.json {encoded} bytes; the limit is {PANEL_MAX_BYTES}"
            ),
        });
    }
    Ok(())
}

/// Refuses a page's first file past what a page may hold.
fn index_size(content: &str) -> Result<(), PanelApiError> {
    if content.len() as u64 > PAGE_FILE_MAX_BYTES {
        return Err(invalid_field("content", INDEX_SIZE_RULE));
    }
    Ok(())
}

fn scratch_list_refusal(detail: &str) -> PanelApiError {
    PanelApiError::ScratchListingFailed {
        detail: detail.to_owned(),
    }
}

fn unread_refusal(id: &str, unread: &UnreadInfo) -> PanelApiError {
    PanelApiError::Unreadable {
        path: file_path(id, unread.file),
        detail: unread.detail.clone(),
    }
}

/// The daemon's panels: every space's records, the checks running, and the work asked for.
pub struct PanelStore {
    timing: PanelTiming,
    spaces: BTreeMap<SpaceId, SpaceState>,
    /// The spaces without an absolute root that were refused, so each is logged once.
    refused: BTreeSet<SpaceId>,
    out: Out,
    scratch_retry_at: Option<Millis>,
    next_sweep: Millis,
    noted: BTreeMap<(SpaceId, String), Noted>,
    baselined: BTreeSet<SpaceId>,
}

impl PanelStore {
    pub fn new(timing: PanelTiming) -> PanelStore {
        PanelStore {
            timing,
            spaces: BTreeMap::new(),
            refused: BTreeSet::new(),
            out: Out::default(),
            scratch_retry_at: None,
            next_sweep: Millis(0),
            noted: BTreeMap::new(),
            baselined: BTreeSet::new(),
        }
    }

    /// Asks for the scratch folders to be listed.
    pub fn start(&mut self, _now: Millis) {
        self.out.effects.push(PanelEffect::ListScratch);
    }

    /// Starts watching and listing a space, once. A space without an absolute root is refused,
    /// and logged the first time only.
    pub fn add_space(&mut self, space: &SpaceId, _now: Millis) {
        if !space.0.starts_with('/') {
            if !self.refused.insert(space.clone()) {
                return;
            }
            self.out.effects.push(PanelEffect::Log {
                text: format!(
                    "the space {} is not an absolute folder; its panels are ignored",
                    space.0
                ),
            });
            return;
        }
        if self.spaces.contains_key(space) {
            return;
        }
        self.spaces
            .insert(space.clone(), SpaceState::new(space.clone(), self.timing));
        self.out.effects.push(PanelEffect::Watch {
            space: space.clone(),
        });
        self.out.effects.push(PanelEffect::ListWorkspace {
            space: space.clone(),
        });
        self.finish();
    }

    /// Runs `call` on the space and reports a change of its skipped folders or listing error.
    fn in_space<R>(
        &mut self,
        space: &SpaceId,
        call: impl FnOnce(&mut SpaceState, &mut Out) -> R,
    ) -> Option<R> {
        let state = self.spaces.get_mut(space)?;
        let before = state.signature();
        let result = call(state, &mut self.out);
        if state.signature() != before {
            self.out.events.push(PanelEvent::Listing {
                space: space.clone(),
            });
        }
        Some(result)
    }

    pub fn create(
        &mut self,
        space: &SpaceId,
        create: PanelCreate,
        now: Millis,
        wall_ms: u64,
        ids: &mut dyn IdSource,
    ) -> Result<PanelView, PanelApiError> {
        self.create_with_outcome(space, create, now, wall_ms, ids)
            .map(|outcome| outcome.view)
    }

    /// `create`, also saying whether the call made the panel (false for an idempotent repeat).
    pub fn create_with_outcome(
        &mut self,
        space: &SpaceId,
        create: PanelCreate,
        now: Millis,
        wall_ms: u64,
        ids: &mut dyn IdSource,
    ) -> Result<CreateOutcome, PanelApiError> {
        self.create_guarded(space, create, now, wall_ms, ids, || Ok(()), |_| Ok(()))
    }

    /// After a live retry has been answered, `placement` checks that the new panel has a tile to
    /// go in; `guard` checks prospective plugin membership after the remaining validation. Both
    /// run before allocating either identity or producing any store effect.
    #[allow(clippy::too_many_arguments)]
    pub fn create_guarded(
        &mut self,
        space: &SpaceId,
        create: PanelCreate,
        _now: Millis,
        wall_ms: u64,
        ids: &mut dyn IdSource,
        placement: impl FnOnce() -> Result<(), PanelApiError>,
        guard: impl FnOnce(&PluginPanelFile) -> Result<(), PanelApiError>,
    ) -> Result<CreateOutcome, PanelApiError> {
        let result = self
            .in_space(space, |state, out| {
                state.create(out, create, ids, wall_ms, placement, guard)
            })
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        if let Ok(outcome) = &result {
            if outcome.created {
                let made = (space.clone(), outcome.view.id.clone());
                self.out.scratch.made.push(made);
            }
        }
        result
    }

    pub fn update(
        &mut self,
        space: &SpaceId,
        id: &str,
        update: PanelUpdate,
        _now: Millis,
        wall_ms: u64,
        ids: &mut dyn IdSource,
    ) -> Result<PanelView, PanelApiError> {
        self.update_page(space, id, update, None, wall_ms, ids)
    }

    /// [`PanelStore::update`], which for a web panel can set its sites too. The `content` of one
    /// is the page's first file.
    pub fn update_page(
        &mut self,
        space: &SpaceId,
        id: &str,
        update: PanelUpdate,
        hosts: Option<PageHosts>,
        wall_ms: u64,
        ids: &mut dyn IdSource,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| {
                state.update(out, id, update, hosts, ids, wall_ms)
            })
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    /// Makes a local changes panel show the worktree at `worktree`, or the space's folder.
    pub fn show_worktree(
        &mut self,
        space: &SpaceId,
        id: &str,
        worktree: Option<&str>,
        wall_ms: u64,
        ids: &mut dyn IdSource,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| {
                state.show_worktree(out, id, worktree, ids, wall_ms)
            })
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    /// Whether the `panel.json` of the local changes panel `id` holds the choice of `worktree`,
    /// asked while nothing is written or read: `Err` with why it couldn't be written, or `None`
    /// when something else is there.
    pub fn worktree_saved(
        &self,
        space: &SpaceId,
        id: &str,
        worktree: Option<&str>,
    ) -> Result<(), Option<String>> {
        let rec = self
            .spaces
            .get(space)
            .and_then(|state| state.records.get(id));
        let rec = rec.filter(|rec| rec.live()).ok_or(None)?;
        let chosen = match &rec.file.body {
            PanelBody::Plugin(file) => chosen_worktree(file),
            _ => return Err(None),
        };
        if chosen.as_deref() != worktree {
            return Err(None);
        }
        match rec.save_failed {
            true => Err(rec.file_error.clone()),
            false => Ok(()),
        }
    }

    /// The live web panels of the space, with the sites each names.
    pub fn web_panels(&self, space: &SpaceId) -> Vec<(String, PageHosts)> {
        let records = self.spaces.get(space).into_iter();
        records
            .flat_map(|state| &state.records)
            .filter(|(_, rec)| rec.live() && !rec.is_create_save())
            .filter_map(|(id, rec)| match &rec.file.body {
                PanelBody::Web(hosts) => Some((id.clone(), hosts.clone())),
                PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::File(_) => None,
            })
            .collect()
    }

    pub fn remove(
        &mut self,
        space: &SpaceId,
        id: &str,
        _now: Millis,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| state.remove(out, id))
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    pub fn close(
        &mut self,
        space: &SpaceId,
        id: &str,
        _now: Millis,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| {
                let from = out.events.len();
                let result = state.close(out, id, None);
                out.closes.push(CloseSpan {
                    from,
                    to: out.events.len(),
                    space: state.id.clone(),
                    panel: id.to_owned(),
                });
                result
            })
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    /// Closes the panel only if it is at `revision`; any other is refused with
    /// [`PanelApiError::StalePanel`] before anything is changed or deleted.
    pub fn close_at_revision(
        &mut self,
        space: &SpaceId,
        id: &str,
        revision: u64,
        _now: Millis,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| {
                let from = out.events.len();
                let result = state.close(out, id, Some(revision));
                out.closes.push(CloseSpan {
                    from,
                    to: out.events.len(),
                    space: state.id.clone(),
                    panel: id.to_owned(),
                });
                result
            })
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    /// Asks for a closed panel's files to be read again. The panel is shown, or the reopen is
    /// refused, once the reads are applied: [`PanelStore::reopen_outcome`] says which.
    pub fn reopen(&mut self, space: &SpaceId, id: &str, _now: Millis) -> Result<(), PanelApiError> {
        let result = self
            .in_space(space, |state, out| state.reopen(out, id))
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    /// How a reopen ended: the live panel, or why it wasn't shown.
    pub fn reopen_outcome(
        &mut self,
        space: &SpaceId,
        id: &str,
    ) -> Result<PanelView, PanelApiError> {
        self.spaces
            .get_mut(space)
            .ok_or(PanelApiError::UnknownSpace)?
            .reopen_outcome(id)
    }

    pub fn pin(
        &mut self,
        space: &SpaceId,
        id: &str,
        _now: Millis,
    ) -> Result<PanelView, PanelApiError> {
        let result = self
            .in_space(space, |state, out| state.pin(out, id))
            .unwrap_or(Err(PanelApiError::UnknownSpace));
        self.finish();
        result
    }

    pub fn list(&self, space: &SpaceId) -> Result<PanelList, PanelApiError> {
        let state = self.spaces.get(space).ok_or(PanelApiError::UnknownSpace)?;
        let error = match (&self.out.scratch.list_failed, state.list_error()) {
            (Some(detail), Some(error)) => Some(format!(
                "{error}; Couldn't list the scratch panels ({detail})"
            )),
            (Some(detail), None) => Some(format!("Couldn't list the scratch panels ({detail})")),
            (None, error) => error,
        };
        if state.listing_failed.is_none() && !state.loaded {
            return Err(PanelApiError::SpaceLoading);
        }
        Ok(PanelList {
            panels: state
                .records
                .iter()
                .map(|(id, rec)| state.view_of(id, rec))
                .collect(),
            closed: state
                .records
                .iter()
                .filter(|(_, rec)| rec.closed)
                .map(|(id, rec)| state.view_of(id, rec))
                .collect(),
            skipped: state
                .skipped
                .iter()
                .map(|(panel, reason)| SkippedPanel {
                    panel: panel.clone(),
                    reason: reason.clone(),
                })
                .collect(),
            error,
        })
    }

    /// The IDs of the space's panels whose folder is in `.workspace/panels/`: its persistent
    /// panels that aren't removed, closed ones too, in ID order; the panel limit bounds them.
    /// Empty for a space the store doesn't know.
    pub fn workspace_panels(&self, space: &SpaceId) -> Vec<String> {
        self.spaces
            .get(space)
            .map(|state| {
                state
                    .records
                    .iter()
                    .filter(|(_, rec)| rec.lifetime == Lifetime::Persistent && rec.live())
                    .map(|(id, _)| id.clone())
                    .collect()
            })
            .unwrap_or_default()
    }

    /// The panel and its served source.
    pub fn get(&self, space: &SpaceId, id: &str) -> Result<(PanelView, &str), PanelApiError> {
        let state = self.spaces.get(space).ok_or(PanelApiError::UnknownSpace)?;
        match state.records.get(id) {
            Some(rec) => {
                let source = if rec.live() && !rec.hidden {
                    rec.source.as_str()
                } else {
                    ""
                };
                Ok((state.view_of(id, rec), source))
            }
            None => state
                .missing(&self.out.scratch, id, Missing::Get)
                .map(|view| (view, "")),
        }
    }

    /// The live plugin panels of the space, by ID. A panel whose `panel.json` can't be used now
    /// carries the last good one. A create whose first write hasn't landed isn't one yet: its
    /// write may still find the folder taken and give way (see [`PanelStore::create_landing`]).
    pub fn plugin_panels(&self, space: &SpaceId) -> Vec<PluginPanelEntry> {
        let Some(state) = self.spaces.get(space) else {
            return Vec::new();
        };
        state
            .records
            .iter()
            .filter(|(_, rec)| rec.live() && !rec.closed && !rec.is_create_save())
            .filter_map(|(id, rec)| match &rec.file.body {
                PanelBody::Plugin(file) => Some(PluginPanelEntry {
                    id: id.clone(),
                    revision: rec.revision,
                    file: file.clone(),
                    created_by: rec.file.created_by.clone(),
                }),
                PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => None,
            })
            .collect()
    }

    /// Whether the space has this panel and a plugin draws it, also while it is closed or its
    /// deletion hasn't ended.
    pub fn has_plugin_panel(&self, space: &SpaceId, id: &str) -> bool {
        let rec = self
            .spaces
            .get(space)
            .and_then(|state| state.records.get(id));
        rec.is_some_and(|rec| matches!(rec.file.body, PanelBody::Plugin(_)))
    }

    /// Selection uses accepted workspace membership, not the ordinary list or its wire trim.
    /// `None` means no successful listing has landed yet.
    pub(crate) fn selection_inventory(
        &self,
        space: &SpaceId,
    ) -> Option<impl Iterator<Item = SelectionMember<'_>>> {
        let state = self.spaces.get(space).filter(|state| state.listed)?;
        Some(state.records.iter().filter_map(|(id, rec)| {
            Some(SelectionMember {
                id,
                incarnation: rec.selection_member?,
                revision: rec.revision,
                reference: rec.selection_reference()?,
                visible: rec.live(),
            })
        }))
    }

    /// The live selection membership used to join a placed tab to accepted facts.
    pub(crate) fn placed_detail_member(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Option<(SelectionIncarnation, u64)> {
        match self.detail_membership(space, id) {
            DetailMembership::Member(incarnation, revision) => Some((incarnation, revision)),
            DetailMembership::Pending | DetailMembership::Excluded => None,
        }
    }

    /// Whether an authoritative tab can be joined to the accepted selection inventory.
    pub(crate) fn detail_membership(&self, space: &SpaceId, id: &str) -> DetailMembership {
        use DetailMembership::{Excluded, Member, Pending};
        let Some(state) = self.spaces.get(space) else {
            return Pending;
        };
        if state.selection_symlinks.contains(id) {
            return Excluded;
        }
        if let Some(rec) = state.records.get(id) {
            return if !rec.live()
                || rec.closed
                || rec.selection_omitted
                || rec.selection_reference().is_none()
            {
                Excluded
            } else {
                rec.selection_member
                    .map_or(Pending, |member| Member(member, rec.revision))
            };
        }
        match state.folders.get(id) {
            Some(FolderState::Reading | FolderState::Unreadable) => Pending,
            Some(FolderState::Empty)
                if state
                    .reads_out
                    .get(id)
                    .is_some_and(WorkspaceReads::has_eligible_json) =>
            {
                Pending
            }
            None if !state.listed || state.listing_failed.is_some() => Pending,
            _ => Excluded,
        }
    }

    /// How the create that made `id` at `revision` stands: its first write still to land, landed
    /// (the panel is the create's, at that revision), or lost (it gave way to a `panel.json`
    /// found in the folder, or the panel changed or went since).
    pub fn create_landing(&self, space: &SpaceId, id: &str, revision: u64) -> CreateLanding {
        let rec = self
            .spaces
            .get(space)
            .and_then(|state| state.records.get(id))
            .filter(|rec| rec.revision == revision && rec.live() && !rec.closed);
        match rec {
            None => CreateLanding::Lost,
            Some(rec) if rec.is_create_save() => CreateLanding::Writing,
            Some(_) => CreateLanding::Landed,
        }
    }

    /// How the panel `id` that an open of `path` found or made stands, whatever its revision: the
    /// file's text may have changed since.
    pub fn open_landing(&self, space: &SpaceId, id: &str, path: &FollowedPath) -> OpenLanding {
        let rec = self
            .spaces
            .get(space)
            .and_then(|state| state.records.get(id))
            .filter(|rec| rec.live())
            .filter(|rec| matches!(&rec.file.body, PanelBody::File(shown) if shown == path));
        match rec {
            None => OpenLanding::Gone,
            Some(rec) if rec.is_create_save() => OpenLanding::Writing,
            Some(_) => OpenLanding::Landed,
        }
    }

    /// Whether the panel is, or was last known to be, a plugin panel: live, closed or removed.
    pub fn is_plugin_panel(&self, space: &SpaceId, id: &str) -> bool {
        let Some(state) = self.spaces.get(space) else {
            return false;
        };
        let file = match state.records.get(id) {
            Some(rec) => &rec.file,
            None => match state.remembered(id) {
                Some(entry) => &entry.file,
                None => return false,
            },
        };
        matches!(file.body, PanelBody::Plugin(_))
    }

    /// A file under `.workspace/` of the space changed; `path` is relative to it.
    /// What the space's panel folder holds is known: the space is loaded, no outside change is
    /// debounced, no listing is due, retried or about to start, and no read is queued, in
    /// flight, half done, deferred behind a write or waiting to be retried after it failed (a
    /// failed read leaves the last good panel shown but its file unknown), and no folder's
    /// first read failed (an unreadable folder may hold any panel). The panel lane's own
    /// idleness is the caller's to check.
    pub fn input_settled(&self, space: &SpaceId) -> bool {
        let Some(state) = self.spaces.get(space) else {
            return false;
        };
        state.loaded
            && state.debounce.is_empty()
            && state.relist_debounce.is_none()
            && state.relist_at.is_none()
            && state.reread_at.is_empty()
            && !state
                .folders
                .values()
                .any(|folder| matches!(folder, FolderState::Unreadable))
            && state.reads_out.is_empty()
            && state.reading.is_empty()
            && state.deferred.is_empty()
            && !self.out.effects.iter().any(|effect| {
                matches!(effect, PanelEffect::ListWorkspace { space: listed } if listed == space)
            })
    }

    pub fn apply_change(&mut self, space: &SpaceId, path: &str, now: Millis) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.on_change(path, now);
        }
    }

    /// The project files the space's live panels follow, each once.
    pub fn followed_files(&self, space: &SpaceId) -> Vec<FollowedPath> {
        self.spaces
            .get(space)
            .map(SpaceState::followed_files)
            .unwrap_or_default()
    }

    /// The paths of the space's file panels, those of live panels before those of closed ones.
    pub fn file_panel_paths(&self, space: &SpaceId) -> Vec<FollowedPath> {
        self.spaces
            .get(space)
            .map(SpaceState::file_panel_paths)
            .unwrap_or_default()
    }

    /// Says whether the space rests. While it does, no followed file is read for a change or to
    /// try again; what is due then is read once the space no longer rests.
    pub fn rest_followed(&mut self, space: &SpaceId, rests: bool) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.follow_rests = rests;
        }
    }

    /// A project file that panels of the space follow may have changed.
    pub fn apply_followed_change(&mut self, space: &SpaceId, path: &FollowedPath, now: Millis) {
        if let Some(state) = self.spaces.get_mut(space) {
            state.followed_changed(path, now);
        }
    }

    /// Asks for the file a live panel follows to be read now. Whether a read is on its way; its
    /// result comes back through [`PanelStore::apply_followed`].
    pub fn read_followed_now(&mut self, space: &SpaceId, id: &str) -> bool {
        let asked = self.in_space(space, |state, out| state.read_followed_now(out, id));
        self.finish();
        asked.unwrap_or(false)
    }

    /// What a [`PanelEffect::ReadFollowed`] found. Dropped when the panel follows another file by
    /// now.
    pub fn apply_followed(
        &mut self,
        space: &SpaceId,
        panel: &str,
        path: &FollowedPath,
        read: Result<FollowedText, FileProblem>,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        self.in_space(space, |state, out| {
            state.on_followed(out, panel, path, read, now, ids);
        });
        self.finish();
    }

    /// Reads the space's panels again at once: nothing reported its changes for a while.
    pub fn reread(&mut self, space: &SpaceId, now: Millis) {
        self.in_space(space, |state, out| state.reread(out, now));
        self.finish();
    }

    pub fn apply_listing(
        &mut self,
        space: &SpaceId,
        listing: Result<Option<DirListing>, StoreError>,
        now: Millis,
    ) {
        self.in_space(space, |state, out| state.on_listing(out, listing, now));
        self.finish();
    }

    pub fn apply_scratch_listing(
        &mut self,
        listing: Result<ScratchListing, StoreError>,
        now: Millis,
    ) {
        let before = self.out.scratch.list_failed.clone();
        match listing {
            Ok(listing) => {
                self.scratch_retry_at = None;
                self.on_scratch_listing(listing);
            }
            Err(error) => {
                let detail = store_error_detail(error);
                if self.out.scratch.list_failed.as_ref() != Some(&detail) {
                    self.out.effects.push(PanelEffect::Log {
                        text: format!("the scratch panels couldn't be listed: {detail}"),
                    });
                }
                self.out.scratch.list_failed = Some(detail);
                self.scratch_retry_at = Some(now.saturating_add(Millis(self.timing.retry_ms)));
            }
        }
        if self.out.scratch.list_failed != before {
            for (space, state) in &self.spaces {
                if state.loaded || state.listing_failed.is_some() {
                    self.out.events.push(PanelEvent::Listing {
                        space: space.clone(),
                    });
                }
            }
        }
        self.finish();
    }

    pub fn apply_read(
        &mut self,
        at: &PanelFolder,
        file: &str,
        read: PanelRead,
        now: Millis,
        ids: &mut dyn IdSource,
    ) {
        match at {
            PanelFolder::Workspace { space, panel } => {
                self.in_space(space, |state, out| {
                    state.on_read(out, panel, file, read, now, ids);
                });
            }
            PanelFolder::Scratch(dir) => self.on_scratch_read(dir, file, read, now, ids),
        }
        self.finish();
    }

    pub fn apply_saved(&mut self, ticket: SaveTicket, report: SaveReport, now: Millis) {
        self.apply_report(ticket, report, now);
    }

    pub fn apply_deleted(&mut self, ticket: SaveTicket, report: SaveReport, now: Millis) {
        self.apply_report(ticket, report, now);
    }

    fn apply_report(&mut self, ticket: SaveTicket, report: SaveReport, now: Millis) {
        let Some(op) = self.out.saves.remove(&ticket) else {
            return;
        };
        match op.kind {
            OpKind::ScratchGone {
                dir,
                swept,
                restore,
            } => self.scratch_gone(&op.space, &dir, swept, restore, report),
            kind => {
                self.in_space(&op.space, |state, out| {
                    state.apply_report(out, &op.panel, ticket, kind, report, now);
                });
            }
        }
        self.finish();
    }

    pub fn apply_check(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
        result: Result<DiagramVerdict, DiagramCheckError>,
        now: Millis,
    ) {
        let key = (space.clone(), panel.to_owned());
        if self.out.in_flight.get(&key) != Some(&revision) {
            return;
        }
        self.out.in_flight.remove(&key);
        self.in_space(space, |state, out| {
            let current = state
                .records
                .get(panel)
                .is_some_and(|rec| rec.live() && rec.revision == revision);
            if current {
                state.apply_verdict(out, panel, result, now);
            } else if state.records.get(panel).is_some_and(|rec| rec.wants_check) {
                out.enqueue(key.clone());
            }
        });
        self.finish();
    }

    pub fn tick(&mut self, now: Millis, wall_ms: u64) {
        let spaces: Vec<SpaceId> = self.spaces.keys().cloned().collect();
        for space in spaces {
            self.in_space(&space, |state, out| state.tick(out, now));
        }
        if self.scratch_retry_at.is_some_and(|at| at <= now) {
            self.scratch_retry_at = None;
            self.out.effects.push(PanelEffect::ListScratch);
        }
        if self.out.scratch.done() && self.next_sweep <= now {
            self.next_sweep = now.saturating_add(Millis(self.timing.sweep_every_ms));
            self.sweep(wall_ms);
        }
        self.finish();
    }

    pub fn take_effects(&mut self) -> Vec<PanelEffect> {
        std::mem::take(&mut self.out.effects)
    }

    /// The closes and removes whose scratch folder couldn't be deleted since the last call.
    pub fn take_delete_failures(&mut self) -> Vec<DeleteFailure> {
        std::mem::take(&mut self.out.scratch.failures)
    }

    /// The panels made since the last call, by any create. Whatever the server still holds
    /// under one of their IDs was another panel's.
    pub fn take_made(&mut self) -> Vec<(SpaceId, String)> {
        std::mem::take(&mut self.out.scratch.made)
    }

    /// The panels removed for good since the last call: a remove whose delete is done, and a
    /// scratch panel's close, expiry, or close during a pin that didn't work. A workspace panel
    /// may hold the ID of an ended scratch panel. A folder that only disappeared isn't one.
    pub fn take_ended(&mut self) -> Vec<(SpaceId, String)> {
        std::mem::take(&mut self.out.scratch.ended)
    }

    /// Whether the panel can be seen now, is out of sight for a while, or is gone. A panel is
    /// gone only once nothing that is out could still show it.
    pub fn presence(&self, space: &SpaceId, id: &str) -> PanelPresence {
        let Some(state) = self.spaces.get(space).filter(|state| state.loaded) else {
            return PanelPresence::Away;
        };
        if let Some(record) = state.records.get(id) {
            return if record.live() && record.unread.is_none() {
                PanelPresence::Shown
            } else {
                PanelPresence::Away
            };
        }
        let unsettled = state.skipped.contains_key(id)
            || state.reading.contains_key(id)
            || state.reads_out.contains_key(id)
            || state.folders.get(id) == Some(&FolderState::Reading)
            || state.scratch_loading(&self.out.scratch, Some(id))
            || self.close_pending(space, id);
        if unsettled {
            return PanelPresence::Away;
        }
        let cut_short = state.list_error().is_some() || self.out.scratch.list_failed.is_some();
        if state.remembered(id).is_none() && cut_short {
            PanelPresence::Away
        } else {
            PanelPresence::Gone
        }
    }

    /// The panel was closed, and can be reopened.
    pub fn is_closed(&self, space: &SpaceId, id: &str) -> bool {
        let record = self
            .spaces
            .get(space)
            .and_then(|state| state.records.get(id));
        record.is_some_and(|record| record.closed)
    }

    /// A close or remove of this scratch panel waits for its folder's delete to end.
    pub fn close_pending(&self, space: &SpaceId, panel: &str) -> bool {
        self.out.saves.values().any(|op| {
            op.space == *space
                && op.panel == panel
                && matches!(
                    &op.kind,
                    OpKind::ScratchGone {
                        restore: Some(_),
                        ..
                    }
                )
        })
    }

    pub fn take_events(&mut self) -> Vec<PanelEvent> {
        self.take_events_and_notes().0
    }

    /// The events since the last call, and the built-in notes they mean: `panel.created`,
    /// `panel.state`, `panel.closed`, `panel.removed` and `panel.pinned`. A space's first load
    /// of the run notes nothing: what it finds is the baseline, and a panel found then stays
    /// quiet about state changes at the revision it was found at.
    pub fn take_events_and_notes(&mut self) -> (Vec<PanelEvent>, Vec<BuiltInNote>) {
        let events = std::mem::take(&mut self.out.events);
        let marks = std::mem::take(&mut self.out.marks);
        let closes = std::mem::take(&mut self.out.closes);
        let loaded_at = std::mem::take(&mut self.out.loaded_at);
        let mut notes = Vec::new();
        for (index, event) in events.iter().enumerate() {
            let PanelEvent::Changed {
                space,
                panel,
                revision,
                state,
            } = event
            else {
                continue;
            };
            let baseline = !self.baselined.contains(space)
                && loaded_at.get(space).is_none_or(|at| index < *at);
            let closing = closes
                .iter()
                .any(|c| c.from <= index && index < c.to && c.space == *space && c.panel == *panel);
            let key = (space.clone(), panel.clone());
            if *state == PanelState::Removed {
                if self.noted.remove(&key).is_some() && !baseline {
                    let (panel, revision) = (panel.clone(), *revision);
                    let event = if closing {
                        BuiltIn::PanelClosed { panel, revision }
                    } else {
                        BuiltIn::PanelRemoved { panel, revision }
                    };
                    notes.push(BuiltInNote {
                        space: space.clone(),
                        event,
                    });
                }
                continue;
            }
            let mark = match marks.iter().find(|(at, _)| *at == index) {
                Some((_, mark)) => mark.clone(),
                None => match self.get(space, panel) {
                    Ok((view, _)) if view.file.body.renderer().is_none() => continue,
                    Ok((view, _)) => PanelMark {
                        revision: *revision,
                        state: *state,
                        error: if view.revision == *revision && view.state == *state {
                            view.error.clone()
                        } else {
                            None
                        },
                        persistent: self.noted.get(&key).is_some_and(|n| n.persistent),
                        renderer: view.file.body.renderer().unwrap_or(Renderer::Markdown),
                        created_by: view.file.created_by.clone(),
                    },
                    Err(_) => continue,
                },
            };
            match self.noted.get_mut(&key) {
                None => {
                    self.noted.insert(
                        key,
                        Noted {
                            revision: mark.revision,
                            state: mark.state,
                            error: mark.error.clone(),
                            persistent: mark.persistent,
                            quiet: baseline,
                        },
                    );
                    if !baseline {
                        notes.push(BuiltInNote {
                            space: space.clone(),
                            event: BuiltIn::PanelCreated {
                                panel: panel.clone(),
                                revision: mark.revision,
                                renderer: mark.renderer,
                                created_by: mark.created_by.clone(),
                            },
                        });
                        notes.push(BuiltInNote {
                            space: space.clone(),
                            event: BuiltIn::PanelStateChanged {
                                panel: panel.clone(),
                                revision: mark.revision,
                                state: mark.state,
                                error: mark.error,
                            },
                        });
                    }
                }
                Some(entry) => {
                    let pinned = mark.persistent && !entry.persistent;
                    let persistence_changed = mark.persistent != entry.persistent;
                    let same_quiet = entry.quiet && entry.revision == mark.revision;
                    let differs = entry.revision != mark.revision
                        || entry.state != mark.state
                        || entry.error != mark.error;
                    let stateful = differs && !same_quiet && !baseline;
                    let pin_note = pinned && !baseline;
                    entry.revision = mark.revision;
                    entry.state = mark.state;
                    entry.error = mark.error.clone();
                    entry.persistent = mark.persistent;
                    if !same_quiet || persistence_changed {
                        entry.quiet = baseline && entry.quiet;
                    }
                    if stateful {
                        notes.push(BuiltInNote {
                            space: space.clone(),
                            event: BuiltIn::PanelStateChanged {
                                panel: panel.clone(),
                                revision: mark.revision,
                                state: mark.state,
                                error: mark.error,
                            },
                        });
                    }
                    if pin_note {
                        notes.push(BuiltInNote {
                            space: space.clone(),
                            event: BuiltIn::PanelPinned {
                                panel: panel.clone(),
                                revision: mark.revision,
                            },
                        });
                    }
                }
            }
        }
        self.baselined.extend(loaded_at.into_keys());
        (events, notes)
    }

    pub fn next_deadline(&self) -> Option<Millis> {
        self.spaces
            .values()
            .filter_map(SpaceState::next_deadline)
            .chain(self.scratch_retry_at)
            .chain(self.out.scratch.done().then_some(self.next_sweep))
            .min()
    }

    /// The number of checks running.
    pub fn in_flight(&self) -> usize {
        self.out.in_flight.len()
    }

    /// Ends every call: scratch folders waiting on workspace reads are tried again, a space whose
    /// load is settled stops loading, and queued checks start.
    fn finish(&mut self) {
        for state in self.spaces.values_mut() {
            if state.listed && !state.waiting_scratch.is_empty() {
                state.admit_waiting(&mut self.out);
            }
            let was = state.loaded;
            state.update_loaded(&self.out.scratch);
            if !was && state.loaded {
                self.out
                    .loaded_at
                    .entry(state.id.clone())
                    .or_insert(self.out.events.len());
            }
        }
        self.pump();
    }

    /// Starts queued checks while a slot is free.
    fn pump(&mut self) {
        while self.out.in_flight.len() < MAX_CHECKS_IN_FLIGHT {
            let Some(key) = self.out.queue.pop_front() else {
                return;
            };
            self.out.queued.remove(&key);
            if self.out.in_flight.contains_key(&key) {
                continue;
            }
            let Some(rec) = self
                .spaces
                .get_mut(&key.0)
                .and_then(|state| state.records.get_mut(&key.1))
            else {
                continue;
            };
            if !rec.live() || !rec.wants_check {
                continue;
            }
            rec.wants_check = false;
            self.out.in_flight.insert(key.clone(), rec.revision);
            self.out.effects.push(PanelEffect::Check {
                space: key.0,
                panel: key.1,
                revision: rec.revision,
                source: rec.source.clone(),
            });
        }
    }
}

//! The server loop: one task owns the driver and every connection's state, and waits on the
//! listener, the connections' inbox, the backend, the terminal watch, the file store's changes,
//! the panel API's calls, the diagram checks that run beside it, the event delivery sends, the
//! run scheduler's loader runs and the host trust's wake, and six timers.

use std::collections::{BTreeMap, BTreeSet, HashSet, VecDeque};
use std::fmt;
use std::future::Future;
use std::io;
use std::net::Shutdown;
use std::os::unix::net::UnixStream as StdUnixStream;
use std::pin::Pin;
use std::sync::atomic::{AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc as thread_channel, Arc, Mutex, Weak};
use std::time::Duration;

use combine_protocol::{
    detail_handle_parts, ChangesReviews, ChosenIn, DetailModalState, DetailOutcome,
    DetailRowSelected, DetailRowSelectedOutcome, PanelPart, RetireDetailModal, SelectDetailRow,
    SelectRelatedDetail, SetSelection, WorktreeChosen, DETAIL_HANDLE_PREFIX,
};
use combine_protocol::{
    ApprovePanel, ClientMessage, ClosePanel, CreatedBy, DaemonMessage, DroppedNotice, EmitEvent,
    EndTerminal, ErrorCode, ErrorMessage, EventEmitted, GetExecutionManifest, GetKind, GetPanel,
    GetPanelResult, HostId, JsonRpcMessage, Kind, KindDefinition, Layout, Mcp, McpOpen, McpOpened,
    PageRefusalCode, PageRequested, PageRequestedOutcome, PanelApproved, PanelClosed, PanelKind,
    PanelManifest, PanelRefreshProvenance, PanelRefreshRequested, PanelRefreshRequestedOutcome,
    PanelReopened, PanelResultAppend, PanelState, Panels, PinPanel, PluginManagement,
    PluginManagementResult, PluginOp, PluginOutcome, PluginRefusalCode, PluginReview, PluginTarget,
    RecordsJson, RemoveTerminal, RenameTerminal, RenderStatus, Renderer, ReopenPanel, ReportRender,
    RequestId, RequestPage, RequestPanelRefresh, SessionInfo, SpaceManagement, SpaceManagementOp,
    SpaceManagementOutcome, SpaceManagementRefusalCode, SpaceManagementResult, SpacePlugins,
    SubscriptionDelivery, TermId, WireMessage,
};
use futures::future::{AbortHandle, Aborted, BoxFuture};
use futures::stream::{BoxStream, FuturesUnordered};
use futures::StreamExt;
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::{mpsc, oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinError;
use tokio::time::{Instant, Interval, MissedTickBehavior, Sleep};

use super::connection::{self, ConnEvent, ManagementWire, WriterCmd};
use super::flush::{FlushAt, FlushSchedule};
use super::layout_lane::{
    LayoutIo, LayoutOutcome, LayoutQueued, LayoutWork, SetupWork, WatchSetup,
};
use super::mcp_channel::{self, ChannelStart, McpLink, Offer};
use super::panel_calls::{PanelCall, PanelHandle};
use super::panel_lane::{LaneOutcome, PanelIo};
use super::plugin_management::{self, PluginConnection, PluginDone, PluginLane};
use super::socket::BoundSocket;
use super::{until_shutdown, ServeOptions, ServerParts, ServerStats};
use crate::core::{
    check_emit, classify_topic, dropped_notice, empty_with_errors_summary,
    execution_manifest_reply, finish_run, has_tile, layout_snapshot, loader_events, merge_listened,
    ops_from_wire, panel_error_code, panel_folder_refusal, panel_part, panel_reply, panel_result,
    panels_loading, panels_message_with_settings, parse_rfc3339_ms, payload_type, pin_answer,
    render, resolve_caller, select, space_plugins, status_push, stream_mode_of,
    AcceptedSelectionTurn, ActionEffect, ActionFacts, ActionTicket, AppendMessage, AppendTime,
    ApproveRefusal, Audience, AutomaticClear, BuiltIn, BuiltInNote, CallSource, CheckedPluginEvent,
    ClearReason, ClientRender, ConnectionId, CreateLanding, DeleteFailure, DeliveryEffect,
    DeliveryResult, Departure, Driver, EmitRefusal, EventAttribution, EventBus, EventDelivery,
    EventStreams, LastGood, LayoutEffect, LayoutOp, LayoutUnread, Layouts, ListChange,
    ListenedTopic, Listeners, ManifestRefusal, MutateError, NonNullSelectionValue, PageRefusal,
    PageRunState, PanelAnnouncement, PanelApiError, PanelCreate, PanelEffect, PanelEvent,
    PanelList, PanelStore, PanelView, PendingAppends, PluginPanelStatus, ProjectOrder,
    ProjectionInput, RecordTypeRegistry, RefreshRefusal, Refreshed, RenderRecorded, RenderStatuses,
    Responded, ResultOutcome, ResultShape, RunDescriptor, RunDone, RunInputs, RunOrder, RunOutcome,
    RunReport, RunTicket, ScheduledPreparation, ScheduledResult, Scheduler, SchedulerEffect,
    SelectedEvent, SelectionOperation, SelectionOutcome, SelectionReadRefusal,
    SelectionRefreshRefusal, SelectionRefusal, SelectionStore, SendTicket, SpaceListing,
    SpawnEffect, SpawnTicket, Spawns, StatusPush, StreamKey, SubscribeRefusal, SubscribeRequest,
    Subscribed, TerminalAction, TerminalActions, TerminalList, TopicList, TopicRefusal,
    UserApproval, ValidatedScheduledCompletion, WatchError, WatchPause, BUILT_IN_TOPICS,
    LAYOUT_FILE, MANIFEST_STILL_READING, PAGES_MAX, PANELS_DIR, UPDATED_PANELS_BYTES_MAX,
};
use crate::core::{is_reviews, DetailApproval, DetailRoute, RelatedDetailRef, RelatedDetailRoute};
use crate::core::{PanelFolder, SaveEnd, WebPages, WindowShows};
use crate::mcp_server::{
    id_in_flight_reply, prescan, CancelKey, McpAudit, McpOptions, Prescan, RespondError,
};
use crate::model::{
    parse_strict, ContentHash, EventCause, EventCursor, EventEmitter, EventSource, FollowedPath,
    HostSettings, LayoutRevision, Lifetime, Millis, PanelBody, PanelId, Provenance, SpaceFile,
    SpaceId, TermEvent, TermInfo, TileId,
};
use crate::ports::{
    space_management_refused, AgentInbox, BackendResult, CallerIdentity, CliSources, DiagramCheck,
    DiagramCheckError, DiagramVerdict, FileChange, FileMark, FollowedChange, HostDirectories,
    HostTrust, HostTrustSnapshot, LoadedPlugin, LoaderEmission, LoaderEmitError, LoaderEngine,
    LoaderEngineError, LoaderEvents, LoaderOutput, LoaderPreflight, LoaderRequest, LoaderRun,
    LoaderView, LoaderViewKey, LoaderViewReceipt, LoaderViewVerdict, Monotonic, ProjectFiles,
    ReadHostDirectory, RunFence, ScheduledLoaderRequest, ScheduledViewOutcome,
    SpaceManagementAnswer, SpaceManagementProof, SpaceManagementWork, StoreError, StreamMode,
    TerminalBackend, Trace, TrustState, TrustWriteError, WallClock,
};
#[cfg(feature = "test-support")]
use crate::ports::{LoaderEmitProbe, LoaderMailbox};
use crate::wiring::clock::MonotonicClock;
use crate::wiring::ids::IdReservation;
pub(super) use app_urls::approvals as app_url_approvals;
use app_urls::{AppUrlConn, AppUrlLane, StreamNote};
use image_paste::{ImagePaste, ImagePutDone, ImagePuts};
use local_changes::{LocalDone, LocalLane};
use mcp_events::{push_event_streams, DirectEventBudget};
use page_data::{PageDataConn, PageDataDone, PageDataLane};
use page_drives::DriveLane;
use picker::{ClientCreateAnswer, ClientCreateCall, FilesListed};
use prompt::PromptCall;
use questions::KeptQuestions;
use reviews::{reviews_owed, reviews_target};
use same_file::{FileLookedUp, TurnedCreate};
use streams::{fill_slot, streams_result, DataQueue, SlotTurn, StreamHost, StreamWake};
use threads::{Look, ThreadKey, Threads};
use tracker::KeptTracker;
use web_pages::{PageDone, PageLane, PageRead, PageWritten};

mod app_urls;
mod file_base;
mod image_paste;
mod inbox;
mod local_changes;
mod mcp_events;
mod page_data;
mod page_drives;
mod picker;
mod prompt;
mod questions;
mod reviews;
mod same_file;
mod snippet;
mod streams;
mod subscription;
mod threads;
mod tracker;
mod web_pages;
mod worktrees;

pub use page_drives::PageDriveCall;
pub use streams::StreamParts;

/// Messages the connection threads may queue before they block.
const INBOX: usize = 256;
/// Batches a connection's writer may hold. Flushes only fill an empty channel, so a close
/// message always fits.
const WRITER_QUEUE: usize = 2;
/// How long the loop waits after a failed accept, so a persistent failure can't spin.
const ACCEPT_BACKOFF: Duration = Duration::from_millis(50);
/// How many `get_panel_result` requests of each class a connection may have unanswered.
const RESULT_REQUESTS_MAX: usize = 4;
/// How many `approve_panel` requests a connection may have waiting for their write.
const APPROVALS_MAX: usize = 4;
/// The time from manifest intake allowed for a known settings or lockfile reread.
const MANIFEST_HOLD_MAX: Millis = Millis(5_000);
/// How long a related link, or a clicked row's detail, waits for its space's layout to be read
/// again.
const DETAIL_HOLD_MAX: Millis = Millis(5_000);
/// How long a private approval waits for its space's panel input to settle before it is
/// withdrawn: a stream of panel changes can't hold it forever.
const DETAIL_APPROVAL_HOLD_MAX: Millis = Millis(10_000);
/// How many `save_setting` requests a connection may have waiting for the layout lane.
const SETTING_SAVES_MAX: usize = 4;
/// How many `send_prompt` requests a connection may have running.
const PROMPT_REQUESTS_MAX: usize = 4;
const MANAGEMENT_WORKERS: usize = 4;
const MANAGEMENT_REPLIES: usize = 16;
pub(super) const MANAGEMENT_OFFER_TTL: Duration = Duration::from_secs(60);
/// The `request_page` requests a connection may have admitted and not answered.
const PAGE_REQUESTS_MAX: usize = 4;
/// The number of View emit debits in any rolling second for a panel and connection.
const VIEW_EMITS_PER_SECOND: usize = 10;

/// Why the server stopped.
#[derive(Debug)]
pub enum ServeError {
    /// The backend failed or its terminal watch ended: exit 3.
    Backend(String),
    /// The daemon's own state could not be kept, such as the ID reservation: exit 1.
    State(String),
    /// The listener or the runtime failed: exit 1.
    Io(io::Error),
}

impl ServeError {
    pub fn exit_code(&self) -> u8 {
        match self {
            ServeError::Backend(_) => 3,
            ServeError::State(_) | ServeError::Io(_) => 1,
        }
    }
}

impl fmt::Display for ServeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ServeError::Backend(text) | ServeError::State(text) => f.write_str(text),
            ServeError::Io(error) => write!(f, "server I/O failed: {error}"),
        }
    }
}

impl std::error::Error for ServeError {}

/// An admitted `request_page` whose page run has not ended.
struct PageAsk {
    request: RequestId,
    space: SpaceId,
    panel: String,
    /// The page run's generation. It never leaves the server.
    generation: u64,
}

struct ConnState {
    writer: mpsc::Sender<WriterCmd>,
    batches_unwritten: Arc<AtomicUsize>,
    socket: StdUnixStream,
    watching: bool,
    answers: VecDeque<RequestId>,
    stale: bool,
    /// Agent status or titles changed since the connection's last `terminals` message, and
    /// nothing else did.
    status_stale: bool,
    /// When the connection's last `terminals` message was queued.
    terminals_sent: Option<Millis>,
    /// Layout replies and errors owed to the connection, in the order they arose.
    layout_out: VecDeque<LayoutOut>,
    /// The space the connection watches changed since its last layout message.
    layout_stale: bool,
    /// Replies to `list_templates` and `spawn_terminal`, in the order they arose.
    spawn_out: VecDeque<DaemonMessage>,
    /// Replies to `end_terminal`, `remove_terminal` and `rename_terminal`, in the order they arose.
    terminal_out: VecDeque<DaemonMessage>,
    management: ManagementConnection,
    /// Its replies share `management`'s queue and unread count.
    plugins: PluginConnection,
    /// The connection's MCP channel, once its `mcp_open` was accepted. Dropping it closes the
    /// channel.
    mcp: Option<McpLink>,
    /// Panel control replies, in the order they arose.
    panel_out: VecDeque<PanelOut>,
    /// The threads to push at the next flush.
    threads_out: BTreeSet<ThreadKey>,
    /// The revision of the Tracker the connection has.
    tracker_sent: u64,
    questions_sent: u64,
    /// Manifest reads fenced by settings or lockfile I/O. These share the control reply cap.
    held_manifests: VecDeque<ManifestAsk>,
    selection_out: VecDeque<DaemonMessage>,
    /// The last `changes_reviews`, and the watch it was sent under.
    reviews_sent: Option<(u64, ChangesReviews)>,
    detail: DetailConnection,
    /// The ordinary `request_page` requests admitted and not answered. With the private ones in
    /// `detail.pages` they are at most [`PAGE_REQUESTS_MAX`].
    page_asks: Vec<PageAsk>,
    /// A page run in a space of one of `page_asks` ended, or something announced there changed,
    /// since the last flush, so an ask may be answerable.
    page_asks_due: bool,
    /// The `get_panel_result` requests not handed to the writer yet.
    result_out: VecDeque<ResultOut>,
    /// The `read_page_file` requests not answered whole yet.
    page_reads: VecDeque<PageRead>,
    page_data: PageDataConn,
    /// The web pages that changed since the last flush, in whatever space.
    pages_changed: BTreeSet<(SpaceId, String)>,
    app_urls: AppUrlConn,
    /// One shared writer slot, charged to both result quotas until the writer releases it.
    results_unwritten: Arc<AtomicUsize>,
    /// The appends each watched stream owes the connection, flushed after its `panels`. Cleared
    /// when its watch changes space or ends.
    stream_appends: BTreeMap<StreamKey, PendingAppends>,
    /// The same for charts and tables.
    data_queue: DataQueue,
    /// What goes first in the next free writer slot.
    slot_turn: SlotTurn,
    /// Whether what the slot last took was a result, which counts as unanswered until written.
    slot_has_result: bool,
    /// The `approve_panel` requests whose trust write is running, at most [`APPROVALS_MAX`].
    approvals: usize,
    /// The `send_prompt` requests whose send is running, at most [`PROMPT_REQUESTS_MAX`].
    prompts: usize,
    /// The connection's open image paste, if any: uploading or being written.
    image_paste: Option<ImagePaste>,
    /// The `save_setting` requests not answered yet, at most [`SETTING_SAVES_MAX`].
    saves: usize,
    /// Whether a `list_files` of the connection is being answered.
    listing: bool,
    /// The `open_file`s of the connection whose file is being looked for.
    file_lookups: usize,
    /// The plugin listing of the watched space may have changed since the connection's last
    /// `space_plugins`.
    plugins_stale: bool,
    /// The connection's last `space_plugins`, so a push that says the same is not sent.
    plugins_sent: Option<SpacePlugins>,
    /// The panels of the watched space changed since the connection's last `panels` message.
    panels_stale: bool,
    /// Why `panels_stale` is set: only the connection's own view of the space changed.
    panels_view_only: bool,
    /// The connection's last `panels`, without its request, so a push for its view alone that
    /// says the same is not sent.
    panels_sent: Option<Panels>,
    /// The connection's last `panels` message was the loading form, so it is owed another once
    /// the space has loaded.
    panels_loading_sent: bool,
    result_offers: BTreeMap<String, ResultOffer>,
    /// Rolling debits for panels in the current watch's space, including across renewal.
    view_emits: BTreeMap<String, VecDeque<Millis>>,
    /// The request of a `watch_layout` whose answer has not been flushed. No `panels` push
    /// precedes that answer.
    watch_unanswered: Option<RequestId>,
    /// Changes only when the active watch changes space or ends.
    watch_generation: u64,
    /// Selected result offers are retired even by a same-space replacement watch.
    selected_watch_generation: u64,
    /// Replies to `mcp_open` and `mcp`, in the order they arose.
    mcp_out: VecDeque<DaemonMessage>,
    /// The connection's MCP channel thread has ended.
    mcp_ended: bool,
    /// The connection's last message is queued and its input is ignored. It still counts
    /// toward `max_connections` until its writer reports the socket closed.
    closing: bool,
}

#[derive(Default)]
struct ManagementConnection {
    wire: Arc<ManagementWire>,
    replies: VecDeque<DaemonMessage>,
    running: Option<u64>,
    issuing: Option<u64>,
    offer: Option<ManagementOffer>,
}

impl ManagementConnection {
    fn retire_offer(&mut self) {
        self.issuing = None;
        self.offer = None;
    }

    fn close(&mut self) {
        self.wire.open.store(false, Ordering::SeqCst);
        self.retire_offer();
    }

    fn reply(&mut self, request: RequestId, result: SpaceManagementOutcome) {
        self.replies.push_back(management_receipt(request, result));
    }
}

#[derive(PartialEq, Eq)]
enum OfferKind {
    Close,
    StartShell,
    EndRecovery,
}

struct ManagementOffer {
    serial: u64,
    kind: OfferKind,
    target: String,
    instance: String,
    expires: Instant,
    proof: SpaceManagementProof,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ManagementAccess {
    Read,
    Authorize,
    Mutate,
}

struct ManagementLane {
    directories: Arc<dyn HostDirectories>,
    workers: Arc<Semaphore>,
    running: FuturesUnordered<BoxFuture<'static, ManagementDone>>,
    serial: u64,
    readers: usize,
    writing: bool,
}

impl ManagementLane {
    fn new(directories: Arc<dyn HostDirectories>) -> Self {
        Self {
            directories,
            workers: Arc::new(Semaphore::new(MANAGEMENT_WORKERS)),
            running: FuturesUnordered::new(),
            serial: 0,
            readers: 0,
            writing: false,
        }
    }

    fn blocked(&self, access: ManagementAccess) -> bool {
        match access {
            ManagementAccess::Read => false,
            ManagementAccess::Authorize => self.writing,
            ManagementAccess::Mutate => self.writing || self.readers != 0,
        }
    }

    fn enter(&mut self, access: ManagementAccess) {
        match access {
            ManagementAccess::Read => {}
            ManagementAccess::Authorize => self.readers += 1,
            ManagementAccess::Mutate => self.writing = true,
        }
    }

    fn leave(&mut self, access: ManagementAccess) {
        match access {
            ManagementAccess::Read => {}
            ManagementAccess::Authorize => self.readers -= 1,
            ManagementAccess::Mutate => self.writing = false,
        }
    }
}

const PLACEMENT_REQUIRED: &str = "is required: ask the user where to put the panel, then pass that tile's ID. list_tiles lists this space's tabs and tiles";

/// An agent's new panel needs a tile of the space's layout to go in.
fn check_placement(
    layouts: &mut Layouts,
    space: &SpaceId,
    placement: Option<&str>,
    now: Millis,
) -> Result<(), PanelApiError> {
    let refused = |rule: String| PanelApiError::InvalidField {
        field: "placement",
        rule,
    };
    let Some(id) = placement else {
        return Err(refused(PLACEMENT_REQUIRED.to_owned()));
    };
    let layout = layouts.open(space, now).map_err(unread)?;
    if TileId::new(id).is_ok_and(|tile| has_tile(layout, &tile)) {
        Ok(())
    } else {
        Err(refused(format!(
            "names no tile in this space ({id}): ask the user where to put the panel. list_tiles lists this space's tabs and tiles"
        )))
    }
}

fn unread(why: LayoutUnread) -> PanelApiError {
    match why {
        LayoutUnread::Loading => PanelApiError::LayoutLoading,
        LayoutUnread::Unusable(why) => PanelApiError::LayoutUnusable { why },
    }
}

fn management_access(op: &SpaceManagementOp) -> ManagementAccess {
    use SpaceManagementOp::*;
    match op {
        Inventory {} | Browse { .. } => ManagementAccess::Read,
        PreviewClose { .. }
        | InspectSpace { .. }
        | CheckEndRecovery { .. }
        | PreviewEndRecovery { .. } => ManagementAccess::Authorize,
        Create { .. }
        | Rename { .. }
        | Close { .. }
        | StartShell { .. }
        | ConfirmEndRecovery { .. } => ManagementAccess::Mutate,
    }
}

fn use_management_offer(
    slot: &mut Option<ManagementOffer>,
    op: &SpaceManagementOp,
    instance: &str,
) -> Result<Option<SpaceManagementProof>, SpaceManagementRefusalCode> {
    use SpaceManagementOp::*;
    use SpaceManagementRefusalCode::{DependenciesChanged, StaleEmptyCheck, StalePreview};
    let (kind, target, serial, stale) = match op {
        Close { space, offer } => (OfferKind::Close, space, *offer, StalePreview),
        StartShell { space, offer } => (OfferKind::StartShell, space, *offer, StaleEmptyCheck),
        ConfirmEndRecovery {
            terminal, offer, ..
        } => (
            OfferKind::EndRecovery,
            &terminal.0,
            *offer,
            DependenciesChanged,
        ),
        _ => return Ok(None),
    };
    let now = Instant::now();
    if slot.as_ref().is_some_and(|entry| entry.expires <= now) {
        *slot = None;
    }
    if !slot.as_ref().is_some_and(|entry| {
        entry.kind == kind
            && entry.target == *target
            && entry.serial == serial
            && entry.instance == instance
    }) {
        return Err(stale);
    }
    Ok(slot.take().map(|entry| entry.proof))
}

struct ManagementDone {
    conn: ConnectionId,
    request: RequestId,
    serial: u64,
    instance: String,
    access: ManagementAccess,
    answer: Result<Option<SpaceManagementAnswer>, JoinError>,
}

fn management_receipt(request: RequestId, result: SpaceManagementOutcome) -> DaemonMessage {
    DaemonMessage::SpaceManagementResult(SpaceManagementResult { request, result })
}

fn plugin_receipt(request: RequestId, result: PluginOutcome) -> DaemonMessage {
    DaemonMessage::PluginManagementResult(PluginManagementResult { request, result })
}

fn management_directories(
    directories: Arc<dyn HostDirectories>,
    worker: OwnedSemaphorePermit,
) -> Box<ReadHostDirectory> {
    let worker = Arc::new(worker);
    Box::new(move |path, mode| {
        let dirs = Arc::clone(&directories);
        let worker = Arc::clone(&worker);
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let _worker = worker;
                dirs.read(path, mode)
            })
            .await
            .map_err(|_| SpaceManagementRefusalCode::Unavailable)?
        })
    })
}

fn management_answer_fits(request: RequestId, answer: &SpaceManagementOutcome) -> bool {
    management_receipt(request, answer.clone()).encode().is_ok()
}

/// A directory alone may be trimmed. Mutations must have bounded all exact receipts
/// before the first possible send; if that invariant fails, close instead of lying.
fn fit_management_answer(
    request: RequestId,
    access: ManagementAccess,
    answer: SpaceManagementAnswer,
) -> Option<SpaceManagementAnswer> {
    use SpaceManagementOutcome as Reply;
    if management_answer_fits(request, &answer.result) {
        return Some(answer);
    }
    if let Reply::Directory {
        path,
        parent,
        entries,
        ..
    } = answer.result
    {
        let prefix = |n: usize| Reply::Directory {
            path: path.clone(),
            parent: parent.clone(),
            entries: entries[..n].to_vec(),
            truncated: true,
        };
        if management_answer_fits(request, &prefix(0)) {
            let (mut lo, mut hi) = (0, entries.len());
            while lo < hi {
                let mid = lo + (hi - lo).div_ceil(2);
                if management_answer_fits(request, &prefix(mid)) {
                    lo = mid;
                } else {
                    hi = mid - 1;
                }
            }
            return Some(prefix(lo).into());
        }
    }
    (access != ManagementAccess::Mutate)
        .then(|| space_management_refused(SpaceManagementRefusalCode::Limit).into())
}

/// A reply owed on the panel control lane.
enum PanelOut {
    /// Answered from the store when it is flushed.
    Get {
        request: RequestId,
        space: SpaceId,
        panel: String,
        from: Option<PanelPart>,
    },
    /// Answered from the scheduler when it is flushed.
    Manifest(ManifestRequest),
    BoundManifest(ManifestAsk),
    Kind(KindOut),
    /// A kind both public authority and a captured private grant allowed at intake. It keeps
    /// its place here while either can answer, and only moves to `detail.kinds` (letting later
    /// replies pass) once it must wait for private readiness.
    PairedKind(DetailKindAsk),
    DetailApproved {
        reply: PanelApproved,
        activation: RequestId,
    },
    DetailApprovalFailed {
        reply: PanelApproved,
        activation: RequestId,
        result: Option<Result<(), TrustWriteError>>,
    },
    Error(ErrorMessage),
    /// A reply that is already complete.
    Answer(DaemonMessage),
}

struct ManifestRequest {
    request: RequestId,
    space: SpaceId,
    panel: String,
}

enum ManifestTarget {
    Panel(u64),
    Detail { activation: RequestId, epoch: u64 },
}

struct ManifestAsk {
    read: ManifestRequest,
    target: ManifestTarget,
    watch: u64,
    identity: Arc<()>,
    deadline: Millis,
    waited: bool,
}

struct KindOut {
    get: GetKind,
    space: Option<SpaceId>,
    watch_generation: u64,
}

struct DetailKindAsk {
    get: GetKind,
    space: SpaceId,
    owner: (RequestId, u64),
    grants: Vec<DetailKindGrant>,
    /// The watch generation, when public authority also granted the hash at intake. That
    /// lookup is rechecked as an ordinary `KindOut` would be; the private grants never widen it.
    public: Option<u64>,
}

enum DetailKindGrant {
    Results {
        panel: String,
        first: (u64, u64, u64),
        ids: Vec<u64>,
    },
    Advertised {
        panel: String,
        kind: PanelKind,
    },
}

impl DetailKindAsk {
    /// The reply owed now, or `None` while it waits for private readiness.
    fn answer(&self, reader: DetailReader<'_>) -> Option<DaemonMessage> {
        let request = self.get.request;
        Some(match self.definition(reader) {
            Ok(kind) => kind_reply(request, self.get.hash.clone(), kind.clone()),
            Err(SelectionReadRefusal::NotReady) => return None,
            Err(_) if !reader.terminals.space_listed(&self.space) => detail_error(
                request,
                ErrorCode::UnknownSpace,
                "the host lists no such space",
            ),
            Err(_) if reader.layouts.watched(reader.conn) != Some(&self.space) => detail_error(
                request,
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space",
            ),
            Err(_) => detail_error(
                request,
                ErrorCode::InvalidRequest,
                "the kind definition is not available",
            ),
        })
    }

    fn definition<'a>(
        &self,
        reader: DetailReader<'a>,
    ) -> Result<&'a KindDefinition, SelectionReadRefusal> {
        if let Some(definition) = self
            .public
            .filter(|admitted| {
                *admitted == reader.watch_generation
                    && reader.terminals.space_listed(&self.space)
                    && reader.layouts.watched(reader.conn) == Some(&self.space)
            })
            .and_then(|_| {
                reader
                    .scheduler
                    .client_kind_definition(&self.space, reader.conn, &self.get.hash)
            })
        {
            return Ok(definition);
        }
        let active = reader
            .active(&self.space, self.owner)
            .ok_or(SelectionReadRefusal::Gone)?;
        let mut waiting = false;
        for grant in &self.grants {
            let result = match grant {
                DetailKindGrant::Results { panel, first, ids } => {
                    let Some(offer) = active
                        .offers
                        .get(panel)
                        .filter(|offer| offer.first_page() == *first)
                    else {
                        continue;
                    };
                    for id in ids.iter().filter(|id| offer.names(**id)) {
                        match reader.scheduler.detail_offered_result_kind(
                            &self.space,
                            reader.conn,
                            panel,
                            *first,
                            *id,
                            &self.get.hash,
                        ) {
                            Ok(kind) => return Ok(kind),
                            Err(SelectionReadRefusal::NotReady) => waiting = true,
                            Err(_) => {}
                        }
                    }
                    continue;
                }
                DetailKindGrant::Advertised { panel, kind } => {
                    if !active
                        .sent
                        .views
                        .iter()
                        .any(|view| view.panel == *panel && view.plugin.kind.as_ref() == Some(kind))
                    {
                        continue;
                    }
                    reader
                        .scheduler
                        .detail_advertised_kind(&self.space, reader.conn, panel, kind)
                }
            };
            match result {
                Ok(kind) => return Ok(kind),
                Err(SelectionReadRefusal::NotReady) => waiting = true,
                Err(_) => {}
            }
        }
        Err(if waiting {
            SelectionReadRefusal::NotReady
        } else {
            SelectionReadRefusal::Gone
        })
    }
}

struct DetailPageAsk {
    request: RequestId,
    space: SpaceId,
    panel: String,
    owner: (RequestId, u64),
    offer: ResultOffer,
    cursor: String,
    state: DetailPageState,
}

enum DetailPageState {
    Waiting,
    Running(u64),
    Refused(PageRefusal),
}

impl DetailPageAsk {
    fn admit(&mut self, scheduler: &mut Scheduler, conn: ConnectionId, now: Millis, ready: bool) {
        let proof = scheduler.detail_page_offer(
            &self.space,
            conn,
            &self.panel,
            self.offer.first_page(),
            &self.offer.later_pages,
            &self.cursor,
        );
        self.state = match proof {
            Ok(()) if ready => match scheduler.request_page(
                &self.space,
                &self.panel,
                Audience::Client(conn),
                &self.cursor,
                now,
            ) {
                Ok(run) => DetailPageState::Running(run.generation),
                Err(why) => DetailPageState::Refused(why),
            },
            Ok(()) | Err(PageRefusal::Input(SelectionReadRefusal::NotReady)) => return,
            Err(why) => DetailPageState::Refused(why),
        };
    }

    fn answer(&self, reader: DetailReader<'_>) -> Option<DaemonMessage> {
        let page = match (reader.active(&self.space, self.owner), &self.state) {
            (Some(_), DetailPageState::Waiting) => return None,
            (Some(_), DetailPageState::Refused(why)) => {
                return Some(page_refusal_answer(
                    self.request,
                    &self.space,
                    &self.panel,
                    why,
                ));
            }
            (Some(_), DetailPageState::Running(generation)) => reader.scheduler.detail_page_run(
                &self.space,
                reader.conn,
                &self.panel,
                self.offer.first_page(),
                &self.offer.later_pages,
                (&self.cursor, *generation),
            ),
            (None, _) => PageRunState::Superseded,
        };
        page_run_answer(self.request, &self.space, &self.panel, page)
    }
}

#[derive(Clone, Copy)]
struct DetailReader<'a> {
    terminals: &'a TerminalList,
    layouts: &'a Layouts,
    scheduler: &'a Scheduler,
    conn: ConnectionId,
    epoch: u64,
    watch_generation: u64,
    active: Option<&'a ActiveDetail>,
}

impl<'a> DetailReader<'a> {
    fn active(
        self,
        space: &SpaceId,
        (activation, epoch): (RequestId, u64),
    ) -> Option<&'a ActiveDetail> {
        self.active.filter(|active| {
            epoch == self.epoch
                && active.epoch == epoch
                && active.selection.request == activation
                && active.selection.space == space.0
                && self.terminals.space_listed(space)
                && self.layouts.watched(self.conn) == Some(space)
        })
    }
}

/// A `get_panel_result` waiting for its flush. A later ordinary pull can pass a parked private
/// pull, but ordinary pulls keep their queue order. Each class has its own admission cap;
/// both share one written-result budget after the connection's terminal output.
struct ResultOut {
    request: RequestId,
    space: SpaceId,
    panel: String,
    result_id: u64,
    selected_watch_generation: u64,
    offer: Option<ResultOffer>,
    /// The private activation and its checked watch epoch.
    private: Option<(RequestId, u64)>,
}

enum PrivateResult<'a> {
    Waiting,
    Current(&'a LastGood),
    Gone,
    Refused(ErrorCode, &'static str),
}

impl ResultOut {
    fn private_result<'a>(&self, reader: DetailReader<'a>) -> PrivateResult<'a> {
        let (activation, admitted_epoch) = self.private.expect("private result pull");
        let active = match detail_scope(
            reader.terminals,
            reader.layouts,
            reader.conn,
            &self.space,
            &self.panel,
            reader.active.filter(|_| reader.epoch == admitted_epoch),
            Some(activation),
        ) {
            Ok(active) => active,
            Err((code, message)) => return PrivateResult::Refused(code, message),
        };
        let Some(offer) = self.offer.as_ref().filter(|asked| {
            active.offers.get(&self.panel).is_some_and(|latest| {
                asked.first_page() == latest.first_page() && latest.names(self.result_id)
            })
        }) else {
            return PrivateResult::Gone;
        };
        match reader.scheduler.detail_offered_result(
            &self.space,
            reader.conn,
            &self.panel,
            offer.first_page(),
            self.result_id,
        ) {
            Ok(good) => PrivateResult::Current(good),
            Err(SelectionReadRefusal::NotReady) => PrivateResult::Waiting,
            Err(_) => PrivateResult::Gone,
        }
    }
}

const DETAIL_HANDLES_MAX: usize = 64;

/// Panel control replies a connection is owed, whether ordered or parked for readiness.
fn panel_replies(state: &ConnState) -> usize {
    state.panel_out.len()
        + state.detail.kinds.len()
        + state.held_manifests.len()
        + state.detail.held.len()
}

/// Admitted `request_page` asks, ordinary and private. [`PAGE_REQUESTS_MAX`] bounds them together.
fn page_asks_held(state: &ConnState) -> usize {
    state.page_asks.len() + state.detail.pages.len()
}

#[derive(Default)]
struct DetailConnection {
    epoch: u64,
    high_water: Option<RequestId>,
    proposal: Option<DetailProposal>,
    active: Option<ActiveDetail>,
    retired: Option<DetailModalState>,
    approvals: BTreeMap<RequestId, PendingDetailApproval>,
    /// Private reads parked for readiness. Kinds share the panel control reply limit and pages
    /// the page ask limit with the ordinary lanes; only their order is separate.
    kinds: VecDeque<DetailKindAsk>,
    pages: Vec<DetailPageAsk>,
    /// Row and related gestures made while the watched space's layout was being read again,
    /// oldest first. They count against the panel control reply limit.
    held: VecDeque<HeldDetail>,
}

struct HeldDetail {
    gesture: HeldGesture,
    deadline: Millis,
}

enum HeldGesture {
    /// A row already selected: only its detail, and so the receipt, waits.
    Row {
        row: SelectDetailRow,
        receipt: Box<DaemonMessage>,
    },
    /// A related link, whose Ref isn't known until it is proved.
    Related(SelectRelatedDetail),
}

impl HeldGesture {
    fn activation(&self) -> (RequestId, &str) {
        match self {
            Self::Row { row, .. } => (row.request, &row.space),
            Self::Related(related) => (related.request, &related.space),
        }
    }

    /// The answer to a gesture that opens nothing.
    fn refusal(self, outcome: DetailOutcome) -> DaemonMessage {
        match self {
            Self::Row { row, mut receipt } => {
                set_detail_outcome(&mut receipt, row.request, outcome);
                *receipt
            }
            Self::Related(related) => related_refusal(related.request),
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
struct EvaluatedSource {
    incarnation: u64,
    revision: u64,
    manifest: String,
    kind: String,
}

struct DetailProposal {
    epoch: u64,
    selection: SetSelection,
    anchor: DetailAnchor,
    slots: usize,
    /// What the window showed at the gesture, for a row and a related link alike.
    window: WindowShows,
}

struct ActiveDetail {
    epoch: u64,
    selection: SetSelection,
    anchor: DetailAnchor,
    window: WindowShows,
    handles: Vec<String>,
    sent: DetailModalState,
    offers: BTreeMap<String, ResultOffer>,
}

enum DetailAnchor {
    Row {
        row: SelectDetailRow,
        source: EvaluatedSource,
    },
    Related(RelatedDetailRoute),
}

impl DetailAnchor {
    fn route(&self) -> DetailRoute<'_> {
        match self {
            Self::Row { row, .. } => DetailRoute::Row(row),
            Self::Related(related) => DetailRoute::Related(related),
        }
    }

    fn destination(&self) -> Option<&RelatedDetailRef> {
        match self {
            Self::Row { .. } => None,
            Self::Related(related) => Some(&related.destination),
        }
    }
}

struct DetailWorld<'a> {
    layouts: &'a Layouts,
    panels: &'a PanelStore,
    scheduler: &'a Scheduler,
    selections: &'a SelectionStore,
}

impl DetailWorld<'_> {
    fn no_pin(
        &self,
        space: &SpaceId,
        key: &str,
        destination: Option<&RelatedDetailRef>,
        window: &WindowShows,
    ) -> Result<(), DetailOutcome> {
        if !self.scheduler.selection_ready(space) {
            return Err(DetailOutcome::NotReady);
        }
        if destination.is_some_and(|destination| !destination.agreed(space, self.selections)) {
            return Err(DetailOutcome::Superseded);
        }
        let layout = self
            .layouts
            .authoritative(space)
            .ok_or(DetailOutcome::NotReady)?;
        let compatible = |panel: &str| {
            destination.map_or(Some(true), |destination| {
                self.scheduler.related_detail_pin(space, panel, destination)
            })
        };
        match self
            .selections
            .detail_pin(space, key, layout, self.panels, compatible, window)
        {
            Some(false) => Ok(()),
            Some(true) => Err(DetailOutcome::Pinned),
            None => Err(DetailOutcome::NotReady),
        }
    }

    fn source(&self, space: &SpaceId, row: &SelectDetailRow) -> Option<EvaluatedSource> {
        self.layouts.authoritative(space)?;
        if !self
            .layouts
            .is_placed(space, &PanelId::new(row.source_panel.as_str()).ok()?)
        {
            return None;
        }
        let (member, live_revision) = self.panels.placed_detail_member(space, &row.source_panel)?;
        let (revision, manifest, kind) =
            self.scheduler
                .detail_source_identity(space, row, self.selections)?;
        (live_revision == revision).then_some(EvaluatedSource {
            incarnation: member.number(),
            revision,
            manifest,
            kind,
        })
    }

    fn proves(
        &self,
        owner: ConnectionId,
        space: &SpaceId,
        row: &SelectDetailRow,
        state: &ConnState,
    ) -> bool {
        state
            .result_offers
            .get(&row.source_panel)
            .is_some_and(|offer| {
                self.scheduler.prove_detail_row(
                    space,
                    owner,
                    row,
                    offer.first_page(),
                    &offer.later_pages,
                )
            })
    }

    fn source_current(&self, space: &SpaceId, anchor: &DetailAnchor) -> bool {
        match anchor {
            DetailAnchor::Row { row, source } => self.source(space, row).as_ref() == Some(source),
            DetailAnchor::Related(_) => true,
        }
    }
}

fn set_detail_outcome(message: &mut DaemonMessage, activation: RequestId, outcome: DetailOutcome) {
    if let DaemonMessage::DetailRowSelected(reply) = message {
        if reply.request == activation {
            match &mut reply.outcome {
                DetailRowSelectedOutcome::Applied { detail_outcome, .. }
                | DetailRowSelectedOutcome::Ignored { detail_outcome, .. } => {
                    *detail_outcome = outcome
                }
                DetailRowSelectedOutcome::Refused { .. } => {}
            }
        }
    }
}

fn displace_detail(state: &mut ConnState) {
    if let Some(proposal) = state.detail.proposal.take() {
        for message in &mut state.selection_out {
            set_detail_outcome(
                message,
                proposal.selection.request,
                DetailOutcome::Superseded,
            );
        }
    }
}

/// Answers the matching gestures still waiting for a layout reread, before whatever overtook
/// them: a newer gesture, a change to the selection or the end of the watch.
fn displace_held(state: &mut ConnState, overtaken: impl Fn(&HeldGesture) -> bool) {
    for held in std::mem::take(&mut state.detail.held) {
        if overtaken(&held.gesture) {
            let answer = held.gesture.refusal(DetailOutcome::Superseded);
            state.selection_out.push_back(answer);
        } else {
            state.detail.held.push_back(held);
        }
    }
}

/// The ordinary Gesture a clicked row makes.
fn row_selection(row: &SelectDetailRow) -> SetSelection {
    SetSelection {
        request: row.request,
        space: row.space.clone(),
        key: row.key.clone(),
        value: row.value.clone(),
        reason: combine_protocol::SelectionReason::Gesture,
        expected: None,
        chosen_in: Some(ChosenIn {
            panel: row.source_panel.clone(),
            result_id: row.row_result_id,
            row: row.row_index,
        }),
    }
}

fn related_refusal(request: RequestId) -> DaemonMessage {
    detail_error(
        request,
        ErrorCode::InvalidRequest,
        "the related link is not a supported Ref in the current detail draw",
    )
}

fn same_selection(
    left: &combine_protocol::SelectionJson,
    right: &combine_protocol::SelectionJson,
) -> bool {
    let parse = |text: &combine_protocol::SelectionJson| {
        serde_json::from_str(text.as_str())
            .ok()
            .and_then(NonNullSelectionValue::from_json)
    };
    parse(left).is_some_and(|left| Some(left) == parse(right))
}

fn detail_error(request: RequestId, code: ErrorCode, message: impl Into<String>) -> DaemonMessage {
    DaemonMessage::Error(ErrorMessage {
        request: Some(request),
        attachment: None,
        code,
        message: message.into(),
    })
}

fn detail_scope<'a>(
    terminals: &TerminalList,
    layouts: &Layouts,
    owner: ConnectionId,
    space: &SpaceId,
    panel: &str,
    active: Option<&'a ActiveDetail>,
    activation: Option<RequestId>,
) -> Result<&'a ActiveDetail, (ErrorCode, &'static str)> {
    if detail_handle_parts(panel).is_none() {
        return Err((ErrorCode::InvalidRequest, "invalid detail panel handle"));
    }
    if !terminals.space_listed(space) {
        return Err((ErrorCode::UnknownSpace, "the host lists no such space"));
    }
    if layouts.watched(owner) != Some(space) {
        return Err((
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space",
        ));
    }
    active
        .filter(|active| {
            active.selection.space == space.0
                && activation.is_none_or(|id| id == active.selection.request)
                && active.handles.iter().any(|id| id == panel)
        })
        .ok_or((
            ErrorCode::UnknownPanel,
            "the connection has no such detail panel",
        ))
}

fn private_offers(snapshot: &DetailModalState) -> BTreeMap<String, ResultOffer> {
    snapshot
        .views
        .iter()
        .filter_map(|view| {
            let result = view.plugin.announcement.as_ref()?;
            Some((
                view.panel.clone(),
                ResultOffer {
                    revision: 1,
                    target_generation: result.target_generation.unwrap_or(result.generation),
                    result_id: result.result_id,
                    later_pages: result.later_pages.clone(),
                },
            ))
        })
        .collect()
}

#[derive(Default)]
struct DetailWriteFence(std::sync::atomic::AtomicU8);

/// A private approval admitted at intake. Its write is claimed only while the space's panel
/// input is settled: until then it is held, with no worker, and a worker whose claim a new
/// panel change overtakes is taken back, not withdrawn.
struct PendingDetailApproval {
    panel: String,
    hash: String,
    space: SpaceId,
    activation: RequestId,
    /// The current worker's fence; a completion carrying another one is stale.
    fence: Arc<DetailWriteFence>,
    /// A worker was started for the current fence.
    worker: bool,
    /// Set at intake and never renewed: an approval still held then is withdrawn.
    hold_until: Millis,
}

impl DetailWriteFence {
    fn claim(&self) -> bool {
        self.0
            .compare_exchange(0, 1, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn revoke(&self) {
        self.take_back();
    }

    /// Closes the fence unless a worker claimed it; true when this call closed it.
    fn take_back(&self) -> bool {
        self.0
            .compare_exchange(0, 2, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
    }

    fn revoked(&self) -> bool {
        self.0.load(Ordering::SeqCst) == 2
    }
}

impl DetailConnection {
    fn charged(&self) -> usize {
        self.active
            .as_ref()
            .map_or(0, |active| active.handles.len())
            .max(self.proposal.as_ref().map_or(0, |proposal| proposal.slots))
    }

    fn revoke_approvals(&self) {
        for approval in self.approvals.values() {
            approval.fence.revoke();
        }
    }
}

/// What a connection's last `panels` announced for one plugin panel: the panel revision, the
/// target generation and the first page's result ID, which a selected pull is tied to, and the
/// later pages it listed, each of which may be pulled under the same offer.
#[derive(Debug, Clone, PartialEq, Eq)]
struct ResultOffer {
    revision: u64,
    target_generation: u64,
    result_id: u64,
    later_pages: Vec<u64>,
}

impl ResultOffer {
    /// Whether `result_id` is the announced first page or one of its listed later pages.
    fn names(&self, result_id: u64) -> bool {
        self.result_id == result_id || self.later_pages.contains(&result_id)
    }

    /// The revision, target generation and first page's result ID the offer was made for.
    fn first_page(&self) -> (u64, u64, u64) {
        (self.revision, self.target_generation, self.result_id)
    }
}

#[derive(Clone, Copy)]
struct PanelReadWorld<'a> {
    panels: &'a PanelStore,
    scheduler: &'a Scheduler,
    /// The host's settings as the loaders run with them; `None` names no source to review.
    settings: Option<&'a HostSettings>,
    pages: &'a WebPages,
    now: Millis,
}

/// An `approve_panel` whose trust write has ended.
struct ApprovalDone {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    panel: String,
    hash: String,
    result: Option<Result<(), TrustWriteError>>,
    private: Option<RequestId>,
    /// The fence of the private approval's worker this came from.
    fence: Option<Arc<DetailWriteFence>>,
}

enum LayoutOut {
    /// The watched space's layout, answering `request`.
    Answer(RequestId, SpaceId),
    Error(ErrorMessage),
}

enum Wake {
    Management(ManagementDone),
    Plugins(PluginDone),
    Shutdown,
    Accept(io::Result<UnixStream>),
    Inbox(ConnEvent),
    Driver,
    Watch(Option<TermEvent>),
    File(Option<FileChange>),
    /// A project file a panel follows may have changed.
    Followed(Option<FollowedChange>),
    Flush,
    Layout,
    StatusPush,
    EventFlush,
    Spawned(SpawnTicket, BackendResult<TermId>),
    TerminalAction(ActionTicket, BackendResult<()>),
    /// A prompt send ended: with its outcome, or `Aborted` when delivery cancelled it.
    Delivered(SendTicket, Result<DeliveryResult, Aborted>),
    SubscribeChecked(inbox::CheckedSubscribe),
    /// A project's Markdown files were listed.
    FilesListed(FilesListed),
    /// The file of a create was looked for among the space's file panels.
    FileLookedUp(FileLookedUp),
    /// An image paste's write ended.
    ImagePut(ImagePutDone),
    /// A scheduled loader run ended, or the engine had no place for it.
    RunDone(RunDone),
    LoaderEmit(LoaderEmitIntent),
    /// A stream's process, inbox or lines run reported.
    Stream(StreamWake),
    /// The earliest stream deadline came.
    StreamTimer,
    /// An Events panel's projection was made.
    Projected(Projected),
    Local(LocalDone),
    LocalCheck,
    /// The host's trust.json or plugin store changed.
    TrustChanged,
    /// A user's approval was written, or refused.
    Approved(ApprovalDone),
    SchedulerTick,
    Checked(CheckDone),
    Panel,
    PanelCall(Option<PanelCall>),
    /// A web page was read, one of its files was, or its record was written.
    Page(PageDone),
    PageData(PageDataDone),
    PageWritten(PageWritten),
    /// A web page's changed files have rested.
    PageDue,
    PanelIo(Result<LaneOutcome, JoinError>),
    LayoutIo(Result<LayoutOutcome, JoinError>),
    SetupDone(Result<Option<WatchSetup>, JoinError>),
    Housekeeping,
    WatchRetry,
    ThreadStored(ThreadKey),
    AnswerStored(Option<(ThreadKey, u64)>),
    /// A step of looking at a terminal whose messages are held for its menu or draft.
    Looked(TermId, Look),
    AppStream(StreamNote),
}

type EmitRemaining = Arc<dyn Fn() -> Duration + Send + Sync>;

/// One synchronous host call from a loader worker. Timeout can abandon the intent
/// until the loop takes the final commit fence, even if preparation has started.
struct LoaderEmitIntent {
    ticket: RunTicket,
    topic: String,
    payload: String,
    remaining: EmitRemaining,
    run: Weak<()>,
    state: Arc<AtomicU8>,
    reply: thread_channel::Sender<Result<EventCursor, LoaderEmitError>>,
}

const EMIT_PENDING: u8 = 0;
const EMIT_CLAIMED: u8 = 1;
const EMIT_COMMITTING: u8 = 2;
const EMIT_ABANDONED: u8 = 3;

struct AbandonIntent(Arc<AtomicU8>);

impl Drop for AbandonIntent {
    fn drop(&mut self) {
        let _ = self
            .0
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |state| {
                (state < EMIT_COMMITTING).then_some(EMIT_ABANDONED)
            });
    }
}

#[derive(Clone)]
struct LoaderEmitMailbox {
    sender: mpsc::Sender<LoaderEmitIntent>,
    #[cfg(feature = "test-support")]
    probe: Option<Arc<dyn LoaderEmitProbe>>,
}

impl LoaderEmitMailbox {
    fn send(
        &self,
        ticket: RunTicket,
        topic: String,
        payload: String,
        remaining: EmitRemaining,
        run: Weak<()>,
    ) -> Result<EventCursor, LoaderEmitError> {
        use LoaderEmitError::*;
        if run.strong_count() == 0 || remaining().is_zero() {
            return Err(StaleRun);
        }
        let waiting = AbandonIntent(Arc::new(AtomicU8::new(EMIT_PENDING)));
        let (reply, answer) = thread_channel::channel();
        self.sender
            .try_send(LoaderEmitIntent {
                ticket,
                topic,
                payload,
                remaining: Arc::clone(&remaining),
                run,
                state: Arc::clone(&waiting.0),
                reply,
            })
            .map_err(|error| match error {
                mpsc::error::TrySendError::Full(_) => RateLimited,
                mpsc::error::TrySendError::Closed(_) => Stopped,
            })?;
        #[cfg(feature = "test-support")]
        if let Some(probe) = &self.probe {
            probe.queued();
        }
        match answer.recv_timeout(remaining()) {
            Ok(result) => result,
            Err(thread_channel::RecvTimeoutError::Timeout) => Err(StaleRun),
            Err(thread_channel::RecvTimeoutError::Disconnected) => Err(Stopped),
        }
    }

    fn expired(&self, intent: &LoaderEmitIntent, _committing: bool) -> bool {
        #[cfg(feature = "test-support")]
        if let Some(expired) = self
            .probe
            .as_ref()
            .and_then(|probe| probe.expiry_override(_committing))
        {
            return expired;
        }
        (intent.remaining)().is_zero()
    }
}

impl LoaderEmitIntent {
    fn advance(&self, from: u8, to: u8, expired: impl FnOnce() -> bool) -> bool {
        self.state
            .compare_exchange(from, to, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
            && self.run.strong_count() != 0
            && !expired()
    }
}

/// An Events panel's projection, made off the loop: `through` is the ring head it was read at.
struct Projected {
    order: ProjectOrder,
    result: ScheduledResult,
    through: Option<EventCursor>,
}

/// A diagram check that finished, for the panel it was started for.
struct CheckDone {
    space: SpaceId,
    panel: String,
    revision: u64,
    result: Result<DiagramVerdict, DiagramCheckError>,
}

/// Panel work that arrived while the lane was busy, applied in arrival order once it is idle.
enum Deferred {
    Change(SpaceId, String),
    Followed(FollowedChange),
    /// The space's panels are read again at once: nothing watched them for a while.
    Reread(SpaceId),
    Check(CheckDone),
    AddSpaces,
    Client(ClientPanelCall),
    ClientCreate(ClientCreateCall),
    /// A create of a file panel whose file was looked for.
    LookedUp(FileLookedUp),
}

#[derive(Clone, PartialEq, Eq)]
enum ClientPanelKind {
    /// Closes the panel if it is still at `revision`.
    Close {
        revision: u64,
    },
    Pin,
    /// Shows a closed panel again, in `tile` when it names one.
    Reopen {
        tile: Option<String>,
    },
    /// Makes a local changes panel show another worktree, or the space's folder.
    ShowWorktree {
        worktree: Option<String>,
    },
}

/// A plugin panel a create made, waiting for its first write to land.
#[derive(Debug, Clone)]
struct PendingCreate {
    revision: u64,
    /// The plugin hash an agent's create resolved; `None` when no agent made it.
    agent_plugin_hash: Option<String>,
    /// The plugin hash a user's `create_and_place` resolved; `None` when no user made it.
    user_plugin_hash: Option<String>,
}

/// A `close_panel`, `pin_panel` or `reopen_panel` a client sent.
struct ClientPanelCall {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    panel: String,
    kind: ClientPanelKind,
}

/// A client call whose store call has run, answered at the next idle point once its file work is done.
struct ClientAnswer {
    call: ClientPanelCall,
    /// The store's refusal, if it refused the call.
    refused: Option<PanelApiError>,
}

/// A reply to a panel call, held until the call's file work has run.
enum PanelAnswer {
    Responded(
        oneshot::Sender<Result<Result<Responded, RespondError>, PanelApiError>>,
        Result<Result<Responded, RespondError>, PanelApiError>,
    ),
    /// The answer to a close or remove, which becomes an error when the panel's scratch folder
    /// couldn't be deleted.
    Ended(
        SpaceId,
        oneshot::Sender<Result<PanelView, PanelApiError>>,
        Result<PanelView, PanelApiError>,
    ),
    View(
        oneshot::Sender<Result<PanelView, PanelApiError>>,
        Result<PanelView, PanelApiError>,
    ),
    List(
        oneshot::Sender<Result<PanelList, PanelApiError>>,
        Result<PanelList, PanelApiError>,
    ),
    Get(
        oneshot::Sender<Result<(PanelView, String), PanelApiError>>,
        Result<(PanelView, String), PanelApiError>,
    ),
    Render(
        oneshot::Sender<Result<Vec<ClientRender>, PanelApiError>>,
        Result<Vec<ClientRender>, PanelApiError>,
    ),
    Dropped(
        oneshot::Sender<Result<Option<DroppedNotice>, PanelApiError>>,
        Result<Option<DroppedNotice>, PanelApiError>,
    ),
    Emitted(
        oneshot::Sender<Result<Result<EventCursor, EmitRefusal>, PanelApiError>>,
        Result<Result<EventCursor, EmitRefusal>, PanelApiError>,
    ),
    Topics(
        oneshot::Sender<Result<TopicList, PanelApiError>>,
        Result<TopicList, PanelApiError>,
    ),
    Subscribed(
        oneshot::Sender<Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>>,
        Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>,
    ),
    Unsubscribed(
        oneshot::Sender<Result<bool, PanelApiError>>,
        Result<bool, PanelApiError>,
    ),
    PluginPanels(
        oneshot::Sender<Result<Vec<PluginPanelStatus>, PanelApiError>>,
        Result<Vec<PluginPanelStatus>, PanelApiError>,
    ),
    Refreshed(
        oneshot::Sender<Result<Result<Refreshed, RefreshRefusal>, PanelApiError>>,
        Result<Result<Refreshed, RefreshRefusal>, PanelApiError>,
    ),
}

impl PanelAnswer {
    /// The caller may have stopped waiting, which is not an error.
    fn send(self, failures: &[DeleteFailure]) {
        match self {
            PanelAnswer::Ended(space, reply, result) => {
                let result =
                    result.and_then(|view| match delete_failure(failures, &space, &view.id) {
                        Some(error) => Err(error),
                        None => Ok(view),
                    });
                drop(reply.send(result))
            }
            PanelAnswer::View(reply, result) => drop(reply.send(result)),
            PanelAnswer::List(reply, result) => drop(reply.send(result)),
            PanelAnswer::Get(reply, result) => drop(reply.send(result)),
            PanelAnswer::Render(reply, result) => drop(reply.send(result)),
            PanelAnswer::Dropped(reply, result) => drop(reply.send(result)),
            PanelAnswer::Emitted(reply, result) => drop(reply.send(result)),
            PanelAnswer::Topics(reply, result) => drop(reply.send(result)),
            PanelAnswer::Subscribed(reply, result) => drop(reply.send(result)),
            PanelAnswer::Unsubscribed(reply, result) => drop(reply.send(result)),
            PanelAnswer::PluginPanels(reply, result) => drop(reply.send(result)),
            PanelAnswer::Refreshed(reply, result) => drop(reply.send(result)),
            PanelAnswer::Responded(reply, result) => drop(reply.send(result)),
        }
    }
}

/// The error for a close of `panel` whose scratch folder couldn't be deleted, if there was one.
fn delete_failure(
    failures: &[DeleteFailure],
    space: &SpaceId,
    panel: &str,
) -> Option<PanelApiError> {
    failures
        .iter()
        .find(|failure| failure.space == *space && failure.panel == panel)
        .map(|failure| PanelApiError::DeleteFailed {
            id: failure.panel.clone(),
            detail: failure.detail.clone(),
        })
}

type Watch = BoxStream<'static, TermEvent>;
type Changes = BoxStream<'static, FileChange>;
type Spawning = FuturesUnordered<BoxFuture<'static, (SpawnTicket, BackendResult<TermId>)>>;
type TerminalCalls = FuturesUnordered<BoxFuture<'static, (ActionTicket, BackendResult<()>)>>;
type Delivering =
    FuturesUnordered<BoxFuture<'static, (SendTicket, Result<DeliveryResult, Aborted>)>>;
type Subscribing = FuturesUnordered<BoxFuture<'static, inbox::CheckedSubscribe>>;
type Checking = FuturesUnordered<BoxFuture<'static, CheckDone>>;

struct Server {
    driver: Driver,
    management: ManagementLane,
    plugins: PluginLane,
    terminals: TerminalList,
    host_id: HostId,
    ids: IdReservation,
    clock: MonotonicClock,
    options: ServeOptions,
    stats: Arc<ServerStats>,
    conns: BTreeMap<ConnectionId, ConnState>,
    schedule: FlushSchedule,
    inbox_tx: mpsc::Sender<ConnEvent>,
    inbox: mpsc::Receiver<ConnEvent>,
    listener: UnixListener,
    watch: Option<Watch>,
    layouts: Layouts,
    changes: Option<Changes>,
    flush_timer: Pin<Box<Sleep>>,
    flush_armed: bool,
    layout_timer: Pin<Box<Sleep>>,
    layout_armed: bool,
    /// Wakes the server when the earliest status-only `terminals` push is due.
    status_timer: Pin<Box<Sleep>>,
    status_armed: bool,
    /// The space event bus: this loop is its only writer.
    bus: EventBus,
    /// Wakes the server when the earliest pending `agent.status` is due.
    event_timer: Pin<Box<Sleep>>,
    event_armed: bool,
    spawns: Spawns,
    spawning: Spawning,
    terminal_actions: TerminalActions,
    terminal_calls: TerminalCalls,
    /// The agents' event subscriptions: core decides, this loop runs the sends.
    delivery: EventDelivery,
    /// The open `events/stream` requests of the MCP channels: this loop is their only writer.
    event_streams: EventStreams<CancelKey>,
    /// The subscribed terminals as the last `terminals` push showed them.
    subscribed_pushed: BTreeMap<String, SubscriptionDelivery>,
    /// The session rows the last push showed.
    sessions_pushed: Vec<(SpaceId, SessionInfo)>,
    /// The prompt sends running beside the loop, each abortable.
    delivering: Delivering,
    /// How to cancel each send in `delivering`.
    send_aborts: BTreeMap<SendTicket, AbortHandle>,
    /// The agents' own inboxes.
    agent_inbox: Arc<dyn AgentInbox>,
    /// The subscriptions whose inbox is being checked beside the loop.
    subscribing: Subscribing,
    /// The `send_prompt` requests whose send is running, to answer when it ends.
    prompt_calls: BTreeMap<SendTicket, PromptCall>,
    /// The request threads of panels, and their sends that are running.
    threads: Threads,
    /// What agents registered for the user.
    tracker: KeptTracker,
    questions: KeptQuestions,
    /// The image pastes whose write is running, answered when each ends.
    image_puts: ImagePuts,
    /// The uploading and writing image pastes of every connection, at most
    /// `IMAGE_PASTES_MAX`.
    image_pastes_open: usize,
    /// The paste files named so far in this run of the daemon.
    paste_names: u64,
    next_detail: u64,
    host_trust: Arc<dyn HostTrust>,
    /// The sources this loop calls itself (`server/snippet.rs`).
    sources: Arc<dyn CliSources>,
    applied_host_trust: Option<HostTrustSnapshot>,
    /// Serializes private write entry with trust revalidation, not with the trust write itself.
    detail_approval_claim: Arc<Mutex<()>>,
    /// A [`Server::panel_turn`] is running, so a nested one takes neither the claim lock nor
    /// the recheck.
    panel_turn_open: bool,
    /// Which plugin panels' loaders run, when and with what: core decides, this loop runs them.
    scheduler: Scheduler,
    selections: SelectionStore,
    accepted_selections: BTreeMap<SpaceId, AcceptedSelectionTurn>,
    /// How a spawned loader run reports back; the loop keeps a sender so the receiver stays open.
    runs_tx: mpsc::UnboundedSender<RunDone>,
    runs: mpsc::UnboundedReceiver<RunDone>,
    loader_emit_tx: LoaderEmitMailbox,
    loader_emits: Option<mpsc::Receiver<LoaderEmitIntent>>,
    /// The streams this server runs; `None` when the server was given none.
    stream_host: Option<StreamHost>,
    /// How the streams' threads report back; the loop keeps the sender so the receiver stays open.
    _stream_tx: mpsc::UnboundedSender<StreamWake>,
    stream_rx: mpsc::UnboundedReceiver<StreamWake>,
    /// Wakes the server when the earliest stream deadline is due.
    stream_timer: Pin<Box<Sleep>>,
    stream_armed: bool,
    /// How a projection made on a blocking thread reports back.
    projections_tx: mpsc::UnboundedSender<Projected>,
    local: LocalLane,
    local_reads: mpsc::UnboundedReceiver<LocalDone>,
    local_timer: Pin<Box<Sleep>>,
    local_armed: bool,
    projections: mpsc::UnboundedReceiver<Projected>,
    /// Each scheduled run in flight's fence, cancelled when the scheduler withdraws the run.
    run_fences: BTreeMap<RunTicket, RunFence>,
    /// The host trust's hook leaves a token here when trust.json or the plugin store changed.
    trust_wake: mpsc::Receiver<()>,
    /// How a spawned approval write reports back; the loop keeps a sender so the receiver stays
    /// open.
    approvals_tx: mpsc::UnboundedSender<ApprovalDone>,
    approvals: mpsc::UnboundedReceiver<ApprovalDone>,
    /// Wakes the server when the scheduler's earliest interval run or busy pause is due.
    scheduler_timer: Pin<Box<Sleep>>,
    scheduler_armed: bool,
    /// The spaces whose plugin panels the scheduler hasn't been told of since they changed.
    scheduler_dirty: BTreeSet<SpaceId>,
    /// Plugin panels this daemon created whose first write hasn't landed yet: the scheduler sees
    /// one, and an agent's create marks it, only once its write won (see `pump_scheduler`).
    pending_creates: BTreeMap<(SpaceId, String), PendingCreate>,
    panels: PanelStore,
    page_lane: PageLane,
    page_data: PageDataLane,
    drive_lane: DriveLane,
    app_url_lane: AppUrlLane,
    layout_io: LayoutIo,
    /// The layout or template file work running on a blocking thread, if any.
    layout_running: Option<BoxFuture<'static, Result<LayoutOutcome, JoinError>>>,
    /// Layout and template work asked for and not started yet, in the order asked.
    layout_queue: VecDeque<LayoutQueued>,
    /// The watch setup running on its own blocking thread, if any.
    setup_running: Option<BoxFuture<'static, Result<Option<WatchSetup>, JoinError>>>,
    /// What `setup_running` is doing.
    setup_work: Option<SetupWork>,
    /// Watches waiting to be started or stopped, each space's in the order asked. No two in a
    /// row for one space, the running one included, ask the same.
    setup_queue: VecDeque<SetupWork>,
    /// The space whose first watch, in the watch-setup queue, the panel lane waits for.
    panel_watch: Option<SpaceId>,
    panel_io: PanelIo,
    /// The workspace panels the file store was last told each space serves
    /// ([`PanelIo::served_panels`]).
    served_told: BTreeMap<SpaceId, Vec<String>>,
    /// The project files each space was last said to follow ([`PanelIo::follow`]); a space that
    /// follows none isn't here.
    follow_told: BTreeMap<SpaceId, Vec<FollowedPath>>,
    /// The changes of the followed files.
    followed: Option<BoxStream<'static, FollowedChange>>,
    /// The panel file effect running on a blocking thread, if any.
    panel_running: Option<BoxFuture<'static, Result<LaneOutcome, JoinError>>>,
    /// Effects taken from the panel store and not started yet.
    panel_queue: VecDeque<PanelEffect>,
    /// Panel work that arrived while the lane was busy.
    panel_deferred: VecDeque<Deferred>,
    /// A `create` waiting for its new space to load.
    parked_create: Option<PanelCall>,
    /// The tool calls that wait for a followed file to be read, by panel.
    file_reads: Vec<(SpaceId, String, std::sync::mpsc::Sender<()>)>,
    /// Panels a close or remove may have deleted: each is taken out of its space's layout at the
    /// next idle point, if the store then holds it removed.
    removals: Vec<(SpaceId, String)>,
    /// The scratch deletes that failed, for the answers sent at this idle point.
    delete_failures: Vec<DeleteFailure>,
    /// Client close and pin calls the store has taken, answered at the next idle point.
    client_answers: Vec<ClientAnswer>,
    /// Client creates the store has taken, answered at the next idle point.
    client_creates: Vec<ClientCreateAnswer>,
    project_files: Arc<dyn ProjectFiles>,
    /// The `list_files` listings that run beside the loop.
    listings: FuturesUnordered<BoxFuture<'static, FilesListed>>,
    /// The lookups of creates of file panels that run beside the loop.
    file_lookups: FuturesUnordered<BoxFuture<'static, FileLookedUp>>,
    render: RenderStatuses,
    diagram_check: Arc<dyn DiagramCheck>,
    wall: Arc<dyn WallClock>,
    /// Diagram checks that run beside the loop, never awaited inline.
    checking: Checking,
    panel_timer: Pin<Box<Sleep>>,
    panel_armed: bool,
    panel_calls: Option<BoxStream<'static, PanelCall>>,
    panel_answers: Vec<PanelAnswer>,
    housekeeping: Interval,
    /// The spaces the file store could not watch, with the error of the last attempt.
    unwatched: BTreeMap<SpaceId, String>,
    /// The spaces some watch has succeeded for, by the panels or a watch setup, since they were
    /// last paused.
    ever_watched: BTreeSet<SpaceId>,
    /// Decides which spaces' watches rest while nothing uses them.
    watch_pause: WatchPause,
    unused_clock: Arc<dyn Monotonic>,
    watch_retry: Interval,
    callers: Option<Arc<dyn CallerIdentity>>,
    audit: Arc<dyn McpAudit>,
    loader_engine: Arc<dyn LoaderEngine>,
    /// The server's own panel channel, for the MCP channels' tool threads.
    mcp_panels: PanelHandle,
    /// MCP slots taken, which is what `max_mcp_connections` counts. A slot is taken by an
    /// accepted `mcp_open` and freed once the connection is removed and its channel thread has
    /// ended, in either order.
    mcp_slots: usize,
    /// Removed connections whose MCP channel thread has not ended yet; each still holds a slot.
    mcp_lingering: HashSet<ConnectionId>,
}

/// What the backend reported when the server started watching it.
pub struct Watched {
    watch: Watch,
    list: Vec<TermInfo>,
}

/// Watches the backend's terminals and then lists them, so no change between the two is lost.
pub async fn watch_backend(backend: &dyn TerminalBackend) -> Result<Watched, ServeError> {
    let watch = backend
        .watch()
        .await
        .map_err(|error| ServeError::Backend(format!("cannot watch terminals: {error}")))?;
    let list = backend
        .list()
        .await
        .map_err(|error| ServeError::Backend(format!("cannot list terminals: {error}")))?;
    Ok(Watched { watch, list })
}

/// Serves `socket` until `shutdown` completes or something fails.
///
/// The initial watch and list race `shutdown`, so a backend that never answers can't keep the
/// server from stopping.
pub async fn serve(
    socket: BoundSocket,
    parts: ServerParts,
    options: ServeOptions,
    shutdown: impl Future<Output = ()>,
    stats: Arc<ServerStats>,
) -> Result<(), ServeError> {
    let mut shutdown = std::pin::pin!(shutdown);
    let backend = Arc::clone(parts.driver.backend());
    match until_shutdown(shutdown.as_mut(), watch_backend(&*backend)).await {
        None => Ok(()),
        Some(watched) => serve_watched(socket, parts, watched?, options, shutdown, stats).await,
    }
}

/// Serves `socket` from a backend that is already watched and listed, until `shutdown`
/// completes or something fails.
pub async fn serve_watched(
    socket: BoundSocket,
    parts: ServerParts,
    watched: Watched,
    options: ServeOptions,
    shutdown: impl Future<Output = ()>,
    stats: Arc<ServerStats>,
) -> Result<(), ServeError> {
    let BoundSocket { listener, lock } = socket;
    listener.set_nonblocking(true).map_err(ServeError::Io)?;
    let listener = UnixListener::from_std(listener).map_err(ServeError::Io)?;

    let ServerParts {
        mut driver,
        mut terminals,
        host_id,
        ids,
        clock,
        unused_clock,
        file_store,
        threads,
        tracker,
        layout_timing,
        project_dirs,
        host_directories,
        diagram_check,
        wall_clock,
        scratch,
        project_files,
        page_files,
        page_data,
        loopback,
        panel_timing,
        panel_calls,
        caller_identity,
        mcp_audit,
        loader_engine,
        local_changes,
        host_trust,
        scheduler: scheduler_settings,
        streams,
        plugin_host,
        agent_inbox,
        sources,
    } = parts;
    let Watched { watch, list } = watched;
    let file_store_for_lane = Arc::clone(&file_store);
    let lane_trust = Arc::clone(&host_trust);
    let instance = driver.backend().instance();
    driver.core_mut().set_backend_instance(instance);
    terminals.apply_list(&list);
    terminals.take_changed();
    let (mcp_calls, mut mcp_rx) = mpsc::channel(64);
    let internal = futures::stream::poll_fn(move |cx| mcp_rx.poll_recv(cx)).boxed();
    let panel_calls = match panel_calls {
        Some(mut calls) => {
            let external = futures::stream::poll_fn(move |cx| calls.poll_recv(cx));
            futures::stream::select(external, internal).boxed()
        }
        None => internal,
    };

    #[cfg_attr(not(feature = "test-support"), allow(unused_mut))]
    let mut delivery = EventDelivery::new(options.delivery);
    #[cfg(feature = "test-support")]
    for app in &options.extra_verified_apps {
        delivery.allow_app(app.clone());
    }

    let (trust_tx, trust_wake) = mpsc::channel::<()>(1);
    host_trust.on_change(Box::new(move || {
        let _ = trust_tx.try_send(());
    }));
    let (runs_tx, runs) = mpsc::unbounded_channel();
    let (loader_emit_tx, loader_emits) = mpsc::channel(4);
    let loader_emit_tx = LoaderEmitMailbox {
        sender: loader_emit_tx,
        #[cfg(feature = "test-support")]
        probe: loader_engine.emit_probe(),
    };
    let (projections_tx, projections) = mpsc::unbounded_channel();
    let (local_tx, local_reads) = mpsc::unbounded_channel();
    let (stream_tx, stream_rx) = mpsc::unbounded_channel();
    let stream_host = streams.map(|parts| {
        StreamHost::new(
            parts,
            stream_tx.clone(),
            Arc::new(clock),
            Arc::clone(&wall_clock),
        )
    });
    let (approvals_tx, approvals) = mpsc::unbounded_channel();
    let (inbox_tx, inbox) = mpsc::channel(INBOX);
    let event_host = host_id.clone();
    let event_limits = options.events;
    let mut bus = EventBus::new(event_host, event_limits);
    bus.set_instance(driver.backend().instance());
    bus.name_terminals(terminals.event_names());
    #[cfg(not(feature = "test-support"))]
    let plugin_offer_ttl = plugin_management::PLUGIN_OFFER_TTL;
    #[cfg(feature = "test-support")]
    let plugin_offer_ttl = options.plugin_offer_ttl;
    let mut housekeeping = tokio::time::interval(options.housekeeping);
    housekeeping.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut watch_retry =
        tokio::time::interval_at(Instant::now() + options.watch_retry, options.watch_retry);
    watch_retry.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let tracker = KeptTracker::load(tracker, wall_clock.now_unix_ms(), driver.core_mut());
    let mut server = Server {
        driver,
        management: ManagementLane::new(host_directories),
        plugins: PluginLane::new(
            plugin_host,
            Arc::clone(&host_trust),
            Arc::clone(&mcp_audit),
            plugin_offer_ttl,
        ),
        terminals,
        host_id,
        ids,
        clock,
        schedule: FlushSchedule::new(options.flush_interval),
        options,
        stats,
        conns: BTreeMap::new(),
        inbox_tx,
        inbox,
        listener,
        watch: Some(watch),
        layouts: Layouts::new(layout_timing),
        changes: Some(file_store.changes()),
        flush_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        flush_armed: false,
        layout_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        layout_armed: false,
        status_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        status_armed: false,
        bus,
        event_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        event_armed: false,
        spawns: Spawns::new(project_dirs),
        spawning: FuturesUnordered::new(),
        terminal_actions: TerminalActions::new(),
        terminal_calls: FuturesUnordered::new(),
        delivery,
        event_streams: EventStreams::new(event_limits.streams_per_channel),
        subscribed_pushed: BTreeMap::new(),
        sessions_pushed: Vec::new(),
        delivering: FuturesUnordered::new(),
        agent_inbox,
        subscribing: FuturesUnordered::new(),
        send_aborts: BTreeMap::new(),
        prompt_calls: BTreeMap::new(),
        threads: Threads::load(threads),
        tracker,
        questions: KeptQuestions::default(),
        image_puts: FuturesUnordered::new(),
        image_pastes_open: 0,
        paste_names: 0,
        next_detail: 1,
        host_trust,
        sources,
        applied_host_trust: None,
        detail_approval_claim: Arc::default(),
        panel_turn_open: false,
        scheduler: Scheduler::new_selection_aware(scheduler_settings, Default::default()),
        selections: SelectionStore::new().map_err(|error| ServeError::State(error.to_string()))?,
        accepted_selections: BTreeMap::new(),
        runs_tx,
        runs,
        loader_emit_tx,
        loader_emits: Some(loader_emits),
        stream_host,
        _stream_tx: stream_tx,
        stream_rx,
        stream_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        stream_armed: false,
        projections_tx,
        projections,
        local: LocalLane::new(local_changes, local_tx),
        local_reads,
        local_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        local_armed: false,
        run_fences: BTreeMap::new(),
        trust_wake,
        approvals_tx,
        approvals,
        scheduler_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        scheduler_armed: false,
        scheduler_dirty: BTreeSet::new(),
        pending_creates: BTreeMap::new(),
        panels: PanelStore::new(panel_timing),
        page_lane: PageLane::new(Arc::clone(&page_files), Arc::clone(&page_data)),
        page_data: PageDataLane::new(Arc::clone(&page_data)),
        drive_lane: DriveLane::default(),
        app_url_lane: AppUrlLane::new(loopback),
        layout_io: LayoutIo::new(Arc::clone(&file_store_for_lane), lane_trust),
        layout_running: None,
        layout_queue: VecDeque::new(),
        setup_running: None,
        setup_work: None,
        setup_queue: VecDeque::new(),
        panel_watch: None,
        followed: Some(project_files.changes()),
        panel_io: PanelIo::new(
            Arc::clone(&file_store_for_lane),
            scratch,
            Arc::clone(&project_files),
            page_files,
            page_data,
        ),
        served_told: BTreeMap::new(),
        follow_told: BTreeMap::new(),
        panel_running: None,
        panel_queue: VecDeque::new(),
        panel_deferred: VecDeque::new(),
        parked_create: None,
        file_reads: Vec::new(),
        removals: Vec::new(),
        delete_failures: Vec::new(),
        client_answers: Vec::new(),
        client_creates: Vec::new(),
        project_files,
        listings: FuturesUnordered::new(),
        file_lookups: FuturesUnordered::new(),
        render: RenderStatuses::new(),
        diagram_check,
        wall: wall_clock,
        checking: FuturesUnordered::new(),
        panel_timer: Box::pin(tokio::time::sleep(Duration::ZERO)),
        panel_armed: false,
        panel_calls: Some(panel_calls),
        panel_answers: Vec::new(),
        housekeeping,
        unwatched: BTreeMap::new(),
        ever_watched: BTreeSet::new(),
        watch_pause: WatchPause::new(),
        unused_clock,
        watch_retry,
        callers: caller_identity,
        audit: mcp_audit,
        loader_engine,
        mcp_panels: PanelHandle::new(mcp_calls),
        mcp_slots: 0,
        mcp_lingering: HashSet::new(),
    };
    // The deterministic server tests drive individual wakes and lane drains after normal
    // construction, without racing a timer or a second inbox consumer.
    #[cfg(all(test, feature = "test-support"))]
    if let Some(capture) = tests::SERVER_CAPTURE.with_borrow_mut(Option::take) {
        let _ = capture.send(server);
        return Ok(());
    }
    let mut shutdown = std::pin::pin!(shutdown);
    let now = server.clock.now();
    server.reread_host_trust();
    server.panels.start(now);
    server.add_terminal_spaces(now);
    // The start-up load runs before the first wake, so the timers are armed and a call that
    // arrives first finds the spaces loading or loaded.
    let result = match until_shutdown(shutdown.as_mut(), server.settle()).await {
        None => Ok(()),
        Some(Err(error)) => Err(error),
        Some(Ok(())) => server.run(shutdown.as_mut()).await,
    };
    drop(server.loader_emits.take());
    server.local.shutdown();
    // The panel file work in flight is awaited, so nothing is left running on a blocking
    // thread. Nothing more starts.
    if let Some(running) = server.panel_running.take() {
        let _ = running.await;
    }
    // A watch setup in flight is awaited too, and the ones still queued are dropped.
    if let Some(running) = server.setup_running.take() {
        let _ = running.await;
    }
    server.finish_pages().await;
    server.setup_queue.clear();
    // A write that found an outside edit is rebased by the conflict and written by the second
    // pass. Panels have nothing to flush: a save retry still held here is lost, and a call
    // still queued is dropped with the receiver, which its handle reports as a stopped server.
    let flushed = server.finish_layouts().await;
    server.stop_streams();
    server.close_all();
    // Its last writes land while the data directory is still this daemon's.
    server.threads.close();
    server.tracker.close();
    drop(lock);
    result.and(flushed)
}

/// Applies a batch's withdrawals before anything else in it, and returns the rest in order.
/// Every fence the batch closes is closed before a read, run or write of the batch launches, so
/// a worker that wins its claim did so before the batch's reads began. A run the batch both
/// orders and withdraws gets a fence that is already closed, so it never starts.
fn withdraw_first(
    effects: Vec<SchedulerEffect>,
    fences: &mut BTreeMap<RunTicket, RunFence>,
) -> Vec<SchedulerEffect> {
    let (withdrawals, rest): (Vec<_>, Vec<_>) = effects
        .into_iter()
        .partition(|effect| matches!(effect, SchedulerEffect::Cancel(_)));
    let ordered: BTreeSet<RunTicket> = rest
        .iter()
        .filter_map(|effect| match effect {
            SchedulerEffect::Run(order) => Some(order.ticket),
            _ => None,
        })
        .collect();
    for effect in withdrawals {
        if let SchedulerEffect::Cancel(ticket) = effect {
            if ordered.contains(&ticket) {
                fence_for(fences, ticket).cancel();
            } else {
                cancel_fence(fences, ticket);
            }
        }
    }
    rest
}

/// Withdraws the run `ticket`, if it is in flight.
fn cancel_fence(fences: &BTreeMap<RunTicket, RunFence>, ticket: RunTicket) {
    if let Some(fence) = fences.get(&ticket) {
        fence.cancel();
    }
}

/// The fence a run about to be spawned goes with: one already closed if its batch withdrew it.
fn fence_for(fences: &mut BTreeMap<RunTicket, RunFence>, ticket: RunTicket) -> RunFence {
    fences.entry(ticket).or_default().clone()
}

struct ViewAdmission {
    key: LoaderViewKey,
    preparation: Arc<Mutex<Option<ScheduledPreparation>>>,
}

impl ViewAdmission {
    fn new(
        view: &serde_json::Value,
        now_ms: u64,
        prepare: impl FnOnce(&LoaderRun) -> ScheduledPreparation + Send + 'static,
    ) -> (Self, LoaderView) {
        let preparation = Arc::new(Mutex::new(None));
        let slot = Arc::clone(&preparation);
        let (view, key) = LoaderView::new(view.to_string().into(), now_ms, move |run| {
            let prepared = prepare(run);
            let shape = match &prepared {
                ScheduledPreparation::Refused(_) => LoaderPreflight::Refused,
                ScheduledPreparation::Admitted(prepared) => match prepared.shape() {
                    ResultShape::BareArray => LoaderPreflight::BareArray,
                    ResultShape::EnvelopeRecords => LoaderPreflight::EnvelopeRecords,
                },
            };
            *slot.lock().unwrap() = Some(prepared);
            shape
        });
        (Self { key, preparation }, view)
    }

    fn take(
        self,
        receipt: &LoaderViewReceipt,
    ) -> Option<(LoaderViewVerdict, ScheduledPreparation)> {
        let verdict = receipt.verdict_for(&self.key)?;
        self.preparation
            .lock()
            .unwrap()
            .take()
            .map(|prepared| (verdict, prepared))
    }
}

/// Runs one scheduled loader and reports how it ended. A run the engine has no place for goes
/// back as busy, so the scheduler tries it again; one withdrawn through `fence` before it
/// started goes back as skipped.
async fn run_order(
    engine: &dyn LoaderEngine,
    wall: &dyn WallClock,
    dispatched_ms: u64,
    order: RunOrder,
    events: LoaderEvents,
    fence: RunFence,
    emit: Option<LoaderEmitMailbox>,
) -> RunDone {
    let record_schema = order.record_schema();
    let RunOrder {
        ticket,
        space,
        panel,
        generation,
        loader,
        time_limit_secs,
        params,
        allowed_cli,
        checkout,
        mcp_access,
        descriptor,
        kind,
        s2,
        page,
        ..
    } = order;
    let shared = s2.selection.is_none();
    let (stream_mode, inputs) = match &descriptor {
        RunDescriptor::Registry(descriptor) => (
            match stream_mode_of(descriptor) {
                StreamMode::Log => StreamMode::Log,
                // A chart or a table streams only for all its clients at once, in Combine's own
                // record types.
                mode if shared && kind.is_none() => mode,
                _ => StreamMode::Off,
            },
            Some(Box::new(RunInputs {
                source: Arc::clone(&loader),
                params: Arc::from(params.as_str()),
                descriptor: descriptor.clone(),
            })),
        ),
        RunDescriptor::Own(_) => (StreamMode::Off, None),
    };
    let request = LoaderRequest {
        checkout,
        page,
        source: loader.to_string(),
        params,
        selection: Some(s2.selection.map(|selection| *selection).unwrap_or_default()),
        allowed_cli: Some(allowed_cli),
        mcp_access,
        events,
        stream_mode,
        time_limit_secs,
        record_schema,
    };
    let (admission, view) =
        match kind {
            Some(kind) => {
                let view = kind.view().expect("an admitted kind has a View");
                let validation = s2.validation.clone();
                let (admission, view) = ViewAdmission::new(view, dispatched_ms, move |run| {
                    match RecordTypeRegistry::shipped() {
                        Ok(registry) => validation.prepare(registry, run),
                        Err(_) => {
                            ScheduledPreparation::Refused(validation.unavailable(run.finished_ms))
                        }
                    }
                });
                (Some(admission), Some(view))
            }
            None => (None, None),
        };
    let live = Arc::new(());
    let emission = emit.map(|sender| {
        if order.client_dependent {
            LoaderEmission::ClientDependent
        } else {
            let run = Arc::downgrade(&live);
            LoaderEmission::Shared(Box::new(move |topic, payload, remaining| {
                sender.send(ticket, topic, payload, remaining, run.clone())
            }))
        }
    });
    let request = ScheduledLoaderRequest {
        loader: request,
        view,
        emission,
    };
    let reply = engine.run_scheduled(space.clone(), request, fence).await;
    drop(live);
    match reply {
        Ok(reply) => {
            let (run, view) = reply.into_parts();
            let unavailable = || s2.validation.unavailable(run.finished_ms);
            let finish = || match RecordTypeRegistry::shipped() {
                Ok(registry) => s2.validation.validate(registry, &run),
                Err(_) => unavailable(),
            };
            let (result, may_stream) = match (admission, view) {
                (None, _) => (finish(), true),
                (Some(_), ScheduledViewOutcome::Unchecked)
                    if !matches!(run.output, LoaderOutput::Returned(_)) =>
                {
                    // Includes a watchdog reply: never consult the slot without a receipt.
                    (finish(), false)
                }
                (Some(admission), ScheduledViewOutcome::Checked(receipt)) => {
                    match (admission.take(&receipt), &run.output) {
                        (
                            Some((
                                LoaderViewVerdict::PreflightRefused,
                                ScheduledPreparation::Refused(completion),
                            )),
                            LoaderOutput::Returned(_),
                        ) => (completion, false),
                        (
                            Some((
                                LoaderViewVerdict::Passed,
                                ScheduledPreparation::Admitted(prepared),
                            )),
                            LoaderOutput::Returned(_),
                        ) => (prepared.seal(), true),
                        (
                            Some((
                                LoaderViewVerdict::ViewRefused,
                                ScheduledPreparation::Admitted(_),
                            )),
                            LoaderOutput::Failed(_),
                        ) => (finish(), false),
                        _ => (unavailable(), false),
                    }
                }
                _ => (unavailable(), false),
            };
            RunDone::Finished {
                ticket,
                result: Box::new(result),
                shared,
                space,
                panel,
                generation,
                stream: run.stream.filter(|_| may_stream).map(Box::new),
                inputs,
            }
        }
        Err(LoaderEngineError::Busy { .. } | LoaderEngineError::LongBusy) => {
            RunDone::Busy { ticket }
        }
        Err(LoaderEngineError::Cancelled) => RunDone::Skipped { ticket },
        Err(LoaderEngineError::Unavailable(_)) => RunDone::Finished {
            ticket,
            shared,
            space,
            panel,
            generation,
            stream: None,
            inputs,
            result: Box::new(s2.validation.unavailable(wall.now_unix_ms())),
        },
    }
}

/// Makes an Events panel's lines from what the loop read of the ring, and checks them as a
/// loader's result is checked.
fn project(wall: &dyn WallClock, order: ProjectOrder, input: ProjectionInput) -> Projected {
    let projection = render(&input);
    let run = LoaderRun {
        output: LoaderOutput::Returned(projection.text),
        trace: Trace::new(),
        finished_ms: wall.now_unix_ms(),
        stream: None,
    };
    Projected {
        result: projection_result(&run, |registry| {
            finish_run(registry, &order.descriptor, &run)
        }),
        through: input.through,
        order,
    }
}

/// Checks a rendered Events projection without treating it as a loader publication.
fn projection_result(
    run: &LoaderRun,
    finish: impl FnOnce(&RecordTypeRegistry) -> RunReport,
) -> ScheduledResult {
    let failed = |code: &str, message: String| ScheduledResult {
        finished_unix_ms: run.finished_ms,
        outcome: RunOutcome::Failed,
        code: Some(code.to_owned()),
        message: Some(message),
        records: None,
        errors: None,
        as_of_unix_ms: None,
        text: None,
        retry_secs: None,
    };
    let registry = match RecordTypeRegistry::shipped() {
        Ok(registry) => registry,
        Err(_) => {
            return failed(
                "loader_unavailable",
                "the record types failed to load".to_owned(),
            )
        }
    };
    match finish(registry) {
        RunReport::Failed(failure) => failed(failure.code.as_str(), failure.summary),
        RunReport::Valid(valid) => {
            let outcome = match valid.outcome() {
                ResultOutcome::Complete => RunOutcome::Ok,
                ResultOutcome::Partial => RunOutcome::Partial,
                ResultOutcome::EmptyWithErrors => {
                    return failed(
                        "empty_with_errors",
                        empty_with_errors_summary(&valid, &run.trace),
                    )
                }
            };
            let text = match &run.output {
                LoaderOutput::Returned(text) => Arc::from(text.as_str()),
                _ => Arc::from(""),
            };
            ScheduledResult {
                finished_unix_ms: run.finished_ms,
                outcome,
                code: None,
                message: None,
                records: Some(valid.records.len()),
                errors: Some(valid.errors.len()),
                as_of_unix_ms: Some(
                    parse_rfc3339_ms(&valid.as_of)
                        .and_then(|ms| u64::try_from(ms).ok())
                        .unwrap_or(run.finished_ms),
                ),
                text: Some(text),
                retry_secs: None,
            }
        }
    }
}

fn reserved_epoch(core: &mut crate::core::Core, ids: &mut IdReservation) -> Option<u64> {
    let high_water = core.high_water();
    let next = high_water.checked_add(1)?;
    // Core's counter must also be able to advance after issuing the epoch.
    next.checked_add(1)?;
    if next > ids.reserved_through() {
        ids.keep_ahead(high_water).ok()?;
    }
    if next > ids.reserved_through() {
        return None;
    }
    Some(core.take_id())
}

fn with_scheduled_publication<T>(
    scheduler: &mut Scheduler,
    bus: &mut EventBus,
    core: &mut crate::core::Core,
    ids: &mut IdReservation,
    wall: u64,
    apply: impl FnOnce(&mut Scheduler, crate::core::PublicationContext<'_>) -> T,
) -> T {
    let mut reserve = || reserved_epoch(core, ids);
    apply(
        scheduler,
        Scheduler::publication_context(bus, wall, &mut reserve),
    )
}

async fn next_item<T>(watch: &mut Option<BoxStream<'static, T>>) -> Option<T> {
    match watch {
        Some(stream) => stream.next().await,
        None => std::future::pending().await,
    }
}

/// The record's write that is running.
async fn page_write_next(writing: &mut Option<BoxFuture<'static, PageWritten>>) -> PageWritten {
    match writing {
        Some(writing) => writing.await,
        None => std::future::pending().await,
    }
}

async fn lane_next<T>(
    running: &mut Option<BoxFuture<'static, Result<T, JoinError>>>,
) -> Result<T, JoinError> {
    match running {
        Some(running) => running.await,
        None => std::future::pending().await,
    }
}

/// What a lane's blocking thread produced: a panic is rethrown, a cancel stops the server.
fn lane_result<T>(result: Result<T, JoinError>, cancelled: &str) -> Result<T, ServeError> {
    match result {
        Ok(outcome) => Ok(outcome),
        Err(error) if error.is_panic() => std::panic::resume_unwind(error.into_panic()),
        Err(_) => Err(ServeError::State(cancelled.to_string())),
    }
}

impl Server {
    /// Opens a selection turn whose acceptance may come only after this call returns, so every
    /// pending private approval is withdrawn: nothing could recheck it before a worker claims
    /// it. A change that settles at once goes through [`Server::panel_turn`] instead.
    fn begin_selection_changes(&mut self) {
        for state in self.conns.values() {
            state.detail.revoke_approvals();
        }
        self.invalidate_selections();
    }

    fn invalidate_selections(&mut self) {
        for space in self.scheduler.selection_spaces() {
            self.scheduler.invalidate_selection(&space);
        }
    }

    /// Applies a panel store change as one selection turn, accepted before this returns. Most
    /// such changes (the panel timer's debounces, retries and sweep, a lane outcome, a check, a
    /// file event) leave every private View as it was, so a pending private approval is
    /// withdrawn only when the settled turn leaves its manifest unexposed, not for the change
    /// itself. The claim lock is held throughout, so no worker claims an approval between the
    /// turn opening and that recheck. A turn opened inside another (a lane outcome's watch
    /// applying a folder change) leaves the lock and the recheck to the outer one.
    fn panel_turn<R>(&mut self, change: impl FnOnce(&mut Self) -> R) -> R {
        if self.panel_turn_open {
            self.invalidate_selections();
            let result = change(self);
            self.accept_selection_changes();
            return result;
        }
        let claim = Arc::clone(&self.detail_approval_claim);
        let _checking = claim.lock().unwrap();
        self.panel_turn_open = true;
        self.invalidate_selections();
        let result = change(self);
        self.accept_selection_changes();
        self.panel_turn_open = false;
        self.hold_unsettled_detail_writes();
        self.recheck_detail_approvals(self.wall.now_unix_ms());
        result
    }

    /// The panel timer: debounced rereads, retries and the scratch sweep.
    fn panel_tick(&mut self) {
        self.panel_turn(|server| {
            let (now, wall) = (server.clock.now(), server.wall.now_unix_ms());
            server.panels.tick(now, wall);
        });
    }

    fn accept_selection_changes(&mut self) {
        for space in self.scheduler.selection_spaces() {
            if !self.scheduler.selection_dirty(&space) && !self.scheduler_dirty.contains(&space) {
                continue;
            }
            self.scheduler_dirty.remove(&space);
            self.scheduler.set_panels(
                &space,
                self.panels.plugin_panels(&space),
                self.clock.now(),
                self.wall.now_unix_ms(),
            );
            let Some(turn) =
                self.selections
                    .scheduling_turn(&space, &self.panels, &mut self.scheduler)
            else {
                continue;
            };
            let batch = turn.seal();
            if let Some((accepted, reports)) = self
                .scheduler
                .accept_selection_turn(batch, self.clock.now())
            {
                self.accepted_selections.insert(space.clone(), accepted);
                for report in reports {
                    self.selection_clear(report);
                }
            }
        }
    }

    fn selection_clear(&mut self, report: AutomaticClear) {
        if let Some(state) = self.conns.get_mut(&report.connection) {
            displace_held(state, |held| matches!(held, HeldGesture::Row { .. }));
        }
        self.mark_panel_watchers(&report.space);
        if let Some(selected) = report.selected_event() {
            self.publish_selected(selected, None);
        }
        self.queue_selection(
            report.connection,
            DaemonMessage::SelectionCleared(combine_protocol::SelectionCleared {
                space: report.space.0,
                key: report.key,
                reason: match report.reason {
                    ClearReason::LastSetterLost => combine_protocol::SelectionClearReason::NoSetter,
                    ClearReason::AgreementLost => {
                        combine_protocol::SelectionClearReason::SchemaDisagreement
                    }
                    ClearReason::AgreedSchemaChanged => {
                        combine_protocol::SelectionClearReason::SchemaChanged
                    }
                },
            }),
        );
    }

    fn publish_selected(&mut self, event: SelectedEvent, chosen_in: Option<&ChosenIn>) {
        let at = self.append_time();
        let title = event.payload.get("value").and_then(|value| {
            let scheduler = &self.scheduler;
            let title = chosen_in
                .and_then(|row| scheduler.row_title(&event.space, row, value))
                .or_else(|| scheduler.item_title(&event.space, value));
            Some(title?.to_owned())
        });
        self.bus
            .publish_selected(event, title, at, self.driver.core_mut());
    }

    fn queue_selection(&mut self, conn: ConnectionId, message: DaemonMessage) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.selection_out.push_back(message);
        if self.client_replies_held(conn) > self.options.watch_answer_limit {
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    fn retire_selection(&mut self, conn: ConnectionId) {
        self.end_detail_watch(conn);
        self.selections
            .disconnect_scheduling(&mut self.scheduler, conn);
        if let Some(state) = self.conns.get_mut(&conn) {
            state.selection_out.clear();
        }
    }

    fn release_selection_changes(&mut self) {
        if !self.accepted_selections.is_empty() {
            let loading: Vec<_> = self
                .accepted_selections
                .keys()
                .filter(|space| !self.scheduler.selection_loaded(space))
                .cloned()
                .collect();
            let accepted = std::mem::take(&mut self.accepted_selections).into_values();
            let now = self.clock.now();
            with_scheduled_publication(
                &mut self.scheduler,
                &mut self.bus,
                self.driver.core_mut(),
                &mut self.ids,
                self.wall.now_unix_ms(),
                |scheduler, publication| {
                    scheduler.release_selection_turns(accepted, now, publication)
                },
            );
            for space in loading {
                if self.scheduler.selection_loaded(&space) {
                    self.mark_panel_watchers(&space);
                }
            }
        }
    }

    fn complete_run(
        &mut self,
        ticket: RunTicket,
        completion: ValidatedScheduledCompletion,
        now: Millis,
    ) {
        with_scheduled_publication(
            &mut self.scheduler,
            &mut self.bus,
            self.driver.core_mut(),
            &mut self.ids,
            self.wall.now_unix_ms(),
            |scheduler, publication| {
                scheduler.apply_run_with_events(ticket, completion, now, publication)
            },
        );
    }

    fn set_selection(&mut self, conn: ConnectionId, set: SetSelection) {
        let gesture = set.reason == combine_protocol::SelectionReason::Gesture;
        if let Some(state) = self.conns.get_mut(&conn) {
            // A waiting row is selected already, so its receipt goes before any later one.
            displace_held(state, |held| {
                gesture || matches!(held, HeldGesture::Row { .. })
            });
        }
        if let Some(reply) = self.apply_selection(conn, set) {
            self.queue_selection(conn, reply);
        }
    }

    fn selection_refusal(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
    ) -> Option<(ErrorCode, &'static str)> {
        if !self.terminals.space_listed(space) {
            Some((ErrorCode::UnknownSpace, "the host lists no such space"))
        } else if self.layouts.watched(conn) != Some(space) {
            Some((
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space",
            ))
        } else if !self.scheduler.selection_ready(space) {
            Some((
                ErrorCode::InvalidRequest,
                "the space's selection bindings are still loading; try again",
            ))
        } else {
            None
        }
    }

    fn apply_selection(&mut self, conn: ConnectionId, set: SetSelection) -> Option<DaemonMessage> {
        use combine_protocol::{
            SelectionJson, SelectionReason, SelectionRefusalCode, SelectionSet, SelectionSetOutcome,
        };
        let space = SpaceId(set.space.clone());
        if let Some((code, message)) = self.selection_refusal(conn, &space) {
            return Some(detail_error(set.request, code, message));
        }
        let value = serde_json::from_str(set.value.as_str())
            .ok()
            .and_then(NonNullSelectionValue::from_json);
        let operation = match set.reason {
            SelectionReason::Gesture => SelectionOperation::Gesture(value),
            SelectionReason::Restore => SelectionOperation::Restore(value?),
            SelectionReason::Cleared => {
                let expected = set
                    .expected
                    .as_ref()
                    .and_then(|value| serde_json::from_str(value.as_str()).ok())
                    .and_then(NonNullSelectionValue::from_json);
                let expected = expected?;
                SelectionOperation::Cleared { expected }
            }
        };
        self.revoke_detail_approvals(&space);
        let mut turn =
            self.selections
                .scheduling_turn(&space, &self.panels, &mut self.scheduler)?;
        let outcome = turn.apply(conn, &set.key, operation)?;
        let held = turn
            .held_value(conn, &set.key)
            .map_or("null", NonNullSelectionValue::canonical)
            .to_owned();
        let batch = turn.seal();
        let (accepted, reports) = self
            .scheduler
            .accept_selection_turn(batch, self.clock.now())?;
        self.accepted_selections.insert(space.clone(), accepted);
        for report in reports {
            self.selection_clear(report);
        }
        let outcome = match outcome {
            SelectionOutcome::Applied { selected, .. } => {
                if let Some(selected) = selected {
                    self.publish_selected(selected, set.chosen_in.as_ref());
                }
                let value = SelectionJson::new(held).ok()?;
                SelectionSetOutcome::Applied { value }
            }
            SelectionOutcome::Refused(refusal) => SelectionSetOutcome::Refused {
                code: match refusal {
                    SelectionRefusal::NoSetter => SelectionRefusalCode::UnknownKey,
                    SelectionRefusal::Disagrees { .. } => SelectionRefusalCode::SchemaDisagreement,
                    _ => SelectionRefusalCode::SchemaMismatch,
                },
                message: match &refusal {
                    SelectionRefusal::InvalidSchema(_) => {
                        "the selection does not match the key's schema".to_owned()
                    }
                    _ => refusal.to_string(),
                },
            },
            _ => {
                let value = SelectionJson::new(held).ok()?;
                SelectionSetOutcome::Ignored { value }
            }
        };
        self.mark_panel_watchers(&space);
        self.release_selection_changes();
        Some(DaemonMessage::SelectionSet(SelectionSet {
            request: set.request,
            space: set.space,
            key: set.key,
            outcome,
        }))
    }

    fn begin_detail_selection(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: &SpaceId,
    ) -> bool {
        if self.client_replies_held(conn) >= self.options.watch_answer_limit {
            return false;
        }
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return false;
        };
        if state
            .detail
            .high_water
            .is_some_and(|high| request.0 <= high.0)
        {
            self.queue_selection(
                conn,
                detail_error(
                    request,
                    ErrorCode::InvalidRequest,
                    "detail request IDs must increase",
                ),
            );
            return false;
        }
        state.detail.high_water = Some(request);
        if let Some((code, message)) = self.selection_refusal(conn, space) {
            self.queue_selection(conn, detail_error(request, code, message));
            return false;
        }
        true
    }

    fn select_detail_row(&mut self, conn: ConnectionId, row: SelectDetailRow) {
        let space = SpaceId(row.space.clone());
        if !self.begin_detail_selection(conn, row.request, &space) {
            return;
        }
        if let Some(state) = self.conns.get_mut(&conn) {
            displace_held(state, |_| true);
            displace_detail(state);
        }
        let set = row_selection(&row);
        if !self.holds_detail(conn, &space) {
            let proof = self.detail_proposal(conn, &space, row, &set);
            let receipt = self.apply_detail_selection(conn, set, proof);
            return self.queue_selection(conn, receipt);
        }
        let deadline = self.clock.now().saturating_add(DETAIL_HOLD_MAX);
        let receipt = self.apply_detail_selection(conn, set, Err(DetailOutcome::NotReady));
        let selected = matches!(
            &receipt,
            DaemonMessage::DetailRowSelected(DetailRowSelected {
                outcome: DetailRowSelectedOutcome::Applied { value, .. }
                    | DetailRowSelectedOutcome::Ignored { value, .. },
                ..
            }) if same_selection(&row.value, value)
        );
        match self.conns.get_mut(&conn) {
            Some(state) if selected => state.detail.held.push_back(HeldDetail {
                gesture: HeldGesture::Row {
                    row,
                    receipt: Box::new(receipt),
                },
                deadline,
            }),
            _ => self.queue_selection(conn, receipt),
        }
    }

    /// Whether a detail gesture made now waits. The daemon's own layout write comes back as a
    /// change to read again, so a good row or link chosen just after any layout change would
    /// fail its proof.
    fn holds_detail(&self, conn: ConnectionId, space: &SpaceId) -> bool {
        self.conns.get(&conn).is_some_and(|state| {
            state.watch_unanswered.is_none()
                && state.mcp.is_none()
                && (self.layouts.rereading(space) || !state.detail.held.is_empty())
        })
    }

    fn select_related_detail(&mut self, conn: ConnectionId, request: SelectRelatedDetail) {
        let space = SpaceId(request.space.clone());
        if !self.begin_detail_selection(conn, request.request, &space) {
            return;
        }
        if self.holds_detail(conn, &space) {
            let deadline = self.clock.now().saturating_add(DETAIL_HOLD_MAX);
            let state = self.conns.get_mut(&conn).expect("holding connection");
            return state.detail.held.push_back(HeldDetail {
                gesture: HeldGesture::Related(request),
                deadline,
            });
        }
        self.apply_related_detail(conn, request);
    }

    /// Settles, in order, the gestures whose layout has been read again, each against the
    /// watch, draw and row or link of now, and refuses those that waited too long. Whether it
    /// answered any.
    fn settle_held_details(&mut self, now: Millis) -> bool {
        let mut answered = false;
        let waiting: Vec<ConnectionId> = self
            .conns
            .iter()
            .filter(|(_, state)| !state.detail.held.is_empty())
            .map(|(conn, _)| *conn)
            .collect();
        for conn in waiting {
            while let Some(held) = self
                .conns
                .get_mut(&conn)
                .and_then(|state| state.detail.held.pop_front())
            {
                let (request, space) = held.gesture.activation();
                let space = SpaceId(space.to_owned());
                if now >= held.deadline {
                    self.queue_selection(conn, held.gesture.refusal(DetailOutcome::NotReady));
                } else if self.layouts.rereading(&space) {
                    let state = self.conns.get_mut(&conn).expect("holding connection");
                    state.detail.held.push_front(held);
                    break;
                } else {
                    match held.gesture {
                        HeldGesture::Row { row, receipt } => {
                            self.open_held_row(conn, &space, row, *receipt)
                        }
                        HeldGesture::Related(related) => {
                            match self.selection_refusal(conn, &space) {
                                Some((code, message)) => {
                                    self.queue_selection(conn, detail_error(request, code, message))
                                }
                                None => self.apply_related_detail(conn, related),
                            }
                        }
                    }
                }
                answered = true;
            }
        }
        answered
    }

    /// Proves a selected row's detail once its wait is over, and answers the gesture.
    fn open_held_row(
        &mut self,
        conn: ConnectionId,
        space: &SpaceId,
        row: SelectDetailRow,
        mut receipt: DaemonMessage,
    ) {
        let request = row.request;
        let set = row_selection(&row);
        let outcome = match self.detail_proposal(conn, space, row, &set) {
            Ok(proposal) => {
                let state = self.conns.get_mut(&conn).expect("checked connection");
                state.detail.proposal = Some(proposal);
                DetailOutcome::Opened
            }
            Err(outcome) => outcome,
        };
        set_detail_outcome(&mut receipt, request, outcome);
        self.queue_selection(conn, receipt);
    }

    fn apply_related_detail(&mut self, conn: ConnectionId, request: SelectRelatedDetail) {
        let space = SpaceId(request.space.clone());
        let Some(destination) = self.prove_related_detail(conn, &space, &request) else {
            return self.queue_selection(conn, related_refusal(request.request));
        };
        // A refused source must not displace even an opening still waiting for the writer.
        displace_detail(self.conns.get_mut(&conn).expect("checked connection"));
        let set = SetSelection {
            request: request.request,
            space: request.space,
            key: destination.key().to_owned(),
            value: destination.value.clone(),
            reason: combine_protocol::SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        };
        let proof = (|| {
            let window = WindowShows::new(request.layout_tab, request.shown_panels);
            self.detail_world()
                .no_pin(&space, &set.key, Some(&destination), &window)?;
            let route = self
                .scheduler
                .related_detail_route(&space, destination)
                .ok_or(DetailOutcome::Unavailable)?;
            let slots = route.slots();
            self.detail_capacity(conn, &set, DetailAnchor::Related(route), window, slots)
        })();
        let receipt = self.apply_detail_selection(conn, set, proof);
        self.queue_selection(conn, receipt);
    }

    fn prove_related_detail(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
        request: &SelectRelatedDetail,
    ) -> Option<RelatedDetailRef> {
        let state = self.conns.get(&conn)?;
        if state.watch_unanswered.is_some()
            || state.mcp.is_some()
            || self.scheduler_dirty.contains(space)
            || self.scheduler.selection_dirty(space)
        {
            return None;
        }
        self.layouts.authoritative(space)?;
        let panel = &request.source_panel;
        let offer = if let Some(activation) = request.related.source_activation {
            let active = detail_scope(
                &self.terminals,
                &self.layouts,
                conn,
                space,
                panel,
                state.detail.active.as_ref(),
                Some(activation),
            )
            .ok()?;
            if active.epoch != state.detail.epoch {
                return None;
            }
            active.offers.get(panel)?
        } else {
            if !self
                .layouts
                .is_placed(space, &PanelId::new(panel.as_str()).ok()?)
            {
                return None;
            }
            let (_, revision) = self.panels.placed_detail_member(space, panel)?;
            state
                .result_offers
                .get(panel)
                .filter(|offer| offer.revision == revision)?
        };
        self.scheduler.prove_related_detail(
            space,
            conn,
            request,
            offer.first_page(),
            &self.selections,
        )
    }

    /// Applies the Gesture and proposes the detail it proved. Returns the gesture's answer.
    fn apply_detail_selection(
        &mut self,
        conn: ConnectionId,
        set: SetSelection,
        proof: Result<DetailProposal, DetailOutcome>,
    ) -> DaemonMessage {
        use combine_protocol::SelectionSetOutcome;
        let request = set.request;
        let requested_value = set.value.clone();
        let reply = match self.apply_selection(conn, set) {
            Some(DaemonMessage::SelectionSet(reply)) => reply,
            Some(other) => return other,
            None => {
                return detail_error(
                    request,
                    ErrorCode::InvalidRequest,
                    "selection is not available",
                )
            }
        };
        let applied = matches!(reply.outcome, SelectionSetOutcome::Applied { .. });
        let outcome = match reply.outcome {
            SelectionSetOutcome::Refused { code, message } => {
                DetailRowSelectedOutcome::Refused { code, message }
            }
            SelectionSetOutcome::Applied { value } | SelectionSetOutcome::Ignored { value } => {
                let detail_outcome = match proof {
                    Ok(mut proposal) if same_selection(&requested_value, &value) => {
                        if let DetailAnchor::Related(related) = &mut proposal.anchor {
                            related.accept_selection(
                                &SpaceId(reply.space.clone()),
                                conn,
                                &self.selections,
                            );
                        }
                        if let Some(state) = self.conns.get_mut(&conn) {
                            state.detail.proposal = Some(proposal);
                        }
                        DetailOutcome::Opened
                    }
                    Ok(_) => DetailOutcome::Superseded,
                    Err(outcome) => outcome,
                };
                if applied {
                    DetailRowSelectedOutcome::Applied {
                        value,
                        detail_outcome,
                    }
                } else {
                    DetailRowSelectedOutcome::Ignored {
                        value,
                        detail_outcome,
                    }
                }
            }
        };
        DaemonMessage::DetailRowSelected(DetailRowSelected {
            request: reply.request,
            space: reply.space,
            key: reply.key,
            outcome,
        })
    }

    fn detail_proposal(
        &self,
        conn: ConnectionId,
        space: &SpaceId,
        row: SelectDetailRow,
        selection: &SetSelection,
    ) -> Result<DetailProposal, DetailOutcome> {
        let state = self.conns.get(&conn).ok_or(DetailOutcome::NotReady)?;
        if state.watch_unanswered.is_some() || state.mcp.is_some() {
            return Err(DetailOutcome::NotReady);
        }
        let world = self.detail_world();
        if self.layouts.authoritative(space).is_none() || !self.scheduler.selection_ready(space) {
            return Err(DetailOutcome::NotReady);
        }
        let source = world
            .source(space, &row)
            .ok_or(DetailOutcome::StaleSource)?;
        if !world.proves(conn, space, &row, state) {
            return Err(DetailOutcome::StaleSource);
        }
        let window = WindowShows::new(row.layout_tab.clone(), row.shown_panels.clone());
        world.no_pin(space, &row.key, None, &window)?;
        let slots = self
            .scheduler
            .detail_slots(space, conn, &row, &self.selections)
            .ok_or(DetailOutcome::Unavailable)?;
        let anchor = DetailAnchor::Row { row, source };
        self.detail_capacity(conn, selection, anchor, window, slots)
    }

    fn detail_world(&self) -> DetailWorld<'_> {
        DetailWorld {
            layouts: &self.layouts,
            panels: &self.panels,
            scheduler: &self.scheduler,
            selections: &self.selections,
        }
    }

    fn detail_capacity(
        &self,
        conn: ConnectionId,
        selection: &SetSelection,
        anchor: DetailAnchor,
        window: WindowShows,
        slots: usize,
    ) -> Result<DetailProposal, DetailOutcome> {
        let state = &self.conns[&conn];
        let other: usize = self
            .conns
            .iter()
            .filter(|(id, _)| **id != conn)
            .map(|(_, state)| state.detail.charged())
            .sum();
        if other + slots.max(state.detail.charged()) > DETAIL_HANDLES_MAX {
            return Err(DetailOutcome::Busy);
        }
        Ok(DetailProposal {
            epoch: state.detail.epoch,
            selection: selection.clone(),
            anchor,
            slots,
            window,
        })
    }

    fn retire_detail_modal(&mut self, conn: ConnectionId, retire: RetireDetailModal) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        displace_held(state, |held| {
            held.activation() == (retire.activation, retire.space.as_str())
        });
        if state.detail.proposal.as_ref().is_some_and(|proposal| {
            proposal.selection.request == retire.activation
                && proposal.selection.space == retire.space
        }) {
            displace_detail(state);
        }
        if state.detail.active.as_ref().is_some_and(|active| {
            active.selection.request == retire.activation && active.selection.space == retire.space
        }) {
            self.withdraw_detail(conn, true);
        }
    }

    fn withdraw_detail(&mut self, conn: ConnectionId, notify: bool) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        state.detail.revoke_approvals();
        if let Some(active) = state.detail.active.take() {
            let space = SpaceId(active.selection.space);
            for ticket in self.scheduler.pause_detail(&space, conn, &active.handles) {
                cancel_fence(&self.run_fences, ticket);
            }
            self.scheduler.retire_detail(&space, conn, &active.handles);
            if notify {
                state.detail.retired = Some(DetailModalState {
                    space: space.0,
                    activation: active.selection.request,
                    views: Vec::new(),
                });
            }
        }
    }

    fn end_detail_watch(&mut self, conn: ConnectionId) {
        self.withdraw_detail(conn, false);
        if let Some(state) = self.conns.get_mut(&conn) {
            displace_held(state, |_| true);
            displace_detail(state);
            state.detail.retired = None;
            if let Some(next) = state.detail.epoch.checked_add(1) {
                state.detail.epoch = next;
            } else {
                state.closing = true;
                let _ = state.socket.shutdown(Shutdown::Both);
            }
        }
    }

    fn revoke_detail_approvals(&self, space: &SpaceId) {
        for state in self.conns.values().filter(|state| {
            state
                .detail
                .active
                .as_ref()
                .is_some_and(|active| active.selection.space == space.0)
        }) {
            state.detail.revoke_approvals();
        }
    }

    fn pause_detail_workers(&mut self, owner: ConnectionId, space: &SpaceId) {
        let state = &self.conns[&owner];
        let Some(active) = &state.detail.active else {
            return;
        };
        state.detail.revoke_approvals();
        for ticket in self.scheduler.pause_detail(space, owner, &active.handles) {
            cancel_fence(&self.run_fences, ticket);
        }
    }

    fn pause_detail_owner(&mut self, owner: ConnectionId, space: &SpaceId) {
        self.pause_detail_workers(owner, space);
        // Without an input fence, a pause still refuses queued private manifests, even
        // behind a busy writer.
        if self.scheduler.manifest_inputs_reading(space) {
            return;
        }
        let state = self.conns.get_mut(&owner).expect("detail owner");
        let Some(active) = &state.detail.active else {
            return;
        };
        for item in &mut state.panel_out {
            if let PanelOut::BoundManifest(ask) = item {
                if ask.read.space == *space
                    && matches!(ask.target,
                    ManifestTarget::Detail { activation, epoch }
                        if activation == active.selection.request && epoch == active.epoch)
                {
                    *item = PanelOut::Answer(ask.read.reread_refusal());
                }
            }
        }
    }

    fn reread_host_trust(&mut self) {
        let claim = Arc::clone(&self.detail_approval_claim);
        let _checking = claim.lock().unwrap();
        let snapshot = self.host_trust.current();
        // A write completion can install the snapshot before its notification is consumed.
        if self
            .applied_host_trust
            .as_ref()
            .is_some_and(|current| current.generation == snapshot.generation)
        {
            return;
        }
        let approvals_only = self.applied_host_trust.as_ref().is_some_and(|current| {
            snapshot.state == TrustState::Loaded
                && current.state == snapshot.state
                && current.plugins == snapshot.plugins
        });
        if !approvals_only {
            for state in self.conns.values() {
                state.detail.revoke_approvals();
            }
        }
        let wall = self.wall.now_unix_ms();
        self.scheduler
            .trust_changed(snapshot.clone(), self.clock.now(), wall);
        self.applied_host_trust = Some(snapshot);
        self.page_trust_changed();

        if approvals_only {
            // Even unrelated-looking records can displace the source's value-derived approval.
            self.recheck_detail_approvals(wall);
        }
    }

    /// Settles the open selection turn and withdraws each pending private approval whose
    /// manifest is no longer exposed. The caller holds the claim lock, so no worker can claim
    /// one before this recheck.
    fn recheck_detail_approvals(&mut self, wall: u64) {
        if self
            .conns
            .values()
            .all(|state| state.detail.approvals.is_empty())
        {
            return;
        }
        self.accept_selection_changes();
        self.release_selection_changes();
        self.reconcile_detail_modals();
        for (owner, state) in &self.conns {
            for approval in state.detail.approvals.values() {
                let still_exposed = state.detail.active.as_ref().is_some_and(|active| {
                    self.scheduler
                        .approve_detail(
                            &SpaceId(active.selection.space.clone()),
                            *owner,
                            &approval.panel,
                            &approval.hash,
                            wall,
                        )
                        .is_ok()
                });
                if !still_exposed {
                    approval.fence.revoke();
                }
            }
        }
    }

    fn reconcile_detail_modals(&mut self) {
        for state in self.conns.values_mut() {
            if state.detail.proposal.as_ref().is_some_and(|proposal| {
                !self
                    .terminals
                    .space_listed(&SpaceId(proposal.selection.space.clone()))
            }) {
                displace_detail(state);
            }
        }
        let owners: Vec<_> = self
            .conns
            .iter()
            .filter(|(_, state)| state.detail.active.is_some())
            .map(|(conn, _)| *conn)
            .collect();
        for owner in owners {
            let state = &self.conns[&owner];
            let active = state.detail.active.as_ref().expect("active owner");
            let space = SpaceId(active.selection.space.clone());
            let same_watch = self.terminals.space_listed(&space)
                && self.layouts.watched(owner) == Some(&space)
                && state.watch_unanswered.is_none();
            if !same_watch || state.mcp.is_some() || state.detail.epoch != active.epoch {
                self.withdraw_detail(owner, same_watch);
                continue;
            }
            let world = DetailWorld {
                layouts: &self.layouts,
                panels: &self.panels,
                scheduler: &self.scheduler,
                selections: &self.selections,
            };
            match world.no_pin(
                &space,
                &active.selection.key,
                active.anchor.destination(),
                &active.window,
            ) {
                Err(DetailOutcome::NotReady) => {
                    self.pause_detail_owner(owner, &space);
                }
                Err(_) => self.withdraw_detail(owner, true),
                Ok(()) => {
                    if !world.source_current(&space, &active.anchor)
                        || !self.scheduler.reconcile_detail(
                            &space,
                            owner,
                            active.anchor.route(),
                            &self.selections,
                            &active.handles,
                        )
                    {
                        self.withdraw_detail(owner, true);
                    }
                }
            }
        }
    }

    async fn run(&mut self, shutdown: impl Future<Output = ()>) -> Result<(), ServeError> {
        tokio::pin!(shutdown);
        let clock = self.clock;
        loop {
            let loader_mailbox_ready = self.loader_mailbox_ready();
            let wake = tokio::select! {
                () = &mut shutdown => Wake::Shutdown,
                accepted = self.listener.accept() => Wake::Accept(accepted.map(|(stream, _)| stream)),
                Some(event) = self.inbox.recv() => Wake::Inbox(event),
                Some(done) = self.management.running.next(), if !self.management.running.is_empty() => Wake::Management(done),
                Some(done) = self.plugins.running.next(), if !self.plugins.running.is_empty() => Wake::Plugins(done),
                () = std::future::poll_fn(|cx| self.driver.poll_event(cx, clock.now())) => Wake::Driver,
                item = next_item(&mut self.watch), if self.watch.is_some() => Wake::Watch(item),
                item = next_item(&mut self.changes), if self.changes.is_some() => Wake::File(item),
                item = next_item(&mut self.followed), if self.followed.is_some() => Wake::Followed(item),
                () = &mut self.flush_timer, if self.flush_armed => Wake::Flush,
                () = &mut self.layout_timer, if self.layout_armed => Wake::Layout,
                () = &mut self.status_timer, if self.status_armed => Wake::StatusPush,
                () = &mut self.event_timer, if self.event_armed => Wake::EventFlush,
                Some((ticket, result)) = self.spawning.next(), if !self.spawning.is_empty() => Wake::Spawned(ticket, result),
                Some((ticket, result)) = self.terminal_calls.next(), if !self.terminal_calls.is_empty() => Wake::TerminalAction(ticket, result),
                Some((ticket, result)) = self.delivering.next(), if !self.delivering.is_empty() => Wake::Delivered(ticket, result),
                Some(key) = self.threads.recoveries.next(), if !self.threads.recoveries.is_empty() => Wake::ThreadStored(key),
                Some(answer) = self.threads.answers.next(), if !self.threads.answers.is_empty() => Wake::AnswerStored(answer),
                Some((terminal, look)) = self.threads.looks.next(), if !self.threads.looks.is_empty() => Wake::Looked(terminal, look),
                Some(done) = self.subscribing.next(), if !self.subscribing.is_empty() => Wake::SubscribeChecked(done),
                Some(done) = self.image_puts.next(), if !self.image_puts.is_empty() => Wake::ImagePut(done),
                Some(done) = self.listings.next(), if !self.listings.is_empty() => Wake::FilesListed(done),
                Some(done) = self.file_lookups.next(), if !self.file_lookups.is_empty() => Wake::FileLookedUp(done),
                Some(done) = self.runs.recv() => Wake::RunDone(done),
                Some(intent) = async { self.loader_emits.as_mut()?.recv().await }, if loader_mailbox_ready => Wake::LoaderEmit(intent),
                Some(wake) = self.stream_rx.recv() => Wake::Stream(wake),
                () = &mut self.stream_timer, if self.stream_armed => Wake::StreamTimer,
                Some(done) = self.projections.recv() => Wake::Projected(done),
                Some(done) = self.local_reads.recv() => Wake::Local(done),
                () = &mut self.local_timer, if self.local_armed => Wake::LocalCheck,
                Some(()) = self.trust_wake.recv() => Wake::TrustChanged,
                Some(done) = self.approvals.recv() => Wake::Approved(done),
                () = &mut self.scheduler_timer, if self.scheduler_armed => Wake::SchedulerTick,
                Some(done) = self.checking.next(), if !self.checking.is_empty() => Wake::Checked(done),
                () = &mut self.panel_timer, if self.panel_armed && self.panel_lane_idle() => Wake::Panel,
                Some(note) = self.app_url_lane.notes.recv() => Wake::AppStream(note),
                Some(done) = self.page_lane.running.next(), if !self.page_lane.running.is_empty() => Wake::Page(done),
                Some(done) = self.page_data.running.next(), if !self.page_data.running.is_empty() => Wake::PageData(done),
                done = page_write_next(&mut self.page_lane.writing), if self.page_lane.writing.is_some() => Wake::PageWritten(done),
                () = &mut self.page_lane.timer, if self.page_lane.armed => Wake::PageDue,
                item = next_item(&mut self.panel_calls), if self.panel_calls.is_some() && self.panel_lane_idle() && self.parked_create.is_none() => Wake::PanelCall(item),
                result = lane_next(&mut self.panel_running), if self.panel_running.is_some() => Wake::PanelIo(result),
                result = lane_next(&mut self.layout_running), if self.layout_running.is_some() => Wake::LayoutIo(result),
                result = lane_next(&mut self.setup_running), if self.setup_running.is_some() => Wake::SetupDone(result),
                _ = self.housekeeping.tick() => Wake::Housekeeping,
                _ = self.watch_retry.tick() => Wake::WatchRetry,
            };
            match wake {
                Wake::Shutdown => return Ok(()),
                Wake::Accept(Ok(stream)) => self.admit(stream),
                Wake::Accept(Err(error)) => {
                    eprintln!("combined: accept failed: {error}");
                    tokio::time::sleep(ACCEPT_BACKOFF).await;
                }
                Wake::Inbox(event) => self.handle_event(event),
                Wake::Management(done) => self.finish_management(done),
                Wake::Plugins(done) => self.finish_plugins(done),
                Wake::Driver => {}
                Wake::Watch(Some(event)) => {
                    self.terminals.apply_event(&event);
                    // After `OtherRelease` it is another one.
                    self.terminals
                        .set_backend_version(self.driver.backend().core_version());
                    let departures = self.terminals.take_departures();
                    let notes = self.terminals.take_notes();
                    let change = self.terminals.take_change();
                    if change == ListChange::Terminals {
                        self.bus.name_terminals(self.terminals.event_names());
                    }
                    self.publish_departures(departures);
                    self.publish(notes);
                    match change {
                        ListChange::Terminals => {
                            self.follow_mcp_terminals();
                            for state in self.conns.values_mut().filter(|state| state.watching) {
                                state.stale = true;
                            }
                            if self.panel_lane_idle() {
                                self.add_terminal_spaces(self.clock.now());
                            } else if !self
                                .panel_deferred
                                .iter()
                                .any(|item| matches!(item, Deferred::AddSpaces))
                            {
                                self.panel_deferred.push_back(Deferred::AddSpaces);
                            }
                        }
                        ListChange::StatusOnly => {
                            for state in self.conns.values_mut().filter(|state| state.watching) {
                                state.status_stale = true;
                            }
                        }
                        ListChange::None => {}
                    }
                }
                Wake::Watch(None) => {
                    return Err(ServeError::Backend("terminal watch ended".to_string()))
                }
                Wake::File(Some(change)) => self.file_changed(change),
                Wake::File(None) => self.changes = None,
                Wake::Page(done) => self.page_done(done),
                Wake::PageData(done) => self.page_data_done(done),
                Wake::PageWritten(done) => self.page_written(done),
                Wake::AppStream(note) => self.stream_notes(note),
                // The settle that follows starts the reads.
                Wake::PageDue => self.page_lane.armed = false,
                Wake::Followed(Some(change)) => self.followed_changed(change),
                Wake::Followed(None) => self.followed = None,
                Wake::Layout => {
                    self.layout_armed = false;
                    self.layouts.tick(self.clock.now());
                }
                Wake::StatusPush => self.status_armed = false,
                Wake::EventFlush => {
                    self.event_armed = false;
                    self.bus.flush(self.append_time());
                }
                Wake::Flush => {
                    self.flush_armed = false;
                    let now = self.clock.now();
                    match self.schedule.request(now) {
                        FlushAt::Now => self.flush(now),
                        FlushAt::At(at) => self.arm(at),
                    }
                }
                Wake::Spawned(ticket, result) => {
                    let instance = self.driver.backend().instance();
                    self.spawns.apply_spawned(ticket, result, instance)
                }
                Wake::TerminalAction(ticket, result) => {
                    self.terminal_actions.apply_result(ticket, result)
                }
                Wake::Delivered(ticket, result) => self.delivered(ticket, result),
                Wake::ThreadStored(key) => self.thread_recovered(&key),
                Wake::AnswerStored(Some((key, request))) => self.answer_stored(&key, request),
                Wake::AnswerStored(None) => {}
                Wake::Looked(terminal, look) => self.looked(terminal, look),
                Wake::SubscribeChecked(done) => self.subscribe_checked(done),
                Wake::ImagePut(done) => self.image_put_done(done),
                Wake::LoaderEmit(intent) => self.loader_emit(intent),
                Wake::RunDone(done) => {
                    let now = self.clock.now();
                    match done {
                        RunDone::Finished {
                            ticket,
                            result,
                            space,
                            panel,
                            generation,
                            stream,
                            inputs,
                            shared,
                        } => {
                            self.run_fences.remove(&ticket);
                            let before = self.scheduler.last_good_id(&space, &panel);
                            self.complete_run(ticket, *result, now);
                            let after = self.scheduler.last_good_id(&space, &panel);
                            // A run a newer request overtook answers nothing: the newer run will.
                            let newest =
                                self.scheduler.panel_generation(&space, &panel) == Some(generation);
                            if let (true, Ok(panel)) = (shared, PanelId::new(panel)) {
                                let key = StreamKey { space, panel };
                                match (before != after, after) {
                                    (true, Some(id)) => {
                                        if let Some(inputs) = inputs {
                                            self.stream_result_landed(
                                                key,
                                                id,
                                                stream.map(|stream| *stream),
                                                *inputs,
                                            );
                                        }
                                    }
                                    // The panel's newest run brought no new result: a reload
                                    // of this generation or older that its stream waits on
                                    // failed, and is asked for again later.
                                    (false, _) if newest => {
                                        self.stream_reload_failed(&key, generation)
                                    }
                                    _ => {}
                                }
                            }
                        }
                        RunDone::Busy { ticket } => {
                            self.run_fences.remove(&ticket);
                            self.scheduler.apply_engine_busy(ticket, now);
                        }
                        RunDone::Skipped { ticket } => {
                            self.run_fences.remove(&ticket);
                            self.scheduler.apply_skipped(ticket, now);
                        }
                    }
                }
                Wake::Stream(wake) => self.stream_woke(wake),
                Wake::StreamTimer => self.stream_tick(),
                Wake::Projected(Projected {
                    order,
                    result,
                    through,
                }) => {
                    self.scheduler
                        .apply_projection(&order, result, through, self.clock.now());
                }
                Wake::Local(done) => self.local_done(done),
                Wake::LocalCheck => self.local_armed = false,
                Wake::TrustChanged => self.reread_host_trust(),
                Wake::Approved(done) => self.approval_done(done),
                Wake::FilesListed(done) => self.files_listed(done),
                Wake::FileLookedUp(done) => self.file_looked_up(done),
                Wake::SchedulerTick => {
                    self.scheduler_armed = false;
                    self.scheduler.tick(self.clock.now());
                }
                Wake::Checked(done) => {
                    if self.panel_lane_idle() {
                        self.apply_check(done);
                    } else {
                        self.panel_deferred.push_back(Deferred::Check(done));
                    }
                }
                Wake::Panel => {
                    self.panel_armed = false;
                    self.panel_tick();
                }
                Wake::PanelCall(Some(call)) => self.panel_call(call),
                Wake::PanelCall(None) => self.panel_calls = None,
                Wake::PanelIo(result) => {
                    self.panel_running = None;
                    let outcome = lane_result(result, "the panel file work was cancelled")?;
                    self.apply_lane_outcome(outcome);
                }
                Wake::LayoutIo(result) => {
                    self.layout_running = None;
                    let outcome = lane_result(result, "the layout file work was cancelled")?;
                    self.apply_layout_outcome(outcome);
                }
                Wake::SetupDone(result) => {
                    self.setup_running = None;
                    self.setup_work = None;
                    if let Some(setup) = lane_result(result, "the watch setup was cancelled")? {
                        self.apply_watch_setup(setup);
                    }
                }
                Wake::Housekeeping => {
                    self.close_idle_streams();
                    self.driver.core_mut().tick(self.clock.now());
                    let now = Instant::now();
                    for state in self.conns.values_mut() {
                        if state
                            .management
                            .offer
                            .as_ref()
                            .is_some_and(|offer| offer.expires <= now)
                        {
                            state.management.offer = None;
                        }
                        state.plugins.expire(now.into_std());
                    }
                }
                Wake::WatchRetry => self.retry_watches(),
            }
            self.accept_selection_changes();
            self.settle().await?;
        }
    }

    fn file_changed(&mut self, change: FileChange) {
        if change.path == SpaceFile::Settings.path() {
            self.reread_manifest_inputs(&change.space, &[SpaceFile::Settings]);
        } else if change.path == SpaceFile::Lock.path() {
            self.reread_manifest_inputs(&change.space, &[SpaceFile::Lock]);
        } else if change.path == LAYOUT_FILE {
            for owner in self.detail_owners(&change.space) {
                self.pause_detail_owner(owner, &change.space);
            }
            self.layouts.apply_change(&change.space);
        } else if change.path == PANELS_DIR || change.path.starts_with(&format!("{PANELS_DIR}/")) {
            let now = self.clock.now();
            self.page_lane.changed(&change.space, &change.path, now);
            self.panel_change(change.space, change.path);
        }
    }

    fn detail_owners(&self, space: &SpaceId) -> Vec<ConnectionId> {
        self.conns
            .iter()
            .filter_map(|(owner, state)| {
                state
                    .detail
                    .active
                    .as_ref()
                    .filter(|active| active.selection.space == space.0)
                    .map(|_| *owner)
            })
            .collect()
    }

    fn reread_manifest_inputs(&mut self, space: &SpaceId, files: &[SpaceFile]) {
        // Close private worker fences before the scheduler marks the orders withdrawn;
        // after withdrawal pause_detail will no longer return those tickets.
        for owner in self.detail_owners(space) {
            self.pause_detail_workers(owner, space);
        }
        for &file in files {
            self.scheduler.space_file_changed(space, file);
        }
        if self.scheduler.manifest_inputs_reading(space) {
            self.park_manifest_reads(space);
        }
    }

    /// Takes a new connection, or closes it unanswered when the server is full.
    fn admit(&mut self, stream: UnixStream) {
        let admitted = std::time::Instant::now();
        // MCP connections have their own cap, so they never take a client's slot.
        let clients = self
            .conns
            .values()
            .filter(|state| state.mcp.is_none())
            .count();
        if clients >= self.options.max_connections {
            return;
        }
        let Ok(stream) = stream.into_std() else {
            return;
        };
        let socket = match self.configure(&stream) {
            Ok(socket) => socket,
            Err(error) => {
                eprintln!("combined: cannot set up a connection: {error}");
                return;
            }
        };
        let conn = self.driver.core_mut().connect();
        let (writer, commands) = mpsc::channel(WRITER_QUEUE);
        let results_unwritten = Arc::new(AtomicUsize::new(0));
        let batches_unwritten = Arc::new(AtomicUsize::new(0));
        let management = ManagementConnection::default();
        let started = connection::spawn(connection::Spawn {
            conn,
            stream,
            commands,
            inbox: self.inbox_tx.clone(),
            host_id: self.host_id.clone(),
            handshake_timeout: self.options.handshake_timeout,
            admitted,
            results_unwritten: Arc::clone(&results_unwritten),
            batches_unwritten: Arc::clone(&batches_unwritten),
            management: Arc::clone(&management.wire),
        });
        if let Err(error) = started {
            eprintln!("combined: cannot start a connection thread: {error}");
            self.driver.core_mut().disconnect(conn, self.clock.now());
            return;
        }
        self.conns.insert(
            conn,
            ConnState {
                writer,
                batches_unwritten,
                socket,
                watching: false,
                answers: VecDeque::new(),
                stale: false,
                status_stale: false,
                terminals_sent: None,
                layout_out: VecDeque::new(),
                layout_stale: false,
                spawn_out: VecDeque::new(),
                terminal_out: VecDeque::new(),
                management,
                plugins: PluginConnection::default(),
                panel_out: VecDeque::new(),
                threads_out: BTreeSet::new(),
                tracker_sent: 0,
                questions_sent: 0,
                held_manifests: VecDeque::new(),
                selection_out: VecDeque::new(),
                reviews_sent: None,
                detail: DetailConnection::default(),
                page_asks: Vec::new(),
                page_asks_due: false,
                result_out: VecDeque::new(),
                page_reads: VecDeque::new(),
                page_data: PageDataConn::default(),
                pages_changed: BTreeSet::new(),
                app_urls: AppUrlConn::default(),
                results_unwritten,
                stream_appends: BTreeMap::new(),
                data_queue: DataQueue::default(),
                slot_turn: SlotTurn::default(),
                slot_has_result: false,
                approvals: 0,
                prompts: 0,
                image_paste: None,
                saves: 0,
                listing: false,
                file_lookups: 0,
                plugins_stale: false,
                plugins_sent: None,
                panels_stale: false,
                panels_view_only: false,
                panels_sent: None,
                panels_loading_sent: false,
                result_offers: BTreeMap::new(),
                view_emits: BTreeMap::new(),
                watch_unanswered: None,
                watch_generation: 0,
                selected_watch_generation: 0,
                mcp: None,
                mcp_out: VecDeque::new(),
                mcp_ended: false,
                closing: false,
            },
        );
        self.scheduler.observe_selection_transport(conn);
        self.stats.admitted();
    }

    /// Puts the socket in blocking mode with the write timeout and returns a handle for shutdowns.
    fn configure(&self, stream: &StdUnixStream) -> io::Result<StdUnixStream> {
        stream.set_nonblocking(false)?;
        stream.set_write_timeout(Some(self.options.write_timeout))?;
        stream.try_clone()
    }

    fn handle_event(&mut self, event: ConnEvent) {
        let now = self.clock.now();
        match event {
            ConnEvent::Message(conn, message) => {
                if !self.conns.get(&conn).is_some_and(|state| !state.closing) {
                    return;
                }
                match message {
                    ClientMessage::WatchTerminals(watch) => {
                        self.watch_terminals(conn, watch.request)
                    }
                    ClientMessage::WatchLayout(watch) => {
                        self.watch_layout(conn, watch.request, watch.space, now)
                    }
                    ClientMessage::UnwatchLayout(_) => {
                        let was_watching = self.layouts.watched(conn).is_some();
                        if was_watching {
                            self.end_detail_watch(conn);
                        }
                        self.layouts.unwatch(conn, now);
                        self.scheduler.forget_offered(conn);
                        if let Some(state) = self.conns.get_mut(&conn) {
                            if was_watching {
                                state.watch_generation = state.watch_generation.wrapping_add(1);
                                state.selected_watch_generation =
                                    state.selected_watch_generation.wrapping_add(1);
                            }
                            state.watch_unanswered = None;
                            state.stream_appends.clear();
                            state.data_queue.clear();
                            state.result_offers.clear();
                            state.panels_sent = None;
                            state.view_emits.clear();
                        }
                    }
                    ClientMessage::MutateLayout(mutate) => self.mutate_layout(conn, mutate, now),
                    ClientMessage::ListTemplates(list) => {
                        let space = SpaceId(list.space);
                        let listed = self.terminals.space_listed(&space);
                        self.spawns
                            .list_templates(conn, list.request, space, listed);
                    }
                    ClientMessage::SpawnTerminal(spawn) => {
                        let space = SpaceId(spawn.space);
                        let listed = self.terminals.space_listed(&space);
                        let group = self.terminals.space_group(&space);
                        self.spawns.spawn_terminal(
                            conn,
                            spawn.request,
                            space,
                            spawn.source,
                            listed,
                            group,
                        );
                    }
                    ClientMessage::SpaceManagement(manage) => self.manage_spaces(conn, manage),
                    ClientMessage::PluginManagement(manage) => self.manage_plugins(conn, manage),
                    ClientMessage::GetPanel(get) => self.get_panel(conn, get),
                    ClientMessage::GetPanelResult(get) => self.get_panel_result(conn, get),
                    ClientMessage::GetKind(get) => self.get_kind(conn, get),
                    ClientMessage::SetSelection(set) => self.set_selection(conn, set),
                    ClientMessage::SelectDetailRow(row) => self.select_detail_row(conn, row),
                    ClientMessage::SelectRelatedDetail(related) => {
                        self.select_related_detail(conn, related)
                    }
                    ClientMessage::RetireDetailModal(retire) => {
                        self.retire_detail_modal(conn, retire)
                    }
                    ClientMessage::RequestPage(page) => self.request_page(conn, page),
                    ClientMessage::RequestPanelRefresh(refresh) => {
                        self.request_panel_refresh(conn, refresh, now)
                    }
                    ClientMessage::EmitEvent(emit) => self.emit_from_view(conn, emit, now),
                    ClientMessage::GetExecutionManifest(get) => {
                        self.get_execution_manifest(conn, get, now)
                    }
                    ClientMessage::ApprovePanel(approve) => self.approve_panel(conn, approve),
                    ClientMessage::CreateAndPlace(create) => self.create_and_place(conn, create),
                    ClientMessage::OpenFile(open) => self.open_file(conn, open),
                    ClientMessage::ListFiles(list) => self.list_files(conn, list),
                    ClientMessage::GetFileBase(get) => self.get_file_base(conn, get),
                    ClientMessage::GetSnippet(get) => self.get_snippet(conn, get),
                    ClientMessage::ListWorktrees(list) => self.list_worktrees(conn, list),
                    ClientMessage::CountWorktree(count) => self.count_worktree(conn, count),
                    ClientMessage::ChooseWorktree(choose) => self.choose_worktree(conn, choose),
                    ClientMessage::SaveSetting(save) => self.save_setting(conn, save),
                    ClientMessage::SaveAppUrls(save) => self.save_app_urls(conn, save),
                    ClientMessage::ApproveAppUrl(ask) => self.approve_app_url(conn, ask),
                    ClientMessage::StartForward(ask) => self.start_forward(conn, ask),
                    ClientMessage::StopForward(stop) => self.stop_forward(conn, stop),
                    ClientMessage::OpenStream(open) => self.open_stream(conn, open),
                    ClientMessage::StreamData(data) => self.stream_data(conn, data),
                    ClientMessage::StreamRoom(room) => self.stream_room(conn, room),
                    ClientMessage::StreamsArrived(bytes) => self.streams_arrived(conn, bytes),
                    ClientMessage::StreamEnd(end) => self.stream_end(conn, end),
                    ClientMessage::StreamClosed(closed) => self.stream_closed(conn, closed),
                    ClientMessage::ClosePanel(ClosePanel {
                        request,
                        space,
                        panel,
                        revision,
                    }) => self.client_panel_call(ClientPanelCall {
                        conn,
                        request,
                        space: SpaceId(space),
                        panel,
                        kind: ClientPanelKind::Close { revision },
                    }),
                    ClientMessage::PinPanel(PinPanel {
                        request,
                        space,
                        panel,
                    }) => self.client_panel_call(ClientPanelCall {
                        conn,
                        request,
                        space: SpaceId(space),
                        panel,
                        kind: ClientPanelKind::Pin,
                    }),
                    ClientMessage::ReopenPanel(ReopenPanel {
                        request,
                        space,
                        panel,
                        tile,
                    }) => self.client_panel_call(ClientPanelCall {
                        conn,
                        request,
                        space: SpaceId(space),
                        panel,
                        kind: ClientPanelKind::Reopen { tile },
                    }),
                    ClientMessage::EndTerminal(EndTerminal {
                        request,
                        space,
                        terminal,
                    }) => self.terminal_action(
                        conn,
                        request,
                        SpaceId(space),
                        terminal,
                        TerminalAction::End,
                    ),
                    ClientMessage::RemoveTerminal(RemoveTerminal {
                        request,
                        space,
                        terminal,
                    }) => self.terminal_action(
                        conn,
                        request,
                        SpaceId(space),
                        terminal,
                        TerminalAction::Remove,
                    ),
                    ClientMessage::RenameTerminal(RenameTerminal {
                        request,
                        space,
                        terminal,
                        name,
                    }) => self.terminal_action(
                        conn,
                        request,
                        SpaceId(space),
                        terminal,
                        TerminalAction::Rename(name),
                    ),
                    ClientMessage::SendPrompt(prompt) => self.send_prompt(conn, prompt),
                    ClientMessage::SendPanelRequest(send) => self.send_panel_request(conn, send),
                    ClientMessage::SavePanelDraft(save) => self.save_panel_draft(conn, save),
                    ClientMessage::PanelThreadAction(action) => {
                        self.panel_thread_action(conn, action)
                    }
                    ClientMessage::ActOnItem(act) => self.act_on_item(conn, act),
                    ClientMessage::AnswerQuestion(answer) => self.answer_question(conn, answer),
                    ClientMessage::PageVersion(ask) => self.page_version(conn, ask),
                    ClientMessage::ReadPageFile(ask) => self.read_page_file(conn, ask),
                    ClientMessage::ApprovePage(ask) => self.approve_page(conn, ask),
                    ClientMessage::AllowPageChanges(ask) => self.allow_page_changes(conn, ask),
                    ClientMessage::RevokePage(ask) => self.revoke_page(conn, ask),
                    ClientMessage::LoadPageData(ask) => self.load_page_data(conn, ask),
                    ClientMessage::SavePageData(ask) => self.save_page_data(conn, ask),
                    ClientMessage::PageDataPart(part) => self.page_data_part(conn, part),
                    ClientMessage::PageDriven(driven) => self.page_driven(conn, driven),
                    ClientMessage::PagePart(part) => self.page_part(conn, &part),
                    ClientMessage::AppUsed(_) => self.app_used(conn),
                    ClientMessage::PasteImage(paste) => self.paste_image(conn, paste),
                    ClientMessage::ImageData(data) => self.image_data(conn, data),
                    ClientMessage::EndSubscription(end) => self.end_subscription(conn, end),
                    ClientMessage::ReportRender(report) => self.report_render(conn, report),
                    ClientMessage::McpOpen(open) => self.mcp_open(conn, open),
                    ClientMessage::Mcp(mcp) => self.mcp_message(conn, mcp.message),
                    message @ (ClientMessage::Hello(_)
                    | ClientMessage::Attach(_)
                    | ClientMessage::Resume(_)
                    | ClientMessage::Detach(_)
                    | ClientMessage::Ack(_)
                    | ClientMessage::Resize(_)
                    | ClientMessage::Focus(_)
                    | ClientMessage::SetDisplay(_)
                    | ClientMessage::RequestOwnership(_)
                    | ClientMessage::Input(_)
                    | ClientMessage::AutomaticReply(_)) => {
                        // What the terminal answers to a key is not to wait behind a download.
                        if matches!(message, ClientMessage::Input(_)) {
                            self.app_used(conn);
                            if let Some(state) = self.conns.get_mut(&conn) {
                                state.app_urls.terminal_used(now);
                            }
                        }
                        self.driver.core_mut().client_message(conn, message, now)
                    }
                }
            }
            ConnEvent::Malformed(conn, text) => {
                self.retire_selection(conn);
                self.driver.core_mut().disconnect(conn, now);
                self.layouts.unwatch(conn, now);
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.stream_appends.clear();
                    state.data_queue.clear();
                    state.result_offers.clear();
                    state.view_emits.clear();
                }
                self.spawns.disconnect(conn);
                self.terminal_actions.disconnect(conn);
                self.image_paste_disconnect(conn);
                self.delivery.end_channel(conn);
                self.end_event_streams(conn);
                self.page_drives_disconnect(conn);
                self.render.disconnect(conn);
                let Some(state) = self.conns.get_mut(&conn) else {
                    return;
                };
                if state.closing {
                    return;
                }
                state.closing = true;
                state.app_urls = AppUrlConn::default();
                state.watching = false;
                state.answers.clear();
                state.stale = false;
                state.status_stale = false;
                state.layout_out.clear();
                state.layout_stale = false;
                state.spawn_out.clear();
                state.terminal_out.clear();
                state.management.close();
                state.management.replies.clear();
                state.plugins.retire_offer();
                state.panel_out.clear();
                state.held_manifests.clear();
                state.selection_out.clear();
                state.detail.kinds.clear();
                state.detail.pages.clear();
                state.detail.held.clear();
                state.page_asks.clear();
                state.page_asks_due = false;
                state.result_out.clear();
                state.approvals = 0;
                state.plugins_stale = false;
                state.plugins_sent = None;
                state.panels_stale = false;
                state.panels_sent = None;
                state.panels_loading_sent = false;
                state.watch_unanswered = None;
                state.mcp_out.clear();
                if let Some(link) = &state.mcp {
                    link.close();
                }
                let error = DaemonMessage::Error(ErrorMessage {
                    code: ErrorCode::Malformed,
                    message: format!("malformed frame: {text}"),
                    request: None,
                    attachment: None,
                });
                // The slot stays taken until the writer has sent this and closed the socket
                // and then reports `Closed`; the write timeout bounds a blocked peer.
                if state
                    .writer
                    .try_send(WriterCmd::Close(Some(error)))
                    .is_err()
                {
                    let _ = state.socket.shutdown(Shutdown::Both);
                }
            }
            ConnEvent::Closed(conn) => {
                self.driver.core_mut().disconnect(conn, now);
                self.remove(conn);
            }
            ConnEvent::McpReply(conn, message) => {
                self.queue_mcp_out(conn, DaemonMessage::Mcp(Mcp { message }));
            }
            ConnEvent::McpEnded(conn) => {
                if self.mcp_lingering.remove(&conn) {
                    self.release_mcp_slot();
                    return;
                }
                let Some(state) = self.conns.get_mut(&conn) else {
                    return;
                };
                state.mcp_ended = true;
                // A thread that ended while its connection is still open died on its own: the
                // shim would wait for replies that never come. A closing connection keeps its
                // slot until its socket is closed.
                if !state.closing {
                    self.driver.core_mut().disconnect(conn, now);
                    self.remove(conn);
                }
            }
        }
    }

    /// Counts a management or plugin reply the connection is now owed, or closes a connection
    /// that has left too many unread.
    fn admit_management_reply(&mut self, conn: ConnectionId) -> bool {
        let Some(state) = self.conns.get(&conn) else {
            return false;
        };
        let limit = self.options.watch_answer_limit.min(MANAGEMENT_REPLIES);
        let unread = &state.management.wire.replies;
        if unread.load(Ordering::SeqCst) >= limit {
            eprintln!(
                "combined: connection {} left {limit} management replies unread; disconnecting",
                conn.0
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
            return false;
        }
        unread.fetch_add(1, Ordering::SeqCst);
        true
    }

    /// The app's plugin requests. An MCP channel is an agent's, so it is refused here, and no
    /// MCP tool or loader reaches the lane any other way.
    fn manage_plugins(&mut self, conn: ConnectionId, manage: PluginManagement) {
        if !self.admit_management_reply(conn) {
            return;
        }
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let PluginManagement {
            request,
            host_id,
            op,
        } = manage;
        let open = state.management.wire.open.load(Ordering::SeqCst);
        let answered = if state.mcp.is_some() || !open || host_id != self.host_id {
            Some(plugin_management::refused(PluginRefusalCode::Unavailable))
        } else if let PluginOp::ApprovePanels { panels } = op {
            self.approve_updated_panels(conn, request, panels)
        } else {
            self.plugins.start(conn, &mut state.plugins, request, op)
        };
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        if let Some(result) = answered {
            state
                .management
                .replies
                .push_back(plugin_receipt(request, result));
        }
    }

    /// Approves the panels of an update the user accepted, each at the manifest they were shown.
    /// It needs no watch on the panels' spaces: an offer names panels of all of them.
    fn approve_updated_panels(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        panels: Vec<PanelManifest>,
    ) -> Option<PluginOutcome> {
        if self.plugins.busy(&self.conns.get(&conn)?.plugins) {
            return Some(plugin_management::refused(PluginRefusalCode::Busy));
        }
        for asked in &panels {
            self.sync_scheduler_space(&SpaceId(asked.space.clone()));
        }
        let wall = self.wall.now_unix_ms();
        let (approvals, not_approved) = self.scheduler.approve_updated(panels, wall);
        let state = self.conns.get_mut(&conn)?;
        self.plugins
            .approve(conn, &mut state.plugins, request, approvals, not_approved);
        None
    }

    /// Adds what only the daemon knows to a list or the review of an update: the panels the user
    /// approved before that wait, or would wait, for nothing but the update.
    fn offer_updated_panels(&mut self, outcome: &mut PluginOutcome, next: Option<LoadedPlugin>) {
        let dirty: Vec<SpaceId> = self.scheduler_dirty.iter().cloned().collect();
        for space in &dirty {
            self.sync_scheduler_space(space);
        }
        let titled = |space: &SpaceId, panel: &str| {
            let (view, _) = self.panels.get(space, panel).ok()?;
            view.file.title.clone()
        };
        let mut room = UPDATED_PANELS_BYTES_MAX;
        // `hash` is the copy the answer is about, which another window may have replaced since.
        let mut offer = |target: &PluginTarget, hash: &str, next: Option<&LoadedPlugin>| {
            let scope = plugin_management::scope_of(target);
            self.scheduler
                .updated_panels(&target.name, &scope, hash, next, titled, &mut room)
        };
        match outcome {
            PluginOutcome::Listed { installed, .. } => {
                for plugin in installed {
                    plugin.updated_panels = offer(&plugin.target, &plugin.plugin_hash, None);
                }
            }
            PluginOutcome::Review {
                review,
                updated_panels,
                ..
            } => {
                *updated_panels = match (&**review, &next) {
                    (
                        PluginReview::Install {
                            target,
                            plugin_hash,
                            ..
                        },
                        Some(next),
                    ) => offer(target, plugin_hash, Some(next)),
                    _ => None,
                };
            }
            _ => {}
        }
    }

    fn finish_plugins(&mut self, done: PluginDone) {
        let connection = self.conns.get_mut(&done.conn).filter(|state| {
            !state.closing
                && state.mcp.is_none()
                && state.management.wire.open.load(Ordering::SeqCst)
        });
        let finished = self
            .plugins
            .finish(done, connection.map(|state| &mut state.plugins));
        if finished.committed {
            self.reread_host_trust();
            // A grant or an install can change what any space's panels and plugins say.
            let watched: Vec<SpaceId> = self
                .conns
                .keys()
                .filter_map(|conn| self.layouts.watched(*conn).cloned())
                .collect();
            for space in watched {
                self.mark_panel_watchers(&space);
                self.mark_plugin_watchers(&space);
            }
        }
        if let Some((request, mut result)) = finished.reply {
            self.offer_updated_panels(&mut result, finished.next);
            if let Some(state) = self.conns.get_mut(&finished.conn) {
                state
                    .management
                    .replies
                    .push_back(plugin_receipt(request, result));
            }
        }
    }

    fn manage_spaces(&mut self, conn: ConnectionId, manage: SpaceManagement) {
        use SpaceManagementOp::{
            ConfirmEndRecovery, InspectSpace, PreviewClose, PreviewEndRecovery,
        };
        use SpaceManagementRefusalCode::{Busy, HostChanged, Limit, Unavailable, UnsupportedHost};
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let request = manage.request;
        let management = &mut state.management;
        let replacing = matches!(
            manage.op,
            PreviewClose { .. } | InspectSpace { .. } | PreviewEndRecovery { .. }
        );
        if replacing {
            management.retire_offer();
        }
        if !self.admit_management_reply(conn) {
            return;
        }
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let management = &mut state.management;
        let backend = self.driver.backend();
        let access = management_access(&manage.op);
        let watched = match &manage.op {
            ConfirmEndRecovery {
                terminal, folder, ..
            } => {
                let space = SpaceId(folder.clone());
                self.layouts.watched(conn) == Some(&space)
                    && self.terminals.space_listed(&space)
                    && self.terminals.space_of_terminal(terminal).as_ref() == Some(&space)
            }
            _ => true,
        };
        let refusal = if state.mcp.is_some() || !management.wire.open.load(Ordering::SeqCst) {
            Some(Unavailable)
        } else if manage.host_id != self.host_id {
            Some(HostChanged)
        } else if !backend.supports_space_management() || backend.instance().is_none() {
            Some(UnsupportedHost)
        } else if backend.instance().as_deref() != Some(&manage.instance) {
            Some(HostChanged)
        } else if !watched {
            Some(SpaceManagementRefusalCode::RecoveryNotWatched)
        } else if management.running.is_some() || self.management.blocked(access) {
            Some(Busy)
        } else {
            None
        };
        let refuse = |state: &mut ManagementConnection, code| {
            state.reply(request, space_management_refused(code));
        };
        if let Some(code) = refusal {
            return refuse(management, code);
        }
        let Ok(worker) = Arc::clone(&self.management.workers).try_acquire_owned() else {
            return refuse(management, Busy);
        };
        let Some(serial) = self.management.serial.checked_add(1) else {
            return refuse(management, Limit);
        };
        let proof = match use_management_offer(&mut management.offer, &manage.op, &manage.instance)
        {
            Ok(proof) => proof,
            Err(stale) => return refuse(management, stale),
        };
        self.management.serial = serial;
        management.running = Some(serial);
        management.issuing = replacing.then_some(serial);
        self.management.enter(access);
        let instance = manage.instance;
        let work = SpaceManagementWork {
            instance: instance.clone(),
            op: manage.op,
            offer: serial,
            proof,
        };
        let backend = Arc::clone(backend);
        let directories = Arc::clone(&self.management.directories);
        let wire = Arc::clone(&management.wire);
        let task = tokio::spawn(async move {
            // This is the start cutoff. Disconnect can still withdraw work before this point;
            // once started, it finishes on its original pin, even with nobody listening.
            if !wire.open.load(Ordering::SeqCst) {
                return Some(space_management_refused(Unavailable).into());
            }
            let read = management_directories(directories, worker);
            let answer = backend.manage_spaces(work, read.as_ref()).await;
            fit_management_answer(request, access, answer)
        });
        self.management.running.push(Box::pin(async move {
            ManagementDone {
                conn,
                request,
                serial,
                instance,
                access,
                answer: task.await,
            }
        }));
    }

    fn finish_management(&mut self, done: ManagementDone) {
        #[cfg(not(feature = "test-support"))]
        let offer_ttl = MANAGEMENT_OFFER_TTL;
        #[cfg(feature = "test-support")]
        let offer_ttl = self.options.management_offer_ttl;
        let ManagementDone {
            conn,
            request,
            serial,
            instance,
            access,
            answer,
        } = done;
        if let Ok(Some(SpaceManagementAnswer {
            result: SpaceManagementOutcome::Closed { space, .. },
            ..
        })) = &answer
        {
            let now = self.unused_clock.now();
            self.watch_pause.closed(SpaceId(space.folder.clone()), now);
        }
        let live = self
            .conns
            .get_mut(&conn)
            .filter(|state| !state.closing && state.management.running == Some(serial));
        if let Some(state) = live {
            let management = &mut state.management;
            management.running = None;
            let can_offer = management.issuing.take() == Some(serial)
                && management.wire.open.load(Ordering::SeqCst)
                && self.driver.backend().instance().as_deref() == Some(&instance);
            match answer {
                Ok(Some(mut answer)) => {
                    use SpaceManagementOutcome::{
                        ClosePreview, EndRecoveryPreview, SpaceInspection,
                    };
                    let offered = match &answer.result {
                        ClosePreview { offer, space, .. } if *offer == serial => {
                            Some((OfferKind::Close, &space.id))
                        }
                        SpaceInspection {
                            offer: Some(offer),
                            space,
                            ..
                        } if *offer == serial => Some((OfferKind::StartShell, &space.id)),
                        EndRecoveryPreview {
                            offer, terminal, ..
                        } if *offer == serial => Some((OfferKind::EndRecovery, &terminal.0)),
                        _ => None,
                    };
                    if let Some((kind, target)) = offered {
                        if let Some(proof) = answer.proof.take().filter(|_| can_offer) {
                            management.offer = Some(ManagementOffer {
                                serial,
                                kind,
                                target: target.clone(),
                                instance,
                                expires: Instant::now() + offer_ttl,
                                proof,
                            });
                        } else {
                            let code = match kind {
                                OfferKind::Close => SpaceManagementRefusalCode::StalePreview,
                                OfferKind::StartShell => {
                                    SpaceManagementRefusalCode::StaleEmptyCheck
                                }
                                OfferKind::EndRecovery => {
                                    SpaceManagementRefusalCode::DependenciesChanged
                                }
                            };
                            answer.result = space_management_refused(code);
                        }
                    }
                    management.reply(request, answer.result);
                }
                result => {
                    if let Err(error) = result {
                        eprintln!("combined: space management worker failed: {error}");
                    } else {
                        eprintln!("combined: space management mutation receipt exceeded one frame");
                    }
                    self.driver.core_mut().disconnect(conn, self.clock.now());
                    self.remove(conn);
                }
            }
        }
        // Authorizing reads stay admitted through installation or discard of their offers.
        self.management.leave(access);
    }

    /// Opens the connection's MCP channel, or answers why not. It never blocks: the tool thread
    /// does the calls.
    fn mcp_open(&mut self, conn: ConnectionId, open: McpOpen) {
        let request = open.request;
        let refuse = |server: &mut Server, code, text: &str| {
            server.queue_mcp_out(
                conn,
                DaemonMessage::Error(ErrorMessage {
                    code,
                    message: text.to_string(),
                    request: Some(request),
                    attachment: None,
                }),
            );
        };
        if self
            .conns
            .get(&conn)
            .is_some_and(|state| state.mcp.is_some())
        {
            return refuse(
                self,
                ErrorCode::InvalidRequest,
                "the MCP channel is already open on this connection",
            );
        }
        let limit = self.options.max_mcp_connections;
        if self.mcp_slots >= limit {
            return refuse(
                self,
                ErrorCode::InvalidRequest,
                &format!("too many MCP connections; the limit is {limit}"),
            );
        }
        let Some(caller) = resolve_caller(&open.caller, self.callers.as_deref(), &self.terminals)
        else {
            return refuse(
                self,
                ErrorCode::UnknownCaller,
                "no terminal or space matches the caller",
            );
        };
        let space = caller.space.clone();
        let folder = caller.folder.clone();
        let started = mcp_channel::start(ChannelStart {
            conn,
            caller,
            panels: self.mcp_panels.clone(),
            inbox: self.inbox_tx.clone(),
            audit: Arc::clone(&self.audit),
            loader: Arc::clone(&self.loader_engine),
            diagram_check: Arc::clone(&self.diagram_check),
            wall: Arc::clone(&self.wall),
            options: McpOptions {
                wait: self.options.mcp_wait,
                poll: self.options.mcp_poll,
            },
            events: self.options.events,
            now: self.clock.now(),
            queue: self.options.watch_answer_limit,
            #[cfg(feature = "test-support")]
            event_stream_handoffs: Arc::clone(&self.options.event_stream_handoffs),
        });
        let link = match started {
            Ok(link) => link,
            Err(error) => {
                eprintln!("combined: cannot start an MCP channel: {error}");
                return refuse(self, ErrorCode::Internal, "couldn't start the MCP channel");
            }
        };
        self.withdraw_detail(conn, true);
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        displace_held(state, |_| true);
        displace_detail(state);
        state.app_urls = AppUrlConn::default();
        state.mcp = Some(link);
        state.management.close();
        self.mcp_slots += 1;
        self.stats.mcp_started();
        self.ensure_mcp_space(&space);
        // A call that ignores its terminal claim acts in the folder's space, which no client
        // may have opened.
        if let Some(folder) = folder.filter(|folder| *folder != space) {
            self.ensure_mcp_space(&folder);
        }
        self.queue_mcp_out(
            conn,
            DaemonMessage::McpOpened(McpOpened {
                request,
                space: space.0,
            }),
        );
    }

    /// Hands an `mcp` frame to the connection's tool thread, except a `notifications/cancelled`,
    /// which is acted on here at once: it never waits, never takes one of the queue's slots and
    /// is never answered. With no open channel a frame is ignored: `mcp` is never answered by an
    /// `error`.
    fn mcp_message(&mut self, conn: ConnectionId, message: JsonRpcMessage) {
        let Some(link) = self.conns.get(&conn).and_then(|state| state.mcp.as_ref()) else {
            return;
        };
        let (key, opens_stream) = match prescan(message.as_str()) {
            Prescan::Cancel(key) => {
                link.cancel(&key);
                self.end_event_stream(conn, &key);
                return;
            }
            Prescan::IgnoredCancel => return,
            Prescan::Queue { key, opens_stream } => (key, opens_stream),
        };
        if key
            .as_ref()
            .is_some_and(|key| self.event_streams.has_key(conn, key))
        {
            return self.queue_mcp_out(
                conn,
                DaemonMessage::Mcp(Mcp {
                    message: id_in_flight_reply(&message),
                }),
            );
        }
        match link.offer(message, key, opens_stream) {
            Offer::Queued => return,
            Offer::InFlight(message) => {
                return self.queue_mcp_out(
                    conn,
                    DaemonMessage::Mcp(Mcp {
                        message: id_in_flight_reply(&message),
                    }),
                );
            }
            Offer::Full => eprintln!(
                "combined: connection {} left more than {} MCP requests waiting; disconnecting",
                conn.0, self.options.watch_answer_limit
            ),
            Offer::Gone => {}
        }
        self.driver.core_mut().disconnect(conn, self.clock.now());
        self.remove(conn);
    }

    fn watch_terminals(&mut self, conn: ConnectionId, request: RequestId) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        state.watching = true;
        state.answers.push_back(request);
        if state.answers.len() > self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} left more than {} watch_terminals answers unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    fn watch_layout(&mut self, conn: ConnectionId, request: RequestId, space: String, now: Millis) {
        let space = SpaceId(space);
        let same_space = self.layouts.watched(conn) == Some(&space);
        let known = self
            .terminals
            .snapshot(None)
            .spaces
            .iter()
            .any(|listed| listed.id == space.0);
        if !known {
            // A refused watch leaves the connection's current watch as it was: its offer, and an
            // answer it still waits for (#332).
            return self.refuse_unknown_space(conn, request);
        }
        // The answer's `panels` is what the connection is offered next.
        self.scheduler.forget_offered(conn);
        if let Some(state) = self.conns.get_mut(&conn) {
            state.watch_unanswered = Some(request);
            state.stream_appends.clear();
            state.data_queue.clear();
            state.result_offers.clear();
        }
        self.offer_threads(conn, &space);
        let watched = space.clone();
        self.end_detail_watch(conn);
        match self.layouts.watch(conn, space, request.0, known, now) {
            Ok(()) => {
                self.scheduler.add_space(&watched);
                if self.scheduler.activate_selection_transport(conn) {
                    self.accept_selection_changes();
                }
                if let Some(state) = self.conns.get_mut(&conn) {
                    if !same_space {
                        state.watch_generation = state.watch_generation.wrapping_add(1);
                        state.view_emits.clear();
                    }
                    state.selected_watch_generation =
                        state.selected_watch_generation.wrapping_add(1);
                    state.plugins_sent = None;
                    state.plugins_stale = false;
                    state.app_urls.follow(&watched);
                }
                self.check_layout_backlog(conn)
            }
            Err(WatchError::UnknownSpace) => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.watch_unanswered = None;
                }
                self.refuse_unknown_space(conn, request)
            }
        }
    }

    fn refuse_unknown_space(&mut self, conn: ConnectionId, request: RequestId) {
        self.layout_error(
            conn,
            ErrorCode::UnknownSpace,
            "the host lists no such space".to_string(),
            request,
        )
    }

    fn mutate_layout(
        &mut self,
        conn: ConnectionId,
        mutate: combine_protocol::MutateLayout,
        now: Millis,
    ) {
        let request = mutate.request;
        let mut ops = match ops_from_wire(mutate.ops) {
            Ok(ops) => ops,
            Err(text) => return self.layout_error(conn, ErrorCode::InvalidRequest, text, request),
        };
        let base = LayoutRevision(mutate.base_layout_revision);
        let space = SpaceId(mutate.space);
        for op in &mut ops {
            if let LayoutOp::AddPanel {
                panel,
                tile: tile @ None,
                ..
            } = op
            {
                *tile = self
                    .panels
                    .get(&space, panel.as_str())
                    .ok()
                    .and_then(|(view, _)| view.file.placement)
                    .and_then(|hint| TileId::new(hint).ok());
            }
        }
        if let Err(error) = self.layouts.mutate(conn, &space, request.0, base, ops, now) {
            let (code, text) = match error {
                MutateError::UnknownSpace => (
                    ErrorCode::UnknownSpace,
                    "the host lists no such space".to_string(),
                ),
                MutateError::NotWatched => (
                    ErrorCode::InvalidRequest,
                    "the connection isn't watching that space".to_string(),
                ),
                MutateError::Stale => (
                    ErrorCode::StaleLayout,
                    "the layout changed since the revision this change was made against"
                        .to_string(),
                ),
                MutateError::Invalid(text) => (ErrorCode::InvalidRequest, text),
            };
            self.layout_error(conn, code, text, request);
        } else {
            self.reconcile_detail_modals();
        }
    }

    fn layout_error(
        &mut self,
        conn: ConnectionId,
        code: ErrorCode,
        message: String,
        request: RequestId,
    ) {
        self.queue_layout_out(
            conn,
            LayoutOut::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        );
    }

    /// Queues a layout reply or error for `conn`, and disconnects it when it has left more than
    /// `watch_answer_limit` of them unread, as for `watch_terminals` answers.
    fn queue_layout_out(&mut self, conn: ConnectionId, item: LayoutOut) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.layout_out.push_back(item);
        self.check_layout_backlog(conn);
    }

    /// Disconnects `conn` when its layout replies pass `watch_answer_limit`: those unread, and
    /// the answers to its watches still waiting for the space's first read.
    fn check_layout_backlog(&mut self, conn: ConnectionId) {
        let Some(state) = self.conns.get(&conn).filter(|state| !state.closing) else {
            return;
        };
        let backlog = state.layout_out.len() + self.layouts.waiting_for(conn);
        if backlog > self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} left more than {} layout replies unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    /// Queues a template or spawn reply for `conn`, and disconnects it when it has left more
    /// than `watch_answer_limit` of them unread.
    fn queue_spawn_out(&mut self, conn: ConnectionId, message: DaemonMessage) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.spawn_out.push_back(message);
        if state.spawn_out.len() > self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} left more than {} spawn replies unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    /// Queues an end, remove, prompt or end-subscription reply for `conn`, and disconnects it
    /// when it has left more than `watch_answer_limit` of them unread.
    fn queue_terminal_out(&mut self, conn: ConnectionId, message: DaemonMessage) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.terminal_out.push_back(message);
        if state.terminal_out.len() > self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} left more than {} end, remove, prompt and \
                 end-subscription replies unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    /// Queues a panel control reply for `conn`, and disconnects it when it has left more than
    /// `watch_answer_limit` of them unread.
    fn queue_panel_out(&mut self, conn: ConnectionId, item: PanelOut) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.panel_out.push_back(item);
        self.shed_panel_overflow(conn);
    }

    /// Disconnects `conn` once it holds more than `watch_answer_limit` panel control replies,
    /// counting the reads parked for readiness with the ordered ones.
    fn shed_panel_overflow(&mut self, conn: ConnectionId) {
        if self
            .conns
            .get(&conn)
            .is_some_and(|state| panel_replies(state) > self.options.watch_answer_limit)
        {
            eprintln!(
                "combined: connection {} left more than {} panel replies unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    /// Queues the answer to a `get_panel`. The answer is read from the store when it is
    /// flushed, so it is the revision current then.
    fn get_panel(&mut self, conn: ConnectionId, get: GetPanel) {
        let item = match panel_folder_refusal(&get.panel) {
            Some(why) => PanelOut::Error(ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: format!("the panel ID isn't valid: {why}"),
                request: Some(get.request),
                attachment: None,
            }),
            None => PanelOut::Get {
                request: get.request,
                space: SpaceId(get.space),
                panel: get.panel,
                from: get.from,
            },
        };
        self.queue_panel_out(conn, item);
    }

    /// Queues a `get_panel_result` if there is room in its class, reserving the shared in-flight
    /// writer slot against both classes while it is occupied.
    fn get_panel_result(&mut self, conn: ConnectionId, get: GetPanelResult) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let is_private = get.panel.starts_with(DETAIL_HANDLE_PREFIX);
        let queued = state
            .result_out
            .iter()
            .filter(|ask| ask.private.is_some() == is_private)
            .count();
        // An update or a part of a page in the slot is no result: it takes no place from them.
        let writing = match state.slot_has_result {
            true => state.results_unwritten.load(Ordering::SeqCst),
            false => 0,
        };
        let unanswered = queued + writing;
        if unanswered >= RESULT_REQUESTS_MAX {
            let message =
                format!("too many result requests in flight; the limit is {RESULT_REQUESTS_MAX}");
            self.queue_panel_out(conn, PanelOut::Error(invalid_request(get.request, message)));
            return;
        }
        let space = SpaceId(get.space.clone());
        let private = if is_private {
            match detail_scope(
                &self.terminals,
                &self.layouts,
                conn,
                &space,
                &get.panel,
                state.detail.active.as_ref(),
                None,
            ) {
                Ok(active) => Some(active),
                Err((code, message)) => {
                    return self.queue_panel_out(
                        conn,
                        PanelOut::Answer(detail_error(get.request, code, message)),
                    );
                }
            }
        } else {
            None
        };
        if let Some(why) = (private.is_none() && !is_reviews(&get.panel))
            .then(|| panel_folder_refusal(&get.panel))
            .flatten()
        {
            let message = format!("the panel ID isn't valid: {why}");
            self.queue_panel_out(conn, PanelOut::Error(invalid_request(get.request, message)));
            return;
        }
        let offer = private
            .map_or(&state.result_offers, |active| &active.offers)
            .get(&get.panel)
            .filter(|offer| offer.names(get.result_id))
            .cloned();
        state.result_out.push_back(ResultOut {
            request: get.request,
            space,
            panel: get.panel,
            result_id: get.result_id,
            selected_watch_generation: state.selected_watch_generation,
            offer,
            private: private.map(|active| (active.selection.request, state.detail.epoch)),
        });
    }

    /// Queues a `request_page`: refused at once when it can't start a page run, else admitted
    /// and answered by the first flush after the run ends or is overtaken.
    fn request_page(&mut self, conn: ConnectionId, request: RequestPage) {
        if request.panel.starts_with(DETAIL_HANDLE_PREFIX) {
            return self.request_detail_page(conn, request);
        }
        let RequestPage {
            request,
            space,
            panel,
            cursor,
        } = request;
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        let refuse = |server: &mut Server, code, message: String| {
            let error = ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            };
            server.queue_panel_out(conn, PanelOut::Error(error));
        };
        if page_asks_held(state) >= PAGE_REQUESTS_MAX {
            let message =
                format!("too many page requests in flight; the limit is {PAGE_REQUESTS_MAX}");
            return refuse(self, ErrorCode::InvalidRequest, message);
        }
        let space = SpaceId(space);
        if let Some(why) = panel_folder_refusal(&panel) {
            let message = format!("the panel ID isn't valid: {why}");
            return refuse(self, ErrorCode::InvalidRequest, message);
        }
        if !self.terminals.space_listed(&space) {
            let message = "the host lists no such space".to_owned();
            return refuse(self, ErrorCode::UnknownSpace, message);
        }
        let no_result = || format!("the panel {panel} has no loader result; get_panel fetches it");
        if let Err((code, message)) =
            plugin_target(&self.panels, &self.layouts, conn, &space, &panel, no_result)
        {
            return refuse(self, code, message);
        }
        self.sync_scheduler_space(&space);
        let audience = Audience::Client(conn);
        match self
            .scheduler
            .request_page(&space, &panel, audience, &cursor, self.clock.now())
        {
            Ok(refreshed) => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.page_asks.push(PageAsk {
                        request,
                        space,
                        panel,
                        generation: refreshed.generation,
                    });
                }
            }
            Err(refusal) => {
                let answer = page_refusal_answer(request, &space, &panel, &refusal);
                self.queue_panel_out(conn, PanelOut::Answer(answer));
            }
        }
    }

    fn request_detail_page(&mut self, conn: ConnectionId, page: RequestPage) {
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        let RequestPage {
            request,
            space,
            panel,
            cursor,
        } = page;
        let space = SpaceId(space);
        if page_asks_held(state) >= PAGE_REQUESTS_MAX {
            let message =
                format!("too many page requests in flight; the limit is {PAGE_REQUESTS_MAX}");
            return self.queue_panel_out(conn, PanelOut::Error(invalid_request(request, message)));
        }
        let active = match detail_scope(
            &self.terminals,
            &self.layouts,
            conn,
            &space,
            &panel,
            state.detail.active.as_ref(),
            None,
        ) {
            Ok(active) => active,
            Err((code, message)) => {
                return self
                    .queue_panel_out(conn, PanelOut::Answer(detail_error(request, code, message)));
            }
        };
        let Some(offer) = active.offers.get(&panel) else {
            return self.queue_panel_out(
                conn,
                PanelOut::Answer(page_refusal_answer(
                    request,
                    &space,
                    &panel,
                    &PageRefusal::NotOffered,
                )),
            );
        };
        let world = DetailWorld {
            layouts: &self.layouts,
            panels: &self.panels,
            scheduler: &self.scheduler,
            selections: &self.selections,
        };
        let ready = match world.no_pin(
            &space,
            &active.selection.key,
            active.anchor.destination(),
            &active.window,
        ) {
            Ok(()) if self.scheduler_dirty.contains(&space) => false,
            Ok(()) if world.source_current(&space, &active.anchor) => true,
            Err(DetailOutcome::NotReady) => false,
            _ => {
                return self.queue_panel_out(
                    conn,
                    PanelOut::Answer(page_refusal_answer(
                        request,
                        &space,
                        &panel,
                        &PageRefusal::NotOffered,
                    )),
                );
            }
        };
        let mut ask = DetailPageAsk {
            request,
            space,
            panel,
            owner: (active.selection.request, state.detail.epoch),
            offer: offer.clone(),
            cursor,
            state: DetailPageState::Waiting,
        };
        ask.admit(&mut self.scheduler, conn, self.clock.now(), ready);
        state.detail.pages.push(ask);
    }

    /// Admit a parked continuation only in the normal scheduler turn after reconciling its
    /// modal. Already admitted generations are left to the existing page runner.
    fn admit_detail_pages(&mut self, now: Millis) {
        for (conn, state) in &mut self.conns {
            if state.closing {
                continue;
            }
            let Some(active) = &state.detail.active else {
                continue;
            };
            for ask in &mut state.detail.pages {
                if !matches!(ask.state, DetailPageState::Waiting)
                    || ask.owner != (active.selection.request, state.detail.epoch)
                {
                    continue;
                }
                if active.offers.get(&ask.panel) != Some(&ask.offer) {
                    ask.state = DetailPageState::Refused(PageRefusal::NotOffered);
                } else {
                    ask.admit(&mut self.scheduler, *conn, now, true);
                }
            }
        }
    }

    /// A View refresh owes one answer at admission. Shed it before dispatch if that answer
    /// wouldn't fit; unlike paging it neither queues a later answer nor settles dirty inputs.
    fn request_panel_refresh(
        &mut self,
        conn: ConnectionId,
        refresh: RequestPanelRefresh,
        now: Millis,
    ) {
        let Some(state) = self.conns.get(&conn).filter(|state| {
            !state.closing && panel_replies(state) < self.options.watch_answer_limit
        }) else {
            return;
        };
        let RequestPanelRefresh {
            request,
            space,
            panel,
            result_id,
            revision: shown_revision,
            target_generation,
            provenance,
        } = refresh;
        let space = SpaceId(space);
        let outcome = (|| {
            let private = if panel.starts_with(DETAIL_HANDLE_PREFIX) {
                Some(
                    detail_scope(
                        &self.terminals,
                        &self.layouts,
                        conn,
                        &space,
                        &panel,
                        state.detail.active.as_ref(),
                        None,
                    )
                    .map_err(|(code, message)| (code, message.to_owned()))?,
                )
            } else {
                None
            };
            if let Some(why) = private
                .is_none()
                .then(|| panel_folder_refusal(&panel))
                .flatten()
            {
                return Err((
                    ErrorCode::InvalidRequest,
                    format!("the panel ID isn't valid: {why}"),
                ));
            }
            if !self.terminals.space_listed(&space) {
                return Err((
                    ErrorCode::UnknownSpace,
                    "the host lists no such space".to_owned(),
                ));
            }
            let revision = if private.is_some() {
                1
            } else {
                plugin_target(&self.panels, &self.layouts, conn, &space, &panel, || {
                    format!("the panel {panel} has no loader result; get_panel fetches it")
                })?
            };
            if state.watch_unanswered.is_some() {
                return Err((
                    ErrorCode::InvalidRequest,
                    "the connection's watch is still loading".to_owned(),
                ));
            }
            if self.scheduler_dirty.contains(&space)
                || self.scheduler.selection_dirty(&space)
                || !self.scheduler.selection_ready(&space)
                || (private.is_some() && self.layouts.authoritative(&space).is_none())
            {
                return Err((
                    ErrorCode::InvalidRequest,
                    "the space's panel or selection inputs aren't settled".to_owned(),
                ));
            }
            let offers = private.map_or(&state.result_offers, |active| &active.offers);
            let Some(result_id) = result_id else {
                // A retry of a panel the connection was offered no result for (#425): the
                // connection's ordinary explicit refresh, behind the same fences, bound to the
                // failure it was shown. It names that failed run's target generation, and a
                // placed panel's retry the revision that failed; a private handle is one target
                // for its life and names none.
                let shown = if private.is_some() {
                    shown_revision.is_none()
                } else {
                    shown_revision == Some(revision)
                };
                let Some(failed_generation) = target_generation.filter(|_| shown) else {
                    return Ok(None);
                };
                if offers.contains_key(&panel) {
                    return Ok(None);
                }
                return self
                    .scheduler
                    .retry_failed(&space, &panel, conn, failed_generation, now)
                    .map_err(|why| panel_refresh_refusal(&panel, why));
            };
            let mut offer = offers
                .get(&panel)
                .filter(|offer| offer.revision == revision)
                .map(ResultOffer::first_page);
            let target_generation =
                if private.is_some() || self.scheduler.is_dependent(&space, &panel) {
                    target_generation
                } else {
                    // A shared draw can also announce a generation. A mismatch is a missing
                    // offer, so the scheduler still performs its usual operational checks.
                    if let Some(generation) = target_generation {
                        offer = offer.filter(|&(_, offered, _)| offered == generation);
                    }
                    None
                };
            let provenance = match provenance {
                PanelRefreshProvenance::Automatic => Provenance::Automatic,
                PanelRefreshProvenance::Gesture => Provenance::Gesture,
            };
            self.scheduler
                .refresh_from_view(
                    &space,
                    &panel,
                    conn,
                    (result_id, target_generation, provenance),
                    offer,
                    now,
                )
                .map_err(|why| panel_refresh_refusal(&panel, why))
        })();
        let item = match outcome {
            Ok(admission) => PanelOut::Answer(DaemonMessage::PanelRefreshRequested(
                PanelRefreshRequested {
                    request,
                    space: space.0,
                    panel,
                    outcome: if admission.is_some() {
                        PanelRefreshRequestedOutcome::Admitted
                    } else {
                        PanelRefreshRequestedOutcome::Ignored
                    },
                },
            )),
            Err((code, message)) => PanelOut::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_panel_out(conn, item);
    }

    fn view_panel_revision(
        &self,
        conn: ConnectionId,
        state: &ConnState,
        space: &SpaceId,
        panel: &str,
    ) -> Result<u64, (ErrorCode, String)> {
        if let Some(why) = panel_folder_refusal(panel) {
            return Err((
                ErrorCode::InvalidRequest,
                format!("the panel ID isn't valid: {why}"),
            ));
        }
        if !self.terminals.space_listed(space) {
            return Err((
                ErrorCode::UnknownSpace,
                "the host lists no such space".to_owned(),
            ));
        }
        let revision = plugin_target(&self.panels, &self.layouts, conn, space, panel, || {
            format!("the panel {panel} has no loader result; get_panel fetches it")
        })?;
        if state.watch_unanswered.is_some() {
            return Err((
                ErrorCode::InvalidRequest,
                "the connection's watch is still loading".to_owned(),
            ));
        }
        if self.scheduler_dirty.contains(space)
            || self.scheduler.selection_dirty(space)
            || !self.scheduler.selection_ready(space)
        {
            return Err((
                ErrorCode::InvalidRequest,
                "the space's panel or selection inputs aren't settled".to_owned(),
            ));
        }
        Ok(revision)
    }

    /// Like a View refresh, this owes an answer before it can have an effect. A receipt
    /// records an append, not a client claim about who produced the draw or the input.
    fn emit_from_view(&mut self, conn: ConnectionId, emit: EmitEvent, now: Millis) {
        let Some(state) = self.conns.get(&conn).filter(|state| {
            !state.closing && panel_replies(state) < self.options.watch_answer_limit
        }) else {
            return;
        };
        let EmitEvent {
            request,
            space,
            panel,
            result_id,
            target_generation,
            topic,
            payload,
        } = emit;
        let space = SpaceId(space);
        let revision = self.view_panel_revision(conn, state, &space, &panel);
        let invalid = |message: &str| (ErrorCode::InvalidRequest, message.to_owned());
        let outcome = (|| {
            let revision = revision?;
            let offer = self.conns[&conn]
                .result_offers
                .get(&panel)
                .filter(|offer| offer.revision == revision)
                .map(|offer| (offer.first_page(), offer.later_pages.as_slice()));
            let provider = self
                .scheduler
                .view_event_provider(&space, &panel, conn, (result_id, target_generation), offer)
                .map_err(|why| match why {
                    SelectionReadRefusal::Gone => (
                        ErrorCode::ResultGone,
                        "the panel draw is no longer offered".to_owned(),
                    ),
                    SelectionReadRefusal::NotReady => {
                        invalid("the space's panel or selection inputs aren't settled or runnable")
                    }
                    SelectionReadRefusal::InvalidInput => {
                        invalid("the panel's View can't emit events")
                    }
                })?;
            let declaration = self
                .scheduler
                .plugin_events(&space)
                .and_then(|topics| topics.declarations.get(&topic))
                .filter(|decl| {
                    &decl.install == provider && decl.emitters.contains(&EventEmitter::View)
                })
                .ok_or_else(|| invalid("the panel's View can't emit that topic"))?;
            let raw = payload
                .as_str()
                .ok_or_else(|| invalid("event payload exceeds 16384 bytes"))?;
            let invalid_payload = || invalid("invalid event payload");
            if parse_strict(raw.as_bytes())
                .ok()
                .is_none_or(|value| value.as_object().is_none())
            {
                return Err(invalid_payload());
            }
            let state = self
                .conns
                .get_mut(&conn)
                .expect("live connection checked this turn");
            let debits = state.view_emits.entry(panel.clone()).or_default();
            while debits
                .front()
                .is_some_and(|time| now.0.saturating_sub(time.0) >= 1_000)
            {
                debits.pop_front();
            }
            if debits.len() >= VIEW_EMITS_PER_SECOND {
                return Err(invalid("the panel's View is emitting events too quickly"));
            }
            debits.push_back(now);
            let event = CheckedPluginEvent::check(declaration, raw, self.bus.limits())
                .map_err(|_| invalid_payload())?;
            self.bus
                .emit_plugin(
                    &space,
                    event,
                    EventAttribution {
                        source: EventSource::Panel {
                            panel,
                            connection: conn.0,
                        },
                        provenance: Provenance::Gesture,
                        cause: None,
                    },
                    AppendTime {
                        now,
                        time_ms: self.wall.now_unix_ms(),
                    },
                    self.driver.core_mut(),
                )
                .map_err(|_| invalid("the space can't accept another event now"))
        })();
        let item = match outcome {
            Ok(cursor) => PanelOut::Answer(DaemonMessage::EventEmitted(EventEmitted {
                request,
                space: space.0,
                cursor: combine_protocol::EventCursor {
                    epoch: cursor.epoch,
                    seq: cursor.seq,
                },
            })),
            Err((code, message)) => PanelOut::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_panel_out(conn, item);
    }

    /// Marks every connection holding a page ask in `space` as owing a look at its asks.
    fn mark_page_asks(&mut self, space: &SpaceId) {
        for state in self.conns.values_mut() {
            if state.page_asks.iter().any(|ask| &ask.space == space) {
                state.page_asks_due = true;
            }
        }
    }

    fn get_kind(&mut self, conn: ConnectionId, get: GetKind) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        let space = self.layouts.watched(conn).cloned();
        // The public lookup stays independent. A private grant is captured whenever one exists,
        // even beside public authority, so a reread that withdraws the public one before the
        // flush still leaves this exact grant, never a successor's.
        let private = space
            .as_ref()
            .zip(state.detail.active.as_ref())
            .filter(|(space, active)| {
                active.selection.space == space.0
                    && self.terminals.space_listed(space)
                    && is_hex_hash(&get.hash)
            })
            .map(|(space, active)| {
                let grants = detail_kind_grants(&self.scheduler, space, conn, active, &get.hash);
                (
                    space,
                    (active.selection.request, state.detail.epoch),
                    grants,
                )
            })
            .filter(|(_, _, grants)| !grants.is_empty());
        if let Some((space, owner, grants)) = private {
            let public = self
                .scheduler
                .client_kind_definition(space, conn, &get.hash)
                .is_some()
                .then_some(state.watch_generation);
            let ask = DetailKindAsk {
                get,
                space: space.clone(),
                owner,
                grants,
                public,
            };
            if public.is_some() {
                // Ordinary FIFO while public authority can still answer it.
                return self.queue_panel_out(conn, PanelOut::PairedKind(ask));
            }
            state.detail.kinds.push_back(ask);
            return self.shed_panel_overflow(conn);
        }
        let item = KindOut {
            get,
            space,
            watch_generation: state.watch_generation,
        };
        self.queue_panel_out(conn, PanelOut::Kind(item));
    }

    /// Captures comparison evidence, not a manifest or permission to send one.
    fn get_execution_manifest(
        &mut self,
        conn: ConnectionId,
        get: GetExecutionManifest,
        now: Millis,
    ) {
        let Some(state) = self.conns.get(&conn).filter(|state| !state.closing) else {
            return;
        };
        let read = ManifestRequest {
            request: get.request,
            space: SpaceId(get.space),
            panel: get.panel,
        };
        let reading = self.scheduler.manifest_inputs_reading(&read.space);
        let proof = if read.panel.starts_with(DETAIL_HANDLE_PREFIX) {
            let active = match detail_scope(
                &self.terminals,
                &self.layouts,
                conn,
                &read.space,
                &read.panel,
                state.detail.active.as_ref(),
                None,
            ) {
                Ok(active) => active,
                Err((code, message)) => {
                    return self.queue_panel_out(conn, PanelOut::Answer(read.error(code, message)));
                }
            };
            let identity = self
                .scheduler
                .detail_manifest_identity(&read.space, conn, &read.panel);
            match identity.filter(|_| {
                reading
                    || self
                        .scheduler
                        .detail_manifest_ready(&read.space, conn, &read.panel)
            }) {
                Some(identity) => Some((
                    ManifestTarget::Detail {
                        activation: active.selection.request,
                        epoch: active.epoch,
                    },
                    identity,
                )),
                None => {
                    let answer = if reading {
                        read.reread_refusal()
                    } else {
                        self.scheduler
                            .detail_manifest(&read.space, conn, &read.panel)
                            .err()
                            .map_or_else(
                                || read.reread_refusal(),
                                |why| read.manifest_refusal(why, true),
                            )
                    };
                    return self.queue_panel_out(conn, PanelOut::Answer(answer));
                }
            }
        } else {
            if let Some(why) = (!is_reviews(&read.panel))
                .then(|| panel_folder_refusal(&read.panel))
                .flatten()
            {
                return self.queue_panel_out(
                    conn,
                    PanelOut::Error(invalid_request(
                        read.request,
                        format!("the panel ID isn't valid: {why}"),
                    )),
                );
            }
            match read.plugin_revision(
                &self.terminals,
                &self.panels,
                &self.layouts,
                &self.scheduler,
                conn,
            ) {
                Ok(revision) => self
                    .scheduler
                    .manifest_identity(&read.space, &read.panel, revision)
                    .map(|identity| (ManifestTarget::Panel(revision), identity)),
                Err((code, message)) if reading => {
                    return self.queue_panel_out(conn, PanelOut::Answer(read.error(code, message)));
                }
                Err(_) => None,
            }
        };
        let Some((target, identity)) = proof else {
            let item = if reading {
                PanelOut::Answer(read.reread_refusal())
            } else {
                PanelOut::Manifest(read)
            };
            return self.queue_panel_out(conn, item);
        };
        let ask = ManifestAsk {
            read,
            target,
            watch: state.selected_watch_generation,
            identity,
            deadline: now.saturating_add(MANIFEST_HOLD_MAX),
            waited: reading,
        };
        if reading {
            self.conns
                .get_mut(&conn)
                .unwrap()
                .held_manifests
                .push_back(ask);
            self.shed_panel_overflow(conn);
        } else {
            self.queue_panel_out(conn, PanelOut::BoundManifest(ask));
        }
    }

    fn park_manifest_reads(&mut self, space: &SpaceId) {
        for (conn, state) in &mut self.conns {
            if state.closing {
                continue;
            }
            for _ in 0..state.panel_out.len() {
                let item = match state.panel_out.pop_front().unwrap() {
                    PanelOut::BoundManifest(mut ask) if ask.read.space == *space => {
                        if let Err((code, message)) = ask.read.check_space(&self.terminals) {
                            PanelOut::Answer(ask.read.error(code, message))
                        } else {
                            ask.waited = true;
                            state.held_manifests.push_back(ask);
                            continue;
                        }
                    }
                    PanelOut::Manifest(read) if read.space == *space => {
                        let answer = match read.plugin_revision(
                            &self.terminals,
                            &self.panels,
                            &self.layouts,
                            &self.scheduler,
                            *conn,
                        ) {
                            Ok(_) => read.reread_refusal(),
                            Err((code, message)) => read.error(code, message),
                        };
                        PanelOut::Answer(answer)
                    }
                    item => item,
                };
                state.panel_out.push_back(item);
            }
        }
    }

    fn settle_held_manifests(&mut self, now: Millis) {
        for (conn, state) in &mut self.conns {
            if state.held_manifests.is_empty() {
                continue;
            }
            let reader = DetailReader {
                terminals: &self.terminals,
                layouts: &self.layouts,
                scheduler: &self.scheduler,
                conn: *conn,
                epoch: state.detail.epoch,
                watch_generation: state.watch_generation,
                active: state.detail.active.as_ref(),
            };
            for _ in 0..state.held_manifests.len() {
                let ask = state.held_manifests.pop_front().unwrap();
                let item = if now >= ask.deadline {
                    PanelOut::Answer(ask.read.reread_refusal())
                } else if let Some(refusal) =
                    ask.refusal(&self.panels, reader, state.selected_watch_generation)
                {
                    PanelOut::Answer(refusal)
                } else if self.scheduler.manifest_inputs_reading(&ask.read.space) {
                    state.held_manifests.push_back(ask);
                    continue;
                } else if matches!(ask.target, ManifestTarget::Detail { .. })
                    && !self.scheduler.detail_manifest_ready(
                        &ask.read.space,
                        *conn,
                        &ask.read.panel,
                    )
                {
                    PanelOut::Answer(ask.read.reread_refusal())
                } else {
                    PanelOut::BoundManifest(ask)
                };
                state.panel_out.push_back(item);
            }
        }
    }

    /// Brings the scheduler's timer forward to the earliest deadline of a parked manifest
    /// read or detail gesture, which no I/O may ever wake.
    fn arm_manifest_expiry(&mut self) {
        let Some(deadline) = self
            .conns
            .values()
            .flat_map(|state| {
                let manifests = state.held_manifests.iter().map(|ask| ask.deadline);
                manifests.chain(state.detail.held.iter().map(|held| held.deadline))
            })
            .min()
        else {
            return;
        };
        let at = Instant::from_std(self.clock.instant_at(deadline));
        if !self.scheduler_armed || at < self.scheduler_timer.deadline() {
            self.scheduler_timer.as_mut().reset(at);
            self.scheduler_armed = true;
        }
    }

    /// Approves a plugin panel's manifest as the user: checks the hash against the manifest now,
    /// and writes the approval on a blocking thread. The answer waits for the write.
    fn approve_panel(&mut self, conn: ConnectionId, approve: ApprovePanel) {
        let ApprovePanel {
            request,
            space,
            panel,
            manifest_hash,
        } = approve;
        let space = SpaceId(space);
        let refuse = |server: &mut Server, code, message: String| {
            let error = ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            };
            server.queue_panel_out(conn, PanelOut::Error(error));
        };
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        if state.approvals >= APPROVALS_MAX {
            let message = format!("too many approvals in flight; the limit is {APPROVALS_MAX}");
            return refuse(self, ErrorCode::InvalidRequest, message);
        }
        if !is_hex_hash(&manifest_hash) {
            let message = "manifest_hash must be 64 lowercase hex digits".to_owned();
            return refuse(self, ErrorCode::InvalidRequest, message);
        }
        if panel.starts_with(DETAIL_HANDLE_PREFIX) {
            return self.approve_detail_panel(conn, request, space, panel, manifest_hash);
        }
        let private = is_reviews(&panel);
        if let Some(why) = (!private).then(|| panel_folder_refusal(&panel)).flatten() {
            let message = format!("the panel ID isn't valid: {why}");
            return refuse(self, ErrorCode::InvalidRequest, message);
        }
        self.sync_scheduler_space(&space);
        let nothing_to_approve =
            || format!("the panel {panel} runs no code; there is nothing to approve");
        let target = if private {
            reviews_target(&self.scheduler, &self.layouts, conn, &space, &panel)
        } else {
            plugin_target(
                &self.panels,
                &self.layouts,
                conn,
                &space,
                &panel,
                nothing_to_approve,
            )
        };
        if let Err((code, message)) = target {
            return refuse(self, code, message);
        }
        let wall = self.wall.now_unix_ms();
        match self
            .scheduler
            .user_approval(&space, &panel, &manifest_hash, wall)
        {
            Err(ApproveRefusal::Changed) => {
                let message = format!(
                    "the execution manifest of panel {panel} changed since it was shown; review it again"
                );
                refuse(self, ErrorCode::ManifestChanged, message)
            }
            Err(ApproveRefusal::NotPluginPanel) => {
                let message = no_manifest_yet(&panel, MANIFEST_STILL_READING);
                refuse(self, ErrorCode::InvalidRequest, message)
            }
            Err(ApproveRefusal::NoManifest(why)) => {
                let message = no_manifest_yet(&panel, &why);
                refuse(self, ErrorCode::InvalidRequest, message)
            }
            Ok(UserApproval::Already) => {
                let answer = DaemonMessage::PanelApproved(PanelApproved {
                    request,
                    space: space.0,
                    panel,
                    manifest_hash,
                });
                self.queue_panel_out(conn, PanelOut::Answer(answer));
            }
            Ok(UserApproval::Record(approval)) => {
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.approvals += 1;
                }
                let trust = Arc::clone(&self.host_trust);
                let done = self.approvals_tx.clone();
                tokio::task::spawn_blocking(move || {
                    let result = trust.record(approval);
                    let _ = done.send(ApprovalDone {
                        conn,
                        request,
                        space,
                        panel,
                        hash: manifest_hash,
                        result: Some(result),
                        private: None,
                        fence: None,
                    });
                });
            }
        }
    }

    /// An approval's write ended: on success the scheduler is told, so the panel runs, and the
    /// client is answered; a failed write approves nothing.
    fn approval_done(&mut self, done: ApprovalDone) {
        let ApprovalDone {
            conn,
            request,
            space,
            panel,
            hash,
            result,
            private,
            fence,
        } = done;
        if private.is_some() {
            // A worker taken back while panel input settles, or one whose approval already
            // ended, answers nothing.
            let Some(state) = self.conns.get_mut(&conn) else {
                return;
            };
            if state.detail.approvals.get(&request).is_none_or(|pending| {
                !pending.worker
                    || fence
                        .as_ref()
                        .is_none_or(|fence| !Arc::ptr_eq(fence, &pending.fence))
            }) {
                return;
            }
            state.detail.approvals.remove(&request);
        }
        if let Some(state) = self.conns.get_mut(&conn) {
            state.approvals = state.approvals.saturating_sub(1);
        }
        if let Some(activation) = private {
            let reply = PanelApproved {
                request,
                space: space.0,
                panel,
                manifest_hash: hash,
            };
            let item = match result {
                Some(Ok(())) => {
                    self.reread_host_trust();
                    PanelOut::DetailApproved { reply, activation }
                }
                other => PanelOut::DetailApprovalFailed {
                    reply,
                    activation,
                    result: other,
                },
            };
            return self.queue_panel_out(conn, item);
        }
        let out = match result {
            Some(Ok(())) => {
                eprintln!(
                    "combined: trust space={} panel={panel} manifest={hash} origin=user",
                    space.0
                );
                self.reread_host_trust();
                PanelOut::Answer(DaemonMessage::PanelApproved(PanelApproved {
                    request,
                    space: space.0,
                    panel,
                    manifest_hash: hash,
                }))
            }
            Some(Err(error)) => PanelOut::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: format!(
                    "couldn't record the approval in trust.json: {error}; nothing was approved"
                ),
                request: Some(request),
                attachment: None,
            }),
            None => return,
        };
        self.queue_panel_out(conn, out);
    }

    fn approve_detail_panel(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: SpaceId,
        panel: String,
        hash: String,
    ) {
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        let activation = match detail_scope(
            &self.terminals,
            &self.layouts,
            conn,
            &space,
            &panel,
            state.detail.active.as_ref(),
            None,
        ) {
            Ok(active) => active.selection.request,
            Err((code, message)) => {
                return self
                    .queue_panel_out(conn, PanelOut::Answer(detail_error(request, code, message)))
            }
        };
        let wall = self.wall.now_unix_ms();
        let approval = self
            .scheduler
            .approve_detail(&space, conn, &panel, &hash, wall);
        match approval {
            Ok(DetailApproval::Already) => self.queue_panel_out(
                conn,
                PanelOut::DetailApproved {
                    reply: PanelApproved {
                        request,
                        space: space.0,
                        panel,
                        manifest_hash: hash,
                    },
                    activation,
                },
            ),
            Ok(approval) => {
                let Some(state) = self.conns.get_mut(&conn) else {
                    return;
                };
                if state.detail.approvals.contains_key(&request) {
                    return self.queue_panel_out(
                        conn,
                        PanelOut::Answer(detail_error(
                            request,
                            ErrorCode::InvalidRequest,
                            "approval request is already in flight",
                        )),
                    );
                }
                state.approvals += 1;
                state.detail.approvals.insert(
                    request,
                    PendingDetailApproval {
                        panel,
                        hash,
                        space: space.clone(),
                        activation,
                        fence: Arc::default(),
                        worker: false,
                        hold_until: self.clock.now().saturating_add(DETAIL_APPROVAL_HOLD_MAX),
                    },
                );
                // Unsettled panel input holds it; the settle loop starts it once input settles.
                if self.detail_input_settled(&space) {
                    self.start_detail_write(conn, request, approval);
                }
            }
            Err(refusal) => self.queue_panel_out(
                conn,
                PanelOut::Answer(detail_approval_refusal(request, &panel, refusal)),
            ),
        }
    }

    /// Starts the trust write of a pending private approval on a worker, which claims it under
    /// the claim lock unless the fence was closed first.
    fn start_detail_write(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        approval: DetailApproval,
    ) {
        let Some(pending) = self
            .conns
            .get_mut(&conn)
            .and_then(|state| state.detail.approvals.get_mut(&request))
        else {
            return;
        };
        pending.worker = true;
        let fence = Arc::clone(&pending.fence);
        let (space, panel, hash) = (
            pending.space.clone(),
            pending.panel.clone(),
            pending.hash.clone(),
        );
        let activation = pending.activation;
        let claim = Arc::clone(&self.detail_approval_claim);
        let trust = Arc::clone(&self.host_trust);
        let done = self.approvals_tx.clone();
        tokio::task::spawn_blocking(move || {
            let entered = {
                let _checking = claim.lock().unwrap();
                fence.claim()
            };
            let result = entered.then(|| match approval {
                DetailApproval::Already => Ok(()),
                DetailApproval::Space(approval) => trust.record(approval),
                DetailApproval::EverySpace(approval) => trust.record_popup(approval),
            });
            let _ = done.send(ApprovalDone {
                conn,
                request,
                space,
                panel,
                hash,
                result,
                private: Some(activation),
                fence: Some(fence),
            });
        });
    }

    /// The space's panel input is settled: the panel lane is idle, no change of the space waits
    /// for it, and the store knows of no change still to be read. Only then can a private
    /// approval's write be claimed, so every known change lands before the recheck that lets it.
    fn detail_input_settled(&self, space: &SpaceId) -> bool {
        // Panel answers place or unplace panels once the lane is idle; until then the layout a
        // recheck reads isn't the one they leave.
        self.panel_lane_idle()
            && self.removals.is_empty()
            && self.client_answers.is_empty()
            && self.client_creates.is_empty()
            && self.panel_answers.is_empty()
            && self.parked_create.is_none()
            && !self
                .panel_deferred
                .iter()
                .any(|item| matches!(item, Deferred::Change(changed, _) | Deferred::Reread(changed) if changed == space))
            && self.panels.input_settled(space)
    }

    /// Takes back each started, unclaimed private approval whose space's panel input is no
    /// longer settled, holding it rather than withdrawing it. The caller holds the claim lock.
    fn hold_unsettled_detail_writes(&mut self) {
        let unsettled: Vec<(ConnectionId, RequestId)> = self
            .conns
            .iter()
            .flat_map(|(conn, state)| {
                state
                    .detail
                    .approvals
                    .iter()
                    .filter(|(_, pending)| {
                        pending.worker && !self.detail_input_settled(&pending.space)
                    })
                    .map(|(request, _)| (*conn, *request))
            })
            .collect();
        for (conn, request) in unsettled {
            let pending = self
                .conns
                .get_mut(&conn)
                .and_then(|state| state.detail.approvals.get_mut(&request))
                .expect("pending approval");
            if pending.fence.take_back() {
                pending.fence = Arc::default();
                pending.worker = false;
            }
        }
    }

    /// Settles every held private approval: one withdrawn meanwhile, or held past
    /// [`DETAIL_APPROVAL_HOLD_MAX`], fails; one whose space's input settled and whose manifest
    /// is still exposed is started; the rest stay held. The caller holds the claim lock.
    fn settle_held_detail_approvals(&mut self) {
        let held = |state: &ConnState| {
            state
                .detail
                .approvals
                .values()
                .any(|pending| !pending.worker)
        };
        if !self.conns.values().any(held) {
            return;
        }
        let wall = self.wall.now_unix_ms();
        self.recheck_detail_approvals(wall);
        let now = self.clock.now();
        let waiting: Vec<(ConnectionId, RequestId)> = self
            .conns
            .iter()
            .flat_map(|(conn, state)| {
                state
                    .detail
                    .approvals
                    .iter()
                    .filter(|(_, pending)| !pending.worker)
                    .map(|(request, _)| (*conn, *request))
            })
            .collect();
        for (conn, request) in waiting {
            // An answer queued for an earlier one can disconnect its owner.
            let Some(pending) = self
                .conns
                .get(&conn)
                .and_then(|state| state.detail.approvals.get(&request))
            else {
                continue;
            };
            let overdue = now >= pending.hold_until;
            if !pending.fence.revoked() && !overdue && !self.detail_input_settled(&pending.space) {
                continue;
            }
            let decision = if pending.fence.revoked() || overdue {
                Err(())
            } else {
                self.scheduler
                    .approve_detail(&pending.space, conn, &pending.panel, &pending.hash, wall)
                    .map_err(|_| ())
            };
            let already = match decision {
                Ok(DetailApproval::Already) => true,
                Ok(approval) => {
                    self.start_detail_write(conn, request, approval);
                    continue;
                }
                Err(()) => false,
            };
            let Some(state) = self.conns.get_mut(&conn) else {
                continue;
            };
            let Some(pending) = state.detail.approvals.remove(&request) else {
                continue;
            };
            state.approvals = state.approvals.saturating_sub(1);
            let reply = PanelApproved {
                request,
                space: pending.space.0,
                panel: pending.panel,
                manifest_hash: pending.hash,
            };
            let activation = pending.activation;
            let item = if already {
                PanelOut::DetailApproved { reply, activation }
            } else {
                PanelOut::DetailApprovalFailed {
                    reply,
                    activation,
                    result: None,
                }
            };
            self.queue_panel_out(conn, item);
        }
    }

    /// Takes back every started private write no worker has claimed. The caller holds the
    /// claim lock.
    fn take_back_started_writes(&mut self) {
        for state in self.conns.values_mut() {
            for pending in state.detail.approvals.values_mut() {
                if pending.worker && pending.fence.take_back() {
                    pending.fence = Arc::default();
                    pending.worker = false;
                }
            }
        }
    }

    /// Runs [`Server::settle_held_detail_approvals`] under the claim lock, when any is held.
    fn drive_detail_approvals(&mut self) {
        if self.conns.values().all(|state| {
            state
                .detail
                .approvals
                .values()
                .all(|pending| pending.worker)
        }) {
            return;
        }
        let claim = Arc::clone(&self.detail_approval_claim);
        let _checking = claim.lock().unwrap();
        self.settle_held_detail_approvals();
    }

    /// Runs a client's `close_panel` or `pin_panel` now when the panel lane is idle and no create is
    /// parked, and otherwise once it is, so the store is never changed while lane work runs.
    ///
    /// A connection may hold `watch_answer_limit` panel replies at once, counting those unread, those
    /// of calls whose file work is running and those of calls still waiting. A call past that
    /// disconnects it before anything is queued, and what it had waiting is dropped unrun.
    fn client_panel_call(&mut self, call: ClientPanelCall) {
        if self.client_replies_held(call.conn) >= self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} has more than {} panel replies unread or waiting; disconnecting",
                call.conn.0, self.options.watch_answer_limit
            );
            self.driver
                .core_mut()
                .disconnect(call.conn, self.clock.now());
            self.remove(call.conn);
            return;
        }
        if let Some(why) = panel_folder_refusal(&call.panel) {
            let error = ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: format!("the panel ID isn't valid: {why}"),
                request: Some(call.request),
                attachment: None,
            };
            self.queue_panel_out(call.conn, PanelOut::Error(error));
            return;
        }
        if self.panel_lane_idle() && self.parked_create.is_none() {
            self.run_client_panel_call(call);
        } else {
            self.panel_deferred.push_back(Deferred::Client(call));
        }
    }

    /// The panel replies `conn` is owed or has left unread.
    fn client_replies_held(&self, conn: ConnectionId) -> usize {
        let unread = self.conns.get(&conn).map_or(0, |state| {
            panel_replies(state)
                + state.selection_out.len()
                + state.approvals
                + state.saves
                + usize::from(state.listing)
                + state.file_lookups
        });
        let waiting = self
            .panel_deferred
            .iter()
            .filter(|item| match item {
                Deferred::Client(call) => call.conn == conn,
                Deferred::ClientCreate(call) => call.conn() == conn,
                Deferred::LookedUp(done) => done.conn() == Some(conn),
                _ => false,
            })
            .count();
        let running = self
            .client_answers
            .iter()
            .filter(|answer| answer.call.conn == conn)
            .count()
            + self
                .client_creates
                .iter()
                .filter(|answer| answer.conn == conn)
                .count();
        unread
            + waiting
            + running
            + self.file_bases_held(conn)
            + self.snippets_held(conn)
            + self.worktree_calls_held(conn)
    }

    fn run_client_panel_call(&mut self, call: ClientPanelCall) {
        let now = self.clock.now();
        if let ClientPanelKind::ShowWorktree { .. } = &call.kind {
            // It may have waited here while its window went to another space.
            let allowed = self.worktrees_allowed(call.conn, &call.space, Some(&call.panel));
            if let Err((code, why)) = allowed {
                return self.refuse_request(call.conn, call.request, code, why);
            }
        }
        self.begin_selection_changes();
        let refused = match &call.kind {
            ClientPanelKind::ShowWorktree { worktree } => {
                let wall_ms = self.wall.now_unix_ms();
                let worktree = worktree.as_deref();
                let ids = self.driver.core_mut();
                self.panels
                    .show_worktree(&call.space, &call.panel, worktree, wall_ms, ids)
                    .err()
            }
            &ClientPanelKind::Close { revision } => {
                let result = self
                    .panels
                    .close_at_revision(&call.space, &call.panel, revision, now);
                if result.is_ok() {
                    self.removals.push((call.space.clone(), call.panel.clone()));
                }
                result.err()
            }
            ClientPanelKind::Pin => self.panels.pin(&call.space, &call.panel, now).err(),
            ClientPanelKind::Reopen { .. } => {
                self.panels.reopen(&call.space, &call.panel, now).err()
            }
        };
        self.client_answers.push(ClientAnswer { call, refused });
        self.accept_selection_changes();
        self.pump_panels();
    }

    /// Records what the connection drew. It is never answered, not even with an error.
    fn report_render(&mut self, conn: ConnectionId, report: ReportRender) {
        let space = SpaceId(report.space);
        // A plugin panel's revision doesn't name the result drawn, and a plugin panel appends no
        // `panel.*` event: a report naming one is ignored.
        if self.panels.is_plugin_panel(&space, &report.panel) {
            return;
        }
        let current = match self.panels.get(&space, &report.panel) {
            Ok((view, _)) if view.state != PanelState::Removed => view.revision,
            _ => return,
        };
        let render = ClientRender {
            revision: report.revision,
            status: report.status,
            error: report.error,
        };
        let outcome = self
            .render
            .record_outcome(conn, &space, &report.panel, render, current);
        if let RenderRecorded::Changed(kept) = outcome {
            let (panel, revision, connection) = (report.panel, kept.revision, conn.0);
            let event = match kept.status {
                RenderStatus::Rendered => BuiltIn::PanelRendered {
                    panel,
                    revision,
                    connection,
                },
                RenderStatus::RenderFailed => BuiltIn::PanelRenderFailed {
                    panel,
                    revision,
                    error: kept.error,
                    connection,
                },
            };
            self.publish(vec![BuiltInNote { space, event }]);
        }
    }

    /// The times a bus append is stamped with.
    fn append_time(&self) -> AppendTime {
        AppendTime {
            now: self.clock.now(),
            time_ms: self.wall.now_unix_ms(),
        }
    }

    /// Appends the built-in events core derived, each to its own space.
    /// Tells the scheduler which spaces are in use: listed, watched by a client (its layout and
    /// panels), the space of an open MCP channel and the folder a stamped call of it acted in,
    /// the space of an event subscription, or the space an open event stream was opened in
    /// (which it keeps when its channel follows its terminal elsewhere). Every other space's
    /// interval and event-triggered runs wait until it is used again. Returns whether a space's
    /// watch was resumed, so there is work to start in this pass.
    fn mark_active_spaces(&mut self) -> bool {
        let mut active: BTreeSet<SpaceId> = self.terminals.space_ids().into_iter().collect();
        active.extend(self.layouts.watched_spaces().cloned());
        active.extend(
            self.conns
                .values()
                .filter_map(|state| state.mcp.as_ref())
                .map(McpLink::space),
        );
        active.extend(
            self.conns
                .values()
                .filter_map(|state| state.mcp.as_ref())
                .filter_map(McpLink::visited),
        );
        active.extend(self.delivery.subscribed_spaces().cloned());
        active.extend(self.event_streams.spaces());
        self.scheduler.set_active(&active);
        self.pause_unused_watches(active)
    }

    /// Stops the watches of the spaces unused for [`WATCH_GRACE`](crate::core::WATCH_GRACE), and
    /// watches again the ones used again; returns whether there were any. A channel's folder
    /// counts as used here, though not for the runs: its first stamped call must find the
    /// folder's panels as they are.
    ///
    /// A space whose watch is being set up isn't paused: it would count as watched once that
    /// ended, though the stop came after.
    fn pause_unused_watches(&mut self, mut used: BTreeSet<SpaceId>) -> bool {
        used.extend(
            self.conns
                .values()
                .flat_map(|state| state.app_urls.spaces())
                .cloned(),
        );
        used.extend(
            self.conns
                .values()
                .filter_map(|state| state.mcp.as_ref())
                .filter_map(McpLink::folder)
                .cloned(),
        );
        let rested = self.watch_pause.paused().clone();
        let changes = self.watch_pause.update(
            self.ever_watched.iter().chain(self.unwatched.keys()),
            &used,
            |space| {
                self.setup_work.as_ref().map(SetupWork::space) != Some(space)
                    && !self.setup_queue.iter().any(|work| work.space() == space)
            },
            self.unused_clock.now(),
        );
        for space in changes.pause {
            self.ever_watched.remove(&space);
            self.unwatched.remove(&space);
            self.queue_setup(SetupWork::Unwatch(space));
        }
        let resumed = !changes.resume.is_empty();
        for space in changes.resume {
            // The reads are asked for before anything that uses the space is answered. The
            // files are read again once the watch is in place (`apply_watch_setup`), so an edit
            // that lands between a read and the watch is seen too.
            for file in [
                SpaceFile::Settings.path(),
                SpaceFile::Lock.path(),
                LAYOUT_FILE,
            ] {
                self.file_changed(FileChange {
                    space: space.clone(),
                    path: file.to_string(),
                });
            }
            self.change_panels(Deferred::Reread(space.clone()));
            self.queue_watch(space);
        }
        // A resting space follows no files, and one that is back follows its panels' again: each
        // file is then read once, so an edit made meanwhile shows.
        let turned: Vec<SpaceId> = rested
            .symmetric_difference(self.watch_pause.paused())
            .cloned()
            .collect();
        for space in turned {
            self.tell_followed(&space);
        }
        self.start_watch_setup();
        resumed
    }

    /// Moves each MCP channel opened for a verified terminal to the space its terminal is listed
    /// in now, so its next panel and event calls go there.
    fn follow_mcp_terminals(&mut self) {
        let moves: Vec<_> = self
            .conns
            .iter()
            .filter_map(|(&conn, state)| {
                if state.closing {
                    return None;
                }
                let space = state
                    .mcp
                    .as_ref()?
                    .next_space(|term| self.terminals.space_of_terminal(term))?;
                Some((conn, space))
            })
            .collect();
        for (conn, space) in moves {
            self.ensure_mcp_space(&space);
            if let Some(link) = self.conns.get(&conn).and_then(|state| state.mcp.as_ref()) {
                link.move_to(space);
            }
        }
    }

    fn ensure_mcp_space(&mut self, space: &SpaceId) {
        self.scheduler.add_space(space);
        if space.0.starts_with('/')
            && !self.ever_watched.contains(space)
            && !self.unwatched.contains_key(space)
        {
            self.queue_watch(space.clone());
        }
    }

    /// Tells each old space's bus that a still-listed terminal left it for another space.
    fn publish_departures(&mut self, departures: Vec<Departure>) {
        let at = self.append_time();
        for Departure { space, terminal } in departures {
            self.bus.terminal_left(&space, &terminal, at);
        }
    }

    fn publish(&mut self, notes: Vec<BuiltInNote>) {
        let at = self.append_time();
        for note in notes {
            self.bus.publish(note, at, self.driver.core_mut());
        }
    }

    /// Arms the event timer for the earliest pending `agent.status` that is owed.
    fn arm_event_flush(&mut self, now: Millis) {
        match self.bus.next_deadline(now) {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.event_timer.as_mut().reset(deadline);
                self.event_armed = true;
            }
            None => self.event_armed = false,
        }
    }

    /// Queues an MCP reply for `conn`, and disconnects it when it has left more than
    /// `watch_answer_limit` of them unread.
    fn queue_mcp_out(&mut self, conn: ConnectionId, message: DaemonMessage) {
        let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) else {
            return;
        };
        state.mcp_out.push_back(message);
        if state.mcp_out.len() > self.options.watch_answer_limit {
            eprintln!(
                "combined: connection {} left more than {} MCP replies unread; disconnecting",
                conn.0, self.options.watch_answer_limit
            );
            self.driver.core_mut().disconnect(conn, self.clock.now());
            self.remove(conn);
        }
    }

    /// Forgets the connection and closes its socket, which ends both its threads. It does
    /// nothing for a connection already removed.
    fn remove(&mut self, conn: ConnectionId) {
        self.retire_selection(conn);
        self.layouts.unwatch(conn, self.clock.now());
        self.spawns.disconnect(conn);
        self.terminal_actions.disconnect(conn);
        self.image_paste_disconnect(conn);
        self.delivery.end_channel(conn);
        self.end_event_streams(conn);
        self.page_drives_disconnect(conn);
        self.render.disconnect(conn);
        self.panel_deferred.retain(|item| match item {
            Deferred::Client(call) => call.conn != conn,
            Deferred::ClientCreate(call) => call.conn() != conn,
            Deferred::LookedUp(done) => done.conn() != Some(conn),
            _ => true,
        });
        self.client_answers
            .retain(|answer| answer.call.conn != conn);
        if let Some(state) = self.conns.remove(&conn) {
            state.management.wire.open.store(false, Ordering::SeqCst);
            self.stats.removed();
            let _ = state.socket.shutdown(Shutdown::Both);
            if state.mcp.is_some() {
                if state.mcp_ended {
                    self.release_mcp_slot();
                } else {
                    self.mcp_lingering.insert(conn);
                }
            }
        }
    }

    fn release_mcp_slot(&mut self) {
        self.mcp_slots = self.mcp_slots.saturating_sub(1);
        self.stats.mcp_ended();
    }

    fn close_all(&mut self) {
        let all: Vec<ConnectionId> = self.conns.keys().copied().collect();
        for conn in all {
            self.remove(conn);
        }
    }

    fn arm(&mut self, at: Millis) {
        let deadline = Instant::from_std(self.clock.instant_at(at));
        self.flush_timer.as_mut().reset(deadline);
        self.flush_armed = true;
    }

    /// The host's settings as the loaders run with them: the last good ones while the file is
    /// invalid. `None` for a server without them.
    fn host_settings(&self) -> Option<Arc<HostSettings>> {
        self.stream_host
            .as_ref()
            .map(|host| host.settings().settings)
    }

    fn has_pending(&self, now: Millis) -> bool {
        let core = self.driver.core();
        self.conns.iter().any(|(conn, state)| {
            let reader = DetailReader {
                terminals: &self.terminals,
                layouts: &self.layouts,
                scheduler: &self.scheduler,
                conn: *conn,
                epoch: state.detail.epoch,
                watch_generation: state.watch_generation,
                active: state.detail.active.as_ref(),
            };
            core.has_output(*conn)
                || !state.answers.is_empty()
                || state.stale
                || self.tracker.owed(state)
                || self.questions.owed(state)
                || self.status_due(state, now)
                || !state.layout_out.is_empty()
                || state.layout_stale
                || !state.spawn_out.is_empty()
                || !state.terminal_out.is_empty()
                || !state.management.replies.is_empty()
                || !state.panel_out.is_empty()
                || (!state.threads_out.is_empty() && state.watch_unanswered.is_none())
                || !state.selection_out.is_empty()
                || state.detail.retired.is_some()
                || state.detail.active.as_ref().is_some_and(|active| {
                    self.scheduler.detail_views(
                        &SpaceId(active.selection.space.clone()),
                        *conn,
                        &active.handles,
                        self.host_settings().as_deref(),
                    ).is_some_and(|views| views != active.sent.views)
                })
                || reviews_owed(
                    &self.scheduler,
                    &self.layouts,
                    self.host_settings().as_deref(),
                    *conn,
                    state,
                )
                .is_some()
                || state.page_asks_due
                || state.detail.pages.iter().any(|ask| ask.answer(reader).is_some())
                || state.detail.kinds.iter().any(|ask| {
                    !matches!(ask.definition(reader), Err(SelectionReadRefusal::NotReady))
                })
                // A queue of fenced pulls alone must not arm another flush. The turn that
                // settles or invalidates their authority checks the queue again.
                || state.result_out.iter().any(|ask| {
                    ask.private.is_none()
                        || !matches!(ask.private_result(reader), PrivateResult::Waiting)
                })
                || (state.panels_stale && state.watch_unanswered.is_none())
                || (state.plugins_stale && state.watch_unanswered.is_none())
                || !state.mcp_out.is_empty()
                || !state.pages_changed.is_empty()
                || state.page_reads.front().is_some_and(PageRead::ready)
                || state.page_data.ready()
                || (state.app_urls.owes_lists() && state.watch_unanswered.is_none())
                || state.app_urls.owes_streams(now)
                || Self::events_list_changed(state, &self.scheduler).is_some()
                || (!state.stream_appends.is_empty() && state.watch_unanswered.is_none())
                || (state.data_queue.due(now) && state.watch_unanswered.is_none())
                || (!state.closing && self.event_streams.pending(*conn, &self.bus, now))
        })
    }

    /// Whether `state` owes a status-only `terminals` push that may go out at `now`.
    fn status_due(&self, state: &ConnState, now: Millis) -> bool {
        state.status_stale
            && status_push(state.terminals_sent, self.options.status_push_interval, now)
                == StatusPush::Now
    }

    /// Arms the status timer for the earliest status-only push that is owed but not yet due.
    fn arm_status_push(&mut self, now: Millis) {
        let earliest = self
            .conns
            .values()
            .filter(|state| {
                state.status_stale && !state.stale && state.answers.is_empty() && !state.closing
            })
            .filter_map(|state| {
                match status_push(state.terminals_sent, self.options.status_push_interval, now) {
                    StatusPush::At(at) => Some(at),
                    StatusPush::Now => None,
                }
            })
            .min();
        match earliest {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.status_timer.as_mut().reset(deadline);
                self.status_armed = true;
            }
            None => self.status_armed = false,
        }
    }

    /// What the file store answered when asked to watch `space`. A refusal is remembered and
    /// retried every `watch_retry`, and logged when it starts or its text changes, not on every
    /// retry. The space's first watch, and one that recovers, read its settings and lock again:
    /// their first reads don't wait for the watch, and an edit made before it raised no event.
    /// A later watch of a space already watched reads neither, so it holds no run of the space.
    fn watched(&mut self, space: &SpaceId, result: Result<(), StoreError>) {
        match result {
            Ok(()) => {
                let first = self.ever_watched.insert(space.clone());
                let recovered = self.unwatched.remove(space).is_some();
                if first || recovered {
                    self.read_space_files(space);
                }
                if recovered {
                    eprintln!("combined: watching {} again", space.0);
                    // Edits made while it wasn't watched were never reported.
                    self.layouts.apply_change(space);
                    self.panel_change(space.clone(), PANELS_DIR.to_string());
                }
            }
            Err(error) => {
                let detail = error.to_string();
                if self.unwatched.get(space) != Some(&detail) {
                    eprintln!(
                        "combined: cannot watch {}, so edits made outside Combine to its layout and panels are not seen until it can be: {detail}",
                        space.0
                    );
                    self.unwatched.insert(space.clone(), detail);
                }
            }
        }
    }

    /// Queues a watch setup for every space the file store could not watch.
    fn retry_watches(&mut self) {
        let spaces: Vec<SpaceId> = self.unwatched.keys().cloned().collect();
        for space in spaces {
            self.queue_watch(space);
        }
    }

    /// Queues a watch setup for `space`, unless one is running or queued for it already.
    fn queue_watch(&mut self, space: SpaceId) {
        self.queue_setup(SetupWork::Watch(space));
    }

    /// Queues `work`, unless the last item running or queued for its space asks the same.
    fn queue_setup(&mut self, work: SetupWork) {
        let last = self
            .setup_queue
            .iter()
            .rev()
            .chain(&self.setup_work)
            .find(|queued| queued.space() == work.space());
        if last != Some(&work) {
            self.setup_queue.push_back(work);
        }
    }

    /// Moves `space`'s queued setups to the front, in the order asked: the panel lane waits for
    /// its watch, and a stop asked before it still comes first.
    fn setups_first(&mut self, space: &SpaceId) {
        let (mut first, rest): (VecDeque<_>, VecDeque<_>) = std::mem::take(&mut self.setup_queue)
            .into_iter()
            .partition(|work| work.space() == space);
        first.extend(rest);
        self.setup_queue = first;
    }

    /// Starts the next queued watch setup or stop if none is running. They run one at a time on
    /// a thread of their own, so a slow one holds neither the loop nor the layout lane.
    fn start_watch_setup(&mut self) {
        if self.setup_running.is_some() {
            return;
        }
        if let Some(work) = self.setup_queue.pop_front() {
            self.setup_work = Some(work.clone());
            self.setup_running = Some(self.layout_io.setup(work));
        }
    }

    /// Reports what a watch setup found. A space watched for the first time, or again after a
    /// pause, is read again, since an edit made before the watch was in place raised no event: the
    /// layout and the panels here, and its settings and lock in `watched`. A recovery already
    /// re-reads the layout and the panels, and panels whose first listing waited for this watch
    /// haven't been read yet. A setup for a space that is watched already, as a client's first
    /// `watch_layout` asks for, doesn't list its panels again: the watch has reported their
    /// changes all along.
    fn apply_watch_setup(&mut self, setup: WatchSetup) {
        let unlisted = self.panel_watch.as_ref() == Some(&setup.space);
        if unlisted {
            self.panel_watch = None;
        }
        let ok = setup.result.is_ok();
        let first = !self.ever_watched.contains(&setup.space);
        let recovered = ok && self.unwatched.contains_key(&setup.space);
        self.watched(&setup.space, setup.result);
        if ok && !recovered {
            self.layouts.apply_change(&setup.space);
            if first && !unlisted {
                self.panel_change(setup.space, PANELS_DIR.to_string());
            }
        }
    }

    /// Reads the space's `settings.json` and `plugins.lock.json` again, as a change event to
    /// each would. A read that finds what the scheduler holds changes nothing a client is shown.
    fn read_space_files(&mut self, space: &SpaceId) {
        self.reread_manifest_inputs(space, &[SpaceFile::Settings, SpaceFile::Lock]);
    }

    /// Takes what the layouts and the spawns asked for. A watch joins the watch-setup queue;
    /// reads, writes and template work join the layout lane's queue, and the next item of each
    /// starts if its thread is idle. A spawn is started and not awaited: its
    /// outcome arrives as `Wake::Spawned`. This is the only place the daemon starts a terminal,
    /// and only a `spawn_terminal` request leads here.
    fn pump_layouts(&mut self) {
        loop {
            let layout_effects = self.layouts.take_effects();
            let spawn_effects = self.spawns.take_effects();
            if layout_effects.is_empty() && spawn_effects.is_empty() {
                break;
            }
            for effect in layout_effects {
                match effect {
                    LayoutEffect::Watch { space } => self.queue_watch(space),
                    LayoutEffect::Read { space } => {
                        self.layout_queue.push_back(LayoutQueued::Read(space));
                    }
                    LayoutEffect::Write { space, .. } => {
                        self.layout_queue.push_back(LayoutQueued::Write(space));
                    }
                }
            }
            for effect in spawn_effects {
                match effect {
                    SpawnEffect::ListPanels { ticket, space } => {
                        self.layout_queue
                            .push_back(LayoutQueued::ListPanels { ticket, space });
                    }
                    SpawnEffect::ReadPanels {
                        ticket,
                        space,
                        panels,
                    } => {
                        self.layout_queue.push_back(LayoutQueued::ReadPanels {
                            ticket,
                            space,
                            panels,
                        });
                    }
                    SpawnEffect::Spawn { ticket, spec } => {
                        let backend = Arc::clone(self.driver.backend());
                        self.spawning
                            .push(Box::pin(async move { (ticket, backend.spawn(spec).await) }));
                    }
                }
            }
        }
        self.start_layout_work();
        self.start_watch_setup();
    }

    /// Starts the next queued item if the lane is idle. A write takes its bytes and the hash its
    /// comparing read expects now, after every earlier outcome has been applied, and is skipped
    /// when the layouts no longer want it. Template work whose connection has gone is skipped
    /// with no file work.
    fn start_layout_work(&mut self) {
        while self.layout_running.is_none() {
            let Some(queued) = self.layout_queue.pop_front() else {
                return;
            };
            let work = match queued {
                LayoutQueued::Read(space) => LayoutWork::Read { space },
                LayoutQueued::Write(space) => {
                    match self.layouts.start_write(&space, self.clock.now()) {
                        Some(start) => LayoutWork::Write {
                            space,
                            bytes: start.bytes,
                            expected: FileMark::from(start.known_hash),
                        },
                        None => continue,
                    }
                }
                LayoutQueued::ListPanels { ticket, space } => {
                    if !self.spawns.is_live(ticket) {
                        continue;
                    }
                    LayoutWork::ListPanels { ticket, space }
                }
                LayoutQueued::ReadPanels {
                    ticket,
                    space,
                    panels,
                } => {
                    if !self.spawns.is_live(ticket) {
                        continue;
                    }
                    LayoutWork::ReadPanels {
                        ticket,
                        space,
                        panels,
                    }
                }
                LayoutQueued::SpaceFile { space, file } => LayoutWork::SpaceFile { space, file },
                LayoutQueued::SaveSetting(job) => LayoutWork::SaveSetting(job),
                LayoutQueued::AppUrls(job) => LayoutWork::AppUrls(job),
            };
            self.layout_running = Some(self.layout_io.start(work));
        }
    }

    /// Reports what the lane found to the layouts or the spawns.
    fn apply_layout_outcome(&mut self, outcome: LayoutOutcome) {
        let now = self.clock.now();
        match outcome {
            LayoutOutcome::Read { space, read } => self.layouts.apply_read(&space, read, now),
            LayoutOutcome::Conflict { space, read } => {
                self.layouts.apply_write_conflict(&space, read, now);
            }
            LayoutOutcome::Written { space, written } => {
                self.layouts.apply_write(&space, written, now);
            }
            LayoutOutcome::Listing { ticket, listing } => {
                self.spawns.apply_listing(ticket, listing);
            }
            LayoutOutcome::Panels { ticket, reads } => self.spawns.apply_panels(ticket, reads),
            LayoutOutcome::SpaceFile { space, file, read } => {
                let wall = self.wall.now_unix_ms();
                self.scheduler
                    .apply_space_file(&space, file, read, now, wall);
            }
            LayoutOutcome::AppUrls {
                job,
                outcome,
                approved,
            } => self.app_url_job_done(job, outcome, approved),
            LayoutOutcome::SettingSaved { job, outcome } => {
                if let Ok(saved) = &outcome {
                    if saved.approved.is_ok() {
                        // This path installs a fresh host trust snapshot as well as the setting.
                        for state in self.conns.values() {
                            state.detail.revoke_approvals();
                        }
                    } else {
                        self.revoke_detail_approvals(&job.space);
                    }
                }
                self.setting_saved_outcome(job, outcome)
            }
        }
    }

    /// Runs the layouts' last flush at shutdown: queued template, space file and setting save work
    /// is dropped,
    /// and the lane's running and queued reads and writes are run dry first, so a write still in
    /// flight doesn't hold its space out of the flush. Then two passes flush the pending ops and
    /// run the lane dry: a write that found an outside edit is rebased by the conflict and
    /// written by the second pass.
    async fn finish_layouts(&mut self) -> Result<(), ServeError> {
        self.layout_queue
            .retain(|queued| matches!(queued, LayoutQueued::Read(_) | LayoutQueued::Write(_)));
        self.drain_layout_lane().await?;
        for _ in 0..2 {
            self.layouts.flush_all(self.clock.now());
            self.drain_layout_lane().await?;
        }
        Ok(())
    }

    /// Awaits the running item, applies its outcome and starts the next, until the lane is
    /// idle. Only reads and writes are queued: watches are dropped and spawns never taken.
    async fn drain_layout_lane(&mut self) -> Result<(), ServeError> {
        loop {
            for effect in self.layouts.take_effects() {
                match effect {
                    LayoutEffect::Read { space } => {
                        self.layout_queue.push_back(LayoutQueued::Read(space));
                    }
                    LayoutEffect::Write { space, .. } => {
                        self.layout_queue.push_back(LayoutQueued::Write(space));
                    }
                    LayoutEffect::Watch { .. } => {}
                }
            }
            self.start_layout_work();
            let Some(running) = self.layout_running.take() else {
                return Ok(());
            };
            let outcome = lane_result(running.await, "the layout file work was cancelled")?;
            self.apply_layout_outcome(outcome);
        }
    }

    /// Queues what the layouts owe their watchers.
    fn queue_layouts(&mut self) {
        for reply in self.layouts.take_replies() {
            self.queue_layout_out(
                reply.conn,
                LayoutOut::Answer(RequestId(reply.request), reply.space),
            );
        }
        for space in self.layouts.take_changed() {
            if let Some(revision) = self.layouts.event_revision(&space) {
                let event = BuiltIn::LayoutChanged {
                    layout_revision: revision.0,
                };
                self.publish(vec![BuiltInNote {
                    space: space.clone(),
                    event,
                }]);
            }
            for conn in self.layouts.subscribers(&space) {
                if let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) {
                    state.layout_stale = true;
                }
            }
        }
    }

    /// Decides an `end_terminal`, `remove_terminal` or `rename_terminal` from what the daemon knows now. The
    /// terminal must be in the list's own record of that space, which is the space the
    /// connection watches.
    fn terminal_action(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: SpaceId,
        terminal: TermId,
        action: TerminalAction,
    ) {
        let in_space = self.terminals.space_of_terminal(&terminal).as_ref() == Some(&space);
        let facts = ActionFacts {
            space_listed: self.terminals.space_listed(&space),
            watched: self.layouts.watched(conn) == Some(&space),
            state: if in_space {
                self.terminals.terminal_state(&terminal)
            } else {
                None
            },
        };
        self.terminal_actions
            .request(conn, request, space, terminal, action, facts);
    }

    /// Starts the backend calls end, remove and rename asked for, not awaited; their outcomes arrive as
    /// `Wake::TerminalAction`. Space management has its own confirmation and backend path.
    fn pump_terminal_actions(&mut self) {
        for effect in self.terminal_actions.take_effects() {
            let backend = Arc::clone(self.driver.backend());
            match effect {
                ActionEffect::Kill { ticket, terminal } => {
                    self.terminal_calls.push(Box::pin(async move {
                        (ticket, backend.kill(&terminal).await)
                    }));
                }
                ActionEffect::Remove { ticket, terminal } => {
                    self.terminal_calls.push(Box::pin(async move {
                        (ticket, backend.remove(&terminal).await)
                    }));
                }
                ActionEffect::Rename {
                    ticket,
                    terminal,
                    name,
                } => {
                    self.terminal_calls.push(Box::pin(async move {
                        (ticket, backend.rename(&terminal, name.as_deref()).await)
                    }));
                }
            }
        }
    }

    /// Whether `conn` is an open MCP channel: held, with a link, and not closing.
    fn channel_open(&self, conn: ConnectionId) -> bool {
        self.conns
            .get(&conn)
            .is_some_and(|state| state.mcp.is_some() && !state.closing)
    }

    /// Runs what event delivery decided, then writes its log lines. Subscriptions whose channel
    /// isn't open end first, whichever path closed it. A send runs beside the loop, one per
    /// terminal, and its outcome returns as `Wake::Delivered`; a cancel aborts the send, which
    /// drops the adapter's connection.
    fn pump_deliveries(&mut self) {
        let conns = &self.conns;
        self.delivery.keep_channels(|conn| {
            conns
                .get(&conn)
                .is_some_and(|state| state.mcp.is_some() && !state.closing)
        });
        let at = self.append_time();
        self.delivery.pump(&self.bus, &self.terminals, at);
        for effect in self.delivery.take_effects() {
            match effect {
                DeliveryEffect::Send { ticket, to, text } => self.start_delivery(ticket, to, text),
                DeliveryEffect::Cancel { ticket } => {
                    if let Some(abort) = self.send_aborts.remove(&ticket) {
                        abort.abort();
                    }
                }
            }
        }
        for report in self.delivery.take_reports() {
            self.audit.record(&report.line());
        }
    }

    /// Tells the scheduler of the plugin panels that changed, runs what it asked for and arms
    /// its timer. A space file read joins the layout lane, a loader run starts beside the loop
    /// and returns as `Wake::RunDone`, and an agent's approval is written on a blocking thread.
    fn pump_scheduler(&mut self) {
        let mut landed = Vec::new();
        let panels = &self.panels;
        self.pending_creates.retain(|(space, id), pending| {
            match panels.create_landing(space, id, pending.revision) {
                CreateLanding::Writing => true,
                CreateLanding::Landed => {
                    landed.push((space.clone(), id.clone(), pending.clone()));
                    false
                }
                CreateLanding::Lost => false,
            }
        });
        for (space, _, _) in &landed {
            self.scheduler_dirty.insert(space.clone());
        }
        for space in std::mem::take(&mut self.scheduler_dirty) {
            let panels = self.panels.plugin_panels(&space);
            self.scheduler
                .set_panels(&space, panels, self.clock.now(), self.wall.now_unix_ms());
        }
        // An agent's create approves only the panel its own write made, at the revision it
        // accepted and with the plugin it resolved; a create that gave way approves nothing.
        for (space, id, pending) in landed {
            if let Some(hash) = &pending.agent_plugin_hash {
                self.scheduler.mark_agent_created(
                    &space,
                    &id,
                    pending.revision,
                    hash,
                    self.clock.now(),
                    self.wall.now_unix_ms(),
                );
            }
            if let Some(hash) = &pending.user_plugin_hash {
                self.scheduler.mark_user_created(
                    &space,
                    &id,
                    pending.revision,
                    hash,
                    self.clock.now(),
                    self.wall.now_unix_ms(),
                );
            }
        }
        self.accept_selection_changes();
        self.release_selection_changes();
        self.reconcile_detail_modals();
        let now = self.clock.now();
        with_scheduled_publication(
            &mut self.scheduler,
            &mut self.bus,
            self.driver.core_mut(),
            &mut self.ids,
            self.wall.now_unix_ms(),
            |scheduler, publication| scheduler.release_detail_work(now, publication),
        );
        self.admit_detail_pages(now);
        let effects = withdraw_first(self.scheduler.drain_effects(), &mut self.run_fences);
        for effect in effects {
            match effect {
                SchedulerEffect::ReadSpaceFile { space, file } => {
                    self.layout_queue
                        .push_back(LayoutQueued::SpaceFile { space, file });
                    self.start_layout_work();
                }
                SchedulerEffect::Run(order) => {
                    let engine = Arc::clone(&self.loader_engine);
                    let wall = Arc::clone(&self.wall);
                    let dispatched_ms = wall.now_unix_ms();
                    let done = self.runs_tx.clone();
                    let fence = fence_for(&mut self.run_fences, order.ticket);
                    let emit = self.loader_emit_tx.clone();
                    let events = loader_events(
                        &self.bus,
                        &order.space,
                        &order.declared,
                        order.recent_through,
                        order.trigger.as_deref(),
                    );
                    tokio::spawn(async move {
                        let _ = done.send(
                            run_order(
                                &*engine,
                                &*wall,
                                dispatched_ms,
                                order,
                                events,
                                fence,
                                Some(emit),
                            )
                            .await,
                        );
                    });
                }
                SchedulerEffect::Project(order) => {
                    let input = select(&self.bus, &order.space, &order.patterns, order.keep);
                    let wall = Arc::clone(&self.wall);
                    let done = self.projections_tx.clone();
                    tokio::task::spawn_blocking(move || {
                        let _ = done.send(project(&*wall, order, input));
                    });
                }
                SchedulerEffect::ReadChanges(order) => self.read_changes(order),
                SchedulerEffect::Cancel(ticket) => cancel_fence(&self.run_fences, ticket),
                SchedulerEffect::RecordApproval(approval) => {
                    let trust = Arc::clone(&self.host_trust);
                    tokio::task::spawn_blocking(move || {
                        let (space, panel, hash, origin) = (
                            approval.space.clone(),
                            approval.panel.clone(),
                            approval.hash.clone(),
                            approval.origin.as_str(),
                        );
                        match trust.record(approval) {
                            Ok(()) => eprintln!(
                                "combined: trust space={space:?} panel={panel:?} manifest={hash} origin={origin}"
                            ),
                            Err(error) => eprintln!(
                                "combined: couldn't record the approval of panel {panel:?} in trust.json ({error}); it lasts until the daemon stops"
                            ),
                        }
                    });
                }
                SchedulerEffect::Log(text) => eprintln!("combined: {text}"),
            }
        }
        // A space whose announcements changed is pushed its panels: only a change in what a
        // client is shown, never a clock.
        for space in self.scheduler.take_wire_changes() {
            self.mark_announced(&space);
            self.mark_page_asks(&space);
        }
        for space in self.scheduler.take_page_ends() {
            self.mark_page_asks(&space);
        }
        for space in self.scheduler.take_listing_changes() {
            self.mark_plugin_watchers(&space);
        }
        match self.scheduler.next_deadline() {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.scheduler_timer.as_mut().reset(deadline);
                self.scheduler_armed = true;
            }
            None => self.scheduler_armed = false,
        }
    }

    /// Queues the replies the end and remove requests owe.
    fn queue_terminal_action_replies(&mut self) {
        for (conn, message) in self.terminal_actions.take_replies() {
            self.queue_terminal_out(conn, message);
        }
    }

    /// Queues the replies the spawns owe.
    fn queue_spawn_replies(&mut self) {
        for (conn, message) in self.spawns.take_replies() {
            self.queue_spawn_out(conn, message);
        }
    }

    /// Arms the layout timer for the earliest write due.
    fn arm_layouts(&mut self) {
        match self.layouts.next_deadline() {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.layout_timer.as_mut().reset(deadline);
                self.layout_armed = true;
            }
            None => self.layout_armed = false,
        }
    }

    /// Adds every space the terminal list names to the panels. Spaces are never dropped.
    fn add_terminal_spaces(&mut self, now: Millis) {
        for space in self.terminals.space_ids() {
            self.panels.add_space(&space, now);
            self.scheduler.add_space(&space);
        }
    }

    fn loader_emit(&mut self, intent: LoaderEmitIntent) {
        use LoaderEmitError::*;
        let result = (|| {
            if !intent.advance(EMIT_PENDING, EMIT_CLAIMED, || {
                self.loader_emit_tx.expired(&intent, false)
            }) {
                return Err(StaleRun);
            }
            let at = self.append_time();
            let panel_time = at.now;
            #[cfg(feature = "test-support")]
            let panel_time = self
                .loader_emit_tx
                .probe
                .as_ref()
                .and_then(|probe| probe.panel_time())
                .unwrap_or(panel_time);
            let emission =
                self.scheduler
                    .authorize_loader_event(intent.ticket, &intent.topic, panel_time)?;
            let event = CheckedPluginEvent::check(
                &emission.declaration,
                &intent.payload,
                self.bus.limits(),
            )
            .map_err(|_| InvalidPayload)?;
            let cause = emission
                .parent
                .as_ref()
                .map(|parent| {
                    EventCause::from_parent(parent.cause.as_ref(), parent.cursor.seq, &parent.topic)
                        .map_err(|_| {
                            self.scheduler.log_event_loop_drop(
                                &emission.space,
                                &intent.topic,
                                parent,
                            );
                            LoopLimit
                        })
                })
                .transpose()?;
            let append = self
                .bus
                .prepare_plugin(
                    &emission.space,
                    event,
                    EventAttribution {
                        source: EventSource::Loader {
                            panel: emission.panel,
                        },
                        provenance: Provenance::Automatic,
                        cause,
                    },
                    at,
                    self.driver.core_mut(),
                )
                .map_err(|_| RateLimited)?;
            // Preparation leaves the ring untouched. The final fence races the worker's
            // abandonment and samples the deadline immediately before the append.
            if !intent.advance(EMIT_CLAIMED, EMIT_COMMITTING, || {
                self.loader_emit_tx.expired(&intent, true)
            }) {
                return Err(StaleRun);
            }
            Ok(append.commit())
        })();
        // The loop owns admission, not delivery of the receipt. A committed append stands.
        #[cfg(feature = "test-support")]
        if result.is_ok()
            && self
                .loader_emit_tx
                .probe
                .as_ref()
                .is_some_and(|probe| !probe.deliver_receipt())
        {
            return;
        }
        let _ = intent.reply.send(result);
    }

    fn loader_mailbox_ready(&mut self) -> bool {
        #[cfg(feature = "test-support")]
        if let Some(probe) = &self.loader_emit_tx.probe {
            match probe.mailbox() {
                LoaderMailbox::Read => {}
                LoaderMailbox::Hold => return false,
                LoaderMailbox::Close => drop(self.loader_emits.take()),
            }
        }
        self.loader_emits.is_some()
    }

    fn emit_event(
        &mut self,
        channel: Option<ConnectionId>,
        space: &SpaceId,
        topic: &str,
        payload: &str,
        source: CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        // Don't consult request cancellation here. A started tool still executes;
        // only a closed channel loses authority to append.
        if channel.is_some_and(|conn| !self.channel_open(conn)) {
            return Err(PanelApiError::Stopped);
        }
        let at = self.append_time();
        let result = (|| {
            let declaration = if channel.is_some() && topic.starts_with("plugin/") {
                let declaration = self
                    .scheduler
                    .plugin_events(space)
                    .and_then(|topics| topics.declarations.get(topic))
                    .ok_or(EmitRefusal::Topic(TopicRefusal::Unknown))?;
                if !declaration.emitters.contains(&EventEmitter::Agent) {
                    return Err(EmitRefusal::PluginEmitterForbidden);
                }
                if self.scheduler.plugin_events_loading(space) {
                    return Err(EmitRefusal::SpaceLoading);
                }
                Some(declaration)
            } else {
                check_emit(topic, payload, self.bus.limits())?;
                None
            };
            if let Some(conn) = channel {
                let link = self
                    .conns
                    .get_mut(&conn)
                    .and_then(|state| state.mcp.as_mut())
                    .expect("live channel checked this turn");
                if !link.emit_bucket.take(at.now) {
                    return Err(EmitRefusal::ChannelRateLimited);
                }
            }
            if let Some(declaration) = declaration {
                let event = CheckedPluginEvent::check(declaration, payload, self.bus.limits())?;
                let CallSource { terminal, session } = source;
                let append = self.bus.prepare_plugin(
                    space,
                    event,
                    EventAttribution {
                        source: EventSource::Agent { terminal },
                        provenance: Provenance::Agent,
                        cause: None,
                    },
                    at,
                    self.driver.core_mut(),
                )?;
                return Ok(append.with_session(session).commit());
            }
            self.sync_scheduler_space(space);
            self.scheduler
                .check_payload(space, topic, payload)
                .map_err(|rejection| EmitRefusal::Rejected(Box::new(rejection)))?;
            self.bus
                .emit_from(space, topic, payload, source, at, self.driver.core_mut())
        })();
        Ok(result)
    }

    /// Runs one call of the panel API. A new space's listing and first reads are applied before
    /// a create runs, so the first create in a space doesn't find it loading: a create that has
    /// to wait for them is parked. The answer waits in `panel_answers` until the lane is idle.
    /// A call is only taken while the lane is idle.
    fn panel_call(&mut self, call: PanelCall) {
        let now = self.clock.now();
        let mutating = matches!(
            &call,
            PanelCall::Create { .. }
                | PanelCall::Update { .. }
                | PanelCall::Remove { .. }
                | PanelCall::Close { .. }
                | PanelCall::Pin { .. }
        );
        if mutating {
            self.begin_selection_changes();
        }
        let answer = match call {
            PanelCall::Create {
                space,
                create,
                needs_placement,
                creator,
                reply,
            } => {
                self.panels.add_space(&space, now);
                self.scheduler.add_space(&space);
                self.pump_panels();
                if !self.panel_lane_idle() {
                    self.parked_create = Some(PanelCall::Create {
                        space,
                        create,
                        needs_placement,
                        creator,
                        reply,
                    });
                    return;
                }
                let call = PanelCall::Create {
                    space,
                    create,
                    needs_placement,
                    creator,
                    reply,
                };
                let Some(TurnedCreate::Agent(PanelCall::Create {
                    space,
                    create,
                    needs_placement,
                    creator,
                    reply,
                })) = self.past_file_lookup(TurnedCreate::Agent(call), &[])
                else {
                    return;
                };
                self.create_panel(space, create, needs_placement, creator, reply)
            }
            PanelCall::Respond { space, args, reply } => {
                PanelAnswer::Responded(reply, Ok(self.answer_requests(space, args)))
            }
            PanelCall::Tracker {
                space,
                by,
                call,
                reply,
            } => {
                drop(reply.send(Ok(self.call_tracker(&space, by, call))));
                return;
            }
            PanelCall::TrackerList { space, by, reply } => {
                drop(reply.send(Ok(self.list_items(&space, by))));
                return;
            }
            PanelCall::Update {
                space,
                id,
                update,
                hosts,
                reply,
            } => {
                let wall_ms = self.wall.now_unix_ms();
                let before = self.panel_revision(&space, &id);
                let result = self.panels.update_page(
                    &space,
                    &id,
                    update,
                    hosts.clone(),
                    wall_ms,
                    self.driver.core_mut(),
                );
                if let Ok(view) = &result {
                    self.page_lane
                        .updated(&space, &id, before, view.revision, hosts);
                }
                PanelAnswer::View(reply, result)
            }
            PanelCall::Remove { space, id, reply } => {
                self.page_lane.remove_asked(&space, &id);
                let result = self.panels.remove(&space, &id, now);
                if matches!(result, Ok(_) | Err(PanelApiError::UnknownPanel { .. })) {
                    self.drop_hidden_thread(&(space.clone(), id.clone()));
                }
                if result.is_ok() {
                    self.removals.push((space.clone(), id));
                }
                PanelAnswer::Ended(space, reply, result)
            }
            PanelCall::Close { space, id, reply } => {
                let result = self.panels.close(&space, &id, now);
                if result.is_ok() {
                    self.removals.push((space.clone(), id));
                }
                PanelAnswer::Ended(space, reply, result)
            }
            PanelCall::Layout { space, reply } => {
                let result = self.layouts.open(&space, now).cloned().map_err(unread);
                drop(reply.send(result));
                return;
            }
            PanelCall::Placed { space, id, reply } => {
                let answer =
                    match self.layouts.open(&space, now) {
                        Ok(_) => Ok(PanelId::new(id)
                            .is_ok_and(|panel| self.layouts.is_placed(&space, &panel))),
                        // An unusable layout doesn't tell where the user has the panel.
                        Err(why) => Err(unread(why)),
                    };
                drop(reply.send(answer));
                return;
            }
            PanelCall::Pin { space, id, reply } => {
                PanelAnswer::View(reply, self.panels.pin(&space, &id, now))
            }
            PanelCall::List { space, reply } => PanelAnswer::List(reply, self.panels.list(&space)),
            PanelCall::Status { space, id, reply } => {
                PanelAnswer::View(reply, self.panels.get(&space, &id).map(|(view, _)| view))
            }
            PanelCall::ReadFile { space, id, reply } => {
                if self.panels.read_followed_now(&space, &id) {
                    self.file_reads.push((space, id, reply));
                    self.pump_panels();
                }
                return;
            }
            PanelCall::DrivePage(call) => {
                self.drive_page(call);
                return;
            }
            PanelCall::EndPageDrive { agent } => {
                self.end_page_drive(agent);
                return;
            }
            PanelCall::SelectedStatus {
                space,
                id,
                revision,
                selector,
                reply,
            } => {
                let result = self.selected_panel_status(&space, &id, revision, selector);
                drop(reply.send(Ok(result)));
                return;
            }
            PanelCall::Get { space, id, reply } => {
                let result = self
                    .panels
                    .get(&space, &id)
                    .map(|(view, source)| (view, source.to_owned()));
                PanelAnswer::Get(reply, result)
            }
            PanelCall::RenderStatus { space, id, reply } => {
                PanelAnswer::Render(reply, Ok(self.render.render_status(&space, &id)))
            }
            PanelCall::LayoutDropped { space, reply } => {
                let notice = self
                    .layouts
                    .status(&space)
                    .and_then(|status| status.dropped)
                    .map(|dropped| dropped_notice(&dropped));
                PanelAnswer::Dropped(reply, Ok(notice))
            }
            PanelCall::Emit {
                conn,
                space,
                source,
                topic,
                payload,
                reply,
            } => PanelAnswer::Emitted(
                reply,
                self.emit_event(conn, &space, &topic, &payload, source),
            ),
            PanelCall::ListTopics { space, reply } => {
                self.sync_scheduler_space(&space);
                PanelAnswer::Topics(reply, Ok(self.topic_list(&space)))
            }
            PanelCall::EnrollEvents { conn, reply } => {
                let result = self
                    .conns
                    .get_mut(&conn)
                    .filter(|state| !state.closing)
                    .and_then(|state| state.mcp.as_mut())
                    .ok_or(PanelApiError::Stopped)
                    .map(|link| {
                        if link.events_baseline.is_none() {
                            link.events_baseline = Some(
                                self.scheduler
                                    .plugin_events(&link.space())
                                    .and_then(|topics| topics.digest),
                            );
                        }
                    });
                drop(reply.send(result));
                return;
            }
            PanelCall::EventCatalogue { space, reply } => {
                let catalogue = self
                    .scheduler
                    .plugin_events(&space)
                    .map(|topics| crate::core::PluginEventTopics {
                        declarations: topics.declarations.clone(),
                        digest: topics.digest,
                    })
                    .unwrap_or_default();
                drop(reply.send(Ok(catalogue)));
                return;
            }
            PanelCall::PluginEventKnown { space, name, reply } => {
                drop(reply.send(Ok(self.plugin_event_schema(&space, &name).is_some())));
                return;
            }
            PanelCall::PollEvents {
                space,
                event_type,
                after,
                reply,
            } => {
                let poll = self.poll_events(&space, &event_type, after);
                drop(reply.send(Ok(poll)));
                return;
            }
            PanelCall::Subscribe {
                space,
                conn,
                source,
                patterns,
                reply,
            } => {
                let request = SubscribeRequest {
                    space,
                    conn,
                    source,
                    patterns,
                };
                match self.subscribe_call(request, reply) {
                    Some(answer) => answer,
                    None => return,
                }
            }
            PanelCall::OpenEventStream {
                space,
                conn,
                key,
                id_text,
                spec,
                reply,
            } => {
                let result = self.open_event_stream(space, conn, key, id_text, spec);
                drop(reply.send(result));
                return;
            }
            PanelCall::Unsubscribe { source, reply } => {
                PanelAnswer::Unsubscribed(reply, Ok(self.delivery.end_caller(&source)))
            }
            PanelCall::PluginPanels { space, reply } => {
                self.sync_scheduler_space(&space);
                let mut statuses = self.scheduler.statuses(&space, now);
                self.add_stream_status(&space, &mut statuses);
                PanelAnswer::PluginPanels(reply, Ok(statuses))
            }
            PanelCall::ListKinds { space, reply } => {
                self.sync_scheduler_space(&space);
                let result = self
                    .scheduler
                    .kind_listing(&space)
                    .ok_or(PanelApiError::SpaceLoading);
                drop(reply.send(result));
                return;
            }
            PanelCall::SpaceKind {
                space,
                reference,
                reply,
            } => {
                self.sync_scheduler_space(&space);
                let result = self
                    .scheduler
                    .space_kind(&space, &reference)
                    .ok_or(PanelApiError::SpaceLoading);
                drop(reply.send(result));
                return;
            }
            PanelCall::Refresh {
                space,
                panel,
                reply,
            } => PanelAnswer::Refreshed(reply, self.refresh_panel(&space, &panel)),
            PanelCall::RefreshSelected {
                space,
                panel,
                input,
                reply,
            } => {
                let result = self.refresh_selected_panel(&space, &panel, input);
                drop(reply.send(Ok(result)));
                return;
            }
            #[cfg(feature = "test-support")]
            PanelCall::ReadDelivery { reply } => {
                drop(reply.send(Ok(self.delivery.view())));
                return;
            }
            #[cfg(feature = "test-support")]
            PanelCall::ReadInactive { reply } => {
                drop(reply.send(Ok(self.scheduler.inactive().clone())));
                return;
            }
            #[cfg(feature = "test-support")]
            PanelCall::ReadEvents {
                space,
                after,
                reply,
            } => {
                drop(reply.send(Ok(self.bus.read(&space, after))));
                return;
            }
            #[cfg(feature = "test-support")]
            PanelCall::HoldMcpHandoff { hold, reply } => {
                self.mcp_panels.arm_mcp_handoff(hold);
                drop(reply.send(Ok(())));
                return;
            }
        };
        self.panel_answers.push(answer);
        if mutating {
            self.accept_selection_changes();
        }
    }

    fn create_panel(
        &mut self,
        space: SpaceId,
        create: PanelCreate,
        needs_placement: bool,
        creator: Option<TermId>,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    ) -> PanelAnswer {
        let now = self.clock.now();
        let wall_ms = self.wall.now_unix_ms();
        let by_agent = matches!(create.created_by, Some(CreatedBy::Agent { .. }));
        let plugin_hash = match &create.body {
            PanelBody::Plugin(file) if by_agent => {
                match self.scheduler.check_create(&space, file) {
                    Ok(hash) => Some(hash),
                    Err(refusal) => {
                        let error = PanelApiError::InvalidPluginField {
                            field: refusal.field,
                            why: refusal.message,
                        };
                        return PanelAnswer::View(reply, Err(error));
                    }
                }
            }
            PanelBody::Plugin(_)
            | PanelBody::Static(_)
            | PanelBody::File(_)
            | PanelBody::Web(_) => None,
        };
        let selections = &self.selections;
        let scheduler = &self.scheduler;
        let layouts = &mut self.layouts;
        let placement = create.placement.clone();
        let placement_asked = create.placement.clone();
        let result = self.panels.create_guarded(
            &space,
            create,
            now,
            wall_ms,
            self.driver.core_mut(),
            || {
                if needs_placement {
                    check_placement(layouts, &space, placement.as_deref(), now)
                } else {
                    Ok(())
                }
            },
            |file| selections.check_create(&space, file, scheduler),
        );
        if let Ok(outcome) = &result {
            if outcome.created {
                self.place(&space, &outcome.view, needs_placement, now);
                self.start_thread((space.clone(), outcome.view.id.clone()), creator);
                if let (true, PanelBody::Web(hosts)) = (by_agent, &outcome.view.file.body) {
                    let (id, revision) = (&outcome.view.id, outcome.view.revision);
                    self.page_lane.created(&space, id, revision, hosts.clone());
                }
                if matches!(outcome.view.file.body, PanelBody::Plugin(_)) {
                    self.pending_creates.insert(
                        (space.clone(), outcome.view.id.clone()),
                        PendingCreate {
                            revision: outcome.view.revision,
                            agent_plugin_hash: plugin_hash,
                            user_plugin_hash: None,
                        },
                    );
                }
                self.removals.push((space, outcome.view.id.clone()));
            } else if outcome.same_file {
                // The file has a panel already. It goes where this call asks, not where its
                // own `placement` says, and stays in the tile it is in.
                let mut view = outcome.view.clone();
                view.file.placement = placement_asked;
                if !needs_placement || view.file.placement.is_some() {
                    self.place(&space, &view, needs_placement, now);
                }
            }
        }
        PanelAnswer::View(reply, result.map(|outcome| outcome.view))
    }

    /// Asks the scheduler to run a plugin panel's loader now. The store answers first for a panel
    /// it doesn't hold, holds removed or holds as a static panel, so the scheduler's own refusals
    /// are only for a plugin panel.
    fn refresh_panel(
        &mut self,
        space: &SpaceId,
        panel: &str,
    ) -> Result<Result<Refreshed, RefreshRefusal>, PanelApiError> {
        let (view, _) = self.panels.get(space, panel)?;
        if view.state == PanelState::Removed {
            return Err(PanelApiError::Removed { id: view.id });
        }
        if view.file.body.renderer().is_some() {
            return Ok(Err(RefreshRefusal::NotPluginPanel));
        }
        self.sync_scheduler_space(space);
        Ok(self.scheduler.refresh(space, panel, self.clock.now()))
    }

    fn selected_panel_status(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: Option<u64>,
        selector: crate::core::StatusSelector,
    ) -> Result<crate::core::SelectedPanelStatus, crate::core::SelectedStatusRefusal> {
        use crate::core::{SelectedPanelStatus, SelectedStatusRefusal};
        let (view, _) = self
            .panels
            .get(space, panel)
            .map_err(SelectedStatusRefusal::Api)?;
        if let Some(asked) = revision.filter(|asked| *asked > view.revision) {
            return Err(SelectedStatusRefusal::UnknownRevision {
                asked,
                current: view.revision,
            });
        }
        self.sync_scheduler_space(space);
        let mut scheduled = self
            .scheduler
            .selected_status(space, panel, selector, self.clock.now())
            .map_err(SelectedStatusRefusal::Api)?;
        if view.state == PanelState::Removed || view.file.body.renderer().is_some() {
            scheduled = None;
        }
        if let Some(status) = &mut scheduled {
            self.add_stream_status(space, std::slice::from_mut(status));
        }
        Ok(SelectedPanelStatus {
            superseded: revision.is_some_and(|asked| asked < view.revision),
            view,
            scheduled,
            renders: self.render.render_status(space, panel),
        })
    }

    fn refresh_selected_panel(
        &mut self,
        space: &SpaceId,
        panel: &str,
        input: Option<crate::core::SelectionContext>,
    ) -> Result<Refreshed, crate::core::SelectionRefreshRefusal> {
        use crate::core::SelectionRefreshRefusal;
        let evaluation = |error| SelectionRefreshRefusal::Evaluation(RefreshRefusal::Api(error));
        let (view, _) = self.panels.get(space, panel).map_err(evaluation)?;
        if view.state == PanelState::Removed {
            return Err(evaluation(PanelApiError::Removed { id: view.id }));
        }
        if view.file.body.renderer().is_some() {
            return Err(SelectionRefreshRefusal::Evaluation(
                RefreshRefusal::NotPluginPanel,
            ));
        }
        self.sync_scheduler_space(space);
        match input {
            Some(input) => self.scheduler.refresh_explicit(
                space,
                panel,
                input.state,
                input.last,
                self.clock.now(),
            ),
            None => self
                .scheduler
                .refresh(space, panel, self.clock.now())
                .map_err(SelectionRefreshRefusal::Evaluation),
        }
    }

    /// Tells the scheduler of the space's plugin panels now, if they changed since it was told.
    /// The space's topics with who listens to them, agents by subscription and panels and
    /// loaders by trigger, and the payload type each trigger schema gives an `agent/` topic.
    fn topic_list(&self, space: &SpaceId) -> TopicList {
        let plugins = self.scheduler.plugin_events(space);
        let mut candidates: BTreeSet<String> = self
            .scheduler
            .trigger_topics(space)
            .into_iter()
            .filter(|topic| classify_topic(topic).is_ok())
            .collect();
        if let Some(plugins) = plugins {
            candidates.extend(plugins.declarations.keys().cloned());
        }
        let subscribed = self.delivery.listened_with(space, &candidates);
        candidates.extend(
            BUILT_IN_TOPICS
                .iter()
                .map(|built_in| built_in.topic.to_owned()),
        );
        candidates.extend(subscribed.iter().map(|entry| entry.topic.clone()));
        let triggered: Vec<ListenedTopic> = candidates
            .into_iter()
            .filter_map(|topic| {
                let listeners = self.scheduler.listened(space, &topic);
                if listeners.panels.is_empty() {
                    return None;
                }
                Some(ListenedTopic {
                    topic,
                    listeners: Listeners {
                        panels: listeners.panels,
                        loaders: listeners.loaders,
                        agents: Vec::new(),
                    },
                })
            })
            .collect();
        let listened = merge_listened(&subscribed, &triggered);
        let mut list = self.bus.topics_with(space, &listened);
        for info in list.topics.iter().filter(|info| info.owner == "agent") {
            let schemas = self.scheduler.trigger_schemas(space, &info.topic);
            if !schemas.is_empty() {
                list.payload_types
                    .insert(info.topic.clone(), payload_type(&schemas));
            }
        }
        match plugins {
            Some(plugins) => list.with_plugins(plugins, &listened),
            None => list,
        }
    }

    fn sync_scheduler_space(&mut self, space: &SpaceId) {
        if self.scheduler_dirty.remove(space) {
            let panels = self.panels.plugin_panels(space);
            self.scheduler
                .set_panels(space, panels, self.clock.now(), self.wall.now_unix_ms());
        }
    }

    /// Adds an MCP-created panel the store just made to its space's layout, in the tile its
    /// placement names. A `strict` one goes there or nowhere.
    fn place(&mut self, space: &SpaceId, view: &PanelView, strict: bool, now: Millis) {
        // A scratch records panel opens over the window, not in a tile.
        if view.lifetime == Lifetime::Scratch
            && view.file.body.renderer() == Some(Renderer::Records)
        {
            return;
        }
        let Ok(panel) = PanelId::new(view.id.as_str()) else {
            return;
        };
        let hint = view
            .file
            .placement
            .clone()
            .and_then(|tile| TileId::new(tile).ok());
        match hint {
            Some(tile) if strict => self.layouts.place_in(space, panel, tile, now),
            hint => self.layouts.place(space, panel, hint, now),
        }
    }

    /// Adds a reopened panel to its space's layout, in `tile` when the client named one, else in
    /// the tile its placement names. A panel already in a tile stays there.
    fn place_reopened(&mut self, space: &SpaceId, view: &PanelView, tile: Option<String>) {
        let Ok(panel) = PanelId::new(view.id.as_str()) else {
            return;
        };
        let hint = match tile {
            Some(tile) => TileId::new(tile).ok(),
            None => view
                .file
                .placement
                .clone()
                .and_then(|tile| TileId::new(tile).ok()),
        };
        self.layouts.place(space, panel, hint, self.clock.now());
    }

    /// Takes a panel out of its space's layout.
    fn unplace(&mut self, space: &SpaceId, panel: &str) {
        if let Ok(panel) = PanelId::new(panel) {
            self.layouts.unplace(space, &panel, self.clock.now());
        }
    }

    fn retire_view_emits(&mut self, space: &SpaceId, panel: &str) {
        for conn in self.layouts.subscribers(space) {
            if let Some(state) = self.conns.get_mut(&conn) {
                state.view_emits.remove(panel);
            }
        }
    }

    /// Takes the panels a close or remove deleted out of the layout. It runs at an idle point,
    /// when each call's file work has finished, so a remove that conflicted keeps its tab.
    fn answer_panel_requests(&mut self) {
        for (space, panel) in std::mem::take(&mut self.removals) {
            let removed = matches!(
                self.panels.get(&space, &panel),
                Ok((view, _)) if view.state == PanelState::Removed
            );
            if removed {
                self.retire_view_emits(&space, &panel);
                self.unplace(&space, &panel);
            }
        }
        self.answer_client_creates();
        for ClientAnswer { call, refused } in std::mem::take(&mut self.client_answers) {
            let refused = refused.or_else(|| match call.kind {
                ClientPanelKind::Close { .. } => {
                    delete_failure(&self.delete_failures, &call.space, &call.panel)
                }
                ClientPanelKind::Pin
                | ClientPanelKind::Reopen { .. }
                | ClientPanelKind::ShowWorktree { .. } => None,
            });
            let ClientPanelCall {
                conn,
                request,
                space,
                panel,
                kind,
            } = call;
            let out = match (refused, kind) {
                (Some(error), _) => PanelOut::Error(ErrorMessage {
                    code: panel_error_code(&error),
                    message: error.to_string(),
                    request: Some(request),
                    attachment: None,
                }),
                (None, ClientPanelKind::Close { .. }) => {
                    PanelOut::Answer(DaemonMessage::PanelClosed(PanelClosed {
                        request,
                        space: space.0,
                        panel,
                    }))
                }
                (None, ClientPanelKind::ShowWorktree { worktree }) => {
                    let result = self.choice_landed(&space, &panel, worktree.as_deref());
                    PanelOut::Answer(DaemonMessage::WorktreeChosen(WorktreeChosen {
                        request,
                        result,
                    }))
                }
                (None, ClientPanelKind::Pin) => PanelOut::Answer(pin_answer(
                    request,
                    &space,
                    &panel,
                    self.panels.get(&space, &panel).map(|(view, _)| view),
                )),
                (None, ClientPanelKind::Reopen { tile }) => {
                    // The reopen read the folder again: what it found, static or plugin, is
                    // placed as it now is.
                    match self.panels.reopen_outcome(&space, &panel) {
                        Ok(view) => {
                            self.place_reopened(&space, &view, tile);
                            PanelOut::Answer(DaemonMessage::PanelReopened(PanelReopened {
                                request,
                                space: space.0,
                                panel,
                            }))
                        }
                        Err(error) => PanelOut::Error(ErrorMessage {
                            code: panel_error_code(&error),
                            message: error.to_string(),
                            request: Some(request),
                            attachment: None,
                        }),
                    }
                }
            };
            self.queue_panel_out(conn, out);
        }
    }

    /// Runs a create that was waiting for its space to load, or for its file to be looked for.
    /// The lane is idle. `known` is as [`Server::past_file_lookup`] takes it.
    fn run_agent_create(&mut self, call: PanelCall, known: &[FollowedPath]) {
        let Some(TurnedCreate::Agent(PanelCall::Create {
            space,
            create,
            needs_placement,
            creator,
            reply,
        })) = self.past_file_lookup(TurnedCreate::Agent(call), known)
        else {
            return;
        };
        let answer = self.create_panel(space, create, needs_placement, creator, reply);
        self.panel_answers.push(answer);
        self.pump_panels();
    }

    fn send_panel_answers(&mut self) {
        for answer in std::mem::take(&mut self.panel_answers) {
            answer.send(&self.delete_failures);
        }
    }

    /// Arms the panel timer for the earliest deadline the panels have.
    fn arm_panels(&mut self) {
        match self.panels.next_deadline() {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.panel_timer.as_mut().reset(deadline);
                self.panel_armed = true;
            }
            None => self.panel_armed = false,
        }
    }

    /// No panel file effect is running or waiting its turn, and none waits for a watch.
    fn panel_lane_idle(&self) -> bool {
        self.panel_running.is_none() && self.panel_watch.is_none() && self.panel_queue.is_empty()
    }

    /// Starts the next panel effect when none is running. The effects the store asked for are
    /// started one at a time, in the order they were asked, and each outcome is applied before
    /// the next starts, so the store applies reads in the order it asked them and knows the
    /// hashes of its own writes before their echoes arrive. A check is started and not awaited:
    /// its verdict arrives as `Wake::Checked`, so a slow diagram never holds terminal output. A
    /// watch joins the watch-setup queue, so it can't overtake a stop of the same space, and the
    /// next effect, the space's first listing, waits until it ends. So that watch goes ahead
    /// of the other spaces' setups.
    fn pump_panels(&mut self) {
        loop {
            if self.panel_running.is_some() || self.panel_watch.is_some() {
                return;
            }
            if self.panel_queue.is_empty() {
                self.panel_queue.extend(self.panels.take_effects());
            }
            let Some(effect) = self.panel_queue.pop_front() else {
                return;
            };
            match effect {
                PanelEffect::Check {
                    space,
                    panel,
                    revision,
                    source,
                } => {
                    let check = Arc::clone(&self.diagram_check);
                    self.checking.push(Box::pin(async move {
                        CheckDone {
                            space,
                            panel,
                            revision,
                            result: check.check(&source).await,
                        }
                    }));
                }
                PanelEffect::Log { text } => eprintln!("combined: {text}"),
                effect => {
                    // Panel I/O is about to go in flight, and settled input is what a started
                    // write was started on: it is taken back under the claim lock before the
                    // I/O launches (an open turn holds that lock already).
                    let claim = Arc::clone(&self.detail_approval_claim);
                    let started = self.conns.values().any(|state| {
                        state
                            .detail
                            .approvals
                            .values()
                            .any(|pending| pending.worker)
                    });
                    let _checking =
                        (started && !self.panel_turn_open).then(|| claim.lock().unwrap());
                    if started {
                        self.take_back_started_writes();
                    }
                    if let PanelEffect::Watch { space } = effect {
                        self.panel_watch = Some(space.clone());
                        self.queue_watch(space.clone());
                        self.setups_first(&space);
                    } else {
                        let page = match &effect {
                            PanelEffect::Delete {
                                at: PanelFolder::Workspace { space, panel },
                                ..
                            } => self.page_lane.take_removing(space, panel),
                            _ => None,
                        };
                        self.panel_running = Some(self.panel_io.start(effect, page));
                    }
                    return;
                }
            }
        }
    }

    /// Applies what the lane's effect found. This and the buffer drains are the only changes to
    /// the panel store while the lane is busy.
    fn apply_lane_outcome(&mut self, outcome: LaneOutcome) {
        self.panel_turn(|server| server.apply_lane_effect(outcome));
    }

    fn apply_lane_effect(&mut self, outcome: LaneOutcome) {
        let now = self.clock.now();
        match outcome {
            LaneOutcome::Listed { space, listing } => {
                self.panels.apply_listing(&space, listing, now);
                // A listing can drop workspace panels as well as a missing panel.json.
                // Retire them before the lane takes another write to the same folder.
                for conn in self.layouts.subscribers(&space) {
                    if let Some(state) = self.conns.get_mut(&conn) {
                        state.view_emits.retain(|panel, _| {
                            self.removals
                                .iter()
                                .any(|(root, id)| root == &space && id == panel)
                                || self
                                    .panels
                                    .get(&space, panel)
                                    .is_ok_and(|(view, _)| view.state != PanelState::Removed)
                        });
                    }
                }
            }
            LaneOutcome::ScratchListed { listing } => {
                self.panels.apply_scratch_listing(listing, now)
            }
            LaneOutcome::Read { at, file, read } => {
                self.panels
                    .apply_read(&at, file, read, now, self.driver.core_mut());
                if let crate::core::PanelFolder::Workspace { space, panel } = at {
                    // A provisional remove is settled by answer_panel_requests; a
                    // conflict can leave the panel live. An ordinary reread also keeps
                    // its budget, regardless of revision or loader changes.
                    if !self
                        .removals
                        .iter()
                        .any(|(root, id)| root == &space && id == &panel)
                        && !self
                            .panels
                            .get(&space, &panel)
                            .is_ok_and(|(view, _)| view.state != PanelState::Removed)
                    {
                        self.retire_view_emits(&space, &panel);
                    }
                }
            }
            LaneOutcome::Followed {
                space,
                panel,
                path,
                read,
            } => {
                self.panels.apply_followed(
                    &space,
                    &panel,
                    &path,
                    read,
                    now,
                    self.driver.core_mut(),
                );
                // A call is only taken while the lane is idle, so this is the read it asked for.
                self.file_reads.retain(|(of, id, reply)| {
                    let ended = *of == space && *id == panel;
                    if ended {
                        let _ = reply.send(());
                    }
                    !ended
                });
            }
            LaneOutcome::Saved {
                ticket,
                at,
                folder,
                report,
            } => {
                if let PanelFolder::Workspace { space, panel } = &at {
                    self.page_saved(space, panel, folder, &report);
                }
                self.panels.apply_saved(ticket, report, now)
            }
            LaneOutcome::Deleted { ticket, at, report } => {
                if let (PanelFolder::Workspace { space, panel }, SaveEnd::Done) = (&at, &report.end)
                {
                    self.page_removed(space, panel);
                }
                self.panels.apply_deleted(ticket, report, now)
            }
        }
    }

    /// A file under `.workspace/` of `space` changed. It is applied at once when the lane is
    /// idle, and when it is next idle otherwise.
    fn panel_change(&mut self, space: SpaceId, path: String) {
        self.change_panels(Deferred::Change(space, path));
    }

    /// A file that panels follow may have changed. It is only noted, now or once the lane is
    /// idle: the store reads it once the changes settle.
    fn followed_changed(&mut self, change: FollowedChange) {
        let item = Deferred::Followed(change);
        if self.panel_lane_idle() {
            self.apply_deferred(item);
        } else {
            self.panel_deferred.push_back(item);
        }
    }

    /// Applies `item`, a [`Deferred::Change`] or [`Deferred::Reread`], now or once the lane is
    /// idle.
    fn change_panels(&mut self, item: Deferred) {
        if self.panel_lane_idle() {
            self.apply_deferred(item);
        } else {
            // Queued and taken back under one claim lock (an open turn holds it already), so
            // no worker claims between the change becoming known and its take-back.
            let claim = Arc::clone(&self.detail_approval_claim);
            let _checking = (!self.panel_turn_open).then(|| claim.lock().unwrap());
            self.panel_deferred.push_back(item);
            self.hold_unsettled_detail_writes();
        }
    }

    fn apply_check(&mut self, done: CheckDone) {
        self.panel_turn(|server| {
            let now = server.clock.now();
            server
                .panels
                .apply_check(&done.space, &done.panel, done.revision, done.result, now);
        });
    }

    fn apply_deferred(&mut self, item: Deferred) {
        match item {
            Deferred::Change(space, path) => self.panel_turn(|server| {
                let now = server.clock.now();
                server.panels.apply_change(&space, &path, now);
            }),
            Deferred::Followed(change) => {
                self.panels
                    .apply_followed_change(&change.space, &change.path, self.clock.now())
            }
            Deferred::Reread(space) => self.panel_turn(|server| {
                let now = server.clock.now();
                server.page_lane.changed(&space, PANELS_DIR, now);
                server.panels.reread(&space, now);
            }),
            Deferred::Check(done) => self.apply_check(done),
            Deferred::AddSpaces => self.add_terminal_spaces(self.clock.now()),
            Deferred::Client(call) => self.run_client_panel_call(call),
            Deferred::ClientCreate(call) => self.run_client_create(call, &[]),
            Deferred::LookedUp(done) => self.run_looked_up(done),
        }
    }

    /// Marks the watchers of every space whose panels changed, so each is sent the new list, and
    /// tells the file store the workspace panels each such space now serves.
    fn consume_panel_events(&mut self) {
        let (events, notes) = self.panels.take_events_and_notes();
        self.publish(notes);
        let mut changed = BTreeSet::new();
        for event in events {
            let space = match event {
                PanelEvent::Changed {
                    space,
                    panel,
                    state: PanelState::Removed,
                    ..
                } => {
                    // Only an expiry is taken out here. A close or remove queued its own
                    // unplace in `removals`, which `answer_panel_requests` runs.
                    let queued = self
                        .removals
                        .iter()
                        .any(|(gone_space, gone)| *gone_space == space && *gone == panel);
                    let expired = !queued
                        && !self.panels.close_pending(&space, &panel)
                        && matches!(
                            self.panels.get(&space, &panel),
                            Ok((view, _)) if view.state == PanelState::Removed
                                && view.lifetime == Lifetime::Scratch
                        );
                    if expired {
                        self.retire_view_emits(&space, &panel);
                        self.unplace(&space, &panel);
                    }
                    space
                }
                PanelEvent::Changed { space, .. }
                | PanelEvent::Listing { space }
                | PanelEvent::PluginChanged { space, .. } => space,
            };
            self.scheduler_dirty.insert(space.clone());
            self.mark_panel_watchers(&space);
            changed.insert(space);
        }
        for space in changed {
            self.tell_followed(&space);
            self.follow_pages(&space);
            self.tell_served_panels(space);
        }
    }

    /// Tells the file store which workspace panels `space` serves, when that changed since it
    /// was last told, so its check of the disk keeps covering them (SPEC.md, Watching).
    fn tell_served_panels(&mut self, space: SpaceId) {
        let ids = self.panels.workspace_panels(&space);
        if self.served_told.get(&space) != Some(&ids) {
            self.panel_io.served_panels(&space, &ids);
            self.served_told.insert(space, ids);
        }
    }

    /// Sets which project files of `space` are checked for changes, when that differs from what
    /// was last set: those its live panels follow, and none while the space rests. The store then
    /// reads none of them either.
    fn tell_followed(&mut self, space: &SpaceId) {
        let rests = self.watch_pause.paused().contains(space);
        self.panels.rest_followed(space, rests);
        let files = if rests {
            Vec::new()
        } else {
            self.panels.followed_files(space)
        };
        if self.follow_told.get(space).map_or(&[][..], Vec::as_slice) == files {
            return;
        }
        self.panel_io.follow(space, &files);
        if files.is_empty() {
            self.follow_told.remove(space);
        } else {
            self.follow_told.insert(space.clone(), files);
        }
    }

    /// Marks the watchers of `space`, so each is sent its panels.
    fn mark_panel_watchers(&mut self, space: &SpaceId) {
        for conn in self.layouts.subscribers(space) {
            if let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) {
                state.panels_stale = true;
                state.panels_view_only = false;
            }
        }
    }

    /// Marks who a space from `take_wire_changes` is owed to: every watcher, or only the
    /// connections whose own view changed (#345).
    fn mark_announced(&mut self, space: &SpaceId) {
        let Some(conns) = self.scheduler.take_client_changes(space) else {
            return self.mark_panel_watchers(space);
        };
        for conn in conns {
            if let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) {
                if !std::mem::replace(&mut state.panels_stale, true) {
                    state.panels_view_only = true;
                }
            }
        }
    }

    /// Marks the watchers of `space`, so each is sent its plugin listing if it changed.
    fn mark_plugin_watchers(&mut self, space: &SpaceId) {
        for conn in self.layouts.subscribers(space) {
            if let Some(state) = self.conns.get_mut(&conn).filter(|state| !state.closing) {
                state.plugins_stale = true;
            }
        }
    }

    /// Marks the watchers that were sent the loading form of a space that has loaded since.
    fn mark_loaded_watchers(&mut self) {
        for (conn, state) in &mut self.conns {
            if !state.panels_loading_sent {
                continue;
            }
            match self.layouts.watched(*conn) {
                Some(space) => {
                    if !matches!(
                        self.panels.list(space),
                        Err(PanelApiError::SpaceLoading | PanelApiError::UnknownSpace)
                    ) {
                        state.panels_stale = true;
                        state.panels_view_only = false;
                    }
                }
                None => state.panels_loading_sent = false,
            }
        }
    }

    /// The panel part of a settle pass. Answers go out at the first point where the lane is
    /// idle, before a parked create or a deferred item can start new file work.
    fn settle_panels(&mut self) {
        loop {
            self.pump_panels();
            if !self.panel_lane_idle() {
                break;
            }
            self.delete_failures
                .extend(self.panels.take_delete_failures());
            self.send_panel_answers();
            self.answer_panel_requests();
            self.delete_failures.clear();
            if let Some(call) = self.parked_create.take() {
                self.run_agent_create(call, &[]);
                continue;
            }
            match self.panel_deferred.pop_front() {
                Some(item) => {
                    self.apply_deferred(item);
                    continue;
                }
                None => break,
            }
        }
        self.consume_panel_events();
        self.mark_loaded_watchers();
        if self.panel_lane_idle() {
            self.arm_panels();
        } else {
            self.panel_armed = false;
        }
    }

    /// Runs core's effects, drops what it disconnected, keeps the ID reservation ahead, and
    /// flushes or arms the flush timer when output is waiting.
    async fn settle(&mut self) -> Result<(), ServeError> {
        loop {
            self.driver.run_effects(self.clock.now()).await;
            self.pump_layouts();
            self.queue_layouts();
            self.queue_spawn_replies();
            self.pump_terminal_actions();
            self.queue_terminal_action_replies();
            self.settle_panels();
            self.pump_pages();
            self.follow_page_data();
            self.pump_app_urls();
            // A removed connection's unwatch can flush a layout.
            for conn in self.driver.take_disconnects() {
                self.remove(conn);
            }
            self.accept_selection_changes();
            self.release_selection_changes();
            self.drive_detail_approvals();
            self.pump_threads();
            self.pump_tracker();
            self.pump_questions();
            self.pump_deliveries();
            if self.mark_active_spaces() {
                continue;
            }
            self.scheduler.pull_events(&self.bus, self.clock.now());
            self.pump_scheduler();
            // A stream that asked for a reload has a run for the scheduler to dispatch.
            if self.sync_streams() {
                self.pump_scheduler();
            }
            self.arm_streams();
            // A read given back unread leaves the scheduler one to dispatch.
            while self.sync_local_changes() {
                self.pump_scheduler();
            }
            self.arm_local_changes();
            if self.sync_reviews() {
                self.pump_scheduler();
            }
            // A held gesture's selection has to be released and its runs dispatched in this pass too.
            if self.settle_held_details(self.clock.now()) {
                continue;
            }
            // Panel calls and answers place and unplace panels, and an unwatch flushes. Run that
            // layout work in this pass, so it is read and written without waiting for another
            // wake.
            if self.layouts.has_work() {
                continue;
            }
            self.follow_plugin_pages();
            self.arm_layouts();
            self.ids
                .keep_ahead(self.driver.core().high_water())
                .map_err(|error| {
                    ServeError::State(format!("cannot extend the ID reservation: {error}"))
                })?;
            self.mark_subscription_changes();
            let now = self.clock.now();
            self.settle_held_manifests(now);
            self.arm_manifest_expiry();
            self.arm_status_push(now);
            self.arm_event_flush(now);
            if self.flush_armed || !self.has_pending(now) {
                return Ok(());
            }
            match self.schedule.request(now) {
                FlushAt::Now => self.flush(now),
                FlushAt::At(at) => {
                    self.arm(at);
                    return Ok(());
                }
            }
        }
    }

    /// The digest a changed catalogue would advertise to an enrolled channel with an idle
    /// writer. A busy writer is checked again at housekeeping, not on a new flush timer.
    fn events_list_changed(
        state: &ConnState,
        scheduler: &Scheduler,
    ) -> Option<Option<ContentHash>> {
        let link = state
            .mcp
            .as_ref()
            .filter(|_| !state.closing && state.batches_unwritten.load(Ordering::SeqCst) == 0)?;
        let baseline = link.events_baseline?;
        let current = scheduler
            .plugin_events(&link.space())
            .and_then(|topics| topics.digest);
        (baseline != current).then_some(current)
    }

    /// One flush pass: for each connection whose writer is idle, its `terminals` answers, then
    /// whatever core has queued for it.
    fn flush(&mut self, now: Millis) {
        self.reconcile_detail_modals();
        let gap = self
            .schedule
            .last()
            .map(|last| Millis(now.0.saturating_sub(last.0)));
        self.schedule.flushed(now);
        self.stats.flush_pass(gap);
        let max_bytes = self.options.max_pull_bytes;
        let wall_ms = self.wall.now_unix_ms();
        let settings = self.host_settings();
        let thread_messages = self.thread_messages();
        let mut tracker_message: Option<DaemonMessage> = None;
        let mut questions_message: Option<DaemonMessage> = None;
        let panel_world = PanelReadWorld {
            panels: &self.panels,
            scheduler: &self.scheduler,
            settings: settings.as_deref(),
            pages: self.page_lane.pages(),
            now,
        };
        let page_trust = match &self.applied_host_trust {
            Some(snapshot) => Arc::clone(&snapshot.file),
            None => Arc::new(crate::model::TrustFile::empty()),
        };
        let detail_world = DetailWorld {
            layouts: &self.layouts,
            panels: &self.panels,
            scheduler: &self.scheduler,
            selections: &self.selections,
        };
        let mut committed = Vec::new();
        let mut failed_links = Vec::new();
        let mut invalid_snapshots = Vec::new();
        let conns: Vec<ConnectionId> = self.conns.keys().copied().collect();
        // Cache each connection's selected overlay for this pass, independently of its request.
        let mut bodies: BTreeMap<(SpaceId, ConnectionId), PanelsBody> = BTreeMap::new();
        // What each `panels` sent in this pass offered: the scheduler's per-client baseline.
        let mut offered: Vec<(ConnectionId, SpaceId, BTreeMap<String, PanelAnnouncement>)> =
            Vec::new();
        // Each space's plugin listing is built once per pass too.
        let mut listings: BTreeMap<SpaceId, SpaceListing> = BTreeMap::new();
        for conn in conns {
            let Some(state) = self.conns.get(&conn) else {
                continue;
            };
            if state.closing || state.writer.capacity() != state.writer.max_capacity() {
                continue;
            }
            // Built once, for the first that is owed it. A writer looked at only here can't turn
            // idle between two looks, which would send `terminals` without the list.
            let tracker = self
                .tracker
                .owed(state)
                .then(|| tracker_message.get_or_insert_with(|| self.tracker_message()))
                .cloned();
            let questions = self
                .questions
                .owed(state)
                .then(|| questions_message.get_or_insert_with(|| self.questions.message()))
                .cloned();
            let state = self.conns.get_mut(&conn).expect("just seen");
            let mut batch: Vec<DaemonMessage> = state
                .answers
                .iter()
                .map(|request| {
                    DaemonMessage::Terminals(subscription::terminals_snapshot(
                        &self.terminals,
                        &self.delivery,
                        Some(*request),
                    ))
                })
                .collect();
            let status_due = state.status_stale
                && status_push(state.terminals_sent, self.options.status_push_interval, now)
                    == StatusPush::Now;
            if (state.stale || status_due) && batch.is_empty() {
                batch.push(DaemonMessage::Terminals(subscription::terminals_snapshot(
                    &self.terminals,
                    &self.delivery,
                    None,
                )));
            }
            if !batch.is_empty() {
                state.status_stale = false;
                state.terminals_sent = Some(now);
            }
            // Before the `terminals`, as the Tracker's list is.
            if let Some(message) = questions {
                batch.insert(0, message);
                state.questions_sent = self.questions.revision();
            }
            if let Some(message) = tracker {
                // Before the `terminals`: a client whose first one comes without a list knows
                // that there is none.
                batch.insert(0, message);
                state.tracker_sent = self.tracker.revision();
            }
            state.answers.clear();
            state.stale = false;
            let mut answered = false;
            let mut panels_answered = false;
            let mut plugins_answered = false;
            for item in std::mem::take(&mut state.layout_out) {
                match item {
                    LayoutOut::Answer(request, space) => {
                        if let Some(message) = layout_message(&self.layouts, &space, Some(request))
                        {
                            answered = true;
                            batch.push(message);
                            // The answer to the watch is followed at once by the space's panels.
                            if state.watch_unanswered == Some(request) {
                                state.watch_unanswered = None;
                                state.panels_stale = false;
                                panels_answered = true;
                                batch.push(DaemonMessage::Panels(panels_for(
                                    panel_world,
                                    &mut bodies,
                                    &mut offered,
                                    conn,
                                    state,
                                    &space,
                                    Some(request),
                                )));
                                plugins_answered = true;
                                let message = plugins_message(
                                    &self.scheduler,
                                    &mut listings,
                                    &space,
                                    Some(request),
                                );
                                state.plugins_sent = sent_listing(&message);
                                batch.push(message);
                            }
                        }
                    }
                    LayoutOut::Error(error) => batch.push(DaemonMessage::Error(error)),
                }
            }
            if std::mem::take(&mut state.layout_stale) && !answered {
                let push = self
                    .layouts
                    .watched(conn)
                    .and_then(|space| layout_message(&self.layouts, space, None));
                batch.extend(push);
            }
            let watched = self.layouts.watched(conn);
            if panels_push_due(
                state.panels_stale,
                state.watch_unanswered,
                panels_answered,
                watched.is_some(),
            ) {
                if let Some(space) = watched {
                    let last = state.panels_sent.take();
                    let push = panels_for(
                        panel_world,
                        &mut bodies,
                        &mut offered,
                        conn,
                        state,
                        space,
                        None,
                    );
                    // The view may have changed only in a panel trimmed from the frame (#345).
                    // Every other push goes out even unchanged: the app retries a selection
                    // refused while the space's bindings load on the next `panels`.
                    if !state.panels_view_only || last.as_ref() != Some(&push) {
                        batch.push(DaemonMessage::Panels(push));
                    }
                }
            }
            if state.watch_unanswered.is_none() {
                // After the watch's `panels`, so a client knows a panel before its thread.
                batch.extend(
                    std::mem::take(&mut state.threads_out)
                        .iter()
                        .filter(|key| watched == Some(&key.0))
                        .filter_map(|key| thread_messages.get(key).cloned()),
                );
            }
            if let Some(message) = reviews_owed(
                &self.scheduler,
                &self.layouts,
                settings.as_deref(),
                conn,
                state,
            ) {
                state.reviews_sent = Some((state.selected_watch_generation, message.clone()));
                batch.push(DaemonMessage::ChangesReviews(Box::new(message)));
            }
            if state.plugins_stale && state.watch_unanswered.is_none() && !plugins_answered {
                if let Some(space) = watched {
                    let push = plugins_message(&self.scheduler, &mut listings, space, None);
                    let sent = sent_listing(&push);
                    if sent.is_none() || !same_listing(sent.as_ref(), state.plugins_sent.as_ref()) {
                        state.plugins_sent = sent;
                        batch.push(push);
                    }
                }
            }
            if state.watch_unanswered.is_none() {
                state.panels_stale = false;
                state.plugins_stale = false;
            }
            let mut opening = None;
            let mut changed_detail = None;
            if state.watch_unanswered.is_none() {
                if let Some(proposal) = state.detail.proposal.take() {
                    let space = SpaceId(proposal.selection.space.clone());
                    let activation = proposal.selection.request;
                    let outcome = (|| {
                        if !self.terminals.space_listed(&space)
                            || watched != Some(&space)
                            || state.detail.epoch != proposal.epoch
                            || state.mcp.is_some()
                        {
                            return Err(DetailOutcome::Superseded);
                        }
                        detail_world.no_pin(
                            &space,
                            &proposal.selection.key,
                            proposal.anchor.destination(),
                            &proposal.window,
                        )?;
                        if !detail_world.source_current(&space, &proposal.anchor)
                            || matches!(&proposal.anchor, DetailAnchor::Row { row, .. }
                                if !detail_world.proves(conn, &space, row, state))
                        {
                            return Err(DetailOutcome::Superseded);
                        }
                        let Some(next) = self.next_detail.checked_add(1) else {
                            if matches!(proposal.anchor, DetailAnchor::Row { .. }) {
                                for message in &mut state.selection_out {
                                    if matches!(message, DaemonMessage::DetailRowSelected(reply) if reply.request == activation)
                                    {
                                        *message = detail_error(
                                            activation,
                                            ErrorCode::Internal,
                                            "detail serial exhausted",
                                        );
                                    }
                                }
                            }
                            return Err(DetailOutcome::Unavailable);
                        };
                        let plan = self.scheduler.prepare_detail(
                            &space,
                            conn,
                            proposal.anchor.route(),
                            &self.selections,
                            self.next_detail,
                        )?;
                        if plan.views.len() != proposal.slots {
                            return Err(DetailOutcome::Superseded);
                        }
                        let snapshot = DetailModalState {
                            space: space.0.clone(),
                            activation,
                            views: plan.views.clone(),
                        };
                        let message = DaemonMessage::DetailModalState(snapshot.clone());
                        self.next_detail = next;
                        if message.encode().is_err() {
                            return Err(DetailOutcome::Unavailable);
                        }
                        let active = ActiveDetail {
                            offers: private_offers(&snapshot),
                            handles: snapshot
                                .views
                                .iter()
                                .map(|view| view.panel.clone())
                                .collect(),
                            epoch: proposal.epoch,
                            selection: proposal.selection,
                            anchor: proposal.anchor,
                            window: proposal.window,
                            sent: snapshot,
                        };
                        opening = Some((active, plan, message));
                        Ok(())
                    })();
                    if let Err(outcome) = outcome {
                        for message in &mut state.selection_out {
                            set_detail_outcome(message, activation, outcome);
                        }
                    }
                }
                batch.extend(state.selection_out.drain(..));
                for (key, mut queue) in std::mem::take(&mut state.stream_appends) {
                    for append in queue.drain() {
                        if self.layouts.watched(conn) == Some(&key.space)
                            && self.scheduler.streamable_id(&key.space, key.panel.as_str())
                                == Some(append.result_id)
                        {
                            batch.extend(append_message(&key, append));
                        }
                    }
                }
                for report in state.data_queue.take_reports() {
                    if self.layouts.watched(conn) == Some(&report.key.space)
                        && streams_result(&self.scheduler, &report.key, report.result_id)
                    {
                        batch.push(report.message());
                    }
                }
            }
            let mut detail_snapshot_invalid = false;
            if let Some((replacement, _, message)) = &opening {
                if matches!(replacement.anchor, DetailAnchor::Related(_)) {
                    // This batch commits the replacement, whether or not the client can
                    // still present it. End the old authority before offering the new one.
                    if let Some(retired) = &state.detail.retired {
                        batch.push(DaemonMessage::DetailModalState(retired.clone()));
                    }
                    if let Some(active) = &state.detail.active {
                        batch.push(DaemonMessage::DetailModalState(DetailModalState {
                            space: active.selection.space.clone(),
                            activation: active.selection.request,
                            views: Vec::new(),
                        }));
                    }
                }
                batch.push(message.clone());
            } else {
                if let Some(retired) = &state.detail.retired {
                    batch.push(DaemonMessage::DetailModalState(retired.clone()));
                }
                if let Some(active) = &state.detail.active {
                    if let Some(views) = self
                        .scheduler
                        .detail_views(
                            &SpaceId(active.selection.space.clone()),
                            conn,
                            &active.handles,
                            settings.as_deref(),
                        )
                        .filter(|views| *views != active.sent.views)
                    {
                        let snapshot = DetailModalState {
                            space: active.selection.space.clone(),
                            activation: active.selection.request,
                            views,
                        };
                        let message = DaemonMessage::DetailModalState(snapshot.clone());
                        if message.encode().is_ok() {
                            batch.push(message);
                            changed_detail = Some(snapshot);
                        } else {
                            detail_snapshot_invalid = true;
                            invalid_snapshots.push(conn);
                        }
                    }
                }
            }
            batch.extend(Self::page_notices(&self.page_lane, state));
            if state.watch_unanswered.is_none() {
                batch.extend(state.app_urls.take_lists());
            }
            batch.extend(state.spawn_out.drain(..));
            batch.extend(state.terminal_out.drain(..));
            batch.extend(state.management.replies.drain(..));
            let detail_shown = opening.is_none() && !detail_snapshot_invalid;
            let private = state.detail.active.as_ref().filter(|_| detail_shown);
            let reader = DetailReader {
                terminals: &self.terminals,
                layouts: &self.layouts,
                scheduler: &self.scheduler,
                conn,
                epoch: state.detail.epoch,
                watch_generation: state.watch_generation,
                active: private,
            };
            let mut parked = Vec::new();
            for item in state.panel_out.drain(..) {
                batch.push(match item {
                    PanelOut::Get {
                        request,
                        space,
                        panel,
                        from,
                    } => match self.panels.get(&space, &panel) {
                        Ok((view, source)) => panel_answer(request, &view, source, from),
                        Err(error) => DaemonMessage::Error(ErrorMessage {
                            code: panel_error_code(&error),
                            message: error.to_string(),
                            request: Some(request),
                            attachment: None,
                        }),
                    },
                    PanelOut::Manifest(read) => read.answer(&self.panels, reader, false),
                    PanelOut::BoundManifest(mut ask) => {
                        let reading = self.scheduler.manifest_inputs_reading(&ask.read.space);
                        let private = matches!(ask.target, ManifestTarget::Detail { .. });
                        if !private && !ask.waited && !reading {
                            // Ordinary reads that never encountered an input fence still
                            // ask for whatever the panel exposes at the flush.
                            ask.read.answer(&self.panels, reader, false)
                        } else if let Some(refusal) = ask.refusal(&self.panels, reader, state.selected_watch_generation) {
                            refusal
                        } else if reading {
                            if now >= ask.deadline {
                                ask.read.reread_refusal()
                            } else {
                                ask.waited = true;
                                state.held_manifests.push_back(ask);
                                continue;
                            }
                        } else {
                            ask.read.answer(&self.panels, reader, private)
                        }
                    }
                    PanelOut::Kind(ask) => kind_answer(
                        ask,
                        conn,
                        watched,
                        state.watch_generation,
                        &self.terminals,
                        &self.scheduler,
                    ),
                    PanelOut::PairedKind(ask) => match ask.answer(reader) {
                        Some(message) => message,
                        None => {
                            parked.push(ask);
                            continue;
                        }
                    },
                    PanelOut::DetailApproved { reply, activation } => detail_approved_answer(
                        &self.terminals, &self.layouts, &self.scheduler, conn, private,
                        reply, activation,
                    ),
                    PanelOut::DetailApprovalFailed { reply, activation, result } => {
                        let request = reply.request;
                        match detail_approved_answer(&self.terminals, &self.layouts, &self.scheduler, conn, private, reply, activation) {
                            success @ DaemonMessage::Error(_) => success,
                            _ => match result {
                                Some(Err(error)) => detail_error(request, ErrorCode::Internal,
                                    format!("couldn't record the approval in trust.json: {error}; nothing was approved")),
                                _ => detail_error(request, ErrorCode::InvalidRequest, "detail approval was withdrawn before writing"),
                            }
                        }
                    }
                    PanelOut::Error(error) => DaemonMessage::Error(error),
                    PanelOut::Answer(message) => message,
                });
            }
            state.detail.kinds.retain(|ask| match ask.answer(reader) {
                Some(message) => {
                    batch.push(message);
                    false
                }
                None => true,
            });
            state.detail.kinds.extend(parked);
            state.page_asks_due = false;
            state.page_asks.retain(|ask| {
                let page = self.scheduler.page_run(
                    &ask.space,
                    &ask.panel,
                    Audience::Client(conn),
                    ask.generation,
                );
                let answer = page_run_answer(ask.request, &ask.space, &ask.panel, page);
                let pending = answer.is_none();
                batch.extend(answer);
                pending
            });
            state.detail.pages.retain(|ask| {
                let answer = ask.answer(reader);
                let pending = answer.is_none();
                batch.extend(answer);
                pending
            });
            batch.extend(state.mcp_out.drain(..));
            let list_changed = Self::events_list_changed(state, &self.scheduler);
            let mut direct = DirectEventBudget {
                limit: self.options.events.stream_flush_bytes,
                used: 0,
            };
            if list_changed.is_some() {
                let message = crate::mcp_server::list_changed_notification();
                direct.used = message.as_str().len();
                batch.push(DaemonMessage::Mcp(combine_protocol::Mcp { message }));
            }
            push_event_streams(
                &mut self.event_streams,
                &self.bus,
                |space, name| {
                    Some(
                        self.scheduler
                            .plugin_events(space)?
                            .declarations
                            .get(name)?
                            .schema_digest,
                    )
                },
                conn,
                AppendTime {
                    now,
                    time_ms: wall_ms,
                },
                direct,
                &mut batch,
            );
            batch.extend(self.driver.core_mut().pull(conn, max_bytes, now));
            // A result follows the terminal output of this flush, one at most, and only once the
            // writer has written the one before: a batch the writer has taken may still be
            // going out, so this is what keeps terminal output behind at most one result frame
            // of about 1 MiB. The answer counts as unanswered until the writer has written it.
            // The updates of charts and tables, the pages' parts and the app URLs' bytes take
            // turns with the results in that place.
            let mut results = 0;
            if state.results_unwritten.load(Ordering::SeqCst) == 0 {
                let mut turn = state.slot_turn;
                let filled = fill_slot(&mut turn, |kind| match kind {
                    SlotTurn::Results => {
                        let reader = DetailReader {
                            terminals: &self.terminals,
                            layouts: &self.layouts,
                            scheduler: &self.scheduler,
                            conn,
                            epoch: state.detail.epoch,
                            watch_generation: state.watch_generation,
                            active: state.detail.active.as_ref().filter(|_| detail_shown),
                        };
                        let answer =
                            state
                                .result_out
                                .iter()
                                .enumerate()
                                .find_map(|(index, ask)| {
                                    let message = if ask.private.is_some() {
                                        private_result_answer(ask, ask.private_result(reader))?
                                    } else {
                                        result_answer(
                                            panel_world,
                                            &self.layouts,
                                            &self.terminals,
                                            self.stream_host.as_ref(),
                                            conn,
                                            state.selected_watch_generation,
                                            ask,
                                        )
                                    };
                                    Some((index, message))
                                });
                        answer.map_or_else(Vec::new, |(index, answer)| {
                            state.result_out.remove(index);
                            vec![answer]
                        })
                    }
                    SlotTurn::Updates => match &self.stream_host {
                        Some(host) if state.watch_unanswered.is_none() => {
                            let settings = host.settings();
                            let watched = self.layouts.watched(conn);
                            state.data_queue.take_updates(
                                now,
                                host.limits().update_bytes_per_sec,
                                |update| {
                                    watched == Some(&update.key.space)
                                        && streams_result(
                                            &self.scheduler,
                                            &update.key,
                                            update.result_id,
                                        )
                                        && host.sends(update, &settings)
                                },
                            )
                        }
                        _ => Vec::new(),
                    },
                    // A part of a page's file, or what a page saved, is as large as a result. The
                    // app URLs' bytes are fewer while a terminal is in use.
                    SlotTurn::Rest => match self
                        .page_lane
                        .next_part(state, &page_trust)
                        .or_else(|| state.page_data.next())
                    {
                        Some(part) => vec![part],
                        None => Self::stream_parts(state, &batch, now),
                    },
                });
                state.slot_turn = turn;
                if let Some((kind, parts)) = filled {
                    results = 1;
                    state.results_unwritten.fetch_add(1, Ordering::SeqCst);
                    state.slot_has_result = kind == SlotTurn::Results;
                    batch.extend(parts);
                }
            }
            if batch.is_empty() {
                continue;
            }
            let command = WriterCmd::Batch {
                messages: batch,
                results,
            };
            state.batches_unwritten.fetch_add(1, Ordering::SeqCst);
            if state.writer.try_send(command).is_err() {
                state.batches_unwritten.fetch_sub(1, Ordering::SeqCst);
                failed_links.push(conn);
            } else {
                state.detail.retired = None;
                if let Some(snapshot) = changed_detail {
                    if let Some(active) = &mut state.detail.active {
                        active.offers = private_offers(&snapshot);
                        active.sent = snapshot;
                    }
                }
                if let Some((active, plan, _)) = opening {
                    committed.push((conn, active, plan));
                }
                if let (Some(link), Some(digest)) = (&mut state.mcp, list_changed) {
                    link.events_baseline = Some(digest);
                }
            }
        }
        for (conn, space, announcements) in offered {
            if !failed_links.contains(&conn) {
                self.scheduler.note_offered(conn, &space, &announcements);
            }
        }
        for conn in failed_links {
            self.driver.core_mut().disconnect(conn, now);
            self.remove(conn);
        }
        for conn in invalid_snapshots {
            self.withdraw_detail(conn, true);
        }
        for (conn, active, plan) in committed {
            self.withdraw_detail(conn, false);
            if let Some(state) = self.conns.get_mut(&conn) {
                state.detail.active = Some(active);
                self.scheduler.commit_detail(plan);
            }
        }
    }
}

/// The answer to a `get_panel` of a panel the space has.
fn panel_answer(
    request: RequestId,
    view: &PanelView,
    source: &str,
    from: Option<PanelPart>,
) -> DaemonMessage {
    if matches!(view.file.body, PanelBody::File(_)) {
        return match panel_part(request, view, source, from) {
            Ok(part) => DaemonMessage::Panel(part),
            Err(why) => DaemonMessage::Error(invalid_request(request, why.to_owned())),
        };
    }
    match panel_reply(request, view, source) {
        Some(reply) => DaemonMessage::Panel(reply),
        None => DaemonMessage::Error(plugin_panel_get(request, &view.id)),
    }
}

/// The error for a `get_panel` naming a plugin panel: its result is fetched with
/// `get_panel_result`.
fn plugin_panel_get(request: RequestId, panel: &str) -> ErrorMessage {
    invalid_request(
        request,
        format!("the panel {panel} is a plugin panel; get_panel_result fetches its result"),
    )
}

fn invalid_request(request: RequestId, message: String) -> ErrorMessage {
    ErrorMessage {
        code: ErrorCode::InvalidRequest,
        message,
        request: Some(request),
        attachment: None,
    }
}

/// The checks a result, manifest or approval request makes of its space and panel at send time,
/// in order: the host lists the space; the connection watches it; the space has loaded and the
/// panel exists. Returns the current plugin panel revision. A panel that runs no code is
/// refused with `static_text`.
fn plugin_target(
    panels: &PanelStore,
    layouts: &Layouts,
    conn: ConnectionId,
    space: &SpaceId,
    panel: &str,
    static_text: impl FnOnce() -> String,
) -> Result<u64, (ErrorCode, String)> {
    let found = panels.get(space, panel);
    if let Err(error @ PanelApiError::UnknownSpace) = &found {
        return Err((panel_error_code(error), error.to_string()));
    }
    if layouts.watched(conn) != Some(space) {
        return Err((
            ErrorCode::InvalidRequest,
            "the connection isn't watching that space".to_owned(),
        ));
    }
    let (view, _) = found.map_err(|error| (panel_error_code(&error), error.to_string()))?;
    if view.state == PanelState::Removed {
        let error = PanelApiError::Removed { id: view.id };
        return Err((panel_error_code(&error), error.to_string()));
    }
    match view.file.body {
        PanelBody::Plugin(_) => Ok(view.revision),
        PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => {
            Err((ErrorCode::InvalidRequest, static_text()))
        }
    }
}

fn panel_refresh_refusal(panel: &str, why: SelectionRefreshRefusal) -> (ErrorCode, String) {
    use SelectionRefreshRefusal::{Busy, Evaluation, Exhausted, Input};

    let message = match why {
        Exhausted => {
            return (
                ErrorCode::Internal,
                "the daemon has run out of run generations".to_owned(),
            )
        }
        Evaluation(RefreshRefusal::Api(error)) => {
            return (panel_error_code(&error), error.to_string())
        }
        Evaluation(RefreshRefusal::Pending) => {
            "the space's settings and plugin lockfile are still being read; try again".to_owned()
        }
        Evaluation(RefreshRefusal::Untrusted) => format!("the panel {panel} isn't approved"),
        Evaluation(
            RefreshRefusal::PluginUnavailable(message) | RefreshRefusal::InvalidParams(message),
        ) => message,
        Evaluation(RefreshRefusal::NotPluginPanel | RefreshRefusal::FollowedInputRequired)
        | Input(_)
        | Busy => format!("the panel {panel} can't refresh the connection's current result"),
    };
    (ErrorCode::InvalidRequest, message)
}

fn no_manifest_yet(panel: &str, why: &str) -> String {
    format!("the panel {panel} has no execution manifest yet: {why}")
}

fn detail_kind_grants(
    scheduler: &Scheduler,
    space: &SpaceId,
    conn: ConnectionId,
    active: &ActiveDetail,
    hash: &str,
) -> Vec<DetailKindGrant> {
    let survives = |proof| matches!(proof, Ok(_) | Err(SelectionReadRefusal::NotReady));
    let results: Vec<_> = active
        .offers
        .iter()
        .filter_map(|(panel, offer)| {
            let first = offer.first_page();
            let ids: Vec<_> = std::iter::once(&offer.result_id)
                .chain(&offer.later_pages)
                .copied()
                .filter(|id| {
                    survives(
                        scheduler.detail_offered_result_kind(space, conn, panel, first, *id, hash),
                    )
                })
                .collect();
            (!ids.is_empty()).then(|| DetailKindGrant::Results {
                panel: panel.clone(),
                first,
                ids,
            })
        })
        .collect();
    // GetKind has no panel or result ID. A captured result grant must not turn into
    // an independent fill grant merely because a new draw has the same hash.
    if !results.is_empty() {
        return results;
    }
    active
        .sent
        .views
        .iter()
        .filter_map(|view| {
            let kind = view.plugin.kind.as_ref().filter(|kind| kind.hash == hash)?;
            survives(scheduler.detail_advertised_kind(space, conn, &view.panel, kind)).then(|| {
                DetailKindGrant::Advertised {
                    panel: view.panel.clone(),
                    kind: kind.clone(),
                }
            })
        })
        .collect()
}

fn kind_answer(
    ask: KindOut,
    conn: ConnectionId,
    watched: Option<&SpaceId>,
    watch_generation: u64,
    terminals: &TerminalList,
    scheduler: &Scheduler,
) -> DaemonMessage {
    let KindOut {
        get: GetKind { request, hash },
        space,
        watch_generation: admitted,
    } = ask;
    let invalid =
        |message: &str| DaemonMessage::Error(invalid_request(request, message.to_owned()));
    if !is_hex_hash(&hash) {
        return invalid("the kind hash must be 64 lowercase hexadecimal digits");
    }
    let not_watching = || invalid("the connection isn't watching that space");
    let Some(space) = space else {
        return not_watching();
    };
    if !terminals.space_listed(&space) {
        return DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::UnknownSpace,
            message: "the host lists no such space".to_owned(),
            request: Some(request),
            attachment: None,
        });
    }
    if watched != Some(&space) || watch_generation != admitted {
        return not_watching();
    }
    let definition = scheduler.client_kind_definition(&space, conn, &hash);
    let Some(definition) = definition else {
        return invalid("the kind definition is not available");
    };
    kind_reply(request, hash, definition.clone())
}

fn page_run_answer(
    request: RequestId,
    space: &SpaceId,
    panel: &str,
    page: PageRunState,
) -> Option<DaemonMessage> {
    let outcome = match page {
        PageRunState::Pending => return None,
        PageRunState::Published(result_id) => PageRequestedOutcome::Published { result_id },
        PageRunState::Failed { code, message } => PageRequestedOutcome::Failed {
            code: if is_failed_code(&code) {
                code
            } else {
                "failed".to_owned()
            },
            message,
        },
        PageRunState::Superseded => PageRequestedOutcome::Superseded,
    };
    Some(DaemonMessage::PageRequested(PageRequested {
        request,
        space: space.0.clone(),
        panel: panel.to_owned(),
        outcome,
    }))
}

fn kind_reply(request: RequestId, hash: String, definition: KindDefinition) -> DaemonMessage {
    let reply = DaemonMessage::Kind(Kind {
        request,
        hash,
        definition,
    });
    if reply.encode().is_ok() {
        reply
    } else {
        DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: "the kind definition is larger than one frame".to_owned(),
            request: Some(request),
            attachment: None,
        })
    }
}

/// Whether a failed page run's code may go on the wire: `[a-z][a-z0-9_]{0,63}`.
fn is_failed_code(code: &str) -> bool {
    code.len() <= 64
        && code.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && code
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// What a refused `request_page` is answered with. The refusals a client can act on are the
/// semantic `page_requested` ones; a panel the request can't name or a daemon fault is an
/// `error`.
fn page_refusal_answer(
    request: RequestId,
    space: &SpaceId,
    panel: &str,
    refusal: &PageRefusal,
) -> DaemonMessage {
    let error = |code, message: String| {
        DaemonMessage::Error(ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        })
    };
    let refused = |code, message: String| {
        DaemonMessage::PageRequested(PageRequested {
            request,
            space: space.0.clone(),
            panel: panel.to_owned(),
            outcome: PageRequestedOutcome::Refused { code, message },
        })
    };
    let not_runnable = |message: String| refused(PageRefusalCode::NotRunnable, message);
    match refusal {
        PageRefusal::NotPaged => refused(
            PageRefusalCode::NotPaged,
            format!("the panel {panel} doesn't page"),
        ),
        PageRefusal::NotOffered => refused(
            PageRefusalCode::NotOffered,
            "the cursor isn't the panel's next page; the list has changed since it was shown"
                .to_owned(),
        ),
        PageRefusal::Busy => refused(
            PageRefusalCode::Busy,
            "the panel is running; load more when it finishes".to_owned(),
        ),
        PageRefusal::Full => refused(
            PageRefusalCode::Full,
            format!("the panel already keeps {PAGES_MAX} later pages; refresh it to start again"),
        ),
        PageRefusal::Evaluation(RefreshRefusal::Pending) => not_runnable(
            "the space's settings and plugin lockfile are still being read; try again".to_owned(),
        ),
        PageRefusal::Evaluation(RefreshRefusal::Untrusted) => {
            not_runnable(format!("the panel {panel} isn't approved"))
        }
        PageRefusal::Evaluation(
            RefreshRefusal::PluginUnavailable(message) | RefreshRefusal::InvalidParams(message),
        ) => not_runnable(message.clone()),
        PageRefusal::Evaluation(RefreshRefusal::FollowedInputRequired) => not_runnable(format!(
            "the panel {panel} follows a selection this connection doesn't hold"
        )),
        PageRefusal::Evaluation(RefreshRefusal::Api(_)) => error(
            ErrorCode::UnknownPanel,
            format!("the space has no panel {panel}"),
        ),
        PageRefusal::Evaluation(RefreshRefusal::NotPluginPanel) => error(
            ErrorCode::InvalidRequest,
            format!("the panel {panel} has no loader result; get_panel fetches it"),
        ),
        PageRefusal::Input(SelectionReadRefusal::NotReady) => {
            not_runnable("the space's selection bindings are still loading; try again".to_owned())
        }
        PageRefusal::Input(_) => not_runnable(format!(
            "the panel {panel} has no current result for this connection"
        )),
        PageRefusal::Exhausted => error(
            ErrorCode::Internal,
            "the daemon has run out of run generations".to_owned(),
        ),
    }
}

fn private_result_answer(ask: &ResultOut, result: PrivateResult<'_>) -> Option<DaemonMessage> {
    Some(match result {
        PrivateResult::Waiting => return None,
        PrivateResult::Current(good) => {
            panel_result(ask.request, &ask.space, &ask.panel, good, None)
                .map(DaemonMessage::PanelResult)
                .unwrap_or_else(|why| {
                    detail_error(ask.request, ErrorCode::Internal, why.to_string())
                })
        }
        PrivateResult::Gone => detail_error(
            ask.request,
            ErrorCode::ResultGone,
            format!("the result {} is no longer offered", ask.result_id),
        ),
        PrivateResult::Refused(code, message) => detail_error(ask.request, code, message),
    })
}

/// The answer to an ordinary `get_panel_result`, read from the scheduler at the flush.
fn result_answer(
    world: PanelReadWorld<'_>,
    layouts: &Layouts,
    terminals: &TerminalList,
    streams: Option<&StreamHost>,
    conn: ConnectionId,
    selected_watch_generation: u64,
    ask: &ResultOut,
) -> DaemonMessage {
    let PanelReadWorld {
        panels,
        scheduler,
        now,
        ..
    } = world;
    let ResultOut {
        request,
        space,
        panel,
        result_id,
        selected_watch_generation: admitted_watch,
        offer,
        ..
    } = ask;
    let (request, result_id) = (*request, *result_id);
    let refused = |code, message| {
        DaemonMessage::Error(ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        })
    };
    let no_result = || format!("the panel {panel} has no loader result; get_panel fetches it");
    if !terminals.space_listed(space) {
        return refused(
            ErrorCode::UnknownSpace,
            "the host lists no such space".to_owned(),
        );
    }
    if is_reviews(panel) {
        if let Err((code, message)) = reviews_target(scheduler, layouts, conn, space, panel) {
            return refused(code, message);
        }
        let Some(good) = scheduler
            .reviews_result(space, panel)
            .filter(|good| good.result_id == result_id)
        else {
            return refused(
                ErrorCode::ResultGone,
                format!("the result {result_id} is no longer the panel's current result"),
            );
        };
        return match panel_result(request, space, panel, good, None) {
            Ok(result) => DaemonMessage::PanelResult(result),
            Err(detail) => refused(
                ErrorCode::Internal,
                format!("the result of panel {panel} can't be sent: {detail}"),
            ),
        };
    }
    if let Err((code, message)) = plugin_target(panels, layouts, conn, space, panel, no_result) {
        return refused(code, message);
    }
    let dependent = scheduler.is_dependent(space, panel);
    if dependent {
        // A selected pull, of the first page or of a later page the offer listed, is tied to
        // that offer and to the watch it was admitted under (Version 20, Selected result pulls).
        let announcements = scheduler.client_announcements(space, conn, now);
        let actual = announcements.get(panel).and_then(|announced| {
            let result = announced.result.as_ref()?;
            let revision = panels.get(space, panel).ok()?.0.revision;
            Some((
                revision,
                result.target_generation.unwrap_or(result.generation),
                result.result_id,
            ))
        });
        let current = actual.is_some() && offer.as_ref().map(ResultOffer::first_page) == actual;
        if !current || *admitted_watch != selected_watch_generation {
            return refused(
                ErrorCode::ResultGone,
                format!("the result {result_id} is no longer the panel's current result"),
            );
        }
    }
    if let Some(good) = scheduler.kept_page(space, panel, Audience::Client(conn), result_id) {
        return match panel_result(request, space, panel, good, None) {
            Ok(result) => DaemonMessage::PanelResult(result),
            Err(detail) => refused(
                ErrorCode::Internal,
                format!("the result of panel {panel} can't be sent: {detail}"),
            ),
        };
    }
    let good = if dependent {
        scheduler
            .current_client_result(space, panel, conn, result_id)
            .ok()
    } else {
        scheduler.current_result(space, panel, result_id).ok()
    };
    let stream = good
        .filter(|_| !dependent)
        .zip(PanelId::new(panel.as_str()).ok())
        .and_then(|(good, panel)| {
            let space = space.clone();
            streams?.result(&StreamKey { space, panel }, result_id, &good.text)
        });
    match good {
        Some(good) => match panel_result(request, space, panel, good, stream) {
            Ok(result) => DaemonMessage::PanelResult(result),
            Err(detail) => refused(
                ErrorCode::Internal,
                format!("the result of panel {panel} can't be sent: {detail}"),
            ),
        },
        None => refused(
            ErrorCode::ResultGone,
            format!("the result {result_id} is no longer the panel's current result"),
        ),
    }
}

/// One queued append as the `panel_result_append` it goes out as. Records are joined as the
/// exact JSON text of an array.
fn append_message(key: &StreamKey, append: AppendMessage) -> Option<DaemonMessage> {
    let records: Vec<&str> = append.records.iter().map(|record| &**record).collect();
    let records = RecordsJson::new(format!("[{}]", records.join(","))).ok()?;
    Some(DaemonMessage::PanelResultAppend(PanelResultAppend {
        space: key.space.0.clone(),
        panel: key.panel.as_str().to_owned(),
        result_id: append.result_id,
        from_seq: append.from_seq,
        records,
        lines_dropped: append.lines_dropped,
        kept: None,
        updated_ms: None,
    }))
}

impl ManifestRequest {
    fn check_space(&self, terminals: &TerminalList) -> Result<(), (ErrorCode, &'static str)> {
        if terminals.space_listed(&self.space) {
            Ok(())
        } else {
            Err((ErrorCode::UnknownSpace, "the host lists no such space"))
        }
    }

    fn plugin_revision(
        &self,
        terminals: &TerminalList,
        panels: &PanelStore,
        layouts: &Layouts,
        scheduler: &Scheduler,
        conn: ConnectionId,
    ) -> Result<u64, (ErrorCode, String)> {
        self.check_space(terminals)
            .map_err(|(code, message)| (code, message.to_owned()))?;
        if is_reviews(&self.panel) {
            return reviews_target(scheduler, layouts, conn, &self.space, &self.panel);
        }
        plugin_target(panels, layouts, conn, &self.space, &self.panel, || {
            format!(
                "the panel {} runs no code; it has no execution manifest",
                self.panel
            )
        })
    }

    fn error(&self, code: ErrorCode, message: impl Into<String>) -> DaemonMessage {
        detail_error(self.request, code, message)
    }

    fn reread_refusal(&self) -> DaemonMessage {
        self.error(
            ErrorCode::InvalidRequest,
            no_manifest_yet(&self.panel, Scheduler::MANIFEST_INPUTS_READING),
        )
    }

    fn manifest_refusal(&self, why: ManifestRefusal, private: bool) -> DaemonMessage {
        match why {
            ManifestRefusal::NotPluginPanel if private => self.error(
                ErrorCode::UnknownPanel,
                "the detail panel is no longer available",
            ),
            ManifestRefusal::NotPluginPanel => self.error(
                ErrorCode::InvalidRequest,
                no_manifest_yet(&self.panel, MANIFEST_STILL_READING),
            ),
            ManifestRefusal::NoManifest(why) => self.error(
                ErrorCode::InvalidRequest,
                no_manifest_yet(&self.panel, &why),
            ),
        }
    }

    fn answer(
        &self,
        panels: &PanelStore,
        reader: DetailReader<'_>,
        private: bool,
    ) -> DaemonMessage {
        let view = if private {
            reader
                .scheduler
                .detail_manifest(&self.space, reader.conn, &self.panel)
        } else {
            if let Err((code, message)) = self.plugin_revision(
                reader.terminals,
                panels,
                reader.layouts,
                reader.scheduler,
                reader.conn,
            ) {
                return self.error(code, message);
            }
            reader
                .scheduler
                .execution_manifest(&self.space, &self.panel)
        };
        match view {
            Ok(view) => DaemonMessage::ExecutionManifest(execution_manifest_reply(
                self.request,
                &self.space,
                &self.panel,
                view,
            )),
            Err(why) => self.manifest_refusal(why, private),
        }
    }
}

impl ManifestAsk {
    /// Verify the intake scope and publication, even when the manifest isn't readable yet.
    /// The private scope is the one allowed by this batch, not a prepared replacement.
    fn refusal(
        &self,
        panels: &PanelStore,
        reader: DetailReader<'_>,
        watch: u64,
    ) -> Option<DaemonMessage> {
        let read = &self.read;
        let identity = match self.target {
            ManifestTarget::Panel(revision) => {
                let live = match read.plugin_revision(
                    reader.terminals,
                    panels,
                    reader.layouts,
                    reader.scheduler,
                    reader.conn,
                ) {
                    Ok(live) => live,
                    Err((code, message)) => return Some(read.error(code, message)),
                };
                (live == revision)
                    .then(|| {
                        reader
                            .scheduler
                            .manifest_identity(&read.space, &read.panel, revision)
                    })
                    .flatten()
            }
            ManifestTarget::Detail { activation, epoch } => {
                if let Err((code, message)) = detail_scope(
                    reader.terminals,
                    reader.layouts,
                    reader.conn,
                    &read.space,
                    &read.panel,
                    reader
                        .active
                        .filter(|active| active.epoch == epoch && reader.epoch == epoch),
                    Some(activation),
                ) {
                    return Some(read.error(code, message));
                }
                reader
                    .scheduler
                    .detail_manifest_identity(&read.space, reader.conn, &read.panel)
            }
        };
        if self.watch != watch {
            return Some(read.error(
                ErrorCode::InvalidRequest,
                "the connection's watch of that space changed; request the manifest again",
            ));
        }
        if identity.is_some_and(|current| Arc::ptr_eq(&current, &self.identity)) {
            return None;
        }
        if !self.waited && matches!(self.target, ManifestTarget::Detail { .. }) {
            let why = reader
                .scheduler
                .detail_manifest(&read.space, reader.conn, &read.panel)
                .err();
            return Some(why.map_or_else(
                || {
                    read.error(
                        ErrorCode::ManifestChanged,
                        "the execution manifest changed before it could be read",
                    )
                },
                |why| read.manifest_refusal(why, true),
            ));
        }
        Some(read.error(ErrorCode::InvalidRequest, format!(
            "the execution manifest of panel {} changed before it could be read; request it again", read.panel,
        )))
    }
}

fn detail_approval_refusal(
    request: RequestId,
    panel: &str,
    refusal: ApproveRefusal,
) -> DaemonMessage {
    match refusal {
        ApproveRefusal::Changed => detail_error(
            request,
            ErrorCode::ManifestChanged,
            "the execution manifest changed since it was shown; review it again",
        ),
        ApproveRefusal::NoManifest(why) => detail_error(
            request,
            ErrorCode::InvalidRequest,
            no_manifest_yet(panel, &why),
        ),
        ApproveRefusal::NotPluginPanel => detail_error(
            request,
            ErrorCode::UnknownPanel,
            "the detail panel is no longer available",
        ),
    }
}

fn detail_approved_answer(
    terminals: &TerminalList,
    layouts: &Layouts,
    scheduler: &Scheduler,
    conn: ConnectionId,
    active: Option<&ActiveDetail>,
    reply: PanelApproved,
    activation: RequestId,
) -> DaemonMessage {
    let space = SpaceId(reply.space.clone());
    if let Err((code, message)) = detail_scope(
        terminals,
        layouts,
        conn,
        &space,
        &reply.panel,
        active,
        Some(activation),
    ) {
        return detail_error(reply.request, code, message);
    }
    match scheduler.approve_detail(&space, conn, &reply.panel, &reply.manifest_hash, 0) {
        Ok(_) => DaemonMessage::PanelApproved(reply),
        Err(refusal) => detail_approval_refusal(reply.request, &reply.panel, refusal),
    }
}

/// Whether `hash` is 64 lowercase hex digits.
fn is_hex_hash(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

/// Whether a `panels` push is due: the watched space's panels changed, the connection's watch
/// has been answered, and that answer did not already carry the list. A push never precedes
/// the `layout` that answers the connection's watch.
fn panels_push_due(
    stale: bool,
    watch_unanswered: Option<RequestId>,
    answered_now: bool,
    watching: bool,
) -> bool {
    stale && watch_unanswered.is_none() && !answered_now && watching
}

/// The `space_plugins` message for `space` with `request`, from the pass's cached listing.
fn plugins_message(
    scheduler: &Scheduler,
    listings: &mut BTreeMap<SpaceId, SpaceListing>,
    space: &SpaceId,
    request: Option<RequestId>,
) -> DaemonMessage {
    let listing = listings
        .entry(space.clone())
        .or_insert_with(|| scheduler.plugin_listing(space));
    space_plugins(request, space, listing)
}

/// The listing a message carries, if it is one rather than the error that replaces an
/// unframeable one.
fn sent_listing(message: &DaemonMessage) -> Option<SpacePlugins> {
    match message {
        DaemonMessage::SpacePlugins(plugins) => Some(plugins.clone()),
        _ => None,
    }
}

/// Whether two listings say the same, whatever request each answers.
fn same_listing(a: Option<&SpacePlugins>, b: Option<&SpacePlugins>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => {
            SpacePlugins {
                request: None,
                ..a.clone()
            } == SpacePlugins {
                request: None,
                ..b.clone()
            }
        }
        _ => false,
    }
}

/// A connection's `panels` for a space in one flush pass: the message, whether it is the
/// loading form, and the plugin panels' announcements it carries.
type PanelsBody = (Panels, bool, BTreeMap<String, PanelAnnouncement>);

/// The `panels` message for `space` with `request`, and whether it is the loading form, which
/// the connection is then owed a replacement for. What it announces is added to `offered`.
fn panels_for(
    world: PanelReadWorld<'_>,
    bodies: &mut BTreeMap<(SpaceId, ConnectionId), PanelsBody>,
    offered: &mut Vec<(ConnectionId, SpaceId, BTreeMap<String, PanelAnnouncement>)>,
    conn: ConnectionId,
    state: &mut ConnState,
    space: &SpaceId,
    request: Option<RequestId>,
) -> Panels {
    let PanelReadWorld {
        panels,
        scheduler,
        settings,
        pages,
        now,
    } = world;
    let (body, loading, announced) = bodies
        .entry((space.clone(), conn))
        .or_insert_with(|| panels_body(panels, scheduler, settings, pages, space, conn, now));
    offered.push((conn, space.clone(), announced.clone()));
    state.panels_loading_sent = *loading;
    state.panels_sent = Some(body.clone());
    state.result_offers = body
        .panels
        .iter()
        .filter_map(|panel| {
            let result = panel.plugin.as_ref()?.announcement.as_ref()?;
            Some((
                panel.id.clone(),
                ResultOffer {
                    revision: panel.revision,
                    target_generation: result.target_generation.unwrap_or(result.generation),
                    result_id: result.result_id,
                    later_pages: result.later_pages.clone(),
                },
            ))
        })
        .collect();
    Panels {
        request,
        ..body.clone()
    }
}

fn panels_body(
    panels: &PanelStore,
    scheduler: &Scheduler,
    settings: Option<&HostSettings>,
    pages: &WebPages,
    space: &SpaceId,
    conn: ConnectionId,
    now: Millis,
) -> PanelsBody {
    match panels.list(space) {
        Ok(_) if !scheduler.selection_loaded(space) => {
            (panels_loading(None, space), true, BTreeMap::new())
        }
        Ok(list) => {
            let announced = scheduler.client_announcements(space, conn, now);
            (
                panels_message_with_settings(None, space, list, &announced, settings, pages),
                false,
                announced,
            )
        }
        Err(PanelApiError::SpaceLoading | PanelApiError::UnknownSpace) => {
            (panels_loading(None, space), true, BTreeMap::new())
        }
        Err(error) => (
            Panels {
                request: None,
                space: space.0.clone(),
                panels: Vec::new(),
                closed: Vec::new(),
                skipped: Vec::new(),
                error: Some(error.to_string()),
            },
            false,
            BTreeMap::new(),
        ),
    }
}

/// The space's layout as a message, answering `request` or pushed when it is `None`. Nothing
/// before the space's first read.
fn layout_message(
    layouts: &Layouts,
    space: &SpaceId,
    request: Option<RequestId>,
) -> Option<DaemonMessage> {
    let status = layouts.status(space)?;
    Some(match layout_snapshot(space, &status) {
        Ok(layout) => DaemonMessage::Layout(Layout { request, layout }),
        Err(error) => DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: format!("cannot send the layout: {error}"),
            request,
            attachment: None,
        }),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(feature = "test-support")]
    use crate::core::RecordType;

    #[tokio::test]
    async fn management_directory_wait_can_end_before_its_worker_slot_is_free() {
        use crate::ports::{DirectoryRead, HostDirectory};

        struct HeldDirectory {
            entered: Mutex<Option<oneshot::Sender<()>>>,
            release: Mutex<thread_channel::Receiver<()>>,
        }

        impl HostDirectories for HeldDirectory {
            fn read(
                &self,
                _: String,
                _: DirectoryRead,
            ) -> Result<HostDirectory, SpaceManagementRefusalCode> {
                self.entered
                    .lock()
                    .unwrap()
                    .take()
                    .unwrap()
                    .send(())
                    .unwrap();
                let _ = self.release.lock().unwrap().recv();
                Err(SpaceManagementRefusalCode::Unavailable)
            }
        }

        let (entered, wait) = oneshot::channel();
        let (release, held) = thread_channel::channel();
        let workers = Arc::new(Semaphore::new(1));
        let reader = management_directories(
            Arc::new(HeldDirectory {
                entered: Mutex::new(Some(entered)),
                release: Mutex::new(held),
            }),
            Arc::clone(&workers).try_acquire_owned().unwrap(),
        );
        let task = tokio::spawn(reader("/work".into(), DirectoryRead::Check));
        drop(reader);
        wait.await.unwrap();
        task.abort();
        assert!(matches!(task.await, Err(error) if error.is_cancelled()));
        assert!(
            workers.try_acquire().is_err(),
            "the blocking read still has its worker"
        );
        release.send(()).unwrap();
        let _worker = workers.acquire().await.unwrap();
    }

    fn refusal_answer(refusal: PageRefusal) -> DaemonMessage {
        page_refusal_answer(
            RequestId(31),
            &SpaceId("/work".to_owned()),
            "issues",
            &refusal,
        )
    }

    fn refused(code: PageRefusalCode, message: &str) -> DaemonMessage {
        DaemonMessage::PageRequested(PageRequested {
            request: RequestId(31),
            space: "/work".to_owned(),
            panel: "issues".to_owned(),
            outcome: PageRequestedOutcome::Refused {
                code,
                message: message.to_owned(),
            },
        })
    }

    fn errored(code: ErrorCode, message: &str) -> DaemonMessage {
        DaemonMessage::Error(ErrorMessage {
            code,
            message: message.to_owned(),
            request: Some(RequestId(31)),
            attachment: None,
        })
    }

    #[test]
    fn a_panel_that_does_not_page_is_refused_not_paged() {
        assert_eq!(
            refusal_answer(PageRefusal::NotPaged),
            refused(PageRefusalCode::NotPaged, "the panel issues doesn't page")
        );
    }

    #[test]
    fn a_cursor_that_is_not_offered_is_refused_not_offered() {
        assert_eq!(
            refusal_answer(PageRefusal::NotOffered),
            refused(
                PageRefusalCode::NotOffered,
                "the cursor isn't the panel's next page; the list has changed since it was shown"
            )
        );
    }

    #[test]
    fn a_running_panel_is_refused_busy() {
        assert_eq!(
            refusal_answer(PageRefusal::Busy),
            refused(
                PageRefusalCode::Busy,
                "the panel is running; load more when it finishes"
            )
        );
    }

    #[test]
    fn a_full_panel_is_refused_full() {
        assert_eq!(
            refusal_answer(PageRefusal::Full),
            refused(
                PageRefusalCode::Full,
                "the panel already keeps 64 later pages; refresh it to start again"
            )
        );
    }

    #[test]
    fn a_pending_evaluation_is_refused_not_runnable() {
        assert_eq!(
            refusal_answer(PageRefusal::Evaluation(RefreshRefusal::Pending)),
            refused(
                PageRefusalCode::NotRunnable,
                "the space's settings and plugin lockfile are still being read; try again"
            )
        );
    }

    #[test]
    fn an_unapproved_panel_is_refused_not_runnable() {
        assert_eq!(
            refusal_answer(PageRefusal::Evaluation(RefreshRefusal::Untrusted)),
            refused(
                PageRefusalCode::NotRunnable,
                "the panel issues isn't approved"
            )
        );
    }

    #[test]
    fn an_unavailable_plugin_or_invalid_params_are_refused_with_their_message() {
        for refusal in [
            RefreshRefusal::PluginUnavailable("the plugin gh isn't installed".to_owned()),
            RefreshRefusal::InvalidParams("the parameter state isn't valid".to_owned()),
        ] {
            let message = match &refusal {
                RefreshRefusal::PluginUnavailable(message)
                | RefreshRefusal::InvalidParams(message) => message.clone(),
                _ => unreachable!(),
            };
            assert_eq!(
                refusal_answer(PageRefusal::Evaluation(refusal)),
                refused(PageRefusalCode::NotRunnable, &message)
            );
        }
    }

    #[test]
    fn a_followed_input_this_connection_lacks_is_refused_not_runnable() {
        assert_eq!(
            refusal_answer(PageRefusal::Evaluation(
                RefreshRefusal::FollowedInputRequired
            )),
            refused(
                PageRefusalCode::NotRunnable,
                "the panel issues follows a selection this connection doesn't hold"
            )
        );
    }

    #[test]
    fn an_unknown_panel_is_an_unknown_panel_error() {
        assert_eq!(
            refusal_answer(PageRefusal::Evaluation(RefreshRefusal::Api(
                PanelApiError::UnknownPanel {
                    id: "issues".to_owned()
                }
            ))),
            errored(ErrorCode::UnknownPanel, "the space has no panel issues")
        );
    }

    #[test]
    fn a_panel_with_no_loader_is_an_invalid_request_error() {
        assert_eq!(
            refusal_answer(PageRefusal::Evaluation(RefreshRefusal::NotPluginPanel)),
            errored(
                ErrorCode::InvalidRequest,
                "the panel issues has no loader result; get_panel fetches it"
            )
        );
    }

    #[test]
    fn selection_bindings_still_loading_are_refused_not_runnable() {
        assert_eq!(
            refusal_answer(PageRefusal::Input(SelectionReadRefusal::NotReady)),
            refused(
                PageRefusalCode::NotRunnable,
                "the space's selection bindings are still loading; try again"
            )
        );
    }

    #[test]
    fn any_other_input_refusal_is_refused_not_runnable_with_no_current_result() {
        for refusal in [
            SelectionReadRefusal::InvalidInput,
            SelectionReadRefusal::Gone,
        ] {
            assert_eq!(
                refusal_answer(PageRefusal::Input(refusal)),
                refused(
                    PageRefusalCode::NotRunnable,
                    "the panel issues has no current result for this connection"
                )
            );
        }
    }

    #[test]
    fn run_generations_running_out_is_an_internal_error() {
        assert_eq!(
            refusal_answer(PageRefusal::Exhausted),
            errored(
                ErrorCode::Internal,
                "the daemon has run out of run generations"
            )
        );
    }

    #[test]
    fn only_lowercase_identifiers_go_out_as_a_failed_pages_code() {
        assert!(is_failed_code("loader_failed"));
        assert!(is_failed_code(&"a".repeat(64)));
        for code in ["", "Loader", "1a", "a-b", "a b", &"a".repeat(65)] {
            assert!(!is_failed_code(code), "{code}");
        }
    }

    #[cfg(feature = "test-support")]
    thread_local! {
        pub(super) static SERVER_CAPTURE: std::cell::RefCell<Option<oneshot::Sender<Server>>> =
            const { std::cell::RefCell::new(None) };
    }

    #[cfg(feature = "test-support")]
    pub(in crate::rpc::server) mod acceptance {
        use super::*;
        use crate::core::{
            DependentCacheLimits, PanelFolder, PanelRead, SchedulerSettings, PANEL_FILE,
        };
        use crate::model::{PluginPanelFile, PluginRef, Scope, SpawnSpec};
        use crate::ports::FileStore;
        use crate::testing::{
            FakeBackend, FakeCallerIdentity, FakeConfig, FakeDiagramCheck, FakeMonotonic,
            FakeWallClock, FixedHostTrust, HeldLoaderEngine, MemoryFileStore, MemoryScratchStore,
            ShortTempDir, START_WALL_MS, TEST_TIMING,
        };
        use combine_protocol::ManagedSpace;
        use serde_json::{json, Value};

        pub(in crate::rpc::server) struct Rig {
            pub(in crate::rpc::server) server: Server,
            pub(in crate::rpc::server) space: SpaceId,
            store: Arc<MemoryFileStore>,
            trust: Arc<FixedHostTrust>,
            engine: HeldLoaderEngine,
            peers: Vec<StdUnixStream>,
            _dir: ShortTempDir,
        }

        #[derive(Clone, Copy, Debug)]
        enum CreateRoute {
            Mcp,
            Picker,
        }

        impl Drop for Rig {
            fn drop(&mut self) {
                self.server.close_all();
            }
        }

        impl Rig {
            pub(in crate::rpc::server) async fn new() -> Self {
                Self::with_issue_paging(None).await
            }

            async fn with_issue_paging(page_cache_entries: Option<usize>) -> Self {
                let reference = RecordTypeRegistry::shipped()
                    .unwrap()
                    .schema(RecordType::Issue)
                    .json()["properties"]["ref"]
                    .clone();
                Self::with_issue_source(reference, page_cache_entries, false).await
            }

            async fn with_issue_selection_schema(schema: Value) -> Self {
                Self::with_issue_source(schema, None, false).await
            }

            async fn with_issue_view(schema: Value, emits: bool) -> Self {
                Self::with_issue_source(schema, None, emits).await
            }

            async fn with_issue_source(
                schema: Value,
                page_cache_entries: Option<usize>,
                emits: bool,
            ) -> Self {
                let dir = ShortTempDir::new();
                let space = SpaceId(dir.path().join("work").to_str().unwrap().to_owned());
                std::fs::create_dir_all(&space.0).unwrap();
                let (backend, _) = FakeBackend::new(FakeConfig::default());
                backend
                    .spawn(SpawnSpec {
                        argv: vec!["sh".to_owned()],
                        cwd: space.0.clone(),
                        env: BTreeMap::new(),
                        labels: BTreeMap::new(),
                        group: None,
                        cols: 80,
                        rows: 24,
                    })
                    .await
                    .unwrap();
                let store = Arc::new(MemoryFileStore::new());
                let trust = Arc::new(FixedHostTrust::new());
                let engine = HeldLoaderEngine::new();
                let view = if emits {
                    json!({"node":"table","paging":"infinite","columns":[
                        {"label":"Title","cell":{"node":"text","value":"{/title}"}}
                    ]})
                } else {
                    json!({})
                };
                let mut setter = json!({
                    "version":1, "title":"Issues", "record":"combine/issue@1", "view":view,
                    "selection":{"sets":"selected_issue","value":"/ref","schema":schema}
                });
                if emits || page_cache_entries.is_some() {
                    setter["paging"] = json!({"mode":"append","key":"/ref"});
                }
                let wrong = json!({
                    "version":1, "title":"Wrong", "record":"combine/log@1", "view":{},
                    "selection":{"sets":"selected_issue","value":"/text","schema":{"type":"string"}}
                })
                .to_string();
                let popup_kind = if page_cache_entries.is_some() {
                    "combine@1/diff"
                } else {
                    "combine@1/issue-detail"
                };
                let detail_view = if emits {
                    json!({"node":"text","value":"Detail"})
                } else {
                    json!({})
                };
                let detail = json!({"version":1,"title":"Detail","record":"combine/log@1","view":detail_view});
                let mut manifest: Value = serde_json::from_str(&r#"{"version":1,"name":"focus","release":"1.0.0","kinds":["issue","wrong","detail"],
                      "detail_panels":[{"source":"issues","targets":["popup"]}],"panels":{
                        "issues":{"title":"Issues","kind":"focus@1/issue","loader":"l.js"},
                        "popup":{"title":"Issue popup","kind":"POPUP_KIND","reads":["focus@1/issue"],"loader":"l.js",
                          "params":{"type":"object","additionalProperties":false,"properties":{"mode":{"type":"string","default":"before","x-combine-setting":"focus.mode"}}}},
                        "checks":{"title":"Checks","kind":"combine@1/checks","loader":"l.js"},
                        "detail":{"title":"Detail","kind":"focus@1/detail","reads":["focus@1/issue"],"loader":"l.js","refresh":{"interval_secs":60}},
                        "wrong":{"title":"Wrong","kind":"focus@1/wrong","loader":"l.js"},
                        "log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#.replace("POPUP_KIND", popup_kind)).unwrap();
                if emits {
                    manifest["events"] = json!({"chosen":{
                        "description":"Chosen", "emitters":["view"],
                        "schema":{"type":"object","additionalProperties":false}
                    }});
                }
                trust.install(
                    Scope::Host,
                    &[
                        ("plugin.json", &manifest.to_string()),
                        ("l.js", "export default function load() { return []; }"),
                        ("kinds/issue.json", &setter.to_string()),
                        ("kinds/wrong.json", &wrong),
                        ("kinds/detail.json", &detail.to_string()),
                    ],
                );
                for (panel, plugin) in [
                    ("issues", "issues"),
                    ("detail", "detail"),
                    ("shared", "log"),
                ] {
                    store.write_outside(
                        &space,
                        &format!("panels/{panel}/panel.json"),
                        json!({"version":1,"plugin":format!("focus@1/{plugin}")})
                            .to_string()
                            .into_bytes(),
                    );
                }
                let (ids, base) = IdReservation::start(&dir.path().join("ids.json")).unwrap();
                let mut parts = crate::wiring::server_parts_with_panels(
                    backend.clone(),
                    base,
                    HostId("test".to_owned()),
                    ids,
                    store.clone(),
                    Default::default(),
                    crate::wiring::panels::PanelParts {
                        diagram_check: Arc::new(FakeDiagramCheck::new()),
                        wall_clock: Arc::new(FakeWallClock::new(START_WALL_MS)),
                        scratch: Arc::new(MemoryScratchStore::new()),
                        timing: TEST_TIMING,
                        loader: Arc::new(engine.clone()),
                    },
                )
                .unwrap();
                parts.host_trust = trust.clone();
                parts.caller_identity = Some(Arc::new(FakeCallerIdentity::new(None)));
                let watched = watch_backend(&*backend).await.unwrap();
                let socket =
                    super::super::super::socket::bind(&dir.path().join("daemon.sock")).unwrap();
                let (capture, answer) = oneshot::channel();
                SERVER_CAPTURE.with_borrow_mut(|slot| {
                    assert!(slot.replace(capture).is_none());
                });
                serve_watched(
                    socket,
                    parts,
                    watched,
                    ServeOptions::default(),
                    std::future::pending(),
                    Arc::new(ServerStats::default()),
                )
                .await
                .unwrap();
                let mut rig = Self {
                    server: answer.await.unwrap(),
                    space,
                    store,
                    trust,
                    engine,
                    peers: Vec::new(),
                    _dir: dir,
                };
                if emits {
                    rig.server.scheduler = Scheduler::new_selection_aware(
                        SchedulerSettings::production(),
                        DependentCacheLimits {
                            max_entries: 1,
                            ..Default::default()
                        },
                    );
                }
                let now = rig.server.clock.now();
                if let Some(max_entries) = page_cache_entries {
                    rig.server.scheduler = Scheduler::new_selection_aware(
                        crate::core::SchedulerSettings::production(),
                        crate::core::DependentCacheLimits {
                            max_entries,
                            ..Default::default()
                        },
                    );
                }
                rig.server.reread_host_trust();
                rig.server.panels.start(now);
                rig.server.add_terminal_spaces(now);
                rig.drain_panels().await;
                rig
            }

            /// Runs the panel lane dry as [`Rig::drain_panels`] does, but the first read of
            /// `panel`'s `panel.json` fails as a transient I/O error would.
            async fn drain_panels_failing(&mut self, panel: &str) {
                let mut fail = true;
                for _ in 0..64 {
                    self.server.settle_panels();
                    let Some(running) = self.server.panel_running.take() else {
                        return;
                    };
                    let mut outcome = tokio::time::timeout(Duration::from_secs(5), running)
                        .await
                        .expect("panel lane deadline")
                        .unwrap();
                    if let LaneOutcome::Read {
                        at: PanelFolder::Workspace { panel: read, .. },
                        file: PANEL_FILE,
                        read: result,
                    } = &mut outcome
                    {
                        if fail && read == panel {
                            *result = PanelRead::Failed("transient".to_owned());
                            fail = false;
                        }
                    }
                    self.server.apply_lane_outcome(outcome);
                }
                panic!("panel lane did not settle in 64 outcomes");
            }

            async fn drain_panels(&mut self) {
                for _ in 0..64 {
                    self.server.settle_panels();
                    let Some(running) = self.server.panel_running.take() else {
                        self.server.start_watch_setup();
                        let Some(setup) = self.server.setup_running.take() else {
                            assert!(self.server.panel_lane_idle());
                            return;
                        };
                        let setup = tokio::time::timeout(Duration::from_secs(5), setup)
                            .await
                            .expect("watch setup deadline")
                            .unwrap();
                        self.server.setup_work = None;
                        if let Some(setup) = setup {
                            self.server.apply_watch_setup(setup);
                        }
                        continue;
                    };
                    let outcome = tokio::time::timeout(Duration::from_secs(5), running)
                        .await
                        .expect("panel lane deadline")
                        .unwrap();
                    self.server.apply_lane_outcome(outcome);
                }
                panic!("the panels and watches did not settle in 64 outcomes");
            }

            async fn read_outside_change(&mut self, path: &str) {
                self.server
                    .panel_change(self.space.clone(), path.to_owned());
                self.server.panels.tick(
                    self.server
                        .clock
                        .now()
                        .saturating_add(Millis(TEST_TIMING.max_wait_ms + 1)),
                    START_WALL_MS,
                );
                self.drain_panels().await;
                self.server.accept_selection_changes();
                self.server.release_selection_changes();
            }

            fn emit(&mut self, conn: ConnectionId, intent: EmitEvent, at: Millis) -> PanelOut {
                self.server.emit_from_view(conn, intent, at);
                self.server
                    .conns
                    .get_mut(&conn)
                    .unwrap()
                    .panel_out
                    .pop_front()
                    .expect("correlated reply")
            }

            fn ready(&mut self) {
                self.finish_initial_space_files();
                self.server.accept_selection_changes();
                self.server.release_selection_changes();
                assert!(self.server.scheduler.selection_ready(&self.space));
            }

            fn finish_initial_space_files(&mut self) {
                // The first successful watcher setup supersedes the initial reads. Drive
                // both requested answers, not just the already-losing startup answer.
                for _ in 0..4 {
                    let effects = self.server.scheduler.drain_effects();
                    if effects.is_empty() {
                        assert!(self
                            .server
                            .scheduler
                            .selection_inputs(&self.space)
                            .is_some());
                        return;
                    }
                    for effect in effects {
                        match effect {
                            SchedulerEffect::ReadSpaceFile { space, file } => {
                                self.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                                    space,
                                    file,
                                    read: Ok(None),
                                });
                            }
                            SchedulerEffect::Log(_) => {}
                            _ => panic!("startup must not discard scheduled work"),
                        }
                    }
                }
                panic!("startup space-file reads did not settle");
            }

            fn connect(&mut self) -> ConnectionId {
                let (socket, peer) = StdUnixStream::pair().unwrap();
                socket.set_nonblocking(true).unwrap();
                self.server.admit(UnixStream::from_std(socket).unwrap());
                let conn = *self.server.conns.last_key_value().unwrap().0;
                self.peers.push(peer);
                conn
            }

            fn watch(&mut self, conn: ConnectionId, request: u64) {
                self.server.handle_event(ConnEvent::Message(
                    conn,
                    ClientMessage::WatchLayout(combine_protocol::WatchLayout {
                        request: RequestId(request),
                        space: self.space.0.clone(),
                    }),
                ));
                self.server.accept_selection_changes();
                self.server.release_selection_changes();
            }

            fn select(
                &mut self,
                conn: ConnectionId,
                id: &str,
                reason: combine_protocol::SelectionReason,
            ) {
                let value = json!({
                    "backend":"github","site":"github.com","scope":"demo/project","id":id
                });
                self.select_issue_value(conn, value.to_string(), reason);
            }

            fn select_issue_value(
                &mut self,
                conn: ConnectionId,
                value: String,
                reason: combine_protocol::SelectionReason,
            ) {
                self.server.handle_event(ConnEvent::Message(
                    conn,
                    ClientMessage::SetSelection(combine_protocol::SetSelection {
                        request: RequestId(900),
                        space: self.space.0.clone(),
                        key: "selected_issue".to_owned(),
                        value: combine_protocol::SelectionJson::new(value).unwrap(),
                        reason,
                        expected: None,
                        chosen_in: None,
                    }),
                ));
            }

            fn detail_announcement(
                &self,
                conn: ConnectionId,
                now: Millis,
            ) -> combine_protocol::ResultAnnouncement {
                let (panels, loading, _) = panels_body(
                    &self.server.panels,
                    &self.server.scheduler,
                    None,
                    &WebPages::default(),
                    &self.space,
                    conn,
                    now,
                );
                assert!(!loading && panels.error.is_none());
                panels
                    .panels
                    .into_iter()
                    .find(|panel| panel.id == "detail")
                    .unwrap()
                    .plugin
                    .unwrap()
                    .announcement
                    .unwrap()
            }

            fn approve(&mut self) {
                for status in self
                    .server
                    .scheduler
                    .statuses(&self.space, self.server.clock.now())
                {
                    self.trust.approve(
                        &status.trust.unwrap().manifest_hash,
                        &self.space.0,
                        &status.panel,
                        BTreeMap::new(),
                    );
                }
                self.server.reread_host_trust();
                self.server.accept_selection_changes();
                self.server.release_selection_changes();
            }

            fn orders(&mut self) -> Vec<RunOrder> {
                self.server
                    .scheduler
                    .drain_effects()
                    .into_iter()
                    .filter_map(|effect| match effect {
                        SchedulerEffect::Run(order) => Some(order),
                        _ => None,
                    })
                    .collect()
            }

            fn complete(&mut self, order: &RunOrder) {
                let record = if order.panel == "issues" {
                    "combine/issue@1"
                } else {
                    "combine/log@1"
                };
                let mut output = json!({"type":record,"records":[]});
                if order.page.is_some() {
                    output["page"] = json!({"next_cursor":null,"truncated":false});
                }
                self.complete_text(order, &output.to_string());
            }

            fn complete_text(&mut self, order: &RunOrder, text: &str) {
                let completion = order.s2.validation.validate(
                    RecordTypeRegistry::shipped().unwrap(),
                    &HeldLoaderEngine::returned(text, START_WALL_MS + 1_000),
                );
                self.server
                    .complete_run(order.ticket, completion, self.server.clock.now());
            }

            fn create(
                &mut self,
                route: CreateRoute,
                conn: ConnectionId,
                plugin: &str,
            ) -> Result<String, String> {
                let file = PluginPanelFile {
                    reference: PluginRef::parse(plugin).unwrap(),
                    params: if plugin == "combine@1/events" {
                        BTreeMap::from([("topics".to_owned(), json!("terminal.*"))])
                    } else {
                        BTreeMap::new()
                    },
                };
                match route {
                    CreateRoute::Mcp => {
                        let (reply, _) = oneshot::channel();
                        let PanelAnswer::View(_, result) = self.server.create_panel(
                            self.space.clone(),
                            PanelCreate {
                                id: None,
                                lifetime: Lifetime::Persistent,
                                body: PanelBody::Plugin(file),
                                title: None,
                                idempotency_key: None,
                                created_by: Some(CreatedBy::Agent { slot: None }),
                                placement: Some("main".to_owned()),
                                content: String::new(),
                            },
                            false,
                            None,
                            reply,
                        ) else {
                            unreachable!()
                        };
                        result
                            .map(|view| view.id)
                            .map_err(|error| error.to_string())
                    }
                    CreateRoute::Picker => self
                        .server
                        .test_create_for_user(conn, self.space.clone(), file)
                        .map(|(id, _)| id)
                        .map_err(|(code, text)| {
                            assert_eq!(code, ErrorCode::InvalidRequest);
                            text
                        }),
                }
            }

            fn refuse_create(&mut self, route: CreateRoute, conn: ConnectionId, expected: &str) {
                let before = self.server.panels.list(&self.space).unwrap();
                let ids = self.server.driver.core().high_water();
                let pending = self.server.pending_creates.len();
                let approvals = self.trust.recorded().len();
                assert_eq!(
                    self.create(route, conn, "focus@1/wrong").unwrap_err(),
                    expected,
                    "{route:?}"
                );
                assert_eq!(self.server.driver.core().high_water(), ids);
                assert_eq!(self.server.panels.list(&self.space).unwrap(), before);
                assert_eq!(self.server.pending_creates.len(), pending);
                assert_eq!(self.trust.recorded().len(), approvals);
            }

            fn read(&mut self, panel: &str, read: PanelRead) {
                self.server.apply_lane_outcome(LaneOutcome::Read {
                    at: PanelFolder::Workspace {
                        space: self.space.clone(),
                        panel: panel.to_owned(),
                    },
                    file: PANEL_FILE,
                    read,
                });
            }
        }

        /// A space closed in Combine rests as soon as nothing uses its folder; one left any other
        /// way gets the grace.
        #[tokio::test]
        async fn a_closed_space_rests_once_nothing_uses_its_folder() {
            for closed in [true, false] {
                let mut rig = Rig::new().await;
                rig.drain_panels().await;
                rig.server.setup_queue.clear();
                rig.server.unused_clock = Arc::new(FakeMonotonic::new(0));
                assert!(rig.server.ever_watched.contains(&rig.space));
                if closed {
                    rig.server.finish_management(ManagementDone {
                        conn: ConnectionId(999),
                        request: RequestId(1),
                        serial: 0,
                        instance: String::new(),
                        access: ManagementAccess::Mutate,
                        answer: Ok(Some(
                            SpaceManagementOutcome::Closed {
                                space: ManagedSpace {
                                    id: "sp1".to_owned(),
                                    name: "app".to_owned(),
                                    folder: rig.space.0.clone(),
                                },
                                ended_count: 1,
                            }
                            .into(),
                        )),
                    });
                }
                rig.server.mark_active_spaces();
                assert_eq!(rig.server.setup_work, None, "a terminal is listed in it");
                rig.server.terminals.apply_list(&[]);
                rig.server.mark_active_spaces();
                let stop = SetupWork::Unwatch(rig.space.clone());
                assert_eq!(rig.server.setup_work, closed.then_some(stop));
                assert_eq!(rig.server.ever_watched.contains(&rig.space), !closed);
            }
        }

        /// A watch that ended after a pause would mark the space as watched while the stop waits
        /// behind it, and its next use would then not watch it again.
        #[tokio::test]
        async fn a_space_whose_watch_is_running_or_queued_is_not_paused() {
            let mut rig = Rig::new().await;
            rig.drain_panels().await;
            let clock = Arc::new(FakeMonotonic::new(0));
            rig.server.unused_clock = clock.clone();
            let watch = SetupWork::Watch(rig.space.clone());
            let other = SetupWork::Watch(SpaceId("/other".to_owned()));
            rig.server.setup_queue.clear();
            rig.server.setup_running = Some(Box::pin(std::future::pending()));
            rig.server.setup_work = Some(watch.clone());
            rig.server.terminals.apply_list(&[]);
            rig.server.mark_active_spaces();
            clock.advance(crate::core::WATCH_GRACE.0);
            rig.server.mark_active_spaces();
            assert!(rig.server.setup_queue.is_empty(), "paused under its watch");
            rig.server.setup_work = Some(other);
            rig.server.setup_queue.push_back(watch.clone());
            rig.server.mark_active_spaces();
            assert_eq!(rig.server.setup_queue, [watch], "paused behind its watch");
            assert!(rig.server.ever_watched.contains(&rig.space));
            rig.server.setup_queue.clear();
            rig.server.mark_active_spaces();
            assert_eq!(
                rig.server.setup_queue,
                [SetupWork::Unwatch(rig.space.clone())]
            );
        }

        /// A start asked while a stop of its space waits in the queue comes after it.
        #[tokio::test]
        async fn a_start_stays_behind_a_waiting_stop() {
            let mut rig = Rig::new().await;
            rig.drain_panels().await;
            let space = rig.space.clone();
            let (stop, start) = (
                SetupWork::Unwatch(space.clone()),
                SetupWork::Watch(space.clone()),
            );
            let other = SetupWork::Unwatch(SpaceId("/other".to_owned()));
            rig.server.setup_queue.clear();
            rig.server.setup_running = Some(Box::pin(std::future::pending()));
            rig.server.setup_work = Some(other.clone());
            rig.server.queue_setup(stop.clone());
            rig.server.queue_watch(space.clone());
            rig.server.queue_watch(space);
            assert_eq!(rig.server.setup_queue, [stop, start]);
        }

        /// The panel lane waits for a space's first watch, so it goes ahead of the other spaces'
        /// setups, though not of a stop of its own.
        #[tokio::test]
        async fn a_first_watch_goes_ahead_of_other_spaces_setups() {
            for stopping in [false, true] {
                let mut rig = Rig::new().await;
                rig.drain_panels().await;
                let new = SpaceId("/new".to_owned());
                let stop = SetupWork::Unwatch(new.clone());
                let others =
                    ["/a", "/b"].map(|other| SetupWork::Unwatch(SpaceId(other.to_owned())));
                rig.server.setup_queue.clear();
                rig.server.setup_running = Some(Box::pin(std::future::pending()));
                rig.server.setup_work = Some(SetupWork::Unwatch(SpaceId("/run".to_owned())));
                for other in &others {
                    rig.server.queue_setup(other.clone());
                }
                if stopping {
                    rig.server.queue_setup(stop.clone());
                }
                rig.server.panels.add_space(&new, Millis(0));
                rig.server.pump_panels();
                assert_eq!(rig.server.panel_watch.as_ref(), Some(&new));
                let own = [stop, SetupWork::Watch(new)];
                let own = &own[usize::from(!stopping)..];
                assert_eq!(rig.server.setup_queue, [own, &others].concat());
            }
        }

        /// The pass that sees a space used again has its panels' reads under way when it ends, so
        /// a tool call, taken only when the lane is idle, waits for them.
        #[tokio::test]
        async fn a_return_has_its_reads_running_when_the_pass_ends() {
            let mut rig = Rig::new().await;
            rig.drain_panels().await;
            rig.server.settle().await.unwrap();
            rig.drain_panels().await;
            let clock = Arc::new(FakeMonotonic::new(0));
            rig.server.unused_clock = clock.clone();
            rig.server.setup_running = None;
            rig.server.setup_work = None;
            rig.server.setup_queue.clear();
            let listed = rig.server.driver.backend().list().await.unwrap();
            rig.server.terminals.apply_list(&[]);
            rig.server.mark_active_spaces();
            clock.advance(crate::core::WATCH_GRACE.0);
            rig.server.mark_active_spaces();
            assert!(!rig.server.ever_watched.contains(&rig.space), "not paused");

            rig.server.terminals.apply_list(&listed);
            assert!(rig.server.panel_lane_idle());
            rig.server.settle().await.unwrap();
            assert!(!rig.server.panel_lane_idle(), "the reads wait for a wake");
        }

        #[tokio::test]
        async fn queued_kinds_keep_same_space_identity_but_not_an_ended_or_switched_watch() {
            for change in ["renew", "unwatch", "unwatch-back", "switch-back"] {
                let mut rig = Rig::new().await;
                rig.ready();
                let conn = rig.connect();
                rig.watch(conn, 1);
                let hash = rig.server.scheduler.announcements(&rig.space)["issues"]
                    .kind
                    .as_ref()
                    .unwrap()
                    .hash
                    .clone();
                rig.server.get_kind(
                    conn,
                    GetKind {
                        request: RequestId(2),
                        hash: hash.clone(),
                    },
                );
                let generation = rig.server.conns[&conn].watch_generation;
                let selected_generation = rig.server.conns[&conn].selected_watch_generation;
                match change {
                    "renew" => rig.watch(conn, 3),
                    "unwatch" | "unwatch-back" => {
                        rig.server.handle_event(ConnEvent::Message(
                            conn,
                            ClientMessage::UnwatchLayout(combine_protocol::UnwatchLayout {}),
                        ));
                        if change == "unwatch-back" {
                            rig.watch(conn, 3);
                        }
                    }
                    "switch-back" => {
                        let other = rig._dir.path().join("other");
                        std::fs::create_dir_all(&other).unwrap();
                        let other = SpaceId(other.to_str().unwrap().to_owned());
                        rig.server
                            .terminals
                            .apply_event(&crate::model::TermEvent::Created(
                                crate::model::TermInfo {
                                    id: TermId("fake:other".to_owned()),
                                    cwd: other.0.clone(),
                                    argv: vec!["sh".to_owned()],
                                    state: crate::model::TermState::Running,
                                    labels: BTreeMap::new(),
                                    cols: 80,
                                    rows: 24,
                                    title: None,
                                    agent: None,
                                    foreground_cwd: None,
                                    group: None,
                                },
                            ));
                        rig.server.watch_layout(
                            conn,
                            RequestId(3),
                            other.0,
                            rig.server.clock.now(),
                        );
                        rig.watch(conn, 4);
                    }
                    _ => unreachable!(),
                }
                let state = rig.server.conns.get_mut(&conn).unwrap();
                assert_ne!(
                    state.selected_watch_generation, selected_generation,
                    "{change}"
                );
                assert_eq!(
                    state.watch_generation == generation,
                    change == "renew",
                    "{change}"
                );
                // No server loop or timer runs between admission and this explicit reply read.
                let PanelOut::Kind(ask) = state.panel_out.pop_front().unwrap() else {
                    panic!("the admitted kind request must still be queued");
                };
                let reply = kind_answer(
                    ask,
                    conn,
                    rig.server.layouts.watched(conn),
                    state.watch_generation,
                    &rig.server.terminals,
                    &rig.server.scheduler,
                );
                if change == "renew" {
                    assert!(matches!(reply, DaemonMessage::Kind(kind) if kind.hash == hash));
                } else {
                    assert!(
                        matches!(&reply, DaemonMessage::Error(error)
                        if error.request == Some(RequestId(2))
                            && error.code == ErrorCode::InvalidRequest
                            && error.message == "the connection isn't watching that space"),
                        "{change}: {reply:?}"
                    );
                }
            }
        }

        struct HeldWriter {
            queue: mpsc::Receiver<WriterCmd>,
            _original: mpsc::Sender<WriterCmd>,
        }

        impl HeldWriter {
            fn attach(rig: &mut Rig, conn: ConnectionId) -> Self {
                let (writer, queue) = mpsc::channel(WRITER_QUEUE);
                let state = rig.server.conns.get_mut(&conn).unwrap();
                Self {
                    queue,
                    _original: std::mem::replace(&mut state.writer, writer),
                }
            }

            fn batch(&mut self) -> Vec<DaemonMessage> {
                let WriterCmd::Batch { messages, .. } = self
                    .queue
                    .try_recv()
                    .expect("flush gives the idle writer a batch")
                else {
                    panic!("expected a writer batch")
                };
                messages
            }

            async fn result_batch(&mut self, rig: &Rig, conn: ConnectionId) -> Vec<DaemonMessage> {
                let Some(WriterCmd::Batch { messages, results }) =
                    tokio::time::timeout(crate::testing::ANSWER_WAIT, self.queue.recv())
                        .await
                        .expect("the pull gets a writer batch")
                else {
                    panic!("expected a writer batch");
                };
                assert_eq!(results, 1);
                // The test holds the writer, so draining the batch takes it off the in-flight count.
                let state = &rig.server.conns[&conn];
                assert_eq!(
                    state.results_unwritten.fetch_sub(results, Ordering::SeqCst),
                    1
                );
                messages
            }
        }

        async fn detail_writer_draw() -> (Rig, ConnectionId, HeldWriter, u64) {
            detail_writer_source(None).await
        }

        async fn detail_writer_source(
            page_cache_entries: Option<usize>,
        ) -> (Rig, ConnectionId, HeldWriter, u64) {
            let (mut rig, conn, mut writer) = detail_writer_watch(page_cache_entries).await;
            rig.approve();
            let (result, messages) =
                offer_detail_source(&mut rig, conn, &mut writer, page_cache_entries.is_some());
            assert!(messages.iter().any(|message| matches!(message, DaemonMessage::Layout(layout) if layout.request == Some(RequestId(1)))));
            (rig, conn, writer, result)
        }

        async fn detail_writer_watch(
            page_cache_entries: Option<usize>,
        ) -> (Rig, ConnectionId, HeldWriter) {
            let mut rig = Rig::with_issue_paging(page_cache_entries).await;
            rig.ready();
            let conn = rig.connect();
            let writer = HeldWriter::attach(&mut rig, conn);
            rig.watch(conn, 1);
            let now = rig.server.clock.now();
            rig.server
                .layouts
                .apply_read(&rig.space, crate::core::LayoutRead::Missing, now);
            let revision = rig
                .server
                .layouts
                .status(&rig.space)
                .unwrap()
                .layout_revision;
            rig.server
                .layouts
                .mutate(
                    conn,
                    &rig.space,
                    2,
                    revision,
                    vec![LayoutOp::AddPanel {
                        panel: PanelId::new("issues").unwrap(),
                        tile: None,
                        activate: true,
                    }],
                    now,
                )
                .unwrap();
            rig.server.queue_layouts();
            (rig, conn, writer)
        }

        fn offer_detail_source(
            rig: &mut Rig,
            conn: ConnectionId,
            writer: &mut HeldWriter,
            paged: bool,
        ) -> (u64, Vec<DaemonMessage>) {
            for order in rig.orders() {
                if order.panel != "issues" {
                    rig.complete(&order);
                    continue;
                }
                let mut result =
                    json!({"type":"combine/issue@1","records":[issue_row(7), issue_row(8)]});
                if paged {
                    result["page"] = json!({"next_cursor":"second","truncated":false});
                }
                writer_finish(rig, &order, result);
            }
            rig.server.flush(rig.server.clock.now());
            let result = rig.server.conns[&conn].result_offers["issues"].result_id;
            (result, writer.batch())
        }

        fn issue_row(id: u64) -> Value {
            json!({
                "ref":{"backend":"github","site":"github.com","scope":"demo/project","id":id.to_string()},
                "title":"Issue","state":"Open","native_state":"open",
                "url":format!("https://github.com/demo/project/issues/{id}"),"assignees":[],"labels":[]
            })
        }

        fn writer_pull(
            rig: &mut Rig,
            conn: ConnectionId,
            request: u64,
            panel: &str,
            result_id: u64,
        ) {
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::GetPanelResult(GetPanelResult {
                    request: RequestId(request),
                    space: rig.space.0.clone(),
                    panel: panel.to_owned(),
                    result_id,
                }),
            ));
        }

        fn writer_page(rig: &mut Rig, conn: ConnectionId, request: u64, panel: &str, cursor: &str) {
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::RequestPage(RequestPage {
                    request: RequestId(request),
                    space: rig.space.0.clone(),
                    panel: panel.to_owned(),
                    cursor: cursor.to_owned(),
                }),
            ));
        }

        fn private_diff(path: &str, cursor: Option<&str>) -> Value {
            json!({
                "type":"combine/diff@1","records":[{
                    "path":path,"status":"Added","binary":false,"additions":1,"deletions":0,
                    "patch":"@@ -0,0 +1 @@\n+text\n","truncated":false
                }], "page":{"next_cursor":cursor,"truncated":false}
            })
        }

        fn writer_kind(rig: &mut Rig, conn: ConnectionId, request: u64, hash: &str) {
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::GetKind(GetKind {
                    request: RequestId(request),
                    hash: hash.to_owned(),
                }),
            ));
        }

        async fn finish_writer_reread(rig: &mut Rig) {
            let read = rig.server.layout_running.take().expect("reread dispatched");
            let outcome = tokio::time::timeout(crate::testing::ANSWER_WAIT, read)
                .await
                .expect("the file lane answers")
                .unwrap();
            rig.server.apply_layout_outcome(outcome);
            rig.server.settle().await.unwrap();
        }

        fn writer_finish(rig: &mut Rig, order: &RunOrder, result: Value) {
            let returned = HeldLoaderEngine::returned(&result.to_string(), START_WALL_MS);
            let completion = order
                .s2
                .validation
                .validate(RecordTypeRegistry::shipped().unwrap(), &returned);
            rig.server
                .complete_run(order.ticket, completion, rig.server.clock.now());
        }

        fn writer_row(rig: &mut Rig, conn: ConnectionId, request: u64, result: u64, index: u16) {
            writer_origin(
                rig,
                conn,
                request,
                (result, result),
                index,
                u64::from(index) + 7,
            );
        }

        fn writer_origin(
            rig: &mut Rig,
            conn: ConnectionId,
            request: u64,
            (first_result, row_result): (u64, u64),
            index: u16,
            id: u64,
        ) {
            let value = issue_row(id)["ref"].to_string();
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::SelectDetailRow(SelectDetailRow::new(
                    RequestId(request),
                    rig.space.0.clone(),
                    "selected_issue".to_owned(),
                    combine_protocol::SelectionJson::new(value).unwrap(),
                    "issues".to_owned(),
                    first_result,
                    row_result,
                    index,
                    None,
                )),
            ));
        }

        fn writer_barrier(rig: &mut Rig, conn: ConnectionId, writer: &mut HeldWriter, id: u64) {
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                    request: RequestId(id),
                }),
            ));
            rig.server.flush(rig.server.clock.now());
            assert!(writer.batch().iter().any(|message| matches!(
                message, DaemonMessage::Terminals(list) if list.request == Some(RequestId(id))
            )));
        }

        fn writer_receipt(messages: &[DaemonMessage], id: u64) -> (DetailOutcome, &str) {
            messages
                .iter()
                .find_map(|message| match message {
                    DaemonMessage::DetailRowSelected(DetailRowSelected {
                        request,
                        outcome,
                        ..
                    }) if *request == RequestId(id) => match outcome {
                        DetailRowSelectedOutcome::Applied {
                            value,
                            detail_outcome,
                        }
                        | DetailRowSelectedOutcome::Ignored {
                            value,
                            detail_outcome,
                        } => Some((*detail_outcome, value.as_str())),
                        other => panic!("{other:?}"),
                    },
                    _ => None,
                })
                .unwrap_or_else(|| panic!("missing receipt {id}: {messages:?}"))
        }

        fn approve_proposed_view(rig: &mut Rig, owner: ConnectionId) {
            let anchor = &rig.server.conns[&owner]
                .detail
                .proposal
                .as_ref()
                .unwrap()
                .anchor;
            let plan = rig
                .server
                .scheduler
                .prepare_detail(&rig.space, owner, anchor.route(), &rig.server.selections, 1)
                .unwrap();
            assert_eq!(plan.views.len(), 1);
            let hash = plan.views[0].plugin.manifest_hash.as_deref().unwrap();
            rig.trust
                .approve(hash, &rig.space.0, "equivalent", BTreeMap::new());
            rig.server.reread_host_trust();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
        }

        /// #345: while a watcher's writer is full it keeps an older offer, so it differs on
        /// every pass. The other watchers are sent nothing for it.
        #[tokio::test]
        async fn a_slow_watcher_pushes_no_unchanged_panels_to_the_others() {
            fn pass(rig: &mut Rig) -> bool {
                let marked = rig.server.scheduler.take_wire_changes();
                for space in &marked {
                    rig.server.mark_announced(space);
                }
                rig.server.flush(rig.server.clock.now());
                !marked.is_empty()
            }
            fn panels(writer: &mut HeldWriter) -> usize {
                let mut count = 0;
                while let Ok(command) = writer.queue.try_recv() {
                    if let WriterCmd::Batch { messages, .. } = command {
                        count += messages
                            .iter()
                            .filter(|message| matches!(message, DaemonMessage::Panels(_)))
                            .count();
                    }
                }
                count
            }

            let (mut rig, slow, mut slow_writer, _) = detail_writer_draw().await;
            let other = rig.connect();
            let mut other_writer = HeldWriter::attach(&mut rig, other);
            rig.watch(other, 1);
            rig.server.queue_layouts();
            rig.server.flush(rig.server.clock.now());
            for _ in 0..8 {
                panels(&mut slow_writer);
                panels(&mut other_writer);
                if !pass(&mut rig) {
                    break;
                }
            }
            panels(&mut slow_writer);
            panels(&mut other_writer);

            hold_writer(&mut rig, slow, 30);
            // The selection itself sends every watcher its panels once.
            rig.select(slow, "7", combine_protocol::SelectionReason::Gesture);
            pass(&mut rig);
            panels(&mut other_writer);
            for _ in 0..3 {
                // A turn that changes nothing compares the views again.
                rig.server.scheduler_dirty.insert(rig.space.clone());
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(pass(&mut rig), "the slow watcher's view differs");
                assert_eq!(panels(&mut other_writer), 0, "an unchanged list was pushed");
            }

            // Drained, the slow watcher is sent what it missed, once.
            assert_eq!(panels(&mut slow_writer), 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(panels(&mut slow_writer), 1);
            pass(&mut rig);
            assert_eq!(panels(&mut slow_writer), 0);
            assert_eq!(panels(&mut other_writer), 0);
        }

        /// A writer that turns idle while a flush runs: its first `terminals` still has the list
        /// before it, or waits for the next flush with it.
        #[tokio::test]
        async fn a_writer_idle_in_mid_flush_gets_the_list_first() {
            use crate::core::{ItemFields, TrackerCall};

            let mut rig = Rig::new().await;
            let call = TrackerCall::Add {
                key: None,
                fields: ItemFields {
                    title: Some("One".to_owned()),
                    status: Some(crate::model::ItemStatus::Todo),
                    ..ItemFields::default()
                },
            };
            let space = rig.space.clone();
            rig.server.call_tracker(&space, None, call).unwrap();
            for _ in 0..50 {
                // The first's batch tells that the flush is under way; the others take it time.
                let first = rig.connect();
                let mut signal = HeldWriter::attach(&mut rig, first);
                let mut others = Vec::new();
                for _ in 0..20 {
                    let other = rig.connect();
                    others.push((other, HeldWriter::attach(&mut rig, other)));
                }
                let late = rig.connect();
                let mut held = HeldWriter::attach(&mut rig, late);
                let filler = WriterCmd::Batch {
                    messages: Vec::new(),
                    results: 0,
                };
                rig.server.conns[&late].writer.try_send(filler).unwrap();
                for (conn, id) in others.iter().map(|(conn, _)| (*conn, 1)).chain([(late, 2)]) {
                    let watch = combine_protocol::WatchTerminals {
                        request: RequestId(id),
                    };
                    let watch = ClientMessage::WatchTerminals(watch);
                    rig.server.handle_event(ConnEvent::Message(conn, watch));
                }
                // Not the list: with it owed to one that is idle, it would be there for all.
                for (conn, _) in &others {
                    let state = rig.server.conns.get_mut(conn).unwrap();
                    state.tracker_sent = rig.server.tracker.revision();
                }
                let state = rig.server.conns.get_mut(&first).unwrap();
                state.answers.push_back(RequestId(3));

                let drain = std::thread::spawn(move || {
                    signal.queue.blocking_recv();
                    held.batch();
                    held
                });
                rig.server.flush(rig.server.clock.now());
                let mut held = drain.join().unwrap();
                if held.queue.is_empty() {
                    rig.server.flush(rig.server.clock.now());
                }
                let batch = held.batch();
                assert!(matches!(batch[0], DaemonMessage::Tracker(_)), "{batch:?}");
                assert!(matches!(batch[1], DaemonMessage::Terminals(_)), "{batch:?}");
                for conn in others.iter().map(|(conn, _)| *conn).chain([first, late]) {
                    rig.server.conns.remove(&conn);
                }
            }
        }

        fn hold_writer(rig: &mut Rig, owner: ConnectionId, id: u64) {
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                    request: RequestId(id),
                }),
            ));
            rig.server.flush(rig.server.clock.now());
            let sender = &rig.server.conns[&owner].writer;
            assert!(sender.capacity() < sender.max_capacity());
        }

        fn assert_writer_error(messages: &[DaemonMessage], request: u64, code: ErrorCode) {
            assert!(
                messages.iter().any(|message| matches!(
                    message, DaemonMessage::Error(error)
                    if error.request == Some(RequestId(request)) && error.code == code
                )),
                "missing {code:?} for {request}: {messages:?}"
            );
        }

        fn writer_manifest_answer(message: &DaemonMessage, request: u64) -> bool {
            match message {
                DaemonMessage::ExecutionManifest(reply) => reply.request == RequestId(request),
                DaemonMessage::Error(reply) => reply.request == Some(RequestId(request)),
                _ => false,
            }
        }

        fn assert_no_writer_manifest_answer(messages: &[DaemonMessage], request: u64) {
            assert!(
                !messages
                    .iter()
                    .any(|message| writer_manifest_answer(message, request)),
                "manifest {request} answered before the reread settled: {messages:?}"
            );
        }

        fn assert_writer_manifest(messages: &[DaemonMessage], request: u64, hash: &str) {
            let mut replies = messages
                .iter()
                .filter(|message| writer_manifest_answer(message, request));
            assert!(
                matches!(replies.next(), Some(DaemonMessage::ExecutionManifest(reply)) if reply.manifest_hash == hash),
                "missing manifest {request} with hash {hash}: {messages:?}"
            );
            assert!(replies.next().is_none(), "duplicate answer for {request}");
        }

        fn writer_manifest(rig: &mut Rig, conn: ConnectionId, id: u64, panel: &str) {
            rig.server.handle_event(ConnEvent::Message(
                conn,
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request: RequestId(id),
                    space: rig.space.0.clone(),
                    panel: panel.to_owned(),
                }),
            ));
        }

        fn manifest_notification(rig: &mut Rig, path: &str) {
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: path.to_owned(),
            });
        }

        async fn settled_manifest_writer(rig: &mut Rig, writer: &mut HeldWriter) {
            rig.server.schedule = FlushSchedule::new(Duration::from_secs(1));
            tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }
        }

        fn manifest_barrier_batch(
            rig: &mut Rig,
            owner: ConnectionId,
            writer: &mut HeldWriter,
            id: u64,
        ) -> Vec<DaemonMessage> {
            let mut prior = Vec::new();
            while !writer.queue.is_empty() {
                prior.extend(writer.batch());
            }
            writer_kind(rig, owner, id, "not a hash");
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_error(&batch, id, ErrorCode::InvalidRequest);
            prior.extend(batch);
            prior
        }

        #[track_caller]
        fn assert_manifest_refusal(messages: &[DaemonMessage], request: u64, reason: &str) {
            let mut replies = messages
                .iter()
                .filter(|message| writer_manifest_answer(message, request));
            assert!(
                matches!(replies.next(), Some(DaemonMessage::Error(error))
                if error.code == ErrorCode::InvalidRequest && error.message.contains(reason)),
                "missing manifest refusal for {request} ({reason}): {messages:?}"
            );
            assert!(replies.next().is_none(), "duplicate answer for {request}");
        }

        #[tokio::test]
        async fn manifest_reread_private_companions_keep_exact_activation() {
            for file in [SpaceFile::Settings, SpaceFile::Lock] {
                input_notification_cancels_private_worker_before_effect_drain(file).await;
            }
            for first_arm in [false, true] {
                unchanged_private_companions(first_arm).await;
            }

            #[derive(Clone, Copy)]
            enum End {
                Changed,
                Retired,
                Watch,
                Source,
                Selection,
                Replacement,
                LayoutStillReading,
            }
            for end in [
                End::Changed,
                End::Retired,
                End::Watch,
                End::Source,
                End::Selection,
                End::Replacement,
                End::LayoutStillReading,
            ] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let hash = view.plugin.manifest_hash.unwrap();
                settled_manifest_writer(&mut rig, &mut writer).await;
                if matches!(end, End::Changed) {
                    rig.store.write_quiet(
                        &rig.space,
                        SpaceFile::Settings.path(),
                        br#"{"version":1,"settings":{"focus.mode":"after"}}"#.to_vec(),
                    );
                }
                hold_writer(&mut rig, owner, 30);
                manifest_notification(&mut rig, SpaceFile::Settings.path());
                writer_manifest(&mut rig, owner, 20, &view.panel);
                rig.server.settle().await.unwrap();
                match end {
                    End::Retired => rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::RetireDetailModal(RetireDetailModal {
                            activation: RequestId(3),
                            space: rig.space.0.clone(),
                        }),
                    )),
                    End::Watch => rig.watch(owner, 22),
                    End::Source => {
                        rig.store
                            .remove_outside(&rig.space, "panels/issues/panel.json");
                        rig.read("issues", PanelRead::Missing);
                        rig.server.consume_panel_events();
                    }
                    End::LayoutStillReading => manifest_notification(&mut rig, LAYOUT_FILE),
                    _ => {}
                }
                finish_writer_reread(&mut rig).await;
                match end {
                    End::Selection => {
                        rig.select(owner, "8", combine_protocol::SelectionReason::Gesture);
                        rig.server.release_selection_changes();
                    }
                    End::Replacement => writer_row(&mut rig, owner, 23, source, 0),
                    _ => {}
                }
                writer.batch();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                match end {
                    End::Changed => {
                        assert_manifest_refusal(
                            &batch,
                            20,
                            "changed before it could be read; request it again",
                        );
                        let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                        assert_eq!(active.handles, [view.panel]);
                        assert_ne!(
                            active.sent.views[0].plugin.manifest_hash.as_deref(),
                            Some(hash.as_str())
                        );
                    }
                    End::LayoutStillReading => {
                        assert_manifest_refusal(&batch, 20, Scheduler::MANIFEST_INPUTS_READING);
                        finish_writer_reread(&mut rig).await;
                        let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 32);
                        assert_no_writer_manifest_answer(&batch, 20);
                        writer_manifest(&mut rig, owner, 24, &view.panel);
                        rig.server.flush(rig.server.clock.now());
                        assert_writer_manifest(&writer.batch(), 24, &hash);
                    }
                    End::Replacement => {
                        assert_writer_error(&batch, 20, ErrorCode::UnknownPanel);
                        assert_eq!(writer_receipt(&batch, 23).0, DetailOutcome::Opened);
                        let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                        assert_ne!(active.handles, [view.panel]);
                        assert_eq!(
                            active.sent.views[0].plugin.manifest_hash.as_deref(),
                            Some(hash.as_str())
                        );
                    }
                    _ => {
                        assert_writer_error(&batch, 20, ErrorCode::UnknownPanel);
                        assert!(rig.server.conns[&owner].detail.active.is_none());
                    }
                }
                assert!(rig.server.conns[&owner].held_manifests.is_empty());
            }

            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            settled_manifest_writer(&mut rig, &mut writer).await;
            // This View commits but never publishes a manifest: its mode is the wrong type.
            rig.store.write_quiet(
                &rig.space,
                SpaceFile::Settings.path(),
                br#"{"version":1,"settings":{"focus.mode":42}}"#.to_vec(),
            );
            manifest_notification(&mut rig, SpaceFile::Settings.path());
            rig.server.settle().await.unwrap();
            finish_writer_reread(&mut rig).await;
            while !writer.queue.is_empty() {
                writer.batch();
            }
            writer_row(&mut rig, owner, 3, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
            let view = rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0]
                .clone();
            assert!(view.plugin.manifest_hash.is_none());
            manifest_notification(&mut rig, SpaceFile::Lock.path());
            writer_manifest(&mut rig, owner, 20, &view.panel);
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 30);
            assert_manifest_refusal(&batch, 20, Scheduler::MANIFEST_INPUTS_READING);
            assert!(rig.server.conns[&owner].held_manifests.is_empty());
        }

        async fn input_notification_cancels_private_worker_before_effect_drain(file: SpaceFile) {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let offered = view.plugin.announcement.as_ref().unwrap();
            settled_manifest_writer(&mut rig, &mut writer).await;
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                    request: RequestId(20),
                    space: rig.space.0.clone(),
                    panel: view.panel.clone(),
                    result_id: Some(offered.result_id),
                    revision: None,
                    target_generation: offered.target_generation,
                    provenance: PanelRefreshProvenance::Gesture,
                }),
            ));
            rig.server.pump_scheduler();
            let [(&ticket, fence)] = rig.server.run_fences.iter().collect::<Vec<_>>()[..] else {
                panic!("the refresh must dispatch one private worker");
            };
            let fence = fence.clone();
            let engine = rig.engine.clone();
            assert!(tokio::task::spawn_blocking(move || engine.wait_for_runs(1))
                .await
                .unwrap());
            assert!(!fence.is_cancelled());
            writer_manifest(&mut rig, owner, 21, &view.panel);

            manifest_notification(&mut rig, file.path());
            // Attempt the worker's real claim before settle drains SchedulerEffect::Cancel.
            assert!(
                !fence.claim_start(),
                "{file:?}: a private worker claimed stale inputs before the effect drain"
            );
            assert!(rig.engine.cancelled(0));
            assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
            assert_eq!(rig.server.conns[&owner].held_manifests.len(), 1);
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 30);
            assert_no_writer_manifest_answer(&batch, 21);

            rig.engine.finish(0, Err(LoaderEngineError::Cancelled));
            let done = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.runs.recv())
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(done, RunDone::Skipped { ticket: skipped } if skipped == ticket));
            rig.server.run_fences.remove(&ticket);
            rig.server
                .scheduler
                .apply_skipped(ticket, rig.server.clock.now());
            rig.server.settle().await.unwrap();
            finish_writer_reread(&mut rig).await;
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
            assert_writer_manifest(&batch, 21, view.plugin.manifest_hash.as_deref().unwrap());
        }

        async fn unchanged_private_companions(first_arm: bool) {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let hash = view.plugin.manifest_hash.unwrap();
            settled_manifest_writer(&mut rig, &mut writer).await;

            manifest_notification(&mut rig, LAYOUT_FILE);
            writer_manifest(&mut rig, owner, 20, &view.panel);
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 30);
            assert_manifest_refusal(&batch, 20, Scheduler::MANIFEST_INPUTS_READING);

            if first_arm {
                rig.store.write_quiet(
                    &rig.space,
                    SpaceFile::Lock.path(),
                    br#"{"version":1,"plugins":{}}"#.to_vec(),
                );
            }
            for path in [
                PANELS_DIR,
                SpaceFile::Settings.path(),
                SpaceFile::Lock.path(),
            ] {
                manifest_notification(&mut rig, path);
            }
            writer_manifest(&mut rig, owner, 21, &view.panel);
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
            assert_no_writer_manifest_answer(&batch, 21);
            rig.server.settle().await.unwrap();
            finish_writer_reread(&mut rig).await; // layout
            finish_writer_reread(&mut rig).await; // settings
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 32);
            assert_no_writer_manifest_answer(&batch, 21);
            finish_writer_reread(&mut rig).await; // lock
            rig.server.flush(rig.server.clock.now());
            assert_writer_manifest(&writer.batch(), 21, &hash);
            let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
            assert_eq!(active.selection.request, RequestId(3));
            assert_eq!(active.handles, [view.panel]);
        }

        /// The store's own watch reads both files again without a change notification: the
        /// first time it watches a space, and when a watch it refused recovers.
        #[tokio::test]
        async fn manifest_reread_store_watch_holds_an_unchanged_ask() {
            for recovered in [false, true] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                published_private_view(&mut rig, owner, &mut writer, source);
                let hash = rig
                    .server
                    .scheduler
                    .execution_manifest(&rig.space, "issues")
                    .unwrap()
                    .hash;
                settled_manifest_writer(&mut rig, &mut writer).await;
                let space = rig.space.clone();
                if recovered {
                    let refused = StoreError::Unavailable("offline".to_owned());
                    rig.server.watched(&space, Err(refused));
                } else {
                    rig.server.ever_watched.remove(&space);
                }

                // One ask is already queued behind a busy writer, one arrives during the read.
                hold_writer(&mut rig, owner, 30);
                writer_manifest(&mut rig, owner, 20, "issues");
                rig.server.watched(&space, Ok(()));
                assert!(rig.server.scheduler.manifest_inputs_reading(&space));
                writer_manifest(&mut rig, owner, 21, "issues");
                assert_eq!(rig.server.conns[&owner].held_manifests.len(), 2);
                writer.batch();
                let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
                for id in [20, 21] {
                    assert_no_writer_manifest_answer(&batch, id);
                }

                rig.server.settle().await.unwrap();
                while rig.server.layout_running.is_some() {
                    finish_writer_reread(&mut rig).await;
                }
                let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 32);
                for id in [20, 21] {
                    assert_writer_manifest(&batch, id, &hash);
                }
            }
        }

        #[tokio::test]
        async fn manifest_reread_held_writer_preserves_authority() {
            unchanged_manifest_reads_cross_two_fences().await;

            #[derive(Clone, Copy, Debug)]
            enum Publication {
                Discarded,
                Changed,
                Absent,
                PrivateAbsent,
                Recreated,
            }
            for publication in [
                Publication::Discarded,
                Publication::Changed,
                Publication::Absent,
                Publication::PrivateAbsent,
                Publication::Recreated,
            ] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let private_hash = view.plugin.manifest_hash.as_deref().unwrap();
                read_plugin(&mut rig, "ordinary", "focus@1/popup");
                let hash = rig
                    .server
                    .scheduler
                    .execution_manifest(&rig.space, "ordinary")
                    .unwrap()
                    .hash;
                settled_manifest_writer(&mut rig, &mut writer).await;
                hold_writer(&mut rig, owner, 30);
                writer_manifest(&mut rig, owner, 20, "ordinary");
                let check_private = matches!(
                    publication,
                    Publication::Discarded | Publication::Changed | Publication::PrivateAbsent
                );
                if check_private {
                    writer_manifest(&mut rig, owner, 21, &view.panel);
                }

                let settings = SpaceFile::Settings.path();
                let lock = SpaceFile::Lock.path();
                let clean_settings = br#"{"version":1,"settings":{}}"#;
                let clean_lock = br#"{"version":1,"plugins":{}}"#;
                let first = match publication {
                    Publication::Discarded | Publication::Changed => {
                        rig.store.write_quiet(
                            &rig.space,
                            settings,
                            br#"{"version":1,"settings":{"focus.mode":"new"}}"#.to_vec(),
                        );
                        settings
                    }
                    Publication::Absent => {
                        rig.store.write_quiet(&rig.space, lock, b"[".to_vec());
                        lock
                    }
                    Publication::PrivateAbsent => {
                        // Only the popup reads this setting. The source remains valid and
                        // the exact committed private handle stays in place.
                        rig.store.write_quiet(
                            &rig.space,
                            settings,
                            br#"{"version":1,"settings":{"focus.mode":42}}"#.to_vec(),
                        );
                        settings
                    }
                    Publication::Recreated => settings,
                };
                manifest_notification(&mut rig, first);
                rig.server.settle().await.unwrap();
                let initial = rig.server.layout_running.take().unwrap().await.unwrap();
                assert!(
                    matches!(&initial, LayoutOutcome::SpaceFile { file, .. } if file.path() == first)
                );
                match publication {
                    Publication::Discarded => {
                        rig.store
                            .write_quiet(&rig.space, settings, clean_settings.to_vec());
                        manifest_notification(&mut rig, settings);
                        manifest_notification(&mut rig, lock);
                    }
                    Publication::Changed | Publication::PrivateAbsent => {
                        manifest_notification(&mut rig, lock)
                    }
                    Publication::Absent => manifest_notification(&mut rig, settings),
                    Publication::Recreated => {
                        rig.store
                            .remove_outside(&rig.space, "panels/ordinary/panel.json");
                        rig.read("ordinary", PanelRead::Missing);
                        rig.server.consume_panel_events();
                        rig.server.accept_selection_changes();
                        read_plugin(&mut rig, "ordinary", "focus@1/popup");
                    }
                }
                rig.server.apply_layout_outcome(initial);
                rig.server.settle().await.unwrap();
                if matches!(
                    publication,
                    Publication::Changed | Publication::Absent | Publication::PrivateAbsent
                ) {
                    assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
                    assert!(rig.server.conns[&owner].panel_out.iter().any(|item|
                        matches!(item, PanelOut::Answer(answer) if writer_manifest_answer(answer, 20))),
                        "{publication:?} must retire the identity before the sibling read ends");
                }
                while rig.server.layout_running.is_some() {
                    finish_writer_reread(&mut rig).await;
                }
                if matches!(publication, Publication::PrivateAbsent) {
                    let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                    assert_eq!(active.selection.request, RequestId(3));
                    assert_eq!(active.handles, [view.panel.as_str()]);
                    assert!(
                        matches!(
                            rig.server.scheduler.detail_manifest(&rig.space, owner, &view.panel),
                            Err(ManifestRefusal::NoManifest(why)) if why.contains("params.mode")
                        ),
                        "the same committed handle must authoritatively publish an absent manifest"
                    );
                }
                if matches!(
                    publication,
                    Publication::Changed | Publication::Absent | Publication::PrivateAbsent
                ) {
                    let (path, clean) = if first == settings {
                        (settings, clean_settings.as_slice())
                    } else {
                        (lock, clean_lock.as_slice())
                    };
                    rig.store.write_quiet(&rig.space, path, clean.to_vec());
                    manifest_notification(&mut rig, path);
                    rig.server.settle().await.unwrap();
                    finish_writer_reread(&mut rig).await;
                }
                assert_eq!(
                    rig.server
                        .scheduler
                        .execution_manifest(&rig.space, "ordinary")
                        .unwrap()
                        .hash,
                    hash
                );
                writer_manifest(&mut rig, owner, 22, "ordinary");
                writer.batch();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                assert_writer_manifest(&batch, 22, &hash);
                if matches!(publication, Publication::Discarded) {
                    assert_writer_manifest(&batch, 20, &hash);
                    assert_writer_manifest(&batch, 21, private_hash);
                } else {
                    assert_manifest_refusal(
                        &batch,
                        20,
                        "changed before it could be read; request it again",
                    );
                    if check_private {
                        let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                        assert_eq!(active.selection.request, RequestId(3));
                        assert_eq!(active.handles, [view.panel.as_str()]);
                        assert_manifest_refusal(
                            &batch,
                            21,
                            "changed before it could be read; request it again",
                        );
                        writer_manifest(&mut rig, owner, 23, &view.panel);
                        rig.server.flush(rig.server.clock.now());
                        assert_writer_manifest(&writer.batch(), 23, private_hash);
                    }
                }
            }
        }

        async fn unchanged_manifest_reads_cross_two_fences() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let hash = rig
                .server
                .scheduler
                .execution_manifest(&rig.space, "issues")
                .unwrap()
                .hash;
            settled_manifest_writer(&mut rig, &mut writer).await;
            hold_writer(&mut rig, owner, 30);
            writer_manifest(&mut rig, owner, 20, "issues");
            writer_manifest(&mut rig, owner, 21, &view.panel);
            manifest_notification(&mut rig, SpaceFile::Settings.path());
            assert_eq!(rig.server.conns[&owner].held_manifests.len(), 2);
            rig.server.settle().await.unwrap();
            finish_writer_reread(&mut rig).await;
            assert!(rig.server.conns[&owner].held_manifests.is_empty());
            assert_eq!(panel_replies(&rig.server.conns[&owner]), 2);

            // A new fence can catch even a ready answer before the writer takes it.
            rig.server
                .scheduler
                .space_file_changed(&rig.space, SpaceFile::Lock);
            writer.batch();
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
            for id in [20, 21] {
                assert_no_writer_manifest_answer(&batch, id);
            }
            assert_eq!(rig.server.conns[&owner].held_manifests.len(), 2);
            rig.server.settle().await.unwrap();
            finish_writer_reread(&mut rig).await;
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_manifest(&batch, 20, &hash);
            assert_writer_manifest(&batch, 21, view.plugin.manifest_hash.as_deref().unwrap());

            read_plugin(&mut rig, "ordinary", "focus@1/log");
            let before = rig
                .server
                .scheduler
                .execution_manifest(&rig.space, "ordinary")
                .unwrap();
            hold_writer(&mut rig, owner, 32);
            writer_manifest(&mut rig, owner, 22, "ordinary");
            read_plugin(&mut rig, "ordinary", "focus@1/popup");
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            // With no input fence the ordinary call still reads the live panel at flush.
            let current = rig
                .server
                .scheduler
                .execution_manifest(&rig.space, "ordinary")
                .unwrap();
            assert_ne!(current.hash, before.hash);
            assert_writer_manifest(&writer.batch(), 22, &current.hash);
        }

        #[tokio::test]
        async fn manifest_reread_private_baseline_retires_under_a_continuous_fence() {
            const SETTINGS: &[u8] = br#"{"version":1,"settings":{}}"#;
            const LOCK: &[u8] = br#"{"version":1,"plugins":{}}"#;
            let cases: [(SpaceFile, &[u8], bool); 4] = [
                (
                    SpaceFile::Settings,
                    br#"{"version":1,"settings":{"focus.mode":"new"}}"#,
                    true,
                ),
                (SpaceFile::Lock, b"[", true),
                (
                    SpaceFile::Settings,
                    br#"{"version":1,"settings":{"unused.key":"x"}}"#,
                    false,
                ),
                (SpaceFile::Lock, br#"{"version": 1, "plugins": {}}"#, false),
            ];
            for (file, accepted, changes) in cases {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let hash = view.plugin.manifest_hash.as_deref().unwrap();
                settled_manifest_writer(&mut rig, &mut writer).await;
                hold_writer(&mut rig, owner, 30);
                writer_manifest(&mut rig, owner, 20, &view.panel);
                let (sibling, restored) = match file {
                    SpaceFile::Settings => (SpaceFile::Lock, SETTINGS),
                    SpaceFile::Lock => (SpaceFile::Settings, LOCK),
                };

                rig.store
                    .write_quiet(&rig.space, file.path(), accepted.to_vec());
                manifest_notification(&mut rig, file.path());
                rig.server.settle().await.unwrap();
                let initial = rig.server.layout_running.take().unwrap().await.unwrap();
                manifest_notification(&mut rig, sibling.path());
                rig.server.apply_layout_outcome(initial);
                rig.server.settle().await.unwrap();
                assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));

                // Restored before the sibling read ends, so the fence never lifts.
                rig.store
                    .write_quiet(&rig.space, file.path(), restored.to_vec());
                manifest_notification(&mut rig, file.path());
                rig.server.settle().await.unwrap();
                finish_writer_reread(&mut rig).await;
                assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
                finish_writer_reread(&mut rig).await;
                assert!(!rig.server.scheduler.manifest_inputs_reading(&rig.space));

                writer.batch();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                if changes {
                    assert_manifest_refusal(
                        &batch,
                        20,
                        "changed before it could be read; request it again",
                    );
                } else {
                    assert_writer_manifest(&batch, 20, hash);
                }
                writer_manifest(&mut rig, owner, 21, &view.panel);
                rig.server.flush(rig.server.clock.now());
                assert_writer_manifest(&writer.batch(), 21, hash);
            }
        }

        /// Holds a private manifest ask on a lockfile read, applies `accept` and then `restore`
        /// before that read lands, and returns the answer with the hash the View was opened with.
        async fn private_ask_across<T>(
            accept: impl FnOnce(&mut Rig) -> T,
            restore: impl FnOnce(&mut Rig, T),
        ) -> (Vec<DaemonMessage>, String) {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            settled_manifest_writer(&mut rig, &mut writer).await;
            hold_writer(&mut rig, owner, 30);
            writer_manifest(&mut rig, owner, 20, &view.panel);
            manifest_notification(&mut rig, SpaceFile::Lock.path());
            rig.server.settle().await.unwrap();

            let accepted = accept(&mut rig);
            rig.server.settle().await.unwrap();
            restore(&mut rig, accepted);
            rig.server.settle().await.unwrap();
            assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
            while rig.server.layout_running.is_some() {
                finish_writer_reread(&mut rig).await;
            }
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            (writer.batch(), view.plugin.manifest_hash.unwrap())
        }

        fn restore_trust(rig: &mut Rig, original: HostTrustSnapshot) {
            rig.trust
                .set((*original.file).clone(), (*original.plugins).clone());
            rig.server.reread_host_trust();
        }

        #[tokio::test]
        async fn manifest_reread_refuses_a_private_ask_across_a_changed_plugin() {
            let (batch, _) = private_ask_across(
                |rig| {
                    let original = rig.trust.current();
                    let mut plugins = (*original.plugins).clone();
                    let approved = plugins
                        .iter_mut()
                        .filter_map(|plugin| plugin.approved.as_mut().ok())
                        .find(|approved| approved.manifest.name == "focus")
                        .unwrap();
                    let popup = Arc::make_mut(approved)
                        .manifest
                        .panels
                        .get_mut("popup")
                        .unwrap();
                    popup.params.properties.get_mut("mode").unwrap().default = Some(json!("after"));
                    rig.trust.set((*original.file).clone(), plugins);
                    rig.server.reread_host_trust();
                    original
                },
                restore_trust,
            )
            .await;
            assert_manifest_refusal(&batch, 20, "changed before it could be read");
        }

        #[tokio::test]
        async fn manifest_reread_refuses_a_private_ask_across_a_removed_plugin() {
            let (batch, _) = private_ask_across(
                |rig| {
                    let original = rig.trust.current();
                    rig.trust.uninstall(&Scope::Host, "focus");
                    rig.server.reread_host_trust();
                    original
                },
                restore_trust,
            )
            .await;
            assert_manifest_refusal(&batch, 20, "changed before it could be read");
        }

        /// A save installs its settings itself, with the trust state when it recorded the
        /// value's approval.
        fn save_settings(rig: &mut Rig, bytes: &[u8], approval_recorded: bool) {
            rig.store
                .write_quiet(&rig.space, SpaceFile::Settings.path(), bytes.to_vec());
            let trust = approval_recorded.then(|| rig.trust.current());
            rig.server.scheduler.setting_saved(
                &rig.space,
                crate::model::parse_space_settings(bytes).unwrap(),
                ContentHash([bytes.len() as u8; 32]),
                trust,
                rig.server.clock.now(),
                START_WALL_MS,
            );
        }

        /// Both saves land before the queued read, so only they ever install the change.
        async fn private_ask_across_a_saved_setting(approval_recorded: bool) {
            let (batch, _) = private_ask_across(
                |rig| {
                    let bytes = br#"{"version":1,"settings":{"focus.mode":"new"}}"#;
                    save_settings(rig, bytes, approval_recorded);
                },
                |rig, ()| {
                    let bytes = br#"{"version":1,"settings":{}}"#;
                    save_settings(rig, bytes, approval_recorded);
                },
            )
            .await;
            assert_manifest_refusal(&batch, 20, "changed before it could be read");
        }

        #[tokio::test]
        async fn manifest_reread_refuses_a_private_ask_across_a_saved_setting() {
            private_ask_across_a_saved_setting(false).await;
        }

        #[tokio::test]
        async fn manifest_reread_refuses_a_private_ask_across_an_approved_saved_setting() {
            private_ask_across_a_saved_setting(true).await;
        }

        #[tokio::test]
        async fn manifest_reread_answers_a_private_ask_across_unrelated_trust_updates() {
            let (batch, hash) = private_ask_across(
                |rig| {
                    rig.trust.approve(
                        &"abc0".repeat(16),
                        &rig.space.0,
                        "unrelated",
                        BTreeMap::new(),
                    );
                    rig.server.reread_host_trust();
                },
                |rig, ()| {
                    rig.trust.install(
                        Scope::Host,
                        &[
                            (
                                "plugin.json",
                                r#"{"version":1,"name":"other","release":"1.0.0","panels":{
                                "log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#,
                            ),
                            ("l.js", "export default () => [];"),
                        ],
                    );
                    rig.server.reread_host_trust();
                },
            )
            .await;
            assert_writer_manifest(&batch, 20, &hash);
        }

        #[tokio::test]
        async fn manifest_reread_expiry_and_backlog_are_isolated() {
            manifest_expiry_wins_at_settlement().await;
            reparking_keeps_the_original_manifest_deadline().await;
            manifest_backlog_does_not_follow_other_output().await;
            ordinary_manifest_scope_uses_the_live_space_list().await;
            for renewed in [false, true] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let hash = rig
                    .server
                    .scheduler
                    .execution_manifest(&rig.space, "issues")
                    .unwrap()
                    .hash;
                let other = add_manifest_test_space(&mut rig).await;
                settled_manifest_writer(&mut rig, &mut writer).await;
                hold_writer(&mut rig, owner, 30);
                manifest_notification(&mut rig, SpaceFile::Settings.path());
                for (request, panel) in [(20, "issues"), (21, view.panel.as_str())] {
                    rig.server.get_execution_manifest(
                        owner,
                        GetExecutionManifest {
                            request: RequestId(request),
                            space: rig.space.0.clone(),
                            panel: panel.to_owned(),
                        },
                        Millis(200),
                    );
                }
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Settings,
                    read: Ok(None),
                });
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.server.reconcile_detail_modals();
                rig.server.settle_held_manifests(Millis(5_199));
                assert!(rig.server.conns[&owner].held_manifests.is_empty());
                assert_eq!(panel_replies(&rig.server.conns[&owner]), 2);
                if renewed {
                    rig.server
                        .watch_layout(owner, RequestId(31), other.0, Millis(5_200));
                    rig.watch(owner, 32);
                    rig.server.queue_layouts();
                }
                writer.batch();
                rig.server.flush(Millis(5_201));
                let batch = writer.batch();
                if renewed {
                    assert_manifest_refusal(&batch, 20, "watch of that space changed");
                    assert_writer_error(&batch, 21, ErrorCode::UnknownPanel);
                } else {
                    assert_writer_manifest(&batch, 20, &hash);
                    assert_writer_manifest(
                        &batch,
                        21,
                        view.plugin.manifest_hash.as_deref().unwrap(),
                    );
                }
            }
        }

        async fn reparking_keeps_the_original_manifest_deadline() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            settled_manifest_writer(&mut rig, &mut writer).await;
            hold_writer(&mut rig, owner, 30);

            let intake = Millis(200);
            let deadline = intake.saturating_add(MANIFEST_HOLD_MAX);
            manifest_notification(&mut rig, SpaceFile::Settings.path());
            for (request, panel) in [(20, "issues"), (21, view.panel.as_str())] {
                rig.server.get_execution_manifest(
                    owner,
                    GetExecutionManifest {
                        request: RequestId(request),
                        space: rig.space.0.clone(),
                        panel: panel.to_owned(),
                    },
                    intake,
                );
            }
            rig.server.pump_scheduler();
            let read = rig.server.layout_running.take().expect("settings read");
            let outcome = tokio::time::timeout(crate::testing::ANSWER_WAIT, read)
                .await
                .unwrap()
                .unwrap();
            assert!(matches!(
                outcome,
                LayoutOutcome::SpaceFile {
                    file: SpaceFile::Settings,
                    ..
                }
            ));
            rig.server.apply_layout_outcome(outcome);
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.server.reconcile_detail_modals();
            rig.server.settle_held_manifests(Millis(deadline.0 - 2));
            let state = &rig.server.conns[&owner];
            assert_eq!(state.panel_out.len(), 2);
            assert!(state
                .panel_out
                .iter()
                .all(|item| matches!(item, PanelOut::BoundManifest(_))));
            assert!(state.held_manifests.is_empty());

            // A real lockfile notification catches the ready replies behind the busy writer.
            manifest_notification(&mut rig, SpaceFile::Lock.path());
            rig.server.pump_scheduler();
            assert!(rig.server.layout_running.is_some());
            rig.server.settle_held_manifests(Millis(deadline.0 - 1));
            let state = &rig.server.conns[&owner];
            assert!(state.panel_out.is_empty());
            assert_eq!(state.held_manifests.len(), 2);
            rig.server.settle_held_manifests(deadline);
            writer.batch();
            rig.server.flush(deadline);
            assert!(
                !writer.queue.is_empty(),
                "the re-parked replies must expire at their original deadline"
            );
            let batch = writer.batch();
            for id in [20, 21] {
                assert_manifest_refusal(&batch, id, Scheduler::MANIFEST_INPUTS_READING);
            }
            assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
            finish_writer_reread(&mut rig).await;
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
            for id in [20, 21] {
                assert_no_writer_manifest_answer(&batch, id);
            }
        }

        async fn manifest_expiry_wins_at_settlement() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            settled_manifest_writer(&mut rig, &mut writer).await;
            let intake = Millis(200);
            let deadline = Millis(5_200);
            manifest_notification(&mut rig, SpaceFile::Settings.path());
            for (request, panel) in [(20, "issues"), (21, view.panel.as_str())] {
                rig.server.get_execution_manifest(
                    owner,
                    GetExecutionManifest {
                        request: RequestId(request),
                        space: rig.space.0.clone(),
                        panel: panel.to_owned(),
                    },
                    intake,
                );
            }
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 30);
            for id in [20, 21] {
                assert_no_writer_manifest_answer(&batch, id);
            }
            assert_eq!(panel_replies(&rig.server.conns[&owner]), 2);
            rig.server.settle_held_manifests(Millis(5_199));
            assert_eq!(rig.server.conns[&owner].held_manifests.len(), 2);
            assert!(!rig.server.has_pending(Millis(5_199)));
            hold_writer(&mut rig, owner, 31);

            // A second notification supersedes the first result but doesn't renew the wait.
            manifest_notification(&mut rig, SpaceFile::Settings.path());
            for _ in 0..2 {
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Settings,
                    read: Ok(None),
                });
            }
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.server.reconcile_detail_modals();
            assert!(rig.server.scheduler.selection_ready(&rig.space));
            rig.server.settle_held_manifests(deadline);
            let state = &rig.server.conns[&owner];
            assert!(state.held_manifests.is_empty());
            assert_eq!(panel_replies(state), 2);
            writer.batch();
            rig.server.flush(deadline);
            let batch = writer.batch();
            for id in [20, 21] {
                assert_manifest_refusal(&batch, id, Scheduler::MANIFEST_INPUTS_READING);
            }
        }

        async fn add_manifest_test_space(rig: &mut Rig) -> SpaceId {
            let dir = rig._dir.path().join("other");
            std::fs::create_dir_all(&dir).unwrap();
            let space = SpaceId(dir.to_str().unwrap().to_owned());
            rig.store.write_quiet(
                &space,
                "panels/issues/panel.json",
                br#"{"version":1,"plugin":"focus@1/log"}"#.to_vec(),
            );
            let backend = rig.server.driver.backend();
            backend
                .spawn(SpawnSpec {
                    argv: vec!["sh".to_owned()],
                    cwd: space.0.clone(),
                    env: BTreeMap::new(),
                    labels: BTreeMap::new(),
                    group: None,
                    cols: 80,
                    rows: 24,
                })
                .await
                .unwrap();
            rig.server
                .terminals
                .apply_list(&backend.list().await.unwrap());
            rig.server.add_terminal_spaces(rig.server.clock.now());
            rig.drain_panels().await;
            rig.ready();
            space
        }

        async fn manifest_backlog_does_not_follow_other_output() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let other = add_manifest_test_space(&mut rig).await;
            settled_manifest_writer(&mut rig, &mut writer).await;
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            let now = rig.server.clock.now();
            rig.server
                .watch_layout(witness, RequestId(1), other.0.clone(), now);
            rig.server
                .layouts
                .apply_read(&other, crate::core::LayoutRead::Missing, now);
            rig.server.queue_layouts();
            rig.server.flush(now);
            witness_writer.batch();

            manifest_notification(&mut rig, SpaceFile::Settings.path());
            writer_manifest(&mut rig, owner, 20, "issues");
            writer_manifest(&mut rig, owner, 21, &view.panel);
            writer_manifest(&mut rig, owner, 22, "missing");
            writer_manifest(&mut rig, owner, 23, "../invalid");
            writer_manifest(&mut rig, witness, 24, "issues");
            rig.server.handle_event(ConnEvent::Message(
                witness,
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request: RequestId(25),
                    space: other.0.clone(),
                    panel: "issues".to_owned(),
                }),
            ));
            let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 30);
            for id in [20, 21] {
                assert_no_writer_manifest_answer(&batch, id);
            }
            assert_writer_error(&batch, 22, ErrorCode::UnknownPanel);
            assert_writer_error(&batch, 23, ErrorCode::InvalidRequest);
            let witnessed = witness_writer.batch();
            assert_manifest_refusal(&witnessed, 24, "isn't watching that space");
            assert_writer_manifest(
                &witnessed,
                25,
                &rig.server
                    .scheduler
                    .execution_manifest(&other, "issues")
                    .unwrap()
                    .hash,
            );
            assert!(rig.server.conns[&witness].held_manifests.is_empty());

            // The two parked asks fill the control lane exactly. The next reply, even
            // unrelated, applies the existing overflow policy rather than a second cap.
            assert_eq!(panel_replies(&rig.server.conns[&owner]), 2);
            rig.server.options.watch_answer_limit = 2;
            writer_kind(&mut rig, owner, 31, "not a hash");
            assert!(!rig.server.conns.contains_key(&owner));
            assert!(matches!(
                writer.queue.try_recv(),
                Err(mpsc::error::TryRecvError::Disconnected)
            ));

            let closed = rig.connect();
            let mut closed_writer = HeldWriter::attach(&mut rig, closed);
            rig.watch(closed, 1);
            rig.server.queue_layouts();
            rig.server.flush(now);
            closed_writer.batch();
            writer_manifest(&mut rig, closed, 20, "issues");
            assert_eq!(panel_replies(&rig.server.conns[&closed]), 1);
            rig.server.handle_event(ConnEvent::Closed(closed));
            assert!(!rig.server.conns.contains_key(&closed));
            assert!(matches!(
                closed_writer.queue.try_recv(),
                Err(mpsc::error::TryRecvError::Disconnected)
            ));
            rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                space: rig.space.clone(),
                file: SpaceFile::Settings,
                read: Ok(None),
            });
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.server.settle_held_manifests(now);
            let survivor = manifest_barrier_batch(&mut rig, witness, &mut witness_writer, 32);
            for id in [20, 21] {
                assert_no_writer_manifest_answer(&survivor, id);
            }
        }

        async fn ordinary_manifest_scope_uses_the_live_space_list() {
            #[derive(Clone, Copy, Debug)]
            enum Unlisted {
                AtIntake,
                BeforeParking,
                WhileHeld,
                AtSend,
            }

            for unlisted in [
                Unlisted::AtIntake,
                Unlisted::BeforeParking,
                Unlisted::WhileHeld,
                Unlisted::AtSend,
            ] {
                let (mut rig, owner, mut writer, _) = detail_writer_draw().await;
                settled_manifest_writer(&mut rig, &mut writer).await;
                let revision = rig
                    .server
                    .panels
                    .get(&rig.space, "issues")
                    .unwrap()
                    .0
                    .revision;
                hold_writer(&mut rig, owner, 30);
                if matches!(unlisted, Unlisted::BeforeParking) {
                    writer_manifest(&mut rig, owner, 20, "issues");
                }
                if matches!(unlisted, Unlisted::BeforeParking | Unlisted::AtIntake) {
                    rig.server.terminals.apply_list(&[]);
                }
                manifest_notification(&mut rig, SpaceFile::Settings.path());
                if !matches!(unlisted, Unlisted::BeforeParking) {
                    writer_manifest(&mut rig, owner, 20, "issues");
                }
                if matches!(unlisted, Unlisted::WhileHeld | Unlisted::AtSend) {
                    assert_eq!(rig.server.conns[&owner].held_manifests.len(), 1);
                    if matches!(unlisted, Unlisted::AtSend) {
                        rig.server.settle().await.unwrap();
                        finish_writer_reread(&mut rig).await;
                        assert!(matches!(
                            rig.server.conns[&owner].panel_out.front(),
                            Some(PanelOut::BoundManifest(_))
                        ));
                    }
                    rig.server.terminals.apply_list(&[]);
                } else {
                    assert!(
                        rig.server.conns[&owner].held_manifests.is_empty(),
                        "{unlisted:?}: an unlisted space must not be admitted"
                    );
                }
                assert!(!rig.server.terminals.space_listed(&rig.space));
                assert_eq!(rig.server.layouts.watched(owner), Some(&rig.space));
                assert_eq!(
                    rig.server
                        .panels
                        .get(&rig.space, "issues")
                        .unwrap()
                        .0
                        .revision,
                    revision
                );
                match unlisted {
                    Unlisted::WhileHeld => {
                        assert!(rig.server.scheduler.manifest_inputs_reading(&rig.space));
                        rig.server.settle_held_manifests(rig.server.clock.now());
                        assert!(
                            rig.server.conns[&owner].held_manifests.is_empty(),
                            "the space was lost while the read was still held"
                        );
                    }
                    Unlisted::AtSend => {
                        assert!(rig
                            .server
                            .scheduler
                            .execution_manifest(&rig.space, "issues")
                            .is_ok());
                    }
                    _ => {}
                }
                writer.batch();
                let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 31);
                assert_writer_error(&batch, 20, ErrorCode::UnknownSpace);
                assert_eq!(
                    batch
                        .iter()
                        .filter(|msg| writer_manifest_answer(msg, 20))
                        .count(),
                    1,
                    "{unlisted:?}"
                );
                if rig.server.scheduler.manifest_inputs_reading(&rig.space) {
                    rig.server.settle().await.unwrap();
                    finish_writer_reread(&mut rig).await;
                }
                let batch = manifest_barrier_batch(&mut rig, owner, &mut writer, 32);
                assert_no_writer_manifest_answer(&batch, 20);
            }
        }

        fn read_plugin(rig: &mut Rig, id: &str, plugin: &str) {
            use sha2::Digest;
            let bytes = json!({"version":1,"plugin":plugin})
                .to_string()
                .into_bytes();
            rig.store.write_outside(
                &rig.space,
                &format!("panels/{id}/panel.json"),
                bytes.clone(),
            );
            rig.read(
                id,
                PanelRead::Found {
                    hash: crate::model::ContentHash(sha2::Sha256::digest(&bytes).into()),
                    bytes,
                },
            );
            rig.server.consume_panel_events();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
        }

        async fn related_writer_draw() -> (Rig, ConnectionId, HeldWriter, SelectRelatedDetail) {
            use combine_protocol::{RelatedDetailList, RelatedDetailLocator};
            let (mut rig, owner, mut writer, _) = detail_writer_draw().await;
            let kind = json!({
                "version":1, "title":"Other setter", "record":"combine/issue@1", "view":{},
                "selection":{"sets":"selected_issue","value":"/title","schema":
                    RecordTypeRegistry::shipped().unwrap().schema(RecordType::Issue).json()["properties"]["ref"]}
            }).to_string();
            const LOADER: &str = "export default () => [];";
            rig.trust.install(Scope::Host, &[
                ("plugin.json", r#"{"version":1,"name":"related-fixture","release":"1.0.0","kinds":["setter"],"panels":{
                    "detail":{"title":"Shared detail","kind":"combine@1/issue-detail","loader":"l.js",
                        "refresh":{"on_event":[{"topic":"terminal.finished"}]}},
                    "conflict":{"title":"Other setter","kind":"related-fixture@1/setter","loader":"l.js"}}}"#),
                ("kinds/setter.json", &kind),
                ("l.js", LOADER),
            ]);
            rig.trust.install(Scope::Host, &[
                ("plugin.json", r#"{"version":1,"name":"github","release":"2.0.0","panels":{
                    "issue-detail":{"title":"Issue detail","kind":"combine@1/issue-detail","loader":"l.js"}}}"#),
                ("l.js", LOADER),
            ]);
            rig.server.reread_host_trust();
            read_plugin(&mut rig, "linked", "related-fixture@1/detail");
            rig.server.layouts.place(
                &rig.space,
                PanelId::new("linked").unwrap(),
                None,
                rig.server.clock.now(),
            );
            rig.approve();
            let order = take_order(&mut rig, "linked");
            let mut issue = issue_row(7);
            issue["updated_at"] = json!("2026-12-01T00:00:00Z");
            writer_finish(
                &mut rig,
                &order,
                json!({"type":"combine/issue_detail@1","records":[{
                    "issue":issue, "body_markdown":"Detail", "comments":[],
                    "links":[{"type":"issue","rel":"relates","label":"Another issue","ref":issue_row(8)["ref"]}]
                }]}),
            );
            settle_writer_idle(&mut rig, &mut writer).await;
            assert!(!rig.server.scheduler.is_dependent(&rig.space, "linked"));
            let offer = &rig.server.conns[&owner].result_offers["linked"];
            let request = SelectRelatedDetail::new(
                RequestId(3),
                rig.space.0.clone(),
                "linked".into(),
                offer.result_id,
                None,
                RelatedDetailLocator {
                    list: RelatedDetailList::Detail,
                    index: 0,
                    source_activation: None,
                },
            );
            (rig, owner, writer, request)
        }

        fn writer_related(
            rig: &mut Rig,
            owner: ConnectionId,
            locator: &SelectRelatedDetail,
            id: u64,
        ) {
            let mut request = locator.clone();
            request.request = RequestId(id);
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::SelectRelatedDetail(request),
            ));
        }

        fn related_held(rig: &Rig, owner: ConnectionId) -> crate::core::SelectionContext {
            rig.server
                .selections
                .detail_context(&rig.space, owner, &["selected_issue".into()])
        }

        #[tokio::test]
        async fn related_ref_current_entry_before_writer_commit() {
            let (mut rig, owner, mut writer, source) = related_writer_draw().await;
            let mut wrong_generation = source.clone();
            wrong_generation.target_generation = Some(u64::MAX);
            let mut absent = source.clone();
            absent.related.index = 1;
            hold_writer(&mut rig, owner, 40);
            writer_related(&mut rig, owner, &source, 3);
            let accepted = related_held(&rig, owner);
            assert_eq!(accepted.state["selected_issue"]["id"], "8");
            writer_related(&mut rig, owner, &wrong_generation, 4);
            writer_related(&mut rig, owner, &absent, 5);
            assert_eq!(related_held(&rig, owner), accepted);
            let detail = &rig.server.conns[&owner].detail;
            assert_eq!(
                detail.proposal.as_ref().unwrap().selection.request,
                RequestId(3)
            );
            assert!(detail.active.is_none());
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let messages = writer.batch();
            assert_eq!(
                writer_receipt(&messages, 3).0,
                DetailOutcome::Opened,
                "a shared offer may omit its generation"
            );
            assert_writer_error(&messages, 4, ErrorCode::InvalidRequest);
            assert_writer_error(&messages, 5, ErrorCode::InvalidRequest);
            let original = rig.server.conns[&owner].detail.active.as_ref().unwrap();
            let original_panel = original.handles[0].clone();

            // The same Ref doesn't independently retire the old activation. Only the
            // accepted replacement batch ends its authority.
            hold_writer(&mut rig, owner, 41);
            let mut stamped = source.clone();
            stamped.target_generation =
                Some(rig.server.conns[&owner].result_offers["linked"].target_generation);
            writer_related(&mut rig, owner, &stamped, 6);
            writer_related(&mut rig, owner, &absent, 7);
            let detail = &rig.server.conns[&owner].detail;
            assert_eq!(
                detail.active.as_ref().unwrap().selection.request,
                RequestId(3)
            );
            assert_eq!(
                detail.proposal.as_ref().unwrap().selection.request,
                RequestId(6)
            );
            assert_eq!(related_held(&rig, owner), accepted);
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let messages = writer.batch();
            assert_eq!(writer_receipt(&messages, 6).0, DetailOutcome::Opened);
            assert_writer_error(&messages, 7, ErrorCode::InvalidRequest);
            let snapshots: Vec<_> = messages
                .iter()
                .filter_map(|message| match message {
                    DaemonMessage::DetailModalState(snapshot) => {
                        Some((snapshot.activation, snapshot.views.is_empty()))
                    }
                    _ => None,
                })
                .collect();
            assert_eq!(snapshots, [(RequestId(3), true), (RequestId(6), false)]);
            writer_pull(&mut rig, owner, 8, &original_panel, 1);
            rig.server.flush(rig.server.clock.now());
            assert_writer_error(&writer.batch(), 8, ErrorCode::UnknownPanel);

            let now = rig.server.clock.now();
            let revision = rig
                .server
                .layouts
                .status(&rig.space)
                .unwrap()
                .layout_revision;
            rig.server
                .layouts
                .mutate(
                    owner,
                    &rig.space,
                    9,
                    revision,
                    vec![LayoutOp::RemovePanel {
                        panel: PanelId::new("linked").unwrap(),
                        tile: None,
                    }],
                    now,
                )
                .unwrap();
            assert!(
                rig.server.conns[&owner]
                    .result_offers
                    .contains_key("linked"),
                "the detached draw is still offered"
            );
            writer_related(&mut rig, owner, &source, 10);
            rig.server.flush(now);
            assert_writer_error(&writer.batch(), 10, ErrorCode::InvalidRequest);
            assert_eq!(related_held(&rig, owner), accepted);
            assert_eq!(
                rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .selection
                    .request,
                RequestId(6)
            );

            rig.server
                .layouts
                .place(&rig.space, PanelId::new("linked").unwrap(), None, now);
            rig.watch(owner, 11);
            assert_eq!(
                rig.server.conns[&owner].watch_unanswered,
                Some(RequestId(11))
            );
            writer_related(&mut rig, owner, &source, 12);
            rig.server.queue_layouts();
            rig.server.flush(now);
            assert_writer_error(&writer.batch(), 12, ErrorCode::InvalidRequest);
            assert_eq!(related_held(&rig, owner), accepted);
        }

        /// Starts a layout reread, as the daemon's own layout write does when it comes back
        /// through the watcher, then chooses `source` as request 3: it waits, unanswered.
        async fn hold_related(
            rig: &mut Rig,
            owner: ConnectionId,
            writer: &mut HeldWriter,
            source: &SelectRelatedDetail,
        ) {
            settle_writer_idle(rig, writer).await;
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            let before = related_held(rig, owner);
            writer_related(rig, owner, source, 3);
            rig.server.settle().await.unwrap();
            assert_eq!(related_held(rig, owner), before);
            assert_eq!(rig.server.conns[&owner].detail.held.len(), 1);
            let answers = drain_writer(writer);
            assert!(
                answers.iter().all(|message| !answers_related(message, 3)),
                "{answers:?}"
            );
        }

        fn answers_related(message: &DaemonMessage, request: u64) -> bool {
            match message {
                DaemonMessage::DetailRowSelected(reply) => reply.request == RequestId(request),
                DaemonMessage::Error(error) => error.request == Some(RequestId(request)),
                _ => false,
            }
        }

        #[tokio::test]
        async fn related_link_waits_for_a_layout_reread() {
            let (mut rig, owner, mut writer, source) = related_writer_draw().await;
            hold_related(&mut rig, owner, &mut writer, &source).await;
            // A second link, wrong whatever the layout says, keeps its place behind the first.
            let mut absent = source.clone();
            absent.related.index = 1;
            writer_related(&mut rig, owner, &absent, 4);
            finish_writer_reread(&mut rig).await;
            let messages = drain_writer(&mut writer);
            assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Opened);
            assert_writer_error(&messages, 4, ErrorCode::InvalidRequest);
            assert_eq!(related_held(&rig, owner).state["selected_issue"]["id"], "8");
            let detail = &rig.server.conns[&owner].detail;
            assert_eq!(
                detail.active.as_ref().unwrap().selection.request,
                RequestId(3)
            );
            assert!(detail.held.is_empty());
        }

        #[tokio::test]
        async fn related_link_held_by_a_reread_is_checked_against_what_it_finds() {
            for case in ["unplaced", "unreadable", "rewatched", "retired", "too long"] {
                let (mut rig, owner, mut writer, source) = related_writer_draw().await;
                hold_related(&mut rig, owner, &mut writer, &source).await;
                let before = related_held(&rig, owner);
                let now = rig.server.clock.now();
                match case {
                    "unplaced" => {
                        let status = rig.server.layouts.status(&rig.space).unwrap();
                        let panel = PanelId::new("linked").unwrap();
                        rig.server
                            .layouts
                            .mutate(
                                owner,
                                &rig.space,
                                9,
                                status.layout_revision,
                                vec![LayoutOp::RemovePanel { panel, tile: None }],
                                now,
                            )
                            .unwrap();
                        finish_writer_reread(&mut rig).await;
                    }
                    "unreadable" => {
                        let failed = crate::core::LayoutRead::Failed("transient".to_owned());
                        rig.server.layouts.apply_read(&rig.space, failed, now);
                    }
                    "rewatched" => rig.watch(owner, 9),
                    "retired" => rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::RetireDetailModal(RetireDetailModal {
                            space: rig.space.0.clone(),
                            activation: RequestId(3),
                        }),
                    )),
                    _ => {
                        let state = rig.server.conns.get_mut(&owner).unwrap();
                        state.detail.held[0].deadline = now;
                    }
                }
                rig.server.settle().await.unwrap();
                let messages = drain_writer(&mut writer);
                assert_writer_error(&messages, 3, ErrorCode::InvalidRequest);
                assert_eq!(related_held(&rig, owner), before, "{case}");
                let detail = &rig.server.conns[&owner].detail;
                assert!(detail.held.is_empty(), "{case}");
                assert!(detail.active.is_none(), "{case}");
            }
        }

        #[tokio::test]
        async fn related_link_held_by_a_reread_gives_way_to_a_newer_gesture() {
            let (mut rig, owner, mut writer, source) = related_writer_draw().await;
            hold_related(&mut rig, owner, &mut writer, &source).await;
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::SetSelection(SetSelection {
                    request: RequestId(4),
                    space: rig.space.0.clone(),
                    key: "selected_issue".to_owned(),
                    value: combine_protocol::SelectionJson::new(issue_row(9)["ref"].to_string())
                        .unwrap(),
                    reason: combine_protocol::SelectionReason::Gesture,
                    expected: None,
                    chosen_in: None,
                }),
            ));
            finish_writer_reread(&mut rig).await;
            assert_writer_error(&drain_writer(&mut writer), 3, ErrorCode::InvalidRequest);
            assert_eq!(related_held(&rig, owner).state["selected_issue"]["id"], "9");
        }

        /// #289: a held related link keeps the tab and the panels named at the click, and is held to
        /// the layout the reread finds.
        #[tokio::test]
        async fn related_link_held_by_a_reread_keeps_the_layout_tab_it_named() {
            let main = || TileId::new("main").unwrap();
            let other = || TileId::new("t-1").unwrap();
            let seen: &[&str] = &["issues", "inspector"];
            for (case, from, to, shown, expected) in [
                ("moved in", other(), main(), None, DetailOutcome::Pinned),
                ("moved out", main(), other(), None, DetailOutcome::Opened),
                (
                    "shown, moved in",
                    other(),
                    main(),
                    Some(seen),
                    DetailOutcome::Pinned,
                ),
                (
                    "shown, moved out",
                    main(),
                    other(),
                    Some(seen),
                    DetailOutcome::Opened,
                ),
                (
                    "not shown",
                    other(),
                    main(),
                    Some(&seen[..1]),
                    DetailOutcome::Opened,
                ),
            ] {
                let shown = shown.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());
                let (mut rig, owner, mut writer, mut source) = related_writer_draw().await;
                // A follower of the linked issue: the plugin's detail panel, declared as one.
                rig.trust.install(Scope::Host, &[
                    ("plugin.json", r#"{"version":1,"name":"github","release":"2.0.0",
                        "detail_panels":[{"source":"list","targets":["issue-detail"]}],"panels":{
                        "list":{"title":"Issues","kind":"combine@1/issue-list","loader":"l.js"},
                        "issue-detail":{"title":"Issue detail","kind":"combine@1/issue-detail","loader":"l.js"}}}"#),
                    ("l.js", "export default () => [];"),
                ]);
                rig.server.reread_host_trust();
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                let panel = PanelId::new("inspector").unwrap();
                let change = |rig: &mut Rig, request: u64, ops: Vec<LayoutOp>| {
                    let now = rig.server.clock.now();
                    let revision = rig
                        .server
                        .layouts
                        .status(&rig.space)
                        .unwrap()
                        .layout_revision;
                    rig.server
                        .layouts
                        .mutate(owner, &rig.space, request, revision, ops, now)
                        .unwrap();
                };
                change(
                    &mut rig,
                    8,
                    vec![
                        LayoutOp::AddTab {
                            new_tab: crate::model::LayoutTabId::new("lt-1").unwrap(),
                            new_tile: other(),
                        },
                        LayoutOp::AddPanel {
                            panel: panel.clone(),
                            tile: Some(from.clone()),
                            activate: true,
                        },
                    ],
                );
                rig.server.queue_layouts();
                rig.store
                    .write_outside(&rig.space, "panels/inspector/panel.json", b"{}".to_vec());
                let listing = rig.store.list_dir(&rig.space, PANELS_DIR, 100).await;
                rig.server.apply_lane_outcome(LaneOutcome::Listed {
                    space: rig.space.clone(),
                    listing,
                });
                read_plugin(&mut rig, "inspector", "github@2/issue-detail");
                source.layout_tab = Some("main".to_owned());
                source.shown_panels = shown;
                hold_related(&mut rig, owner, &mut writer, &source).await;
                change(
                    &mut rig,
                    9,
                    vec![LayoutOp::MovePanel {
                        panel,
                        from: Some(from),
                        to_tile: to,
                        index: 0,
                    }],
                );
                finish_writer_reread(&mut rig).await;
                let messages = drain_writer(&mut writer);
                assert_eq!(writer_receipt(&messages, 3).0, expected, "{case}");
                let opened = expected == DetailOutcome::Opened;
                assert_eq!(!openings(&messages).is_empty(), opened, "{case}");
            }
        }

        /// Starts a layout reread and clicks the first row as request 3: the row is selected at
        /// once, and the answer that would open its detail waits.
        async fn click_during_reread(
            rig: &mut Rig,
            owner: ConnectionId,
            writer: &mut HeldWriter,
            result: u64,
        ) {
            settle_writer_idle(rig, writer).await;
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            writer_row(rig, owner, 3, result, 0);
            rig.server.settle().await.unwrap();
            assert_eq!(related_held(rig, owner).state["selected_issue"]["id"], "7");
            let answers = drain_writer(writer);
            assert!(
                answers.iter().all(|message| !answers_related(message, 3)),
                "{answers:?}"
            );
        }

        /// The activations whose detail the messages open.
        fn openings(messages: &[DaemonMessage]) -> Vec<RequestId> {
            messages
                .iter()
                .filter_map(|message| match message {
                    DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
                        Some(state.activation)
                    }
                    _ => None,
                })
                .collect()
        }

        #[tokio::test]
        async fn row_detail_waits_for_a_layout_reread() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            click_during_reread(&mut rig, owner, &mut writer, result).await;
            // Nothing else waits with it.
            writer_pull(&mut rig, owner, 4, "issues", result);
            rig.server.settle().await.unwrap();
            assert!(drain_writer(&mut writer).iter().any(|message| matches!(
                message, DaemonMessage::PanelResult(reply) if reply.request == RequestId(4)
            )));
            finish_writer_reread(&mut rig).await;
            let messages = drain_writer(&mut writer);
            assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Opened);
            assert_eq!(openings(&messages), [RequestId(3)]);
            assert!(rig.server.conns[&owner].detail.held.is_empty());
        }

        /// The tab and the panels named at the click are held to the layout the reread finds.
        #[tokio::test]
        async fn row_detail_held_by_a_reread_finds_the_detail_panel_in_the_named_tab_or_out_of_it()
        {
            let main = || TileId::new("main").unwrap();
            let other = || TileId::new("t-1").unwrap();
            let seen: &[&str] = &["issues", "inspector"];
            for (case, from, to, shown, expected) in [
                ("moved in", other(), main(), None, DetailOutcome::Pinned),
                ("moved out", main(), other(), None, DetailOutcome::Opened),
                (
                    "shown, moved in",
                    other(),
                    main(),
                    Some(seen),
                    DetailOutcome::Pinned,
                ),
                (
                    "shown, moved out",
                    main(),
                    other(),
                    Some(seen),
                    DetailOutcome::Opened,
                ),
                (
                    "not shown",
                    other(),
                    main(),
                    Some(&seen[..1]),
                    DetailOutcome::Opened,
                ),
            ] {
                let shown = shown.map(|ids| ids.iter().map(|id| (*id).to_owned()).collect());
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                install_inspector(&mut rig);
                let panel = PanelId::new("inspector").unwrap();
                let change = |rig: &mut Rig, request: u64, ops: Vec<LayoutOp>| {
                    let now = rig.server.clock.now();
                    let revision = rig
                        .server
                        .layouts
                        .status(&rig.space)
                        .unwrap()
                        .layout_revision;
                    rig.server
                        .layouts
                        .mutate(owner, &rig.space, request, revision, ops, now)
                        .unwrap();
                };
                change(
                    &mut rig,
                    8,
                    vec![
                        LayoutOp::AddTab {
                            new_tab: crate::model::LayoutTabId::new("lt-1").unwrap(),
                            new_tile: other(),
                        },
                        LayoutOp::AddPanel {
                            panel: panel.clone(),
                            tile: Some(from.clone()),
                            activate: true,
                        },
                    ],
                );
                rig.server.queue_layouts();
                rig.store
                    .write_outside(&rig.space, "panels/inspector/panel.json", b"{}".to_vec());
                let listing = rig.store.list_dir(&rig.space, PANELS_DIR, 100).await;
                rig.server.apply_lane_outcome(LaneOutcome::Listed {
                    space: rig.space.clone(),
                    listing,
                });
                read_plugin(&mut rig, "inspector", "inspect@1/detail");
                settle_writer_idle(&mut rig, &mut writer).await;
                rig.server.file_changed(FileChange {
                    space: rig.space.clone(),
                    path: LAYOUT_FILE.to_owned(),
                });
                assert!(rig.server.layouts.authoritative(&rig.space).is_none());
                let value = issue_row(7)["ref"].to_string();
                let mut click = SelectDetailRow::new(
                    RequestId(3),
                    rig.space.0.clone(),
                    "selected_issue".to_owned(),
                    combine_protocol::SelectionJson::new(value).unwrap(),
                    "issues".to_owned(),
                    result,
                    result,
                    0,
                    None,
                );
                click.layout_tab = Some("main".to_owned());
                click.shown_panels = shown;
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::SelectDetailRow(click),
                ));
                rig.server.settle().await.unwrap();
                assert_eq!(rig.server.conns[&owner].detail.held.len(), 1, "{case}");
                // Left undrained, the writer stays busy and the zero schedule never settles.
                drain_writer(&mut writer);
                change(
                    &mut rig,
                    9,
                    vec![LayoutOp::MovePanel {
                        panel,
                        from: Some(from),
                        to_tile: to,
                        index: 0,
                    }],
                );
                finish_writer_reread(&mut rig).await;
                let messages = drain_writer(&mut writer);
                assert_eq!(writer_receipt(&messages, 3).0, expected, "{case}");
                let opened = expected == DetailOutcome::Opened;
                assert_eq!(!openings(&messages).is_empty(), opened, "{case}");
            }
        }

        #[tokio::test]
        async fn row_detail_held_by_a_reread_is_checked_against_what_it_finds() {
            for (case, expected) in [
                ("unplaced", DetailOutcome::StaleSource),
                ("unreadable", DetailOutcome::NotReady),
                ("rewatched", DetailOutcome::Superseded),
                ("unwatched", DetailOutcome::Superseded),
                ("retired", DetailOutcome::Superseded),
                ("too long", DetailOutcome::NotReady),
            ] {
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                click_during_reread(&mut rig, owner, &mut writer, result).await;
                let now = rig.server.clock.now();
                match case {
                    "unplaced" => {
                        let status = rig.server.layouts.status(&rig.space).unwrap();
                        let panel = PanelId::new("issues").unwrap();
                        rig.server
                            .layouts
                            .mutate(
                                owner,
                                &rig.space,
                                9,
                                status.layout_revision,
                                vec![LayoutOp::RemovePanel { panel, tile: None }],
                                now,
                            )
                            .unwrap();
                        finish_writer_reread(&mut rig).await;
                    }
                    "unreadable" => {
                        let failed = crate::core::LayoutRead::Failed("transient".to_owned());
                        rig.server.layouts.apply_read(&rig.space, failed, now);
                    }
                    "rewatched" => rig.watch(owner, 9),
                    "unwatched" => rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::UnwatchLayout(combine_protocol::UnwatchLayout {}),
                    )),
                    "retired" => rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::RetireDetailModal(RetireDetailModal {
                            space: rig.space.0.clone(),
                            activation: RequestId(3),
                        }),
                    )),
                    _ => {
                        let state = rig.server.conns.get_mut(&owner).unwrap();
                        state.detail.held[0].deadline = now;
                    }
                }
                rig.server.settle().await.unwrap();
                let messages = drain_writer(&mut writer);
                let (outcome, value) = writer_receipt(&messages, 3);
                assert_eq!(outcome, expected, "{case}");
                assert_eq!(serde_json::from_str::<Value>(value).unwrap()["id"], "7");
                assert!(openings(&messages).is_empty(), "{case}");
                let detail = &rig.server.conns[&owner].detail;
                assert!(detail.held.is_empty(), "{case}");
                assert!(detail.active.is_none(), "{case}");
            }
        }

        #[tokio::test]
        async fn row_detail_held_by_a_reread_gives_way_to_a_newer_row() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            click_during_reread(&mut rig, owner, &mut writer, result).await;
            writer_row(&mut rig, owner, 4, result, 1);
            rig.server.settle().await.unwrap();
            // The older row is answered at once: the app sends one selection at a time.
            let messages = drain_writer(&mut writer);
            assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Superseded);
            assert!(!messages.iter().any(|message| answers_related(message, 4)));
            finish_writer_reread(&mut rig).await;
            let messages = drain_writer(&mut writer);
            assert_eq!(writer_receipt(&messages, 4).0, DetailOutcome::Opened);
            assert_eq!(openings(&messages), [RequestId(4)]);
            assert_eq!(related_held(&rig, owner).state["selected_issue"]["id"], "8");
        }

        #[tokio::test]
        async fn row_detail_held_by_a_reread_is_answered_before_a_later_selection() {
            use combine_protocol::SelectionReason;
            for (reason, held) in [
                (SelectionReason::Gesture, "9"),
                (SelectionReason::Cleared, ""),
            ] {
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                click_during_reread(&mut rig, owner, &mut writer, result).await;
                let json = |value: String| combine_protocol::SelectionJson::new(value).unwrap();
                let cleared = reason == SelectionReason::Cleared;
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::SetSelection(SetSelection {
                        request: RequestId(4),
                        space: rig.space.0.clone(),
                        key: "selected_issue".to_owned(),
                        value: json(if cleared {
                            "null".to_owned()
                        } else {
                            issue_row(9)["ref"].to_string()
                        }),
                        reason,
                        expected: cleared.then(|| json(issue_row(7)["ref"].to_string())),
                        chosen_in: None,
                    }),
                ));
                finish_writer_reread(&mut rig).await;
                let messages = drain_writer(&mut writer);
                assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Superseded);
                let place = |found: &dyn Fn(&DaemonMessage) -> bool| {
                    messages.iter().position(found).expect("answered")
                };
                assert!(
                    place(&|message| answers_related(message, 3))
                        < place(&|message| matches!(
                            message, DaemonMessage::SelectionSet(reply) if reply.request == RequestId(4)
                        ))
                );
                assert!(openings(&messages).is_empty());
                let state = related_held(&rig, owner).state;
                let id = state
                    .get("selected_issue")
                    .map_or("", |value| value["id"].as_str().unwrap());
                assert_eq!(id, held);
            }
        }

        #[tokio::test]
        async fn row_detail_held_by_a_reread_ends_with_an_automatic_clear() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            let kind = json!({
                "version":1, "title":"Title setter", "record":"combine/issue@1", "view":{},
                "selection":{"sets":"selected_issue","value":"/title","schema":{"type":"string"}}
            })
            .to_string();
            rig.trust.install(Scope::Host, &[
                ("plugin.json", r#"{"version":1,"name":"titles","release":"1.0.0","kinds":["setter"],"panels":{
                    "list":{"title":"Titles","kind":"titles@1/setter","loader":"l.js"}}}"#),
                ("kinds/setter.json", &kind),
                ("l.js", "export default () => [];"),
            ]);
            rig.server.reread_host_trust();
            click_during_reread(&mut rig, owner, &mut writer, result).await;
            // A setter with another schema comes and goes during the wait. It clears the
            // selection, and leaves the clicked row as provable as it was.
            read_plugin(&mut rig, "other-setter", "titles@1/list");
            assert!(related_held(&rig, owner).state.is_empty());
            rig.server.settle().await.unwrap();
            let mut messages = drain_writer(&mut writer);
            rig.store
                .remove_outside(&rig.space, "panels/other-setter/panel.json");
            rig.read("other-setter", PanelRead::Missing);
            finish_writer_reread(&mut rig).await;
            assert!(rig
                .server
                .selections
                .agrees_on_starter_ref(&rig.space, crate::core::RefKey::Issue));
            messages.extend(drain_writer(&mut writer));
            assert!(openings(&messages).is_empty(), "{messages:?}");
            assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Superseded);
            let place = |found: &dyn Fn(&DaemonMessage) -> bool| {
                messages.iter().position(found).expect("sent")
            };
            assert!(
                place(&|message| answers_related(message, 3))
                    < place(&|message| matches!(message, DaemonMessage::SelectionCleared(_)))
            );
        }

        #[tokio::test]
        async fn details_held_by_a_reread_are_answered_before_the_connection_turns_mcp() {
            for linked in [false, true] {
                let (mut rig, owner, mut writer) = if linked {
                    let (mut rig, owner, mut writer, source) = related_writer_draw().await;
                    hold_related(&mut rig, owner, &mut writer, &source).await;
                    (rig, owner, writer)
                } else {
                    let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                    click_during_reread(&mut rig, owner, &mut writer, result).await;
                    (rig, owner, writer)
                };
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::McpOpen(McpOpen {
                        request: RequestId(4),
                        caller: combine_protocol::McpCaller {
                            terminal_id: None,
                            terminal_socket: None,
                            cwd: Some(rig.space.0.clone()),
                            agent_socket: None,
                            agent_program: None,
                        },
                    }),
                ));
                assert!(rig.server.conns[&owner].mcp.is_some());
                assert!(rig.server.conns[&owner].detail.held.is_empty());
                finish_writer_reread(&mut rig).await;
                let messages = drain_writer(&mut writer);
                let place = |found: &dyn Fn(&DaemonMessage) -> bool| {
                    messages.iter().position(found).expect("answered")
                };
                assert!(
                    place(&|message| answers_related(message, 3))
                        < place(&|message| matches!(message, DaemonMessage::McpOpened(_)))
                );
                if linked {
                    assert_writer_error(&messages, 3, ErrorCode::InvalidRequest);
                } else {
                    assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Superseded);
                }
                assert!(openings(&messages).is_empty());
            }
        }

        #[tokio::test]
        async fn row_detail_held_by_a_reread_ends_with_its_connection() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            click_during_reread(&mut rig, owner, &mut writer, result).await;
            rig.server.handle_event(ConnEvent::Closed(owner));
            assert!(!rig.server.conns.contains_key(&owner));
            finish_writer_reread(&mut rig).await;
            assert!(openings(&drain_writer(&mut writer)).is_empty());
        }

        #[tokio::test]
        async fn related_ref_replacement_anchor_fences_lost_agreement() {
            use crate::core::RefKey;
            for opened in [false, true] {
                let (mut rig, owner, mut writer, source) = related_writer_draw().await;
                if !opened {
                    hold_writer(&mut rig, owner, 40);
                }
                writer_related(&mut rig, owner, &source, 3);
                let held = related_held(&rig, owner);
                assert_eq!(held.state["selected_issue"]["id"], "8");
                assert_eq!(held.last.as_deref(), Some("selected_issue"));
                assert!(rig
                    .server
                    .selections
                    .agrees_on_starter_ref(&rig.space, RefKey::Issue));
                let private = if opened {
                    approve_proposed_view(&mut rig, owner);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
                    let panel = rig.server.conns[&owner]
                        .detail
                        .active
                        .as_ref()
                        .unwrap()
                        .handles[0]
                        .clone();
                    rig.server.scheduler.tick(rig.server.clock.now());
                    let order = take_order(&mut rig, &panel);
                    writer_finish(
                        &mut rig,
                        &order,
                        json!({"type":"combine/issue_detail@1","records":[]}),
                    );
                    settle_writer_idle(&mut rig, &mut writer).await;
                    let offer = rig.server.conns[&owner]
                        .detail
                        .active
                        .as_ref()
                        .unwrap()
                        .offers[&panel]
                        .clone();
                    rig.server.file_changed(FileChange {
                        space: rig.space.clone(),
                        path: SpaceFile::Settings.path().into(),
                    });
                    writer_pull(&mut rig, owner, 4, &panel, offer.result_id);
                    rig.server.settle().await.unwrap();
                    assert_eq!(
                        rig.server.conns[&owner].result_out.front().unwrap().request,
                        RequestId(4)
                    );
                    assert!(drain_writer(&mut writer)
                        .iter()
                        .all(|message| !matches!(message, DaemonMessage::PanelResult(_))));
                    Some((panel, offer))
                } else {
                    assert!(rig.server.conns[&owner].detail.proposal.is_some());
                    None
                };
                read_plugin(&mut rig, "other-setter", "related-fixture@1/conflict");
                if let Some((panel, offer)) = private {
                    finish_writer_reread(&mut rig).await;
                    let messages = drain_writer(&mut writer);
                    assert_writer_error(&messages, 4, ErrorCode::UnknownPanel);
                    assert!(messages.iter().any(|message| matches!(message,
                        DaemonMessage::DetailModalState(state) if state.activation == RequestId(3) && state.views.is_empty())));
                    rig.store
                        .remove_outside(&rig.space, "panels/other-setter/panel.json");
                    rig.read("other-setter", PanelRead::Missing);
                    rig.server.consume_panel_events();
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    assert!(rig
                        .server
                        .selections
                        .agrees_on_starter_ref(&rig.space, RefKey::Issue));
                    writer_pull(&mut rig, owner, 5, &panel, offer.result_id);
                    rig.server.flush(rig.server.clock.now());
                    assert_writer_error(&writer.batch(), 5, ErrorCode::UnknownPanel);
                } else {
                    assert!(!rig
                        .server
                        .selections
                        .agrees_on_starter_ref(&rig.space, RefKey::Issue));
                    writer.batch();
                    rig.server.flush(rig.server.clock.now());
                    let messages = writer.batch();
                    assert_eq!(writer_receipt(&messages, 3).0, DetailOutcome::Superseded);
                    assert!(messages
                        .iter()
                        .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
                }
                assert_eq!(
                    related_held(&rig, owner),
                    held,
                    "same schema preserves the exact selection and last"
                );
                assert!(rig.server.conns[&owner].detail.active.is_none());
            }
        }

        /// Installs `inspect@1`, whose detail panel follows `selected_issue`, and the contract
        /// kind it reads. Returns the contract.
        fn install_inspector(rig: &mut Rig) -> String {
            let setter = json!({
                "version":1, "title":"Issues", "record":"combine/issue@1", "view":{},
                "selection":{"sets":"selected_issue","value":"/ref","schema":
                    RecordTypeRegistry::shipped().unwrap().schema(RecordType::Issue).json()["properties"]["ref"]}
            }).to_string();
            let contract = rig.trust.install(
                Scope::Host,
                &[
                    (
                        "plugin.json",
                        r#"{"version":1,"name":"contract","release":"1.0.0","kinds":["issue"]}"#,
                    ),
                    ("kinds/issue.json", &setter),
                ],
            );
            rig.trust.install(Scope::Host, &[
                ("plugin.json", r#"{"version":1,"name":"inspect","release":"1.0.0","kinds":["detail"],
                    "detail_panels":[{"source":"list","targets":["detail"]}],"panels":{
                    "list":{"title":"Issues","kind":"combine@1/issue-list","loader":"load.js"},
                    "detail":{"title":"Inspector","kind":"inspect@1/detail","reads":["contract@1/issue"],"loader":"load.js"}}}"#),
                ("kinds/detail.json", r#"{"version":1,"title":"Detail","record":"combine/issue_detail@1","view":{}}"#),
                ("load.js", "export default () => [];"),
            ]);
            rig.server.reread_host_trust();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            contract
        }

        #[tokio::test]
        async fn detail_writer_placed_membership_distinguishes_pending_retained_and_excluded() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            let contract = install_inspector(&mut rig);
            let id = PanelId::new("inspector").unwrap();
            rig.server
                .layouts
                .place(&rig.space, id.clone(), None, rig.server.clock.now());
            rig.store
                .write_outside(&rig.space, "panels/inspector/panel.json", b"{}".to_vec());
            let listing = rig.store.list_dir(&rig.space, PANELS_DIR, 100).await;
            rig.server.apply_lane_outcome(LaneOutcome::Listed {
                space: rig.space.clone(),
                listing,
            });
            rig.server.release_selection_changes();
            writer_row(&mut rig, owner, 3, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(
                writer_receipt(&writer.batch(), 3).0,
                DetailOutcome::NotReady
            );
            rig.read("inspector", PanelRead::Failed("offline".to_owned()));
            rig.server.release_selection_changes();
            writer_row(&mut rig, owner, 4, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(
                writer_receipt(&writer.batch(), 4).0,
                DetailOutcome::NotReady
            );

            rig.read("inspector", PanelRead::Missing);
            rig.server.release_selection_changes();
            hold_writer(&mut rig, owner, 40);
            writer_row(&mut rig, owner, 5, source, 0);
            assert!(rig.server.conns[&owner].detail.proposal.is_some());
            read_plugin(&mut rig, "inspector", "inspect@1/detail");
            let accepted = rig
                .server
                .panels
                .placed_detail_member(&rig.space, "inspector")
                .unwrap()
                .0;
            rig.server.layouts.place(
                &rig.space,
                PanelId::new("unread").unwrap(),
                None,
                rig.server.clock.now(),
            );
            rig.store
                .write_outside(&rig.space, "panels/unread/panel.json", b"{}".to_vec());
            let listing = rig.store.list_dir(&rig.space, PANELS_DIR, 100).await;
            rig.server.apply_lane_outcome(LaneOutcome::Listed {
                space: rig.space.clone(),
                listing,
            });
            rig.server.release_selection_changes();
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_eq!(writer_receipt(&batch, 5).0, DetailOutcome::Pinned);
            assert!(batch
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
            rig.read("unread", PanelRead::Missing);
            rig.server.release_selection_changes();

            rig.trust
                .break_plugin(&contract, "the explicit read is temporarily unavailable");
            rig.server.reread_host_trust();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.read("inspector", PanelRead::Failed("offline".to_owned()));
            rig.server.release_selection_changes();
            writer_row(&mut rig, owner, 6, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 6).0, DetailOutcome::Pinned);

            rig.server.begin_selection_changes();
            rig.server
                .panels
                .close(&rig.space, "inspector", rig.server.clock.now())
                .unwrap();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert!(rig.server.layouts.is_placed(&rig.space, &id));
            writer_row(&mut rig, owner, 7, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 7).0, DetailOutcome::Opened);

            rig.read("inspector", PanelRead::Missing);
            rig.server.release_selection_changes();
            read_plugin(&mut rig, "inspector", "inspect@1/detail");
            let replacement = rig
                .server
                .panels
                .placed_detail_member(&rig.space, "inspector")
                .unwrap()
                .0;
            assert_ne!(replacement, accepted);
            writer_row(&mut rig, owner, 8, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(
                writer_receipt(&writer.batch(), 8).0,
                DetailOutcome::NotReady
            );

            read_plugin(&mut rig, "inspector", "focus@1/log");
            writer_row(&mut rig, owner, 9, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 9).0, DetailOutcome::Opened);
        }

        #[tokio::test]
        async fn detail_writer_kind_without_a_private_grant_uses_public_flush_authority() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            published_private_view(&mut rig, owner, &mut writer, source);
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            let hash = crate::core::KindIndex::new()
                .built_in(1, "checks")
                .unwrap()
                .kind_hash()
                .to_owned();
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_none());
            hold_writer(&mut rig, owner, 4);
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::GetKind(GetKind {
                    request: RequestId(5),
                    hash: hash.clone(),
                }),
            ));
            read_plugin(&mut rig, "ordinary", "focus@1/checks");
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_some());
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert!(
                batch.iter().any(|message| matches!(message,
                DaemonMessage::Kind(reply) if reply.request == RequestId(5) && reply.hash == hash)),
                "{batch:?}"
            );
        }

        fn published_private_view(
            rig: &mut Rig,
            conn: ConnectionId,
            writer: &mut HeldWriter,
            source: u64,
        ) -> combine_protocol::DetailModalView {
            publish_private_draw(
                rig,
                conn,
                writer,
                source,
                json!({"type":"combine/issue_detail@1","records":[]}),
            )
        }

        fn publish_private_draw(
            rig: &mut Rig,
            conn: ConnectionId,
            writer: &mut HeldWriter,
            source: u64,
            result: Value,
        ) -> combine_protocol::DetailModalView {
            writer_row(rig, conn, 3, source, 0);
            approve_proposed_view(rig, conn);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
            rig.server.scheduler.tick(rig.server.clock.now());
            let order = rig
                .orders()
                .into_iter()
                .find(|order| order.panel.starts_with(DETAIL_HANDLE_PREFIX))
                .expect("a committed, approved View runs");
            writer_finish(rig, &order, result);
            rig.server.flush(rig.server.clock.now());
            writer.batch();
            let view = rig.server.conns[&conn]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0]
                .clone();
            assert!(view.plugin.announcement.is_some());
            view
        }

        #[tokio::test]
        async fn detail_writer_disconnect_reclaims_a_committed_owner_with_a_pending_page() {
            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(2)).await;
            let diff = |path, cursor| {
                json!({
                    "type":"combine/diff@1","records":[{
                        "path":path,"status":"Added","binary":false,"additions":1,"deletions":0,
                        "patch":"@@ -0,0 +1 @@\n+text\n","truncated":false
                    }], "page":{"next_cursor":cursor,"truncated":false}
                })
            };
            let first = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                diff("base", Some("next")),
            );
            let handle = &first.panel;
            let space = rig.space.0.clone();
            let page = |id, cursor: &str| {
                ClientMessage::RequestPage(RequestPage {
                    request: RequestId(id),
                    space: space.clone(),
                    panel: handle.clone(),
                    cursor: cursor.to_owned(),
                })
            };
            rig.server
                .handle_event(ConnEvent::Message(owner, page(4, "next")));
            rig.server.scheduler.tick(rig.server.clock.now());
            let order = rig
                .orders()
                .into_iter()
                .find(|order| order.panel == *handle)
                .unwrap();
            writer_finish(&mut rig, &order, diff("second", Some("last")));
            rig.server.flush(rig.server.clock.now());
            let later = writer
                .batch()
                .into_iter()
                .find_map(|message| match message {
                    DaemonMessage::PageRequested(reply) if reply.request == RequestId(4) => {
                        match reply.outcome {
                            PageRequestedOutcome::Published { result_id } => Some(result_id),
                            other => panic!("{other:?}"),
                        }
                    }
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                rig.server.scheduler.page_cache_ids(&rig.space, handle),
                [later]
            );
            rig.server
                .handle_event(ConnEvent::Message(owner, page(5, "last")));
            rig.server.scheduler.tick(rig.server.clock.now());
            let pending = rig
                .orders()
                .into_iter()
                .find(|order| order.panel == *handle)
                .unwrap();
            let state = &rig.server.conns[&owner];
            assert_eq!(state.detail.charged(), 1);
            assert_eq!(state.detail.pages.len(), 1);

            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            rig.watch(witness, 1);
            rig.server.queue_layouts();
            rig.server.flush(rig.server.clock.now());
            witness_writer.batch();
            rig.server.handle_event(ConnEvent::Closed(owner));
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            assert!(!rig.server.conns.contains_key(&owner));
            assert!(rig
                .server
                .scheduler
                .detail_views(&rig.space, owner, std::slice::from_ref(handle), None)
                .is_none());
            assert!(rig
                .server
                .scheduler
                .page_cache_ids(&rig.space, handle)
                .is_empty());
            assert!(rig
                .server
                .scheduler
                .drain_effects()
                .into_iter()
                .any(|effect| matches!(
                    effect, SchedulerEffect::Cancel(ticket) if ticket == pending.ticket
                )));

            writer_finish(&mut rig, &pending, diff("late", None::<&str>));
            assert!(!rig.server.scheduler.has_run_ticket(pending.ticket));
            assert!(rig
                .server
                .scheduler
                .page_cache_ids(&rig.space, handle)
                .is_empty());
            let replacement = rig.connect();
            let mut replacement_writer = HeldWriter::attach(&mut rig, replacement);
            rig.watch(replacement, 1);
            rig.server.queue_layouts();
            for conn in [witness, replacement] {
                rig.server.handle_event(ConnEvent::Message(
                    conn,
                    ClientMessage::GetPanelResult(GetPanelResult {
                        request: RequestId(51),
                        space: space.clone(),
                        panel: handle.clone(),
                        result_id: later,
                    }),
                ));
            }
            rig.server.flush(rig.server.clock.now());
            for batch in [witness_writer.batch(), replacement_writer.batch()] {
                assert_writer_error(&batch, 51, ErrorCode::UnknownPanel);
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::DetailModalState(_)
                        | DaemonMessage::PanelResult(_)
                        | DaemonMessage::PageRequested(_)
                )));
            }
            writer_row(&mut rig, replacement, 52, source, 0);
            rig.server.flush(rig.server.clock.now());
            let batch = replacement_writer.batch();
            assert_eq!(writer_receipt(&batch, 52).0, DetailOutcome::Opened);
            let state = &rig.server.conns[&replacement].detail;
            assert_eq!(state.charged(), 1);
            assert_ne!(&state.active.as_ref().unwrap().handles[0], handle);
        }

        #[tokio::test]
        async fn detail_writer_append_eviction_ends_the_provable_prefix() {
            let (mut rig, owner, mut writer, first) = detail_writer_source(Some(2)).await;
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            let mut pages = Vec::new();
            for (i, (cursor, next, id)) in [
                ("second", Some("third"), 8),
                ("third", Some("fourth"), 9),
                ("fourth", None, 10),
            ]
            .into_iter()
            .enumerate()
            {
                if i == 2 {
                    hold_writer(&mut rig, owner, 19);
                    writer_origin(&mut rig, owner, 21, (first, pages[1]), 0, 9);
                    assert!(rig.server.conns[&owner].detail.proposal.is_some());
                }
                let request = RequestId(10 + i as u64);
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::RequestPage(RequestPage {
                        request,
                        space: rig.space.0.clone(),
                        panel: "issues".to_owned(),
                        cursor: cursor.to_owned(),
                    }),
                ));
                rig.server.scheduler.tick(rig.server.clock.now());
                let order = rig
                    .orders()
                    .into_iter()
                    .find(|order| order.panel == "issues")
                    .expect("the exact offered cursor was admitted");
                writer_finish(
                    &mut rig,
                    &order,
                    json!({
                        "type":"combine/issue@1","records":[issue_row(id)],
                        "page":{"next_cursor":next,"truncated":false}
                    }),
                );
                for space in rig.server.scheduler.take_wire_changes() {
                    rig.server.mark_panel_watchers(&space);
                }
                if i == 2 {
                    writer_barrier(&mut rig, witness, &mut witness_writer, 50);
                    assert_eq!(
                        rig.server.conns[&owner].result_offers["issues"].later_pages,
                        pages
                    );
                    writer.batch();
                }
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                if i == 2 {
                    assert_eq!(writer_receipt(&batch, 21).0, DetailOutcome::Superseded);
                }
                let page = batch
                    .iter()
                    .find_map(|message| match message {
                        DaemonMessage::PageRequested(reply) if reply.request == request => {
                            match reply.outcome {
                                PageRequestedOutcome::Published { result_id } => Some(result_id),
                                ref outcome => panic!("{outcome:?}"),
                            }
                        }
                        _ => None,
                    })
                    .expect("the writer publishes the admitted page");
                pages.push(page);
                assert_eq!(
                    rig.server.conns[&owner].result_offers["issues"].later_pages,
                    pages
                );
                if i == 1 {
                    writer_origin(&mut rig, owner, 20, (first, page), 0, id);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 20).0, DetailOutcome::Opened);
                }
            }
            let kept =
                rig.server
                    .scheduler
                    .kept_pages(&rig.space, "issues", Audience::Client(owner));
            assert!(kept[0].result.is_none());
            assert!(kept[1..].iter().all(|page| page.result.is_some()));
            let committed = rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .selection
                .request;
            assert_eq!(committed, RequestId(20));
            for (request, page, id) in [(22, pages[0], 8), (23, pages[1], 9), (24, pages[2], 10)] {
                writer_origin(&mut rig, owner, request, (first, page), 0, id);
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                let (outcome, value) = writer_receipt(&batch, request);
                assert_eq!(outcome, DetailOutcome::StaleSource);
                assert_eq!(
                    serde_json::from_str::<Value>(value).unwrap()["id"],
                    id.to_string()
                );
            }
            writer_row(&mut rig, owner, 25, first, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 25).0, DetailOutcome::Opened);
        }

        #[tokio::test]
        async fn detail_writer_pending_reads_do_not_cross_a_same_hash_replacement() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let old = published_private_view(&mut rig, owner, &mut writer, source);
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            let hash = old.plugin.kind.unwrap().hash;
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_none());
            let kind = |id| GetKind {
                request: RequestId(id),
                hash: hash.clone(),
            };
            hold_writer(&mut rig, owner, 4);
            for message in [
                ClientMessage::GetKind(kind(5)),
                ClientMessage::GetKind(kind(6)),
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request: RequestId(7),
                    space: rig.space.0.clone(),
                    panel: old.panel.clone(),
                }),
                ClientMessage::GetPanelResult(GetPanelResult {
                    request: RequestId(8),
                    space: rig.space.0.clone(),
                    panel: old.panel.clone(),
                    result_id: old.plugin.announcement.unwrap().result_id,
                }),
            ] {
                rig.server.handle_event(ConnEvent::Message(owner, message));
            }
            let state = rig.server.conns.get_mut(&owner).unwrap();
            assert!(matches!(state.detail.kinds.front(), Some(ask)
                if ask.owner.0 == RequestId(3) && !ask.grants.is_empty()));
            // Keep a second admitted grant for the recheck with an already-committed successor.
            let queued_grant = state.detail.kinds.pop_back().unwrap();
            assert!(matches!(state.panel_out[0], PanelOut::BoundManifest(_)));
            assert_eq!(
                state.result_out.front().unwrap().private,
                Some((RequestId(3), state.detail.epoch))
            );
            writer_row(&mut rig, owner, 9, source, 0);
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            assert_eq!(
                rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .selection
                    .request,
                RequestId(3)
            );
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_eq!(writer_receipt(&batch, 9).0, DetailOutcome::Opened);
            assert_writer_error(&batch, 5, ErrorCode::InvalidRequest);
            assert_writer_error(&batch, 7, ErrorCode::UnknownPanel);
            assert_writer_error(&batch, 8, ErrorCode::UnknownPanel);
            let current = &rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0];
            assert_ne!(current.panel, old.panel);
            assert_eq!(current.plugin.kind.as_ref().unwrap().hash, hash);

            read_plugin(&mut rig, "ordinary", "focus@1/popup");
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_some());
            rig.server
                .conns
                .get_mut(&owner)
                .unwrap()
                .detail
                .kinds
                .push_back(queued_grant);
            rig.server
                .handle_event(ConnEvent::Message(owner, ClientMessage::GetKind(kind(10))));
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_error(&batch, 6, ErrorCode::InvalidRequest);
            assert!(batch.iter().any(|message| matches!(message,
                DaemonMessage::Kind(reply) if reply.request == RequestId(10) && reply.hash == hash)));
        }

        #[tokio::test]
        async fn detail_writer_result_pull_resumes_after_layout_reread() {
            assert_result_pull_wakes_after_reread(None).await;
        }

        #[tokio::test]
        async fn detail_writer_advertised_kind_waits_without_a_result() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            writer_row(&mut rig, owner, 3, source, 0);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
            let view = &rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0];
            assert!(view.plugin.announcement.is_none());
            let hash = view.plugin.kind.as_ref().unwrap().hash.clone();
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_none());

            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: SpaceFile::Lock.path().to_owned(),
            });
            writer_kind(&mut rig, owner, 4, &hash);
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(batch.iter().all(|message| !matches!(message,
                    DaemonMessage::Kind(_) | DaemonMessage::DetailModalState(_))
                    && !matches!(message, DaemonMessage::Error(error) if error.request == Some(RequestId(4)))));
            }
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            finish_writer_reread(&mut rig).await;
            let batch = writer.batch();
            assert!(
                batch
                    .iter()
                    .any(|message| matches!(message, DaemonMessage::Kind(kind)
                if kind.request == RequestId(4) && kind.hash == hash)),
                "{batch:?}"
            );
            assert!(batch
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
        }

        #[tokio::test]
        async fn detail_writer_continuation_waits_then_finishes_the_same_run() {
            use crate::testing::ANSWER_WAIT;

            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(3)).await;
            let view = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                private_diff("base", Some("next")),
            );
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }

            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: SpaceFile::Settings.path().to_owned(),
            });
            writer_page(&mut rig, owner, 4, &view.panel, "next");
            writer_page(&mut rig, owner, 5, &view.panel, "not-offered");
            rig.server.settle().await.unwrap();
            let batch = writer.batch();
            assert!(batch.iter().any(|message| matches!(message,
                DaemonMessage::PageRequested(reply)
                    if reply.request == RequestId(5) && matches!(reply.outcome,
                        PageRequestedOutcome::Refused { code: PageRefusalCode::NotOffered, .. }))));
            assert!(batch.iter().all(|message| !matches!(message,
                DaemonMessage::PageRequested(reply) if reply.request == RequestId(4))));
            assert!(
                rig.server.run_fences.is_empty(),
                "no page was dispatched while paused"
            );
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            finish_writer_reread(&mut rig).await;
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(batch.iter().all(|message| !matches!(message,
                    DaemonMessage::PageRequested(reply) if reply.request == RequestId(4))));
            }
            let engine = rig.engine.clone();
            assert!(tokio::time::timeout(
                ANSWER_WAIT,
                tokio::task::spawn_blocking(move || engine.wait_for_runs(1),)
            )
            .await
            .unwrap()
            .unwrap());
            assert_eq!(
                rig.engine.run(0).request.page.unwrap().cursor.as_deref(),
                Some("next")
            );
            let [(&ticket, fence)] = rig.server.run_fences.iter().collect::<Vec<_>>()[..] else {
                panic!("one page was dispatched at settle");
            };
            // The held fake does not claim the worker fence; model a loader that has started.
            assert!(fence.claim_start());
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            let payload = private_diff("second", None);
            rig.engine.finish(
                0,
                Ok(HeldLoaderEngine::returned(
                    &payload.to_string(),
                    START_WALL_MS,
                )),
            );
            let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                .await
                .unwrap()
                .unwrap();
            let RunDone::Finished {
                ticket: completed,
                result,
                panel,
                ..
            } = done
            else {
                panic!("the claimed run must finish");
            };
            assert_eq!((completed, panel), (ticket, view.panel.clone()));
            rig.server.run_fences.remove(&completed);
            rig.server
                .complete_run(completed, *result, rig.server.clock.now());
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(
                    batch.iter().all(|message| !matches!(
                        message,
                        DaemonMessage::PageRequested(_) | DaemonMessage::DetailModalState(_)
                    )),
                    "no completion while the live offer is paused: {batch:?}"
                );
            }
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            finish_writer_reread(&mut rig).await;
            let batch = writer.batch();
            let later = batch
                .iter()
                .find_map(|message| match message {
                    DaemonMessage::PageRequested(reply) if reply.request == RequestId(4) => {
                        match reply.outcome {
                            PageRequestedOutcome::Published { result_id } => Some(result_id),
                            _ => None,
                        }
                    }
                    _ => None,
                })
                .unwrap_or_else(|| {
                    panic!("settle must publish the original continuation: {batch:?}")
                });
            assert_eq!(
                rig.engine.runs(),
                1,
                "settle must not rerun the admitted page"
            );
            assert!(rig.server.run_fences.is_empty());
            for (request, path, before_intake) in [
                (6, SpaceFile::Settings.path(), false),
                (7, LAYOUT_FILE, true),
            ] {
                let dirty = |rig: &mut Rig| {
                    rig.server.file_changed(FileChange {
                        space: rig.space.clone(),
                        path: path.to_owned(),
                    })
                };
                if before_intake {
                    dirty(&mut rig);
                }
                writer_pull(&mut rig, owner, request, &view.panel, later);
                if !before_intake {
                    dirty(&mut rig);
                }
                rig.server.settle().await.unwrap();
                while !writer.queue.is_empty() {
                    let batch = writer.batch();
                    assert!(
                        batch.iter().all(|message| !matches!(
                            message,
                            DaemonMessage::PanelResult(_) | DaemonMessage::DetailModalState(_)
                        ) && !matches!(message, DaemonMessage::Error(error)
                            if error.request == Some(RequestId(request)))),
                        "the later page must stay parked while paused: {batch:?}"
                    );
                }
                assert!(!rig.server.has_pending(rig.server.clock.now()));
                finish_writer_reread(&mut rig).await;
                let batch = writer.result_batch(&rig, owner).await;
                assert!(batch.iter().any(|message| matches!(message,
                    DaemonMessage::PanelResult(reply) if reply.request == RequestId(request)
                        && reply.result_id == later
                        && serde_json::from_str::<Value>(reply.result.as_str()).unwrap() == payload)));
                assert!(batch
                    .iter()
                    .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
            }
        }

        #[tokio::test]
        async fn detail_writer_unclaimed_page_requeues_the_same_generation_after_reread() {
            use crate::testing::ANSWER_WAIT;

            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(3)).await;
            let view = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                private_diff("base", Some("next")),
            );
            let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
            let activation = active.selection.request;
            let offer = active.offers[&view.panel].clone();
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }

            writer_page(&mut rig, owner, 4, &view.panel, "next");
            let [ask] = &rig.server.conns[&owner].detail.pages[..] else {
                panic!("one continuation was admitted");
            };
            let DetailPageState::Running(generation) = ask.state else {
                panic!("the continuation was admitted before the reread");
            };
            rig.server.settle().await.unwrap();
            let engine = rig.engine.clone();
            assert!(tokio::time::timeout(
                ANSWER_WAIT,
                tokio::task::spawn_blocking(move || engine.wait_for_runs(1)),
            )
            .await
            .unwrap()
            .unwrap());
            assert_eq!(rig.engine.runs(), 1);
            let (&ticket, fence) = rig.server.run_fences.iter().next().unwrap();
            assert!(!fence.is_cancelled());
            assert_eq!(
                rig.engine.run(0).request.page.unwrap().cursor.as_deref(),
                Some("next")
            );

            // HeldLoaderEngine receives the production fence but leaves the claim to the test.
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            assert!(rig.engine.cancelled(0));
            assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            rig.engine.finish(0, Err(LoaderEngineError::Cancelled));
            let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                .await
                .unwrap()
                .unwrap();
            let RunDone::Skipped { ticket: skipped } = done else {
                panic!("the unclaimed order must report Skipped");
            };
            assert_eq!(skipped, ticket);
            // The same branch as Wake::RunDone, before applying any layout lane outcome.
            rig.server.run_fences.remove(&skipped);
            rig.server
                .scheduler
                .apply_skipped(skipped, rig.server.clock.now());
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(
                    batch.iter().all(|message| !matches!(
                        message,
                        DaemonMessage::PageRequested(_) | DaemonMessage::DetailModalState(_)
                    )),
                    "the skipped order must not settle the paused continuation: {batch:?}"
                );
            }
            assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            assert!(rig.server.run_fences.is_empty());
            assert_eq!(rig.engine.runs(), 1);
            assert!(!rig.server.has_pending(rig.server.clock.now()));
            let assert_pending = |rig: &Rig| {
                let state = &rig.server.conns[&owner].detail;
                let active = state.active.as_ref().unwrap();
                assert_eq!(active.selection.request, activation);
                assert_eq!(active.offers[&view.panel], offer);
                assert!(matches!(&state.pages[..], [ask]
                    if ask.request == RequestId(4) && ask.cursor == "next"
                        && matches!(ask.state, DetailPageState::Running(current) if current == generation)));
                assert_eq!(
                    rig.server.scheduler.page_run(
                        &rig.space,
                        &view.panel,
                        Audience::Client(owner),
                        generation,
                    ),
                    PageRunState::Pending
                );
            };
            assert_pending(&rig);

            finish_writer_reread(&mut rig).await;
            assert_pending(&rig);
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::PageRequested(_) | DaemonMessage::DetailModalState(_)
                )));
            }
            let engine = rig.engine.clone();
            assert!(tokio::time::timeout(
                ANSWER_WAIT,
                tokio::task::spawn_blocking(move || engine.wait_for_runs(2)),
            )
            .await
            .unwrap()
            .unwrap());
            assert_eq!(rig.engine.runs(), 2);
            let [(&retry, fence)] = rig.server.run_fences.iter().collect::<Vec<_>>()[..] else {
                panic!("one replacement dispatch for the skipped ticket");
            };
            assert_ne!(retry, skipped);
            assert!(fence.claim_start());
            assert_eq!(
                rig.engine.run(1).request.page.unwrap().cursor.as_deref(),
                Some("next")
            );
            let payload = private_diff("second", None).to_string();
            rig.engine
                .finish(1, Ok(HeldLoaderEngine::returned(&payload, START_WALL_MS)));
            let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                .await
                .unwrap()
                .unwrap();
            let RunDone::Finished {
                ticket,
                generation: completed,
                panel,
                result,
                ..
            } = done
            else {
                panic!("the requeued page must finish");
            };
            assert_eq!(
                (ticket, completed, panel),
                (retry, generation, view.panel.clone())
            );
            rig.server.run_fences.remove(&ticket);
            rig.server
                .complete_run(ticket, *result, rig.server.clock.now());
            rig.server.settle().await.unwrap();
            let batch = writer.batch();
            let replies: Vec<_> = batch
                .iter()
                .filter_map(|message| match message {
                    DaemonMessage::PageRequested(reply) => Some(reply),
                    _ => None,
                })
                .collect();
            let [reply] = &replies[..] else {
                panic!("one reply for the original continuation: {batch:?}");
            };
            assert_eq!(
                (&reply.space, &reply.panel, reply.request),
                (&rig.space.0, &view.panel, RequestId(4))
            );
            let PageRequestedOutcome::Published { result_id } = reply.outcome else {
                panic!("the original continuation must publish: {batch:?}");
            };
            let state = &rig.server.conns[&owner].detail;
            let active = state.active.as_ref().unwrap();
            assert_eq!(active.selection.request, activation);
            assert_eq!(active.offers[&view.panel].first_page(), offer.first_page());
            assert_eq!(active.offers[&view.panel].later_pages, [result_id]);
            assert!(state.pages.is_empty());
            assert_eq!(rig.engine.runs(), 2);
            assert!(!rig.server.has_pending(rig.server.clock.now()));
        }

        /// Lets an eligible flush go out at once and clears the startup layout work, so each
        /// later reply is caused by the step under test.
        async fn settle_writer_idle(rig: &mut Rig, writer: &mut HeldWriter) {
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }
        }

        fn drain_writer(writer: &mut HeldWriter) -> Vec<DaemonMessage> {
            let mut messages = Vec::new();
            while !writer.queue.is_empty() {
                messages.extend(writer.batch());
            }
            messages
        }

        fn page_replies(messages: &[DaemonMessage], request: u64) -> Vec<PageRequestedOutcome> {
            messages
                .iter()
                .filter_map(|message| match message {
                    DaemonMessage::PageRequested(reply) if reply.request == RequestId(request) => {
                        Some(reply.outcome.clone())
                    }
                    _ => None,
                })
                .collect()
        }

        #[tokio::test]
        async fn detail_writer_paired_kind_keeps_its_private_grant_beside_lapsed_public_authority()
        {
            for file in [SpaceFile::Settings, SpaceFile::Lock] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let hash = view.plugin.kind.as_ref().unwrap().hash.clone();
                settle_writer_idle(&mut rig, &mut writer).await;
                // An ordinary panel grants the same hash when the kind is asked for.
                read_plugin(&mut rig, "ordinary", "focus@1/popup");
                assert!(rig
                    .server
                    .scheduler
                    .client_kind_definition(&rig.space, owner, &hash)
                    .is_some());
                writer_kind(&mut rig, owner, 5, &hash);
                rig.server.file_changed(FileChange {
                    space: rig.space.clone(),
                    path: file.path().to_owned(),
                });
                assert!(
                    rig.server
                        .scheduler
                        .client_kind_definition(&rig.space, owner, &hash)
                        .is_none(),
                    "{file:?}: the reread withdraws the public grant before the flush"
                );
                rig.server.settle().await.unwrap();
                let paused = drain_writer(&mut writer);
                assert!(
                    paused.iter().all(|message| !matches!(message,
                        DaemonMessage::Kind(kind) if kind.request == RequestId(5))
                        && !matches!(message,
                            DaemonMessage::Error(error) if error.request == Some(RequestId(5)))),
                    "{file:?}: the captured private grant waits: {paused:?}"
                );
                assert!(!rig.server.has_pending(rig.server.clock.now()));

                finish_writer_reread(&mut rig).await;
                let batch = drain_writer(&mut writer);
                let replies = batch
                    .iter()
                    .filter(|message| {
                        matches!(message, DaemonMessage::Kind(kind) if kind.request == RequestId(5))
                            || matches!(message,
                                DaemonMessage::Error(error) if error.request == Some(RequestId(5)))
                    })
                    .collect::<Vec<_>>();
                assert!(
                    matches!(replies.as_slice(), [DaemonMessage::Kind(kind)] if kind.hash == hash),
                    "{file:?}: one kind reply after settle: {batch:?}"
                );
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::DetailModalState(_) | DaemonMessage::DetailRowSelected(_)
                )));
                let state = &rig.server.conns[&owner].detail;
                assert_eq!(
                    state.active.as_ref().unwrap().selection.request,
                    RequestId(3)
                );
                assert!(state.kinds.is_empty());
                assert!(!rig.server.has_pending(rig.server.clock.now()));
            }
        }

        #[tokio::test]
        async fn detail_writer_layout_reread_fences_unclaimed_view_loads() {
            use crate::testing::ANSWER_WAIT;

            for case in ["initial", "refresh", "retired"] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                settle_writer_idle(&mut rig, &mut writer).await;
                let space = rig.space.0.clone();
                let refresh =
                    |handle: &str, request, offered: &combine_protocol::ResultAnnouncement| {
                        ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                            request: RequestId(request),
                            space: space.clone(),
                            panel: handle.to_owned(),
                            result_id: Some(offered.result_id),
                            revision: None,
                            target_generation: offered.target_generation,
                            provenance: PanelRefreshProvenance::Gesture,
                        })
                    };
                let (order, offered) = if case == "refresh" {
                    let view = published_private_view(&mut rig, owner, &mut writer, source);
                    let offered = view.plugin.announcement.clone().unwrap();
                    let message = refresh(&view.panel, 4, &offered);
                    rig.server.handle_event(ConnEvent::Message(owner, message));
                    rig.server.flush(rig.server.clock.now());
                    assert!(writer.batch().iter().any(|message| matches!(message,
                        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(4)
                            && reply.outcome == PanelRefreshRequestedOutcome::Admitted)));
                    (rig.orders(), Some(offered))
                } else {
                    writer_row(&mut rig, owner, 3, source, 0);
                    approve_proposed_view(&mut rig, owner);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
                    rig.server.scheduler.tick(rig.server.clock.now());
                    (rig.orders(), None)
                };
                let order = order
                    .into_iter()
                    .find(|order| order.panel.starts_with(DETAIL_HANDLE_PREFIX))
                    .unwrap_or_else(|| panic!("{case}: one private View run is dispatched"));
                let handle = order.panel.clone();
                // The fence the worker would claim, as the loop makes it for a Run effect.
                let fence = fence_for(&mut rig.server.run_fences, order.ticket);

                rig.server.file_changed(FileChange {
                    space: rig.space.clone(),
                    path: LAYOUT_FILE.to_owned(),
                });
                assert!(rig.server.layouts.authoritative(&rig.space).is_none());
                assert!(
                    fence.is_cancelled(),
                    "{case}: the layout pause withdraws the unclaimed View run"
                );
                assert!(
                    !fence.claim_start(),
                    "{case}: no worker claims it while paused"
                );
                if case == "retired" {
                    rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::RetireDetailModal(RetireDetailModal {
                            space: rig.space.0.clone(),
                            activation: RequestId(3),
                        }),
                    ));
                }
                if let Some(offered) = &offered {
                    // A gesture refused while paused is not replayed by the settled turn.
                    let message = refresh(&handle, 5, offered);
                    rig.server.handle_event(ConnEvent::Message(owner, message));
                }
                // The worker reports the withdrawn order, as Wake::RunDone applies it.
                rig.server.run_fences.remove(&order.ticket);
                rig.server
                    .scheduler
                    .apply_skipped(order.ticket, rig.server.clock.now());
                rig.server.settle().await.unwrap();
                let paused = drain_writer(&mut writer);
                if offered.is_some() {
                    assert_writer_error(&paused, 5, ErrorCode::InvalidRequest);
                }
                assert!(
                    paused.iter().all(|message| !matches!(
                        message,
                        DaemonMessage::PanelRefreshRequested(_)
                    ) && !matches!(message, DaemonMessage::DetailModalState(state)
                        if !state.views.is_empty())),
                    "{case}: {paused:?}"
                );
                assert!(rig.server.run_fences.is_empty(), "{case}");
                assert_eq!(rig.engine.runs(), 0, "{case}");
                assert!(!rig.server.has_pending(rig.server.clock.now()));

                finish_writer_reread(&mut rig).await;
                if case == "retired" {
                    // Recovery is only for still-current work.
                    assert!(rig.server.run_fences.is_empty());
                    assert_eq!(rig.engine.runs(), 0);
                    assert!(drain_writer(&mut writer).iter().all(|message| !matches!(
                        message,
                        DaemonMessage::DetailModalState(_)
                            | DaemonMessage::PanelRefreshRequested(_)
                    )));
                    continue;
                }
                // The held writer only takes a batch once empty, so drain the settled turn's.
                let resumed = drain_writer(&mut writer);
                assert!(resumed
                    .iter()
                    .all(|message| !matches!(message, DaemonMessage::PanelRefreshRequested(_))));
                let engine = rig.engine.clone();
                assert!(tokio::time::timeout(
                    ANSWER_WAIT,
                    tokio::task::spawn_blocking(move || engine.wait_for_runs(1)),
                )
                .await
                .unwrap()
                .unwrap());
                let [(&retry, fence)] = rig.server.run_fences.iter().collect::<Vec<_>>()[..] else {
                    panic!("{case}: one replacement dispatch for the skipped View run");
                };
                assert_ne!(retry, order.ticket);
                assert!(fence.claim_start());
                assert!(rig.engine.run(0).request.page.is_none());
                let payload = json!({"type":"combine/issue_detail@1","records":[]}).to_string();
                rig.engine
                    .finish(0, Ok(HeldLoaderEngine::returned(&payload, START_WALL_MS)));
                let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                    .await
                    .unwrap()
                    .unwrap();
                let RunDone::Finished {
                    ticket,
                    panel,
                    result,
                    ..
                } = done
                else {
                    panic!("{case}: the requeued View run finishes");
                };
                assert_eq!((ticket, &panel), (retry, &handle));
                rig.server.run_fences.remove(&ticket);
                rig.server
                    .complete_run(ticket, *result, rig.server.clock.now());
                rig.server.settle().await.unwrap();
                let batch = drain_writer(&mut writer);
                assert!(
                    batch.iter().any(|message| matches!(message,
                        DaemonMessage::DetailModalState(snapshot)
                        if snapshot.activation == RequestId(3) && snapshot.views.iter().any(|view|
                            view.panel == handle && view.plugin.announcement.as_ref().is_some_and(
                                |result| offered.as_ref().is_none_or(|old| old.result_id != result.result_id))))),
                    "{case}: the settled run publishes once: {batch:?}"
                );
                assert!(batch
                    .iter()
                    .all(|message| !matches!(message, DaemonMessage::PanelRefreshRequested(_))));
                assert_eq!(rig.engine.runs(), 1, "{case}: no replayed gesture");
                assert!(rig.server.run_fences.is_empty());
                assert!(!rig.server.has_pending(rig.server.clock.now()));
            }
        }

        #[tokio::test]
        async fn detail_writer_admitted_continuation_ends_when_its_tail_is_evicted() {
            use crate::testing::ANSWER_WAIT;

            for claimed in [false, true] {
                let (mut rig, owner, mut writer, source) = detail_writer_source(Some(1)).await;
                let view = publish_private_draw(
                    &mut rig,
                    owner,
                    &mut writer,
                    source,
                    private_diff("base", Some("later")),
                );
                let load_page = |rig: &mut Rig, request, panel: &str, cursor: &str, payload| {
                    writer_page(rig, owner, request, panel, cursor);
                    rig.server.scheduler.tick(rig.server.clock.now());
                    let order = rig
                        .orders()
                        .into_iter()
                        .find(|order| order.panel == panel)
                        .expect("the exact offered cursor was admitted");
                    writer_finish(rig, &order, payload);
                };
                load_page(
                    &mut rig,
                    4,
                    &view.panel,
                    "later",
                    private_diff("later", Some("third")),
                );
                rig.server.flush(rig.server.clock.now());
                writer.batch();
                let offer = rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .offers[&view.panel]
                    .clone();
                let [tail] = offer.later_pages[..] else {
                    panic!("one retained later page");
                };
                assert_eq!(
                    rig.server.scheduler.page_cache_ids(&rig.space, &view.panel),
                    [tail]
                );
                settle_writer_idle(&mut rig, &mut writer).await;

                // The continuation from the retained tail is admitted and dispatched.
                writer_page(&mut rig, owner, 6, &view.panel, "third");
                assert!(matches!(
                    &rig.server.conns[&owner].detail.pages[..],
                    [ask] if matches!(ask.state, DetailPageState::Running(_))
                ));
                rig.server.settle().await.unwrap();
                let engine = rig.engine.clone();
                assert!(tokio::time::timeout(
                    ANSWER_WAIT,
                    tokio::task::spawn_blocking(move || engine.wait_for_runs(1)),
                )
                .await
                .unwrap()
                .unwrap());
                assert_eq!(
                    rig.engine.run(0).request.page.unwrap().cursor.as_deref(),
                    Some("third")
                );
                let (&ticket, fence) = rig.server.run_fences.iter().next().unwrap();
                if claimed {
                    // The worker has started the loader.
                    assert!(fence.claim_start());
                } else {
                    rig.server.file_changed(FileChange {
                        space: rig.space.clone(),
                        path: LAYOUT_FILE.to_owned(),
                    });
                    assert!(rig.engine.cancelled(0));
                    rig.engine.finish(0, Err(LoaderEngineError::Cancelled));
                    let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    assert!(
                        matches!(done, RunDone::Skipped { ticket: skipped } if skipped == ticket)
                    );
                    rig.server.run_fences.remove(&ticket);
                    rig.server
                        .scheduler
                        .apply_skipped(ticket, rig.server.clock.now());
                    rig.server.settle().await.unwrap();
                    assert!(page_replies(&drain_writer(&mut writer), 6).is_empty());
                }

                // A public append evicts the private tail from the one-entry page cache.
                load_page(
                    &mut rig,
                    10,
                    "issues",
                    "second",
                    json!({"type":"combine/issue@1","records":[issue_row(9)],
                        "page":{"next_cursor":null,"truncated":false}}),
                );
                assert!(rig
                    .server
                    .scheduler
                    .page_cache_ids(&rig.space, &view.panel)
                    .is_empty());
                rig.server.settle().await.unwrap();
                let settled = drain_writer(&mut writer);
                assert_eq!(
                    page_replies(&settled, 6),
                    [PageRequestedOutcome::Superseded],
                    "claimed {claimed}: the original request settles once: {settled:?}"
                );

                if claimed {
                    let payload = private_diff("fourth", None).to_string();
                    rig.engine
                        .finish(0, Ok(HeldLoaderEngine::returned(&payload, START_WALL_MS)));
                    let done = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                        .await
                        .unwrap()
                        .unwrap();
                    let RunDone::Finished {
                        ticket: finished,
                        result,
                        ..
                    } = done
                    else {
                        panic!("the claimed run finishes");
                    };
                    assert_eq!(finished, ticket);
                    rig.server.run_fences.remove(&finished);
                    rig.server
                        .complete_run(finished, *result, rig.server.clock.now());
                    rig.server.settle().await.unwrap();
                } else {
                    finish_writer_reread(&mut rig).await;
                }
                let later = drain_writer(&mut writer);
                assert!(
                    page_replies(&later, 6).is_empty(),
                    "claimed {claimed}: no second reply: {later:?}"
                );
                assert_eq!(rig.engine.runs(), 1, "claimed {claimed}: nothing reruns");
                assert!(rig.server.run_fences.is_empty());
                assert!(
                    rig.server
                        .scheduler
                        .page_cache_ids(&rig.space, &view.panel)
                        .is_empty(),
                    "claimed {claimed}: the stale continuation publishes nothing"
                );
                let state = &rig.server.conns[&owner].detail;
                assert_eq!(state.active.as_ref().unwrap().offers[&view.panel], offer);
                assert!(state.pages.is_empty());
                assert!(!rig.server.has_pending(rig.server.clock.now()));
            }
        }

        /// Takes the order for `panel` and completes every other drained order, so none keeps a
        /// host run permit.
        fn take_order(rig: &mut Rig, panel: &str) -> RunOrder {
            let mut wanted = None;
            for order in rig.orders() {
                if order.panel == panel && wanted.is_none() {
                    wanted = Some(order);
                } else {
                    rig.complete(&order);
                }
            }
            wanted.unwrap_or_else(|| panic!("no order for {panel}"))
        }

        /// As `publish_private_draw`, without leaving other drained orders running.
        fn publish_private_draw_completing(
            rig: &mut Rig,
            conn: ConnectionId,
            writer: &mut HeldWriter,
            source: u64,
            result: Value,
        ) -> combine_protocol::DetailModalView {
            writer_row(rig, conn, 3, source, 0);
            approve_proposed_view(rig, conn);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
            rig.server.scheduler.tick(rig.server.clock.now());
            let handle = rig.server.conns[&conn]
                .detail
                .active
                .as_ref()
                .unwrap()
                .handles[0]
                .clone();
            let order = take_order(rig, &handle);
            writer_finish(rig, &order, result);
            rig.server.flush(rig.server.clock.now());
            writer.batch();
            rig.server.conns[&conn]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0]
                .clone()
        }

        #[tokio::test]
        async fn detail_writer_one_settle_cannot_extend_a_tail_an_earlier_completion_evicted() {
            use crate::testing::ANSWER_WAIT;

            // Two owners share a four-entry page cache, filled by their retained later pages.
            // The draw cache has the same bound and holds both bases with the source results.
            let (mut rig, first_owner, mut first_writer, source) =
                detail_writer_source(Some(4)).await;
            let first = publish_private_draw_completing(
                &mut rig,
                first_owner,
                &mut first_writer,
                source,
                private_diff("first", Some("later")),
            );
            let second_owner = rig.connect();
            let mut second_writer = HeldWriter::attach(&mut rig, second_owner);
            rig.watch(second_owner, 1);
            rig.server.queue_layouts();
            rig.server.flush(rig.server.clock.now());
            second_writer.batch();
            let second = publish_private_draw_completing(
                &mut rig,
                second_owner,
                &mut second_writer,
                source,
                private_diff("second", Some("later")),
            );
            assert_ne!(first.panel, second.panel);
            // The held writers only take a batch once empty, so keep both drained.
            drain_writer(&mut first_writer);
            let load_page = |rig: &mut Rig, owner, request, panel: &str, cursor: &str, payload| {
                writer_page(rig, owner, request, panel, cursor);
                rig.server.scheduler.tick(rig.server.clock.now());
                let order = take_order(rig, panel);
                writer_finish(rig, &order, payload);
            };
            // The second owner's only later page, its tail, is the oldest entry, so the first
            // owner's next page evicts it.
            load_page(
                &mut rig,
                second_owner,
                4,
                &second.panel,
                "later",
                private_diff("second-later", Some("third")),
            );
            for (request, cursor, next) in [(4, "later", "l2"), (5, "l2", "l3"), (6, "l3", "third")]
            {
                load_page(
                    &mut rig,
                    first_owner,
                    request,
                    &first.panel,
                    cursor,
                    private_diff(cursor, Some(next)),
                );
                // The next cursor is offered once the owner's snapshot has gone out.
                rig.server.flush(rig.server.clock.now());
                drain_writer(&mut first_writer);
            }
            rig.server.flush(rig.server.clock.now());
            drain_writer(&mut first_writer);
            drain_writer(&mut second_writer);
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            drain_writer(&mut first_writer);
            drain_writer(&mut second_writer);
            let offer = |rig: &Rig, owner: ConnectionId, panel: &str| {
                rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .offers[panel]
                    .clone()
            };
            let second_offer = offer(&rig, second_owner, &second.panel);
            let [second_tail] = second_offer.later_pages[..] else {
                panic!("one retained later page");
            };
            assert_eq!(
                rig.server
                    .scheduler
                    .page_cache_ids(&rig.space, &second.panel),
                [second_tail]
            );
            assert_eq!(
                rig.server
                    .scheduler
                    .page_cache_ids(&rig.space, &first.panel)
                    .len(),
                3
            );

            // Both continuations are admitted, dispatched and claimed by their workers.
            writer_page(&mut rig, first_owner, 7, &first.panel, "third");
            writer_page(&mut rig, second_owner, 7, &second.panel, "third");
            rig.server.settle().await.unwrap();
            drain_writer(&mut first_writer);
            drain_writer(&mut second_writer);
            let engine = rig.engine.clone();
            assert!(tokio::time::timeout(
                ANSWER_WAIT,
                tokio::task::spawn_blocking(move || engine.wait_for_runs(2)),
            )
            .await
            .unwrap()
            .unwrap());
            assert_eq!(rig.server.run_fences.len(), 2);
            for fence in rig.server.run_fences.values() {
                assert!(fence.claim_start());
            }
            // A layout reread pauses both owners, so both completions are held.
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            for i in 0..2 {
                let payload = private_diff(&format!("third-{i}"), None).to_string();
                rig.engine
                    .finish(i, Ok(HeldLoaderEngine::returned(&payload, START_WALL_MS)));
            }
            let mut done = BTreeMap::new();
            for _ in 0..2 {
                let RunDone::Finished {
                    ticket,
                    panel,
                    result,
                    ..
                } = tokio::time::timeout(ANSWER_WAIT, rig.server.runs.recv())
                    .await
                    .unwrap()
                    .unwrap()
                else {
                    panic!("a claimed continuation finishes");
                };
                done.insert(panel, (ticket, result));
            }
            // The first owner's completion is held first, so the settled turn applies it first.
            for panel in [&first.panel, &second.panel] {
                let (ticket, result) = done.remove(panel).unwrap();
                rig.server.run_fences.remove(&ticket);
                rig.server
                    .complete_run(ticket, *result, rig.server.clock.now());
            }
            rig.server.settle().await.unwrap();
            for writer in [&mut first_writer, &mut second_writer] {
                assert!(page_replies(&drain_writer(writer), 7).is_empty());
            }

            tokio::time::timeout(ANSWER_WAIT, finish_writer_reread(&mut rig))
                .await
                .expect("one settle releases both held completions");
            let first_batch = drain_writer(&mut first_writer);
            let second_batch = drain_writer(&mut second_writer);
            assert!(
                matches!(
                    page_replies(&first_batch, 7)[..],
                    [PageRequestedOutcome::Published { .. }]
                ),
                "{first_batch:?}"
            );
            assert_eq!(
                page_replies(&second_batch, 7),
                [PageRequestedOutcome::Superseded],
                "the evicted continuation settles once: {second_batch:?}"
            );
            assert!(
                rig.server
                    .scheduler
                    .page_cache_ids(&rig.space, &second.panel)
                    .is_empty(),
                "the stale continuation publishes no page"
            );
            assert_eq!(offer(&rig, second_owner, &second.panel), second_offer);
            assert!(second_batch.iter().all(|message| !matches!(message,
                DaemonMessage::DetailModalState(state) if state.views.iter().any(|view|
                    view.plugin.announcement.as_ref().is_some_and(|result| result.later_pages.len() > 1)))));
            assert_eq!(rig.engine.runs(), 2, "nothing is redispatched");
            assert!(rig.server.run_fences.is_empty());
            rig.server.settle().await.unwrap();
            for writer in [&mut first_writer, &mut second_writer] {
                assert!(page_replies(&drain_writer(writer), 7).is_empty());
            }
            assert_eq!(rig.engine.runs(), 2);
            assert!(rig.server.conns[&second_owner].detail.pages.is_empty());
        }

        #[tokio::test]
        async fn detail_writer_paired_kind_keeps_its_ordinary_place_while_public_can_answer() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let hash = view.plugin.kind.as_ref().unwrap().hash.clone();
            let public_hash = rig
                .server
                .scheduler
                .current_result(&rig.space, "issues", source)
                .unwrap()
                .kind
                .as_ref()
                .unwrap()
                .hash
                .clone();
            settle_writer_idle(&mut rig, &mut writer).await;
            read_plugin(&mut rig, "ordinary", "focus@1/popup");
            assert!(rig
                .server
                .scheduler
                .client_kind_definition(&rig.space, owner, &hash)
                .is_some());
            let space = rig.space.0.clone();
            let get = |request| {
                ClientMessage::GetPanel(GetPanel {
                    request: RequestId(request),
                    space: space.clone(),
                    panel: "issues".to_owned(),
                    from: None,
                })
            };
            let position = |batch: &[DaemonMessage], request| {
                batch
                    .iter()
                    .position(|message| match message {
                        DaemonMessage::Kind(kind) => kind.request == RequestId(request),
                        DaemonMessage::Error(error) => error.request == Some(RequestId(request)),
                        _ => false,
                    })
                    .unwrap_or_else(|| panic!("no reply to {request}: {batch:?}"))
            };

            // Public authority is live: the paired kind answers in its ordinary place.
            hold_writer(&mut rig, owner, 4);
            writer_kind(&mut rig, owner, 5, &hash);
            writer_kind(&mut rig, owner, 6, &public_hash);
            rig.server.handle_event(ConnEvent::Message(owner, get(7)));
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert!(matches!(&batch[position(&batch, 5)],
                DaemonMessage::Kind(kind) if kind.hash == hash));
            assert!(matches!(&batch[position(&batch, 6)],
                DaemonMessage::Kind(kind) if kind.hash == public_hash));
            assert!(
                position(&batch, 5) < position(&batch, 6)
                    && position(&batch, 6) < position(&batch, 7),
                "{batch:?}"
            );
            assert!(rig.server.conns[&owner].detail.kinds.is_empty());

            // Only once it must wait for private readiness may later replies pass it.
            writer_kind(&mut rig, owner, 8, &hash);
            rig.server.handle_event(ConnEvent::Message(owner, get(9)));
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: SpaceFile::Settings.path().to_owned(),
            });
            rig.server.settle().await.unwrap();
            let paused = drain_writer(&mut writer);
            position(&paused, 9);
            assert!(paused.iter().all(|message| !matches!(message,
                DaemonMessage::Kind(kind) if kind.request == RequestId(8))
                && !matches!(message, DaemonMessage::Error(error) if error.request == Some(RequestId(8)))));
            assert_eq!(rig.server.conns[&owner].detail.kinds.len(), 1);
            assert!(!rig.server.has_pending(rig.server.clock.now()));
            finish_writer_reread(&mut rig).await;
            let batch = drain_writer(&mut writer);
            assert!(matches!(&batch[position(&batch, 8)],
                DaemonMessage::Kind(kind) if kind.hash == hash));
            assert!(rig.server.conns[&owner].detail.kinds.is_empty());
        }

        #[tokio::test]
        async fn detail_writer_private_lanes_share_the_connection_reply_budgets() {
            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(3)).await;
            let view = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                private_diff("base", Some("next")),
            );
            let hash = view.plugin.kind.as_ref().unwrap().hash.clone();
            settle_writer_idle(&mut rig, &mut writer).await;
            // A layout reread pauses every private read of the owner.
            rig.server.layouts.apply_change(&rig.space);

            // Four page asks per connection, across both lanes.
            for request in 4..=6 {
                writer_page(&mut rig, owner, request, &view.panel, "next");
            }
            writer_page(&mut rig, owner, 7, "issues", "second");
            let state = &rig.server.conns[&owner];
            assert_eq!((state.detail.pages.len(), state.page_asks.len()), (3, 1));
            writer_page(&mut rig, owner, 8, &view.panel, "next");
            writer_page(&mut rig, owner, 9, "issues", "second");
            rig.server.scheduler.tick(rig.server.clock.now());
            let order = rig
                .orders()
                .into_iter()
                .find(|order| order.panel == "issues")
                .expect("the ordinary page runs beside the parked private ones");
            writer_finish(
                &mut rig,
                &order,
                json!({"type":"combine/issue@1","records":[issue_row(9)],
                    "page":{"next_cursor":null,"truncated":false}}),
            );
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            for request in [8, 9] {
                assert!(
                    batch.iter().any(|message| matches!(message,
                        DaemonMessage::Error(error) if error.request == Some(RequestId(request))
                            && error.message.starts_with("too many page requests"))),
                    "{request}: {batch:?}"
                );
            }
            assert!(matches!(
                page_replies(&batch, 7)[..],
                [PageRequestedOutcome::Published { .. }]
            ));
            for request in 4..=6 {
                assert!(page_replies(&batch, request).is_empty());
            }
            let state = &rig.server.conns[&owner];
            assert_eq!((state.detail.pages.len(), state.page_asks.len()), (3, 0));
            // Parked private asks alone don't arm another flush.
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            // Parked private kinds count against the panel control reply limit.
            rig.server.options.watch_answer_limit = 4;
            for request in 20..=22 {
                writer_kind(&mut rig, owner, request, &hash);
            }
            let space = rig.space.0.clone();
            let get = |request| {
                ClientMessage::GetPanel(GetPanel {
                    request: RequestId(request),
                    space: space.clone(),
                    panel: "issues".to_owned(),
                    from: None,
                })
            };
            rig.server.handle_event(ConnEvent::Message(owner, get(23)));
            let state = &rig.server.conns[&owner];
            assert_eq!((state.detail.kinds.len(), state.panel_out.len()), (3, 1));
            // A View refresh owes an answer that no longer fits, so it is shed.
            let offered = view.plugin.announcement.clone().unwrap();
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                    request: RequestId(24),
                    space: rig.space.0.clone(),
                    panel: view.panel.clone(),
                    result_id: Some(offered.result_id),
                    revision: None,
                    target_generation: offered.target_generation,
                    provenance: PanelRefreshProvenance::Gesture,
                }),
            ));
            assert_eq!(rig.server.conns[&owner].panel_out.len(), 1);
            // So is a View emit's receipt, on an ordinary panel too: both lanes share the limit.
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::EmitEvent(combine_protocol::EmitEvent {
                    request: RequestId(27),
                    space: rig.space.0.clone(),
                    panel: "issues".to_owned(),
                    result_id: offered.result_id,
                    target_generation: None,
                    topic: "plugin/focus/chosen".to_owned(),
                    payload: combine_protocol::EventPayload::new("{}").unwrap(),
                }),
            ));
            assert_eq!(rig.server.conns[&owner].panel_out.len(), 1);
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_error(&batch, 23, ErrorCode::InvalidRequest);
            assert!(batch
                .iter()
                .all(|message| !matches!(message, DaemonMessage::Kind(_))
                    && !matches!(message, DaemonMessage::EventEmitted(_))
                    && !matches!(message, DaemonMessage::Error(error)
                    if error.request.is_some_and(|id| {
                        (20..=22).contains(&id.0) || id.0 == 24 || id.0 == 27
                    }))));
            assert_eq!(rig.server.conns[&owner].detail.kinds.len(), 3);
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            writer_kind(&mut rig, owner, 25, &hash);
            assert!(
                rig.server.conns.contains_key(&owner),
                "four replies fit the limit"
            );
            rig.server.handle_event(ConnEvent::Message(owner, get(26)));
            assert!(
                !rig.server.conns.contains_key(&owner),
                "a fifth reply in either lane passes the limit"
            );
        }

        #[tokio::test]
        async fn detail_writer_paired_kind_resumes_after_layout_reread_before_intake() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let offered = view.plugin.announcement.as_ref().unwrap();
            let hash = view.plugin.kind.as_ref().unwrap().hash.clone();
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            writer_pull(&mut rig, owner, 4, &view.panel, offered.result_id);
            rig.server.settle().await.unwrap();
            let batch = writer.result_batch(&rig, owner).await;
            assert!(batch.iter().any(
                |message| matches!(message, DaemonMessage::PanelResult(result)
                if result.request == RequestId(4) && result.result_id == offered.result_id
                    && result.kind_hash.as_deref() == Some(&hash))
            ));
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: LAYOUT_FILE.to_owned(),
            });
            writer_kind(&mut rig, owner, 5, &hash);
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(batch.iter().all(|message| !matches!(message,
                    DaemonMessage::Kind(kind) if kind.request == RequestId(5))
                    && !matches!(message, DaemonMessage::Error(error) if error.request == Some(RequestId(5)))),
                    "the original paired kind must neither reply nor fail while paused: {batch:?}");
            }
            assert!(!rig.server.has_pending(rig.server.clock.now()));
            let read = rig.server.layout_running.take().expect("reread dispatched");
            let outcome = tokio::time::timeout(crate::testing::ANSWER_WAIT, read)
                .await
                .unwrap()
                .unwrap();
            rig.server.apply_layout_outcome(outcome);
            assert!(writer.queue.is_empty() && !rig.server.flush_armed);
            rig.server.settle().await.unwrap();
            let batch = writer.batch();
            assert!(
                batch
                    .iter()
                    .any(|message| matches!(message, DaemonMessage::Kind(kind)
                if kind.request == RequestId(5) && kind.hash == hash)),
                "{batch:?}"
            );
            assert!(batch
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
        }

        #[tokio::test]
        async fn detail_writer_result_pull_resumes_after_settings_reread() {
            assert_result_pull_wakes_after_reread(Some(SpaceFile::Settings)).await;
        }

        async fn assert_result_pull_wakes_after_reread(file: Option<SpaceFile>) {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let mut issue = issue_row(7);
            issue["updated_at"] = json!("2026-01-01T00:00:00Z");
            let payload = json!({"type":"combine/issue_detail@1","records":[{
                "issue":issue,"body_markdown":"Private issue body","comments":[]
            }]});
            let view = publish_private_draw(&mut rig, owner, &mut writer, source, payload.clone());
            let offered = view.plugin.announcement.unwrap();
            let first = (1, offered.target_generation.unwrap(), offered.result_id);

            // Make an eligible flush due immediately without arming one or changing which
            // work makes a flush eligible.
            rig.server.schedule = FlushSchedule::new(Duration::ZERO);
            tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                .await
                .unwrap()
                .unwrap();
            rig.server.settle().await.unwrap();
            while !writer.queue.is_empty() {
                writer.batch();
            }
            assert!(rig.server.layout_running.is_none());
            assert!(!rig.server.flush_armed);
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: file.map_or(LAYOUT_FILE, SpaceFile::path).to_owned(),
            });
            if file.is_some() {
                assert!(!rig.server.scheduler.selection_ready(&rig.space));
            } else {
                assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            }
            let request = RequestId(4);
            writer_pull(&mut rig, owner, request.0, &view.panel, offered.result_id);
            // Settle dispatches the reread, but its outcome is still withheld from the server.
            rig.server.settle().await.unwrap();
            assert!(rig
                .server
                .scheduler
                .detail_offered_result(&rig.space, owner, &view.panel, first, offered.result_id)
                .is_err());
            while !writer.queue.is_empty() {
                let batch = writer.batch();
                assert!(
                    !batch.iter().any(|message| matches!(message, DaemonMessage::PanelResult(_))
                        || matches!(message, DaemonMessage::Error(error) if error.request == Some(request))),
                    "a paused pull must neither send its payload nor report eviction: {batch:?}"
                );
            }
            assert_eq!(
                rig.server.conns[&owner].result_out.front().unwrap().request,
                request
            );
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            let read = rig
                .server
                .layout_running
                .take()
                .expect("the reread was dispatched");
            let outcome = tokio::time::timeout(crate::testing::ANSWER_WAIT, read)
                .await
                .unwrap()
                .unwrap();
            match (&outcome, file) {
                (LayoutOutcome::Read { space, .. }, None) => assert_eq!(space, &rig.space),
                (
                    LayoutOutcome::SpaceFile {
                        space,
                        file: actual,
                        read: Ok(None),
                    },
                    Some(expected),
                ) => {
                    assert_eq!((space, *actual), (&rig.space, expected));
                }
                _ => panic!("the lane did not answer the requested reread"),
            }
            rig.server.apply_layout_outcome(outcome);
            assert!(writer.queue.is_empty() && !rig.server.flush_armed);
            assert!(rig
                .server
                .scheduler
                .detail_offered_result(&rig.space, owner, &view.panel, first, offered.result_id)
                .is_err());
            // This is the same path the loop takes after Wake::LayoutIo. No explicit flush,
            // timer wake, or unrelated request may make the answer happen.
            rig.server.settle().await.unwrap();
            assert!(
                !writer.queue.is_empty(),
                "settle must wake the original result reply"
            );
            let messages = writer.result_batch(&rig, owner).await;
            assert!(messages
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
            let reply = messages
                .iter()
                .find_map(|message| match message {
                    DaemonMessage::PanelResult(reply) => Some(reply),
                    _ => None,
                })
                .expect("settle must send the original result");
            assert_eq!(reply.request, request);
            assert_eq!(reply.space, rig.space.0);
            assert_eq!(reply.panel, view.panel);
            assert_eq!(reply.result_id, offered.result_id);
            assert_eq!(
                serde_json::from_str::<Value>(reply.result.as_str()).unwrap(),
                payload
            );
            let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
            assert_eq!(active.selection.request, RequestId(3));
            assert_eq!(
                active.sent.views[0].plugin.announcement.as_ref(),
                Some(&offered)
            );
        }

        #[tokio::test]
        async fn detail_writer_result_pull_quota_leaves_ordinary_fifo_and_writer_budget() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let result_id = view.plugin.announcement.unwrap().result_id;
            rig.server.layouts.apply_change(&rig.space);
            for request in 4..=8 {
                writer_pull(&mut rig, owner, request, &view.panel, result_id);
            }
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_error(&batch, 8, ErrorCode::InvalidRequest);
            assert_eq!(batch.len(), 1, "{batch:?}");
            assert_eq!(rig.server.conns[&owner].result_out.len(), 4);
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            // Admission order, not numerical request order, is the ordinary FIFO.
            for request in [60, 35, 50, 40, 80] {
                writer_pull(&mut rig, owner, request, "issues", source);
            }
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert_writer_error(&batch, 80, ErrorCode::InvalidRequest);
            assert!(batch.iter().any(|message| matches!(message, DaemonMessage::PanelResult(reply)
                if reply.request == RequestId(60) && reply.panel == "issues" && reply.result_id == source)),
                "the oldest ordinary pull must pass four parked private pulls: {batch:?}");
            assert_eq!(batch.len(), 2, "{batch:?}");

            // The queue is empty but the result is still being written. A terminal answer
            // can pass, not another result frame.
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                    request: RequestId(90),
                }),
            ));
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            assert!(
                matches!(batch.as_slice(), [DaemonMessage::Terminals(list)]
                if list.request == Some(RequestId(90))),
                "{batch:?}"
            );
            assert_eq!(
                rig.server.conns[&owner]
                    .results_unwritten
                    .fetch_sub(1, Ordering::SeqCst),
                1
            );
            for request in [35, 50, 40] {
                rig.server.flush(rig.server.clock.now());
                let batch = writer.result_batch(&rig, owner).await;
                assert!(
                    matches!(batch.as_slice(), [DaemonMessage::PanelResult(reply)]
                    if reply.request == RequestId(request) && reply.panel == "issues" && reply.result_id == source),
                    "{batch:?}"
                );
            }
            assert_eq!(rig.server.conns[&owner].result_out.len(), 4);
            assert!(!rig.server.has_pending(rig.server.clock.now()));
        }

        #[tokio::test]
        async fn detail_writer_result_pull_eviction_stays_terminal() {
            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(1)).await;
            let diff = |path, next| {
                json!({"type":"combine/diff@1","records":[{
                    "path":path,"status":"Added","binary":false,"additions":1,"deletions":0,
                    "patch":"@@ -0,0 +1 @@\n+text\n","truncated":false
                }], "page":{"next_cursor":next,"truncated":false}})
            };
            let view = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                diff("base", Some("later")),
            );
            let load_page = |rig: &mut Rig, request, panel: &str, cursor: &str, payload| {
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::RequestPage(RequestPage {
                        request: RequestId(request),
                        space: rig.space.0.clone(),
                        panel: panel.to_owned(),
                        cursor: cursor.to_owned(),
                    }),
                ));
                rig.server.scheduler.tick(rig.server.clock.now());
                let order = rig
                    .orders()
                    .into_iter()
                    .find(|order| order.panel == panel)
                    .expect("the exact offered cursor was admitted");
                writer_finish(rig, &order, payload);
            };
            load_page(
                &mut rig,
                4,
                &view.panel,
                "later",
                diff("later", Some("third")),
            );
            rig.server.flush(rig.server.clock.now());
            writer.batch();
            let later = rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .offers[&view.panel]
                .later_pages[0];
            assert_eq!(
                rig.server.scheduler.page_cache_ids(&rig.space, &view.panel),
                [later]
            );

            rig.server.layouts.apply_change(&rig.space);
            writer_pull(&mut rig, owner, 5, &view.panel, later);
            rig.server.flush(rig.server.clock.now());
            assert!(writer.queue.is_empty());
            assert_eq!(rig.server.conns[&owner].result_out.len(), 1);
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            // The public append evicts the private page from the one-entry page cache. No new
            // snapshot has withdrawn the owner's offer, and the layout is still fenced.
            load_page(
                &mut rig,
                10,
                "issues",
                "second",
                json!({"type":"combine/issue@1","records":[issue_row(9)],
                    "page":{"next_cursor":null,"truncated":false}}),
            );
            assert!(rig
                .server
                .scheduler
                .page_cache_ids(&rig.space, &view.panel)
                .is_empty());
            assert!(rig.server.layouts.authoritative(&rig.space).is_none());
            writer_page(&mut rig, owner, 6, &view.panel, "third");
            rig.server.flush(rig.server.clock.now());
            let batch = writer.result_batch(&rig, owner).await;
            assert_writer_error(&batch, 5, ErrorCode::ResultGone);
            assert!(batch.iter().any(|message| matches!(message,
                DaemonMessage::PageRequested(reply)
                    if reply.request == RequestId(6) && matches!(reply.outcome,
                        PageRequestedOutcome::Refused { code: PageRefusalCode::NotOffered, .. }))));
            assert!(rig.server.conns[&owner].result_out.is_empty());
        }

        #[tokio::test]
        async fn detail_writer_result_pull_invalidation_answers_live_owner() {
            enum End {
                Retire,
                RenewWatch,
                Unwatch,
            }
            for end in [End::Retire, End::RenewWatch, End::Unwatch] {
                let (mut rig, owner, mut writer, source) = detail_writer_source(Some(2)).await;
                let view = publish_private_draw(
                    &mut rig,
                    owner,
                    &mut writer,
                    source,
                    private_diff("base", Some("next")),
                );
                let result_id = view.plugin.announcement.unwrap().result_id;
                rig.server.layouts.apply_change(&rig.space);
                writer_pull(&mut rig, owner, 4, &view.panel, result_id);
                writer_kind(&mut rig, owner, 6, &view.plugin.kind.unwrap().hash);
                writer_page(&mut rig, owner, 7, &view.panel, "next");
                rig.server.flush(rig.server.clock.now());
                assert!(writer.queue.is_empty());
                assert!(!rig.server.has_pending(rig.server.clock.now()));
                let epoch = rig.server.conns[&owner].detail.epoch;
                assert_eq!(
                    rig.server.conns[&owner].result_out.front().unwrap().private,
                    Some((RequestId(3), epoch))
                );

                let (message, code) = match end {
                    End::Retire => (
                        ClientMessage::RetireDetailModal(RetireDetailModal {
                            space: rig.space.0.clone(),
                            activation: RequestId(3),
                        }),
                        ErrorCode::UnknownPanel,
                    ),
                    End::RenewWatch => (
                        ClientMessage::WatchLayout(combine_protocol::WatchLayout {
                            request: RequestId(5),
                            space: rig.space.0.clone(),
                        }),
                        ErrorCode::UnknownPanel,
                    ),
                    End::Unwatch => (
                        ClientMessage::UnwatchLayout(combine_protocol::UnwatchLayout {}),
                        ErrorCode::InvalidRequest,
                    ),
                };
                rig.server.handle_event(ConnEvent::Message(owner, message));
                rig.server.queue_layouts();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.result_batch(&rig, owner).await;
                assert_writer_error(&batch, 4, code);
                assert_writer_error(&batch, 6, ErrorCode::InvalidRequest);
                assert!(batch.iter().any(|message| matches!(message, DaemonMessage::PageRequested(reply)
                    if reply.request == RequestId(7) && reply.outcome == PageRequestedOutcome::Superseded)));
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::PanelResult(_) | DaemonMessage::Kind(_)
                )));
                let state = &rig.server.conns[&owner];
                assert!(state.result_out.is_empty() && state.detail.active.is_none());
                assert!(state.detail.kinds.is_empty() && state.detail.pages.is_empty());
                match end {
                    End::Retire => {
                        assert_eq!(state.detail.epoch, epoch);
                        assert!(batch.iter().any(|message| matches!(message,
                            DaemonMessage::DetailModalState(state)
                            if state.activation == RequestId(3) && state.views.is_empty())));
                    }
                    End::RenewWatch => {
                        assert_eq!(state.detail.epoch, epoch + 1);
                        assert!(batch
                            .iter()
                            .any(|message| matches!(message, DaemonMessage::Layout(layout)
                            if layout.request == Some(RequestId(5)))));
                    }
                    End::Unwatch => assert!(rig.server.layouts.watched(owner).is_none()),
                }
            }
        }

        #[tokio::test]
        async fn detail_writer_result_pull_disconnect_discards_queued_reply() {
            use crate::testing::ANSWER_WAIT;

            let (mut rig, owner, mut writer, source) = detail_writer_source(Some(2)).await;
            let peer = rig.peers.pop().unwrap();
            peer.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
            peer.set_write_timeout(Some(ANSWER_WAIT)).unwrap();
            combine_protocol::client_handshake(&mut &peer, &mut &peer).unwrap();

            let view = publish_private_draw(
                &mut rig,
                owner,
                &mut writer,
                source,
                private_diff("base", Some("next")),
            );
            let result_id = view.plugin.announcement.unwrap().result_id;
            rig.server.layouts.apply_change(&rig.space);
            writer_pull(&mut rig, owner, 4, &view.panel, result_id);
            writer_kind(&mut rig, owner, 6, &view.plugin.kind.unwrap().hash);
            writer_page(&mut rig, owner, 7, &view.panel, "next");
            rig.server.flush(rig.server.clock.now());
            assert!(writer.queue.is_empty());
            assert_eq!(rig.server.conns[&owner].result_out.len(), 1);
            assert_eq!(rig.server.conns[&owner].detail.kinds.len(), 1);
            assert_eq!(rig.server.conns[&owner].detail.pages.len(), 1);
            assert!(!rig.server.has_pending(rig.server.clock.now()));

            drop(peer);
            let event = tokio::time::timeout(ANSWER_WAIT, rig.server.inbox.recv())
                .await
                .unwrap()
                .expect("the closed socket reports disconnect");
            assert!(matches!(&event, ConnEvent::Closed(conn) if *conn == owner));
            rig.server.handle_event(event);
            assert!(!rig.server.conns.contains_key(&owner));
            assert!(matches!(
                writer.queue.try_recv(),
                Err(mpsc::error::TryRecvError::Disconnected)
            ));

            rig.server.apply_layout_outcome(LayoutOutcome::Read {
                space: rig.space.clone(),
                read: crate::core::LayoutRead::Missing,
            });
            let replacement = rig.connect();
            assert_ne!(replacement, owner);
            let mut replacement_writer = HeldWriter::attach(&mut rig, replacement);
            rig.watch(replacement, 1);
            rig.server.queue_layouts();
            // Reusing the request ID on the replacement must only answer its own public pull.
            writer_pull(&mut rig, replacement, 4, "issues", source);
            rig.server.flush(rig.server.clock.now());
            let batch = replacement_writer.result_batch(&rig, replacement).await;
            assert!(batch.iter().all(|message| !matches!(
                message,
                DaemonMessage::Kind(_) | DaemonMessage::PageRequested(_)
            )));
            let replies: Vec<_> = batch
                .iter()
                .filter(|message| {
                    matches!(
                        message,
                        DaemonMessage::PanelResult(_) | DaemonMessage::Error(_)
                    )
                })
                .collect();
            assert!(
                matches!(replies.as_slice(), [DaemonMessage::PanelResult(reply)]
                if reply.request == RequestId(4) && reply.panel == "issues" && reply.result_id == source),
                "{batch:?}"
            );
            assert!(batch
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
        }

        #[tokio::test]
        async fn detail_writer_dirty_inputs_fence_admission_and_pending_reads() {
            for layout in [true, false] {
                let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
                let view = published_private_view(&mut rig, owner, &mut writer, source);
                let offered = view.plugin.announcement.as_ref().unwrap();
                let hash = &view.plugin.kind.as_ref().unwrap().hash;
                let manifest_hash = view.plugin.manifest_hash.as_ref().unwrap();
                let public_hash = rig
                    .server
                    .scheduler
                    .current_result(&rig.space, "issues", source)
                    .unwrap()
                    .kind
                    .as_ref()
                    .unwrap()
                    .hash
                    .clone();
                rig.server.schedule = FlushSchedule::new(Duration::ZERO);
                tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.drain_layout_lane())
                    .await
                    .unwrap()
                    .unwrap();
                rig.server.settle().await.unwrap();
                while !writer.queue.is_empty() {
                    writer.batch();
                }
                let witness = rig.connect();
                let mut witness_writer = HeldWriter::attach(&mut rig, witness);
                let space = rig.space.0.clone();
                let manifest = |request| {
                    ClientMessage::GetExecutionManifest(GetExecutionManifest {
                        request: RequestId(request),
                        space: space.clone(),
                        panel: view.panel.clone(),
                    })
                };
                let refresh = |request| {
                    ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                        request: RequestId(request),
                        space: space.clone(),
                        panel: view.panel.clone(),
                        result_id: Some(offered.result_id),
                        revision: None,
                        target_generation: offered.target_generation,
                        provenance: PanelRefreshProvenance::Gesture,
                    })
                };
                hold_writer(&mut rig, owner, 4);
                for message in [
                    manifest(6),
                    ClientMessage::GetPanelResult(GetPanelResult {
                        request: RequestId(7),
                        space: space.clone(),
                        panel: view.panel.clone(),
                        result_id: offered.result_id,
                    }),
                    ClientMessage::GetKind(GetKind {
                        request: RequestId(8),
                        hash: hash.clone(),
                    }),
                ] {
                    rig.server.handle_event(ConnEvent::Message(owner, message));
                }
                writer_row(&mut rig, owner, 5, source, 0);
                let state = &rig.server.conns[&owner];
                assert!(state.detail.proposal.is_some());
                assert!(matches!(state.panel_out[0], PanelOut::BoundManifest(_)));
                assert_eq!(
                    state.result_out.front().unwrap().private,
                    Some((RequestId(3), state.detail.epoch))
                );

                rig.server.file_changed(FileChange {
                    space: rig.space.clone(),
                    path: if layout {
                        LAYOUT_FILE
                    } else {
                        SpaceFile::Settings.path()
                    }
                    .to_owned(),
                });
                rig.server
                    .handle_event(ConnEvent::Message(owner, refresh(10)));
                rig.server
                    .handle_event(ConnEvent::Message(owner, manifest(11)));
                writer_kind(&mut rig, owner, 12, &"e".repeat(64));
                writer_kind(&mut rig, owner, 13, &public_hash);
                writer_barrier(&mut rig, witness, &mut witness_writer, 50);
                rig.server.handle_event(ConnEvent::Closed(witness));
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::ApprovePanel(ApprovePanel {
                        request: RequestId(9),
                        space: space.clone(),
                        panel: view.panel.clone(),
                        manifest_hash: manifest_hash.clone(),
                    }),
                ));
                assert!(rig.server.conns[&owner].detail.approvals.is_empty());
                writer.batch();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                assert_eq!(writer_receipt(&batch, 5).0, DetailOutcome::NotReady);
                for id in [6, 11] {
                    if layout {
                        assert_writer_error(&batch, id, ErrorCode::InvalidRequest);
                    } else {
                        assert_no_writer_manifest_answer(&batch, id);
                    }
                }
                assert_writer_error(&batch, 10, ErrorCode::InvalidRequest);
                assert_writer_error(&batch, 12, ErrorCode::InvalidRequest);
                assert!(batch
                    .iter()
                    .any(|message| matches!(message, DaemonMessage::Kind(kind)
                    if kind.request == RequestId(13) && kind.hash == public_hash)));
                assert!(!batch.iter().any(|message| matches!(message, DaemonMessage::PanelResult(_))
                    || matches!(message, DaemonMessage::Error(error) if error.request == Some(RequestId(7)))));
                assert_eq!(
                    rig.server.conns[&owner].result_out.front().unwrap().request,
                    RequestId(7)
                );
                assert!(!batch.iter().any(|message| matches!(message,
                    DaemonMessage::Kind(kind) if kind.request == RequestId(8))
                    || matches!(message, DaemonMessage::Error(error) if error.request == Some(RequestId(8)))));
                assert_writer_error(&batch, 9, ErrorCode::ManifestChanged);
                let state = &rig.server.conns[&owner].detail;
                assert_eq!(
                    state.active.as_ref().unwrap().selection.request,
                    RequestId(3)
                );
                assert!(state.proposal.is_none());
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::DetailModalState(_)
                        | DaemonMessage::ExecutionManifest(_)
                        | DaemonMessage::PanelRefreshRequested(_)
                )));

                rig.server.settle().await.unwrap();
                assert!(rig.server.run_fences.is_empty());
                assert!(!rig.server.has_pending(rig.server.clock.now()));
                while !writer.queue.is_empty() {
                    let batch = writer.batch();
                    assert!(batch.iter().all(|message| !matches!(
                        message,
                        DaemonMessage::PanelResult(_)
                            | DaemonMessage::Kind(_)
                            | DaemonMessage::DetailModalState(_)
                    )));
                }
                rig.server.schedule = FlushSchedule::new(Duration::from_secs(1));
                finish_writer_reread(&mut rig).await;
                assert!(
                    !writer.queue.is_empty(),
                    "settle should finish both pending reads"
                );
                let batch = writer.result_batch(&rig, owner).await;
                assert!(batch.iter().any(
                    |message| matches!(message, DaemonMessage::PanelResult(result)
                    if result.request == RequestId(7) && result.result_id == offered.result_id)
                ));
                assert!(batch
                    .iter()
                    .any(|message| matches!(message, DaemonMessage::Kind(kind)
                    if kind.request == RequestId(8) && kind.hash == *hash)));
                if !layout {
                    for id in [6, 11] {
                        assert_writer_manifest(&batch, id, manifest_hash);
                    }
                }
                assert_eq!(
                    batch
                        .iter()
                        .filter(|message| matches!(message, DaemonMessage::ExecutionManifest(_)))
                        .count(),
                    if layout { 0 } else { 2 }
                );
                assert!(batch.iter().all(|message| !matches!(
                    message,
                    DaemonMessage::DetailModalState(_)
                        | DaemonMessage::PanelApproved(_)
                        | DaemonMessage::DetailRowSelected(_)
                        | DaemonMessage::PanelRefreshRequested(_)
                )));

                rig.server
                    .handle_event(ConnEvent::Message(owner, manifest(14)));
                // This kind is admitted for the old result, not for the refreshed result with
                // the same kind on the same handle.
                writer_kind(&mut rig, owner, 15, hash);
                rig.server
                    .handle_event(ConnEvent::Message(owner, refresh(16)));
                let order = rig
                    .orders()
                    .into_iter()
                    .find(|order| order.panel == view.panel)
                    .expect("only a fresh refresh gesture admits a run");
                writer_finish(
                    &mut rig,
                    &order,
                    json!({"type":"combine/issue_detail@1","records":[]}),
                );
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                assert!(batch.iter().any(
                    |message| matches!(message, DaemonMessage::ExecutionManifest(reply)
                    if reply.request == RequestId(14) && reply.manifest_hash == *manifest_hash)
                ));
                assert_writer_error(&batch, 15, ErrorCode::InvalidRequest);
                assert!(batch.iter().any(|message| matches!(message, DaemonMessage::PanelRefreshRequested(reply)
                    if reply.request == RequestId(16) && reply.outcome == PanelRefreshRequestedOutcome::Admitted)));
                assert!(batch.iter().any(
                    |message| matches!(message, DaemonMessage::DetailModalState(snapshot)
                    if snapshot.activation == RequestId(3) && snapshot.views.iter().any(|new|
                        new.panel == view.panel && new.plugin.kind == view.plugin.kind
                            && new.plugin.announcement.as_ref().is_some_and(|result|
                                result.result_id != offered.result_id)))
                ));
            }
        }

        #[tokio::test]
        async fn a_second_listing_waits_for_the_first() {
            let mut rig = Rig::new().await;
            let conn = rig.connect();
            rig.watch(conn, 1);
            let ask = |rig: &mut Rig, request| {
                let before = rig.server.conns[&conn].panel_out.len();
                let list = combine_protocol::ListFiles {
                    request: RequestId(request),
                    space: rig.space.0.clone(),
                };
                rig.server
                    .handle_event(ConnEvent::Message(conn, ClientMessage::ListFiles(list)));
                rig.server.conns[&conn].panel_out.len() - before
            };
            assert_eq!(ask(&mut rig, 2), 0);
            assert_eq!(rig.server.client_replies_held(conn), 1);
            // The first runs until the loop takes its answer.
            assert_eq!(ask(&mut rig, 3), 1);
            assert!(matches!(
                rig.server.conns[&conn].panel_out.back(),
                Some(PanelOut::Error(error))
                    if error.request == Some(RequestId(3))
                        && error.message == "the project's files are still being listed"
            ));
            let done = rig.server.listings.next().await.unwrap();
            rig.server.files_listed(done);
            assert_eq!(rig.server.conns[&conn].panel_out.len(), 2);
            assert_eq!(ask(&mut rig, 4), 0);
            // An answer whose connection left goes nowhere.
            rig.server.remove(conn);
            let done = rig.server.listings.next().await.unwrap();
            rig.server.files_listed(done);
        }

        #[tokio::test]
        async fn detail_writer_recreated_source_cannot_inherit_its_pending_admission() {
            let (mut rig, owner, mut writer, source) = detail_writer_draw().await;
            let view = published_private_view(&mut rig, owner, &mut writer, source);
            let old_member = rig
                .server
                .panels
                .placed_detail_member(&rig.space, "issues")
                .unwrap();
            let same_file = rig
                .store
                .read(&rig.space, "panels/issues/panel.json", 65_536)
                .await
                .unwrap()
                .unwrap();
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            hold_writer(&mut rig, owner, 4);
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request: RequestId(6),
                    space: rig.space.0.clone(),
                    panel: view.panel.clone(),
                }),
            ));
            assert!(matches!(
                rig.server.conns[&owner].panel_out[0],
                PanelOut::BoundManifest(_)
            ));
            writer_row(&mut rig, owner, 5, source, 0);
            let DetailAnchor::Row {
                source: captured, ..
            } = &rig.server.conns[&owner]
                .detail
                .proposal
                .as_ref()
                .unwrap()
                .anchor
            else {
                panic!("row proposal")
            };
            let captured = captured.clone();
            rig.store
                .remove_outside(&rig.space, "panels/issues/panel.json");
            rig.read("issues", PanelRead::Missing);
            assert!(rig
                .server
                .panels
                .placed_detail_member(&rig.space, "issues")
                .is_none());
            rig.store.write_outside(
                &rig.space,
                "panels/issues/panel.json",
                same_file.bytes.clone(),
            );
            rig.read(
                "issues",
                PanelRead::Found {
                    bytes: same_file.bytes,
                    hash: same_file.hash,
                },
            );
            rig.server.consume_panel_events();
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            let new_member = rig
                .server
                .panels
                .placed_detail_member(&rig.space, "issues")
                .unwrap();
            assert_ne!(old_member.0, new_member.0);
            let world = DetailWorld {
                layouts: &rig.server.layouts,
                panels: &rig.server.panels,
                scheduler: &rig.server.scheduler,
                selections: &rig.server.selections,
            };
            let DetailAnchor::Row { row, .. } = &rig.server.conns[&owner]
                .detail
                .proposal
                .as_ref()
                .unwrap()
                .anchor
            else {
                panic!("row proposal")
            };
            let reloaded = world
                .source(&rig.space, row)
                .expect("the replacement is placed and evaluated");
            assert_eq!(captured.manifest, reloaded.manifest);
            assert_eq!(captured.kind, reloaded.kind);
            assert_ne!(captured.incarnation, reloaded.incarnation);
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            assert!(rig.server.conns[&owner].detail.active.is_none());
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let batch = writer.batch();
            let (outcome, value) = writer_receipt(&batch, 5);
            assert_eq!(outcome, DetailOutcome::Superseded);
            assert_eq!(serde_json::from_str::<Value>(value).unwrap()["id"], "7");
            assert_writer_error(&batch, 6, ErrorCode::UnknownPanel);
            assert!(batch.iter().any(|message| matches!(message,
                DaemonMessage::DetailModalState(state) if state.activation == RequestId(3) && state.views.is_empty())));
            assert_eq!(rig.server.conns[&owner].detail.charged(), 0);
        }

        #[tokio::test]
        async fn detail_writer_batch_is_the_only_commit() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                    request: RequestId(3),
                }),
            ));
            rig.server.flush(rig.server.clock.now());
            writer_row(&mut rig, owner, 4, result, 0);
            writer_row(&mut rig, owner, 5, result, 1);
            approve_proposed_view(&mut rig, owner);
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            let detail = &rig.server.conns[&owner].detail;
            assert_eq!(
                detail.proposal.as_ref().unwrap().selection.request,
                RequestId(5)
            );
            assert!(
                detail.active.is_none(),
                "writer pending must not install a private offer"
            );
            assert!(rig
                .orders()
                .iter()
                .all(|order| !order.panel.starts_with(DETAIL_HANDLE_PREFIX)));
            writer.batch();
            rig.server.flush(rig.server.clock.now());
            let messages = writer.batch();
            let (old, old_value) = writer_receipt(&messages, 4);
            assert_eq!(old, DetailOutcome::Superseded);
            assert_eq!(serde_json::from_str::<Value>(old_value).unwrap()["id"], "7");
            let (new, new_value) = writer_receipt(&messages, 5);
            assert_eq!(new, DetailOutcome::Opened);
            assert_eq!(serde_json::from_str::<Value>(new_value).unwrap()["id"], "8");
            assert!(messages.iter().any(|message| matches!(
                message, DaemonMessage::DetailModalState(state)
                    if state.activation == RequestId(5) && state.views.len() == 1
            )));
            assert_eq!(
                rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .selection
                    .request,
                RequestId(5)
            );
            rig.server.scheduler.tick(rig.server.clock.now());
            let orders = rig.orders();
            let order = orders
                .iter()
                .find(|order| order.panel.starts_with(DETAIL_HANDLE_PREFIX))
                .expect("accepted writer batch permitted private dispatch");
            assert_eq!(
                order.s2.selection.as_ref().unwrap().state["selected_issue"]["id"],
                "8"
            );
            // Wrong origin, same ordinary held Ref: it is not a new modal, nor does it retire one.
            writer_row(&mut rig, owner, 6, result.wrapping_add(1), 1);
            rig.server.flush(rig.server.clock.now());
            assert_eq!(
                writer_receipt(&writer.batch(), 6).0,
                DetailOutcome::StaleSource
            );
            assert_eq!(
                rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .selection
                    .request,
                RequestId(5)
            );
        }

        #[tokio::test]
        async fn detail_writer_reservations_release_on_supersede_and_watch_loss() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            let limit = rig.server.options.watch_answer_limit;
            for request in 100..100 + limit as u64 {
                rig.server.queue_panel_out(
                    owner,
                    PanelOut::Answer(detail_error(
                        RequestId(request),
                        ErrorCode::InvalidRequest,
                        "held reply",
                    )),
                );
            }
            writer_row(&mut rig, owner, 4, result, 0);
            assert!(rig.server.conns[&owner].selection_out.is_empty());
            assert!(rig.server.conns[&owner].detail.high_water.is_none());
            let held = rig.server.selections.detail_context(
                &rig.space,
                owner,
                &["selected_issue".to_owned()],
            );
            assert!(
                held.state.is_empty(),
                "protected-slot shedding must precede ordinary intake"
            );
            rig.server.flush(rig.server.clock.now());
            writer.batch();
            writer_row(&mut rig, owner, 4, result, 0);
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::RetireDetailModal(RetireDetailModal {
                    space: rig.space.0.clone(),
                    activation: RequestId(4),
                }),
            ));
            rig.server.flush(rig.server.clock.now());
            assert_eq!(
                writer_receipt(&writer.batch(), 4).0,
                DetailOutcome::Superseded
            );
            writer_row(&mut rig, owner, 5, result, 0);
            rig.watch(owner, 6);
            rig.server.queue_layouts();
            rig.server.flush(rig.server.clock.now());
            let messages = writer.batch();
            assert_eq!(writer_receipt(&messages, 5).0, DetailOutcome::Superseded);
            assert!(messages
                .iter()
                .all(|message| !matches!(message, DaemonMessage::DetailModalState(_))));
            assert_eq!(rig.server.conns[&owner].detail.charged(), 0);
            writer_barrier(&mut rig, owner, &mut writer, 7);
        }

        #[tokio::test]
        async fn detail_writer_failed_enqueue_never_commits() {
            let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
            let witness = rig.connect();
            let mut witness_writer = HeldWriter::attach(&mut rig, witness);
            writer_row(&mut rig, owner, 4, result, 0);
            assert!(rig.server.conns[&owner].detail.proposal.is_some());
            approve_proposed_view(&mut rig, owner);
            writer.queue.close();
            let sender = &rig.server.conns[&owner].writer;
            assert!(sender.is_closed() && sender.capacity() == sender.max_capacity());
            writer_barrier(&mut rig, witness, &mut witness_writer, 50);
            assert!(!rig.server.conns.contains_key(&owner));
            assert!(rig
                .orders()
                .iter()
                .all(|order| !order.panel.starts_with(DETAIL_HANDLE_PREFIX)));
        }

        /// Whether trust.json holds an approval of the rig's one popup View, whose manifest hash is
        /// `hash`: for the space, or for every space.
        fn detail_recorded(rig: &Rig, hash: &str) -> bool {
            let file = rig.trust.current().file;
            file.approval(hash).is_some() || !file.popups().is_empty()
        }

        struct GatedApprovalTrust {
            trust: Arc<FixedHostTrust>,
            gate: Mutex<Option<(oneshot::Sender<()>, std::sync::mpsc::Receiver<()>)>>,
        }

        impl GatedApprovalTrust {
            /// Holds the first write until the test releases it.
            fn pass_gate(&self) {
                if let Some((entered, release)) = self.gate.lock().unwrap().take() {
                    let _ = entered.send(());
                    release
                        .recv_timeout(Duration::from_secs(2))
                        .expect("the test releases the entered write");
                }
            }
        }

        impl HostTrust for GatedApprovalTrust {
            fn current(&self) -> crate::ports::HostTrustSnapshot {
                self.trust.current()
            }

            fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>) {
                self.trust.on_change(wake);
            }

            fn write_page(&self, write: crate::ports::PageWrite) -> Result<(), TrustWriteError> {
                self.trust.write_page(write)
            }

            fn record_all(
                &self,
                approvals: Vec<crate::model::ManifestApproval>,
            ) -> Result<(), TrustWriteError> {
                self.pass_gate();
                self.trust.record_all(approvals)
            }

            fn record_popup(
                &self,
                approval: crate::model::PopupApproval,
            ) -> Result<(), TrustWriteError> {
                self.pass_gate();
                self.trust.record_popup(approval)
            }

            fn record_values(
                &self,
                approvals: Vec<crate::model::ValueApproval>,
            ) -> Result<(), TrustWriteError> {
                self.trust.record_values(approvals)
            }

            fn forget_value(
                &self,
                approval: &crate::model::ValueApproval,
            ) -> Result<(), TrustWriteError> {
                self.trust.forget_value(approval)
            }
        }

        #[test]
        fn detail_writer_approval_checks_exposure_not_trust_wake_order() {
            use crate::testing::ANSWER_WAIT;

            #[derive(Debug)]
            enum Refresh {
                Repeated,
                Unrelated,
                SourceRevoked,
            }

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                for refresh in [Refresh::Repeated, Refresh::Unrelated, Refresh::SourceRevoked] {
                    let (mut rig, owner, mut writer) = detail_writer_watch(None).await;
                    let list = rig
                        .server
                        .scheduler
                        .execution_manifest(&rig.space, "issues")
                        .unwrap();
                    let space = rig.space.0.clone();
                    let approve = |request, panel: String, manifest_hash: String| {
                        ConnEvent::Message(owner, ClientMessage::ApprovePanel(ApprovePanel {
                            request: RequestId(request), space: space.clone(), panel, manifest_hash,
                        }))
                    };
                    rig.server.handle_event(approve(2, "issues".to_owned(), list.hash));
                    let done = tokio::time::timeout(ANSWER_WAIT, rig.server.approvals.recv())
                        .await.unwrap().unwrap();
                    assert_eq!(done.result, Some(Ok(())));
                    // Completion installs the source approval before its queued trust wake.
                    rig.server.approval_done(done);
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    let (result, batch) = offer_detail_source(&mut rig, owner, &mut writer, false);
                    assert!(batch.iter().any(|message| matches!(
                        message, DaemonMessage::PanelApproved(reply) if reply.request == RequestId(2)
                    )));
                    writer_row(&mut rig, owner, 3, result, 0);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 3).0, DetailOutcome::Opened);
                    let view = &rig.server.conns[&owner].detail.active.as_ref().unwrap().sent.views[0];
                    let panel = view.panel.clone();
                    let hash = view.plugin.manifest_hash.clone().unwrap();

                    if !matches!(refresh, Refresh::Repeated) {
                        assert_eq!(rig.server.trust_wake.try_recv(), Ok(()));
                        rig.server.reread_host_trust();
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                    }
                    let (entered, wait) = oneshot::channel();
                    let (release, held) = std::sync::mpsc::channel();
                    let blocker = tokio::task::spawn_blocking(move || {
                        let _ = entered.send(());
                        held.recv_timeout(ANSWER_WAIT).expect("release the worker");
                    });
                    tokio::time::timeout(ANSWER_WAIT, wait).await.unwrap().unwrap();
                    rig.server.handle_event(approve(4, panel.clone(), hash.clone()));
                    assert!(rig.server.conns[&owner].detail.approvals.contains_key(&RequestId(4)));
                    match refresh {
                        Refresh::Repeated => {}
                        Refresh::Unrelated => {
                            rig.trust.approve(&"abc0".repeat(16), &space, "unrelated", BTreeMap::new());
                        }
                        Refresh::SourceRevoked => {
                            let trust = rig.trust.current();
                            let installs = trust.file.plugins().iter().fold(
                                crate::model::TrustFile::empty(),
                                |file, install| file.with_install(install.clone()).unwrap(),
                            );
                            rig.trust.set(installs, trust.plugins.as_ref().clone());
                        }
                    }
                    assert_eq!(rig.server.trust_wake.try_recv(), Ok(()));
                    rig.server.reread_host_trust();
                    release.send(()).unwrap();
                    blocker.await.unwrap();

                    let done = tokio::time::timeout(ANSWER_WAIT, rig.server.approvals.recv())
                        .await.unwrap().unwrap();
                    let revoked = matches!(refresh, Refresh::SourceRevoked);
                    assert_eq!(
                        done.result, (!revoked).then_some(Ok(())),
                        "{refresh:?}: the worker must claim only a still-exposed approval"
                    );
                    rig.server.approval_done(done);
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    rig.server.flush(rig.server.clock.now());
                    let batch = writer.batch();
                    if revoked {
                        assert_writer_error(&batch, 4, ErrorCode::UnknownPanel);
                    } else {
                        assert!(batch.iter().any(|message| matches!(
                            message, DaemonMessage::PanelApproved(reply)
                            if reply.request == RequestId(4) && reply.panel == panel && reply.manifest_hash == hash
                        )), "{batch:?}");
                    }
                    assert_eq!(detail_recorded(&rig, &hash), !revoked);
                }
            });
        }

        #[test]
        fn detail_writer_approval_claim_fences_retirement() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                for after_entry in [false, true] {
                    let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                    writer_row(&mut rig, owner, 4, result, 0);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                    let view = &rig.server.conns[&owner].detail.active.as_ref().unwrap().sent.views[0];
                    let panel = view.panel.clone();
                    let hash = view.plugin.manifest_hash.clone().unwrap();
                    let (wait, entered) = oneshot::channel();
                    let mut entered = Some(entered);
                    let (release, held) = std::sync::mpsc::channel();
                    let before = if after_entry {
                        rig.server.host_trust = Arc::new(GatedApprovalTrust {
                            trust: Arc::clone(&rig.trust),
                            gate: Mutex::new(Some((wait, held))),
                        });
                        None
                    } else {
                        Some(tokio::task::spawn_blocking(move || {
                            let _ = wait.send(());
                            held.recv_timeout(Duration::from_secs(2)).expect("the test releases the worker");
                        }))
                    };
                    if before.is_some() {
                        tokio::time::timeout(Duration::from_secs(1), entered.take().unwrap()).await.unwrap().unwrap();
                    }
                    rig.server.handle_event(ConnEvent::Message(owner, ClientMessage::ApprovePanel(ApprovePanel {
                        request: RequestId(5), space: rig.space.0.clone(), panel, manifest_hash: hash.clone(),
                    })));
                    if after_entry {
                        tokio::time::timeout(Duration::from_secs(1), entered.take().unwrap()).await.unwrap().unwrap();
                    }
                    rig.server.handle_event(ConnEvent::Message(owner, ClientMessage::RetireDetailModal(RetireDetailModal {
                        space: rig.space.0.clone(), activation: RequestId(4),
                    })));
                    writer_barrier(&mut rig, owner, &mut writer, 6);
                    release.send(()).unwrap();
                    if let Some(before) = before {
                        before.await.unwrap();
                    }
                    let done = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                        .await.unwrap().unwrap();
                    rig.server.approval_done(done);
                    rig.server.flush(rig.server.clock.now());
                    assert!(writer.batch().iter().any(|message| matches!(
                        message, DaemonMessage::Error(error)
                        if error.request == Some(RequestId(5)) && error.code == ErrorCode::UnknownPanel
                    )));
                    assert_eq!(detail_recorded(&rig, &hash), after_entry);
                    assert!(rig.orders().iter().all(|order| !order.panel.starts_with(DETAIL_HANDLE_PREFIX)));
                }
            });
        }

        /// A private approval's write is claimed only on settled panel input (#372). A turn that
        /// changes nothing (the panel timer, an equal reread) lets it be written. A known change
        /// in the space (the source deleted or replaced, an unplaced panel turned into a
        /// conflicting setter), whether it came before the approval or after, holds the write
        /// until its read lands, even with the worker released and the read queued, and the
        /// landed input then decides. A read that fails leaves it held until a retry succeeds:
        /// a changed source then withdraws it, and an unrelated panel read back unchanged
        /// lets it be written. (A source that recovers from a failed read comes back under a
        /// new revision, which retires the modal on its own.)
        #[test]
        fn detail_writer_approval_survives_a_panel_turn_that_changes_nothing() {
            #[derive(Debug, Clone, Copy, PartialEq)]
            enum Case {
                Timer,
                SourceDeleted,
                SourceReplaced,
                UnplacedConflictingSetter,
                NotifiedThenDeleted,
                NotifiedThenEqual,
                HeldTooLong,
                FailedThenChanged,
                FailedThenEqual,
                NewFolderFailedThenSetter,
            }

            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                for case in [
                    Case::Timer,
                    Case::SourceDeleted,
                    Case::SourceReplaced,
                    Case::UnplacedConflictingSetter,
                    Case::NotifiedThenDeleted,
                    Case::NotifiedThenEqual,
                    Case::HeldTooLong,
                    Case::FailedThenChanged,
                    Case::FailedThenEqual,
                    Case::NewFolderFailedThenSetter,
                ] {
                    let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                    writer_row(&mut rig, owner, 4, result, 0);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                    let view = &rig.server.conns[&owner].detail.active.as_ref().unwrap().sent.views[0];
                    let panel = view.panel.clone();
                    let hash = view.plugin.manifest_hash.clone().unwrap();
                    let source = "panels/issues/panel.json";
                    let same_file = rig.store.read(&rig.space, source, 65_536).await.unwrap().unwrap();
                    let wrong = json!({"version":1,"plugin":"focus@1/wrong"}).to_string().into_bytes();
                    // Writes the file as someone else would and delivers its notification alone:
                    // the debounced read hasn't been queued.
                    let notify = |rig: &mut Rig| {
                        let path = match case {
                            Case::Timer => return,
                            Case::UnplacedConflictingSetter | Case::FailedThenEqual => "panels/shared/panel.json",
                            Case::NewFolderFailedThenSetter => "panels/fresh/panel.json",
                            _ => source,
                        };
                        match case {
                            Case::SourceDeleted | Case::NotifiedThenDeleted => rig.store.remove_outside(&rig.space, path),
                            Case::NotifiedThenEqual | Case::HeldTooLong | Case::FailedThenEqual => {
                                rig.store.write_outside(&rig.space, path, same_file.bytes.clone())
                            }
                            _ => rig.store.write_outside(&rig.space, path, wrong.clone()),
                        }
                        rig.server.file_changed(FileChange { space: rig.space.clone(), path: path.to_owned() });
                        // As the loop's settle and flush do after the wake.
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                        rig.server.reconcile_detail_modals();
                    };
                    let notified_first = matches!(case, Case::NotifiedThenDeleted | Case::NotifiedThenEqual);
                    if notified_first {
                        notify(&mut rig);
                    }
                    // Hold the one blocking thread, so a started worker can't claim yet.
                    let (wait, entered) = oneshot::channel();
                    let (release, held) = std::sync::mpsc::channel();
                    let blocker = tokio::task::spawn_blocking(move || {
                        let _ = wait.send(());
                        held.recv_timeout(crate::testing::ANSWER_WAIT).expect("the test releases the worker");
                    });
                    tokio::time::timeout(crate::testing::ANSWER_WAIT, entered).await.unwrap().unwrap();
                    rig.server.handle_event(ConnEvent::Message(owner, ClientMessage::ApprovePanel(ApprovePanel {
                        request: RequestId(5), space: rig.space.0.clone(), panel: panel.clone(),
                        manifest_hash: hash.clone(),
                    })));
                    assert!(
                        rig.server.conns[&owner].detail.approvals.contains_key(&RequestId(5)),
                        "{case:?}: {:?}",
                        rig.server.conns[&owner].panel_out.iter().map(|item| match item {
                            PanelOut::Answer(message) => format!("{message:?}"),
                            _ => "other".to_owned(),
                        }).collect::<Vec<_>>()
                    );
                    if case == Case::Timer {
                        // The scratch sweep runs every 50 ms in tests; an equal reread
                        // changes nothing either.
                        rig.server.panel_tick();
                        rig.read("issues", PanelRead::Found { bytes: same_file.bytes.clone(), hash: same_file.hash });
                    } else {
                        if !notified_first {
                            notify(&mut rig);
                        }
                        // The timer queues the read; its result is held back.
                        let due = rig.server.clock.now().saturating_add(Millis(TEST_TIMING.max_wait_ms + 1));
                        rig.server.panel_turn(|server| server.panels.tick(due, START_WALL_MS));
                    }
                    rig.server.release_selection_changes();
                    release.send(()).unwrap();
                    blocker.await.unwrap();

                    // A worker released before the read lands claims nothing.
                    let early = tokio::time::timeout(Duration::from_millis(300), rig.server.approvals.recv()).await;
                    if case == Case::Timer {
                        let done = early.unwrap().unwrap();
                        assert_eq!(done.result, Some(Ok(())), "{case:?}");
                        rig.server.approval_done(done);
                    } else {
                        if let Ok(Some(done)) = early {
                            assert_eq!(done.result, None, "{case:?}: a worker claimed before the read landed");
                            rig.server.approval_done(done);
                        }
                        assert!(!detail_recorded(&rig, &hash), "{case:?}");
                        let pending = &rig.server.conns[&owner].detail.approvals[&RequestId(5)];
                        assert!(!pending.worker, "{case:?}: held, not withdrawn or started");
                        if case == Case::HeldTooLong {
                            // A hold past its cap fails, even with input still unsettled.
                            let pending = rig.server.conns.get_mut(&owner).unwrap().detail.approvals.get_mut(&RequestId(5)).unwrap();
                            pending.hold_until = Millis(0);
                            rig.server.drive_detail_approvals();
                            assert!(rig.server.conns[&owner].detail.approvals.is_empty(), "{case:?}");
                        }
                        if matches!(
                            case,
                            Case::FailedThenChanged | Case::FailedThenEqual | Case::NewFolderFailedThenSetter
                        ) {
                            // The read meant to resolve the change fails: the last good source
                            // stays shown (or, for a new folder, nothing is), but the file is
                            // unknown, so the approval stays held.
                            let failing = match case {
                                Case::FailedThenEqual => "shared",
                                Case::NewFolderFailedThenSetter => "fresh",
                                _ => "issues",
                            };
                            rig.drain_panels_failing(failing).await;
                            rig.server.accept_selection_changes();
                            rig.server.release_selection_changes();
                            rig.server.drive_detail_approvals();
                            let pending = &rig.server.conns[&owner].detail.approvals[&RequestId(5)];
                            assert!(!pending.worker, "{case:?}: held after a failed read");
                            if case == Case::NewFolderFailedThenSetter {
                                // An unreadable new folder isn't retried on a timer; its next
                                // change is read.
                                notify(&mut rig);
                            }
                            // The retry is due.
                            let due = rig.server.clock.now().saturating_add(Millis(
                                TEST_TIMING.retry_ms + TEST_TIMING.max_wait_ms + 1,
                            ));
                            rig.server.panel_turn(|server| server.panels.tick(due, START_WALL_MS));
                        }
                        // Only now does the read land; the landed input decides.
                        rig.drain_panels().await;
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                        rig.server.drive_detail_approvals();
                        if matches!(case, Case::NotifiedThenEqual | Case::FailedThenEqual) {
                            let done = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                                .await.unwrap().unwrap();
                            assert_eq!(done.result, Some(Ok(())), "{case:?}");
                            rig.server.approval_done(done);
                        }
                    }
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    rig.server.flush(rig.server.clock.now());
                    let recorded = matches!(case, Case::Timer | Case::NotifiedThenEqual | Case::FailedThenEqual);
                    let batch = writer.batch();
                    if recorded {
                        assert!(batch.iter().any(|message| matches!(
                            message, DaemonMessage::PanelApproved(reply)
                            if reply.request == RequestId(5) && reply.panel == panel && reply.manifest_hash == hash
                        )), "{case:?}: {batch:?}");
                    } else {
                        assert!(batch.iter().any(|message| matches!(
                            message, DaemonMessage::Error(error) if error.request == Some(RequestId(5))
                        )), "{case:?}: {batch:?}");
                    }
                    assert!(rig.server.conns[&owner].detail.approvals.is_empty(), "{case:?}");
                    assert_eq!(detail_recorded(&rig, &hash), recorded, "{case:?}");
                }
            });
        }

        /// Approves request 5 for the open modal's View: (panel, hash).
        fn approve_view(rig: &mut Rig, owner: ConnectionId) -> (String, String) {
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.server.reconcile_detail_modals();
            let view = &rig.server.conns[&owner]
                .detail
                .active
                .as_ref()
                .unwrap()
                .sent
                .views[0];
            let (panel, hash) = (
                view.panel.clone(),
                view.plugin.manifest_hash.clone().unwrap(),
            );
            rig.server.handle_event(ConnEvent::Message(
                owner,
                ClientMessage::ApprovePanel(ApprovePanel {
                    request: RequestId(5),
                    space: rig.space.0.clone(),
                    panel: panel.clone(),
                    manifest_hash: hash.clone(),
                }),
            ));
            assert!(
                rig.server.conns[&owner]
                    .detail
                    .approvals
                    .contains_key(&RequestId(5)),
                "{:?}",
                rig.server.conns[&owner]
                    .panel_out
                    .iter()
                    .map(|item| match item {
                        PanelOut::Answer(message) => format!("{message:?}"),
                        _ => "other".to_owned(),
                    })
                    .collect::<Vec<_>>()
            );
            (panel, hash)
        }

        /// Occupies the one blocking thread until the returned sender is used.
        async fn hold_blocking_thread() -> (std::sync::mpsc::Sender<()>, tokio::task::JoinHandle<()>)
        {
            let (wait, entered) = oneshot::channel();
            let (release, held) = std::sync::mpsc::channel();
            let blocker = tokio::task::spawn_blocking(move || {
                let _ = wait.send(());
                held.recv_timeout(crate::testing::ANSWER_WAIT)
                    .expect("the test releases the worker");
            });
            tokio::time::timeout(crate::testing::ANSWER_WAIT, entered)
                .await
                .unwrap()
                .unwrap();
            (release, blocker)
        }

        /// Rewrites the source with its own bytes and delivers the notification, then queues
        /// its read as the panel timer does.
        async fn touch_source(rig: &mut Rig) {
            let source = "panels/issues/panel.json";
            let file = rig
                .store
                .read(&rig.space, source, 65_536)
                .await
                .unwrap()
                .unwrap();
            rig.store.write_outside(&rig.space, source, file.bytes);
            rig.server.file_changed(FileChange {
                space: rig.space.clone(),
                path: source.to_owned(),
            });
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            let due = rig
                .server
                .clock
                .now()
                .saturating_add(Millis(TEST_TIMING.max_wait_ms + 1));
            rig.server
                .panel_turn(|server| server.panels.tick(due, START_WALL_MS));
        }

        /// A held approval keeps the one deadline its admission set however often a change
        /// takes its worker back, and a worker's completion only ends the admission that
        /// started it, not a later one that reuses the request ID (#372).
        #[test]
        fn detail_writer_held_approval_keeps_its_deadline_and_its_own_completion() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                for reuse in [false, true] {
                    let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                    writer_row(&mut rig, owner, 4, result, 0);
                    rig.server.flush(rig.server.clock.now());
                    assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                    let (mut release, mut blocker) = hold_blocking_thread().await;
                    let (_, hash) = approve_view(&mut rig, owner);
                    let pending = |rig: &Rig| {
                        let pending = &rig.server.conns[&owner].detail.approvals[&RequestId(5)];
                        (pending.worker, pending.hold_until)
                    };
                    let (started, deadline) = pending(&rig);
                    assert!(started);
                    let rounds = if reuse { 1 } else { 3 };
                    for round in 0..rounds {
                        touch_source(&mut rig).await;
                        assert_eq!(pending(&rig), (false, deadline), "round {round}: taken back, same deadline");
                        if reuse {
                            break;
                        }
                        release.send(()).unwrap();
                        blocker.await.unwrap();
                        // The taken-back worker's completion ends nothing.
                        let stale = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                            .await.unwrap().unwrap();
                        assert_eq!(stale.result, None);
                        rig.server.approval_done(stale);
                        rig.drain_panels().await;
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                        (release, blocker) = hold_blocking_thread().await;
                        rig.server.drive_detail_approvals();
                        assert_eq!(pending(&rig), (true, deadline), "round {round}: started again");
                    }
                    if !reuse {
                        // The deadline set at admission passes.
                        touch_source(&mut rig).await;
                    }
                    rig.server.conns.get_mut(&owner).unwrap().detail.approvals.get_mut(&RequestId(5)).unwrap().hold_until = Millis(0);
                    rig.server.drive_detail_approvals();
                    assert!(rig.server.conns[&owner].detail.approvals.is_empty(), "withdrawn past its deadline");
                    rig.server.flush(rig.server.clock.now());
                    assert!(writer.batch().iter().any(|message| matches!(
                        message, DaemonMessage::Error(error) if error.request == Some(RequestId(5))
                    )));
                    release.send(()).unwrap();
                    blocker.await.unwrap();
                    rig.drain_panels().await;
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    if !reuse {
                        let stale = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                            .await.unwrap().unwrap();
                        assert_eq!(stale.result, None);
                        rig.server.approval_done(stale);
                        assert!(!detail_recorded(&rig, &hash));
                        continue;
                    }
                    // The peer reuses the request ID; the old worker's completion comes first.
                    approve_view(&mut rig, owner);
                    assert!(pending(&rig).0, "the new admission starts at once");
                    let stale = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                        .await.unwrap().unwrap();
                    assert_eq!(stale.result, None);
                    rig.server.approval_done(stale);
                    assert!(
                        rig.server.conns[&owner].detail.approvals.contains_key(&RequestId(5)),
                        "an old worker's completion doesn't end the new admission"
                    );
                    let done = tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                        .await.unwrap().unwrap();
                    assert_eq!(done.result, Some(Ok(())));
                    rig.server.approval_done(done);
                    rig.server.accept_selection_changes();
                    rig.server.release_selection_changes();
                    rig.server.flush(rig.server.clock.now());
                    let batch = writer.batch();
                    assert!(batch.iter().any(|message| matches!(
                        message, DaemonMessage::PanelApproved(reply) if reply.request == RequestId(5)
                    )), "{batch:?}");
                    assert!(batch.iter().all(|message| !matches!(
                        message, DaemonMessage::Error(error) if error.request == Some(RequestId(5))
                    )), "{batch:?}");
                    assert!(detail_recorded(&rig, &hash));
                }
            });
        }

        /// Held approvals that end in one settle pass can each queue an answer for the same
        /// owner; when the first overflows its panel replies and disconnects it, the rest are
        /// skipped, not looked up on a connection that is gone (#372).
        #[test]
        fn detail_writer_held_approvals_ending_together_survive_their_owner_disconnecting() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                writer_row(&mut rig, owner, 4, result, 0);
                rig.server.flush(rig.server.clock.now());
                assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                let view = &rig.server.conns[&owner]
                    .detail
                    .active
                    .as_ref()
                    .unwrap()
                    .sent
                    .views[0];
                let (panel, hash) = (
                    view.panel.clone(),
                    view.plugin.manifest_hash.clone().unwrap(),
                );
                // A known source change holds both approvals.
                touch_source(&mut rig).await;
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.server.reconcile_detail_modals();
                for request in [5, 6] {
                    rig.server.handle_event(ConnEvent::Message(
                        owner,
                        ClientMessage::ApprovePanel(ApprovePanel {
                            request: RequestId(request),
                            space: rig.space.0.clone(),
                            panel: panel.clone(),
                            manifest_hash: hash.clone(),
                        }),
                    ));
                }
                let state = rig.server.conns.get_mut(&owner).unwrap();
                assert_eq!(state.detail.approvals.len(), 2);
                assert!(state
                    .detail
                    .approvals
                    .values()
                    .all(|pending| !pending.worker));
                // The owner's panel replies are at their limit, and both holds expire.
                let limit = rig.server.options.watch_answer_limit;
                while panel_replies(state) < limit {
                    state.panel_out.push_back(PanelOut::Error(ErrorMessage {
                        code: ErrorCode::InvalidRequest,
                        message: "filler".to_owned(),
                        request: None,
                        attachment: None,
                    }));
                }
                for pending in state.detail.approvals.values_mut() {
                    pending.hold_until = Millis(0);
                }
                rig.server.drive_detail_approvals();
                assert!(
                    !rig.server.conns.contains_key(&owner),
                    "the overflow disconnected the owner"
                );
                assert!(!detail_recorded(&rig, &hash));
            });
        }

        /// A started write that no worker has claimed yet is taken back when panel I/O goes in
        /// flight, even unrelated I/O outside any panel turn, and a source change that arrives
        /// on the busy lane keeps it held until its read lands (#372).
        #[test]
        fn detail_writer_lane_work_takes_back_an_unclaimed_write() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                writer_row(&mut rig, owner, 4, result, 0);
                rig.server.flush(rig.server.clock.now());
                assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                let (release, blocker) = hold_blocking_thread().await;
                let (_, hash) = approve_view(&mut rig, owner);
                assert!(rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker);
                // Unrelated panel I/O (a scratch listing) goes in flight.
                let now = rig.server.clock.now();
                rig.server.panels.start(now);
                rig.server.settle_panels();
                assert!(!rig.server.panel_lane_idle());
                assert!(
                    !rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker,
                    "taken back when the lane went busy"
                );
                // The source changes while the lane is busy: the change is deferred.
                let source = "panels/issues/panel.json";
                rig.store.write_outside(
                    &rig.space,
                    source,
                    json!({"version":1,"plugin":"focus@1/wrong"})
                        .to_string()
                        .into_bytes(),
                );
                rig.server.file_changed(FileChange {
                    space: rig.space.clone(),
                    path: source.to_owned(),
                });
                assert!(!rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker);
                release.send(()).unwrap();
                blocker.await.unwrap();
                let stale =
                    tokio::time::timeout(crate::testing::ANSWER_WAIT, rig.server.approvals.recv())
                        .await
                        .unwrap()
                        .unwrap();
                assert_eq!(stale.result, None, "the taken-back worker claimed");
                rig.server.approval_done(stale);
                rig.drain_panels().await;
                let due = rig
                    .server
                    .clock
                    .now()
                    .saturating_add(Millis(TEST_TIMING.max_wait_ms + 1));
                rig.server
                    .panel_turn(|server| server.panels.tick(due, START_WALL_MS));
                rig.drain_panels().await;
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.server.drive_detail_approvals();
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                assert!(
                    batch.iter().any(|message| matches!(
                        message, DaemonMessage::Error(error) if error.request == Some(RequestId(5))
                    )),
                    "{batch:?}"
                );
                assert!(rig.server.conns[&owner].detail.approvals.is_empty());
                assert!(!detail_recorded(&rig, &hash));
            });
        }

        /// A held approval starts only after the panel answers of the turn that settled its
        /// input are applied: a reopened follower that resolves in that turn is placed first,
        /// pins the selection and retires the modal, so nothing is written (#372).
        #[test]
        fn detail_writer_held_approval_waits_for_a_reopened_follower() {
            let runtime = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            runtime.block_on(async {
                let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                // An unplaced copy of the association's target, closed, so it can be reopened.
                let follower = "panels/follower/panel.json";
                rig.store.write_quiet(
                    &rig.space,
                    follower,
                    json!({"version":1,"plugin":"focus@1/popup"})
                        .to_string()
                        .into_bytes(),
                );
                rig.read_outside_change(follower).await;
                let revision = rig
                    .server
                    .panels
                    .get(&rig.space, "follower")
                    .unwrap()
                    .0
                    .revision;
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::ClosePanel(ClosePanel {
                        request: RequestId(90),
                        space: rig.space.0.clone(),
                        panel: "follower".to_owned(),
                        revision,
                    }),
                ));
                rig.drain_panels().await;
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                writer_row(&mut rig, owner, 4, result, 0);
                rig.server.flush(rig.server.clock.now());
                assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);

                // The follower's reopen is in flight when the approval arrives.
                rig.server.handle_event(ConnEvent::Message(
                    owner,
                    ClientMessage::ReopenPanel(ReopenPanel {
                        request: RequestId(91),
                        space: rig.space.0.clone(),
                        panel: "follower".to_owned(),
                        tile: None,
                    }),
                ));
                rig.server.settle_panels();
                assert!(
                    !rig.server.panel_lane_idle(),
                    "the reopen's read is in flight"
                );
                let (_, hash) = approve_view(&mut rig, owner);
                assert!(
                    !rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker,
                    "held"
                );
                // The read lands; its turn leaves the store settled but the reopen unanswered.
                let running = rig.server.panel_running.take().unwrap();
                let outcome = tokio::time::timeout(crate::testing::ANSWER_WAIT, running)
                    .await
                    .unwrap()
                    .unwrap();
                rig.server.apply_lane_outcome(outcome);
                assert!(
                    !rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker,
                    "not started mid-turn"
                );
                // The answer places the follower; only then is the held approval decided.
                rig.drain_panels().await;
                assert!(rig
                    .server
                    .layouts
                    .is_placed(&rig.space, &PanelId::new("follower").unwrap()));
                assert!(!rig.server.conns[&owner].detail.approvals[&RequestId(5)].worker);
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.server.drive_detail_approvals();
                let late =
                    tokio::time::timeout(Duration::from_millis(300), rig.server.approvals.recv())
                        .await;
                if let Ok(Some(done)) = late {
                    assert_eq!(
                        done.result, None,
                        "a worker claimed before the follower was placed"
                    );
                    rig.server.approval_done(done);
                }
                rig.server.flush(rig.server.clock.now());
                let batch = writer.batch();
                assert!(batch.iter().any(|message| matches!(
                    message, DaemonMessage::PanelReopened(reply) if reply.request == RequestId(91)
                )), "{batch:?}");
                assert!(
                    batch.iter().any(|message| matches!(
                        message, DaemonMessage::Error(error) if error.request == Some(RequestId(5))
                    )),
                    "{batch:?}"
                );
                assert!(rig.server.conns[&owner].detail.approvals.is_empty());
                assert!(!detail_recorded(&rig, &hash));
            });
        }

        #[test]
        fn detail_writer_setting_save_fences_approval_claim() {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .max_blocking_threads(1)
                .build()
                .unwrap()
                .block_on(async {
                    for after_entry in [false, true] {
                        let (mut rig, owner, mut writer, result) = detail_writer_draw().await;
                        let space = rig.space.0.clone();
                        writer_row(&mut rig, owner, 4, result, 0);
                        rig.server.flush(rig.server.clock.now());
                        assert_eq!(writer_receipt(&writer.batch(), 4).0, DetailOutcome::Opened);
                        let view = &rig.server.conns[&owner]
                            .detail
                            .active
                            .as_ref()
                            .unwrap()
                            .sent
                            .views[0];
                        let panel = view.panel.clone();
                        let hash = view.plugin.manifest_hash.clone().unwrap();

                        rig.server.handle_event(ConnEvent::Message(
                            owner,
                            ClientMessage::SaveSetting(combine_protocol::SaveSetting {
                                request: RequestId(5),
                                space: space.clone(),
                                key: "focus.mode".to_owned(),
                                value: combine_protocol::ScalarValue::String("after".to_owned()),
                                expected: None,
                            }),
                        ));
                        let saved = tokio::time::timeout(
                            crate::testing::ANSWER_WAIT,
                            rig.server.layout_running.take().unwrap(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                        assert!(matches!(
                            saved,
                            LayoutOutcome::SettingSaved { outcome: Ok(_), .. }
                        ));

                        let (entered, wait) = oneshot::channel();
                        let mut wait = Some(wait);
                        let (release, held) = std::sync::mpsc::channel();
                        let blocker = if after_entry {
                            rig.server.host_trust = Arc::new(GatedApprovalTrust {
                                trust: Arc::clone(&rig.trust),
                                gate: Mutex::new(Some((entered, held))),
                            });
                            None
                        } else {
                            Some(tokio::task::spawn_blocking(move || {
                                let _ = entered.send(());
                                held.recv_timeout(Duration::from_secs(2))
                                    .expect("release the worker");
                            }))
                        };
                        if blocker.is_some() {
                            tokio::time::timeout(Duration::from_secs(1), wait.take().unwrap())
                                .await
                                .unwrap()
                                .unwrap();
                        }
                        rig.server.handle_event(ConnEvent::Message(
                            owner,
                            ClientMessage::ApprovePanel(ApprovePanel {
                                request: RequestId(6),
                                space: space.clone(),
                                panel: panel.clone(),
                                manifest_hash: hash.clone(),
                            }),
                        ));
                        if after_entry {
                            tokio::time::timeout(Duration::from_secs(1), wait.take().unwrap())
                                .await
                                .unwrap()
                                .unwrap();
                        }

                        rig.server.apply_layout_outcome(saved);
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                        writer_barrier(&mut rig, owner, &mut writer, 7);
                        let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                        assert_eq!(active.selection.request, RequestId(4));
                        assert_eq!(active.sent.views[0].panel, panel);
                        let current = &active.sent.views[0].plugin;
                        assert_ne!(current.manifest_hash.as_deref(), Some(hash.as_str()));
                        assert!(current.announcement.is_none());

                        release.send(()).unwrap();
                        if let Some(blocker) = blocker {
                            blocker.await.unwrap();
                        }
                        let done = tokio::time::timeout(
                            crate::testing::ANSWER_WAIT,
                            rig.server.approvals.recv(),
                        )
                        .await
                        .unwrap()
                        .unwrap();
                        rig.server.approval_done(done);
                        rig.server.flush(rig.server.clock.now());
                        assert_writer_error(&writer.batch(), 6, ErrorCode::ManifestChanged);
                        assert_eq!(
                            detail_recorded(&rig, &hash),
                            after_entry,
                            "an obsolete write that has not entered must not land"
                        );
                        rig.server.reread_host_trust();
                        rig.server.accept_selection_changes();
                        rig.server.release_selection_changes();
                        rig.server.flush(rig.server.clock.now());
                        let active = rig.server.conns[&owner].detail.active.as_ref().unwrap();
                        assert_eq!(active.sent.views[0].state, PanelState::Untrusted);
                        assert!(active.sent.views[0].plugin.announcement.is_none());
                        assert!(rig
                            .orders()
                            .iter()
                            .all(|order| !order.panel.starts_with(DETAIL_HANDLE_PREFIX)));
                    }
                });
        }

        #[tokio::test]
        async fn a_new_panel_drops_the_hidden_thread_under_its_id() {
            for route in [CreateRoute::Mcp, CreateRoute::Picker] {
                let mut rig = Rig::new().await;
                let conn = rig.connect();
                rig.watch(conn, 1);
                rig.ready();
                // The daemon's next panel takes one of these IDs.
                let next = rig.server.driver.core().high_water();
                let left: Vec<String> = (next..next + 8).map(|n| format!("panel-{n}")).collect();
                for panel in &left {
                    rig.server.test_hide_thread(&rig.space, panel);
                }
                let id = rig.create(route, conn, "focus@1/log").unwrap();
                assert!(left.contains(&id), "{route:?}: {id} isn't in {left:?}");
                rig.server.pump_threads();
                assert!(!rig.server.test_has_thread(&rig.space, &id), "{route:?}");
            }
        }

        #[tokio::test]
        async fn both_create_guards_use_first_ready_and_the_winning_lock_not_empty_facts() {
            for route in [CreateRoute::Mcp, CreateRoute::Picker] {
                let mut rig = Rig::new().await;
                let conn = rig.connect();
                rig.watch(conn, 1);
                let now = rig.server.clock.now();
                rig.finish_initial_space_files();
                let loading = "the space's selection bindings are still loading; try again";
                rig.refuse_create(route, conn, loading);
                for plugin in ["focus@1/log", "combine@1/events"] {
                    assert!(
                        rig.create(route, conn, plugin).is_ok(),
                        "{route:?}: {plugin}"
                    );
                    rig.drain_panels().await;
                }
                if matches!(route, CreateRoute::Mcp) {
                    let (reply, _) = oneshot::channel();
                    let answer = rig.server.create_panel(
                        rig.space.clone(),
                        PanelCreate {
                            id: Some("static".to_owned()),
                            lifetime: Lifetime::Persistent,
                            body: PanelBody::Static(Renderer::Markdown),
                            title: None,
                            idempotency_key: None,
                            created_by: None,
                            placement: None,
                            content: "# Static".to_owned(),
                        },
                        false,
                        None,
                        reply,
                    );
                    assert!(matches!(answer, PanelAnswer::View(_, Ok(_))));
                    rig.drain_panels().await;
                }
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(rig.server.scheduler.selection_ready(&rig.space));
                let conflict =
                    "the space already has a kind that sets selected_issue with another schema";
                rig.refuse_create(route, conn, conflict);
                rig.server
                    .scheduler
                    .space_file_changed(&rig.space, SpaceFile::Settings);
                rig.refuse_create(route, conn, conflict);
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Settings,
                    read: Ok(None),
                });
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.server
                    .scheduler
                    .space_file_changed(&rig.space, SpaceFile::Lock);
                rig.server
                    .scheduler
                    .space_file_changed(&rig.space, SpaceFile::Lock);
                rig.refuse_create(route, conn, loading);
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Lock,
                    read: Ok(None),
                });
                rig.refuse_create(route, conn, loading);
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Lock,
                    read: Ok(None),
                });
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.refuse_create(route, conn, conflict);
                // Removing the sole setter and the reader ends the conflicting membership,
                // rather than treating a missing or superseded lock answer as empty facts.
                for panel in ["issues", "detail"] {
                    rig.server.begin_selection_changes();
                    rig.server.panels.close(&rig.space, panel, now).unwrap();
                    rig.server.accept_selection_changes();
                }
                rig.server.release_selection_changes();
                assert!(
                    rig.create(route, conn, "focus@1/wrong").is_ok(),
                    "{route:?}: winning retry"
                );
                rig.drain_panels().await;
            }
        }

        #[tokio::test]
        async fn actual_create_routes_preserve_earlier_id_and_parameter_refusals() {
            let mut rig = Rig::new().await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            let ids = rig.server.driver.core().high_water();
            let before = rig.server.panels.list(&rig.space).unwrap();
            for id in ["../invalid", "issues"] {
                let (reply, _) = oneshot::channel();
                let answer = rig.server.create_panel(
                    rig.space.clone(),
                    PanelCreate {
                        id: Some(id.to_owned()),
                        lifetime: Lifetime::Persistent,
                        body: PanelBody::Plugin(PluginPanelFile {
                            reference: PluginRef::parse("focus@1/wrong").unwrap(),
                            params: BTreeMap::new(),
                        }),
                        title: None,
                        idempotency_key: None,
                        created_by: Some(CreatedBy::Agent { slot: None }),
                        placement: None,
                        content: String::new(),
                    },
                    false,
                    None,
                    reply,
                );
                let PanelAnswer::View(_, Err(error)) = answer else {
                    panic!("the earlier ID refusal was lost")
                };
                if id == "issues" {
                    assert!(matches!(error, PanelApiError::IdTaken { .. }));
                } else {
                    assert!(matches!(error, PanelApiError::InvalidId { .. }));
                }
            }
            let error = rig
                .server
                .test_create_for_user(
                    conn,
                    rig.space.clone(),
                    PluginPanelFile {
                        reference: PluginRef::parse("focus@1/wrong").unwrap(),
                        params: BTreeMap::from([("extra".to_owned(), json!(true))]),
                    },
                )
                .unwrap_err();
            assert_eq!(error.0, ErrorCode::InvalidRequest);
            assert_eq!(error.1, "params has a value the panel type doesn't declare");
            assert_eq!(rig.server.driver.core().high_water(), ids);
            assert_eq!(rig.server.panels.list(&rig.space).unwrap(), before);
            assert!(rig.server.pending_creates.is_empty());
        }

        async fn create_guard_retains_the_sole_member(route: CreateRoute, failed: bool) {
            let mut rig = Rig::new().await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            let now = rig.server.clock.now();
            rig.server.begin_selection_changes();
            rig.server.panels.close(&rig.space, "detail", now).unwrap();
            rig.server.accept_selection_changes();
            rig.drain_panels().await;
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert!(rig
                .server
                .panels
                .selection_inventory(&rig.space)
                .unwrap()
                .all(|member| member.id != "detail"));

            rig.server.apply_deferred(Deferred::Change(
                rig.space.clone(),
                "panels/issues/panel.json".to_owned(),
            ));
            if failed {
                rig.server.begin_selection_changes();
                rig.server
                    .panels
                    .tick(now.saturating_add(Millis(100)), START_WALL_MS);
                rig.server.accept_selection_changes();
                let effects = rig.server.panels.take_effects();
                assert!(effects
                    .iter()
                    .any(|effect| matches!(effect, PanelEffect::Read { .. })));
                rig.read(
                    "issues",
                    PanelRead::from(Err(StoreError::Unavailable("offline".to_owned()))),
                );
            }
            let conflict =
                "the space already has a kind that sets selected_issue with another schema";
            rig.refuse_create(route, conn, conflict);

            rig.server.begin_selection_changes();
            rig.server.panels.close(&rig.space, "issues", now).unwrap();
            rig.server.accept_selection_changes();
            rig.drain_panels().await;
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert!(
                rig.create(route, conn, "focus@1/wrong").is_ok(),
                "{route:?}: ending the sole retained membership admits the candidate"
            );
            rig.drain_panels().await;
        }

        #[tokio::test]
        async fn mcp_create_guard_retains_the_sole_pending_member() {
            create_guard_retains_the_sole_member(CreateRoute::Mcp, false).await;
        }

        #[tokio::test]
        async fn picker_create_guard_retains_the_sole_pending_member() {
            create_guard_retains_the_sole_member(CreateRoute::Picker, false).await;
        }

        #[tokio::test]
        async fn mcp_create_guard_retains_the_sole_failed_member() {
            create_guard_retains_the_sole_member(CreateRoute::Mcp, true).await;
        }

        #[tokio::test]
        async fn picker_create_guard_retains_the_sole_failed_member() {
            create_guard_retains_the_sole_member(CreateRoute::Picker, true).await;
        }

        #[tokio::test]
        async fn both_create_guards_retain_provisionally_removed_member_slots() {
            let conflict =
                "the space already has a kind that sets selected_issue with another schema";
            for route in [CreateRoute::Mcp, CreateRoute::Picker] {
                let mut rig = Rig::new().await;
                rig.ready();
                let conn = rig.connect();
                rig.watch(conn, 1);
                let now = rig.server.clock.now();
                rig.server.begin_selection_changes();
                rig.server.panels.remove(&rig.space, "detail", now).unwrap();
                rig.server.accept_selection_changes();
                rig.refuse_create(route, conn, conflict);
                rig.server.begin_selection_changes();
                // Complete removal of the setter is a separate accepted boundary. The
                // hidden reader still contributes until its delete's terminal outcome.
                rig.server.panels.close(&rig.space, "issues", now).unwrap();
                rig.server.accept_selection_changes();
                rig.refuse_create(route, conn, conflict);
                rig.drain_panels().await;
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(
                    rig.create(route, conn, "focus@1/wrong").is_ok(),
                    "{route:?}: after actual membership end"
                );
                rig.drain_panels().await;
            }
        }

        #[tokio::test]
        async fn panels_mark_a_selection_change_stale_but_leave_interval_aging_to_the_app() {
            use combine_protocol::{ResultMark, SelectionReason};

            let mut rig = Rig::new().await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            rig.orders();
            rig.select(conn, "7", SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let first = rig.orders().pop().unwrap();
            assert_eq!(first.panel, "detail");
            rig.complete(&first);

            let published = rig.detail_announcement(conn, rig.server.clock.now());
            assert_eq!(published.mark, ResultMark::Current);
            assert!(published.fresh_publication);

            let due = rig.server.scheduler.next_deadline().unwrap();
            rig.server.scheduler.tick(due);
            let interval_run = rig.orders().pop().unwrap();
            assert_eq!(interval_run.panel, "detail");
            assert_eq!(interval_run.s2.selection, first.s2.selection);
            let interval = rig.detail_announcement(conn, due);
            assert_eq!(interval.result_id, published.result_id);
            assert_eq!(interval.target_generation, Some(interval_run.generation));
            assert_ne!(interval.target_generation, Some(interval.generation));
            assert!(!interval.fresh_publication);
            assert_eq!(interval.mark, ResultMark::Current);
            let status = rig
                .server
                .scheduler
                .client_view(&rig.space, "detail", conn, due);
            assert_eq!(
                status.status().unwrap().last_good.as_ref().unwrap().mark,
                crate::core::LastGoodMark::Stale,
                "MCP still reports the in-progress refresh as stale"
            );

            rig.select(conn, "8", SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let selected = rig.detail_announcement(conn, due);
            assert_eq!(selected.result_id, published.result_id);
            assert_ne!(selected.target_generation, interval.target_generation);
            assert_eq!(selected.mark, ResultMark::Stale);

            // Keep a permit available for the newly selected run, then publish it.
            rig.complete(&interval_run);
            let changed = rig.orders().pop().unwrap();
            assert_eq!(
                changed.s2.selection.as_ref().unwrap().state["selected_issue"]["id"],
                "8"
            );
            rig.complete(&changed);
            let refreshed = rig.detail_announcement(conn, due);
            assert_ne!(refreshed.result_id, published.result_id);
            assert_eq!(refreshed.mark, ResultMark::Current);
            assert!(refreshed.fresh_publication);
        }

        #[tokio::test]
        async fn panels_mark_a_canonically_changed_selection_stale() {
            use combine_protocol::{ResultMark, SelectionReason};

            let mut rig = Rig::with_issue_selection_schema(json!({"type":"number"})).await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            rig.orders();
            rig.select_issue_value(conn, "0.0".to_owned(), SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let first = rig.orders().pop().unwrap();
            assert_eq!(first.panel, "detail");
            rig.complete(&first);
            let published = rig.detail_announcement(conn, rig.server.clock.now());
            assert_eq!(published.mark, ResultMark::Current);

            rig.select_issue_value(conn, "0e0".to_owned(), SelectionReason::Gesture);
            rig.server.release_selection_changes();
            assert!(
                rig.orders().is_empty(),
                "equal canonical input needs no new run"
            );
            let unchanged = rig.detail_announcement(conn, rig.server.clock.now());
            assert_eq!(
                unchanged, published,
                "same canonical selection stays current"
            );

            rig.select_issue_value(conn, "-0.0".to_owned(), SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let next = rig.orders().pop().unwrap();
            assert_eq!(next.panel, "detail");
            let pending = rig.detail_announcement(conn, rig.server.clock.now());
            assert_eq!(pending.result_id, published.result_id);
            assert_eq!(pending.target_generation, Some(next.generation));
            assert_ne!(pending.target_generation, published.target_generation);
            assert_eq!(pending.mark, ResultMark::Stale);
        }

        #[tokio::test]
        async fn held_selected_completion_waits_for_winning_settings_and_keeps_selection_rank() {
            for changed in [false, true] {
                let mut rig = Rig::new().await;
                rig.ready();
                let conn = rig.connect();
                rig.watch(conn, 1);
                rig.approve();
                rig.orders();
                rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
                rig.server.release_selection_changes();
                let held = rig.orders().pop().unwrap();
                rig.server
                    .scheduler
                    .space_file_changed(&rig.space, SpaceFile::Settings);
                rig.complete(&held);
                rig.server
                    .scheduler
                    .space_file_changed(&rig.space, SpaceFile::Settings);
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Settings,
                    read: Err(StoreError::Unavailable("superseded failure".to_owned())),
                });
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(
                    rig.server.scheduler.client_announcements(
                        &rig.space,
                        conn,
                        rig.server.clock.now()
                    )["detail"]
                        .result
                        .is_none(),
                    "superseded settings cannot release a terminal reply"
                );
                if changed {
                    // An unrelated setting changes accepted settings bytes but neither the
                    // followed binding nor this panel's full effective input.
                    rig.store.write_outside(
                        &rig.space,
                        SpaceFile::Settings.path(),
                        br#"{"version":1,"settings":{"unrelated":"value"}}"#.to_vec(),
                    );
                }
                let read = rig
                    .store
                    .read(&rig.space, SpaceFile::Settings.path(), 1_048_576)
                    .await;
                rig.server.apply_layout_outcome(LayoutOutcome::SpaceFile {
                    space: rig.space.clone(),
                    file: SpaceFile::Settings,
                    read,
                });
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                let view = rig.server.scheduler.client_announcements(
                    &rig.space,
                    conn,
                    rig.server.clock.now(),
                );
                assert!(
                    view["detail"].result.is_some(),
                    "the winning settings answer releases exact unchanged input"
                );
                assert!(rig.orders().is_empty());
                rig.select(conn, "8", combine_protocol::SelectionReason::Restore);
                assert!(matches!(rig.server.conns[&conn].selection_out.back(),
                    Some(DaemonMessage::SelectionSet(reply)) if matches!(&reply.outcome,
                        combine_protocol::SelectionSetOutcome::Ignored { value } if
                            serde_json::from_str::<Value>(value.as_str()).unwrap()["id"] == "7")));
                assert_eq!(
                    rig.server.conns[&conn]
                        .selection_out
                        .iter()
                        .filter(|m| matches!(m, DaemonMessage::SelectionCleared(_)))
                        .count(),
                    0
                );
            }
        }

        // #289: the placement requirement outlives the park.
        #[tokio::test]
        async fn a_parked_agents_create_still_needs_a_placement() {
            let mut rig = Rig::new().await;
            rig.ready();
            let space = SpaceId("/elsewhere".to_owned());
            let (reply, mut answer) = oneshot::channel();
            rig.server.panel_call(PanelCall::Create {
                space: space.clone(),
                create: PanelCreate {
                    id: Some("quiet".to_owned()),
                    lifetime: Lifetime::Persistent,
                    body: PanelBody::Static(Renderer::Markdown),
                    title: None,
                    idempotency_key: None,
                    created_by: None,
                    placement: None,
                    content: "x".to_owned(),
                },
                needs_placement: true,
                creator: None,
                reply,
            });
            assert!(rig.server.parked_create.is_some());
            rig.drain_panels().await;
            let answer = answer.try_recv().unwrap();
            assert!(
                matches!(
                    answer,
                    Err(PanelApiError::InvalidField {
                        field: "placement",
                        ..
                    })
                ),
                "{answer:?}"
            );
        }

        #[tokio::test]
        async fn scratch_shadow_release_expiry_and_noop_inputs_do_not_clear_a_persistent_setter() {
            use crate::ports::{ScratchDir, ScratchListing};
            let mut rig = Rig::new().await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            rig.orders();
            rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let held = rig.orders().pop().unwrap();
            let revision = rig
                .server
                .panels
                .get(&rig.space, "issues")
                .unwrap()
                .0
                .revision;
            let shadow = ScratchDir {
                key: rig.space.sha256_hex(),
                panel: "issues".to_owned(),
            };
            rig.server.apply_lane_outcome(LaneOutcome::ScratchListed {
                listing: Ok(ScratchListing {
                    dirs: vec![shadow.clone()],
                    truncated: false,
                }),
            });
            rig.server.release_selection_changes();
            assert_eq!(
                rig.server.conns[&conn]
                    .selection_out
                    .iter()
                    .filter(|m| matches!(m, DaemonMessage::SelectionCleared(_)))
                    .count(),
                0,
                "a pending shadow does not end the persistent membership"
            );
            rig.server.apply_lane_outcome(LaneOutcome::Read {
                at: PanelFolder::Scratch(shadow),
                file: crate::core::SCRATCH_FILE,
                read: PanelRead::Missing,
            });
            rig.drain_panels().await;
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert_eq!(
                rig.server
                    .panels
                    .get(&rig.space, "issues")
                    .unwrap()
                    .0
                    .revision,
                revision,
                "releasing the pending shadow is not a new membership"
            );
            let (reply, _) = oneshot::channel();
            rig.server.panel_call(PanelCall::Create {
                space: rig.space.clone(),
                create: PanelCreate {
                    id: Some("temporary".to_owned()),
                    lifetime: Lifetime::Scratch,
                    body: PanelBody::Static(Renderer::Markdown),
                    title: None,
                    idempotency_key: None,
                    created_by: None,
                    placement: None,
                    content: "# Temporary".to_owned(),
                },
                needs_placement: false,
                creator: None,
                reply,
            });
            rig.drain_panels().await;
            rig.server.begin_selection_changes();
            rig.server.panels.tick(
                Millis(1_000),
                START_WALL_MS + crate::core::SCRATCH_TTL_MS + 1,
            );
            rig.server.accept_selection_changes();
            rig.drain_panels().await;
            assert_eq!(
                rig.server
                    .panels
                    .get(&rig.space, "temporary")
                    .unwrap()
                    .0
                    .state,
                PanelState::Removed
            );
            rig.server.apply_check(CheckDone {
                space: rig.space.clone(),
                panel: "issues".to_owned(),
                revision: revision + 1,
                result: Ok(DiagramVerdict::Validated),
            });
            rig.server.apply_deferred(Deferred::Change(
                rig.space.clone(),
                "panels/issues/panel.json".to_owned(),
            ));
            rig.server.begin_selection_changes();
            rig.server.panels.tick(
                rig.server.clock.now().saturating_add(Millis(100)),
                START_WALL_MS,
            );
            rig.server.accept_selection_changes();
            rig.drain_panels().await;
            rig.server.release_selection_changes();
            rig.complete(&held);
            assert!(rig.server.scheduler.client_announcements(
                &rig.space,
                conn,
                rig.server.clock.now()
            )["detail"]
                .result
                .is_some());
            assert_eq!(
                rig.server.conns[&conn]
                    .selection_out
                    .iter()
                    .filter(|m| matches!(m, DaemonMessage::SelectionCleared(_)))
                    .count(),
                0
            );
            rig.select(conn, "8", combine_protocol::SelectionReason::Restore);
            assert!(matches!(rig.server.conns[&conn].selection_out.back(),
                Some(DaemonMessage::SelectionSet(reply)) if matches!(&reply.outcome,
                    combine_protocol::SelectionSetOutcome::Ignored { value } if
                        serde_json::from_str::<Value>(value.as_str()).unwrap()["id"] == "7")));
            assert_eq!(
                rig.server
                    .bus
                    .read(&rig.space, None)
                    .events
                    .iter()
                    .filter(|event| event.topic == "issue.selected")
                    .count(),
                1
            );
        }

        fn rpc(text: &str) -> JsonRpcMessage {
            JsonRpcMessage::new(text.to_owned()).unwrap()
        }

        #[tokio::test]
        async fn transport_roles_activate_only_on_layout_and_mixed_mcp_cancellation_keeps_membership(
        ) {
            for mcp_first in [false, true] {
                let mut rig = Rig::new().await;
                rig.ready();
                rig.approve();
                rig.orders();
                let terminals = rig.connect();
                rig.server.handle_event(ConnEvent::Message(
                    terminals,
                    ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                        request: RequestId(1),
                    }),
                ));
                assert!(matches!(
                    rig.server.scheduler.client_view(
                        &rig.space,
                        "detail",
                        terminals,
                        rig.server.clock.now()
                    ),
                    crate::core::ClientView::Disconnected
                ));
                let conn = rig.connect();
                if !mcp_first {
                    rig.watch(conn, 2);
                    rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
                    rig.server.release_selection_changes();
                }
                rig.server.handle_event(ConnEvent::Message(
                    conn,
                    ClientMessage::McpOpen(McpOpen {
                        request: RequestId(3),
                        caller: combine_protocol::McpCaller {
                            terminal_id: None,
                            terminal_socket: None,
                            cwd: Some(rig.space.0.clone()),
                            agent_socket: None,
                            agent_program: None,
                        },
                    }),
                ));
                assert!(rig.server.conns[&conn].mcp.is_some());
                if mcp_first {
                    assert!(
                        matches!(
                            rig.server.scheduler.client_view(
                                &rig.space,
                                "detail",
                                conn,
                                rig.server.clock.now()
                            ),
                            crate::core::ClientView::Disconnected
                        ),
                        "MCP-only admission cannot activate an app"
                    );
                    rig.watch(conn, 2);
                    rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
                }
                rig.server.release_selection_changes();
                let detail = rig.orders().pop().unwrap();
                let generation = detail.generation;
                let raw =
                    serde_json::value::RawValue::from_string(r#""events""#.to_owned()).unwrap();
                let key = CancelKey::of(&raw).unwrap();
                let (reply, answer) = oneshot::channel();
                rig.server.panel_call(PanelCall::OpenEventStream {
                    space: rig.space.clone(),
                    conn,
                    key: key.clone(),
                    id_text: raw.get().to_owned(),
                    spec: crate::core::EventStreamSpec {
                        filter: crate::core::EventFilter {
                            event_type: crate::core::EventType::AgentEvents {
                                patterns: vec!["agent/*".to_owned()],
                            },
                            own: None,
                        },
                        after: None,
                        max_age_ms: None,
                        heartbeat_ms: 300_000,
                    },
                    reply,
                });
                assert!(answer.await.unwrap().unwrap().is_ok());
                assert!(rig.server.event_streams.has_key(conn, &key));
                rig.server.mcp_message(conn, rpc(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"events"}}"#));
                assert!(!rig.server.event_streams.has_key(conn, &key));
                rig.server.mcp_message(
                    conn,
                    rpc(r#"{"jsonrpc":"2.0","id":"held","method":"tools/call","params":{"name":"run_loader","arguments":{"source":"export default function load() { return []; }","type":"combine/log@1"}}}"#),
                );
                tokio::time::timeout(Duration::from_secs(5), async {
                    while rig.engine.runs() == 0 {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .expect("the standalone MCP request must start");
                assert!(!rig.engine.run(0).scheduled);
                rig.server.mcp_message(conn, rpc(r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":"held"}}"#));
                assert!(rig.server.conns[&conn]
                    .mcp
                    .as_ref()
                    .unwrap()
                    .running_cancelled());
                rig.engine.finish(
                    0,
                    Ok(HeldLoaderEngine::returned(
                        r#"{"type":"combine/log@1","records":[]}"#,
                        START_WALL_MS + 1,
                    )),
                );
                tokio::time::timeout(Duration::from_secs(5), async {
                    while rig.server.conns[&conn]
                        .mcp
                        .as_ref()
                        .unwrap()
                        .running_cancelled()
                    {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                })
                .await
                .expect("the cancelled request must finish without ending the channel");
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(!matches!(
                    rig.server.scheduler.client_view(
                        &rig.space,
                        "detail",
                        conn,
                        rig.server.clock.now()
                    ),
                    crate::core::ClientView::Disconnected
                ));
                rig.complete(&detail);
                let view = rig.server.scheduler.client_announcements(
                    &rig.space,
                    conn,
                    rig.server.clock.now(),
                );
                assert_eq!(
                    view["detail"].result.as_ref().unwrap().generation,
                    generation
                );
                rig.select(conn, "8", combine_protocol::SelectionReason::Restore);
                assert!(matches!(rig.server.conns[&conn].selection_out.back(),
                    Some(DaemonMessage::SelectionSet(reply)) if matches!(&reply.outcome,
                        combine_protocol::SelectionSetOutcome::Ignored { value } if
                            serde_json::from_str::<Value>(value.as_str()).unwrap()["id"] == "7")));
                assert!(
                    rig.orders().is_empty(),
                    "MCP admission and cancellation cannot change the app target"
                );
            }
        }

        async fn refresh_draw() -> (Rig, ConnectionId, RequestPanelRefresh) {
            offer_first_draw(Rig::new().await)
        }

        fn offer_first_draw(mut rig: Rig) -> (Rig, ConnectionId, RequestPanelRefresh) {
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            for order in rig.orders() {
                rig.complete(&order);
            }
            capture_offer(&mut rig, conn, RequestId(1));
            let refresh = RequestPanelRefresh {
                request: RequestId(2),
                space: rig.space.0.clone(),
                panel: "issues".to_owned(),
                result_id: Some(rig.server.conns[&conn].result_offers["issues"].result_id),
                revision: None,
                target_generation: None,
                provenance: PanelRefreshProvenance::Gesture,
            };
            (rig, conn, refresh)
        }

        fn capture_offer(rig: &mut Rig, conn: ConnectionId, request: RequestId) {
            let now = rig.server.clock.now();
            panels_for(
                PanelReadWorld {
                    panels: &rig.server.panels,
                    scheduler: &rig.server.scheduler,
                    settings: None,
                    pages: &WebPages::default(),
                    now,
                },
                &mut BTreeMap::new(),
                &mut Vec::new(),
                conn,
                rig.server.conns.get_mut(&conn).unwrap(),
                &rig.space,
                Some(request),
            );
        }

        #[tokio::test]
        async fn e4_emit_wire_shared_offer_generation_survives_a_same_input_refresh_attempt() {
            let definition = RecordTypeRegistry::shipped().unwrap();
            let schema = definition.schema(RecordType::Issue).json()["properties"]["ref"].clone();
            let (mut rig, conn, refresh) =
                offer_first_draw(Rig::with_issue_view(schema, true).await);
            let state = rig.server.conns.get_mut(&conn).unwrap();
            state.watch_unanswered = None;
            let offered = state.result_offers["issues"].target_generation;
            let now = rig.server.clock.now();
            rig.server.request_panel_refresh(conn, refresh.clone(), now);
            assert!(
                matches!(rig.server.conns.get_mut(&conn).unwrap().panel_out.pop_front(),
                Some(PanelOut::Answer(DaemonMessage::PanelRefreshRequested(reply)))
                    if reply.outcome == PanelRefreshRequestedOutcome::Admitted)
            );
            let order = rig
                .orders()
                .pop()
                .expect("a new attempt is dispatched without a new result");
            assert!(order.generation > offered);
            let emit = EmitEvent {
                request: RequestId(60),
                space: refresh.space,
                panel: refresh.panel,
                result_id: refresh.result_id.unwrap(),
                target_generation: None,
                topic: "plugin/focus/chosen".to_owned(),
                payload: combine_protocol::EventPayload::new("{}").unwrap(),
            };
            let head = rig.server.bus.head(&rig.space).unwrap();
            for (offset, generation) in [None, Some(offered)].into_iter().enumerate() {
                let request = RequestId(60 + offset as u64);
                let intent = EmitEvent {
                    request,
                    target_generation: generation,
                    ..emit.clone()
                };
                assert!(matches!(rig.emit(conn, intent, now),
                    PanelOut::Answer(DaemonMessage::EventEmitted(reply))
                        if reply.request == request && reply.cursor.seq == head.seq + 1 + offset as u64));
            }
            assert!(matches!(rig.emit(conn, EmitEvent {
                request: RequestId(62), target_generation: Some(order.generation), ..emit
            }, now), PanelOut::Error(error) if error.request == Some(RequestId(62)) && error.code == ErrorCode::ResultGone));
            assert_eq!(rig.server.bus.head(&rig.space).unwrap().seq, head.seq + 2);
        }

        #[tokio::test]
        async fn e4_emit_wire_dependent_offer_still_needs_its_live_generation() {
            let definition = RecordTypeRegistry::shipped().unwrap();
            let schema = definition.schema(RecordType::Issue).json()["properties"]["ref"].clone();
            let (mut rig, conn, _) = offer_first_draw(Rig::with_issue_view(schema, true).await);
            rig.server.conns.get_mut(&conn).unwrap().watch_unanswered = None;
            rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            let order = rig
                .orders()
                .pop()
                .expect("selection queues the dependent loader");
            assert_eq!(order.panel, "detail");
            rig.complete(&order);
            capture_offer(&mut rig, conn, RequestId(1));
            let offer = &rig.server.conns[&conn].result_offers["detail"];
            let now = rig.server.clock.now();
            let emit = EmitEvent {
                request: RequestId(64),
                space: rig.space.0.clone(),
                panel: "detail".to_owned(),
                result_id: offer.result_id,
                target_generation: Some(offer.target_generation),
                topic: "plugin/focus/chosen".to_owned(),
                payload: combine_protocol::EventPayload::new("{}").unwrap(),
            };
            assert!(matches!(rig.emit(conn, emit.clone(), now),
                PanelOut::Answer(DaemonMessage::EventEmitted(reply)) if reply.request == emit.request));
            let prior = rig.server.bus.head(&rig.space);
            rig.server.request_panel_refresh(
                conn,
                RequestPanelRefresh {
                    request: RequestId(65),
                    space: emit.space.clone(),
                    panel: emit.panel.clone(),
                    result_id: Some(emit.result_id),
                    revision: None,
                    target_generation: emit.target_generation,
                    provenance: PanelRefreshProvenance::Gesture,
                },
                now,
            );
            assert!(
                matches!(rig.server.conns.get_mut(&conn).unwrap().panel_out.pop_front(),
                Some(PanelOut::Answer(DaemonMessage::PanelRefreshRequested(reply)))
                    if reply.outcome == PanelRefreshRequestedOutcome::Admitted)
            );
            let refresh = rig.orders().pop().expect("a new dependent attempt is held");
            assert!(refresh.generation > order.generation);
            for generation in [None, emit.target_generation, Some(refresh.generation)] {
                let intent = EmitEvent {
                    request: RequestId(66),
                    target_generation: generation,
                    ..emit.clone()
                };
                assert!(matches!(rig.emit(conn, intent, now),
                    PanelOut::Error(error) if error.code == ErrorCode::ResultGone && error.request == Some(RequestId(66))));
            }
            assert_eq!(rig.server.bus.head(&rig.space), prior);
        }

        #[tokio::test]
        async fn e4_emit_wire_retires_debits_on_panel_removal_but_not_an_ordinary_write() {
            let definition = RecordTypeRegistry::shipped().unwrap();
            let schema = &definition.schema(RecordType::Issue).json()["properties"]["ref"];
            let path = "panels/issues/panel.json";
            let panel_file = json!({"version":1,"plugin":"focus@1/issues","title":"Renamed"});
            for removal in ["close", "mcp", "outside"] {
                let (mut rig, conn, first) =
                    offer_first_draw(Rig::with_issue_view(schema.clone(), true).await);
                rig.server.conns.get_mut(&conn).unwrap().watch_unanswered = None;
                let time = Millis(10_000);
                let mut intent = EmitEvent {
                    request: RequestId(70),
                    space: first.space,
                    panel: first.panel,
                    result_id: first.result_id.unwrap(),
                    target_generation: None,
                    topic: "plugin/focus/chosen".to_owned(),
                    payload: combine_protocol::EventPayload::new("{}").unwrap(),
                };
                for request in 70..80 {
                    intent.request = RequestId(request);
                    assert!(matches!(rig.emit(conn, intent.clone(), time),
                        PanelOut::Answer(DaemonMessage::EventEmitted(reply)) if reply.request == intent.request));
                }
                rig.store
                    .write_quiet(&rig.space, path, panel_file.to_string().into_bytes());
                rig.read_outside_change(path).await;
                for order in rig.orders() {
                    rig.complete(&order);
                }
                capture_offer(&mut rig, conn, RequestId(1));
                let updated = &rig.server.conns[&conn].result_offers["issues"];
                assert_ne!(
                    updated.result_id, intent.result_id,
                    "ordinary writes can replace the draw"
                );
                intent.result_id = updated.result_id;
                let revision = updated.revision;
                intent.request = RequestId(80);
                let last = rig.server.bus.head(&rig.space).unwrap();
                let PanelOut::Error(error) = rig.emit(conn, intent.clone(), time) else {
                    panic!("ordinary writes must not reset the budget");
                };
                assert_eq!(
                    error.message,
                    "the panel's View is emitting events too quickly"
                );
                assert_eq!(rig.server.bus.head(&rig.space), Some(last));

                match removal {
                    "close" => {
                        rig.server.handle_event(ConnEvent::Message(
                            conn,
                            ClientMessage::ClosePanel(ClosePanel {
                                request: RequestId(81),
                                space: rig.space.0.clone(),
                                panel: "issues".to_owned(),
                                revision,
                            }),
                        ));
                        rig.drain_panels().await;
                        let state = rig.server.conns.get_mut(&conn).unwrap();
                        assert!(matches!(
                            state.panel_out.pop_front(),
                            Some(PanelOut::Answer(DaemonMessage::PanelClosed(_)))
                        ));
                    }
                    "mcp" => {
                        let (reply, answer) = oneshot::channel();
                        rig.server.panel_call(PanelCall::Remove {
                            space: rig.space.clone(),
                            id: "issues".to_owned(),
                            reply,
                        });
                        rig.drain_panels().await;
                        let removed = answer.await.unwrap().unwrap();
                        assert_eq!(removed.state, PanelState::Removed);
                    }
                    "outside" => {
                        rig.store.remove_quiet(&rig.space, path);
                        rig.read_outside_change(path).await;
                    }
                    _ => unreachable!(),
                }
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                assert!(
                    !rig.server.conns[&conn].view_emits.contains_key("issues"),
                    "{removal} retires the old budget"
                );
                intent.request = RequestId(82);
                assert!(
                    matches!(rig.emit(conn, intent.clone(), time),
                    PanelOut::Error(error) if error.request == Some(RequestId(82))),
                    "{removal} revokes the old draw"
                );
                assert_eq!(rig.server.bus.head(&rig.space), Some(last));

                if removal == "close" {
                    rig.server.handle_event(ConnEvent::Message(
                        conn,
                        ClientMessage::ReopenPanel(ReopenPanel {
                            request: RequestId(83),
                            space: rig.space.0.clone(),
                            panel: "issues".to_owned(),
                            tile: None,
                        }),
                    ));
                    rig.drain_panels().await;
                    let state = rig.server.conns.get_mut(&conn).unwrap();
                    assert!(matches!(
                        state.panel_out.pop_front(),
                        Some(PanelOut::Answer(DaemonMessage::PanelReopened(_)))
                    ));
                } else {
                    rig.store
                        .write_quiet(&rig.space, path, panel_file.to_string().into_bytes());
                    rig.read_outside_change(path).await;
                }
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                for order in rig.orders() {
                    rig.complete(&order);
                }
                capture_offer(&mut rig, conn, RequestId(1));
                let reopened = rig.server.conns[&conn].result_offers["issues"].result_id;
                assert_ne!(reopened, intent.result_id);
                assert!(matches!(rig.emit(conn, intent.clone(), time),
                    PanelOut::Error(error) if error.code == ErrorCode::ResultGone));
                let prior = rig.server.bus.head(&rig.space).unwrap();
                assert!(
                    matches!(rig.emit(conn, EmitEvent {
                    request: RequestId(84), result_id: reopened, ..intent
                }, time), PanelOut::Answer(DaemonMessage::EventEmitted(reply))
                    if reply.request == RequestId(84) && reply.cursor.seq == prior.seq + 1),
                    "{removal}: a new offer under the same ID receives a fresh rate budget"
                );
            }
        }

        #[tokio::test]
        async fn e4_emit_wire_refuses_an_offered_tail_with_an_evicted_intermediate_page() {
            let definition = RecordTypeRegistry::shipped().unwrap();
            let schema = definition.schema(RecordType::Issue).json()["properties"]["ref"].clone();
            let mut rig = Rig::with_issue_view(schema, true).await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            let page = |next: Option<&str>| {
                json!({
                    "type":"combine/issue@1",
                    "records":[],
                    "page":{"next_cursor":next,"truncated":false}
                })
                .to_string()
            };
            for order in rig.orders() {
                if order.panel == "issues" {
                    rig.complete_text(&order, &page(Some("c2")));
                } else {
                    rig.complete(&order);
                }
            }
            rig.server.conns.get_mut(&conn).unwrap().watch_unanswered = None;
            for (cursor, next) in [("c2", Some("c3")), ("c3", None)] {
                rig.server.request_page(
                    conn,
                    RequestPage {
                        request: RequestId(2),
                        space: rig.space.0.clone(),
                        panel: "issues".to_owned(),
                        cursor: cursor.to_owned(),
                    },
                );
                let order = rig.orders().pop().expect("page request starts a run");
                assert_eq!(order.page.as_ref().unwrap().cursor.as_deref(), Some(cursor));
                rig.complete_text(&order, &page(next));
            }
            capture_offer(&mut rig, conn, RequestId(1));
            let offer = &rig.server.conns[&conn].result_offers["issues"];
            assert_eq!(offer.later_pages.len(), 2);
            let retained =
                rig.server
                    .scheduler
                    .kept_pages(&rig.space, "issues", Audience::Client(conn));
            assert!(
                retained[0].result.is_none(),
                "the first later page was evicted"
            );
            assert!(
                retained[1].result.is_some(),
                "the offered tail itself is retained"
            );
            let before = rig.server.bus.head(&rig.space);
            let now = rig.server.clock.now();
            rig.server.emit_from_view(
                conn,
                EmitEvent {
                    request: RequestId(3),
                    space: rig.space.0.clone(),
                    panel: "issues".to_owned(),
                    result_id: offer.later_pages[1],
                    target_generation: None,
                    topic: "plugin/focus/chosen".to_owned(),
                    payload: combine_protocol::EventPayload::new("{}").unwrap(),
                },
                now,
            );
            assert!(matches!(rig.server.conns[&conn].panel_out.front(),
                Some(PanelOut::Error(error)) if error.code == ErrorCode::ResultGone
                    && error.request == Some(RequestId(3))));
            assert_eq!(rig.server.bus.head(&rig.space), before);
        }

        #[tokio::test]
        async fn e4_emit_wire_reserves_reply_capacity_and_keeps_the_rolling_budget_on_renewal() {
            let definition = RecordTypeRegistry::shipped().unwrap();
            let schema = definition.schema(RecordType::Issue).json()["properties"]["ref"].clone();
            let (mut rig, conn, draw) = offer_first_draw(Rig::with_issue_view(schema, true).await);
            let emit = EmitEvent {
                request: draw.request,
                space: draw.space,
                panel: draw.panel,
                result_id: draw.result_id.unwrap(),
                target_generation: None,
                topic: "plugin/focus/chosen".to_owned(),
                payload: combine_protocol::EventPayload::new("{}").unwrap(),
            };
            let now = rig.server.clock.now();
            let later = |ms| Millis(now.0 + ms);
            let before = rig.server.bus.head(&rig.space);
            let state = rig.server.conns.get_mut(&conn).unwrap();
            state.watch_unanswered = None;
            let limit = rig.server.options.watch_answer_limit;
            let prior = invalid_request(RequestId(42), "already queued".to_owned());
            state
                .panel_out
                .resize_with(limit, || PanelOut::Error(prior.clone()));
            rig.server.emit_from_view(conn, emit.clone(), now);
            let state = rig.server.conns.get_mut(&conn).unwrap();
            assert_eq!(state.panel_out.len(), limit);
            assert!(state
                .panel_out
                .iter()
                .all(|reply| matches!(reply, PanelOut::Error(error) if error == &prior)));
            state.panel_out.clear();
            state.closing = true;
            rig.server.emit_from_view(conn, emit.clone(), now);
            let state = rig.server.conns.get_mut(&conn).unwrap();
            assert!(state.closing && state.panel_out.is_empty() && state.view_emits.is_empty());
            assert_eq!(rig.server.bus.head(&rig.space), before);
            state.closing = false;

            let send = |server: &mut Server, request: EmitEvent, at| {
                server.emit_from_view(conn, request, at);
                server
                    .conns
                    .get_mut(&conn)
                    .unwrap()
                    .panel_out
                    .pop_front()
                    .expect("correlated reply")
            };
            let schema_invalid = EmitEvent {
                payload: combine_protocol::EventPayload::new(r#"{"id":7}"#).unwrap(),
                ..emit.clone()
            };
            assert!(matches!(send(&mut rig.server, schema_invalid.clone(), now),
                PanelOut::Error(error) if error.message == "invalid event payload"));
            assert_eq!(
                rig.server.bus.head(&rig.space),
                before,
                "schema refusal only takes a debit"
            );
            for _ in 0..9 {
                assert!(matches!(
                    send(&mut rig.server, emit.clone(), now),
                    PanelOut::Answer(DaemonMessage::EventEmitted(_))
                ));
            }
            let last = rig.server.bus.head(&rig.space).unwrap();
            rig.watch(conn, 43);
            assert!(matches!(send(&mut rig.server, emit.clone(), later(900)),
                PanelOut::Error(error) if error.message == "the connection's watch is still loading"));
            rig.server.conns.get_mut(&conn).unwrap().watch_unanswered = None;
            capture_offer(&mut rig, conn, RequestId(43));
            let wrong_topic = EmitEvent {
                topic: "plugin/focus/unknown".to_owned(),
                ..emit.clone()
            };
            let wrong_shape = EmitEvent {
                payload: combine_protocol::EventPayload::new("[]").unwrap(),
                ..emit.clone()
            };
            for (intent, expected) in [
                (wrong_topic, "the panel's View can't emit that topic"),
                (wrong_shape, "invalid event payload"),
                (
                    schema_invalid,
                    "the panel's View is emitting events too quickly",
                ),
            ] {
                assert!(matches!(send(&mut rig.server, intent, later(999)),
                    PanelOut::Error(error) if error.request == Some(emit.request) && error.message == expected));
            }
            assert_eq!(rig.server.bus.head(&rig.space), Some(last));
            assert!(matches!(send(&mut rig.server, emit.clone(), later(1_000)),
                PanelOut::Answer(DaemonMessage::EventEmitted(reply)) if reply.cursor.seq == last.seq + 1));
            rig.server
                .scheduler
                .space_file_changed(&rig.space, SpaceFile::Settings);
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert!(matches!(send(&mut rig.server, emit, later(1_001)),
                PanelOut::Error(error) if error.code == ErrorCode::InvalidRequest));
            assert_eq!(rig.server.bus.head(&rig.space).unwrap().seq, last.seq + 1);
        }

        #[tokio::test]
        async fn view_refresh_sheds_full_or_closing_connections_before_dispatch() {
            let (mut rig, conn, refresh) = refresh_draw().await;
            let now = rig.server.clock.now();
            let state = rig.server.conns.get_mut(&conn).unwrap();
            state.watch_unanswered = None;
            let limit = rig.server.options.watch_answer_limit;
            let existing = invalid_request(RequestId(42), "already queued".to_owned());
            state
                .panel_out
                .resize_with(limit, || PanelOut::Error(existing.clone()));
            rig.server.request_panel_refresh(conn, refresh.clone(), now);
            let state = rig
                .server
                .conns
                .get_mut(&conn)
                .expect("full connection stays live");
            assert_eq!(state.panel_out.len(), limit);
            assert!(state
                .panel_out
                .iter()
                .all(|reply| matches!(reply, PanelOut::Error(error) if error == &existing)));
            assert!(!state.closing);
            state.panel_out.clear();
            state.closing = true;
            rig.server.request_panel_refresh(conn, refresh.clone(), now);
            let state = rig
                .server
                .conns
                .get_mut(&conn)
                .expect("closing state stays owned by its writer");
            assert!(state.panel_out.is_empty() && state.closing);
            assert!(state.page_asks.is_empty());
            state.closing = false;
            assert!(
                rig.orders().is_empty(),
                "neither request reached the scheduler"
            );

            rig.server.request_panel_refresh(conn, refresh, now);
            assert!(matches!(
                rig.server.conns[&conn].panel_out.front(),
                Some(PanelOut::Answer(DaemonMessage::PanelRefreshRequested(reply)))
                    if reply.outcome == PanelRefreshRequestedOutcome::Admitted
            ));
            assert_eq!(
                rig.orders().len(),
                1,
                "same offer admits once there is reply capacity"
            );
        }

        #[tokio::test]
        async fn view_refresh_refuses_pending_watch_and_dirty_inputs_without_reconciling() {
            let (mut rig, conn, refresh) = refresh_draw().await;
            let now = rig.server.clock.now();
            for blocked in ["watch", "store", "selection", "unsealed selection"] {
                if blocked == "store" {
                    rig.server.scheduler_dirty.insert(rig.space.clone());
                }
                if blocked == "selection" {
                    rig.server.scheduler.invalidate_selection(&rig.space);
                }
                if blocked == "unsealed selection" {
                    rig.server.accept_selection_changes();
                    assert!(!rig.server.scheduler.selection_dirty(&rig.space));
                    assert!(!rig.server.scheduler.selection_ready(&rig.space));
                }
                rig.server.handle_event(ConnEvent::Message(
                    conn,
                    ClientMessage::RequestPanelRefresh(refresh.clone()),
                ));
                let state = rig.server.conns.get_mut(&conn).unwrap();
                assert!(
                    matches!(
                        state.panel_out.pop_front(),
                        Some(PanelOut::Error(error)) if error.code == ErrorCode::InvalidRequest
                            && error.request == Some(refresh.request)
                    ),
                    "{blocked}"
                );
                assert!(state.panel_out.is_empty() && state.page_asks.is_empty());
                assert_eq!(
                    Some(state.result_offers["issues"].result_id),
                    refresh.result_id
                );
                match blocked {
                    "watch" => assert_eq!(state.watch_unanswered.take(), Some(RequestId(1))),
                    "store" => assert!(rig.server.scheduler_dirty.remove(&rig.space)),
                    "selection" => assert!(rig.server.scheduler.selection_dirty(&rig.space)),
                    "unsealed selection" => {
                        assert!(rig.server.accepted_selections.contains_key(&rig.space));
                        assert!(!rig.server.scheduler.selection_ready(&rig.space));
                    }
                    _ => unreachable!(),
                }
                assert!(rig.orders().is_empty(), "{blocked}");
            }
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            rig.server.request_panel_refresh(conn, refresh, now);
            assert_eq!(
                rig.orders().len(),
                1,
                "normal reconciliation makes the same draw eligible"
            );
        }

        #[tokio::test]
        async fn view_refresh_does_not_use_later_pages_or_an_offer_at_another_revision() {
            let (mut rig, conn, refresh) = refresh_draw().await;
            let now = rig.server.clock.now();
            let state = rig.server.conns.get_mut(&conn).unwrap();
            state.watch_unanswered = None;
            let later = refresh.result_id.unwrap() + 1;
            state
                .result_offers
                .get_mut("issues")
                .unwrap()
                .later_pages
                .push(later);
            rig.server.request_panel_refresh(
                conn,
                RequestPanelRefresh {
                    result_id: Some(later),
                    ..refresh.clone()
                },
                now,
            );
            let state = rig.server.conns.get_mut(&conn).unwrap();
            let offer = state.result_offers.get_mut("issues").unwrap();
            offer.revision += 1;
            rig.server.request_panel_refresh(conn, refresh, now);
            let state = &rig.server.conns[&conn];
            assert_eq!(state.panel_out.len(), 2);
            assert!(state.panel_out.iter().all(|item| matches!(
                item,
                PanelOut::Answer(DaemonMessage::PanelRefreshRequested(reply))
                    if reply.outcome == PanelRefreshRequestedOutcome::Ignored
            )));
            assert!(state.page_asks.is_empty());
            assert!(rig.orders().is_empty());
        }

        #[derive(Clone, Copy, Debug)]
        enum Retirement {
            PanelBackpressure,
            SelectionBackpressure,
            DriverDisconnect,
            McpEnded,
        }

        #[tokio::test]
        async fn forced_backpressure_driver_and_mcp_retirement_drop_only_dependent_work() {
            for retirement in [
                Retirement::PanelBackpressure,
                Retirement::SelectionBackpressure,
                Retirement::DriverDisconnect,
                Retirement::McpEnded,
            ] {
                let mut rig = Rig::new().await;
                rig.ready();
                let conn = rig.connect();
                rig.watch(conn, 1);
                rig.approve();
                let shared = rig
                    .orders()
                    .into_iter()
                    .find(|order| order.panel == "shared")
                    .unwrap();
                rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
                rig.server.release_selection_changes();
                let detail = rig.orders().pop().unwrap();
                let dependent_fence = fence_for(&mut rig.server.run_fences, detail.ticket);
                let shared_fence = fence_for(&mut rig.server.run_fences, shared.ticket);
                let error = ErrorMessage {
                    request: Some(RequestId(4)),
                    attachment: None,
                    code: ErrorCode::InvalidRequest,
                    message: "test refusal".to_owned(),
                };
                match retirement {
                    Retirement::PanelBackpressure => {
                        rig.server.options.watch_answer_limit = 0;
                        rig.server.queue_panel_out(conn, PanelOut::Error(error));
                    }
                    Retirement::SelectionBackpressure => {
                        rig.server.options.watch_answer_limit = 0;
                        rig.server
                            .queue_selection(conn, DaemonMessage::Error(error));
                    }
                    Retirement::DriverDisconnect => {
                        // The core control queue reports its own removal through Driver,
                        // rather than a socket Closed or an explicit server remove.
                        let limit = rig.server.driver.core().config().max_control_messages;
                        for _ in 0..=limit {
                            rig.server.driver.core_mut().client_message(
                                conn,
                                ClientMessage::SetSelection(combine_protocol::SetSelection {
                                    request: RequestId(4),
                                    space: rig.space.0.clone(),
                                    key: "selected_issue".to_owned(),
                                    value: combine_protocol::SelectionJson::new("null".to_owned())
                                        .unwrap(),
                                    reason: combine_protocol::SelectionReason::Gesture,
                                    expected: None,
                                    chosen_in: None,
                                }),
                                rig.server.clock.now(),
                            );
                        }
                        rig.server.settle().await.unwrap();
                    }
                    Retirement::McpEnded => {
                        rig.server.handle_event(ConnEvent::Message(
                            conn,
                            ClientMessage::McpOpen(McpOpen {
                                request: RequestId(4),
                                caller: combine_protocol::McpCaller {
                                    terminal_id: None,
                                    terminal_socket: None,
                                    cwd: Some(rig.space.0.clone()),
                                    agent_socket: None,
                                    agent_program: None,
                                },
                            }),
                        ));
                        assert!(rig.server.conns[&conn].mcp.is_some());
                        rig.server.handle_event(ConnEvent::McpEnded(conn));
                    }
                }
                assert!(!rig.server.conns.contains_key(&conn), "{retirement:?}");
                assert!(matches!(
                    rig.server.scheduler.client_view(
                        &rig.space,
                        "detail",
                        conn,
                        rig.server.clock.now()
                    ),
                    crate::core::ClientView::Disconnected
                ));
                rig.server.pump_scheduler();
                assert!(
                    dependent_fence.is_cancelled(),
                    "{retirement:?}: dependent work is fenced"
                );
                assert!(
                    !shared_fence.is_cancelled(),
                    "{retirement:?}: shared work is not withdrawn"
                );
                rig.server.accept_selection_changes();
                rig.server.release_selection_changes();
                rig.complete(&detail);
                rig.complete(&shared);
                assert!(
                    rig.server
                        .scheduler
                        .last_good(&rig.space, "shared")
                        .is_some(),
                    "{retirement:?}: retiring an app must preserve independent shared work"
                );
                rig.server.options.watch_answer_limit = ServeOptions::default().watch_answer_limit;
                let replacement = rig.connect();
                rig.watch(replacement, 5);
                let view = rig.server.scheduler.client_announcements(
                    &rig.space,
                    replacement,
                    rig.server.clock.now(),
                );
                assert!(view["detail"].selection_empty);
                assert!(
                    view["detail"].result.is_none(),
                    "{retirement:?}: no inherited result"
                );
                rig.select(replacement, "7", combine_protocol::SelectionReason::Restore);
                rig.server.release_selection_changes();
                let next = rig
                    .orders()
                    .into_iter()
                    .find(|order| order.panel == "detail")
                    .unwrap();
                assert_eq!(
                    next.s2.selection.as_ref().unwrap().last,
                    None,
                    "{retirement:?}: no inherited rank"
                );
                assert_ne!(next.ticket, detail.ticket);
                let events = rig.server.bus.read(&rig.space, None).events;
                assert_eq!(
                    events
                        .iter()
                        .filter(|event| event.topic == "issue.selected")
                        .count(),
                    1,
                    "{retirement:?}: retirement and restore emit no selected clear"
                );
            }
        }

        #[tokio::test]
        async fn a_deferred_close_check_and_reopen_accept_the_loss_before_recovery() {
            let mut rig = Rig::new().await;
            rig.ready();
            let conn = rig.connect();
            rig.watch(conn, 1);
            rig.approve();
            let shared = rig.orders();
            assert_eq!(shared.len(), 2);
            for order in shared {
                rig.complete(&order);
            }
            rig.select(conn, "7", combine_protocol::SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let old = rig.orders().pop().expect("the selected detail is admitted");
            assert_eq!(old.panel, "detail");
            rig.server.begin_selection_changes();
            rig.complete(&old);
            assert!(
                rig.server.scheduler.has_run_ticket(old.ticket),
                "the first terminal completion is held while the turn is dirty"
            );
            let revision = rig
                .server
                .panels
                .get(&rig.space, "issues")
                .unwrap()
                .0
                .revision;
            rig.server.panel_deferred.extend([
                Deferred::Client(ClientPanelCall {
                    conn,
                    request: RequestId(2),
                    space: rig.space.clone(),
                    panel: "issues".to_owned(),
                    kind: ClientPanelKind::Close { revision },
                }),
                Deferred::Check(CheckDone {
                    space: rig.space.clone(),
                    panel: "issues".to_owned(),
                    revision: revision + 1,
                    result: Ok(DiagramVerdict::Validated),
                }),
                Deferred::Client(ClientPanelCall {
                    conn,
                    request: RequestId(3),
                    space: rig.space.clone(),
                    panel: "issues".to_owned(),
                    kind: ClientPanelKind::Reopen { tile: None },
                }),
            ]);
            // Drive this finite deferred/lane drain without releasing a receipt or consuming
            // its final dirty snapshot between the accepted loss and recovery.
            while let Some(item) = rig.server.panel_deferred.pop_front() {
                rig.server.apply_deferred(item);
            }
            rig.select(conn, "8", combine_protocol::SelectionReason::Gesture);
            assert!(matches!(rig.server.conns[&conn].selection_out.back(),
                Some(DaemonMessage::Error(error)) if error.code == ErrorCode::InvalidRequest));
            let recovery = rig
                .server
                .panel_running
                .take()
                .expect("reopen asks for a fresh read");
            let recovery = tokio::time::timeout(Duration::from_secs(5), recovery)
                .await
                .expect("reopen read deadline")
                .unwrap();
            rig.server.apply_lane_outcome(recovery);
            rig.server.settle_panels();
            let recovered = rig.server.panels.get(&rig.space, "issues").unwrap().0;
            assert!(
                recovered.revision > revision,
                "reopen admits a fresh revision"
            );
            assert_ne!(recovered.state, PanelState::Removed);
            let queue = &rig.server.conns[&conn].selection_out;
            assert_eq!(
                queue
                    .iter()
                    .filter(|m| matches!(m, DaemonMessage::SelectionCleared(_)))
                    .count(),
                1,
                "the accepted loss cannot be replaced by the final recovered inventory"
            );
            let effects = rig.server.scheduler.drain_effects();
            assert!(
                !rig.server.scheduler.has_run_ticket(old.ticket),
                "acceptance retires the held completion and its permit before release"
            );
            assert!(!effects
                .iter()
                .any(|e| matches!(e, SchedulerEffect::Run(order) if order.panel == "detail")));
            rig.server.accept_selection_changes();
            rig.server.release_selection_changes();
            assert!(
                rig.orders().iter().all(|order| order.panel != "detail"),
                "recovery cannot revive the lost value or old work"
            );
            let view =
                rig.server
                    .scheduler
                    .client_announcements(&rig.space, conn, rig.server.clock.now());
            assert!(view["detail"].selection_empty);
            assert!(view["detail"].result.is_none());
            rig.select(conn, "8", combine_protocol::SelectionReason::Gesture);
            rig.server.release_selection_changes();
            let final_order = rig.orders().pop().unwrap();
            assert_ne!(old.ticket, final_order.ticket);
            assert_eq!(
                final_order.s2.selection.as_ref().unwrap().state["selected_issue"]["id"],
                "8"
            );
            rig.complete(&old);
            assert!(
                rig.server
                    .scheduler
                    .client_announcements(&rig.space, conn, rig.server.clock.now())["detail"]
                    .result
                    .is_none(),
                "a duplicate losing completion stays retired"
            );
            rig.complete(&final_order);
            assert!(rig.server.scheduler.client_announcements(
                &rig.space,
                conn,
                rig.server.clock.now()
            )["detail"]
                .result
                .is_some());
            let selected: Vec<Value> = rig
                .server
                .bus
                .read(&rig.space, None)
                .events
                .into_iter()
                .filter(|event| event.topic == "issue.selected")
                .map(|event| serde_json::from_str(&event.payload).unwrap())
                .collect();
            assert_eq!(selected.len(), 3);
            assert_eq!(selected[0]["value"]["id"], "7");
            assert!(selected[1]["value"].is_null());
            assert_eq!(selected[2]["value"]["id"], "8");
            assert_eq!(
                rig.server.conns[&conn]
                    .selection_out
                    .iter()
                    .filter(|m| matches!(m, DaemonMessage::SelectionCleared(_)))
                    .count(),
                1
            );
        }
    }

    mod create_guard_tests {
        use super::*;
        use std::cell::Cell;

        use combine_protocol::CreatedBy;
        use serde_json::json;

        use crate::core::{
            IdSource, PanelTiming, SaveEnd, SaveReport, SaveTicket, MAX_PANELS, PANEL_FILE,
            PANEL_MAX_BYTES,
        };
        use crate::model::{PluginPanelFile, PluginRef};
        use crate::ports::{DirListing, EntryKind, ListedEntry, ScratchListing, StoreError};

        struct CountingIds(u64);

        impl IdSource for CountingIds {
            fn take_id(&mut self) -> u64 {
                self.0 += 1;
                self.0
            }
        }

        fn listing(names: Vec<String>) -> DirListing {
            DirListing {
                entries: names
                    .into_iter()
                    .map(|name| ListedEntry {
                        name,
                        kind: EntryKind::Directory,
                    })
                    .collect(),
                truncated: false,
            }
        }

        fn fixture() -> (PanelStore, SpaceId, CountingIds) {
            let space = SpaceId("/work/guard".to_owned());
            let mut panels = PanelStore::new(PanelTiming::default());
            panels.start(Millis(0));
            panels.add_space(&space, Millis(0));
            panels.apply_scratch_listing(
                Ok(ScratchListing {
                    dirs: Vec::new(),
                    truncated: false,
                }),
                Millis(0),
            );
            panels.apply_listing(&space, Ok(Some(listing(Vec::new()))), Millis(0));
            assert!(panels.list(&space).is_ok());
            panels.take_effects();
            panels.take_events_and_notes();
            (panels, space, CountingIds(100))
        }

        fn candidate() -> PanelCreate {
            PanelCreate {
                id: None,
                lifetime: Lifetime::Persistent,
                body: PanelBody::Plugin(PluginPanelFile {
                    reference: PluginRef::parse("focus@1/detail").unwrap(),
                    params: BTreeMap::new(),
                }),
                title: Some("Detail".to_owned()),
                idempotency_key: Some("detail".to_owned()),
                created_by: Some(CreatedBy::User),
                placement: Some("tile-1".to_owned()),
                content: String::new(),
            }
        }

        fn conflict() -> PanelApiError {
            PanelApiError::InvalidPluginField {
                field: "plugin",
                why: "the space already has a kind that sets selected_issue with another schema"
                    .to_owned(),
            }
        }

        fn save_ticket(effects: Vec<PanelEffect>) -> SaveTicket {
            effects
                .into_iter()
                .find_map(|effect| match effect {
                    PanelEffect::Save { ticket, .. } => Some(ticket),
                    _ => None,
                })
                .expect("the create must ask to save")
        }

        #[test]
        fn prospective_guard_follows_preliminary_checks_and_draws_no_ids_or_effects() {
            for case in ["invalid_id", "occupied_id", "limit", "oversize", "conflict"] {
                let (mut panels, space, mut ids) = fixture();
                let mut create = candidate();
                match case {
                    "invalid_id" => create.id = Some("../not-a-panel".to_owned()),
                    "occupied_id" => {
                        create.id = Some("occupied".to_owned());
                        panels.apply_listing(
                            &space,
                            Ok(Some(listing(vec!["occupied".to_owned()]))),
                            Millis(0),
                        );
                    }
                    "limit" => panels.apply_listing(
                        &space,
                        Ok(Some(listing(
                            (0..MAX_PANELS).map(|i| format!("p-{i}")).collect(),
                        ))),
                        Millis(0),
                    ),
                    "oversize" => {
                        let PanelBody::Plugin(file) = &mut create.body else {
                            unreachable!()
                        };
                        file.params.insert(
                            "value".to_owned(),
                            json!("x".repeat(PANEL_MAX_BYTES as usize)),
                        );
                    }
                    _ => {}
                }
                panels.take_effects();
                panels.take_events_and_notes();
                let before = panels.list(&space).unwrap();
                let members = panels.plugin_panels(&space);
                let called = Cell::new(0);
                let error = panels
                    .create_guarded(
                        &space,
                        create,
                        Millis(1),
                        1,
                        &mut ids,
                        || Ok(()),
                        |_| {
                            called.set(called.get() + 1);
                            Err(conflict())
                        },
                    )
                    .unwrap_err();
                match case {
                    "invalid_id" => assert!(matches!(error, PanelApiError::InvalidId { .. })),
                    "occupied_id" => assert_eq!(
                        error,
                        PanelApiError::IdTaken {
                            id: "occupied".to_owned()
                        }
                    ),
                    "limit" => assert_eq!(
                        error,
                        PanelApiError::PanelLimit {
                            count: MAX_PANELS,
                            limit: MAX_PANELS
                        }
                    ),
                    "oversize" => assert!(matches!(
                        error,
                        PanelApiError::InvalidPluginField {
                            field: "params",
                            ..
                        }
                    )),
                    _ => assert_eq!(error, conflict()),
                }
                assert_eq!(called.get(), usize::from(case == "conflict"), "{case}");
                assert_eq!(ids.0, 100, "{case}");
                assert_eq!(panels.list(&space).unwrap(), before, "{case}");
                assert_eq!(panels.plugin_panels(&space), members, "{case}");
                assert!(panels.take_effects().is_empty(), "{case}");
                let (events, notes) = panels.take_events_and_notes();
                assert!(events.is_empty() && notes.is_empty(), "{case}");
            }
        }

        #[test]
        fn prospective_guard_does_not_revalidate_live_idempotent_creates() {
            let (mut panels, space, mut ids) = fixture();
            let made = panels
                .create_guarded(
                    &space,
                    candidate(),
                    Millis(1),
                    1,
                    &mut ids,
                    || Ok(()),
                    |_| Ok(()),
                )
                .unwrap();
            assert!(made.created);
            let original = made.view;
            let save = save_ticket(panels.take_effects());
            panels.take_events_and_notes();
            let issued = ids.0;
            for failed in [false, true] {
                if failed {
                    panels.apply_saved(
                        save,
                        SaveReport {
                            written: Vec::new(),
                            end: SaveEnd::Failed {
                                file: PANEL_FILE,
                                error: StoreError::ReadOnly("denied".to_owned()),
                            },
                        },
                        Millis(3),
                    );
                    assert!(panels
                        .get(&space, &original.id)
                        .unwrap()
                        .0
                        .file_error
                        .is_some());
                    panels.take_effects();
                    panels.take_events_and_notes();
                }
                assert_eq!(
                    panels.create_landing(&space, &original.id, original.revision),
                    CreateLanding::Writing
                );
                let mut retry = candidate();
                retry.body = PanelBody::Plugin(PluginPanelFile {
                    reference: PluginRef::parse("focus@1/conflict").unwrap(),
                    params: BTreeMap::new(),
                });
                retry.placement = Some("other".to_owned());
                let retried = panels
                    .create_guarded(
                        &space,
                        retry,
                        Millis(4),
                        4,
                        &mut ids,
                        || Ok(()),
                        |_| panic!("a pending or failed live retry must not call the guard"),
                    )
                    .unwrap();
                assert!(!retried.created);
                assert_eq!(retried.view.id, original.id);
                assert_eq!(retried.view.revision, original.revision);
                assert_eq!(retried.view.file, original.file);
                assert_eq!(ids.0, issued);
                assert!(panels.take_effects().is_empty());
                let (events, notes) = panels.take_events_and_notes();
                assert!(events.is_empty() && notes.is_empty());
            }
            panels.tick(Millis(5_003), 5_003);
            let retry = save_ticket(panels.take_effects());
            panels.apply_saved(
                retry,
                SaveReport {
                    written: Vec::new(),
                    end: SaveEnd::Conflict { file: PANEL_FILE },
                },
                Millis(5_004),
            );
            assert_eq!(
                panels.create_landing(&space, &original.id, original.revision),
                CreateLanding::Lost
            );
            panels.take_effects();
            panels.take_events_and_notes();
            let before = panels.list(&space).unwrap();
            let called = Cell::new(false);
            let result = panels.create_guarded(
                &space,
                candidate(),
                Millis(5_005),
                5_005,
                &mut ids,
                || Ok(()),
                |_| {
                    called.set(true);
                    Err(conflict())
                },
            );
            assert_eq!(result.unwrap_err(), conflict());
            assert!(
                called.get(),
                "a record that gave way cannot win the live retry lookup"
            );
            assert_eq!(ids.0, issued);
            assert_eq!(panels.list(&space).unwrap(), before);
            assert!(panels.take_effects().is_empty());
            let (events, notes) = panels.take_events_and_notes();
            assert!(events.is_empty() && notes.is_empty());
        }
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn checked_publication_reservation_failure_preserves_the_draw_before_maintenance() {
        use crate::core::{Core, CoreConfig, PluginPanelEntry, SchedulerSettings};
        use crate::model::{PluginPanelFile, PluginRef, Scope};
        use crate::testing::{FakeBackend, FakeConfig, FixedHostTrust, ShortTempDir};

        let dir = ShortTempDir::new();
        let path = dir.path().join("ids.json");
        let (mut ids, _) = IdReservation::start(&path).unwrap();
        let ceiling = ids.reserved_through();
        let (backend, _) = FakeBackend::new(FakeConfig::default());
        let mut core = Core::new(
            CoreConfig {
                id_base: ceiling,
                ..CoreConfig::default()
            },
            backend.capabilities(),
        )
        .unwrap();
        core.take_id();
        assert_eq!(core.high_water(), ceiling);

        let trust = FixedHostTrust::new();
        trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"focus","release":"1.0.0","panels":{"issues":{"title":"Issues","produces":"combine/issue@1","loader":"l.js","paging":{"mode":"snapshot","key":"/ref"}}}}"#),
            ("l.js", "export default function load() { return []; }"),
        ]);
        let space = SpaceId("/work/reservation".to_owned());
        let mut scheduler =
            Scheduler::new_selection_aware(SchedulerSettings::production(), Default::default());
        scheduler.trust_changed(trust.current(), Millis(1), 1);
        scheduler.add_space(&space);
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            scheduler.apply_space_file(&space, file, Ok(None), Millis(1), 1);
        }
        scheduler.set_panels(
            &space,
            vec![PluginPanelEntry {
                id: "issues".to_owned(),
                revision: 7,
                file: PluginPanelFile {
                    reference: PluginRef::parse("focus@1/issues").unwrap(),
                    params: BTreeMap::new(),
                },
                created_by: None,
            }],
            Millis(1),
            1,
        );
        let manifest = scheduler.statuses(&space, Millis(1))[0]
            .trust
            .as_ref()
            .unwrap()
            .manifest_hash
            .clone();
        trust.approve(&manifest, &space.0, "issues", BTreeMap::new());
        scheduler.trust_changed(trust.current(), Millis(1), 1);
        let first = scheduler
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                SchedulerEffect::Run(order) => Some(order),
                _ => None,
            })
            .unwrap();
        let registry = RecordTypeRegistry::shipped().unwrap();
        let empty = r#"{"type":"combine/issue@1","records":[],"page":{"next_cursor":null,"truncated":false}}"#;
        let first_completion = first.s2.validation.validate(
            registry,
            &LoaderRun {
                output: LoaderOutput::Returned(empty.to_owned()),
                trace: Trace::default(),
                finished_ms: 1,
                stream: None,
            },
        );
        let mut seed_bus = EventBus::new(HostId("seed".to_owned()), Default::default());
        scheduler.apply_run_with_events(
            first.ticket,
            first_completion,
            Millis(1),
            Scheduler::publication_context(&mut seed_bus, 1, &mut || Some(9)),
        );
        let old = scheduler
            .last_good(&space, "issues")
            .unwrap_or_else(|| {
                panic!(
                    "the checked seed did not publish: {:?}",
                    scheduler.statuses(&space, Millis(1))
                )
            })
            .clone();
        scheduler.refresh(&space, "issues", Millis(2)).unwrap();
        let second = scheduler
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                SchedulerEffect::Run(order) => Some(order),
                _ => None,
            })
            .unwrap();
        let completion = second.s2.validation.validate(
            registry,
            &LoaderRun {
                output: LoaderOutput::Returned(empty.to_owned()),
                trace: Trace::default(),
                finished_ms: 2,
                stream: None,
            },
        );
        let mut bus = EventBus::new(HostId("actual".to_owned()), Default::default());
        assert!(bus.head(&space).is_none());
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        with_scheduled_publication(
            &mut scheduler,
            &mut bus,
            &mut core,
            &mut ids,
            2,
            |scheduler, publication| {
                scheduler.apply_run_with_events(second.ticket, completion, Millis(2), publication)
            },
        );
        assert_eq!(
            core.high_water(),
            ceiling,
            "a failed reservation must not draw an epoch"
        );
        assert_eq!(ids.reserved_through(), ceiling);
        assert!(bus.head(&space).is_none());
        assert!(bus.read(&space, None).events.is_empty());
        let status = scheduler.statuses(&space, Millis(2)).remove(0);
        assert_eq!(
            status.run.unwrap().last.unwrap().code.as_deref(),
            Some("result_unavailable")
        );
        assert_eq!(scheduler.last_good(&space, "issues"), Some(&old));
        assert_eq!(
            scheduler.current_result(&space, "issues", old.result_id),
            Ok(&old)
        );
        assert!(
            ids.keep_ahead(core.high_water()).is_err(),
            "normal maintenance sees the same actual I/O fault"
        );
    }

    #[test]
    fn an_outsize_kind_reply_is_a_correlated_internal_error() {
        let request = RequestId(23);
        let definition = KindDefinition::new(format!(
            "{{\"view\":{{}}{}}}",
            " ".repeat(combine_protocol::MAX_FRAME_LEN as usize),
        ))
        .unwrap();
        assert_eq!(
            kind_reply(request, "a".repeat(64), definition),
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: "the kind definition is larger than one frame".to_owned(),
                request: Some(request),
                attachment: None,
            }),
        );
    }

    #[test]
    fn a_vanished_captured_space_beats_a_changed_watch_at_flush() {
        struct NoGit;
        impl crate::ports::GitProbe for NoGit {
            fn git_entry(&self, _: &str) -> crate::ports::GitEntry {
                crate::ports::GitEntry::Absent
            }
        }
        let terminals = TerminalList::new(
            Box::new(NoGit),
            combine_protocol::BackendInfo {
                id: "test".to_owned(),
                instance: None,
                version: None,
            },
        );
        let scheduler = Scheduler::new_selection_aware(
            crate::core::SchedulerSettings::production(),
            Default::default(),
        );
        let reply = kind_answer(
            KindOut {
                get: GetKind {
                    request: RequestId(27),
                    hash: "a".repeat(64),
                },
                space: Some(SpaceId("/work/vanished".to_owned())),
                watch_generation: 1,
            },
            ConnectionId(1),
            Some(&SpaceId("/work/other".to_owned())),
            2,
            &terminals,
            &scheduler,
        );
        assert_eq!(
            reply,
            DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::UnknownSpace,
                message: "the host lists no such space".to_owned(),
                request: Some(RequestId(27)),
                attachment: None,
            })
        );
    }

    #[cfg(feature = "test-support")]
    fn order(ticket: u64) -> RunOrder {
        use crate::core::{PluginPanelEntry, SchedulerSettings};
        use crate::model::{PluginPanelFile, PluginRef, Scope};
        use crate::testing::FixedHostTrust;
        let trust = FixedHostTrust::new();
        trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"focus","release":"1.0.0","panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#),
            ("l.js", "export default function load() { return []; }"),
        ]);
        let space = SpaceId("/work/a".to_owned());
        let mut scheduler =
            Scheduler::new_selection_aware(SchedulerSettings::production(), Default::default());
        scheduler.add_space(&space);
        for file in [SpaceFile::Settings, SpaceFile::Lock] {
            scheduler.apply_space_file(&space, file, Ok(None), Millis(1), 1);
        }
        scheduler.trust_changed(trust.current(), Millis(1), 1);
        scheduler.set_panels(
            &space,
            (1..=ticket)
                .map(|id| PluginPanelEntry {
                    id: format!("p{id}"),
                    revision: id,
                    file: PluginPanelFile {
                        reference: PluginRef::parse("focus@1/log").unwrap(),
                        params: BTreeMap::new(),
                    },
                    created_by: None,
                })
                .collect(),
            Millis(1),
            1,
        );
        for status in scheduler.statuses(&space, Millis(1)) {
            trust.approve(
                &status.trust.unwrap().manifest_hash,
                &space.0,
                &status.panel,
                BTreeMap::new(),
            );
        }
        scheduler.trust_changed(trust.current(), Millis(1), 1);
        scheduler
            .drain_effects()
            .into_iter()
            .find_map(|effect| match effect {
                SchedulerEffect::Run(order) if order.ticket == RunTicket(ticket) => Some(order),
                _ => None,
            })
            .unwrap()
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn shared_orders_send_an_empty_selection_snapshot() {
        use futures::FutureExt;

        use crate::model::SelectionContext;
        use crate::testing::{FakeWallClock, HeldLoaderEngine};

        let engine = HeldLoaderEngine::new();
        let wall = FakeWallClock::new(1);
        let mut running = Box::pin(run_order(
            &engine,
            &wall,
            wall.now_unix_ms(),
            order(1),
            LoaderEvents::default(),
            RunFence::new(),
            None,
        ));
        assert!((&mut running).now_or_never().is_none());
        let held = engine.run(0);
        assert!(held.scheduled);
        assert_eq!(held.space, Some(SpaceId("/work/a".to_owned())));
        assert_eq!(held.request.selection, Some(SelectionContext::default()));
        engine.finish(0, Err(LoaderEngineError::Cancelled));
        assert!(matches!(
            running.await,
            RunDone::Skipped {
                ticket: RunTicket(1)
            }
        ));
    }

    #[cfg(feature = "test-support")]
    #[tokio::test]
    async fn a_refused_long_run_is_busy() {
        use futures::FutureExt;

        use crate::testing::{FakeWallClock, HeldLoaderEngine};

        let engine = HeldLoaderEngine::new();
        let wall = FakeWallClock::new(1);
        let mut long = order(1);
        long.time_limit_secs = 30;
        let mut running = Box::pin(run_order(
            &engine,
            &wall,
            wall.now_unix_ms(),
            long,
            LoaderEvents::default(),
            RunFence::new(),
            None,
        ));
        assert!((&mut running).now_or_never().is_none());
        assert_eq!(engine.run(0).request.time_limit_secs, 30);
        engine.finish(0, Err(LoaderEngineError::LongBusy));
        assert!(matches!(running.await, RunDone::Busy { .. }));
    }

    #[cfg(feature = "test-support")]
    #[test]
    fn v2_prepared_state_requires_its_own_worker_receipt() {
        use crate::testing::HeldLoaderEngine;

        let order = order(1);
        let register = || {
            let validation = order.s2.validation.clone();
            ViewAdmission::new(&serde_json::json!({}), 100, move |run| {
                validation.prepare(RecordTypeRegistry::shipped().unwrap(), run)
            })
        };
        let run = HeldLoaderEngine::returned("[]", 200);
        let (first, first_view) = register();
        let (second, second_view) = register();
        let (shape, key) = first_view.prepare(&run);
        assert_eq!(shape, LoaderPreflight::BareArray);
        let receipt = LoaderViewReceipt::new(key, LoaderViewVerdict::Passed);
        assert_eq!(second_view.prepare(&run).0, LoaderPreflight::BareArray);
        assert!(
            second.take(&receipt).is_none(),
            "a different run prepared this slot"
        );
        assert!(matches!(
            first.take(&receipt),
            Some((LoaderViewVerdict::Passed, ScheduledPreparation::Admitted(_)))
        ));
    }

    /// The server's order for one batch, with a worker paused between receiving run 1 and
    /// starting it: the worker tries to start the moment the batch's read is launched, and
    /// run 2, dispatched and withdrawn in the same batch, tries the moment it is spawned.
    /// Neither may start: every fence the batch closes is closed before anything launches.
    #[cfg(feature = "test-support")]
    #[test]
    fn a_batch_closes_its_fences_before_any_read_or_run_launches() {
        let paused = RunFence::new();
        let mut fences = BTreeMap::from([(RunTicket(1), paused.clone())]);
        let batch = vec![
            SchedulerEffect::ReadSpaceFile {
                space: SpaceId("/work/a".to_owned()),
                file: SpaceFile::Lock,
            },
            SchedulerEffect::Cancel(RunTicket(1)),
            SchedulerEffect::Run(order(2)),
            SchedulerEffect::Cancel(RunTicket(2)),
        ];
        let mut started = Vec::new();
        for effect in withdraw_first(batch, &mut fences) {
            match effect {
                SchedulerEffect::ReadSpaceFile { .. } => {
                    started.push(("run 1", paused.claim_start()))
                }
                SchedulerEffect::Run(order) => {
                    let fence = fence_for(&mut fences, order.ticket);
                    started.push(("run 2", fence.claim_start()));
                }
                SchedulerEffect::Cancel(ticket) => cancel_fence(&fences, ticket),
                _ => {}
            }
        }
        assert_eq!(started, [("run 1", false), ("run 2", false)]);
    }

    #[test]
    fn no_push_precedes_the_answer_to_a_watch() {
        let watch = Some(RequestId(4));
        // Stale and watching, but the watch is unanswered: the answer carries the list.
        assert!(!panels_push_due(true, watch, false, true));
        assert!(!panels_push_due(true, watch, true, true));
        // Once answered, a stale list is pushed...
        assert!(panels_push_due(true, None, false, true));
        // ...unless the answer itself carried it, nothing changed, or nothing is watched.
        assert!(!panels_push_due(true, None, true, true));
        assert!(!panels_push_due(false, None, false, true));
        assert!(!panels_push_due(true, None, false, false));
    }
}

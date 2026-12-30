//! The client's outbound channel: one slot per connected host, through which anything in the
//! app sends a message to that host's daemon while the session's reader is blocked.
//!
//! A session registers its writer's channel and gets a [`Registration`]. Dropping it removes
//! the slot, but only when no newer session has replaced it.
//!
//! An image paste's frames go on the queue as one [`Batch`], so the writer writes them back to
//! back whatever else is sending, and each host's queue holds at most one image at a time.
//!
//! What the streams of app URLs say of bytes that came waits on the queue as one item, however many
//! bytes came one at a time: see [`Receipts`].
//!
//! Of the results of panels, for tables and for plugins' pages, only a few are asked for at a time:
//! see [`ResultRequests`].
//!
//! Request IDs count up per host across its sessions and are never reused while the app runs, so
//! a reply from one session, or a webview that learns an ID late, can't be taken for a request of
//! the next.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, Weak};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ApprovePanel, ClientMessage, DaemonMessage, DetailModalState, DetailModalView, DetailOutcome,
    EmitEvent, ErrorCode, GetExecutionManifest, GetKind, GetPanelResult, HostId,
    PanelRefreshProvenance, PluginManagement, PluginOp, PluginOutcome, PluginPreview, PluginReview,
    RequestId, RequestPage, RequestPanelRefresh, RetireDetailModal, SelectDetailRow,
    SelectRelatedDetail, SetSelection, SpaceManagement, SpaceManagementOp, SpaceManagementOutcome,
    StreamRoom, StreamsArrived, WireMessage, DETAIL_HANDLE_PREFIX,
};
use serde::Deserialize;

use super::link::Closer;
use super::model::DecimalU64;
use super::panels::{DetailEvent, DetailOperation, DetailReply};

/// How many request kinds a slot remembers. The oldest is evicted first.
const MAX_KINDS: usize = 1024;
const MAX_SELECTIONS: usize = 16;
const SELECTION_DEADLINE: Duration = Duration::from_secs(15);
const MAX_DRAW_REQUESTS: usize = 4;
const DRAW_DEADLINE: Duration = Duration::from_secs(5);
const DETAIL_DEADLINE: Duration = Duration::from_secs(5);
const MAX_DETAIL_CALLS: usize = 16;
const MAX_MANAGEMENT_REQUESTS: usize = 16;
const MANAGEMENT_DEADLINE: Duration = Duration::from_secs(30);
const PRIVATE_REQUEST: u64 = 1 << 63;

pub(super) fn is_private_request(request: RequestId) -> bool {
    request.0 & PRIVATE_REQUEST != 0
}

fn low_request(next: u64) -> Result<RequestId, SendError> {
    if next < PRIVATE_REQUEST {
        Ok(RequestId(next))
    } else {
        Err(SendError::Unencodable(
            "the host has run out of request IDs".into(),
        ))
    }
}

/// What a request was for, so its reply can be routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Terminals,
    Layout,
    Spawn,
    Attach,
    Resume,
    Panel,
    Selection,
    /// `end_terminal`, `remove_terminal`, `rename_terminal`, `send_prompt`, `end_subscription`, `act_on_item`,
    /// `answer_question` and `paste_image`.
    TerminalAction,
    /// `save_app_urls`, `approve_app_url` and `start_forward`.
    AppUrl,
    /// Whatever the pages ask: for versions, files, decisions, what a page saves and what it shows.
    Page,
}

/// What the writer thread receives.
#[derive(Debug, PartialEq, Eq)]
pub enum Outgoing {
    Message(ClientMessage),
    /// Messages written back to back: no other sender's message can come between them.
    Batch(Batch),
    /// The host's [`Receipts`], as they are when the writer comes to them.
    Receipts,
    Stop,
}

/// Messages the writer writes back to back, as one item on the queue. An image paste's batch
/// holds its host's image budget, which comes back when the batch is dropped: once the writer
/// has written it, when a failed write stops the writer, or with the queue when the session ends.
#[derive(Debug)]
pub struct Batch {
    messages: Vec<ClientMessage>,
    _image: Option<ImageLease>,
    /// An unwatch that removed an owner must reach the daemon or this link must close.
    retires_detail: bool,
}

impl Batch {
    pub fn messages(&self) -> &[ClientMessage] {
        &self.messages
    }

    /// The messages, releasing any image budget.
    pub fn into_messages(self) -> Vec<ClientMessage> {
        self.messages
    }
}

impl PartialEq for Batch {
    fn eq(&self, other: &Self) -> bool {
        self.messages == other.messages && self.retires_detail == other.retires_detail
    }
}

impl Eq for Batch {}

/// The most messages of a host's [`Receipts`] that go back to back, less than 1 KiB together.
const RECEIPTS_AT_ONCE: usize = 12;

/// The `streams_arrived` and `stream_room` that wait for the writer, added up: one of the first, and
/// one of the second for each stream. While there are any, one [`Outgoing::Receipts`] is queued.
/// The host may send its bytes one at a time, and each would have a message of its own before a key.
#[derive(Debug, Default)]
struct Receipts {
    arrived: u32,
    /// The stream that waits longest first.
    rooms: Vec<StreamRoom>,
}

impl Receipts {
    fn is_empty(&self) -> bool {
        self.arrived == 0 && self.rooms.is_empty()
    }

    /// Adds what a message says. False for a message that is none of them.
    fn add(&mut self, message: &ClientMessage) -> bool {
        match message {
            ClientMessage::StreamsArrived(more) => {
                self.arrived = self.arrived.saturating_add(more.bytes);
            }
            ClientMessage::StreamRoom(more) => {
                let mut rooms = self.rooms.iter_mut();
                match rooms.find(|room| room.stream == more.stream) {
                    Some(room) => room.bytes = room.bytes.saturating_add(more.bytes),
                    None => self.rooms.push(more.clone()),
                }
            }
            _ => return false,
        }
        true
    }

    fn take(&mut self) -> Vec<ClientMessage> {
        let mut now = Vec::new();
        if self.arrived > 0 {
            let bytes = std::mem::take(&mut self.arrived);
            now.push(ClientMessage::StreamsArrived(StreamsArrived { bytes }));
        }
        let rooms = self.rooms.len().min(RECEIPTS_AT_ONCE - now.len());
        now.extend(self.rooms.drain(..rooms).map(ClientMessage::StreamRoom));
        now
    }
}

/// How many `get_panel_result` a connection has unanswered. The host takes four, and counts what its
/// writer still holds as one of them, whatever that is.
const RESULTS_AT_ONCE: usize = 3;
/// How many of them a private view may have. The host holds its requests back while its space isn't
/// ready, and lets those of tables and pages pass them, for which one is always left.
const PRIVATE_RESULTS_AT_ONCE: usize = 2;

/// The `get_panel_result` of a connection, whoever asked: a table, a private view or a page. One
/// that was sent counts until the host has answered it, also when nobody wants it any more.
#[derive(Debug, Default)]
struct ResultRequests {
    /// By request ID, and what each was for: None for a private view's, whose ID says it.
    sent: BTreeMap<u64, Option<RequestKind>>,
    /// Those that wait for one of them, with their request IDs already.
    waiting: VecDeque<(GetPanelResult, Option<RequestKind>)>,
}

impl ResultRequests {
    /// The one to be sent now, in the order they came.
    fn next(&mut self) -> Option<(GetPanelResult, Option<RequestKind>)> {
        if self.sent.len() >= RESULTS_AT_ONCE {
            return None;
        }
        let is_private = |request: &u64| is_private_request(RequestId(*request));
        let private = self.sent.keys().filter(|one| is_private(one)).count();
        let full = private >= PRIVATE_RESULTS_AT_ONCE;
        let may_go = |(get, _): &(GetPanelResult, _)| !(full && is_private_request(get.request));
        let at = self.waiting.iter().position(may_go)?;
        self.waiting.remove(at)
    }

    /// The private view is closed, so what it still waits for isn't asked for.
    fn drop_private(&mut self) {
        self.waiting
            .retain(|(get, _)| !is_private_request(get.request));
    }
}

/// A host's image budget, taken: one image's data may wait on that host's queue.
#[derive(Debug)]
struct ImageLease(Arc<AtomicBool>);

impl Drop for ImageLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Why a message wasn't queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    NotConnected,
    /// It can't be encoded as one frame. It is refused here, where its sender hears of it,
    /// rather than stopping the writer with its request unanswered.
    Unencodable(String),
    /// Another image's data is still waiting on the host's queue.
    ImageBusy,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::NotConnected => f.write_str("not connected"),
            SendError::Unencodable(reason) => write!(f, "cannot send the message: {reason}"),
            SendError::ImageBusy => f.write_str(IMAGE_BUSY),
        }
    }
}

impl std::error::Error for SendError {}

/// A selection's transport failure or exhausted per-registration correlation budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionSendError {
    Transport(SendError),
    Busy,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManagementSendError {
    SessionChanged,
    UnsupportedHost,
    InstanceUnavailable,
    Busy,
    Transport(SendError),
}

#[derive(Debug, PartialEq, Eq)]
pub enum ManagementFailure {
    Daemon { code: ErrorCode, message: String },
    MalformedReply,
    Disconnected,
}

#[derive(Debug, PartialEq, Eq)]
pub struct ManagementReply {
    pub host_id: HostId,
    pub connection_number: DecimalU64,
    pub request: RequestId,
    pub outcome: Result<SpaceManagementOutcome, ManagementFailure>,
}

#[derive(Debug, PartialEq, Eq)]
pub struct PluginReply {
    pub host_id: HostId,
    pub connection_number: DecimalU64,
    pub request: RequestId,
    pub outcome: Result<PluginOutcome, ManagementFailure>,
}

enum PendingOp {
    Space(SpaceManagementOp),
    Plugin(PluginOp),
}

impl PendingOp {
    fn is_space(&self) -> bool {
        matches!(self, Self::Space(_))
    }

    fn is_plugin(&self) -> bool {
        matches!(self, Self::Plugin(_))
    }
}

struct PendingManagement {
    connection_number: DecimalU64,
    op: PendingOp,
    expires: Instant,
}

/// What a request's owner is told: the reply only when it answers what was asked.
fn answer<T>(
    outcome: Result<T, ManagementFailure>,
    matches: impl FnOnce(&T) -> bool,
) -> Result<T, ManagementFailure> {
    outcome.and_then(|result| {
        if matches(&result) {
            Ok(result)
        } else {
            Err(ManagementFailure::MalformedReply)
        }
    })
}

fn space_matches(op: &SpaceManagementOp, outcome: &SpaceManagementOutcome) -> bool {
    use SpaceManagementOp as Op;
    use SpaceManagementOutcome as Reply;

    match (op, outcome) {
        (_, Reply::Refused { .. }) | (Op::Inventory {}, Reply::Inventory { .. }) => true,
        // The host says what `~` is there.
        (Op::Browse { path }, Reply::Directory { path: actual, .. }) => {
            path == actual || ((path == "~" || path.starts_with("~/")) && actual.starts_with('/'))
        }
        (
            Op::Create { folder, .. },
            Reply::Created { space, .. }
            | Reply::CreateIncomplete { space, .. }
            | Reply::CommitUnknown { space, .. },
        ) => folder == &space.folder,
        (Op::PreviewClose { space }, Reply::ClosePreview { space: actual, .. })
        | (
            Op::Close { space, .. },
            Reply::Closed { space: actual, .. }
            | Reply::CloseIncomplete { space: actual, .. }
            | Reply::CommitUnknown { space: actual, .. },
        )
        | (
            Op::Rename { space, .. },
            Reply::Renamed { space: actual }
            | Reply::RenameIncomplete { space: actual, .. }
            | Reply::CommitUnknown { space: actual, .. },
        )
        | (Op::InspectSpace { space }, Reply::SpaceInspection { space: actual, .. })
        | (
            Op::StartShell { space, .. },
            Reply::ShellStarted { space: actual, .. }
            | Reply::StartShellIncomplete { space: actual, .. },
        ) => space == &actual.id,
        (
            Op::CheckEndRecovery {
                terminal,
                created_ms,
            },
            Reply::EndRecovery {
                terminal: actual,
                created_ms: actual_ms,
                ..
            },
        ) => terminal == actual && created_ms == actual_ms,
        (
            Op::PreviewEndRecovery { terminal, .. },
            Reply::EndRecoveryPreview {
                terminal: actual, ..
            },
        )
        | (
            Op::ConfirmEndRecovery { terminal, .. },
            Reply::EndRecoveryResult {
                terminal: actual, ..
            },
        ) => terminal == actual,
        _ => false,
    }
}

fn plugin_matches(op: &PluginOp, outcome: &PluginOutcome) -> bool {
    use PluginOp as Op;
    use PluginOutcome as Reply;

    match (op, outcome) {
        (_, Reply::Refused { .. }) | (Op::List {}, Reply::Listed { .. }) => true,
        (Op::Preview { of }, Reply::Review { review, .. }) => reviews(review, of),
        (Op::Confirm { .. }, Reply::Done { .. } | Reply::Partial { .. } | Reply::Unknown {}) => {
            true
        }
        (Op::ApprovePanels { .. }, Reply::PanelsApproved { .. } | Reply::Unknown {}) => true,
        _ => false,
    }
}

fn reviews(review: &PluginReview, of: &PluginPreview) -> bool {
    use PluginPreview as Of;
    use PluginReview as Review;

    match (of, review) {
        (Of::Folder { .. }, Review::Install { .. }) => true,
        (Of::Starter { target }, Review::Install { target: actual, .. })
        | (Of::Sources { target }, Review::Sources { target: actual, .. })
        | (Of::Uninstall { target }, Review::Uninstall { target: actual, .. }) => target == actual,
        _ => false,
    }
}

impl From<SendError> for SelectionSendError {
    fn from(error: SendError) -> Self {
        Self::Transport(error)
    }
}

impl fmt::Display for SelectionSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(f),
            Self::Busy => f.write_str("too many pending selection requests"),
        }
    }
}

impl std::error::Error for SelectionSendError {}

/// Why a second image paste to a host is refused while the first is still queued.
pub const IMAGE_BUSY: &str = "an image is still being sent to this host; try again shortly";

/// Refuses a message the writer couldn't encode.
fn encodable(message: &ClientMessage) -> Result<(), SendError> {
    message
        .encode()
        .map(drop)
        .map_err(|error| SendError::Unencodable(error.to_string()))
}

fn public_panel(message: &ClientMessage) -> Result<(), SendError> {
    let panel = match message {
        ClientMessage::GetPanelResult(m) => &m.panel,
        ClientMessage::GetExecutionManifest(m) => &m.panel,
        ClientMessage::ApprovePanel(m) => &m.panel,
        ClientMessage::RequestPanelRefresh(m) => &m.panel,
        ClientMessage::RequestPage(m) => &m.panel,
        ClientMessage::EmitEvent(m) => &m.panel,
        ClientMessage::SendPanelRequest(m) => &m.panel,
        ClientMessage::PanelThreadAction(m) => &m.panel,
        ClientMessage::SavePanelDraft(m) => &m.panel,
        _ => return Ok(()),
    };
    if panel.starts_with(DETAIL_HANDLE_PREFIX) {
        return Err(SendError::Unencodable(
            "a private panel needs its detail modal owner".into(),
        ));
    }
    Ok(())
}

struct SessionSlot {
    generation: u64,
    tx: Sender<Outgoing>,
    kinds: BTreeMap<u64, RequestKind>,
    selections: BTreeMap<u64, PendingSelection>,
    refreshes: BTreeMap<u64, DrawOwner>,
    emits: BTreeMap<u64, DrawOwner>,
    closer: Arc<OnceLock<Closer>>,
    watches: BTreeMap<u64, String>,
    watch: Option<(RequestId, String)>,
    detail: Option<DetailOwner>,
    related: Option<DetailOwner>,
    detail_timer: bool,
    receipts: Receipts,
    results: ResultRequests,
}

#[derive(Debug, Clone)]
pub struct PendingSelection {
    pub mutation: String,
    pub space: String,
    pub key: String,
    pub(super) detail: bool,
    related_watch: Option<RelatedReceiptWatch>,
    expires: Instant,
}

#[derive(Debug, Clone)]
struct RelatedReceiptWatch {
    watch: RequestId,
    outbound: Weak<Outbound>,
}

impl PendingSelection {
    pub fn receipt_is_current(&self, host: &HostId, native_session: u64) -> bool {
        self.related_watch.as_ref().is_none_or(|receipt| {
            receipt.outbound.upgrade().is_some_and(|outbound| {
                outbound.state().slots.get(&host.0).is_some_and(|slot| {
                    slot.generation == native_session
                        && slot.current_watch(&self.space) == Some(receipt.watch)
                })
            })
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDraw {
    pub request: RequestId,
    pub native_session: u64,
    pub space: String,
    pub panel: String,
    pub token: String,
}

struct DrawOwner {
    pending: PendingDraw,
    expires: Instant,
}

#[derive(Debug, Deserialize)]
#[serde(
    tag = "type",
    rename_all = "snake_case",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum DetailCall {
    Adopt {},
    Retire {},
    GetPanelResult {
        call_id: u32,
        panel: String,
        result_id: DecimalU64,
    },
    GetKind {
        call_id: u32,
        hash: String,
    },
    GetExecutionManifest {
        call_id: u32,
        panel: String,
    },
    ApprovePanel {
        call_id: u32,
        panel: String,
        manifest_hash: String,
    },
    RequestPanelRefresh {
        call_id: u32,
        panel: String,
        #[serde(default, deserialize_with = "present_decimal")]
        result_id: Option<DecimalU64>,
        #[serde(default, deserialize_with = "present_decimal")]
        target_generation: Option<DecimalU64>,
        provenance: PanelRefreshProvenance,
    },
    RequestPage {
        call_id: u32,
        panel: String,
        cursor: String,
    },
}

pub(crate) fn present_decimal<'de, D: serde::Deserializer<'de>>(
    d: D,
) -> Result<Option<DecimalU64>, D::Error> {
    DecimalU64::deserialize(d).map(Some)
}

/// A refresh that names no drawn result is a retry of a panel with none (#425): only a gesture,
/// naming the failed run's target generation. Only a retry names the revision it was shown
/// failing.
pub(crate) fn check_refresh_retry(
    result_id: Option<&DecimalU64>,
    revision: Option<&DecimalU64>,
    target_generation: Option<&DecimalU64>,
    provenance: PanelRefreshProvenance,
) -> Result<(), String> {
    if result_id.is_some() {
        return match revision {
            Some(_) => Err("a refresh of a drawn result names no revision".to_owned()),
            None => Ok(()),
        };
    }
    if target_generation.is_none() || provenance != PanelRefreshProvenance::Gesture {
        return Err(
            "a refresh without a result ID must be a gesture naming the failed target generation"
                .to_owned(),
        );
    }
    Ok(())
}

impl DetailCall {
    fn wire(self, request: RequestId, space: String) -> (u32, ClientMessage) {
        match self {
            Self::GetPanelResult {
                call_id,
                panel,
                result_id,
            } => (
                call_id,
                ClientMessage::GetPanelResult(GetPanelResult {
                    request,
                    space,
                    panel,
                    result_id: result_id.0,
                }),
            ),
            Self::GetKind { call_id, hash } => {
                (call_id, ClientMessage::GetKind(GetKind { request, hash }))
            }
            Self::GetExecutionManifest { call_id, panel } => (
                call_id,
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space,
                    panel,
                }),
            ),
            Self::ApprovePanel {
                call_id,
                panel,
                manifest_hash,
            } => (
                call_id,
                ClientMessage::ApprovePanel(ApprovePanel {
                    request,
                    space,
                    panel,
                    manifest_hash,
                }),
            ),
            Self::RequestPanelRefresh {
                call_id,
                panel,
                result_id,
                target_generation,
                provenance,
            } => (
                call_id,
                ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                    request,
                    space,
                    panel,
                    result_id: result_id.map(|id| id.0),
                    revision: None,
                    target_generation: target_generation.map(|g| g.0),
                    provenance,
                }),
            ),
            Self::RequestPage {
                call_id,
                panel,
                cursor,
            } => (
                call_id,
                ClientMessage::RequestPage(RequestPage {
                    request,
                    space,
                    panel,
                    cursor,
                }),
            ),
            Self::Adopt {} | Self::Retire {} => unreachable!("local detail call"),
        }
    }
}

#[derive(Debug, Clone)]
enum DetailTarget {
    Result(String, u64),
    Kind(String),
    Manifest(String),
    Approve(String, String),
    Refresh { panel: String, expires: Instant },
    Page(String),
}

impl DetailTarget {
    fn from_message(message: &ClientMessage, now: Instant) -> Self {
        match message {
            ClientMessage::GetPanelResult(m) => Self::Result(m.panel.clone(), m.result_id),
            ClientMessage::GetKind(m) => Self::Kind(m.hash.clone()),
            ClientMessage::GetExecutionManifest(m) => Self::Manifest(m.panel.clone()),
            ClientMessage::ApprovePanel(m) => {
                Self::Approve(m.panel.clone(), m.manifest_hash.clone())
            }
            ClientMessage::RequestPanelRefresh(m) => Self::Refresh {
                panel: m.panel.clone(),
                expires: now + DRAW_DEADLINE,
            },
            ClientMessage::RequestPage(m) => Self::Page(m.panel.clone()),
            _ => unreachable!("not a private call"),
        }
    }

    fn operation(&self) -> DetailOperation {
        match self {
            Self::Result(..) => DetailOperation::GetPanelResult,
            Self::Kind(_) => DetailOperation::GetKind,
            Self::Manifest(_) => DetailOperation::GetExecutionManifest,
            Self::Approve(..) => DetailOperation::ApprovePanel,
            Self::Refresh { .. } => DetailOperation::RequestPanelRefresh,
            Self::Page(_) => DetailOperation::RequestPage,
        }
    }

    fn matches(&self, space: &str, reply: &DetailReply) -> bool {
        match (self, reply) {
            (Self::Result(panel, id), DetailReply::Result(m)) => {
                m.space == space && m.panel == *panel && m.result_id == *id
            }
            (Self::Kind(hash), DetailReply::Kind(m)) => m.hash == *hash,
            (Self::Manifest(panel), DetailReply::Manifest(m)) => {
                m.space == space && m.panel == *panel
            }
            (Self::Approve(panel, hash), DetailReply::Approved(m)) => {
                m.space == space && m.panel == *panel && m.manifest_hash == *hash
            }
            (Self::Refresh { panel, .. }, DetailReply::Refresh(m)) => {
                m.space == space && m.panel == *panel
            }
            (Self::Page(panel), DetailReply::Page(m)) => m.space == space && m.panel == *panel,
            _ => false,
        }
    }
}

struct DetailOwner {
    token: String,
    space: String,
    watch: RequestId,
    related: bool,
    activation: RequestId,
    until: Instant,
    opened: bool,
    receipt_sent: bool,
    adopted: bool,
    views: Vec<DetailModalView>,
    result_kinds: BTreeMap<(String, u64), Box<str>>,
    last_call_id: u32,
    calls: BTreeMap<u64, (u32, DetailTarget)>,
}

impl DetailOwner {
    fn expire_refreshes(&mut self, now: Instant) {
        // Refresh owes only an admission reply and can be shed; a page may still be running.
        self.calls.retain(|_, (_, target)| {
            !matches!(target, DetailTarget::Refresh { expires, .. } if *expires <= now)
        });
    }

    fn offered(views: &[DetailModalView], panel: &str, result: u64) -> bool {
        views.iter().any(|view| {
            view.panel == panel
                && view.plugin.announcement.as_ref().is_some_and(|offer| {
                    offer.result_id == result || offer.later_pages.contains(&result)
                })
        })
    }

    fn authorizes(&self, target: &DetailTarget) -> bool {
        let panel = match target {
            DetailTarget::Kind(hash) => {
                return self.views.iter().any(|view| {
                    view.plugin
                        .kind
                        .as_ref()
                        .is_some_and(|kind| kind.hash == *hash)
                }) || self.result_kinds.values().any(|kind| kind.as_ref() == hash);
            }
            DetailTarget::Result(panel, _)
            | DetailTarget::Manifest(panel)
            | DetailTarget::Approve(panel, _)
            | DetailTarget::Refresh { panel, .. }
            | DetailTarget::Page(panel) => panel,
        };
        self.views.iter().any(|view| view.panel == *panel)
    }
}

/// Only this sender and closer can retire an activation; neither is looked up by host at
/// enqueue time. In particular a failed enqueue cannot stop a newly registered connection.
struct DetailRetirement {
    tx: Sender<Outgoing>,
    closer: Arc<OnceLock<Closer>>,
    frame: RetireDetailModal,
}

impl DetailRetirement {
    fn enqueue(self) -> Result<(), SendError> {
        if self
            .tx
            .send(Outgoing::Message(ClientMessage::RetireDetailModal(
                self.frame,
            )))
            .is_err()
        {
            if let Some(close) = self.closer.get() {
                close();
            }
            return Err(SendError::NotConnected);
        }
        Ok(())
    }
}

/// Captured under the registration lock, forwarded without that lock. Completion callbacks
/// match the captured activation again before changing ownership.
#[derive(Debug, Clone)]
pub struct DetailDelivery {
    outbound: Weak<Outbound>,
    watch: RequestId,
    pub host: HostId,
    pub native_session: u64,
    pub space: String,
    pub token: String,
    pub activation: RequestId,
    pub event: DetailEvent,
}

impl DetailDelivery {
    fn update(&self, change: impl FnOnce(&mut Option<DetailOwner>) -> Option<DetailOwner>) -> bool {
        let Some(outbound) = self.outbound.upgrade() else {
            return false;
        };
        let mut state = outbound.state();
        let Some(slot) = state
            .slots
            .get_mut(&self.host.0)
            .filter(|slot| slot.generation == self.native_session)
        else {
            return false;
        };
        let matches = |owner: &DetailOwner| {
            owner.activation == self.activation
                && owner.token == self.token
                && owner.space == self.space
                && owner.watch == self.watch
        };
        let owner = if slot.detail.as_ref().is_some_and(matches) {
            &mut slot.detail
        } else if slot.current_watch(&self.space) == Some(self.watch)
            && slot
                .related
                .as_ref()
                .is_some_and(|owner| matches(owner) && owner.until > Instant::now())
        {
            &mut slot.related
        } else {
            return false;
        };
        if let Some(retired) = change(owner) {
            let retirement = slot.retirement_for(retired);
            drop(state);
            let _ = retirement.enqueue();
        }
        true
    }

    pub fn receipt_sent(&self) -> bool {
        self.update(|owner| {
            owner.as_mut().expect("matched owner").receipt_sent = true;
            None
        })
    }

    pub fn is_current(&self) -> bool {
        self.update(|_| None)
    }

    pub fn is_registered(&self) -> bool {
        self.outbound.upgrade().is_some_and(|outbound| {
            outbound
                .state()
                .slots
                .get(&self.host.0)
                .is_some_and(|slot| slot.generation == self.native_session)
        })
    }

    pub fn retire(&self) {
        self.update(Option::take);
    }
}

enum DrawOperation {
    Refresh,
    Emit,
}

enum DrawRequest {
    Refresh(RequestPanelRefresh),
    Emit(EmitEvent),
}

fn valid_draw_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl SessionSlot {
    /// Queues a request for the writer, or a `get_panel_result` for when its turn comes. False when
    /// the writer is gone.
    fn enqueue(&mut self, message: ClientMessage, kind: Option<RequestKind>) -> bool {
        if let ClientMessage::GetPanelResult(get) = message {
            self.results.waiting.push_back((get, kind));
            return self.send_results();
        }
        self.tx.send(Outgoing::Message(message)).is_ok()
    }

    fn send_results(&mut self) -> bool {
        while let Some((get, kind)) = self.results.next() {
            let request = get.request;
            let get = Outgoing::Message(ClientMessage::GetPanelResult(get));
            if self.tx.send(get).is_err() {
                return false;
            }
            self.results.sent.insert(request.0, kind);
        }
        true
    }

    // An unanswered request can still be refused without changing this watch. Keep
    // already-sent replies correlated to it, but don't admit new operations on it.
    fn current_watch(&self, space: &str) -> Option<RequestId> {
        let (request, watched) = self.watch.as_ref()?;
        (watched == space).then_some(*request)
    }

    fn answered_watch(&self, space: &str) -> Option<RequestId> {
        self.current_watch(space)
            .filter(|_| self.watches.is_empty())
    }

    fn take_detail(&mut self) -> Option<DetailRetirement> {
        let owner = self.end_detail()?;
        Some(self.retirement_for(owner))
    }

    /// The private view is gone, and what it wanted that wasn't sent.
    fn end_detail(&mut self) -> Option<DetailOwner> {
        self.results.drop_private();
        self.detail.take()
    }

    fn take_related(&mut self) -> Option<DetailRetirement> {
        let owner = self.related.take()?;
        Some(self.retirement_for(owner))
    }

    fn end_related_watch(&mut self) {
        self.related = None;
        self.selections
            .retain(|_, pending| pending.related_watch.is_none());
    }

    fn retirement_for(&self, owner: DetailOwner) -> DetailRetirement {
        DetailRetirement {
            tx: self.tx.clone(),
            closer: Arc::clone(&self.closer),
            frame: RetireDetailModal {
                space: owner.space,
                activation: owner.activation,
            },
        }
    }

    fn expire_selections(&mut self, now: Instant) {
        // Detail shares the selection deadline, not the shorter modal adoption deadline.
        self.selections.retain(|_, pending| pending.expires > now);
    }

    fn draw_owners(&mut self, operation: DrawOperation) -> &mut BTreeMap<u64, DrawOwner> {
        match operation {
            DrawOperation::Refresh => &mut self.refreshes,
            DrawOperation::Emit => &mut self.emits,
        }
    }
}

fn validate_detail_token(token: &str) -> Result<(), String> {
    if valid_draw_token(token) {
        Ok(())
    } else {
        Err("the detail token must be 32 lowercase hex digits".into())
    }
}

#[derive(Default)]
struct State {
    next_generation: u64,
    slots: BTreeMap<String, SessionSlot>,
    /// Indexed by the writer's registration, not by a host's public connection number.
    /// An old registration can drain its own outstanding requests even after replacement.
    management: BTreeMap<u64, BTreeMap<u64, PendingManagement>>,
    /// Each host's next request ID. It outlives the host's sessions.
    next_requests: BTreeMap<String, u64>,
    /// Each host's image budget: true while an image's data waits on its queue. It outlives
    /// the host's sessions, so an old session's batch still holds it until that batch is dropped.
    image_budgets: BTreeMap<String, Arc<AtomicBool>>,
}

#[derive(Default)]
pub struct Outbound {
    state: Mutex<State>,
}

impl Outbound {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `tx` the host's channel, replacing any older session's.
    pub fn register(self: &Arc<Self>, host_id: &HostId, tx: Sender<Outgoing>) -> Registration {
        let mut state = self.state();
        state.next_generation = state
            .next_generation
            .checked_add(1)
            .expect("registration IDs exhausted");
        let generation = state.next_generation;
        let closer = Arc::new(OnceLock::new());
        let old = state.slots.insert(
            host_id.0.clone(),
            SessionSlot {
                generation,
                tx,
                kinds: BTreeMap::new(),
                selections: BTreeMap::new(),
                refreshes: BTreeMap::new(),
                emits: BTreeMap::new(),
                closer: Arc::clone(&closer),
                watches: BTreeMap::new(),
                watch: None,
                detail: None,
                related: None,
                detail_timer: false,
                receipts: Receipts::default(),
                results: ResultRequests::default(),
            },
        );
        drop(state);
        if let Some(mut slot) = old {
            for retirement in [slot.take_detail(), slot.take_related()]
                .into_iter()
                .flatten()
            {
                let _ = retirement.enqueue();
            }
        }
        Registration {
            outbound: Arc::clone(self),
            host_id: host_id.clone(),
            generation,
            closer,
        }
    }

    pub(super) fn send_management(
        &self,
        host_id: &HostId,
        connection_number: DecimalU64,
        instance: String,
        op: SpaceManagementOp,
    ) -> Result<RequestId, ManagementSendError> {
        self.send_correlated(
            host_id,
            connection_number,
            PendingOp::Space(op.clone()),
            |request| {
                let message = ClientMessage::SpaceManagement(SpaceManagement {
                    request,
                    host_id: host_id.clone(),
                    instance,
                    op,
                });
                encodable(&message).map(|()| message)
            },
        )
    }

    pub(super) fn send_plugin_management(
        &self,
        host_id: &HostId,
        connection_number: DecimalU64,
        op: PluginOp,
    ) -> Result<RequestId, ManagementSendError> {
        self.send_correlated(
            host_id,
            connection_number,
            PendingOp::Plugin(op.clone()),
            |request| {
                let message = ClientMessage::PluginManagement(PluginManagement {
                    request,
                    host_id: host_id.clone(),
                    op,
                });
                encodable(&message).map(|()| message)
            },
        )
    }

    /// Queues one management request and records its owner, for either kind.
    fn send_correlated(
        &self,
        host_id: &HostId,
        connection_number: DecimalU64,
        op: PendingOp,
        build: impl FnOnce(RequestId) -> Result<ClientMessage, SendError>,
    ) -> Result<RequestId, ManagementSendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            management,
            ..
        } = &mut *state;
        let slot = slots
            .get(&host_id.0)
            .ok_or(ManagementSendError::Transport(SendError::NotConnected))?;
        let now = Instant::now();
        let pending = management.entry(slot.generation).or_default();
        pending.retain(|_, owner| owner.expires > now);
        if pending.len() >= MAX_MANAGEMENT_REQUESTS {
            return Err(ManagementSendError::Busy);
        }
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = low_request(*next).map_err(ManagementSendError::Transport)?;
        let message = build(request).map_err(ManagementSendError::Transport)?;
        // The reader takes the same lock, so an immediate reply can't beat this owner.
        slot.tx
            .send(Outgoing::Message(message))
            .map_err(|_| ManagementSendError::Transport(SendError::NotConnected))?;
        pending.insert(
            request.0,
            PendingManagement {
                connection_number,
                op,
                expires: now + MANAGEMENT_DEADLINE,
            },
        );
        *next += 1;
        Ok(request)
    }

    /// Checks registration and installs correlation before the writer can expose the request.
    /// A queued request is not an acknowledgement from the daemon.
    pub fn send_selection(
        &self,
        host_id: &HostId,
        native_session: u64,
        mutation: String,
        build: impl FnOnce(RequestId) -> SetSelection,
    ) -> Result<RequestId, SelectionSendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host_id.0)
            .filter(|slot| slot.generation == native_session)
            .ok_or(SendError::NotConnected)?;
        let now = Instant::now();
        slot.expire_selections(now);
        if slot.selections.len() >= MAX_SELECTIONS {
            return Err(SelectionSendError::Busy);
        }
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = low_request(*next)?;
        let selection = build(request);
        let pending = PendingSelection {
            mutation,
            space: selection.space.clone(),
            key: selection.key.clone(),
            detail: false,
            related_watch: None,
            expires: now + SELECTION_DEADLINE,
        };
        let message = ClientMessage::SetSelection(selection);
        encodable(&message)?;
        slot.selections.insert(request.0, pending);
        if slot.tx.send(Outgoing::Message(message)).is_err() {
            slot.selections.remove(&request.0);
            return Err(SendError::NotConnected.into());
        }
        *next += 1;
        slot.kinds.insert(request.0, RequestKind::Selection);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    pub fn send_detail_selection(
        self: &Arc<Self>,
        host: &HostId,
        native_session: u64,
        mutation: String,
        token: String,
        build: impl FnOnce(RequestId) -> SelectDetailRow,
    ) -> Result<RequestId, String> {
        self.send_detail(host, native_session, mutation, token, |request| {
            ClientMessage::SelectDetailRow(build(request))
        })
    }

    pub fn send_related_selection(
        self: &Arc<Self>,
        host: &HostId,
        native_session: u64,
        mutation: String,
        token: String,
        build: impl FnOnce(RequestId) -> SelectRelatedDetail,
    ) -> Result<RequestId, String> {
        self.send_detail(host, native_session, mutation, token, |request| {
            ClientMessage::SelectRelatedDetail(build(request))
        })
    }

    fn send_detail(
        self: &Arc<Self>,
        host: &HostId,
        native_session: u64,
        mutation: String,
        token: String,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, String> {
        validate_detail_token(&token)?;
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host.0)
            .filter(|s| s.generation == native_session)
            .ok_or_else(|| SendError::NotConnected.to_string())?;
        slot.expire_selections(Instant::now());
        if slot.selections.len() >= MAX_SELECTIONS {
            return Err(SelectionSendError::Busy.to_string());
        }
        let next = next_requests.entry(host.0.clone()).or_insert(1);
        let request = low_request(*next).map_err(|e| e.to_string())?;
        let message = build(request);
        let (space, key, related) = match &message {
            ClientMessage::SelectDetailRow(row) => (row.space.clone(), row.key.clone(), false),
            ClientMessage::SelectRelatedDetail(link) => (link.space.clone(), String::new(), true),
            _ => unreachable!("not a detail request"),
        };
        let watch = slot
            .answered_watch(&space)
            .ok_or("no answered detail watch for this space")?;
        if slot
            .detail
            .iter()
            .chain(slot.related.iter())
            .any(|owner| owner.token == token)
        {
            return Err("that detail token is already in use".into());
        }
        encodable(&message).map_err(|e| e.to_string())?;
        let now = Instant::now();
        let pending = PendingSelection {
            mutation,
            space: space.clone(),
            key,
            expires: now + SELECTION_DEADLINE,
            detail: true,
            related_watch: related.then(|| RelatedReceiptWatch {
                watch,
                outbound: Arc::downgrade(self),
            }),
        };
        let owner = DetailOwner {
            token,
            space,
            watch,
            related,
            activation: request,
            until: now + DETAIL_DEADLINE,
            opened: false,
            receipt_sent: false,
            adopted: false,
            views: Vec::new(),
            result_kinds: BTreeMap::new(),
            last_call_id: 0,
            calls: BTreeMap::new(),
        };
        if slot.tx.send(Outgoing::Message(message)).is_err() {
            return Err(SendError::NotConnected.to_string());
        }
        slot.selections.insert(request.0, pending);
        *next += 1;
        let obsolete_related = slot.take_related();
        let obsolete_active = if related {
            slot.related = Some(owner);
            None
        } else {
            let obsolete = slot.take_detail();
            slot.detail = Some(owner);
            obsolete
        };
        let start_timer = !std::mem::replace(&mut slot.detail_timer, true);
        drop(state);
        if start_timer {
            let outbound = Arc::downgrade(self);
            let host = host.clone();
            thread::spawn(move || loop {
                let Some(outbound) = outbound.upgrade() else {
                    return;
                };
                let Some(until) = outbound.expire_detail(&host, native_session, Instant::now())
                else {
                    return;
                };
                drop(outbound);
                thread::sleep(until.saturating_duration_since(Instant::now()));
            });
        }
        for retirement in [obsolete_related, obsolete_active].into_iter().flatten() {
            let _ = retirement.enqueue();
        }
        Ok(request)
    }

    fn expire_detail(&self, host: &HostId, native_session: u64, now: Instant) -> Option<Instant> {
        let mut state = self.state();
        let slot = state
            .slots
            .get_mut(&host.0)
            .filter(|slot| slot.generation == native_session)?;
        let active = slot
            .detail
            .as_ref()
            .is_some_and(|owner| !owner.adopted && owner.until <= now);
        let related = slot
            .related
            .as_ref()
            .is_some_and(|owner| owner.until <= now);
        let retirements = [
            active.then(|| slot.take_detail()).flatten(),
            related.then(|| slot.take_related()).flatten(),
        ];
        let next = slot
            .detail
            .iter()
            .filter(|owner| !owner.adopted)
            .chain(slot.related.iter())
            .map(|owner| owner.until)
            .min();
        slot.detail_timer = next.is_some();
        drop(state);
        for retirement in retirements.into_iter().flatten() {
            let _ = retirement.enqueue();
        }
        next
    }

    pub fn detail_call(
        &self,
        host: &HostId,
        native_session: u64,
        space: String,
        token: String,
        call: DetailCall,
    ) -> Result<Option<RequestId>, String> {
        validate_detail_token(&token)?;
        if let DetailCall::RequestPanelRefresh {
            result_id,
            target_generation,
            provenance,
            ..
        } = &call
        {
            // A private handle names one target for its life, so its retry names no revision.
            check_refresh_retry(
                result_id.as_ref(),
                None,
                target_generation.as_ref(),
                *provenance,
            )?;
        }
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host.0)
            .filter(|slot| slot.generation == native_session);
        let matches = |owner: &DetailOwner| owner.space == space && owner.token == token;
        if matches!(call, DetailCall::Retire {}) {
            let retirement = slot.and_then(|slot| {
                if slot.related.as_ref().is_some_and(matches) {
                    slot.take_related()
                } else if slot.detail.as_ref().is_some_and(matches) {
                    slot.take_detail()
                } else {
                    None
                }
            });
            drop(state);
            if let Some(retirement) = retirement {
                retirement.enqueue().map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }
        let slot = slot.filter(|slot| slot.detail.as_ref().is_some_and(matches));
        let slot = slot.ok_or("detail modal is no longer owned by this registration")?;
        let watch = slot.answered_watch(&space);
        let current_watch = slot.current_watch(&space);
        let owner = slot.detail.as_mut().expect("matched owner");
        if matches!(call, DetailCall::Adopt {}) {
            let adoption_watch = if owner.related { current_watch } else { watch };
            if adoption_watch == Some(owner.watch)
                && owner.opened
                && owner.receipt_sent
                && !owner.views.is_empty()
                && (owner.adopted || owner.until > Instant::now())
            {
                owner.adopted = true;
                return Ok(None);
            }
            let retirement = slot.take_detail().expect("matched owner");
            drop(state);
            let _ = retirement.enqueue();
            return Err("detail modal is not ready to adopt".into());
        }
        if !owner.adopted || watch != Some(owner.watch) {
            return Err("detail modal is not adopted on the current watch".into());
        }
        let next = next_requests.entry(host.0.clone()).or_insert(1);
        let request = RequestId(low_request(*next).map_err(|e| e.to_string())?.0 | PRIVATE_REQUEST);
        let (call_id, message) = call.wire(request, space);
        let now = Instant::now();
        let target = DetailTarget::from_message(&message, now);
        if call_id <= owner.last_call_id {
            return Err("detail call IDs must increase".into());
        }
        if !owner.authorizes(&target) {
            return Err("the detail modal did not offer that panel or kind".into());
        }
        owner.expire_refreshes(now);
        if owner.calls.len() >= MAX_DETAIL_CALLS {
            return Err("too many pending detail calls".into());
        }
        encodable(&message).map_err(|e| e.to_string())?;
        owner.calls.insert(request.0, (call_id, target));
        owner.last_call_id = call_id;
        if !slot.enqueue(message, None) {
            let retirement = slot.take_detail().expect("matched owner");
            drop(state);
            let _ = retirement.enqueue();
            return Err(SendError::NotConnected.to_string());
        }
        *next += 1;
        Ok(Some(request))
    }

    pub fn retire_details(&self) {
        let retirements: Vec<_> = self
            .state()
            .slots
            .values_mut()
            .flat_map(|slot| {
                [slot.take_detail(), slot.take_related()]
                    .into_iter()
                    .flatten()
            })
            .collect();
        for retirement in retirements {
            let _ = retirement.enqueue();
        }
    }

    pub fn send_refresh(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> RequestPanelRefresh,
    ) -> Result<(), String> {
        if !valid_draw_token(&token) {
            return Err("the refresh token must be 32 lowercase hex digits".to_owned());
        }
        self.send_draw(host_id, native_session, token, |request| {
            DrawRequest::Refresh(build(request))
        })
    }

    pub fn send_emit(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> EmitEvent,
    ) -> Result<(), String> {
        if !valid_draw_token(&token) {
            return Err("the emit token must be 32 lowercase hex digits".to_owned());
        }
        self.send_draw(host_id, native_session, token, |request| {
            DrawRequest::Emit(build(request))
        })
    }

    /// Installs an operation-specific owner and enqueues under the same registration lock.
    /// Neither kind-table eviction nor another draw operation owns these requests.
    fn send_draw(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> DrawRequest,
    ) -> Result<(), String> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host_id.0)
            .filter(|slot| slot.generation == native_session)
            .ok_or_else(|| SendError::NotConnected.to_string())?;
        let request = low_request(next_requests.get(&host_id.0).copied().unwrap_or(1))
            .map_err(|e| e.to_string())?;
        let (operation, kind, space, panel, message) = match build(request) {
            DrawRequest::Refresh(refresh) => (
                DrawOperation::Refresh,
                "refresh",
                refresh.space.clone(),
                refresh.panel.clone(),
                ClientMessage::RequestPanelRefresh(refresh),
            ),
            DrawRequest::Emit(emit) => (
                DrawOperation::Emit,
                "emit",
                emit.space.clone(),
                emit.panel.clone(),
                ClientMessage::EmitEvent(emit),
            ),
        };
        let tx = &slot.tx;
        let owners = match operation {
            DrawOperation::Refresh => &mut slot.refreshes,
            DrawOperation::Emit => &mut slot.emits,
        };
        let now = Instant::now();
        owners.retain(|_, owner| owner.expires > now);
        if owners.values().any(|owner| owner.pending.token == token) {
            return Err(format!("that {kind} token is already in use"));
        }
        if owners.len() >= MAX_DRAW_REQUESTS {
            return Err(format!("too many pending panel {kind} requests"));
        }
        let pending = PendingDraw {
            request,
            native_session,
            space,
            panel,
            token,
        };
        public_panel(&message).map_err(|e| e.to_string())?;
        encodable(&message).map_err(|error| error.to_string())?;
        owners.insert(
            request.0,
            DrawOwner {
                pending,
                expires: now + DRAW_DEADLINE,
            },
        );
        if tx.send(Outgoing::Message(message)).is_err() {
            owners.remove(&request.0);
            return Err(SendError::NotConnected.to_string());
        }
        next_requests.insert(host_id.0.clone(), request.0 + 1);
        Ok(())
    }

    /// Sends the message `build` makes for a fresh request ID, and remembers its `kind`.
    pub fn send(
        &self,
        host_id: &HostId,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, SendError> {
        self.tracked(host_id, None, kind, build)
    }

    /// [`Outbound::send`] only through that session's connection, never the one after it.
    pub fn ask_in(
        &self,
        host_id: &HostId,
        native_session: u64,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, SendError> {
        self.tracked(host_id, Some(native_session), kind, build)
    }

    fn tracked(
        &self,
        host_id: &HostId,
        session: Option<u64>,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, SendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host_id.0)
            .filter(|slot| session.is_none_or(|session| slot.generation == session))
            .ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = low_request(*next)?;
        let message = build(request);
        public_panel(&message)?;
        encodable(&message)?;
        let watch = match &message {
            ClientMessage::WatchLayout(watch) => Some(watch.space.clone()),
            _ => None,
        };
        if watch.is_some() && slot.watches.len() == MAX_KINDS {
            return Err(SendError::Unencodable(
                "too many pending layout watches".into(),
            ));
        }
        // What a result is for is kept with it until it is answered, however many others come.
        let is_result = matches!(message, ClientMessage::GetPanelResult(_));
        if !slot.enqueue(message, Some(kind)) {
            return Err(SendError::NotConnected);
        }
        if let Some(space) = watch {
            slot.watches.insert(request.0, space);
        }
        *next += 1;
        if is_result {
            return Ok(request);
        }
        slot.kinds.insert(request.0, kind);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    /// Queues the messages `build` makes for a fresh request ID as one [`Batch`], holding the
    /// host's image budget until the batch is dropped, and remembers the request's `kind`. A host
    /// whose budget is taken refuses with [`SendError::ImageBusy`] before `build` runs.
    pub fn send_image(
        &self,
        host_id: &HostId,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> Vec<ClientMessage>,
    ) -> Result<RequestId, SendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            image_budgets,
            ..
        } = &mut *state;
        let slot = slots.get_mut(&host_id.0).ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        let budget = Arc::clone(image_budgets.entry(host_id.0.clone()).or_default());
        if budget
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(SendError::ImageBusy);
        }
        // From here, any early return drops the lease and so releases the budget.
        let lease = ImageLease(budget);
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = low_request(*next)?;
        let messages = build(request);
        for message in &messages {
            encodable(message)?;
        }
        let batch = Batch {
            messages,
            _image: Some(lease),
            retires_detail: false,
        };
        slot.tx
            .send(Outgoing::Batch(batch))
            .map_err(|_| SendError::NotConnected)?;
        *next += 1;
        slot.kinds.insert(request.0, kind);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    /// Sends every connected host a message that has no reply and stands for nothing kept here.
    pub fn tell_all(&self, message: &ClientMessage) {
        for slot in self.state().slots.values() {
            let _ = slot.tx.send(Outgoing::Message(message.clone()));
        }
    }

    /// Sends a message whose reply nobody routes.
    pub fn send_untracked(
        &self,
        host_id: &HostId,
        message: ClientMessage,
    ) -> Result<(), SendError> {
        self.untracked(host_id, None, message)
    }

    /// The same for a message that is of one session: it never goes through a later one of the
    /// host, though who sends it may not have heard yet that its own is over.
    pub fn send_in(
        &self,
        host_id: &HostId,
        native_session: u64,
        message: ClientMessage,
    ) -> Result<(), SendError> {
        self.untracked(host_id, Some(native_session), message)
    }

    fn untracked(
        &self,
        host_id: &HostId,
        session: Option<u64>,
        message: ClientMessage,
    ) -> Result<(), SendError> {
        encodable(&message)?;
        let mut state = self.state();
        let slot = state
            .slots
            .get_mut(&host_id.0)
            .filter(|slot| session.is_none_or(|session| slot.generation == session))
            .ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        let queued = !slot.receipts.is_empty();
        if slot.receipts.add(&message) {
            if queued || slot.receipts.is_empty() {
                return Ok(());
            }
            if slot.tx.send(Outgoing::Receipts).is_err() {
                slot.receipts = Receipts::default();
                return Err(SendError::NotConnected);
            }
            return Ok(());
        }
        let unwatch = matches!(message, ClientMessage::UnwatchLayout(_));
        let retires_detail = unwatch && (slot.detail.is_some() || slot.related.is_some());
        let item = if retires_detail {
            Outgoing::Batch(Batch {
                messages: vec![message],
                _image: None,
                retires_detail: true,
            })
        } else {
            Outgoing::Message(message)
        };
        let sent = slot.tx.send(item).is_ok();
        if unwatch && (sent || retires_detail) {
            slot.watch = None;
            slot.watches.clear();
            slot.end_detail();
            slot.end_related_watch();
        }
        if !sent && retires_detail {
            let closer = Arc::clone(&slot.closer);
            drop(state);
            if let Some(close) = closer.get() {
                close();
            }
        }
        sent.then_some(()).ok_or(SendError::NotConnected)
    }

    #[cfg(test)]
    pub(super) fn no_receipts(&self, host_id: &HostId) -> bool {
        let state = self.state();
        let slot = state.slots.get(&host_id.0);
        slot.is_none_or(|slot| slot.receipts.is_empty())
    }

    /// The ID of the host's next request: one with a lower ID was sent before now.
    pub fn next_request(&self, host_id: &HostId) -> RequestId {
        let next = self.state().next_requests.get(&host_id.0).copied();
        RequestId(next.unwrap_or(1))
    }

    pub fn kind_of(&self, host_id: &HostId, request: RequestId) -> Option<RequestKind> {
        let state = self.state();
        let slot = state.slots.get(&host_id.0)?;
        let result = slot.results.sent.get(&request.0).copied().flatten();
        result.or_else(|| slot.kinds.get(&request.0).copied())
    }

    #[cfg(test)]
    pub(super) fn set_next_request(&self, host_id: &HostId, request: RequestId) {
        self.state()
            .next_requests
            .insert(host_id.0.clone(), request.0);
    }
}

/// Proof that a session is registered. Dropping it unregisters the session, unless a newer one
/// has taken the host's slot.
pub struct Registration {
    outbound: Arc<Outbound>,
    host_id: HostId,
    generation: u64,
    closer: Arc<OnceLock<Closer>>,
}

impl Registration {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub(super) fn bind_closer(&self, closer: Closer) {
        let _ = self.closer.set(closer);
    }

    pub(super) fn close_link(&self) {
        if let Some(close) = self.closer.get() {
            close();
        }
    }

    fn slot<'a>(&self, state: &'a mut State) -> Option<&'a mut SessionSlot> {
        state
            .slots
            .get_mut(&self.host_id.0)
            .filter(|slot| slot.generation == self.generation)
    }

    /// Takes the request this registration's current session still owes a reply of one kind.
    fn take_pending(
        &self,
        state: &mut State,
        request: RequestId,
        kind: fn(&PendingOp) -> bool,
    ) -> Option<PendingManagement> {
        if !self.is_current(state) {
            return None;
        }
        let pending = state.management.get_mut(&self.generation)?;
        if !kind(&pending.get(&request.0)?.op) {
            return None;
        }
        pending.remove(&request.0)
    }

    pub(super) fn management_reply(
        &self,
        request: RequestId,
        outcome: impl FnOnce() -> Result<SpaceManagementOutcome, ManagementFailure>,
        emit: impl FnOnce(ManagementReply),
    ) -> bool {
        let mut state = self.outbound.state();
        let Some(pending) = self.take_pending(&mut state, request, PendingOp::is_space) else {
            return false;
        };
        if let PendingOp::Space(op) = &pending.op {
            if pending.expires > Instant::now() {
                emit(ManagementReply {
                    host_id: self.host_id.clone(),
                    connection_number: pending.connection_number,
                    request,
                    outcome: answer(outcome(), |result| space_matches(op, result)),
                });
            }
        }
        true
    }

    pub(super) fn plugin_reply(
        &self,
        request: RequestId,
        outcome: impl FnOnce() -> Result<PluginOutcome, ManagementFailure>,
        emit: impl FnOnce(PluginReply),
    ) -> bool {
        let mut state = self.outbound.state();
        let Some(pending) = self.take_pending(&mut state, request, PendingOp::is_plugin) else {
            return false;
        };
        if let PendingOp::Plugin(op) = &pending.op {
            if pending.expires > Instant::now() {
                emit(PluginReply {
                    host_id: self.host_id.clone(),
                    connection_number: pending.connection_number,
                    request,
                    outcome: answer(outcome(), |result| plugin_matches(op, result)),
                });
            }
        }
        true
    }

    pub(crate) fn watch_answer(&self, request: RequestId, space: &str) -> Option<DetailDelivery> {
        let mut state = self.outbound.state();
        let slot = self.slot(&mut state)?;
        if slot
            .watches
            .get(&request.0)
            .is_none_or(|expected| expected != space)
        {
            return None;
        }
        // A newer successful watch can supersede older unanswered watches on the daemon.
        slot.watches.retain(|id, _| *id > request.0);
        slot.watch = Some((request, space.to_owned()));
        slot.end_related_watch();
        slot.end_detail()
            .map(|owner| self.delivery(&owner, DetailEvent::State(Vec::new())))
    }

    pub(crate) fn watch_refused(&self, request: RequestId) -> bool {
        self.slot(&mut self.outbound.state())
            .is_some_and(|slot| slot.watches.remove(&request.0).is_some())
    }

    pub(super) fn watch_spaces(
        &self,
        spaces: &[combine_protocol::SpaceInfo],
    ) -> Option<DetailDelivery> {
        let mut state = self.outbound.state();
        let slot = self.slot(&mut state)?;
        let (_, watched) = slot.watch.as_ref()?;
        if spaces.iter().any(|space| space.id == *watched) {
            return None;
        }
        slot.watch = None;
        slot.end_related_watch();
        slot.end_detail()
            .map(|owner| self.delivery(&owner, DetailEvent::State(Vec::new())))
    }

    fn delivery(&self, owner: &DetailOwner, event: DetailEvent) -> DetailDelivery {
        DetailDelivery {
            outbound: Arc::downgrade(&self.outbound),
            watch: owner.watch,
            host: self.host_id.clone(),
            native_session: self.generation,
            space: owner.space.clone(),
            token: owner.token.clone(),
            activation: owner.activation,
            event,
        }
    }

    /// Captures the ordinary receipt independently of the optional, revocable modal owner.
    /// A related reply supplies its key; before then only the request and watch are known.
    pub(crate) fn take_selection_reply(
        &self,
        request: RequestId,
        identity: Option<(&str, &str, bool)>,
        detail_outcome: Option<DetailOutcome>,
    ) -> Option<(PendingSelection, Option<DetailDelivery>)> {
        let mut state = self.outbound.state();
        let slot = self.slot(&mut state)?;
        slot.expire_selections(Instant::now());
        let pending = slot.selections.get(&request.0)?;
        if pending
            .related_watch
            .as_ref()
            .is_some_and(|receipt| slot.current_watch(&pending.space) != Some(receipt.watch))
        {
            return None;
        }
        if let Some((space, key, detail)) = identity {
            if pending.detail != detail {
                return None;
            }
            let matches_key = if pending.related_watch.is_some() {
                matches!(key, "selected_issue" | "selected_pr")
            } else {
                pending.key == key
            };
            if pending.space != space || !matches_key {
                if !detail {
                    // Keep the existing one-answer behavior for ordinary selection.
                    slot.selections.remove(&request.0);
                }
                return None;
            }
        }
        let mut pending = slot
            .selections
            .remove(&request.0)
            .expect("matched selection");
        let owner = if pending.related_watch.is_some() {
            if let Some((_, key, _)) = identity {
                pending.key = key.to_owned();
            }
            &mut slot.related
        } else {
            &mut slot.detail
        };
        let admission = owner
            .as_mut()
            .filter(|owner| {
                owner.activation == request
                    && pending
                        .related_watch
                        .as_ref()
                        .is_none_or(|_| owner.until > Instant::now())
            })
            .map(|owner| {
                owner.opened = detail_outcome == Some(DetailOutcome::Opened);
                self.delivery(
                    owner,
                    DetailEvent::Admission {
                        mutation: pending.mutation.clone(),
                        request,
                        detail_outcome,
                    },
                )
            });
        Some((pending, admission))
    }

    #[cfg(test)]
    fn selection_reply(
        &self,
        request: RequestId,
        identity: Option<(&str, &str)>,
        emit: impl FnOnce(PendingSelection),
    ) {
        if let Some((pending, _)) = self.take_selection_reply(
            request,
            identity.map(|(space, key)| (space, key, false)),
            None,
        ) {
            emit(pending);
        }
    }

    pub(crate) fn detail_state(&self, snapshot: DetailModalState) -> Option<DetailDelivery> {
        let mut state = self.outbound.state();
        let slot = self.slot(&mut state)?;
        if !snapshot.views.is_empty()
            && slot.related.as_ref().is_some_and(|owner| {
                owner.activation == snapshot.activation
                    && owner.space == snapshot.space
                    && owner.opened
                    && owner.until > Instant::now()
                    && slot.current_watch(&owner.space) == Some(owner.watch)
            })
        {
            // The daemon commits replacement in its receipt/snapshot batch. Until that
            // snapshot, private operations still belong to the previous active owner.
            slot.end_detail();
            slot.detail = slot.related.take();
        }
        let owner = slot.detail.as_mut().filter(|owner| {
            owner.activation == snapshot.activation && owner.space == snapshot.space
        })?;
        owner
            .result_kinds
            .retain(|(panel, result), _| DetailOwner::offered(&snapshot.views, panel, *result));
        owner.views.clone_from(&snapshot.views);
        let delivery = self.delivery(owner, DetailEvent::State(snapshot.views));
        if owner.views.is_empty() {
            slot.end_detail();
        }
        Some(delivery)
    }

    pub(super) fn detail_reply(&self, reply: DetailReply) -> Option<DetailDelivery> {
        let mut state = self.outbound.state();
        let owner = self.slot(&mut state)?.detail.as_mut()?;
        owner.expire_refreshes(Instant::now());
        let request = reply.request();
        let (_, target) = owner.calls.get(&request.0)?;
        if !target.matches(&owner.space, &reply) {
            return None;
        }
        let (call_id, _) = owner.calls.remove(&request.0).expect("matched call");
        if let DetailReply::Result(result) = &reply {
            if let Some(kind) = result
                .kind_hash
                .as_ref()
                .filter(|_| DetailOwner::offered(&owner.views, &result.panel, result.result_id))
            {
                owner
                    .result_kinds
                    .insert((result.panel.clone(), result.result_id), kind.clone());
            }
        }
        Some(self.delivery(owner, DetailEvent::Reply { call_id, reply }))
    }

    pub(super) fn detail_error(
        &self,
        request: RequestId,
        code: ErrorCode,
        message: String,
    ) -> Option<DetailDelivery> {
        let mut state = self.outbound.state();
        let owner = self.slot(&mut state)?.detail.as_mut()?;
        owner.expire_refreshes(Instant::now());
        let (call_id, target) = owner.calls.remove(&request.0)?;
        Some(self.delivery(
            owner,
            DetailEvent::Error {
                call_id,
                operation: target.operation(),
                code,
                message,
            },
        ))
    }

    /// A wrong semantic tuple must not consume the live owner. An operational error only
    /// carries a request ID, so its space and panel come from that owner.
    pub(super) fn refresh_reply(
        &self,
        request: RequestId,
        identity: Option<(&str, &str)>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        self.draw_reply(
            DrawOperation::Refresh,
            request,
            identity.map(|(space, panel)| (space, Some(panel))),
            emit,
        )
    }

    pub(super) fn emit_reply(
        &self,
        request: RequestId,
        space: Option<&str>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        self.draw_reply(
            DrawOperation::Emit,
            request,
            space.map(|space| (space, None)),
            emit,
        )
    }

    fn draw_reply(
        &self,
        operation: DrawOperation,
        request: RequestId,
        identity: Option<(&str, Option<&str>)>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        let mut state = self.outbound.state();
        let Some(slot) = state
            .slots
            .get_mut(&self.host_id.0)
            .filter(|slot| slot.generation == self.generation)
        else {
            return false;
        };
        let owners = slot.draw_owners(operation);
        let now = Instant::now();
        owners.retain(|_, owner| owner.expires > now);
        let std::collections::btree_map::Entry::Occupied(owner) = owners.entry(request.0) else {
            return false;
        };
        let pending = &owner.get().pending;
        if identity.is_some_and(|(space, panel)| {
            pending.space != space || panel.is_some_and(|panel| pending.panel != panel)
        }) {
            return false;
        }
        emit(owner.remove().pending);
        true
    }

    /// Lets the next `get_panel_result` go once `message` answers one, whether or not anybody still
    /// wants the answer. Gives what that one was for.
    pub(super) fn result_answered(&self, message: &DaemonMessage) -> Option<RequestKind> {
        let request = match message {
            DaemonMessage::PanelResult(result) => result.request,
            DaemonMessage::Error(error) => error.request?,
            _ => return None,
        };
        let mut state = self.outbound.state();
        let slot = self.slot(&mut state)?;
        let kind = slot.results.sent.remove(&request.0)?;
        // It fails only when the writer is gone, and the session with it.
        slot.send_results();
        kind
    }

    /// What is written for an [`Outgoing::Receipts`]. The rest goes behind what was queued since.
    pub(super) fn take_receipts(&self) -> Vec<ClientMessage> {
        let mut state = self.outbound.state();
        let Some(slot) = self.slot(&mut state) else {
            return Vec::new();
        };
        let now = slot.receipts.take();
        if !slot.receipts.is_empty() {
            // It fails only when the writer is gone, and then this isn't called.
            let _ = slot.tx.send(Outgoing::Receipts);
        }
        now
    }

    /// Discards the failed item and everything behind it. Close the queue under the enqueue
    /// lock: a draw request sent during the failed write is either in this drain or refused.
    /// A reply for an earlier, successfully written request can still arrive.
    /// A lost retirement instead requires closing this link, even if its slot was replaced.
    pub(super) fn discard_failed_writes(
        &self,
        failed: Outgoing,
        queue: Receiver<Outgoing>,
    ) -> bool {
        let mut state = self.outbound.state();
        let mut slot = self.slot(&mut state);
        let mut close = slot
            .as_ref()
            .is_some_and(|slot| slot.detail.is_some() || slot.related.is_some());
        // What waits here would take the next ones in, and nobody writes them.
        if let Some(slot) = slot.as_mut() {
            slot.receipts = Receipts::default();
        }
        for item in std::iter::once(failed).chain(queue.try_iter()) {
            match item {
                Outgoing::Message(ClientMessage::RetireDetailModal(_)) => close = true,
                Outgoing::Message(
                    ClientMessage::SpaceManagement(_) | ClientMessage::PluginManagement(_),
                ) => close = true,
                Outgoing::Batch(batch) if batch.retires_detail => close = true,
                // The host never hears of it, so only the end of the session gives its place back.
                Outgoing::Message(ClientMessage::OpenStream(_)) => close = true,
                Outgoing::Message(ClientMessage::RequestPanelRefresh(refresh)) => {
                    if let Some(slot) = slot.as_mut() {
                        slot.refreshes.remove(&refresh.request.0);
                    }
                }
                Outgoing::Message(ClientMessage::EmitEvent(emit)) => {
                    if let Some(slot) = slot.as_mut() {
                        slot.emits.remove(&emit.request.0);
                    }
                }
                _ => {}
            }
        }
        drop(queue);
        close
    }

    fn is_current(&self, state: &State) -> bool {
        state
            .slots
            .get(&self.host_id.0)
            .is_some_and(|slot| slot.generation == self.generation)
    }

    /// Enqueues a notification only while this session still owns the host slot. Keep the lock
    /// through notification so a replacement cannot register and start replying first.
    pub(super) fn notify(&self, emit: impl FnOnce()) {
        let state = self.outbound.state();
        if self.is_current(&state) {
            emit();
        }
    }

    /// Removes the slot and announces its end before another session can register.
    pub(super) fn retire(
        &self,
        disconnected: impl FnOnce(),
        emit_management: impl Fn(ManagementReply),
    ) {
        self.retire_session(disconnected, emit_management, |_| {});
    }

    /// As [`Self::retire`], also telling the owners of unanswered plugin requests.
    pub(super) fn retire_session(
        &self,
        disconnected: impl FnOnce(),
        emit_management: impl Fn(ManagementReply),
        emit_plugin: impl Fn(PluginReply),
    ) {
        let mut state = self.outbound.state();
        if let Some(pending) = state.management.remove(&self.generation) {
            let now = Instant::now();
            for (request, owner) in pending {
                if owner.expires <= now {
                    continue;
                }
                let host_id = self.host_id.clone();
                let connection_number = owner.connection_number;
                let request = RequestId(request);
                match owner.op {
                    PendingOp::Space(_) => emit_management(ManagementReply {
                        host_id,
                        connection_number,
                        request,
                        outcome: Err(ManagementFailure::Disconnected),
                    }),
                    PendingOp::Plugin(_) => emit_plugin(PluginReply {
                        host_id,
                        connection_number,
                        request,
                        outcome: Err(ManagementFailure::Disconnected),
                    }),
                }
            }
        }
        if self.is_current(&state) {
            state.slots.remove(&self.host_id.0);
            disconnected();
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.retire(|| {}, |_| {});
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use combine_protocol::{ErrorMessage, ImageData, WatchLayout, WatchTerminals, MAX_FRAME_LEN};

    use super::super::testing::{host_id, HOST_A};
    use super::*;

    fn watch(request: RequestId) -> ClientMessage {
        ClientMessage::WatchTerminals(WatchTerminals { request })
    }

    #[test]
    fn a_replaced_registration_cannot_answer_a_management_request() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (first_tx, first_rx) = mpsc::channel();
        let first = outbound.register(&host, first_tx);
        let issue = |number| {
            outbound
                .send_management(
                    &host,
                    DecimalU64(number),
                    "core".into(),
                    SpaceManagementOp::Inventory {},
                )
                .unwrap()
        };
        let request = issue(1);
        assert!(matches!(
            first_rx.try_recv(),
            Ok(Outgoing::Message(ClientMessage::SpaceManagement(_)))
        ));
        let (second_tx, second_rx) = mpsc::channel();
        let second = outbound.register(&host, second_tx);
        // Real request IDs never repeat. Force a collision to test the registration check,
        // independently of the request counter.
        outbound.set_next_request(&host, request);
        assert_eq!(issue(2), request);
        assert!(matches!(
            second_rx.try_recv(),
            Ok(Outgoing::Message(ClientMessage::SpaceManagement(_)))
        ));

        let inventory = || Ok(SpaceManagementOutcome::Inventory { spaces: Vec::new() });
        assert!(!first.management_reply(request, inventory, |_| panic!("stale reply")));
        let (tx, rx) = mpsc::channel();
        first.retire(
            || panic!("no longer current"),
            |reply| tx.send(reply).unwrap(),
        );
        assert_eq!(
            rx.try_recv(),
            Ok(ManagementReply {
                host_id: host.clone(),
                connection_number: DecimalU64(1),
                request,
                outcome: Err(ManagementFailure::Disconnected),
            })
        );
        assert!(second.management_reply(request, inventory, |reply| tx.send(reply).unwrap()));
        assert_eq!(
            rx.try_recv(),
            Ok(ManagementReply {
                host_id: host,
                connection_number: DecimalU64(2),
                request,
                outcome: inventory(),
            })
        );
        assert!(!second.management_reply(request, inventory, |_| panic!("duplicate reply")));
    }

    #[test]
    fn an_expired_plugin_request_is_neither_answered_nor_reported() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let issue = || {
            let request = outbound
                .send_plugin_management(&host, DecimalU64(1), PluginOp::List {})
                .unwrap();
            let mut state = outbound.state();
            let pending = state
                .management
                .get_mut(&registration.generation)
                .and_then(|pending| pending.get_mut(&request.0))
                .unwrap();
            pending.expires = Instant::now();
            request
        };
        let listed = || {
            Ok(PluginOutcome::Listed {
                installed: Vec::new(),
                starters: Vec::new(),
                starters_missing: false,
                settings_unusable: false,
            })
        };
        let answered = issue();
        assert!(registration.plugin_reply(answered, listed, |_| panic!("expired reply")));
        issue();
        registration.retire_session(
            || {},
            |_| panic!("not a space request"),
            |_| panic!("expired request"),
        );
    }

    const TEST_DETAIL_TOKEN: &str = "0123456789abcdef0123456789abcdef";

    fn select_detail(
        outbound: &Arc<Outbound>,
        host: &HostId,
        registration: &Registration,
        queue: &Receiver<Outgoing>,
    ) -> RequestId {
        let watch = outbound
            .send(host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".into(),
                })
            })
            .unwrap();
        assert!(
            matches!(queue.try_recv().unwrap(), Outgoing::Message(ClientMessage::WatchLayout(m)) if m.request == watch)
        );
        registration.watch_answer(watch, "/work");
        let request = outbound
            .send_detail_selection(
                host,
                registration.generation(),
                "gesture-1".into(),
                TEST_DETAIL_TOKEN.into(),
                |request| {
                    SelectDetailRow::new(
                        request,
                        "/work".into(),
                        "selected_issue".into(),
                        combine_protocol::SelectionJson::new(r#"{"id":1}"#.into()).unwrap(),
                        "issues".into(),
                        1,
                        1,
                        0,
                        None,
                    )
                },
            )
            .unwrap();
        assert!(
            matches!(queue.try_recv().unwrap(), Outgoing::Message(ClientMessage::SelectDetailRow(m)) if m.request == request)
        );
        request
    }

    /// Opens a private view, and gives the name of its panel.
    fn opened_detail(
        outbound: &Arc<Outbound>,
        host: &HostId,
        registration: &Registration,
        rx: &Receiver<Outgoing>,
    ) -> &'static str {
        use combine_protocol::{PanelState, PluginPanel};

        let activation = select_detail(outbound, host, registration, rx);
        let panel = "@detail/1/0";
        registration
            .detail_state(DetailModalState {
                space: "/work".into(),
                activation,
                views: vec![DetailModalView {
                    panel: panel.into(),
                    title: "Detail".into(),
                    state: PanelState::Validated,
                    error: None,
                    plugin: PluginPanel {
                        reference: "gh@2/issue-detail".into(),
                        kind: None,
                        refresh: None,
                        manifest_hash: None,
                        announcement: None,
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: None,
                        worktree: None,
                        topics: None,
                    },
                }],
            })
            .unwrap();
        let (_, admission) = registration
            .take_selection_reply(
                activation,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        assert!(admission.unwrap().receipt_sent());
        panel
    }

    fn send_related(registration: &Registration, token: &str) -> Result<RequestId, String> {
        use combine_protocol::{RelatedDetailList, RelatedDetailLocator};
        registration.outbound.send_related_selection(
            &registration.host_id,
            registration.generation(),
            token.into(),
            token.into(),
            |request| {
                SelectRelatedDetail::new(
                    request,
                    "/work".into(),
                    "detail".into(),
                    17,
                    Some(19),
                    RelatedDetailLocator {
                        list: RelatedDetailList::Record,
                        index: 1,
                        source_activation: None,
                    },
                )
            },
        )
    }

    fn related_request(
        registration: &Registration,
        queue: &Receiver<Outgoing>,
        token: &str,
    ) -> RequestId {
        let request = send_related(registration, token).unwrap();
        assert!(matches!(queue.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SelectRelatedDetail(related)) if related.request == request
        ));
        request
    }

    fn related_snapshot(activation: RequestId, serial: u64) -> DetailModalState {
        DetailModalState {
            space: "/work".into(),
            activation,
            views: vec![DetailModalView {
                panel: format!("@detail/{serial}/0"),
                title: "Detail".into(),
                state: combine_protocol::PanelState::Untrusted,
                error: None,
                plugin: combine_protocol::PluginPanel {
                    reference: "github@2/issue-detail".into(),
                    kind: None,
                    manifest_hash: Some("aa".repeat(32)),
                    refresh: None,
                    announcement: None,
                    selection_empty: false,
                    failed_generation: None,
                    source_approval: None,
                    worktree: None,
                    topics: None,
                },
            }],
        }
    }

    #[test]
    fn related_ref_pending_owner_preserves_active() {
        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let active = select_detail(&outbound, &host, &registration, &rx);
        let (_, admission) = registration
            .take_selection_reply(
                active,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        assert!(admission.unwrap().receipt_sent());
        registration
            .detail_state(related_snapshot(active, 1))
            .unwrap();
        let call = |call| {
            outbound.detail_call(
                &host,
                registration.generation(),
                "/work".into(),
                TEST_DETAIL_TOKEN.into(),
                call,
            )
        };
        assert_eq!(call(DetailCall::Adopt {}).unwrap(), None);

        let token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let refused = related_request(&registration, &rx, token);
        assert!(registration
            .detail_state(related_snapshot(refused, 2))
            .is_none());
        let (pending, admission) = registration
            .take_selection_reply(refused, None, None)
            .unwrap();
        assert_eq!(pending.mutation, token);
        assert!(
            pending.key.is_empty(),
            "a source refusal has no derived key"
        );
        let admission = admission.unwrap();
        assert!(admission.receipt_sent());
        admission.retire();
        assert!(matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RetireDetailModal(retire)) if retire.activation == refused
        ));
        assert!(registration
            .detail_state(related_snapshot(refused, 2))
            .is_none());
        let request = call(DetailCall::ApprovePanel {
            call_id: 1,
            panel: "@detail/1/0".into(),
            manifest_hash: "aa".repeat(32),
        })
        .unwrap()
        .unwrap();
        assert!(matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::ApprovePanel(approval)) if approval.request == request
                && approval.panel == "@detail/1/0"
        ));
        assert!(
            rx.try_recv().is_err(),
            "a refused Ref must not fall back to plain selection"
        );
        drop(rx);
        assert!(send_related(&registration, token).is_err(), "closed writer");
        assert_eq!(
            call(DetailCall::Adopt {}).unwrap(),
            None,
            "failed send does not displace the active owner"
        );
    }

    #[test]
    fn related_ref_reply_after_supersession() {
        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let active = select_detail(&outbound, &host, &registration, &rx);
        registration
            .detail_state(related_snapshot(active, 1))
            .unwrap();

        let first = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let latest = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let obsolete = related_request(&registration, &rx, first);
        let current = related_request(&registration, &rx, latest);
        assert!(current.0 > obsolete.0 && obsolete.0 > active.0);
        assert!(matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RetireDetailModal(retire)) if retire.activation == obsolete
        ));
        let (pending, admission) = registration
            .take_selection_reply(
                obsolete,
                Some(("/work", "selected_pr", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        assert_eq!(pending.mutation, first);
        assert_eq!(pending.key, "selected_pr");
        assert!(
            admission.is_none(),
            "late authoritative selection is not presentation"
        );
        let retired = registration
            .detail_state(DetailModalState {
                space: "/work".into(),
                activation: active,
                views: Vec::new(),
            })
            .unwrap();
        assert_eq!(retired.token, TEST_DETAIL_TOKEN);
        assert!(registration
            .detail_state(related_snapshot(obsolete, 2))
            .is_none());
        for (token, serial) in [(TEST_DETAIL_TOKEN, 1), (first, 2)] {
            for call in [
                DetailCall::GetExecutionManifest {
                    call_id: 1,
                    panel: format!("@detail/{serial}/0"),
                },
                DetailCall::ApprovePanel {
                    call_id: 2,
                    panel: format!("@detail/{serial}/0"),
                    manifest_hash: "aa".repeat(32),
                },
            ] {
                assert!(outbound
                    .detail_call(
                        &host,
                        registration.generation(),
                        "/work".into(),
                        token.into(),
                        call
                    )
                    .is_err());
            }
        }

        for identity in [
            ("/other", "selected_issue", true),
            ("/work", "selected_issue", false),
            ("/work", "arbitrary", true),
        ] {
            assert!(registration
                .take_selection_reply(current, Some(identity), Some(DetailOutcome::Opened))
                .is_none());
        }
        let (pending, admission) = registration
            .take_selection_reply(
                current,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        assert_eq!(pending.mutation, latest);
        assert_eq!(pending.key, "selected_issue");
        assert!(admission.unwrap().receipt_sent());
        let mut foreign = related_snapshot(current, 3);
        foreign.space = "/other".into();
        assert!(registration.detail_state(foreign).is_none());
        let presented = registration
            .detail_state(related_snapshot(current, 3))
            .unwrap();
        assert_eq!(presented.token, latest);
        assert_eq!(presented.activation, current);

        let unavailable = related_request(&registration, &rx, first);
        let (_, admission) = registration
            .take_selection_reply(
                unavailable,
                Some(("/work", "selected_pr", true)),
                Some(DetailOutcome::Unavailable),
            )
            .unwrap();
        assert!(admission.unwrap().receipt_sent());
        assert!(registration
            .detail_state(related_snapshot(unavailable, 4))
            .is_none());
        assert!(
            presented.is_current(),
            "an unavailable outcome cannot consume the active owner"
        );

        let watch = outbound
            .send(&host, RequestKind::Layout, |request| {
                ClientMessage::WatchLayout(WatchLayout {
                    request,
                    space: "/work".into(),
                })
            })
            .unwrap();
        assert!(
            matches!(rx.try_recv().unwrap(), Outgoing::Message(ClientMessage::WatchLayout(m)) if m.request == watch)
        );
        registration.watch_answer(watch, "/work").unwrap();
        assert!(!presented.is_current());
        assert!(registration
            .detail_state(related_snapshot(unavailable, 4))
            .is_none());
        assert!(related_request(&registration, &rx, first).0 > watch.0);
    }

    #[test]
    fn detail_failed_retirement_enqueue_closes_only_the_captured_socket() {
        use std::io::{Read, Write};
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;

        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (mut native, mut daemon) = UnixStream::pair().unwrap();
        let read_limit = Some(Duration::from_secs(1));
        native.set_read_timeout(read_limit).unwrap();
        daemon.set_read_timeout(read_limit).unwrap();
        let (old_tx, old_rx) = mpsc::channel();
        let old = outbound.register(&host, old_tx);
        let closer = native.try_clone().unwrap();
        old.bind_closer(Arc::new(move || closer.shutdown(Shutdown::Both).unwrap()));
        select_detail(&outbound, &host, &old, &old_rx);
        // Leave the old transport live, but make its writer unable to take the retirement.
        drop(old_rx);
        let (new_tx, new_rx) = mpsc::channel();
        let new = outbound.register(&host, new_tx);
        let (mut replacement, mut replacement_daemon) = UnixStream::pair().unwrap();
        replacement.set_read_timeout(read_limit).unwrap();
        let closer = replacement.try_clone().unwrap();
        new.bind_closer(Arc::new(move || closer.shutdown(Shutdown::Both).unwrap()));
        let mut byte = [0];
        assert_eq!(
            daemon.read(&mut byte).unwrap(),
            0,
            "original writer stopped"
        );
        assert_eq!(
            native.read(&mut byte).unwrap(),
            0,
            "original reader stopped"
        );
        replacement_daemon.write_all(b"x").unwrap();
        replacement.read_exact(&mut byte).unwrap();
        select_detail(&outbound, &host, &new, &new_rx);
    }

    #[test]
    fn detail_unwatch_enqueue_failure_closes_the_owner_socket() {
        use std::io::Read;
        use std::net::Shutdown;
        use std::os::unix::net::UnixStream;

        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let (mut native, mut daemon) = UnixStream::pair().unwrap();
        native
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        daemon
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let closer = native.try_clone().unwrap();
        registration.bind_closer(Arc::new(move || closer.shutdown(Shutdown::Both).unwrap()));
        select_detail(&outbound, &host, &registration, &rx);
        drop(rx);
        assert_eq!(
            outbound.send_untracked(
                &host,
                ClientMessage::UnwatchLayout(combine_protocol::UnwatchLayout {},)
            ),
            Err(SendError::NotConnected)
        );
        assert_eq!(daemon.read(&mut [0]).unwrap(), 0, "original writer stopped");
        assert_eq!(native.read(&mut [0]).unwrap(), 0, "original reader stopped");
    }

    #[test]
    fn detail_unadopted_expiry_retires_at_five_seconds_but_keeps_ordinary_receipt() {
        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let before_enqueue = Instant::now();
        let request = select_detail(&outbound, &host, &registration, &rx);
        let after_enqueue = Instant::now();
        let until = outbound.state().slots[&host.0]
            .detail
            .as_ref()
            .unwrap()
            .until;
        assert!(until >= before_enqueue + Duration::from_secs(5));
        assert!(until <= after_enqueue + Duration::from_secs(5));
        let generation = registration.generation();
        assert_eq!(
            outbound.expire_detail(&host, generation, until - Duration::from_millis(1)),
            Some(until)
        );
        assert!(rx.try_recv().is_err());
        assert_eq!(outbound.expire_detail(&host, generation, until), None);
        assert_eq!(
            rx.recv_timeout(Duration::from_millis(250)).unwrap(),
            Outgoing::Message(ClientMessage::RetireDetailModal(RetireDetailModal {
                space: "/work".into(),
                activation: request,
            })),
        );
        // Exercise the receipt's cutoff with the same simulated time as modal expiry.
        outbound
            .state()
            .slots
            .get_mut(&host.0)
            .unwrap()
            .expire_selections(until);
        let (pending, admission) = registration
            .take_selection_reply(
                request,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        assert_eq!(pending.mutation, "gesture-1");
        assert!(
            admission.is_none(),
            "the late receipt can't create a new owner"
        );
        assert!(registration
            .take_selection_reply(
                request,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened)
            )
            .is_none());
        let barrier = outbound.send(&host, RequestKind::Terminals, watch).unwrap();
        assert_eq!(rx.try_recv().unwrap(), Outgoing::Message(watch(barrier)));
    }

    #[test]
    fn shed_detail_receipts_release_selection_capacity_on_the_same_registration() {
        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let session = registration.generation();
        let first = select_detail(&outbound, &host, &registration, &rx);
        let retire = |token: String, activation| {
            assert_eq!(
                outbound
                    .detail_call(&host, session, "/work".into(), token, DetailCall::Retire {})
                    .unwrap(),
                None
            );
            assert!(matches!(rx.try_recv().unwrap(),
                Outgoing::Message(ClientMessage::RetireDetailModal(m)) if m.activation == activation));
        };
        let gesture = |mutation: String, token| {
            outbound.send_detail_selection(&host, session, mutation, token, |request| {
                let row = selection(request);
                SelectDetailRow::new(
                    request,
                    row.space,
                    row.key,
                    row.value,
                    "issues".into(),
                    1,
                    1,
                    0,
                    None,
                )
            })
        };
        retire(TEST_DETAIL_TOKEN.into(), first);
        for n in 1..MAX_SELECTIONS {
            let token = format!("{n:032x}");
            let activation = gesture(n.to_string(), token.clone()).unwrap();
            assert!(matches!(rx.try_recv().unwrap(),
                Outgoing::Message(ClientMessage::SelectDetailRow(m)) if m.request == activation));
            retire(token, activation);
        }
        // All the selections were shed: retiring each modal must not discharge its receipt.
        assert_eq!(
            outbound.send_selection(&host, session, "full".into(), selection),
            Err(SelectionSendError::Busy)
        );
        assert!(rx.try_recv().is_err());
        let now = Instant::now();
        for pending in outbound
            .state()
            .slots
            .get_mut(&host.0)
            .unwrap()
            .selections
            .values_mut()
        {
            pending.expires = now;
        }
        let ordinary = outbound
            .send_selection(&host, session, "ordinary".into(), selection)
            .expect("selection capacity is reclaimed after the receipt deadline");
        assert_eq!(
            rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SetSelection(selection(ordinary)))
        );
        let new_token = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let resumed = gesture("new gesture".into(), new_token.into()).unwrap();
        assert!(matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SelectDetailRow(m)) if m.request == resumed && m.request.0 > first.0));
        let answer = |request| {
            registration.take_selection_reply(
                request,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
        };
        assert!(
            answer(first).is_none(),
            "the expired receipt cannot reach a new owner"
        );
        let (pending, admission) = answer(resumed).unwrap();
        assert_eq!(pending.mutation, "new gesture");
        let admission = admission.unwrap();
        assert_eq!(admission.activation, resumed);
        assert_eq!(admission.token, new_token);
        assert!(answer(resumed).is_none());
        assert!(
            rx.try_recv().is_err(),
            "capacity recovery must not replay anything"
        );
    }

    #[test]
    fn shed_private_refreshes_release_call_capacity_without_replaying() {
        use combine_protocol::{PanelRefreshRequested, PanelRefreshRequestedOutcome};

        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let panel = opened_detail(&outbound, &host, &registration, &rx);
        let call = |call| {
            outbound.detail_call(
                &host,
                registration.generation(),
                "/work".into(),
                TEST_DETAIL_TOKEN.into(),
                call,
            )
        };
        assert_eq!(call(DetailCall::Adopt {}).unwrap(), None);

        let refresh = |call_id| {
            call(DetailCall::RequestPanelRefresh {
                call_id,
                panel: panel.into(),
                result_id: Some(DecimalU64(17)),
                target_generation: None,
                provenance: PanelRefreshProvenance::Gesture,
            })
        };
        let limit = MAX_DETAIL_CALLS as u32;
        let mut requests = Vec::new();
        let started = Instant::now();
        for call_id in 1..=limit {
            let request = refresh(call_id).unwrap().unwrap();
            assert!(is_private_request(request));
            assert!(matches!(rx.try_recv().unwrap(),
                Outgoing::Message(ClientMessage::RequestPanelRefresh(m)) if m.request == request));
            requests.push(request);
        }
        assert_eq!(
            refresh(limit + 1).unwrap_err(),
            "too many pending detail calls"
        );
        let now = Instant::now();
        for (_, target) in outbound
            .state()
            .slots
            .get_mut(&host.0)
            .unwrap()
            .detail
            .as_mut()
            .unwrap()
            .calls
            .values_mut()
        {
            let DetailTarget::Refresh { expires, .. } = target else {
                panic!("a pending refresh")
            };
            assert!(*expires >= started + DRAW_DEADLINE && *expires <= now + DRAW_DEADLINE);
            *expires = now;
        }
        let current = refresh(limit + 1).unwrap().unwrap();
        assert!(matches!(rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RequestPanelRefresh(m)) if m.request == current));
        assert!(
            rx.try_recv().is_err(),
            "expired refreshes must not be replayed"
        );
        let reply = |request| {
            DetailReply::Refresh(PanelRefreshRequested {
                request,
                panel: panel.into(),
                space: "/work".into(),
                outcome: PanelRefreshRequestedOutcome::Admitted,
            })
        };
        assert!(registration.detail_reply(reply(requests[0])).is_none());
        assert!(registration
            .detail_error(requests[1], ErrorCode::InvalidRequest, "late".into())
            .is_none());
        let received = registration.detail_reply(reply(current)).unwrap();
        assert_eq!(received.token, TEST_DETAIL_TOKEN);
        assert!(
            matches!(received.event, DetailEvent::Reply { call_id, .. } if call_id == limit + 1)
        );
    }

    #[test]
    fn a_private_pull_takes_its_turn_and_goes_with_its_view() {
        let outbound = Arc::new(Outbound::default());
        let host = HostId("host".into());
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let panel = opened_detail(&outbound, &host, &registration, &rx);
        let detail = |call| {
            outbound.detail_call(
                &host,
                registration.generation(),
                "/work".into(),
                TEST_DETAIL_TOKEN.into(),
                call,
            )
        };
        assert_eq!(detail(DetailCall::Adopt {}).unwrap(), None);
        let private = |call_id| {
            detail(DetailCall::GetPanelResult {
                call_id,
                panel: panel.into(),
                result_id: DecimalU64(17),
            })
            .unwrap()
            .unwrap()
        };
        let public = || {
            outbound
                .send(&host, RequestKind::Panel, |request| {
                    ClientMessage::GetPanelResult(GetPanelResult {
                        request,
                        space: "/work".into(),
                        panel: "p".into(),
                        result_id: 1,
                    })
                })
                .unwrap()
        };
        let sent = || match rx.try_recv() {
            Ok(Outgoing::Message(ClientMessage::GetPanelResult(get))) => Some(get.request),
            Ok(other) => panic!("{other:?}"),
            Err(_) => None,
        };
        let answered = |request| {
            registration.result_answered(&DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::ResultGone,
                message: String::new(),
                request: Some(request),
                attachment: None,
            }));
        };
        let waiting = || {
            let state = outbound.state();
            state.slots[&host.0].results.waiting.len()
        };
        // The host may hold its requests back for long, so it never has all three.
        let first = [private(1), private(2)];
        let (kept, table) = (private(3), public());
        assert_eq!(
            [sent(), sent(), sent()],
            [first[0], first[1], table].map(Some)
        );
        assert_eq!((sent(), waiting()), (None, 1));
        answered(table);
        assert_eq!(sent(), None);
        let table = public();
        assert_eq!((sent(), sent()), (Some(table), None));
        answered(first[0]);
        assert_eq!((sent(), sent()), (Some(kept), None));
        let (_, _, last) = (private(4), private(5), public());
        assert_eq!((sent(), waiting()), (None, 3));
        // The view is closed: what it still wanted isn't asked for, but what was asked for counts.
        assert_eq!(detail(DetailCall::Retire {}).unwrap(), None);
        assert!(matches!(
            rx.try_recv(),
            Ok(Outgoing::Message(ClientMessage::RetireDetailModal(_)))
        ));
        // None of it stays behind while nothing is answered.
        assert_eq!((sent(), waiting()), (None, 1));
        answered(first[0]);
        assert_eq!(sent(), None, "one answer lets one go");
        answered(first[1]);
        assert_eq!((sent(), sent()), (Some(last), None));
    }

    #[test]
    fn a_views_waiting_pulls_go_however_it_ends() {
        type End = fn(&Arc<Outbound>, &Registration, &Receiver<Outgoing>);
        let ends: [(&str, End); 3] = [
            ("another space is watched", |outbound, registration, _| {
                let space = "/other".to_owned();
                let watch = |request| ClientMessage::WatchLayout(WatchLayout { request, space });
                let host = &registration.host_id;
                let watch = outbound.send(host, RequestKind::Layout, watch).unwrap();
                assert!(registration.watch_answer(watch, "/other").is_some());
            }),
            ("its space is gone", |_, registration, _| {
                assert!(registration.watch_spaces(&[]).is_some());
            }),
            (
                "another view takes its place",
                |outbound, registration, rx| {
                    let row = |request| {
                        let value = combine_protocol::SelectionJson::new("2".into()).unwrap();
                        let (space, key) = ("/work".into(), "selected_issue".into());
                        SelectDetailRow::new(
                            request,
                            space,
                            key,
                            value,
                            "issues".into(),
                            1,
                            1,
                            0,
                            None,
                        )
                    };
                    while rx.try_recv().is_ok() {}
                    let (host, token) = (&registration.host_id, "f".repeat(32));
                    let session = registration.generation();
                    outbound
                        .send_detail_selection(host, session, "gesture-2".into(), token, row)
                        .unwrap();
                },
            ),
        ];
        for (name, end) in ends {
            let outbound = Arc::new(Outbound::default());
            let host = HostId("host".into());
            let (tx, rx) = mpsc::channel();
            let registration = outbound.register(&host, tx);
            let panel = opened_detail(&outbound, &host, &registration, &rx);
            let detail = |call| {
                let (space, token) = ("/work".into(), TEST_DETAIL_TOKEN.into());
                outbound.detail_call(&host, registration.generation(), space, token, call)
            };
            detail(DetailCall::Adopt {}).unwrap();
            for call_id in 1..=5 {
                let (panel, result_id) = (panel.into(), DecimalU64(17));
                let pull = DetailCall::GetPanelResult {
                    call_id,
                    panel,
                    result_id,
                };
                detail(pull).unwrap();
            }
            let pulls = || {
                let state = outbound.state();
                let results = &state.slots[&host.0].results;
                (results.sent.len(), results.waiting.len())
            };
            assert_eq!(pulls(), (2, 3), "{name}");
            end(&outbound, &registration, &rx);
            // Those that were sent are still to be answered.
            assert_eq!(pulls(), (2, 0), "{name}");
        }
    }

    fn selection(request: RequestId) -> SetSelection {
        SetSelection {
            request,
            space: "/work".to_string(),
            key: "selected_issue".to_string(),
            value: combine_protocol::SelectionJson::new(
                r#"{"id":18446744073709551615}"#.to_string(),
            )
            .unwrap(),
            reason: combine_protocol::SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        }
    }

    #[test]
    fn selection_send_is_registration_fenced_and_registered_before_an_early_reply() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let old = outbound.register(&host, tx);
        let (tx, current_rx) = mpsc::channel();
        let current = outbound.register(&host, tx);
        assert_eq!(
            outbound.send_selection(&host, old.generation(), "old".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
        assert!(rx.try_recv().is_err());
        let request = outbound
            .send_selection(&host, current.generation(), "live".into(), selection)
            .unwrap();
        assert_eq!(
            current_rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SetSelection(selection(request)))
        );
        let mut mutations = Vec::new();
        old.selection_reply(request, None, |pending| mutations.push(pending.mutation));
        current.selection_reply(request, Some(("/work", "selected_issue")), |pending| {
            mutations.push(pending.mutation)
        });
        current.selection_reply(request, None, |pending| mutations.push(pending.mutation));
        assert_eq!(mutations, ["live"]);
        let request = outbound
            .send_selection(&host, current.generation(), "retire".into(), selection)
            .unwrap();
        current.retire(|| {}, |_| {});
        current.selection_reply(request, None, |_| panic!("retired correlation"));
        assert_eq!(
            outbound.send_selection(&host, current.generation(), "late".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
    }

    #[test]
    fn selection_correlation_is_capped_expires_on_send_and_demux_and_checks_identity() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        for n in 0..MAX_SELECTIONS {
            outbound
                .send_selection(&host, registration.generation(), n.to_string(), selection)
                .unwrap();
        }
        assert_eq!(
            outbound.send_selection(&host, registration.generation(), "over".into(), selection),
            Err(SelectionSendError::Busy)
        );
        let expire = || {
            let mut state = outbound.state();
            for pending in state
                .slots
                .get_mut(&host.0)
                .unwrap()
                .selections
                .values_mut()
            {
                pending.expires = Instant::now() - Duration::from_secs(1);
            }
        };
        expire();
        registration.selection_reply(RequestId(1), None, |_| panic!("expired reply"));
        assert!(outbound.state().slots[&host.0].selections.is_empty());
        let first = outbound
            .send_selection(
                &host,
                registration.generation(),
                "expired".into(),
                selection,
            )
            .unwrap();
        expire();
        let second = outbound
            .send_selection(&host, registration.generation(), "new".into(), selection)
            .unwrap();
        assert_eq!(outbound.state().slots[&host.0].selections.len(), 1);
        registration.selection_reply(first, None, |_| panic!("expired reply"));
        registration.selection_reply(second, Some(("/other", "selected_issue")), |_| {
            panic!("wrong space")
        });
        registration.selection_reply(second, None, |_| panic!("already consumed"));
        let third = outbound
            .send_selection(
                &host,
                registration.generation(),
                "wrong-key".into(),
                selection,
            )
            .unwrap();
        registration.selection_reply(third, Some(("/work", "selected_pr")), |_| {
            panic!("wrong key")
        });
        assert!(outbound.state().slots[&host.0].selections.is_empty());
    }

    #[test]
    fn a_failed_selection_encode_or_enqueue_leaves_no_correlation() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let too_big =
            outbound.send_selection(&host, registration.generation(), "big".into(), |request| {
                SetSelection {
                    space: "x".repeat(MAX_FRAME_LEN as usize + 1),
                    ..selection(request)
                }
            });
        assert!(matches!(
            too_big,
            Err(SelectionSendError::Transport(SendError::Unencodable(_)))
        ));
        assert!(rx.try_recv().is_err());
        assert!(outbound.state().slots[&host.0].selections.is_empty());
        drop(rx);
        assert_eq!(
            outbound.send_selection(&host, registration.generation(), "closed".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
        let state = outbound.state();
        assert!(state.slots[&host.0].selections.is_empty());
        assert!(!state.slots[&host.0]
            .kinds
            .values()
            .any(|kind| *kind == RequestKind::Selection));
    }

    #[test]
    fn kinds_are_capped_and_the_oldest_is_evicted() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let mut first = None;
        let mut last = None;
        for _ in 0..=MAX_KINDS {
            let request = outbound
                .send(&host, RequestKind::Terminals, watch)
                .expect("registered");
            first.get_or_insert(request);
            last = Some(request);
        }
        assert_eq!(outbound.kind_of(&host, first.expect("sent")), None);
        assert_eq!(
            outbound.kind_of(&host, last.expect("sent")),
            Some(RequestKind::Terminals)
        );
    }

    #[test]
    fn request_ids_are_not_reused_by_the_next_session() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let first = outbound.register(&host, tx);
        let one = outbound
            .send(&host, RequestKind::TerminalAction, watch)
            .expect("registered");
        drop(first);
        let (tx, _rx) = mpsc::channel();
        let _second = outbound.register(&host, tx);
        let two = outbound
            .send(&host, RequestKind::TerminalAction, watch)
            .expect("registered");
        assert_eq!((one, two), (RequestId(1), RequestId(2)));
        assert_eq!(
            outbound.kind_of(&host, one),
            None,
            "the old session's kinds went with it"
        );
        // Another host counts on its own.
        let other = host_id(super::super::testing::HOST_B);
        let (tx, _rx) = mpsc::channel();
        let _other = outbound.register(&other, tx);
        assert_eq!(
            outbound.send(&other, RequestKind::Terminals, watch),
            Ok(RequestId(1))
        );
    }

    fn image(request: RequestId) -> Vec<ClientMessage> {
        vec![
            watch(request),
            ClientMessage::ImageData(ImageData {
                request,
                bytes: vec![1, 2, 3],
            }),
        ]
    }

    #[test]
    fn an_image_is_one_batch_and_holds_the_budget_until_it_is_dropped() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let first = outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("queued");
        assert_eq!(
            outbound.kind_of(&host, first),
            Some(RequestKind::TerminalAction)
        );
        let mut built = false;
        assert_eq!(
            outbound.send_image(&host, RequestKind::TerminalAction, |request| {
                built = true;
                image(request)
            }),
            Err(SendError::ImageBusy)
        );
        assert!(!built, "a refused image isn't built");
        // Other traffic still goes, after the batch.
        let other = outbound
            .send(&host, RequestKind::Terminals, watch)
            .expect("sent");
        let batch = match rx.try_recv() {
            Ok(Outgoing::Batch(batch)) => batch,
            other => panic!("expected a batch, got {other:?}"),
        };
        assert_eq!(batch.messages(), image(first).as_slice());
        assert_eq!(rx.try_recv(), Ok(Outgoing::Message(watch(other))));
        assert_eq!(
            outbound.send_image(&host, RequestKind::TerminalAction, image),
            Err(SendError::ImageBusy),
            "taken off the queue but not yet written"
        );
        drop(batch);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the written batch released the budget");
    }

    #[test]
    fn a_dropped_queue_releases_the_image_budget() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("queued");
        // The session ends: its slot goes, and its writer drops the queue unwritten.
        drop(registration);
        drop(rx);
        let (tx, _rx) = mpsc::channel();
        let _next = outbound.register(&host, tx);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the dropped queue released the budget");
    }

    #[test]
    fn a_refused_image_releases_the_budget_and_another_host_has_its_own() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let space = "x".repeat(MAX_FRAME_LEN as usize);
        let refused = outbound.send_image(&host, RequestKind::TerminalAction, |request| {
            vec![ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })]
        });
        assert!(matches!(refused, Err(SendError::Unencodable(_))));
        assert!(rx.try_recv().is_err(), "nothing reached the writer");
        let _held = outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the refusal released the budget");
        let other = host_id(super::super::testing::HOST_B);
        let (tx, _rx_b) = mpsc::channel();
        let _other = outbound.register(&other, tx);
        outbound
            .send_image(&other, RequestKind::TerminalAction, image)
            .expect("host B's budget is its own");
        assert_eq!(
            outbound.send_image(&host_id("unregistered"), RequestKind::TerminalAction, image),
            Err(SendError::NotConnected)
        );
    }

    #[test]
    fn an_unencodable_message_is_refused_and_the_slot_keeps_working() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let space = "x".repeat(MAX_FRAME_LEN as usize);
        let refused = outbound.send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })
        });
        assert!(
            matches!(refused, Err(SendError::Unencodable(_))),
            "{refused:?}"
        );
        let untracked = outbound.send_untracked(
            &host,
            ClientMessage::WatchLayout(WatchLayout {
                request: RequestId(9),
                space,
            }),
        );
        assert!(matches!(untracked, Err(SendError::Unencodable(_))));
        assert!(rx.try_recv().is_err(), "nothing reached the writer");
        let sent = outbound
            .send(&host, RequestKind::Terminals, watch)
            .expect("the slot still works");
        assert_eq!(sent, RequestId(1));
        assert_eq!(rx.try_recv(), Ok(Outgoing::Message(watch(sent))));
    }
}
#[test]
fn v5_refresh_budget_expiry_and_failed_send_do_not_displace_paging() {
    use combine_protocol::{PanelRefreshProvenance, RequestPage};

    let outbound = Arc::new(Outbound::default());
    let host = HostId("host".to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    let registration = outbound.register(&host, tx);
    let page = |request| {
        ClientMessage::RequestPage(RequestPage {
            request,
            space: "/work".to_owned(),
            panel: "issues".to_owned(),
            cursor: "c2".to_owned(),
        })
    };
    let paging = outbound.send(&host, RequestKind::Panel, page).unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Message(page(paging)));

    let build = |request| RequestPanelRefresh {
        request,
        space: "/work".to_owned(),
        panel: "issues".to_owned(),
        result_id: Some(9),
        revision: None,
        target_generation: None,
        provenance: PanelRefreshProvenance::Gesture,
    };
    let send = |n: u64| {
        outbound.send_refresh(&host, registration.generation(), format!("{n:032x}"), build)
    };
    for n in 2..=5 {
        send(n).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RequestPanelRefresh(build(RequestId(n))))
        );
    }
    assert!(send(6).is_err());
    assert!(rx.try_recv().is_err());
    assert_eq!(outbound.kind_of(&host, paging), Some(RequestKind::Panel));
    outbound
        .state()
        .slots
        .get_mut(&host.0)
        .unwrap()
        .refreshes
        .get_mut(&2)
        .unwrap()
        .expires = Instant::now();
    assert!(!registration.refresh_reply(RequestId(2), None, |_| panic!("expired owner")));

    send(2).expect("the expired token and slot can be reused");
    assert_eq!(
        rx.try_recv().unwrap(),
        Outgoing::Message(ClientMessage::RequestPanelRefresh(build(RequestId(6))))
    );
    assert!(registration.refresh_reply(RequestId(3), Some(("/work", "issues")), |_| {}));
    drop(rx);
    assert!(send(7).is_err(), "writer dropped before enqueue");
    assert!(!registration.refresh_reply(RequestId(7), None, |_| panic!("send failed")));
    assert_eq!(outbound.kind_of(&host, paging), Some(RequestKind::Panel));
    assert_eq!(outbound.state().slots[&host.0].refreshes.len(), 3);
}

#[test]
fn e4_emit_owners_expire_and_release_failed_writes_without_displacing_other_operations() {
    use combine_protocol::{EventPayload, PanelRefreshProvenance, RequestPage};

    let outbound = Arc::new(Outbound::default());
    let host = HostId("host".to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    let registration = outbound.register(&host, tx);
    let send = |token: u64| {
        outbound.send_emit(
            &host,
            registration.generation(),
            format!("{token:032x}"),
            |request| EmitEvent {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: 17,
                target_generation: None,
                topic: "plugin/cards/chosen".to_owned(),
                payload: EventPayload::new("{}").unwrap(),
            },
        )
    };
    let page = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::RequestPage(RequestPage {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                cursor: "c2".to_owned(),
            })
        })
        .unwrap();
    outbound
        .send_refresh(
            &host,
            registration.generation(),
            format!("{:032x}", 1),
            |request| RequestPanelRefresh {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: Some(17),
                revision: None,
                target_generation: None,
                provenance: PanelRefreshProvenance::Gesture,
            },
        )
        .unwrap();
    for token in 1..=4 {
        send(token).unwrap();
    }
    assert!(send(5).unwrap_err().contains("too many pending"));
    assert_eq!(outbound.kind_of(&host, page), Some(RequestKind::Panel));
    assert!(!registration.emit_reply(page, None, |_| panic!("paging owner")));
    assert!(!registration.emit_reply(RequestId(2), None, |_| panic!("refresh owner")));
    assert!(!registration.refresh_reply(RequestId(3), None, |_| panic!("emit owner")));
    outbound
        .state()
        .slots
        .get_mut(&host.0)
        .unwrap()
        .emits
        .get_mut(&3)
        .unwrap()
        .expires = Instant::now();
    assert!(!registration.emit_reply(RequestId(3), None, |_| panic!("expired owner")));
    send(5).unwrap();

    for _ in 0..4 {
        rx.try_recv().unwrap();
    }
    let failed = rx.try_recv().unwrap();
    assert!(
        matches!(&failed, Outgoing::Message(ClientMessage::EmitEvent(emit)) if emit.request == RequestId(5))
    );
    registration.discard_failed_writes(failed, rx);
    assert!(
        registration.emit_reply(RequestId(4), Some("/work"), |_| {}),
        "a written request still owns its reply"
    );
    for request in 5..=7 {
        assert!(!registration.emit_reply(RequestId(request), None, |_| panic!("discarded owner")));
    }
    assert!(send(6).is_err(), "failed writer no longer accepts requests");
    assert!(outbound.state().slots[&host.0].emits.is_empty());
    assert!(registration.refresh_reply(RequestId(2), Some(("/work", "issues")), |_| {}));
}

#[test]
fn private_view_emits_are_refused_before_an_owner_or_request_id_is_taken() {
    use combine_protocol::EventPayload;

    let outbound = Arc::new(Outbound::default());
    let host = HostId("host".to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    let registration = outbound.register(&host, tx);
    let send = |panel: &str| {
        outbound.send_emit(
            &host,
            registration.generation(),
            format!("{:032x}", 1),
            |request| EmitEvent {
                request,
                space: "/work".to_owned(),
                panel: panel.to_owned(),
                result_id: 17,
                target_generation: None,
                topic: "plugin/cards/chosen".to_owned(),
                payload: EventPayload::new("{}").unwrap(),
            },
        )
    };
    let refused = send(&format!("{DETAIL_HANDLE_PREFIX}1/0")).unwrap_err();
    assert!(refused.contains("detail modal owner"), "{refused}");
    assert!(rx.try_recv().is_err(), "nothing reaches the writer");
    assert!(outbound.state().slots[&host.0].emits.is_empty());
    send("issues").unwrap();
    assert!(matches!(
        rx.try_recv().unwrap(),
        Outgoing::Message(ClientMessage::EmitEvent(emit)) if emit.request == RequestId(1)
    ));
}

//! Where a host's panel replies go, including refusals and the end of a session.

use super::outbound::{DetailDelivery, PendingDraw, PendingSelection};
use combine_protocol::{
    DaemonMessage, DetailModalView, DetailOutcome, ErrorCode, EventCursor, ExecutionManifest,
    FileBase, Files, Kind, PageRequested, Panel, PanelApproved, PanelClosed, PanelCreated,
    PanelPinned, PanelRefreshRequested, PanelRefreshRequestedOutcome, PanelReopened, PanelResult,
    RequestId, SelectionCleared, SelectionSetOutcome, SettingSaved, Snippet, WorktreeChosen,
    WorktreeCount, Worktrees,
};
use serde::Serialize;

/// Ordered, registration-scoped panel traffic, independent of the currently watched space.
#[derive(Debug, Clone)]
pub enum SessionPanels {
    List(combine_protocol::Panels),
    Reply(PanelReply),
    /// A panel's request thread as it is now.
    Thread(combine_protocol::PanelThreadPush),
    Append(combine_protocol::PanelResultAppend),
    /// The records a stream put in place of all records of a table or a category chart.
    Replace(combine_protocol::PanelResultReplace),
    /// Where the stream behind a chart or a table stands.
    StreamState(combine_protocol::PanelStreamState),
    SelectionReply {
        pending: PendingSelection,
        outcome: SelectionOutcome,
    },
    SelectionCleared(SelectionCleared),
    /// The view behind Reviews beside the watched space's local changes.
    Reviews(Box<combine_protocol::ChangesReviews>),
    DetailSelection {
        pending: PendingSelection,
        outcome: SelectionOutcome,
        admission: Option<DetailDelivery>,
    },
    Detail(DetailDelivery),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum DetailOperation {
    GetPanelResult,
    GetKind,
    GetExecutionManifest,
    ApprovePanel,
    RequestPanelRefresh,
    RequestPage,
}

#[derive(Debug, Clone)]
pub enum DetailEvent {
    Admission {
        mutation: String,
        request: RequestId,
        detail_outcome: Option<DetailOutcome>,
    },
    State(Vec<DetailModalView>),
    Reply {
        call_id: u32,
        reply: DetailReply,
    },
    Error {
        call_id: u32,
        operation: DetailOperation,
        code: ErrorCode,
        message: String,
    },
}

#[derive(Debug, Clone)]
pub enum DetailReply {
    Result(PanelResult),
    Kind(Kind),
    Manifest(ExecutionManifest),
    Approved(PanelApproved),
    Refresh(PanelRefreshRequested),
    Page(PageRequested),
}

pub(super) enum PanelTraffic {
    Detail(DetailReply),
    Ordinary(DaemonMessage),
}

impl PanelTraffic {
    /// Panel replies in the reserved native request range must never reach a public consumer,
    /// even when the registration no longer has an owner for them. Other protocols, including
    /// space management, do not use the panel's request range to choose a recipient.
    pub(super) fn classify(message: DaemonMessage) -> Self {
        use super::outbound::is_private_request;
        Self::Detail(match message {
            DaemonMessage::PanelResult(reply) if is_private_request(reply.request) => {
                DetailReply::Result(reply)
            }
            DaemonMessage::Kind(reply) if is_private_request(reply.request) => {
                DetailReply::Kind(reply)
            }
            DaemonMessage::ExecutionManifest(reply) if is_private_request(reply.request) => {
                DetailReply::Manifest(reply)
            }
            DaemonMessage::PanelApproved(reply) if is_private_request(reply.request) => {
                DetailReply::Approved(reply)
            }
            DaemonMessage::PanelRefreshRequested(reply) if is_private_request(reply.request) => {
                DetailReply::Refresh(reply)
            }
            DaemonMessage::PageRequested(reply) if is_private_request(reply.request) => {
                DetailReply::Page(reply)
            }
            ordinary => return Self::Ordinary(ordinary),
        })
    }
}

impl DetailReply {
    pub(super) fn request(&self) -> RequestId {
        match self {
            Self::Result(reply) => reply.request,
            Self::Kind(reply) => reply.request,
            Self::Manifest(reply) => reply.request,
            Self::Approved(reply) => reply.request,
            Self::Refresh(reply) => reply.request,
            Self::Page(reply) => reply.request,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshOutcome {
    Semantic(PanelRefreshRequestedOutcome),
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmitOutcome {
    Appended(EventCursor),
    Error { code: ErrorCode, message: String },
}

#[derive(Debug, Clone)]
pub enum SelectionOutcome {
    Semantic(SelectionSetOutcome),
    Unavailable { code: ErrorCode, message: String },
}

/// One thing a host's daemon said about a panel request, or the end of the session that could
/// still answer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelReply {
    Panel(Panel),
    /// The daemon sent a plugin panel's current result.
    Result(PanelResult),
    /// The daemon sent the definition for a requested kind hash.
    Kind(Kind),
    /// The daemon sent what approving a plugin panel would approve.
    Manifest(ExecutionManifest),
    /// The daemon recorded an approval.
    Approved(PanelApproved),
    /// The daemon closed a panel.
    Closed(PanelClosed),
    /// The daemon kept a scratch panel in the project.
    Pinned(PanelPinned),
    /// The daemon showed a closed panel again.
    Reopened(PanelReopened),
    /// The daemon made a panel and placed it.
    Created(PanelCreated),
    /// The daemon listed the project's Markdown files.
    Files(Files),
    /// The daemon said what a file panel's file is at the base commit.
    FileBase(FileBase),
    /// The daemon said what the lines a permalink names are.
    Snippet(Snippet),
    /// The daemon listed the worktrees of a space's repository.
    Worktrees(Worktrees),
    /// The daemon counted the files that differ in one.
    WorktreeCount(WorktreeCount),
    /// The daemon said what became of the choice of one.
    WorktreeChosen(WorktreeChosen),
    /// The daemon saved a space setting.
    SettingSaved(SettingSaved),
    /// The daemon stored a panel request or an action on a thread.
    ThreadDone(combine_protocol::PanelThreadDone),
    /// The daemon answered a `request_page`: refused, or how the page run ended.
    PageRequested(PageRequested),
    /// A View refresh's semantic reply or operational error, checked against its owner.
    Refresh {
        pending: PendingDraw,
        outcome: RefreshOutcome,
    },
    Emit {
        pending: PendingDraw,
        outcome: EmitOutcome,
    },
    /// The daemon refused a panel request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    /// The session ended, so replies to fetches still in flight will never come.
    Disconnected,
}

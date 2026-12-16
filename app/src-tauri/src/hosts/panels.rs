//! Where a host's panel replies go, including refusals and the end of a session.

use super::outbound::{PendingDraw, PendingSelection};
use combine_protocol::{
    ErrorCode, EventCursor, ExecutionManifest, Kind, PageRequested, Panel, PanelApproved,
    PanelClosed, PanelCreated, PanelPinned, PanelRefreshRequestedOutcome, PanelReopened,
    PanelResult, RequestId, SelectionCleared, SelectionSetOutcome, SettingSaved,
};

/// Ordered, registration-scoped panel traffic, independent of the currently watched space.
#[derive(Debug, Clone)]
pub enum SessionPanels {
    List(combine_protocol::Panels),
    Reply(PanelReply),
    Append(combine_protocol::PanelResultAppend),
    SelectionReply {
        pending: PendingSelection,
        outcome: SelectionOutcome,
    },
    SelectionCleared(SelectionCleared),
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
    /// The daemon saved a space setting.
    SettingSaved(SettingSaved),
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

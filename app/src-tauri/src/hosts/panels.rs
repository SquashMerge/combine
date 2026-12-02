//! Where a host's panel traffic goes besides the list: get_panel, get_panel_result, get_execution_manifest, approve_panel, close_panel, pin_panel and reopen_panel replies, and refusals.

use combine_protocol::{
    ErrorCode, ExecutionManifest, Panel, PanelApproved, PanelClosed, PanelPinned, PanelReopened,
    PanelResult, RequestId,
};

/// One thing a host's daemon said about a panel request, or the end of the session that could
/// still answer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelReply {
    Panel(Panel),
    /// The daemon sent a plugin panel's current result.
    Result(PanelResult),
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
    /// The daemon refused a panel request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    /// The session ended, so replies to fetches still in flight will never come.
    Disconnected,
}

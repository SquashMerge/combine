//! The native space-management invoke and receipt. Only the envelope uses camelCase;
//! the tagged op and result keep the daemon's field names, with `u64`s as decimal strings.

use std::sync::Arc;

use combine_protocol::{
    ClosePreviewTerminal, CloseRemainingTerminal, CloseTerminalOutcome, DependentTerminal,
    ErrorCode, HostId, ManagedSpace, ShellOutcome, SpaceDirectoryEntry, SpaceManagementOp,
    SpaceManagementOutcome, SpaceManagementRefusalCode, TermId,
};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Runtime, State};

use crate::hosts::model::{DecimalU64, ExpectedSession};
use crate::hosts::outbound::{ManagementFailure, ManagementReply, ManagementSendError, SendError};
use crate::hosts::service::{HostsService, SpaceManagementSink};

const MANAGEMENT_EVENT: &str = "herdr-space-management";

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub(super) enum IpcOp {
    Inventory {},
    Browse {
        path: String,
    },
    Create {
        folder: String,
        name: String,
    },
    Rename {
        space: String,
        name: String,
    },
    PreviewClose {
        space: String,
    },
    Close {
        space: String,
        offer: DecimalU64,
    },
    InspectSpace {
        space: String,
    },
    StartShell {
        space: String,
        offer: DecimalU64,
    },
    CheckEndRecovery {
        terminal: TermId,
        created_ms: DecimalU64,
    },
    PreviewEndRecovery {
        terminal: TermId,
        created_ms: DecimalU64,
    },
    ConfirmEndRecovery {
        terminal: TermId,
        folder: String,
        offer: DecimalU64,
    },
}

impl From<IpcOp> for SpaceManagementOp {
    fn from(op: IpcOp) -> Self {
        match op {
            IpcOp::Inventory {} => Self::Inventory {},
            IpcOp::Browse { path } => Self::Browse { path },
            IpcOp::Create { folder, name } => Self::Create { folder, name },
            IpcOp::Rename { space, name } => Self::Rename { space, name },
            IpcOp::PreviewClose { space } => Self::PreviewClose { space },
            IpcOp::Close { space, offer } => Self::Close {
                space,
                offer: offer.0,
            },
            IpcOp::InspectSpace { space } => Self::InspectSpace { space },
            IpcOp::StartShell { space, offer } => Self::StartShell {
                space,
                offer: offer.0,
            },
            IpcOp::CheckEndRecovery {
                terminal,
                created_ms,
            } => Self::CheckEndRecovery {
                terminal,
                created_ms: created_ms.0,
            },
            IpcOp::PreviewEndRecovery {
                terminal,
                created_ms,
            } => Self::PreviewEndRecovery {
                terminal,
                created_ms: created_ms.0,
            },
            IpcOp::ConfirmEndRecovery {
                terminal,
                folder,
                offer,
            } => Self::ConfirmEndRecovery {
                terminal,
                folder,
                offer: offer.0,
            },
        }
    }
}

#[derive(Clone, Serialize)]
struct IpcRemainingTerminal {
    id: TermId,
    created_ms: DecimalU64,
    name: String,
    outcome: CloseTerminalOutcome,
}

impl From<CloseRemainingTerminal> for IpcRemainingTerminal {
    fn from(terminal: CloseRemainingTerminal) -> Self {
        Self {
            id: terminal.id,
            created_ms: DecimalU64(terminal.created_ms),
            name: terminal.name,
            outcome: terminal.outcome,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum IpcResult {
    Inventory {
        spaces: Vec<ManagedSpace>,
    },
    Directory {
        path: String,
        parent: Option<String>,
        entries: Vec<SpaceDirectoryEntry>,
        truncated: bool,
    },
    Created {
        space: ManagedSpace,
        terminal: TermId,
    },
    Renamed {
        space: ManagedSpace,
    },
    RenameIncomplete {
        space: ManagedSpace,
        message: String,
    },
    ClosePreview {
        offer: DecimalU64,
        space: ManagedSpace,
        terminals: Vec<ClosePreviewTerminal>,
        dependents: Vec<DependentTerminal>,
    },
    Closed {
        space: ManagedSpace,
        ended_count: u32,
    },
    SpaceInspection {
        space: ManagedSpace,
        empty: bool,
        offer: Option<DecimalU64>,
    },
    ShellStarted {
        space: ManagedSpace,
        terminal: TermId,
    },
    EndRecovery {
        terminal: TermId,
        created_ms: DecimalU64,
        current: bool,
    },
    EndRecoveryPreview {
        terminal: TermId,
        offer: DecimalU64,
        dependents: Vec<DependentTerminal>,
    },
    EndRecoveryResult {
        terminal: TermId,
        ended: bool,
    },
    Refused {
        code: SpaceManagementRefusalCode,
        message: String,
    },
    CommitUnknown {
        space: ManagedSpace,
        message: String,
    },
    CreateIncomplete {
        space: ManagedSpace,
        shell: ShellOutcome,
        message: String,
    },
    StartShellIncomplete {
        space: ManagedSpace,
        shell: ShellOutcome,
        message: String,
    },
    CloseIncomplete {
        space: ManagedSpace,
        ended_count: u32,
        remaining: Vec<IpcRemainingTerminal>,
        message: String,
    },
}

impl From<SpaceManagementOutcome> for IpcResult {
    fn from(result: SpaceManagementOutcome) -> Self {
        use SpaceManagementOutcome as Wire;

        match result {
            Wire::Inventory { spaces } => Self::Inventory { spaces },
            Wire::Directory {
                path,
                parent,
                entries,
                truncated,
            } => Self::Directory {
                path,
                parent,
                entries,
                truncated,
            },
            Wire::Created { space, terminal } => Self::Created { space, terminal },
            Wire::ClosePreview {
                offer,
                space,
                terminals,
                dependents,
            } => Self::ClosePreview {
                offer: DecimalU64(offer),
                space,
                terminals,
                dependents,
            },
            Wire::Closed { space, ended_count } => Self::Closed { space, ended_count },
            Wire::SpaceInspection {
                space,
                empty,
                offer,
            } => Self::SpaceInspection {
                space,
                empty,
                offer: offer.map(DecimalU64),
            },
            Wire::ShellStarted { space, terminal } => Self::ShellStarted { space, terminal },
            Wire::EndRecovery {
                terminal,
                created_ms,
                current,
            } => Self::EndRecovery {
                terminal,
                created_ms: DecimalU64(created_ms),
                current,
            },
            Wire::EndRecoveryPreview {
                terminal,
                offer,
                dependents,
            } => Self::EndRecoveryPreview {
                terminal,
                offer: DecimalU64(offer),
                dependents,
            },
            Wire::EndRecoveryResult { terminal, ended } => {
                Self::EndRecoveryResult { terminal, ended }
            }
            Wire::Refused { code, message } => Self::Refused { code, message },
            Wire::CommitUnknown { space, message } => Self::CommitUnknown { space, message },
            Wire::CreateIncomplete {
                space,
                shell,
                message,
            } => Self::CreateIncomplete {
                space,
                shell,
                message,
            },
            Wire::Renamed { space } => Self::Renamed { space },
            Wire::RenameIncomplete { space, message } => Self::RenameIncomplete { space, message },
            Wire::StartShellIncomplete {
                space,
                shell,
                message,
            } => Self::StartShellIncomplete {
                space,
                shell,
                message,
            },
            Wire::CloseIncomplete {
                space,
                ended_count,
                remaining,
                message,
            } => Self::CloseIncomplete {
                space,
                ended_count,
                remaining: remaining.into_iter().map(Into::into).collect(),
                message,
            },
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
enum Effect {
    NotSent,
    Unknown,
}

#[derive(Clone, Serialize)]
#[serde(untagged)]
enum FailureCode {
    Native(&'static str),
    Daemon(ErrorCode),
}

#[derive(Clone, Serialize)]
pub(super) struct IpcFailure {
    code: FailureCode,
    effect: Effect,
    message: String,
}

impl IpcFailure {
    pub(super) fn not_sent(error: ManagementSendError) -> Self {
        let (code, message) = match error {
            ManagementSendError::SessionChanged => (
                "host_changed",
                "the selected host's connection or backend instance changed".into(),
            ),
            ManagementSendError::UnsupportedHost => (
                "unsupported_host",
                "the selected host does not use herdr-core".into(),
            ),
            ManagementSendError::InstanceUnavailable => (
                "unavailable",
                "the selected host has no confirmed herdr-core instance".into(),
            ),
            // Both kinds count toward one limit.
            ManagementSendError::Busy => (
                "busy",
                "too many space or plugin requests are pending".into(),
            ),
            ManagementSendError::Transport(error) => (
                match error {
                    SendError::Unencodable(_) => "invalid_request",
                    _ => "unavailable",
                },
                error.to_string(),
            ),
        };
        Self {
            code: FailureCode::Native(code),
            effect: Effect::NotSent,
            message,
        }
    }

    /// `kind` names the request in the message: space or plugin.
    pub(super) fn unknown(error: ManagementFailure, kind: &str) -> Self {
        let (code, message) = match error {
            ManagementFailure::Daemon { code, message } => (FailureCode::Daemon(code), message),
            ManagementFailure::MalformedReply => (
                FailureCode::Native("malformed_reply"),
                format!("the daemon sent an invalid {kind} management reply"),
            ),
            ManagementFailure::Disconnected => (
                FailureCode::Native("disconnected"),
                "the selected host disconnected before replying".into(),
            ),
        };
        Self {
            code,
            effect: Effect::Unknown,
            message,
        }
    }
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum IpcOutcome<T> {
    Result(T),
    Failure(IpcFailure),
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct IpcReceipt<T> {
    pub(super) host_id: HostId,
    pub(super) connection_number: DecimalU64,
    pub(super) request: DecimalU64,
    #[serde(flatten)]
    pub(super) outcome: IpcOutcome<T>,
}

struct TauriSpaceManagementSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> SpaceManagementSink for TauriSpaceManagementSink<R> {
    fn management_reply(&self, reply: ManagementReply) {
        let receipt = IpcReceipt {
            host_id: reply.host_id,
            connection_number: reply.connection_number,
            request: reply.request.into(),
            outcome: match reply.outcome {
                Ok(result) => IpcOutcome::Result(IpcResult::from(result)),
                Err(error) => IpcOutcome::Failure(IpcFailure::unknown(error, "space")),
            },
        };
        let _ = self.0.emit(MANAGEMENT_EVENT, receipt);
    }
}

pub(super) fn sink<R: Runtime>(app: AppHandle<R>) -> Arc<dyn SpaceManagementSink> {
    Arc::new(TauriSpaceManagementSink(app))
}

#[tauri::command]
pub(super) fn manage_herdr_spaces(
    service: State<'_, HostsService>,
    host_id: HostId,
    expected: ExpectedSession,
    op: IpcOp,
) -> Result<DecimalU64, IpcFailure> {
    service
        .manage_spaces(&host_id, &expected, op.into())
        .map(Into::into)
        .map_err(IpcFailure::not_sent)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_full_queue_is_not_blamed_on_one_kind_of_request() {
        let failure = IpcFailure::not_sent(ManagementSendError::Busy);
        assert_eq!(
            failure.message,
            "too many space or plugin requests are pending"
        );
    }
}

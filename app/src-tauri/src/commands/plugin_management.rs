//! The native plugin-management invoke and receipt, shaped like space management: a camelCase
//! envelope around the daemon's tagged op and result, with `u64`s as decimal strings.

use std::sync::Arc;

use combine_protocol::{HostId, PluginOp, PluginOutcome, PluginReview, UpdatedPanels};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::{AppHandle, Emitter, Runtime, State};

use super::space_management::{IpcFailure, IpcOutcome, IpcReceipt};
use crate::hosts::model::{DecimalU64, ExpectedSession};
use crate::hosts::outbound::{ManagementSendError, PluginReply, SendError};
use crate::hosts::service::{HostsService, PluginManagementSink};

const PLUGIN_EVENT: &str = "plugin-management";

/// Reads the webview's op with the daemon's own strict decoder, once the offer is a number
/// again. Its limits, the folder path's 4,096 bytes among them, are refused here: the daemon
/// closes the link on a frame over one.
fn plugin_op(mut op: Value) -> Result<PluginOp, serde_json::Error> {
    if let Some(offer) = op.get_mut("offer") {
        *offer = DecimalU64::deserialize(&*offer)?.0.into();
    }
    serde_json::from_value(op)
}

#[derive(Clone, Serialize)]
#[serde(untagged)]
enum IpcResult {
    Review {
        r#type: &'static str,
        offer: Option<DecimalU64>,
        review: Box<PluginReview>,
        updated_panels: Option<UpdatedPanels>,
    },
    AsSent(PluginOutcome),
}

impl From<PluginOutcome> for IpcResult {
    fn from(result: PluginOutcome) -> Self {
        match result {
            PluginOutcome::Review {
                offer,
                review,
                updated_panels,
            } => Self::Review {
                r#type: "review",
                offer: offer.map(DecimalU64),
                review,
                updated_panels,
            },
            other => Self::AsSent(other),
        }
    }
}

struct TauriPluginManagementSink<R: Runtime>(AppHandle<R>);

impl<R: Runtime> PluginManagementSink for TauriPluginManagementSink<R> {
    fn plugin_reply(&self, reply: PluginReply) {
        let receipt = IpcReceipt {
            host_id: reply.host_id,
            connection_number: reply.connection_number,
            request: reply.request.into(),
            outcome: match reply.outcome {
                Ok(result) => IpcOutcome::Result(IpcResult::from(result)),
                Err(error) => IpcOutcome::Failure(IpcFailure::unknown(error, "plugin")),
            },
        };
        let _ = self.0.emit(PLUGIN_EVENT, receipt);
    }
}

pub(super) fn sink<R: Runtime>(app: AppHandle<R>) -> Arc<dyn PluginManagementSink> {
    Arc::new(TauriPluginManagementSink(app))
}

#[tauri::command]
pub(super) fn manage_plugins(
    service: State<'_, HostsService>,
    host_id: HostId,
    expected: ExpectedSession,
    op: Value,
) -> Result<DecimalU64, IpcFailure> {
    let op = plugin_op(op).map_err(|error| {
        let error = SendError::Unencodable(error.to_string());
        IpcFailure::not_sent(ManagementSendError::Transport(error))
    })?;
    service
        .manage_plugins(&host_id, &expected, op)
        .map(Into::into)
        .map_err(IpcFailure::not_sent)
}

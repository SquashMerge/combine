//! `send_prompt`: `terminal.send` with text only, never `if`, `force`, `wait` or `caller`.
//!
//! The core pastes the text and submits it as a person would, and refuses with `blocked` when
//! the program is blocked at its check just before the paste. Nothing here forces past that.

use std::time::Duration;

use combine_protocol::TermId;
use serde_json::{json, Value};

use super::connection::CallError;
use crate::ports::{BackendError, BackendResult, Blocked, PromptOutcome};

/// How long a send may wait for its reply: the core pastes, then waits for the program.
pub(super) const SEND_TIMEOUT: Duration = Duration::from_secs(90);

/// The `hello` feature a core lists when it rechecks status before the submit key. No core
/// names it yet; the name is Combine's until one does.
pub(super) const SUBMIT_GUARD_FEATURE: &str = "submit_guard";

/// The request body: the terminal and the text, nothing else.
pub(super) fn params(address: &str, text: &str) -> Value {
    json!({"terminal": address, "text": text})
}

/// The answer to `terminal.send`.
pub(super) fn outcome(
    reply: Result<Value, CallError>,
    id: &TermId,
) -> BackendResult<PromptOutcome> {
    match reply {
        // `false`: the program reports its status and reported no work within a few seconds.
        Ok(result) if result.get("started") == Some(&Value::Bool(false)) => {
            Ok(PromptOutcome::Unsubmitted)
        }
        Ok(result) => Ok(PromptOutcome::Sent {
            turn: result.get("turn").and_then(Value::as_u64).unwrap_or(0),
        }),
        Err(CallError::Rpc(error)) => match error.kind.as_deref() {
            Some("blocked") => Ok(PromptOutcome::Held(Blocked)),
            Some("not_found") => Err(BackendError::UnknownTerminal(id.clone())),
            Some("finished") => Err(BackendError::InvalidRequest(
                "the terminal's program has finished".to_string(),
            )),
            Some("machine_unknown") => Err(BackendError::RemoteTerminal(id.clone())),
            _ => Err(error.to_failure()),
        },
        Err(error) => Err(error.to_failure()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::jsonrpc::RpcError;
    use super::*;

    fn id() -> TermId {
        TermId("hc:t7".to_string())
    }

    fn rejected(kind: Option<&str>) -> Result<Value, CallError> {
        Err(CallError::Rpc(RpcError {
            code: -32000,
            message: "no".to_string(),
            kind: kind.map(str::to_string),
        }))
    }

    #[test]
    fn params_carry_terminal_and_text_only() {
        let params = params("t7", "one\ntwo");
        assert_eq!(params, json!({"terminal": "t7", "text": "one\ntwo"}));
        let keys: Vec<&String> = params.as_object().expect("an object").keys().collect();
        assert_eq!(keys, ["terminal", "text"]);
    }

    #[test]
    fn answers_map_to_prompt_outcomes() {
        let id = id();
        assert_eq!(
            outcome(Ok(json!({"turn": 4, "status": "idle"})), &id),
            Ok(PromptOutcome::Sent { turn: 4 })
        );
        assert_eq!(
            outcome(Ok(json!({"started": true})), &id),
            Ok(PromptOutcome::Sent { turn: 0 })
        );
        assert_eq!(
            outcome(Ok(json!({"started": null, "turn": 2})), &id),
            Ok(PromptOutcome::Sent { turn: 2 })
        );
        assert_eq!(
            outcome(
                Ok(json!({"started": false, "status": "idle", "turn": 2})),
                &id
            ),
            Ok(PromptOutcome::Unsubmitted)
        );
        assert_eq!(
            outcome(rejected(Some("blocked")), &id),
            Ok(PromptOutcome::Held(Blocked))
        );
        assert_eq!(
            outcome(rejected(Some("not_found")), &id),
            Err(BackendError::UnknownTerminal(id.clone()))
        );
        assert!(matches!(
            outcome(rejected(Some("finished")), &id),
            Err(BackendError::InvalidRequest(_))
        ));
        assert_eq!(
            outcome(rejected(Some("machine_unknown")), &id),
            Err(BackendError::RemoteTerminal(id.clone()))
        );
        for kind in [
            Some("cancelled"),
            Some("unavailable"),
            Some("config"),
            Some("invalid_params"),
            Some("status_mismatch"),
            None,
        ] {
            assert!(
                matches!(outcome(rejected(kind), &id), Err(BackendError::Failed(_))),
                "{kind:?}"
            );
        }
        assert!(matches!(
            outcome(Err(CallError::Failed("timed out".to_string())), &id),
            Err(BackendError::Failed(_))
        ));
    }
}

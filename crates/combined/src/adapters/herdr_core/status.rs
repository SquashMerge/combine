//! A program's own status (OSC 7501 root record), title and turn, read from what the core
//! sends. Everything parses leniently from JSON values, so a malformed report never costs a
//! terminal its place in the list.
//!
//! The shapes are the committed capture's (`fixtures/`): a `status` event's data is
//! `{"records":{…},"reported":true,"status":{…}|null}`, a `turn` event's is
//! `{"state":…,"turn":n}` and a `title` event's is `{"title":"…"}`. Only the root `status`
//! counts; `records` and `reported` are never read.

use serde_json::Value;

use crate::model::{AgentKind, AgentState, AgentStatus};

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .map(str::to_string)
}

/// The status in a core's `status` record; `None` unless it is an object with a string `state`.
pub(super) fn agent_from(
    status: &Value,
    turn: u64,
    changed_ms: Option<u64>,
) -> Option<AgentStatus> {
    let word = status.get("state")?.as_str()?;
    let (state, unknown) = match word {
        "idle" => (AgentState::Idle, None),
        "working" => (AgentState::Working, None),
        "done" => (AgentState::Done, None),
        "blocked" => (AgentState::Blocked, None),
        "error" => (AgentState::Error, None),
        other => (AgentState::Unknown, Some(other.trim())),
    };
    let mut agent = AgentStatus::new(state);
    agent.word = unknown.filter(|word| !word.is_empty()).map(str::to_string);
    agent.kind = match status.get("kind").and_then(Value::as_str) {
        Some("permission") => Some(AgentKind::Permission),
        Some("question") => Some(AgentKind::Question),
        Some("auth") => Some(AgentKind::Auth),
        _ => None,
    };
    agent.progress = status
        .get("progress")
        .and_then(Value::as_u64)
        .and_then(|progress| u8::try_from(progress).ok())
        .filter(|progress| *progress <= 100);
    agent.msg = text(status, "msg");
    agent.title = text(status, "title");
    agent.app = text(status, "app");
    agent.turn = turn;
    agent.changed_ms = changed_ms;
    agent.normalize();
    Some(agent)
}

/// A `status` event's root record: `Some(None)` for a `null` status (the program has none),
/// `None` when the line carries no readable status: an object with a string `state` is one.
pub(super) fn status_event(data: &Value) -> Option<Option<&Value>> {
    match data.get("status")? {
        Value::Null => Some(None),
        record if record.get("state").is_some_and(Value::is_string) => Some(Some(record)),
        _ => None,
    }
}

/// A `turn` event's count.
pub(super) fn turn_event(data: &Value) -> Option<u64> {
    data.get("turn")?.as_u64()
}

/// A `title` event's title: `Some(None)` for an empty one.
pub(super) fn title_event(data: &Value) -> Option<Option<String>> {
    let title = data.get("title")?.as_str()?;
    Some((!title.is_empty()).then(|| title.to_string()))
}

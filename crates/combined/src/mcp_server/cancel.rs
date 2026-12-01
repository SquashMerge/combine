//! The server loop's read of an incoming MCP message, for cancellation. A
//! `notifications/cancelled` is acted on at once and never queued; every other message is queued
//! with the request id it carries, so a later cancel can find it.
//!
//! It is one typed, bounded parse into borrowed `RawValue` and `Cow` fields, after the same
//! nesting scan the tool thread runs. Nothing here builds a JSON tree: `reason` and `_meta` are
//! skipped by serde_json, never copied or logged.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::jsonrpc::{echoable_id, nests_deeper_than, present};
use super::MCP_MAX_DEPTH;

/// What the server loop does with one incoming message.
#[derive(Debug, PartialEq, Eq)]
pub enum Prescan {
    /// A cancel for the request whose id has this raw JSON text.
    Cancel(String),
    /// A cancel that names no usable id: consumed, never queued and never answered.
    IgnoredCancel,
    /// Anything else. `id` is the raw JSON text of a request's id, `None` for a notification, a
    /// response or a message the tool thread will refuse.
    Queue { id: Option<String> },
}

/// The fields of a message the loop reads. A repeated key fails the parse.
#[derive(Deserialize)]
struct LoopEnvelope<'a> {
    #[serde(borrow, default)]
    jsonrpc: Option<Cow<'a, str>>,
    #[serde(borrow, default, deserialize_with = "present")]
    id: Option<&'a RawValue>,
    #[serde(borrow, default)]
    method: Option<Cow<'a, str>>,
    #[serde(borrow, default)]
    params: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct CancelParams<'a> {
    #[serde(rename = "requestId", borrow, default, deserialize_with = "present")]
    request_id: Option<&'a RawValue>,
}

fn is_object(text: &str) -> bool {
    text.trim_start().starts_with('{')
}

/// Reads `message` for the server loop. A message the tool thread must refuse (too deep, or not
/// an object with unique keys) is queued with no id, so it is answered as it always was.
pub fn prescan(message: &str) -> Prescan {
    let unreadable = Prescan::Queue { id: None };
    if !is_object(message) || nests_deeper_than(message, MCP_MAX_DEPTH) {
        return unreadable;
    }
    let Ok(envelope) = serde_json::from_str::<LoopEnvelope<'_>>(message) else {
        return unreadable;
    };
    let is_cancel = envelope.id.is_none()
        && envelope.jsonrpc.as_deref() == Some("2.0")
        && envelope.method.as_deref() == Some("notifications/cancelled");
    if is_cancel {
        return cancelled(envelope.params);
    }
    let id = match (envelope.id, &envelope.method) {
        (Some(raw), Some(_)) => echoable_id(raw).ok().map(str::to_owned),
        _ => None,
    };
    Prescan::Queue { id }
}

fn cancelled(params: Option<&RawValue>) -> Prescan {
    let id = params
        .filter(|params| is_object(params.get()))
        .and_then(|params| serde_json::from_str::<CancelParams<'_>>(params.get()).ok())
        .and_then(|params| params.request_id)
        .and_then(|raw| echoable_id(raw).ok());
    match id {
        Some(id) => Prescan::Cancel(id.to_owned()),
        None => Prescan::IgnoredCancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cancel(id: &str) -> Prescan {
        Prescan::Cancel(id.to_owned())
    }

    fn queue(id: Option<&str>) -> Prescan {
        Prescan::Queue {
            id: id.map(str::to_owned),
        }
    }

    fn notice(params: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{params}}}"#)
    }

    #[test]
    fn prescan_reads_cancels_and_request_ids() {
        let long = format!(r#""{}""#, "a".repeat(1_022));
        let too_long = format!(r#""{}""#, "a".repeat(1_024));
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"x","params":{}{}}}"#,
            "[".repeat(70),
            "]".repeat(70)
        );
        let table: Vec<(String, Prescan)> = vec![
            (notice(r#"{"requestId":7}"#), cancel("7")),
            (notice(r#"{"requestId":"7"}"#), cancel(r#""7""#)),
            (notice(r#"{"requestId":1.0}"#), cancel("1.0")),
            (notice(r#"{"requestId":-3}"#), cancel("-3")),
            (notice(&format!(r#"{{"requestId":{long}}}"#)), cancel(&long)),
            (
                notice(&format!(r#"{{"requestId":{too_long}}}"#)),
                Prescan::IgnoredCancel,
            ),
            (notice("{}"), Prescan::IgnoredCancel),
            (notice(r#"{"requestId":null}"#), Prescan::IgnoredCancel),
            (notice(r#"{"requestId":true}"#), Prescan::IgnoredCancel),
            (notice(r#"{"requestId":{}}"#), Prescan::IgnoredCancel),
            (notice(r#"{"requestId":[1]}"#), Prescan::IgnoredCancel),
            (notice("[]"), Prescan::IgnoredCancel),
            (notice(r#"["1"]"#), Prescan::IgnoredCancel),
            (notice(r#""1""#), Prescan::IgnoredCancel),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled"}"#.to_owned(),
                Prescan::IgnoredCancel,
            ),
            (
                notice(r#"{"requestId":1,"reason":{"a":[1,{"b":2}]},"_meta":{"k":"v"}}"#),
                cancel("1"),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications\/cancelled","params":{"requestId":5}}"#
                    .to_owned(),
                cancel("5"),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1,"requestId":2}}"#
                    .to_owned(),
                Prescan::IgnoredCancel,
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","method":"ping","params":{"requestId":1}}"#
                    .to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"1.0","method":"notifications/cancelled","params":{"requestId":1}}"#
                    .to_owned(),
                queue(None),
            ),
            (
                r#"{"method":"notifications/cancelled","params":{"requestId":1}}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":9,"method":"notifications/cancelled","params":{"requestId":1}}"#
                    .to_owned(),
                queue(Some("9")),
            ),
            (deep, queue(None)),
            (r#"{"jsonrpc":"2.0","method":"#.to_owned(), queue(None)),
            ("not json".to_owned(), queue(None)),
            (r#"["2.0"]"#.to_owned(), queue(None)),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_owned(),
                queue(Some("1")),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#.to_owned(),
                queue(Some(r#""a""#)),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1.0,"method":"ping"}"#.to_owned(),
                queue(Some("1.0")),
            ),
            (
                r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":{},"method":"ping"}"#.to_owned(),
                queue(None),
            ),
            (
                format!(r#"{{"jsonrpc":"2.0","id":{too_long},"method":"ping"}}"#),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"id":2,"method":"ping"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1,"result":{}}"#.to_owned(),
                queue(None),
            ),
        ];
        for (message, expected) in table {
            let shown: String = message.chars().take(120).collect();
            assert_eq!(prescan(&message), expected, "{shown}");
        }
    }
}

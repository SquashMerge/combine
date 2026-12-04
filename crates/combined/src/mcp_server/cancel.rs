//! The server loop's read of an incoming MCP message, for cancellation. A
//! `notifications/cancelled` is acted on at once and never queued; every other message is queued
//! with the key of the request id it carries, so a later cancel can find it.
//!
//! It is one typed, bounded parse into borrowed `RawValue` and `Cow` fields, after the same
//! nesting scan the tool thread runs. Nothing here builds a JSON tree: `reason` and `_meta` are
//! skipped by serde_json, never copied or logged.

use std::borrow::Cow;

use serde::Deserialize;
use serde_json::value::RawValue;

use super::jsonrpc::{echoable_id, nests_deeper_than, present};
use super::{MCP_ID_MAX_BYTES, MCP_MAX_DEPTH};

/// The longest JSON text a string of `MCP_ID_MAX_BYTES` bytes can be written as: each byte a
/// six-byte `\uXXXX` escape, and the two quotes.
const STRING_ID_TEXT_MAX: usize = 6 * MCP_ID_MAX_BYTES + 2;

/// What a cancel's `requestId` and a request's `id` are matched by: JSON's own equality for a
/// string, the exact text for a number. A string is never equal to a number.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CancelKey {
    /// A string id, decoded: every spelling of one string, escaped or not, is one key. It is at
    /// most `MCP_ID_MAX_BYTES` bytes.
    Text(String),
    /// A number id, by its JSON text, at most `MCP_ID_MAX_BYTES` bytes: `1`, `1.0` and `1e0`
    /// are three keys. JSON-RPC asks that a number id have no fractional part, and a reply
    /// echoes the id exactly as written, so the text is what names a request.
    Number(String),
}

impl CancelKey {
    /// The key of an id written as `raw`. `None` for anything but a string or a number, for a
    /// number over `MCP_ID_MAX_BYTES` bytes of text, for a string over `MCP_ID_MAX_BYTES` bytes
    /// once decoded or written in more than `STRING_ID_TEXT_MAX`, and for a string that escapes
    /// a lone surrogate, which is no Unicode text.
    pub fn of(raw: &RawValue) -> Option<CancelKey> {
        let text = raw.get();
        match text.as_bytes().first()? {
            b'"' if text.len() <= STRING_ID_TEXT_MAX => serde_json::from_str::<String>(text)
                .ok()
                .filter(|decoded| decoded.len() <= MCP_ID_MAX_BYTES)
                .map(CancelKey::Text),
            b'-' | b'0'..=b'9' if text.len() <= MCP_ID_MAX_BYTES => {
                Some(CancelKey::Number(text.to_owned()))
            }
            _ => None,
        }
    }
}

/// What the server loop does with one incoming message.
#[derive(Debug, PartialEq, Eq)]
pub enum Prescan {
    /// A cancel for the request whose id has this key.
    Cancel(CancelKey),
    /// A cancel that names no usable id: consumed, never queued and never answered.
    IgnoredCancel,
    /// Anything else. `key` is the key of a request's id, `None` for a notification, a
    /// response, a request whose id no reply could echo, or a message the tool thread will
    /// refuse. `opens_stream` is whether the request is an `events/stream`, which has a key.
    Queue {
        key: Option<CancelKey>,
        opens_stream: bool,
    },
}

/// The fields of a message the loop reads, and every other field the tool thread's envelope
/// reads, so that a key either of them would refuse to see twice fails this parse too.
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
    #[serde(borrow, default, rename = "result")]
    _result: Option<&'a RawValue>,
    #[serde(borrow, default, rename = "error")]
    _error: Option<&'a RawValue>,
}

#[derive(Deserialize)]
struct CancelParams<'a> {
    #[serde(rename = "requestId", borrow, default, deserialize_with = "present")]
    request_id: Option<&'a RawValue>,
}

fn is_object(text: &str) -> bool {
    text.trim_start().starts_with('{')
}

/// Reads `message` for the server loop. A message the tool thread must refuse (too deep, not an
/// object, or one that repeats `jsonrpc`, `id`, `method`, `params`, `result` or `error`) is
/// queued with no key, so it is answered as it always was.
pub fn prescan(message: &str) -> Prescan {
    let unreadable = Prescan::Queue {
        key: None,
        opens_stream: false,
    };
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
    let key = match (envelope.id, &envelope.method) {
        (Some(raw), Some(_)) if echoable_id(raw).is_ok() => CancelKey::of(raw),
        _ => None,
    };
    let opens_stream = key.is_some() && envelope.method.as_deref() == Some("events/stream");
    Prescan::Queue { key, opens_stream }
}

fn cancelled(params: Option<&RawValue>) -> Prescan {
    let key = params
        .filter(|params| is_object(params.get()))
        .and_then(|params| serde_json::from_str::<CancelParams<'_>>(params.get()).ok())
        .and_then(|params| params.request_id)
        .and_then(CancelKey::of);
    match key {
        Some(key) => Prescan::Cancel(key),
        None => Prescan::IgnoredCancel,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(id: &str) -> CancelKey {
        CancelKey::Text(id.to_owned())
    }

    fn number(id: &str) -> CancelKey {
        CancelKey::Number(id.to_owned())
    }

    fn cancel(key: CancelKey) -> Prescan {
        Prescan::Cancel(key)
    }

    fn queue(key: Option<CancelKey>) -> Prescan {
        Prescan::Queue {
            key,
            opens_stream: false,
        }
    }

    fn opens_stream(key: Option<CancelKey>) -> Prescan {
        Prescan::Queue {
            key,
            opens_stream: true,
        }
    }

    fn notice(params: &str) -> String {
        format!(r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{params}}}"#)
    }

    /// `id` as JSON text with every char written as a `\uXXXX` escape. `id` is in the BMP.
    fn escaped(id: &str) -> String {
        let mut out = String::from('"');
        for c in id.chars() {
            out.push_str(&format!("\\u{:04x}", u32::from(c)));
        }
        out.push('"');
        out
    }

    /// The key of `id`, JSON text.
    fn key(id: &str) -> Option<CancelKey> {
        CancelKey::of(serde_json::from_str::<&RawValue>(id).unwrap())
    }

    #[test]
    fn a_string_key_is_the_decoded_text_however_it_is_escaped() {
        assert_eq!(escaped("ab"), "\"\\u0061\\u0062\"");
        for spelling in [
            r#""a/b""#.to_owned(),
            r#""a\/b""#.to_owned(),
            r#""\u0061/b""#.to_owned(),
            r#""\u0061\u002F\u0062""#.to_owned(),
            escaped("a/b"),
        ] {
            assert_eq!(key(&spelling), Some(text("a/b")), "{spelling}");
        }
        assert_eq!(key(r#""é""#), key(r#""\u00e9""#));
        assert_eq!(key(r#""😀""#), key(r#""\ud83d\ude00""#));
        assert_ne!(key(r#""ab""#), key(r#""aB""#));
    }

    #[test]
    fn a_string_never_equals_a_number_and_a_number_is_its_text() {
        assert_eq!(key("1"), Some(number("1")));
        assert_eq!(key(r#""1""#), Some(text("1")));
        assert_ne!(key("1"), key(r#""1""#));
        assert_ne!(key("1"), key(r#""\u0031""#));
        assert_ne!(key("1"), key("1.0"));
        assert_ne!(key("1"), key("1e0"));
        assert_eq!(key("-3"), Some(number("-3")));
        for other in ["null", "true", "{}", "[1]"] {
            assert_eq!(key(other), None, "{other}");
        }
    }

    #[test]
    fn long_ids_are_bounded_decoded_and_as_written() {
        let most = "a".repeat(MCP_ID_MAX_BYTES);
        assert_eq!(key(&format!(r#""{most}""#)), Some(text(&most)));
        // The longest spelling of the longest key: every byte escaped.
        let spelled = escaped(&most);
        assert_eq!(spelled.len(), STRING_ID_TEXT_MAX);
        assert_eq!(key(&spelled), Some(text(&most)));
        let over = "a".repeat(MCP_ID_MAX_BYTES + 1);
        assert_eq!(key(&format!(r#""{over}""#)), None);
        assert_eq!(key(&escaped(&over)), None);
        // A two-byte char escaped is 6 bytes for 2: within the text bound, over the decoded one.
        let wide = "é".repeat(MCP_ID_MAX_BYTES / 2 + 1);
        assert_eq!(key(&escaped(&wide)), None);
        let digits = "9".repeat(MCP_ID_MAX_BYTES);
        assert_eq!(key(&digits), Some(number(&digits)));
        assert_eq!(key(&format!("{digits}9")), None);
        // A lone surrogate is no Unicode text, so it has no key.
        assert_eq!(key(r#""\ud800""#), None);
    }

    #[test]
    fn prescan_reads_cancels_and_request_ids() {
        let a1022 = "a".repeat(1_022);
        let a1024 = "a".repeat(1_024);
        let long = format!(r#""{a1022}""#);
        let too_long = format!(r#""{a1024}""#);
        let over_key = format!(r#""{a1024}a""#);
        let deep = format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"x","params":{}{}}}"#,
            "[".repeat(70),
            "]".repeat(70)
        );
        let table: Vec<(String, Prescan)> = vec![
            (notice(r#"{"requestId":7}"#), cancel(number("7"))),
            (notice(r#"{"requestId":"7"}"#), cancel(text("7"))),
            (notice(r#"{"requestId":1.0}"#), cancel(number("1.0"))),
            (notice(r#"{"requestId":-3}"#), cancel(number("-3"))),
            (
                notice(r#"{"requestId":"\u0061"}"#),
                cancel(text("a")),
            ),
            (
                notice(&format!(r#"{{"requestId":{long}}}"#)),
                cancel(text(&a1022)),
            ),
            (
                notice(&format!(r#"{{"requestId":{too_long}}}"#)),
                cancel(text(&a1024)),
            ),
            (
                notice(&format!(r#"{{"requestId":{}}}"#, escaped(&a1024))),
                cancel(text(&a1024)),
            ),
            (
                notice(&format!(r#"{{"requestId":{over_key}}}"#)),
                Prescan::IgnoredCancel,
            ),
            (
                notice(r#"{"requestId":"\udc00"}"#),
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
                cancel(number("1")),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications\/cancelled","params":{"requestId":5}}"#
                    .to_owned(),
                cancel(number("5")),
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
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1},"result":1,"result":2}"#
                    .to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1},"error":1,"error":2}"#
                    .to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1},"x":1,"x":2}"#
                    .to_owned(),
                cancel(number("1")),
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
                queue(Some(number("9"))),
            ),
            (deep, queue(None)),
            (r#"{"jsonrpc":"2.0","method":"#.to_owned(), queue(None)),
            ("not json".to_owned(), queue(None)),
            (r#"["2.0"]"#.to_owned(), queue(None)),
            (
                r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#.to_owned(),
                queue(Some(number("1"))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"s-1","method":"events/stream"}"#.to_owned(),
                opens_stream(Some(text("s-1"))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":7,"method":"events\/stream"}"#.to_owned(),
                opens_stream(Some(number("7"))),
            ),
            (
                r#"{"jsonrpc":"2.0","method":"events/stream"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"\ud800","method":"events/stream"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"a","method":"ping"}"#.to_owned(),
                queue(Some(text("a"))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"\u0061","method":"ping"}"#.to_owned(),
                queue(Some(text("a"))),
            ),
            (
                r#"{"jsonrpc":"2.0","id":"\ud800","method":"ping"}"#.to_owned(),
                queue(None),
            ),
            (
                r#"{"jsonrpc":"2.0","id":1.0,"method":"ping"}"#.to_owned(),
                queue(Some(number("1.0"))),
            ),
            (
                format!(r#"{{"jsonrpc":"2.0","id":{long},"method":"ping"}}"#),
                queue(Some(text(&a1022))),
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

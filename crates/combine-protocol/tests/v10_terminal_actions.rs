//! Protocol version 10: `end_terminal`, `remove_terminal`, their replies and the
//! `still_running` and `remote_terminal` error codes.

mod common;

use std::io::Cursor as IoCursor;

use combine_protocol::*;
use common::*;
use serde_json::json;

/// Asserts the golden bytes, both decoders, the stream path and `type_name`.
macro_rules! round_trip {
    ($goldens:expr, $key:expr, $tag:expr, $message:ty) => {{
        let (_, msg, golden) = $goldens
            .into_iter()
            .find(|(key, _, _)| *key == $key)
            .expect("golden exists");
        assert_eq!(msg.encode().unwrap(), golden);
        assert_eq!(
            <$message>::decode(&golden).unwrap(),
            (msg.clone(), golden.len())
        );
        let mut wire = Vec::new();
        write_message(&mut wire, &msg).unwrap();
        assert_eq!(wire, golden);
        let back: Option<$message> = read_message(&mut IoCursor::new(wire)).unwrap();
        assert_eq!(back, Some(msg.clone()));
        assert_eq!(msg.type_name(), $tag);
    }};
}

fn unknown_type(name: &str) -> DecodeError {
    DecodeError::UnknownMessageType {
        type_name: name.to_owned(),
    }
}

#[test]
fn end_and_remove_round_trip() {
    round_trip!(
        client_goldens(),
        "end_terminal",
        "end_terminal",
        ClientMessage
    );
    round_trip!(
        client_goldens(),
        "remove_terminal",
        "remove_terminal",
        ClientMessage
    );
}

#[test]
fn replies_round_trip() {
    round_trip!(
        daemon_goldens(),
        "terminal_ended",
        "terminal_ended",
        DaemonMessage
    );
    round_trip!(
        daemon_goldens(),
        "terminal_removed",
        "terminal_removed",
        DaemonMessage
    );
}

#[test]
fn new_error_codes_round_trip() {
    round_trip!(
        daemon_goldens(),
        "error_still_running",
        "error",
        DaemonMessage
    );
    round_trip!(
        daemon_goldens(),
        "error_remote_terminal",
        "error",
        DaemonMessage
    );
    assert_eq!(
        serde_json::to_string(&ErrorCode::StillRunning).unwrap(),
        r#""still_running""#
    );
    assert_eq!(
        serde_json::to_string(&ErrorCode::RemoteTerminal).unwrap(),
        r#""remote_terminal""#
    );
}

#[test]
fn v10_message_types_keep_their_direction() {
    for key in ["end_terminal", "remove_terminal"] {
        let frame = client_goldens()
            .into_iter()
            .find(|(k, _, _)| *k == key)
            .unwrap()
            .2;
        assert_eq!(
            DaemonMessage::decode(&frame),
            Err(unknown_type(key)),
            "{key}"
        );
    }
    for key in ["terminal_ended", "terminal_removed"] {
        let frame = daemon_goldens()
            .into_iter()
            .find(|(k, _, _)| *k == key)
            .unwrap()
            .2;
        assert_eq!(
            ClientMessage::decode(&frame),
            Err(unknown_type(key)),
            "{key}"
        );
    }
}

#[test]
fn a_request_without_request_space_or_terminal_is_malformed() {
    for key in ["end_terminal", "remove_terminal"] {
        let base = golden_json(key);
        for field in ["request", "space", "terminal"] {
            let missing = patched(&base, &format!("/{field}"), None);
            assert!(
                client_detail(&missing).contains(field),
                "{key} without {field}"
            );
        }
        client_detail(&patched(&base, "/terminal", Some(json!(null))));
        client_detail(&patched(&base, "/space", Some(json!(7))));
        client_detail(&patched(&base, "/request", Some(json!("17"))));
    }
}

#[test]
fn a_reply_without_its_fields_is_malformed() {
    for key in ["terminal_ended", "terminal_removed"] {
        let base = golden_json(key);
        for field in ["request", "space", "terminal"] {
            let missing = patched(&base, &format!("/{field}"), None);
            assert!(
                daemon_detail(&missing).contains(field),
                "{key} without {field}"
            );
        }
        daemon_detail(&patched(&base, "/terminal", Some(json!(null))));
        daemon_detail(&patched(&base, "/space", Some(json!(7))));
    }
}

#[test]
fn spec_examples_decode() {
    let requests = [
        r#"{"type":"end_terminal","request":17,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
        r#"{"type":"remove_terminal","request":18,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
    ];
    for example in requests {
        let message = decode_client(example).unwrap();
        assert_eq!(message.encode().unwrap(), control_frame(example));
    }
    let replies = [
        r#"{"type":"terminal_ended","request":17,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
        r#"{"type":"terminal_removed","request":18,"space":"/Users/me/src/trellis","terminal":"hc:t8"}"#,
        r#"{"type":"error","code":"still_running","message":"the terminal is still running; end it first","request":18,"attachment":null}"#,
    ];
    for example in replies {
        let message = decode_daemon(example).unwrap();
        assert_eq!(message.encode().unwrap(), control_frame(example));
    }
}

//! The View emit request and its append receipt.

mod common;

use combine_protocol::{
    ClientMessage, DaemonMessage, DecodeError, EmitEvent, EncodeError, EventCursor, EventEmitted,
    EventPayload, RequestId, WireMessage, MAX_FRAME_LEN,
};
use common::{control_frame, decode_client, decode_daemon, frame, patched};
use serde_json::{json, Value};

const REQUEST: &str = r#"{"type":"emit_event","request":18446744073709551615,"space":"/work","panel":"issues","result_id":9007199254740993,"topic":"plugin/issues/chosen","payload":{}}"#;
const REPLY: &str = r#"{"type":"event_emitted","request":18446744073709551615,"space":"/work","cursor":{"epoch":9007199254740995,"seq":18446744073709551615}}"#;

fn payload_frame(payload: &str) -> String {
    REQUEST.replace(r#""payload":{}"#, &format!(r#""payload":{payload}"#))
}

fn malformed<M: WireMessage>(json: &str) {
    assert!(
        matches!(
            M::decode(&control_frame(json)),
            Err(DecodeError::BadJson { .. })
        ),
        "{json}"
    );
}

#[test]
fn emit_rejects_explicit_null_generation() {
    let json = r#"{"type":"emit_event","request":1,"space":"/work","panel":"issues","result_id":7,"target_generation":null,"topic":"plugin/issues/chosen","payload":{}}"#;
    assert!(
        matches!(decode_client(json), Err(DecodeError::BadJson { .. })),
        "a present null target_generation must be malformed: {json}"
    );
}

#[test]
fn emit_round_trips_the_draw_stamp_and_exact_raw_value() {
    let raw = "{\n  \"z\": 2.50e+1,\t\"a\": \"é\\u0061\" }";
    let shared = payload_frame(raw);
    let dependent = shared.replace(
        r#""topic":"#,
        r#""target_generation":18446744073709551615,"topic":"#,
    );
    for (generation, json) in [(None, shared), (Some(u64::MAX), dependent)] {
        let message = ClientMessage::EmitEvent(EmitEvent {
            request: RequestId(u64::MAX),
            space: "/work".into(),
            panel: "issues".into(),
            result_id: 9_007_199_254_740_993,
            target_generation: generation,
            topic: "plugin/issues/chosen".into(),
            payload: EventPayload::new(raw).unwrap(),
        });
        assert_eq!(message.type_name(), "emit_event");
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        assert_eq!(decode_client(&json).unwrap(), message);
    }
}

#[test]
fn event_receipt_round_trips_as_control_traffic() {
    let message = DaemonMessage::EventEmitted(EventEmitted {
        request: RequestId(u64::MAX),
        space: "/work".into(),
        cursor: EventCursor {
            epoch: 9_007_199_254_740_995,
            seq: u64::MAX,
        },
    });
    let received = decode_daemon(REPLY).unwrap();
    assert_eq!(received, message);
    assert_eq!(received.type_name(), "event_emitted");
    assert_eq!(received.encode().unwrap(), control_frame(REPLY));
    assert_eq!(received.stream_attachment(), None);
    assert_eq!(received.cursor(), None);
}

fn require_closed_fields<M: WireMessage>(json: &str, fields: &[&str]) {
    let object: Value = serde_json::from_str(json).unwrap();
    for name in fields {
        malformed::<M>(&patched(json, &format!("/{name}"), None));
        let duplicate = format!(
            r#"{},"{name}":{}}}"#,
            json.strip_suffix('}').unwrap(),
            object[name]
        );
        malformed::<M>(&duplicate);
    }
}

#[test]
fn emit_envelope_is_a_closed_typed_object() {
    require_closed_fields::<ClientMessage>(
        REQUEST,
        &[
            "type",
            "request",
            "space",
            "panel",
            "result_id",
            "topic",
            "payload",
        ],
    );
    for (name, value) in [
        ("type", json!(1)),
        ("request", json!("1")),
        ("space", json!(null)),
        ("panel", json!([])),
        ("topic", json!({})),
        ("result_id", json!(-1)),
        ("target_generation", json!("1")),
        ("connection", json!(4)),
        ("provenance", json!("gesture")),
        ("plugin", json!("issues@1")),
        ("gesture", json!(true)),
    ] {
        malformed::<ClientMessage>(&patched(REQUEST, &format!("/{name}"), Some(value)));
    }
    for json in [
        REQUEST.replace("18446744073709551615", "18446744073709551616"),
        REQUEST.replace("9007199254740993", "18446744073709551616"),
        REQUEST.replace(
            r#""topic":"#,
            r#""target_generation":18446744073709551616,"topic":"#,
        ),
        REQUEST.replace(
            r#""topic":"#,
            r#""target_generation":1,"target_generation":1,"topic":"#,
        ),
    ] {
        malformed::<ClientMessage>(&json);
    }
    malformed::<ClientMessage>(r#"["emit_event",1,"/work","issues",7,"plugin/issues/chosen",{}]"#);
    assert!(matches!(
        decode_daemon(REQUEST),
        Err(DecodeError::UnknownMessageType { .. })
    ));
}

#[test]
fn event_receipt_envelope_and_cursor_are_closed_typed_objects() {
    require_closed_fields::<DaemonMessage>(REPLY, &["type", "request", "space", "cursor"]);
    for (name, value) in [
        ("/type", Some(json!(false))),
        ("/request", Some(json!(-1))),
        ("/space", Some(json!([]))),
        ("/panel", Some(json!("issues"))),
        ("/cursor", Some(json!([2, 3]))),
        ("/cursor", Some(Value::Null)),
        ("/cursor/attachment", Some(json!(4))),
        ("/cursor/epoch", None),
        ("/cursor/seq", None),
        ("/cursor/epoch", Some(json!("2"))),
        ("/cursor/seq", Some(json!(2.5))),
    ] {
        malformed::<DaemonMessage>(&patched(REPLY, name, value));
    }
    for (old, new) in [
        ("9007199254740995", "18446744073709551616"),
        ("18446744073709551615}}", "18446744073709551616}}"),
        (r#""epoch":"#, r#""epoch":1,"epoch":"#),
        (r#""seq":"#, r#""seq":1,"seq":"#),
    ] {
        malformed::<DaemonMessage>(&REPLY.replace(old, new));
    }
    malformed::<DaemonMessage>(r#"["event_emitted",1,"/work",{"epoch":2,"seq":3}]"#);
    assert!(matches!(
        decode_client(REPLY),
        Err(DecodeError::UnknownMessageType { .. })
    ));
}

#[test]
fn payload_shape_depth_and_number_support_are_not_codec_checks() {
    let deep = format!(r#"{{"a":{}0{}}}"#, "[".repeat(160), "]".repeat(160));
    for raw in [
        "null",
        "true",
        "1",
        "[]",
        r#""{\"id\":7}""#,
        r#"{"id":1,"id":2}"#,
        r#"{"number":1e400}"#,
        &deep,
    ] {
        let json = payload_frame(raw);
        let message = decode_client(&json).unwrap();
        let ClientMessage::EmitEvent(emit) = &message else {
            panic!("expected emit_event");
        };
        assert_eq!(emit.payload.as_str(), Some(raw));
        assert_eq!(message.encode().unwrap(), control_frame(&json));
    }
}

#[test]
fn payload_limit_counts_utf8_bytes_of_the_value_not_the_frame() {
    let text = "é".repeat((16_384 - 8) / 2);
    let at_limit = format!(r#"{{"x":"{text}"}}"#);
    assert_eq!(at_limit.len(), 16_384);
    let json = payload_frame(&format!(" \t{at_limit}\n "));
    let ClientMessage::EmitEvent(emit) = decode_client(&json).unwrap() else {
        panic!("expected emit_event");
    };
    assert_eq!(emit.payload.as_str(), Some(at_limit.as_str()));

    let over = format!(r#"{{"x":"{text}a"}}"#);
    let message = decode_client(&payload_frame(&over)).unwrap();
    let ClientMessage::EmitEvent(emit) = &message else {
        panic!("expected emit_event");
    };
    assert_eq!(emit.request, RequestId(u64::MAX));
    assert_eq!(emit.result_id, 9_007_199_254_740_993);
    assert_eq!(emit.payload.as_str(), None);
    assert!(matches!(message.encode(), Err(EncodeError::Json { .. })));
    assert!(EventPayload::new(&over).is_err());
    malformed::<ClientMessage>(&payload_frame(&format!(r#"{{"x":"{text}\q"}}"#)));
}

#[test]
fn bad_raw_syntax_utf8_and_framing_are_decode_errors() {
    for raw in ["[1,]", r#"{"id":01}"#, r#""\q""#, "null null"] {
        malformed::<ClientMessage>(&payload_frame(raw));
    }
    let bad_utf8 = REQUEST.replace(r#""payload":{}"#, r#""payload":"!""#);
    let mut bad_utf8 = bad_utf8.into_bytes();
    let offset = bad_utf8.iter().position(|&b| b == b'!').unwrap();
    bad_utf8[offset] = 0xff;
    assert!(matches!(
        ClientMessage::decode(&frame(1, &bad_utf8)),
        Err(DecodeError::BadJson { .. })
    ));

    let padding = " ".repeat(MAX_FRAME_LEN as usize - REQUEST.len() - 1);
    let mut full = control_frame(&format!("{REQUEST}{padding}"));
    assert_eq!(ClientMessage::decode(&full).unwrap().1, full.len());
    assert!(matches!(
        ClientMessage::decode(&full[..full.len() - 1]),
        Err(DecodeError::Truncated { .. })
    ));
    full[..4].copy_from_slice(&(MAX_FRAME_LEN + 1).to_be_bytes());
    assert!(matches!(
        ClientMessage::decode(&full),
        Err(DecodeError::FrameTooLarge { .. })
    ));
}

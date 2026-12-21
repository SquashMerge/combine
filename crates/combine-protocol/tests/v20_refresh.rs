//! Protocol 21: a View refresh and its at-admission reply.

mod common;

use combine_protocol::{
    ClientMessage, DaemonMessage, DecodeError, PanelRefreshProvenance, PanelRefreshRequested,
    PanelRefreshRequestedOutcome, RequestId, RequestPanelRefresh, WireMessage,
};
use common::{control_frame, decode_client, decode_daemon};

const REQUEST: &str = r#"{"type":"request_panel_refresh","request":18446744073709551615,"space":"/work","panel":"issues","result_id":9007199254740993,"provenance":"automatic"}"#;
const REPLY: &str = r#"{"type":"panel_refresh_requested","request":18446744073709551615,"space":"/work","panel":"issues","outcome":"ignored"}"#;

#[test]
fn refresh_request_round_trips_both_provenances_and_optional_generation() {
    let gesture = REQUEST.replace(
        r#""provenance":"automatic""#,
        r#""target_generation":9007199254740995,"provenance":"gesture""#,
    );
    for (json, target_generation, provenance) in [
        (REQUEST, None, PanelRefreshProvenance::Automatic),
        (
            gesture.as_str(),
            Some(9_007_199_254_740_995),
            PanelRefreshProvenance::Gesture,
        ),
    ] {
        let message = ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            request: RequestId(u64::MAX),
            space: "/work".into(),
            panel: "issues".into(),
            result_id: Some(9_007_199_254_740_993),
            revision: None,
            target_generation,
            provenance,
        });
        assert_eq!(message.type_name(), "request_panel_refresh");
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
    }
}

#[test]
fn a_refresh_request_rejects_a_present_null_generation() {
    let json = REQUEST.replace(
        r#""provenance":"#,
        r#""target_generation":null,"provenance":"#,
    );
    assert!(
        matches!(decode_client(&json), Err(DecodeError::BadJson { .. })),
        "a present null target_generation must be malformed: {json}"
    );
}

#[test]
fn refresh_reply_round_trips_both_outcomes_byte_for_byte() {
    let admitted = REPLY.replace(r#""ignored""#, r#""admitted""#);
    for (json, outcome) in [
        (REPLY, PanelRefreshRequestedOutcome::Ignored),
        (admitted.as_str(), PanelRefreshRequestedOutcome::Admitted),
    ] {
        let message = DaemonMessage::PanelRefreshRequested(PanelRefreshRequested {
            request: RequestId(u64::MAX),
            space: "/work".into(),
            panel: "issues".into(),
            outcome,
        });
        assert_eq!(message.type_name(), "panel_refresh_requested");
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_daemon(json).unwrap(), message);
    }
}

#[test]
fn refresh_frames_reject_missing_null_and_extra_fields() {
    for (json, fields) in [
        (
            REQUEST,
            &[
                "type",
                "request",
                "space",
                "panel",
                "result_id",
                "provenance",
            ][..],
        ),
        (REPLY, &["type", "request", "space", "panel", "outcome"][..]),
    ] {
        let client = json == REQUEST;
        let value: serde_json::Value = serde_json::from_str(json).unwrap();
        let assert_bad = |invalid: &serde_json::Value| {
            let invalid = invalid.to_string();
            let malformed = if client {
                matches!(decode_client(&invalid), Err(DecodeError::BadJson { .. }))
            } else {
                matches!(decode_daemon(&invalid), Err(DecodeError::BadJson { .. }))
            };
            assert!(malformed, "{invalid}");
        };
        for field in fields {
            let mut invalid = value.clone();
            invalid.as_object_mut().unwrap().remove(*field);
            assert_bad(&invalid);
            invalid[*field] = serde_json::Value::Null;
            assert_bad(&invalid);
        }
        for field in [
            "token",
            "connection",
            "selection",
            "event",
            "cursor",
            "action",
        ] {
            let mut invalid = value.clone();
            invalid[field] = serde_json::json!("0123456789abcdef0123456789abcdef");
            assert_bad(&invalid);
        }
    }
}

#[test]
fn refresh_request_rejects_duplicate_mistyped_and_overflowing_values() {
    for (old, new) in [
        (
            r#""type":"request_panel_refresh""#,
            r#""type":"request_panel_refresh","type":"request_panel_refresh""#,
        ),
        (r#""space":"/work""#, r#""space":"/work","space":"/other""#),
        (
            r#""request":18446744073709551615"#,
            r#""request":18446744073709551616"#,
        ),
        (
            r#""result_id":9007199254740993"#,
            r#""result_id":18446744073709551616"#,
        ),
        (
            r#""result_id":9007199254740993"#,
            r#""result_id":"9007199254740993""#,
        ),
        (r#""result_id":9007199254740993"#, r#""result_id":-1"#),
        (
            r#""provenance":"automatic""#,
            r#""target_generation":18446744073709551616,"provenance":"automatic""#,
        ),
        (
            r#""provenance":"automatic""#,
            r#""target_generation":1,"target_generation":2,"provenance":"automatic""#,
        ),
        (
            r#""provenance":"automatic""#,
            r#""target_generation":"1","provenance":"automatic""#,
        ),
        (r#""provenance":"automatic""#, r#""provenance":"agent""#),
        (
            r#""provenance":"automatic""#,
            r#""provenance":{"automatic":null}"#,
        ),
    ] {
        let json = REQUEST.replace(old, new);
        assert!(
            matches!(decode_client(&json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
}

#[test]
fn refresh_reply_rejects_duplicate_mistyped_and_overflowing_values() {
    for (old, new) in [
        (
            r#""type":"panel_refresh_requested""#,
            r#""type":"panel_refresh_requested","type":"panel_refresh_requested""#,
        ),
        (
            r#""request":18446744073709551615"#,
            r#""request":18446744073709551616"#,
        ),
        (
            r#""request":18446744073709551615"#,
            r#""request":"18446744073709551615""#,
        ),
        (
            r#""outcome":"ignored""#,
            r#""outcome":"ignored","outcome":"admitted""#,
        ),
        (r#""outcome":"ignored""#, r#""outcome":"published""#),
        (r#""outcome":"ignored""#, r#""outcome":{"ignored":null}"#),
    ] {
        let json = REPLY.replace(old, new);
        assert!(
            matches!(decode_daemon(&json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
}

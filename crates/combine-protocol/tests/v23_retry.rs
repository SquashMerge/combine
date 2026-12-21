//! Protocol 23: a refresh that names no drawn result, the Retry of a failed panel (#425).

mod common;

use combine_protocol::{
    ClientMessage, DecodeError, EncodeError, PanelRefreshProvenance, RequestId,
    RequestPanelRefresh, WireMessage, PROTOCOL_VERSION,
};
use common::{control_frame, decode_client};

const RETRY: &str = r#"{"type":"request_panel_refresh","request":18446744073709551615,"space":"/work","panel":"issues","revision":18446744073709551614,"provenance":"gesture"}"#;
/// A private handle's retry names no revision.
const PRIVATE: &str = r#"{"type":"request_panel_refresh","request":7,"space":"/work","panel":"@detail/3/0","provenance":"gesture"}"#;

fn retry() -> RequestPanelRefresh {
    RequestPanelRefresh {
        request: RequestId(u64::MAX),
        space: "/work".into(),
        panel: "issues".into(),
        result_id: None,
        revision: Some(u64::MAX - 1),
        target_generation: None,
        provenance: PanelRefreshProvenance::Gesture,
    }
}

#[test]
fn the_retry_takes_protocol_23() {
    assert_eq!(PROTOCOL_VERSION, 23);
}

#[test]
fn a_retry_round_trips_byte_for_byte_without_result_id() {
    let private = RequestPanelRefresh {
        request: RequestId(7),
        panel: "@detail/3/0".into(),
        revision: None,
        ..retry()
    };
    for (json, retry) in [(RETRY, retry()), (PRIVATE, private)] {
        let message = ClientMessage::RequestPanelRefresh(retry);
        assert_eq!(message.type_name(), "request_panel_refresh");
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
    }
}

#[test]
fn a_retry_must_be_a_gesture_with_no_target_generation() {
    for json in [
        RETRY.replace(r#""gesture""#, r#""automatic""#),
        RETRY.replace(r#""provenance":"#, r#""target_generation":3,"provenance":"#),
        RETRY.replace(r#""provenance":"#, r#""result_id":null,"provenance":"#),
        RETRY.replace(r#""revision":18446744073709551614"#, r#""revision":null"#),
        RETRY.replace(r#""revision":18446744073709551614"#, r#""revision":"1""#),
        RETRY.replace(
            r#""revision":18446744073709551614"#,
            r#""revision":18446744073709551616"#,
        ),
        RETRY.replace(
            r#""revision":18446744073709551614"#,
            r#""revision":1,"revision":2"#,
        ),
        // Only a retry names a revision.
        RETRY.replace(r#""revision":"#, r#""result_id":7,"revision":"#),
    ] {
        assert!(
            matches!(decode_client(&json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
}

#[test]
fn a_retry_that_isnt_a_plain_gesture_doesnt_encode() {
    for message in [
        RequestPanelRefresh {
            provenance: PanelRefreshProvenance::Automatic,
            ..retry()
        },
        RequestPanelRefresh {
            target_generation: Some(3),
            ..retry()
        },
        RequestPanelRefresh {
            result_id: Some(7),
            ..retry()
        },
    ] {
        assert!(
            matches!(
                ClientMessage::RequestPanelRefresh(message.clone()).encode(),
                Err(EncodeError::Json { .. })
            ),
            "{message:?}"
        );
    }
}

#[test]
fn a_named_draw_keeps_its_protocol_21_shape() {
    for (provenance, target_generation) in [
        (PanelRefreshProvenance::Automatic, None),
        (PanelRefreshProvenance::Automatic, Some(5)),
        (PanelRefreshProvenance::Gesture, Some(5)),
    ] {
        let message = ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            result_id: Some(7),
            revision: None,
            target_generation,
            provenance,
            ..retry()
        });
        let bytes = message.encode().unwrap();
        assert_eq!(ClientMessage::decode(&bytes).unwrap().0, message);
    }
}

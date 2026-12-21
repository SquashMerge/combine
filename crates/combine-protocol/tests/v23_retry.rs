//! Protocol 23: a refresh that names no drawn result, the Retry of a failed panel (#425).

mod common;

use combine_protocol::{
    ClientMessage, DecodeError, EncodeError, PanelRefreshProvenance, RequestId,
    RequestPanelRefresh, WireMessage, PROTOCOL_VERSION,
};
use common::{control_frame, decode_client};

const RETRY: &str = r#"{"type":"request_panel_refresh","request":18446744073709551615,"space":"/work","panel":"issues","provenance":"gesture"}"#;

fn retry() -> RequestPanelRefresh {
    RequestPanelRefresh {
        request: RequestId(u64::MAX),
        space: "/work".into(),
        panel: "issues".into(),
        result_id: None,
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
    let message = ClientMessage::RequestPanelRefresh(retry());
    assert_eq!(message.type_name(), "request_panel_refresh");
    assert_eq!(message.encode().unwrap(), control_frame(RETRY));
    assert_eq!(decode_client(RETRY).unwrap(), message);
}

#[test]
fn a_retry_must_be_a_gesture_with_no_target_generation() {
    for json in [
        RETRY.replace(r#""gesture""#, r#""automatic""#),
        RETRY.replace(r#""provenance":"#, r#""target_generation":3,"provenance":"#),
        RETRY.replace(r#""provenance":"#, r#""result_id":null,"provenance":"#),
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
            target_generation,
            provenance,
            ..retry()
        });
        let bytes = message.encode().unwrap();
        assert_eq!(ClientMessage::decode(&bytes).unwrap().0, message);
    }
}

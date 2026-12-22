//! Protocol 23: a refresh that names no drawn result, the Retry of a failed panel (#425), and
//! the failed run's generation a `panels` entry names for it.

mod common;

use combine_protocol::{
    ClientMessage, DaemonMessage, DecodeError, EncodeError, PanelRefreshProvenance, PanelState,
    PluginPanel, RequestId, RequestPanelRefresh, WireMessage, PROTOCOL_VERSION,
};
use common::{control_frame, decode_client, decode_daemon};

const RETRY: &str = r#"{"type":"request_panel_refresh","request":18446744073709551615,"space":"/work","panel":"issues","revision":18446744073709551614,"target_generation":9007199254740993,"provenance":"gesture"}"#;
/// A private handle's retry names no revision.
const PRIVATE: &str = r#"{"type":"request_panel_refresh","request":7,"space":"/work","panel":"@detail/3/0","target_generation":5,"provenance":"gesture"}"#;

fn retry() -> RequestPanelRefresh {
    RequestPanelRefresh {
        request: RequestId(u64::MAX),
        space: "/work".into(),
        panel: "issues".into(),
        result_id: None,
        revision: Some(u64::MAX - 1),
        target_generation: Some(9_007_199_254_740_993),
        provenance: PanelRefreshProvenance::Gesture,
    }
}

#[test]
fn the_retry_is_still_in_protocol_24() {
    assert_eq!(PROTOCOL_VERSION, 24);
}

#[test]
fn a_retry_round_trips_byte_for_byte_without_result_id() {
    let private = RequestPanelRefresh {
        request: RequestId(7),
        panel: "@detail/3/0".into(),
        revision: None,
        target_generation: Some(5),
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
fn a_retry_must_be_a_gesture_naming_the_failed_generation() {
    let generation = r#""target_generation":9007199254740993"#;
    let revision = r#""revision":18446744073709551614"#;
    for json in [
        RETRY.replace(r#""gesture""#, r#""automatic""#),
        RETRY.replace(&format!("{generation},"), ""),
        RETRY.replace(generation, r#""target_generation":null"#),
        RETRY.replace(generation, r#""target_generation":"5""#),
        RETRY.replace(r#""provenance":"#, r#""result_id":null,"provenance":"#),
        RETRY.replace(revision, r#""revision":null"#),
        RETRY.replace(revision, r#""revision":"1""#),
        RETRY.replace(revision, r#""revision":18446744073709551616"#),
        RETRY.replace(revision, r#""revision":1,"revision":2"#),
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
            target_generation: None,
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

const FAILED: &str = r#"{"type":"panels","request":null,"space":"/work","panels":[{"id":"issues","title":null,"renderer":"records","revision":12,"state":"failed","error":{"code":"loader_error","message":"jira timed out","line":null,"column":null,"snippet":null},"created_by":null,"lifetime":"persistent","plugin":{"reference":"jira@1/issue-list","kind":null,"refresh":null,"manifest_hash":null,"announcement":null,"failed_generation":9007199254740993}}],"closed":[],"skipped":[],"error":null}"#;

#[test]
fn a_failed_panel_names_its_failed_generation_and_omits_it_otherwise() {
    let DaemonMessage::Panels(panels) = decode_daemon(FAILED).unwrap() else {
        panic!("expected panels");
    };
    let entry = &panels.panels[0];
    assert_eq!(entry.state, PanelState::Failed);
    let plugin = entry.plugin.as_ref().unwrap();
    assert_eq!(plugin.failed_generation, Some(9_007_199_254_740_993));
    let message = DaemonMessage::Panels(panels.clone());
    let frame = message.encode().unwrap();
    assert!(String::from_utf8_lossy(&frame).contains(r#""failed_generation":9007199254740993"#));
    assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);

    let without = PluginPanel {
        failed_generation: None,
        ..plugin.clone()
    };
    let json = serde_json::to_string(&without).unwrap();
    assert!(!json.contains("failed_generation"), "{json}");

    for bad in [
        FAILED.replace("9007199254740993}", "null}"),
        FAILED.replace("9007199254740993}", r#""1"}"#),
        FAILED.replace("9007199254740993}", "18446744073709551616}"),
    ] {
        assert!(
            matches!(decode_daemon(&bad), Err(DecodeError::BadJson { .. })),
            "{bad}"
        );
    }
}

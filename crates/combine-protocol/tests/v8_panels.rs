//! Protocol version 8: closed panels, `reopen_panel`, `panel_reopened`, the revision a
//! `close_panel` carries and the `stale_panel` error.

mod common;

use combine_protocol::*;
use common::*;
use serde_json::json;

fn client_golden(key: &str) -> ClientMessage {
    client_goldens()
        .into_iter()
        .find(|(k, _, _)| *k == key)
        .map(|(_, message, _)| message)
        .expect("client golden")
}

fn panels_golden() -> Panels {
    match daemon_goldens()
        .into_iter()
        .find(|(k, _, _)| *k == "panels")
    {
        Some((_, DaemonMessage::Panels(m), _)) => m,
        _ => panic!("panels golden"),
    }
}

fn decoded_panels(json: &str) -> Panels {
    match decode_daemon(json) {
        Ok(DaemonMessage::Panels(panels)) => panels,
        other => panic!("expected panels, got {other:?}"),
    }
}

fn decoded_reopen(json: &str) -> ReopenPanel {
    match decode_client(json) {
        Ok(ClientMessage::ReopenPanel(reopen)) => reopen,
        other => panic!("expected reopen_panel, got {other:?}"),
    }
}

#[test]
fn panels_carries_closed_panels() {
    let panels = panels_golden();
    assert_eq!(
        panels.closed,
        vec![ClosedPanel {
            id: s("notes"),
            title: Some(s("Notes")),
            renderer: Renderer::Markdown,
        }]
    );
    let base = golden_json("panels");
    assert_eq!(decoded_panels(&base), panels);

    let untitled = patched(&base, "/closed/0/title", Some(json!(null)));
    assert_eq!(decoded_panels(&untitled).closed[0].title, None);
    let missing_title = patched(&base, "/closed/0/title", None);
    assert_eq!(decoded_panels(&missing_title).closed[0].title, None);

    let empty = patched(&base, "/closed", Some(json!([])));
    assert!(decoded_panels(&empty).closed.is_empty());
}

#[test]
fn a_panels_without_closed_is_malformed() {
    let base = golden_json("panels");
    daemon_detail(&patched(&base, "/closed", None));
    daemon_detail(&patched(&base, "/closed", Some(json!(null))));
    daemon_detail(&patched(&base, "/closed", Some(json!({}))));
    daemon_detail(&patched(&base, "/closed/0/id", None));
    daemon_detail(&patched(&base, "/closed/0/renderer", None));
    daemon_detail(&patched(&base, "/closed/0/renderer", Some(json!("svg"))));
}

#[test]
fn reopen_panel_round_trips() {
    let golden = golden_json("reopen_panel");
    let message = client_golden("reopen_panel");
    assert_eq!(message.encode().unwrap(), control_frame(&golden));
    assert_eq!(
        decoded_reopen(&golden),
        match message {
            ClientMessage::ReopenPanel(reopen) => reopen,
            other => panic!("expected reopen_panel, got {other:?}"),
        }
    );

    let without_tile = ReopenPanel {
        request: RequestId(16),
        space: s(SPACE),
        panel: s("notes"),
        tile: None,
    };
    let encoded = ClientMessage::ReopenPanel(without_tile.clone())
        .encode()
        .unwrap();
    assert_eq!(
        encoded,
        control_frame(
            r#"{"type":"reopen_panel","request":16,"space":"/Users/me/src/trellis","panel":"notes","tile":null}"#
        )
    );
    let null_tile = patched(&golden, "/tile", Some(json!(null)));
    assert_eq!(decoded_reopen(&null_tile), without_tile);
    let missing_tile = patched(&golden, "/tile", None);
    assert_eq!(decoded_reopen(&missing_tile), without_tile);
}

#[test]
fn reopen_panel_without_its_ids_is_malformed() {
    let base = golden_json("reopen_panel");
    for field in ["request", "space", "panel"] {
        client_detail(&patched(&base, &format!("/{field}"), None));
    }
    client_detail(&patched(&base, "/tile", Some(json!(7))));
    client_detail(&patched(&base, "/request", Some(json!("16"))));
}

#[test]
fn panel_reopened_round_trips() {
    let golden = golden_json("panel_reopened");
    let message = PanelReopened {
        request: RequestId(16),
        space: s(SPACE),
        panel: s("notes"),
    };
    let encoded = DaemonMessage::PanelReopened(message.clone())
        .encode()
        .unwrap();
    assert_eq!(encoded, control_frame(&golden));
    assert_eq!(
        decode_daemon(&golden).unwrap(),
        DaemonMessage::PanelReopened(message)
    );
}

#[test]
fn close_panel_carries_its_revision() {
    let golden = golden_json("close_panel");
    assert!(golden.ends_with(r#""revision":9}"#));
    match decode_client(&golden) {
        Ok(ClientMessage::ClosePanel(close)) => assert_eq!(close.revision, 9),
        other => panic!("expected close_panel, got {other:?}"),
    }
    let max = patched(&golden, "/revision", Some(json!(u64::MAX)));
    match decode_client(&max) {
        Ok(ClientMessage::ClosePanel(close)) => assert_eq!(close.revision, u64::MAX),
        other => panic!("expected close_panel, got {other:?}"),
    }
}

#[test]
fn a_close_panel_without_revision_is_malformed() {
    let golden = golden_json("close_panel");
    client_detail(&patched(&golden, "/revision", None));
    client_detail(&patched(&golden, "/revision", Some(json!(null))));
    client_detail(&patched(&golden, "/revision", Some(json!(-1))));
}

#[test]
fn stale_panel_round_trips() {
    let golden = golden_json("stale_panel_error");
    let message = DaemonMessage::Error(ErrorMessage {
        code: ErrorCode::StalePanel,
        message: s("the panel scratch-1 has changed since revision 9, so it wasn't closed"),
        request: Some(RequestId(13)),
        attachment: None,
    });
    assert_eq!(message.encode().unwrap(), control_frame(&golden));
    assert_eq!(decode_daemon(&golden).unwrap(), message);
}

#[test]
fn stale_panel_is_daemon_only_and_unknown_codes_stay_bad_json() {
    let frame = control_frame(
        r#"{"type":"error","code":"stale_panels","message":"","request":1,"attachment":null}"#,
    );
    assert!(matches!(
        DaemonMessage::decode(&frame),
        Err(DecodeError::BadJson { .. })
    ));
    let frame = control_frame(
        r#"{"type":"error","code":"stale_panel","message":"","request":1,"attachment":null}"#,
    );
    assert!(matches!(
        ClientMessage::decode(&frame),
        Err(DecodeError::UnknownMessageType { .. })
    ));
}

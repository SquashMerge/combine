//! Protocol version 14: `panel_result_append`, the records a stream added to a panel's result.

mod common;

use combine_protocol::*;
use common::*;

fn decoded_append(json: &str) -> PanelResultAppend {
    match decode_daemon(json) {
        Ok(DaemonMessage::PanelResultAppend(m)) => m,
        other => panic!("expected panel_result_append, got {other:?}"),
    }
}

#[test]
fn an_append_round_trips_and_keeps_its_records_text() {
    let json = golden_json("panel_result_append");
    let append = decoded_append(&json);
    assert_eq!(append.result_id, 7);
    assert_eq!(append.from_seq, 12);
    assert_eq!(append.lines_dropped, 3);
    assert_eq!(
        append.records.as_str(),
        r#"[{"text":"one"},{"text":"two"}]"#
    );
    assert_eq!(
        DaemonMessage::PanelResultAppend(append).encode().unwrap(),
        control_frame(&json)
    );
}

#[test]
fn an_append_with_no_records_round_trips() {
    let json = golden_json("panel_result_append_empty");
    let append = decoded_append(&json);
    assert_eq!(append.records.as_str(), "[]");
    assert_eq!(
        DaemonMessage::PanelResultAppend(append).encode().unwrap(),
        control_frame(&json)
    );
}

#[test]
fn an_append_is_control_traffic_named_panel_result_append() {
    let append = decoded_append(&golden_json("panel_result_append"));
    let message = DaemonMessage::PanelResultAppend(append);
    assert_eq!(message.type_name(), "panel_result_append");
    assert_eq!(message.stream_attachment(), None);
}

#[test]
fn records_must_be_an_array() {
    let base = golden_json("panel_result_append");
    for value in [
        serde_json::json!({"text": "one"}),
        serde_json::json!(null),
        serde_json::json!(7),
        serde_json::json!("text"),
    ] {
        let detail = daemon_detail(&patched(&base, "/records", Some(value)));
        assert!(
            detail.starts_with("records must be a JSON array"),
            "{detail}"
        );
    }
    assert!(RecordsJson::new(s("{}")).is_err());
    assert!(RecordsJson::new(s("[")).is_err());
    assert!(RecordsJson::new(s("[]")).is_ok());
}

#[test]
fn an_append_needs_every_field() {
    let base = golden_json("panel_result_append");
    for field in [
        "space",
        "panel",
        "result_id",
        "from_seq",
        "records",
        "lines_dropped",
    ] {
        daemon_detail(&patched(&base, &format!("/{field}"), None));
    }
}

#[test]
fn a_hundred_records_of_8192_bytes_fit_a_frame() {
    let text = "x".repeat(8_192 - r#"{"text":""}"#.len());
    let record = format!(r#"{{"text":"{text}"}}"#);
    assert_eq!(record.len(), 8_192);
    let records = format!("[{}]", vec![record; 100].join(","));
    let append = DaemonMessage::PanelResultAppend(PanelResultAppend {
        space: s("/Users/me/src/trellis"),
        panel: s("log"),
        result_id: u64::MAX,
        from_seq: u64::MAX,
        records: RecordsJson::new(records).unwrap(),
        lines_dropped: u64::MAX,
        kept: None,
        updated_ms: None,
    });
    let frame = append.encode().unwrap();
    assert!(frame.len() <= MAX_FRAME_LEN as usize + 4);
    assert_eq!(DaemonMessage::decode(&frame).unwrap().0, append);
}

//! Protocol version 34: charts and tables that a stream updates, and a declared value axis.

mod common;

use combine_protocol::*;
use common::*;
use serde_json::json;

fn decoded(json: &str) -> DaemonMessage {
    decode_daemon(json).unwrap_or_else(|error| panic!("{json}: {error:?}"))
}

fn result(json: &str) -> PanelResult {
    match decoded(json) {
        DaemonMessage::PanelResult(m) => m,
        other => panic!("expected panel_result, got {other:?}"),
    }
}

#[test]
fn the_new_messages_are_control_traffic_with_their_names() {
    for key in ["panel_result_replace", "panel_stream_state"] {
        let message = decoded(&golden_json(key));
        assert_eq!(message.type_name(), key);
        assert_eq!(message.stream_attachment(), None);
    }
}

#[test]
fn a_replacement_and_a_state_need_every_field() {
    for (key, fields) in [
        (
            "panel_result_replace",
            &[
                "space",
                "panel",
                "result_id",
                "seq",
                "records",
                "updated_ms",
            ][..],
        ),
        (
            "panel_stream_state",
            &[
                "space",
                "panel",
                "result_id",
                "live",
                "lines_dropped",
                "points_skipped",
            ][..],
        ),
    ] {
        let base = golden_json(key);
        for field in fields {
            daemon_detail(&patched(&base, &format!("/{field}"), None));
            daemon_detail(&patched(&base, &format!("/{field}"), Some(json!(null))));
        }
    }
    let base = golden_json("panel_result_replace");
    let detail = daemon_detail(&patched(&base, "/records", Some(json!({"key": "a"}))));
    assert!(
        detail.starts_with("records must be a JSON array"),
        "{detail}"
    );
}

/// The three fields a log's message doesn't have are absent, never `null`.
#[test]
fn an_absent_field_isnt_null() {
    for (key, field) in [
        ("panel_result_append_points", "/kept"),
        ("panel_result_append_points", "/updated_ms"),
        ("panel_result_stream", "/stream"),
        ("panel_result_stream", "/stream/updated_ms"),
        ("panel_result_stream", "/descriptor/y_axis"),
    ] {
        let base = golden_json(key);
        decoded(&patched(&base, field, None));
        daemon_detail(&patched(&base, field, Some(json!(null))));
    }
    let base = golden_json("panel_result_stream");
    for field in ["/stream/live", "/stream/points_skipped"] {
        daemon_detail(&patched(&base, field, None));
    }
}

/// Counts and IDs past 2^53 stay exact.
#[test]
fn the_largest_numbers_round_trip() {
    let message = DaemonMessage::PanelResultReplace(PanelResultReplace {
        space: s("/Users/me/src/trellis"),
        panel: s("procs"),
        result_id: u64::MAX,
        seq: u64::MAX - 1,
        records: RecordsJson::new(s("[]")).unwrap(),
        updated_ms: u64::MAX,
    });
    let frame = message.encode().unwrap();
    assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
}

/// `appended` 0 says nothing about the records: before the first replacement a table shows its
/// base, which may be empty or not.
#[test]
fn a_result_no_update_reached_yet_may_hold_records_or_none() {
    let base = patched(
        &golden_json("panel_result_stream"),
        "/appended",
        Some(json!(0)),
    );
    let base = patched(&base, "/stream/updated_ms", None);
    for records in [json!([]), json!([{"key": "a", "cells": {}}])] {
        let reply = result(&patched(&base, "/result", Some(records.clone())));
        assert_eq!(reply.appended, 0);
        assert_eq!(reply.result.as_str(), records.to_string());
        assert_eq!(
            reply.stream,
            Some(Box::new(ResultStream {
                live: true,
                points_skipped: 12,
                updated_ms: None,
            }))
        );
    }
}

#[test]
fn a_range_has_one_spelling() {
    let base = golden_json("panel_result_stream");
    for (min, max, text) in [
        (json!(0), json!(100), r#"{"min":0,"max":100}"#),
        (json!(0.0), json!(100.0), r#"{"min":0,"max":100}"#),
        (json!(-0.0), json!(1e2), r#"{"min":0,"max":100}"#),
        (json!(-0.5), json!(0.25), r#"{"min":-0.5,"max":0.25}"#),
        (
            json!(-1e15),
            json!(1e15),
            r#"{"min":-1000000000000000,"max":1000000000000000}"#,
        ),
    ] {
        let value = json!({"min": min, "max": max});
        let reply = result(&patched(&base, "/descriptor/y_axis", Some(value)));
        assert_eq!(
            serde_json::to_string(&reply.descriptor.y_axis).unwrap(),
            text
        );
    }
}

#[test]
fn a_range_no_chart_can_draw_is_refused() {
    for (min, max) in [
        (0.0, 0.0),
        (1.0, 0.0),
        (0.0, f64::INFINITY),
        (f64::NAN, 1.0),
        (0.0, 1.1e15),
        (-1.1e15, 0.0),
        (1e12, 1e12 + 1.0),
    ] {
        assert_eq!(YAxis::new(min, max), None, "{min} to {max}");
    }
    assert!(YAxis::new(1_000_000.0, 1_000_001.0).is_some());
    assert!(YAxis::new(0.0, 1e-12).is_some());

    let base = golden_json("panel_result_stream");
    for value in [
        json!({"min": 1, "max": 0}),
        json!({"min": 0}),
        json!({"max": 1}),
        json!({"min": "0", "max": 1}),
        json!(1),
    ] {
        daemon_detail(&patched(&base, "/descriptor/y_axis", Some(value)));
    }
}

//! Protocol 20: selection requests and outcomes, and detail and diff results.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon, HASH};

const HOST: &str = "3f2b8c1e-5d4a-4e6f-9a7b-1c2d3e4f5a6b";
const VALUE: &str = r#"{"id":18446744073709551615, "numbers":[-0,1.00], "label":"\u0041"}"#;

#[test]
fn protocol_version_is_22() {
    assert_eq!(PROTOCOL_VERSION, 23);
    let hello = control_frame(r#"{"type":"hello","protocol_version":23}"#);
    let welcome = control_frame(&format!(
        r#"{{"type":"welcome","protocol_version":23,"host_id":"{HOST}"}}"#
    ));
    let mut sent = Vec::new();
    daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap();
    assert_eq!(sent, welcome);
    sent.clear();
    client_handshake(&mut welcome.as_slice(), &mut sent).unwrap();
    assert_eq!(sent, hello);
}

#[test]
fn versions_19_through_22_are_refused_in_both_directions() {
    for older in [19, 20, 21, 22] {
        let hello = control_frame(&format!(r#"{{"type":"hello","protocol_version":{older}}}"#));
        let mut sent = Vec::new();
        let error =
            daemon_handshake(&mut hello.as_slice(), &mut sent, &HostId(HOST.into())).unwrap_err();
        assert!(matches!(
            error,
            HandshakeError::VersionMismatch(VersionMismatch { client, daemon: 23 }) if client == older
        ));
        assert_eq!(
            sent,
            control_frame(&format!(
                r#"{{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client {older}, daemon 23","request":null,"attachment":null}}"#
            ))
        );

        let welcome = control_frame(&format!(
            r#"{{"type":"welcome","protocol_version":{older},"host_id":"{HOST}"}}"#
        ));
        let error = client_handshake(&mut welcome.as_slice(), &mut Vec::new()).unwrap_err();
        assert!(matches!(
            error,
            HandshakeError::VersionMismatch(VersionMismatch { client: 23, daemon }) if daemon == older
        ));

        let refused = control_frame(&format!(
            r#"{{"type":"error","code":"version_mismatch","message":"protocol version mismatch: client 23, daemon {older}","request":null,"attachment":null}}"#
        ));
        let error = client_handshake(&mut refused.as_slice(), &mut Vec::new()).unwrap_err();
        assert!(matches!(
            &error,
            HandshakeError::Refused(ErrorMessage {
                code: ErrorCode::VersionMismatch,
                request: None,
                attachment: None,
                ..
            })
        ));
        assert_eq!(
            error.to_string(),
            format!("protocol version mismatch: client 23, daemon {older}")
        );
    }
}

fn panel_result(record_type: &str, raw: String) -> PanelResult {
    PanelResult {
        request: RequestId(21),
        space: "/workspace".into(),
        panel: "detail".into(),
        result_id: 7,
        descriptor_hash: HASH.into(),
        kind_hash: Some(HASH.into()),
        descriptor: ResultDescriptor {
            record_type: record_type.into(),
            columns: None,
            x_axis: None,
        },
        result: ResultJson::new(raw).unwrap(),
        appended: 0,
        lines_dropped: 0,
    }
}

#[test]
fn panel_result_round_trips_detail_and_diff_types_without_rewriting_json() {
    let issue = format!(
        r#"{{"issue":{{"ref":{{"backend":"github","site":"github.com","scope":"o/r","id":"1"}},"title":"\u0041","state":"Open","native_state":"open","url":"https://github.com/o/r/issues/1","assignees":[],"labels":[],"updated_at":"2026-01-01T00:00:00Z"}}, "body_markdown" : "{}", "comments" : []}}"#,
        "x".repeat(8_192),
    );
    assert!(issue.len() > 8_192);
    let pr = r#"{"pull_request":{"ref":{"backend":"github","site":"github.com","scope":"o/r","id":"2"},"title":"\u0042","state":"Open","author":"dev","url":"https://github.com/o/r/pull/2","head":"feature","base":"main","updated_at":"2026-01-01T00:00:00Z"}, "body_markdown" : "", "comments" : []}"#;
    let diff = r#"{"path":"src\/lib.rs", "status":"Modified","binary":false,"additions":1,"deletions":0,"patch":"+x\n","truncated":true}"#;
    for (record_type, record) in [
        ("combine/issue_detail@1", issue.as_str()),
        ("combine/pull_request_detail@1", pr),
        ("combine/diff@1", diff),
    ] {
        let raw = format!(r#"{{ "type" : "{record_type}", "records" : [ {record} ] }}"#);
        let message = DaemonMessage::PanelResult(panel_result(record_type, raw.clone()));
        let frame = message.encode().unwrap();
        let length = u32::from_be_bytes(frame[..4].try_into().unwrap());
        assert_eq!(frame[4], 1);
        assert_eq!(length as usize, frame.len() - 4);
        assert!(length <= 1_048_576);
        let (DaemonMessage::PanelResult(reply), consumed) = DaemonMessage::decode(&frame).unwrap()
        else {
            panic!("expected panel_result");
        };
        assert_eq!(consumed, frame.len());
        assert_eq!(reply.descriptor.record_type, record_type);
        assert_eq!(reply.result.as_str().len(), raw.len());
        assert_eq!(reply.result.as_str().as_bytes(), raw.as_bytes());
        assert_eq!(DaemonMessage::PanelResult(reply).encode().unwrap(), frame);
    }
}

#[test]
fn panel_result_frame_limit_counts_the_kind_byte() {
    assert_eq!(MAX_FRAME_LEN, 1_048_576);
    let ty = "combine/diff@1";
    let frame = |pad| {
        let raw = format!(r#"{{"type":"{ty}","records":[{}]}}"#, " ".repeat(pad));
        DaemonMessage::PanelResult(panel_result(ty, raw)).encode()
    };
    // Padding exercises the wire cap, not the daemon's smaller raw-result limit.
    let pad = MAX_FRAME_LEN as usize + 4 - frame(0).unwrap().len();
    let exact = frame(pad).unwrap();
    assert_eq!(&exact[..4], &MAX_FRAME_LEN.to_be_bytes());
    assert_eq!(exact.len(), 4 + MAX_FRAME_LEN as usize);
    assert_eq!(DaemonMessage::decode(&exact).unwrap().1, exact.len());
    assert_eq!(
        frame(pad + 1).unwrap_err(),
        EncodeError::FrameTooLarge {
            length: 1_048_577,
            max: 1_048_576,
        }
    );
}

fn set_selection(fields: &str) -> String {
    format!(
        r#"{{"type":"set_selection","request":18446744073709551615,"space":"/workspace","key":"selected_issue",{fields}}}"#
    )
}

#[test]
fn set_selection_round_trips_reasons_and_exact_json_values() {
    for (reason, tag, value, expected) in [
        (SelectionReason::Gesture, "gesture", VALUE, None),
        (SelectionReason::Gesture, "gesture", "null", None),
        (SelectionReason::Cleared, "cleared", "null", Some(VALUE)),
        (SelectionReason::Restore, "restore", "false", None),
    ] {
        let expected_field = expected.map_or_else(String::new, |v| format!(r#","expected":{v}"#));
        let json = set_selection(&format!(
            r#""value":{value},"reason":"{tag}"{expected_field}"#
        ));
        let message = decode_client(&json).unwrap();
        assert_eq!(message.type_name(), "set_selection");
        assert_eq!(
            message,
            ClientMessage::SetSelection(SetSelection {
                request: RequestId(u64::MAX),
                space: "/workspace".into(),
                key: "selected_issue".into(),
                value: SelectionJson::new(value.into()).unwrap(),
                reason,
                expected: expected.map(|v| SelectionJson::new(v.into()).unwrap()),
            })
        );
        assert_eq!(message.encode().unwrap(), control_frame(&json));
    }
}

#[test]
fn set_selection_rejects_impossible_or_incomplete_requests() {
    for fields in [
        r#""reason":"gesture""#,
        r#""value":null,"reason":"restore""#,
        r#""value":null,"reason":"cleared""#,
        r#""value":null,"reason":"cleared","expected":null"#,
        r#""value":false,"reason":"cleared","expected":false"#,
        r#""value":null,"reason":"gesture","expected":null"#,
        r#""value":true,"reason":"restore","expected":false"#,
        r#""value":true,"reason":"unknown""#,
        r#""value":true,"reason":"gesture","panel":"list""#,
        r#""value":true,"reason":"gesture","value":null"#,
    ] {
        let json = set_selection(fields);
        assert!(
            matches!(decode_client(&json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
    let valid = set_selection(r#""value":null,"reason":"gesture""#);
    for key in ["".into(), "Selected".into(), "a-b".into(), "a".repeat(65)] {
        assert!(matches!(
            decode_client(&valid.replace("selected_issue", &key)),
            Err(DecodeError::BadJson { .. })
        ));
    }
    assert!(decode_client(&valid.replace("selected_issue", &"a".repeat(64))).is_ok());
}

#[test]
fn selection_values_obey_the_json_and_frame_limits() {
    let too_deep = format!("{}null{}", "[".repeat(128), "]".repeat(128));
    for value in [too_deep.as_str(), "1e400"] {
        let json = set_selection(&format!(r#""value":{value},"reason":"gesture""#));
        assert!(matches!(
            decode_client(&json),
            Err(DecodeError::BadJson { .. })
        ));
    }
    let value = format!("\"{}\"", "x".repeat(MAX_FRAME_LEN as usize));
    let json = set_selection(&format!(r#""value":{value},"reason":"gesture""#));
    assert!(matches!(
        decode_client(&json),
        Err(DecodeError::FrameTooLarge { .. })
    ));
}

fn selection_set(fields: &str) -> String {
    format!(
        r#"{{"type":"selection_set","request":42,"space":"/workspace","key":"selected_issue",{fields}}}"#
    )
}

#[test]
fn selection_set_round_trips_correlated_outcomes() {
    let applied = format!(r#""outcome":"applied","value":{VALUE}"#);
    let held = SelectionJson::new(VALUE.into()).unwrap();
    let empty = SelectionJson::new("null".into()).unwrap();
    let outcomes = [
        (
            applied.as_str(),
            SelectionSetOutcome::Applied { value: held },
        ),
        (
            r#""outcome":"ignored","value":null"#,
            SelectionSetOutcome::Ignored { value: empty },
        ),
        (
            r#""outcome":"refused","code":"unknown_key","message":"no kind in this space sets the key""#,
            SelectionSetOutcome::Refused {
                code: SelectionRefusalCode::UnknownKey,
                message: "no kind in this space sets the key".into(),
            },
        ),
        (
            r#""outcome":"refused","code":"schema_mismatch","message":"selection does not match the schema""#,
            SelectionSetOutcome::Refused {
                code: SelectionRefusalCode::SchemaMismatch,
                message: "selection does not match the schema".into(),
            },
        ),
        (
            r#""outcome":"refused","code":"schema_disagreement","message":"the space already has a kind that sets selected_issue with another schema""#,
            SelectionSetOutcome::Refused {
                code: SelectionRefusalCode::SchemaDisagreement,
                message:
                    "the space already has a kind that sets selected_issue with another schema"
                        .into(),
            },
        ),
    ];
    for (fields, outcome) in outcomes {
        let json = selection_set(fields);
        let message = decode_daemon(&json).unwrap();
        assert_eq!(message.type_name(), "selection_set");
        assert_eq!(message.stream_attachment(), None);
        assert_eq!(
            message,
            DaemonMessage::SelectionSet(SelectionSet {
                request: RequestId(42),
                space: "/workspace".into(),
                key: "selected_issue".into(),
                outcome,
            })
        );
        assert_eq!(message.encode().unwrap(), control_frame(&json));
    }
    for fields in [
        r#""outcome":"applied""#,
        r#""outcome":"ignored","value":null,"code":null"#,
        r#""outcome":"refused","code":"unknown_key","message":"no setter","value":null"#,
        r#""outcome":"refused","code":"invalid_request","message":"not ready""#,
    ] {
        assert!(matches!(
            decode_daemon(&selection_set(fields)),
            Err(DecodeError::BadJson { .. })
        ));
    }
}

#[test]
fn selection_cleared_round_trips_unrequested_pushes() {
    for (tag, reason) in [
        ("no_setter", SelectionClearReason::NoSetter),
        ("schema_changed", SelectionClearReason::SchemaChanged),
        (
            "schema_disagreement",
            SelectionClearReason::SchemaDisagreement,
        ),
    ] {
        let json = format!(
            r#"{{"type":"selection_cleared","space":"/workspace","key":"selected_issue","reason":"{tag}"}}"#
        );
        let message = decode_daemon(&json).unwrap();
        assert_eq!(message.type_name(), "selection_cleared");
        assert_eq!(message.stream_attachment(), None);
        assert_eq!(
            message,
            DaemonMessage::SelectionCleared(SelectionCleared {
                space: "/workspace".into(),
                key: "selected_issue".into(),
                reason,
            })
        );
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        let with_request = format!(r#"{},"request":null}}"#, json.trim_end_matches('}'));
        assert!(matches!(
            decode_daemon(&with_request),
            Err(DecodeError::BadJson { .. })
        ));
    }
}

fn panels(announcement: &str, marker: &str) -> String {
    format!(
        r#"{{"type":"panels","request":null,"space":"/workspace","panels":[{{"id":"detail","title":null,"renderer":"records","revision":7,"state":"validated","error":null,"created_by":null,"lifetime":"persistent","plugin":{{"reference":"jira@1/issue-detail","kind":{{"id":"combine/issue","hash":"{HASH}"}},"refresh":null,"manifest_hash":null,"announcement":{announcement}{marker}}}}}],"closed":[],"skipped":[],"error":null}}"#
    )
}

fn announcement(mark: &str, target: &str, freshness: &str) -> String {
    format!(
        r#"{{"result_id":7,"generation":18446744073709551614{target},"descriptor_hash":"{HASH}","record_type":"combine/issue@1","bytes":48213,"records":96,"errors":0,"records_capped":false,"as_of_ms":1,"finished_ms":2,"mark":"{mark}"{freshness}}}"#
    )
}

fn decode_panels(json: &str) -> Panels {
    let DaemonMessage::Panels(list) = decode_daemon(json).unwrap() else {
        panic!("expected panels");
    };
    list
}

#[test]
fn selection_empty_requires_null_announcement() {
    let empty = panels("null", r#","selection_empty":true"#);
    let mut list = decode_panels(&empty);
    let plugin = list.panels[0].plugin.as_mut().unwrap();
    assert!(plugin.selection_empty);
    assert_eq!(plugin.announcement, None);
    assert_eq!(
        DaemonMessage::Panels(list).encode().unwrap(),
        control_frame(&empty)
    );

    let conflict = panels(
        &announcement("current", "", ""),
        r#","selection_empty":true"#,
    );
    assert!(matches!(
        decode_daemon(&conflict),
        Err(DecodeError::BadJson { .. })
    ));
}

#[test]
fn result_metadata_is_exact_and_defaults_to_absent_or_false() {
    let stale = r#","target_generation":18446744073709551615"#;
    let current = r#","target_generation":18446744073709551614"#;
    for (mark, tag, target, target_json, fresh, freshness_json) in [
        (ResultMark::Current, "current", None, "", false, ""),
        (
            ResultMark::Failed,
            "failed",
            Some(u64::MAX),
            stale,
            false,
            "",
        ),
        (ResultMark::Stale, "stale", Some(u64::MAX), stale, false, ""),
        (
            ResultMark::Current,
            "current",
            Some(u64::MAX - 1),
            current,
            true,
            r#","fresh_publication":true"#,
        ),
    ] {
        let json = panels(&announcement(tag, target_json, freshness_json), "");
        let list = decode_panels(&json);
        let plugin = list.panels[0].plugin.as_ref().unwrap();
        assert!(!plugin.selection_empty);
        let result = plugin.announcement.as_ref().unwrap();
        assert_eq!(result.result_id, 7);
        assert_eq!(result.generation, u64::MAX - 1);
        assert_eq!(result.target_generation, target);
        assert_eq!(result.mark, mark);
        assert_eq!(result.fresh_publication, fresh);
        assert_eq!(
            DaemonMessage::Panels(list).encode().unwrap(),
            control_frame(&json)
        );
    }
    let absent = panels(&announcement("current", "", ""), "");
    let explicit_false = panels(
        &announcement("current", "", r#","fresh_publication":false"#),
        r#","selection_empty":false"#,
    );
    assert_eq!(
        DaemonMessage::Panels(decode_panels(&explicit_false))
            .encode()
            .unwrap(),
        control_frame(&absent)
    );
    let null_target = panels(
        &announcement("current", r#","target_generation":null"#, ""),
        "",
    );
    assert!(matches!(
        decode_daemon(&null_target),
        Err(DecodeError::BadJson { .. })
    ));
}

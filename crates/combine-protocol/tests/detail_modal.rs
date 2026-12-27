mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon, edited};
use serde_json::json;

const ROW: &str = r#"{"type":"select_detail_row","request":18446744073709551615,"space":"/work","key":"selected_issue","value":{"id":"7"},"source_panel":"issues","first_result_id":200,"row_result_id":201,"row_index":999,"target_generation":32}"#;
const RELATED: &str = r#"{"type":"select_detail_row","request":18446744073709551615,"space":"/work","source_panel":"@detail/4/0","first_result_id":9007199254740993,"target_generation":18446744073709551614,"related":{"list":"record","index":31,"source_activation":18446744073709551613}}"#;
const RETIRE: &str =
    r#"{"type":"retire_detail_modal","space":"/work","activation":18446744073709551615}"#;

#[test]
fn gestures_and_retirement_use_closed_frames_without_changing_selection() {
    for text in [ROW, RETIRE] {
        let bytes = control_frame(text);
        assert_eq!(decode_client(text).unwrap().encode().unwrap(), bytes);
    }
    let ordinary = r#"{"type":"set_selection","request":4,"space":"/work","key":"selected_issue","value":{"id":"7"},"reason":"gesture"}"#;
    let bytes = control_frame(ordinary);
    assert_eq!(decode_client(ordinary).unwrap().encode().unwrap(), bytes);
    for invalid in [
        ROW.replace(":999", ":1000"),
        ROW.replace(":999", ":-1"),
        ROW.replace(":999", ":1.0"),
        ROW.replace(":999", ":true"),
        ROW.replace(r#"{"id":"7"}"#, "null"),
        ROW.replace(r#""target_generation":32"#, r#""target_generation":null"#),
        ROW.replace(r#""target_generation":32"#, r#""row_index":1"#),
        ROW.replace(r#""target_generation":32"#, r#""reason":"gesture""#),
        edited(ROW, |row| {
            row.remove("row_result_id");
        }),
        edited(RETIRE, |retire| {
            retire.insert("owner".into(), json!(1));
        }),
    ] {
        assert!(decode_client(&invalid).is_err(), "{invalid}");
    }
}

#[test]
fn related_locator_is_a_closed_alternative_with_lossless_ids() {
    let placed = RELATED
        .replace("@detail/4/0", "issue")
        .replace(r#","target_generation":18446744073709551614"#, "")
        .replace(r#","source_activation":18446744073709551613"#, "")
        .replace("record", "detail");
    for text in [RELATED, &placed] {
        let message = decode_client(text).unwrap();
        assert_eq!(message.type_name(), "select_detail_row");
        assert_eq!(message.encode().unwrap(), control_frame(text));
        let ClientMessage::SelectRelatedDetail(request) = message else {
            panic!("not the related alternative");
        };
        assert_eq!(request.request, RequestId(u64::MAX));
        assert_eq!(request.first_result_id, 9_007_199_254_740_993);
        assert_eq!(request.related.index, 31);
        assert_eq!(
            request.related.source_activation,
            (text == RELATED).then_some(RequestId(u64::MAX - 2))
        );
    }
    for invalid in [
        RELATED.replace(":31", ":32"),
        RELATED.replace(":31", ":-1"),
        RELATED.replace(":31", ":1.0"),
        RELATED.replace(":31", ":true"),
        RELATED.replace("record", "issue"),
        RELATED.replace(r#""list":"record","#, ""),
        RELATED.replace(r#""index":31"#, r#""index":31,"index":1"#),
        RELATED.replace(r#""index":31"#, r#""index":31,"ref":{}"#),
        RELATED.replace(r#""index":31"#, r#""index":31,"pointer":"/links""#),
        RELATED.replace(
            r#"{"list":"record","index":31,"source_activation":18446744073709551613}"#,
            r#"["record",31,18446744073709551613]"#,
        ),
        RELATED.replace(
            r#""source_activation":18446744073709551613"#,
            r#""source_activation":null"#,
        ),
        RELATED.replace(
            r#""target_generation":18446744073709551614"#,
            r#""target_generation":null"#,
        ),
        RELATED.replace("9007199254740993", "18446744073709551616"),
        RELATED.replace(r#""related":{"#, r#""related":null,"related":{"#),
        RELATED.replace(r#""related":{"#, r#""row_index":0,"related":{"#),
        RELATED.replace(
            r#""related":{"#,
            r#""key":"selected_issue","value":{},"related":{"#,
        ),
        ROW.replace(
            r#""row_index":999"#,
            r#""row_index":999,"related":{"list":"detail","index":0}"#,
        ),
    ] {
        assert!(decode_client(&invalid).is_err(), "{invalid}");
    }
    let ClientMessage::SelectRelatedDetail(mut invalid) = decode_client(RELATED).unwrap() else {
        unreachable!()
    };
    invalid.related.index = 32;
    assert!(ClientMessage::SelectRelatedDetail(invalid)
        .encode()
        .is_err());
}

#[test]
fn detail_receipts_retain_the_actual_ordinary_value() {
    for status in [
        "opened",
        "pinned",
        "unavailable",
        "stale_source",
        "not_ready",
        "busy",
        "superseded",
    ] {
        for (outcome, value) in [("applied", r#"{"id":"7"}"#), ("ignored", "null")] {
            let text = format!(
                r#"{{"type":"detail_row_selected","request":4,"space":"/work","key":"selected_issue","outcome":"{outcome}","value":{value},"detail_outcome":"{status}"}}"#
            );
            let bytes = control_frame(&text);
            assert_eq!(decode_daemon(&text).unwrap().encode().unwrap(), bytes);
            let invalid = edited(&text, |reply| {
                reply.remove("detail_outcome");
            });
            assert!(decode_daemon(&invalid).is_err());
        }
    }
    let refused = r#"{"type":"detail_row_selected","request":4,"space":"/work","key":"selected_issue","outcome":"refused","code":"schema_mismatch","message":"wrong schema"}"#;
    let ordinary = refused.replace("detail_row_selected", "selection_set");
    for text in [refused, ordinary.as_str()] {
        let bytes = control_frame(text);
        assert_eq!(decode_daemon(text).unwrap().encode().unwrap(), bytes);
    }
    let invalid = edited(refused, |reply| {
        reply.insert("value".into(), json!(null));
    });
    assert!(decode_daemon(&invalid).is_err());
}

fn view(slot: u32) -> DetailModalView {
    DetailModalView {
        panel: format!("@detail/41/{slot}"),
        title: "Pull request".to_owned(),
        state: PanelState::Untrusted,
        error: None,
        plugin: PluginPanel {
            reference: "github@2/pr-detail".to_owned(),
            kind: None,
            refresh: None,
            manifest_hash: None,
            announcement: None,
            selection_empty: false,
            failed_generation: None,
            source_approval: None,
            worktree: None,
            topics: None,
        },
    }
}

#[test]
fn snapshots_bound_slots_text_and_reused_page_offers() {
    let snapshot = |views| {
        DaemonMessage::DetailModalState(DetailModalState {
            space: "/work".to_owned(),
            activation: RequestId(4),
            views,
        })
    };
    for views in [vec![], vec![view(0)], vec![view(0), view(1), view(2)]] {
        let message = snapshot(views);
        let bytes = message.encode().unwrap();
        assert_eq!(
            decode_daemon(std::str::from_utf8(&bytes[5..]).unwrap()).unwrap(),
            message
        );
    }
    let mut long = view(0);
    long.title = "é".repeat(65);
    let mut diagnostic = view(0);
    diagnostic.error = Some(PanelError {
        code: "failed".to_owned(),
        message: "💥".repeat(65),
        line: None,
        column: None,
        snippet: None,
    });
    for views in [
        vec![view(0), view(0)],
        vec![view(1)],
        vec![long],
        vec![diagnostic],
    ] {
        let message = snapshot(views);
        assert!(message.encode().is_err());
        assert!(decode_daemon(&serde_json::to_string(&message).unwrap()).is_err());
    }
    let message = snapshot(vec![view(0)]);
    let text = serde_json::to_string(&message).unwrap();
    for invalid in [
        text.replace(r#""error":null,"#, ""),
        text.replace(r#""error":null"#, r#""error":null,"lifetime":"scratch""#),
        text.replace("@detail/41/0", "@detail/041/0"),
        edited(&text, |state| {
            state.insert("views".into(), json!([view(0), view(1), view(2), view(0)]));
        }),
    ] {
        assert!(decode_daemon(&invalid).is_err(), "{invalid}");
    }
    let mut paged = view(0);
    let result: ResultAnnouncement = serde_json::from_value(json!({
        "result_id": 1, "generation": 1, "descriptor_hash": common::HASH,
        "record_type":"combine/diff@1","bytes":1,"records":0,"errors":0,
        "records_capped":false,"as_of_ms":1,"finished_ms":1,"mark":"current",
        "later_pages": (2_u64..=65).collect::<Vec<_>>(),
    }))
    .unwrap();
    paged.plugin.announcement = Some(result);
    assert!(snapshot(vec![paged.clone()]).encode().is_ok());
    paged
        .plugin
        .announcement
        .as_mut()
        .unwrap()
        .later_pages
        .push(66);
    let message = snapshot(vec![paged]);
    assert!(message.encode().is_err());
    assert!(decode_daemon(&serde_json::to_string(&message).unwrap()).is_err());
}

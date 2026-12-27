//! Protocol 26: a detail gesture names the panels its window shows.

mod common;

use combine_protocol::*;
use common::decode_client;

const ROW: &str = r#"{"type":"select_detail_row","request":3,"space":"/work","key":"selected_issue","value":{"id":"7"},"source_panel":"issues","first_result_id":1,"row_result_id":1,"row_index":0,"layout_tab":"main"}"#;
const RELATED: &str = r#"{"type":"select_detail_row","request":4,"space":"/work","source_panel":"detail","first_result_id":1,"related":{"list":"detail","index":0},"layout_tab":"main"}"#;

fn with(json: &str, panels: &str) -> String {
    format!(
        r#"{},"shown_panels":{panels}}}"#,
        json.strip_suffix('}').unwrap()
    )
}

fn shown(message: &ClientMessage) -> Option<&[String]> {
    match message {
        ClientMessage::SelectDetailRow(row) => row.shown_panels.as_deref(),
        ClientMessage::SelectRelatedDetail(related) => related.shown_panels.as_deref(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn both_detail_gestures_name_the_shown_panels_or_none() {
    let longest = serde_json::to_string(&vec!["p".repeat(255); SHOWN_PANELS_MAX]).unwrap();
    for json in [ROW, RELATED] {
        let without = decode_client(json).unwrap();
        assert_eq!(shown(&without), None);
        assert_eq!(serde_json::to_string(&without).unwrap(), json);
        for panels in ["[]", r#"["issues","detail"]"#, longest.as_str()] {
            let named = with(json, panels);
            let message = decode_client(&named).unwrap();
            assert_eq!(
                serde_json::to_string(&shown(&message).unwrap()).unwrap(),
                panels
            );
            let frame = message.encode().unwrap();
            assert_eq!(&frame[5..], named.as_bytes());
        }
    }
}

#[test]
fn a_list_that_is_too_long_or_holds_no_id_is_refused() {
    let many = serde_json::to_string(&vec!["p"; SHOWN_PANELS_MAX + 1]).unwrap();
    let long = serde_json::to_string(&["p".repeat(256)]).unwrap();
    for json in [ROW, RELATED] {
        for bad in [
            many.as_str(),
            long.as_str(),
            r#"[""]"#,
            r#"["a\u0007b"]"#,
            "[1]",
            "null",
            r#""issues""#,
        ] {
            assert!(decode_client(&with(json, bad)).is_err(), "{bad}");
        }
    }
}

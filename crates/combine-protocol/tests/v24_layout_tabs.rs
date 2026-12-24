//! Protocol 24: layout tabs (#289). The snapshot carries them, `move_panel` and `remove_panel`
//! name their source tile, and four ops change the tabs.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client};

fn mutate_json(op: &str) -> String {
    format!(
        r#"{{"type":"mutate_layout","request":6,"space":"/work","base_layout_revision":3,"ops":[{op}]}}"#
    )
}

fn mutate(op: LayoutOp) -> ClientMessage {
    ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(6),
        space: "/work".into(),
        base_layout_revision: 3,
        ops: vec![op],
    })
}

fn detail_of(op: &str) -> String {
    match decode_client(&mutate_json(op)) {
        Err(DecodeError::BadJson { detail }) => detail,
        other => panic!("{op}: {other:?}"),
    }
}

#[test]
fn the_tab_and_source_tile_ops_round_trip() {
    let ops = [
        (
            r#"{"op":"move_panel","panel":"p","from_tile":"a","to_tile":"b","index":2}"#,
            LayoutOp::MovePanel {
                panel: "p".into(),
                from_tile: "a".into(),
                to_tile: "b".into(),
                index: 2,
            },
        ),
        (
            r#"{"op":"remove_panel","panel":"p","tile":"a"}"#,
            LayoutOp::RemovePanel {
                panel: "p".into(),
                tile: "a".into(),
            },
        ),
        (
            r#"{"op":"add_tab","new_tab":"lt-1","new_tile":"t-1"}"#,
            LayoutOp::AddTab {
                new_tab: "lt-1".into(),
                new_tile: "t-1".into(),
            },
        ),
        (
            r#"{"op":"rename_tab","tab":"lt-1","name":"Review"}"#,
            LayoutOp::RenameTab {
                tab: "lt-1".into(),
                name: Some("Review".into()),
            },
        ),
        (
            r#"{"op":"rename_tab","tab":"lt-1","name":null}"#,
            LayoutOp::RenameTab {
                tab: "lt-1".into(),
                name: None,
            },
        ),
        (
            r#"{"op":"close_tab","tab":"lt-1"}"#,
            LayoutOp::CloseTab { tab: "lt-1".into() },
        ),
        (
            r#"{"op":"move_tab","tab":"lt-1","index":0}"#,
            LayoutOp::MoveTab {
                tab: "lt-1".into(),
                index: 0,
            },
        ),
    ];
    for (json, op) in ops {
        let json = mutate_json(json);
        let message = mutate(op);
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        assert_eq!(decode_client(&json).unwrap(), message);
    }
}

#[test]
fn a_rename_without_a_name_clears_it() {
    assert_eq!(
        decode_client(&mutate_json(r#"{"op":"rename_tab","tab":"lt-1"}"#)).unwrap(),
        mutate(LayoutOp::RenameTab {
            tab: "lt-1".into(),
            name: None,
        })
    );
}

#[test]
fn each_required_field_is_named_when_it_is_missing() {
    for (op, fields) in [
        (
            "move_panel",
            &[
                ("panel", r#""p""#),
                ("from_tile", r#""a""#),
                ("to_tile", r#""b""#),
                ("index", "0"),
            ][..],
        ),
        ("remove_panel", &[("panel", r#""p""#), ("tile", r#""a""#)]),
        (
            "add_tab",
            &[("new_tab", r#""lt-1""#), ("new_tile", r#""t-1""#)],
        ),
        ("rename_tab", &[("tab", r#""lt-1""#)]),
        ("close_tab", &[("tab", r#""lt-1""#)]),
        ("move_tab", &[("tab", r#""lt-1""#), ("index", "0")]),
    ] {
        for (missing, _) in fields {
            let rest: String = fields
                .iter()
                .filter(|(field, _)| field != missing)
                .map(|(field, value)| format!(r#","{field}":{value}"#))
                .collect();
            for null in [String::new(), format!(r#","{missing}":null"#)] {
                let detail = detail_of(&format!(r#"{{"op":"{op}"{rest}{null}}}"#));
                assert!(
                    detail.contains(&format!("`{op}` is missing `{missing}`")),
                    "{detail}"
                );
            }
        }
    }
}

#[test]
fn a_snapshot_carries_its_tabs_in_order_with_a_null_name_for_an_unnamed_one() {
    let tile = |id: &str| LayoutNode::Tile {
        id: id.into(),
        panels: vec![],
        active: None,
    };
    let message = DaemonMessage::Layout(Layout {
        request: None,
        layout: LayoutSnapshot {
            space: "/work".into(),
            layout_revision: 4,
            tabs: vec![
                LayoutTab {
                    id: "main".into(),
                    name: None,
                    root: tile("main"),
                },
                LayoutTab {
                    id: "lt-1".into(),
                    name: Some("Review".into()),
                    root: tile("t-1"),
                },
            ],
            read_only: false,
            error: None,
            dropped: None,
        },
    });
    let json = r#"{"type":"layout","request":null,"layout":{"space":"/work","layout_revision":4,"tabs":[{"id":"main","name":null,"root":{"type":"tile","id":"main","panels":[],"active":null}},{"id":"lt-1","name":"Review","root":{"type":"tile","id":"t-1","panels":[],"active":null}}],"read_only":false,"error":null,"dropped":null}}"#;
    let frame = control_frame(json);
    assert_eq!(message.encode().unwrap(), frame);
    assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
}

fn row() -> SelectDetailRow {
    SelectDetailRow::new(
        RequestId(3),
        "/work".into(),
        "selected_issue".into(),
        SelectionJson::new(r#"{"id":"7"}"#.into()).unwrap(),
        "issues".into(),
        1,
        1,
        0,
        None,
    )
}

fn related() -> SelectRelatedDetail {
    SelectRelatedDetail::new(
        RequestId(4),
        "/work".into(),
        "detail".into(),
        1,
        None,
        RelatedDetailLocator {
            list: RelatedDetailList::Detail,
            index: 0,
            source_activation: None,
        },
    )
}

/// Both detail gestures with `tab`, which is set after `new`.
fn detail_gestures(tab: Option<&str>) -> [ClientMessage; 2] {
    let mut row = row();
    row.layout_tab = tab.map(str::to_owned);
    let mut related = related();
    related.layout_tab = tab.map(str::to_owned);
    [
        ClientMessage::SelectDetailRow(row),
        ClientMessage::SelectRelatedDetail(related),
    ]
}

#[test]
fn a_detail_gesture_names_the_layout_tab_it_was_made_in_or_none() {
    let longest = "t".repeat(256);
    for tab in [None, Some("lt-1"), Some(longest.as_str())] {
        for message in detail_gestures(tab) {
            let frame = message.encode().unwrap();
            let json = std::str::from_utf8(&frame[5..]).unwrap();
            assert_eq!(json.contains("layout_tab"), tab.is_some(), "{json}");
            assert_eq!(decode_client(json).unwrap(), message);
        }
    }
}

#[test]
fn a_detail_gesture_refuses_a_tab_that_is_no_id() {
    let long = "t".repeat(257);
    for tab in ["", "a\nb", long.as_str()] {
        for message in detail_gestures(Some(tab)) {
            assert!(message.encode().is_err(), "{tab:?}");
        }
    }
    let frame = detail_gestures(None)[0].encode().unwrap();
    let json = std::str::from_utf8(&frame[5..]).unwrap();
    for invalid in [r#""a\u0007b""#, r#""""#, "null"] {
        let with = json.replacen('{', &format!(r#"{{"layout_tab":{invalid},"#), 1);
        assert!(decode_client(&with).is_err(), "{with}");
    }
}

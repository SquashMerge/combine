//! Protocol 24: the project file a panel shows, in its `panels` entry (#380).

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon, golden_json, patched};
use serde_json::json;

fn entry(tail: &str) -> String {
    format!(
        r#"{{"id":"plan","title":"Plan","renderer":"markdown","revision":7,"state":"validated","error":null,"created_by":null,"lifetime":"persistent","plugin":null{tail}}}"#
    )
}

fn summary(file: Option<Box<FollowedFile>>) -> PanelSummary {
    PanelSummary {
        id: "plan".into(),
        title: Some("Plan".into()),
        renderer: Renderer::Markdown,
        revision: 7,
        state: PanelState::Validated,
        error: None,
        created_by: None,
        lifetime: PanelLifetime::Persistent,
        plugin: None,
        file,
        page: None,
    }
}

#[test]
fn a_file_panel_names_its_file_and_its_problem() {
    let file = |problem: Option<&str>| {
        Some(Box::new(FollowedFile {
            path: "docs/plan.md".into(),
            problem: problem.map(str::to_owned),
        }))
    };
    for (tail, file) in [
        // Every other panel's entry is what it was, and one without the field still decodes.
        ("", None),
        (r#","file":{"path":"docs/plan.md"}"#, file(None)),
        (
            r#","file":{"path":"docs/plan.md","problem":"the file doesn't exist"}"#,
            file(Some("the file doesn't exist")),
        ),
    ] {
        let json = entry(tail);
        let summary = summary(file);
        assert_eq!(serde_json::to_string(&summary).unwrap(), json);
        assert_eq!(
            serde_json::from_str::<PanelSummary>(&json).unwrap(),
            summary
        );
    }
}

#[test]
fn a_later_part_is_asked_for_by_its_revision_and_offset() {
    for (tail, from) in [
        ("", None),
        (
            r#","from":{"revision":18446744073709551615,"offset":4294967295}"#,
            Some(PanelPart {
                revision: u64::MAX,
                offset: u32::MAX,
            }),
        ),
    ] {
        let json =
            format!(r#"{{"type":"get_panel","request":6,"space":"/w","panel":"plan"{tail}}}"#);
        let message = ClientMessage::GetPanel(GetPanel {
            request: RequestId(6),
            space: "/w".into(),
            panel: "plan".into(),
            from,
        });
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        assert_eq!(decode_client(&json).unwrap(), message);
    }
}

#[test]
fn a_part_says_where_the_next_one_starts() {
    for (tail, next) in [("", None), (r#","next":4"#, Some(4))] {
        let json = format!(
            r##"{{"type":"panel","request":6,"space":"/w","id":"plan","revision":7,"renderer":"markdown","source":"# a\n","state":"validated","error":null,"descriptor":null,"result":null{tail}}}"##
        );
        let message = DaemonMessage::Panel(Panel {
            request: RequestId(6),
            space: "/w".into(),
            id: "plan".into(),
            revision: 7,
            renderer: Renderer::Markdown,
            source: "# a\n".into(),
            state: PanelState::Validated,
            error: None,
            descriptor: None,
            result: None,
            next,
        });
        assert_eq!(message.encode().unwrap(), control_frame(&json));
        assert_eq!(decode_daemon(&json).unwrap(), message);
    }
}

#[test]
fn an_open_names_its_tile_or_says_null() {
    let base = golden_json("open_file");
    for tile in [None, Some("a")] {
        match decode_client(&patched(&base, "/tile", Some(json!(tile)))).unwrap() {
            ClientMessage::OpenFile(open) => assert_eq!(open.tile.as_deref(), tile),
            other => panic!("expected open_file, got {other:?}"),
        }
    }
    for field in ["request", "space", "path", "tile"] {
        assert!(decode_client(&patched(&base, &format!("/{field}"), None)).is_err());
    }
}

#[test]
fn a_listing_needs_every_field() {
    let base = golden_json("files");
    for field in ["request", "space", "files", "truncated"] {
        assert!(decode_daemon(&patched(&base, &format!("/{field}"), None)).is_err());
    }
}

#[test]
fn a_file_at_the_base_is_one_of_four_answers() {
    let base = golden_json("file_base");
    for (result, decoded) in [
        (json!({"type": "same"}), Some(FileBaseResult::Same)),
        (json!({"type": "absent"}), Some(FileBaseResult::Absent)),
        (
            json!({"type": "text", "blob": "1f", "part": ""}),
            Some(FileBaseResult::Text {
                blob: "1f".into(),
                part: String::new(),
                next: None,
            }),
        ),
        (
            json!({"type": "problem", "code": "base_link", "message": "m"}),
            Some(FileBaseResult::Problem {
                code: "base_link".into(),
                message: "m".into(),
            }),
        ),
        (json!({"type": "text", "part": "a"}), None),
        (json!({"type": "text", "blob": "1f"}), None),
        (json!({"type": "problem", "code": "base_link"}), None),
        (json!({"type": "problem", "message": "m"}), None),
        (json!({"type": "gone"}), None),
        (json!({}), None),
    ] {
        let message = decode_daemon(&patched(&base, "/result", Some(result.clone())));
        match (message, decoded) {
            (Ok(DaemonMessage::FileBase(found)), Some(expected)) => {
                assert_eq!(found.result, expected);
                let encoded = serde_json::to_value(&found.result).unwrap();
                assert_eq!(encoded, result);
            }
            (Err(_), None) => {}
            other => panic!("{result}: {other:?}"),
        }
    }
    for field in ["request", "path", "base", "commit", "result"] {
        assert!(decode_daemon(&patched(&base, &format!("/{field}"), None)).is_err());
    }
}

#[test]
fn asking_for_the_base_needs_only_the_panel() {
    let base = golden_json("get_file_base_part");
    for field in ["request", "space", "panel", "from/blob", "from/offset"] {
        let without = patched(&base, &format!("/{field}"), None);
        assert!(decode_client(&without).is_err(), "{field}");
    }
    match decode_client(&patched(&base, "/from", None)).unwrap() {
        ClientMessage::GetFileBase(get) => assert_eq!((get.known, get.from), (None, None)),
        other => panic!("expected get_file_base, got {other:?}"),
    }
}

#[test]
fn a_snippet_is_its_lines_or_a_problem() {
    let base = golden_json("snippet");
    for (result, decodes) in [
        (
            json!({"type": "lines", "first": 1, "last": 1, "from": "github", "lines": []}),
            true,
        ),
        (
            json!({"type": "problem", "code": "c", "message": "m"}),
            true,
        ),
        (
            json!({"type": "lines", "last": 1, "from": "project", "lines": []}),
            false,
        ),
        (
            json!({"type": "lines", "first": 1, "from": "project", "lines": []}),
            false,
        ),
        (
            json!({"type": "lines", "first": 1, "last": 1, "from": "project"}),
            false,
        ),
        (
            json!({"type": "lines", "first": 1, "last": 1, "lines": []}),
            false,
        ),
        (
            json!({"type": "lines", "first": 1, "last": 1, "from": "gitlab", "lines": []}),
            false,
        ),
        (json!({"type": "problem", "code": "c"}), false),
        (json!({"type": "problem", "message": "m"}), false),
        (json!({"type": "gone"}), false),
    ] {
        let message = decode_daemon(&patched(&base, "/result", Some(result.clone())));
        assert_eq!(message.is_ok(), decodes, "{result}");
    }
    let base = golden_json("get_snippet");
    for field in ["request", "space", "panel", "url"] {
        assert!(decode_client(&patched(&base, &format!("/{field}"), None)).is_err());
    }
}

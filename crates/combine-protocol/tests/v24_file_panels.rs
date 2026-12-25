//! Protocol 24: the project file a panel shows, in its `panels` entry (#380).

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon};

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

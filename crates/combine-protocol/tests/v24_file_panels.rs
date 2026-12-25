//! Protocol 24: the project file a panel shows, in its `panels` entry (#380).

use combine_protocol::*;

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

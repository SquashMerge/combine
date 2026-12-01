#![cfg(feature = "test-support")]
//! Plugin panels are in the panel store but never reach a client: the `panels` message, the
//! panel operations, the layout, the event bus and the pushes stay as they are for static
//! panels. Over the running server with in-memory stores.

mod common;
mod daemon_support;
mod panel_support;

use std::collections::BTreeMap;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, ErrorCode, ErrorMessage, GetPanel, Layout,
    PanelState, Panels, PinPanel, RenderStatus, ReopenPanel, ReportRender, RequestId, WireMessage,
};
use combined::core::{LayoutTiming, PanelCreate, PanelUpdate, LAYOUT_FILE};
use combined::model::{
    BusEvent, Lifetime, PanelBody, PluginPanelFile, PluginRef, ACTIVE_TERMINAL_TAB,
};
use daemon_support::{wait_until, WireClient};
use panel_support::{
    markdown, named, next_panels, watch_panels, PanelRig, PanelServerConfig, WAIT,
};
use serde_json::{json, Value};

/// How long a test waits to be sure nothing is sent.
const QUIET: Duration = Duration::from_millis(400);
const PLUGIN_JSON: &str =
    r#"{"version":1,"plugin":"jira@1/issue-list","params":{"project":"PROJ"},"title":"Issues"}"#;
const STATIC_JSON: &str = r#"{"version":1,"renderer":"markdown","title":"Doc"}"#;

/// Writes soon after a layout change.
const PROMPT: LayoutTiming = LayoutTiming {
    debounce_ms: 20,
    max_wait_ms: 100,
    retry_ms: 3_600_000,
};

fn loaded_rig() -> PanelRig {
    let rig = PanelRig::with_config(PanelServerConfig {
        layout_timing: PROMPT,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    assert!(
        wait_until(WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the space's panels were never read"
    );
    rig
}

fn json_path(id: &str) -> String {
    format!("panels/{id}/panel.json")
}

fn plugin_create(id: &str) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_owned()),
        lifetime: Lifetime::Persistent,
        body: PanelBody::Plugin(PluginPanelFile {
            reference: PluginRef::parse("jira@1/issue-list").unwrap(),
            params: BTreeMap::from([("project".to_owned(), json!("PROJ"))]),
        }),
        title: Some("Issues".to_owned()),
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: String::new(),
    }
}

/// Writes a plugin `panel.json` as someone outside the daemon would, and waits for the store to
/// hold the panel.
fn write_plugin(rig: &PanelRig, id: &str) {
    rig.store
        .write_outside(&rig.space, &json_path(id), PLUGIN_JSON.as_bytes().to_vec());
    assert!(
        wait_until(WAIT, || is_plugin(rig, id)),
        "the plugin panel {id} was never read"
    );
}

/// Whether the store holds the panel with a plugin body, read through the MCP-side panel API.
fn is_plugin(rig: &PanelRig, id: &str) -> bool {
    rig.panels
        .get(&rig.space, id)
        .is_ok_and(|(view, _)| matches!(view.file.body, PanelBody::Plugin(_)))
}

fn listed_ids(panels: &Panels) -> Vec<&str> {
    panels
        .panels
        .iter()
        .map(|panel| panel.id.as_str())
        .collect()
}

fn closed_ids(panels: &Panels) -> Vec<&str> {
    panels
        .closed
        .iter()
        .map(|panel| panel.id.as_str())
        .collect()
}

fn encoded(panels: &Panels) -> Vec<u8> {
    DaemonMessage::Panels(panels.clone()).encode().unwrap()
}

fn topics_of(events: &[BusEvent], panel: &str) -> Vec<String> {
    events
        .iter()
        .filter(|event| {
            let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
            payload["panel"] == panel
        })
        .map(|event| event.topic.clone())
        .collect()
}

fn names(layout: &Layout) -> Vec<String> {
    fn walk(node: &Value, into: &mut Vec<String>) {
        if node["type"] == "tile" {
            into.extend(
                node["panels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|panel| panel.as_str().unwrap().to_string())
                    .filter(|panel| panel != ACTIVE_TERMINAL_TAB),
            );
        } else {
            walk(&node["a"], into);
            walk(&node["b"], into);
        }
    }
    let mut found = Vec::new();
    walk(
        &serde_json::to_value(&layout.layout.root).unwrap(),
        &mut found,
    );
    found
}

fn stored_names(rig: &PanelRig) -> Option<Vec<String>> {
    let layout: Value = serde_json::from_slice(&rig.bytes(LAYOUT_FILE)?).unwrap();
    let mut found = Vec::new();
    fn walk(node: &Value, into: &mut Vec<String>) {
        if node["type"] == "tile" {
            into.extend(
                node["panels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|panel| panel.as_str().unwrap().to_string())
                    .filter(|panel| panel != ACTIVE_TERMINAL_TAB),
            );
        } else {
            walk(&node["a"], into);
            walk(&node["b"], into);
        }
    }
    walk(&layout["root"], &mut found);
    Some(found)
}

fn expect_error(client: &WireClient, request: u64) -> ErrorMessage {
    match client.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.request, Some(RequestId(request)));
            error
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

#[test]
fn the_panels_message_is_byte_identical_with_a_plugin_panel_folder() {
    let rig = loaded_rig();
    for id in ["a", "b", "c"] {
        let made = rig.create(named(id, markdown("# one"))).unwrap();
        rig.wait_state(&made.id, PanelState::Validated);
    }
    rig.panels.close(&rig.space, "c").unwrap();
    let mut before = rig.client();
    let (_, without) = watch_panels(&mut before, &rig.space, 1);
    assert_eq!(listed_ids(&without), ["a", "b"]);
    assert_eq!(closed_ids(&without), ["c"]);

    write_plugin(&rig, "plug");
    rig.panels.close(&rig.space, "plug").unwrap();
    let mut after = rig.client();
    let (_, with) = watch_panels(&mut after, &rig.space, 1);

    assert_eq!(listed_ids(&with), ["a", "b"]);
    assert_eq!(closed_ids(&with), ["c"]);
    assert!(with.skipped.is_empty(), "{with:?}");
    assert_eq!(encoded(&with), encoded(&without));
    assert_eq!(
        next_panels(&before, QUIET),
        None,
        "a push to the first watcher"
    );
}

#[test]
fn wire_ops_answer_a_plugin_panel_id_as_unknown() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let space = rig.space.0.clone();
    let ask = |client: &mut WireClient, request: u64, panel: &str, op: u8| {
        let (space, panel) = (space.clone(), panel.to_owned());
        client.send(&match op {
            0 => ClientMessage::GetPanel(GetPanel {
                request: RequestId(request),
                space,
                panel,
            }),
            1 => ClientMessage::ClosePanel(ClosePanel {
                request: RequestId(request),
                space,
                panel,
                revision: 1,
            }),
            2 => ClientMessage::PinPanel(PinPanel {
                request: RequestId(request),
                space,
                panel,
            }),
            _ => ClientMessage::ReopenPanel(ReopenPanel {
                request: RequestId(request),
                space,
                panel,
                tile: None,
            }),
        });
    };
    for op in 0..4u8 {
        let request = 10 + u64::from(op);
        ask(&mut client, request, "plug", op);
        let plugin = expect_error(&client, request);
        ask(&mut client, request + 100, "ghost", op);
        let missing = expect_error(&client, request + 100);
        assert_eq!(plugin.code, ErrorCode::UnknownPanel, "op {op}: {plugin:?}");
        assert_eq!(plugin.code, missing.code, "op {op}");
        assert_eq!(
            plugin.message.replace("plug", "ID"),
            missing.message.replace("ghost", "ID"),
            "op {op}"
        );
    }

    let panel = rig.panels.get(&rig.space, "plug").unwrap().0;
    client.send(&ClientMessage::ReportRender(ReportRender {
        space: space.clone(),
        panel: "plug".to_owned(),
        revision: panel.revision,
        status: RenderStatus::Rendered,
        error: None,
    }));
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(900),
        space,
        panel: "a/b".to_owned(),
    }));
    let sync = expect_error(&client, 900);
    assert_eq!(sync.code, ErrorCode::InvalidRequest);
    assert_eq!(
        rig.panels.render_status(&rig.space, "plug").unwrap(),
        Vec::new()
    );
    assert!(is_plugin(&rig, "plug"));
}

#[test]
fn a_plugin_panel_is_never_placed() {
    let rig = loaded_rig();
    let made = rig.create(plugin_create("plug")).unwrap();
    assert_eq!(made.state, PanelState::Validated);
    let doc = rig.create(named("doc", markdown("# one"))).unwrap();
    rig.wait_state(&doc.id, PanelState::Validated);

    assert!(
        wait_until(WAIT, || stored_names(&rig) == Some(vec!["doc".to_owned()])),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(names(&layout), ["doc"]);
}

#[test]
fn a_plugin_panel_change_pushes_nothing() {
    let rig = loaded_rig();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    let made = rig.create(plugin_create("plug")).unwrap();
    rig.store.write_outside(
        &rig.space,
        &json_path("plug"),
        PLUGIN_JSON.replace("PROJ", "OTHER").into_bytes(),
    );
    assert!(wait_until(WAIT, || {
        rig.panels
            .get(&rig.space, "plug")
            .is_ok_and(|(view, _)| view.revision != made.revision)
    }));
    rig.panels
        .update(
            &rig.space,
            "plug",
            PanelUpdate {
                content: None,
                title: Some(Some("Renamed".to_owned())),
            },
        )
        .unwrap();
    rig.panels.remove(&rig.space, "plug").unwrap();
    assert!(wait_until(WAIT, || rig.bytes(&json_path("plug")).is_none()));

    assert_eq!(next_panels(&client, QUIET), None);
}

#[test]
fn a_plugin_panel_appends_no_panel_events() {
    let rig = loaded_rig();
    rig.create(plugin_create("plug")).unwrap();
    rig.store.write_outside(
        &rig.space,
        &json_path("plug"),
        PLUGIN_JSON.replace("PROJ", "OTHER").into_bytes(),
    );
    rig.panels.remove(&rig.space, "plug").unwrap();
    let doc = rig.create(named("doc", markdown("# one"))).unwrap();
    rig.wait_state(&doc.id, PanelState::Validated);

    let events = rig.wait_events(&rig.space, |events| {
        events.iter().any(|event| {
            event.topic == "panel.state"
                && event.payload.contains("doc")
                && event.payload.contains("validated")
        })
    });
    assert_eq!(topics_of(&events, "plug"), Vec::<String>::new());
    assert_eq!(
        topics_of(&events, "doc"),
        ["panel.created", "panel.state", "panel.state"]
    );
}

#[test]
fn a_static_panel_turned_plugin_leaves_the_wire_once() {
    let rig = loaded_rig();
    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        STATIC_JSON.as_bytes().to_vec(),
    );
    rig.store
        .write_outside(&rig.space, "panels/flip/content.md", b"# one".to_vec());
    assert!(wait_until(WAIT, || {
        rig.panels
            .get(&rig.space, "flip")
            .is_ok_and(|(view, _)| view.state == PanelState::Validated)
    }));
    let mut client = rig.client();
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(listed_ids(&first), ["flip"]);

    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        PLUGIN_JSON.as_bytes().to_vec(),
    );

    let push = next_panels(&client, WAIT).expect("the panel never left the wire");
    assert_eq!(push.request, None);
    assert!(push.panels.is_empty() && push.closed.is_empty(), "{push:?}");
    assert_eq!(next_panels(&client, QUIET), None, "a second push");
    assert!(is_plugin(&rig, "flip"));

    let events = rig.wait_events(&rig.space, |events| {
        topics_of(events, "flip").contains(&"panel.removed".to_owned())
    });
    let flip = topics_of(&events, "flip");
    assert_eq!(flip.iter().filter(|t| *t == "panel.removed").count(), 1);
    assert_eq!(flip.last().map(String::as_str), Some("panel.removed"));
}

#[test]
fn a_plugin_panel_turned_static_joins_the_wire_once() {
    let rig = loaded_rig();
    write_plugin(&rig, "flip");
    let mut client = rig.client();
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    assert!(first.panels.is_empty());

    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        STATIC_JSON.as_bytes().to_vec(),
    );
    rig.store
        .write_outside(&rig.space, "panels/flip/content.md", b"# one".to_vec());

    let mut joined = None;
    while joined.is_none() {
        let push = next_panels(&client, WAIT).expect("the panel never joined the wire");
        assert_eq!(push.request, None);
        joined = push
            .panels
            .iter()
            .find(|panel| panel.id == "flip" && panel.state == PanelState::Validated)
            .cloned();
    }
    assert_eq!(joined.unwrap().title.as_deref(), Some("Doc"));
    assert!(!is_plugin(&rig, "flip"));

    let events = rig.wait_events(&rig.space, |events| {
        topics_of(events, "flip").contains(&"panel.state".to_owned())
    });
    let flip = topics_of(&events, "flip");
    assert_eq!(&flip[..2], ["panel.created", "panel.state"], "{flip:?}");
}

#[test]
fn skipped_lists_a_malformed_plugin_panel_json_only() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    rig.store.write_outside(
        &rig.space,
        &json_path("bad"),
        br#"{"version":1,"plugin":"nonsense"}"#.to_vec(),
    );
    rig.store.write_outside(
        &rig.space,
        &json_path("both"),
        br#"{"version":1,"plugin":"jira@1/issue-list","renderer":"markdown"}"#.to_vec(),
    );
    assert!(wait_until(WAIT, || {
        rig.panels
            .list(&rig.space)
            .is_ok_and(|list| list.skipped.len() == 2)
    }));

    let mut client = rig.client();
    let (_, panels) = watch_panels(&mut client, &rig.space, 1);
    let skipped: Vec<(&str, &str)> = panels
        .skipped
        .iter()
        .map(|skipped| (skipped.panel.as_str(), skipped.reason.as_str()))
        .collect();
    assert_eq!(
        skipped,
        [
            ("bad", "plugin must be <plugin>@<major>/<panel type>"),
            (
                "both",
                "panel.json has both renderer and plugin; a panel is one or the other"
            ),
        ]
    );
    assert!(panels.panels.is_empty());
}

#[test]
fn a_layout_naming_a_plugin_panel_is_kept_as_is() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    let layout = r#"{"version":1,"root":{"type":"tile","id":"main","panels":["plug"],"active":"plug"},"groups":[]}"#;
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, layout.as_bytes().to_vec());

    let mut client = rig.client();
    let mut seen = Vec::new();
    for _ in 0..50 {
        let (found, _) = watch_panels(&mut client, &rig.space, 1);
        seen = names(&found);
        if seen == ["plug"] {
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(seen, ["plug"]);
    std::thread::sleep(QUIET);
    assert_eq!(rig.bytes(LAYOUT_FILE), Some(layout.as_bytes().to_vec()));
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);
}

#[test]
fn a_panel_that_turns_plugin_during_its_reopen_is_unknown_and_never_placed() {
    let rig = loaded_rig();
    let doc = rig.create(named("doc", markdown("# one"))).unwrap();
    rig.wait_state(&doc.id, PanelState::Validated);
    assert!(
        wait_until(WAIT, || stored_names(&rig) == Some(vec!["doc".to_owned()])),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
    rig.panels.close(&rig.space, "doc").unwrap();
    assert!(
        wait_until(WAIT, || stored_names(&rig) == Some(Vec::new())),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
    let mut client = rig.client();
    let (layout, panels) = watch_panels(&mut client, &rig.space, 1);
    assert!(names(&layout).is_empty());
    assert_eq!(closed_ids(&panels), ["doc"]);
    // The folder now holds a plugin panel, and no watch event has said so.
    rig.store.write_quiet(
        &rig.space,
        &json_path("doc"),
        PLUGIN_JSON.as_bytes().to_vec(),
    );

    client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(2),
        space: rig.space.0.clone(),
        panel: "doc".to_owned(),
        tile: None,
    }));
    let mut seen = Vec::new();
    let answer = loop {
        let message = client.recv();
        let done = match &message {
            DaemonMessage::PanelReopened(reopened) => reopened.request == RequestId(2),
            DaemonMessage::Error(error) => error.request == Some(RequestId(2)),
            _ => false,
        };
        if done {
            break message;
        }
        seen.push(message);
    };
    while let Some(message) = client.recv_within(QUIET) {
        seen.push(message);
    }
    match &answer {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::UnknownPanel, "{error:?}");
            assert_eq!(error.message, expect_unknown_message(&rig));
        }
        other => panic!("the reopen was answered {other:?}; seen {seen:?}"),
    }
    for message in &seen {
        if let DaemonMessage::Layout(layout) = message {
            assert!(names(layout).is_empty(), "a layout names doc: {seen:?}");
        }
    }
    assert_eq!(stored_names(&rig), Some(Vec::new()));
    assert!(is_plugin(&rig, "doc"));
}

/// What a reopen of an ID the space doesn't have is answered.
fn expect_unknown_message(rig: &PanelRig) -> String {
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(90),
        space: rig.space.0.clone(),
        panel: "ghost".to_owned(),
        tile: None,
    }));
    expect_error(&client, 90).message.replace("ghost", "doc")
}

#![cfg(feature = "test-support")]
//! Plugin panels on the client wire: they are listed with the renderer `records`, closed, reopened
//! and placed like any panel, answer `get_panel` with `invalid_request`, ignore `report_render`
//! and append no `panel.*` event. Over the running server with in-memory stores.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, ErrorCode, ErrorMessage, GetPanel, Layout,
    PanelLifetime, PanelState, Panels, PinPanel, RefreshKind, RenderStatus, Renderer, ReopenPanel,
    ReportRender, RequestId,
};
use combined::core::{LayoutTiming, PanelCreate, PanelUpdate, LAYOUT_FILE};
use combined::model::{
    BusEvent, Lifetime, PanelBody, PluginPanelFile, PluginRef, Scope, ACTIVE_TERMINAL_TAB,
};
use daemon_support::{wait_until, WireClient};
use panel_support::{
    markdown, named, next_panels, watch_panels, PanelRig, PanelServerConfig, ANSWER_WAIT,
};
use plugin_support::{World, LOADER};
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

/// A rig whose project is a space with its panels read and served (see
/// [`PanelRig::wait_panels_served`]). A plugin panel's create can still be told the space is
/// loading while its lockfile is read again: use [`PanelRig::create_when_loaded`].
fn loaded_rig() -> PanelRig {
    let rig = PanelRig::with_config(PanelServerConfig {
        layout_timing: PROMPT,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the space's panels were never read"
    );
    rig.wait_panels_served();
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
        wait_until(ANSWER_WAIT, || is_plugin(rig, id)),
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
        &serde_json::to_value(&layout.layout.tabs[0].root).unwrap(),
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
fn plugin_panels_are_listed_with_renderer_records() {
    let rig = loaded_rig();
    let made = rig.create(named("doc", markdown("# one"))).unwrap();
    rig.wait_state(&made.id, PanelState::Validated);
    write_plugin(&rig, "plug");
    let mut client = rig.client();
    let panels = loop {
        let (_, panels) = watch_panels(&mut client, &rig.space, 1);
        if panels.panels.len() == 2 {
            break panels;
        }
        std::thread::sleep(Duration::from_millis(20));
    };

    assert_eq!(listed_ids(&panels), ["doc", "plug"]);
    let plug = &panels.panels[1];
    assert_eq!(plug.renderer, Renderer::Records);
    assert_eq!(plug.title.as_deref(), Some("Issues"));
    assert_eq!(plug.lifetime, PanelLifetime::Persistent);
    assert_eq!(plug.plugin.as_ref().unwrap().reference, "jira@1/issue-list");
    // A static panel's entry has no plugin.
    assert_eq!(panels.panels[0].plugin, None);
    assert_eq!(panels.panels[0].renderer, Renderer::Markdown);
    assert!(panels.skipped.is_empty(), "{panels:?}");
}

#[test]
fn closed_plugin_panels_are_listed() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    rig.panels.close(&rig.space, "plug").unwrap();
    let mut client = rig.client();
    let (_, panels) = watch_panels(&mut client, &rig.space, 1);

    assert!(panels.panels.is_empty(), "{panels:?}");
    assert_eq!(closed_ids(&panels), ["plug"]);
    assert_eq!(panels.closed[0].renderer, Renderer::Records);
    assert_eq!(panels.closed[0].title.as_deref(), Some("Issues"));
}

#[test]
fn close_and_reopen_run_for_a_plugin_panel() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    let mut client = rig.client();
    let (_, listed) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(listed_ids(&listed), ["plug"]);
    let revision = listed.panels[0].revision;
    let space = rig.space.0.clone();

    // Pin answers as it does for any persistent panel.
    client.send(&ClientMessage::PinPanel(PinPanel {
        request: RequestId(9),
        space: space.clone(),
        panel: "plug".to_owned(),
    }));
    let pinned = expect_error(&client, 9);
    assert_eq!(pinned.code, ErrorCode::InvalidRequest);
    assert!(
        pinned.message.contains("already in .workspace/"),
        "{pinned:?}"
    );

    client.send(&ClientMessage::ClosePanel(ClosePanel {
        request: RequestId(10),
        space: space.clone(),
        panel: "plug".to_owned(),
        revision,
    }));
    let closed = next_panels(&client, ANSWER_WAIT).expect("no push after the close");
    assert_eq!(closed_ids(&closed), ["plug"]);
    assert!(closed.panels.is_empty());

    client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(11),
        space,
        panel: "plug".to_owned(),
        tile: None,
    }));
    let mut reopened = false;
    let mut placed = false;
    let mut listed_again = false;
    let deadline = Instant::now() + ANSWER_WAIT;
    while !(reopened && placed && listed_again) && Instant::now() < deadline {
        match client.recv_within(Duration::from_millis(100)) {
            Some(DaemonMessage::PanelReopened(done)) => {
                assert_eq!(done.request, RequestId(11));
                reopened = true;
            }
            Some(DaemonMessage::Layout(layout)) => placed |= names(&layout) == ["plug"],
            Some(DaemonMessage::Panels(panels)) => {
                listed_again |= listed_ids(&panels) == ["plug"] && panels.closed.is_empty();
            }
            Some(DaemonMessage::Error(error)) => panic!("{error:?}"),
            _ => {}
        }
    }
    assert!(reopened, "no panel_reopened");
    assert!(listed_again, "the panel wasn't listed again");
    assert!(placed || stored_names(&rig) == Some(vec!["plug".to_owned()]));
    assert!(
        wait_until(ANSWER_WAIT, || stored_names(&rig)
            == Some(vec!["plug".to_owned()])),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
}

#[test]
fn get_panel_of_a_plugin_panel_is_invalid_request() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(5),
        space: rig.space.0.clone(),
        panel: "plug".to_owned(),
        from: None,
    }));
    let refused = expect_error(&client, 5);
    assert_eq!(refused.code, ErrorCode::InvalidRequest);
    assert_eq!(
        refused.message,
        "the panel plug is a plugin panel; get_panel_result fetches its result"
    );
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(6),
        space: rig.space.0.clone(),
        panel: "ghost".to_owned(),
        from: None,
    }));
    assert_eq!(expect_error(&client, 6).code, ErrorCode::UnknownPanel);
}

#[test]
fn report_render_of_a_plugin_panel_is_ignored() {
    let rig = loaded_rig();
    write_plugin(&rig, "plug");
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let panel = rig.panels.get(&rig.space, "plug").unwrap().0;
    client.send(&ClientMessage::ReportRender(ReportRender {
        space: rig.space.0.clone(),
        panel: "plug".to_owned(),
        revision: panel.revision,
        status: RenderStatus::Rendered,
        error: None,
    }));
    // A reply to the next request proves the report was read, and not answered.
    client.send(&ClientMessage::GetPanel(GetPanel {
        request: RequestId(900),
        space: rig.space.0.clone(),
        panel: "a/b".to_owned(),
        from: None,
    }));
    assert_eq!(expect_error(&client, 900).code, ErrorCode::InvalidRequest);
    assert_eq!(
        rig.panels.render_status(&rig.space, "plug").unwrap(),
        Vec::new()
    );
}

#[test]
fn an_on_event_panel_is_announced_with_refresh_manual() {
    let mut world = World::start();
    let plugin = r#"{"version":1,"name":"evt","release":"1.0.0","panels":{
 "ev":{"title":"Ev","produces":"combine/log@1","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]}},
 "tick":{"title":"Tick","produces":"combine/log@1","loader":"l.js","refresh":{"interval_secs":30}}}}"#;
    world
        .trust
        .install(Scope::Host, &[("plugin.json", plugin), ("l.js", LOADER)]);
    world.panel("e", "evt@1/ev");
    world.panel("t", "evt@1/tick");

    let on_event = world.watch_entry("e", |panel| panel.plugin.is_some());
    let refresh = on_event.plugin.unwrap().refresh.unwrap();
    assert_eq!(refresh.policy, RefreshKind::Manual);
    assert_eq!(refresh.interval_secs, None);
    let tick = world.watch_entry("t", |panel| panel.plugin.is_some());
    let refresh = tick.plugin.unwrap().refresh.unwrap();
    assert_eq!(refresh.policy, RefreshKind::Interval);
    assert_eq!(refresh.interval_secs, Some(30));
}

#[test]
fn the_events_panel_is_announced_never_untrusted_with_refresh_manual_and_the_log_type() {
    let mut world = World::start();
    world.write(
        &plugin_support::panel_path("ev"),
        &json!({"version": 1, "plugin": "combine@1/events", "params": {"topics": "terminal.*"}})
            .to_string(),
    );
    let announced = world.watch_entry("ev", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_some())
    });
    assert_ne!(announced.state, PanelState::Untrusted);
    assert_eq!(announced.state, PanelState::Validated);
    assert_eq!(announced.renderer, Renderer::Records);
    let plugin = announced.plugin.unwrap();
    assert_eq!(plugin.reference, "combine@1/events");
    assert_eq!(plugin.manifest_hash, None);
    let refresh = plugin.refresh.unwrap();
    assert_eq!(refresh.policy, RefreshKind::Manual);
    assert_eq!(refresh.interval_secs, None);
    assert_eq!(plugin.announcement.unwrap().record_type, "combine/log@1");
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn an_agent_plugin_panel_is_placed() {
    let mut world = World::start();
    let made = world.mcp.tool(
        "create_panel",
        json!({"plugin": "jira@1/log", "title": "Log"}),
    );
    assert!(!made.is_error, "{:?}", made.body);
    let id = made.body["panel"].as_str().unwrap().to_owned();
    let doc = world.rig.create(named("doc", markdown("# one"))).unwrap();
    world.rig.wait_state(&doc.id, PanelState::Validated);

    let mut placed = world.placed(2);
    placed.sort();
    let mut expected = vec!["doc".to_owned(), id.clone()];
    expected.sort();
    assert_eq!(placed, expected);
    let panels = world.watch();
    assert!(listed_ids(&panels).contains(&id.as_str()), "{panels:?}");
}

#[test]
fn a_plugin_panel_change_pushes_panels() {
    let rig = loaded_rig();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    let made = rig.create_when_loaded(plugin_create("plug")).unwrap();
    let created = next_panels(&client, ANSWER_WAIT).expect("no push for the new panel");
    assert_eq!(listed_ids(&created), ["plug"]);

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
    let renamed = loop {
        let push = next_panels(&client, ANSWER_WAIT).expect("no push for the new title");
        if push.panels.first().and_then(|panel| panel.title.as_deref()) == Some("Renamed") {
            break push;
        }
    };
    assert!(renamed.panels[0].revision > made.revision);

    rig.panels.remove(&rig.space, "plug").unwrap();
    let removed = loop {
        let push = next_panels(&client, ANSWER_WAIT).expect("no push for the removal");
        if push.panels.is_empty() {
            break push;
        }
    };
    assert!(removed.closed.is_empty());
}

#[test]
fn a_plugin_panel_appends_no_panel_events() {
    let rig = loaded_rig();
    rig.create_when_loaded(plugin_create("plug")).unwrap();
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
fn a_static_panel_turned_plugin_changes_its_entry_once() {
    let rig = loaded_rig();
    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        STATIC_JSON.as_bytes().to_vec(),
    );
    rig.store
        .write_outside(&rig.space, "panels/flip/content.md", b"# one".to_vec());
    assert!(wait_until(ANSWER_WAIT, || {
        rig.panels
            .get(&rig.space, "flip")
            .is_ok_and(|(view, _)| view.state == PanelState::Validated)
    }));
    let mut client = rig.client();
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(listed_ids(&first), ["flip"]);
    assert_eq!(first.panels[0].renderer, Renderer::Markdown);
    assert_eq!(first.panels[0].plugin, None);

    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        PLUGIN_JSON.as_bytes().to_vec(),
    );

    let push = loop {
        let push = next_panels(&client, ANSWER_WAIT).expect("the entry never changed");
        if push
            .panels
            .first()
            .is_some_and(|panel| panel.plugin.is_some())
        {
            break push;
        }
    };
    assert_eq!(push.request, None);
    assert_eq!(push.panels[0].renderer, Renderer::Records);
    assert!(is_plugin(&rig, "flip"));

    let events = rig.wait_events(&rig.space, |events| {
        topics_of(events, "flip").contains(&"panel.removed".to_owned())
    });
    let flip = topics_of(&events, "flip");
    assert_eq!(flip.iter().filter(|t| *t == "panel.removed").count(), 1);
    assert_eq!(flip.last().map(String::as_str), Some("panel.removed"));
}

#[test]
fn a_plugin_panel_turned_static_changes_its_entry_once() {
    let rig = loaded_rig();
    write_plugin(&rig, "flip");
    let mut client = rig.client();
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(listed_ids(&first), ["flip"]);
    assert!(first.panels[0].plugin.is_some());

    rig.store.write_outside(
        &rig.space,
        &json_path("flip"),
        STATIC_JSON.as_bytes().to_vec(),
    );
    rig.store
        .write_outside(&rig.space, "panels/flip/content.md", b"# one".to_vec());

    let mut joined = None;
    while joined.is_none() {
        let push = next_panels(&client, ANSWER_WAIT).expect("the entry never changed");
        assert_eq!(push.request, None);
        joined = push
            .panels
            .iter()
            .find(|panel| panel.id == "flip" && panel.state == PanelState::Validated)
            .cloned();
    }
    let joined = joined.unwrap();
    assert_eq!(joined.title.as_deref(), Some("Doc"));
    assert_eq!(joined.plugin, None);
    assert_eq!(joined.renderer, Renderer::Markdown);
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
    assert!(wait_until(ANSWER_WAIT, || {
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
    assert_eq!(listed_ids(&panels), ["plug"]);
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
fn a_panel_that_turns_plugin_during_its_reopen_is_reopened_and_placed() {
    let rig = loaded_rig();
    let doc = rig.create(named("doc", markdown("# one"))).unwrap();
    rig.wait_state(&doc.id, PanelState::Validated);
    assert!(
        wait_until(ANSWER_WAIT, || stored_names(&rig)
            == Some(vec!["doc".to_owned()])),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
    rig.panels.close(&rig.space, "doc").unwrap();
    assert!(
        wait_until(ANSWER_WAIT, || stored_names(&rig) == Some(Vec::new())),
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
    };
    match &answer {
        DaemonMessage::PanelReopened(reopened) => assert_eq!(reopened.panel, "doc"),
        other => panic!("the reopen was answered {other:?}"),
    }
    assert!(
        wait_until(ANSWER_WAIT, || stored_names(&rig)
            == Some(vec!["doc".to_owned()])),
        "the stored layout is {:?}",
        stored_names(&rig)
    );
    assert!(is_plugin(&rig, "doc"));
}

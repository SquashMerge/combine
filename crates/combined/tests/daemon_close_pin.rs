#![cfg(feature = "test-support")]
//! A client's `close_panel`, `pin_panel` and `reopen_panel` over the wire: a close takes the
//! panel's tab out of the layout and its files stay when it is persistent, and the panel is then
//! listed as closed; a reopen reads its files again and places it; a pin keeps the tab and moves
//! a scratch panel into the project, or says why it didn't. Over the running server with
//! in-memory stores.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::time::Duration;

use combine_protocol::{
    ClientMessage, ClosePanel, DaemonMessage, ErrorCode, ErrorMessage, Layout, LayoutOp,
    MutateLayout, PanelLifetime, PanelState, Panels, PinPanel, Ratio, ReopenPanel, RequestId,
    SplitDirection, WatchTerminals,
};
use combined::core::{LayoutTiming, PanelUpdate, LAYOUT_FILE, PIN_UNDONE, SCRATCH_TTL_MS};
use combined::model::{Lifetime, ACTIVE_TERMINAL_TAB};
use combined::ports::StoreError;
use combined::rpc::ServeOptions;
use daemon_support::{wait_until, WireClient};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{
    markdown, mermaid, named, scratch, settled_read_count, watch_panels, PanelRig,
    PanelServerConfig, StoreOp, ANSWER_WAIT,
};
use serde_json::{json, Value};

/// How long a test waits to be sure nothing more is sent.
const QUIET: Duration = Duration::from_millis(300);
const MERMAID: &str = "graph TD; A-->B";

/// Writes soon after a layout change.
const PROMPT: LayoutTiming = LayoutTiming {
    debounce_ms: 20,
    max_wait_ms: 100,
    retry_ms: 3_600_000,
};

fn config() -> PanelServerConfig {
    PanelServerConfig {
        layout_timing: PROMPT,
        options: wire_options(),
        ..PanelServerConfig::default()
    }
}

/// A rig with a terminal in the project folder and its panels read.
fn ready(rig: PanelRig) -> PanelRig {
    rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the space's panels were never read"
    );
    rig
}

fn rig() -> PanelRig {
    ready(PanelRig::with_config(config()))
}

/// A rig that never holds a flush back. The default holds one back when it comes less than 16 ms
/// after the last, which can move a close's layout push after its panels push and hide a settle
/// pass that returned without running the layout work.
fn unthrottled_rig() -> PanelRig {
    ready(PanelRig::with_config(PanelServerConfig {
        options: ServeOptions {
            flush_interval: Duration::ZERO,
            ..wire_options()
        },
        ..config()
    }))
}

/// The panel IDs the tiles of `layout` name, in tree order. The default layout's follow-active
/// tab isn't one of the panels these tests close and pin, so it is left out.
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

fn active_of(layout: &Layout) -> Vec<String> {
    fn walk(node: &Value, into: &mut Vec<String>) {
        if node["type"] == "tile" {
            into.extend(node["active"].as_str().map(str::to_string));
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

/// The layout as `layout.json` stores it: the IDs its tiles name, without the follow-active tab.
fn stored_names(rig: &PanelRig) -> Option<Vec<String>> {
    let bytes = rig.bytes(LAYOUT_FILE)?;
    let layout: Value = serde_json::from_slice(&bytes).unwrap();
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

fn wait_stored(rig: &PanelRig, expected: &[&str]) {
    let expected: Vec<String> = expected.iter().map(|id| id.to_string()).collect();
    assert!(
        wait_until(ANSWER_WAIT, || stored_names(rig).as_ref()
            == Some(&expected)),
        "the stored layout never named {expected:?}; it names {:?}",
        stored_names(rig)
    );
}

fn close(client: &mut WireClient, rig: &PanelRig, request: u64, panel: &str, revision: u64) {
    client.send(&ClientMessage::ClosePanel(ClosePanel {
        request: RequestId(request),
        space: rig.space.0.clone(),
        panel: panel.to_string(),
        revision,
    }));
}

fn reopen(client: &mut WireClient, rig: &PanelRig, request: u64, panel: &str, tile: Option<&str>) {
    client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(request),
        space: rig.space.0.clone(),
        panel: panel.to_string(),
        tile: tile.map(str::to_string),
    }));
}

/// The revision the daemon holds for `panel` now.
fn revision(rig: &PanelRig, panel: &str) -> u64 {
    rig.get(panel).unwrap().0.revision
}

fn pin(client: &mut WireClient, rig: &PanelRig, request: u64, panel: &str) {
    client.send(&ClientMessage::PinPanel(PinPanel {
        request: RequestId(request),
        space: rig.space.0.clone(),
        panel: panel.to_string(),
    }));
}

fn answers(message: &DaemonMessage, request: u64) -> bool {
    match message {
        DaemonMessage::PanelClosed(closed) => closed.request == RequestId(request),
        DaemonMessage::PanelPinned(pinned) => pinned.request == RequestId(request),
        DaemonMessage::PanelReopened(reopened) => reopened.request == RequestId(request),
        DaemonMessage::Error(error) => error.request == Some(RequestId(request)),
        _ => false,
    }
}

/// Every message up to and including the answer to `request`, then whatever follows within
/// [`QUIET`].
fn until_answered(client: &WireClient, request: u64) -> Vec<DaemonMessage> {
    let mut seen = Vec::new();
    loop {
        let message = client.recv();
        let done = answers(&message, request);
        seen.push(message);
        if done {
            break;
        }
    }
    while let Some(message) = client.recv_within(QUIET) {
        seen.push(message);
    }
    seen
}

fn answer_of(seen: &[DaemonMessage], request: u64) -> &DaemonMessage {
    seen.iter()
        .find(|message| answers(message, request))
        .expect("no answer")
}

fn refusal(seen: &[DaemonMessage], request: u64) -> &ErrorMessage {
    match answer_of(seen, request) {
        DaemonMessage::Error(error) => error,
        other => panic!("expected an error, got {other:?}"),
    }
}

fn closed_ids(panels: &Panels) -> Vec<&str> {
    panels
        .closed
        .iter()
        .map(|panel| panel.id.as_str())
        .collect()
}

fn kinds(seen: &[DaemonMessage]) -> Vec<&'static str> {
    seen.iter().map(DaemonMessage::type_name).collect()
}

/// A client watching the layout, with the pushes of the watch answered.
fn watcher(rig: &PanelRig) -> (WireClient, Layout) {
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.space, 1);
    (client, layout)
}

#[test]
fn pin_keeps_the_tab_and_the_panel_listed_throughout() {
    let rig = rig();
    rig.create(named("s", scratch(markdown("one")))).unwrap();
    wait_stored(&rig, &["s"]);
    let (mut client, before) = watcher(&rig);
    assert_eq!(names(&before), ["s"]);
    let writes = rig.write_count(LAYOUT_FILE);

    pin(&mut client, &rig, 2, "s");
    let seen = until_answered(&client, 2);

    assert!(
        matches!(answer_of(&seen, 2), DaemonMessage::PanelPinned(_)),
        "{seen:?}"
    );
    for message in &seen {
        match message {
            DaemonMessage::Layout(_) => panic!("a pin pushed a layout: {seen:?}"),
            DaemonMessage::Panels(panels) => {
                let listed = panels.panels.iter().find(|panel| panel.id == "s");
                assert!(
                    listed.is_some_and(|panel| panel.state != PanelState::Removed),
                    "the panel was missing from a push: {panels:?}"
                );
            }
            _ => {}
        }
    }
    let (after, panels) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(names(&after), ["s"]);
    let listed = panels.panels.iter().find(|panel| panel.id == "s").unwrap();
    assert_eq!(listed.lifetime, PanelLifetime::Persistent);
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
    assert_eq!(stored_names(&rig), Some(vec!["s".to_string()]));
}

#[test]
fn closing_a_scratch_panel_deletes_it_and_its_layout_id() {
    let rig = rig();
    rig.create(named("s", scratch(markdown("one")))).unwrap();
    wait_stored(&rig, &["s"]);
    let (mut closer, _) = watcher(&rig);
    let (second, _) = watcher(&rig);

    close(&mut closer, &rig, 2, "s", revision(&rig, "s"));
    let seen = until_answered(&closer, 2);

    assert!(
        matches!(answer_of(&seen, 2), DaemonMessage::PanelClosed(closed) if closed.panel == "s"),
        "{seen:?}"
    );
    let mut pushed = Vec::new();
    while let Some(message) = second.recv_within(QUIET) {
        pushed.push(message);
    }
    let layouts: Vec<&Layout> = pushed
        .iter()
        .filter_map(|message| match message {
            DaemonMessage::Layout(layout) => Some(layout),
            _ => None,
        })
        .collect();
    assert_eq!(layouts.len(), 1, "{:?}", kinds(&pushed));
    assert!(names(layouts[0]).is_empty());
    let panels = pushed.iter().rev().find_map(|message| match message {
        DaemonMessage::Panels(panels) => Some(panels),
        _ => None,
    });
    assert!(
        panels.is_some_and(|panels| panels.panels.iter().all(|panel| panel.id != "s")),
        "{pushed:?}"
    );
    assert!(rig.scratch.dirs().is_empty());
    wait_stored(&rig, &[]);
}

/// The layout push comes before the panels push, which comes before the reply, in one flush. A
/// settle pass that returned without running the layout work its close queued would send the
/// panels and the reply first and the layout after them.
#[test]
fn a_close_flushes_layout_then_panels_then_its_reply() {
    let rig = unthrottled_rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "p", revision(&rig, "p"));
    let seen = until_answered(&client, 2);

    assert_eq!(
        kinds(&seen),
        ["layout", "panels", "panel_closed"],
        "{seen:?}"
    );
}

#[test]
fn one_close_makes_one_layout_push_and_settle_returns() {
    let rig = unthrottled_rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    let (mut client, before) = watcher(&rig);

    close(&mut client, &rig, 2, "p", revision(&rig, "p"));
    let seen = until_answered(&client, 2);

    assert_eq!(
        kinds(&seen),
        ["layout", "panels", "panel_closed"],
        "{seen:?}"
    );
    match &seen[0] {
        DaemonMessage::Layout(layout) => {
            assert_eq!(
                layout.layout.layout_revision,
                before.layout.layout_revision + 1
            );
            assert!(names(layout).is_empty());
        }
        other => panic!("{other:?}"),
    }
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(3),
    }));
    let answered = wait_until(ANSWER_WAIT, || {
        matches!(
            client.recv_within(Duration::from_millis(50)),
            Some(DaemonMessage::Terminals(_))
        )
    });
    assert!(answered, "a later request was never answered");
}

#[test]
fn closing_a_persistent_panel_removes_its_tab_and_keeps_its_files() {
    let rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "p", revision(&rig, "p"));
    let seen = until_answered(&client, 2);

    assert!(
        matches!(answer_of(&seen, 2), DaemonMessage::PanelClosed(_)),
        "{seen:?}"
    );
    wait_stored(&rig, &[]);
    assert_eq!(rig.bytes("panels/p/content.md").unwrap(), b"one");
    assert!(rig.bytes("panels/p/panel.json").is_some());
    assert_eq!(rig.remove_count("panels/p/content.md"), 0);
    assert_eq!(rig.remove_count("panels/p/panel.json"), 0);
}

#[test]
fn after_a_restart_a_closed_persistent_panel_is_listed_and_not_placed() {
    let mut rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    {
        let (mut client, _) = watcher(&rig);
        close(&mut client, &rig, 2, "p", revision(&rig, "p"));
        until_answered(&client, 2);
    }
    wait_stored(&rig, &[]);
    let writes = rig.write_count(LAYOUT_FILE);

    rig.restart();
    rig.wait_state("p", PanelState::Validated);
    std::thread::sleep(QUIET);

    let mut client = rig.client();
    let (layout, panels) = watch_panels(&mut client, &rig.space, 1);
    assert!(names(&layout).is_empty());
    assert!(panels.panels.iter().any(|panel| panel.id == "p"));
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
    assert_eq!(stored_names(&rig), Some(Vec::new()));
}

#[test]
fn close_answers_unknown_panel_invalid_request_and_unknown_space() {
    let rig = rig();
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "nobody", 0);
    let seen = until_answered(&client, 2);
    assert_eq!(refusal(&seen, 2).code, ErrorCode::UnknownPanel);

    pin(&mut client, &rig, 3, "nobody");
    let seen = until_answered(&client, 3);
    assert_eq!(refusal(&seen, 3).code, ErrorCode::UnknownPanel);

    close(&mut client, &rig, 4, "../up", 0);
    let seen = until_answered(&client, 4);
    let error = refusal(&seen, 4);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.starts_with("the panel ID isn't valid"));

    client.send(&ClientMessage::ClosePanel(ClosePanel {
        request: RequestId(5),
        space: "/no/such/space".to_string(),
        panel: "p".to_string(),
        revision: 0,
    }));
    let seen = until_answered(&client, 5);
    assert_eq!(refusal(&seen, 5).code, ErrorCode::UnknownSpace);
}

#[test]
fn a_close_whose_scratch_delete_fails_is_refused_and_keeps_the_panel() {
    let rig = rig();
    rig.create(named("s", scratch(markdown("one")))).unwrap();
    wait_stored(&rig, &["s"]);
    let (mut client, _) = watcher(&rig);
    let writes = rig.write_count(LAYOUT_FILE);
    rig.scratch
        .fail_next_remove(StoreError::Unavailable("disk full".to_string()));

    close(&mut client, &rig, 2, "s", revision(&rig, "s"));
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error
            .message
            .contains("couldn't delete the scratch panel s")
            && error.message.contains("disk full"),
        "{error:?}"
    );
    for message in &seen {
        if let DaemonMessage::Layout(layout) = message {
            assert_eq!(names(layout), ["s"], "the tab left the layout: {seen:?}");
        }
    }
    let (layout, panels) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(names(&layout), ["s"]);
    let listed = panels.panels.iter().find(|panel| panel.id == "s").unwrap();
    assert_ne!(listed.state, PanelState::Removed);
    assert_eq!(listed.lifetime, PanelLifetime::Scratch);
    assert_eq!(rig.scratch.dirs().len(), 1);
    assert_eq!(stored_names(&rig), Some(vec!["s".to_string()]));
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
    assert_eq!(rig.get("s").unwrap().1, "one");

    close(&mut client, &rig, 4, "s", revision(&rig, "s"));
    let seen = until_answered(&client, 4);
    assert!(
        matches!(answer_of(&seen, 4), DaemonMessage::PanelClosed(_)),
        "{seen:?}"
    );
    assert!(rig.scratch.dirs().is_empty());
}

#[test]
fn a_closed_panel_leaves_the_next_panels_list() {
    let rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    rig.create(named("q", markdown("two"))).unwrap();
    wait_stored(&rig, &["p", "q"]);
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "p", revision(&rig, "p"));
    until_answered(&client, 2);

    let (layout, panels) = watch_panels(&mut client, &rig.space, 3);
    let listed: Vec<&str> = panels
        .panels
        .iter()
        .map(|panel| panel.id.as_str())
        .collect();
    assert_eq!(listed, ["q"]);
    assert_eq!(closed_ids(&panels), ["p"]);
    assert_eq!(names(&layout), ["q"]);
}

#[test]
fn close_during_validation_then_recreate_runs_one_check_per_id() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    let held = "graph TD; H-->I";
    let hold = rig.check.hold(held);
    let first = wire.send_call("show_diagram", json!({"id": "d", "source": held}));
    assert!(
        wait_until(ANSWER_WAIT, || rig.check.in_flight() == 1),
        "the first check never started"
    );
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "d", revision(&rig, "d"));
    until_answered(&client, 2);
    let ended = wire.recv();
    assert_eq!(ended["id"], first);
    let again = wire.tool("show_diagram", json!({"id": "d", "source": MERMAID}));
    assert!(!again.is_error, "{again:?}");
    hold.release();
    rig.wait_state("d", PanelState::Validated);

    assert_eq!(rig.check.peak_in_flight(), 1);
    let (_fresh, layout) = watcher(&rig);
    assert_eq!(names(&layout), ["d"]);
    assert_eq!(active_of(&layout), ["d"]);
    wait_stored(&rig, &["d"]);
    let bytes = rig.bytes(LAYOUT_FILE).unwrap();
    let stored: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(stored["root"]["active"], "d");
}

fn content_path(id: &str) -> String {
    format!("panels/{id}/content.md")
}

fn file_path(id: &str) -> String {
    format!("panels/{id}/panel.json")
}

const THEIRS_JSON: &[u8] = br#"{"version":1,"renderer":"markdown","title":"theirs"}"#;

#[test]
fn pin_moves_the_folder_content_first_and_survives_restart_and_expiry() {
    let (rig, store) = PanelRig::stalling();
    let mut rig = ready(rig);
    rig.create(named("s", scratch(mermaid(MERMAID)))).unwrap();
    rig.wait_state("s", PanelState::Validated);
    wait_stored(&rig, &["s"]);
    let (mut client, _) = watcher(&rig);

    pin(&mut client, &rig, 2, "s");
    let seen = until_answered(&client, 2);

    assert!(
        matches!(answer_of(&seen, 2), DaemonMessage::PanelPinned(pinned) if pinned.panel == "s"),
        "{seen:?}"
    );
    let writes: Vec<String> = store
        .log()
        .into_iter()
        .filter_map(|op| match op {
            StoreOp::Write(path, _) if path.starts_with("panels/s/") => Some(path),
            _ => None,
        })
        .collect();
    let content = writes.iter().position(|path| path.ends_with("diagram.mmd"));
    let file = writes.iter().position(|path| path.ends_with("panel.json"));
    assert!(
        content.is_some() && content < file,
        "the folder's content wasn't written before its panel.json: {writes:?}"
    );
    assert!(rig.scratch.dirs().is_empty());
    assert_eq!(rig.get("s").unwrap().0.lifetime, Lifetime::Persistent);

    drop(client);
    rig.restart();
    rig.wait_state("s", PanelState::Validated);
    rig.wall.advance(SCRATCH_TTL_MS + 1);
    std::thread::sleep(QUIET);
    let (view, _) = rig.get("s").unwrap();
    assert_eq!(
        (view.lifetime, view.state),
        (Lifetime::Persistent, PanelState::Validated)
    );
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.space, 1);
    assert_eq!(names(&layout), ["s"]);
}

#[test]
fn pin_into_a_taken_folder_is_refused_and_stays_scratch() {
    let rig = rig();
    rig.create(named("x", scratch(markdown("mine")))).unwrap();
    rig.store
        .write_outside(&rig.space, &file_path("x"), THEIRS_JSON.to_vec());
    rig.store
        .write_outside(&rig.space, &content_path("x"), b"theirs".to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || {
            rig.panels
                .list(&rig.space)
                .is_ok_and(|list| list.skipped.iter().any(|skip| skip.panel == "x"))
        }),
        "the daemon never saw the folder"
    );
    let (mut client, _) = watcher(&rig);

    pin(&mut client, &rig, 2, "x");
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let (view, source) = rig.get("x").unwrap();
    assert_eq!(error.message, view.file_error.clone().unwrap());
    assert!(error.message.starts_with("Couldn't pin:"), "{error:?}");
    assert_eq!(
        (view.lifetime, source.as_str()),
        (Lifetime::Scratch, "mine")
    );
    assert_eq!(rig.bytes(&file_path("x")).unwrap(), THEIRS_JSON);
    assert_eq!(rig.bytes(&content_path("x")).unwrap(), b"theirs");
    assert_eq!(rig.write_count(&file_path("x")), 0);
    assert_eq!(rig.write_count(&content_path("x")), 0);
    assert!(!rig.scratch.dirs().is_empty());
}

#[test]
fn a_panel_json_that_appears_during_the_pin_undoes_it() {
    let rig = rig();
    rig.create(named("x", scratch(markdown("mine")))).unwrap();
    rig.store
        .write_quiet(&rig.space, &file_path("x"), THEIRS_JSON.to_vec());
    let (mut client, _) = watcher(&rig);

    pin(&mut client, &rig, 2, "x");
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "Couldn't pin: .workspace/panels/x/panel.json changed while it was written"
    );
    let (view, source) = rig.get("x").unwrap();
    assert_eq!(
        (view.lifetime, source.as_str()),
        (Lifetime::Scratch, "mine")
    );
    assert_eq!(rig.bytes(&file_path("x")).unwrap(), THEIRS_JSON);
    assert_eq!(rig.bytes(&content_path("x")), None);
    assert_eq!(rig.write_count(&file_path("x")), 0);
}

#[test]
fn pin_into_a_read_only_project_is_undone_with_its_reason() {
    let store = std::sync::Arc::new(combined::testing::MemoryFileStore::new().without_fallback());
    let served: std::sync::Arc<dyn combined::ports::FileStore> = store.clone();
    let mut rig = PanelRig::with_config(PanelServerConfig {
        served: Some(served),
        ..config()
    });
    rig.store = store.clone();
    let rig = ready(rig);
    rig.create(named("s", scratch(markdown("mine")))).unwrap();
    store.set_read_only(&rig.space, true);
    let (mut client, _) = watcher(&rig);

    pin(&mut client, &rig, 2, "s");
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    let (view, _) = rig.get("s").unwrap();
    assert_eq!(view.lifetime, Lifetime::Scratch);
    assert_eq!(Some(error.message.clone()), view.file_error);
    assert!(error.message.contains("read-only"), "{error:?}");
    assert_ne!(error.message, PIN_UNDONE);
    assert!(!rig.scratch.dirs().is_empty());
}

#[test]
fn pinning_a_persistent_panel_is_invalid_request() {
    let rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    let (mut client, _) = watcher(&rig);

    pin(&mut client, &rig, 2, "p");
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        combined::core::PanelApiError::NotScratch {
            id: "p".to_string()
        }
        .to_string()
    );
    assert_eq!(rig.get("p").unwrap().0.lifetime, Lifetime::Persistent);
}

const NOTES_JSON: &str = "panels/notes/panel.json";
const NOTES_CONTENT: &str = "panels/notes/content.md";

/// The last `layout` and the last `panels` among the messages before the answer to `request`,
/// which must be there.
fn pushed_before_answer(
    seen: &[DaemonMessage],
    request: u64,
) -> (Option<&Layout>, Option<&Panels>) {
    let answer = seen
        .iter()
        .position(|message| answers(message, request))
        .expect("no answer");
    let before = &seen[..answer];
    (
        before.iter().rev().find_map(|message| match message {
            DaemonMessage::Layout(layout) => Some(layout),
            _ => None,
        }),
        before.iter().rev().find_map(|message| match message {
            DaemonMessage::Panels(panels) => Some(panels),
            _ => None,
        }),
    )
}

/// A project with Markdown `notes` placed in `main`, closed by a client whose watch is answered.
fn closed_notes(rig: &PanelRig) -> (WireClient, u64) {
    rig.create(named("notes", markdown("one"))).unwrap();
    rig.wait_state("notes", PanelState::Validated);
    wait_stored(rig, &["notes"]);
    let (mut client, _) = watcher(rig);
    let revision = revision(rig, "notes");
    close(&mut client, rig, 2, "notes", revision);
    let seen = until_answered(&client, 2);
    assert!(
        matches!(answer_of(&seen, 2), DaemonMessage::PanelClosed(_)),
        "{seen:?}"
    );
    (client, revision)
}

#[test]
fn a_closed_persistent_panel_is_listed_in_closed_and_reopens_from_its_folder() {
    let rig = rig();
    let (mut client, before) = closed_notes(&rig);
    wait_stored(&rig, &[]);

    let (layout, panels) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(closed_ids(&panels), ["notes"]);
    assert!(panels.panels.iter().all(|panel| panel.id != "notes"));
    assert!(names(&layout).is_empty());
    let json_reads = settled_read_count(&rig.store, &rig.space, NOTES_JSON, 0);
    let content_reads = settled_read_count(&rig.store, &rig.space, NOTES_CONTENT, 0);
    rig.store
        .write_quiet(&rig.space, NOTES_CONTENT, b"two".to_vec());

    reopen(&mut client, &rig, 4, "notes", Some("main"));
    let seen = until_answered(&client, 4);

    assert!(
        matches!(answer_of(&seen, 4), DaemonMessage::PanelReopened(reopened) if reopened.panel == "notes"),
        "{seen:?}"
    );
    let (layout, panels) = pushed_before_answer(&seen, 4);
    let layout = layout.expect("no layout before the answer");
    assert_eq!(names(layout), ["notes"]);
    assert_eq!(active_of(layout), ["notes"]);
    let panels = panels.expect("no panels before the answer");
    let listed = panels.panels.iter().find(|panel| panel.id == "notes");
    let listed = listed.expect("notes isn't listed");
    assert_eq!(listed.state, PanelState::Validated);
    assert!(listed.revision > before);
    assert!(panels.closed.is_empty(), "{panels:?}");
    assert_eq!(
        settled_read_count(&rig.store, &rig.space, NOTES_JSON, json_reads),
        json_reads + 1
    );
    assert_eq!(
        settled_read_count(&rig.store, &rig.space, NOTES_CONTENT, content_reads),
        content_reads + 1
    );
    let (view, source) = rig.get("notes").unwrap();
    assert_eq!(source, "two");
    assert_eq!(view.state, PanelState::Validated);
    let mut other = rig.client();
    other.send(&ClientMessage::GetPanel(combine_protocol::GetPanel {
        request: RequestId(5),
        space: rig.space.0.clone(),
        panel: "notes".to_string(),
        from: None,
    }));
    match other.recv() {
        DaemonMessage::Panel(panel) => assert_eq!(panel.source, "two"),
        message => panic!("expected the panel, got {message:?}"),
    }
}

#[test]
fn a_reopen_of_unchanged_files_reads_them_again_and_takes_a_new_revision() {
    let rig = rig();
    rig.create(named("d", mermaid(MERMAID))).unwrap();
    rig.wait_state("d", PanelState::Validated);
    wait_stored(&rig, &["d"]);
    let (mut client, _) = watcher(&rig);
    let before = revision(&rig, "d");
    close(&mut client, &rig, 2, "d", before);
    until_answered(&client, 2);
    let reads = settled_read_count(&rig.store, &rig.space, "panels/d/diagram.mmd", 0);

    reopen(&mut client, &rig, 3, "d", None);
    let seen = until_answered(&client, 3);

    assert!(
        matches!(answer_of(&seen, 3), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );
    let (view, source) = rig.wait_state("d", PanelState::Validated);
    assert!(view.revision > before);
    assert_eq!(source, MERMAID);
    assert_eq!(
        settled_read_count(&rig.store, &rig.space, "panels/d/diagram.mmd", reads),
        reads + 1
    );
}

fn split_main(client: &mut WireClient, rig: &PanelRig, request: u64, base: u64) {
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(request),
        space: rig.space.0.clone(),
        base_layout_revision: base,
        ops: vec![LayoutOp::SplitTile {
            tile: "main".to_string(),
            dir: SplitDirection::H,
            new_tile: "side".to_string(),
            ratio: Ratio::new(0.5).unwrap(),
            panel: None,
            new_first: false,
        }],
    }));
}

/// The IDs of one tile of `layout`.
fn tile_names(layout: &Layout, tile: &str) -> Vec<String> {
    fn walk(node: &Value, tile: &str) -> Option<Vec<String>> {
        if node["type"] == "tile" {
            return (node["id"] == tile).then(|| {
                node["panels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|panel| panel.as_str().unwrap().to_string())
                    .filter(|panel| panel != ACTIVE_TERMINAL_TAB)
                    .collect()
            });
        }
        walk(&node["a"], tile).or_else(|| walk(&node["b"], tile))
    }
    walk(
        &serde_json::to_value(&layout.layout.tabs[0].root).unwrap(),
        tile,
    )
    .unwrap_or_default()
}

/// The last `layout` among `seen`.
fn last_layout(seen: &[DaemonMessage]) -> &Layout {
    seen.iter()
        .rev()
        .find_map(|message| match message {
            DaemonMessage::Layout(layout) => Some(layout),
            _ => None,
        })
        .expect("no layout")
}

#[test]
fn a_reopen_places_the_panel_in_the_named_tile_and_falls_back_to_the_first() {
    let rig = rig();
    rig.create(named("a", markdown("one"))).unwrap();
    rig.create(named("b", markdown("two"))).unwrap();
    wait_stored(&rig, &["a", "b"]);
    let (mut client, layout) = watcher(&rig);
    split_main(&mut client, &rig, 2, layout.layout.layout_revision);
    let seen = until_layout_answer(&client, 2);
    assert_eq!(
        last_layout(&seen).layout.layout_revision,
        layout.layout.layout_revision + 1
    );
    let (a, b) = (revision(&rig, "a"), revision(&rig, "b"));
    close(&mut client, &rig, 3, "a", a);
    until_answered(&client, 3);
    close(&mut client, &rig, 4, "b", b);
    until_answered(&client, 4);

    reopen(&mut client, &rig, 5, "a", Some("side"));
    let seen = until_answered(&client, 5);
    assert!(
        matches!(answer_of(&seen, 5), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );
    let layout = last_layout(&seen);
    assert_eq!(tile_names(layout, "side"), ["a"]);
    assert!(tile_names(layout, "main").is_empty());

    reopen(&mut client, &rig, 6, "b", Some("nowhere"));
    let seen = until_answered(&client, 6);
    assert!(
        matches!(answer_of(&seen, 6), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );
    let layout = last_layout(&seen);
    assert_eq!(tile_names(layout, "main"), ["b"]);
    assert_eq!(tile_names(layout, "side"), ["a"]);
}

#[test]
fn a_reopen_of_a_panel_already_in_a_tile_leaves_it_there() {
    let rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    wait_stored(&rig, &["p"]);
    let (mut client, layout) = watcher(&rig);
    split_main(&mut client, &rig, 2, layout.layout.layout_revision);
    until_layout_answer(&client, 2);
    let held = revision(&rig, "p");
    close(&mut client, &rig, 3, "p", held);
    let seen = until_answered(&client, 3);
    let base = last_layout(&seen).layout.layout_revision;
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(4),
        space: rig.space.0.clone(),
        base_layout_revision: base,
        ops: vec![LayoutOp::AddPanel {
            panel: "p".to_string(),
            tile: Some("side".to_string()),
        }],
    }));
    let seen = until_layout_answer(&client, 4);
    assert_eq!(tile_names(last_layout(&seen), "side"), ["p"]);

    reopen(&mut client, &rig, 5, "p", Some("main"));
    let seen = until_answered(&client, 5);

    assert!(
        matches!(answer_of(&seen, 5), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );
    let (layout, _) = watch_panels(&mut client, &rig.space, 6);
    assert_eq!(tile_names(&layout, "side"), ["p"]);
    assert!(tile_names(&layout, "main").is_empty());
}

/// Every message up to and including the `layout` answering `request`.
fn until_layout_answer(client: &WireClient, request: u64) -> Vec<DaemonMessage> {
    let mut seen = Vec::new();
    loop {
        let message = client.recv();
        let done = matches!(&message, DaemonMessage::Layout(layout) if layout.request == Some(RequestId(request)));
        seen.push(message);
        if done {
            break;
        }
    }
    seen
}

#[test]
fn a_close_from_before_a_reopen_is_refused_and_one_after_it_closes() {
    let rig = rig();
    let (mut client, before) = closed_notes(&rig);

    reopen(&mut client, &rig, 3, "notes", Some("main"));
    let seen = until_answered(&client, 3);
    assert!(
        matches!(answer_of(&seen, 3), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );

    close(&mut client, &rig, 4, "notes", before);
    let seen = until_answered(&client, 4);
    let error = refusal(&seen, 4);
    assert_eq!(error.code, ErrorCode::StalePanel);
    assert_eq!(
        error.message,
        format!("the panel notes has changed since revision {before}, so it wasn't closed")
    );
    assert_eq!(rig.get("notes").unwrap().0.state, PanelState::Validated);

    close(&mut client, &rig, 5, "notes", revision(&rig, "notes"));
    let seen = until_answered(&client, 5);
    assert!(
        matches!(answer_of(&seen, 5), DaemonMessage::PanelClosed(_)),
        "{seen:?}"
    );
    assert_eq!(rig.get("notes").unwrap().0.state, PanelState::Removed);
}

/// A reopen refused: the panel stays closed and out of `panels`, and no layout names it.
fn assert_still_closed(rig: &PanelRig, client: &mut WireClient, request: u64) {
    let (layout, panels) = watch_panels(client, &rig.space, request);
    assert_eq!(closed_ids(&panels), ["notes"], "{panels:?}");
    assert!(panels.panels.iter().all(|panel| panel.id != "notes"));
    assert!(names(&layout).is_empty());
}

#[test]
fn a_reopen_whose_panel_json_is_invalid_is_refused_and_stays_closed() {
    let rig = rig();
    let (mut client, before) = closed_notes(&rig);
    rig.store
        .write_quiet(&rig.space, NOTES_JSON, b"{ not json".to_vec());

    reopen(&mut client, &rig, 3, "notes", Some("main"));
    let seen = until_answered(&client, 3);

    let error = refusal(&seen, 3);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error
            .message
            .starts_with(".workspace/panels/notes/panel.json can't be used: "),
        "{error:?}"
    );
    assert_still_closed(&rig, &mut client, 4);
    let (view, _) = rig.get("notes").unwrap();
    assert_eq!((view.state, view.revision), (PanelState::Removed, before));
}

#[test]
fn a_reopen_whose_folder_is_gone_is_refused_and_leaves_the_closed_list() {
    let rig = rig();
    let (mut client, _) = closed_notes(&rig);
    rig.store.remove_quiet(&rig.space, NOTES_JSON);
    rig.store.remove_quiet(&rig.space, NOTES_CONTENT);

    reopen(&mut client, &rig, 3, "notes", Some("main"));
    let seen = until_answered(&client, 3);

    let error = refusal(&seen, 3);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        ".workspace/panels/notes/panel.json is missing"
    );
    let (layout, panels) = watch_panels(&mut client, &rig.space, 4);
    assert!(panels.closed.is_empty(), "{panels:?}");
    assert!(names(&layout).is_empty());
}

#[test]
fn a_reopen_whose_content_file_is_gone_is_refused_and_stays_closed() {
    let rig = rig();
    let (mut client, before) = closed_notes(&rig);
    wait_stored(&rig, &[]);
    let writes = rig.write_count(LAYOUT_FILE);
    rig.store.remove_quiet(&rig.space, NOTES_CONTENT);

    reopen(&mut client, &rig, 3, "notes", Some("main"));
    let seen = until_answered(&client, 3);

    let error = refusal(&seen, 3);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        ".workspace/panels/notes/content.md is missing"
    );
    for message in &seen {
        if let DaemonMessage::Layout(layout) = message {
            assert!(names(layout).is_empty(), "a layout names notes: {seen:?}");
        }
    }
    assert_still_closed(&rig, &mut client, 4);
    let (view, _) = rig.get("notes").unwrap();
    assert_eq!((view.state, view.revision), (PanelState::Removed, before));
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
}

#[test]
fn a_reopen_of_content_that_fails_its_checks_is_refused_and_nothing_is_placed() {
    let rig = rig();
    let (mut client, before) = closed_notes(&rig);
    wait_stored(&rig, &[]);
    let writes = rig.write_count(LAYOUT_FILE);
    rig.store
        .write_quiet(&rig.space, NOTES_CONTENT, vec![0xff, 0xfe]);

    reopen(&mut client, &rig, 3, "notes", Some("main"));
    let seen = until_answered(&client, 3);

    let error = refusal(&seen, 3);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        ".workspace/panels/notes/content.md can't be shown: the content is not valid UTF-8"
    );
    for message in &seen {
        if let DaemonMessage::Layout(layout) = message {
            assert!(names(layout).is_empty(), "a layout names notes: {seen:?}");
        }
    }
    assert_still_closed(&rig, &mut client, 4);
    let (view, _) = rig.get("notes").unwrap();
    assert_eq!((view.state, view.revision), (PanelState::Removed, before));
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);

    rig.store.notify_outside(&rig.space, "panels");
    std::thread::sleep(QUIET);
    assert_still_closed(&rig, &mut client, 5);

    rig.store
        .write_outside(&rig.space, NOTES_CONTENT, b"good".to_vec());
    rig.wait_state("notes", PanelState::Validated);
    std::thread::sleep(QUIET);
    let (layout, panels) = watch_panels(&mut rig.client(), &rig.space, 6);
    assert!(panels.closed.is_empty(), "{panels:?}");
    assert!(panels.panels.iter().any(|panel| panel.id == "notes"));
    assert!(names(&layout).is_empty());
}

#[test]
fn reopen_answers_open_unknown_and_removed_panels_with_their_errors() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.create(named("open", markdown("one"))).unwrap();
    rig.create(named("gone", markdown("two"))).unwrap();
    rig.wait_state("open", PanelState::Validated);
    rig.wait_state("gone", PanelState::Validated);
    let removed = wire.tool("remove_panel", json!({"panel": "gone"}));
    assert!(!removed.is_error, "{removed:?}");
    let (mut client, _) = watcher(&rig);

    reopen(&mut client, &rig, 2, "open", None);
    let seen = until_answered(&client, 2);
    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the panel open is already open");

    reopen(&mut client, &rig, 3, "nobody", None);
    let seen = until_answered(&client, 3);
    assert_eq!(refusal(&seen, 3).code, ErrorCode::UnknownPanel);

    reopen(&mut client, &rig, 4, "gone", None);
    let seen = until_answered(&client, 4);
    let error = refusal(&seen, 4);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the panel gone was removed");
}

#[test]
fn scratch_and_mcp_removed_panels_are_never_listed_as_closed() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.create(named("s", scratch(markdown("one")))).unwrap();
    rig.create(named("p", markdown("two"))).unwrap();
    rig.wait_state("p", PanelState::Validated);
    wait_stored(&rig, &["s", "p"]);
    let (mut client, _) = watcher(&rig);
    close(&mut client, &rig, 2, "s", revision(&rig, "s"));
    until_answered(&client, 2);
    let removed = wire.tool("remove_panel", json!({"panel": "p"}));
    assert!(!removed.is_error, "{removed:?}");
    assert!(wait_until(ANSWER_WAIT, || rig
        .bytes("panels/p/panel.json")
        .is_none()));

    let (_, panels) = watch_panels(&mut rig.client(), &rig.space, 3);
    assert!(panels.closed.is_empty(), "{panels:?}");

    reopen(&mut client, &rig, 4, "p", None);
    let seen = until_answered(&client, 4);
    assert_eq!(refusal(&seen, 4).message, "the panel p was removed");
}

#[test]
fn mcp_remove_of_a_closed_panel_answers_removed_and_keeps_it_closed() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    let (mut client, _) = closed_notes(&rig);

    let removed = wire.tool("remove_panel", json!({"panel": "notes"}));

    assert!(!removed.is_error, "{removed:?}");
    assert_eq!(removed.body["state"], "removed");
    assert_eq!(rig.remove_count(NOTES_JSON), 0);
    assert_eq!(rig.remove_count(NOTES_CONTENT), 0);
    assert_eq!(rig.bytes(NOTES_CONTENT).unwrap(), b"one");
    let (_, panels) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(closed_ids(&panels), ["notes"]);

    reopen(&mut client, &rig, 4, "notes", Some("main"));
    let seen = until_answered(&client, 4);
    assert!(
        matches!(answer_of(&seen, 4), DaemonMessage::PanelReopened(_)),
        "{seen:?}"
    );
}

#[test]
fn a_close_with_an_old_revision_is_refused_and_keeps_the_panel() {
    let rig = rig();
    rig.create(named("p", markdown("one"))).unwrap();
    rig.wait_state("p", PanelState::Validated);
    wait_stored(&rig, &["p"]);
    let (mut client, _) = watcher(&rig);
    let old = revision(&rig, "p");
    rig.panels
        .update(
            &rig.space,
            "p",
            PanelUpdate {
                content: Some("two".to_string()),
                title: None,
            },
        )
        .unwrap();
    let writes = rig.write_count(LAYOUT_FILE);
    std::thread::sleep(QUIET);

    close(&mut client, &rig, 2, "p", old);
    let seen = until_answered(&client, 2);

    let error = refusal(&seen, 2);
    assert_eq!(error.code, ErrorCode::StalePanel);
    assert_eq!(
        error.message,
        format!("the panel p has changed since revision {old}, so it wasn't closed")
    );
    let (layout, panels) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(names(&layout), ["p"]);
    assert!(panels.panels.iter().any(|panel| panel.id == "p"));
    assert!(panels.closed.is_empty());
    assert_eq!(rig.write_count(LAYOUT_FILE), writes);
    assert_eq!(rig.get("p").unwrap().1, "two");
}

#[test]
fn a_close_of_a_closed_panel_with_its_revision_is_answered_closed() {
    let rig = rig();
    let (mut client, revision) = closed_notes(&rig);

    close(&mut client, &rig, 3, "notes", revision);
    let seen = until_answered(&client, 3);
    assert!(
        matches!(answer_of(&seen, 3), DaemonMessage::PanelClosed(_)),
        "{seen:?}"
    );

    close(&mut client, &rig, 4, "notes", revision + 1);
    let seen = until_answered(&client, 4);
    assert_eq!(refusal(&seen, 4).code, ErrorCode::StalePanel);
    assert_still_closed(&rig, &mut client, 5);
}

#[test]
fn an_old_close_never_deletes_a_scratch_panel_that_replaced_a_removed_persistent_one() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.create(named("x", markdown("old"))).unwrap();
    rig.wait_state("x", PanelState::Validated);
    wait_stored(&rig, &["x"]);
    let old = revision(&rig, "x");
    let removed = wire.tool("remove_panel", json!({"panel": "x"}));
    assert!(!removed.is_error, "{removed:?}");
    assert!(wait_until(ANSWER_WAIT, || rig
        .bytes("panels/x/panel.json")
        .is_none()));
    rig.create(named("x", scratch(markdown("new")))).unwrap();
    wait_stored(&rig, &["x"]);
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "x", old);
    let seen = until_answered(&client, 2);

    assert_eq!(refusal(&seen, 2).code, ErrorCode::StalePanel);
    let (view, source) = rig.get("x").unwrap();
    assert_eq!(view.lifetime, Lifetime::Scratch);
    assert_ne!(view.state, PanelState::Removed);
    assert_eq!(source, "new");
    assert_eq!(rig.scratch.dirs().len(), 1);
    let (layout, _) = watch_panels(&mut client, &rig.space, 3);
    assert_eq!(names(&layout), ["x"]);
}

#[test]
fn an_old_close_is_refused_after_the_same_id_is_made_again() {
    let rig = rig();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.create(named("x", markdown("old"))).unwrap();
    rig.create(named("y", scratch(markdown("old")))).unwrap();
    rig.wait_state("x", PanelState::Validated);
    wait_stored(&rig, &["x", "y"]);
    let (old_x, old_y) = (revision(&rig, "x"), revision(&rig, "y"));
    for id in ["x", "y"] {
        let removed = wire.tool("remove_panel", json!({"panel": id}));
        assert!(!removed.is_error, "{removed:?}");
    }
    assert!(wait_until(ANSWER_WAIT, || rig
        .bytes("panels/x/panel.json")
        .is_none()));
    assert!(wait_until(ANSWER_WAIT, || rig.scratch.dirs().is_empty()));
    rig.create(named("x", markdown("new"))).unwrap();
    rig.create(named("y", scratch(markdown("new")))).unwrap();
    rig.wait_state("x", PanelState::Validated);
    let (mut client, _) = watcher(&rig);

    close(&mut client, &rig, 2, "x", old_x);
    let seen = until_answered(&client, 2);
    assert_eq!(refusal(&seen, 2).code, ErrorCode::StalePanel);
    close(&mut client, &rig, 3, "y", old_y);
    let seen = until_answered(&client, 3);
    assert_eq!(refusal(&seen, 3).code, ErrorCode::StalePanel);

    let (x, source) = rig.get("x").unwrap();
    assert_eq!((x.state, source.as_str()), (PanelState::Validated, "new"));
    assert_eq!(rig.bytes("panels/x/content.md").unwrap(), b"new");
    assert!(rig.bytes("panels/x/panel.json").is_some());
    let (y, source) = rig.get("y").unwrap();
    assert_eq!(
        (y.lifetime, y.state, source.as_str()),
        (Lifetime::Scratch, PanelState::Validated, "new")
    );
    assert_eq!(rig.scratch.dirs().len(), 1);
}

#![cfg(feature = "test-support")]
//! `show_file` over the running server: a Markdown file of a project on the real file system,
//! shown to an agent in its one panel (#380). The panels' own files are in memory.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::PathBuf;

use combine_protocol::PanelState;
use combined::adapters::fs::thread_store::FsThreadStore;
use combined::core::{LayoutTiming, LAYOUT_FILE};
use combined::model::Thread;
use combined::ports::{ThreadStore, WallClock};
use combined::testing::ANSWER_WAIT;
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire, ToolResult};
use panel_support::{PanelRig, PanelServerConfig};
use serde_json::{json, Value};

const PLAN: &str = "docs/plan.md";
const UNPLACED: &str = "The panel is open but in no tile. Pass placement to show it.";
const TWO_TILES: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
    "a":{"type":"tile","id":"main","panels":[],"active":null},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;

fn plan(rig: &PanelRig) -> PathBuf {
    PathBuf::from(&rig.space.0).join(PLAN)
}

fn write(rig: &PanelRig, text: &str) {
    fs::create_dir_all(plan(rig).parent().unwrap()).unwrap();
    fs::write(plan(rig), text).unwrap();
}

/// A project with `docs/plan.md` and a layout of the tiles `main` and `side`, and an agent.
fn rig_and_wire() -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        layout_timing: LayoutTiming {
            debounce_ms: 20,
            max_wait_ms: 100,
            ..LayoutTiming::default()
        },
        options: wire_options(),
        ..PanelServerConfig::default()
    });
    write(&rig, "# Plan");
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TILES.as_bytes().to_vec());
    let wire = agent(&rig);
    (rig, wire)
}

fn agent(rig: &PanelRig) -> McpWire {
    rig.spawn_terminal();
    let mut wire = McpWire::open(rig, cwd_caller(rig), Era::Legacy);
    wire.wait_loaded();
    wire
}

fn ok(result: ToolResult) -> Value {
    assert!(!result.is_error, "{result:?}");
    result.body
}

/// The panels of the stored layout's tiles `main` and `side`.
fn tiles(rig: &PanelRig) -> Value {
    let layout: Value = serde_json::from_slice(&rig.bytes(LAYOUT_FILE).unwrap()).unwrap();
    let root = &layout["root"];
    json!([root["a"]["panels"], root["b"]["panels"]])
}

fn wait_tiles(rig: &PanelRig, expected: Value) {
    assert!(
        wait_until(ANSWER_WAIT, || tiles(rig) == expected),
        "the tiles never held {expected}; they hold {}",
        tiles(rig)
    );
}

fn panel_json(panel: &Value) -> String {
    format!("panels/{}/panel.json", panel.as_str().unwrap())
}

#[test]
fn a_file_is_shown_and_followed() {
    let (rig, mut wire) = rig_and_wire();

    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "side"})));

    assert_eq!(made["state"], "validated");
    assert_eq!(made["renderer"], "markdown");
    assert_eq!(made["lifetime"], "persistent");
    assert_eq!(made["created_by"]["type"], "agent");
    assert_eq!(made["file"], json!({"path": PLAN}));
    assert_eq!(made.get("placement_note"), None);
    let id = made["panel"].as_str().unwrap();
    assert_eq!(rig.get(id).unwrap().1, "# Plan");
    wait_tiles(&rig, json!([[], [id]]));
    let audited = rig.wait_audit(|line| line.contains("mcp show_file"));
    assert!(
        audited.contains(id) && audited.contains("state=validated"),
        "{audited}"
    );

    fs::write(plan(&rig), "# Plan two").unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig.get(id).unwrap().1 == "# Plan two"));

    fs::remove_file(plan(&rig)).unwrap();
    let mut status = Value::Null;
    assert!(
        wait_until(ANSWER_WAIT, || {
            status = ok(wire.tool("panel_status", json!({"panel": id})));
            status["file"]["problem"].is_string()
        }),
        "{status}"
    );
    let file = json!({"path": PLAN, "problem": "the file doesn't exist"});
    assert_eq!(status["file"], file);
    assert_eq!(status["state"], "validated");
    let listed = ok(wire.tool("list_panels", json!({})));
    assert_eq!(listed["panels"][0]["file"], file);
}

#[test]
fn a_new_file_panel_drops_the_hidden_thread_under_its_id() {
    let (mut rig, mut wire) = rig_and_wire();
    let number = |made: &Value| -> u64 {
        let id = made["panel"].as_str().unwrap();
        id.strip_prefix("panel-").unwrap().parse().unwrap()
    };
    fs::write(PathBuf::from(&rig.space.0).join("first.md"), "first").unwrap();
    let show = json!({"path": "first.md", "placement": "main"});
    let first = number(&ok(wire.tool("show_file", show)));
    drop(wire);
    assert!(rig.server.shutdown().is_none());
    // A thread hidden under each ID the next panel may take.
    let threads = rig.dir.path().join("p/data/threads");
    let store = FsThreadStore::new(threads.clone());
    // A restarted daemon numbers from its next block of IDs.
    let block = 1_u64 << 20;
    let left: Vec<u64> = (block + 1..=block + 60).collect();
    for n in &left {
        let mut thread = Thread::new(rig.space.clone(), format!("panel-{n}"));
        thread.hidden_ms = Some(rig.wall.now_unix_ms());
        store.put(&thread);
    }
    drop(store);
    rig.restart();
    let mut wire = agent(&rig);

    let show = json!({"path": PLAN, "placement": "side"});
    let made = number(&ok(wire.tool("show_file", show)));

    assert!(
        left.contains(&made),
        "panel-{made} isn't after panel-{first}"
    );
    let panel = format!("panel-{made}");
    assert!(wait_until(ANSWER_WAIT, || FsThreadStore::new(
        threads.clone()
    )
    .load()
    .iter()
    .all(|thread| thread.panel != panel)));
}

/// Matrix row 40.
#[test]
fn a_new_file_panel_needs_placement() {
    let (rig, mut wire) = rig_and_wire();
    let layout = rig.bytes(LAYOUT_FILE);
    let needs_placement = |refused: ToolResult| {
        assert_eq!(refused.code(), "invalid_field");
        assert_eq!(refused.body["error"]["field"], "placement");
        let text = refused.body["error"]["message"].as_str().unwrap();
        assert!(
            text.contains("ask the user where to put the panel"),
            "{text}"
        );
    };

    needs_placement(wire.tool("show_file", json!({"path": PLAN})));
    needs_placement(wire.tool("show_file", json!({"path": PLAN, "placement": "nowhere"})));
    assert!(rig.list_ids().is_empty());
    assert_eq!(rig.bytes(LAYOUT_FILE), layout);

    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let id = made["panel"].clone();
    wait_tiles(&rig, json!([[id], []]));
    rig.panels.close(&rig.space, id.as_str().unwrap()).unwrap();
    wait_tiles(&rig, json!([[], []]));
    let writes = rig.write_count(&panel_json(&id));

    needs_placement(wire.tool("show_file", json!({"path": PLAN})));
    assert_eq!(rig.write_count(&panel_json(&id)), writes);
    assert_eq!(tiles(&rig), json!([[], []]));

    let again = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "side"})));
    assert_eq!(again["panel"], id);
    assert_eq!(again["state"], "validated");
    wait_tiles(&rig, json!([[], [id]]));
}

/// Matrix row 41.
#[test]
fn an_open_file_answers_without_placement() {
    let (rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool(
        "show_file",
        json!({"path": PLAN, "placement": "main", "title": "The plan"}),
    ));
    let id = made["panel"].clone();
    wait_tiles(&rig, json!([[id], []]));

    let absolute = plan(&rig);
    for arguments in [
        json!({"path": PLAN}),
        json!({"path": format!("./{PLAN}"), "title": "Another title"}),
        json!({"path": absolute.to_str().unwrap()}),
        json!({"path": PLAN, "placement": "side"}),
        json!({"path": PLAN, "placement": "nowhere"}),
    ] {
        let answered = ok(wire.tool("show_file", arguments.clone()));
        assert_eq!(answered["panel"], id, "{arguments}");
        assert_eq!(answered["revision"], made["revision"], "{arguments}");
        assert_eq!(answered["title"], "The plan", "{arguments}");
        assert_eq!(answered.get("placement_note"), None, "{arguments}");
    }
    assert_eq!(rig.list_ids().len(), 1);
    assert_eq!(tiles(&rig), json!([[id], []]));
}

/// A link, and on a disk that ignores case other letters, name the file whose panel is open.
#[test]
fn another_path_to_an_open_file_answers_with_its_panel() {
    let (rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let root = PathBuf::from(&rig.space.0);
    std::os::unix::fs::symlink(PLAN, root.join("link.md")).unwrap();
    let mut others = vec!["link.md"];
    if root.join("DOCS/PLAN.MD").exists() {
        others.push("DOCS/PLAN.MD");
    }
    for path in others {
        // Without a placement, a file that has no panel is refused.
        let answered = ok(wire.tool("show_file", json!({ "path": path })));
        assert_eq!(answered["panel"], made["panel"], "{path}");
    }
    assert_eq!(rig.list_ids().len(), 1);
}

/// Matrix row 42.
#[test]
fn an_unplaced_file_panel_says_so() {
    let (rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let id = made["panel"].clone();
    wait_tiles(&rig, json!([[id], []]));
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TILES.as_bytes().to_vec());
    let mut answered = Value::Null;
    assert!(
        wait_until(ANSWER_WAIT, || {
            answered = ok(wire.tool("show_file", json!({"path": PLAN})));
            answered["placement_note"].is_string()
        }),
        "the daemon never read the edited layout"
    );
    assert_eq!(answered["panel"], id);
    assert_eq!(answered["placement_note"], UNPLACED);

    let placed = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "side"})));
    assert_eq!(placed["panel"], id);
    assert_eq!(placed.get("placement_note"), None);
    wait_tiles(&rig, json!([[], [id]]));
}

/// After a restart over a broken layout nothing tells where the user has the panel.
#[test]
fn a_panel_is_not_called_unplaced_while_the_layout_is_unusable() {
    let (mut rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let id = made["panel"].clone();
    wait_tiles(&rig, json!([[id], []]));
    drop(wire);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, b"{".to_vec());
    rig.restart();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.wait_state(id.as_str().unwrap(), PanelState::Validated);

    let answered = ok(wire.tool("show_file", json!({"path": PLAN})));

    assert_eq!(answered["panel"], id);
    assert_eq!(answered.get("placement_note"), None, "{answered}");
}

/// After a restart the panels can be read before the layout is.
#[test]
fn a_placed_panel_is_not_called_unplaced_before_the_layout_is_read() {
    let (mut rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let id = made["panel"].clone();
    wait_tiles(&rig, json!([[id], []]));
    drop(wire);
    rig.restart();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    rig.wait_state(id.as_str().unwrap(), PanelState::Validated);

    let answered = ok(wire.tool("show_file", json!({"path": PLAN})));

    assert_eq!(answered["panel"], id);
    assert_eq!(answered.get("placement_note"), None, "{answered}");
}

#[test]
fn a_path_that_breaks_the_rule_is_refused() {
    let (rig, mut wire) = rig_and_wire();
    let outside = "the path leads outside the project";
    for (path, message) in [
        ("../plan.md", outside),
        ("/elsewhere/plan.md", outside),
        (".git/plan.md", "the path leads into .git"),
        ("docs/plan.txt", "only .md and .markdown files can be shown"),
        ("", "the path isn't valid: it is empty"),
    ] {
        let refused = wire.tool("show_file", json!({"path": path, "placement": "main"}));
        assert_eq!(refused.code(), "invalid_field", "{path}");
        assert_eq!(refused.body["error"]["field"], "path", "{path}");
        assert_eq!(refused.body["error"]["message"], message, "{path}");
    }
    for arguments in [
        json!({"placement": "main"}),
        json!({"path": PLAN, "placement": "main", "id": "plan"}),
        json!({"path": PLAN, "placement": "main", "idempotency_key": "k"}),
    ] {
        let refused = wire.tool("show_file", arguments);
        assert_eq!(refused.code(), "invalid_arguments");
    }
    assert!(rig.list_ids().is_empty());
}

#[test]
fn a_file_that_is_not_there_yet_is_shown_once_it_is() {
    let (rig, mut wire) = rig_and_wire();
    fs::remove_file(plan(&rig)).unwrap();

    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));

    assert_eq!(made["state"], "failed");
    assert_eq!(made["error"]["code"], "file_missing");
    assert_eq!(made["file"], json!({"path": PLAN}));
    write(&rig, "here");
    let (_, text) = rig.wait_state(made["panel"].as_str().unwrap(), PanelState::Validated);
    assert_eq!(text, "here");
}

#[test]
fn the_other_tools_leave_the_file_alone() {
    let (rig, mut wire) = rig_and_wire();
    let made = ok(wire.tool("show_file", json!({"path": PLAN, "placement": "main"})));
    let id = made["panel"].clone();

    let refused = wire.tool("update_panel", json!({"panel": id, "content": "x"}));
    assert_eq!(refused.code(), "invalid_field");
    let titled = ok(wire.tool("update_panel", json!({"panel": id, "title": "Plan"})));
    assert_eq!(titled["title"], "Plan");
    assert_eq!(titled["file"], json!({"path": PLAN}));
    let removed = ok(wire.tool("remove_panel", json!({"panel": id})));
    assert_eq!(removed["state"], "removed");

    assert_eq!(fs::read_to_string(plan(&rig)).unwrap(), "# Plan");
    let note = ok(wire.tool(
        "create_panel",
        json!({"renderer": "markdown", "content": "x", "placement": "main"}),
    ));
    assert_eq!(note.get("file"), None);
}

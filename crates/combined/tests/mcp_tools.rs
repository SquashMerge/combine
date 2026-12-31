#![cfg(feature = "test-support")]
//! The six MCP tools over a real channel: what each writes, what it audits, and how it answers
//! when an outside edit races it.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::time::Duration;

use combine_protocol::{
    self as wire, ClientMessage, CreatedBy, DaemonMessage, LayoutOp, MutateLayout, PanelState,
    RequestId,
};
use combined::core::{panel_reply, LayoutTiming, LAYOUT_FILE, SCRATCH_TTL_MS};
use combined::model::{Lifetime, ACTIVE_TERMINAL_TAB};
use combined::ports::{ScratchDir, StoreError};
use combined::testing::ANSWER_WAIT;
use daemon_support::{wait_until, WireClient};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{settled_read_count, watch_panels, PanelRig, PanelServerConfig, Race};
use serde_json::{json, Value};

/// Writes the layout only at shutdown.
const HOUR: LayoutTiming = LayoutTiming {
    debounce_ms: 3_600_000,
    max_wait_ms: 3_600_000,
    retry_ms: 3_600_000,
};
const MERMAID: &str = "graph TD; A-->B";
const THEIRS_JSON: &[u8] = br#"{"version":1,"renderer":"markdown","title":"theirs"}"#;
const REMOVE_CONFLICT: &str = "the panel's files changed outside Combine, so it wasn't removed";

fn file_path(id: &str) -> String {
    format!("panels/{id}/panel.json")
}

fn content_path(id: &str) -> String {
    format!("panels/{id}/content.md")
}

/// A rig with a terminal in the project folder and an open channel on its space.
fn rig_and_wire(era: Era) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_options(wire_options());
    let wire = wire_of(&rig, era);
    (rig, wire)
}

/// [`rig_and_wire`] with the layout written on `timing`.
fn rig_and_wire_with(timing: LayoutTiming, era: Era) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        layout_timing: timing,
        options: wire_options(),
        ..PanelServerConfig::default()
    });
    let wire = wire_of(&rig, era);
    (rig, wire)
}

fn wire_of(rig: &PanelRig, era: Era) -> McpWire {
    rig.spawn_terminal();
    let mut wire = McpWire::open(rig, cwd_caller(rig), era);
    wire.wait_loaded();
    wire
}

fn markdown_args(id: &str, content: &str) -> Value {
    json!({"id": id, "renderer": "markdown", "content": content})
}

fn panel_ids(listed: &Value) -> Vec<&str> {
    listed["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|panel| panel["panel"].as_str().unwrap())
        .collect()
}

/// The panels of tile `id` in the stored layout, `None` without a file or such a tile. The
/// default layout's follow-active tab isn't a panel these tests create or remove, so it is left
/// out.
fn tile_panels(rig: &PanelRig, id: &str) -> Option<Vec<String>> {
    fn find(node: &Value, id: &str) -> Option<Vec<String>> {
        if node["type"] == "tile" {
            return (node["id"] == id).then(|| {
                node["panels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|panel| panel.as_str().unwrap().to_string())
                    .filter(|panel| panel != ACTIVE_TERMINAL_TAB)
                    .collect()
            });
        }
        find(&node["a"], id).or_else(|| find(&node["b"], id))
    }
    let layout: Value = serde_json::from_slice(&rig.bytes(LAYOUT_FILE)?).ok()?;
    match layout["tabs"].as_array() {
        Some(tabs) => tabs.iter().find_map(|tab| find(&tab["root"], id)),
        None => find(&layout["root"], id),
    }
}

fn wait_tile(rig: &PanelRig, id: &str, expected: &[&str]) {
    assert!(
        wait_until(ANSWER_WAIT, || {
            tile_panels(rig, id).is_some_and(|panels| panels == expected)
        }),
        "tile {id} never held {expected:?}; it holds {:?}",
        tile_panels(rig, id)
    );
}

fn wait_validated(rig: &PanelRig, id: &str) {
    rig.wait_state(id, PanelState::Validated);
}

// AC4

fn a_repeated_key_makes_a_new_panel_after_a_scratch_expiry(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let args = json!({"renderer": "markdown", "content": "one", "lifetime": "scratch", "idempotency_key": "K"});
    let first = wire.tool("create_panel", args.clone());
    assert!(!first.is_error, "{first:?}");
    let id = first.body["panel"].as_str().unwrap().to_string();
    let again = wire.tool("create_panel", args.clone());
    assert_eq!(again.body["panel"], id.as_str());

    rig.wall.advance(SCRATCH_TTL_MS + 1);
    assert!(
        wait_until(ANSWER_WAIT, || {
            matches!(rig.panels.status(&rig.space, &id), Ok(view) if view.state == PanelState::Removed)
        }),
        "the scratch panel never expired"
    );
    let renewed = wire.tool("create_panel", args);
    assert!(!renewed.is_error, "{renewed:?}");
    assert_ne!(renewed.body["panel"], id.as_str());
}

both_eras!(a_repeated_key_makes_a_new_panel_after_a_scratch_expiry);

fn a_repeated_key_makes_a_new_panel_after_a_remove(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let args = json!({"renderer": "markdown", "content": "one", "idempotency_key": "K"});
    let first = wire.tool("create_panel", args.clone());
    assert!(!first.is_error, "{first:?}");
    let id = first.body["panel"].as_str().unwrap().to_string();
    wait_validated(&rig, &id);
    let again = wire.tool("create_panel", args.clone());
    assert_eq!(again.body["panel"], id.as_str());

    let removed = wire.tool("remove_panel", json!({"panel": id}));
    assert!(!removed.is_error, "{removed:?}");
    let renewed = wire.tool("create_panel", args);
    assert!(!renewed.is_error, "{renewed:?}");
    assert_ne!(renewed.body["panel"], id.as_str());
}

both_eras!(a_repeated_key_makes_a_new_panel_after_a_remove);

// AC11

fn each_mutating_call_writes_one_audit_line_without_the_source(era: Era) {
    const MARKER: &str = "SECRET-MARKER-4711";
    let (rig, mut wire) = rig_and_wire(era);
    let space = format!("{:?}", rig.space.0);
    let prefix =
        |tool: &str, panel: &str| format!("mcp {tool} space={space} slot=null panel={panel} ");

    wire.tool("create_panel", markdown_args("c1", MARKER));
    wire.tool("update_panel", json!({"panel": "c1", "content": MARKER}));
    wire.tool(
        "show_diagram",
        json!({"id": "s1", "source": format!("graph TD; {MARKER}-->B"), "title": MARKER}),
    );
    wire.tool("remove_panel", json!({"panel": "c1"}));
    let refused = wire.tool(
        "create_panel",
        json!({"renderer": "terminal", "content": MARKER}),
    );
    assert_eq!(refused.code(), "not_supported");

    let lines = rig.audit.lines();
    assert_eq!(lines.len(), 5, "{lines:?}");
    for (line, (tool, panel)) in lines.iter().zip([
        ("create_panel", r#""c1""#),
        ("update_panel", r#""c1""#),
        ("show_diagram", r#""s1""#),
        ("remove_panel", r#""c1""#),
    ]) {
        assert!(line.starts_with(&prefix(tool, panel)), "{line}");
        assert!(line.contains("revision="), "{line}");
    }
    assert!(lines[3].ends_with("state=removed"), "{}", lines[3]);
    assert_eq!(
        lines[4],
        format!("{}error=not_supported", prefix("create_panel", "null"))
    );
    assert!(lines.iter().all(|line| !line.contains(MARKER)), "{lines:?}");
}

both_eras!(each_mutating_call_writes_one_audit_line_without_the_source);

fn reads_and_protocol_methods_write_no_audit_line(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    wire.tool("create_panel", markdown_args("r1", "x"));
    let before = rig.audit.lines().len();

    wire.call("initialize", json!({"protocolVersion": "2025-06-18"}));
    wire.call("ping", json!({}));
    wire.call("tools/list", json!({}));
    wire.tool("panel_status", json!({"panel": "r1"}));
    wire.tool("list_panels", json!({}));
    wire.tool("panel_status", json!({"panel": "nope"}));

    assert_eq!(rig.audit.lines().len(), before);
}

both_eras!(reads_and_protocol_methods_write_no_audit_line);

fn run_loader_states_the_result_caps_and_asks_for_one_page(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    let listed = wire.call("tools/list", json!({}));
    let tool = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "run_loader")
        .expect("run_loader is listed");
    let description = tool["description"].as_str().unwrap();
    let props = &tool["inputSchema"]["properties"];
    assert_eq!(
        props["type"]["enum"],
        json!(combined::core::RecordType::ALL.map(combined::core::RecordType::name))
    );
    for text in [description, props["type"]["description"].as_str().unwrap()] {
        assert_caps(text);
        assert!(
            text.contains("Zero records with source errors fails the run with empty_with_errors.")
        );
        for phrase in [
            "validated result",
            "20 whole records and five errors",
            "64 KiB",
            "before errors",
        ] {
            assert!(text.contains(phrase), "{phrase}");
        }
    }
    assert!(description.contains("table-only"));
    assert!(props["paging"]["description"]
        .as_str()
        .unwrap()
        .contains("Table-only"));
    assert_eq!(
        props["paging"]["properties"]["key"]["enum"],
        json!(["/key", "/ref"])
    );
    assert!(description.contains("one page (gh ... --limit, JQL maxResults)"));
    assert!(description.contains("only the fields you show (gh ... --json number,title,...)"));
}

both_eras!(run_loader_states_the_result_caps_and_asks_for_one_page);

fn run_loader_says_a_result_over_a_cap_is_refused(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    let listed = wire.call("tools/list", json!({}));
    let description = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "run_loader")
        .and_then(|tool| tool["description"].as_str())
        .expect("run_loader is listed");
    assert!(
        description.contains("(gh ... --json number,title,...): a result over a cap is refused.")
    );
}

both_eras!(run_loader_says_a_result_over_a_cap_is_refused);

fn assert_caps(text: &str) {
    for phrase in [
        "960 KiB per result",
        "256 KiB per detail or diff record",
        "8 KiB per other record",
        "at most one record",
        "zero records without errors is valid",
        "diff or table result",
        "1,000 records",
        "1,000 points",
        "across all",
        "100 records",
    ] {
        assert!(
            text.to_lowercase().contains(&phrase.to_lowercase()),
            "{phrase}"
        );
    }
}

fn create_panel_states_the_records_form(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    let listed = wire.call("tools/list", json!({}));
    let tool = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "create_panel")
        .expect("create_panel is listed")
        .clone();
    let description = tool["description"].as_str().unwrap();
    for needle in [
        r#"renderer "records""#,
        "a modal in the app",
        "always scratch",
        "expires 7 days after its last change",
        "no default records view",
        "one page (gh ... --limit, JQL maxResults)",
        "only the fields you show (gh ... --json number,title,...)",
        "takes placement like any panel",
    ] {
        assert!(description.contains(needle), "{needle}");
    }
    assert!(!description.contains("isn't placed in a tile"));
    let properties = &tool["inputSchema"]["properties"];
    for text in [
        description,
        properties["records"]["description"].as_str().unwrap(),
    ] {
        assert_caps(text);
        assert!(text.contains("A static detail result cannot contain errors without a record."));
        assert!(text.contains("no default records view"));
        for ty in [
            "combine/issue_detail@1",
            "combine/pull_request_detail@1",
            "combine/diff@1",
        ] {
            assert!(text.contains(ty), "{ty}");
        }
        assert!(text.contains("labelled fields"));
    }
    assert_eq!(
        properties["renderer"]["enum"],
        json!(["mermaid", "markdown", "records", "web"])
    );
    assert_eq!(properties["records"]["type"], "object");
    assert_eq!(properties["columns"]["type"], "array");
    // Its records never change, so there is no change to mark.
    assert!(properties["columns"]["items"]["properties"]["highlight"].is_null());
    assert_eq!(properties["x_axis"]["enum"], json!(["time", "category"]));
    assert_eq!(properties["y_axis"]["required"], json!(["min", "max"]));
}

both_eras!(create_panel_states_the_records_form);

fn create_panel_applies_static_detail_count_and_error_policy(era: Era) {
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (ty, items) in fixture {
        let (rig, mut wire) = rig_and_wire(era);
        let create = |wire: &mut McpWire, id, result: &Value| {
            wire.tool(
                "create_panel",
                json!({"id": id, "renderer": "records", "records": result}),
            )
        };
        for (id, count) in [("empty", 0), ("one", 1)] {
            let result = json!({"type": ty, "records": items[..count]});
            let created = create(&mut wire, id, &result);
            assert!(!created.is_error, "{created:?}");
            assert_eq!(created.body["panel"], id);
            let (view, source) = rig.get(id).unwrap();
            assert_eq!(
                (view.state, view.lifetime),
                (PanelState::Validated, Lifetime::Scratch)
            );
            let reply = panel_reply(RequestId(1), &view, &source).unwrap();
            assert_eq!(reply.descriptor.unwrap().record_type, ty);
            assert_eq!(
                serde_json::from_str::<Value>(reply.result.unwrap().as_str()).unwrap(),
                result
            );
        }
        let panels = rig.list_ids();
        assert_eq!(panels.len(), 2);
        for (id, result, diagnostic) in [
            (
                "two",
                json!({"type": ty, "records": items}),
                "/records: the value at the pointer holds 2 records; a detail result holds at most one record",
            ),
            (
                "error-only",
                json!({"type": ty, "records": [], "errors": [
                    {"source": "detail", "code": "not_found", "message": "Missing"}
                ]}),
                "/records: the value at the pointer cannot be empty: a static detail result cannot contain errors without a record",
            ),
        ] {
            let refused = create(&mut wire, id, &result);
            assert!(refused.is_error, "{refused:?}");
            assert_eq!(refused.code(), "invalid_field");
            assert_eq!(refused.body["error"]["field"], "records");
            assert!(refused.body["error"]["message"].as_str().unwrap().contains(diagnostic));
            assert_eq!(rig.list_ids(), panels);
        }
    }
}

both_eras!(create_panel_applies_static_detail_count_and_error_policy);

fn create_panel_takes_objects_and_update_panel_their_title(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let result = json!({"type": "combine/object@1", "records": [
        {"title": "Deployment", "fields": [
            {"label": "Version", "value": "1.4.2"},
            {"label": "Hosts", "value": [{"name": "a", "healthy": true}, null]},
        ]},
        {"fields": [{"label": "2024", "value": 7}]},
    ]});
    let args = |id: &str, result: &Value| json!({"id": id, "renderer": "records", "title": "Facts", "records": result});
    let created = wire.tool("create_panel", args("facts", &result));
    assert!(!created.is_error, "{created:?}");
    let updated = wire.tool("update_panel", json!({"panel": "facts", "title": "Now"}));
    assert!(!updated.is_error, "{updated:?}");
    let (view, source) = rig.get("facts").unwrap();
    assert_eq!(view.file.title.as_deref(), Some("Now"));
    let reply = panel_reply(RequestId(1), &view, &source).unwrap();
    let descriptor = reply.descriptor.unwrap();
    assert_eq!(descriptor.record_type, "combine/object@1");
    assert!(descriptor.columns.is_none() && descriptor.x_axis.is_none());
    assert_eq!(
        serde_json::from_str::<Value>(reply.result.unwrap().as_str()).unwrap(),
        result
    );

    let mut bad = result.clone();
    bad["records"][1]["fields"][0]["label"] = json!("");
    let refused = wire.tool("create_panel", args("bad", &bad));
    assert_eq!(refused.code(), "invalid_field");
    assert_eq!(refused.body["error"]["field"], "records");
    let message = refused.body["error"]["message"].as_str().unwrap();
    assert!(
        message.contains("record 1") && message.contains("/fields/0/label"),
        "{message}"
    );
    for (field, value) in [
        (
            "columns",
            json!([{"id": "a", "label": "A", "type": "text"}]),
        ),
        ("x_axis", json!("time")),
        ("y_axis", json!({"min": 0, "max": 1})),
    ] {
        let mut args = args("bad", &result);
        args[field] = value;
        let refused = wire.tool("create_panel", args);
        assert_eq!(refused.code(), "invalid_field", "{field}");
        assert_eq!(refused.body["error"]["field"], field);
    }
    assert_eq!(rig.list_ids().len(), 1);
}

both_eras!(create_panel_takes_objects_and_update_panel_their_title);

// AC13

fn create_refuses_kind_and_group_for_good(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    for (field, text) in [
        (
            "kind",
            "kind isn't a create_panel argument: only a plugin panel type fills a kind; create a plugin panel with plugin instead",
        ),
        (
            "group",
            "group isn't a create_panel argument: there are no panel groups, so each panel is placed on its own",
        ),
    ] {
        let mut args = markdown_args("later", "x");
        args[field] = json!("anything");
        let result = wire.tool("create_panel", args);
        assert_eq!(result.code(), "invalid_arguments", "{field}");
        assert_eq!(result.body["error"]["message"], text, "{field}");
    }
    for field in ["loader", "sources", "refresh"] {
        let mut args = markdown_args("later", "x");
        args[field] = json!("anything");
        let result = wire.tool("create_panel", args);
        assert_eq!(result.code(), "not_supported", "{field}");
        let message = result.body["error"]["message"].as_str().unwrap();
        assert!(message.contains("M3"), "{field}: {message}");
    }
    assert!(rig.list_ids().is_empty());
    assert_eq!(rig.write_count(&file_path("later")), 0);
    let listed = wire.call("tools/list", json!({}));
    let description = listed["result"]["tools"]
        .as_array()
        .expect("tools")
        .iter()
        .find(|tool| tool["name"] == "create_panel")
        .and_then(|tool| tool["description"].as_str())
        .expect("create_panel is listed");
    assert!(!description.contains("Kind and group come with milestone M4"));
}

both_eras!(create_refuses_kind_and_group_for_good);

fn create_panel_checks_a_web_page(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let page = |more: Value| {
        let mut args = json!({"renderer": "web", "id": "map", "content": "<h1>x</h1>"});
        for (key, value) in more.as_object().unwrap() {
            args[key] = value.clone();
        }
        args
    };
    for (args, code) in [
        (json!({"renderer": "web", "id": "map"}), "invalid_arguments"),
        (page(json!({"lifetime": "scratch"})), "invalid_field"),
        (page(json!({"params": {}})), "invalid_arguments"),
        (page(json!({"hosts": ["localhost"]})), "invalid_field"),
        (
            page(json!({"hosts": ["https://a.example"]})),
            "invalid_field",
        ),
        (page(json!({"hosts": ["*", "a.example"]})), "invalid_field"),
        (
            page(json!({"hosts": vec!["a.example"; 33]})),
            "invalid_field",
        ),
        (
            json!({"renderer": "markdown", "id": "map", "content": "x", "hosts": []}),
            "invalid_arguments",
        ),
    ] {
        let refused = wire.tool("create_panel", args.clone());
        assert_eq!(refused.code(), code, "{args}");
    }
    assert!(rig.list_ids().is_empty());

    let made = wire.tool("create_panel", page(json!({"hosts": ["a.example"]})));
    assert!(!made.is_error, "{made:?}");
    assert_eq!(made.body["renderer"], "web");
    assert_eq!(made.body["state"], "validated");
    assert_eq!(made.body["page"]["hosts"], json!(["a.example"]));
    let index = rig.bytes("panels/map/page/index.html");
    assert_eq!(index.as_deref(), Some(&b"<h1>x</h1>"[..]));

    let update = json!({"panel": "map", "content": "<h1>y</h1>", "hosts": [], "title": "Map"});
    let changed = wire.tool("update_panel", update);
    assert!(!changed.is_error, "{changed:?}");
    assert_eq!(changed.body["page"]["hosts"], json!([]));
    assert_eq!(changed.body["title"], "Map");
    let index = rig.bytes("panels/map/page/index.html");
    assert_eq!(index.as_deref(), Some(&b"<h1>y</h1>"[..]));

    let note = wire.tool("create_panel", markdown_args("note", "x"));
    assert!(!note.is_error && note.body.get("page").is_none());
    let refused = wire.tool("update_panel", json!({"panel": "note", "hosts": []}));
    assert!(refused.is_error, "{refused:?}");
}

both_eras!(create_panel_checks_a_web_page);

fn create_refuses_terminals(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let result = wire.tool(
        "create_panel",
        json!({"id": "t", "renderer": "terminal", "content": "x"}),
    );
    assert_eq!(result.code(), "not_supported");
    assert!(result.body["error"]["message"]
        .as_str()
        .unwrap()
        .contains("terminals can't be created through MCP"));
    assert!(rig.list_ids().is_empty());
}

both_eras!(create_refuses_terminals);

fn show_diagram_makes_a_scratch_mermaid_panel(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let shown = wire.tool("show_diagram", json!({"id": "d1", "source": MERMAID}));
    assert!(!shown.is_error, "{shown:?}");
    assert_eq!(shown.body["lifetime"], "scratch");
    assert_eq!(shown.body["renderer"], "mermaid");
    let dir = ScratchDir {
        key: rig.space.sha256_hex(),
        panel: "d1".to_string(),
    };
    assert_eq!(rig.scratch.dirs(), vec![dir]);
    assert_eq!(rig.bytes(&file_path("d1")), None);
}

both_eras!(show_diagram_makes_a_scratch_mermaid_panel);

// AC14

fn placement_is_stored_and_applied_to_the_layout(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let mut args = markdown_args("pl", "x");
    args["placement"] = json!("main");
    let created = wire.tool("create_panel", args);
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["placement"], "main");
    wait_validated(&rig, "pl");

    let stored: Value = serde_json::from_slice(&rig.bytes(&file_path("pl")).unwrap()).unwrap();
    assert_eq!(stored["placement"], "main");
    wait_tile(&rig, "main", &["pl"]);
    assert_eq!(rig.write_count(LAYOUT_FILE), 1);
}

both_eras!(placement_is_stored_and_applied_to_the_layout);

fn an_invalid_placement_is_invalid_field(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    for placement in ["p".repeat(257), "a\u{7}b".to_string()] {
        let mut args = markdown_args("bad", "x");
        args["placement"] = json!(placement);
        let result = wire.tool("create_panel", args);
        assert_eq!(result.code(), "invalid_field");
        assert_eq!(result.body["error"]["field"], "placement");
    }
    assert!(rig.list_ids().is_empty());
}

both_eras!(an_invalid_placement_is_invalid_field);

// AC16

fn a_future_revision_is_unknown_revision(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let created = wire.tool("create_panel", markdown_args("r", "one"));
    let r1 = created.body["revision"].as_u64().unwrap();
    wait_validated(&rig, "r");
    let updated = wire.tool("update_panel", json!({"panel": "r", "content": "two"}));
    let r2 = updated.body["revision"].as_u64().unwrap();
    assert!(r2 > r1, "{r1} {r2}");

    let future = wire.tool("panel_status", json!({"panel": "r", "revision": r2 + 5}));
    assert_eq!(future.code(), "unknown_revision");
    let past = wire.tool("panel_status", json!({"panel": "r", "revision": r1}));
    assert!(!past.is_error, "{past:?}");
    assert_eq!(past.body["superseded"], true);
    let current = wire.tool("panel_status", json!({"panel": "r", "revision": r2}));
    assert_eq!(current.body["superseded"], false);
}

both_eras!(a_future_revision_is_unknown_revision);

// AC17

fn list_panels_lists_only_the_callers_space(era: Era) {
    let (rig, mut in_a) = rig_and_wire(era);
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    rig.spawn_terminal_in(&other);
    let mut in_b = McpWire::open(
        &rig,
        combine_protocol::McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(other.to_str().unwrap().to_string()),
            agent_socket: None,
            agent_program: None,
        },
        era,
    );
    in_b.wait_loaded();
    in_a.tool("create_panel", markdown_args("a1", "a"));
    in_b.tool("create_panel", markdown_args("b1", "b"));

    let listed_a = in_a.tool("list_panels", json!({}));
    assert_eq!(listed_a.body["space"], rig.space.0.as_str());
    assert_eq!(panel_ids(&listed_a.body), ["a1"]);
    let listed_b = in_b.tool("list_panels", json!({}));
    assert_eq!(listed_b.body["space"], other.to_str().unwrap());
    assert_eq!(panel_ids(&listed_b.body), ["b1"]);
}

both_eras!(list_panels_lists_only_the_callers_space);

fn remove_panel_removes_persistent_and_scratch_panels(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    wire.tool("create_panel", markdown_args("p", "x"));
    wire.tool(
        "create_panel",
        json!({"id": "s", "renderer": "markdown", "content": "y", "lifetime": "scratch"}),
    );
    wait_validated(&rig, "p");

    let removed = wire.tool("remove_panel", json!({"panel": "p"}));
    assert!(!removed.is_error, "{removed:?}");
    assert_eq!(removed.body["state"], "removed");
    assert_eq!(rig.bytes(&file_path("p")), None);
    assert_eq!(rig.remove_count(&file_path("p")), 1);

    let removed = wire.tool("remove_panel", json!({"panel": "s"}));
    assert!(!removed.is_error, "{removed:?}");
    assert_eq!(removed.body["state"], "removed");
    assert!(rig.scratch.dirs().is_empty());
}

both_eras!(remove_panel_removes_persistent_and_scratch_panels);

fn a_remove_that_conflicts_with_an_outside_edit_is_remove_conflict_and_the_panel_stays(era: Era) {
    let (rig, racing) = PanelRig::racing_with(wire_options());
    let mut wire = wire_of(&rig, era);
    let created = wire.tool("create_panel", markdown_args("p", "one"));
    let r = created.body["revision"].as_u64().unwrap();
    wait_validated(&rig, "p");
    settled_read_count(&rig.store, &rig.space, &file_path("p"), 1);

    racing.arm(
        &rig.space,
        &file_path("p"),
        Race::BeforeCompare,
        THEIRS_JSON.to_vec(),
    );
    let removed = wire.tool("remove_panel", json!({"panel": "p"}));

    assert!(!racing.armed(), "the remove never read the file");
    assert!(removed.is_error, "{removed:?}");
    assert_eq!(removed.code(), "remove_conflict");
    assert_eq!(removed.body["error"]["message"], REMOVE_CONFLICT);
    assert_eq!(removed.body["panel"]["id"], "p");
    assert_ne!(removed.body["panel"]["state"], "removed");
    assert!(removed.body["panel"]["revision"].as_u64().unwrap() >= r);
    let status = wire.tool("panel_status", json!({"panel": "p"}));
    assert!(!status.is_error, "{status:?}");
    assert_ne!(status.body["state"], "removed");
    assert_eq!(rig.remove_count(&file_path("p")), 0);
    assert!(rig
        .audit
        .lines()
        .last()
        .unwrap()
        .ends_with("error=remove_conflict"));
}

both_eras!(a_remove_that_conflicts_with_an_outside_edit_is_remove_conflict_and_the_panel_stays);

fn a_scratch_remove_whose_delete_fails_is_delete_failed_and_the_panel_and_tab_stay(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    wire.tool(
        "create_panel",
        json!({"id": "s", "renderer": "markdown", "content": "y", "lifetime": "scratch"}),
    );
    wait_tile(&rig, "main", &["s"]);
    rig.scratch
        .fail_next_remove(StoreError::Unavailable("disk full".to_string()));

    let removed = wire.tool("remove_panel", json!({"panel": "s"}));

    assert!(removed.is_error, "{removed:?}");
    assert_eq!(removed.code(), "delete_failed");
    let message = removed.body["error"]["message"].as_str().unwrap();
    assert!(message.contains("disk full"), "{message}");
    assert_eq!(rig.scratch.dirs().len(), 1);
    let status = wire.tool("panel_status", json!({"panel": "s"}));
    assert!(!status.is_error, "{status:?}");
    assert_ne!(status.body["state"], "removed");
    std::thread::sleep(Duration::from_millis(700));
    wait_tile(&rig, "main", &["s"]);

    assert!(!wire.tool("remove_panel", json!({"panel": "s"})).is_error);
    wait_tile(&rig, "main", &[]);
}

both_eras!(a_scratch_remove_whose_delete_fails_is_delete_failed_and_the_panel_and_tab_stay);

fn remove_panel_takes_the_id_out_of_the_layout(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    wire.tool("create_panel", markdown_args("p", "x"));
    wire.tool(
        "create_panel",
        json!({"id": "s", "renderer": "markdown", "content": "y", "lifetime": "scratch"}),
    );
    wait_tile(&rig, "main", &["p", "s"]);

    assert!(!wire.tool("remove_panel", json!({"panel": "p"})).is_error);
    wait_tile(&rig, "main", &["s"]);
    assert!(!wire.tool("remove_panel", json!({"panel": "s"})).is_error);
    wait_tile(&rig, "main", &[]);
}

both_eras!(remove_panel_takes_the_id_out_of_the_layout);

fn a_remove_conflict_keeps_the_tab(era: Era) {
    let (rig, racing) = PanelRig::racing_with(wire_options());
    let mut wire = wire_of(&rig, era);
    wire.tool("create_panel", markdown_args("p", "one"));
    wait_validated(&rig, "p");
    wait_tile(&rig, "main", &["p"]);
    settled_read_count(&rig.store, &rig.space, &file_path("p"), 1);

    racing.arm(
        &rig.space,
        &file_path("p"),
        Race::BeforeCompare,
        THEIRS_JSON.to_vec(),
    );
    let removed = wire.tool("remove_panel", json!({"panel": "p"}));
    assert_eq!(removed.code(), "remove_conflict");
    // Well past the layout's debounce: the tab is still there and nothing was written for it.
    std::thread::sleep(Duration::from_millis(700));

    assert_eq!(tile_panels(&rig, "main"), Some(vec!["p".to_string()]));
    assert_eq!(rig.write_count(LAYOUT_FILE), 1);
}

both_eras!(a_remove_conflict_keeps_the_tab);

// AC16

/// A layout with `main` holding `p1` and an empty `side` tile, written by someone else.
const TWO_TILES: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
    "a":{"type":"tile","id":"main","panels":["p1"],"active":"p1"},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;
const OVERLAPPING: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
    "a":{"type":"tile","id":"main","panels":["p1","p2"],"active":"p1"},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;

fn dropped_of(wire: &mut McpWire) -> Value {
    wire.tool("list_panels", json!({})).body["dropped"].clone()
}

fn list_panels_reports_dropped_until_the_next_mutation(era: Era) {
    let (rig, mut wire) = rig_and_wire_with(HOUR, era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TILES.as_bytes().to_vec());
    assert_eq!(dropped_of(&mut wire), Value::Null);
    let mut args = markdown_args("p9", "x");
    args["placement"] = json!("main");
    assert!(!wire.tool("create_panel", args).is_error);
    assert_eq!(dropped_of(&mut wire), Value::Null);

    // An outside edit to the placed tile's panels wins over the held placement.
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, OVERLAPPING.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || dropped_of(&mut wire) != Value::Null),
        "the dropped placement was never reported"
    );
    let dropped = dropped_of(&mut wire);
    assert_eq!(dropped["op_count"], 1);
    assert!(dropped["message"].as_str().unwrap().contains("dropped"));

    // A placement is an accepted change, but it doesn't clear the notice.
    assert!(
        !wire
            .tool("create_panel", markdown_args("p10", "x"))
            .is_error
    );
    assert_eq!(dropped_of(&mut wire)["op_count"], 1);

    // A client's change does.
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.space, 1);
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(2),
        space: rig.space.0.clone(),
        base_layout_revision: layout.layout.layout_revision,
        ops: vec![LayoutOp::SetActive {
            tile: "main".to_string(),
            panel: "p2".to_string(),
        }],
    }));
    loop {
        match client.recv() {
            DaemonMessage::Layout(reply) if reply.request == Some(RequestId(2)) => break,
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
    assert_eq!(dropped_of(&mut wire), Value::Null);
}

both_eras!(list_panels_reports_dropped_until_the_next_mutation);

fn list_panels_dropped_is_null_with_no_held_layout(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    let listed = wire.tool("list_panels", json!({}));
    assert!(!listed.is_error, "{listed:?}");
    assert_eq!(listed.body["dropped"], Value::Null);
}

both_eras!(list_panels_dropped_is_null_with_no_held_layout);

// AC20

fn a_255_byte_id_is_accepted_and_256_refused_with_nothing_written(era: Era) {
    for lifetime in ["persistent", "scratch"] {
        let (rig, mut wire) = rig_and_wire(era);
        let long = "a".repeat(256);
        let args = |id: &str| json!({"id": id, "renderer": "markdown", "content": "x", "lifetime": lifetime});
        let refused = wire.tool("create_panel", args(&long));
        assert_eq!(refused.code(), "invalid_id", "{lifetime}");
        assert_eq!(
            refused.body["error"]["message"],
            "the panel ID isn't valid: a panel ID can be at most 255 bytes"
        );
        assert_eq!(rig.write_count(&file_path(&long)), 0);
        assert_eq!(rig.write_count(&content_path(&long)), 0);
        assert!(rig.scratch.dirs().is_empty());

        let accepted = wire.tool("create_panel", args(&long[1..]));
        assert!(!accepted.is_error, "{lifetime}: {accepted:?}");
        assert_eq!(accepted.body["panel"].as_str().unwrap().len(), 255);
    }
}

both_eras!(a_255_byte_id_is_accepted_and_256_refused_with_nothing_written);

// AC21

fn a_title_update_while_panel_json_is_invalid_is_panel_file_invalid(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    wire.tool("create_panel", markdown_args("p", "one"));
    wait_validated(&rig, "p");

    rig.store
        .write_outside(&rig.space, &file_path("p"), b"{not json".to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || {
            matches!(rig.panels.status(&rig.space, "p"), Ok(view) if view.file_error.is_some())
        }),
        "the invalid panel.json was never seen"
    );

    let updated = wire.tool("update_panel", json!({"panel": "p", "title": "new"}));
    assert_eq!(updated.code(), "panel_file_invalid");
}

both_eras!(a_title_update_while_panel_json_is_invalid_is_panel_file_invalid);

// AC22

fn a_create_that_gives_way_answers_the_folders_panel_superseded(era: Era) {
    let (rig, racing) = PanelRig::racing_with(wire_options());
    let mut wire = wire_of(&rig, era);
    racing.arm(
        &rig.space,
        &file_path("x"),
        Race::BeforeCompare,
        THEIRS_JSON.to_vec(),
    );

    let created = wire.tool("create_panel", markdown_args("x", "ours"));

    assert!(!racing.armed(), "the create never read the file");
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["superseded"], true);
    assert_eq!(created.body["title"], "theirs");
    let status = wire.tool("panel_status", json!({"panel": "x"}));
    assert_eq!(status.body["title"], "theirs");
    assert_eq!(rig.write_count(&content_path("x")), 0);
}

both_eras!(a_create_that_gives_way_answers_the_folders_panel_superseded);

fn a_create_that_gives_way_to_a_folder_with_no_view_panel_answers_removed(era: Era) {
    let (rig, racing) = PanelRig::racing_with(wire_options());
    let mut wire = wire_of(&rig, era);
    racing.arm(
        &rig.space,
        &file_path("x"),
        Race::BeforeCompare,
        b"{not json".to_vec(),
    );

    let created = wire.tool("create_panel", markdown_args("x", "ours"));

    assert!(!racing.armed(), "the create never read the file");
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["state"], "removed");
    assert_eq!(created.body["superseded"], false);
    assert_eq!(rig.write_count(&content_path("x")), 0);
    assert_eq!(rig.bytes(&file_path("x")).unwrap(), b"{not json");
}

both_eras!(a_create_that_gives_way_to_a_folder_with_no_view_panel_answers_removed);

fn on_disk_a_create_that_gives_way_to_a_folder_with_no_view_panel_answers_removed(era: Era) {
    let (rig, racing) = PanelRig::racing_on_disk(wire_options());
    let mut wire = wire_of(&rig, era);
    racing.arm(
        &rig.space,
        &file_path("x"),
        Race::BeforeCompare,
        b"{not json".to_vec(),
    );

    let created = wire.tool("create_panel", markdown_args("x", "ours"));

    assert!(!racing.armed(), "the create never read the file");
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["state"], "removed");
    assert_eq!(created.body["superseded"], false);
    assert!(created.body["revision"].is_u64(), "{created:?}");
    let status = wire.tool("panel_status", json!({"panel": "x"}));
    assert_eq!(status.body["state"], "removed");
    assert_eq!(status.body["revision"], created.body["revision"]);
    let folder = Path::new(&rig.space.0).join(".workspace/panels/x");
    assert_eq!(fs::read(folder.join("panel.json")).unwrap(), b"{not json");
    let files: Vec<_> = fs::read_dir(&folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect();
    assert_eq!(
        files,
        ["panel.json"],
        "the create wrote into the outside folder"
    );
}

both_eras!(on_disk_a_create_that_gives_way_to_a_folder_with_no_view_panel_answers_removed);

fn panel_errors_reach_the_tools_as_their_own_codes(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let created = wire.tool("create_panel", markdown_args("taken", "one"));
    assert!(!created.is_error, "{created:?}");

    // IdTaken: a second create of the same ID, with no idempotency key.
    let again = wire.tool("create_panel", markdown_args("taken", "two"));
    assert_eq!(again.code(), "id_taken");

    // UnknownPanel: an update and a remove of a panel the space doesn't have.
    let missing = wire.tool("update_panel", json!({"panel": "nope", "content": "x"}));
    assert_eq!(missing.code(), "unknown_panel");
    let missing = wire.tool("remove_panel", json!({"panel": "nope"}));
    assert_eq!(missing.code(), "unknown_panel");

    // Removed: an update of a panel that was removed.
    wait_validated(&rig, "taken");
    let removed = wire.tool("remove_panel", json!({"panel": "taken"}));
    assert!(!removed.is_error, "{removed:?}");
    let gone = wire.tool("update_panel", json!({"panel": "taken", "content": "x"}));
    assert_eq!(gone.code(), "removed");

    // InvalidField: an update that changes nothing.
    let other = wire.tool("create_panel", markdown_args("other", "one"));
    assert!(!other.is_error, "{other:?}");
    let nothing = wire.tool("update_panel", json!({"panel": "other"}));
    assert_eq!(nothing.code(), "invalid_field");

    // Each refusal wrote nothing for the panel it named.
    assert_eq!(rig.write_count(&file_path("nope")), 0);
}

both_eras!(panel_errors_reach_the_tools_as_their_own_codes);

fn the_101st_panel_is_panel_limit(era: Era) {
    let (_rig, mut wire) = rig_and_wire(era);
    for n in 0..combined::core::MAX_PANELS {
        let made = wire.tool("create_panel", markdown_args(&format!("p{n}"), "x"));
        assert!(!made.is_error, "{n}: {made:?}");
    }
    let over = wire.tool("create_panel", markdown_args("one-too-many", "x"));
    assert_eq!(over.code(), "panel_limit");
}

both_eras!(the_101st_panel_is_panel_limit);

fn a_create_without_a_tile_is_refused(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let nowhere = json!({"renderer": "markdown", "content": "x", "placement": "nowhere"});
    for (tool, arguments, message) in [
        (
            "create_panel",
            json!({"renderer": "markdown", "content": "x"}),
            "placement is required: ask the user where to put the panel",
        ),
        (
            "show_diagram",
            json!({"source": "graph TD; A-->B"}),
            "placement is required: ask the user where to put the panel",
        ),
        (
            "create_panel",
            nowhere,
            "placement names no tile in this space (nowhere): ask the user",
        ),
    ] {
        let refused = wire.tool_exact(tool, arguments);
        assert_eq!(refused.code(), "invalid_field", "{:?}", refused.body);
        assert_eq!(refused.body["error"]["field"], "placement");
        let text = refused.body["error"]["message"].as_str().unwrap();
        assert!(text.starts_with(message), "{text}");
    }
    assert!(rig.list_ids().is_empty());
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);
}

both_eras!(a_create_without_a_tile_is_refused);

fn a_repeated_key_needs_no_placement(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let mut args = markdown_args("k", "x");
    args["idempotency_key"] = json!("K");
    assert!(!wire.tool("create_panel", args.clone()).is_error);
    wait_tile(&rig, "main", &["k"]);

    for placement in [None, Some("nowhere")] {
        let mut again = args.clone();
        if let Some(tile) = placement {
            again["placement"] = json!(tile);
        }
        let answered = wire.tool_exact("create_panel", again);
        assert!(!answered.is_error, "{:?}", answered.body);
        assert_eq!(answered.body["panel"], "k");
    }
    assert_eq!(rig.list_ids(), ["k"]);
    assert_eq!(rig.write_count(LAYOUT_FILE), 1);

    assert!(!wire.tool("remove_panel", json!({"panel": "k"})).is_error);
    let refused = wire.tool_exact("create_panel", args);
    assert_eq!(refused.code(), "invalid_field");
    assert_eq!(refused.body["error"]["field"], "placement");
}

both_eras!(a_repeated_key_needs_no_placement);

/// Two layout tabs: a tile beside two stacked ones, and one tile.
const TWO_TABS: &str = r#"{"version":2,"tabs":[
    {"id":"main","root":{"type":"split","dir":"h","ratio":0.6,
        "a":{"type":"tile","id":"main","panels":[".active-terminal"],"active":".active-terminal"},
        "b":{"type":"split","dir":"v","ratio":0.5,
            "a":{"type":"tile","id":"t-4f","panels":["p"],"active":"p"},
            "b":{"type":"tile","id":"t-9a","panels":[],"active":null}}}},
    {"id":"lt-77","name":"Review",
        "root":{"type":"tile","id":"t-c1","panels":[".pinned"],"active":".pinned"}}]}"#;

fn list_tiles_gives_each_tabs_tiles_in_reading_order(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TABS.as_bytes().to_vec());
    let mut args = markdown_args("p", "x");
    args["title"] = json!("Flow");
    args["placement"] = json!("t-4f");
    assert!(!wire.tool("create_panel", args).is_error);

    let listed = wire.tool("list_tiles", json!({}));

    assert!(!listed.is_error, "{:?}", listed.body);
    assert_eq!(listed.body["space"], wire.space.as_str());
    assert_eq!(
        listed.body["tabs"],
        json!([
            {"tab": "main", "position": 1, "name": null, "tiles": [
                {"tile": "main", "place": "left", "share": 60,
                    "shown": {"panel": ".active-terminal", "title": "the active terminal"}},
                {"tile": "t-4f", "place": "top right", "share": 20,
                    "shown": {"panel": "p", "title": "Flow"}},
                {"tile": "t-9a", "place": "bottom right", "share": 20, "shown": null},
            ]},
            {"tab": "lt-77", "position": 2, "name": "Review", "tiles": [
                {"tile": "t-c1", "place": "whole tab", "share": 100,
                    "shown": {"panel": ".pinned", "title": "a pinned terminal"}},
            ]},
        ])
    );
    assert_eq!(listed.body["truncated"], false);
    assert!(listed.body["note"]
        .as_str()
        .unwrap()
        .contains("which tab a user is looking at"));
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);
}

both_eras!(list_tiles_gives_each_tabs_tiles_in_reading_order);

fn list_tiles_names_the_tracker_and_the_web_pages(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let layout = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
        "a":{"type":"tile","id":"main","panels":[".active-terminal",".tracker"],"active":".tracker"},
        "b":{"type":"tile","id":"side","panels":[".web"],"active":".web"}}}"#;
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, layout.as_bytes().to_vec());

    let listed = wire.tool("list_tiles", json!({}));

    assert!(!listed.is_error, "{:?}", listed.body);
    let shown = |tile: usize| &listed.body["tabs"][0]["tiles"][tile]["shown"];
    assert_eq!(
        *shown(0),
        json!({"panel": ".tracker", "title": "the user's tracker"})
    );
    assert_eq!(
        *shown(1),
        json!({"panel": ".web", "title": "the space's web pages"})
    );
}

both_eras!(list_tiles_names_the_tracker_and_the_web_pages);

/// A two by two grid whose tree goes column by column, and a tab with a tile in its middle.
const GRIDS: &str = r#"{"version":2,"tabs":[
    {"id":"main","root":{"type":"split","dir":"h","ratio":0.5,
        "a":{"type":"split","dir":"v","ratio":0.5,
            "a":{"type":"tile","id":"nw","panels":[],"active":null},
            "b":{"type":"tile","id":"sw","panels":[],"active":null}},
        "b":{"type":"split","dir":"v","ratio":0.5,
            "a":{"type":"tile","id":"ne","panels":[],"active":null},
            "b":{"type":"tile","id":"se","panels":[],"active":null}}}},
    {"id":"lt-1","root":{"type":"split","dir":"h","ratio":0.25,
        "a":{"type":"tile","id":"l","panels":[],"active":null},
        "b":{"type":"split","dir":"h","ratio":0.5,
            "a":{"type":"split","dir":"v","ratio":0.25,
                "a":{"type":"tile","id":"t","panels":[],"active":null},
                "b":{"type":"split","dir":"v","ratio":0.5,
                    "a":{"type":"tile","id":"m","panels":[],"active":null},
                    "b":{"type":"tile","id":"b","panels":[],"active":null}}},
            "b":{"type":"tile","id":"r","panels":[],"active":null}}}}]}"#;

fn list_tiles_reads_a_grid_row_by_row(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, GRIDS.as_bytes().to_vec());
    let events =
        json!({"plugin": "combine@1/events", "params": {"topics": "agent/*"}, "placement": "m"});
    assert!(!wire.tool("create_panel", events).is_error);

    let listed = wire.tool("list_tiles", json!({}));

    assert!(!listed.is_error, "{:?}", listed.body);
    let places = |tab: usize| -> Vec<(String, String)> {
        let text = |value: &Value| value.as_str().unwrap().to_owned();
        listed.body["tabs"][tab]["tiles"]
            .as_array()
            .unwrap()
            .iter()
            .map(|tile| (text(&tile["tile"]), text(&tile["place"])))
            .collect()
    };
    let expect = |rows: &[(&str, &str)]| -> Vec<(String, String)> {
        rows.iter()
            .map(|(tile, place)| ((*tile).to_owned(), (*place).to_owned()))
            .collect()
    };
    assert_eq!(
        places(0),
        expect(&[
            ("nw", "top left"),
            ("ne", "top right"),
            ("sw", "bottom left"),
            ("se", "bottom right"),
        ])
    );
    assert_eq!(
        places(1),
        expect(&[
            ("l", "left"),
            ("t", "top center"),
            ("r", "right"),
            ("m", "center"),
            ("b", "bottom center"),
        ])
    );
    assert_eq!(
        listed.body["tabs"][1]["tiles"][3]["shown"]["title"],
        "combine@1/events"
    );
}

both_eras!(list_tiles_reads_a_grid_row_by_row);

/// A tab of three full-width rows and a tab of three equal columns.
const STRIPES: &str = r#"{"version":2,"tabs":[
    {"id":"main","root":{"type":"split","dir":"v","ratio":0.3333333333333333,
        "a":{"type":"tile","id":"r1","panels":[],"active":null},
        "b":{"type":"split","dir":"v","ratio":0.5,
            "a":{"type":"tile","id":"r2","panels":[],"active":null},
            "b":{"type":"tile","id":"r3","panels":[],"active":null}}}},
    {"id":"lt-1","root":{"type":"split","dir":"h","ratio":0.3333333333333333,
        "a":{"type":"tile","id":"c1","panels":[],"active":null},
        "b":{"type":"split","dir":"h","ratio":0.5,
            "a":{"type":"tile","id":"c2","panels":[],"active":null},
            "b":{"type":"tile","id":"c3","panels":[],"active":null}}}}]}"#;

fn list_tiles_names_rows_and_equal_columns(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, STRIPES.as_bytes().to_vec());

    let listed = wire.tool("list_tiles", json!({}));

    assert!(!listed.is_error, "{:?}", listed.body);
    let tile =
        |id: &str, place: &str| json!({"tile": id, "place": place, "share": 33, "shown": null});
    assert_eq!(
        listed.body["tabs"][0]["tiles"],
        json!([
            tile("r1", "top"),
            tile("r2", "middle"),
            tile("r3", "bottom")
        ])
    );
    assert_eq!(
        listed.body["tabs"][1]["tiles"],
        json!([
            tile("c1", "left"),
            tile("c2", "center"),
            tile("c3", "right")
        ])
    );
}

both_eras!(list_tiles_names_rows_and_equal_columns);

fn list_tiles_waits_for_the_first_layout_read(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TABS.as_bytes().to_vec());
    assert_eq!(rig.store.read_count(&rig.space, LAYOUT_FILE), 0);

    let listed = wire.tool("list_tiles", json!({}));

    assert!(!listed.is_error, "{:?}", listed.body);
    assert_eq!(listed.body["tabs"][1]["tab"], "lt-77");
}

both_eras!(list_tiles_waits_for_the_first_layout_read);

// #289: an agent never places silently, and only where its own space says.

fn a_plugin_create_without_a_tile_is_refused(era: Era) {
    let (rig, mut wire) = rig_and_wire(era);
    let events = json!({"plugin": "combine@1/events", "params": {"topics": "agent/*"}});
    let refused = wire.tool_exact("create_panel", events);
    assert_eq!(refused.code(), "invalid_field", "{:?}", refused.body);
    assert_eq!(refused.body["error"]["field"], "placement");
    assert!(rig.list_ids().is_empty());
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);
}

both_eras!(a_plugin_create_without_a_tile_is_refused);

fn placement_and_list_tiles_read_only_the_callers_space(era: Era) {
    let (rig, mut in_a) = rig_and_wire(era);
    let other = rig.dir.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    rig.spawn_terminal_in(&other);
    let other_space = combined::model::SpaceId(other.to_str().unwrap().to_owned());
    for (space, tile) in [(&rig.space, "of-a"), (&other_space, "of-b")] {
        let layout = json!({"version": 1,
            "root": {"type": "tile", "id": tile, "panels": [], "active": null}});
        rig.store
            .write_outside(space, LAYOUT_FILE, layout.to_string().into_bytes());
    }
    let caller = combine_protocol::McpCaller {
        cwd: Some(other_space.0.clone()),
        ..cwd_caller(&rig)
    };
    let mut in_b = McpWire::open(&rig, caller, era);
    in_b.wait_loaded();

    for (wire, own) in [(&mut in_a, "of-a"), (&mut in_b, "of-b")] {
        let listed = wire.tool("list_tiles", json!({}));
        assert_eq!(listed.body["space"], wire.space.as_str());
        assert_eq!(listed.body["tabs"][0]["tiles"][0]["tile"], own);
    }
    for (wire, own, foreign) in [(&mut in_a, "of-a", "of-b"), (&mut in_b, "of-b", "of-a")] {
        let mut args = markdown_args("p", "x");
        args["placement"] = json!(foreign);
        assert_eq!(
            wire.tool("create_panel", args.clone()).code(),
            "invalid_field"
        );
        args["placement"] = json!(own);
        assert!(!wire.tool("create_panel", args).is_error);
    }
}

both_eras!(placement_and_list_tiles_read_only_the_callers_space);

fn a_tile_a_client_just_closed_is_refused_before_the_layout_is_written(era: Era) {
    let (rig, mut wire) = rig_and_wire_with(HOUR, era);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, TWO_TABS.as_bytes().to_vec());
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.space, 1);
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(2),
        space: rig.space.0.clone(),
        base_layout_revision: layout.layout.layout_revision,
        ops: vec![LayoutOp::CloseTile {
            tile: "t-9a".to_string(),
        }],
    }));
    loop {
        match client.recv() {
            DaemonMessage::Layout(reply) if reply.request == Some(RequestId(2)) => break,
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
    let mut args = markdown_args("q", "x");
    args["placement"] = json!("t-9a");
    let refused = wire.tool("create_panel", args);
    assert_eq!(refused.code(), "invalid_field", "{:?}", refused.body);
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);
}

both_eras!(a_tile_a_client_just_closed_is_refused_before_the_layout_is_written);

/// The next `layout` answering `request` (`None` for a push), and every `panels` summary of
/// `panel` read on the way to it.
fn layout_and_creators(
    client: &mut WireClient,
    request: Option<u64>,
    panel: &str,
    creators: &mut Vec<Option<CreatedBy>>,
) -> Vec<wire::LayoutTab> {
    loop {
        match client.recv() {
            DaemonMessage::Layout(layout) if layout.request == request.map(RequestId) => {
                return layout.layout.tabs
            }
            DaemonMessage::Panels(panels) => creators.extend(
                panels
                    .panels
                    .into_iter()
                    .filter(|summary| summary.id == panel)
                    .map(|summary| summary.created_by),
            ),
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
}

/// The panels of each tab's only tile, by tab ID, in strip order.
fn tab_panels(tabs: &[wire::LayoutTab]) -> Vec<(&str, Vec<&str>)> {
    tabs.iter()
        .map(|tab| match &tab.root {
            wire::LayoutNode::Tile { panels, .. } => {
                (tab.id.as_str(), panels.iter().map(String::as_str).collect())
            }
            wire::LayoutNode::Split { .. } => panic!("not a tile"),
        })
        .collect()
}

// #289 across daemon, wire and MCP: two windows see one set of tabs, an agent places into a
// later tab it was told of, a panel moves between tabs, and all of it survives a restart.
fn two_windows_and_an_agent_share_the_tabs_across_a_restart(era: Era) {
    const FOLLOW: &str = ACTIVE_TERMINAL_TAB;
    let (mut rig, mut agent) = rig_and_wire(era);
    let mut first = rig.client();
    let mut second = rig.client();
    let (opened, _) = watch_panels(&mut first, &rig.space, 1);
    watch_panels(&mut second, &rig.space, 1);
    let mutate = |client: &mut WireClient, space: &str, base: u64, ops: Vec<LayoutOp>| {
        client.send(&ClientMessage::MutateLayout(MutateLayout {
            request: RequestId(2),
            space: space.to_string(),
            base_layout_revision: base,
            ops,
        }));
    };
    let add = |tab: &str, tile: &str, name: &str| {
        [
            LayoutOp::AddTab {
                new_tab: tab.to_string(),
                new_tile: tile.to_string(),
            },
            LayoutOp::RenameTab {
                tab: tab.to_string(),
                name: Some(name.to_string()),
            },
        ]
    };
    let mut ops = Vec::new();
    ops.extend(add("lt-1", "t-review", "Review"));
    ops.extend(add("lt-2", "t-logs", "Logs"));
    ops.push(LayoutOp::MoveTab {
        tab: "lt-2".to_string(),
        index: 0,
    });
    let space = rig.space.0.clone();
    mutate(&mut first, &space, opened.layout.layout_revision, ops);
    let mut none = Vec::new();
    let answered = layout_and_creators(&mut first, Some(2), "p", &mut none);
    let pushed = layout_and_creators(&mut second, None, "p", &mut none);
    assert_eq!(pushed, answered);
    assert_eq!(
        tab_panels(&pushed),
        [
            ("lt-2", vec![FOLLOW]),
            ("main", vec![FOLLOW]),
            ("lt-1", vec![FOLLOW]),
        ]
    );

    // The user answers "the Review tab"; the agent turns that into a tile with the listing.
    let listed = agent.tool("list_tiles", json!({}));
    let review = listed.body["tabs"]
        .as_array()
        .unwrap()
        .iter()
        .find(|tab| tab["name"] == "Review")
        .unwrap_or_else(|| panic!("{:?}", listed.body));
    assert_eq!(review["position"], 3);
    let tile = review["tiles"][0]["tile"].as_str().unwrap().to_string();
    let mut args = markdown_args("p", "x");
    args["placement"] = json!(tile);
    let created = agent.tool_exact("create_panel", args);
    assert!(!created.is_error, "{:?}", created.body);

    let expected = [
        ("lt-2", vec![FOLLOW]),
        ("main", vec![FOLLOW]),
        ("lt-1", vec![FOLLOW, "p"]),
    ];
    for client in [&mut first, &mut second] {
        let mut creators = Vec::new();
        let tabs = loop {
            let tabs = layout_and_creators(client, None, "p", &mut creators);
            if tab_panels(&tabs)[2].1.contains(&"p") {
                break tabs;
            }
        };
        assert_eq!(tab_panels(&tabs), expected);
        // The window marks a hidden tab only for a panel an agent made.
        while creators.is_empty() {
            if let DaemonMessage::Panels(panels) = client.recv() {
                creators.extend(
                    panels
                        .panels
                        .into_iter()
                        .filter(|summary| summary.id == "p")
                        .map(|summary| summary.created_by),
                );
            }
        }
        assert!(
            matches!(creators.last(), Some(Some(CreatedBy::Agent { .. }))),
            "{creators:?}"
        );
    }

    // The other window moves it to the unnamed tab.
    wait_tile(&rig, "t-review", &["p"]);
    second.send(&ClientMessage::WatchLayout(wire::WatchLayout {
        request: RequestId(3),
        space: space.clone(),
    }));
    let base = loop {
        match second.recv() {
            DaemonMessage::Layout(layout) if layout.request == Some(RequestId(3)) => {
                break layout.layout.layout_revision
            }
            _ => {}
        }
    };
    mutate(
        &mut second,
        &space,
        base,
        vec![LayoutOp::MovePanel {
            panel: "p".to_string(),
            from_tile: "t-review".to_string(),
            to_tile: "main".to_string(),
            index: 1,
        }],
    );
    let moved = layout_and_creators(&mut second, Some(2), "p", &mut none);
    let expected = [
        ("lt-2", vec![FOLLOW]),
        ("main", vec![FOLLOW, "p"]),
        ("lt-1", vec![FOLLOW]),
    ];
    assert_eq!(tab_panels(&moved), expected);
    loop {
        let tabs = layout_and_creators(&mut first, None, "p", &mut none);
        if tabs == moved {
            break;
        }
    }

    drop((agent, first, second));
    rig.restart();
    rig.wait_state("p", PanelState::Validated);
    let mut window = rig.client();
    let (after, _) = watch_panels(&mut window, &rig.space, 1);
    assert_eq!(after.layout.tabs, moved);
    assert_eq!(after.layout.error, None);
    let names: Vec<Option<&str>> = after
        .layout
        .tabs
        .iter()
        .map(|tab| tab.name.as_deref())
        .collect();
    assert_eq!(names, [Some("Logs"), None, Some("Review")]);
}

both_eras!(two_windows_and_an_agent_share_the_tabs_across_a_restart);

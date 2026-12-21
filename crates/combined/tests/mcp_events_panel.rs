#![cfg(feature = "test-support")]
//! The built-in Events panel through the running daemon and its MCP tools: created with
//! `plugin: "combine@1/events"`, needing no approval, keeping the last `keep` matching events as
//! `combine/log@1` lines, made again when an event arrives and on `refresh_panel`.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::time::{Duration, Instant};

use combined::testing::ANSWER_WAIT;
use plugin_support::World;
use serde_json::{json, Value};

impl World {
    /// `panel_status` of `id`, polled until `until` holds of it.
    fn status_until(&mut self, id: &str, until: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let status = self.mcp.tool("panel_status", json!({"panel": id}));
            if !status.is_error && until(&status.body) {
                return status.body;
            }
            assert!(
                Instant::now() < deadline,
                "panel {id} never matched: {}",
                status.body
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Creates an Events panel as an agent and returns its ID.
    fn events_panel(&mut self, params: Value) -> String {
        let made = self.mcp.tool(
            "create_panel",
            json!({"plugin": "combine@1/events", "params": params, "title": "Events"}),
        );
        assert!(!made.is_error, "{:?}", made.body);
        made.body["panel"].as_str().unwrap().to_owned()
    }

    /// The lines of the panel's current result, as the client reads them.
    fn lines(&mut self, id: &str, records: u64) -> Vec<Value> {
        let entry = self.entry_until(id, |panel| {
            panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|result| result.records == records)
        });
        let result_id = entry.plugin.unwrap().announcement.unwrap().result_id;
        let result = self.result(id, result_id).expect("the result");
        let text: Value = serde_json::from_str(result.result.as_str()).unwrap();
        assert_eq!(text["type"], "combine/log@1");
        text["records"].as_array().unwrap().clone()
    }

    fn emit(&mut self, topic: &str, payload: Value) {
        let emitted = self
            .mcp
            .tool("emit_event", json!({"topic": topic, "payload": payload}));
        assert!(!emitted.is_error, "{}", emitted.body);
    }
}

#[test]
fn create_panel_makes_an_events_panel_with_no_approval() {
    let mut world = World::start();
    world.watch();
    let id = world.events_panel(json!({"topics": "agent/build terminal.*"}));
    let status = world.status_until(&id, |body| body["run"]["last"].is_object());
    assert_eq!(status["plugin"]["ref"], "combine@1/events");
    assert_eq!(status["plugin"]["availability"], "built_in");
    for field in ["scope", "release", "hash"] {
        assert_eq!(status["plugin"][field], Value::Null, "{field}");
    }
    assert_eq!(status["trust"], Value::Null, "there is no manifest");
    assert_eq!(status["problem"], Value::Null);
    assert_ne!(status["state"], "untrusted");
    assert_eq!(status["state"], "validated");
    assert_eq!(status["run"]["policy"], "on_event");
    assert_eq!(
        status["run"]["on_event"],
        json!(["agent/build", "terminal.*"])
    );
    let params = status["params"].as_array().unwrap();
    let keep = params.iter().find(|param| param["name"] == "keep").unwrap();
    assert_eq!(
        (keep["value"].as_u64(), keep["from"].as_str()),
        (Some(50), Some("default"))
    );
    assert_eq!(world.engine.runs(), 0, "no loader runs");

    let refreshed = world.mcp.tool("refresh_panel", json!({"panel": id}));
    assert!(!refreshed.is_error, "{:?}", refreshed.body);
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn its_projection_holds_min_keep_matching_records() {
    let mut world = World::start();
    world.watch();
    for n in 1..=5 {
        world.emit("agent/build", json!({"n": n}));
    }
    world.emit("agent/other", json!({"n": 0}));
    let id = world.events_panel(json!({"topics": "agent/build", "keep": 3}));
    let lines = world.lines(&id, 3);
    assert_eq!(lines.len(), 3);
    for line in &lines {
        assert_eq!(line["source"], "agent/build");
        assert_eq!(line["level"], "info");
    }
    let seqs: Vec<&str> = lines
        .iter()
        .map(|line| line["at"].as_str().unwrap())
        .collect();
    let mut sorted = seqs.clone();
    sorted.sort();
    assert_eq!(seqs, sorted, "oldest first");

    let few = world.events_panel(json!({"topics": "agent/other", "keep": 200}));
    assert_eq!(world.lines(&few, 1).len(), 1, "fewer matches than keep");
    let none = world.events_panel(json!({"topics": "agent/nothing"}));
    assert!(world.lines(&none, 0).is_empty());
}

#[test]
fn a_matching_event_and_refresh_panel_reproject() {
    let mut world = World::start();
    world.watch();
    let id = world.events_panel(json!({"topics": "agent/build"}));
    world.lines(&id, 0);
    world.emit("agent/build", json!({"n": 1}));
    assert_eq!(world.lines(&id, 1).len(), 1);
    // A second agent event within the 2 s gap is dropped: the panel is stale until a refresh.
    world.emit("agent/build", json!({"n": 2}));
    let status = world.status_until(&id, |body| body["run"]["dropped"] == 1);
    assert_eq!(status["run"]["last_good"]["records"], 1);
    let refreshed = world.mcp.tool("refresh_panel", json!({"panel": id}));
    assert!(!refreshed.is_error, "{:?}", refreshed.body);
    assert_eq!(world.lines(&id, 2).len(), 2);
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn a_direct_automatic_refresh_neither_matches_an_event_nor_counts_a_drop() {
    use combine_protocol::{
        ClientMessage, DaemonMessage, PanelRefreshProvenance, PanelRefreshRequested,
        PanelRefreshRequestedOutcome, RequestId, RequestPanelRefresh,
    };

    let mut world = World::start();
    world.watch();
    let id = world.events_panel(json!({"topics": "agent/build"}));
    let published = world.entry_until(&id, |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_some())
    });
    let result_id = published.plugin.unwrap().announcement.unwrap().result_id;
    let before = world.status_until(&id, |body| body["run"]["last"].is_object());
    let request = RequestId(501);
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            request,
            space: world.space.0.clone(),
            panel: id.clone(),
            result_id: Some(result_id),
            revision: None,
            target_generation: None,
            provenance: PanelRefreshProvenance::Automatic,
        }));
    assert_eq!(
        world.next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelRefreshRequested(answer) if answer.request == request =>
                Some(answer.clone()),
            _ => None,
        }),
        Some(PanelRefreshRequested {
            request,
            space: world.space.0.clone(),
            panel: id.clone(),
            outcome: PanelRefreshRequestedOutcome::Ignored,
        })
    );
    let after = world.status_until(&id, |body| body["run"]["last"].is_object());
    assert_eq!(
        after["run"], before["run"],
        "the projection and its drop count did not change"
    );
    world.emit("agent/build", json!({"n": 1}));
    assert_eq!(
        world.lines(&id, 1).len(),
        1,
        "the next matching event still runs"
    );
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn create_panel_refuses_bad_topics_or_keep_with_invalid_field_params() {
    let mut world = World::start();
    world.watch();
    let too_many = (0..17)
        .map(|n| format!("agent/t{n}"))
        .collect::<Vec<_>>()
        .join(" ");
    let bad = [
        json!({"topics": "bogus.topic"}),
        json!({"topics": "agent/a  agent/b"}),
        json!({"topics": ""}),
        json!({"topics": too_many}),
        json!({"keep": 5}),
        json!({"topics": "agent/a", "keep": 0}),
        json!({"topics": "agent/a", "keep": 201}),
        json!({"topics": "agent/a", "keep": "5"}),
        json!({"topics": "agent/a", "limit": 5}),
    ];
    for params in bad {
        let refused = world.mcp.tool(
            "create_panel",
            json!({"plugin": "combine@1/events", "params": params}),
        );
        assert_eq!(
            refused.code(),
            "invalid_field",
            "{params}: {:?}",
            refused.body
        );
        assert_eq!(refused.body["error"]["field"], "params", "{params}");
    }
    let other = world
        .mcp
        .tool("create_panel", json!({"plugin": "combine@1/other"}));
    assert_eq!(other.code(), "invalid_field");
    assert_eq!(other.body["error"]["field"], "plugin");
    assert!(world.rig.list_ids().is_empty(), "nothing was created");
}

#[test]
fn the_events_panel_is_listed_under_panels_only() {
    let mut world = World::start();
    world.watch();
    let id = world.events_panel(json!({"topics": "agent/build terminal.created"}));
    world.status_until(&id, |body| body["run"]["last"].is_object());
    let listed = world.mcp.tool("list_event_topics", json!({}));
    assert!(!listed.is_error, "{}", listed.body);
    let topics = listed.body["topics"].as_array().unwrap();
    let entry = |name: &str| topics.iter().find(|topic| topic["topic"] == name).unwrap();
    for name in ["agent/build", "terminal.created"] {
        assert_eq!(entry(name)["listeners"]["panels"], json!([id]), "{name}");
        assert_eq!(entry(name)["listeners"]["loaders"], json!([]), "{name}");
    }
    assert_eq!(entry("terminal.finished")["listeners"]["panels"], json!([]));
}

const MARKER: &str = "zq7-marker-4471";

fn holds(dir: &std::path::Path) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            holds(&path)
        } else {
            std::fs::read(&path).is_ok_and(|bytes| {
                bytes
                    .windows(MARKER.len())
                    .any(|window| window == MARKER.as_bytes())
            })
        }
    })
}

#[test]
fn no_event_payload_reaches_disk_after_the_events_panel_projects() {
    let mut world = World::start();
    world.watch();
    world.emit("agent/build", json!({"note": MARKER}));
    let id = world.events_panel(json!({"topics": "agent/build"}));
    assert_eq!(world.lines(&id, 1).len(), 1);
    assert!(!holds(world.rig.dir.path()));
}

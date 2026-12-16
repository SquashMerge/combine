#![cfg(feature = "test-support")]
//! Panels whose loaders run on space events, through the running daemon and its MCP tools: the
//! ingest check `emit_event` runs, the scheduler's pull in the server loop, what a run is given
//! to read, and what `list_event_topics` and `panel_status` show of it all.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::TermId;
use combined::model::{AgentState, AgentStatus, Scope, SpaceId};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, FixedHostTrust, HeldLoaderEngine};
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire, ToolResult};
use panel_support::{PanelRig, PanelServerConfig, START_WALL_MS};
use serde_json::{json, Value};

const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"panels":{
 "build":{"title":"Build","produces":"combine/log@1","loader":"l.js","refresh":{"on_event":[
  {"topic":"agent/build","schema":{"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}}}]}},
 "terms":{"title":"Terms","produces":"combine/log@1","loader":"l.js","refresh":{"on_event":[
  {"topic":"terminal.*"}]}},
 "records":{"title":"Records","produces":"combine/log@1","loader":"l.js","refresh":{"on_event":[
  {"topic":"issue.*"},{"topic":"pull_request.refreshed"}]}},
 "plain":{"title":"Plain","produces":"combine/log@1","loader":"l.js"}}}"#;
const LOADER: &str = "export default function load(ctx) { return []; }";
const WAIT: Duration = Duration::from_secs(5);
const APP: &str = "combinetest";
const MARKER: &str = "zq7-marker-4471";

fn panel_json(plugin: &str) -> String {
    json!({"version": 1, "plugin": plugin, "title": "Events"}).to_string()
}

/// How long a test waits to be sure nothing happens.
fn quiet() {
    std::thread::sleep(Duration::from_millis(300));
}

struct World {
    rig: PanelRig,
    trust: Arc<FixedHostTrust>,
    engine: HeldLoaderEngine,
    wire: McpWire,
    terminal: TermId,
    space: SpaceId,
    era: Era,
}

impl World {
    fn start(era: Era) -> World {
        World::start_on(era, FakeConfig::default(), wire_options())
    }

    fn start_on(era: Era, backend: FakeConfig, options: ServeOptions) -> World {
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let engine = HeldLoaderEngine::new();
        let config = PanelServerConfig {
            options,
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..PanelServerConfig::default()
        };
        let rig = PanelRig::with_config_and_backend(config, backend);
        let terminal = rig.spawn_terminal();
        let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
        wire.wait_loaded();
        let space = rig.space.clone();
        World {
            rig,
            trust,
            engine,
            wire,
            terminal,
            space,
            era,
        }
    }

    fn panel(&self, id: &str, plugin: &str) {
        self.rig.store.write_outside(
            &self.space,
            &format!("panels/{id}/panel.json"),
            panel_json(plugin).into_bytes(),
        );
    }

    fn status(&mut self, id: &str, until: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + WAIT;
        loop {
            let status = self.wire.tool("panel_status", json!({"panel": id}));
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

    /// Makes the panel, approves its manifest as the user would, and waits for its initial
    /// load to be held, which is run `runs_before`.
    fn approved(&mut self, id: &str, plugin: &str, runs_before: usize) {
        self.panel(id, plugin);
        self.approve_pending(id, runs_before);
    }

    /// Approves the manifest of the panel just made, and waits for its initial load to be held.
    fn approve_pending(&mut self, id: &str, runs_before: usize) {
        let body = self.status(id, |body| body["trust"].is_object());
        let hash = body["trust"]["manifest_hash"].as_str().unwrap().to_owned();
        self.trust
            .approve(&hash, &self.space.0, id, Default::default());
        assert!(self.engine.wait_for_runs(runs_before + 1));
    }

    fn finish(&self, i: usize) {
        self.engine.finish(
            i,
            Ok(HeldLoaderEngine::returned("[]", START_WALL_MS + 1_000)),
        );
    }

    /// Finishes run `i` and waits for the panel to settle on its result.
    fn finish_and_settle(&mut self, i: usize, id: &str) {
        self.finish(i);
        self.status(id, |body| {
            body["run"]["running"] == false && body["run"]["last"].is_object()
        });
    }

    fn emit(&mut self, topic: &str, payload: Value) -> ToolResult {
        self.wire
            .tool("emit_event", json!({"topic": topic, "payload": payload}))
    }

    /// The topic and envelope of the event that started held run `i`.
    fn trigger(&self, i: usize) -> Option<(String, Value, u32)> {
        self.engine.run(i).request.events.trigger.map(|trigger| {
            let envelope: Value = serde_json::from_str(&trigger.envelope).unwrap();
            (trigger.topic, envelope, trigger.coalesced)
        })
    }
}

fn a_matching_agent_event_runs_the_loader_with_it_as_the_trigger(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.finish_and_settle(0, "p1");

    let emitted = world.emit("agent/build", json!({"n": 7}));
    assert!(!emitted.is_error, "{}", emitted.body);
    assert!(world.engine.wait_for_runs(2));

    let held = world.engine.run(1);
    assert!(held.scheduled);
    let events = held.request.events;
    assert_eq!(events.declared, ["agent/build"]);
    let (topic, envelope, coalesced) = world.trigger(1).expect("a trigger");
    assert_eq!(topic, "agent/build");
    assert_eq!(coalesced, 0);
    assert_eq!(envelope["topic"], "agent/build");
    assert_eq!(envelope["provenance"], "agent");
    assert_eq!(envelope["payload"], json!({"n": 7}));
    assert_eq!(envelope["seq"], emitted.body["cursor"]["seq"]);
    assert_eq!(events.recent.len(), 1);
    assert_eq!(events.recent[0].topic, "agent/build");
}

both_eras!(a_matching_agent_event_runs_the_loader_with_it_as_the_trigger);

fn a_non_matching_event_runs_nothing(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.finish_and_settle(0, "p1");

    let other = world.emit("agent/other", json!({"n": "anything"}));
    assert!(!other.is_error, "{}", other.body);
    quiet();
    assert_eq!(world.engine.runs(), 1);
    let status = world.status("p1", |_| true);
    assert_eq!(status["run"]["dropped"], 0);
}

both_eras!(a_non_matching_event_runs_nothing);

fn a_daemon_event_matching_a_prefix_trigger_runs_the_loader(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/terms", 0);
    world.finish_and_settle(0, "p1");

    world.rig.spawn_terminal();
    assert!(world.engine.wait_for_runs(2));
    let (topic, envelope, _) = world.trigger(1).expect("a trigger");
    assert_eq!(topic, "terminal.created");
    assert_eq!(envelope["provenance"], "backend");
    assert_eq!(world.engine.run(1).request.events.declared, ["terminal.*"]);
}

both_eras!(a_daemon_event_matching_a_prefix_trigger_runs_the_loader);

fn an_event_while_the_run_is_held_is_dropped_and_counted_in_coalesced_and_dropped(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);

    // The initial load is still held: the event is appended, and dropped for the panel.
    let before = world.status("p1", |_| true)["run"]["generation"].clone();
    let first = world.emit("agent/build", json!({"n": 1}));
    assert!(!first.is_error, "{}", first.body);
    let held = world.status("p1", |body| body["run"]["dropped"] == 1);
    assert_eq!(held["run"]["running"], true);
    assert_eq!(held["run"]["generation"], before);
    quiet();
    assert_eq!(world.engine.runs(), 1);

    world.finish_and_settle(0, "p1");
    let second = world.emit("agent/build", json!({"n": 2}));
    assert!(!second.is_error, "{}", second.body);
    assert!(world.engine.wait_for_runs(2));
    let (_, envelope, coalesced) = world.trigger(1).expect("a trigger");
    assert_eq!(coalesced, 1);
    assert_eq!(envelope["payload"], json!({"n": 2}));
    let running = world.status("p1", |body| body["run"]["running"] == true);
    assert_eq!(running["run"]["dropped"], 0);
}

both_eras!(an_event_while_the_run_is_held_is_dropped_and_counted_in_coalesced_and_dropped);

fn the_initial_load_has_no_trigger(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);

    let events = world.engine.run(0).request.events;
    assert_eq!(events.trigger, None);
    assert_eq!(events.declared, ["agent/build"]);
    assert!(events.recent.is_empty());

    world.finish_and_settle(0, "p1");
    let status = world.status("p1", |_| true);
    assert_eq!(status["run"]["last"]["event"], Value::Null);
}

both_eras!(the_initial_load_has_no_trigger);

fn a_payload_failing_a_trigger_schema_is_refused_naming_the_panel_and_enters_no_ring(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.finish_and_settle(0, "p1");

    let good = world.emit("agent/build", json!({"n": 1}));
    assert!(!good.is_error, "{}", good.body);
    let seq = good.body["cursor"]["seq"].as_u64().unwrap();
    assert!(world.engine.wait_for_runs(2));

    let bad = world.emit("agent/build", json!({"n": "x"}));
    assert!(bad.is_error);
    assert_eq!(bad.code(), "invalid_payload");
    let message = bad.body["error"]["message"].as_str().unwrap();
    assert!(message.contains(r#"panel "p1""#), "{message}");
    assert!(message.contains("agent/build"), "{message}");
    assert!(message.contains("/n"), "{message}");
    quiet();
    assert_eq!(world.engine.runs(), 2);

    // Nothing was appended: the next event takes the next seq, and nothing was counted.
    let next = world.emit("agent/build", json!({"n": 2}));
    assert!(!next.is_error, "{}", next.body);
    assert_eq!(next.body["cursor"]["seq"].as_u64().unwrap(), seq + 1);
    let status = world.status("p1", |body| body["run"]["dropped"] == 1);
    assert_eq!(status["run"]["dropped"], 1);

    // A topic no trigger names is not checked by the panel's schema.
    let elsewhere = world.emit("agent/other", json!({"n": "x"}));
    assert!(!elsewhere.is_error, "{}", elsewhere.body);
}

both_eras!(a_payload_failing_a_trigger_schema_is_refused_naming_the_panel_and_enters_no_ring);

fn two_events_give_two_runs_with_their_own_cursors(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/terms", 0);
    world.finish_and_settle(0, "p1");

    world.rig.spawn_terminal();
    assert!(world.engine.wait_for_runs(2));
    world.finish_and_settle(1, "p1");
    let first = world.status("p1", |_| true)["run"]["last"].clone();

    world.rig.spawn_terminal();
    assert!(world.engine.wait_for_runs(3));
    world.finish_and_settle(2, "p1");
    let second = world.status("p1", |_| true)["run"]["last"].clone();

    assert_eq!(first["event"]["epoch"], second["event"]["epoch"]);
    assert!(first["event"]["seq"].as_u64() < second["event"]["seq"].as_u64());
    assert!(first["recent_through"]["seq"].as_u64() < second["recent_through"]["seq"].as_u64());
    for last in [&first, &second] {
        assert!(last["event"]["seq"].as_u64() <= last["recent_through"]["seq"].as_u64());
    }
    let one = world.trigger(1).expect("a trigger").1;
    let two = world.trigger(2).expect("a trigger").1;
    assert_eq!(one["seq"], first["event"]["seq"]);
    assert_eq!(two["seq"], second["event"]["seq"]);
    assert_ne!(one["seq"], two["seq"]);
    let seen = world.engine.run(2).request.events;
    assert!(seen.recent.len() > world.engine.run(1).request.events.recent.len());
}

both_eras!(two_events_give_two_runs_with_their_own_cursors);

fn holds(dir: &Path, marker: &str) -> bool {
    let Ok(entries) = fs::read_dir(dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        if path.is_dir() {
            holds(&path, marker)
        } else {
            fs::read(&path).is_ok_and(|bytes| {
                bytes
                    .windows(marker.len())
                    .any(|window| window == marker.as_bytes())
            })
        }
    })
}

fn no_event_text_reaches_disk(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.finish_and_settle(0, "p1");

    let emitted = world.emit("agent/build", json!({"n": 1, "note": MARKER}));
    assert!(!emitted.is_error, "{}", emitted.body);
    assert!(world.engine.wait_for_runs(2));
    let (_, envelope, _) = world.trigger(1).expect("a trigger");
    assert_eq!(envelope["payload"]["note"], MARKER);
    world.finish_and_settle(1, "p1");

    // The data and config directories and the project folder all live under the rig's dir.
    assert!(!holds(world.rig.dir.path(), MARKER));
    for line in world.rig.audit.lines() {
        assert!(!line.contains(MARKER), "{line}");
    }
    let refused = world.emit("agent/build", json!({"n": MARKER}));
    assert_eq!(refused.code(), "invalid_payload");
    assert!(!holds(world.rig.dir.path(), MARKER));
    assert!(!refused.body.to_string().contains(MARKER));
    for line in world.rig.audit.lines() {
        assert!(!line.contains(MARKER), "{line}");
    }
}

both_eras!(no_event_text_reaches_disk);

fn list_event_topics_lists_panels_and_loaders_and_types_agent_topics_from_trigger_schemas(
    era: Era,
) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.approved("p2", "jira@1/terms", 1);
    world.approved("p3", "jira@1/records", 2);

    let listed = world
        .wire
        .tool("list_event_topics", json!({"typescript": true}));
    assert!(!listed.is_error, "{}", listed.body);
    let topics = listed.body["topics"].as_array().unwrap();
    let entry = |name: &str| topics.iter().find(|topic| topic["topic"] == name).unwrap();
    let build = entry("agent/build");
    assert_eq!(build["owner"], "agent");
    assert_eq!(build["listeners"]["panels"], json!(["p1"]));
    assert_eq!(build["listeners"]["loaders"], json!(["jira@1/build"]));
    let created = entry("terminal.created");
    assert_eq!(created["listeners"]["panels"], json!(["p2"]));
    assert_eq!(created["listeners"]["loaders"], json!(["jira@1/terms"]));
    assert_eq!(entry("agent.status")["listeners"]["panels"], json!([]));
    for topic in ["issue.refreshed", "pull_request.refreshed"] {
        let refreshed = entry(topic);
        assert_eq!(refreshed["listeners"]["panels"], json!(["p3"]));
        assert_eq!(refreshed["listeners"]["loaders"], json!(["jira@1/records"]));
        assert_eq!(refreshed["schema"]["properties"]["refs"]["maxItems"], 20);
    }

    let types = listed.body["types"].as_str().unwrap();
    assert!(
        types.contains(r#""agent/build": { "n": number; [key: string]: unknown };"#),
        "{types}"
    );
    assert!(types.ends_with(combined::core::CTX_TYPES));
}

both_eras!(list_event_topics_lists_panels_and_loaders_and_types_agent_topics_from_trigger_schemas);

fn list_event_topics_lists_a_prefix_subscriber_on_a_runnable_panels_topic_only(era: Era) {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let options = ServeOptions {
        extra_verified_apps: vec![APP.to_owned()],
        ..wire_options()
    };
    let mut world = World::start_on(era, backend, options);
    world.rig.control.set_agent(
        &world.terminal,
        Some(AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let mut agent = McpWire::open(
        &world.rig,
        terminal_caller(&world.rig, &world.terminal),
        era,
    );
    agent.wait_loaded();
    let subscribed = agent.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{}", subscribed.body);
    let terminal = subscribed.body["terminal"].clone();
    world.panel("p1", "jira@1/build");
    world.status("p1", |body| body["trust"].is_object());
    let listed = world.wire.tool("list_event_topics", json!({}));
    assert!(!listed.is_error, "{}", listed.body);
    let topics = listed.body["topics"].as_array().unwrap();
    assert!(
        topics.iter().all(|topic| topic["topic"] != "agent/build"),
        "an unapproved panel's topic is not listed: {}",
        listed.body
    );
    world.approve_pending("p1", 0);

    let listed = world.wire.tool("list_event_topics", json!({}));
    assert!(!listed.is_error, "{}", listed.body);
    let topics = listed.body["topics"].as_array().unwrap();
    let build = topics
        .iter()
        .find(|topic| topic["topic"] == "agent/build")
        .unwrap();
    assert_eq!(build["listeners"]["panels"], json!(["p1"]));
    assert_eq!(build["listeners"]["agents"], json!([terminal]), "{build}");
}

both_eras!(list_event_topics_lists_a_prefix_subscriber_on_a_runnable_panels_topic_only);

fn plugin_declarations_add_typed_rows_but_prefixes_never_register_names(era: Era) {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let options = ServeOptions {
        extra_verified_apps: vec![APP.to_owned()],
        ..wire_options()
    };
    let mut world = World::start_on(era, backend, options);
    world.trust.install(Scope::Host, &[("plugin.json", r#"{
        "version":1, "name":"listener", "release":"1.0.0",
        "panels":{"watch":{"title":"Listener","produces":"combine/log@1","loader":"l.js",
            "refresh":{"on_event":[{"topic":"plugin/publisher/*"},{"topic":"plugin/missing/exact"}]}}}
    }"#), ("l.js", LOADER)]);
    world.approved("watcher", "listener@1/watch", 0);
    world.finish_and_settle(0, "watcher");
    world.rig.control.set_agent(
        &world.terminal,
        Some(AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let mut subscriber = McpWire::open(
        &world.rig,
        terminal_caller(&world.rig, &world.terminal),
        Era::Legacy,
    );
    let subscribed = subscriber.tool(
        "subscribe_events",
        json!({"topics":["plugin/publisher/*","plugin/missing/*","agent/exact","agent/scope.*"]}),
    );
    assert!(!subscribed.is_error, "{subscribed:?}");
    let before = world.wire.tool("list_event_topics", json!({})).body;
    let topics = before["topics"].as_array().unwrap();
    assert_eq!(topics.len(), combined::core::BUILT_IN_TOPICS.len() + 1);
    assert_eq!(topics.last().unwrap()["topic"], "agent/exact");

    world.trust.install(Scope::Host, &[("plugin.json", r#"{
        "version":1, "name":"publisher", "release":"2.0.0",
        "panels":{"card":{"title":"Card","produces":"combine/log@1","loader":"l.js"}},
        "events":{
            "z-last":{"description":"Last topic","schema":{"type":"object"},"emitters":["agent"]},
            "a-first.near":{"description":"Similar topic","schema":{"type":"object"},"emitters":["agent"]},
            "a-first":{"description":"First topic","schema":{"type":"object","additionalProperties":false,
                "required":["id"],"properties":{"id":{"type":"integer"}}},"emitters":["agent","view","loader"]}
        }
    }"#)]);
    let mut body = Value::Null;
    assert!(combined::testing::wait_until(WAIT, || {
        let (result, _) = world
            .wire
            .tool_streaming("list_event_topics", json!({"typescript":true}));
        body = result.body;
        body["topics"].as_array().unwrap().len() == combined::core::BUILT_IN_TOPICS.len() + 4
    }));
    let tail = &body["topics"].as_array().unwrap()[combined::core::BUILT_IN_TOPICS.len()..];
    assert_eq!(
        tail.iter()
            .map(|row| row["topic"].as_str().unwrap())
            .collect::<Vec<_>>(),
        [
            "plugin/publisher/a-first",
            "plugin/publisher/a-first.near",
            "plugin/publisher/z-last",
            "agent/exact"
        ]
    );
    let first = &tail[0];
    assert_eq!(first["owner"], "publisher@2");
    assert_eq!(first["description"], "First topic");
    assert_eq!(
        first["schema"]["properties"]["id"],
        json!({"type":"integer"})
    );
    assert_eq!(first["to"], "space");
    assert_eq!(first["emitters"], json!(["loader", "view", "agent"]));
    assert_eq!(
        first["listeners"],
        json!({
            "panels":["watcher"], "loaders":["listener@1/watch"], "agents":[subscribed.body["terminal"]]
        })
    );
    let types = body["types"].as_str().unwrap();
    assert!(types.contains(r#""plugin/publisher/a-first": { "id": number };"#));
    assert!(types.contains(r#""plugin/publisher/a-first": Topics["plugin/publisher/a-first"];"#));
    assert!(!types.contains(r#""plugin/publisher/z-last": Topics["#));
    assert!(types.contains(r#"{ type: "loader"; panel: string }"#));
    assert!(types.contains(r#"{ type: "panel"; panel: string; connection: number }"#));

    // Replace the prefix subscription with exact names, one of which isn't declared.
    let exact = subscriber.tool(
        "subscribe_events",
        json!({"topics":["plugin/publisher/a-first","plugin/publisher/undeclared","agent/exact"]}),
    );
    assert!(!exact.is_error, "{exact:?}");
    let (listed, _) = world.wire.tool_streaming("list_event_topics", json!({}));
    let listed = listed.body;
    let topics = listed["topics"].as_array().unwrap();
    assert_eq!(topics.len(), combined::core::BUILT_IN_TOPICS.len() + 4);
    let tail = &topics[combined::core::BUILT_IN_TOPICS.len()..];
    assert_eq!(tail[0]["topic"], "plugin/publisher/a-first");
    assert_eq!(
        tail[0]["listeners"],
        json!({"panels":["watcher"],"loaders":["listener@1/watch"],"agents":[exact.body["terminal"]]})
    );
    assert_eq!(tail[1]["topic"], "plugin/publisher/a-first.near");
    assert_eq!(tail[1]["listeners"]["agents"], json!([]));
    assert_eq!(tail[2]["topic"], "plugin/publisher/z-last");
    assert_eq!(tail[2]["listeners"]["agents"], json!([]));
    assert_eq!(tail[3]["topic"], "agent/exact");
}

both_eras!(plugin_declarations_add_typed_rows_but_prefixes_never_register_names);

fn panel_status_shows_on_event_dropped_and_run_cursors(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.approved("p2", "jira@1/plain", 1);

    let waiting = world.status("p1", |_| true);
    assert_eq!(waiting["run"]["policy"], "on_event");
    assert_eq!(waiting["run"]["interval_secs"], Value::Null);
    assert_eq!(waiting["run"]["on_event"], json!(["agent/build"]));
    assert_eq!(waiting["run"]["dropped"], 0);
    let plain = world.status("p2", |_| true);
    assert_eq!(plain["run"]["on_event"], Value::Null);

    world.finish_and_settle(0, "p1");
    let emitted = world.emit("agent/build", json!({"n": 1}));
    assert!(!emitted.is_error, "{}", emitted.body);
    assert!(world.engine.wait_for_runs(3));
    world.finish_and_settle(2, "p1");
    let done = world.status("p1", |_| true);
    assert_eq!(done["run"]["last"]["event"], emitted.body["cursor"]);
    assert_eq!(done["run"]["last_good"]["event"], emitted.body["cursor"]);
    assert_eq!(
        done["run"]["last"]["recent_through"],
        emitted.body["cursor"]
    );
}

both_eras!(panel_status_shows_on_event_dropped_and_run_cursors);

fn a_restart_gives_a_new_epoch_and_triggers_still_fire(era: Era) {
    let mut world = World::start(era);
    world.approved("p1", "jira@1/build", 0);
    world.finish_and_settle(0, "p1");
    let before = world.emit("agent/build", json!({"n": 1}));
    assert!(!before.is_error, "{}", before.body);
    assert!(world.engine.wait_for_runs(2));
    world.finish_and_settle(1, "p1");

    world.rig.restart();
    world.wire = McpWire::open(&world.rig, cwd_caller(&world.rig), world.era);
    world.wire.wait_loaded();
    // The approval survives: the panel loads again, and its events come from a new ring.
    assert!(world.engine.wait_for_runs(3));
    assert_eq!(world.engine.run(2).request.events.trigger, None);
    world.finish_and_settle(2, "p1");

    let after = world.emit("agent/build", json!({"n": 2}));
    assert!(!after.is_error, "{}", after.body);
    assert_ne!(
        after.body["cursor"]["epoch"],
        before.body["cursor"]["epoch"]
    );
    assert!(world.engine.wait_for_runs(4));
    let (_, envelope, _) = world.trigger(3).expect("a trigger");
    assert_eq!(envelope["payload"], json!({"n": 2}));
    assert_eq!(envelope["seq"], after.body["cursor"]["seq"]);
}

both_eras!(a_restart_gives_a_new_epoch_and_triggers_still_fire);

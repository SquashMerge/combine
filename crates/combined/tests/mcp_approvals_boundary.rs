#![cfg(feature = "test-support")]
//! The agents' MCP tools cannot change host MCP approvals.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;
use std::sync::Arc;

use async_trait::async_trait;
use combine_protocol::{PanelState, TermId};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::fs::settings::FsSettingsWatch;
use combined::core::{SourceBroker, SourceParts};
use combined::model::{parse_host_settings, AgentState, AgentStatus, HostSettings};
use combined::ports::{
    CliSources, LoaderEngine, LoaderEngineError, LoaderRequest, LoaderRun, SettingsState,
    SettingsWatch, SourceCatalog,
};
use combined::rpc::ServeOptions;
use combined::testing::{
    wait_until, FakeConfig, FakeMonotonic, FakeSourceRunner, FakeWallClock, HeldLoaderEngine,
    ShortTempDir,
};
use mcp_era::{assert_era, Era};
use mcp_support::{terminal_caller, wire_options, McpWire};
use panel_support::{watch_panels, PanelRig, PanelServerConfig, ANSWER_WAIT, START_WALL_MS};
use serde_json::{json, Value};

const LOG_LOADER: &str = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text: ctx.params.text }]);
}"#;
const APP: &str = "combinetest";

struct LogEngine(Arc<SourceBroker>);

#[async_trait]
impl LoaderEngine for LogEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        assert_eq!(request.source, LOG_LOADER);
        let params: Value = serde_json::from_str(&request.params).unwrap();
        assert_eq!(params, json!({"text": "hello"}));
        Ok(HeldLoaderEngine::returned(
            r#"[{"at":"2023-11-14T22:00:00Z","text":"hello"}]"#,
            START_WALL_MS,
        ))
    }

    fn list_sources(&self) -> SourceCatalog {
        self.0.list_sources()
    }
}

fn fixture_settings() -> String {
    let mut settings = json!({"version": 1, "mcp": {"servers": [
        {"label": "ready", "transport": "stdio", "program": "/fixture/server", "cwd": "/fixture"},
        {"label": "waiting", "transport": "http", "url": "https://example.test/mcp"},
        {"label": "stale", "transport": "stdio", "program": "/fixture/new", "cwd": "/fixture"}
    ]}});
    let parsed = parse_host_settings(&settings.to_string()).unwrap();
    let ready = parsed.mcp().server("ready").unwrap();
    settings["mcp"]["approvals"] = json!({
        "ready": {"hash": ready.definition_hash, "tools": ["issues.read"]},
        "stale": {"hash": "0".repeat(64), "tools": ["old.tool"]}
    });
    serde_json::to_string_pretty(&settings).unwrap() + "\n"
}

struct Approvals<'a> {
    path: &'a Path,
    original: &'a [u8],
    parsed: HostSettings,
    watch: &'a FsSettingsWatch,
}

impl Approvals<'_> {
    fn unchanged(&self, after: &str) {
        let actual = fs::read(self.path).unwrap();
        assert_eq!(actual, self.original, "{after} changed settings bytes");
        assert!(
            !self.path.with_file_name(".settings.json.lock").exists(),
            "{after} created an approval lockfile"
        );
        let actual = parse_host_settings(std::str::from_utf8(&actual).unwrap()).unwrap();
        assert_eq!(actual.mcp(), self.parsed.mcp(), "after {after}");
        let watched = self.watch.current();
        assert_eq!(watched.state, SettingsState::Loaded, "after {after}");
        assert_eq!(watched.settings.mcp(), self.parsed.mcp(), "after {after}");
        let mcp = actual.mcp();
        let effective: Vec<_> = mcp
            .servers()
            .iter()
            .map(|server| (mcp.state(server).as_str(), mcp.effective_tools(server)))
            .collect();
        assert_eq!(
            effective,
            [
                ("approved", &["issues.read".to_owned()][..]),
                ("pending", &[]),
                ("changed", &[]),
            ],
            "after {after}"
        );
    }
}

fn events_generation(rig: &PanelRig, matches: impl Fn(u64) -> bool) -> u64 {
    let mut generation = None;
    assert!(
        wait_until(ANSWER_WAIT, || {
            generation = rig
                .panels
                .plugin_panels(&rig.space)
                .unwrap()
                .into_iter()
                .find(|status| status.panel == "events" && status.state == PanelState::Validated)
                .and_then(|status| status.run?.last_good)
                .filter(|last| last.records == Some(1) && matches(last.generation))
                .map(|last| last.generation);
            generation.is_some()
        }),
        "the Events panel did not project agent/build"
    );
    generation.unwrap()
}

fn assert_no_approval_routes(wire: &mut McpWire, approvals: &Approvals<'_>) {
    let args = json!({"label": "waiting", "tool": "issues.read"});
    for name in [
        "approve_mcp_server",
        "approve_mcp_tool",
        "revoke_mcp_server",
        "revoke_mcp_tool",
        "install_plugin",
        "update_plugin",
        "uninstall_plugin",
        "approve_source",
    ] {
        let refused = wire.call("tools/call", json!({"name": name, "arguments": args}));
        assert_eq!(refused["error"]["code"], -32602, "{refused}");
        assert_eq!(refused["error"]["message"], format!("Unknown tool: {name}"));
        approvals.unchanged(name);
    }
    for method in [
        "mcp/approve",
        "mcp/approve-tool",
        "mcp/revoke",
        "mcp/revoke-tool",
    ] {
        let refused = wire.call(method, args.clone());
        assert_eq!(refused["error"]["code"], -32601, "{refused}");
        assert_eq!(
            refused["error"]["message"],
            format!("Method not found: {method}")
        );
        approvals.unchanged(method);
    }
}

fn exercise_registry(
    era: Era,
    wire: &mut McpWire,
    rig: &PanelRig,
    terminal: &TermId,
    approvals: &Approvals<'_>,
) {
    let registry = wire.call("tools/list", json!({}));
    assert_era(era, &registry);
    let tools = registry["result"]["tools"].as_array().unwrap();
    let names: BTreeSet<_> = tools
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(tools.len(), 25, "live registry: {names:?}");
    approvals.unchanged("tools/list");
    wire.wait_kinds_loaded();
    approvals.unchanged("list_kinds poll");

    let mut covered = BTreeSet::new();
    let mut call = |name: &'static str, args| {
        let reply = wire.tool(name, args);
        assert!(!reply.is_error, "{name}: {}", reply.body);
        approvals.unchanged(name);
        covered.insert(name);
        reply.body
    };

    let listed = call("list_sources", json!({}));
    assert_source_rows(&listed);

    let created = call(
        "create_panel",
        json!({"id": "p", "renderer": "markdown", "content": "one"}),
    );
    assert_eq!(created["panel"], "p");
    assert_eq!(created["renderer"], "markdown");
    assert_eq!(rig.get("p").unwrap().1, "one");

    let updated = call("update_panel", json!({"panel": "p", "content": "two"}));
    assert_eq!(updated["panel"], "p");
    assert!(updated["revision"].as_u64().unwrap() > created["revision"].as_u64().unwrap());
    assert_eq!(rig.get("p").unwrap().1, "two");

    let shown = call(
        "show_diagram",
        json!({"id": "d1", "source": "graph TD; A-->B"}),
    );
    assert_eq!(shown["panel"], "d1");
    assert_eq!(shown["renderer"], "mermaid");
    assert_eq!(shown["lifetime"], "scratch");
    assert_eq!(
        rig.wait_state("d1", PanelState::Validated).1,
        "graph TD; A-->B"
    );
    assert_eq!(rig.check.calls(), ["graph TD; A-->B"]);

    let status = call("panel_status", json!({"panel": "p"}));
    assert_eq!(status["panel"], "p");
    assert_eq!(status["revision"], updated["revision"]);
    assert_eq!(status["state"], "validated");
    assert_eq!(status["render_status"], json!([]));

    let listed = call("list_panels", json!({}));
    assert_eq!(listed["space"], rig.space.0);
    assert_eq!(listed["count"], 2);
    assert_eq!(listed["panels"][0]["panel"], "d1");
    assert_eq!(listed["panels"][1]["panel"], "p");

    let removed = call("remove_panel", json!({"panel": "p"}));
    assert_eq!(removed["panel"], "p");
    assert_eq!(removed["state"], "removed");
    assert!(rig.bytes("panels/p/panel.json").is_none());

    let emitted = call("emit_event", json!({"topic": "agent/build", "payload": {}}));
    let bus = rig.events(&rig.space, None);
    let event = bus
        .events
        .iter()
        .find(|event| event.topic == "agent/build")
        .unwrap();
    assert_eq!(emitted["space"], rig.space.0);
    assert_eq!(
        emitted["cursor"],
        json!({"epoch": bus.epoch.unwrap(), "seq": event.seq})
    );
    assert_eq!(event.payload, "{}");

    let events = call(
        "create_panel",
        json!({"id": "events", "plugin": "combine@1/events", "params": {"topics": "agent/build"}}),
    );
    assert_eq!(events["panel"], "events");
    assert_eq!(events["plugin"]["ref"], "combine@1/events");
    let before = events_generation(rig, |_| true);

    let topics = call("list_event_topics", json!({}));
    assert_eq!(topics["space"], rig.space.0);
    let build = topics["topics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|topic| topic["topic"] == "agent/build")
        .unwrap();
    assert_eq!(build["listeners"]["panels"], json!(["events"]));

    let run = call(
        "run_loader",
        json!({"source": LOG_LOADER, "type": "combine/log@1", "params": {"text": "hello"}}),
    );
    assert_eq!(run["outcome"], "ok");
    assert_eq!(run["type"], "combine/log@1");
    assert_eq!(
        run["records"],
        json!([{"at": "2023-11-14T22:00:00Z", "text": "hello"}])
    );

    let subscribed = call("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(subscribed["space"], rig.space.0);
    assert_eq!(subscribed["terminal"], terminal.0);
    assert_eq!(subscribed["topics"], json!(["agent/*"]));
    let ended = call("unsubscribe_events", json!({}));
    assert_eq!(ended, json!({"ended": true}));

    let refreshed = call("refresh_panel", json!({"panel": "events"}));
    let generation = refreshed["generation"].as_u64().unwrap();
    assert!(generation > before);
    assert_eq!(
        refreshed,
        json!({"panel": "events", "revision": events["revision"], "generation": generation})
    );
    events_generation(rig, |current| current == generation);

    let kinds = call("list_kinds", json!({}));
    assert_eq!(kinds["space"], rig.space.0);
    assert_eq!(kinds["truncated"], false);
    let listed = kinds["kinds"].as_array().unwrap();
    for entry in &listed[..6] {
        assert_eq!(entry["availability"], "built_in", "{entry}");
        assert_eq!(entry["plugin"], "combine", "{entry}");
    }
    let issue_list = listed
        .iter()
        .find(|entry| entry["kind"] == "combine@1/issue-list")
        .expect("combine@1/issue-list is listed");
    let kind = call("get_kind", json!({"kind": "combine@1/issue-list"}));
    assert_eq!(kind["kind"], "combine@1/issue-list");
    assert_eq!(kind["plugin"], "combine");
    assert_eq!(kind["major"], 1);
    assert_eq!(kind["record_type"], "combine/issue@1");
    assert_eq!(kind["selection"]["sets"], "selected_issue");
    assert!(kind["definition"].is_object());
    assert_eq!(kind["kind_hash"], issue_list["kind_hash"]);

    let added = call(
        "tracker_add",
        json!({"title": "Review it", "status": "todo"}),
    );
    let item = &added["item"]["id"];
    call("tracker_update", json!({"item": item, "status": "blocked"}));
    let items = call("tracker_list", json!({}));
    assert_eq!(items["items"][0]["status"], "blocked");
    call("tracker_remove", json!({"item": item}));

    call("list_tiles", json!({}));
    let shown = call(
        "show_file",
        json!({"path": "docs/plan.md", "placement": "main"}),
    );
    assert_eq!(shown["file"]["path"], "docs/plan.md");
    // No request was made on the panel, so there is nothing to answer.
    let answered = wire.tool(
        "respond",
        json!({"panel": "d1", "requests": [1], "phase": "done"}),
    );
    assert_eq!(answered.code(), "unknown_request");
    approvals.unchanged("respond");
    covered.insert("respond");
    // `p` is no web page. Asking for one approves nothing either way.
    for (name, arguments) in [
        ("page_check", json!({"panel": "p"})),
        ("page_read", json!({"panel": "p", "target": "shown"})),
        (
            "page_act",
            json!({"panel": "p", "target": "shown", "steps": [{"do": "key", "key": "Enter"}]}),
        ),
    ] {
        assert_eq!(wire.tool(name, arguments).code(), "invalid_arguments");
        approvals.unchanged(name);
        covered.insert(name);
    }

    assert_eq!(covered, names);
    assert_no_approval_routes(wire, approvals);
}

fn assert_source_rows(listed: &Value) {
    assert_eq!(
        listed["sources"],
        json!([
            {"label": "ready", "kind": "mcp", "state": "approved", "transport": "stdio", "tools": ["issues.read"]},
            {"label": "waiting", "kind": "mcp", "state": "pending", "transport": "http", "tools": []},
            {"label": "stale", "kind": "mcp", "state": "changed", "transport": "stdio", "tools": []}
        ])
    );
}

fn tools_cannot_change_mcp_approvals(era: Era) {
    let scratch = ShortTempDir::new();
    let path = scratch.path().join("settings.json");
    let original = fixture_settings();
    fs::write(&path, &original).unwrap();
    let watch = Arc::new(FsSettingsWatch::start(path.clone()));
    let approvals = Approvals {
        path: &path,
        original: original.as_bytes(),
        parsed: parse_host_settings(&original).unwrap(),
        watch: &watch,
    };
    let runner = Arc::new(FakeSourceRunner::new());
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: watch.clone(),
        runner: runner.clone(),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(FakeMonotonic::new(0)),
        wall: Arc::new(FakeWallClock::new(START_WALL_MS)),
    }));
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let rig = PanelRig::with_config_and_backend(
        PanelServerConfig {
            options: ServeOptions {
                extra_verified_apps: vec![APP.to_owned()],
                ..wire_options()
            },
            settings: Some(watch.clone()),
            sources: Some(sources.clone()),
            loader_engine: Some(Arc::new(LogEngine(sources))),
            ..PanelServerConfig::default()
        },
        backend,
    );
    let terminal = rig.spawn_terminal();
    rig.control.set_agent(
        &terminal,
        Some(AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let mut wire = McpWire::open(&rig, terminal_caller(&rig, &terminal), era);
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the caller's space never loaded"
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    exercise_registry(era, &mut wire, &rig, &terminal, &approvals);
    assert_eq!(runner.starts(), 0);
}

both_eras!(tools_cannot_change_mcp_approvals);

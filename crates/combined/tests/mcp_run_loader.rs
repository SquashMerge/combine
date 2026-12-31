#![cfg(feature = "test-support")]
//! `run_loader` over a real MCP channel and the real loader engine: a run's reply, no panel made,
//! a run stopped at its time cap followed by a good one, the `ctx` error and the audit line.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use combined::adapters::sources::McpBroker;
use combined::core::{check_plugin, SourceBroker, SourceParts};
use combined::model::{parse_host_settings, parse_plugin_manifest, Scope, SpaceId};
use combined::ports::{
    ApprovedMcp, CliAnswer, CliCall, CliSources, LoaderEngine, LoaderEngineError, LoaderRequest,
    LoaderRun, McpAccess, McpExecution, McpFailure, McpResult, McpRunner, McpSources, McpTool,
    RunFence, SourceCatalog,
};
use combined::testing::{
    FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedHostTrust, FixedSettings,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{PanelRig, PanelServerConfig};
use serde_json::{json, Value};

const LOG_LOADER: &str = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text: ctx.params.text }]);
}"#;

fn rig_and_wire(loader: LoaderLimits, era: Era) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        loader,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();
    (rig, wire)
}

fn log_arguments(source: &str) -> Value {
    json!({"source": source, "type": "combine/log@1", "params": {"text": "hello"}})
}

fn run_loader_runs_a_real_loader_and_makes_no_panel(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let before = wire.tool("list_panels", json!({}));
    let run = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok");
    assert_eq!(run.body["type"], "combine/log@1");
    assert_eq!(run.body["counts"], json!({"records": 1, "errors": 0}));
    assert_eq!(run.body["as_of"], "2023-11-14T22:13:20.000Z");
    assert_eq!(
        run.body["records"],
        json!([{"at": "2023-11-14T22:00:00Z", "text": "hello"}])
    );
    assert_eq!(run.body["trace"], json!({"entries": [], "dropped": 0}));
    let after = wire.tool("list_panels", json!({}));
    assert_eq!(before.body, after.body);
    assert!(rig.list_ids().is_empty());
}

both_eras!(run_loader_runs_a_real_loader_and_makes_no_panel);

fn a_loader_over_its_time_cap_fails_and_the_next_runs(era: Era) {
    let (_rig, mut wire) = rig_and_wire(
        LoaderLimits {
            time_limit: Duration::from_millis(300),
            ..LoaderLimits::default()
        },
        era,
    );
    let spin = "export default async function load(ctx) { for (;;) {} }";
    let stopped = wire.tool("run_loader", log_arguments(spin));
    assert!(!stopped.is_error, "{:?}", stopped.body);
    assert_eq!(stopped.body["outcome"], "failed");
    assert_eq!(stopped.body["error"]["code"], "time_limit");
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(a_loader_over_its_time_cap_fails_and_the_next_runs);

/// A `CliSources` whose calls block until something is sent or the sender is gone.
struct Held(Mutex<std::sync::mpsc::Receiver<()>>);

impl CliSources for Held {
    fn run(&self, _: CliCall) -> CliAnswer {
        let _ = self.0.lock().unwrap().recv();
        CliAnswer::denied()
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

fn a_long_time_limit_is_for_one_run_at_a_time(era: Era) {
    use futures::FutureExt;

    let (release, held) = std::sync::mpsc::channel();
    let engine = Arc::new(QuickJsLoaderEngine::start_with_sources(
        LoaderLimits {
            time_limit: Duration::from_millis(300),
            ..LoaderLimits::default()
        },
        Arc::new(FakeWallClock::new(1_700_000_000_000)),
        Arc::new(Held(Mutex::new(held))),
    ));
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        loader_engine: Some(engine.clone()),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();

    // A panel's run holds the long place, in a source's call.
    let request = LoaderRequest {
        checkout: None,
        page: None,
        source: r#"export default async function load(ctx) {
            try { await ctx.cli.run("held"); } catch (e) {} return []; }"#
            .to_owned(),
        params: "{}".to_owned(),
        selection: None,
        allowed_cli: None,
        mcp_access: McpAccess::Denied,
        events: Default::default(),
        stream_mode: combined::ports::StreamMode::Off,
        time_limit_secs: 30,
        record_schema: None,
    };
    let mut panels = Box::pin(engine.run_scheduled(
        SpaceId("/work".to_owned()),
        request.into(),
        RunFence::new(),
    ));
    assert!((&mut panels).now_or_never().is_none());

    let with_limit = |secs: u64, source: &str| {
        let mut arguments = log_arguments(source);
        arguments["time_limit_secs"] = json!(secs);
        arguments
    };
    let refused = wire.tool("run_loader", with_limit(11, LOG_LOADER));
    assert!(refused.is_error);
    assert_eq!(refused.body["error"]["code"], "busy");
    assert_eq!(
        refused.body["error"]["message"],
        "the loader engine is busy: a host makes one run with a time limit over 10 s at a time, and one hasn't ended; try again later"
    );
    let normal = wire.tool("run_loader", with_limit(10, LOG_LOADER));
    assert_eq!(normal.body["outcome"], "ok", "{:?}", normal.body);

    drop(release);
    assert!(futures::executor::block_on(panels).is_ok());
    // It gets more than the 300 ms of the others here.
    let slow = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  const start = Date.now();
  while (Date.now() - start < 600) {}
  return ok("combine/log@1", []);
}"#;
    let long = wire.tool("run_loader", with_limit(11, slow));
    assert_eq!(long.body["outcome"], "ok", "{:?}", long.body);
}

both_eras!(a_long_time_limit_is_for_one_run_at_a_time);

fn ctx_cli_with_an_empty_allowlist_is_not_approved(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) { return ctx.cli.run("git"); }"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    assert_eq!(run.body["error"]["code"], "not_approved");
    assert_eq!(
        run.body["trace"],
        json!({"entries": [{"kind": "cli", "label": "not approved", "outcome": "denied"}], "dropped": 0})
    );
}

both_eras!(ctx_cli_with_an_empty_allowlist_is_not_approved);

#[derive(Default)]
struct CountedMcp(AtomicUsize);

#[async_trait::async_trait]
impl McpRunner for CountedMcp {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        Ok(())
    }

    async fn execute(&self, _: McpExecution) -> Result<McpResult, McpFailure> {
        self.0.fetch_add(1, Ordering::SeqCst);
        McpResult::new(json!({"content":[],"structuredContent":null}))
    }

    async fn retire(&self, _: &str, _: &str) {}
    async fn shutdown(&self) {}
}

#[derive(Debug, PartialEq, Eq)]
enum InboundRun {
    Load(McpAccess),
    Sample(McpAccess),
}

struct ObserveInbound {
    engine: QuickJsLoaderEngine,
    requests: Mutex<Vec<InboundRun>>,
}

#[async_trait::async_trait]
impl LoaderEngine for ObserveInbound {
    async fn run(&self, _: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        panic!("standalone load should carry its space")
    }

    async fn run_in(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.requests
            .lock()
            .unwrap()
            .push(InboundRun::Load(request.mcp_access.clone()));
        self.engine.run_in(space, request).await
    }

    async fn run_loader_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.requests
            .lock()
            .unwrap()
            .push(InboundRun::Sample(request.mcp_access.clone()));
        self.engine.run_loader_lines(request, lines).await
    }
}

struct McpDeniedRig {
    rig: PanelRig,
    wire: McpWire,
    transport: Arc<CountedMcp>,
    engine: Arc<ObserveInbound>,
    _runtime: tokio::runtime::Runtime,
}

fn rig_with_approved_tool(era: Era) -> McpDeniedRig {
    let mut text = json!({"version":1,"mcp":{"servers":[{
        "label":"tracker","transport":"stdio","program":"/fixture/no-process","cwd":"/work"
    }]}});
    let parsed = parse_host_settings(&text.to_string()).unwrap();
    text["mcp"]["approvals"]["tracker"] =
        json!({"hash":parsed.mcp().servers()[0].definition_hash,"tools":["Issue.Read"]});
    let transport = Arc::new(CountedMcp::default());
    let wall = Arc::new(FakeWallClock::new(1_700_000_000_000));
    let broker = Arc::new(SourceBroker::new(SourceParts {
        settings: Arc::new(FixedSettings::loaded(&text.to_string())),
        runner: Arc::new(FakeSourceRunner::new()),
        mcp_runner: transport.clone(),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(FakeMonotonic::new(0)),
        wall: wall.clone(),
    }));
    let mcp = Arc::new(McpBroker::new(&broker));
    assert!(mcp
        .approve(&McpTool::new("tracker", "Issue.Read").unwrap())
        .is_ok());
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .unwrap();
    let engine = Arc::new(ObserveInbound {
        engine: QuickJsLoaderEngine::start_with_mcp(
            EngineShape::loaders(),
            wall,
            broker,
            mcp,
            runtime.handle().clone(),
        ),
        requests: Mutex::default(),
    });
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(Scope::Host, &[
        ("plugin.json", r#"{"version":1,"name":"tracker","release":"1.0.0","capabilities":{"mcp":["tracker/Issue.Read"]},"panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"loader.js"}}}"#),
        ("loader.js", LOG_LOADER),
    ]);
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        loader_engine: Some(engine.clone()),
        host_trust: Some(trust),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();
    McpDeniedRig {
        rig,
        wire,
        transport,
        engine,
        _runtime: runtime,
    }
}

fn denied_trace() -> Value {
    json!({"entries":[{"kind":"mcp","label":"not approved","outcome":"denied"}],"dropped":0})
}

fn run_loader_load_denies_mcp_with_and_without_attribution(era: Era) {
    let mut world = rig_with_approved_tool(era);
    let source = r#"export default async function load(ctx) {
        return await ctx.mcp.call("tracker", "Issue.Read", {key: "INBOUND_CALL_ARG"});
    }"#;
    for attribution in [Some("tracker"), None] {
        let mut arguments = log_arguments(source);
        if let Some(plugin) = attribution {
            arguments["plugin"] = json!(plugin);
        }
        let run = world.wire.tool("run_loader", arguments);
        assert!(!run.is_error, "{:?}", run.body);
        assert_eq!(run.body["outcome"], "failed");
        assert_eq!(run.body["error"]["code"], "not_approved");
        assert_eq!(run.body["error"]["message"], "MCP tool is not approved");
        assert_eq!(run.body["trace"], denied_trace());
        assert!(!run.body.to_string().contains("INBOUND_CALL_ARG"));
    }
    assert_eq!(
        *world.engine.requests.lock().unwrap(),
        [
            InboundRun::Load(McpAccess::Denied),
            InboundRun::Load(McpAccess::Denied)
        ]
    );
    assert_eq!(world.transport.0.load(Ordering::SeqCst), 0);
    assert!(world.rig.list_ids().is_empty());
}

both_eras!(run_loader_load_denies_mcp_with_and_without_attribution);

fn run_loader_sample_lines_denies_mcp_before_transport(era: Era) {
    let mut world = rig_with_approved_tool(era);
    let source = r#"export default function load() { throw new Error("load ran"); }
        export async function onLines(ctx, lines) {
            try { await ctx.mcp.call("tracker", "Issue.Read", {}); }
            catch (e) { return [{at: lines[0].at, text: `${lines[0].text}: ${e.code}: ${e.message}`}]; }
            throw new Error("MCP call unexpectedly allowed");
        }"#;
    let run = world
        .wire
        .tool("run_loader", lines_arguments(source, json!(["sample"])));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok");
    assert_eq!(
        run.body["records"][0]["text"],
        "sample: not_approved: MCP tool is not approved"
    );
    assert_eq!(run.body["trace"], denied_trace());
    assert_eq!(
        *world.engine.requests.lock().unwrap(),
        [InboundRun::Sample(McpAccess::Denied)]
    );
    assert_eq!(world.transport.0.load(Ordering::SeqCst), 0);
    assert!(world.rig.list_ids().is_empty());
}

both_eras!(run_loader_sample_lines_denies_mcp_before_transport);

fn the_audit_line_is_written_without_the_source(era: Era) {
    const MARKER: &str = "SECRET-MARKER-154";
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = format!("// {MARKER}\n{LOG_LOADER}");
    let arguments = json!({"source": source, "type": "combine/log@1", "params": {"text": MARKER}});
    let run = wire.tool("run_loader", arguments);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    let lines = rig.audit.lines();
    assert_eq!(
        lines,
        [format!(
            "mcp run_loader space={:?} slot=null type=\"combine/log@1\" outcome=ok records=1 errors=0",
            rig.space.0
        )]
    );
    assert!(lines.iter().all(|line| !line.contains(MARKER)), "{lines:?}");
}

both_eras!(the_audit_line_is_written_without_the_source);

fn a_loader_may_name_its_next_run(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = |retry: &str| {
        format!(
            r#"import {{ ok }} from "@combine/loader";
export default () => ok("combine/log@1", [{{ at: "2023-11-14T22:00:00Z", text: "x" }}], {{ retry_in: {retry} }});"#
        )
    };
    let run = wire.tool("run_loader", log_arguments(&source("60")));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok");
    assert_eq!(run.body["counts"], json!({"records": 1, "errors": 0}));

    let run = wire.tool("run_loader", log_arguments(&source("0.5")));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(error["pointer"], "/retry_secs");
}

both_eras!(a_loader_may_name_its_next_run);

fn a_string_cut_inside_an_emoji_names_its_record_and_pointer(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  const at = "2023-11-14T22:00:00Z";
  return ok("combine/log@1", [{ at, text: "fine" }, { at, text: "\u{1F600} cut".slice(0, 1) }]);
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(
        error["message"],
        "record 1: the value at the pointer holds a string with a lone UTF-16 surrogate, as when \
         a string is cut inside an emoji; JSON text can't carry one"
    );
    assert_eq!(error["index"], 1);
    assert_eq!(error["pointer"], "/text");
    assert_eq!(error["loader_message"], Value::Null);
}

both_eras!(a_string_cut_inside_an_emoji_names_its_record_and_pointer);

fn the_host_validator_reports_a_refused_record_before_the_checks_after_the_run(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  return { type: "combine/log@1", records: [{ at: 5, text: 5 }], as_of: "2999-01-01T00:00:00Z" };
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(error["index"], 0);
    assert_eq!(error["pointer"], "/at");
    assert_eq!(
        error["message"],
        "record 0: the value at the pointer must be a string"
    );
    assert_eq!(error["loader_message"], Value::Null);
}

both_eras!(the_host_validator_reports_a_refused_record_before_the_checks_after_the_run);

fn an_envelope_of_another_record_type_is_still_reported_at_type(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  return { type: "combine/issue@1", records: [{ at: 5, text: 5 }] };
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(error["index"], Value::Null);
    assert_eq!(error["pointer"], "/type");
    assert_eq!(
        error["message"],
        "the value at the pointer must be the declared record type, combine/log@1"
    );
}

both_eras!(an_envelope_of_another_record_type_is_still_reported_at_type);

fn a_result_nested_too_deep_to_write_says_so_not_a_cycle(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let source = r#"export default async function load(ctx) {
  let deep = [];
  for (let i = 0; i < 20000; i += 1) deep = [deep];
  return deep;
}"#;
    let run = wire.tool("run_loader", log_arguments(source));
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    let error = &run.body["error"];
    assert_eq!(error["code"], "invalid_output");
    assert_eq!(
        error["message"],
        "the loader's result can't be written as JSON: writing it ran out of stack, so it nests \
         far deeper than the 32 levels a result may have, or a toJSON recursed without end"
    );
    assert_eq!(error["index"], Value::Null);
    assert_eq!(error["loader_message"], Value::Null);
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(a_result_nested_too_deep_to_write_says_so_not_a_cycle);

const ON_LINES: &str = r#"export default async function load(ctx) { throw new Error("load ran"); }
export async function onLines(ctx, lines) {
  return lines.map(line => ({ at: line.at, text: ctx.params.prefix + line.text, level: "info" }));
}"#;

fn run_loader_checks_objects(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let mut run = |value: &str| {
        let source = format!(
            r#"import {{ ok }} from "@combine/loader";
               export default () => ok("combine/object@1", [
                 {{ title: "One", fields: [{{ label: "a", value: null }}] }},
                 {{ fields: [{{ label: "b", value: {value} }}] }},
               ], {{}});"#
        );
        wire.tool(
            "run_loader",
            json!({"source": source, "type": "combine/object@1"}),
        )
    };
    let fine = run(r#"{ list: [1, "two", { three: true }] }"#);
    assert_eq!(fine.body["outcome"], "ok", "{fine:?}");
    assert_eq!(
        fine.body["records"][1]["fields"][0]["value"],
        json!({"list": [1, "two", {"three": true}]})
    );
    // The isolate's schema check can't see the depth: the check after the run does.
    let deep = run("[[[[[[[[[1]]]]]]]]]");
    assert_eq!(deep.body["outcome"], "failed", "{deep:?}");
    assert_eq!(deep.body["error"]["code"], "invalid_output");
    assert_eq!(deep.body["error"]["index"], 1);
    assert_eq!(deep.body["error"]["pointer"], "/fields/0/value");
}

both_eras!(run_loader_checks_objects);

/// The files of the example of a page in `guide`, as it prints them.
fn example(guide: &str) -> Vec<String> {
    let paths = [
        "plugin.json",
        "layers.js",
        "table.js",
        "pages/tree/index.html",
        "pages/tree/app.js",
    ];
    let start = guide.find(r#""name": "layers""#).expect("the example");
    let start = guide[..start].rfind("`plugin.json`").expect("its manifest");
    let text = |path: &str| {
        let at = guide[start..].find(&format!("\n`{path}`"));
        let at = match at {
            None if path == paths[0] => start,
            at => start + at.unwrap_or_else(|| panic!("no {path}")),
        };
        let (_, block) = guide[at..].split_once("\n```").expect("a fence");
        let (_, block) = block.split_once('\n').expect("its first line");
        block.split_once("\n```").expect("its end").0.to_owned()
    };
    paths.map(text).to_vec()
}

fn the_guides_example_works_as_printed(era: Era) {
    let files = example(include_str!("../../../docs/plugins.md"));
    let skill = include_str!("../src/mcp_server/skills/plugins/references/pages.md");
    assert_eq!(files, example(skill), "the guide and the skill differ");
    let manifest = parse_plugin_manifest(files[0].as_bytes()).expect("a manifest");
    check_plugin(&manifest).expect("a plugin");
    let manifest: Value = serde_json::from_str(&files[0]).unwrap();
    // Nothing that a host has to approve first.
    assert_eq!(manifest.get("capabilities"), None);
    let mut columns = manifest["panels"]["table"]["columns"].clone();
    columns[0]["highlight"] = json!(true);
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let page = wire.tool(
        "run_loader",
        json!({"source": files[1], "type": "combine/page@1"}),
    );
    assert_eq!(page.body["outcome"], "ok", "{page:?}");
    let layers = page.body["records"][0]["layers"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(layers.len(), 3);
    let table = wire.tool(
        "run_loader",
        json!({"source": files[2], "type": "combine/row@1", "columns": columns}),
    );
    assert_eq!(table.body["outcome"], "ok", "{table:?}");
    let rows = layers
        .iter()
        .map(|layer| json!({"key": layer["id"], "cells": {"name": layer["name"]}}));
    assert_eq!(table.body["records"], rows.collect::<Value>());
}

both_eras!(the_guides_example_works_as_printed);

fn run_loader_wraps_a_pages_value(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let mut run = |body: &str| {
        let source = format!(
            r#"import {{ ok }} from "@combine/loader";
               export default (ctx) => {{ {body} }};"#
        );
        wire.tool(
            "run_loader",
            json!({"source": source, "type": "combine/page@1"}),
        )
    };
    for value in ["[1, 2]", "[]", "null", r#"{ days: ["mon"] }"#] {
        let result = format!(r#"ok("combine/page@1", {value})"#);
        let fine = run(&format!("return {result};"));
        assert_eq!(fine.body["outcome"], "ok", "{fine:?}");
        assert_eq!(fine.body["counts"]["records"], 1);
        let asked = run(&format!(
            r#"return ok("combine/page@1", ctx.check({result}));"#
        ));
        assert_eq!(asked.body["records"], json!([null]), "{asked:?}");
    }
    let list = run(r#"return ok("combine/page@1", [1, 2]);"#);
    assert_eq!(list.body["records"], json!([[1, 2]]));

    // No value, and why.
    let failed = run(r#"return ok("combine/page@1", undefined, { errors: [
            { source: "gh", code: "source_failed", message: "down" }] });"#);
    assert_eq!(failed.body["error"]["code"], "empty_with_errors");
    let nothing = run(r#"return ok("combine/page@1");"#);
    assert_eq!(nothing.body["records"], json!([null]), "{nothing:?}");

    let bare = run("return [1, 2];");
    assert_eq!(bare.body["outcome"], "failed", "{bare:?}");
    assert_eq!(bare.body["error"]["code"], "invalid_output");
}

both_eras!(run_loader_wraps_a_pages_value);

fn lines_arguments(source: &str, lines: Value) -> Value {
    json!({"source": source, "type": "combine/log@1", "params": {"prefix": "> "}, "lines": lines})
}

fn run_loader_maps_sample_lines_through_on_lines(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let run = wire.tool(
        "run_loader",
        lines_arguments(ON_LINES, json!(["one", "two\u{1b}[0m"])),
    );
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(run.body["counts"], json!({"records": 2, "errors": 0}));
    assert_eq!(
        run.body["records"],
        json!([
            {"at": "2023-11-14T22:13:20.000Z", "text": "> one", "level": "info"},
            {"at": "2023-11-14T22:13:20.000Z", "text": "> two\\u001B[0m", "level": "info"},
        ])
    );
    assert_eq!(run.body["trace"], json!({"entries": [], "dropped": 0}));
    assert!(rig.list_ids().is_empty());
}

both_eras!(run_loader_maps_sample_lines_through_on_lines);

fn run_loader_lines_answer_as_a_stream_would_take_them(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let mapper = |body: &str| format!("export async function onLines(ctx, lines) {{ {body} }}");
    let none = wire.tool(
        "run_loader",
        lines_arguments(&mapper("return undefined;"), json!(["a"])),
    );
    assert_eq!(none.body["outcome"], "ok", "{:?}", none.body);
    assert_eq!(none.body["counts"], json!({"records": 0, "errors": 0}));

    let at = r#"{ at: "2023-11-14T22:00:00Z", text: "x" }"#;
    for (body, message) in [
        (
            format!("return Array.from({{ length: 101 }}, () => ({at}));"),
            "onLines returned 101 records; a batch maps to at most 100",
        ),
        (
            format!("return {{ records: [{at}] }};"),
            "onLines must return an array of at most 100 records, or undefined for none",
        ),
    ] {
        let run = wire.tool("run_loader", lines_arguments(&mapper(&body), json!(["a"])));
        assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
        assert_eq!(run.body["error"]["code"], "invalid_output");
        assert_eq!(run.body["error"]["message"], message);
    }

    let bad = wire.tool(
        "run_loader",
        lines_arguments(&mapper(r#"return [{ text: "no at" }];"#), json!(["a"])),
    );
    assert_eq!(
        bad.body["error"]["code"], "invalid_output",
        "{:?}",
        bad.body
    );

    let missing = wire.tool("run_loader", lines_arguments(LOG_LOADER, json!(["a"])));
    assert_eq!(missing.body["error"]["code"], "loader_error");
    assert_eq!(
        missing.body["error"]["message"],
        "the loader exports no onLines function"
    );
}

both_eras!(run_loader_lines_answer_as_a_stream_would_take_them);

fn run_loader_lines_have_the_stream_lanes_time_limit(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let spin = "export async function onLines(ctx, lines) { for (;;) {} }";
    let started = std::time::Instant::now();
    let run = wire.tool("run_loader", lines_arguments(spin, json!(["a"])));
    assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
    assert_eq!(run.body["error"]["code"], "time_limit");
    assert_eq!(
        run.body["error"]["message"],
        "the loader ran past the time limit (100ms) and was stopped"
    );
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "{:?}",
        started.elapsed()
    );
    let next = wire.tool("run_loader", log_arguments(LOG_LOADER));
    assert_eq!(next.body["outcome"], "ok", "{:?}", next.body);
}

both_eras!(run_loader_lines_have_the_stream_lanes_time_limit);

fn run_loader_refuses_null_lines_and_runs_neither_export(era: Era) {
    let (rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let run = wire.tool(
        "run_loader",
        json!({"source": ON_LINES, "type": "combine/log@1", "params": {"prefix": "> "}, "lines": null}),
    );
    assert!(run.is_error, "{:?}", run.body);
    assert_eq!(
        run.body["error"]["code"], "invalid_arguments",
        "{:?}",
        run.body
    );
    let lines = rig.audit.lines();
    assert_eq!(
        lines,
        [format!(
            "mcp run_loader space={:?} slot=null type=null error=invalid_arguments",
            rig.space.0
        )]
    );
}

both_eras!(run_loader_refuses_null_lines_and_runs_neither_export);

fn on_lines_output_over_the_depth_cap_says_so(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let deep = "export async function onLines(ctx, lines) { \
        let deep = []; for (let i = 0; i < 200; i += 1) deep = [deep]; return deep; }";
    let run = wire.tool("run_loader", lines_arguments(deep, json!(["a"])));
    assert_eq!(run.body["outcome"], "failed", "{:?}", run.body);
    assert_eq!(run.body["error"]["code"], "invalid_output");
    assert_eq!(
        run.body["error"]["message"],
        "the result nests deeper than 32 levels"
    );
}

both_eras!(on_lines_output_over_the_depth_cap_says_so);

const PAGED_LOADER: &str = r#"import { ok, ref } from "@combine/loader";
export default async function load(ctx) {
  const issue = {
    ref: ref("github", "github.com", "o/r", "1"),
    title: "T",
    state: "Open",
    native_state: "open",
    url: "https://example.com/1",
    assignees: [],
    labels: [],
    updated_at: "2023-11-14T22:00:00Z",
  };
  return ok("combine/issue@1", [issue], { page: { next_cursor: ctx.page.cursor === null ? "c1" : "x", truncated: false } });
}"#;

fn run_loader_gives_a_paged_loader_a_null_cursor(era: Era) {
    let (_rig, mut wire) = rig_and_wire(LoaderLimits::default(), era);
    let paged = json!({
        "source": PAGED_LOADER,
        "type": "combine/issue@1",
        "paging": {"mode": "append", "key": "/ref"},
    });
    let run = wire.tool("run_loader", paged);
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(run.body["page"]["next_cursor"], "c1");

    let unpaged = json!({"source": PAGED_LOADER, "type": "combine/issue@1"});
    let run = wire.tool("run_loader", unpaged);
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "failed");
    assert_eq!(run.body["error"]["code"], "loader_error");
}

both_eras!(run_loader_gives_a_paged_loader_a_null_cursor);

#![cfg(feature = "test-support")]
//! Scheduled loads through the real scheduler, isolate and broker, with a counted transport.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, PluginAvailability, PluginScope,
    RequestId, ScalarValue, SettingsState, SpacePlugins,
};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use combined::adapters::sources::McpBroker;
use combined::core::{SourceBroker, SourceParts};
use combined::model::{parse_host_settings, McpLaunch, Scope, SpaceId};
use combined::ports::{
    ApprovedMcp, HostTrust, LoaderEngine, LoaderEngineError, LoaderOutput, LoaderRequest,
    LoaderRun, McpExecution, McpFailure, McpResult, McpRunner, RunErrorCode, RunFence,
    ScheduledLoaderRequest, ScheduledLoaderRun, TraceEntry, TraceKind, TraceOutcome,
    TRACE_MAX_ENTRIES,
};
use combined::testing::{
    FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedHostTrust, FixedSettings, WireClient,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{rewatch_panels, watch_panels, PanelRig, PanelServerConfig, ANSWER_WAIT};
use serde_json::{json, Value};
use tokio::sync::{watch, Notify};

const FETCHED: u64 = 1_700_000_010_000;
const TOOL: &str = "tracker/Issue.Read";
const PANEL_TYPE: &str = "tracker@1/log";
const SOURCE: &str = r#"export default async function load(ctx) {
  const reply = await ctx.mcp.call("tracker", "Issue.Read", { key: "ABC-1" });
  return [{ at: "2023-11-14T22:00:00Z", text: reply.content[0].text }];
}"#;

#[derive(Default)]
struct Transport {
    sends: Mutex<Vec<Sent>>,
    first_reply: Mutex<Option<Arc<Notify>>>,
    eligibility: Option<McpFailure>,
    failure: Option<McpFailure>,
}

struct Sent {
    arguments: String,
    private_launch: bool,
}

impl Transport {
    fn arguments(&self) -> Vec<String> {
        self.sends
            .lock()
            .unwrap()
            .iter()
            .map(|send| send.arguments.clone())
            .collect()
    }
}

#[async_trait::async_trait]
impl McpRunner for Transport {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        self.eligibility.map_or(Ok(()), Err)
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        let private_launch = matches!(&execution.approved.server().launch,
            McpLaunch::Stdio { program, args, env, .. }
                if program == "/fixture/no-process"
                    && args == &["STORED_ARG"]
                    && env.get("FIXTURE").is_some_and(|value| value == "STORED_VALUE")
        );
        self.sends.lock().unwrap().push(Sent {
            arguments: execution.arguments.compact().to_owned(),
            private_launch,
        });
        let held = self.first_reply.lock().unwrap().take();
        if let Some(held) = held {
            tokio::select! {
                _ = execution.cancel.cancelled() => return Err(McpFailure::Cancelled),
                _ = held.notified() => {}
            }
        }
        if let Some(failure) = self.failure {
            return Err(failure);
        }
        McpResult::new(
            json!({"content":[{"type":"text","text":"approved reply"}],"structuredContent":null}),
        )
    }

    async fn retire(&self, _: &str, _: &str) {}
    async fn shutdown(&self) {}
}

fn settings(tools: &[&str], timeout_ms: u64) -> String {
    let mut settings = json!({
        "version":1,
        "mcp":{"servers":[{
            "label":"tracker","transport":"stdio","program":"/fixture/no-process",
            "args":["STORED_ARG"],"env":{"FIXTURE":"STORED_VALUE"},"cwd":"/work",
            "timeout_ms":timeout_ms,"ttl_ms":60000
        }]}
    });
    let parsed = parse_host_settings(&settings.to_string()).unwrap();
    let hash = &parsed.mcp().servers()[0].definition_hash;
    if !tools.is_empty() {
        settings["mcp"]["approvals"]["tracker"] = json!({"hash":hash,"tools":tools});
    }
    settings.to_string()
}

struct ObservedEngine {
    engine: QuickJsLoaderEngine,
    done: mpsc::Sender<LoaderRun>,
}

#[async_trait::async_trait]
impl LoaderEngine for ObservedEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run(request).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        let run = self.engine.run_scheduled(space, request, fence).await?;
        let _ = self.done.send(run.clone().into_run());
        Ok(run)
    }
}

struct Rig {
    panel: PanelRig,
    wire: McpWire,
    client: WireClient,
    trust: Arc<FixedHostTrust>,
    transport: Arc<Transport>,
    waits: watch::Receiver<u64>,
    wall: Arc<FakeWallClock>,
    done: mpsc::Receiver<LoaderRun>,
    request: u64,
    runtime: tokio::runtime::Runtime,
}

impl Rig {
    fn start(tools: &[&str]) -> Self {
        Self::with_transport(tools, Transport::default(), 4_000, LoaderLimits::default())
    }

    fn with_transport(
        tools: &[&str],
        transport: Transport,
        timeout_ms: u64,
        limits: LoaderLimits,
    ) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let transport = Arc::new(transport);
        let settings = Arc::new(FixedSettings::loaded(&settings(tools, timeout_ms)));
        let wall = Arc::new(FakeWallClock::new(FETCHED));
        let broker = Arc::new(SourceBroker::new(SourceParts {
            settings,
            runner: Arc::new(FakeSourceRunner::new()),
            mcp_runner: transport.clone(),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(FakeMonotonic::new(0)),
            wall: wall.clone(),
        }));
        let mcp = Arc::new(McpBroker::new(&broker));
        let waits = mcp.observe_mcp_waits();
        let engine = QuickJsLoaderEngine::start_with_mcp(
            EngineShape::loaders_with(limits),
            wall.clone(),
            broker,
            mcp,
            runtime.handle().clone(),
        );
        let (send, done) = mpsc::channel();
        let trust = Arc::new(FixedHostTrust::new());
        let panel = PanelRig::with_config(PanelServerConfig {
            options: wire_options(),
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(ObservedEngine { engine, done: send })),
            ..PanelServerConfig::default()
        });
        panel.spawn_terminal();
        let mut wire = McpWire::open(&panel, cwd_caller(&panel), Era::Legacy);
        wire.wait_loaded();
        let mut client = panel.client();
        watch_panels(&mut client, &panel.space, 1);
        Self {
            panel,
            wire,
            client,
            trust,
            transport,
            waits,
            wall,
            done,
            request: 1,
            runtime,
        }
    }

    fn install(&self, scope: Scope, tools: &[&str], source: &str) -> String {
        let manifest = json!({
            "version":1,"name":"tracker","release":"1.0.0",
            "capabilities":{"mcp":tools},
            "panels":{"log":{
                "title":"Log","produces":"combine/log@1","loader":"loader.js",
                "params":{"type":"object","additionalProperties":false,"properties":{
                    "variant":{"type":"integer","default":0}
                }}
            }}
        });
        self.trust.install(
            scope,
            &[
                ("plugin.json", &manifest.to_string()),
                ("loader.js", source),
            ],
        )
    }

    fn install_and_wait(&self, scope: Scope, tools: &[&str], source: &str) -> String {
        let expected = match &scope {
            Scope::Host => PluginScope::Host,
            Scope::Project(_) => PluginScope::Project,
        };
        let hash = self.install(scope, tools, source);
        let space = &self.panel.space.0;
        wait_for_plugin_listing(space, expected, |left| self.client.space_plugins(left))
            .unwrap_or_else(|| panic!("no available {expected:?} {PANEL_TYPE} listed for {space}"));
        hash
    }

    fn place(&mut self) -> String {
        self.place_variant(0)
    }

    fn place_variant(&mut self, variant: i64) -> String {
        self.request += 1;
        let request = RequestId(self.request);
        self.client
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: self.panel.space.0.clone(),
                plugin: PANEL_TYPE.to_owned(),
                params: CreateParams(
                    [(
                        "variant".to_owned(),
                        ScalarValue::try_from(json!(variant)).unwrap(),
                    )]
                    .into(),
                ),
                title: None,
                tile: None,
            }));
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            match self
                .client
                .recv_within(deadline.saturating_duration_since(Instant::now()))
                .expect("create reply")
            {
                DaemonMessage::PanelCreated(created) if created.request == request => {
                    return created.panel
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    panic!("create: {error:?}")
                }
                _ => {}
            }
        }
    }

    fn run(&self) -> LoaderRun {
        self.done
            .recv_timeout(ANSWER_WAIT)
            .expect("a scheduled run")
    }

    fn recorded_approval(&self, panel: &str, hash: &str) -> bool {
        self.trust.recorded().iter().any(|approval| {
            approval.hash == hash && approval.panel == panel && approval.space == self.panel.space.0
        })
    }

    fn wait_for_recorded_approval(&self, panel: &str, hash: &str) {
        let (wake, changed) = mpsc::sync_channel(1);
        // Register before checking so a write racing the first read cannot be missed.
        self.trust.on_change(Box::new(move || {
            let _ = wake.try_send(());
        }));
        let deadline = Instant::now() + ANSWER_WAIT;
        while !self.recorded_approval(panel, hash) {
            let now = Instant::now();
            assert!(
                now < deadline && changed.recv_timeout(deadline - now).is_ok(),
                "no recorded approval for {} panel {panel} manifest {hash}",
                self.panel.space.0
            );
        }
    }

    fn status(&mut self, id: &str) -> Value {
        let reply = self.wire.tool("panel_status", json!({"panel": id}));
        assert!(!reply.is_error, "{:?}", reply.body);
        reply.body
    }

    fn wait_status(&mut self, id: &str, ready: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let status = self.status(id);
            if ready(&status) {
                return status;
            }
            assert!(Instant::now() < deadline, "{status}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    fn announced_as_of(&mut self, panel: &str) -> u64 {
        self.wait_status(panel, |s| s["run"]["last_good"]["result_id"].is_string());
        self.request += 1;
        let (_, panels) = rewatch_panels(&mut self.client, &self.panel.space, self.request);
        panels
            .panels
            .iter()
            .find(|entry| entry.id == panel)
            .and_then(|entry| entry.plugin.as_ref()?.announcement.as_ref())
            .expect("the run announced a result")
            .as_of_ms
    }
}

fn wait_for_plugin_listing(
    space: &str,
    scope: PluginScope,
    mut next: impl FnMut(Duration) -> Option<SpacePlugins>,
) -> Option<SpacePlugins> {
    let deadline = Instant::now() + ANSWER_WAIT;
    while let Some(left) = deadline.checked_duration_since(Instant::now()) {
        let listing = next(left)?;
        if listing.space == space
            && listing.settings.state != SettingsState::Loading
            && listing.plugins.iter().any(|plugin| {
                plugin.scope == scope
                    && plugin.availability == PluginAvailability::Available
                    && plugin
                        .types
                        .iter()
                        .any(|panel| panel.reference == PANEL_TYPE)
            })
        {
            return Some(listing);
        }
    }
    None
}

#[test]
fn plugin_listing_gate_ignores_stale_or_wrong_scope_listings() {
    let space = "/fixture/project";
    let project: SpacePlugins = serde_json::from_value(json!({
        "request": null, "space": space, "skipped": [],
        "settings": {"state": "missing", "values": {}, "reason": null},
        "plugins": [{
            "name": "tracker", "major": 1, "release": "1.0.0", "scope": "project",
            "availability": "available", "description": null, "message": null,
            "types": [{
                "reference": PANEL_TYPE, "panel_type": "log", "title": "Log",
                "produces": "combine/log@1", "params": []
            }]
        }]
    }))
    .unwrap();
    let mut empty = project.clone();
    empty.plugins.clear();
    let mut host = project.clone();
    host.plugins[0].scope = PluginScope::Host;
    let mut other_space = project.clone();
    other_space.space = "/fixture/other".to_owned();
    let mut unavailable = project.clone();
    unavailable.plugins[0].availability = PluginAvailability::LockfileMismatch;
    let mut listings = [empty, host, other_space, unavailable, project.clone()].into_iter();
    assert_eq!(
        wait_for_plugin_listing(space, PluginScope::Project, |_| listings.next()),
        Some(project)
    );
}

fn mcp_trace(label: &str, outcome: TraceOutcome) -> TraceEntry {
    TraceEntry {
        kind: TraceKind::Mcp,
        label: label.to_owned(),
        outcome,
    }
}

fn returned(run: &LoaderRun) -> Value {
    let LoaderOutput::Returned(text) = &run.output else {
        panic!("expected loader records, got {:?}", run.output)
    };
    serde_json::from_str(text).unwrap()
}

fn log_text(run: &LoaderRun) -> Value {
    let records = returned(run);
    serde_json::from_str(records[0]["text"].as_str().unwrap()).unwrap()
}

#[test]
fn scheduled_mcp_uses_the_selected_plugins_approved_declaration() {
    let mut rig = Rig::start(&["Issue.Read"]);
    rig.install(Scope::Host, &[], SOURCE);
    let selected = rig.install_and_wait(Scope::Project(rig.panel.space.0.clone()), &[TOOL], SOURCE);
    let panel = rig.place();
    let run = rig.run();
    assert_eq!(run.trace.entries(), [mcp_trace(TOOL, TraceOutcome::Ok)]);
    assert_eq!(returned(&run)[0]["text"], "approved reply");
    assert_eq!(run.trace.sources_as_of_ms(), Some(FETCHED));
    assert_eq!(rig.transport.arguments(), [r#"{"key":"ABC-1"}"#]);
    let status = rig.status(&panel);
    assert_eq!(status["plugin"]["hash"], selected);
    assert_eq!(status["trust"]["state"], "approved");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    rig.wait_for_recorded_approval(&panel, hash);
    assert!(rig.recorded_approval(&panel, hash));
}

#[test]
fn a_changed_mcp_declaration_needs_new_scoped_approval() {
    let mut rig = Rig::start(&["Issue.Read", "Other"]);
    rig.install_and_wait(Scope::Host, &[TOOL], SOURCE);
    let panel = rig.place();
    assert_eq!(
        rig.run().trace.entries(),
        [mcp_trace(TOOL, TraceOutcome::Ok)]
    );
    let old = rig.status(&panel)["trust"]["manifest_hash"]
        .as_str()
        .unwrap()
        .to_owned();
    rig.wait_for_recorded_approval(&panel, &old);
    rig.install(Scope::Host, &["tracker/Other"], SOURCE);
    let status = rig.wait_status(&panel, |s| s["trust"]["manifest_hash"] != old);
    assert_eq!(status["trust"]["state"], "untrusted");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let manifest: Value =
        serde_json::from_str(status["trust"]["manifest"].as_str().unwrap()).unwrap();
    assert_eq!(manifest["capabilities"]["mcp"], json!(["tracker/Other"]));
    assert!(matches!(
        rig.done.recv_timeout(Duration::from_millis(100)),
        Err(mpsc::RecvTimeoutError::Timeout)
    ));
    rig.trust
        .approve(hash, &rig.panel.space.0, &panel, Default::default());

    let denied = rig.run();
    let LoaderOutput::Failed(failure) = denied.output else {
        panic!("expected refusal")
    };
    assert_eq!(failure.code, RunErrorCode::NotApproved);
    assert_eq!(failure.summary, "MCP tool is not approved");
    assert_eq!(denied.trace.entries(), [TraceEntry::denied(TraceKind::Mcp)]);
    assert_eq!(
        denied.trace.sources_as_of_ms(),
        None,
        "the warm key is not authority"
    );
    assert_eq!(rig.transport.arguments().len(), 1);
}

#[test]
fn scheduled_mcp_checks_declaration_and_exact_grant_before_args() {
    let mut rig = Rig::start(&["Issue.Read", "issue.read", "HostOnly"]);
    rig.install_and_wait(Scope::Host, &[TOOL, "tracker/Issue.read", "tracker/DeclaredOnly"], r#"
        export default async function load(ctx) {
            let inspected = 0;
            const args = new Proxy({}, {ownKeys() { inspected++; throw new Error("private args"); }});
            const denied = [];
            for (const [server, tool] of [
                ["tracker", "HostOnly"], ["tracker", "DeclaredOnly"],
                ["tracker", "issue.read"], ["tracker", "Issue.read"],
                ["Tracker", "Issue.Read"], ["tracker", {}]
            ]) {
                try { await ctx.mcp.call(server, tool, args); }
                catch(e) { denied.push([e.name, e.code, e.message]); }
            }
            return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify({inspected,denied})}];
        }
    "#);
    rig.place();
    let run = rig.run();
    let got = log_text(&run);
    assert_eq!(got["inspected"], 0);
    let mut expectations =
        vec![json!(["SourceError", "not_approved", "MCP tool is not approved"]); 4];
    expectations.extend(vec![
        json!([
            "SourceError",
            "bad_args",
            "Invalid MCP call arguments"
        ]);
        2
    ]);
    assert_eq!(got["denied"], json!(expectations));
    let mut trace = vec![TraceEntry::denied(TraceKind::Mcp); 4];
    trace.extend(vec![mcp_trace("invalid MCP call", TraceOutcome::Failed); 2]);
    assert_eq!(run.trace.entries(), trace);
    assert!(run.trace.mcp_refused_not_approved());
    assert!(rig.transport.arguments().is_empty());
}

#[test]
fn scheduled_mcp_rejects_non_json_arguments_without_sending() {
    let mut rig = Rig::start(&["Issue.Read"]);
    rig.install_and_wait(
        Scope::Host,
        &[TOOL],
        r#"
        export default async function load(ctx) {
            const cycle = {}; cycle.self = cycle;
            let deep = {}; for (let i = 0; i < 32; i++) deep = {next: deep};
            let invoked = 0;
            const getter = {get value() { invoked++; return "no"; }};
            const hook = {toJSON() { invoked++; return {}; }};
            const extra = [1]; extra.other = true;
            const invalid = [
                [], null, "{}", 1, false, cycle, deep, {n:NaN}, {n:Infinity},
                {n:undefined}, {n:1n}, {n:Symbol()}, {hidden: () => 1}, {[Symbol()]: 1},
                {a:[,1]}, {a:extra}, {a:new Date(0)}, getter, hook, {s:"\ud800"},
                {utf8:"é".repeat(491520)}
            ];
            const seen = [];
            const check = async (...args) => {
                try { await ctx.mcp.call("tracker", "Issue.Read", ...args); seen.push("sent"); }
                catch (e) { seen.push(`${e.name}: ${e.code}: ${e.message}`); }
            };
            await check();
            for (const args of invalid) await check(args);
            return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify({invoked,seen})}];
        }
    "#,
    );
    rig.place();
    let run = rig.run();
    let got = log_text(&run);
    assert_eq!(got["invoked"], 0);
    assert_eq!(
        got["seen"],
        json!(vec![
            "SourceError: bad_args: Invalid MCP call arguments";
            22
        ])
    );
    assert_eq!(
        run.trace.entries(),
        vec![mcp_trace(TOOL, TraceOutcome::Failed); 22]
    );
    assert!(rig.transport.arguments().is_empty());
}

#[test]
fn scheduled_mcp_genuine_denial_survives_a_full_trace_but_a_lookalike_does_not() {
    let mut rig = Rig::start(&["Issue.Read"]);
    rig.install_and_wait(Scope::Host, &[TOOL], r#"
        export default async function load(ctx) {
            for (let i = 0; i < 64; i++) {
                try { await ctx.mcp.call("tracker", "Issue.Read", null); } catch (_) {}
            }
            if (ctx.params.variant !== 2) {
                try { await ctx.mcp.call("tracker", "Undeclared", {}); }
                catch (e) {
                    if (ctx.params.variant === 0) throw e;
                    if (ctx.params.variant === 3)
                        return [{at:"2023-11-14T22:00:00Z",text:e.message}];
                }
            }
            throw Object.assign(new Error("loader lookalike"), {name:"SourceError",code:"not_approved"});
        }
    "#);
    for (variant, code) in [
        (0, Some(RunErrorCode::NotApproved)),
        (1, Some(RunErrorCode::LoaderError)),
        (2, Some(RunErrorCode::LoaderError)),
        (3, None),
    ] {
        rig.place_variant(variant);
        let run = rig.run();
        assert_eq!(
            run.trace.entries(),
            vec![mcp_trace(TOOL, TraceOutcome::Failed); TRACE_MAX_ENTRIES]
        );
        assert_eq!(run.trace.dropped(), u64::from(variant != 2));
        assert_eq!(run.trace.mcp_refused_not_approved(), variant != 2);
        if let Some(code) = code {
            let LoaderOutput::Failed(failure) = run.output else {
                panic!("expected failed run")
            };
            assert_eq!(failure.code, code);
        } else {
            assert_eq!(returned(&run)[0]["text"], "MCP tool is not approved");
        }
    }
    assert!(rig.transport.arguments().is_empty());
}

#[test]
fn scheduled_mcp_trace_and_refusal_exclude_private_values() {
    let mut rig = Rig::with_transport(
        &["Issue.Read"],
        Transport {
            failure: Some(McpFailure::Failed),
            ..Transport::default()
        },
        4_000,
        LoaderLimits::default(),
    );
    rig.install_and_wait(
        Scope::Host,
        &[TOOL],
        r#"
        export default async function load(ctx) {
            const seen = [];
            for (let i = 0; i < 2; i++) {
                try { await ctx.mcp.call("tracker", "Issue.Read", {key:"CALL_ARG_SENTINEL"}); }
                catch(e) { seen.push([e.code,e.message]); }
            }
            return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify(seen)}];
        }
    "#,
    );
    rig.place();
    let run = rig.run();
    {
        let sends = rig.transport.sends.lock().unwrap();
        assert_eq!(sends.len(), 1, "the second call is backing off");
        assert!(sends[0].arguments.contains("CALL_ARG_SENTINEL"));
        assert!(sends[0].private_launch);
    }
    assert_eq!(
        log_text(&run),
        json!([
            ["source_failed", "MCP source failed"],
            ["rate_limited", "MCP source is backing off"]
        ])
    );
    assert_eq!(
        run.trace.entries(),
        vec![mcp_trace(TOOL, TraceOutcome::Failed); 2]
    );
    let public = format!("{}{}", returned(&run), run.trace.to_json());
    for marker in [
        "CALL_ARG_SENTINEL",
        "STORED_ARG",
        "STORED_VALUE",
        "/fixture/no-process",
    ] {
        assert!(!public.contains(marker), "a private value escaped");
    }
}

#[test]
fn scheduled_mcp_reports_typed_auth_refusal_and_cancellation() {
    for (transport, outcome, summary, sends) in [
        (
            Transport {
                eligibility: Some(McpFailure::AuthRequired),
                ..Transport::default()
            },
            TraceOutcome::Failed,
            json!([
                "SourceError",
                "auth_required",
                "MCP server authentication is required"
            ]),
            0,
        ),
        (
            Transport {
                failure: Some(McpFailure::Cancelled),
                ..Transport::default()
            },
            TraceOutcome::Cancelled,
            json!(["SourceError", "cancelled", "MCP call was cancelled"]),
            1,
        ),
    ] {
        let mut rig =
            Rig::with_transport(&["Issue.Read"], transport, 4_000, LoaderLimits::default());
        rig.install_and_wait(Scope::Host, &[TOOL], r#"
            export default async function load(ctx) {
                try { await ctx.mcp.call("tracker", "Issue.Read", {}); }
                catch(e) { return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify([e.name,e.code,e.message])}]; }
                throw new Error("expected a typed failure");
            }
        "#);
        rig.place();
        let run = rig.run();
        assert_eq!(log_text(&run), summary);
        assert_eq!(run.trace.entries(), [mcp_trace(TOOL, outcome)]);
        assert_eq!(rig.transport.arguments().len(), sends);
    }
}

#[test]
fn shared_and_cached_mcp_calls_keep_the_original_fetch_time() {
    let reply = Arc::new(Notify::new());
    let mut rig = Rig::with_transport(
        &["Issue.Read"],
        Transport {
            first_reply: Mutex::new(Some(reply.clone())),
            ..Transport::default()
        },
        4_000,
        LoaderLimits::default(),
    );
    rig.install_and_wait(
        Scope::Host,
        &[TOOL],
        r#"
        export default async function load(ctx) {
            const call = args => ctx.mcp.call("tracker", "Issue.Read", args);
            const encode = JSON.stringify;
            JSON.stringify = () => "{}";
            Number.isFinite = () => false;
            Reflect.ownKeys = () => [];
            const a = {z:1,a:{z:[1,2],a:true}};
            const b = {a:{a:true,z:[1,2]},z:1};
            const first = await call(ctx.params.variant === 0 ? a : b);
            if (ctx.params.variant === 2) await call({a:{z:[2,1],a:true},z:1});
            return [{at:"2023-11-14T22:00:00Z",text:encode(first)}];
        }
    "#,
    );
    rig.place_variant(0);
    rig.place_variant(1);
    let mut waits = rig.waits.clone();
    rig.runtime.block_on(async {
        tokio::time::timeout(ANSWER_WAIT, waits.wait_for(|&n| n >= 2))
            .await
            .unwrap()
            .unwrap();
    });
    reply.notify_one();
    let runs = [rig.run(), rig.run()];
    let outcomes: Vec<_> = runs
        .iter()
        .map(|run| run.trace.entries()[0].outcome)
        .collect();
    assert!(outcomes.contains(&TraceOutcome::Ok));
    assert!(outcomes.contains(&TraceOutcome::Shared));
    for run in runs {
        assert_eq!(run.trace.sources_as_of_ms(), Some(FETCHED));
        assert_eq!(
            log_text(&run),
            json!({"content":[{"type":"text","text":"approved reply"}],"structuredContent":null})
        );
    }
    assert_eq!(
        rig.transport.arguments(),
        [r#"{"a":{"a":true,"z":[1,2]},"z":1}"#]
    );

    rig.wall.set(FETCHED + 10_000);
    let panel = rig.place_variant(2);
    let run = rig.run();
    assert_eq!(
        run.trace.entries(),
        [
            mcp_trace(TOOL, TraceOutcome::Cached),
            mcp_trace(TOOL, TraceOutcome::Ok)
        ]
    );
    assert_eq!(
        rig.transport.arguments(),
        [
            r#"{"a":{"a":true,"z":[1,2]},"z":1}"#,
            r#"{"a":{"a":true,"z":[2,1]},"z":1}"#,
        ]
    );
    assert_eq!(run.trace.sources_as_of_ms(), Some(FETCHED));
    assert_eq!(rig.announced_as_of(&panel), FETCHED);
}

#[test]
fn scheduled_mcp_argument_work_spends_the_original_caller_budget() {
    let mut rig = Rig::with_transport(
        &["Issue.Read"],
        Transport::default(),
        100,
        LoaderLimits::default(),
    );
    rig.install_and_wait(Scope::Host, &[TOOL], r#"
        export default async function load(ctx) {
            const args = new Proxy({key:"late miss"}, {
                ownKeys(target) {
                    const done = Date.now() + 750;
                    while (Date.now() < done) {}
                    return Reflect.ownKeys(target);
                },
            });
            try { await ctx.mcp.call("tracker", "Issue.Read", args); }
            catch(e) { return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify([e.code,e.message])}]; }
            throw new Error("MCP call started past its deadline");
        }
    "#);
    rig.place();
    let run = rig.run();
    assert_eq!(
        log_text(&run),
        json!(["source_timeout", "MCP source timed out"])
    );
    assert_eq!(
        run.trace.entries(),
        [mcp_trace(TOOL, TraceOutcome::Timeout)]
    );
    assert!(rig.transport.arguments().is_empty());
}

#[test]
fn scheduled_mcp_deadline_leaves_the_loader_margin() {
    let mut rig = Rig::with_transport(
        &["Issue.Read"],
        Transport::default(),
        4_000,
        LoaderLimits {
            time_limit: Duration::from_millis(400),
            ..LoaderLimits::default()
        },
    );
    rig.install_and_wait(Scope::Host, &[TOOL], r#"
        export default async function load(ctx) {
            try { await ctx.mcp.call("tracker", "Issue.Read", {}); }
            catch(e) { return [{at:"2023-11-14T22:00:00Z",text:JSON.stringify([e.code,e.message])}]; }
            throw new Error("MCP call started without a caller budget");
        }
    "#);
    rig.place();
    let run = rig.run();
    assert_eq!(
        log_text(&run),
        json!(["source_timeout", "MCP source timed out"])
    );
    assert_eq!(
        run.trace.entries(),
        [mcp_trace(TOOL, TraceOutcome::Timeout)]
    );
    assert!(rig.transport.arguments().is_empty());
}

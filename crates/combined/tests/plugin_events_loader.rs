#![cfg(feature = "test-support")]
//! Scheduled QuickJS emits through the real daemon loop and its per-space event ring.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, GetPanelResult, PageRequestedOutcome, RequestId, RequestPage,
    REVIEWS_HANDLE,
};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    event_from, event_line, EventLimits, PluginPanelStatus, SchedulerSettings, SourceBroker,
    SourceParts, StatusSelector,
};
use combined::model::{
    AgentState, AgentStatus, BusEvent, EventCursor, EventSource, Provenance, Scope,
    SelectionContext, SpaceId, TermGroup, TrustFile,
};
use combined::ports::{
    CliAnswer, CliCall, CliSources, CliValue, LoaderEmitProbe, LoaderEngine, LoaderEngineError,
    LoaderMailbox, LoaderRequest, LoaderRun, Monotonic, NoCliSources, RunFence,
    ScheduledLoaderRequest, ScheduledLoaderRun, SourceCatalog, StreamLine, TraceOutcome,
};
use combined::rpc::ServeOptions;
use combined::testing::{
    approve_all, changed_file, wait_until, FakeConfig, FakeLocalChanges, FakeMonotonic,
    FakeSourceRunner, FakeStreamRunner, FakeWallClock, FixedHostTrust, FixedSettings, NoMcpRunner,
    WireClient, ANSWER_WAIT,
};
use combined::wiring::loader::build_lane;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
use panel_support::{settled_read_count, watch_panels, PanelRig, PanelServerConfig, START_WALL_MS};
use serde_json::{json, Value};

const TOPIC: &str = "plugin/build/ready";

fn topic(schema: Value, emitters: &[&str]) -> Value {
    json!({"description":"Build ready","schema":schema,"emitters":emitters})
}

fn panel(trigger: Option<&str>) -> Value {
    let mut panel = json!({"title":"Build","produces":"combine/log@1","loader":"load.js"});
    if let Some(trigger) = trigger {
        panel["refresh"] = json!({"on_event":[{"topic":trigger}]});
    }
    panel
}

fn manifest(name: &str, name_of_panel: &str, panel: Value, events: Value) -> Value {
    let mut manifest = json!({"version":1,"name":name,"release":"1.0.0",
        "panels":{(name_of_panel):panel}});
    if !events.is_null() {
        manifest["events"] = events;
    }
    manifest
}

fn install(trust: &FixedHostTrust, manifest: &Value, script: &str) -> String {
    trust.install(
        Scope::Host,
        &[("plugin.json", &manifest.to_string()), ("load.js", script)],
    )
}

fn rig(trust: &Arc<FixedHostTrust>) -> PanelRig {
    let rig = PanelRig::with_config(PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..Default::default()
    });
    rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    rig
}

fn status(
    rig: &PanelRig,
    id: &str,
    ready: impl Fn(&PluginPanelStatus) -> bool,
) -> PluginPanelStatus {
    let mut last = None;
    assert!(
        wait_until(ANSWER_WAIT, || {
            last = rig
                .panels
                .plugin_panels(&rig.space)
                .unwrap()
                .into_iter()
                .find(|p| p.panel == id);
            last.as_ref().is_some_and(&ready)
        }),
        "{id} did not reach the expected status: {last:?}"
    );
    last.unwrap()
}

fn create(rig: &PanelRig, trust: &FixedHostTrust, id: &str, reference: &str) {
    rig.store.write_outside(
        &rig.space,
        &format!("panels/{id}/panel.json"),
        json!({"version":1,"title":id,"plugin":reference})
            .to_string()
            .into_bytes(),
    );
    let approval = status(rig, id, |p| p.trust.is_some()).trust.unwrap();
    trust.approve(
        &approval.manifest_hash,
        &rig.space.0,
        id,
        Default::default(),
    );
}

fn ask(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    message: ClientMessage,
) -> DaemonMessage {
    client.send(&message);
    let request = RequestId(request);
    while let Some(message) = client.recv_within(ANSWER_WAIT) {
        match &message {
            DaemonMessage::PanelResult(reply) if reply.request == request => return message,
            DaemonMessage::PageRequested(reply) if reply.request == request => return message,
            DaemonMessage::Error(reply) if reply.request == Some(request) => panic!("{reply:?}"),
            _ => {}
        }
    }
    panic!("no panel reply to {request:?} in {:?}", rig.space);
}

fn result(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    id: &str,
    result_id: u64,
) -> Value {
    let DaemonMessage::PanelResult(reply) = ask(
        rig,
        client,
        request,
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(request),
            space: rig.space.0.clone(),
            panel: id.into(),
            result_id,
        }),
    ) else {
        unreachable!()
    };
    serde_json::from_str(reply.result.as_str()).unwrap()
}

fn last_id(rig: &PanelRig, id: &str) -> u64 {
    status(rig, id, |p| {
        p.run.as_ref().is_some_and(|run| run.last_good.is_some())
    })
    .run
    .unwrap()
    .last_good
    .unwrap()
    .result_id
}

fn plugin_events(rig: &PanelRig) -> Vec<BusEvent> {
    rig.events(&rig.space, None)
        .events
        .into_iter()
        .filter(|e| e.topic.starts_with("plugin/"))
        .collect()
}

#[derive(Clone, Copy, Default)]
enum ExpireAt {
    #[default]
    Never,
    Claim,
    Commit,
}

struct BridgeProbe {
    mailbox: Mutex<LoaderMailbox>,
    queued: AtomicUsize,
    expire: Mutex<ExpireAt>,
    lose_receipt: AtomicBool,
    clock: FakeMonotonic,
}

impl Default for BridgeProbe {
    fn default() -> Self {
        Self {
            mailbox: Mutex::new(LoaderMailbox::Read),
            queued: AtomicUsize::new(0),
            expire: Mutex::new(ExpireAt::Never),
            lose_receipt: AtomicBool::new(false),
            clock: FakeMonotonic::new(0),
        }
    }
}

impl LoaderEmitProbe for BridgeProbe {
    fn mailbox(&self) -> LoaderMailbox {
        *self.mailbox.lock().unwrap()
    }

    fn queued(&self) {
        self.queued.fetch_add(1, Ordering::SeqCst);
    }

    fn expiry_override(&self, committing: bool) -> Option<bool> {
        match (*self.expire.lock().unwrap(), committing) {
            (ExpireAt::Claim, _) | (ExpireAt::Commit, true) => Some(true),
            (ExpireAt::Commit, false) => Some(false),
            (ExpireAt::Never, _) => None,
        }
    }

    fn panel_time(&self) -> Option<combined::model::Millis> {
        Some(self.clock.now())
    }

    fn deliver_receipt(&self) -> bool {
        !self.lose_receipt.load(Ordering::SeqCst)
    }
}

struct ProbedEngine(QuickJsLoaderEngine, Arc<BridgeProbe>);

#[async_trait::async_trait]
impl LoaderEngine for ProbedEngine {
    fn emit_probe(&self) -> Option<Arc<dyn LoaderEmitProbe>> {
        Some(self.1.clone())
    }

    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.0.run(request).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        self.0.run_scheduled(space, request, fence).await
    }
}

fn probed_rig(
    trust: &Arc<FixedHostTrust>,
    probe: &Arc<BridgeProbe>,
    events: EventLimits,
    workers: usize,
    sources: Arc<dyn CliSources>,
) -> PanelRig {
    probed_rig_with_shape(
        trust,
        probe,
        events,
        EngineShape {
            workers,
            scheduled_places: workers,
            ..EngineShape::loaders()
        },
        sources,
    )
}

fn probed_rig_with_shape(
    trust: &Arc<FixedHostTrust>,
    probe: &Arc<BridgeProbe>,
    events: EventLimits,
    shape: EngineShape,
    sources: Arc<dyn CliSources>,
) -> PanelRig {
    let engine = QuickJsLoaderEngine::start_with_shape(
        shape,
        Arc::new(FakeWallClock::new(START_WALL_MS)),
        sources,
    );
    let mut scheduler = SchedulerSettings::production();
    scheduler.limits.host_permits = shape.workers;
    scheduler.limits.space_permits = shape.workers;
    let rig = PanelRig::with_config(PanelServerConfig {
        options: ServeOptions {
            events,
            ..wire_options()
        },
        host_trust: Some(trust.clone()),
        loader_engine: Some(Arc::new(ProbedEngine(engine, probe.clone()))),
        scheduler: Some(scheduler),
        ..Default::default()
    });
    rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    rig
}

const EMIT_OUTCOME: &str = r#"export default async ctx => {
    let text = "ok";
    try { await ctx.events.emit("plugin/build/ready", {}); }
    catch (e) { text = e.code; }
    return {type:"combine/log@1",records:[{at:"2023-11-14T22:13:20.000Z",text}]};
}"#;

fn bridge_plugin(trust: &FixedHostTrust, script: &str) {
    install(
        trust,
        &manifest(
            "build",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
        ),
        script,
    );
}

#[test]
fn a_claim_just_before_the_deadline_cannot_append_at_the_deadline() {
    let trust = Arc::new(FixedHostTrust::new());
    bridge_plugin(&trust, EMIT_OUTCOME);
    let probe = Arc::new(BridgeProbe::default());
    *probe.expire.lock().unwrap() = ExpireAt::Commit;
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        1,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "producer", "build@1/log");
    let draw = result(&rig, &mut client, 2, "producer", last_id(&rig, "producer"));
    assert_eq!(draw["records"][0]["text"], "stale_run");
    assert_eq!(probe.queued.load(Ordering::SeqCst), 1);
    assert!(plugin_events(&rig).is_empty());
}

fn check_outcome(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    id: &str,
    result_id: u64,
    expected: &str,
) {
    let draw = result(rig, client, request, id, result_id);
    assert_eq!(draw["records"][0]["text"], expected, "{id}: {draw}");
}

fn refresh_id(rig: &PanelRig, id: &str) -> u64 {
    let refresh = rig.panels.refresh(&rig.space, id).unwrap();
    status(rig, id, |p| {
        p.run
            .as_ref()
            .and_then(|run| run.last_good.as_ref())
            .is_some_and(|good| good.generation == refresh.generation)
    })
    .run
    .unwrap()
    .last_good
    .unwrap()
    .result_id
}

#[test]
fn held_mailbox_expiry_and_close_do_not_consume_a_ring_cursor() {
    for (mode, expected) in [
        (LoaderMailbox::Read, "stale_run"),
        (LoaderMailbox::Close, "stopped"),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        bridge_plugin(&trust, EMIT_OUTCOME);
        let probe = Arc::new(BridgeProbe::default());
        *probe.mailbox.lock().unwrap() = LoaderMailbox::Hold;
        *probe.expire.lock().unwrap() = ExpireAt::Claim;
        let rig = probed_rig(
            &trust,
            &probe,
            EventLimits::default(),
            1,
            Arc::new(NoCliSources),
        );
        let mut client = rig.client();
        watch_panels(&mut client, &rig.space, 1);
        let seed = rig
            .panels
            .emit(&rig.space, "agent/seed", "{}", None)
            .unwrap()
            .unwrap();
        create(&rig, &trust, "producer", "build@1/log");
        assert!(wait_until(ANSWER_WAIT, || probe
            .queued
            .load(Ordering::SeqCst)
            == 1));
        *probe.mailbox.lock().unwrap() = mode;
        check_outcome(
            &rig,
            &mut client,
            2,
            "producer",
            last_id(&rig, "producer"),
            expected,
        );
        assert!(rig.events(&rig.space, Some(seed)).events.is_empty());
        if matches!(mode, LoaderMailbox::Close) {
            let id = refresh_id(&rig, "producer");
            check_outcome(&rig, &mut client, 3, "producer", id, "stopped");
            assert_eq!(
                probe.queued.load(Ordering::SeqCst),
                1,
                "closed mailbox took no new intent"
            );
            assert!(rig.events(&rig.space, Some(seed)).events.is_empty());
        } else {
            *probe.expire.lock().unwrap() = ExpireAt::Never;
            let id = refresh_id(&rig, "producer");
            check_outcome(&rig, &mut client, 3, "producer", id, "ok");
            let events = rig.events(&rig.space, Some(seed)).events;
            assert_eq!(events.len(), 1);
            assert_eq!(events[0].seq, seed.seq + 1);
        }
    }
}

#[test]
fn the_fifth_live_worker_gets_mailbox_backpressure_without_appending() {
    let trust = Arc::new(FixedHostTrust::new());
    bridge_plugin(&trust, EMIT_OUTCOME);
    let probe = Arc::new(BridgeProbe::default());
    *probe.mailbox.lock().unwrap() = LoaderMailbox::Hold;
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        5,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let seed = rig
        .panels
        .emit(&rig.space, "agent/seed", "{}", None)
        .unwrap()
        .unwrap();
    for index in 1..=4 {
        create(&rig, &trust, &format!("queued-{index}"), "build@1/log");
        assert!(wait_until(ANSWER_WAIT, || probe
            .queued
            .load(Ordering::SeqCst)
            == index));
    }
    create(&rig, &trust, "overflow", "build@1/log");
    check_outcome(
        &rig,
        &mut client,
        2,
        "overflow",
        last_id(&rig, "overflow"),
        "rate_limited",
    );
    assert!(rig.events(&rig.space, Some(seed)).events.is_empty());
    assert_eq!(probe.queued.load(Ordering::SeqCst), 4);
    *probe.mailbox.lock().unwrap() = LoaderMailbox::Read;
    for index in 1..=4 {
        let panel = format!("queued-{index}");
        check_outcome(
            &rig,
            &mut client,
            index + 2,
            &panel,
            last_id(&rig, &panel),
            "ok",
        );
    }
    let events = rig.events(&rig.space, Some(seed)).events;
    assert_eq!(events.len(), 4);
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, seed.seq + index as u64 + 1);
        assert_eq!(
            event.source,
            EventSource::Loader {
                panel: format!("queued-{}", index + 1)
            }
        );
    }
}

#[test]
fn dropping_the_reply_after_commit_keeps_the_event_without_retrying_it() {
    let trust = Arc::new(FixedHostTrust::new());
    bridge_plugin(&trust, EMIT_OUTCOME);
    let probe = Arc::new(BridgeProbe::default());
    probe.lose_receipt.store(true, Ordering::SeqCst);
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        1,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "producer", "build@1/log");
    check_outcome(
        &rig,
        &mut client,
        2,
        "producer",
        last_id(&rig, "producer"),
        "stopped",
    );
    let first = plugin_events(&rig);
    assert_eq!(first.len(), 1);
    assert_eq!(probe.queued.load(Ordering::SeqCst), 1);
    probe.lose_receipt.store(false, Ordering::SeqCst);
    check_outcome(
        &rig,
        &mut client,
        3,
        "producer",
        refresh_id(&rig, "producer"),
        "ok",
    );
    let events = plugin_events(&rig);
    assert_eq!(events.len(), 2);
    assert_eq!(events[0], first[0]);
    assert_eq!(events[1].seq, first[0].seq + 1);
    assert_eq!(probe.queued.load(Ordering::SeqCst), 2);
}

#[test]
fn the_panel_bucket_persists_across_runs_refills_and_retires_on_removal() {
    let trust = Arc::new(FixedHostTrust::new());
    bridge_plugin(
        &trust,
        r#"export default async ctx => {
        const result = [];
        for (let n = 0; n < 5; n++) {
            try { await ctx.events.emit("plugin/build/ready", {n}); result.push("ok"); }
            catch (e) { result.push(e.code); }
        }
        return {type:"combine/log@1",records:[{at:"2023-11-14T22:13:20.000Z",text:result.join(",")}]};
    }"#,
    );
    let probe = Arc::new(BridgeProbe::default());
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        1,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "producer", "build@1/log");
    check_outcome(
        &rig,
        &mut client,
        2,
        "producer",
        last_id(&rig, "producer"),
        "ok,ok,ok,ok,ok",
    );
    let first = plugin_events(&rig);
    assert_eq!(first.len(), 5);
    check_outcome(
        &rig,
        &mut client,
        3,
        "producer",
        refresh_id(&rig, "producer"),
        "rate_limited,rate_limited,rate_limited,rate_limited,rate_limited",
    );
    assert_eq!(plugin_events(&rig), first);

    probe.clock.advance(1_000);
    check_outcome(
        &rig,
        &mut client,
        4,
        "producer",
        refresh_id(&rig, "producer"),
        "ok,rate_limited,rate_limited,rate_limited,rate_limited",
    );
    assert_eq!(plugin_events(&rig).len(), 6);
    rig.panels.remove(&rig.space, "producer").unwrap();
    assert!(!rig
        .panels
        .plugin_panels(&rig.space)
        .unwrap()
        .iter()
        .any(|p| p.panel == "producer"));

    create(&rig, &trust, "producer", "build@1/log");
    check_outcome(
        &rig,
        &mut client,
        5,
        "producer",
        last_id(&rig, "producer"),
        "ok,ok,ok,ok,ok",
    );
    assert_eq!(plugin_events(&rig).len(), 11);
}

#[test]
fn the_view_beside_local_changes_publishes_nothing() {
    let trust = Arc::new(FixedHostTrust::new());
    let view = manifest(
        "build",
        "mine",
        json!({"title":"Mine","kind":"combine@1/branch-review","loader":"load.js"}),
        json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
    );
    let record = serde_json::to_string(&changed_file("placed", "")).unwrap();
    install(
        &trust,
        &view,
        &format!(
            r#"export default async ctx => {{
    const record = {record};
    record.path = "ok";
    try {{ await ctx.events.emit("plugin/build/ready", {{}}); }}
    catch (e) {{ record.path = e.code; }}
    return {{type:"combine/diff@1",records:[record]}};
}}"#
        ),
    );
    let git = Arc::new(FakeLocalChanges::default());
    let rig = PanelRig::with_config(PanelServerConfig {
        host_trust: Some(trust.clone()),
        local_changes: Some(git),
        ..Default::default()
    });
    rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let mut agent = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    agent.wait_loaded();
    let made = agent.tool(
        "create_panel",
        json!({"plugin":"combine@1/changes","id":"local","placement":"main"}),
    );
    assert!(!made.is_error, "{made:?}");
    rig.store.write_outside(
        &rig.space,
        "settings.json",
        json!({"version":1,"settings":{"git.reviews":"build@1/mine"}})
            .to_string()
            .into_bytes(),
    );
    let told = |client: &WireClient| {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if let DaemonMessage::ChangesReviews(told) =
                client.recv_within(left).expect("no changes_reviews")
            {
                if let Some(view) = told.view {
                    return view.plugin;
                }
            }
        }
    };
    let asked = loop {
        if let Some(hash) = told(&client).manifest_hash {
            break hash;
        }
    };
    trust.approve(&asked, &rig.space.0, REVIEWS_HANDLE, Default::default());
    let result_id = loop {
        if let Some(announced) = told(&client).announcement {
            break announced.result_id;
        }
    };
    let shown = result(&rig, &mut client, 2, REVIEWS_HANDLE, result_id);
    assert_eq!(shown["records"][0]["path"], "forbidden_topic");
    assert_eq!(plugin_events(&rig), []);
}

#[test]
fn a_loader_cannot_append_when_the_common_space_bucket_is_exhausted() {
    let trust = Arc::new(FixedHostTrust::new());
    bridge_plugin(&trust, EMIT_OUTCOME);
    let probe = Arc::new(BridgeProbe::default());
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits {
            appends_per_sec: 0,
            append_burst: 3,
            ..EventLimits::default()
        },
        1,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    assert!(rig
        .panels
        .emit(&rig.space, "agent/seed", "{}", None)
        .unwrap()
        .is_ok());
    for _ in 0..3 {
        if rig
            .panels
            .emit(&rig.space, "agent/seed", "{}", None)
            .unwrap()
            .is_err()
        {
            break;
        }
    }
    assert_eq!(
        rig.panels
            .emit(&rig.space, "agent/seed", "{}", None)
            .unwrap(),
        Err(combined::core::EmitRefusal::RateLimited)
    );
    let before = rig.events(&rig.space, None);
    create(&rig, &trust, "producer", "build@1/log");
    check_outcome(
        &rig,
        &mut client,
        2,
        "producer",
        last_id(&rig, "producer"),
        "rate_limited",
    );
    assert_eq!(rig.events(&rig.space, None), before);
}

#[test]
fn shared_first_and_later_pages_emit_receipts_without_refreshing_their_own_panel() {
    let trust = Arc::new(FixedHostTrust::new());
    let mut pages = panel(Some(TOPIC));
    pages["produces"] = json!("combine/row@1");
    pages["paging"] = json!({"mode":"append","key":"/key"});
    pages["columns"] = json!([{"id":"receipt","label":"Receipt","type":"text"}]);
    install(
        &trust,
        &manifest(
            "build",
            "pages",
            pages,
            json!({"ready":topic(json!({"type":"object","required":["key"]}), &["loader"])}),
        ),
        r#"export default async ctx => {
            const key = ctx.page.cursor ?? "first";
            const pending = ctx.events.emit("plugin/build/ready", {key});
            if (!Object.isFrozen(ctx.events) || !(pending instanceof Promise)) throw Error("API");
            const receipt = await pending;
            return {type:"combine/row@1", records:[{key,cells:{receipt:JSON.stringify(receipt)}}],
                    page:{next_cursor:key === "first" ? "second" : null,truncated:false}};
        }"#,
    );
    let rig = rig(&trust);
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "pages", "build@1/pages");
    let first = result(&rig, &mut client, 2, "pages", last_id(&rig, "pages"));
    let DaemonMessage::PageRequested(reply) = ask(
        &rig,
        &mut client,
        3,
        ClientMessage::RequestPage(RequestPage {
            request: RequestId(3),
            space: rig.space.0.clone(),
            panel: "pages".into(),
            cursor: "second".into(),
        }),
    ) else {
        unreachable!()
    };
    let PageRequestedOutcome::Published { result_id } = reply.outcome else {
        panic!("{reply:?}")
    };
    let second = result(&rig, &mut client, 4, "pages", result_id);
    let events = plugin_events(&rig);
    assert_eq!(events.len(), 2);
    let epoch = rig.events(&rig.space, None).epoch;
    for (event, (draw, key)) in events.iter().zip([(first, "first"), (second, "second")]) {
        assert_eq!(
            event.source,
            EventSource::Loader {
                panel: "pages".into()
            }
        );
        assert_eq!(event.provenance, Provenance::Automatic);
        assert_eq!(event.cause, None);
        assert_eq!(event.payload, json!({"key":key}).to_string());
        let receipt: Value =
            serde_json::from_str(draw["records"][0]["cells"]["receipt"].as_str().unwrap()).unwrap();
        assert_eq!(receipt, json!({"epoch":epoch,"seq":event.seq}));
    }
    assert_eq!(status(&rig, "pages", |_| true).run.unwrap().dropped, 0);
}

#[test]
fn a_catch_up_pages_emit_keeps_the_event_chain() {
    let trust = Arc::new(FixedHostTrust::new());
    let mut pages = panel(None);
    pages["refresh"] = json!({"on_event":[{"topic":"agent/update","schema":{"type":"object"}}]});
    pages["produces"] = json!("combine/row@1");
    pages["paging"] = json!({"mode":"append","key":"/key"});
    pages["columns"] = json!([{"id":"at","label":"At","type":"text"}]);
    install(
        &trust,
        &manifest(
            "build",
            "pages",
            pages,
            json!({"ready":topic(json!({"type":"object","required":["key"]}), &["loader"])}),
        ),
        r#"export default async ctx => {
            const key = ctx.page.cursor ?? "first";
            await ctx.events.emit("plugin/build/ready", {key});
            return {type:"combine/row@1", records:[{key,cells:{at:key}}],
                    page:{next_cursor:key === "first" ? "second" : null,truncated:false}};
        }"#,
    );
    let rig = rig(&trust);
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "pages", "build@1/pages");
    let first = last_id(&rig, "pages");
    let DaemonMessage::PageRequested(reply) = ask(
        &rig,
        &mut client,
        2,
        ClientMessage::RequestPage(RequestPage {
            request: RequestId(2),
            space: rig.space.0.clone(),
            panel: "pages".into(),
            cursor: "second".into(),
        }),
    ) else {
        unreachable!()
    };
    assert!(
        matches!(reply.outcome, PageRequestedOutcome::Published { .. }),
        "{reply:?}"
    );

    let trigger = rig
        .panels
        .emit(&rig.space, "agent/update", "{}", None)
        .unwrap()
        .unwrap();
    status(&rig, "pages", |p| {
        p.run
            .as_ref()
            .and_then(|run| run.last_good.as_ref())
            .is_some_and(|good| good.result_id != first)
    });

    let events = plugin_events(&rig);
    let keys: Vec<&str> = events.iter().map(|event| event.payload.as_str()).collect();
    assert_eq!(
        keys,
        [
            r#"{"key":"first"}"#,
            r#"{"key":"second"}"#,
            r#"{"key":"first"}"#,
            r#"{"key":"second"}"#
        ]
    );
    let chain = |event: &BusEvent| -> Vec<u64> {
        event.cause.as_ref().map_or_else(Vec::new, |cause| {
            cause.chain().iter().map(|ancestor| ancestor.seq).collect()
        })
    };
    let chains: Vec<Vec<u64>> = events.iter().map(chain).collect();
    assert_eq!(
        chains,
        [vec![], vec![], vec![trigger.seq], vec![trigger.seq]]
    );
}

#[test]
fn standalone_and_sampled_lines_deny_emit_even_with_plugin_attribution() {
    let script = r#"
        async function denied(ctx) {
            try { await ctx.events.emit(null, new Proxy({}, {
                ownKeys() { throw Error("authorization must precede reflection"); }
            })); }
            catch (e) { return `${e.name}:${e.code}`; }
            throw Error("unexpected emit");
        }
        export default async ctx => [{at:"2023-11-14T22:13:20.000Z",text:await denied(ctx)}];
        export async function onLines(ctx, lines) {
            return [{at:lines[0].at,text:await denied(ctx)}];
        }
    "#;
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &manifest(
            "build",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
        ),
        script,
    );
    let rig = rig(&trust);
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    mcp.wait_loaded();
    for mut args in [
        json!({}),
        json!({"plugin":"build"}),
        json!({"plugin":"build","lines":["sample"]}),
    ] {
        args["type"] = json!("combine/log@1");
        args["source"] = json!(script);
        let run = mcp.tool("run_loader", args);
        assert!(!run.is_error, "{:?}", run.body);
        assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
        assert_eq!(run.body["records"][0]["text"], "EventsError:not_approved");
    }
    assert!(plugin_events(&rig).is_empty());
}

#[test]
fn scheduled_dependent_load_refuses_before_inspecting_emit_arguments() {
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(Scope::Host, &[
        ("plugin.json", r#"{"version":1,"name":"build","release":"1.0.0","kinds":["choices","log"],
            "events":{"ready":{"description":"Build ready","schema":{"type":"object"},"emitters":["loader"]}},
            "panels":{"choices":{"title":"Choices","kind":"build@1/choices","loader":"choices.js"},
                      "log":{"title":"Log","kind":"build@1/log","reads":["build@1/choices"],"loader":"load.js"}}}"#),
        ("kinds/choices.json", r#"{"version":1,"title":"Choices",
            "record":"combine/log@1",
            "selection":{"sets":"selected","value":"/text","schema":{"type":"string"}},"view":{}}"#),
        ("kinds/log.json", r#"{"version":1,"title":"Log","record":"combine/log@1","view":{}}"#),
        ("choices.js", r#"export default () => [{at:"2023-11-14T22:13:20.000Z",text:"ready"}];"#),
        ("load.js", r#"export default async ctx => {
            try { await ctx.events.emit(null, new Proxy({}, {ownKeys() {throw Error("reflection");}})); }
            catch (e) { return {type:"combine/log@1",records:[],
                errors:[{source:"probe",code:"source_failed",message:`${e.name}:${e.code}:${ctx.state.selected}`} ]}; }
            throw Error("unexpected emit");
        }"#),
    ]);
    let rig = rig(&trust);
    create(&rig, &trust, "choices", "build@1/choices");
    create(&rig, &trust, "details", "build@1/log");
    let input = SelectionContext {
        state: BTreeMap::from([("selected".into(), json!("ready"))]),
        last: Some("selected".into()),
    };
    let mut dispatched = None;
    assert!(wait_until(ANSWER_WAIT, || {
        dispatched = rig
            .panels
            .refresh_selected(&rig.space, "details", Some(input.clone()))
            .ok();
        dispatched.is_some()
    }));
    let generation = dispatched.unwrap().generation;
    assert!(wait_until(ANSWER_WAIT, || {
        let selected = rig
            .panels
            .selected_status(
                &rig.space,
                "details",
                None,
                StatusSelector::Input(input.clone()),
            )
            .unwrap();
        let Some(last) = selected
            .scheduled
            .and_then(|p| p.run)
            .and_then(|r| r.last)
            .filter(|last| last.generation == generation)
        else {
            return false;
        };
        assert_eq!(last.code.as_deref(), Some("empty_with_errors"), "{last:?}");
        assert!(
            last.message
                .as_deref()
                .unwrap()
                .contains("EventsError:client_dependent:ready"),
            "{last:?}"
        );
        true
    }));
    assert!(plugin_events(&rig).is_empty());
}

#[test]
fn live_on_lines_cannot_emit_with_the_scheduled_loads_approval() {
    let trust = Arc::new(FixedHostTrust::new());
    let mut plugin = manifest(
        "build",
        "log",
        panel(None),
        json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
    );
    plugin["capabilities"] = json!({"cli":["tail"]});
    install(
        &trust,
        &plugin,
        r#"
        export default async ctx => {
            await ctx.events.emit("plugin/build/ready", {phase:"base"});
            ctx.cli.stream("tail", {});
            return [];
        }
        export async function onLines(ctx, lines) {
            try { await ctx.events.emit("plugin/build/ready", {phase:"live"}); }
            catch(e) { return [{at:lines[0].at,text:`${lines[0].text}:${e.name}:${e.code}`}]; }
            throw Error("unexpected emit");
        }
    "#,
    );
    let settings = Arc::new(FixedSettings::loaded(&approve_all(
        r#"{"version":1,"cli":[{"label":"tail","program":"/usr/bin/tail","mode":"stream"}]}"#,
    )));
    let wall = Arc::new(FakeWallClock::new(START_WALL_MS));
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: settings.clone(),
        runner: Arc::new(FakeSourceRunner::new()),
        mcp_runner: Arc::new(NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(FakeMonotonic::new(0)),
        wall: wall.clone(),
    }));
    let streams = Arc::new(FakeStreamRunner::new());
    let rig = PanelRig::with_config(PanelServerConfig {
        host_trust: Some(trust),
        settings: Some(settings),
        sources: Some(sources),
        stream_runner: Some(streams.clone()),
        stream_lane: Some(build_lane(wall)),
        ..Default::default()
    });
    rig.spawn_terminal();
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    mcp.wait_loaded();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let made = mcp.tool("create_panel", json!({"plugin":"build@1/log"}));
    assert!(!made.is_error, "{:?}", made.body);
    assert!(
        streams.wait_for_starts(1),
        "{:?}",
        mcp.tool("panel_status", json!({"panel":made.body["panel"]}))
            .body
    );
    streams.feed(
        0,
        StreamLine {
            bytes: b"line".to_vec(),
            cut: false,
        },
    );
    let deadline = Instant::now() + ANSWER_WAIT;
    let appended = loop {
        let message = client
            .recv_within(deadline.saturating_duration_since(Instant::now()))
            .expect("expected a line from the real stream lane");
        if let DaemonMessage::PanelResultAppend(append) = message {
            break append;
        }
    };
    assert_eq!(appended.panel, made.body["panel"]);
    let records: Value = serde_json::from_str(appended.records.as_str()).unwrap();
    assert_eq!(records[0]["text"], "line:EventsError:not_approved");
    let events = plugin_events(&rig);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].payload, r#"{"phase":"base"}"#);
}

struct HeldCall {
    args: Option<String>,
    release: mpsc::Sender<()>,
}

struct HoldSource(mpsc::Sender<HeldCall>);

const HOLD_SOURCE_WAIT: Duration = Duration::from_secs(5);

impl CliSources for HoldSource {
    fn run(&self, call: CliCall) -> CliAnswer {
        assert_eq!(call.label, "hold");
        let (release, wait) = mpsc::channel();
        if self
            .0
            .send(HeldCall {
                args: call.args,
                release,
            })
            .is_err()
            || wait.recv_timeout(HOLD_SOURCE_WAIT).is_err()
        {
            return CliAnswer::denied();
        }
        CliAnswer::value(
            "hold",
            CliValue::Json("null".into()),
            START_WALL_MS,
            TraceOutcome::Ok,
        )
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

const EMITTER: &str = r#"export default async ctx => {
    await ctx.cli.run("hold");
    await ctx.events.emit("plugin/build/ready", {n:7});
    return [];
}"#;

fn emitter(schema: Value) -> Value {
    let mut plugin = manifest(
        "build",
        "log",
        panel(None),
        json!({"ready":topic(schema, &["loader","agent"])}),
    );
    plugin["capabilities"] = json!({"cli":["hold"]});
    plugin
}

fn paused_catalogue_change(change: Option<Value>, restore_before_scan: bool) {
    let trust = Arc::new(FixedHostTrust::new());
    let original = emitter(json!({"type":"object","properties":{"n":{"type":"integer"}}}));
    let original_hash = install(&trust, &original, EMITTER);
    let mut listeners = manifest("sink", "exact", panel(Some(TOPIC)), Value::Null);
    listeners["panels"]["prefix"] = panel(Some("plugin/build/*"));
    install(
        &trust,
        &listeners,
        r#"export default ctx => ({type:"combine/log@1",records:[{
      at:"2023-11-14T22:13:20.000Z",
      text:JSON.stringify({
          on:ctx.events.on("plugin/build/ready", e=>e.seq) ?? null,
          recent:ctx.events.recent(["plugin/build/ready"]).map(e=>e.payload.n),
      }),
    }]});"#,
    );
    let (entries, at_hold) = mpsc::channel();
    let rig = PanelRig::with_config(PanelServerConfig {
        host_trust: Some(trust.clone()),
        sources: Some(Arc::new(HoldSource(entries))),
        ..Default::default()
    });
    let terminal = rig.spawn_terminal();
    rig.control.set_group(
        &terminal,
        Some(TermGroup {
            key: "build".into(),
            space_name: None,
            tab_name: None,
        }),
    );
    rig.wait_listed(Path::new(&rig.space.0));
    for id in ["exact", "prefix"] {
        create(&rig, &trust, id, &format!("sink@1/{id}"));
        last_id(&rig, id);
    }
    rig.store.write_outside(&rig.space, "panels/feed/panel.json", json!({
        "version":1, "title":"Feed", "plugin":"combine@1/events", "params":{"topics":"plugin/build/*"}
    }).to_string().into_bytes());
    let feed = last_id(&rig, "feed");

    create(&rig, &trust, "producer", "build@1/log");
    let release = at_hold.recv_timeout(ANSWER_WAIT).unwrap().release;
    let other = rig.dir.path().join("other");
    fs::create_dir_all(other.join(".git")).unwrap();
    rig.control.set_foreground_cwd(&terminal, other.to_str());
    rig.wait_terminal_in_space(&terminal, &SpaceId(other.to_str().unwrap().into()));
    assert!(wait_until(ANSWER_WAIT, || rig
        .panels
        .inactive_spaces()
        .unwrap()
        .contains(&rig.space)));
    let before: Vec<_> = ["exact", "prefix", "feed"]
        .iter()
        .map(|id| status(&rig, id, |_| true).run.unwrap().generation)
        .collect();

    release.send(()).unwrap();
    last_id(&rig, "producer");
    let old = plugin_events(&rig).pop().unwrap();
    let old_cursor = EventCursor {
        epoch: rig.events(&rig.space, None).epoch.unwrap(),
        seq: old.seq,
    };
    match change {
        Some(schema) => {
            let hash = install(&trust, &emitter(schema), EMITTER);
            status(&rig, "producer", |p| {
                p.plugin.hash.as_deref() == Some(&hash)
            });
        }
        None => {
            trust.uninstall(&Scope::Host, "build");
            status(&rig, "producer", |p| p.plugin.hash.is_none());
        }
    }
    if restore_before_scan {
        install(&trust, &original, EMITTER);
        status(&rig, "producer", |p| {
            p.plugin.hash.as_deref() == Some(&original_hash)
        });
    }
    assert!(rig.panels.inactive_spaces().unwrap().contains(&rig.space));
    rig.control
        .set_foreground_cwd(&terminal, Some(&rig.space.0));
    rig.wait_terminal_in_space(&terminal, &rig.space);
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    if restore_before_scan {
        for id in ["exact", "prefix", "feed"] {
            let matched = status(&rig, id, |p| {
                p.run.as_ref().unwrap().last_good.as_ref().unwrap().event == Some(old_cursor)
            });
            assert_eq!(matched.run.unwrap().dropped, 0);
        }
        let read = result(&rig, &mut client, 2, "exact", last_id(&rig, "exact"));
        assert_eq!(
            read["records"][0]["text"],
            json!({"on":old.seq,"recent":[7]}).to_string()
        );
        return;
    }

    let unchanged = || {
        for (id, generation) in ["exact", "prefix", "feed"].iter().zip(&before) {
            let run = status(&rig, id, |_| true).run.unwrap();
            assert_eq!(run.generation, *generation, "{id}: an obsolete event fired");
            assert_eq!(run.dropped, 0, "{id}: an obsolete event counted as a drop");
        }
    };
    unchanged();
    let refresh = rig.panels.refresh(&rig.space, "prefix").unwrap();
    let history = status(&rig, "prefix", |p| {
        p.run
            .as_ref()
            .unwrap()
            .last_good
            .as_ref()
            .unwrap()
            .generation
            == refresh.generation
    })
    .run
    .unwrap()
    .last_good
    .unwrap();
    let drawn = result(&rig, &mut client, 2, "prefix", history.result_id);
    assert_eq!(drawn["records"][0]["text"], r#"{"on":null,"recent":[7]}"#);
    let refresh = rig.panels.refresh(&rig.space, "feed").unwrap();
    let history = status(&rig, "feed", |p| {
        p.run
            .as_ref()
            .unwrap()
            .last_good
            .as_ref()
            .unwrap()
            .generation
            == refresh.generation
    })
    .run
    .unwrap()
    .last_good
    .unwrap();
    assert_ne!(history.result_id, feed);
    let draw = result(&rig, &mut client, 3, "feed", history.result_id);
    assert_eq!(draw["records"][0]["source"], TOPIC);
    assert_eq!(
        draw["records"][0]["text"],
        format!("panel producer sent {TOPIC} \u{2014} text from another program: n: 7")
    );

    install(&trust, &original, EMITTER);
    status(&rig, "producer", |p| {
        p.plugin.hash.as_deref() == Some(&original_hash)
    });
    assert_eq!(
        status(&rig, "exact", |_| true).run.unwrap().generation,
        before[0]
    );
    // An eligible event still fires without inheriting gate drops from skipped history.
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    let emit = mcp.tool("emit_event", json!({"topic":TOPIC,"payload":{"n":8}}));
    assert!(!emit.is_error, "{:?}", emit.body);
    let seq = emit.body["cursor"]["seq"].as_u64().unwrap();
    for id in ["exact", "prefix", "feed"] {
        status(&rig, id, |p| {
            p.run
                .as_ref()
                .unwrap()
                .last_good
                .as_ref()
                .unwrap()
                .event
                .is_some_and(|event| event.seq == seq)
        });
    }
}

#[test]
fn paused_triggers_skip_removed_or_obsolete_topics_but_explicit_reads_keep_history() {
    paused_catalogue_change(None, false);
    paused_catalogue_change(
        Some(json!({"type":"object","properties":{"n":{"type":"string"}}})),
        false,
    );
}

#[test]
fn restoring_the_same_schema_before_scan_can_still_refresh_paused_panels() {
    paused_catalogue_change(
        Some(json!({"type":"object","properties":{"n":{"type":"string"}}})),
        true,
    );
}

#[test]
fn scheduled_emit_uses_reported_data_descriptors_and_checks_the_detached_schema() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &emitter(json!({
            "type":"object",
            "properties":{"s":{"type":"string"}},
            "required":["s"],
            "additionalProperties":false,
        })),
        r#"
        export default async ctx => {
            const topic = "plugin/build/ready";
            const map = Object.setPrototypeOf(new Map([["entry", "not own data"]]), null);
            map.s = "own map field";
            function reported(s) {
                return new Proxy({s:"target", hidden:true}, {
                    getPrototypeOf() { return null; },
                    ownKeys() { return ["s"]; },
                    getOwnPropertyDescriptor() {
                        return {value:s, enumerable:true, configurable:true};
                    },
                    get() { throw Error("the payload was read directly"); },
                });
            }
            async function verdict(payload) {
                try { return await ctx.events.emit(topic, payload); }
                catch (e) { return e.code; }
            }
            const answers = [
                await verdict(map),
                await verdict(reported("reported field")),
                await verdict(reported(42)),
                await verdict(Object.setPrototypeOf(new Map([["s", "internal"]]), null)),
            ];
            return {type:"combine/log@1",records:[{at:"2023-11-14T22:13:20.000Z",text:JSON.stringify(answers)}]};
        }
        "#,
    );
    let probe = Arc::new(BridgeProbe::default());
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        1,
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let seed = rig
        .panels
        .emit(&rig.space, "agent/seed", "{}", None)
        .unwrap()
        .unwrap();
    create(&rig, &trust, "producer", "build@1/log");
    let draw = result(&rig, &mut client, 2, "producer", last_id(&rig, "producer"));
    let answers: Value =
        serde_json::from_str(draw["records"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        answers,
        json!([
            {"epoch":seed.epoch,"seq":seed.seq + 1},
            {"epoch":seed.epoch,"seq":seed.seq + 2},
            "invalid_payload",
            "invalid_payload"
        ])
    );
    assert_eq!(
        probe.queued.load(Ordering::SeqCst),
        4,
        "both schema refusals reached the daemon"
    );
    let events = rig.events(&rig.space, Some(seed)).events;
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].payload.as_str(), r#"{"s":"own map field"}"#);
    assert_eq!(events[1].payload.as_str(), r#"{"s":"reported field"}"#);
}

fn assert_reflection_stopped(trap: &str, limits: LoaderLimits, code: &str, message: &str) {
    let trust = Arc::new(FixedHostTrust::new());
    let mut plugin = emitter(json!({"type":"object"}));
    plugin["panels"]["next"] = panel(None);
    plugin["panels"]["next"]["loader"] = json!("next.js");
    let script = format!(
        r#"export default async ctx => {{
            const payload = new Proxy({{s:"valid if reflection finishes"}}, {{
                ownKeys() {{
                    {trap}
                    return ["s"];
                }},
            }});
            await ctx.events.emit("plugin/build/ready", payload);
            return [];
        }}"#
    );
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &plugin.to_string()),
            ("load.js", &script),
            ("next.js", EMIT_OUTCOME),
        ],
    );
    let probe = Arc::new(BridgeProbe::default());
    let rig = probed_rig_with_shape(
        &trust,
        &probe,
        EventLimits::default(),
        EngineShape {
            workers: 1,
            scheduled_places: 1,
            ..EngineShape::loaders_with(limits)
        },
        Arc::new(NoCliSources),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let seed = rig
        .panels
        .emit(&rig.space, "agent/seed", "{}", None)
        .unwrap()
        .unwrap();
    create(&rig, &trust, "producer", "build@1/log");
    let run = status(&rig, "producer", |p| {
        p.run.as_ref().is_some_and(|run| run.last.is_some())
    })
    .run
    .unwrap();
    let last = run.last.unwrap();
    assert_eq!(last.code.as_deref(), Some(code), "{last:?}");
    assert_eq!(last.message.as_deref(), Some(message));
    assert!(run.last_good.is_none());
    assert_eq!(probe.queued.load(Ordering::SeqCst), 0);
    assert!(rig.events(&rig.space, Some(seed)).events.is_empty());

    create(&rig, &trust, "next", "build@1/next");
    check_outcome(&rig, &mut client, 2, "next", last_id(&rig, "next"), "ok");
    let events = rig.events(&rig.space, Some(seed)).events;
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].seq, seed.seq + 1);
    assert_eq!(
        events[0].source,
        EventSource::Loader {
            panel: "next".into()
        }
    );
    assert_eq!(probe.queued.load(Ordering::SeqCst), 1);
}

#[test]
fn the_loader_deadline_interrupts_proxy_reflection_without_appending() {
    // Finish eventually even without the VM interrupt, but after the watchdog's grace.
    assert_reflection_stopped(
        "const until = Date.now() + 2500; while (Date.now() < until) {}",
        LoaderLimits {
            time_limit: Duration::from_millis(500),
            ..LoaderLimits::default()
        },
        "time_limit",
        "the loader ran past the time limit (500ms) and was stopped",
    );
}

#[test]
fn the_loader_heap_cap_stops_proxy_reflection_without_appending() {
    assert_reflection_stopped(
        "const retained = []; for (let i = 0; i < 12; i++) retained.push(new Array(100000).fill(i));",
        LoaderLimits {
            time_limit: Duration::from_secs(5),
            memory_limit: 8 * 1024 * 1024,
            ..LoaderLimits::default()
        },
        "memory_limit",
        "the loader needed more than the 8388608-byte memory limit and was stopped",
    );
}

#[test]
fn scheduled_emit_copies_bounded_json_and_debits_only_authorized_attempts() {
    let trust = Arc::new(FixedHostTrust::new());
    let declarations = json!({
        "ready":topic(json!({"type":"object","required":["s"]}), &["loader"]),
        "other":topic(json!({"type":"object"}), &["loader"]),
        "agent":topic(json!({"type":"object"}), &["agent"]),
    });
    install(
        &trust,
        &manifest("build", "log", panel(None), declarations),
        r#"
        export default async ctx => {
            const ready = "plugin/build/ready";
            async function verdict(payload, topic = ready) {
                try { await ctx.events.emit(topic, payload); return "ok"; }
                catch (e) {
                    if (e.name !== "EventsError") throw e;
                    return e.code;
                }
            }
            let touched = false;
            const accessor = {get s() { touched = true; return "getter"; }};
            const jsonHook = {s:"hook", toJSON() { touched = true; return {}; }};
            const sparse = [1,,3];
            const extended = Object.assign([1], {extra:true});
            const misleadingArray = new Proxy([1], {ownKeys() { return ["length", "extra"]; }});
            const cycle = {}; cycle.self = cycle;
            let depth = {};
            for (let i = 1; i < 33; i++) depth = {child:depth};
            let inner;
            const reentrant = new Proxy({s:"outer"}, {
                ownKeys() { inner = verdict({s:"inner"}); return ["s"]; }
            });
            for (const bad of [
                accessor, jsonHook, null, [], {a:undefined}, {a:-0}, {a:Infinity}, {a:NaN},
                {a:1n}, {a:Symbol()}, {[Symbol()]:1}, {a:sparse}, {a:extended}, {a:misleadingArray},
                new Date(), cycle, depth, {s:"\ud800"},
                new Proxy({}, {ownKeys() {throw Error("meta trap");}}), reentrant,
            ]) {
                const code = await verdict(bad);
                if (code !== "invalid_payload") throw Error(`bad payload resolved as ${code}`);
            }
            if (touched || await inner !== "invalid_payload") throw Error("unsafe extraction");
            for (const s of ["€".repeat(5460), "\u0000".repeat(2730)]) {
                if (await verdict({s}) !== "payload_too_large") throw Error("escaped UTF-8 size");
            }
            const json = Object.create(null);
            json.s = "x".repeat(16376);
            json.toJSON = "JSON data";
            if (await verdict(json) !== "payload_too_large") throw Error("exact cap with a key");
            delete json.toJSON;
            const answers = [
                await verdict({}, "plugin/build.*"),
                await verdict({}, "plugin/build/missing"),
                await verdict({}, "plugin/build/agent"),
                await verdict({}, "plugin/foreign/ready"),
                await verdict({}), // schema refusal uses a panel debit
                await verdict(json), await verdict({s:"next"}),
                await verdict({phase:"other"}, "plugin/build/other"),
                await verdict({s:"last"}), await verdict({s:"beyond-burst"}),
            ];
            // Unknown topics count toward the sixteen attempts but use no panel token.
            while (answers.length < 18) answers.push(await verdict({}, "plugin/build/missing"));
            return {type:"combine/log@1",records:[{at:"2023-11-14T22:13:20.000Z",text:JSON.stringify(answers)}]};
        }
    "#,
    );
    install(
        &trust,
        &manifest(
            "foreign",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
        ),
        "export default () => [];",
    );
    let rig = rig(&trust);
    create(&rig, &trust, "producer", "build@1/log");
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    let run = status(&rig, "producer", |p| {
        p.run.as_ref().is_some_and(|r| r.last.is_some())
    })
    .run
    .unwrap();
    assert!(run.last_good.is_some(), "{:?}", run.last);
    let draw = result(
        &rig,
        &mut client,
        2,
        "producer",
        run.last_good.unwrap().result_id,
    );
    let actual: Value = serde_json::from_str(draw["records"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(
        actual,
        json!([
            "invalid_arguments",
            "unknown_topic",
            "forbidden_topic",
            "forbidden_topic",
            "invalid_payload",
            "ok",
            "ok",
            "ok",
            "ok",
            "rate_limited",
            "unknown_topic",
            "unknown_topic",
            "unknown_topic",
            "unknown_topic",
            "unknown_topic",
            "unknown_topic",
            "unknown_topic",
            "rate_limited"
        ])
    );
    let events = plugin_events(&rig);
    assert_eq!(events.len(), 4);
    assert_eq!(events[0].payload.len(), 16_384);
    assert_eq!(events[3].seq - events[0].seq, 3);
}

#[test]
fn captured_cause_survives_eviction_and_hop_five_is_refused_without_undoing_appends() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &manifest(
            "build",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object"}), &["agent"])}),
        ),
        "export default () => [];",
    );
    for hop in 1..=5 {
        let name = format!("step{hop}");
        let parent = if hop == 1 {
            TOPIC.to_owned()
        } else {
            format!("plugin/step{}/ready", hop - 1)
        };
        let mut plugin = manifest(
            &name,
            "log",
            panel(Some(&parent)),
            json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
        );
        if hop == 1 {
            plugin["capabilities"] = json!({"cli":["hold"]});
        }
        let hold = if hop == 1 {
            "await ctx.cli.run('hold');"
        } else {
            ""
        };
        install(
            &trust,
            &plugin,
            &format!(
                r#"
            export default async ctx => {{
                if (ctx.event === null) return [];
                {hold}
                try {{ await ctx.events.emit("plugin/{name}/ready", {{hop:{hop}}}); }}
                catch (e) {{ return {{type:"combine/log@1",records:[],
                    errors:[{{source:"probe",code:"source_failed",message:e.code}}]}}; }}
                if ({hop} === 1) throw Error("after append");
                return [];
            }}
        "#
            ),
        );
    }
    let (entries, at_hold) = mpsc::channel();
    let rig = PanelRig::with_config(PanelServerConfig {
        host_trust: Some(trust.clone()),
        sources: Some(Arc::new(HoldSource(entries))),
        options: ServeOptions {
            events: EventLimits {
                ring_events: 6,
                ..EventLimits::default()
            },
            ..Default::default()
        },
        ..Default::default()
    });
    rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    for hop in 1..=5 {
        let id = format!("step{hop}");
        create(&rig, &trust, &id, &format!("{id}@1/log"));
        last_id(&rig, &id);
    }
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    let seed = mcp.tool("emit_event", json!({"topic":TOPIC,"payload":{}}));
    assert!(!seed.is_error, "{:?}", seed.body);
    let root = seed.body["cursor"]["seq"].as_u64().unwrap();
    let release = at_hold.recv_timeout(ANSWER_WAIT).unwrap().release;
    for n in 0..6 {
        rig.panels
            .emit(
                &rig.space,
                "agent/eviction",
                &json!({"n":n}).to_string(),
                None,
            )
            .unwrap()
            .unwrap();
    }
    assert!(
        plugin_events(&rig).is_empty(),
        "the captured root should have left the ring"
    );
    release.send(()).unwrap();
    let last = status(&rig, "step5", |p| {
        p.run
            .as_ref()
            .unwrap()
            .last
            .as_ref()
            .unwrap()
            .event
            .is_some()
    })
    .run
    .unwrap()
    .last
    .unwrap();
    assert_eq!(last.code.as_deref(), Some("empty_with_errors"), "{last:?}");
    assert!(
        last.message.as_deref().unwrap().contains("loop_limit"),
        "{last:?}"
    );
    let step_one = status(&rig, "step1", |p| {
        p.run
            .as_ref()
            .unwrap()
            .last
            .as_ref()
            .unwrap()
            .event
            .is_some()
    })
    .run
    .unwrap()
    .last
    .unwrap();
    assert_eq!(step_one.code.as_deref(), Some("loader_error"));
    let events = plugin_events(&rig);
    assert_eq!(
        events.len(),
        4,
        "the failed run's append stands, but hop five appends nothing"
    );
    let mut chain = vec![(root, TOPIC.to_owned())];
    for (i, event) in events.iter().enumerate() {
        assert_eq!(event.topic, format!("plugin/step{}/ready", i + 1));
        let cause = event.cause.as_ref().unwrap();
        assert_eq!(
            cause
                .chain()
                .iter()
                .map(|a| (a.seq, a.topic.clone()))
                .collect::<Vec<_>>(),
            chain
        );
        chain.push((event.seq, event.topic.clone()));
    }
}

#[derive(Debug, Clone, Copy)]
enum Revoke {
    Approval,
    Install,
    Supersede,
    EqualLock,
    PendingSettings,
}

fn revoke_before_emit(revoke: Revoke) {
    use combined::ports::HostTrust;

    const LOCK: &str = "plugins.lock.json";
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &emitter(json!({"type":"object"})),
        r#"
        export default async ctx => {
            await ctx.cli.run("hold", {stage:"start"});
            let result = "ok";
            try { await ctx.events.emit("plugin/build/ready", {bad:"must not be appended"}); }
            catch (e) { result = e.code; }
            await ctx.cli.run("hold", {result});
            return [];
        }
    "#,
    );
    let (entries, at_hold) = mpsc::channel();
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        host_trust: Some(trust.clone()),
        sources: Some(Arc::new(HoldSource(entries))),
        ..Default::default()
    });
    if matches!(revoke, Revoke::EqualLock) {
        rig.store
            .write_quiet(&rig.space, LOCK, br#"{"version":1,"plugins":{}}"#.to_vec());
    }
    rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    let reads = settled_read_count(&rig.store, &rig.space, LOCK, 2);
    create(&rig, &trust, "producer", "build@1/log");
    let first = at_hold.recv_timeout(ANSWER_WAIT).unwrap();
    assert_eq!(first.args.as_deref(), Some(r#"{"stage":"start"}"#));

    let mut pending_settings = None;
    match revoke {
        Revoke::Approval => {
            let snapshot = trust.current();
            let file = TrustFile::empty()
                .with_install(snapshot.plugins[0].install.clone())
                .unwrap();
            trust.set(file, snapshot.plugins.as_ref().clone());
            status(&rig, "producer", |p| {
                p.state == combine_protocol::PanelState::Untrusted
            });
        }
        Revoke::Supersede => {
            rig.panels.refresh(&rig.space, "producer").unwrap();
        }
        Revoke::Install => {
            trust.uninstall(&Scope::Host, "build");
            status(&rig, "producer", |p| p.plugin.hash.is_none());
        }
        Revoke::EqualLock => {
            rig.store
                .write_outside(&rig.space, LOCK, br#"{"version":1,"plugins":{}}"#.to_vec());
            settled_read_count(&rig.store, &rig.space, LOCK, reads + 1);
        }
        Revoke::PendingSettings => {
            let file = "settings.json";
            pending_settings = Some(store.stall(&rig.space, file));
            rig.store
                .write_outside(&rig.space, file, br#"{"version":1,"settings":{}}"#.to_vec());
            assert!(
                wait_until(ANSWER_WAIT, || store.entered()),
                "the settings read never started"
            );
        }
    }
    first.release.send(()).unwrap();
    let mut replacement = None;
    let outcome = loop {
        let arrived = at_hold.recv_timeout(ANSWER_WAIT).unwrap();
        if arrived.args.as_deref() == Some(r#"{"stage":"start"}"#) {
            assert!(
                matches!(revoke, Revoke::Supersede) && replacement.is_none(),
                "{revoke:?}"
            );
            replacement = Some(arrived);
        } else {
            break arrived;
        }
    };
    assert_eq!(
        outcome.args.as_deref(),
        Some(r#"{"result":"stale_run"}"#),
        "{revoke:?}"
    );
    assert!(plugin_events(&rig).is_empty());
    outcome.release.send(()).unwrap();
    drop(replacement);
    drop(pending_settings);
}

#[test]
fn held_quickjs_callbacks_cannot_emit_after_revocation_or_known_input_changes() {
    for revoke in [
        Revoke::Approval,
        Revoke::Install,
        Revoke::Supersede,
        Revoke::EqualLock,
        Revoke::PendingSettings,
    ] {
        revoke_before_emit(revoke);
    }
}

#[test]
fn removing_a_panel_with_an_intent_queued_refuses_that_live_worker() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &emitter(json!({"type":"object"})),
        r#"
        export default async ctx => {
            let result = "ok";
            try { await ctx.events.emit("plugin/build/ready", {}); }
            catch (e) { result = e.code; }
            await ctx.cli.run("hold", {result});
            return [];
        }
    "#,
    );
    let probe = Arc::new(BridgeProbe::default());
    *probe.mailbox.lock().unwrap() = LoaderMailbox::Hold;
    let (entries, at_hold) = mpsc::channel();
    let rig = probed_rig(
        &trust,
        &probe,
        EventLimits::default(),
        1,
        Arc::new(HoldSource(entries)),
    );
    create(&rig, &trust, "producer", "build@1/log");
    assert!(wait_until(ANSWER_WAIT, || probe
        .queued
        .load(Ordering::SeqCst)
        == 1));
    rig.panels.remove(&rig.space, "producer").unwrap();
    *probe.mailbox.lock().unwrap() = LoaderMailbox::Read;
    let after = at_hold.recv_timeout(ANSWER_WAIT).unwrap();
    assert_eq!(after.args.as_deref(), Some(r#"{"result":"stale_run"}"#));
    assert!(plugin_events(&rig).is_empty());
    after.release.send(()).unwrap();
}

#[test]
fn an_admitted_consumer_sees_its_captured_trigger_after_the_declaration_is_removed() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        &manifest(
            "build",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object","required":["n"]}), &["agent"])}),
        ),
        "export default () => [];",
    );
    let mut subscriber = manifest("sink", "log", panel(Some(TOPIC)), Value::Null);
    subscriber["capabilities"] = json!({"cli":["hold"]});
    subscriber["panels"]["blocker"] = panel(None);
    subscriber["panels"]["blocker"]["loader"] = json!("hold.js");
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &subscriber.to_string()),
            (
                "hold.js",
                "export default async ctx => { await ctx.cli.run('hold'); return []; };",
            ),
            (
                "load.js",
                r#"export default ctx => {
            if (ctx.event === null) return [];
            const event = ctx.event;
            const text = ctx.events.on("plugin/build/ready", actual =>
                JSON.stringify({same:actual === event, seq:actual.seq, payload:actual.payload}));
            return {type:"combine/log@1",records:[{at:"2023-11-14T22:13:20.000Z",text}]};
        }"#,
            ),
        ],
    );
    let (entries, at_hold) = mpsc::channel();
    let rig = probed_rig(
        &trust,
        &Arc::new(BridgeProbe::default()),
        EventLimits::default(),
        1,
        Arc::new(HoldSource(entries)),
    );
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    create(&rig, &trust, "sink", "sink@1/log");
    last_id(&rig, "sink");
    create(&rig, &trust, "blocker", "sink@1/blocker");
    let blocker = at_hold.recv_timeout(ANSWER_WAIT).unwrap();
    let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    let emit = mcp.tool("emit_event", json!({"topic":TOPIC,"payload":{"n":42}}));
    assert!(!emit.is_error, "{:?}", emit.body);
    let seq = emit.body["cursor"]["seq"].as_u64().unwrap();
    let admitted = status(&rig, "sink", |p| p.run.as_ref().is_some_and(|r| r.queued))
        .run
        .unwrap();
    assert!(!admitted.running);

    trust.uninstall(&Scope::Host, "build");
    assert!(wait_until(ANSWER_WAIT, || {
        // Until the uninstall lands this probe fails schema validation without appending.
        let refused = mcp.tool("emit_event", json!({"topic":TOPIC,"payload":{}}));
        refused.is_error && refused.code() == "unknown_topic"
    }));
    let held = status(&rig, "sink", |_| true).run.unwrap();
    assert!(held.queued && held.generation == admitted.generation);
    blocker.release.send(()).unwrap();
    let landed = status(&rig, "sink", |p| {
        p.run
            .as_ref()
            .and_then(|r| r.last_good.as_ref())
            .and_then(|g| g.event)
            .is_some_and(|c| c.seq == seq)
    })
    .run
    .unwrap();
    assert_eq!(landed.generation, held.generation);
    let result_id = landed.last_good.unwrap().result_id;
    let draw = result(&rig, &mut client, 2, "sink", result_id);
    assert!(
        draw["records"][0]["text"].is_string(),
        "the captured trigger did not reach QuickJS: {draw}"
    );
    let captured: Value =
        serde_json::from_str(draw["records"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(captured, json!({"same":true,"seq":seq,"payload":{"n":42}}));
}

#[test]
fn prompt_delivery_keeps_historical_loader_source_and_does_not_self_filter_its_payload() {
    const APP: &str = "combinetest";
    let trust = Arc::new(FixedHostTrust::new());
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let rig = PanelRig::with_config_and_backend(
        PanelServerConfig {
            options: ServeOptions {
                extra_verified_apps: vec![APP.into()],
                ..wire_options()
            },
            host_trust: Some(trust.clone()),
            ..Default::default()
        },
        backend,
    );
    let terminal = rig.spawn_terminal();
    rig.wait_listed(Path::new(&rig.space.0));
    let agent = |state| AgentStatus {
        app: Some(APP.into()),
        ..AgentStatus::new(state)
    };
    rig.control
        .set_agent(&terminal, Some(agent(AgentState::Blocked)));
    let mut mcp = McpWire::open(&rig, terminal_caller(&rig, &terminal), Era::Legacy);
    mcp.wait_loaded();
    let subscribed = mcp.tool("subscribe_events", json!({"topics":["plugin/build/*"]}));
    assert!(!subscribed.is_error, "{:?}", subscribed.body);
    install(
        &trust,
        &manifest(
            "build",
            "log",
            panel(None),
            json!({"ready":topic(json!({"type":"object"}), &["loader"])}),
        ),
        &format!(
            r#"export default async ctx => {{
            await ctx.events.emit("plugin/build/ready", {{terminal:{},n:42}});
            return [];
        }}"#,
            json!(terminal)
        ),
    );
    create(&rig, &trust, "producer", "build@1/log");
    last_id(&rig, "producer");
    assert!(rig.control.prompts().is_empty());
    let mut event = plugin_events(&rig).pop().unwrap();
    assert_eq!(
        event.source_json(),
        r#"{"type":"loader","panel":"producer"}"#
    );
    assert_eq!(event_from(&event), None);
    trust.uninstall(&Scope::Host, "build");
    status(&rig, "producer", |p| p.plugin.hash.is_none());
    rig.control
        .set_agent(&terminal, Some(agent(AgentState::Working)));
    let prompts = rig.wait_prompts(1);
    let text = &prompts[0].text;
    assert!(
        text.contains(r#"loader "producer""#) && text.contains(r#""n":42"#),
        "{text}"
    );

    event.source = EventSource::Loader {
        panel: format!("line\n\"\u{1b}{}", "€".repeat(1000)),
    };
    let line = event_line(&event, 512, combined::core::Dollar::Plain);
    assert!(line.contains(r#"loader "line\n\"\u001b"#), "{line}");
    assert!(!line.contains('\n') && !line.contains('\u{1b}'));
    assert!(line.len() <= 512);
}

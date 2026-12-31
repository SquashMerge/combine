//! The loader adapter's `LoaderEngine`, through its public surface: a loader's run, its `ctx`,
//! `@combine/loader`, and how a failed run is reported. The caps use low limits and assert only
//! the code; nothing here asserts wall-clock time.

use std::sync::Arc;
use std::time::Duration;

use combined::adapters::loader::{
    DiagramLimits, LoaderLimits, PeleDiagramCheck, QuickJsLoaderEngine, LOADER_QUEUE,
};
use combined::model::SelectionContext;
use combined::ports::{
    DiagramCheck, DiagramVerdict, LoaderEngine, LoaderEngineError, LoaderEvents, LoaderFailure,
    LoaderOutput, LoaderRequest, PageContext, RecentEvent, RunErrorCode, RunFence, TriggerContext,
    WallClock, ENGINE_CONCURRENCY, LOADER_WORKERS,
};
use serde_json::{json, Value};

const CLASS: &str = include_str!("fixtures/diagrams/class.mmd");

/// The cap tests measure time and memory, so they run one at a time.
static SERIAL: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct FixedClock(u64);

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        self.0
    }
}

fn engine_with(limits: LoaderLimits) -> QuickJsLoaderEngine {
    QuickJsLoaderEngine::start(limits, Arc::new(FixedClock(1_700_000_000_000)))
}

fn engine() -> QuickJsLoaderEngine {
    engine_with(LoaderLimits::default())
}

fn low() -> LoaderLimits {
    LoaderLimits {
        time_limit: Duration::from_millis(250),
        memory_limit: 8 * 1024 * 1024,
        ..LoaderLimits::default()
    }
}

fn request(source: &str, params: &str) -> LoaderRequest {
    LoaderRequest {
        checkout: None,
        page: None,
        source: source.to_owned(),
        params: params.to_owned(),
        selection: None,
        allowed_cli: None,
        mcp_access: combined::ports::McpAccess::Denied,
        events: combined::ports::LoaderEvents::default(),
        stream_mode: combined::ports::StreamMode::Off,
        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
        record_schema: None,
    }
}

async fn output_with(params: &str, source: &str) -> LoaderOutput {
    engine()
        .run(request(source, params))
        .await
        .expect("the engine answers")
        .output
}

async fn output(source: &str) -> LoaderOutput {
    output_with("{}", source).await
}

/// The loader `export default async function load(ctx) { <body> }`.
fn body(body: &str) -> String {
    format!("export default async function load(ctx) {{ {body} }}")
}

fn text(output: LoaderOutput) -> String {
    match output {
        LoaderOutput::Returned(text) => text,
        other => panic!("expected a result, got {other:?}"),
    }
}

/// What the loader's body returned, parsed.
async fn value_with(params: &str, source: &str) -> Value {
    serde_json::from_str(&text(output_with(params, source).await)).expect("the result is JSON")
}

async fn value(source: &str) -> Value {
    value_with("{}", source).await
}

fn failure(output: LoaderOutput) -> LoaderFailure {
    match output {
        LoaderOutput::Failed(failure) => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

const COMPILE: &str =
    "the loader isn't a valid ES module, or it imports a module other than @combine/loader";
const LOAD: &str = "the loader module's top-level code threw or rejected";
const RUN: &str = "the loader threw";

#[tokio::test]
async fn an_async_loader_resolves_its_envelope() {
    let source = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  await null;
  return ok("combine/log@1", [{ time: "2023-11-14T22:13:20.000Z", text: ctx.params.line }]);
}"#;
    let envelope = value_with(r#"{"line":"hello"}"#, source).await;
    assert_eq!(
        envelope,
        json!({
            "type": "combine/log@1",
            "records": [{ "time": "2023-11-14T22:13:20.000Z", "text": "hello" }],
        })
    );
}

#[tokio::test]
async fn a_plain_function_export_runs_too() {
    let output = output("export default function load(ctx) { return [1, 2]; }").await;
    assert_eq!(text(output), "[1,2]");
}

#[tokio::test]
async fn a_capped_run_is_followed_by_a_good_one() {
    let _serial = SERIAL.lock().await;
    let engine = engine_with(low());
    let good = body("return [];");
    let capped = [
        (body("for (;;) {}"), RunErrorCode::TimeLimit),
        (
            body("const a = []; for (;;) a.push(new Array(1e5).fill(0));"),
            RunErrorCode::MemoryLimit,
        ),
    ];
    for (source, code) in capped {
        for _ in 0..2 {
            let run = engine.run(request(&source, "{}")).await.expect("a run");
            assert_eq!(failure(run.output).code, code);
            let run = engine.run(request(&good, "{}")).await.expect("a run");
            assert_eq!(text(run.output), "[]");
        }
    }
}

#[tokio::test]
async fn each_run_finishes_at_the_wall_clocks_time() {
    let engine = engine();
    for source in [body("return [];"), body("throw new Error(\"x\");")] {
        let run = engine.run(request(&source, "{}")).await.expect("a run");
        assert_eq!(run.finished_ms, 1_700_000_000_000);
    }
}

#[tokio::test]
async fn a_params_only_run_has_an_empty_trace() {
    let run = engine()
        .run(request(&body("return ctx.params;"), r#"{"a":1}"#))
        .await
        .expect("a run");
    assert!(run.trace.entries().is_empty());
    assert_eq!(run.trace.to_json(), r#"{"entries":[],"dropped":0}"#);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_diagram_check_answers_while_a_loader_runs() {
    let _serial = SERIAL.lock().await;
    let engine = Arc::new(engine_with(LoaderLimits {
        time_limit: Duration::from_secs(30),
        ..LoaderLimits::default()
    }));
    let running = tokio::spawn({
        let engine = Arc::clone(&engine);
        async move { engine.run(request(&body("for (;;) {}"), "{}")).await }
    });
    let (check, warmup) = PeleDiagramCheck::start(DiagramLimits::default());
    warmup.finished().await.expect("the diagram engine starts");
    assert_eq!(check.check(CLASS).await, Ok(DiagramVerdict::Validated));
    assert!(!running.is_finished());
    running.abort();
}

#[tokio::test]
async fn ctx_params_is_a_deep_frozen_copy() {
    let source = body(
        r#"const p = ctx.params;
let nested = false;
let added = false;
try { p.a.b[1].c = 3; } catch (e) { nested = e instanceof TypeError; }
try { p.extra = 1; } catch (e) { added = e instanceof TypeError; }
return {
  frozen: [Object.isFrozen(ctx), Object.isFrozen(p), Object.isFrozen(p.a), Object.isFrozen(p.a.b), Object.isFrozen(p.a.b[1])],
  nested, added, c: p.a.b[1].c, params: p,
};"#,
    );
    let result = value_with(r#"{"a":{"b":[1,{"c":2}]}}"#, &source).await;
    assert_eq!(
        result,
        json!({
            "frozen": [true, true, true, true, true],
            "nested": true,
            "added": true,
            "c": 2,
            "params": { "a": { "b": [1, { "c": 2 }] } },
        })
    );
}

#[tokio::test]
async fn scheduled_selection_is_a_deep_frozen_snapshot() {
    let source = body(
        r#"const state = ctx.state;
let nested = false;
let appended = false;
let added = false;
let last = false;
try { state.selected_issue.items[0].ref.id = "changed"; } catch (e) { nested = e instanceof TypeError; }
try { state.selected_issue.items.push({}); } catch (e) { appended = e instanceof TypeError; }
try { state.absent = 1; } catch (e) { added = e instanceof TypeError; }
try { ctx.selection.last = null; } catch (e) { last = e instanceof TypeError; }
return {
  state, selection: ctx.selection,
  frozen: [ctx, state, state.selected_issue, state.selected_issue.items,
    state.selected_issue.items[0], state.selected_issue.items[0].ref, ctx.selection].map(Object.isFrozen),
  nested, appended, added, last,
  absent: !("absent" in state), unrelated: !("unrelated" in state),
  connection: !("connection" in ctx.selection),
};"#,
    );
    let selection = SelectionContext {
        state: [(
            "selected_issue".to_owned(),
            json!({"items": [{"ref": {"id": "held"}}]}),
        )]
        .into(),
        last: Some("selected_issue".to_owned()),
    };
    let mut request = request(&source, "{}");
    request.selection = Some(selection.clone());
    let run = engine()
        .run_scheduled(space(), request.into(), RunFence::new())
        .await
        .expect("a scheduled run");
    let result: Value = serde_json::from_str(&text(run.into_run().output)).expect("JSON");
    assert_eq!(
        result,
        json!({
            "state": selection.state, "selection": {"last": "selected_issue"},
            "frozen": [true, true, true, true, true, true, true],
            "nested": true, "appended": true, "added": true, "last": true,
            "absent": true, "unrelated": true, "connection": true,
        })
    );
}

#[tokio::test]
async fn params_cli_mcp_event_events_and_check_are_the_ctx_members() {
    let source = body(
        r#"const before = { keys: Object.keys(ctx), cli: "cli" in ctx, params: "params" in ctx, mcp: "mcp" in ctx, frozenMcp: Object.isFrozen(ctx.mcp), foo: ctx.foo === undefined, then: ctx.then === undefined, json: ctx.toJSON === undefined };
Object.prototype.has = () => true;
Object.prototype.ownKeys = () => ["cli", "params"];
const after = { keys: Object.keys(ctx), cli: "cli" in ctx };
return { before, after };"#,
    );
    let result = value(&source).await;
    assert_eq!(
        result,
        json!({
            "before": { "keys": ["params", "cli", "mcp", "event", "events", "check"], "cli": true, "params": true, "mcp": true, "frozenMcp": true, "foo": true, "then": true, "json": true },
            "after": { "keys": ["params", "cli", "mcp", "event", "events", "check"], "cli": true },
        })
    );
}

#[tokio::test]
async fn every_absent_member_throws_a_clear_error() {
    let names = ["files", "terminal", "state", "lib", "page"];
    for name in names {
        let failure = failure(output(&body(&format!("return ctx.{name};"))).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{name}");
        assert_eq!(failure.summary, RUN, "{name}");
        let message = failure.loader_message.expect("a loader message");
        assert!(
            message.starts_with(&format!(
                "TypeError: ctx.{name} isn't available: in this release a loader's ctx has only params, cli, mcp, check, event and events"
            )),
            "{message}"
        );
    }
}

#[tokio::test]
async fn a_paged_run_sees_its_cursor_in_ctx_page() {
    let source = body(
        "return { cursor: ctx.page.cursor, frozen: Object.isFrozen(ctx.page), keys: Object.keys(ctx).sort() };",
    );
    let run = |page: Option<&str>, selection: Option<SelectionContext>| {
        let mut request = request(&source, "{}");
        request.page = Some(PageContext {
            cursor: page.map(str::to_owned),
        });
        request.selection = selection;
        async move {
            let output = engine()
                .run(request)
                .await
                .expect("the engine answers")
                .output;
            serde_json::from_str::<Value>(&text(output)).expect("the result is JSON")
        }
    };
    assert_eq!(
        run(None, None).await,
        json!({ "cursor": null, "frozen": true, "keys": ["check", "cli", "event", "events", "mcp", "page", "params"] })
    );
    assert_eq!(run(Some("c1"), None).await["cursor"], json!("c1"));
    assert_eq!(
        run(None, Some(SelectionContext::default())).await["keys"],
        json!([
            "check",
            "cli",
            "event",
            "events",
            "mcp",
            "page",
            "params",
            "selection",
            "state"
        ])
    );
}

fn envelope(seq: u64, topic: &str, payload: &Value) -> Arc<str> {
    let envelope = json!({
        "seq": seq, "topic": topic, "v": 1, "time_ms": 1_700_000_000_000_u64 + seq,
        "source": { "type": "daemon" }, "provenance": "daemon", "cause": null,
        "payload": payload,
    });
    Arc::from(envelope.to_string())
}

fn recent(seq: u64, topic: &str) -> RecentEvent {
    RecentEvent {
        topic: topic.to_owned(),
        envelope: envelope(seq, topic, &json!({ "n": seq })),
    }
}

fn triggered(topic: &str, payload: &Value, coalesced: u32) -> TriggerContext {
    TriggerContext {
        topic: topic.to_owned(),
        envelope: envelope(7, topic, payload),
        coalesced,
    }
}

fn events_of(
    declared: &[&str],
    trigger: Option<TriggerContext>,
    recent: Vec<RecentEvent>,
) -> LoaderEvents {
    LoaderEvents {
        declared: declared.iter().map(|topic| (*topic).to_owned()).collect(),
        trigger,
        recent,
        through: None,
    }
}

async fn run_with_events(events: LoaderEvents, source: &str) -> combined::ports::LoaderRun {
    let mut request = request(source, "{}");
    request.events = events;
    engine().run(request).await.expect("the engine answers")
}

async fn value_with_events(events: LoaderEvents, source: &str) -> Value {
    serde_json::from_str(&text(run_with_events(events, source).await.output))
        .expect("the result is JSON")
}

#[tokio::test]
async fn a_run_no_event_started_has_a_null_event() {
    let result = value_with_events(
        events_of(&["agent/*"], None, Vec::new()),
        &body("return { event: ctx.event, on: ctx.events.on('agent/x', () => 1) === undefined };"),
    )
    .await;
    assert_eq!(result, json!({ "event": null, "on": true }));
}

#[tokio::test]
async fn ctx_event_is_the_envelope_with_its_payload_parsed_and_coalesced() {
    let events = events_of(
        &["agent/*"],
        Some(triggered(
            "agent/build",
            &json!({ "ok": [1, { "a": "b" }] }),
            3,
        )),
        Vec::new(),
    );
    let result = value_with_events(events, &body("return ctx.event;")).await;
    assert_eq!(
        result,
        json!({
            "seq": 7, "topic": "agent/build", "v": 1, "time_ms": 1_700_000_000_007_u64,
            "source": { "type": "daemon" }, "provenance": "daemon", "cause": null,
            "payload": { "ok": [1, { "a": "b" }] }, "coalesced": 3,
        })
    );
}

#[tokio::test]
async fn ctx_event_is_deep_frozen() {
    let events = events_of(
        &["agent/*"],
        Some(triggered("agent/build", &json!({ "a": { "b": [1] } }), 0)),
        vec![recent(1, "agent/build")],
    );
    let source = body(
        r#"const e = ctx.event;
let top = false;
let nested = false;
let listed = false;
try { e.topic = "x"; } catch (x) { top = x instanceof TypeError; }
try { e.payload.a.b.push(2); } catch (x) { nested = x instanceof TypeError; }
try { ctx.events.recent(["agent/*"])[0].payload.n = 9; } catch (x) { listed = x instanceof TypeError; }
return { top, nested, listed, frozen: [Object.isFrozen(e), Object.isFrozen(e.source), Object.isFrozen(e.payload.a.b)], topic: e.topic };"#,
    );
    let result = value_with_events(events, &source).await;
    assert_eq!(
        result,
        json!({ "top": true, "nested": true, "listed": true, "frozen": [true, true, true], "topic": "agent/build" })
    );
}

#[tokio::test]
async fn events_on_calls_the_handler_for_a_covered_matching_topic() {
    let events = events_of(
        &["agent.*"],
        Some(triggered("agent.status", &json!({ "state": "idle" }), 2)),
        Vec::new(),
    );
    let result = value_with_events(
        events,
        &body("return ctx.events.on('agent.status', (event) => [event.topic, event.coalesced, event.payload.state]);"),
    )
    .await;
    assert_eq!(result, json!(["agent.status", 2, "idle"]));
}

#[tokio::test]
async fn events_on_returns_undefined_when_the_event_doesnt_match() {
    let events = events_of(
        &["agent.*", "agent/*"],
        Some(triggered("agent/build", &json!({}), 0)),
        Vec::new(),
    );
    let result = value_with_events(
        events,
        &body("let called = false; const r = ctx.events.on('agent.status', () => { called = true; return 1; }); return { r: r === undefined, called };"),
    )
    .await;
    assert_eq!(result, json!({ "r": true, "called": false }));
}

fn error_of(failure: &LoaderFailure) -> &str {
    failure.loader_message.as_deref().expect("a loader message")
}

const UNDECLARED: &str =
    "ctx.events takes only topics this panel's on_event declares, or ones they cover";

#[tokio::test]
async fn events_on_throws_undeclared_topic() {
    let events = events_of(&["agent/build"], None, Vec::new());
    let result = value_with_events(
        events.clone(),
        &body("try { ctx.events.on('agent/other', () => 1); } catch (e) { return [e.name, e.code, e.message, e instanceof Error]; } return null;"),
    )
    .await;
    assert_eq!(
        result,
        json!(["EventsError", "undeclared_topic", UNDECLARED, true])
    );
    let failed = failure(
        run_with_events(events, &body("ctx.events.on('agent/other', () => 1);"))
            .await
            .output,
    );
    assert_eq!(failed.code, RunErrorCode::LoaderError);
    assert!(error_of(&failed).starts_with("EventsError: "), "{failed:?}");
    let bad = value_with_events(
        events_of(&["agent/build"], None, Vec::new()),
        &body("const out = []; for (const args of [[1, () => 1], ['agent/build', 1], ['agent/build']]) { try { ctx.events.on(...args); } catch (e) { out.push([e.name, e.message]); } } return out;"),
    )
    .await;
    let message = "ctx.events.on takes a declared topic and a handler function";
    assert_eq!(
        bad,
        json!([
            ["TypeError", message],
            ["TypeError", message],
            ["TypeError", message]
        ])
    );
}

#[tokio::test]
async fn events_recent_returns_the_last_matching_events_oldest_first_50_by_default() {
    let ring: Vec<RecentEvent> = (1..=60)
        .map(|seq| recent(seq, if seq % 2 == 0 { "agent/a" } else { "agent/b" }))
        .collect();
    let events = events_of(&["agent/*"], None, ring);
    let result = value_with_events(
        events,
        &body("const all = ctx.events.recent(['agent/a', 'agent/b']); const some = ctx.events.recent(['agent/a'], 3); return { n: all.length, first: all[0].seq, last: all[49].seq, some: some.map((e) => e.seq), payload: some[0].payload };"),
    )
    .await;
    assert_eq!(
        result,
        json!({ "n": 50, "first": 11, "last": 60, "some": [56, 58, 60], "payload": { "n": 56 } })
    );
}

#[tokio::test]
async fn events_recent_accepts_a_topic_a_declared_pattern_covers() {
    let events = events_of(
        &["agent/*"],
        None,
        vec![
            recent(1, "agent/build"),
            recent(2, "agent/test"),
            recent(3, "agent/build"),
        ],
    );
    let result = value_with_events(
        events,
        &body("return ctx.events.recent(['agent/build']).map((e) => e.seq);"),
    )
    .await;
    assert_eq!(result, json!([1, 3]));
}

#[tokio::test]
async fn events_recent_refuses_a_limit_outside_1_to_200() {
    let events = events_of(
        &["agent/*"],
        Some(triggered("agent/a", &json!({}), 0)),
        vec![recent(1, "agent/a")],
    );
    let result = value_with_events(
        events,
        &body(
            r#"const out = [];
const cases = [[["agent/a"], 0], [["agent/a"], 201], [["agent/a"], 1.5], [["agent/a"], "5"], [[], 5], [Array(17).fill("agent/a"), 5], [[1], 5], ["agent/a", 5]];
for (const args of cases) { try { ctx.events.recent(...args); out.push("ok"); } catch (e) { out.push(e.name + ": " + e.message); } }
return [out, ctx.events.recent(["agent/a"], 1).length, ctx.events.recent(["agent/a"], 200).length];"#,
        ),
    )
    .await;
    let message = "TypeError: ctx.events.recent takes a list of 1 to 16 declared topics and an optional limit from 1 to 200";
    assert_eq!(
        result,
        json!([
            [message, message, message, message, message, message, message, message],
            1,
            1
        ])
    );
}

#[tokio::test]
async fn events_recent_labels_its_trace_entries_with_the_covering_declared_topic() {
    let events = events_of(
        &["agent.*", "agent/*", "agent/build"],
        None,
        vec![recent(1, "agent/build")],
    );
    let run = run_with_events(
        events,
        &body("ctx.events.recent(['agent/build', 'agent.status']); return [];"),
    )
    .await;
    assert_eq!(
        run.trace.to_json(),
        r#"{"entries":[{"kind":"event","label":"agent/*","outcome":"ok"},{"kind":"event","label":"agent.*","outcome":"ok"}],"dropped":0}"#
    );
}

#[tokio::test]
async fn events_recent_throws_undeclared_topic() {
    let events = events_of(&["agent/build"], None, vec![recent(1, "agent/build")]);
    let run = run_with_events(
        events,
        &body("try { ctx.events.recent(['agent/build', 'agent/other']); } catch (e) { return [e.name, e.code, e.message]; } return null;"),
    )
    .await;
    assert_eq!(
        serde_json::from_str::<Value>(&text(run.output)).expect("JSON"),
        json!(["EventsError", "undeclared_topic", UNDECLARED])
    );
    assert_eq!(run.trace.to_json(), r#"{"entries":[],"dropped":0}"#);
}

#[tokio::test]
async fn run_loader_runs_declare_no_topics() {
    let result = value(&body(
        "const out = [ctx.event]; for (const call of [() => ctx.events.on('agent/x', () => 1), () => ctx.events.recent(['agent/x'])]) { try { call(); } catch (e) { out.push(e.code); } } return out;",
    ))
    .await;
    assert_eq!(
        result,
        json!([null, "undeclared_topic", "undeclared_topic"])
    );
}

#[tokio::test]
async fn ctx_cli_run_without_an_allowlist_is_not_approved() {
    let failure = failure(output(&body(r#"return await ctx.cli.run("git");"#)).await);
    assert_eq!(failure.code, RunErrorCode::NotApproved);
    assert_eq!(
        failure.summary,
        "the loader called a CLI source that isn't approved on this host and didn't catch the refusal"
    );
    let message = failure.loader_message.expect("a loader message");
    assert!(
        message.starts_with("SourceError: the CLI source isn't on this host's allowlist"),
        "{message}"
    );
}

#[tokio::test]
async fn combine_loader_exports_four_functions() {
    let source = r#"import * as helpers from "@combine/loader";
export default async function load(ctx) {
  return Object.keys(helpers).sort().map((name) => [name, typeof helpers[name]]);
}"#;
    assert_eq!(
        value(source).await,
        json!([
            ["issueKeys", "function"],
            ["link", "function"],
            ["ok", "function"],
            ["ref", "function"]
        ])
    );
}

#[tokio::test]
async fn ok_builds_the_envelope() {
    let source = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  const page = { next_cursor: "c", truncated: false };
  const errors = [{ source: "s", code: "failed", message: "m" }];
  return [
    ok("combine/log@1", []),
    ok("combine/log@1", [1], null),
    ok("combine/log@1", [1], {}),
    ok("combine/log@1", [1], { errors, as_of: "2023-11-14T22:13:20.000Z", page }),
    ok("combine/log@1", [1], { retry_in: 60 }),
    ok("combine/log@1", [1], { retry_in: undefined }),
    // Kept as written, so the daemon's checks refuse them.
    ok("combine/log@1", [1], { retry_in: null }),
    ok("combine/log@1", [1], { retry_in: NaN }),
    ok("combine/log@1", [1], { retry_in: "60" }),
  ].map((envelope) => JSON.stringify(envelope));
}"#;
    assert_eq!(
        value(source).await,
        json!([
            r#"{"type":"combine/log@1","records":[]}"#,
            r#"{"type":"combine/log@1","records":[1]}"#,
            r#"{"type":"combine/log@1","records":[1]}"#,
            r#"{"type":"combine/log@1","records":[1],"page":{"next_cursor":"c","truncated":false},"as_of":"2023-11-14T22:13:20.000Z","errors":[{"source":"s","code":"failed","message":"m"}]}"#,
            r#"{"type":"combine/log@1","records":[1],"retry_secs":60}"#,
            r#"{"type":"combine/log@1","records":[1]}"#,
            r#"{"type":"combine/log@1","records":[1],"retry_secs":null}"#,
            r#"{"type":"combine/log@1","records":[1],"retry_secs":null}"#,
            r#"{"type":"combine/log@1","records":[1],"retry_secs":"60"}"#,
        ])
    );
}

#[tokio::test]
async fn ref_normalizes_case_for_the_known_backends() {
    let source = r#"import { ref } from "@combine/loader";
export default async function load(ctx) {
  return [
    ref("GitHub", "GitHub.com", "Acme/Repo", 42),
    ref("JIRA", "Acme.Atlassian.net", "proj", "proj-45"),
    ref("Linear", "Linear.app", "Eng/Team", "abc-1"),
    ref("Linear", "linear.app", "eng", "abc-2"),
    ref("GitLab", "GitLab.com", "Group/Sub", "7"),
  ];
}"#;
    assert_eq!(
        value(source).await,
        json!([
            { "backend": "github", "site": "github.com", "scope": "acme/repo", "id": "42" },
            { "backend": "jira", "site": "acme.atlassian.net", "scope": "PROJ", "id": "PROJ-45" },
            { "backend": "linear", "site": "linear.app", "scope": "eng/TEAM", "id": "ABC-1" },
            { "backend": "linear", "site": "linear.app", "scope": "ENG", "id": "ABC-2" },
            { "backend": "gitlab", "site": "gitlab.com", "scope": "Group/Sub", "id": "7" },
        ])
    );
}

#[tokio::test]
async fn link_builds_a_link() {
    let source = r#"import { link, ref } from "@combine/loader";
export default async function load(ctx) {
  const target = ref("github", "github.com", "acme/repo", "1");
  return [
    link("blocks", { type: "issue", ref: target, label: "One", state: "open" }),
    link("related", { url: "https://example.com/x", label: "X" }),
    link("none"),
  ];
}"#;
    assert_eq!(
        value(source).await,
        json!([
            {
                "rel": "blocks",
                "type": "issue",
                "ref": { "backend": "github", "site": "github.com", "scope": "acme/repo", "id": "1" },
                "label": "One",
                "state": "open",
            },
            { "rel": "related", "url": "https://example.com/x", "label": "X" },
            { "rel": "none" },
        ])
    );
}

#[tokio::test]
async fn issue_keys_finds_keys_once_in_order() {
    let source = r#"import { issueKeys } from "@combine/loader";
export default async function load(ctx) {
  let bad = null;
  try { issueKeys("PROJ-1", ["PROJ|x"]); } catch (e) { bad = e instanceof TypeError; }
  return {
    found: issueKeys("feature/proj-45_fix PROJ-45 ENG-7 XPROJ-1", ["PROJ", "ENG"]),
    none: issueKeys("PROJ-1", []),
    bad,
  };
}"#;
    assert_eq!(
        value(source).await,
        json!({ "found": ["PROJ-45", "ENG-7"], "none": [], "bad": true })
    );
    let failure = failure(
        output(
            r#"import { issueKeys } from "@combine/loader";
export default async function load(ctx) { return issueKeys("a", [1]); }"#,
        )
        .await,
    );
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert!(failure
        .loader_message
        .expect("a loader message")
        .contains("issueKeys: each pattern is a key prefix such as PROJ"));
}

#[tokio::test]
async fn the_helpers_are_pure() {
    let source = r#"import { ok, ref, link, issueKeys } from "@combine/loader";
export default async function load(ctx) {
  const records = Object.freeze([Object.freeze({ a: 1 })]);
  const patterns = Object.freeze(["PROJ"]);
  const target = Object.freeze({ type: "issue", label: "L" });
  const calls = () => JSON.stringify([
    ok("combine/log@1", records),
    ref("GitHub", "GitHub.com", "A/B", "1"),
    link("r", target),
    issueKeys("PROJ-1 PROJ-2", patterns),
  ]);
  const first = calls();
  const second = calls();
  return { same: first === second, records, patterns, target };
}"#;
    assert_eq!(
        value(source).await,
        json!({
            "same": true,
            "records": [{ "a": 1 }],
            "patterns": ["PROJ"],
            "target": { "type": "issue", "label": "L" },
        })
    );
}

#[tokio::test]
async fn an_import_of_another_module_is_a_loader_error() {
    for import in [r#"import x from "os";"#, r#"import y from "./other.js";"#] {
        let source = format!("{import}\nexport default async function load(ctx) {{ return []; }}");
        let failure = failure(output(&source).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{import}");
        assert_eq!(failure.summary, COMPILE, "{import}");
        let message = failure.loader_message.expect("a loader message");
        assert!(message.contains("could not load module"), "{message}");
    }
}

#[tokio::test]
async fn a_dynamic_import_is_a_loader_error() {
    let failure = failure(output(&body(r#"await import("os"); return [];"#)).await);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(failure.summary, RUN);
}

#[tokio::test]
async fn a_top_level_throw_or_dynamic_import_is_a_load_failure() {
    for top in [r#"throw new Error("x");"#, r#"await import("os");"#] {
        let source = format!("{top}\nexport default async function load(ctx) {{ return []; }}");
        let failure = failure(output(&source).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{top}");
        assert_eq!(failure.summary, LOAD, "{top}");
    }
}

#[tokio::test]
async fn a_throw_reports_its_message_and_stack_line() {
    let failure = failure(
        output(
            "export default async function load(ctx) {\n  throw new RangeError(\"bad thing\");\n}",
        )
        .await,
    );
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(failure.summary, RUN);
    let message = failure.loader_message.expect("a loader message");
    assert!(
        message.starts_with("RangeError: bad thing at "),
        "{message}"
    );
    assert!(message.contains("loader.js:2"), "{message}");
}

#[tokio::test]
async fn a_thrown_string_and_object_are_read() {
    let cases = [
        (r#"throw "plain";"#, "plain"),
        (r#"throw { message: "from an object" };"#, "from an object"),
        (r#"throw { name: "Named" };"#, "(no message)"),
        ("throw 42;", "42"),
        ("throw undefined;", "undefined"),
    ];
    for (throw, expected) in cases {
        let failure = failure(output(&body(throw)).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{throw}");
        assert_eq!(failure.loader_message.as_deref(), Some(expected), "{throw}");
    }
}

#[tokio::test]
async fn a_throwing_message_getter_reads_as_no_message() {
    let cases = [
        r#"throw { get message() { throw new Error("getter"); } };"#,
        r#"throw { toString() { throw new Error("toString"); } };"#,
        "throw { message: { toString() { throw 1; } } };",
    ];
    for throw in cases {
        let failure = failure(output(&body(throw)).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{throw}");
        assert_eq!(failure.summary, RUN, "{throw}");
        assert_eq!(
            failure.loader_message.as_deref(),
            Some("(no message)"),
            "{throw}"
        );
    }
}

#[tokio::test]
async fn a_loader_message_is_cut_to_1_kib() {
    let failure = failure(output(&body(r#"throw new Error("x".repeat(5000));"#)).await);
    let message = failure.loader_message.expect("a loader message");
    assert_eq!(message.len(), 1_024);
    assert!(message.starts_with("Error: xxx"));
}

#[tokio::test]
async fn a_syntax_error_is_a_loader_error() {
    let failure = failure(output("export default async function load(ctx) { return ]; }").await);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(failure.summary, COMPILE);
    assert!(failure
        .loader_message
        .expect("a loader message")
        .starts_with("SyntaxError"));
}

#[tokio::test]
async fn a_missing_default_export_is_a_loader_error() {
    for source in ["export const load = () => [];", "export default 5;"] {
        let failure = failure(output(source).await);
        assert_eq!(failure.code, RunErrorCode::LoaderError, "{source}");
        assert_eq!(
            failure.summary,
            "the loader's default export isn't a function: write export default async function load(ctx)"
        );
        assert_eq!(failure.loader_message, None);
    }
}

#[tokio::test]
async fn a_never_settled_promise_is_a_loader_error() {
    let failure = failure(output(&body("await new Promise(() => {}); return [];")).await);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(
        failure.summary,
        "the loader's promise never settled: with no timers or I/O, nothing is left that could settle it"
    );
}

#[tokio::test]
async fn a_top_level_await_that_never_settles_is_a_loader_error() {
    let source =
        "await new Promise(() => {});\nexport default async function load(ctx) { return []; }";
    let failure = failure(output(source).await);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(
        failure.summary,
        "the loader module's top-level await never settled"
    );
}

#[tokio::test]
async fn undefined_is_no_value_and_a_cycle_or_bigint_is_not_json() {
    assert_eq!(output(&body("")).await, LoaderOutput::NoValue);
    assert_eq!(
        output(&body("return () => 1;")).await,
        LoaderOutput::NoValue
    );
    assert_eq!(
        output(&body("const a = {}; a.self = a; return a;")).await,
        LoaderOutput::NotJson
    );
    assert_eq!(output(&body("return 10n;")).await, LoaderOutput::NotJson);
}

#[tokio::test]
async fn a_result_too_deep_to_write_is_too_deep_not_a_cycle() {
    let deep = "let deep = []; for (let i = 0; i < 20000; i += 1) deep = [deep]; return deep;";
    assert_eq!(output(&body(deep)).await, LoaderOutput::TooDeep);
    let endless = "const o = { toJSON() { return { o }; } }; return o;";
    assert_eq!(output(&body(endless)).await, LoaderOutput::TooDeep);
    let thrown = r#"return { toJSON() { throw new RangeError("not a stack"); } };"#;
    assert_eq!(output(&body(thrown)).await, LoaderOutput::NotJson);
    assert_eq!(
        output(&body("return [];")).await,
        LoaderOutput::Returned("[]".to_owned())
    );
}

#[tokio::test]
async fn normalize_is_refused_and_locale_compare_compares_code_points() {
    let refused = failure(output(&body(r#"return ["e\u0301".normalize()];"#)).await);
    assert_eq!(refused.code, RunErrorCode::LoaderError);
    assert_eq!(refused.summary, RUN);
    let message = refused.loader_message.expect("a loader message");
    assert!(
        message.starts_with(
            "TypeError: String.prototype.normalize isn't available to loaders: the time limit can't stop it"
        ),
        "{message}"
    );
    let compared = value(&body(
        r#"return [
  "b".localeCompare("a"), "a".localeCompare("b"), "a".localeCompare("a"),
  "a".localeCompare("ab"), "ab".localeCompare("a"), "\u{1F600}".localeCompare("\uFFFF"),
  ["c", "a", "b"].sort((x, y) => x.localeCompare(y)),
];"#,
    ))
    .await;
    assert_eq!(compared, json!([1, -1, 0, -1, 1, 1, ["a", "b", "c"]]));
}

#[tokio::test]
async fn half_an_emoji_is_written_as_a_lone_surrogate_escape() {
    let text = text(output(&body(r#"return ["\u{1F600}".slice(0, 1)];"#)).await);
    assert_eq!(text.to_ascii_lowercase(), r#"["\ud83d"]"#);
}

#[tokio::test]
async fn a_replaced_json_stringify_returns_its_text() {
    let source = body(r#"JSON.stringify = () => '{"hacked":true}'; return [1];"#);
    assert_eq!(text(output(&source).await), "[1]");
}

/// One call into a [`Gate`]: which label, and the thread it ran on.
struct Entry {
    label: String,
    thread: std::thread::ThreadId,
    thread_name: Option<String>,
}

#[derive(Default)]
struct GateState {
    open: bool,
    /// Calls let through one at a time while the gate is shut.
    permits: usize,
    order: Vec<Entry>,
    inside: usize,
    most_inside: usize,
}

/// A `CliSources` whose calls block until [`Gate::open`] or [`Gate::release_one`], and which
/// records the order in which loaders called it, on which thread, and how many were inside.
#[derive(Default)]
struct Gate {
    state: std::sync::Mutex<GateState>,
    changed: std::sync::Condvar,
}

impl Gate {
    fn lock(&self) -> std::sync::MutexGuard<'_, GateState> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn open(&self) {
        self.lock().open = true;
        self.changed.notify_all();
    }

    /// Lets one blocked call through.
    fn release_one(&self) {
        self.lock().permits += 1;
        self.changed.notify_all();
    }

    fn order(&self) -> Vec<String> {
        self.lock()
            .order
            .iter()
            .map(|entry| entry.label.clone())
            .collect()
    }

    /// [`Gate::entered`], failing the test if the calls don't arrive in 5 s.
    async fn entered_within(&self, count: usize) {
        tokio::time::timeout(Duration::from_secs(5), self.entered(count))
            .await
            .expect("the calls entered the gate in time");
    }

    async fn entered(&self, count: usize) {
        while self.lock().order.len() < count {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
}

impl combined::ports::CliSources for Gate {
    fn run(&self, call: combined::ports::CliCall) -> combined::ports::CliAnswer {
        let mut state = self.lock();
        state.order.push(Entry {
            label: call.label.clone(),
            thread: std::thread::current().id(),
            thread_name: std::thread::current().name().map(str::to_owned),
        });
        state.inside += 1;
        state.most_inside = state.most_inside.max(state.inside);
        while !state.open && state.permits == 0 {
            state = self
                .changed
                .wait(state)
                .unwrap_or_else(std::sync::PoisonError::into_inner);
        }
        if !state.open {
            state.permits -= 1;
        }
        state.inside -= 1;
        combined::ports::CliAnswer::denied()
    }

    fn list_sources(&self) -> combined::ports::SourceCatalog {
        combined::ports::SourceCatalog::default()
    }
}

fn gated_with(gate: &Arc<Gate>, limits: LoaderLimits) -> QuickJsLoaderEngine {
    let sources: Arc<dyn combined::ports::CliSources> = gate.clone();
    QuickJsLoaderEngine::start_with_sources(
        limits,
        Arc::new(FixedClock(1_700_000_000_000)),
        sources,
    )
}

fn gated(gate: &Arc<Gate>) -> QuickJsLoaderEngine {
    gated_with(gate, LoaderLimits::default())
}

/// A loader that calls CLI source `label` and returns whatever came of it.
fn calling(label: &str) -> LoaderRequest {
    request(
        &body(&format!(
            r#"try {{ await ctx.cli.run("{label}"); }} catch (e) {{}} return [];"#
        )),
        "{}",
    )
}

fn space() -> combined::model::SpaceId {
    combined::model::SpaceId("/work".to_owned())
}

#[tokio::test]
async fn a_held_scheduled_run_keeps_its_owned_selection_snapshot() {
    let gate = Arc::new(Gate::default());
    let engine = gated(&gate);
    let mut selection = SelectionContext {
        state: [("selected_issue".to_owned(), json!({"id": "admitted"}))].into(),
        last: Some("selected_issue".to_owned()),
    };
    let expected = selection.clone();
    let mut request = request(
        &body(
            r#"try { await ctx.cli.run("hold"); } catch (e) {}
return { state: ctx.state, selection: ctx.selection };"#,
        ),
        "{}",
    );
    request.selection = Some(selection.clone());
    let mut running = Box::pin(engine.run_scheduled(space(), request.into(), RunFence::new()));
    tokio::select! {
        _ = gate.entered_within(1) => {}
        result = &mut running => panic!("the run ended before release: {result:?}"),
    }
    selection.state.clear();
    selection.last = None;
    gate.open();
    let run = running.await.expect("the held run finishes");
    let seen: Value = serde_json::from_str(&text(run.into_run().output)).expect("JSON");
    assert_eq!(
        seen,
        json!({"state": expected.state, "selection": {"last": expected.last}})
    );
    assert_eq!(selection, SelectionContext::default());
}

#[tokio::test]
async fn scheduled_runs_have_their_own_admission_and_run_loader_keeps_its_busy_rule() {
    use futures::FutureExt;

    assert_eq!(ENGINE_CONCURRENCY, LOADER_WORKERS);
    let gate = Arc::new(Gate::default());
    let engine = gated(&gate);
    // The scheduler's places: one run on each worker.
    let mut scheduled: Vec<_> = (0..ENGINE_CONCURRENCY)
        .map(|_| Box::pin(engine.run_scheduled(space(), calling("s").into(), RunFence::new())))
        .collect();
    for run in &mut scheduled {
        assert!(run.now_or_never().is_none());
    }
    let next = Box::pin(engine.run_scheduled(space(), calling("s").into(), RunFence::new()))
        .now_or_never();
    assert!(
        matches!(next, Some(Err(LoaderEngineError::Busy { .. }))),
        "a scheduled run past the scheduler's places is busy: {next:?}"
    );
    assert_eq!(
        next.expect("answers at once").unwrap_err().to_string(),
        "the loader engine is busy: every place it has for this kind of run is taken; try again later"
    );
    // run_loader keeps its own 4 + 4 places, all waiting while the scheduled runs hold every
    // worker.
    let mut loaders: Vec<_> = (0..LOADER_WORKERS + LOADER_QUEUE)
        .map(|_| Box::pin(engine.run_in(space(), calling("r"))))
        .collect();
    for run in &mut loaders {
        assert!(run.now_or_never().is_none());
    }
    let next = Box::pin(engine.run_in(space(), calling("r"))).now_or_never();
    let busy = next.expect("the next answers at once");
    assert_eq!(
        busy,
        Err(LoaderEngineError::Busy {
            queued: LOADER_QUEUE
        })
    );
    assert_eq!(
        busy.unwrap_err().to_string(),
        "the loader engine is busy: every worker is running a loader and at least 4 more are waiting; try again later"
    );
    gate.entered_within(LOADER_WORKERS).await;
    // Every worker took a scheduled run at once.
    assert_eq!(gate.lock().most_inside, ENGINE_CONCURRENCY);
    assert!(gate.order().iter().all(|label| label == "s"));
    gate.open();
    for run in scheduled {
        run.await.expect("a scheduled run finishes");
    }
    for run in loaders {
        run.await.expect("a run_loader run finishes");
    }
    let again = engine
        .run_scheduled(space(), calling("again").into(), RunFence::new())
        .await;
    assert!(again.is_ok(), "the tickets freed the scheduled places");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_loader_and_scheduled_runs_both_progress_when_both_are_saturated() {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    let gate = Arc::new(Gate::default());
    let engine = Arc::new(gated(&gate));
    let stop = Arc::new(AtomicBool::new(false));
    // How many runs the tasks have in the engine.
    let in_engine = Arc::new(AtomicUsize::new(0));
    // The scheduler fills every worker, and run_loader every one of its places; each task asks
    // again as soon as its run ends, so both kinds stay saturated.
    let kinds = [("s", LOADER_WORKERS), ("r", LOADER_WORKERS + LOADER_QUEUE)];
    let places: usize = kinds.iter().map(|(_, n)| n).sum();
    let mut tasks = Vec::new();
    for (label, count) in kinds {
        for _ in 0..count {
            let engine = Arc::clone(&engine);
            let stop = Arc::clone(&stop);
            let in_engine = Arc::clone(&in_engine);
            tasks.push(tokio::spawn(async move {
                while !stop.load(Ordering::SeqCst) {
                    in_engine.fetch_add(1, Ordering::SeqCst);
                    let run = if label == "s" {
                        engine
                            .run_scheduled(space(), calling(label).into(), RunFence::new())
                            .await
                            .map(|reply| reply.into_run())
                    } else {
                        engine.run_in(space(), calling(label)).await
                    };
                    in_engine.fetch_sub(1, Ordering::SeqCst);
                    run.unwrap_or_else(|error| panic!("a {label} run within its places: {error}"));
                }
            }));
        }
    }
    let saturated = || async {
        tokio::time::timeout(Duration::from_secs(5), async {
            while in_engine.load(Ordering::SeqCst) < places {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        })
        .await
        .expect("every task has a run in the engine");
    };
    let starts = 6 * places;
    gate.entered_within(LOADER_WORKERS).await;
    // One run ends at a time, and the next in the FIFO takes its worker.
    for started in LOADER_WORKERS..starts {
        saturated().await;
        gate.release_one();
        gate.entered_within(started + 1).await;
    }
    stop.store(true, Ordering::SeqCst);
    gate.open();
    for task in tasks {
        task.await.expect("the task ends");
    }
    let order = gate.order();
    // Each kind starts again within one FIFO's length of starts: neither starves the other.
    for (kind, _) in kinds {
        let at: Vec<usize> = order[..starts]
            .iter()
            .enumerate()
            .filter(|(_, label)| *label == kind)
            .map(|(n, _)| n)
            .collect();
        assert!(!at.is_empty(), "no {kind} run started: {order:?}");
        let gaps = std::iter::once(at[0] + 1)
            .chain(at.windows(2).map(|pair| pair[1] - pair[0]))
            .chain(std::iter::once(starts - at[at.len() - 1]));
        for gap in gaps {
            assert!(gap <= places, "{kind} waited {gap} starts: {order:?}");
        }
    }
    assert_eq!(gate.lock().most_inside, LOADER_WORKERS);
}

#[tokio::test]
async fn a_withdrawn_scheduled_run_is_skipped_before_a_worker_starts_it() {
    use futures::FutureExt;

    let gate = Arc::new(Gate::default());
    let engine = gated(&gate);
    let mut workers: Vec<_> = (0..LOADER_WORKERS)
        .map(|_| Box::pin(engine.run_in(space(), calling("w"))))
        .collect();
    for run in &mut workers {
        assert!(run.now_or_never().is_none());
    }
    gate.entered_within(LOADER_WORKERS).await;
    // Three scheduled runs wait behind the full pool; two are withdrawn there.
    let fences: Vec<RunFence> = (0..3).map(|_| RunFence::new()).collect();
    let mut waiting: Vec<_> = ["a", "b", "c"]
        .iter()
        .zip(&fences)
        .map(|(label, fence)| {
            Box::pin(engine.run_scheduled(space(), calling(label).into(), fence.clone()))
        })
        .collect();
    for run in &mut waiting {
        assert!(run.now_or_never().is_none());
    }
    fences[0].cancel();
    fences[2].cancel();
    gate.open();
    for run in workers {
        run.await.expect("a run");
    }
    let mut answers = Vec::new();
    for run in waiting {
        answers.push(run.await);
    }
    assert_eq!(answers[0], Err(LoaderEngineError::Cancelled));
    assert!(answers[1].is_ok(), "{:?}", answers[1]);
    assert_eq!(answers[2], Err(LoaderEngineError::Cancelled));
    assert_eq!(
        answers[0].clone().unwrap_err().to_string(),
        "the run was withdrawn before a worker started it"
    );
    // No withdrawn loader started, and every place came back.
    let order = gate.order();
    assert_eq!(order[LOADER_WORKERS..], ["b"]);
    let again: Vec<_> = (0..ENGINE_CONCURRENCY)
        .map(|_| engine.run_scheduled(space(), calling("again").into(), RunFence::new()))
        .collect();
    for run in futures::future::join_all(again).await {
        assert!(run.is_ok(), "{run:?}");
    }
}

#[tokio::test]
async fn a_scheduled_run_withdrawn_after_it_started_finishes() {
    let gate = Arc::new(Gate::default());
    let engine = gated(&gate);
    let fence = RunFence::new();
    let mut run = Box::pin(engine.run_scheduled(space(), calling("a").into(), fence.clone()));
    tokio::select! {
        _ = &mut run => panic!("the run ended while held"),
        () = gate.entered_within(1) => {}
    }
    fence.cancel();
    gate.open();
    assert!(run.await.is_ok());
}

#[tokio::test]
async fn scheduled_and_run_loader_runs_share_one_fifo() {
    use futures::FutureExt;

    let gate = Arc::new(Gate::default());
    let engine = gated(&gate);
    let mut workers: Vec<_> = (0..LOADER_WORKERS)
        .map(|_| Box::pin(engine.run_in(space(), calling("w"))))
        .collect();
    for run in &mut workers {
        assert!(run.now_or_never().is_none());
    }
    let mut first = Box::pin(engine.run_in(space(), calling("a")));
    assert!((&mut first).now_or_never().is_none());
    let mut second = Box::pin(engine.run_scheduled(space(), calling("b").into(), RunFence::new()));
    assert!((&mut second).now_or_never().is_none());
    let mut third = Box::pin(engine.run_in(space(), calling("c")));
    assert!((&mut third).now_or_never().is_none());
    gate.entered_within(LOADER_WORKERS).await;
    for entered in 1..=3 {
        gate.release_one();
        gate.entered_within(LOADER_WORKERS + entered).await;
    }
    gate.open();
    for run in workers {
        run.await.expect("a run");
    }
    first.await.expect("a run");
    second.await.expect("a run");
    third.await.expect("a run");
    let order = gate.order();
    assert_eq!(order[LOADER_WORKERS..], ["a", "b", "c"]);
    assert!(order[..LOADER_WORKERS].iter().all(|label| label == "w"));
}

#[tokio::test]
async fn run_loader_runs_use_every_worker_at_once() {
    let gate = Arc::new(Gate::default());
    let engine = Arc::new(gated(&gate));
    let runs: Vec<_> = (0..LOADER_WORKERS + LOADER_QUEUE)
        .map(|_| {
            let engine = Arc::clone(&engine);
            tokio::spawn(async move { engine.run_in(space(), calling("hold")).await })
        })
        .collect();
    tokio::time::timeout(Duration::from_secs(5), gate.entered(LOADER_WORKERS))
        .await
        .expect("every worker has a run inside before any ends");
    gate.open();
    for run in runs {
        run.await.expect("the task ends").expect("a run");
    }
    let state = gate.lock();
    assert_eq!(state.most_inside, LOADER_WORKERS);
    assert_eq!(state.order.len(), LOADER_WORKERS + LOADER_QUEUE);
    let first: Vec<_> = state.order[..LOADER_WORKERS].iter().collect();
    let threads: std::collections::HashSet<_> = first.iter().map(|entry| entry.thread).collect();
    assert_eq!(threads.len(), LOADER_WORKERS);
    assert!(first
        .iter()
        .all(|entry| entry.thread_name.as_deref() == Some("combined-loader-run")));
}

/// [`calling`] with the longest time limit a panel type may name.
fn calling_long(label: &str) -> LoaderRequest {
    LoaderRequest {
        time_limit_secs: combined::model::TIME_LIMIT_MAX_SECS,
        ..calling(label)
    }
}

/// Asserts that a long run of either kind is refused at once.
fn assert_long_busy(engine: &QuickJsLoaderEngine) {
    use futures::FutureExt;

    let loader = Box::pin(engine.run_in(space(), calling_long("second"))).now_or_never();
    assert_eq!(loader, Some(Err(LoaderEngineError::LongBusy)));
    let scheduled =
        Box::pin(engine.run_scheduled(space(), calling_long("second").into(), RunFence::new()))
            .now_or_never();
    assert_eq!(scheduled, Some(Err(LoaderEngineError::LongBusy)));
}

#[tokio::test]
async fn one_long_run_has_its_own_worker() {
    use futures::FutureExt;

    // The long run comes from the scheduler or from run_loader, before or after a full lane.
    for (scheduled, first) in [(true, true), (false, true), (true, false), (false, false)] {
        let gate = Arc::new(Gate::default());
        let engine = gated(&gate);
        let start_long = || async {
            if scheduled {
                engine
                    .run_scheduled(space(), calling_long("long").into(), RunFence::new())
                    .await
                    .map(|reply| reply.into_run())
            } else {
                engine.run_in(space(), calling_long("long")).await
            }
        };
        let mut long = Box::pin(start_long());
        if first {
            assert!((&mut long).now_or_never().is_none());
            gate.entered_within(1).await;
        }
        // Every place of the normal runs, on every normal worker.
        let mut planned: Vec<_> = (0..ENGINE_CONCURRENCY)
            .map(|_| Box::pin(engine.run_scheduled(space(), calling("s").into(), RunFence::new())))
            .collect();
        let mut loaders: Vec<_> = (0..LOADER_WORKERS + LOADER_QUEUE)
            .map(|_| Box::pin(engine.run_in(space(), calling("r"))))
            .collect();
        for run in &mut planned {
            assert!(run.now_or_never().is_none());
        }
        for run in &mut loaders {
            assert!(run.now_or_never().is_none());
        }
        if !first {
            gate.entered_within(LOADER_WORKERS).await;
            assert!((&mut long).now_or_never().is_none());
        }
        gate.entered_within(LOADER_WORKERS + 1).await;
        assert_long_busy(&engine);
        {
            let state = gate.lock();
            assert_eq!(state.inside, LOADER_WORKERS + 1);
            for entry in &state.order {
                let worker = if entry.label == "long" {
                    "combined-loader-long"
                } else {
                    "combined-loader-run"
                };
                assert_eq!(entry.thread_name.as_deref(), Some(worker));
            }
        }
        // The refused run took no place of the normal runs' either: they still end one by one
        // with the long run going.
        gate.open();
        long.await.expect("the long run finishes");
        for run in planned {
            run.await.expect("a scheduled run finishes");
        }
        for run in loaders {
            run.await.expect("a run_loader run finishes");
        }
        assert_eq!(gate.lock().most_inside, LOADER_WORKERS + 1);
        let again = engine.run_in(space(), calling_long("long")).await;
        assert!(again.is_ok(), "its place came back: {again:?}");
    }
}

#[tokio::test]
async fn the_long_place_comes_back() {
    let _serial = SERIAL.lock().await;
    let limit = Duration::from_millis(500);
    let gate = Arc::new(Gate::default());
    let engine = gated_with(
        &gate,
        LoaderLimits {
            time_limit: limit,
            long_time_limit: limit,
            grace: limit,
            ..LoaderLimits::default()
        },
    );
    let scheduled = |label: &str, fence: &RunFence| {
        engine.run_scheduled(space(), calling_long(label).into(), fence.clone())
    };
    // Withdrawn before it started: the place is free with the answer.
    for _ in 0..3 {
        let fence = RunFence::new();
        fence.cancel();
        let skipped = scheduled("skipped", &fence).await;
        assert_eq!(skipped, Err(LoaderEngineError::Cancelled));
    }
    // Withdrawn after it started: only its end gives the place back.
    let fence = RunFence::new();
    let mut withdrawn = Box::pin(scheduled("withdrawn", &fence));
    tokio::select! {
        run = &mut withdrawn => panic!("the run ended while held: {run:?}"),
        () = gate.entered_within(1) => {}
    }
    fence.cancel();
    assert_long_busy(&engine);
    gate.release_one();
    assert!(withdrawn.await.is_ok());

    // Given up in native code, with every normal worker stuck there too.
    let given_up = |run: Result<combined::ports::LoaderRun, LoaderEngineError>| {
        assert_eq!(
            failure(run.expect("a run").output).code,
            RunErrorCode::TimeLimit
        );
    };
    let stuck = || {
        futures::future::join_all(
            (0..LOADER_WORKERS).map(|_| engine.run_in(space(), calling("stuck"))),
        )
    };
    let (long, normal) =
        futures::future::join(engine.run_in(space(), calling_long("long")), stuck()).await;
    given_up(long);
    normal.into_iter().for_each(given_up);
    assert_long_busy(&engine);
    // The normal workers get as many replacements as without it.
    stuck().await.into_iter().for_each(given_up);
    let last = engine.run_in(space(), calling("last")).await;
    assert!(
        matches!(last, Err(LoaderEngineError::Unavailable(_))),
        "{last:?}"
    );
    assert_long_busy(&engine);
    assert_eq!(gate.order().len(), 2 + 2 * LOADER_WORKERS);
    assert_eq!(gate.lock().inside, 1 + 2 * LOADER_WORKERS);

    // Its thread ends, and the next long run starts.
    gate.open();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            match engine.run_in(space(), calling_long("next")).await {
                Err(LoaderEngineError::LongBusy) => {
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
                run => break run.expect("the next long run finishes"),
            }
        }
    })
    .await
    .expect("the place comes back");
}

#[tokio::test]
async fn a_long_run_gets_more_time_than_the_others() {
    let _serial = SERIAL.lock().await;
    let gate = Arc::new(Gate::default());
    let engine = gated_with(
        &gate,
        LoaderLimits {
            time_limit: Duration::from_millis(200),
            grace: Duration::from_secs(20),
            ..LoaderLimits::default()
        },
    );
    let both = futures::future::join(
        engine.run_in(space(), calling("normal")),
        engine.run_in(space(), calling_long("long")),
    );
    let release = async {
        gate.entered_within(2).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        gate.open();
    };
    let ((normal, long), ()) = futures::future::join(both, release).await;
    assert_eq!(
        failure(normal.expect("a run").output).code,
        RunErrorCode::TimeLimit
    );
    assert_eq!(text(long.expect("a run").output), "[]");
}

#[tokio::test]
async fn a_run_past_its_heap_cap_fails_without_affecting_the_others() {
    use futures::FutureExt;

    let _serial = SERIAL.lock().await;
    let gate = Arc::new(Gate::default());
    let engine = gated_with(
        &gate,
        LoaderLimits {
            time_limit: Duration::from_secs(5),
            memory_limit: 8 * 1024 * 1024,
            ..LoaderLimits::default()
        },
    );
    let holder = body(
        r#"const keep = new Array(1e5).fill(1); try { await ctx.cli.run("hold"); } catch (e) {} return keep.length;"#,
    );
    let mut held = Box::pin(engine.run(request(&holder, "{}")));
    assert!((&mut held).now_or_never().is_none());
    gate.entered(1).await;
    let greedy = body("const a = []; for (;;) a.push(new Array(1e5).fill(0));");
    let capped = engine.run(request(&greedy, "{}")).await.expect("a run");
    let capped = failure(capped.output);
    assert_eq!(capped.code, RunErrorCode::MemoryLimit);
    assert!(
        capped.summary.contains("8388608-byte memory limit"),
        "{}",
        capped.summary
    );
    gate.open();
    let held = held.await.expect("the held run finishes");
    assert_eq!(text(held.output), "100000");
    let next = engine
        .run(request(&body("return [];"), "{}"))
        .await
        .expect("a run");
    assert_eq!(text(next.output), "[]");
}

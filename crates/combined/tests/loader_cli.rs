//! `ctx.cli.run` through the loader engine's public surface, over a scripted `CliSources`: the
//! results a loader sees, the refusals it can catch, the run codes of the ones it doesn't, the
//! call budget and the trace. Nothing here runs a command or asserts wall-clock time.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    empty_with_errors_summary, finish_run, Descriptor, DescriptorSpec, RecordTypeRegistry,
    RunReport,
};
use combined::model::{Checkout, EntryState, OutputFormat, SourceMode, SpaceId};
use combined::ports::{
    CatalogEntry, CliAnswer, CliCall, CliErrorCode, CliSources, CliValue, LoaderEngine,
    LoaderFailure, LoaderOutput, LoaderRequest, LoaderRun, RunErrorCode, SettingsState,
    SourceCatalog, TraceOutcome, WallClock, NOT_APPROVED, TRACE_MAX_ENTRIES,
};
use serde_json::{json, Value};

const BAD_ARGS: &str = "ctx.cli.run takes a label string and an args object of the source's slots (omit args for a source with none)";

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

/// A `CliSources` that records each call and answers from a script; with the script empty, it
/// denies.
#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<CliCall>>,
    answers: Mutex<VecDeque<CliAnswer>>,
    catalog: SourceCatalog,
}

impl Scripted {
    fn answering(answers: Vec<CliAnswer>) -> Arc<Scripted> {
        Arc::new(Scripted {
            answers: Mutex::new(answers.into()),
            ..Scripted::default()
        })
    }

    fn calls(&self) -> Vec<CliCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CliSources for Scripted {
    fn run(&self, call: CliCall) -> CliAnswer {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(call);
        self.answers
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .pop_front()
            .unwrap_or_else(CliAnswer::denied)
    }

    fn list_sources(&self) -> SourceCatalog {
        self.catalog.clone()
    }
}

fn text(label: &str, text: &str, fetched: u64, outcome: TraceOutcome) -> CliAnswer {
    CliAnswer::value(label, CliValue::Text(text.into()), fetched, outcome)
}

fn json_value(label: &str, value: &str) -> CliAnswer {
    CliAnswer::value(
        label,
        CliValue::Json(value.into()),
        1_700_000_000_000,
        TraceOutcome::Ok,
    )
}

fn engine_with(limits: LoaderLimits, sources: &Arc<Scripted>) -> QuickJsLoaderEngine {
    let sources: Arc<dyn CliSources> = sources.clone();
    QuickJsLoaderEngine::start_with_sources(limits, Arc::new(FixedClock), sources)
}

/// The loader `export default async function load(ctx) { <body> }`.
fn request(body: &str) -> LoaderRequest {
    LoaderRequest {
        checkout: None,
        page: None,
        source: format!("export default async function load(ctx) {{ {body} }}"),
        params: "{}".to_owned(),
        selection: None,
        allowed_cli: None,
        mcp_access: combined::ports::McpAccess::Denied,
        events: combined::ports::LoaderEvents::default(),
        stream_mode: combined::ports::StreamMode::Off,
        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
        record_schema: None,
    }
}

async fn run_in_work(sources: &Arc<Scripted>, body: &str) -> LoaderRun {
    engine_with(LoaderLimits::default(), sources)
        .run_in(SpaceId("/work".to_owned()), request(body))
        .await
        .expect("the engine answers")
}

fn value(output: LoaderOutput) -> Value {
    match output {
        LoaderOutput::Returned(text) => serde_json::from_str(&text).expect("the result is JSON"),
        other => panic!("expected a result, got {other:?}"),
    }
}

fn failure(output: LoaderOutput) -> LoaderFailure {
    match output {
        LoaderOutput::Failed(failure) => failure,
        other => panic!("expected a failure, got {other:?}"),
    }
}

#[tokio::test]
async fn ctx_cli_run_returns_text_or_parsed_json() {
    let sources = Scripted::answering(vec![
        text("t", "hello\n", 1_700_000_000_000, TraceOutcome::Ok),
        json_value("j", r#"{"a":[1,2]}"#),
    ]);
    let run = run_in_work(
        &sources,
        r#"const a = await ctx.cli.run("t"); const b = await ctx.cli.run("j", { x: 1 }); return [a, b];"#,
    )
    .await;
    assert_eq!(
        value(run.output),
        json!([{"text": "hello\n"}, {"a": [1, 2]}])
    );
    let space = Some(SpaceId("/work".to_owned()));
    let calls = sources.calls();
    assert_eq!(calls.len(), 2);
    assert_eq!(
        (&calls[0].label, &calls[0].args, &calls[0].space),
        (&"t".to_owned(), &None, &space)
    );
    assert_eq!(
        (&calls[1].label, &calls[1].args, &calls[1].space),
        (&"j".to_owned(), &Some(r#"{"x":1}"#.to_owned()), &space)
    );
}

#[tokio::test]
async fn a_runs_checkout_goes_with_each_of_its_calls() {
    let there = Arc::new(Checkout {
        branch: "fix".to_owned(),
        git_folder: "/trees/one/.git".into(),
        folder: None,
    });
    for checkout in [None, Some(there)] {
        let answers = (0..2).map(|at| text("t", "hi", at, TraceOutcome::Ok));
        let sources = Scripted::answering(answers.collect());
        let body = "await ctx.cli.run(\"t\"); await ctx.cli.run(\"t\"); return [];";
        engine_with(LoaderLimits::default(), &sources)
            .run_in(
                SpaceId("/work".to_owned()),
                LoaderRequest {
                    checkout: checkout.clone(),
                    ..request(body)
                },
            )
            .await
            .expect("the engine answers");
        let calls = sources.calls();
        assert_eq!(calls.len(), 2);
        assert!(calls.iter().all(
            |call| call.checkout == checkout && call.space == Some(SpaceId("/work".to_owned()))
        ));
    }
}

#[tokio::test]
async fn each_refusal_is_a_catchable_source_error() {
    let codes = [
        CliErrorCode::NotApproved,
        CliErrorCode::BadArgs,
        CliErrorCode::SourceFailed,
        CliErrorCode::SourceTimeout,
        CliErrorCode::RateLimited,
    ];
    let sources = Scripted::answering(
        codes
            .iter()
            .map(|code| CliAnswer::refused("s", *code, format!("daemon says {}", code.as_str())))
            .collect(),
    );
    let run = run_in_work(
        &sources,
        r#"const seen = [];
for (let i = 0; i < 5; i += 1) {
  try {
    await ctx.cli.run("s");
    seen.push("returned");
  } catch (e) {
    seen.push([e instanceof Error, e.name, e.code, e.message]);
  }
}
return seen;"#,
    )
    .await;
    let expected: Vec<Value> = codes
        .iter()
        .map(|code| {
            json!([
                true,
                "SourceError",
                code.as_str(),
                format!("daemon says {}", code.as_str())
            ])
        })
        .collect();
    assert_eq!(value(run.output), Value::Array(expected));
}

#[tokio::test]
async fn an_uncaught_not_approved_fails_the_run_with_not_approved() {
    let sources = Scripted::answering(vec![CliAnswer::denied()]);
    let run = run_in_work(&sources, r#"return await ctx.cli.run("git");"#).await;
    let failure = failure(run.output);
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
async fn an_uncaught_source_failure_is_a_loader_error() {
    let sources = Scripted::answering(vec![CliAnswer::refused(
        "s",
        CliErrorCode::SourceFailed,
        "s: the command exited with status 1".to_owned(),
    )]);
    let run = run_in_work(&sources, r#"return await ctx.cli.run("s");"#).await;
    let failure = failure(run.output);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(failure.summary, "the loader threw");
    let message = failure.loader_message.expect("a loader message");
    assert!(
        message.starts_with("SourceError: s: the command exited with status 1"),
        "{message}"
    );
}

#[tokio::test]
async fn a_forged_not_approved_is_a_loader_error() {
    let forge = r#"const e = new Error("forged"); e.name = "SourceError"; e.code = "not_approved"; throw e;"#;
    let sources = Scripted::answering(vec![]);
    let run = run_in_work(&sources, forge).await;
    let failure = failure(run.output);
    assert_eq!(failure.code, RunErrorCode::LoaderError);
    assert_eq!(failure.summary, "the loader threw");
    assert!(sources.calls().is_empty());

    let sources = Scripted::answering(vec![CliAnswer::refused(
        "s",
        CliErrorCode::SourceFailed,
        "s: failed".to_owned(),
    )]);
    let both = format!(r#"try {{ await ctx.cli.run("s"); }} catch (e) {{}} {forge}"#);
    let run = run_in_work(&sources, &both).await;
    assert_eq!(failure_code(run.output), RunErrorCode::LoaderError);
}

fn failure_code(output: LoaderOutput) -> RunErrorCode {
    failure(output).code
}

#[tokio::test]
async fn args_must_be_an_object() {
    let sources = Scripted::answering(vec![]);
    let run = run_in_work(
        &sources,
        r#"const seen = [];
const tries = [() => ctx.cli.run("s", [1]), () => ctx.cli.run("s", null), () => ctx.cli.run("s", "s"), () => ctx.cli.run(5), () => ctx.cli.run("s", { b: 1n })];
for (const attempt of tries) {
  try {
    await attempt();
    seen.push("returned");
  } catch (e) {
    seen.push([e.name, e.code, e.message]);
  }
}
return seen;"#,
    )
    .await;
    let row = json!(["SourceError", "bad_args", BAD_ARGS]);
    assert_eq!(value(run.output), json!([row, row, row, row, row]));
    assert!(sources.calls().is_empty());
}

#[tokio::test]
async fn the_call_budget_leaves_the_run_its_margin() {
    let sources = Scripted::answering(vec![json_value("j", "1")]);
    let limits = LoaderLimits {
        time_limit: Duration::from_secs(2),
        ..LoaderLimits::default()
    };
    let run = engine_with(limits, &sources)
        .run_in(
            SpaceId("/work".to_owned()),
            request(r#"return await ctx.cli.run("j");"#),
        )
        .await
        .expect("the engine answers");
    assert_eq!(value(run.output), json!(1));
    let calls = sources.calls();
    assert_eq!(calls.len(), 1);
    assert!(calls[0].budget_ms <= 1_500, "{}", calls[0].budget_ms);
}

#[tokio::test]
async fn cli_is_frozen_and_present() {
    let sources = Scripted::answering(vec![]);
    let run = run_in_work(
        &sources,
        r#"let assigned = "no error";
try { ctx.cli.run = () => 1; } catch (e) { assigned = e.name; }
let replaced = "no error";
try { ctx.cli = {}; } catch (e) { replaced = e.name; }
return { present: "cli" in ctx, keys: Object.keys(ctx), frozen: Object.isFrozen(ctx.cli), kind: typeof ctx.cli.run, assigned, replaced, mcp: typeof ctx.mcp.call };"#,
    )
    .await;
    assert_eq!(
        value(run.output),
        json!({
            "present": true,
            "keys": ["params", "cli", "mcp", "event", "events", "check"],
            "frozen": true,
            "kind": "function",
            "assigned": "TypeError",
            "replaced": "TypeError",
            "mcp": "function",
        })
    );
}

#[tokio::test]
async fn a_run_without_a_space_passes_none() {
    let sources = Scripted::answering(vec![]);
    let engine = engine_with(LoaderLimits::default(), &sources);
    let body = r#"try { await ctx.cli.run("s"); } catch (e) { return e.code; }"#;
    let run = engine.run(request(body)).await.expect("the engine answers");
    assert_eq!(value(run.output), json!("not_approved"));
    let run = engine
        .run_in(SpaceId("/work".to_owned()), request(body))
        .await
        .expect("the engine answers");
    assert_eq!(value(run.output), json!("not_approved"));
    let spaces: Vec<_> = sources.calls().into_iter().map(|call| call.space).collect();
    assert_eq!(spaces, [None, Some(SpaceId("/work".to_owned()))]);
}

#[tokio::test]
async fn list_sources_comes_from_the_sources() {
    let mut catalog = SourceCatalog {
        settings: SettingsState::Loaded,
        sources: vec![CatalogEntry {
            label: "s".to_owned(),
            state: EntryState::Approved,
            program: "/bin/pwd".to_owned(),
            args: Vec::new(),
            slots: Vec::new(),
            env_names: vec!["TOKEN".to_owned()],
            mode: SourceMode::Run,
            output: OutputFormat::Text,
            timeout_ms: 8_000,
            ttl_ms: 10_000,
            cache: Default::default(),
        }],
        mcp_sources: Vec::new(),
    };
    catalog.add_mcp_source(
        "s".to_owned(),
        EntryState::Approved,
        "http",
        vec!["issues.read".to_owned()],
    );
    let sources = Arc::new(Scripted {
        catalog: catalog.clone(),
        ..Scripted::default()
    });
    let engine = engine_with(LoaderLimits::default(), &sources);
    assert_eq!(engine.list_sources(), catalog);
}

#[tokio::test]
async fn the_trace_records_each_call_and_the_oldest_fetch() {
    let sources = Scripted::answering(vec![
        text("a", "x", 1_700_000_000_500, TraceOutcome::Ok),
        text("a", "x", 1_700_000_000_200, TraceOutcome::Cached),
        text("b", "x", 1_700_000_000_900, TraceOutcome::Shared),
        CliAnswer::refused("c", CliErrorCode::SourceFailed, "c: failed".to_owned()),
        CliAnswer::refused("d", CliErrorCode::SourceTimeout, "d: timed out".to_owned()),
        CliAnswer::denied(),
    ]);
    let run = run_in_work(
        &sources,
        r#"for (const label of ["a", "a", "b", "c", "d", "unknown"]) {
  try { await ctx.cli.run(label); } catch (e) {}
}
return [];"#,
    )
    .await;
    assert_eq!(
        run.trace.to_json(),
        concat!(
            r#"{"entries":["#,
            r#"{"kind":"cli","label":"a","outcome":"ok"},"#,
            r#"{"kind":"cli","label":"a","outcome":"cached"},"#,
            r#"{"kind":"cli","label":"b","outcome":"shared"},"#,
            r#"{"kind":"cli","label":"c","outcome":"failed"},"#,
            r#"{"kind":"cli","label":"d","outcome":"timeout"},"#,
            r#"{"kind":"cli","label":"not approved","outcome":"denied"}"#,
            r#"],"dropped":0}"#
        )
    );
    assert_eq!(run.trace.sources_as_of_ms(), Some(1_700_000_000_200));
}

/// A refusal the loader catches after the trace has filled is still the daemon's fact: the
/// `empty_with_errors` summary shows the daemon's not-approved text, never the loader's label
/// (#206).
#[tokio::test]
async fn a_caught_refusal_after_the_trace_fills_never_shows_the_label() {
    let label = "private-fixture-label";
    let mut answers: Vec<CliAnswer> = (0..64)
        .map(|_| text("a", "x", 1_700_000_000_000, TraceOutcome::Cached))
        .collect();
    answers.push(CliAnswer::denied());
    let sources = Scripted::answering(answers);
    let run = run_in_work(
        &sources,
        &format!(
            r#"for (let i = 0; i < 64; i += 1) await ctx.cli.run("a");
try {{
  await ctx.cli.run("{label}");
  return [];
}} catch (e) {{
  return {{ type: "combine/log@1", records: [], errors: [
    {{ source: "{label}", code: "source_failed", message: "{label}: " + e.code }},
  ] }};
}}"#
        ),
    )
    .await;
    assert_eq!(run.trace.entries().len(), TRACE_MAX_ENTRIES);
    assert_eq!(run.trace.dropped(), 1);
    assert!(run.trace.refused_not_approved());

    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        y_axis: None,
        plugin: None,
    })
    .expect("a valid descriptor");
    let RunReport::Valid(valid) = finish_run(registry, &descriptor, &run) else {
        panic!("a valid result");
    };
    let summary = empty_with_errors_summary(&valid, &run.trace);
    assert_eq!(
        summary,
        format!("the loader returned no records and 1 error; the first is source_failed: {NOT_APPROVED}")
    );
    assert!(!summary.contains(label), "{summary}");
}

fn request_allowing(body: &str, labels: &[&str]) -> LoaderRequest {
    LoaderRequest {
        checkout: None,
        page: None,
        allowed_cli: Some(labels.iter().map(|label| (*label).to_owned()).collect()),
        mcp_access: combined::ports::McpAccess::Denied,
        events: combined::ports::LoaderEvents::default(),
        stream_mode: combined::ports::StreamMode::Off,
        record_schema: None,
        ..request(body)
    }
}

async fn run_allowing(sources: &Arc<Scripted>, body: &str, labels: &[&str]) -> LoaderRun {
    engine_with(LoaderLimits::default(), sources)
        .run_in(SpaceId("/work".to_owned()), request_allowing(body, labels))
        .await
        .expect("the engine answers")
}

#[tokio::test]
async fn an_undeclared_label_is_not_approved_like_an_unknown_one() {
    let sources = Scripted::answering(vec![text("t", "hi", 1, TraceOutcome::Ok)]);
    let run = run_allowing(
        &sources,
        r#"try { await ctx.cli.run("other"); return "returned"; }
catch (e) { return [e.name, e.code, e.message]; }"#,
        &["t"],
    )
    .await;
    let denied = CliAnswer::denied();
    let error = denied.result.expect_err("a denial");
    assert_eq!(
        value(run.output),
        json!(["SourceError", "not_approved", error.message])
    );
    assert!(sources.calls().is_empty(), "the sources never heard of it");
    assert_eq!(
        run.trace.to_json(),
        r#"{"entries":[{"kind":"cli","label":"not approved","outcome":"denied"}],"dropped":0}"#
    );
}

#[tokio::test]
async fn an_uncaught_undeclared_label_fails_the_run_as_not_approved() {
    let sources = Scripted::answering(vec![]);
    let run = run_allowing(&sources, r#"return await ctx.cli.run("other");"#, &[]).await;
    assert_eq!(failure(run.output).code, RunErrorCode::NotApproved);
    assert!(sources.calls().is_empty());
}

#[tokio::test]
async fn a_declared_label_still_needs_its_cli_approval() {
    let sources = Scripted::answering(vec![
        text("t", "ok", 1, TraceOutcome::Ok),
        CliAnswer::denied(),
    ]);
    let run = run_allowing(
        &sources,
        r#"const a = await ctx.cli.run("t");
let b;
try { await ctx.cli.run("t"); } catch (e) { b = e.code; }
return [a, b];"#,
        &["t"],
    )
    .await;
    assert_eq!(value(run.output), json!([{"text": "ok"}, "not_approved"]));
    assert_eq!(sources.calls().len(), 2);
}

#[tokio::test]
async fn no_capability_filter_is_l2_behaviour() {
    let sources = Scripted::answering(vec![text("anything", "ok", 1, TraceOutcome::Ok)]);
    let run = run_in_work(&sources, r#"return await ctx.cli.run("anything");"#).await;
    assert_eq!(value(run.output), json!({"text": "ok"}));
    assert_eq!(sources.calls()[0].label, "anything");
}

//! `ctx.cli.stream` and `onLines` through the loader engine's public surface, over a scripted
//! `CliSources` that implements `check_stream`: what a load run asks to stream, the refusals a
//! loader sees, the context and records of a lines run on the stream lane. Nothing here runs a
//! command.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, PoisonError};

use combined::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use combined::ports::{
    CliAnswer, CliCall, CliSources, LoaderEngine, LoaderEngineError, LoaderEvents, LoaderFailure,
    LoaderOutput, LoaderRequest, LoaderRun, RunErrorCode, SourceCatalog, StreamMode, StreamRefusal,
    StreamRequest, StreamSpec, TraceKind, TraceOutcome, WallClock,
};
use serde_json::{json, Value};

const NOT_AVAILABLE: &str =
    "ctx.cli.stream is available only in load, in a plugin panel whose type produces combine/log@1, or combine/series@1 or combine/row@1 without paging, kind and selection";
const ONCE: &str = "ctx.cli.stream can be called once per run";
const BAD_ARGS: &str = "ctx.cli.stream takes a label string and an args object of the source's slots (omit args for a source with none)";

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

fn spec(label: &str) -> StreamSpec {
    StreamSpec {
        label: label.to_owned(),
        definition_hash: "hash".to_owned(),
        program: "tail".to_owned(),
        args: vec!["-F".to_owned(), "app.log".to_owned()],
        env: BTreeMap::new(),
    }
}

/// A `CliSources` that answers `check_stream` from a table, recording each call, and denies
/// `run`.
#[derive(Default)]
struct Scripted {
    streams: BTreeMap<String, Result<StreamSpec, StreamRefusal>>,
    checked: Mutex<Vec<(String, String)>>,
}

impl Scripted {
    fn with(streams: Vec<(&str, Result<StreamSpec, StreamRefusal>)>) -> Arc<Scripted> {
        Arc::new(Scripted {
            streams: streams
                .into_iter()
                .map(|(label, answer)| (label.to_owned(), answer))
                .collect(),
            checked: Mutex::default(),
        })
    }

    fn checked(&self) -> Vec<(String, String)> {
        self.checked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl CliSources for Scripted {
    fn run(&self, _call: CliCall) -> CliAnswer {
        CliAnswer::denied()
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }

    fn check_stream(&self, label: &str, args_text: &str) -> Result<StreamSpec, StreamRefusal> {
        self.checked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((label.to_owned(), args_text.to_owned()));
        self.streams
            .get(label)
            .cloned()
            .unwrap_or(Err(StreamRefusal::NotApproved))
    }
}

fn sources() -> Arc<Scripted> {
    Scripted::with(vec![
        ("tail", Ok(spec("tail"))),
        ("run-entry", Err(StreamRefusal::NotApproved)),
        ("slots", Err(StreamRefusal::BadArgs)),
    ])
}

fn engine(sources: &Arc<Scripted>) -> QuickJsLoaderEngine {
    let sources: Arc<dyn CliSources> = sources.clone();
    QuickJsLoaderEngine::start_with_sources(LoaderLimits::default(), Arc::new(FixedClock), sources)
}

fn lane(sources: &Arc<Scripted>) -> QuickJsLoaderEngine {
    let sources: Arc<dyn CliSources> = sources.clone();
    QuickJsLoaderEngine::start_with_shape(EngineShape::stream_lane(), Arc::new(FixedClock), sources)
}

/// A loader whose `load` is `<body>`, followed by `extra` module code.
fn loader(body: &str, extra: &str, stream_mode: StreamMode) -> LoaderRequest {
    LoaderRequest {
        checkout: None,
        page: None,
        source: format!("export default async function load(ctx) {{ {body} }}\n{extra}"),
        params: r#"{"pod":"web"}"#.to_owned(),
        selection: None,
        allowed_cli: None,
        mcp_access: combined::ports::McpAccess::Denied,
        events: LoaderEvents::default(),
        stream_mode,
        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
        record_schema: None,
    }
}

async fn load(sources: &Arc<Scripted>, request: LoaderRequest) -> LoaderRun {
    engine(sources)
        .run(request)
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

/// `[name, code, message]` of what `ctx.cli.stream(<call>)` throws.
fn caught(call: &str) -> String {
    format!(
        "try {{ ctx.cli.stream({call}); return 'no error'; }} \
         catch (e) {{ return [e.name, e.code ?? null, e.message]; }}"
    )
}

#[tokio::test]
async fn a_stream_call_yields_the_resolved_spec_and_whether_the_module_has_on_lines() {
    let sources = sources();
    let plain = load(
        &sources,
        loader(
            r#"ctx.cli.stream("tail", { file: "app.log" }); return [];"#,
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(value(plain.output), json!([]));
    assert_eq!(
        plain.stream,
        Some(StreamRequest {
            spec: spec("tail"),
            on_lines: false,
            mode: StreamMode::Log,
            window_secs: None,
        })
    );
    assert_eq!(
        sources.checked(),
        vec![("tail".to_owned(), r#"{"file":"app.log"}"#.to_owned())]
    );

    let mapped = load(
        &sources,
        loader(
            r#"const r = ctx.cli.stream("tail"); return [r === undefined];"#,
            "export async function onLines(ctx, lines) { return []; }",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(value(mapped.output), json!([true]));
    assert!(mapped.stream.expect("a stream").on_lines);
    assert_eq!(sources.checked()[1], ("tail".to_owned(), String::new()));

    let not_a_function = load(
        &sources,
        loader(
            r#"ctx.cli.stream("tail"); return [];"#,
            "export const onLines = 3;",
            StreamMode::Log,
        ),
    )
    .await;
    assert!(!not_a_function.stream.expect("a stream").on_lines);
}

#[tokio::test]
async fn a_run_that_asks_for_nothing_or_fails_streams_nothing() {
    let sources = sources();
    assert_eq!(
        load(&sources, loader("return [];", "", StreamMode::Log))
            .await
            .stream,
        None
    );
    let failed = load(
        &sources,
        loader(
            r#"ctx.cli.stream("tail"); throw new Error("no");"#,
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(failure(failed.output).code, RunErrorCode::LoaderError);
    assert_eq!(failed.stream, None);
}

#[tokio::test]
async fn the_two_type_errors() {
    let sources = sources();
    let unavailable = load(&sources, loader(&caught(r#""tail""#), "", StreamMode::Off)).await;
    assert_eq!(
        value(unavailable.output),
        json!(["TypeError", null, NOT_AVAILABLE])
    );
    assert_eq!(unavailable.stream, None);
    assert!(sources.checked().is_empty());

    let twice = load(
        &sources,
        loader(
            &format!(r#"ctx.cli.stream("tail"); {}"#, caught(r#""tail""#)),
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(value(twice.output), json!(["TypeError", null, ONCE]));
    assert_eq!(
        twice.stream.expect("the first call stands").spec,
        spec("tail")
    );
    assert_eq!(sources.checked().len(), 1);
}

#[tokio::test]
async fn a_chart_or_a_table_needs_on_lines_and_only_a_time_chart_has_a_window() {
    const ON_LINES: &str = "export function onLines(ctx, lines) { return []; }";
    const NO_ON_LINES: &str =
        "ctx.cli.stream needs an exported onLines(ctx, lines) in a chart or a table";
    const BAD_OPTIONS: &str = "ctx.cli.stream's third argument is { window_secs }, a whole number \
         from 10 to 86400, and only for a combine/series@1 chart with x_axis time";
    let sources = sources();
    let refused = |message: &str| json!(["TypeError", null, message]);
    for mode in [StreamMode::Points, StreamMode::Replace] {
        let run = load(&sources, loader(&caught(r#""tail""#), "", mode)).await;
        assert_eq!(value(run.output), refused(NO_ON_LINES));
        assert_eq!(run.stream, None);

        let run = load(
            &sources,
            loader(r#"ctx.cli.stream("tail"); return [];"#, ON_LINES, mode),
        )
        .await;
        let stream = run.stream.expect("a stream");
        assert_eq!(
            (stream.on_lines, stream.mode, stream.window_secs),
            (true, mode, None)
        );
    }
    for (options, window) in [
        ("{ window_secs: 10 }", Some(10)),
        ("{ window_secs: 86400 }", Some(86_400)),
        ("{}", None),
        ("undefined", None),
    ] {
        let body = format!(r#"ctx.cli.stream("tail", {{}}, {options}); return [];"#);
        let run = load(&sources, loader(&body, ON_LINES, StreamMode::Points)).await;
        assert_eq!(run.stream.expect(options).window_secs, window, "{options}");
    }
    for options in [
        "{ window_secs: 9 }",
        "{ window_secs: 86401 }",
        "{ window_secs: 10.5 }",
        "{ window_secs: \"60\" }",
        "{ window: 60 }",
        "null",
        "60",
        "[60]",
    ] {
        let call = caught(&format!(r#""tail", {{}}, {options}"#));
        let run = load(&sources, loader(&call, ON_LINES, StreamMode::Points)).await;
        assert_eq!(value(run.output), refused(BAD_OPTIONS), "{options}");
        assert_eq!(run.stream, None, "{options}");
    }
    let call = caught(r#""tail", {}, { window_secs: 60 }"#);
    let run = load(&sources, loader(&call, ON_LINES, StreamMode::Replace)).await;
    assert_eq!(value(run.output), refused(BAD_OPTIONS));
}

#[tokio::test]
async fn a_bad_label_or_args_shape_is_bad_args() {
    let sources = sources();
    for call in [
        "7",
        "{}",
        r#""tail", 3"#,
        r#""tail", [1]"#,
        r#""tail", null"#,
    ] {
        let run = load(&sources, loader(&caught(call), "", StreamMode::Log)).await;
        assert_eq!(
            value(run.output),
            json!(["SourceError", "bad_args", BAD_ARGS]),
            "{call}"
        );
        assert_eq!(run.stream, None, "{call}");
    }
    assert!(sources.checked().is_empty());
}

#[tokio::test]
async fn an_undeclared_unapproved_or_run_entry_label_is_not_approved() {
    let sources = sources();
    let not_approved = json!([
        "SourceError",
        "not_approved",
        CliAnswer::denied().result.expect_err("denied").message
    ]);

    let mut undeclared = loader(&caught(r#""tail""#), "", StreamMode::Log);
    undeclared.allowed_cli = Some(Vec::new());
    let run = load(&sources, undeclared).await;
    assert_eq!(value(run.output), not_approved);
    assert!(sources.checked().is_empty());

    for label in ["unknown", "run-entry"] {
        let run = load(
            &sources,
            loader(&caught(&format!("{label:?}")), "", StreamMode::Log),
        )
        .await;
        assert_eq!(value(run.output), not_approved, "{label}");
        assert_eq!(run.stream, None);
    }

    let uncaught = load(
        &sources,
        loader(
            r#"ctx.cli.stream("unknown"); return [];"#,
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(failure(uncaught.output).code, RunErrorCode::NotApproved);

    let slots = load(
        &sources,
        loader(&caught(r#""slots", { a: 1 }"#), "", StreamMode::Log),
    )
    .await;
    assert_eq!(
        value(slots.output),
        json!(["SourceError", "bad_args", BAD_ARGS])
    );
}

#[tokio::test]
async fn the_trace_names_an_approved_label_and_hides_a_refused_one() {
    let sources = sources();
    let ok = load(
        &sources,
        loader(r#"ctx.cli.stream("tail"); return [];"#, "", StreamMode::Log),
    )
    .await;
    let entries = ok.trace.entries();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].kind, TraceKind::Cli);
    assert_eq!(entries[0].label, "tail");
    assert_eq!(entries[0].outcome, TraceOutcome::Ok);

    let mut undeclared = loader(&caught(r#""tail""#), "", StreamMode::Log);
    undeclared.allowed_cli = Some(Vec::new());
    for request in [
        loader(&caught(r#""unknown""#), "", StreamMode::Log),
        undeclared,
    ] {
        let denied = load(&sources, request).await;
        let entries = denied.trace.entries();
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].kind, TraceKind::Cli);
        assert_eq!(entries[0].label, "not approved");
        assert_eq!(entries[0].outcome, TraceOutcome::Denied);
    }
}

#[tokio::test]
async fn ctx_cli_run_of_a_stream_entry_is_not_approved() {
    let sources = sources();
    let run = load(
        &sources,
        loader(
            r#"try { await ctx.cli.run("tail"); return "ran"; } catch (e) { return [e.code]; }"#,
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(value(run.output), json!(["not_approved"]));
}

#[tokio::test]
async fn an_unavailable_ctx_member_names_the_supported_members() {
    let sources = sources();
    let run = load(
        &sources,
        loader(
            r#"try { ctx.files; } catch (e) { return [e.message]; }"#,
            "",
            StreamMode::Log,
        ),
    )
    .await;
    assert_eq!(
        value(run.output),
        json!(["ctx.files isn't available: in this release a loader's ctx has only params, cli, mcp, check, event and events"])
    );
}

fn lines_text() -> String {
    json!([
        {"at": "2026-01-01T00:00:00.000Z", "text": "one"},
        {"at": "2026-01-01T00:00:00.100Z", "text": "two"},
    ])
    .to_string()
}

async fn map(sources: &Arc<Scripted>, extra: &str) -> Result<LoaderRun, LoaderEngineError> {
    lane(sources)
        .run_lines(loader("return [];", extra, StreamMode::Off), lines_text())
        .await
}

#[tokio::test]
async fn on_lines_gets_frozen_lines_and_its_records_come_back() {
    let sources = sources();
    let run = map(
        &sources,
        r#"export async function onLines(ctx, lines) {
             const frozen = Object.isFrozen(lines) && lines.every((line) => Object.isFrozen(line));
             return [{ at: lines[0].at, text: lines.map((line) => line.text).join("+"), frozen }];
           }"#,
    )
    .await
    .expect("the lane answers");
    assert_eq!(
        value(run.output),
        json!([{"at": "2026-01-01T00:00:00.000Z", "text": "one+two", "frozen": true}])
    );
    assert_eq!(run.stream, None);
}

#[tokio::test]
async fn both_lines_entry_points_discard_selection_context() {
    let sources = sources();
    for sample in [false, true] {
        let runner = if sample {
            engine(&sources)
        } else {
            lane(&sources)
        };
        let mut request = loader(
            "return [];",
            r#"export async function onLines(ctx, lines) {
  let state = false;
  try { ctx.state; } catch (e) { state = e instanceof TypeError; }
  let mcp;
  try { await ctx.mcp.call("tracker", "Read", {}); } catch (e) { mcp = [e.name, e.code, e.message]; }
  return { keys: Object.keys(ctx), state, selection: ctx.selection === undefined, lines, mcp };
}"#,
            StreamMode::Off,
        );
        request.selection = Some(combined::model::SelectionContext {
            state: [("selected_issue".to_owned(), json!({"id": "held"}))].into(),
            last: Some("selected_issue".to_owned()),
        });
        let run = if sample {
            runner.run_loader_lines(request, lines_text()).await
        } else {
            runner.run_lines(request, lines_text()).await
        }
        .expect("a lines run");
        assert_eq!(
            value(run.output),
            json!({
                "keys": ["params", "cli", "mcp", "event", "events", "check"],
                "state": true, "selection": true,
                "lines": serde_json::from_str::<Value>(&lines_text()).expect("JSON"),
                "mcp": ["SourceError", "not_approved", "MCP tool is not approved"],
            })
        );
    }
}

#[tokio::test]
async fn a_lines_run_sees_the_base_params_and_nothing_else() {
    let sources = sources();
    let run = map(
        &sources,
        r#"export async function onLines(ctx, lines) {
             const seen = { params: ctx.params, event: ctx.event };
             try { await ctx.cli.run("tail"); } catch (e) { seen.run = e.code; }
             try { ctx.cli.stream("tail"); } catch (e) { seen.stream = [e.name, e.message]; }
             try { ctx.events.recent(["x/y"]); } catch (e) { seen.recent = e.code; }
             return [seen];
           }"#,
    )
    .await
    .expect("the lane answers");
    assert_eq!(
        value(run.output),
        json!([{
            "params": {"pod": "web"},
            "event": null,
            "run": "not_approved",
            "stream": ["TypeError", NOT_AVAILABLE],
            "recent": "undeclared_topic",
        }])
    );
    assert!(sources.checked().is_empty());
}

#[tokio::test]
async fn a_loader_without_on_lines_is_a_loader_error() {
    let sources = sources();
    let run = map(&sources, "").await.expect("the lane answers");
    let failed = failure(run.output);
    assert_eq!(failed.code, RunErrorCode::LoaderError);
    assert_eq!(failed.summary, "the loader exports no onLines function");

    let run = map(&sources, "export const onLines = 1;")
        .await
        .expect("the lane answers");
    assert_eq!(
        failure(run.output).summary,
        "the loader exports no onLines function"
    );
}

#[tokio::test]
async fn the_loader_pool_has_no_lines_places() {
    let sources = sources();
    let answer = engine(&sources)
        .run_lines(loader("return [];", "", StreamMode::Off), lines_text())
        .await;
    assert!(matches!(answer, Err(LoaderEngineError::Busy { .. })));
}

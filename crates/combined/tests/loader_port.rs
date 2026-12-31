//! The loader engine port: its run error codes, the trace and its caps (SPEC.md, Loader
//! output).

use async_trait::async_trait;
use combined::model::SpaceId;
use combined::ports::{
    LoaderEngine, LoaderEngineError, LoaderOutput, LoaderRequest, LoaderRun, LoaderView, McpAccess,
    RunErrorCode, RunFence, ScheduledLoaderRequest, ScheduledViewOutcome, Trace, TraceEntry,
    TraceKind, TraceOutcome, TRACE_MAX_BYTES, TRACE_MAX_ENTRIES,
};
use serde_json::Value;

fn entry(label: &str) -> TraceEntry {
    TraceEntry {
        kind: TraceKind::Mcp,
        label: label.to_owned(),
        outcome: TraceOutcome::Ok,
    }
}

/// The text of the entries array inside `to_json`, `[` to `]`.
fn entries_text(trace: &Trace) -> String {
    let json = trace.to_json();
    let start = json.find('[').expect("an entries array");
    let end = json.rfind(']').expect("an entries array");
    json[start..=end].to_owned()
}

#[test]
fn loader_engine_is_object_safe() {
    fn _loader(_: &dyn LoaderEngine) {}
}

#[tokio::test]
async fn the_default_scheduled_reply_has_no_view_receipt() {
    struct OrdinaryEngine;

    #[async_trait]
    impl LoaderEngine for OrdinaryEngine {
        async fn run(&self, _: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
            Ok(LoaderRun {
                output: LoaderOutput::Returned("[]".into()),
                trace: Trace::new(),
                finished_ms: 42,
                stream: None,
            })
        }
    }

    let (view, _) = LoaderView::new("{}".into(), 1, |_| {
        panic!("ordinary engines do not preflight")
    });
    let reply = OrdinaryEngine
        .run_scheduled(
            SpaceId("/work".into()),
            ScheduledLoaderRequest {
                loader: LoaderRequest {
                    checkout: None,
                    source: String::new(),
                    params: "{}".into(),
                    selection: None,
                    page: None,
                    allowed_cli: None,
                    mcp_access: McpAccess::Denied,
                    events: Default::default(),
                    stream_mode: combined::ports::StreamMode::Off,
                    time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
                    record_schema: None,
                },
                view: Some(view),
                emission: Some(combined::ports::LoaderEmission::Shared(Box::new(
                    |_, _, _| panic!("ordinary engines have no emit bridge"),
                ))),
            },
            RunFence::new(),
        )
        .await
        .unwrap();
    let (run, outcome) = reply.into_parts();
    assert_eq!(run.output, LoaderOutput::Returned("[]".into()));
    assert_eq!(run.finished_ms, 42);
    assert_eq!(outcome, ScheduledViewOutcome::Unchecked);
}

#[test]
fn run_error_codes_have_stable_spellings() {
    let spellings: Vec<&str> = RunErrorCode::ALL.iter().map(|c| c.as_str()).collect();
    assert_eq!(
        spellings,
        [
            "loader_error",
            "time_limit",
            "memory_limit",
            "invalid_output",
            "not_approved",
            "empty_with_errors"
        ]
    );
    for code in RunErrorCode::ALL {
        assert_eq!(code.to_string(), code.as_str());
    }
}

#[test]
fn trace_kinds_and_outcomes_have_stable_spellings() {
    let kinds = [
        (TraceKind::Cli, "cli"),
        (TraceKind::Mcp, "mcp"),
        (TraceKind::File, "file"),
        (TraceKind::Terminal, "terminal"),
        (TraceKind::Event, "event"),
    ];
    for (kind, text) in kinds {
        assert_eq!(kind.as_str(), text);
    }
    let outcomes = [
        (TraceOutcome::Ok, "ok"),
        (TraceOutcome::Failed, "failed"),
        (TraceOutcome::Denied, "denied"),
        (TraceOutcome::Timeout, "timeout"),
        (TraceOutcome::Cancelled, "cancelled"),
        (TraceOutcome::Cached, "cached"),
        (TraceOutcome::Shared, "shared"),
    ];
    for (outcome, text) in outcomes {
        assert_eq!(outcome.as_str(), text);
    }
}

#[test]
fn an_empty_trace_is_entries_and_dropped() {
    let trace = Trace::new();
    assert_eq!(trace.to_json(), r#"{"entries":[],"dropped":0}"#);
    assert_eq!(trace.entries_len(), 2);
    assert_eq!(trace.dropped(), 0);
    assert!(trace.entries().is_empty());
    assert_eq!(Trace::default(), trace);
}

#[test]
fn a_trace_keeps_64_entries_and_counts_the_rest() {
    assert_eq!(TRACE_MAX_ENTRIES, 64);
    let mut trace = Trace::new();
    for _ in 0..70 {
        trace.record(TraceEntry::terminal(TraceOutcome::Ok));
    }
    assert_eq!(trace.entries().len(), 64);
    assert_eq!(trace.dropped(), 6);
    let value: Value = serde_json::from_str(&trace.to_json()).expect("valid json");
    assert_eq!(value["entries"].as_array().map(Vec::len), Some(64));
    assert_eq!(value["dropped"], 6);
    assert_eq!(value["entries"][0]["kind"], "terminal");
    assert_eq!(value["entries"][0]["label"], "terminal");
    assert_eq!(value["entries"][0]["outcome"], "ok");
}

#[test]
fn a_trace_keeps_at_most_8_kib_of_json_text() {
    assert_eq!(TRACE_MAX_BYTES, 8_192);
    let mut trace = Trace::new();
    let label = "\"".repeat(100);
    for _ in 0..64 {
        trace.record(entry(&label));
    }
    let kept = trace.entries().len();
    assert!(kept > 0 && kept < 64, "kept {kept}");
    assert_eq!(trace.dropped(), 64 - kept as u64);
    let text = entries_text(&trace);
    assert!(text.len() <= 8_192, "{} bytes", text.len());
    assert_eq!(trace.entries_len(), text.len());
    assert!(trace
        .entries()
        .iter()
        .all(|e| e.encoded_len() == 35 + 3 + 200 + 2));
    let next = trace.entries_len() + 1 + entry(&label).encoded_len();
    assert!(next > 8_192, "the next entry would have fitted");
    let value: Value = serde_json::from_str(&trace.to_json()).expect("valid json");
    assert_eq!(value["entries"].as_array().map(Vec::len), Some(kept));
}

#[test]
fn an_entry_larger_than_the_cap_is_dropped_alone() {
    let mut trace = Trace::new();
    trace.record(entry(&"a".repeat(9_000)));
    assert!(trace.entries().is_empty());
    assert_eq!(trace.dropped(), 1);
    assert_eq!(trace.entries_len(), 2);
    trace.record(entry("small"));
    assert_eq!(trace.entries().len(), 1);
}

#[test]
fn an_entry_reports_its_encoded_length() {
    let e = entry("a\"b");
    let text = serde_json::to_string(&serde_json::json!({
        "kind": "mcp", "label": "a\"b", "outcome": "ok"
    }))
    .expect("json");
    assert_eq!(e.encoded_len(), text.len());
}

#[test]
fn a_denied_call_names_nothing_the_loader_chose() {
    for kind in [
        TraceKind::Cli,
        TraceKind::Mcp,
        TraceKind::File,
        TraceKind::Terminal,
        TraceKind::Event,
    ] {
        let denied = TraceEntry::denied(kind);
        assert_eq!(denied.kind, kind);
        assert_eq!(denied.label, "not approved");
        assert_eq!(denied.outcome, TraceOutcome::Denied);
    }
}

#[test]
fn fixed_labels_are_the_daemons() {
    let file = TraceEntry::project_file(TraceOutcome::Failed);
    assert_eq!(file.kind, TraceKind::File);
    assert_eq!(file.label, "project file");
    assert_eq!(file.outcome, TraceOutcome::Failed);
    let terminal = TraceEntry::terminal(TraceOutcome::Cached);
    assert_eq!(terminal.kind, TraceKind::Terminal);
    assert_eq!(terminal.label, "terminal");
    assert_eq!(terminal.outcome, TraceOutcome::Cached);
}

#[test]
fn a_cli_entry_carries_the_entrys_label() {
    let entry = TraceEntry::cli("git-log", TraceOutcome::Cached);
    assert_eq!(entry.kind, TraceKind::Cli);
    assert_eq!(entry.label, "git-log");
    assert_eq!(entry.outcome, TraceOutcome::Cached);
    let mut trace = Trace::new();
    trace.record(entry);
    assert_eq!(
        trace.to_json(),
        r#"{"entries":[{"kind":"cli","label":"git-log","outcome":"cached"}],"dropped":0}"#
    );
}

#[test]
fn note_fetch_keeps_the_oldest_and_leaves_the_json_alone() {
    let mut trace = Trace::new();
    assert_eq!(trace.sources_as_of_ms(), None);
    let before = trace.to_json();
    trace.note_fetch(500);
    trace.note_fetch(900);
    trace.note_fetch(200);
    trace.note_fetch(300);
    assert_eq!(trace.sources_as_of_ms(), Some(200));
    assert_eq!(trace.to_json(), before);
    assert!(trace.entries().is_empty());
}

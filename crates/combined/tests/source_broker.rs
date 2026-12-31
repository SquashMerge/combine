#![cfg(feature = "test-support")]
//! CLI and MCP approval, arguments, permits, cache, dedup, freshness and backoff.
//! CLI deadlines use the fake clock and `recheck`; MCP uses its absolute caller deadlines.

#[path = "daemon_support/mcp_https.rs"]
mod mcp_https;

use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combined::adapters::fs::settings::FsSettingsWatch;
use combined::adapters::sources::{
    mcp_instant, mcp_now, HttpsFixture, ManagedMcpRunner, McpAdmitted, McpBroker, McpCancel,
};
use combined::core::{
    SourceBroker, SourceLimits, SourceParts, BACKOFF_FIRST_MS, BACKOFF_FORGET_MS, BACKOFF_MAX_MS,
    SOURCE_BACKOFF_MAX_KEYS, SOURCE_CACHE_ENTRY_OVERHEAD_BYTES, SOURCE_CACHE_MAX_BYTES,
    SOURCE_CACHE_MAX_ENTRIES, SOURCE_PERMITS,
};
use combined::model::{parse_host_settings, Checkout, EntryState, LetIn, McpServer, SpaceId};
use combined::ports::{
    ApprovedMcp, CliAnswer, CliCall, CliError, CliErrorCode, CliSources, CliValue, CommandEnd,
    CommandFailure, DirRefusal, McpAnswer, McpArguments, McpCall, McpCancelHandle, McpCancelSignal,
    McpExecution, McpFailure, McpProcess, McpProcessGroup, McpProcessLaunch, McpProcessSpawner,
    McpResult, McpRunner, McpSources, McpSpawnFailure, McpStdioReservation, McpTime, McpTool,
    Monotonic, ProjectDirs, SettingsSnapshot, SettingsState, SettingsWatch, StreamRefusal,
    StreamSpec, TraceOutcome, CLI_KILL_GRACE_MS, NOT_APPROVED, RUN_MARGIN_MS,
};
use combined::testing::{
    approve_all, wait_until, FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedSettings,
    ShortTempDir,
};
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe::{Receiver, Sender};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;

const WALL_START: u64 = 1_700_000_000_000;

struct Dirs;

impl ProjectDirs for Dirs {
    fn check_dir(&self, root: &SpaceId, relative: &str) -> Result<(), DirRefusal> {
        assert_eq!(relative, "");
        if root.0 == "/unusable" {
            Err(DirRefusal::Missing)
        } else {
            Ok(())
        }
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

struct Rig {
    broker: SourceBroker,
    mcp: McpBroker,
    runner: Arc<FakeSourceRunner>,
    clock: Arc<FakeMonotonic>,
    wall: Arc<FakeWallClock>,
    settings: Arc<FixedSettings>,
}

fn entries() -> Vec<Value> {
    vec![
        json!({"label": "plain", "program": "/usr/bin/plain", "args": ["go"]}),
        json!({"label": "jsonl", "program": "/usr/bin/jsonl", "args": ["go"], "output": "json"}),
        json!({"label": "slow", "program": "/usr/bin/slow", "args": ["go"], "timeout_ms": 1000}),
        json!({"label": "short", "program": "/usr/bin/short", "args": ["go"], "ttl_ms": 0}),
        json!({"label": "long", "program": "/usr/bin/long", "args": ["go"], "ttl_ms": 100_000}),
        json!({"label": "brief", "program": "/usr/bin/brief", "args": ["go"], "ttl_ms": 1000}),
        json!({
            "label": "gen", "program": "/usr/bin/gen", "args": ["{n}"],
            "slots": {"n": {"type": "integer", "min": 0, "max": 100}}
        }),
        json!({
            "label": "keyed", "program": "/usr/bin/keyed", "args": ["--k", "{k}"],
            "slots": {"k": {"type": "one_of", "values": ["a", "b"]}},
            "env": {"TOKEN": "SECRET-155-ENV"}
        }),
        json!({
            "label": "arg", "program": "/usr/bin/arg", "args": ["{v}"], "timeout_ms": 2000,
            "slots": {"v": {"type": "string", "pattern": ".*"}}
        }),
        json!({
            "label": "jarg", "program": "/usr/bin/jarg", "args": ["{v}"], "output": "json",
            "slots": {"v": {"type": "string", "pattern": ".*"}}
        }),
    ]
}

fn settings_text(entries: Vec<Value>) -> String {
    approve_all(&json!({"version": 1, "cli": entries}).to_string())
}

fn rig_with(entries: Vec<Value>, cache_max: Option<usize>) -> Rig {
    let limits = SourceLimits {
        cache_bytes: cache_max.unwrap_or(SOURCE_CACHE_MAX_BYTES),
        ..SourceLimits::default()
    };
    rig_built(entries, |_| Arc::new(Dirs), None, limits)
}

/// A rig whose folder check is `dirs` (given the rig's clock), whose broker reads `watch`
/// instead of the rig's settings when one is given, and whose caps are `limits`.
fn rig_built(
    entries: Vec<Value>,
    dirs: impl FnOnce(Arc<FakeMonotonic>) -> Arc<dyn ProjectDirs>,
    watch: Option<Arc<dyn SettingsWatch>>,
    limits: SourceLimits,
) -> Rig {
    let runner = Arc::new(FakeSourceRunner::new());
    let clock = Arc::new(FakeMonotonic::new(0));
    let wall = Arc::new(FakeWallClock::new(WALL_START));
    let settings = Arc::new(FixedSettings::loaded(&settings_text(entries)));
    let parts = SourceParts {
        settings: watch.unwrap_or_else(|| settings.clone()),
        runner: runner.clone(),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: dirs(clock.clone()),
        clock: clock.clone(),
        wall: wall.clone(),
    };
    let broker = if limits == SourceLimits::default() {
        SourceBroker::new(parts)
    } else {
        SourceBroker::with_limits(parts, limits)
    };
    Rig {
        mcp: McpBroker::new(&broker),
        broker,
        runner,
        clock,
        wall,
        settings,
    }
}

fn rig() -> Rig {
    rig_with(entries(), None)
}

fn call(label: &str, args: Option<&str>, budget_ms: u64) -> CliCall {
    CliCall {
        checkout: None,
        space: Some(SpaceId("/work".to_owned())),
        label: label.to_owned(),
        args: args.map(str::to_owned),
        budget_ms,
    }
}

fn ok(text: &str) -> CommandEnd {
    CommandEnd::Exited {
        stdout: text.as_bytes().to_vec(),
    }
}

fn error_of(answer: &CliAnswer) -> &CliError {
    answer.result.as_ref().expect_err("the call should fail")
}

fn text_of(answer: &CliAnswer) -> String {
    match answer.result.as_ref().expect("the call should succeed") {
        CliValue::Text(text) | CliValue::Json(text) => text.to_string(),
    }
}

fn outcome_of(answer: &CliAnswer) -> &'static str {
    answer.trace.outcome.as_str()
}

/// When a test fails inside a scope, moves the fake clock past every deadline so the callers
/// still blocked leave and the scope can end: a broken behaviour fails the test and never
/// hangs the binary.
struct Release<'a>(&'a Rig);

impl Drop for Release<'_> {
    fn drop(&mut self) {
        if thread::panicking() {
            self.0.clock.set(u64::MAX);
            self.0.broker.recheck();
        }
    }
}

/// Runs `call` on a thread, starts exactly one new command for it and ends that with `end`.
fn run_one(rig: &Rig, call: CliCall, end: CommandEnd) -> CliAnswer {
    let index = rig.runner.starts();
    thread::scope(|scope| {
        let _release = Release(rig);
        let handle = scope.spawn(|| rig.broker.run(call));
        assert!(rig.runner.wait_for_starts(index + 1));
        rig.runner.finish(index, end);
        handle.join().unwrap()
    })
}

fn assert_summary(answer: &CliAnswer, code: CliErrorCode, message: &str, trace: &str) {
    let error = error_of(answer);
    assert_eq!(error.code, code);
    assert_eq!(error.message, message);
    assert_eq!(outcome_of(answer), trace);
    assert_eq!(answer.fetched_unix_ms, None);
}

#[test]
fn the_pools_and_caps_are_pinned() {
    assert_eq!(SOURCE_PERMITS, 8);
    assert_eq!(SOURCE_CACHE_MAX_BYTES, 67_108_864);
    assert_eq!(BACKOFF_FIRST_MS, 10_000);
    assert_eq!(BACKOFF_MAX_MS, 600_000);
    assert_eq!(BACKOFF_FORGET_MS, 600_000);
    assert_eq!(SOURCE_CACHE_MAX_ENTRIES, 16_384);
    assert_eq!(SOURCE_BACKOFF_MAX_KEYS, 16_384);
    assert_eq!(SOURCE_CACHE_ENTRY_OVERHEAD_BYTES, 256);
}

#[test]
fn every_failure_is_a_daemon_summary() {
    let rig = rig();
    let secret = |i: usize| format!("{{\"v\":\"SECRET-155-ARG-{i}\"}}");
    let cases: Vec<(&str, CommandEnd, CliErrorCode, String, &str)> = vec![
        (
            "arg",
            CommandEnd::Failed(CommandFailure::Spawn),
            CliErrorCode::SourceFailed,
            "arg: the command couldn't be started".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Failed(CommandFailure::Status(3)),
            CliErrorCode::SourceFailed,
            "arg: the command exited with status 3".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Failed(CommandFailure::Http {
                status: 1,
                http: 404,
            }),
            CliErrorCode::SourceFailed,
            "arg: the command exited with status 1 (HTTP 404)".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Failed(CommandFailure::Signal),
            CliErrorCode::SourceFailed,
            "arg: the command was ended by a signal".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Failed(CommandFailure::TooLarge),
            CliErrorCode::SourceFailed,
            "arg: the command wrote more than 2000000 bytes; its output was refused".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Failed(CommandFailure::Io),
            CliErrorCode::SourceFailed,
            "arg: the command's output couldn't be read".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::TimedOut,
            CliErrorCode::SourceTimeout,
            "arg: the command ran past its 2000 ms limit and was stopped".to_owned(),
            "timeout",
        ),
        (
            "arg",
            CommandEnd::Cancelled,
            CliErrorCode::SourceFailed,
            "arg: the command was stopped".to_owned(),
            "failed",
        ),
        (
            "arg",
            CommandEnd::Exited {
                stdout: vec![0xff, 0xfe],
            },
            CliErrorCode::SourceFailed,
            "arg: the output isn't UTF-8 text".to_owned(),
            "failed",
        ),
        (
            "jarg",
            ok("{not json"),
            CliErrorCode::SourceFailed,
            "jarg: the output isn't valid JSON".to_owned(),
            "failed",
        ),
    ];
    for (i, (label, end, code, message, trace)) in cases.into_iter().enumerate() {
        let answer = run_one(&rig, call(label, Some(&secret(i)), 60_000), end);
        assert_summary(&answer, code, &message, trace);
        assert!(!error_of(&answer).message.contains("SECRET-155"));
        assert_eq!(answer.trace.label, label);
    }

    let answer = rig.broker.run(call("arg", Some(&secret(99)), 0));
    assert_summary(
        &answer,
        CliErrorCode::SourceTimeout,
        "arg: the run had too little time left to run the command",
        "timeout",
    );
}

#[test]
fn an_unknown_and_an_unapproved_label_answer_alike() {
    let mut list = entries();
    list.push(json!({"label": "pending", "program": "/usr/bin/pending"}));
    let text = approve_all(&json!({"version": 1, "cli": list}).to_string());
    let mut value: Value = serde_json::from_str(&text).unwrap();
    value["approvals"]
        .as_object_mut()
        .unwrap()
        .remove("pending");
    let rig = rig();
    rig.settings.set_text(&value.to_string()).unwrap();

    let unknown = rig.broker.run(call("SECRET-155-LABEL", None, 0));
    let unapproved = rig.broker.run(call("pending", None, 0));
    assert_eq!(unknown, CliAnswer::denied());
    assert_eq!(unapproved, unknown);
    assert_summary(&unknown, CliErrorCode::NotApproved, NOT_APPROVED, "denied");
    assert_eq!(unknown.trace.label, "not approved");
    assert_eq!(rig.runner.starts(), 0);
}

#[test]
fn args_are_checked_against_the_slots() {
    let rig = rig();
    let answer = rig
        .broker
        .run(call("keyed", Some("{\"SECRET-155-KEY\":1}"), 60_000));
    let error = error_of(&answer);
    assert_eq!(error.code, CliErrorCode::BadArgs);
    assert!(error.message.starts_with("keyed: "));
    assert!(!error.message.contains("SECRET-155"));
    assert_eq!(outcome_of(&answer), "failed");
    assert_eq!(answer.trace.label, "keyed");
    let missing = rig.broker.run(call("keyed", None, 0));
    assert_eq!(error_of(&missing).code, CliErrorCode::BadArgs);
    assert_eq!(rig.runner.starts(), 0);

    let good = run_one(&rig, call("keyed", Some("{\"k\":\"b\"}"), 60_000), ok("x"));
    assert_eq!(text_of(&good), "x");
}

#[test]
fn a_run_without_a_space_or_with_an_unusable_folder_runs_nothing() {
    let rig = rig();
    let mut no_space = call("plain", None, 0);
    no_space.space = None;
    assert_summary(
        &rig.broker.run(no_space),
        CliErrorCode::SourceFailed,
        "plain: this run has no space folder to run the command in",
        "failed",
    );
    let mut unusable = call("plain", None, 0);
    unusable.space = Some(SpaceId("/unusable".to_owned()));
    assert_summary(
        &rig.broker.run(unusable),
        CliErrorCode::SourceFailed,
        "plain: the space's folder can't be used, so the command didn't run",
        "failed",
    );
    assert_eq!(rig.runner.starts(), 0);
}

#[test]
fn an_entry_may_run_for_30_seconds() {
    let entry = json!({"label": "deep", "program": "/usr/bin/deep", "timeout_ms": 30_000});
    let rig = rig_with(vec![entry], None);
    let answer = thread::scope(|scope| {
        let _release = Release(&rig);
        let handle = scope.spawn(|| rig.broker.run(call("deep", None, 31_500)));
        assert!(rig.runner.wait_for_starts(1));
        rig.clock.set(29_000);
        rig.runner.finish(0, ok("x"));
        handle.join().unwrap()
    });
    assert_eq!(rig.runner.command(0).timeout_ms, 30_000);
    assert_eq!(text_of(&answer), "x");
}

#[test]
fn a_fetch_runs_the_resolved_command_in_the_space_folder() {
    let rig = rig();
    run_one(&rig, call("keyed", Some("{\"k\":\"a\"}"), 60_000), ok("x"));
    let command = rig.runner.command(0);
    assert_eq!(command.program, "/usr/bin/keyed");
    assert_eq!(command.args, ["--k", "a"]);
    assert_eq!(command.cwd, "/work");
    assert_eq!(command.timeout_ms, 8000);
    assert_eq!(
        command.env.get("TOKEN").map(String::as_str),
        Some("SECRET-155-ENV")
    );
    assert!(!format!("{command:?}").contains("SECRET-155-ENV"));
}

fn hold_eight<'s>(
    rig: &'s Rig,
    scope: &'s thread::Scope<'s, '_>,
    first: i64,
) -> Vec<thread::ScopedJoinHandle<'s, CliAnswer>> {
    let handles = (0..SOURCE_PERMITS as i64)
        .map(|i| {
            let args = format!("{{\"n\":{}}}", first + i);
            scope.spawn(move || rig.broker.run(call("gen", Some(&args), 60_000)))
        })
        .collect();
    assert!(rig.runner.wait_for_starts(SOURCE_PERMITS));
    assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS));
    handles
}

#[test]
fn eight_fetches_run_at_once_and_a_ninth_waits_for_a_permit() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 0);
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 60_000)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        assert_eq!(rig.runner.starts(), SOURCE_PERMITS);

        rig.runner.finish(0, ok("first"));
        assert!(rig.runner.wait_for_starts(SOURCE_PERMITS + 1));
        for i in 1..=SOURCE_PERMITS {
            rig.runner.finish(i, ok("rest"));
        }
        assert_eq!(text_of(&ninth.join().unwrap()), "rest");
        for handle in held {
            assert!(handle.join().unwrap().result.is_ok());
        }
    });
    assert_eq!(rig.runner.starts(), SOURCE_PERMITS + 1);
}

#[test]
fn a_permit_wait_ends_at_the_calls_deadline() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 0);
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 200)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        rig.clock.set(200);
        assert!(rig.broker.recheck());
        let answer = ninth.join().unwrap();
        assert_summary(
            &answer,
            CliErrorCode::SourceTimeout,
            "gen: no source permit came free within the call's 200 ms; 8 commands were running",
            "timeout",
        );
        assert_eq!(rig.runner.starts(), SOURCE_PERMITS);
        for i in 0..SOURCE_PERMITS {
            rig.runner.finish(i, ok("x"));
        }
        for handle in held {
            handle.join().unwrap();
        }
    });
}

#[test]
fn cached_and_shared_calls_need_no_permit() {
    let rig = rig();
    run_one(&rig, call("gen", Some("{\"n\":0}"), 60_000), ok("cached"));
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 1);
        assert_eq!(rig.runner.starts(), SOURCE_PERMITS + 1);

        let cached = rig.broker.run(call("gen", Some("{\"n\":0}"), 0));
        assert_eq!(text_of(&cached), "cached");
        assert_eq!(outcome_of(&cached), "cached");

        let joiner = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":1}"), 60_000)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        assert_eq!(rig.runner.starts(), SOURCE_PERMITS + 1);
        for i in 1..=SOURCE_PERMITS {
            rig.runner.finish(i, ok("shared"));
        }
        let joined = joiner.join().unwrap();
        assert_eq!(text_of(&joined), "shared");
        assert_eq!(outcome_of(&joined), "shared");
        for handle in held {
            handle.join().unwrap();
        }
    });
}

#[test]
fn the_cache_key_is_the_space_label_args_and_definition() {
    let rig = rig();
    run_one(&rig, call("plain", None, 60_000), ok("p"));
    assert_eq!(
        outcome_of(&rig.broker.run(call("plain", None, 0))),
        "cached"
    );

    let mut elsewhere = call("plain", None, 60_000);
    elsewhere.space = Some(SpaceId("/other".to_owned()));
    run_one(&rig, elsewhere, ok("o"));
    assert_eq!(rig.runner.starts(), 2);
    assert_eq!(rig.runner.command(1).cwd, "/other");

    run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), ok("one"));
    run_one(&rig, call("gen", Some("{\"n\":2}"), 60_000), ok("two"));
    assert_eq!(rig.runner.starts(), 4);
    assert_eq!(
        text_of(&rig.broker.run(call("gen", Some("{\"n\":1}"), 0))),
        "one"
    );
    assert_eq!(
        text_of(&rig.broker.run(call("gen", Some("{\"n\":2}"), 0))),
        "two"
    );
    assert_eq!(rig.runner.starts(), 4);

    run_one(&rig, call("short", None, 60_000), ok("s"));
    assert_eq!(rig.runner.starts(), 5);

    let mut changed = entries();
    changed[0] = json!({"label": "plain", "program": "/usr/bin/plain", "args": ["go", "more"]});
    rig.settings.set_text(&settings_text(changed)).unwrap();
    assert_eq!(
        text_of(&run_one(&rig, call("plain", None, 60_000), ok("new"))),
        "new"
    );
    assert_eq!(rig.runner.command(5).args, ["go", "more"]);
    assert_eq!(
        text_of(&rig.broker.run(call("gen", Some("{\"n\":1}"), 0))),
        "one"
    );
}

#[test]
fn the_cache_holds_at_most_its_byte_cap_dropping_the_oldest() {
    // Each entry is charged its output, its key and the fixed overhead: two fit in 3,000 bytes.
    let rig = rig_with(entries(), Some(3000));
    let kilo = "x".repeat(1000);
    for (n, tick) in [(1, 0), (2, 1), (3, 2)] {
        rig.clock.set(tick);
        run_one(
            &rig,
            call("gen", Some(&format!("{{\"n\":{n}}}")), 60_000),
            ok(&kilo),
        );
    }
    assert_eq!(rig.runner.starts(), 3);
    for n in [2, 3] {
        let answer = rig
            .broker
            .run(call("gen", Some(&format!("{{\"n\":{n}}}")), 0));
        assert_eq!(outcome_of(&answer), "cached", "n={n}");
    }
    assert_eq!(rig.runner.starts(), 3);
    run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), ok(&kilo));
    assert_eq!(rig.runner.starts(), 4);
}

#[test]
fn expired_entries_leave_the_cache_before_the_oldest_fetched() {
    let rig = rig_with(entries(), Some(3000));
    let kilo = "x".repeat(1000);
    run_one(&rig, call("long", None, 60_000), ok(&kilo));
    rig.clock.set(5);
    run_one(&rig, call("brief", None, 60_000), ok(&kilo));
    rig.clock.set(2000);
    run_one(&rig, call("plain", None, 60_000), ok(&kilo));
    assert_eq!(rig.runner.starts(), 3);
    assert_eq!(outcome_of(&rig.broker.run(call("long", None, 0))), "cached");
    assert_eq!(
        outcome_of(&rig.broker.run(call("plain", None, 0))),
        "cached"
    );
    assert_eq!(rig.runner.starts(), 3);
}

#[test]
fn a_changed_or_removed_entry_drops_its_cache_and_dedup_slots() {
    let rig = rig();
    run_one(&rig, call("plain", None, 60_000), ok("old"));
    run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), ok("kept"));
    run_one(
        &rig,
        call("jsonl", None, 60_000),
        CommandEnd::Failed(CommandFailure::Spawn),
    );
    assert_eq!(rig.runner.starts(), 3);

    let mut next = entries();
    next[0] = json!({"label": "plain", "program": "/usr/bin/changed", "args": ["go"]});
    next.retain(|entry| entry["label"] != "jsonl");
    rig.settings.set_text(&settings_text(next)).unwrap();

    let kept = rig.broker.run(call("gen", Some("{\"n\":1}"), 0));
    assert_eq!(text_of(&kept), "kept");
    assert_eq!(rig.runner.starts(), 3);
    let fresh = run_one(&rig, call("plain", None, 60_000), ok("new"));
    assert_eq!(text_of(&fresh), "new");
    assert_eq!(rig.runner.command(3).program, "/usr/bin/changed");
    assert_eq!(rig.broker.run(call("jsonl", None, 0)), CliAnswer::denied());

    rig.settings.set_text(&settings_text(entries())).unwrap();
    // Neither the first `plain` result nor the changed one is still cached.
    assert_summary(
        &rig.broker.run(call("plain", None, 0)),
        CliErrorCode::SourceTimeout,
        "plain: the run had too little time left to run the command",
        "timeout",
    );
    let again = run_one(&rig, call("jsonl", None, 60_000), ok("1"));
    assert_eq!(text_of(&again), "1");

    // A fetch running when its entry changes still answers its caller, caches nothing, and
    // isn't joined by a call under the new definition.
    thread::scope(|scope| {
        let _release = Release(&rig);
        // Count the starts before the old call runs: read after the spawn, the count could
        // already include its start, and the wait below would then wait for one too many.
        let started = rig.runner.starts();
        let old = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":2}"), 60_000)));
        assert!(rig.runner.wait_for_starts(started + 1));
        assert!(rig.broker.wait_for_waiting(1));
        let mut changed = entries();
        changed[6]["program"] = json!("/usr/bin/gen2");
        rig.settings.set_text(&settings_text(changed)).unwrap();
        let new = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":2}"), 60_000)));
        assert!(rig.runner.wait_for_starts(started + 2));
        rig.runner.finish(started, ok("old"));
        rig.runner.finish(started + 1, ok("new"));
        assert_eq!(text_of(&old.join().unwrap()), "old");
        assert_eq!(text_of(&new.join().unwrap()), "new");
    });
    assert_eq!(
        text_of(&rig.broker.run(call("gen", Some("{\"n\":2}"), 0))),
        "new"
    );
    // The fetch that ran under the old definition cached nothing: with that definition back,
    // its result isn't served.
    rig.settings.set_text(&settings_text(entries())).unwrap();
    assert_summary(
        &rig.broker.run(call("gen", Some("{\"n\":2}"), 0)),
        CliErrorCode::SourceTimeout,
        "gen: the run had too little time left to run the command",
        "timeout",
    );
}

#[test]
fn concurrent_identical_calls_share_one_fetch() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let starter = scope.spawn(|| rig.broker.run(call("plain", None, 60_000)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        let joiner = scope.spawn(|| rig.broker.run(call("plain", None, 60_000)));
        assert!(rig.broker.wait_for_waiting(2));
        rig.runner.finish(0, ok("one"));
        let starter = starter.join().unwrap();
        let joiner = joiner.join().unwrap();
        assert_eq!(outcome_of(&starter), "ok");
        assert_eq!(outcome_of(&joiner), "shared");
        assert_eq!(text_of(&starter), text_of(&joiner));
        assert_eq!(starter.fetched_unix_ms, joiner.fetched_unix_ms);
    });
    assert_eq!(rig.runner.starts(), 1);
}

#[test]
fn a_shared_fetch_is_cancelled_only_when_no_waiter_remains() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let short = scope.spawn(|| rig.broker.run(call("slow", None, 300)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        let long = scope.spawn(|| rig.broker.run(call("slow", None, 60_000)));
        assert!(rig.broker.wait_for_waiting(2));

        rig.clock.set(300);
        assert!(rig.broker.recheck());
        assert_summary(
            &short.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "slow: the command didn't answer within the call's 300 ms",
            "timeout",
        );
        assert!(!rig.runner.cancelled(0));
        assert_eq!(rig.broker.waiting(), 1);

        rig.clock.set(1500);
        assert!(rig.broker.recheck());
        assert_summary(
            &long.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "slow: the command didn't answer within the call's 1500 ms",
            "timeout",
        );
        assert!(rig.runner.cancelled(0));
    });
}

#[test]
fn a_fresh_result_is_served_without_running_until_its_ttl() {
    let rig = rig();
    let first = run_one(&rig, call("plain", None, 60_000), ok("v"));
    assert_eq!(first.fetched_unix_ms, Some(WALL_START));
    rig.wall.set(WALL_START + 5000);
    rig.clock.set(9_999);
    let cached = rig.broker.run(call("plain", None, 0));
    assert_eq!(outcome_of(&cached), "cached");
    assert_eq!(text_of(&cached), "v");
    assert_eq!(cached.fetched_unix_ms, Some(WALL_START));
    assert_eq!(rig.runner.starts(), 1);

    rig.clock.set(10_000);
    let second = run_one(&rig, call("plain", None, 60_000), ok("w"));
    assert_eq!(outcome_of(&second), "ok");
    assert_eq!(second.fetched_unix_ms, Some(WALL_START + 5000));
    assert_eq!(rig.runner.starts(), 2);
}

#[test]
fn ttl_zero_caches_nothing() {
    let rig = rig();
    run_one(&rig, call("short", None, 60_000), ok("a"));
    let second = run_one(&rig, call("short", None, 60_000), ok("b"));
    assert_eq!(text_of(&second), "b");
    assert_eq!(rig.runner.starts(), 2);
}

fn failed() -> CommandEnd {
    CommandEnd::Failed(CommandFailure::Status(1))
}

fn backing_off(label: &str, seconds: u64) -> String {
    format!(
        "{label}: the command failed recently and is backing off; it may run again in {seconds} s"
    )
}

#[test]
fn failures_back_off_per_key_doubling_to_ten_minutes() {
    let rig = rig();
    let delays = [10, 20, 40, 80, 160, 320, 600, 600];
    let mut starts = 0;
    for seconds in delays {
        let failed_at = rig.clock.now().0;
        let answer = run_one(&rig, call("plain", None, 60_000), failed());
        starts += 1;
        assert_eq!(error_of(&answer).code, CliErrorCode::SourceFailed);
        assert_summary(
            &rig.broker.run(call("plain", None, 0)),
            CliErrorCode::RateLimited,
            &backing_off("plain", seconds),
            "failed",
        );
        let retry_at = failed_at + seconds * 1000;
        rig.clock.set(retry_at - 1);
        assert_summary(
            &rig.broker.run(call("plain", None, 0)),
            CliErrorCode::RateLimited,
            &backing_off("plain", 1),
            "failed",
        );
        assert_eq!(rig.runner.starts(), starts);
        rig.clock.set(retry_at);
    }
}

#[test]
fn a_command_that_runs_past_its_timeout_backs_off() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("slow", None, 60_000)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(1000);
        assert!(rig.broker.recheck());
        assert_eq!(rig.broker.waiting(), 1);
        assert!(!rig.runner.cancelled(0));
        rig.runner.finish(0, CommandEnd::TimedOut);
        assert_summary(
            &caller.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "slow: the command ran past its 1000 ms limit and was stopped",
            "timeout",
        );
    });
    assert_summary(
        &rig.broker.run(call("slow", None, 0)),
        CliErrorCode::RateLimited,
        &backing_off("slow", 10),
        "failed",
    );
    assert_eq!(rig.runner.starts(), 1);
}

#[test]
fn a_budget_shortened_cancel_neither_caches_nor_backs_off() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("slow", None, 300)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(300);
        assert!(rig.broker.recheck());
        assert_summary(
            &caller.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "slow: the command didn't answer within the call's 300 ms",
            "timeout",
        );
        assert!(rig.runner.cancelled(0));
    });
    rig.runner.finish(0, CommandEnd::TimedOut);

    let second = run_one(&rig, call("slow", None, 60_000), ok("ok"));
    assert_eq!(outcome_of(&second), "ok");
    assert_eq!(rig.runner.starts(), 2);
    let third = rig.broker.run(call("slow", None, 0));
    assert_eq!(outcome_of(&third), "cached");
    assert_eq!(rig.runner.starts(), 2);
}

#[test]
fn a_cancelled_fetch_never_caches_a_late_success() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("slow", None, 300)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(300);
        assert!(rig.broker.recheck());
        caller.join().unwrap();
    });
    rig.runner.finish(0, ok("late"));
    let next = run_one(&rig, call("slow", None, 60_000), ok("fresh"));
    assert_eq!(text_of(&next), "fresh");
}

/// `call`, about `branch` as it is checked out in the folder of another worktree.
fn call_on(folder: &str, branch: &str, label: &str) -> CliCall {
    CliCall {
        checkout: Some(Arc::new(Checkout {
            branch: branch.to_owned(),
            git_folder: format!("{folder}/.git").into(),
            folder: Some(LetIn {
                path: folder.to_owned(),
                seen: Vec::new(),
            }),
        })),
        ..call(label, None, 60_000)
    }
}

fn call_in(folder: &str, label: &str) -> CliCall {
    call_on(folder, "work", label)
}

#[test]
fn a_call_in_another_worktree_shares_nothing_with_the_spaces_own() {
    let rig = rig();
    let own = || call("plain", None, 60_000);
    let one = || call_in("/trees/one", "plain");
    assert_eq!(text_of(&run_one(&rig, own(), ok("own"))), "own");
    // The same command, but not the same answer.
    assert_eq!(text_of(&run_one(&rig, one(), ok("one"))), "one");
    assert_eq!(rig.runner.command(0).cwd, "/work");
    assert_eq!(rig.runner.command(1).cwd, "/trees/one");
    for (cached, text) in [(own(), "own"), (one(), "one")] {
        let answer = rig.broker.run(cached);
        assert_eq!(
            (text_of(&answer).as_str(), outcome_of(&answer)),
            (text, "cached")
        );
    }
    // A failure in one makes the others wait for nothing.
    let failed = || CommandEnd::Failed(CommandFailure::Status(1));
    let answer = run_one(&rig, call_in("/trees/two", "plain"), failed());
    assert_eq!(error_of(&answer).code, CliErrorCode::SourceFailed);
    let answer = rig.broker.run(call_in("/trees/two", "plain"));
    assert_eq!(error_of(&answer).code, CliErrorCode::RateLimited);
    let answer = run_one(&rig, call_in("/trees/three", "plain"), ok("three"));
    assert_eq!(text_of(&answer), "three");
}

#[test]
fn calls_in_two_worktrees_at_once_are_two_commands() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let one = scope.spawn(|| rig.broker.run(call_in("/trees/one", "plain")));
        assert!(rig.runner.wait_for_starts(1));
        let two = scope.spawn(|| rig.broker.run(call_in("/trees/two", "plain")));
        assert!(rig.runner.wait_for_starts(2));
        rig.runner.finish(0, ok("one"));
        rig.runner.finish(1, ok("two"));
        assert_eq!(text_of(&one.join().unwrap()), "one");
        assert_eq!(text_of(&two.join().unwrap()), "two");
    });
}

/// A disk where the worktree `/trees/gone` is no more.
struct WithoutGone;

impl ProjectDirs for WithoutGone {
    fn check_dir(&self, root: &SpaceId, _relative: &str) -> Result<(), DirRefusal> {
        if root.0 == "/trees/gone" {
            return Err(DirRefusal::Missing);
        }
        Ok(())
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

#[test]
fn a_worktree_that_is_gone_runs_nothing() {
    let rig = rig_built(
        entries(),
        |_| Arc::new(WithoutGone),
        None,
        SourceLimits::default(),
    );
    let answer = rig.broker.run(call_in("/trees/gone", "plain"));
    let message = "plain: the worktree's folder can't be used, so the command didn't run";
    assert_summary(&answer, CliErrorCode::SourceFailed, message, "failed");
    assert_eq!(rig.runner.starts(), 0);
}

/// A disk where the branch `now` is checked out everywhere.
struct OnBranch(Mutex<&'static str>);

impl OnBranch {
    fn rig(branch: &'static str) -> (Arc<OnBranch>, Rig) {
        let disk = Arc::new(OnBranch(Mutex::new(branch)));
        let dirs = disk.clone();
        let rig = rig_built(entries(), |_| dirs, None, SourceLimits::default());
        (disk, rig)
    }

    fn switch(&self, branch: &'static str) {
        *self.0.lock().unwrap() = branch;
    }
}

impl ProjectDirs for OnBranch {
    fn check_dir(&self, _root: &SpaceId, _relative: &str) -> Result<(), DirRefusal> {
        Ok(())
    }

    fn is_checked_out(&self, checkout: &Checkout) -> bool {
        *self.0.lock().unwrap() == checkout.branch
    }
}

const MOVED: &str =
    "plain: another branch is checked out there now, or the worktree was moved or replaced";

#[test]
fn a_switch_during_a_lookup_drops_its_answer_and_the_new_branch_asks_again() {
    let (disk, rig) = OnBranch::rig("old");
    let on = |branch: &str| call_on("/trees/one", branch, "plain");
    thread::scope(|scope| {
        let _release = Release(&rig);
        let old = scope.spawn(|| rig.broker.run(on("old")));
        assert!(rig.runner.wait_for_starts(1));
        disk.switch("new");
        // It doesn't join the one under way.
        let new = scope.spawn(|| rig.broker.run(on("new")));
        assert!(rig.runner.wait_for_starts(2));
        rig.runner.finish(0, ok("whose?"));
        rig.runner.finish(1, ok("new"));
        assert_summary(
            &old.join().unwrap(),
            CliErrorCode::SourceFailed,
            MOVED,
            "failed",
        );
        assert_eq!(text_of(&new.join().unwrap()), "new");
    });
    // What is known of the new branch isn't told of the old one, which runs nothing.
    let answer = rig.broker.run(on("old"));
    assert_summary(&answer, CliErrorCode::SourceFailed, MOVED, "failed");
    assert_eq!(rig.runner.starts(), 2);
    // Back on it, the dropped answer is no failure to wait for.
    disk.switch("old");
    assert_eq!(text_of(&run_one(&rig, on("old"), ok("old"))), "old");
}

#[test]
fn a_switch_while_it_waits_for_a_permit_starts_nothing() {
    let (disk, rig) = OnBranch::rig("old");
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 10);
        let waiter = scope.spawn(|| rig.broker.run(call_on("/trees/one", "old", "plain")));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        disk.switch("new");
        for i in 0..SOURCE_PERMITS {
            rig.runner.finish(i, ok("x"));
        }
        for handle in held {
            handle.join().unwrap();
        }
        assert_summary(
            &waiter.join().unwrap(),
            CliErrorCode::SourceFailed,
            MOVED,
            "failed",
        );
    });
    assert_eq!(rig.runner.starts(), SOURCE_PERMITS);
    // The permit it took is free again.
    thread::scope(|scope| {
        let _release = Release(&rig);
        let first = rig.runner.starts();
        let held = hold_eight(&rig, scope, 20);
        assert!(rig.runner.wait_for_starts(first + SOURCE_PERMITS));
        for i in 0..SOURCE_PERMITS {
            rig.runner.finish(first + i, ok("x"));
        }
        for handle in held {
            handle.join().unwrap();
        }
    });
}

#[test]
fn a_success_resets_the_backoff() {
    let rig = rig();
    run_one(&rig, call("plain", None, 60_000), failed());
    rig.clock.set(10_000);
    run_one(&rig, call("plain", None, 60_000), ok("v"));
    rig.clock.set(20_000);
    run_one(&rig, call("plain", None, 60_000), failed());
    assert_summary(
        &rig.broker.run(call("plain", None, 0)),
        CliErrorCode::RateLimited,
        &backing_off("plain", 10),
        "failed",
    );
}

#[test]
fn a_backing_off_key_doesnt_delay_other_keys() {
    let rig = rig();
    run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), failed());
    let other_key = run_one(&rig, call("gen", Some("{\"n\":2}"), 60_000), ok("fine"));
    assert_eq!(text_of(&other_key), "fine");
    let other_label = run_one(&rig, call("plain", None, 60_000), ok("fine"));
    assert_eq!(text_of(&other_label), "fine");
    assert_eq!(
        error_of(&rig.broker.run(call("gen", Some("{\"n\":1}"), 0))).code,
        CliErrorCode::RateLimited
    );
}

#[test]
fn refusals_cancels_and_permit_timeouts_dont_back_off() {
    let rig = rig();
    let mut no_space = call("gen", Some("{\"n\":1}"), 0);
    no_space.space = None;
    rig.broker.run(no_space);
    let mut unusable = call("gen", Some("{\"n\":1}"), 0);
    unusable.space = Some(SpaceId("/unusable".to_owned()));
    rig.broker.run(unusable);
    rig.broker.run(call("gen", Some("{\"n\":\"x\"}"), 0));
    rig.broker.run(call("gen", Some("{\"n\":1}"), 0));
    rig.broker.run(call("nobody", None, 0));

    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 10);
        let waiter = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":1}"), 100)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        rig.clock.set(100);
        assert!(rig.broker.recheck());
        assert_eq!(
            error_of(&waiter.join().unwrap()).code,
            CliErrorCode::SourceTimeout
        );
        for i in 0..SOURCE_PERMITS {
            rig.runner.finish(i, ok("x"));
        }
        for handle in held {
            handle.join().unwrap();
        }
    });
    let answer = run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), ok("runs"));
    assert_eq!(text_of(&answer), "runs");
}

#[test]
fn backoff_is_forgotten_ten_minutes_after_it_ends() {
    let rig = rig();
    run_one(&rig, call("plain", None, 60_000), failed());
    rig.clock.set(10_000);
    run_one(&rig, call("plain", None, 60_000), failed());
    // The second failure ends at 10,000 and waits until 30,000; it is forgotten at 630,000.
    rig.clock.set(630_000);
    run_one(&rig, call("plain", None, 60_000), failed());
    assert_summary(
        &rig.broker.run(call("plain", None, 0)),
        CliErrorCode::RateLimited,
        &backing_off("plain", 10),
        "failed",
    );
}

fn not_found_entries() -> Vec<Value> {
    vec![
        json!({
            "label": "look", "program": "/usr/bin/look", "args": ["{k}"],
            "slots": {"k": {"type": "string", "pattern": "[A-Z]+"}},
            "ttl_ms": 0, "not_found": {"status": 1, "check": "probe"}
        }),
        json!({"label": "probe", "program": "/usr/bin/probe", "args": ["status"], "ttl_ms": 0}),
    ]
}

fn look_call() -> CliCall {
    call("look", Some("{\"k\":\"ABC\"}"), 60_000)
}

fn probe_call() -> CliCall {
    call("probe", None, 60_000)
}

fn status(n: i32) -> CommandEnd {
    CommandEnd::Failed(CommandFailure::Status(n))
}

fn backing_off_keys(rig: &Rig, label: &str) -> usize {
    rig.broker
        .list_sources()
        .sources
        .iter()
        .find(|source| source.label == label)
        .unwrap()
        .cache
        .backing_off
}

#[test]
fn a_not_found_exit_does_not_back_off_while_its_check_has_no_failure() {
    let rig = rig_with(not_found_entries(), None);
    assert_summary(
        &run_one(&rig, look_call(), status(1)),
        CliErrorCode::SourceFailed,
        "look: the command exited with status 1",
        "failed",
    );
    for _ in 0..3 {
        let answer = run_one(&rig, look_call(), status(1));
        assert_eq!(error_of(&answer).code, CliErrorCode::SourceFailed);
    }
    let http = CommandEnd::Failed(CommandFailure::Http {
        status: 1,
        http: 404,
    });
    let answer = run_one(&rig, look_call(), http);
    assert_eq!(error_of(&answer).status, Some(1));
    assert_eq!(rig.runner.starts(), 5);
    assert_eq!(backing_off_keys(&rig, "look"), 0);
}

#[test]
fn a_not_found_exit_counts_while_its_check_has_a_failure_on_record() {
    let rig = rig_with(not_found_entries(), None);
    run_one(&rig, probe_call(), status(1));
    rig.clock.set(11_000);
    run_one(&rig, look_call(), status(1));
    assert_summary(
        &rig.broker.run(look_call()),
        CliErrorCode::RateLimited,
        &backing_off("look", 10),
        "failed",
    );
}

#[test]
fn a_not_found_exit_clears_the_keys_backoff_like_a_success() {
    let rig = rig_with(not_found_entries(), None);
    run_one(&rig, probe_call(), status(1));
    rig.clock.set(11_000);
    run_one(&rig, look_call(), status(1));
    run_one(&rig, probe_call(), ok("signed in"));
    rig.clock.set(21_000);
    run_one(&rig, look_call(), status(1));
    assert_eq!(backing_off_keys(&rig, "look"), 0);
    run_one(&rig, look_call(), status(2));
    assert_summary(
        &rig.broker.run(look_call()),
        CliErrorCode::RateLimited,
        &backing_off("look", 10),
        "failed",
    );
}

#[test]
fn a_not_found_exit_counts_when_its_check_is_not_approved() {
    let rig = rig_with(not_found_entries(), None);
    let mut value: Value = serde_json::from_str(&settings_text(not_found_entries())).unwrap();
    value["cli"][1]["args"] = json!(["other"]);
    rig.settings.set_text(&value.to_string()).unwrap();
    run_one(&rig, look_call(), status(1));
    assert_summary(
        &rig.broker.run(look_call()),
        CliErrorCode::RateLimited,
        &backing_off("look", 10),
        "failed",
    );
}

#[test]
fn other_failures_of_a_declaring_entry_back_off_as_before() {
    let mut entries = not_found_entries();
    entries.push(json!({
        "label": "look-json", "program": "/usr/bin/look-json", "output": "json",
        "ttl_ms": 0, "not_found": {"status": 1, "check": "probe"}
    }));
    let ends = [
        ("look", status(2)),
        ("look", CommandEnd::Failed(CommandFailure::Spawn)),
        ("look", CommandEnd::Failed(CommandFailure::Signal)),
        ("look", CommandEnd::Failed(CommandFailure::TooLarge)),
        ("look", CommandEnd::Failed(CommandFailure::Io)),
        ("look", CommandEnd::TimedOut),
        ("look", CommandEnd::Exited { stdout: vec![0xff] }),
        ("look-json", ok("not json")),
    ];
    for (label, end) in ends {
        let rig = rig_with(entries.clone(), None);
        let first = if label == "look" {
            look_call()
        } else {
            call(label, None, 60_000)
        };
        run_one(&rig, first, end.clone());
        let again = if label == "look" {
            look_call()
        } else {
            call(label, None, 0)
        };
        assert_summary(
            &rig.broker.run(again),
            CliErrorCode::RateLimited,
            &backing_off(label, 10),
            "failed",
        );
    }

    let rig = rig_with(entries, None);
    thread::scope(|scope| {
        let _release = Release(&rig);
        let mut short = look_call();
        short.budget_ms = 300;
        let caller = scope.spawn(|| rig.broker.run(short));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(300);
        assert!(rig.broker.recheck());
        caller.join().unwrap();
    });
    rig.runner.finish(0, status(2));
    let next = run_one(&rig, look_call(), ok("fine"));
    assert_eq!(text_of(&next), "fine");
}

#[test]
fn an_entry_without_not_found_backs_off_on_every_exit_status_as_before() {
    let mut entries = not_found_entries();
    entries[0].as_object_mut().unwrap().remove("not_found");
    let rig = rig_with(entries, None);
    run_one(&rig, look_call(), status(1));
    assert_summary(
        &rig.broker.run(look_call()),
        CliErrorCode::RateLimited,
        &backing_off("look", 10),
        "failed",
    );
}

#[test]
fn a_not_found_exit_is_judged_per_space() {
    let rig = rig_with(not_found_entries(), None);
    let mut elsewhere = probe_call();
    elsewhere.space = Some(SpaceId("/other".to_owned()));
    run_one(&rig, elsewhere, status(1));
    run_one(&rig, look_call(), status(1));
    assert_eq!(backing_off_keys(&rig, "look"), 0);
    let answer = run_one(&rig, look_call(), status(1));
    assert_eq!(error_of(&answer).code, CliErrorCode::SourceFailed);
}

#[test]
fn the_catalog_lists_each_entry_with_env_names_and_cache_state() {
    let mut list = entries();
    list.push(json!({"label": "pending", "program": "/usr/bin/pending"}));
    list.push(json!({"label": "moved", "program": "/usr/bin/moved"}));
    let text = approve_all(&json!({"version": 1, "cli": list}).to_string());
    let mut value: Value = serde_json::from_str(&text).unwrap();
    let approvals = value["approvals"].as_object_mut().unwrap();
    approvals.remove("pending");
    approvals.insert("moved".to_owned(), json!("0".repeat(64)));
    approvals.insert("gone".to_owned(), json!("1".repeat(64)));
    let rig = rig();
    rig.settings.set_text(&value.to_string()).unwrap();

    run_one(&rig, call("gen", Some("{\"n\":1}"), 60_000), ok("fresh"));
    run_one(&rig, call("gen", Some("{\"n\":2}"), 60_000), failed());
    thread::scope(|scope| {
        let _release = Release(&rig);
        let flying = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":3}"), 60_000)));
        assert!(rig.runner.wait_for_starts(3));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(4000);

        let catalog = rig.broker.list_sources();
        assert_eq!(catalog.settings, SettingsState::Loaded);
        let labels: Vec<_> = catalog.sources.iter().map(|s| s.label.as_str()).collect();
        let expected: Vec<_> = entries()
            .iter()
            .map(|e| e["label"].as_str().unwrap().to_owned())
            .chain(["pending".to_owned(), "moved".to_owned()])
            .collect();
        assert_eq!(
            labels,
            expected.iter().map(String::as_str).collect::<Vec<_>>()
        );

        let by = |label: &str| catalog.sources.iter().find(|s| s.label == label).unwrap();
        let gen = by("gen");
        assert_eq!(gen.state, EntryState::Approved);
        assert_eq!(gen.cache.fresh, 1);
        assert_eq!(gen.cache.fetching, 1);
        assert_eq!(gen.cache.backing_off, 1);
        assert_eq!(gen.cache.retry_in_ms, Some(6000));
        assert_eq!((gen.timeout_ms, gen.ttl_ms), (8000, 10_000));
        assert_eq!(by("keyed").env_names, ["TOKEN"]);
        assert_eq!(by("pending").state, EntryState::Pending);
        assert_eq!(by("moved").state, EntryState::Changed);
        assert_eq!(by("plain").cache, Default::default());
        assert!(!format!("{catalog:?}").contains("SECRET-155"));

        rig.runner.finish(2, ok("x"));
        flying.join().unwrap();
    });
}

/// `text` with the approval of `label` taken away.
fn revoked(entries: Vec<Value>, label: &str) -> String {
    let mut value: Value = serde_json::from_str(&settings_text(entries)).unwrap();
    value["approvals"].as_object_mut().unwrap().remove(label);
    value.to_string()
}

/// Waits until `handle` has returned or the runner has started more than `starts` commands,
/// whichever comes first, for at most 10 s. A broken broker that starts a command it shouldn't
/// then fails the test instead of hanging it.
fn settle(rig: &Rig, handle: &thread::ScopedJoinHandle<'_, CliAnswer>, starts: usize) {
    let bound = Instant::now() + Duration::from_secs(10);
    while !handle.is_finished() && rig.runner.starts() == starts && Instant::now() < bound {
        thread::sleep(Duration::from_millis(1));
    }
}

#[test]
fn a_call_queued_for_a_permit_doesnt_start_once_its_entry_is_revoked() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 0);
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 60_000)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));

        rig.settings.set_text(&revoked(entries(), "gen")).unwrap();
        let catalog = rig.broker.list_sources();
        let gen = catalog.sources.iter().find(|s| s.label == "gen").unwrap();
        assert_eq!(gen.state, EntryState::Pending);

        rig.runner.finish(0, ok("first"));
        settle(&rig, &ninth, SOURCE_PERMITS);
        let started = rig.runner.starts();
        if started > SOURCE_PERMITS {
            rig.runner.finish(SOURCE_PERMITS, ok("revoked"));
        }
        assert_eq!(started, SOURCE_PERMITS, "a revoked command was started");
        assert_eq!(ninth.join().unwrap(), CliAnswer::denied());
        for i in 1..SOURCE_PERMITS {
            rig.runner.finish(i, ok("rest"));
        }
        for handle in held {
            handle.join().unwrap();
        }
    });
}

/// A settings watch that answers its reads in order, then repeats the last.
struct ScriptedSettings(Mutex<Vec<SettingsSnapshot>>);

impl SettingsWatch for ScriptedSettings {
    fn current(&self) -> SettingsSnapshot {
        let mut reads = self.0.lock().unwrap();
        if reads.len() > 1 {
            reads.remove(0)
        } else {
            reads[0].clone()
        }
    }
}

#[test]
fn an_older_settings_read_never_rolls_the_settings_back() {
    let file = FixedSettings::loaded(&settings_text(entries()));
    let approved = file.current();
    file.set_text(&revoked(entries(), "plain")).unwrap();
    let newer = file.current();
    assert!(newer.generation > approved.generation);
    // The newer read lands first, then a read taken before it.
    let watch = Arc::new(ScriptedSettings(Mutex::new(vec![newer, approved])));
    let rig = rig_built(
        entries(),
        |_| Arc::new(Dirs),
        Some(watch),
        SourceLimits::default(),
    );

    let catalog = rig.broker.list_sources();
    let plain = catalog.sources.iter().find(|s| s.label == "plain").unwrap();
    assert_eq!(plain.state, EntryState::Pending);
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("plain", None, 60_000)));
        settle(&rig, &caller, 0);
        let started = rig.runner.starts();
        if started > 0 {
            rig.runner.finish(0, ok("rolled back"));
        }
        assert_eq!(started, 0, "an older read rolled the settings back");
        assert_eq!(caller.join().unwrap(), CliAnswer::denied());
    });
}

/// A folder check that takes `ms` of the rig's clock.
struct SlowDirs {
    clock: Arc<FakeMonotonic>,
    ms: u64,
}

impl ProjectDirs for SlowDirs {
    fn check_dir(&self, _root: &SpaceId, _relative: &str) -> Result<(), DirRefusal> {
        self.clock.advance(self.ms);
        Ok(())
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

#[test]
fn time_spent_before_the_call_is_admitted_counts_against_its_budget() {
    let rig = rig_built(
        entries(),
        |clock| Arc::new(SlowDirs { clock, ms: 1000 }),
        None,
        SourceLimits::default(),
    );
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("plain", None, 100)));
        settle(&rig, &caller, 0);
        let started = rig.runner.starts();
        if started > 0 {
            rig.runner.finish(0, ok("late"));
        }
        assert_eq!(started, 0, "a command started after the call's deadline");
        assert_summary(
            &caller.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "plain: the run had too little time left to run the command",
            "timeout",
        );
    });
}

#[test]
fn an_outcome_seen_after_the_deadline_is_refused_but_still_cached() {
    let rig = rig();
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("slow", None, 300)));
        assert!(rig.runner.wait_for_starts(1));
        assert!(rig.broker.wait_for_waiting(1));
        rig.clock.set(300);
        rig.runner.finish(0, ok("late"));
        assert_summary(
            &caller.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "slow: the command didn't answer within the call's 300 ms",
            "timeout",
        );
    });
    let cached = rig.broker.run(call("slow", None, 0));
    assert_eq!(outcome_of(&cached), "cached");
    assert_eq!(text_of(&cached), "late");
}

#[test]
fn an_entry_with_no_output_is_still_charged_for_its_key() {
    let rig = rig_with(entries(), Some(1));
    for n in 1..=3 {
        run_one(
            &rig,
            call("gen", Some(&format!("{{\"n\":{n}}}")), 60_000),
            ok(""),
        );
    }
    for n in 1..=3 {
        let answer = rig
            .broker
            .run(call("gen", Some(&format!("{{\"n\":{n}}}")), 0));
        assert_ne!(outcome_of(&answer), "cached", "n={n}");
    }
}

#[test]
fn the_cache_holds_at_most_its_entry_cap_dropping_the_oldest() {
    let limits = SourceLimits {
        cache_entries: 2,
        ..SourceLimits::default()
    };
    let rig = rig_built(entries(), |_| Arc::new(Dirs), None, limits);
    for n in 1..=3 {
        rig.clock.set(n);
        run_one(
            &rig,
            call("gen", Some(&format!("{{\"n\":{n}}}")), 60_000),
            ok(""),
        );
    }
    let outcome = |n: u64| {
        outcome_of(
            &rig.broker
                .run(call("gen", Some(&format!("{{\"n\":{n}}}")), 0)),
        )
    };
    assert_ne!(outcome(1), "cached");
    assert_eq!(outcome(2), "cached");
    assert_eq!(outcome(3), "cached");
}

#[test]
fn backoff_remembers_at_most_its_key_cap_dropping_the_soonest_to_end() {
    let limits = SourceLimits {
        backoff_keys: 2,
        ..SourceLimits::default()
    };
    let rig = rig_built(entries(), |_| Arc::new(Dirs), None, limits);
    for n in 1..=3 {
        rig.clock.set(n);
        run_one(
            &rig,
            call("gen", Some(&format!("{{\"n\":{n}}}")), 60_000),
            failed(),
        );
    }
    let code = |n: u64| {
        error_of(
            &rig.broker
                .run(call("gen", Some(&format!("{{\"n\":{n}}}")), 0)),
        )
        .code
    };
    assert_eq!(code(1), CliErrorCode::SourceTimeout);
    assert_eq!(code(2), CliErrorCode::RateLimited);
    assert_eq!(code(3), CliErrorCode::RateLimited);
}

/// A folder check that says when it is entered and waits until the test lets it go.
struct GateDirs {
    entered: Mutex<std::sync::mpsc::Sender<()>>,
    release: Mutex<std::sync::mpsc::Receiver<()>>,
}

impl ProjectDirs for GateDirs {
    fn check_dir(&self, _root: &SpaceId, _relative: &str) -> Result<(), DirRefusal> {
        let _ = self.entered.lock().unwrap().send(());
        let _ = self
            .release
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(10));
        Ok(())
    }

    fn is_checked_out(&self, _checkout: &Checkout) -> bool {
        true
    }
}

#[test]
fn a_revocation_published_during_the_folder_check_is_seen_at_admission() {
    let (entered_tx, entered) = std::sync::mpsc::channel();
    let (release, release_rx) = std::sync::mpsc::channel();
    let gate = Arc::new(GateDirs {
        entered: Mutex::new(entered_tx),
        release: Mutex::new(release_rx),
    });
    let rig = rig_built(entries(), |_| gate, None, SourceLimits::default());
    thread::scope(|scope| {
        let _release = Release(&rig);
        let caller = scope.spawn(|| rig.broker.run(call("plain", None, 60_000)));
        entered.recv_timeout(Duration::from_secs(10)).unwrap();
        // A new generation without the approval, and no other broker call in between.
        rig.settings.set_text(&revoked(entries(), "plain")).unwrap();
        release.send(()).unwrap();
        settle(&rig, &caller, 0);
        let started = rig.runner.starts();
        if started > 0 {
            rig.runner.finish(0, ok("revoked"));
        }
        assert_eq!(
            started, 0,
            "a command revoked during the folder check was started"
        );
        assert_eq!(caller.join().unwrap(), CliAnswer::denied());
    });
}

/// The rig's settings, read through a watch that moves the clock on the read after it is armed.
struct ClockedSettings {
    inner: Arc<FixedSettings>,
    clock: Mutex<Option<Arc<FakeMonotonic>>>,
    armed: std::sync::atomic::AtomicBool,
    advance_ms: u64,
}

impl SettingsWatch for ClockedSettings {
    fn current(&self) -> SettingsSnapshot {
        if self.armed.swap(false, std::sync::atomic::Ordering::SeqCst) {
            if let Some(clock) = self.clock.lock().unwrap().as_ref() {
                clock.advance(self.advance_ms);
            }
        }
        self.inner.current()
    }
}

#[test]
fn a_permit_waiter_decides_on_the_clock_read_after_its_settings_read() {
    let watch = Arc::new(ClockedSettings {
        inner: Arc::new(FixedSettings::loaded(&settings_text(entries()))),
        clock: Mutex::new(None),
        armed: std::sync::atomic::AtomicBool::new(false),
        advance_ms: 6000,
    });
    let rig = rig_built(
        entries(),
        |_| Arc::new(Dirs),
        Some(watch.clone()),
        SourceLimits::default(),
    );
    *watch.clock.lock().unwrap() = Some(rig.clock.clone());
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 0);
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 5000)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        // The ninth's read of the settings after its wake takes 6 s of a 5 s budget.
        // The budget is also a real wait, so it is far longer than the test takes.
        watch.armed.store(true, std::sync::atomic::Ordering::SeqCst);
        rig.runner.finish(0, ok("first"));
        settle(&rig, &ninth, SOURCE_PERMITS);
        let started = rig.runner.starts();
        if started > SOURCE_PERMITS {
            rig.runner.finish(SOURCE_PERMITS, ok("late"));
        }
        assert_eq!(
            started, SOURCE_PERMITS,
            "a command started after the call's deadline"
        );
        assert_summary(
            &ninth.join().unwrap(),
            CliErrorCode::SourceTimeout,
            "gen: no source permit came free within the call's 5000 ms; 8 commands were running",
            "timeout",
        );
        for i in 1..SOURCE_PERMITS {
            rig.runner.finish(i, ok("rest"));
        }
        for handle in held {
            handle.join().unwrap();
        }
    });
}

/// The rig's settings, read through a watch that counts its reads.
struct CountedSettings {
    inner: Arc<FixedSettings>,
    reads: std::sync::atomic::AtomicUsize,
}

impl SettingsWatch for CountedSettings {
    fn current(&self) -> SettingsSnapshot {
        self.reads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.current()
    }
}

#[test]
fn calls_that_wait_together_sleep_until_something_changes() {
    let watch = Arc::new(CountedSettings {
        inner: Arc::new(FixedSettings::loaded(&settings_text(entries()))),
        reads: std::sync::atomic::AtomicUsize::new(0),
    });
    let rig = rig_built(
        entries(),
        |_| Arc::new(Dirs),
        Some(watch.clone()),
        SourceLimits::default(),
    );
    thread::scope(|scope| {
        let _release = Release(&rig);
        let held = hold_eight(&rig, scope, 0);
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 60_000)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        // A caller that waits for a permit reads the settings each time it wakes.
        let before = watch.reads.load(std::sync::atomic::Ordering::SeqCst);
        thread::sleep(Duration::from_millis(300));
        let woken = watch.reads.load(std::sync::atomic::Ordering::SeqCst) - before;
        assert!(
            woken < 10,
            "the waiting call woke {woken} times with nothing changed"
        );

        rig.runner.finish(0, ok("first"));
        assert!(rig.runner.wait_for_starts(SOURCE_PERMITS + 1));
        for i in 1..=SOURCE_PERMITS {
            rig.runner.finish(i, ok("rest"));
        }
        assert!(ninth.join().is_ok());
        for handle in held {
            assert!(handle.join().is_ok());
        }
    });
}

fn stream_entries() -> Vec<Value> {
    vec![
        json!({
            "label": "tail", "program": "/usr/bin/tail", "mode": "stream",
            "args": ["-f", "{file}"],
            "slots": {"file": {"type": "one_of", "values": ["a.log", "b.log"]}},
            "env": {"TOKEN": "SECRET-195-ENV"}
        }),
        json!({"label": "flat", "program": "/usr/bin/flat", "mode": "stream"}),
        json!({"label": "plain", "program": "/usr/bin/plain", "args": ["go"]}),
        json!({"label": "explicit", "program": "/usr/bin/explicit", "mode": "run"}),
    ]
}

#[test]
fn check_stream_resolves_an_approved_stream_entry() {
    let rig = rig_with(stream_entries(), None);
    let spec = rig
        .broker
        .check_stream("tail", r#"{"file":"b.log"}"#)
        .expect("an approved stream entry");
    assert_eq!(spec.label, "tail");
    assert_eq!(spec.program, "/usr/bin/tail");
    assert_eq!(spec.args, ["-f", "b.log"]);
    assert_eq!(
        spec.env.get("TOKEN").map(String::as_str),
        Some("SECRET-195-ENV")
    );
    let settings = rig.settings.current().settings;
    let entry = settings.entry("tail").expect("the entry");
    assert_eq!(spec.definition_hash, entry.definition_hash);
    assert!(!format!("{spec:?}").contains("SECRET-195"));

    let flat: StreamSpec = rig.broker.check_stream("flat", "{}").expect("no slots");
    // As `ctx.cli.stream(label)` asks for it.
    assert_eq!(rig.broker.check_stream("flat", "").as_ref(), Ok(&flat));
    assert!(flat.args.is_empty());
    assert_eq!(rig.runner.starts(), 0);
}

#[test]
fn check_stream_refuses_unknown_unapproved_changed_and_run_entries() {
    let rig = rig_with(stream_entries(), None);
    for label in ["SECRET-195-LABEL", "plain", "explicit"] {
        assert_eq!(
            rig.broker.check_stream(label, "{}"),
            Err(StreamRefusal::NotApproved),
            "{label}"
        );
    }

    let mut value: Value = serde_json::from_str(&settings_text(stream_entries())).unwrap();
    value["approvals"].as_object_mut().unwrap().remove("flat");
    rig.settings.set_text(&value.to_string()).unwrap();
    assert_eq!(
        rig.broker.check_stream("flat", "{}"),
        Err(StreamRefusal::NotApproved)
    );

    let mut changed = stream_entries();
    changed[1]["args"] = json!(["new"]);
    let mut value: Value = serde_json::from_str(&settings_text(stream_entries())).unwrap();
    value["cli"] = json!(changed);
    rig.settings.set_text(&value.to_string()).unwrap();
    assert_eq!(
        rig.broker.check_stream("flat", "{}"),
        Err(StreamRefusal::NotApproved)
    );
}

#[test]
fn check_stream_refuses_args_that_miss_the_slots() {
    let rig = rig_with(stream_entries(), None);
    for text in [
        "{}",
        r#"{"file":"c.log"}"#,
        r#"{"file":"a.log","x":1}"#,
        "[1]",
    ] {
        assert_eq!(
            rig.broker.check_stream("tail", text),
            Err(StreamRefusal::BadArgs),
            "{text}"
        );
    }
    assert_eq!(
        rig.broker.check_stream("flat", r#"{"x":1}"#),
        Err(StreamRefusal::BadArgs)
    );
}

#[test]
fn run_refuses_a_stream_entry_as_not_approved() {
    let rig = rig_with(stream_entries(), None);
    let answer = rig.broker.run(call("flat", None, 0));
    assert_eq!(answer, CliAnswer::denied());
    assert_eq!(rig.runner.starts(), 0);
    let ran = run_one(&rig, call("plain", None, 60_000), ok("x"));
    assert_eq!(text_of(&ran), "x");
}

// #320: once the daemon has read a revoke, a fresh cached result of the entry is refused like any
// unapproved call, and approving it again fetches anew rather than serving the old result.
#[test]
fn a_revoked_entry_is_never_served_from_its_cache() {
    let rig = rig();
    run_one(&rig, call("plain", None, 60_000), ok("before"));
    let cached = rig.broker.run(call("plain", None, 60_000));
    assert_eq!(text_of(&cached), "before");
    assert_eq!(rig.runner.starts(), 1);

    rig.settings.set_text(&revoked(entries(), "plain")).unwrap();
    assert_eq!(
        rig.broker.run(call("plain", None, 60_000)),
        CliAnswer::denied()
    );

    rig.settings.set_text(&settings_text(entries())).unwrap();
    let again = run_one(&rig, call("plain", None, 60_000), ok("after"));
    assert_eq!(text_of(&again), "after");
    assert_eq!(rig.runner.starts(), 2);
}

/// Replaces the file at `path` with `text` through a temp file and a rename, as
/// `combine approvals` does.
fn replace_file(path: &std::path::Path, text: &str) {
    let temp = path.with_file_name(".settings.json.test.tmp");
    std::fs::write(&temp, text).unwrap();
    std::fs::rename(&temp, path).unwrap();
}

/// How soon a change the watch never reports must reach the broker: the 1 s identity check plus
/// slack for a loaded host. A check every 5 s misses it within a few cycles.
const SEEN_WITHIN: Duration = Duration::from_millis(2500);

// #320: with the watch's events held back, as `fseventsd` does on a loaded host, revoking an entry
// that stays on the allowlist reaches the broker through the watch's identity check within
// seconds, and refuses the entry's fresh cached result. Five revoke and re-approve cycles each
// have to be seen within `SEEN_WITHIN`.
#[test]
fn a_revoke_the_watch_never_reports_refuses_a_cached_entry_within_seconds() {
    let scratch = ShortTempDir::new();
    let path = scratch.path().join("settings.json");
    let approved = settings_text(entries());
    let revoked_text = revoked(entries(), "plain");
    replace_file(&path, &approved);
    let watch = Arc::new(FsSettingsWatch::start_without_events(
        path.clone(),
        Arc::new(|_: &str| {}),
    ));
    let rig = rig_built(
        entries(),
        |_| Arc::new(Dirs),
        Some(watch),
        SourceLimits::default(),
    );
    let plain_state = |rig: &Rig| {
        let catalog = rig.broker.list_sources();
        catalog
            .sources
            .iter()
            .find(|s| s.label == "plain")
            .unwrap()
            .state
    };

    for cycle in 0..5 {
        let fetched = run_one(&rig, call("plain", None, 60_000), ok("fetched"));
        assert_eq!(text_of(&fetched), "fetched");
        // The probes have no budget: one that missed the cache would be refused at once, not
        // start a fetch that blocks outside `wait_until`.
        let cached = rig.broker.run(call("plain", None, 0));
        assert_eq!(outcome_of(&cached), "cached", "cycle {cycle}");
        let starts = rig.runner.starts();

        replace_file(&path, &revoked_text);
        assert!(
            wait_until(SEEN_WITHIN, || rig.broker.run(call("plain", None, 0))
                == CliAnswer::denied()),
            "cycle {cycle}: the revoke wasn't seen within {SEEN_WITHIN:?}"
        );
        assert_eq!(
            rig.runner.starts(),
            starts,
            "cycle {cycle}: a revoked entry ran"
        );
        assert_eq!(plain_state(&rig), EntryState::Pending);

        replace_file(&path, &approved);
        assert!(
            wait_until(SEEN_WITHIN, || plain_state(&rig) == EntryState::Approved),
            "cycle {cycle}: the approval wasn't seen within {SEEN_WITHIN:?}"
        );
        assert_eq!(rig.runner.starts(), starts);
    }
}

const MCP_WAIT: Duration = Duration::from_secs(6);
const TOOL: &str = "Issue.Read";
const OTHER_TOOL: &str = "Other";

struct HeldMcp {
    started: mpsc::UnboundedSender<StartedMcp>,
    retiring: mpsc::UnboundedSender<RetiringMcp>,
    eligible: AtomicBool,
    checking: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    /// Runs once inside the next stdio reservation, under the broker's lock.
    reserving: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    reserved: AtomicUsize,
    released: Arc<AtomicUsize>,
}

struct McpProbe {
    started: mpsc::UnboundedReceiver<StartedMcp>,
    retiring: mpsc::UnboundedReceiver<RetiringMcp>,
}

struct StartedMcp {
    tool: String,
    arguments: String,
    entered_at: Instant,
    /// The deadline the runner compares against.
    deadline: Instant,
    reply: oneshot::Sender<Result<McpResult, McpFailure>>,
    closing: oneshot::Receiver<Option<McpFailure>>,
    joined: oneshot::Sender<()>,
}

struct RetiringMcp {
    label: String,
    hash: String,
    joined: oneshot::Sender<()>,
}

impl HeldMcp {
    fn new() -> (Arc<Self>, McpProbe) {
        let (starts, started) = mpsc::unbounded_channel();
        let (retires, retiring) = mpsc::unbounded_channel();
        (
            Arc::new(Self {
                started: starts,
                retiring: retires,
                eligible: AtomicBool::new(true),
                checking: Mutex::new(None),
                reserving: Mutex::new(None),
                reserved: AtomicUsize::new(0),
                released: Arc::new(AtomicUsize::new(0)),
            }),
            McpProbe { started, retiring },
        )
    }
}

#[async_trait::async_trait]
impl McpRunner for HeldMcp {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        let checking = self.checking.lock().unwrap().take();
        if let Some(checking) = checking {
            checking();
        }
        self.eligible
            .load(Ordering::SeqCst)
            .then_some(())
            .ok_or(McpFailure::AuthRequired)
    }

    fn reserve_stdio(&self, _: &McpServer) -> Option<McpStdioReservation> {
        let reserving = self.reserving.lock().unwrap().take();
        if let Some(reserving) = reserving {
            reserving();
        }
        let id = self.reserved.fetch_add(1, Ordering::SeqCst) as u64;
        let released = Arc::clone(&self.released);
        Some(McpStdioReservation::new(id, move || {
            released.fetch_add(1, Ordering::SeqCst);
        }))
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        // A runner counts the execution's time from when it receives it.
        let entered_at = Instant::now();
        let deadline = mcp_instant(execution.deadline);
        let grant = execution.approved.grant();
        self.eligible(&execution.approved)?;
        let (reply, response) = oneshot::channel();
        let (ending, closing) = oneshot::channel();
        let (joined, join) = oneshot::channel();
        grant
            .try_admit_start(|| {
                assert!(self
                    .started
                    .send(StartedMcp {
                        tool: grant.tool().tool().to_owned(),
                        arguments: execution.arguments.compact().to_owned(),
                        entered_at,
                        deadline,
                        reply,
                        closing,
                        joined,
                    })
                    .is_ok());
            })
            .ok_or(McpFailure::NotApproved)?;
        let result = tokio::select! {
            biased;
            _ = grant.revoked() => Err(McpFailure::NotApproved),
            _ = execution.cancel.cancelled() => Err(McpFailure::Cancelled),
            _ = tokio::time::sleep_until(deadline.into()) => Err(McpFailure::Timeout),
            result = response => result.unwrap_or(Err(McpFailure::Cancelled)),
        };
        let _ = ending.send(result.as_ref().err().copied());
        let _ = join.await;
        result
    }

    async fn retire(&self, label: &str, hash: &str) {
        let (joined, join) = oneshot::channel();
        if self
            .retiring
            .send(RetiringMcp {
                label: label.to_owned(),
                hash: hash.to_owned(),
                joined,
            })
            .is_ok()
        {
            let _ = join.await;
        }
    }

    async fn shutdown(&self) {}
}

impl StartedMcp {
    fn succeed(self, value: Value) {
        assert!(self.reply.send(McpResult::new(value)).is_ok());
        let _ = self.joined.send(());
    }

    fn fail(self, failure: McpFailure) {
        assert!(self.reply.send(Err(failure)).is_ok());
        let _ = self.joined.send(());
    }
}

#[track_caller]
fn mcp_bound<T>(future: impl Future<Output = T>) -> impl Future<Output = T> {
    let caller = std::panic::Location::caller();
    async move {
        tokio::time::timeout(MCP_WAIT, future)
            .await
            .unwrap_or_else(|_| panic!("MCP checkpoint at {caller}"))
    }
}

impl McpProbe {
    async fn next(&mut self) -> StartedMcp {
        mcp_bound(self.started.recv()).await.unwrap()
    }
}

fn mcp_settings(definition: &Value, tools: &[&str]) -> String {
    let mut cli = entries();
    cli.push(json!({"label": definition["label"], "program":"/bin/echo", "output":"json"}));
    let value =
        approve_all(&json!({"version":1, "cli":cli, "mcp":{"servers":[definition]}}).to_string());
    let hash = parse_host_settings(&value).unwrap().mcp().servers()[0]
        .definition_hash
        .clone();
    let mut value: Value = serde_json::from_str(&value).unwrap();
    if !tools.is_empty() {
        let label = definition["label"].as_str().unwrap();
        value["mcp"]["approvals"][label] = json!({"hash":hash, "tools":tools});
    }
    value.to_string()
}

fn mcp_stdio(timeout_ms: u64, ttl_ms: u64) -> Value {
    json!({"label":"remote","transport":"stdio","program":"/bin/fixture","cwd":"/work",
        "timeout_ms":timeout_ms,"ttl_ms":ttl_ms})
}

fn mcp_rig(definition: &Value, runner: Arc<dyn McpRunner>, limits: SourceLimits) -> Rig {
    let settings = Arc::new(FixedSettings::loaded(&mcp_settings(
        definition,
        &[TOOL, OTHER_TOOL],
    )));
    let cli = Arc::new(FakeSourceRunner::new());
    let clock = Arc::new(FakeMonotonic::new(0));
    let wall = Arc::new(FakeWallClock::new(WALL_START));
    let broker = SourceBroker::with_limits(
        SourceParts {
            settings: settings.clone(),
            runner: cli.clone(),
            mcp_runner: runner,
            dirs: Arc::new(Dirs),
            clock: clock.clone(),
            wall: wall.clone(),
        },
        limits,
    );
    Rig {
        mcp: McpBroker::new(&broker),
        broker,
        runner: cli,
        clock,
        wall,
        settings,
    }
}

fn mcp_call(broker: &McpBroker, space: &str, name: &str, args: Value, budget: Duration) -> McpCall {
    let approved = broker
        .approve(&McpTool::new("remote", name).unwrap())
        .unwrap();
    McpCall {
        space: SpaceId(space.into()),
        approved,
        arguments: McpArguments::new(args).unwrap(),
        spent_ms: 0,
        loader_left_ms: RUN_MARGIN_MS + u64::try_from(budget.as_millis()).unwrap(),
    }
}

fn mcp_start(
    rig: &Rig,
    name: &str,
    args: Value,
    budget: Duration,
) -> JoinHandle<Result<McpAnswer, McpFailure>> {
    let broker = rig.mcp.clone();
    let call = mcp_call(&broker, "/work", name, args, budget);
    tokio::spawn(async move { broker.call(call).await })
}

async fn mcp_waiting(waits: &mut watch::Receiver<u64>, after: u64) {
    mcp_bound(waits.wait_for(|count| *count > after))
        .await
        .unwrap();
}

fn cli_start(rig: &Rig, arg: i32) -> JoinHandle<CliAnswer> {
    let broker = rig.broker.clone();
    tokio::task::spawn_blocking(move || {
        broker.run(call("gen", Some(&format!(r#"{{"n":{arg}}}"#)), 6000))
    })
}

async fn cli_started(rig: &Rig, count: usize) {
    let runner = rig.runner.clone();
    assert!(mcp_bound(tokio::task::spawn_blocking(
        move || runner.wait_for_starts(count)
    ))
    .await
    .unwrap());
}

async fn cli_waiting(rig: &Rig, count: usize) {
    let broker = rig.broker.clone();
    assert!(mcp_bound(tokio::task::spawn_blocking(
        move || broker.wait_for_waiting(count)
    ))
    .await
    .unwrap());
}

async fn hold_cli(rig: &Rig, count: usize) -> Vec<JoinHandle<CliAnswer>> {
    let mut cli = Vec::new();
    let started = rig.runner.starts();
    for i in 0..count {
        cli.push(cli_start(rig, i as i32));
        cli_started(rig, started + i + 1).await;
    }
    cli
}

#[tokio::test]
async fn mcp_queue_expiry_does_not_retire_live_owner() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    let active = mcp_start(&rig, TOOL, json!({"key":"active"}), MCP_WAIT);
    let mut owner = probe.next().await;
    let mut cli = hold_cli(&rig, 6).await;

    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let queued = mcp_start(
        &rig,
        TOOL,
        json!({"key":"queued"}),
        Duration::from_millis(750),
    );
    mcp_waiting(&mut waits, after).await;
    cli.push(cli_start(&rig, 6));
    cli_started(&rig, 7).await; // The queued stdio call took neither the label nor a permit.
    assert_eq!(
        mcp_bound(queued).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert!(owner.closing.try_recv().is_err());
    assert!(probe.started.try_recv().is_err());
    assert!(probe.retiring.try_recv().is_err());
    owner.succeed(json!({"active":true}));
    assert_eq!(
        mcp_bound(active).await.unwrap().unwrap().value.as_ref(),
        &json!({"active":true})
    );

    let retry = mcp_start(&rig, TOOL, json!({"key":"queued"}), MCP_WAIT);
    probe.next().await.succeed(json!({"queued":true}));
    assert!(
        mcp_bound(retry).await.unwrap().is_ok(),
        "queue expiry must not back off a key"
    );
    for (index, call) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("released"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
}

#[tokio::test]
async fn mcp_and_cli_contend_for_eight_permits() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    let mut cli = hold_cli(&rig, 8).await;
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let queued = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert!(probe.started.try_recv().is_err());

    let released_at = Instant::now();
    rig.runner.finish(0, ok("permit freed"));
    assert!(mcp_bound(cli.remove(0)).await.unwrap().result.is_ok());
    let started = probe.next().await;
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    assert!(admitted.at >= released_at);
    assert_eq!(admitted.deadline - admitted.at, Duration::from_secs(8));
    assert_runner_budget(&started, admitted);
    let contender = cli_start(&rig, 8);
    cli_waiting(&rig, 8).await;
    assert_eq!(rig.runner.starts(), 8);
    started.succeed(json!({}));
    assert!(mcp_bound(queued).await.unwrap().is_ok());
    cli_started(&rig, 9).await;
    rig.runner.finish(8, ok("contender"));
    assert!(mcp_bound(contender).await.unwrap().result.is_ok());
    for (index, call) in (1..).zip(cli) {
        rig.runner.finish(index, ok("released"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
}

/// The runner compares against exactly the deadline core admitted, however long after the
/// admission it received the execution.
fn assert_runner_budget(started: &StartedMcp, admitted: McpAdmitted) {
    assert!(started.entered_at >= admitted.at);
    assert_eq!(
        started.deadline, admitted.deadline,
        "the runner's deadline moved from the admitted one"
    );
}

#[test]
fn an_execution_cancelled_after_its_bound_is_judged_against_one_instant() {
    let (sender, cancel) = McpCancel::channel();
    let bound = mcp_now().saturating_add(Duration::from_millis(50));
    assert!(McpCancelHandle::set_deadline(&sender, bound));
    thread::sleep(Duration::from_millis(100));
    // Cancelled past its bound: it counts as cancelled at the bound itself.
    sender.cancel();
    let signal: Arc<dyn McpCancelSignal> = Arc::new(cancel);
    let runner_view = McpCancel::from_signal(Arc::clone(&signal));
    for _ in 0..2 {
        assert!(signal.cancelled_by(bound));
        assert!(!signal.cancelled_by(bound.saturating_sub(Duration::from_nanos(1))));
        assert!(runner_view.cancelled_by(mcp_instant(bound)));
        assert!(!runner_view.cancelled_by(mcp_instant(bound) - Duration::from_nanos(1)));
        // The comparison doesn't drift with the time it is made at.
        thread::sleep(Duration::from_millis(20));
    }
}

#[tokio::test]
async fn mcp_a_handoff_delay_never_moves_the_runners_deadline() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(1_000, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    // Held after the dispatch checks, before the runner receives the execution.
    let (reached, release) = rig.mcp.hold_handoff();
    let call = mcp_start(&rig, TOOL, json!({"key":"handoff"}), MCP_WAIT);
    mcp_bound(reached).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    release.send(()).unwrap();
    let started = probe.next().await;
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    assert!(started.entered_at >= admitted.at + Duration::from_millis(200));
    assert_runner_budget(&started, admitted);
    started.succeed(json!({"handoff":true}));
    assert!(mcp_bound(call).await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_a_one_millisecond_timeout_reaches_the_runner_with_its_exact_deadline() {
    // SPEC allows a 1 ms timeout. Whenever dispatch happens, the runner's expiry is the
    // admitted deadline: never a lost fraction, never a refusal while time is left.
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(1, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    let call = mcp_start(&rig, TOOL, json!({"key":"brief"}), MCP_WAIT);
    let started = probe.next().await;
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    assert_eq!(admitted.deadline - admitted.at, Duration::from_millis(1));
    assert_runner_budget(&started, admitted);
    started.succeed(json!({"brief":true}));
    let answer = mcp_bound(call).await.unwrap();
    assert!(
        matches!(&answer, Ok(_) | Err(McpFailure::Timeout)),
        "{answer:?}"
    );
}

#[tokio::test]
async fn mcp_deadline_uses_spent_and_remaining_budget() {
    // The MCP timeline's origin is set lazily, so the first call can reach the broker at or
    // near zero. Time the call spent before then must still count against it.
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(100, 0), mcp, SourceLimits::default());
    let grace = Duration::from_millis(CLI_KILL_GRACE_MS);
    let call = |spent_ms: u64, loader_left_ms: u64| McpCall {
        spent_ms,
        loader_left_ms,
        ..mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT)
    };
    let zero = McpTime::default();
    let near = McpTime(Duration::from_millis(1));
    let spent = Duration::from_millis(200);
    let left = Duration::from_millis(100) + grace - spent;
    assert_eq!(
        rig.broker
            .mcp_pending(&call(200, 60_000), zero)
            .unwrap()
            .deadline(),
        McpTime(left)
    );
    assert_eq!(
        rig.broker
            .mcp_pending(&call(200, 60_000), near)
            .unwrap()
            .deadline(),
        near.saturating_add(left)
    );
    // The loader's own deadline, less its margin, still caps it.
    assert_eq!(
        rig.broker
            .mcp_pending(&call(0, RUN_MARGIN_MS + 50), zero)
            .unwrap()
            .deadline(),
        McpTime(Duration::from_millis(50))
    );
    assert_eq!(
        rig.broker
            .mcp_pending(&call(0, 300), near)
            .unwrap()
            .deadline(),
        near
    );
    // A call that spent its whole timeout and grace before receipt is already past its
    // deadline at receipt, and admission starts nothing.
    let mut late = rig.broker.mcp_pending(&call(750, 60_000), zero).unwrap();
    assert_eq!(late.deadline(), zero);
    let (sender, _cancel) = McpCancel::channel();
    assert_eq!(
        late.admit(&|| zero, Box::new(sender)).err(),
        Some(McpFailure::Timeout)
    );
    drop(late);
    assert!(probe.started.try_recv().is_err());

    // Linear's two sequential detail calls share the loader's 10 s run. Its 8 s
    // server timeout is a ceiling, not a fresh independent run for each call.
    assert_eq!(CLI_KILL_GRACE_MS, 500);
    assert_eq!(RUN_MARGIN_MS, 500);
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8000, 0), mcp, SourceLimits::default());
    for (spent_ms, loader_left_ms, expected) in
        [(0, 10_000, 8500), (2000, 8000, 6500), (2000, 4000, 3500)]
    {
        let call = McpCall {
            spent_ms,
            loader_left_ms,
            ..mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT)
        };
        assert_eq!(
            rig.broker.mcp_pending(&call, zero).unwrap().deadline(),
            McpTime(Duration::from_millis(expected)),
        );
    }
    assert!(probe.started.try_recv().is_err());
}

#[tokio::test]
async fn mcp_admission_past_the_callers_deadline_starts_nothing() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 0), mcp.clone(), SourceLimits::default());
    let _release = Release(&rig);
    // The caller's deadline passes while its stdio label is being reserved, after every
    // earlier check passed: the commit reads the time again and starts nothing.
    *mcp.reserving.lock().unwrap() = Some(Box::new(|| thread::sleep(Duration::from_millis(600))));
    let late = mcp_start(
        &rig,
        TOOL,
        json!({"key":"late"}),
        Duration::from_millis(300),
    );
    assert_eq!(
        mcp_bound(late).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert!(
        probe.started.try_recv().is_err(),
        "an expired call was dispatched"
    );
    assert!(rig.mcp.admissions().is_empty());
    assert_eq!(mcp.reserved.load(Ordering::SeqCst), 1);
    assert_eq!(
        mcp.released.load(Ordering::SeqCst),
        1,
        "the expired call kept its stdio reservation"
    );
    // Every permit is still free.
    let cli = hold_cli(&rig, SOURCE_PERMITS).await;
    for (index, call) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("released"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
    // The label is free and the key isn't backing off: an on-time call starts at once.
    let next = mcp_start(&rig, TOOL, json!({"key":"late"}), MCP_WAIT);
    probe.next().await.succeed(json!({"next":true}));
    assert!(mcp_bound(next).await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_dispatch_gives_the_runner_only_what_is_left_of_the_execution_timeout() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(1_000, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    let (reached, release) = rig.mcp.hold_dispatch();
    let call = mcp_start(&rig, TOOL, json!({"key":"held"}), MCP_WAIT);
    mcp_bound(reached).await.unwrap();
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    tokio::time::sleep(Duration::from_millis(300)).await;
    release.send(()).unwrap();
    let started = probe.next().await;
    assert!(started.entered_at >= admitted.at + Duration::from_millis(300));
    assert_eq!(admitted.deadline - admitted.at, Duration::from_secs(1));
    assert_runner_budget(&started, admitted);
    started.succeed(json!({"held":true}));
    assert!(mcp_bound(call).await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_stdio_dispatch_after_the_execution_timeout_goes_to_the_runner_past_it() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(1_000, 0), mcp.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let (reached, release) = rig.mcp.hold_dispatch();
    let call = mcp_start(&rig, TOOL, json!({"key":"expired"}), MCP_WAIT);
    mcp_bound(reached).await.unwrap();
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    tokio::time::sleep_until(admitted.deadline.into()).await;
    release.send(()).unwrap();
    // A committed stdio timeout goes to the runner, past its deadline, so the runner can retire
    // the group the call reserved; the runner's deadline is still the admitted one.
    let started = probe.next().await;
    assert!(started.entered_at >= started.deadline);
    assert_runner_budget(&started, admitted);
    // The fake runner times out at once and joins when the test lets go of the call.
    drop(started);
    assert_eq!(
        mcp_bound(call).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(
        mcp.released.load(Ordering::SeqCst),
        mcp.reserved.load(Ordering::SeqCst)
    );
    // Its permit and label are free again.
    let cli = hold_cli(&rig, SOURCE_PERMITS).await;
    for (index, call) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("released"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
    let next = mcp_start(&rig, TOOL, json!({"key":"other"}), MCP_WAIT);
    probe.next().await.succeed(json!({"next":true}));
    assert!(mcp_bound(next).await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_http_dispatch_after_the_execution_timeout_never_reaches_the_runner() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = json!({"label":"remote","transport":"http","url":"https://127.0.0.1:1/mcp",
        "timeout_ms":1_000,"ttl_ms":0});
    let rig = mcp_rig(&definition, mcp.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let (reached, release) = rig.mcp.hold_dispatch();
    let call = mcp_start(&rig, TOOL, json!({"key":"expired"}), MCP_WAIT);
    mcp_bound(reached).await.unwrap();
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    tokio::time::sleep_until(admitted.deadline.into()).await;
    release.send(()).unwrap();
    assert_eq!(
        mcp_bound(call).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert!(
        probe.started.try_recv().is_err(),
        "an expired HTTP execution reached the runner"
    );
    assert_eq!(mcp.reserved.load(Ordering::SeqCst), 0);
    let cli = hold_cli(&rig, SOURCE_PERMITS).await;
    for (index, call) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("released"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
}

#[tokio::test]
async fn mcp_an_earlier_last_waiter_cancellation_stays_a_cancellation_after_the_deadline() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(1_000, 0), mcp, SourceLimits::default());
    let _release = Release(&rig);
    let (reached, release) = rig.mcp.hold_dispatch();
    // The only waiter's own deadline ends well before the execution's.
    let short = mcp_start(
        &rig,
        TOOL,
        json!({"key":"short"}),
        Duration::from_millis(300),
    );
    mcp_bound(reached).await.unwrap();
    let [admitted] = rig.mcp.admissions()[..] else {
        panic!("one fetch was admitted");
    };
    // A distinct key queues behind the label, bound to that execution.
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let queued = mcp_start(&rig, TOOL, json!({"key":"queued"}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert_eq!(
        mcp_bound(short).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    // Dispatch resumes after the execution deadline: the earlier cancellation wins, so the
    // cancelled fetch sends nothing and its queued caller isn't timed out with it.
    tokio::time::sleep_until(admitted.deadline.into()).await;
    release.send(()).unwrap();
    let started = probe.next().await;
    assert_eq!(started.arguments, r#"{"key":"queued"}"#);
    started.succeed(json!({"queued":true}));
    let answer = mcp_bound(queued).await.unwrap().unwrap();
    assert_eq!(answer.value.as_ref(), &json!({"queued":true}));
    assert!(probe.started.try_recv().is_err());
}

#[tokio::test]
async fn mcp_a_cancellation_after_the_deadline_but_before_the_runner_is_still_a_timeout() {
    let (spawner, cleanup, reap) = ExitingStdio::hold_first_reap();
    let runner = Arc::new(ManagedMcpRunner::new(None, spawner.clone()));
    let rig = mcp_rig(&mcp_stdio(950, 0), runner.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let warm = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    assert_eq!(
        mcp_bound(warm).await.unwrap().unwrap().value["structuredContent"]["process"],
        0
    );
    let (checked, check) = rig.mcp.hold_dispatch();
    let (handed, hand) = rig.mcp.hold_handoff();
    let held = mcp_start(&rig, TOOL, json!({"would":"write"}), MCP_WAIT);
    mcp_bound(checked).await.unwrap();
    let admitted = *rig.mcp.admissions().last().unwrap();
    // The dispatch checks run just after the execution deadline, while the caller still
    // waits: a committed timeout, handed to the runner.
    tokio::time::sleep_until((admitted.deadline + Duration::from_millis(100)).into()).await;
    check.send(()).unwrap();
    mcp_bound(handed).await.unwrap();
    // The caller's own deadline (the timeout plus 500 ms from its entry) ends while the runner
    // hasn't received the execution: the fetch is cancelled after the execution deadline.
    assert_eq!(
        mcp_bound(held).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    tokio::time::sleep_until((admitted.deadline + Duration::from_millis(900)).into()).await;
    hand.send(()).unwrap();
    // The runner judges that cancellation against the admitted deadline, so it is late: the
    // timeout stands and the reserved warm group is retired, with nothing written to it.
    mcp_bound(cleanup).await.unwrap();
    assert_eq!(
        *spawner.calls.borrow(),
        1,
        "only the warm-up request was written"
    );
    reap.send(()).unwrap();
    let next = mcp_start(&rig, TOOL, json!({"fresh":true}), MCP_WAIT);
    assert_eq!(
        mcp_bound(next).await.unwrap().unwrap().value["structuredContent"]["process"],
        1
    );
    runner.shutdown().await;
}

#[tokio::test]
async fn mcp_expiry_before_dispatch_retires_the_reserved_warm_group() {
    let (spawner, cleanup, reap) = ExitingStdio::hold_first_reap();
    let runner = Arc::new(ManagedMcpRunner::new(None, spawner.clone()));
    let rig = mcp_rig(&mcp_stdio(950, 0), runner.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let warm = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    assert_eq!(
        mcp_bound(warm).await.unwrap().unwrap().value["structuredContent"]["process"],
        0
    );
    let (reached, release) = rig.mcp.hold_dispatch();
    let held = mcp_start(&rig, TOOL, json!({"would":"write"}), MCP_WAIT);
    mcp_bound(reached).await.unwrap();
    let admitted = *rig.mcp.admissions().last().unwrap();
    tokio::time::sleep_until(admitted.deadline.into()).await;
    release.send(()).unwrap();
    assert_eq!(
        mcp_bound(held).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    // The warm group the call reserved is retired, and nothing was written to it.
    mcp_bound(cleanup).await.unwrap();
    assert_eq!(
        *spawner.calls.borrow(),
        1,
        "only the warm-up request was written"
    );
    reap.send(()).unwrap();
    // Another key gets a new group, not the reserved one.
    let next = mcp_start(&rig, TOOL, json!({"fresh":true}), MCP_WAIT);
    assert_eq!(
        mcp_bound(next).await.unwrap().unwrap().value["structuredContent"]["process"],
        1
    );
    assert_eq!(*spawner.calls.borrow(), 2);
    runner.shutdown().await;
}

#[tokio::test]
async fn mcp_shared_waiters_keep_individual_deadlines() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 10_000), mcp, SourceLimits::default());
    let short = mcp_start(
        &rig,
        TOOL,
        json!({"a":{"y":1,"x":2},"z":[4,3]}),
        Duration::from_millis(750),
    );
    let mut started = probe.next().await;
    assert_eq!(started.arguments, r#"{"a":{"x":2,"y":1},"z":[4,3]}"#);
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let args = json!({"z":[4,3],"a":{"x":2,"y":1}});
    let long = mcp_start(&rig, TOOL, args.clone(), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert_eq!(
        mcp_bound(short).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert!(started.closing.try_recv().is_err());
    rig.wall.advance(125);
    started.succeed(json!({"from":"one fetch"}));
    let shared = mcp_bound(long).await.unwrap().unwrap();
    assert_eq!(shared.outcome, TraceOutcome::Shared);
    assert_eq!(shared.fetched_unix_ms, WALL_START + 125);
    rig.wall.advance(90);
    let cached = rig
        .mcp
        .call(mcp_call(&rig.mcp, "/work", TOOL, args, Duration::ZERO))
        .await
        .unwrap();
    assert_eq!(cached.outcome, TraceOutcome::Cached);
    assert_eq!(cached.fetched_unix_ms, shared.fetched_unix_ms);
    assert_eq!(cached.value, shared.value);
    assert!(probe.started.try_recv().is_err());
}

#[tokio::test]
async fn mcp_published_revoke_cancels_stall_and_fences_reapproval() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = mcp_stdio(8_000, 10_000);
    let rig = mcp_rig(&definition, mcp, SourceLimits::default());
    let stale = mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT);
    let old_grant = stale.approved.grant().clone();
    let other_tool = McpTool::new("remote", OTHER_TOOL).unwrap();
    let other_generation = rig.mcp.approve(&other_tool).unwrap().grant().generation();
    let active = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    let mut started = probe.next().await;
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let unrelated = mcp_start(&rig, OTHER_TOOL, json!({}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;

    rig.settings
        .set_text(&mcp_settings(&definition, &[OTHER_TOOL]))
        .unwrap();
    // The publisher, not a call observing an intermediate snapshot, invalidates the old handle.
    rig.settings
        .set_text(&mcp_settings(&definition, &[TOOL, OTHER_TOOL]))
        .unwrap();
    assert_eq!(
        mcp_bound(&mut started.closing).await.unwrap(),
        Some(McpFailure::NotApproved)
    );
    assert_eq!(
        mcp_bound(active).await.unwrap().unwrap_err(),
        McpFailure::NotApproved
    );
    assert_ne!(
        rig.mcp
            .approve(old_grant.tool())
            .unwrap()
            .grant()
            .generation(),
        old_grant.generation()
    );
    assert_eq!(
        rig.mcp.approve(&other_tool).unwrap().grant().generation(),
        other_generation
    );
    assert_eq!(
        rig.mcp.call(stale).await.unwrap_err(),
        McpFailure::NotApproved
    );
    let after = *waits.borrow_and_update();
    let fresh = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert!(
        probe.started.try_recv().is_err(),
        "the revoked call still owns its label"
    );
    assert!(
        probe.retiring.try_recv().is_err(),
        "a partial revoke is not a definition retirement"
    );
    started.joined.send(()).unwrap();
    for _ in 0..2 {
        let next = probe.next().await;
        let tool = next.tool.clone();
        next.succeed(json!({"tool":tool}));
    }
    let renewed = mcp_bound(fresh).await.unwrap().unwrap();
    assert_eq!(renewed.outcome, TraceOutcome::Ok);
    assert_eq!(renewed.value.as_ref(), &json!({"tool":TOOL}));
    assert_eq!(
        mcp_bound(unrelated).await.unwrap().unwrap().value.as_ref(),
        &json!({"tool":OTHER_TOOL})
    );
}

#[tokio::test]
async fn mcp_execution_timeout_fails_the_queued_cohort_without_replay() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(850, 0), mcp, SourceLimits::default());
    let active = mcp_start(&rig, TOOL, json!({"key":"active"}), MCP_WAIT);
    let mut started = probe.next().await;
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let old = mcp_start(&rig, OTHER_TOOL, json!({"key":"waiting"}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert_eq!(
        mcp_bound(&mut started.closing).await.unwrap(),
        Some(McpFailure::Timeout)
    );
    assert!(probe.started.try_recv().is_err());
    started.joined.send(()).unwrap();
    assert_eq!(
        mcp_bound(active).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(
        mcp_bound(old).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(
        rig.mcp
            .call(mcp_call(
                &rig.mcp,
                "/work",
                TOOL,
                json!({"key":"active"}),
                MCP_WAIT
            ))
            .await
            .unwrap_err(),
        McpFailure::RateLimited
    );

    let retry = mcp_start(&rig, OTHER_TOOL, json!({"key":"waiting"}), MCP_WAIT);
    probe.next().await.succeed(json!({}));
    assert!(
        mcp_bound(retry).await.unwrap().is_ok(),
        "a queued cohort member did not itself execute or back off"
    );
}

#[tokio::test]
async fn mcp_idle_retirement_serializes_same_hash_replacement() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = mcp_stdio(8_000, 10_000);
    let rig = mcp_rig(&definition, mcp, SourceLimits::default());
    let _release = Release(&rig);
    let old = mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT);
    let first = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    probe.next().await.succeed(json!({"old":true}));
    assert!(mcp_bound(first).await.unwrap().is_ok());

    rig.settings
        .set_text(&mcp_settings(&definition, &[]))
        .unwrap();
    rig.settings
        .set_text(&mcp_settings(&definition, &[TOOL, OTHER_TOOL]))
        .unwrap();
    let retirement = mcp_bound(probe.retiring.recv()).await.unwrap();
    assert_eq!(retirement.label, "remote");
    assert_eq!(retirement.hash, old.approved.server().definition_hash);
    assert!(!old.approved.grant().definition().is_current());
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let new = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert!(probe.started.try_recv().is_err());

    let cli = hold_cli(&rig, 8).await;
    rig.runner.finish(0, ok("resource release"));
    retirement.joined.send(()).unwrap();
    probe.next().await.succeed(json!({"new":true}));
    let result = mcp_bound(new).await.unwrap().unwrap();
    assert_eq!(result.value.as_ref(), &json!({"new":true}));
    assert_eq!(result.outcome, TraceOutcome::Ok);
    assert!(probe.retiring.try_recv().is_err());
    for (index, call) in cli.into_iter().enumerate() {
        if index != 0 {
            rig.runner.finish(index, ok("released"));
        }
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
}

#[tokio::test]
async fn mcp_revocation_between_eligibility_and_admission_starts_nothing() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = mcp_stdio(8_000, 0);
    let rig = mcp_rig(&definition, mcp.clone(), SourceLimits::default());
    let request = mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT);
    let settings = rig.settings.clone();
    *mcp.checking.lock().unwrap() = Some(Box::new(move || {
        settings
            .set_text(&mcp_settings(&definition, &[OTHER_TOOL]))
            .unwrap();
    }));
    assert_eq!(
        rig.mcp.call(request).await.unwrap_err(),
        McpFailure::NotApproved
    );
    assert!(probe.started.try_recv().is_err());
    assert!(probe.retiring.try_recv().is_err());
}

#[tokio::test]
async fn mcp_revocation_fences_a_result_already_waiting_on_cleanup() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = mcp_stdio(8_000, 10_000);
    let rig = mcp_rig(&definition, mcp, SourceLimits::default());
    let call = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    let StartedMcp {
        reply,
        closing,
        joined,
        ..
    } = probe.next().await;
    assert!(reply.send(McpResult::new(json!({"stale":true}))).is_ok());
    assert_eq!(mcp_bound(closing).await.unwrap(), None);
    rig.settings
        .set_text(&mcp_settings(&definition, &[OTHER_TOOL]))
        .unwrap();
    rig.settings
        .set_text(&mcp_settings(&definition, &[TOOL, OTHER_TOOL]))
        .unwrap();
    assert_eq!(
        mcp_bound(call).await.unwrap().unwrap_err(),
        McpFailure::NotApproved
    );
    let retry = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    joined.send(()).unwrap();
    probe.next().await.succeed(json!({"fresh":true}));
    let result = mcp_bound(retry).await.unwrap().unwrap();
    assert_eq!(result.value.as_ref(), &json!({"fresh":true}));
    assert_eq!(result.outcome, TraceOutcome::Ok);
}

#[tokio::test]
async fn mcp_last_waiter_expiry_cancels_without_caching_or_backoff() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 10_000), mcp, SourceLimits::default());
    let call = mcp_start(&rig, TOOL, json!({}), Duration::from_millis(500));
    let StartedMcp {
        reply: _reply,
        closing,
        joined,
        ..
    } = probe.next().await;
    assert_eq!(
        mcp_bound(call).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(
        mcp_bound(closing).await.unwrap(),
        Some(McpFailure::Cancelled)
    );
    let retry = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    joined.send(()).unwrap();
    probe.next().await.succeed(json!({}));
    assert_eq!(
        mcp_bound(retry).await.unwrap().unwrap().outcome,
        TraceOutcome::Ok
    );
}

#[tokio::test]
async fn mcp_cache_keys_keep_spaces_tools_arrays_and_cli_disjoint() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 1_000), mcp, SourceLimits::default());
    assert!(matches!(
        rig.mcp
            .approve(&McpTool::new("remote", "issue.read").unwrap()),
        Err(McpFailure::NotApproved)
    ));
    assert!(matches!(
        McpArguments::new(json!([])),
        Err(McpFailure::BadArgs)
    ));
    assert!(matches!(
        McpArguments::new(json!({"over":"x".repeat(combined::ports::MCP_VALUE_MAX_BYTES)})),
        Err(McpFailure::BadArgs)
    ));
    let deep = (0..32).fold(json!(0), |value, _| json!([value]));
    assert!(matches!(
        McpArguments::new(json!({"deep":deep})),
        Err(McpFailure::BadArgs)
    ));
    for (i, (space, tool, args)) in [
        ("/work", TOOL, json!({"values":[1,"2"]})),
        ("/work", TOOL, json!({"values":["2",1]})),
        ("/another", TOOL, json!({"values":[1,"2"]})),
        ("/work", OTHER_TOOL, json!({"values":[1,"2"]})),
    ]
    .into_iter()
    .enumerate()
    {
        let broker = rig.mcp.clone();
        let request = mcp_call(&broker, space, tool, args.clone(), MCP_WAIT);
        let call = tokio::spawn(async move { broker.call(request).await });
        probe.next().await.succeed(json!({"fetch":i}));
        assert_eq!(
            mcp_bound(call).await.unwrap().unwrap().outcome,
            TraceOutcome::Ok
        );
        let cached = rig
            .mcp
            .call(mcp_call(&rig.mcp, space, tool, args, Duration::ZERO))
            .await
            .unwrap();
        assert_eq!(cached.value.as_ref(), &json!({"fetch":i}));
    }
    let cli = rig
        .broker
        .list_sources()
        .sources
        .into_iter()
        .find(|source| source.label == "remote")
        .unwrap();
    assert_eq!(
        cli.cache.fresh, 0,
        "a same-named MCP entry is not a CLI cache row"
    );
    let result = run_one(&rig, call("remote", None, 5000), ok(r#"{"from":"cli"}"#));
    assert_eq!(text_of(&result), r#"{"from":"cli"}"#);

    rig.wall.advance(500);
    rig.clock.advance(1000);
    let expired = mcp_start(&rig, TOOL, json!({"values":[1,"2"]}), MCP_WAIT);
    probe.next().await.succeed(json!({"after":"expiry"}));
    let fresh = mcp_bound(expired).await.unwrap().unwrap();
    assert_eq!(fresh.outcome, TraceOutcome::Ok);
    assert_eq!(fresh.fetched_unix_ms, WALL_START + 500);
}

#[tokio::test]
async fn mcp_keys_pay_cache_bytes_and_use_the_cli_entry_limit() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(
        &mcp_stdio(8_000, 10_000),
        mcp,
        SourceLimits {
            cache_bytes: 500,
            cache_entries: 1,
            ..SourceLimits::default()
        },
    );
    let result = run_one(&rig, call("remote", None, 5000), ok("{}"));
    assert_eq!(outcome_of(&result), "ok");
    for _ in 0..2 {
        let large_key = mcp_start(&rig, TOOL, json!({"key":"x".repeat(400)}), MCP_WAIT);
        probe.next().await.succeed(json!({}));
        assert_eq!(
            mcp_bound(large_key).await.unwrap().unwrap().outcome,
            TraceOutcome::Ok
        );
        assert_eq!(
            outcome_of(&rig.broker.run(call("remote", None, 0))),
            "cached"
        );
    }
    let small = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    probe.next().await.succeed(json!({}));
    assert!(mcp_bound(small).await.unwrap().is_ok());
    let missed = rig.broker.run(call("remote", None, 0));
    assert_eq!(error_of(&missed).code, CliErrorCode::SourceTimeout);
    assert_eq!(
        rig.mcp
            .call(mcp_call(&rig.mcp, "/work", TOOL, json!({}), Duration::ZERO))
            .await
            .unwrap()
            .outcome,
        TraceOutcome::Cached
    );
}

#[tokio::test]
async fn mcp_http_eligibility_precedes_cache_and_shared_reuse() {
    let (mcp, mut probe) = HeldMcp::new();
    let definition = json!({"label":"remote","transport":"http","url":"https://127.0.0.1:1/mcp",
        "bearer_env":"COMBINE_TEST_BROKER_BEARER"});
    let rig = mcp_rig(&definition, mcp.clone(), SourceLimits::default());
    let prime = mcp_start(&rig, TOOL, json!({"key":"fresh"}), MCP_WAIT);
    probe.next().await.succeed(json!({}));
    assert!(mcp_bound(prime).await.unwrap().is_ok());
    let outstanding = mcp_start(&rig, TOOL, json!({"key":"shared"}), MCP_WAIT);
    let started = probe.next().await;
    mcp.eligible.store(false, Ordering::SeqCst);
    for key in ["fresh", "shared"] {
        let answer = rig
            .mcp
            .call(mcp_call(
                &rig.mcp,
                "/work",
                TOOL,
                json!({"key":key}),
                MCP_WAIT,
            ))
            .await;
        assert_eq!(answer.unwrap_err(), McpFailure::AuthRequired);
    }
    assert!(probe.started.try_recv().is_err());
    mcp.eligible.store(true, Ordering::SeqCst);
    started.fail(McpFailure::AuthRequired); // Dispatch-time credential failure isn't backoff.
    assert_eq!(
        mcp_bound(outstanding).await.unwrap().unwrap_err(),
        McpFailure::AuthRequired
    );
    let retry = mcp_start(&rig, TOOL, json!({"key":"shared"}), MCP_WAIT);
    probe.next().await.succeed(json!({}));
    assert!(mcp_bound(retry).await.unwrap().is_ok());
}

#[tokio::test]
async fn mcp_failures_back_off_per_key_and_success_resets_them() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(&mcp_stdio(8_000, 0), mcp, SourceLimits::default());
    for (index, delay) in [BACKOFF_FIRST_MS, 2 * BACKOFF_FIRST_MS, BACKOFF_FIRST_MS]
        .into_iter()
        .enumerate()
    {
        if index == 2 {
            let recovered = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
            probe.next().await.succeed(json!({}));
            assert!(mcp_bound(recovered).await.unwrap().is_ok());
        }
        let failed = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
        probe.next().await.fail(McpFailure::Failed);
        assert_eq!(
            mcp_bound(failed).await.unwrap().unwrap_err(),
            McpFailure::Failed
        );
        rig.clock.advance(delay - 1);
        let still_backing_off = rig
            .mcp
            .call(mcp_call(&rig.mcp, "/work", TOOL, json!({}), MCP_WAIT))
            .await;
        assert_eq!(still_backing_off.unwrap_err(), McpFailure::RateLimited);
        let other = mcp_start(&rig, TOOL, json!({"other":true}), MCP_WAIT);
        probe.next().await.succeed(json!({}));
        assert!(mcp_bound(other).await.unwrap().is_ok());
        rig.clock.advance(1);
    }
}

struct NeverSpawnMcp;

impl McpProcessSpawner for NeverSpawnMcp {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        panic!("the HTTPS fixture cannot launch a process")
    }
}

struct ExitingStdio {
    starts: AtomicUsize,
    reaped: Arc<AtomicUsize>,
    exited: Arc<AtomicBool>,
    first_cleanup: Mutex<Option<HeldReap>>,
    calls: watch::Sender<usize>,
}

impl ExitingStdio {
    fn hold_first_reap() -> (Arc<Self>, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, cleanup) = oneshot::channel();
        let (reap, release) = oneshot::channel();
        (
            Arc::new(Self {
                starts: AtomicUsize::new(0),
                reaped: Arc::new(AtomicUsize::new(0)),
                exited: Arc::new(AtomicBool::new(false)),
                first_cleanup: Mutex::new(Some(HeldReap { reached, release })),
                calls: watch::Sender::new(0),
            }),
            cleanup,
            reap,
        )
    }
}

struct HeldReap {
    reached: oneshot::Sender<()>,
    release: oneshot::Receiver<()>,
}

struct FixtureGroup {
    peer: JoinHandle<()>,
    exited: Option<Arc<AtomicBool>>,
    reaped: Arc<AtomicUsize>,
    hold: Option<HeldReap>,
}

impl McpProcessGroup for FixtureGroup {
    fn has_exited(&mut self) -> bool {
        self.exited
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::SeqCst))
    }

    fn kill_and_reap(mut self: Box<Self>) {
        self.peer.abort();
        let runtime = tokio::runtime::Handle::current();
        let _ = runtime.block_on(&mut self.peer);
        if let Some(hold) = self.hold.take() {
            let _ = hold.reached.send(());
            let _ =
                runtime.block_on(async { tokio::time::timeout(MCP_WAIT * 2, hold.release).await });
        }
        self.reaped.fetch_add(1, Ordering::SeqCst);
    }
}

impl McpProcessSpawner for ExitingStdio {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        let index = self.starts.fetch_add(1, Ordering::SeqCst);
        assert_eq!(
            self.reaped.load(Ordering::SeqCst),
            index,
            "replacement before reap"
        );
        let (peer_in, stdin) = std::io::pipe().unwrap();
        let (stdout, peer_out) = std::io::pipe().unwrap();
        let peer_in = Receiver::from_owned_fd(peer_in.into()).unwrap();
        let mut peer_out = Sender::from_owned_fd(peer_out.into()).unwrap();
        let calls = self.calls.clone();
        let peer = tokio::spawn(async move {
            let mut lines = BufReader::new(peer_in).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let request: Value = serde_json::from_str(&line).unwrap();
                let result = match request["method"].as_str() {
                    Some("initialize") => json!({
                        "protocolVersion":request["params"]["protocolVersion"],
                        "capabilities":{"tools":{}},
                        "serverInfo":{"name":"stdio-broker-fixture","version":"1"}
                    }),
                    Some("notifications/initialized") => continue,
                    Some("tools/call") => {
                        calls.send_modify(|n| *n += 1);
                        if request["params"]["arguments"]["hold"] == true {
                            std::future::pending::<()>().await;
                        }
                        json!({"content":[],"structuredContent":{"process":index}})
                    }
                    _ => panic!("unexpected fixture method"),
                };
                let reply = json!({"jsonrpc":"2.0","id":request["id"],"result":result});
                if peer_out
                    .write_all(format!("{reply}\n").as_bytes())
                    .await
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(McpProcess {
            stdin: stdin.into(),
            stdout: stdout.into(),
            group: Box::new(FixtureGroup {
                peer,
                exited: (index == 0).then(|| Arc::clone(&self.exited)),
                reaped: Arc::clone(&self.reaped),
                hold: self.first_cleanup.lock().unwrap().take(),
            }),
        })
    }
}

#[tokio::test]
async fn mcp_stdio_exit_retirement_waits_without_spending_a_shared_permit() {
    let (spawner, cleanup, reap) = ExitingStdio::hold_first_reap();
    let runner = Arc::new(ManagedMcpRunner::new(None, spawner.clone()));
    let rig = mcp_rig(
        &mcp_stdio(8_000, 0),
        runner.clone(),
        SourceLimits::default(),
    );
    let _release = Release(&rig);
    let args = json!({"same":"key"});
    let first = mcp_start(&rig, TOOL, args.clone(), MCP_WAIT);
    let initial = mcp_bound(first).await.unwrap().unwrap();
    assert_eq!(initial.value["structuredContent"]["process"], 0);
    let cli = hold_cli(&rig, 7).await;

    // The broker did not request retirement. The actual stdio owner detects
    // the exit, closes its queue and enters the fixture's held group reap.
    spawner.exited.store(true, Ordering::SeqCst);
    mcp_bound(cleanup).await.unwrap();
    assert_eq!(spawner.reaped.load(Ordering::SeqCst), 0);
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let expired = mcp_start(&rig, TOOL, args.clone(), Duration::from_millis(750));
    mcp_waiting(&mut waits, after).await;

    let eighth = cli_start(&rig, 7);
    cli_started(&rig, 8).await;
    rig.runner.finish(7, ok("unrelated eighth source"));
    assert!(mcp_bound(eighth).await.unwrap().result.is_ok());
    assert_eq!(
        mcp_bound(expired).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(spawner.starts.load(Ordering::SeqCst), 1);
    assert_eq!(spawner.reaped.load(Ordering::SeqCst), 0);

    let after = *waits.borrow_and_update();
    let later = mcp_start(&rig, TOOL, args, MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert!(!later.is_finished());
    assert_eq!(spawner.starts.load(Ordering::SeqCst), 1);
    reap.send(()).unwrap();
    let later = mcp_bound(later).await.unwrap().unwrap();
    assert_eq!(later.value["structuredContent"]["process"], 1);
    assert_eq!(later.outcome, TraceOutcome::Ok);
    assert_eq!(spawner.reaped.load(Ordering::SeqCst), 1);

    for (index, pending) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("original holder"));
        assert!(mcp_bound(pending).await.unwrap().result.is_ok());
    }
    runner.shutdown().await;
    assert_eq!(spawner.reaped.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn mcp_stdio_timeout_fences_old_cohort_before_reap() {
    let (spawner, cleanup, reap) = ExitingStdio::hold_first_reap();
    let runner = Arc::new(ManagedMcpRunner::new(None, spawner.clone()));
    let rig = mcp_rig(&mcp_stdio(950, 0), runner.clone(), SourceLimits::default());
    let mut calls = spawner.calls.subscribe();
    let active_key = json!({"hold":true});
    let active = mcp_start(&rig, TOOL, active_key.clone(), MCP_WAIT);
    mcp_bound(calls.wait_for(|n| *n == 1)).await.unwrap();
    let mut waits = rig.mcp.observe_mcp_waits();
    let after = *waits.borrow_and_update();
    let same_old = mcp_start(&rig, TOOL, active_key.clone(), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    let after = *waits.borrow_and_update();
    let old_key = json!({"old":"queue"});
    let old = mcp_start(&rig, OTHER_TOOL, old_key.clone(), MCP_WAIT);
    mcp_waiting(&mut waits, after).await;

    mcp_bound(cleanup).await.unwrap();
    let same_new = mcp_call(&rig.mcp, "/work", TOOL, active_key, MCP_WAIT);
    assert_eq!(
        mcp_bound(rig.mcp.call(same_new)).await.unwrap_err(),
        McpFailure::RateLimited,
        "a new same-key caller must see backoff during reap"
    );
    for waiter in [active, same_old, old] {
        assert_eq!(
            mcp_bound(waiter).await.unwrap().unwrap_err(),
            McpFailure::Timeout
        );
    }
    let after = *waits.borrow_and_update();
    // Even the identical key of an old different-key waiter joins no old cohort.
    let different_new = mcp_start(&rig, OTHER_TOOL, old_key, MCP_WAIT);
    mcp_waiting(&mut waits, after).await;
    assert!(!different_new.is_finished());
    assert_eq!(spawner.starts.load(Ordering::SeqCst), 1);
    reap.send(()).unwrap();
    let answer = mcp_bound(different_new).await.unwrap().unwrap();
    assert_eq!(answer.value["structuredContent"]["process"], 1);
    assert_eq!(answer.outcome, TraceOutcome::Ok);
    assert_eq!(
        *calls.borrow(),
        2,
        "one old write, one new write, no replay"
    );
    runner.shutdown().await;
}

#[tokio::test]
async fn mcp_committed_timeout_before_promotion_reaps_the_warm_group() {
    let (spawner, cleanup, reap) = ExitingStdio::hold_first_reap();
    let runner = Arc::new(ManagedMcpRunner::new(None, spawner.clone()));
    let rig = mcp_rig(&mcp_stdio(950, 0), runner.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let warm = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    assert_eq!(
        mcp_bound(warm).await.unwrap().unwrap().value["structuredContent"]["process"],
        0
    );
    let cli = hold_cli(&rig, 7).await;
    let (promoting, _held) = runner.hold_stdio_promotion();
    let active = mcp_start(&rig, TOOL, json!({"would":"write"}), MCP_WAIT);
    mcp_bound(promoting).await.unwrap();
    assert_eq!(
        mcp_bound(active).await.unwrap().unwrap_err(),
        McpFailure::Timeout
    );

    let contender = cli_start(&rig, 7);
    cli_waiting(&rig, 8).await;
    assert_eq!(
        rig.runner.starts(),
        7,
        "committed timeout released the permit before warm-group reap"
    );
    mcp_bound(cleanup).await.unwrap();
    assert_eq!(
        *spawner.calls.borrow(),
        1,
        "only the warm-up request was written"
    );
    assert_eq!(spawner.reaped.load(Ordering::SeqCst), 0);
    reap.send(()).unwrap();
    cli_started(&rig, 8).await;
    rig.runner.finish(7, ok("contender after reap"));
    assert!(mcp_bound(contender).await.unwrap().result.is_ok());

    let next = mcp_start(&rig, TOOL, json!({"fresh":true}), MCP_WAIT);
    assert_eq!(
        mcp_bound(next).await.unwrap().unwrap().value["structuredContent"]["process"],
        1
    );
    assert_eq!(*spawner.calls.borrow(), 2);
    for (index, pending) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("original holder"));
        assert!(mcp_bound(pending).await.unwrap().result.is_ok());
    }
    runner.shutdown().await;
}

#[tokio::test]
async fn mcp_result_heavy_mixed_cache_retains_only_charged_bytes() {
    let (mcp, mut probe) = HeldMcp::new();
    let rig = mcp_rig(
        &mcp_stdio(8_000, 10_000),
        mcp,
        SourceLimits {
            cache_bytes: 95_000,
            ..SourceLimits::default()
        },
    );
    let cli = run_one(&rig, call("plain", None, 5_000), ok(&"c".repeat(15_000)));
    assert_eq!(outcome_of(&cli), "ok");
    let dense = json!({"dense":vec![0; 32_768]});
    let first = mcp_start(&rig, TOOL, json!({"key":1}), MCP_WAIT);
    probe.next().await.succeed(dense.clone());
    let first = mcp_bound(first).await.unwrap().unwrap();
    let decoded = Arc::downgrade(&first.value);
    drop(first);
    assert!(
        decoded.upgrade().is_none(),
        "the cache must not retain a decoded result at its compact charge"
    );
    assert_eq!(
        outcome_of(&rig.broker.run(call("plain", None, 0))),
        "cached"
    );
    let cached = rig
        .mcp
        .call(mcp_call(
            &rig.mcp,
            "/work",
            TOOL,
            json!({"key":1}),
            Duration::ZERO,
        ))
        .await
        .unwrap();
    assert_eq!(cached.outcome, TraceOutcome::Cached);
    assert_eq!(cached.value.as_ref(), &dense);
    assert_eq!(cached.fetched_unix_ms, WALL_START);

    let second = mcp_start(&rig, TOOL, json!({"key":2}), MCP_WAIT);
    probe.next().await.succeed(dense);
    assert!(mcp_bound(second).await.unwrap().is_ok());
    assert_eq!(
        error_of(&rig.broker.run(call("plain", None, 0))).code,
        CliErrorCode::SourceTimeout
    );
    assert_eq!(
        rig.mcp
            .call(mcp_call(
                &rig.mcp,
                "/work",
                TOOL,
                json!({"key":1}),
                Duration::ZERO
            ))
            .await
            .unwrap_err(),
        McpFailure::Timeout
    );
    assert_eq!(
        rig.mcp
            .call(mcp_call(
                &rig.mcp,
                "/work",
                TOOL,
                json!({"key":2}),
                Duration::ZERO
            ))
            .await
            .unwrap()
            .outcome,
        TraceOutcome::Cached
    );
}

#[tokio::test]
async fn mcp_cancelled_https_startup_holds_shared_permit_until_worker_join() {
    const NAME: &str = "mcp_cancelled_https_startup_holds_shared_permit_until_worker_join";
    const ENV: &str = "COMBINE_TEST_BROKER_BEARER";
    const BEARER: &str = "combine-broker-fixture";
    if std::env::var(ENV).as_deref() != Ok(BEARER) {
        let output = tokio::task::spawn_blocking(|| {
            std::process::Command::new(std::env::current_exe().unwrap())
                .args(["--exact", NAME])
                .env(ENV, BEARER)
                .output()
                .unwrap()
        })
        .await
        .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(
            output.status.success() && stdout.contains("1 passed"),
            "{NAME} subprocess failed: {stdout}\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
        return;
    }

    let (_release_init, held) = watch::channel(false);
    let server = mcp_https::HttpsServer::start(move |request| {
        let held = held.clone();
        async move {
            let mut response = request.initialize_session();
            response.hold = Some(held);
            response
        }
    })
    .await;
    let mut fixture = HttpsFixture::new(&server.uri, mcp_https::CA_PEM).unwrap();
    let mut close = fixture.observe_close();
    let runner =
        Arc::new(ManagedMcpRunner::new(None, Arc::new(NeverSpawnMcp)).with_https_fixture(fixture));
    let definition = json!({"label":"remote","transport":"http","url":server.uri,"bearer_env":ENV});
    let rig = mcp_rig(&definition, runner.clone(), SourceLimits::default());
    let _release = Release(&rig);
    let cli = hold_cli(&rig, 7).await;

    let call = mcp_start(&rig, TOOL, json!({}), MCP_WAIT);
    server
        .wait_for(|requests| {
            requests
                .iter()
                .any(|r| r.rpc_method() == Some("initialize"))
        })
        .await;
    assert!(
        server.requests()[0]
            .headers
            .get("authorization")
            .is_some_and(|header| { header.strip_prefix("Bearer ") == Some(BEARER) }),
        "fixture did not receive its approved credential"
    );
    call.abort();
    assert!(mcp_bound(call).await.unwrap_err().is_cancelled());
    mcp_bound(close.before.reached.wait_for(|reached| *reached))
        .await
        .unwrap();
    assert!(!*close.joined.reached.borrow());
    assert!(!*close.done.borrow());

    let ninth = cli_start(&rig, 7);
    cli_waiting(&rig, 8).await;
    assert_eq!(
        rig.runner.starts(),
        7,
        "permit freed before the actual worker closed"
    );

    close.before.release();
    mcp_bound(close.joined.reached.wait_for(|reached| *reached))
        .await
        .unwrap();
    assert!(!*close.done.borrow());
    // This contender reaches admission after the actual worker join, while
    // execute still owns the cleanup. It must see the same exhausted pool.
    let tenth = cli_start(&rig, 8);
    cli_waiting(&rig, 9).await;
    assert_eq!(
        rig.runner.starts(),
        7,
        "permit freed before execute returned"
    );

    close.joined.release();
    cli_started(&rig, 8).await;
    assert!(*close.done.borrow());
    assert_eq!(rig.runner.starts(), 8);
    rig.runner.finish(7, ok("free the next contender"));
    cli_started(&rig, 9).await;
    rig.runner.finish(8, ok("contender completed"));
    assert!(mcp_bound(ninth).await.unwrap().result.is_ok());
    assert!(mcp_bound(tenth).await.unwrap().result.is_ok());
    for (index, call) in cli.into_iter().enumerate() {
        rig.runner.finish(index, ok("original permit holder"));
        assert!(mcp_bound(call).await.unwrap().result.is_ok());
    }
    runner.shutdown().await;
    let requests = server.requests();
    assert!(!requests.iter().any(|r| r.method == "DELETE"));
    assert_eq!(requests.len(), 1, "unexpected dispatch after cancellation");
}

#![cfg(feature = "test-support")]
//! The CLI source broker: approval, args, the permit pool, the cache, in-flight dedup,
//! freshness and backoff. Deadlines run on a fake clock and `recheck`; nothing sleeps.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combined::adapters::fs::settings::FsSettingsWatch;
use combined::core::{
    SourceBroker, SourceLimits, SourceParts, BACKOFF_FIRST_MS, BACKOFF_FORGET_MS, BACKOFF_MAX_MS,
    SOURCE_BACKOFF_MAX_KEYS, SOURCE_CACHE_ENTRY_OVERHEAD_BYTES, SOURCE_CACHE_MAX_BYTES,
    SOURCE_CACHE_MAX_ENTRIES, SOURCE_PERMITS,
};
use combined::model::{EntryState, SpaceId};
use combined::ports::{
    CliAnswer, CliCall, CliError, CliErrorCode, CliSources, CliValue, CommandEnd, CommandFailure,
    DirRefusal, Monotonic, ProjectDirs, SettingsSnapshot, SettingsState, SettingsWatch,
    StreamRefusal, StreamSpec, NOT_APPROVED,
};
use combined::testing::{
    approve_all, wait_until, FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedSettings,
    ShortTempDir,
};
use serde_json::{json, Value};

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
}

struct Rig {
    broker: SourceBroker,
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
        advance_ms: 1000,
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
        let ninth = scope.spawn(|| rig.broker.run(call("gen", Some("{\"n\":50}"), 100)));
        assert!(rig.broker.wait_for_waiting(SOURCE_PERMITS + 1));
        // The ninth's read of the settings after its wake takes 1,000 ms of a 100 ms budget.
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
            "gen: no source permit came free within the call's 100 ms; 8 commands were running",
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

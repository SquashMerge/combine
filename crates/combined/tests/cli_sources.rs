#![cfg(feature = "test-support")]
//! `ctx.cli.run` end to end: a loader run over a real MCP channel, the real source broker and,
//! except for the pool test, the real runner. The scripts are written at test time. Nothing
//! asserts wall-clock time.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::thread;

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::CliRunner;
use combined::core::{SourceBroker, SourceParts, SOURCE_PERMITS};
use combined::ports::{CliCall, CliSources, CommandEnd, SettingsWatch, SourceRunner, NOT_APPROVED};
use combined::testing::{
    approve_all, FakeSourceRunner, FakeWallClock, FixedSettings, ShortTempDir,
};
use combined::wiring::clock::MonotonicClock;
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{PanelRig, PanelServerConfig, START_WALL_MS};
use serde_json::{json, Value};

/// The broker's wall clock: 5 s before the server's, so a fetch is older than the run's finish.
const FETCH_WALL_MS: u64 = START_WALL_MS - 5_000;

fn write_script(dir: &ShortTempDir, name: &str, body: &str) -> String {
    let path = dir.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
    path.to_str().expect("a UTF-8 path").to_owned()
}

fn broker(settings: &str, runner: Arc<dyn SourceRunner>) -> Arc<dyn CliSources> {
    let settings: Arc<dyn SettingsWatch> = Arc::new(FixedSettings::loaded(settings));
    Arc::new(SourceBroker::new(SourceParts {
        settings,
        runner,
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(FETCH_WALL_MS)),
    }))
}

fn rig_and_wire(sources: Arc<dyn CliSources>) -> (PanelRig, McpWire) {
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        sources: Some(sources),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    wire.wait_loaded();
    (rig, wire)
}

/// A log loader whose one record's text is what `body` computes; `body` may await `ctx.cli`.
fn log_loader(body: &str) -> Value {
    let source = format!(
        r#"import {{ ok }} from "@combine/loader";
export default async function load(ctx) {{
  {body}
  return ok("combine/log@1", [{{ at: "2023-11-14T22:00:00Z", text }}]);
}}"#
    );
    json!({"source": source, "type": "combine/log@1"})
}

fn record_text(body: &Value) -> &str {
    body["records"][0]["text"].as_str().expect("a record text")
}

#[test]
fn ctx_cli_run_runs_an_approved_command_in_the_space_and_traces_it() {
    let scripts = ShortTempDir::new();
    let json_script = write_script(&scripts, "json.sh", r#"printf '{"n":%s}' "$1""#);
    let pwd_script = write_script(&scripts, "pwd.sh", "/bin/pwd -P");
    let settings = approve_all(
        &json!({"version": 1, "cli": [
            {"label": "fixture-json", "program": json_script, "args": ["{n}"], "output": "json",
             "slots": {"n": {"type": "integer", "min": 0, "max": 100}}},
            {"label": "fixture-pwd", "program": pwd_script},
        ]})
        .to_string(),
    );
    let (rig, mut wire) = rig_and_wire(broker(&settings, Arc::new(CliRunner::new(None))));

    let run = wire.tool(
        "run_loader",
        log_loader(
            r#"const a = await ctx.cli.run("fixture-json", { n: 7 });
  const b = await ctx.cli.run("fixture-json", { n: 7 });
  const text = JSON.stringify(a) + JSON.stringify(b);"#,
        ),
    );
    assert!(!run.is_error, "{:?}", run.body);
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(record_text(&run.body), r#"{"n":7}{"n":7}"#);
    assert_eq!(
        run.body["trace"],
        json!({"entries": [
            {"kind": "cli", "label": "fixture-json", "outcome": "ok"},
            {"kind": "cli", "label": "fixture-json", "outcome": "cached"},
        ], "dropped": 0})
    );
    assert_eq!(run.body["as_of"], "2023-11-14T22:13:15.000Z");

    let run = wire.tool(
        "run_loader",
        log_loader(r#"const text = (await ctx.cli.run("fixture-pwd")).text.trim();"#),
    );
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    let folder = fs::canonicalize(&rig.space.0).expect("the space folder exists");
    assert_eq!(record_text(&run.body), folder.display().to_string());
}

#[test]
fn an_unapproved_or_unknown_label_is_not_approved_and_names_nothing() {
    let scripts = ShortTempDir::new();
    let marker = scripts.path().join("ran");
    let json_script = write_script(&scripts, "json.sh", "printf '{}'");
    let pending_script = write_script(
        &scripts,
        "pending.sh",
        &format!("echo ran > {}", marker.display()),
    );
    let mut settings: Value = serde_json::from_str(&approve_all(
        &json!({"version": 1, "cli": [
            {"label": "fixture-json", "program": json_script, "output": "json"},
        ]})
        .to_string(),
    ))
    .expect("settings JSON");
    settings["cli"]
        .as_array_mut()
        .expect("cli")
        .push(json!({"label": "pending-one", "program": pending_script}));
    let (_rig, mut wire) = rig_and_wire(broker(
        &settings.to_string(),
        Arc::new(CliRunner::new(None)),
    ));

    let caught = wire.tool(
        "run_loader",
        log_loader(
            r#"const seen = [];
  for (const label of ["pending-one", "unknown-one"]) {
    try { await ctx.cli.run(label); } catch (e) { seen.push([e.code, e.message]); }
  }
  const text = JSON.stringify(seen);"#,
        ),
    );
    assert_eq!(caught.body["outcome"], "ok", "{:?}", caught.body);
    let row = json!(["not_approved", NOT_APPROVED]);
    assert_eq!(record_text(&caught.body), json!([row, row]).to_string());
    let denied = json!({"kind": "cli", "label": "not approved", "outcome": "denied"});
    assert_eq!(
        caught.body["trace"],
        json!({"entries": [denied, denied], "dropped": 0})
    );

    let uncaught = wire.tool(
        "run_loader",
        log_loader(r#"const text = (await ctx.cli.run("pending-one")).text;"#),
    );
    assert_eq!(uncaught.body["outcome"], "failed", "{:?}", uncaught.body);
    assert_eq!(uncaught.body["error"]["code"], "not_approved");
    for body in [&caught.body, &uncaught.body] {
        let text = body.to_string();
        assert!(
            !text.contains("pending-one") && !text.contains("unknown-one"),
            "{text}"
        );
    }
    assert!(!marker.exists(), "an unapproved command ran");
}

#[test]
fn a_failing_cli_reaches_the_loader_as_a_summary_only() {
    let scripts = ShortTempDir::new();
    let fail = write_script(
        &scripts,
        "fail.sh",
        "echo SECRET-155-OUT\necho SECRET-155-ERR >&2\nexit 1",
    );
    let settings = approve_all(
        &json!({"version": 1, "cli": [{"label": "fixture-fail", "program": fail}]}).to_string(),
    );
    let (_rig, mut wire) = rig_and_wire(broker(&settings, Arc::new(CliRunner::new(None))));

    let run = wire.tool(
        "run_loader",
        log_loader(
            r#"let text = "returned";
  try { await ctx.cli.run("fixture-fail"); } catch (e) { text = e.code + " " + e.message; }"#,
        ),
    );
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);
    assert_eq!(
        record_text(&run.body),
        "source_failed fixture-fail: the command exited with status 1"
    );
    assert_eq!(
        run.body["trace"],
        json!({"entries": [{"kind": "cli", "label": "fixture-fail", "outcome": "failed"}], "dropped": 0})
    );
    assert!(!run.body.to_string().contains("SECRET-155"), "{}", run.body);
}

#[test]
fn a_loader_waits_on_the_source_pool_not_the_engine() {
    let settings = approve_all(
        &json!({"version": 1, "cli": [
            {"label": "hold", "program": "/usr/bin/hold", "args": ["{n}"],
             "slots": {"n": {"type": "integer", "min": 0, "max": 100}}},
            {"label": "gen", "program": "/usr/bin/gen", "args": ["{n}"], "timeout_ms": 300,
             "slots": {"n": {"type": "integer", "min": 0, "max": 100}}},
        ]})
        .to_string(),
    );
    let runner = Arc::new(FakeSourceRunner::new());
    let sources = broker(&settings, runner.clone());
    let (rig, mut wire) = rig_and_wire(Arc::clone(&sources));

    let (code, starts) = thread::scope(|scope| {
        let holders: Vec<_> = (0..SOURCE_PERMITS)
            .map(|n| {
                let sources = Arc::clone(&sources);
                let space = rig.space.clone();
                scope.spawn(move || {
                    sources.run(CliCall {
                        space: Some(space),
                        label: "hold".to_owned(),
                        args: Some(format!(r#"{{"n":{n}}}"#)),
                        budget_ms: 60_000,
                    })
                })
            })
            .collect();
        assert!(runner.wait_for_starts(SOURCE_PERMITS));
        let run = wire.tool(
            "run_loader",
            log_loader(
                r#"let text = "returned";
  try { await ctx.cli.run("gen", { n: 50 }); } catch (e) { text = e.code; }"#,
            ),
        );
        let starts = runner.starts();
        for n in 0..SOURCE_PERMITS {
            runner.finish(
                n,
                CommandEnd::Exited {
                    stdout: b"ok".to_vec(),
                },
            );
        }
        for holder in holders {
            holder.join().expect("a holder ends");
        }
        (run, starts)
    });
    assert_eq!(code.body["outcome"], "ok", "{:?}", code.body);
    assert_eq!(record_text(&code.body), "source_timeout");
    assert_eq!(starts, SOURCE_PERMITS);
}

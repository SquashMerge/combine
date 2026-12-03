//! CLI sources end to end (M3-L2): the real `combine mcp` shim, an in-process daemon whose broker
//! reads a real settings.json through the real watcher and spawns real fixture scripts, and the
//! real `combine approvals` binary on the same file. Covers what no single slice proves: the
//! allowlist, approval state, runner, cache, trace and `list_sources` wired together.

mod shim_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use combine_cli::approvals::{run, ApprovalsAction, Confirm, ConfirmError};
use combined::model::parse_host_settings;
use combined::rpc::ServeOptions;
use combined::testing::{approve_all, FakeWallClock};
use serde_json::{json, Value};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const LOG: &str = "combine/log@1";
const OUTPUT: &str = "OUTPUT-155-TEXT";
const ENV_VALUE: &str = "ENV-VALUE-155-SECRET";
const WAIT: Duration = Duration::from_secs(20);

/// The scratch config dir of the test, beside the daemon's `daemon.json`.
struct Config {
    _scratch: combined::testing::ShortTempDir,
    dir: PathBuf,
    approved_runs: PathBuf,
    pending_runs: PathBuf,
}

fn script(dir: &Path, name: &str, body: &str) -> String {
    let path = dir.join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).unwrap();
    path.to_str().unwrap().to_owned()
}

/// Writes the scripts and a settings.json with `ok-source` approved and `pending-source` not.
fn write_config(scratch: combined::testing::ShortTempDir) -> Config {
    let dir = scratch.path().join("cfg");
    fs::create_dir_all(&dir).unwrap();
    let approved_runs = dir.join("approved.runs");
    let pending_runs = dir.join("pending.runs");
    let approved = script(
        &dir,
        "approved.sh",
        &format!("echo run >> {}\necho {OUTPUT}", approved_runs.display()),
    );
    let pending = script(
        &dir,
        "pending.sh",
        &format!("echo run >> {}\necho never", pending_runs.display()),
    );
    let all = approve_all(
        &json!({"version": 1, "cli": [
            {"label": "ok-source", "program": approved, "env": {"FIXTURE_TOKEN": ENV_VALUE},
             "ttl_ms": 600_000},
            {"label": "pending-source", "program": pending, "ttl_ms": 600_000},
        ]})
        .to_string(),
    );
    let mut settings: Value = serde_json::from_str(&all).unwrap();
    settings["approvals"]
        .as_object_mut()
        .unwrap()
        .remove("pending-source");
    fs::write(dir.join("settings.json"), settings.to_string()).unwrap();
    Config {
        _scratch: scratch,
        dir,
        approved_runs,
        pending_runs,
    }
}

fn runs(path: &Path) -> usize {
    fs::read_to_string(path).map_or(0, |text| text.lines().count())
}

/// A server whose broker watches `<config>/settings.json` and runs real commands.
fn start() -> (PanelServer, Config, Shim) {
    let scratch = combined::testing::ShortTempDir::new();
    let config = write_config(scratch);
    let settings = config.dir.join("settings.json");
    let sources = combined::wiring::sources::build(
        Some(settings),
        None,
        std::sync::Arc::new(FakeWallClock::new(1_700_000_000_000)),
    )
    .sources;
    let server = PanelServer::start(PanelServerConfig {
        options: ServeOptions {
            mcp_wait: Duration::from_millis(200),
            mcp_poll: Duration::from_millis(10),
            ..ServeOptions::default()
        },
        diagram: TestDiagramCheck::Fake,
        sources: Some(sources),
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut shim = Shim::spawn(&server, ShimEnv::new(&server));
    shim.wait_loaded();
    (server, config, shim)
}

fn run_loader(shim: &mut Shim, source: &str) -> Value {
    let reply = shim.call_tool("run_loader", json!({"source": source, "type": LOG}));
    assert!(!reply.is_error, "{:?}", reply.body);
    reply.body
}

fn call_label(label: &str) -> String {
    format!(
        r#"import {{ ok }} from "@combine/loader";
export default async function load(ctx) {{
  const a = await ctx.cli.run("{label}");
  return ok("{LOG}", [{{ at: "2023-11-14T22:00:00Z", text: String(a.text).trim() }}]);
}}"#
    )
}

fn call_twice(label: &str) -> String {
    format!(
        r#"import {{ ok }} from "@combine/loader";
export default async function load(ctx) {{
  const a = await ctx.cli.run("{label}");
  const b = await ctx.cli.run("{label}");
  return ok("{LOG}", [{{ at: "2023-11-14T22:00:00Z", text: String(a.text).trim() + "|" + String(b.text).trim() }}]);
}}"#
    )
}

/// Runs `source` until it succeeds, for a change the watcher has to pick up.
fn run_until_ok(shim: &mut Shim, source: &str) -> Value {
    let deadline = Instant::now() + WAIT;
    loop {
        let body = run_loader(shim, source);
        if body["outcome"] == "ok" {
            return body;
        }
        assert!(Instant::now() < deadline, "never ran: {body}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn run_until_not_approved(shim: &mut Shim, source: &str) {
    let deadline = Instant::now() + WAIT;
    loop {
        let body = run_loader(shim, source);
        if body["outcome"] == "failed" && body["error"]["code"] == "not_approved" {
            return;
        }
        assert!(Instant::now() < deadline, "still runs: {body}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

fn combine(config: &Path, args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_combine"))
        .env_clear()
        .env("HOME", config)
        .args(args)
        .arg("--config")
        .arg(config.join("daemon.json"))
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

// AC1, AC6, AC8, AC16: an approved source runs through the real runner, a repeat is cached.
#[test]
fn an_approved_source_runs_once_and_its_second_call_is_cached() {
    let (_server, config, mut shim) = start();
    let body = run_loader(&mut shim, &call_twice("ok-source"));
    assert_eq!(body["outcome"], "ok", "{body}");
    assert_eq!(body["records"][0]["text"], format!("{OUTPUT}|{OUTPUT}"));
    assert_eq!(
        runs(&config.approved_runs),
        1,
        "the command ran more than once"
    );
    assert_eq!(
        body["trace"],
        json!({"entries": [
            {"kind": "cli", "label": "ok-source", "outcome": "ok"},
            {"kind": "cli", "label": "ok-source", "outcome": "cached"},
        ], "dropped": 0})
    );
    // A later run in a new loader is served from the same cache.
    let again = run_loader(&mut shim, &call_label("ok-source"));
    assert_eq!(again["outcome"], "ok", "{again}");
    assert_eq!(runs(&config.approved_runs), 1);
}

// AC5, AC6, AC14 (per-entry approval): unapproved and unknown labels refuse alike; no script runs.
#[test]
fn an_unapproved_and_an_unknown_label_are_refused_alike_and_nothing_runs() {
    let (_server, config, mut shim) = start();
    let pending = run_loader(&mut shim, &call_label("pending-source"));
    let unknown = run_loader(&mut shim, &call_label("no-such-source"));
    for body in [&pending, &unknown] {
        assert_eq!(body["outcome"], "failed", "{body}");
        assert_eq!(body["error"]["code"], "not_approved", "{body}");
        assert!(!body.to_string().contains("never"), "{body}");
    }
    assert_eq!(
        pending["error"], unknown["error"],
        "an unapproved and an unknown label must not be told apart"
    );
    assert_eq!(pending["trace"], unknown["trace"]);
    assert_eq!(runs(&config.pending_runs), 0, "the unapproved script ran");
}

// AC15: list_sources shows both entries with env names only, and never output or env values.
#[test]
fn list_sources_shows_both_entries_with_env_names_and_no_values_or_output() {
    let (_server, _config, mut shim) = start();
    let ran = run_loader(&mut shim, &call_label("ok-source"));
    assert_eq!(ran["outcome"], "ok", "{ran}");
    let listed = shim.call_tool("list_sources", json!({}));
    assert!(!listed.is_error, "{:?}", listed.body);
    let sources = listed.body["sources"].as_array().unwrap();
    let find = |label: &str| sources.iter().find(|s| s["label"] == label).unwrap();
    assert_eq!(find("ok-source")["state"], "approved");
    assert_eq!(find("ok-source")["env"], json!(["FIXTURE_TOKEN"]));
    assert_eq!(find("ok-source")["cache"]["fresh"], 1);
    assert_eq!(find("pending-source")["state"], "pending");
    assert_eq!(sources.len(), 2);
    let text = listed.body.to_string();
    assert!(!text.contains(ENV_VALUE), "{text}");
    assert!(!text.contains(OUTPUT), "{text}");
}

struct Yes;

impl Confirm for Yes {
    fn confirm(&mut self, _shown: &str) -> Result<bool, ConfirmError> {
        Ok(true)
    }
}

// AC14, AC8: the real binary refuses to approve without a terminal and lists the state; an
// approval written to settings.json is picked up by the daemon's watcher; revoke takes it away.
#[test]
fn the_approvals_cli_and_the_daemon_watcher_agree_on_what_may_run() {
    let (_server, config, mut shim) = start();
    let settings = config.dir.join("settings.json");

    let listed = combine(&config.dir, &["approvals", "list"]);
    assert_eq!(listed.status.code(), Some(0));
    let out = String::from_utf8(listed.stdout).unwrap();
    assert!(out.contains("ok-source: approved"), "{out}");
    assert!(out.contains("pending-source: pending"), "{out}");

    let before = fs::read_to_string(&settings).unwrap();
    let refused = combine(&config.dir, &["approvals", "approve", "pending-source"]);
    assert_eq!(refused.status.code(), Some(2), "{refused:?}");
    assert_eq!(fs::read_to_string(&settings).unwrap(), before);
    let still = run_loader(&mut shim, &call_label("pending-source"));
    assert_eq!(still["error"]["code"], "not_approved", "{still}");
    assert_eq!(runs(&config.pending_runs), 0);

    // The user approves in their own shell (a scripted yes stands in for the terminal).
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(
        &ApprovalsAction::Approve("pending-source".to_string()),
        &settings,
        &mut Yes,
        &mut out,
        &mut err,
    );
    assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
    let parsed = parse_host_settings(&fs::read_to_string(&settings).unwrap()).unwrap();
    assert_eq!(parsed.approvals().len(), 2);
    let body = run_until_ok(&mut shim, &call_label("pending-source"));
    assert_eq!(body["records"][0]["text"], "never");
    assert_eq!(runs(&config.pending_runs), 1);

    // Revoking through the real binary puts it back to refused.
    let revoked = combine(&config.dir, &["approvals", "revoke", "pending-source"]);
    assert_eq!(revoked.status.code(), Some(0), "{revoked:?}");
    run_until_not_approved(&mut shim, &call_label("pending-source"));
    assert_eq!(runs(&config.pending_runs), 1, "a revoked source ran again");
}

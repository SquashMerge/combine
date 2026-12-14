#![cfg(feature = "test-support")]
//! `list_sources` over a scripted panel API and a recording audit, and over a real MCP channel
//! with the real source broker: the description, the reply's fields and order, the settings state
//! and error, the 768 KiB cap, the audit line and that no env value or output ever shows.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::fs::settings::FsSettingsWatch;
use combined::adapters::sources::CliRunner;
use combined::core::{
    CallerMatch, ClientRender, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView,
    ResolvedCaller, SourceBroker, SourceParts,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{
    parse_host_settings, ArgWord, EntryState, OutputFormat, SettingsError, SettingsErrorKind, Slot,
    SourceMode, SpaceId,
};
use combined::ports::{
    CacheState, CatalogEntry, CliSources, SettingsState, SettingsWatch, SourceCatalog,
};
use combined::testing::{
    approve_all, FakeSourceRunner, FakeWallClock, FixedSettings, ShortTempDir,
};
use combined::wiring::clock::MonotonicClock;
use mcp_era::{assert_era, params_in, Era};
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{PanelRig, PanelServerConfig, START_WALL_MS};
use serde_json::{json, Value};

const REPLY_MAX: usize = 786_432;

/// A panel API whose only working call is `list_sources`, answering a catalog a test sets.
struct ListSourcesApi {
    catalog: Mutex<SourceCatalog>,
}

impl ListSourcesApi {
    fn listing(catalog: SourceCatalog) -> ListSourcesApi {
        ListSourcesApi {
            catalog: Mutex::new(catalog),
        }
    }
}

impl PanelApi for ListSourcesApi {
    fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list_sources(&self) -> SourceCatalog {
        self.catalog.lock().unwrap().clone()
    }
}

/// A panel API with no sources: it keeps the trait's default `list_sources`.
struct Bare;

impl PanelApi for Bare {
    fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl McpAudit for Recorder {
    fn record(&self, line: &str) {
        self.0.lock().unwrap().push(line.to_owned());
    }
}

impl Recorder {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn server() -> (McpServer, Arc<Recorder>) {
    let audit = Arc::new(Recorder::default());
    let caller = ResolvedCaller {
        space: SpaceId("/work".to_owned()),
        slot: None,
        by: CallerMatch::Terminal,
        terminal: None,
    };
    let options = McpOptions {
        wait: Duration::from_millis(100),
        poll: Duration::from_millis(10),
    };
    (McpServer::new(caller, options, audit.clone()), audit)
}

fn request(method: &str, params: &str, era: Era) -> String {
    let params = params_in(era, params);
    format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#)
}

fn call_message(arguments: &str, era: Era) -> String {
    request(
        "tools/call",
        &format!(r#"{{"name":"list_sources","arguments":{arguments}}}"#),
        era,
    )
}

/// The whole reply of a `list_sources` call.
fn raw_call(server: &McpServer, api: &dyn PanelApi, arguments: &str, era: Era) -> String {
    let closed = AtomicBool::new(false);
    server
        .handle(&call_message(arguments, era), api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned()
}

/// The result text of a `list_sources` call, as the reply carried it, and its `isError` flag.
fn call_text(server: &McpServer, api: &dyn PanelApi, arguments: &str, era: Era) -> (String, bool) {
    let reply: Value = serde_json::from_str(&raw_call(server, api, arguments, era)).unwrap();
    assert_era(era, &reply);
    let result = &reply["result"];
    (
        result["content"][0]["text"].as_str().unwrap().to_owned(),
        result["isError"].as_bool().unwrap(),
    )
}

fn entry(label: &str) -> CatalogEntry {
    CatalogEntry {
        label: label.to_owned(),
        state: EntryState::Approved,
        program: format!("/usr/bin/{label}"),
        args: Vec::new(),
        slots: Vec::new(),
        env_names: Vec::new(),
        mode: SourceMode::Run,
        output: OutputFormat::Text,
        timeout_ms: 8_000,
        ttl_ms: 10_000,
        cache: CacheState::default(),
    }
}

fn catalog(sources: Vec<CatalogEntry>) -> SourceCatalog {
    SourceCatalog {
        settings: SettingsState::Loaded,
        sources,
        mcp_sources: Vec::new(),
    }
}

/// The byte positions of `fields`, each quoted and followed by a colon, within `text`.
fn positions(text: &str, fields: &[&str]) -> Vec<usize> {
    fields
        .iter()
        .map(|field| {
            text.find(&format!("\"{field}\":"))
                .unwrap_or_else(|| panic!("no {field} in {text}"))
        })
        .collect()
}

fn list_sources_is_described(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(&request("tools/list", "{}", era), &Bare, &closed)
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let tool = tools.iter().find(|t| t["name"] == "list_sources").unwrap();
    let description = tool["description"].as_str().unwrap();
    for needle in [
        "settings.json",
        "pending",
        "changed",
        "never their values",
        "combine approvals approve",
        "Nothing here shows a command's output",
        "768 KiB",
        "truncated",
        "ctx.cli.stream(label, args)",
        "mode (run:",
        "null for a stream source",
        "Stored MCP servers follow in settings order",
        "effective approved tool names",
        "ctx.mcp.call(server, tool, args) if it declares the exact server/tool",
        "Listing sources does not contact any server.",
        "No discovery proposals",
    ] {
        assert!(description.contains(needle), "{needle}");
    }
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["properties"], json!({}));
    let run_loader = tools.iter().find(|t| t["name"] == "run_loader").unwrap();
    let run_loader = run_loader["description"].as_str().unwrap();
    for needle in [
        "ctx.cli.run(label, args)",
        "ctx.mcp.call(server, tool, args)",
        "It always answers not_approved in run_loader, even with plugin attribution, and in onLines.",
        "not_approved",
        "SourceError",
        "list_sources",
        "oldest fetch time",
    ] {
        assert!(run_loader.contains(needle), "{needle}");
    }
}

both_eras!(list_sources_is_described);

fn the_reply_lists_each_source_in_order_with_env_names_only(era: Era) {
    let mut full = entry("gh-issues");
    full.state = EntryState::Changed;
    full.args = vec![
        ArgWord::Literal("issue".to_owned()),
        ArgWord::Slot("repo".to_owned()),
        ArgWord::Slot("limit".to_owned()),
    ];
    full.slots = vec![
        ("limit".to_owned(), Slot::Integer { min: 1, max: 50 }),
        (
            "repo".to_owned(),
            Slot::OneOf(vec!["a/b".to_owned(), "c/d".to_owned()]),
        ),
    ];
    full.env_names = vec!["GH_HOST".to_owned(), "GH_TOKEN".to_owned()];
    full.output = OutputFormat::Json;
    full.timeout_ms = 5_000;
    full.ttl_ms = 60_000;
    full.cache = CacheState {
        fresh: 2,
        fetching: 1,
        backing_off: 1,
        retry_in_ms: Some(4_000),
    };
    let mut pending = entry("plain");
    pending.state = EntryState::Pending;
    let mut stream = entry("tail-log");
    stream.mode = SourceMode::Stream;
    let api = ListSourcesApi::listing(catalog(vec![full, pending, stream]));
    let (server, _) = server();

    let (text, is_error) = call_text(&server, &api, "{}", era);
    assert!(!is_error, "{text}");
    assert!(!text.contains("SECRET-155-ENV"), "{text}");
    let reply: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        reply,
        json!({
            "settings": {"state": "loaded", "error": null},
            "sources": [
                {
                    "label": "gh-issues", "kind": "cli", "state": "changed",
                    "program": "/usr/bin/gh-issues",
                    "args": ["issue", "{repo}", "{limit}"],
                    "slots": {
                        "limit": {"type": "integer", "min": 1, "max": 50},
                        "repo": {"type": "one_of", "values": ["a/b", "c/d"]},
                    },
                    "env": ["GH_HOST", "GH_TOKEN"], "mode": "run",
                    "output": "json", "timeout_ms": 5_000, "ttl_ms": 60_000,
                    "cache": {"fresh": 2, "fetching": 1, "backing_off": 1, "retry_in_ms": 4_000},
                },
                {
                    "label": "plain", "kind": "cli", "state": "pending",
                    "program": "/usr/bin/plain", "args": [], "slots": {}, "env": [],
                    "mode": "run", "output": "text", "timeout_ms": 8_000, "ttl_ms": 10_000,
                    "cache": {"fresh": 0, "fetching": 0, "backing_off": 0, "retry_in_ms": null},
                },
                {
                    "label": "tail-log", "kind": "cli", "state": "approved",
                    "program": "/usr/bin/tail-log", "args": [], "slots": {}, "env": [],
                    "mode": "stream", "output": null, "timeout_ms": null, "ttl_ms": null,
                    "cache": {"fresh": 0, "fetching": 0, "backing_off": 0, "retry_in_ms": null},
                },
            ],
            "truncated": false,
        })
    );
    let first = &text
        [text.find(r#"{"label":"gh-issues""#).unwrap()..text.find(r#"{"label":"plain""#).unwrap()];
    assert!(
        positions(
            first,
            &[
                "label",
                "kind",
                "state",
                "program",
                "args",
                "slots",
                "env",
                "mode",
                "output",
                "timeout_ms",
                "ttl_ms",
                "cache",
                "fresh",
                "fetching",
                "backing_off",
                "retry_in_ms"
            ]
        )
        .windows(2)
        .all(|pair| pair[0] < pair[1]),
        "{first}"
    );
    assert!(
        positions(
            &text,
            &["settings", "state", "error", "sources", "truncated"]
        )
        .windows(2)
        .all(|pair| pair[0] < pair[1]),
        "{text}"
    );
}

both_eras!(the_reply_lists_each_source_in_order_with_env_names_only);

fn settings_state_and_error_are_reported(era: Era) {
    let (server, _) = server();
    let missing = SourceCatalog::default();
    let invalid = SourceCatalog {
        settings: SettingsState::Invalid(SettingsError {
            kind: SettingsErrorKind::Entry,
            detail: "cli[1]: the label isn't valid".to_owned(),
        }),
        sources: vec![entry("kept")],
        mcp_sources: Vec::new(),
    };
    let reported = |catalog: SourceCatalog| -> Value {
        let (text, is_error) = call_text(&server, &ListSourcesApi::listing(catalog), "{}", era);
        assert!(!is_error, "{text}");
        serde_json::from_str::<Value>(&text).unwrap()["settings"].clone()
    };
    assert_eq!(
        reported(missing),
        json!({"state": "missing", "error": null})
    );
    assert_eq!(
        reported(catalog(Vec::new())),
        json!({"state": "loaded", "error": null})
    );
    assert_eq!(
        reported(invalid),
        json!({
            "state": "invalid",
            "error": {"kind": "entry", "message": "cli[1]: the label isn't valid"},
        })
    );
}

both_eras!(settings_state_and_error_are_reported);

fn arguments_are_refused(era: Era) {
    let (server, audit) = server();
    let api = ListSourcesApi::listing(catalog(vec![entry("one")]));
    for arguments in [r#"{"x":1}"#, "[]", "3"] {
        let (text, is_error) = call_text(&server, &api, arguments, era);
        assert!(is_error, "{arguments}: {text}");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["error"]["code"], "invalid_arguments", "{arguments}");
    }
    assert_eq!(
        audit.lines(),
        [r#"mcp list_sources space="/work" slot=null error=invalid_arguments"#; 3]
    );
}

both_eras!(arguments_are_refused);

fn the_reply_stays_under_768_kib_and_says_truncated(era: Era) {
    let words: Vec<ArgWord> = (0..64)
        .map(|i| ArgWord::Literal(format!("{i:02}{}", "x".repeat(4_094))))
        .collect();
    let sources: Vec<CatalogEntry> = (0..5)
        .map(|i| {
            let mut big = entry(&format!("big-{i}"));
            big.args = words.clone();
            big
        })
        .collect();
    let (server, audit) = server();
    let raw = raw_call(
        &server,
        &ListSourcesApi::listing(catalog(sources)),
        "{}",
        era,
    );
    assert!(raw.len() < REPLY_MAX, "{}", raw.len());
    let reply: Value = serde_json::from_str(&raw).unwrap();
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["truncated"], true);
    let labels: Vec<&str> = body["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|source| source["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["big-0", "big-1"]);
    assert_eq!(
        audit.lines(),
        [r#"mcp list_sources space="/work" slot=null sources=2"#]
    );
}

both_eras!(the_reply_stays_under_768_kib_and_says_truncated);

/// A catalog of a small source and a padded one whose args hold `padding` plain bytes, each byte
/// adding exactly one byte to the reply in either era.
fn padded_catalog(padding: usize) -> ListSourcesApi {
    let mut padded = entry("padded");
    padded.args = vec![ArgWord::Literal("x".repeat(padding))];
    ListSourcesApi::listing(catalog(vec![entry("first"), padded]))
}

#[test]
fn the_768_kib_cap_is_measured_on_each_eras_encoding() {
    let (server, _) = server();
    let probe = 1_000;
    let legacy = raw_call(&server, &padded_catalog(probe), "{}", Era::Legacy).len();
    let modern = raw_call(&server, &padded_catalog(probe), "{}", Era::Modern).len();
    let extra = modern - legacy;
    assert!(extra > 0, "the modern encoding is not larger: {extra}");

    // The padding that makes the legacy reply one byte under the cap: the modern encoding of the
    // same catalog is `extra` bytes longer, so it is over the cap.
    let padding = probe + (REPLY_MAX - 1 - legacy);
    let api = padded_catalog(padding);

    let raw = raw_call(&server, &api, "{}", Era::Legacy);
    assert_eq!(raw.len(), REPLY_MAX - 1);
    let (text, _) = call_text(&server, &api, "{}", Era::Legacy);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["truncated"], false);
    assert_eq!(body["sources"].as_array().unwrap().len(), 2);

    let raw = raw_call(&server, &api, "{}", Era::Modern);
    assert!(raw.len() < REPLY_MAX, "{}", raw.len());
    let (text, _) = call_text(&server, &api, "{}", Era::Modern);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["truncated"], true);
    let labels: Vec<&str> = body["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|source| source["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["first"]);
}

fn the_cap_keeps_a_combined_cli_and_mcp_prefix(era: Era) {
    let (server, audit) = server();
    let mixed_catalog = |padding, tail| {
        let mut padded = entry("padded");
        padded.args = vec![ArgWord::Literal("x".repeat(padding))];
        let mut catalog = catalog(vec![entry("first"), padded]);
        catalog.add_mcp_source("mcp-first".to_owned(), EntryState::Pending, "http", vec![]);
        if tail {
            catalog.add_mcp_source("mcp-tail".to_owned(), EntryState::Changed, "stdio", vec![]);
        }
        ListSourcesApi::listing(catalog)
    };
    let result_len = |raw: &str| raw.split_once(r#""result":"#).unwrap().1.len() - 1;
    let probe = raw_call(&server, &mixed_catalog(0, false), "{}", era);
    let padding = REPLY_MAX - 1 - result_len(&probe);
    let raw = raw_call(&server, &mixed_catalog(padding, false), "{}", era);
    assert_eq!(result_len(&raw), REPLY_MAX - 1);
    let raw = raw_call(&server, &mixed_catalog(padding, true), "{}", era);
    assert!(result_len(&raw) < REPLY_MAX);
    let reply: Value = serde_json::from_str(&raw).unwrap();
    assert_era(era, &reply);
    assert_eq!(reply["result"]["isError"], false);
    let text = reply["result"]["content"][0]["text"].as_str().unwrap();
    let body: Value = serde_json::from_str(text).unwrap();
    assert_eq!(body["truncated"], true);
    let labels: Vec<_> = body["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["label"].as_str().unwrap())
        .collect();
    assert_eq!(labels, ["first", "padded", "mcp-first"]);
    assert_eq!(
        audit.lines().last().unwrap(),
        r#"mcp list_sources space="/work" slot=null sources=3"#
    );

    let (text, is_error) = call_text(&server, &mixed_catalog(padding + 1, false), "{}", era);
    assert!(!is_error);
    let body: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(body["truncated"], true);
    assert_eq!(body["sources"].as_array().unwrap().len(), 2);
}

both_eras!(the_cap_keeps_a_combined_cli_and_mcp_prefix);

fn the_audit_line_holds_only_the_count(era: Era) {
    let mut one = entry("SECRET-155-LABEL");
    one.env_names = vec!["SECRET-155-NAME".to_owned()];
    let api = ListSourcesApi::listing(catalog(vec![one, entry("two")]));
    let (server, audit) = server();
    call_text(&server, &api, "{}", era);
    call_text(&server, &Bare, "{}", era);
    assert_eq!(
        audit.lines(),
        [
            r#"mcp list_sources space="/work" slot=null sources=2"#,
            r#"mcp list_sources space="/work" slot=null sources=0"#,
        ]
    );
}

both_eras!(the_audit_line_holds_only_the_count);

fn an_api_without_sources_lists_none(era: Era) {
    let (server, _) = server();
    let (text, is_error) = call_text(&server, &Bare, "{}", era);
    assert!(!is_error, "{text}");
    assert_eq!(
        text,
        r#"{"settings":{"state":"missing","error":null},"sources":[],"truncated":false}"#
    );
}

both_eras!(an_api_without_sources_lists_none);

fn write_script(dir: &ShortTempDir, name: &str, body: &str) -> String {
    let path = dir.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
    path.to_str().expect("a UTF-8 path").to_owned()
}

fn broker(settings: &str) -> Arc<dyn CliSources> {
    let settings: Arc<dyn SettingsWatch> = Arc::new(FixedSettings::loaded(settings));
    Arc::new(SourceBroker::new(SourceParts {
        settings,
        runner: Arc::new(CliRunner::new(None)),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(START_WALL_MS - 5_000)),
    }))
}

fn list_sources_reports_states_and_cache_through_the_channel(era: Era) {
    let scripts = ShortTempDir::new();
    let fine = write_script(&scripts, "fine.sh", "echo SECRET-155-OUT");
    let fail = write_script(&scripts, "fail.sh", "echo SECRET-155-OUT\nexit 1");
    let text = approve_all(
        &json!({"version": 1, "cli": [
            {"label": "fixture-fine", "program": fine,
             "args": ["{repo}", "{n}", "{kind}"],
             "slots": {
                 "repo": {"type": "string", "pattern": "[a-z]+/[a-z]+"},
                 "n": {"type": "integer", "min": 1, "max": 9},
                 "kind": {"type": "one_of", "values": ["a", "b"]},
             },
             "env": {"FIXTURE_TOKEN": "SECRET-155-ENV"}, "ttl_ms": 60_000},
            {"label": "fixture-fail", "program": fail},
            {"label": "fixture-pending", "program": "/usr/bin/true", "output": "json"},
            {"label": "fixture-changed", "program": "/usr/bin/true"},
            {"label": "fixture-stream", "program": "/usr/bin/tail", "mode": "stream"},
        ]})
        .to_string(),
    );
    let mut settings: Value = serde_json::from_str(&text).unwrap();
    let approvals = settings["approvals"].as_object_mut().unwrap();
    approvals.remove("fixture-pending");
    approvals.insert("fixture-changed".to_owned(), json!("0".repeat(64)));

    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        sources: Some(broker(&settings.to_string())),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();

    let before = wire.tool("list_sources", json!({}));
    assert!(!before.is_error, "{:?}", before.body);
    assert_eq!(
        before.body["settings"],
        json!({"state": "loaded", "error": null})
    );
    assert_eq!(before.body["truncated"], false);

    let source = r#"import { ok } from "@combine/loader";
export default async function load(ctx) {
  await ctx.cli.run("fixture-fine", { repo: "a/b", n: 3, kind: "a" });
  try { await ctx.cli.run("fixture-fail"); } catch (e) {}
  return ok("combine/log@1", [{ at: "2023-11-14T22:00:00Z", text: "done" }]);
}"#;
    let run = wire.tool(
        "run_loader",
        json!({"source": source, "type": "combine/log@1"}),
    );
    assert_eq!(run.body["outcome"], "ok", "{:?}", run.body);

    let listed = wire.tool("list_sources", json!({}));
    assert!(!listed.is_error, "{:?}", listed.body);
    let sources = listed.body["sources"].as_array().unwrap();
    let labels: Vec<&str> = sources
        .iter()
        .map(|s| s["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        [
            "fixture-fine",
            "fixture-fail",
            "fixture-pending",
            "fixture-changed",
            "fixture-stream"
        ]
    );
    let states: Vec<&str> = sources
        .iter()
        .map(|s| s["state"].as_str().unwrap())
        .collect();
    assert_eq!(
        states,
        ["approved", "approved", "pending", "changed", "approved"]
    );
    let modes: Vec<&str> = sources
        .iter()
        .map(|s| s["mode"].as_str().unwrap())
        .collect();
    assert_eq!(modes, ["run", "run", "run", "run", "stream"]);
    assert_eq!(
        (
            &sources[4]["output"],
            &sources[4]["timeout_ms"],
            &sources[4]["ttl_ms"]
        ),
        (&Value::Null, &Value::Null, &Value::Null)
    );

    let fine = &sources[0];
    assert_eq!(fine["args"], json!(["{repo}", "{n}", "{kind}"]));
    assert_eq!(
        fine["slots"],
        json!({
            "kind": {"type": "one_of", "values": ["a", "b"]},
            "n": {"type": "integer", "min": 1, "max": 9},
            "repo": {"type": "string", "pattern": "[a-z]+/[a-z]+"},
        })
    );
    assert_eq!(fine["env"], json!(["FIXTURE_TOKEN"]));
    assert_eq!(
        (fine["output"].as_str(), fine["ttl_ms"].as_u64()),
        (Some("text"), Some(60_000))
    );
    assert_eq!(
        fine["cache"],
        json!({"fresh": 1, "fetching": 0, "backing_off": 0, "retry_in_ms": null})
    );

    let failed = &sources[1]["cache"];
    assert_eq!(failed["fresh"], 0);
    assert_eq!(failed["backing_off"], 1);
    let retry = failed["retry_in_ms"].as_u64().expect("a backoff wait left");
    assert!((1..=10_000).contains(&retry), "{retry}");
    assert_eq!(sources[2]["output"], "json");
    assert_eq!(sources[2]["cache"]["fresh"], 0);

    let everything = format!("{} {}", before.body, listed.body);
    assert!(!everything.contains("SECRET-155"), "{everything}");
}

both_eras!(list_sources_reports_states_and_cache_through_the_channel);

fn list_sources_keeps_mcp_private_settings_out_of_the_reply(era: Era) {
    let scratch = ShortTempDir::new();
    let path = scratch.path().join("settings.json");
    let mut settings = json!({
        "version": 1,
        "cli": [
            {"label": "z-cli", "program": "/bin/pwd"},
            {"label": "a-cli", "program": "/bin/pwd"}
        ],
        "mcp": {"servers": [
            {"label": "z-local", "transport": "stdio", "program": "/fixture/PRIVATE_PROGRAM",
             "args": ["PRIVATE_ARG"], "env": {"PRIVATE_ENV": "PRIVATE_ENV_VALUE"},
             "cwd": "/fixture/PRIVATE_CWD"},
            {"label": "a-remote", "transport": "http", "url": "https://example.test/PRIVATE_URL",
             "bearer_env": "PRIVATE_BEARER"},
            {"label": "stale", "transport": "http", "url": "https://example.test/mcp"}
        ]}
    });
    let parsed = parse_host_settings(&settings.to_string()).unwrap();
    let hash = &parsed.mcp().servers()[0].definition_hash;
    let stale_hash = "0".repeat(64);
    settings["mcp"]["approvals"] = json!({
        "z-local": {"hash": hash, "tools": ["z.read", "A.read"]},
        "stale": {"hash": stale_hash, "tools": ["stale.tool"]}
    });
    let original = settings.to_string();
    fs::write(&path, &original).unwrap();
    let watch = Arc::new(FsSettingsWatch::unwatched(path.clone(), Arc::new(|_| {})));
    let runner = Arc::new(FakeSourceRunner::new());
    let sources = Arc::new(SourceBroker::new(SourceParts {
        settings: watch.clone(),
        runner: runner.clone(),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(START_WALL_MS)),
    }));
    let rig = PanelRig::with_config(PanelServerConfig {
        options: wire_options(),
        sources: Some(sources),
        settings: Some(watch.clone()),
        ..PanelServerConfig::default()
    });
    let project = Path::new(&rig.space.0);
    let proposals = project.join(".mcp.json");
    fs::write(
        &proposals,
        r#"{"mcpServers":{"discovery-only":{"command":"/bin/pwd"},"z-local":{"command":"/bin/echo"}}}"#,
    )
    .unwrap();
    rig.spawn_terminal();
    let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
    wire.wait_loaded();

    let mut list = || {
        let id = wire.send_call("list_sources", json!({}));
        let raw = wire.recv_raw();
        let reply: Value = serde_json::from_str(&raw).unwrap();
        assert_eq!(reply["id"], id);
        assert_era(era, &reply);
        assert_eq!(reply["result"]["isError"], false);
        let text = reply["result"]["content"][0]["text"].as_str().unwrap();
        for secret in [
            "PRIVATE_",
            hash,
            &stale_hash,
            "stale.tool",
            "discovery-only",
        ] {
            assert!(!raw.contains(secret), "unexpected catalog data: {secret}");
        }
        assert!(text.contains(
            r#"{"label":"a-remote","kind":"mcp","state":"pending","transport":"http","tools":[]}"#
        ));
        serde_json::from_str::<Value>(text).unwrap()
    };
    let listed = list();
    assert_eq!(
        listed["settings"],
        json!({"state": "loaded", "error": null})
    );
    assert_eq!(listed["truncated"], false);
    let rows = listed["sources"].as_array().unwrap();
    assert_eq!(
        (
            &rows[0]["label"],
            &rows[0]["kind"],
            &rows[1]["label"],
            &rows[1]["kind"]
        ),
        (
            &json!("z-cli"),
            &json!("cli"),
            &json!("a-cli"),
            &json!("cli")
        )
    );
    assert_eq!(
        rows[2..],
        json!([
            {"label": "z-local", "kind": "mcp", "state": "approved", "transport": "stdio", "tools": ["A.read", "z.read"]},
            {"label": "a-remote", "kind": "mcp", "state": "pending", "transport": "http", "tools": []},
            {"label": "stale", "kind": "mcp", "state": "changed", "transport": "http", "tools": []}
        ])
        .as_array()
        .unwrap()[..]
    );
    fs::write(
        &proposals,
        r#"{"mcpServers":{"z-local":{"command":"/bin/date"}}}"#,
    )
    .unwrap();
    assert_eq!(
        list(),
        listed,
        "a discovery edit does not replace stored settings"
    );
    assert_eq!(fs::read(&path).unwrap(), original.as_bytes());

    settings["mcp"]["servers"][0]["program"] = json!("/fixture/PRIVATE_CHANGED");
    settings["mcp"]["servers"][0]["args"] = json!(["PRIVATE_CHANGED_ARG"]);
    let edited = settings.to_string();
    let staged = scratch.path().join("edited.json");
    fs::write(&staged, &edited).unwrap();
    fs::rename(staged, &path).unwrap();
    // Exercise the watcher's real read path without racing the OS watch's startup.
    watch.reread();
    let mut expected = listed;
    expected["sources"][2]["state"] = json!("changed");
    expected["sources"][2]["tools"] = json!([]);
    assert_eq!(list(), expected);
    assert_eq!(fs::read(&path).unwrap(), edited.as_bytes());
    assert_eq!(runner.starts(), 0);
}

both_eras!(list_sources_keeps_mcp_private_settings_out_of_the_reply);

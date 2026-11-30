#![cfg(feature = "test-support")]
//! `list_sources` over a scripted panel API and a recording audit, and over a real MCP channel
//! with the real source broker: the description, the reply's fields and order, the settings state
//! and error, the 768 KiB cap, the audit line and that no env value or output ever shows.

mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::CliRunner;
use combined::core::{
    CallerMatch, ClientRender, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView,
    ResolvedCaller, SourceBroker, SourceParts,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{
    ArgWord, EntryState, OutputFormat, SettingsError, SettingsErrorKind, Slot, SpaceId,
};
use combined::ports::{
    CacheState, CatalogEntry, CliSources, SettingsState, SettingsWatch, SourceCatalog,
};
use combined::testing::{approve_all, FakeWallClock, FixedSettings, ShortTempDir};
use combined::wiring::clock::MonotonicClock;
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

fn request(method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":1,"method":"{method}","params":{params}}}"#)
}

fn call_message(arguments: &str) -> String {
    request(
        "tools/call",
        &format!(r#"{{"name":"list_sources","arguments":{arguments}}}"#),
    )
}

/// The whole reply of a `list_sources` call.
fn raw_call(server: &McpServer, api: &dyn PanelApi, arguments: &str) -> String {
    let closed = AtomicBool::new(false);
    server
        .handle(&call_message(arguments), api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned()
}

/// The result text of a `list_sources` call, as the reply carried it, and its `isError` flag.
fn call_text(server: &McpServer, api: &dyn PanelApi, arguments: &str) -> (String, bool) {
    let reply: Value = serde_json::from_str(&raw_call(server, api, arguments)).unwrap();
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

#[test]
fn list_sources_is_described() {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(&request("tools/list", "{}"), &Bare, &closed)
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
    ] {
        assert!(description.contains(needle), "{needle}");
    }
    assert_eq!(tool["inputSchema"]["additionalProperties"], false);
    assert_eq!(tool["inputSchema"]["properties"], json!({}));
    let run_loader = tools.iter().find(|t| t["name"] == "run_loader").unwrap();
    let run_loader = run_loader["description"].as_str().unwrap();
    for needle in [
        "ctx.cli.run(label, args)",
        "not_approved",
        "SourceError",
        "list_sources",
        "oldest fetch time",
    ] {
        assert!(run_loader.contains(needle), "{needle}");
    }
}

#[test]
fn the_reply_lists_each_source_in_order_with_env_names_only() {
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
    let api = ListSourcesApi::listing(catalog(vec![full, pending]));
    let (server, _) = server();

    let (text, is_error) = call_text(&server, &api, "{}");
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
                    "env": ["GH_HOST", "GH_TOKEN"],
                    "output": "json", "timeout_ms": 5_000, "ttl_ms": 60_000,
                    "cache": {"fresh": 2, "fetching": 1, "backing_off": 1, "retry_in_ms": 4_000},
                },
                {
                    "label": "plain", "kind": "cli", "state": "pending",
                    "program": "/usr/bin/plain", "args": [], "slots": {}, "env": [],
                    "output": "text", "timeout_ms": 8_000, "ttl_ms": 10_000,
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

#[test]
fn settings_state_and_error_are_reported() {
    let (server, _) = server();
    let missing = SourceCatalog::default();
    let invalid = SourceCatalog {
        settings: SettingsState::Invalid(SettingsError {
            kind: SettingsErrorKind::Entry,
            detail: "cli[1]: the label isn't valid".to_owned(),
        }),
        sources: vec![entry("kept")],
    };
    let reported = |catalog: SourceCatalog| -> Value {
        let (text, is_error) = call_text(&server, &ListSourcesApi::listing(catalog), "{}");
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

#[test]
fn arguments_are_refused() {
    let (server, audit) = server();
    let api = ListSourcesApi::listing(catalog(vec![entry("one")]));
    for arguments in [r#"{"x":1}"#, "[]", "3"] {
        let (text, is_error) = call_text(&server, &api, arguments);
        assert!(is_error, "{arguments}: {text}");
        let body: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(body["error"]["code"], "invalid_arguments", "{arguments}");
    }
    assert_eq!(
        audit.lines(),
        [r#"mcp list_sources space="/work" slot=null error=invalid_arguments"#; 3]
    );
}

#[test]
fn the_reply_stays_under_768_kib_and_says_truncated() {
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
    let raw = raw_call(&server, &ListSourcesApi::listing(catalog(sources)), "{}");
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

#[test]
fn the_audit_line_holds_only_the_count() {
    let mut one = entry("SECRET-155-LABEL");
    one.env_names = vec!["SECRET-155-NAME".to_owned()];
    let api = ListSourcesApi::listing(catalog(vec![one, entry("two")]));
    let (server, audit) = server();
    call_text(&server, &api, "{}");
    call_text(&server, &Bare, "{}");
    assert_eq!(
        audit.lines(),
        [
            r#"mcp list_sources space="/work" slot=null sources=2"#,
            r#"mcp list_sources space="/work" slot=null sources=0"#,
        ]
    );
}

#[test]
fn an_api_without_sources_lists_none() {
    let (server, _) = server();
    let (text, is_error) = call_text(&server, &Bare, "{}");
    assert!(!is_error, "{text}");
    assert_eq!(
        text,
        r#"{"settings":{"state":"missing","error":null},"sources":[],"truncated":false}"#
    );
}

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
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(START_WALL_MS - 5_000)),
    }))
}

#[test]
fn list_sources_reports_states_and_cache_through_the_channel() {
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
    let mut wire = McpWire::open(&rig, cwd_caller(&rig));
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
            "fixture-changed"
        ]
    );
    let states: Vec<&str> = sources
        .iter()
        .map(|s| s["state"].as_str().unwrap())
        .collect();
    assert_eq!(states, ["approved", "approved", "pending", "changed"]);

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

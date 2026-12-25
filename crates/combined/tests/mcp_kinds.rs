#![cfg(feature = "test-support")]
//! `list_kinds` and `get_kind` over a scripted panel API and a recording audit, and over a real
//! MCP channel with the real server loop and a fixed host trust: the descriptions, the fields and
//! their order, the canonical definition, the refusals, the 768 KiB cap, the frame bound and that
//! neither tool writes an audit line.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{DaemonMessage, JsonRpcMessage, Mcp, WireMessage};
use combined::core::{
    canonical_json, parse_kind, sha256_hex, CallerMatch, ClientRender, Kind, KindIndex,
    ListedAvailability, ListedKind, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView,
    ResolvedCaller,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{KindId, KindRef, Scope, SpaceId};
use combined::testing::ANSWER_WAIT;
use mcp_era::{assert_era, params_in, Era};
use mcp_support::{cwd_caller, McpWire, ToolResult};
use plugin_support::World;
use serde_json::{json, Value};

const LIST_KINDS_MAX: usize = 786_432;
const KINDS_LOADING: &str =
    "this space's plugin lockfile or this host's plugins are still being read; try again";
const REFERENCE_RULE: &str = "kind must be <plugin>@<major>/<kind>, the form a panel type's kind takes; Combine's built-in kinds are combine@1/<kind>";

const BOARD: &str = r#"{"version":1,"title":"Board","description":"The board","record":"combine/issue@1","selection":{"sets":"selected_board","value":"/ref","schema":{"type":"object"},"reads":"selected_issue"},"paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#;
const PLAIN: &str = r#"{"version":1,"title":"Plain","record":"combine/log@1","view":{}}"#;

/// What a scripted `PanelApi` answers instead of its kinds.
#[derive(Clone, Copy)]
enum Refusal {
    Loading,
    Stopped,
}

/// A panel API whose only working calls are `list_kinds` and `space_kind`.
struct KindsApi {
    kinds: Vec<ListedKind>,
    refusal: Option<Refusal>,
    unresolved: String,
    lookups: Mutex<Vec<String>>,
}

impl KindsApi {
    fn with(kinds: Vec<ListedKind>) -> KindsApi {
        KindsApi {
            kinds,
            refusal: None,
            unresolved: "the plugin acme isn't installed".to_owned(),
            lookups: Mutex::new(Vec::new()),
        }
    }

    fn refusing(refusal: Refusal) -> KindsApi {
        KindsApi {
            refusal: Some(refusal),
            ..KindsApi::with(Vec::new())
        }
    }

    fn refusal(&self) -> Option<PanelApiError> {
        self.refusal.map(|refusal| match refusal {
            Refusal::Loading => PanelApiError::SpaceLoading,
            Refusal::Stopped => PanelApiError::Stopped,
        })
    }

    fn lookups(&self) -> Vec<String> {
        self.lookups.lock().unwrap().clone()
    }
}

impl PanelApi for KindsApi {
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
    fn list_kinds(&self) -> Result<Vec<ListedKind>, PanelApiError> {
        match self.refusal() {
            Some(error) => Err(error),
            None => Ok(self.kinds.clone()),
        }
    }
    fn space_kind(&self, reference: &KindRef) -> Result<Result<Arc<Kind>, String>, PanelApiError> {
        self.lookups.lock().unwrap().push(reference.to_string());
        if let Some(error) = self.refusal() {
            return Err(error);
        }
        Ok(self
            .kinds
            .iter()
            .find(|entry| &entry.reference == reference)
            .map(|entry| Arc::clone(&entry.kind))
            .ok_or_else(|| self.unresolved.clone()))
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
        folder: None,
        agent_socket: None,
        agent_program: None,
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

/// The whole reply of a `tools/call`.
fn raw_call(
    server: &McpServer,
    api: &dyn PanelApi,
    name: &str,
    arguments: &str,
    era: Era,
) -> String {
    let closed = AtomicBool::new(false);
    let message = request(
        "tools/call",
        &format!(r#"{{"name":"{name}","arguments":{arguments}}}"#),
        era,
    );
    server
        .handle(&message, api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned()
}

/// The result text of a `tools/call`, as the reply carried it, and its `isError` flag.
fn call_text(
    server: &McpServer,
    api: &dyn PanelApi,
    name: &str,
    arguments: &str,
    era: Era,
) -> (String, bool) {
    let reply: Value = serde_json::from_str(&raw_call(server, api, name, arguments, era)).unwrap();
    assert_era(era, &reply);
    let result = &reply["result"];
    (
        result["content"][0]["text"].as_str().unwrap().to_owned(),
        result["isError"].as_bool().unwrap(),
    )
}

fn call(
    server: &McpServer,
    api: &dyn PanelApi,
    name: &str,
    arguments: &str,
    era: Era,
) -> (Value, bool) {
    let (text, is_error) = call_text(server, api, name, arguments, era);
    (serde_json::from_str(&text).unwrap(), is_error)
}

fn fits_one_frame(reply: &str) -> bool {
    let message = JsonRpcMessage::new(reply.to_owned()).unwrap();
    DaemonMessage::Mcp(Mcp { message }).encode().is_ok()
}

fn kind_of(plugin: &str, name: &str, major: u32, bytes: &str) -> Arc<Kind> {
    let id = KindId::parse(&format!("{plugin}/{name}")).unwrap();
    Arc::new(parse_kind(id, major, bytes.as_bytes()).unwrap())
}

fn listed(
    plugin: &str,
    name: &str,
    bytes: &str,
    availability: Option<ListedAvailability>,
) -> ListedKind {
    ListedKind {
        reference: KindRef::parse(&format!("{plugin}@1/{name}")).unwrap(),
        kind: kind_of(plugin, name, 1, bytes),
        availability,
    }
}

fn built_ins() -> Vec<ListedKind> {
    let mut kinds: Vec<ListedKind> = KindIndex::new()
        .built_ins()
        .iter()
        .map(|kind| ListedKind {
            reference: KindRef {
                plugin: kind.id().plugin().to_owned(),
                major: kind.major(),
                kind: kind.id().kind().to_owned(),
            },
            kind: Arc::clone(kind),
            availability: None,
        })
        .collect();
    kinds.sort_by_key(|entry| entry.reference.to_string());
    kinds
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

fn is_ascending(values: &[usize]) -> bool {
    values.windows(2).all(|pair| pair[0] < pair[1])
}

fn list_kinds_and_get_kind_are_described(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(
            &request("tools/list", "{}", era),
            &KindsApi::with(Vec::new()),
            &closed,
        )
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    let tools = reply["result"]["tools"].as_array().unwrap();
    let find = |name: &str| tools.iter().find(|tool| tool["name"] == name).unwrap();
    assert_eq!(
        find("list_kinds")["inputSchema"],
        json!({"type": "object", "properties": {}, "additionalProperties": false})
    );
    assert_eq!(
        find("get_kind")["inputSchema"],
        json!({
            "type": "object",
            "properties": {"kind": {
                "type": "string",
                "description": "<plugin>@<major>/<kind>, as list_kinds lists it; Combine's built-in kinds are combine@1/<kind>."
            }},
            "required": ["kind"],
            "additionalProperties": false
        })
    );
    for name in ["list_kinds", "get_kind"] {
        let description = find(name)["description"].as_str().unwrap();
        assert!(!description.is_empty());
        assert!(description.contains("untrusted data"), "{name}");
    }
}

both_eras!(list_kinds_and_get_kind_are_described);

fn list_kinds_lists_built_ins_first_then_plugin_kinds_with_every_field(era: Era) {
    let mut kinds = built_ins();
    kinds.push(listed(
        "acme",
        "board",
        BOARD,
        Some(ListedAvailability::Available),
    ));
    kinds.push(listed(
        "acme",
        "plain",
        PLAIN,
        Some(ListedAvailability::LockfileMismatch),
    ));
    kinds.push(listed(
        "zed",
        "plain",
        PLAIN,
        Some(ListedAvailability::LockfileUnusable),
    ));
    let (server, _) = server();
    let (text, is_error) = call_text(
        &server,
        &KindsApi::with(kinds.clone()),
        "list_kinds",
        "{}",
        era,
    );
    assert!(!is_error, "{text}");
    assert!(is_ascending(&positions(
        &text,
        &["space", "kinds", "truncated"]
    )));
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["space"], "/work");
    assert_eq!(result["truncated"], false);
    let entries = result["kinds"].as_array().unwrap();
    assert_eq!(entries.len(), kinds.len());
    for (entry, source) in entries.iter().zip(&kinds) {
        let object = entry.as_object().unwrap();
        let keys: Vec<&str> = object.keys().map(String::as_str).collect();
        let mut sorted = keys.clone();
        sorted.sort_unstable();
        assert_eq!(
            sorted,
            [
                "availability",
                "contract_hash",
                "description",
                "kind",
                "kind_hash",
                "major",
                "plugin",
                "reads",
                "record_type",
                "sets",
                "title"
            ]
        );
        assert_eq!(entry["kind"], source.reference.to_string());
        assert_eq!(entry["plugin"], source.reference.plugin);
        assert_eq!(entry["major"], source.reference.major);
        assert_eq!(entry["title"], source.kind.title());
        assert_eq!(entry["record_type"], source.kind.record_type_name());
        assert_eq!(entry["kind_hash"], source.kind.kind_hash());
        assert_eq!(entry["contract_hash"], source.kind.contract_hash());
    }
    assert!(entries[..7]
        .iter()
        .all(|entry| entry["availability"] == "built_in" && entry["plugin"] == "combine"));
    let entry_text = |index: usize| -> String {
        let start = text
            .find(&format!("{{\"kind\":\"{}\"", kinds[index].reference))
            .unwrap();
        text[start..].to_owned()
    };
    assert!(is_ascending(&positions(
        &entry_text(7),
        &[
            "kind",
            "plugin",
            "major",
            "title",
            "description",
            "record_type",
            "sets",
            "reads",
            "kind_hash",
            "contract_hash",
            "availability"
        ]
    )));
    let board = &entries[7];
    assert_eq!(board["kind"], "acme@1/board");
    assert_eq!(board["description"], "The board");
    assert_eq!(board["sets"], "selected_board");
    assert_eq!(board["reads"], "selected_issue");
    assert_eq!(board["availability"], "available");
    let plain = &entries[8];
    assert_eq!(plain["description"], Value::Null);
    assert_eq!(plain["sets"], Value::Null);
    assert_eq!(plain["reads"], Value::Null);
    assert_eq!(plain["availability"], "lockfile_mismatch");
    assert_eq!(entries[9]["availability"], "lockfile_unusable");
}

both_eras!(list_kinds_lists_built_ins_first_then_plugin_kinds_with_every_field);

fn get_kind_returns_the_canonical_definition_with_its_selection(era: Era) {
    let kinds = vec![
        listed("acme", "board", BOARD, Some(ListedAvailability::Available)),
        listed("acme", "plain", PLAIN, Some(ListedAvailability::Available)),
    ];
    let (server, _) = server();
    let api = KindsApi::with(kinds.clone());
    let (text, is_error) = call_text(&server, &api, "get_kind", r#"{"kind":"acme@1/board"}"#, era);
    assert!(!is_error, "{text}");
    let board = &kinds[0].kind;
    let canonical = canonical_json(board.definition());
    assert!(
        text.ends_with(&format!(r#""definition":{canonical}}}"#)),
        "{text}"
    );
    assert_eq!(sha256_hex(&canonical), board.kind_hash());
    assert!(is_ascending(&positions(
        &text,
        &[
            "kind",
            "plugin",
            "major",
            "record_type",
            "kind_hash",
            "contract_hash",
            "selection",
            "paging",
            "definition"
        ]
    )));
    let result: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(result["kind"], "acme@1/board");
    assert_eq!(result["plugin"], "acme");
    assert_eq!(result["major"], 1);
    assert_eq!(result["record_type"], "combine/issue@1");
    assert_eq!(result["kind_hash"], board.kind_hash());
    assert_eq!(result["contract_hash"], board.contract_hash());
    assert_eq!(
        result["selection"],
        json!({
            "sets": "selected_board",
            "value": "/ref",
            "schema": {"type": "object"},
            "reads": "selected_issue"
        })
    );
    assert_eq!(result["paging"], json!({"mode": "snapshot", "key": "/ref"}));
    assert_eq!(result["definition"], *board.definition());

    let (plain, is_error) = call(&server, &api, "get_kind", r#"{"kind":"acme@1/plain"}"#, era);
    assert!(!is_error, "{plain}");
    assert_eq!(plain["selection"], Value::Null);
    assert_eq!(plain["paging"], Value::Null);
    assert!(plain["definition"].is_object());
}

both_eras!(get_kind_returns_the_canonical_definition_with_its_selection);

fn get_kind_refuses_an_unknown_kind_with_the_reason(era: Era) {
    let (server, _) = server();
    let api = KindsApi::with(Vec::new());
    let (result, is_error) = call(&server, &api, "get_kind", r#"{"kind":"acme@1/board"}"#, era);
    assert!(is_error, "{result}");
    assert_eq!(result["error"]["code"], "unknown_kind");
    assert_eq!(
        result["error"]["message"],
        "acme@1/board isn't a kind this space can fill: the plugin acme isn't installed"
    );
    assert!(result["error"].get("field").is_none());
}

both_eras!(get_kind_refuses_an_unknown_kind_with_the_reason);

fn get_kind_refuses_a_malformed_reference_as_invalid_field(era: Era) {
    let (server, _) = server();
    let api = KindsApi::with(Vec::new());
    for malformed in [
        "combine/issue-list",
        "combine@x/a",
        "Acme@1/a",
        "acme@1/Board",
        "",
    ] {
        let arguments = json!({"kind": malformed}).to_string();
        let (result, is_error) = call(&server, &api, "get_kind", &arguments, era);
        assert!(is_error, "{malformed}: {result}");
        assert_eq!(result["error"]["code"], "invalid_field", "{malformed}");
        assert_eq!(result["error"]["field"], "kind", "{malformed}");
        assert_eq!(result["error"]["message"], REFERENCE_RULE, "{malformed}");
    }
    assert!(api.lookups().is_empty());
}

both_eras!(get_kind_refuses_a_malformed_reference_as_invalid_field);

fn get_kind_needs_kind_and_both_refuse_unknown_arguments(era: Era) {
    let (server, _) = server();
    let api = KindsApi::with(built_ins());
    for arguments in ["{}", r#"{"kind":null}"#] {
        let (result, is_error) = call(&server, &api, "get_kind", arguments, era);
        assert!(is_error, "{arguments}");
        assert_eq!(result["error"]["code"], "invalid_arguments");
        assert_eq!(result["error"]["message"], "kind is required");
    }
    for (tool, arguments) in [
        ("get_kind", r#"{"kind":5}"#),
        ("list_kinds", r#"{"x":1}"#),
        ("get_kind", r#"{"kind":"combine@1/x","hash":"00"}"#),
        ("get_kind", "[]"),
        ("list_kinds", "[]"),
    ] {
        let (result, is_error) = call(&server, &api, tool, arguments, era);
        assert!(is_error, "{tool} {arguments}: {result}");
        assert_eq!(
            result["error"]["code"], "invalid_arguments",
            "{tool} {arguments}"
        );
    }
    let (result, is_error) = call(&server, &api, "list_kinds", "null", era);
    assert!(!is_error, "{result}");
    let closed = AtomicBool::new(false);
    let message = request("tools/call", r#"{"name":"list_kinds"}"#, era);
    let reply = server.handle(&message, &api, &closed).unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

both_eras!(get_kind_needs_kind_and_both_refuse_unknown_arguments);

fn both_refuse_space_loading_and_stopped(era: Era) {
    let (server, _) = server();
    for (refusal, code, message) in [
        (Refusal::Loading, "space_loading", Some(KINDS_LOADING)),
        (Refusal::Stopped, "stopped", None),
    ] {
        let api = KindsApi::refusing(refusal);
        for (tool, arguments) in [
            ("list_kinds", "{}"),
            ("get_kind", r#"{"kind":"combine@1/issue-list"}"#),
        ] {
            let (result, is_error) = call(&server, &api, tool, arguments, era);
            assert!(is_error, "{tool}: {result}");
            assert_eq!(result["error"]["code"], code, "{tool}");
            if let Some(message) = message {
                assert_eq!(result["error"]["message"], message, "{tool}");
            }
        }
    }
}

both_eras!(both_refuse_space_loading_and_stopped);

fn big_kind(description_bytes: usize, name: &str) -> String {
    format!(
        r#"{{"version":1,"title":"{name}","description":"{}","record":"combine/log@1","view":{{}}}}"#,
        "d".repeat(description_bytes)
    )
}

fn the_list_stays_under_768_kib_and_keeps_the_built_ins(era: Era) {
    let mut kinds = built_ins();
    let built_in_count = kinds.len();
    assert_eq!(built_in_count, 7);
    for index in 0..20 {
        let name = format!("kind-{index:02}");
        kinds.push(listed(
            "acme",
            &name,
            &big_kind(60_000, &name),
            Some(ListedAvailability::Available),
        ));
    }
    let (server, _) = server();
    let reply = raw_call(
        &server,
        &KindsApi::with(kinds.clone()),
        "list_kinds",
        "{}",
        era,
    );
    assert!(reply.len() < LIST_KINDS_MAX, "{}", reply.len());
    assert!(fits_one_frame(&reply));
    let reply: Value = serde_json::from_str(&reply).unwrap();
    assert_eq!(reply["result"]["isError"], false);
    let result: Value =
        serde_json::from_str(reply["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(result["truncated"], true);
    let entries = result["kinds"].as_array().unwrap();
    assert!(entries.len() > built_in_count, "some plugin kinds fit");
    assert!(entries.len() < kinds.len());
    for (entry, source) in entries.iter().zip(&kinds) {
        assert_eq!(entry["kind"], source.reference.to_string());
    }
    assert!(entries[..built_in_count]
        .iter()
        .all(|entry| entry["availability"] == "built_in"));
}

both_eras!(the_list_stays_under_768_kib_and_keeps_the_built_ins);

fn get_kind_of_a_largest_kind_fits_one_frame(era: Era) {
    let quotes = format!(
        r#"{{"version":1,"title":"Quotes","description":"{}","record":"combine/log@1","view":{{}}}}"#,
        r#"\""#.repeat(32_000)
    );
    let floats = format!(
        r#"{{"version":1,"title":"Floats","record":"combine/log@1","view":[{}]}}"#,
        vec!["1e15"; 13_000].join(",")
    );
    assert!(quotes.len() <= 65_536 && quotes.len() > 64_000);
    assert!(floats.len() <= 65_536 && floats.len() > 64_000);
    let kinds = vec![
        listed(
            "acme",
            "quotes",
            &quotes,
            Some(ListedAvailability::Available),
        ),
        listed(
            "acme",
            "floats",
            &floats,
            Some(ListedAvailability::Available),
        ),
    ];
    let (server, _) = server();
    let api = KindsApi::with(kinds);
    for reference in ["acme@1/quotes", "acme@1/floats"] {
        let arguments = json!({"kind": reference}).to_string();
        let reply = raw_call(&server, &api, "get_kind", &arguments, era);
        assert!(fits_one_frame(&reply), "{reference}: {}", reply.len());
        let value: Value = serde_json::from_str(&reply).unwrap();
        assert_eq!(value["result"]["isError"], false, "{reference}");
    }
}

both_eras!(get_kind_of_a_largest_kind_fits_one_frame);

fn neither_tool_writes_an_audit_line(era: Era) {
    let (server, audit) = server();
    let api = KindsApi::with(built_ins());
    for (tool, arguments) in [
        ("list_kinds", "{}"),
        ("list_kinds", r#"{"x":1}"#),
        ("get_kind", r#"{"kind":"combine@1/issue-list"}"#),
        ("get_kind", r#"{"kind":"nope@1/x"}"#),
        ("get_kind", r#"{"kind":"nope"}"#),
        ("get_kind", "{}"),
    ] {
        call_text(&server, &api, tool, arguments, era);
    }
    for refusal in [Refusal::Loading, Refusal::Stopped] {
        let api = KindsApi::refusing(refusal);
        call_text(&server, &api, "list_kinds", "{}", era);
        call_text(
            &server,
            &api,
            "get_kind",
            r#"{"kind":"combine@1/issue-list"}"#,
            era,
        );
    }
    assert_eq!(audit.lines(), Vec::<String>::new());
}

both_eras!(neither_tool_writes_an_audit_line);

fn create_panel_kind_is_still_refused(era: Era) {
    let (server, _) = server();
    let api = KindsApi::with(built_ins());
    let (result, is_error) = call(
        &server,
        &api,
        "create_panel",
        r#"{"renderer":"markdown","content":"x","kind":"combine@1/issue-list"}"#,
        era,
    );
    assert!(is_error, "{result}");
    assert_eq!(result["error"]["code"], "invalid_arguments");
    assert_eq!(
        result["error"]["message"],
        "kind isn't a create_panel argument: only a plugin panel type fills a kind; create a plugin panel with plugin instead"
    );
}

both_eras!(create_panel_kind_is_still_refused);

const ACME_PLUGIN: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["board"]}"#;
const ACME_PROJECT_PLUGIN: &str =
    r#"{"version":1,"name":"acme","release":"1.1.0","kinds":["board"]}"#;
const PROJECT_BOARD: &str = r#"{"version":1,"title":"Project board","record":"combine/issue@1","selection":{"sets":"selected_project_board","value":"/ref","schema":{"type":"object"}},"view":{}}"#;
const CHANNEL_BOARD: &str = r#"{"version":1,"title":"Board","record":"combine/issue@1","selection":{"sets":"selected_board","value":"/ref","schema":{"type":"object"}},"view":{}}"#;

/// The world with `acme` 1.0.0 installed on the host, and a channel of the era with the caller's
/// space read.
fn world_with_acme(era: Era) -> (World, McpWire) {
    let world = World::start();
    world.trust.install(
        Scope::Host,
        &[
            ("plugin.json", ACME_PLUGIN),
            ("kinds/board.json", CHANNEL_BOARD),
        ],
    );
    let mut wire = McpWire::open(&world.rig, cwd_caller(&world.rig), era);
    wire.wait_loaded();
    wire.wait_kinds_loaded();
    (world, wire)
}

/// Polls `list_kinds` until `found` holds of its result, for at most [`ANSWER_WAIT`].
fn list_until(wire: &mut McpWire, what: &str, found: impl Fn(&Value) -> bool) -> Value {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let listed: ToolResult = wire.tool("list_kinds", json!({}));
        if !listed.is_error && found(&listed.body) {
            return listed.body;
        }
        assert!(
            Instant::now() < deadline,
            "never saw {what}: {}",
            listed.body
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn entry_of<'a>(listed: &'a Value, reference: &str) -> Option<&'a Value> {
    listed["kinds"]
        .as_array()?
        .iter()
        .find(|entry| entry["kind"] == reference)
}

fn list_kinds_and_get_kind_answer_through_the_channel(era: Era) {
    let (_world, mut wire) = world_with_acme(era);
    let listed = list_until(&mut wire, "acme@1/board", |body| {
        entry_of(body, "acme@1/board").is_some()
    });
    let entries = listed["kinds"].as_array().unwrap();
    assert!(entries[..7]
        .iter()
        .all(|entry| entry["availability"] == "built_in"));
    assert!(entries[7..]
        .iter()
        .all(|entry| entry["plugin"] != "combine"));
    assert_eq!(
        entry_of(&listed, "acme@1/board").unwrap()["availability"],
        "available"
    );
    assert_eq!(listed["truncated"], false);

    let board = wire.tool("get_kind", json!({"kind": "acme@1/board"}));
    assert!(!board.is_error, "{}", board.body);
    let definition: Value = serde_json::from_str(CHANNEL_BOARD).unwrap();
    assert_eq!(board.body["definition"], definition);
    assert_eq!(board.body["selection"]["sets"], "selected_board");

    let built_in = wire.tool("get_kind", json!({"kind": "combine@1/issue-list"}));
    assert!(!built_in.is_error, "{}", built_in.body);
    assert_eq!(built_in.body["selection"]["sets"], "selected_issue");

    let other_major = wire.tool("get_kind", json!({"kind": "acme@2/board"}));
    assert_eq!(other_major.code(), "unknown_kind");
    assert!(
        other_major.body["error"]["message"]
            .as_str()
            .unwrap()
            .ends_with("this host has acme 1.0.0 for this host"),
        "{}",
        other_major.body
    );
    let absent = wire.tool("get_kind", json!({"kind": "nope@1/x"}));
    assert_eq!(absent.code(), "unknown_kind");
    assert_eq!(
        absent.body["error"]["message"],
        "nope@1/x isn't a kind this space can fill: the plugin nope isn't installed"
    );
}

both_eras!(list_kinds_and_get_kind_answer_through_the_channel);

fn a_project_install_hides_the_host_kind_through_the_channel(era: Era) {
    let (world, mut wire) = world_with_acme(era);
    list_until(&mut wire, "the host's acme@1/board", |body| {
        entry_of(body, "acme@1/board").is_some()
    });
    world.trust.install(
        Scope::Project(world.space.0.clone()),
        &[
            ("plugin.json", ACME_PROJECT_PLUGIN),
            ("kinds/board.json", PROJECT_BOARD),
        ],
    );
    let listed = list_until(&mut wire, "the project's acme@1/board", |body| {
        entry_of(body, "acme@1/board").is_some_and(|entry| entry["title"] == "Project board")
    });
    let boards: Vec<&Value> = listed["kinds"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|entry| entry["kind"] == "acme@1/board")
        .collect();
    assert_eq!(boards.len(), 1);
    let project = serde_json::from_str::<Value>(PROJECT_BOARD).unwrap();
    let kind = wire.tool("get_kind", json!({"kind": "acme@1/board"}));
    assert!(!kind.is_error, "{}", kind.body);
    assert_eq!(kind.body["definition"], project);
    assert_eq!(kind.body["kind_hash"], boards[0]["kind_hash"]);
}

both_eras!(a_project_install_hides_the_host_kind_through_the_channel);

fn a_lockfile_mismatch_lists_the_kind_and_get_kind_refuses_it_through_the_channel(era: Era) {
    let (world, mut wire) = world_with_acme(era);
    world.write(
        "plugins.lock.json",
        &json!({"version": 1, "plugins": {"acme": {"release": "1.0.0", "hash": "f".repeat(64)}}})
            .to_string(),
    );
    let listed = list_until(&mut wire, "a lockfile mismatch", |body| {
        entry_of(body, "acme@1/board")
            .is_some_and(|entry| entry["availability"] == "lockfile_mismatch")
    });
    assert!(entry_of(&listed, "acme@1/board").is_some());
    let kind = wire.tool("get_kind", json!({"kind": "acme@1/board"}));
    assert_eq!(kind.code(), "unknown_kind");
    let message = kind.body["error"]["message"].as_str().unwrap();
    assert!(
        message.starts_with("acme@1/board isn't a kind this space can fill: "),
        "{message}"
    );
    assert!(message.contains("acme"), "{message}");
}

both_eras!(a_lockfile_mismatch_lists_the_kind_and_get_kind_refuses_it_through_the_channel);

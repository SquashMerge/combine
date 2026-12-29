//! `combine trust`: the library flows with a scripted confirmation against the in-process daemon
//! and a stand-in daemon, and the binary with no terminal.

use std::collections::BTreeMap;
use std::fs;
use std::io::BufReader;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_cli::approvals::{Confirm, ConfirmError};
use combine_cli::daemon_tools::Channel;
use combine_cli::trust::{run, TrustAction};
use combine_cli::trust_file::{parse_trust_file, Origin, PageGrant, PageRecord, TrustFile};
use combine_protocol::{
    daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
    ErrorCode, ErrorMessage, HostId, JsonRpcMessage, Mcp, McpOpened, PageHosts, SpaceInfo,
    SpaceKind, Terminals,
};
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::model::SpaceId;
use combined::testing::{
    HeldLoaderEngine, PanelServer, PanelServerConfig, ShortTempDir, ANSWER_WAIT,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{"proj":{"title":"Proj","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"},
    "limit":{"type":"integer","minimum":1,"maximum":500,"default":100}}}}}}"#;
const LOADER: &str = "export default function load(ctx) { return []; }";
/// Written out: the app says the same, and what is approved shouldn't change by accident.
const PAGE_LINE: &str = "This plugin draws panels with its own code. That code sees the data its panels load and what you select under the keys it follows, and can't use the internet.";
const SETTINGS: &str = r#"{"version":1,"settings":{"jira.project":"PROJ"}}"#;
const PANEL: &str = r#"{"version":1,"plugin":"jira@1/proj"}"#;

/// A confirmation that answers `answer`.
struct Scripted {
    answer: Result<bool, ConfirmError>,
    shown: Vec<String>,
}

impl Scripted {
    fn answering(answer: bool) -> Scripted {
        Scripted {
            answer: Ok(answer),
            shown: Vec::new(),
        }
    }
}

impl Confirm for Scripted {
    fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
        self.shown.push(shown.to_string());
        self.answer.clone()
    }
}

struct Outcome {
    code: u8,
    out: String,
    err: String,
}

fn trust(
    action: &TrustAction,
    project: Option<&Path>,
    socket: &Path,
    cfg: &Path,
    confirm: &mut Scripted,
) -> Outcome {
    let (mut out, mut err) = (Vec::new(), Vec::new());
    let code = run(action, project, socket, cfg, confirm, &mut out, &mut err);
    Outcome {
        code,
        out: String::from_utf8(out).unwrap(),
        err: String::from_utf8(err).unwrap(),
    }
}

fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The in-process daemon with the jira plugin installed in `cfg/` and a held loader engine.
struct World {
    server: PanelServer,
    trust: Arc<FsHostTrust>,
    engine: HeldLoaderEngine,
    cfg: PathBuf,
    /// The project folder by its canonical path, which is how `--project` names it.
    space: PathBuf,
    _scratch: ShortTempDir,
}

impl World {
    fn start() -> World {
        Self::with_plugin(PLUGIN)
    }

    fn with_plugin(manifest: &str) -> World {
        let scratch = ShortTempDir::new();
        let cfg = scratch.path().join("cfg");
        let plugin = scratch.path().join("plugin");
        fs::create_dir_all(&plugin).unwrap();
        fs::write(plugin.join("plugin.json"), manifest).unwrap();
        fs::write(plugin.join("l.js"), LOADER).unwrap();
        let (mut out, mut err) = (Vec::new(), Vec::new());
        let code = combine_cli::plugins::run(
            &plugin,
            None,
            &cfg,
            false,
            &mut Scripted::answering(true),
            &mut out,
            &mut err,
        );
        assert_eq!(code, 0, "{}", String::from_utf8_lossy(&err));
        let trust = FsHostTrust::unwatched(&cfg, Arc::new(|_: &str| {}));
        let engine = HeldLoaderEngine::new();
        let server = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..PanelServerConfig::default()
        });
        let space = PathBuf::from(&server.space.0).canonicalize().unwrap();
        server.spawn_terminal_in(&space);
        server.wait_listed(&space);
        World {
            server,
            trust,
            engine,
            cfg,
            space,
            _scratch: scratch,
        }
    }

    fn space(&self) -> &Path {
        &self.space
    }

    fn socket(&self) -> &Path {
        &self.server.socket
    }

    /// Writes the space's settings and a panel of the jira `proj` type.
    fn panel(&self, space: &Path, id: &str) {
        let space = SpaceId(space.to_str().unwrap().to_owned());
        let store = &self.server.store;
        store.write_outside(&space, "settings.json", SETTINGS.as_bytes().to_vec());
        store.write_outside(
            &space,
            &format!("panels/{id}/panel.json"),
            PANEL.as_bytes().to_vec(),
        );
    }

    /// A second space with its own terminal.
    fn second_space(&self) -> PathBuf {
        let other = self.server.dir.path().canonicalize().unwrap().join("other");
        fs::create_dir_all(other.join(".git")).unwrap();
        self.server.spawn_terminal_in(&other);
        self.server.wait_listed(&other);
        other
    }

    /// `panel_status` of `id` in `space` once the panel has a manifest.
    fn status(&self, space: &Path, id: &str) -> Value {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            if let Ok(mut channel) = Channel::open(self.socket(), space.to_str().unwrap()) {
                if let Ok(reply) = channel.call("panel_status", json!({ "panel": id })) {
                    if !reply.is_error && reply.body["trust"].is_object() {
                        return reply.body;
                    }
                }
            }
            assert!(Instant::now() < deadline, "panel {id} never had a manifest");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn trust_file(&self) -> Option<TrustFile> {
        fs::read(self.cfg.join("trust.json"))
            .ok()
            .map(|bytes| parse_trust_file(&bytes).unwrap())
    }

    fn run(&self, action: &TrustAction, project: Option<&Path>, answer: bool) -> Outcome {
        trust(
            action,
            project,
            self.socket(),
            &self.cfg,
            &mut Scripted::answering(answer),
        )
    }
}

fn approve(hash: &str) -> TrustAction {
    TrustAction::Approve(hash.to_owned())
}

#[test]
fn list_shows_pending_manifests_with_inputs_and_levels() {
    let world = World::start();
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let outcome = world.run(&TrustAction::List, Some(world.space()), false);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    let space = world.space();
    let plugin_hash = status["plugin"]["hash"].as_str().unwrap();
    let expected = format!(
        "space: {}\n\
         p1: untrusted, jira@1/proj\n  \
         plugin: jira 1.2.0 for this host, plugin hash {plugin_hash}\n  \
         capabilities: cli jira-search\n  \
         paging: none\n  \
         kind: none\n  \
         reads: none\n  \
         params:\n    \
         limit = 100 (default)\n    \
         project = \"PROJ\" (setting jira.project)\n  \
         space settings read:\n    \
         jira.project = \"PROJ\" (not approved yet)\n  \
         manifest hash: {hash}\n",
        space.display()
    );
    assert_eq!(outcome.out, expected);
}

#[test]
fn list_without_project_covers_every_listed_space() {
    let world = World::start();
    let other = world.second_space();
    world.panel(world.space(), "p1");
    world.panel(&other, "p2");
    world.status(world.space(), "p1");
    world.status(&other, "p2");
    let outcome = world.run(&TrustAction::List, None, false);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    let first = outcome.out.find("p1: untrusted").unwrap();
    let second = outcome.out.find("p2: untrusted").unwrap();
    let (work, rest) = (world.space().to_str().unwrap(), other.to_str().unwrap());
    let headers = (
        outcome.out.find(&format!("space: {work}\n")).unwrap(),
        outcome.out.find(&format!("space: {rest}\n")).unwrap(),
    );
    // "other" sorts before "work": byte order of the space ids.
    assert!(rest < work);
    assert!(headers.1 < second && second < headers.0 && headers.0 < first);
    assert!(outcome.out.contains("\n\nspace: "));
}

/// A folder inside a listed space isn't a space: the daemon would answer for the listed space
/// holding it, as it does an agent's working directory. `--project` names that folder, so the
/// trust calls report it unlisted rather than list the enclosing space's panels under its name.
#[test]
fn a_project_the_daemon_doesnt_list_is_reported_not_its_enclosing_space() {
    let world = World::start();
    world.panel(world.space(), "p1");
    world.status(world.space(), "p1");
    let inner = world.space().join("child");
    fs::create_dir_all(&inner).unwrap();
    let before = fs::read(world.cfg.join("trust.json")).ok();
    for action in [TrustAction::List, approve(&"ab".repeat(32))] {
        let outcome = world.run(&action, Some(&inner), false);
        assert_ne!(outcome.code, 0, "{action:?}");
        assert_eq!(
            outcome.err,
            format!(
                "combine: the daemon lists no space at {}\n",
                inner.display()
            ),
            "{action:?}"
        );
        assert!(!outcome.out.contains("p1"), "{}", outcome.out);
    }
    assert_eq!(fs::read(world.cfg.join("trust.json")).ok(), before);
}

#[test]
fn approve_finds_the_hash_in_any_listed_space() {
    let world = World::start();
    let other = world.second_space();
    world.panel(&other, "p2");
    let status = world.status(&other, "p2");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let outcome = world.run(&approve(hash), None, true);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(outcome.out, format!("approved {hash}\n"));
    let file = world.trust_file().unwrap();
    assert_eq!(file.approval(hash).unwrap().panel, "p2");
}

#[test]
fn approve_records_the_manifests_space_and_settings() {
    let world = World::start();
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(hash),
        Some(world.space()),
        world.socket(),
        &world.cfg,
        &mut confirm,
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    let manifest: Value =
        serde_json::from_str(status["trust"]["manifest"].as_str().unwrap()).unwrap();
    let file = world.trust_file().unwrap();
    let record = file.approval(hash).unwrap();
    assert_eq!(record.space, manifest["space"].as_str().unwrap());
    assert_eq!(record.origin, Origin::User);
    assert_eq!(record.panel, "p1");
    assert_eq!(
        record.settings,
        BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))])
    );
    let mode = fs::metadata(world.cfg.join("trust.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    assert!(confirm.shown[0].contains(&format!("  space: {}\n", record.space)));
    assert!(confirm.shown[0].ends_with(&format!("  manifest hash: {hash}\n")));
}

#[test]
fn approve_shows_the_installed_plugins_mcp_declarations_and_records_the_exact_hash() {
    let plugin = PLUGIN.replace(
        r#""cli":["jira-search"]"#,
        r#""cli":["jira-search"],"mcp":["jira/search","jira/Issue.Read"]"#,
    );
    let world = World::with_plugin(&plugin);
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    assert_eq!(status["trust"]["state"], "untrusted");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let text = status["trust"]["manifest"].as_str().unwrap();
    let without_mcp = text.replace(r#""mcp":["jira/Issue.Read","jira/search"]"#, r#""mcp":[]"#);
    assert_ne!(sha256_hex(&without_mcp), hash);

    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(hash),
        Some(world.space()),
        world.socket(),
        &world.cfg,
        &mut confirm,
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(outcome.out, format!("approved {hash}\n"));
    assert_eq!(confirm.shown.len(), 1);
    assert!(confirm.shown[0]
        .contains("\n  capabilities: cli jira-search; mcp jira/Issue.Read, jira/search\n"));
    assert!(confirm.shown[0].ends_with(&format!("  manifest hash: {hash}\n")));
    let trust = world.trust_file().unwrap();
    assert_eq!(trust.manifests().len(), 1);
    assert_eq!(trust.approval(hash).unwrap().origin, Origin::User);
    assert!(!world.cfg.join("settings.json").exists());
}

/// A stand-in daemon with one space and one panel whose answers a test chooses.
struct Stub {
    socket: PathBuf,
    _dir: ShortTempDir,
}

struct StubPanel {
    hash: String,
    manifest: String,
    status_params: Value,
    /// The `ref` the status gives, whatever the manifest says.
    reference: &'static str,
    /// Whether `list_panels` says its list was cut.
    truncated: bool,
}

impl Stub {
    fn start(panel: Option<StubPanel>, refuse: bool) -> Stub {
        let dir = ShortTempDir::new();
        let socket = dir.sock("stub.sock");
        let listener = UnixListener::bind(&socket).unwrap();
        let panel = panel.map(Arc::new);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let panel = panel.clone();
                std::thread::spawn(move || serve(stream, panel, refuse));
            }
        });
        Stub { socket, _dir: dir }
    }
}

fn serve(stream: std::os::unix::net::UnixStream, panel: Option<Arc<StubPanel>>, refuse: bool) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    let mut writer = stream;
    if daemon_handshake(&mut reader, &mut writer, &HostId("stub".into())).is_err() {
        return;
    }
    while let Ok(Some(message)) = read_message::<ClientMessage, _>(&mut reader) {
        let reply = match message {
            ClientMessage::WatchTerminals(watch) => DaemonMessage::Terminals(Terminals {
                request: Some(watch.request),
                terminals: Vec::new(),
                spaces: vec![SpaceInfo {
                    id: "/stub/space".to_owned(),
                    kind: SpaceKind::Folder,
                    terminals: Vec::new(),
                    name: "space".to_owned(),
                    sessions: Vec::new(),
                }],
                backend: BackendInfo {
                    id: "stub".to_owned(),
                    instance: None,
                    version: None,
                },
                daemon_version: None,
            }),
            ClientMessage::McpOpen(open) if refuse => DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::InvalidRequest,
                message: "all 16 MCP connections are in use".to_owned(),
                request: Some(open.request),
                attachment: None,
            }),
            ClientMessage::McpOpen(open) => DaemonMessage::McpOpened(McpOpened {
                request: open.request,
                space: "/stub/space".to_owned(),
            }),
            ClientMessage::Mcp(Mcp { message }) => {
                let call: Value = serde_json::from_str(message.as_str()).unwrap();
                let body = stub_tool(call["params"]["name"].as_str().unwrap(), panel.as_deref());
                let text = json!({"jsonrpc": "2.0", "id": call["id"], "result": {
                    "isError": false,
                    "content": [{"type": "text", "text": body.to_string()}]}});
                DaemonMessage::Mcp(Mcp {
                    message: JsonRpcMessage::new(text.to_string()).unwrap(),
                })
            }
            _ => continue,
        };
        if write_message(&mut writer, &reply).is_err() {
            return;
        }
    }
}

fn stub_tool(tool: &str, panel: Option<&StubPanel>) -> Value {
    let panel = panel.unwrap();
    let mut shown = json!({
        "panel": "p1",
        "plugin": {"ref": panel.reference},
        "params": panel.status_params,
        "trust": {"state": "untrusted", "manifest_hash": panel.hash,
                  "origin": null, "unapproved_settings": []},
    });
    if tool == "panel_status" {
        shown["trust"]["manifest"] = json!(panel.manifest);
        shown
    } else {
        json!({"space": "/stub/space", "panels": [shown], "truncated": panel.truncated})
    }
}

fn stub_manifest() -> String {
    r#"{"capabilities":{"cli":[],"mcp":[]},"kind":null,"paging":null,"panel_type":"proj","params":{"limit":100},"plugin":{"hash":"aaaa","name":"jira","release":"1.2.0","scope":"host"},"reads":[],"settings":{},"space":"/stub/space","version":2}"#.to_owned()
}

fn stub_panel(manifest: String, hash: String, limit: i64) -> StubPanel {
    StubPanel {
        hash,
        manifest,
        status_params: json!([{"name": "limit", "value": limit, "from": "default", "setting": null}]),
        reference: "jira@1/proj",
        truncated: false,
    }
}

#[test]
fn approve_says_the_search_was_incomplete_when_the_list_was_cut() {
    let manifest = stub_manifest();
    let mut panel = stub_panel(manifest.clone(), sha256_hex(&manifest), 100);
    panel.truncated = true;
    let stub = Stub::start(Some(panel), false);
    let cfg = ShortTempDir::new();
    let other = "ef".repeat(32);
    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(&other),
        None,
        &stub.socket,
        cfg.path(),
        &mut confirm,
    );
    assert_eq!(outcome.code, 2, "{}", outcome.err);
    assert_eq!(
        outcome.err,
        format!(
            "combine: no panel the daemon listed has the execution manifest {other}, but its list of the panels in /stub/space was cut to fit one frame, so the search is incomplete; nothing was approved. If the panel is in another project, name it with --project\n"
        )
    );
    assert!(confirm.shown.is_empty());
    assert!(!cfg.path().join("trust.json").exists());
}

#[test]
fn the_confirmation_shows_the_panel_type_and_paging_from_the_hashed_manifest() {
    let manifest = stub_manifest().replace(
        r#""paging":null"#,
        r#""paging":{"key":"/ref","mode":"snapshot"}"#,
    );
    let hash = sha256_hex(&manifest);
    let mut panel = stub_panel(manifest, hash.clone(), 100);
    // The status names another panel type: only the hashed manifest is shown.
    panel.reference = "jira@1/list";
    let stub = Stub::start(Some(panel), false);
    let cfg = ShortTempDir::new();
    let mut confirm = Scripted::answering(false);
    let outcome = trust(
        &approve(&hash),
        None,
        &stub.socket,
        cfg.path(),
        &mut confirm,
    );
    assert_eq!(outcome.code, 1, "{}", outcome.err);
    assert_eq!(
        confirm.shown,
        [format!(
            "p1: untrusted, jira@1/proj\n  \
             space: /stub/space\n  \
             plugin: jira 1.2.0 for this host, plugin hash aaaa\n  \
             capabilities: none\n  \
             paging: mode \"snapshot\", key \"/ref\"\n  \
             kind: none\n  \
             reads: none\n  \
             params:\n    \
             limit = 100 (default)\n  \
             space settings read: none\n  \
             manifest hash: {hash}\n"
        )]
    );
}

#[test]
fn approve_shows_and_verifies_a_v2_manifest_with_kind_and_reads() {
    let contract = "ab".repeat(32);
    let manifest = stub_manifest()
        .replace(
            r#""kind":null"#,
            &format!(
                r#""kind":{{"contract":"{contract}","id":"acme/list","major":1,"paging":{{"key":"/ref","mode":"snapshot"}},"record":"combine/issue@1","selection":{{"reads":"selected_pr","schema":{{"type":"object"}},"sets":"selected_issue","value":"/ref"}}}}"#
            ),
        )
        .replace(
            r#""reads":[]"#,
            r#""reads":[{"key":"selected_pr","kind":null,"schema":null,"value":null},{"key":"selected_issue","kind":"jira@2/detail","schema":{"type":"object"},"value":"/ref"}]"#,
        )
        .replace(
            r#""cli":[],"mcp":[]"#,
            r#""cli":["jira-search"],"mcp":["gh/pr_list"]"#,
        );
    let hash = sha256_hex(&manifest);
    let stub = Stub::start(Some(stub_panel(manifest, hash.clone(), 100)), false);
    let cfg = ShortTempDir::new();
    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(&hash),
        None,
        &stub.socket,
        cfg.path(),
        &mut confirm,
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert_eq!(
        confirm.shown,
        [format!(
            "p1: untrusted, jira@1/proj\n  \
             space: /stub/space\n  \
             plugin: jira 1.2.0 for this host, plugin hash aaaa\n  \
             capabilities: cli jira-search; mcp gh/pr_list\n  \
             paging: none\n  \
             kind: acme@1/list, contract hash {contract}\n    \
             record: \"combine/issue@1\"\n    \
             selection: {{\"reads\":\"selected_pr\",\"schema\":{{\"type\":\"object\"}},\"sets\":\"selected_issue\",\"value\":\"/ref\"}}\n    \
             paging: mode \"snapshot\", key \"/ref\"\n  \
             reads:\n    \
             selected_pr (the kind's default)\n    \
             selected_issue from jira@2/detail, value \"/ref\", schema {{\"type\":\"object\"}}\n  \
             params:\n    \
             limit = 100 (default)\n  \
             space settings read: none\n  \
             manifest hash: {hash}\n"
        )]
    );
    let file = parse_trust_file(&fs::read(cfg.path().join("trust.json")).unwrap()).unwrap();
    assert_eq!(file.approval(&hash).unwrap().origin, Origin::User);
}

#[test]
fn a_page_says_it_runs_code() {
    let manifest = stub_manifest()
        .replace(r#""kind":null"#, r#""kind":null,"page":true"#)
        .replace(
            r#""reads":[]"#,
            r#""reads":[{"key":"day","kind":null,"schema":null,"value":null}]"#,
        );
    let hash = sha256_hex(&manifest);
    let start = |manifest: &str, hash: &str| {
        Stub::start(
            Some(stub_panel(manifest.to_owned(), hash.to_owned(), 100)),
            false,
        )
    };
    let stub = start(&manifest, &hash);
    let cfg = ShortTempDir::new();
    let shown = format!(
        "p1: untrusted, jira@1/proj\n  \
         space: /stub/space\n  \
         plugin: jira 1.2.0 for this host, plugin hash aaaa\n  \
         page: {PAGE_LINE}\n  \
         capabilities: none\n  \
         paging: none\n  \
         kind: none\n  \
         reads:\n    \
         day (the loader runs again for it)\n  \
         params:\n    \
         limit = 100 (default)\n  \
         space settings read: none\n  \
         manifest hash: {hash}\n"
    );
    let mut confirm = Scripted::answering(false);
    let action = approve(&hash);
    trust(&action, None, &stub.socket, cfg.path(), &mut confirm);
    assert_eq!(confirm.shown, [shown]);
    let action = TrustAction::List;
    let listed = trust(&action, None, &stub.socket, cfg.path(), &mut confirm);
    assert!(listed.out.contains(PAGE_LINE), "{}", listed.out);

    // Anything but `true` is no text the daemon writes, and nothing it can approve.
    let odd = manifest.replace(r#""page":true"#, r#""page":false"#);
    let hash = sha256_hex(&odd);
    let stub = start(&odd, &hash);
    let mut confirm = Scripted::answering(true);
    let action = approve(&hash);
    let outcome = trust(&action, None, &stub.socket, cfg.path(), &mut confirm);
    assert_ne!(outcome.code, 0);
    assert!(confirm.shown.is_empty());
}

#[test]
fn list_shows_the_hash_of_the_manifest_text_not_the_status() {
    let manifest = stub_manifest();
    let hash = sha256_hex(&manifest);
    // The status names another hash: only the manifest text's own is shown.
    let other = "cd".repeat(32);
    let stub = Stub::start(Some(stub_panel(manifest, other.clone(), 100)), false);
    let cfg = ShortTempDir::new();
    let outcome = trust(
        &TrustAction::List,
        None,
        &stub.socket,
        cfg.path(),
        &mut Scripted::answering(false),
    );
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    assert!(
        outcome.out.ends_with(&format!("  manifest hash: {hash}\n")),
        "{}",
        outcome.out
    );
    assert!(!outcome.out.contains(&other), "{}", outcome.out);
}

#[test]
fn a_manifest_with_a_field_the_confirmation_doesnt_show_is_refused() {
    for manifest in [
        stub_manifest().replace(
            r#""reads":[]"#,
            r#""reads":[{"key":"k","kind":null,"schema":null,"value":"/x"}]"#,
        ),
        stub_manifest().replace(r#""version":2"#, r#""version":2,"zz":true"#),
        stub_manifest()
            .replace(r#""version":2"#, r#""version":1"#)
            .replace(r#""kind":null,"#, "")
            .replace(r#""reads":[],"#, r#""selection":null,"#),
        stub_manifest().replace(r#""scope":"host""#, r#""scope":"host","extra":1"#),
    ] {
        let hash = sha256_hex(&manifest);
        let stub = Stub::start(Some(stub_panel(manifest, hash.clone(), 100)), false);
        let cfg = ShortTempDir::new();
        let mut confirm = Scripted::answering(true);
        let outcome = trust(
            &approve(&hash),
            None,
            &stub.socket,
            cfg.path(),
            &mut confirm,
        );
        assert_eq!(outcome.code, 2, "{}", outcome.err);
        assert_eq!(
            outcome.err,
            format!(
                "combine: the daemon's manifest for {hash} holds something approve can't show; nothing was approved\n"
            )
        );
        assert!(confirm.shown.is_empty());
        assert!(!cfg.path().join("trust.json").exists());
    }
}

#[test]
fn approve_refuses_when_the_status_disagrees_with_the_manifest() {
    let manifest = stub_manifest();
    let hash = sha256_hex(&manifest);
    let stub = Stub::start(Some(stub_panel(manifest, hash.clone(), 7)), false);
    let cfg = ShortTempDir::new();
    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(&hash),
        None,
        &stub.socket,
        cfg.path(),
        &mut confirm,
    );
    assert_eq!(outcome.code, 2);
    assert_eq!(
        outcome.err,
        format!(
            "combine: the daemon's panel status doesn't match the manifest for {hash}; nothing was approved\n"
        )
    );
    assert!(confirm.shown.is_empty());
    assert!(!cfg.path().join("trust.json").exists());
}

#[test]
fn a_refused_tools_channel_exits_2() {
    let stub = Stub::start(None, true);
    let cfg = ShortTempDir::new();
    for action in [TrustAction::List, approve(&"ab".repeat(32))] {
        let outcome = trust(
            &action,
            None,
            &stub.socket,
            cfg.path(),
            &mut Scripted::answering(true),
        );
        assert_eq!(outcome.code, 2, "{action:?}");
        assert_eq!(
            outcome.err,
            "combine: can't open a tools channel on the Combine daemon: all 16 MCP connections are in use\n"
        );
        assert_eq!(outcome.out, "");
    }
    assert!(!cfg.path().join("trust.json").exists());
}

#[test]
fn approve_verifies_the_manifest_text_against_its_hash() {
    let manifest = stub_manifest();
    let wrong = "cd".repeat(32);
    let stub = Stub::start(Some(stub_panel(manifest, wrong.clone(), 100)), false);
    let cfg = ShortTempDir::new();
    let mut confirm = Scripted::answering(true);
    let outcome = trust(
        &approve(&wrong),
        None,
        &stub.socket,
        cfg.path(),
        &mut confirm,
    );
    assert_eq!(outcome.code, 2);
    assert_eq!(
        outcome.err,
        format!(
            "combine: the daemon's manifest for {wrong} doesn't hash to it; nothing was approved\n"
        )
    );
    assert!(confirm.shown.is_empty());
    assert!(!cfg.path().join("trust.json").exists());
}

#[test]
fn a_declined_approval_writes_nothing() {
    let world = World::start();
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let before = fs::read(world.cfg.join("trust.json")).unwrap();
    let outcome = world.run(&approve(hash), Some(world.space()), false);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        "combine: not approved; trust.json is unchanged\n"
    );
    assert_eq!(fs::read(world.cfg.join("trust.json")).unwrap(), before);
}

#[test]
fn approve_without_a_terminal_exits_2() {
    let world = World::start();
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    let before = fs::read(world.cfg.join("trust.json")).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_combine"))
        .env_clear()
        .env("HOME", world.cfg.parent().unwrap())
        .args(["trust", "approve", hash, "--project"])
        .arg(world.space())
        .arg("--socket")
        .arg(world.socket())
        .arg("--config")
        .arg(world.cfg.join("daemon.json"))
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2));
    assert_eq!(
        String::from_utf8_lossy(&output.stderr),
        "combine: approve asks on a terminal, and none is attached: run it in your own shell\n"
    );
    assert_eq!(fs::read(world.cfg.join("trust.json")).unwrap(), before);
}

#[test]
fn an_unknown_hash_exits_1() {
    let world = World::start();
    world.panel(world.space(), "p1");
    world.status(world.space(), "p1");
    let hash = "f".repeat(64);
    let outcome = world.run(&approve(&hash), Some(world.space()), true);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        format!(
            "combine: no panel in {} has the execution manifest {hash}\n",
            world.space().display()
        )
    );
    let outcome = world.run(&approve(&hash), None, true);
    assert_eq!(outcome.code, 1);
    assert_eq!(
        outcome.err,
        format!(
            "combine: no panel in any space the daemon lists has the execution manifest {hash}\n"
        )
    );
}

#[test]
fn an_unreachable_daemon_exits_2() {
    let dir = ShortTempDir::new();
    let socket = dir.path().join("none.sock");
    for action in [TrustAction::List, approve(&"ab".repeat(32))] {
        let outcome = trust(
            &action,
            None,
            &socket,
            dir.path(),
            &mut Scripted::answering(true),
        );
        assert_eq!(outcome.code, 2);
        assert!(
            outcome
                .err
                .starts_with("combine: can't reach the Combine daemon: "),
            "{}",
            outcome.err
        );
    }
}

#[test]
fn approve_records_the_hash_and_the_panel_runs() {
    let world = World::start();
    world.panel(world.space(), "p1");
    let status = world.status(world.space(), "p1");
    let hash = status["trust"]["manifest_hash"].as_str().unwrap();
    assert_eq!(world.engine.runs(), 0);
    let outcome = world.run(&approve(hash), Some(world.space()), true);
    assert_eq!((outcome.code, outcome.err.as_str()), (0, ""));
    world.trust.reread();
    assert!(world.engine.wait_for_runs(1));
    let after = world.status(world.space(), "p1");
    assert_eq!(after["trust"]["state"], "approved");
    assert_eq!(after["trust"]["origin"], "user");
    let again = world.run(&approve(hash), Some(world.space()), true);
    assert_eq!(again.out, format!("{hash} is already approved\n"));
}

/// A page record of trust.json.
fn page(space: &str, panel: &str, grant: PageGrant) -> PageRecord {
    PageRecord {
        space: space.to_owned(),
        panel: panel.to_owned(),
        folder: "1a2b-3c".to_owned(),
        origin: Origin::User,
        grant,
        hosts: PageHosts::parse(&["api.example.com".to_owned()]).unwrap(),
        version: "a".repeat(64),
        key: "b".repeat(64),
        at_ms: 1,
    }
}

/// `combine trust` with trust.json holding `pages`, and no daemon.
fn with_pages(
    pages: Vec<PageRecord>,
) -> (ShortTempDir, impl Fn(TrustAction, Option<&Path>) -> Outcome) {
    let dir = ShortTempDir::new();
    let cfg = dir.path().to_path_buf();
    let mut file = TrustFile::empty();
    for page in pages {
        file = file.with_page(page);
    }
    fs::write(cfg.join("trust.json"), file.encode()).unwrap();
    (dir, move |action, project: Option<&Path>| {
        let socket = cfg.join("none.sock");
        trust(
            &action,
            project,
            &socket,
            &cfg,
            &mut Scripted::answering(false),
        )
    })
}

#[test]
fn list_shows_the_saved_approvals_of_web_pages_with_no_daemon_too() {
    let mut made = page("/w/one", "map", PageGrant::Changes);
    made.origin = Origin::Agent;
    made.hosts = PageHosts::Any;
    let (_dir, run) = with_pages(vec![
        page("/w/two", "docs", PageGrant::Version),
        made,
        page("/w/two", "gone", PageGrant::Revoked),
    ]);
    let listed = run(TrustAction::List, None);
    assert_eq!(listed.code, 2, "there is no daemon to list the panels");
    assert_eq!(
        listed.out,
        "\nmap: saved approval of a web page, for a page made here by an agent, with its later changes\n  space: /w/one\n  sites: every site\n\ndocs: saved approval of a web page, for one version, given by you\n  space: /w/two\n  sites: api.example.com\n"
    );
}

#[test]
fn revoke_takes_one_page_back_and_keeps_its_key() {
    let (dir, run) = with_pages(vec![
        page("/w/one", "map", PageGrant::Changes),
        page("/w/two", "map", PageGrant::Version),
        page("/w/two", "docs", PageGrant::Version),
    ]);
    let read = || parse_trust_file(&fs::read(dir.path().join("trust.json")).unwrap()).unwrap();
    let grant = |space: &str, panel: &str| read().page(space, panel).unwrap().grant;

    let both = run(TrustAction::Revoke("map".into()), None);
    assert_eq!(both.code, 1);
    assert!(both.err.contains("name one with --project"), "{}", both.err);
    let none = run(TrustAction::Revoke("nope".into()), None);
    assert_eq!(none.code, 1);
    assert_eq!(grant("/w/one", "map"), PageGrant::Changes);

    // Neither project folder exists here.
    let one = run(TrustAction::Revoke("map".into()), Some(Path::new("/w/one")));
    assert_eq!((one.code, one.err.as_str()), (0, ""));
    assert_eq!(one.out, "revoked the web page map in /w/one in trust.json; a running daemon closes it once it sees the change\n");
    assert_eq!(grant("/w/one", "map"), PageGrant::Revoked);
    assert_eq!(grant("/w/two", "map"), PageGrant::Version);
    assert_eq!(read().page("/w/one", "map").unwrap().key, "b".repeat(64));

    assert_eq!(run(TrustAction::Revoke("docs".into()), None).code, 0);
    assert_eq!(run(TrustAction::Revoke("docs".into()), None).code, 1);
}

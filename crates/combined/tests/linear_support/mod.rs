#![cfg(feature = "test-support")]
//! The installed Linear plugin in a private daemon, with a scripted loopback HTTPS peer.

#[path = "../daemon_support/mcp_https.rs"]
mod mcp_https;

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{
    ApprovePanel, ClientMessage, DaemonMessage, ExecutionManifest, GetExecutionManifest,
    GetPanelResult, PageRequestedOutcome, PanelResult, PanelState, PanelSummary, RequestId,
    RequestPage, SelectionJson, SelectionReason, SelectionSetOutcome, SetSelection,
};
use combined::adapters::fs::{host_trust::FsHostTrust, project_dirs::FsProjectDirs};
use combined::adapters::loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine};
use combined::adapters::sources::{HttpsFixture, ManagedMcpRunner, McpBroker};
use combined::core::{LastRun, SourceBroker, SourceParts};
use combined::model::{
    parse_host_settings, parse_plugin_manifest, plugin_hash, ContentHash, EntryState,
    PluginInstall, Scope, SelectionContext, SpaceId, TrustFile,
};
use combined::ports::{
    HostTrust, LoaderEngine, LoaderEngineError, LoaderRequest, LoaderRun, McpProcess,
    McpProcessLaunch, McpProcessSpawner, McpSpawnFailure, McpTool, RunFence,
    ScheduledLoaderRequest, ScheduledLoaderRun, SettingsWatch,
};
use combined::testing::{
    FakeMonotonic, FakeSourceRunner, FakeWallClock, FixedSettings, ShortTempDir, WireClient,
};
pub use mcp_https::Reply;
use mcp_https::{HttpsServer, Request, CA_PEM};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::runtime::{Builder, Runtime};

use crate::panel_support::{
    rewatch_panels, watch_panels, PanelRig, PanelServerConfig, ANSWER_WAIT,
};

pub const LIST_PANEL: &str = "linear@1/issue-list";
pub const DETAIL_PANEL: &str = "linear@1/issue-detail";
pub const BEARER: &str = "combine-linear-fixture-bearer";
pub const PEER_SECRET: &str = "fixture-private-peer-message";
const BEARER_ENV: &str = "COMBINE_TEST_LINEAR_BEARER";
const MISSING_ENV: &str = "COMBINE_TEST_LINEAR_NO_BEARER";

// The dummy key exists only in this test's subprocess, even with the suite running in parallel.
pub fn with_bearer(test: &str) -> bool {
    if std::env::var(BEARER_ENV).as_deref() == Ok(BEARER) {
        return true;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--test-threads=4"])
        .env(BEARER_ENV, BEARER)
        .env_remove(MISSING_ENV)
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && stdout.contains("1 passed"),
        "{test} subprocess failed: {stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    false
}

pub fn shipped_plugins(names: &[&str]) -> (ShortTempDir, Arc<FsHostTrust>) {
    let config = ShortTempDir::new();
    let mut file = TrustFile::empty();
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins");
    for name in names {
        let files: Vec<_> = fs::read_dir(root.join(name))
            .unwrap()
            .map(|entry| {
                let entry = entry.unwrap();
                let name = entry.file_name().into_string().unwrap();
                (name, fs::read(entry.path()).unwrap())
            })
            .collect();
        let refs: Vec<_> = files
            .iter()
            .map(|(name, bytes)| (name.as_str(), bytes.as_slice()))
            .collect();
        let hash = plugin_hash(&refs);
        let folder = config.path().join("plugins").join(&hash);
        fs::create_dir_all(&folder).unwrap();
        let manifest = parse_plugin_manifest(
            refs.iter()
                .find(|(name, _)| *name == "plugin.json")
                .unwrap()
                .1,
        )
        .unwrap();
        assert_eq!(manifest.name.as_str(), *name);
        for (path, bytes) in files {
            fs::write(folder.join(path), bytes).unwrap();
        }
        file = file
            .with_install(PluginInstall {
                scope: Scope::Host,
                name: manifest.name,
                release: manifest.release,
                hash,
                at_ms: 1,
            })
            .unwrap();
    }
    fs::write(config.path().join("trust.json"), file.encode()).unwrap();
    let trust = FsHostTrust::unwatched_checked(
        config.path(),
        Arc::new(|_: &str| {}),
        combined::wiring::loader::build_view_check(),
    );
    let snapshot = trust.current();
    assert_eq!(snapshot.plugins.len(), names.len());
    for plugin in snapshot.plugins.iter() {
        assert_eq!(plugin.approved.as_ref().unwrap().hash, plugin.install.hash);
    }
    (config, trust)
}

struct NeverSpawn;

impl McpProcessSpawner for NeverSpawn {
    fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
        panic!("the Linear fixture only uses HTTPS");
    }
}

pub enum Answer {
    Result(Value),
    HeldResult(Value, tokio::sync::watch::Receiver<bool>),
    Http(Reply),
}

impl From<Value> for Answer {
    fn from(value: Value) -> Self {
        Self::Result(value)
    }
}

struct ObservedEngine {
    engine: QuickJsLoaderEngine,
    dispatches: Arc<AtomicUsize>,
    done: mpsc::Sender<(Option<SelectionContext>, LoaderRun)>,
}

#[async_trait::async_trait]
impl LoaderEngine for ObservedEngine {
    async fn run(&self, _: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        panic!("the installed plugin must run through the scheduler");
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        self.dispatches.fetch_add(1, Ordering::Relaxed);
        let selection = request.loader.selection.clone();
        let run = self.engine.run_scheduled(space, request, fence).await?;
        let _ = self.done.send((selection, run.clone().into_run()));
        Ok(run)
    }
}

pub struct Rig {
    pub panel: PanelRig,
    pub trust: Arc<FsHostTrust>,
    pub client: WireClient,
    host: Arc<FixedSettings>,
    server: HttpsServer,
    replies: Arc<Mutex<VecDeque<Answer>>>,
    requests_seen: usize,
    dispatches: Arc<AtomicUsize>,
    done: mpsc::Receiver<(Option<SelectionContext>, LoaderRun)>,
    request: u64,
    _config: ShortTempDir,
    runtime: Runtime,
}

/// The `timeout_ms` of the server definition the plugin ships.
pub fn shipped_timeout() -> u64 {
    let sources = include_str!("../../../../plugins/linear/sources.json");
    let sources: Value = serde_json::from_str(sources).unwrap();
    sources["mcp"][0]["server"]["timeout_ms"].as_u64().unwrap()
}

impl Rig {
    pub fn start(values: Value) -> Self {
        let runtime = Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let replies = Arc::new(Mutex::new(VecDeque::new()));
        let queue = replies.clone();
        let server = runtime.block_on(HttpsServer::start(move |request| {
            let queue = queue.clone();
            async move {
                match request.rpc_method() {
                    Some("initialize") => Reply::json(request.initialize()),
                    Some("notifications/initialized") => Reply::status("202 Accepted"),
                    Some("tools/call") => match queue.lock().unwrap().pop_front() {
                        Some(Answer::Result(value)) => Reply::json(request.respond(value)),
                        Some(Answer::HeldResult(value, hold)) => {
                            let mut reply = Reply::json(request.respond(value));
                            reply.hold = Some(hold);
                            reply
                        }
                        Some(Answer::Http(reply)) => reply,
                        None => Reply::status("500 Unexpected tool call"),
                    },
                    _ => Reply::status("405 Method Not Allowed"),
                }
            }
        }));
        let host = Arc::new(FixedSettings::new());
        let runner = ManagedMcpRunner::new(None, Arc::new(NeverSpawn))
            .with_https_fixture(HttpsFixture::new(&server.uri, CA_PEM).unwrap());
        let wall = Arc::new(FakeWallClock::new(crate::panel_support::START_WALL_MS));
        let broker = Arc::new(SourceBroker::new(SourceParts {
            settings: host.clone(),
            runner: Arc::new(FakeSourceRunner::new()),
            mcp_runner: Arc::new(runner),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(FakeMonotonic::new(0)),
            wall: wall.clone(),
        }));
        let mcp = Arc::new(McpBroker::new(&broker));
        let engine = QuickJsLoaderEngine::start_with_mcp(
            EngineShape::loaders_with(LoaderLimits::default()),
            wall,
            broker,
            mcp,
            runtime.handle().clone(),
        );
        let (send, done) = mpsc::channel();
        let dispatches = Arc::new(AtomicUsize::new(0));
        let (_config, trust) = shipped_plugins(&["linear"]);
        let panel = PanelRig::with_config(PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(ObservedEngine {
                engine,
                dispatches: dispatches.clone(),
                done: send,
            })),
            ..PanelServerConfig::default()
        });
        panel.store.write_outside(
            &panel.space,
            "settings.json",
            json!({"version":1,"settings":values})
                .to_string()
                .into_bytes(),
        );
        panel.spawn_terminal();
        let mut client = panel.client();
        watch_panels(&mut client, &panel.space, 1);
        let rig = Self {
            panel,
            trust,
            client,
            host,
            server,
            replies,
            requests_seen: 0,
            dispatches,
            done,
            request: 1,
            _config,
            runtime,
        };
        rig.grant(&["list_issues"], shipped_timeout(), false, false);
        rig
    }

    pub fn grant(&self, tools: &[&str], timeout: u64, stale: bool, missing_bearer: bool) {
        let env = if missing_bearer {
            MISSING_ENV
        } else {
            BEARER_ENV
        };
        let mut text = json!({"version":1,"mcp":{"servers":[{
            "label":"linear","transport":"http","url":self.server.uri,
            "bearer_env":env,"timeout_ms":timeout,"ttl_ms":0
        }]}});
        let parsed = parse_host_settings(&text.to_string()).unwrap();
        let hash = parsed
            .mcp()
            .server("linear")
            .unwrap()
            .definition_hash
            .clone();
        assert_eq!(hash, sha256(&text["mcp"]["servers"][0].to_string()));
        if stale {
            text["mcp"]["servers"][0]["ttl_ms"] = json!(1);
        }
        text["mcp"]["approvals"]["linear"] = json!({"hash":hash,"tools":tools});
        self.host.set_text(&text.to_string()).unwrap();
        let snapshot = self.host.current();
        let mcp = snapshot.settings.mcp();
        let server = mcp.server("linear").unwrap();
        assert_eq!(mcp.approvals()["linear"].hash, hash);
        assert_eq!(server.definition_hash == hash, !stale);
        assert_eq!(
            mcp.state(server),
            if stale {
                EntryState::Changed
            } else {
                EntryState::Approved
            }
        );
        let expected = if stale { &[][..] } else { tools };
        assert_eq!(mcp.effective_tools(server), expected);
        for tool in ["list_issues", "get_issue", "list_comments", "List_issues"] {
            let grant = self.host.mcp_grant(&McpTool::new("linear", tool).unwrap());
            assert_eq!(grant.is_some(), expected.contains(&tool));
            if let Some(grant) = grant {
                assert_eq!(grant.server().definition_hash, hash);
            }
        }
    }

    pub fn write_panel(&self, id: &str, reference: &str, params: Value) {
        self.panel.store.write_outside(
            &self.panel.space,
            &format!("panels/{id}/panel.json"),
            json!({"version":1,"plugin":reference,"title":"Issues","params":params})
                .to_string()
                .into_bytes(),
        );
    }

    pub fn manifest(&mut self, id: &str) -> ExecutionManifest {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request,
                space: self.panel.space.0.clone(),
                panel: id.to_owned(),
            }));
        let DaemonMessage::ExecutionManifest(manifest) = self.answer(request) else {
            panic!("{id} has no execution manifest");
        };
        assert_eq!(manifest.manifest_hash, sha256(&manifest.manifest));
        manifest
    }

    pub fn approve(&mut self, id: &str, hash: &str) {
        let request = self.next_request();
        self.client.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request,
            space: self.panel.space.0.clone(),
            panel: id.to_owned(),
            manifest_hash: hash.to_owned(),
        }));
        match self.answer(request) {
            DaemonMessage::PanelApproved(approval) => assert_eq!(approval.manifest_hash, hash),
            other => panic!("approve {id}: {other:?}"),
        }
    }

    pub fn start_list(&mut self, params: Value) {
        self.write_panel("list", LIST_PANEL, params);
        self.summary("list", |panel| panel.state == PanelState::Untrusted);
        let manifest = self.manifest("list");
        self.approve("list", &manifest.manifest_hash);
    }

    pub fn script(&self, replies: impl IntoIterator<Item = impl Into<Answer>>) {
        let mut queue = self.replies.lock().unwrap();
        assert!(queue.is_empty(), "a previous script wasn't consumed");
        queue.extend(replies.into_iter().map(Into::into));
    }

    pub fn assert_calls(&mut self, expected: &[Value]) {
        let tools: Vec<_> = expected
            .iter()
            .cloned()
            .map(|args| ("list_issues", args))
            .collect();
        self.assert_tool_calls(&tools);
    }

    pub fn assert_tool_calls(&mut self, expected: &[(&str, Value)]) {
        let requests = self.server.requests();
        let new = &requests[self.requests_seen..];
        if expected.is_empty() {
            assert!(
                new.is_empty(),
                "a run that must not send a tool also must not initialize"
            );
        }
        let bearer = format!("Bearer {BEARER}");
        let mut tools = Vec::new();
        for request in new {
            assert_eq!(request.method, "POST");
            assert_eq!(request.path, "/mcp");
            assert!(
                request.headers.get("authorization") == Some(&bearer),
                "wrong or missing fixture bearer"
            );
            if is_tool(request) {
                let mut params = request.body["params"].clone();
                // rmcp adds transport metadata beside, not inside, the tool arguments.
                params.as_object_mut().unwrap().remove("_meta");
                tools.push(params);
            }
        }
        self.requests_seen = requests.len();
        let expected: Vec<_> = expected
            .iter()
            .map(|(name, args)| json!({"name":name,"arguments":args}))
            .collect();
        assert_eq!(tools, expected);
        assert!(
            self.replies.lock().unwrap().is_empty(),
            "unconsumed replies"
        );
    }

    pub fn wait_for_tool(&self) {
        self.wait_for_tools(1);
    }

    pub fn wait_for_tools(&self, count: usize) {
        self.runtime.block_on(self.server.wait_for(|requests| {
            requests[self.requests_seen.min(requests.len())..]
                .iter()
                .filter(|request| is_tool(request))
                .count()
                >= count
        }));
    }

    pub fn dispatches(&self) -> usize {
        self.dispatches.load(Ordering::Relaxed)
    }

    pub fn run(&self) -> LoaderRun {
        self.run_with_selection().1
    }

    pub fn run_with_selection(&self) -> (Option<SelectionContext>, LoaderRun) {
        self.done
            .recv_timeout(ANSWER_WAIT)
            .expect("a scheduled loader run")
    }

    pub fn summary(&mut self, id: &str, ready: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let request = self.next_request();
            let panels = rewatch_panels(&mut self.client, &self.panel.space, request.0).1;
            let panel = panels.panels.into_iter().find(|panel| panel.id == id);
            if let Some(panel) = panel.as_ref().filter(|panel| ready(panel)) {
                return panel.clone();
            }
            assert!(
                Instant::now() < deadline,
                "{id} never reached the expected state: {panel:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn pull(&mut self, panel: &str, result_id: u64) -> PanelResult {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                panel: panel.to_owned(),
                space: self.panel.space.0.clone(),
                result_id,
            }));
        match self.answer(request) {
            DaemonMessage::PanelResult(result) => result,
            other => panic!("pull {panel}/{result_id}: {other:?}"),
        }
    }

    pub fn refresh(&self, panel: &str) -> u64 {
        self.panel
            .panels
            .refresh(&self.panel.space, panel)
            .unwrap()
            .generation
    }

    pub fn last_run(&self, panel: &str, generation: Option<u64>) -> LastRun {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let status = self
                .panel
                .panels
                .plugin_panels(&self.panel.space)
                .unwrap()
                .into_iter()
                .find(|status| status.panel == panel)
                .expect("the plugin panel is installed");
            if let Some(run) = status.run.and_then(|run| run.last) {
                if generation.is_none_or(|generation| generation == run.generation) {
                    return run;
                }
            }
            assert!(
                Instant::now() < deadline,
                "{panel} never finished generation {generation:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    pub fn page(&mut self, panel: &str, cursor: &str) -> PageRequestedOutcome {
        let request = self.next_request();
        self.client.send(&ClientMessage::RequestPage(RequestPage {
            request,
            panel: panel.to_owned(),
            space: self.panel.space.0.clone(),
            cursor: cursor.to_owned(),
        }));
        match self.answer(request) {
            DaemonMessage::PageRequested(result) => result.outcome,
            other => panic!("request page {cursor}: {other:?}"),
        }
    }

    pub fn select(&mut self, value: &Value, reason: SelectionReason, expected: Option<&Value>) {
        let request = self.next_request();
        let selection_json = |value: &Value| SelectionJson::new(value.to_string()).unwrap();
        self.client.send(&ClientMessage::SetSelection(SetSelection {
            request,
            space: self.panel.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: selection_json(value),
            reason,
            expected: expected.map(selection_json),
            chosen_in: None,
        }));
        let DaemonMessage::SelectionSet(reply) = self.answer(request) else {
            panic!("selection {reason:?} was not answered");
        };
        let SelectionSetOutcome::Applied { value: applied } = reply.outcome else {
            panic!("selection {reason:?} did not apply: {:?}", reply.outcome);
        };
        assert_eq!(
            serde_json::from_str::<Value>(applied.as_str()).unwrap(),
            *value
        );
    }

    pub fn next_request(&mut self) -> RequestId {
        self.request += 1;
        RequestId(self.request)
    }

    pub fn answer(&self, request: RequestId) -> DaemonMessage {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let message = self
                .client
                .recv_within(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|| panic!("no reply to request {request:?}"));
            let id = match &message {
                DaemonMessage::ExecutionManifest(reply) => Some(reply.request),
                DaemonMessage::PanelApproved(reply) => Some(reply.request),
                DaemonMessage::PageRequested(reply) => Some(reply.request),
                DaemonMessage::SelectionSet(reply) => Some(reply.request),
                DaemonMessage::PanelRefreshRequested(reply) => Some(reply.request),
                DaemonMessage::PanelResult(reply) => Some(reply.request),
                DaemonMessage::Kind(reply) => Some(reply.request),
                DaemonMessage::Error(reply) => reply.request,
                _ => None,
            };
            if id == Some(request) {
                return message;
            }
        }
    }
}

fn is_tool(request: &Request) -> bool {
    request.rpc_method() == Some("tools/call")
}

fn sha256(text: &str) -> String {
    ContentHash(Sha256::digest(text).into()).to_hex()
}

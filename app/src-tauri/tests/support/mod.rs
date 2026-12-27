#![allow(dead_code)]
//! What the panel integration tests share: a scratch directory, an in-process daemon on the
//! fake backend with its panel API, the hosts file, and a layout sink that records panel
//! and picker traffic. No ssh, no network listener and no herdr-core.

pub mod app_urls;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};

use combine_app::hosts::local::{herdr_core_socket_refusal, SocketGuardEnv};
use combine_app::hosts::panels::{PanelReply, SessionPanels};
use combine_app::hosts::session::LayoutSink;
use combine_protocol::{
    ErrorCode, HostId, LayoutSnapshot, PanelThreadPush, Panels, RequestId, SpacePlugins, TermId,
};
use combined::adapters::fs::data_dir::DataDir;
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::adapters::fs::tracker_store::FsTrackerStore;
use combined::core::LayoutTiming;
use combined::model::{Scope, SpaceId, SpawnSpec};
use combined::ports::FileStore;
use combined::ports::TerminalBackend;
use combined::rpc::socket::{bind, MAX_SOCKET_PATH};
use combined::rpc::{self, PanelHandle, ServeOptions, ServerHandle};
use combined::testing::{
    fresh_dir, FakeBackend, FakeCallerIdentity, FakeConfig, FakeControl, FakeDiagramCheck,
    FakeWallClock, FixedHostTrust, HeldLoaderEngine, MemoryFileStore, MemoryScratchStore,
    START_WALL_MS, TEST_TIMING,
};
use combined::wiring::ids::IdReservation;
use combined::wiring::panels::PanelParts;
use combined::wiring::server_parts;
use combined::wiring::server_parts_with_panels;

/// `/tmp/c48-<8 random hex digits>`, always new, mode 0700, removed on drop.
pub struct ScratchDir {
    pub path: PathBuf,
}

impl ScratchDir {
    pub fn new() -> ScratchDir {
        let path = fresh_dir(Path::new("/tmp"), "c48");
        ScratchDir { path }
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A daemon on the fake backend, served in this process, with the file store and the diagram
/// check `server_parts` gives. Its project is `<scratch>/<name>/work` with one terminal in it.
pub struct PanelDaemon {
    backend: Arc<FakeBackend>,
    /// Drives the fake backend: the seeded terminal's output, and what reached it.
    pub control: FakeControl,
    data_dir: PathBuf,
    socket: PathBuf,
    work: PathBuf,
    pub host_id: HostId,
    pub term: TermId,
    /// The caller identity the server resolves MCP callers with, when the test asked for one.
    callers: Option<Arc<FakeCallerIdentity>>,
    keeps_tracker: bool,
    /// Where approvals are kept, when the test wants any.
    trust: Option<PathBuf>,
    server: Option<ServerHandle>,
}

impl PanelDaemon {
    /// Seeds the terminal and the project. The daemon is not serving until [`start`](Self::start).
    pub fn new(scratch: &ScratchDir, name: &str, host_id: &str) -> PanelDaemon {
        PanelDaemon::with_config(scratch, name, host_id, FakeConfig::default())
    }

    /// As [`new`](Self::new), on a fake backend with `config`.
    pub fn with_config(
        scratch: &ScratchDir,
        name: &str,
        host_id: &str,
        config: FakeConfig,
    ) -> PanelDaemon {
        let root = scratch.path.join(name);
        let data_dir = root.join("data");
        let work = root.join("work");
        fs::create_dir_all(work.join(".git")).expect("create the project");
        let (backend, control) = FakeBackend::new(config);
        let spec = SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: work.to_string_lossy().into_owned(),
            env: Default::default(),
            labels: Default::default(),
            cols: 80,
            rows: 24,
            group: None,
        };
        let term = futures::executor::block_on(TerminalBackend::spawn(&*backend, spec))
            .expect("seed a terminal");
        PanelDaemon {
            backend,
            control,
            socket: data_dir.join("combined.sock"),
            data_dir,
            work,
            host_id: HostId(host_id.to_string()),
            term,
            callers: None,
            keeps_tracker: false,
            trust: None,
            server: None,
        }
    }

    /// Lets an MCP caller that names a terminal on this daemon's own socket open its channel as
    /// that terminal, as an agent running in it does; call it before start.
    pub fn accept_terminal_callers(&mut self) {
        let socket = self.socket.to_string_lossy().into_owned();
        self.callers = Some(Arc::new(FakeCallerIdentity::new(Some(&socket))));
    }

    /// Whether the next start reads the Tracker from this daemon's data directory and keeps it
    /// there, as the installed daemon does.
    pub fn keep_tracker(&mut self, keep: bool) {
        self.keeps_tracker = keep;
    }

    /// Keeps what is approved in `trust.json`, as the installed daemon does; call it before
    /// start.
    pub fn keep_trust(&mut self) {
        let config = self.data_dir.with_file_name("config");
        fs::create_dir_all(&config).expect("create the config dir");
        self.trust = Some(config);
    }

    pub fn trust_file(&self) -> PathBuf {
        let config = self.trust.as_ref().expect("the daemon keeps its trust");
        config.join("trust.json")
    }

    /// The daemon's socket, as an MCP caller names it.
    pub fn socket(&self) -> &Path {
        &self.socket
    }

    /// Spawns another sh in the project, so it is listed once the daemon starts; call it before start.
    pub fn seed_terminal(&self) -> TermId {
        let spec = SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: self.work.to_string_lossy().into_owned(),
            env: Default::default(),
            labels: Default::default(),
            cols: 80,
            rows: 24,
            group: None,
        };
        futures::executor::block_on(TerminalBackend::spawn(&*self.backend, spec))
            .expect("seed another terminal")
    }

    pub fn work(&self) -> &Path {
        &self.work
    }

    pub fn space(&self) -> SpaceId {
        SpaceId(self.work.to_string_lossy().into_owned())
    }

    /// Writes `<work>/.workspace/layout.json`, for the daemon to read when it first watches the
    /// space.
    pub fn seed_layout(&self, json: &str) {
        let dir = self.work.join(".workspace");
        fs::create_dir_all(&dir).expect("create .workspace");
        fs::write(dir.join("layout.json"), json).expect("write layout.json");
    }

    pub fn start(&mut self) {
        assert!(self.server.is_none(), "the daemon is already running");
        let data_dir = DataDir::open(&self.data_dir).expect("open the data dir");
        let (ids, id_base) = IdReservation::start(&data_dir.ids_json()).expect("reserve IDs");
        let socket = bind(&self.socket).expect("bind the socket");
        let backend: Arc<dyn TerminalBackend> = self.backend.clone();
        let host_id = self.host_id.clone();
        let callers = self.callers.clone();
        let tracker = self.keeps_tracker.then(|| data_dir.tracker_json());
        let trust = self.trust.clone();
        let server = rpc::spawn(
            socket,
            move || {
                drop(data_dir);
                let mut parts =
                    server_parts(backend, id_base, host_id, ids).expect("build the server");
                if let Some(callers) = callers {
                    parts.caller_identity = Some(callers);
                }
                if let Some(path) = tracker {
                    parts.tracker = Arc::new(FsTrackerStore::new(path));
                }
                if let Some(config) = trust {
                    parts.host_trust = FsHostTrust::unwatched(&config, Arc::new(|_: &str| {}));
                }
                parts
            },
            ServeOptions::default(),
        )
        .expect("start the server");
        self.server = Some(server);
    }

    pub fn stop(&mut self) {
        let mut server = self.server.take().expect("the daemon is running");
        assert!(
            server.shutdown().is_none(),
            "the server stopped with an error"
        );
    }

    pub fn panels(&self) -> PanelHandle {
        self.server
            .as_ref()
            .expect("the daemon is running")
            .panels()
    }

    pub fn connections(&self) -> usize {
        self.server
            .as_ref()
            .expect("the daemon is running")
            .stats()
            .connections()
    }

    pub fn checked_socket(&self) -> &Path {
        let len = self.socket.as_os_str().len();
        assert!(
            len <= MAX_SOCKET_PATH,
            "{} is {len} bytes",
            self.socket.display()
        );
        assert_eq!(
            herdr_core_socket_refusal(&self.socket, &SocketGuardEnv::from_process()),
            None,
            "{} must not look like a herdr-core socket",
            self.socket.display()
        );
        &self.socket
    }
}

const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#;
const PLUGIN_WITH_LOG_KIND: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"kinds":["issues"],"capabilities":{"cli":["jira-search"]},
"panels":{"log":{"title":"Log","kind":"jira@1/issues","loader":"l.js"}}}"#;
pub const LOG_KIND_DEFINITION: &str =
    r#"{"version":1, "title":"Issues", "record":"combine/log@1", "view":{}}"#;
const LOADER: &str = "export default function load(ctx) { return []; }";

/// A `combine/log@1` result of `lines` lines, as a loader returns it.
pub fn log_result(lines: usize) -> String {
    let records: Vec<String> = (0..lines)
        .map(|n| format!(r#"{{"at":"2023-11-14T22:13:20.000Z","text":"line {n}"}}"#))
        .collect();
    format!(
        r#"{{"type":"combine/log@1","records":[{}],"as_of":"2023-11-14T22:13:20.500Z"}}"#,
        records.join(",")
    )
}

/// A daemon on the fake backend with the `jira` plugin installed for the host, one plugin panel
/// `panel` waiting for approval, and a loader engine the test answers by hand. It serves under a
/// valid host ID, which the in-process server of `combined::testing` doesn't.
pub struct PluginDaemon {
    pub engine: HeldLoaderEngine,
    pub panel: String,
    space: SpaceId,
    socket: PathBuf,
    server: Option<ServerHandle>,
}

impl PluginDaemon {
    pub fn start(scratch: &ScratchDir, host_id: &str, panel: &str) -> PluginDaemon {
        Self::start_with(
            scratch,
            host_id,
            panel,
            &[("plugin.json", PLUGIN), ("l.js", LOADER)],
        )
    }

    pub fn start_with_log_kind(scratch: &ScratchDir, host_id: &str, panel: &str) -> PluginDaemon {
        Self::start_with(
            scratch,
            host_id,
            panel,
            &[
                ("plugin.json", PLUGIN_WITH_LOG_KIND),
                ("l.js", LOADER),
                ("kinds/issues.json", LOG_KIND_DEFINITION),
            ],
        )
    }

    fn start_with(
        scratch: &ScratchDir,
        host_id: &str,
        panel: &str,
        files: &[(&str, &str)],
    ) -> PluginDaemon {
        let root = scratch.path.join("plugin");
        let data_path = root.join("data");
        let work = root.join("work");
        fs::create_dir_all(work.join(".git")).expect("create the project");
        let (backend, _control) = FakeBackend::new(FakeConfig::default());
        let spec = SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: work.to_string_lossy().into_owned(),
            env: Default::default(),
            labels: Default::default(),
            cols: 80,
            rows: 24,
            group: None,
        };
        futures::executor::block_on(TerminalBackend::spawn(&*backend, spec))
            .expect("seed a terminal");
        let space = SpaceId(work.to_string_lossy().into_owned());
        let store = Arc::new(MemoryFileStore::new());
        store.write_outside(
            &space,
            &format!("panels/{panel}/panel.json"),
            br#"{"version":1,"plugin":"jira@1/log","title":"Issues"}"#.to_vec(),
        );
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(Scope::Host, files);
        let engine = HeldLoaderEngine::new();

        let data_dir = DataDir::open(&data_path).expect("open the data dir");
        let (ids, id_base) = IdReservation::start(&data_dir.ids_json()).expect("reserve IDs");
        let socket_path = data_path.join("combined.sock");
        let socket = bind(&socket_path).expect("bind the socket");
        let backend: Arc<dyn TerminalBackend> = backend;
        let host_id = HostId(host_id.to_string());
        let served: Arc<dyn FileStore> = store;
        let loader = engine.clone();
        let server = rpc::spawn(
            socket,
            move || {
                drop(data_dir);
                let mut parts = server_parts_with_panels(
                    backend,
                    id_base,
                    host_id,
                    ids,
                    served,
                    LayoutTiming::default(),
                    PanelParts {
                        diagram_check: Arc::new(FakeDiagramCheck::new()),
                        wall_clock: Arc::new(FakeWallClock::new(START_WALL_MS)),
                        scratch: Arc::new(MemoryScratchStore::new()),
                        timing: TEST_TIMING,
                        loader: Arc::new(loader),
                    },
                )
                .expect("build the server");
                parts.host_trust = trust;
                parts
            },
            ServeOptions::default(),
        )
        .expect("start the server");
        PluginDaemon {
            engine,
            panel: panel.to_string(),
            space,
            socket: socket_path,
            server: Some(server),
        }
    }

    pub fn space(&self) -> &SpaceId {
        &self.space
    }

    /// The socket, after checking it is short enough and not herdr-core's.
    pub fn checked_socket(&self) -> &Path {
        let socket = self.socket.as_path();
        assert!(socket.as_os_str().len() <= MAX_SOCKET_PATH);
        assert_eq!(
            herdr_core_socket_refusal(socket, &SocketGuardEnv::from_process()),
            None,
            "{} must not look like a herdr-core socket",
            socket.display()
        );
        socket
    }

    pub fn stop(&mut self) {
        let mut server = self.server.take().expect("the daemon is running");
        assert!(
            server.shutdown().is_none(),
            "the server stopped with an error"
        );
    }

    /// Answers the first held run with a loader that returned `text`.
    pub fn finish_run(&self, text: &str) {
        assert!(self.engine.wait_for_runs(1), "the loader never ran");
        self.engine.finish(
            0,
            Ok(HeldLoaderEngine::returned(text, START_WALL_MS + 1_000)),
        );
    }
}

/// Writes `<client_dir>/hosts.json` and returns its bytes.
pub fn write_hosts(client_dir: &Path, hosts: serde_json::Value) -> Vec<u8> {
    fs::create_dir_all(client_dir).expect("create the client dir");
    let bytes = serde_json::to_vec(&serde_json::json!({ "version": 1, "hosts": hosts }))
        .expect("encode hosts.json");
    fs::write(client_dir.join("hosts.json"), &bytes).expect("write hosts.json");
    bytes
}

/// One thing a host's session handed to the layout sink.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelEvent {
    Layout(HostId, Option<RequestId>, LayoutSnapshot),
    Panels(HostId, Panels),
    SpacePlugins(HostId, SpacePlugins),
    PanelReply(HostId, PanelReply),
}

/// A [`LayoutSink`] that sends the layout, panel list, plugin listing and panel reply events down a channel.
pub struct RecordingPanels {
    events: Mutex<Sender<PanelEvent>>,
    threads: Mutex<Vec<PanelThreadPush>>,
}

impl RecordingPanels {
    pub fn new() -> (Arc<RecordingPanels>, Receiver<PanelEvent>) {
        let (tx, rx) = mpsc::channel();
        (
            Arc::new(RecordingPanels {
                events: Mutex::new(tx),
                threads: Mutex::default(),
            }),
            rx,
        )
    }

    /// The newest thread pushed for a panel. Kept apart from the events, since a push and the
    /// reply to the request that made it arrive in either order.
    pub fn thread(&self) -> Option<PanelThreadPush> {
        self.threads.lock().expect("the threads").last().cloned()
    }

    fn record(&self, event: PanelEvent) {
        let _ = self.events.lock().expect("the sender").send(event);
    }
}

impl LayoutSink for RecordingPanels {
    fn layout(&self, host_id: &HostId, request: Option<RequestId>, snapshot: LayoutSnapshot) {
        self.record(PanelEvent::Layout(host_id.clone(), request, snapshot));
    }

    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}

    fn layout_disconnected(&self, _: &HostId) {}

    fn panels(&self, host_id: &HostId, panels: Panels) {
        self.record(PanelEvent::Panels(host_id.clone(), panels));
    }

    fn space_plugins(&self, host_id: &HostId, plugins: SpacePlugins) {
        self.record(PanelEvent::SpacePlugins(host_id.clone(), plugins));
    }

    fn panel_reply(&self, host_id: &HostId, reply: PanelReply) {
        self.record(PanelEvent::PanelReply(host_id.clone(), reply));
    }

    fn session_panels(&self, host_id: &HostId, _: u64, event: SessionPanels) {
        match event {
            SessionPanels::List(list) => self.panels(host_id, list),
            SessionPanels::Reply(reply) => self.panel_reply(host_id, reply),
            SessionPanels::Thread(push) => self.threads.lock().expect("the threads").push(push),
            _ => {}
        }
    }
}

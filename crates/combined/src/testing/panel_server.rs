#![cfg(feature = "test-support")]
//! An in-process daemon for tests: a server on the fake backend with in-memory stores, a fake
//! diagram check, a fake wall clock, a fake caller identity and the real loader engine, on a socket in a scratch dir.
//! `combined`'s panel and MCP tests and the `combine mcp` shim's tests share it.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use futures::channel::oneshot;
use futures::future::{BoxFuture, FutureExt};

use combine_protocol::{
    ClientMessage, DaemonMessage, HostId, McpCaller, McpOpen, RequestId, TermId, WatchTerminals,
};

use super::{
    check_in_scratch, work_dir, FakeBackend, FakeCallerIdentity, FakeConfig, FakeControl,
    FakeDiagramCheck, FakePrompt, FakeStreamRunner, FakeWallClock, MemoryFileStore,
    MemoryScratchStore, ScriptedLinesEngine, ShortTempDir, WireClient,
};
use crate::adapters::fs::data_dir::DataDir;
use crate::adapters::fs::thread_store::FsThreadStore;
use crate::adapters::fs::tracker_store::FsTrackerStore;
use crate::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use crate::core::{
    DeliveryView, EventRead, LayoutTiming, PanelTiming, SchedulerSettings, StreamLimits,
};
use crate::mcp_server::McpAudit;
use crate::model::{AgentStatus, BusEvent, EventCursor, SpaceId, SpawnSpec, Thread};
use crate::ports::{
    AgentInbox, CliSources, DiagramCheck, FileStore, HostTrust, LoaderEngine, LocalChanges,
    Monotonic, NoAgentInbox, NoHostTrust, NoPluginHost, NoSettings, PageDataStore, PageFiles,
    PluginHost, ScratchStore, SettingsWatch, StreamRunner, TerminalBackend, ThreadStore,
};
use crate::rpc::{self, PanelHandle, ServeOptions, ServerHandle, StreamParts};
use crate::testing::FakeLocalChanges;
use crate::wiring::ids::IdReservation;
use crate::wiring::panels::PanelParts;
use crate::wiring::server_parts_with_panels;

/// The wall time every server starts at: far from the epoch, so a stamp is never 0.
pub const START_WALL_MS: u64 = 1_700_000_000_000;

/// Short timers, so a test waits for tens of milliseconds, not seconds.
pub const TEST_TIMING: PanelTiming = PanelTiming {
    debounce_ms: 20,
    max_wait_ms: 80,
    retry_ms: 50,
    check_retry_ms: [10, 20, 40],
    sweep_every_ms: 50,
};

/// Which diagram check the server runs.
#[derive(Debug, Clone, Copy)]
pub enum TestDiagramCheck {
    /// The test's own [`FakeDiagramCheck`].
    Fake,
    /// A checker the test builds, such as the daemon's real one
    /// (`combined::wiring::diagram::build`). It is called inside the server's runtime, which
    /// Pele's warm-up needs.
    Built(fn() -> Arc<dyn DiagramCheck>),
}

/// How a [`PanelServer`] is built.
pub struct PanelServerConfig {
    pub timing: PanelTiming,
    /// How the server debounces its layout writes.
    pub layout_timing: LayoutTiming,
    pub options: ServeOptions,
    /// The file store the server uses, when it isn't the memory store itself.
    pub served: Option<Arc<dyn FileStore>>,
    pub diagram: TestDiagramCheck,
    /// The caps of the loader engine `run_loader` runs in.
    pub loader: LoaderLimits,
    /// The CLI sources `ctx.cli.run` and the daemon call; `None` is an empty allowlist.
    pub sources: Option<Arc<dyn CliSources>>,
    /// The installs and approvals the run scheduler reads; `None` installs nothing and approves
    /// nothing. A restart keeps the same one.
    pub host_trust: Option<Arc<dyn HostTrust>>,
    /// Where web pages' texts are kept, in place of the real store.
    pub page_data: Option<Arc<dyn PageDataStore>>,
    /// What looks at the panels' folders, in place of the disk.
    pub page_files: Option<Arc<dyn PageFiles>>,
    /// The engine that runs loaders, in place of the real one built from `loader` and `sources`.
    pub loader_engine: Option<Arc<dyn LoaderEngine>>,
    /// The git of local changes panels; `None` is a fresh [`FakeLocalChanges`].
    pub local_changes: Option<Arc<dyn LocalChanges>>,
    /// The scheduler's limits and timing; `None` is production's.
    pub scheduler: Option<SchedulerSettings>,
    /// The settings the streams read to check an entry's approval; `None` approves nothing. A
    /// test passes the `FixedSettings` its broker uses, so revoking an entry reaches the
    /// streams.
    pub settings: Option<Arc<dyn SettingsWatch>>,
    /// Starts the streams' processes; `None` is a fresh [`FakeStreamRunner`].
    pub stream_runner: Option<Arc<dyn StreamRunner>>,
    /// Runs the `onLines` mappings; `None` is a [`ScriptedLinesEngine`].
    pub stream_lane: Option<Arc<dyn LoaderEngine>>,
    /// The streams' limits; `None` is production's.
    pub stream_limits: Option<StreamLimits>,
    /// The plugin helper; `None` manages nothing.
    pub plugin_host: Option<Arc<dyn PluginHost>>,
    /// The agents' inboxes; `None` has none.
    pub agent_inbox: Option<Arc<dyn AgentInbox>>,
    /// Times how long a space has been unused; `None` is the server's own clock.
    pub unused_clock: Option<Arc<dyn Monotonic>>,
    /// Holds back the thread store's word that messages are on disk.
    pub receipts: Option<HeldReceipts>,
}

/// The receipts of the thread store, which a test can hold back: a send types only once its
/// own has come.
#[derive(Clone, Default)]
pub struct HeldReceipts(Arc<Mutex<Option<Vec<oneshot::Sender<()>>>>>);

impl HeldReceipts {
    /// Holds back every receipt asked for from now on.
    pub fn hold(&self) {
        self.asked().get_or_insert_with(Vec::new);
    }

    /// Lets the held ones come, and stops holding.
    pub fn release(&self) {
        for held in self.asked().take().into_iter().flatten() {
            let _ = held.send(());
        }
    }

    fn asked(&self) -> MutexGuard<'_, Option<Vec<oneshot::Sender<()>>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

struct HeldThreads {
    inner: FsThreadStore,
    receipts: HeldReceipts,
}

impl ThreadStore for HeldThreads {
    fn load(&self) -> Vec<Thread> {
        self.inner.load()
    }

    fn put(&self, thread: &Thread) {
        self.inner.put(thread);
    }

    fn remove(&self, space: &SpaceId, panel: &str) {
        self.inner.remove(space, panel);
    }

    fn stored(&self, space: &SpaceId, panel: &str) -> BoxFuture<'static, bool> {
        let stored = self.inner.stored(space, panel);
        let Some(held) = self.receipts.asked().as_mut().map(|held| {
            let (release, released) = oneshot::channel();
            held.push(release);
            released
        }) else {
            return stored;
        };
        held.then(|_| stored).boxed()
    }

    fn recovered(&self, space: &SpaceId, panel: &str) -> BoxFuture<'static, bool> {
        self.inner.recovered(space, panel)
    }
}

impl Default for PanelServerConfig {
    fn default() -> Self {
        PanelServerConfig {
            timing: TEST_TIMING,
            layout_timing: LayoutTiming::default(),
            options: ServeOptions::default(),
            served: None,
            diagram: TestDiagramCheck::Fake,
            loader: LoaderLimits::default(),
            sources: None,
            host_trust: None,
            page_data: None,
            page_files: None,
            loader_engine: None,
            local_changes: None,
            scheduler: None,
            settings: None,
            stream_runner: None,
            stream_lane: None,
            stream_limits: None,
            plugin_host: None,
            agent_inbox: None,
            unused_clock: None,
            receipts: None,
        }
    }
}

/// Collects the audit lines of the MCP calls, so they don't reach the test's stderr.
#[derive(Default)]
pub struct AuditLog {
    lines: Mutex<Vec<String>>,
}

impl AuditLog {
    pub fn new() -> AuditLog {
        AuditLog::default()
    }

    /// Every line recorded so far, in order.
    pub fn lines(&self) -> Vec<String> {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }
}

impl McpAudit for AuditLog {
    fn record(&self, line: &str) {
        self.lines
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(line.to_string());
    }
}

/// A server on the fake backend with in-memory stores, called through its [`PanelHandle`] or
/// its socket.
pub struct PanelServer {
    pub server: ServerHandle,
    pub panels: PanelHandle,
    pub backend: Arc<FakeBackend>,
    pub control: FakeControl,
    pub store: Arc<MemoryFileStore>,
    pub scratch: Arc<MemoryScratchStore>,
    pub check: Arc<FakeDiagramCheck>,
    pub wall: Arc<FakeWallClock>,
    pub callers: Arc<FakeCallerIdentity>,
    pub audit: Arc<AuditLog>,
    /// The project folder the panels are made in. It is a space once a terminal runs there.
    pub space: SpaceId,
    pub socket: PathBuf,
    pub dir: ShortTempDir,
    served: Arc<dyn FileStore>,
    config: PanelServerConfig,
    starts: u32,
}

impl PanelServer {
    pub fn start(config: PanelServerConfig) -> PanelServer {
        PanelServer::start_with_backend(config, FakeConfig::default())
    }

    /// Starts a server on a fake backend built from `backend`.
    pub fn start_with_backend(config: PanelServerConfig, backend: FakeConfig) -> PanelServer {
        let store = Arc::new(MemoryFileStore::new());
        let served: Arc<dyn FileStore> = match &config.served {
            Some(served) => Arc::clone(served),
            None => store.clone(),
        };
        let dir = ShortTempDir::new();
        let (backend, control) = FakeBackend::new(backend);
        let work = work_dir(&dir);
        fs::create_dir_all(work.join(".git")).unwrap();
        let space = SpaceId(work.to_str().unwrap().to_string());
        let scratch = Arc::new(MemoryScratchStore::new());
        let check = Arc::new(FakeDiagramCheck::new());
        let wall = Arc::new(FakeWallClock::new(START_WALL_MS));
        let callers = Arc::new(FakeCallerIdentity::new(None));
        let audit = Arc::new(AuditLog::new());
        let fixtures = Fixtures {
            scratch: scratch.clone(),
            check: check.clone(),
            wall: wall.clone(),
            callers: callers.clone(),
            audit: audit.clone(),
        };
        let (server, socket) = launch_server(&dir, 1, &backend, &served, &fixtures, &config);
        PanelServer {
            panels: server.panels(),
            server,
            backend,
            control,
            store,
            scratch,
            check,
            wall,
            callers,
            audit,
            space,
            socket,
            dir,
            served,
            config,
            starts: 1,
        }
    }

    /// Stops the server and starts another on the same data dir and stores, as a daemon restart.
    pub fn restart(&mut self) {
        assert!(self.server.shutdown().is_none());
        self.starts += 1;
        let fixtures = Fixtures {
            scratch: self.scratch.clone(),
            check: self.check.clone(),
            wall: self.wall.clone(),
            callers: self.callers.clone(),
            audit: self.audit.clone(),
        };
        let (server, socket) = launch_server(
            &self.dir,
            self.starts,
            &self.backend,
            &self.served,
            &fixtures,
            &self.config,
        );
        self.panels = server.panels();
        self.server = server;
        self.socket = socket;
    }

    /// The space's ring after `after`, read through the server loop.
    pub fn events(&self, space: &SpaceId, after: Option<EventCursor>) -> EventRead {
        self.panels.read_events(space, after).unwrap()
    }

    /// Polls the space's ring every 10 ms until `until` holds of its events, which it returns.
    /// Panics after 10 s, naming the topics it saw.
    pub fn wait_events(
        &self,
        space: &SpaceId,
        until: impl Fn(&[BusEvent]) -> bool,
    ) -> Vec<BusEvent> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let events = self.events(space, None).events;
            if until(&events) {
                return events;
            }
            if Instant::now() >= deadline {
                let topics: Vec<&str> = events.iter().map(|event| event.topic.as_str()).collect();
                panic!("the events never matched; saw {topics:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// What event delivery holds, read through the server loop. A tool's reply is followed by a
    /// loop pass that has run delivery, so this is a barrier for absence checks.
    pub fn delivery(&self) -> DeliveryView {
        self.panels.delivery_view().unwrap()
    }

    /// Polls delivery's view every 10 ms until `until` holds of it, which it returns. Panics
    /// after 10 s, with the view it saw.
    pub fn wait_delivery(&self, until: impl Fn(&DeliveryView) -> bool) -> DeliveryView {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let view = self.delivery();
            if until(&view) {
                return view;
            }
            if Instant::now() >= deadline {
                panic!("the delivery view never matched; saw {view:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls every 10 ms until the fake has been asked for `count` prompts, which it returns.
    /// Panics after 10 s, with the prompts it saw.
    pub fn wait_prompts(&self, count: usize) -> Vec<FakePrompt> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let prompts = self.control.prompts();
            if prompts.len() >= count {
                return prompts;
            }
            if Instant::now() >= deadline {
                panic!("expected {count} prompts; saw {prompts:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Polls the audit lines every 10 ms until one satisfies `until`, and returns it as written.
    /// Panics after 10 s, with the lines it saw.
    pub fn wait_audit(&self, until: impl Fn(&str) -> bool) -> String {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let lines = self.audit.lines();
            if let Some(line) = lines.iter().find(|line| until(line)) {
                return line.clone();
            }
            if Instant::now() >= deadline {
                panic!("no audit line matched; saw {lines:?}");
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Runs a terminal in the project folder, which makes the project a space.
    pub fn spawn_terminal(&self) -> TermId {
        self.spawn_terminal_in(Path::new(&self.space.0))
    }

    /// Runs a terminal in `cwd`.
    pub fn spawn_terminal_in(&self, cwd: &Path) -> TermId {
        let spec = SpawnSpec {
            argv: vec!["sh".to_string()],
            cwd: cwd.to_str().unwrap().to_string(),
            env: BTreeMap::new(),
            labels: BTreeMap::new(),
            cols: 80,
            rows: 24,
            group: None,
        };
        futures::executor::block_on(TerminalBackend::spawn(&*self.backend, spec)).unwrap()
    }

    /// Waits until the daemon accepts an MCP caller whose working directory is `cwd`: a terminal
    /// that just started is listed a moment later.
    pub fn wait_listed(&self, cwd: &Path) {
        let caller = McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(cwd.to_str().unwrap().to_string()),
            agent_socket: None,
            agent_program: None,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let (mut client, _) = WireClient::open(&self.socket);
            client.send(&ClientMessage::McpOpen(McpOpen {
                request: RequestId(1),
                caller: caller.clone(),
            }));
            match client.recv() {
                DaemonMessage::McpOpened(_) => return,
                DaemonMessage::Error(_) if Instant::now() < deadline => {
                    drop(client);
                    std::thread::sleep(Duration::from_millis(10));
                }
                other => panic!("{} never became a caller: {other:?}", cwd.display()),
            }
        }
    }

    /// Waits for a terminal's placement using only the terminal watch, without opening MCP.
    pub fn wait_terminal_in_space(&self, terminal: &TermId, space: &SpaceId) {
        let (mut client, _) = WireClient::open(&self.socket);
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Some(message) =
            client.recv_within(deadline.saturating_duration_since(Instant::now()))
        {
            if let DaemonMessage::Terminals(list) = message {
                if list
                    .spaces
                    .iter()
                    .any(|listed| listed.id == space.0 && listed.terminals.contains(terminal))
                {
                    return;
                }
            }
            if Instant::now() >= deadline {
                break;
            }
        }
        panic!("{} was never listed in {}", terminal.0, space.0);
    }

    /// Sets a running terminal's agent status and waits until the daemon has taken it: until
    /// its list of terminals, which its agent checks read too, has the status's state and app.
    /// So the wait proves nothing for a status that changes neither. `control.set_agent` alone
    /// returns before the daemon knows.
    pub fn set_agent(&self, terminal: &TermId, status: AgentStatus) {
        // The model's state and the wire's have the same words.
        let state = format!("{:?}", status.state);
        let app = status.app.clone();
        self.control.set_agent(terminal, Some(status));
        let (mut client, _) = WireClient::open(&self.socket);
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        let deadline = Instant::now() + Duration::from_secs(10);
        while let Some(message) =
            client.recv_within(deadline.saturating_duration_since(Instant::now()))
        {
            let DaemonMessage::Terminals(list) = message else {
                continue;
            };
            let listed = list.terminals.iter().find(|info| info.id == *terminal);
            if listed
                .and_then(|info| info.agent.as_ref())
                .is_some_and(|agent| format!("{:?}", agent.state) == state && agent.app == app)
            {
                return;
            }
        }
        panic!("the daemon never saw {} as {state} in {app:?}", terminal.0);
    }
}

/// The fakes a server is wired to, which a restart keeps.
struct Fixtures {
    scratch: Arc<dyn ScratchStore>,
    check: Arc<FakeDiagramCheck>,
    wall: Arc<FakeWallClock>,
    callers: Arc<FakeCallerIdentity>,
    audit: Arc<AuditLog>,
}

/// Starts a server on a fresh socket and the data dir `dir` keeps across starts, with the
/// default serve options and its own caller identity and audit log.
#[allow(clippy::too_many_arguments)]
pub fn launch(
    dir: &ShortTempDir,
    start: u32,
    backend: &Arc<FakeBackend>,
    served: &Arc<dyn FileStore>,
    scratch: Arc<dyn ScratchStore>,
    check: &Arc<FakeDiagramCheck>,
    wall: &Arc<FakeWallClock>,
    timing: PanelTiming,
) -> (ServerHandle, PathBuf) {
    let fixtures = Fixtures {
        scratch,
        check: check.clone(),
        wall: wall.clone(),
        callers: Arc::new(FakeCallerIdentity::new(None)),
        audit: Arc::new(AuditLog::new()),
    };
    let config = PanelServerConfig {
        timing,
        ..PanelServerConfig::default()
    };
    launch_server(dir, start, backend, served, &fixtures, &config)
}

/// Starts a server on a fresh socket and the data dir `dir` keeps across starts.
fn launch_server(
    dir: &ShortTempDir,
    start: u32,
    backend: &Arc<FakeBackend>,
    served: &Arc<dyn FileStore>,
    fixtures: &Fixtures,
    config: &PanelServerConfig,
) -> (ServerHandle, PathBuf) {
    let data_path = dir.path().join("p").join("data");
    let socket_path = dir.sock(&format!("p-{start}.sock"));
    check_in_scratch(&data_path, dir);
    check_in_scratch(&socket_path, dir);
    let data_dir = DataDir::open(&data_path).unwrap();
    let (ids, id_base) = IdReservation::start(&data_dir.ids_json()).unwrap();
    let socket = rpc::socket::bind(&socket_path).unwrap();
    let backend: Arc<dyn TerminalBackend> = backend.clone();
    let served = Arc::clone(served);
    let fake_check: Arc<dyn DiagramCheck> = fixtures.check.clone();
    let diagram = config.diagram;
    let loader_limits = config.loader;
    let sources = config.sources.clone();
    let daemon_sources = config.sources.clone();
    let host_trust = config.host_trust.clone();
    let page_data = config.page_data.clone();
    let page_files = config.page_files.clone();
    let loader_engine = config.loader_engine.clone();
    let local_changes = config
        .local_changes
        .clone()
        .unwrap_or_else(|| Arc::new(FakeLocalChanges::default()));
    let scheduler = config.scheduler;
    let settings = config.settings.clone();
    let stream_runner = config.stream_runner.clone();
    let stream_lane = config.stream_lane.clone();
    let stream_limits = config.stream_limits.clone();
    let plugin_host = config.plugin_host.clone();
    let agent_inbox = config.agent_inbox.clone();
    let unused_clock = config.unused_clock.clone();
    let receipts = config.receipts.clone();
    let wall = fixtures.wall.clone();
    let scratch = fixtures.scratch.clone();
    let timing = config.timing;
    let layout_timing = config.layout_timing;
    let callers = fixtures.callers.clone();
    let audit = fixtures.audit.clone();
    let threads = data_dir.threads();
    let tracker = data_dir.tracker_json();
    let server = rpc::spawn(
        socket,
        move || {
            // Each test serves its own data dir, so no other writer needs the lock.
            drop(data_dir);
            let diagram_check = match diagram {
                TestDiagramCheck::Fake => fake_check,
                TestDiagramCheck::Built(build) => build(),
            };
            let mut parts = server_parts_with_panels(
                backend,
                id_base,
                HostId("host-a".to_string()),
                ids,
                served,
                layout_timing,
                PanelParts {
                    diagram_check,
                    wall_clock: wall.clone(),
                    scratch,
                    timing,
                    loader: match loader_engine {
                        Some(engine) => engine,
                        None => Arc::new(match sources {
                            Some(sources) => QuickJsLoaderEngine::start_with_sources(
                                loader_limits,
                                wall,
                                sources,
                            ),
                            None => QuickJsLoaderEngine::start(loader_limits, wall),
                        }),
                    },
                },
            )
            .unwrap();
            parts.caller_identity = Some(callers);
            parts.local_changes = local_changes;
            let threads = FsThreadStore::new(threads);
            parts.threads = match receipts {
                Some(receipts) => Arc::new(HeldThreads {
                    inner: threads,
                    receipts,
                }),
                None => Arc::new(threads),
            };
            parts.tracker = Arc::new(FsTrackerStore::new(tracker));
            parts.mcp_audit = audit;
            if let Some(clock) = unused_clock {
                parts.unused_clock = clock;
            }
            if let Some(sources) = daemon_sources {
                parts.sources = sources;
            }
            parts.host_trust = host_trust.unwrap_or_else(|| Arc::new(NoHostTrust));
            if let Some(page_files) = page_files {
                parts.page_files = page_files;
            }
            if let Some(page_data) = page_data {
                parts.page_data = page_data;
            }
            parts.scheduler = scheduler.unwrap_or_else(SchedulerSettings::production);
            parts.plugin_host = plugin_host.unwrap_or_else(|| Arc::new(NoPluginHost));
            parts.agent_inbox = agent_inbox.unwrap_or_else(|| Arc::new(NoAgentInbox));
            parts.streams = Some(StreamParts {
                runner: stream_runner.unwrap_or_else(|| Arc::new(FakeStreamRunner::new())),
                lane: stream_lane.unwrap_or_else(|| Arc::new(ScriptedLinesEngine::new())),
                settings: settings.unwrap_or_else(|| Arc::new(NoSettings)),
                limits: stream_limits.unwrap_or_else(StreamLimits::production),
            });
            parts
        },
        config.options.clone(),
    )
    .unwrap();
    (server, socket_path)
}

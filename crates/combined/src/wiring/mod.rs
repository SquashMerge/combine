//! Entry-point wiring: turns settings into a running daemon.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use crate::adapters::fs::client_note;
use crate::adapters::fs::config as config_file;
use crate::adapters::fs::config::DaemonConfigFile;
use crate::adapters::fs::data_dir::DataDir;
use crate::adapters::fs::file_store::{FsFileStore, FsHostDirectories};
use crate::adapters::fs::git_probe::FsGitProbe;
use crate::adapters::fs::host_id;
use crate::adapters::fs::host_trust::FsHostTrust;
use crate::adapters::fs::page_data::FsPageData;
use crate::adapters::fs::page_files::FsPageFiles;
use crate::adapters::fs::project_dirs::FsProjectDirs;
use crate::adapters::fs::project_files::FsProjectFiles;
use crate::adapters::fs::scratch_store::FsScratchStore;
use crate::adapters::fs::thread_store::FsThreadStore;
use crate::adapters::fs::tracker_store::FsTrackerStore;
use crate::adapters::git::{GitConfig, GitLocalChanges};
use crate::adapters::loader::{DiagramLimits, LoaderLimits};
use crate::adapters::loopback::HostLoopback;
use crate::core::{
    Core, CoreConfig, Driver, LayoutTiming, PanelTiming, SchedulerSettings, StreamLimits,
    TerminalList,
};
use crate::mcp_server::StderrAudit;
use crate::ports::{
    AgentInbox, FileStore, McpProcessSpawner, NoAgentInbox, NoCliSources, NoHostTrust,
    NoPluginHost, NoThreadStore, NoTrackerStore, TerminalBackend, ViewCheck, WallClock,
};
use crate::rpc::socket::{self, BindError};
use crate::rpc::{self, ServeError, ServeOptions, ServerParts, ServerStats, StreamParts};
use cli::Command;
use clock::{MonotonicClock, SystemWallClock};
use combine_protocol::{BackendInfo, HostId};
use config::{DaemonConfigError, DaemonEnv, ResolvedConfig};
use fd_limit::FdLimits;
use ids::IdReservation;
use panels::PanelParts;
use tokio::signal::unix::{signal, SignalKind};

pub mod backend;
pub mod cli;
pub mod clock;
pub mod config;
pub mod diagram;
pub mod fd_limit;
pub mod ids;
mod inbox;
pub mod loader;
pub mod panels;
pub mod plugins;
pub mod sources;

/// Why the daemon did not start or stopped.
#[derive(Debug)]
pub enum StartError {
    /// A runtime failure: exit 1.
    Runtime(String),
    /// Bad command-line usage: exit 2.
    Usage(String),
    /// A bad config file or setting: exit 2.
    Config(String),
    /// A bad or unusable data directory or file in it: exit 2.
    Data(String),
    /// The terminal backend is unavailable: exit 3.
    Backend(String),
}

impl StartError {
    pub fn exit_code(&self) -> u8 {
        match self {
            StartError::Runtime(_) => 1,
            StartError::Usage(_) | StartError::Config(_) | StartError::Data(_) => 2,
            StartError::Backend(_) => 3,
        }
    }
}

impl fmt::Display for StartError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StartError::Runtime(text)
            | StartError::Usage(text)
            | StartError::Config(text)
            | StartError::Data(text)
            | StartError::Backend(text) => f.write_str(text),
        }
    }
}

impl std::error::Error for StartError {}

impl From<DaemonConfigError> for StartError {
    fn from(error: DaemonConfigError) -> Self {
        StartError::Config(error.to_string())
    }
}

impl From<BindError> for StartError {
    fn from(error: BindError) -> Self {
        match error.exit_code() {
            2 => StartError::Data(error.to_string()),
            _ => StartError::Runtime(error.to_string()),
        }
    }
}

impl From<ServeError> for StartError {
    fn from(error: ServeError) -> Self {
        match error {
            ServeError::Backend(_) => StartError::Backend(error.to_string()),
            ServeError::State(_) | ServeError::Io(_) => StartError::Runtime(error.to_string()),
        }
    }
}

/// The daemon's entry point: runs the command named on the command line. `limits` is the
/// process's open-file limit, which `serve` raises before it watches anything.
pub fn main(
    limits: &dyn FdLimits,
    mcp_spawner: Arc<dyn crate::ports::McpProcessSpawner>,
) -> ExitCode {
    let args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let result = cli::parse(args).and_then(|command| match command {
        Command::Serve { config } => {
            run_serve(config.as_deref(), limits, mcp_spawner).map(|()| ExitCode::SUCCESS)
        }
        Command::Connect { socket, config } => run_connect(socket, config.as_deref()),
        Command::ConnectClient { config } => Ok(run_connect_client(config.as_deref())),
        Command::CheckConfig { config } => Ok(check_config(config.as_deref())),
        Command::Version => {
            println!(
                "combined {} (protocol {})",
                env!("CARGO_PKG_VERSION"),
                combine_protocol::PROTOCOL_VERSION
            );
            Ok(ExitCode::SUCCESS)
        }
        Command::Help => {
            println!("{}", cli::USAGE);
            Ok(ExitCode::SUCCESS)
        }
    });
    match result {
        Ok(code) => code,
        Err(error) => {
            for line in error.to_string().lines() {
                eprintln!("combined: {line}");
            }
            ExitCode::from(error.exit_code())
        }
    }
}

/// Reads the config named by `--config`, which must exist, or else the default one, which may
/// be missing.
fn load_config(
    flag: Option<&Path>,
    env: &DaemonEnv,
) -> Result<Option<DaemonConfigFile>, StartError> {
    let loaded = match (flag, config::default_config_path(env)) {
        (Some(path), _) => config_file::load(path, true),
        (None, Some(path)) => config_file::load(&path, false),
        (None, None) => Ok(None),
    };
    loaded.map_err(|error| StartError::Config(error.to_string()))
}

/// Says on stdout why `serve` wouldn't start with this config, or with the host ID that is in its
/// data folder. It only reads.
fn check_config(flag: Option<&Path>) -> ExitCode {
    let env = DaemonEnv::from_process();
    let checked = load_config(flag, &env)
        .and_then(|file| config::resolve(file, &env).map_err(StartError::from))
        .and_then(|resolved| {
            let checked = host_id::check(&resolved.data_dir);
            checked.map_err(|error| StartError::Config(error.to_string()))
        });
    match checked {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            println!("{error}");
            ExitCode::from(error.exit_code())
        }
    }
}

fn run_connect(
    socket: Option<std::path::PathBuf>,
    config: Option<&Path>,
) -> Result<ExitCode, StartError> {
    let env = DaemonEnv::from_process();
    let file = match socket {
        Some(_) => None,
        None => load_config(config, &env)?,
    };
    let socket = config::connect_socket(socket, file.as_ref(), &env)?;
    Ok(rpc::connect::run(&socket))
}

/// What is wrong with the config is said to the client, as everything else is.
fn run_connect_client(config: Option<&Path>) -> ExitCode {
    let env = DaemonEnv::from_process();
    let socket = load_config(config, &env).and_then(|file| {
        config::connect_socket(None, file.as_ref(), &env).map_err(StartError::from)
    });
    let socket = socket.map_err(|error| error.to_string());
    rpc::connect_client::run(socket, client_silence(), client_clock())
}

/// How long an outside client may be silent. Only a test build reads another time.
fn client_silence() -> Duration {
    #[cfg(feature = "test-support")]
    if let Ok(millis) = std::env::var("COMBINE_TEST_CLIENT_SILENCE_MS") {
        return Duration::from_millis(millis.parse().expect("a number"));
    }
    rpc::connect_client::SILENCE
}

/// The time of day for an outside client's acts. Only a test build takes another.
fn client_clock() -> Arc<dyn WallClock> {
    #[cfg(feature = "test-support")]
    if let Ok(millis) = std::env::var("COMBINE_TEST_CLIENT_NOW_MS") {
        let now = millis.parse().expect("a number");
        return Arc::new(crate::testing::FakeWallClock::new(now));
    }
    Arc::new(SystemWallClock)
}

/// Tells outside clients where this `combined` is, by the path it was started by: where a link
/// leads can change with an update.
fn note_for_clients(home: &Path) {
    let started_by = std::env::args_os().next().map(PathBuf::from);
    let program = match started_by.filter(|path| path.is_absolute()) {
        Some(path) => Ok(path),
        None => std::env::current_exe().and_then(std::path::absolute),
    };
    if let Err(error) = program.and_then(|program| client_note::write(home, &program)) {
        eprintln!("combined: cannot write the note for outside clients: {error}");
    }
}

/// [`server_parts_with`] over a store without a fallback and the default layout timing.
pub fn server_parts(
    backend: Arc<dyn TerminalBackend>,
    id_base: u64,
    host_id: HostId,
    ids: IdReservation,
) -> Result<ServerParts, StartError> {
    server_parts_with(
        backend,
        id_base,
        host_id,
        ids,
        Arc::new(FsFileStore::new()),
        LayoutTiming::default(),
    )
}

/// Builds what the server runs on from a backend. `run_serve` and the in-process test servers
/// both come through here, so a test exercises the wiring the daemon ships.
pub fn server_parts_with(
    backend: Arc<dyn TerminalBackend>,
    id_base: u64,
    host_id: HostId,
    ids: IdReservation,
    file_store: Arc<dyn FileStore>,
    layout_timing: LayoutTiming,
) -> Result<ServerParts, StartError> {
    server_parts_with_panels(
        backend,
        id_base,
        host_id,
        ids,
        file_store,
        layout_timing,
        panels::default_parts(),
    )
}

/// [`server_parts_with`] with the panel parts named, for `run_serve` and for tests that need
/// their own diagram check, scratch store or clock.
pub fn server_parts_with_panels(
    backend: Arc<dyn TerminalBackend>,
    id_base: u64,
    host_id: HostId,
    ids: IdReservation,
    file_store: Arc<dyn FileStore>,
    layout_timing: LayoutTiming,
    panels: PanelParts,
) -> Result<ServerParts, StartError> {
    let core = Core::new(
        CoreConfig {
            id_base,
            ..CoreConfig::default()
        },
        backend.capabilities(),
    )
    .map_err(|error| StartError::Runtime(format!("invalid core configuration: {error}")))?;
    let backend_info = BackendInfo {
        id: backend.id().to_string(),
        instance: backend.instance(),
        version: backend.core_version(),
    };
    let mut terminals = TerminalList::new(Box::new(FsGitProbe), backend_info);
    terminals.set_agent_state(backend.capabilities().agent_state);
    let clock = MonotonicClock::new();
    let project_files = FsProjectFiles::start().map_err(|error| {
        StartError::Runtime(format!("cannot start the check of followed files: {error}"))
    })?;
    Ok(ServerParts {
        driver: Driver::new(core, backend),
        terminals,
        host_id,
        ids,
        clock,
        unused_clock: Arc::new(clock),
        file_store,
        layout_timing,
        threads: Arc::new(NoThreadStore),
        tracker: Arc::new(NoTrackerStore),
        project_dirs: Box::new(FsProjectDirs),
        host_directories: Arc::new(FsHostDirectories {
            home: config::DaemonEnv::from_process().home,
        }),
        diagram_check: panels.diagram_check,
        wall_clock: panels.wall_clock,
        scratch: panels.scratch,
        project_files: Arc::new(project_files),
        page_files: Arc::new(FsPageFiles),
        page_data: Arc::new(FsPageData::default()),
        loopback: Arc::new(HostLoopback),
        panel_timing: panels.timing,
        panel_calls: None,
        caller_identity: None,
        mcp_audit: Arc::new(StderrAudit),
        loader_engine: panels.loader,
        local_changes: panels::default_local_changes(),
        sources: Arc::new(NoCliSources),
        host_trust: Arc::new(NoHostTrust),
        scheduler: SchedulerSettings::production(),
        streams: None,
        plugin_host: Arc::new(NoPluginHost),
        agent_inbox: Arc::new(NoAgentInbox),
    })
}

/// How [`serve_after_build`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Served {
    /// Shutdown completed before the socket was bound, so nothing was served and no socket or
    /// `<socket>.lock` was made.
    Cancelled,
    /// The server ran until shutdown completed.
    Stopped,
}

/// Watches and lists the backend, binds `socket_path` and serves it until `shutdown` completes.
///
/// The backend steps race `shutdown`, and the socket is bound last, so a start that is
/// cancelled or fails earlier leaves no socket behind.
pub async fn serve_after_build<S: Future<Output = ()>>(
    parts: ServerParts,
    socket_path: &Path,
    shutdown: Pin<&mut S>,
    stats: Arc<ServerStats>,
) -> Result<Served, StartError> {
    serve_after_build_with(parts, socket_path, shutdown, stats, ServeOptions::default()).await
}

/// [`serve_after_build`] with the server's `options`.
pub async fn serve_after_build_with<S: Future<Output = ()>>(
    parts: ServerParts,
    socket_path: &Path,
    shutdown: Pin<&mut S>,
    stats: Arc<ServerStats>,
    options: ServeOptions,
) -> Result<Served, StartError> {
    serve_after_build_then(parts, socket_path, shutdown, stats, options, |_| {}).await
}

async fn serve_after_build_then<S: Future<Output = ()>>(
    mut parts: ServerParts,
    socket_path: &Path,
    mut shutdown: Pin<&mut S>,
    stats: Arc<ServerStats>,
    options: ServeOptions,
    activate: impl FnOnce(&mut ServerParts),
) -> Result<Served, StartError> {
    let backend = Arc::clone(parts.driver.backend());
    let Some(watched) = rpc::until_shutdown(shutdown.as_mut(), rpc::watch_backend(&*backend)).await
    else {
        return Ok(Served::Cancelled);
    };
    let watched = watched?;
    let bound = socket::bind(socket_path)?;
    activate(&mut parts);
    rpc::serve_watched(bound, parts, watched, options, shutdown, stats)
        .await
        .map_err(StartError::from)?;
    Ok(Served::Stopped)
}

/// The variable a test build reads for one more agent `app` that event delivery accepts.
#[cfg(feature = "test-support")]
pub const TEST_VERIFIED_APP_VAR: &str = "COMBINE_TEST_VERIFIED_APP";

/// The server's options. A test build also reads [`TEST_VERIFIED_APP_VAR`]; a shipped build
/// never does.
#[cfg(feature = "test-support")]
fn serve_options() -> ServeOptions {
    let mut options = ServeOptions::default();
    if let Some(value) = std::env::var_os(TEST_VERIFIED_APP_VAR) {
        match value.into_string() {
            Ok(app) if (1..=64).contains(&app.len()) && !app.chars().any(char::is_control) => {
                eprintln!(
                    "combined: test build: subscriptions also accept the agent app {app:?} ({TEST_VERIFIED_APP_VAR})"
                );
                options.extra_verified_apps.push(app);
            }
            _ => eprintln!(
                "combined: test build: {TEST_VERIFIED_APP_VAR} ignored: not 1 to 64 bytes without control characters"
            ),
        }
    }
    options
}

struct PreparedTrust(Option<Arc<FsHostTrust>>);

impl PreparedTrust {
    fn activate(self, parts: &mut ServerParts) {
        parts.host_trust = plugins::watch(self.0);
    }
}

async fn prepare_trust<S: Future<Output = ()>>(
    dir: Option<PathBuf>,
    checker: Arc<dyn ViewCheck>,
    shutdown: Pin<&mut S>,
) -> Result<Option<PreparedTrust>, StartError> {
    let stop = Arc::new(AtomicBool::new(false));
    let mut preparation = tokio::task::spawn_blocking({
        let stop = Arc::clone(&stop);
        move || {
            panels::check_shipped(&*checker, &stop, std::time::Instant::now)?;
            Ok(PreparedTrust(plugins::prepare(dir, checker, &stop)))
        }
    });
    match rpc::until_shutdown(shutdown, &mut preparation).await {
        Some(prepared) => prepared
            .map_err(|_| StartError::Runtime("cannot prepare plugin trust".into()))?
            .map(Some),
        None => {
            stop.store(true, Ordering::Relaxed);
            // The data directory lock must outlive all of the preparation, even if it is
            // holding an open file or still unwinding a checker invocation.
            let _ = preparation.await;
            Ok(None)
        }
    }
}

#[cfg(not(feature = "test-support"))]
fn serve_options() -> ServeOptions {
    ServeOptions::default()
}

#[cfg(feature = "test-support")]
fn select_mcp_https_fixture(
    backend: &backend::BackendChoice,
    ca_file: Option<OsString>,
    url: Option<OsString>,
    read_ca: impl FnOnce(&Path) -> std::io::Result<Vec<u8>>,
) -> Result<Option<crate::adapters::sources::HttpsFixture>, StartError> {
    use crate::adapters::sources::HttpsFixture;

    if ca_file.is_none() && url.is_none() {
        return Ok(None);
    }
    if !matches!(backend, backend::BackendChoice::Fake) {
        return Err(StartError::Config(
            "MCP HTTPS fixture requires the fake backend".to_owned(),
        ));
    }
    let (Some(ca_file), Some(url)) = (ca_file, url) else {
        return Err(StartError::Config(
            "MCP HTTPS fixture requires both a CA file and an exact loopback URL".to_owned(),
        ));
    };
    let url = url
        .to_str()
        .filter(|url| HttpsFixture::accepts(url))
        .ok_or_else(|| StartError::Config("invalid MCP HTTPS fixture URL".to_owned()))?;
    let ca = read_ca(Path::new(&ca_file))
        .map_err(|_| StartError::Config("cannot read the MCP HTTPS fixture CA".to_owned()))?;
    HttpsFixture::new(url, &ca)
        .map(Some)
        .map_err(|_| StartError::Config("invalid MCP HTTPS fixture CA".to_owned()))
}

/// A fresh Fake has no terminals, hence no space a client can watch or place a panel in.
#[cfg(feature = "test-support")]
async fn seed_fake_project(
    choice: &backend::BackendChoice,
    backend: &dyn TerminalBackend,
) -> Result<(), StartError> {
    if !matches!(choice, backend::BackendChoice::Fake) {
        return Ok(());
    }
    let Some(cwd) = std::env::var_os("COMBINE_TEST_FAKE_PROJECT") else {
        return Ok(());
    };
    let cwd = cwd
        .into_string()
        .ok()
        .filter(|cwd| Path::new(cwd).is_absolute())
        .ok_or_else(|| StartError::Config("the Fake project needs an absolute path".to_owned()))?;
    backend
        .spawn(crate::model::SpawnSpec {
            argv: vec!["sh".to_owned()],
            cwd,
            env: Default::default(),
            labels: Default::default(),
            cols: 80,
            rows: 24,
            group: None,
        })
        .await
        .map_err(|error| StartError::Backend(format!("cannot seed the Fake project: {error}")))?;
    Ok(())
}

struct Startup {
    resolved: ResolvedConfig,
    data_dir: DataDir,
    host_id: HostId,
    ids: IdReservation,
    id_base: u64,
    config_dir: Option<PathBuf>,
    settings: Option<PathBuf>,
    home: Option<PathBuf>,
    /// The home folder in which outside clients look for this daemon, if it is the one with the
    /// default config.
    note_home: Option<PathBuf>,
    agent_inbox: Arc<dyn AgentInbox>,
    mcp_spawner: Arc<dyn McpProcessSpawner>,
    #[cfg(feature = "test-support")]
    mcp_https_fixture: Option<crate::adapters::sources::HttpsFixture>,
}

struct StartupInputs<B, A> {
    backend: B,
    checker: Arc<dyn ViewCheck>,
    loader_limits: LoaderLimits,
    activate: A,
}

impl Startup {
    fn open(
        resolved: ResolvedConfig,
        config_flag: Option<&Path>,
        env: &DaemonEnv,
        mcp_spawner: Arc<dyn McpProcessSpawner>,
        #[cfg(feature = "test-support")] mcp_https_fixture: Option<
            crate::adapters::sources::HttpsFixture,
        >,
    ) -> Result<Self, StartError> {
        let data_dir = DataDir::open(&resolved.data_dir)
            .map_err(|error| StartError::Data(error.to_string()))?;
        let host_id = host_id::load_or_create(&data_dir).map_err(|error| match error {
            host_id::HostIdError::Write { .. } => StartError::Runtime(error.to_string()),
            _ => StartError::Data(error.to_string()),
        })?;
        let (ids, id_base) = IdReservation::start(&data_dir.ids_json())?;
        Ok(Self {
            resolved,
            data_dir,
            host_id,
            ids,
            id_base,
            config_dir: config::config_dir(config_flag, env),
            settings: config::settings_path(config_flag, env),
            home: env.home.clone(),
            note_home: env.home.clone().filter(|_| config_flag.is_none()),
            agent_inbox: inbox::build(env),
            mcp_spawner,
            #[cfg(feature = "test-support")]
            mcp_https_fixture,
        })
    }

    async fn serve<S: Future<Output = ()>>(
        self,
        inputs: StartupInputs<
            impl Future<Output = Result<Arc<dyn TerminalBackend>, StartError>>,
            impl FnOnce(PreparedTrust, &mut ServerParts),
        >,
        mut shutdown: Pin<&mut S>,
        options: ServeOptions,
    ) -> Result<Served, StartError> {
        // The data directory lock stays held during preparation, serving and shutdown.
        let Self {
            resolved,
            data_dir,
            host_id,
            ids,
            id_base,
            config_dir,
            settings,
            home,
            note_home,
            agent_inbox,
            mcp_spawner,
            #[cfg(feature = "test-support")]
            mcp_https_fixture,
        } = self;
        let helper_config = config_dir.clone();
        let Some(host_trust) = prepare_trust(config_dir, inputs.checker, shutdown.as_mut()).await?
        else {
            return Ok(Served::Cancelled);
        };
        // Pele's warm runtime builds now, beside the backend, and lives as long as the daemon.
        let diagram_check = diagram::build(DiagramLimits::default());
        let wall: Arc<dyn WallClock> = Arc::new(SystemWallClock);
        let wiring = sources::build_with_mcp(
            settings,
            home.clone(),
            Arc::clone(&wall),
            mcp_spawner,
            #[cfg(feature = "test-support")]
            mcp_https_fixture,
        );
        let mcp = Arc::clone(&wiring.mcp);
        let local_changes = GitLocalChanges::new(GitConfig::new(
            data_dir.path().to_path_buf(),
            home.clone().map(PathBuf::into_os_string),
        ))
        .map_err(|error| StartError::Runtime(format!("cannot prepare git reads: {error}")))?;
        let plugin_host = plugins::helper(
            helper_config,
            std::env::current_exe().ok(),
            home,
            host_trust.0.clone(),
            wiring.reread_settings,
        );
        let served = async {
            let Some(backend) = rpc::until_shutdown(shutdown.as_mut(), inputs.backend).await else {
                return Ok(Served::Cancelled);
            };
            let backend = backend?;
            #[cfg(feature = "test-support")]
            seed_fake_project(&resolved.backend, &*backend).await?;
            let mut parts = server_parts_with_panels(
                backend,
                id_base,
                host_id,
                ids,
                Arc::new(FsFileStore::with_fallback(data_dir.path().join("spaces"))),
                LayoutTiming::default(),
                PanelParts {
                    diagram_check,
                    wall_clock: Arc::clone(&wall),
                    scratch: Arc::new(FsScratchStore::new(data_dir.scratch())),
                    timing: PanelTiming::default(),
                    loader: loader::build_with_mcp(
                        inputs.loader_limits,
                        Arc::clone(&wall),
                        Arc::clone(&wiring.sources),
                        wiring.mcp_sources,
                    ),
                },
            )?;
            parts.caller_identity = backend::caller_identity(&resolved.backend);
            parts.plugin_host = plugin_host;
            parts.threads = Arc::new(FsThreadStore::new(data_dir.threads()));
            parts.tracker = Arc::new(FsTrackerStore::new(data_dir.tracker_json()));
            parts.agent_inbox = agent_inbox;
            parts.sources = wiring.sources;
            parts.local_changes = Arc::new(local_changes);
            parts.streams = Some(StreamParts {
                runner: wiring.streams,
                lane: loader::build_lane(wall),
                settings: wiring.settings,
                limits: StreamLimits::production(),
            });
            serve_after_build_then(
                parts,
                &resolved.socket,
                shutdown,
                Arc::new(ServerStats::new()),
                options,
                |parts| {
                    (inputs.activate)(host_trust, parts);
                    if let Some(home) = &note_home {
                        note_for_clients(home);
                    }
                },
            )
            .await
        }
        .await;
        mcp.shutdown().await;
        served
    }
}

/// Runs the daemon until it fails or gets SIGTERM or SIGINT, which write every pending layout
/// before it returns.
fn run_serve(
    config_flag: Option<&Path>,
    limits: &dyn FdLimits,
    mcp_spawner: Arc<dyn McpProcessSpawner>,
) -> Result<(), StartError> {
    let env = DaemonEnv::from_process();
    let file = load_config(config_flag, &env)?;
    let resolved = config::resolve(file, &env)?;
    #[cfg(feature = "test-support")]
    let mcp_https_fixture = select_mcp_https_fixture(
        &resolved.backend,
        std::env::var_os("COMBINE_TEST_MCP_CA_FILE"),
        std::env::var_os("COMBINE_TEST_MCP_HTTPS_URL"),
        |path| std::fs::read(path),
    )?;
    eprintln!("combined: {}", fd_limit::raise(limits));
    eprintln!(
        "combined: data dir {}, socket {}, backend {}",
        resolved.data_dir.display(),
        resolved.socket.display(),
        match &resolved.backend {
            backend::BackendChoice::HerdrCore { socket, source } =>
                format!("herdr-core at {} (from {source})", socket.display()),
            backend::BackendChoice::Fake => "fake".to_string(),
        }
    );
    let options = serve_options();

    let backend_choice = resolved.backend.clone();
    let core_start = backend::core_start_from_process(&backend_choice, &env);
    let startup = Startup::open(
        resolved,
        config_flag,
        &env,
        mcp_spawner,
        #[cfg(feature = "test-support")]
        mcp_https_fixture,
    )?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| StartError::Runtime(format!("cannot start the runtime: {error}")))?;

    let served = runtime.block_on(async {
        let signals = |kind| {
            signal(kind)
                .map_err(|error| StartError::Runtime(format!("cannot listen for signals: {error}")))
        };
        let mut terminate = signals(SignalKind::terminate())?;
        let mut interrupt = signals(SignalKind::interrupt())?;
        let mut shutdown = std::pin::pin!(async {
            tokio::select! {
                _ = terminate.recv() => {}
                _ = interrupt.recv() => {}
            }
        });
        startup
            .serve(
                StartupInputs {
                    backend: backend::build_starting(&backend_choice, core_start),
                    checker: loader::build_view_check(),
                    loader_limits: LoaderLimits::default(),
                    activate: PreparedTrust::activate,
                },
                shutdown.as_mut(),
                options,
            )
            .await
    });
    if let Ok(Served::Cancelled) = served {
        eprintln!("combined: stopped by a signal during start-up");
    }
    served.map(|_| ())
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;

    #[test]
    fn mcp_fixture_ca_is_rejected_before_read_for_non_fake() {
        let backend = backend::BackendChoice::HerdrCore {
            socket: "/unused-fixture.sock".into(),
            source: config::HerdrCoreSource::ConfigFile,
        };
        let read = std::cell::Cell::new(false);
        let result = select_mcp_https_fixture(
            &backend,
            Some("fixture-ca.pem".into()),
            Some("https://127.0.0.1:1234/mcp".into()),
            |_| {
                read.set(true);
                Ok(Vec::new())
            },
        );
        assert!(
            !read.get(),
            "a non-Fake backend must never read the CA file"
        );
        assert!(matches!(result, Err(StartError::Config(message))
            if message == "MCP HTTPS fixture requires the fake backend"));
    }
}

#[cfg(all(test, feature = "test-support"))]
mod v2_startup {
    use super::*;
    use crate::adapters::fs::data_dir::DataDirError;
    use crate::core::KindRegistry;
    use crate::model::{
        plugin_hash, KindId, PluginInstall, Release, Scope, SpawnSpec, TermEvent, TermInfo,
        TrustFile,
    };
    use crate::ports::{
        AttachOptions, Attachment, BackendResult, Capabilities, LoaderEngineError, LoaderEvents,
        LoaderRequest, McpAccess, McpProcess, McpProcessLaunch, McpSpawnFailure, PromptOutcome,
        ViewCheckError, ViewDiagnostic,
    };
    use crate::testing::{FakeBackend, FakeConfig, ShortTempDir, WireClient};
    use combine_protocol::TermId;
    use futures::stream::BoxStream;
    use serde_json::Value;
    use std::fs;
    use std::sync::atomic::AtomicU64;
    use std::sync::{mpsc, Mutex};
    use std::time::{Duration, Instant};
    use tokio::sync::{oneshot, Notify};
    use tokio::time::timeout;

    const WAIT: Duration = Duration::from_secs(10);
    const VIEW: &str = r#"{"node":"unknown"}"#;
    type Expired = Arc<dyn Fn() -> bool + Send + Sync>;

    struct NeverSpawn;

    impl McpProcessSpawner for NeverSpawn {
        fn spawn(&self, _: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure> {
            panic!("V2 startup must not execute an MCP process")
        }
    }

    fn startup(dir: &ShortTempDir, configured: bool) -> Startup {
        let flag = dir.path().join("daemon.json");
        Startup::open(
            ResolvedConfig {
                data_dir: dir.path().join("data"),
                socket: dir.sock("daemon.sock"),
                backend: backend::BackendChoice::Fake,
            },
            configured.then_some(flag.as_path()),
            &DaemonEnv::default(),
            Arc::new(NeverSpawn),
            None,
        )
        .unwrap()
    }

    fn inputs<A>(
        checker: Arc<dyn ViewCheck>,
        loader_limits: LoaderLimits,
        activate: A,
    ) -> StartupInputs<impl Future<Output = Result<Arc<dyn TerminalBackend>, StartError>>, A>
    where
        A: FnOnce(PreparedTrust, &mut ServerParts),
    {
        StartupInputs {
            backend: backend::build(&backend::BackendChoice::Fake),
            checker,
            loader_limits,
            activate,
        }
    }

    fn install(dir: &ShortTempDir) {
        let manifest = br#"{"version":1,"name":"acme","release":"1.0.0","kinds":["dot"]}"#;
        let kind =
            format!(r#"{{"version":1,"title":"Dot","record":{{"type":"object"}},"view":{VIEW}}}"#);
        let files = [
            ("plugin.json", manifest.as_slice()),
            ("kinds/dot.json", kind.as_bytes()),
        ];
        let hash = plugin_hash(&files);
        let folder = dir.path().join("plugins").join(&hash);
        fs::create_dir_all(folder.join("kinds")).unwrap();
        for (name, bytes) in files {
            fs::write(folder.join(name), bytes).unwrap();
        }
        let file = TrustFile::empty()
            .with_install(PluginInstall {
                scope: Scope::Host,
                name: "acme".into(),
                release: Release::parse("1.0.0").unwrap(),
                hash,
                at_ms: 1,
            })
            .unwrap();
        fs::write(dir.path().join("trust.json"), file.encode()).unwrap();
    }

    struct Observe {
        real: Arc<dyn ViewCheck>,
        socket: PathBuf,
        seen: Mutex<Vec<Value>>,
    }

    impl ViewCheck for Observe {
        fn check(
            &self,
            view: &str,
            expired: Expired,
            stop: Arc<AtomicBool>,
        ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
            assert!(
                !self.socket.exists(),
                "checking after the daemon bound its socket"
            );
            self.seen
                .lock()
                .unwrap()
                .push(serde_json::from_str(view).unwrap());
            self.real.check(view, expired, stop)
        }
    }

    fn shipped_view(registry: &KindRegistry, name: &str) -> Value {
        let id = KindId::new("combine", name).unwrap();
        registry.resolve(&id).unwrap().view().unwrap().clone()
    }

    #[tokio::test]
    async fn shipped_kinds_are_checked_before_serving_with_or_without_host_trust() {
        let registry = KindRegistry::with_built_ins().unwrap();
        let shipped = [
            "branch-review",
            "checks",
            "diff",
            "issue-detail",
            "issue-list",
            "pr-detail",
            "pr-list",
        ]
        .map(|name| shipped_view(&registry, name));
        for configured in [true, false] {
            let dir = ShortTempDir::new();
            if configured {
                install(&dir);
            }
            let startup = startup(&dir, configured);
            let socket = startup.resolved.socket.clone();
            let check = Arc::new(Observe {
                real: loader::build_view_check(),
                socket: socket.clone(),
                seen: Mutex::default(),
            });
            let (stop, stopped) = oneshot::channel();
            let (serving, engine) = oneshot::channel();
            let checker = check.clone();
            let task = tokio::spawn(async move {
                let mut shutdown = std::pin::pin!(async {
                    let _ = stopped.await;
                });
                // A failed ordinary pool must not prevent a daemon with checked kinds from serving.
                let limits = LoaderLimits {
                    memory_limit: 0,
                    ..LoaderLimits::default()
                };
                startup
                    .serve(
                        inputs(checker, limits, |trust, parts| {
                            assert!(serving.send(Arc::clone(&parts.loader_engine)).is_ok());
                            trust.activate(parts);
                        }),
                        shutdown.as_mut(),
                        ServeOptions::default(),
                    )
                    .await
            });
            timeout(WAIT, async {
                while !socket.exists() {
                    assert!(!task.is_finished(), "daemon stopped before binding");
                    tokio::time::sleep(Duration::from_millis(5)).await;
                }
            })
            .await
            .unwrap();
            tokio::task::spawn_blocking(move || WireClient::open(&socket))
                .await
                .unwrap();
            let engine = timeout(WAIT, engine).await.unwrap().unwrap();
            let run = engine.run(LoaderRequest {
                checkout: None,
                source: "export default () => [];".into(),
                params: "{}".into(),
                selection: None,
                allowed_cli: None,
                mcp_access: McpAccess::Denied,
                events: LoaderEvents::default(),
                stream_mode: crate::ports::StreamMode::Off,
                time_limit_secs: crate::model::TIME_LIMIT_DEFAULT_SECS,
                record_schema: None,
                page: None,
            });
            assert!(matches!(
                timeout(WAIT, run).await.unwrap(),
                Err(LoaderEngineError::Unavailable(_))
            ));
            stop.send(()).unwrap();
            assert_eq!(
                timeout(WAIT, task).await.unwrap().unwrap().unwrap(),
                Served::Stopped
            );
            let mut expected = shipped.to_vec();
            if configured {
                expected.push(serde_json::from_str(VIEW).unwrap());
            }
            // The watcher may reread, but it must not recheck an unchanged authored refusal.
            assert_eq!(*check.seen.lock().unwrap(), expected);
        }
    }

    struct Broken {
        real: Arc<dyn ViewCheck>,
        authored: bool,
    }

    impl ViewCheck for Broken {
        fn check(
            &self,
            _: &str,
            expired: Expired,
            stop: Arc<AtomicBool>,
        ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
            if self.authored {
                self.real.check(VIEW, expired, stop)
            } else {
                Err(ViewCheckError::Unavailable)
            }
        }
    }

    #[tokio::test]
    async fn a_bad_or_uncheckable_shipped_view_is_fatal_even_without_host_trust() {
        for (authored, reason) in [
            (
                true,
                "the view at /node names no node the view language has",
            ),
            (
                false,
                "the view check could not finish (checker unavailable)",
            ),
        ] {
            let dir = ShortTempDir::new();
            let startup = startup(&dir, false);
            let mut shutdown = std::pin::pin!(std::future::pending());
            let error = startup
                .serve(
                    inputs(
                        Arc::new(Broken {
                            real: loader::build_view_check(),
                            authored,
                        }),
                        LoaderLimits::default(),
                        PreparedTrust::activate,
                    ),
                    shutdown.as_mut(),
                    ServeOptions::default(),
                )
                .await
                .unwrap_err();
            assert!(matches!(error, StartError::Runtime(_)));
            assert_eq!(
                error.to_string(),
                format!("the kind combine/branch-review: {reason}")
            );
            assert_no_listener(&dir);
        }
    }

    struct HeldRead {
        real: Arc<dyn ViewCheck>,
        entered: Mutex<Option<oneshot::Sender<()>>>,
        cancelled: Mutex<Option<oneshot::Sender<()>>>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    impl ViewCheck for HeldRead {
        fn check(
            &self,
            view: &str,
            expired: Expired,
            stop: Arc<AtomicBool>,
        ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
            if view != VIEW {
                return self.real.check(view, expired, stop);
            }
            self.entered
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            let until = Instant::now() + WAIT;
            while !stop.load(Ordering::Relaxed) {
                assert!(
                    Instant::now() < until,
                    "cancellation never reached the checker"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
            self.cancelled
                .lock()
                .unwrap()
                .take()
                .unwrap()
                .send(())
                .unwrap();
            self.release.lock().unwrap().recv_timeout(WAIT).unwrap();
            Err(ViewCheckError::TimeLimit)
        }
    }

    fn assert_no_listener(dir: &ShortTempDir) {
        assert!(!dir.sock("daemon.sock").exists());
        assert!(!dir.sock("daemon.sock.lock").exists());
    }

    #[test]
    fn shipped_kinds_share_the_remainder_and_reject_a_late_pass() {
        struct Advance {
            ms: Arc<AtomicU64>,
            first: Value,
            second: Value,
        }
        impl ViewCheck for Advance {
            fn check(
                &self,
                view: &str,
                expired: Expired,
                _: Arc<AtomicBool>,
            ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
                let view: Value = serde_json::from_str(view).unwrap();
                assert!(!expired());
                if self.ms.load(Ordering::Relaxed) == 0 {
                    assert_eq!(view, self.first);
                    self.ms.store(700, Ordering::Relaxed);
                    assert!(!expired());
                } else {
                    assert_eq!(view, self.second);
                    self.ms.store(999, Ordering::Relaxed);
                    assert!(!expired());
                    self.ms.store(1000, Ordering::Relaxed);
                    assert!(expired(), "the second kind must not get a fresh second");
                }
                Ok(Vec::new())
            }
        }

        let base = Instant::now();
        let ms = Arc::new(AtomicU64::new(0));
        let registry = KindRegistry::with_built_ins().unwrap();
        let checker = Advance {
            ms: ms.clone(),
            first: shipped_view(&registry, "branch-review"),
            second: shipped_view(&registry, "checks"),
        };
        let result = panels::check_shipped(&checker, &Arc::default(), move || {
            base + Duration::from_millis(ms.load(Ordering::Relaxed))
        });
        assert_eq!(
            result.unwrap_err().to_string(),
            "the kind combine/checks: the view check could not finish (time limit)"
        );
    }

    #[tokio::test]
    async fn shutdown_joins_the_initial_trust_read_before_releasing_the_data_dir() {
        let dir = ShortTempDir::new();
        install(&dir);
        let startup = startup(&dir, true);
        let data = startup.resolved.data_dir.clone();
        let (entered, entering) = oneshot::channel();
        let (cancelled, cancelling) = oneshot::channel();
        let (release, held) = mpsc::channel();
        let (stop, stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut shutdown = std::pin::pin!(async {
                let _ = stopped.await;
            });
            startup
                .serve(
                    inputs(
                        Arc::new(HeldRead {
                            real: loader::build_view_check(),
                            entered: Mutex::new(Some(entered)),
                            cancelled: Mutex::new(Some(cancelled)),
                            release: Mutex::new(held),
                        }),
                        LoaderLimits::default(),
                        |_, _| panic!("trust watcher started on cancelled preparation"),
                    ),
                    shutdown.as_mut(),
                    ServeOptions::default(),
                )
                .await
        });
        timeout(WAIT, entering).await.unwrap().unwrap();
        stop.send(()).unwrap();
        timeout(WAIT, cancelling).await.unwrap().unwrap();
        assert!(!task.is_finished());
        assert!(matches!(
            DataDir::open(&data),
            Err(DataDirError::Locked { .. })
        ));
        assert_no_listener(&dir);
        release.send(()).unwrap();
        assert_eq!(
            timeout(WAIT, task).await.unwrap().unwrap().unwrap(),
            Served::Cancelled
        );
        assert!(DataDir::open(&data).is_ok());
        assert_no_listener(&dir);
    }

    struct HeldBackend {
        hold_watch: bool,
        entered: Arc<Notify>,
        capabilities: Capabilities,
    }

    #[async_trait::async_trait]
    impl TerminalBackend for HeldBackend {
        fn id(&self) -> &'static str {
            "fake"
        }

        fn instance(&self) -> Option<String> {
            None
        }

        fn capabilities(&self) -> Capabilities {
            self.capabilities
        }

        async fn watch(&self) -> BackendResult<BoxStream<'static, TermEvent>> {
            if self.hold_watch {
                self.entered.notify_one();
                std::future::pending().await
            } else {
                Ok(Box::pin(futures::stream::pending()))
            }
        }

        async fn list(&self) -> BackendResult<Vec<TermInfo>> {
            assert!(!self.hold_watch);
            self.entered.notify_one();
            std::future::pending().await
        }

        async fn spawn(&self, _: SpawnSpec) -> BackendResult<TermId> {
            unreachable!("no socket was bound")
        }

        async fn attach(&self, _: &TermId, _: AttachOptions) -> BackendResult<Box<dyn Attachment>> {
            unreachable!("no socket was bound")
        }

        async fn kill(&self, _: &TermId) -> BackendResult<()> {
            unreachable!("no socket was bound")
        }

        async fn remove(&self, _: &TermId) -> BackendResult<()> {
            unreachable!("no socket was bound")
        }

        async fn send_prompt(&self, _: &TermId, _: &str) -> BackendResult<PromptOutcome> {
            unreachable!("no socket was bound")
        }
    }

    #[tokio::test]
    async fn cancelling_backend_watch_or_list_never_activates_the_trust_watcher() {
        for hold_watch in [true, false] {
            let dir = ShortTempDir::new();
            install(&dir);
            let startup = startup(&dir, true);
            let entered = Arc::new(Notify::new());
            let backend: Arc<dyn TerminalBackend> = Arc::new(HeldBackend {
                hold_watch,
                entered: entered.clone(),
                capabilities: FakeBackend::new(FakeConfig::default()).0.capabilities(),
            });
            let (stop, stopped) = oneshot::channel();
            let (activated, activation) = oneshot::channel();
            let task = tokio::spawn(async move {
                let mut shutdown = std::pin::pin!(async {
                    let _ = stopped.await;
                });
                startup
                    .serve(
                        StartupInputs {
                            backend: std::future::ready(Ok(backend)),
                            checker: loader::build_view_check(),
                            loader_limits: LoaderLimits::default(),
                            activate: |trust: PreparedTrust, parts: &mut ServerParts| {
                                activated.send(()).unwrap();
                                trust.activate(parts);
                            },
                        },
                        shutdown.as_mut(),
                        ServeOptions::default(),
                    )
                    .await
            });
            timeout(WAIT, entered.notified()).await.unwrap();
            stop.send(()).unwrap();
            assert_eq!(
                timeout(WAIT, task).await.unwrap().unwrap().unwrap(),
                Served::Cancelled
            );
            assert!(activation.await.is_err(), "trust watcher was activated");
            assert_no_listener(&dir);
        }
    }
}

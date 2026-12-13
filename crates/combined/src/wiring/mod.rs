//! Entry-point wiring: turns settings into a running daemon.

use std::ffi::OsString;
use std::fmt;
use std::future::Future;
use std::path::Path;
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::Arc;

use crate::adapters::fs::config as config_file;
use crate::adapters::fs::config::DaemonConfigFile;
use crate::adapters::fs::data_dir::DataDir;
use crate::adapters::fs::file_store::FsFileStore;
use crate::adapters::fs::git_probe::FsGitProbe;
use crate::adapters::fs::host_id;
use crate::adapters::fs::project_dirs::FsProjectDirs;
use crate::adapters::fs::scratch_store::FsScratchStore;
use crate::adapters::loader::{DiagramLimits, LoaderLimits};
use crate::core::{
    Core, CoreConfig, Driver, LayoutTiming, PanelTiming, SchedulerSettings, StreamLimits,
    TerminalList,
};
use crate::mcp_server::StderrAudit;
use crate::ports::{FileStore, NoHostTrust, TerminalBackend, WallClock};
use crate::rpc::socket::{self, BindError};
use crate::rpc::{self, ServeError, ServeOptions, ServerParts, ServerStats, StreamParts};
use cli::Command;
use clock::{MonotonicClock, SystemWallClock};
use combine_protocol::{BackendInfo, HostId};
use config::{DaemonConfigError, DaemonEnv};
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
    };
    let mut terminals = TerminalList::new(Box::new(FsGitProbe), backend_info);
    terminals.set_agent_state(backend.capabilities().agent_state);
    Ok(ServerParts {
        driver: Driver::new(core, backend),
        terminals,
        host_id,
        ids,
        clock: MonotonicClock::new(),
        file_store,
        layout_timing,
        project_dirs: Box::new(FsProjectDirs),
        diagram_check: panels.diagram_check,
        wall_clock: panels.wall_clock,
        scratch: panels.scratch,
        panel_timing: panels.timing,
        panel_calls: None,
        caller_identity: None,
        mcp_audit: Arc::new(StderrAudit),
        loader_engine: panels.loader,
        host_trust: Arc::new(NoHostTrust),
        scheduler: SchedulerSettings::production(),
        streams: None,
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
    mut shutdown: Pin<&mut S>,
    stats: Arc<ServerStats>,
    options: ServeOptions,
) -> Result<Served, StartError> {
    let backend = Arc::clone(parts.driver.backend());
    let Some(watched) = rpc::until_shutdown(shutdown.as_mut(), rpc::watch_backend(&*backend)).await
    else {
        return Ok(Served::Cancelled);
    };
    let watched = watched.map_err(StartError::from)?;
    let bound = socket::bind(socket_path)?;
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

/// Runs the daemon until it fails or gets SIGTERM or SIGINT, which write every pending layout
/// before it returns.
fn run_serve(
    config_flag: Option<&Path>,
    limits: &dyn FdLimits,
    mcp_spawner: Arc<dyn crate::ports::McpProcessSpawner>,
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

    // Held until this function returns: it is the data directory's lock.
    let data_dir =
        DataDir::open(&resolved.data_dir).map_err(|error| StartError::Data(error.to_string()))?;
    let host_id = host_id::load_or_create(&data_dir).map_err(|error| match error {
        host_id::HostIdError::Write { .. } => StartError::Runtime(error.to_string()),
        _ => StartError::Data(error.to_string()),
    })?;
    let (ids, id_base) = IdReservation::start(&data_dir.ids_json())?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|error| StartError::Runtime(format!("cannot start the runtime: {error}")))?;

    let layouts_dir = data_dir.path().join("spaces");
    let settings = config::settings_path(config_flag, &env);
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
        // Pele's warm runtime builds now, beside the backend, and lives as long as the daemon.
        let diagram_check = diagram::build(DiagramLimits::default());
        let wall: Arc<dyn WallClock> = Arc::new(SystemWallClock);
        let wiring = sources::build_with_mcp(
            settings,
            env.home.clone(),
            Arc::clone(&wall),
            mcp_spawner,
            #[cfg(feature = "test-support")]
            mcp_https_fixture,
        );
        let mcp = Arc::clone(&wiring.mcp);
        let served = async {
            let host_trust = plugins::build(config::config_dir(config_flag, &env));
            let Some(backend) =
                rpc::until_shutdown(shutdown.as_mut(), backend::build(&resolved.backend)).await
            else {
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
                Arc::new(FsFileStore::with_fallback(layouts_dir)),
                LayoutTiming::default(),
                PanelParts {
                    diagram_check,
                    wall_clock: Arc::clone(&wall),
                    scratch: Arc::new(FsScratchStore::new(data_dir.scratch())),
                    timing: PanelTiming::default(),
                    loader: loader::build_with_mcp(
                        LoaderLimits::default(),
                        Arc::clone(&wall),
                        wiring.sources,
                        wiring.mcp_sources,
                    ),
                },
            )?;
            parts.caller_identity = backend::caller_identity(&resolved.backend);
            parts.host_trust = host_trust;
            parts.streams = Some(StreamParts {
                runner: wiring.streams,
                lane: loader::build_lane(wall),
                settings: wiring.settings,
                limits: StreamLimits::production(),
            });
            serve_after_build_with(
                parts,
                &resolved.socket,
                shutdown.as_mut(),
                Arc::new(ServerStats::new()),
                options,
            )
            .await
        }
        .await;
        mcp.shutdown().await;
        served
    });
    drop(data_dir);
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

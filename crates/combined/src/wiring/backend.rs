//! Builds the terminal backend the daemon runs on.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use futures::future::BoxFuture;

use super::config::{self, DaemonEnv, HerdrCoreSource};
use super::StartError;
use crate::adapters::herdr_core::start::{self, CoreStart, CoreStarted, CoreVersion, START_LIMIT};
use crate::adapters::herdr_core::{HerdrCoreBackend, HerdrCoreCallerIdentity, HerdrCoreConfig};
use crate::ports::{CallerIdentity, TerminalBackend};
use crate::rpc::socket::MAX_SOCKET_PATH;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendChoice {
    HerdrCore {
        socket: PathBuf,
        source: HerdrCoreSource,
    },
    Fake,
}

/// The herdr-core adapter's constructor, given herdr-core's socket.
pub type HerdrCoreFactory =
    fn(PathBuf) -> BoxFuture<'static, Result<Arc<dyn TerminalBackend>, String>>;

/// The herdr-core adapter's constructor (`adapters::herdr_core`, S3), wired in by #23.
pub const HERDR_CORE: Option<HerdrCoreFactory> = Some(herdr_core_factory);

fn herdr_core_factory(
    socket: PathBuf,
) -> BoxFuture<'static, Result<Arc<dyn TerminalBackend>, String>> {
    Box::pin(async move {
        HerdrCoreBackend::connect(HerdrCoreConfig::new(socket))
            .await
            .map(|backend| Arc::new(backend) as Arc<dyn TerminalBackend>)
            .map_err(|error| error.to_string())
    })
}

const PROGRAM: &str = "herdr-core";
const PIN: &str = include_str!("../../../../tools/release/herdr-core.pin");

/// The oldest herdr-core Combine supports, from the release's pin file.
pub fn minimum_core() -> CoreVersion {
    PIN.lines()
        .find_map(|line| CoreVersion::parse(line.strip_prefix("minimum ")?))
        .expect("herdr-core.pin names a minimum (tools/release/herdr_core.py checks it)")
}

/// Homebrew's folders, which a service's `PATH` lacks. `install-cli` looks in the same ones.
const HOMEBREW: [&str; 3] = [
    "/opt/homebrew/bin",
    "/usr/local/bin",
    "/home/linuxbrew/.linuxbrew/bin",
];
/// The daemon's own variables that the start command gets: who the user is, where a core keeps
/// its files, and the login session. herdr-core reads the rest from the login shell. Nothing
/// else is passed on, since the daemon's service file may hold credentials.
const START_ENV: [&str; 16] = [
    "HOME",
    "USER",
    "LOGNAME",
    "SHELL",
    "PATH",
    "TMPDIR",
    "LANG",
    "LC_ALL",
    "LC_CTYPE",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_RUNTIME_DIR",
    "XDG_STATE_HOME",
    "DBUS_SESSION_BUS_ADDRESS",
    "DISPLAY",
    "SSH_AUTH_SOCK",
];

/// The variable that names the herdr-core stand-in a test build may run.
#[cfg(feature = "test-support")]
pub const TEST_HERDR_CORE_VAR: &str = "COMBINE_TEST_HERDR_CORE";

/// Where the herdr-core program may be: `path`'s absolute folders, `~/.local/bin`, Homebrew.
pub fn core_programs(path: Option<&OsString>, home: &Path) -> Vec<PathBuf> {
    let on_path = path.into_iter().flat_map(std::env::split_paths);
    on_path
        .filter(|dir| dir.is_absolute())
        .chain([home.join(".local/bin")])
        .chain(HOMEBREW.map(PathBuf::from))
        .map(|dir| dir.join(PROGRAM))
        .collect()
}

/// How to start the core `choice` names, from the variables `var` reads. The error says why the
/// daemon doesn't: it isn't the user's default core. `programs` is where to look.
pub fn core_start(
    choice: &BackendChoice,
    env: &DaemonEnv,
    var: impl Fn(&str) -> Option<OsString>,
    programs: Vec<PathBuf>,
) -> Result<CoreStart, String> {
    let BackendChoice::HerdrCore { socket, .. } = choice else {
        return Err("the backend isn't herdr-core".to_string());
    };
    let home = env.home.clone().ok_or("HOME isn't set")?;
    config::default_core(socket, env)?;
    // The same folder for the program as for the check, also when it is the fallback.
    let runtime = env.xdg_runtime_dir.clone().map(OsString::from);
    let value = |name: &str| match name {
        "XDG_RUNTIME_DIR" => runtime.clone(),
        _ => var(name),
    };
    let config_home = var("XDG_CONFIG_HOME").map_or_else(|| home.join(".config"), PathBuf::from);
    Ok(CoreStart {
        socket: socket.clone(),
        programs,
        minimum: minimum_core(),
        // A relative folder is one of the command's own folder, `home`.
        config: home.join(config_home).join("herdr-core/config.toml"),
        env: START_ENV
            .into_iter()
            .filter_map(|name| Some((name.into(), value(name)?)))
            .collect(),
        dir: home,
        limit: START_LIMIT,
    })
}

/// [`core_start`] for this process.
#[cfg(not(feature = "test-support"))]
pub fn core_start_from_process(
    choice: &BackendChoice,
    env: &DaemonEnv,
) -> Result<CoreStart, String> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let home = env.home.as_deref().unwrap_or(Path::new("/"));
    let programs = core_programs(var("PATH").as_ref(), home);
    core_start(choice, env, var, programs)
}

/// [`core_start`] for a test build, which never looks for a real herdr-core: it runs the program
/// [`TEST_HERDR_CORE_VAR`] names, and starts nothing without it.
#[cfg(feature = "test-support")]
pub fn core_start_from_process(
    choice: &BackendChoice,
    env: &DaemonEnv,
) -> Result<CoreStart, String> {
    let var = |name: &str| std::env::var_os(name).filter(|value| !value.is_empty());
    let start = core_start(choice, env, var, Vec::new())?;
    let program = var(TEST_HERDR_CORE_VAR).ok_or("a test build names no herdr-core")?;
    Ok(CoreStart {
        programs: vec![program.into()],
        ..start
    })
}

/// [`build`], after starting the core with `start` if no core runs. When the daemon doesn't start
/// this one, a failure says why.
pub async fn build_starting(
    choice: &BackendChoice,
    start: Result<CoreStart, String>,
) -> Result<Arc<dyn TerminalBackend>, StartError> {
    if let BackendChoice::HerdrCore { socket, source } = choice {
        let start = match start {
            Ok(start) => start,
            Err(reason) => {
                return build(choice).await.map_err(|error| match error {
                    StartError::Backend(text) => StartError::Backend(format!(
                        "{text}; combined starts only the default core, and doesn't start this \
                         one: {reason}"
                    )),
                    other => other,
                })
            }
        };
        let still_default = || config::still_default_core(socket, &DaemonEnv::from_process());
        match start::ensure_running(&start, still_default).await {
            Ok(CoreStarted::NotNeeded) => {}
            Ok(CoreStarted::With(program)) => {
                eprintln!("combined: started herdr-core with {}", program.display());
            }
            Err(problem) => {
                return Err(StartError::Backend(format!(
                    "herdr-core is unavailable at {} (from {source}): {problem} (see \
                     docs/daemon.md)",
                    socket.display()
                )))
            }
        }
    }
    build(choice).await
}

pub async fn build(choice: &BackendChoice) -> Result<Arc<dyn TerminalBackend>, StartError> {
    match choice {
        BackendChoice::HerdrCore { socket, source } => {
            check_herdr_core_socket(socket, source)?;
            match HERDR_CORE {
                Some(factory) => factory(socket.clone()).await.map_err(|error| {
                    StartError::Backend(format!(
                        "cannot start the herdr-core backend on {}: {error}",
                        socket.display()
                    ))
                }),
                None => Err(StartError::Backend(
                    "combined was built without the herdr-core adapter".to_string(),
                )),
            }
        }
        BackendChoice::Fake => fake_backend(),
    }
}

/// Who an MCP caller is on this backend; `None` when the backend can't say.
pub fn caller_identity(choice: &BackendChoice) -> Option<Arc<dyn CallerIdentity>> {
    match choice {
        BackendChoice::HerdrCore { socket, .. } => {
            Some(Arc::new(HerdrCoreCallerIdentity::new(socket.clone())))
        }
        BackendChoice::Fake => None,
    }
}

/// Fails fast, without connecting, when herdr-core's socket path is unusable.
fn check_herdr_core_socket(socket: &Path, source: &HerdrCoreSource) -> Result<(), StartError> {
    use std::os::unix::fs::FileTypeExt;

    let problem = if !socket.is_absolute() {
        "the path is not absolute".to_string()
    } else if socket.as_os_str().len() > MAX_SOCKET_PATH {
        format!("the path is over {MAX_SOCKET_PATH} bytes")
    } else {
        match fs::metadata(socket) {
            Ok(meta) if meta.file_type().is_socket() => return Ok(()),
            Ok(_) => "the path exists and is not a socket".to_string(),
            Err(error) => format!("cannot stat it: {error}"),
        }
    };
    Err(StartError::Backend(format!(
        "herdr-core is unavailable at {} (from {source}): {problem}; start that core, or set \
         herdr_core_socket in daemon.json (see docs/daemon.md)",
        socket.display()
    )))
}

#[cfg(feature = "test-support")]
fn fake_backend() -> Result<Arc<dyn TerminalBackend>, StartError> {
    use crate::testing::{FakeBackend, FakeConfig};

    let mut config = FakeConfig::default();
    // A test that stands in for the agents wants a backend their events can be delivered on.
    if std::env::var_os(super::inbox::TEST_AGENT_HOME_VAR).is_some() {
        config.capabilities.agent_state = true;
        config.capabilities.prompt_delivery = true;
    }
    let (backend, _control) = FakeBackend::new(config);
    Ok(backend)
}

#[cfg(not(feature = "test-support"))]
fn fake_backend() -> Result<Arc<dyn TerminalBackend>, StartError> {
    Err(StartError::Config(
        super::config::DaemonConfigError::FAKE_REFUSED.to_string(),
    ))
}

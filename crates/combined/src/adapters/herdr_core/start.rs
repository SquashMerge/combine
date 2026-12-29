//! Starts the user's default core when nothing runs there (SPEC.md, "Hosts and connections").
//! It never stops, restarts, updates or removes one.
//!
//! It runs one herdr-core command that reads the terminal list. herdr-core's CLI starts a stopped
//! core before it answers, takes herdr-core's own start lock and core lock to do so, and gives the
//! core the environment of the user's login shell. A core that is starting, restarting or being
//! updated is waited for, and one that runs is only read. `server start` isn't used, because it
//! gives the core the caller's environment: a service's, with its short `PATH` and the
//! credentials its service file may hold.
//!
//! Only a program of at least [`CoreStart::minimum`] is used: an older one gives the core its
//! caller's environment, and doesn't take the start lock.
//!
//! The command isn't told which socket to use. `HC_SOCKET` would do it, but the core passes that
//! on to every terminal, where it beats a `HC_SESSION` set there. So nothing is started when
//! herdr-core would pick another socket than the one looked at: the caller answers for the
//! environment, and `config.toml` is read here.
//!
//! Every path comes from the caller: nothing here looks at the environment or at a default.

use std::ffi::OsString;
use std::fmt;
use std::io::{self, ErrorKind};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::time::Duration;

use tokio::io::AsyncReadExt;
use tokio::net::{unix::pipe, UnixStream};
use tokio::time::{sleep, timeout, timeout_at, Instant};

/// The longest the command may take. herdr-core gives up by itself before this: it waits up to
/// 15 s for a core that stops, 5 s for the login shell and 15 s for the new core to answer.
pub const START_LIMIT: Duration = Duration::from_secs(60);

/// The longest a connection to the socket may take before the core counts as busy, not gone.
const CONNECT_LIMIT: Duration = Duration::from_secs(2);
const PAUSE: Duration = Duration::from_millis(20);
/// The longest a program may take to say its version, and the most of its answer that is read.
const VERSION_LIMIT: Duration = Duration::from_secs(5);
const VERSION_BYTES: usize = 256;

/// The command: it reads, and herdr-core starts a stopped core for it.
const READ_LIST: [&str; 2] = ["ls", "--json"];

/// A herdr-core version. A prerelease is older than the release of the same numbers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct CoreVersion {
    numbers: [u32; 3],
    release: bool,
}

impl CoreVersion {
    /// Reads `0.1.23`. Anything else after the third number than `+` and build details, such as
    /// `-beta.1`, makes it a prerelease.
    pub fn parse(text: &str) -> Option<CoreVersion> {
        let mut parts = text.splitn(3, '.');
        let (major, minor, rest) = (parts.next()?, parts.next()?, parts.next()?);
        let suffix = rest.trim_start_matches(|c: char| c.is_ascii_digit());
        let patch = &rest[..rest.len() - suffix.len()];
        let number = |part: &str| part.parse::<u32>().ok();
        Some(CoreVersion {
            numbers: [number(major)?, number(minor)?, number(patch)?],
            release: suffix.is_empty() || suffix.starts_with('+'),
        })
    }
}

impl fmt::Display for CoreVersion {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let [major, minor, patch] = self.numbers;
        let prerelease = if self.release { "" } else { " (a prerelease)" };
        write!(f, "{major}.{minor}.{patch}{prerelease}")
    }
}

/// What a start needs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CoreStart {
    /// The default core's socket.
    pub socket: PathBuf,
    /// Where the herdr-core program may be, in order. The first of at least `minimum` is used.
    pub programs: Vec<PathBuf>,
    pub minimum: CoreVersion,
    /// herdr-core's `config.toml`, whose `socket` would move the core.
    pub config: PathBuf,
    /// The command's whole environment.
    pub env: Vec<(OsString, OsString)>,
    /// The command's folder.
    pub dir: PathBuf,
    pub limit: Duration,
}

/// What [`ensure_running`] did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CoreStarted {
    /// It ran nothing: a core answers there, or what is there isn't a missing core. Connecting
    /// says which.
    NotNeeded,
    /// It ran this program, and a core answers now.
    With(PathBuf),
}

enum Found {
    NoCore,
    Something,
}

/// What is at `socket`. Only a missing file and a socket that refuses connections, as a crash
/// leaves it, count as no core. herdr-core replaces such a socket itself, under its lock.
async fn look(socket: &Path) -> Found {
    match std::fs::metadata(socket) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Found::NoCore,
        Ok(meta) if meta.file_type().is_socket() => {}
        _ => return Found::Something,
    }
    match timeout(CONNECT_LIMIT, UnixStream::connect(socket)).await {
        Ok(Err(error))
            if matches!(
                error.kind(),
                ErrorKind::ConnectionRefused | ErrorKind::NotFound
            ) =>
        {
            Found::NoCore
        }
        _ => Found::Something,
    }
}

fn is_program(path: &Path) -> bool {
    path.is_absolute()
        && std::fs::metadata(path)
            .is_ok_and(|meta| meta.is_file() && meta.permissions().mode() & 0o111 != 0)
}

/// The command while it runs. Dropping it ends the command, never a core: the core is in a
/// session of its own, or a service of the user's.
struct Running(Child);

impl Drop for Running {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
}

fn command(program: &Path, start: &CoreStart) -> Command {
    let mut command = Command::new(program);
    command
        .env_clear()
        .envs(start.env.iter().cloned())
        .current_dir(&start.dir)
        .stdin(Stdio::null())
        .process_group(0);
    command
}

/// The version `program` reports, as in `hc 0.1.23`; `None` when it doesn't say one in time.
async fn version_of(program: &Path, start: &CoreStart) -> Option<CoreVersion> {
    let deadline = Instant::now() + VERSION_LIMIT;
    let mut child = command(program, start)
        .arg("--version")
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let stdout = child.stdout.take();
    let _running = Running(child);
    let mut stdout = pipe::Receiver::from_owned_fd(stdout?.into()).ok()?;
    let mut answer = Vec::new();
    while answer.len() < VERSION_BYTES && !answer.contains(&b'\n') {
        match timeout_at(deadline, stdout.read_buf(&mut answer)).await {
            Ok(Ok(0)) => break,
            Ok(Ok(_)) => {}
            _ => return None,
        }
    }
    let answer = String::from_utf8_lossy(&answer);
    CoreVersion::parse(answer.lines().next()?.split_whitespace().nth(1)?)
}

/// The command that updates the herdr-core at `program`. Nothing here runs it. `install-cli`
/// names the same ones.
fn update_command(program: &Path) -> String {
    let real = std::fs::canonicalize(program).unwrap_or_else(|_| program.to_path_buf());
    let real = real.to_string_lossy();
    if real.contains("/Cellar/") {
        "`brew upgrade herdr-core`".to_string()
    } else if real.starts_with("/nix/store/") {
        "in your Nix configuration".to_string()
    } else if real.contains("/mise/installs/") {
        "`mise upgrade herdr-core`".to_string()
    } else {
        format!("`{} update`", program.display())
    }
}

/// The first program of at least the minimum. The error names one that isn't, or says how to
/// get one.
async fn choose(start: &CoreStart) -> Result<&Path, String> {
    let mut refused = None;
    for program in start.programs.iter().filter(|path| is_program(path)) {
        let version = version_of(program, start).await;
        if version.is_some_and(|version| version >= start.minimum) {
            return Ok(program);
        }
        refused.get_or_insert((program, version));
    }
    let minimum = start.minimum;
    Err(match refused {
        Some((program, Some(version))) => format!(
            "herdr-core isn't running, and {} is {version}: combined starts {minimum} or newer. \
             Update it ({}), or start it yourself",
            program.display(),
            update_command(program)
        ),
        Some((program, None)) => format!(
            "herdr-core isn't running, and {} doesn't say its version: combined starts \
             {minimum} or newer",
            program.display()
        ),
        None => "herdr-core isn't running, and no herdr-core program was found to start it with; \
                 run install-cli from the Combine release, or install herdr-core yourself"
            .to_string(),
    })
}

/// Refuses a start when herdr-core's `config.toml` moves the core, or may do so. This is no TOML
/// parser. A line that sets `socket` counts wherever it is, and so does a key in quotes, whose
/// escapes can spell `socket`: a needless refusal only means that the user starts the core.
fn check_config(config: &Path) -> Result<(), String> {
    let problem = match std::fs::read_to_string(config) {
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => format!("can't be read ({error})"),
        Ok(text) => {
            let mut keys = text
                .trim_start_matches('\u{feff}')
                .lines()
                .filter_map(|line| Some(line.split_once('=')?.0.trim()));
            match keys.find(|key| *key == "socket" || key.starts_with(['"', '\''])) {
                Some("socket") => "sets `socket`".to_string(),
                Some(_) => "has a key in quotes, which may be `socket`".to_string(),
                None => return Ok(()),
            }
        }
    };
    Err(format!(
        "herdr-core isn't running, and combined doesn't start it, because {} {problem}. Start it \
         yourself, and set herdr_core_socket in daemon.json to the socket it uses",
        config.display()
    ))
}

/// Runs `program` once; `None` when it passed the limit and was ended. Its own messages go to
/// the daemon's standard error.
async fn run(program: &Path, start: &CoreStart) -> io::Result<Option<ExitStatus>> {
    let mut running = Running(
        command(program, start)
            .args(READ_LIST)
            .stdout(Stdio::null())
            .stderr(Stdio::inherit())
            .spawn()?,
    );
    let deadline = Instant::now() + start.limit;
    loop {
        if let Some(status) = running.0.try_wait()? {
            return Ok(Some(status));
        }
        if Instant::now() >= deadline {
            return Ok(None);
        }
        sleep(PAUSE).await;
    }
}

/// Starts the core at `start.socket` if there is none, once. The error says what to do.
/// `still_default` says whether that is the default core's socket now: it is asked right before
/// the start, since finding the program can take seconds.
pub async fn ensure_running(
    start: &CoreStart,
    still_default: impl Fn() -> Result<(), String>,
) -> Result<CoreStarted, String> {
    if let Found::Something = look(&start.socket).await {
        return Ok(CoreStarted::NotNeeded);
    }
    let program = choose(start).await?;
    still_default()?;
    check_config(&start.config)?;
    // Again: something may have come there meanwhile, and the start would take its place.
    if let Found::Something = look(&start.socket).await {
        return Ok(CoreStarted::NotNeeded);
    }
    let by_hand = format!(
        "run `{} server start` in a terminal to see why",
        program.display()
    );
    match run(program, start).await {
        Err(error) => {
            return Err(format!(
                "herdr-core isn't running, and {} can't be run: {error}",
                program.display()
            ))
        }
        Ok(None) => {
            return Err(format!(
                "herdr-core didn't start within {} s; {by_hand}",
                start.limit.as_secs()
            ))
        }
        Ok(Some(status)) if !status.success() => {
            return Err(format!("herdr-core didn't start ({status}); {by_hand}"))
        }
        Ok(Some(_)) => {}
    }
    match look(&start.socket).await {
        Found::Something => Ok(CoreStarted::With(program.to_path_buf())),
        Found::NoCore => Err(format!(
            "{} ran, but no core listens there; {by_hand}",
            program.display()
        )),
    }
}

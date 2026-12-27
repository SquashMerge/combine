//! Runs an allowlisted command with `std::process`: the arguments are passed as an argv array
//! and never interpolated by a shell, with a cleared environment, the space's folder as the
//! working directory, and its own process group so a timeout or a cancel stops the whole tree.
//! The approved program may itself be a script, run by its interpreter, or on macOS by /bin/sh
//! when it has no `#!` line (the platform's spawn does that; on Linux such a script fails to
//! start); either way its argv reaches it as literal words. It logs nothing: stderr is sent to the null device and never read, and no output,
//! argument or environment value is written anywhere. Of a failed command's output it keeps only the
//! HTTP status of a web API's error.

use std::collections::BTreeMap;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use crate::ports::{
    CliCommand, CommandDone, CommandEnd, CommandFailure, RunningCommand, SourceRunner,
    CLI_OUTPUT_MAX_BYTES,
};

/// The PATH every command gets.
pub const CLI_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
/// The LANG every command gets.
pub const CLI_LANG: &str = "en_US.UTF-8";

/// The longest the runner waits to reap a killed command before reporting, so the report lands
/// inside the kill grace.
pub(super) const REAP_WAIT: Duration = Duration::from_millis(250);

/// What the helper threads and `cancel` tell the supervising thread.
enum Event {
    Output(Vec<u8>),
    Overflow,
    ReadError,
    /// The child was reaped: its exit code, or none when a signal ended it.
    Exited(Option<i32>),
    Cancel,
}

/// The CLI runner. `home` is the daemon's own HOME, passed to each command when it has one.
pub struct CliRunner {
    home: Option<PathBuf>,
}

impl CliRunner {
    pub fn new(home: Option<PathBuf>) -> CliRunner {
        CliRunner { home }
    }
}

struct Handle {
    events: Option<mpsc::Sender<Event>>,
}

impl RunningCommand for Handle {
    fn cancel(&self) {
        if let Some(events) = &self.events {
            let _ = events.send(Event::Cancel);
        }
    }
}

impl SourceRunner for CliRunner {
    fn start(&self, command: CliCommand, done: CommandDone) -> Box<dyn RunningCommand> {
        let (events_tx, events_rx) = mpsc::channel();
        let done = Arc::new(Mutex::new(Some(done)));
        let home = self.home.clone();
        let supervisor = {
            let done = Arc::clone(&done);
            let events_tx = events_tx.clone();
            thread::Builder::new()
                .name("combined-cli".to_string())
                .spawn(move || {
                    let end = supervise(command, home, events_tx, &events_rx);
                    finish(&done, end);
                })
        };
        if supervisor.is_err() {
            finish(&done, CommandEnd::Failed(CommandFailure::Spawn));
            return Box::new(Handle { events: None });
        }
        Box::new(Handle {
            events: Some(events_tx),
        })
    }
}

fn finish(done: &Mutex<Option<CommandDone>>, end: CommandEnd) {
    let done = done.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(done) = done {
        done(end);
    }
}

fn supervise(
    command: CliCommand,
    home: Option<PathBuf>,
    events_tx: mpsc::Sender<Event>,
    events: &mpsc::Receiver<Event>,
) -> CommandEnd {
    if !Path::new(&command.cwd).is_dir() {
        return CommandEnd::Failed(CommandFailure::Spawn);
    }
    let mut process = command_setup(
        &command.program,
        &command.args,
        &command.env,
        &command.cwd,
        home.as_deref(),
    );
    let started = Instant::now();
    let mut child = match process.spawn() {
        Ok(child) => child,
        Err(_) => return CommandEnd::Failed(CommandFailure::Spawn),
    };
    let pid = child.id();
    let deadline = started + Duration::from_millis(command.timeout_ms);

    let stdout = child.stdout.take();
    let reader_tx = events_tx.clone();
    let reader = thread::Builder::new()
        .name("combined-cli-out".to_string())
        .spawn(move || {
            let Some(stdout) = stdout else {
                let _ = reader_tx.send(Event::ReadError);
                return;
            };
            let mut bytes = Vec::new();
            let event = match stdout
                .take(CLI_OUTPUT_MAX_BYTES as u64 + 1)
                .read_to_end(&mut bytes)
            {
                Ok(_) if bytes.len() > CLI_OUTPUT_MAX_BYTES => Event::Overflow,
                Ok(_) => Event::Output(bytes),
                Err(_) => Event::ReadError,
            };
            let _ = reader_tx.send(event);
        });
    let waiter = thread::Builder::new()
        .name("combined-cli-wait".to_string())
        .spawn(move || {
            let code = child.wait().ok().and_then(|status| status.code());
            let _ = events_tx.send(Event::Exited(code));
        });
    if reader.is_err() || waiter.is_err() {
        kill_group(pid);
        return CommandEnd::Failed(CommandFailure::Io);
    }

    let mut output: Option<Vec<u8>> = None;
    let mut exit: Option<Option<i32>> = None;
    loop {
        if output.is_some() {
            if let Some(code) = exit {
                return match (code, output) {
                    (Some(0), Some(stdout)) => CommandEnd::Exited { stdout },
                    (Some(code), stdout) => {
                        let http = stdout.as_deref().and_then(http_error);
                        CommandEnd::Failed(match http {
                            Some(http) => CommandFailure::Http { status: code, http },
                            None => CommandFailure::Status(code),
                        })
                    }
                    (None, _) => CommandEnd::Failed(CommandFailure::Signal),
                };
            }
        }
        let wait = deadline.saturating_duration_since(Instant::now());
        match events.recv_timeout(wait) {
            Ok(Event::Output(bytes)) => output = Some(bytes),
            Ok(Event::Exited(code)) => exit = Some(code),
            Ok(Event::Overflow) => {
                return stop(
                    pid,
                    exit.is_some(),
                    events,
                    CommandEnd::Failed(CommandFailure::TooLarge),
                )
            }
            Ok(Event::ReadError) => {
                return stop(
                    pid,
                    exit.is_some(),
                    events,
                    CommandEnd::Failed(CommandFailure::Io),
                )
            }
            Ok(Event::Cancel) => return stop(pid, exit.is_some(), events, CommandEnd::Cancelled),
            Err(RecvTimeoutError::Timeout) => {
                return stop(pid, exit.is_some(), events, CommandEnd::TimedOut)
            }
            Err(RecvTimeoutError::Disconnected) => return CommandEnd::Failed(CommandFailure::Io),
        }
    }
}

/// The longest output of a failed command that is looked at for an HTTP status.
const HTTP_ERROR_MAX_BYTES: usize = 64 * 1024;

/// The HTTP status a failed command's output names: `{ "message": …, "status": "404" }`, the error
/// GitHub's API answers with and `gh api` prints. Only the number leaves this function.
fn http_error(stdout: &[u8]) -> Option<u16> {
    #[derive(serde::Deserialize)]
    struct ApiError<'a> {
        #[serde(rename = "message", borrow)]
        _message: std::borrow::Cow<'a, str>,
        #[serde(borrow)]
        status: std::borrow::Cow<'a, str>,
    }
    if stdout.len() > HTTP_ERROR_MAX_BYTES {
        return None;
    }
    let error: ApiError = serde_json::from_slice(stdout).ok()?;
    let digits = error.status.len() == 3 && error.status.bytes().all(|byte| byte.is_ascii_digit());
    let status = error.status.parse().ok().filter(|_| digits)?;
    (400..=599).contains(&status).then_some(status)
}

/// Kills the group, waits at most [`REAP_WAIT`] for the child to be reaped, and gives `end`.
fn stop(pid: u32, reaped: bool, events: &mpsc::Receiver<Event>, end: CommandEnd) -> CommandEnd {
    kill_and_reap(pid, reaped, events, |event| {
        matches!(event, Event::Exited(_))
    });
    end
}

/// The command both runners start: argv with no shell, a cleared environment with the fixed
/// PATH and LANG, `home` as HOME when there is one, then the entry's own environment, `cwd` as
/// the working folder, stdin and stderr on the null device, stdout piped, and a process group
/// of its own.
pub(super) fn command_setup(
    program: &str,
    args: &[String],
    env: &BTreeMap<String, String>,
    cwd: &str,
    home: Option<&Path>,
) -> Command {
    let mut process = Command::new(program);
    process
        .args(args)
        .env_clear()
        .env("PATH", CLI_PATH)
        .env("LANG", CLI_LANG);
    if let Some(home) = home {
        process.env("HOME", home);
    }
    process
        .envs(env)
        .current_dir(cwd)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0);
    process
}

/// Kills the group, then, unless the child was `reaped` already, waits at most [`REAP_WAIT`]
/// for an event `is_exit` calls the child's reaping, dropping the other events it sees.
pub(super) fn kill_and_reap<T>(
    pid: u32,
    reaped: bool,
    events: &mpsc::Receiver<T>,
    is_exit: impl Fn(&T) -> bool,
) {
    kill_group(pid);
    if !reaped {
        let give_up = Instant::now() + REAP_WAIT;
        loop {
            let wait = give_up.saturating_duration_since(Instant::now());
            match events.recv_timeout(wait) {
                Ok(event) if !is_exit(&event) => {}
                _ => break,
            }
        }
    }
}

/// Sends SIGKILL to the command's process group with `/bin/kill`, ignoring its status.
pub(super) fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

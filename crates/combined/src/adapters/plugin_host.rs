//! Runs the `combine` installed beside the daemon for one plugin request: the request on its
//! standard input, one JSON reply on its standard output. The child gets a cleared environment
//! and its own process group, so a time limit or a shutdown stops everything it started. Only
//! its exit status is ever logged.

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    PluginHelperAction, PluginHelperReply, PluginHelperRequest, PLUGIN_HELPER_REPLY_MAX_BYTES,
    PLUGIN_HELPER_REQUEST_MAX_BYTES,
};
use serde::Deserialize;

use crate::ports::{PluginHost, PluginHostError};

/// The longest a helper may run before it is killed.
pub const PLUGIN_HELPER_LIMIT: Duration = Duration::from_secs(25);
const HELPER_PATH: &str = "/usr/bin:/bin:/usr/sbin:/sbin";
const HELPER_LANG: &str = "en_US.UTF-8";
/// The exit status of a `combine` asked for a command it doesn't have.
const USAGE_STATUS: i32 = 2;
/// The longest a killed helper is waited for.
const REAP_WAIT: Duration = Duration::from_secs(1);

enum Event {
    Output(Vec<u8>),
    Unreadable,
    /// The child was reaped: its exit code, or none when a signal ended it.
    Exited(Option<i32>),
    Stop,
}

#[derive(Default)]
struct Calls {
    stopped: bool,
    next: u64,
    running: BTreeMap<u64, mpsc::Sender<Event>>,
}

/// The plugin helper as a child process.
pub struct HelperPluginHost {
    program: PathBuf,
    config: PathBuf,
    home: Option<PathBuf>,
    limit: Duration,
    after_commit: Box<dyn Fn() + Send + Sync>,
    calls: Mutex<Calls>,
    ended: Condvar,
}

impl HelperPluginHost {
    /// `program` is run as `program plugin helper --config <config>`. `after_commit` runs after
    /// every commit, answered or not, before `call` returns.
    pub fn new(
        program: PathBuf,
        config: PathBuf,
        home: Option<PathBuf>,
        limit: Duration,
        after_commit: Box<dyn Fn() + Send + Sync>,
    ) -> Self {
        HelperPluginHost {
            program,
            config,
            home,
            limit,
            after_commit,
            calls: Mutex::default(),
            ended: Condvar::new(),
        }
    }

    fn calls(&self) -> MutexGuard<'_, Calls> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn run(&self, request: &PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        let input = serde_json::to_vec(request).map_err(|_| PluginHostError::Unavailable)?;
        if input.len() > PLUGIN_HELPER_REQUEST_MAX_BYTES {
            return Err(PluginHostError::Unavailable);
        }
        let (events_tx, events) = mpsc::channel();
        let id = {
            let mut calls = self.calls();
            if calls.stopped {
                return Err(PluginHostError::Unavailable);
            }
            calls.next += 1;
            let id = calls.next;
            calls.running.insert(id, events_tx.clone());
            id
        };
        let answer = self.supervise(input, request.version, events_tx, &events);
        self.calls().running.remove(&id);
        self.ended.notify_all();
        answer
    }

    fn supervise(
        &self,
        input: Vec<u8>,
        version: u32,
        events_tx: mpsc::Sender<Event>,
        events: &mpsc::Receiver<Event>,
    ) -> Result<PluginHelperReply, PluginHostError> {
        let mut command = Command::new(&self.program);
        command
            .args(["plugin", "helper", "--config"])
            .arg(&self.config)
            .env_clear()
            .env("PATH", HELPER_PATH)
            .env("LANG", HELPER_LANG)
            .current_dir("/")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .process_group(0);
        if let Some(home) = &self.home {
            command.env("HOME", home);
        }
        let deadline = Instant::now() + self.limit;
        let mut child = command.spawn().map_err(|error| {
            eprintln!(
                "combined: cannot run the plugin helper {}: {error}",
                self.program.display()
            );
            match error.kind() {
                ErrorKind::NotFound | ErrorKind::PermissionDenied => PluginHostError::Mismatch,
                _ => PluginHostError::Unavailable,
            }
        })?;
        let pid = child.id();
        let (stdin, stdout) = (child.stdin.take(), child.stdout.take());
        let writer = thread::Builder::new()
            .name("combined-plugin-in".to_string())
            .spawn(move || {
                if let Some(mut stdin) = stdin {
                    // A helper that exits without reading shows in its status and output.
                    let _ = stdin.write_all(&input);
                }
            });
        let output_tx = events_tx.clone();
        let reader = thread::Builder::new()
            .name("combined-plugin-out".to_string())
            .spawn(move || {
                let mut bytes = Vec::new();
                let limit = PLUGIN_HELPER_REPLY_MAX_BYTES as u64 + 1;
                let read = stdout.map(|stdout| stdout.take(limit).read_to_end(&mut bytes));
                let event = match read {
                    Some(Ok(_)) if bytes.len() <= PLUGIN_HELPER_REPLY_MAX_BYTES => {
                        Event::Output(bytes)
                    }
                    _ => Event::Unreadable,
                };
                let _ = output_tx.send(event);
            });
        let waiter = thread::Builder::new()
            .name("combined-plugin-wait".to_string())
            .spawn(move || {
                let status = child.wait().ok().and_then(|status| status.code());
                let _ = events_tx.send(Event::Exited(status));
            });
        if writer.is_err() || reader.is_err() || waiter.is_err() {
            kill_group(pid);
            return Err(PluginHostError::NoAnswer);
        }

        let mut output: Option<Vec<u8>> = None;
        let mut exit = None;
        let why = loop {
            if let (Some(output), Some(status)) = (&output, exit) {
                return read_reply(output, status, version);
            }
            match events.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::Output(bytes)) => output = Some(bytes),
                Ok(Event::Exited(status)) => exit = Some(status),
                Ok(Event::Unreadable) => break "gave no readable reply within its size limit",
                Ok(Event::Stop) => break "was stopped with the daemon",
                Err(RecvTimeoutError::Timeout) => break "passed its time limit",
                Err(RecvTimeoutError::Disconnected) => break "could not be watched",
            }
        };
        kill_group(pid);
        if exit.is_none() {
            let give_up = Instant::now() + REAP_WAIT;
            while let Ok(event) =
                events.recv_timeout(give_up.saturating_duration_since(Instant::now()))
            {
                if matches!(event, Event::Exited(_)) {
                    break;
                }
            }
        }
        eprintln!("combined: the plugin helper {why} and was killed");
        Err(PluginHostError::NoAnswer)
    }
}

/// The reply of a helper that ended with `status` after writing `output`. The version is read
/// first and alone, so a reply of another version is told apart however else it differs.
fn read_reply(
    output: &[u8],
    status: Option<i32>,
    version: u32,
) -> Result<PluginHelperReply, PluginHostError> {
    #[derive(Deserialize)]
    struct Version {
        version: u32,
    }
    // A parse error can quote the output, so only a fixed reason is logged.
    let failed = |why: &str, error| {
        eprintln!("combined: the plugin helper {why}");
        Err(error)
    };
    let invalid = "wrote a reply that isn't valid JSON of this protocol";
    match status {
        Some(0) => {}
        Some(status) => {
            let error = if status == USAGE_STATUS && output.is_empty() {
                PluginHostError::NoReply
            } else {
                PluginHostError::NoAnswer
            };
            return failed(&format!("exited with status {status}"), error);
        }
        None => return failed("was ended by a signal", PluginHostError::NoAnswer),
    }
    match serde_json::from_slice::<Version>(output) {
        Ok(reply) if reply.version != version => {
            let why = format!(
                "replied with protocol version {}, not {version}",
                reply.version
            );
            return failed(&why, PluginHostError::Mismatch);
        }
        Ok(_) => {}
        Err(_) => return failed(invalid, PluginHostError::NoAnswer),
    }
    serde_json::from_slice(output).or_else(|_| failed(invalid, PluginHostError::NoAnswer))
}

/// Sends SIGKILL to the helper's process group with `/bin/kill`, ignoring its status.
fn kill_group(pid: u32) {
    let _ = Command::new("/bin/kill")
        .args(["-KILL", "--", &format!("-{pid}")])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

impl PluginHost for HelperPluginHost {
    fn call(&self, request: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        let commit = matches!(request.action, PluginHelperAction::Commit { .. });
        let answer = self.run(&request);
        if commit {
            (self.after_commit)();
        }
        answer
    }

    fn shutdown(&self) {
        let mut calls = self.calls();
        calls.stopped = true;
        for call in calls.running.values() {
            let _ = call.send(Event::Stop);
        }
        let _ = self
            .ended
            .wait_timeout_while(calls, REAP_WAIT * 2, |calls| !calls.running.is_empty());
    }
}

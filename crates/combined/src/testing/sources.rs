#![cfg(feature = "test-support")]
//! Fakes for the CLI source broker: a runner a test finishes by hand, a clock and a settings
//! file a test sets.

use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde_json::{json, Value};

use crate::model::{parse_host_settings, HostSettings, Millis, SettingsError, SpaceId};
use crate::ports::{
    ApprovedMcp, CliCommand, CommandDone, CommandEnd, McpExecution, McpFailure, McpGrant,
    McpGrants, McpResult, McpRunner, McpTool, Monotonic, RunningCommand, SettingsSnapshot,
    SettingsState, SettingsWatch, SourceRunner, StreamCommand, StreamEnd, StreamLine, StreamRunner,
    StreamSink,
};

/// How long a wait for a start gives up.
const WAIT_BOUND: Duration = Duration::from_secs(10);

struct Started {
    command: CliCommand,
    done: Option<CommandDone>,
    cancelled: Arc<AtomicBool>,
}

#[derive(Default)]
struct RunnerState {
    started: Vec<Started>,
}

/// A [`SourceRunner`] that runs nothing: it records each start and ends it when a test says.
#[derive(Default)]
pub struct FakeSourceRunner {
    state: Mutex<RunnerState>,
    changed: Condvar,
}

struct Handle {
    cancelled: Arc<AtomicBool>,
}

impl RunningCommand for Handle {
    fn cancel(&self) {
        self.cancelled.store(true, Ordering::SeqCst);
    }
}

impl FakeSourceRunner {
    pub fn new() -> FakeSourceRunner {
        FakeSourceRunner::default()
    }

    fn lock(&self) -> MutexGuard<'_, RunnerState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// How many commands were started.
    pub fn starts(&self) -> usize {
        self.lock().started.len()
    }

    /// The `i`th command started. Panics when there is none.
    pub fn command(&self, i: usize) -> CliCommand {
        self.lock().started[i].command.clone()
    }

    /// Waits until at least `n` commands were started. False after 10 s.
    pub fn wait_for_starts(&self, n: usize) -> bool {
        let mut state = self.lock();
        while state.started.len() < n {
            let (guard, result) = self
                .changed
                .wait_timeout(state, WAIT_BOUND)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
            if result.timed_out() {
                return state.started.len() >= n;
            }
        }
        true
    }

    /// Ends the `i`th command with `end`, on the calling thread. Panics when it already ended.
    pub fn finish(&self, i: usize, end: CommandEnd) {
        let done = self.lock().started[i]
            .done
            .take()
            .expect("the command already ended");
        done(end);
    }

    /// Whether the `i`th command was cancelled.
    pub fn cancelled(&self, i: usize) -> bool {
        self.lock().started[i].cancelled.load(Ordering::SeqCst)
    }
}

impl SourceRunner for FakeSourceRunner {
    fn start(&self, command: CliCommand, done: CommandDone) -> Box<dyn RunningCommand> {
        let cancelled = Arc::new(AtomicBool::new(false));
        self.lock().started.push(Started {
            command,
            done: Some(done),
            cancelled: Arc::clone(&cancelled),
        });
        self.changed.notify_all();
        Box::new(Handle { cancelled })
    }
}

struct StreamStarted {
    space: SpaceId,
    command: StreamCommand,
    sink: Arc<dyn StreamSink>,
}

#[derive(Default)]
struct StreamState {
    started: Vec<StreamStarted>,
}

struct StreamHandle {
    cancels: Arc<AtomicUsize>,
    kills: Arc<AtomicUsize>,
}

impl RunningCommand for StreamHandle {
    fn cancel(&self) {
        self.cancels.fetch_add(1, Ordering::SeqCst);
    }

    fn kill_now(&self) {
        self.kills.fetch_add(1, Ordering::SeqCst);
    }
}

/// A [`StreamRunner`] that runs nothing: it records each start, and a test feeds its lines and
/// ends it.
#[derive(Default)]
pub struct FakeStreamRunner {
    state: Mutex<StreamState>,
    changed: Condvar,
    cancels: Arc<AtomicUsize>,
    kills: Arc<AtomicUsize>,
}

impl FakeStreamRunner {
    pub fn new() -> FakeStreamRunner {
        FakeStreamRunner::default()
    }

    fn lock(&self) -> MutexGuard<'_, StreamState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn sink(&self, i: usize) -> Arc<dyn StreamSink> {
        Arc::clone(&self.lock().started[i].sink)
    }

    /// Every start, in order.
    pub fn starts(&self) -> Vec<(SpaceId, StreamCommand)> {
        self.lock()
            .started
            .iter()
            .map(|started| (started.space.clone(), started.command.clone()))
            .collect()
    }

    /// Waits until at least `n` commands were started. False after 10 s.
    pub fn wait_for_starts(&self, n: usize) -> bool {
        let mut state = self.lock();
        while state.started.len() < n {
            let (guard, result) = self
                .changed
                .wait_timeout(state, WAIT_BOUND)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
            if result.timed_out() {
                return state.started.len() >= n;
            }
        }
        true
    }

    /// How many times a started command was cancelled.
    pub fn cancels(&self) -> usize {
        self.cancels.load(Ordering::SeqCst)
    }

    /// How many times a started command was killed at once, as a stopping daemon kills them.
    pub fn kills(&self) -> usize {
        self.kills.load(Ordering::SeqCst)
    }

    /// Gives the `i`th command's sink a line, on the calling thread. Panics when there is no
    /// such start.
    pub fn feed(&self, i: usize, line: StreamLine) {
        self.sink(i).line(line);
    }

    /// What the `i`th command's sink answers when a runner asks, just before a spawn, whether
    /// it may start. Panics when there is no such start.
    pub fn admits(&self, i: usize) -> bool {
        self.sink(i).admits()
    }

    /// Tells the `i`th command's sink its process was spawned, as a runner does once its checks
    /// pass. Panics when there is no such start.
    pub fn spawned(&self, i: usize) {
        self.sink(i).spawned();
    }

    /// Tells the `i`th command's sink its process exited, as a runner does before it drains
    /// what the process wrote. Panics when there is no such start.
    pub fn exited(&self, i: usize) {
        self.sink(i).exited();
    }

    /// Ends the `i`th command with `end`, on the calling thread. Panics when there is no such
    /// start.
    pub fn end(&self, i: usize, end: StreamEnd) {
        self.sink(i).ended(end);
    }
}

impl StreamRunner for FakeStreamRunner {
    fn start(
        &self,
        space: SpaceId,
        command: StreamCommand,
        sink: Arc<dyn StreamSink>,
    ) -> Box<dyn RunningCommand> {
        self.lock().started.push(StreamStarted {
            space,
            command,
            sink,
        });
        self.changed.notify_all();
        Box::new(StreamHandle {
            cancels: Arc::clone(&self.cancels),
            kills: Arc::clone(&self.kills),
        })
    }
}

/// A [`Monotonic`] clock a test sets. It never moves on its own.
pub struct FakeMonotonic {
    ms: AtomicU64,
}

impl FakeMonotonic {
    pub fn new(ms: u64) -> FakeMonotonic {
        FakeMonotonic {
            ms: AtomicU64::new(ms),
        }
    }

    pub fn set(&self, ms: u64) {
        self.ms.store(ms, Ordering::SeqCst);
    }

    pub fn advance(&self, ms: u64) {
        self.ms.fetch_add(ms, Ordering::SeqCst);
    }
}

impl Monotonic for FakeMonotonic {
    fn now(&self) -> Millis {
        Millis(self.ms.load(Ordering::SeqCst))
    }
}

/// A [`SettingsWatch`] a test sets.
pub struct FixedSettings {
    current: Mutex<FixedCurrent>,
}

struct FixedCurrent {
    snapshot: SettingsSnapshot,
    grants: McpGrants,
}

impl FixedCurrent {
    fn publish(&mut self, settings: HostSettings, state: SettingsState) {
        let settings = Arc::new(settings);
        self.grants.publish(&settings, || {
            self.snapshot.settings = Arc::clone(&settings);
            self.snapshot.state = state;
            self.snapshot.generation += 1;
        });
    }
}

impl Default for FixedSettings {
    fn default() -> Self {
        FixedSettings::new()
    }
}

impl FixedSettings {
    /// No settings file.
    pub fn new() -> FixedSettings {
        FixedSettings {
            current: Mutex::new(FixedCurrent {
                snapshot: SettingsSnapshot::missing(),
                grants: McpGrants::default(),
            }),
        }
    }

    /// Settings read from `text`. Panics when `text` is refused.
    pub fn loaded(text: &str) -> FixedSettings {
        let settings = FixedSettings::new();
        settings.set_text(text).expect("valid settings text");
        settings
    }

    fn lock(&self) -> MutexGuard<'_, FixedCurrent> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Valid text replaces the settings and moves the generation. Invalid text keeps the last
    /// good settings and sets the state to Invalid.
    pub fn set_text(&self, text: &str) -> Result<(), SettingsError> {
        let mut current = self.lock();
        match parse_host_settings(text) {
            Ok(settings) => {
                current.publish(settings, SettingsState::Loaded);
                Ok(())
            }
            Err(error) => {
                current.snapshot.state = SettingsState::Invalid(error.clone());
                Err(error)
            }
        }
    }

    /// The file is gone: no entries, and a new generation.
    pub fn remove(&self) {
        self.lock()
            .publish(HostSettings::empty(), SettingsState::Missing);
    }
}

impl SettingsWatch for FixedSettings {
    fn current(&self) -> SettingsSnapshot {
        self.lock().snapshot.clone()
    }

    fn mcp_grant(&self, tool: &McpTool) -> Option<McpGrant> {
        self.lock().grants.get(tool)
    }
}

/// A fixture that is not exercising MCP must never reach its transport.
pub struct NoMcpRunner;

#[async_trait::async_trait]
impl McpRunner for NoMcpRunner {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        panic!("fixture reached MCP eligibility")
    }

    async fn execute(&self, _: McpExecution) -> Result<McpResult, McpFailure> {
        panic!("fixture reached MCP execution")
    }

    async fn retire(&self, _: &str, _: &str) {
        panic!("fixture reached MCP retirement")
    }

    async fn shutdown(&self) {
        panic!("fixture reached MCP shutdown")
    }
}

/// `text` with `approvals` set to every entry's current hash. Panics when `text` is refused.
pub fn approve_all(text: &str) -> String {
    let settings = parse_host_settings(text).expect("valid settings text");
    let mut value: Value = serde_json::from_str(text).expect("JSON text");
    let approvals: serde_json::Map<String, Value> = settings
        .entries()
        .iter()
        .map(|entry| (entry.label.clone(), json!(entry.definition_hash)))
        .collect();
    value["approvals"] = Value::Object(approvals);
    value.to_string()
}

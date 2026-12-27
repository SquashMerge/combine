//! Running one allowlisted command: what the broker asks the runner for, and how a run ends.

use std::collections::BTreeMap;
use std::fmt;

/// The most bytes of stdout a command may print.
pub const CLI_OUTPUT_MAX_BYTES: usize = 2_000_000;

/// How long past a command's `timeout_ms` a caller waits for the runner to report `TimedOut`:
/// the kill and the reap. A runner reports `TimedOut` within this time.
pub const CLI_KILL_GRACE_MS: u64 = 500;

/// A command to run: argv with no shell, a fixed working folder and the entry's environment.
#[derive(Clone, PartialEq, Eq)]
pub struct CliCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: String,
    pub timeout_ms: u64,
}

impl fmt::Debug for CliCommand {
    /// Shows the environment's names only: its values may be secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CliCommand")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("cwd", &self.cwd)
            .field("timeout_ms", &self.timeout_ms)
            .finish()
    }
}

/// Why a command failed. None of these carries text from the command or the OS.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CommandFailure {
    /// The program couldn't be started.
    Spawn,
    /// It exited with this non-zero status.
    Status(i32),
    /// It exited with this non-zero status, and its whole output was a web API's error object, as
    /// `gh api` prints it, with this HTTP status (400 to 599). Nothing else of the output is kept.
    Http { status: i32, http: u16 },
    /// A signal ended it.
    Signal,
    /// It printed more than [`CLI_OUTPUT_MAX_BYTES`].
    TooLarge,
    /// Reading its output failed.
    Io,
}

/// How a command ended. There is no field for stderr or OS text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommandEnd {
    /// It exited with status 0.
    Exited {
        stdout: Vec<u8>,
    },
    Failed(CommandFailure),
    /// It ran past `timeout_ms` and was killed.
    TimedOut,
    /// [`RunningCommand::cancel`] stopped it.
    Cancelled,
}

/// Called exactly once with how the command ended.
pub type CommandDone = Box<dyn FnOnce(CommandEnd) + Send>;

/// A command in flight.
pub trait RunningCommand: Send + Sync {
    /// Stops the command. Returns at once and never calls `done` itself.
    fn cancel(&self);

    /// Stops the command for a daemon about to exit: as `cancel`, and a runner that can also
    /// returns only once the command's process group has been sent SIGKILL, so nothing it
    /// started outlives the daemon. By default it only cancels.
    fn kill_now(&self) {
        self.cancel();
    }
}

/// Runs commands off the calling thread.
pub trait SourceRunner: Send + Sync {
    /// Starts the command and returns at once. Calls `done` exactly once, from any thread and
    /// possibly before `start` returns, so a caller holds no lock that `done` takes. The command
    /// is stopped at `timeout_ms` from its spawn and `TimedOut` is reported within
    /// [`CLI_KILL_GRACE_MS`]. Stdout is capped at [`CLI_OUTPUT_MAX_BYTES`]: over the cap the run
    /// ends `TooLarge` and its output is dropped. stderr is never read. A command that exits
    /// normally isn't signalled.
    fn start(&self, command: CliCommand, done: CommandDone) -> Box<dyn RunningCommand>;
}

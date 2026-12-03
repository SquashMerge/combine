//! Running one streaming command: what the stream host asks the runner for, and the lines and
//! the end the runner reports back (SPEC.md, Streaming loaders).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::model::SpaceId;
use crate::ports::source_runner::RunningCommand;

/// The most bytes of one line a runner keeps; a longer line is cut and marked.
pub const STREAM_LINE_READ_MAX_BYTES: usize = 4_096;

/// How many bytes a runner reads from the command's stdout at a time.
pub const STREAM_READ_CHUNK_BYTES: usize = 65_536;

/// A streaming command to run: argv with no shell, a fixed working folder and the entry's
/// environment. It has no time limit; it runs until it ends or is cancelled.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamCommand {
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub cwd: String,
}

impl fmt::Debug for StreamCommand {
    /// Shows the environment's names only: its values may be secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamCommand")
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .field("cwd", &self.cwd)
            .finish()
    }
}

/// One line of the command's stdout, without its terminator.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamLine {
    /// At most [`STREAM_LINE_READ_MAX_BYTES`] bytes.
    pub bytes: Vec<u8>,
    /// The line was longer and the rest was dropped.
    pub cut: bool,
}

/// How a stream command ended. There is no field for stderr or OS text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamEnd {
    /// It exited with this status.
    Exited(i32),
    /// A signal ended it.
    Signal,
    /// The program couldn't be started.
    Spawn,
    /// Reading its output failed.
    Io,
    /// [`RunningCommand::cancel`] stopped it.
    Stopped,
}

/// Receives a stream command's lines and its end. Called from the runner's threads.
pub trait StreamSink: Send + Sync {
    /// One line, in order.
    fn line(&self, line: StreamLine);

    /// How the command ended. Called exactly once, after the last `line`.
    fn ended(&self, end: StreamEnd);

    /// Whether the command may still be started. The runner asks once, after its own checks
    /// and just before the spawn; false ends the command [`StreamEnd::Stopped`] with nothing
    /// started.
    fn admits(&self) -> bool;
}

/// Runs streaming commands off the calling thread.
pub trait StreamRunner: Send + Sync {
    /// Starts the command in `space`'s folder and returns at once. `sink` hears every line and
    /// then the end; [`RunningCommand::cancel`] stops the command.
    fn start(
        &self,
        space: SpaceId,
        command: StreamCommand,
        sink: Arc<dyn StreamSink>,
    ) -> Box<dyn RunningCommand>;
}

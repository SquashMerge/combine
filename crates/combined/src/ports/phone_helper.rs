//! The helper for test apps: `combine-try`, installed beside the daemon, which runs one simulated
//! iPhone for one test (SPEC.md, The helper for test apps).

use combine_protocol::{TryAsk, TrySaid};

/// What comes from a helper: `Closed` once after all it said, and `Gone` once after that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromHelper {
    Said(TrySaid),
    /// The JPEG of the request with this number, after its answer.
    Picture {
        number: u64,
        jpeg: Vec<u8>,
    },
    /// Its line has ended, by itself or after what can't be read. It may still run, and clean up.
    Closed,
    /// It has ended: its exit code, or none when a signal ended it or nobody knows.
    Gone {
        code: Option<i32>,
    },
}

/// There is no helper that could be started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoPhoneHelper;

/// What a sweep left.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Swept {
    Clean,
    /// Something is still there, or nobody knows.
    Left,
}

pub trait PhoneHelper: Send + Sync {
    /// Starts one. `tell` is called on a thread of its own, and may be before this returns. Where
    /// there is no helper, no process is left either.
    fn start(
        &self,
        tell: Box<dyn Fn(FromHelper) + Send>,
    ) -> Result<Box<dyn RunningHelper>, NoPhoneHelper>;

    /// Deletes what ended helpers left. Blocking, for minutes, within a limit of its own.
    fn sweep(&self) -> Swept;
}

/// One helper. Once its line is closed it cleans up by itself; dropping this closes the line.
pub trait RunningHelper: Send {
    /// Never waits. What can't be sent shows as `Closed`.
    fn ask(&self, id: u64, ask: TryAsk);

    /// Closes its line at once. Its process stays in hand, for `kill`, and its end is told.
    fn close(&self);

    /// Closes its line and ends the program, for one that gives no sign. What it left is for `sweep`.
    fn kill(&self);
}

/// For a daemon without one.
pub struct NoPhoneHelpers;

impl PhoneHelper for NoPhoneHelpers {
    fn start(
        &self,
        _: Box<dyn Fn(FromHelper) + Send>,
    ) -> Result<Box<dyn RunningHelper>, NoPhoneHelper> {
        Err(NoPhoneHelper)
    }

    fn sweep(&self) -> Swept {
        Swept::Clean
    }
}

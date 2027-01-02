//! The helper for test apps: `combine-try`, installed beside the daemon, which runs one simulated
//! iPhone for one test (SPEC.md, The helper for test apps).

use combine_protocol::{TryAsk, TrySaid};

/// What comes from a helper, in this order, `Gone` last and once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FromHelper {
    Said(TrySaid),
    /// The JPEG of the request with this number, after its answer.
    Picture {
        number: u64,
        jpeg: Vec<u8>,
    },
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
    /// Starts one. `tell` is called on a thread of its own.
    fn start(
        &self,
        tell: Box<dyn Fn(FromHelper) + Send>,
    ) -> Result<Box<dyn RunningHelper>, NoPhoneHelper>;

    /// Deletes what ended helpers left. Blocking, for minutes, within a limit of its own.
    fn sweep(&self) -> Swept;
}

/// One helper. Dropping it closes its socket, and it cleans up by itself.
pub trait RunningHelper: Send {
    /// Never waits. What can't be sent shows as `Gone`.
    fn ask(&self, id: u64, ask: TryAsk);

    /// Ends the program, for one that gives no sign. What it left is for `sweep`.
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

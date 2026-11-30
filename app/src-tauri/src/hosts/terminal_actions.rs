//! Where a host's end and remove traffic goes: ended and removed terminals, refusals, and the end of the session.

use combine_protocol::{ErrorCode, RequestId, TerminalEnded, TerminalRemoved};

/// One thing a host's daemon said about an end or remove request, or the end of the session
/// that could still answer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalActionReply {
    /// The daemon ended a terminal's program.
    Ended(TerminalEnded),
    /// The daemon removed a terminal from the host's list.
    Removed(TerminalRemoved),
    /// The daemon refused the request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    /// The session ended, so replies to requests still in flight will never come.
    Disconnected,
}

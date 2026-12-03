//! Where a host's end, remove and prompt traffic goes: ended and removed terminals, sent prompts, refusals, and the end of the session.

use combine_protocol::{
    ErrorCode, PromptSent, RequestId, SubscriptionEnded, TerminalEnded, TerminalRemoved,
};

/// One thing a host's daemon said about an end or remove request, or the end of the session
/// that could still answer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalActionReply {
    /// The daemon ended a terminal's program.
    Ended(TerminalEnded),
    /// The daemon removed a terminal from the host's list.
    Removed(TerminalRemoved),
    /// The daemon typed, held or left unsubmitted a prompt.
    PromptSent(PromptSent),
    /// The daemon ended, or found none to end, a terminal's event subscription.
    SubscriptionEnded(SubscriptionEnded),
    /// The daemon refused the request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    /// The session ended, so replies to requests still in flight will never come.
    Disconnected,
}

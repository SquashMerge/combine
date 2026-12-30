//! Where a host's end, remove, prompt, image paste, end-subscription and tracker item traffic goes:
//! ended and removed terminals, sent prompts, pasted images, ended subscriptions, items set,
//! answered questions, refusals, and the end of the session.

use combine_protocol::{
    ErrorCode, ImagePasted, ItemSet, PromptSent, QuestionAnswered, RequestId, SubscriptionEnded,
    TerminalEnded, TerminalRemoved, TerminalRenamed,
};

/// One thing a host's daemon said about an end, remove, prompt, end-subscription or tracker item
/// request, or the end of the session that could still answer one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalActionReply {
    /// The daemon ended a terminal's program.
    Ended(TerminalEnded),
    /// The daemon removed a terminal from the host's list.
    Removed(TerminalRemoved),
    /// The daemon set a terminal's name, or took it away.
    Renamed(TerminalRenamed),
    /// The daemon typed, held or left unsubmitted a prompt.
    PromptSent(PromptSent),
    /// The daemon wrote a pasted image beside the terminal.
    ImagePasted(ImagePasted),
    /// The daemon ended, or found none to end, a terminal's event subscription.
    SubscriptionEnded(SubscriptionEnded),
    /// The daemon did what the user asked for on a tracker item, or found it done.
    ItemSet(ItemSet),
    /// The daemon took the user's answer to an agent's question on a panel.
    QuestionAnswered(QuestionAnswered),
    /// The daemon refused the request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    /// The session ended, so replies to requests still in flight will never come.
    Disconnected,
}

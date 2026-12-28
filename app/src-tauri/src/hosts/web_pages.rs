//! What a host says of its web pages, passed on as the daemon sent it.

use combine_protocol::{
    DrivePage, ErrorCode, PageChanged, PageData, PageFiles, PageProblem, RequestId,
};

/// One host's page traffic, in the order it came. Each call that delivers it names the session,
/// since the end of one can be told after the start of the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageTraffic {
    /// The host answered for the first time in this session, so it can be asked for pages.
    Connected,
    /// The session ended. What it still owed never comes.
    Disconnected,
    Changed(PageChanged),
    Files(PageFiles),
    Problem(PageProblem),
    Data(PageData),
    /// The daemon took in the user's decision about a page, or what a page saved.
    Decided(RequestId),
    /// An agent asks for something of a page, and what ends that by its number, or with the agent.
    Drive(DrivePage),
    StopDrive(u64),
    AgentGone(u64),
    /// The part of a run's answer that was under way arrived.
    PartArrived(u64),
    /// The part of a text to save that was under way arrived.
    Arrived(RequestId),
    /// The daemon refused a request for a page, or ended a file part way. `message` is trimmed
    /// external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
}

//! What a host says of its spaces' app URLs and of the connections forwarded to them, passed on as
//! the daemon sent it.

use combine_protocol::{
    AppUrls, ErrorCode, ForwardEnded, RequestId, StreamClosed, StreamData, StreamRoom,
};

/// One host's traffic about app URLs, in the order it came. Each call that delivers it names the
/// session, since the end of one can be told after the start of the next.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppUrlTraffic {
    /// The host answered for the first time in this session.
    Connected,
    /// The session ended. What it still owed never comes.
    Disconnected,
    List(AppUrls),
    /// The list was saved; `approved` says whether what the user typed may open too.
    Saved {
        request: RequestId,
        approved: bool,
    },
    Approved(RequestId),
    ForwardStarted(RequestId),
    ForwardEnded(ForwardEnded),
    /// The daemon refused a request. `message` is trimmed external text.
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
    Data(StreamData),
    Room(StreamRoom),
    Arrived(u32),
    ProgramEnded(u64),
    Closed(StreamClosed),
}

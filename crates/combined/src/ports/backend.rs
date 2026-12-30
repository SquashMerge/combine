//! The terminal backend port: one trait for the backend, one for each viewer of a terminal.
//!
//! A [`TermId`] is `<prefix>:<address>`. The prefix is fixed per backend and the address is
//! non-empty. Outside the adapter the ID is opaque: nothing here or in core parses it.

use std::{any::Any, fmt};

use async_trait::async_trait;
use combine_protocol::{
    AttachRequestOptions, BackendGeneration, CloseReason, Display, Fidelity, OwnershipGeneration,
    SpaceDirectoryEntry, SpaceManagementOp, SpaceManagementOutcome, SpaceManagementRefusalCode,
    TermId,
};
use futures::future::BoxFuture;
use futures::stream::BoxStream;

use crate::model::{Foreground, SpawnSpec, TermEvent, TermInfo};

pub type BackendResult<T> = Result<T, BackendError>;

/// Host filesystem metadata, separate from project paths and `.workspace` reads.
pub trait HostDirectories: Send + Sync {
    fn read(
        &self,
        path: String,
        mode: DirectoryRead,
    ) -> Result<HostDirectory, SpaceManagementRefusalCode>;
}

#[derive(Clone, Copy)]
pub enum DirectoryRead {
    Check,
    Browse,
}

pub struct HostDirectory {
    pub path: String,
    pub parent: Option<String>,
    pub entries: Vec<SpaceDirectoryEntry>,
    pub truncated: bool,
}

/// The daemon supplies this lane so a blocking directory read can outlive its caller's
/// deadline without giving up the worker slot it occupies.
pub type ReadHostDirectory = dyn Fn(
        String,
        DirectoryRead,
    ) -> BoxFuture<'static, Result<HostDirectory, SpaceManagementRefusalCode>>
    + Send
    + Sync;

/// Backend-owned facts, carried only inside a one-use, connection-bound server offer.
pub type SpaceManagementProof = Box<dyn Any + Send>;

pub struct SpaceManagementWork {
    pub instance: String,
    pub op: SpaceManagementOp,
    pub offer: u64,
    pub proof: Option<SpaceManagementProof>,
}

pub struct SpaceManagementAnswer {
    pub result: SpaceManagementOutcome,
    pub proof: Option<SpaceManagementProof>,
}

impl From<SpaceManagementOutcome> for SpaceManagementAnswer {
    fn from(result: SpaceManagementOutcome) -> Self {
        Self {
            result,
            proof: None,
        }
    }
}

pub fn space_management_refused(code: SpaceManagementRefusalCode) -> SpaceManagementOutcome {
    use SpaceManagementRefusalCode::*;
    let message = match code {
        UnsupportedHost => "This host does not support space management.",
        HostChanged => "The selected host or backend instance changed.",
        LayoutMissing => "The host has no layout document.",
        LayoutUnreadable => "The host's layout document could not be used.",
        InvalidDirectory => "Choose an existing, readable absolute directory on the host.",
        InvalidName => "Enter a name of 1–256 bytes without control characters and without \" / \".",
        UnknownSpace => "The space is no longer in the layout.",
        AmbiguousOwnership => "The current terminal ownership could not be verified.",
        UnverifiedDependencies => "Could not verify every terminal that would end. Check parent links and linked machines on this host.",
        DependenciesChanged => "The confirmed terminal or its dependents changed. Preview again before ending any sessions.",
        RecoveryNotWatched => "Open the terminal's current folder before using recovery End.",
        StalePreview => "Preview the space again before closing it.",
        StaleEmptyCheck => "Inspect the space again before starting a shell.",
        SpaceNotEmpty => "The space already has a live terminal.",
        LayoutConflict => "The layout kept changing. Refresh before trying again.",
        Busy => "Another space management operation is in progress.",
        Limit => "The space management request or answer exceeds a limit.",
        Unavailable => "Space management is unavailable on this connection or host.",
    };
    SpaceManagementOutcome::Refused {
        code,
        message: message.into(),
    }
}

/// An attachment's events, each paired with the backend generation that produced it.
pub type AttachEvents = BoxStream<'static, (BackendGeneration, AttachEvent)>;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BackendError {
    UnknownTerminal(TermId),
    /// Another machine's terminal; rejected in any call.
    RemoteTerminal(TermId),
    /// remove of a terminal whose program still runs.
    StillRunning(TermId),
    InvalidRequest(String),
    Closed,
    Failed(String),
}

impl fmt::Display for BackendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BackendError::UnknownTerminal(id) => write!(f, "unknown terminal {}", id.0),
            BackendError::RemoteTerminal(id) => {
                write!(f, "{} is another machine's terminal", id.0)
            }
            BackendError::StillRunning(id) => write!(f, "{} is still running", id.0),
            BackendError::InvalidRequest(detail) => write!(f, "invalid request: {detail}"),
            BackendError::Closed => write!(f, "the attachment has closed"),
            BackendError::Failed(detail) => write!(f, "backend failure: {detail}"),
        }
    }
}

impl std::error::Error for BackendError {}

/// What a backend can do. A `false` flag says the matching call is a no-op.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    /// `attach` gives an ordered first paint, then live bytes.
    pub ordered_attach: bool,
    /// `credit` meters `Data` bytes; false: `credit` is a no-op.
    pub byte_credit: bool,
    /// Data bytes a new display stream may send before any `credit`.
    pub initial_credit: u32,
    /// `set_display` feeds query answers and yields `Facts`; false: a no-op.
    pub display_queries: bool,
    /// `write_automatic` reaches the program; false: a no-op.
    pub automatic_replies: bool,
    /// The backend emits `Resynced` when it drops output.
    pub resync_signal: bool,
    /// `TermInfo.agent` carries the program's self-reported status; with `false` it is always
    /// `None`.
    pub agent_state: bool,
    /// `send_prompt` pastes text and submits it; false: `Err(InvalidRequest)`.
    pub prompt_delivery: bool,
    /// The backend rechecks status before the submit key and withholds it from a blocked program.
    pub submit_guard: bool,
    /// `put_file` writes a file beside a terminal; false: `Err(InvalidRequest)`.
    pub file_put: bool,
}

/// Where `put_file` left a file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PutResult {
    /// Absolute, as the terminal's machine sees it.
    pub path: String,
    pub bytes: u64,
}

/// Why a backend typed nothing: the program reported blocked at its check just before the paste.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Blocked;

/// The row of a terminal's screen the cursor is on.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct CursorRow {
    /// The cursor's column, from 0.
    pub column: u16,
    /// The row's text, without the blanks at its end.
    pub text: String,
    /// What of that text is drawn dim.
    pub dim: String,
    /// The text of the nearest row above that isn't blank, without the blanks around it.
    pub above: String,
}

/// What became of a prompt handed to `send_prompt`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptOutcome {
    /// Pasted and submitted. `turn` is the backend's turn count then, 0 when it reports none.
    Sent { turn: u64 },
    /// Nothing was typed.
    Held(Blocked),
    /// Pasted, and the program didn't start on it: it reported no work soon after the submit key,
    /// or, with `submit_guard`, it turned blocked and the key was withheld.
    Unsubmitted,
}

/// One of the two halves behind an attachment: the display half carries its output, the input
/// half takes its input (SPEC.md, "Terminal backends"). A watch-only attachment has only the
/// display half. Test support names a half to fail it; production code never does.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Half {
    Display,
    Input,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttachOptions {
    pub cols: u16,
    pub rows: u16,
    pub display: Display,
    /// Watch only: never types or resizes.
    pub observe: bool,
    /// Back after a dropped line. The daemon always passes `false` in M1.
    pub resumed: bool,
    /// Scrollback lines to paint first.
    pub history: u32,
}

impl From<AttachRequestOptions> for AttachOptions {
    fn from(options: AttachRequestOptions) -> Self {
        AttachOptions {
            cols: options.cols,
            rows: options.rows,
            display: options.display,
            observe: options.observe,
            resumed: false,
            history: options.history,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AttachEvent {
    Started {
        cols: u16,
        rows: u16,
        fidelity: Fidelity,
        ordered_resizes: bool,
    },
    Data(Vec<u8>),
    Resized {
        cols: u16,
        rows: u16,
    },
    Facts(Display),
    Resynced,
    Closed(CloseReason),
    Lost,
}

/// A terminal backend. Implementations: an adapter for each real backend, and the in-memory fake.
///
/// - `list` returns this host's terminals only, and `watch` the changes after the call. The
///   daemon watches first, then lists.
/// - A [`TermId`] is `<prefix>:<address>`. The prefix is fixed per backend (`fake` for the
///   fake) and the address is non-empty.
#[async_trait]
pub trait TerminalBackend: Send + Sync {
    fn id(&self) -> &'static str;
    /// Which instance of this kind of backend the terminals belong to. Terminal IDs mean
    /// something only within one instance: another instance may hand out the same ID again.
    /// `None` when the backend names no instance.
    fn instance(&self) -> Option<String>;
    /// The version of the backend's own program, as it last said; `None` when it doesn't say.
    fn core_version(&self) -> Option<String> {
        None
    }
    fn capabilities(&self) -> Capabilities;
    async fn list(&self) -> BackendResult<Vec<TermInfo>>;
    async fn watch(&self) -> BackendResult<BoxStream<'static, TermEvent>>;
    async fn spawn(&self, spec: SpawnSpec) -> BackendResult<TermId>;
    /// Returns once the pair is ready. The stream's first item is `(g1, Started{..})`, then
    /// the first paint. A failure halfway tears down what opened and returns `Err`.
    async fn attach(&self, id: &TermId, opts: AttachOptions) -> BackendResult<Box<dyn Attachment>>;
    /// Ends the program.
    async fn kill(&self, id: &TermId) -> BackendResult<()>;
    /// Takes an exited terminal off the backend's list; the watch then reports it Lost.
    /// Err(StillRunning) while its program runs; Ok when the backend no longer has it.
    async fn remove(&self, id: &TermId) -> BackendResult<()>;
    /// Sets the terminal's own name, or takes it away with `None`; the watch then reports the
    /// change.
    async fn rename(&self, _id: &TermId, _name: Option<&str>) -> BackendResult<()> {
        Err(BackendError::InvalidRequest(
            "this terminal backend can't rename a terminal".into(),
        ))
    }
    /// Whether this backend implements host-level space management at all. Its live
    /// capabilities and pin must still be checked on each operation.
    fn supports_space_management(&self) -> bool {
        false
    }
    async fn manage_spaces(
        &self,
        _work: SpaceManagementWork,
        _directories: &ReadHostDirectory,
    ) -> SpaceManagementAnswer {
        space_management_refused(SpaceManagementRefusalCode::UnsupportedHost).into()
    }
    /// Pastes text into the program and submits it, as a person sending a message would. Never
    /// forces past a blocked program. `Err(InvalidRequest)` without `prompt_delivery`.
    async fn send_prompt(&self, id: &TermId, text: &str) -> BackendResult<PromptOutcome>;
    /// The row of `id`'s screen the cursor is on now, or `None` when the program hides the cursor.
    /// It types and resizes nothing.
    async fn cursor_row(&self, _id: &TermId) -> BackendResult<Option<CursorRow>> {
        Err(BackendError::InvalidRequest(
            "this terminal backend can't show where the cursor is".into(),
        ))
    }
    /// The program in the foreground of `id` now, or `None` when the backend can't name it.
    async fn foreground(&self, _id: &TermId) -> BackendResult<Option<Foreground>> {
        Ok(None)
    }
    /// Writes a new file called `name` beside the live terminal `id`, on the terminal's machine,
    /// in a folder the backend owns and removes with the terminal. It types nothing. The backend
    /// may change `name` when it is taken; the answer holds the path. `Err(InvalidRequest)`
    /// without `file_put`.
    async fn put_file(&self, _id: &TermId, _name: &str, _bytes: &[u8]) -> BackendResult<PutResult> {
        Err(BackendError::InvalidRequest(
            "this terminal backend can't put a file beside a terminal".into(),
        ))
    }
}

/// One viewer of one terminal. Two panels on one terminal are two attachments.
///
/// - Generations of one attachment strictly increase.
/// - Methods other than `attach` complete once the request is queued or applied locally. They
///   never wait on a remote round trip. The driver runs each attachment's calls in the order core
///   issued them; one that doesn't complete at once holds back only that attachment's later
///   calls (`core::driver`).
/// - After `detach()` the stream ends. It may yield `Closed(Detached)` first; the daemon
///   ignores it.
/// - `Facts(d)` follows a `set_display(d)` once applied, only with `display_queries`.
/// - On a watch-only attachment, `write`, `write_automatic`, `resize`, `focus` and
///   `set_display` are `Ok` no-ops: it has no input half, so nothing is sent, its latest
///   requested size and display stay as attached, no `Facts` follows and the terminal's highest
///   ownership generation doesn't move.
/// - While a pair reopens, `write`, `resize`, `focus` and `set_display` are queued and applied
///   in order once it is ready. `write_automatic` and `credit` are dropped. The queue is
///   bounded by the adapter; a request beyond the bound returns `Err(BackendError::Failed(..))`
///   and is not applied.
/// - `write`, `resize`, `focus` and `set_display` carry the `OwnershipGeneration` core
///   authorized them under. Per terminal, the adapter keeps the highest generation it has
///   received in any such call, queued ones included. A request whose generation is lower
///   than that when it is applied, live or from a reopen queue, is superseded: it must not
///   activate its attachment or change the terminal's size or display, but it still updates
///   the attachment's latest requested size and display. A superseded `write` still writes its
///   bytes, once, without activating. A request at the highest generation applies normally.
#[async_trait]
pub trait Attachment: Send {
    /// Of the current generation.
    fn fidelity(&self) -> Fidelity;
    fn ordered_resizes(&self) -> bool;
    /// Taken once; a second call returns an empty stream.
    fn events(&mut self) -> AttachEvents;
    async fn write(&mut self, ownership: OwnershipGeneration, bytes: &[u8]) -> BackendResult<()>;
    /// `generation` is the one core authorized: that of the `Started` which opened the reply's
    /// epoch. A reply for any other generation is dropped and returns `Ok`, even if the pair
    /// was rebuilt before core saw the new `Started`.
    async fn write_automatic(
        &mut self,
        generation: BackendGeneration,
        bytes: &[u8],
    ) -> BackendResult<()>;
    async fn resize(
        &mut self,
        ownership: OwnershipGeneration,
        cols: u16,
        rows: u16,
    ) -> BackendResult<()>;
    async fn focus(&mut self, ownership: OwnershipGeneration) -> BackendResult<()>;
    async fn set_display(
        &mut self,
        ownership: OwnershipGeneration,
        display: Display,
    ) -> BackendResult<()>;
    async fn credit(&mut self, bytes: u32) -> BackendResult<()>;
    async fn detach(self: Box<Self>) -> BackendResult<()>;
}

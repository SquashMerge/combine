#![cfg(feature = "test-support")]
//! The in-memory fakes, for tests: the TerminalBackend, the file store, the scratch store, the
//! wall clock, the diagram check, the caller identity, the CLI source runner, the settings file,
//! the host trust, the agent inbox, a loader engine that parks its runs and the monotonic clock. Also the pieces the test crates
//! share: scratch directories, a wire client, and an in-process daemon wired to the fakes
//! ([`PanelServer`]).
//!
//! [`FakeBackend::new`] gives the backend and a [`FakeControl`] handle. The control handle
//! drives the program in each terminal, injects faults and observes what the backend was asked
//! to do, and each `send_prompt` it was given ([`FakePrompt`]) and each `put_file` ([`FakePut`]). The fake runs no threads and reads no clock: nothing happens until a test calls into
//! it, or polls an event stream.

mod caller_identity;
mod control;
mod diagram_check;
mod fake_agent_inbox;
mod fake_attachment;
mod fake_backend;
mod file_store;
mod free_port;
mod host_trust;
mod loader_engine;
mod local_changes;
mod panel_server;
mod scratch_dir;
mod scratch_store;
mod sources;
mod wall_clock;
mod wire_client;
pub(crate) mod world;

use combine_protocol::{Display, TermId};

use crate::ports::{AttachOptions, Capabilities};

pub use caller_identity::FakeCallerIdentity;
pub use control::FakeControl;
pub use diagram_check::{FakeAnswer, FakeDiagramCheck, FakeHold};
pub use fake_agent_inbox::{FakeAgentInbox, FakeCheck, FakeDelivery};
pub use fake_backend::FakeBackend;
pub use file_store::MemoryFileStore;
pub use free_port::free_port;
pub use host_trust::FixedHostTrust;
pub use loader_engine::{HeldLoaderEngine, HeldRun, ScriptedLinesEngine};
pub use local_changes::{changed_file, BaseAsk, FakeLocalChanges};
pub use panel_server::{
    launch, AuditLog, HeldReceipts, PanelServer, PanelServerConfig, TestDiagramCheck,
    START_WALL_MS, TEST_TIMING,
};
pub use scratch_dir::{
    check_in_scratch, fresh_dir, wait_until, work_dir, write_executable, ShortTempDir,
};
pub use scratch_store::MemoryScratchStore;
pub use sources::{
    approve_all, FakeMonotonic, FakeSourceRunner, FakeStreamRunner, FixedSettings, NoMcpRunner,
};
pub use wall_clock::FakeWallClock;
pub use wire_client::{attach, read_until_tail, WireClient, ANSWER_WAIT};

/// Opens every paint.
pub const FAKE_PAINT_START: &[u8] = b"\x18\x1b[!p";
/// What a late event from an old generation carries, after `Started` for the new one.
pub const LATE_DATA: &[u8] = b"<late>";
/// The size a late `Resized` from an old generation names. No contract case asks for 77x21, so
/// a client that applies it shows.
pub const LATE_RESIZED: (u16, u16) = (77, 21);
/// Closes every paint.
pub const FAKE_PAINT_END: &[u8] = b"\x1b[?9001l";

/// How the fake tells a viewer it dropped output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResyncMode {
    /// `Resynced`, then a paint.
    Signal,
    /// A paint alone, in band.
    Silent,
}

/// A deliberate fault in the event stream, applied once per attachment after its first
/// `Started`. A mutation exists so a suite can prove it notices the fault.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mutation {
    /// The first `Resized` is never sent.
    DropResized,
    /// The first `Resized` is sent before the latest `Data` still waiting.
    MoveResized,
    /// The first program-output `Data` item of at least 1,024 bytes loses its middle byte.
    DropByte,
}

/// Names one attachment the fake opened. Refs count up from 1 across the whole backend.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct FakeAttachmentRef(pub u64);

/// How a scripted `send_prompt` answers (`FakeControl::answer_next_send`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeSendAnswer {
    Sent {
        turn: u64,
    },
    Blocked,
    NotFound,
    Finished,
    Timeout,
    Lost,
    /// Only with `capabilities.submit_guard`.
    Unsubmitted,
}

/// How a scripted `put_file` answers (`FakeControl::answer_next_put`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakePutAnswer {
    /// The default: the file lands at `/fake-core/files/<address>/<name>`.
    Put,
    NotFound,
    Finished,
    Failed(String),
    /// The put succeeds and answers this path, whatever it holds.
    Path(String),
}

/// A `put_file` the fake received. It is kept apart from [`FakeCall`]. `end` reuses
/// [`FakePromptEnd`]: still waiting on a hold, answered, or cancelled by a dropped future.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePut {
    pub term: TermId,
    pub name: String,
    pub bytes: Vec<u8>,
    pub end: FakePromptEnd,
}

/// How a recorded `send_prompt` ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakePromptEnd {
    /// Still waiting on a hold.
    Waiting,
    Answered,
    /// The send's future was dropped before it answered: how a closed connection shows.
    Cancelled,
}

/// A `send_prompt` the fake received. It is kept apart from [`FakeCall`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakePrompt {
    pub term: TermId,
    pub text: String,
    pub end: FakePromptEnd,
}

/// What the fake does. `Default` is the faithful backend.
#[derive(Debug, Clone)]
pub struct FakeConfig {
    /// All true except `agent_state` and `submit_guard`. `resync_signal` follows `resync`, not this field.
    /// `capabilities.agent_state` turns on scripted agent status (`FakeControl::set_agent`).
    pub capabilities: Capabilities,
    /// The largest `Data` event the fake emits.
    pub chunk_size: usize,
    /// Undelivered `Data` bytes per attachment before the fake drops them and repaints.
    pub backend_queue_limit: usize,
    pub resync: ResyncMode,
    /// The PTY size when no attachment is active.
    pub headless_size: (u16, u16),
    pub paint_after_resize: bool,
    /// False: the fake never emits `Resized`.
    pub ordered_resizes: bool,
    pub late_old_generation_events: bool,
    /// Failed opens of a reopening pair before the fake gives up with `Lost`.
    pub max_reopen_attempts: u32,
    /// Requests held while a pair reopens.
    pub reopen_queue_limit: usize,
    /// Bytes of typed input held while a pair reopens.
    pub reopen_input_limit: usize,
    pub mutation: Option<Mutation>,
}

impl Default for FakeConfig {
    fn default() -> Self {
        FakeConfig {
            capabilities: Capabilities {
                ordered_attach: true,
                byte_credit: true,
                initial_credit: 262_144,
                display_queries: true,
                automatic_replies: true,
                resync_signal: true,
                agent_state: false,
                prompt_delivery: true,
                submit_guard: false,
                file_put: true,
            },
            chunk_size: 16_384,
            backend_queue_limit: 4_194_304,
            resync: ResyncMode::Signal,
            headless_size: (200, 120),
            paint_after_resize: true,
            ordered_resizes: true,
            late_old_generation_events: false,
            max_reopen_attempts: 3,
            reopen_queue_limit: 1_024,
            reopen_input_limit: 65_536,
            mutation: None,
        }
    }
}

/// A call the fake received, in the order it arrived.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FakeCall {
    Spawn {
        term: TermId,
    },
    Kill {
        term: TermId,
    },
    Remove {
        term: TermId,
    },
    Rename {
        term: TermId,
        name: Option<String>,
    },
    Attach {
        att: FakeAttachmentRef,
        term: TermId,
        options: AttachOptions,
    },
    Write {
        att: FakeAttachmentRef,
        bytes: Vec<u8>,
    },
    WriteAutomatic {
        att: FakeAttachmentRef,
        bytes: Vec<u8>,
    },
    Resize {
        att: FakeAttachmentRef,
        cols: u16,
        rows: u16,
    },
    Focus {
        att: FakeAttachmentRef,
    },
    SetDisplay {
        att: FakeAttachmentRef,
        display: Display,
    },
    Credit {
        att: FakeAttachmentRef,
        bytes: u32,
    },
    Detach {
        att: FakeAttachmentRef,
    },
}

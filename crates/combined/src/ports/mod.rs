//! Traits core needs from the outside world: the terminal backend, the git probe, the caller identity, the file store, the scratch store, the wall clock, the project folder check, the diagram check and the loader engine.

mod backend;
mod caller_identity;
mod diagram_check;
mod file_store;
mod git_probe;
mod loader_engine;
mod project_dirs;
mod scratch_store;
mod wall_clock;

#[cfg(feature = "test-support")]
pub use backend::Half;
pub use backend::{
    AttachEvent, AttachEvents, AttachOptions, Attachment, BackendError, BackendResult, Blocked,
    Capabilities, PromptOutcome, TerminalBackend,
};
pub use caller_identity::CallerIdentity;
pub use diagram_check::{
    DiagramCheck, DiagramCheckError, DiagramFailure, DiagramVerdict, FailureCode,
};
pub use file_store::{
    valid_store_path, DirListing, EntryKind, FileChange, FileMark, FileStore, ListedEntry,
    StoreError, StoreRevision, StoredFile, WriteOutcome,
};
pub use git_probe::{GitEntry, GitProbe};
pub use loader_engine::{
    LoaderEngine, LoaderEngineError, LoaderFailure, LoaderOutput, LoaderRequest, LoaderRun,
    RunErrorCode, Trace, TraceEntry, TraceKind, TraceOutcome, LOADER_MESSAGE_MAX_BYTES,
    LOADER_PARAMS_MAX_BYTES, LOADER_SOURCE_MAX_BYTES, TRACE_MAX_BYTES, TRACE_MAX_ENTRIES,
};
pub use project_dirs::{DirRefusal, ProjectDirs};
pub use scratch_store::{ScratchDir, ScratchListing, ScratchStore};
pub use wall_clock::WallClock;

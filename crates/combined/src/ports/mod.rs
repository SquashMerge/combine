//! Traits core needs from the outside world: the terminal backend, the git probe, the caller identity, the file store, the scratch store, the wall clock, the project folder check, the project files, the diagram and View checks, the loader engine, the CLI sources, the source runner, the stream runner, the settings watch, the host trust, the plugin helper, the helper for test apps, the agent inbox, the thread store, the tracker store, the local changes of a repository and the monotonic clock.

mod agent_inbox;
mod backend;
mod caller_identity;
mod change_signal;
mod cli_sources;
mod diagram_check;
mod file_store;
mod git_probe;
mod host_trust;
mod loader_engine;
mod local_changes;
mod loopback;
mod mcp;
mod monotonic;
mod page_data;
mod page_files;
mod phone_helper;
mod plugin_host;
mod project_dirs;
mod project_files;
mod scratch_store;
mod settings_watch;
mod source_runner;
mod stream_runner;
mod thread_store;
mod tracker_store;
mod view_check;
mod wall_clock;

pub use agent_inbox::{AgentInbox, InboxOutcome, NoAgentInbox, NoInbox, SessionFacts};
#[cfg(feature = "test-support")]
pub use backend::Half;
pub use backend::{
    space_management_refused, AttachEvent, AttachEvents, AttachOptions, Attachment, BackendError,
    BackendResult, Blocked, Capabilities, CursorRow, DirectoryRead, HostDirectories, HostDirectory,
    PromptOutcome, PutResult, ReadHostDirectory, SpaceManagementAnswer, SpaceManagementProof,
    SpaceManagementWork, TerminalBackend,
};
pub use caller_identity::CallerIdentity;
pub use change_signal::{ChangeListener, ChangeSignal, Changed};
pub use cli_sources::{
    CacheState, CatalogEntry, CliAnswer, CliCall, CliError, CliErrorCode, CliSources, CliValue,
    NoCliSources, ReplyCheck, SourceCatalog, StreamRefusal, StreamSpec, NOT_APPROVED,
    RUN_MARGIN_MS,
};
pub use diagram_check::{
    BlockAnswer, BlockCheck, BlockLimits, BlockReply, DiagramCheck, DiagramCheckError,
    DiagramFailure, DiagramVerdict, FailureCode,
};
pub use file_store::{
    valid_store_path, DirListing, EntryKind, FileChange, FileMark, FileStore, ListedEntry,
    StoreError, StoreRevision, StoredFile, WriteOutcome,
};
pub use git_probe::{GitEntry, GitProbe};
pub use host_trust::{
    HostTrust, HostTrustSnapshot, LoadedPlugin, NoHostTrust, PageWrite, TrustState, TrustWriteError,
};
pub use loader_engine::{
    is_long_run, LoaderEmission, LoaderEmitError, LoaderEngine, LoaderEngineError, LoaderEvents,
    LoaderFailure, LoaderOutput, LoaderPreflight, LoaderRequest, LoaderRun, LoaderView,
    LoaderViewKey, LoaderViewReceipt, LoaderViewVerdict, McpAccess, PageContext, RecentEvent,
    RecordRefusal, RecordSchema, RunErrorCode, RunFence, ScheduledLoaderRequest,
    ScheduledLoaderRun, ScheduledViewOutcome, StreamMode, StreamRequest, Trace, TraceEntry,
    TraceKind, TraceOutcome, TriggerContext, ENGINE_CONCURRENCY, LINES_PLACES, LINES_RECORDS_MAX,
    LINES_TIME_LIMIT_MS, LINES_WORKERS, LOADER_MESSAGE_MAX_BYTES, LOADER_PARAMS_MAX_BYTES,
    LOADER_SOURCE_MAX_BYTES, LOADER_WORKERS, TRACE_MAX_BYTES, TRACE_MAX_ENTRIES,
    UPDATE_RECORDS_MAX, UPDATE_RECORDS_MAX_BYTES, WINDOW_SECS_MAX, WINDOW_SECS_MIN,
};
#[cfg(feature = "test-support")]
pub use loader_engine::{LoaderEmitProbe, LoaderMailbox};
pub use local_changes::{BaseProblem, BaseVersion, Cancel, CommitFile, FileBase, LocalChanges};
pub use loopback::{
    Loopback, LoopbackPair, LoopbackReader, LoopbackWriter, NoLoopback, NoLoopbacks,
};
pub use mcp::{
    ApprovedMcp, McpAnswer, McpArguments, McpCall, McpCancelHandle, McpCancelSignal, McpExecution,
    McpFailure, McpProcess, McpProcessGroup, McpProcessLaunch, McpProcessSpawner, McpResult,
    McpRunner, McpSources, McpSpawnFailure, McpStdioExecution, McpStdioReservation, McpTime,
    McpTool, MCP_VALUE_MAX_BYTES, MCP_VALUE_MAX_DEPTH,
};
pub use monotonic::Monotonic;
pub use page_data::{is_page_data_file, DataPlace, PageDataError, PageDataStore, PAGE_DATA_FILE};
pub use page_files::{
    PageFile, PageFiles, PageProblem, PageScan, PanelIdentity, PAGE_DEPTH_MAX, PAGE_DIR,
    PAGE_FILES_MAX, PAGE_FILE_MAX_BYTES, PAGE_INDEX, PAGE_MAX_BYTES, PAGE_PATH_MAX_BYTES,
};
pub use phone_helper::{
    FromHelper, NoPhoneHelper, NoPhoneHelpers, PhoneHelper, RunningHelper, Swept,
};
pub use plugin_host::{NoPluginHost, PluginHost, PluginHostError};
pub use project_dirs::{DirRefusal, ProjectDirs};
pub use project_files::{
    FileList, FileProblem, FollowedChange, FollowedText, ProjectFiles, FILE_LIST_ENTRIES_MAX,
    FILE_LIST_MAX, FILE_LIST_MAX_BYTES,
};
pub use scratch_store::{ScratchDir, ScratchListing, ScratchStore};
pub use settings_watch::{
    McpDefinition, McpGrant, McpGrants, NoSettings, SettingsSnapshot, SettingsState, SettingsWatch,
};
pub use source_runner::{
    CliCommand, CommandDone, CommandEnd, CommandFailure, RunningCommand, SourceRunner,
    CLI_KILL_GRACE_MS, CLI_OUTPUT_MAX_BYTES,
};
pub use stream_runner::{
    read_cut, LineReading, StreamCommand, StreamEnd, StreamLine, StreamRunner, StreamSink,
    STREAM_DATA_LINE_MAX_BYTES, STREAM_LINE_READ_MAX_BYTES, STREAM_READ_CHUNK_BYTES,
};
pub use thread_store::{NoThreadStore, ThreadStore};
pub use tracker_store::{NoTrackerStore, TrackerStore};
pub use view_check::{ViewCheck, ViewCheckError, ViewDiagnostic};
pub use wall_clock::WallClock;

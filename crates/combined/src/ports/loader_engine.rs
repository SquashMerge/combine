//! Running one loader: how the daemon asks the loader engine for a run, and what comes back
//! (SPEC.md, Loaders and Loader output). Plain data and one trait; no I/O.

use std::fmt;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;

use crate::model::{
    json_len, Checkout, EventCursor, SelectionContext, SpaceId, TIME_LIMIT_DEFAULT_SECS,
};
use crate::ports::cli_sources::{SourceCatalog, StreamSpec};

/// The most bytes of loader source a run takes.
pub const LOADER_SOURCE_MAX_BYTES: usize = 204_800;
/// The most bytes of params JSON text a run takes.
pub const LOADER_PARAMS_MAX_BYTES: usize = 16_384;
/// The most bytes of a loader's own message a failure carries.
pub const LOADER_MESSAGE_MAX_BYTES: usize = 1_024;
/// The most entries a trace keeps; later ones are counted in `dropped`.
pub const TRACE_MAX_ENTRIES: usize = 64;
/// The most bytes the trace's `[...]` entries text takes.
pub const TRACE_MAX_BYTES: usize = 8_192;

/// How many scheduled loader runs the engine admits at once: one per worker, so the scheduler
/// can fill the pool. `run_loader` has its own places beside them, and both kinds share the
/// [`LOADER_WORKERS`] workers through one FIFO, so neither waits behind more than the runs
/// already admitted.
pub const ENGINE_CONCURRENCY: usize = LOADER_WORKERS;

/// How many loaders the engine runs at once, each on a worker with a runtime of its own.
pub const LOADER_WORKERS: usize = 4;

/// Whether a `load` run with this time limit is a long one. A host makes one long run at a time,
/// on a worker of its own beside the [`LOADER_WORKERS`], for the scheduler and `run_loader`
/// alike. None waits for it: while its place is taken, another is answered
/// [`LoaderEngineError::LongBusy`] at once.
pub fn is_long_run(time_limit_secs: u32) -> bool {
    time_limit_secs > TIME_LIMIT_DEFAULT_SECS
}

/// How many `run_lines` mappings run at once on a stream lane.
pub const LINES_WORKERS: usize = 4;

/// How many `run_lines` mappings a stream lane admits, running and waiting.
pub const LINES_PLACES: usize = 16;

/// The time limit of one `run_lines` mapping, in milliseconds.
pub const LINES_TIME_LIMIT_MS: u64 = 100;

/// The most records one `run_lines` mapping of a log may return.
pub const LINES_RECORDS_MAX: usize = 100;

/// The most records one `run_lines` mapping of a chart or a table may return, and the most bytes
/// of their JSON text.
pub const UPDATE_RECORDS_MAX: usize = 1_000;
pub const UPDATE_RECORDS_MAX_BYTES: usize = 64_512;

/// The `window_secs` a time chart's stream may ask for.
pub const WINDOW_SECS_MIN: u32 = 10;
pub const WINDOW_SECS_MAX: u32 = 86_400;

/// Withdraws a scheduled run the engine hasn't started. The scheduler's caller cancels it when
/// the run is no longer wanted as ordered. The worker claims the fence as it starts the run;
/// cancelling and claiming race on one atomic, so exactly one of them wins. A run whose fence
/// was cancelled first is answered [`LoaderEngineError::Cancelled`] and its loader never runs;
/// a cancel that comes after the claim changes nothing, and the run finishes. Clones share one
/// state.
#[derive(Debug, Clone, Default)]
pub struct RunFence(Arc<AtomicU8>);

const FENCE_PENDING: u8 = 0;
const FENCE_STARTED: u8 = 1;
const FENCE_CANCELLED: u8 = 2;

impl RunFence {
    pub fn new() -> RunFence {
        RunFence::default()
    }

    /// Withdraws the run if it hasn't started; whether it was withdrawn.
    pub fn cancel(&self) -> bool {
        self.0
            .compare_exchange(
                FENCE_PENDING,
                FENCE_CANCELLED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
            || self.is_cancelled()
    }

    /// Claims the run for starting; false when it was withdrawn first.
    pub fn claim_start(&self) -> bool {
        self.0
            .compare_exchange(
                FENCE_PENDING,
                FENCE_STARTED,
                Ordering::SeqCst,
                Ordering::SeqCst,
            )
            .is_ok()
            || self.0.load(Ordering::SeqCst) == FENCE_STARTED
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst) == FENCE_CANCELLED
    }
}

/// The event a scheduled run was started for, as `ctx.event` shows it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerContext {
    pub topic: String,
    /// The event as one JSON object, `BusEvent::to_json`'s text.
    pub envelope: Arc<str>,
    /// How many matching events were dropped since the panel's previous event run started.
    pub coalesced: u32,
}

/// One ring event `ctx.events.recent` can read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecentEvent {
    pub topic: String,
    /// The event as one JSON object, `BusEvent::to_json`'s text.
    pub envelope: Arc<str>,
}

/// What a run may know of the space's events: the topics its panel declares, the event that
/// started it, and the ring events up to `through`, oldest first.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct LoaderEvents {
    pub declared: Vec<String>,
    pub trigger: Option<TriggerContext>,
    pub recent: Vec<RecentEvent>,
    pub through: Option<EventCursor>,
}

/// `ctx.page` of a `load` run whose panel or descriptor declares paging; `cursor` is null for the
/// first page.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PageContext {
    pub cursor: Option<String>,
}

/// Only a scheduled load of a trusted plugin can carry its checked MCP declaration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpAccess {
    Denied,
    Declared(Arc<[String]>),
}

/// What a `load` run may ask a stream for. It follows from what the panel's records are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum StreamMode {
    /// `ctx.cli.stream` throws.
    #[default]
    Off,
    /// Lines are appended to a log.
    Log,
    /// Points are appended to a time chart.
    Points,
    /// Each update replaces a table or a category chart whole.
    Replace,
}

/// One loader run to make.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderRequest {
    pub source: String,
    /// `params` is the JSON text of an object.
    pub params: String,
    /// Scheduled loads expose this snapshot as `ctx.state` and `ctx.selection`.
    /// Standalone and `onLines` runs have no selection context.
    pub selection: Option<SelectionContext>,
    /// `None` leaves `ctx.page` absent, so reading it throws; `onLines` runs ignore it.
    pub page: Option<PageContext>,
    /// The CLI source labels the run may call: `None` filters nothing, `Some` answers every
    /// other label as not approved, before the sources hear of it.
    pub allowed_cli: Option<Vec<String>>,
    pub mcp_access: McpAccess,
    /// The branch the run is about, for Reviews. Its commands start where that is checked out,
    /// and only while it is.
    pub checkout: Option<Arc<Checkout>>,
    /// What `ctx.event` and `ctx.events` show: the topics the panel declares, the event that
    /// started the run and the ring events before it.
    pub events: LoaderEvents,
    /// Whether the loader may ask to stream, and what a stream does with its result.
    pub stream_mode: StreamMode,
    /// How long a `load` run may take; past [`TIME_LIMIT_DEFAULT_SECS`] it is a long run
    /// ([`is_long_run`]). An `onLines` run ignores it.
    pub time_limit_secs: u32,
    /// The schema the host validator checks a `load` run's records against; `None` checks
    /// nothing in the isolate; an `onLines` run (`run_lines`, `run_loader_lines`) ignores it.
    pub record_schema: Option<RecordSchema>,
}

/// What a loader asked to stream: the resolved entry, and whether it maps lines itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamRequest {
    pub spec: StreamSpec,
    pub on_lines: bool,
    /// The run's own mode: never [`StreamMode::Off`].
    pub mode: StreamMode,
    /// How far back a time chart keeps its points; `None` keeps by count and size alone.
    pub window_secs: Option<u32>,
}

/// Why a run failed. [`RunErrorCode::as_str`] is its stable spelling on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RunErrorCode {
    /// `loader_error`: the loader's own code failed, or it isn't a loader.
    LoaderError,
    /// `time_limit`: the run went past its time cap and was stopped.
    TimeLimit,
    /// `memory_limit`: the run needed more than the engine's memory cap and was stopped.
    MemoryLimit,
    /// `invalid_output`: the result broke the result rules or refused to bind to its View.
    InvalidOutput,
    /// `not_approved`: the loader asked for something it was not approved to do.
    NotApproved,
    /// `empty_with_errors`: the run returned no records and reported errors.
    EmptyWithErrors,
}

impl RunErrorCode {
    /// Every code, in declaration order.
    pub const ALL: [RunErrorCode; 6] = [
        RunErrorCode::LoaderError,
        RunErrorCode::TimeLimit,
        RunErrorCode::MemoryLimit,
        RunErrorCode::InvalidOutput,
        RunErrorCode::NotApproved,
        RunErrorCode::EmptyWithErrors,
    ];

    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            RunErrorCode::LoaderError => "loader_error",
            RunErrorCode::TimeLimit => "time_limit",
            RunErrorCode::MemoryLimit => "memory_limit",
            RunErrorCode::InvalidOutput => "invalid_output",
            RunErrorCode::NotApproved => "not_approved",
            RunErrorCode::EmptyWithErrors => "empty_with_errors",
        }
    }
}

impl fmt::Display for RunErrorCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A run that did not finish.
///
/// Summary is the daemon's text and loader_message the loader's own, untrusted, at most 1 KiB.
/// A reply's `error.message` is the summary, never the loader message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderFailure {
    pub code: RunErrorCode,
    pub summary: String,
    pub loader_message: Option<String>,
}

/// What a run produced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoaderOutput {
    /// The JSON text `JSON.stringify` gave for the loader's result.
    Returned(String),
    /// `load` gave `undefined`.
    NoValue,
    /// `JSON.stringify` threw, or gave something other than a string.
    NotJson,
    /// `JSON.stringify` ran out of stack: the result nests far too deep, or a `toJSON` recursed
    /// without end.
    TooDeep,
    Failed(LoaderFailure),
    /// The host validator refused the result (validation pipeline step 1). Never set for a run
    /// with no record schema or for an `onLines` run.
    Refused(RecordRefusal),
}

/// What the host validator checks a `load` run's records against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordSchema {
    /// A registry record type, by name.
    Registry(String),
    /// A kind-defined record type: its name, and its own record schema as canonical JSON.
    Kind {
        record_type: String,
        schema: Arc<str>,
    },
}

/// A record the host validator refused. It mirrors `core::InvalidOutput` field for field,
/// because ports can't reach core.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordRefusal {
    pub index: Option<usize>,
    pub pointer: String,
    pub summary: String,
}

/// The kind of call a trace entry records.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceKind {
    Cli,
    Mcp,
    File,
    Terminal,
    Event,
}

impl TraceKind {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TraceKind::Cli => "cli",
            TraceKind::Mcp => "mcp",
            TraceKind::File => "file",
            TraceKind::Terminal => "terminal",
            TraceKind::Event => "event",
        }
    }
}

/// How a traced call ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TraceOutcome {
    Ok,
    Failed,
    Denied,
    Timeout,
    Cancelled,
    Cached,
    Shared,
}

impl TraceOutcome {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TraceOutcome::Ok => "ok",
            TraceOutcome::Failed => "failed",
            TraceOutcome::Denied => "denied",
            TraceOutcome::Timeout => "timeout",
            TraceOutcome::Cancelled => "cancelled",
            TraceOutcome::Cached => "cached",
            TraceOutcome::Shared => "shared",
        }
    }
}

/// One call a loader made through its context.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraceEntry {
    pub kind: TraceKind,
    /// label is the daemon's, never the loader's.
    pub label: String,
    pub outcome: TraceOutcome,
}

impl TraceEntry {
    /// A call that was refused; it names nothing the loader chose.
    pub fn denied(kind: TraceKind) -> TraceEntry {
        TraceEntry {
            kind,
            label: "not approved".to_owned(),
            outcome: TraceOutcome::Denied,
        }
    }

    /// A call of the CLI source `label`.
    pub fn cli(label: &str, outcome: TraceOutcome) -> TraceEntry {
        TraceEntry {
            kind: TraceKind::Cli,
            label: label.to_owned(),
            outcome,
        }
    }

    /// A project file read.
    pub fn project_file(outcome: TraceOutcome) -> TraceEntry {
        TraceEntry {
            kind: TraceKind::File,
            label: "project file".to_owned(),
            outcome,
        }
    }

    /// A `ctx.events.recent` read of the declared topic `label`, the manifest's own text.
    pub fn event(label: &str) -> TraceEntry {
        TraceEntry {
            kind: TraceKind::Event,
            label: label.to_owned(),
            outcome: TraceOutcome::Ok,
        }
    }

    /// A terminal read.
    pub fn terminal(outcome: TraceOutcome) -> TraceEntry {
        TraceEntry {
            kind: TraceKind::Terminal,
            label: "terminal".to_owned(),
            outcome,
        }
    }

    /// The bytes of this entry's JSON text: `{"kind":"..","label":"..","outcome":".."}`.
    pub fn encoded_len(&self) -> usize {
        35 + self.kind.as_str().len() + json_len(&self.label) + self.outcome.as_str().len()
    }

    fn write_json(&self, out: &mut String) {
        out.push_str("{\"kind\":\"");
        out.push_str(self.kind.as_str());
        out.push_str("\",\"label\":");
        out.push_str(&serde_json::to_string(&self.label).unwrap_or_default());
        out.push_str(",\"outcome\":\"");
        out.push_str(self.outcome.as_str());
        out.push_str("\"}");
    }
}

/// The calls a run made: at most 64 entries and 8 KiB of entries text; the rest are counted.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Trace {
    entries: Vec<TraceEntry>,
    /// The length of the `[...]` text of `entries`; 2 when empty. Kept as `0` by `Default` and
    /// read through [`Trace::entries_len`].
    entries_len: usize,
    dropped: u64,
    /// The oldest fetch time, in Unix milliseconds, of the source results the run used.
    oldest_fetch_ms: Option<u64>,
    /// The host refused a CLI call as not approved, whether or not its entry was kept: the
    /// daemon's own fact, never the loader's.
    refused_not_approved: bool,
    /// Kept separately so an MCP refusal doesn't use the CLI-only result summary.
    mcp_refused_not_approved: bool,
}

impl Trace {
    pub fn new() -> Trace {
        Trace::default()
    }

    /// Keeps `entry` while fewer than [`TRACE_MAX_ENTRIES`] are kept and the entries text
    /// stays within [`TRACE_MAX_BYTES`]; otherwise counts it as dropped.
    /// A call refused as not approved is noted even when its entry is dropped.
    pub fn record(&mut self, entry: TraceEntry) {
        if entry.outcome == TraceOutcome::Denied && entry.label == "not approved" {
            match entry.kind {
                TraceKind::Cli => self.refused_not_approved = true,
                TraceKind::Mcp => self.mcp_refused_not_approved = true,
                _ => {}
            }
        }
        let len = entry.encoded_len();
        let next = if self.entries.is_empty() {
            2 + len
        } else {
            self.entries_len + 1 + len
        };
        if self.entries.len() < TRACE_MAX_ENTRIES && next <= TRACE_MAX_BYTES {
            self.entries.push(entry);
            self.entries_len = next;
        } else {
            self.dropped = self.dropped.saturating_add(1);
        }
    }

    /// Notes that the host refused one of the run's CLI calls as not approved.
    pub fn note_refused_not_approved(&mut self) {
        self.refused_not_approved = true;
    }

    /// Whether the host refused one of the run's CLI calls as not approved, even one whose entry
    /// the trace dropped past its caps.
    pub fn refused_not_approved(&self) -> bool {
        self.refused_not_approved
    }

    pub fn mcp_refused_not_approved(&self) -> bool {
        self.mcp_refused_not_approved
    }

    /// Notes that the run used a source result fetched at `unix_ms`; the oldest is kept.
    pub fn note_fetch(&mut self, unix_ms: u64) {
        self.oldest_fetch_ms = Some(self.oldest_fetch_ms.map_or(unix_ms, |old| old.min(unix_ms)));
    }

    /// The oldest fetch time noted, in Unix milliseconds.
    pub fn sources_as_of_ms(&self) -> Option<u64> {
        self.oldest_fetch_ms
    }

    pub fn entries(&self) -> &[TraceEntry] {
        &self.entries
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// The length of the `[...]` text of the kept entries; 2 when there are none.
    pub fn entries_len(&self) -> usize {
        self.entries_len.max(2)
    }

    /// `{"entries":[{"kind":"..","label":"..","outcome":".."},..],"dropped":N}`.
    pub fn to_json(&self) -> String {
        let mut out = String::from("{\"entries\":[");
        for (i, entry) in self.entries.iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            entry.write_json(&mut out);
        }
        out.push_str("],\"dropped\":");
        out.push_str(&self.dropped.to_string());
        out.push('}');
        out
    }
}

/// A finished run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderRun {
    pub output: LoaderOutput,
    pub trace: Trace,
    /// The wall clock when the run finished, in milliseconds since the epoch.
    pub finished_ms: u64,
    /// The stream the loader asked for, if any.
    pub stream: Option<StreamRequest>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderEmitError {
    NotApproved,
    ClientDependent,
    InvalidArguments,
    InvalidPayload,
    PayloadTooLarge,
    UnknownTopic,
    ForbiddenTopic,
    RateLimited,
    StaleRun,
    Stopped,
    LoopLimit,
}

impl LoaderEmitError {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotApproved => "not_approved",
            Self::ClientDependent => "client_dependent",
            Self::InvalidArguments => "invalid_arguments",
            Self::InvalidPayload => "invalid_payload",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnknownTopic => "unknown_topic",
            Self::ForbiddenTopic => "forbidden_topic",
            Self::RateLimited => "rate_limited",
            Self::StaleRun => "stale_run",
            Self::Stopped => "stopped",
            Self::LoopLimit => "loop_limit",
        }
    }
}

/// Samples the time left on the loader's original run budget; zero means expired.
type EmitRemaining = Arc<dyn Fn() -> Duration + Send + Sync>;

/// A capability issued for one dispatched load, independent of its event read snapshot.
pub enum LoaderEmission {
    ClientDependent,
    Shared(
        Box<dyn Fn(String, String, EmitRemaining) -> Result<EventCursor, LoaderEmitError> + Send>,
    ),
}

#[cfg(feature = "test-support")]
#[derive(Clone, Copy)]
pub enum LoaderMailbox {
    Read,
    Hold,
    Close,
}

/// Test-only controls for the real loop handoff. They are independent of loader content.
#[cfg(feature = "test-support")]
pub trait LoaderEmitProbe: Send + Sync {
    fn mailbox(&self) -> LoaderMailbox {
        LoaderMailbox::Read
    }

    fn queued(&self) {}

    fn expiry_override(&self, _committing: bool) -> Option<bool> {
        None
    }

    fn panel_time(&self) -> Option<crate::model::Millis> {
        None
    }

    fn deliver_receipt(&self) -> bool {
        true
    }
}

/// A scheduled load can carry a sealed View and emission authority; ordinary and lines runs cannot.
pub struct ScheduledLoaderRequest {
    pub loader: LoaderRequest,
    pub view: Option<LoaderView>,
    pub emission: Option<LoaderEmission>,
}

impl From<LoaderRequest> for ScheduledLoaderRequest {
    fn from(loader: LoaderRequest) -> Self {
        Self {
            loader,
            view: None,
            emission: None,
        }
    }
}

/// The shape of the original JSON admitted by Rust, or a refusal held by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderPreflight {
    Refused,
    BareArray,
    EnvelopeRecords,
}

type Preflight = dyn FnOnce(&LoaderRun) -> LoaderPreflight + Send;

/// The admitted View and Rust preflight for one dispatch. The preflight stores its prepared
/// state with the caller; only the worker's matching terminal receipt authorizes using it.
pub struct LoaderView {
    pub view_json: Arc<str>,
    pub now_ms: u64,
    preflight: Box<Preflight>,
    key: LoaderViewKey,
}

#[derive(Debug, Clone)]
pub struct LoaderViewKey(Arc<()>);

impl PartialEq for LoaderViewKey {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for LoaderViewKey {}

impl LoaderView {
    pub fn new(
        view_json: Arc<str>,
        now_ms: u64,
        preflight: impl FnOnce(&LoaderRun) -> LoaderPreflight + Send + 'static,
    ) -> (Self, LoaderViewKey) {
        let key = LoaderViewKey(Arc::new(()));
        (
            Self {
                view_json,
                now_ms,
                preflight: Box::new(preflight),
                key: key.clone(),
            },
            key,
        )
    }

    /// Runs the one-shot Rust preflight. The returned key stays with this worker answer.
    pub(crate) fn prepare(self, run: &LoaderRun) -> (LoaderPreflight, LoaderViewKey) {
        ((self.preflight)(run), self.key)
    }
}

/// What the worker completed. A View refusal carries its diagnostic in the run's failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LoaderViewVerdict {
    PreflightRefused,
    ViewRefused,
    Passed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LoaderViewReceipt {
    key: LoaderViewKey,
    verdict: LoaderViewVerdict,
}

impl LoaderViewReceipt {
    pub(crate) fn new(key: LoaderViewKey, verdict: LoaderViewVerdict) -> Self {
        Self { key, verdict }
    }

    pub fn verdict_for(&self, key: &LoaderViewKey) -> Option<LoaderViewVerdict> {
        (self.key == *key).then_some(self.verdict)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduledViewOutcome {
    /// No receipt: an ordinary reply, a loader failure, or the watchdog's answer.
    Unchecked,
    /// The checker could not return a verdict. The run is kept only for its trace and timing.
    Unavailable,
    Checked(LoaderViewReceipt),
}

/// A scheduled reply. Receipt authority is separate from all loader output, including `trace`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledLoaderRun {
    run: LoaderRun,
    view: ScheduledViewOutcome,
}

impl ScheduledLoaderRun {
    pub fn ordinary(run: LoaderRun) -> Self {
        Self::new(run, ScheduledViewOutcome::Unchecked)
    }

    pub(crate) fn new(run: LoaderRun, view: ScheduledViewOutcome) -> Self {
        Self { run, view }
    }

    pub fn into_parts(self) -> (LoaderRun, ScheduledViewOutcome) {
        (self.run, self.view)
    }

    /// For callers that did not attach a View.
    pub fn into_run(self) -> LoaderRun {
        self.run
    }
}

/// Why no run was made.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoaderEngineError {
    /// Every place for this kind of run is taken; for `run_loader`, every worker is running a
    /// loader and at least `queued` more runs are waiting.
    Busy { queued: usize },
    /// The one place for a long run ([`is_long_run`]) is taken, perhaps by a run that was given
    /// up and hasn't ended.
    LongBusy,
    /// The engine can't run loaders at all.
    Unavailable(String),
    /// A scheduled run's [`RunFence`] was cancelled before a worker started it.
    Cancelled,
}

impl fmt::Display for LoaderEngineError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoaderEngineError::Busy { queued: 0 } => f.write_str(
                "the loader engine is busy: every place it has for this kind of run is taken; try again later",
            ),
            LoaderEngineError::Busy { queued } => write!(
                f,
                "the loader engine is busy: every worker is running a loader and at least {queued} more are waiting; try again later"
            ),
            LoaderEngineError::LongBusy => write!(
                f,
                "the loader engine is busy: a host makes one run with a time limit over {TIME_LIMIT_DEFAULT_SECS} s at a time, and one hasn't ended; try again later"
            ),
            LoaderEngineError::Unavailable(reason) => {
                write!(f, "the loader engine is unavailable: {reason}")
            }
            LoaderEngineError::Cancelled => {
                f.write_str("the run was withdrawn before a worker started it")
            }
        }
    }
}

impl std::error::Error for LoaderEngineError {}

/// Runs one loader to its end. Up to [`LOADER_WORKERS`] runs are in flight at once and a
/// bounded number wait; past that it answers Busy at once. One long run ([`is_long_run`]) may
/// be in flight beside them. The calling thread is never blocked by the run: the engine
/// runs elsewhere and the future waits for it.
#[async_trait]
pub trait LoaderEngine: Send + Sync {
    #[cfg(feature = "test-support")]
    fn emit_probe(&self) -> Option<Arc<dyn LoaderEmitProbe>> {
        None
    }

    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError>;

    /// A run whose CLI sources run in `space`'s folder.
    async fn run_in(
        &self,
        _space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.run(request).await
    }

    /// A run the scheduler makes, in `space`'s folder, unless `fence` is cancelled before the
    /// run starts. An engine with places of its own for scheduled runs, or a queue, overrides
    /// this; the default checks `fence` once and calls [`LoaderEngine::run_in`]. It cannot
    /// issue a View receipt.
    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        if !fence.claim_start() {
            return Err(LoaderEngineError::Cancelled);
        }
        self.run_in(space, request.loader)
            .await
            .map(ScheduledLoaderRun::ordinary)
    }

    /// Maps stream lines to records. `lines` is the JSON text of the `{at,text}` array. The
    /// default has no stream lane.
    async fn run_lines(
        &self,
        _request: LoaderRequest,
        _lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this engine has no stream lane".into(),
        ))
    }

    /// Maps `run_loader`'s sample `lines` through the loader's `onLines` export, on
    /// `run_loader`'s places and under the stream lane's caps. The default runs none.
    async fn run_loader_lines(
        &self,
        _request: LoaderRequest,
        _lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this engine runs no onLines for run_loader".into(),
        ))
    }

    /// The CLI sources this engine's loaders may call.
    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

//! The run scheduler: which plugin panels' loaders run, when, and with what (SPEC.md, Plugins
//! and Loaders). It evaluates each plugin panel (its plugin, its parameters, its execution
//! manifest and the approval of that manifest's hash), queues runs by priority, hands them out
//! under host and space permits, and keeps the last good result in memory. Pure: no I/O and no
//! clock. Time comes in as arguments, files are read by the caller (`ReadSpaceFile`) and loaders
//! are run by the caller (`Run`).

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;
use std::sync::Arc;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use super::canonical::{canonical_json, sha256_hex};
use super::effects::ConnectionId;
use super::event_bus::{AppendTime, EventBus, PreparedAppend, TokenBucket};
use super::event_delivery::pattern_matches;
use super::event_projection::parse_topics_param;
use super::event_triggers::{
    check_payload, compile_triggers, payload_passes, trigger_listeners, CompiledTrigger, EventGate,
    GateDecision, TableEntry, TriggerCursor, TriggerEvent, TriggerListeners, TriggerRejection,
};
use super::kinds::{find_kind, resolve_panel_kinds, space_kind, Kind, KindIndex};
use super::panel_store::{PanelApiError, PluginPanelEntry, SelectionIncarnation};
use super::params::{check_panel_params, resolve_params, ParamLevel, ResolvedParam, SettingsInput};
use super::plugin_listing::{list_kinds, list_plugins, ListedKind, SettingsView, SpaceListing};
use super::plugin_pages::{PagePanel, PluginPage};
use super::plugins::{
    changes_base_schema, changes_digest, changes_facts, changes_param_schema, changes_subject,
    changes_worktree, chosen_install, chosen_worktree, events_descriptor, events_facts,
    events_param_schema, events_params_digest, is_built_in_reference, is_changes_reference,
    is_events_reference, kind_descriptor, panel_descriptor, resolve, usable_install, Availability,
    EventDeclaration, EventIndex, EventInstall, LockInput, PluginEventTopics, PluginFacts,
    Resolved, BASE_SETTING,
};
use super::records::{
    paging_of, Descriptor, PagingMode, ResultPage, RunDescriptor, Schema, TABLE_RECORDS_MAX,
};
use super::scheduler_cache::{
    DependentCache, DependentCacheLimits, RetainedOutcome, RetainedResult,
};
use super::selection::{
    AutomaticClear, ProjectedPanel, Projection, SelectionBatch, SelectionBindings,
};
use super::source_approval::PanelSources;
use super::streams::{RunInputs, StreamStatus};
use super::trust::{
    creation_approval, input_hash, popup_approval, user_approval, ExecutionManifest, ManifestKind,
    ManifestRead, PanelKinds, Problem, ProblemCode, TrustView,
};
use crate::model::EventTrigger;
pub use crate::model::SelectionContext;
use crate::model::{
    parse_plugin_lock, parse_space_settings, BaseName, ChangesHead, ChangesTarget, Checkout,
    ContentHash, EventAncestor, EventCursor, EventEmitter, EventSource, KindRef, ManifestApproval,
    Millis, NotABase, Origin, PluginLock, PluginPanelFile, PopupApproval, Provenance,
    RefreshAppendRefusal, RefreshPolicy, RefreshedEvent, RefreshedTopic, Scope, SpaceFile, SpaceId,
    SpaceSettings, Subject, INTERVAL_MIN_SECS, TIME_LIMIT_DEFAULT_SECS,
};
use crate::ports::{
    is_long_run, HostTrustSnapshot, LoadedPlugin, LoaderEmitError, McpAccess, PageContext,
    RecordSchema, StoreError, StoredFile, StreamRequest, ENGINE_CONCURRENCY,
};
use combine_protocol::{ChosenIn, KindDefinition, PanelKind, PanelState, REVIEWS_HANDLE_PREFIX};

mod detail_modal;
pub(crate) use detail_modal::{DetailRoute, RelatedDetailRef, RelatedDetailRoute};
mod paging;
mod reviews;
mod updated_panels;
pub use updated_panels::UPDATED_PANELS_BYTES_MAX;

pub type RefDigest = [u8; 32];

/// The start of each record's title in a result, found by its place or by its ref without going
/// through the records. It is made off the server loop, with what it is charged.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RowTitles {
    rows: Box<[(RefDigest, Box<str>)]>,
    /// Where each ref's last record is, for those with a title.
    by_ref: HashMap<RefDigest, usize>,
    bytes: usize,
}

impl RowTitles {
    pub fn new(rows: impl IntoIterator<Item = (RefDigest, String)>) -> RowTitles {
        let rows: Box<[_]> = rows
            .into_iter()
            .map(|(digest, title)| (digest, title.into_boxed_str()))
            .collect();
        let titled = rows.iter().enumerate();
        let by_ref: HashMap<_, _> = titled
            .filter(|(_, (_, title))| !title.is_empty())
            .map(|(at, (digest, _))| (*digest, at))
            .collect();
        let bytes = std::mem::size_of_val(rows.as_ref())
            + rows.iter().map(|(_, title)| title.len()).sum::<usize>()
            + by_ref.len() * std::mem::size_of::<(RefDigest, usize)>();
        RowTitles {
            rows,
            by_ref,
            bytes,
        }
    }

    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The title of the record at `index`, when it is `digest`'s and has one.
    pub fn at(&self, index: usize, digest: &RefDigest) -> Option<&str> {
        let (row, title) = self.rows.get(index)?;
        (row == digest && !title.is_empty()).then_some(&**title)
    }

    pub fn of(&self, digest: &RefDigest) -> Option<&str> {
        self.at(*self.by_ref.get(digest)?, digest)
    }
}

fn ref_digest(reference: &Value) -> RefDigest {
    Sha256::digest(canonical_json(reference).as_bytes()).into()
}

pub use paging::{KeptPage, PageRefusal, PageRunState, PAGES_MAX, RESTORE_PAGES_MAX};
use paging::{PendingPage, TargetPages, LATER_PAGE_FAILED};

/// How many loader runs SPEC.md lets a host run at once.
pub const SPEC_HOST_RUNS: usize = 8;
/// How many loader runs SPEC.md lets one space run at once.
pub const SPEC_SPACE_RUNS: usize = 3;
/// The most runs that wait for a permit; past that the oldest lowest-priority run is deferred.
pub const QUEUE_MAX: usize = 64;
/// The most bytes of shared last good results and their definitions the host holds.
pub const RESULTS_MAX_BYTES: usize = 134_217_728;
/// The most approvals the daemon holds in memory until trust.json shows them.
pub const APPROVAL_OVERLAY_MAX: usize = 4_096;
/// The turn rule (D50): after this many dispatches since the last initial load, a waiting
/// initial load goes next; else, after this many jumps since the last interval refresh, a
/// waiting interval refresh goes next. Queued or deferred, the waiting run takes the turn.
pub const JUMP_STREAK_MAX: u32 = 3;
/// How long dispatching pauses after the engine answered Busy: of long runs only, if it was
/// one's place that was taken.
pub const BUSY_RETRY_MS: u64 = 1_000;

/// A panel by space and id, with its revision and what it says of its page; `None` for a panel
/// that is gone.
pub type PagePanelNow = (SpaceId, String, Option<(u64, PagePanel)>);

/// What the scheduler may run at once, and how much it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerLimits {
    pub host_permits: usize,
    pub space_permits: usize,
    pub queue_max: usize,
    pub results_max_bytes: usize,
}

/// The scheduler's delays.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerTiming {
    pub busy_retry_ms: u64,
}

/// A scheduler's limits and timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SchedulerSettings {
    pub limits: SchedulerLimits,
    pub timing: SchedulerTiming,
}

impl SchedulerSettings {
    /// SPEC's caps, held to what the loader engine runs at once: 4 per host (the pool) and
    /// 3 per space.
    pub fn production() -> SchedulerSettings {
        SchedulerSettings {
            limits: SchedulerLimits {
                host_permits: SPEC_HOST_RUNS.min(ENGINE_CONCURRENCY),
                space_permits: SPEC_SPACE_RUNS.min(ENGINE_CONCURRENCY),
                queue_max: QUEUE_MAX,
                results_max_bytes: RESULTS_MAX_BYTES,
            },
            timing: SchedulerTiming {
                busy_retry_ms: BUSY_RETRY_MS,
            },
        }
    }
}

/// Why a run is wanted. A later variant goes first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Priority {
    /// A panel's first load.
    Initial,
    /// A panel's own refresh period came round.
    Interval,
    /// A request: `refresh_panel`, an approval, or a changed input.
    Jump,
}

impl Priority {
    fn index(self) -> usize {
        match self {
            Priority::Initial => 0,
            Priority::Interval => 1,
            Priority::Jump => 2,
        }
    }
}

/// Names one dispatched run.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct RunTicket(pub u64);

/// A loader run to make.
#[derive(Debug, Clone, PartialEq)]
pub struct RunOrder {
    pub ticket: RunTicket,
    pub space: SpaceId,
    pub panel: String,
    pub generation: u64,
    pub manifest_hash: String,
    /// The approved loader source.
    pub loader: Arc<str>,
    /// How long the run may take: the panel type's limit, or the default in a popup.
    pub time_limit_secs: u32,
    /// The resolved parameters as the JSON text of an object: `ctx.params`.
    pub params: String,
    /// The CLI labels the plugin declares.
    pub allowed_cli: Vec<String>,
    /// The folder its commands start in, in place of the space's.
    pub checkout: Option<Arc<Checkout>>,
    /// The selected plugin's exact declaration, sealed with this run's approval.
    pub mcp_access: McpAccess,
    pub descriptor: RunDescriptor,
    /// `ctx.page`: `None` for a panel without paging, the first page with a `null` cursor, or a
    /// later page's cursor.
    pub page: Option<PageContext>,
    /// The accepted fill at dispatch, not the one the panel may resolve later.
    pub kind: Option<Arc<Kind>>,
    /// The event that started the run, with the envelope captured when it was admitted; `None`
    /// for an initial load, an interval refresh or a request. Boxed so a [`SchedulerEffect`]
    /// stays small.
    pub trigger: Option<Box<TriggerEvent>>,
    /// The panel's trigger topics, in manifest order; empty for a panel with no `on_event`.
    pub declared: Arc<[String]>,
    /// The space's ring head when the run was dispatched: the newest event `ctx.events.recent`
    /// may read. `None` while the space had no bus.
    pub recent_through: Option<EventCursor>,
    pub(crate) client_dependent: bool,
    /// The input snapshot and validation authority sealed by this admission.
    pub s2: S2RunOrder,
}

impl RunOrder {
    pub fn record_schema(&self) -> Option<RecordSchema> {
        match &self.descriptor {
            RunDescriptor::Registry(descriptor) => Some(descriptor.record_type.record_schema()),
            RunDescriptor::Own(_) => self.kind.as_deref().map(Kind::record_schema),
        }
    }
}

pub(crate) struct LoaderEventAdmission {
    pub space: SpaceId,
    pub panel: String,
    pub declaration: Arc<EventDeclaration>,
    pub parent: Option<TriggerEvent>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct S2RunOrder {
    pub selection: Option<Box<SelectionContext>>,
    pub validation: ScheduledValidation,
}

/// Identity is ownership of the allocation, not the value inside it. Outstanding turns and
/// replies keep it alive even after their scheduler is dropped.
#[derive(Debug, Clone)]
struct Instance(Arc<()>);

impl PartialEq for Instance {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScheduledValidation {
    instance: Instance,
    ticket: RunTicket,
    descriptor: Arc<RunDescriptor>,
    kind: Option<Arc<Kind>>,
}

/// The result of checking a loader reply against its dispatched descriptor.
pub struct ValidatedScheduledCompletion {
    seal: ScheduledValidation,
    result: ScheduledResult,
    refreshed: Option<ValidatedRefresh>,
    page: Option<ResultPage>,
    row_refs: Option<Arc<[RefDigest]>>,
    row_titles: Option<Arc<RowTitles>>,
    changes: Option<Box<ChangesSummary>>,
}

pub(in crate::core) struct ValidatedRefresh {
    pub topic: RefreshedTopic,
    pub as_of: String,
    pub refs: Vec<Value>,
    /// The first records' titles, for the event's line.
    pub titles: Vec<String>,
}

impl ScheduledValidation {
    pub(in crate::core) fn descriptor(&self) -> &RunDescriptor {
        &self.descriptor
    }

    pub(in crate::core) fn kind(&self) -> Option<&Kind> {
        self.kind.as_deref()
    }

    pub(in crate::core) fn seal(
        &self,
        result: ScheduledResult,
        refreshed: Option<ValidatedRefresh>,
    ) -> ValidatedScheduledCompletion {
        ValidatedScheduledCompletion {
            seal: self.clone(),
            result,
            refreshed,
            page: None,
            row_refs: None,
            row_titles: None,
            changes: None,
        }
    }

    /// The completion of a run that gave no result.
    pub fn failed(
        &self,
        finished_ms: u64,
        code: &str,
        message: String,
    ) -> ValidatedScheduledCompletion {
        self.seal(
            ScheduledResult {
                finished_unix_ms: finished_ms,
                outcome: RunOutcome::Failed,
                code: Some(code.to_owned()),
                message: Some(message),
                records: None,
                errors: None,
                as_of_unix_ms: None,
                text: None,
                retry_secs: None,
            },
            None,
        )
    }
}

impl ValidatedScheduledCompletion {
    pub fn with_changes(mut self, changes: ChangesSummary) -> Self {
        self.changes = Some(Box::new(changes));
        self
    }

    pub(in crate::core) fn with_page(mut self, page: Option<ResultPage>) -> Self {
        self.page = page;
        self
    }

    /// `titles` are those of the records `row_refs` holds, in the same order.
    pub(in crate::core) fn with_row_refs(
        mut self,
        row_refs: Option<Arc<[RefDigest]>>,
        titles: Option<Arc<RowTitles>>,
    ) -> Self {
        self.row_refs = row_refs;
        self.row_titles = titles;
        self
    }
}

pub struct PublicationContext<'a> {
    bus: &'a mut EventBus,
    wall: u64,
    reserve_epoch: &'a mut dyn FnMut() -> Option<u64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SelectionReadRefusal {
    NotReady,
    InvalidInput,
    Gone,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionRefreshRefusal {
    Evaluation(RefreshRefusal),
    Input(SelectionReadRefusal),
    Busy,
    Exhausted,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientView {
    NotReady,
    Disconnected,
    Unavailable,
    Empty {
        generation: Option<u64>,
    },
    Eligible {
        status: Box<RunStatus>,
        result_id: Option<u64>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ExplicitStatus {
    Attempt {
        generation: u64,
        last: Option<LastRun>,
        status: Box<RunStatus>,
    },
    Retained {
        result_id: u64,
        outcome: RunOutcome,
        last_good: LastGoodStatus,
    },
    NoMatch,
}

/// A status read selects no target, a live app's target, or an exact followed input.
#[derive(Debug, Clone, Default, PartialEq)]
pub enum StatusSelector {
    #[default]
    Default,
    Connection(ConnectionId),
    Input(SelectionContext),
}

/// The store, evaluation, target and render facts captured by one server-loop read.
#[derive(Debug)]
pub struct SelectedPanelStatus {
    pub view: super::PanelView,
    pub scheduled: Option<PluginPanelStatus>,
    pub renders: Vec<super::ClientRender>,
    pub superseded: bool,
}

/// Revision lookup precedes selector validation; it cannot be reconstructed from a later read.
#[derive(Debug)]
pub enum SelectedStatusRefusal {
    Api(PanelApiError),
    UnknownRevision { asked: u64, current: u64 },
}

/// An Events panel's projection to make.
#[derive(Debug, Clone, PartialEq)]
pub struct ProjectOrder {
    pub space: SpaceId,
    pub panel: String,
    pub generation: u64,
    /// Which projection this is, unique across the scheduler: [`Scheduler::apply_projection`]
    /// keeps a result only from the projection its panel's entry waits on, so a panel removed
    /// and added again under the same ID is never given its predecessor's result.
    pub ticket: u64,
    /// What the result is drawn by: `combine/log@1`.
    pub descriptor: Descriptor,
    /// The panel's topic patterns.
    pub patterns: Arc<[String]>,
    /// How many matching events the projection keeps.
    pub keep: usize,
    /// The event that started it; `None` for a first projection, a request or a changed param.
    pub trigger: Option<EventCursor>,
}

/// What the caller is to do for the scheduler.
#[derive(Debug, Clone, PartialEq)]
pub enum SchedulerEffect {
    /// Read the space's file and answer with [`Scheduler::apply_space_file`].
    ReadSpaceFile {
        space: SpaceId,
        file: SpaceFile,
    },
    /// Run this loader and answer with a [`RunDone`].
    Run(RunOrder),
    /// Read the ring, make the Events panel's lines off the server loop and answer with
    /// [`Scheduler::apply_projection`]. It needs no permit and never queues.
    Project(ProjectOrder),
    ReadChanges(Box<ChangesOrder>),
    /// The run is no longer wanted: its panel changed, lost its approval, stopped being
    /// runnable, was asked for again or is gone. If the engine hasn't started it, it mustn't;
    /// it is answered [`RunDone::Skipped`]. A run already going finishes, and its result is
    /// dropped. Each ticket is withdrawn at most once.
    Cancel(RunTicket),
    /// Write this approval to trust.json.
    RecordApproval(ManifestApproval),
    /// A line for the daemon's log.
    Log(String),
}

/// How a scheduled run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RunOutcome {
    Ok,
    Partial,
    Failed,
}

/// A finished run, as the scheduler keeps it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledResult {
    pub finished_unix_ms: u64,
    pub outcome: RunOutcome,
    pub code: Option<String>,
    /// The daemon's summary, never a failed run's loader message (an exception's text). For
    /// `empty_with_errors` it carries a clipped, sanitized copy of the first loader error's code
    /// and message ([`empty_with_errors_summary`](crate::core::empty_with_errors_summary)): that
    /// copy is the loader's untrusted text, shown as plain text in the panel's `error.message`
    /// and in MCP `panel_status`, never logged.
    pub message: Option<String>,
    pub records: Option<usize>,
    pub errors: Option<usize>,
    /// The result's `as_of` in Unix milliseconds, or the finish time when it can't be read; set
    /// only for `Ok` and `Partial`.
    pub as_of_unix_ms: Option<u64>,
    /// The result text; set only for `Ok` and `Partial`.
    pub text: Option<Arc<str>>,
    /// In how many seconds the loader asks to run again; it counts only for an interval panel.
    pub retry_secs: Option<u32>,
}

/// What a result of a local changes panel is a diff of, beside its records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangesSummary {
    pub head: ChangesHead,
    pub new_files_left_out: u64,
}

/// A run of a local changes panel, answered from git rather than by the loader engine.
#[derive(Debug, Clone, PartialEq)]
pub struct ChangesOrder {
    pub ticket: RunTicket,
    pub space: SpaceId,
    pub panel: String,
    pub target: ChangesTarget,
    /// The user or an agent waits for it: no check of the folder asked for it.
    pub asked: bool,
    /// Set for a later page of an earlier read.
    pub cursor: Option<Arc<str>>,
    pub validation: ScheduledValidation,
}

/// What a spawned run reports back.
pub enum RunDone {
    Finished {
        ticket: RunTicket,
        result: Box<ValidatedScheduledCompletion>,
        shared: bool,
        /// The panel the run was for, and its generation when the run was ordered.
        space: SpaceId,
        panel: String,
        generation: u64,
        /// What the run asked to stream (`ctx.cli.stream`), if it did.
        stream: Option<Box<StreamRequest>>,
        /// What a stream's lines runs need of the run.
        inputs: Option<Box<RunInputs>>,
    },
    /// The engine had no place for the run.
    Busy { ticket: RunTicket },
    /// The run was withdrawn ([`SchedulerEffect::Cancel`]) before the engine started it.
    Skipped { ticket: RunTicket },
}

/// The last run of a panel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastRun {
    pub generation: u64,
    pub outcome: RunOutcome,
    pub code: Option<String>,
    pub message: Option<String>,
    pub finished_unix_ms: u64,
    pub records: Option<usize>,
    pub errors: Option<usize>,
    /// The event that started the run.
    pub event: Option<EventCursor>,
    /// The ring head the run could read up to.
    pub recent_through: Option<EventCursor>,
}

/// The last result of a panel that was `ok` or `partial`, held in memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastGood {
    /// Counted from 1 and never reused during one run of the daemon; set when the scheduler keeps
    /// the result.
    pub result_id: u64,
    pub generation: u64,
    pub manifest_hash: String,
    /// The producing input of a shared first page. Other loader results are keyed by input in
    /// their cache, and projections have no loader input.
    pub effective_input: Option<Arc<str>>,
    /// The selection the run was loaded for.
    pub subject: Option<Subject>,
    pub finished_unix_ms: u64,
    pub finished_at: Millis,
    /// What the result of a local changes panel is a diff of.
    pub changes: Option<Box<ChangesSummary>>,
    pub as_of_unix_ms: u64,
    pub records: Option<usize>,
    pub errors: Option<usize>,
    pub text: Arc<str>,
    pub bytes: usize,
    /// Ref digests in the result's original record order; not part of its wire bytes.
    pub row_refs: Option<Arc<[RefDigest]>>,
    /// The start of each of those records' titles, for the line of an event that names one.
    pub row_titles: Option<Arc<RowTitles>>,
    /// What the result is drawn by, and its hash.
    pub descriptor: Arc<RunDescriptor>,
    pub descriptor_hash: String,
    pub kind: Option<ResultKind>,
    /// The event that started the run that made the result.
    pub event: Option<EventCursor>,
    /// The ring head that run could read up to.
    pub recent_through: Option<EventCursor>,
}

/// The identity and definition retained by a result, without its run's schema.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResultKind {
    pub hash: String,
    pub definition: KindDefinition,
    pub provider: Option<Arc<EventInstall>>,
}

impl LastGood {
    fn retained_bytes(&self) -> usize {
        self.bytes
            + self
                .row_refs
                .as_ref()
                .map_or(0, |refs| std::mem::size_of_val(refs.as_ref()))
            + self.row_titles.as_ref().map_or(0, |titles| titles.bytes())
            + self.effective_input.as_ref().map_or(0, |input| input.len())
            + self.kind.as_ref().map_or(0, |kind| {
                kind.hash.len()
                    + kind.definition.as_str().len()
                    + kind.provider.as_ref().map_or(0, |provider| {
                        let project_bytes = match &provider.scope {
                            Scope::Host => 0,
                            Scope::Project(project) => project.len(),
                        };
                        provider.name.len() + provider.hash.len() + project_bytes
                    })
            })
    }
}

impl AsRef<str> for LastGood {
    fn as_ref(&self) -> &str {
        &self.text
    }
}

/// How the last good result stands against the panel's latest run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LastGoodMark {
    Current,
    Stale,
    Failed,
}

impl LastGoodMark {
    /// `current`, `stale` or `failed`.
    pub fn as_str(self) -> &'static str {
        match self {
            LastGoodMark::Current => "current",
            LastGoodMark::Stale => "stale",
            LastGoodMark::Failed => "failed",
        }
    }
}

/// The last good result without its text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LastGoodStatus {
    pub result_id: u64,
    pub generation: u64,
    pub finished_unix_ms: u64,
    pub records: Option<usize>,
    pub errors: Option<usize>,
    pub mark: LastGoodMark,
    pub event: Option<EventCursor>,
    pub recent_through: Option<EventCursor>,
}

/// Where a panel's runs stand.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunStatus {
    pub policy: RefreshPolicy,
    pub generation: u64,
    pub queued: bool,
    /// Taken out of the full queue; queued again when there is room.
    pub deferred: bool,
    pub running: bool,
    /// The matching events dropped since the panel's last event run started.
    pub dropped: u32,
    pub last: Option<LastRun>,
    pub last_good: Option<LastGoodStatus>,
    /// The panel's stream, when its last good result asked for one. The scheduler knows no
    /// stream: it leaves this `None`, and the server fills it from the streams.
    pub stream: Option<StreamStatus>,
}

/// The approval of a panel's execution manifest.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustStatus {
    pub approved: bool,
    pub manifest_hash: String,
    pub origin: Option<Origin>,
    /// The space settings keys the manifest read whose values nobody approved.
    pub unapproved_settings: Vec<String>,
    /// The canonical manifest text; hashing it gives `manifest_hash`.
    pub manifest: String,
}

/// What the scheduler knows of one plugin panel.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginPanelStatus {
    pub panel: String,
    pub revision: u64,
    pub state: PanelState,
    pub plugin: PluginFacts,
    /// None while the parameters haven't resolved.
    pub params: Option<Vec<ResolvedParam>>,
    /// None while there is no manifest.
    pub trust: Option<TrustStatus>,
    /// None while no panel type has resolved.
    pub run: Option<RunStatus>,
    pub problem: Option<Problem>,
}

/// What a run request answers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refreshed {
    pub panel: String,
    pub revision: u64,
    pub generation: u64,
}

/// Why a run request was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshRefusal {
    Api(PanelApiError),
    NotPluginPanel,
    /// The space's settings and lockfile aren't read yet.
    Pending,
    Untrusted,
    /// The plugin or the lockfile stops the panel; the problem's message.
    PluginUnavailable(String),
    /// The parameters don't resolve; the problem's message.
    InvalidParams(String),
    FollowedInputRequired,
}

/// Why a plugin panel can't be created.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateRefusal {
    /// `plugin` or `params`.
    pub field: &'static str,
    pub message: String,
}

/// What a plugin panel's `panels` entry says of its current result, with no records.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnnouncedResult {
    pub result_id: u64,
    pub generation: u64,
    pub descriptor_hash: String,
    pub record_type: String,
    pub bytes: u64,
    pub records: u64,
    pub errors: u64,
    pub records_capped: bool,
    pub as_of_unix_ms: u64,
    pub finished_unix_ms: u64,
    /// A run after the result failed.
    pub failed: bool,
    pub stale: bool,
    pub target_generation: Option<u64>,
    pub fresh_publication: bool,
    /// The IDs of the target's kept later pages, oldest first. Evicted pages stay listed.
    pub later_pages: Vec<u64>,
    /// The selection the result was loaded for.
    pub subject: Option<Subject>,
    /// What the result of a local changes panel is a diff of.
    pub changes: Option<Box<ChangesSummary>>,
}

/// What a plugin panel's `panels` entry says of the panel, as the scheduler computes it. It shows
/// no queued or running run, so it changes only with a result, a mark, the trust or a problem.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PanelAnnouncement {
    pub panel: String,
    pub state: PanelState,
    /// The problem's, or the last failed run's, code and message.
    pub error: Option<(String, String)>,
    pub reference: String,
    pub policy: Option<RefreshPolicy>,
    pub manifest_hash: Option<String>,
    pub kind: Option<PanelKind>,
    pub result: Option<AnnouncedResult>,
    pub selection_empty: bool,
    /// The target generation of the failed run shown, while there is no result to announce
    /// (#425): what a Retry names to rerun exactly that failure.
    pub failed_generation: Option<u64>,
    /// The sources the panel's plugin declares, while nothing of the plugin's own stops the
    /// panel.
    pub(crate) sources: Option<PanelSources>,
    /// The worktree a local changes panel's `panel.json` names, and the one git reads for that
    /// name: `None` for the one the space's folder is in. Absent before the first read.
    pub(crate) worktree: Option<(String, Option<String>)>,
}

/// Why a result can't be handed out.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultRefusal {
    NotPluginPanel,
    /// The panel has no result, or another one, now.
    Gone,
}

/// What approving a panel's execution manifest would approve.
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestView {
    pub hash: String,
    /// The canonical manifest text.
    pub text: String,
    /// Whether any approval covers the hash.
    pub approved: bool,
    pub params: Vec<ResolvedParam>,
    pub unapproved: Vec<String>,
    /// The other panels of the space with the same hash, sorted.
    pub also: Vec<String>,
    /// Approving it counts for every space on this host, and then for no placed panel.
    pub every_space: bool,
}

/// Why a manifest can't be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestRefusal {
    NotPluginPanel,
    /// The panel has no manifest yet: the problem's message, or why it is still being read.
    NoManifest(String),
}

/// What a user's approval of a panel's manifest comes to.
#[derive(Debug, Clone, PartialEq)]
pub enum UserApproval {
    /// An approval already covers the hash; nothing is written.
    Already,
    /// Write this approval.
    Record(ManifestApproval),
}

/// What a user's approval of a View of the detail popup comes to.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum DetailApproval {
    /// An approval already covers it; nothing is written.
    Already,
    /// Write this approval, for the popup's space.
    Space(ManifestApproval),
    /// Write this approval, for every space on this host.
    EverySpace(PopupApproval),
}

/// Why a user's approval was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApproveRefusal {
    NotPluginPanel,
    NoManifest(String),
    /// The hash isn't known to be the panel's current manifest hash: it differs, or a change to
    /// the space's settings or lockfile is known and its read hasn't landed.
    Changed,
}

/// Why a plugin panel has no manifest while nothing stops it: the scheduler hasn't read what the
/// manifest is made of.
pub const MANIFEST_STILL_READING: &str = "its plugin and parameters are still being read";

/// Why the built-in Events panel has no manifest to show or approve.
const NO_MANIFEST_BUILT_IN: &str =
    "the built-in Events panel runs no code and has no execution manifest";

type Key = (SpaceId, String);

/// Whose target a run or a read means: the one shared by every viewer, one connection's, or the
/// explicit slot.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Audience {
    Shared,
    Client(ConnectionId),
    Explicit,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct TargetKey {
    panel: Key,
    audience: Audience,
}

impl TargetKey {
    fn shared(panel: &Key) -> Self {
        Self {
            panel: panel.clone(),
            audience: Audience::Shared,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub(super) struct TurnToken {
    instance: Instance,
    space: SpaceId,
    number: u64,
}

impl TurnToken {
    #[cfg(feature = "test-support")]
    pub(super) fn number(&self) -> u64 {
        self.number
    }
}

#[derive(Default)]
enum SelectionReadiness {
    #[default]
    Dirty,
    NotLoaded,
    Accepted(Option<SelectionBindings>),
    Ready(SelectionBindings),
    Closed,
}

struct SelectionScheduling {
    instance: Instance,
    pending: BTreeSet<ConnectionId>,
    connected: BTreeSet<ConnectionId>,
    newest_connection: Option<ConnectionId>,
    cache: DependentCache<LastGood>,
    /// The later pages of every target.
    pages: DependentCache<LastGood>,
    next_generation: u64,
}

/// An accepted projection whose outputs must precede dependent publication and dispatch.
/// A newer turn supersedes this receipt, even if it recovers the same input.
pub struct AcceptedSelectionTurn {
    token: TurnToken,
}

enum SlotState<T> {
    Unread,
    Missing,
    Loaded(T),
    Unusable(String),
}

struct FileSlot<T> {
    state: SlotState<T>,
    in_flight: bool,
    again: bool,
}

impl<T> FileSlot<T> {
    fn new(state: SlotState<T>) -> FileSlot<T> {
        FileSlot {
            state,
            in_flight: false,
            again: false,
        }
    }

    fn unread(&self) -> bool {
        matches!(self.state, SlotState::Unread)
    }
}

impl SpaceSched {
    /// Whether both files are as last read: no change is known whose read hasn't landed.
    fn inputs_current(&self) -> bool {
        !self.settings.in_flight && !self.lock.in_flight
    }

    /// Whether what the space's dependent panels show is passing: a selection turn hasn't
    /// been released yet, or a known change to its files is being read.
    fn selection_turning(&self) -> bool {
        matches!(
            self.selection,
            SelectionReadiness::Dirty | SelectionReadiness::Accepted(_)
        ) || !self.inputs_current()
    }
}

/// What a create promised: the panel's revision, the plugin it resolved and who made it.
#[derive(Clone)]
struct CreationMark {
    revision: u64,
    plugin_hash: String,
    origin: Origin,
}

/// What a runnable panel does when it is due.
enum LaunchKind {
    /// Runs the plugin's loader.
    Loader {
        loader: Arc<str>,
        time_limit_secs: u32,
        allowed_cli: Vec<String>,
        mcp_access: McpAccess,
        params_json: String,
        install: Arc<EventInstall>,
    },
    /// The built-in local changes panel: the server asks git about the space's folder, or the
    /// same one of another worktree.
    Changes(ChangesTarget),
    /// The built-in Events panel: reads the ring for `patterns` and keeps the last `keep`.
    Projection {
        patterns: Arc<[String]>,
        keep: usize,
    },
}

impl Launch {
    /// Whether a person can ask for this run or a later page of it: a projection follows the
    /// ring instead.
    fn on_request(&self) -> bool {
        matches!(
            self.kind,
            LaunchKind::Loader { .. } | LaunchKind::Changes(_)
        )
    }
}

/// What a panel does when it is due, once its evaluation is runnable.
struct Launch {
    descriptor: RunDescriptor,
    kind: LaunchKind,
    /// The panel's `on_event` triggers with their schemas loaded; empty for any other policy.
    triggers: Arc<[CompiledTrigger]>,
    /// The trigger topics in manifest order.
    declared: Arc<[String]>,
}

struct Evaluation {
    pending: bool,
    facts: PluginFacts,
    policy: Option<RefreshPolicy>,
    params: Option<Vec<ResolvedParam>>,
    manifest: Option<ExecutionManifest>,
    /// What the panel's approval is of: the manifest hash.
    hash: Option<String>,
    /// What the panel's run depends on: the manifest hash, and the hash of the kind it fills. A
    /// change to it re-runs the panel; the approval and the last good result follow `hash`.
    input: Option<String>,
    reads: Vec<String>,
    fill: Option<Arc<Kind>>,
    provider: Option<Arc<EventInstall>>,
    view_emitter: bool,
    approved: Option<Origin>,
    /// For a View of a detail popup whose approval counts for every space, the hash that
    /// approval is of.
    every_space: Option<String>,
    /// Whether that approval exists. `approved` can also come from one for this space alone.
    approved_everywhere: bool,
    /// Current resolved parameters for rechecking a missing-kind fallback. Present only if
    /// everything we could resolve still matches the last approved dependent manifest.
    fallback_params: Option<Vec<ResolvedParam>>,
    /// Resolved parameters of a missing external fill's retained result, if its other
    /// execution inputs still match. Authorization is checked against current trust.
    shared_fallback_params: Option<Vec<ResolvedParam>>,
    unapproved: Vec<String>,
    problem: Option<Problem>,
    launch: Option<Launch>,
    sources: Option<PanelSources>,
    page: TypePage,
}

/// The page of the panel's type, in the install that an evaluation chose.
enum TypePage {
    /// The settings or the lockfile weren't read yet.
    Unread,
    /// The plugin isn't installed or can't be used, or has no such type.
    Unresolved,
    None,
    Page(Arc<PluginPage>),
}

impl Evaluation {
    fn view_emitter(&self) -> Option<&Arc<EventInstall>> {
        self.provider.as_ref().filter(|_| self.view_emitter)
    }

    fn loader_install(&self) -> Option<&Arc<EventInstall>> {
        match &self.launch.as_ref()?.kind {
            LaunchKind::Loader { install, .. } if self.runnable() => Some(install),
            _ => None,
        }
    }

    /// What it says of the panel's page.
    fn page_panel(&self) -> PagePanel {
        let page = match &self.page {
            TypePage::Unread => None,
            // Whatever else is wrong too.
            TypePage::Unresolved if !self.pending => return PagePanel::Refused(None),
            TypePage::Unresolved => None,
            TypePage::None => return PagePanel::NoPage,
            TypePage::Page(page) => Some(Arc::clone(page)),
        };
        if self.pending {
            return PagePanel::Unsettled(page);
        }
        match (&self.problem, page) {
            (Some(problem), page) => match problem.code {
                ProblemCode::LockfileUnusable
                | ProblemCode::SettingsUnusable
                | ProblemCode::InvalidParams => PagePanel::Unsettled(page),
                _ => PagePanel::Refused(page),
            },
            (None, Some(page)) => PagePanel::Approved(page),
            // Only a type that resolved is without a problem.
            (None, None) => PagePanel::NoPage,
        }
    }

    fn runnable(&self) -> bool {
        !self.pending && self.problem.is_none() && self.launch.is_some()
    }

    /// Whether the panel also runs for a connection that has none of its keys selected: a page
    /// can offer something to select, where a kind's view would be empty.
    fn runs_unselected(&self) -> bool {
        !self.reads.is_empty() && self.manifest.as_ref().is_some_and(|manifest| manifest.page)
    }

    fn resolved_independent(&self) -> bool {
        self.hash.is_some() && self.reads.is_empty()
    }

    fn pending(reference: String) -> Evaluation {
        Evaluation {
            pending: true,
            facts: PluginFacts {
                reference,
                availability: None,
                scope: None,
                release: None,
                hash: None,
            },
            policy: None,
            params: None,
            manifest: None,
            hash: None,
            input: None,
            reads: Vec::new(),
            fill: None,
            provider: None,
            view_emitter: false,
            approved: None,
            every_space: None,
            approved_everywhere: false,
            fallback_params: None,
            shared_fallback_params: None,
            unapproved: Vec::new(),
            problem: None,
            launch: None,
            sources: None,
            page: TypePage::Unread,
        }
    }

    fn stopped(facts: PluginFacts, policy: Option<RefreshPolicy>, problem: Problem) -> Evaluation {
        Evaluation {
            pending: false,
            facts,
            policy,
            params: None,
            manifest: None,
            hash: None,
            input: None,
            reads: Vec::new(),
            fill: None,
            provider: None,
            view_emitter: false,
            approved: None,
            every_space: None,
            approved_everywhere: false,
            fallback_params: None,
            shared_fallback_params: None,
            unapproved: Vec::new(),
            problem: Some(problem),
            launch: None,
            sources: None,
            page: TypePage::Unread,
        }
    }
}

/// Whether `panel` names a private view of reviews.
pub(crate) fn is_reviews(panel: &str) -> bool {
    panel.starts_with(REVIEWS_HANDLE_PREFIX)
}

struct PriorManifest {
    manifest: ExecutionManifest,
    hash: String,
}

impl PriorManifest {
    /// Reconstruct the manifest using current facts wherever they can be resolved. Unavailable
    /// kinds are the only facts carried over, and this check never makes the loader runnable.
    fn fallback_params(
        &self,
        file: &PluginPanelFile,
        resolved: &Resolved<'_>,
        settings: SettingsInput<'_>,
        plugins: &[LoadedPlugin],
        lock: &LockInput<'_>,
        kinds: &KindIndex,
    ) -> Option<Vec<ResolvedParam>> {
        let resolution =
            resolve_params(&resolved.panel_type.params, &file.params, settings).ok()?;
        let space = &self.manifest.space;
        let kind_of = |reference| {
            find_kind(
                reference,
                (&resolved.plugin, resolved.install),
                space,
                plugins,
                lock,
                kinds,
            )
            .ok()
        };
        let mut candidate =
            ExecutionManifest::from_resolution(space, resolved, &resolution, &PanelKinds::none());
        candidate.kind = resolved
            .panel_type
            .kind
            .as_ref()
            .and_then(kind_of)
            .map(|kind| ManifestKind::of(&kind))
            .or_else(|| self.manifest.kind.clone());
        candidate.reads.clone_from(&self.manifest.reads);
        if let Some(reads) = &resolved.panel_type.reads {
            for (reference, prior) in reads.iter().zip(&mut candidate.reads) {
                if let Some(kind) = kind_of(reference) {
                    *prior = ManifestRead::reference(reference, &kind)?;
                }
            }
        }
        (candidate.manifest_hash() == self.hash).then_some(resolution.params)
    }
}

struct PanelSched {
    revision: u64,
    file: PluginPanelFile,
    eval: Option<Evaluation>,
    published_manifest: Option<PublishedManifest>,
    shared: TargetState,
    /// Once K2 identifies a reader, only an agreeing S1 turn can make it shared again.
    dependent: bool,
    /// The last approved manifest, also across a temporary kind resolution failure.
    approved_manifest: Option<PriorManifest>,
    /// What the panel was last approved to run, kept while it waits for another approval, so
    /// that an update of its plugin can be told from any other change (#527).
    in_use: Option<updated_panels::InUse>,
    selection_priority: Priority,
    explicit_incarnation: Option<SelectionIncarnation>,
    clients: BTreeMap<ConnectionId, TargetState>,
    explicit: Option<TargetState>,
    last_good: Option<LastGood>,
    /// Approval inputs for the retained shared result, not the latest evaluation.
    last_good_manifest: Option<PriorManifest>,
    prev_runnable_input: Option<String>,
    /// Admission of matching events: the last event run's start and the drops since.
    gate: EventGate,
    emit_bucket: Option<TokenBucket>,
    /// An Events panel's projection: wanted, or being made off the server loop.
    projection: ProjectionState,
    /// The worktrees a local changes panel's results were read in, the last one last: the name
    /// `panel.json` gave, and the path git lists for it, `None` for the space's own.
    worktrees: Vec<(String, Option<String>)>,
    /// The worktree whose last read failed, as `panel.json` names it, `None` being the space's
    /// folder, and why.
    failed_in: Option<(Option<String>, Option<String>)>,
    /// The folder its commands start in, for the reviews of another worktree.
    checkout: Option<Arc<Checkout>>,
}

/// The most worktrees a local changes panel is remembered to have read.
const READ_WORKTREES_MAX: usize = 16;

impl PanelSched {
    /// Whether it is a runnable Events panel.
    fn projects(&self) -> bool {
        self.eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| eval.launch.as_ref())
            .is_some_and(|launch| matches!(launch.kind, LaunchKind::Projection { .. }))
    }

    /// The path git lists for the worktree `panel.json` calls `name`, once it was read.
    fn worktree_named(&self, name: &str) -> Option<&Option<String>> {
        let mut known = self.worktrees.iter();
        known.find(|(known, _)| known == name).map(|(_, at)| at)
    }

    /// Notes the worktree the result `good` was read in.
    fn note_worktree(&mut self, good: &LastGood) {
        let launch = self.eval.as_ref().and_then(|eval| eval.launch.as_ref());
        let name = match launch.map(|launch| &launch.kind) {
            Some(LaunchKind::Changes(target)) => target.worktree.clone(),
            _ => None,
        };
        let (Some(name), Some(changes)) = (name, &good.changes) else {
            return;
        };
        self.worktrees.retain(|(known, _)| *known != name);
        self.worktrees.push((name, changes.head.worktree.clone()));
        if self.worktrees.len() > READ_WORKTREES_MAX {
            self.worktrees.remove(0);
        }
    }

    fn new(revision: u64, file: PluginPanelFile) -> PanelSched {
        PanelSched {
            revision,
            file,
            eval: None,
            published_manifest: None,
            shared: TargetState::default(),
            dependent: false,
            approved_manifest: None,
            in_use: None,
            selection_priority: Priority::Initial,
            explicit_incarnation: None,
            clients: BTreeMap::new(),
            explicit: None,
            last_good: None,
            last_good_manifest: None,
            prev_runnable_input: None,
            gate: EventGate::default(),
            emit_bucket: None,
            projection: ProjectionState::default(),
            worktrees: Vec::new(),
            failed_in: None,
            checkout: None,
        }
    }
}

impl PanelSched {
    fn runs_unselected(&self) -> bool {
        self.eval.as_ref().is_some_and(Evaluation::runs_unselected)
    }

    /// Whether `target` has no input: nothing is selected, and the panel needs something.
    fn lacks_input(&self, target: &TargetState) -> bool {
        let selection = target.selection.as_ref();
        selection.is_some_and(|context| context.state.is_empty()) && !self.runs_unselected()
    }
}

struct PublishedManifest {
    hash: String,
    identity: Arc<()>,
}

impl PanelSched {
    fn install_evaluation(&mut self, eval: Evaluation, inputs_current: bool) {
        self.eval = Some(eval);
        self.publish_manifest(inputs_current);
    }

    fn publish_manifest(&mut self, can_establish: bool) {
        if self.eval.as_ref().is_some_and(|eval| eval.pending) {
            return;
        }
        let hash = manifest_of(self).ok().map(|(_, _, hash)| hash);
        if self
            .published_manifest
            .as_ref()
            .map(|prior| prior.hash.as_str())
            != hash
        {
            // An installed change retires the old identity even if the other file is
            // still being read. Only a settled evaluation can establish a baseline.
            self.published_manifest =
                hash.filter(|_| can_establish)
                    .map(|hash| PublishedManifest {
                        hash: hash.to_owned(),
                        identity: Arc::new(()),
                    });
        }
    }

    /// Retires the identity an evaluation that isn't installed would replace.
    fn retire_changed_manifest(&mut self, eval: &Evaluation) {
        let hash = eval.manifest.as_ref().and(eval.hash.as_ref());
        if !eval.pending && self.published_manifest.as_ref().map(|prior| &prior.hash) != hash {
            self.published_manifest = None;
        }
    }

    fn manifest_identity(&self) -> Option<Arc<()>> {
        self.published_manifest
            .as_ref()
            .map(|prior| Arc::clone(&prior.identity))
    }
}

#[derive(Default)]
struct TargetState {
    generation: u64,
    queued: Option<Priority>,
    deferred: Option<Priority>,
    /// When the target joined its waiting priority, queued or deferred.
    stamp: u64,
    running: Option<RunTicket>,
    due: Option<Millis>,
    last: Option<LastRun>,
    ever_admitted: bool,
    /// The event the shared waiting run was admitted for.
    trigger: Option<TriggerEvent>,
    /// Whether the waiting run was admitted only automatically (its interval came round, or an
    /// event matched): such a run waits while its space is inactive. A request, a first load or
    /// a changed input clears it.
    automatic: bool,
    selection: Option<SelectionContext>,
    incarnation: Option<SelectionIncarnation>,
    effective_input: Option<Arc<str>>,
    /// Hidden while the turn is dirty or the reader's binding disagrees with S1.
    eligible: bool,
    /// The current turn permits a missing-kind view, but not a loader run.
    fallback: bool,
    /// A live view holds an ID, not a second owner of the retained text.
    drawn: Option<u64>,
    /// The draw predates a selection change or was attached from the cache.
    drawn_selection_stale: bool,
    fresh_result: Option<u64>,
    pages: TargetPages,
}

/// The panel revision, target generation and first result ID in a connection's offer.
type FirstPageOffer = (u64, u64, u64);

impl TargetState {
    /// The IDs of the later pages the target keeps under its current input, oldest first.
    fn later_page_ids(&self) -> Vec<u64> {
        self.pages
            .kept(self.effective_input.as_ref())
            .iter()
            .map(|entry| entry.result_id)
            .collect()
    }

    fn live_page(&self) -> Option<&PendingPage> {
        self.pages
            .live(self.generation, self.effective_input.as_ref())
    }

    /// The generation and input a run must carry to count: a live page run's own, else the
    /// target's.
    fn run_fence(&self) -> (u64, Option<&Arc<str>>) {
        match self.live_page() {
            Some(page) => (page.generation, Some(&page.input)),
            None => (self.generation, self.effective_input.as_ref()),
        }
    }

    fn waiting(&self) -> Option<Priority> {
        self.queued.or(self.deferred)
    }

    fn idle(&self) -> bool {
        self.waiting().is_none() && self.running.is_none()
    }

    /// Whether a refresh is waiting or running. A later page a client asked for isn't one; a
    /// background refresh's catch-up is.
    fn refreshing(&self) -> bool {
        !self.idle() && (self.live_page().is_none() || self.pages.restoring())
    }
}

impl ClientView {
    pub fn generation(&self) -> Option<u64> {
        match self {
            Self::Empty { generation } => *generation,
            Self::Eligible { status, .. } => Some(status.generation),
            _ => None,
        }
    }

    pub fn status(&self) -> Option<&RunStatus> {
        match self {
            Self::Eligible { status, .. } => Some(status),
            _ => None,
        }
    }

    pub fn result_id(&self) -> Option<u64> {
        match self {
            Self::Eligible { result_id, .. } => *result_id,
            _ => None,
        }
    }

    pub fn is_empty(&self) -> bool {
        matches!(self, Self::Empty { .. })
    }
}

impl ExplicitStatus {
    pub fn attempt(&self) -> Option<(u64, Option<&LastRun>)> {
        match self {
            Self::Attempt {
                generation, last, ..
            } => Some((*generation, last.as_ref())),
            _ => None,
        }
    }

    pub fn retained(&self) -> Option<(u64, RunOutcome)> {
        match self {
            Self::Retained {
                result_id, outcome, ..
            } => Some((*result_id, *outcome)),
            _ => None,
        }
    }
}

fn checked_id(next: &mut u64) -> Option<u64> {
    let id = *next;
    *next = id.checked_add(1)?;
    Some(id)
}

fn selection_input(selection: Option<&SelectionContext>) -> serde_json::Map<String, Value> {
    let state = selection.map(|selection| &selection.state);
    let last = selection.and_then(|selection| selection.last.as_ref());
    [
        ("state".to_owned(), json!(state)),
        ("last".to_owned(), json!(last)),
    ]
    .into_iter()
    .collect()
}

/// What a result of the run with this input is of: the followed values, not which of them was
/// set last. `None` when the run followed none.
fn subject(effective_input: &str) -> Option<Subject> {
    let input: Value = serde_json::from_str(effective_input).ok()?;
    let state = input.get("state")?.as_object()?;
    if state.is_empty() {
        return None;
    }
    let mut id = sha256_hex(&canonical_json(input.get("state")?));
    id.truncate(16);
    let mut values = state.values();
    let label = match (values.next(), values.next()) {
        (Some(value), None) => ref_label(value),
        _ => None,
    };
    Some(Subject {
        id,
        label: label.unwrap_or_default(),
        worktree: None,
    })
}

/// `<scope>#<id>` of a value that is a `Ref`.
fn ref_label(value: &Value) -> Option<String> {
    let field = |name| value.get(name)?.as_str();
    field("backend")?;
    field("site")?;
    Some(format!("{}#{}", field("scope")?, field("id")?))
}

fn effective_input(
    eval: &Evaluation,
    revision: u64,
    selection: Option<&SelectionContext>,
    page: Option<&str>,
) -> Option<Arc<str>> {
    let kind = eval.fill.as_ref().map(|kind| kind.kind_hash());
    // The local changes panel has no manifest: its digest stands for what it compares, and it follows
    // no selection.
    if let Some(LaunchKind::Changes(target)) = eval.launch.as_ref().map(|launch| &launch.kind) {
        let input = json!({
            "revision": revision,
            "digest": eval.hash,
            "kind": kind,
            "base": target.base.as_ref().map(BaseName::as_str),
            "worktree": target.worktree,
            "page": page,
        });
        return Some(Arc::from(canonical_json(&input)));
    }
    let manifest = eval.manifest.as_ref()?;
    let mut input = selection_input(selection);
    input.extend([
        ("revision".to_owned(), json!(revision)),
        ("manifest".to_owned(), json!(eval.hash)),
        ("kind".to_owned(), json!(kind)),
        ("params".to_owned(), json!(manifest.params)),
        ("page".to_owned(), json!(page)),
    ]);
    if let Some(provider) = eval.view_emitter() {
        let project = match &provider.scope {
            Scope::Host => None,
            Scope::Project(project) => Some(project),
        };
        input.insert(
            "view_provider".to_owned(),
            json!([
                project,
                provider.name,
                provider.release.to_string(),
                provider.hash
            ]),
        );
    }
    Some(Arc::from(canonical_json(&Value::Object(input))))
}

impl PanelSched {
    fn target(&self, audience: Audience) -> Option<&TargetState> {
        match audience {
            Audience::Shared => Some(&self.shared),
            Audience::Client(id) => self.clients.get(&id),
            Audience::Explicit => self.explicit.as_ref(),
        }
    }

    fn target_mut(&mut self, audience: Audience) -> Option<&mut TargetState> {
        match audience {
            Audience::Shared => Some(&mut self.shared),
            Audience::Client(id) => self.clients.get_mut(&id),
            Audience::Explicit => self.explicit.as_mut(),
        }
    }
}

/// Where an Events panel's projection stands. A request that comes while one is being made
/// sets `wanted`, so exactly one more is ordered when it lands.
#[derive(Default)]
struct ProjectionState {
    wanted: bool,
    /// The ticket of the projection being made.
    in_flight: Option<u64>,
}

impl ProjectionState {
    fn busy(&self) -> bool {
        self.wanted || self.in_flight.is_some()
    }
}

impl PanelSched {
    /// The panel's compiled triggers while it is runnable and declares any.
    fn listening(&self) -> Option<&[CompiledTrigger]> {
        if self.dependent {
            return None;
        }
        let launch = self
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())?
            .launch
            .as_ref()?;
        (!launch.triggers.is_empty()).then_some(&launch.triggers[..])
    }
}

struct SpaceSched {
    settings: FileSlot<SpaceSettings>,
    lock: FileSlot<PluginLock>,
    lock_accepted: bool,
    plugin_events: PluginEventTopics,
    panels: BTreeMap<String, PanelSched>,
    running: usize,
    marks: BTreeMap<String, CreationMark>,
    created: BTreeSet<String>,
    /// The hash of the settings.json bytes last applied, by a read or by a save.
    settings_hash: Option<ContentHash>,
    /// Where `pull_events` has read this space's ring to.
    events: TriggerCursor,
    /// The ring head at the last `pull_events`.
    ring_head: Option<EventCursor>,
    turn: u64,
    selection: SelectionReadiness,
    selection_loaded: bool,
}

/// What one run, or projection, was made from.
struct Ran {
    generation: u64,
    manifest_hash: String,
    effective_input: Option<Arc<str>>,
    subject: Option<Subject>,
    descriptor: Arc<RunDescriptor>,
    kind: Option<Arc<Kind>>,
    provider: Option<Arc<EventInstall>>,
    event: Option<EventCursor>,
    recent_through: Option<EventCursor>,
}

struct RunSlot {
    /// A local changes read: a pool of its own, of one, outside the engine's permits.
    local: bool,
    /// A long run ([`is_long_run`]): it has a permit of its own beside the engine's others, and
    /// takes one of its space's.
    long: bool,
    key: TargetKey,
    generation: u64,
    priority: Priority,
    /// The run's place in its priority, kept for an engine Busy push-back.
    stamp: u64,
    manifest_hash: String,
    descriptor: Arc<RunDescriptor>,
    kind: Option<Arc<Kind>>,
    provider: Option<Arc<EventInstall>>,
    /// Whether [`SchedulerEffect::Cancel`] went out for it.
    withdrawn: bool,
    /// The dispatched shared load's verified install, never renewed for this ticket.
    emitter_install: Option<Arc<EventInstall>>,
    /// The event the run was admitted for, kept for a push-back.
    trigger: Option<TriggerEvent>,
    recent_through: Option<EventCursor>,
    /// Whether the run was admitted only automatically, kept for a push-back.
    automatic: bool,
    revision: u64,
    incarnation: Option<SelectionIncarnation>,
    effective_input: Option<Arc<str>>,
    /// The cursor of a later page's run.
    page: Option<Arc<str>>,
    reply: Option<(Millis, TerminalReply)>,
}

impl RunSlot {
    fn ran(&self) -> Ran {
        Ran {
            generation: self.generation,
            manifest_hash: self.manifest_hash.clone(),
            effective_input: if self.key.audience == Audience::Shared && self.page.is_none() {
                self.effective_input.clone()
            } else {
                None
            },
            subject: self.effective_input.as_deref().and_then(subject),
            descriptor: Arc::clone(&self.descriptor),
            kind: self.kind.clone(),
            provider: self.provider.clone(),
            event: self.trigger.as_ref().map(|trigger| trigger.cursor),
            recent_through: self.recent_through,
        }
    }
}

enum TerminalReply {
    Finished(Box<ValidatedScheduledCompletion>),
    Busy,
    Skipped,
}

/// Why a run was admitted: automatic work (an interval came round, an event matched) waits
/// while its space is inactive; anything else is a request and runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Cause {
    /// A request: `refresh_panel`, a stream's reload, an approval, a first load, a changed input.
    Request,
    /// An interval or a matching event.
    Automatic,
}

/// Whose turn it is among the runs that share a permit.
#[derive(Debug, Default)]
struct Turns {
    /// Per priority, the space whose run of that priority went last: each priority rotates
    /// through the spaces on its own.
    cursors: [Option<SpaceId>; 3],
    /// Dispatches since the last initial load.
    since_initial: u32,
    /// Jumps since the last interval refresh.
    jumps_since_interval: u32,
}

/// The run scheduler. See the module docs.
pub struct Scheduler {
    limits: SchedulerLimits,
    timing: SchedulerTiming,
    spaces: BTreeMap<SpaceId, SpaceSched>,
    details: detail_modal::DetailModalTargets,
    /// The views behind Reviews, by handle.
    reviews: BTreeMap<SpaceId, BTreeMap<String, reviews::Reviews>>,
    /// The other worktrees that watched panels show and that have no view, and why.
    reviews_refused: BTreeMap<SpaceId, reviews::Refusals>,
    reviews_made: u64,
    /// The queued runs of each priority, by stamp; at most `queue_max` in all.
    queue: [BTreeMap<u64, TargetKey>; 3],
    /// The runs the full queue gave up, by stamp; each still waits at its own priority.
    deferred: BTreeMap<u64, TargetKey>,
    next_stamp: u64,
    turns: Turns,
    /// The turns among long runs, whose permit is their own: neither kind moves the other's.
    long_turns: Turns,
    running: BTreeMap<RunTicket, RunSlot>,
    /// Terminal replies held behind S1, in arrival order across all spaces.
    replied: Vec<RunTicket>,
    busy_until: Option<Millis>,
    /// As `busy_until`, for long runs alone.
    long_busy_until: Option<Millis>,
    next_ticket: u64,
    next_projection: u64,
    trust: HostTrustSnapshot,
    trust_accepted: bool,
    event_index: EventIndex,
    /// The kinds of the loaded plugins and the built-in kinds, as of `trust`.
    kinds: KindIndex,
    overlay: BTreeMap<String, ManifestApproval>,
    effects: Vec<SchedulerEffect>,
    /// The next result ID; counted from 1.
    next_result_id: u64,
    /// The Events panels with a projection wanted, ordered by the next `pump`.
    projections: BTreeSet<Key>,
    /// What each space's plugin panels last announced.
    announced: BTreeMap<SpaceId, BTreeMap<String, PanelAnnouncement>>,
    /// The spaces whose announcements changed since `take_wire_changes`.
    wire_changed: BTreeSet<SpaceId>,
    /// What the last `panels` sent to each connection offered of its space's dependent panels
    /// (see [`Scheduler::note_offered`]).
    client_announced: BTreeMap<ConnectionId, (SpaceId, BTreeMap<String, PanelAnnouncement>)>,
    /// The spaces where what the dependent panels show a selection client may have changed
    /// since it was last compared: a selection turn was released or closed, or a client target
    /// changed. `take_wire_changes` compares them.
    client_checks: BTreeSet<SpaceId>,
    /// The spaces of the last `take_wire_changes` where only these connections' views changed.
    client_changed: BTreeMap<SpaceId, Vec<ConnectionId>>,
    /// The spaces where a page run ended, or a pending page was dropped, since the last call to
    /// [`Scheduler::take_page_ends`].
    page_ends: BTreeSet<SpaceId>,
    /// The panels evaluated, or gone, since `take_page_panels`.
    page_checks: BTreeSet<Key>,
    /// The spaces whose plugin listing may have changed since `take_listing_changes`.
    listing_changed: BTreeSet<SpaceId>,
    /// Counts the changes of any space's settings.
    settings_turn: u64,
    /// The spaces nothing uses now: no terminal is listed in them, no client watches them, no
    /// MCP channel is bound to them and no subscription names them. Their interval and
    /// event-triggered runs wait (see [`Scheduler::set_active`]).
    inactive: BTreeSet<SpaceId>,
    selection: SelectionScheduling,
}

/// What a space with no plugin panels announces.
static NO_ANNOUNCEMENTS: BTreeMap<String, PanelAnnouncement> = BTreeMap::new();

fn not_absolute(space: &SpaceId) -> String {
    format!("the space {} is not an absolute folder", space.0)
}

fn lock_input(slot: &FileSlot<PluginLock>) -> LockInput<'_> {
    match &slot.state {
        SlotState::Loaded(lock) => LockInput::Loaded(lock),
        SlotState::Unusable(reason) => LockInput::Unusable(reason),
        SlotState::Unread | SlotState::Missing => LockInput::Missing,
    }
}

fn settings_input(slot: &FileSlot<SpaceSettings>) -> SettingsInput<'_> {
    match &slot.state {
        SlotState::Loaded(settings) => SettingsInput::Loaded(settings),
        SlotState::Unusable(reason) => SettingsInput::Unusable(reason),
        SlotState::Unread | SlotState::Missing => SettingsInput::Missing,
    }
}

fn view_provider(
    resolved: &Resolved<'_>,
    fill: Option<&Kind>,
    space: &SpaceId,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
) -> Option<(Arc<EventInstall>, bool)> {
    // An empty view delegates drawing to the record type and has no View actions.
    fill?.view()?.as_object().filter(|view| !view.is_empty())?;
    let reference = resolved.panel_type.kind.as_ref()?;
    if reference.plugin == "combine" {
        return None;
    }
    // Use the same major and scope as the kind resolver, not the winning event namespace
    // (which can choose a different major) or the plugin running the loader.
    let loaded = chosen_install(&reference.plugin, reference.major, &space.0, plugins)?;
    let plugin = usable_install(loaded, lock).ok()?;
    let install = &loaded.install;
    let emits = plugin
        .manifest
        .events
        .values()
        .any(|event| event.emitters.contains(&EventEmitter::View));
    Some((
        Arc::new(EventInstall {
            scope: install.scope.clone(),
            name: install.name.clone(),
            release: install.release,
            hash: install.hash.clone(),
        }),
        emits,
    ))
}

fn evaluate(
    space: &SpaceId,
    panel: &str,
    sp: &SpaceSched,
    entry: &PanelSched,
    trust: &HostTrustSnapshot,
    overlay: &BTreeMap<String, ManifestApproval>,
    kinds: &KindIndex,
) -> Evaluation {
    let file = &entry.file;
    if is_events_reference(&file.reference) {
        return evaluate_events(file);
    }
    if sp.settings.unread() || sp.lock.unread() {
        return Evaluation::pending(file.reference.to_string());
    }
    if is_changes_reference(&file.reference) {
        return evaluate_changes(file, settings_input(&sp.settings), kinds);
    }
    let lock = lock_input(&sp.lock);
    let resolved = match resolve(&file.reference, &space.0, &trust.plugins, &lock) {
        Ok(resolved) => resolved,
        Err(stopped) => {
            let (facts, problem) = *stopped;
            return Evaluation::stopped(facts, None, problem);
        }
    };
    let policy = Some(resolved.panel_type.refresh.clone());
    let settings = settings_input(&sp.settings);
    let (fill, reads) = resolved.panel_kinds(&space.0, &trust.plugins, &lock, kinds);
    let (provider, view_emitter) =
        view_provider(&resolved, fill.as_deref(), space, &trust.plugins, &lock)
            .map_or((None, false), |(install, emits)| (Some(install), emits));
    let view = TrustView {
        file: &trust.file,
        overlay,
    };
    let panel_kinds = match reads {
        Ok(reads) => PanelKinds {
            filled: fill.clone(),
            reads,
        },
        Err(problem) => {
            let fallback_params = entry.approved_manifest.as_ref().and_then(|prior| {
                prior.fallback_params(file, &resolved, settings, &trust.plugins, &lock, kinds)
            });
            let external_fill_missing = fill.is_none()
                && resolved.panel_type.kind.as_ref().is_some_and(|reference| {
                    reference.plugin != resolved.plugin.manifest.name
                        || reference.major != resolved.plugin.manifest.release.major
                });
            let shared_fallback_params = entry
                .last_good_manifest
                .as_ref()
                .filter(|_| external_fill_missing)
                .and_then(|prior| {
                    prior.fallback_params(file, &resolved, settings, &trust.plugins, &lock, kinds)
                });
            let mut stopped = Evaluation::stopped(resolved.facts, policy, problem);
            stopped.fallback_params = fallback_params;
            stopped.shared_fallback_params = shared_fallback_params;
            stopped.fill = fill;
            stopped.provider = provider;
            stopped.view_emitter = view_emitter;
            return stopped;
        }
    };
    let resolution = match resolve_params(&resolved.panel_type.params, &file.params, settings) {
        Ok(resolution) => resolution,
        Err(problem) => {
            let mut stopped = Evaluation::stopped(resolved.facts, policy, problem);
            stopped.fill = fill;
            stopped.provider = provider;
            stopped.view_emitter = view_emitter;
            return stopped;
        }
    };
    let manifest = &resolved.plugin.manifest;
    let unusable = |why: String| {
        Problem::new(
            ProblemCode::PluginUnavailable,
            format!(
                "{} {} can't be used: {why}",
                manifest.name, manifest.release
            ),
        )
    };
    let described = match &fill {
        Some(kind) => Ok(kind_descriptor(&manifest.name, kind)),
        None => panel_descriptor(
            &manifest.name,
            &resolved.panel_type_name,
            resolved.panel_type,
        )
        .map(RunDescriptor::Registry),
    };
    let descriptor = match described {
        Ok(descriptor) => descriptor,
        Err(error) => {
            let problem = unusable(error.detail);
            return Evaluation::stopped(resolved.facts, policy, problem);
        }
    };
    let (triggers, declared): (Arc<[CompiledTrigger]>, Arc<[String]>) =
        match &resolved.panel_type.refresh {
            RefreshPolicy::OnEvent { triggers } => match compile_triggers(triggers) {
                Ok(compiled) => (
                    compiled.into(),
                    triggers
                        .iter()
                        .map(|trigger| trigger.topic.clone())
                        .collect(),
                ),
                Err(error) => {
                    let problem = unusable(error.to_string());
                    return Evaluation::stopped(resolved.facts, policy, problem);
                }
            },
            _ => (Arc::from(Vec::new()), Arc::from(Vec::new())),
        };
    let Some(loader) = resolved.plugin.loaders.get(&resolved.panel_type.loader) else {
        let problem = unusable(format!(
            "its loader {} isn't in the approved copy",
            resolved.panel_type.loader
        ));
        return Evaluation::stopped(resolved.facts, policy, problem);
    };
    let execution =
        ExecutionManifest::from_resolution(&space.0, &resolved, &resolution, &panel_kinds);
    let hash = execution.manifest_hash();
    let input = input_hash(&hash, fill.as_ref().map(|kind| kind.kind_hash()));
    let reads = panel_kinds
        .reads
        .iter()
        .map(|read| match read {
            ManifestRead::Default { key } | ManifestRead::Reference { key, .. } => key.clone(),
        })
        .collect();
    let popup = panel.starts_with(combine_protocol::DETAIL_HANDLE_PREFIX);
    let every_space = popup
        .then(|| execution.every_space_hash(&resolved.panel_type.params))
        .flatten();
    let history = (!popup).then_some(panel);
    let everywhere = every_space
        .as_deref()
        .and_then(|hash| view.every_space_approval(hash));
    let approved =
        approval_of(&view, &execution, &hash, history, &resolution.params).or(everywhere);
    let problem = approved.is_none().then(|| Problem::untrusted(&hash));
    let install = Arc::new(EventInstall {
        name: resolved.install.name.clone(),
        scope: resolved.install.scope.clone(),
        release: resolved.install.release,
        hash: resolved.install.hash.clone(),
    });
    let sources = PanelSources {
        install: Arc::clone(&install),
        cli: manifest.capabilities.as_slice().into(),
        mcp: manifest.mcp_capabilities.as_slice().into(),
    };
    Evaluation {
        pending: false,
        facts: resolved.facts.clone(),
        policy,
        params: Some(resolution.params),
        unapproved: view.unapproved_settings(&execution),
        manifest: Some(execution),
        hash: Some(hash),
        input: Some(input),
        reads,
        fill,
        provider,
        view_emitter,
        approved,
        every_space,
        approved_everywhere: everywhere.is_some(),
        fallback_params: None,
        shared_fallback_params: None,
        problem,
        launch: Some(Launch {
            descriptor,
            kind: LaunchKind::Loader {
                loader: Arc::clone(loader),
                time_limit_secs: if popup {
                    TIME_LIMIT_DEFAULT_SECS
                } else {
                    resolved.panel_type.time_limit_secs
                },
                allowed_cli: manifest.capabilities.clone(),
                mcp_access: McpAccess::Declared(Arc::clone(&sources.mcp)),
                params_json: resolution.json,
                install,
            },
            triggers,
            declared,
        }),
        sources: Some(sources),
        page: TypePage::None,
    }
}

/// The page of the install that [`evaluate`] chose for the panel, from the same facts.
fn page_of(
    space: &SpaceId,
    id: &str,
    sp: &SpaceSched,
    panel: &PanelSched,
    trust: &HostTrustSnapshot,
) -> TypePage {
    let reference = &panel.file.reference;
    if id.starts_with('@') || is_built_in_reference(reference) {
        return TypePage::None;
    }
    if sp.settings.unread() || sp.lock.unread() {
        return TypePage::Unread;
    }
    // Which install is chosen doesn't depend on the lockfile, so one that can't be used hides no
    // update and no uninstall.
    let lock = match lock_input(&sp.lock) {
        LockInput::Unusable(_) => LockInput::Missing,
        lock => lock,
    };
    match resolve(reference, &space.0, &trust.plugins, &lock) {
        Ok(resolved) => match PluginPage::of(reference, &resolved) {
            Some(page) => TypePage::Page(Arc::new(page)),
            None => TypePage::None,
        },
        Err(_) => TypePage::Unresolved,
    }
}

fn approval_of(
    view: &TrustView<'_>,
    manifest: &ExecutionManifest,
    hash: &str,
    panel: Option<&str>,
    params: &[ResolvedParam],
) -> Option<Origin> {
    view.approval(hash)
        .or_else(|| view.value_derived_approval(manifest, panel, params))
}

fn shared_kind_fallback_approved(
    view: &TrustView<'_>,
    panel: &PanelSched,
    id: &str,
    eval: &Evaluation,
) -> bool {
    let Some(((prior, good), params)) = panel
        .last_good_manifest
        .as_ref()
        .zip(panel.last_good.as_ref())
        .zip(eval.shared_fallback_params.as_ref())
    else {
        return false;
    };
    is_kind_missing(eval)
        && good.manifest_hash == prior.hash
        && approval_of(view, &prior.manifest, &prior.hash, Some(id), params).is_some()
}

const BASE_SHOWN_CHARS: usize = 80;

/// What a `git.base` that names nothing to compare with reads as, its value cut short.
fn not_a_base(value: &Value) -> String {
    let cut = |text: &str| match text.char_indices().nth(BASE_SHOWN_CHARS) {
        Some((end, _)) => format!("{}…", &text[..end]),
        None => text.to_owned(),
    };
    let shown = match value {
        Value::String(text) => Value::from(cut(text)).to_string(),
        other => cut(&other.to_string()),
    };
    format!("{shown} isn't a branch or commit.")
}

/// What the space compares with: its `git.base`, `None` for the automatic one.
fn changes_base(settings: SettingsInput<'_>) -> Result<Option<BaseName>, Problem> {
    let typed = match settings {
        SettingsInput::Loaded(loaded) => loaded.values.get(BASE_SETTING),
        _ => None,
    };
    let resolution = match resolve_params(&changes_base_schema(), &BTreeMap::new(), settings) {
        Ok(resolution) => resolution,
        Err(mut problem) => {
            if let Some(value) = typed.filter(|_| problem.code == ProblemCode::InvalidParams) {
                problem.message = not_a_base(value);
            }
            return Err(problem);
        }
    };
    let text = resolution
        .params
        .iter()
        .find(|param| param.name == "base")
        .and_then(|param| param.value.as_str())
        .unwrap_or_default();
    BaseName::parse(text).map_err(|NotABase| Problem {
        code: ProblemCode::InvalidParams,
        message: not_a_base(&Value::from(text)),
        param: None,
        level: Some(ParamLevel::Setting),
        setting: Some(BASE_SETTING.to_owned()),
    })
}

fn evaluate_changes(
    file: &PluginPanelFile,
    settings: SettingsInput<'_>,
    kinds: &KindIndex,
) -> Evaluation {
    let facts = changes_facts();
    let stopped = |problem| Evaluation::stopped(changes_facts(), None, problem);
    let params = match resolve_params(
        &changes_param_schema(),
        &file.params,
        SettingsInput::Missing,
    ) {
        Ok(resolution) => resolution.params,
        Err(problem) => return stopped(problem),
    };
    let worktree = match changes_worktree(&file.params) {
        Ok(worktree) => worktree,
        Err(problem) => return stopped(problem),
    };
    let base = match changes_base(settings) {
        Ok(base) => base,
        Err(problem) => return stopped(problem),
    };
    let Some(kind) = kinds.built_in(1, "diff") else {
        return stopped(Problem::new(
            ProblemCode::PluginUnavailable,
            "the built-in diff kind isn't available".to_owned(),
        ));
    };
    let target = ChangesTarget { worktree, base };
    let digest = changes_digest(&target);
    Evaluation {
        pending: false,
        facts,
        policy: Some(RefreshPolicy::Manual),
        hash: Some(digest.clone()),
        input: Some(digest),
        launch: Some(Launch {
            descriptor: kind_descriptor("combine", &kind),
            kind: LaunchKind::Changes(target),
            triggers: Arc::from([]),
            declared: Arc::from([]),
        }),
        fill: Some(kind),
        params: Some(params),
        ..Evaluation::pending(String::new())
    }
}

/// The built-in Events panel: runnable as soon as its params are valid, with no plugin, no
/// manifest and no approval. Its hash slot holds the params digest.
fn evaluate_events(file: &PluginPanelFile) -> Evaluation {
    let facts = events_facts();
    let resolution =
        match resolve_params(&events_param_schema(), &file.params, SettingsInput::Missing) {
            Ok(resolution) => resolution,
            Err(problem) => return Evaluation::stopped(facts, None, problem),
        };
    let value_of = |name: &str| {
        resolution
            .params
            .iter()
            .find(|param| param.name == name)
            .map(|param| &param.value)
    };
    let patterns = value_of("topics")
        .and_then(|value| value.as_str())
        .and_then(|text| parse_topics_param(text).ok());
    let (Some(patterns), Some(keep)) = (patterns, value_of("keep").and_then(|v| v.as_u64())) else {
        let problem = Problem {
            code: ProblemCode::InvalidParams,
            message: TOPICS_REFUSAL.to_owned(),
            param: Some("topics".to_owned()),
            level: Some(ParamLevel::Panel),
            setting: None,
        };
        return Evaluation::stopped(facts, None, problem);
    };
    let triggers: Vec<EventTrigger> = patterns
        .iter()
        .map(|topic| EventTrigger {
            topic: topic.clone(),
            schema: None,
        })
        .collect();
    let compiled = match compile_triggers(&triggers) {
        Ok(compiled) => compiled,
        Err(error) => {
            let problem = Problem::new(ProblemCode::PluginUnavailable, error.to_string());
            return Evaluation::stopped(facts, None, problem);
        }
    };
    let descriptor = match events_descriptor() {
        Ok(descriptor) => descriptor,
        Err(error) => {
            let problem = Problem::new(ProblemCode::PluginUnavailable, error.detail);
            return Evaluation::stopped(facts, None, problem);
        }
    };
    Evaluation {
        pending: false,
        facts,
        policy: Some(RefreshPolicy::OnEvent {
            triggers: triggers.into(),
        }),
        params: Some(resolution.params),
        manifest: None,
        hash: Some(events_params_digest(&resolution.json)),
        input: Some(events_params_digest(&resolution.json)),
        reads: Vec::new(),
        fill: None,
        provider: None,
        view_emitter: false,
        approved: None,
        every_space: None,
        approved_everywhere: false,
        fallback_params: None,
        shared_fallback_params: None,
        unapproved: Vec::new(),
        problem: None,
        launch: Some(Launch {
            descriptor: RunDescriptor::Registry(descriptor),
            kind: LaunchKind::Projection {
                keep: usize::try_from(keep).unwrap_or(usize::MAX),
                patterns: Arc::from(patterns.clone()),
            },
            triggers: compiled.into(),
            declared: Arc::from(patterns),
        }),
        sources: None,
        page: TypePage::None,
    }
}

/// Why an Events panel's `topics` is refused.
const TOPICS_REFUSAL: &str = "topics must be 1 to 16 topics separated by single spaces, each a built-in topic, an agent/<name> topic, or a prefix of them ending in .* or /*";

type SelectionInputs<'a> = (Option<LockInput<'a>>, &'a HostTrustSnapshot, &'a KindIndex);

impl Scheduler {
    /// The start of the title of the issue or pull request `reference` names, from the newest of
    /// the space's kept results that holds it, later pages included. It looks once into each
    /// result, however many records it has.
    pub fn item_title<'a>(&'a self, space: &'a SpaceId, reference: &Value) -> Option<&'a str> {
        if reference.is_null() {
            return None;
        }
        let digest = ref_digest(reference);
        let shared = self.spaces.get(space).into_iter().flat_map(|sched| {
            let panels = sched.panels.values();
            panels.filter_map(|panel| panel.last_good.as_ref())
        });
        shared
            .chain(self.selection.cache.of_space(space))
            .chain(self.selection.pages.of_space(space))
            .filter_map(|good| Some((good.result_id, good.row_titles.as_ref()?.of(&digest)?)))
            .max_by_key(|(id, _)| *id)
            .map(|(_, title)| title)
    }

    /// The same from the row it was chosen in, of a first or a later page. `None` when the
    /// result is gone or its row names something else.
    pub fn row_title(&self, space: &SpaceId, row: &ChosenIn, reference: &Value) -> Option<&str> {
        let (panel, result_id) = (row.panel.as_str(), row.result_id);
        let shared = self
            .spaces
            .get(space)
            .and_then(|sched| sched.panels.get(panel)?.last_good.as_ref())
            .filter(|good| good.result_id == result_id);
        let good = shared.or_else(|| {
            let kept = [&self.selection.cache, &self.selection.pages];
            kept.into_iter()
                .find_map(|cache| cache.get_by_id(space, panel, result_id))
                .map(|kept| &kept.value)
        })?;
        good.row_titles
            .as_ref()?
            .at(usize::from(row.row), &ref_digest(reference))
    }

    pub fn is_dependent(&self, space: &SpaceId, panel: &str) -> bool {
        self.panel(&(space.clone(), panel.to_owned()))
            .is_some_and(|panel| panel.dependent)
    }

    pub fn selection_spaces(&self) -> Vec<SpaceId> {
        self.spaces.keys().cloned().collect()
    }

    pub fn selection_dirty(&self, space: &SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|sp| matches!(sp.selection, SelectionReadiness::Dirty))
    }

    pub fn selection_ready(&self, space: &SpaceId) -> bool {
        self.selection_bindings(space).is_some()
    }

    pub fn selection_loaded(&self, space: &SpaceId) -> bool {
        self.spaces.get(space).is_some_and(|sp| sp.selection_loaded)
    }

    #[cfg(feature = "test-support")]
    pub fn has_run_ticket(&self, ticket: RunTicket) -> bool {
        self.running.contains_key(&ticket)
    }

    /// A scheduler with no spaces, no installs and nothing approved.
    pub fn new_selection_aware(
        settings: SchedulerSettings,
        client_cache_limits: DependentCacheLimits,
    ) -> Scheduler {
        Scheduler {
            limits: settings.limits,
            timing: settings.timing,
            spaces: BTreeMap::new(),
            details: detail_modal::DetailModalTargets::default(),
            reviews: BTreeMap::new(),
            reviews_refused: BTreeMap::new(),
            reviews_made: 0,
            queue: [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()],
            deferred: BTreeMap::new(),
            next_stamp: 1,
            turns: Turns::default(),
            long_turns: Turns::default(),
            running: BTreeMap::new(),
            replied: Vec::new(),
            busy_until: None,
            long_busy_until: None,
            next_ticket: 1,
            next_projection: 1,
            trust: HostTrustSnapshot::missing(),
            trust_accepted: false,
            event_index: EventIndex::default(),
            kinds: KindIndex::new(),
            overlay: BTreeMap::new(),
            effects: Vec::new(),
            next_result_id: 1,
            projections: BTreeSet::new(),
            announced: BTreeMap::new(),
            wire_changed: BTreeSet::new(),
            client_announced: BTreeMap::new(),
            client_checks: BTreeSet::new(),
            client_changed: BTreeMap::new(),
            page_ends: BTreeSet::new(),
            page_checks: BTreeSet::new(),
            listing_changed: BTreeSet::new(),
            settings_turn: 0,
            inactive: BTreeSet::new(),
            selection: SelectionScheduling {
                instance: Instance(Arc::new(())),
                pending: BTreeSet::new(),
                connected: BTreeSet::new(),
                newest_connection: None,
                cache: DependentCache::new(client_cache_limits),
                pages: DependentCache::new(client_cache_limits),
                next_generation: 1,
            },
        }
    }

    pub fn publication_context<'a>(
        bus: &'a mut EventBus,
        wall: u64,
        reserve_epoch: &'a mut dyn FnMut() -> Option<u64>,
    ) -> PublicationContext<'a> {
        PublicationContext {
            bus,
            wall,
            reserve_epoch,
        }
    }

    /// Records transports in core allocation order, before their roles are known.
    pub fn observe_selection_transport(&mut self, id: ConnectionId) -> bool {
        let selection = &mut self.selection;
        if selection
            .newest_connection
            .is_some_and(|newest| id <= newest)
        {
            return false;
        }
        selection.newest_connection = Some(id);
        selection.pending.insert(id)
    }

    /// The first successful layout watch establishes app membership. Activation order need
    /// not be allocation order; an observed ID can be consumed only once.
    pub fn activate_selection_transport(&mut self, id: ConnectionId) -> bool {
        let selection = &mut self.selection;
        if !selection.pending.remove(&id) {
            return false;
        }
        selection.connected.insert(id);
        self.invalidate_all_selection();
        true
    }

    /// Convenience for core callers that already know the transport is an app.
    pub fn connect_selection(&mut self, id: ConnectionId) -> bool {
        self.observe_selection_transport(id) && self.activate_selection_transport(id)
    }

    pub(super) fn selection_connected(&self, id: ConnectionId) -> bool {
        self.selection.connected.contains(&id)
    }

    /// Whether any app is connected.
    pub(super) fn app_connected(&self) -> bool {
        !self.selection.connected.is_empty()
    }

    pub(super) fn selection_connections(&self) -> impl Iterator<Item = ConnectionId> + '_ {
        self.selection.connected.iter().copied()
    }

    pub(super) fn disconnect_selection(&mut self, id: ConnectionId) {
        self.client_announced.remove(&id);
        self.selection.pending.remove(&id);
        if !self.selection.connected.remove(&id) {
            return;
        }
        self.invalidate_all_selection();
        for panel in self.all_keys() {
            self.remove_target(&TargetKey {
                panel,
                audience: Audience::Client(id),
            });
        }
        self.withdraw_stale();
    }

    /// Call before an S1-only mutation of the panel store (listing, reads and writes).
    pub fn invalidate_selection(&mut self, space: &SpaceId) {
        self.mark_selection_dirty(space);
    }

    fn invalidate_all_selection(&mut self) {
        for space in self.spaces.keys().cloned().collect::<Vec<_>>() {
            self.invalidate_selection(&space);
        }
    }

    pub(super) fn mark_selection_dirty(&mut self, space: &SpaceId) -> Option<TurnToken> {
        let instance = self.selection.instance.clone();
        let state = self.spaces.get_mut(space)?;
        if matches!(state.selection, SelectionReadiness::Closed) {
            return None;
        }
        let Some(next) = state.turn.checked_add(1) else {
            self.close_selection(space);
            self.exhausted("selection turn");
            return None;
        };
        state.turn = next;
        state.selection = SelectionReadiness::Dirty;
        Some(TurnToken {
            instance,
            space: space.clone(),
            number: next,
        })
    }

    /// Retires dependent work on teardown without changing independent work.
    pub fn close_selection(&mut self, space: &SpaceId) {
        if let Some(sp) = self.spaces.get_mut(space) {
            sp.selection = SelectionReadiness::Closed;
        }
        self.client_checks.insert(space.clone());
        for panel in self.keys_of(space) {
            self.remove_dependent_targets(&panel);
        }
        self.withdraw_stale();
    }

    fn exhausted(&mut self, counter: &str) {
        self.effects.push(SchedulerEffect::Log(format!(
            "scheduler {counter} exhausted"
        )));
    }

    #[cfg(feature = "test-support")]
    pub fn seed_selection_counters(&mut self, space: &SpaceId, turn: u64, next_generation: u64) {
        if let Some(sp) = self.spaces.get_mut(space) {
            sp.turn = sp.turn.max(turn);
            self.selection.next_generation = self.selection.next_generation.max(next_generation);
        }
    }

    #[cfg(feature = "test-support")]
    pub fn seed_run_counters(&mut self, ticket: u64, stamp: u64, projection: u64, result: u64) {
        self.next_ticket = self.next_ticket.max(ticket);
        self.next_stamp = self.next_stamp.max(stamp);
        self.next_projection = self.next_projection.max(projection);
        self.next_result_id = self.next_result_id.max(result);
    }

    fn allocate_generation(&mut self) -> Option<u64> {
        let next = checked_id(&mut self.selection.next_generation);
        if next.is_none() {
            self.exhausted("generation");
        }
        next
    }

    /// Says which spaces are in use; every other space the scheduler holds is inactive. An
    /// inactive space admits no interval run and no event-triggered run: each panel keeps its
    /// due time, and its events wait unread in the bus. Once the space is active again, a panel
    /// whose time passed runs once, and the events that came meanwhile are read. A refresh, an
    /// approval, a first load and a changed input still run.
    pub fn set_active(&mut self, active: &BTreeSet<SpaceId>) {
        self.inactive = self
            .spaces
            .keys()
            .filter(|space| !active.contains(*space))
            .cloned()
            .collect();
        // Automatic runs handed to the engine but maybe not started are withdrawn, as for a
        // changed input: one the engine hasn't started comes back skipped and waits again,
        // held, at its place; one already going finishes.
        for (ticket, slot) in self.running.iter_mut() {
            if slot.automatic
                && !slot.withdrawn
                && slot.reply.is_none()
                && self.inactive.contains(&slot.key.panel.0)
            {
                slot.withdrawn = true;
                self.effects.push(SchedulerEffect::Cancel(*ticket));
            }
        }
        // A staged first page would be old by the time the space is used again.
        let restoring: Vec<TargetKey> = self
            .all_keys()
            .into_iter()
            .filter(|panel| self.inactive.contains(&panel.0))
            .flat_map(|panel| self.target_keys(&panel).collect::<Vec<_>>())
            .filter(|key| {
                self.target(key)
                    .is_some_and(|target| target.pages.restoring())
            })
            .collect();
        for key in restoring {
            self.restart_restore(&key);
        }
    }

    /// The spaces whose interval and event-triggered runs wait.
    pub fn inactive(&self) -> &BTreeSet<SpaceId> {
        &self.inactive
    }

    /// What the caller is to do now; empties the list. Every run in flight that its panel no
    /// longer waits on is withdrawn here, once.
    pub fn drain_effects(&mut self) -> Vec<SchedulerEffect> {
        self.withdraw_stale();
        std::mem::take(&mut self.effects)
    }

    /// Withdraws each run in flight that isn't its panel's current one: the panel is gone, has
    /// a newer run or request, or its generation moved on (it stopped being runnable, or its
    /// manifest changed), or it is a private page whose offered draw or tail was evicted.
    fn withdraw_stale(&mut self) {
        self.drop_unbased_detail_pages();
        for slot in self.running.values_mut() {
            if slot.emitter_install.is_some()
                && self
                    .spaces
                    .get(&slot.key.panel.0)
                    .and_then(|sp| sp.panels.get(&slot.key.panel.1))
                    .and_then(|panel| panel.eval.as_ref())
                    .and_then(Evaluation::loader_install)
                    != slot.emitter_install.as_ref()
            {
                slot.emitter_install = None;
            }
        }
        let stale: Vec<RunTicket> = self
            .running
            .iter()
            .filter(|(ticket, slot)| {
                (slot.reply.is_some() || !slot.withdrawn) && !self.current(slot, **ticket)
            })
            .map(|(ticket, _)| *ticket)
            .collect();
        for ticket in stale {
            if self
                .running
                .get(&ticket)
                .is_some_and(|slot| slot.reply.is_some())
            {
                if let Some(slot) = self.free_ticket(ticket) {
                    self.holds(&slot, ticket);
                }
                continue;
            }
            if let Some(slot) = self.running.get_mut(&ticket) {
                slot.withdrawn = true;
            }
            self.effects.push(SchedulerEffect::Cancel(ticket));
        }
    }

    /// Whether `ticket` is the run its panel waits on, at the panel's generation.
    fn current(&self, slot: &RunSlot, ticket: RunTicket) -> bool {
        let Some(panel) = self.panel(&slot.key.panel) else {
            return false;
        };
        let Some(target) = panel.target(slot.key.audience) else {
            return false;
        };
        let (generation, input) = target.run_fence();
        target.running == Some(ticket)
            && generation == slot.generation
            && (panel.revision == slot.revision
                && panel.eval.as_ref().and_then(|eval| eval.hash.as_deref())
                    == Some(&slot.manifest_hash)
                && target.incarnation == slot.incarnation
                && input == slot.effective_input.as_ref())
    }

    fn panel(&self, key: &Key) -> Option<&PanelSched> {
        self.spaces
            .get(&key.0)?
            .panels
            .get(&key.1)
            .or_else(|| self.details.entries.get(key).map(|detail| &detail.panel))
    }

    fn panel_mut(&mut self, key: &Key) -> Option<&mut PanelSched> {
        if let Some(detail) = self.details.entries.get_mut(key) {
            return Some(&mut detail.panel);
        }
        self.spaces.get_mut(&key.0)?.panels.get_mut(&key.1)
    }

    fn target(&self, key: &TargetKey) -> Option<&TargetState> {
        self.panel(&key.panel)?.target(key.audience)
    }

    fn target_mut(&mut self, key: &TargetKey) -> Option<&mut TargetState> {
        self.panel_mut(&key.panel)?.target_mut(key.audience)
    }

    fn target_keys(&self, key: &Key) -> impl Iterator<Item = TargetKey> + '_ {
        let panel = self.panel(key);
        let shared = panel
            .filter(|panel| !panel.dependent)
            .map(|_| Audience::Shared);
        let clients = panel
            .into_iter()
            .flat_map(|panel| panel.clients.keys().copied().map(Audience::Client));
        let explicit = panel
            .and_then(|panel| panel.explicit.as_ref())
            .map(|_| Audience::Explicit);
        let key = key.clone();
        shared
            .into_iter()
            .chain(clients)
            .chain(explicit)
            .map(move |audience| TargetKey {
                panel: key.clone(),
                audience,
            })
    }

    fn fence_target(&mut self, key: &TargetKey) {
        self.unqueue(key);
        let mut ended = false;
        if let Some(target) = self.target_mut(key) {
            target.running = None;
            target.fresh_result = None;
            target.due = None;
            target.trigger = None;
            ended = target.pages.cancel_pending();
        }
        if ended {
            self.page_ends.insert(key.panel.0.clone());
        }
    }

    fn remove_target(&mut self, key: &TargetKey) {
        self.drop_pages(key);
        self.fence_target(key);
        if let Some(panel) = self.panel_mut(&key.panel) {
            match key.audience {
                Audience::Shared => panel.shared = TargetState::default(),
                Audience::Client(connection) => {
                    panel.clients.remove(&connection);
                }
                Audience::Explicit => panel.explicit = None,
            }
        }
    }

    fn remove_dependent_targets(&mut self, key: &Key) {
        let keys: Vec<_> = self
            .target_keys(key)
            .filter(|key| key.audience != Audience::Shared)
            .collect();
        for target in keys {
            self.remove_target(&target);
        }
        if let Some(panel) = self.panel_mut(key) {
            panel.explicit_incarnation = None;
        }
    }

    fn purge_dependent(&mut self, key: &Key) {
        let ids = self.selection.cache.purge_panel(&key.0, &key.1);
        self.withdraw_draws(&ids);
        self.selection.pages.purge_panel(&key.0, &key.1);
    }

    fn withdraw_draws(&mut self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        for (space, sp) in &mut self.spaces {
            for panel in sp.panels.values_mut() {
                for target in panel.clients.values_mut() {
                    if target.drawn.is_some_and(|id| ids.contains(&id)) {
                        target.drawn = None;
                        target.fresh_result = None;
                        self.wire_changed.insert(space.clone());
                    }
                }
            }
        }
        for detail in self.details.entries.values_mut() {
            if let Some(target) = detail.panel.clients.get_mut(&detail.owner) {
                if target.drawn.is_some_and(|id| ids.contains(&id)) {
                    target.drawn = None;
                    target.fresh_result = None;
                }
            }
        }
    }

    fn reuse_for_view(&mut self, key: &TargetKey) {
        if !matches!(key.audience, Audience::Client(_)) {
            return;
        }
        let Some(target) = self.target(key) else {
            return;
        };
        let selection = &self.selection;
        let Some(input) = &target.effective_input else {
            return;
        };
        let (space, panel) = &key.panel;
        if target
            .drawn
            .is_some_and(|id| selection.cache.get(space, panel, input, id).is_some())
        {
            return;
        }
        if let Some(id) = selection
            .cache
            .newest(space, panel, input)
            .map(|hit| hit.result_id)
        {
            if let Some(target) = self.target_mut(key) {
                target.drawn = Some(id);
                target.drawn_selection_stale = true;
                target.fresh_result = None;
            }
        }
    }

    fn keys_of(&self, space: &SpaceId) -> Vec<Key> {
        self.spaces.get(space).map_or_else(Vec::new, |sp| {
            sp.panels
                .keys()
                .map(|id| (space.clone(), id.clone()))
                .collect()
        })
    }

    fn all_keys(&self) -> Vec<Key> {
        self.spaces
            .iter()
            .flat_map(|(space, sp)| sp.panels.keys().map(|id| (space.clone(), id.clone())))
            .collect()
    }

    /// Starts to track a space and asks for its two files. A space whose ID isn't an absolute
    /// path has no files to read: its lockfile and settings are unusable, so every plugin panel
    /// in it stops. Doing it again changes nothing.
    pub fn add_space(&mut self, space: &SpaceId) {
        if self.spaces.contains_key(space) {
            return;
        }
        let readable = Path::new(&space.0).is_absolute();
        let (settings, lock) = if readable {
            let mut settings = FileSlot::new(SlotState::Unread);
            let mut lock = FileSlot::new(SlotState::Unread);
            settings.in_flight = true;
            lock.in_flight = true;
            self.effects.push(SchedulerEffect::ReadSpaceFile {
                space: space.clone(),
                file: SpaceFile::Settings,
            });
            self.effects.push(SchedulerEffect::ReadSpaceFile {
                space: space.clone(),
                file: SpaceFile::Lock,
            });
            (settings, lock)
        } else {
            (
                FileSlot::new(SlotState::Unusable(not_absolute(space))),
                FileSlot::new(SlotState::Unusable(not_absolute(space))),
            )
        };
        self.spaces.insert(
            space.clone(),
            SpaceSched {
                settings,
                lock,
                lock_accepted: false,
                plugin_events: if readable {
                    PluginEventTopics::default()
                } else {
                    self.event_index.project(None, LockInput::Missing)
                },
                panels: BTreeMap::new(),
                running: 0,
                marks: BTreeMap::new(),
                created: BTreeSet::new(),
                settings_hash: None,
                events: TriggerCursor::default(),
                ring_head: None,
                turn: 0,
                selection: SelectionReadiness::default(),
                selection_loaded: false,
            },
        );
        self.listing_changed.insert(space.clone());
    }

    /// Readers keep the last accepted projection throughout a lockfile reread.
    pub fn plugin_events(&self, space: &SpaceId) -> Option<&PluginEventTopics> {
        self.spaces.get(space).map(|sp| &sp.plugin_events)
    }

    pub(crate) fn plugin_events_loading(&self, space: &SpaceId) -> bool {
        !self.trust_accepted || self.spaces.get(space).is_none_or(|sp| sp.lock.in_flight)
    }

    pub(crate) fn authorize_loader_event(
        &mut self,
        ticket: RunTicket,
        topic: &str,
        now: Millis,
    ) -> Result<LoaderEventAdmission, LoaderEmitError> {
        use LoaderEmitError::*;
        let slot = self.running.get(&ticket).ok_or(StaleRun)?;
        if slot.withdrawn || slot.reply.is_some() || !self.current(slot, ticket) {
            return Err(StaleRun);
        }
        if slot.key.audience != Audience::Shared {
            return Err(ClientDependent);
        }
        // The view beside local changes is private, and publishes nothing.
        if is_reviews(&slot.key.panel.1) {
            return Err(ForbiddenTopic);
        }
        let install = slot.emitter_install.as_ref().ok_or(StaleRun)?;
        let (space, id) = &slot.key.panel;
        if self.plugin_events_loading(space) {
            return Err(StaleRun);
        }
        let sp = self.spaces.get_mut(space).ok_or(StaleRun)?;
        let panel = sp.panels.get_mut(id).ok_or(StaleRun)?;
        if sp.settings.in_flight
            || panel.dependent
            || panel.eval.as_ref().and_then(Evaluation::loader_install) != Some(install)
        {
            return Err(StaleRun);
        }
        let declaration = sp
            .plugin_events
            .declarations
            .get(topic)
            .ok_or(UnknownTopic)?;
        if &declaration.install != install || !declaration.emitters.contains(&EventEmitter::Loader)
        {
            return Err(ForbiddenTopic);
        }
        if !panel
            .emit_bucket
            .get_or_insert_with(|| TokenBucket::full(1, 5, now))
            .take(now)
        {
            return Err(RateLimited);
        }
        Ok(LoaderEventAdmission {
            space: space.clone(),
            panel: id.clone(),
            declaration: Arc::clone(declaration),
            // A catch-up run acts for the event that started its refresh.
            parent: panel
                .shared
                .pages
                .restore_trigger()
                .or(slot.trigger.as_ref())
                .cloned(),
        })
    }

    /// The first accepted lock and host snapshots gate selection. Subsequent reads don't
    /// revoke readiness. A pending or unusable lock supplies no pin evidence.
    pub(crate) fn selection_inputs(&self, space: &SpaceId) -> Option<SelectionInputs<'_>> {
        let sp = self.spaces.get(space)?;
        if !sp.lock_accepted || !self.trust_accepted {
            return None;
        }
        let lock = match &sp.lock.state {
            SlotState::Missing if !sp.lock.in_flight => Some(LockInput::Missing),
            SlotState::Loaded(lock) if !sp.lock.in_flight => Some(LockInput::Loaded(lock)),
            _ => None,
        };
        Some((lock, &self.trust, &self.kinds))
    }

    pub(crate) fn selection_create_inputs(
        &self,
        space: &SpaceId,
        file: &PluginPanelFile,
    ) -> Result<Option<SelectionInputs<'_>>, PanelApiError> {
        if is_built_in_reference(&file.reference)
            || self.trust_accepted
                && resolve(
                    &file.reference,
                    &space.0,
                    &self.trust.plugins,
                    &LockInput::Missing,
                )
                .is_ok_and(|resolved| resolved.panel_type.kind.is_none())
        {
            return Ok(None);
        }
        let sp = self
            .spaces
            .get(space)
            .ok_or(PanelApiError::SelectionLoading)?;
        if !sp.selection_loaded || sp.lock.in_flight {
            return Err(PanelApiError::SelectionLoading);
        }
        self.selection_inputs(space)
            .map(Some)
            .ok_or(PanelApiError::SelectionLoading)
    }
}

impl Scheduler {
    /// Accepts facts and withdrawals, but does not release replies or dispatch work.
    pub fn accept_selection_turn(
        &mut self,
        batch: SelectionBatch,
        _now: Millis,
    ) -> Option<(AcceptedSelectionTurn, Vec<AutomaticClear>)> {
        let SelectionBatch {
            token,
            projection,
            reports,
        } = batch;
        let instance = &self.selection.instance;
        let space = &token.space;
        let sp = self.spaces.get(space)?;
        if token.instance != *instance
            || token.number != sp.turn
            || !matches!(sp.selection, SelectionReadiness::Dirty)
        {
            return None;
        }
        if let Some(projection) = projection {
            self.reconcile_targets(space, &projection);
            self.spaces.get_mut(space)?.selection =
                SelectionReadiness::Accepted(Some(projection.bindings));
        } else {
            self.spaces.get_mut(space)?.selection = SelectionReadiness::Accepted(None);
        }
        self.withdraw_stale();
        Some((AcceptedSelectionTurn { token }, reports))
    }

    /// Consumes only the latest matching acceptance. Call after publishing its S1 outputs.
    pub fn release_selection_turn(
        &mut self,
        accepted: AcceptedSelectionTurn,
        now: Millis,
        publication: PublicationContext<'_>,
    ) -> bool {
        self.release_selection_turns([accepted], now, publication) == 1
    }

    pub fn release_selection_turns(
        &mut self,
        accepted: impl IntoIterator<Item = AcceptedSelectionTurn>,
        now: Millis,
        mut publication: PublicationContext<'_>,
    ) -> usize {
        let released = accepted
            .into_iter()
            .filter(|receipt| self.release_selection_gate(receipt))
            .count();
        if released == 0 {
            return 0;
        }
        self.release_replies(now, &mut publication);
        self.withdraw_stale();
        self.ingest_events(publication.bus, now);
        self.tick(now);
        released
    }

    pub(crate) fn release_detail_work(
        &mut self,
        now: Millis,
        mut publication: PublicationContext<'_>,
    ) {
        self.release_replies(now, &mut publication);
        self.pump(now);
    }

    fn release_replies(&mut self, now: Millis, publication: &mut PublicationContext<'_>) {
        for ticket in std::mem::take(&mut self.replied) {
            let Some(slot) = self.running.get(&ticket) else {
                continue;
            };
            if self.selection_bindings(&slot.key.panel.0).is_none() || self.detail_paused(&slot.key)
            {
                self.replied.push(ticket);
                continue;
            }
            let Some((at, reply)) = self
                .running
                .get_mut(&ticket)
                .and_then(|slot| slot.reply.take())
            else {
                continue;
            };
            self.finish_terminal(ticket, reply, at, now, Some(publication));
        }
    }

    fn release_selection_gate(&mut self, accepted: &AcceptedSelectionTurn) -> bool {
        let token = &accepted.token;
        let selection = &self.selection;
        let Some(sp) = self.spaces.get_mut(&token.space) else {
            return false;
        };
        if token.instance != selection.instance || token.number != sp.turn {
            return false;
        }
        let SelectionReadiness::Accepted(bindings) = &mut sp.selection else {
            return false;
        };
        sp.selection = match bindings.take() {
            Some(bindings) => {
                sp.selection_loaded = true;
                SelectionReadiness::Ready(bindings)
            }
            None => SelectionReadiness::NotLoaded,
        };
        self.client_checks.insert(token.space.clone());
        true
    }

    /// Core callers with no external outputs can accept and release together.
    pub fn apply_selection_turn(
        &mut self,
        batch: SelectionBatch,
        now: Millis,
        publication: PublicationContext<'_>,
    ) -> Option<Vec<AutomaticClear>> {
        let (accepted, reports) = self.accept_selection_turn(batch, now)?;
        self.release_selection_turn(accepted, now, publication);
        Some(reports)
    }

    fn selection_bindings(&self, space: &SpaceId) -> Option<&SelectionBindings> {
        let sp = self.spaces.get(space)?;
        match &sp.selection {
            SelectionReadiness::Ready(bindings) if sp.inputs_current() => Some(bindings),
            _ => None,
        }
    }

    fn reconcile_targets(&mut self, space: &SpaceId, projection: &Projection) {
        let inputs_current = self
            .spaces
            .get(space)
            .is_some_and(SpaceSched::inputs_current);
        for key in self.keys_of(space) {
            let fallback_approved = self.recheck_kind_fallback(&key);
            let Some(panel) = self.panel(&key).filter(|panel| panel.dependent) else {
                continue;
            };
            let Some(member) = projection.panels.get(&key.1) else {
                self.remove_dependent_targets(&key);
                continue;
            };
            let matches_revision = member.revision == panel.revision;
            if panel
                .eval
                .as_ref()
                .is_some_and(Evaluation::resolved_independent)
            {
                // K2 found no reads, but only an agreeing live S1 member can release the
                // previous reader to shared scheduling. This still does not pump.
                if inputs_current && matches_revision && member.follows.is_empty() {
                    self.release_to_shared(&key);
                }
                continue;
            }
            let current = matches_revision
                && panel.eval.as_ref().is_some_and(|eval| {
                    eval.runnable()
                        && eval.reads == member.follows
                        && eval
                            .manifest
                            .as_ref()
                            .is_some_and(|manifest| member.agrees(&manifest.reads))
                });
            let fallback = matches_revision && fallback_approved;
            let defined = current.then_some(member.incarnation);
            let keep_explicit = panel.explicit.as_ref().is_some_and(|target| {
                let context = target.selection.as_ref().and_then(|context| {
                    projection.bindings.validate(
                        &member.follows,
                        context.state.clone(),
                        context.last.clone(),
                        panel.runs_unselected(),
                    )
                });
                defined.is_some()
                    && target.incarnation == defined
                    && context.as_ref().is_some_and(|context| {
                        panel.eval.as_ref().and_then(|eval| {
                            effective_input(eval, member.revision, Some(context), None)
                        }) == target.effective_input
                    })
            });
            if !keep_explicit {
                self.remove_target(&TargetKey {
                    panel: key.clone(),
                    audience: Audience::Explicit,
                });
            }
            if let Some(panel) = self.panel_mut(&key) {
                panel.explicit_incarnation = defined;
            }
            for &connection in member.clients.keys() {
                if self.selection_connected(connection) {
                    self.reconcile_client(&key, connection, member, current, fallback);
                }
            }
            if current {
                if let Some(panel) = self.panel_mut(&key) {
                    panel.selection_priority = Priority::Initial;
                }
            }
        }
    }

    fn release_to_shared(&mut self, key: &Key) {
        self.remove_dependent_targets(key);
        self.purge_dependent(key);
        let Some(panel) = self.panel_mut(key) else {
            return;
        };
        let Some(eval) = panel.eval.take() else {
            return;
        };
        panel.dependent = false;
        panel.approved_manifest = None;
        self.apply_evaluation(key, eval);
        self.note_space(&key.0);
    }

    fn kind_fallback_approved(&self, id: &str, panel: &PanelSched, eval: &Evaluation) -> bool {
        let Some((prior, params)) = panel
            .approved_manifest
            .as_ref()
            .zip(eval.fallback_params.as_ref())
        else {
            return false;
        };
        let view = TrustView {
            file: &self.trust.file,
            overlay: &self.overlay,
        };
        approval_of(&view, &prior.manifest, &prior.hash, Some(id), params).is_some()
    }

    fn recheck_kind_fallback(&mut self, key: &Key) -> bool {
        let Some(panel) = self.panel(key).filter(|p| p.approved_manifest.is_some()) else {
            return false;
        };
        let Some(eval) = panel.eval.as_ref().filter(|eval| is_kind_missing(eval)) else {
            return false;
        };
        if self.kind_fallback_approved(&key.1, panel, eval) {
            return true;
        }
        // The overlay can also change between evaluating the panel and committing S1.
        self.purge_dependent(key);
        if let Some(panel) = self.panel_mut(key) {
            panel.approved_manifest = None;
        }
        false
    }

    fn reconcile_client(
        &mut self,
        panel: &Key,
        connection: ConnectionId,
        member: &ProjectedPanel,
        current: bool,
        fallback: bool,
    ) {
        let Some(context) = member.clients.get(&connection) else {
            return;
        };
        let incarnation = member.incarnation;
        let key = TargetKey {
            panel: panel.clone(),
            audience: Audience::Client(connection),
        };
        if self
            .target(&key)
            .is_some_and(|target| target.incarnation != Some(incarnation))
        {
            self.remove_target(&key);
        }
        let unselected = self.panel(panel).is_some_and(PanelSched::runs_unselected);
        // A clear can be followed by a restore in the same turn. Even an identical final
        // input cannot leave the previous admission alive across the intervening empty view.
        // For a page a clear is another selection like any other.
        let emptied = !unselected && member.emptied.contains(&connection);
        if emptied {
            self.clear_client_target(&key);
        }
        let Some(entry) = self.panel_mut(panel) else {
            return;
        };
        let input = if current && (unselected || !context.state.is_empty()) {
            entry
                .eval
                .as_ref()
                .and_then(|eval| effective_input(eval, entry.revision, Some(context), None))
        } else {
            None
        };
        let target = entry
            .clients
            .entry(connection)
            .or_insert_with(|| TargetState {
                incarnation: Some(incarnation),
                ..TargetState::default()
            });
        target.eligible = current;
        target.fallback = fallback;
        let had_values = target
            .selection
            .as_ref()
            .is_some_and(|previous| !previous.state.is_empty());
        // An unchanged effective key already proves selection equality. Compare just its
        // selection fields otherwise, including when a fallback lacks an effective key.
        if target.drawn.is_some()
            && (input.is_none() || target.effective_input != input)
            && canonical_json(&Value::Object(selection_input(target.selection.as_ref())))
                != canonical_json(&Value::Object(selection_input(Some(context))))
        {
            target.drawn_selection_stale = true;
        }
        target.selection = Some(context.clone());
        if input.is_none() {
            let clear = !emptied && context.state.is_empty() && had_values;
            target.effective_input = None;
            if !fallback || context.state.is_empty() {
                target.drawn = None;
                target.last = None;
            }
            if clear {
                self.clear_client_target(&key);
            } else {
                self.fence_target(&key);
                self.drop_pages(&key);
            }
            return;
        }
        if target.effective_input != input {
            target.effective_input = input;
            target.last = None;
            let priority = if target.ever_admitted {
                Priority::Jump
            } else {
                entry.selection_priority
            };
            self.drop_pages(&key);
            if !self.admit(&key, priority, Cause::Request) {
                if let Some(target) = self.target_mut(&key) {
                    // No refresh attempt can mark the previous draw stale.
                    target.drawn = None;
                }
            }
        }
    }

    fn clear_client_target(&mut self, key: &TargetKey) {
        self.drop_pages(key);
        self.fence_target(key);
        let generation = self
            .target(key)
            .is_some()
            .then(|| self.allocate_generation())
            .flatten();
        if let Some(target) = self.target_mut(key) {
            if let Some(generation) = generation {
                target.generation = generation;
            }
            target.effective_input = None;
            target.drawn = None;
            target.fresh_result = None;
            target.last = None;
        }
    }

    pub fn client_view(
        &self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        now: Millis,
    ) -> ClientView {
        if !self.selection_connected(connection) {
            return ClientView::Disconnected;
        }
        if self.selection_bindings(space).is_none() {
            return ClientView::NotReady;
        }
        let Some(entry) = self.spaces.get(space).and_then(|sp| sp.panels.get(panel)) else {
            return ClientView::Unavailable;
        };
        let Some(target) = entry.clients.get(&connection) else {
            return ClientView::Unavailable;
        };
        let Some(eval) = &entry.eval else {
            return ClientView::Unavailable;
        };
        let fallback = target.fallback && self.kind_fallback_approved(panel, entry, eval);
        if (target.eligible || fallback) && entry.lacks_input(target) {
            let generation = (target.generation != 0).then_some(target.generation);
            return ClientView::Empty { generation };
        }
        if !(target.eligible || fallback && target.drawn.is_some()) {
            return ClientView::Unavailable;
        }
        let good = target
            .drawn
            .and_then(|id| self.selection.cache.get_by_id(space, panel, id));
        let policy = eval.policy.clone().unwrap_or(RefreshPolicy::Manual);
        ClientView::Eligible {
            status: Box::new(run_status(
                target,
                policy,
                good.map(|hit| &hit.value),
                now,
                is_kind_missing(eval),
                0,
                false,
            )),
            result_id: good.map(|hit| hit.result_id),
        }
    }

    pub fn current_client_result(
        &self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        result_id: u64,
    ) -> Result<&LastGood, SelectionReadRefusal> {
        let target = self.current_client_target(space, panel, connection)?;
        if target.drawn != Some(result_id) {
            return Err(SelectionReadRefusal::Gone);
        }
        self.selection
            .cache
            .get_by_id(space, panel, result_id)
            .map(|hit| &hit.value)
            .ok_or(SelectionReadRefusal::Gone)
    }

    fn current_client_target(
        &self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
    ) -> Result<&TargetState, SelectionReadRefusal> {
        if !self.selection_connected(connection) {
            return Err(SelectionReadRefusal::Gone);
        }
        self.selection_bindings(space)
            .ok_or(SelectionReadRefusal::NotReady)?;
        let key = (space.clone(), panel.to_owned());
        if self.details.entries.contains_key(&key) && !self.detail_ready(&key, connection) {
            return Err(SelectionReadRefusal::NotReady);
        }
        let entry = self.panel(&key).ok_or(SelectionReadRefusal::Gone)?;
        let target = entry
            .clients
            .get(&connection)
            .ok_or(SelectionReadRefusal::Gone)?;
        if target.fallback
            && !entry
                .eval
                .as_ref()
                .is_some_and(|eval| self.kind_fallback_approved(panel, entry, eval))
        {
            return Err(SelectionReadRefusal::Gone);
        }
        if !(target.eligible || target.fallback)
            || target.selection.is_none()
            || entry.lacks_input(target)
        {
            return Err(SelectionReadRefusal::Gone);
        }
        Ok(target)
    }

    pub fn retained_client_result(
        &self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        result_id: u64,
    ) -> Result<&LastGood, SelectionReadRefusal> {
        let input = self
            .current_client_target(space, panel, connection)?
            .effective_input
            .as_deref()
            .ok_or(SelectionReadRefusal::InvalidInput)?;
        self.exact_result(space, panel, input, result_id)
    }

    fn exact_result(
        &self,
        space: &SpaceId,
        panel: &str,
        input: &str,
        result_id: u64,
    ) -> Result<&LastGood, SelectionReadRefusal> {
        self.selection
            .cache
            .get(space, panel, input, result_id)
            .map(|hit| &hit.value)
            .ok_or(SelectionReadRefusal::Gone)
    }

    fn explicit_input(
        &self,
        key: &Key,
        state: BTreeMap<String, Value>,
        last: Option<String>,
    ) -> Result<(SelectionIncarnation, SelectionContext, Arc<str>), SelectionReadRefusal> {
        let bindings = self
            .selection_bindings(&key.0)
            .ok_or(SelectionReadRefusal::NotReady)?;
        let panel = self.panel(key).ok_or(SelectionReadRefusal::Gone)?;
        let eval = panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable() && !eval.reads.is_empty())
            .ok_or(SelectionReadRefusal::InvalidInput)?;
        let incarnation = panel
            .explicit_incarnation
            .ok_or(SelectionReadRefusal::NotReady)?;
        let context = bindings
            .validate(&eval.reads, state, last, eval.runs_unselected())
            .ok_or(SelectionReadRefusal::InvalidInput)?;
        let input = effective_input(eval, panel.revision, Some(&context), None)
            .ok_or(SelectionReadRefusal::NotReady)?;
        Ok((incarnation, context, input))
    }

    pub fn explicit_result(
        &self,
        space: &SpaceId,
        panel: &str,
        state: BTreeMap<String, Value>,
        last: Option<String>,
        result_id: u64,
    ) -> Result<&LastGood, SelectionReadRefusal> {
        let (_, _, input) = self.explicit_input(&(space.clone(), panel.to_owned()), state, last)?;
        self.exact_result(space, panel, &input, result_id)
    }

    pub fn explicit_status(
        &self,
        space: &SpaceId,
        panel: &str,
        state: BTreeMap<String, Value>,
        last: Option<String>,
    ) -> Result<ExplicitStatus, SelectionReadRefusal> {
        let key = (space.clone(), panel.to_owned());
        let (_, _, input) = self.explicit_input(&key, state, last)?;
        let entry = self.panel(&key).ok_or(SelectionReadRefusal::Gone)?;
        let newest = entry
            .clients
            .values()
            .chain(entry.explicit.iter())
            .filter(|target| {
                target.eligible
                    && target.effective_input.as_deref() == Some(&input)
                    && (!target.idle()
                        || target
                            .last
                            .as_ref()
                            .is_some_and(|last| last.generation == target.generation))
            })
            .max_by_key(|target| target.generation);
        if let Some(target) = newest {
            let generation = target.generation;
            let good = target
                .drawn
                .and_then(|id| self.selection.cache.get(space, panel, &input, id))
                .or_else(|| self.selection.cache.newest(space, panel, &input));
            let last = target
                .last
                .as_ref()
                .filter(|last| last.generation == generation)
                .cloned();
            let last_good = good.map(|hit| {
                let mark = if last.as_ref().is_some_and(fails_the_draw) {
                    LastGoodMark::Failed
                } else if target.fresh_result == Some(hit.result_id) {
                    LastGoodMark::Current
                } else {
                    LastGoodMark::Stale
                };
                last_good_status(&hit.value, mark)
            });
            let status = RunStatus {
                policy: entry
                    .eval
                    .as_ref()
                    .and_then(|eval| eval.policy.clone())
                    .unwrap_or(RefreshPolicy::Manual),
                generation,
                queued: target.queued.is_some(),
                deferred: target.deferred.is_some(),
                running: target.running.is_some(),
                dropped: 0,
                last: last.clone(),
                last_good,
                stream: None,
            };
            return Ok(ExplicitStatus::Attempt {
                generation,
                last,
                status: Box::new(status),
            });
        }
        Ok(self
            .selection
            .cache
            .newest(space, panel, &input)
            .map(|hit| ExplicitStatus::Retained {
                result_id: hit.result_id,
                last_good: last_good_status(&hit.value, LastGoodMark::Stale),
                outcome: match hit.outcome {
                    RetainedOutcome::Ok => RunOutcome::Ok,
                    RetainedOutcome::Partial => RunOutcome::Partial,
                },
            })
            .unwrap_or(ExplicitStatus::NoMatch))
    }

    /// Reads evaluated facts and overlays only the selected target. It neither schedules work
    /// nor changes selection rank or cache ownership.
    pub fn selected_status(
        &self,
        space: &SpaceId,
        panel: &str,
        selector: StatusSelector,
        now: Millis,
    ) -> Result<Option<PluginPanelStatus>, PanelApiError> {
        if let StatusSelector::Connection(connection) = &selector {
            if !self.selection_connected(*connection) {
                return Err(PanelApiError::InvalidPluginField {
                    field: "connection",
                    why: "not a live app connection".to_owned(),
                });
            }
        }
        let entry = self
            .spaces
            .get(space)
            .and_then(|space| space.panels.get(panel));
        let mut status = entry.map(|entry| status_of(panel, entry, now));
        let invalid_input = || PanelApiError::InvalidPluginField {
            field: "input",
            why: "invalid followed input for this panel".to_owned(),
        };
        match selector {
            StatusSelector::Default => {}
            StatusSelector::Connection(connection)
                if entry.is_some_and(|entry| entry.dependent) =>
            {
                match self.client_view(space, panel, connection, now) {
                    ClientView::NotReady => return Err(PanelApiError::SelectionLoading),
                    ClientView::Eligible { status: run, .. } => {
                        if let Some(status) = &mut status {
                            overlay_selected_run(status, *run);
                        }
                    }
                    ClientView::Empty { generation } => {
                        if let Some(run) = status.as_mut().and_then(|status| status.run.as_mut()) {
                            run.generation = generation.unwrap_or(0);
                        }
                    }
                    ClientView::Disconnected | ClientView::Unavailable => {}
                }
            }
            StatusSelector::Connection(_) => {}
            StatusSelector::Input(input) => {
                if entry.is_none_or(|entry| !entry.dependent) {
                    return Err(invalid_input());
                }
                let explicit = self
                    .explicit_status(space, panel, input.state, input.last)
                    .map_err(|error| match error {
                        SelectionReadRefusal::NotReady => PanelApiError::SelectionLoading,
                        _ => invalid_input(),
                    })?;
                if let Some(status) = &mut status {
                    match explicit {
                        ExplicitStatus::Attempt { status: run, .. } => {
                            overlay_selected_run(status, *run);
                        }
                        ExplicitStatus::Retained { last_good, .. } => {
                            if let Some(mut run) = status.run.take() {
                                run.generation = last_good.generation;
                                run.last_good = Some(last_good);
                                overlay_selected_run(status, run);
                            }
                        }
                        ExplicitStatus::NoMatch => {}
                    }
                }
            }
        }
        Ok(status)
    }

    pub fn refresh_for_connection(
        &mut self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        now: Millis,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        let key = (space.clone(), panel.to_owned());
        let entry = self
            .refreshable(&key)
            .map_err(SelectionRefreshRefusal::Evaluation)?;
        if !entry.dependent {
            return self
                .refresh(space, panel, now)
                .map_err(SelectionRefreshRefusal::Evaluation);
        }
        let target = self
            .current_client_target(space, panel, connection)
            .map_err(SelectionRefreshRefusal::Input)?;
        if target.effective_input.is_none() {
            return Err(SelectionRefreshRefusal::Input(
                SelectionReadRefusal::InvalidInput,
            ));
        }
        self.request_target(
            TargetKey {
                panel: key,
                audience: Audience::Client(connection),
            },
            now,
        )
    }

    /// Retries a panel the connection was offered no result for, such as one whose first run
    /// failed (#425): a gesture through the connection's ordinary explicit refresh, after the
    /// same evaluation, readiness and input checks as a View refresh. The caller checks the
    /// watch, the shown revision and that no first page is offered. It is bound to the failure
    /// shown, `failed_generation` being the target generation of the failed run the connection
    /// was announced: the connection's target must be idle, with its last run failed at exactly
    /// that generation. A duplicate behind an admitted retry, a retry behind a newer admission
    /// such as a selection change, or one for a failure since replaced by another finds work
    /// waiting or running or another failed run, and `Ok(None)` ignores it without pumping.
    pub fn retry_failed(
        &mut self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        failed_generation: u64,
        now: Millis,
    ) -> Result<Option<Refreshed>, SelectionRefreshRefusal> {
        use SelectionRefreshRefusal::{Evaluation, Exhausted, Input};

        let key = (space.clone(), panel.to_owned());
        let entry = self.refreshable(&key).map_err(Evaluation)?;
        if !self.selection_ready(space) {
            return Err(Input(SelectionReadRefusal::NotReady));
        }
        if !self.selection_connected(connection) {
            return Err(Input(SelectionReadRefusal::Gone));
        }
        let eval = entry
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .ok_or(Input(SelectionReadRefusal::NotReady))?;
        if !eval.launch.as_ref().is_some_and(Launch::on_request) {
            return Err(Input(SelectionReadRefusal::InvalidInput));
        }
        let target = if entry.dependent {
            let target = self
                .current_client_target(space, panel, connection)
                .map_err(Input)?;
            if !target.eligible || target.effective_input.is_none() {
                return Err(Input(SelectionReadRefusal::NotReady));
            }
            target
        } else {
            &entry.shared
        };
        let failed = target.last.as_ref().is_some_and(|last| {
            last.outcome == RunOutcome::Failed && last.generation == failed_generation
        });
        if !target.idle() || !failed {
            return Ok(None);
        }
        if !self.can_admit_view(target, Priority::Jump) {
            return Err(Exhausted);
        }
        self.refresh_for_connection(space, panel, connection, now)
            .map(Some)
    }

    /// Requests a first page from a shown `(result_id, target_generation, provenance)`.
    /// `offer` is that connection's current first-page `(revision, generation, result_id)`.
    /// The caller checks the watch and store; the scheduler checks the evaluated input and
    /// current draw. `Ok(None)` ignores stale draws and policy suppressions without pumping.
    pub fn refresh_from_view(
        &mut self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        draw: (u64, Option<u64>, Provenance),
        offer: Option<FirstPageOffer>,
        now: Millis,
    ) -> Result<Option<Refreshed>, SelectionRefreshRefusal> {
        use SelectionRefreshRefusal::{Evaluation, Exhausted, Input};

        let (result_id, target_generation, provenance) = draw;
        let key = (space.clone(), panel.to_owned());
        let entry = self.refreshable(&key).map_err(Evaluation)?;
        if !self.selection_ready(space) {
            return Err(Input(SelectionReadRefusal::NotReady));
        }
        if !self.selection_connected(connection) {
            return Err(Input(SelectionReadRefusal::Gone));
        }
        let eval = entry
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .ok_or(Input(SelectionReadRefusal::NotReady))?;
        let (priority, cause) = match provenance {
            Provenance::Gesture => (Priority::Jump, Cause::Request),
            Provenance::Automatic => match eval.policy {
                Some(RefreshPolicy::Interval { .. }) => (Priority::Interval, Cause::Automatic),
                _ => return Ok(None),
            },
            _ => return Err(Input(SelectionReadRefusal::InvalidInput)),
        };
        let Some((revision, offered_generation, offered_result)) = offer else {
            return Ok(None);
        };
        if revision != entry.revision || offered_result != result_id {
            return Ok(None);
        }
        let (audience, target) = if entry.dependent {
            // A settled clear can retire a draw before the connection is sent a new offer.
            // Other callers still need a current_client_target with an input.
            if target_generation == Some(offered_generation)
                && entry.clients.get(&connection).is_some_and(|target| {
                    target.eligible
                        && target.ever_admitted
                        && target.drawn.is_none()
                        && target.generation >= offered_generation
                        && entry.lacks_input(target)
                })
            {
                return Ok(None);
            }
            let target = self
                .current_client_target(space, panel, connection)
                .map_err(Input)?;
            if !target.eligible {
                return Err(Input(SelectionReadRefusal::NotReady));
            }
            if target_generation != Some(offered_generation)
                || offered_generation != target.generation
                || target.drawn != Some(result_id)
                || (provenance == Provenance::Automatic && target.drawn_selection_stale)
            {
                return Ok(None);
            }
            (Audience::Client(connection), target)
        } else {
            if target_generation.is_some() {
                return Ok(None);
            }
            (Audience::Shared, &entry.shared)
        };
        if !eval.launch.as_ref().is_some_and(Launch::on_request) {
            return Err(Input(SelectionReadRefusal::InvalidInput));
        }
        let input = effective_input(eval, entry.revision, target.selection.as_ref(), None)
            .filter(|input| target.effective_input.as_ref() == Some(input))
            .ok_or(Input(SelectionReadRefusal::NotReady))?;
        let retained = if entry.dependent {
            self.retained_client_result(space, panel, connection, result_id)
                .is_ok()
        } else {
            entry.last_good.as_ref().is_some_and(|good| {
                good.result_id == result_id && good.effective_input.as_ref() == Some(&input)
            })
        };
        if !retained {
            return Ok(None);
        }
        let key = TargetKey {
            panel: key,
            audience,
        };
        if priority == Priority::Interval
            && (target.pages.has_pending()
                || self.interval_deadline(&key).is_none_or(|due| due > now))
        {
            return Ok(None);
        }
        if !self.can_admit_view(target, priority) {
            return Err(Exhausted);
        }
        match cause {
            Cause::Request => self
                .refresh_for_connection(space, panel, connection, now)
                .map(Some),
            Cause::Automatic => self.admit_target(key, priority, cause, now).map(Some),
        }
    }

    /// Authorizes the draw named by this connection's last offer, not a result ID that
    /// merely exists in a cache. A paged draw is the whole offered assembly.
    pub(crate) fn view_event_provider(
        &self,
        space: &SpaceId,
        panel: &str,
        connection: ConnectionId,
        draw: (u64, Option<u64>),
        offer: Option<(FirstPageOffer, &[u64])>,
    ) -> Result<&Arc<EventInstall>, SelectionReadRefusal> {
        use SelectionReadRefusal::{Gone, InvalidInput, NotReady};

        let inputs = self.spaces.get(space).ok_or(NotReady)?;
        if inputs.settings.in_flight
            || self.plugin_events_loading(space)
            || !self.selection_ready(space)
        {
            return Err(NotReady);
        }
        let entry = self
            .refreshable(&(space.clone(), panel.to_owned()))
            .map_err(|_| NotReady)?;
        let eval = entry
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .ok_or(NotReady)?;
        let (result_id, generation) = draw;
        let ((revision, offered_generation, base), later) = offer.ok_or(Gone)?;
        if revision != entry.revision
            || later.last().copied().unwrap_or(base) != result_id
            || (entry.dependent && generation.is_none())
            || generation.is_some_and(|generation| generation != offered_generation)
        {
            return Err(Gone);
        }
        let (target, good) = if entry.dependent {
            let target = self.current_client_target(space, panel, connection)?;
            if !target.eligible
                || target.generation != offered_generation
                || target.drawn != Some(base)
            {
                return Err(Gone);
            }
            (
                target,
                self.retained_client_result(space, panel, connection, base)?,
            )
        } else {
            let target = &entry.shared;
            let good = entry
                .last_good
                .as_ref()
                .filter(|good| {
                    good.result_id == base && good.effective_input == target.effective_input
                })
                .ok_or(Gone)?;
            // A same-input refresh advances the shared run, not the offered draw.
            // Unlike a dependent target, a supplied stamp only has to match the offer.
            (target, good)
        };
        let input = effective_input(eval, revision, target.selection.as_ref(), None)
            .filter(|input| target.effective_input.as_ref() == Some(input))
            .ok_or(NotReady)?;
        let kept = target.pages.kept(Some(&input));
        if !kept
            .iter()
            .map(|page| page.result_id)
            .eq(later.iter().copied())
        {
            return Err(Gone);
        }
        let same_kind = |result: &LastGood| {
            result
                .kind
                .as_ref()
                .zip(good.kind.as_ref())
                .is_some_and(|(page, first)| {
                    page.hash == first.hash && page.provider == first.provider
                })
        };
        for page in kept {
            // The target only keeps IDs published by its runs under this base input.
            // The cache cannot substitute a different result for one of those IDs.
            self.selection
                .pages
                .get_by_id(space, panel, page.result_id)
                .filter(|hit| hit.value.generation == page.generation && same_kind(&hit.value))
                .ok_or(Gone)?;
        }
        let provider = eval.view_emitter().ok_or(InvalidInput)?;
        let kind = good.kind.as_ref().ok_or(Gone)?;
        if kind.provider.as_ref() != Some(provider)
            || eval
                .fill
                .as_ref()
                .is_none_or(|fill| fill.kind_hash() != kind.hash)
        {
            return Err(Gone);
        }
        Ok(provider)
    }

    /// `admit` fences work on exhaustion. A View refusal must instead leave all counters,
    /// pending work and effects alone, including when the existing queue stamp can be reused.
    fn can_admit_view(&self, target: &TargetState, priority: Priority) -> bool {
        let mut generation = self.selection.next_generation;
        let mut ticket = self.next_ticket;
        let mut stamp = self.next_stamp;
        checked_id(&mut generation).is_some()
            && checked_id(&mut ticket).is_some()
            && (target.waiting().is_some_and(|waiting| waiting >= priority)
                || checked_id(&mut stamp).is_some())
    }

    pub fn refresh_explicit(
        &mut self,
        space: &SpaceId,
        panel: &str,
        state: BTreeMap<String, Value>,
        last: Option<String>,
        now: Millis,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        let key = (space.clone(), panel.to_owned());
        let entry = self
            .refreshable(&key)
            .map_err(SelectionRefreshRefusal::Evaluation)?;
        if !entry.dependent {
            return Err(SelectionRefreshRefusal::Input(
                SelectionReadRefusal::InvalidInput,
            ));
        }
        let (incarnation, context, input) = self
            .explicit_input(&key, state, last)
            .map_err(SelectionRefreshRefusal::Input)?;
        let entry = self
            .panel_mut(&key)
            .ok_or(SelectionRefreshRefusal::Input(SelectionReadRefusal::Gone))?;
        if entry.explicit.as_ref().is_some_and(|target| !target.idle()) {
            return Err(SelectionRefreshRefusal::Busy);
        }
        // The same input in the same incarnation keeps the slot's later pages until the new
        // first page publishes (`discard_pages`); one that fails keeps them. Any other input
        // discards them now.
        let (same, mut pages) = entry
            .explicit
            .take()
            .map(|target| {
                let same = target.incarnation == Some(incarnation)
                    && target.effective_input.as_ref() == Some(&input);
                (same, target.pages)
            })
            .unwrap_or_default();
        let pending = pages.has_pending();
        let dropped = if same {
            pages.cancel_pending();
            Vec::new()
        } else {
            pages.clear()
        };
        entry.explicit = Some(TargetState {
            eligible: true,
            incarnation: Some(incarnation),
            selection: Some(context),
            effective_input: Some(input),
            pages,
            ..TargetState::default()
        });
        self.selection.pages.remove(space, panel, &dropped);
        if pending {
            self.page_ends.insert(space.clone());
        }
        self.request_target(
            TargetKey {
                panel: key,
                audience: Audience::Explicit,
            },
            now,
        )
    }

    fn request_target(
        &mut self,
        key: TargetKey,
        now: Millis,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        self.admit_target(key, Priority::Jump, Cause::Request, now)
    }

    fn admit_target(
        &mut self,
        key: TargetKey,
        priority: Priority,
        cause: Cause,
        now: Millis,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        if !self.admit(&key, priority, cause) {
            return Err(SelectionRefreshRefusal::Exhausted);
        }
        self.pump(now);
        let panel = self
            .panel(&key.panel)
            .ok_or(SelectionRefreshRefusal::Input(SelectionReadRefusal::Gone))?;
        let target = panel
            .target(key.audience)
            .ok_or(SelectionRefreshRefusal::Input(SelectionReadRefusal::Gone))?;
        Ok(Refreshed {
            panel: key.panel.1,
            revision: panel.revision,
            generation: target.generation,
        })
    }
}

impl Scheduler {
    /// A space's file changed on disk: reads it again, after the read in flight if there is one.
    pub fn space_file_changed(&mut self, space: &SpaceId, file: SpaceFile) {
        let Some(sp) = self.spaces.get_mut(space) else {
            return;
        };
        let slot_busy = match file {
            SpaceFile::Settings => &mut sp.settings.in_flight,
            SpaceFile::Lock => &mut sp.lock.in_flight,
        };
        let again = match file {
            SpaceFile::Settings => &mut sp.settings.again,
            SpaceFile::Lock => &mut sp.lock.again,
        };
        if !Path::new(&space.0).is_absolute() {
            return;
        }
        let read = if *slot_busy {
            *again = true;
            false
        } else {
            *slot_busy = true;
            true
        };
        self.invalidate_selection(space);
        // The withdrawals go out before the read, so every run of the space that hasn't
        // started is fenced before the read can begin.
        self.withdraw_space(space);
        self.note_space(space);
        if read {
            self.effects.push(SchedulerEffect::ReadSpaceFile {
                space: space.clone(),
                file,
            });
        }
    }

    /// A change to the space's files is known: no run of it may start until the read lands, so
    /// every run of it in flight is withdrawn. One the engine hasn't started comes back skipped
    /// and, if its panel still waits on it, is queued again at its own priority and place, to
    /// run once the read lands and leaves it runnable. One already going finishes.
    fn withdraw_space(&mut self, space: &SpaceId) {
        for (ticket, slot) in self.running.iter_mut() {
            if slot.key.panel.0 == *space && !slot.withdrawn && slot.reply.is_none() {
                slot.withdrawn = true;
                self.effects.push(SchedulerEffect::Cancel(*ticket));
            }
        }
    }

    /// The answer to a `ReadSpaceFile`.
    pub fn apply_space_file(
        &mut self,
        space: &SpaceId,
        file: SpaceFile,
        read: Result<Option<StoredFile>, StoreError>,
        now: Millis,
        wall: u64,
    ) {
        let Some(sp) = self.spaces.get_mut(space) else {
            return;
        };
        let again = match file {
            SpaceFile::Settings => &mut sp.settings.again,
            SpaceFile::Lock => &mut sp.lock.again,
        };
        if std::mem::take(again) {
            // A newer change is known: this answer is already old and is dropped unseen. The
            // slot keeps what it held, and stays in flight for the read asked for now, which
            // goes out after any withdrawal.
            self.withdraw_space(space);
            self.effects.push(SchedulerEffect::ReadSpaceFile {
                space: space.clone(),
                file,
            });
            return;
        }
        self.invalidate_selection(space);
        let Some(sp) = self.spaces.get_mut(space) else {
            return;
        };
        let unusable = |why: String| format!("{} {why}", file.path());
        match file {
            SpaceFile::Settings => {
                let echo = matches!(&read, Ok(Some(stored)) if Some(stored.hash) == sp.settings_hash)
                    && matches!(sp.settings.state, SlotState::Loaded(_));
                sp.settings_hash = match &read {
                    Ok(Some(stored)) => Some(stored.hash),
                    _ => None,
                };
                if !echo {
                    sp.settings.state = match read {
                        Ok(None) => SlotState::Missing,
                        Ok(Some(stored)) => match parse_space_settings(&stored.bytes) {
                            Ok(settings) => SlotState::Loaded(settings),
                            Err(reason) => SlotState::Unusable(reason),
                        },
                        Err(StoreError::TooLarge { .. }) => SlotState::Unusable(unusable(format!(
                            "is over {} bytes",
                            file.max_bytes()
                        ))),
                        Err(error) => SlotState::Unusable(error.to_string()),
                    };
                }
                sp.settings.in_flight = false;
                self.settings_turn += 1;
            }
            SpaceFile::Lock => {
                sp.lock.state = match read {
                    Ok(None) => SlotState::Missing,
                    Ok(Some(stored)) => match parse_plugin_lock(&stored.bytes) {
                        Ok(lock) => SlotState::Loaded(lock),
                        Err(reason) => SlotState::Unusable(reason),
                    },
                    Err(StoreError::TooLarge { .. }) => {
                        SlotState::Unusable(unusable(format!("is over {} bytes", file.max_bytes())))
                    }
                    Err(error) => SlotState::Unusable(error.to_string()),
                };
                sp.lock.in_flight = false;
                sp.lock_accepted = true;
                if self.trust_accepted {
                    sp.plugin_events = self
                        .event_index
                        .project(Some(&space.0), lock_input(&sp.lock));
                }
            }
        }
        self.listing_changed.insert(space.clone());
        self.reevaluate_space(space, wall);
        self.pump(now);
        self.note_space(space);
    }

    /// The plugin panels of `space` now. Panels that are gone are forgotten, with their queue
    /// entries and results; an unknown space is added first.
    pub fn set_panels(
        &mut self,
        space: &SpaceId,
        panels: Vec<PluginPanelEntry>,
        now: Millis,
        wall: u64,
    ) {
        self.add_space(space);
        self.invalidate_selection(space);
        let ids: BTreeSet<&str> = panels.iter().map(|entry| entry.id.as_str()).collect();
        let gone: Vec<Key> = self
            .keys_of(space)
            .into_iter()
            .filter(|(_, id)| !is_reviews(id) && !ids.contains(id.as_str()))
            .collect();
        for key in &gone {
            self.remove_panel(key);
        }
        for entry in &panels {
            let key = (space.clone(), entry.id.clone());
            if let Some(sp) = self.spaces.get_mut(space) {
                match sp.panels.get_mut(&entry.id) {
                    Some(panel) => {
                        if panel.revision != entry.revision {
                            panel.published_manifest = None;
                        }
                        panel.revision = entry.revision;
                        panel.file = entry.file.clone();
                    }
                    None => {
                        sp.panels.insert(
                            entry.id.clone(),
                            PanelSched::new(entry.revision, entry.file.clone()),
                        );
                    }
                }
            }
            self.reevaluate(&key, wall);
        }
        self.pump(now);
        self.note_space(space);
    }

    fn remove_panel(&mut self, key: &Key) {
        self.unqueue(&TargetKey::shared(key));
        self.remove_dependent_targets(key);
        self.purge_dependent(key);
        self.projections.remove(key);
        self.page_checks.insert(key.clone());
        if let Some(sp) = self.spaces.get_mut(&key.0) {
            sp.panels.remove(&key.1);
            sp.marks.remove(&key.1);
            sp.created.remove(&key.1);
        }
    }

    /// The host's trust state changed: every panel is evaluated again.
    pub fn trust_changed(&mut self, snapshot: HostTrustSnapshot, now: Millis, wall: u64) {
        self.invalidate_all_selection();
        self.apply_trust(snapshot, now, wall);
    }

    fn apply_trust(&mut self, snapshot: HostTrustSnapshot, now: Millis, wall: u64) {
        if !self.trust_accepted || self.trust.plugins != snapshot.plugins {
            self.event_index = EventIndex::new(&snapshot.plugins);
            for (space, sp) in &mut self.spaces {
                if !Path::new(&space.0).is_absolute() {
                    sp.plugin_events = self.event_index.project(None, LockInput::Missing);
                } else if sp.lock_accepted && !sp.lock.in_flight {
                    sp.plugin_events = self
                        .event_index
                        .project(Some(&space.0), lock_input(&sp.lock));
                }
            }
        }
        self.trust = snapshot;
        self.kinds.refresh(&self.trust.plugins);
        self.trust_accepted = true;
        let file = Arc::clone(&self.trust.file);
        self.overlay.retain(|hash, _| file.approval(hash).is_none());
        let spaces: Vec<SpaceId> = self.spaces.keys().cloned().collect();
        for space in &spaces {
            self.reevaluate_space(space, wall);
        }
        self.pump(now);
        self.listing_changed.extend(spaces.iter().cloned());
        for space in &spaces {
            self.note_space(space);
        }
    }

    /// An agent created the plugin panel `panel` at `revision`, resolving the plugin with hash
    /// `plugin_hash`. Its first manifest may be approved by that write.
    pub fn mark_agent_created(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
        plugin_hash: &str,
        now: Millis,
        wall: u64,
    ) {
        self.mark_created(
            space,
            panel,
            revision,
            plugin_hash,
            Origin::Agent,
            now,
            wall,
        );
    }

    #[allow(clippy::too_many_arguments)]
    fn mark_created(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
        plugin_hash: &str,
        origin: Origin,
        now: Millis,
        wall: u64,
    ) {
        self.invalidate_selection(space);
        let Some(sp) = self.spaces.get_mut(space) else {
            return;
        };
        sp.marks.insert(
            panel.to_owned(),
            CreationMark {
                revision,
                plugin_hash: plugin_hash.to_owned(),
                origin,
            },
        );
        sp.created.insert(panel.to_owned());
        if sp.panels.get(panel).is_some_and(|p| p.revision == revision) {
            self.reevaluate(&(space.clone(), panel.to_owned()), wall);
        }
        self.pump(now);
        self.note_space(space);
    }

    /// What `create_panel` checks before it writes a plugin panel; the plugin's hash.
    pub fn check_create(
        &self,
        space: &SpaceId,
        file: &PluginPanelFile,
    ) -> Result<String, CreateRefusal> {
        let refuse = |field: &'static str, message: String| CreateRefusal { field, message };
        if is_events_reference(&file.reference) {
            let params =
                resolve_params(&events_param_schema(), &file.params, SettingsInput::Missing)
                    .map_err(|problem| refuse("params", problem.message))?;
            let topics = params
                .params
                .iter()
                .find(|param| param.name == "topics")
                .and_then(|param| param.value.as_str())
                .unwrap_or_default();
            parse_topics_param(topics).map_err(|_| refuse("params", TOPICS_REFUSAL.to_owned()))?;
            return Ok(String::new());
        }
        if is_changes_reference(&file.reference) {
            resolve_params(
                &changes_param_schema(),
                &file.params,
                SettingsInput::Missing,
            )
            .and_then(|_| changes_worktree(&file.params))
            .map_err(|problem| refuse("params", problem.message))?;
            // Its base is a space setting. A bad one is shown on the panel, where it can be
            // put right, so it refuses nothing here.
            if self.spaces.get(space).is_none_or(|sp| sp.settings.unread()) {
                return Err(refuse("plugin", PLACE_STILL_READING.to_owned()));
            }
            return Ok(String::new());
        }
        match resolve(
            &file.reference,
            &space.0,
            &self.trust.plugins,
            &LockInput::Missing,
        ) {
            Ok(resolved) => {
                check_panel_params(&resolved.panel_type.params, &file.params)
                    .map_err(|problem| refuse("params", problem.message))?;
                Ok(resolved.plugin.hash.clone())
            }
            Err(stopped) => {
                let (facts, problem) = *stopped;
                match problem.code {
                    // Its files can't be used now, and may be again.
                    ProblemCode::PluginUnavailable
                        if facts.availability == Some(Availability::Unavailable) =>
                    {
                        Ok(facts.hash.unwrap_or_default())
                    }
                    _ => Err(refuse("plugin", problem.message)),
                }
            }
        }
    }

    /// A request to run the panel's loader now.
    pub fn refresh(
        &mut self,
        space: &SpaceId,
        panel: &str,
        now: Millis,
    ) -> Result<Refreshed, RefreshRefusal> {
        let key = (space.clone(), panel.to_owned());
        let entry = self.refreshable(&key)?;
        if entry.dependent {
            return Err(RefreshRefusal::FollowedInputRequired);
        }
        if !self.admit_shared(&key, Priority::Jump, Cause::Request) {
            return Err(RefreshRefusal::InvalidParams(
                "the scheduler cannot admit a run".to_owned(),
            ));
        }
        // Refreshing local changes means the reviews beside them too; each run ends by itself.
        if self.reads_locally(&TargetKey::shared(&key)) {
            let reviews = (space.clone(), self.reviews_beside(&key));
            if self.refreshable(&reviews).is_ok() {
                self.admit_shared(&reviews, Priority::Jump, Cause::Request);
            }
        }
        self.pump(now);
        let entry = self.panel(&key).ok_or(RefreshRefusal::NotPluginPanel)?;
        Ok(Refreshed {
            panel: key.1,
            revision: entry.revision,
            generation: entry.shared.generation,
        })
    }

    /// Reads a local changes panel again after its folder changed. A run already waiting or
    /// going covers it.
    pub fn refresh_changed(&mut self, space: &SpaceId, panel: &str, now: Millis) {
        let key = (space.clone(), panel.to_owned());
        if !self.reads_locally(&TargetKey::shared(&key))
            || self.refreshable(&key).is_err()
            || self.panel(&key).is_none_or(|entry| !entry.shared.idle())
        {
            return;
        }
        self.admit_shared(&key, Priority::Interval, Cause::Automatic);
        self.pump(now);
    }

    /// Whether a local changes read or later page that someone asked for waits to be
    /// dispatched.
    pub fn asked_read_waits(&self) -> bool {
        self.spaces.iter().any(|(space, sp)| {
            sp.panels.iter().any(|(panel, entry)| {
                let target = &entry.shared;
                target.waiting().is_some()
                    && (!target.automatic
                        || target.pages.has_pending() && !target.pages.restoring())
                    && self.reads_locally(&TargetKey::shared(&(space.clone(), panel.clone())))
            })
        })
    }

    /// The local changes panels that can be read, with what each compares.
    pub fn changes_panels(&self) -> impl Iterator<Item = (&SpaceId, &str, &ChangesTarget)> {
        self.spaces.iter().flat_map(|(space, sp)| {
            sp.panels.iter().filter_map(move |(panel, entry)| {
                let eval = entry.eval.as_ref().filter(|eval| eval.runnable())?;
                match &eval.launch.as_ref()?.kind {
                    LaunchKind::Changes(target) => Some((space, panel.as_str(), target)),
                    _ => None,
                }
            })
        })
    }

    /// Whether git let the panel `panel` read the worktree at `path`, as git lists it.
    pub fn read_worktree(&self, space: &SpaceId, panel: &str, path: &str) -> bool {
        let entry = self.spaces.get(space).and_then(|sp| sp.panels.get(panel));
        entry.is_some_and(|entry| {
            let mut listed = entry.worktrees.iter().map(|(_, listed)| listed.as_deref());
            listed.any(|listed| listed == Some(path))
        })
    }

    /// What the space compares with, or what the user reads when its setting names nothing.
    pub fn changes_base(&self, space: &SpaceId) -> Result<Option<BaseName>, String> {
        let Some(sp) = self.spaces.get(space) else {
            return Ok(None);
        };
        changes_base(settings_input(&sp.settings)).map_err(|problem| problem.message)
    }

    /// Whether the space's settings.json hasn't been read, or has changed since its last read.
    pub fn settings_reading(&self, space: &SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_none_or(|sp| sp.settings.unread() || sp.settings.in_flight)
    }

    /// Whether a run is still the one its panel waits for.
    pub fn run_is_current(&self, ticket: RunTicket) -> bool {
        self.running
            .get(&ticket)
            .is_some_and(|slot| self.current(slot, ticket))
    }

    /// Drops a local changes read whose git has ended and that nobody waits for: nothing is
    /// recorded and it isn't queued again.
    pub fn drop_read(&mut self, ticket: RunTicket, now: Millis) {
        if !self.running.get(&ticket).is_some_and(|slot| slot.local) {
            return;
        }
        let Some(slot) = self.free_ticket(ticket) else {
            return;
        };
        if self.holds(&slot, ticket) {
            self.drop_page_run(&slot);
        }
        self.pump(now);
    }

    fn refreshable(&self, key: &Key) -> Result<&PanelSched, RefreshRefusal> {
        if !self.spaces.contains_key(&key.0) {
            return Err(RefreshRefusal::Api(PanelApiError::UnknownSpace));
        }
        let entry = self.panel(key).ok_or(RefreshRefusal::NotPluginPanel)?;
        let eval = entry.eval.as_ref().filter(|eval| !eval.pending);
        let eval = eval.ok_or(RefreshRefusal::Pending)?;
        if let Some(problem) = &eval.problem {
            let message = problem.message.clone();
            return Err(match problem.code {
                ProblemCode::Untrusted => RefreshRefusal::Untrusted,
                ProblemCode::SettingsUnusable | ProblemCode::InvalidParams => {
                    RefreshRefusal::InvalidParams(message)
                }
                _ => RefreshRefusal::PluginUnavailable(message),
            });
        }
        Ok(entry)
    }

    /// The panels of `space` whose triggers the ingest check, firing and `listeners` read: those
    /// whose evaluation is runnable (approved, resolved, with a loader) and that declare at
    /// least one trigger, in byte order.
    fn trigger_table(&self, space: &SpaceId) -> Vec<TableEntry<'_>> {
        let Some(sp) = self.spaces.get(space) else {
            return Vec::new();
        };
        sp.panels
            .iter()
            .filter_map(|(id, panel)| {
                let triggers = panel.listening()?;
                let eval = panel.eval.as_ref()?;
                let runs_loader = matches!(eval.launch.as_ref()?.kind, LaunchKind::Loader { .. });
                Some(TableEntry {
                    panel: id,
                    loader: runs_loader.then_some(eval.facts.reference.as_str()),
                    triggers,
                })
            })
            .collect()
    }

    /// The ingest check for an `agent/` payload in `space`: the first trigger schema, panels in
    /// byte order, that matches `topic` and rejects it.
    pub fn check_payload(
        &self,
        space: &SpaceId,
        topic: &str,
        payload: &str,
    ) -> Result<(), TriggerRejection> {
        check_payload(&self.trigger_table(space), topic, payload)
    }

    /// The panels and loaders whose triggers match `topic` in `space`.
    pub fn listened(&self, space: &SpaceId, topic: &str) -> TriggerListeners {
        trigger_listeners(&self.trigger_table(space), topic)
    }

    /// The topic of every trigger of the space's runnable panels: the table ingest and firing
    /// use, so an unapproved panel's topics are not in it.
    pub fn trigger_topics(&self, space: &SpaceId) -> BTreeSet<String> {
        self.trigger_table(space)
            .iter()
            .flat_map(|entry| entry.triggers.iter())
            .map(|trigger| trigger.topic.clone())
            .collect()
    }

    /// The schemas of every trigger in `space` that matches `topic`, panels in byte order.
    pub fn trigger_schemas(&self, space: &SpaceId, topic: &str) -> Vec<&Schema> {
        let Some(sp) = self.spaces.get(space) else {
            return Vec::new();
        };
        sp.panels
            .values()
            .filter_map(PanelSched::listening)
            .flatten()
            .filter(|trigger| pattern_matches(&trigger.topic, topic))
            .filter_map(|trigger| trigger.schema.as_ref())
            .collect()
    }

    /// Reads the events each space's ring took since the last call and admits each to every
    /// panel with a matching trigger, then dispatches what can start.
    ///
    /// The first call after a space becomes known only anchors at its ring head. A matching
    /// event is dropped, and counted on the panel, while the panel has a run queued, deferred or
    /// running or a projection wanted or in flight, and, for an `agent` or `automatic` event, within [`EVENT_RUN_GAP_MS`] of the
    /// start of its last event run. A drop bumps no generation and withdraws no run. An Events
    /// panel is projected once more for its drops, when none is in flight and the gap is over, so
    /// what it left out shows without another event. An admitted event captures its envelope now and queues a jump.
    ///
    /// [`EVENT_RUN_GAP_MS`]: super::event_triggers::EVENT_RUN_GAP_MS
    pub fn pull_events(&mut self, bus: &EventBus, now: Millis) {
        self.ingest_events(bus, now);
        self.pump(now);
    }

    fn ingest_events(&mut self, bus: &EventBus, now: Millis) {
        let spaces: Vec<SpaceId> = self.spaces.keys().cloned().collect();
        for space in &spaces {
            let Some(sp) = self.spaces.get_mut(space) else {
                continue;
            };
            sp.ring_head = bus.head(space);
            if self.inactive.contains(space) {
                // The first sight of the space is its baseline, as for an active one; after
                // that the cursor stays still until the space is used again.
                sp.events.anchor(bus, space);
                continue;
            }
            for (cursor, event) in sp.events.advance(bus, space) {
                // Compatibility affects firing only. The cursor has already advanced,
                // and historical readers still see the retained event.
                if event.topic.starts_with("plugin/")
                    && !self
                        .spaces
                        .get(space)
                        .and_then(|sp| sp.plugin_events.declarations.get(&event.topic))
                        .is_some_and(|decl| {
                            event.schema_digest.as_ref() == Some(&decl.schema_digest)
                        })
                {
                    continue;
                }
                let producer = matches!(
                    event.topic.as_str(),
                    "issue.refreshed" | "pull_request.refreshed"
                )
                .then(|| serde_json::from_str::<Value>(&event.payload).ok())
                .flatten();
                let producer = match &event.source {
                    EventSource::Loader { panel } => Some(panel.as_str()),
                    _ => producer
                        .as_ref()
                        .and_then(|payload| payload.get("panel")?.as_str()),
                };
                let mut admitted = Vec::new();
                if let Some(sp) = self.spaces.get_mut(space) {
                    for (id, panel) in &mut sp.panels {
                        if producer == Some(id.as_str()) {
                            continue;
                        }
                        let Some(triggers) = panel.listening() else {
                            continue;
                        };
                        if !triggers
                            .iter()
                            .any(|trigger| pattern_matches(&trigger.topic, &event.topic))
                        {
                            continue;
                        }
                        if event.provenance == Provenance::Agent
                            && !payload_passes(triggers, &event.topic, &event.payload)
                        {
                            continue;
                        }
                        let pending = panel.shared.refreshing() || panel.projection.busy();
                        if panel.gate.offer(event.provenance, pending, now) == GateDecision::Admit {
                            panel.shared.trigger = Some(TriggerEvent::of(cursor.epoch, event));
                            admitted.push(id.clone());
                        } else if panel.projects() {
                            panel.shared.due = panel.gate.follow_up(now);
                        }
                    }
                }
                for id in admitted {
                    self.admit_shared(&(space.clone(), id), Priority::Jump, Cause::Automatic);
                }
            }
        }
    }

    /// The scheduler's view of each plugin panel of `space`, by ID.
    pub fn statuses(&self, space: &SpaceId, now: Millis) -> Vec<PluginPanelStatus> {
        let Some(sp) = self.spaces.get(space) else {
            return Vec::new();
        };
        sp.panels
            .iter()
            .filter(|(id, _)| !is_reviews(id))
            .map(|(id, panel)| status_of(id, panel, now))
            .collect()
    }

    /// The panel's last good result, while it has one.
    pub fn last_good(&self, space: &SpaceId, panel: &str) -> Option<&LastGood> {
        self.spaces
            .get(space)?
            .panels
            .get(panel)?
            .last_good
            .as_ref()
    }

    /// The panel's generation: every request for a run moves it on, and a run is ordered at the
    /// generation of the moment, so a run of an older one was overtaken by a newer request.
    pub fn panel_generation(&self, space: &SpaceId, panel: &str) -> Option<u64> {
        self.panel(&(space.clone(), panel.to_owned()))
            .filter(|entry| !entry.dependent)
            .map(|entry| entry.shared.generation)
            .filter(|generation| *generation != 0)
    }

    /// The result ID of the panel's last good result, while it has one.
    pub fn last_good_id(&self, space: &SpaceId, panel: &str) -> Option<u64> {
        self.last_good(space, panel).map(|good| good.result_id)
    }

    /// The result ID a stream of the panel may serve: its last good result's, unless the panel
    /// stopped on `kind_missing`. That panel runs nothing, so its stream ends while the result
    /// stays shown, greyed.
    pub fn streamable_id(&self, space: &SpaceId, panel: &str) -> Option<u64> {
        let entry = self.spaces.get(space)?.panels.get(panel)?;
        if entry.dependent || entry.eval.as_ref().is_some_and(is_kind_missing) {
            return None;
        }
        entry.last_good.as_ref().map(|good| good.result_id)
    }

    /// What each plugin panel of `space` announces on the wire, by ID.
    pub fn announcements(&self, space: &SpaceId) -> &BTreeMap<String, PanelAnnouncement> {
        self.announced.get(space).unwrap_or(&NO_ANNOUNCEMENTS)
    }

    pub fn client_announcements(
        &self,
        space: &SpaceId,
        connection: ConnectionId,
        now: Millis,
    ) -> BTreeMap<String, PanelAnnouncement> {
        let mut announcements = self.announcements(space).clone();
        for (id, announced) in &mut announcements {
            let Some(panel) = self
                .panel(&(space.clone(), id.clone()))
                .filter(|panel| panel.dependent)
            else {
                continue;
            };
            announced.result = None;
            announced.failed_generation = None;
            let mut failed_generation = None;
            match self.client_view(space, id, connection, now) {
                ClientView::Empty { .. } => {
                    announced.selection_empty = announced.error.is_none();
                }
                ClientView::Eligible { status, result_id } => {
                    if announced.error.is_none() {
                        announced.state = match status.last.as_ref() {
                            Some(last) if last.outcome == RunOutcome::Failed => {
                                announced.error = Some((
                                    last.code.clone().unwrap_or_else(|| "failed".to_owned()),
                                    last.message.clone().unwrap_or_default(),
                                ));
                                failed_generation = Some(last.generation);
                                PanelState::Failed
                            }
                            Some(_) => PanelState::Validated,
                            None => PanelState::Validating,
                        };
                    }
                    if let Some((good, last_good)) = result_id
                        .and_then(|result| self.selection.cache.get_by_id(space, id, result))
                        .zip(status.last_good.as_ref())
                    {
                        let target = panel.clients.get(&connection);
                        // MCP reports that a run is due or in progress. The wire leaves aging
                        // to the app and only marks selection changes and cache reuse stale.
                        let mark = if last_good.mark == LastGoodMark::Failed {
                            LastGoodMark::Failed
                        } else if target.is_some_and(|target| target.drawn_selection_stale) {
                            LastGoodMark::Stale
                        } else {
                            LastGoodMark::Current
                        };
                        let mut result = announced_good(
                            &good.value,
                            mark,
                            Some(status.generation),
                            target.is_some_and(|target| {
                                !target.fallback
                                    && target.fresh_result == Some(good.result_id)
                                    && good.value.generation == target.generation
                            }),
                        );
                        result.later_pages =
                            target.map(TargetState::later_page_ids).unwrap_or_default();
                        announced.result = Some(result);
                    }
                }
                _ => {}
            }
            if announced.result.is_none() {
                announced.failed_generation = failed_generation;
            }
        }
        announcements
    }

    /// Retained shared results take priority over active fills. This reflects the space's
    /// actual panels, not what fit in a connection's last list frame.
    pub fn kind_definition(&self, space: &SpaceId, hash: &str) -> Option<&KindDefinition> {
        let sp = self.spaces.get(space)?;
        self.retained_shared_kind(space, hash).or_else(|| {
            sp.panels.values().find_map(|panel| {
                active_fill(sp, panel)
                    .filter(|kind| kind.kind_hash() == hash)
                    .map(Kind::raw_definition)
            })
        })
    }

    /// Shared retained results keep their lookup priority. Only this client's live dependent
    /// draws supplement them; a private explicit target or an unoffered cache hit does not.
    pub fn client_kind_definition(
        &self,
        space: &SpaceId,
        connection: ConnectionId,
        hash: &str,
    ) -> Option<&KindDefinition> {
        let sp = self.spaces.get(space)?;
        self.retained_shared_kind(space, hash)
            .or_else(|| {
                sp.panels
                    .iter()
                    .filter(|(_, panel)| panel.dependent)
                    .filter_map(|(id, _)| {
                        let target = self.current_client_target(space, id, connection).ok()?;
                        let good = self.selection.cache.get_by_id(space, id, target.drawn?)?;
                        let kind = good.value.kind.as_ref().filter(|kind| kind.hash == hash)?;
                        Some((good.result_id, &kind.definition))
                    })
                    .max_by_key(|(id, _)| *id)
                    .map(|(_, definition)| definition)
            })
            .or_else(|| self.kind_definition(space, hash))
    }

    fn retained_shared_kind(&self, space: &SpaceId, hash: &str) -> Option<&KindDefinition> {
        self.spaces
            .get(space)?
            .panels
            .values()
            .filter(|panel| !panel.dependent)
            .filter_map(|panel| {
                let good = panel.last_good.as_ref()?;
                let kind = good.kind.as_ref().filter(|kind| kind.hash == hash)?;
                Some((good.result_id, &kind.definition))
            })
            .max_by_key(|(id, _)| *id)
            .map(|(_, definition)| definition)
    }

    /// The spaces whose announcements changed since the last call: what the space announces,
    /// or what its dependent panels show a selection client (see [`Scheduler::note_clients`]).
    pub fn take_wire_changes(&mut self) -> Vec<SpaceId> {
        self.client_changed.clear();
        let mut spaces = std::mem::take(&mut self.client_checks);
        spaces.extend(self.wire_changed.iter().cloned());
        for space in &spaces {
            self.note_clients(space);
        }
        std::mem::take(&mut self.wire_changed).into_iter().collect()
    }

    /// For a space `take_wire_changes` just returned: the connections whose views differ from
    /// their last `panels`, when nothing else of it changed. `None` when the space itself did.
    pub fn take_client_changes(&mut self, space: &SpaceId) -> Option<Vec<ConnectionId>> {
        self.client_changed.remove(space)
    }

    /// The spaces where a page run ended with any outcome, or where a pending page was dropped
    /// before it ran, since the last call. A page ask in one of them may have its answer.
    pub fn take_page_ends(&mut self) -> Vec<SpaceId> {
        std::mem::take(&mut self.page_ends).into_iter().collect()
    }

    /// What the panels evaluated since the last call say of their page, each with its revision.
    pub fn take_page_panels(&mut self) -> Vec<PagePanelNow> {
        let checks = std::mem::take(&mut self.page_checks);
        checks
            .into_iter()
            .map(|(space, id)| {
                let panel = self.spaces.get(&space).and_then(|sp| sp.panels.get(&id));
                let now = panel.map(|panel| (panel.revision, self.page_panel(panel)));
                (space, id, now)
            })
            .collect()
    }

    fn page_panel(&self, panel: &PanelSched) -> PagePanel {
        let said = match &panel.eval {
            Some(eval) => eval.page_panel(),
            None => PagePanel::Unsettled(None),
        };
        match said {
            // Nothing of what is installed is known before trust.json was first read.
            PagePanel::Refused(page) if !self.trust_accepted => PagePanel::Unsettled(page),
            said => said,
        }
    }

    /// The panel's last good result, if it is the one with `result_id`.
    pub fn current_result(
        &self,
        space: &SpaceId,
        panel: &str,
        result_id: u64,
    ) -> Result<&LastGood, ResultRefusal> {
        let entry = self
            .spaces
            .get(space)
            .and_then(|sp| sp.panels.get(panel))
            .ok_or(ResultRefusal::NotPluginPanel)?;
        if entry.dependent {
            return Err(ResultRefusal::Gone);
        }
        entry
            .last_good
            .as_ref()
            .filter(|good| good.result_id == result_id)
            .ok_or(ResultRefusal::Gone)
    }

    pub(crate) const MANIFEST_INPUTS_READING: &'static str =
        "a change to the space's settings or plugin lockfile is still being read";

    pub(crate) fn manifest_inputs_reading(&self, space: &SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|sp| !sp.inputs_current())
    }

    /// Comparison evidence for this revision, possibly retained through a reread. It
    /// neither exposes the manifest nor says it can be read now.
    pub(crate) fn manifest_identity(
        &self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
    ) -> Option<Arc<()>> {
        let entry = self.spaces.get(space)?.panels.get(panel)?;
        (entry.revision == revision)
            .then(|| entry.manifest_identity())
            .flatten()
    }

    /// The panel's execution manifest, what approving it would approve. None is shown while a
    /// known change to the space's settings or lockfile is being read.
    pub fn execution_manifest(
        &self,
        space: &SpaceId,
        panel: &str,
    ) -> Result<ManifestView, ManifestRefusal> {
        let sp = self
            .spaces
            .get(space)
            .ok_or(ManifestRefusal::NotPluginPanel)?;
        let entry = sp
            .panels
            .get(panel)
            .ok_or(ManifestRefusal::NotPluginPanel)?;
        if !sp.inputs_current() {
            return Err(ManifestRefusal::NoManifest(
                Self::MANIFEST_INPUTS_READING.to_owned(),
            ));
        }
        let (eval, manifest, hash) = manifest_of(entry).map_err(ManifestRefusal::NoManifest)?;
        let also = sp
            .panels
            .iter()
            .filter(|(id, other)| {
                id.as_str() != panel
                    && other
                        .eval
                        .as_ref()
                        .is_some_and(|other| other.hash.as_deref() == Some(hash))
            })
            .map(|(id, _)| id.clone())
            .collect();
        Ok(ManifestView {
            hash: hash.to_owned(),
            text: manifest.canonical_json(),
            approved: eval.approved.is_some(),
            params: eval.params.clone().unwrap_or_default(),
            unapproved: eval.unapproved.clone(),
            also,
            every_space: false,
        })
    }

    /// What a user's approval of the manifest with `hash` comes to. The hash is checked against
    /// the manifest as it is now; while a known change to the space's settings or lockfile is
    /// being read, no hash is current.
    pub fn user_approval(
        &self,
        space: &SpaceId,
        panel: &str,
        hash: &str,
        wall_ms: u64,
    ) -> Result<UserApproval, ApproveRefusal> {
        let sp = self
            .spaces
            .get(space)
            .ok_or(ApproveRefusal::NotPluginPanel)?;
        let entry = sp.panels.get(panel).ok_or(ApproveRefusal::NotPluginPanel)?;
        let (eval, manifest, current) = manifest_of(entry).map_err(ApproveRefusal::NoManifest)?;
        if current != hash || !sp.inputs_current() {
            return Err(ApproveRefusal::Changed);
        }
        if eval.approved.is_some() {
            return Ok(UserApproval::Already);
        }
        Ok(UserApproval::Record(user_approval(
            manifest, panel, wall_ms,
        )))
    }

    /// Computes the space's announcements again; the space is marked changed when they differ.
    fn note_space(&mut self, space: &SpaceId) {
        let now: BTreeMap<String, PanelAnnouncement> = self
            .spaces
            .get(space)
            .map(|sp| {
                sp.panels
                    .iter()
                    .filter(|(id, _)| !is_reviews(id))
                    .map(|(id, panel)| {
                        (
                            id.clone(),
                            announcement_of(id, panel, active_fill(sp, panel)),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        if &now == self.announcements(space) {
            return;
        }
        if now.is_empty() {
            self.announced.remove(space);
        } else {
            self.announced.insert(space.clone(), now);
        }
        self.wire_changed.insert(space.clone());
    }

    /// The `panels` just sent to `connection` for `space` carried `announcements`: what its
    /// dependent panels show there is compared with them until the next one.
    pub fn note_offered(
        &mut self,
        connection: ConnectionId,
        space: &SpaceId,
        announcements: &BTreeMap<String, PanelAnnouncement>,
    ) {
        let offered = self.dependent_only(space, announcements.clone());
        self.client_announced
            .insert(connection, (space.clone(), offered));
    }

    /// The connection watches no space now, or is about to be answered for another one.
    pub fn forget_offered(&mut self, connection: ConnectionId) {
        self.client_announced.remove(&connection);
    }

    fn dependent_only(
        &self,
        space: &SpaceId,
        mut announcements: BTreeMap<String, PanelAnnouncement>,
    ) -> BTreeMap<String, PanelAnnouncement> {
        let panels = self.spaces.get(space).map(|sp| &sp.panels);
        announcements.retain(|id, _| {
            panels
                .and_then(|panels| panels.get(id))
                .is_some_and(|panel| panel.dependent)
        });
        announcements
    }

    /// Compares what the space's dependent panels show each connection with what its last
    /// `panels` offered; the space is marked changed for those that differ. A space already marked
    /// is offered anew by that push. During a selection turn nothing is compared: the space is
    /// checked again once the turn ends, so a view that passes unsent is never pushed.
    fn note_clients(&mut self, space: &SpaceId) {
        let Some(sp) = self.spaces.get(space) else {
            return;
        };
        if self.wire_changed.contains(space) {
            return;
        }
        if sp.selection_turning() {
            self.client_checks.insert(space.clone());
            return;
        }
        let changed: Vec<ConnectionId> = self
            .client_announced
            .iter()
            .filter(|(_, (offered_space, _))| offered_space == space)
            .filter(|(&connection, (_, offered))| {
                // What a client is shown never depends on the clock, so any instant will do.
                let shown = self.dependent_only(
                    space,
                    self.client_announcements(space, connection, Millis(0)),
                );
                &shown != offered
            })
            .map(|(&connection, _)| connection)
            .collect();
        if !changed.is_empty() {
            self.wire_changed.insert(space.clone());
            self.client_changed.insert(space.clone(), changed);
        }
    }

    /// An input to the manifests of `space` changed: its panels are evaluated again, and a
    /// private View whose manifest that changes loses its identity.
    fn reevaluate_space(&mut self, space: &SpaceId, wall: u64) {
        for key in self.keys_of(space) {
            self.reevaluate(&key, wall);
        }
        self.retire_detail_manifests(space);
    }

    fn reevaluate(&mut self, key: &Key, wall: u64) {
        let (space, id) = key;
        let Some(sp) = self.spaces.get(space) else {
            return;
        };
        let Some(panel) = sp.panels.get(id) else {
            return;
        };
        let mut eval = evaluate(
            space,
            id,
            sp,
            panel,
            &self.trust,
            &self.overlay,
            &self.kinds,
        );
        if is_reviews(id) {
            eval = reviews::evaluate_reviews(eval, &self.kinds);
        }
        eval.page = page_of(space, id, sp, panel, &self.trust);
        let mark = sp.marks.get(id).cloned();
        let mut drop_mark = mark.as_ref().is_some_and(|m| m.revision < panel.revision);
        let mut earned = None;
        // The mark is spent by the first evaluation of its revision that completes on current
        // inputs, whether it yields a manifest or stops on a problem: only that evaluation's
        // manifest can be approved by the create.
        let first = mark
            .as_ref()
            .filter(|m| m.revision == panel.revision && !eval.pending && sp.inputs_current());
        if let Some(mark) = first {
            drop_mark = true;
            if let Some(manifest) = &eval.manifest {
                if eval.approved.is_none() {
                    let view = TrustView {
                        file: &self.trust.file,
                        overlay: &self.overlay,
                    };
                    earned = creation_approval(
                        manifest,
                        id,
                        &mark.plugin_hash,
                        mark.origin,
                        wall,
                        &view,
                    );
                }
            }
        }
        if drop_mark {
            if let Some(sp) = self.spaces.get_mut(space) {
                sp.marks.remove(id);
            }
        }
        if let Some(approval) = earned {
            eval.approved = Some(approval.origin);
            eval.problem = None;
            eval.unapproved.clear();
            self.effects.push(SchedulerEffect::Log(format!(
                "trust space={} panel={} manifest={} origin={}",
                space.0,
                id,
                approval.hash,
                approval.origin.as_str()
            )));
            self.effects
                .push(SchedulerEffect::RecordApproval(approval.clone()));
            self.overlay.insert(approval.hash.clone(), approval);
            let evicts = self.overlay.len() > APPROVAL_OVERLAY_MAX;
            while self.overlay.len() > APPROVAL_OVERLAY_MAX {
                let oldest = self
                    .overlay
                    .iter()
                    .min_by(|a, b| (a.1.at_ms, a.0).cmp(&(b.1.at_ms, b.0)))
                    .map(|(hash, _)| hash.clone());
                match oldest {
                    Some(hash) => self.overlay.remove(&hash),
                    None => break,
                };
            }
            // Inserting a newer candidate can also displace a value-derived approval within
            // this space's bounded search, even if no overlay entry was evicted.
            self.recheck_shared_kind_fallbacks((!evicts).then_some(space));
        }
        if let Some(panel) = self.panel_mut(key) {
            updated_panels::note_in_use(&mut panel.in_use, &eval);
        }
        self.apply_evaluation(key, eval);
    }

    /// Invalidate just the retained draw when overlay changes withdraw its authority.
    /// There is no new input, run or selection turn.
    fn recheck_shared_kind_fallbacks(&mut self, only_space: Option<&SpaceId>) {
        let view = TrustView {
            file: &self.trust.file,
            overlay: &self.overlay,
        };
        let mut changed = Vec::new();
        for (space, state) in self
            .spaces
            .iter_mut()
            .filter(|(space, _)| only_space.is_none_or(|only| only == *space))
        {
            let mut cleared = false;
            for (id, panel) in &mut state.panels {
                if !panel.dependent
                    && panel.last_good.is_some()
                    && panel.eval.as_ref().is_some_and(|eval| {
                        is_kind_missing(eval)
                            && !shared_kind_fallback_approved(&view, panel, id, eval)
                    })
                {
                    panel.last_good = None;
                    panel.last_good_manifest = None;
                    cleared = true;
                }
            }
            if cleared {
                changed.push(space.clone());
            }
        }
        for space in changed {
            self.note_space(&space);
        }
    }

    fn apply_evaluation(&mut self, key: &Key, eval: Evaluation) {
        // A private view, of a popup or of reviews, draws no page.
        if !key.1.starts_with('@') {
            self.page_checks.insert(key.clone());
        }
        let runnable = eval.runnable();
        let hash = eval.hash.clone();
        let Some(space) = self.spaces.get(&key.0) else {
            return;
        };
        let created = space.created.contains(&key.1);
        let inputs_current = space.inputs_current();
        let Some(panel) = self.panel(key) else {
            return;
        };
        let dependent = panel.dependent || !eval.reads.is_empty();
        let view = TrustView {
            file: &self.trust.file,
            overlay: &self.overlay,
        };
        let keep_shared = shared_kind_fallback_approved(&view, panel, &key.1, &eval);
        let keep_dependent = dependent
            && is_kind_missing(&eval)
            && self.kind_fallback_approved(&key.1, panel, &eval);
        let switched = panel.dependent != dependent;
        let invalid = panel.approved_manifest.as_ref().is_some_and(|approved| {
            !eval.pending && (!runnable || Some(&approved.hash) != hash.as_ref()) && !keep_dependent
        });
        let authoritative_input = effective_input(&eval, panel.revision, None, None);
        let input = authoritative_input
            .as_ref()
            .map(|input| input.to_string())
            .or_else(|| eval.input.clone());
        let prev_runnable = panel.eval.as_ref().is_some_and(Evaluation::runnable);
        let prev_input = panel.eval.as_ref().and_then(|prev| prev.input.as_ref());
        let provider_changed =
            panel.eval.as_ref().and_then(Evaluation::view_emitter) != eval.view_emitter();
        let advance =
            !runnable && !dependent && (prev_runnable || prev_input != eval.input.as_ref());
        if switched {
            self.unqueue(&TargetKey::shared(key));
            self.projections.remove(key);
            self.remove_dependent_targets(key);
        }
        if dependent
            && !switched
            && (provider_changed
                || invalid
                || (!eval.pending && !runnable)
                || eval.resolved_independent())
        {
            // A definite refusal closes the old fence now. A second trust change before
            // the S1 turn cannot make an admission live again, even for the same manifest.
            let targets: Vec<_> = self.target_keys(key).collect();
            for target in targets {
                if target.audience == Audience::Explicit {
                    self.remove_target(&target);
                } else {
                    self.fence_target(&target);
                    self.drop_pages(&target);
                    if let Some(target) = self.target_mut(&target) {
                        target.eligible = false;
                        target.fallback = false;
                        target.effective_input = None;
                        target.last = None;
                    }
                }
            }
        }
        // An authorized missing kind can still show its grey draw. It has no current
        // input or pages, and the next provider change purges those retained results
        // before a client can reuse them, even when the original install returns.
        if switched || invalid || (provider_changed && !keep_dependent) {
            self.purge_dependent(key);
        }
        let shared = TargetKey::shared(key);
        if !dependent
            && !switched
            && self
                .target(&shared)
                .is_some_and(|target| !runnable || target.effective_input != authoritative_input)
        {
            self.drop_pages(&shared);
        }
        let generation = advance.then(|| self.allocate_generation()).flatten();
        let Some(panel) = self.panel_mut(key) else {
            return;
        };
        if switched {
            panel.shared = TargetState::default();
            panel.projection = ProjectionState::default();
            panel.gate = EventGate::default();
            panel.last_good = None;
            panel.last_good_manifest = None;
            panel.prev_runnable_input = None;
        }
        if invalid {
            panel.approved_manifest = None;
        }
        if provider_changed && !keep_shared {
            panel.last_good = None;
            panel.last_good_manifest = None;
            panel.shared.fresh_result = None;
        }
        if dependent && runnable && !eval.resolved_independent() {
            if provider_changed
                || created
                || (!prev_runnable && panel.eval.as_ref().is_some_and(|eval| eval.hash.is_some()))
            {
                panel.selection_priority = Priority::Jump;
            }
            panel.approved_manifest = eval
                .manifest
                .clone()
                .zip(hash.clone())
                .map(|(manifest, hash)| PriorManifest { manifest, hash });
        }
        panel.dependent = dependent;
        panel.install_evaluation(eval, inputs_current);
        if dependent {
            return;
        }
        panel.shared.effective_input = authoritative_input;
        if !runnable {
            if let Some(generation) = generation {
                panel.shared.generation = generation;
            } else if advance {
                panel.shared.running = None;
            }
            panel.shared.due = None;
            if !keep_shared {
                panel.last_good = None;
                panel.last_good_manifest = None;
            }
            panel.prev_runnable_input = None;
            panel.shared.trigger = None;
            panel.projection.wanted = false;
            self.projections.remove(key);
            self.unqueue(&TargetKey::shared(key));
            return;
        }
        if panel
            .last_good
            .as_ref()
            .is_some_and(|good| Some(&good.manifest_hash) != hash.as_ref())
        {
            panel.last_good = None;
            panel.last_good_manifest = None;
        }
        let admit = if !panel.shared.ever_admitted {
            Some(if created {
                Priority::Jump
            } else {
                Priority::Initial
            })
        } else if panel.prev_runnable_input != input {
            Some(Priority::Jump)
        } else {
            None
        };
        panel.prev_runnable_input = input;
        if let Some(priority) = admit {
            self.admit_shared(key, priority, Cause::Request);
        }
    }

    fn unqueue(&mut self, key: &TargetKey) {
        let Some(target) = self.target_mut(key) else {
            return;
        };
        let stamp = target.stamp;
        let queued = target.queued.take();
        let deferred = target.deferred.take();
        if let Some(priority) = queued {
            self.queue[priority.index()].remove(&stamp);
        }
        if deferred.is_some() {
            self.deferred.remove(&stamp);
        }
    }

    fn queued_total(&self) -> usize {
        self.queue.iter().map(BTreeMap::len).sum()
    }

    /// Defers the oldest runs of the lowest priority while the queue is over its limit.
    fn overflow(&mut self) {
        while self.queued_total() > self.limits.queue_max {
            let Some((stamp, key)) = self
                .queue
                .iter_mut()
                .find(|list| !list.is_empty())
                .and_then(BTreeMap::pop_first)
            else {
                return;
            };
            if let Some(target) = self.target_mut(&key) {
                target.deferred = target.queued.take();
            }
            self.deferred.insert(stamp, key);
        }
    }

    /// Queues deferred runs again, oldest first, while the queue has room. A panel that stopped
    /// being runnable is forgotten instead.
    fn refill(&mut self) {
        while self.queued_total() < self.limits.queue_max {
            let Some((stamp, key)) = self.deferred.pop_first() else {
                return;
            };
            let Some(target) = self.target_mut(&key) else {
                continue;
            };
            if let Some(level) = target.deferred.take() {
                target.queued = Some(level);
                self.queue[level.index()].insert(stamp, key);
            }
        }
    }

    /// Queues a run of the panel at `priority`, or raises the run it has waiting. A run that
    /// joins a priority takes a new stamp; one already waiting at that priority keeps its place.
    fn admit_shared(&mut self, key: &Key, priority: Priority, cause: Cause) -> bool {
        if let Some(admitted) = self.admit_projection(key) {
            return admitted;
        }
        self.admit(&TargetKey::shared(key), priority, cause)
    }

    fn admit(&mut self, key: &TargetKey, priority: Priority, cause: Cause) -> bool {
        let Some(target) = self.target(key) else {
            return false;
        };
        let waiting = target.waiting();
        // A waiting later page is no refresh, so it doesn't make this one a request.
        let refresh_waiting = waiting.is_some() && !target.pages.has_pending();
        let was_deferred = target.deferred.is_some();
        let old = target.stamp;
        let level = waiting.map_or(priority, |at| at.max(priority));
        let stamp = if waiting == Some(level) {
            Some(old)
        } else {
            let id = checked_id(&mut self.next_stamp);
            if id.is_none() {
                self.exhausted("queue stamp");
            }
            id
        };
        let generation = stamp.and_then(|_| self.allocate_generation());
        let (Some(stamp), Some(generation)) = (stamp, generation) else {
            self.fence_target(key);
            return false;
        };
        let Some(target) = self.target_mut(key) else {
            return false;
        };
        target.ever_admitted = true;
        target.generation = generation;
        let page_ended = target.pages.cancel_pending();
        target.fresh_result = None;
        target.due = None;
        let automatic = cause == Cause::Automatic;
        target.automatic = if refresh_waiting {
            target.automatic && automatic
        } else {
            automatic
        };
        if waiting == Some(level) && !was_deferred {
            if page_ended {
                self.page_ends.insert(key.panel.0.clone());
            }
            self.reuse_for_view(key);
            self.note_target(key);
            return true;
        }
        target.queued = Some(level);
        target.deferred = None;
        target.stamp = stamp;
        if page_ended {
            self.page_ends.insert(key.panel.0.clone());
        }
        match waiting {
            Some(_) if was_deferred => {
                self.deferred.remove(&old);
            }
            Some(at) => {
                self.queue[at.index()].remove(&old);
            }
            None => {}
        }
        self.queue[level.index()].insert(stamp, key.clone());
        self.overflow();
        self.reuse_for_view(key);
        self.note_target(key);
        true
    }

    /// Asks for a projection of an Events panel, which never queues and takes no permit: the
    /// next `pump` orders it, or, while one is in flight, once it lands. Returns whether the
    /// panel is an Events panel.
    fn admit_projection(&mut self, key: &Key) -> Option<bool> {
        let panel = self.panel(key)?;
        if !panel.projects() {
            return None;
        }
        let Some(generation) = self.allocate_generation() else {
            if let Some(panel) = self.panel_mut(key) {
                panel.projection = ProjectionState::default();
            }
            self.projections.remove(key);
            return Some(false);
        };
        let panel = self.panel_mut(key)?;
        panel.shared.ever_admitted = true;
        panel.shared.generation = generation;
        panel.shared.due = None;
        panel.projection.wanted = true;
        self.projections.insert(key.clone());
        self.note_space(&key.0);
        Some(true)
    }

    /// Orders the projections that are wanted and not in flight.
    fn dispatch_projections(&mut self, now: Millis) {
        for key in std::mem::take(&mut self.projections) {
            let Some(panel) = self.panel_mut(&key) else {
                continue;
            };
            if !panel.projection.wanted {
                continue;
            }
            if panel.projection.in_flight.is_some() {
                self.projections.insert(key);
                continue;
            }
            panel.projection.wanted = false;
            let Some((descriptor, patterns, keep)) = panel
                .eval
                .as_ref()
                .filter(|eval| eval.runnable())
                .and_then(|eval| eval.launch.as_ref())
                .and_then(|launch| match &launch.kind {
                    LaunchKind::Projection { patterns, keep } => {
                        let RunDescriptor::Registry(descriptor) = &launch.descriptor else {
                            return None;
                        };
                        Some((descriptor.clone(), Arc::clone(patterns), *keep))
                    }
                    LaunchKind::Loader { .. } | LaunchKind::Changes(_) => None,
                })
            else {
                continue;
            };
            let Some(ticket) = checked_id(&mut self.next_projection) else {
                self.exhausted("projection ticket");
                continue;
            };
            let Some(panel) = self.panel_mut(&key) else {
                continue;
            };
            // It reads every event up to now, so those dropped before it are in it too.
            let trigger = panel.shared.trigger.take().map(|trigger| trigger.cursor);
            if trigger.is_some() || panel.gate.dropped() > 0 {
                panel.gate.started(now);
            }
            panel.shared.due = None;
            panel.projection.in_flight = Some(ticket);
            let generation = panel.shared.generation;
            let order = ProjectOrder {
                space: key.0,
                panel: key.1,
                generation,
                ticket,
                descriptor,
                patterns,
                keep,
                trigger,
            };
            self.effects.push(SchedulerEffect::Project(order));
        }
    }

    /// Whether a run of the space may start now: a space permit is free and no change to its
    /// settings or lockfile is known whose read hasn't landed, so a run never starts with inputs
    /// the daemon knows are old.
    fn space_ready(&self, space: &SpaceId) -> bool {
        self.spaces
            .get(space)
            .is_some_and(|sp| sp.running < self.limits.space_permits && sp.inputs_current())
    }

    /// The next run of `priority` that may start, among the long runs or among the others,
    /// taken out of the queue or the deferred list, with its stamp. The priority's spaces take turns in byte order after the one it served
    /// last; in the chosen space its oldest run goes, queued or deferred. A local changes
    /// read, which is no long run, waits only for the one before it; `free` says whether the
    /// engine has a permit for the rest.
    fn take(&mut self, priority: Priority, long: bool, free: bool) -> Option<(TargetKey, u64)> {
        let mut ready: BTreeMap<SpaceId, bool> = BTreeMap::new();
        let reading = self.running.values().any(|slot| slot.local);
        let mut oldest: BTreeMap<SpaceId, (u64, bool)> = BTreeMap::new();
        let queued = self.queue[priority.index()]
            .iter()
            .map(|(stamp, key)| (*stamp, key, false));
        let deferred = self
            .deferred
            .iter()
            .filter(|(_, key)| {
                self.target(key).and_then(|target| target.deferred) == Some(priority)
            })
            .map(|(stamp, key)| (*stamp, key, true));
        for (stamp, key, from_deferred) in queued.chain(deferred) {
            if self.runs_long(key) != long {
                continue;
            }
            let space = &key.panel.0;
            let ok = if self.reads_locally(key) {
                !reading
                    && self
                        .spaces
                        .get(space)
                        .is_some_and(SpaceSched::inputs_current)
            } else {
                free && *ready
                    .entry(space.clone())
                    .or_insert_with(|| self.space_ready(space))
            };
            if !ok || self.held(key) {
                continue;
            }
            let best = oldest
                .entry(space.clone())
                .or_insert((stamp, from_deferred));
            if stamp < best.0 {
                *best = (stamp, from_deferred);
            }
        }
        let cursor = &self.turns(long).cursors[priority.index()];
        let (_, &(stamp, from_deferred)) = cursor
            .as_ref()
            .and_then(|last| oldest.iter().find(|(space, _)| *space > last))
            .or_else(|| oldest.iter().next())?;
        let key = if from_deferred {
            self.deferred.remove(&stamp)?
        } else {
            self.queue[priority.index()].remove(&stamp)?
        };
        if let Some(target) = self.target_mut(&key) {
            target.queued = None;
            target.deferred = None;
        }
        Some((key, stamp))
    }

    fn turns(&mut self, long: bool) -> &mut Turns {
        if long {
            &mut self.long_turns
        } else {
            &mut self.turns
        }
    }

    fn reads_locally(&self, key: &TargetKey) -> bool {
        self.panel(&key.panel)
            .and_then(|panel| panel.eval.as_ref())
            .and_then(|eval| eval.launch.as_ref())
            .is_some_and(|launch| matches!(launch.kind, LaunchKind::Changes(_)))
    }

    fn runs_long(&self, key: &TargetKey) -> bool {
        self.panel(&key.panel)
            .and_then(|panel| panel.eval.as_ref())
            .and_then(|eval| eval.launch.as_ref())
            .is_some_and(|launch| {
                matches!(launch.kind, LaunchKind::Loader { time_limit_secs, .. } if is_long_run(time_limit_secs))
            })
    }

    /// Whether one of the engine's permits is free, the long run's own aside.
    fn loader_permit_free(&self) -> bool {
        let loading = self
            .running
            .values()
            .filter(|slot| !slot.local && !slot.long);
        loading.count() < self.limits.host_permits
    }

    /// Whether the permit for a long run is free.
    fn long_permit_free(&self) -> bool {
        !self.running.values().any(|slot| slot.long)
    }

    /// Pauses dispatching until `until`: of long runs, or of the others.
    fn pause(&mut self, long: bool, until: Millis) {
        let paused = if long {
            &mut self.long_busy_until
        } else {
            &mut self.busy_until
        };
        *paused = (*paused).max(Some(until));
    }

    /// Whether the panel's waiting run is automatic work of an inactive space: it stays where it
    /// is, at its place, until the space is used again.
    fn held(&self, key: &TargetKey) -> bool {
        !self.runnable_target(key)
            || (self.inactive.contains(&key.panel.0)
                && self.target(key).is_some_and(|target| target.automatic))
    }

    fn runnable_target(&self, key: &TargetKey) -> bool {
        if self.details.entries.contains_key(&key.panel)
            && !matches!(key.audience, Audience::Client(id) if self.detail_ready(&key.panel, id))
        {
            return false;
        }
        let Some(panel) = self.panel(&key.panel) else {
            return false;
        };
        if !panel.eval.as_ref().is_some_and(Evaluation::runnable) {
            return false;
        }
        match key.audience {
            Audience::Shared => !panel.dependent,
            audience => {
                self.selection_bindings(&key.panel.0).is_some()
                    && panel.target(audience).is_some_and(|target| target.eligible)
                    && match audience {
                        Audience::Client(id) => self.selection_connected(id),
                        _ => true,
                    }
            }
        }
    }

    /// The next run to dispatch, among the long runs or among the others, taken out of its
    /// list; each kind has turns of its own. Jumps go first, then interval refreshes, then initial loads, except for a turn (D50, [`JUMP_STREAK_MAX`]): after three dispatches
    /// since the last initial load, a waiting initial load goes next; else, after three jumps
    /// since the last interval refresh, a waiting interval refresh goes next. Deferred runs
    /// wait at their own priority beside the queued ones, so the queue cap never holds one
    /// back.
    fn pick(&mut self, long: bool, free: bool) -> Option<(Priority, TargetKey, u64)> {
        let turns = self.turns(long);
        let mut order = Vec::with_capacity(5);
        if turns.since_initial >= JUMP_STREAK_MAX {
            order.push(Priority::Initial);
        }
        if turns.jumps_since_interval >= JUMP_STREAK_MAX {
            order.push(Priority::Interval);
        }
        order.extend([Priority::Jump, Priority::Interval, Priority::Initial]);
        order.into_iter().find_map(|priority| {
            let (key, stamp) = self.take(priority, long, free)?;
            Some((priority, key, stamp))
        })
    }

    fn dispatch(&mut self, priority: Priority, key: TargetKey, stamp: u64, now: Millis) {
        let Some(ticket) = checked_id(&mut self.next_ticket).map(RunTicket) else {
            self.exhausted("run ticket");
            self.fence_target(&key);
            return;
        };
        let Some(sp) = self.spaces.get_mut(&key.panel.0) else {
            return;
        };
        let panel = match self.details.entries.get_mut(&key.panel) {
            Some(detail) => Some(&mut detail.panel),
            None => sp.panels.get_mut(&key.panel.1),
        };
        let Some(panel) = panel else {
            return;
        };
        let Some((eval, launch)) = panel
            .eval
            .as_ref()
            .and_then(|eval| Some((eval, eval.launch.as_ref()?)))
            .filter(|(eval, _)| eval.runnable())
        else {
            return;
        };
        let (engine, changes) = match &launch.kind {
            LaunchKind::Loader {
                loader,
                time_limit_secs,
                allowed_cli,
                mcp_access,
                params_json,
                install,
            } => (
                Some((
                    Arc::clone(loader),
                    *time_limit_secs,
                    params_json.clone(),
                    allowed_cli.clone(),
                    mcp_access.clone(),
                    Arc::clone(install),
                )),
                ChangesTarget::default(),
            ),
            LaunchKind::Changes(target) => (None, target.clone()),
            LaunchKind::Projection { .. } => return,
        };
        let local = engine.is_none();
        let long = engine
            .as_ref()
            .is_some_and(|(_, secs, ..)| is_long_run(*secs));
        let manifest_hash = eval.hash.clone().unwrap_or_default();
        let descriptor = Arc::new(launch.descriptor.clone());
        let kind = eval.fill.clone();
        let provider = eval.provider.clone();
        let declared = Arc::clone(&launch.declared);
        let revision = panel.revision;
        let checkout = panel.checkout.clone();
        let emitter_install = engine
            .as_ref()
            .filter(|_| key.audience == Audience::Shared)
            .map(|(.., install)| Arc::clone(install));
        let paged = paging_of(&launch.descriptor).is_some();
        let page_run = panel
            .target(key.audience)
            .and_then(TargetState::live_page)
            .cloned();
        let shared_trigger = (key.audience == Audience::Shared && page_run.is_none())
            .then(|| panel.shared.trigger.take())
            .flatten()
            .map(|mut trigger| {
                trigger.coalesced = trigger.coalesced.saturating_add(panel.gate.started(now));
                trigger
            });
        let Some(target) = panel.target_mut(key.audience) else {
            return;
        };
        let page_dropped = page_run.is_none() && target.pages.cancel_pending();
        let trigger = if page_run.is_some() {
            None
        } else {
            shared_trigger.or_else(|| target.trigger.take())
        };
        let (generation, effective_input, page) = match &page_run {
            Some(run) => (
                run.generation,
                Some(Arc::clone(&run.input)),
                Some(PageContext {
                    cursor: Some(run.cursor.to_string()),
                }),
            ),
            None => (
                target.generation,
                target.effective_input.clone(),
                paged.then(PageContext::default),
            ),
        };
        let recent_through = sp.ring_head;
        let validation = ScheduledValidation {
            instance: self.selection.instance.clone(),
            ticket,
            descriptor: Arc::clone(&descriptor),
            kind: kind.clone(),
        };
        let effect = match engine {
            Some((loader, time_limit_secs, params, allowed_cli, mcp_access, _)) => {
                SchedulerEffect::Run(RunOrder {
                    ticket,
                    space: key.panel.0.clone(),
                    panel: key.panel.1.clone(),
                    generation,
                    manifest_hash: manifest_hash.clone(),
                    loader,
                    time_limit_secs,
                    params,
                    allowed_cli,
                    checkout,
                    mcp_access,
                    descriptor: (*descriptor).clone(),
                    page,
                    kind: kind.clone(),
                    trigger: trigger.clone().map(Box::new),
                    declared,
                    recent_through,
                    client_dependent: key.audience != Audience::Shared,
                    s2: S2RunOrder {
                        selection: target.selection.clone().map(Box::new),
                        validation,
                    },
                })
            }
            None => SchedulerEffect::ReadChanges(Box::new(ChangesOrder {
                ticket,
                space: key.panel.0.clone(),
                panel: key.panel.1.clone(),
                target: changes,
                asked: !target.automatic,
                cursor: page.and_then(|page| page.cursor).map(Arc::from),
                validation,
            })),
        };
        target.running = Some(ticket);
        let automatic = target.automatic;
        if !local {
            sp.running += 1;
        }
        self.running.insert(
            ticket,
            RunSlot {
                local,
                long,
                key: key.clone(),
                generation,
                priority,
                stamp,
                manifest_hash,
                descriptor,
                kind,
                provider,
                withdrawn: false,
                emitter_install,
                trigger,
                recent_through,
                automatic,
                revision,
                incarnation: target.incarnation,
                effective_input,
                page: page_run.map(|run| run.cursor),
                reply: None,
            },
        );
        let turns = self.turns(long);
        match priority {
            // The turns are between the runs the engine's permits are shared by.
            _ if local => {}
            Priority::Initial => turns.since_initial = 0,
            Priority::Interval => {
                turns.since_initial = turns.since_initial.saturating_add(1);
                turns.jumps_since_interval = 0;
            }
            Priority::Jump => {
                turns.since_initial = turns.since_initial.saturating_add(1);
                turns.jumps_since_interval = turns.jumps_since_interval.saturating_add(1);
            }
        }
        turns.cursors[priority.index()] = Some(key.panel.0.clone());
        if page_dropped {
            self.page_ends.insert(key.panel.0.clone());
        }
        self.effects.push(effect);
    }

    /// Refills the queue and dispatches until no permit is free or no waiting run may start:
    /// a free permit is never left idle while a ready run waits, in any space. A long run goes
    /// before the others, since there is one at a time and it needs one of its space's permits.
    fn pump(&mut self, now: Millis) {
        self.withdraw_stale();
        self.dispatch_projections(now);
        loop {
            self.refill();
            let over = |pause: Option<Millis>| pause.is_none_or(|until| until <= now);
            let loaders_free = over(self.busy_until) && self.loader_permit_free();
            let long_free = over(self.long_busy_until) && self.long_permit_free();
            let long = if long_free {
                self.pick(true, true)
            } else {
                None
            };
            let Some((priority, key, stamp)) = long.or_else(|| self.pick(false, loaders_free))
            else {
                return;
            };
            self.dispatch(priority, key, stamp, now);
        }
    }

    fn free_ticket(&mut self, ticket: RunTicket) -> Option<RunSlot> {
        let slot = self.running.remove(&ticket)?;
        if let Some(sp) = self.spaces.get_mut(&slot.key.panel.0) {
            sp.running = sp.running.saturating_sub(usize::from(!slot.local));
            if slot.reply.is_some() {
                self.replied.retain(|held| *held != ticket);
            }
        }
        Some(slot)
    }

    /// Whether `ticket` is the run its panel is waiting on, and no newer request has come.
    fn holds(&mut self, slot: &RunSlot, ticket: RunTicket) -> bool {
        let current = self.current(slot, ticket);
        if let Some(target) = self.target_mut(&slot.key) {
            if target.running == Some(ticket) {
                target.running = None;
            }
        }
        current
    }

    /// Accepts a terminal reply bound to this scheduler and this dispatch.
    pub fn apply_run_with_events(
        &mut self,
        ticket: RunTicket,
        completion: ValidatedScheduledCompletion,
        now: Millis,
        publication: PublicationContext<'_>,
    ) {
        if completion.seal.ticket != ticket || self.selection.instance != completion.seal.instance {
            return;
        }
        self.apply_terminal(
            ticket,
            TerminalReply::Finished(Box::new(completion)),
            now,
            Some(publication),
        );
    }

    fn apply_terminal(
        &mut self,
        ticket: RunTicket,
        reply: TerminalReply,
        now: Millis,
        mut publication: Option<PublicationContext<'_>>,
    ) {
        let Some(slot) = self.running.get(&ticket) else {
            return;
        };
        if slot.reply.is_some() {
            return;
        }
        let space = &slot.key.panel.0;
        if slot.key.audience != Audience::Shared
            && self.current(slot, ticket)
            && (self.selection_bindings(space).is_none() || self.detail_paused(&slot.key))
            && self
                .spaces
                .get(space)
                .is_some_and(|sp| !matches!(sp.selection, SelectionReadiness::Closed))
        {
            if let (Some(_), Some(slot)) =
                (self.spaces.get_mut(space), self.running.get_mut(&ticket))
            {
                slot.reply = Some((now, reply));
                self.replied.push(ticket);
            }
            return;
        }
        let current = self.finish_terminal(ticket, reply, now, now, publication.as_mut());
        if current {
            if let Some(publication) = publication {
                self.ingest_events(publication.bus, now);
            }
        }
        self.tick(now);
    }

    /// Takes back the single admission, even when the target has since been superseded.
    /// No effects are dispatched until the caller has applied the whole turn.
    fn finish_terminal(
        &mut self,
        ticket: RunTicket,
        reply: TerminalReply,
        replied_at: Millis,
        now: Millis,
        publication: Option<&mut PublicationContext<'_>>,
    ) -> bool {
        // An earlier completion in this same turn may have evicted a private page's base or
        // tail, so recheck before this one can publish or requeue: an unbased page stops being
        // current here and its reply is discarded.
        self.drop_unbased_detail_pages();
        let Some(slot) = self.free_ticket(ticket) else {
            return false;
        };
        // Before the check whether the run is still wanted: a refused long run says the place is
        // taken even when a newer request has replaced it.
        if (slot.long || slot.key.audience == Audience::Shared)
            && matches!(&reply, TerminalReply::Busy)
        {
            if let Some(until) = replied_at
                .0
                .checked_add(self.timing.busy_retry_ms)
                .map(Millis)
            {
                self.pause(slot.long, until);
            }
        }
        if !self.holds(&slot, ticket) || !self.runnable_target(&slot.key) {
            // Defensive: every path that gets here has already ended the page run.
            self.drop_page_run(&slot);
            return false;
        }
        match reply {
            TerminalReply::Skipped => self.requeue(&slot),
            TerminalReply::Busy => {
                if let Some(until) = replied_at
                    .0
                    .checked_add(self.timing.busy_retry_ms)
                    .map(Millis)
                {
                    if until > now {
                        self.pause(slot.long, until);
                    }
                    self.requeue(&slot);
                } else {
                    self.exhausted("busy deadline");
                }
            }
            TerminalReply::Finished(completion) => {
                self.finish_validated(slot, *completion, replied_at, now, publication);
            }
        }
        true
    }

    /// A page run's reply was dropped, so nothing will finish it: its pending page ends, which
    /// wakes the page ask waiting on it. A newer page the target has since admitted stays.
    fn drop_page_run(&mut self, slot: &RunSlot) {
        if slot.page.is_none() {
            return;
        }
        if let Some(target) = self.target_mut(&slot.key) {
            if target
                .pages
                .pending
                .as_ref()
                .is_some_and(|page| page.generation == slot.generation)
            {
                target.pages.cancel_pending();
            }
        }
        self.page_ends.insert(slot.key.panel.0.clone());
    }

    fn finish_validated(
        &mut self,
        slot: RunSlot,
        completion: ValidatedScheduledCompletion,
        replied_at: Millis,
        now: Millis,
        publication: Option<&mut PublicationContext<'_>>,
    ) {
        if slot.page.is_some()
            && self
                .target(&slot.key)
                .is_some_and(|target| target.pages.restoring())
        {
            self.step_restore(slot, completion, replied_at, now, publication);
            return;
        }
        let Some((slot, completion)) = self.start_restore(slot, completion, replied_at) else {
            return;
        };
        let mut result = completion.result;
        let page = completion.page;
        if result.outcome != RunOutcome::Failed {
            let mut good = last_good(&slot.ran(), &result, replied_at);
            good.row_refs = completion.row_refs;
            good.row_titles = completion.row_titles;
            attach_changes(&mut good, completion.changes);
            if !self.publish_validated(
                &slot,
                good,
                &result,
                completion.refreshed.as_ref(),
                page.as_ref(),
                now,
                publication,
            ) {
                result = failed_completion(
                    result.finished_unix_ms,
                    "result_unavailable",
                    "the scheduled result could not be retained and published",
                );
            }
        }
        self.finish_validated_reply(&slot, result, replied_at);
    }

    fn finish_validated_reply(&mut self, slot: &RunSlot, result: ScheduledResult, at: Millis) {
        if slot.page.is_some() {
            let failed = result.outcome == RunOutcome::Failed;
            let last = last_run(&slot.ran(), result);
            if let Some(target) = self.target_mut(&slot.key) {
                target.pages.finish(last);
            }
            if !failed {
                self.clear_failed_catch_up(&slot.key);
            }
            self.page_ends.insert(slot.key.panel.0.clone());
            self.note_target(&slot.key);
            return;
        }
        if slot.local {
            let failed = (result.outcome == RunOutcome::Failed).then(|| result.message.clone());
            if let Some(panel) = self.panel_mut(&slot.key.panel) {
                panel.failed_in = failed.map(|why| (chosen_worktree(&panel.file), why));
            }
        }
        let retry_secs = result.retry_secs;
        if let Some(target) = self.target_mut(&slot.key) {
            target.last = Some(last_run(&slot.ran(), result));
        }
        self.note_target(&slot.key);
        self.arm_interval(&slot.key, retry_secs, at);
    }

    /// A later page loaded after a failed catch-up: the target's last run is again the one
    /// that made its first page. Without that result the record stays, since a target with no
    /// last run reads as validating.
    fn clear_failed_catch_up(&mut self, key: &TargetKey) {
        let Some(panel) = self.panel(&key.panel) else {
            return;
        };
        let Some(target) = panel.target(key.audience).filter(|target| {
            target
                .last
                .as_ref()
                .is_some_and(|last| last.code.as_deref() == Some(LATER_PAGE_FAILED))
        }) else {
            return;
        };
        let good = match key.audience {
            Audience::Shared => panel.last_good.as_ref(),
            _ => target.drawn.and_then(|id| {
                self.selection
                    .cache
                    .get_by_id(&key.panel.0, &key.panel.1, id)
                    .map(|hit| &hit.value)
            }),
        };
        let Some(last) = good.map(|good| LastRun {
            generation: good.generation,
            outcome: if good.errors.is_some_and(|errors| errors > 0) {
                RunOutcome::Partial
            } else {
                RunOutcome::Ok
            },
            code: None,
            message: None,
            finished_unix_ms: good.finished_unix_ms,
            records: good.records,
            errors: good.errors,
            event: good.event,
            recent_through: good.recent_through,
        }) else {
            return;
        };
        if let Some(target) = self.target_mut(key) {
            target.last = Some(last);
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_validated(
        &mut self,
        slot: &RunSlot,
        mut good: LastGood,
        result: &ScheduledResult,
        refresh: Option<&ValidatedRefresh>,
        page: Option<&ResultPage>,
        now: Millis,
        publication: Option<&mut PublicationContext<'_>>,
    ) -> bool {
        let id = self.next_result_id;
        let Some(next) = id.checked_add(1) else {
            self.exhausted("result ID");
            return false;
        };
        good.result_id = id;
        if let Some(cursor) = slot.page.clone() {
            return self.publish_page(slot, &cursor, good, result, page, next);
        }
        let key = &slot.key.panel;
        let event = refresh
            .filter(|_| !self.details.entries.contains_key(key) && !is_reviews(&key.1))
            .zip(result.records)
            .map(|(refresh, count)| RefreshedEvent {
                topic: refresh.topic,
                panel: &key.1,
                count,
                as_of: &refresh.as_of,
                refs: &refresh.refs,
                titles: &refresh.titles,
            });
        let topic = event.as_ref().map(|event| event.topic);
        let prepared = if slot.key.audience == Audience::Shared {
            let Some(evict) = self.plan_shared_result(key, good.retained_bytes()) else {
                return false;
            };
            let Ok(prepared) = prepare_refresh(&mut self.spaces, slot, event, now, publication)
            else {
                return false;
            };
            self.keep_shared_result(key, good, evict);
            prepared
        } else {
            let Some(input) = slot.effective_input.as_ref() else {
                return false;
            };
            let selection = &mut self.selection;
            let retained_bytes = good.retained_bytes();
            let Some(admission) = selection.cache.prepare_sized(
                key.0.clone(),
                key.1.clone(),
                input.to_string(),
                RetainedResult {
                    result_id: id,
                    finished_at: good.finished_at,
                    outcome: if result.outcome == RunOutcome::Partial {
                        RetainedOutcome::Partial
                    } else {
                        RetainedOutcome::Ok
                    },
                    value: good,
                },
                retained_bytes,
            ) else {
                return false;
            };
            let Ok(prepared) = prepare_refresh(&mut self.spaces, slot, event, now, publication)
            else {
                return false;
            };
            let evicted = admission.commit();
            self.withdraw_draws(&evicted);
            if matches!(slot.key.audience, Audience::Client(_)) {
                if let Some(target) = self.target_mut(&slot.key) {
                    target.drawn = Some(id);
                    target.drawn_selection_stale = false;
                }
            }
            prepared
        };
        self.next_result_id = next;
        self.discard_pages(&slot.key, slot.effective_input.clone(), page);
        if let Some(target) = self.target_mut(&slot.key) {
            target.fresh_result = Some(id);
        }
        if let Some(append) = prepared {
            append.commit();
        } else if let (Some(topic), Some(parent)) = (topic, &slot.trigger) {
            self.log_event_loop_drop(&key.0, topic.name(), parent);
        }
        true
    }

    pub(crate) fn log_event_loop_drop(
        &mut self,
        space: &SpaceId,
        topic: &str,
        parent: &TriggerEvent,
    ) {
        let mut chain = parent
            .cause
            .as_ref()
            .map_or_else(Vec::new, |cause| cause.chain().to_vec());
        chain.push(EventAncestor {
            seq: parent.cursor.seq,
            topic: parent.topic.clone(),
        });
        let chain = serde_json::to_string(&chain).unwrap_or_default();
        self.effects.push(SchedulerEffect::Log(format!(
            "event loop dropped space={:?} topic={topic} chain={chain}",
            space.0
        )));
    }

    /// The engine skipped a withdrawn run: its permits come back, once, and nothing is
    /// recorded. A run its panel still waits on (it was withdrawn for a known change to the
    /// space's files) is queued again at its own priority and place. A ticket already answered
    /// changes nothing.
    pub fn apply_skipped(&mut self, ticket: RunTicket, now: Millis) {
        self.apply_terminal(ticket, TerminalReply::Skipped, now, None);
    }

    /// Puts a run its panel still waits on back at its own priority and place, unless the
    /// panel already has a run waiting.
    fn requeue(&mut self, slot: &RunSlot) {
        let Some(target) = self
            .target_mut(&slot.key)
            .filter(|target| target.waiting().is_none())
        else {
            return;
        };
        target.queued = Some(slot.priority);
        target.stamp = slot.stamp;
        target.trigger = slot.trigger.clone();
        target.automatic = slot.automatic;
        self.queue[slot.priority.index()].insert(slot.stamp, slot.key.clone());
        self.overflow();
    }

    /// Keeps what a run that its panel still waited on came to: its last run and, unless it
    /// failed, its last good result.
    fn record_result(&mut self, key: &Key, ran: Ran, result: ScheduledResult, now: Millis) {
        let mut result = result;
        if result.outcome != RunOutcome::Failed {
            let mut good = last_good(&ran, &result, now);
            if let Some(evict) = self.plan_shared_result(key, good.retained_bytes()) {
                if let Some(id) = checked_id(&mut self.next_result_id) {
                    good.result_id = id;
                    self.keep_shared_result(key, good, evict);
                } else {
                    self.exhausted("result ID");
                    result = failed_completion(
                        result.finished_unix_ms,
                        "result_unavailable",
                        "result IDs are exhausted",
                    );
                }
            } else {
                result = failed_completion(
                    result.finished_unix_ms,
                    "result_unavailable",
                    "the scheduled result could not be retained",
                );
            }
        }
        if let Some(panel) = self.panel_mut(key) {
            panel.shared.last = Some(last_run(&ran, result));
        }
        self.note_space(&key.0);
    }

    /// An Events panel's projection landed: `through` is the ring head it read to. It counts
    /// only if the panel's entry still waits on the order's ticket, so one for a panel since
    /// removed, even if the ID is back, is dropped. It is kept if the panel's generation is
    /// still the order's; a request or a changed param since has moved it on, and the one more
    /// projection that asked for is ordered now.
    pub fn apply_projection(
        &mut self,
        order: &ProjectOrder,
        result: ScheduledResult,
        through: Option<EventCursor>,
        now: Millis,
    ) {
        let key = (order.space.clone(), order.panel.clone());
        let Some(panel) = self.panel_mut(&key) else {
            return;
        };
        if panel.projection.in_flight != Some(order.ticket) {
            return;
        }
        panel.projection.in_flight = None;
        let current = panel.shared.generation == order.generation;
        let hash = panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| eval.hash.clone());
        if let (true, Some(manifest_hash)) = (current, hash) {
            let ran = Ran {
                generation: order.generation,
                manifest_hash,
                effective_input: None,
                subject: None,
                descriptor: Arc::new(RunDescriptor::Registry(order.descriptor.clone())),
                kind: None,
                provider: None,
                event: order.trigger,
                recent_through: through,
            };
            self.record_result(&key, ran, result, now);
        }
        self.pump(now);
    }

    /// Plans independent eviction in the existing order, without dropping any prior result.
    fn plan_shared_result(&self, key: &Key, bytes: usize) -> Option<Vec<Key>> {
        let remaining = self.limits.results_max_bytes.checked_sub(bytes)?;
        let other = || {
            self.spaces.iter().flat_map(|(space, sp)| {
                sp.panels.iter().filter_map(move |(id, panel)| {
                    (space != &key.0 || id != &key.1)
                        .then_some(panel.last_good.as_ref())
                        .flatten()
                        .map(|good| (good.finished_at, space, id, good.retained_bytes()))
                })
            })
        };
        let mut bytes =
            other().try_fold(0_usize, |sum, (_, _, _, bytes)| sum.checked_add(bytes))?;
        let mut evict = Vec::new();
        if bytes > remaining {
            let mut oldest: Vec<_> = other().collect();
            oldest.sort_unstable();
            for (_, space, id, size) in oldest {
                evict.push((space.clone(), id.clone()));
                bytes -= size;
                if bytes <= remaining {
                    break;
                }
            }
        }
        Some(evict)
    }

    fn keep_shared_result(&mut self, key: &Key, good: LastGood, evict: Vec<Key>) {
        if let Some(panel) = self.panel_mut(key) {
            panel.last_good_manifest = panel.eval.as_ref().and_then(|eval| {
                let kind = good.kind.as_ref()?;
                let fill = eval.fill.as_ref()?;
                if kind.hash != fill.kind_hash() || eval.hash.as_ref()? != &good.manifest_hash {
                    return None;
                }
                Some(PriorManifest {
                    manifest: eval.manifest.clone()?,
                    hash: good.manifest_hash.clone(),
                })
            });
            panel.note_worktree(&good);
            panel.last_good = Some(good);
        }
        for key in evict {
            if let Some(panel) = self.panel_mut(&key) {
                panel.last_good = None;
                panel.last_good_manifest = None;
            }
            self.note_space(&key.0);
        }
    }

    /// A target changed. A client or explicit target changes only what its dependent panel shows
    /// a client, so its space is compared, not marked (#332).
    fn note_target(&mut self, key: &TargetKey) {
        if self.details.entries.contains_key(&key.panel) {
            return;
        }
        if key.audience == Audience::Shared {
            self.note_space(&key.panel.0);
        } else {
            self.client_checks.insert(key.panel.0.clone());
        }
    }

    /// The engine had no place for the run: it goes back after the retry delay.
    pub fn apply_engine_busy(&mut self, ticket: RunTicket, now: Millis) {
        self.apply_terminal(ticket, TerminalReply::Busy, now, None);
    }

    /// Time has come to `now`: the busy pauses end and due interval runs are admitted.
    pub fn tick(&mut self, now: Millis) {
        if self.busy_until.is_some_and(|until| until <= now) {
            self.busy_until = None;
        }
        if self.long_busy_until.is_some_and(|until| until <= now) {
            self.long_busy_until = None;
        }
        let due: Vec<_> = self
            .timers()
            .filter(|(_, due)| *due <= now)
            .map(|(key, _)| key)
            .collect();
        for key in &due {
            if key.audience == Audience::Shared {
                self.admit_shared(&key.panel, Priority::Interval, Cause::Automatic);
            } else {
                self.admit(key, Priority::Interval, Cause::Automatic);
            }
        }
        self.pump(now);
    }

    /// The earliest time `tick` has work to do. An inactive space's due panels wait, so they
    /// arm no timer.
    pub fn next_deadline(&self) -> Option<Millis> {
        let waits = |long: bool| {
            self.queue
                .iter()
                .flat_map(BTreeMap::values)
                .chain(self.deferred.values())
                .any(|key| {
                    self.runs_long(key) == long && self.space_ready(&key.panel.0) && !self.held(key)
                })
        };
        let busy = self
            .busy_until
            .filter(|_| self.loader_permit_free() && waits(false));
        let long_busy = self
            .long_busy_until
            .filter(|_| self.long_permit_free() && waits(true));
        self.timers()
            .map(|(_, due)| due)
            .chain(busy)
            .chain(long_busy)
            .min()
    }

    fn timers(&self) -> impl Iterator<Item = (TargetKey, Millis)> + '_ {
        self.all_keys()
            .into_iter()
            .chain(self.details.entries.keys().cloned())
            .flat_map(|panel| self.target_keys(&panel))
            .filter_map(|key| self.interval_deadline(&key).map(|due| (key, due)))
    }

    fn interval_deadline(&self, key: &TargetKey) -> Option<Millis> {
        if self.inactive.contains(&key.panel.0)
            || (key.audience != Audience::Shared
                && !self.spaces.get(&key.panel.0)?.inputs_current())
        {
            return None;
        }
        // An Events panel's follow-up waits for the projection in flight.
        if self.panel(&key.panel)?.projection.busy() {
            return None;
        }
        let target = self.target(key)?;
        let due = target.due?;
        (target.idle() && self.runnable_target(key)).then_some(due)
    }

    /// Sets when an interval target runs next: after its interval, or sooner when the loader
    /// asked for it (`retry_secs`), but not before the shortest interval there is.
    fn arm_interval(&mut self, key: &TargetKey, retry_secs: Option<u32>, now: Millis) {
        if key.audience == Audience::Explicit {
            return;
        }
        let Some(panel) = self.panel(&key.panel) else {
            return;
        };
        let Some(RefreshPolicy::Interval { secs }) = panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| eval.policy.as_ref())
        else {
            return;
        };
        let wait = retry_secs.map_or(*secs, |retry| retry.max(INTERVAL_MIN_SECS).min(*secs));
        let due = now.0.checked_add(u64::from(wait) * 1_000).map(Millis);
        if let Some(target) = self.target_mut(key).filter(|target| target.idle()) {
            target.due = due;
            if due.is_none() {
                self.exhausted("interval deadline");
            }
        }
    }

    /// Whether every panel's flags and the lists agree, and the queue is within its limit.
    pub fn queue_consistency(&self) -> Result<(), String> {
        if self.queued_total() > self.limits.queue_max {
            return Err(format!(
                "the queue holds {} runs; the limit is {}",
                self.queued_total(),
                self.limits.queue_max
            ));
        }
        let mut seen: BTreeSet<(Option<usize>, &TargetKey)> = BTreeSet::new();
        for (level, list) in self.queue.iter().enumerate() {
            for (stamp, key) in list {
                let panel = self.target(key);
                let flag = panel.and_then(|panel| panel.queued);
                if flag.map(Priority::index) != Some(level) {
                    return Err(format!(
                        "{key:?} is in list {level} but its flag is {flag:?}"
                    ));
                }
                if panel.map(|panel| panel.stamp) != Some(*stamp) {
                    return Err(format!("{key:?} is in list {level} under another stamp"));
                }
                if !seen.insert((Some(level), key)) {
                    return Err(format!("{key:?} is twice in list {level}"));
                }
            }
        }
        for (stamp, key) in &self.deferred {
            let panel = self.target(key);
            if panel.and_then(|panel| panel.deferred).is_none() {
                return Err(format!("{key:?} is on the deferred list without its flag"));
            }
            if panel.map(|panel| panel.stamp) != Some(*stamp) {
                return Err(format!("{key:?} is deferred under another stamp"));
            }
            if !seen.insert((None, key)) {
                return Err(format!("{key:?} is twice on the deferred list"));
            }
        }
        for key in self.all_keys().iter().flat_map(|key| self.target_keys(key)) {
            if let Some(panel) = self.target(&key) {
                if panel.queued.is_some() && panel.deferred.is_some() {
                    return Err(format!("{key:?} is queued and deferred"));
                }
                if let Some(level) = panel.queued {
                    if !seen.contains(&(Some(level.index()), &key)) {
                        return Err(format!("{key:?} is flagged queued but isn't in its list"));
                    }
                }
                if panel.deferred.is_some() && !seen.contains(&(None, &key)) {
                    return Err(format!("{key:?} is flagged deferred but isn't on the list"));
                }
            }
        }
        for (space, sp) in &self.spaces {
            let slots = self
                .running
                .values()
                .filter(|slot| &slot.key.panel.0 == space && !slot.local);
            if sp.running != slots.clone().count() {
                return Err(format!("{space:?} has inconsistent run permits"));
            }
        }
        let replied: BTreeSet<_> = self.replied.iter().copied().collect();
        if replied.len() != self.replied.len()
            || replied
                != self
                    .running
                    .iter()
                    .filter_map(|(ticket, slot)| slot.reply.is_some().then_some(*ticket))
                    .collect()
        {
            return Err("inconsistent pending replies".to_owned());
        }
        Ok(())
    }
}

fn prepare_refresh<'a>(
    spaces: &mut BTreeMap<SpaceId, SpaceSched>,
    slot: &RunSlot,
    event: Option<RefreshedEvent<'_>>,
    now: Millis,
    publication: Option<&'a mut PublicationContext<'_>>,
) -> Result<Option<PreparedAppend<'a>>, RefreshAppendRefusal> {
    let Some(event) = event else {
        return Ok(None);
    };
    let publication = publication.ok_or(RefreshAppendRefusal::EpochUnavailable)?;
    let space = &slot.key.panel.0;
    if let Some(sp) = spaces.get_mut(space) {
        sp.events.anchor(publication.bus, space);
    }
    let at = AppendTime {
        now,
        time_ms: publication.wall,
    };
    match publication.bus.prepare_refreshed(
        space,
        event,
        at,
        slot.trigger.as_ref(),
        &mut publication.reserve_epoch,
    ) {
        Ok(append) => Ok(Some(append)),
        Err(RefreshAppendRefusal::LoopLimit) => Ok(None),
        Err(refusal) => Err(refusal),
    }
}

fn failed_completion(finished_unix_ms: u64, code: &str, message: &str) -> ScheduledResult {
    ScheduledResult {
        finished_unix_ms,
        outcome: RunOutcome::Failed,
        code: Some(code.to_owned()),
        message: Some(message.to_owned()),
        records: None,
        errors: None,
        as_of_unix_ms: None,
        text: None,
        retry_secs: None,
    }
}

fn last_run(ran: &Ran, result: ScheduledResult) -> LastRun {
    LastRun {
        generation: ran.generation,
        outcome: result.outcome,
        code: result.code,
        message: result.message,
        finished_unix_ms: result.finished_unix_ms,
        records: result.records,
        errors: result.errors,
        event: ran.event,
        recent_through: ran.recent_through,
    }
}

fn last_good(ran: &Ran, result: &ScheduledResult, now: Millis) -> LastGood {
    let text = result.text.clone().unwrap_or_else(|| Arc::from(""));
    LastGood {
        result_id: 0,
        generation: ran.generation,
        manifest_hash: ran.manifest_hash.clone(),
        effective_input: ran.effective_input.clone(),
        subject: ran.subject.clone(),
        finished_unix_ms: result.finished_unix_ms,
        finished_at: now,
        as_of_unix_ms: result.as_of_unix_ms.unwrap_or(result.finished_unix_ms),
        records: result.records,
        errors: result.errors,
        bytes: text.len(),
        row_refs: None,
        row_titles: None,
        changes: None,
        text,
        descriptor_hash: ran.descriptor.hash(),
        descriptor: Arc::clone(&ran.descriptor),
        kind: ran.kind.as_deref().map(|kind| ResultKind {
            hash: kind.kind_hash().to_owned(),
            definition: kind.raw_definition().clone(),
            provider: ran.provider.clone(),
        }),
        event: ran.event,
        recent_through: ran.recent_through,
    }
}

/// What a local changes result carries beside its records, and what its comments are filed under.
fn attach_changes(good: &mut LastGood, changes: Option<Box<ChangesSummary>>) {
    good.subject = changes
        .as_ref()
        .map(|changes| changes_subject(&changes.head))
        .or(good.subject.take());
    good.changes = changes;
}

fn status_of(id: &str, panel: &PanelSched, now: Millis) -> PluginPanelStatus {
    let waiting = !panel.shared.idle() || panel.projection.busy();
    let Some(eval) = panel.eval.as_ref().filter(|eval| !eval.pending) else {
        return PluginPanelStatus {
            panel: id.to_owned(),
            revision: panel.revision,
            state: PanelState::Validating,
            plugin: Evaluation::pending(panel.file.reference.to_string()).facts,
            params: None,
            trust: None,
            run: None,
            problem: None,
        };
    };
    let state = match &eval.problem {
        None if waiting => PanelState::Fetching,
        _ => wire_state(eval, panel),
    };
    let trust = match (&eval.hash, &eval.manifest) {
        (Some(hash), Some(manifest)) => Some(TrustStatus {
            approved: eval.approved.is_some(),
            manifest_hash: hash.clone(),
            origin: eval.approved,
            unapproved_settings: eval.unapproved.clone(),
            manifest: manifest.canonical_json(),
        }),
        _ => None,
    };
    let mut run = eval.policy.clone().map(|policy| {
        if panel.dependent {
            return RunStatus {
                policy,
                generation: 0,
                queued: false,
                deferred: false,
                running: false,
                dropped: 0,
                last: None,
                last_good: None,
                stream: None,
            };
        }
        run_status(
            &panel.shared,
            policy,
            panel.last_good.as_ref(),
            now,
            is_kind_missing(eval),
            panel.gate.dropped(),
            panel.projection.busy(),
        )
    });
    if let Some(run) = &mut run {
        run.running = !panel.dependent
            && (panel.shared.running.is_some() || panel.projection.in_flight.is_some());
    }
    PluginPanelStatus {
        panel: id.to_owned(),
        revision: panel.revision,
        state,
        plugin: eval.facts.clone(),
        params: eval.params.clone(),
        trust,
        run,
        problem: eval.problem.clone(),
    }
}

fn last_good_status(good: &LastGood, mark: LastGoodMark) -> LastGoodStatus {
    LastGoodStatus {
        result_id: good.result_id,
        generation: good.generation,
        finished_unix_ms: good.finished_unix_ms,
        records: good.records,
        errors: good.errors,
        mark,
        event: good.event,
        recent_through: good.recent_through,
    }
}

fn overlay_selected_run(status: &mut PluginPanelStatus, run: RunStatus) {
    if status.problem.is_none() {
        status.state = if run.queued || run.deferred || run.running {
            PanelState::Fetching
        } else if run
            .last
            .as_ref()
            .is_some_and(|last| last.outcome == RunOutcome::Failed)
        {
            PanelState::Failed
        } else if run.last_good.is_some() || run.last.is_some() {
            PanelState::Validated
        } else {
            PanelState::Validating
        };
    }
    status.run = Some(run);
}

/// Whether the run failed over the draw it left. A failed catch-up leaves it as it was.
fn fails_the_draw(last: &LastRun) -> bool {
    last.outcome == RunOutcome::Failed && last.code.as_deref() != Some(LATER_PAGE_FAILED)
}

fn run_status(
    target: &TargetState,
    policy: RefreshPolicy,
    good: Option<&LastGood>,
    now: Millis,
    kind_missing: bool,
    dropped: u32,
    projecting: bool,
) -> RunStatus {
    let last_good = good.map(|good| {
        let failed = kind_missing
            || target
                .last
                .as_ref()
                .is_some_and(|last| fails_the_draw(last) && last.generation >= good.generation);
        let stale = target.refreshing()
            || projecting
            || (target.effective_input.is_some()
                && target.incarnation.is_some()
                && good.generation != target.generation)
            || matches!(policy, RefreshPolicy::OnEvent { .. } if dropped > 0)
            || matches!(policy, RefreshPolicy::Interval { secs }
                if now.0.saturating_sub(good.finished_at.0) >= u64::from(secs) * 1_000);
        last_good_status(
            good,
            if failed {
                LastGoodMark::Failed
            } else if stale {
                LastGoodMark::Stale
            } else {
                LastGoodMark::Current
            },
        )
    });
    RunStatus {
        policy,
        generation: target.generation,
        queued: target.queued.is_some(),
        deferred: target.deferred.is_some(),
        running: target.running.is_some(),
        dropped,
        last: target.last.clone(),
        last_good,
        stream: None,
    }
}

/// Whether the panel stopped because a kind it fills or follows doesn't resolve: its last good
/// result is kept, marked failed.
fn is_kind_missing(eval: &Evaluation) -> bool {
    eval.problem
        .as_ref()
        .is_some_and(|problem| problem.code == ProblemCode::KindMissing)
}

/// A plugin panel's state as a client is told it: never a queued or running loader.
fn wire_state(eval: &Evaluation, panel: &PanelSched) -> PanelState {
    match &eval.problem {
        Some(problem) if problem.code == ProblemCode::Untrusted => PanelState::Untrusted,
        Some(_) => PanelState::Failed,
        None => match &panel.shared.last {
            Some(last) if last.outcome == RunOutcome::Failed => PanelState::Failed,
            Some(_) => PanelState::Validated,
            None => PanelState::Validating,
        },
    }
}

/// The evaluation, manifest and manifest hash of a panel that has them, else why not.
fn manifest_of(panel: &PanelSched) -> Result<(&Evaluation, &ExecutionManifest, &str), String> {
    let eval = panel
        .eval
        .as_ref()
        .filter(|eval| !eval.pending)
        .ok_or_else(|| MANIFEST_STILL_READING.to_owned())?;
    match (&eval.manifest, &eval.hash) {
        (Some(manifest), Some(hash)) => Ok((eval, manifest, hash)),
        _ => Err(eval.problem.as_ref().map_or_else(
            || {
                if eval.facts.availability == Some(Availability::BuiltIn) {
                    NO_MANIFEST_BUILT_IN.to_owned()
                } else {
                    MANIFEST_STILL_READING.to_owned()
                }
            },
            |problem| problem.message.clone(),
        )),
    }
}

fn active_fill<'a>(space: &SpaceSched, panel: &'a PanelSched) -> Option<&'a Kind> {
    if !space.inputs_current()
        || matches!(space.settings.state, SlotState::Unusable(_))
        || matches!(space.lock.state, SlotState::Unusable(_))
    {
        return None;
    }
    panel.eval.as_ref()?.fill.as_deref()
}

fn announcement_of(id: &str, panel: &PanelSched, fill: Option<&Kind>) -> PanelAnnouncement {
    let eval = panel.eval.as_ref().filter(|eval| !eval.pending);
    let state = eval.map_or(PanelState::Validating, |eval| wire_state(eval, panel));
    let failed_last = panel
        .shared
        .last
        .as_ref()
        .filter(|last| last.outcome == RunOutcome::Failed);
    let error = match eval.and_then(|eval| eval.problem.as_ref()) {
        Some(problem) => Some((problem.code.as_str().to_owned(), problem.message.clone())),
        None if state == PanelState::Failed => failed_last.map(|last| {
            (
                last.code.clone().unwrap_or_else(|| "failed".to_owned()),
                last.message.clone().unwrap_or_default(),
            )
        }),
        None => None,
    };
    let result = panel.last_good.as_ref().map(|good| {
        let mut announced = announced_good(
            good,
            if eval.is_some_and(is_kind_missing)
                || failed_last
                    .is_some_and(|last| fails_the_draw(last) && last.generation >= good.generation)
            {
                LastGoodMark::Failed
            } else {
                LastGoodMark::Current
            },
            Some(panel.shared.generation),
            panel.shared.fresh_result == Some(good.result_id)
                && panel.shared.generation == good.generation,
        );
        announced.later_pages = panel.shared.later_page_ids();
        announced
    });
    PanelAnnouncement {
        panel: id.to_owned(),
        state,
        reference: eval.map_or_else(
            || panel.file.reference.to_string(),
            |eval| eval.facts.reference.clone(),
        ),
        policy: eval.and_then(|eval| eval.policy.clone()),
        manifest_hash: eval
            .filter(|eval| eval.facts.availability != Some(Availability::BuiltIn))
            .and_then(|eval| eval.hash.clone()),
        kind: fill.map(|kind| PanelKind {
            id: kind.id().to_string(),
            hash: kind.kind_hash().to_owned(),
        }),
        failed_generation: failed_last
            .filter(|_| result.is_none() && error.is_some() && state == PanelState::Failed)
            .filter(|_| eval.and_then(|eval| eval.problem.as_ref()).is_none())
            .map(|last| last.generation),
        error,
        result,
        selection_empty: false,
        sources: eval
            .filter(|eval| eval.problem.is_none())
            .and_then(|eval| eval.sources.clone()),
        worktree: chosen_worktree(&panel.file).and_then(|name| {
            let listed = panel.worktree_named(&name)?.clone();
            Some((name, listed))
        }),
    }
}

fn announced_good(
    good: &LastGood,
    mark: LastGoodMark,
    target_generation: Option<u64>,
    fresh_publication: bool,
) -> AnnouncedResult {
    AnnouncedResult {
        result_id: good.result_id,
        generation: good.generation,
        descriptor_hash: good.descriptor_hash.clone(),
        record_type: good.descriptor.name().to_owned(),
        bytes: good.bytes as u64,
        records: good.records.unwrap_or(0) as u64,
        errors: good.errors.unwrap_or(0) as u64,
        records_capped: good.descriptor.is_table() && good.records == Some(TABLE_RECORDS_MAX),
        as_of_unix_ms: good.as_of_unix_ms,
        finished_unix_ms: good.finished_unix_ms,
        failed: mark == LastGoodMark::Failed,
        stale: mark == LastGoodMark::Stale,
        target_generation,
        fresh_publication,
        later_pages: Vec::new(),
        subject: good.subject.clone(),
        changes: good.changes.clone(),
    }
}

/// What a refused `check_place` says while the space's files haven't had their first read.
const PLACE_STILL_READING: &str =
    "the space's settings and plugin lockfile are still being read; try again";

impl Scheduler {
    /// A user placed the plugin panel `panel` at `revision` from the picker, resolving the plugin
    /// with hash `plugin_hash`. Its first manifest may be approved by that write, with origin
    /// `user`.
    pub fn mark_user_created(
        &mut self,
        space: &SpaceId,
        panel: &str,
        revision: u64,
        plugin_hash: &str,
        now: Millis,
        wall: u64,
    ) {
        self.mark_created(space, panel, revision, plugin_hash, Origin::User, now, wall);
    }

    /// What `create_and_place` checks before it writes a plugin panel: stricter than
    /// [`Scheduler::check_create`]. The plugin must resolve against the space's lockfile and the
    /// parameters against its settings, both as last read, so the panel is runnable as created
    /// bar its approval; the plugin's hash. A read in flight doesn't change that, and a space
    /// whose files haven't had a first read is refused. The built-in Events panel is checked as
    /// `check_create` checks it, before and without any space file.
    pub fn check_place(
        &self,
        space: &SpaceId,
        file: &PluginPanelFile,
    ) -> Result<String, CreateRefusal> {
        // The built-in Events panel has no install, lockfile or settings to read: its params are
        // checked against its own schema, exactly as `create_panel` checks them.
        if is_built_in_reference(&file.reference) {
            return self.check_create(space, file);
        }
        let refuse = |field: &'static str, message: String| CreateRefusal { field, message };
        let sp = self
            .spaces
            .get(space)
            .filter(|sp| !sp.settings.unread() && !sp.lock.unread())
            .ok_or_else(|| refuse("plugin", PLACE_STILL_READING.to_owned()))?;
        let resolved = resolve(
            &file.reference,
            &space.0,
            &self.trust.plugins,
            &lock_input(&sp.lock),
        )
        .map_err(|stopped| refuse("plugin", stopped.1.message))?;
        resolve_panel_kinds(
            &resolved,
            &space.0,
            &self.trust.plugins,
            &lock_input(&sp.lock),
            &self.kinds,
        )
        .map_err(|problem| refuse("plugin", problem.message))?;
        resolve_params(
            &resolved.panel_type.params,
            &file.params,
            settings_input(&sp.settings),
        )
        .map_err(|problem| refuse("params", problem.message))?;
        Ok(resolved.plugin.hash.clone())
    }

    /// A save of a space setting landed: the file now holds `settings`, whose bytes hash to
    /// `hash`, and `trust` is the trust state after the value's approval, when it was recorded.
    /// Every panel of the space is evaluated again, and one whose manifest changed and still runs
    /// is queued as a jump whatever its refresh policy. A read in flight still lands and still
    /// counts.
    pub fn setting_saved(
        &mut self,
        space: &SpaceId,
        settings: SpaceSettings,
        hash: ContentHash,
        trust: Option<HostTrustSnapshot>,
        now: Millis,
        wall: u64,
    ) {
        if trust.is_some() {
            self.invalidate_all_selection();
        } else {
            self.invalidate_selection(space);
        }
        if let Some(sp) = self.spaces.get_mut(space) {
            sp.settings.state = SlotState::Loaded(settings);
            sp.settings_hash = Some(hash);
            self.settings_turn += 1;
        }
        self.listing_changed.insert(space.clone());
        match trust {
            Some(snapshot) => self.apply_trust(snapshot, now, wall),
            None => {
                self.reevaluate_space(space, wall);
                self.pump(now);
                self.note_space(space);
            }
        }
    }

    /// The plugins `space` offers and its settings, as last read. The settings are `Loading`
    /// until both the settings and the lockfile have had their first read, and a lockfile that
    /// is unread or missing pins nothing.
    pub fn plugin_listing(&self, space: &SpaceId) -> SpaceListing {
        let sp = self.spaces.get(space);
        let lock = sp.map_or(LockInput::Missing, |sp| lock_input(&sp.lock));
        let settings = match sp {
            Some(sp) if !sp.settings.unread() && !sp.lock.unread() => match &sp.settings.state {
                SlotState::Missing => SettingsView::Missing,
                SlotState::Loaded(settings) => SettingsView::Loaded(settings.values.clone()),
                SlotState::Unusable(reason) => SettingsView::Unusable(reason.clone()),
                SlotState::Unread => SettingsView::Loading,
            },
            _ => SettingsView::Loading,
        };
        SpaceListing {
            plugins: list_plugins(&space.0, &self.trust.plugins, &lock, &self.kinds),
            settings,
        }
    }

    /// The kinds a panel type in `space` can fill (`list_kinds`), or `None` until the host's
    /// trust snapshot is accepted and the space's plugin lockfile has had its first read.
    pub fn kind_listing(&self, space: &SpaceId) -> Option<Vec<ListedKind>> {
        let lock = self.kinds_lock(space)?;
        Some(list_kinds(
            &space.0,
            &self.trust.plugins,
            &lock,
            &self.kinds,
        ))
    }

    /// `reference` as a panel type of another plugin naming it would fill it in `space`
    /// (`get_kind`); `None` as for `kind_listing`.
    pub fn space_kind(
        &self,
        space: &SpaceId,
        reference: &KindRef,
    ) -> Option<Result<Arc<Kind>, String>> {
        let lock = self.kinds_lock(space)?;
        Some(space_kind(
            reference,
            &space.0,
            &self.trust.plugins,
            &lock,
            &self.kinds,
        ))
    }

    fn kinds_lock(&self, space: &SpaceId) -> Option<LockInput<'_>> {
        let sp = self.spaces.get(space)?;
        (self.trust_accepted && !sp.lock.unread()).then(|| lock_input(&sp.lock))
    }

    /// The settings of `space` as last read: `None` before the first read, and the reason when the
    /// file can't be used.
    pub fn space_settings(&self, space: &SpaceId) -> Option<Result<Option<&SpaceSettings>, &str>> {
        match &self.spaces.get(space)?.settings.state {
            SlotState::Unread => None,
            SlotState::Missing => Some(Ok(None)),
            SlotState::Loaded(settings) => Some(Ok(Some(settings))),
            SlotState::Unusable(reason) => Some(Err(reason)),
        }
    }

    /// Changes whenever [`Scheduler::space_settings`] may say something else.
    pub fn settings_turn(&self) -> u64 {
        self.settings_turn
    }

    /// The spaces whose plugin listing may have changed since the last call.
    pub fn take_listing_changes(&mut self) -> Vec<SpaceId> {
        std::mem::take(&mut self.listing_changed)
            .into_iter()
            .collect()
    }
}

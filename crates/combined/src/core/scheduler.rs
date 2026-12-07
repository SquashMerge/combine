//! The run scheduler: which plugin panels' loaders run, when, and with what (SPEC.md, Plugins
//! and Loaders). It evaluates each plugin panel (its plugin, its parameters, its execution
//! manifest and the approval of that manifest's hash), queues runs by priority, hands them out
//! under host and space permits, and keeps the last good result in memory. Pure: no I/O and no
//! clock. Time comes in as arguments, files are read by the caller (`ReadSpaceFile`) and loaders
//! are run by the caller (`Run`).

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::Arc;

use super::event_bus::EventBus;
use super::event_delivery::pattern_matches;
use super::event_projection::parse_topics_param;
use super::event_triggers::{
    check_payload, compile_triggers, payload_passes, trigger_listeners, CompiledTrigger, EventGate,
    GateDecision, TableEntry, TriggerCursor, TriggerEvent, TriggerListeners, TriggerRejection,
};
use super::kinds::{resolve_panel_kinds, KindIndex};
use super::panel_store::{PanelApiError, PluginPanelEntry};
use super::params::{check_panel_params, resolve_params, ParamLevel, ResolvedParam, SettingsInput};
use super::plugin_listing::{list_plugins, SettingsView, SpaceListing};
use super::plugins::{
    events_descriptor, events_facts, events_param_schema, events_params_digest,
    is_events_reference, kind_descriptor, panel_descriptor, resolve, Availability, LockInput,
    PluginFacts,
};
use super::records::{descriptor_hash, Descriptor, Schema, TABLE_RECORDS_MAX};
use super::streams::{RunInputs, StreamStatus};
use super::trust::{
    creation_approval, input_hash, user_approval, ExecutionManifest, Problem, ProblemCode,
    TrustView,
};
use crate::model::EventTrigger;
use crate::model::{
    parse_plugin_lock, parse_space_settings, ContentHash, EventCursor, ManifestApproval, Millis,
    Origin, PluginLock, PluginPanelFile, Provenance, RefreshPolicy, SpaceFile, SpaceId,
    SpaceSettings,
};
use crate::ports::{HostTrustSnapshot, StoreError, StoredFile, StreamRequest, ENGINE_CONCURRENCY};
use combine_protocol::PanelState;

/// How many loader runs SPEC.md lets a host run at once.
pub const SPEC_HOST_RUNS: usize = 8;
/// How many loader runs SPEC.md lets one space run at once.
pub const SPEC_SPACE_RUNS: usize = 3;
/// The most runs that wait for a permit; past that the oldest lowest-priority run is deferred.
pub const QUEUE_MAX: usize = 64;
/// The most bytes of last good result text the host holds.
pub const RESULTS_MAX_BYTES: usize = 134_217_728;
/// The most approvals the daemon holds in memory until trust.json shows them.
pub const APPROVAL_OVERLAY_MAX: usize = 4_096;
/// The turn rule (D50): after this many dispatches since the last initial load, a waiting
/// initial load goes next; else, after this many jumps since the last interval refresh, a
/// waiting interval refresh goes next. Queued or deferred, the waiting run takes the turn.
pub const JUMP_STREAK_MAX: u32 = 3;
/// How long dispatching pauses after the engine answered Busy.
pub const BUSY_RETRY_MS: u64 = 1_000;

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
    /// The resolved parameters as the JSON text of an object: `ctx.params`.
    pub params: String,
    /// The CLI labels the plugin declares.
    pub allowed_cli: Vec<String>,
    pub descriptor: Descriptor,
    /// The event that started the run, with the envelope captured when it was admitted; `None`
    /// for an initial load, an interval refresh or a request. Boxed so a [`SchedulerEffect`]
    /// stays small.
    pub trigger: Option<Box<TriggerEvent>>,
    /// The panel's trigger topics, in manifest order; empty for a panel with no `on_event`.
    pub declared: Arc<[String]>,
    /// The space's ring head when the run was dispatched: the newest event `ctx.events.recent`
    /// may read. `None` while the space had no bus.
    pub recent_through: Option<EventCursor>,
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
    ReadSpaceFile { space: SpaceId, file: SpaceFile },
    /// Run this loader and answer with a [`RunDone`].
    Run(RunOrder),
    /// Read the ring, make the Events panel's lines off the server loop and answer with
    /// [`Scheduler::apply_projection`]. It needs no permit and never queues.
    Project(ProjectOrder),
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
}

/// What a spawned run reports back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunDone {
    Finished {
        ticket: RunTicket,
        result: Box<ScheduledResult>,
        /// The panel the run was for, and its generation when the run was ordered.
        space: SpaceId,
        panel: String,
        generation: u64,
        /// What the run asked to stream (`ctx.cli.stream`), if it did.
        stream: Option<StreamRequest>,
        /// What a stream's lines runs need of the run.
        inputs: Box<RunInputs>,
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
    pub finished_unix_ms: u64,
    pub finished_at: Millis,
    pub as_of_unix_ms: u64,
    pub records: Option<usize>,
    pub errors: Option<usize>,
    pub text: Arc<str>,
    pub bytes: usize,
    /// What the result is drawn by, and its hash.
    pub descriptor: Arc<Descriptor>,
    pub descriptor_hash: String,
    /// The event that started the run that made the result.
    pub event: Option<EventCursor>,
    /// The ring head that run could read up to.
    pub recent_through: Option<EventCursor>,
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
    pub result: Option<AnnouncedResult>,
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

/// Why a plugin panel's manifest isn't shown while a known change to its space's settings or
/// lockfile is being read: the manifest last evaluated may already be stale.
const MANIFEST_INPUTS_READING: &str =
    "a change to the space's settings or plugin lockfile is still being read";

type Key = (SpaceId, String);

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
        allowed_cli: Vec<String>,
        params_json: String,
    },
    /// The built-in Events panel: reads the ring for `patterns` and keeps the last `keep`.
    Projection {
        patterns: Arc<[String]>,
        keep: usize,
    },
}

/// What a panel does when it is due, once its evaluation is runnable.
struct Launch {
    descriptor: Descriptor,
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
    approved: Option<Origin>,
    unapproved: Vec<String>,
    problem: Option<Problem>,
    launch: Option<Launch>,
}

impl Evaluation {
    fn runnable(&self) -> bool {
        !self.pending && self.problem.is_none() && self.launch.is_some()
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
            approved: None,
            unapproved: Vec::new(),
            problem: None,
            launch: None,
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
            approved: None,
            unapproved: Vec::new(),
            problem: Some(problem),
            launch: None,
        }
    }
}

struct PanelSched {
    revision: u64,
    file: PluginPanelFile,
    eval: Option<Evaluation>,
    generation: u64,
    queued: Option<Priority>,
    deferred: Option<Priority>,
    /// When the panel joined the priority it waits at: orders runs within a priority, oldest
    /// first, queued or deferred. Meaningful only while it waits.
    stamp: u64,
    running: Option<(RunTicket, u64)>,
    due: Option<Millis>,
    last: Option<LastRun>,
    last_good: Option<LastGood>,
    ever_admitted: bool,
    prev_runnable_input: Option<String>,
    /// Admission of matching events: the last event run's start and the drops since.
    gate: EventGate,
    /// The event the panel's waiting run was admitted for.
    trigger: Option<TriggerEvent>,
    /// An Events panel's projection: wanted, or being made off the server loop.
    projection: ProjectionState,
    /// Whether the waiting run was admitted only automatically (its interval came round, or an
    /// event matched): such a run waits while its space is inactive. A request, a first load or
    /// a changed input clears it.
    automatic: bool,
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
}

/// What one run, or projection, was made from.
struct Ran {
    generation: u64,
    manifest_hash: String,
    descriptor: Arc<Descriptor>,
    event: Option<EventCursor>,
    recent_through: Option<EventCursor>,
}

struct RunSlot {
    space: SpaceId,
    panel: String,
    generation: u64,
    priority: Priority,
    /// The run's place in its priority, kept for an engine Busy push-back.
    stamp: u64,
    manifest_hash: String,
    descriptor: Arc<Descriptor>,
    /// Whether [`SchedulerEffect::Cancel`] went out for it.
    withdrawn: bool,
    /// The event the run was admitted for, kept for a push-back.
    trigger: Option<TriggerEvent>,
    recent_through: Option<EventCursor>,
    /// Whether the run was admitted only automatically, kept for a push-back.
    automatic: bool,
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

/// The run scheduler. See the module docs.
pub struct Scheduler {
    limits: SchedulerLimits,
    timing: SchedulerTiming,
    spaces: BTreeMap<SpaceId, SpaceSched>,
    /// The queued runs of each priority, by stamp; at most `queue_max` in all.
    queue: [BTreeMap<u64, Key>; 3],
    /// The runs the full queue gave up, by stamp; each still waits at its own priority.
    deferred: BTreeMap<u64, Key>,
    next_stamp: u64,
    /// Per priority, the space whose run of that priority went last: each priority rotates
    /// through the spaces on its own.
    cursors: [Option<SpaceId>; 3],
    /// Dispatches since the last initial load.
    since_initial: u32,
    /// Jumps since the last interval refresh.
    jumps_since_interval: u32,
    running: BTreeMap<RunTicket, RunSlot>,
    busy_until: Option<Millis>,
    next_ticket: u64,
    next_projection: u64,
    trust: HostTrustSnapshot,
    trust_accepted: bool,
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
    /// The spaces whose plugin listing may have changed since `take_listing_changes`.
    listing_changed: BTreeSet<SpaceId>,
    /// The spaces nothing uses now: no terminal is listed in them, no client watches them, no
    /// MCP channel is bound to them and no subscription names them. Their interval and
    /// event-triggered runs wait (see [`Scheduler::set_active`]).
    inactive: BTreeSet<SpaceId>,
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

fn evaluate(
    space: &SpaceId,
    panel: &str,
    sp: &SpaceSched,
    file: &PluginPanelFile,
    trust: &HostTrustSnapshot,
    overlay: &BTreeMap<String, ManifestApproval>,
    kinds: &KindIndex,
) -> Evaluation {
    if is_events_reference(&file.reference) {
        return evaluate_events(file);
    }
    if sp.settings.unread() || sp.lock.unread() {
        return Evaluation::pending(file.reference.to_string());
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
    let panel_kinds = match resolve_panel_kinds(&resolved, &space.0, &trust.plugins, &lock, kinds) {
        Ok(panel_kinds) => panel_kinds,
        Err(problem) => return Evaluation::stopped(resolved.facts, policy, problem),
    };
    let settings = settings_input(&sp.settings);
    let resolution = match resolve_params(&resolved.panel_type.params, &file.params, settings) {
        Ok(resolution) => resolution,
        Err(problem) => return Evaluation::stopped(resolved.facts, policy, problem),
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
    let described = match (&resolved.panel_type.kind, &panel_kinds.filled) {
        (Some(reference), Some(kind)) => {
            kind_descriptor(&manifest.name, &resolved.panel_type_name, reference, kind)
        }
        _ => panel_descriptor(
            &manifest.name,
            &resolved.panel_type_name,
            resolved.panel_type,
        ),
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
    let input = input_hash(
        &hash,
        panel_kinds.filled.as_ref().map(|kind| kind.kind_hash()),
    );
    let view = TrustView {
        file: &trust.file,
        overlay,
    };
    let approved = view
        .approval(&hash)
        .or_else(|| view.value_derived_approval(&execution, panel, &resolution.params));
    let problem = approved.is_none().then(|| Problem::untrusted(&hash));
    Evaluation {
        pending: false,
        facts: resolved.facts.clone(),
        policy,
        params: Some(resolution.params),
        unapproved: view.unapproved_settings(&execution),
        manifest: Some(execution),
        hash: Some(hash),
        input: Some(input),
        approved,
        problem,
        launch: Some(Launch {
            descriptor,
            kind: LaunchKind::Loader {
                loader: Arc::clone(loader),
                allowed_cli: manifest.capabilities.clone(),
                params_json: resolution.json,
            },
            triggers,
            declared,
        }),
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
        approved: None,
        unapproved: Vec::new(),
        problem: None,
        launch: Some(Launch {
            descriptor,
            kind: LaunchKind::Projection {
                keep: usize::try_from(keep).unwrap_or(usize::MAX),
                patterns: Arc::from(patterns.clone()),
            },
            triggers: compiled.into(),
            declared: Arc::from(patterns),
        }),
    }
}

/// Why an Events panel's `topics` is refused.
const TOPICS_REFUSAL: &str = "topics must be 1 to 16 topics separated by single spaces, each a built-in topic, an agent/<name> topic, or a prefix of them ending in .* or /*";

impl Scheduler {
    /// A scheduler with no spaces, no installs and nothing approved.
    pub fn new(settings: SchedulerSettings) -> Scheduler {
        Scheduler {
            limits: settings.limits,
            timing: settings.timing,
            spaces: BTreeMap::new(),
            queue: [BTreeMap::new(), BTreeMap::new(), BTreeMap::new()],
            deferred: BTreeMap::new(),
            next_stamp: 1,
            cursors: [None, None, None],
            since_initial: 0,
            jumps_since_interval: 0,
            running: BTreeMap::new(),
            busy_until: None,
            next_ticket: 1,
            next_projection: 1,
            trust: HostTrustSnapshot::missing(),
            trust_accepted: false,
            kinds: KindIndex::new(),
            overlay: BTreeMap::new(),
            effects: Vec::new(),
            next_result_id: 1,
            projections: BTreeSet::new(),
            announced: BTreeMap::new(),
            wire_changed: BTreeSet::new(),
            listing_changed: BTreeSet::new(),
            inactive: BTreeSet::new(),
        }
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
            if slot.automatic && !slot.withdrawn && self.inactive.contains(&slot.space) {
                slot.withdrawn = true;
                self.effects.push(SchedulerEffect::Cancel(*ticket));
            }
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
    /// manifest changed).
    fn withdraw_stale(&mut self) {
        let stale: Vec<RunTicket> = self
            .running
            .iter()
            .filter(|(ticket, slot)| !slot.withdrawn && !self.current(slot, **ticket))
            .map(|(ticket, _)| *ticket)
            .collect();
        for ticket in stale {
            if let Some(slot) = self.running.get_mut(&ticket) {
                slot.withdrawn = true;
            }
            self.effects.push(SchedulerEffect::Cancel(ticket));
        }
    }

    /// Whether `ticket` is the run its panel waits on, at the panel's generation.
    fn current(&self, slot: &RunSlot, ticket: RunTicket) -> bool {
        self.panel(&(slot.space.clone(), slot.panel.clone()))
            .is_some_and(|panel| {
                panel.running.is_some_and(|(held, _)| held == ticket)
                    && panel.generation == slot.generation
            })
    }

    fn panel(&self, key: &Key) -> Option<&PanelSched> {
        self.spaces.get(&key.0)?.panels.get(&key.1)
    }

    fn panel_mut(&mut self, key: &Key) -> Option<&mut PanelSched> {
        self.spaces.get_mut(&key.0)?.panels.get_mut(&key.1)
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
                panels: BTreeMap::new(),
                running: 0,
                marks: BTreeMap::new(),
                created: BTreeSet::new(),
                settings_hash: None,
                events: TriggerCursor::default(),
                ring_head: None,
            },
        );
        self.listing_changed.insert(space.clone());
    }

    /// The first accepted lock and host snapshots gate selection. Subsequent reads don't
    /// revoke readiness, but a pending or unusable lock supplies no resolver evidence.
    pub(crate) fn selection_inputs(
        &self,
        space: &SpaceId,
    ) -> Option<(Option<LockInput<'_>>, &HostTrustSnapshot, &KindIndex)> {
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
        // The withdrawals go out before the read, so every run of the space that hasn't
        // started is fenced before the read can begin.
        self.withdraw_space(space);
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
            if slot.space == *space && !slot.withdrawn {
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
            }
        }
        self.listing_changed.insert(space.clone());
        for key in self.keys_of(space) {
            self.reevaluate(&key, wall);
        }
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
        let ids: BTreeSet<&str> = panels.iter().map(|entry| entry.id.as_str()).collect();
        let gone: Vec<Key> = self
            .keys_of(space)
            .into_iter()
            .filter(|(_, id)| !ids.contains(id.as_str()))
            .collect();
        for key in &gone {
            self.remove_panel(key);
        }
        for entry in &panels {
            let key = (space.clone(), entry.id.clone());
            if let Some(sp) = self.spaces.get_mut(space) {
                match sp.panels.get_mut(&entry.id) {
                    Some(panel) => {
                        panel.revision = entry.revision;
                        panel.file = entry.file.clone();
                    }
                    None => {
                        sp.panels.insert(
                            entry.id.clone(),
                            PanelSched {
                                revision: entry.revision,
                                file: entry.file.clone(),
                                eval: None,
                                generation: 0,
                                queued: None,
                                deferred: None,
                                stamp: 0,
                                running: None,
                                due: None,
                                last: None,
                                last_good: None,
                                ever_admitted: false,
                                prev_runnable_input: None,
                                gate: EventGate::default(),
                                trigger: None,
                                projection: ProjectionState::default(),
                                automatic: false,
                            },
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
        self.unqueue(key);
        self.projections.remove(key);
        if let Some(sp) = self.spaces.get_mut(&key.0) {
            sp.panels.remove(&key.1);
            sp.marks.remove(&key.1);
            sp.created.remove(&key.1);
        }
    }

    /// The host's trust state changed: every panel is evaluated again.
    pub fn trust_changed(&mut self, snapshot: HostTrustSnapshot, now: Millis, wall: u64) {
        self.trust = snapshot;
        self.kinds.refresh(&self.trust.plugins);
        self.trust_accepted = true;
        let file = Arc::clone(&self.trust.file);
        self.overlay.retain(|hash, _| file.approval(hash).is_none());
        for key in self.all_keys() {
            self.reevaluate(&key, wall);
        }
        self.pump(now);
        let spaces: Vec<SpaceId> = self.spaces.keys().cloned().collect();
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
                    ProblemCode::PluginUnavailable => Ok(facts.hash.unwrap_or_default()),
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
        let sp = self
            .spaces
            .get(space)
            .ok_or(RefreshRefusal::Api(PanelApiError::UnknownSpace))?;
        let entry = sp.panels.get(panel).ok_or(RefreshRefusal::NotPluginPanel)?;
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
        let key = (space.clone(), panel.to_owned());
        self.admit(&key, Priority::Jump, Cause::Request);
        self.pump(now);
        let entry = self.panel(&key).ok_or(RefreshRefusal::NotPluginPanel)?;
        Ok(Refreshed {
            panel: key.1,
            revision: entry.revision,
            generation: entry.generation,
        })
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
    /// start of its last event run. A drop changes nothing else: it never bumps a generation or
    /// withdraws a run. An admitted event captures its envelope now and queues a jump.
    ///
    /// [`EVENT_RUN_GAP_MS`]: super::event_triggers::EVENT_RUN_GAP_MS
    pub fn pull_events(&mut self, bus: &EventBus, now: Millis) {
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
            let Some(sp) = self.spaces.get_mut(space) else {
                continue;
            };
            for (cursor, event) in sp.events.advance(bus, space) {
                let mut admitted = Vec::new();
                if let Some(sp) = self.spaces.get_mut(space) {
                    for (id, panel) in &mut sp.panels {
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
                        let pending = panel.queued.is_some()
                            || panel.deferred.is_some()
                            || panel.running.is_some()
                            || panel.projection.busy();
                        if panel.gate.offer(event.provenance, pending, now) == GateDecision::Admit {
                            panel.trigger = Some(TriggerEvent::of(cursor.epoch, event));
                            admitted.push(id.clone());
                        }
                    }
                }
                for id in admitted {
                    self.admit(&(space.clone(), id), Priority::Jump, Cause::Automatic);
                }
            }
        }
        self.pump(now);
    }

    /// The scheduler's view of each plugin panel of `space`, by ID.
    pub fn statuses(&self, space: &SpaceId, now: Millis) -> Vec<PluginPanelStatus> {
        let Some(sp) = self.spaces.get(space) else {
            return Vec::new();
        };
        sp.panels
            .iter()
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
            .map(|entry| entry.generation)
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
        if entry.eval.as_ref().is_some_and(is_kind_missing) {
            return None;
        }
        entry.last_good.as_ref().map(|good| good.result_id)
    }

    /// What each plugin panel of `space` announces on the wire, by ID.
    pub fn announcements(&self, space: &SpaceId) -> &BTreeMap<String, PanelAnnouncement> {
        self.announced.get(space).unwrap_or(&NO_ANNOUNCEMENTS)
    }

    /// The spaces whose announcements changed since the last call.
    pub fn take_wire_changes(&mut self) -> Vec<SpaceId> {
        std::mem::take(&mut self.wire_changed).into_iter().collect()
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
        entry
            .last_good
            .as_ref()
            .filter(|good| good.result_id == result_id)
            .ok_or(ResultRefusal::Gone)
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
                MANIFEST_INPUTS_READING.to_owned(),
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
                    .map(|(id, panel)| (id.clone(), announcement_of(id, panel)))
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
            &panel.file,
            &self.trust,
            &self.overlay,
            &self.kinds,
        );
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
        }
        self.apply_evaluation(key, eval);
    }

    fn apply_evaluation(&mut self, key: &Key, eval: Evaluation) {
        let runnable = eval.runnable();
        let hash = eval.hash.clone();
        let input = eval.input.clone();
        let kind_missing = is_kind_missing(&eval);
        let created = self
            .spaces
            .get(&key.0)
            .is_some_and(|sp| sp.created.contains(&key.1));
        let Some(panel) = self.panel_mut(key) else {
            return;
        };
        let prev_runnable = panel.eval.as_ref().is_some_and(Evaluation::runnable);
        let prev_input = panel.eval.as_ref().and_then(|prev| prev.input.clone());
        panel.eval = Some(eval);
        if !runnable {
            if prev_runnable || prev_input != input {
                panel.generation += 1;
            }
            panel.due = None;
            if !kind_missing {
                panel.last_good = None;
            }
            panel.prev_runnable_input = None;
            panel.trigger = None;
            panel.projection.wanted = false;
            self.projections.remove(key);
            self.unqueue(key);
            return;
        }
        if panel
            .last_good
            .as_ref()
            .is_some_and(|good| Some(&good.manifest_hash) != hash.as_ref())
        {
            panel.last_good = None;
        }
        let admit = if !panel.ever_admitted {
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
            self.admit(key, priority, Cause::Request);
        }
    }

    fn unqueue(&mut self, key: &Key) {
        let Some(panel) = self.panel_mut(key) else {
            return;
        };
        let stamp = panel.stamp;
        let queued = panel.queued.take();
        let deferred = panel.deferred.take();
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
            if let Some(panel) = self.panel_mut(&key) {
                panel.deferred = panel.queued.take();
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
            let Some(panel) = self.panel_mut(&key) else {
                continue;
            };
            let runnable = panel.eval.as_ref().is_some_and(Evaluation::runnable);
            match panel.deferred.take() {
                Some(level) if runnable => {
                    panel.queued = Some(level);
                    self.queue[level.index()].insert(stamp, key);
                }
                _ => {}
            }
        }
    }

    /// Queues a run of the panel at `priority`, or raises the run it has waiting. A run that
    /// joins a priority takes a new stamp; one already waiting at that priority keeps its place.
    fn admit(&mut self, key: &Key, priority: Priority, cause: Cause) {
        if self.admit_projection(key) {
            return;
        }
        let fresh = self.next_stamp;
        let Some(panel) = self.panel_mut(key) else {
            return;
        };
        panel.ever_admitted = true;
        panel.generation += 1;
        panel.due = None;
        let waiting = panel.queued.or(panel.deferred);
        let automatic = cause == Cause::Automatic;
        panel.automatic = if waiting.is_some() {
            panel.automatic && automatic
        } else {
            automatic
        };
        let was_deferred = panel.deferred.is_some();
        let level = waiting.map_or(priority, |at| at.max(priority));
        if waiting == Some(level) && !was_deferred {
            return;
        }
        let old = panel.stamp;
        let stamp = if waiting == Some(level) { old } else { fresh };
        panel.queued = Some(level);
        panel.deferred = None;
        panel.stamp = stamp;
        if stamp == fresh {
            self.next_stamp += 1;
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
    }

    /// Asks for a projection of an Events panel, which never queues and takes no permit: the
    /// next `pump` orders it, or, while one is in flight, once it lands. Returns whether the
    /// panel is an Events panel.
    fn admit_projection(&mut self, key: &Key) -> bool {
        let Some(panel) = self.panel_mut(key) else {
            return false;
        };
        let projects = panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| eval.launch.as_ref())
            .is_some_and(|launch| matches!(launch.kind, LaunchKind::Projection { .. }));
        if !projects {
            return false;
        }
        panel.ever_admitted = true;
        panel.generation += 1;
        panel.due = None;
        panel.projection.wanted = true;
        self.projections.insert(key.clone());
        self.unqueue(key);
        true
    }

    /// Orders the projections that are wanted and not in flight.
    fn dispatch_projections(&mut self, now: Millis) {
        for key in std::mem::take(&mut self.projections) {
            let ticket = self.next_projection;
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
                        Some((launch.descriptor.clone(), Arc::clone(patterns), *keep))
                    }
                    LaunchKind::Loader { .. } => None,
                })
            else {
                continue;
            };
            let trigger = panel.trigger.take().map(|trigger| {
                panel.gate.started(now);
                trigger.cursor
            });
            panel.projection.in_flight = Some(ticket);
            let generation = panel.generation;
            self.next_projection += 1;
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

    /// The next run of `priority` that may start, taken out of the queue or the deferred list,
    /// with its stamp. The priority's spaces take turns in byte order after the one it served
    /// last; in the chosen space its oldest run goes, queued or deferred.
    fn take(&mut self, priority: Priority) -> Option<(Key, u64)> {
        let mut ready: BTreeMap<SpaceId, bool> = BTreeMap::new();
        let mut oldest: BTreeMap<SpaceId, (u64, bool)> = BTreeMap::new();
        let queued = self.queue[priority.index()]
            .iter()
            .map(|(stamp, key)| (*stamp, key, false));
        let deferred = self
            .deferred
            .iter()
            .filter(|(_, key)| self.panel(key).and_then(|panel| panel.deferred) == Some(priority))
            .map(|(stamp, key)| (*stamp, key, true));
        for (stamp, key, from_deferred) in queued.chain(deferred) {
            let space = &key.0;
            let ok = *ready
                .entry(space.clone())
                .or_insert_with(|| self.space_ready(space));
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
        let cursor = &self.cursors[priority.index()];
        let (_, &(stamp, from_deferred)) = cursor
            .as_ref()
            .and_then(|last| oldest.iter().find(|(space, _)| *space > last))
            .or_else(|| oldest.iter().next())?;
        let key = if from_deferred {
            self.deferred.remove(&stamp)?
        } else {
            self.queue[priority.index()].remove(&stamp)?
        };
        if let Some(panel) = self.panel_mut(&key) {
            panel.queued = None;
            panel.deferred = None;
        }
        Some((key, stamp))
    }

    /// Whether the panel's waiting run is automatic work of an inactive space: it stays where it
    /// is, at its place, until the space is used again.
    fn held(&self, key: &Key) -> bool {
        self.inactive.contains(&key.0) && self.panel(key).is_some_and(|panel| panel.automatic)
    }

    /// The next run to dispatch, taken out of its list. Jumps go first, then interval refreshes,
    /// then initial loads, except for a turn (D50, [`JUMP_STREAK_MAX`]): after three dispatches
    /// since the last initial load, a waiting initial load goes next; else, after three jumps
    /// since the last interval refresh, a waiting interval refresh goes next. Deferred runs
    /// wait at their own priority beside the queued ones, so the queue cap never holds one
    /// back.
    fn pick(&mut self) -> Option<(Priority, Key, u64)> {
        let mut order = Vec::with_capacity(5);
        if self.since_initial >= JUMP_STREAK_MAX {
            order.push(Priority::Initial);
        }
        if self.jumps_since_interval >= JUMP_STREAK_MAX {
            order.push(Priority::Interval);
        }
        order.extend([Priority::Jump, Priority::Interval, Priority::Initial]);
        order.into_iter().find_map(|priority| {
            let (key, stamp) = self.take(priority)?;
            Some((priority, key, stamp))
        })
    }

    fn dispatch(&mut self, priority: Priority, key: Key, stamp: u64, now: Millis) {
        let ticket = RunTicket(self.next_ticket);
        let Some(sp) = self.spaces.get_mut(&key.0) else {
            return;
        };
        let Some(panel) = sp.panels.get_mut(&key.1) else {
            return;
        };
        panel.queued = None;
        let Some((eval, launch)) = panel
            .eval
            .as_ref()
            .and_then(|eval| Some((eval, eval.launch.as_ref()?)))
            .filter(|(eval, _)| eval.runnable())
        else {
            return;
        };
        let LaunchKind::Loader {
            loader,
            allowed_cli,
            params_json,
        } = &launch.kind
        else {
            return;
        };
        let manifest_hash = eval.hash.clone().unwrap_or_default();
        let trigger = panel.trigger.take().map(|mut trigger| {
            trigger.coalesced = trigger.coalesced.saturating_add(panel.gate.started(now));
            trigger
        });
        let recent_through = sp.ring_head;
        let order = RunOrder {
            ticket,
            space: key.0.clone(),
            panel: key.1.clone(),
            generation: panel.generation,
            manifest_hash: manifest_hash.clone(),
            loader: Arc::clone(loader),
            params: params_json.clone(),
            allowed_cli: allowed_cli.clone(),
            descriptor: launch.descriptor.clone(),
            trigger: trigger.clone().map(Box::new),
            declared: Arc::clone(&launch.declared),
            recent_through,
        };
        panel.running = Some((ticket, panel.generation));
        let generation = panel.generation;
        let automatic = panel.automatic;
        sp.running += 1;
        self.next_ticket += 1;
        self.running.insert(
            ticket,
            RunSlot {
                space: key.0.clone(),
                panel: key.1.clone(),
                generation,
                priority,
                stamp,
                manifest_hash,
                descriptor: Arc::new(launch.descriptor.clone()),
                withdrawn: false,
                trigger,
                recent_through,
                automatic,
            },
        );
        match priority {
            Priority::Initial => self.since_initial = 0,
            Priority::Interval => {
                self.since_initial = self.since_initial.saturating_add(1);
                self.jumps_since_interval = 0;
            }
            Priority::Jump => {
                self.since_initial = self.since_initial.saturating_add(1);
                self.jumps_since_interval = self.jumps_since_interval.saturating_add(1);
            }
        }
        self.cursors[priority.index()] = Some(key.0);
        self.effects.push(SchedulerEffect::Run(order));
    }

    /// Refills the queue and dispatches until no permit is free or no waiting run may start:
    /// a free permit is never left idle while a ready run waits, in any space.
    fn pump(&mut self, now: Millis) {
        self.dispatch_projections(now);
        loop {
            self.refill();
            let free = self.busy_until.is_none_or(|until| until <= now)
                && self.running.len() < self.limits.host_permits;
            if !free {
                return;
            }
            let Some((priority, key, stamp)) = self.pick() else {
                return;
            };
            self.dispatch(priority, key, stamp, now);
        }
    }

    fn free_ticket(&mut self, ticket: RunTicket) -> Option<RunSlot> {
        let slot = self.running.remove(&ticket)?;
        if let Some(sp) = self.spaces.get_mut(&slot.space) {
            sp.running = sp.running.saturating_sub(1);
        }
        Some(slot)
    }

    /// Whether `ticket` is the run its panel is waiting on, and no newer request has come.
    fn holds(&mut self, slot: &RunSlot, ticket: RunTicket) -> bool {
        let key = (slot.space.clone(), slot.panel.clone());
        let Some(panel) = self.panel_mut(&key) else {
            return false;
        };
        let own = panel.running.is_some_and(|(held, _)| held == ticket);
        if own {
            panel.running = None;
        }
        own && panel.generation == slot.generation
    }

    /// A run ended.
    pub fn apply_run(&mut self, ticket: RunTicket, result: ScheduledResult, now: Millis) {
        self.end_run(ticket, result, now);
    }

    /// The engine skipped a withdrawn run: its permits come back, once, and nothing is
    /// recorded. A run its panel still waits on (it was withdrawn for a known change to the
    /// space's files) is queued again at its own priority and place. A ticket already answered
    /// changes nothing.
    pub fn apply_skipped(&mut self, ticket: RunTicket, now: Millis) {
        let Some(slot) = self.free_ticket(ticket) else {
            return;
        };
        let key = (slot.space.clone(), slot.panel.clone());
        if self.holds(&slot, ticket) {
            self.requeue(&slot, key);
        }
        self.pump(now);
    }

    /// Puts a run its panel still waits on back at its own priority and place, unless the
    /// panel already has a run waiting.
    fn requeue(&mut self, slot: &RunSlot, key: Key) {
        let waiting = self
            .panel(&key)
            .is_some_and(|panel| panel.queued.is_some() || panel.deferred.is_some());
        if waiting {
            return;
        }
        if let Some(panel) = self.panel_mut(&key) {
            panel.queued = Some(slot.priority);
            panel.stamp = slot.stamp;
            panel.trigger = slot.trigger.clone();
            panel.automatic = slot.automatic;
        }
        self.queue[slot.priority.index()].insert(slot.stamp, key);
        self.overflow();
    }

    /// Keeps what a run that its panel still waited on came to: its last run and, unless it
    /// failed, its last good result.
    fn record_result(&mut self, key: &Key, ran: Ran, result: ScheduledResult, now: Millis) {
        let good = (result.outcome != RunOutcome::Failed).then(|| {
            let text = result.text.clone().unwrap_or_else(|| Arc::from(""));
            LastGood {
                result_id: 0,
                generation: ran.generation,
                manifest_hash: ran.manifest_hash.clone(),
                finished_unix_ms: result.finished_unix_ms,
                finished_at: now,
                as_of_unix_ms: result.as_of_unix_ms.unwrap_or(result.finished_unix_ms),
                records: result.records,
                errors: result.errors,
                bytes: text.len(),
                text,
                descriptor_hash: descriptor_hash(&ran.descriptor),
                descriptor: Arc::clone(&ran.descriptor),
                event: ran.event,
                recent_through: ran.recent_through,
            }
        });
        if let Some(panel) = self.panel_mut(key) {
            panel.last = Some(LastRun {
                generation: ran.generation,
                outcome: result.outcome,
                code: result.code,
                message: result.message,
                finished_unix_ms: result.finished_unix_ms,
                records: result.records,
                errors: result.errors,
                event: ran.event,
                recent_through: ran.recent_through,
            });
        }
        if let Some(good) = good {
            for space in self.keep_last_good(key, good) {
                self.note_space(&space);
            }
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
        let current = panel.generation == order.generation;
        let hash = panel
            .eval
            .as_ref()
            .filter(|eval| eval.runnable())
            .and_then(|eval| eval.hash.clone());
        if let (true, Some(manifest_hash)) = (current, hash) {
            let ran = Ran {
                generation: order.generation,
                manifest_hash,
                descriptor: Arc::new(order.descriptor.clone()),
                event: order.trigger,
                recent_through: through,
            };
            self.record_result(&key, ran, result, now);
        }
        self.pump(now);
    }

    /// Frees the run's permits, once, and records `result` if the panel still waits on it.
    fn end_run(&mut self, ticket: RunTicket, result: ScheduledResult, now: Millis) {
        let Some(slot) = self.free_ticket(ticket) else {
            return;
        };
        let key = (slot.space.clone(), slot.panel.clone());
        let holds = self.holds(&slot, ticket);
        if holds {
            let ran = Ran {
                generation: slot.generation,
                manifest_hash: slot.manifest_hash.clone(),
                descriptor: Arc::clone(&slot.descriptor),
                event: slot.trigger.as_ref().map(|trigger| trigger.cursor),
                recent_through: slot.recent_through,
            };
            self.record_result(&key, ran, result, now);
        }
        if let Some(panel) = self.panel_mut(&key) {
            let idle =
                panel.queued.is_none() && panel.deferred.is_none() && panel.running.is_none();
            let runnable = panel.eval.as_ref().is_some_and(Evaluation::runnable);
            let policy = panel.eval.as_ref().and_then(|eval| eval.policy.as_ref());
            if let (true, true, Some(&RefreshPolicy::Interval { secs })) = (idle, runnable, policy)
            {
                panel.due = Some(now.saturating_add(Millis(u64::from(secs) * 1000)));
            }
        }
        self.pump(now);
    }

    fn results_bytes(&self) -> usize {
        self.spaces
            .values()
            .flat_map(|sp| sp.panels.values())
            .filter_map(|panel| panel.last_good.as_ref())
            .map(|good| good.bytes)
            .sum()
    }

    /// Keeps `good` as the panel's last good result, under a new result ID, after evicting the
    /// oldest results of any panel until it fits. Returns the spaces of the panels it evicted.
    fn keep_last_good(&mut self, key: &Key, mut good: LastGood) -> Vec<SpaceId> {
        let mut evicted = Vec::new();
        if let Some(panel) = self.panel_mut(key) {
            panel.last_good = None;
        }
        let max = self.limits.results_max_bytes;
        if good.bytes > max {
            return evicted;
        }
        while self.results_bytes() + good.bytes > max {
            let oldest = self
                .spaces
                .iter()
                .flat_map(|(space, sp)| {
                    sp.panels.iter().filter_map(move |(id, panel)| {
                        panel
                            .last_good
                            .as_ref()
                            .map(|held| (held.finished_at, space.clone(), id.clone()))
                    })
                })
                .min();
            let Some((_, space, id)) = oldest else {
                break;
            };
            evicted.push(space.clone());
            if let Some(panel) = self.panel_mut(&(space, id)) {
                panel.last_good = None;
            }
        }
        good.result_id = self.next_result_id;
        self.next_result_id += 1;
        if let Some(panel) = self.panel_mut(key) {
            panel.last_good = Some(good);
        }
        evicted
    }

    /// The engine had no place for the run: it goes back after the retry delay.
    pub fn apply_engine_busy(&mut self, ticket: RunTicket, now: Millis) {
        let Some(slot) = self.free_ticket(ticket) else {
            return;
        };
        self.busy_until = Some(now.saturating_add(Millis(self.timing.busy_retry_ms)));
        let key = (slot.space.clone(), slot.panel.clone());
        if self.holds(&slot, ticket) {
            self.requeue(&slot, key);
        }
        self.pump(now);
    }

    /// Time has come to `now`: the busy pause ends and due interval runs are admitted.
    pub fn tick(&mut self, now: Millis) {
        if self.busy_until.is_some_and(|until| until <= now) {
            self.busy_until = None;
        }
        let due: Vec<Key> = self
            .spaces
            .iter()
            .filter(|(space, _)| !self.inactive.contains(*space))
            .flat_map(|(space, sp)| {
                sp.panels
                    .iter()
                    .filter(|(_, panel)| {
                        panel.due.is_some_and(|due| due <= now)
                            && panel.queued.is_none()
                            && panel.deferred.is_none()
                            && panel.running.is_none()
                            && panel.eval.as_ref().is_some_and(Evaluation::runnable)
                    })
                    .map(move |(id, _)| (space.clone(), id.clone()))
            })
            .collect();
        for key in &due {
            self.admit(key, Priority::Interval, Cause::Automatic);
        }
        self.pump(now);
    }

    /// The earliest time `tick` has work to do. An inactive space's due panels wait, so they
    /// arm no timer.
    pub fn next_deadline(&self) -> Option<Millis> {
        self.spaces
            .iter()
            .filter(|(space, _)| !self.inactive.contains(*space))
            .flat_map(|(_, sp)| sp.panels.values())
            .filter_map(|panel| panel.due)
            .chain(self.busy_until)
            .min()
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
        let mut seen: BTreeSet<(Option<usize>, &Key)> = BTreeSet::new();
        for (level, list) in self.queue.iter().enumerate() {
            for (stamp, key) in list {
                let panel = self.panel(key);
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
            let panel = self.panel(key);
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
        for (space, sp) in &self.spaces {
            for (id, panel) in &sp.panels {
                let key = (space.clone(), id.clone());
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
        Ok(())
    }
}

fn status_of(id: &str, panel: &PanelSched, now: Millis) -> PluginPanelStatus {
    let waiting = panel.queued.is_some()
        || panel.deferred.is_some()
        || panel.running.is_some()
        || panel.projection.busy();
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
    let run = eval.policy.clone().map(|policy| RunStatus {
        policy: policy.clone(),
        generation: panel.generation,
        queued: panel.queued.is_some(),
        deferred: panel.deferred.is_some(),
        running: panel.running.is_some() || panel.projection.in_flight.is_some(),
        dropped: panel.gate.dropped(),
        last: panel.last.clone(),
        last_good: panel.last_good.as_ref().map(|good| {
            let failed = is_kind_missing(eval)
                || panel.last.as_ref().is_some_and(|last| {
                    last.outcome == RunOutcome::Failed && last.generation >= good.generation
                });
            let stale = waiting
                || matches!(policy, RefreshPolicy::OnEvent { .. } if panel.gate.dropped() > 0)
                || matches!(policy, RefreshPolicy::Interval { secs }
                    if now.0.saturating_sub(good.finished_at.0) >= u64::from(secs) * 1000);
            LastGoodStatus {
                generation: good.generation,
                finished_unix_ms: good.finished_unix_ms,
                records: good.records,
                errors: good.errors,
                event: good.event,
                recent_through: good.recent_through,
                mark: if failed {
                    LastGoodMark::Failed
                } else if stale {
                    LastGoodMark::Stale
                } else {
                    LastGoodMark::Current
                },
            }
        }),
        stream: None,
    });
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
        None => match &panel.last {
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

fn announcement_of(id: &str, panel: &PanelSched) -> PanelAnnouncement {
    let eval = panel.eval.as_ref().filter(|eval| !eval.pending);
    let state = eval.map_or(PanelState::Validating, |eval| wire_state(eval, panel));
    let failed_last = panel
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
    let result = panel.last_good.as_ref().map(|good| AnnouncedResult {
        result_id: good.result_id,
        generation: good.generation,
        descriptor_hash: good.descriptor_hash.clone(),
        record_type: good.descriptor.record_type.name().to_owned(),
        bytes: good.bytes as u64,
        records: good.records.unwrap_or(0) as u64,
        errors: good.errors.unwrap_or(0) as u64,
        records_capped: good.descriptor.record_type.is_table()
            && good.records == Some(TABLE_RECORDS_MAX),
        as_of_unix_ms: good.as_of_unix_ms,
        finished_unix_ms: good.finished_unix_ms,
        failed: eval.is_some_and(is_kind_missing)
            || failed_last.is_some_and(|last| last.generation >= good.generation),
    });
    PanelAnnouncement {
        panel: id.to_owned(),
        state,
        error,
        reference: eval.map_or_else(
            || panel.file.reference.to_string(),
            |eval| eval.facts.reference.clone(),
        ),
        policy: eval.and_then(|eval| eval.policy.clone()),
        manifest_hash: eval
            .filter(|eval| eval.facts.availability != Some(Availability::BuiltIn))
            .and_then(|eval| eval.hash.clone()),
        result,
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
        if is_events_reference(&file.reference) {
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
        if let Some(sp) = self.spaces.get_mut(space) {
            sp.settings.state = SlotState::Loaded(settings);
            sp.settings_hash = Some(hash);
        }
        self.listing_changed.insert(space.clone());
        match trust {
            Some(snapshot) => self.trust_changed(snapshot, now, wall),
            None => {
                for key in self.keys_of(space) {
                    self.reevaluate(&key, wall);
                }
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

    /// The spaces whose plugin listing may have changed since the last call.
    pub fn take_listing_changes(&mut self) -> Vec<SpaceId> {
        std::mem::take(&mut self.listing_changed)
            .into_iter()
            .collect()
    }
}

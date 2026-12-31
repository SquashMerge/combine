//! The CLI and MCP source broker: approval, args, the source cache and its in-flight dedup, freshness,
//! per-key backoff and not-found exits, and the source permit pool (SPEC.md, Data sources, Refresh and cache,
//! Limits). All execution goes through the CLI and MCP runner ports. No I/O: it reads time
//! through Monotonic and WallClock, and an MCP call's deadlines come from its caller, the
//! sources adapter's broker, which owns the waits, timers and tasks.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::de::IgnoredAny;
use serde_json::Value;

use crate::model::{
    Checkout, EntryState, HostSettings, McpTransport, Millis, OutputFormat, SourceMode, SpaceId,
};
use crate::ports::{
    ApprovedMcp, CacheState, CatalogEntry, ChangeListener, ChangeSignal, CliAnswer, CliCall,
    CliCommand, CliErrorCode, CliSources, CliValue, CommandEnd, CommandFailure, McpCall,
    McpCancelHandle, McpDefinition, McpFailure, McpGrant, McpResult, McpRunner,
    McpStdioReservation, McpTime, McpTool, Monotonic, ProjectDirs, ReplyCheck, RunningCommand,
    SettingsSnapshot, SettingsWatch, SourceCatalog, SourceRunner, StreamRefusal, StreamSpec,
    TraceOutcome, WallClock, CLI_KILL_GRACE_MS, CLI_OUTPUT_MAX_BYTES, RUN_MARGIN_MS,
};

/// How many commands run at once. The loader engine's own admission is separate.
pub const SOURCE_PERMITS: usize = 8;

// Includes retiring definitions, even when settings already contain their replacements.
const STDIO_LABEL_SLOTS: usize = 16;

/// The most bytes the cache holds: each entry's output, its key and its bookkeeping.
pub const SOURCE_CACHE_MAX_BYTES: usize = 67_108_864;

/// The most entries the cache holds, whatever their size.
pub const SOURCE_CACHE_MAX_ENTRIES: usize = 16_384;

/// The most source keys whose failures are remembered for backoff.
pub const SOURCE_BACKOFF_MAX_KEYS: usize = 16_384;

/// What each cache entry is charged beyond the bytes its key and value own: the key, entry and
/// map slot themselves.
pub const SOURCE_CACHE_ENTRY_OVERHEAD_BYTES: usize = 256;

/// The wait after a key's first failure, in milliseconds.
pub const BACKOFF_FIRST_MS: u64 = 10_000;

/// The longest wait after a failure, in milliseconds.
pub const BACKOFF_MAX_MS: u64 = 600_000;

/// How long after its wait ends a key's failures are forgotten, in milliseconds.
pub const BACKOFF_FORGET_MS: u64 = 600_000;

/// The longest the test hooks wait with nothing changing.
#[cfg(feature = "test-support")]
const HOOK_BOUND: Duration = Duration::from_secs(10);

/// The broker's caps on what it keeps.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SourceLimits {
    pub cache_bytes: usize,
    pub cache_entries: usize,
    pub backoff_keys: usize,
}

impl Default for SourceLimits {
    fn default() -> SourceLimits {
        SourceLimits {
            cache_bytes: SOURCE_CACHE_MAX_BYTES,
            cache_entries: SOURCE_CACHE_MAX_ENTRIES,
            backoff_keys: SOURCE_BACKOFF_MAX_KEYS,
        }
    }
}

/// What the broker is built from.
pub struct SourceParts {
    pub settings: Arc<dyn SettingsWatch>,
    pub runner: Arc<dyn SourceRunner>,
    pub mcp_runner: Arc<dyn McpRunner>,
    pub dirs: Arc<dyn ProjectDirs>,
    pub clock: Arc<dyn Monotonic>,
    pub wall: Arc<dyn WallClock>,
}

/// Core's implementation of [`CliSources`].
#[derive(Clone)]
pub struct SourceBroker {
    shared: Arc<Shared>,
}

impl SourceBroker {
    pub fn new(parts: SourceParts) -> SourceBroker {
        SourceBroker::with_caps(parts, SourceLimits::default())
    }

    /// A broker whose cache holds at most `bytes`.
    #[cfg(feature = "test-support")]
    pub fn with_cache_max(parts: SourceParts, bytes: usize) -> SourceBroker {
        SourceBroker::with_caps(
            parts,
            SourceLimits {
                cache_bytes: bytes,
                ..SourceLimits::default()
            },
        )
    }

    /// A broker with the given caps.
    #[cfg(feature = "test-support")]
    pub fn with_limits(parts: SourceParts, limits: SourceLimits) -> SourceBroker {
        SourceBroker::with_caps(parts, limits)
    }

    fn with_caps(parts: SourceParts, limits: SourceLimits) -> SourceBroker {
        SourceBroker {
            shared: Arc::new(Shared {
                parts,
                limits,
                state: Mutex::new(State::new()),
                changed: Condvar::new(),
                #[cfg(feature = "test-support")]
                hooks: Condvar::new(),
                mcp_changed: ChangeSignal::new(),
            }),
        }
    }

    /// How many callers are blocked in a wait.
    #[cfg(feature = "test-support")]
    pub fn waiting(&self) -> usize {
        self.shared.lock().waiting
    }

    /// Waits until at least `count` callers are blocked. False when nothing changed for 10 s.
    #[cfg(feature = "test-support")]
    pub fn wait_for_waiting(&self, count: usize) -> bool {
        let mut state = self.shared.lock();
        while state.waiting < count {
            let (guard, result) = self
                .shared
                .hooks
                .wait_timeout(state, HOOK_BOUND)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
            if result.timed_out() {
                return state.waiting >= count;
            }
        }
        true
    }

    /// Wakes every blocked caller and returns once each has read the clock again. False when
    /// nothing changed for 10 s.
    #[cfg(feature = "test-support")]
    pub fn recheck(&self) -> bool {
        let mut state = self.shared.lock();
        state.recheck_epoch += 1;
        state.rechecked = 0;
        state.recheck_target = state.waiting;
        self.shared.changed.notify_all();
        while state.rechecked < state.recheck_target {
            let (guard, result) = self
                .shared
                .hooks
                .wait_timeout(state, HOOK_BOUND)
                .unwrap_or_else(PoisonError::into_inner);
            state = guard;
            if result.timed_out() {
                return state.rechecked >= state.recheck_target;
            }
        }
        true
    }
}

impl CliSources for SourceBroker {
    fn run(&self, call: CliCall) -> CliAnswer {
        self.shared.run(call, None)
    }

    fn run_pinned(&self, call: CliCall, definition_hash: &str, check: ReplyCheck) -> CliAnswer {
        self.shared.run(call, Some((definition_hash, check)))
    }

    fn list_sources(&self) -> SourceCatalog {
        self.shared.list()
    }

    fn check_stream(&self, label: &str, args_text: &str) -> Result<StreamSpec, StreamRefusal> {
        self.shared.check_stream(label, args_text)
    }
}

/// Core's MCP admission, for the sources adapter's [`McpSources`] implementation, which owns
/// the waits, timers and tasks (adapters/sources/mcp_broker.rs). MCP calls share the CLI
/// calls' permits, cache and backoff.
impl SourceBroker {
    /// The MCP runner admission reserves stdio labels on, and executions run through.
    pub fn mcp_runner(&self) -> Arc<dyn McpRunner> {
        Arc::clone(&self.shared.parts.mcp_runner)
    }

    /// The effective grant for `tool`, probed before the loader's arguments are inspected.
    pub fn approve_mcp(&self, tool: &McpTool) -> Result<ApprovedMcp, McpFailure> {
        self.shared
            .parts
            .settings
            .mcp_grant(tool)
            .map(ApprovedMcp::new)
            .ok_or(McpFailure::NotApproved)
    }

    /// A listener for what can admit a waiting MCP call or finish a retirement: a permit or a
    /// stdio label coming free.
    pub fn mcp_changes(&self) -> ChangeListener {
        self.shared.mcp_changed.listen()
    }

    /// Checks `call`, which reached the broker at `now`, and fixes its deadline.
    pub fn mcp_pending(&self, call: &McpCall, now: McpTime) -> Result<McpPending, McpFailure> {
        self.shared.pending_mcp(call, now)
    }

    /// Takes a step toward retiring `definition`'s stdio label, once it is revoked.
    pub fn mcp_retire_step(&self, definition: &McpDefinition) -> McpRetire {
        self.shared.retire_step(definition)
    }

    /// The runner retired `label`'s session: the label is free again.
    pub fn mcp_retired(&self, label: &str) {
        self.shared.retired(label);
    }

    /// A handle that doesn't keep the broker alive.
    pub fn downgrade(&self) -> WeakSourceBroker {
        WeakSourceBroker(Arc::downgrade(&self.shared))
    }
}

/// A [`SourceBroker`] that may be gone.
#[derive(Clone)]
pub struct WeakSourceBroker(Weak<Shared>);

impl WeakSourceBroker {
    pub fn upgrade(&self) -> Option<SourceBroker> {
        self.0.upgrade().map(|shared| SourceBroker { shared })
    }
}

impl McpPending {
    /// The call's deadline, on the caller's timeline.
    pub fn deadline(&self) -> McpTime {
        self.deadline
    }

    /// Whether the call needs a stdio label.
    pub fn is_stdio(&self) -> bool {
        self.stdio
    }

    /// Admits the call on the settings, grant and time as they are now: a fresh cached value, a
    /// running fetch to join, a new fetch, or a wait. `now` is read again at the commit, under
    /// the broker's lock and the grant's gate, so a call whose deadline passed while it was
    /// checked, locked or reserving a stdio label starts nothing. A new fetch keeps `cancel`.
    pub fn admit(
        &mut self,
        now: McpClock<'_>,
        cancel: Box<dyn McpCancelHandle>,
    ) -> Result<McpAdmission, McpFailure> {
        let shared = Arc::clone(&self.shared);
        let grant = &self.key.grant;
        if !grant.is_current() {
            return Err(McpFailure::NotApproved);
        }
        if let Err(error) = shared.parts.mcp_runner.eligible(&self.approved) {
            return Err(grant
                .try_admit_start(|| error)
                .unwrap_or(McpFailure::NotApproved));
        }
        let snapshot = shared.parts.settings.current();
        let mut state = shared.lock();
        state.observe(snapshot);
        let clock = shared.parts.clock.now();
        state.forget_backoff(clock);
        shared.admit_mcp(
            &mut state,
            &self.key,
            self.stdio,
            clock,
            now,
            self.deadline,
            &mut self.queue,
            cancel,
        )
    }
}

/// What a fetch is cached under: the space it ran for, the folder it ran in when that isn't the
/// space's, the entry's label, the resolved argv and the approved definition. It holds argv, so it is never printed.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CliKey {
    space: SpaceId,
    checkout: Option<Arc<Checkout>>,
    label: String,
    argv: Vec<String>,
    hash: String,
    /// Its reply is checked before it is cached.
    checked: bool,
}

#[derive(Clone, PartialEq, Eq, Hash)]
enum Key {
    Cli(CliKey),
    Mcp(Arc<McpKey>),
}

#[derive(PartialEq, Eq, Hash)]
struct McpKey {
    space: SpaceId,
    grant: McpGrant,
    arguments: String,
}

impl Key {
    /// The heap bytes the key owns, with each argument's own `String`.
    fn owned_bytes(&self) -> usize {
        match self {
            Self::Cli(key) => {
                key.space.0.len()
                    + key.checkout.as_ref().map_or(0, |at| at.owned_bytes())
                    + key.label.len()
                    + key.hash.len()
                    + key
                        .argv
                        .iter()
                        .map(|word| word.len() + size_of::<String>())
                        .sum::<usize>()
            }
            Self::Mcp(key) => {
                key.space.0.len()
                    + key.grant.tool().server().len()
                    + key.grant.tool().tool().len()
                    + key.grant.server().definition_hash.len()
                    + size_of::<u64>()
                    + key.arguments.len()
            }
        }
    }
}

/// Whether `settings` still approves the definition `key` was made under.
fn approves(settings: &HostSettings, key: &Key) -> bool {
    match key {
        Key::Cli(key) => settings.entry(&key.label).is_some_and(|entry| {
            settings.state(entry) == EntryState::Approved && entry.definition_hash == key.hash
        }),
        Key::Mcp(key) => key.grant.is_current(),
    }
}

enum CacheValue {
    Cli(CliValue),
    Mcp(Arc<str>),
}

struct Cached {
    value: CacheValue,
    fresh_until: Millis,
    fetched_at: Millis,
    fetch_id: u64,
    fetched_unix_ms: u64,
    bytes: usize,
}

struct Backoff {
    failures: u32,
    retry_at: Millis,
}

/// Why a fetch gave no value.
#[derive(Clone, Copy)]
enum Failure {
    Command(CommandFailure),
    TimedOut,
    Cancelled,
    NotUtf8,
    NotJson,
    /// A checked call's reply wasn't what it asked for.
    Broken,
    /// The branch it was asked of isn't checked out there any more.
    Moved,
}

/// What a call says whose branch or worktree has gone from its folder.
const MOVED: &str =
    "another branch is checked out there now, or the worktree was moved or replaced";

type Outcome = Result<(CliValue, u64), Failure>;

/// An entry's declared not-found exit: the exit status, and the key of the check entry whose
/// failure on record switches the exemption off.
struct NotFoundRule {
    status: i32,
    check: Key,
}

struct Fetch {
    key: Key,
    label: String,
    timeout_ms: u64,
    ttl_ms: u64,
    waiters: usize,
    /// The last waiter left, so the command was stopped.
    cancelled: bool,
    /// Its definition is no longer approved.
    stale: bool,
    not_found: Option<NotFoundRule>,
    outcome: Option<Outcome>,
    running: Option<Box<dyn RunningCommand>>,
}

/// The caller's clock on the MCP timeline ([`McpTime`]). Core reads the time through it at each
/// decision that needs the time as it is then (admission, a waiter's liveness, a commit), as it
/// reads [`Monotonic`] for CLI calls, and never reads a clock itself.
pub type McpClock<'a> = &'a (dyn Fn() -> McpTime + Sync);

/// What one MCP fetch gave its waiters: the value and its fetch time, or why it gave none.
pub type McpOutcome = Result<(Arc<Value>, u64), McpFailure>;

/// Where a fetch leaves its outcome for its waiters, who look again on each change.
struct McpSlot {
    outcome: Mutex<SlotState>,
    changed: ChangeSignal,
}

enum SlotState {
    Pending,
    Done(McpOutcome),
    /// The fetch ended without an outcome for its waiters.
    Closed,
}

impl McpSlot {
    fn new() -> McpSlot {
        McpSlot {
            outcome: Mutex::new(SlotState::Pending),
            changed: ChangeSignal::new(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SlotState> {
        self.outcome.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn set(&self, outcome: McpOutcome) {
        *self.lock() = SlotState::Done(outcome);
        self.changed.notify();
    }

    fn close(&self) {
        let mut state = self.lock();
        if matches!(*state, SlotState::Pending) {
            *state = SlotState::Closed;
            drop(state);
            self.changed.notify();
        }
    }
}

struct McpFetch {
    cancel: Box<dyn McpCancelHandle>,
    /// Each live waiter's deadline, on the caller's timeline.
    waiters: HashMap<u64, McpTime>,
    slot: Arc<McpSlot>,
}

impl McpFetch {
    fn last_deadline(&self) -> Option<McpTime> {
        self.waiters.values().copied().max()
    }

    fn has_waiter(&self, now: McpTime) -> bool {
        self.last_deadline().is_some_and(|deadline| now < deadline)
    }
}

impl Drop for McpFetch {
    fn drop(&mut self) {
        self.slot.close();
    }
}

/// One caller waiting on a fetch's outcome. The caller must [`leave`](McpWaiter::leave) once
/// it stops waiting, so a fetch nobody waits for is cancelled.
pub struct McpWaiter {
    shared: Arc<Shared>,
    key: Arc<McpKey>,
    fetch: u64,
    id: u64,
    slot: Arc<McpSlot>,
}

impl McpWaiter {
    /// A listener for the fetch's outcome. Make it before reading [`McpWaiter::outcome`].
    pub fn listen(&self) -> ChangeListener {
        self.slot.changed.listen()
    }

    /// The fetch's outcome, once it has one: `None` while it runs, and
    /// `Some(Err(McpFailure::Failed))` when it ended without one for its waiters.
    pub fn outcome(&self) -> Option<Result<McpOutcome, McpFailure>> {
        match &*self.slot.lock() {
            SlotState::Pending => None,
            SlotState::Done(outcome) => Some(Ok(outcome.clone())),
            SlotState::Closed => Some(Err(McpFailure::Failed)),
        }
    }

    /// Stops waiting. The fetch is bounded by its remaining waiters, or cancelled when none is
    /// left.
    pub fn leave(self) {
        self.shared.leave_mcp(&self.key, self.fetch, self.id);
    }
}

struct StdioSlot {
    definition: McpDefinition,
    phase: StdioPhase,
}

enum StdioPhase {
    Idle,
    Running { fetch: u64, deadline: McpTime },
    TimingOut,
    Retiring,
}

struct StdioWait {
    definition: McpDefinition,
    bound: Option<u64>,
    timed_out: bool,
}

/// One MCP call from its checks until it is answered or gives up: its key, its deadline and
/// its place in its label's stdio queue. The sources adapter's async loop drives it
/// (adapters/sources/mcp_broker.rs). Times are points on the MCP timeline ([`McpTime`]); core
/// reads no clock but [`Monotonic`] for the cache, as for CLI calls.
pub struct McpPending {
    shared: Arc<Shared>,
    approved: ApprovedMcp,
    key: Arc<McpKey>,
    stdio: bool,
    deadline: McpTime,
    queue: Option<u64>,
}

impl Drop for McpPending {
    fn drop(&mut self) {
        let Some(id) = self.queue else { return };
        let label = self.key.grant.tool().server();
        let mut state = self.shared.lock();
        if let Some(pending) = state.mcp_queues.get_mut(label) {
            pending.remove(&id);
            if pending.is_empty() {
                state.mcp_queues.remove(label);
            }
        }
    }
}

/// What an admission decided.
pub enum McpAdmission {
    /// A fresh cached value, as compact JSON.
    Cached {
        compact: Arc<str>,
        fetched_unix_ms: u64,
    },
    /// No permit or stdio label is free yet: wait for a change and admit again.
    Waiting,
    /// The call joined a running fetch.
    Joined(McpWaiter),
    /// The call started a fetch: the caller executes it and waits on it.
    Start(McpWaiter, McpStart),
}

/// A started fetch, for the caller to execute through the MCP runner and then
/// [`finish`](McpStart::finish).
pub struct McpStart {
    shared: Arc<Shared>,
    key: Arc<McpKey>,
    fetch: u64,
    reservation: Option<McpStdioReservation>,
    monitor: Option<McpDefinition>,
    admitted_at: McpTime,
    deadline: McpTime,
}

impl McpStart {
    /// When the fetch was admitted, on the caller's timeline: its execution timeout starts here.
    pub fn admitted_at(&self) -> McpTime {
        self.admitted_at
    }

    /// When its execution timeout ends, on the caller's timeline. Core fences the label's
    /// queued stdio callers against this same deadline; the runner gets what is left of it.
    pub fn execution_deadline(&self) -> McpTime {
        self.deadline
    }

    /// A new stdio label's definition, which the caller retires once it is revoked.
    pub fn take_monitor(&mut self) -> Option<McpDefinition> {
        self.monitor.take()
    }

    /// The stdio reservation the execution runs under.
    pub fn reservation_id(&self) -> Option<u64> {
        self.reservation.as_ref().map(|reservation| reservation.id)
    }

    /// What the runner calls when it commits a stdio timeout.
    pub fn timeout_notice(&self) -> McpTimeoutNotice {
        McpTimeoutNotice {
            shared: Arc::downgrade(&self.shared),
            key: Arc::clone(&self.key),
            fetch: self.fetch,
        }
    }

    /// The runner returned `result`. The stdio reservation is released first.
    pub fn finish(mut self, result: Result<McpResult, McpFailure>, now: McpClock<'_>) {
        let stdio = self.reservation.is_some();
        drop(self.reservation.take());
        self.shared
            .finish_mcp(self.fetch, &self.key, result, stdio, now);
    }
}

/// A runner's notice that a stdio execution timed out, before it starts reaping.
pub struct McpTimeoutNotice {
    shared: Weak<Shared>,
    key: Arc<McpKey>,
    fetch: u64,
}

impl McpTimeoutNotice {
    pub fn notify(&self, now: McpClock<'_>) {
        if let Some(shared) = self.shared.upgrade() {
            shared.timeout_mcp(self.fetch, &self.key, &mut shared.lock(), now);
        }
    }
}

/// Where retiring a revoked stdio definition stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpRetire {
    /// The label no longer holds this definition: nothing to retire.
    Gone,
    /// An execution still holds the label: wait for a change and look again.
    Busy,
    /// The label is now retiring: retire it through the runner, then
    /// [`SourceBroker::mcp_retired`].
    Ready,
}

#[derive(Default)]
struct State {
    /// The newest settings the broker has seen. Calls are admitted against these.
    latest: Option<SettingsSnapshot>,
    free_permits: usize,
    cache: HashMap<Key, Cached>,
    cache_bytes: usize,
    backoff: HashMap<Key, Backoff>,
    dedup: HashMap<Key, u64>,
    fetches: HashMap<u64, Fetch>,
    mcp_fetches: HashMap<u64, McpFetch>,
    mcp_queues: HashMap<String, HashMap<u64, StdioWait>>,
    stdio: HashMap<String, StdioSlot>,
    next_fetch: u64,
    next_waiter: u64,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    waiting: usize,
    recheck_epoch: u64,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    rechecked: usize,
    #[cfg_attr(not(feature = "test-support"), allow(dead_code))]
    recheck_target: usize,
}

impl State {
    fn new() -> State {
        State {
            free_permits: SOURCE_PERMITS,
            ..State::default()
        }
    }

    /// Takes `read` if it is at least as new as the settings already seen, and answers the
    /// newest: a read taken before another thread's newer one never rolls the settings back.
    fn observe(&mut self, read: SettingsSnapshot) -> SettingsSnapshot {
        match &self.latest {
            Some(latest) if latest.generation > read.generation => latest.clone(),
            Some(latest) if latest.generation == read.generation => {
                self.latest = Some(read.clone());
                read
            }
            _ => {
                self.prune(&read.settings);
                self.latest = Some(read.clone());
                read
            }
        }
    }

    /// Whether the newest settings seen still approve `key`'s definition.
    fn admits(&self, key: &Key) -> bool {
        self.latest
            .as_ref()
            .is_some_and(|latest| approves(&latest.settings, key))
    }

    /// Drops everything held for a definition that is no longer approved. A fetch still running
    /// for one answers its waiters and is then forgotten.
    fn prune(&mut self, settings: &HostSettings) {
        let approved = |key: &Key| approves(settings, key);
        self.cache.retain(|key, _| approved(key));
        self.cache_bytes = self.cache.values().map(|cached| cached.bytes).sum();
        self.backoff.retain(|key, _| approved(key));
        self.dedup.retain(|key, _| approved(key));
        for fetch in self.fetches.values_mut() {
            if !approved(&fetch.key) {
                fetch.stale = true;
            }
        }
    }

    /// Forgets the keys whose wait ended long enough ago.
    fn forget_backoff(&mut self, now: Millis) {
        self.backoff
            .retain(|_, backoff| backoff.retry_at.0.saturating_add(BACKOFF_FORGET_MS) > now.0);
    }

    fn fail(&mut self, key: &Key, now: Millis, max_keys: usize) {
        if !self.backoff.contains_key(key) {
            while self.backoff.len() >= max_keys.max(1) {
                let soonest = self
                    .backoff
                    .iter()
                    .min_by_key(|(_, backoff)| backoff.retry_at)
                    .map(|(key, _)| key.clone());
                let Some(soonest) = soonest else { break };
                self.backoff.remove(&soonest);
            }
        }
        let failures = self
            .backoff
            .get(key)
            .map_or(0, |backoff| backoff.failures)
            .saturating_add(1);
        let doubled = BACKOFF_FIRST_MS.saturating_mul(1u64 << (failures - 1).min(20));
        let delay = doubled.min(BACKOFF_MAX_MS);
        self.backoff.insert(
            key.clone(),
            Backoff {
                failures,
                retry_at: Millis(now.0.saturating_add(delay)),
            },
        );
    }

    /// Caches `cached`: expired entries go first, then the oldest fetched, until it fits under
    /// both the byte cap and the entry cap.
    fn insert_cache(&mut self, key: Key, cached: Cached, now: Millis, limits: &SourceLimits) {
        if let Some(old) = self.cache.remove(&key) {
            self.cache_bytes -= old.bytes;
        }
        let cap = limits.cache_bytes;
        if cached.bytes > cap || limits.cache_entries == 0 {
            return;
        }
        let before = self.cache.len();
        self.cache.retain(|_, entry| entry.fresh_until > now);
        if self.cache.len() != before {
            self.cache_bytes = self.cache.values().map(|entry| entry.bytes).sum();
        }
        while self.cache_bytes + cached.bytes > cap || self.cache.len() >= limits.cache_entries {
            let oldest = self
                .cache
                .iter()
                .min_by_key(|(_, entry)| (entry.fetched_at, entry.fetch_id))
                .map(|(key, _)| key.clone());
            let Some(oldest) = oldest else { break };
            if let Some(gone) = self.cache.remove(&oldest) {
                self.cache_bytes -= gone.bytes;
            }
        }
        self.cache_bytes += cached.bytes;
        self.cache.insert(key, cached);
    }
}

struct Shared {
    parts: SourceParts,
    limits: SourceLimits,
    state: Mutex<State>,
    /// Wakes blocked CLI callers: a permit or an outcome came. A caller never signals it only
    /// because it waits, or two of them would keep each other awake.
    changed: Condvar,
    /// Wakes the test hooks that count blocked callers.
    #[cfg(feature = "test-support")]
    hooks: Condvar,
    /// Wakes MCP calls waiting on admission, and retirements waiting on an idle label.
    mcp_changed: ChangeSignal,
}

fn refused(label: &str, code: CliErrorCode, text: &str) -> CliAnswer {
    CliAnswer::refused(label, code, format!("{label}: {text}"))
}

fn failure_answer(label: &str, failure: Failure, timeout_ms: u64) -> CliAnswer {
    match failure {
        Failure::Moved => refused(label, CliErrorCode::SourceFailed, MOVED),
        Failure::TimedOut => refused(
            label,
            CliErrorCode::SourceTimeout,
            &format!("the command ran past its {timeout_ms} ms limit and was stopped"),
        ),
        Failure::Command(CommandFailure::Spawn) => refused(
            label,
            CliErrorCode::SourceFailed,
            "the command couldn't be started",
        ),
        Failure::Command(
            end @ (CommandFailure::Status(status) | CommandFailure::Http { status, .. }),
        ) => {
            let said = match end {
                CommandFailure::Http { http, .. } => {
                    format!("the command exited with status {status} (HTTP {http})")
                }
                _ => format!("the command exited with status {status}"),
            };
            let mut answer = refused(label, CliErrorCode::SourceFailed, &said);
            if let Err(error) = &mut answer.result {
                error.status = Some(status);
            }
            answer
        }
        Failure::Command(CommandFailure::Signal) => refused(
            label,
            CliErrorCode::SourceFailed,
            "the command was ended by a signal",
        ),
        Failure::Command(CommandFailure::TooLarge) => refused(
            label,
            CliErrorCode::SourceFailed,
            &format!(
                "the command wrote more than {CLI_OUTPUT_MAX_BYTES} bytes; its output was refused"
            ),
        ),
        Failure::Command(CommandFailure::Io) => refused(
            label,
            CliErrorCode::SourceFailed,
            "the command's output couldn't be read",
        ),
        Failure::Broken => refused(
            label,
            CliErrorCode::SourceFailed,
            "the output isn't the reply that was asked for",
        ),
        Failure::NotUtf8 => refused(
            label,
            CliErrorCode::SourceFailed,
            "the output isn't UTF-8 text",
        ),
        Failure::NotJson => refused(
            label,
            CliErrorCode::SourceFailed,
            "the output isn't valid JSON",
        ),
        Failure::Cancelled => refused(label, CliErrorCode::SourceFailed, "the command was stopped"),
    }
}

/// Whether `failure` is a not-found exit: the entry's declared status, while its check entry is
/// approved and has no failure on record. Such a failure clears the key's backoff instead of
/// counting.
fn is_not_found_exit(state: &State, rule: Option<&NotFoundRule>, failure: &Failure) -> bool {
    match (rule, failure) {
        (
            Some(rule),
            Failure::Command(CommandFailure::Status(status) | CommandFailure::Http { status, .. }),
        ) => {
            rule.status == *status
                && state.admits(&rule.check)
                && !state.backoff.contains_key(&rule.check)
        }
        _ => false,
    }
}

/// Whether a failed fetch counts toward its key's backoff.
fn counts_toward_backoff(failure: Failure) -> bool {
    !matches!(failure, Failure::Cancelled | Failure::Moved)
}

/// The value a command's end gives, or why it gives none.
fn outcome_of(end: CommandEnd, output: OutputFormat, fetched_unix_ms: u64) -> Outcome {
    match end {
        CommandEnd::Exited { stdout } => {
            let text = String::from_utf8(stdout).map_err(|_| Failure::NotUtf8)?;
            match output {
                OutputFormat::Text => Ok((CliValue::Text(Arc::from(text)), fetched_unix_ms)),
                OutputFormat::Json => {
                    serde_json::from_str::<IgnoredAny>(&text).map_err(|_| Failure::NotJson)?;
                    Ok((CliValue::Json(Arc::from(text)), fetched_unix_ms))
                }
            }
        }
        CommandEnd::Failed(failure) => Err(Failure::Command(failure)),
        CommandEnd::TimedOut => Err(Failure::TimedOut),
        CommandEnd::Cancelled => Err(Failure::Cancelled),
    }
}

/// What a cache entry is charged: its value, the bytes its key owns and the fixed overhead.
fn entry_bytes(key: &Key, value: &CliValue) -> usize {
    let value = match value {
        CliValue::Text(text) | CliValue::Json(text) => text.len(),
    };
    value + key.owned_bytes() + SOURCE_CACHE_ENTRY_OVERHEAD_BYTES
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings now in force, with everything held for a dropped definition released. The
    /// watch is read outside the broker's lock; [`State::observe`] keeps the newest.
    fn snapshot(&self) -> SettingsSnapshot {
        let read = self.parts.settings.current();
        self.lock().observe(read)
    }

    fn release_permit(&self, state: &mut State) {
        state.free_permits += 1;
        self.mcp_changed.notify();
        self.changed.notify_all();
    }

    /// Blocks until something changes or `deadline` is near, then reads the clock again.
    fn pause<'a>(
        &self,
        mut state: MutexGuard<'a, State>,
        deadline: Millis,
        now: Millis,
        seen: &mut Option<u64>,
    ) -> (MutexGuard<'a, State>, Millis) {
        if seen.is_none() {
            *seen = Some(state.recheck_epoch);
        }
        state.waiting += 1;
        #[cfg(feature = "test-support")]
        self.hooks.notify_all();
        let wait = Duration::from_millis(deadline.0.saturating_sub(now.0));
        let (mut state, _) = self
            .changed
            .wait_timeout(state, wait)
            .unwrap_or_else(PoisonError::into_inner);
        state.waiting -= 1;
        let now = self.parts.clock.now();
        if seen.is_some_and(|epoch| epoch < state.recheck_epoch) {
            *seen = Some(state.recheck_epoch);
            state.rechecked += 1;
            #[cfg(feature = "test-support")]
            self.hooks.notify_all();
        }
        (state, now)
    }

    /// Resolves an approved stream entry. It reads the newest settings and nothing else: no
    /// cache, dedup, backoff, permit or folder check.
    fn check_stream(&self, label: &str, args_text: &str) -> Result<StreamSpec, StreamRefusal> {
        let snapshot = self.snapshot();
        let settings = &snapshot.settings;
        let entry = match settings.entry(label) {
            Some(entry)
                if settings.state(entry) == EntryState::Approved
                    && entry.mode_or_default() == SourceMode::Stream =>
            {
                entry
            }
            _ => return Err(StreamRefusal::NotApproved),
        };
        let args = entry
            .resolve((!args_text.is_empty()).then_some(args_text))
            .map_err(|_| StreamRefusal::BadArgs)?;
        Ok(StreamSpec {
            label: entry.label.clone(),
            definition_hash: entry.definition_hash.clone(),
            program: entry.program.clone(),
            args,
            env: entry.env.clone(),
        })
    }

    /// One call. Its deadline is fixed when it arrives, so the approval check, the args, the
    /// folder check and the lock all count against it. A fresh cached value is answered without
    /// starting anything; no command starts after the deadline, and an outcome seen only after
    /// it is a timeout. Each admission decides on the settings read just before it (after the
    /// checks, and again after every wait) and on the clock read after them.
    fn run(self: &Arc<Self>, call: CliCall, pinned: Option<(&str, ReplyCheck)>) -> CliAnswer {
        let arrived = self.parts.clock.now();
        let snapshot = self.snapshot();
        let settings = &snapshot.settings;
        let entry = match settings.entry(&call.label) {
            Some(entry)
                if settings.state(entry) == EntryState::Approved
                    && entry.mode_or_default() == SourceMode::Run
                    && pinned.is_none_or(|(hash, _)| entry.definition_hash == hash) =>
            {
                entry
            }
            _ => return CliAnswer::denied(),
        };
        let label = call.label.as_str();
        let argv = match entry.resolve(call.args.as_deref()) {
            Ok(argv) => argv,
            Err(message) => return CliAnswer::refused(label, CliErrorCode::BadArgs, message),
        };
        let Some(space) = call.space.clone() else {
            return refused(
                label,
                CliErrorCode::SourceFailed,
                "this run has no space folder to run the command in",
            );
        };
        let checkout = call.checkout.clone();
        let (cwd, whose) = match checkout.as_ref().and_then(|at| at.path()) {
            Some(folder) => (SpaceId(folder.to_owned()), "the worktree's"),
            None => (space.clone(), "the space's"),
        };
        if self.parts.dirs.check_dir(&cwd, "").is_err() {
            let message = format!("{whose} folder can't be used, so the command didn't run");
            return refused(label, CliErrorCode::SourceFailed, &message);
        }
        if !self.still_there(checkout.as_deref()) {
            return refused(label, CliErrorCode::SourceFailed, MOVED);
        }

        let timeout_ms = entry.timeout_ms_or_default();
        let wait_ms = timeout_ms
            .saturating_add(CLI_KILL_GRACE_MS)
            .min(call.budget_ms);
        let deadline = arrived.saturating_add(Millis(wait_ms));
        let output = entry.output_or_default();
        let cli_key = CliKey {
            space,
            checkout,
            label: label.to_owned(),
            argv,
            hash: entry.definition_hash.clone(),
            checked: pinned.is_some(),
        };
        let check = pinned.map(|(_, check)| check);
        let key = Key::Cli(cli_key.clone());
        let not_found = entry.not_found.as_ref().and_then(|declared| {
            let check = settings.entry(&declared.check)?;
            let argv = check.resolve(None).ok()?;
            Some(NotFoundRule {
                status: i32::from(declared.status),
                check: Key::Cli(CliKey {
                    space: cli_key.space.clone(),
                    checkout: cli_key.checkout.clone(),
                    label: check.label.clone(),
                    argv,
                    hash: check.definition_hash.clone(),
                    checked: false,
                }),
            })
        });

        // The settings may have changed while the args and the folder were checked: read them
        // again, outside the lock, before the first admission.
        let read = self.parts.settings.current();
        let mut state = self.lock();
        state.observe(read);
        let mut now = self.parts.clock.now();
        let mut seen = None;
        let mut paused = false;
        let (id, starter) = loop {
            if !state.admits(&key) {
                return CliAnswer::denied();
            }
            state.forget_backoff(now);
            if let Some(Cached {
                value: CacheValue::Cli(value),
                fetched_unix_ms,
                ..
            }) = state.cache.get(&key).filter(|c| c.fresh_until > now)
            {
                return CliAnswer::value(
                    label,
                    value.clone(),
                    *fetched_unix_ms,
                    TraceOutcome::Cached,
                );
            }
            if let Some(retry_at) = state.backoff.get(&key).map(|b| b.retry_at) {
                if retry_at > now {
                    let seconds = (retry_at.0 - now.0).div_ceil(1000);
                    return refused(
                        label,
                        CliErrorCode::RateLimited,
                        &format!(
                            "the command failed recently and is backing off; it may run again in {seconds} s"
                        ),
                    );
                }
            }
            if now >= deadline {
                let text = if paused {
                    format!(
                        "no source permit came free within the call's {wait_ms} ms; {SOURCE_PERMITS} commands were running"
                    )
                } else {
                    "the run had too little time left to run the command".to_owned()
                };
                return refused(label, CliErrorCode::SourceTimeout, &text);
            }
            let running_id = state.dedup.get(&key).copied();
            if let Some(id) = running_id {
                if let Some(fetch) = state.fetches.get_mut(&id) {
                    fetch.waiters += 1;
                    break (id, false);
                }
            }
            if state.free_permits > 0 {
                state.free_permits -= 1;
                let id = state.next_fetch;
                state.next_fetch += 1;
                state.fetches.insert(
                    id,
                    Fetch {
                        key: key.clone(),
                        label: label.to_owned(),
                        timeout_ms,
                        ttl_ms: entry.ttl_ms_or_default(),
                        waiters: 1,
                        cancelled: false,
                        stale: false,
                        not_found,
                        outcome: None,
                        running: None,
                    },
                );
                state.dedup.insert(key.clone(), id);
                drop(state);
                let command = CliCommand {
                    program: entry.program.clone(),
                    args: cli_key.argv,
                    env: entry.env.clone(),
                    cwd: cwd.0.clone(),
                    timeout_ms,
                };
                // The wait for a permit may have been long.
                if self.still_there(cli_key.checkout.as_deref()) {
                    let shared = Arc::clone(self);
                    let checkout = cli_key.checkout;
                    let running = self.parts.runner.start(
                        command,
                        Box::new(move |end| shared.finish(id, output, check, checkout, end)),
                    );
                    state = self.lock();
                    if let Some(fetch) = state.fetches.get_mut(&id) {
                        if fetch.waiters == 0 {
                            fetch.cancelled = true;
                            running.cancel();
                        } else if fetch.outcome.is_none() {
                            fetch.running = Some(running);
                        }
                    }
                } else {
                    self.complete(id, Err(Failure::Moved));
                    state = self.lock();
                }
                now = self.parts.clock.now();
                break (id, true);
            }
            (state, _) = self.pause(state, deadline, now, &mut seen);
            paused = true;
            // A permit may have come free after the settings changed: read them again, outside
            // the lock, then read the clock, so the next admission decides on both as they are
            // now.
            drop(state);
            let read = self.parts.settings.current();
            state = self.lock();
            state.observe(read);
            now = self.parts.clock.now();
        };
        self.await_fetch(label, state, id, starter, deadline, now, wait_ms, seen)
    }

    /// Waits for fetch `id`'s outcome until `deadline`, as one of its waiters. An outcome seen
    /// only after the deadline is refused like no outcome; a success is still cached.
    #[allow(clippy::too_many_arguments)]
    fn await_fetch(
        &self,
        call_label: &str,
        mut state: MutexGuard<'_, State>,
        id: u64,
        starter: bool,
        deadline: Millis,
        mut now: Millis,
        wait_ms: u64,
        mut seen: Option<u64>,
    ) -> CliAnswer {
        loop {
            let Some(fetch) = state.fetches.get_mut(&id) else {
                return refused(
                    call_label,
                    CliErrorCode::SourceFailed,
                    "the command was stopped",
                );
            };
            let label = fetch.label.clone();
            let timeout_ms = fetch.timeout_ms;
            if now >= deadline {
                fetch.waiters -= 1;
                if fetch.waiters == 0 {
                    if fetch.outcome.is_some() {
                        state.fetches.remove(&id);
                    } else {
                        fetch.cancelled = true;
                        if let Some(running) = &fetch.running {
                            running.cancel();
                        }
                        let key = fetch.key.clone();
                        if state.dedup.get(&key) == Some(&id) {
                            state.dedup.remove(&key);
                        }
                    }
                }
                return refused(
                    &label,
                    CliErrorCode::SourceTimeout,
                    &format!("the command didn't answer within the call's {wait_ms} ms"),
                );
            }
            if let Some(outcome) = fetch.outcome.clone() {
                fetch.waiters -= 1;
                if fetch.waiters == 0 {
                    state.fetches.remove(&id);
                }
                return match outcome {
                    Ok((value, fetched_unix_ms)) => {
                        let trace = if starter {
                            TraceOutcome::Ok
                        } else {
                            TraceOutcome::Shared
                        };
                        CliAnswer::value(&label, value, fetched_unix_ms, trace)
                    }
                    Err(failure) => failure_answer(&label, failure, timeout_ms),
                };
            }
            (state, now) = self.pause(state, deadline, now, &mut seen);
        }
    }

    /// Fetch `id`'s command ended. Its output is checked before the broker's lock is taken.
    /// Of a branch that isn't checked out there any more, it says nothing.
    fn finish(
        &self,
        id: u64,
        output: OutputFormat,
        check: Option<ReplyCheck>,
        checkout: Option<Arc<Checkout>>,
        end: CommandEnd,
    ) {
        let mut outcome = outcome_of(end, output, self.parts.wall.now_unix_ms());
        if let (Ok((value, _)), Some(check)) = (&outcome, check) {
            if !check(value) {
                outcome = Err(Failure::Broken);
            }
        }
        if !self.still_there(checkout.as_deref()) {
            outcome = Err(Failure::Moved);
        }
        self.complete(id, outcome);
    }

    fn still_there(&self, checkout: Option<&Checkout>) -> bool {
        checkout.is_none_or(|at| self.parts.dirs.is_checked_out(at))
    }

    fn complete(&self, id: u64, outcome: Outcome) {
        let mut state = self.lock();
        self.release_permit(&mut state);
        let Some(fetch) = state.fetches.get(&id) else {
            self.changed.notify_all();
            return;
        };
        let key = fetch.key.clone();
        let ttl_ms = fetch.ttl_ms;
        let counted = !(fetch.cancelled || fetch.stale);
        let now = self.parts.clock.now();
        if state.dedup.get(&key) == Some(&id) {
            state.dedup.remove(&key);
        }
        if counted {
            state.forget_backoff(now);
            let not_found_exit = outcome.as_ref().err().is_some_and(|failure| {
                let rule = state.fetches.get(&id).and_then(|f| f.not_found.as_ref());
                is_not_found_exit(&state, rule, failure)
            });
            match &outcome {
                Ok((value, fetched_unix_ms)) => {
                    state.backoff.remove(&key);
                    if ttl_ms > 0 {
                        let cached = Cached {
                            bytes: entry_bytes(&key, value),
                            value: CacheValue::Cli(value.clone()),
                            fresh_until: now.saturating_add(Millis(ttl_ms)),
                            fetched_at: now,
                            fetch_id: id,
                            fetched_unix_ms: *fetched_unix_ms,
                        };
                        state.insert_cache(key, cached, now, &self.limits);
                    }
                }
                Err(_) if not_found_exit => {
                    state.backoff.remove(&key);
                }
                Err(failure) if counts_toward_backoff(*failure) => {
                    state.fail(&key, now, self.limits.backoff_keys)
                }
                Err(_) => {}
            }
        }
        if let Some(fetch) = state.fetches.get_mut(&id) {
            fetch.outcome = Some(outcome);
            fetch.running = None;
            if fetch.waiters == 0 {
                state.fetches.remove(&id);
            }
        }
        self.changed.notify_all();
    }

    /// Checks an MCP call that arrived at `now` and fixes its deadline: the server's timeout
    /// and kill grace from when the call entered the host, and no later than the loader's run
    /// less the margin.
    fn pending_mcp(
        self: &Arc<Self>,
        call: &McpCall,
        now: McpTime,
    ) -> Result<McpPending, McpFailure> {
        let grant = call.approved.grant().clone();
        if self.parts.settings.mcp_grant(grant.tool()).as_ref() != Some(&grant) {
            return Err(McpFailure::NotApproved);
        }
        // What is left after `now` of each budget, then added to `now`: nothing is subtracted
        // from `now`, which may sit near the timeline's origin. A budget already spent leaves
        // `now` itself, a deadline that has passed.
        let timeout = Duration::from_millis(grant.server().timeout_ms)
            .saturating_add(Duration::from_millis(CLI_KILL_GRACE_MS))
            .saturating_sub(Duration::from_millis(call.spent_ms));
        let loader = Duration::from_millis(call.loader_left_ms)
            .saturating_sub(Duration::from_millis(RUN_MARGIN_MS));
        let deadline = now.saturating_add(timeout.min(loader));
        let stdio = call.approved.transport() == McpTransport::Stdio;
        Ok(McpPending {
            shared: Arc::clone(self),
            approved: call.approved.clone(),
            key: Arc::new(McpKey {
                space: call.space.clone(),
                grant,
                arguments: call.arguments.compact().to_owned(),
            }),
            stdio,
            deadline,
            queue: None,
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn admit_mcp(
        self: &Arc<Self>,
        state: &mut State,
        mcp: &Arc<McpKey>,
        stdio: bool,
        clock: Millis,
        now: McpClock<'_>,
        deadline: McpTime,
        queue: &mut Option<u64>,
        cancel: Box<dyn McpCancelHandle>,
    ) -> Result<McpAdmission, McpFailure> {
        if let Some(answer) = mcp
            .grant
            .try_admit_start(|| self.reuse_mcp(state, mcp, clock, now, deadline, *queue))
            .ok_or(McpFailure::NotApproved)??
        {
            return Ok(answer);
        }
        let label = mcp.grant.tool().server();
        let definition = mcp.grant.definition();
        let ready = !stdio
            || match state.stdio.get(label) {
                Some(slot) => {
                    matches!(slot.phase, StdioPhase::Idle)
                        && slot.definition.same_lifetime(definition)
                }
                None => state.stdio.len() < STDIO_LABEL_SLOTS,
            };
        // The broker lock keeps a free permit available for this transition. Only
        // ask for a real stdio slot when that permit can be committed immediately.
        // The adapter takes its slot lock before the publication gate, so obtain
        // (and, on refusal, discard) the reservation outside that gate.
        let mut reservation = None;
        let admitted = state.free_permits > 0
            && ready
            && (!stdio || {
                reservation = self.parts.mcp_runner.reserve_stdio(mcp.grant.server());
                reservation.is_some()
            });
        if !admitted {
            if stdio && queue.is_none() {
                let bound = state
                    .stdio
                    .get(label)
                    .filter(|slot| slot.definition.same_lifetime(definition))
                    .and_then(|slot| match slot.phase {
                        StdioPhase::Running { fetch, deadline } if now() < deadline => Some(fetch),
                        _ => None,
                    });
                let id = state.next_waiter;
                state.next_waiter += 1;
                state
                    .mcp_queues
                    .entry(label.to_owned())
                    .or_default()
                    .insert(
                        id,
                        StdioWait {
                            definition: definition.clone(),
                            bound,
                            timed_out: false,
                        },
                    );
                *queue = Some(id);
            }
            return Ok(McpAdmission::Waiting);
        }
        mcp.grant
            .try_admit_start(|| {
                let started = now();
                if started >= deadline {
                    return Err(McpFailure::Timeout);
                }
                // A fresh fetch's cancellation is open, so its first waiter's bound holds.
                if !cancel.set_deadline(deadline) {
                    return Err(McpFailure::Timeout);
                }
                state.free_permits -= 1;
                let id = state.next_fetch;
                state.next_fetch += 1;
                if stdio {
                    if let Some(pending) = state.mcp_queues.get_mut(label) {
                        for waiter in pending.values_mut() {
                            if !waiter.timed_out && waiter.definition.same_lifetime(definition) {
                                waiter.bound = Some(id);
                            }
                        }
                    }
                }
                let execution_deadline =
                    started.saturating_add(Duration::from_millis(mcp.grant.server().timeout_ms));
                let new_slot = stdio
                    && state
                        .stdio
                        .insert(
                            label.to_owned(),
                            StdioSlot {
                                definition: definition.clone(),
                                phase: StdioPhase::Running {
                                    fetch: id,
                                    deadline: execution_deadline,
                                },
                            },
                        )
                        .is_none();
                let waiter = state.next_waiter;
                state.next_waiter += 1;
                let slot = Arc::new(McpSlot::new());
                state.mcp_fetches.insert(
                    id,
                    McpFetch {
                        cancel,
                        waiters: HashMap::from([(waiter, deadline)]),
                        slot: Arc::clone(&slot),
                    },
                );
                state.dedup.insert(Key::Mcp(Arc::clone(mcp)), id);
                Ok(McpAdmission::Start(
                    McpWaiter {
                        shared: Arc::clone(self),
                        key: Arc::clone(mcp),
                        fetch: id,
                        id: waiter,
                        slot,
                    },
                    McpStart {
                        shared: Arc::clone(self),
                        key: Arc::clone(mcp),
                        fetch: id,
                        reservation: reservation.take(),
                        monitor: new_slot.then(|| definition.clone()),
                        admitted_at: started,
                        deadline: execution_deadline,
                    },
                ))
            })
            .ok_or(McpFailure::NotApproved)?
    }

    fn reuse_mcp(
        self: &Arc<Self>,
        state: &mut State,
        mcp: &Arc<McpKey>,
        clock: Millis,
        now: McpClock<'_>,
        deadline: McpTime,
        queue: Option<u64>,
    ) -> Result<Option<McpAdmission>, McpFailure> {
        let label = mcp.grant.tool().server();
        if queue.is_some_and(|id| {
            state
                .mcp_queues
                .get(label)
                .and_then(|pending| pending.get(&id))
                .is_some_and(|waiter| waiter.timed_out)
        }) {
            return Err(McpFailure::Timeout);
        }
        let key = Key::Mcp(Arc::clone(mcp));
        if let Some(Cached {
            value: CacheValue::Mcp(value),
            fetched_unix_ms,
            ..
        }) = state
            .cache
            .get(&key)
            .filter(|cached| cached.fresh_until > clock)
        {
            return Ok(Some(McpAdmission::Cached {
                compact: Arc::clone(value),
                fetched_unix_ms: *fetched_unix_ms,
            }));
        }
        let now = now();
        if now >= deadline {
            return Err(McpFailure::Timeout);
        }
        if state
            .backoff
            .get(&key)
            .is_some_and(|backoff| backoff.retry_at > clock)
        {
            return Err(McpFailure::RateLimited);
        }
        if let Some(id) = state.dedup.get(&key).copied() {
            if state.stdio.get(label).is_some_and(|slot| {
                matches!(slot.phase, StdioPhase::Running { fetch, deadline } if fetch == id && now >= deadline)
            }) {
                return Ok(None);
            }
            if let Some(waiter) = self.join_mcp(state, mcp, id, deadline) {
                return Ok(Some(McpAdmission::Joined(waiter)));
            }
            if let Some(fetch) = state.mcp_fetches.get(&id) {
                fetch.cancel.cancel();
            }
            state.dedup.remove(&key);
        }
        Ok(None)
    }

    fn join_mcp(
        self: &Arc<Self>,
        state: &mut State,
        mcp: &Arc<McpKey>,
        id: u64,
        deadline: McpTime,
    ) -> Option<McpWaiter> {
        let waiter = state.next_waiter;
        state.next_waiter += 1;
        let fetch = state.mcp_fetches.get_mut(&id)?;
        let bound = fetch
            .last_deadline()
            .map_or(deadline, |last| last.max(deadline));
        if !fetch.cancel.set_deadline(bound) {
            return None;
        }
        fetch.waiters.insert(waiter, deadline);
        Some(McpWaiter {
            shared: Arc::clone(self),
            key: Arc::clone(mcp),
            fetch: id,
            id: waiter,
            slot: Arc::clone(&fetch.slot),
        })
    }

    fn leave_mcp(&self, mcp: &Arc<McpKey>, id: u64, waiter: u64) {
        let mut state = self.lock();
        if let Some(fetch) = state.mcp_fetches.get_mut(&id) {
            fetch.waiters.remove(&waiter);
            if !fetch
                .last_deadline()
                .is_some_and(|deadline| fetch.cancel.set_deadline(deadline))
            {
                fetch.cancel.cancel();
                let key = Key::Mcp(Arc::clone(mcp));
                if state.dedup.get(&key) == Some(&id) {
                    state.dedup.remove(&key);
                }
            }
        }
    }

    /// The runner commits this notice before starting reap. Only callers bound
    /// to this execution see its timeout; the label and permit remain occupied.
    fn timeout_mcp(&self, id: u64, mcp: &Arc<McpKey>, state: &mut State, now: McpClock<'_>) {
        let label = mcp.grant.tool().server();
        let Some(slot) = state.stdio.get_mut(label) else {
            return;
        };
        if !matches!(slot.phase, StdioPhase::Running { fetch, .. } if fetch == id) {
            return;
        }
        slot.phase = StdioPhase::TimingOut;
        if let Some(pending) = state.mcp_queues.get_mut(label) {
            for waiter in pending
                .values_mut()
                .filter(|waiter| waiter.bound == Some(id))
            {
                waiter.timed_out = true;
            }
        }
        let key = Key::Mcp(Arc::clone(mcp));
        if state.dedup.get(&key) == Some(&id) {
            state.dedup.remove(&key);
            let count = state.mcp_fetches.get(&id).and_then(|fetch| {
                mcp.grant.try_admit_start(|| {
                    let live = fetch.has_waiter(now());
                    fetch.slot.set(Err(McpFailure::Timeout));
                    live
                })
            });
            if count == Some(true) {
                let clock = self.parts.clock.now();
                state.forget_backoff(clock);
                state.fail(&key, clock, self.limits.backoff_keys);
            }
        }
        self.mcp_changed.notify();
    }

    fn finish_mcp(
        &self,
        id: u64,
        mcp: &Arc<McpKey>,
        result: Result<McpResult, McpFailure>,
        stdio: bool,
        now: McpClock<'_>,
    ) {
        let grant = &mcp.grant;
        let key = Key::Mcp(Arc::clone(mcp));
        let clock = self.parts.clock.now();
        let fetched_unix_ms = self.parts.wall.now_unix_ms();
        let mut state = self.lock();
        if stdio && matches!(&result, Err(McpFailure::Timeout)) {
            self.timeout_mcp(id, mcp, &mut state, now);
        }
        let fetch = state.mcp_fetches.remove(&id);
        let current = state.dedup.get(&key) == Some(&id);
        if current {
            state.dedup.remove(&key);
        }
        let mut cache = None;
        let mut backoff = false;
        let mut success = false;
        let _ = grant.try_admit_start(|| {
            let Some(fetch) = &fetch else {
                return;
            };
            if !current || !fetch.has_waiter(now()) {
                return;
            }
            let outcome = result.map(|result| {
                let value = Arc::new(result.value);
                let ttl_ms = grant.server().ttl_ms;
                success = true;
                if ttl_ms > 0 {
                    cache = Some(Cached {
                        bytes: result.compact.len()
                            + key.owned_bytes()
                            + SOURCE_CACHE_ENTRY_OVERHEAD_BYTES,
                        value: CacheValue::Mcp(result.compact),
                        fresh_until: clock.saturating_add(Millis(ttl_ms)),
                        fetched_at: clock,
                        fetch_id: id,
                        fetched_unix_ms,
                    });
                }
                (value, fetched_unix_ms)
            });
            backoff = matches!(outcome, Err(McpFailure::Failed | McpFailure::Timeout));
            fetch.slot.set(outcome);
        });
        // Commit was fenced above. Keep the potentially expensive eviction pass outside the
        // publication gate; lookups still need the broker lock and this exact live grant.
        if success {
            state.backoff.remove(&key);
            if let Some(cache) = cache {
                state.insert_cache(key, cache, clock, &self.limits);
            }
        } else if backoff {
            state.forget_backoff(clock);
            state.fail(&key, clock, self.limits.backoff_keys);
        }
        if stdio {
            if let Some(slot) = state.stdio.get_mut(grant.tool().server()) {
                slot.phase = StdioPhase::Idle;
            }
        }
        self.release_permit(&mut state);
        drop(fetch);
    }

    /// Marks `definition`'s idle stdio label as retiring, or says why it can't yet.
    fn retire_step(&self, definition: &McpDefinition) -> McpRetire {
        let mut state = self.lock();
        let Some(slot) = state.stdio.get_mut(&definition.server().label) else {
            return McpRetire::Gone;
        };
        if !slot.definition.same_lifetime(definition) {
            return McpRetire::Gone;
        }
        if matches!(slot.phase, StdioPhase::Idle) {
            // No replacement, including a same-hash reapproval, can acquire this
            // label until retire returns. Idle retirement takes no source permit.
            slot.phase = StdioPhase::Retiring;
            return McpRetire::Ready;
        }
        McpRetire::Busy
    }

    fn retired(&self, label: &str) {
        let mut state = self.lock();
        state.stdio.remove(label);
        self.mcp_changed.notify();
    }

    fn list(&self) -> SourceCatalog {
        let snapshot = self.snapshot();
        let mut state = self.lock();
        let now = self.parts.clock.now();
        state.forget_backoff(now);
        let sources = snapshot
            .settings
            .entries()
            .iter()
            .map(|entry| {
                let ours = |key: &Key| {
                    matches!(key, Key::Cli(key) if key.label == entry.label && key.hash == entry.definition_hash)
                };
                let fresh = state
                    .cache
                    .iter()
                    .filter(|(key, cached)| ours(key) && cached.fresh_until > now)
                    .count();
                let fetching = state.dedup.keys().filter(|key| ours(key)).count();
                let waits: Vec<u64> = state
                    .backoff
                    .iter()
                    .filter(|(key, backoff)| ours(key) && backoff.retry_at > now)
                    .map(|(_, backoff)| backoff.retry_at.0 - now.0)
                    .collect();
                CatalogEntry {
                    label: entry.label.clone(),
                    state: snapshot.settings.state(entry),
                    program: entry.program.clone(),
                    args: entry.args.clone(),
                    slots: entry
                        .slots
                        .iter()
                        .map(|(name, slot)| (name.clone(), slot.clone()))
                        .collect(),
                    env_names: entry.env.keys().cloned().collect(),
                    mode: entry.mode_or_default(),
                    output: entry.output_or_default(),
                    timeout_ms: entry.timeout_ms_or_default(),
                    ttl_ms: entry.ttl_ms_or_default(),
                    cache: CacheState {
                        fresh,
                        fetching,
                        backing_off: waits.len(),
                        retry_in_ms: waits.iter().copied().max(),
                    },
                }
            })
            .collect();
        drop(state);
        let mut catalog = SourceCatalog {
            settings: snapshot.state.clone(),
            sources,
            mcp_sources: Vec::new(),
        };
        let mcp = snapshot.settings.mcp();
        for server in mcp.servers() {
            catalog.add_mcp_source(
                server.label.clone(),
                mcp.state(server),
                server.transport().as_str(),
                mcp.effective_tools(server).to_vec(),
            );
        }
        catalog
    }
}

//! The CLI and MCP source broker: approval, args, the source cache and its in-flight dedup, freshness,
//! per-key backoff and the source permit pool (SPEC.md, Data sources, Refresh and cache,
//! Limits). All execution goes through the CLI and MCP runner ports.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError, Weak};
use std::time::{Duration, Instant};

use serde::de::IgnoredAny;
use serde_json::Value;
use tokio::sync::watch;

use crate::model::{
    EntryState, HostSettings, McpTransport, Millis, OutputFormat, SourceMode, SpaceId,
};
use crate::ports::{
    ApprovedMcp, CacheState, CatalogEntry, CliAnswer, CliCall, CliCommand, CliErrorCode,
    CliSources, CliValue, CommandEnd, CommandFailure, McpAnswer, McpCall, McpCancel,
    McpCancelSender, McpDefinition, McpExecution, McpFailure, McpGrant, McpResult, McpRunner,
    McpSources, McpStdioExecution, McpStdioReservation, McpTool, Monotonic, ProjectDirs,
    RunningCommand, SettingsSnapshot, SettingsWatch, SourceCatalog, SourceRunner, StreamRefusal,
    StreamSpec, TraceOutcome, WallClock, CLI_KILL_GRACE_MS, CLI_OUTPUT_MAX_BYTES, RUN_MARGIN_MS,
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
                mcp_changed: watch::Sender::new(()),
                #[cfg(feature = "test-support")]
                mcp_waits: watch::Sender::new(0),
            }),
        }
    }

    /// Counts the MCP calls that have reached a queue or joined-fetch wait.
    #[cfg(feature = "test-support")]
    pub fn observe_mcp_waits(&self) -> watch::Receiver<u64> {
        self.shared.mcp_waits.subscribe()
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
                .changed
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
                .changed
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
        self.shared.run(call)
    }

    fn list_sources(&self) -> SourceCatalog {
        self.shared.list()
    }

    fn check_stream(&self, label: &str, args_text: &str) -> Result<StreamSpec, StreamRefusal> {
        self.shared.check_stream(label, args_text)
    }
}

#[async_trait::async_trait]
impl McpSources for SourceBroker {
    fn approve(&self, tool: &McpTool) -> Result<ApprovedMcp, McpFailure> {
        self.shared
            .parts
            .settings
            .mcp_grant(tool)
            .map(ApprovedMcp::new)
            .ok_or(McpFailure::NotApproved)
    }

    async fn call(&self, call: McpCall) -> Result<McpAnswer, McpFailure> {
        self.shared.run_mcp(call).await
    }
}

/// What a fetch is cached under: the space it ran in, the entry's label, the resolved argv and
/// the approved definition. It holds argv, so it is never printed.
#[derive(Clone, PartialEq, Eq, Hash)]
struct CliKey {
    space: SpaceId,
    label: String,
    argv: Vec<String>,
    hash: String,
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
}

type Outcome = Result<(CliValue, u64), Failure>;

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
    outcome: Option<Outcome>,
    running: Option<Box<dyn RunningCommand>>,
}

type McpOutcome = Result<(Arc<Value>, u64), McpFailure>;

struct McpFetch {
    cancel: McpCancelSender,
    waiters: HashMap<u64, Instant>,
    result: watch::Sender<Option<McpOutcome>>,
}

impl McpFetch {
    fn last_deadline(&self) -> Option<Instant> {
        self.waiters.values().copied().max()
    }

    fn has_waiter(&self) -> bool {
        self.last_deadline()
            .is_some_and(|deadline| Instant::now() < deadline)
    }
}

struct McpWaiter {
    shared: Arc<Shared>,
    key: Key,
    fetch: u64,
    id: u64,
    result: watch::Receiver<Option<McpOutcome>>,
}

impl Drop for McpWaiter {
    fn drop(&mut self) {
        self.shared.leave_mcp(&self.key, self.fetch, self.id);
    }
}

struct StdioSlot {
    definition: McpDefinition,
    phase: StdioPhase,
}

enum StdioPhase {
    Idle,
    Running { fetch: u64, deadline: Instant },
    TimingOut,
    Retiring,
}

struct StdioWait {
    definition: McpDefinition,
    bound: Option<u64>,
    timed_out: bool,
}

struct McpQueue<'a> {
    shared: &'a Shared,
    label: &'a str,
    id: Option<u64>,
}

impl Drop for McpQueue<'_> {
    fn drop(&mut self) {
        let Some(id) = self.id else { return };
        let mut state = self.shared.lock();
        let pending = state.mcp_queues.get_mut(self.label).unwrap();
        pending.remove(&id);
        if pending.is_empty() {
            state.mcp_queues.remove(self.label);
        }
    }
}

enum McpAdmission {
    Cached(Arc<str>, u64),
    Waiting,
    Joined(McpWaiter),
    Start {
        waiter: McpWaiter,
        started: Instant,
        cancel: McpCancel,
        monitor: Option<McpDefinition>,
        reservation: Option<McpStdioReservation>,
    },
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
    changed: Condvar,
    mcp_changed: watch::Sender<()>,
    #[cfg(feature = "test-support")]
    mcp_waits: watch::Sender<u64>,
}

fn refused(label: &str, code: CliErrorCode, text: &str) -> CliAnswer {
    CliAnswer::refused(label, code, format!("{label}: {text}"))
}

fn failure_answer(label: &str, failure: Failure, timeout_ms: u64) -> CliAnswer {
    match failure {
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
        Failure::Command(CommandFailure::Status(status)) => refused(
            label,
            CliErrorCode::SourceFailed,
            &format!("the command exited with status {status}"),
        ),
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

/// Whether a failed fetch counts toward its key's backoff.
fn counts_toward_backoff(failure: Failure) -> bool {
    !matches!(failure, Failure::Cancelled)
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
        self.mcp_changed.send_replace(());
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
        self.changed.notify_all();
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
            self.changed.notify_all();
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
            .resolve(Some(args_text))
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
    fn run(self: &Arc<Self>, call: CliCall) -> CliAnswer {
        let arrived = self.parts.clock.now();
        let snapshot = self.snapshot();
        let settings = &snapshot.settings;
        let entry = match settings.entry(&call.label) {
            Some(entry)
                if settings.state(entry) == EntryState::Approved
                    && entry.mode_or_default() == SourceMode::Run =>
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
        if self.parts.dirs.check_dir(&space, "").is_err() {
            return refused(
                label,
                CliErrorCode::SourceFailed,
                "the space's folder can't be used, so the command didn't run",
            );
        }

        let timeout_ms = entry.timeout_ms_or_default();
        let wait_ms = timeout_ms
            .saturating_add(CLI_KILL_GRACE_MS)
            .min(call.budget_ms);
        let deadline = arrived.saturating_add(Millis(wait_ms));
        let output = entry.output_or_default();
        let cli_key = CliKey {
            space,
            label: label.to_owned(),
            argv,
            hash: entry.definition_hash.clone(),
        };
        let key = Key::Cli(cli_key.clone());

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
                    cwd: cli_key.space.0,
                    timeout_ms,
                };
                let shared = Arc::clone(self);
                let running = self
                    .parts
                    .runner
                    .start(command, Box::new(move |end| shared.finish(id, output, end)));
                state = self.lock();
                if let Some(fetch) = state.fetches.get_mut(&id) {
                    if fetch.waiters == 0 {
                        fetch.cancelled = true;
                        running.cancel();
                    } else if fetch.outcome.is_none() {
                        fetch.running = Some(running);
                    }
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
    fn finish(&self, id: u64, output: OutputFormat, end: CommandEnd) {
        let outcome = outcome_of(end, output, self.parts.wall.now_unix_ms());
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

    async fn run_mcp(self: &Arc<Self>, call: McpCall) -> Result<McpAnswer, McpFailure> {
        let grant = call.approved.grant().clone();
        if self.parts.settings.mcp_grant(grant.tool()).as_ref() != Some(&grant) {
            return Err(McpFailure::NotApproved);
        }
        let timeout = Duration::from_millis(grant.server().timeout_ms);
        let deadline = (call.entered_at + timeout + Duration::from_millis(CLI_KILL_GRACE_MS)).min(
            call.loader_deadline
                .checked_sub(Duration::from_millis(RUN_MARGIN_MS))
                .unwrap_or(call.entered_at),
        );
        let key = Key::Mcp(Arc::new(McpKey {
            space: call.space,
            grant: grant.clone(),
            arguments: call.arguments.compact().to_owned(),
        }));
        let stdio = call.approved.transport() == McpTransport::Stdio;
        // Subscribe before checking readiness. A release between checking and polling the
        // wait must be visible both to a queued stdio call and to an HTTP call.
        let mut changed = self.mcp_changed.subscribe();
        let mut stdio_changed = if stdio {
            self.parts.mcp_runner.stdio_readiness()
        } else {
            None
        };
        let mut queue = McpQueue {
            shared: self,
            label: grant.tool().server(),
            id: None,
        };
        let (mut waiter, outcome) = loop {
            if !grant.is_current() {
                return Err(McpFailure::NotApproved);
            }
            if let Err(error) = self.parts.mcp_runner.eligible(&call.approved) {
                return Err(grant
                    .try_admit_start(|| error)
                    .unwrap_or(McpFailure::NotApproved));
            }
            let snapshot = self.parts.settings.current();
            let admission = {
                let mut state = self.lock();
                state.observe(snapshot);
                let now = self.parts.clock.now();
                state.forget_backoff(now);
                self.admit_mcp(&mut state, &key, stdio, now, deadline, &mut queue)?
            };
            match admission {
                McpAdmission::Cached(compact, fetched_unix_ms) => {
                    let value = serde_json::from_str(&compact).map_err(|_| McpFailure::Failed)?;
                    return grant
                        .try_admit_start(|| McpAnswer {
                            value: Arc::new(value),
                            fetched_unix_ms,
                            outcome: TraceOutcome::Cached,
                        })
                        .ok_or(McpFailure::NotApproved);
                }
                McpAdmission::Joined(waiter) => break (waiter, TraceOutcome::Shared),
                McpAdmission::Start {
                    waiter,
                    started,
                    cancel,
                    monitor,
                    reservation,
                } => {
                    if let Some(definition) = monitor {
                        tokio::spawn(Self::retire_invalid_definition(
                            Arc::downgrade(self),
                            definition,
                        ));
                    }
                    let shared = Arc::clone(self);
                    let id = waiter.fetch;
                    let fetch_key = key.clone();
                    let stdio = reservation.as_ref().map(|reservation| {
                        let shared = Arc::downgrade(self);
                        let key = key.clone();
                        McpStdioExecution {
                            reservation: reservation.id,
                            on_timeout: Box::new(move || {
                                if let Some(shared) = shared.upgrade() {
                                    shared.timeout_mcp(id, &key, &mut shared.lock());
                                }
                            }),
                        }
                    });
                    let execution = McpExecution {
                        approved: call.approved,
                        arguments: call.arguments,
                        entered_at: started,
                        deadline: started + timeout,
                        cancel,
                        stdio,
                    };
                    tokio::spawn(async move {
                        shared
                            .execute_mcp(id, fetch_key, execution, reservation)
                            .await;
                    });
                    break (waiter, TraceOutcome::Ok);
                }
                McpAdmission::Waiting => {
                    #[cfg(feature = "test-support")]
                    self.mcp_waits.send_modify(|n| *n += 1);
                    tokio::select! {
                        biased;
                        _ = grant.revoked() => return Err(McpFailure::NotApproved),
                        _ = tokio::time::sleep_until(deadline.into()) => return Err(McpFailure::Timeout),
                        _ = changed.changed() => {}
                        _ = async {
                            match &mut stdio_changed {
                                Some(changed) => { let _ = changed.changed().await; }
                                None => std::future::pending().await,
                            }
                        } => {}
                    }
                }
            }
        };
        drop(queue);
        #[cfg(feature = "test-support")]
        self.mcp_waits.send_modify(|n| *n += 1);
        let fetched = tokio::select! {
            biased;
            _ = grant.revoked() => return Err(McpFailure::NotApproved),
            _ = tokio::time::sleep_until(deadline.into()) => return Err(McpFailure::Timeout),
            result = waiter.result.wait_for(Option::is_some) => {
                result.ok().and_then(|result| result.clone()).ok_or(McpFailure::Failed)?
            }
        };
        grant
            .try_admit_start(|| {
                if Instant::now() >= deadline {
                    return Err(McpFailure::Timeout);
                }
                let (value, fetched_unix_ms) = fetched?;
                Ok(McpAnswer {
                    value,
                    fetched_unix_ms,
                    outcome,
                })
            })
            .ok_or(McpFailure::NotApproved)?
    }

    fn admit_mcp(
        self: &Arc<Self>,
        state: &mut State,
        key: &Key,
        stdio: bool,
        now: Millis,
        deadline: Instant,
        queue: &mut McpQueue<'_>,
    ) -> Result<McpAdmission, McpFailure> {
        let Key::Mcp(mcp) = key else { unreachable!() };
        if let Some(answer) = mcp
            .grant
            .try_admit_start(|| self.reuse_mcp(state, key, now, deadline, queue))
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
            if stdio && queue.id.is_none() {
                let bound = state
                    .stdio
                    .get(label)
                    .filter(|slot| slot.definition.same_lifetime(definition))
                    .and_then(|slot| match slot.phase {
                        StdioPhase::Running { fetch, deadline } if Instant::now() < deadline => {
                            Some(fetch)
                        }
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
                queue.id = Some(id);
            }
            return Ok(McpAdmission::Waiting);
        }
        mcp.grant
            .try_admit_start(|| {
                state.free_permits -= 1;
                let started = Instant::now();
                if started >= deadline {
                    state.free_permits += 1;
                    return Err(McpFailure::Timeout);
                }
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
                let new_slot = stdio
                    && state
                        .stdio
                        .insert(
                            label.to_owned(),
                            StdioSlot {
                                definition: definition.clone(),
                                phase: StdioPhase::Running {
                                    fetch: id,
                                    deadline: started
                                        + Duration::from_millis(mcp.grant.server().timeout_ms),
                                },
                            },
                        )
                        .is_none();
                let (cancel, cancelled) = McpCancel::channel();
                state.mcp_fetches.insert(
                    id,
                    McpFetch {
                        cancel,
                        waiters: HashMap::new(),
                        result: watch::Sender::new(None),
                    },
                );
                state.dedup.insert(key.clone(), id);
                Ok(McpAdmission::Start {
                    waiter: self.join_mcp(state, key, id, deadline).unwrap(),
                    started,
                    cancel: cancelled,
                    monitor: new_slot.then(|| definition.clone()),
                    reservation: reservation.take(),
                })
            })
            .ok_or(McpFailure::NotApproved)?
    }

    fn reuse_mcp(
        self: &Arc<Self>,
        state: &mut State,
        key: &Key,
        now: Millis,
        deadline: Instant,
        queue: &McpQueue<'_>,
    ) -> Result<Option<McpAdmission>, McpFailure> {
        if queue
            .id
            .is_some_and(|id| state.mcp_queues[queue.label][&id].timed_out)
        {
            return Err(McpFailure::Timeout);
        }
        if let Some(Cached {
            value: CacheValue::Mcp(value),
            fetched_unix_ms,
            ..
        }) = state
            .cache
            .get(key)
            .filter(|cached| cached.fresh_until > now)
        {
            return Ok(Some(McpAdmission::Cached(
                Arc::clone(value),
                *fetched_unix_ms,
            )));
        }
        let at = Instant::now();
        if at >= deadline {
            return Err(McpFailure::Timeout);
        }
        if state
            .backoff
            .get(key)
            .is_some_and(|backoff| backoff.retry_at > now)
        {
            return Err(McpFailure::RateLimited);
        }
        if let Some(id) = state.dedup.get(key).copied() {
            if state.stdio.get(queue.label).is_some_and(|slot| {
                matches!(slot.phase, StdioPhase::Running { fetch, deadline } if fetch == id && at >= deadline)
            }) {
                return Ok(None);
            }
            if let Some(waiter) = self.join_mcp(state, key, id, deadline) {
                return Ok(Some(McpAdmission::Joined(waiter)));
            }
            state.mcp_fetches[&id].cancel.cancel();
            state.dedup.remove(key);
        }
        Ok(None)
    }

    fn join_mcp(
        self: &Arc<Self>,
        state: &mut State,
        key: &Key,
        id: u64,
        deadline: Instant,
    ) -> Option<McpWaiter> {
        let waiter = state.next_waiter;
        state.next_waiter += 1;
        let fetch = state.mcp_fetches.get_mut(&id).unwrap();
        if !fetch.cancel.set_deadline(
            fetch
                .last_deadline()
                .map_or(deadline, |last| last.max(deadline)),
        ) {
            return None;
        }
        fetch.waiters.insert(waiter, deadline);
        Some(McpWaiter {
            shared: Arc::clone(self),
            key: key.clone(),
            fetch: id,
            id: waiter,
            result: fetch.result.subscribe(),
        })
    }

    fn leave_mcp(&self, key: &Key, id: u64, waiter: u64) {
        let mut state = self.lock();
        if let Some(fetch) = state.mcp_fetches.get_mut(&id) {
            fetch.waiters.remove(&waiter);
            if !fetch
                .last_deadline()
                .is_some_and(|deadline| fetch.cancel.set_deadline(deadline))
            {
                fetch.cancel.cancel();
                if state.dedup.get(key) == Some(&id) {
                    state.dedup.remove(key);
                }
            }
        }
    }

    async fn execute_mcp(
        &self,
        id: u64,
        key: Key,
        execution: McpExecution,
        reservation: Option<McpStdioReservation>,
    ) {
        let result = if !execution.approved.grant().is_current() {
            Err(McpFailure::NotApproved)
        } else if execution.stdio.is_none() && execution.cancel.is_cancelled() {
            Err(McpFailure::Cancelled)
        } else {
            // Never race this future against caller cancellation. The runner receives the
            // signal, but only its return says the worker/group has joined.
            self.parts.mcp_runner.execute(execution).await
        };
        let stdio = reservation.is_some();
        drop(reservation);
        self.finish_mcp(id, key, result, stdio);
    }

    /// The runner commits this notice before starting reap. Only callers bound
    /// to this execution see its timeout; the label and permit remain occupied.
    fn timeout_mcp(&self, id: u64, key: &Key, state: &mut State) {
        let Key::Mcp(mcp) = key else { unreachable!() };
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
        if state.dedup.get(key) == Some(&id) {
            state.dedup.remove(key);
            let fetch = &state.mcp_fetches[&id];
            let count = mcp.grant.try_admit_start(|| {
                let live = fetch.has_waiter();
                fetch.result.send_replace(Some(Err(McpFailure::Timeout)));
                live
            });
            if count == Some(true) {
                let now = self.parts.clock.now();
                state.forget_backoff(now);
                state.fail(key, now, self.limits.backoff_keys);
            }
        }
        self.mcp_changed.send_replace(());
    }

    fn finish_mcp(&self, id: u64, key: Key, result: Result<McpResult, McpFailure>, stdio: bool) {
        let Key::Mcp(mcp) = &key else { unreachable!() };
        let grant = &mcp.grant;
        let now = self.parts.clock.now();
        let fetched_unix_ms = self.parts.wall.now_unix_ms();
        let mut state = self.lock();
        if stdio && matches!(&result, Err(McpFailure::Timeout)) {
            self.timeout_mcp(id, &key, &mut state);
        }
        let fetch = state.mcp_fetches.remove(&id).unwrap();
        let current = state.dedup.get(&key) == Some(&id);
        if current {
            state.dedup.remove(&key);
        }
        let mut cache = None;
        let mut backoff = false;
        let mut success = false;
        let _ = grant.try_admit_start(|| {
            if !current || !fetch.has_waiter() {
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
                        fresh_until: now.saturating_add(Millis(ttl_ms)),
                        fetched_at: now,
                        fetch_id: id,
                        fetched_unix_ms,
                    });
                }
                (value, fetched_unix_ms)
            });
            backoff = matches!(outcome, Err(McpFailure::Failed | McpFailure::Timeout));
            fetch.result.send_replace(Some(outcome));
        });
        // Commit was fenced above. Keep the potentially expensive eviction pass outside the
        // publication gate; lookups still need the broker lock and this exact live grant.
        if success {
            state.backoff.remove(&key);
            if let Some(cache) = cache {
                state.insert_cache(key.clone(), cache, now, &self.limits);
            }
        } else if backoff {
            state.forget_backoff(now);
            state.fail(&key, now, self.limits.backoff_keys);
        }
        if stdio {
            let label = grant.tool().server();
            state.stdio.get_mut(label).unwrap().phase = StdioPhase::Idle;
        }
        self.release_permit(&mut state);
    }

    async fn retire_invalid_definition(shared: Weak<Self>, definition: McpDefinition) {
        definition.revoked().await;
        let Some(shared) = shared.upgrade() else {
            return;
        };
        let label = &definition.server().label;
        let mut changed = shared.mcp_changed.subscribe();
        loop {
            {
                let mut state = shared.lock();
                let Some(slot) = state.stdio.get_mut(label) else {
                    return;
                };
                if !slot.definition.same_lifetime(&definition) {
                    return;
                }
                if matches!(slot.phase, StdioPhase::Idle) {
                    // No replacement, including a same-hash reapproval, can acquire this
                    // label until retire returns. Idle retirement takes no source permit.
                    slot.phase = StdioPhase::Retiring;
                    break;
                }
            }
            let _ = changed.changed().await;
        }
        shared
            .parts
            .mcp_runner
            .retire(label, &definition.server().definition_hash)
            .await;
        let mut state = shared.lock();
        state.stdio.remove(label);
        shared.mcp_changed.send_replace(());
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

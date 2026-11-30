//! The CLI source broker: approval, args, the source cache and its in-flight dedup, freshness,
//! per-key backoff and the source permit pool (SPEC.md, Data sources, Refresh and cache,
//! Limits). No I/O: it runs commands through SourceRunner and reads time through Monotonic and
//! WallClock.

use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use serde::de::IgnoredAny;

use crate::model::{EntryState, HostSettings, Millis, OutputFormat, SpaceId};
use crate::ports::{
    CacheState, CatalogEntry, CliAnswer, CliCall, CliCommand, CliErrorCode, CliSources, CliValue,
    CommandEnd, CommandFailure, Monotonic, ProjectDirs, RunningCommand, SettingsSnapshot,
    SettingsWatch, SourceCatalog, SourceRunner, TraceOutcome, WallClock, CLI_KILL_GRACE_MS,
    CLI_OUTPUT_MAX_BYTES,
};

/// How many commands run at once. The loader engine's own admission is separate.
pub const SOURCE_PERMITS: usize = 8;

/// The most bytes of command output the cache holds.
pub const SOURCE_CACHE_MAX_BYTES: usize = 134_217_728;

/// The wait after a key's first failure, in milliseconds.
pub const BACKOFF_FIRST_MS: u64 = 10_000;

/// The longest wait after a failure, in milliseconds.
pub const BACKOFF_MAX_MS: u64 = 600_000;

/// How long after its wait ends a key's failures are forgotten, in milliseconds.
pub const BACKOFF_FORGET_MS: u64 = 600_000;

/// The longest the test hooks wait with nothing changing.
#[cfg(feature = "test-support")]
const HOOK_BOUND: Duration = Duration::from_secs(10);

/// What the broker is built from.
pub struct SourceParts {
    pub settings: Arc<dyn SettingsWatch>,
    pub runner: Arc<dyn SourceRunner>,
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
        SourceBroker::with_max(parts, SOURCE_CACHE_MAX_BYTES)
    }

    /// A broker whose cache holds at most `bytes`.
    #[cfg(feature = "test-support")]
    pub fn with_cache_max(parts: SourceParts, bytes: usize) -> SourceBroker {
        SourceBroker::with_max(parts, bytes)
    }

    fn with_max(parts: SourceParts, cache_max: usize) -> SourceBroker {
        SourceBroker {
            shared: Arc::new(Shared {
                parts,
                cache_max,
                state: Mutex::new(State::new()),
                changed: Condvar::new(),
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
}

/// What a fetch is cached under: the space it ran in, the entry's label, the resolved argv and
/// the approved definition. It holds argv, so it is never printed.
#[derive(Clone, PartialEq, Eq, Hash)]
struct Key {
    space: SpaceId,
    label: String,
    argv: Vec<String>,
    hash: String,
}

struct Cached {
    value: CliValue,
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
    output: OutputFormat,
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

#[derive(Default)]
struct State {
    generation: u64,
    free_permits: usize,
    cache: HashMap<Key, Cached>,
    cache_bytes: usize,
    backoff: HashMap<Key, Backoff>,
    dedup: HashMap<Key, u64>,
    fetches: HashMap<u64, Fetch>,
    next_fetch: u64,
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

    /// Drops everything held for a definition that is no longer approved. A fetch still running
    /// for one answers its waiters and is then forgotten.
    fn prune(&mut self, settings: &HostSettings) {
        let approved = |key: &Key| {
            settings.entry(&key.label).is_some_and(|entry| {
                settings.state(entry) == EntryState::Approved && entry.definition_hash == key.hash
            })
        };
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

    fn fail(&mut self, key: &Key, now: Millis) {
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

    /// Caches `cached`: expired entries go first, then the oldest fetched, until it fits.
    fn insert_cache(&mut self, key: Key, cached: Cached, now: Millis, cap: usize) {
        if let Some(old) = self.cache.remove(&key) {
            self.cache_bytes -= old.bytes;
        }
        if cached.bytes > cap {
            return;
        }
        let before = self.cache.len();
        self.cache.retain(|_, entry| entry.fresh_until > now);
        if self.cache.len() != before {
            self.cache_bytes = self.cache.values().map(|entry| entry.bytes).sum();
        }
        while self.cache_bytes + cached.bytes > cap {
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
    cache_max: usize,
    state: Mutex<State>,
    changed: Condvar,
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

fn value_bytes(value: &CliValue) -> usize {
    match value {
        CliValue::Text(text) | CliValue::Json(text) => text.len(),
    }
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The settings now in force, with everything held for a dropped definition released.
    fn snapshot(&self) -> SettingsSnapshot {
        let snapshot = self.parts.settings.current();
        let mut state = self.lock();
        if state.generation != snapshot.generation {
            state.generation = snapshot.generation;
            state.prune(&snapshot.settings);
        }
        snapshot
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

    fn run(self: &Arc<Self>, call: CliCall) -> CliAnswer {
        let snapshot = self.snapshot();
        let settings = &snapshot.settings;
        let entry = match settings.entry(&call.label) {
            Some(entry) if settings.state(entry) == EntryState::Approved => entry,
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
        let key = Key {
            space,
            label: label.to_owned(),
            argv,
            hash: entry.definition_hash.clone(),
        };

        let mut state = self.lock();
        let mut now = self.parts.clock.now();
        let deadline = now.saturating_add(Millis(wait_ms));
        let mut seen = None;
        let mut paused = false;
        let (id, starter) = loop {
            state.forget_backoff(now);
            if let Some(cached) = state.cache.get(&key).filter(|c| c.fresh_until > now) {
                return CliAnswer::value(
                    label,
                    cached.value.clone(),
                    cached.fetched_unix_ms,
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
                        output: entry.output_or_default(),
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
                    args: key.argv.clone(),
                    env: entry.env.clone(),
                    cwd: key.space.0.clone(),
                    timeout_ms,
                };
                let shared = Arc::clone(self);
                let running = self
                    .parts
                    .runner
                    .start(command, Box::new(move |end| shared.finish(id, end)));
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
            (state, now) = self.pause(state, deadline, now, &mut seen);
            paused = true;
        };
        self.await_fetch(label, state, id, starter, deadline, now, wait_ms, seen)
    }

    /// Waits for fetch `id`'s outcome until `deadline`, as one of its waiters.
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
            if now >= deadline {
                fetch.waiters -= 1;
                if fetch.waiters == 0 {
                    fetch.cancelled = true;
                    if let Some(running) = &fetch.running {
                        running.cancel();
                    }
                    let key = fetch.key.clone();
                    if state.dedup.get(&key) == Some(&id) {
                        state.dedup.remove(&key);
                    }
                }
                return refused(
                    &label,
                    CliErrorCode::SourceTimeout,
                    &format!("the command didn't answer within the call's {wait_ms} ms"),
                );
            }
            (state, now) = self.pause(state, deadline, now, &mut seen);
        }
    }

    /// Fetch `id`'s command ended.
    fn finish(&self, id: u64, end: CommandEnd) {
        let mut state = self.lock();
        state.free_permits += 1;
        let Some(fetch) = state.fetches.get(&id) else {
            self.changed.notify_all();
            return;
        };
        let key = fetch.key.clone();
        let output = fetch.output;
        let ttl_ms = fetch.ttl_ms;
        let counted = !(fetch.cancelled || fetch.stale);
        let now = self.parts.clock.now();
        let outcome = outcome_of(end, output, self.parts.wall.now_unix_ms());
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
                            value: value.clone(),
                            fresh_until: now.saturating_add(Millis(ttl_ms)),
                            fetched_at: now,
                            fetch_id: id,
                            fetched_unix_ms: *fetched_unix_ms,
                            bytes: value_bytes(value),
                        };
                        state.insert_cache(key, cached, now, self.cache_max);
                    }
                }
                Err(failure) if counts_toward_backoff(*failure) => state.fail(&key, now),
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
                let ours =
                    |key: &Key| key.label == entry.label && key.hash == entry.definition_hash;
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
        SourceCatalog {
            settings: snapshot.state.clone(),
            sources,
        }
    }
}

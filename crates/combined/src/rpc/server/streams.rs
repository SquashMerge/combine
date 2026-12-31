//! Streaming loaders in the server loop (SPEC.md, Streaming loaders). `core::Streams` decides
//! which stream runs, when its lines become records and what clients are told; this file does
//! what it asks: starts and cancels the processes, runs the lines runs on the stream lane,
//! hands the appends and the updates to each watching connection's queue and re-runs a panel's
//! `load`.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::DaemonMessage;
use tokio::sync::mpsc;

use super::Server;
use crate::core::{
    line_text, Append, Layouts, Line, PendingUpdates, PluginPanelStatus, RunInputs, Scheduler,
    StreamEffect, StreamInbox, StreamKey, StreamLimits, StreamReport, StreamResult, StreamWorld,
    Streams, Update,
};
use crate::model::{EntryState, Millis, PanelId, SourceMode, SpaceId};
use crate::ports::{
    LineReading, LoaderEngine, LoaderEngineError, LoaderRun, Monotonic, RunningCommand,
    SettingsSnapshot, SettingsWatch, StreamEnd, StreamLine, StreamRequest, StreamRunner,
    StreamSink, StreamSpec, WallClock,
};

/// What a server needs to run streams. Without it no stream starts.
pub struct StreamParts {
    /// Starts the processes.
    pub runner: Arc<dyn StreamRunner>,
    /// Runs the `onLines` mappings, apart from the loaders' own engine.
    pub lane: Arc<dyn LoaderEngine>,
    /// The allowlist as it is now, read at every start and every housekeeping tick.
    pub settings: Arc<dyn SettingsWatch>,
    pub limits: StreamLimits,
}

/// What a stream's threads tell the server loop.
pub(super) enum StreamWake {
    /// Lines wait in the inbox of the process of generation `gen`.
    Lines { key: StreamKey, gen: u64 },
    /// The runner spawned the process of generation `gen`, at `at_wall_ms` by the wall clock.
    Spawned {
        key: StreamKey,
        gen: u64,
        at_wall_ms: u64,
    },
    /// The process of generation `gen` exited; its end follows the runner's drain.
    Exited { key: StreamKey, gen: u64 },
    /// The process of generation `gen` ended.
    Ended {
        key: StreamKey,
        gen: u64,
        end: StreamEnd,
    },
    /// A lines run answered.
    Mapped {
        key: StreamKey,
        batch: u64,
        run: Box<Result<LoaderRun, LoaderEngineError>>,
    },
}

/// What a pass over the stream effects leaves for the server.
pub(super) struct StreamOutputs {
    pub appends: Vec<Arc<Append>>,
    /// The charts' and tables' updates and reports, in the order they were made.
    pub data: Vec<DataOut>,
    pub reloads: Vec<StreamKey>,
}

/// What a chart's or a table's stream has for its clients.
pub(super) enum DataOut {
    Update(Arc<Update>),
    Report(StreamReport),
}

/// What the charts' and tables' streams owe one connection. Cleared when its watch changes space
/// or ends.
#[derive(Default)]
pub(super) struct DataQueue {
    /// Where each stream stands, the newest word only.
    reports: BTreeMap<StreamKey, StreamReport>,
    updates: PendingUpdates,
    /// When the next updates may go: the ones before took their share of the rate until then.
    after: Millis,
}

impl DataQueue {
    pub(super) fn clear(&mut self) {
        self.reports.clear();
        self.updates.clear();
    }

    fn push(&mut self, out: &DataOut) {
        match out {
            DataOut::Update(update) => self.updates.push(update),
            DataOut::Report(report) => {
                if !report.live {
                    self.updates.purge(&report.key);
                }
                self.reports.insert(report.key.clone(), report.clone());
            }
        }
    }

    /// Whether something may go at `now`.
    pub(super) fn due(&self, now: Millis) -> bool {
        !self.reports.is_empty() || (!self.updates.is_empty() && now >= self.after)
    }

    /// When the updates that wait may go, if that isn't yet.
    fn next(&self, now: Millis) -> Option<Millis> {
        (!self.updates.is_empty() && now < self.after).then_some(self.after)
    }

    pub(super) fn take_reports(&mut self) -> impl Iterator<Item = StreamReport> {
        std::mem::take(&mut self.reports).into_values()
    }

    /// The updates for one turn of the writer slot, at most one frame's bytes together.
    pub(super) fn take_updates(
        &mut self,
        now: Millis,
        bytes_per_sec: u64,
        sendable: impl Fn(&Update) -> bool,
    ) -> Vec<DaemonMessage> {
        if self.updates.is_empty() || now < self.after {
            return Vec::new();
        }
        let (messages, bytes) = self.updates.take(sendable);
        let wait = (bytes as u64)
            .saturating_mul(1_000)
            .div_ceil(bytes_per_sec.max(1));
        self.after = now.saturating_add(Millis(wait));
        messages
    }
}

/// Whose turn the one large answer of a flush is. Each kind that has something goes in turn, so
/// none keeps the others waiting.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(super) enum SlotTurn {
    #[default]
    Results,
    Updates,
    /// The parts of pages and what they saved, and the app URLs' bytes.
    Rest,
}

impl SlotTurn {
    const ALL: usize = 3;

    fn next(self) -> SlotTurn {
        match self {
            SlotTurn::Results => SlotTurn::Updates,
            SlotTurn::Updates => SlotTurn::Rest,
            SlotTurn::Rest => SlotTurn::Results,
        }
    }
}

/// What goes in a free slot: what `parts` gives for the first kind, from `turn` on, that has
/// something. The turn is then the next kind's.
pub(super) fn fill_slot<T>(
    turn: &mut SlotTurn,
    mut parts: impl FnMut(SlotTurn) -> Vec<T>,
) -> Option<(SlotTurn, Vec<T>)> {
    for _ in 0..SlotTurn::ALL {
        let kind = *turn;
        *turn = kind.next();
        let parts = parts(kind);
        if !parts.is_empty() {
            return Some((kind, parts));
        }
    }
    None
}

/// The streams of one server and the processes they started.
pub(super) struct StreamHost {
    streams: Streams,
    parts: StreamParts,
    wake: mpsc::UnboundedSender<StreamWake>,
    monotonic: Arc<dyn Monotonic>,
    wall: Arc<dyn WallClock>,
    running: BTreeMap<StreamKey, (u64, Box<dyn RunningCommand>)>,
    /// The processes cancelled whose end hasn't come yet, by stream and generation, so a
    /// stopping daemon can still kill them.
    stopping: BTreeMap<(StreamKey, u64), Box<dyn RunningCommand>>,
}

impl StreamHost {
    pub(super) fn new(
        parts: StreamParts,
        wake: mpsc::UnboundedSender<StreamWake>,
        monotonic: Arc<dyn Monotonic>,
        wall: Arc<dyn WallClock>,
    ) -> StreamHost {
        StreamHost {
            streams: Streams::new(parts.limits.clone()),
            parts,
            wake,
            monotonic,
            wall,
            running: BTreeMap::new(),
            stopping: BTreeMap::new(),
        }
    }

    pub(super) fn limits(&self) -> &StreamLimits {
        &self.parts.limits
    }

    /// The allowlist as it is now.
    pub(super) fn settings(&self) -> SettingsSnapshot {
        self.parts.settings.current()
    }

    /// The panel's last good result became `base_id`, from a run that asked for `request`.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn result_landed(
        &mut self,
        key: StreamKey,
        base_id: u64,
        base_text: Arc<str>,
        as_of_ms: u64,
        request: Option<StreamRequest>,
        inputs: RunInputs,
        now: Millis,
        world: &dyn StreamWorld,
    ) {
        self.streams.result_landed(
            key, base_id, base_text, as_of_ms, request, inputs, now, world,
        );
    }

    pub(super) fn sync(&mut self, now: Millis, world: &dyn StreamWorld) {
        self.streams.sync(now, world);
    }

    /// The panel's newest run, of `generation`, came to no new result.
    pub(super) fn reload_failed(&mut self, key: &StreamKey, generation: u64, now: Millis) {
        self.streams.reload_failed(key, generation, now);
    }

    pub(super) fn on_wake(&mut self, wake: StreamWake, now: Millis, world: &dyn StreamWorld) {
        match wake {
            StreamWake::Lines { key, gen } => self.streams.lines_waiting(&key, gen, now),
            StreamWake::Spawned {
                key,
                gen,
                at_wall_ms,
            } => self.streams.spawned(&key, gen, at_wall_ms),
            StreamWake::Exited { key, gen } => self.streams.exited(&key, gen),
            StreamWake::Ended { key, gen, end } => {
                if self.running.get(&key).is_some_and(|(held, _)| *held == gen) {
                    self.running.remove(&key);
                }
                self.stopping.remove(&(key.clone(), gen));
                self.streams.ended(&key, gen, end, now, world);
            }
            StreamWake::Mapped { key, batch, run } => {
                self.streams.mapped(&key, batch, *run, now);
            }
        }
    }

    pub(super) fn tick(&mut self, now: Millis, world: &dyn StreamWorld) {
        self.streams.tick(now, world);
    }

    pub(super) fn next_deadline(&self) -> Option<Millis> {
        self.streams.next_deadline()
    }

    /// The result as its stream has it; `base` is its text as the loader returned it. The settings
    /// watcher may have revoked the entry since the last settle, so this asks it again.
    pub(super) fn result(
        &self,
        key: &StreamKey,
        result_id: u64,
        base: &str,
    ) -> Option<StreamResult> {
        let settings = self.parts.settings.current();
        self.streams
            .result_or_base(key, result_id, base, |spec| approves(&settings, spec))
    }

    /// Whether this update may still go: its stream extends the same result, holds its place and
    /// is approved under `settings`.
    pub(super) fn sends(&self, update: &Update, settings: &SettingsSnapshot) -> bool {
        self.streams
            .live(&update.key, update.result_id)
            .is_some_and(|spec| approves(settings, spec))
    }

    /// Does what the streams asked for: starts and cancels processes and spawns lines runs. The
    /// appends and the reloads are the server's.
    pub(super) fn run_effects(&mut self, now: Millis, world: &dyn StreamWorld) -> StreamOutputs {
        let mut outputs = StreamOutputs {
            appends: Vec::new(),
            data: Vec::new(),
            reloads: Vec::new(),
        };
        loop {
            let effects = self.streams.take_effects();
            if effects.is_empty() {
                return outputs;
            }
            for effect in effects {
                match effect {
                    StreamEffect::Start {
                        key,
                        gen,
                        spec,
                        command,
                        inbox,
                    } => {
                        // The entry is checked once more against the settings of this moment,
                        // so a command whose approval went never starts.
                        if !approves(&self.parts.settings.current(), &spec) {
                            self.streams
                                .ended(&key, gen, StreamEnd::Stopped, now, world);
                            continue;
                        }
                        inbox.begin(gen);
                        let sink = InboxSink {
                            key: key.clone(),
                            gen,
                            spec,
                            settings: Arc::clone(&self.parts.settings),
                            inbox,
                            wake: self.wake.clone(),
                            monotonic: Arc::clone(&self.monotonic),
                            wall: Arc::clone(&self.wall),
                        };
                        let handle =
                            self.parts
                                .runner
                                .start(key.space.clone(), command, Arc::new(sink));
                        if let Some((old_gen, old)) =
                            self.running.insert(key.clone(), (gen, handle))
                        {
                            old.cancel();
                            self.stopping.insert((key, old_gen), old);
                        }
                    }
                    StreamEffect::Stop { key, gen } => {
                        if self.running.get(&key).is_some_and(|(held, _)| *held == gen) {
                            if let Some((_, handle)) = self.running.remove(&key) {
                                handle.cancel();
                                self.stopping.insert((key, gen), handle);
                            }
                        }
                    }
                    StreamEffect::Map {
                        key,
                        batch,
                        request,
                        lines_json,
                    } => {
                        let lane = Arc::clone(&self.parts.lane);
                        let wake = self.wake.clone();
                        tokio::spawn(async move {
                            let run = lane.run_lines(request, lines_json).await;
                            let _ = wake.send(StreamWake::Mapped {
                                key,
                                batch,
                                run: Box::new(run),
                            });
                        });
                    }
                    StreamEffect::Append(append) => outputs.appends.push(append),
                    StreamEffect::Update(update) => outputs.data.push(DataOut::Update(update)),
                    StreamEffect::Report(report) => outputs.data.push(DataOut::Report(report)),
                    StreamEffect::Reload { key } => outputs.reloads.push(key),
                }
            }
        }
    }

    /// Kills every process, running or still stopping, and forgets every stream. Each process
    /// group has been sent SIGKILL by the time this returns, so nothing in a stream's group
    /// outlives a daemon that exits next.
    pub(super) fn stop_all(&mut self) {
        self.streams.stop_all();
        drop(self.streams.take_effects());
        for (_, (_, handle)) in std::mem::take(&mut self.running) {
            handle.kill_now();
        }
        for (_, handle) in std::mem::take(&mut self.stopping) {
            handle.kill_now();
        }
    }
}

/// Whether `settings` approve this entry as it was resolved, and still as a stream entry.
fn approves(settings: &SettingsSnapshot, spec: &StreamSpec) -> bool {
    settings.settings.entry(&spec.label).is_some_and(|entry| {
        settings.settings.state(entry) == EntryState::Approved
            && entry.definition_hash == spec.definition_hash
            && entry.mode_or_default() == SourceMode::Stream
    })
}

/// Whether `settings` approve the entry of this label as a stream entry, under any hash.
fn approves_label(settings: &SettingsSnapshot, spec: &StreamSpec) -> bool {
    settings.settings.entry(&spec.label).is_some_and(|entry| {
        settings.settings.state(entry) == EntryState::Approved
            && entry.mode_or_default() == SourceMode::Stream
    })
}

/// The sink a started process reports to. It lives on the runner's reader thread.
struct InboxSink {
    key: StreamKey,
    gen: u64,
    /// The entry the stream's run resolved, and the allowlist to check it against at the spawn.
    spec: StreamSpec,
    settings: Arc<dyn SettingsWatch>,
    inbox: Arc<StreamInbox>,
    wake: mpsc::UnboundedSender<StreamWake>,
    monotonic: Arc<dyn Monotonic>,
    wall: Arc<dyn WallClock>,
}

impl StreamSink for InboxSink {
    fn line(&self, line: StreamLine) {
        let text = match self.inbox.reading() {
            LineReading::Log => line_text(&line.bytes, line.cut),
            LineReading::Data if line.cut => return self.inbox.too_long(self.gen),
            LineReading::Data => String::from_utf8_lossy(&line.bytes).into_owned(),
        };
        // In this order: a line of before a base's `as_of` then also has a `read_ms` of before the
        // base landed, however long this thread pauses in between.
        let read_ms = self.monotonic.now();
        let line = Line {
            at_wall_ms: self.wall.now_unix_ms(),
            read_ms,
            text,
        };
        if self.inbox.push(self.gen, line) {
            let _ = self.wake.send(StreamWake::Lines {
                key: self.key.clone(),
                gen: self.gen,
            });
        }
    }

    /// Still this stream's current process (no stop or newer start since), and its entry still
    /// approved with the hash its run saw, in the newest settings.
    fn admits(&self) -> bool {
        self.inbox.is_current(self.gen) && approves(&self.settings.current(), &self.spec)
    }

    /// Stamps the spawn once, here, so a later step of the wall clock doesn't move it.
    fn spawned(&self) {
        let _ = self.wake.send(StreamWake::Spawned {
            key: self.key.clone(),
            gen: self.gen,
            at_wall_ms: self.wall.now_unix_ms(),
        });
    }

    fn exited(&self) {
        let _ = self.wake.send(StreamWake::Exited {
            key: self.key.clone(),
            gen: self.gen,
        });
    }

    fn ended(&self, end: StreamEnd) {
        let _ = self.wake.send(StreamWake::Ended {
            key: self.key.clone(),
            gen: self.gen,
            end,
        });
    }
}

/// What the streams may ask of the server's state.
struct ServerWorld<'a> {
    layouts: &'a Layouts,
    scheduler: &'a Scheduler,
    settings: SettingsSnapshot,
}

impl StreamWorld for ServerWorld<'_> {
    fn watched(&self, key: &StreamKey) -> bool {
        !self.scheduler.is_dependent(&key.space, key.panel.as_str())
            && !self.layouts.subscribers(&key.space).is_empty()
            && self.layouts.is_placed(&key.space, &key.panel)
    }

    fn last_good(&self, key: &StreamKey) -> Option<u64> {
        self.scheduler.streamable_id(&key.space, key.panel.as_str())
    }

    fn approves(&self, spec: &StreamSpec) -> bool {
        approves(&self.settings, spec)
    }

    fn approves_label(&self, spec: &StreamSpec) -> bool {
        approves_label(&self.settings, spec)
    }
}

/// Whether the panel's current result is this one, and one a stream may extend.
pub(super) fn streams_result(scheduler: &Scheduler, key: &StreamKey, result_id: u64) -> bool {
    scheduler.streamable_id(&key.space, key.panel.as_str()) == Some(result_id)
}

impl Server {
    /// Brings the streams up to date with the layouts, the scheduler's results and the
    /// settings, and does what that asks. True when a panel's `load` was asked for again, so
    /// the scheduler has a run to dispatch.
    ///
    /// Every wake ends in a settle pass that calls this, so a watch or unwatch, a closed
    /// connection, a layout change, a changed trust or a cleared result is seen on the turn it
    /// happens, and the housekeeping tick sees a settings change within its period.
    ///
    /// A refused reload gives its place back, so the streams are checked again until no reload
    /// is refused: each refusal makes its stream wait, so this ends.
    pub(super) fn sync_streams(&mut self) -> bool {
        for state in self.conns.values_mut() {
            state.stream_appends.retain(|key, _| {
                self.scheduler
                    .streamable_id(&key.space, key.panel.as_str())
                    .is_some()
            });
            state
                .data_queue
                .updates
                .retain(|update| streams_result(&self.scheduler, &update.key, update.result_id));
        }
        let mut asked = false;
        loop {
            let Some(host) = self.stream_host.as_mut() else {
                return asked;
            };
            let now = self.clock.now();
            let world = ServerWorld {
                layouts: &self.layouts,
                scheduler: &self.scheduler,
                settings: host.settings(),
            };
            host.sync(now, &world);
            let outputs = host.run_effects(now, &world);
            let (asked_now, refused) = self.deliver_streams(outputs);
            asked |= asked_now;
            if !refused {
                return asked;
            }
        }
    }

    /// A stream thread's report.
    pub(super) fn stream_woke(&mut self, wake: StreamWake) {
        let Some(host) = self.stream_host.as_mut() else {
            return;
        };
        let now = self.clock.now();
        let world = ServerWorld {
            layouts: &self.layouts,
            scheduler: &self.scheduler,
            settings: host.settings(),
        };
        host.on_wake(wake, now, &world);
    }

    /// The stream timer is due.
    pub(super) fn stream_tick(&mut self) {
        self.stream_armed = false;
        let Some(host) = self.stream_host.as_mut() else {
            return;
        };
        let now = self.clock.now();
        let world = ServerWorld {
            layouts: &self.layouts,
            scheduler: &self.scheduler,
            settings: host.settings(),
        };
        host.tick(now, &world);
    }

    /// The panel's newest run, of `generation`, left its last good result as it was: a reload
    /// its stream asked for at that generation or before failed.
    pub(super) fn stream_reload_failed(&mut self, key: &StreamKey, generation: u64) {
        let now = self.clock.now();
        if let Some(host) = self.stream_host.as_mut() {
            host.reload_failed(key, generation, now);
        }
    }

    /// The panel's last good result changed to `base_id` through a finished run.
    pub(super) fn stream_result_landed(
        &mut self,
        key: StreamKey,
        base_id: u64,
        stream: Option<StreamRequest>,
        inputs: RunInputs,
    ) {
        let Some(host) = self.stream_host.as_mut() else {
            return;
        };
        let Ok(good) = self
            .scheduler
            .current_result(&key.space, key.panel.as_str(), base_id)
        else {
            return;
        };
        let (base_text, as_of_ms) = (Arc::clone(&good.text), good.as_of_unix_ms);
        let now = self.clock.now();
        let world = ServerWorld {
            layouts: &self.layouts,
            scheduler: &self.scheduler,
            settings: host.settings(),
        };
        host.result_landed(
            key, base_id, base_text, as_of_ms, stream, inputs, now, &world,
        );
    }

    /// Queues each append and each update for every connection watching its space, and asks the scheduler for
    /// each reload as a refresh does. Gives whether a reload was asked for, and whether one was
    /// refused (its stream told so).
    fn deliver_streams(&mut self, outputs: StreamOutputs) -> (bool, bool) {
        let StreamOutputs {
            appends,
            data,
            reloads,
        } = outputs;
        for out in &data {
            let (key, result_id) = match out {
                DataOut::Update(update) => (&update.key, update.result_id),
                DataOut::Report(report) => (&report.key, report.result_id),
            };
            if !streams_result(&self.scheduler, key, result_id) {
                continue;
            }
            for conn in self.layouts.subscribers(&key.space) {
                if let Some(state) = self.conns.get_mut(&conn).filter(|s| !s.closing) {
                    state.data_queue.push(out);
                }
            }
        }
        if !appends.is_empty() {
            if let Some(host) = &self.stream_host {
                let limits = host.limits();
                for append in &appends {
                    if self
                        .scheduler
                        .streamable_id(&append.key.space, append.key.panel.as_str())
                        != Some(append.result_id)
                    {
                        continue;
                    }
                    for conn in self.layouts.subscribers(&append.key.space) {
                        if let Some(state) = self.conns.get_mut(&conn).filter(|s| !s.closing) {
                            state
                                .stream_appends
                                .entry(append.key.clone())
                                .or_default()
                                .push(append, limits);
                        }
                    }
                }
            }
        }
        let now = self.clock.now();
        let (mut asked, mut refused) = (false, false);
        for key in reloads {
            if self.scheduler.is_dependent(&key.space, key.panel.as_str()) {
                continue;
            }
            let refreshed = self.scheduler.refresh(&key.space, key.panel.as_str(), now);
            let Some(host) = self.stream_host.as_mut() else {
                continue;
            };
            match refreshed {
                Ok(refreshed) => {
                    asked = true;
                    host.streams.reload_asked(&key, refreshed.generation);
                }
                Err(_) => {
                    refused = true;
                    host.streams.reload_refused(&key, now);
                }
            }
        }
        (asked, refused)
    }

    /// Arms the stream timer for the streams' earliest deadline, or for the updates that wait for
    /// their connection's rate.
    pub(super) fn arm_streams(&mut self) {
        use tokio::time::Instant;
        let now = self.clock.now();
        let updates = self
            .conns
            .values()
            .filter(|state| !state.closing)
            .filter_map(|state| state.data_queue.next(now));
        let streams = self
            .stream_host
            .as_ref()
            .and_then(StreamHost::next_deadline);
        match updates.chain(streams).min() {
            Some(at) => {
                let deadline = Instant::from_std(self.clock.instant_at(at));
                self.stream_timer.as_mut().reset(deadline);
                self.stream_armed = true;
            }
            None => self.stream_armed = false,
        }
    }

    /// Fills in the stream of each of `space`'s plugin panel statuses that has one: where it
    /// stands now, read from the streams without changing them.
    pub(super) fn add_stream_status(&self, space: &SpaceId, statuses: &mut [PluginPanelStatus]) {
        let Some(host) = self.stream_host.as_ref() else {
            return;
        };
        let now = self.clock.now();
        let world = ServerWorld {
            layouts: &self.layouts,
            scheduler: &self.scheduler,
            settings: host.settings(),
        };
        for status in statuses {
            if self.scheduler.is_dependent(space, &status.panel) {
                continue;
            }
            let Some(run) = status.run.as_mut() else {
                continue;
            };
            let Ok(panel) = PanelId::new(status.panel.as_str()) else {
                continue;
            };
            let key = StreamKey {
                space: space.clone(),
                panel,
            };
            run.stream = host.streams.status(&key, now, &world);
        }
    }

    /// Cancels every stream's process: the server is stopping.
    pub(super) fn stop_streams(&mut self) {
        if let Some(host) = self.stream_host.as_mut() {
            host.stop_all();
        }
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::core::{Change, Descriptor, DescriptorSpec};
    use crate::ports::StreamMode;
    use crate::testing::{
        approve_all, FakeMonotonic, FakeStreamRunner, FakeWallClock, FixedSettings,
        ScriptedLinesEngine,
    };

    const ENTRY: &str = r#"{"version":1,"cli":[{"label":"top","program":"/top","mode":"stream"}]}"#;

    struct Watched(SettingsSnapshot);

    impl StreamWorld for Watched {
        fn watched(&self, _: &StreamKey) -> bool {
            true
        }
        fn last_good(&self, _: &StreamKey) -> Option<u64> {
            Some(1)
        }
        fn approves(&self, spec: &StreamSpec) -> bool {
            approves(&self.0, spec)
        }
        fn approves_label(&self, spec: &StreamSpec) -> bool {
            approves_label(&self.0, spec)
        }
    }

    /// The settings watcher can revoke the entry after the loop last looked and before a flush: an
    /// update that two clients wait for then goes to neither, and a pull gets the base.
    #[tokio::test]
    async fn an_entry_revoked_right_before_the_flush_sends_nothing() {
        let settings = Arc::new(FixedSettings::loaded(&approve_all(ENTRY)));
        let runner = Arc::new(FakeStreamRunner::new());
        let lane = ScriptedLinesEngine::new();
        lane.echo();
        let (wake, mut woken) = mpsc::unbounded_channel();
        let mut host = StreamHost::new(
            StreamParts {
                runner: runner.clone(),
                lane: Arc::new(lane),
                settings: settings.clone(),
                limits: StreamLimits::production(),
            },
            wake,
            Arc::new(FakeMonotonic::new(0)),
            Arc::new(FakeWallClock::new(1_700_000_000_000)),
        );
        let world = Watched(settings.current());
        let entry = world.0.settings.entry("top").unwrap();
        let key = StreamKey {
            space: SpaceId("/work/a".to_owned()),
            panel: PanelId::new("disk").unwrap(),
        };
        let spec = StreamSpec {
            label: "top".to_owned(),
            definition_hash: entry.definition_hash.clone(),
            program: entry.program.clone(),
            args: Vec::new(),
            env: BTreeMap::new(),
        };
        let descriptor = Descriptor::check(&DescriptorSpec {
            record_type: "combine/series@1",
            paging: None,
            columns: None,
            x_axis: Some("category"),
            y_axis: None,
            plugin: None,
        });
        host.result_landed(
            key.clone(),
            1,
            Arc::from("[]"),
            0,
            Some(StreamRequest {
                spec,
                on_lines: true,
                mode: StreamMode::Replace,
                window_secs: None,
            }),
            RunInputs {
                source: Arc::from(""),
                params: Arc::from("{}"),
                descriptor: descriptor.unwrap(),
            },
            Millis(0),
            &world,
        );
        host.run_effects(Millis(0), &world);
        let bytes = br#"[{"series":"disk","x":"a","y":1}]"#.to_vec();
        runner.feed(0, StreamLine { bytes, cut: false });
        host.on_wake(woken.recv().await.unwrap(), Millis(0), &world);
        host.tick(Millis(60_000), &world);
        host.run_effects(Millis(60_000), &world);
        host.on_wake(woken.recv().await.unwrap(), Millis(60_000), &world);
        let made = host.run_effects(Millis(60_000), &world).data;
        let mut clients = [DataQueue::default(), DataQueue::default()];
        for queue in &mut clients {
            made.iter().for_each(|out| queue.push(out));
            assert!(queue.due(Millis(60_000)));
        }
        assert_eq!(host.result(&key, 1, "[]").unwrap().appended, 1);

        settings.set_text(ENTRY).unwrap();
        for queue in &mut clients {
            let now = host.settings();
            let sent = queue.take_updates(Millis(60_000), 1, |update| host.sends(update, &now));
            assert!(sent.is_empty(), "{sent:?}");
            assert!(!queue.due(Millis(120_000)), "it is thrown away");
        }
        let pulled = host.result(&key, 1, "[]").unwrap();
        assert_eq!((pulled.appended, pulled.text.as_str()), (0, "[]"));
        assert!(!pulled.stream.unwrap().live);
    }

    fn update(panel: &str, bytes: usize) -> DataOut {
        let of = |pad: usize| Update {
            key: StreamKey {
                space: SpaceId("/work/a".to_owned()),
                panel: PanelId::new(panel).unwrap(),
            },
            result_id: 1,
            change: Change::Replace {
                seq: 1,
                records: vec![Arc::from("{}".to_owned() + &" ".repeat(pad))],
            },
            updated_ms: 1,
            lines_dropped: 0,
        };
        DataOut::Update(Arc::new(of(bytes - of(0).frame_bytes().unwrap())))
    }

    #[test]
    fn updates_go_at_most_at_their_rate_and_a_stop_throws_them_away() {
        let mut queue = DataQueue::default();
        let rate = 524_288;
        queue.push(&update("a", 65_536));
        queue.push(&update("b", 65_536));
        assert!(queue.due(Millis(1_000)));
        assert_eq!(queue.take_updates(Millis(1_000), rate, |_| true).len(), 1);
        // 64 KiB are an eighth of a second.
        assert!(!queue.due(Millis(1_124)));
        assert!(queue.take_updates(Millis(1_124), rate, |_| true).is_empty());
        assert_eq!(queue.next(Millis(1_124)), Some(Millis(1_125)));
        assert_eq!(queue.next(Millis(1_125)), None, "due: no timer for it");
        assert!(queue.due(Millis(1_125)));

        let DataOut::Update(waiting) = update("b", 65_536) else {
            unreachable!()
        };
        queue.push(&DataOut::Report(StreamReport {
            key: waiting.key.clone(),
            result_id: 1,
            live: false,
            lines_dropped: 0,
            points_skipped: 0,
        }));
        assert_eq!(queue.take_reports().count(), 1);
        assert!(!queue.due(Millis(2_000)), "nothing waits after a stop");
    }

    /// With results, updates and pages all waiting, none goes twice before the others went once;
    /// one that has nothing costs the others no slot.
    #[test]
    fn over_a_hundred_slots_every_kind_that_waits_has_its_turn() {
        let kinds = [SlotTurn::Results, SlotTurn::Updates, SlotTurn::Rest];
        for waiting in [&kinds[..], &kinds[..2], &kinds[1..], &kinds[1..2]] {
            let mut turn = SlotTurn::default();
            let slots: Vec<SlotTurn> = (0..100)
                .map(|slot| {
                    let filled = fill_slot(&mut turn, |kind| {
                        Vec::from_iter(waiting.contains(&kind).then_some(slot))
                    });
                    let (kind, parts) = filled.expect("something waits");
                    assert_eq!(parts, [slot]);
                    kind
                })
                .collect();
            let expected: Vec<SlotTurn> = waiting.iter().copied().cycle().take(100).collect();
            assert_eq!(slots, expected);
        }
        let mut turn = SlotTurn::Updates;
        assert!(fill_slot(&mut turn, |_| Vec::<()>::new()).is_none());
        assert_eq!(turn, SlotTurn::Updates);
    }
}

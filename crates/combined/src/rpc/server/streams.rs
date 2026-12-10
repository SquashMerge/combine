//! Streaming loaders in the server loop (SPEC.md, Streaming loaders). `core::Streams` decides
//! which stream runs, when its lines become records and what clients are told; this file does
//! what it asks: starts and cancels the processes, runs the lines runs on the stream lane,
//! hands the appends to each watching connection's queue and re-runs a panel's `load`.

use std::collections::BTreeMap;
use std::sync::Arc;

use tokio::sync::mpsc;

use super::Server;
use crate::core::{
    line_text, Append, Layouts, Line, PluginPanelStatus, RunInputs, Scheduler, StreamEffect,
    StreamInbox, StreamKey, StreamLimits, StreamResult, StreamWorld, Streams,
};
use crate::model::{EntryState, Millis, PanelId, SourceMode, SpaceId};
use crate::ports::{
    LoaderEngine, LoaderEngineError, LoaderRun, Monotonic, RunningCommand, SettingsSnapshot,
    SettingsWatch, StreamEnd, StreamLine, StreamRequest, StreamRunner, StreamSink, StreamSpec,
    WallClock,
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
    pub reloads: Vec<StreamKey>,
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
        request: Option<StreamRequest>,
        inputs: RunInputs,
        now: Millis,
        world: &dyn StreamWorld,
    ) {
        self.streams
            .result_landed(key, base_id, base_text, request, inputs, now, world);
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

    pub(super) fn result(&self, key: &StreamKey, result_id: u64) -> Option<StreamResult> {
        self.streams.result(key, result_id)
    }

    /// Does what the streams asked for: starts and cancels processes and spawns lines runs. The
    /// appends and the reloads are the server's.
    pub(super) fn run_effects(&mut self, now: Millis, world: &dyn StreamWorld) -> StreamOutputs {
        let mut outputs = StreamOutputs {
            appends: Vec::new(),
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
        let line = Line {
            at_wall_ms: self.wall.now_unix_ms(),
            read_ms: self.monotonic.now(),
            text: line_text(&line.bytes, line.cut),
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
        let base_text = Arc::clone(&good.text);
        let now = self.clock.now();
        let world = ServerWorld {
            layouts: &self.layouts,
            scheduler: &self.scheduler,
            settings: host.settings(),
        };
        host.result_landed(key, base_id, base_text, stream, inputs, now, &world);
    }

    /// Queues each append for every connection watching its space, and asks the scheduler for
    /// each reload as a refresh does. Gives whether a reload was asked for, and whether one was
    /// refused (its stream told so).
    fn deliver_streams(&mut self, outputs: StreamOutputs) -> (bool, bool) {
        let StreamOutputs { appends, reloads } = outputs;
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

    /// Arms the stream timer for the streams' earliest deadline.
    pub(super) fn arm_streams(&mut self) {
        use tokio::time::Instant;
        match self
            .stream_host
            .as_ref()
            .and_then(StreamHost::next_deadline)
        {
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

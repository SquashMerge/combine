//! The loader adapter's [`LoaderEngine`]: loaders run on a pool of worker threads, each with a
//! QuickJS runtime of its own, apart from the diagram check's. The `combined-loader` thread
//! hands each run to a free worker, watches every worker's deadline, and replaces a worker
//! stuck past its deadline. Names no JS engine.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::oneshot;

use super::diagram_check::{ENGINE_STACK_BYTES, TIME_LIMIT};
use super::loader_isolate::{
    self, McpHostSources, StartHook, WorkerOutput, WorkerRequest, WorkerRun,
};
use crate::model::{cut_json, SpaceId, TIME_LIMIT_MAX_SECS};
use crate::ports::{
    is_long_run, CliSources, LoaderEngine, LoaderEngineError, LoaderEvents, LoaderFailure,
    LoaderOutput, LoaderRequest, LoaderRun, McpAccess, McpFailure, McpSources, NoCliSources,
    RunErrorCode, RunFence, ScheduledLoaderRequest, ScheduledLoaderRun, ScheduledViewOutcome,
    SourceCatalog, Trace, WallClock, ENGINE_CONCURRENCY, LINES_PLACES, LINES_TIME_LIMIT_MS,
    LINES_WORKERS, LOADER_MESSAGE_MAX_BYTES, LOADER_WORKERS,
};

/// How many `run_loader` runs may wait while every worker is busy.
pub const LOADER_QUEUE: usize = 4;

/// Each loader runtime's heap cap, sized from `sh tools/loader-bench` (SPEC.md, Loaders, The
/// heap cap); the heap, not the process; a cap, not a reservation.
pub const LOADER_MEMORY_LIMIT: usize = 16 * 1024 * 1024;

/// How long past its time limit the engine waits for a run before giving it up as stuck in
/// native code that the deadline can't interrupt.
pub const LOADER_GRACE: Duration = Duration::from_secs(1);

/// How many given-up workers may still be running beside a full pool. Each one past that
/// leaves a place in the pool empty until one ends, so at most
/// `LOADER_WORKERS + ABANDONED_WORKERS_MAX` worker threads, and runtimes, exist at once, and
/// the one for long runs beside them.
pub const ABANDONED_WORKERS_MAX: usize = 4;

/// How many long runs ([`is_long_run`]) may be admitted: one, on a worker of its own.
const LONG_PLACES: usize = 1;

/// What a long run gets past its panel type's limit, so that a source's late answer still
/// becomes a result.
const LONG_RUN_MARGIN: Duration = Duration::from_secs(2);

const _: () = assert!(LOADER_WORKERS >= 3 && LOADER_WORKERS <= 4);
const _: () = assert!(LOADER_WORKERS + ABANDONED_WORKERS_MAX <= 8);
const _: () = assert!(
    (LOADER_WORKERS + ABANDONED_WORKERS_MAX + LONG_PLACES) * LOADER_MEMORY_LIMIT
        <= 256 * 1024 * 1024
);

/// How many given-up workers a stream lane tolerates beside its full pool.
const LINES_ABANDONED_MAX: usize = 2;

/// Why a run is refused when every worker is given up and still stuck.
fn stuck(shape: &EngineShape) -> String {
    format!(
        "{} loader runs are stuck in native code the time limit can't stop; runs resume when one ends",
        shape.workers + shape.abandoned_max
    )
}

/// The caps a [`QuickJsLoaderEngine`] enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoaderLimits {
    /// How long one run may take before it is stopped, unless it is a long one.
    pub time_limit: Duration,
    /// The most a long run may take, whatever its request says.
    pub long_time_limit: Duration,
    /// Each worker runtime's heap cap. It is the heap, not the process.
    pub memory_limit: usize,
    /// How many `run_loader` runs may wait while every worker is busy.
    pub queue: usize,
    /// How long past `time_limit` the engine waits before it gives a run up as stuck.
    pub grace: Duration,
}

impl Default for LoaderLimits {
    fn default() -> Self {
        LoaderLimits {
            time_limit: TIME_LIMIT,
            long_time_limit: Duration::from_secs(TIME_LIMIT_MAX_SECS.into()) + LONG_RUN_MARGIN,
            memory_limit: LOADER_MEMORY_LIMIT,
            queue: LOADER_QUEUE,
            grace: LOADER_GRACE,
        }
    }
}

impl LoaderLimits {
    /// The caps of a run: an `onLines` run gets at most the stream lane's time limit, in the
    /// stream lane or on the loader pool for `run_loader`, and the same heap cap. A long `load`
    /// run gets what its request asks for and [`LONG_RUN_MARGIN`].
    pub(super) fn for_run(self, lines: bool, time_limit_secs: u32) -> LoaderLimits {
        if lines {
            LoaderLimits {
                time_limit: self
                    .time_limit
                    .min(Duration::from_millis(LINES_TIME_LIMIT_MS)),
                ..self
            }
        } else if is_long_run(time_limit_secs) {
            LoaderLimits {
                time_limit: (Duration::from_secs(time_limit_secs.into()) + LONG_RUN_MARGIN)
                    .min(self.long_time_limit),
                ..self
            }
        } else {
            self
        }
    }
}

/// How big an engine is: its workers, the places each class of run may take, and its caps.
/// [`EngineShape::loaders`] is the loader pool; [`EngineShape::stream_lane`] is the lane that
/// runs only `onLines` mappings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EngineShape {
    /// How many runs go at once, each on a worker with a runtime of its own.
    pub workers: usize,
    /// How many scheduled runs may be admitted, running or waiting.
    pub scheduled_places: usize,
    /// How many `run_loader` runs may be admitted, running or waiting.
    pub run_places: usize,
    /// How many `run_lines` mappings may be admitted, running or waiting.
    pub lines_places: usize,
    /// How many long runs may be admitted: at most one, on a worker beside `workers`.
    pub long_places: usize,
    /// How many given-up workers may still be running beside a full pool.
    pub abandoned_max: usize,
    /// The caps each worker runs under.
    pub limits: LoaderLimits,
}

impl EngineShape {
    /// The loader pool, with the default limits.
    pub fn loaders() -> EngineShape {
        EngineShape::loaders_with(LoaderLimits::default())
    }

    /// The loader pool under `limits`: its queue sets the places `run_loader` has beyond the
    /// workers.
    pub fn loaders_with(limits: LoaderLimits) -> EngineShape {
        EngineShape {
            workers: LOADER_WORKERS,
            scheduled_places: ENGINE_CONCURRENCY,
            run_places: LOADER_WORKERS + limits.queue,
            lines_places: 0,
            long_places: LONG_PLACES,
            abandoned_max: ABANDONED_WORKERS_MAX,
            limits,
        }
    }

    /// The stream lane: it runs `onLines` mappings only, under a tighter time limit.
    pub fn stream_lane() -> EngineShape {
        EngineShape {
            workers: LINES_WORKERS,
            scheduled_places: 0,
            run_places: 0,
            lines_places: LINES_PLACES,
            long_places: 0,
            abandoned_max: LINES_ABANDONED_MAX,
            limits: LoaderLimits {
                time_limit: Duration::from_millis(LINES_TIME_LIMIT_MS),
                queue: 0,
                ..LoaderLimits::default()
            },
        }
    }

    fn is_lane(&self) -> bool {
        self.lines_places > 0
    }
}

/// Whose places a run takes: `run_loader`'s, the scheduler's, a stream lane's, or the one for a
/// long run, which `run_loader` and the scheduler share.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    RunLoader,
    Scheduled,
    Lines,
    Long,
}

/// A place in its class's admission count, given back when it is dropped.
pub(super) struct Ticket(Arc<AtomicUsize>);

impl Drop for Ticket {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

/// One run, as the engine thread receives it.
pub(super) struct Job {
    pub(super) request: ScheduledLoaderRequest,
    /// The space the run's CLI sources run in.
    pub(super) space: Option<SpaceId>,
    pub(super) reply: oneshot::Sender<Result<ScheduledLoaderRun, LoaderEngineError>>,
    pub(super) ticket: Ticket,
    /// A scheduled run's fence: once cancelled, the run is answered `Cancelled` instead of
    /// being started.
    pub(super) fence: Option<RunFence>,
    /// The JSON text of the lines an `onLines` run maps; `None` for a `load` run.
    pub(super) lines: Option<String>,
}

impl Job {
    fn long(&self) -> bool {
        self.lines.is_none() && is_long_run(self.request.loader.time_limit_secs)
    }

    fn withdrawn(&self) -> bool {
        self.fence.as_ref().is_some_and(RunFence::is_cancelled)
    }
}

/// What the `combined-loader` thread waits on: a run to serve, a worker's answer, a worker's end,
/// or the engine's drop.
enum Event {
    Job(Job),
    Done { worker: u64, output: WorkerOutput },
    Ended { worker: u64 },
    Stop,
}

/// Loaders in QuickJS on a pool of up to [`LOADER_WORKERS`] worker threads, each with a runtime
/// of its own, and [`LoaderLimits::queue`] `run_loader` runs waiting, shared by every caller of
/// this engine. Scheduled runs have [`ENGINE_CONCURRENCY`] places of their own beside them,
/// one per worker, and every run goes through one FIFO to whichever worker is free, so a run
/// waits behind at most the runs admitted before it, of either kind. A long run
/// ([`is_long_run`]) goes past the FIFO to a worker of its own, one at a time.
pub struct QuickJsLoaderEngine {
    shape: EngineShape,
    events: mpsc::Sender<Event>,
    admitted: Arc<AtomicUsize>,
    scheduled: Arc<AtomicUsize>,
    lines: Arc<AtomicUsize>,
    long: Arc<AtomicUsize>,
    refused: Option<String>,
    sources: Arc<dyn CliSources>,
}

impl Drop for QuickJsLoaderEngine {
    fn drop(&mut self) {
        let _ = self.events.send(Event::Stop);
    }
}

fn stopped() -> LoaderEngineError {
    LoaderEngineError::Unavailable("the loader thread has stopped".to_owned())
}

impl QuickJsLoaderEngine {
    /// Spawns the `combined-loader` thread, which starts workers as runs need them and serves
    /// runs in order. Returns at once. Zero limits, or a thread that won't start, leave
    /// an engine that answers every run with `Unavailable`.
    pub fn start(limits: LoaderLimits, wall: Arc<dyn WallClock>) -> QuickJsLoaderEngine {
        QuickJsLoaderEngine::start_with_sources(limits, wall, Arc::new(NoCliSources))
    }

    /// [`QuickJsLoaderEngine::start`] for an engine whose loaders may call `sources`.
    pub fn start_with_sources(
        limits: LoaderLimits,
        wall: Arc<dyn WallClock>,
        sources: Arc<dyn CliSources>,
    ) -> QuickJsLoaderEngine {
        QuickJsLoaderEngine::start_with_shape(EngineShape::loaders_with(limits), wall, sources)
    }

    /// An engine of `shape`: [`EngineShape::stream_lane`] for the `onLines` lane.
    pub fn start_with_shape(
        shape: EngineShape,
        wall: Arc<dyn WallClock>,
        sources: Arc<dyn CliSources>,
    ) -> QuickJsLoaderEngine {
        QuickJsLoaderEngine::start_shaped(shape, wall, sources, None, None)
    }

    /// Starts an engine with an MCP broker. Async broker calls run on `runtime` from the
    /// synchronous isolate workers; the declaration on each request still controls access.
    pub fn start_with_mcp(
        shape: EngineShape,
        wall: Arc<dyn WallClock>,
        sources: Arc<dyn CliSources>,
        mcp: Arc<dyn McpSources>,
        runtime: tokio::runtime::Handle,
    ) -> QuickJsLoaderEngine {
        Self::start_shaped(
            shape,
            wall,
            sources,
            Some(McpHostSources { mcp, runtime }),
            None,
        )
    }

    /// [`QuickJsLoaderEngine::start_with_sources`] whose workers call `hook` between receiving
    /// a run and deciding to start it.
    #[cfg(test)]
    fn start_hooked(
        limits: LoaderLimits,
        wall: Arc<dyn WallClock>,
        sources: Arc<dyn CliSources>,
        hook: Option<StartHook>,
    ) -> QuickJsLoaderEngine {
        QuickJsLoaderEngine::start_shaped(
            EngineShape::loaders_with(limits),
            wall,
            sources,
            None,
            hook,
        )
    }

    /// [`QuickJsLoaderEngine::start_with_shape`] whose workers call `hook` between receiving
    /// a run and deciding to start it.
    fn start_shaped(
        shape: EngineShape,
        wall: Arc<dyn WallClock>,
        sources: Arc<dyn CliSources>,
        mcp: Option<McpHostSources>,
        hook: Option<StartHook>,
    ) -> QuickJsLoaderEngine {
        let (events, inbox) = mpsc::channel();
        let served = Arc::clone(&sources);
        let workers_events = events.clone();
        let limits = shape.limits;
        let refused =
            if limits.time_limit.is_zero() || limits.memory_limit == 0 || shape.workers == 0 {
                Some("the loader engine's limits must be non-zero".to_owned())
            } else {
                let name = if shape.is_lane() {
                    "combined-lines"
                } else {
                    "combined-loader"
                };
                std::thread::Builder::new()
                    .name(name.into())
                    .spawn(move || {
                        supervise(shape, &served, mcp, &workers_events, &inbox, &wall, hook);
                    })
                    .err()
                    .map(|error| format!("cannot start the loader thread: {error}"))
            };
        QuickJsLoaderEngine {
            shape,
            events,
            admitted: Arc::new(AtomicUsize::new(0)),
            scheduled: Arc::new(AtomicUsize::new(0)),
            lines: Arc::new(AtomicUsize::new(0)),
            long: Arc::new(AtomicUsize::new(0)),
            refused,
            sources,
        }
    }

    /// Why the engine can't run loaders, when it can't.
    pub fn refused(&self) -> Option<&str> {
        self.refused.as_deref()
    }

    /// An engine with no thread: its jobs wait in the returned receiver.
    #[cfg(test)]
    fn unserved(limits: LoaderLimits) -> (QuickJsLoaderEngine, mpsc::Receiver<Event>) {
        let (events, inbox) = mpsc::channel();
        let engine = QuickJsLoaderEngine {
            shape: EngineShape::loaders_with(limits),
            events,
            admitted: Arc::new(AtomicUsize::new(0)),
            scheduled: Arc::new(AtomicUsize::new(0)),
            lines: Arc::new(AtomicUsize::new(0)),
            long: Arc::new(AtomicUsize::new(0)),
            refused: None,
            sources: Arc::new(NoCliSources),
        };
        (engine, inbox)
    }

    fn admit(&self, class: Admission) -> Result<Ticket, LoaderEngineError> {
        let busy = |places: usize| LoaderEngineError::Busy {
            queued: places.saturating_sub(self.shape.workers),
        };
        let (count, places, busy) = match class {
            Admission::RunLoader => (
                &self.admitted,
                self.shape.run_places,
                busy(self.shape.run_places),
            ),
            Admission::Scheduled => (
                &self.scheduled,
                self.shape.scheduled_places,
                LoaderEngineError::Busy { queued: 0 },
            ),
            Admission::Lines => (
                &self.lines,
                self.shape.lines_places,
                busy(self.shape.lines_places),
            ),
            Admission::Long => (
                &self.long,
                self.shape.long_places,
                LoaderEngineError::LongBusy,
            ),
        };
        let before = count.fetch_add(1, Ordering::SeqCst);
        let ticket = Ticket(Arc::clone(count));
        if before >= places {
            drop(ticket);
            return Err(busy);
        }
        Ok(ticket)
    }

    async fn submit(
        &self,
        class: Admission,
        space: Option<SpaceId>,
        request: ScheduledLoaderRequest,
        fence: Option<RunFence>,
        lines: Option<String>,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        if let Some(reason) = &self.refused {
            return Err(LoaderEngineError::Unavailable(reason.clone()));
        }
        let class = if lines.is_none() && is_long_run(request.loader.time_limit_secs) {
            Admission::Long
        } else {
            class
        };
        let ticket = self.admit(class)?;
        let (reply, answer) = oneshot::channel();
        self.events
            .send(Event::Job(Job {
                request,
                space,
                reply,
                ticket,
                fence,
                lines,
            }))
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }
}

#[async_trait]
impl LoaderEngine for QuickJsLoaderEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.submit(Admission::RunLoader, None, request.into(), None, None)
            .await
            .map(ScheduledLoaderRun::into_run)
    }

    async fn run_in(
        &self,
        space: SpaceId,
        mut request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        request.mcp_access = McpAccess::Denied;
        self.submit(
            Admission::RunLoader,
            Some(space),
            request.into(),
            None,
            None,
        )
        .await
        .map(ScheduledLoaderRun::into_run)
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        self.submit(
            Admission::Scheduled,
            Some(space),
            request,
            Some(fence),
            None,
        )
        .await
    }

    /// Maps `lines` through the loader's `onLines` export. The run is never allowed a CLI or
    /// MCP source, a stream, an event or selection context, whatever `request` says.
    async fn run_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        let request = LoaderRequest {
            checkout: None,
            page: None,
            selection: None,
            allowed_cli: Some(Vec::new()),
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            ..request
        };
        self.submit(Admission::Lines, None, request.into(), None, Some(lines))
            .await
            .map(ScheduledLoaderRun::into_run)
    }

    /// Maps `lines` through the loader's `onLines` export for `run_loader`: on `run_loader`'s
    /// places and the loader pool, never the stream lane's, under the lane's time limit. The
    /// run is never allowed a CLI or MCP source, a stream, an event or selection context.
    async fn run_loader_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        let request = LoaderRequest {
            checkout: None,
            page: None,
            selection: None,
            allowed_cli: Some(Vec::new()),
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            ..request
        };
        self.submit(
            Admission::RunLoader,
            None,
            request.into(),
            None,
            Some(lines),
        )
        .await
        .map(ScheduledLoaderRun::into_run)
    }

    fn list_sources(&self) -> SourceCatalog {
        self.sources.list_sources()
    }
}

/// A worker thread and its runtime, serving one run at a time.
struct Worker {
    id: u64,
    requests: mpsc::Sender<WorkerRequest>,
    /// Set when the worker's thread ends, however it ends.
    ended: Arc<AtomicBool>,
}

/// Marks its worker ended and tells the supervisor when dropped, so on unwinding too.
struct EndMark {
    ended: Arc<AtomicBool>,
    worker: u64,
    events: mpsc::Sender<Event>,
}

impl Drop for EndMark {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::SeqCst);
        let _ = self.events.send(Event::Ended {
            worker: self.worker,
        });
    }
}

/// A worker serving a run, and the run's caller.
struct Running {
    worker: Worker,
    /// The caps the run went under, for the summary of a run given up on.
    limits: LoaderLimits,
    /// When the run is given up, or `None` if that instant can't be represented.
    due: Option<Instant>,
    reply: oneshot::Sender<Result<ScheduledLoaderRun, LoaderEngineError>>,
    ticket: Ticket,
}

/// Answers a run: a job's ticket is dropped before its reply is sent, so a caller that hears
/// back finds its place free.
fn answer(
    reply: oneshot::Sender<Result<ScheduledLoaderRun, LoaderEngineError>>,
    ticket: Ticket,
    output: WorkerOutput,
    wall: &dyn WallClock,
) {
    drop(ticket);
    send(reply, output, wall);
}

/// [`answer`] for a run whose place isn't free yet.
fn send(
    reply: oneshot::Sender<Result<ScheduledLoaderRun, LoaderEngineError>>,
    output: WorkerOutput,
    wall: &dyn WallClock,
) {
    let run = output.map(|run| {
        let (finished_ms, view) = run
            .scheduled
            .unwrap_or_else(|| (wall.now_unix_ms(), ScheduledViewOutcome::Unchecked));
        ScheduledLoaderRun::new(
            LoaderRun {
                output: run.output,
                trace: run.trace,
                finished_ms,
                stream: run.stream,
            },
            view,
        )
    });
    let _ = reply.send(run);
}

/// The `combined-loader` thread's state.
struct Supervisor<'a> {
    shape: EngineShape,
    limits: LoaderLimits,
    sources: &'a Arc<dyn CliSources>,
    mcp: Option<McpHostSources>,
    events: &'a mpsc::Sender<Event>,
    wall: &'a Arc<dyn WallClock>,
    /// The one FIFO, for `run_loader` and scheduled runs alike.
    waiting: VecDeque<Job>,
    idle: Vec<Worker>,
    running: Vec<Running>,
    given_up: Vec<Arc<AtomicBool>>,
    /// The worker for long runs while it has none. It is apart from the lists above, so a long
    /// run never takes a place or a replacement from the others.
    long_idle: Option<Worker>,
    long_running: Option<Running>,
    /// The place of a long run given up on, by its worker: kept until the worker's thread ends,
    /// so no second worker for long runs starts beside it.
    long_given_up: Option<(u64, Ticket)>,
    next_id: u64,
    hook: Option<StartHook>,
}

impl Supervisor<'_> {
    fn spawn_worker(&self, id: u64, name: String) -> Result<Worker, String> {
        let (requests, inbox) = mpsc::channel();
        let ended = Arc::new(AtomicBool::new(false));
        let marker = EndMark {
            ended: Arc::clone(&ended),
            worker: id,
            events: self.events.clone(),
        };
        let answers = self.events.clone();
        let limits = self.limits;
        let sources = Arc::clone(self.sources);
        let mcp = self.mcp.clone();
        let wall = Arc::clone(self.wall);
        let hook = self.hook.clone();
        std::thread::Builder::new()
            .name(name)
            .stack_size(ENGINE_STACK_BYTES)
            .spawn(move || {
                let _marker = marker;
                loader_isolate::work(
                    limits,
                    &sources,
                    mcp,
                    wall.as_ref(),
                    &inbox,
                    hook.as_ref(),
                    |output| answers.send(Event::Done { worker: id, output }).is_ok(),
                );
            })
            .map_err(|error| format!("cannot start a loader worker: {error}"))?;
        Ok(Worker {
            id,
            requests,
            ended,
        })
    }

    /// Handles one event. False means the engine was dropped.
    fn handle(&mut self, event: Event) -> bool {
        match event {
            Event::Job(job) if job.long() => self.start_long(job),
            Event::Job(job) => self.waiting.push_back(job),
            Event::Done { worker, output } => {
                if let Some(run) = self.long_running.take_if(|run| run.worker.id == worker) {
                    self.long_idle = Some(run.worker);
                    answer(run.reply, run.ticket, output, self.wall.as_ref());
                    return true;
                }
                // A late answer from a given-up worker finds no running entry and is dropped.
                if let Some(at) = self.running.iter().position(|run| run.worker.id == worker) {
                    let Running {
                        worker,
                        reply,
                        ticket,
                        ..
                    } = self.running.swap_remove(at);
                    self.idle.push(worker);
                    answer(reply, ticket, output, self.wall.as_ref());
                }
            }
            Event::Ended { worker } => {
                self.long_given_up.take_if(|(id, _)| *id == worker);
                self.long_idle.take_if(|idle| idle.id == worker);
                if let Some(run) = self.long_running.take_if(|run| run.worker.id == worker) {
                    answer(run.reply, run.ticket, Err(stopped()), self.wall.as_ref());
                }
                self.idle.retain(|idle| idle.id != worker);
                if let Some(at) = self.running.iter().position(|run| run.worker.id == worker) {
                    let run = self.running.swap_remove(at);
                    answer(run.reply, run.ticket, Err(stopped()), self.wall.as_ref());
                }
            }
            Event::Stop => return false,
        }
        true
    }

    /// Gives up every worker past its deadline: it ends when its stuck call returns, and its
    /// runtime is never used again.
    fn give_up_overdue(&mut self) {
        let now = Instant::now();
        let mut at = 0;
        while at < self.running.len() {
            if self.running[at].due.is_some_and(|due| due <= now) {
                let Running {
                    worker,
                    limits,
                    reply,
                    ticket,
                    ..
                } = self.running.swap_remove(at);
                self.given_up.push(Arc::clone(&worker.ended));
                drop(worker);
                answer(reply, ticket, Ok(abandoned(&limits)), self.wall.as_ref());
            } else {
                at += 1;
            }
        }
        if let Some(run) = self
            .long_running
            .take_if(|run| run.due.is_some_and(|due| due <= now))
        {
            // Its place stays taken: only the worker's end gives it back.
            self.long_given_up = Some((run.worker.id, run.ticket));
            send(run.reply, Ok(abandoned(&run.limits)), self.wall.as_ref());
        }
    }

    /// Starts a long run on the worker for them. Admission lets one in at a time, and its place
    /// comes back only once that worker is free or has ended, so nothing waits here.
    fn start_long(&mut self, job: Job) {
        let worker = match self.long_idle.take() {
            Some(worker) => worker,
            None => {
                let id = self.next_id;
                self.next_id += 1;
                match self.spawn_worker(id, "combined-loader-long".to_owned()) {
                    Ok(worker) => worker,
                    Err(reason) => {
                        let error = LoaderEngineError::Unavailable(reason);
                        answer(job.reply, job.ticket, Err(error), self.wall.as_ref());
                        return;
                    }
                }
            }
        };
        self.long_running = self.hand_over(worker, job);
    }

    /// Hands `job` to `worker`; `None`, with the job answered, if the worker has ended.
    fn hand_over(&self, worker: Worker, job: Job) -> Option<Running> {
        let Job {
            request,
            space,
            reply,
            ticket,
            fence,
            lines,
        } = job;
        let limits = self
            .limits
            .for_run(lines.is_some(), request.loader.time_limit_secs);
        if worker
            .requests
            .send(WorkerRequest {
                request,
                space,
                fence,
                lines,
            })
            .is_err()
        {
            answer(reply, ticket, Err(stopped()), self.wall.as_ref());
            return None;
        }
        let wait = limits.time_limit.saturating_add(limits.grace);
        Some(Running {
            worker,
            limits,
            due: Instant::now().checked_add(wait),
            reply,
            ticket,
        })
    }

    /// Answers every waiting run whose fence was cancelled, without starting it: its place is
    /// freed with the answer, once.
    fn skip_withdrawn(&mut self) {
        if !self.waiting.iter().any(Job::withdrawn) {
            return;
        }
        let (withdrawn, kept): (VecDeque<Job>, VecDeque<Job>) = std::mem::take(&mut self.waiting)
            .into_iter()
            .partition(Job::withdrawn);
        self.waiting = kept;
        for job in withdrawn {
            answer(
                job.reply,
                job.ticket,
                Err(LoaderEngineError::Cancelled),
                self.wall.as_ref(),
            );
        }
    }

    /// Hands waiting runs to workers, in order, until none is free. A withdrawn run is
    /// answered `Cancelled` instead, checked as a worker takes it.
    fn dispatch(&mut self) {
        self.given_up.retain(|ended| !ended.load(Ordering::SeqCst));
        self.skip_withdrawn();
        while let Some(job) = self.waiting.pop_front() {
            if job.withdrawn() {
                answer(
                    job.reply,
                    job.ticket,
                    Err(LoaderEngineError::Cancelled),
                    self.wall.as_ref(),
                );
                continue;
            }
            let live = self.running.len();
            let worker = if let Some(worker) = self.idle.pop() {
                worker
            } else if live < self.shape.workers
                && live + self.given_up.len() < self.shape.workers + self.shape.abandoned_max
            {
                let id = self.next_id;
                self.next_id += 1;
                let name = if self.shape.is_lane() {
                    format!("combined-lines-{id}")
                } else {
                    "combined-loader-run".to_owned()
                };
                match self.spawn_worker(id, name) {
                    Ok(worker) => worker,
                    Err(reason) => {
                        let error = LoaderEngineError::Unavailable(reason);
                        answer(job.reply, job.ticket, Err(error), self.wall.as_ref());
                        continue;
                    }
                }
            } else if live == 0 {
                let error = LoaderEngineError::Unavailable(stuck(&self.shape));
                answer(job.reply, job.ticket, Err(error), self.wall.as_ref());
                continue;
            } else {
                self.waiting.push_front(job);
                break;
            };
            let run = self.hand_over(worker, job);
            self.running.extend(run);
        }
    }
}

/// Runs on the `combined-loader` thread: one event loop. It hands each job, in order, to an idle
/// worker or a freshly spawned one (at most [`LOADER_WORKERS`] serve at once) and waits for each
/// worker up to the time limit plus the grace from its own run's start. A worker still busy then
/// is stuck in native code the deadline can't interrupt: its caller is answered `time_limit`,
/// the worker is given up (no thread can be stopped safely; it ends when its call returns, and
/// its runtime is never used again) and a fresh worker takes its place. While
/// [`ABANDONED_WORKERS_MAX`] given-up workers beside a full pool are still running, no further
/// worker starts, and with none left to serve, runs are answered `Unavailable`. Every ready
/// event is handled before the watchdog, so an answer already queued is never overtaken by it.
/// A long run has a worker beside these, which isn't replaced before it has ended.
fn supervise(
    shape: EngineShape,
    sources: &Arc<dyn CliSources>,
    mcp: Option<McpHostSources>,
    events: &mpsc::Sender<Event>,
    inbox: &Receiver<Event>,
    wall: &Arc<dyn WallClock>,
    hook: Option<StartHook>,
) {
    let mut supervisor = Supervisor {
        shape,
        limits: shape.limits,
        sources,
        mcp,
        events,
        wall,
        waiting: VecDeque::new(),
        idle: Vec::new(),
        running: Vec::new(),
        given_up: Vec::new(),
        long_idle: None,
        long_running: None,
        long_given_up: None,
        next_id: 0,
        hook,
    };
    loop {
        let due = supervisor
            .running
            .iter()
            .chain(&supervisor.long_running)
            .filter_map(|run| run.due)
            .min();
        let first = match due {
            Some(due) => match inbox.recv_timeout(due.saturating_duration_since(Instant::now())) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => return,
            },
            None => match inbox.recv() {
                Ok(event) => Some(event),
                Err(_) => return,
            },
        };
        for event in first.into_iter().chain(inbox.try_iter()) {
            if !supervisor.handle(event) {
                return;
            }
        }
        supervisor.give_up_overdue();
        supervisor.dispatch();
    }
}

/// Where a run failed. `Setup` evaluates the runner and declares `@combine/loader`; `Compile`
/// declares the loader module, which resolves its static imports; `Load` evaluates the module's
/// top level; `Run` calls `load(ctx)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Stage {
    Setup,
    Compile,
    Load,
    Run,
}

/// What was thrown, as read inside the deadline.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub(super) struct Caught {
    pub(super) name: Option<String>,
    pub(super) message: Option<String>,
    /// The first stack line that names `loader.js`, trimmed.
    pub(super) frame: Option<String>,
    pub(super) thrown_null: bool,
    /// The `code` of a thrown `SourceError`, as the loader set it.
    pub(super) source_code: Option<String>,
    /// The thrown error itself was made by the MCP host, not just named `SourceError`.
    pub(super) mcp_denial: bool,
}

impl Caught {
    fn signals_memory_limit(&self) -> bool {
        self.thrown_null || self.message.as_deref() == Some("out of memory")
    }
}

/// What a settled run's promise held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Settled {
    Text(String),
    Undefined,
    /// `JSON.stringify` hit the stack cap.
    TooDeep,
    Other,
}

/// How a run ended, before the caps are applied.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum Raw {
    Settled(Settled),
    Threw(Stage, Caught),
    /// A promise remained pending, with the first failed job's exception if any.
    NeverSettled(Stage, Option<Caught>),
    NotAFunction,
    /// A lines run's module has no `onLines` function.
    NoOnLines,
}

/// Whether the isolate's runtime may serve the next run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    Keep,
    Discard,
}

pub(super) fn failed(
    code: RunErrorCode,
    summary: String,
    loader_message: Option<String>,
) -> LoaderOutput {
    LoaderOutput::Failed(LoaderFailure {
        code,
        summary,
        loader_message,
    })
}

/// `"{name}: {message}"`, or the one that is there, or `(no message)`; then the loader's own
/// stack line; cut to the loader message cap.
fn loader_message(caught: &Caught) -> String {
    fn part(text: &Option<String>) -> Option<&str> {
        text.as_deref().filter(|text| !text.is_empty())
    }
    let mut text = match (part(&caught.name), part(&caught.message)) {
        (Some(name), Some(message)) => format!("{name}: {message}"),
        (Some(only), None) | (None, Some(only)) => only.to_owned(),
        (None, None) => "(no message)".to_owned(),
    };
    if let Some(frame) = &caught.frame {
        text.push(' ');
        text.push_str(frame);
    }
    cut_json(&text, LOADER_MESSAGE_MAX_BYTES)
}

fn threw_summary(stage: Stage) -> &'static str {
    match stage {
        Stage::Setup => "the run couldn't be set up",
        Stage::Compile => {
            "the loader isn't a valid ES module, or it imports a module other than @combine/loader"
        }
        Stage::Load => "the loader module's top-level code threw or rejected",
        Stage::Run => "the loader threw",
    }
}

pub(super) fn time_limit_summary(limits: &LoaderLimits) -> String {
    format!(
        "the loader ran past the time limit ({:?}) and was stopped",
        limits.time_limit
    )
}

pub(super) fn memory_limit_summary(limits: &LoaderLimits) -> String {
    format!(
        "the loader needed more than the {}-byte memory limit and was stopped",
        limits.memory_limit
    )
}

/// What a run given up on is answered.
fn abandoned(limits: &LoaderLimits) -> WorkerRun {
    WorkerRun {
        output: failed(RunErrorCode::TimeLimit, abandoned_summary(limits), None),
        trace: Trace::new(),
        stream: None,
        scheduled: None,
    }
}

/// For a run given up on: it wasn't stopped, and may still be running.
fn abandoned_summary(limits: &LoaderLimits) -> String {
    format!(
        "the loader ran past the time limit ({:?}) in native code that can't be interrupted; its \
         run was abandoned and may still be running until that code returns",
        limits.time_limit
    )
}

/// Turns how a run ended into its output and what to do with the runtime. The first rule that
/// matches wins, and the summaries are the daemon's: the only loader text is the loader message.
pub(super) fn classify(
    raw: Raw,
    interrupted: bool,
    heap_near_limit: bool,
    limits: &LoaderLimits,
) -> (LoaderOutput, Ending) {
    if interrupted {
        return (
            failed(RunErrorCode::TimeLimit, time_limit_summary(limits), None),
            Ending::Discard,
        );
    }
    let out_of_memory = match &raw {
        Raw::Threw(_, caught) => caught.signals_memory_limit() || heap_near_limit,
        Raw::NeverSettled(_, job_error) => {
            job_error.as_ref().is_some_and(Caught::signals_memory_limit) || heap_near_limit
        }
        _ => false,
    };
    if out_of_memory {
        return (
            failed(
                RunErrorCode::MemoryLimit,
                memory_limit_summary(limits),
                None,
            ),
            Ending::Discard,
        );
    }
    match raw {
        Raw::Threw(_, caught)
            if caught.message.as_deref() == Some("Maximum call stack size exceeded") =>
        {
            (
                failed(
                    RunErrorCode::LoaderError,
                    "the loader recursed too deeply and was stopped".to_owned(),
                    Some(loader_message(&caught)),
                ),
                Ending::Discard,
            )
        }
        Raw::Threw(_, caught) if caught.mcp_denial => (
            failed(
                RunErrorCode::NotApproved,
                McpFailure::NotApproved.summary().to_owned(),
                Some(loader_message(&caught)),
            ),
            Ending::Keep,
        ),
        Raw::Threw(_, caught) if caught.source_code.as_deref() == Some("not_approved") => (
            failed(
                RunErrorCode::NotApproved,
                "the loader called a CLI source that isn't approved on this host and didn't catch the refusal"
                    .to_owned(),
                Some(loader_message(&caught)),
            ),
            Ending::Keep,
        ),
        Raw::Threw(stage, caught) => (
            failed(
                RunErrorCode::LoaderError,
                threw_summary(stage).to_owned(),
                Some(loader_message(&caught)),
            ),
            Ending::Keep,
        ),
        Raw::NeverSettled(Stage::Load, _) => (
            failed(
                RunErrorCode::LoaderError,
                "the loader module's top-level await never settled".to_owned(),
                None,
            ),
            Ending::Keep,
        ),
        Raw::NeverSettled(..) => (
            failed(
                RunErrorCode::LoaderError,
                "the loader's promise never settled: with no timers or I/O, nothing is left that could settle it".to_owned(),
                None,
            ),
            Ending::Keep,
        ),
        Raw::NotAFunction => (
            failed(
                RunErrorCode::LoaderError,
                "the loader's default export isn't a function: write export default async function load(ctx)".to_owned(),
                None,
            ),
            Ending::Keep,
        ),
        Raw::NoOnLines => (
            failed(
                RunErrorCode::LoaderError,
                "the loader exports no onLines function".to_owned(),
                None,
            ),
            Ending::Keep,
        ),
        Raw::Settled(Settled::Text(text)) => (LoaderOutput::Returned(text), Ending::Keep),
        Raw::Settled(Settled::Undefined) => (LoaderOutput::NoValue, Ending::Keep),
        // The stack cap was hit, as for a loader that recursed too deeply.
        Raw::Settled(Settled::TooDeep) => (LoaderOutput::TooDeep, Ending::Discard),
        Raw::Settled(Settled::Other) => (LoaderOutput::NotJson, Ending::Keep),
    }
}

#[cfg(test)]
mod tests {
    use futures::executor::block_on;
    use futures::FutureExt;

    use super::super::loader_isolate::{native_stall, AFTER_RESULT_CHECK};
    use super::super::serial;
    use super::*;
    use crate::ports::{
        LoaderEvents, LoaderPreflight, LoaderView, LoaderViewVerdict, RecordSchema,
    };

    /// The loader `export default async function load(ctx) { <body> }`.
    fn loader(body: &str) -> LoaderRequest {
        LoaderRequest {
            checkout: None,
            page: None,
            source: format!("export default async function load(ctx) {{ {body} }}"),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            time_limit_secs: crate::model::TIME_LIMIT_DEFAULT_SECS,
            record_schema: None,
        }
    }

    const ABANDONED: &str =
        "the loader ran past the time limit (200ms) in native code that can't be interrupted; \
         its run was abandoned and may still be running until that code returns";

    #[test]
    fn a_runs_limit_is_its_panel_types_and_a_margin_past_ten_seconds() {
        let limits = LoaderLimits::default();
        for (lines, asked, given) in [
            (false, 10, 10_000),
            (false, 11, 13_000),
            (false, 30, 32_000),
            (true, 10, LINES_TIME_LIMIT_MS),
            (true, 30, LINES_TIME_LIMIT_MS),
        ] {
            assert_eq!(
                limits.for_run(lines, asked).time_limit,
                Duration::from_millis(given),
                "{asked} s, lines {lines}"
            );
        }
    }

    #[test]
    fn v2_watchdog_discards_receipt() {
        let limits = LoaderLimits {
            time_limit: Duration::from_millis(500),
            grace: Duration::from_millis(50),
            ..limits()
        };
        let engine = QuickJsLoaderEngine::start(limits, Arc::new(Clock));
        let space = SpaceId("/work".into());
        let load = LoaderRequest {
            checkout: None,
            record_schema: Some(RecordSchema::Registry("combine/log@1".into())),
            ..loader("return [];")
        };
        for hold_check in [false, true] {
            let (entered, at_gate) = mpsc::channel();
            let (release, released) = mpsc::channel();
            let (done, finished) = mpsc::channel();
            let prepared = Arc::new(AtomicBool::new(false));
            let (view, key) = LoaderView::new("{}".into(), 0, {
                let prepared = Arc::clone(&prepared);
                move |_| {
                    let hold = move || {
                        entered.send(()).unwrap();
                        released.recv_timeout(Duration::from_secs(5)).unwrap();
                    };
                    if hold_check {
                        prepared.store(true, Ordering::SeqCst);
                        AFTER_RESULT_CHECK.set(Some(Box::new(move || {
                            hold();
                            done.send(()).unwrap();
                        })));
                        LoaderPreflight::BareArray
                    } else {
                        hold();
                        prepared.store(true, Ordering::SeqCst);
                        done.send(()).unwrap();
                        LoaderPreflight::Refused
                    }
                }
            });
            let mut run = Box::pin(engine.run_scheduled(
                space.clone(),
                ScheduledLoaderRequest {
                    loader: load.clone(),
                    view: Some(view),
                    emission: None,
                },
                RunFence::new(),
            ));
            assert!(run.as_mut().now_or_never().is_none());
            at_gate.recv_timeout(Duration::from_secs(5)).unwrap();
            let (run, outcome) = block_on(run).unwrap().into_parts();
            assert_eq!(
                failure(run.output),
                LoaderFailure {
                    code: RunErrorCode::TimeLimit,
                    summary: abandoned_summary(&limits),
                    loader_message: None,
                }
            );
            assert_eq!(prepared.load(Ordering::SeqCst), hold_check);
            release.send(()).unwrap();
            finished.recv_timeout(Duration::from_secs(5)).unwrap();
            assert!(prepared.load(Ordering::SeqCst));
            assert_eq!(
                outcome,
                ScheduledViewOutcome::Unchecked,
                "the slot cannot authorize the watchdog reply"
            );

            let (view, next_key) = LoaderView::new("{}".into(), 0, |_| LoaderPreflight::BareArray);
            let next = block_on(engine.run_scheduled(
                space.clone(),
                ScheduledLoaderRequest {
                    loader: load.clone(),
                    view: Some(view),
                    emission: None,
                },
                RunFence::new(),
            ))
            .unwrap();
            let (run, ScheduledViewOutcome::Checked(receipt)) = next.into_parts() else {
                panic!("the replacement worker did not return a receipt");
            };
            assert_eq!(run.output, LoaderOutput::Returned("[]".into()));
            assert_eq!(
                receipt.verdict_for(&next_key),
                Some(LoaderViewVerdict::Passed)
            );
            assert_eq!(receipt.verdict_for(&key), None);
        }
    }

    /// A run stuck in native code the deadline can't interrupt is answered `time_limit` after
    /// the grace, the run queued behind it is served by a fresh worker, and the stuck worker's
    /// late result reaches no one.
    #[test]
    fn a_run_stuck_in_native_code_is_a_time_limit_and_the_next_run_proceeds() {
        let _serial = serial();
        native_stall::close();
        let engine = QuickJsLoaderEngine::start(
            LoaderLimits {
                time_limit: Duration::from_millis(200),
                grace: Duration::from_millis(100),
                ..limits()
            },
            Arc::new(Clock),
        );
        let stall = loader("__nativeStall(); return [];");
        let runs: Vec<_> = (0..LOADER_WORKERS)
            .map(|_| engine.run(stall.clone()))
            .chain(std::iter::once(engine.run(loader("return [1];"))))
            .collect();
        let mut answers = block_on(futures::future::join_all(runs));
        let next = answers.pop().expect("the good run");
        for stuck in answers {
            let stuck = failure(stuck.expect("an answer").output);
            assert_eq!(stuck.code, RunErrorCode::TimeLimit);
            assert_eq!(stuck.summary, ABANDONED);
        }
        assert_eq!(
            next.expect("an answer").output,
            LoaderOutput::Returned("[1]".to_owned())
        );
        native_stall::open();
    }

    /// A run withdrawn after the supervisor handed it to a cold-started worker, while the worker
    /// is between receiving it and starting it, never runs: it is answered `Cancelled` and its
    /// place comes back once. A cancel that comes after the worker claimed the run loses.
    #[test]
    fn a_run_withdrawn_after_handoff_but_before_its_worker_starts_never_runs() {
        let (arrived_tx, arrived) = mpsc::channel();
        let (go, go_rx) = mpsc::channel::<()>();
        let go_rx = std::sync::Mutex::new(go_rx);
        let hook: StartHook = Arc::new(move || {
            let _ = arrived_tx.send(());
            let _ = go_rx
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .recv();
        });
        let engine = Arc::new(QuickJsLoaderEngine::start_hooked(
            limits(),
            Arc::new(Clock),
            Arc::new(NoCliSources),
            Some(hook),
        ));
        let space = SpaceId("/work".to_owned());
        let fence = RunFence::new();
        let run = {
            let (engine, space, fence) = (Arc::clone(&engine), space.clone(), fence.clone());
            std::thread::spawn(move || {
                block_on(engine.run_scheduled(space, loader("return [1];").into(), fence))
            })
        };
        arrived
            .recv_timeout(Duration::from_secs(5))
            .expect("the worker received the run");
        assert!(fence.cancel(), "the run hadn't started");
        go.send(()).expect("the worker waits");
        assert_eq!(
            run.join().expect("the run's thread"),
            Err(LoaderEngineError::Cancelled)
        );
        // From here the hook no longer waits. Every scheduled place is free again.
        drop(go);
        let again: Vec<_> = (0..ENGINE_CONCURRENCY)
            .map(|_| {
                engine.run_scheduled(space.clone(), loader("return [2];").into(), RunFence::new())
            })
            .collect();
        for answer in block_on(futures::future::join_all(again)) {
            assert_eq!(
                answer.expect("a run").into_run().output,
                LoaderOutput::Returned("[2]".to_owned())
            );
        }
        // A cancel after the worker claimed the run changes nothing.
        let late = RunFence::new();
        let answer =
            block_on(engine.run_scheduled(space, loader("return [3];").into(), late.clone()));
        assert_eq!(
            answer.expect("a run").into_run().output,
            LoaderOutput::Returned("[3]".to_owned())
        );
        assert!(!late.cancel());
        assert!(!late.is_cancelled());
    }

    /// A `CliSources` whose every call blocks until [`Hold::open`], counting the calls that
    /// have entered.
    struct Hold {
        state: std::sync::Mutex<(bool, usize)>,
        changed: std::sync::Condvar,
    }

    impl Hold {
        fn new() -> Arc<Hold> {
            Arc::new(Hold {
                state: std::sync::Mutex::new((false, 0)),
                changed: std::sync::Condvar::new(),
            })
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, (bool, usize)> {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        /// Waits until `count` calls have entered; false if `timeout` passes first.
        fn wait_entered(&self, count: usize, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            let mut state = self.lock();
            while state.1 < count {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                state = self
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            true
        }

        fn open(&self) {
            self.lock().0 = true;
            self.changed.notify_all();
        }
    }

    impl CliSources for Hold {
        fn run(&self, _call: crate::ports::CliCall) -> crate::ports::CliAnswer {
            let mut state = self.lock();
            state.1 += 1;
            self.changed.notify_all();
            while !state.0 {
                state = self
                    .changed
                    .wait(state)
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
            }
            crate::ports::CliAnswer::denied()
        }

        fn list_sources(&self) -> SourceCatalog {
            SourceCatalog::default()
        }
    }

    /// A worker stuck in native code is given up on its own deadline while the others keep
    /// serving: the other workers' runs finish before the stuck run is answered, and a full
    /// pool then runs beside the given-up worker.
    #[test]
    fn a_stuck_worker_is_given_up_while_the_others_keep_running() {
        let _serial = serial();
        native_stall::close();
        let hold = Hold::new();
        let engine = QuickJsLoaderEngine::start_with_sources(
            LoaderLimits {
                time_limit: Duration::from_secs(2),
                grace: Duration::from_millis(500),
                ..limits()
            },
            Arc::new(Clock),
            hold.clone(),
        );
        let mut stall = Box::pin(engine.run(loader("__nativeStall(); return [];")));
        assert!((&mut stall).now_or_never().is_none());
        native_stall::wait_for(1);
        let goods = (0..LOADER_WORKERS - 1).map(|_| engine.run(loader("return [1];")));
        for good in block_on(futures::future::join_all(goods)) {
            assert_eq!(
                good.expect("an answer").output,
                LoaderOutput::Returned("[1]".to_owned())
            );
        }
        assert!((&mut stall).now_or_never().is_none());
        assert_eq!(native_stall::calls(), 1);
        let stalled = failure(block_on(stall).expect("an answer").output);
        assert_eq!(stalled.code, RunErrorCode::TimeLimit);
        assert_eq!(
            stalled.summary,
            "the loader ran past the time limit (2s) in native code that can't be interrupted; \
             its run was abandoned and may still be running until that code returns"
        );

        let held = loader(r#"try { await ctx.cli.run("hold"); } catch (e) {} return [2];"#);
        let mut full: Vec<_> = (0..LOADER_WORKERS)
            .map(|_| Box::pin(engine.run(held.clone())))
            .collect();
        for run in &mut full {
            assert!(run.now_or_never().is_none());
        }
        assert!(hold.wait_entered(LOADER_WORKERS, Duration::from_secs(5)));
        hold.open();
        for run in full {
            assert_eq!(
                block_on(run).expect("an answer").output,
                LoaderOutput::Returned("[2]".to_owned())
            );
        }
        assert_eq!(native_stall::calls(), 1);
        native_stall::open();
    }

    /// With every place a given-up worker may take used, runs are `Unavailable`, and they
    /// resume once the stuck calls return.
    #[test]
    fn the_given_up_bound_holds_under_repeated_stalls() {
        let _serial = serial();
        native_stall::close();
        let total = LOADER_WORKERS + ABANDONED_WORKERS_MAX;
        let engine = QuickJsLoaderEngine::start(
            LoaderLimits {
                time_limit: Duration::from_millis(200),
                grace: Duration::from_millis(100),
                queue: total + 2,
                ..limits()
            },
            Arc::new(Clock),
        );
        let stall = loader("__nativeStall(); return [];");
        let good = loader("return [1];");
        let answers = block_on(futures::future::join_all(
            (0..total + 2).map(|_| engine.run(stall.clone())),
        ));
        for (at, answer) in answers.into_iter().enumerate() {
            if at < total {
                let abandoned = failure(answer.expect("an answer").output);
                assert_eq!(abandoned.code, RunErrorCode::TimeLimit);
                assert_eq!(abandoned.summary, ABANDONED);
            } else {
                assert_eq!(
                    answer,
                    Err(LoaderEngineError::Unavailable(stuck(
                        &EngineShape::loaders()
                    )))
                );
            }
        }
        assert_eq!(native_stall::calls(), total);
        assert_eq!(
            block_on(engine.run(good.clone())),
            Err(LoaderEngineError::Unavailable(stuck(
                &EngineShape::loaders()
            )))
        );
        assert_eq!(
            block_on(engine.run(stall)),
            Err(LoaderEngineError::Unavailable(stuck(
                &EngineShape::loaders()
            )))
        );
        assert_eq!(native_stall::calls(), total);

        native_stall::open();
        let mut answer = block_on(engine.run(good.clone()));
        for _ in 0..1_000 {
            if !matches!(answer, Err(LoaderEngineError::Unavailable(_))) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
            answer = block_on(engine.run(good.clone()));
        }
        assert_eq!(
            answer.expect("runs resume").output,
            LoaderOutput::Returned("[1]".to_owned())
        );
    }

    /// Dropping the engine stops its supervisor, which drops every worker's requests: the
    /// workers end and let go of the sources.
    #[test]
    fn dropping_the_engine_ends_its_threads() {
        let hold = Hold::new();
        let sources: Arc<dyn CliSources> = hold.clone();
        let engine = QuickJsLoaderEngine::start_with_sources(limits(), Arc::new(Clock), sources);
        let held = loader(r#"try { await ctx.cli.run("hold"); } catch (e) {} return [];"#);
        let mut runs: Vec<_> = (0..LOADER_WORKERS)
            .map(|_| Box::pin(engine.run(held.clone())))
            .collect();
        for run in &mut runs {
            assert!(run.now_or_never().is_none());
        }
        assert!(hold.wait_entered(LOADER_WORKERS, Duration::from_secs(5)));
        hold.open();
        drop(runs);
        drop(engine);
        for _ in 0..200 {
            if Arc::strong_count(&hold) == 1 {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the workers still hold the sources");
    }

    /// A run whose native code returns after the time limit, but inside the grace, never let
    /// the interrupt handler run: its result is still refused as `time_limit`, its runtime is
    /// rebuilt, and the worker serves the next run.
    #[test]
    fn a_run_that_returns_after_its_time_limit_within_the_grace_is_a_time_limit() {
        let _serial = serial();
        native_stall::close();
        let limits = LoaderLimits {
            time_limit: Duration::from_millis(75),
            grace: Duration::from_secs(30),
            ..limits()
        };
        let engine = QuickJsLoaderEngine::start(limits, Arc::new(Clock));
        let opener = std::thread::spawn(|| {
            native_stall::wait_for(1);
            // Past the time limit from the moment the call blocked, so past the run's deadline.
            std::thread::sleep(Duration::from_millis(250));
            native_stall::open();
        });
        let late = block_on(engine.run(loader("__nativeStall(); return [];"))).expect("an answer");
        opener.join().expect("the opener ends");
        let late = failure(late.output);
        assert_eq!(late.code, RunErrorCode::TimeLimit);
        assert_eq!(
            late.summary,
            "the loader ran past the time limit (75ms) and was stopped"
        );
        let next = block_on(engine.run(loader("return [1];"))).expect("an answer");
        assert_eq!(next.output, LoaderOutput::Returned("[1]".to_owned()));
    }

    fn request() -> LoaderRequest {
        LoaderRequest {
            checkout: None,
            page: None,
            source: String::new(),
            params: "{}".to_owned(),
            selection: None,
            allowed_cli: None,
            mcp_access: McpAccess::Denied,
            events: LoaderEvents::default(),
            stream_mode: crate::ports::StreamMode::Off,
            time_limit_secs: crate::model::TIME_LIMIT_DEFAULT_SECS,
            record_schema: None,
        }
    }

    fn caught(name: Option<&str>, message: Option<&str>) -> Caught {
        Caught {
            name: name.map(str::to_owned),
            message: message.map(str::to_owned),
            ..Caught::default()
        }
    }

    fn limits() -> LoaderLimits {
        LoaderLimits::default()
    }

    fn failure(output: LoaderOutput) -> LoaderFailure {
        match output {
            LoaderOutput::Failed(failure) => failure,
            other => panic!("expected a failure, got {other:?}"),
        }
    }

    #[test]
    fn the_pool_and_its_queue_are_admitted_and_the_next_run_is_busy() {
        let (engine, inbox) = QuickJsLoaderEngine::unserved(limits());
        let places = LOADER_WORKERS + LOADER_QUEUE;
        let mut pending: Vec<_> = (0..places)
            .map(|_| Box::pin(engine.run(request())))
            .collect();
        for run in &mut pending {
            assert!(run.now_or_never().is_none());
        }
        let next = Box::pin(engine.run(request())).now_or_never();
        assert_eq!(
            next.expect("the next answers at once"),
            Err(LoaderEngineError::Busy {
                queued: LOADER_QUEUE
            })
        );
        let jobs = inbox
            .try_iter()
            .filter(|event| matches!(event, Event::Job(_)))
            .count();
        assert_eq!(jobs, places);
    }

    #[test]
    fn a_finished_run_frees_its_place() {
        let (engine, inbox) = QuickJsLoaderEngine::unserved(limits());
        let mut pending: Vec<_> = (0..LOADER_WORKERS + LOADER_QUEUE)
            .map(|_| Box::pin(engine.run(request())))
            .collect();
        for run in &mut pending {
            assert!(run.now_or_never().is_none());
        }
        let mut jobs: Vec<Job> = inbox
            .try_iter()
            .filter_map(|event| match event {
                Event::Job(job) => Some(job),
                _ => None,
            })
            .collect();
        let first = jobs.remove(0);
        drop(first.ticket);
        let mut again = Box::pin(engine.run(request()));
        assert!((&mut again).now_or_never().is_none());
        let next = Box::pin(engine.run(request())).now_or_never();
        assert_eq!(
            next.expect("the next answers at once"),
            Err(LoaderEngineError::Busy {
                queued: LOADER_QUEUE
            })
        );
    }

    #[test]
    fn zero_limits_refuse_every_run() {
        for limits in [
            LoaderLimits {
                time_limit: Duration::ZERO,
                ..limits()
            },
            LoaderLimits {
                memory_limit: 0,
                ..limits()
            },
        ] {
            let engine = QuickJsLoaderEngine::start(limits, Arc::new(Clock));
            assert!(engine.refused().is_some());
            let answer = Box::pin(engine.run(request())).now_or_never();
            assert_eq!(
                answer.expect("a refused engine answers at once"),
                Err(LoaderEngineError::Unavailable(
                    "the loader engine's limits must be non-zero".to_owned()
                ))
            );
        }
    }

    struct Clock;

    impl WallClock for Clock {
        fn now_unix_ms(&self) -> u64 {
            0
        }
    }

    #[test]
    fn classify_time_limit_wins_over_everything() {
        let raw = Raw::Threw(Stage::Run, caught(Some("Error"), Some("out of memory")));
        let (output, ending) = classify(raw, true, true, &limits());
        let failure = failure(output);
        assert_eq!(failure.code, RunErrorCode::TimeLimit);
        assert_eq!(
            failure.summary,
            "the loader ran past the time limit (10s) and was stopped"
        );
        assert_eq!(failure.loader_message, None);
        assert_eq!(ending, Ending::Discard);
    }

    #[test]
    fn classify_memory_limit_rules() {
        let summary = format!(
            "the loader needed more than the {LOADER_MEMORY_LIMIT}-byte memory limit and was stopped"
        );
        let null = Caught {
            thrown_null: true,
            ..Caught::default()
        };
        let rows = [
            (Raw::Threw(Stage::Run, null), false),
            (
                Raw::Threw(Stage::Run, caught(None, Some("out of memory"))),
                false,
            ),
            (Raw::Threw(Stage::Load, caught(Some("E"), Some("x"))), true),
            (Raw::NeverSettled(Stage::Run, None), true),
            (
                Raw::NeverSettled(Stage::Run, Some(caught(None, Some("out of memory")))),
                false,
            ),
        ];
        for (raw, heap) in rows {
            let (output, ending) = classify(raw.clone(), false, heap, &limits());
            let failure = failure(output);
            assert_eq!(failure.code, RunErrorCode::MemoryLimit, "{raw:?}");
            assert_eq!(failure.summary, summary);
            assert_eq!(failure.loader_message, None);
            assert_eq!(ending, Ending::Discard);
        }
    }

    fn source_error(code: &str) -> Caught {
        Caught {
            source_code: Some(code.to_owned()),
            ..caught(Some("SourceError"), Some("refused"))
        }
    }

    #[test]
    fn classify_an_uncaught_not_approved_is_not_approved() {
        let raw = Raw::Threw(Stage::Run, source_error("not_approved"));
        let (output, ending) = classify(raw, false, false, &limits());
        let failure = failure(output);
        assert_eq!(failure.code, RunErrorCode::NotApproved);
        assert_eq!(
            failure.summary,
            "the loader called a CLI source that isn't approved on this host and didn't catch the refusal"
        );
        assert_eq!(
            failure.loader_message.as_deref(),
            Some("SourceError: refused")
        );
        assert_eq!(ending, Ending::Keep);
    }

    #[test]
    fn classify_other_source_codes_stay_loader_error() {
        for code in [
            "bad_args",
            "source_failed",
            "source_timeout",
            "rate_limited",
            "x",
        ] {
            let raw = Raw::Threw(Stage::Run, source_error(code));
            let (output, ending) = classify(raw, false, false, &limits());
            let failure = failure(output);
            assert_eq!(failure.code, RunErrorCode::LoaderError, "{code}");
            assert_eq!(failure.summary, "the loader threw");
            assert_eq!(ending, Ending::Keep);
        }
    }

    #[test]
    fn classify_time_and_memory_win_over_not_approved() {
        let raw = Raw::Threw(Stage::Run, source_error("not_approved"));
        let (output, _) = classify(raw.clone(), true, false, &limits());
        assert_eq!(failure(output).code, RunErrorCode::TimeLimit);
        let (output, _) = classify(raw, false, true, &limits());
        assert_eq!(failure(output).code, RunErrorCode::MemoryLimit);
    }

    #[test]
    fn classify_deep_recursion_keeps_the_loader_message_and_discards() {
        let raw = Raw::Threw(
            Stage::Run,
            caught(Some("RangeError"), Some("Maximum call stack size exceeded")),
        );
        let (output, ending) = classify(raw, false, false, &limits());
        let failure = failure(output);
        assert_eq!(failure.code, RunErrorCode::LoaderError);
        assert_eq!(
            failure.summary,
            "the loader recursed too deeply and was stopped"
        );
        assert_eq!(
            failure.loader_message.as_deref(),
            Some("RangeError: Maximum call stack size exceeded")
        );
        assert_eq!(ending, Ending::Discard);
    }

    #[test]
    fn classify_threw_summaries_follow_the_stage() {
        let rows = [
            (Stage::Setup, "the run couldn't be set up"),
            (
                Stage::Compile,
                "the loader isn't a valid ES module, or it imports a module other than @combine/loader",
            ),
            (
                Stage::Load,
                "the loader module's top-level code threw or rejected",
            ),
            (Stage::Run, "the loader threw"),
        ];
        for (stage, summary) in rows {
            let raw = Raw::Threw(stage, caught(Some("Error"), Some("boom")));
            let (output, ending) = classify(raw, false, false, &limits());
            let failure = failure(output);
            assert_eq!(failure.code, RunErrorCode::LoaderError);
            assert_eq!(failure.summary, summary);
            assert_eq!(failure.loader_message.as_deref(), Some("Error: boom"));
            assert_eq!(ending, Ending::Keep);
        }
    }

    #[test]
    fn classify_never_settled_and_not_a_function() {
        let rows = [
            (
                Raw::NeverSettled(Stage::Load, None),
                "the loader module's top-level await never settled",
            ),
            (
                Raw::NeverSettled(Stage::Run, None),
                "the loader's promise never settled: with no timers or I/O, nothing is left that could settle it",
            ),
            (
                Raw::NotAFunction,
                "the loader's default export isn't a function: write export default async function load(ctx)",
            ),
        ];
        for (raw, summary) in rows {
            let (output, ending) = classify(raw, false, false, &limits());
            let failure = failure(output);
            assert_eq!(failure.code, RunErrorCode::LoaderError);
            assert_eq!(failure.summary, summary);
            assert_eq!(failure.loader_message, None);
            assert_eq!(ending, Ending::Keep);
        }
    }

    #[test]
    fn classify_settled_values() {
        let rows = [
            (
                Settled::Text("[]".to_owned()),
                LoaderOutput::Returned("[]".to_owned()),
            ),
            (Settled::Undefined, LoaderOutput::NoValue),
            (Settled::Other, LoaderOutput::NotJson),
        ];
        for (settled, expected) in rows {
            assert_eq!(
                classify(Raw::Settled(settled), false, true, &limits()),
                (expected, Ending::Keep)
            );
        }
        assert_eq!(
            classify(Raw::Settled(Settled::TooDeep), false, false, &limits()),
            (LoaderOutput::TooDeep, Ending::Discard)
        );
    }

    #[test]
    fn classify_loader_message_forms() {
        let frame = Caught {
            frame: Some("at load (loader.js:3:9)".to_owned()),
            ..caught(Some("TypeError"), Some("bad"))
        };
        let rows = [
            (caught(Some("TypeError"), Some("bad")), "TypeError: bad"),
            (caught(Some("TypeError"), Some("")), "TypeError"),
            (caught(Some("TypeError"), None), "TypeError"),
            (caught(None, Some("bad")), "bad"),
            (caught(None, None), "(no message)"),
            (caught(Some(""), Some("")), "(no message)"),
            (frame, "TypeError: bad at load (loader.js:3:9)"),
        ];
        for (caught, expected) in rows {
            let (output, _) = classify(Raw::Threw(Stage::Run, caught), false, false, &limits());
            assert_eq!(failure(output).loader_message.as_deref(), Some(expected));
        }
    }

    #[test]
    fn classify_cuts_the_loader_message_to_1_kib_of_json_text() {
        let long = "\"".repeat(2_000);
        let raw = Raw::Threw(Stage::Run, caught(None, Some(&long)));
        let (output, _) = classify(raw, false, false, &limits());
        let message = failure(output).loader_message.expect("a loader message");
        assert_eq!(message, "\"".repeat(512));
    }

    /// A [`StartHook`] that holds each worker that reaches it until it is given a permit.
    struct Gate {
        state: std::sync::Mutex<(usize, usize)>,
        changed: std::sync::Condvar,
    }

    impl Gate {
        fn new() -> Arc<Gate> {
            Arc::new(Gate {
                state: std::sync::Mutex::new((0, 0)),
                changed: std::sync::Condvar::new(),
            })
        }

        fn lock(&self) -> std::sync::MutexGuard<'_, (usize, usize)> {
            self.state
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
        }

        fn hook(self: &Arc<Gate>) -> StartHook {
            let gate = Arc::clone(self);
            Arc::new(move || {
                let mut state = gate.lock();
                state.0 += 1;
                gate.changed.notify_all();
                while state.1 == 0 {
                    state = gate
                        .changed
                        .wait(state)
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                }
                state.1 -= 1;
            })
        }

        /// Waits until `count` workers have reached the gate; false if `timeout` passes first.
        fn wait_entered(&self, count: usize, timeout: Duration) -> bool {
            let deadline = Instant::now() + timeout;
            let mut state = self.lock();
            while state.0 < count {
                let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                    return false;
                };
                state = self
                    .changed
                    .wait_timeout(state, left)
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .0;
            }
            true
        }

        /// Lets `count` more workers through.
        fn release(&self, count: usize) {
            self.lock().1 += count;
            self.changed.notify_all();
        }
    }

    const LINES: &str = r#"[{"at":"2026-01-01T00:00:00.000Z","text":"a"}]"#;

    /// A loader whose `onLines` is `<body>`.
    fn mapper(body: &str) -> LoaderRequest {
        LoaderRequest {
            checkout: None,
            page: None,
            source: format!(
                "export default async function load(ctx) {{ return []; }}\n\
                 export async function onLines(ctx, lines) {{ {body} }}"
            ),
            mcp_access: McpAccess::Denied,
            ..loader("return [];")
        }
    }

    fn lane(hook: Option<StartHook>) -> QuickJsLoaderEngine {
        QuickJsLoaderEngine::start_shaped(
            EngineShape::stream_lane(),
            Arc::new(Clock),
            Arc::new(NoCliSources),
            None,
            hook,
        )
    }

    #[test]
    fn the_stream_lane_answers_while_every_loader_worker_is_held() {
        let gate = Gate::new();
        let pool = QuickJsLoaderEngine::start_hooked(
            limits(),
            Arc::new(Clock),
            Arc::new(NoCliSources),
            Some(gate.hook()),
        );
        let mut held: Vec<_> = (0..LOADER_WORKERS)
            .map(|_| Box::pin(pool.run(loader("return [1];"))))
            .collect();
        for run in &mut held {
            assert!(run.now_or_never().is_none());
        }
        assert!(gate.wait_entered(LOADER_WORKERS, Duration::from_secs(5)));

        let answer =
            block_on(lane(None).run_lines(mapper("return [lines[0].text];"), LINES.into()));
        assert_eq!(
            answer.expect("the lane answers").output,
            LoaderOutput::Returned(r#"["a"]"#.to_owned())
        );

        gate.release(LOADER_WORKERS);
        for run in held {
            assert_eq!(
                block_on(run).expect("an answer").output,
                LoaderOutput::Returned("[1]".to_owned())
            );
        }
    }

    #[test]
    fn a_fifth_lines_run_waits_for_a_worker_and_a_seventeenth_is_busy() {
        let gate = Gate::new();
        let engine = lane(Some(gate.hook()));
        let request = mapper("return [lines[0].text];");
        let mut runs: Vec<_> = (0..LINES_PLACES)
            .map(|_| Box::pin(engine.run_lines(request.clone(), LINES.into())))
            .collect();
        for run in &mut runs {
            assert!(run.now_or_never().is_none());
        }
        assert!(gate.wait_entered(LINES_WORKERS, Duration::from_secs(5)));
        assert!(!gate.wait_entered(LINES_WORKERS + 1, Duration::from_millis(200)));

        assert_eq!(
            block_on(engine.run_lines(request.clone(), LINES.into())),
            Err(LoaderEngineError::Busy {
                queued: LINES_PLACES - LINES_WORKERS
            })
        );

        gate.release(1);
        assert!(gate.wait_entered(LINES_WORKERS + 1, Duration::from_secs(5)));
        assert!(!gate.wait_entered(LINES_WORKERS + 2, Duration::from_millis(200)));

        gate.release(LINES_PLACES);
        for run in runs {
            assert_eq!(
                block_on(run).expect("an answer").output,
                LoaderOutput::Returned(r#"["a"]"#.to_owned())
            );
        }
    }

    /// Promise: with a run of each of 16 streams on the lane and one stuck in native code, the
    /// other 15 are answered while it is stuck. It is given up, and the lane has all its workers
    /// again.
    #[test]
    fn a_stuck_lines_run_holds_none_of_the_other_fifteen() {
        let _serial = serial();
        native_stall::close();
        let engine = QuickJsLoaderEngine::start_shaped(
            EngineShape {
                limits: LoaderLimits {
                    grace: Duration::from_secs(2),
                    ..EngineShape::stream_lane().limits
                },
                ..EngineShape::stream_lane()
            },
            Arc::new(Clock),
            Arc::new(NoCliSources),
            None,
            None,
        );
        let mut stuck =
            Box::pin(engine.run_lines(mapper("__nativeStall(); return [];"), LINES.into()));
        assert!((&mut stuck).now_or_never().is_none());
        native_stall::wait_for(1);
        let answered = |runs| {
            let runs = (0..runs)
                .map(|_| engine.run_lines(mapper("return [lines[0].text];"), LINES.into()));
            for run in block_on(futures::future::join_all(runs)) {
                assert_eq!(
                    run.expect("an answer").output,
                    LoaderOutput::Returned(r#"["a"]"#.to_owned())
                );
            }
        };
        answered(LINES_PLACES - 1);
        assert!((&mut stuck).now_or_never().is_none(), "still stuck");
        let given_up = failure(block_on(stuck).expect("an answer").output);
        assert_eq!(given_up.code, RunErrorCode::TimeLimit);
        answered(LINES_PLACES);
        native_stall::open();
    }

    #[test]
    fn a_lines_run_past_100_ms_is_a_time_limit() {
        let _serial = serial();
        let answer = block_on(lane(None).run_lines(mapper("for (;;) {}"), LINES.into()));
        let stopped = failure(answer.expect("the lane answers").output);
        assert_eq!(stopped.code, RunErrorCode::TimeLimit);
        assert_eq!(
            stopped.summary,
            "the loader ran past the time limit (100ms) and was stopped"
        );
    }
}

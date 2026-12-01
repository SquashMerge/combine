//! The loader adapter's [`LoaderEngine`]: loaders run one at a time, in a QuickJS runtime apart
//! from the diagram check's. The `combined-loader` thread supervises a worker thread that owns
//! the runtime, and replaces a worker stuck past its deadline. Names no JS engine.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;

use super::diagram_check::{ENGINE_STACK_BYTES, TIME_LIMIT};
use super::loader_isolate::{self, WorkerOutput, WorkerRequest};
use crate::model::{cut_json, SpaceId};
use crate::ports::{
    CliSources, LoaderEngine, LoaderEngineError, LoaderFailure, LoaderOutput, LoaderRequest,
    LoaderRun, NoCliSources, RunErrorCode, SourceCatalog, Trace, WallClock, ENGINE_CONCURRENCY,
    LOADER_MESSAGE_MAX_BYTES,
};

/// How many runs may wait behind the one in flight.
pub const LOADER_QUEUE: usize = 4;

/// Each loader runtime's heap cap, sized from `sh tools/loader-bench` (SPEC.md, Loaders, The
/// heap cap); the heap, not the process; a cap, not a reservation.
pub const LOADER_MEMORY_LIMIT: usize = 16 * 1024 * 1024;

/// How long past its time limit the engine waits for a run before giving it up as stuck in
/// native code that the deadline can't interrupt.
pub const LOADER_GRACE: Duration = Duration::from_secs(1);

/// How many given-up workers may still be running while a fresh worker serves runs. Past that,
/// with no worker left to serve, runs are answered `Unavailable` until one of them ends, so at
/// most two worker threads, and two runtimes, exist at once.
pub const ABANDONED_WORKERS_MAX: usize = 1;

/// Why a run is refused while given-up workers are still stuck.
const STUCK: &str =
    "two loader runs are stuck in native code the time limit can't stop; runs resume when one ends";

/// The caps a [`QuickJsLoaderEngine`] enforces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LoaderLimits {
    /// How long one run may take before it is stopped.
    pub time_limit: Duration,
    /// Each worker runtime's heap cap. It is the heap, not the process.
    pub memory_limit: usize,
    /// How many runs may wait behind the one in flight.
    pub queue: usize,
    /// How long past `time_limit` the engine waits before it gives a run up as stuck.
    pub grace: Duration,
}

impl Default for LoaderLimits {
    fn default() -> Self {
        LoaderLimits {
            time_limit: TIME_LIMIT,
            memory_limit: LOADER_MEMORY_LIMIT,
            queue: LOADER_QUEUE,
            grace: LOADER_GRACE,
        }
    }
}

/// Whose places a run takes: `run_loader`'s queue, or the scheduler's one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Admission {
    RunLoader,
    Scheduled,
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
    pub(super) request: LoaderRequest,
    /// The space the run's CLI sources run in.
    pub(super) space: Option<SpaceId>,
    pub(super) reply: oneshot::Sender<Result<LoaderRun, LoaderEngineError>>,
    pub(super) ticket: Ticket,
}

/// Loaders in QuickJS on a worker thread of their own: one run in flight and
/// [`LoaderLimits::queue`] waiting, shared by every caller of this engine. Scheduled runs have
/// [`ENGINE_CONCURRENCY`] place of their own beside them, and every run goes through one FIFO.
pub struct QuickJsLoaderEngine {
    limits: LoaderLimits,
    jobs: mpsc::Sender<Job>,
    admitted: Arc<AtomicUsize>,
    scheduled: Arc<AtomicUsize>,
    refused: Option<String>,
    sources: Arc<dyn CliSources>,
}

fn stopped() -> LoaderEngineError {
    LoaderEngineError::Unavailable("the loader thread has stopped".to_owned())
}

impl QuickJsLoaderEngine {
    /// Spawns the `combined-loader` thread, which starts a worker on the first run and then
    /// serves runs in order. Returns at once. Zero limits, or a thread that won't start, leave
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
        let (jobs, inbox) = mpsc::channel();
        let served = Arc::clone(&sources);
        let refused = if limits.time_limit.is_zero() || limits.memory_limit == 0 {
            Some("the loader engine's limits must be non-zero".to_owned())
        } else {
            std::thread::Builder::new()
                .name("combined-loader".into())
                .spawn(move || supervise(limits, &served, &inbox, wall.as_ref()))
                .err()
                .map(|error| format!("cannot start the loader thread: {error}"))
        };
        QuickJsLoaderEngine {
            limits,
            jobs,
            admitted: Arc::new(AtomicUsize::new(0)),
            scheduled: Arc::new(AtomicUsize::new(0)),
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
    fn unserved(limits: LoaderLimits) -> (QuickJsLoaderEngine, mpsc::Receiver<Job>) {
        let (jobs, inbox) = mpsc::channel();
        let engine = QuickJsLoaderEngine {
            limits,
            jobs,
            admitted: Arc::new(AtomicUsize::new(0)),
            scheduled: Arc::new(AtomicUsize::new(0)),
            refused: None,
            sources: Arc::new(NoCliSources),
        };
        (engine, inbox)
    }

    fn admit(&self, class: Admission) -> Result<Ticket, LoaderEngineError> {
        let (count, places, queued) = match class {
            Admission::RunLoader => (&self.admitted, self.limits.queue + 1, self.limits.queue),
            Admission::Scheduled => (&self.scheduled, ENGINE_CONCURRENCY, 0),
        };
        let before = count.fetch_add(1, Ordering::SeqCst);
        let ticket = Ticket(Arc::clone(count));
        if before >= places {
            drop(ticket);
            return Err(LoaderEngineError::Busy { queued });
        }
        Ok(ticket)
    }

    async fn submit(
        &self,
        class: Admission,
        space: Option<SpaceId>,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        if let Some(reason) = &self.refused {
            return Err(LoaderEngineError::Unavailable(reason.clone()));
        }
        let ticket = self.admit(class)?;
        let (reply, answer) = oneshot::channel();
        self.jobs
            .send(Job {
                request,
                space,
                reply,
                ticket,
            })
            .map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }
}

#[async_trait]
impl LoaderEngine for QuickJsLoaderEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.submit(Admission::RunLoader, None, request).await
    }

    async fn run_in(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.submit(Admission::RunLoader, Some(space), request)
            .await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.submit(Admission::Scheduled, Some(space), request)
            .await
    }

    fn list_sources(&self) -> SourceCatalog {
        self.sources.list_sources()
    }
}

/// A worker thread and its runtime, serving one run at a time.
struct Worker {
    requests: mpsc::Sender<WorkerRequest>,
    outputs: Receiver<WorkerOutput>,
    /// Set when the worker's thread ends, however it ends.
    ended: Arc<AtomicBool>,
}

/// Marks its worker ended when dropped, so on unwinding too.
struct EndMark(Arc<AtomicBool>);

impl Drop for EndMark {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

fn spawn_worker(limits: LoaderLimits, sources: Arc<dyn CliSources>) -> Result<Worker, String> {
    let (requests, inbox) = mpsc::channel();
    let (answers, outputs) = mpsc::channel();
    let ended = Arc::new(AtomicBool::new(false));
    let marker = EndMark(Arc::clone(&ended));
    std::thread::Builder::new()
        .name("combined-loader-run".into())
        .stack_size(ENGINE_STACK_BYTES)
        .spawn(move || {
            let _marker = marker;
            loader_isolate::work(limits, &sources, &inbox, &answers);
        })
        .map_err(|error| format!("cannot start a loader worker: {error}"))?;
    Ok(Worker {
        requests,
        outputs,
        ended,
    })
}

/// Runs on the `combined-loader` thread: hands each job to the worker in order and waits for it
/// up to the time limit plus the grace. A worker still busy then is stuck in native code the
/// deadline can't interrupt: its caller is answered `time_limit`, the worker is given up (no
/// thread can be stopped safely; it ends when its call returns, and its runtime is never used
/// again) and a fresh worker serves the next run. While more than [`ABANDONED_WORKERS_MAX`]
/// given-up workers are still running, runs are answered `Unavailable`. A job's ticket is
/// dropped before its reply is sent, so a caller that hears back finds its place free.
fn supervise(
    limits: LoaderLimits,
    sources: &Arc<dyn CliSources>,
    jobs: &Receiver<Job>,
    wall: &dyn WallClock,
) {
    let wait = limits.time_limit.saturating_add(limits.grace);
    let mut live: Option<Worker> = None;
    let mut given_up: Vec<Arc<AtomicBool>> = Vec::new();
    while let Ok(job) = jobs.recv() {
        let Job {
            request,
            space,
            reply,
            ticket,
        } = job;
        given_up.retain(|ended| !ended.load(Ordering::SeqCst));
        let worker = match live.take() {
            Some(worker) => Ok(worker),
            None if given_up.len() > ABANDONED_WORKERS_MAX => Err(STUCK.to_owned()),
            None => spawn_worker(limits, Arc::clone(sources)),
        };
        let answer = match worker {
            Err(reason) => Err(LoaderEngineError::Unavailable(reason)),
            Ok(worker) => {
                if worker
                    .requests
                    .send(WorkerRequest { request, space })
                    .is_err()
                {
                    Err(stopped())
                } else {
                    match worker.outputs.recv_timeout(wait) {
                        Ok(answer) => {
                            live = Some(worker);
                            answer
                        }
                        Err(RecvTimeoutError::Timeout) => {
                            given_up.push(Arc::clone(&worker.ended));
                            Ok((
                                failed(RunErrorCode::TimeLimit, abandoned_summary(&limits), None),
                                Trace::new(),
                            ))
                        }
                        Err(RecvTimeoutError::Disconnected) => Err(stopped()),
                    }
                }
            }
        };
        let answer = answer.map(|(output, trace)| LoaderRun {
            output,
            trace,
            finished_ms: wall.now_unix_ms(),
        });
        drop(ticket);
        let _ = reply.send(answer);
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
    NeverSettled(Stage),
    NotAFunction,
}

/// Whether the isolate's runtime may serve the next run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Ending {
    Keep,
    Discard,
}

fn failed(code: RunErrorCode, summary: String, loader_message: Option<String>) -> LoaderOutput {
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

fn time_limit_summary(limits: &LoaderLimits) -> String {
    format!(
        "the loader ran past the time limit ({:?}) and was stopped",
        limits.time_limit
    )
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
        Raw::Threw(_, caught) => {
            caught.thrown_null
                || heap_near_limit
                || caught.message.as_deref() == Some("out of memory")
        }
        Raw::NeverSettled(_) => heap_near_limit,
        _ => false,
    };
    if out_of_memory {
        let summary = format!(
            "the loader needed more than the {}-byte memory limit and was stopped",
            limits.memory_limit
        );
        return (
            failed(RunErrorCode::MemoryLimit, summary, None),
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
        Raw::NeverSettled(Stage::Load) => (
            failed(
                RunErrorCode::LoaderError,
                "the loader module's top-level await never settled".to_owned(),
                None,
            ),
            Ending::Keep,
        ),
        Raw::NeverSettled(_) => (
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

    use super::super::loader_isolate::native_stall;
    use super::super::serial;
    use super::*;

    /// The loader `export default async function load(ctx) { <body> }`.
    fn loader(body: &str) -> LoaderRequest {
        LoaderRequest {
            source: format!("export default async function load(ctx) {{ {body} }}"),
            params: "{}".to_owned(),
            allowed_cli: None,
        }
    }

    /// A run stuck in native code the deadline can't interrupt is answered `time_limit` after
    /// the grace, the run queued behind it is served by a fresh worker, and the stuck worker's
    /// late result reaches no one. A second stuck worker leaves none to serve: runs are
    /// `Unavailable` until the native calls return, and then they run again.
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
        let good = loader("return [1];");
        let (stuck, next) = block_on(futures::future::join(
            engine.run(stall.clone()),
            engine.run(good.clone()),
        ));
        let stuck = failure(stuck.expect("an answer").output);
        assert_eq!(stuck.code, RunErrorCode::TimeLimit);
        assert_eq!(
            stuck.summary,
            "the loader ran past the time limit (200ms) in native code that can't be interrupted; \
             its run was abandoned and may still be running until that code returns"
        );
        assert_eq!(
            next.expect("an answer").output,
            LoaderOutput::Returned("[1]".to_owned())
        );

        let again = block_on(engine.run(stall)).expect("an answer");
        assert_eq!(failure(again.output).code, RunErrorCode::TimeLimit);
        assert_eq!(
            block_on(engine.run(good.clone())),
            Err(LoaderEngineError::Unavailable(STUCK.to_owned()))
        );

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
            source: String::new(),
            params: "{}".to_owned(),
            allowed_cli: None,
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
    fn five_runs_are_admitted_and_a_sixth_is_busy() {
        let (engine, inbox) = QuickJsLoaderEngine::unserved(limits());
        let mut pending: Vec<_> = (0..5).map(|_| Box::pin(engine.run(request()))).collect();
        for run in &mut pending {
            assert!(run.now_or_never().is_none());
        }
        let sixth = Box::pin(engine.run(request())).now_or_never();
        assert_eq!(
            sixth.expect("a sixth answers at once"),
            Err(LoaderEngineError::Busy { queued: 4 })
        );
        assert_eq!(inbox.try_iter().count(), 5);
    }

    #[test]
    fn a_finished_run_frees_its_place() {
        let (engine, inbox) = QuickJsLoaderEngine::unserved(limits());
        let mut pending: Vec<_> = (0..5).map(|_| Box::pin(engine.run(request()))).collect();
        for run in &mut pending {
            assert!(run.now_or_never().is_none());
        }
        let mut jobs: Vec<Job> = inbox.try_iter().collect();
        let first = jobs.remove(0);
        drop(first.ticket);
        let mut sixth = Box::pin(engine.run(request()));
        assert!((&mut sixth).now_or_never().is_none());
        let seventh = Box::pin(engine.run(request())).now_or_never();
        assert_eq!(
            seventh.expect("a seventh answers at once"),
            Err(LoaderEngineError::Busy { queued: 4 })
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
            (Raw::NeverSettled(Stage::Run), true),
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
                Raw::NeverSettled(Stage::Load),
                "the loader module's top-level await never settled",
            ),
            (
                Raw::NeverSettled(Stage::Run),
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
}

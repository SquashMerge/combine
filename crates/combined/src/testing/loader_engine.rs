#![cfg(feature = "test-support")]
//! A [`LoaderEngine`] that parks every run until a test finishes it by hand.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use serde_json::{json, Value};
use tokio::sync::oneshot;

use super::FakeWallClock;
use crate::model::SpaceId;
use crate::ports::{
    LoaderEngine, LoaderEngineError, LoaderEvents, LoaderOutput, LoaderPreflight, LoaderRequest,
    LoaderRun, LoaderView, LoaderViewReceipt, LoaderViewVerdict, RunFence, ScheduledLoaderRequest,
    ScheduledLoaderRun, ScheduledViewOutcome, Trace, TriggerContext,
};
use crate::wiring::loader;

/// How long [`HeldLoaderEngine::wait_for_runs`] waits.
const WAIT: Duration = Duration::from_secs(10);

/// A run the engine is holding, or held.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeldRun {
    /// The space the run was made in; none for a plain `run`.
    pub space: Option<SpaceId>,
    pub request: LoaderRequest,
    /// True for `run_scheduled`.
    pub scheduled: bool,
}

struct Slot {
    held: HeldRun,
    /// A scheduled run's fence.
    fence: Option<RunFence>,
    answer: Option<oneshot::Sender<Answer>>,
    finished: bool,
}

struct Answer {
    run: Result<LoaderRun, LoaderEngineError>,
    check_view: bool,
}

struct Shared {
    slots: Mutex<Vec<Slot>>,
    arrived: Condvar,
    checker: OnceLock<Arc<dyn LoaderEngine>>,
}

/// An engine whose `run`, `run_in` and `run_scheduled` park until [`HeldLoaderEngine::finish`].
#[derive(Clone)]
pub struct HeldLoaderEngine {
    shared: Arc<Shared>,
}

impl Default for HeldLoaderEngine {
    fn default() -> Self {
        HeldLoaderEngine::new()
    }
}

impl HeldLoaderEngine {
    pub fn new() -> HeldLoaderEngine {
        HeldLoaderEngine {
            shared: Arc::new(Shared {
                slots: Mutex::new(Vec::new()),
                arrived: Condvar::new(),
                checker: OnceLock::new(),
            }),
        }
    }

    fn slots(&self) -> MutexGuard<'_, Vec<Slot>> {
        self.shared
            .slots
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The run the engine answers for a loader that returned `text`, with an empty trace.
    pub fn returned(text: &str, finished_ms: u64) -> LoaderRun {
        LoaderRun {
            output: LoaderOutput::Returned(text.to_owned()),
            trace: Trace::new(),
            finished_ms,
            stream: None,
        }
    }

    /// Waits up to ten seconds for `n` runs to have arrived; whether they did.
    pub fn wait_for_runs(&self, n: usize) -> bool {
        let guard = self.slots();
        let (guard, _) = self
            .shared
            .arrived
            .wait_timeout_while(guard, WAIT, |slots| slots.len() < n)
            .unwrap_or_else(PoisonError::into_inner);
        guard.len() >= n
    }

    /// How many runs have arrived.
    pub fn runs(&self) -> usize {
        self.slots().len()
    }

    /// The `i`th run to arrive, from 0.
    pub fn run(&self, i: usize) -> HeldRun {
        match self.slots().get(i) {
            Some(slot) => slot.held.clone(),
            None => panic!("run {i} hasn't arrived"),
        }
    }

    /// Whether the `i`th run's fence was cancelled; false for a run with none.
    pub fn cancelled(&self, i: usize) -> bool {
        match self.slots().get(i) {
            Some(slot) => slot.fence.as_ref().is_some_and(RunFence::is_cancelled),
            None => panic!("run {i} hasn't arrived"),
        }
    }

    /// Answers the `i`th run. A second answer panics.
    pub fn finish(&self, i: usize, answer: Result<LoaderRun, LoaderEngineError>) {
        self.answer(
            i,
            Answer {
                run: answer,
                check_view: true,
            },
        );
    }

    /// Answers without a receipt even if preflight prepared the result.
    pub fn finish_unchecked(&self, i: usize, run: LoaderRun) {
        self.answer(
            i,
            Answer {
                run: Ok(run),
                check_view: false,
            },
        );
    }

    fn answer(&self, i: usize, answer: Answer) {
        let sender = {
            let mut slots = self.slots();
            let Some(slot) = slots.get_mut(i) else {
                panic!("run {i} hasn't arrived");
            };
            assert!(!slot.finished, "run {i} was finished twice");
            slot.finished = true;
            slot.answer.take()
        };
        if let Some(sender) = sender {
            let _ = sender.send(answer);
        }
    }

    async fn hold(
        &self,
        space: Option<SpaceId>,
        request: LoaderRequest,
        fence: Option<RunFence>,
    ) -> Result<Answer, LoaderEngineError> {
        let scheduled = fence.is_some();
        let (sender, receiver) = oneshot::channel();
        {
            let mut slots = self.slots();
            slots.push(Slot {
                held: HeldRun {
                    space,
                    request,
                    scheduled,
                },
                fence,
                answer: Some(sender),
                finished: false,
            });
        }
        self.shared.arrived.notify_all();
        receiver
            .await
            .map_err(|_| LoaderEngineError::Unavailable("the run was dropped".into()))
    }

    async fn check_returned(
        &self,
        space: SpaceId,
        mut request: LoaderRequest,
        view: LoaderView,
        mut run: LoaderRun,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        let LoaderOutput::Returned(text) = &run.output else {
            return Ok(ScheduledLoaderRun::ordinary(run));
        };
        let view_json = Arc::clone(&view.view_json);
        let now_ms = view.now_ms;
        let (shape, key) = view.prepare(&run);
        let verdict = if shape == LoaderPreflight::Refused {
            run.stream = None;
            LoaderViewVerdict::PreflightRefused
        } else {
            // Replay the scripted JSON as data through the bounded worker checker. The
            // scripted run keeps its own exact text, trace, time and provisional stream.
            request.source = "export default (ctx) => ctx.event.result;".into();
            request.events = LoaderEvents {
                trigger: Some(TriggerContext {
                    topic: "test.replay".into(),
                    envelope: format!(r#"{{"result":{text}}}"#).into(),
                    coalesced: 0,
                }),
                ..LoaderEvents::default()
            };
            request.stream_mode = crate::ports::StreamMode::Off;
            let engine = self
                .shared
                .checker
                .get_or_init(|| loader::build(Default::default(), Arc::new(FakeWallClock::new(0))));
            let (view, replay_key) = LoaderView::new(view_json, now_ms, move |_| shape);
            let replay = engine
                .run_scheduled(
                    space,
                    ScheduledLoaderRequest {
                        loader: request,
                        view: Some(view),
                        emission: None,
                    },
                    RunFence::new(),
                )
                .await?;
            let (checked, outcome) = replay.into_parts();
            match outcome {
                ScheduledViewOutcome::Checked(receipt) => match receipt.verdict_for(&replay_key) {
                    Some(LoaderViewVerdict::Passed) => LoaderViewVerdict::Passed,
                    Some(LoaderViewVerdict::ViewRefused) => {
                        run.output = checked.output;
                        run.stream = None;
                        LoaderViewVerdict::ViewRefused
                    }
                    _ => {
                        return Ok(ScheduledLoaderRun::new(
                            run,
                            ScheduledViewOutcome::Unavailable,
                        ))
                    }
                },
                other => {
                    run.output = checked.output;
                    run.stream = None;
                    return Ok(ScheduledLoaderRun::new(run, other));
                }
            }
        };
        let receipt = LoaderViewReceipt::new(key, verdict);
        Ok(ScheduledLoaderRun::new(
            run,
            ScheduledViewOutcome::Checked(receipt),
        ))
    }
}

#[async_trait]
impl LoaderEngine for HeldLoaderEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.hold(None, request, None).await?.run
    }

    async fn run_in(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.hold(Some(space), request, None).await?.run
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        let answer = self
            .hold(Some(space.clone()), request.loader.clone(), Some(fence))
            .await?;
        let run = answer.run?;
        match request.view {
            Some(view) if answer.check_view => {
                self.check_returned(space, request.loader, view, run).await
            }
            view => {
                if let Some(view) = view.filter(|_| matches!(run.output, LoaderOutput::Returned(_)))
                {
                    view.prepare(&run);
                }
                Ok(ScheduledLoaderRun::ordinary(run))
            }
        }
    }
}

#[derive(Default)]
struct LinesState {
    held: bool,
    failing: bool,
    echoing: bool,
    batches: Vec<String>,
}

/// The stream lane of a test server: `run_lines` maps each `{at,text}` line to
/// `{at,text,level:"info"}`, and can be held or made to fail. One that echoes returns the text of
/// the newest line as it is instead, for a chart's or a table's records. Every other run is unavailable.
#[derive(Clone, Default)]
pub struct ScriptedLinesEngine {
    state: Arc<Mutex<LinesState>>,
}

impl ScriptedLinesEngine {
    pub fn new() -> ScriptedLinesEngine {
        ScriptedLinesEngine::default()
    }

    fn lock(&self) -> MutexGuard<'_, LinesState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Parks every lines run until [`ScriptedLinesEngine::release`].
    pub fn hold(&self) {
        self.lock().held = true;
    }

    /// Lets the held lines runs, and the later ones, go.
    pub fn release(&self) {
        self.lock().held = false;
    }

    /// Makes every lines run fail with a loader error, or stops doing so.
    pub fn fail(&self, failing: bool) {
        self.lock().failing = failing;
    }

    /// Makes every lines run return its newest line's text as the loader's own JSON.
    pub fn echo(&self) {
        self.lock().echoing = true;
    }

    /// The `lines` text of every lines run that arrived, in order.
    pub fn batches(&self) -> Vec<String> {
        self.lock().batches.clone()
    }
}

#[async_trait]
impl LoaderEngine for ScriptedLinesEngine {
    async fn run(&self, _request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable("a lines-only engine".into()))
    }

    async fn run_in(
        &self,
        _space: SpaceId,
        _request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable("a lines-only engine".into()))
    }

    async fn run_scheduled(
        &self,
        _space: SpaceId,
        _request: ScheduledLoaderRequest,
        _fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable("a lines-only engine".into()))
    }

    async fn run_lines(
        &self,
        _request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.lock().batches.push(lines.clone());
        while self.lock().held {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        if self.lock().failing {
            return Err(LoaderEngineError::Unavailable("scripted failure".into()));
        }
        let lines: Vec<Value> = serde_json::from_str(&lines).unwrap_or_default();
        if self.lock().echoing {
            let text = lines.last().and_then(|line| line["text"].as_str());
            return Ok(HeldLoaderEngine::returned(
                text.unwrap_or_default(),
                1_700_000_000_000,
            ));
        }
        let records: Vec<Value> = lines
            .iter()
            .map(|line| json!({"at": line["at"], "text": line["text"], "level": "info"}))
            .collect();
        Ok(HeldLoaderEngine::returned(
            &Value::Array(records).to_string(),
            1_700_000_000_000,
        ))
    }
}

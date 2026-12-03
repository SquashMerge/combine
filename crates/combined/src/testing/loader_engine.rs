#![cfg(feature = "test-support")]
//! A [`LoaderEngine`] that parks every run until a test finishes it by hand.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use async_trait::async_trait;
use tokio::sync::oneshot;

use crate::model::SpaceId;
use crate::ports::{
    LoaderEngine, LoaderEngineError, LoaderOutput, LoaderRequest, LoaderRun, RunFence, Trace,
};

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
    answer: Option<oneshot::Sender<Result<LoaderRun, LoaderEngineError>>>,
    finished: bool,
}

struct Shared {
    slots: Mutex<Vec<Slot>>,
    arrived: Condvar,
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
    ) -> Result<LoaderRun, LoaderEngineError> {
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
            .unwrap_or_else(|_| Err(LoaderEngineError::Unavailable("the run was dropped".into())))
    }
}

#[async_trait]
impl LoaderEngine for HeldLoaderEngine {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.hold(None, request, None).await
    }

    async fn run_in(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.hold(Some(space), request, None).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: LoaderRequest,
        fence: RunFence,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.hold(Some(space), request, Some(fence)).await
    }
}

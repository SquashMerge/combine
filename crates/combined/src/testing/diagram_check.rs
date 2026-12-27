#![cfg(feature = "test-support")]
//! A scripted [`DiagramCheck`], for tests of what runs on top of validation. It applies no caps
//! and reads no clock. Only a held block has a thread, which waits for its hold.

use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{mpsc, Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use tokio::sync::watch;

use crate::ports::{
    BlockAnswer, BlockCheck, BlockReply, DiagramCheck, DiagramCheckError, DiagramVerdict,
};

/// The SVG a scripted block is drawn as, unless the test says otherwise.
const BLOCK_SVG_CHARS: usize = 1_000;

/// What a scripted check answers.
pub type FakeAnswer = Result<DiagramVerdict, DiagramCheckError>;

struct FakeState {
    default: FakeAnswer,
    answers: HashMap<String, FakeAnswer>,
    holds: HashMap<String, watch::Receiver<bool>>,
    calls: Vec<String>,
    blocks: Vec<BlockCheck>,
    block_svg_chars: usize,
}

/// A [`DiagramCheck`] that answers from a script and records what it was asked.
pub struct FakeDiagramCheck {
    state: Mutex<FakeState>,
    in_flight: AtomicUsize,
    peak_in_flight: AtomicUsize,
}

/// Counts one check as in flight until it is dropped.
struct InFlight<'a>(&'a AtomicUsize);

impl Drop for InFlight<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::SeqCst);
    }
}

impl Default for FakeDiagramCheck {
    fn default() -> Self {
        FakeDiagramCheck::new()
    }
}

impl FakeDiagramCheck {
    /// Answers every check `Ok(Validated)` until scripted otherwise.
    pub fn new() -> FakeDiagramCheck {
        FakeDiagramCheck {
            state: Mutex::new(FakeState {
                default: Ok(DiagramVerdict::Validated),
                answers: HashMap::new(),
                holds: HashMap::new(),
                calls: Vec::new(),
                blocks: Vec::new(),
                block_svg_chars: BLOCK_SVG_CHARS,
            }),
            in_flight: AtomicUsize::new(0),
            peak_in_flight: AtomicUsize::new(0),
        }
    }

    fn state(&self) -> MutexGuard<'_, FakeState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The answer for every source without its own.
    pub fn answer_all(&self, answer: FakeAnswer) {
        self.state().default = answer;
    }

    /// The answer for checks of exactly `source`.
    pub fn answer(&self, source: &str, answer: FakeAnswer) {
        self.state().answers.insert(source.to_owned(), answer);
    }

    /// Checks of `source` wait until the returned hold is released or dropped.
    pub fn hold(&self, source: &str) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.state().holds.insert(source.to_owned(), receiver);
        hold
    }

    /// Blocks that can be drawn are drawn as this much SVG.
    pub fn draw_blocks_as(&self, svg_chars: usize) {
        self.state().block_svg_chars = svg_chars;
    }

    /// Every block checked so far, in call order. They aren't among [`FakeDiagramCheck::calls`].
    pub fn blocks(&self) -> Vec<BlockCheck> {
        self.state().blocks.clone()
    }

    /// Every source checked so far, in call order.
    pub fn calls(&self) -> Vec<String> {
        self.state().calls.clone()
    }

    /// How many checks have started and not yet answered.
    pub fn in_flight(&self) -> usize {
        self.in_flight.load(Ordering::SeqCst)
    }

    /// The most checks that were in flight at once.
    pub fn peak_in_flight(&self) -> usize {
        self.peak_in_flight.load(Ordering::SeqCst)
    }
}

/// Keeps checks of one source, or the fake backend's sends, waiting. Releasing or dropping it
/// lets them go.
pub struct FakeHold {
    released: watch::Sender<bool>,
}

impl FakeHold {
    /// A hold and the receiver that sees its release.
    pub(crate) fn pair() -> (FakeHold, watch::Receiver<bool>) {
        let (released, receiver) = watch::channel(false);
        (FakeHold { released }, receiver)
    }

    /// Lets the held checks answer.
    pub fn release(self) {
        self.released.send_replace(true);
    }
}

impl Drop for FakeHold {
    fn drop(&mut self) {
        self.released.send_replace(true);
    }
}

#[async_trait]
impl DiagramCheck for FakeDiagramCheck {
    async fn check(&self, source: &str) -> FakeAnswer {
        let hold = {
            let mut state = self.state();
            state.calls.push(source.to_owned());
            state.holds.get(source).cloned()
        };
        let now = self.in_flight.fetch_add(1, Ordering::SeqCst) + 1;
        self.peak_in_flight.fetch_max(now, Ordering::SeqCst);
        let _counted = InFlight(&self.in_flight);
        if let Some(mut released) = hold {
            // `Ok`: the hold was released. `Err`: its sender is gone, which only happens once
            // the hold is dropped, so that releases the check too.
            match released.wait_for(|released| *released).await {
                Ok(_) | Err(_) => {}
            }
        }
        let state = self.state();
        state.answers.get(source).unwrap_or(&state.default).clone()
    }

    fn check_block(&self, block: BlockCheck) -> BlockReply {
        let (reply, answer) = mpsc::channel();
        let mut state = self.state();
        let svg_chars = state.block_svg_chars;
        let scripted = state.answers.get(&block.source).unwrap_or(&state.default);
        let scripted = scripted.clone().map(|verdict| match verdict {
            DiagramVerdict::Validated | DiagramVerdict::ValidatedParserOnly => {
                BlockAnswer::Drawn { svg_chars }
            }
            DiagramVerdict::Failed(failure) => BlockAnswer::Failed(failure),
        });
        let hold = state.holds.get(&block.source).cloned();
        state.blocks.push(block);
        match hold {
            None => drop(reply.send(scripted)),
            Some(mut released) => drop(std::thread::spawn(move || {
                let _ = futures::executor::block_on(released.wait_for(|released| *released));
                let _ = reply.send(scripted);
            })),
        }
        answer
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::ports::{DiagramFailure, FailureCode};

    fn failure() -> DiagramVerdict {
        DiagramVerdict::Failed(DiagramFailure {
            code: FailureCode::Syntax,
            message: "bad".into(),
            line: Some(1),
            column: Some(2),
            snippet: None,
        })
    }

    async fn settle() {
        for _ in 0..16 {
            tokio::task::yield_now().await;
        }
    }

    #[tokio::test]
    async fn answers_validated_by_default() {
        let fake = FakeDiagramCheck::new();
        assert_eq!(fake.check("a").await, Ok(DiagramVerdict::Validated));
        assert_eq!(
            FakeDiagramCheck::default().check("b").await,
            Ok(DiagramVerdict::Validated)
        );
    }

    #[tokio::test]
    async fn answer_all_scripts_every_check() {
        let fake = FakeDiagramCheck::new();
        fake.answer_all(Ok(failure()));
        assert_eq!(fake.check("a").await, Ok(failure()));
        assert_eq!(fake.check("b").await, Ok(failure()));
        fake.answer_all(Ok(DiagramVerdict::ValidatedParserOnly));
        assert_eq!(
            fake.check("a").await,
            Ok(DiagramVerdict::ValidatedParserOnly)
        );
    }

    #[tokio::test]
    async fn a_source_answer_overrides_answer_all() {
        let fake = FakeDiagramCheck::new();
        fake.answer_all(Ok(DiagramVerdict::ValidatedParserOnly));
        fake.answer("bad", Ok(failure()));
        assert_eq!(fake.check("bad").await, Ok(failure()));
        assert_eq!(
            fake.check("other").await,
            Ok(DiagramVerdict::ValidatedParserOnly)
        );
    }

    #[tokio::test]
    async fn scripts_both_errors() {
        let fake = FakeDiagramCheck::new();
        let unavailable = DiagramCheckError::Unavailable("the engine thread has stopped".into());
        let no_verdict = DiagramCheckError::NoVerdict("TypeError: boom".into());
        fake.answer("down", Err(unavailable.clone()));
        fake.answer_all(Err(no_verdict.clone()));
        assert_eq!(fake.check("down").await, Err(unavailable));
        assert_eq!(fake.check("other").await, Err(no_verdict));
    }

    #[tokio::test]
    async fn records_checked_sources_in_order() {
        let fake = FakeDiagramCheck::new();
        assert!(fake.calls().is_empty());
        for source in ["b", "a", "b"] {
            let _ = fake.check(source).await;
        }
        assert_eq!(fake.calls(), ["b", "a", "b"]);
    }

    #[tokio::test]
    async fn a_held_check_waits_until_released() {
        let fake = Arc::new(FakeDiagramCheck::new());
        fake.answer("slow", Ok(failure()));
        let hold = fake.hold("slow");
        let task = tokio::spawn({
            let fake = fake.clone();
            async move { fake.check("slow").await }
        });
        settle().await;
        assert_eq!(fake.calls(), ["slow"]);
        assert!(!task.is_finished());
        assert_eq!(fake.check("fast").await, Ok(DiagramVerdict::Validated));
        hold.release();
        settle().await;
        assert!(task.is_finished());
        assert_eq!(task.await.unwrap(), Ok(failure()));
    }

    #[tokio::test]
    async fn counts_checks_in_flight_and_their_peak() {
        let fake = Arc::new(FakeDiagramCheck::new());
        assert_eq!((fake.in_flight(), fake.peak_in_flight()), (0, 0));
        let hold = fake.hold("slow");
        let tasks: Vec<_> = (0..2)
            .map(|_| {
                let fake = fake.clone();
                tokio::spawn(async move { fake.check("slow").await })
            })
            .collect();
        settle().await;
        assert_eq!((fake.in_flight(), fake.peak_in_flight()), (2, 2));
        assert_eq!(fake.check("fast").await, Ok(DiagramVerdict::Validated));
        assert_eq!((fake.in_flight(), fake.peak_in_flight()), (2, 3));
        hold.release();
        for task in tasks {
            let _ = task.await;
        }
        assert_eq!((fake.in_flight(), fake.peak_in_flight()), (0, 3));
    }

    #[tokio::test]
    async fn a_dropped_hold_releases() {
        let fake = Arc::new(FakeDiagramCheck::new());
        fake.answer("slow", Ok(failure()));
        let hold = fake.hold("slow");
        let task = tokio::spawn({
            let fake = fake.clone();
            async move { fake.check("slow").await }
        });
        settle().await;
        assert_eq!(fake.calls(), ["slow"]);
        assert!(!task.is_finished());
        drop(hold);
        settle().await;
        assert!(task.is_finished());
        assert_eq!(task.await.unwrap(), Ok(failure()));
    }
}

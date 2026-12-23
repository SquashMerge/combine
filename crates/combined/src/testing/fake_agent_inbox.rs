#![cfg(feature = "test-support")]
//! An [`AgentInbox`] a test scripts: what its checks and deliveries answer, holds on both, and
//! a record of what it was asked.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use tokio::sync::watch;

use super::{FakeHold, FakePromptEnd};
use crate::model::{AgentSession, Foreground, InboxTarget};
use crate::ports::{AgentInbox, InboxOutcome, NoInbox, SessionFacts};

/// A check the fake was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCheck {
    pub session: AgentSession,
    pub foreground: Option<Foreground>,
}

/// A delivery the fake was asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeDelivery {
    pub session: AgentSession,
    pub foreground: Option<Foreground>,
    pub text: String,
    pub end: FakePromptEnd,
}

struct Script {
    check: Result<SessionFacts, NoInbox>,
    outcome: InboxOutcome,
    check_hold: Option<watch::Receiver<bool>>,
    delivery_hold: Option<watch::Receiver<bool>>,
    checks: Vec<FakeCheck>,
    deliveries: Vec<FakeDelivery>,
}

/// Until a test says otherwise, every check succeeds and every delivery is `Written`.
pub struct FakeAgentInbox {
    script: Mutex<Script>,
}

/// Marks a delivery `Cancelled` if its future is dropped before it answers.
struct DeliveryEnd<'a> {
    inbox: &'a FakeAgentInbox,
    index: usize,
    answered: bool,
}

impl Drop for DeliveryEnd<'_> {
    fn drop(&mut self) {
        if !self.answered {
            self.inbox.script().deliveries[self.index].end = FakePromptEnd::Cancelled;
        }
    }
}

async fn released(hold: Option<watch::Receiver<bool>>) {
    if let Some(mut hold) = hold {
        // `Err` means the hold was dropped, which releases the call too.
        match hold.wait_for(|released| *released).await {
            Ok(_) | Err(_) => {}
        }
    }
}

impl Default for FakeAgentInbox {
    fn default() -> Self {
        FakeAgentInbox::new()
    }
}

impl FakeAgentInbox {
    pub fn new() -> FakeAgentInbox {
        FakeAgentInbox {
            script: Mutex::new(Script {
                check: Ok(SessionFacts::default()),
                outcome: InboxOutcome::Written,
                check_hold: None,
                delivery_hold: None,
                checks: Vec::new(),
                deliveries: Vec::new(),
            }),
        }
    }

    fn script(&self) -> MutexGuard<'_, Script> {
        self.script.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Every later check answers `answer`.
    pub fn answer_checks(&self, answer: Result<SessionFacts, NoInbox>) {
        self.script().check = answer;
    }

    /// Every later delivery comes to `outcome`.
    pub fn answer_deliveries(&self, outcome: InboxOutcome) {
        self.script().outcome = outcome;
    }

    /// Every later check waits until the hold is released or dropped.
    pub fn hold_checks(&self) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.script().check_hold = Some(receiver);
        hold
    }

    /// As [`FakeAgentInbox::hold_checks`], with the number of checks asked for before the hold:
    /// any check after those waits on it.
    pub fn hold_checks_counted(&self) -> (FakeHold, usize) {
        let (hold, receiver) = FakeHold::pair();
        let mut script = self.script();
        script.check_hold = Some(receiver);
        (hold, script.checks.len())
    }

    /// Every later delivery waits until the hold is released or dropped.
    pub fn hold_deliveries(&self) -> FakeHold {
        let (hold, receiver) = FakeHold::pair();
        self.script().delivery_hold = Some(receiver);
        hold
    }

    pub fn checks(&self) -> Vec<FakeCheck> {
        self.script().checks.clone()
    }

    pub fn deliveries(&self) -> Vec<FakeDelivery> {
        self.script().deliveries.clone()
    }
}

#[async_trait]
impl AgentInbox for FakeAgentInbox {
    async fn check(&self, to: &InboxTarget) -> Result<SessionFacts, NoInbox> {
        let (answer, hold) = {
            let mut script = self.script();
            script.checks.push(FakeCheck {
                session: to.session.clone(),
                foreground: to.foreground.clone(),
            });
            (script.check.clone(), script.check_hold.clone())
        };
        released(hold).await;
        answer
    }

    async fn deliver(&self, to: &InboxTarget, text: &str) -> InboxOutcome {
        let (index, outcome, hold) = {
            let mut script = self.script();
            script.deliveries.push(FakeDelivery {
                session: to.session.clone(),
                foreground: to.foreground.clone(),
                text: text.to_owned(),
                end: FakePromptEnd::Waiting,
            });
            let index = script.deliveries.len() - 1;
            (index, script.outcome.clone(), script.delivery_hold.clone())
        };
        let mut end = DeliveryEnd {
            inbox: self,
            index,
            answered: false,
        };
        released(hold).await;
        end.answered = true;
        self.script().deliveries[index].end = FakePromptEnd::Answered;
        outcome
    }
}

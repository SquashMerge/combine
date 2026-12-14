//! Sticky, async cancellation for MCP work, with an optional deadline bound. The broker's
//! fetches and the runners' own stop and retire signals use it; core sees a fetch's sender only
//! through the [`McpCancelHandle`] port, and a runner sees an execution's receiver through
//! [`McpCancelSignal`].

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

use crate::ports::{McpCancelHandle, McpCancelSignal};

/// A sticky, async cancellation signal. Dropping all senders also cancels.
#[derive(Clone)]
pub struct McpCancel(Source);

#[derive(Clone)]
enum Source {
    Channel(watch::Receiver<CancelState>),
    /// An execution's signal as the runner port hands it over.
    Port(Arc<dyn McpCancelSignal>),
}

#[derive(Clone)]
pub struct McpCancelSender(watch::Sender<CancelState>);

#[derive(Clone, Copy, PartialEq, Eq)]
enum CancelState {
    Open,
    Until(Instant),
    Cancelled(Instant),
}

impl CancelState {
    fn elapsed(self) -> bool {
        match self {
            Self::Open => false,
            Self::Until(deadline) => Instant::now() >= deadline,
            Self::Cancelled(_) => true,
        }
    }
}

impl McpCancelSender {
    pub fn cancel(&self) {
        self.0.send_if_modified(|state| {
            let now = Instant::now();
            let at = match *state {
                CancelState::Cancelled(_) => return false,
                CancelState::Open => now,
                CancelState::Until(deadline) => deadline.min(now),
            };
            *state = CancelState::Cancelled(at);
            true
        });
    }

    /// Bound a fetch by its last live waiter's deadline. An elapsed fetch cannot
    /// be revived by a caller that reaches it before the owner polls cancellation.
    pub fn set_deadline_at(&self, deadline: Instant) -> bool {
        let mut accepted = false;
        self.0.send_if_modified(|state| {
            if state.elapsed() {
                return false;
            }
            accepted = true;
            let next = CancelState::Until(deadline);
            if *state == next {
                return false;
            }
            *state = next;
            true
        });
        accepted
    }
}

impl McpCancelHandle for McpCancelSender {
    fn cancel(&self) {
        McpCancelSender::cancel(self);
    }

    fn set_deadline(&self, left: Duration) -> bool {
        self.set_deadline_at(Instant::now() + left)
    }
}

impl McpCancel {
    pub fn channel() -> (McpCancelSender, Self) {
        let (sender, receiver) = watch::channel(CancelState::Open);
        (McpCancelSender(sender), Self(Source::Channel(receiver)))
    }

    /// The runner's view of an execution's signal.
    pub fn from_signal(signal: Arc<dyn McpCancelSignal>) -> Self {
        Self(Source::Port(signal))
    }

    pub fn is_cancelled(&self) -> bool {
        match &self.0 {
            Source::Channel(receiver) => {
                receiver.borrow().elapsed() || receiver.has_changed().is_err()
            }
            Source::Port(signal) => signal.is_cancelled(),
        }
    }

    pub fn cancelled_by(&self, deadline: Instant) -> bool {
        match &self.0 {
            Source::Channel(receiver) => match *receiver.borrow() {
                CancelState::Until(at) | CancelState::Cancelled(at) => at <= deadline,
                CancelState::Open => false,
            },
            Source::Port(signal) => {
                signal.cancelled_by(Instant::now().saturating_duration_since(deadline))
            }
        }
    }

    pub async fn cancelled(&self) {
        let mut rx = match &self.0 {
            Source::Channel(receiver) => receiver.clone(),
            Source::Port(signal) => return signal.cancelled().await,
        };
        loop {
            let state = *rx.borrow_and_update();
            match state {
                CancelState::Cancelled(_) => return,
                CancelState::Open => {
                    if rx.changed().await.is_err() {
                        return;
                    }
                }
                CancelState::Until(deadline) => {
                    tokio::select! {
                        biased;
                        result = rx.changed() => {
                            if result.is_err() {
                                return;
                            }
                        }
                        _ = tokio::time::sleep_until(deadline.into()) => {
                            if rx.borrow().elapsed() {
                                return;
                            }
                        }
                    }
                }
            }
        }
    }
}

impl McpCancelSignal for McpCancel {
    fn is_cancelled(&self) -> bool {
        McpCancel::is_cancelled(self)
    }

    fn cancelled_by(&self, overdue: Duration) -> bool {
        match Instant::now().checked_sub(overdue) {
            Some(deadline) => McpCancel::cancelled_by(self, deadline),
            None => false,
        }
    }

    fn cancelled(&self) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(McpCancel::cancelled(self))
    }
}

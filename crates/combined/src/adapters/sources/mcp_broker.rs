//! The broker's MCP calls (SPEC.md, Data sources, `ctx.mcp`): the waits, deadlines and tasks
//! around core's MCP admission. Core keeps the state (approval, the cache and its dedup,
//! backoff, permits and stdio labels) and reads no clock; this adapter reads the time, waits
//! for changes and deadlines, and runs each execution and retirement through the MCP runner.

use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, Instant};

use async_trait::async_trait;
#[cfg(feature = "test-support")]
use tokio::sync::{oneshot, watch};

use super::mcp_cancel::McpCancel;
use crate::core::{
    McpAdmission, McpOutcome, McpRetire, McpStart, McpWaiter, SourceBroker, WeakSourceBroker,
};
use crate::ports::{
    ApprovedMcp, McpAnswer, McpArguments, McpBudget, McpCall, McpDefinition, McpExecution,
    McpFailure, McpSources, McpStdioExecution, McpTool, TraceOutcome,
};

/// [`McpSources`] over a core [`SourceBroker`]. Clones share the broker.
#[derive(Clone)]
pub struct McpBroker {
    broker: SourceBroker,
    clock: Clock,
    #[cfg(feature = "test-support")]
    waits: Arc<watch::Sender<u64>>,
    #[cfg(feature = "test-support")]
    hooks: Arc<Hooks>,
}

/// A started fetch's admission, as a test observes it.
#[cfg(feature = "test-support")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct McpAdmitted {
    /// When it was admitted: its execution timeout starts here.
    pub at: Instant,
    /// When its execution timeout ends.
    pub deadline: Instant,
}

#[cfg(feature = "test-support")]
#[derive(Default)]
struct Hooks {
    admitted: Mutex<Vec<McpAdmitted>>,
    dispatch: Mutex<Option<(oneshot::Sender<()>, oneshot::Receiver<()>)>>,
}

/// The timeline core's MCP admission works on: time since this broker was made.
#[derive(Clone, Copy)]
struct Clock {
    origin: Instant,
}

impl Clock {
    fn now(self) -> Duration {
        self.origin.elapsed()
    }

    fn at(self, time: Duration) -> Instant {
        self.origin + time
    }
}

impl McpBroker {
    pub fn new(broker: &SourceBroker) -> McpBroker {
        McpBroker {
            broker: broker.clone(),
            clock: Clock {
                origin: Instant::now(),
            },
            #[cfg(feature = "test-support")]
            waits: Arc::new(watch::Sender::new(0)),
            #[cfg(feature = "test-support")]
            hooks: Arc::default(),
        }
    }

    /// Every started fetch's admission so far, oldest first.
    #[cfg(feature = "test-support")]
    pub fn admissions(&self) -> Vec<McpAdmitted> {
        self.hooks
            .admitted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// Holds the next started fetch after its admission, before its dispatch to the runner:
    /// the first receiver resolves once it is held, and dropping or sending on the sender lets
    /// it go on.
    #[cfg(feature = "test-support")]
    pub fn hold_dispatch(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (reached, held) = oneshot::channel();
        let (release, released) = oneshot::channel();
        *self
            .hooks
            .dispatch
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some((reached, released));
        (held, release)
    }

    /// Counts the MCP calls that have reached a queue or joined-fetch wait.
    #[cfg(feature = "test-support")]
    pub fn observe_mcp_waits(&self) -> watch::Receiver<u64> {
        self.waits.subscribe()
    }

    fn count_wait(&self) {
        #[cfg(feature = "test-support")]
        self.waits.send_modify(|n| *n += 1);
    }

    /// Runs a started fetch through the runner, and retires a new stdio label's definition
    /// once it is revoked.
    fn start(
        &self,
        mut start: McpStart,
        approved: ApprovedMcp,
        arguments: McpArguments,
        cancel: McpCancel,
    ) {
        if let Some(definition) = start.take_monitor() {
            tokio::spawn(retire_invalid_definition(
                self.broker.downgrade(),
                definition,
            ));
        }
        let clock = self.clock;
        // The execution timeout started at admission; core fences the label's queued stdio
        // callers against this same deadline.
        let deadline = clock.at(start.execution_deadline());
        #[cfg(feature = "test-support")]
        self.hooks
            .admitted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(McpAdmitted {
                at: clock.at(start.admitted_at()),
                deadline,
            });
        #[cfg(feature = "test-support")]
        let hold = self
            .hooks
            .dispatch
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let stdio = start.reservation_id().map(|reservation| {
            let notice = start.timeout_notice();
            McpStdioExecution {
                reservation,
                on_timeout: Box::new(move || notice.notify(&move || clock.now())),
            }
        });
        let cancel: Arc<McpCancel> = Arc::new(cancel);
        let runner = self.broker.mcp_runner();
        tokio::spawn(async move {
            #[cfg(feature = "test-support")]
            if let Some((reached, release)) = hold {
                let _ = reached.send(());
                let _ = release.await;
            }
            // The runner gets exactly what is left of the execution timeout, so its expiry and
            // core's stdio deadline are the same instant. The order below is the runner's own
            // (mcp_runner.rs, `Call::check`): a stdio execution whose timeout ran out before any
            // cancellation is a committed timeout, which goes to the runner overdue so it
            // retires the group the call reserved without writing the call; otherwise a
            // cancellation wins, and an expired execution is a timeout that sends nothing.
            let budget = execution_budget(deadline, Instant::now());
            let dispatch = if !approved.grant().is_current() {
                Err(McpFailure::NotApproved)
            } else if budget.is_expired() && stdio.is_some() && !cancel.cancelled_by(deadline) {
                Ok(budget)
            } else if cancel.is_cancelled() {
                Err(McpFailure::Cancelled)
            } else if budget.is_expired() {
                Err(McpFailure::Timeout)
            } else {
                Ok(budget)
            };
            let result = match dispatch {
                // Never race this future against caller cancellation. The runner receives the
                // signal, but only its return says the worker/group has joined.
                Ok(budget) => {
                    runner
                        .execute(McpExecution {
                            approved,
                            arguments,
                            budget,
                            cancel,
                            stdio,
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            start.finish(result, &move || clock.now());
        });
    }
}

/// An execution timeout that ends at `deadline`, as `now` finds it, to the nanosecond: what is
/// left of it, or how long ago it ran out. It has run out at `deadline` itself.
pub fn execution_budget(deadline: Instant, now: Instant) -> McpBudget {
    match deadline.checked_duration_since(now) {
        Some(left) if !left.is_zero() => McpBudget::Left(left),
        _ => McpBudget::Overdue(now.saturating_duration_since(deadline)),
    }
}

/// A waiter that leaves its fetch when the call stops waiting, however it stops.
struct Leaving {
    waiter: Option<McpWaiter>,
    clock: Clock,
}

impl Leaving {
    fn new(waiter: McpWaiter, clock: Clock) -> Leaving {
        Leaving {
            waiter: Some(waiter),
            clock,
        }
    }

    /// The fetch's outcome, once it has one.
    async fn outcome(&self) -> Result<McpOutcome, McpFailure> {
        let Some(waiter) = &self.waiter else {
            return Err(McpFailure::Failed);
        };
        let mut changed = waiter.listen();
        loop {
            if let Some(outcome) = waiter.outcome() {
                return outcome;
            }
            changed.changed().await;
        }
    }
}

impl Drop for Leaving {
    fn drop(&mut self) {
        if let Some(waiter) = self.waiter.take() {
            let clock = self.clock;
            waiter.leave(&move || clock.now());
        }
    }
}

#[async_trait]
impl McpSources for McpBroker {
    fn approve(&self, tool: &McpTool) -> Result<ApprovedMcp, McpFailure> {
        self.broker.approve_mcp(tool)
    }

    async fn call(&self, call: McpCall) -> Result<McpAnswer, McpFailure> {
        let mut pending = self.broker.mcp_pending(&call, self.clock.now())?;
        let McpCall {
            approved,
            arguments,
            ..
        } = call;
        let grant = approved.grant().clone();
        let deadline = self.clock.at(pending.deadline());
        // Subscribe before checking readiness. A release between checking and polling the
        // wait must be visible both to a queued stdio call and to an HTTP call.
        let mut changed = self.broker.mcp_changes();
        let mut stdio_changed = if pending.is_stdio() {
            self.broker.mcp_runner().stdio_readiness()
        } else {
            None
        };
        let (waiter, outcome) = loop {
            let (sender, cancel) = McpCancel::channel();
            let clock = self.clock;
            match pending.admit(&move || clock.now(), Box::new(sender))? {
                McpAdmission::Cached {
                    compact,
                    fetched_unix_ms,
                } => {
                    let value = serde_json::from_str(&compact).map_err(|_| McpFailure::Failed)?;
                    return grant
                        .try_admit_start(|| McpAnswer {
                            value: Arc::new(value),
                            fetched_unix_ms,
                            outcome: TraceOutcome::Cached,
                        })
                        .ok_or(McpFailure::NotApproved);
                }
                McpAdmission::Joined(waiter) => {
                    break (Leaving::new(waiter, self.clock), TraceOutcome::Shared)
                }
                McpAdmission::Start(waiter, start) => {
                    let waiter = Leaving::new(waiter, self.clock);
                    self.start(start, approved, arguments, cancel);
                    break (waiter, TraceOutcome::Ok);
                }
                McpAdmission::Waiting => {
                    self.count_wait();
                    tokio::select! {
                        biased;
                        _ = grant.revoked() => return Err(McpFailure::NotApproved),
                        _ = tokio::time::sleep_until(deadline.into()) => return Err(McpFailure::Timeout),
                        _ = changed.changed() => {}
                        _ = async {
                            match &mut stdio_changed {
                                Some(changed) => changed.changed().await,
                                None => std::future::pending().await,
                            }
                        } => {}
                    }
                }
            }
        };
        drop(pending);
        self.count_wait();
        let fetched = tokio::select! {
            biased;
            _ = grant.revoked() => return Err(McpFailure::NotApproved),
            _ = tokio::time::sleep_until(deadline.into()) => return Err(McpFailure::Timeout),
            result = waiter.outcome() => result?,
        };
        grant
            .try_admit_start(|| {
                if Instant::now() >= deadline {
                    return Err(McpFailure::Timeout);
                }
                let (value, fetched_unix_ms) = fetched?;
                Ok(McpAnswer {
                    value,
                    fetched_unix_ms,
                    outcome,
                })
            })
            .ok_or(McpFailure::NotApproved)?
    }
}

/// Retires a new stdio label's definition once it is revoked and its label is idle.
async fn retire_invalid_definition(broker: WeakSourceBroker, definition: McpDefinition) {
    definition.revoked().await;
    let Some(broker) = broker.upgrade() else {
        return;
    };
    let mut changed = broker.mcp_changes();
    loop {
        match broker.mcp_retire_step(&definition) {
            McpRetire::Gone => return,
            McpRetire::Ready => break,
            McpRetire::Busy => {}
        }
        changed.changed().await;
    }
    let server = definition.server();
    broker
        .mcp_runner()
        .retire(&server.label, &server.definition_hash)
        .await;
    broker.mcp_retired(&server.label);
}

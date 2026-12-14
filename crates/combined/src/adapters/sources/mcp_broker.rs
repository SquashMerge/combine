//! The broker's MCP calls (SPEC.md, Data sources, `ctx.mcp`): the waits, deadlines and tasks
//! around core's MCP admission. Core keeps the state (approval, the cache and its dedup,
//! backoff, permits and stdio labels) and reads no clock; this adapter reads the time, waits
//! for changes and deadlines, and runs each execution and retirement through the MCP runner.

use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::{Mutex, PoisonError};
use std::time::Instant;

use async_trait::async_trait;
#[cfg(feature = "test-support")]
use tokio::sync::{oneshot, watch};

use super::mcp_cancel::McpCancel;
use super::mcp_time::{mcp_instant, mcp_now};
use crate::core::{
    McpAdmission, McpOutcome, McpRetire, McpStart, McpWaiter, SourceBroker, WeakSourceBroker,
};
use crate::ports::{
    ApprovedMcp, McpAnswer, McpArguments, McpCall, McpDefinition, McpExecution, McpFailure,
    McpSources, McpStdioExecution, McpTool, TraceOutcome,
};

/// [`McpSources`] over a core [`SourceBroker`]. Clones share the broker.
#[derive(Clone)]
pub struct McpBroker {
    broker: SourceBroker,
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
    dispatch: Mutex<Option<Hold>>,
    handoff: Mutex<Option<Hold>>,
}

#[cfg(feature = "test-support")]
type Hold = (oneshot::Sender<()>, oneshot::Receiver<()>);

#[cfg(feature = "test-support")]
fn hold(slot: &Mutex<Option<Hold>>) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
    let (reached, held) = oneshot::channel();
    let (release, released) = oneshot::channel();
    *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some((reached, released));
    (held, release)
}

#[cfg(feature = "test-support")]
async fn wait_at(hold: Option<Hold>) {
    if let Some((reached, release)) = hold {
        let _ = reached.send(());
        let _ = release.await;
    }
}

impl McpBroker {
    pub fn new(broker: &SourceBroker) -> McpBroker {
        McpBroker {
            broker: broker.clone(),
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

    /// Holds the next started fetch after its admission, before the dispatch checks: the first
    /// receiver resolves once it is held, and dropping or sending on the sender lets it go on.
    #[cfg(feature = "test-support")]
    pub fn hold_dispatch(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        hold(&self.hooks.dispatch)
    }

    /// Holds the next fetch the dispatch checks send to the runner, after those checks and
    /// before the runner receives it, as [`McpBroker::hold_dispatch`] does.
    #[cfg(feature = "test-support")]
    pub fn hold_handoff(&self) -> (oneshot::Receiver<()>, oneshot::Sender<()>) {
        hold(&self.hooks.handoff)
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
        // The execution timeout started at admission. Core fences the label's queued stdio
        // callers against this deadline, and the runner gets the same point on the shared MCP
        // timeline, unchanged.
        let execution_deadline = start.execution_deadline();
        let deadline = mcp_instant(execution_deadline);
        #[cfg(feature = "test-support")]
        self.hooks
            .admitted
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push(McpAdmitted {
                at: mcp_instant(start.admitted_at()),
                deadline,
            });
        #[cfg(feature = "test-support")]
        let (dispatch_hold, handoff_hold) = (
            self.hooks
                .dispatch
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
            self.hooks
                .handoff
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .take(),
        );
        let stdio = start.reservation_id().map(|reservation| {
            let notice = start.timeout_notice();
            McpStdioExecution {
                reservation,
                on_timeout: Box::new(move || notice.notify(&mcp_now)),
            }
        });
        let cancel: Arc<McpCancel> = Arc::new(cancel);
        let runner = self.broker.mcp_runner();
        tokio::spawn(async move {
            #[cfg(feature = "test-support")]
            wait_at(dispatch_hold).await;
            // The order below is the runner's own (mcp_runner.rs, `Call::check`), against the
            // same deadline: a stdio execution whose deadline passed before any cancellation is
            // a committed timeout, which goes to the runner so it retires the group the call
            // reserved without writing the call; otherwise a cancellation wins, and an expired
            // execution is a timeout that sends nothing.
            let expired = Instant::now() >= deadline;
            let dispatch = if !approved.grant().is_current() {
                Err(McpFailure::NotApproved)
            } else if expired && stdio.is_some() && !cancel.cancelled_by(deadline) {
                Ok(())
            } else if cancel.is_cancelled() {
                Err(McpFailure::Cancelled)
            } else if expired {
                Err(McpFailure::Timeout)
            } else {
                Ok(())
            };
            let result = match dispatch {
                // Never race this future against caller cancellation. The runner receives the
                // signal, but only its return says the worker/group has joined.
                Ok(()) => {
                    #[cfg(feature = "test-support")]
                    wait_at(handoff_hold).await;
                    runner
                        .execute(McpExecution {
                            approved,
                            arguments,
                            deadline: execution_deadline,
                            cancel,
                            stdio,
                        })
                        .await
                }
                Err(error) => Err(error),
            };
            start.finish(result, &mcp_now);
        });
    }
}

/// A waiter that leaves its fetch when the call stops waiting, however it stops.
struct Leaving {
    waiter: Option<McpWaiter>,
}

impl Leaving {
    fn new(waiter: McpWaiter) -> Leaving {
        Leaving {
            waiter: Some(waiter),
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
            waiter.leave();
        }
    }
}

#[async_trait]
impl McpSources for McpBroker {
    fn approve(&self, tool: &McpTool) -> Result<ApprovedMcp, McpFailure> {
        self.broker.approve_mcp(tool)
    }

    async fn call(&self, call: McpCall) -> Result<McpAnswer, McpFailure> {
        let mut pending = self.broker.mcp_pending(&call, mcp_now())?;
        let McpCall {
            approved,
            arguments,
            ..
        } = call;
        let grant = approved.grant().clone();
        let deadline = mcp_instant(pending.deadline());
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
            match pending.admit(&mcp_now, Box::new(sender))? {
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
                McpAdmission::Joined(waiter) => break (Leaving::new(waiter), TraceOutcome::Shared),
                McpAdmission::Start(waiter, start) => {
                    let waiter = Leaving::new(waiter);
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

//! The broker's MCP calls (SPEC.md, Data sources, `ctx.mcp`): the waits, deadlines and tasks
//! around core's MCP admission. Core keeps the state (approval, the cache and its dedup,
//! backoff, permits and stdio labels) and reads no clock; this adapter reads the time, waits
//! for changes and deadlines, and runs each execution and retirement through the MCP runner.

use std::sync::Arc;
use std::time::{Duration, Instant};

use async_trait::async_trait;
#[cfg(feature = "test-support")]
use tokio::sync::watch;

use super::mcp_cancel::McpCancel;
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
    clock: Clock,
    #[cfg(feature = "test-support")]
    waits: Arc<watch::Sender<u64>>,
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
        }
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
        let stdio = start.reservation_id().map(|reservation| {
            let notice = start.timeout_notice();
            McpStdioExecution {
                reservation,
                on_timeout: Box::new(move || notice.notify(clock.now())),
            }
        });
        let execution = McpExecution {
            timeout_ms: approved.server().timeout_ms,
            approved,
            arguments,
            cancel: Arc::new(cancel),
            stdio,
        };
        let runner = self.broker.mcp_runner();
        tokio::spawn(async move {
            let result = if !execution.approved.grant().is_current() {
                Err(McpFailure::NotApproved)
            } else if execution.stdio.is_none() && execution.cancel.is_cancelled() {
                Err(McpFailure::Cancelled)
            } else {
                // Never race this future against caller cancellation. The runner receives the
                // signal, but only its return says the worker/group has joined.
                runner.execute(execution).await
            };
            start.finish(result, clock.now());
        });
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
            waiter.leave(self.clock.now());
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
            match pending.admit(self.clock.now(), Box::new(sender))? {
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

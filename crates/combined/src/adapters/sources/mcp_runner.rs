//! Composition and shared policy for the two MCP transports.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use async_trait::async_trait;
use rmcp::model::{CallToolRequestParams, CallToolResult};
use serde_json::{json, Value};
use tokio::sync::watch;

use super::mcp_cancel::{McpCancel, McpCancelSender};
use super::{mcp_http, mcp_stdio};
use crate::model::{McpLaunch, McpServer};
use crate::ports::{
    ApprovedMcp, ChangeListener, McpBudget, McpExecution, McpFailure, McpProcessSpawner, McpResult,
    McpRunner, McpStdioReservation, MCP_VALUE_MAX_DEPTH,
};

pub(super) const MESSAGE_MAX: usize = 1_048_576;

pub struct ManagedMcpRunner {
    stdio: Arc<mcp_stdio::Sessions>,
    tasks: Arc<Tasks>,
    #[cfg(feature = "test-support")]
    fixture: Option<mcp_http::HttpsFixture>,
}

impl ManagedMcpRunner {
    /// Construction does not start any process, transport, or task.
    pub fn new(home: Option<PathBuf>, spawner: Arc<dyn McpProcessSpawner>) -> Self {
        Self {
            stdio: Arc::new(mcp_stdio::Sessions::new(home, spawner)),
            tasks: Arc::new(Tasks::new()),
            #[cfg(feature = "test-support")]
            fixture: None,
        }
    }

    #[cfg(feature = "test-support")]
    pub fn with_https_fixture(mut self, fixture: mcp_http::HttpsFixture) -> Self {
        self.fixture = Some(fixture);
        self
    }

    #[cfg(feature = "test-support")]
    pub fn observe_stdio_queue(&self) -> watch::Receiver<u64> {
        self.stdio.observe_queue()
    }

    #[cfg(feature = "test-support")]
    pub fn hold_stdio_promotion(
        &self,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        self.stdio.hold_promotion()
    }
}

#[async_trait]
impl McpRunner for ManagedMcpRunner {
    fn eligible(&self, approved: &ApprovedMcp) -> Result<(), McpFailure> {
        if !approved.grant().is_current() {
            return Err(McpFailure::NotApproved);
        }
        if let McpLaunch::Http { bearer_env, .. } = &approved.server().launch {
            mcp_http::bearer(bearer_env.as_deref())?;
        }
        Ok(())
    }

    fn stdio_readiness(&self) -> Option<ChangeListener> {
        Some(self.stdio.readiness())
    }

    fn reserve_stdio(&self, server: &McpServer) -> Option<McpStdioReservation> {
        self.stdio.reserve(&server.label, &server.definition_hash)
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        // The execution's time counts from here, as a CLI command's counts from its start.
        let now = Instant::now();
        let deadline = match execution.budget {
            McpBudget::Left(left) => now + left,
            McpBudget::Overdue(by) => now.checked_sub(by).unwrap_or(now),
        };
        let cancel = McpCancel::from_signal(Arc::clone(&execution.cancel));
        let active = self.tasks.start().ok_or(McpFailure::Cancelled)?;
        let stop = self.tasks.stop.clone();
        let stdio = Arc::clone(&self.stdio);
        #[cfg(feature = "test-support")]
        let fixture = self.fixture.clone();
        let (ticket, abandoned) = McpCancel::channel();
        let task = tokio::spawn(async move {
            let _active = active;
            let call = Call {
                execution,
                deadline,
                cancel,
                stop,
                abandoned,
            };
            match &call.execution.approved.server().launch {
                McpLaunch::Stdio { .. } => stdio.execute(call).await,
                McpLaunch::Http { .. } => {
                    call.check()?;
                    mcp_http::execute(
                        call,
                        #[cfg(feature = "test-support")]
                        fixture,
                    )
                    .await
                }
            }
        });
        let result = task.await.unwrap_or(Err(McpFailure::Failed));
        drop(ticket);
        result
    }

    async fn retire(&self, label: &str, definition_hash: &str) {
        self.stdio.retire(label, definition_hash).await;
    }

    async fn shutdown(&self) {
        self.tasks.stop_tx.cancel();
        self.tasks.join().await;
        self.stdio.shutdown().await;
    }
}

impl Drop for ManagedMcpRunner {
    fn drop(&mut self) {
        self.tasks.stop_tx.cancel();
    }
}

struct Tasks {
    stop_tx: McpCancelSender,
    stop: McpCancel,
    count: Mutex<usize>,
    idle: watch::Sender<bool>,
}

impl Tasks {
    fn new() -> Self {
        let (stop_tx, stop) = McpCancel::channel();
        Self {
            stop_tx,
            stop,
            count: Mutex::new(0),
            idle: watch::Sender::new(true),
        }
    }

    fn start(self: &Arc<Self>) -> Option<Active> {
        let mut count = self.count.lock().unwrap();
        if self.stop.is_cancelled() {
            return None;
        }
        *count += 1;
        self.idle.send_replace(false);
        Some(Active(Arc::clone(self)))
    }

    async fn join(&self) {
        // Pair with start so a call that already observed an open runner is counted.
        drop(self.count.lock().unwrap());
        let _ = self.idle.subscribe().wait_for(|idle| *idle).await;
    }
}

struct Active(Arc<Tasks>);

impl Drop for Active {
    fn drop(&mut self) {
        let mut count = self.0.count.lock().unwrap();
        *count -= 1;
        if *count == 0 {
            self.0.idle.send_replace(true);
        }
    }
}

pub(super) struct Call {
    pub execution: McpExecution,
    /// When the execution's timeout ends, counted from when the runner received it.
    pub deadline: Instant,
    /// The execution's own cancellation, as the broker drives it.
    pub cancel: McpCancel,
    pub stop: McpCancel,
    pub abandoned: McpCancel,
}

impl Call {
    pub fn check(&self) -> Result<(), McpFailure> {
        if !self.execution.approved.grant().is_current() {
            Err(McpFailure::NotApproved)
        } else if self.execution.stdio.is_some()
            && Instant::now() >= self.deadline
            && !self.cancel.cancelled_by(self.deadline)
            && !self.stop.cancelled_by(self.deadline)
            && !self.abandoned.cancelled_by(self.deadline)
        {
            Err(McpFailure::Timeout)
        } else if self.cancelled() {
            Err(McpFailure::Cancelled)
        } else if Instant::now() >= self.deadline {
            Err(McpFailure::Timeout)
        } else {
            Ok(())
        }
    }

    fn cancelled(&self) -> bool {
        self.stop.is_cancelled() || self.abandoned.is_cancelled() || self.cancel.is_cancelled()
    }

    pub async fn interrupted(&self) -> McpFailure {
        let reason = tokio::select! {
            biased;
            _ = self.execution.approved.grant().revoked() => McpFailure::NotApproved,
            _ = self.stop.cancelled() => McpFailure::Cancelled,
            _ = self.abandoned.cancelled() => McpFailure::Cancelled,
            _ = self.cancel.cancelled() => McpFailure::Cancelled,
            _ = tokio::time::sleep_until(self.deadline.into()) => McpFailure::Timeout,
        };
        if self.execution.stdio.is_some() {
            self.check().err().unwrap_or(reason)
        } else {
            reason
        }
    }

    pub fn params(&self) -> CallToolRequestParams {
        let mut params =
            CallToolRequestParams::new(self.execution.approved.tool().tool().to_owned());
        params.arguments = Some(self.execution.arguments.object().clone());
        params
    }
}

pub(super) fn project(result: CallToolResult) -> Result<McpResult, McpFailure> {
    if result.is_error == Some(true) {
        return Err(McpFailure::Failed);
    }
    let content = serde_json::to_value(result.content).map_err(|_| McpFailure::Failed)?;
    let value = json!({"content": content, "structuredContent": result.structured_content});
    if !within_depth(&value, 1) {
        return Err(McpFailure::Failed);
    }
    McpResult::new(value)
}

fn within_depth(value: &Value, depth: usize) -> bool {
    match value {
        Value::Object(entries) => {
            depth <= MCP_VALUE_MAX_DEPTH && entries.values().all(|v| within_depth(v, depth + 1))
        }
        Value::Array(entries) => {
            depth <= MCP_VALUE_MAX_DEPTH && entries.iter().all(|v| within_depth(v, depth + 1))
        }
        _ => true,
    }
}

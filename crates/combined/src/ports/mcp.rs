//! Checked MCP calls and the managed outbound transport.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::sync::Arc;
use std::time::Instant;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::McpGrant;
use crate::model::{valid_mcp_tool, McpServer, McpTransport, SpaceId};
use crate::ports::TraceOutcome;

pub const MCP_VALUE_MAX_BYTES: usize = 983_040;
pub const MCP_VALUE_MAX_DEPTH: usize = 32;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpFailure {
    NotApproved,
    BadArgs,
    AuthRequired,
    Timeout,
    RateLimited,
    Failed,
    Cancelled,
}

impl McpFailure {
    pub fn code(self) -> &'static str {
        match self {
            Self::NotApproved => "not_approved",
            Self::BadArgs => "bad_args",
            Self::AuthRequired => "auth_required",
            Self::Timeout => "source_timeout",
            Self::RateLimited => "rate_limited",
            Self::Failed => "source_failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn summary(self) -> &'static str {
        match self {
            Self::NotApproved => "MCP tool is not approved",
            Self::BadArgs => "Invalid MCP call arguments",
            Self::AuthRequired => "MCP server authentication is required",
            Self::Timeout => "MCP source timed out",
            Self::RateLimited => "MCP source is backing off",
            Self::Failed => "MCP source failed",
            Self::Cancelled => "MCP call was cancelled",
        }
    }
}

#[derive(Clone, PartialEq, Eq)]
pub struct McpTool {
    server: String,
    tool: String,
}

impl McpTool {
    pub fn new(server: &str, tool: &str) -> Result<Self, McpFailure> {
        let mut bytes = server.bytes();
        let alnum = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
        if server.len() > 64
            || !bytes.next().is_some_and(alnum)
            || !bytes.all(|b| alnum(b) || b == b'-')
            || !valid_mcp_tool(tool)
        {
            return Err(McpFailure::BadArgs);
        }
        Ok(Self {
            server: server.into(),
            tool: tool.into(),
        })
    }

    pub fn server(&self) -> &str {
        &self.server
    }

    pub fn tool(&self) -> &str {
        &self.tool
    }
}

/// The publisher supplies the launch, not the caller. It cannot be swapped for a different
/// definition while keeping the old grant.
#[derive(Clone)]
pub struct ApprovedMcp {
    grant: McpGrant,
}

impl ApprovedMcp {
    pub fn new(grant: McpGrant) -> Self {
        Self { grant }
    }

    pub fn server(&self) -> &McpServer {
        self.grant.server()
    }

    pub fn tool(&self) -> &McpTool {
        self.grant.tool()
    }

    pub fn grant(&self) -> &McpGrant {
        &self.grant
    }

    pub fn transport(&self) -> McpTransport {
        self.server().transport()
    }
}

pub struct McpArguments {
    object: Map<String, Value>,
    compact: String,
}

impl McpArguments {
    pub fn new(value: Value) -> Result<Self, McpFailure> {
        let Value::Object(object) = value else {
            return Err(McpFailure::BadArgs);
        };
        let object = canonical_object(object, 1)?;
        let compact = serde_json::to_string(&object).map_err(|_| McpFailure::BadArgs)?;
        if compact.len() > MCP_VALUE_MAX_BYTES {
            return Err(McpFailure::BadArgs);
        }
        Ok(Self { object, compact })
    }

    pub fn compact(&self) -> &str {
        &self.compact
    }

    pub fn into_object(self) -> Map<String, Value> {
        self.object
    }

    pub(crate) fn object(&self) -> &Map<String, Value> {
        &self.object
    }
}

fn canonical_object(
    object: Map<String, Value>,
    depth: usize,
) -> Result<Map<String, Value>, McpFailure> {
    if depth > MCP_VALUE_MAX_DEPTH {
        return Err(McpFailure::BadArgs);
    }
    object
        .into_iter()
        .collect::<BTreeMap<_, _>>()
        .into_iter()
        .map(|(key, value)| Ok((key, canonical_value(value, depth + 1)?)))
        .collect()
}

fn canonical_value(value: Value, depth: usize) -> Result<Value, McpFailure> {
    match value {
        Value::Object(object) => Ok(Value::Object(canonical_object(object, depth)?)),
        Value::Array(array) if depth <= MCP_VALUE_MAX_DEPTH => Ok(Value::Array(
            array
                .into_iter()
                .map(|value| canonical_value(value, depth + 1))
                .collect::<Result<_, _>>()?,
        )),
        Value::Array(_) => Err(McpFailure::BadArgs),
        scalar => Ok(scalar),
    }
}

pub struct McpResult {
    pub value: Value,
    pub(crate) compact: Arc<str>,
}

impl McpResult {
    pub fn new(value: Value) -> Result<Self, McpFailure> {
        let compact = serde_json::to_string(&value).map_err(|_| McpFailure::Failed)?;
        if compact.len() > MCP_VALUE_MAX_BYTES {
            return Err(McpFailure::Failed);
        }
        Ok(Self {
            value,
            compact: Arc::from(compact),
        })
    }
}

pub struct McpCall {
    pub space: SpaceId,
    pub approved: ApprovedMcp,
    pub arguments: McpArguments,
    /// The host entry time, before authorization and argument checks.
    pub entered_at: Instant,
    pub loader_deadline: Instant,
}

#[derive(Debug, Clone)]
pub struct McpAnswer {
    pub value: Arc<Value>,
    pub fetched_unix_ms: u64,
    pub outcome: TraceOutcome,
}

#[async_trait]
pub trait McpSources: Send + Sync {
    /// Probe an exact effective grant before inspecting loader-supplied arguments.
    fn approve(&self, tool: &McpTool) -> Result<ApprovedMcp, McpFailure>;

    async fn call(&self, call: McpCall) -> Result<McpAnswer, McpFailure>;
}

/// A sticky, async cancellation signal. Dropping all senders also cancels.
#[derive(Clone)]
pub struct McpCancel(watch::Receiver<CancelState>);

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
    pub(crate) fn set_deadline(&self, deadline: Instant) -> bool {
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

impl McpCancel {
    pub fn channel() -> (McpCancelSender, Self) {
        let (sender, receiver) = watch::channel(CancelState::Open);
        (McpCancelSender(sender), Self(receiver))
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.borrow().elapsed() || self.0.has_changed().is_err()
    }

    pub(crate) fn cancelled_by(&self, deadline: Instant) -> bool {
        match *self.0.borrow() {
            CancelState::Until(at) | CancelState::Cancelled(at) => at <= deadline,
            CancelState::Open => false,
        }
    }

    pub async fn cancelled(&self) {
        let mut rx = self.0.clone();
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

pub struct McpExecution {
    pub approved: ApprovedMcp,
    pub arguments: McpArguments,
    pub entered_at: Instant,
    pub deadline: Instant,
    pub cancel: McpCancel,
    /// Present for a broker execution that owns both a source permit and a stdio reservation.
    pub stdio: Option<McpStdioExecution>,
}

pub struct McpStdioExecution {
    pub(crate) reservation: u64,
    pub(crate) on_timeout: Box<dyn Fn() + Send + Sync>,
}

/// Keeps a stdio label available to the admitted call until its runner returns.
pub struct McpStdioReservation {
    pub(crate) id: u64,
    release: Option<Box<dyn FnOnce() + Send>>,
}

impl McpStdioReservation {
    pub(crate) fn new(id: u64, release: impl FnOnce() + Send + 'static) -> Self {
        Self {
            id,
            release: Some(Box::new(release)),
        }
    }
}

impl Drop for McpStdioReservation {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            release();
        }
    }
}

#[async_trait]
pub trait McpRunner: Send + Sync {
    /// Check credentials before cache/dedup reuse, without retaining or returning them.
    fn eligible(&self, approved: &ApprovedMcp) -> Result<(), McpFailure>;

    /// Subscribe before trying to reserve a stdio label. Runners without their
    /// own session slots use the broker's label accounting alone.
    fn stdio_readiness(&self) -> Option<watch::Receiver<()>> {
        None
    }

    /// Try once, without awaiting I/O or taking the grant publication lock.
    fn reserve_stdio(&self, _server: &McpServer) -> Option<McpStdioReservation> {
        Some(McpStdioReservation {
            id: 0,
            release: None,
        })
    }

    /// Resolve only after all started cleanup has joined.
    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure>;

    /// Retire an old definition if it still owns the session for this label.
    async fn retire(&self, label: &str, definition_hash: &str);

    /// Stop accepting work, interrupt current work and wait for ownership to end.
    async fn shutdown(&self);
}

/// Launch data already checked by the settings reader, with defaults applied by the adapter.
pub struct McpProcessLaunch<'a> {
    pub program: &'a str,
    pub args: &'a [String],
    pub cwd: &'a str,
    pub env: &'a BTreeMap<OsString, OsString>,
}

pub struct McpProcess {
    pub stdin: OwnedFd,
    pub stdout: OwnedFd,
    pub group: Box<dyn McpProcessGroup>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpSpawnFailure {
    Failed,
    ExecutableFormat,
    Unsupported,
}

pub trait McpProcessSpawner: Send + Sync {
    fn spawn(&self, launch: McpProcessLaunch<'_>) -> Result<McpProcess, McpSpawnFailure>;
}

pub trait McpProcessGroup: Send {
    /// Observe exit without releasing the child/group identity.
    fn has_exited(&mut self) -> bool;

    /// Signal the group before reaping its leader. Always consumes the handle.
    fn kill_and_reap(self: Box<Self>);
}

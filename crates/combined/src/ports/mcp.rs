//! Checked MCP calls and the managed outbound transport.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::os::fd::OwnedFd;
use std::time::Instant;

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio::sync::watch;

use super::McpGrant;
use crate::model::{valid_mcp_tool, McpServer, McpTransport};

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
    pub compact_bytes: usize,
}

/// A sticky, async cancellation signal. Dropping all senders also cancels.
#[derive(Clone)]
pub struct McpCancel(watch::Receiver<bool>);

#[derive(Clone)]
pub struct McpCancelSender(watch::Sender<bool>);

impl McpCancelSender {
    pub fn cancel(&self) {
        self.0.send_replace(true);
    }
}

impl McpCancel {
    pub fn channel() -> (McpCancelSender, Self) {
        let (sender, receiver) = watch::channel(false);
        (McpCancelSender(sender), Self(receiver))
    }

    pub fn is_cancelled(&self) -> bool {
        *self.0.borrow() || self.0.has_changed().is_err()
    }

    pub async fn cancelled(&self) {
        let _ = self.0.clone().wait_for(|value| *value).await;
    }
}

pub struct McpExecution {
    pub approved: ApprovedMcp,
    pub arguments: McpArguments,
    pub entered_at: Instant,
    pub deadline: Instant,
    pub cancel: McpCancel,
}

#[async_trait]
pub trait McpRunner: Send + Sync {
    /// Check credentials before cache/dedup reuse, without retaining or returning them.
    fn eligible(&self, approved: &ApprovedMcp) -> Result<(), McpFailure>;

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

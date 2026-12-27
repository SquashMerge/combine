//! The CLI sources a loader may call: the broker's call and answer types, and its catalog
//! (SPEC.md, Loader output and CLI allowlist).

use std::collections::BTreeMap;
use std::fmt;
use std::sync::Arc;

use crate::model::{ArgWord, Checkout, EntryState, OutputFormat, Slot, SourceMode, SpaceId};
use crate::ports::loader_engine::{TraceEntry, TraceKind, TraceOutcome};
use crate::ports::settings_watch::SettingsState;

/// How long before the run's time limit a loader's host call must give up, in milliseconds: a
/// call's budget is the time the run has left less this margin.
pub const RUN_MARGIN_MS: u64 = 500;

/// What a refused call says. It is the same for an unknown label and an unapproved one.
pub const NOT_APPROVED: &str = "the CLI source isn't on this host's allowlist or isn't approved; list_sources shows the sources and their states";

/// One call to a source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliCall {
    /// The space whose folder the command runs in.
    pub space: Option<SpaceId>,
    /// The checked out branch it asks about, which may be in another worktree's folder.
    pub checkout: Option<Arc<Checkout>>,
    pub label: String,
    /// The JSON text of the loader's args; `None` when omitted.
    pub args: Option<String>,
    /// How long the caller may wait, in milliseconds, counted from when the call reaches the
    /// broker: its approval, argument and folder checks count against it.
    pub budget_ms: u64,
}

/// Why a call gave no value. [`CliErrorCode::as_str`] is its stable spelling.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CliErrorCode {
    NotApproved,
    BadArgs,
    SourceFailed,
    SourceTimeout,
    RateLimited,
}

impl CliErrorCode {
    /// Every code, in declaration order.
    pub const ALL: [CliErrorCode; 5] = [
        CliErrorCode::NotApproved,
        CliErrorCode::BadArgs,
        CliErrorCode::SourceFailed,
        CliErrorCode::SourceTimeout,
        CliErrorCode::RateLimited,
    ];

    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            CliErrorCode::NotApproved => "not_approved",
            CliErrorCode::BadArgs => "bad_args",
            CliErrorCode::SourceFailed => "source_failed",
            CliErrorCode::SourceTimeout => "source_timeout",
            CliErrorCode::RateLimited => "rate_limited",
        }
    }
}

/// A failed call: the daemon's own text, never the command's or the OS's.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliError {
    pub code: CliErrorCode,
    pub message: String,
    /// The status the command exited with, when that is why it failed.
    pub status: Option<i32>,
}

/// What a command printed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliValue {
    /// The text of a `text` source.
    Text(Arc<str>),
    /// The JSON text of a `json` source, verbatim.
    Json(Arc<str>),
}

/// The answer to one call, with its trace entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliAnswer {
    pub result: Result<CliValue, CliError>,
    pub trace: TraceEntry,
    /// When the value was fetched, in Unix milliseconds; `None` when there is no value.
    pub fetched_unix_ms: Option<u64>,
}

impl CliAnswer {
    /// A call that named nothing approved.
    pub fn denied() -> CliAnswer {
        CliAnswer {
            result: Err(CliError {
                code: CliErrorCode::NotApproved,
                message: NOT_APPROVED.to_owned(),
                status: None,
            }),
            trace: TraceEntry::denied(TraceKind::Cli),
            fetched_unix_ms: None,
        }
    }

    /// A call of the entry `label` that failed with `code` and `message`.
    pub fn refused(label: &str, code: CliErrorCode, message: String) -> CliAnswer {
        let outcome = if code == CliErrorCode::SourceTimeout {
            TraceOutcome::Timeout
        } else {
            TraceOutcome::Failed
        };
        CliAnswer {
            result: Err(CliError {
                code,
                message,
                status: None,
            }),
            trace: TraceEntry::cli(label, outcome),
            fetched_unix_ms: None,
        }
    }

    /// A call of the entry `label` that gave `value`, fetched at `fetched_unix_ms`.
    pub fn value(
        label: &str,
        value: CliValue,
        fetched_unix_ms: u64,
        outcome: TraceOutcome,
    ) -> CliAnswer {
        CliAnswer {
            result: Ok(value),
            trace: TraceEntry::cli(label, outcome),
            fetched_unix_ms: Some(fetched_unix_ms),
        }
    }
}

/// What the cache holds for one entry. Counts are per entry, never per key.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CacheState {
    pub fresh: usize,
    pub fetching: usize,
    pub backing_off: usize,
    /// The longest wait left among the keys backing off, in milliseconds.
    pub retry_in_ms: Option<u64>,
}

/// One entry as `list_sources` shows it. It carries no env values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogEntry {
    pub label: String,
    pub state: EntryState,
    pub program: String,
    pub args: Vec<ArgWord>,
    pub slots: Vec<(String, Slot)>,
    pub env_names: Vec<String>,
    /// `Run` for `ctx.cli.run`, `Stream` for `ctx.cli.stream`.
    pub mode: SourceMode,
    pub output: OutputFormat,
    pub timeout_ms: u64,
    pub ttl_ms: u64,
    pub cache: CacheState,
}

/// A stored MCP server's catalog metadata, without its launch definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpCatalogEntry {
    pub label: String,
    pub state: EntryState,
    pub transport: &'static str,
    pub tools: Vec<String>,
}

/// Every source and the state of the settings they came from.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceCatalog {
    pub settings: SettingsState,
    pub sources: Vec<CatalogEntry>,
    pub mcp_sources: Vec<McpCatalogEntry>,
}

impl SourceCatalog {
    /// Appends a stored server's public metadata. `tools` contains only effective approvals.
    pub fn add_mcp_source(
        &mut self,
        label: String,
        state: EntryState,
        transport: &'static str,
        tools: Vec<String>,
    ) {
        self.mcp_sources.push(McpCatalogEntry {
            label,
            state,
            transport,
            tools,
        });
    }
}

/// Whether a command's value is the reply its caller asked for.
pub type ReplyCheck = fn(&CliValue) -> bool;

/// The allowlisted commands a loader may call.
pub trait CliSources: Send + Sync {
    /// Answers one call. Blocks the calling thread until it answers, at its deadline at the
    /// latest, except that the folder check is a blocking filesystem call that can run past it.
    fn run(&self, call: CliCall) -> CliAnswer;

    /// [`CliSources::run`], refused as not approved unless the entry's definition is
    /// `definition_hash`, for a caller that accepts only the definition it looked at. A reply
    /// `check` refuses is a failure, never cached, and this call shares no fetch or cache with
    /// unchecked ones. The default approves nothing.
    fn run_pinned(&self, _call: CliCall, _definition_hash: &str, _check: ReplyCheck) -> CliAnswer {
        CliAnswer::denied()
    }

    /// The CLI sources with cache counts and the stored MCP server metadata.
    fn list_sources(&self) -> SourceCatalog;

    /// Checks that `label` is an approved entry in stream mode and resolves it with
    /// `args_text`. The default approves nothing.
    fn check_stream(&self, _label: &str, _args_text: &str) -> Result<StreamSpec, StreamRefusal> {
        Err(StreamRefusal::NotApproved)
    }
}

/// A stream entry resolved to the command to run.
#[derive(Clone, PartialEq, Eq)]
pub struct StreamSpec {
    pub label: String,
    pub definition_hash: String,
    pub program: String,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
}

impl fmt::Debug for StreamSpec {
    /// Shows the environment's names only: its values may be secrets.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamSpec")
            .field("label", &self.label)
            .field("definition_hash", &self.definition_hash)
            .field("program", &self.program)
            .field("args", &self.args)
            .field("env", &self.env.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// Why a stream entry wasn't resolved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StreamRefusal {
    /// The label isn't an approved entry in stream mode.
    NotApproved,
    /// The arguments don't fit the entry's argument words.
    BadArgs,
}

/// No sources: every call is denied and the catalog is empty.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoCliSources;

impl CliSources for NoCliSources {
    fn run(&self, _call: CliCall) -> CliAnswer {
        CliAnswer::denied()
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

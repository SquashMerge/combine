//! The CLI runners and outbound MCP client (SPEC.md, Data sources).

mod cli_runner;
mod mcp_broker;
mod mcp_cancel;
mod mcp_http;
mod mcp_runner;
mod mcp_stdio;
mod mcp_time;
mod stream_runner;

pub use cli_runner::{CliRunner, CLI_LANG, CLI_PATH};
#[cfg(feature = "test-support")]
pub use mcp_broker::McpAdmitted;
pub use mcp_broker::McpBroker;
pub use mcp_cancel::{McpCancel, McpCancelSender};
#[cfg(feature = "test-support")]
pub use mcp_http::{
    HttpsCheckpoint, HttpsCloseObservation, HttpsExchangeObservation, HttpsFixture,
};
pub use mcp_runner::ManagedMcpRunner;
pub use mcp_time::{mcp_instant, mcp_now, mcp_time};
pub use stream_runner::StreamCliRunner;

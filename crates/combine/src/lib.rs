//! The `combine` command line: the `combine mcp` shim that relays an agent's stdio JSON-RPC to
//! the Combine daemon's MCP channel, and `combine approvals`.
#![forbid(unsafe_code)]

pub mod approvals;
pub mod cli;
pub mod relay;
pub mod settings;
pub mod socket;

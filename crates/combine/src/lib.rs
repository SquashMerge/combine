//! The `combine` command line: the `combine mcp` shim that relays an agent's stdio JSON-RPC to
//! the Combine daemon's MCP channel, `combine approvals` and `combine plugin install`.
#![forbid(unsafe_code)]

pub mod approvals;
pub mod cli;
pub mod host_files;
pub mod plugin_manifest;
pub mod plugin_store;
pub mod plugins;
pub mod relay;
pub mod settings;
pub mod socket;
pub mod strict_json;
pub mod trust_file;

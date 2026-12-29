//! The `combine` command line: the `combine mcp` shim that relays an agent's stdio JSON-RPC to
//! the Combine daemon's MCP channel, `combine approvals`, `combine plugin install`, `setup` and
//! `uninstall`, `combine trust`, and `combine setup`, which sets up a Mac from the app.
#![forbid(unsafe_code)]

pub mod ancestry;
pub mod approvals;
pub mod cli;
pub mod daemon_tools;
pub mod event_trigger;
pub mod execution_manifest;
pub mod host_files;
pub mod kinds;
pub mod plugin_manifest;
pub mod plugin_store;
pub mod plugins;
pub mod relay;
pub mod schema_subset;
pub mod settings;
pub mod setup;
pub mod socket;
pub mod strict_json;
pub mod trust;
pub mod trust_file;

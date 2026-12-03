//! The sources adapter: the CLI runner (SPEC.md, Data sources). The MCP client comes later.

mod cli_runner;
mod stream_runner;

pub use cli_runner::{CliRunner, CLI_LANG, CLI_PATH};
pub use stream_runner::StreamCliRunner;

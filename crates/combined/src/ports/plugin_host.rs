//! The plugin helper: the `combine` installed beside the daemon, asked one question at a time
//! about the host's plugins (SPEC.md, Repository layout and architecture rules).

use combine_protocol::{PluginHelperReply, PluginHelperRequest};

/// Why the helper gave no reply.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PluginHostError {
    /// The helper was not started, so nothing was changed.
    Unavailable,
    /// There is no `combine` to run, or it replied with another protocol version. Either way
    /// nothing was changed.
    Mismatch,
    /// The helper exited as `combine` does for a command it doesn't have, with no reply.
    NoReply,
    /// The helper ran and gave no valid reply, so what it changed isn't known.
    NoAnswer,
}

pub trait PluginHost: Send + Sync {
    /// Runs the helper for `request` and waits for its reply. Blocking, within the host's own
    /// time limit.
    fn call(&self, request: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError>;

    /// Kills the helpers still running and waits for them to be reaped. No call starts another.
    fn shutdown(&self);
}

/// The host of a daemon with no config directory: there is nothing for a helper to manage.
pub struct NoPluginHost;

impl PluginHost for NoPluginHost {
    fn call(&self, _: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        Err(PluginHostError::Unavailable)
    }

    fn shutdown(&self) {}
}

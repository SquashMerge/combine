//! The host's trust.json, as the daemon last read it: the plugin installs, their approved copies
//! and the approved execution manifests.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::model::{
    ApprovedPlugin, ManifestApproval, PluginInstall, TrustFile, TrustFileError, ValueApproval,
};

/// What the last read of trust.json found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum TrustState {
    /// There is no trust.json, or no place for one.
    #[default]
    Missing,
    Loaded,
    /// The file was refused; the snapshot keeps the last good installs and approvals.
    Invalid(TrustFileError),
}

impl TrustState {
    /// The stable lower-case spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            TrustState::Missing => "missing",
            TrustState::Loaded => "loaded",
            TrustState::Invalid(_) => "invalid",
        }
    }
}

/// An install and what loading its files gave.
#[derive(Debug, Clone, PartialEq)]
pub struct LoadedPlugin {
    pub install: PluginInstall,
    /// The approved copy, including the manifest's checked event schemas as JSON, or the reason
    /// the files can't be used.
    pub approved: Result<Arc<ApprovedPlugin>, String>,
}

/// The trust state now in force.
#[derive(Debug, Clone, PartialEq)]
pub struct HostTrustSnapshot {
    /// Goes up each time the snapshot changes.
    pub generation: u64,
    pub state: TrustState,
    pub file: Arc<TrustFile>,
    pub plugins: Arc<Vec<LoadedPlugin>>,
}

impl HostTrustSnapshot {
    /// No trust.json: nothing installed, nothing approved, generation 0.
    pub fn missing() -> HostTrustSnapshot {
        HostTrustSnapshot {
            generation: 0,
            state: TrustState::Missing,
            file: Arc::new(TrustFile::empty()),
            plugins: Arc::new(Vec::new()),
        }
    }
}

/// Why an approval wasn't written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TrustWriteError {
    /// There is no place to write trust.json.
    NoFile,
    /// The file on disk is invalid, so nothing is written over it.
    Invalid(TrustFileError),
    /// The file changed between the read and the write.
    Changed,
    Io(String),
}

impl fmt::Display for TrustWriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            TrustWriteError::NoFile => f.write_str("there is no place for trust.json"),
            TrustWriteError::Invalid(error) => {
                write!(f, "trust.json is invalid and was left as it is: {error}")
            }
            TrustWriteError::Changed => f.write_str("trust.json changed while it was written"),
            TrustWriteError::Io(detail) => write!(f, "couldn't write trust.json ({detail})"),
        }
    }
}

impl std::error::Error for TrustWriteError {}

/// Where the daemon reads installs and approvals from, and writes agent approvals to.
pub trait HostTrust: Send + Sync {
    /// The trust state now in force; never blocks on the file.
    fn current(&self) -> HostTrustSnapshot;

    /// Registers `wake`, called after every snapshot change, on any thread.
    fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>);

    /// Blocking: adds an approval under the file's lock, after which the snapshot holds it.
    fn record(&self, approval: ManifestApproval) -> Result<(), TrustWriteError> {
        self.record_all(vec![approval])
    }

    /// Blocking: adds the approvals in one write under the file's lock, all or none, after which
    /// the snapshot holds them.
    fn record_all(&self, approvals: Vec<ManifestApproval>) -> Result<(), TrustWriteError>;

    /// Blocking: adds a value approval under the file's lock, after which the snapshot holds it.
    fn record_value(&self, approval: ValueApproval) -> Result<(), TrustWriteError>;

    /// Blocking: the plugin in `folder` as `install` would run it, or `None` when the folder
    /// doesn't hold exactly those files. It installs and approves nothing.
    fn read_copy(&self, _folder: &Path, _install: &PluginInstall) -> Option<LoadedPlugin> {
        None
    }
}

/// No trust file: every read answers [`HostTrustSnapshot::missing`] and nothing can be recorded.
#[derive(Debug, Clone, Copy, Default)]
pub struct NoHostTrust;

impl HostTrust for NoHostTrust {
    fn current(&self) -> HostTrustSnapshot {
        HostTrustSnapshot::missing()
    }

    fn on_change(&self, _wake: Box<dyn Fn() + Send + Sync>) {}

    fn record_all(&self, _approvals: Vec<ManifestApproval>) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }

    fn record_value(&self, _approval: ValueApproval) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }
}

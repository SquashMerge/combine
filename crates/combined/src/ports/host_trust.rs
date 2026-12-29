//! The host's trust.json, as the daemon last read it: the plugin installs, their approved copies
//! and the approved execution manifests.

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use crate::model::{
    ApprovedPlugin, ManifestApproval, PageRecord, PluginInstall, PopupApproval, TrustFile,
    TrustFileError, ValueApproval,
};
use crate::ports::PageFile;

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
    /// The approvals of one write don't all fit, whatever else goes.
    Full,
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
            TrustWriteError::Full => {
                f.write_str("trust.json has no room for all that was approved")
            }
            TrustWriteError::Io(detail) => write!(f, "couldn't write trust.json ({detail})"),
        }
    }
}

impl std::error::Error for TrustWriteError {}

/// One change of a web page's record in trust.json.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageWrite {
    /// Writes `record`, but only over one of the records it was made from (`None` for no record
    /// yet), so that a revoke made meanwhile stands.
    Put {
        record: PageRecord,
        over: Vec<Option<PageRecord>>,
    },
    /// Writes `record`, a revoked one, whatever the file says of its page by then.
    /// `number` tells it from the page's other revokes.
    Revoke { record: PageRecord, number: u64 },
    /// Drops the record with this key: its page was removed.
    Forget {
        space: String,
        panel: String,
        key: String,
    },
}

impl PageWrite {
    /// The file with the change made, or `None` when its record isn't one the change was made
    /// from.
    pub fn apply(&self, file: &TrustFile) -> Option<TrustFile> {
        match self {
            PageWrite::Put { record, over } => {
                let now = file.page(&record.space, &record.panel);
                (now == Some(record) || over.iter().any(|from| from.as_ref() == now))
                    .then(|| file.with_page(record.clone()))
            }
            PageWrite::Revoke { record, .. } => Some(file.with_page(record.clone())),
            PageWrite::Forget { space, panel, key } => Some(match file.page(space, panel) {
                Some(record) if record.key == *key => file.without_page(space, panel),
                _ => file.clone(),
            }),
        }
    }
}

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

    /// Blocking: adds the approval of a popup View for every space under the file's lock, after
    /// which the snapshot holds it.
    fn record_popup(&self, approval: PopupApproval) -> Result<(), TrustWriteError>;

    /// Blocking: adds a value approval under the file's lock, after which the snapshot holds it.
    fn record_value(&self, approval: ValueApproval) -> Result<(), TrustWriteError> {
        self.record_values(vec![approval])
    }

    /// Blocking: adds the value approvals in one write under the file's lock, all or none, after
    /// which the snapshot holds them.
    fn record_values(&self, approvals: Vec<ValueApproval>) -> Result<(), TrustWriteError>;

    /// Blocking: the plugin in `folder` as `install` would run it, or `None` when the folder
    /// doesn't hold exactly those files. It installs and approves nothing.
    fn read_copy(&self, _folder: &Path, _install: &PluginInstall) -> Option<LoadedPlugin> {
        None
    }

    /// Blocking: the bytes of a page's file at `path` in the copy of the plugin `hash`, or `None`
    /// when they aren't those of `file` any more.
    fn read_page_file(&self, _hash: &str, _path: &str, _file: &PageFile) -> Option<Vec<u8>> {
        None
    }

    /// Blocking: takes an approval of the same space, key and value back under the file's lock,
    /// after which the snapshot doesn't hold it. When there is none nothing is written.
    fn forget_value(&self, approval: &ValueApproval) -> Result<(), TrustWriteError>;

    /// Blocking: changes a web page's record under the file's lock, after which the snapshot
    /// holds it. `Changed` when the file's record isn't one the change was made from.
    fn write_page(&self, write: PageWrite) -> Result<(), TrustWriteError>;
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

    fn record_popup(&self, _approval: PopupApproval) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }

    fn record_values(&self, _approvals: Vec<ValueApproval>) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }

    fn forget_value(&self, _approval: &ValueApproval) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }

    fn write_page(&self, _write: PageWrite) -> Result<(), TrustWriteError> {
        Err(TrustWriteError::NoFile)
    }
}

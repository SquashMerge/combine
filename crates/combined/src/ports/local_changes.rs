//! What differs between a space's folder and a base commit of its git repository. Nothing a
//! repository sets up runs, and nothing in it is written.

use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use super::project_files::{grouped, FileProblem};
use crate::model::{
    BaseName, Changes, ChangesCount, ChangesError, ChangesTarget, Fingerprint, FollowedPath,
    Worktrees,
};

/// Stops a check or a read from another thread. Its clones are one handle.
#[derive(Debug, Clone, Default)]
pub struct Cancel(Arc<AtomicBool>);

impl Cancel {
    pub fn cancel(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }
}

/// A project file as the base commit has it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileBase {
    /// The name compared with, as [`Changes`] says it.
    pub base_name: String,
    /// The commit the file is from; `None` before the first commit.
    pub base_commit: Option<String>,
    pub version: BaseVersion,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseVersion {
    /// The blob the caller knows already.
    Same,
    Text {
        /// The blob's ID, which no other text has.
        blob: String,
        text: String,
    },
    /// The base has no file there: a new one, an untracked one, or one git doesn't hold.
    Absent,
    Refused(BaseProblem),
}

/// Why the base's version of a file can't be shown.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BaseProblem {
    /// The file itself can't be read now, so there is no telling which one it is.
    Now(FileProblem),
    /// It was a link then.
    Link,
    TooLarge {
        max_bytes: usize,
    },
    InvalidUtf8,
}

impl BaseProblem {
    /// The problem's code on the wire.
    pub fn code(&self) -> &'static str {
        match self {
            BaseProblem::Now(problem) => problem.code(),
            BaseProblem::Link => "base_link",
            BaseProblem::TooLarge { .. } => "base_too_large",
            BaseProblem::InvalidUtf8 => "base_invalid_utf8",
        }
    }

    /// What the user reads, about the version in `base`.
    pub fn message(&self, base: &str) -> String {
        let why: &dyn fmt::Display = match self {
            BaseProblem::Now(problem) => problem,
            BaseProblem::Link => &"it was a link",
            BaseProblem::TooLarge { max_bytes } => {
                &format!("it is larger than {} bytes", grouped(*max_bytes))
            }
            BaseProblem::InvalidUtf8 => &"it isn't valid UTF-8",
        };
        format!("The version in {base} can't be shown: {why}.")
    }
}

/// A file of a commit the repository has, named by its ID and its path there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CommitFile {
    Text(String),
    /// The repository has no commit with that ID.
    NoCommit,
    /// The commit has nothing at that path.
    NoFile,
    /// The path is in the repository but outside the space's folder.
    Outside,
    /// A folder, a link, a submodule, or bytes that are no text.
    NotText,
    TooLarge,
}

pub trait LocalChanges: Send + Sync {
    /// A cheap look at what `target` names for the space at `folder`, to tell whether a read
    /// would differ. A worktree must be one of the space's repository now, and is looked at where
    /// the space's folder is in it. Blocking, within the adapter's own time limits.
    fn check(
        &self,
        folder: &str,
        target: &ChangesTarget,
        cancel: &Cancel,
    ) -> Result<Fingerprint, ChangesError>;

    /// The whole diff of what [`LocalChanges::check`] looks at. Blocking, as that.
    fn read(
        &self,
        folder: &str,
        target: &ChangesTarget,
        cancel: &Cancel,
    ) -> Result<Changes, ChangesError>;

    /// When the worktree last changed and, with `files`, how many [`LocalChanges::read`] would
    /// find. Blocking, with a shorter time limit.
    fn count(
        &self,
        folder: &str,
        target: &ChangesTarget,
        files: bool,
        cancel: &Cancel,
    ) -> Result<ChangesCount, ChangesError>;

    /// The worktrees of the repository `folder` is in: always the one it is in, first, and the
    /// others in no order. Blocking, as [`LocalChanges::check`].
    fn worktrees(&self, folder: &str, cancel: &Cancel) -> Result<Worktrees, ChangesError>;

    /// Whether a read of the worktree at `path` could begin: its path as the repository lists it
    /// now, `None` for the one `folder` is in. Blocking, as [`LocalChanges::check`].
    fn worktree(
        &self,
        folder: &str,
        path: &str,
        cancel: &Cancel,
    ) -> Result<Option<String>, ChangesError>;

    /// `<folder>/<path>` as the base has it, by the path its links lead to now: inside `folder`
    /// and in no `.git`. Its text comes when it has at most `max_bytes` and isn't the blob
    /// `known`. Blocking, as [`LocalChanges::check`].
    fn file_base(
        &self,
        folder: &str,
        path: &FollowedPath,
        base: Option<&BaseName>,
        known: Option<&str>,
        max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<FileBase, ChangesError>;

    /// What the commit `commit`, a full ID, has at `path` of the repository, when that is
    /// inside `folder`. Its text comes when it has at most `max_bytes`. Read from the
    /// repository's objects alone, and nothing is fetched. Blocking, as [`LocalChanges::check`].
    fn commit_file(
        &self,
        folder: &str,
        commit: &str,
        path: &str,
        max_bytes: usize,
        cancel: &Cancel,
    ) -> Result<CommitFile, ChangesError>;

    /// Stops the checks and reads still running and waits for them to end. No other starts.
    fn shutdown(&self);
}

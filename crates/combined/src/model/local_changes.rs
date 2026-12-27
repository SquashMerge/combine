//! What differs between a space's folder and a base commit of its git repository.

use std::fmt;
use std::mem::size_of_val;
use std::path::PathBuf;
use std::sync::Arc;

use serde::Serialize;

/// The most bytes of a typed base.
pub const BASE_MAX_BYTES: usize = 200;

/// The most bytes of a worktree's path.
pub const WORKTREE_PATH_MAX_BYTES: usize = 1024;
/// The most worktrees of one list.
pub const WORKTREES_MAX: usize = 200;

/// A branch, tag or commit as the user typed it: one git argument, and no option, range,
/// search or `<rev>:<path>`.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct BaseName(String);

/// Why a typed base isn't one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NotABase;

impl BaseName {
    /// `Ok(None)` for the empty text: the automatic base.
    pub fn parse(text: &str) -> Result<Option<BaseName>, NotABase> {
        if text.is_empty() {
            return Ok(None);
        }
        let refused = text.len() > BASE_MAX_BYTES
            || text.starts_with('-')
            || text.contains(|c: char| c.is_whitespace() || c.is_control())
            || [":", "\\", "..", "@{", "^{"]
                .iter()
                .any(|part| text.contains(part));
        if refused {
            return Err(NotABase);
        }
        Ok(Some(BaseName(text.to_owned())))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// What a local changes panel compares, of the repository its space's folder is in.
#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct ChangesTarget {
    /// The top folder of the worktree to look at; `None` for the one the space's folder is in.
    pub worktree: Option<String>,
    /// `None` for the automatic one.
    pub base: Option<BaseName>,
}

/// One worktree of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Worktree {
    /// Its top folder, as git lists it.
    pub path: String,
    /// `None` for a detached `HEAD`.
    pub branch: Option<String>,
    /// `None` before the first commit.
    pub commit: Option<String>,
    /// When git last wrote its index or its `HEAD`, in Unix milliseconds.
    pub changed_ms: Option<u64>,
    pub locked: bool,
    /// The space's folder is in it.
    pub own: bool,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Worktrees {
    /// As git has them: neither sorted nor cut to [`WORKTREES_MAX`], which the times found later decide.
    pub worktrees: Vec<Worktree>,
    /// Those whose path can't be shown.
    pub left_out: u64,
}

/// How many files differ, and when one of them, the index or `HEAD` was last written, in Unix
/// milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChangesCount {
    /// `None` when only the time was asked for.
    pub files: Option<u64>,
    pub changed_ms: Option<u64>,
}

/// Equal for two looks at a folder whose diff can't differ.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Fingerprint(pub String);

/// An operation git has under way, whose conflicts may be in the files.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChangesHead {
    /// `None` for a detached `HEAD`.
    pub branch: Option<String>,
    /// `None` before the first commit.
    pub commit: Option<String>,
    /// The name compared with: `origin/main`, `HEAD`, or what was typed.
    pub base_name: String,
    /// The commit the files are compared with; `None` for the empty tree.
    pub base_commit: Option<String>,
    pub doing: Option<Operation>,
    pub conflicts: u64,
    /// The folder's path inside the repository, ending in `/`; empty at its top. The files' paths
    /// start below it.
    pub prefix: String,
    /// The worktree the files are in, as git lists it; `None` for the one the space's folder is
    /// in.
    pub worktree: Option<String>,
    /// Where the branch is checked out; `None` for a detached `HEAD`.
    pub checkout: Option<Arc<Checkout>>,
}

/// A branch and the folder a read found it checked out in, for commands that ask about it. They
/// run, and their answers count, only while both are still so.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Checkout {
    pub branch: String,
    /// The git folder whose `HEAD` names the branch.
    pub git_folder: PathBuf,
    /// The space's folder in another worktree; `None` for the space's own.
    pub folder: Option<LetIn>,
}

/// A folder of another worktree as a read of it was let in.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct LetIn {
    /// Absolute, through no link.
    pub path: String,
    /// The device and inode of what leads there: the worktree, its `.git`, its git folder and
    /// the folder itself.
    pub seen: Vec<(PathBuf, (u64, u64))>,
}

impl Checkout {
    /// The folder commands start in, unless it is the space's own.
    pub fn path(&self) -> Option<&str> {
        self.folder.as_ref().map(|folder| folder.path.as_str())
    }

    /// The heap bytes it owns.
    pub fn owned_bytes(&self) -> usize {
        let folder = self.folder.as_ref().map_or(0, |folder| {
            let seen = folder.seen.iter();
            let paths = seen.map(|(path, id)| path.as_os_str().len() + size_of_val(id));
            folder.path.len() + paths.sum::<usize>()
        });
        self.branch.len() + self.git_folder.as_os_str().len() + folder
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Copied,
}

/// One file, as a `combine/diff@1` record.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ChangedFile {
    pub path: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub old_path: Option<String>,
    pub status: ChangeStatus,
    pub binary: bool,
    pub additions: u64,
    pub deletions: u64,
    pub patch: String,
    /// The patch is cut; the counts are of the whole diff.
    pub truncated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Changes {
    pub head: ChangesHead,
    pub files: Vec<ChangedFile>,
    /// There are more changed files than `files` holds.
    pub truncated: bool,
    /// New files left out: past a limit on their number or size, or not to be opened.
    pub omitted_new: u64,
    /// Of the look at the folder this read began with.
    pub fingerprint: Fingerprint,
}

/// Why the changes couldn't be read. `Display` is for the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChangesError {
    NoRepository,
    OtherOwner,
    NoGit,
    OldGit {
        needs: &'static str,
        found: String,
    },
    UnknownBase(String),
    NoCommonCommit(String),
    NotDownloaded(String),
    CantOpen(String),
    /// Git lists no worktree there, or its folder is gone.
    WorktreeGone,
    /// The `.git` in the worktree's folder leads to another repository, or to none.
    WorktreeElsewhere,
    /// Another folder took the worktree's place, or its `.git`'s, while git read it.
    WorktreeReplaced,
    /// The worktree doesn't have the folder the space is, named from the repository's top.
    NoFolderInWorktree(String),
    TookTooLong,
    /// Stopped by the caller; nobody is shown this.
    Cancelled,
    /// A git command, or the daemon's own file work, failed. `status` is the command's exit
    /// status. Git's error text is never kept.
    Failed {
        command: &'static str,
        status: Option<i32>,
    },
}

impl ChangesError {
    /// Whether `message` is of an error that says a worktree's folder isn't what it was let in as.
    pub fn ends_worktree(message: &str) -> bool {
        let missing = ChangesError::NoFolderInWorktree(String::new()).to_string();
        let none_there = missing
            .split_once("\"\"")
            .is_some_and(|(before, after)| message.starts_with(before) && message.ends_with(after));
        none_there
            || [
                ChangesError::WorktreeGone,
                ChangesError::WorktreeElsewhere,
                ChangesError::WorktreeReplaced,
            ]
            .iter()
            .any(|error| error.to_string() == message)
    }
}

impl fmt::Display for ChangesError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ChangesError::NoRepository => f.write_str("This folder isn't in a git repository."),
            ChangesError::OtherOwner => {
                f.write_str("Git doesn't trust this repository, because another user owns it.")
            }
            ChangesError::NoGit => f.write_str("Combine found no git on this host."),
            ChangesError::OldGit { needs, found } => {
                write!(
                    f,
                    "Combine needs git {needs} or later; this host has {found}."
                )
            }
            ChangesError::UnknownBase(base) => {
                write!(f, "There is no branch or commit \"{base}\" here.")
            }
            ChangesError::NoCommonCommit(base) => {
                write!(f, "\"{base}\" and this branch have no commit in common.")
            }
            ChangesError::NotDownloaded(base) => write!(
                f,
                "Some files of \"{base}\" were never downloaded. Compare with the last commit, or \
                 fetch them."
            ),
            ChangesError::CantOpen(path) => write!(f, "Git can't open \"{path}\"."),
            ChangesError::WorktreeGone => {
                f.write_str("This worktree is gone. Choose another one.")
            }
            ChangesError::WorktreeElsewhere => f.write_str(
                "This folder isn't a worktree of the space's repository any more. Choose another \
                 one.",
            ),
            ChangesError::WorktreeReplaced => f.write_str(
                "The folder of this worktree was moved or replaced while it was read. Combine \
                 looks again by itself.",
            ),
            ChangesError::NoFolderInWorktree(folder) => write!(
                f,
                "This worktree has no folder \"{folder}\", which is the space's. Choose another one."
            ),
            ChangesError::TookTooLong => f.write_str("Git took too long."),
            ChangesError::Cancelled | ChangesError::Failed { .. } => {
                f.write_str("Git couldn't read the changes.")
            }
        }
    }
}

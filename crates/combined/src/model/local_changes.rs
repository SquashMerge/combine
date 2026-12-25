//! What differs between a space's folder and a base commit of its git repository.

use std::fmt;

use serde::Serialize;

/// The most bytes of a typed base.
pub const BASE_MAX_BYTES: usize = 200;

/// A branch, tag or commit as the user typed it: one git argument, and no option, range,
/// search or `<rev>:<path>`.
#[derive(Debug, Clone, PartialEq, Eq)]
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
    /// New files left out: past the limit, or not to be opened.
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
            ChangesError::TookTooLong => f.write_str("Git took longer than 30 seconds."),
            ChangesError::Cancelled | ChangesError::Failed { .. } => {
                f.write_str("Git couldn't read the changes.")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_base_is_only_a_name() {
        let longest = "a".repeat(BASE_MAX_BYTES);
        let too_long = "a".repeat(BASE_MAX_BYTES + 1);
        for name in [
            "HEAD",
            "HEAD~2",
            "fix/#479",
            "feat/\u{f1}",
            "v1.0",
            "1a2b3c4",
            &longest,
        ] {
            let parsed = BaseName::parse(name).map(|base| base.map(|base| base.0));
            assert_eq!(parsed, Ok(Some(name.to_owned())));
        }
        assert_eq!(BaseName::parse(""), Ok(None));
        for name in [
            "--output=x",
            "-x",
            "HEAD:file",
            ":/x",
            "a..b",
            "x@{1}",
            "v1^{tree}",
            "a b",
            "a\tb",
            "a\nb",
            "a\u{7f}",
            "a\\b",
            &too_long,
        ] {
            assert_eq!(BaseName::parse(name), Err(NotABase), "{name:?}");
        }
    }
}

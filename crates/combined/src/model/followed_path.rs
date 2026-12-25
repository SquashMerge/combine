//! The path of a project file that a Markdown panel follows (#380).

use std::fmt;

/// The longest path of a followed file.
pub const FOLLOWED_PATH_MAX_BYTES: usize = 1024;

/// A Markdown file of a project: its path relative to the project's folder, `/`-separated, with
/// no empty, `.` or `..` segment, no control character and nothing in `.git`. What the path
/// leads to once links are followed is checked at each read.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FollowedPath(String);

/// Why a path can't be followed. Shown as it reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FollowedPathRefusal {
    Outside,
    InsideGit,
    NotMarkdown,
    Invalid(&'static str),
}

impl fmt::Display for FollowedPathRefusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FollowedPathRefusal::Outside => f.write_str("the path leads outside the project"),
            FollowedPathRefusal::InsideGit => f.write_str("the path leads into .git"),
            FollowedPathRefusal::NotMarkdown => {
                f.write_str("only .md and .markdown files can be shown")
            }
            FollowedPathRefusal::Invalid(why) => write!(f, "the path isn't valid: {why}"),
        }
    }
}

impl std::error::Error for FollowedPathRefusal {}

/// Whether a path segment names a repository's own folder. In any case, since the file system
/// may ignore it.
pub fn names_git(segment: &[u8]) -> bool {
    segment.eq_ignore_ascii_case(b".git")
}

impl FollowedPath {
    /// The path as `panel.json` stores it.
    pub fn parse(path: &str) -> Result<FollowedPath, FollowedPathRefusal> {
        use FollowedPathRefusal::{InsideGit, Invalid, NotMarkdown, Outside};
        if path.is_empty() {
            return Err(Invalid("it is empty"));
        }
        if path.len() > FOLLOWED_PATH_MAX_BYTES {
            return Err(Invalid("it is longer than 1,024 bytes"));
        }
        if path.chars().any(char::is_control) {
            return Err(Invalid("it has a control character"));
        }
        if path.starts_with('/') {
            return Err(Invalid("it doesn't start in the project's folder"));
        }
        if path.split('/').any(|segment| segment == "..") {
            return Err(Outside);
        }
        if path
            .split('/')
            .any(|segment| segment.is_empty() || segment == ".")
        {
            return Err(Invalid("it has an empty or . segment"));
        }
        if path.split('/').any(|segment| names_git(segment.as_bytes())) {
            return Err(InsideGit);
        }
        let name = path.rsplit('/').next().unwrap_or(path);
        let markdown = name.rsplit_once('.').is_some_and(|(_, extension)| {
            extension.eq_ignore_ascii_case("md") || extension.eq_ignore_ascii_case("markdown")
        });
        if !markdown {
            return Err(NotMarkdown);
        }
        Ok(FollowedPath(path.to_owned()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl fmt::Display for FollowedPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

//! The Markdown files of a project that panels follow: read, watched and listed, never written.

use std::fmt;

use futures::stream::BoxStream;

use crate::model::{ContentHash, FollowedPath, SpaceId};

/// The most files one listing holds.
pub const FILE_LIST_MAX: usize = 5_000;
/// The most folder entries one listing looks at.
pub const FILE_LIST_ENTRIES_MAX: usize = 50_000;
/// The most bytes the paths of one listing take as JSON, each with its quotes and a comma, so
/// they fit one frame.
pub const FILE_LIST_MAX_BYTES: usize = 800_000;

/// A followed file's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedText {
    pub text: String,
    /// The hash of the text's bytes.
    pub hash: ContentHash,
}

/// Why a followed file can't be shown now. Shown as it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileProblem {
    Missing,
    /// The file or the project's folder can't be read. This, `Outside` and `InsideGit` may end
    /// without a change that [`ProjectFiles::changes`] reports.
    Unreadable(String),
    /// With links followed, the file is outside the project.
    Outside,
    /// With links followed, the file is in a `.git` folder.
    InsideGit,
    /// A folder, a pipe or a device.
    NotRegular,
    /// The file has more bytes than the read allowed.
    TooLarge {
        max_bytes: usize,
    },
    InvalidUtf8,
}

impl FileProblem {
    /// The problem's code on the wire.
    pub fn code(&self) -> &'static str {
        match self {
            FileProblem::Missing => "file_missing",
            FileProblem::Unreadable(_) => "file_unreadable",
            FileProblem::Outside | FileProblem::InsideGit => "file_outside",
            FileProblem::NotRegular => "file_not_regular",
            FileProblem::TooLarge { .. } => "too_large",
            FileProblem::InvalidUtf8 => "invalid_utf8",
        }
    }
}

/// `number` with a comma between each three digits.
pub(super) fn grouped(number: usize) -> String {
    let digits = number.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (at, digit) in digits.chars().enumerate() {
        if at > 0 && (digits.len() - at).is_multiple_of(3) {
            out.push(',');
        }
        out.push(digit);
    }
    out
}

impl fmt::Display for FileProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            FileProblem::Missing => f.write_str("the file doesn't exist"),
            FileProblem::Unreadable(detail) => write!(f, "the file can't be read: {detail}"),
            FileProblem::Outside => f.write_str("the path leads outside the project"),
            FileProblem::InsideGit => f.write_str("the path leads into .git"),
            FileProblem::NotRegular => f.write_str("it isn't a regular file"),
            FileProblem::TooLarge { max_bytes } => {
                write!(f, "the file is larger than {} bytes", grouped(*max_bytes))
            }
            FileProblem::InvalidUtf8 => f.write_str("the file isn't valid UTF-8"),
        }
    }
}

impl std::error::Error for FileProblem {}

/// A followed file may have changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FollowedChange {
    pub space: SpaceId,
    pub path: FollowedPath,
}

/// The Markdown files of a project.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileList {
    /// The files in shallower folders first, then in byte order.
    pub paths: Vec<FollowedPath>,
    /// True when a bound left files out, or may have.
    pub truncated: bool,
}

/// Reads and watches project files that panels follow. Implemented with I/O by an adapter.
pub trait ProjectFiles: Send + Sync {
    /// The file's text, when `<space>/<path>` with links followed is a regular file of at most
    /// `max_bytes` inside the project and not in a `.git` folder. Checked at each read. Blocks
    /// on the file system.
    fn read(
        &self,
        space: &SpaceId,
        path: &FollowedPath,
        max_bytes: usize,
    ) -> Result<FollowedText, FileProblem>;
    /// The first of `among` that leads to the file `path` leads to, with links followed and in
    /// the letters the disk has. None when `path` leads to no file that [`ProjectFiles::read`]
    /// would open. Blocks on the file system.
    fn same_file(
        &self,
        space: &SpaceId,
        path: &FollowedPath,
        among: &[FollowedPath],
    ) -> Option<FollowedPath>;
    /// Reports changes of these files of the space, and of no others, on
    /// [`ProjectFiles::changes`]. None ends the space's watch. A file that wasn't followed
    /// before is reported once at the start, so an edit made since the caller read it isn't
    /// lost. Returns at once: it does no file work and waits on none.
    fn follow(&self, space: &SpaceId, paths: &[FollowedPath]);
    /// The stream of changes of the followed files. A change noticed just before a file is no
    /// longer followed may still arrive. The first call gets it; later calls get an empty stream.
    fn changes(&self) -> BoxStream<'static, FollowedChange>;
    /// The project's Markdown files, for a person to choose from: without those in folders that
    /// are links, `node_modules` or `target`, and without names starting with `.`. It holds only
    /// paths that [`ProjectFiles::read`] takes, and stops at [`FILE_LIST_MAX`],
    /// [`FILE_LIST_ENTRIES_MAX`] and [`FILE_LIST_MAX_BYTES`]. A folder that can't be read is left
    /// out. Blocks on the file system.
    fn list_markdown(&self, space: &SpaceId) -> Result<FileList, String>;
}

//! The files of a web page: the `page/` folder of a panel, read, never written.

use std::fmt;
use std::io;

use crate::model::{ContentHash, SpaceId};

/// The folder of a panel that holds its page.
pub const PAGE_DIR: &str = "page";
/// The file a page opens with, in [`PAGE_DIR`].
pub const PAGE_INDEX: &str = "index.html";
/// The most files of a page.
pub const PAGE_FILES_MAX: usize = 500;
/// The most bytes of one file.
pub const PAGE_FILE_MAX_BYTES: u64 = 10_000_000;
/// The most bytes of all files.
pub const PAGE_MAX_BYTES: u64 = 20_000_000;
/// The most bytes of a file's path below [`PAGE_DIR`].
pub const PAGE_PATH_MAX_BYTES: usize = 512;
/// How deep a page's folders may nest.
pub const PAGE_DEPTH_MAX: usize = 16;

/// One file of a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageFile {
    /// Its path below [`PAGE_DIR`], with `/` between names.
    pub path: String,
    pub size: u64,
    pub hash: ContentHash,
}

/// Why a page's files can't be used. Shown as it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageProblem {
    NoIndex,
    /// A symbolic link, which could lead out of the page.
    Link(String),
    /// A pipe, a socket or a device, or a folder where [`PAGE_INDEX`] should be.
    NotRegular(String),
    /// A name that isn't UTF-8, holds a control character or a backslash, or is too long or deep.
    BadName,
    TooManyFiles,
    FileTooLarge(String),
    TooLarge,
    Unreadable(String),
    /// The files changed while they were read.
    Changing,
}

impl fmt::Display for PageProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageProblem::NoIndex => write!(f, "{PAGE_DIR}/{PAGE_INDEX} is missing"),
            PageProblem::Link(path) => {
                write!(f, "{path} is a symbolic link; a page holds only its own files")
            }
            PageProblem::NotRegular(path) => write!(f, "{path} isn't a regular file"),
            PageProblem::BadName => write!(
                f,
                "a file's name isn't plain UTF-8 text, or its path is longer than {PAGE_PATH_MAX_BYTES} bytes or {PAGE_DEPTH_MAX} folders"
            ),
            PageProblem::TooManyFiles => {
                write!(f, "the page has more than {PAGE_FILES_MAX} files")
            }
            PageProblem::FileTooLarge(path) => {
                write!(f, "{path} is over {} MB", PAGE_FILE_MAX_BYTES / 1_000_000)
            }
            PageProblem::TooLarge => {
                write!(f, "the page is over {} MB", PAGE_MAX_BYTES / 1_000_000)
            }
            PageProblem::Unreadable(detail) => write!(f, "the page can't be read: {detail}"),
            PageProblem::Changing => f.write_str("the page's files keep changing"),
        }
    }
}

/// What one look at a page found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageScan {
    /// What tells the panel's folder from every other one this disk has held, also from one
    /// deleted at the same path. `None` when there is no folder or the disk doesn't say when it
    /// was made.
    pub folder: Option<String>,
    /// Every file, by path in byte order. Names that start with a dot aren't part of a page.
    pub files: Result<Vec<PageFile>, PageProblem>,
}

/// What a panel's folder is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PanelIdentity {
    /// There is none, or something else is there.
    Missing,
    /// The disk doesn't tell it from another.
    Unknown,
    /// As [`PageScan::folder`] has it.
    Is(String),
}

/// Looks at the pages of a space's panels. Every call blocks. A symbolic link is never followed,
/// neither to the page nor within it.
pub trait PageFiles: Send + Sync {
    /// Reads and hashes the page of `panel`, within the limits.
    fn scan(&self, space: &SpaceId, panel: &str) -> PageScan;

    fn identity(&self, space: &SpaceId, panel: &str) -> PanelIdentity;

    /// The identity of the panel's folder, as [`PageScan::folder`] has it.
    fn folder(&self, space: &SpaceId, panel: &str) -> Option<String> {
        match self.identity(space, panel) {
            PanelIdentity::Is(folder) => Some(folder),
            PanelIdentity::Missing | PanelIdentity::Unknown => None,
        }
    }

    /// The bytes of `file`, or `None` when the file isn't the one the scan found any more, or the
    /// panel's folder isn't the one with the identity `folder`.
    fn read(&self, space: &SpaceId, panel: &str, folder: &str, file: &PageFile) -> Option<Vec<u8>>;

    /// Removes those of `files` that are still the ones the scan found, then the folders of the
    /// page and the panel's own that are empty.
    fn remove(&self, space: &SpaceId, panel: &str, files: &[PageFile]);

    /// 32 random bytes, in lowercase hex.
    fn random_key(&self) -> io::Result<String>;
}

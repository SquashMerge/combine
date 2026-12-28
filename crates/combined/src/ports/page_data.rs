//! What a web page saves: one JSON text in its panel's folder, beside the page.

use std::fmt;

use crate::model::SpaceId;

/// The file of a panel that holds what its page saved. It is no part of the page, so writing it
/// makes no new version.
pub const PAGE_DATA_FILE: &str = "saved.json";

/// Why a page's data couldn't be read or saved. Shown to the page as it reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageDataError {
    /// Another folder, or none, is where the page was, or the panel is being removed.
    Elsewhere,
    /// The page may not run any more.
    NotAllowed,
    TooLarge,
    NotJson,
    /// What is on disk isn't JSON: someone else wrote it, or emptied it.
    Broken,
    /// Something that isn't a regular file has the name.
    NotRegular,
    Io(String),
}

impl fmt::Display for PageDataError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PageDataError::Elsewhere => f.write_str("the page's folder isn't there any more"),
            PageDataError::NotAllowed => f.write_str("the page may not run any more"),
            PageDataError::TooLarge => write!(
                f,
                "a page saves at most {} bytes",
                combine_protocol::PAGE_STORE_MAX
            ),
            PageDataError::NotJson => f.write_str("what a page saves must be JSON"),
            PageDataError::Broken => write!(f, "{PAGE_DATA_FILE} doesn't hold JSON"),
            PageDataError::NotRegular => write!(f, "{PAGE_DATA_FILE} isn't a regular file"),
            PageDataError::Io(detail) => write!(f, "the disk refused: {detail}"),
        }
    }
}

/// Keeps what web pages save. Every call blocks. `folder` is the identity of the panel's folder
/// that the page was approved in ([`PageScan::folder`](super::PageScan::folder)); another folder
/// at the same path is another page.
pub trait PageDataStore: Send + Sync {
    /// What the page last saved, which is JSON; `None` when nothing is.
    fn load(
        &self,
        space: &SpaceId,
        panel: &str,
        folder: &str,
    ) -> Result<Option<Vec<u8>>, PageDataError>;

    /// Puts `json` in place of what was saved, whole or not at all. `may` says whether the page
    /// still may save, and is asked last, when all that is left is to put the new file in place.
    fn save(
        &self,
        space: &SpaceId,
        panel: &str,
        folder: &str,
        json: &[u8],
        may: &dyn Fn() -> bool,
    ) -> Result<(), PageDataError>;

    /// Notes what is saved now, unless the store knows already, so that [`PageDataStore::remove`]
    /// can tell it from a later edit by someone else.
    fn note(&self, space: &SpaceId, panel: &str);

    /// Removes the saved text of a panel that is being removed, if it is still the one last
    /// noted, loaded or saved. `panel.json` is gone by then, so no save can come after.
    fn remove(&self, space: &SpaceId, panel: &str);
}

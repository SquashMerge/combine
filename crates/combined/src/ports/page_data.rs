//! What a web page saves: one JSON text in its panel's folder, beside the page.

use std::fmt;

use crate::model::SpaceId;

/// The file of a panel that holds what its page saved. It is no part of the page, so writing it
/// makes no new version.
pub const PAGE_DATA_FILE: &str = "saved.json";

/// Where a page keeps what it saves.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DataPlace {
    /// The identity of the panel's folder that the page may run in
    /// ([`PageScan::folder`](super::PageScan::folder)); another folder at the same path is another
    /// page.
    pub folder: String,
    /// The file in it: [`PAGE_DATA_FILE`], or a plugin's page's own.
    pub file: String,
}

/// Whether a panel's folder may hold what a page saved under this name: [`PAGE_DATA_FILE`], or
/// `saved-<16 hex digits>.json` of a plugin's page.
pub fn is_page_data_file(name: &str) -> bool {
    let own = name
        .strip_prefix("saved-")
        .and_then(|rest| rest.strip_suffix(".json"));
    let is_hash =
        |own: &str| own.len() == 16 && own.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    name == PAGE_DATA_FILE || own.is_some_and(is_hash)
}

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
            PageDataError::Broken => f.write_str("the file it saved doesn't hold JSON"),
            PageDataError::NotRegular => f.write_str("the file it saves in isn't a regular file"),
            PageDataError::Io(detail) => write!(f, "the disk refused: {detail}"),
        }
    }
}

/// Keeps what web pages save. Every call blocks.
pub trait PageDataStore: Send + Sync {
    /// What the page last saved, which is JSON; `None` when nothing is.
    fn load(
        &self,
        space: &SpaceId,
        panel: &str,
        place: &DataPlace,
    ) -> Result<Option<Vec<u8>>, PageDataError>;

    /// Puts `json` in place of what was saved, whole or not at all. `may` says whether the page
    /// still may save, and is asked last, when all that is left is to put the new file in place.
    fn save(
        &self,
        space: &SpaceId,
        panel: &str,
        place: &DataPlace,
        json: &[u8],
        may: &dyn Fn() -> bool,
    ) -> Result<(), PageDataError>;

    /// Notes what is saved now, by every page that was at the panel, unless the store knows already,
    /// so that [`PageDataStore::remove`] can tell it from a later edit by someone else.
    fn note(&self, space: &SpaceId, panel: &str);

    /// Removes the saved texts of a panel that is being removed, each if it is still the one last
    /// noted, loaded or saved. `panel.json` is gone by then, so no save can come after.
    fn remove(&self, space: &SpaceId, panel: &str);
}

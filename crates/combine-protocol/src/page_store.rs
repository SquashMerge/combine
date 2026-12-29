//! What a web page keeps on its host with `combine.save` (protocol 28, #458): one JSON text for
//! each page, read and written by the app for the page that asked. The daemon checks the page's
//! approval and its key each time.

use serde::{Deserialize, Serialize};

use crate::ids::RequestId;

/// The most bytes of JSON a page keeps.
pub const PAGE_STORE_MAX: usize = 1_000_000;

/// The most loads and saves a connection may have unanswered. With a text of 1 MB each, that is what
/// it can make the daemon hold.
pub const PAGE_ASKS_MAX: usize = 8;

/// The most bytes of a text in one frame. A key typed in a terminal waits behind the part that is
/// under way, so the app sends the next one only when the last has arrived.
pub const PAGE_SAVE_PART: usize = 16 * 1024;

/// Asks for what a page has saved. The daemon answers with [`PageData`](crate::PageData) frames,
/// `size` 0 when nothing is saved, or with an `error`: `not_approved` when the page may not load
/// or isn't the one of `key`, and else as [`PageVersion`](crate::PageVersion)'s.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LoadPageData {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    /// The page's key, as `page_files` gave it.
    pub key: String,
    /// The edition of a plugin's page, as `page_files` gave it. Another one than now is refused
    /// with `not_approved`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
}

/// Saves a page's JSON text of `size` bytes in place of what it had. The text follows in
/// [`PageDataPart`]s, and a connection sends one text at a time. Answered `page_data_saved` once it
/// is on disk, or an `error` and nothing changes; parts that come after an error are ignored.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SavePageData {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub key: String,
    /// As in [`LoadPageData`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    pub size: u64,
}

/// The next part of the text a [`SavePageData`] announced: frame kind 6 from the app, never JSON.
/// The payload is the request (u64) and at most [`PAGE_SAVE_PART`] bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDataPart {
    pub request: RequestId,
    pub bytes: Vec<u8>,
}

/// That many bytes of a text arrived at the daemon, which wants more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDataArrived {
    pub request: RequestId,
    pub bytes: u32,
}

/// Answers [`SavePageData`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageDataSaved {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

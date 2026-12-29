//! Web pages on the wire (protocol 25): what `panels` says of one, the files of a version, and the
//! user's decisions about it. A page is code from the project's folder, so the daemon hands out
//! the files of a version only once that version may load.

use serde::{Deserialize, Serialize};

use crate::ids::RequestId;

/// Why a page's version waits for the user.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PageAskReason {
    /// Nothing was ever decided about it here: it came with the project.
    Found,
    /// Another folder was at its place when it was decided on: it was deleted and came back.
    Elsewhere,
    /// It isn't the version the user opened.
    Changed,
    /// It names a site it wasn't allowed.
    Sites,
    /// Its approval was taken back.
    Revoked,
    /// The disk can't tell its folder from another, so no approval would hold.
    NoIdentity,
    /// It is a plugin's page, and its panel isn't approved.
    Panel,
}

/// What a panel of a plugin that draws its own page adds to [`PageSummary`] (protocol 32, #554).
/// Its panel's approval is the page's too: `approve_page`, `allow_page_changes` and `revoke_page`
/// refuse such a page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PagePlugin {
    /// Which approved install the page is of, and which page. The app only compares it: after an
    /// update with the same page files the version and the key stay and this doesn't, and a view of
    /// another edition must close.
    pub edition: String,
    /// The selection keys the page may set.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selects: Vec<String>,
    /// The selection keys the page is told of.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub follows: Vec<String>,
    /// The plugin's panel type to offer where pages can't be shown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub without_pages: Option<String>,
}

/// What a web panel, or a plugin's panel that draws its own page, adds to its `panels` entry. The
/// panel may load `version` while `ask` is left out; without a `version` its files haven't been
/// read whole yet, and `problem` says why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageSummary {
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub version: Option<String>,
    /// The sites it may reach, or `["*"]`; empty for none.
    pub hosts: Vec<String>,
    /// How many files the version has, and their bytes in all.
    pub files: u64,
    pub bytes: u64,
    /// An agent on this host made it, or the user allowed its changes: later versions load
    /// without asking.
    pub made_here: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ask: Option<PageAskReason>,
    /// The sites it wasn't allowed yet, while `ask` is `sites`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub new_hosts: Vec<String>,
    /// Files that differ from the version last allowed, when the daemon still knows that one;
    /// `changed_more` counts those left out.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changed: Vec<String>,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub changed_more: u64,
    /// Why the files, as they are now, aren't `version`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
    /// A random value that lives as long as the page's folder; the name of its stored data comes
    /// from it. Sent also while the page asks or is revoked, since clearing that data needs it.
    /// Left out while nothing was decided about the page. That of a plugin's page is made from the
    /// folder and the plugin's name, major and panel type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Set for a plugin's page.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub plugin: Option<Box<PagePlugin>>,
}

fn is_zero(count: &u64) -> bool {
    *count == 0
}

/// Asks for the files of a page's version. The daemon answers `page_files`, `page_problem` while
/// the entry has a `problem` and the version may load, or an `error`: `version_changed` when the
/// page is at another version, `not_approved` when the version waits for the user, and
/// `unknown_space`, `unknown_panel` or `invalid_request` (also while it holds no version).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageVersion {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
}

/// Asks for one file of a page's version. The daemon answers with [`PageData`] frames, or with an
/// `error` as [`PageVersion`]'s, also after some of the frames: the file then is to be dropped.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReadPageFile {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
    pub path: String,
}

/// Lets one version of a page load. The daemon answers `page_approved` once that is on disk, or
/// an `error` and approves nothing: `version_changed` when the page isn't at `version` any more.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ApprovePage {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
}

/// Lets a page load at `version` and at each later one that adds no site. Answered as
/// [`ApprovePage`] is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllowPageChanges {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
}

/// Takes a page's approval back. It holds at once; the daemon answers `page_revoked` once it is on
/// disk, or an `error` saying that it lasts until the daemon restarts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RevokePage {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// One file of a page's version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFileInfo {
    /// Its path in the page's folder.
    pub path: String,
    pub size: u64,
    /// SHA-256 of its bytes, in lowercase hex.
    pub hash: String,
}

/// Answers [`PageVersion`]: every file of the version, by path.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageFiles {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
    /// The record's, as in [`PageSummary`]: the page this is, whatever was at the panel before.
    pub key: String,
    /// Of a plugin's page only: which approved install it is, as in [`PagePlugin`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    pub hosts: Vec<String>,
    pub files: Vec<PageFileInfo>,
}

/// Answers [`PageVersion`] when the page is at that version, which may load, but its files on disk
/// aren't it now.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageProblem {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
    /// As in [`PageFiles`]. Two pages can have the same version, so it alone allows nothing.
    pub key: String,
}

/// Part of a file of a page: frame kind 6, never JSON. The parts of one request come in order,
/// `offset` counts the bytes before this one, and the file is whole at `size`. An empty file is one
/// empty part.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageData {
    pub request: RequestId,
    pub offset: u64,
    pub size: u64,
    pub bytes: Vec<u8>,
}

/// Answers [`ApprovePage`] and [`AllowPageChanges`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageApproved {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
    pub version: String,
    /// Later versions load too.
    pub changes: bool,
}

/// Answers [`RevokePage`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageRevoked {
    pub request: RequestId,
    pub space: String,
    pub panel: String,
}

/// Pushed to every app connection when a page's version, or whether it may load, changed, whatever
/// space the app watches. An open view of any other version than `version` is out of date; without
/// `allowed` it must close. One of a plugin's page must also close when `edition` is another one,
/// and it stays open, out of date, for a message with its `edition` and no `version`: nobody can say
/// just now whether it may run.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PageChanged {
    pub space: String,
    pub panel: String,
    /// `null` when the page is gone, closed, or not read yet.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub version: Option<String>,
    pub allowed: bool,
    /// As in [`PageSummary`]. Another key than before is another page at the same panel.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub key: Option<String>,
    /// Of a plugin's page only: which approved install it is, as in [`PagePlugin`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edition: Option<String>,
    /// The files as they are now aren't the version, so no other view of the page should start.
    /// [`PageSummary`] says why. Absent when they are.
    #[serde(default, skip_serializing_if = "crate::codec::is_false")]
    pub problem: bool,
}

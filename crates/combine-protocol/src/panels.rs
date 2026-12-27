//! A space's panels on the wire: the entries of `panels`, a panel's state,
//! renderer and error, and the render status a client reports.
//!
//! Panel and space IDs are opaque strings the daemon validates, not the codec.

use serde::{Deserialize, Deserializer, Serialize};
use serde_json::value::RawValue;

use crate::codec::is_false;
use crate::pages::PageSummary;
use crate::plugin_management::PluginTarget;
use crate::results::ResultAnnouncement;

/// How a panel's source is drawn. `records` is a panel of typed records: a plugin panel's
/// loader result, or a static panel's records file. `web` is a panel whose source is a folder of
/// files: `panels` says which version of them it is at, and no panel reply carries them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Renderer {
    Mermaid,
    Markdown,
    Records,
    Web,
}

/// Where a panel's revision is in the daemon's checks. `validated_parser_only`
/// means only a parser checked the source; `untrusted` waits for the user's
/// trust approval; `removed` is the state of a closed panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelState {
    Validating,
    Fetching,
    Validated,
    ValidatedParserOnly,
    Failed,
    Untrusted,
    Removed,
}

/// Whether a client drew a panel's revision.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RenderStatus {
    Rendered,
    RenderFailed,
}

/// Why a panel's revision failed a check or failed to draw. `code` is short
/// and machine-readable; `message` is for people. `line` and `column` locate
/// the error in the source, counted from 1, and `snippet` is the source text
/// there; each is `None` when the check doesn't know it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelError {
    pub code: String,
    pub message: String,
    pub line: Option<u32>,
    pub column: Option<u32>,
    pub snippet: Option<String>,
}

/// Who made a panel: the user, or an agent in a terminal slot (`slot` is
/// `None` when it isn't known). Repo files name slots, never terminals.
///
/// It decodes through a flat struct, like [`SpawnSource`](crate::SpawnSource).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", try_from = "RawCreatedBy")]
pub enum CreatedBy {
    User,
    Agent { slot: Option<String> },
}

#[derive(Deserialize)]
struct RawCreatedBy {
    #[serde(rename = "type")]
    kind: String,
    slot: Option<String>,
}

impl TryFrom<RawCreatedBy> for CreatedBy {
    type Error = String;

    fn try_from(raw: RawCreatedBy) -> Result<CreatedBy, String> {
        match raw.kind.as_str() {
            "user" => Ok(CreatedBy::User),
            "agent" => Ok(CreatedBy::Agent { slot: raw.slot }),
            other => Err(format!("unknown creator `{}`", crate::codec::clip(other))),
        }
    }
}

/// Where a panel lives: `persistent` in the project's `.workspace/`, `scratch` in the daemon's data.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PanelLifetime {
    Persistent,
    Scratch,
}

/// A persistent panel closed this run with its files kept, as `panels` lists
/// it under `closed`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClosedPanel {
    pub id: String,
    pub title: Option<String>,
    pub renderer: Renderer,
}

/// How often a plugin panel's loader runs: `interval` every `interval_secs`
/// seconds, `manual` only when asked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RefreshKind {
    Interval,
    Manual,
}

/// A plugin panel's refresh policy. `interval_secs` is set exactly when `policy`
/// is `interval`; both fields are always present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelRefresh {
    pub policy: RefreshKind,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub interval_secs: Option<u32>,
}

/// The active fill, independent of the kind that produced the last good result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelKind {
    pub id: String,
    pub hash: String,
}

fn optional_panel_kind<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<PanelKind>, D::Error> {
    let Some(raw) = Option::<Box<RawValue>>::deserialize(deserializer)? else {
        return Ok(None);
    };
    if !raw.get().starts_with('{') {
        return Err(serde::de::Error::custom(
            "a panel kind must be a JSON object or null",
        ));
    }
    serde_json::from_str(raw.get())
        .map(Some)
        .map_err(serde::de::Error::custom)
}

/// What a plugin panel adds to its `panels` entry. `reference` is
/// `<plugin>@<major>/<panel type>`. `refresh` and `manifest_hash` are `null`
/// until the daemon has read the panel's plugin, and `announcement` is `null`
/// while the panel has no visible result. `selection_empty` is omitted unless the
/// resolved dependent panel has no followed input for this connection.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PluginPanel {
    pub reference: String,
    #[serde(deserialize_with = "optional_panel_kind")]
    pub kind: Option<PanelKind>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub refresh: Option<PanelRefresh>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub manifest_hash: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub announcement: Option<ResultAnnouncement>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub selection_empty: bool,
    /// Protocol 23 (#425): the target generation of the failed run this connection is shown,
    /// while the panel has no result to announce. A Retry names it, so it can only rerun that
    /// failure. Omitted otherwise.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::codec::deserialize_present"
    )]
    pub failed_generation: Option<u64>,
    /// The installed plugin whose sources to review, when the failed panel's plugin declares one
    /// that isn't approved. Omitted otherwise, and boxed as `PanelSummary::file` is.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::codec::deserialize_present"
    )]
    pub source_approval: Option<Box<PluginTarget>>,
    /// The worktree a local changes panel was made to show, as its `panel.json` names it, also when
    /// it is gone. Omitted for the space's folder and for every other panel (version 25).
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::codec::deserialize_present"
    )]
    pub worktree: Option<Box<String>>,
    /// The topics an Events panel shows, as its `topics` parameter holds them: 1 to 16 names and
    /// prefixes of at most 128 bytes, separated by single spaces. Omitted while its parameters
    /// can't be used, and for every other panel (version 25). Boxed, as few panels have it and a
    /// long list of them is decoded within a bound.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "crate::codec::deserialize_present"
    )]
    pub topics: Option<Box<String>>,
}

pub const DETAIL_HANDLE_PREFIX: &str = "@detail/";
pub const DETAIL_TITLE_MAX: usize = 128;
/// What the names of the private views of reviews start with. It has a slash, so no panel folder
/// can have such a name.
pub const REVIEWS_HANDLE_PREFIX: &str = "@reviews/";
/// The private view of the reviews of the branch in a space's own folder. That of another worktree
/// has a name of its own after the prefix (version 27).
pub const REVIEWS_HANDLE: &str = "@reviews/branch";

/// A private View identity: positive daemon serial and a zero-based slot.
pub fn detail_handle_parts(handle: &str) -> Option<(u64, usize)> {
    let (serial, slot) = handle.strip_prefix(DETAIL_HANDLE_PREFIX)?.split_once('/')?;
    if !matches!(serial.as_bytes().first(), Some(b'1'..=b'9'))
        || !serial.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let slot = match slot {
        "0" => 0,
        "1" => 1,
        "2" => 2,
        _ => return None,
    };
    Some((serial.parse().ok()?, slot))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DetailModalView {
    pub panel: String,
    pub title: String,
    pub state: PanelState,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub error: Option<PanelError>,
    pub plugin: PluginPanel,
}

/// One panel of a space, as `panels` lists it: its current revision, and that
/// revision's state. `error` is set while `state` is `failed`. `lifetime` says
/// where the panel lives. `plugin` is `null` for a static panel. `file` is set for a Markdown
/// panel that follows a project file, and left out for every other; it is boxed because a frame
/// can hold thousands of entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelSummary {
    pub id: String,
    pub title: Option<String>,
    pub renderer: Renderer,
    pub revision: u64,
    pub state: PanelState,
    pub error: Option<PanelError>,
    pub created_by: Option<CreatedBy>,
    pub lifetime: PanelLifetime,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub plugin: Option<PluginPanel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<Box<FollowedFile>>,
    /// What is known of a web panel's page; left out for every other panel. Boxed as `file` is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub page: Option<Box<PageSummary>>,
}

/// The project file a panel shows. `path` is relative to the project's folder. `problem` says why
/// the file can't be shown now, while the panel still shows its last text; a panel that has no
/// text is `failed` and its `error` says why.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FollowedFile {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub problem: Option<String>,
}

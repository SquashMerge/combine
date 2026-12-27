//! Loader results on the wire: the descriptor a client draws a result by, the announcement of a
//! panel's current result, the result itself as exact JSON text, and the parameters of an execution
//! manifest.

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::value::RawValue;

use crate::codec::{bad_json, deserialize_present, is_false};
use crate::error::DecodeError;
use crate::threads::Subject;

const NOT_ARRAY: &str = "records must be a JSON array";
const NOT_OBJECT_OR_ARRAY: &str = "a result must be a JSON object or array";

/// The type of a `combine/row@1` column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ColumnKind {
    Text,
    Number,
    Time,
    Url,
    State,
    User,
    Tags,
}

/// One column of a `combine/row@1` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultColumn {
    pub id: String,
    pub label: String,
    #[serde(rename = "type")]
    pub kind: ColumnKind,
}

/// What the x axis of a `combine/series@1` result holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum XAxis {
    Time,
    Category,
}

/// The view inputs of a result: its record type, and the columns of a row result or the x axis
/// of a series result, `null` otherwise. Every field is always present.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultDescriptor {
    pub record_type: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub columns: Option<Vec<ResultColumn>>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub x_axis: Option<XAxis>,
}

/// Whether a retained result is current, behind a failed run, or stale. A background refresh
/// that fails on a later page (`later_page_failed`) doesn't make the result `Failed`, and it
/// replaces an earlier run's failure.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResultMark {
    Current,
    Failed,
    Stale,
}

/// An operation git has under way in a panel's repository.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GitOperation {
    Merge,
    Rebase,
    CherryPick,
    Revert,
}

/// What the result of a local changes panel (`combine@1/changes`) is a diff of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultChanges {
    /// The name compared with: `origin/main`, `HEAD`, or what was chosen.
    pub base: String,
    /// The base commit; `null` before the first commit.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub commit: Option<String>,
    /// `null` for a detached `HEAD`.
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub branch: Option<String>,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub doing: Option<GitOperation>,
    pub conflicts: u64,
    pub new_files_left_out: u64,
    /// The space's folder inside the repository, ending in `/`, which the files' paths start
    /// below; omitted at the top.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub prefix: String,
    /// The worktree the files are in, as git lists it; omitted for the space's own (version 25).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub worktree: Option<String>,
}

/// What a plugin panel's `panels` entry says about its current result: enough to ask for it with
/// `get_panel_result` and to describe it, with no records.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultAnnouncement {
    pub result_id: u64,
    /// The generation that produced the retained result, not necessarily the current target.
    pub generation: u64,
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub target_generation: Option<u64>,
    pub descriptor_hash: String,
    pub record_type: String,
    pub bytes: u64,
    pub records: u64,
    pub errors: u64,
    pub records_capped: bool,
    pub as_of_ms: u64,
    pub finished_ms: u64,
    pub mark: ResultMark,
    /// True only for a current loader publication by this target, not a reused result.
    #[serde(default, skip_serializing_if = "is_false")]
    pub fresh_publication: bool,
    /// The IDs of the target's kept later pages for this connection, oldest first; at most
    /// [`LATER_PAGES_MAX`]. Absent on the wire when empty. Evicted pages stay listed.
    #[serde(
        default,
        skip_serializing_if = "Vec::is_empty",
        deserialize_with = "deserialize_later_pages"
    )]
    pub later_pages: Vec<u64>,
    /// What the result is of, when it was loaded for a selection.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub subject: Option<Box<Subject>>,
    /// Set for a local changes panel only.
    #[serde(
        default,
        deserialize_with = "deserialize_present",
        skip_serializing_if = "Option::is_none"
    )]
    pub changes: Option<Box<ResultChanges>>,
}

/// The most later pages one announcement lists.
pub const LATER_PAGES_MAX: usize = 64;

fn deserialize_later_pages<'de, D: Deserializer<'de>>(
    deserializer: D,
) -> Result<Vec<u64>, D::Error> {
    let pages = Vec::<u64>::deserialize(deserializer)?;
    if pages.len() > LATER_PAGES_MAX {
        return Err(<D::Error as serde::de::Error>::custom(
            "later_pages lists more than 64 pages",
        ));
    }
    Ok(pages)
}

/// A result: one JSON object or array, kept as the exact JSON text it arrived as. It is written
/// back byte for byte, and two results are equal when their text is. It is never decoded into a
/// tree, which can hold far more memory than its text, and its text isn't escaped again.
///
/// It decodes only straight from serde_json, as the codec decodes every message. serde's
/// buffered forms (internally tagged or untagged enums, `flatten`) can't carry it.
#[derive(Debug, Clone)]
pub struct ResultJson(Box<RawValue>);

impl ResultJson {
    /// Takes a result's JSON text. Text that isn't exactly one JSON object or array is a
    /// [`DecodeError::BadJson`].
    pub fn new(json: String) -> Result<ResultJson, DecodeError> {
        let raw = RawValue::from_string(json).map_err(|e| bad_json(&e))?;
        ResultJson::from_raw(raw).map_err(|detail| DecodeError::BadJson {
            detail: detail.to_owned(),
        })
    }

    /// The result's JSON text, exactly as it was received or given.
    pub fn as_str(&self) -> &str {
        self.0.get()
    }

    fn from_raw(raw: Box<RawValue>) -> Result<ResultJson, &'static str> {
        let text = raw.get().trim_start_matches([' ', '\t', '\n', '\r']);
        if text.starts_with('{') || text.starts_with('[') {
            Ok(ResultJson(raw))
        } else {
            Err(NOT_OBJECT_OR_ARRAY)
        }
    }
}

impl PartialEq for ResultJson {
    fn eq(&self, other: &ResultJson) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for ResultJson {}

impl Serialize for ResultJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for ResultJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<ResultJson, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        ResultJson::from_raw(raw).map_err(<D::Error as serde::de::Error>::custom)
    }
}

/// The records of a `panel_result_append`: one JSON array, kept as the exact JSON text it arrived
/// as, like [`ResultJson`]. It is never decoded into a tree.
///
/// It decodes only straight from serde_json, as the codec decodes every message.
#[derive(Debug, Clone)]
pub struct RecordsJson(Box<RawValue>);

impl RecordsJson {
    /// Takes the JSON text of an array. Text that isn't exactly one JSON array is a
    /// [`DecodeError::BadJson`].
    pub fn new(json: String) -> Result<RecordsJson, DecodeError> {
        let raw = RawValue::from_string(json).map_err(|e| bad_json(&e))?;
        RecordsJson::from_raw(raw).map_err(|detail| DecodeError::BadJson {
            detail: detail.to_owned(),
        })
    }

    /// The array's JSON text, exactly as it was received or given.
    pub fn as_str(&self) -> &str {
        self.0.get()
    }

    fn from_raw(raw: Box<RawValue>) -> Result<RecordsJson, &'static str> {
        let text = raw.get().trim_start_matches([' ', '\t', '\n', '\r']);
        if text.starts_with('[') {
            Ok(RecordsJson(raw))
        } else {
            Err(NOT_ARRAY)
        }
    }
}

impl PartialEq for RecordsJson {
    fn eq(&self, other: &RecordsJson) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for RecordsJson {}

impl Serialize for RecordsJson {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        self.0.serialize(serializer)
    }
}

impl<'de> Deserialize<'de> for RecordsJson {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<RecordsJson, D::Error> {
        let raw = Box::<RawValue>::deserialize(deserializer)?;
        RecordsJson::from_raw(raw).map_err(<D::Error as serde::de::Error>::custom)
    }
}

/// Where an execution manifest's parameter got its value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ParamSource {
    Panel,
    Setting,
    Default,
}

/// One resolved parameter of an execution manifest. `setting` names the space setting a `setting`
/// value came from, and is `null` otherwise. Every field is required.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ManifestParam {
    pub name: String,
    pub value: serde_json::Value,
    pub from: ParamSource,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    pub setting: Option<String>,
}

//! The kind file's metamodel: what a kind file holds, the order its checks run in, and the
//! hashes of the kind and of its contract (SPEC.md, Panel kinds).

use std::fmt;

use combine_protocol::KindDefinition;
use serde_json::{json, Value};

use crate::core::canonical::{canonical_json, sha256_hex};
use crate::core::records::{Paging, PagingMode, RecordType, Schema, SchemaError, SchemaRoot};
use crate::model::{parse_strict, valid_param_name, KindId, StrictJsonError, StrictValue};
use crate::ports::RecordSchema;

/// The most bytes a kind file holds.
pub const KIND_FILE_MAX_BYTES: usize = 65_536;

const KEY_WANTED: &str = "a key: a-z, 0-9 and _, 1 to 64 bytes, starting with a letter";
const POINTER_WANTED: &str = "a JSON pointer";

/// What a kind's records are.
#[derive(Debug)]
pub enum KindRecord {
    /// A registry record type.
    Registry(RecordType),
    /// The kind's own record schema.
    Own(Schema),
}

/// What a kind's selection sets and reads. `sets`, `value` and `schema` are all set or all
/// absent.
#[derive(Debug)]
pub struct KindSelection {
    sets: Option<String>,
    value: Option<String>,
    schema: Option<Schema>,
    reads: Option<String>,
}

impl KindSelection {
    pub fn sets(&self) -> Option<&str> {
        self.sets.as_deref()
    }

    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    pub fn schema(&self) -> Option<&Schema> {
        self.schema.as_ref()
    }

    pub fn reads(&self) -> Option<&str> {
        self.reads.as_deref()
    }
}

/// A kind that passed the metamodel's checks.
#[derive(Debug)]
pub struct Kind {
    id: KindId,
    major: u32,
    definition: Value,
    raw_definition: KindDefinition,
    record: KindRecord,
    selection: Option<KindSelection>,
    paging: Option<Paging>,
    kind_hash: String,
    contract_hash: String,
}

impl PartialEq for Kind {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
            && self.major == other.major
            && self.raw_definition == other.raw_definition
    }
}

impl Kind {
    pub fn id(&self) -> &KindId {
        &self.id
    }

    pub fn major(&self) -> u32 {
        self.major
    }

    /// The kind file as JSON.
    pub fn definition(&self) -> &Value {
        &self.definition
    }

    pub fn raw_definition(&self) -> &KindDefinition {
        &self.raw_definition
    }

    pub fn title(&self) -> &str {
        self.definition
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or_default()
    }

    pub fn description(&self) -> Option<&str> {
        self.definition.get("description").and_then(Value::as_str)
    }

    /// The view, opaque until the view model reads it.
    pub fn view(&self) -> Option<&Value> {
        self.definition.get("view")
    }

    pub fn record(&self) -> &KindRecord {
        &self.record
    }

    pub fn selection(&self) -> Option<&KindSelection> {
        self.selection.as_ref()
    }

    /// The kind file's `paging` member as written.
    pub fn paging_json(&self) -> Option<&Value> {
        self.definition.get("paging")
    }

    pub fn paging(&self) -> Option<&Paging> {
        self.paging.as_ref()
    }

    /// The SHA-256 of the canonical kind file.
    pub fn kind_hash(&self) -> &str {
        &self.kind_hash
    }

    /// The SHA-256 of the canonical record, selection and paging.
    pub fn contract_hash(&self) -> &str {
        &self.contract_hash
    }

    /// The name of the record type the kind's records have: the registry's name, or
    /// `<plugin>/<kind>@<major>` for the kind's own schema.
    pub fn record_type_name(&self) -> String {
        match &self.record {
            KindRecord::Registry(record_type) => record_type.name().to_owned(),
            KindRecord::Own(_) => self.id.record_type_name(self.major),
        }
    }

    /// What the host validator checks this kind's records with.
    pub fn record_schema(&self) -> RecordSchema {
        match &self.record {
            KindRecord::Registry(record_type) => record_type.record_schema(),
            KindRecord::Own(schema) => RecordSchema::Kind {
                record_type: self.record_type_name(),
                schema: canonical_json(schema.json()).into(),
            },
        }
    }
}

/// Why a kind file was refused. Members are named by pointer; no value is quoted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KindRefusal {
    DescriptorDependent(RecordType),
    TooLarge(usize),
    Strict(StrictJsonError),
    NotAnObject,
    UnknownMember(String),
    Missing(String),
    Version,
    WrongType {
        pointer: String,
        wanted: &'static str,
    },
    UnknownRecordType,
    Schema {
        at: &'static str,
        error: SchemaError,
    },
    SelectionTogether,
}

/// A refused kind file and the kind it was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KindError {
    pub id: KindId,
    pub refusal: KindRefusal,
}

impl fmt::Display for KindError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let id = &self.id;
        match &self.refusal {
            KindRefusal::DescriptorDependent(record_type) => write!(
                f,
                "the kind {id} names {}, which needs columns or x_axis that a kind can't declare in M4",
                record_type.name()
            ),
            KindRefusal::TooLarge(n) => write!(
                f,
                "the kind {id} is {n} bytes; a kind file holds at most {KIND_FILE_MAX_BYTES}"
            ),
            KindRefusal::Strict(error) => write!(f, "the kind {id} isn't strict JSON: {error}"),
            KindRefusal::NotAnObject => write!(f, "the kind {id} isn't a JSON object"),
            KindRefusal::UnknownMember(pointer) => {
                write!(f, "the kind {id} has {pointer}, which a kind file doesn't take")
            }
            KindRefusal::Missing(pointer) => write!(f, "the kind {id} needs {pointer}"),
            KindRefusal::Version => write!(f, "the kind {id}: /version must be 1"),
            KindRefusal::WrongType { pointer, wanted } => {
                write!(f, "the kind {id}: {pointer} must be {wanted}")
            }
            KindRefusal::UnknownRecordType => {
                write!(f, "the kind {id}: /record names no registry record type")
            }
            KindRefusal::Schema { at, error } => {
                write!(f, "the kind {id}: {at}{}: {}", error.pointer, error.refusal)
            }
            KindRefusal::SelectionTogether => {
                write!(f, "the kind {id}: /selection needs sets, value and schema together")
            }
        }
    }
}

impl std::error::Error for KindError {}

/// Checks `bytes` as the kind file of `id` at `major`. The checks run in a fixed order and the
/// first failure is the one reported: size, strict JSON, an object root, members outside the
/// shape in file order, then `version`, `title`, `description`, `record`, `selection`, `paging`
/// and `view`.
pub fn parse_kind(id: KindId, major: u32, bytes: &[u8]) -> Result<Kind, KindError> {
    parse(&id, major, bytes).map_err(|refusal| KindError { id, refusal })
}

fn parse(id: &KindId, major: u32, bytes: &[u8]) -> Result<Kind, KindRefusal> {
    if bytes.len() > KIND_FILE_MAX_BYTES {
        return Err(KindRefusal::TooLarge(bytes.len()));
    }
    let parsed = parse_strict(bytes).map_err(KindRefusal::Strict)?;
    let StrictValue::Object(members) = &parsed else {
        return Err(KindRefusal::NotAnObject);
    };
    unknown_member(
        members,
        "",
        &[
            "version",
            "title",
            "description",
            "record",
            "selection",
            "paging",
            "view",
        ],
    )?;
    let get = |name: &str| parsed.get(name);
    let version = get("version").ok_or_else(|| missing("/version"))?;
    if version.as_number().and_then(|n| n.as_u64()) != Some(1) {
        return Err(KindRefusal::Version);
    }
    let title = get("title").ok_or_else(|| missing("/title"))?;
    if title.as_str().is_none() {
        return Err(wrong("/title", "a string"));
    }
    if let Some(description) = get("description") {
        if description.as_str().is_none() {
            return Err(wrong("/description", "a string"));
        }
    }
    let record = record(get("record").ok_or_else(|| missing("/record"))?)?;
    let selection = get("selection").map(selection).transpose()?;
    let paging = get("paging").map(paging).transpose()?;
    if get("view").is_none() {
        return Err(missing("/view"));
    }

    let definition = parsed.to_value();
    let raw_definition = serde_json::from_slice(bytes).map_err(|error| {
        KindRefusal::Strict(StrictJsonError::Json {
            line: error.line(),
            column: error.column(),
        })
    })?;
    let member = |name: &str| definition.get(name).cloned().unwrap_or(Value::Null);
    let contract = json!({
        "paging": member("paging"),
        "record": member("record"),
        "selection": member("selection"),
    });
    Ok(Kind {
        id: id.clone(),
        major,
        kind_hash: sha256_hex(&canonical_json(&definition)),
        contract_hash: sha256_hex(&canonical_json(&contract)),
        definition,
        raw_definition,
        record,
        selection,
        paging,
    })
}

fn missing(pointer: &str) -> KindRefusal {
    KindRefusal::Missing(pointer.to_owned())
}

fn wrong(pointer: &str, wanted: &'static str) -> KindRefusal {
    KindRefusal::WrongType {
        pointer: pointer.to_owned(),
        wanted,
    }
}

fn unknown_member(
    members: &[(String, StrictValue)],
    parent: &str,
    allowed: &[&str],
) -> Result<(), KindRefusal> {
    match members
        .iter()
        .find(|(name, _)| !allowed.contains(&name.as_str()))
    {
        Some((name, _)) => Err(KindRefusal::UnknownMember(format!(
            "{parent}/{}",
            name.replace('~', "~0").replace('/', "~1")
        ))),
        None => Ok(()),
    }
}

fn record(value: &StrictValue) -> Result<KindRecord, KindRefusal> {
    match value {
        StrictValue::String(name) => match RecordType::from_name(name) {
            // A page's value isn't a record, so no View could show it.
            None | Some(RecordType::Page) => Err(KindRefusal::UnknownRecordType),
            Some(record_type @ (RecordType::Row | RecordType::Series)) => {
                Err(KindRefusal::DescriptorDependent(record_type))
            }
            Some(record_type) => Ok(KindRecord::Registry(record_type)),
        },
        StrictValue::Object(_) => Schema::from_value_limited(value.to_value(), SchemaRoot::Object)
            .map(KindRecord::Own)
            .map_err(|error| KindRefusal::Schema {
                at: "/record",
                error,
            }),
        _ => Err(wrong(
            "/record",
            "a registry record type's name or a schema object",
        )),
    }
}

fn selection(value: &StrictValue) -> Result<KindSelection, KindRefusal> {
    let Some(members) = value.as_object() else {
        return Err(wrong("/selection", "an object"));
    };
    unknown_member(members, "/selection", &["sets", "value", "schema", "reads"])?;
    let together = ["sets", "value", "schema"]
        .iter()
        .filter(|name| value.get(name).is_some())
        .count();
    if together != 0 && together != 3 {
        return Err(KindRefusal::SelectionTogether);
    }
    let key = |name: &str, pointer: &str| -> Result<Option<String>, KindRefusal> {
        match value.get(name) {
            None => Ok(None),
            Some(StrictValue::String(text)) if valid_param_name(text) => Ok(Some(text.clone())),
            Some(_) => Err(wrong(pointer, KEY_WANTED)),
        }
    };
    let sets = key("sets", "/selection/sets")?;
    let pointer = match value.get("value") {
        None => None,
        Some(StrictValue::String(text)) if valid_pointer(text) => Some(text.clone()),
        Some(_) => return Err(wrong("/selection/value", POINTER_WANTED)),
    };
    let schema = value
        .get("schema")
        .map(|schema| {
            Schema::from_value_limited(schema.to_value(), SchemaRoot::Any).map_err(|error| {
                KindRefusal::Schema {
                    at: "/selection/schema",
                    error,
                }
            })
        })
        .transpose()?;
    let reads = key("reads", "/selection/reads")?;
    Ok(KindSelection {
        sets,
        value: pointer,
        schema,
        reads,
    })
}

fn paging(value: &StrictValue) -> Result<Paging, KindRefusal> {
    let Some(members) = value.as_object() else {
        return Err(wrong("/paging", "an object"));
    };
    unknown_member(members, "/paging", &["mode", "key"])?;
    let mode = match value.get("mode") {
        None => return Err(missing("/paging/mode")),
        Some(StrictValue::String(text)) if text == "append" => PagingMode::Append,
        Some(StrictValue::String(text)) if text == "snapshot" => PagingMode::Snapshot,
        Some(_) => return Err(wrong("/paging/mode", "append or snapshot")),
    };
    let key = match value.get("key") {
        None => return Err(missing("/paging/key")),
        Some(StrictValue::String(text)) if valid_pointer(text) => text.clone(),
        Some(_) => return Err(wrong("/paging/key", POINTER_WANTED)),
    };
    Ok(Paging { mode, key })
}

/// An RFC 6901 pointer: empty, or starting with `/`, with every `~` followed by `0` or `1`.
fn valid_pointer(text: &str) -> bool {
    if text.is_empty() {
        return true;
    }
    if !text.starts_with('/') {
        return false;
    }
    let bytes = text.as_bytes();
    bytes
        .iter()
        .enumerate()
        .all(|(at, byte)| *byte != b'~' || matches!(bytes.get(at + 1), Some(b'0' | b'1')))
}

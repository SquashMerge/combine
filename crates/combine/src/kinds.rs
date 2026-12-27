//! The kind file's metamodel: what a kind file holds, the order its checks run in, and the
//! hashes of the kind and of its contract. It mirrors `combined`'s `core/kinds/definition.rs`
//! and `core/canonical.rs` in check order, refusal text and `Display`; `tests/kind_parity.rs`
//! locks the two together. Pure: no I/O.

use std::collections::BTreeMap;
use std::fmt;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

pub use crate::plugin_manifest::valid_kind_name;
use crate::plugin_manifest::{
    valid_param_name, valid_plugin_name, ManifestError, ManifestErrorKind, PluginManifest,
};
use crate::schema_subset::{load_limited, SchemaError, SchemaRoot};
use crate::strict_json::{parse_strict, StrictJsonError, StrictValue};

/// The most bytes a kind file holds.
pub const KIND_FILE_MAX_BYTES: usize = 65_536;

/// The record types a daemon ships, as a kind file's `record` and a panel type's `produces`
/// name them.
pub const RECORD_TYPES: [&str; 10] = [
    "combine/row@1",
    "combine/issue@1",
    "combine/pull_request@1",
    "combine/check@1",
    "combine/log@1",
    "combine/series@1",
    "combine/issue_detail@1",
    "combine/pull_request_detail@1",
    "combine/diff@1",
    "combine/object@1",
];

/// The record types whose descriptor needs columns or an x axis, which a kind can't declare.
const DESCRIPTOR_DEPENDENT: [&str; 2] = ["combine/row@1", "combine/series@1"];

const KEY_WANTED: &str = "a key: a-z, 0-9 and _, 1 to 64 bytes, starting with a letter";
const POINTER_WANTED: &str = "a JSON pointer";

/// A kind's id: the plugin that provides it and its name in that plugin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindId {
    plugin: String,
    kind: String,
}

impl KindId {
    /// The id of `kind` in `plugin`, when both are valid names.
    pub fn new(plugin: &str, kind: &str) -> Option<KindId> {
        (valid_plugin_name(plugin) && valid_kind_name(kind)).then(|| KindId {
            plugin: plugin.to_owned(),
            kind: kind.to_owned(),
        })
    }

    pub fn plugin(&self) -> &str {
        &self.plugin
    }

    pub fn kind(&self) -> &str {
        &self.kind
    }
}

impl fmt::Display for KindId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.plugin, self.kind)
    }
}

/// The canonical text of `value`: object keys in byte order at every level, no whitespace, and
/// each leaf as `serde_json` writes it.
pub fn canonical_json(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Array(items) => {
            out.push('[');
            for (at, item) in items.iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(map) => {
            let mut entries: Vec<(&String, &Value)> = map.iter().collect();
            entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
            out.push('{');
            for (at, (key, item)) in entries.into_iter().enumerate() {
                if at > 0 {
                    out.push(',');
                }
                out.push_str(&leaf(&Value::String(key.clone())));
                out.push(':');
                write_value(item, out);
            }
            out.push('}');
        }
        other => out.push_str(&leaf(other)),
    }
}

fn leaf(value: &Value) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
}

/// The SHA-256 of `text` as 64 lowercase hex digits.
fn sha256_hex(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// What a kind's records are.
#[derive(Debug)]
pub enum KindRecord {
    /// A registry record type, by name.
    Registry(&'static str),
    /// The kind's own record schema.
    Own(Value),
}

/// What a kind's selection sets and reads. `sets`, `value` and `schema` are all set or all
/// absent.
#[derive(Debug)]
pub struct KindSelection {
    sets: Option<String>,
    value: Option<String>,
    schema: Option<Value>,
    reads: Option<String>,
}

impl KindSelection {
    pub fn sets(&self) -> Option<&str> {
        self.sets.as_deref()
    }

    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }

    pub fn schema(&self) -> Option<&Value> {
        self.schema.as_ref()
    }

    pub fn reads(&self) -> Option<&str> {
        self.reads.as_deref()
    }
}

/// How a kind's records page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PagingMode {
    Append,
    Snapshot,
}

/// A kind's paging: its mode and the pointer of a record's key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Paging {
    pub mode: PagingMode,
    pub key: String,
}

/// A kind that passed the metamodel's checks.
#[derive(Debug)]
pub struct Kind {
    id: KindId,
    major: u32,
    definition: Value,
    record: KindRecord,
    selection: Option<KindSelection>,
    paging: Option<Paging>,
    kind_hash: String,
    contract_hash: String,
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

    pub fn record(&self) -> &KindRecord {
        &self.record
    }

    pub fn selection(&self) -> Option<&KindSelection> {
        self.selection.as_ref()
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
}

/// Why a kind file was refused. Members are named by pointer; no value is quoted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KindRefusal {
    DescriptorDependent(&'static str),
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
                "the kind {id} names {record_type}, which needs columns or x_axis that a kind can't declare in M4"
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
        StrictValue::String(name) => match RECORD_TYPES.iter().find(|known| **known == name) {
            None => Err(KindRefusal::UnknownRecordType),
            Some(known) if DESCRIPTOR_DEPENDENT.contains(known) => {
                Err(KindRefusal::DescriptorDependent(known))
            }
            Some(known) => Ok(KindRecord::Registry(known)),
        },
        StrictValue::Object(_) => load_limited(value.to_value(), SchemaRoot::Object)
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
            load_limited(schema.to_value(), SchemaRoot::Any).map_err(|error| KindRefusal::Schema {
                at: "/selection/schema",
                error,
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

fn refuse(kind: ManifestErrorKind, detail: String) -> ManifestError {
    ManifestError::new(kind, detail)
}

/// Phase 4 of the plugin checks, after `check_loader_files`; the first failure wins. It mirrors
/// `combined`'s `check_plugin_kinds` and returns the parsed kinds by name.
///
/// 1. Each kind file parses, in list order, as `<plugin>/<name>` at the release's major.
/// 2. A kind that sets a key sets it with the same `selection.schema` as the first earlier kind
///    that sets it.
/// 3. For each panel type that fills a kind, in byte order, each own `reads` entry names a kind
///    that sets a key, and not a key an earlier own entry already names.
pub fn check_kinds(
    manifest: &PluginManifest,
    files: &[(&str, &[u8])],
) -> Result<BTreeMap<String, Kind>, ManifestError> {
    let major = manifest.release.major;
    let mut kinds: BTreeMap<String, Kind> = BTreeMap::new();
    let mut setters: Vec<(String, String, String)> = Vec::new();
    for name in &manifest.kinds {
        let path = format!("kinds/{name}.json");
        let Some((_, bytes)) = files.iter().find(|(file, _)| *file == path) else {
            continue;
        };
        let Some(id) = KindId::new(&manifest.name, name) else {
            continue;
        };
        let kind = parse_kind(id, major, bytes)
            .map_err(|error| refuse(ManifestErrorKind::Kind, error.to_string()))?;
        if let Some(selection) = kind.selection() {
            if let (Some(key), Some(schema)) = (selection.sets(), selection.schema()) {
                let text = canonical_json(schema);
                match setters.iter().find(|(earlier, ..)| earlier == key) {
                    Some((_, earlier_id, earlier_text)) if *earlier_text != text => {
                        return Err(refuse(
                            ManifestErrorKind::Kind,
                            format!(
                                "the kinds {earlier_id} and {} set {key} with different selection.schema",
                                kind.id()
                            ),
                        ));
                    }
                    Some(_) => {}
                    None => setters.push((key.to_owned(), kind.id().to_string(), text)),
                }
            }
        }
        kinds.insert(name.clone(), kind);
    }

    for (t, panel) in &manifest.panels {
        if panel.kind.is_none() {
            continue;
        }
        let Some(reads) = &panel.reads else { continue };
        let mut keys: Vec<(usize, &str)> = Vec::new();
        for (i, reference) in reads.iter().enumerate() {
            if reference.plugin != manifest.name || reference.major != major {
                continue;
            }
            let Some(kind) = kinds.get(&reference.kind) else {
                continue;
            };
            let Some(key) = kind.selection().and_then(KindSelection::sets) else {
                return Err(refuse(
                    ManifestErrorKind::Panel,
                    format!("panels.{t}.reads[{i}] names {reference}, whose kind sets no key"),
                ));
            };
            if let Some((j, _)) = keys.iter().find(|(_, earlier)| *earlier == key) {
                return Err(refuse(
                    ManifestErrorKind::Panel,
                    format!(
                        "panels.{t}.reads[{i}] names {reference}, which sets {key} as reads[{j}] does"
                    ),
                ));
            }
            keys.push((i, key));
        }
    }
    Ok(kinds)
}

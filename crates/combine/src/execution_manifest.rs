//! The execution manifest version 2 as the CLI reads and shows it (SPEC.md, Security model):
//! the parse that refuses anything the display doesn't show, and the lines that display it.
//! The daemon writes the text and hashes it; `combine trust approve` shows what the hash covers.

use std::collections::BTreeMap;

use serde_json::{Map, Value};

use crate::approvals::quote_word;
use crate::trust::quote_value;

/// The one manifest version the CLI reads.
pub const EXECUTION_MANIFEST_VERSION: u64 = 2;

/// The kind a panel type fills, as the manifest holds it.
#[derive(Debug, Clone, PartialEq)]
pub struct FilledKind {
    /// `<plugin>/<kind>`.
    pub id: String,
    pub major: u64,
    pub contract: String,
    /// A registry record type's name or a schema object.
    pub record: Value,
    /// The kind file's `selection` member as written.
    pub selection: Option<Value>,
    /// (mode, key).
    pub paging: Option<(String, String)>,
}

/// One selection key a panel reads.
#[derive(Debug, Clone, PartialEq)]
pub enum Read {
    /// The filled kind's own default read.
    Default { key: String },
    /// A kind the panel type names in `reads`.
    Reference {
        key: String,
        kind: String,
        value: String,
        schema: Value,
    },
}

/// An execution manifest as the display and the approval use it. Every field of the hashed text
/// is here: the display is drawn from it alone, never from the panel's status.
#[derive(Debug, Clone, PartialEq)]
pub struct Manifest {
    pub space: String,
    pub plugin_name: String,
    pub release: String,
    /// `host` or `project`.
    pub scope: String,
    pub plugin_hash: String,
    pub panel_type: String,
    pub cli: Vec<String>,
    pub mcp: Vec<String>,
    /// (mode, key).
    pub paging: Option<(String, String)>,
    pub params: BTreeMap<String, Value>,
    pub settings: BTreeMap<String, Value>,
    pub kind: Option<FilledKind>,
    pub reads: Vec<Read>,
}

/// The object's fields, when it has exactly `names`.
fn exactly<'a>(value: &'a Value, names: &[&str]) -> Option<&'a Map<String, Value>> {
    let object = value.as_object()?;
    (object.len() == names.len() && names.iter().all(|name| object.contains_key(*name)))
        .then_some(object)
}

fn strings(value: &Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(str::to_owned))
        .collect()
}

fn paging(value: &Value) -> Option<Option<(String, String)>> {
    match value {
        Value::Null => Some(None),
        paging => {
            let paging = exactly(paging, &["key", "mode"])?;
            Some(Some((
                paging["mode"].as_str()?.to_owned(),
                paging["key"].as_str()?.to_owned(),
            )))
        }
    }
}

fn filled_kind(value: &Value) -> Option<Option<FilledKind>> {
    if value.is_null() {
        return Some(None);
    }
    let kind = exactly(
        value,
        &["contract", "id", "major", "paging", "record", "selection"],
    )?;
    let id = kind["id"].as_str()?;
    id.split_once('/')?;
    let record = kind["record"].clone();
    if !record.is_string() && !record.is_object() {
        return None;
    }
    let selection = match &kind["selection"] {
        Value::Null => None,
        selection if selection.is_object() => Some(selection.clone()),
        _ => return None,
    };
    Some(Some(FilledKind {
        id: id.to_owned(),
        major: kind["major"].as_u64()?,
        contract: kind["contract"].as_str()?.to_owned(),
        record,
        selection,
        paging: paging(&kind["paging"])?,
    }))
}

fn read(value: &Value) -> Option<Read> {
    let read = exactly(value, &["key", "kind", "schema", "value"])?;
    let key = read["key"].as_str()?.to_owned();
    match (&read["kind"], &read["schema"], &read["value"]) {
        (Value::Null, Value::Null, Value::Null) => Some(Read::Default { key }),
        (Value::String(kind), schema @ Value::Object(_), Value::String(pointer)) => {
            Some(Read::Reference {
                key,
                kind: kind.clone(),
                value: pointer.clone(),
                schema: schema.clone(),
            })
        }
        _ => None,
    }
}

/// The manifest, or `None` when it holds anything the display doesn't show: a field it doesn't
/// know, a version other than 2, a kind or a read that isn't whole.
pub fn parse(text: &str) -> Option<Manifest> {
    let value: Value = serde_json::from_str(text).ok()?;
    let top = exactly(
        &value,
        &[
            "capabilities",
            "kind",
            "paging",
            "panel_type",
            "params",
            "plugin",
            "reads",
            "settings",
            "space",
            "version",
        ],
    )?;
    if top["version"] != EXECUTION_MANIFEST_VERSION {
        return None;
    }
    let plugin = exactly(&top["plugin"], &["hash", "name", "release", "scope"])?;
    let scope = plugin["scope"].as_str()?;
    if scope != "host" && scope != "project" {
        return None;
    }
    let capabilities = exactly(&top["capabilities"], &["cli", "mcp"])?;
    let object = |value: &Value| -> Option<BTreeMap<String, Value>> {
        Some(
            value
                .as_object()?
                .iter()
                .map(|(name, value)| (name.clone(), value.clone()))
                .collect(),
        )
    };
    Some(Manifest {
        space: top["space"].as_str()?.to_owned(),
        plugin_name: plugin["name"].as_str()?.to_owned(),
        release: plugin["release"].as_str()?.to_owned(),
        scope: scope.to_owned(),
        plugin_hash: plugin["hash"].as_str()?.to_owned(),
        panel_type: top["panel_type"].as_str()?.to_owned(),
        cli: strings(&capabilities["cli"])?,
        mcp: strings(&capabilities["mcp"])?,
        paging: paging(&top["paging"])?,
        params: object(&top["params"])?,
        settings: object(&top["settings"])?,
        kind: filled_kind(&top["kind"])?,
        reads: top["reads"]
            .as_array()?
            .iter()
            .map(read)
            .collect::<Option<Vec<_>>>()?,
    })
}

impl Manifest {
    /// `<plugin>@<major>/<panel type>`, the plugin's major being the release's first number.
    pub fn reference(&self) -> String {
        let major = self.release.split('.').next().unwrap_or_default();
        format!(
            "{}@{major}/{}",
            quote_word(&self.plugin_name),
            quote_word(&self.panel_type)
        )
    }

    /// The plugin line: its name, release, scope and hash.
    pub fn plugin_line(&self) -> String {
        let scope = match self.scope.as_str() {
            "host" => "for this host",
            _ => "for this project",
        };
        format!(
            "{} {} {scope}, plugin hash {}",
            quote_word(&self.plugin_name),
            quote_word(&self.release),
            quote_word(&self.plugin_hash)
        )
    }
}

fn words(labels: &[String]) -> String {
    let labels: Vec<String> = labels.iter().map(|label| quote_word(label)).collect();
    labels.join(", ")
}

/// The capabilities line: `none`, or the CLI labels and the MCP tools the plugin declares.
pub fn capabilities_line(manifest: &Manifest) -> String {
    let mut parts = Vec::new();
    if !manifest.cli.is_empty() {
        parts.push(format!("cli {}", words(&manifest.cli)));
    }
    if !manifest.mcp.is_empty() {
        parts.push(format!("mcp {}", words(&manifest.mcp)));
    }
    if parts.is_empty() {
        "  capabilities: none".to_owned()
    } else {
        format!("  capabilities: {}", parts.join("; "))
    }
}

fn paging_text(paging: &Option<(String, String)>) -> String {
    match paging {
        None => "none".to_owned(),
        Some((mode, key)) => format!(
            "mode {}, key {}",
            quote_value(&Value::String(mode.clone())),
            quote_value(&Value::String(key.clone()))
        ),
    }
}

/// The panel's paging line.
pub fn paging_line(manifest: &Manifest) -> String {
    format!("  paging: {}", paging_text(&manifest.paging))
}

/// The lines for the kind the panel type fills.
pub fn kind_lines(manifest: &Manifest) -> Vec<String> {
    let Some(kind) = &manifest.kind else {
        return vec!["  kind: none".to_owned()];
    };
    let (plugin, name) = kind.id.split_once('/').unwrap_or((&kind.id, ""));
    vec![
        format!(
            "  kind: {}@{}/{}, contract hash {}",
            quote_word(plugin),
            kind.major,
            quote_word(name),
            quote_word(&kind.contract)
        ),
        format!("    record: {}", quote_value(&kind.record)),
        match &kind.selection {
            None => "    selection: none".to_owned(),
            Some(selection) => format!("    selection: {}", quote_value(selection)),
        },
        format!("    paging: {}", paging_text(&kind.paging)),
    ]
}

/// The lines for the selection keys the panel reads.
pub fn read_lines(manifest: &Manifest) -> Vec<String> {
    if manifest.reads.is_empty() {
        return vec!["  reads: none".to_owned()];
    }
    let mut lines = vec!["  reads:".to_owned()];
    for read in &manifest.reads {
        lines.push(match read {
            Read::Default { key } => format!("    {} (the kind's default)", quote_word(key)),
            Read::Reference {
                key,
                kind,
                value,
                schema,
            } => format!(
                "    {} from {}, value {}, schema {}",
                quote_word(key),
                quote_word(kind),
                quote_value(&Value::String(value.clone())),
                quote_value(schema)
            ),
        });
    }
    lines
}

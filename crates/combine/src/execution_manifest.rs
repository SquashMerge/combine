//! The execution manifest version 2 as the CLI reads and shows it (SPEC.md, Security model):
//! the parse that refuses anything the display doesn't show, and the lines that display it.
//! The daemon writes the text and hashes it; `combine trust approve` shows what the hash covers.

use std::collections::BTreeMap;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::approvals::quote_word;
use crate::kinds::{canonical_json, Kind, PagingMode};
use crate::plugin_manifest::{KindRef, PluginManifest, RefreshPolicy};
use crate::trust::quote_value;

/// The one manifest version the CLI reads.
pub const EXECUTION_MANIFEST_VERSION: u64 = 2;

/// What every place where a panel that draws its own page can be approved says, as the app does.
pub const PAGE_LINE: &str = "This plugin draws panels with its own code. That code sees the \
    data its panels load and what you select under the keys it follows, and can't use the \
    internet.";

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
    /// The filled kind's own default read, or a key a page's loader runs again for.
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
    /// Whether the plugin's own page draws the panel.
    pub page: bool,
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
    let mut names = vec![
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
    ];
    // Only a panel that draws its own page has the member, and it is always true.
    let page = match value.get("page") {
        None => false,
        Some(Value::Bool(true)) => {
            names.push("page");
            true
        }
        Some(_) => return None,
    };
    let top = exactly(&value, &names)?;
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
        page,
        reads: top["reads"]
            .as_array()?
            .iter()
            .map(read)
            .collect::<Option<Vec<_>>>()?,
    })
}

fn text(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_default()
}

fn paging_json(paging: &Option<(String, String)>) -> String {
    match paging {
        Some((mode, key)) => format!("{{\"key\":{},\"mode\":{}}}", text(key), text(mode)),
        None => "null".to_owned(),
    }
}

/// A map of values as compact JSON with its keys in byte order.
fn compact_json(values: &BTreeMap<String, Value>) -> String {
    let entries: Vec<String> = values
        .iter()
        .map(|(key, value)| {
            format!(
                "{}:{}",
                text(key),
                serde_json::to_string(value).unwrap_or_default()
            )
        })
        .collect();
    format!("{{{}}}", entries.join(","))
}

impl FilledKind {
    /// The manifest's view of `kind`.
    pub fn of(kind: &Kind) -> FilledKind {
        let member = |name: &str| kind.definition().get(name).cloned();
        FilledKind {
            id: kind.id().to_string(),
            major: u64::from(kind.major()),
            contract: kind.contract_hash().to_owned(),
            record: member("record").unwrap_or(Value::Null),
            selection: member("selection"),
            paging: kind.paging().map(|paging| {
                let mode = match paging.mode {
                    PagingMode::Append => "append",
                    PagingMode::Snapshot => "snapshot",
                };
                (mode.to_owned(), paging.key.clone())
            }),
        }
    }
}

impl Read {
    /// The read of the key the kind `kind` sets, for the reference `reference`; none when the
    /// kind sets no key.
    fn of_reference(reference: &KindRef, kind: &Kind) -> Option<Read> {
        let selection = kind.selection()?;
        Some(Read::Reference {
            key: selection.sets()?.to_owned(),
            kind: reference.to_string(),
            value: selection.value()?.to_owned(),
            schema: kind.definition().get("selection")?.get("schema")?.clone(),
        })
    }

    /// The read of the key the kind's own selection reads; none when it reads none.
    fn of_default(kind: &Kind) -> Option<Read> {
        Some(Read::Default {
            key: kind.selection()?.reads()?.to_owned(),
        })
    }
}

/// The manifest of the panel type `panel_type` of an approved plugin, for a panel in `space`
/// under `scope` (`host` or `project`). `resolve` finds the kind a reference names. A kind that
/// doesn't resolve, or a reference that sets no key, is an error.
#[allow(clippy::too_many_arguments)]
pub fn panel_manifest(
    space: &str,
    scope: &str,
    plugin: &PluginManifest,
    plugin_hash: &str,
    panel_type: &str,
    params: &BTreeMap<String, Value>,
    settings: &BTreeMap<String, Value>,
    resolve: &dyn Fn(&KindRef) -> Option<Kind>,
) -> Result<Manifest, String> {
    let panel = plugin
        .panels
        .get(panel_type)
        .ok_or_else(|| format!("the plugin has no panel type \"{panel_type}\""))?;
    let paging = panel.paging.as_ref().and_then(|paging| {
        let text = |name: &str| paging.get(name)?.as_str().map(str::to_owned);
        Some((text("mode")?, text("key")?))
    });
    let find = |reference: &KindRef| {
        resolve(reference).ok_or_else(|| format!("the kind {reference} doesn't resolve"))
    };
    let mut kind = None;
    let mut reads = Vec::new();
    if let Some(filled) = &panel.kind {
        let found = find(filled)?;
        match &panel.reads {
            Some(references) => {
                for reference in references {
                    let followed = find(reference)?;
                    reads
                        .push(Read::of_reference(reference, &followed).ok_or_else(|| {
                            format!("the kind {reference} sets no selection key")
                        })?);
                }
            }
            None if matches!(panel.refresh, RefreshPolicy::OnEvent { .. }) => {}
            None => reads.extend(Read::of_default(&found)),
        }
        kind = Some(FilledKind::of(&found));
    }
    if let Some(page) = &panel.page {
        let keys = page.loads_for.iter().cloned();
        reads.extend(keys.map(|key| Read::Default { key }));
    }
    Ok(Manifest {
        space: space.to_owned(),
        plugin_name: plugin.name.clone(),
        release: plugin.release.to_string(),
        scope: scope.to_owned(),
        plugin_hash: plugin_hash.to_owned(),
        panel_type: panel_type.to_owned(),
        cli: plugin.capabilities.clone(),
        mcp: plugin.mcp_capabilities.clone(),
        paging,
        params: params.clone(),
        settings: settings.clone(),
        kind,
        page: panel.page.is_some(),
        reads,
    })
}

impl Manifest {
    /// Compact JSON with its keys in byte order at every level: the text the hash covers, the
    /// same bytes the daemon writes.
    pub fn canonical_json(&self) -> String {
        let labels = |labels: &[String]| {
            let labels: Vec<String> = labels.iter().map(|label| text(label)).collect();
            labels.join(",")
        };
        let kind = match &self.kind {
            Some(kind) => format!(
                "{{\"contract\":{},\"id\":{},\"major\":{},\"paging\":{},\"record\":{},\"selection\":{}}}",
                text(&kind.contract),
                text(&kind.id),
                kind.major,
                paging_json(&kind.paging),
                canonical_json(&kind.record),
                kind.selection
                    .as_ref()
                    .map_or("null".to_owned(), canonical_json),
            ),
            None => "null".to_owned(),
        };
        let reads: Vec<String> = self
            .reads
            .iter()
            .map(|read| match read {
                Read::Default { key } => format!(
                    "{{\"key\":{},\"kind\":null,\"schema\":null,\"value\":null}}",
                    text(key)
                ),
                Read::Reference {
                    key,
                    kind,
                    value,
                    schema,
                } => format!(
                    "{{\"key\":{},\"kind\":{},\"schema\":{},\"value\":{}}}",
                    text(key),
                    text(kind),
                    canonical_json(schema),
                    text(value),
                ),
            })
            .collect();
        format!(
            "{{\"capabilities\":{{\"cli\":[{}],\"mcp\":[{}]}},\"kind\":{},{}\"paging\":{},\"panel_type\":{},\"params\":{},\"plugin\":{{\"hash\":{},\"name\":{},\"release\":{},\"scope\":{}}},\"reads\":[{}],\"settings\":{},\"space\":{},\"version\":{}}}",
            labels(&self.cli),
            labels(&self.mcp),
            kind,
            if self.page { "\"page\":true," } else { "" },
            paging_json(&self.paging),
            text(&self.panel_type),
            compact_json(&self.params),
            text(&self.plugin_hash),
            text(&self.plugin_name),
            text(&self.release),
            text(&self.scope),
            reads.join(","),
            compact_json(&self.settings),
            text(&self.space),
            EXECUTION_MANIFEST_VERSION,
        )
    }

    /// The lowercase hex SHA-256 of the canonical text.
    pub fn manifest_hash(&self) -> String {
        Sha256::digest(self.canonical_json().as_bytes())
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect()
    }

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

/// What a panel that draws its own page may do; no line for any other.
pub fn page_line(manifest: &Manifest) -> Option<String> {
    manifest.page.then(|| format!("  page: {PAGE_LINE}"))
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
    let default = if manifest.page {
        "the loader runs again for it"
    } else {
        "the kind's default"
    };
    let mut lines = vec!["  reads:".to_owned()];
    for read in &manifest.reads {
        lines.push(match read {
            Read::Default { key } => format!("    {} ({default})", quote_word(key)),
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

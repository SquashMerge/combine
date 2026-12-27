//! The files of a view panel: `panel.json`, the content file and `scratch.json`. Pure.

use combine_protocol::{
    CreatedBy, DaemonMessage, EncodeError, PageHosts, Panel, PanelError, PanelState, Renderer,
    RequestId, WireMessage, MAX_FRAME_LEN,
};
use serde::Serialize;
use serde_json::{Map, Value};
use std::collections::BTreeMap;

use crate::core::panels::{PanelSkip, PANEL_FILE, PANEL_MAX_BYTES, SLOT_RULE};
use crate::core::records_panel::records_parts;
use crate::model::{
    valid_param_name, FollowedPath, FollowedPathRefusal, PanelBody, PanelId, PluginPanelFile,
    PluginRef, SpaceId, TileId, ViewPanelFile, PARAMS_MAX,
};

pub const MERMAID_FILE: &str = "diagram.mmd";
pub const MARKDOWN_FILE: &str = "content.md";
pub const RECORDS_FILE: &str = "records.json";
/// The first file of a web panel's page, from the panel's folder.
pub const PAGE_INDEX_FILE: &str = "page/index.html";
pub const SCRATCH_FILE: &str = "scratch.json";
pub const DS_STORE: &str = ".DS_Store";
/// The largest source the daemon validates.
pub const SOURCE_MAX_BYTES: usize = 204_800;
/// The largest text a file panel shows. It reaches a client in parts, each in its own frame.
pub const FOLLOWED_MAX_BYTES: usize = 2_097_152;
/// The bound a content file is read with: a source this big is still hashed, so the echo of a
/// daemon write is ignored.
pub const CONTENT_READ_MAX_BYTES: usize = MAX_FRAME_LEN as usize;
pub const PANEL_ERROR_TEXT_MAX: usize = 1_024;
pub const TITLE_MAX_BYTES: usize = 1_024;
pub const IDEMPOTENCY_KEY_MAX_BYTES: usize = 256;
pub const SCRATCH_FILE_MAX_BYTES: usize = 8_192;

pub(crate) const TITLE_RULE: &str =
    "must be a string of 1 to 1024 bytes with no control characters";
pub(crate) const KEY_RULE: &str = "must be a string of 1 to 256 bytes with no control characters";
const RENDERER_RULE: &str = "must be \"mermaid\", \"markdown\", \"records\" or \"web\"";
const HOSTS_RULE: &str = "must be a list of site names, or [\"*\"]";
const FILE_RENDERER_RULE: &str = "only a markdown panel can name a file";
const PARAMS_NAME_RULE: &str =
    "has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter";
const CREATED_BY_RULE: &str =
    "must be {\"type\":\"user\"} or {\"type\":\"agent\",\"slot\":<slot or null>}";

/// The content file of a panel drawn by `renderer`: none for a web page, which is a folder.
pub fn content_file(renderer: Renderer) -> Option<&'static str> {
    match renderer {
        Renderer::Mermaid => Some(MERMAID_FILE),
        Renderer::Markdown => Some(MARKDOWN_FILE),
        Renderer::Records => Some(RECORDS_FILE),
        Renderer::Web => None,
    }
}

/// The content file a panel with `body` has in its folder: none for a plugin panel, whose data a
/// loader makes, for a file panel, whose text is a project file, and for a web panel, whose page is
/// read apart.
pub fn content_name(body: &PanelBody) -> Option<&'static str> {
    match body {
        PanelBody::Static(renderer) => content_file(*renderer),
        PanelBody::Plugin(_) | PanelBody::File(_) | PanelBody::Web(_) => None,
    }
}

/// The project file `input` names, as a person or an agent writes it: relative to the project's
/// folder `root`, or absolute and under it as text.
pub fn followed_path(root: &str, input: &str) -> Result<FollowedPath, FollowedPathRefusal> {
    if !input.starts_with('/') {
        return FollowedPath::parse(input.strip_prefix("./").unwrap_or(input));
    }
    let inside = input
        .strip_prefix(root.trim_end_matches('/'))
        .and_then(|rest| rest.strip_prefix('/'))
        .ok_or(FollowedPathRefusal::Outside)?;
    FollowedPath::parse(inside)
}

/// The bound a read of `file` is given.
pub fn panel_file_bound(file: &str) -> usize {
    if file == PANEL_FILE || file == SCRATCH_FILE {
        PANEL_MAX_BYTES as usize
    } else {
        CONTENT_READ_MAX_BYTES
    }
}

/// `text` cut to at most `max` bytes on a character boundary.
pub fn clip_text(text: &str, max: usize) -> &str {
    let mut end = text.len().min(max);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

fn text_ok(text: &str, max: usize) -> bool {
    !text.is_empty() && text.len() <= max && !text.chars().any(char::is_control)
}

/// Whether `title` is 1 to 1,024 bytes with no control character.
pub fn valid_title(title: &str) -> bool {
    text_ok(title, TITLE_MAX_BYTES)
}

/// Whether `key` is 1 to 256 bytes with no control character.
pub fn valid_idempotency_key(key: &str) -> bool {
    text_ok(key, IDEMPOTENCY_KEY_MAX_BYTES)
}

/// Whether `slot` is a valid agent slot.
pub fn valid_slot(slot: &str) -> bool {
    PanelId::new(slot).is_ok()
}

/// The rule `created_by` breaks, as `(field, rule)`.
pub fn created_by_refusal(created_by: &CreatedBy) -> Option<(&'static str, &'static str)> {
    match created_by {
        CreatedBy::Agent { slot: Some(slot) } if !valid_slot(slot) => {
            Some(("created_by.slot", SLOT_RULE))
        }
        CreatedBy::Agent { .. } | CreatedBy::User => None,
    }
}

fn field(path: &'static str, rule: &'static str) -> PanelSkip {
    PanelSkip::Field { path, rule }
}

fn optional_text(
    root: &Map<String, Value>,
    key: &'static str,
    rule: &'static str,
    ok: fn(&str) -> bool,
) -> Result<Option<String>, PanelSkip> {
    match root.get(key) {
        None => Ok(None),
        Some(value) => match value.as_str() {
            Some(text) if ok(text) => Ok(Some(text.to_owned())),
            Some(_) | None => Err(field(key, rule)),
        },
    }
}

pub(crate) const PLACEMENT_RULE: &str =
    "must be a tile ID of 1 to 256 bytes with no control characters";

/// Whether `tile` can name a layout tile.
pub fn valid_placement(tile: &str) -> bool {
    TileId::new(tile).is_ok()
}

/// Reads the `plugin` and `params` of a `panel.json` that names a plugin.
fn plugin_body(root: &Map<String, Value>, plugin: &Value) -> Result<PluginPanelFile, PanelSkip> {
    let reference =
        PluginRef::parse(plugin.as_str().unwrap_or_default()).map_err(PanelSkip::Text)?;
    let mut params = BTreeMap::new();
    if let Some(raw) = root.get("params") {
        let map = raw
            .as_object()
            .ok_or_else(|| field("params", "must be an object"))?;
        if map.len() > PARAMS_MAX {
            return Err(PanelSkip::Text(format!(
                "params holds {} values; the limit is {PARAMS_MAX}",
                map.len()
            )));
        }
        if map.keys().any(|name| !valid_param_name(name)) {
            return Err(field("params", PARAMS_NAME_RULE));
        }
        for (name, value) in map {
            if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
                return Err(PanelSkip::Text(format!(
                    "params.{name} must be a string, number or boolean"
                )));
            }
            params.insert(name.clone(), value.clone());
        }
    }
    Ok(PluginPanelFile { reference, params })
}

/// Reads the `hosts` of a web panel's `panel.json`; a page that names none reaches no site.
fn web_hosts(root: &Map<String, Value>) -> Result<PageHosts, PanelSkip> {
    let Some(raw) = root.get("hosts") else {
        return Ok(PageHosts::default());
    };
    let names: Vec<&str> = raw
        .as_array()
        .and_then(|names| names.iter().map(Value::as_str).collect())
        .ok_or_else(|| field("hosts", HOSTS_RULE))?;
    PageHosts::parse(&names).map_err(|error| PanelSkip::Text(format!("hosts: {error}")))
}

/// Reads one `panel.json` as a view panel.
pub fn parse_view_panel(folder: &str, bytes: &[u8]) -> Result<ViewPanelFile, PanelSkip> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| PanelSkip::BadJson(error.to_string()))?;
    let root = value.as_object().ok_or(PanelSkip::NotObject)?;
    let (renderer, plugin) = (root.get("renderer"), root.get("plugin"));
    if renderer.is_none() && plugin.is_none() {
        return Err(PanelSkip::NotView);
    }
    match root.get("version") {
        None => return Err(PanelSkip::NoVersion),
        Some(version) if version.as_u64() == Some(1) => {}
        Some(other) => return Err(PanelSkip::Version(other.to_string())),
    }
    if let Some(id) = root.get("id") {
        if id.as_str() != Some(folder) {
            return Err(PanelSkip::IdMismatch);
        }
    }
    let body = match (renderer, plugin) {
        (Some(_), Some(_)) => {
            return Err(PanelSkip::Text(
                "panel.json has both renderer and plugin; a panel is one or the other".to_owned(),
            ))
        }
        (None, Some(_)) if root.contains_key("file") => {
            return Err(PanelSkip::Text(
                "panel.json has both file and plugin; a panel is one or the other".to_owned(),
            ))
        }
        (None, Some(plugin)) => PanelBody::Plugin(plugin_body(root, plugin)?),
        (renderer, None) => {
            if root.contains_key("params") {
                return Err(field("params", "goes only with plugin"));
            }
            let renderer = match renderer.and_then(Value::as_str) {
                Some("mermaid") => Renderer::Mermaid,
                Some("markdown") => Renderer::Markdown,
                Some("records") => Renderer::Records,
                Some("web") => Renderer::Web,
                Some(_) | None => return Err(field("renderer", RENDERER_RULE)),
            };
            if root.contains_key("hosts") && renderer != Renderer::Web {
                return Err(field("hosts", "goes only with a web panel"));
            }
            match (root.get("file"), renderer) {
                (None, Renderer::Web) => PanelBody::Web(web_hosts(root)?),
                (None, renderer) => PanelBody::Static(renderer),
                (Some(file), Renderer::Markdown) => {
                    let path = file
                        .as_str()
                        .ok_or_else(|| field("file", "must be a string"))?;
                    PanelBody::File(
                        FollowedPath::parse(path)
                            .map_err(|refusal| PanelSkip::Text(format!("file: {refusal}")))?,
                    )
                }
                (Some(_), Renderer::Mermaid | Renderer::Records | Renderer::Web) => {
                    return Err(PanelSkip::Text(FILE_RENDERER_RULE.to_owned()))
                }
            }
        }
    };
    let title = optional_text(root, "title", TITLE_RULE, valid_title)?;
    let idempotency_key = optional_text(root, "idempotency_key", KEY_RULE, valid_idempotency_key)?;
    let created_by = match root.get("created_by") {
        None => None,
        Some(raw) => {
            let decoded: CreatedBy = serde_json::from_value(raw.clone())
                .map_err(|_| field("created_by", CREATED_BY_RULE))?;
            if let Some((path, rule)) = created_by_refusal(&decoded) {
                return Err(field(path, rule));
            }
            Some(decoded)
        }
    };
    let placement = optional_text(root, "placement", PLACEMENT_RULE, valid_placement)?;
    Ok(ViewPanelFile {
        body,
        title,
        idempotency_key,
        created_by,
        placement,
    })
}

#[derive(Serialize)]
struct ViewPanelJson<'a> {
    version: u8,
    #[serde(skip_serializing_if = "Option::is_none")]
    renderer: Option<Renderer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    file: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    hosts: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    plugin: Option<String>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    params: BTreeMap<&'a str, &'a Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    idempotency_key: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    created_by: Option<&'a CreatedBy>,
    #[serde(skip_serializing_if = "Option::is_none")]
    placement: Option<&'a str>,
}

fn pretty(value: &impl Serialize) -> Vec<u8> {
    let mut bytes = serde_json::to_vec_pretty(value).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// The bytes of `panel.json`: pretty JSON with a trailing newline. It writes only the fields of
/// a [`ViewPanelFile`]. A static panel's worst case is 3,747 bytes and a file panel's 5,806,
/// within [`PANEL_MAX_BYTES`]; a plugin panel's size depends on its parameter values and a web
/// panel's on its sites, which the caller checks against it.
pub fn encode_view_panel(file: &ViewPanelFile) -> Vec<u8> {
    let followed = match &file.body {
        PanelBody::File(path) => Some(path.as_str()),
        PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::Web(_) => None,
    };
    let hosts = match &file.body {
        PanelBody::Web(hosts) => Some(hosts.to_list()),
        PanelBody::Static(_) | PanelBody::Plugin(_) | PanelBody::File(_) => None,
    };
    let (renderer, plugin, params) = match &file.body {
        PanelBody::Static(_) | PanelBody::File(_) | PanelBody::Web(_) => {
            (file.body.renderer(), None, BTreeMap::new())
        }
        PanelBody::Plugin(body) => (
            None,
            Some(body.reference.to_string()),
            body.params
                .iter()
                .map(|(name, value)| (name.as_str(), value))
                .collect(),
        ),
    };
    pretty(&ViewPanelJson {
        version: 1,
        renderer,
        file: followed,
        hosts,
        plugin,
        params,
        title: file.title.as_deref(),
        idempotency_key: file.idempotency_key.as_deref(),
        created_by: file.created_by.as_ref(),
        placement: file.placement.as_deref(),
    })
}

/// What `scratch.json` holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScratchMeta {
    pub space: SpaceId,
    pub changed_at_ms: u64,
}

/// Reads the `scratch.json` of the folder under space key `key`.
pub fn parse_scratch_meta(key: &str, bytes: &[u8]) -> Result<ScratchMeta, String> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("{SCRATCH_FILE} isn't valid JSON: {error}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| format!("{SCRATCH_FILE} isn't a JSON object"))?;
    match root.get("version") {
        None => return Err(format!("{SCRATCH_FILE} has no version")),
        Some(version) if version.as_u64() == Some(1) => {}
        Some(other) => {
            return Err(format!(
                "unsupported version {other}; this daemon reads version 1"
            ))
        }
    }
    let space = root
        .get("space")
        .and_then(Value::as_str)
        .filter(|space| space.starts_with('/'))
        .ok_or_else(|| "space must be an absolute folder path".to_owned())?;
    let changed_at_ms = root
        .get("changed_at_ms")
        .and_then(Value::as_u64)
        .ok_or_else(|| "changed_at_ms must be an integer".to_owned())?;
    let space = SpaceId(space.to_owned());
    if space.sha256_hex() != key {
        return Err(format!("{SCRATCH_FILE} names another space"));
    }
    Ok(ScratchMeta {
        space,
        changed_at_ms,
    })
}

#[derive(Serialize)]
struct ScratchMetaJson<'a> {
    version: u8,
    space: &'a str,
    changed_at_ms: u64,
}

/// The bytes of `scratch.json`: pretty JSON with a trailing newline.
pub fn encode_scratch_meta(space: &SpaceId, changed_at_ms: u64) -> Vec<u8> {
    pretty(&ScratchMetaJson {
        version: 1,
        space: &space.0,
        changed_at_ms,
    })
}

/// The length of the `panel` frame (kind byte and payload) that would carry `source` for this
/// panel at its worst: the longest code, the largest numbers and a full-size, fully escaped
/// error. A source fits one frame when this is at most `MAX_FRAME_LEN`.
///
/// A records panel's reply carries its file's descriptor and raw result and an empty `source`; a
/// file that holds neither is measured as a reply with only the error.
pub fn panel_reply_len(space: &SpaceId, id: &str, renderer: Renderer, source: &str) -> usize {
    let (source, descriptor, result) = match renderer {
        Renderer::Records => match records_parts(source) {
            Some((descriptor, result)) => ("", Some(Box::new(descriptor)), Some(Box::new(result))),
            None => ("", None, None),
        },
        Renderer::Mermaid | Renderer::Markdown | Renderer::Web => (source, None, None),
    };
    let reply = DaemonMessage::Panel(Panel {
        request: RequestId(u64::MAX),
        space: space.0.clone(),
        id: id.to_owned(),
        revision: u64::MAX,
        renderer,
        source: source.to_owned(),
        state: PanelState::ValidatedParserOnly,
        error: Some(PanelError {
            code: "unsupported_diagram".to_owned(),
            message: "\u{1}".repeat(PANEL_ERROR_TEXT_MAX),
            line: Some(u32::MAX),
            column: Some(u32::MAX),
            snippet: Some("\u{1}".repeat(PANEL_ERROR_TEXT_MAX)),
        }),
        descriptor,
        result,
        next: None,
    });
    frame_len(&reply)
}

/// The bytes of `message` in its frame, or past every limit when it can't be encoded.
pub fn frame_len(message: &DaemonMessage) -> usize {
    match message.encode() {
        Ok(frame) => frame.len().saturating_sub(4),
        Err(EncodeError::FrameTooLarge { length, .. }) => length,
        Err(EncodeError::SeqOverflow | EncodeError::Json { .. }) => usize::MAX,
    }
}

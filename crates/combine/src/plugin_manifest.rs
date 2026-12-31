//! plugin.json as `combine plugin install` checks it: the strict parse, the four phases of
//! checks, the file list text and plugin hash, and the name, release and path grammars. It
//! mirrors `combined`'s `model/plugin_manifest.rs`, plus the `produces`, `min_minor` and
//! descriptor rules of `core/plugins.rs` (phase 2), byte for byte in what it accepts and what it
//! says; `tests/plugin_parity.rs` locks the two together. Pure: no I/O.
//!
//! The checks run in four phases and the first failure wins: [`parse_plugin_manifest`] (phase
//! 1), [`check_plugin`] (phase 2), [`check_loader_files`] (phase 3) and
//! `kinds::check_kinds` (phase 4).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use regex::Regex;
use serde_json::{Number, Value};
use sha2::{Digest, Sha256};

use crate::event_trigger::{check_on_event, parse_on_event, EventTrigger};
use crate::schema_subset::{load_limited, SchemaRoot};
use crate::settings::valid_mcp_tool;
use crate::strict_json::{parse_strict, StrictJsonError, StrictValue, STRICT_DEPTH_MAX};

/// The most bytes plugin.json may hold.
pub const PLUGIN_MANIFEST_MAX_BYTES: usize = 65_536;
/// The most files a plugin holds.
pub const PLUGIN_FILES_MAX: usize = 64;
/// The most bytes of one plugin file outside the page folders.
pub const PLUGIN_FILE_MAX_BYTES: usize = 204_800;
/// The most bytes of all a plugin's files outside the page folders.
pub const PLUGIN_BYTES_MAX: usize = 1_048_576;
/// The most bytes of one file in a page folder, and so of any file read before plugin.json is.
pub const PAGE_FILE_MAX_BYTES: usize = 1_048_576;
/// The most bytes of all the files in a plugin's page folders.
pub const PAGE_BYTES_MAX: usize = 3_145_728;
/// The most bytes read before plugin.json says which files are a page's.
pub const PLUGIN_READ_MAX_BYTES: usize = PLUGIN_BYTES_MAX + PAGE_BYTES_MAX;
/// The most bytes of a plugin path.
pub const PLUGIN_PATH_MAX_BYTES: usize = 512;
/// The most segments of a plugin path.
pub const PLUGIN_DEPTH_MAX: usize = 8;
/// The most panel types a plugin declares.
pub const PANEL_TYPES_MAX: usize = 16;
/// The most kinds a plugin declares.
pub const KINDS_MAX: usize = 16;
const EVENTS_MAX: usize = 16;
const EVENT_DESCRIPTION_MAX_BYTES: usize = 512;
const EVENT_NAME_MAX_BYTES: usize = 64;
const EVENT_TOPIC_MAX_BYTES: usize = 128;
/// The most kinds a panel type follows with `reads`.
const READS_MAX: usize = 4;
/// The most keys a page type selects, and the most it follows.
const PAGE_KEYS_MAX: usize = 4;
/// The most parameters a panel type declares.
pub const PARAMS_MAX: usize = 32;
/// The most values an `enum` lists.
pub const ENUM_MAX: usize = 64;
/// The most bytes of a parameter pattern.
pub const PARAM_PATTERN_MAX_BYTES: usize = 1_024;
/// The most bytes of a title.
pub const TITLE_MAX_BYTES: usize = 256;
/// The most bytes of a description.
pub const DESCRIPTION_MAX_BYTES: usize = 1_024;
/// The most CLI labels and MCP tools a plugin declares in all.
pub const CAPABILITIES_MAX: usize = 64;
/// The shortest `refresh.interval_secs`.
pub const INTERVAL_MIN_SECS: u32 = 10;
/// The longest `refresh.interval_secs`.
pub const INTERVAL_MAX_SECS: u32 = 86_400;
/// How long a loader run may take when its panel type names no `time_limit_secs`, and the
/// least it may name.
pub const TIME_LIMIT_DEFAULT_SECS: u32 = 10;
/// The most `time_limit_secs` a panel type may name.
pub const TIME_LIMIT_MAX_SECS: u32 = 30;
/// The plugin name Combine keeps for its built-in panel types.
pub const BUILT_IN_PLUGIN: &str = "combine";
/// The most bytes of a string parameter value.
pub const PARAM_STRING_MAX_BYTES: usize = 4_096;

/// The one plugin.json version.
pub const PLUGIN_MANIFEST_VERSION: u64 = 1;

/// What kind of rule a manifest broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManifestErrorKind {
    TooLarge,
    Json,
    DuplicateKey,
    Version,
    Schema,
    Plugin,
    Capabilities,
    Events,
    Kind,
    Panel,
    Params,
    Files,
}

impl ManifestErrorKind {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            ManifestErrorKind::TooLarge => "too_large",
            ManifestErrorKind::Json => "json",
            ManifestErrorKind::DuplicateKey => "duplicate_key",
            ManifestErrorKind::Version => "version",
            ManifestErrorKind::Schema => "schema",
            ManifestErrorKind::Plugin => "plugin",
            ManifestErrorKind::Capabilities => "capabilities",
            ManifestErrorKind::Events => "events",
            ManifestErrorKind::Kind => "kind",
            ManifestErrorKind::Panel => "panel",
            ManifestErrorKind::Params => "params",
            ManifestErrorKind::Files => "files",
        }
    }
}

/// The first rule a plugin broke. A detail never holds file text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManifestError {
    pub kind: ManifestErrorKind,
    pub detail: String,
}

impl ManifestError {
    pub fn new(kind: ManifestErrorKind, detail: impl Into<String>) -> ManifestError {
        ManifestError {
            kind,
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.detail)
    }
}

impl std::error::Error for ManifestError {}

/// A plugin's `MAJOR.MINOR.PATCH`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Release {
    pub major: u32,
    pub minor: u32,
    pub patch: u32,
}

impl Release {
    /// Parses `C.C.C`, each `C` being `0|[1-9][0-9]{0,8}`.
    pub fn parse(text: &str) -> Option<Release> {
        let mut parts = text.split('.');
        let major = number_part(parts.next()?)?;
        let minor = number_part(parts.next()?)?;
        let patch = number_part(parts.next()?)?;
        if parts.next().is_some() {
            return None;
        }
        Some(Release {
            major,
            minor,
            patch,
        })
    }
}

fn number_part(text: &str) -> Option<u32> {
    let bytes = text.as_bytes();
    let well_formed = !bytes.is_empty()
        && bytes.len() <= 9
        && bytes.iter().all(u8::is_ascii_digit)
        && (bytes[0] != b'0' || bytes.len() == 1);
    if well_formed {
        text.parse().ok()
    } else {
        None
    }
}

impl fmt::Display for Release {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)
    }
}

/// `[a-z][a-z0-9-]{0,31}`.
pub fn valid_kind_name(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 32
        && bytes[0].is_ascii_lowercase()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

/// `<plugin>@<major>/<kind>`: a kind as a panel type names it.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct KindRef {
    pub plugin: String,
    pub major: u32,
    pub kind: String,
}

impl KindRef {
    /// Parses `<plugin>@<major>/<kind>`.
    pub fn parse(text: &str) -> Option<KindRef> {
        let (plugin, rest) = text.split_once('@')?;
        let (major, kind) = rest.split_once('/')?;
        let major = number_part(major)?;
        if !valid_plugin_name(plugin) || !valid_kind_name(kind) {
            return None;
        }
        Some(KindRef {
            plugin: plugin.to_owned(),
            major,
            kind: kind.to_owned(),
        })
    }
}

impl fmt::Display for KindRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}@{}/{}", self.plugin, self.major, self.kind)
    }
}

/// How often a panel type's loader runs by itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshPolicy {
    Manual,
    Interval {
        secs: u32,
    },
    /// Runs when a space event matches one of the triggers, and on request.
    OnEvent {
        triggers: Vec<EventTrigger>,
    },
}

/// The type of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamKind {
    String,
    Integer,
    Number,
    Boolean,
}

impl ParamKind {
    fn parse(text: &str) -> Option<ParamKind> {
        match text {
            "string" => Some(ParamKind::String),
            "integer" => Some(ParamKind::Integer),
            "number" => Some(ParamKind::Number),
            "boolean" => Some(ParamKind::Boolean),
            _ => None,
        }
    }
}

/// The `format` of a string parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamFormat {
    DateTime,
    Uri,
}

/// A parameter's `pattern`: unanchored, compiled when the manifest is parsed.
#[derive(Debug, Clone)]
pub struct ParamPattern {
    pub text: String,
    pub regex: Regex,
}

impl PartialEq for ParamPattern {
    fn eq(&self, other: &ParamPattern) -> bool {
        self.text == other.text
    }
}

/// One parameter of a panel type.
#[derive(Debug, Clone, PartialEq)]
pub struct ParamProperty {
    pub kind: ParamKind,
    pub title: Option<String>,
    pub description: Option<String>,
    pub enum_values: Option<Vec<Value>>,
    pub const_value: Option<Value>,
    pub default: Option<Value>,
    pub min_length: Option<u64>,
    pub max_length: Option<u64>,
    pub minimum: Option<Number>,
    pub maximum: Option<Number>,
    pub pattern: Option<ParamPattern>,
    pub format: Option<ParamFormat>,
    /// The space settings key that supplies the value when a panel gives none.
    pub setting: Option<String>,
}

/// A panel type's parameters.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ParamSchema {
    pub title: Option<String>,
    pub description: Option<String>,
    pub required: BTreeSet<String>,
    pub properties: BTreeMap<String, ParamProperty>,
}

/// One panel type a plugin offers.
#[derive(Debug, Clone, PartialEq)]
pub struct PanelType {
    pub title: String,
    /// `None` when the panel type fills a kind or draws its own page.
    pub produces: Option<String>,
    pub min_minor: u32,
    pub loader: String,
    pub refresh: RefreshPolicy,
    /// How long one run of the loader may take.
    pub time_limit_secs: u32,
    pub paging: Option<Value>,
    pub columns: Option<Value>,
    pub x_axis: Option<Value>,
    pub y_axis: Option<Value>,
    pub params: ParamSchema,
    /// The kind this panel type fills.
    pub kind: Option<KindRef>,
    /// The kinds whose selection keys this panel type follows; `None` when it declares none.
    pub reads: Option<Vec<KindRef>>,
    /// The page of the plugin's own that draws this panel type.
    pub page: Option<PageType>,
}

/// How a panel type draws itself: with a folder of the plugin that is a web page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageType {
    /// The folder, which has an `index.html`.
    pub folder: String,
    /// The selection keys the page may set.
    pub selects: Vec<String>,
    /// The selection keys the page is told of.
    pub follows: Vec<String>,
    /// Those of `follows` for which the loader runs again.
    pub loads_for: Vec<String>,
    /// The panel type offered where pages can't be shown.
    pub without_pages: Option<String>,
}

impl PageType {
    /// Whether the plugin file `path` is in the page's folder.
    pub fn holds(&self, path: &str) -> bool {
        path.strip_prefix(self.folder.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
    }
}

/// Who the plugin permits to emit a declared event, in display order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum EventEmitter {
    Loader,
    View,
    Agent,
}

impl EventEmitter {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Loader => "loader",
            Self::View => "view",
            Self::Agent => "agent",
        }
    }

    fn parse(text: &str) -> Option<Self> {
        match text {
            "loader" => Some(Self::Loader),
            "view" => Some(Self::View),
            "agent" => Some(Self::Agent),
            _ => None,
        }
    }
}

/// A declaration and its checked payload schema.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginEvent {
    pub description: String,
    pub schema: Value,
    pub emitters: BTreeSet<EventEmitter>,
}

/// A parsed plugin.json.
#[derive(Debug, Clone, PartialEq)]
pub struct PluginManifest {
    pub name: String,
    pub release: Release,
    pub description: Option<String>,
    /// The CLI labels the plugin's loaders may call, in byte order.
    pub capabilities: Vec<String>,
    /// The MCP `server/tool` names the plugin declares, in byte order.
    pub mcp_capabilities: Vec<String>,
    /// The kinds the plugin declares, in declared order.
    pub kinds: Vec<String>,
    pub panels: BTreeMap<String, PanelType>,
    pub detail_panels: BTreeMap<String, Vec<String>>,
    /// Declarations keyed by full `plugin/<plugin>/<name>` topic.
    pub events: BTreeMap<String, PluginEvent>,
}

impl PluginManifest {
    /// Whether the plugin file `path` is in the folder of one of the plugin's pages.
    pub fn is_page_file(&self, path: &str) -> bool {
        let mut pages = self.panels.values().filter_map(|panel| panel.page.as_ref());
        pages.any(|page| page.holds(path))
    }
}

/// `[a-z][a-z0-9-]{0,31}`.
pub fn valid_plugin_name(text: &str) -> bool {
    text.len() <= 32
        && lower_start(text, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
        })
}

/// `[a-z][a-z0-9-]{0,63}`.
pub fn valid_panel_type(text: &str) -> bool {
    text.len() <= 64
        && lower_start(text, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-'
        })
}

/// `[a-z][a-z0-9_]{0,63}`.
pub fn valid_param_name(text: &str) -> bool {
    text.len() <= 64
        && lower_start(text, |b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'
        })
}

/// `[a-z0-9][a-z0-9-]{0,63}`.
pub fn valid_cli_label(text: &str) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn lower_start(text: &str, rest: impl Fn(u8) -> bool) -> bool {
    let bytes = text.as_bytes();
    !bytes.is_empty() && bytes[0].is_ascii_lowercase() && bytes[1..].iter().all(|b| rest(*b))
}

/// A plugin path: 1 to 512 bytes and at most 8 segments joined by `/`, each 1 to 128 bytes of
/// `[A-Za-z0-9_.-]` that doesn't start with `.`.
pub fn valid_plugin_path(text: &str) -> bool {
    if text.is_empty() || text.len() > PLUGIN_PATH_MAX_BYTES {
        return false;
    }
    let segments: Vec<&str> = text.split('/').collect();
    segments.len() <= PLUGIN_DEPTH_MAX && segments.iter().all(|s| valid_plugin_segment(s))
}

/// One path segment of a plugin: 1 to 128 bytes of `[A-Za-z0-9_.-]`, not starting with `.`.
pub fn valid_plugin_segment(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 128
        && !text.starts_with('.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// The shape of a space settings key: `<namespace>.<name>`, at most 128 bytes.
pub fn settings_key_shape(text: &str) -> bool {
    let Some((namespace, name)) = text.split_once('.') else {
        return false;
    };
    let name_bytes = name.as_bytes();
    valid_plugin_name(namespace)
        && !name_bytes.is_empty()
        && name_bytes.len() <= 95
        && (name_bytes[0].is_ascii_lowercase() || name_bytes[0].is_ascii_digit())
        && name_bytes.iter().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(*b, b'_' | b'.' | b'-')
        })
}

/// Whether `text` is in the namespace Combine reserves for itself.
pub fn settings_key_reserved(text: &str) -> bool {
    text.split_once('.')
        .is_some_and(|(namespace, _)| namespace == "combine")
}

/// The key under which `trust.json` keeps an approved app URL: a value approval whose value is the
/// URL with its ports. It is in Combine's own namespace, so no space setting can stand for one.
pub const APP_URL_KEY: &str = "combine.app_url";

/// A space settings key a plugin may bind and a user may set.
pub fn valid_settings_key(text: &str) -> bool {
    settings_key_shape(text) && !settings_key_reserved(text)
}

fn fail(kind: ManifestErrorKind, detail: impl Into<String>) -> ManifestError {
    ManifestError::new(kind, detail)
}

fn no_control(text: &str) -> bool {
    !text.chars().any(char::is_control)
}

fn valid_title(text: &str) -> bool {
    !text.is_empty() && text.len() <= TITLE_MAX_BYTES && no_control(text)
}

fn valid_description(text: &str) -> bool {
    text.len() <= DESCRIPTION_MAX_BYTES && no_control(text)
}

fn sorted(entries: &[(String, StrictValue)]) -> Vec<(&str, &StrictValue)> {
    let mut sorted: Vec<(&str, &StrictValue)> = entries
        .iter()
        .map(|(key, value)| (key.as_str(), value))
        .collect();
    sorted.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    sorted
}

fn field<'a>(entries: &'a [(String, StrictValue)], name: &str) -> Option<&'a StrictValue> {
    entries
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// Phase 1: rows 1 to 8, then rows 9a, 11 and 12 for each panel type in byte order, then events
/// in byte order.
pub fn parse_plugin_manifest(bytes: &[u8]) -> Result<PluginManifest, ManifestError> {
    if bytes.len() > PLUGIN_MANIFEST_MAX_BYTES {
        return Err(fail(
            ManifestErrorKind::TooLarge,
            format!(
                "plugin.json is {} bytes; the limit is {PLUGIN_MANIFEST_MAX_BYTES}",
                bytes.len()
            ),
        ));
    }
    let root = parse_strict(bytes).map_err(|error| match error {
        StrictJsonError::Json { line, column } => fail(
            ManifestErrorKind::Json,
            format!("plugin.json isn't valid JSON (line {line}, column {column})"),
        ),
        StrictJsonError::DuplicateKey { line, column } => fail(
            ManifestErrorKind::DuplicateKey,
            format!("plugin.json repeats a key in one object (line {line}, column {column})"),
        ),
        StrictJsonError::TooDeep => fail(
            ManifestErrorKind::Json,
            format!("plugin.json nests deeper than {STRICT_DEPTH_MAX} levels"),
        ),
    })?;
    let version_ok = root
        .get("version")
        .and_then(StrictValue::as_number)
        .and_then(Number::as_u64)
        == Some(PLUGIN_MANIFEST_VERSION);
    let Some(top) = root.as_object().filter(|_| version_ok) else {
        return Err(fail(
            ManifestErrorKind::Version,
            format!("plugin.json must be an object whose version is {PLUGIN_MANIFEST_VERSION}"),
        ));
    };
    const TOP: [&str; 9] = [
        "version",
        "name",
        "release",
        "description",
        "capabilities",
        "kinds",
        "panels",
        "detail_panels",
        "events",
    ];
    if top.iter().any(|(key, _)| !TOP.contains(&key.as_str())) {
        return Err(fail(
            ManifestErrorKind::Schema,
            "plugin.json has a field that isn't part of the manifest",
        ));
    }
    for name in ["name", "release"] {
        if field(top, name).is_none() {
            return Err(fail(
                ManifestErrorKind::Schema,
                format!("{name} is missing"),
            ));
        }
    }
    for (name, article) in [
        ("name", "a string"),
        ("release", "a string"),
        ("description", "a string"),
        ("capabilities", "an object"),
        ("kinds", "a list"),
        ("panels", "an object"),
    ] {
        let Some(value) = field(top, name) else {
            continue;
        };
        let right = match article {
            "a string" => value.as_str().is_some(),
            "a list" => value.as_array().is_some(),
            _ => value.as_object().is_some(),
        };
        if !right {
            return Err(fail(
                ManifestErrorKind::Schema,
                format!("{name} must be {article}"),
            ));
        }
    }
    let name = field(top, "name")
        .and_then(StrictValue::as_str)
        .unwrap_or("");
    if !valid_plugin_name(name) {
        return Err(fail(
            ManifestErrorKind::Plugin,
            "name must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter",
        ));
    }
    if name == BUILT_IN_PLUGIN {
        return Err(fail(
            ManifestErrorKind::Plugin,
            "name combine is reserved for Combine's built-in panel types",
        ));
    }
    let release_text = field(top, "release")
        .and_then(StrictValue::as_str)
        .unwrap_or("");
    let release = Release::parse(release_text).ok_or_else(|| {
        fail(
            ManifestErrorKind::Plugin,
            "release must be MAJOR.MINOR.PATCH, each a number of at most 9 digits without leading zeros",
        )
    })?;
    let description = match field(top, "description").and_then(StrictValue::as_str) {
        Some(text) if !valid_description(text) => {
            return Err(fail(
                ManifestErrorKind::Plugin,
                "description must be a string of at most 1024 bytes with no control characters",
            ));
        }
        other => other.map(str::to_owned),
    };
    let (capabilities, mcp_capabilities) = match field(top, "capabilities") {
        Some(value) => parse_capabilities(value)?,
        None => (Vec::new(), Vec::new()),
    };
    let kinds = match field(top, "kinds") {
        Some(value) => parse_kinds(value)?,
        None => Vec::new(),
    };
    let panels = field(top, "panels")
        .and_then(StrictValue::as_object)
        .unwrap_or(&[]);
    if panels.len() > PANEL_TYPES_MAX {
        return Err(fail(
            ManifestErrorKind::Panel,
            format!(
                "panels holds {} panel types; the limit is {PANEL_TYPES_MAX}",
                panels.len()
            ),
        ));
    }
    if panels.is_empty() && kinds.is_empty() {
        return Err(fail(
            ManifestErrorKind::Panel,
            "a plugin declares at least one panel type or kind",
        ));
    }
    let panels = sorted(panels);
    if panels.iter().any(|(t, _)| !valid_panel_type(t)) {
        return Err(fail(
            ManifestErrorKind::Panel,
            "panels has a name that isn't 1 to 64 bytes of a-z, 0-9 and -, starting with a letter",
        ));
    }
    for (t, value) in &panels {
        check_panel_fields(t, value)?;
    }
    let mut parsed = BTreeMap::new();
    for (t, value) in &panels {
        parsed.insert(
            (*t).to_owned(),
            parse_panel_type(t, name, release.major, &kinds, value)?,
        );
    }
    check_pages(&parsed, &kinds)?;
    let detail_panels = parse_detail_panels(field(top, "detail_panels"), &parsed)?;
    let events = match field(top, "events") {
        Some(value) => parse_events(name, value)?,
        None => BTreeMap::new(),
    };
    Ok(PluginManifest {
        name: name.to_owned(),
        release,
        description,
        capabilities,
        mcp_capabilities,
        kinds,
        panels: parsed,
        detail_panels,
        events,
    })
}

/// What a page type says about the plugin's other panel types and files.
fn check_pages(
    panels: &BTreeMap<String, PanelType>,
    kinds: &[String],
) -> Result<(), ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    for (t, page) in panels
        .iter()
        .filter_map(|(t, panel)| Some((t, panel.page.as_ref()?)))
    {
        if let Some((other, _)) = panels.iter().find(|(_, other)| page.holds(&other.loader)) {
            return Err(panel(format!(
                "panels.{t}.page holds the loader of panels.{other}; a page's folder has only the page's files"
            )));
        }
        if let Some(kind) = kinds
            .iter()
            .find(|kind| page.holds(&format!("kinds/{kind}.json")))
        {
            return Err(panel(format!(
                "panels.{t}.page holds kinds/{kind}.json; a page's folder has only the page's files"
            )));
        }
        if let Some(name) = &page.without_pages {
            if !panels.get(name).is_some_and(|other| other.page.is_none()) {
                return Err(panel(format!(
                    "panels.{t}.without_pages must name another panel type of this plugin that has no page"
                )));
            }
        }
    }
    Ok(())
}

fn parse_detail_panels(
    value: Option<&StrictValue>,
    panels: &BTreeMap<String, PanelType>,
) -> Result<BTreeMap<String, Vec<String>>, ManifestError> {
    let mut details = BTreeMap::new();
    let Some(value) = value else {
        return Ok(details);
    };
    let error = |message| fail(ManifestErrorKind::Panel, message);
    let entries = value
        .as_array()
        .filter(|entries| (1..=16).contains(&entries.len()))
        .ok_or_else(|| error("detail_panels must be a list of 1 to 16 associations"))?;
    let member = |value: &StrictValue| {
        value
            .as_str()
            .filter(|key| {
                valid_panel_type(key) && panels.get(*key).is_some_and(|panel| panel.kind.is_some())
            })
            .map(str::to_owned)
    };
    for entry in entries {
        let fields = entry
            .as_object()
            .filter(|fields| fields.len() == 2)
            .ok_or_else(|| error("a detail association must contain source and targets only"))?;
        let source = field(fields, "source").and_then(member).ok_or_else(|| {
            error("a detail source must name a co-declared type that fills a kind")
        })?;
        let targets = field(fields, "targets")
            .and_then(StrictValue::as_array)
            .filter(|targets| (1..=3).contains(&targets.len()))
            .ok_or_else(|| error("detail targets must be a list of 1 to 3 panel types"))?;
        let targets: Vec<_> = targets
            .iter()
            .map(member)
            .collect::<Option<_>>()
            .ok_or_else(|| error("detail targets must name co-declared types that fill kinds"))?;
        if targets.iter().any(|target| target == &source)
            || targets.iter().collect::<BTreeSet<_>>().len() != targets.len()
            || details.insert(source, targets).is_some()
        {
            return Err(error(
                "detail sources must be unique and cannot target themselves or repeat a target",
            ));
        }
    }
    Ok(details)
}

fn parse_events(
    plugin: &str,
    value: &StrictValue,
) -> Result<BTreeMap<String, PluginEvent>, ManifestError> {
    let bad = |detail| fail(ManifestErrorKind::Events, detail);
    let entries = value
        .as_object()
        .filter(|entries| (1..=EVENTS_MAX).contains(&entries.len()))
        .ok_or_else(|| {
            bad(format!(
                "events must be an object with 1 to {EVENTS_MAX} entries"
            ))
        })?;
    let mut events = BTreeMap::new();
    for (name, value) in sorted(entries) {
        if !(1..=EVENT_NAME_MAX_BYTES).contains(&name.len())
            || !name.bytes().all(|b| {
                b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
            })
        {
            return Err(bad(format!(
                "events has a name that isn't 1 to {EVENT_NAME_MAX_BYTES} bytes of a-z, 0-9, _, . and -"
            )));
        }
        let topic = format!("plugin/{plugin}/{name}");
        if topic.len() > EVENT_TOPIC_MAX_BYTES {
            return Err(bad(format!(
                "events.{name} makes a topic longer than {EVENT_TOPIC_MAX_BYTES} bytes"
            )));
        }
        let fields = value
            .as_object()
            .filter(|fields| {
                fields.len() == 3
                    && fields.iter().all(|(key, _)| {
                        matches!(key.as_str(), "description" | "emitters" | "schema")
                    })
            })
            .ok_or_else(|| {
                bad(format!(
                    "events.{name} must be an object with exactly description, emitters and schema"
                ))
            })?;
        let description = field(fields, "description")
            .and_then(StrictValue::as_str)
            .filter(|text| (1..=EVENT_DESCRIPTION_MAX_BYTES).contains(&text.len()))
            .ok_or_else(|| {
                bad(format!(
                    "events.{name}.description must be a string of 1 to {EVENT_DESCRIPTION_MAX_BYTES} bytes"
                ))
            })?;
        let bad_emitters = || {
            bad(format!(
                "events.{name}.emitters must list 1 to 3 distinct values from loader, view and agent"
            ))
        };
        let listed = field(fields, "emitters")
            .and_then(StrictValue::as_array)
            .filter(|listed| (1..=3).contains(&listed.len()))
            .ok_or_else(bad_emitters)?;
        let mut emitters = BTreeSet::new();
        for value in listed {
            let emitter = value
                .as_str()
                .and_then(EventEmitter::parse)
                .ok_or_else(bad_emitters)?;
            if !emitters.insert(emitter) {
                return Err(bad_emitters());
            }
        }
        let schema = field(fields, "schema")
            .expect("closed event entry")
            .to_value();
        let schema = load_limited(schema, SchemaRoot::Object).map_err(|error| {
            bad(format!(
                "events.{name}.schema{}",
                error.to_string().escape_debug()
            ))
        })?;
        events.insert(
            topic,
            PluginEvent {
                description: description.to_owned(),
                schema,
                emitters,
            },
        );
    }
    Ok(events)
}

fn parse_kinds(value: &StrictValue) -> Result<Vec<String>, ManifestError> {
    let kind = |detail: String| fail(ManifestErrorKind::Kind, detail);
    let names: Option<Vec<&str>> = value
        .as_array()
        .and_then(|items| items.iter().map(StrictValue::as_str).collect());
    let Some(names) = names else {
        return Err(kind("kinds must be a list of kind names".to_owned()));
    };
    if names.len() > KINDS_MAX {
        return Err(kind(format!(
            "kinds holds {} kinds; the limit is {KINDS_MAX}",
            names.len()
        )));
    }
    for (i, name) in names.iter().enumerate() {
        if !valid_kind_name(name) {
            return Err(kind(format!(
                "kinds[{i}] must be 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"
            )));
        }
        if let Some(j) = names[..i].iter().position(|earlier| earlier == name) {
            return Err(kind(format!("kinds[{i}] repeats kinds[{j}]")));
        }
    }
    Ok(names.into_iter().map(str::to_owned).collect())
}

fn parse_capabilities(value: &StrictValue) -> Result<(Vec<String>, Vec<String>), ManifestError> {
    let entries = value.as_object().unwrap_or(&[]);
    if entries.iter().any(|(key, _)| key != "cli" && key != "mcp") {
        return Err(fail(
            ManifestErrorKind::Capabilities,
            "capabilities has a field other than cli or mcp",
        ));
    }
    let cli = match field(entries, "cli") {
        Some(value) => parse_cli_capabilities(value)?,
        None => Vec::new(),
    };
    let mcp = match field(entries, "mcp") {
        Some(value) => parse_mcp_capabilities(value, cli.len())?,
        None => Vec::new(),
    };
    Ok((cli, mcp))
}

fn parse_cli_capabilities(cli: &StrictValue) -> Result<Vec<String>, ManifestError> {
    let caps = |detail: String| fail(ManifestErrorKind::Capabilities, detail);
    let labels: Option<Vec<&str>> = cli
        .as_array()
        .and_then(|items| items.iter().map(StrictValue::as_str).collect());
    let Some(labels) = labels else {
        return Err(caps(
            "capabilities.cli must be a list of strings".to_owned(),
        ));
    };
    if labels.len() > CAPABILITIES_MAX {
        return Err(caps(format!(
            "capabilities.cli holds {} labels; the limit is {CAPABILITIES_MAX}",
            labels.len()
        )));
    }
    for (i, label) in labels.iter().enumerate() {
        if !valid_cli_label(label) {
            return Err(caps(format!(
                "capabilities.cli[{i}] must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"
            )));
        }
        if let Some(j) = labels[..i].iter().position(|earlier| earlier == label) {
            return Err(caps(format!(
                "capabilities.cli[{i}] repeats capabilities.cli[{j}]"
            )));
        }
    }
    let mut labels: Vec<String> = labels.into_iter().map(str::to_owned).collect();
    labels.sort();
    Ok(labels)
}

fn parse_mcp_capabilities(
    mcp: &StrictValue,
    cli_count: usize,
) -> Result<Vec<String>, ManifestError> {
    let caps = |detail: String| fail(ManifestErrorKind::Capabilities, detail);
    let names: Option<Vec<&str>> = mcp
        .as_array()
        .and_then(|items| items.iter().map(StrictValue::as_str).collect());
    let Some(names) = names else {
        return Err(caps(
            "capabilities.mcp must be a list of strings".to_owned(),
        ));
    };
    let count = cli_count + names.len();
    if count > CAPABILITIES_MAX {
        return Err(caps(format!(
            "capabilities holds {count} CLI labels and MCP tools in all; the limit is {CAPABILITIES_MAX}"
        )));
    }
    for (i, name) in names.iter().enumerate() {
        if !name
            .split_once('/')
            .is_some_and(|(server, tool)| valid_cli_label(server) && valid_mcp_tool(tool))
        {
            return Err(caps(format!(
                "capabilities.mcp[{i}] must be <server>/<tool>, with server [a-z0-9][a-z0-9-]{{0,63}} and tool [A-Za-z0-9_.-]{{1,128}}"
            )));
        }
        if let Some(j) = names[..i].iter().position(|earlier| earlier == name) {
            return Err(caps(format!(
                "capabilities.mcp[{i}] repeats capabilities.mcp[{j}]"
            )));
        }
    }
    let mut names: Vec<String> = names.into_iter().map(str::to_owned).collect();
    names.sort();
    Ok(names)
}

const PANEL_FIELDS: [&str; 18] = [
    "title",
    "produces",
    "min_minor",
    "loader",
    "refresh",
    "time_limit_secs",
    "paging",
    "columns",
    "x_axis",
    "y_axis",
    "params",
    "kind",
    "reads",
    "page",
    "selects",
    "follows",
    "loads_for",
    "without_pages",
];

/// The fields a panel type that fills a kind can't have: it takes them from the kind.
const KIND_EXCLUDED: [&str; 6] = [
    "produces",
    "min_minor",
    "paging",
    "columns",
    "x_axis",
    "y_axis",
];

/// The fields a panel type that draws its own page can't have.
const PAGE_EXCLUDED: [&str; 8] = [
    "kind",
    "produces",
    "min_minor",
    "paging",
    "columns",
    "x_axis",
    "y_axis",
    "reads",
];

/// The fields only a panel type that draws its own page has.
const PAGE_ONLY: [&str; 4] = ["selects", "follows", "loads_for", "without_pages"];

fn check_panel_fields(t: &str, value: &StrictValue) -> Result<(), ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    let Some(entries) = value.as_object() else {
        return Err(panel(format!("panels.{t} must be an object")));
    };
    if entries
        .iter()
        .any(|(key, _)| !PANEL_FIELDS.contains(&key.as_str()))
    {
        return Err(panel(format!(
            "panels.{t} has a field that isn't part of a panel type"
        )));
    }
    let draws_page = field(entries, "page").is_some();
    let fills_kind = field(entries, "kind").is_some();
    for name in ["title", "produces", "loader"] {
        if name == "produces" && (fills_kind || draws_page) {
            continue;
        }
        if field(entries, name).is_none() {
            return Err(panel(format!("panels.{t}.{name} is missing")));
        }
    }
    if draws_page {
        for name in PAGE_EXCLUDED {
            if field(entries, name).is_some() {
                return Err(panel(format!(
                    "panels.{t}.{name} can't go with page: a panel type that draws its own page has no records"
                )));
            }
        }
        return Ok(());
    }
    for name in PAGE_ONLY {
        if field(entries, name).is_some() {
            return Err(panel(format!("panels.{t}.{name} goes only with page")));
        }
    }
    if fills_kind {
        for name in KIND_EXCLUDED {
            if field(entries, name).is_some() {
                return Err(panel(format!(
                    "panels.{t}.{name} can't go with kind: a panel type that fills a kind takes its record type and paging from the kind"
                )));
            }
        }
    } else if field(entries, "reads").is_some() {
        return Err(panel(format!("panels.{t}.reads goes only with kind")));
    }
    Ok(())
}

fn parse_panel_type(
    t: &str,
    plugin: &str,
    major: u32,
    kinds: &[String],
    value: &StrictValue,
) -> Result<PanelType, ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    let entries = value.as_object().unwrap_or(&[]);
    let title = field(entries, "title")
        .and_then(StrictValue::as_str)
        .filter(|text| valid_title(text))
        .ok_or_else(|| {
            panel(format!(
                "panels.{t}.title must be 1 to {TITLE_MAX_BYTES} bytes with no control characters"
            ))
        })?;
    let produces = match field(entries, "produces") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| panel(format!("panels.{t}.produces must be a string")))?,
        ),
    };
    let min_minor = match field(entries, "min_minor") {
        None => 0,
        Some(value) => value
            .as_number()
            .and_then(Number::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .ok_or_else(|| {
                panel(format!(
                    "panels.{t}.min_minor must be an integer of at least 0"
                ))
            })?,
    };
    let loader = field(entries, "loader")
        .and_then(StrictValue::as_str)
        .filter(|text| valid_plugin_path(text))
        .ok_or_else(|| {
            panel(format!(
                "panels.{t}.loader must be a relative path of 1 to 512 bytes and at most 8 segments of 1 to 128 bytes of A-Z, a-z, 0-9, _, . and -, none starting with ."
            ))
        })?;
    let refresh = match field(entries, "refresh") {
        None => RefreshPolicy::Manual,
        Some(value) => {
            let only = value
                .as_object()
                .filter(|entries| entries.len() == 1)
                .map(|entries| &entries[0])
                .filter(|(key, _)| key == "interval_secs" || key == "on_event")
                .ok_or_else(|| {
                    panel(format!(
                        "panels.{t}.refresh must be an object with interval_secs only or on_event only"
                    ))
                })?;
            if only.0 == "on_event" {
                RefreshPolicy::OnEvent {
                    triggers: parse_on_event(t, &only.1)?,
                }
            } else {
                let interval = &only.1;
                let secs = interval
                    .as_number()
                    .and_then(Number::as_u64)
                    .and_then(|n| u32::try_from(n).ok())
                    .filter(|n| (INTERVAL_MIN_SECS..=INTERVAL_MAX_SECS).contains(n))
                    .ok_or_else(|| {
                        panel(format!(
                            "panels.{t}.refresh.interval_secs must be from {INTERVAL_MIN_SECS} to {INTERVAL_MAX_SECS}"
                        ))
                    })?;
                RefreshPolicy::Interval { secs }
            }
        }
    };
    let time_limit_secs = match field(entries, "time_limit_secs") {
        None => TIME_LIMIT_DEFAULT_SECS,
        Some(value) => value
            .as_number()
            .and_then(Number::as_u64)
            .and_then(|n| u32::try_from(n).ok())
            .filter(|n| (TIME_LIMIT_DEFAULT_SECS..=TIME_LIMIT_MAX_SECS).contains(n))
            .ok_or_else(|| {
                panel(format!(
                    "panels.{t}.time_limit_secs must be from {TIME_LIMIT_DEFAULT_SECS} to {TIME_LIMIT_MAX_SECS}"
                ))
            })?,
    };
    let params = match field(entries, "params") {
        Some(value) => parse_param_schema(t, value)?,
        None => ParamSchema::default(),
    };
    let own = |reference: &KindRef| reference.plugin == plugin && reference.major == major;
    let declared = |reference: &KindRef| kinds.contains(&reference.kind);
    let kind = match field(entries, "kind") {
        None => None,
        Some(value) => {
            let reference = value.as_str().and_then(KindRef::parse).ok_or_else(|| {
                panel(format!(
                    "panels.{t}.kind must be a kind reference: <plugin>@<major>/<kind>"
                ))
            })?;
            if own(&reference) && !declared(&reference) {
                return Err(panel(format!(
                    "panels.{t}.kind names {reference}, which this plugin's kinds don't declare"
                )));
            }
            Some(reference)
        }
    };
    let reads = match field(entries, "reads") {
        None => None,
        Some(value) => Some(parse_reads(t, value, &own, &declared)?),
    };
    if reads.is_some() && matches!(refresh, RefreshPolicy::OnEvent { .. }) {
        return Err(panel(format!(
            "panels.{t}: a panel type can't both follow selection keys and refresh on events in M4"
        )));
    }
    let page = match field(entries, "page") {
        None => None,
        Some(value) => Some(parse_page(t, value, entries)?),
    };
    let loads = page.as_ref().is_some_and(|page| !page.loads_for.is_empty());
    if loads && matches!(refresh, RefreshPolicy::OnEvent { .. }) {
        return Err(panel(format!(
            "panels.{t}: a panel type can't both load for selection keys and refresh on events"
        )));
    }
    let plain = |name: &str| field(entries, name).map(StrictValue::to_value);
    Ok(PanelType {
        title: title.to_owned(),
        produces: produces.map(str::to_owned),
        min_minor,
        loader: loader.to_owned(),
        refresh,
        time_limit_secs,
        paging: plain("paging"),
        columns: plain("columns"),
        x_axis: plain("x_axis"),
        y_axis: plain("y_axis"),
        params,
        kind,
        reads,
        page,
    })
}

fn parse_page(
    t: &str,
    folder: &StrictValue,
    entries: &[(String, StrictValue)],
) -> Result<PageType, ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    let folder = folder
        .as_str()
        .filter(|text| valid_plugin_path(text))
        .ok_or_else(|| {
            panel(format!(
                "panels.{t}.page must be the relative path of a folder, by the rules for a loader's path"
            ))
        })?;
    let keys = |name: &str| match field(entries, name) {
        None => Ok(Vec::new()),
        Some(value) => parse_page_keys(t, name, value),
    };
    let (selects, follows, loads_for) = (keys("selects")?, keys("follows")?, keys("loads_for")?);
    if let Some(i) = loads_for.iter().position(|key| !follows.contains(key)) {
        return Err(panel(format!(
            "panels.{t}.loads_for[{i}] must be one of follows"
        )));
    }
    let without_pages = match field(entries, "without_pages") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| panel(format!("panels.{t}.without_pages must be a string")))?
                .to_owned(),
        ),
    };
    Ok(PageType {
        folder: folder.to_owned(),
        selects,
        follows,
        loads_for,
        without_pages,
    })
}

fn parse_page_keys(t: &str, name: &str, value: &StrictValue) -> Result<Vec<String>, ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    let items: Option<Vec<&str>> = value
        .as_array()
        .filter(|items| items.len() <= PAGE_KEYS_MAX)
        .and_then(|items| items.iter().map(StrictValue::as_str).collect());
    let Some(items) = items else {
        return Err(panel(format!(
            "panels.{t}.{name} must be a list of at most {PAGE_KEYS_MAX} selection keys"
        )));
    };
    for (i, key) in items.iter().enumerate() {
        if !valid_param_name(key) {
            return Err(panel(format!(
                "panels.{t}.{name}[{i}] must be 1 to 64 bytes of a-z, 0-9 and _, starting with a letter"
            )));
        }
        if let Some(j) = items[..i].iter().position(|earlier| earlier == key) {
            return Err(panel(format!("panels.{t}.{name}[{i}] repeats {name}[{j}]")));
        }
    }
    Ok(items.into_iter().map(str::to_owned).collect())
}

fn parse_reads(
    t: &str,
    value: &StrictValue,
    own: &dyn Fn(&KindRef) -> bool,
    declared: &dyn Fn(&KindRef) -> bool,
) -> Result<Vec<KindRef>, ManifestError> {
    let panel = |detail: String| fail(ManifestErrorKind::Panel, detail);
    let items: Option<Vec<&str>> = value
        .as_array()
        .filter(|items| (1..=READS_MAX).contains(&items.len()))
        .and_then(|items| items.iter().map(StrictValue::as_str).collect());
    let Some(items) = items else {
        return Err(panel(format!(
            "panels.{t}.reads must be a list of 1 to {READS_MAX} kind references"
        )));
    };
    let mut reads: Vec<KindRef> = Vec::new();
    for (i, text) in items.iter().enumerate() {
        let reference = KindRef::parse(text).ok_or_else(|| {
            panel(format!(
                "panels.{t}.reads[{i}] must be a kind reference: <plugin>@<major>/<kind>"
            ))
        })?;
        if let Some(j) = reads.iter().position(|earlier| *earlier == reference) {
            return Err(panel(format!("panels.{t}.reads[{i}] repeats reads[{j}]")));
        }
        if own(&reference) && !declared(&reference) {
            return Err(panel(format!(
                "panels.{t}.reads[{i}] names {reference}, which this plugin's kinds don't declare"
            )));
        }
        reads.push(reference);
    }
    Ok(reads)
}

const PARAM_TOP_KEYWORDS: [&str; 6] = [
    "type",
    "additionalProperties",
    "properties",
    "required",
    "title",
    "description",
];

fn parse_param_schema(t: &str, value: &StrictValue) -> Result<ParamSchema, ManifestError> {
    let params = |detail: String| fail(ManifestErrorKind::Params, detail);
    let prefix = format!("panels.{t}.params");
    let entries = value.as_object().unwrap_or(&[]);
    let properties = field(entries, "properties").and_then(StrictValue::as_object);
    let shaped = value.as_object().is_some()
        && field(entries, "type").and_then(StrictValue::as_str) == Some("object")
        && matches!(
            field(entries, "additionalProperties"),
            Some(StrictValue::Bool(false))
        );
    let Some(properties) = properties.filter(|_| shaped) else {
        return Err(params(format!(
            "{prefix} must be an object with type \"object\", additionalProperties false and properties"
        )));
    };
    if entries
        .iter()
        .any(|(key, _)| !PARAM_TOP_KEYWORDS.contains(&key.as_str()))
    {
        return Err(params(format!(
            "{prefix} has a keyword outside the parameter subset"
        )));
    }
    if properties.len() > PARAMS_MAX {
        return Err(params(format!(
            "{prefix}.properties holds {} parameters; the limit is {PARAMS_MAX}",
            properties.len()
        )));
    }
    let properties = sorted(properties);
    if properties.iter().any(|(name, _)| !valid_param_name(name)) {
        return Err(params(format!(
            "{prefix}.properties has a name that isn't 1 to 64 bytes of a-z, 0-9 and _, starting with a letter"
        )));
    }
    let mut required = BTreeSet::new();
    if let Some(list) = field(entries, "required") {
        let refusal = || {
            params(format!(
                "{prefix}.required must list distinct declared parameters"
            ))
        };
        let items = list.as_array().ok_or_else(refusal)?;
        for item in items {
            let name = item.as_str().ok_or_else(refusal)?;
            let declared = properties.iter().any(|(declared, _)| *declared == name);
            if !declared || !required.insert(name.to_owned()) {
                return Err(refusal());
            }
        }
    }
    let title = optional_text(entries, "title", &prefix, ManifestErrorKind::Params, true)?;
    let description = optional_text(
        entries,
        "description",
        &prefix,
        ManifestErrorKind::Params,
        false,
    )?;
    let mut parsed = BTreeMap::new();
    for (name, property) in &properties {
        parsed.insert(
            (*name).to_owned(),
            parse_property(&format!("{prefix}.properties.{name}"), property)?,
        );
    }
    Ok(ParamSchema {
        title,
        description,
        required,
        properties: parsed,
    })
}

/// A `title` (`is_title`) or `description` that follows row 5's text, when the object has one.
fn optional_text(
    entries: &[(String, StrictValue)],
    name: &str,
    prefix: &str,
    kind: ManifestErrorKind,
    is_title: bool,
) -> Result<Option<String>, ManifestError> {
    let Some(value) = field(entries, name) else {
        return Ok(None);
    };
    let text = value.as_str().filter(|text| {
        if is_title {
            valid_title(text)
        } else {
            valid_description(text)
        }
    });
    match text {
        Some(text) => Ok(Some(text.to_owned())),
        None if is_title => Err(fail(
            kind,
            format!("{prefix}.{name} must be 1 to {TITLE_MAX_BYTES} bytes with no control characters"),
        )),
        None => Err(fail(
            kind,
            format!("{prefix}.{name} must be a string of at most {DESCRIPTION_MAX_BYTES} bytes with no control characters"),
        )),
    }
}

const PROPERTY_KEYWORDS: [&str; 13] = [
    "type",
    "title",
    "description",
    "enum",
    "const",
    "default",
    "minLength",
    "maxLength",
    "minimum",
    "maximum",
    "pattern",
    "format",
    "x-combine-setting",
];

fn is_scalar(value: &Value) -> bool {
    matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_))
}

fn length_bound(value: &StrictValue) -> Option<u64> {
    value
        .as_number()
        .and_then(Number::as_u64)
        .filter(|n| *n <= PARAM_STRING_MAX_BYTES as u64)
}

fn parse_property(prefix: &str, value: &StrictValue) -> Result<ParamProperty, ManifestError> {
    let params = |detail: String| fail(ManifestErrorKind::Params, detail);
    let Some(entries) = value.as_object() else {
        return Err(params(format!("{prefix} must be an object")));
    };
    if entries
        .iter()
        .any(|(key, _)| !PROPERTY_KEYWORDS.contains(&key.as_str()))
    {
        return Err(params(format!(
            "{prefix} has a keyword outside the parameter subset"
        )));
    }
    let kind = field(entries, "type")
        .and_then(StrictValue::as_str)
        .and_then(ParamKind::parse)
        .ok_or_else(|| {
            params(format!(
                "{prefix}.type must be string, integer, number or boolean"
            ))
        })?;
    let has = |name: &str| field(entries, name).is_some();
    if kind != ParamKind::String
        && ["minLength", "maxLength", "pattern", "format"]
            .iter()
            .any(|n| has(n))
    {
        return Err(params(format!(
            "{prefix}: minLength, maxLength, pattern and format apply only to a string"
        )));
    }
    if !matches!(kind, ParamKind::Integer | ParamKind::Number)
        && ["minimum", "maximum"].iter().any(|n| has(n))
    {
        return Err(params(format!(
            "{prefix}: minimum and maximum apply only to an integer or a number"
        )));
    }
    let min_length = field(entries, "minLength").map(length_bound);
    let max_length = field(entries, "maxLength").map(length_bound);
    let lengths_ok = match (min_length, max_length) {
        (Some(None), _) | (_, Some(None)) => false,
        (Some(Some(min)), Some(Some(max))) => min <= max,
        _ => true,
    };
    if !lengths_ok {
        return Err(params(format!(
            "{prefix}.minLength and maxLength must be integers from 0 to {PARAM_STRING_MAX_BYTES}, minLength at most maxLength"
        )));
    }
    let bound = |name: &str| field(entries, name).map(|v| v.as_number().cloned());
    let (minimum, maximum) = (bound("minimum"), bound("maximum"));
    let bounds_ok = match (&minimum, &maximum) {
        (Some(None), _) | (_, Some(None)) => false,
        (Some(Some(min)), Some(Some(max))) => {
            if kind == ParamKind::Integer {
                min.is_i64() && max.is_i64() && min.as_i64() <= max.as_i64()
            } else {
                min.as_f64() <= max.as_f64()
            }
        }
        (Some(Some(only)), None) | (None, Some(Some(only))) => {
            kind != ParamKind::Integer || only.is_i64()
        }
        (None, None) => true,
    };
    if !bounds_ok {
        return Err(params(format!(
            "{prefix}.minimum and maximum must be numbers (integers for an integer), minimum at most maximum"
        )));
    }
    let pattern = match field(entries, "pattern") {
        None => None,
        Some(value) => {
            let text = value
                .as_str()
                .filter(|text| !text.is_empty() && text.len() <= PARAM_PATTERN_MAX_BYTES)
                .ok_or_else(|| {
                    params(format!(
                        "{prefix}.pattern must be 1 to {PARAM_PATTERN_MAX_BYTES} bytes"
                    ))
                })?;
            let regex = Regex::new(text).map_err(|_| {
                params(format!(
                    "{prefix}.pattern isn't a regular expression the daemon's regex engine accepts"
                ))
            })?;
            Some(ParamPattern {
                text: text.to_owned(),
                regex,
            })
        }
    };
    let format = match field(entries, "format") {
        None => None,
        Some(value) => match value.as_str() {
            Some("date-time") => Some(ParamFormat::DateTime),
            Some("uri") => Some(ParamFormat::Uri),
            _ => {
                return Err(params(format!("{prefix}.format must be date-time or uri")));
            }
        },
    };
    let enum_values = match field(entries, "enum") {
        None => None,
        Some(value) => {
            let refusal = || {
                params(format!(
                    "{prefix}.enum must hold 1 to {ENUM_MAX} distinct strings, numbers or booleans"
                ))
            };
            let items: Vec<Value> = value
                .as_array()
                .ok_or_else(refusal)?
                .iter()
                .map(StrictValue::to_value)
                .collect();
            let distinct = items
                .iter()
                .enumerate()
                .all(|(i, item)| !items[..i].contains(item));
            if items.is_empty()
                || items.len() > ENUM_MAX
                || !items.iter().all(is_scalar)
                || !distinct
            {
                return Err(refusal());
            }
            Some(items)
        }
    };
    let scalar = |name: &str| -> Result<Option<Value>, ManifestError> {
        match field(entries, name).map(StrictValue::to_value) {
            None => Ok(None),
            Some(value) if is_scalar(&value) => Ok(Some(value)),
            Some(_) => Err(params(format!(
                "{prefix}.{name} must be a string, number or boolean"
            ))),
        }
    };
    let const_value = scalar("const")?;
    let default = scalar("default")?;
    let title = optional_text(entries, "title", prefix, ManifestErrorKind::Params, true)?;
    let description = optional_text(
        entries,
        "description",
        prefix,
        ManifestErrorKind::Params,
        false,
    )?;
    let setting = match field(entries, "x-combine-setting") {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .filter(|key| valid_settings_key(key))
                .ok_or_else(|| {
                    params(format!(
                        "{prefix}.x-combine-setting must be a space settings key outside the combine. namespace"
                    ))
                })?
                .to_owned(),
        ),
    };
    Ok(ParamProperty {
        kind,
        title,
        description,
        enum_values,
        const_value,
        default,
        min_length: min_length.flatten(),
        max_length: max_length.flatten(),
        minimum: minimum.flatten(),
        maximum: maximum.flatten(),
        pattern,
        format,
        setting,
    })
}

/// The size limits, once plugin.json says which files are a page's. `files` are the paths and
/// sizes, in byte order.
pub fn check_file_budgets<'a>(
    manifest: &PluginManifest,
    files: impl IntoIterator<Item = (&'a str, usize)>,
) -> Result<(), ManifestError> {
    let files_error = |detail: String| Err(fail(ManifestErrorKind::Files, detail));
    let (mut page_total, mut other_total) = (0, 0);
    for (path, size) in files {
        if manifest.is_page_file(path) {
            page_total += size;
            if size > PAGE_FILE_MAX_BYTES {
                return files_error(format!(
                    "{path} is {size} bytes; a page's file is at most {PAGE_FILE_MAX_BYTES}"
                ));
            }
        } else {
            other_total += size;
            if size > PLUGIN_FILE_MAX_BYTES {
                return files_error(format!(
                    "{path} is {size} bytes; a plugin file is at most {PLUGIN_FILE_MAX_BYTES}"
                ));
            }
        }
    }
    if other_total > PLUGIN_BYTES_MAX {
        return files_error(format!(
            "the plugin's files are {other_total} bytes; the limit is {PLUGIN_BYTES_MAX}"
        ));
    }
    if page_total > PAGE_BYTES_MAX {
        return files_error(format!(
            "the files of the plugin's pages are {page_total} bytes; the limit is {PAGE_BYTES_MAX}"
        ));
    }
    Ok(())
}

/// Phase 3: each loader names a file of the plugin, and the file is UTF-8 text; each page has its
/// `index.html`; then each kind has its `kinds/<name>.json`.
pub fn check_loader_files(
    manifest: &PluginManifest,
    files: &[(&str, &[u8])],
) -> Result<(), ManifestError> {
    for (t, panel) in &manifest.panels {
        let Some((_, bytes)) = files.iter().find(|(path, _)| *path == panel.loader) else {
            return Err(fail(
                ManifestErrorKind::Files,
                format!("panels.{t}.loader names no file of the plugin"),
            ));
        };
        if std::str::from_utf8(bytes).is_err() {
            return Err(fail(
                ManifestErrorKind::Files,
                format!("panels.{t}.loader isn't UTF-8 text"),
            ));
        }
        if let Some(page) = &panel.page {
            let index = format!("{}/index.html", page.folder);
            if !files.iter().any(|(file, _)| *file == index) {
                return Err(fail(
                    ManifestErrorKind::Files,
                    format!("panels.{t}.page has no index.html ({index})"),
                ));
            }
        }
    }
    for (i, name) in manifest.kinds.iter().enumerate() {
        let path = format!("kinds/{name}.json");
        if !files.iter().any(|(file, _)| *file == path) {
            return Err(fail(
                ManifestErrorKind::Files,
                format!("kinds[{i}] names no file of the plugin ({path})"),
            ));
        }
    }
    Ok(())
}

/// The file list text: one line `<sha256 hex of the file>  <path>\n` per file, in byte order of
/// the path.
pub fn file_list_text(files: &[(&str, &[u8])]) -> String {
    let mut ordered: Vec<&(&str, &[u8])> = files.iter().collect();
    ordered.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut text = String::new();
    for (path, bytes) in ordered {
        text.push_str(&sha256_hex(bytes));
        text.push_str("  ");
        text.push_str(path);
        text.push('\n');
    }
    text
}

/// The plugin hash: the lowercase hex SHA-256 of the file list text.
pub fn plugin_hash(files: &[(&str, &[u8])]) -> String {
    sha256_hex(file_list_text(files).as_bytes())
}

/// The lowercase hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    hex
}

/// The bytes a string takes between the quotes of its JSON encoding.
pub fn json_len(text: &str) -> usize {
    text.chars()
        .map(|c| match c {
            '\u{0}'..='\u{1f}' => 6,
            '"' | '\\' => 2,
            other => other.len_utf8(),
        })
        .sum()
}

const PRODUCES: &str = "combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1";

fn refuse(detail: String) -> ManifestError {
    fail(ManifestErrorKind::Panel, detail)
}

/// Phase 2 of the checks, for each panel type in byte order: what it `produces` against the
/// record types a daemon ships, then `min_minor`, then its descriptor. A panel type that fills a
/// kind has none of these checks: its kind decides them.
pub fn check_plugin(manifest: &PluginManifest) -> Result<(), ManifestError> {
    for (t, panel) in &manifest.panels {
        if let Some(produces) = &panel.produces {
            if !crate::kinds::RECORD_TYPES.contains(&produces.as_str()) {
                return Err(refuse(format!(
                    "panels.{t}.produces must be one of {PRODUCES}"
                )));
            }
            if panel.min_minor != 0 {
                return Err(refuse(format!(
                    "panels.{t}.min_minor is {}; this daemon ships minor 0 of {produces}",
                    panel.min_minor
                )));
            }
            check_descriptor(&manifest.name, t, produces, panel)?;
        }
        if let RefreshPolicy::OnEvent { triggers } = &panel.refresh {
            check_on_event(t, triggers)?;
        }
    }
    Ok(())
}

const COLUMNS_SHAPE: &str =
    "columns must be a list of objects with a string id, label and type, and a boolean highlight if any";
const COLUMNS_MAX: usize = 32;
const COLUMN_LABEL_MAX_BYTES: usize = 512;
const PLUGIN_NAME_MAX_BYTES: usize = 64;

/// A panel type's descriptor rules, in the daemon's order: the shape of `paging`, `columns`,
/// `x_axis` and `y_axis`, then the record type's own rules for columns, `x_axis`, `y_axis` and
/// `paging`, then the plugin's name. A JSON null for any of the four is refused.
fn check_descriptor(
    plugin_name: &str,
    panel_type: &str,
    produces: &str,
    panel: &PanelType,
) -> Result<(), ManifestError> {
    let shape = |what: &str| refuse(format!("panels.{panel_type}: {what}"));
    let paging = match &panel.paging {
        None => None,
        Some(value) => {
            let text = |name: &str| value.get(name).and_then(Value::as_str);
            let exact = value.as_object().is_some_and(|object| object.len() == 2);
            match (exact, text("mode"), text("key")) {
                (true, Some(mode), Some(key)) => Some((mode, key)),
                _ => return Err(shape("paging must be an object with a string mode and key")),
            }
        }
    };
    let columns = match &panel.columns {
        None => None,
        Some(value) => {
            let items = value.as_array().ok_or_else(|| shape(COLUMNS_SHAPE))?;
            let mut specs = Vec::with_capacity(items.len());
            for item in items {
                let text = |name: &str| item.get(name).and_then(Value::as_str);
                let members = match item.get("highlight") {
                    None => 3,
                    Some(Value::Bool(_)) => 4,
                    Some(_) => return Err(shape(COLUMNS_SHAPE)),
                };
                let exact = item
                    .as_object()
                    .is_some_and(|object| object.len() == members);
                match (exact, text("id"), text("label"), text("type")) {
                    (true, Some(id), Some(label), Some(column_type)) => {
                        specs.push((id, label, column_type));
                    }
                    _ => return Err(shape(COLUMNS_SHAPE)),
                }
            }
            Some(specs)
        }
    };
    let x_axis = match &panel.x_axis {
        None => None,
        Some(value) => Some(
            value
                .as_str()
                .ok_or_else(|| shape("x_axis must be a string"))?,
        ),
    };
    let y_axis = match &panel.y_axis {
        None => None,
        Some(value) => {
            let number = |name: &str| value.get(name).and_then(Value::as_f64);
            let exact = value.as_object().is_some_and(|object| object.len() == 2);
            match (exact, number("min"), number("max")) {
                (true, Some(min), Some(max)) => Some((min, max)),
                _ => return Err(shape("y_axis must be an object with a number min and max")),
            }
        }
    };
    let record_type = produces;
    let is_row = record_type == "combine/row@1";
    let is_series = record_type == "combine/series@1";
    let is_table = matches!(
        record_type,
        "combine/row@1" | "combine/issue@1" | "combine/pull_request@1" | "combine/check@1"
    );
    let refusal = check_columns(is_row, columns.as_deref())
        .or_else(|| check_x_axis(is_series, x_axis))
        .or_else(|| check_y_axis(is_series, y_axis))
        .or_else(|| check_paging(record_type, is_table, paging))
        .or_else(|| {
            let valid = (1..=PLUGIN_NAME_MAX_BYTES).contains(&plugin_name.len())
                && plugin_name.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'.' | b'-')
                });
            (!valid).then(|| "plugin is 1 to 64 bytes of a-z, 0-9, _, . and -".to_owned())
        });
    match refusal {
        Some(message) => Err(shape(&message)),
        None => Ok(()),
    }
}

fn check_columns(is_row: bool, specs: Option<&[(&str, &str, &str)]>) -> Option<String> {
    let specs = match (is_row, specs) {
        (true, None) => {
            return Some("combine/row@1 needs columns: 1 to 32 of {id, label, type}".to_owned())
        }
        (false, Some(_)) => return Some("columns are only for combine/row@1".to_owned()),
        (false, None) => return None,
        (true, Some(specs)) => specs,
    };
    if specs.is_empty() || specs.len() > COLUMNS_MAX {
        return Some(format!(
            "columns holds {} entries; combine/row@1 takes 1 to 32",
            specs.len()
        ));
    }
    let mut seen: Vec<&str> = Vec::with_capacity(specs.len());
    for (id, label, column_type) in specs {
        let bytes = id.as_bytes();
        let id_ok = (1..=64).contains(&bytes.len())
            && bytes[0].is_ascii_lowercase()
            && bytes[1..]
                .iter()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_');
        if !id_ok {
            return Some(
                "a column id is 1 to 64 bytes of a-z, 0-9 and _, starting with a letter".to_owned(),
            );
        }
        if seen.contains(id) {
            return Some("two columns share an id".to_owned());
        }
        let label_len = json_len(label);
        if label_len == 0 || label_len > COLUMN_LABEL_MAX_BYTES {
            return Some("a column label is 1 to 512 bytes".to_owned());
        }
        if !["text", "number", "time", "url", "state", "user", "tags"].contains(column_type) {
            return Some(
                "a column type is text, number, time, url, state, user or tags".to_owned(),
            );
        }
        seen.push(id);
    }
    None
}

fn check_x_axis(is_series: bool, x_axis: Option<&str>) -> Option<String> {
    match (is_series, x_axis) {
        (true, None) => Some("combine/series@1 needs x_axis: time or category".to_owned()),
        (false, Some(_)) => Some("x_axis is only for combine/series@1".to_owned()),
        (false, None) | (true, Some("time" | "category")) => None,
        (true, Some(_)) => Some("x_axis is time or category".to_owned()),
    }
}

fn check_y_axis(is_series: bool, y_axis: Option<(f64, f64)>) -> Option<String> {
    let (min, max) = y_axis?;
    if !is_series {
        return Some("y_axis is only for combine/series@1".to_owned());
    }
    combine_protocol::YAxis::new(min, max).is_none().then(|| {
        "y_axis is {min, max}: two numbers from -1e15 to 1e15, min below max and not almost the same"
            .to_owned()
    })
}

fn check_paging(record_type: &str, is_table: bool, paging: Option<(&str, &str)>) -> Option<String> {
    let (mode, key) = paging?;
    if !is_table {
        return Some(match record_type {
            "combine/log@1" | "combine/series@1" => {
                "combine/log@1 and combine/series@1 take no paging".to_owned()
            }
            _ => format!("{record_type} takes no paging"),
        });
    }
    if !matches!(mode, "append" | "snapshot") {
        return Some("paging mode is append or snapshot".to_owned());
    }
    let wanted = if record_type == "combine/row@1" {
        "/key"
    } else {
        "/ref"
    };
    (key != wanted).then(|| {
        "paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1".to_owned()
    })
}

//! trust.json as the `combine` commands read and write it: the plugin installs and the approved
//! execution manifests of this host, its strict parse, its caps and its one encoding. It mirrors
//! `combined`'s `model/trust_file.rs`, and `tests/plugin_parity.rs` locks the two together. Pure:
//! no I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;
use serde_json::{Number, Value};

use crate::plugin_manifest::{json_len, valid_plugin_name, valid_settings_key, Release};
use crate::strict_json::{parse_strict, StrictJsonError, StrictValue, STRICT_DEPTH_MAX};

/// The one trust.json version.
pub const TRUST_VERSION: u64 = 1;
/// The most bytes trust.json may hold.
pub const TRUST_MAX_BYTES: usize = 8_388_608;
/// The most plugin installs.
pub const INSTALLS_MAX: usize = 64;
/// The most approvals of each origin.
pub const APPROVALS_PER_ORIGIN_MAX: usize = 4_096;
/// The most value approvals.
pub const VALUE_APPROVALS_MAX: usize = 4_096;
/// The most bytes of a value approval's string value, as JSON.
pub const VALUE_APPROVAL_VALUE_MAX_BYTES: usize = 4_096;
/// The most settings an approval records.
pub const APPROVAL_SETTINGS_MAX: usize = 32;
/// The most bytes of a project path or a space.
pub const TRUST_PATH_MAX_BYTES: usize = 4_096;
/// The most bytes of a panel ID shown with an approval.
pub const APPROVAL_PANEL_MAX_BYTES: usize = 255;

/// What kind of rule trust.json broke.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrustFileErrorKind {
    TooLarge,
    Json,
    DuplicateKey,
    Version,
    Schema,
    Install,
    Approval,
    Value,
}

impl TrustFileErrorKind {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            TrustFileErrorKind::TooLarge => "too_large",
            TrustFileErrorKind::Json => "json",
            TrustFileErrorKind::DuplicateKey => "duplicate_key",
            TrustFileErrorKind::Version => "version",
            TrustFileErrorKind::Schema => "schema",
            TrustFileErrorKind::Install => "install",
            TrustFileErrorKind::Approval => "approval",
            TrustFileErrorKind::Value => "value",
        }
    }
}

/// The first rule trust.json broke. A detail never holds file text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrustFileError {
    pub kind: TrustFileErrorKind,
    pub detail: String,
}

impl fmt::Display for TrustFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.detail)
    }
}

impl std::error::Error for TrustFileError {}

fn fail(kind: TrustFileErrorKind, detail: impl Into<String>) -> TrustFileError {
    TrustFileError {
        kind,
        detail: detail.into(),
    }
}

/// Where a plugin is installed for.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum Scope {
    Host,
    /// One project, by its canonical path.
    Project(String),
}

impl Scope {
    /// `host` or `project`.
    pub fn as_str(&self) -> &'static str {
        match self {
            Scope::Host => "host",
            Scope::Project(_) => "project",
        }
    }
}

/// A plugin approved to run: its code and capabilities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginInstall {
    pub scope: Scope,
    pub name: String,
    pub release: Release,
    pub hash: String,
    pub at_ms: u64,
}

/// Who approved a manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Origin {
    User,
    Agent,
}

impl Origin {
    /// `user` or `agent`.
    pub fn as_str(self) -> &'static str {
        match self {
            Origin::User => "user",
            Origin::Agent => "agent",
        }
    }
}

/// One approved execution manifest hash.
#[derive(Debug, Clone, PartialEq)]
pub struct ManifestApproval {
    pub hash: String,
    pub space: String,
    pub panel: String,
    pub origin: Origin,
    pub at_ms: u64,
    /// The space settings values the approved manifest read.
    pub settings: BTreeMap<String, Value>,
}

/// One approved settings value: `value` is approved for `key` in `space`, and for nothing else.
#[derive(Debug, Clone, PartialEq)]
pub struct ValueApproval {
    pub space: String,
    pub key: String,
    pub value: Value,
    pub at_ms: u64,
}

/// A parsed trust.json, its installs and approvals in the order the file encodes them.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct TrustFile {
    plugins: Vec<PluginInstall>,
    manifests: Vec<ManifestApproval>,
    values: Vec<ValueApproval>,
}

fn value_key(record: &ValueApproval) -> (&str, &str, String) {
    (&record.space, &record.key, record.value.to_string())
}

fn install_key(install: &PluginInstall) -> (u8, &str, &str) {
    match &install.scope {
        Scope::Host => (0, "", &install.name),
        Scope::Project(project) => (1, project, &install.name),
    }
}

impl TrustFile {
    /// A file with no installs and no approvals.
    pub fn empty() -> TrustFile {
        TrustFile::default()
    }

    /// The installs, host before project, then by project and name.
    pub fn plugins(&self) -> &[PluginInstall] {
        &self.plugins
    }

    /// The approvals, by hash.
    pub fn manifests(&self) -> &[ManifestApproval] {
        &self.manifests
    }

    /// The value approvals, by space, key and value.
    pub fn values(&self) -> &[ValueApproval] {
        &self.values
    }

    /// The approval of `hash`, if there is one.
    pub fn approval(&self, hash: &str) -> Option<&ManifestApproval> {
        self.manifests.iter().find(|record| record.hash == hash)
    }

    fn sorted(mut self) -> TrustFile {
        self.plugins
            .sort_by(|a, b| install_key(a).cmp(&install_key(b)));
        self.manifests.sort_by(|a, b| a.hash.cmp(&b.hash));
        self.values.sort_by_cached_key(|record| {
            let (space, key, value) = value_key(record);
            (space.to_owned(), key.to_owned(), value)
        });
        self
    }

    /// The file with `install` in it, replacing the install of the same scope and name. A 65th
    /// install is refused.
    pub fn with_install(&self, install: PluginInstall) -> Result<TrustFile, TrustFileError> {
        let mut next = self.clone();
        let same =
            |other: &PluginInstall| other.scope == install.scope && other.name == install.name;
        match next.plugins.iter().position(same) {
            Some(at) => next.plugins[at] = install,
            None if next.plugins.len() >= INSTALLS_MAX => {
                return Err(fail(
                    TrustFileErrorKind::Install,
                    format!("trust.json holds {INSTALLS_MAX} plugin installs; the limit is {INSTALLS_MAX}"),
                ));
            }
            None => next.plugins.push(install),
        }
        Ok(next.sorted())
    }

    /// The file without the install of `scope` and `name`, or `None` when there is none.
    /// Approvals stay.
    pub fn without_install(&self, scope: &Scope, name: &str) -> Option<TrustFile> {
        let at = self
            .plugins
            .iter()
            .position(|install| install.scope == *scope && install.name == name)?;
        let mut next = self.clone();
        next.plugins.remove(at);
        Some(next)
    }

    /// The file with `approval` in it. A hash already there leaves the file as it is. Past
    /// [`APPROVALS_PER_ORIGIN_MAX`] records of the origin, the oldest of that origin goes; past
    /// [`TRUST_MAX_BYTES`] of encoding, the oldest agent approval goes, then the oldest value
    /// approval, and the oldest user approval only once neither is left.
    pub fn with_approval(&self, approval: ManifestApproval) -> TrustFile {
        if self.approval(&approval.hash).is_some() {
            return self.clone();
        }
        let origin = approval.origin;
        let mut next = self.clone();
        next.manifests.push(approval);
        next = next.sorted();
        let count = |file: &TrustFile, origin: Origin| {
            file.manifests.iter().filter(|r| r.origin == origin).count()
        };
        while count(&next, origin) > APPROVALS_PER_ORIGIN_MAX {
            next.evict_oldest(Some(origin));
        }
        next.shrink();
        next
    }

    /// The file with `approval` in it. The same space, key and value already there takes the
    /// newer `at_ms`. Past [`VALUE_APPROVALS_MAX`] records, the oldest goes; past
    /// [`TRUST_MAX_BYTES`] of encoding, records go as [`TrustFile::with_approval`] says.
    pub fn with_value(&self, approval: ValueApproval) -> TrustFile {
        let mut next = self.clone();
        let same = |other: &ValueApproval| {
            other.space == approval.space
                && other.key == approval.key
                && other.value == approval.value
        };
        match next.values.iter().position(same) {
            Some(at) => next.values[at].at_ms = next.values[at].at_ms.max(approval.at_ms),
            None => next.values.push(approval),
        }
        next = next.sorted();
        while next.values.len() > VALUE_APPROVALS_MAX {
            next.evict_oldest_value();
        }
        next.shrink();
        next
    }

    /// The shared shrink rule: while the encoding passes [`TRUST_MAX_BYTES`], the oldest agent
    /// approval goes, then the oldest value approval, then the oldest user approval.
    fn shrink(&mut self) {
        while self.encoded_len_over_max() {
            let has = |origin: Origin| self.manifests.iter().any(|r| r.origin == origin);
            let evicted = if has(Origin::Agent) {
                self.evict_oldest(Some(Origin::Agent))
            } else if !self.values.is_empty() {
                self.evict_oldest_value()
            } else {
                self.evict_oldest(Some(Origin::User))
            };
            if !evicted {
                break;
            }
        }
    }

    fn evict_oldest_value(&mut self) -> bool {
        let oldest = self
            .values
            .iter()
            .enumerate()
            .min_by_key(|(_, record)| record.at_ms)
            .map(|(at, _)| at);
        match oldest {
            Some(at) => {
                self.values.remove(at);
                true
            }
            None => false,
        }
    }

    /// Whether the encoding passes [`TRUST_MAX_BYTES`]. A cheap upper bound answers when it can,
    /// so a file far from the limit isn't encoded on every approval.
    fn encoded_len_over_max(&self) -> bool {
        let installs: usize = self
            .plugins
            .iter()
            .map(|install| {
                let project = match &install.scope {
                    Scope::Host => 0,
                    Scope::Project(path) => json_len(path),
                };
                300 + project + install.name.len()
            })
            .sum();
        let approvals: usize = self
            .manifests
            .iter()
            .map(|record| {
                let settings: usize = record
                    .settings
                    .iter()
                    .map(|(key, value)| {
                        let value = match value {
                            Value::String(text) => json_len(text) + 2,
                            _ => 40,
                        };
                        json_len(key) + value + 24
                    })
                    .sum();
                400 + json_len(&record.space) + json_len(&record.panel) + settings
            })
            .sum();
        let values: usize = self
            .values
            .iter()
            .map(|record| {
                let value = match &record.value {
                    Value::String(text) => json_len(text) + 2,
                    _ => 40,
                };
                200 + json_len(&record.space) + json_len(&record.key) + value
            })
            .sum();
        installs + approvals + values > TRUST_MAX_BYTES && self.encode().len() > TRUST_MAX_BYTES
    }

    fn evict_oldest(&mut self, origin: Option<Origin>) -> bool {
        let oldest = self
            .manifests
            .iter()
            .enumerate()
            .filter(|(_, record)| origin.is_none_or(|o| record.origin == o))
            .min_by_key(|(_, record)| record.at_ms)
            .map(|(at, _)| at);
        match oldest {
            Some(at) => {
                self.manifests.remove(at);
                true
            }
            None => false,
        }
    }

    /// The file's one encoding: pretty JSON and a newline, keys in the order the format shows,
    /// installs and approvals sorted.
    pub fn encode(&self) -> String {
        #[derive(Serialize)]
        struct Install<'a> {
            scope: &'static str,
            #[serde(skip_serializing_if = "Option::is_none")]
            project: Option<&'a str>,
            name: &'a str,
            release: String,
            hash: &'a str,
            at_ms: u64,
        }
        #[derive(Serialize)]
        struct Approval<'a> {
            hash: &'a str,
            space: &'a str,
            panel: &'a str,
            origin: &'static str,
            at_ms: u64,
            settings: &'a BTreeMap<String, Value>,
        }
        #[derive(Serialize)]
        struct ValueRecord<'a> {
            space: &'a str,
            key: &'a str,
            value: &'a Value,
            at_ms: u64,
        }
        #[derive(Serialize)]
        struct File<'a> {
            version: u64,
            plugins: Vec<Install<'a>>,
            manifests: Vec<Approval<'a>>,
            #[serde(skip_serializing_if = "Vec::is_empty")]
            values: Vec<ValueRecord<'a>>,
        }
        let file = File {
            version: TRUST_VERSION,
            plugins: self
                .plugins
                .iter()
                .map(|install| Install {
                    scope: install.scope.as_str(),
                    project: match &install.scope {
                        Scope::Host => None,
                        Scope::Project(project) => Some(project),
                    },
                    name: &install.name,
                    release: install.release.to_string(),
                    hash: &install.hash,
                    at_ms: install.at_ms,
                })
                .collect(),
            manifests: self
                .manifests
                .iter()
                .map(|record| Approval {
                    hash: &record.hash,
                    space: &record.space,
                    panel: &record.panel,
                    origin: record.origin.as_str(),
                    at_ms: record.at_ms,
                    settings: &record.settings,
                })
                .collect(),
            values: self
                .values
                .iter()
                .map(|record| ValueRecord {
                    space: &record.space,
                    key: &record.key,
                    value: &record.value,
                    at_ms: record.at_ms,
                })
                .collect(),
        };
        let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
        text.push('\n');
        text
    }
}

fn is_hash(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn is_absolute_path(text: &str) -> bool {
    text.starts_with('/') && text.len() <= TRUST_PATH_MAX_BYTES && !text.contains('\0')
}

fn lookup<'a>(entries: &'a [(String, StrictValue)], name: &str) -> Option<&'a StrictValue> {
    entries
        .iter()
        .find(|(key, _)| key == name)
        .map(|(_, value)| value)
}

/// Parses trust.json. The first failure wins.
pub fn parse_trust_file(bytes: &[u8]) -> Result<TrustFile, TrustFileError> {
    if bytes.len() > TRUST_MAX_BYTES {
        return Err(fail(
            TrustFileErrorKind::TooLarge,
            format!(
                "trust.json is {} bytes; the limit is {TRUST_MAX_BYTES}",
                bytes.len()
            ),
        ));
    }
    let root = parse_strict(bytes).map_err(|error| match error {
        StrictJsonError::Json { line, column } => fail(
            TrustFileErrorKind::Json,
            format!("trust.json isn't valid JSON (line {line}, column {column})"),
        ),
        StrictJsonError::DuplicateKey { line, column } => fail(
            TrustFileErrorKind::DuplicateKey,
            format!("trust.json repeats a key in one object (line {line}, column {column})"),
        ),
        StrictJsonError::TooDeep => fail(
            TrustFileErrorKind::Json,
            format!("trust.json nests deeper than {STRICT_DEPTH_MAX} levels"),
        ),
    })?;
    let version_ok = root
        .get("version")
        .and_then(StrictValue::as_number)
        .and_then(Number::as_u64)
        == Some(TRUST_VERSION);
    let Some(top) = root.as_object().filter(|_| version_ok) else {
        return Err(fail(
            TrustFileErrorKind::Version,
            format!("trust.json must be an object whose version is {TRUST_VERSION}"),
        ));
    };
    if top
        .iter()
        .any(|(key, _)| !matches!(key.as_str(), "version" | "plugins" | "manifests" | "values"))
    {
        return Err(fail(
            TrustFileErrorKind::Schema,
            "trust.json has a field that isn't part of the file",
        ));
    }
    let list = |name: &str| -> Result<&[StrictValue], TrustFileError> {
        match lookup(top, name) {
            None => Ok(&[]),
            Some(value) => value
                .as_array()
                .ok_or_else(|| fail(TrustFileErrorKind::Schema, format!("{name} must be a list"))),
        }
    };
    let (plugin_items, manifest_items) = (list("plugins")?, list("manifests")?);
    let value_items = list("values")?;
    let plugins = parse_installs(plugin_items)?;
    let manifests = parse_approvals(manifest_items)?;
    let values = parse_values(value_items)?;
    Ok(TrustFile {
        plugins,
        manifests,
        values,
    }
    .sorted())
}

fn object_fields<'a>(
    value: &'a StrictValue,
    allowed: &[&str],
    label: &str,
    kind: TrustFileErrorKind,
    what: &str,
) -> Result<&'a [(String, StrictValue)], TrustFileError> {
    let entries = value
        .as_object()
        .ok_or_else(|| fail(kind, format!("{label} must be an object")))?;
    if entries
        .iter()
        .any(|(key, _)| !allowed.contains(&key.as_str()))
    {
        return Err(fail(
            kind,
            format!("{label} has a field that isn't part of {what}"),
        ));
    }
    Ok(entries)
}

fn parse_installs(items: &[StrictValue]) -> Result<Vec<PluginInstall>, TrustFileError> {
    let bad = |detail: String| fail(TrustFileErrorKind::Install, detail);
    if items.len() > INSTALLS_MAX {
        return Err(bad(format!(
            "plugins holds {} installs; the limit is {INSTALLS_MAX}",
            items.len()
        )));
    }
    let mut installs: Vec<PluginInstall> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let label = format!("plugins[{i}]");
        let entries = object_fields(
            item,
            &["scope", "project", "name", "release", "hash", "at_ms"],
            &label,
            TrustFileErrorKind::Install,
            "an install",
        )?;
        for name in ["scope", "name", "release", "hash", "at_ms"] {
            if lookup(entries, name).is_none() {
                return Err(bad(format!("{label}.{name} is missing")));
            }
        }
        let project = lookup(entries, "project");
        let scope = match (
            lookup(entries, "scope").and_then(StrictValue::as_str),
            project,
        ) {
            (Some("host"), None) => Scope::Host,
            (Some("project"), Some(project)) => {
                match project.as_str().filter(|p| is_absolute_path(p)) {
                    Some(path) => Scope::Project(path.to_owned()),
                    None => {
                        return Err(bad(format!(
                        "{label}.project must be an absolute path of at most {TRUST_PATH_MAX_BYTES} bytes with no NUL"
                    )));
                    }
                }
            }
            (Some("host" | "project"), _) => {
                return Err(bad(format!(
                    "{label}.project is present exactly when scope is project"
                )));
            }
            _ => return Err(bad(format!("{label}.scope must be host or project"))),
        };
        let name = lookup(entries, "name")
            .and_then(StrictValue::as_str)
            .filter(|name| valid_plugin_name(name))
            .ok_or_else(|| bad(format!("{label}.name isn't a plugin name")))?;
        let release = lookup(entries, "release")
            .and_then(StrictValue::as_str)
            .and_then(Release::parse)
            .ok_or_else(|| bad(format!("{label}.release must be MAJOR.MINOR.PATCH")))?;
        let hash = lookup(entries, "hash")
            .and_then(StrictValue::as_str)
            .filter(|hash| is_hash(hash))
            .ok_or_else(|| bad(format!("{label}.hash must be 64 lowercase hex digits")))?;
        let at_ms = lookup(entries, "at_ms")
            .and_then(StrictValue::as_number)
            .and_then(Number::as_u64)
            .ok_or_else(|| {
                bad(format!(
                    "{label}.at_ms must be a whole number of at least 0"
                ))
            })?;
        let install = PluginInstall {
            scope,
            name: name.to_owned(),
            release,
            hash: hash.to_owned(),
            at_ms,
        };
        if let Some(j) = installs
            .iter()
            .position(|earlier| earlier.scope == install.scope && earlier.name == install.name)
        {
            return Err(bad(format!("{label} repeats plugins[{j}]")));
        }
        installs.push(install);
    }
    Ok(installs)
}

fn parse_approvals(items: &[StrictValue]) -> Result<Vec<ManifestApproval>, TrustFileError> {
    let bad = |detail: String| fail(TrustFileErrorKind::Approval, detail);
    let mut approvals: Vec<ManifestApproval> = Vec::with_capacity(items.len());
    let mut seen: BTreeMap<String, usize> = BTreeMap::new();
    let mut counts = [0usize; 2];
    for (i, item) in items.iter().enumerate() {
        let label = format!("manifests[{i}]");
        let entries = object_fields(
            item,
            &["hash", "space", "panel", "origin", "at_ms", "settings"],
            &label,
            TrustFileErrorKind::Approval,
            "an approval",
        )?;
        for name in ["hash", "space", "panel", "origin", "at_ms"] {
            if lookup(entries, name).is_none() {
                return Err(bad(format!("{label}.{name} is missing")));
            }
        }
        let hash = lookup(entries, "hash")
            .and_then(StrictValue::as_str)
            .filter(|hash| is_hash(hash))
            .ok_or_else(|| bad(format!("{label}.hash must be 64 lowercase hex digits")))?;
        let space = lookup(entries, "space")
            .and_then(StrictValue::as_str)
            .filter(|space| is_absolute_path(space))
            .ok_or_else(|| bad(format!("{label}.space must be an absolute path")))?;
        let panel = lookup(entries, "panel")
            .and_then(StrictValue::as_str)
            .filter(|panel| {
                !panel.is_empty()
                    && panel.len() <= APPROVAL_PANEL_MAX_BYTES
                    && !panel.chars().any(char::is_control)
            })
            .ok_or_else(|| {
                bad(format!(
                    "{label}.panel must be 1 to {APPROVAL_PANEL_MAX_BYTES} bytes with no control characters"
                ))
            })?;
        let origin = match lookup(entries, "origin").and_then(StrictValue::as_str) {
            Some("user") => Origin::User,
            Some("agent") => Origin::Agent,
            _ => return Err(bad(format!("{label}.origin must be user or agent"))),
        };
        let at_ms = lookup(entries, "at_ms")
            .and_then(StrictValue::as_number)
            .and_then(Number::as_u64)
            .ok_or_else(|| {
                bad(format!(
                    "{label}.at_ms must be a whole number of at least 0"
                ))
            })?;
        let settings = parse_approval_settings(&label, lookup(entries, "settings"))?;
        if let Some(j) = seen.insert(hash.to_owned(), i) {
            return Err(bad(format!("{label} repeats manifests[{j}]")));
        }
        let slot = usize::from(origin == Origin::Agent);
        counts[slot] += 1;
        if counts[slot] > APPROVALS_PER_ORIGIN_MAX {
            return Err(bad(format!(
                "manifests holds more than {APPROVALS_PER_ORIGIN_MAX} {} records",
                origin.as_str()
            )));
        }
        approvals.push(ManifestApproval {
            hash: hash.to_owned(),
            space: space.to_owned(),
            panel: panel.to_owned(),
            origin,
            at_ms,
            settings,
        });
    }
    Ok(approvals)
}

fn parse_approval_settings(
    label: &str,
    value: Option<&StrictValue>,
) -> Result<BTreeMap<String, Value>, TrustFileError> {
    let bad = |detail: String| fail(TrustFileErrorKind::Approval, detail);
    let Some(value) = value else {
        return Ok(BTreeMap::new());
    };
    let entries = value
        .as_object()
        .ok_or_else(|| bad(format!("{label}.settings must be an object")))?;
    if entries.len() > APPROVAL_SETTINGS_MAX {
        return Err(bad(format!(
            "{label}.settings holds {} entries; the limit is {APPROVAL_SETTINGS_MAX}",
            entries.len()
        )));
    }
    let mut settings = BTreeMap::new();
    let mut keys = BTreeSet::new();
    for (key, value) in entries {
        if !valid_settings_key(key) || !keys.insert(key.as_str()) {
            return Err(bad(format!(
                "{label}.settings has a key that isn't a settings key"
            )));
        }
        let value = value.to_value();
        if !matches!(value, Value::String(_) | Value::Number(_) | Value::Bool(_)) {
            return Err(bad(format!(
                "{label}.settings has a value that isn't a string, number or boolean"
            )));
        }
        settings.insert(key.clone(), value);
    }
    Ok(settings)
}

fn parse_values(items: &[StrictValue]) -> Result<Vec<ValueApproval>, TrustFileError> {
    let bad = |detail: String| fail(TrustFileErrorKind::Value, detail);
    if items.len() > VALUE_APPROVALS_MAX {
        return Err(bad(format!(
            "values holds more than {VALUE_APPROVALS_MAX} records"
        )));
    }
    let mut values: Vec<ValueApproval> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let label = format!("values[{i}]");
        let entries = object_fields(
            item,
            &["space", "key", "value", "at_ms"],
            &label,
            TrustFileErrorKind::Value,
            "a value approval",
        )?;
        for name in ["space", "key", "value", "at_ms"] {
            if lookup(entries, name).is_none() {
                return Err(bad(format!("{label}.{name} is missing")));
            }
        }
        let space = lookup(entries, "space")
            .and_then(StrictValue::as_str)
            .filter(|space| is_absolute_path(space))
            .ok_or_else(|| bad(format!("{label}.space must be an absolute path")))?;
        let key = lookup(entries, "key")
            .and_then(StrictValue::as_str)
            .filter(|key| valid_settings_key(key))
            .ok_or_else(|| bad(format!("{label}.key isn't a settings key")))?;
        let value = lookup(entries, "value")
            .map(StrictValue::to_value)
            .filter(|value| match value {
                Value::String(text) => json_len(text) <= VALUE_APPROVAL_VALUE_MAX_BYTES,
                Value::Number(_) | Value::Bool(_) => true,
                _ => false,
            })
            .ok_or_else(|| {
                bad(format!(
                    "{label}.value must be a string of at most {VALUE_APPROVAL_VALUE_MAX_BYTES} JSON bytes, a number or a boolean"
                ))
            })?;
        let at_ms = lookup(entries, "at_ms")
            .and_then(StrictValue::as_number)
            .and_then(Number::as_u64)
            .ok_or_else(|| {
                bad(format!(
                    "{label}.at_ms must be a whole number of at least 0"
                ))
            })?;
        if let Some(j) = values.iter().position(|earlier| {
            earlier.space == space && earlier.key == key && earlier.value == value
        }) {
            return Err(bad(format!("{label} repeats values[{j}]")));
        }
        values.push(ValueApproval {
            space: space.to_owned(),
            key: key.to_owned(),
            value,
            at_ms,
        });
    }
    Ok(values)
}

//! The two files a space keeps under `.workspace/`: settings.json (the values plugin parameters
//! may read, and the project's app URLs) and plugins.lock.json (the plugin releases the project pins). Strict parses; pure:
//! no I/O.

use std::collections::BTreeMap;

use combine_protocol::{parse_app_urls, AppUrl};
use serde_json::{Number, Value};

use super::agent::json_len;
use super::plugin_manifest::{
    settings_key_reserved, settings_key_shape, valid_plugin_name, Release, PARAM_STRING_MAX_BYTES,
};
use super::strict_json::{parse_strict, StrictJsonError, StrictValue, STRICT_DEPTH_MAX};

/// The most bytes settings.json may hold.
pub const SPACE_SETTINGS_MAX_BYTES: usize = 16_384;
/// The most keys settings.json holds.
pub const SPACE_SETTINGS_KEYS_MAX: usize = 256;
/// The most bytes plugins.lock.json may hold.
pub const PLUGIN_LOCK_MAX_BYTES: usize = 65_536;
/// The most plugins plugins.lock.json pins.
pub const PLUGIN_LOCK_ENTRIES_MAX: usize = 64;

/// A file a space keeps under `.workspace/`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpaceFile {
    Settings,
    Lock,
}

impl SpaceFile {
    /// The file's name under `.workspace/`.
    pub fn path(self) -> &'static str {
        match self {
            SpaceFile::Settings => "settings.json",
            SpaceFile::Lock => "plugins.lock.json",
        }
    }

    /// The most bytes the file may hold.
    pub fn max_bytes(self) -> usize {
        match self {
            SpaceFile::Settings => SPACE_SETTINGS_MAX_BYTES,
            SpaceFile::Lock => PLUGIN_LOCK_MAX_BYTES,
        }
    }
}

/// The values a space's settings.json sets.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct SpaceSettings {
    /// Every well-formed key, including those no parameter binds.
    pub values: BTreeMap<String, Value>,
    /// The project's app URLs, in the order they are shown.
    pub app_urls: Vec<AppUrl>,
}

/// The one encoding the daemon writes settings.json in: `{"version":1,"settings":{…}}`, with
/// `"app_urls":[…]` after it when there are any, as pretty JSON with the keys in byte order, and a newline. Every key is kept, those no parameter binds
/// included; the source's formatting and number spelling aren't. It parses back, with
/// [`parse_space_settings`], to an equal [`SpaceSettings`].
pub fn encode_space_settings(settings: &SpaceSettings) -> String {
    #[derive(serde::Serialize)]
    struct File<'a> {
        version: u64,
        settings: &'a BTreeMap<String, Value>,
        #[serde(skip_serializing_if = "<[AppUrl]>::is_empty")]
        app_urls: &'a [AppUrl],
    }
    let file = File {
        version: 1,
        settings: &settings.values,
        app_urls: &settings.app_urls,
    };
    let mut text = serde_json::to_string_pretty(&file).unwrap_or_default();
    text.push('\n');
    text
}

fn strict(bytes: &[u8], file: &str) -> Result<StrictValue, String> {
    parse_strict(bytes).map_err(|error| match error {
        StrictJsonError::Json { line, column } => {
            format!("{file} isn't valid JSON (line {line}, column {column})")
        }
        StrictJsonError::DuplicateKey { line, column } => {
            format!("{file} repeats a key in one object (line {line}, column {column})")
        }
        StrictJsonError::TooDeep => format!("{file} nests deeper than {STRICT_DEPTH_MAX} levels"),
    })
}

fn top_level<'a>(
    root: &'a StrictValue,
    file: &str,
    others: &[&str],
    members: &str,
) -> Result<&'a [(String, StrictValue)], String> {
    let version_ok = root
        .get("version")
        .and_then(StrictValue::as_number)
        .and_then(Number::as_u64)
        == Some(1);
    let Some(entries) = root.as_object().filter(|_| version_ok) else {
        return Err(format!("{file} must be an object whose version is 1"));
    };
    if entries
        .iter()
        .any(|(key, _)| key != "version" && !others.contains(&key.as_str()))
    {
        return Err(format!(
            "{file} has a top-level field other than version{members}"
        ));
    }
    Ok(entries)
}

/// Parses settings.json. The error is the reason that follows `the space settings can't be used: `.
pub fn parse_space_settings(bytes: &[u8]) -> Result<SpaceSettings, String> {
    if bytes.len() > SPACE_SETTINGS_MAX_BYTES {
        return Err(format!(
            "settings.json is {} bytes; the limit is {SPACE_SETTINGS_MAX_BYTES}",
            bytes.len()
        ));
    }
    let root = strict(bytes, "settings.json")?;
    let top = top_level(
        &root,
        "settings.json",
        &["settings", "app_urls"],
        ", settings and app_urls",
    )?;
    let app_urls = match top.iter().find(|(key, _)| key == "app_urls") {
        Some((_, list)) => read_app_urls(list)?,
        None => Vec::new(),
    };
    let Some(settings) = top
        .iter()
        .find(|(key, _)| key == "settings")
        .map(|(_, v)| v)
    else {
        return Ok(SpaceSettings {
            values: BTreeMap::new(),
            app_urls,
        });
    };
    let entries = settings
        .as_object()
        .ok_or_else(|| "settings must be an object".to_owned())?;
    if entries.len() > SPACE_SETTINGS_KEYS_MAX {
        return Err(format!(
            "settings holds {} keys; the limit is {SPACE_SETTINGS_KEYS_MAX}",
            entries.len()
        ));
    }
    let mut values = BTreeMap::new();
    for (at, (key, value)) in entries.iter().enumerate() {
        let i = at + 1;
        if !settings_key_shape(key) {
            return Err(format!(
                "settings key {i} isn't <namespace>.<name> in lower case, at most 128 bytes"
            ));
        }
        if settings_key_reserved(key) {
            return Err(format!(
                "settings key {i} is in the reserved combine. namespace"
            ));
        }
        match value {
            StrictValue::Bool(_) | StrictValue::Number(_) => {}
            StrictValue::String(text) if json_len(text) <= PARAM_STRING_MAX_BYTES => {}
            StrictValue::String(_) => {
                return Err(format!(
                    "settings.{key} is a string over {PARAM_STRING_MAX_BYTES} bytes"
                ));
            }
            _ => {
                return Err(format!(
                    "settings.{key} must be a string, number or boolean"
                ))
            }
        }
        values.insert(key.clone(), value.to_value());
    }
    Ok(SpaceSettings { values, app_urls })
}

/// Reads `app_urls`: `{ "name", "url", "ports"? }` each, by the rules the wire has too.
fn read_app_urls(list: &StrictValue) -> Result<Vec<AppUrl>, String> {
    let StrictValue::Array(items) = list else {
        return Err("app_urls must be a list".to_owned());
    };
    let mut urls = Vec::new();
    for (at, item) in items.iter().enumerate() {
        let entry = item.as_object().and_then(|fields| {
            fields
                .iter()
                .all(|(key, _)| matches!(key.as_str(), "name" | "url" | "ports"))
                .then(|| read_app_url(item))?
        });
        urls.push(entry.ok_or_else(|| {
            format!(
                "app URL {} must be {{ name, url }}, with a list of port numbers as ports if it has more",
                at + 1
            )
        })?);
    }
    parse_app_urls(&urls)
}

fn read_app_url(item: &StrictValue) -> Option<AppUrl> {
    let ports = match item.get("ports") {
        None => Vec::new(),
        Some(StrictValue::Array(ports)) => ports
            .iter()
            .map(|port| port.as_number()?.as_u64()?.try_into().ok())
            .collect::<Option<Vec<u16>>>()?,
        Some(_) => return None,
    };
    Some(AppUrl {
        name: item.get("name")?.as_str()?.to_owned(),
        url: item.get("url")?.as_str()?.to_owned(),
        ports,
    })
}

/// What plugins.lock.json pins for one plugin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockEntry {
    pub release: Release,
    pub hash: String,
}

/// The plugins a project pins.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PluginLock {
    pub entries: BTreeMap<String, LockEntry>,
}

/// Parses plugins.lock.json. The error is the reason that follows `the plugin lockfile can't be
/// used: `.
pub fn parse_plugin_lock(bytes: &[u8]) -> Result<PluginLock, String> {
    const FILE: &str = "plugins.lock.json";
    if bytes.len() > PLUGIN_LOCK_MAX_BYTES {
        return Err(format!(
            "{FILE} is {} bytes; the limit is {PLUGIN_LOCK_MAX_BYTES}",
            bytes.len()
        ));
    }
    let root = strict(bytes, FILE)?;
    let top = top_level(&root, FILE, &["plugins"], " and plugins")?;
    let Some(plugins) = top.iter().find(|(key, _)| key == "plugins").map(|(_, v)| v) else {
        return Ok(PluginLock::default());
    };
    let entries = plugins
        .as_object()
        .ok_or_else(|| "plugins must be an object".to_owned())?;
    if entries.len() > PLUGIN_LOCK_ENTRIES_MAX {
        return Err(format!(
            "plugins holds {} entries; the limit is {PLUGIN_LOCK_ENTRIES_MAX}",
            entries.len()
        ));
    }
    let mut ordered: Vec<&(String, StrictValue)> = entries.iter().collect();
    ordered.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut lock = PluginLock::default();
    for (name, value) in ordered {
        if !valid_plugin_name(name) {
            return Err(
                "plugins has a name that isn't 1 to 32 bytes of a-z, 0-9 and -, starting with a letter"
                    .to_owned(),
            );
        }
        let entry = lock_entry(value).ok_or_else(|| {
            format!(
                "plugins.{name} must be {{ release, hash }} with a release MAJOR.MINOR.PATCH and a 64 hex digit hash"
            )
        })?;
        lock.entries.insert(name.clone(), entry);
    }
    Ok(lock)
}

fn lock_entry(value: &StrictValue) -> Option<LockEntry> {
    let fields = value.as_object()?;
    if fields.len() != 2 {
        return None;
    }
    let release = Release::parse(value.get("release")?.as_str()?)?;
    let hash = value.get("hash")?.as_str()?;
    let hex = hash.len() == 64 && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
    hex.then(|| LockEntry {
        release,
        hash: hash.to_owned(),
    })
}

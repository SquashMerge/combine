//! Read-only agent configuration discovery. Precedence is resolved before conversion, so a
//! disabled or unsupported selected entry never revives a lower-precedence definition.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fmt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

use jsonc_parser::{tokens::Token, Scanner, ScannerOptions};
use serde::de::{value::SeqAccessDeserializer, MapAccess, SeqAccess, Visitor};
use serde::{Deserialize, Deserializer};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use super::quote_word;
use crate::host_files;
use crate::settings::{McpServer, SettingsErrorKind, SETTINGS_MAX_BYTES};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Family {
    Claude,
    Opencode,
}

impl Family {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Opencode => "opencode",
        }
    }
}

/// Invocation inputs captured once, rather than consulting the environment during conversion.
#[derive(Debug, Clone)]
pub struct Inputs {
    pub home: Option<PathBuf>,
    pub xdg_config_home: Option<OsString>,
    pub path: Option<OsString>,
    pub cwd: PathBuf,
}

impl Inputs {
    pub fn capture() -> std::io::Result<Self> {
        Ok(Self {
            home: std::env::var_os("HOME")
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            xdg_config_home: std::env::var_os("XDG_CONFIG_HOME"),
            path: std::env::var_os("PATH"),
            cwd: std::env::current_dir()?,
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Origin {
    pub family: Family,
    pub path: PathBuf,
    pub key: String,
}

impl Origin {
    pub fn display(&self) -> String {
        format!(
            "{} {} {}",
            self.family.as_str(),
            quote_word(&self.path.to_string_lossy()),
            quote_word(&self.key)
        )
    }
}

/// A supported launch has a validated temporary label solely to reuse the pure model.
/// That label is removed for comparison and replaced before any approval or persistence.
#[derive(Debug, Clone)]
pub struct Proposal {
    pub name: String,
    pub origins: Vec<Origin>,
    pub normalized: Result<McpServer, &'static str>,
    comparison_bytes: Option<String>,
    pub comparison_hash: Option<String>,
    pub env_names: Option<Vec<String>>,
    pub bearer_env: Option<String>,
}

impl Proposal {
    pub fn at_label(&self, label: &str) -> Result<McpServer, &'static str> {
        let server = self.normalized.as_ref().map_err(|reason| *reason)?;
        let mut value: Value = serde_json::from_str(&server.canonical_json())
            .map_err(|_| "invalid normalized definition")?;
        value["label"] = Value::String(label.to_owned());
        McpServer::parse(&value.to_string()).map_err(|error| match error.kind {
            SettingsErrorKind::TooLarge => "MCP definition exceeds 1 MiB",
            _ => "invalid storage definition",
        })
    }
}

#[derive(Debug, Default)]
pub struct Discovery {
    pub proposals: Vec<Proposal>,
    pub diagnostics: Vec<String>,
}

// Preserve the duplicate bit until the object is identified as a server's headers.
// All other keys retain the normal last-wins map behavior.
#[derive(Clone)]
enum ConfigValue {
    Object(ConfigObject),
    Other(Value),
}

#[derive(Clone, Default)]
struct ConfigObject {
    fields: BTreeMap<String, ConfigValue>,
    duplicate_authorization: bool,
}

impl ConfigValue {
    fn as_object(&self) -> Option<&ConfigObject> {
        match self {
            Self::Object(object) => Some(object),
            Self::Other(_) => None,
        }
    }

    fn get(&self, key: &str) -> Option<&Self> {
        self.as_object()?.fields.get(key)
    }

    fn to_json(&self) -> Value {
        match self {
            Self::Object(object) => Value::Object(
                object
                    .fields
                    .iter()
                    .map(|(key, value)| (key.clone(), value.to_json()))
                    .collect(),
            ),
            Self::Other(value) => value.clone(),
        }
    }
}

impl<'de> Deserialize<'de> for ConfigValue {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ConfigVisitor;

        impl<'de> Visitor<'de> for ConfigVisitor {
            type Value = ConfigValue;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a JSON value")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut object = ConfigObject::default();
                while let Some((key, value)) = map.next_entry::<String, ConfigValue>()? {
                    let authorization = key.eq_ignore_ascii_case("authorization");
                    if object.fields.insert(key, value).is_some() && authorization {
                        object.duplicate_authorization = true;
                    }
                }
                Ok(ConfigValue::Object(object))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, seq: A) -> Result<Self::Value, A::Error> {
                Value::deserialize(SeqAccessDeserializer::new(seq)).map(ConfigValue::Other)
            }

            fn visit_unit<E>(self) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(Value::Null))
            }

            fn visit_bool<E>(self, value: bool) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }

            fn visit_i64<E>(self, value: i64) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }

            fn visit_u64<E>(self, value: u64) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }

            fn visit_f64<E>(self, value: f64) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }

            fn visit_str<E>(self, value: &str) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }

            fn visit_string<E>(self, value: String) -> Result<Self::Value, E> {
                Ok(ConfigValue::Other(value.into()))
            }
        }

        deserializer.deserialize_any(ConfigVisitor)
    }
}

struct Selected {
    value: Value,
    origin: Origin,
    native: bool,
    duplicate_authorization: bool,
}

impl Selected {
    fn new(value: &ConfigValue, origin: Origin, native: bool) -> Self {
        let duplicate_authorization = value
            .get("headers")
            .and_then(ConfigValue::as_object)
            .is_some_and(|headers| headers.duplicate_authorization);
        Self {
            value: value.to_json(),
            origin,
            native,
            duplicate_authorization,
        }
    }
}

struct Scan<'a> {
    inputs: &'a Inputs,
    project: PathBuf,
    selected: BTreeMap<(String, Family), Selected>,
    files: BTreeMap<PathBuf, Option<ConfigValue>>,
    diagnostics: Vec<String>,
}

pub fn discover(project: Option<&Path>, inputs: &Inputs) -> Result<Discovery, &'static str> {
    let project = project.unwrap_or(&inputs.cwd);
    let project = if project.is_absolute() {
        project.to_owned()
    } else {
        inputs.cwd.join(project)
    };
    let project = project
        .canonicalize()
        .map_err(|_| "project must be an existing directory")?;
    if !project.is_dir() || project.to_str().is_none() {
        return Err("project must be an existing UTF-8 directory");
    }
    let mut scan = Scan {
        inputs,
        project: project.clone(),
        selected: BTreeMap::new(),
        files: BTreeMap::new(),
        diagnostics: Vec::new(),
    };
    // The global Claude file is read once, even though its selected project wins last.
    let claude = inputs.home.as_ref().and_then(|home| {
        let path = home.join(".claude.json");
        scan.file(&path).map(|value| (path, value))
    });
    if let Some((path, value)) = &claude {
        scan.container(
            path,
            Family::Claude,
            "mcpServers",
            value.get("mcpServers"),
            false,
        );
    }
    let path = project.join(".mcp.json");
    if let Some(value) = scan.file(&path) {
        scan.container(
            &path,
            Family::Claude,
            "mcpServers",
            value.get("mcpServers"),
            false,
        );
    }
    if let Some((path, value)) = &claude {
        if let Some(projects) = value.get("projects") {
            if let Some(projects) = projects.as_object() {
                if let Some(value) = projects
                    .fields
                    .get(project.to_str().expect("checked project"))
                {
                    if value.as_object().is_some() {
                        let key = format!("projects[{}].mcpServers", project.display());
                        scan.container(path, Family::Claude, &key, value.get("mcpServers"), false);
                    } else {
                        scan.diagnostic(path, "selected project is not an object");
                    }
                }
            } else {
                scan.diagnostic(path, "projects is not an object");
            }
        }
    }
    let config_home = match inputs.xdg_config_home.as_ref() {
        Some(value) if !value.is_empty() && Path::new(value).is_absolute() => {
            Some(PathBuf::from(value))
        }
        Some(_) => {
            scan.diagnostics
                .push("XDG_CONFIG_HOME is not absolute and nonempty; using HOME fallback".into());
            inputs.home.as_ref().map(|home| home.join(".config"))
        }
        None => inputs.home.as_ref().map(|home| home.join(".config")),
    };
    let mut dirs = Vec::new();
    if let Some(home) = config_home {
        dirs.push(home.join("opencode"));
    }
    dirs.push(project.clone());
    dirs.push(project.join(".opencode"));
    for dir in dirs {
        for name in ["opencode.json", "opencode.jsonc"] {
            let path = dir.join(name);
            if let Some(value) = scan.file(&path) {
                scan.opencode(&path, &value);
            }
        }
    }
    let mut proposals: Vec<Proposal> = Vec::new();
    for ((name, family), selected) in &scan.selected {
        let normalized = scan.convert(*family, selected);
        let comparison_bytes = normalized.as_ref().ok().map(comparison_json);
        let comparison_hash = comparison_bytes.as_ref().map(|bytes| {
            Sha256::digest(bytes.as_bytes())
                .iter()
                .map(|byte| format!("{byte:02x}"))
                .collect()
        });
        proposals.push(Proposal {
            name: name.clone(),
            origins: vec![selected.origin.clone()],
            normalized,
            comparison_bytes,
            comparison_hash,
            env_names: selected
                .value
                .get(if *family == Family::Claude {
                    "env"
                } else {
                    "environment"
                })
                .and_then(Value::as_object)
                .map(|env| {
                    let mut names = env.keys().cloned().collect::<Vec<_>>();
                    names.sort();
                    names
                }),
            bearer_env: selected
                .value
                .get("headers")
                .filter(|_| !selected.duplicate_authorization)
                .and_then(Value::as_object)
                .filter(|headers| headers.len() == 1)
                .and_then(|headers| headers.iter().next())
                .and_then(|(key, value)| bearer(key, value, *family))
                .map(str::to_owned),
        });
    }
    Ok(Discovery {
        proposals,
        diagnostics: scan.diagnostics,
    })
}

/// Family filtering precedes coalescing. Unsupported entries are never coalesced.
pub fn variants(proposals: &[Proposal], from: Option<Family>) -> Vec<Proposal> {
    let mut result: Vec<Proposal> = Vec::new();
    for proposal in proposals.iter().filter(|p| {
        from.is_none_or(|family| p.origins.iter().any(|origin| origin.family == family))
    }) {
        if let Some(previous) = result.last_mut() {
            if previous.name == proposal.name
                && previous.comparison_bytes.is_some()
                && previous.comparison_bytes == proposal.comparison_bytes
            {
                previous.origins.extend(proposal.origins.clone());
                continue;
            }
        }
        result.push(proposal.clone());
    }
    result
}

fn comparison_json(server: &McpServer) -> String {
    // Canonical server fields are ASCII-ordered. Use an ordered map explicitly, independent
    // of serde_json's workspace-wide feature selection.
    let mut fields: BTreeMap<String, Value> =
        serde_json::from_str(&server.canonical_json()).expect("validated canonical JSON");
    fields.remove("label");
    serde_json::to_string(&fields).expect("JSON fields")
}

fn has_strict_jsonc_whitespace_and_strings(text: &str) -> bool {
    // The configured parser checks syntax but accepts extra whitespace and raw string controls.
    // Check the original token ranges, leaving comment contents and escaped controls alone.
    let mut scanner = Scanner::new(text, &ScannerOptions::default());
    let bytes = text.as_bytes();
    let mut end = 0;
    loop {
        let Ok(token) = scanner.scan() else {
            return false;
        };
        let start = scanner.token_start();
        if !bytes[end..start]
            .iter()
            .all(|b| matches!(b, b' ' | b'\t' | b'\n' | b'\r'))
        {
            return false;
        }
        let Some(token) = token else {
            return true;
        };
        end = scanner.token_end();
        if matches!(token, Token::String(_)) && bytes[start..end].iter().any(|&b| b < 0x20) {
            return false;
        }
    }
}

impl Scan<'_> {
    fn diagnostic(&mut self, path: &Path, reason: &'static str) {
        self.diagnostics
            .push(format!("{}: {reason}", quote_word(&path.to_string_lossy())));
    }

    fn file(&mut self, path: &Path) -> Option<ConfigValue> {
        if let Some(value) = self.files.get(path) {
            return value.clone();
        }
        let value = self.read_file(path);
        self.files.insert(path.to_owned(), value.clone());
        value
    }

    fn read_file(&mut self, path: &Path) -> Option<ConfigValue> {
        let bytes = match host_files::read_bytes(path, SETTINGS_MAX_BYTES) {
            Ok(Some(bytes)) if bytes.len() <= SETTINGS_MAX_BYTES => bytes,
            Ok(Some(_)) => {
                self.diagnostic(path, "file exceeds 1 MiB");
                return None;
            }
            Ok(None) => {
                self.diagnostic(path, "file is missing");
                return None;
            }
            Err(_) => {
                self.diagnostic(path, "file is unreadable");
                return None;
            }
        };
        let Ok(text) = std::str::from_utf8(&bytes) else {
            self.diagnostic(path, "file is not UTF-8");
            return None;
        };
        let value = if path.extension().is_some_and(|ext| ext == "jsonc") {
            jsonc_parser::parse_to_serde_value(
                text,
                &jsonc_parser::ParseOptions {
                    allow_comments: true,
                    allow_trailing_commas: true,
                    allow_loose_object_property_names: false,
                    allow_bare_decimal_point_numbers: false,
                    allow_extended_string_escapes: false,
                    allow_hexadecimal_numbers: false,
                    allow_missing_commas: false,
                    allow_single_quoted_strings: false,
                    allow_unary_plus_numbers: false,
                    allow_non_finite_numbers: false,
                },
            )
            .ok()
            .flatten()
            .filter(|_| has_strict_jsonc_whitespace_and_strings(text))
        } else {
            serde_json::from_str(text).ok()
        };
        match value {
            Some(value @ ConfigValue::Object(_)) => Some(value),
            _ => {
                self.diagnostic(path, "file is not a valid JSON object");
                None
            }
        }
    }

    fn container(
        &mut self,
        path: &Path,
        family: Family,
        key: &str,
        value: Option<&ConfigValue>,
        native: bool,
    ) {
        let Some(value) = value else { return };
        let Some(entries) = value.as_object() else {
            self.diagnostic(path, "server container is not an object");
            return;
        };
        for (name, value) in &entries.fields {
            self.selected.insert(
                (name.clone(), family),
                Selected::new(
                    value,
                    Origin {
                        family,
                        path: path.to_owned(),
                        key: format!("{key}[{}]", quote_word(name)),
                    },
                    native,
                ),
            );
        }
    }

    fn opencode(&mut self, path: &Path, value: &ConfigValue) {
        let Some(mcp) = value.get("mcp") else { return };
        let Some(object) = mcp.as_object() else {
            self.diagnostic(path, "mcp is not an object");
            return;
        };
        for (name, value) in object
            .fields
            .iter()
            .filter(|(name, _)| name.as_str() != "servers")
        {
            self.selected.insert(
                (name.clone(), Family::Opencode),
                Selected::new(
                    value,
                    Origin {
                        family: Family::Opencode,
                        path: path.to_owned(),
                        key: format!("mcp[{}]", quote_word(name)),
                    },
                    false,
                ),
            );
        }
        self.container(
            path,
            Family::Opencode,
            "mcp.servers",
            object.fields.get("servers"),
            true,
        );
    }

    fn convert(&self, family: Family, selected: &Selected) -> Result<McpServer, &'static str> {
        let object = selected
            .value
            .as_object()
            .ok_or("server is not an object")?;
        if selected.duplicate_authorization {
            return Err("only one Authorization header is supported");
        }
        check_substitutions(object, family)?;
        if family == Family::Opencode {
            let flag = if selected.native {
                "disabled"
            } else {
                "enabled"
            };
            if let Some(value) = object.get(flag) {
                let value = value.as_bool().ok_or("invalid enabled/disabled flag")?;
                if value == selected.native {
                    return Err("server is disabled");
                }
            }
        }
        let kind = object.get("type").map(Value::as_str);
        let local = match (family, kind) {
            (Family::Claude, None | Some(Some("stdio"))) => true,
            (Family::Claude, Some(Some("http" | "streamable-http"))) => false,
            (Family::Opencode, Some(Some("local"))) => true,
            (Family::Opencode, Some(Some("remote"))) => false,
            _ => return Err("unsupported transport"),
        };
        let allowed: &[&str] = match (family, local) {
            (Family::Claude, true) => &["type", "command", "args", "env"],
            (Family::Claude, false) => &["type", "url", "headers"],
            (Family::Opencode, true) => &["type", "command", "environment", "cwd", "timeout"],
            (Family::Opencode, false) => &["type", "url", "headers", "oauth", "timeout"],
        };
        if object.keys().any(|key| {
            !allowed.contains(&key.as_str())
                && !(family == Family::Opencode
                    && key
                        == if selected.native {
                            "disabled"
                        } else {
                            "enabled"
                        })
        }) {
            return Err("unsupported server field or runtime option");
        }
        let definition = if local {
            let (program, args) = match family {
                Family::Claude => (
                    object
                        .get("command")
                        .and_then(Value::as_str)
                        .ok_or("command must be a string")?
                        .to_owned(),
                    object
                        .get("args")
                        .map(strings)
                        .transpose()?
                        .unwrap_or_default(),
                ),
                Family::Opencode => {
                    let command = strings(object.get("command").ok_or("command is missing")?)?;
                    let (program, args) = command.split_first().ok_or("command is empty")?;
                    (program.clone(), args.to_vec())
                }
            };
            let env_key = if family == Family::Claude {
                "env"
            } else {
                "environment"
            };
            let env: BTreeMap<String, String> = object
                .get(env_key)
                .map(|value| {
                    serde_json::from_value(value.clone())
                        .map_err(|_| "environment must be a string map")
                })
                .transpose()?
                .unwrap_or_default();
            let cwd = object
                .get("cwd")
                .map(|v| v.as_str().ok_or("cwd must be a string"))
                .transpose()?
                .map_or_else(|| self.project.clone(), |cwd| self.project.join(cwd));
            let cwd = cwd.canonicalize().map_err(|_| "cwd is unavailable")?;
            if !cwd.is_dir() {
                return Err("cwd is not a directory");
            }
            let cwd_text = cwd.to_str().ok_or("cwd is not UTF-8")?;
            let path = env
                .get("PATH")
                .map(OsString::from)
                .or_else(|| self.inputs.path.clone());
            let program = resolve_program(&program, &cwd, path.as_deref())?;
            json!({"label":"proposal", "transport":"stdio", "program":program, "args":args, "env":env, "cwd":cwd_text})
        } else {
            if let Some(oauth) = object.get("oauth") {
                if oauth != &Value::Bool(false) {
                    return Err("configured OAuth is unsupported");
                }
            }
            let url = object
                .get("url")
                .and_then(Value::as_str)
                .ok_or("URL must be a string")?;
            let headers = object
                .get("headers")
                .and_then(Value::as_object)
                .ok_or("an env-bearer Authorization header is required")?;
            if headers.len() != 1 {
                return Err("only one Authorization header is supported");
            }
            let (key, value) = headers.iter().next().expect("one header");
            let bearer = bearer(key, value, family)
                .ok_or("an exact env-bearer Authorization header is required")?;
            json!({"label":"proposal", "transport":"http", "url":url, "bearer_env":bearer})
        };
        McpServer::parse(&definition.to_string())
            .map_err(|_| "invalid normalized launch definition")
    }
}

fn strings(value: &Value) -> Result<Vec<String>, &'static str> {
    serde_json::from_value(value.clone()).map_err(|_| "command/args must be a string array")
}

fn has_substitution(value: &str) -> bool {
    ["${", "{env:", "{file:"]
        .iter()
        .any(|prefix| value.contains(prefix))
}

fn bearer<'a>(key: &str, value: &'a Value, family: Family) -> Option<&'a str> {
    if !key.eq_ignore_ascii_case("authorization") {
        return None;
    }
    let prefix = match family {
        Family::Claude => "Bearer ${",
        Family::Opencode => "Bearer {env:",
    };
    let name = value.as_str()?.strip_prefix(prefix)?.strip_suffix('}')?;
    let bytes = name.as_bytes();
    (!bytes.is_empty()
        && bytes.len() <= 64
        && (bytes[0].is_ascii_uppercase() || bytes[0] == b'_')
        && bytes
            .iter()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || *b == b'_'))
    .then_some(name)
}

fn check_substitutions(object: &Map<String, Value>, family: Family) -> Result<(), &'static str> {
    fn contains(value: &Value) -> bool {
        match value {
            Value::String(s) => has_substitution(s),
            Value::Array(values) => values.iter().any(contains),
            Value::Object(values) => values.values().any(contains),
            _ => false,
        }
    }
    for key in ["command", "args", "env", "environment", "cwd", "url"] {
        if object.get(key).is_some_and(contains) {
            return Err("launch substitutions are unsupported");
        }
    }
    if let Some(headers) = object.get("headers") {
        if let Some(headers) = headers.as_object() {
            for (key, value) in headers {
                if has_substitution(key)
                    || (contains(value) && bearer(key, value, family).is_none())
                {
                    return Err("launch substitutions are unsupported");
                }
            }
        } else if contains(headers) {
            return Err("launch substitutions are unsupported");
        }
    }
    Ok(())
}

fn lexical_absolute(path: &Path) -> PathBuf {
    let mut result = PathBuf::from("/");
    for component in path.components() {
        match component {
            Component::Normal(word) => result.push(word),
            Component::ParentDir => {
                result.pop();
            }
            _ => {}
        }
    }
    result
}

fn resolve_program(
    program: &str,
    cwd: &Path,
    path: Option<&std::ffi::OsStr>,
) -> Result<String, &'static str> {
    if program.is_empty() || program.contains('\0') {
        return Err("program is unavailable");
    }
    let candidates = if program.contains('/') {
        vec![cwd.join(program)]
    } else {
        path.map(std::env::split_paths)
            .into_iter()
            .flatten()
            .map(|dir| cwd.join(dir).join(program))
            .collect()
    };
    for candidate in candidates {
        let candidate = lexical_absolute(&candidate);
        if std::fs::metadata(&candidate)
            .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        {
            return candidate
                .to_str()
                .map(str::to_owned)
                .ok_or("program path is not UTF-8");
        }
    }
    Err("program is not an executable regular file")
}

#[cfg(test)]
mod tests {
    use super::*;
    use combined::testing::ShortTempDir;
    use std::fs;
    use std::os::unix::fs::symlink;

    fn inputs(dir: &Path) -> Inputs {
        let root = dir.canonicalize().unwrap();
        for name in ["home", "xdg", "project"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        Inputs {
            home: Some(root.join("home")),
            xdg_config_home: Some(root.join("xdg").into_os_string()),
            path: None,
            cwd: root.join("project"),
        }
    }

    fn write(path: &Path, value: Value) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, value.to_string()).unwrap();
    }

    fn remote(marker: &str) -> Value {
        json!({"type":"remote", "url":format!("https://example.test/{marker}"), "headers":{"Authorization":"Bearer {env:API_KEY}"}})
    }

    #[test]
    fn comparison_bytes_omit_only_label_and_keep_the_canonical_defaults_and_order() {
        let a = McpServer::parse(r#"{"label":"a","transport":"http","url":"https://example.test/mcp","bearer_env":"API_KEY"}"#).unwrap();
        let b = McpServer::parse(r#"{"label":"b","transport":"http","url":"https://example.test/mcp","bearer_env":"API_KEY"}"#).unwrap();
        assert_eq!(
            comparison_json(&a),
            r#"{"bearer_env":"API_KEY","timeout_ms":8000,"transport":"http","ttl_ms":10000,"url":"https://example.test/mcp"}"#
        );
        assert_eq!(comparison_json(&a), comparison_json(&b));
        assert_ne!(a.definition_hash, b.definition_hash);
        let stdio = McpServer::parse(r#"{"label":"a","transport":"stdio","program":"/bin/standin","cwd":"/workspace","args":["b","a"],"env":{"Z":"last","A":"first"}}"#).unwrap();
        assert_eq!(
            comparison_json(&stdio),
            r#"{"args":["b","a"],"cwd":"/workspace","env":{"A":"first","Z":"last"},"program":"/bin/standin","timeout_ms":8000,"transport":"stdio","ttl_ms":10000}"#
        );
    }

    #[test]
    fn jsonc_permits_only_comments_and_trailing_commas_while_json_stays_strict() {
        let dir = ShortTempDir::new();
        let inputs = inputs(dir.path());
        let mut scan = Scan {
            inputs: &inputs,
            project: inputs.cwd.clone(),
            selected: BTreeMap::new(),
            files: BTreeMap::new(),
            diagnostics: Vec::new(),
        };
        let path = inputs.cwd.join("opencode.jsonc");
        for (text, accepted) in [
            ("{/* comment */ \"mcp\":{},}", true),
            ("{\"mcp\":{},// comment\n}", true),
            ("{mcp:{}}", false),
            ("{'mcp':{}}", false),
            ("{\"n\":0xFF}", false),
            ("{\"n\":+1}", false),
            ("{\"n\":.5}", false),
            ("{\"n\":5.}", false),
            ("{\"n\":Infinity}", false),
            ("{\"n\":NaN}", false),
            (r#"{"n":"\x41"}"#, false),
            ("{\"a\":1 \"b\":2}", false),
            ("{\"a\":1} {\"b\":2}", false),
            ("[]", false),
        ] {
            fs::write(&path, text).unwrap();
            assert!(
                scan.read_file(&path).is_some() == accepted,
                "unexpected JSONC validity"
            );
        }
        let strict = inputs.cwd.join("opencode.json");
        for text in ["{/*comment*/}", "{\"a\":1,}"] {
            fs::write(&strict, text).unwrap();
            assert!(scan.read_file(&strict).is_none());
        }
        fs::write(&strict, [0xff]).unwrap();
        assert!(scan.read_file(&strict).is_none());
        fs::write(&strict, "x".repeat(SETTINGS_MAX_BYTES + 1)).unwrap();
        assert!(scan.read_file(&strict).is_none());
        // Repeated selection of one file uses its first bounded snapshot.
        fs::write(&path, "{}").unwrap();
        assert!(scan.file(&path).is_some());
        fs::write(&path, "{\"different\":true}").unwrap();
        assert!(scan
            .file(&path)
            .unwrap()
            .as_object()
            .unwrap()
            .fields
            .is_empty());
    }

    #[test]
    fn named_executables_keep_file_and_directory_symlinks_after_lexical_normalization() {
        let dir = ShortTempDir::new();
        let root = dir.path().canonicalize().unwrap();
        fs::create_dir(root.join("real")).unwrap();
        for name in ["one", "two"] {
            let path = root.join("real").join(name);
            fs::write(&path, b"contents must not be read").unwrap();
            fs::set_permissions(path, fs::Permissions::from_mode(0o111)).unwrap();
        }
        symlink("real", root.join("directory-link")).unwrap();
        symlink("real/one", root.join("file-link")).unwrap();
        let named = root.join("file-link").to_str().unwrap().to_owned();
        for program in [
            format!("{}/./missing/../file-link", root.display()),
            "./missing/../file-link".into(),
        ] {
            assert_eq!(resolve_program(&program, &root, None).unwrap(), named);
        }
        let path = OsString::from("missing:./directory-link/./x/..:real");
        let found = resolve_program("one", &root, Some(&path)).unwrap();
        assert_eq!(found, root.join("directory-link/one").to_str().unwrap());
        assert_eq!(
            resolve_program("file-link", &root, Some(std::ffi::OsStr::new(""))).unwrap(),
            named
        );
        let server = |program| {
            McpServer::parse(
                &json!({"label":"a","transport":"stdio","program":program,"cwd":root}).to_string(),
            )
            .unwrap()
        };
        let first = server(resolve_program(&named, &root, None).unwrap());
        fs::remove_file(root.join("file-link")).unwrap();
        symlink("real/two", root.join("file-link")).unwrap();
        let second = server(resolve_program(&named, &root, None).unwrap());
        assert_eq!(first, second);
        assert_eq!(
            lexical_absolute(Path::new("/../../a/./b/../c")),
            Path::new("/a/c")
        );
        fs::set_permissions(root.join("real/two"), fs::Permissions::from_mode(0o600)).unwrap();
        for program in ["file-link", "real", "missing"] {
            assert!(resolve_program(program, &root, Some(std::ffi::OsStr::new(""))).is_err());
        }
        let inputs = inputs(dir.path());
        symlink(&root, inputs.cwd.join("cwd-link")).unwrap();
        write(
            &inputs.cwd.join("opencode.json"),
            json!({"mcp":{"servers":{"a":{
                "type":"local", "command":[root.join("directory-link/one")], "cwd":"cwd-link/real/.."
            }}}}),
        );
        let discovery = discover(None, &inputs).unwrap();
        let McpServer {
            launch: crate::settings::McpLaunch::Stdio { program, cwd, .. },
            ..
        } = discovery.proposals[0].normalized.as_ref().unwrap()
        else {
            panic!()
        };
        assert_eq!(program, root.join("directory-link/one").to_str().unwrap());
        assert_eq!(cwd, root.to_str().unwrap());
    }

    #[test]
    fn opencode_inventory_precedence_whole_replacement_and_invalid_masks_are_finite() {
        let dir = ShortTempDir::new();
        let inputs = inputs(dir.path());
        let paths = [
            PathBuf::from(inputs.xdg_config_home.as_ref().unwrap()).join("opencode/opencode.json"),
            PathBuf::from(inputs.xdg_config_home.as_ref().unwrap()).join("opencode/opencode.jsonc"),
            inputs.cwd.join("opencode.json"),
            inputs.cwd.join("opencode.jsonc"),
            inputs.cwd.join(".opencode/opencode.json"),
            inputs.cwd.join(".opencode/opencode.jsonc"),
        ];
        for (index, path) in paths.iter().enumerate() {
            write(
                path,
                json!({"mcp":{"sample":remote("legacy"),"servers":{"sample":remote(&index.to_string())}}}),
            );
            let discovery = discover(None, &inputs).unwrap();
            let proposal = &discovery.proposals[0];
            assert_eq!(proposal.origins[0].path, *path);
            assert_eq!(proposal.origins[0].key, "mcp.servers[sample]");
            assert!(matches!(proposal.normalized.as_ref().unwrap().launch,
                crate::settings::McpLaunch::Http { ref url, .. } if url.ends_with(&index.to_string())));
        }
        // Replacing with an incomplete object cannot inherit a URL or headers.
        for higher in [
            json!({"type":"remote"}),
            json!({"disabled":true}),
            json!(false),
            json!({"type":"local","command":["missing"]}),
        ] {
            write(&paths[5], json!({"mcp":{"servers":{"sample":higher}}}));
            let discovery = discover(None, &inputs).unwrap();
            assert_eq!(discovery.proposals.len(), 1);
            assert!(discovery.proposals[0].normalized.is_err());
            assert!(discovery.proposals[0].comparison_hash.is_none());
        }
        fs::write(&paths[5], "invalid file").unwrap();
        assert_eq!(
            discover(None, &inputs).unwrap().proposals[0].origins[0].path,
            paths[4]
        );
        // Native and legacy disable forms mask their lower counterpart without fallback.
        write(
            &paths[5],
            json!({"mcp":{"sample":{"type":"remote","enabled":false}}}),
        );
        assert!(
            discover(None, &inputs).unwrap().proposals[0].normalized == Err("server is disabled"),
            "legacy disabled entry did not mask the lower source"
        );
        for path in paths {
            fs::remove_file(path).unwrap();
        }
        write(
            &PathBuf::from(inputs.xdg_config_home.as_ref().unwrap()).join("opencode/config.json"),
            json!({"mcp":{"excluded":remote("excluded")}}),
        );
        write(
            &inputs.cwd.parent().unwrap().join("opencode.json"),
            json!({"mcp":{"excluded":remote("excluded")}}),
        );
        write(
            &inputs.cwd.join("opencode.json"),
            json!({"plugin":["file:must-not-read"],"$ref":"must-not-read","mcp":{"servers":{}}}),
        );
        assert!(discover(None, &inputs).unwrap().proposals.is_empty());
    }

    #[test]
    fn claude_uses_only_the_selected_canonical_project_after_global_and_project_sources() {
        let dir = ShortTempDir::new();
        let mut inputs = inputs(dir.path());
        let definition = |marker| json!({"type":"http","url":format!("https://example.test/{marker}"),"headers":{"authorization":"Bearer ${API_KEY}"}});
        let global = inputs.home.as_ref().unwrap().join(".claude.json");
        write(
            &global,
            json!({"mcpServers":{"sample":definition("global")},
            "projects":{inputs.cwd.to_str().unwrap():{"mcpServers":{"sample":definition("selected")}},
                "/not-selected":{"mcpServers":{"excluded":definition("excluded")}}},
            "approvedMcpServers":["sample"]}),
        );
        write(
            &inputs.cwd.join(".mcp.json"),
            json!({"mcpServers":{"sample":definition("project")}}),
        );
        let selected = discover(None, &inputs).unwrap();
        assert_eq!(selected.proposals.len(), 1);
        assert_eq!(selected.proposals[0].origins[0].path, global);
        assert!(
            matches!(selected.proposals[0].normalized.as_ref().unwrap().launch,
            crate::settings::McpLaunch::Http { ref url, .. } if url.ends_with("selected"))
        );
        let link = dir.path().join("project-link");
        symlink(&inputs.cwd, &link).unwrap();
        assert_eq!(
            discover(Some(&link), &inputs).unwrap().proposals[0].comparison_hash,
            selected.proposals[0].comparison_hash
        );
        write(
            &global,
            json!({"mcpServers":{"sample":definition("global")}}),
        );
        assert_eq!(
            discover(None, &inputs).unwrap().proposals[0].origins[0].path,
            inputs.cwd.join(".mcp.json")
        );
        inputs.xdg_config_home = Some("relative-XDG-SECRET".into());
        let fallback = inputs
            .home
            .as_ref()
            .unwrap()
            .join(".config/opencode/opencode.json");
        write(
            &fallback,
            json!({"mcp":{"servers":{"fallback":remote("fallback")}}}),
        );
        let fallback_result = discover(None, &inputs).unwrap();
        assert!(fallback_result
            .proposals
            .iter()
            .any(|p| p.name == "fallback"));
        assert!(fallback_result
            .diagnostics
            .iter()
            .any(|d| d.contains("HOME fallback")));
        assert!(!fallback_result
            .diagnostics
            .iter()
            .any(|d| d.contains("XDG-SECRET")));
        inputs.home = None;
        assert!(!discover(None, &inputs)
            .unwrap()
            .proposals
            .iter()
            .any(|p| p.name == "fallback"));
        assert!(discover(Some(Path::new("missing")), &inputs).is_err());
    }
}

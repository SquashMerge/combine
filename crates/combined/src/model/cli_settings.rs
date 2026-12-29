//! settings.json's CLI and MCP definitions and approvals: the strict parse, the checks, the canonical
//! JSON and the definition hash, and how a loader's args fill a template (SPEC.md, Data layout
//! and CLI allowlist). Pure: no I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

/// The one settings.json version.
pub const SETTINGS_VERSION: u64 = 1;
/// The most bytes settings.json may hold.
pub const SETTINGS_MAX_BYTES: usize = 1_048_576;
/// The most entries `cli` holds.
pub const CLI_ENTRIES_MAX: usize = 64;
/// The most words an entry's `args` holds.
pub const CLI_ARGS_WORDS_MAX: usize = 64;
/// The most slots an entry declares.
pub const CLI_SLOTS_MAX: usize = 32;
/// The most environment variables an entry sets.
pub const CLI_ENV_MAX: usize = 32;
/// The most bytes of an argument word, a slot value or an environment value.
pub const CLI_WORD_MAX_BYTES: usize = 4_096;
/// The most bytes of an environment variable's name.
pub const CLI_ENV_NAME_MAX_BYTES: usize = 256;
/// The most bytes of a slot pattern.
pub const CLI_PATTERN_MAX_BYTES: usize = 1_024;
/// The most values a `one_of` slot lists.
pub const CLI_ONE_OF_MAX: usize = 64;
/// The longest an entry's command may run, in milliseconds.
pub const CLI_TIMEOUT_MAX_MS: u64 = 30_000;
/// How long an entry's command may run when the entry sets no `timeout_ms`.
pub const CLI_TIMEOUT_DEFAULT_MS: u64 = 8_000;
/// The longest a call of an MCP server may take, and its default, in milliseconds.
pub const MCP_TIMEOUT_MAX_MS: u64 = 8_000;
/// How long a fetch stays fresh when the entry sets no `ttl_ms`.
pub const CLI_TTL_DEFAULT_MS: u64 = 10_000;
/// The longest `ttl_ms` an entry may set.
pub const CLI_TTL_MAX_MS: u64 = 3_600_000;
/// The most stored MCP server definitions.
pub const MCP_SERVERS_MAX: usize = 16;
/// The most tool names in one MCP approval.
pub const MCP_TOOLS_MAX: usize = 64;
/// The most bytes of the args JSON text a loader passes to a source.
pub const CLI_ARGS_MAX_BYTES: usize = 16_384;

const LABEL_MAX_BYTES: usize = 64;
const SLOT_NAME_MAX_BYTES: usize = 32;

/// What a command prints, and so how its stdout is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OutputFormat {
    Text,
    Json,
}

impl OutputFormat {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            OutputFormat::Text => "text",
            OutputFormat::Json => "json",
        }
    }
}

/// How an entry's command is used: run to completion for a value, or kept running while a panel
/// watches its lines.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SourceMode {
    Run,
    Stream,
}

impl SourceMode {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            SourceMode::Run => "run",
            SourceMode::Stream => "stream",
        }
    }
}

/// One word of an entry's argument template.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ArgWord {
    Literal(String),
    /// A word that is exactly `{name}`: the loader's value for the slot `name`.
    Slot(String),
}

/// A string slot's pattern, with the anchored form compiled when settings load.
#[derive(Debug, Clone)]
pub struct SlotPattern {
    text: String,
    regex: Regex,
}

impl SlotPattern {
    /// The pattern as written.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// Whether the pattern matches all of `value`.
    pub fn matches_whole(&self, value: &str) -> bool {
        self.regex.is_match(value)
    }
}

impl PartialEq for SlotPattern {
    fn eq(&self, other: &SlotPattern) -> bool {
        self.text == other.text
    }
}

impl Eq for SlotPattern {}

/// What a slot accepts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Slot {
    String(SlotPattern),
    OneOf(Vec<String>),
    Integer { min: i64, max: i64 },
}

/// Whether the host has approved an entry's current definition.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryState {
    Approved,
    Pending,
    Changed,
}

impl EntryState {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            EntryState::Approved => "approved",
            EntryState::Pending => "pending",
            EntryState::Changed => "changed",
        }
    }
}

/// A not-found exit: the entry's exit status that doesn't back off while the `check` entry has no
/// failure on record (SPEC "Refresh and cache").
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotFoundExit {
    pub status: u8,
    pub check: String,
}

/// One allowlisted command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CliEntry {
    pub label: String,
    pub program: String,
    pub args: Vec<ArgWord>,
    pub slots: BTreeMap<String, Slot>,
    pub env: BTreeMap<String, String>,
    pub timeout_ms: Option<u64>,
    pub ttl_ms: Option<u64>,
    pub output: Option<OutputFormat>,
    pub mode: Option<SourceMode>,
    pub not_found: Option<NotFoundExit>,
    /// The lowercase hex SHA-256 of [`CliEntry::canonical_json`].
    pub definition_hash: String,
}

#[derive(Serialize)]
#[serde(untagged)]
enum CanonicalSlot<'a> {
    Integer {
        max: i64,
        min: i64,
        #[serde(rename = "type")]
        kind: &'static str,
    },
    String {
        pattern: &'a str,
        #[serde(rename = "type")]
        kind: &'static str,
    },
    OneOf {
        #[serde(rename = "type")]
        kind: &'static str,
        values: &'a [String],
    },
}

#[derive(Serialize)]
struct CanonicalNotFound<'a> {
    check: &'a str,
    status: u8,
}

#[derive(Serialize)]
struct Canonical<'a> {
    args: Vec<&'a str>,
    env: &'a BTreeMap<String, String>,
    label: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    mode: Option<SourceMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    not_found: Option<CanonicalNotFound<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    output: Option<OutputFormat>,
    program: &'a str,
    slots: BTreeMap<&'a str, CanonicalSlot<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    timeout_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl_ms: Option<u64>,
}

impl CliEntry {
    /// The timeout the entry runs under.
    pub fn timeout_ms_or_default(&self) -> u64 {
        self.timeout_ms.unwrap_or(CLI_TIMEOUT_DEFAULT_MS)
    }

    /// How long a fetch stays fresh.
    pub fn ttl_ms_or_default(&self) -> u64 {
        self.ttl_ms.unwrap_or(CLI_TTL_DEFAULT_MS)
    }

    /// Whether the command runs for a value or streams lines.
    pub fn mode_or_default(&self) -> SourceMode {
        self.mode.unwrap_or(SourceMode::Run)
    }

    /// How stdout is read.
    pub fn output_or_default(&self) -> OutputFormat {
        self.output.unwrap_or(OutputFormat::Text)
    }

    /// The definition as compact JSON with fixed key order: `args`, `env`, `label`, `mode`,
    /// `not_found`, `output`, `program`, `slots`, `timeout_ms`, `ttl_ms`. `args`, `env` and `slots`
    /// are always written; `mode`, `not_found`, `output`, `timeout_ms` and `ttl_ms` only when the
    /// file sets them. The hash is taken over these bytes.
    pub fn canonical_json(&self) -> String {
        let words = self
            .args
            .iter()
            .map(|word| match word {
                ArgWord::Literal(text) => text.clone(),
                ArgWord::Slot(name) => format!("{{{name}}}"),
            })
            .collect::<Vec<_>>();
        let slots = self
            .slots
            .iter()
            .map(|(name, slot)| {
                let canonical = match slot {
                    Slot::String(pattern) => CanonicalSlot::String {
                        pattern: pattern.text(),
                        kind: "string",
                    },
                    Slot::OneOf(values) => CanonicalSlot::OneOf {
                        kind: "one_of",
                        values,
                    },
                    Slot::Integer { min, max } => CanonicalSlot::Integer {
                        max: *max,
                        min: *min,
                        kind: "integer",
                    },
                };
                (name.as_str(), canonical)
            })
            .collect();
        let canonical = Canonical {
            args: words.iter().map(String::as_str).collect(),
            env: &self.env,
            label: &self.label,
            mode: self.mode,
            not_found: self.not_found.as_ref().map(|nf| CanonicalNotFound {
                check: &nf.check,
                status: nf.status,
            }),
            output: self.output,
            program: &self.program,
            slots,
            timeout_ms: self.timeout_ms,
            ttl_ms: self.ttl_ms,
        };
        serde_json::to_string(&canonical).unwrap_or_default()
    }

    /// Fills the template from a loader's args JSON text. The error is the daemon's message,
    /// starting with the label; it never quotes the loader's text.
    pub fn resolve(&self, args: Option<&str>) -> Result<Vec<String>, String> {
        let refuse = |detail: String| format!("{}: {detail}", self.label);
        let text = args.unwrap_or("{}");
        if text.len() > CLI_ARGS_MAX_BYTES {
            return Err(refuse(format!(
                "args is {} bytes of JSON text; the limit is {CLI_ARGS_MAX_BYTES}",
                text.len()
            )));
        }
        let names = self
            .slots
            .keys()
            .map(String::as_str)
            .collect::<Vec<_>>()
            .join(", ");
        let object = match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(object)) => object,
            _ => {
                return Err(refuse(if self.slots.is_empty() {
                    "takes no args".to_owned()
                } else {
                    format!("args must be an object of its slots ({names})")
                }))
            }
        };
        if self.slots.is_empty() {
            return if object.is_empty() {
                Ok(self.template_words(&BTreeMap::new()))
            } else {
                Err(refuse("takes no args".to_owned()))
            };
        }
        let mut keys = object.keys().collect::<Vec<_>>();
        keys.sort();
        if keys.iter().any(|key| !self.slots.contains_key(*key)) {
            return Err(refuse(format!(
                "args has a key that isn't one of its slots ({names})"
            )));
        }
        let mut values = BTreeMap::new();
        for (name, slot) in &self.slots {
            let Some(value) = object.get(name) else {
                return Err(refuse(format!("args.{name} is missing")));
            };
            let filled = match slot {
                Slot::String(pattern) => value
                    .as_str()
                    .filter(|s| s.len() <= CLI_WORD_MAX_BYTES && !s.contains('\0'))
                    .filter(|s| pattern.matches_whole(s))
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        refuse(format!(
                            "args.{name} must be a string that matches the slot's pattern"
                        ))
                    })?,
                Slot::OneOf(allowed) => value
                    .as_str()
                    .filter(|s| allowed.iter().any(|a| a == s))
                    .map(str::to_owned)
                    .ok_or_else(|| {
                        refuse(format!("args.{name} must be one of the slot's values"))
                    })?,
                Slot::Integer { min, max } => value
                    .as_i64()
                    .filter(|n| n >= min && n <= max)
                    .map(|n| n.to_string())
                    .ok_or_else(|| {
                        refuse(format!(
                            "args.{name} must be an integer from {min} to {max}"
                        ))
                    })?,
            };
            values.insert(name.as_str(), filled);
        }
        Ok(self.template_words(&values))
    }

    fn template_words(&self, values: &BTreeMap<&str, String>) -> Vec<String> {
        self.args
            .iter()
            .map(|word| match word {
                ArgWord::Literal(text) => text.clone(),
                ArgWord::Slot(name) => values.get(name.as_str()).cloned().unwrap_or_default(),
            })
            .collect()
    }
}

/// The entries and approvals in settings.json.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct HostSettings {
    entries: Vec<CliEntry>,
    approvals: BTreeMap<String, String>,
    mcp: McpSettings,
}

impl HostSettings {
    /// Stored MCP definitions and approvals, independent of the CLI allowlist.
    pub fn mcp(&self) -> &McpSettings {
        &self.mcp
    }

    /// No entries and no approvals.
    pub fn empty() -> HostSettings {
        HostSettings::default()
    }

    /// The entries, in file order.
    pub fn entries(&self) -> &[CliEntry] {
        &self.entries
    }

    /// The entry with `label`.
    pub fn entry(&self, label: &str) -> Option<&CliEntry> {
        self.entries.iter().find(|entry| entry.label == label)
    }

    /// The approvals as written: label to definition hash.
    pub fn approvals(&self) -> &BTreeMap<String, String> {
        &self.approvals
    }

    /// Approved when the approval equals the entry's hash, changed when it differs, else pending.
    pub fn state(&self, entry: &CliEntry) -> EntryState {
        match self.approvals.get(&entry.label) {
            Some(hash) if *hash == entry.definition_hash => EntryState::Approved,
            Some(_) => EntryState::Changed,
            None => EntryState::Pending,
        }
    }

    /// The approvals whose label names no entry, in byte order.
    pub fn orphans(&self) -> Vec<&str> {
        self.approvals
            .keys()
            .map(String::as_str)
            .filter(|label| self.entry(label).is_none())
            .collect()
    }
}

/// Why settings.json was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsErrorKind {
    TooLarge,
    Unreadable,
    Json,
    Version,
    Schema,
    Entry,
    Approvals,
}

impl SettingsErrorKind {
    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            SettingsErrorKind::TooLarge => "too_large",
            SettingsErrorKind::Unreadable => "unreadable",
            SettingsErrorKind::Json => "json",
            SettingsErrorKind::Version => "version",
            SettingsErrorKind::Schema => "schema",
            SettingsErrorKind::Entry => "entry",
            SettingsErrorKind::Approvals => "approvals",
        }
    }
}

/// A refusal. `detail` holds indices, positions, numbers and checked names, never file text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsError {
    pub kind: SettingsErrorKind,
    pub detail: String,
}

impl fmt::Display for SettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.kind.as_str(), self.detail)
    }
}

impl std::error::Error for SettingsError {}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSettings {
    #[allow(dead_code)]
    version: u64,
    #[serde(default)]
    cli: Vec<RawEntry>,
    #[serde(default)]
    approvals: BTreeMap<String, String>,
    #[serde(default)]
    mcp: McpObject<RawMcpSettings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawEntry {
    label: String,
    program: String,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    slots: BTreeMap<String, RawSlot>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    timeout_ms: Option<u64>,
    ttl_ms: Option<u64>,
    output: Option<OutputFormat>,
    mode: Option<SourceMode>,
    not_found: Option<McpObject<RawNotFound>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawNotFound {
    status: u64,
    check: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawSlot {
    #[serde(rename = "type")]
    kind: String,
    pattern: Option<String>,
    values: Option<Vec<String>>,
    min: Option<i64>,
    max: Option<i64>,
}

fn refuse(kind: SettingsErrorKind, detail: impl Into<String>) -> SettingsError {
    SettingsError {
        kind,
        detail: detail.into(),
    }
}

/// Parses settings.json. The first failure wins.
pub fn parse_host_settings(text: &str) -> Result<HostSettings, SettingsError> {
    if text.len() > SETTINGS_MAX_BYTES {
        return Err(refuse(
            SettingsErrorKind::TooLarge,
            format!(
                "settings.json is {} bytes; the limit is {SETTINGS_MAX_BYTES}",
                text.len()
            ),
        ));
    }
    let value: Value = serde_json::from_str(text).map_err(|error| {
        refuse(
            SettingsErrorKind::Json,
            format!(
                "settings.json isn't valid JSON (line {}, column {})",
                error.line(),
                error.column()
            ),
        )
    })?;
    let version_ok = value
        .as_object()
        .and_then(|object| object.get("version"))
        .and_then(Value::as_u64)
        == Some(SETTINGS_VERSION);
    if !version_ok {
        return Err(refuse(
            SettingsErrorKind::Version,
            format!("settings.json must be an object whose version is {SETTINGS_VERSION}"),
        ));
    }
    let raw: RawSettings = serde_json::from_str(text).map_err(|error| {
        refuse(
            SettingsErrorKind::Schema,
            format!(
                "settings.json doesn't follow the schema at line {}, column {}: a field is unknown, missing or of the wrong type",
                error.line(),
                error.column()
            ),
        )
    })?;
    if raw.cli.len() > CLI_ENTRIES_MAX {
        return Err(refuse(
            SettingsErrorKind::Entry,
            format!(
                "cli holds {} entries; the limit is {CLI_ENTRIES_MAX}",
                raw.cli.len()
            ),
        ));
    }
    let mut entries: Vec<CliEntry> = Vec::with_capacity(raw.cli.len());
    for (i, raw_entry) in raw.cli.into_iter().enumerate() {
        let entry = check_entry(i, raw_entry, &entries)
            .map_err(|detail| refuse(SettingsErrorKind::Entry, detail))?;
        entries.push(entry);
    }
    check_not_found_checks(&entries).map_err(|detail| refuse(SettingsErrorKind::Entry, detail))?;
    let servers = check_mcp_servers(raw.mcp.0.servers)?;
    if raw.approvals.values().any(|hash| !is_hash(hash)) {
        return Err(refuse(
            SettingsErrorKind::Approvals,
            "an approval in approvals isn't 64 lowercase hex digits",
        ));
    }
    Ok(HostSettings {
        entries,
        approvals: raw.approvals,
        mcp: check_mcp_approvals(servers, raw.mcp.0.approvals)?,
    })
}

fn check_not_found_checks(entries: &[CliEntry]) -> Result<(), String> {
    for (i, entry) in entries.iter().enumerate() {
        let Some(nf) = &entry.not_found else {
            continue;
        };
        let names_a_plain_run_entry = entries.iter().any(|other| {
            other.label == nf.check
                && other.label != entry.label
                && other.slots.is_empty()
                && other.mode_or_default() == SourceMode::Run
                && other.not_found.is_none()
        });
        if !names_a_plain_run_entry {
            return Err(format!(
                "cli[{i}].not_found.check must name another run entry with no slots and no not_found"
            ));
        }
    }
    Ok(())
}

fn is_hash(text: &str) -> bool {
    text.len() == 64
        && text
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn valid_label(label: &str) -> bool {
    let bytes = label.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= LABEL_MAX_BYTES
        && (bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit())
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
}

fn valid_slot_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= SLOT_NAME_MAX_BYTES
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
}

fn word_ok(word: &str) -> bool {
    word.len() <= CLI_WORD_MAX_BYTES && !word.contains('\0')
}

/// Whether `word` holds `{` + a valid slot name + `}` anywhere.
fn holds_slot_reference(word: &str) -> bool {
    word.match_indices('{').any(|(open, _)| {
        let rest = &word[open + 1..];
        rest.find('}')
            .is_some_and(|close| valid_slot_name(&rest[..close]))
    })
}

fn check_slot(i: usize, name: &str, raw: RawSlot) -> Result<Slot, String> {
    if !valid_slot_name(name) {
        return Err(format!(
            "cli[{i}].slots has a name that isn't 1 to 32 bytes of a-z, 0-9 and _, starting with a letter"
        ));
    }
    match raw.kind.as_str() {
        "string" => {
            let pattern = match (raw.pattern, raw.values, raw.min, raw.max) {
                (Some(p), None, None, None)
                    if !p.is_empty() && p.len() <= CLI_PATTERN_MAX_BYTES =>
                {
                    p
                }
                _ => {
                    return Err(format!(
                        "cli[{i}].slots.{name}: a string slot takes a pattern of 1 to 1024 bytes and nothing else"
                    ))
                }
            };
            let accepted = Regex::new(&pattern).is_ok();
            let anchored = Regex::new(&format!("^(?:{pattern})$"));
            match (accepted, anchored) {
                (true, Ok(regex)) => Ok(Slot::String(SlotPattern {
                    text: pattern,
                    regex,
                })),
                _ => Err(format!(
                    "cli[{i}].slots.{name}.pattern isn't a regular expression the daemon's regex engine accepts"
                )),
            }
        }
        "one_of" => {
            let bad = || {
                format!(
                    "cli[{i}].slots.{name}: a one_of slot takes 1 to 64 distinct values of at most 4096 bytes with no NUL, and nothing else"
                )
            };
            match (raw.pattern, raw.values, raw.min, raw.max) {
                (None, Some(values), None, None)
                    if (1..=CLI_ONE_OF_MAX).contains(&values.len())
                        && values.iter().all(|v| word_ok(v))
                        && values.iter().collect::<BTreeSet<_>>().len() == values.len() =>
                {
                    Ok(Slot::OneOf(values))
                }
                _ => Err(bad()),
            }
        }
        "integer" => match (raw.pattern, raw.values, raw.min, raw.max) {
            (None, None, Some(min), Some(max)) if min <= max => Ok(Slot::Integer { min, max }),
            _ => Err(format!(
                "cli[{i}].slots.{name}: an integer slot takes min and max, with min at most max, and nothing else"
            )),
        },
        _ => Err(format!(
            "cli[{i}].slots.{name}.type must be string, one_of or integer"
        )),
    }
}

fn check_entry(i: usize, raw: RawEntry, before: &[CliEntry]) -> Result<CliEntry, String> {
    if !valid_label(&raw.label) {
        return Err(format!(
            "cli[{i}].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"
        ));
    }
    if let Some(j) = before.iter().position(|entry| entry.label == raw.label) {
        return Err(format!("cli[{i}].label repeats the label of cli[{j}]"));
    }
    if !raw.program.starts_with('/') || !word_ok(&raw.program) {
        return Err(format!(
            "cli[{i}].program must be an absolute path of at most 4096 bytes with no NUL"
        ));
    }
    if raw.slots.len() > CLI_SLOTS_MAX {
        return Err(format!(
            "cli[{i}].slots holds {} slots; the limit is {CLI_SLOTS_MAX}",
            raw.slots.len()
        ));
    }
    let mut slots = BTreeMap::new();
    for (name, slot) in raw.slots {
        let checked = check_slot(i, &name, slot)?;
        slots.insert(name, checked);
    }
    if raw.args.len() > CLI_ARGS_WORDS_MAX {
        return Err(format!(
            "cli[{i}].args holds {} words; the limit is {CLI_ARGS_WORDS_MAX}",
            raw.args.len()
        ));
    }
    let mut args = Vec::with_capacity(raw.args.len());
    let mut used = BTreeSet::new();
    for (k, word) in raw.args.into_iter().enumerate() {
        if !word_ok(&word) {
            return Err(format!(
                "cli[{i}].args[{k}] must be at most 4096 bytes with no NUL"
            ));
        }
        let whole = word
            .strip_prefix('{')
            .and_then(|rest| rest.strip_suffix('}'))
            .filter(|name| valid_slot_name(name));
        if let Some(name) = whole {
            if !slots.contains_key(name) {
                return Err(format!(
                    "cli[{i}].args[{k}] names the slot {name}, which slots doesn't declare"
                ));
            }
            used.insert(name.to_owned());
            args.push(ArgWord::Slot(name.to_owned()));
        } else if holds_slot_reference(&word) {
            return Err(format!(
                "cli[{i}].args[{k}] puts a slot inside a longer word; a slot must be a whole argument"
            ));
        } else {
            args.push(ArgWord::Literal(word));
        }
    }
    if let Some(name) = slots.keys().find(|name| !used.contains(*name)) {
        return Err(format!(
            "cli[{i}].slots.{name} is declared but args never uses it"
        ));
    }
    if raw.env.len() > CLI_ENV_MAX {
        return Err(format!(
            "cli[{i}].env holds {} variables; the limit is {CLI_ENV_MAX}",
            raw.env.len()
        ));
    }
    if raw.env.keys().any(|name| {
        name.is_empty()
            || name.len() > CLI_ENV_NAME_MAX_BYTES
            || name.contains('=')
            || name.contains('\0')
    }) {
        return Err(format!(
            "cli[{i}].env has a name that is empty, over 256 bytes, or holds = or NUL"
        ));
    }
    if raw.env.values().any(|value| !word_ok(value)) {
        return Err(format!(
            "cli[{i}].env has a value over 4096 bytes or with NUL"
        ));
    }
    if raw
        .timeout_ms
        .is_some_and(|ms| !(1..=CLI_TIMEOUT_MAX_MS).contains(&ms))
    {
        return Err(format!("cli[{i}].timeout_ms must be from 1 to 30000"));
    }
    if raw.ttl_ms.is_some_and(|ms| ms > CLI_TTL_MAX_MS) {
        return Err(format!("cli[{i}].ttl_ms must be from 0 to 3600000"));
    }
    if raw.mode == Some(SourceMode::Stream)
        && (raw.output.is_some() || raw.timeout_ms.is_some() || raw.ttl_ms.is_some())
    {
        return Err(format!(
            "cli[{i}]: a stream entry takes no output, timeout_ms or ttl_ms"
        ));
    }
    if raw.mode == Some(SourceMode::Stream) && raw.not_found.is_some() {
        return Err(format!("cli[{i}]: a stream entry takes no not_found"));
    }
    let not_found = match raw.not_found {
        Some(McpObject(nf)) => {
            let status = u8::try_from(nf.status)
                .ok()
                .filter(|status| *status != 0)
                .ok_or_else(|| format!("cli[{i}].not_found.status must be from 1 to 255"))?;
            Some(NotFoundExit {
                status,
                check: nf.check,
            })
        }
        None => None,
    };
    let mut entry = CliEntry {
        label: raw.label,
        program: raw.program,
        args,
        slots,
        env: raw.env,
        timeout_ms: raw.timeout_ms,
        ttl_ms: raw.ttl_ms,
        output: raw.output,
        mode: raw.mode,
        not_found,
        definition_hash: String::new(),
    };
    entry.definition_hash = hex_sha256(entry.canonical_json().as_bytes());
    Ok(entry)
}

fn hex_sha256(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(bytes) {
        hex.push(char::from(DIGITS[usize::from(byte >> 4)]));
        hex.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    hex
}

/// The stored transport, not a running connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum McpTransport {
    Stdio,
    Http,
}

impl McpTransport {
    /// The stable lower-case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stdio => "stdio",
            Self::Http => "http",
        }
    }
}

/// Literal launch data. HTTP stores only the bearer variable's name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpLaunch {
    Stdio {
        program: String,
        args: Vec<String>,
        env: BTreeMap<String, String>,
        cwd: String,
    },
    Http {
        url: String,
        bearer_env: Option<String>,
    },
}

/// A validated, label-bound MCP definition with explicit defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub label: String,
    pub launch: McpLaunch,
    pub timeout_ms: u64,
    pub ttl_ms: u64,
    pub definition_hash: String,
}

impl McpServer {
    /// The definition's transport.
    pub fn transport(&self) -> McpTransport {
        match &self.launch {
            McpLaunch::Stdio { .. } => McpTransport::Stdio,
            McpLaunch::Http { .. } => McpTransport::Http,
        }
    }

    /// Compact UTF-8 launch JSON, in ASCII key order, including defaults but no approval data.
    pub fn canonical_json(&self) -> String {
        #[derive(Serialize)]
        struct Stdio<'a> {
            args: &'a [String],
            cwd: &'a str,
            env: &'a BTreeMap<String, String>,
            label: &'a str,
            program: &'a str,
            timeout_ms: u64,
            transport: &'static str,
            ttl_ms: u64,
        }
        #[derive(Serialize)]
        struct Http<'a> {
            #[serde(skip_serializing_if = "Option::is_none")]
            bearer_env: Option<&'a str>,
            label: &'a str,
            timeout_ms: u64,
            transport: &'static str,
            ttl_ms: u64,
            url: &'a str,
        }
        match &self.launch {
            McpLaunch::Stdio {
                program,
                args,
                env,
                cwd,
            } => serde_json::to_string(&Stdio {
                args,
                cwd,
                env,
                label: &self.label,
                program,
                timeout_ms: self.timeout_ms,
                transport: "stdio",
                ttl_ms: self.ttl_ms,
            }),
            McpLaunch::Http { url, bearer_env } => serde_json::to_string(&Http {
                bearer_env: bearer_env.as_deref(),
                label: &self.label,
                timeout_ms: self.timeout_ms,
                transport: "http",
                ttl_ms: self.ttl_ms,
                url,
            }),
        }
        .unwrap_or_default()
    }
}

/// An approval's tools are normalized, even when its hash is stale or its label is orphaned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpApproval {
    pub hash: String,
    pub tools: Vec<String>,
}

/// Stored definitions in file order, with independently validated approvals.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct McpSettings {
    servers: Vec<McpServer>,
    approvals: BTreeMap<String, McpApproval>,
}

impl McpSettings {
    /// The stored definitions, in file order.
    pub fn servers(&self) -> &[McpServer] {
        &self.servers
    }

    /// The definition at a storage label.
    pub fn server(&self, label: &str) -> Option<&McpServer> {
        self.servers.iter().find(|server| server.label == label)
    }

    /// All approvals, including stale and orphaned ones.
    pub fn approvals(&self) -> &BTreeMap<String, McpApproval> {
        &self.approvals
    }

    /// Only the label-bound definition hash can approve a server.
    pub fn state(&self, server: &McpServer) -> EntryState {
        match self.approvals.get(&server.label) {
            Some(approval) if approval.hash == server.definition_hash => EntryState::Approved,
            Some(_) => EntryState::Changed,
            None => EntryState::Pending,
        }
    }

    /// Sorted tools, effective only while the definition hash matches.
    pub fn effective_tools(&self, server: &McpServer) -> &[String] {
        match self.approvals.get(&server.label) {
            Some(approval) if approval.hash == server.definition_hash => &approval.tools,
            _ => &[],
        }
    }

    /// Approval labels with no stored definition, in byte order.
    pub fn orphans(&self) -> Vec<&str> {
        self.approvals
            .keys()
            .map(String::as_str)
            .filter(|label| self.server(label).is_none())
            .collect()
    }
}

// Serde structs also accept positional arrays; these settings members require JSON objects.
#[derive(Default)]
struct McpObject<T>(T);

impl<'de, T: Deserialize<'de>> Deserialize<'de> for McpObject<T> {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct ObjectVisitor<T>(std::marker::PhantomData<T>);
        impl<'de, T: Deserialize<'de>> serde::de::Visitor<'de> for ObjectVisitor<T> {
            type Value = McpObject<T>;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an object")
            }

            fn visit_map<A: serde::de::MapAccess<'de>>(
                self,
                map: A,
            ) -> Result<Self::Value, A::Error> {
                T::deserialize(serde::de::value::MapAccessDeserializer::new(map)).map(McpObject)
            }
        }
        deserializer.deserialize_map(ObjectVisitor(std::marker::PhantomData))
    }
}

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMcpSettings {
    #[serde(default)]
    servers: Vec<RawMcpServer>,
    #[serde(default)]
    approvals: BTreeMap<String, McpObject<RawMcpApproval>>,
}

#[derive(Deserialize)]
#[serde(tag = "transport", rename_all = "lowercase", deny_unknown_fields)]
enum RawMcpServer {
    Stdio {
        label: String,
        program: String,
        cwd: String,
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeMap<String, String>,
        #[serde(default = "mcp_timeout_default")]
        timeout_ms: u64,
        #[serde(default = "mcp_ttl_default")]
        ttl_ms: u64,
    },
    Http {
        label: String,
        url: String,
        #[serde(default, deserialize_with = "present_bearer")]
        bearer_env: Option<String>,
        #[serde(default = "mcp_timeout_default")]
        timeout_ms: u64,
        #[serde(default = "mcp_ttl_default")]
        ttl_ms: u64,
    },
}

fn mcp_timeout_default() -> u64 {
    MCP_TIMEOUT_MAX_MS
}

fn mcp_ttl_default() -> u64 {
    CLI_TTL_DEFAULT_MS
}

fn present_bearer<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<Option<String>, D::Error> {
    String::deserialize(deserializer).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct RawMcpApproval {
    hash: String,
    tools: Vec<String>,
}

impl McpServer {
    /// Validates a proposed normalized definition at its selected storage label and computes its hash.
    /// This does not read paths, resolve environment variables or grant any approval.
    pub fn parse(text: &str) -> Result<McpServer, SettingsError> {
        if text.len() > SETTINGS_MAX_BYTES {
            return Err(refuse(
                SettingsErrorKind::TooLarge,
                "MCP definition is over 1048576 bytes",
            ));
        }
        let raw = serde_json::from_str(text).map_err(|_| {
            refuse(
                SettingsErrorKind::Schema,
                "MCP definition doesn't follow the schema",
            )
        })?;
        check_mcp_server(0, raw).map_err(|detail| refuse(SettingsErrorKind::Entry, detail))
    }
}

fn check_mcp_servers(raw: Vec<RawMcpServer>) -> Result<Vec<McpServer>, SettingsError> {
    if raw.len() > MCP_SERVERS_MAX {
        return Err(refuse(
            SettingsErrorKind::Entry,
            "mcp.servers holds more than 16 definitions",
        ));
    }
    let mut servers: Vec<McpServer> = Vec::with_capacity(raw.len());
    for (i, raw) in raw.into_iter().enumerate() {
        let server =
            check_mcp_server(i, raw).map_err(|detail| refuse(SettingsErrorKind::Entry, detail))?;
        if let Some(j) = servers
            .iter()
            .position(|before| before.label == server.label)
        {
            return Err(refuse(
                SettingsErrorKind::Entry,
                format!("mcp.servers[{i}].label repeats the label of mcp.servers[{j}]"),
            ));
        }
        servers.push(server);
    }
    Ok(servers)
}

fn check_mcp_server(i: usize, raw: RawMcpServer) -> Result<McpServer, String> {
    let (label, launch, timeout_ms, ttl_ms) = match raw {
        RawMcpServer::Stdio {
            label,
            program,
            cwd,
            args,
            env,
            timeout_ms,
            ttl_ms,
        } => {
            if [&program, &cwd]
                .iter()
                .any(|path| !path.starts_with('/') || path.contains('\0'))
            {
                return Err(format!(
                    "mcp.servers[{i}].program and cwd must be absolute paths with no NUL"
                ));
            }
            if args.iter().any(|arg| arg.contains('\0')) {
                return Err(format!("mcp.servers[{i}].args must contain no NUL"));
            }
            if env.keys().any(|name| !valid_mcp_env_name(name, false)) {
                return Err(format!("mcp.servers[{i}].env has an invalid variable name"));
            }
            if env.values().any(|value| value.contains('\0')) {
                return Err(format!("mcp.servers[{i}].env values must contain no NUL"));
            }
            (
                label,
                McpLaunch::Stdio {
                    program,
                    args,
                    env,
                    cwd,
                },
                timeout_ms,
                ttl_ms,
            )
        }
        RawMcpServer::Http {
            label,
            url,
            bearer_env,
            timeout_ms,
            ttl_ms,
        } => {
            if !valid_mcp_url(&url) {
                return Err(format!("mcp.servers[{i}].url must be absolute HTTPS with a host and no whitespace, control, userinfo or fragment"));
            }
            if bearer_env
                .as_ref()
                .is_some_and(|name| !valid_mcp_env_name(name, true))
            {
                return Err(format!(
                    "mcp.servers[{i}].bearer_env has an invalid variable name"
                ));
            }
            (
                label,
                McpLaunch::Http { url, bearer_env },
                timeout_ms,
                ttl_ms,
            )
        }
    };
    if !valid_label(&label) {
        return Err(format!("mcp.servers[{i}].label must be 1 to 64 bytes of a-z, 0-9 and -, starting with a letter or digit"));
    }
    if !(1..=MCP_TIMEOUT_MAX_MS).contains(&timeout_ms) {
        return Err(format!(
            "mcp.servers[{i}].timeout_ms must be from 1 to 8000"
        ));
    }
    if ttl_ms > CLI_TTL_MAX_MS {
        return Err(format!("mcp.servers[{i}].ttl_ms must be from 0 to 3600000"));
    }
    let mut server = McpServer {
        label,
        launch,
        timeout_ms,
        ttl_ms,
        definition_hash: String::new(),
    };
    server.definition_hash = hex_sha256(server.canonical_json().as_bytes());
    Ok(server)
}

fn valid_mcp_env_name(name: &str, uppercase: bool) -> bool {
    let letter =
        |b: u8| b.is_ascii_uppercase() || (!uppercase && b.is_ascii_lowercase()) || b == b'_';
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && letter(bytes[0])
        && bytes.iter().all(|b| letter(*b) || b.is_ascii_digit())
}

fn valid_mcp_url(text: &str) -> bool {
    if text.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = text.split_once("://") else {
        return false;
    };
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if !scheme.eq_ignore_ascii_case("https") || authority.is_empty() || authority.contains('@') {
        return false;
    }
    url::Url::parse(text).is_ok_and(|url| {
        url.scheme() == "https"
            && url.has_host()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none()
    })
}

/// Whether a case-sensitive MCP tool name follows the stored approval grammar.
pub fn valid_mcp_tool(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 128
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

fn check_mcp_approvals(
    servers: Vec<McpServer>,
    raw: BTreeMap<String, McpObject<RawMcpApproval>>,
) -> Result<McpSettings, SettingsError> {
    let mut approvals = BTreeMap::new();
    for (label, McpObject(approval)) in raw {
        if !valid_label(&label) || !is_hash(&approval.hash) {
            return Err(refuse(
                SettingsErrorKind::Approvals,
                "mcp.approvals requires valid labels and 64 lowercase hex hashes",
            ));
        }
        let mut tools = approval.tools;
        if tools.len() > MCP_TOOLS_MAX || tools.iter().any(|tool| !valid_mcp_tool(tool)) {
            return Err(refuse(
                SettingsErrorKind::Approvals,
                "mcp.approvals tools must be at most 64 valid tool names",
            ));
        }
        tools.sort_unstable();
        if tools.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(refuse(
                SettingsErrorKind::Approvals,
                "mcp.approvals tools must be distinct",
            ));
        }
        approvals.insert(
            label,
            McpApproval {
                hash: approval.hash,
                tools,
            },
        );
    }
    Ok(McpSettings { servers, approvals })
}

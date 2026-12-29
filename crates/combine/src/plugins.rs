//! `combine plugin install <dir>`: reads a plugin folder once, shows the user exactly what it
//! holds, and on a yes writes the store folder `plugins/<plugin hash>/` and then the install
//! record in trust.json. The user approves in their own terminal. The trust.json write is the
//! commit point: a store folder no install names is garbage, and is removed under the lock.
//! A store folder is reused, and a plugin reported as already installed, only when the daemon
//! would run it (`plugin_store`); otherwise it is written again from the bytes just read.
//! What the user is shown is computed first (`review`) and printed separately,
//! `plugin uninstall` is in `uninstall`, and the app's requests are answered by `helper`.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use combine_protocol::{PluginReview, SourceReview};
use serde_json::{Map, Number, Value};

use crate::approvals::{quote_word, Confirm, ConfirmError};
use crate::host_files;
use crate::kinds::{
    canonical_json, check_kinds, Kind, KindRecord, KindSelection, Paging, PagingMode,
};
use crate::plugin_manifest::{
    check_file_budgets, check_loader_files, check_plugin, parse_plugin_manifest, plugin_hash,
    sha256_hex, valid_plugin_segment, ManifestError, PanelType, ParamFormat, ParamKind,
    ParamProperty, ParamSchema, PluginEvent, PluginManifest, RefreshPolicy, PAGE_FILE_MAX_BYTES,
    PLUGIN_DEPTH_MAX, PLUGIN_FILES_MAX, PLUGIN_FILE_MAX_BYTES, PLUGIN_PATH_MAX_BYTES,
    PLUGIN_READ_MAX_BYTES,
};
use crate::plugin_store::{self, PLUGINS_DIR};
use crate::trust_file::{parse_trust_file, PluginInstall, Scope, TrustFile, TRUST_MAX_BYTES};

pub mod helper;
mod review;
pub mod setup;
mod starter_sources;
pub mod uninstall;

const TRUST_FILE: &str = "trust.json";
const TRUST_LOCK: &str = ".trust.json.lock";
const MANIFEST_FILE: &str = "plugin.json";

/// Why a command stopped: a refusal exits 1, anything else exits 2.
#[derive(Debug)]
enum Stop {
    Refused(String),
    Failed(String),
}

type Step<T> = Result<T, Stop>;

fn refused<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Refused(message.into()))
}

fn failed<T>(message: impl Into<String>) -> Step<T> {
    Err(Stop::Failed(message.into()))
}

/// The files of a plugin folder, each read once, and the names the walk left out.
struct Tree {
    /// By relative path, in byte order.
    files: Vec<(String, Vec<u8>)>,
    skipped: Vec<String>,
}

impl Tree {
    fn refs(&self) -> Vec<(&str, &[u8])> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.as_str(), bytes.as_slice()))
            .collect()
    }

    fn hashes(&self) -> Vec<(String, String)> {
        self.files
            .iter()
            .map(|(path, bytes)| (path.clone(), sha256_hex(bytes)))
            .collect()
    }
}

struct Walker {
    root_name: String,
    files: Vec<(String, Vec<u8>)>,
    skipped: Vec<String>,
    total: usize,
}

fn symlink_refusal(relative: &str) -> Stop {
    Stop::Refused(format!(
        "the plugin holds a symlink or special file at {}; a plugin holds only regular files and folders",
        quote_word(relative)
    ))
}

impl Walker {
    fn visit(&mut self, folder: &Path, prefix: &str, depth: usize) -> Step<()> {
        let entries = fs::read_dir(folder)
            .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", folder.display())))?;
        let mut names = Vec::new();
        for entry in entries {
            let entry = entry
                .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", folder.display())))?;
            names.push(entry.file_name());
        }
        names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for name in names {
            let shown = name.to_string_lossy().into_owned();
            let relative = format!("{prefix}{shown}");
            if name.as_bytes().first() == Some(&b'.') {
                self.skipped.push(relative);
                continue;
            }
            let path = folder.join(&name);
            let meta = fs::symlink_metadata(&path)
                .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", path.display())))?;
            if !meta.is_dir() && !meta.is_file() {
                return Err(symlink_refusal(&relative));
            }
            if !name.to_str().is_some_and(valid_plugin_segment) {
                let parent = if prefix.is_empty() {
                    self.root_name.clone()
                } else {
                    prefix.trim_end_matches('/').to_owned()
                };
                return refused(format!(
                    "a file or folder name under {} isn't 1 to 128 bytes of A-Z, a-z, 0-9, _, . and -",
                    quote_word(&parent)
                ));
            }
            if depth >= PLUGIN_DEPTH_MAX && meta.is_dir() {
                return refused(format!(
                    "the plugin nests deeper than {PLUGIN_DEPTH_MAX} levels"
                ));
            }
            if relative.len() > PLUGIN_PATH_MAX_BYTES {
                return refused(format!(
                    "{} is {} bytes; a plugin path is at most {PLUGIN_PATH_MAX_BYTES}",
                    quote_word(&relative),
                    relative.len()
                ));
            }
            if meta.is_dir() {
                self.visit(&path, &format!("{relative}/"), depth + 1)?;
            } else {
                self.read_file(&path, &relative, &meta)?;
            }
        }
        Ok(())
    }

    /// Reads the file once. The open neither follows a symlink nor waits on a FIFO put there
    /// after the walk, and the opened file must be the regular file the walk saw. Any file may be
    /// as large as a page's: [`check_file_budgets`] applies the other limits once plugin.json is
    /// parsed.
    fn read_file(&mut self, path: &Path, relative: &str, seen: &fs::Metadata) -> Step<()> {
        self.read_file_with(path, relative, seen, |e| {
            Stop::Failed(format!("cannot read {}: {e}", path.display()))
        })
    }

    fn read_file_with(
        &mut self,
        path: &Path,
        relative: &str,
        seen: &fs::Metadata,
        io_error: impl Fn(io::Error) -> Stop,
    ) -> Step<()> {
        if self.files.len() >= PLUGIN_FILES_MAX {
            return refused(format!(
                "the plugin holds more than {PLUGIN_FILES_MAX} files"
            ));
        }
        let file = host_files::open_for_read(path, false).map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => symlink_refusal(relative),
            _ => io_error(e),
        })?;
        let opened = file.metadata().map_err(&io_error)?;
        if !opened.is_file() || opened.dev() != seen.dev() || opened.ino() != seen.ino() {
            return Err(symlink_refusal(relative));
        }
        let too_big = |size: usize| {
            Stop::Refused(format!(
                "{relative} is {size} bytes; a plugin file is at most {PLUGIN_FILE_MAX_BYTES}, and a page's {PAGE_FILE_MAX_BYTES}"
            ))
        };
        if opened.len() > PAGE_FILE_MAX_BYTES as u64 {
            return Err(too_big(usize::try_from(opened.len()).unwrap_or(usize::MAX)));
        }
        let mut bytes = Vec::new();
        file.take(PAGE_FILE_MAX_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(io_error)?;
        if bytes.len() > PAGE_FILE_MAX_BYTES {
            return Err(too_big(bytes.len()));
        }
        self.total += bytes.len();
        if self.total > PLUGIN_READ_MAX_BYTES {
            return refused(format!(
                "the plugin's files are {} bytes; the limit is {PLUGIN_READ_MAX_BYTES}, a page's files included",
                self.total
            ));
        }
        self.files.push((relative.to_owned(), bytes));
        Ok(())
    }
}

/// Walks the plugin folder `root` (which may itself be a symlink to a folder): names in byte
/// order, dot-names skipped and listed, symlinks and special files refused, every file read once.
fn walk(root: &Path) -> Step<Tree> {
    let shown = root.display();
    match fs::metadata(root) {
        Ok(meta) if meta.is_dir() => {}
        Ok(_) => return refused("it isn't a folder"),
        Err(e) if e.kind() == io::ErrorKind::NotFound => return refused("it isn't a folder"),
        Err(e) => return failed(format!("cannot read {shown}: {e}")),
    }
    let mut walker = Walker {
        root_name: shown.to_string(),
        files: Vec::new(),
        skipped: Vec::new(),
        total: 0,
    };
    walker.visit(root, "", 1)?;
    if !walker.files.iter().any(|(path, _)| path == MANIFEST_FILE) {
        return refused(format!("{shown} has no plugin.json"));
    }
    walker
        .files
        .sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    Ok(Tree {
        files: walker.files,
        skipped: walker.skipped,
    })
}

/// A walked folder whose plugin.json passed the four phases of checks.
struct Checked {
    manifest: PluginManifest,
    kinds: BTreeMap<String, Kind>,
    hash: String,
}

fn check_tree(dir: &Path, tree: &Tree) -> Step<Checked> {
    let refs = tree.refs();
    let manifest_bytes = refs
        .iter()
        .find(|(path, _)| *path == MANIFEST_FILE)
        .map_or(&[][..], |(_, bytes)| *bytes);
    let unusable = |e: ManifestError| {
        Stop::Refused(format!(
            "{} can't be used ({}): {}",
            dir.join(MANIFEST_FILE).display(),
            e.kind.as_str(),
            e.detail
        ))
    };
    let manifest = parse_plugin_manifest(manifest_bytes).map_err(unusable)?;
    let sizes = refs.iter().map(|(path, bytes)| (*path, bytes.len()));
    check_file_budgets(&manifest, sizes).map_err(|e| Stop::Refused(e.detail))?;
    let (manifest, kinds) = check_plugin(&manifest)
        .map(|()| manifest)
        .and_then(|manifest| check_loader_files(&manifest, &refs).map(|()| manifest))
        .and_then(|manifest| check_kinds(&manifest, &refs).map(|kinds| (manifest, kinds)))
        .map_err(unusable)?;
    Ok(Checked {
        manifest,
        kinds,
        hash: plugin_hash(&refs),
    })
}

/// What an installed plugin's store folder holds, when it still holds exactly that plugin.
struct Installed {
    files: Vec<(String, String)>,
    manifest: PluginManifest,
    kinds: BTreeMap<String, Kind>,
}

/// The installed plugin's store folder, read by the daemon's rules, when it still holds it.
fn read_installed(trust_dir: &Path, install: &PluginInstall) -> Option<Installed> {
    let stored = plugin_store::load(trust_dir, install).ok()?;
    Some(Installed {
        files: stored
            .files
            .iter()
            .map(|(path, bytes)| (path.clone(), sha256_hex(bytes)))
            .collect(),
        manifest: stored.manifest,
        kinds: stored.kinds,
    })
}

fn scope_text(scope: &Scope) -> String {
    match scope {
        Scope::Host => "this host".to_owned(),
        Scope::Project(path) => format!("the project {}", quote_word(path)),
    }
}

fn type_name(kind: ParamKind) -> &'static str {
    match kind {
        ParamKind::String => "string",
        ParamKind::Integer => "integer",
        ParamKind::Number => "number",
        ParamKind::Boolean => "boolean",
    }
}

fn params_line(schema: &ParamSchema) -> String {
    if schema.properties.is_empty() {
        return "none".to_owned();
    }
    schema
        .properties
        .iter()
        .map(|(name, property)| {
            let mut notes = vec![type_name(property.kind).to_owned()];
            if let Some(key) = &property.setting {
                notes.push(format!("setting {key}"));
            }
            if property.default.is_some() {
                notes.push("default".to_owned());
            }
            if schema.required.contains(name) {
                notes.push("required".to_owned());
            }
            format!("{name} ({})", notes.join(", "))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

fn object(mut entries: Vec<(&str, Value)>) -> Value {
    entries.sort_by(|a, b| a.0.as_bytes().cmp(b.0.as_bytes()));
    let mut map = Map::new();
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    Value::Object(map)
}

fn property_json(property: &ParamProperty) -> Value {
    let mut entries = vec![("type", Value::from(type_name(property.kind)))];
    let mut text = |name, value: &Option<String>| {
        if let Some(value) = value {
            entries.push((name, Value::from(value.as_str())));
        }
    };
    text("title", &property.title);
    text("description", &property.description);
    text("x-combine-setting", &property.setting);
    if let Some(values) = &property.enum_values {
        entries.push(("enum", Value::Array(values.clone())));
    }
    for (name, value) in [
        ("const", &property.const_value),
        ("default", &property.default),
    ] {
        if let Some(value) = value {
            entries.push((name, value.clone()));
        }
    }
    for (name, value) in [
        ("minLength", property.min_length),
        ("maxLength", property.max_length),
    ] {
        if let Some(value) = value {
            entries.push((name, Value::from(value)));
        }
    }
    for (name, value) in [
        ("minimum", &property.minimum),
        ("maximum", &property.maximum),
    ] {
        if let Some(value) = value {
            entries.push((name, Value::Number(Number::clone(value))));
        }
    }
    if let Some(pattern) = &property.pattern {
        entries.push(("pattern", Value::from(pattern.text.as_str())));
    }
    if let Some(format) = property.format {
        let name = match format {
            ParamFormat::DateTime => "date-time",
            ParamFormat::Uri => "uri",
        };
        entries.push(("format", Value::from(name)));
    }
    object(entries)
}

/// A panel type's params as the user is shown them: the normalized schema, compact, keys in
/// byte order. No params at all is the empty schema.
fn params_json(schema: &ParamSchema) -> String {
    let properties = object(
        schema
            .properties
            .iter()
            .map(|(name, property)| (name.as_str(), property_json(property)))
            .collect(),
    );
    let mut entries = vec![
        ("type", Value::from("object")),
        ("additionalProperties", Value::Bool(false)),
        ("properties", properties),
    ];
    if !schema.required.is_empty() {
        let required = schema
            .required
            .iter()
            .map(|name| Value::from(name.as_str()));
        entries.push(("required", Value::Array(required.collect())));
    }
    if let Some(title) = &schema.title {
        entries.push(("title", Value::from(title.as_str())));
    }
    if let Some(description) = &schema.description {
        entries.push(("description", Value::from(description.as_str())));
    }
    escape_controls(&object(entries).to_string())
}

/// JSON text with DEL and the C1 controls written as `\u00XX` escapes, so they show visibly.
fn escape_controls(json: &str) -> String {
    let mut text = String::with_capacity(json.len());
    for c in json.chars() {
        if c == '\u{7f}' || ('\u{80}'..='\u{9f}').contains(&c) {
            text.push_str(&format!("\\u{:04x}", u32::from(c)));
        } else {
            text.push(c);
        }
    }
    text
}

fn refresh_text(refresh: &RefreshPolicy) -> String {
    match refresh {
        RefreshPolicy::Manual => "refresh on request".to_owned(),
        RefreshPolicy::Interval { secs } => format!("refresh every {secs} s"),
        RefreshPolicy::OnEvent { triggers } => {
            let topics: Vec<String> = triggers
                .iter()
                .map(|trigger| match trigger.schema {
                    Some(_) => format!("{} (with schema)", trigger.topic),
                    None => trigger.topic.clone(),
                })
                .collect();
            format!("on events: {}", topics.join(", "))
        }
    }
}

fn capabilities_text(manifest: &PluginManifest) -> String {
    let parts: Vec<_> = [
        ("cli", &manifest.capabilities),
        ("mcp", &manifest.mcp_capabilities),
    ]
    .into_iter()
    .filter(|(_, names)| !names.is_empty())
    .map(|(kind, names)| format!("{kind} {}", names.join(", ")))
    .collect();
    if parts.is_empty() {
        "none".to_owned()
    } else {
        parts.join("; ")
    }
}

fn capabilities_diff(before: Option<&PluginManifest>, now: &PluginManifest) -> String {
    let mut changes = Vec::new();
    for (kind, was, now) in [
        (
            "cli",
            before.map_or(&[][..], |m| m.capabilities.as_slice()),
            &now.capabilities,
        ),
        (
            "mcp",
            before.map_or(&[][..], |m| m.mcp_capabilities.as_slice()),
            &now.mcp_capabilities,
        ),
    ] {
        let was: BTreeSet<_> = was.iter().map(String::as_str).collect();
        let now: BTreeSet<_> = now.iter().map(String::as_str).collect();
        for (sign, names) in [("+", now.difference(&was)), ("-", was.difference(&now))] {
            let names: Vec<_> = names.copied().collect();
            if !names.is_empty() {
                changes.push(format!("{sign} {kind} {}", names.join(", ")));
            }
        }
    }
    if changes.is_empty() {
        "unchanged".to_owned()
    } else {
        changes.join("; ")
    }
}

fn event_text(event: &PluginEvent) -> String {
    let emitters: Vec<_> = event
        .emitters
        .iter()
        .map(|emitter| emitter.as_str())
        .collect();
    format!(
        "description {}; emitters {}; schema {}",
        quote_word(&event.description),
        emitters.join(", "),
        quote_word(&canonical_json(&event.schema)),
    )
}

fn events_section(events: &BTreeMap<String, PluginEvent>) -> String {
    if events.is_empty() {
        return String::new();
    }
    let mut text = "  events:\n".to_owned();
    for (topic, event) in events {
        text.push_str(&format!("    {topic}: {}\n", event_text(event)));
    }
    text
}

fn events_diff(before: Option<&PluginManifest>, now: &PluginManifest) -> String {
    let empty = BTreeMap::new();
    let was = before.map_or(&empty, |manifest| &manifest.events);
    let now = &now.events;
    let topics: BTreeSet<_> = was.keys().chain(now.keys()).collect();
    if topics.is_empty() {
        return String::new();
    }
    let mut text = String::new();
    for topic in topics {
        match (was.get(topic), now.get(topic)) {
            (None, Some(new)) => text.push_str(&format!("    + {topic}: {}\n", event_text(new))),
            (Some(old), None) => text.push_str(&format!("    - {topic}: {}\n", event_text(old))),
            (Some(old), Some(new))
                if old.description != new.description
                    || old.emitters != new.emitters
                    || canonical_json(&old.schema) != canonical_json(&new.schema) =>
            {
                text.push_str(&format!(
                    "    {topic} changed\n      was: {}\n      now: {}\n",
                    event_text(old),
                    event_text(new)
                ));
            }
            _ => {}
        }
    }
    if text.is_empty() {
        "  events: unchanged\n".to_owned()
    } else {
        format!("  events:\n{text}")
    }
}

/// What a first install shows.
fn fresh_display(scope: &Scope, new: &Checked, tree: &Tree) -> String {
    let manifest = &new.manifest;
    let mut text = format!(
        "install {} {} for {}\n  files:\n",
        manifest.name,
        manifest.release,
        scope_text(scope)
    );
    for (path, hash) in tree.hashes() {
        text.push_str(&format!("    {hash}  {path}\n"));
    }
    if !tree.skipped.is_empty() {
        let skipped: Vec<String> = tree.skipped.iter().map(|path| quote_word(path)).collect();
        text.push_str(&format!("  skipped: {}\n", skipped.join(", ")));
    }
    text.push_str("  panel types:\n");
    for (name, panel) in &manifest.panels {
        text.push_str(&format!(
            "    {name}: {}, loader {}, {}\n      params: {}\n",
            panel_subject(panel),
            panel.loader,
            refresh_text(&panel.refresh),
            params_line(&panel.params)
        ));
    }
    text.push_str(&kinds_section(&new.kinds));
    text.push_str(&events_section(&manifest.events));
    text.push_str(&format!(
        "  capabilities: {}\n  plugin hash: {}\n",
        capabilities_text(manifest),
        new.hash
    ));
    text
}

/// The `kinds:` section of a first install: `none`, or one line per kind in name order.
fn kinds_section(kinds: &BTreeMap<String, Kind>) -> String {
    if kinds.is_empty() {
        return "  kinds: none\n".to_owned();
    }
    let mut text = "  kinds:\n".to_owned();
    for kind in kinds.values() {
        text.push_str(&format!(
            "    {}: record {}, selection {}, paging {}, contract hash {}\n",
            kind.id(),
            match kind.record() {
                KindRecord::Registry(name) => (*name).to_owned(),
                KindRecord::Own(_) => "own schema".to_owned(),
            },
            selection_text(kind.selection()),
            paging_text(kind.paging()),
            kind.contract_hash()
        ));
    }
    text
}

fn selection_text(selection: Option<&KindSelection>) -> String {
    let Some(selection) = selection else {
        return "none".to_owned();
    };
    let reads = selection.reads().map(quote_word);
    match (selection.sets(), selection.value(), reads) {
        (Some(key), Some(at), reads) => {
            let mut text = format!("sets {} at {}", quote_word(key), quote_word(at));
            if let Some(reads) = reads {
                text.push_str(&format!(" and reads {reads}"));
            }
            text
        }
        (_, _, Some(reads)) => format!("reads {reads}"),
        _ => "none".to_owned(),
    }
}

fn paging_text(paging: Option<&Paging>) -> String {
    match paging {
        None => "none".to_owned(),
        Some(paging) => {
            let mode = match paging.mode {
                PagingMode::Append => "append",
                PagingMode::Snapshot => "snapshot",
            };
            format!("{mode} {}", quote_word(&paging.key))
        }
    }
}

/// The reinstall's kind lines: the kinds added and removed, then a note for each kind whose
/// contract changed, in name order. Other plugins' panels aren't read: the note says what
/// they need.
fn kinds_diff(before: &BTreeMap<String, Kind>, now: &BTreeMap<String, Kind>) -> String {
    let added: Vec<&str> = now
        .keys()
        .filter(|name| !before.contains_key(*name))
        .map(String::as_str)
        .collect();
    let removed: Vec<&str> = before
        .keys()
        .filter(|name| !now.contains_key(*name))
        .map(String::as_str)
        .collect();
    let mut text = format!(
        "  kinds: {}\n",
        change_list(&[("+", &added), ("-", &removed)])
    );
    for (name, kind) in now {
        let Some(was) = before.get(name) else {
            continue;
        };
        if was.contract_hash() == kind.contract_hash() {
            continue;
        }
        let who = if key_changed(was, kind) {
            "fill it or follow its key"
        } else {
            "fill it"
        };
        text.push_str(&format!(
            "  kind {}: contract changed; panels of other plugins that {who} need approval again\n",
            kind.id()
        ));
    }
    text
}

/// Whether what a kind sets (its key, value pointer or schema) differs between two copies.
fn key_changed(was: &Kind, now: &Kind) -> bool {
    let sets = |kind: &Kind| {
        kind.selection().map(|selection| {
            (
                selection.sets().map(str::to_owned),
                selection.value().map(str::to_owned),
                selection.schema().cloned(),
            )
        })
    };
    sets(was) != sets(now)
}

/// What a panel type's install line starts with: the record type it produces, or the kind it
/// fills and the kinds it follows.
fn panel_subject(panel: &PanelType) -> String {
    if let Some(produces) = &panel.produces {
        return produces.clone();
    }
    if let Some(page) = &panel.page {
        let mut text = format!("draws its own page from {}", page.folder);
        for (word, keys) in [
            ("selects", &page.selects),
            ("follows", &page.follows),
            ("loads for", &page.loads_for),
        ] {
            if !keys.is_empty() {
                text.push_str(&format!(", {word} {}", keys.join(" and ")));
            }
        }
        if let Some(without) = &page.without_pages {
            text.push_str(&format!(", {without} where pages can't be shown"));
        }
        return text;
    }
    let Some(kind) = &panel.kind else {
        return String::new();
    };
    let mut text = format!("fills {kind}");
    if let Some(reads) = &panel.reads {
        let reads: Vec<String> = reads.iter().map(ToString::to_string).collect();
        text.push_str(&format!(", follows {}", reads.join(" and ")));
    }
    text
}

/// What a reinstall shows: the change from the installed plugin to this one.
fn reinstall_display(
    scope: &Scope,
    old: &PluginInstall,
    before: Option<&Installed>,
    new: &Checked,
    tree: &Tree,
) -> String {
    let manifest = &new.manifest;
    let mut text = format!(
        "reinstall {} for {}: {} -> {}\n",
        manifest.name,
        scope_text(scope),
        old.release,
        manifest.release
    );
    let now = tree.hashes();
    match before {
        None => {
            text.push_str(
                "  files: the installed files can't be read; every file is shown as new\n",
            );
            for (path, hash) in &now {
                text.push_str(&format!("    + {hash}  {path}\n"));
            }
        }
        Some(before) => {
            text.push_str("  files:\n");
            text.push_str(&files_diff(&before.files, &now));
        }
    }
    let empty = BTreeMap::new();
    let was_panels = before.map_or(&empty, |before| &before.manifest.panels);
    let added: Vec<&str> = manifest
        .panels
        .keys()
        .filter(|name| !was_panels.contains_key(*name))
        .map(String::as_str)
        .collect();
    let removed: Vec<&str> = was_panels
        .keys()
        .filter(|name| !manifest.panels.contains_key(*name))
        .map(String::as_str)
        .collect();
    text.push_str(&format!(
        "  panel types: {}\n",
        change_list(&[("+", &added), ("-", &removed)])
    ));
    let changed: Vec<(&String, String, String)> = manifest
        .panels
        .iter()
        .filter_map(|(name, panel)| {
            let was = was_panels.get(name)?;
            let (was, now) = (params_json(&was.params), params_json(&panel.params));
            (was != now).then_some((name, was, now))
        })
        .collect();
    if changed.is_empty() {
        text.push_str("  params: unchanged\n");
    }
    for (name, was, now) in changed {
        text.push_str(&format!(
            "  params: {name} changed\n    was: {was}\n    now: {now}\n"
        ));
    }
    let caps = capabilities_diff(before.map(|installed| &installed.manifest), manifest);
    text.push_str(&kinds_diff(
        before.map_or(&BTreeMap::new(), |before| &before.kinds),
        &new.kinds,
    ));
    text.push_str(&events_diff(
        before.map(|installed| &installed.manifest),
        manifest,
    ));
    text.push_str(&format!("  capabilities: {caps}\n"));
    text.push_str(&format!("  plugin hash: {} -> {}\n", old.hash, new.hash));
    text
}

fn change_list(parts: &[(&str, &[&str])]) -> String {
    let shown: Vec<String> = parts
        .iter()
        .filter(|(_, names)| !names.is_empty())
        .map(|(sign, names)| format!("{sign} {}", names.join(", ")))
        .collect();
    if shown.is_empty() {
        "unchanged".to_owned()
    } else {
        shown.join("; ")
    }
}

fn files_diff(before: &[(String, String)], now: &[(String, String)]) -> String {
    let old: BTreeMap<&[u8], (&str, &str)> = before
        .iter()
        .map(|(path, hash)| (path.as_bytes(), (path.as_str(), hash.as_str())))
        .collect();
    let new: BTreeMap<&[u8], (&str, &str)> = now
        .iter()
        .map(|(path, hash)| (path.as_bytes(), (path.as_str(), hash.as_str())))
        .collect();
    let keys: BTreeSet<&[u8]> = old.keys().chain(new.keys()).copied().collect();
    let mut text = String::new();
    let mut unchanged = 0usize;
    for key in keys {
        match (old.get(key), new.get(key)) {
            (None, Some((path, hash))) => text.push_str(&format!("    + {hash}  {path}\n")),
            (Some((path, hash)), None) => text.push_str(&format!("    - {hash}  {path}\n")),
            (Some((path, was)), Some((_, now))) if was != now => {
                text.push_str(&format!("    ~ {was} -> {now}  {path}\n"));
            }
            _ => unchanged += 1,
        }
    }
    text.push_str(&format!("    {unchanged} unchanged\n"));
    text
}

/// The canonical path of `--project`: a folder with a UTF-8 path.
fn project_scope(project: &Path) -> Step<Scope> {
    let canonical = fs::canonicalize(project)
        .ok()
        .filter(|path| path.is_dir())
        .and_then(|path| path.to_str().map(str::to_owned))
        .filter(|path| path.len() <= crate::trust_file::TRUST_PATH_MAX_BYTES);
    match canonical {
        Some(path) => Ok(Scope::Project(path)),
        None => failed(format!(
            "--project {} isn't a folder",
            quote_word(&project.to_string_lossy())
        )),
    }
}

fn trust_problem(path: &Path, kind: &str, detail: &str) -> Stop {
    Stop::Failed(format!(
        "{} can't be used ({kind}): {detail}",
        path.display()
    ))
}

fn read_trust(path: &Path) -> Step<(Option<Vec<u8>>, TrustFile)> {
    let bytes = host_files::read_bytes(path, TRUST_MAX_BYTES)
        .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", path.display())))?;
    let file = match &bytes {
        None => TrustFile::empty(),
        Some(bytes) => {
            parse_trust_file(bytes).map_err(|e| trust_problem(path, e.kind.as_str(), &e.detail))?
        }
    };
    Ok((bytes, file))
}

fn find_install<'a>(file: &'a TrustFile, scope: &Scope, name: &str) -> Option<&'a PluginInstall> {
    file.plugins()
        .iter()
        .find(|install| install.scope == *scope && install.name == name)
}

fn store_refusal(path: &Path) -> Stop {
    Stop::Failed(format!(
        "{} is a symlink or isn't a folder; the plugin store must be a real folder",
        path.display()
    ))
}

/// `<trust dir>/plugins`, checked to be a real folder (not a symlink), and its identity then.
/// Every rename into it and every removal from it first checks that it is still that folder,
/// so nothing is written or removed through a symlink put in its place.
struct Store {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

impl Store {
    /// The store folder, made (mode 0700) when there is none.
    fn open(trust_dir: &Path) -> Step<Store> {
        let path = trust_dir.join(PLUGINS_DIR);
        match fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
            Err(e) => return failed(format!("cannot write {}: {e}", path.display())),
        }
        let meta = fs::symlink_metadata(&path)
            .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", path.display())))?;
        if !meta.is_dir() {
            return Err(store_refusal(&path));
        }
        Ok(Store {
            dev: meta.dev(),
            ino: meta.ino(),
            path,
        })
    }

    /// Whether the store path still names the folder that was checked.
    fn still_checked(&self) -> io::Result<()> {
        let meta = fs::symlink_metadata(&self.path)?;
        if meta.is_dir() && meta.dev() == self.dev && meta.ino() == self.ino {
            Ok(())
        } else {
            Err(io::Error::other(
                "the plugin store folder was replaced while this ran",
            ))
        }
    }

    /// A name `.tmp-<pid>-<n>` in the store that nothing holds yet.
    fn free_temp(&self) -> io::Result<PathBuf> {
        (0u32..)
            .map(|n| self.path.join(format!(".tmp-{}-{n}", std::process::id())))
            .find(|path| {
                matches!(fs::symlink_metadata(path), Err(e) if e.kind() == io::ErrorKind::NotFound)
            })
            .ok_or_else(|| io::Error::other("no free temp name"))
    }

    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        self.still_checked()?;
        fs::rename(from, to)
    }

    /// Removes the store entry `path`: a folder with what it holds, or a symlink or file.
    fn remove(&self, path: &Path) -> io::Result<()> {
        self.still_checked()?;
        if fs::symlink_metadata(path)?.is_dir() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        }
    }
}

/// Before asking: a store path that is there but isn't a real folder can't be installed into.
fn check_store_root(trust_dir: &Path) -> Step<()> {
    let path = trust_dir.join(PLUGINS_DIR);
    match plugin_store::check_root(&path) {
        Ok(()) | Err(plugin_store::StoreRefusal::Missing) => Ok(()),
        Err(plugin_store::StoreRefusal::Store) => Err(store_refusal(&path)),
        Err(_) => failed(format!("cannot read {}", path.display())),
    }
}

/// Writes exactly the bytes the walk kept to `plugins/.tmp-<pid>-<n>/` and renames it to
/// `plugins/<hash>`. A folder already there is reused when the daemon would run it as
/// `install`; anything else there (a symlink, missing or changed files) is moved aside and
/// replaced by the new copy. Returns whether this call created a folder where there was none.
fn write_store(store: &Store, install: &PluginInstall, tree: &Tree) -> Step<bool> {
    let target = store.path.join(&install.hash);
    let io_error =
        |path: &Path, e: io::Error| Stop::Failed(format!("cannot write {}: {e}", path.display()));
    let aside = match fs::symlink_metadata(&target) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return failed(format!("cannot read {}: {e}", target.display())),
        Ok(_) => {
            if plugin_store::load_folder(&target, install).is_ok() {
                return Ok(false);
            }
            let aside = store.free_temp().map_err(|e| io_error(&target, e))?;
            store
                .rename(&target, &aside)
                .map_err(|e| io_error(&target, e))?;
            Some(aside)
        }
    };
    let put_back = |aside: &Option<PathBuf>| {
        if let Some(aside) = aside {
            let _ = store.rename(aside, &target);
        }
    };
    let temp = store.free_temp().and_then(|path| {
        fs::DirBuilder::new()
            .mode(0o700)
            .create(&path)
            .map(|()| path)
    });
    let temp = match temp {
        Ok(temp) => temp,
        Err(e) => {
            put_back(&aside);
            return Err(io_error(&store.path, e));
        }
    };
    let renamed = write_files(&temp, tree).and_then(|()| store.rename(&temp, &target));
    if let Err(e) = renamed {
        let _ = store.remove(&temp);
        put_back(&aside);
        return Err(io_error(&target, e));
    }
    if let Err(e) = File::open(&store.path).and_then(|dir| dir.sync_all()) {
        let _ = store.remove(&target);
        put_back(&aside);
        return Err(io_error(&target, e));
    }
    if let Some(aside) = &aside {
        let _ = store.remove(aside);
    }
    Ok(aside.is_none())
}

fn write_files(folder: &Path, tree: &Tree) -> io::Result<()> {
    let mut folders = fs::DirBuilder::new();
    folders.recursive(true).mode(0o700);
    for (path, bytes) in &tree.files {
        let target = folder.join(path);
        if let Some(parent) = target.parent() {
            folders.create(parent)?;
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&target)?;
        file.write_all(bytes)?;
        file.sync_all()?;
    }
    Ok(())
}

fn is_hash(name: &str) -> bool {
    name.len() == 64 && name.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

/// Removes every `plugins/<64 hex>` folder no install names, and this process's temp folders.
/// Errors are ignored: a folder left behind is removed by the next install.
fn clean_store(store: &Store, file: &TrustFile) {
    let named: BTreeSet<&str> = file
        .plugins()
        .iter()
        .map(|install| install.hash.as_str())
        .collect();
    let temp_prefix = format!(".tmp-{}-", std::process::id());
    if store.still_checked().is_err() {
        return;
    }
    let Ok(entries) = fs::read_dir(&store.path) else {
        return;
    };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let garbage =
            (is_hash(&name) && !named.contains(name.as_str())) || name.starts_with(&temp_prefix);
        let is_folder = fs::symlink_metadata(entry.path()).is_ok_and(|meta| meta.is_dir());
        if garbage && is_folder {
            let _ = store.remove(&entry.path());
        }
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}

/// What the install of (scope, name) was when the user was shown the plugin.
#[derive(PartialEq, Eq)]
struct Shown {
    hash: String,
    release: String,
}

fn shown_of(install: Option<&PluginInstall>) -> Option<Shown> {
    install.map(|install| Shown {
        hash: install.hash.clone(),
        release: install.release.to_string(),
    })
}

/// Takes the trust lock, creating the folder that holds trust.json if needed.
fn lock_trust(trust_dir: &Path, path: &Path) -> Step<File> {
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(trust_dir)
        .map_err(|e| Stop::Failed(format!("cannot write {}: {e}", trust_dir.display())))?;
    host_files::lock_beside(path, TRUST_LOCK)
        .map_err(|e| Stop::Failed(format!("cannot write {}: {e}", path.display())))
}

/// Step 8: under the trust lock, the store and then the install record.
fn commit(
    trust_dir: &Path,
    install: PluginInstall,
    tree: &Tree,
    shown: Option<Shown>,
) -> Step<TrustFile> {
    let lock = lock_trust(trust_dir, &trust_dir.join(TRUST_FILE))?;
    let next = commit_locked(trust_dir, install, tree, shown)?;
    drop(lock);
    Ok(next)
}

/// [`commit`] for a caller that holds the trust lock.
fn commit_locked(
    trust_dir: &Path,
    install: PluginInstall,
    tree: &Tree,
    shown: Option<Shown>,
) -> Step<TrustFile> {
    let path = trust_dir.join(TRUST_FILE);
    let (first, current) = read_trust(&path)?;
    if shown_of(find_install(&current, &install.scope, &install.name)) != shown {
        return refused(format!(
            "the installed {} changed while you were asked; run install again",
            install.name
        ));
    }
    let store = Store::open(trust_dir)?;
    let hash = install.hash.clone();
    let created = write_store(&store, &install, tree)?;
    let outcome = write_record(&path, &current, first.as_deref(), install);
    if outcome.is_err() && created {
        let _ = store.remove(&store.path.join(&hash));
    }
    let next = outcome?;
    clean_store(&store, &next);
    Ok(next)
}

/// Writes the store folder of an install whose record already names this plugin hash, when the
/// folder can't be used: the bytes are the ones that hash was approved for. trust.json is
/// unchanged, so the repair orphans no other folder and collects none: a folder the trust.json
/// it read doesn't name may be one a newer trust.json does. `write_store` removes its own temp
/// and moved-aside folders.
fn repair(trust_dir: &Path, install: &PluginInstall, tree: &Tree) -> Step<()> {
    let lock = lock_trust(trust_dir, &trust_dir.join(TRUST_FILE))?;
    repair_locked(trust_dir, install, tree)?;
    drop(lock);
    Ok(())
}

/// [`repair`] for a caller that holds the trust lock.
fn repair_locked(trust_dir: &Path, install: &PluginInstall, tree: &Tree) -> Step<()> {
    let (_, current) = read_trust(&trust_dir.join(TRUST_FILE))?;
    if shown_of(find_install(&current, &install.scope, &install.name)) != shown_of(Some(install)) {
        return refused(format!(
            "the installed {} changed while this ran; run install again",
            install.name
        ));
    }
    let store = Store::open(trust_dir)?;
    write_store(&store, install, tree)?;
    Ok(())
}

fn write_record(
    path: &Path,
    current: &TrustFile,
    first: Option<&[u8]>,
    install: PluginInstall,
) -> Step<TrustFile> {
    let next = current
        .with_install(install)
        .map_err(|e| Stop::Refused(e.detail))?;
    write_trust(path, &next, first, "trust.json changed; run install again")?;
    Ok(next)
}

/// Replaces trust.json with `next` when it still holds the bytes `first`, else refuses with
/// `changed`. The caller holds the trust lock.
fn write_trust(path: &Path, next: &TrustFile, first: Option<&[u8]>, changed: &str) -> Step<()> {
    let encoded = next.encode();
    if encoded.len() > TRUST_MAX_BYTES {
        return failed(format!(
            "the new trust.json would be over {TRUST_MAX_BYTES} bytes"
        ));
    }
    parse_trust_file(encoded.as_bytes())
        .map_err(|e| trust_problem(path, e.kind.as_str(), &e.detail))?;
    let write_error = |e: io::Error| Stop::Failed(format!("cannot write {}: {e}", path.display()));
    let staged = host_files::stage_0600(path, encoded.as_bytes()).map_err(write_error)?;
    let now = host_files::read_bytes(path, TRUST_MAX_BYTES)
        .map_err(|e| Stop::Failed(format!("cannot read {}: {e}", path.display())))?;
    if now.as_deref() != first {
        return refused(changed);
    }
    staged.commit().map_err(write_error)
}

/// A plugin folder read and checked against what is installed for one scope: everything a
/// review shows and a commit writes.
struct Prepared {
    tree: Tree,
    checked: Checked,
    /// The install record a commit writes.
    record: PluginInstall,
    previous: Option<PluginInstall>,
    /// The previous install's store copy, when it can be used.
    before: Option<Installed>,
}

impl Prepared {
    /// The install already there, when it is this plugin hash and release.
    fn same(&self) -> Option<&PluginInstall> {
        self.previous.as_ref().filter(|previous| {
            previous.hash == self.record.hash && previous.release == self.record.release
        })
    }

    fn review(&self, sources: Vec<SourceReview>) -> PluginReview {
        let previous = self
            .previous
            .as_ref()
            .map(|previous| (previous, self.before.as_ref()));
        review::install_review(&self.record, &self.checked, &self.tree, previous, sources)
    }

    /// The files, panel types, kinds, events and hash, or what changes of them.
    fn detail(&self) -> String {
        let scope = &self.record.scope;
        match &self.previous {
            None => fresh_display(scope, &self.checked, &self.tree),
            Some(old) => {
                reinstall_display(scope, old, self.before.as_ref(), &self.checked, &self.tree)
            }
        }
    }
}

/// Reads and checks the folder `dir` for `scope`. It writes nothing.
fn prepare(dir: &Path, scope: Scope, trust_dir: &Path) -> Step<Prepared> {
    let (_, current) = read_trust(&trust_dir.join(TRUST_FILE))?;
    prepare_from(dir, scope, trust_dir, &current)
}

/// [`prepare`] against the trust.json the caller has read.
fn prepare_from(dir: &Path, scope: Scope, trust_dir: &Path, current: &TrustFile) -> Step<Prepared> {
    let tree = walk(dir).map_err(|stop| match stop {
        Stop::Refused(detail) => {
            Stop::Refused(format!("{} can't be installed: {detail}", dir.display()))
        }
        other => other,
    })?;
    let checked = check_tree(dir, &tree)?;
    check_store_root(trust_dir)?;
    let previous = find_install(current, &scope, &checked.manifest.name).cloned();
    let record = PluginInstall {
        scope,
        name: checked.manifest.name.clone(),
        release: checked.manifest.release,
        hash: checked.hash.clone(),
        at_ms: now_ms(),
    };
    let before = previous
        .as_ref()
        .and_then(|previous| read_installed(trust_dir, previous));
    let prepared = Prepared {
        tree,
        checked,
        record,
        previous,
        before,
    };
    if prepared.same().is_none() {
        current
            .with_install(prepared.record.clone())
            .map_err(|e| Stop::Refused(e.detail))?;
    }
    Ok(prepared)
}

/// What the terminal shows before asking: the summary of the review, and with `show_files` the
/// details after it.
fn terminal_review(prepared: &Prepared, trust_dir: &Path, show_files: bool) -> String {
    let settings = review::read_settings(trust_dir);
    let sources = review::declared_sources(&prepared.checked.manifest, settings.as_ref());
    let mut text = review::summary(&prepared.review(sources), settings.is_some());
    if show_files {
        text.push('\n');
        text.push_str(&prepared.detail());
    }
    text
}

/// The decisions of one install, after the arguments are understood.
fn install(
    dir: &Path,
    project: Option<&Path>,
    trust_dir: &Path,
    show_files: bool,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
) -> Step<()> {
    let scope = match project {
        Some(project) => project_scope(project)?,
        None => Scope::Host,
    };
    let prepared = prepare(dir, scope, trust_dir)?;
    let record = &prepared.record;
    if let Some(existing) = prepared.same() {
        if prepared.before.is_some() {
            let _ = writeln!(
                out,
                "{} {} is already installed for {} with this plugin hash",
                record.name,
                existing.release,
                scope_text(&record.scope)
            );
            return Ok(());
        }
        repair(trust_dir, existing, &prepared.tree)?;
        let _ = writeln!(
            out,
            "{} {} is already installed for {}; its store copy couldn't be used, so it was written again (plugin hash {})",
            record.name,
            existing.release,
            scope_text(&record.scope),
            record.hash
        );
        return Ok(());
    }
    let shown = shown_of(prepared.previous.as_ref());
    match confirm.confirm(&terminal_review(&prepared, trust_dir, show_files)) {
        Ok(true) => {}
        Ok(false) => return refused("not installed; nothing changed"),
        Err(ConfirmError::NoTerminal) => {
            return failed(
                "install asks on a terminal, and none is attached: run it in your own shell",
            );
        }
        Err(ConfirmError::Io(e)) => return failed(format!("cannot ask on the terminal: {e}")),
    }
    let Prepared { tree, record, .. } = prepared;
    let installed = format!(
        "installed {} {} for {} (plugin hash {})",
        record.name,
        record.release,
        scope_text(&record.scope),
        record.hash
    );
    commit(trust_dir, record, &tree, shown)?;
    let _ = writeln!(out, "{installed}");
    Ok(())
}

/// The exit code of a command's outcome, with why it stopped written to `err`.
fn exit_code(outcome: Step<()>, err: &mut dyn Write) -> u8 {
    let (code, message) = match outcome {
        Ok(()) => return 0,
        Err(Stop::Refused(message)) => (1, message),
        Err(Stop::Failed(message)) => (2, message),
    };
    let _ = writeln!(err, "combine: {message}");
    code
}

/// Runs `combine plugin install <dir>` with the trust files in `trust_dir`. Returns the exit
/// code: 0 installed or already installed, 1 refused, declined or a malformed plugin, 2 usage,
/// config or IO.
pub fn run(
    dir: &Path,
    project: Option<&Path>,
    trust_dir: &Path,
    show_files: bool,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let outcome = install(dir, project, trust_dir, show_files, confirm, out);
    exit_code(outcome, err)
}

/// The folder holding trust.json and the plugin store: beside the daemon.json in use.
pub fn trust_dir_path(config: Option<PathBuf>, home: Option<&Path>) -> Result<PathBuf, String> {
    host_files::config_dir(config, home, TRUST_FILE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use combined::testing::ShortTempDir;
    use serde_json::json;

    struct Prompt {
        answer: bool,
        shown: Vec<String>,
    }

    impl Confirm for Prompt {
        fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
            self.shown.push(shown.to_owned());
            Ok(self.answer)
        }
    }

    impl Prompt {
        fn capabilities(&self) -> &str {
            self.shown
                .last()
                .unwrap()
                .lines()
                .find_map(|line| line.strip_prefix("  capabilities: "))
                .unwrap()
        }
    }

    fn write_plugin(dir: &Path, capabilities: Value) {
        let manifest = json!({
            "version": 1, "name": "jira", "release": "1.0.0", "capabilities": capabilities,
            "panels": { "issues": { "title": "Issues", "produces": "combine/issue@1",
                "loader": "l.js" } }
        });
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join(MANIFEST_FILE), manifest.to_string()).unwrap();
        fs::write(dir.join("l.js"), "export default () => [];").unwrap();
    }

    #[test]
    fn an_empty_mcp_list_keeps_the_existing_install_capabilities_line() {
        let dir = ShortTempDir::new();
        let plugin = dir.path().join("plugin");
        let cfg = dir.path().join("cfg");
        let mut prompt = Prompt {
            answer: false,
            shown: Vec::new(),
        };
        for (capabilities, expected) in [
            (json!({ "mcp": [] }), "none"),
            (json!({ "cli": ["jira-search"] }), "cli jira-search"),
            (
                json!({ "cli": ["jira-search"], "mcp": [] }),
                "cli jira-search",
            ),
        ] {
            write_plugin(&plugin, capabilities);
            assert!(matches!(
                install(&plugin, None, &cfg, true, &mut prompt, &mut Vec::new()),
                Err(Stop::Refused(message)) if message == "not installed; nothing changed"
            ));
            assert_eq!(prompt.capabilities(), expected);
        }
        assert!(!cfg.join(TRUST_FILE).exists());
    }

    #[test]
    fn install_and_reinstall_show_mcp_but_noop_and_repair_do_not_ask() {
        let dir = ShortTempDir::new();
        let plugin = dir.path().join("plugin");
        let cfg = dir.path().join("cfg");
        let mut prompt = Prompt {
            answer: true,
            shown: Vec::new(),
        };
        write_plugin(
            &plugin,
            json!({ "cli": ["jira-search"], "mcp": ["jira/search", "jira/Issue.Read"] }),
        );
        assert!(install(&plugin, None, &cfg, true, &mut prompt, &mut Vec::new()).is_ok());
        assert_eq!(
            prompt.capabilities(),
            "cli jira-search; mcp jira/Issue.Read, jira/search"
        );

        let trust_path = cfg.join(TRUST_FILE);
        let initial = fs::read(&trust_path).unwrap();
        let records = parse_trust_file(&initial).unwrap();
        assert!(records.manifests().is_empty());
        assert!(!cfg.join("settings.json").exists());
        let installed_loader = cfg
            .join(PLUGINS_DIR)
            .join(&records.plugins()[0].hash)
            .join("l.js");

        prompt.answer = false;
        let mut out = Vec::new();
        assert!(install(&plugin, None, &cfg, true, &mut prompt, &mut out).is_ok());
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("with this plugin hash"));
        fs::remove_file(&installed_loader).unwrap();
        let mut out = Vec::new();
        assert!(install(&plugin, None, &cfg, true, &mut prompt, &mut out).is_ok());
        assert!(String::from_utf8(out)
            .unwrap()
            .contains("so it was written again"));
        assert_eq!(
            fs::read(&installed_loader).unwrap(),
            b"export default () => [];"
        );
        assert_eq!(prompt.shown.len(), 1);

        write_plugin(
            &plugin,
            json!({ "cli": ["gh"], "mcp": ["jira/search", "jira/Issue.Write"] }),
        );
        assert!(matches!(
            install(&plugin, None, &cfg, true, &mut prompt, &mut Vec::new()),
            Err(Stop::Refused(message)) if message == "not installed; nothing changed"
        ));
        assert_eq!(prompt.shown.len(), 2);
        assert_eq!(
            prompt.capabilities(),
            "+ cli gh; - cli jira-search; + mcp jira/Issue.Write; - mcp jira/Issue.Read"
        );
        assert_eq!(fs::read(&trust_path).unwrap(), initial);
    }

    #[test]
    fn del_and_c1_controls_are_escaped_in_params_json() {
        assert_eq!(
            escape_controls("{\"a\":\"x\u{7f}\u{85}\u{e9}\"}"),
            "{\"a\":\"x\\u007f\\u0085\u{e9}\"}"
        );
    }

    #[test]
    fn the_record_is_not_written_when_the_file_changed_since_it_was_read() {
        let dir = std::env::temp_dir().join(format!("cpl-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join(TRUST_FILE);
        fs::write(&path, "changed").unwrap();
        let install = PluginInstall {
            scope: Scope::Host,
            name: "jira".to_owned(),
            release: crate::plugin_manifest::Release::parse("1.0.0").unwrap(),
            hash: "a".repeat(64),
            at_ms: 1,
        };
        let outcome = write_record(&path, &TrustFile::empty(), Some(b"read"), install);
        assert!(
            matches!(outcome, Err(Stop::Refused(m)) if m == "trust.json changed; run install again")
        );
        assert_eq!(fs::read(&path).unwrap(), b"changed");
        let _ = fs::remove_dir_all(&dir);
    }

    fn jira_install() -> PluginInstall {
        PluginInstall {
            scope: Scope::Host,
            name: "jira".to_owned(),
            release: crate::plugin_manifest::Release::parse("1.0.0").unwrap(),
            hash: "a".repeat(64),
            at_ms: 1,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("cpl-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn an_edit_while_the_new_record_is_staged_is_not_overwritten() {
        let dir = scratch("stage");
        let path = dir.join(TRUST_FILE);
        fs::write(&path, "read").unwrap();
        let outside = path.clone();
        host_files::staging::during(move || fs::write(&outside, "edited").unwrap());
        let outcome = write_record(&path, &TrustFile::empty(), Some(b"read"), jira_install());
        assert!(
            matches!(outcome, Err(Stop::Refused(m)) if m == "trust.json changed; run install again")
        );
        assert_eq!(fs::read(&path).unwrap(), b"edited");
        let names: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            names,
            vec![std::ffi::OsString::from(TRUST_FILE)],
            "no temp is left"
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_source_file_swapped_for_a_symlink_after_the_walk_is_refused() {
        let dir = scratch("swap");
        let real = dir.join("real.js");
        fs::write(&real, "x").unwrap();
        let seen = fs::symlink_metadata(&real).unwrap();
        let link = dir.join("l.js");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let mut walker = Walker {
            root_name: "p".to_owned(),
            files: Vec::new(),
            skipped: Vec::new(),
            total: 0,
        };
        let outcome = walker.read_file(&link, "l.js", &seen);
        assert!(
            matches!(&outcome, Err(Stop::Refused(m)) if m.contains("symlink or special file")),
            "the open followed the symlink"
        );
        assert!(walker.files.is_empty());
        let _ = fs::remove_dir_all(&dir);
    }
}

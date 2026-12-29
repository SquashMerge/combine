//! Review and install the starters shipped beside this executable. Unlike a generic
//! install, this command can additionally approve the exact source definitions it shows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde_json::{json, Value};

use super::starter_sources::{Declarations, Program, Sources};
use super::{
    check_tree, failed, files_diff, find_install, is_hash, now_ms, refused, Checked, Step, Stop,
    Tree, Walker,
};
use super::{PLUGINS_DIR, TRUST_FILE, TRUST_LOCK};
use crate::approvals::{display_entry, quote_word, settings_lock_path, Confirm, ConfirmError};
use crate::host_files::parent_dir;
use crate::host_files::setup::{self as files, Config, Identity, Lock, Snapshot, Stage};
use crate::plugin_manifest::{valid_plugin_segment, Release};
use crate::plugin_store::{self, StoreRefusal};
use crate::settings::{self, EntryState, McpLaunch, SETTINGS_MAX_BYTES};
use crate::strict_json::parse_strict;
use crate::trust_file::{parse_trust_file, PluginInstall, Scope, TrustFile, TRUST_MAX_BYTES};

const INVENTORY: &str = include_str!("starter_resources.json");
pub(super) const RESOURCE_DIR: &str = "combine-starters";
const SETTINGS_FILE: &str = "settings.json";
const REVIEW_MAX: usize = 1024 * 1024;
const SAME_CONFIG: &str = "If you passed --config to setup, reuse the same --config argument (from the same directory if relative).";

#[derive(Debug, Clone, Copy, Eq, PartialEq)]
pub enum Starter {
    Github,
    Jira,
    Linear,
}

impl Starter {
    pub(super) const ALL: [Self; 3] = [Self::Github, Self::Jira, Self::Linear];

    pub fn named(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|starter| starter.name() == name)
    }

    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Github => "github",
            Self::Jira => "jira",
            Self::Linear => "linear",
        }
    }

    pub(super) fn guidance(self) -> &'static str {
        match self {
            Self::Github => "Sign in with gh auth login on this host. Set github.repo if needed; jira.site and jira.project are optional for Jira links.",
            Self::Jira => "Sign in with acli jira auth login and gh auth login on this host. Set jira.site and jira.project in the space.",
            Self::Linear => "Give the daemon a Linear API key in LINEAR_API_KEY. Set linear.workspace and linear.team in the space.",
        }
    }
}

struct InventoryEntry {
    release: Release,
    files: Vec<String>,
    hash: String,
}

fn inventory(text: &str) -> Option<BTreeMap<String, InventoryEntry>> {
    if text.len() > 16 * 1024 {
        return None;
    }
    let root = parse_strict(text.as_bytes()).ok()?.to_value();
    if root.as_object()?.len() != 2 || root["version"].as_u64()? != 1 {
        return None;
    }
    let entries = root["starters"].as_array()?;
    if entries.len() != Starter::ALL.len() {
        return None;
    }
    let mut found = BTreeMap::new();
    for (item, starter) in entries.iter().zip(Starter::ALL) {
        if item.as_object()?.len() != 4 || item["name"].as_str()? != starter.name() {
            return None;
        }
        let files = item["files"]
            .as_array()?
            .iter()
            .map(Value::as_str)
            .collect::<Option<Vec<_>>>()?;
        let count = if starter == Starter::Github { 10 } else { 5 };
        if files.len() != count
            || !files.windows(2).all(|pair| pair[0] < pair[1])
            || !files.iter().all(|name| valid_plugin_segment(name))
            || !["plugin.json", "README.md", "sources.json"]
                .iter()
                .all(|f| files.contains(f))
        {
            return None;
        }
        let hash = item["tree_hash"].as_str()?;
        if !is_hash(hash) {
            return None;
        }
        found.insert(
            starter.name().to_owned(),
            InventoryEntry {
                release: Release::parse(item["release"].as_str()?)?,
                files: files.into_iter().map(str::to_owned).collect(),
                hash: hash.to_owned(),
            },
        );
    }
    Some(found)
}

fn resource_problem(starter: Starter, detail: impl std::fmt::Display) -> Stop {
    Stop::Failed(format!(
        "{} starter resources cannot be used ({detail}); install the matching Combine release archive with its {RESOURCE_DIR} directory",
        starter.name()
    ))
}

fn flat_tree(root: &Path, expected: &[String]) -> Step<Tree> {
    let dir_problem = |e| tree_problem("read directory", root, e);
    let id = files::directory(root)
        .map_err(dir_problem)?
        .ok_or_else(|| {
            Stop::Refused(format!(
                "{} is missing",
                quote_word(&root.to_string_lossy())
            ))
        })?;
    let mut walker = Walker {
        root_name: root.to_string_lossy().into_owned(),
        files: Vec::new(),
        skipped: Vec::new(),
        total: 0,
    };
    let mut reads = BTreeSet::new();
    for entry in fs::read_dir(root).map_err(dir_problem)? {
        let entry = entry.map_err(dir_problem)?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            return refused("a starter entry is not UTF-8");
        };
        let path = entry.path();
        if expected
            .binary_search_by(|known| known.as_str().cmp(name))
            .is_err()
            || !reads.insert(name.to_owned())
        {
            return refused(format!("unexpected starter entry {}", quote_word(name)));
        }
        let read_problem = |e| tree_problem("read", &path, e);
        let seen = fs::symlink_metadata(&path).map_err(read_problem)?;
        if !seen.is_file() {
            return refused(format!(
                "starter entry {} isn't a regular file",
                quote_word(name)
            ));
        }
        phase(Phase::ReadTreeFile).map_err(read_problem)?;
        walker.read_file_with(&path, name, &seen, read_problem)?;
        if files::regular(&path).map_err(|e| tree_problem("recheck", &path, e))?
            != Some(Identity::of(&seen))
        {
            return refused("a starter file changed while reading it");
        }
    }
    if reads.len() != expected.len() {
        return refused("the starter is missing files");
    }
    if files::directory(root).map_err(dir_problem)? != Some(id) {
        return refused("the starter directory changed while reading it");
    }
    walker.files.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(Tree {
        files: walker.files,
        skipped: Vec::new(),
    })
}

pub(super) struct Resource {
    pub(super) tree: Tree,
    pub(super) checked: Checked,
    pub(super) declarations: Declarations,
}

impl Resource {
    fn read(starter: Starter, executable: &Path) -> Step<Self> {
        let exe = executable
            .canonicalize()
            .map_err(|e| resource_problem(starter, e))?;
        let root = parent_dir(&exe).join(RESOURCE_DIR);
        Self::read_at(starter, &root).map_err(|stop| match stop {
            Stop::Failed(reason) | Stop::Refused(reason) => resource_problem(starter, reason),
        })
    }

    pub(super) fn read_at(starter: Starter, root: &Path) -> Step<Self> {
        let inventory = inventory(INVENTORY)
            .ok_or_else(|| Stop::Failed("invalid compiled starter inventory".to_owned()))?;
        let entry = &inventory[starter.name()];
        let root_id = files::directory(root).map_err(|e| path_problem("read", root, e))?;
        if root_id.is_none() {
            return failed(format!(
                "{} is missing",
                quote_word(&root.to_string_lossy())
            ));
        }
        let provider = root.join(starter.name());
        let tree = flat_tree(&provider, &entry.files)?;
        if files::directory(root).map_err(|e| path_problem("recheck", root, e))? != root_id {
            return refused("the starter resource directory changed while reading it");
        }
        let checked = check_tree(&provider, &tree)?;
        if checked.manifest.name != starter.name()
            || checked.manifest.release != entry.release
            || checked.hash != entry.hash
        {
            return failed("starter files don't match the compiled name, release and tree hash");
        }
        let sidecar = tree
            .files
            .iter()
            .find(|(name, _)| name == "sources.json")
            .unwrap();
        let declarations =
            Declarations::parse(&sidecar.1, &checked.manifest).map_err(Stop::Failed)?;
        Ok(Self {
            tree,
            checked,
            declarations,
        })
    }
}

#[derive(Clone, Copy)]
enum Platform {
    MacArm,
    MacX86,
    Linux,
}

fn platform_dirs(
    platform: Platform,
    metadata: impl FnOnce(&Path) -> io::Result<fs::Metadata>,
) -> &'static [&'static str] {
    const ARM_BIN: &str = "/opt/homebrew/bin";
    const ARM: &[&str] = &[ARM_BIN];
    match platform {
        Platform::MacArm => ARM,
        Platform::MacX86 if metadata(Path::new(ARM_BIN)).is_ok_and(|m| m.is_dir()) => ARM,
        Platform::MacX86 => &["/usr/local/bin"],
        Platform::Linux => &["/usr/bin", "/usr/local/bin"],
    }
}

pub(super) fn host_dirs() -> Step<&'static [&'static str]> {
    let platform = if cfg!(target_os = "linux") {
        Platform::Linux
    } else if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        Platform::MacArm
    } else if cfg!(all(target_os = "macos", target_arch = "x86_64")) {
        Platform::MacX86
    } else {
        return failed("starter CLI executable locations are not defined on this host");
    };
    Ok(platform_dirs(platform, |path| fs::metadata(path)))
}

pub(super) fn is_executable(path: &Path) -> bool {
    fs::metadata(path)
        .is_ok_and(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
}

/// A program no directory holds, and the paths looked at for it.
pub(super) struct Absent {
    pub(super) program: Program,
    pub(super) checked: Vec<String>,
}

pub(super) fn find_programs(
    programs: BTreeSet<Program>,
    dirs: &[&str],
) -> Result<BTreeMap<Program, String>, Vec<Absent>> {
    let mut missing = Vec::new();
    let mut found = BTreeMap::new();
    for program in programs {
        let candidates = dirs
            .iter()
            .map(|dir| format!("{dir}/{}", program.name()))
            .collect::<Vec<_>>();
        if let Some(path) = candidates
            .iter()
            .find(|name| is_executable(Path::new(name)))
        {
            found.insert(program, path.clone());
        } else {
            missing.push(Absent {
                program,
                checked: candidates,
            });
        }
    }
    if !missing.is_empty() {
        return Err(missing);
    }
    Ok(found)
}

fn resolve_programs(programs: BTreeSet<Program>, dirs: &[&str]) -> Step<BTreeMap<Program, String>> {
    find_programs(programs, dirs).or_else(|missing| {
        let missing: Vec<String> = missing
            .iter()
            .map(|absent| {
                format!(
                    "install {} (checked {}), then sign in with {}",
                    absent.program.name(),
                    absent.checked.join(", "),
                    absent.program.sign_in()
                )
            })
            .collect();
        refused(format!(
            "missing executable prerequisites: {}",
            missing.join("; ")
        ))
    })
}

fn path_problem(action: &str, path: &Path, error: io::Error) -> Stop {
    let message = format!(
        "cannot {action} {}: {error}",
        quote_word(&path.to_string_lossy())
    );
    if error.kind() == io::ErrorKind::WouldBlock {
        Stop::Refused(format!("{message}; run setup again"))
    } else {
        Stop::Failed(message)
    }
}

fn tree_problem(action: &str, path: &Path, error: io::Error) -> Stop {
    if matches!(
        error.kind(),
        io::ErrorKind::InvalidData
            | io::ErrorKind::NotADirectory
            | io::ErrorKind::IsADirectory
            | io::ErrorKind::NotFound
            | io::ErrorKind::AlreadyExists
            | io::ErrorKind::DirectoryNotEmpty
    ) || error.raw_os_error() == Some(libc::ELOOP)
    {
        Stop::Refused(format!(
            "cannot {action} {}: {error}",
            quote_word(&path.to_string_lossy())
        ))
    } else {
        path_problem(action, path, error)
    }
}

fn sync_problem(action: &str, path: &Path, error: io::Error) -> Stop {
    Stop::Failed(format!(
        "cannot {action} {}: {error}",
        quote_word(&path.to_string_lossy())
    ))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Definition {
    New,
    Changed,
    Unchanged,
}

fn definition(before: Option<&str>, after: &str) -> Definition {
    match before {
        None => Definition::New,
        Some(hash) if hash == after => Definition::Unchanged,
        Some(_) => Definition::Changed,
    }
}

impl Definition {
    fn review(self) -> &'static str {
        match self {
            Self::New => "new definition; approve displayed hash",
            Self::Changed => "replace definition; approve displayed hash",
            Self::Unchanged => "unchanged definition; keep approval as is",
        }
    }
}

pub(super) fn put_definition(array: &mut Value, index: Option<usize>, raw: Value) {
    if array.is_null() {
        *array = json!([]);
    }
    let entries = array.as_array_mut().expect("validated host definitions");
    if let Some(index) = index {
        entries[index] = raw;
    } else {
        entries.push(raw);
    }
}

pub(super) struct SourcePlan {
    pub(super) replacement: Option<Vec<u8>>,
    pub(super) review: String,
    pub(super) manual: String,
}

impl SourcePlan {
    fn build(original: Option<&Snapshot>, sources: Sources) -> Step<Self> {
        let text = original
            .map_or(Ok("{\"version\":1}"), |doc| std::str::from_utf8(&doc.bytes))
            .map_err(|_| {
                Stop::Failed("settings.json isn't UTF-8; repair the host file first".to_owned())
            })?;
        let invalid = |error| {
            Stop::Failed(format!(
                "settings.json cannot be used ({error}); repair the host file first"
            ))
        };
        let current = settings::parse(text).map_err(invalid)?;
        let mut proposed: Value = serde_json::from_str(text).expect("validated settings JSON");
        let mut changed = false;
        let mut review = String::new();
        let mut manual = String::new();
        for (entry, raw) in sources.cli {
            let label = &entry.label;
            let index = current.entries().iter().position(|old| &old.label == label);
            let old = index.map(|i| &current.entries()[i]);
            let change = definition(
                old.map(|old| old.definition_hash.as_str()),
                &entry.definition_hash,
            );
            let current_state = state_text(
                old.map(|old| current.state(old)),
                current.approvals().contains_key(label),
            );
            let proposed_state = if change == Definition::Unchanged {
                current.state(&entry)
            } else {
                EntryState::Approved
            };
            writeln!(
                review,
                "CLI {label}: current {current_state}; {}",
                change.review()
            )
            .unwrap();
            review.push_str(&display_entry(&entry, proposed_state));
            writeln!(
                review,
                "  mode: {}; env: daemon defaults (PATH, LANG, HOME), no explicit overrides",
                entry.mode_or_default().as_str()
            )
            .unwrap();
            if change != Definition::Unchanged {
                changed = true;
                put_definition(&mut proposed["cli"], index, raw);
                proposed["approvals"][label] = json!(entry.definition_hash);
            } else if proposed_state != EntryState::Approved {
                writeln!(
                    manual,
                    "CLI {label} remains {}; use combine approvals approve {label}.",
                    proposed_state.as_str()
                )
                .unwrap();
            }
        }
        for (server, raw, tools) in sources.mcp {
            let label = &server.label;
            let mcp = current.mcp();
            let index = mcp.servers().iter().position(|old| &old.label == label);
            let old = index.map(|i| &mcp.servers()[i]);
            let change = definition(
                old.map(|old| old.definition_hash.as_str()),
                &server.definition_hash,
            );
            let current_state = state_text(
                old.map(|old| mcp.state(old)),
                mcp.approvals().contains_key(label),
            );
            let effective = old.map_or(&[][..], |old| mcp.effective_tools(old));
            let extras = mcp.approvals().get(label).map_or(0, |approval| {
                approval
                    .tools
                    .iter()
                    .filter(|tool| tools.binary_search(tool).is_err())
                    .count()
            });
            let proposed_state = if change == Definition::Unchanged {
                mcp.state(&server)
            } else {
                EntryState::Approved
            };
            let McpLaunch::Http { url, bearer_env } = &server.launch else {
                unreachable!("admitted HTTP definition")
            };
            writeln!(
                review,
                "MCP {label}: current {current_state}; {}; proposed {}",
                change.review(),
                proposed_state.as_str()
            )
            .unwrap();
            writeln!(
                review,
                "  transport: http; endpoint: {}; bearer variable: {}",
                quote_word(url),
                quote_word(bearer_env.as_deref().unwrap())
            )
            .unwrap();
            writeln!(
                review,
                "  timeout: {} ms; ttl: {} ms\n  definition hash: {}",
                server.timeout_ms, server.ttl_ms, server.definition_hash
            )
            .unwrap();
            if change != Definition::Unchanged {
                changed = true;
                writeln!(
                    review,
                    "  grant tools: {}",
                    tools
                        .iter()
                        .map(|tool| quote_word(tool))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
                .unwrap();
                writeln!(review, "  previous extra tool grants discarded: {extras}").unwrap();
                put_definition(&mut proposed["mcp"]["servers"], index, raw);
                proposed["mcp"]["approvals"][label] =
                    json!({"hash": server.definition_hash, "tools": tools});
            } else {
                if proposed_state != EntryState::Approved {
                    writeln!(
                        manual,
                        "MCP {label} remains {}; use combine approvals mcp approve {label}.",
                        proposed_state.as_str()
                    )
                    .unwrap();
                }
                for tool in tools {
                    let approved = effective.binary_search(&tool).is_ok();
                    let state = if approved { "approved" } else { "not approved" };
                    writeln!(review, "  tool {}: {state}; unchanged", quote_word(&tool)).unwrap();
                    if !approved {
                        writeln!(manual, "For {label}/{tool}, use combine approvals mcp approve-tool {label} {tool} after server approval.").unwrap();
                    }
                }
                writeln!(review, "  previous extra tool grants kept: {extras}").unwrap();
            }
        }
        let replacement = if changed {
            let text = serde_json::to_string_pretty(&proposed).expect("settings JSON") + "\n";
            settings::parse(&text).map_err(|e| {
                Stop::Failed(format!(
                    "proposed settings.json cannot be used ({e}); repair the host file first"
                ))
            })?;
            Some(text.into_bytes())
        } else {
            None
        };
        if !manual.is_empty() {
            writeln!(manual, "{SAME_CONFIG}").unwrap();
        }
        Ok(Self {
            replacement,
            review,
            manual,
        })
    }
}

fn state_text(state: Option<EntryState>, has_approval: bool) -> &'static str {
    match state {
        Some(state) => state.as_str(),
        None if has_approval => "absent (orphan approval inactive)",
        None => "absent",
    }
}

pub(super) struct Host {
    pub(super) config: Config,
    pub(super) trust: Option<Snapshot>,
    pub(super) settings: Option<Snapshot>,
}

fn read_doc(dir: &Path, name: &str, max: usize) -> Step<Option<Snapshot>> {
    let path = dir.join(name);
    Snapshot::read(&path, max).map_err(|e| path_problem("read", &path, e))
}

impl Host {
    pub(super) fn read(selected: &Path) -> Step<Self> {
        let config = Config::pin(selected)
            .map_err(|e| path_problem("resolve config directory", selected, e))?;
        let dir = config.path();
        for path in [
            dir.join(TRUST_LOCK),
            settings_lock_path(&dir.join(SETTINGS_FILE)),
        ] {
            files::regular(&path).map_err(|e| path_problem("check lock", &path, e))?;
        }
        let trust = read_doc(dir, TRUST_FILE, TRUST_MAX_BYTES)?;
        let settings = read_doc(dir, SETTINGS_FILE, SETTINGS_MAX_BYTES)?;
        config
            .check()
            .map_err(|e| path_problem("recheck config directory", dir, e))?;
        Ok(Self {
            config,
            trust,
            settings,
        })
    }

    fn parse_trust(&self) -> Step<TrustFile> {
        self.trust
            .as_ref()
            .map_or_else(
                || Ok(TrustFile::empty()),
                |doc| parse_trust_file(&doc.bytes),
            )
            .map_err(|e| {
                Stop::Failed(format!(
                    "trust.json cannot be used ({e}); repair the host file first"
                ))
            })
    }
}

fn store_repair(detail: impl std::fmt::Display) -> Stop {
    Stop::Refused(format!("unusable plugin store: {detail}; repair with combine plugin install using the matching plugin files. {SAME_CONFIG}"))
}

fn with_store_repair(stop: Stop) -> Stop {
    match stop {
        Stop::Refused(reason) => store_repair(reason),
        Stop::Failed(_) => stop,
    }
}

fn store_directory(path: &Path) -> Step<Option<Identity>> {
    files::directory(path)
        .map_err(|e| with_store_repair(tree_problem("check store directory", path, e)))
}

fn verify_existing(dir: &Path, install: &PluginInstall) -> Step<plugin_store::Stored> {
    let store = dir.join(PLUGINS_DIR);
    let target = store.join(&install.hash);
    let root_id = store_directory(&store)?;
    let target_id = store_directory(&target)?;
    let stored = phase(Phase::ReadExistingStore)
        .map_err(|e| StoreRefusal::Io(e.kind()))
        .and_then(|()| plugin_store::load(dir, install))
        .map_err(|e| match e {
            StoreRefusal::Io(kind) => {
                with_store_repair(tree_problem("read installed plugin", &target, kind.into()))
            }
            _ => store_repair(e.reason(install)),
        })?;
    if root_id.is_none()
        || target_id.is_none()
        || store_directory(&store)? != root_id
        || store_directory(&target)? != target_id
    {
        return refused("the installed plugin store changed; run setup again");
    }
    Ok(stored)
}

fn verify_target(dir: &Path, record: &PluginInstall, tree: &Tree) -> Step<bool> {
    let store = dir.join(PLUGINS_DIR);
    let root_id = store_directory(&store)?;
    let target = store.join(&record.hash);
    if store_directory(&target)?.is_none() {
        return Ok(false);
    }
    let expected = tree
        .files
        .iter()
        .map(|(name, _)| name.clone())
        .collect::<Vec<_>>();
    let actual = flat_tree(&target, &expected).map_err(with_store_repair)?;
    if actual.files != tree.files {
        return Err(store_repair(
            "target files don't match the admitted starter",
        ));
    }
    if store_directory(&store)? != root_id || root_id.is_none() {
        return refused("the plugin store changed; run setup again");
    }
    Ok(true)
}

/// What installing a starter over the host's files writes of the plugin itself.
pub(super) struct Admission {
    pub(super) record: PluginInstall,
    pub(super) previous: Option<PluginInstall>,
    /// The new trust.json, when the record changes.
    pub(super) trust: Option<Vec<u8>>,
    /// The installed copy's files, when it was read and verified.
    installed: Option<Vec<(String, Vec<u8>)>>,
}

/// Admits `tree` for `scope` over what `host` holds. With `replace_unusable`, an older
/// installed copy isn't verified, so an update can replace one that can't be read. It writes
/// nothing.
pub(super) fn admit(
    host: &Host,
    scope: Scope,
    tree: &Tree,
    checked: &Checked,
    replace_unusable: bool,
) -> Step<Admission> {
    let original = host.parse_trust()?;
    let dir = host.config.path();
    let record = PluginInstall {
        scope,
        name: checked.manifest.name.clone(),
        release: checked.manifest.release,
        hash: checked.hash.clone(),
        at_ms: now_ms(),
    };
    let previous = find_install(&original, &record.scope, &record.name).cloned();
    let mut installed = None;
    if let Some(previous) = &previous {
        if previous.release > record.release {
            return refused(format!(
                "installed {} {} is newer than shipped {}; not downgrading",
                record.name, previous.release, record.release
            ));
        }
        if previous.release == record.release && previous.hash != record.hash {
            return refused(format!("installed {} {} has a different hash; review the intended files with combine plugin install. {SAME_CONFIG}", record.name, record.release));
        }
        if !(replace_unusable && previous.release < record.release) {
            installed = Some(verify_existing(dir, previous)?.files);
        }
    }
    let install = previous
        .as_ref()
        .is_none_or(|old| old.release < record.release);
    if !verify_target(dir, &record, tree)? && !install {
        return Err(store_repair("the currently installed starter is missing"));
    }
    let trust = if install {
        let trust = original
            .with_install(record.clone())
            .map_err(|e| Stop::Failed(e.to_string()))?
            .encode();
        parse_trust_file(trust.as_bytes())
            .map_err(|e| Stop::Failed(format!("proposed trust.json cannot be used ({e})")))?;
        Some(trust.into_bytes())
    } else {
        None
    };
    Ok(Admission {
        record,
        previous,
        trust,
        installed,
    })
}

pub(super) struct Proposal {
    pub(super) starter: Starter,
    pub(super) host: Host,
    pub(super) record: PluginInstall,
    pub(super) previous: Option<PluginInstall>,
    /// Whether the previous install's copy must still verify at the commit.
    pub(super) verify_previous: bool,
    pub(super) tree: Tree,
    pub(super) executables: BTreeMap<Program, String>,
    pub(super) trust: Option<Vec<u8>>,
    pub(super) sources: SourcePlan,
    pub(super) review: String,
}

impl Proposal {
    fn build(
        starter: Starter,
        host_dir: &Path,
        resource: Resource,
        executables: BTreeMap<Program, String>,
        show_files: bool,
    ) -> Step<Self> {
        let Resource {
            tree,
            checked,
            declarations,
        } = resource;
        let sources = declarations
            .resolve(&executables)
            .map_err(|e| resource_problem(starter, e))?;
        let host = Host::read(host_dir)?;
        let Admission {
            record,
            previous,
            trust,
            installed,
        } = admit(&host, Scope::Host, &tree, &checked, false)?;
        let install = trust.is_some();
        let current_files = installed.filter(|_| show_files);
        let dir = host.config.path();
        let manifest = &checked.manifest;
        let sources = SourcePlan::build(host.settings.as_ref(), sources)?;
        let current = previous
            .as_ref()
            .map_or_else(|| "not installed".to_owned(), |old| old.release.to_string());
        let action = match (install, previous.is_some()) {
            (true, false) => "install",
            (true, true) => "update",
            (false, _) => "already installed",
        };
        let mut review = format!(
            "Host config: {}\n{}: {current} -> {} ({action})\nPlugin hash: {}\nPanels:\n",
            quote_word(&dir.to_string_lossy()),
            record.name,
            record.release,
            record.hash,
        );
        for (name, panel) in &manifest.panels {
            writeln!(
                review,
                "  {}: {}",
                quote_word(name),
                quote_word(&panel.title)
            )
            .unwrap();
        }
        if show_files {
            review.push_str("  files:\n");
            let after = tree.hashes();
            if let Some(before) = current_files {
                let before = Tree {
                    files: before,
                    skipped: Vec::new(),
                }
                .hashes();
                review.push_str(&files_diff(&before, &after));
            } else {
                for (path, hash) in after {
                    writeln!(review, "    {hash}  {path}").unwrap();
                }
            }
        }
        review.push_str(&sources.review);
        review.push_str(starter.guidance());
        review.push_str("\nPanel execution and space settings approvals are separate.\n");
        review.push_str(&sources.manual);
        if review.len() > REVIEW_MAX {
            return failed("setup review exceeds 1 MiB; nothing changed");
        }
        Ok(Self {
            starter,
            host,
            record,
            previous,
            verify_previous: true,
            tree,
            executables,
            trust,
            sources,
            review,
        })
    }

    fn run(self, confirm: &mut dyn Confirm, out: &mut dyn Write) -> Step<()> {
        let install = self.trust.is_some();
        let sources = self.sources.replacement.is_some();
        let summary = match (install, sources) {
            (false, false) => "Up to date",
            (true, false) => "Plugin installed/updated; source settings unchanged",
            (false, true) => "Source settings updated; plugin already installed",
            (true, true) => "Plugin installed/updated; source settings updated",
        };
        if install || sources {
            match confirm.confirm(&self.review) {
                Ok(true) => {}
                Ok(false) => return refused("setup declined; nothing changed"),
                Err(ConfirmError::NoTerminal) => {
                    return failed(
                        "setup asks on a terminal, and none is attached: run it in your own shell",
                    )
                }
                Err(ConfirmError::Io(e)) => {
                    return failed(format!("cannot ask on the terminal: {e}"))
                }
            }
            let mut progress = Progress::default();
            if let Err(stop) = self.commit(&mut progress) {
                return Err(progress.report(stop, install));
            }
        }
        let _ = writeln!(
            out,
            "{summary}: {} {} (plugin hash {})",
            self.record.name, self.record.release, self.record.hash
        );
        let _ = writeln!(
            out,
            "{}\nPanel execution and space settings approvals are separate.",
            self.starter.guidance()
        );
        let _ = out.write_all(self.sources.manual.as_bytes());
        Ok(())
    }

    pub(super) fn commit(&self, progress: &mut Progress) -> Step<()> {
        let config =
            self.host.config.materialize().map_err(|e| {
                path_problem("prepare config directory", self.host.config.path(), e)
            })?;
        let dir = config.path();
        let parent = config
            .open()
            .map_err(|e| path_problem("open config directory", dir, e))?;
        let trust_path = dir.join(TRUST_FILE);
        let settings_path = dir.join(SETTINGS_FILE);
        let mut take = |path: PathBuf| {
            Lock::take(path.clone()).map_err(|e| {
                progress.busy = files::is_held(&e);
                path_problem("lock", &path, e)
            })
        };
        let trust_lock = take(dir.join(TRUST_LOCK))?;
        config
            .check()
            .map_err(|e| path_problem("recheck config directory", dir, e))?;
        let settings_lock = take(settings_lock_path(&settings_path))?;
        let recheck = |trust: Option<&Snapshot>| -> Step<()> {
            config
                .check()
                .map_err(|e| path_problem("recheck config directory", dir, e))?;
            trust_lock
                .check()
                .map_err(|e| path_problem("recheck trust lock", dir, e))?;
            settings_lock
                .check()
                .map_err(|e| path_problem("recheck settings lock", dir, e))?;
            if read_doc(dir, TRUST_FILE, TRUST_MAX_BYTES)?.as_ref() != trust {
                return refused("trust.json changed; run setup again");
            }
            if read_doc(dir, SETTINGS_FILE, SETTINGS_MAX_BYTES)? != self.host.settings {
                return refused("settings.json changed; run setup again");
            }
            for path in self.executables.values() {
                if !is_executable(Path::new(path)) {
                    return refused(format!(
                        "chosen executable {} is no longer available; run setup again",
                        quote_word(path)
                    ));
                }
            }
            Ok(())
        };
        recheck(self.host.trust.as_ref())?;
        if self.trust.is_none() {
            self.require_target(dir)?;
        }
        let trust_stage = stage(&trust_path, self.trust.as_deref(), Phase::TrustStage)?;
        let settings_stage = stage(
            &settings_path,
            self.sources.replacement.as_deref(),
            Phase::SettingsStage,
        )?;
        let mut published_trust = None;
        if let Some(trust_stage) = trust_stage {
            if let Some(previous) = self.previous.as_ref().filter(|_| self.verify_previous) {
                verify_existing(dir, previous)?;
            }
            self.publish_store(dir, &parent, progress)?;
            phase(Phase::TrustRename).map_err(|e| path_problem("publish", &trust_path, e))?;
            self.require_target(dir)?;
            recheck(self.host.trust.as_ref())?;
            let id = trust_stage
                .publish()
                .map_err(|e| path_problem("publish", &trust_path, e))?;
            progress.trust = Visibility::Visible;
            phase(Phase::TrustSync)
                .and_then(|()| parent.sync_all())
                .map_err(|e| sync_problem("sync config directory after trust rename", dir, e))?;
            progress.trust = Visibility::Synced;
            published_trust = Some(Snapshot {
                id,
                bytes: self.trust.clone().unwrap(),
            });
        }
        if let Some(settings_stage) = settings_stage {
            phase(Phase::SettingsRename).map_err(|e| path_problem("publish", &settings_path, e))?;
            self.require_target(dir)?;
            recheck(published_trust.as_ref().or(self.host.trust.as_ref()))?;
            settings_stage
                .publish()
                .map_err(|e| path_problem("publish", &settings_path, e))?;
            progress.settings = Visibility::Visible;
            phase(Phase::SettingsSync)
                .and_then(|()| parent.sync_all())
                .map_err(|e| sync_problem("sync config directory after settings rename", dir, e))?;
            progress.settings = Visibility::Synced;
        }
        Ok(())
    }

    fn require_target(&self, dir: &Path) -> Step<()> {
        if !verify_target(dir, &self.record, &self.tree)? {
            return Err(store_repair("the starter target disappeared"));
        }
        Ok(())
    }

    fn publish_store(&self, dir: &Path, parent: &File, progress: &mut Progress) -> Step<()> {
        let store = dir.join(PLUGINS_DIR);
        let problem = |e| tree_problem("prepare plugin store", &store, e);
        if store_directory(&store)?.is_none() {
            fs::DirBuilder::new()
                .mode(0o700)
                .create(&store)
                .map_err(problem)?;
        }
        let id = store_directory(&store)?
            .ok_or_else(files::changed)
            .map_err(problem)?;
        let store_dir =
            files::open_directory(&store, id).map_err(|e| with_store_repair(problem(e)))?;
        if !verify_target(dir, &self.record, &self.tree)? {
            let target = store.join(&self.record.hash);
            let stage = StoreStage::write(
                store.join(format!(".setup-{}.tmp", std::process::id())),
                &self.tree,
            )
            .map_err(problem)?;
            phase(Phase::StorePublish).map_err(problem)?;
            if store_directory(&store)? != Some(id) {
                return refused("the plugin store changed; run setup again");
            }
            if !verify_target(dir, &self.record, &self.tree)? {
                stage.publish(&target, &self.tree)?;
                progress.store_published = true;
            }
        }
        phase(Phase::StoreSync)
            .and_then(|()| store_dir.sync_all())
            .and_then(|()| parent.sync_all())
            .map_err(|e| sync_problem("sync plugin store", &store, e))
    }
}

fn stage<'a>(path: &Path, bytes: Option<&'a [u8]>, at: Phase) -> Step<Option<Stage<'a>>> {
    bytes
        .map(|bytes| {
            phase(at)
                .and_then(|()| Stage::write(path, bytes))
                .map_err(|e| path_problem("stage", path, e))
        })
        .transpose()
}

struct StoreStage {
    path: PathBuf,
    id: Identity,
    files: Vec<(PathBuf, Identity)>,
    published: bool,
}

impl StoreStage {
    fn write(path: PathBuf, tree: &Tree) -> io::Result<Self> {
        fs::DirBuilder::new().mode(0o700).create(&path)?;
        let id = files::directory(&path)?.ok_or_else(files::changed)?;
        let mut staged = Self {
            path,
            id,
            files: Vec::new(),
            published: false,
        };
        let dir = files::open_directory(&staged.path, id)?;
        for (name, bytes) in &tree.files {
            let path = staged.path.join(name);
            let mut file = OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o600)
                .open(&path)?;
            staged.files.push((path, Identity::of(&file.metadata()?)));
            file.write_all(bytes)?;
            file.sync_all()?;
        }
        dir.sync_all()?;
        Ok(staged)
    }

    fn publish(mut self, target: &Path, tree: &Tree) -> Step<()> {
        let problem = |e| tree_problem("publish store", target, e);
        let expected = tree
            .files
            .iter()
            .map(|(name, _)| name.clone())
            .collect::<Vec<_>>();
        if flat_tree(&self.path, &expected)?.files != tree.files
            || files::directory(&self.path).map_err(problem)? != Some(self.id)
            || files::stat(target).map_err(problem)?.is_some()
        {
            return Err(problem(files::changed()));
        }
        for (path, id) in &self.files {
            if files::regular(path).map_err(problem)? != Some(*id) {
                return Err(problem(files::changed()));
            }
        }
        fs::rename(&self.path, target).map_err(problem)?;
        self.published = true;
        Ok(())
    }
}

impl Drop for StoreStage {
    fn drop(&mut self) {
        if self.published {
            return;
        }
        for (path, id) in &self.files {
            if files::directory(&self.path).ok().flatten() == Some(self.id)
                && files::regular(path).ok().flatten() == Some(*id)
            {
                let _ = fs::remove_file(path);
            }
        }
        if files::directory(&self.path).ok().flatten() == Some(self.id) {
            let _ = fs::remove_dir(&self.path);
        }
    }
}

#[derive(Default, Clone, Copy, Eq, PartialEq)]
pub(super) enum Visibility {
    #[default]
    Original,
    Visible,
    Synced,
}

#[derive(Default)]
pub(super) struct Progress {
    store_published: bool,
    pub(super) trust: Visibility,
    pub(super) settings: Visibility,
    /// Another writer held a lock, so nothing was written.
    pub(super) busy: bool,
}

impl Progress {
    fn report(self, stop: Stop, install: bool) -> Stop {
        let reason = match (self.trust, self.settings, install) {
            (Visibility::Visible, _, _) => "Plugin installed/updated and visible but durability is uncertain; source settings were not changed",
            (Visibility::Synced, Visibility::Visible, _) => "Plugin installed/updated; source settings are visible and grants may already be active, but settings durability is uncertain",
            (_, Visibility::Visible, _) => "Source settings are visible and grants may already be active, but durability is uncertain",
            (Visibility::Synced, _, _) => "Plugin installed/updated; source settings were not changed",
            (_, _, false) => "Source settings were not changed; existing plugin was not changed",
            (_, _, true) if self.store_published => "Plugin install was not committed; a complete unreferenced store was published; source settings were not changed",
            _ => "Plugin install was not committed; source settings were not changed",
        };
        match stop {
            Stop::Refused(detail) => Stop::Refused(format!("{reason}: {detail}")),
            Stop::Failed(detail) => Stop::Failed(format!("{reason}: {detail}")),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Phase {
    ReadExistingStore,
    ReadTreeFile,
    TrustStage,
    SettingsStage,
    StorePublish,
    StoreSync,
    TrustRename,
    TrustSync,
    SettingsRename,
    SettingsSync,
}

#[cfg(not(test))]
fn phase(_: Phase) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
fn phase(at: Phase) -> io::Result<()> {
    tests::phase(at)
}

fn prepare<'a>(
    starter: Starter,
    config: &Path,
    resource: Resource,
    show_files: bool,
    candidate_dirs: impl FnOnce() -> Step<&'a [&'a str]>,
) -> Step<Proposal> {
    let programs = resource.declarations.programs();
    let executables = if programs.is_empty() {
        BTreeMap::new()
    } else {
        resolve_programs(programs, candidate_dirs()?)?
    };
    Proposal::build(starter, config, resource, executables, show_files)
}

/// Run the host-only starter setup using this executable's release resources.
pub fn run(
    starter: Starter,
    config: &Path,
    show_files: bool,
    confirm: &mut dyn Confirm,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let result = (|| {
        let executable = std::env::current_exe().map_err(|e| resource_problem(starter, e))?;
        let resource = Resource::read(starter, &executable)?;
        prepare(starter, config, resource, show_files, host_dirs)?.run(confirm, out)
    })();
    report_result(result, err)
}

fn report_result(result: Step<()>, err: &mut dyn Write) -> u8 {
    match result {
        Ok(()) => 0,
        Err(stop) => {
            let (code, message) = match stop {
                Stop::Refused(message) => (1, message),
                Stop::Failed(message) => (2, message),
            };
            let _ = writeln!(err, "combine: {message}");
            code
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::fs::symlink;

    use crate::plugin_manifest::plugin_hash;
    use crate::settings::Settings;
    use crate::trust_file::ValueApproval;
    use combined::testing::ShortTempDir;

    type Fault = Box<dyn FnMut(Phase) -> io::Result<()>>;

    thread_local! {
        static FAULT: RefCell<Option<Fault>> = RefCell::new(None);
    }

    pub(super) fn phase(at: Phase) -> io::Result<()> {
        FAULT.with(|fault| fault.borrow_mut().as_mut().map_or(Ok(()), |f| f(at)))
    }

    struct FaultGuard;

    impl Drop for FaultGuard {
        fn drop(&mut self) {
            FAULT.with(|fault| *fault.borrow_mut() = None);
        }
    }

    fn inject(change: impl FnMut(Phase) -> io::Result<()> + 'static) -> FaultGuard {
        FAULT.with(|fault| {
            assert!(fault.borrow_mut().replace(Box::new(change)).is_none());
        });
        FaultGuard
    }

    fn fault(at: Phase) -> FaultGuard {
        inject(move |phase| {
            if phase == at {
                Err(io::Error::other("injected phase failure"))
            } else {
                Ok(())
            }
        })
    }

    struct Prompt {
        calls: Vec<String>,
        answer: Result<bool, ConfirmError>,
    }

    impl Confirm for Prompt {
        fn confirm(&mut self, shown: &str) -> Result<bool, ConfirmError> {
            self.calls.push(shown.to_owned());
            self.answer.clone()
        }
    }

    fn shipped() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
    }

    struct Scene {
        _scratch: ShortTempDir,
        config: PathBuf,
        executables: BTreeMap<Program, String>,
        starter: Starter,
    }

    impl Scene {
        fn new(starter: Starter) -> Self {
            let scratch = ShortTempDir::new();
            let config = scratch.path().join("host");
            let bin = scratch.path().join("bin");
            fs::create_dir(&bin).unwrap();
            let mut executables = BTreeMap::new();
            for program in Resource::read_at(starter, &shipped())
                .unwrap()
                .declarations
                .programs()
            {
                let path = bin.join(program.name());
                // The execute bits matter; setup must never run these.
                fs::write(&path, b"not an executable format").unwrap();
                fs::set_permissions(&path, fs::Permissions::from_mode(0o700)).unwrap();
                executables.insert(program, path.to_str().unwrap().to_owned());
            }
            Self {
                _scratch: scratch,
                config,
                executables,
                starter,
            }
        }

        fn propose(&self, show_files: bool) -> Step<Proposal> {
            Proposal::build(
                self.starter,
                &self.config,
                Resource::read_at(self.starter, &shipped())?,
                self.executables.clone(),
                show_files,
            )
        }

        fn apply(&self) -> (String, String) {
            let mut prompt = Prompt {
                calls: Vec::new(),
                answer: Ok(true),
            };
            let mut out = Vec::new();
            self.propose(false)
                .unwrap()
                .run(&mut prompt, &mut out)
                .unwrap();
            assert_eq!(prompt.calls.len(), 1);
            (prompt.calls.remove(0), String::from_utf8(out).unwrap())
        }

        fn settings(&self) -> Settings {
            settings::parse(&fs::read_to_string(self.config.join(SETTINGS_FILE)).unwrap()).unwrap()
        }

        fn write_settings(&self, value: &Value) {
            fs::create_dir_all(&self.config).unwrap();
            fs::write(self.config.join(SETTINGS_FILE), value.to_string()).unwrap();
        }

        fn update_settings(&self, edit: impl FnOnce(&mut Value)) {
            let bytes = fs::read(self.config.join(SETTINGS_FILE)).unwrap();
            let mut value = serde_json::from_slice(&bytes).unwrap();
            edit(&mut value);
            self.write_settings(&value);
        }

        fn trust(&self) -> TrustFile {
            parse_trust_file(&fs::read(self.config.join(TRUST_FILE)).unwrap()).unwrap()
        }

        fn legacy(&self, release: &str) -> PluginInstall {
            let mut tree = Resource::read_at(self.starter, &shipped()).unwrap().tree;
            tree.files.retain(|(name, _)| name != "sources.json");
            let (_, bytes) = tree
                .files
                .iter_mut()
                .find(|(name, _)| name == "plugin.json")
                .unwrap();
            let mut manifest: Value = serde_json::from_slice(bytes).unwrap();
            manifest["release"] = json!(release);
            *bytes = manifest.to_string().into_bytes();
            let install = PluginInstall {
                scope: Scope::Host,
                name: self.starter.name().to_owned(),
                release: Release::parse(release).unwrap(),
                hash: plugin_hash(&tree.refs()),
                at_ms: 10,
            };
            let target = self.config.join(PLUGINS_DIR).join(&install.hash);
            fs::create_dir_all(&target).unwrap();
            for (name, bytes) in tree.files {
                fs::write(target.join(name), bytes).unwrap();
            }
            self.write_trust(&TrustFile::empty().with_install(install.clone()).unwrap());
            install
        }

        fn write_trust(&self, trust: &TrustFile) {
            fs::write(self.config.join(TRUST_FILE), trust.encode()).unwrap();
        }

        fn no_terminal(&self) -> String {
            let mut prompt = Prompt {
                calls: Vec::new(),
                answer: Err(ConfirmError::NoTerminal),
            };
            let mut out = Vec::new();
            self.propose(false)
                .unwrap()
                .run(&mut prompt, &mut out)
                .unwrap();
            assert!(prompt.calls.is_empty());
            String::from_utf8(out).unwrap()
        }

        fn failing_apply(&self) -> Stop {
            self.propose(false)
                .unwrap()
                .run(
                    &mut Prompt {
                        calls: Vec::new(),
                        answer: Ok(true),
                    },
                    &mut Vec::new(),
                )
                .unwrap_err()
        }
    }

    fn linear_definition(timeout: u64) -> Value {
        json!({
            "label": "linear", "transport": "http", "url": "https://mcp.linear.app/mcp",
            "bearer_env": "LINEAR_API_KEY", "timeout_ms": timeout, "ttl_ms": 0,
        })
    }

    const LINEAR_TOOLS: [&str; 3] = ["get_issue", "list_comments", "list_issues"];

    #[test]
    fn linear_2250_upgrade_replaces_exact_grants() {
        let scene = Scene::new(Starter::Linear);
        scene.legacy("1.0.0");
        let old = linear_definition(2250);
        let hash = settings::McpServer::parse(&old.to_string())
            .unwrap()
            .definition_hash;
        scene.write_settings(&json!({
            "version": 1,
            "mcp": {
                "servers": [old],
                "approvals": {"linear": {"hash": hash, "tools": ["get_issue", "extra-private-tool"]}}
            }
        }));
        let (review, _) = scene.apply();
        assert!(review.contains("1.0.0 -> 1.1.0 (update)"), "{review}");
        assert!(review.contains("timeout: 8000 ms"), "{review}");
        assert!(
            review.contains("previous extra tool grants discarded: 1"),
            "{review}"
        );
        assert!(!review.contains("extra-private-tool"), "{review}");
        let settings = scene.settings();
        let server = settings.mcp().server("linear").unwrap();
        assert_eq!(server.timeout_ms, 8000);
        assert_ne!(server.definition_hash, hash);
        assert_eq!(settings.mcp().effective_tools(server), LINEAR_TOOLS);
        assert!(review.contains(&server.definition_hash), "{review}");
    }

    fn approved_starter(starter: Starter) {
        let scene = Scene::new(starter);
        let resource = Resource::read_at(starter, &shipped()).unwrap();
        let original = resource.tree.files;
        let expected = resource.declarations.resolve(&scene.executables).unwrap();
        let (review, _) = scene.apply();
        let settings = scene.settings();
        assert_eq!(settings.entries().len(), expected.cli.len());
        assert_eq!(settings.approvals().len(), expected.cli.len());
        for (entry, raw) in expected.cli {
            assert!(
                review.contains(&format!(
                    "CLI {}: current absent; new definition; approve displayed hash",
                    entry.label
                )),
                "{review}"
            );
            assert!(
                review.contains(&display_entry(&entry, EntryState::Approved)),
                "{}",
                entry.label
            );
            assert_eq!(settings.entry(&entry.label), Some(&entry));
            assert_eq!(settings.state(&entry), EntryState::Approved);
            assert_eq!(settings.approvals()[&entry.label], entry.definition_hash);
            let bytes = fs::read(scene.config.join(SETTINGS_FILE)).unwrap();
            let persisted: Value = serde_json::from_slice(&bytes).unwrap();
            assert!(persisted["cli"].as_array().unwrap().contains(&raw));
        }
        assert_eq!(settings.mcp().servers().len(), expected.mcp.len());
        assert_eq!(settings.mcp().approvals().len(), expected.mcp.len());
        for (expected, raw, tools) in expected.mcp {
            let server = settings.mcp().server(&expected.label).unwrap();
            assert_eq!(server, &expected);
            assert_eq!(settings.mcp().effective_tools(server), tools);
            assert_eq!(
                settings.mcp().approvals()[&server.label].hash,
                server.definition_hash
            );
            assert!(review.contains(&format!(
                "MCP {}: current absent; new definition; approve displayed hash; proposed approved",
                server.label
            )));
            assert!(review.contains(&format!(
                "transport: http; endpoint: {}; bearer variable: {}",
                raw["url"].as_str().unwrap(),
                raw["bearer_env"].as_str().unwrap()
            )));
            assert!(review.contains(&format!(
                "timeout: {} ms; ttl: {} ms",
                expected.timeout_ms, expected.ttl_ms
            )));
            assert!(review.contains(&format!("definition hash: {}", expected.definition_hash)));
            assert!(review.contains(&format!("grant tools: {}", tools.join(", "))));
        }
        let trust = scene.trust();
        let [installed] = trust.plugins() else {
            panic!("expected just the starter")
        };
        assert_eq!(installed.scope, Scope::Host);
        assert!(trust.manifests().is_empty());
        assert!(trust.values().is_empty());
        assert_eq!(
            plugin_store::load(&scene.config, installed).unwrap().files,
            original
        );
        assert!(review.contains(&format!("Plugin hash: {}", installed.hash)));
    }

    #[test]
    fn github_review_and_effective_grants() {
        approved_starter(Starter::Github);
    }

    #[test]
    fn jira_review_and_effective_grants() {
        approved_starter(Starter::Jira);
    }

    #[test]
    fn linear_review_and_effective_grants() {
        approved_starter(Starter::Linear);
    }

    fn legacy_upgrade(starter: Starter, previous: &str, expected: &str) {
        let scene = Scene::new(starter);
        let old = scene.legacy(previous);
        let (review, out) = scene.apply();
        assert!(
            review.contains(&format!("{previous} -> {expected} (update)")),
            "{review}"
        );
        let trust = scene.trust();
        assert_eq!(trust.plugins().len(), 1);
        assert_eq!(trust.plugins()[0].release.to_string(), expected);
        assert_ne!(trust.plugins()[0].hash, old.hash);
        assert!(out.contains(&trust.plugins()[0].hash));
        assert!(
            scene.config.join(PLUGINS_DIR).join(old.hash).is_dir(),
            "setup must not collect unrelated store folders"
        );
    }

    #[test]
    fn legacy_github_release_upgrades() {
        legacy_upgrade(Starter::Github, "2.2.1", "2.5.0");
    }

    #[test]
    fn legacy_jira_release_upgrades() {
        legacy_upgrade(Starter::Jira, "2.1.0", "2.2.0");
    }

    #[test]
    fn legacy_linear_release_upgrades() {
        legacy_upgrade(Starter::Linear, "1.0.0", "1.1.0");
    }

    #[test]
    fn older_major_keeps_project_state() {
        let scene = Scene::new(Starter::Github);
        let old = scene.legacy("1.1.0");
        let workspace = scene._scratch.path().join("project/.workspace");
        fs::create_dir_all(&workspace).unwrap();
        let project = PluginInstall {
            scope: Scope::Project(workspace.parent().unwrap().to_string_lossy().into_owned()),
            ..old.clone()
        };
        let pin = workspace.join("plugins.lock.json");
        let original_pin =
            json!({"version": 1, "plugins": {"github": {"release": "1.1.0", "hash": old.hash}}})
                .to_string();
        fs::write(&pin, &original_pin).unwrap();
        let approval = ValueApproval {
            space: workspace.to_string_lossy().into_owned(),
            key: "github.repo".to_owned(),
            value: json!("acme/repo"),
            at_ms: 10,
        };
        scene.write_trust(
            &scene
                .trust()
                .with_install(project.clone())
                .unwrap()
                .with_value(approval.clone()),
        );
        scene.apply();
        let trust = scene.trust();
        assert!(trust.plugins().contains(&project));
        assert_eq!(trust.values(), &[approval]);
        assert!(!trust.plugins().contains(&old));
        assert_eq!(fs::read_to_string(pin).unwrap(), original_pin);
    }

    #[test]
    fn same_release_is_up_to_date_without_tty() {
        let scene = Scene::new(Starter::Linear);
        scene.apply();
        let dir = &scene.config;
        fs::remove_file(dir.join(TRUST_LOCK)).unwrap();
        fs::remove_file(settings_lock_path(&dir.join(SETTINGS_FILE))).unwrap();
        let trust = read_doc(dir, TRUST_FILE, TRUST_MAX_BYTES).unwrap();
        let settings = read_doc(dir, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
        let out = scene.no_terminal();
        assert!(out.starts_with("Up to date: linear 1.1.0"), "{out}");
        assert!(out.contains(&scene.trust().plugins()[0].hash));
        assert_eq!(trust, read_doc(dir, TRUST_FILE, TRUST_MAX_BYTES).unwrap());
        assert_eq!(
            settings,
            read_doc(dir, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap()
        );
        assert!(!dir.join(TRUST_LOCK).exists());
        assert!(!settings_lock_path(&dir.join(SETTINGS_FILE)).exists());
    }

    #[test]
    fn unchanged_revocations_and_tools_are_preserved() {
        let scene = Scene::new(Starter::Github);
        scene.apply();
        scene.update_settings(|settings| {
            settings["approvals"]
                .as_object_mut()
                .unwrap()
                .remove("github-issues");
        });
        let before = read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
        assert!(scene
            .no_terminal()
            .contains("combine approvals approve github-issues"));
        assert_eq!(
            before,
            read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap()
        );
        let scene = Scene::new(Starter::Linear);
        scene.apply();
        scene.update_settings(|settings| {
            settings["mcp"]["approvals"]["linear"]["tools"] = json!(["get_issue", "extra-tool"]);
        });
        let before = read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
        let out = scene.no_terminal();
        assert!(out.contains("combine approvals mcp approve-tool linear list_issues"));
        assert!(!out.contains("extra-tool"));
        assert_eq!(
            before,
            read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap()
        );
    }

    #[test]
    fn unchanged_mcp_grant_states() {
        for (hash_state, tools) in [
            ("missing", vec![]),
            ("stale", vec!["get_issue", "old-tool"]),
            ("approved", vec!["extra-tool", "get_issue"]),
        ] {
            let scene = Scene::new(Starter::Linear);
            scene.legacy("1.0.0");
            let raw = linear_definition(8000);
            let mut settings = json!({"version": 1, "mcp": {"servers": [raw]}});
            if hash_state != "missing" {
                let hash = if hash_state == "stale" {
                    "0".repeat(64)
                } else {
                    settings::McpServer::parse(&raw.to_string())
                        .unwrap()
                        .definition_hash
                };
                settings["mcp"]["approvals"]["linear"] = json!({"hash": hash, "tools": tools});
            }
            scene.write_settings(&settings);
            let before = read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
            let (review, out) = scene.apply();
            assert!(out.starts_with("Plugin installed/updated; source settings unchanged"));
            assert!(review.contains("unchanged definition; keep approval as is"));
            assert!(review.contains("tool list_comments: not approved; unchanged"));
            assert!(!review.contains("extra-tool") && !review.contains("old-tool"));
            assert_eq!(
                before,
                read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap()
            );
            let checked = scene.settings();
            let effective = checked
                .mcp()
                .effective_tools(checked.mcp().server("linear").unwrap());
            assert_eq!(
                effective,
                if hash_state == "approved" {
                    tools.as_slice()
                } else {
                    &[]
                }
            );
        }
    }

    #[test]
    fn mixed_cli_grants_and_orphans() {
        let scene = Scene::new(Starter::Github);
        scene.apply();
        let before = scene.settings();
        let trust = read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap();
        let stale = "a".repeat(64);
        scene.update_settings(|value| {
            let entries = value["cli"].as_array_mut().unwrap();
            entries[0]["args"]
                .as_array_mut()
                .unwrap()
                .push(json!("previous-private-command"));
            entries.retain(|entry| entry["label"] != "github-pr-diff");
            entries.insert(1, json!({"label": "unrelated", "program": "/bin/false"}));
            value["approvals"]["github-issues-assigned"] = json!(stale);
            value["approvals"]
                .as_object_mut()
                .unwrap()
                .remove("github-prs");
            value["approvals"]["unrelated-orphan"] = json!(stale);
        });
        let (review, out) = scene.apply();
        assert!(out.starts_with("Source settings updated; plugin already installed"));
        assert!(review.contains("CLI github-issues: current changed; replace definition"));
        assert!(review.contains(
            "CLI github-pr-diff: current absent (orphan approval inactive); new definition"
        ));
        assert!(!review.contains("previous-private-command"));
        assert_eq!(
            trust,
            read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap()
        );
        let after = scene.settings();
        assert_eq!(after.entries()[1].label, "unrelated");
        assert_eq!(after.entries().last().unwrap().label, "github-pr-diff");
        for label in ["github-issues", "github-pr-diff", "github-runs"] {
            assert_eq!(after.entry(label), before.entry(label));
            assert_eq!(
                after.state(after.entry(label).unwrap()),
                EntryState::Approved
            );
        }
        assert_eq!(after.approvals()["github-issues-assigned"], stale);
        assert!(!after.approvals().contains_key("github-prs"));
        assert_eq!(after.approvals()["unrelated-orphan"], stale);
    }

    #[test]
    fn refuses_conflicting_or_newer_install() {
        for (release, message) in [("1.1.0", "different hash"), ("1.1.1", "newer than shipped")] {
            let scene = Scene::new(Starter::Linear);
            scene.legacy(release);
            assert!(
                matches!(scene.propose(false), Err(Stop::Refused(text)) if text.contains(message))
            );
            assert!(!scene.config.join(TRUST_LOCK).exists());
            assert!(!scene.config.join(SETTINGS_FILE).exists());
        }
    }

    #[test]
    fn refuses_unusable_store() {
        let scene = Scene::new(Starter::Linear);
        scene.apply();
        let install = &scene.trust().plugins()[0].clone();
        fs::remove_file(
            scene
                .config
                .join(PLUGINS_DIR)
                .join(&install.hash)
                .join("sources.json"),
        )
        .unwrap();
        assert!(
            matches!(scene.propose(false), Err(Stop::Refused(text)) if text.contains("combine plugin install"))
        );

        let scene = Scene::new(Starter::Linear);
        let hash = scene.propose(false).unwrap().record.hash;
        let bad = scene.config.join(PLUGINS_DIR).join(hash);
        fs::create_dir_all(&bad).unwrap();
        fs::write(bad.join("sentinel"), b"not a store").unwrap();
        assert!(
            matches!(scene.propose(false), Err(Stop::Refused(text)) if text.contains("unusable plugin store"))
        );
        assert_eq!(fs::read(bad.join("sentinel")).unwrap(), b"not a store");
    }

    #[test]
    fn starter_inventory_admission() {
        let scene = Scene::new(Starter::Linear);
        let dir = scene._scratch.path().join(RESOURCE_DIR);
        let linear = dir.join("linear");
        fs::create_dir_all(&linear).unwrap();
        let retained = Resource::read_at(Starter::Linear, &shipped()).unwrap().tree;
        for (name, bytes) in &retained.files {
            fs::write(linear.join(name), bytes).unwrap();
        }
        let admit = || Resource::read_at(Starter::Linear, &dir);
        assert!(admit().is_ok());
        for name in [".hidden", "another-file"] {
            let path = linear.join(name);
            fs::write(&path, b"extra").unwrap();
            assert!(admit().is_err());
            fs::remove_file(path).unwrap();
        }
        let sidecar = linear.join("sources.json");
        let bytes = fs::read(&sidecar).unwrap();
        fs::remove_file(&sidecar).unwrap();
        assert!(admit().is_err());
        symlink(shipped().join("linear/sources.json"), &sidecar).unwrap();
        assert!(admit().is_err());
        fs::remove_file(&sidecar).unwrap();
        fs::create_dir(&sidecar).unwrap();
        assert!(admit().is_err());
        fs::remove_dir(&sidecar).unwrap();
        let mut changed: Value = serde_json::from_slice(&bytes).unwrap();
        changed["mcp"][0]["server"]["timeout_ms"] = json!(2250);
        fs::write(&sidecar, changed.to_string()).unwrap();
        assert!(matches!(admit(), Err(Stop::Failed(text)) if text.contains("tree hash")));
        fs::write(&sidecar, bytes).unwrap();
        let manifest = linear.join("plugin.json");
        let mut data: Value = serde_json::from_slice(&fs::read(&manifest).unwrap()).unwrap();
        data["release"] = json!("1.0.0");
        fs::write(&manifest, data.to_string()).unwrap();
        assert!(admit().is_err());
        fs::copy(shipped().join("linear/plugin.json"), &manifest).unwrap();
        assert!(admit().is_ok());
        let saved = dir.join("saved");
        fs::rename(&linear, &saved).unwrap();
        symlink(&saved, &linear).unwrap();
        assert!(admit().is_err());
        let alias = scene._scratch.path().join("alias");
        symlink(&dir, &alias).unwrap();
        assert!(Resource::read_at(Starter::Linear, &alias).is_err());
    }

    #[test]
    fn strict_sidecar_admission() {
        let paths = BTreeMap::from([
            (Program::Gh, "/example/gh".to_owned()),
            (Program::Acli, "/example/acli".to_owned()),
        ]);
        let admit = |starter, bytes: &[u8]| {
            let manifest = Resource::read_at(starter, &shipped())
                .unwrap()
                .checked
                .manifest;
            Declarations::parse(bytes, &manifest).and_then(|declared| declared.resolve(&paths))
        };
        let jira = fs::read(shipped().join("jira/sources.json")).unwrap();
        assert!(admit(Starter::Jira, &jira).is_ok());
        let strict_cases = [
            r#"{"version":1,"version":1,"cli":[],"mcp":[]}"#.to_owned(),
            r#"{"version":1,"cli":[]}"#.to_owned(),
            r#"{"version":1,"cli":[],"mcp":[],"approvals":{}}"#.to_owned(),
            format!(
                r#"{{"version":1,"cli":{}0{},"mcp":[]}}"#,
                "[".repeat(32),
                "]".repeat(32)
            ),
            " ".repeat(64 * 1024 + 1),
        ];
        for input in strict_cases {
            assert!(
                admit(Starter::Jira, input.as_bytes()).is_err(),
                "accepted {input:.250}"
            );
        }
        let original: Value = serde_json::from_slice(&jira).unwrap();
        let invalid_cli: &[fn(&mut Value)] = &[
            |v| v["version"] = json!(2),
            |v| v["cli"][0]["program"] = json!("/usr/bin/acli"),
            |v| v["cli"][0]["env"] = json!({"X": "literal"}),
            |v| v["cli"][0]["mode"] = json!("stream"),
            |v| v["cli"][0]["output"] = Value::Null,
            |v| v["cli"][0]["timeout_ms"] = json!(30_001),
            |v| v["cli"][0]["slots"]["jql"]["values"] = json!(["raw"]),
            |v| v["cli"][0]["slots"]["jql"] = json!(["string", ".+"]),
            |v| v["cli"][0]["args"][4] = json!("--jql={jql}"),
            |v| {
                v["cli"][0]
                    .as_object_mut()
                    .unwrap()
                    .retain(|key, _| key != "args")
            },
            |v| v["cli"][1]["not_found"]["check"] = json!("unrelated-host-label"),
            |v| v["cli"][1]["not_found"]["check"] = json!("jira-issue-detail"),
            |v| v["cli"][1]["not_found"]["check"] = json!("jira-issues"),
            |v| v["cli"][1]["not_found"]["status"] = json!(0),
            |v| v["cli"][1]["not_found"] = json!([1, "jira-auth-status"]),
            |v| v["cli"][3]["label"] = json!("jira-issues"),
        ];
        for edit in invalid_cli {
            let mut candidate = original.clone();
            edit(&mut candidate);
            assert!(
                admit(Starter::Jira, candidate.to_string().as_bytes()).is_err(),
                "accepted {candidate}"
            );
        }
        let linear = fs::read(shipped().join("linear/sources.json")).unwrap();
        assert!(admit(Starter::Linear, &linear).is_ok());
        let original: Value = serde_json::from_slice(&linear).unwrap();
        let invalid_mcp: &[fn(&mut Value)] = &[
            |v| v["mcp"][0]["server"]["transport"] = json!("stdio"),
            |v| v["mcp"][0]["server"]["headers"] = json!({}),
            |v| v["mcp"][0]["server"]["bearer_env"] = json!("literal secret"),
            |v| v["mcp"][0]["server"]["url"] = json!("http://mcp.linear.app/mcp"),
            |v| v["mcp"][0]["server"]["ttl_ms"] = Value::Null,
            |v| {
                v["mcp"][0]["server"]
                    .as_object_mut()
                    .unwrap()
                    .retain(|key, _| key != "ttl_ms")
            },
            |v| v["mcp"][0]["tools"] = json!([]),
            |v| v["mcp"][0]["tools"][1] = json!("exact-but-not-in-manifest"),
            |v| v["mcp"][0]["tools"][1] = v["mcp"][0]["tools"][0].clone(),
        ];
        for edit in invalid_mcp {
            let mut candidate = original.clone();
            edit(&mut candidate);
            assert!(
                admit(Starter::Linear, candidate.to_string().as_bytes()).is_err(),
                "accepted {candidate}"
            );
        }
    }

    #[test]
    fn platform_candidates_and_missing_tools() {
        assert_eq!(
            platform_dirs(Platform::MacArm, |_| panic!("native arm doesn't probe")),
            ["/opt/homebrew/bin"]
        );
        assert_eq!(
            platform_dirs(Platform::Linux, |_| panic!("Linux doesn't probe")),
            ["/usr/bin", "/usr/local/bin"]
        );

        let scratch = ShortTempDir::new();
        let arm_bin = scratch.path().join("opt/homebrew/bin");
        let x86_dirs = || {
            platform_dirs(Platform::MacX86, |path| {
                assert_eq!(path, Path::new("/opt/homebrew/bin"));
                fs::metadata(&arm_bin)
            })
        };
        fs::create_dir_all(arm_bin.parent().unwrap()).unwrap();
        assert_eq!(x86_dirs(), ["/usr/local/bin"]);
        fs::write(&arm_bin, b"not a directory").unwrap();
        assert_eq!(x86_dirs(), ["/usr/local/bin"]);
        fs::remove_file(&arm_bin).unwrap();
        fs::create_dir(&arm_bin).unwrap();
        assert_eq!(x86_dirs(), ["/opt/homebrew/bin"]);

        let first = scratch.path().join("first");
        let second = scratch.path().join("second");
        fs::create_dir(&first).unwrap();
        fs::create_dir(&second).unwrap();
        let dirs = [first.to_str().unwrap(), second.to_str().unwrap()];
        let candidates = BTreeSet::from([Program::Gh, Program::Acli]);
        let refusing = || resolve_programs(candidates.clone(), &dirs);
        assert!(
            matches!(refusing(), Err(Stop::Refused(message)) if message.contains("gh auth login") && message.contains("acli jira auth login") && dirs.iter().all(|d| message.contains(d)))
        );
        fs::write(first.join("gh"), b"not executable").unwrap();
        fs::create_dir(first.join("acli")).unwrap();
        assert!(refusing().is_err());
        fs::write(second.join("gh"), b"not launched").unwrap();
        fs::set_permissions(second.join("gh"), fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(refusing(), Err(Stop::Refused(message)) if message.contains("acli jira auth login") && !message.contains("gh auth login"))
        );
        symlink(second.join("gh"), second.join("acli")).unwrap();
        assert_eq!(
            refusing().unwrap()[&Program::Gh],
            second.join("gh").to_str().unwrap()
        );
        fs::remove_file(first.join("gh")).unwrap();
        symlink(second.join("gh"), first.join("gh")).unwrap();
        let found = refusing().unwrap();
        assert_eq!(found[&Program::Gh], first.join("gh").to_str().unwrap());
        assert_eq!(found[&Program::Acli], second.join("acli").to_str().unwrap());
        fs::remove_file(second.join("gh")).unwrap();
        assert!(
            matches!(refusing(), Err(Stop::Refused(message)) if message.contains("gh auth login"))
        );
    }

    #[test]
    fn unavailable_executable_precedes_noop() {
        let scene = Scene::new(Starter::Jira);
        scene.apply();
        let path = Path::new(&scene.executables[&Program::Acli]);
        fs::remove_file(path).unwrap();
        let dirs = [path.parent().unwrap().to_str().unwrap()];
        let resource = Resource::read_at(scene.starter, &shipped()).unwrap();
        assert!(matches!(
            prepare(scene.starter, &scene.config, resource, false, || Ok(&dirs)),
            Err(Stop::Refused(message)) if message.contains("missing executable prerequisites") && message.contains("acli")
        ));
    }

    #[test]
    fn selected_executable_disappears_without_substitution() {
        let scene = Scene::new(Starter::Github);
        let alternative = scene._scratch.path().join("alternative");
        fs::create_dir(&alternative).unwrap();
        let preferred = Path::new(&scene.executables[&Program::Gh]);
        fs::copy(preferred, alternative.join("gh")).unwrap();
        let dirs = [
            preferred.parent().unwrap().to_str().unwrap(),
            alternative.to_str().unwrap(),
        ];
        let resource = Resource::read_at(scene.starter, &shipped()).unwrap();
        let proposal =
            prepare(scene.starter, &scene.config, resource, false, || Ok(&dirs)).unwrap();
        assert!(proposal.review.contains(preferred.to_str().unwrap()));
        assert!(!proposal.review.contains(alternative.to_str().unwrap()));
        fs::remove_file(preferred).unwrap();
        assert!(
            matches!(proposal.commit(&mut Progress::default()), Err(Stop::Refused(message)) if message.contains("no longer available"))
        );
        assert!(!scene.config.join(TRUST_FILE).exists());
        assert!(!scene.config.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn review_is_complete_and_redacts_old_payloads() {
        let scene = Scene::new(Starter::Linear);
        let raw = json!({
            "label":"linear", "transport":"stdio", "program":"/old-private-command",
            "cwd":"/old-private-cwd", "args":["old-private-argument"], "env":{"TOKEN":"old-private-key"}
        });
        let hash = settings::McpServer::parse(&raw.to_string())
            .unwrap()
            .definition_hash;
        scene.write_settings(&json!({
            "version": 1,
            "mcp": {"servers":[raw], "approvals":{"linear":{"hash":hash,"tools":["old-private-tool"]}}},
        }));
        let compact = scene.propose(false).unwrap().review;
        let detailed = scene.propose(true).unwrap().review;
        assert!(!compact.contains("sources.json"));
        assert!(detailed.contains("sources.json"));
        for view in [compact, detailed] {
            for required in [
                "Config",
                "Plugin hash:",
                "Linear issues",
                "current approved",
                "replace definition",
                "proposed approved",
                "transport: http",
                "https://mcp.linear.app/mcp",
                "LINEAR_API_KEY",
                "8000 ms",
                "ttl: 0 ms",
                "grant tools: get_issue, list_comments, list_issues",
                "previous extra tool grants discarded: 1",
            ] {
                assert!(
                    view.to_ascii_lowercase()
                        .contains(&required.to_ascii_lowercase()),
                    "missing {required} in {view}"
                );
            }
            assert!(!view.contains("old-private"));
        }
    }

    #[test]
    fn invalid_host_settings_are_never_overwritten() {
        let scene = Scene::new(Starter::Linear);
        fs::create_dir(&scene.config).unwrap();
        let path = scene.config.join(SETTINGS_FILE);
        for input in [
            b"{malformed".as_slice(),
            b"{\"version\":2}",
            &vec![b' '; SETTINGS_MAX_BYTES + 1],
        ] {
            fs::write(&path, input).unwrap();
            assert!(
                matches!(scene.propose(false), Err(Stop::Failed(message)) if message.contains(SETTINGS_FILE))
            );
            assert_eq!(fs::read(&path).unwrap(), input);
            assert!(!scene.config.join(TRUST_LOCK).exists());
        }
    }

    #[test]
    fn raced_host_documents_are_not_overwritten() {
        for name in [TRUST_FILE, SETTINGS_FILE] {
            for existed in [false, true] {
                let scene = Scene::new(Starter::Linear);
                fs::create_dir(&scene.config).unwrap();
                let path = scene.config.join(name);
                if existed {
                    fs::write(&path, b"{\"version\":1}").unwrap();
                }
                let proposal = scene.propose(false).unwrap();
                let edited = path.clone();
                let _hook = inject(move |at| {
                    if at == Phase::TrustRename {
                        fs::write(&edited, b"competing edit")?;
                    }
                    Ok(())
                });
                let mut progress = Progress::default();
                assert!(
                    matches!(proposal.commit(&mut progress), Err(Stop::Refused(message)) if message.contains(name) && message.contains("changed"))
                );
                assert_eq!(fs::read(path).unwrap(), b"competing edit");
                let other = if name == TRUST_FILE {
                    SETTINGS_FILE
                } else {
                    TRUST_FILE
                };
                assert!(!scene.config.join(other).exists());
            }
        }
    }

    #[test]
    fn config_paths_and_staging_ownership() {
        let scene = Scene::new(Starter::Linear);
        let real = &scene.config;
        let alias = scene._scratch.path().join("alias");
        fs::create_dir(real).unwrap();
        symlink(real, &alias).unwrap();
        let pin = Config::pin(&alias).unwrap();
        assert_eq!(pin.path(), Config::pin(real).unwrap().path());
        let pending = Config::pin(&alias.join("nested/child")).unwrap();
        let made = pending.materialize().unwrap();
        assert_eq!(
            fs::metadata(made.path()).unwrap().permissions().mode() & 0o777,
            0o700
        );
        let competing = alias.join("competing");
        let missing = Config::pin(&competing).unwrap();
        fs::create_dir(&competing).unwrap();
        assert!(missing.materialize().is_err());
        fs::remove_file(&alias).unwrap();
        symlink(real.join("missing"), &alias).unwrap();
        assert!(pin.materialize().is_err());
        assert!(Config::pin(&alias.join("under-dangling")).is_err());
        assert!(Config::pin(&real.join("missing/../unresolved")).is_err());

        let sentinel = real.join("sentinel");
        fs::write(&sentinel, b"keep me").unwrap();
        for leaf in [
            TRUST_LOCK,
            ".settings.json.lock",
            TRUST_FILE,
            SETTINGS_FILE,
            PLUGINS_DIR,
        ] {
            let bad = real.join(leaf);
            symlink(&sentinel, &bad).unwrap();
            assert!(scene.propose(false).is_err(), "{leaf} was followed");
            fs::remove_file(bad).unwrap();
            assert_eq!(fs::read(&sentinel).unwrap(), b"keep me");
        }
        for name in [TRUST_FILE, SETTINGS_FILE] {
            let preexisting = real.join(format!(".{name}.{}.tmp", std::process::id()));
            fs::write(&preexisting, b"do not unlink").unwrap();
            assert!(
                matches!(scene.failing_apply(), Stop::Failed(message) if message.contains("not committed"))
            );
            assert_eq!(fs::read(&preexisting).unwrap(), b"do not unlink");
            fs::remove_file(preexisting).unwrap();
        }
        assert!(!real.join(TRUST_FILE).exists());
        assert!(!real.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn commit_actions_publish_only_needed_documents() {
        let scene = Scene::new(Starter::Linear);
        assert!(scene
            .apply()
            .1
            .starts_with("Plugin installed/updated; source settings updated"));
        let original = read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
        scene.legacy("1.0.0");
        assert!(scene
            .apply()
            .1
            .starts_with("Plugin installed/updated; source settings unchanged"));
        assert_eq!(
            read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap(),
            original
        );
        let trust = read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap();
        scene.update_settings(|settings| settings["mcp"]["servers"][0]["timeout_ms"] = json!(2250));
        assert!(scene
            .apply()
            .1
            .starts_with("Source settings updated; plugin already installed"));
        assert_eq!(
            read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap(),
            trust
        );
        assert!(scene.no_terminal().starts_with("Up to date"));
    }

    #[test]
    fn edited_document_stages_do_not_publish() {
        for (phase, name, installed) in [
            (Phase::TrustRename, TRUST_FILE, false),
            (Phase::SettingsRename, SETTINGS_FILE, true),
        ] {
            let scene = Scene::new(Starter::Linear);
            let legacy = scene.legacy("1.0.0");
            scene.write_settings(&json!({"version": 1}));
            let settings = read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
            let stage = scene
                .config
                .join(format!(".{name}.{}.tmp", std::process::id()));
            let edit = stage.clone();
            let _hook = inject(move |at| {
                if at == phase {
                    let before = files::regular(&edit)?;
                    let mut bytes = fs::read(&edit)?;
                    let byte = bytes.iter_mut().find(|byte| **byte == b'1').unwrap();
                    *byte = b'2';
                    fs::write(&edit, bytes)?;
                    assert!(before.is_some() && files::regular(&edit)? == before);
                }
                Ok(())
            });
            let mut prompt = Prompt {
                calls: Vec::new(),
                answer: Ok(true),
            };
            let result = scene
                .propose(false)
                .unwrap()
                .run(&mut prompt, &mut Vec::new());
            let expected = if installed {
                "Plugin installed/updated; source settings were not changed"
            } else {
                "Plugin install was not committed"
            };
            assert!(
                matches!(&result, Err(Stop::Refused(message)) if message.starts_with(expected)
                    && message.contains(name) && message.contains("path or contents changed")),
                "expected refusal for edited {name} stage, got {result:?}",
            );
            assert_eq!(prompt.calls.len(), 1);
            assert_eq!(
                read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap(),
                settings
            );
            assert!(!stage.exists(), "the edited stage still belongs to setup");
            assert!(scene.settings().mcp().approvals().is_empty());
            let trust = scene.trust();
            if installed {
                assert_eq!(trust.plugins()[0].release, Release::parse("1.1.0").unwrap());
            } else {
                assert_eq!(trust.plugins(), &[legacy]);
            }
        }
    }

    #[test]
    fn replaced_document_stage_is_not_unlinked() {
        let scene = Scene::new(Starter::Linear);
        let legacy = scene.legacy("1.0.0");
        let stage = scene
            .config
            .join(format!(".{TRUST_FILE}.{}.tmp", std::process::id()));
        let moved = scene.config.join("moved-stage");
        let replacement = stage.clone();
        let saved = moved.clone();
        let _hook = inject(move |at| {
            if at == Phase::TrustRename {
                fs::rename(&replacement, &saved)?;
                fs::copy(&saved, &replacement)?;
            }
            Ok(())
        });
        assert!(matches!(
            scene.failing_apply(),
            Stop::Refused(message) if message.contains("Plugin install was not committed")
                && message.contains("path or contents changed")
        ));
        assert_eq!(fs::read(stage).unwrap(), fs::read(moved).unwrap());
        assert_eq!(scene.trust().plugins(), &[legacy]);
        assert!(!scene.config.join(SETTINGS_FILE).exists());
    }

    #[test]
    fn follow_up_commands_keep_the_selected_config() {
        let guidance = "reuse the same --config argument";
        for starter in [Starter::Github, Starter::Linear] {
            let mut scene = Scene::new(starter);
            let home = scene._scratch.path().join("home");
            fs::create_dir(&home).unwrap();
            let custom = scene.config.join("other host/daemon override.json");
            scene.config = super::super::trust_dir_path(Some(custom), Some(&home)).unwrap();
            scene.apply();
            scene.update_settings(|settings| match starter {
                Starter::Github => {
                    settings["approvals"]
                        .as_object_mut()
                        .unwrap()
                        .remove("github-issues");
                }
                Starter::Linear => {
                    settings["mcp"]["approvals"]
                        .as_object_mut()
                        .unwrap()
                        .remove("linear");
                }
                _ => unreachable!(),
            });
            let out = scene.no_terminal();
            match starter {
                Starter::Github => assert!(out.contains("combine approvals approve github-issues")),
                Starter::Linear => {
                    assert!(out.contains("combine approvals mcp approve linear"));
                    assert!(out.contains("combine approvals mcp approve-tool linear list_issues"));
                }
                _ => unreachable!(),
            }
            assert!(out.contains(guidance), "{out}");

            let hash = scene.trust().plugins()[0].hash.clone();
            fs::remove_file(
                scene
                    .config
                    .join(PLUGINS_DIR)
                    .join(hash)
                    .join("sources.json"),
            )
            .unwrap();
            let mut err = Vec::new();
            assert_eq!(report_result(scene.propose(false).map(drop), &mut err), 1);
            let err = String::from_utf8(err).unwrap();
            assert!(
                err.contains("repair with combine plugin install") && err.contains(guidance),
                "{err}"
            );
            assert_eq!(fs::read_dir(home).unwrap().count(), 0);
        }
    }

    #[test]
    fn store_preflight_distinguishes_io_from_damage() {
        for read in [Phase::ReadExistingStore, Phase::ReadTreeFile] {
            let scene = Scene::new(Starter::Linear);
            let hash = if read == Phase::ReadExistingStore {
                scene.legacy("1.0.0").hash
            } else {
                // A good but unreferenced target reaches the candidate check independently
                // of the existing-install loader.
                let hash = scene.propose(false).unwrap().record.hash;
                let _hook = fault(Phase::TrustRename);
                assert!(
                    matches!(scene.failing_apply(), Stop::Failed(message) if message.contains("complete unreferenced store"))
                );
                hash
            };
            let resource = Resource::read_at(scene.starter, &shipped()).unwrap();
            let hook = inject(move |phase| {
                if phase == read {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            let outcome = Proposal::build(
                scene.starter,
                &scene.config,
                resource,
                BTreeMap::new(),
                false,
            );
            let mut err = Vec::new();
            assert_eq!(report_result(outcome.map(drop), &mut err), 2);
            let err = String::from_utf8(err).unwrap();
            assert!(
                err.contains("permission denied") && !err.contains("repair with"),
                "{err}"
            );
            drop(hook);

            let missing = scene.config.join(PLUGINS_DIR).join(hash).join("README.md");
            fs::remove_file(missing).unwrap();
            let mut err = Vec::new();
            assert_eq!(report_result(scene.propose(false).map(drop), &mut err), 1);
            assert!(String::from_utf8(err)
                .unwrap()
                .contains("repair with combine plugin install"));
            assert!(!scene.config.join(SETTINGS_FILE).exists());
        }
    }

    #[test]
    fn store_io_during_commit_preserves_partial_result() {
        for (arm, read, installed) in [
            (Phase::SettingsStage, Phase::ReadExistingStore, false),
            (Phase::SettingsRename, Phase::ReadTreeFile, true),
        ] {
            let scene = Scene::new(Starter::Linear);
            let legacy = scene.legacy("1.0.0");
            let proposal = scene.propose(false).unwrap();
            let mut armed = false;
            let _hook = inject(move |at| {
                armed |= at == arm;
                if armed && at == read {
                    Err(io::ErrorKind::PermissionDenied.into())
                } else {
                    Ok(())
                }
            });
            let mut prompt = Prompt {
                calls: Vec::new(),
                answer: Ok(true),
            };
            let result = proposal.run(&mut prompt, &mut Vec::new());
            let mut err = Vec::new();
            assert_eq!(report_result(result, &mut err), 2);
            let err = String::from_utf8(err).unwrap();
            let expected = if installed {
                "Plugin installed/updated; source settings were not changed"
            } else {
                "Plugin install was not committed"
            };
            assert!(
                err.contains(expected) && err.contains("permission denied"),
                "{err}"
            );
            assert_eq!(prompt.calls.len(), 1);
            assert!(!scene.config.join(SETTINGS_FILE).exists());
            if installed {
                assert_eq!(
                    scene.trust().plugins()[0].release,
                    Release::parse("1.1.0").unwrap()
                );
            } else {
                assert_eq!(scene.trust().plugins(), &[legacy]);
            }
        }
    }

    #[test]
    fn install_failure_phases() {
        for (at, published, installed) in [
            (Phase::TrustStage, false, false),
            (Phase::SettingsStage, false, false),
            (Phase::StorePublish, false, false),
            (Phase::StoreSync, true, false),
            (Phase::TrustRename, true, false),
            (Phase::TrustSync, true, true),
        ] {
            let scene = Scene::new(Starter::Linear);
            let record = scene.propose(false).unwrap().record;
            let _hook = fault(at);
            let Stop::Failed(message) = scene.failing_apply() else {
                panic!("expected I/O failure at {at:?}")
            };
            assert!(
                message.contains("source settings were not changed"),
                "{message}"
            );
            if installed {
                assert!(
                    message.contains("visible but durability is uncertain"),
                    "{message}"
                );
                assert_eq!(scene.trust().plugins()[0].hash, record.hash);
            } else {
                assert!(
                    message.contains("Plugin install was not committed"),
                    "{message}"
                );
                assert_eq!(message.contains("complete unreferenced store"), published);
                assert!(!scene.config.join(TRUST_FILE).exists());
            }
            assert_eq!(
                scene.config.join(PLUGINS_DIR).join(record.hash).exists(),
                published
            );
            assert!(!scene.config.join(SETTINGS_FILE).exists());
        }
    }

    #[test]
    fn orphan_store_is_reused_on_retry() {
        let scene = Scene::new(Starter::Linear);
        let record = scene.propose(false).unwrap().record;
        let _hook = fault(Phase::TrustRename);
        assert!(
            matches!(scene.failing_apply(), Stop::Failed(message) if message.contains("complete unreferenced store"))
        );
        drop(_hook);
        let path = scene.config.join(PLUGINS_DIR).join(&record.hash);
        let before = files::directory(&path).unwrap().unwrap();
        let _hook = fault(Phase::StorePublish);
        scene.apply();
        assert_eq!(files::directory(&path).unwrap(), Some(before));
    }

    #[test]
    fn settings_failure_phases() {
        for at in [
            Phase::SettingsStage,
            Phase::SettingsRename,
            Phase::SettingsSync,
        ] {
            for install in [false, true] {
                let scene = Scene::new(Starter::Linear);
                if !install {
                    scene.apply();
                    scene.update_settings(|value| {
                        value["mcp"]["servers"][0]["timeout_ms"] = json!(2250)
                    });
                }
                let old_trust = read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap();
                let old_settings =
                    read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap();
                let _hook = fault(at);
                let Stop::Failed(message) = scene.failing_apply() else {
                    panic!("expected I/O failure at {at:?}")
                };
                if at == Phase::SettingsSync {
                    assert!(
                        message.contains("grants may already be active"),
                        "{message}"
                    );
                    let settings = scene.settings();
                    let server = settings.mcp().server("linear").unwrap();
                    assert_eq!(settings.mcp().effective_tools(server), LINEAR_TOOLS);
                } else {
                    assert_eq!(
                        read_doc(&scene.config, SETTINGS_FILE, SETTINGS_MAX_BYTES).unwrap(),
                        old_settings
                    );
                    let expected = match (install, at) {
                        (false, _) => {
                            "Source settings were not changed; existing plugin was not changed"
                        }
                        (true, Phase::SettingsStage) => "Plugin install was not committed",
                        (true, _) => "Plugin installed/updated; source settings were not changed",
                    };
                    assert!(message.starts_with(expected), "{message}");
                }
                if install && at != Phase::SettingsStage {
                    assert_eq!(scene.trust().plugins().len(), 1);
                } else {
                    assert_eq!(
                        read_doc(&scene.config, TRUST_FILE, TRUST_MAX_BYTES).unwrap(),
                        old_trust
                    );
                }
            }
        }
        let scene = Scene::new(Starter::Linear);
        let path = scene.config.join(SETTINGS_FILE);
        let competing = path.clone();
        let _hook = inject(move |at| {
            if at == Phase::SettingsRename {
                fs::write(&competing, b"{\"version\":1}")?;
            }
            Ok(())
        });
        assert!(matches!(
            scene.failing_apply(),
            Stop::Refused(message) if message.starts_with("Plugin installed/updated; source settings were not changed")
                && message.contains("settings.json changed"),
        ));
        assert_eq!(scene.trust().plugins().len(), 1);
        assert_eq!(fs::read(path).unwrap(), b"{\"version\":1}");
    }

    #[test]
    fn partial_install_retry_preserves_revocations() {
        let scene = Scene::new(Starter::Jira);
        scene.apply();
        scene.legacy("2.1.0");
        scene.update_settings(|value| {
            let approvals = value["approvals"].as_object_mut().unwrap();
            approvals.remove("jira-issues");
            value["cli"][3]["args"]
                .as_array_mut()
                .unwrap()
                .push(json!("old"));
        });
        let _hook = fault(Phase::SettingsRename);
        assert!(
            matches!(scene.failing_apply(), Stop::Failed(message) if message.contains("Plugin installed/updated; source settings were not changed"))
        );
        drop(_hook);
        let (_, out) = scene.apply();
        assert!(out.starts_with("Source settings updated; plugin already installed"));
        let settings = scene.settings();
        assert_eq!(
            settings.state(settings.entry("jira-issues").unwrap()),
            EntryState::Pending
        );
        assert_eq!(
            settings.state(settings.entry("jira-pr-view").unwrap()),
            EntryState::Approved
        );
    }

    /// What the app's helper answers for `action`, with the shipped starters.
    fn helper_outcome(config: &Path, action: Value) -> Value {
        let request = json!({ "version": combine_protocol::PROTOCOL_VERSION, "action": action });
        let paths = super::super::helper::Paths {
            trust_dir: config,
            starters: &shipped(),
            program_dirs: &[],
        };
        let reply = super::super::helper::answer(request.to_string().as_bytes(), &paths).unwrap();
        serde_json::from_slice(&reply).unwrap()
    }

    #[test]
    fn helper_reports_a_partial_commit() {
        let of = json!({ "type": "starter", "target": { "name": "linear", "scope": { "type": "host" } } });
        for (at, plugin, sources, message) in [
            (Phase::TrustRename, false, false, "couldn't write its files"),
            (
                Phase::TrustSync,
                true,
                false,
                "couldn't confirm it is saved to disk",
            ),
            (
                Phase::SettingsRename,
                true,
                false,
                "but its sources weren't approved.",
            ),
            (
                Phase::SettingsSync,
                true,
                true,
                "linear 1.1.0 was installed. The sources were saved and may already be approved",
            ),
        ] {
            let scene = Scene::new(Starter::Linear);
            let preview = helper_outcome(&scene.config, json!({ "type": "preview", "of": of }));
            let digest = preview["digest"].clone();
            let _fault = fault(at);
            let reply = helper_outcome(
                &scene.config,
                json!({ "type": "commit", "of": of, "digest": digest }),
            );
            let outcome = &reply["outcome"];
            assert!(
                outcome["message"].as_str().unwrap().contains(message),
                "{at:?}: {outcome}"
            );
            assert_eq!(scene.config.join(TRUST_FILE).exists(), plugin, "{at:?}");
            assert_eq!(scene.config.join(SETTINGS_FILE).exists(), sources, "{at:?}");
            if plugin {
                assert_eq!(outcome["type"], "partial", "{at:?}: {outcome}");
                assert_eq!(outcome["plugin_changed"], true, "{at:?}");
                assert_eq!(outcome["sources_changed"], sources, "{at:?}");
            } else {
                assert_eq!(outcome["type"], "refused", "{at:?}: {outcome}");
                assert_eq!(outcome["code"], "refused", "{at:?}");
            }
        }
    }

    /// With the plugin installed already, only the sources are written.
    #[test]
    fn helper_claims_no_install_when_only_the_sources_were_written() {
        let of = json!({ "type": "starter", "target": { "name": "linear", "scope": { "type": "host" } } });
        let scene = Scene::new(Starter::Linear);
        let commit = || {
            let preview = helper_outcome(&scene.config, json!({ "type": "preview", "of": of }));
            let digest = preview["digest"].clone();
            let commit = json!({ "type": "commit", "of": of, "digest": digest });
            helper_outcome(&scene.config, commit)["outcome"].clone()
        };
        assert_eq!(commit()["type"], "done");
        fs::remove_file(scene.config.join(SETTINGS_FILE)).unwrap();
        let _fault = fault(Phase::SettingsSync);
        let outcome = commit();
        assert_eq!(outcome["plugin_changed"], false, "{outcome}");
        assert!(
            outcome["message"]
                .as_str()
                .unwrap()
                .starts_with("The sources were saved"),
            "{outcome}"
        );
    }
}

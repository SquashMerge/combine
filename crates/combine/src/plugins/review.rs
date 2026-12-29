//! What a user is shown before confirming a plugin change, computed as the wire's
//! [`PluginReview`] so that the terminal and the app show the same review, and the terminal's
//! summary of it. A source is shown as `combine approvals` shows it, without the values of its
//! environment, of which only the names are listed.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::path::Path;

use combine_protocol::{
    FileChange, InstallAction, KeptSources, PluginHome, PluginReview, PluginTarget, RemovedSource,
    ReviewFile, ReviewNote, ReviewPanel, SourceKind, SourceReview, SourceState, ToolReview,
};

use super::{Checked, Installed, Tree};
use crate::approvals::{
    command_line, detail_lines, mcp_command_line, mcp_detail_lines, quote_word,
};
use crate::execution_manifest::PAGE_LINE;
use crate::host_files;
use crate::kinds::Kind;
use crate::plugin_manifest::PluginManifest;
use crate::settings::{
    self, Entry, EntryState, McpLaunch, McpServer, Settings, SETTINGS_MAX_BYTES,
};
use crate::trust_file::{PluginInstall, Scope};

const SETTINGS_FILE: &str = "settings.json";

/// The settings.json beside trust.json, empty when there is none, or `None` when it can't be
/// read or isn't valid.
pub(super) fn read_settings(trust_dir: &Path) -> Option<Settings> {
    match host_files::read_bytes(&trust_dir.join(SETTINGS_FILE), SETTINGS_MAX_BYTES).ok()? {
        None => Some(Settings::empty()),
        Some(bytes) => settings::parse(std::str::from_utf8(&bytes).ok()?).ok(),
    }
}

pub(super) fn target(name: &str, scope: &Scope) -> PluginTarget {
    PluginTarget {
        name: name.to_owned(),
        scope: match scope {
            Scope::Host => PluginHome::Host {},
            Scope::Project(path) => PluginHome::Project { path: path.clone() },
        },
    }
}

pub(super) fn cli_source(entry: &Entry, state: SourceState) -> SourceReview {
    SourceReview {
        kind: SourceKind::Cli,
        label: entry.label.clone(),
        state,
        command: Some(command_line(entry)),
        url: None,
        cwd: None,
        details: detail_lines(entry),
        env_names: entry.env.keys().cloned().collect(),
        bearer_env: None,
        tools: Vec::new(),
        dropped_tools: Vec::new(),
        used_by: Vec::new(),
        added: false,
    }
}

pub(super) fn mcp_source(
    server: &McpServer,
    state: SourceState,
    tools: Vec<ToolReview>,
    dropped_tools: Vec<String>,
) -> SourceReview {
    let (command, url, cwd, env_names, bearer_env) = match &server.launch {
        McpLaunch::Stdio {
            program,
            args,
            env,
            cwd,
        } => (
            Some(mcp_command_line(program, args)),
            None,
            Some(quote_word(cwd)),
            env.keys().cloned().collect(),
            None,
        ),
        McpLaunch::Http { url, bearer_env } => (
            None,
            Some(quote_word(url)),
            None,
            Vec::new(),
            bearer_env.clone(),
        ),
    };
    SourceReview {
        kind: SourceKind::Mcp,
        label: server.label.clone(),
        state,
        command,
        url,
        cwd,
        details: mcp_detail_lines(server),
        env_names,
        bearer_env,
        tools,
        dropped_tools,
        used_by: Vec::new(),
        added: false,
    }
}

/// A declared source that isn't stored.
pub(super) fn missing_source(
    kind: SourceKind,
    label: &str,
    tools: Vec<ToolReview>,
) -> SourceReview {
    SourceReview {
        kind,
        label: label.to_owned(),
        state: SourceState::Missing,
        command: None,
        url: None,
        cwd: None,
        details: Vec::new(),
        env_names: Vec::new(),
        bearer_env: None,
        tools,
        dropped_tools: Vec::new(),
        used_by: Vec::new(),
        added: false,
    }
}

pub(super) fn stored_state(state: EntryState) -> SourceState {
    match state {
        EntryState::Approved => SourceState::Approved,
        EntryState::Pending => SourceState::Approve,
        EntryState::Changed => SourceState::ApproveChanged,
    }
}

/// The MCP server `label` as `settings` stores it, with the tools `declared` of it.
pub(super) fn stored_server(settings: &Settings, label: &str, declared: &[&str]) -> SourceReview {
    let server = settings.mcp().server(label);
    let effective = server.map_or(&[][..], |server| settings.mcp().effective_tools(server));
    let tools: Vec<ToolReview> = declared
        .iter()
        .map(|tool| ToolReview {
            name: quote_word(tool),
            approved: effective.iter().any(|approved| approved == tool),
            added: false,
        })
        .collect();
    let Some(server) = server else {
        return missing_source(SourceKind::Mcp, label, tools);
    };
    let state = match stored_state(settings.mcp().state(server)) {
        SourceState::Approved if tools.iter().any(|tool| !tool.approved) => SourceState::AddTools,
        state => state,
    };
    let dropped = match settings.mcp().approvals().get(label) {
        Some(approval) if state == SourceState::ApproveChanged => approval
            .tools
            .iter()
            .filter(|tool| !declared.contains(&tool.as_str()))
            .map(|tool| quote_word(tool))
            .collect(),
        _ => Vec::new(),
    };
    mcp_source(server, state, tools, dropped)
}

/// The sources `manifest` declares as `settings` stores them, CLI entries before MCP servers.
/// With no settings every one is [`SourceState::Missing`].
pub(super) fn declared_sources(
    manifest: &PluginManifest,
    settings: Option<&Settings>,
) -> Vec<SourceReview> {
    let empty = Settings::empty();
    let settings = settings.unwrap_or(&empty);
    let mut sources: Vec<SourceReview> = manifest
        .capabilities
        .iter()
        .map(|label| match settings.entry(label) {
            Some(entry) => cli_source(entry, stored_state(settings.state(entry))),
            None => missing_source(SourceKind::Cli, label, Vec::new()),
        })
        .collect();
    sources.extend(
        declared_tools(manifest)
            .iter()
            .map(|(label, tools)| stored_server(settings, label, tools)),
    );
    sources
}

/// The tools `manifest` declares of each MCP server.
pub(super) fn declared_tools(manifest: &PluginManifest) -> BTreeMap<&str, Vec<&str>> {
    let mut servers: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for (label, tool) in manifest
        .mcp_capabilities
        .iter()
        .filter_map(|pair| pair.split_once('/'))
    {
        servers.entry(label).or_default().push(tool);
    }
    servers
}

/// Marks what `before` didn't declare of `sources`, and returns what only it declared.
fn compare_sources(
    sources: &mut [SourceReview],
    before: &PluginManifest,
    now: &PluginManifest,
) -> Vec<RemovedSource> {
    let had = declared_tools(before);
    for source in sources {
        match source.kind {
            SourceKind::Cli => source.added = !before.capabilities.contains(&source.label),
            SourceKind::Mcp => {
                let tools = had.get(source.label.as_str());
                source.added = tools.is_none();
                for tool in &mut source.tools {
                    tool.added = !tools
                        .is_some_and(|had| had.iter().any(|had| quote_word(had) == tool.name));
                }
            }
        }
    }
    let kept = declared_tools(now);
    let cli = before
        .capabilities
        .iter()
        .filter(|label| !now.capabilities.contains(label))
        .map(|label| RemovedSource {
            kind: SourceKind::Cli,
            label: label.clone(),
            tools: Vec::new(),
        });
    let mcp = had.iter().filter_map(|(label, tools)| {
        let still = kept.get(label);
        let tools: Vec<String> = tools
            .iter()
            .filter(|tool| !still.is_some_and(|still| still.contains(tool)))
            .map(|tool| quote_word(tool))
            .collect();
        (!tools.is_empty()).then(|| RemovedSource {
            kind: SourceKind::Mcp,
            label: (*label).to_owned(),
            tools,
        })
    });
    cli.chain(mcp).collect()
}

/// The review of installing the checked `tree` as `record` over `previous`, which comes with
/// its store copy when that can be used.
pub(super) fn install_review(
    record: &PluginInstall,
    checked: &Checked,
    tree: &Tree,
    previous: Option<(&PluginInstall, Option<&Installed>)>,
    mut sources: Vec<SourceReview>,
) -> PluginReview {
    let same =
        previous.is_some_and(|(old, _)| old.hash == record.hash && old.release == record.release);
    let before = previous.and_then(|(_, before)| before);
    let action = match previous {
        None => InstallAction::Install {},
        Some(_) if same && before.is_some() => InstallAction::UpToDate {},
        Some(_) if same => InstallAction::Repair {},
        Some((old, _)) if record.release > old.release => InstallAction::Update {
            from: old.release.to_string(),
        },
        Some((old, _)) => InstallAction::Replace {
            from: old.release.to_string(),
        },
    };
    let was_panels = before.map(|before| &before.manifest.panels);
    let panels = checked
        .manifest
        .panels
        .iter()
        .map(|(name, panel)| ReviewPanel {
            title: panel.title.clone(),
            added: was_panels.is_some_and(|was| !was.contains_key(name)),
        })
        .collect();
    let removed_panels = was_panels
        .into_iter()
        .flatten()
        .filter(|(name, _)| !checked.manifest.panels.contains_key(*name))
        .map(|(_, panel)| panel.title.clone())
        .collect();
    let removed_sources = before.map_or_else(Vec::new, |before| {
        compare_sources(&mut sources, &before.manifest, &checked.manifest)
    });
    let mut notes = Vec::new();
    // First, and in every review of such a plugin: what its pages may do is what is confirmed.
    if checked
        .manifest
        .panels
        .values()
        .any(|panel| panel.page.is_some())
    {
        notes.push(ReviewNote::DrawsPanels {});
    }
    if let Some((old, _)) = previous.filter(|_| !same) {
        if old.release.major != record.release.major {
            notes.push(ReviewNote::NewMajor {
                from: old.release.major,
                to: record.release.major,
            });
        }
        notes.push(ReviewNote::PinsMayBreak {
            from: old.release.to_string(),
        });
        let changed = before.map_or_else(Vec::new, |before| {
            changed_contracts(&before.kinds, &checked.kinds)
        });
        if !changed.is_empty() {
            notes.push(ReviewNote::KindsChanged { kinds: changed });
        }
    }
    PluginReview::Install {
        target: target(&record.name, &record.scope),
        release: record.release.to_string(),
        action,
        old_copy_unusable: previous.is_some() && before.is_none() && !same,
        panels,
        removed_panels,
        removed_sources,
        sources,
        unchecked: Vec::new(),
        files: review_files(tree, before, same),
        skipped: tree.skipped.clone(),
        plugin_hash: record.hash.clone(),
        notes,
    }
}

fn changed_contracts(before: &BTreeMap<String, Kind>, now: &BTreeMap<String, Kind>) -> Vec<String> {
    now.iter()
        .filter(|(name, kind)| {
            before
                .get(*name)
                .is_some_and(|was| was.contract_hash() != kind.contract_hash())
        })
        .map(|(_, kind)| kind.id().to_string())
        .collect()
}

/// The new copy's files and those it removes, in path order. A repair puts back the same files.
fn review_files(tree: &Tree, before: Option<&Installed>, repair: bool) -> Vec<ReviewFile> {
    let was: BTreeMap<&str, &str> = before
        .into_iter()
        .flat_map(|before| &before.files)
        .map(|(path, hash)| (path.as_str(), hash.as_str()))
        .collect();
    let now: BTreeMap<String, String> = tree.hashes().into_iter().collect();
    let paths: BTreeSet<&str> = was
        .keys()
        .copied()
        .chain(now.keys().map(String::as_str))
        .collect();
    paths
        .into_iter()
        .filter_map(|path| {
            let (hash, change) = match (was.get(path), now.get(path)) {
                (Some(old), Some(new)) if old == new => (new.as_str(), FileChange::Same),
                (Some(_), Some(new)) => (new.as_str(), FileChange::Changed),
                (None, Some(new)) if repair => (new.as_str(), FileChange::Same),
                (None, Some(new)) => (new.as_str(), FileChange::Added),
                (Some(old), None) => (*old, FileChange::Removed),
                (None, None) => return None,
            };
            Some(ReviewFile {
                path: path.to_owned(),
                hash: hash.to_owned(),
                change,
            })
        })
        .collect()
}

fn home_text(home: &PluginHome) -> String {
    match home {
        PluginHome::Host {} => "this host".to_owned(),
        PluginHome::Project { path } => format!("the project {}", quote_word(path)),
    }
}

fn quoted_list(words: &[&str]) -> String {
    words
        .iter()
        .map(|word| quote_word(word))
        .collect::<Vec<_>>()
        .join(", ")
}

fn source_summary(source: &SourceReview, settings_usable: bool) -> String {
    let kind = match source.kind {
        SourceKind::Cli => "cli",
        SourceKind::Mcp => "mcp",
    };
    let state = match source.state {
        _ if !settings_usable => "can't read settings.json".to_owned(),
        SourceState::Approved => "approved".to_owned(),
        SourceState::Approve | SourceState::Add | SourceState::Replace => "not approved".to_owned(),
        SourceState::ApproveChanged => "not approved: changed since approval".to_owned(),
        SourceState::AddTools => {
            let pending: Vec<&str> = source
                .tools
                .iter()
                .filter(|tool| !tool.approved)
                .map(|tool| tool.name.as_str())
                .collect();
            format!("not approved: tool {}", pending.join(", "))
        }
        SourceState::Missing => "not set up".to_owned(),
    };
    let mut name = format!("{kind} {}", source.label);
    if source.kind == SourceKind::Mcp {
        let tools: Vec<&str> = source.tools.iter().map(|tool| tool.name.as_str()).collect();
        let _ = write!(name, ": {}", tools.join(", "));
    }
    format!("{name} ({state})")
}

/// What an update's sources and tools add and drop, when they do.
fn source_changes(sources: &[SourceReview], removed: &[RemovedSource]) -> Option<String> {
    let mut changes = Vec::new();
    for (kind, word) in [(SourceKind::Cli, "cli"), (SourceKind::Mcp, "mcp")] {
        let added: BTreeSet<String> = sources
            .iter()
            .filter(|source| source.kind == kind)
            .flat_map(|source| match kind {
                SourceKind::Cli => source
                    .added
                    .then(|| source.label.clone())
                    .into_iter()
                    .collect::<Vec<_>>(),
                SourceKind::Mcp => source
                    .tools
                    .iter()
                    .filter(|tool| tool.added)
                    .map(|tool| format!("{}/{}", source.label, tool.name))
                    .collect(),
            })
            .collect();
        let dropped: BTreeSet<String> = removed
            .iter()
            .filter(|source| source.kind == kind)
            .flat_map(|source| match kind {
                SourceKind::Cli => vec![source.label.clone()],
                SourceKind::Mcp => source
                    .tools
                    .iter()
                    .map(|tool| format!("{}/{tool}", source.label))
                    .collect(),
            })
            .collect();
        for (sign, names) in [("+", added), ("-", dropped)] {
            if !names.is_empty() {
                let names: Vec<String> = names.into_iter().collect();
                changes.push(format!("{sign} {word} {}", names.join(", ")));
            }
        }
    }
    (!changes.is_empty()).then(|| changes.join("; "))
}

fn note_line(note: &ReviewNote, name: &str) -> String {
    match note {
        ReviewNote::DrawsPanels {} => PAGE_LINE.to_owned(),
        ReviewNote::NewMajor { from, to } => {
            let age = if to > from { "new" } else { "older" };
            format!(
                "{age} major version: panels made with {name}@{from} show \"Plugin missing\" until you add them again"
            )
        }
        ReviewNote::PinsMayBreak { from } => format!(
            "projects that pin {name} {from} in .workspace/plugins.lock.json stop running it until the pin is changed"
        ),
        ReviewNote::KindsChanged { kinds } => format!(
            "kind contracts changed ({}); panels already placed may ask for approval again",
            kinds.join(", ")
        ),
    }
}

/// What the terminal shows of an install or uninstall review. A source review has no terminal
/// form. `settings_usable` is false when settings.json couldn't say which sources are approved.
pub(super) fn summary(review: &PluginReview, settings_usable: bool) -> String {
    let mut text = String::new();
    match review {
        PluginReview::Install {
            target,
            release,
            action,
            old_copy_unusable,
            panels,
            removed_panels,
            removed_sources,
            sources,
            files,
            plugin_hash,
            notes,
            ..
        } => {
            let (name, home) = (&target.name, home_text(&target.scope));
            match action {
                InstallAction::Update { from } | InstallAction::Replace { from } => {
                    let _ = writeln!(text, "reinstall {name} for {home}: {from} -> {release}");
                }
                _ => {
                    let _ = writeln!(text, "install {name} {release} for {home}");
                }
            }
            if *old_copy_unusable {
                text.push_str("  the installed files can't be read, so what changes isn't known\n");
            }
            let titles: Vec<&str> = panels.iter().map(|panel| panel.title.as_str()).collect();
            let _ = writeln!(text, "  panels: {}", quoted_list(&titles));
            let added: Vec<&str> = panels
                .iter()
                .filter(|panel| panel.added)
                .map(|panel| panel.title.as_str())
                .collect();
            if !added.is_empty() {
                let _ = writeln!(text, "  panels added: {}", quoted_list(&added));
            }
            if !removed_panels.is_empty() {
                let removed: Vec<&str> = removed_panels.iter().map(String::as_str).collect();
                let _ = writeln!(text, "  panels removed: {}", quoted_list(&removed));
            }
            let not_set_up = settings_usable
                && sources
                    .iter()
                    .any(|source| source.state == SourceState::Missing);
            let changes = source_changes(sources, removed_sources);
            let sources: Vec<String> = sources
                .iter()
                .map(|source| source_summary(source, settings_usable))
                .collect();
            let sources = if sources.is_empty() {
                "none".to_owned()
            } else {
                sources.join(", ")
            };
            let _ = writeln!(text, "  sources: {sources}");
            if let Some(changes) = changes {
                let _ = writeln!(text, "  sources and tools changed: {changes}");
            }
            if !removed_sources.is_empty() {
                text.push_str("  what it no longer uses keeps its approval, if it has one\n");
            }
            let count = files
                .iter()
                .filter(|file| file.change != FileChange::Removed)
                .count();
            let _ = writeln!(
                text,
                "  files: {count} (add --show-files to see every file, panel type, kind and event, any skipped files and what changed)"
            );
            let _ = writeln!(text, "  plugin hash: {plugin_hash}");
            for note in notes {
                let _ = writeln!(text, "  note: {}", note_line(note, name));
            }
            text.push_str(
                "Installing approves no source. Use combine approvals for those marked not approved.\n",
            );
            if not_set_up {
                text.push_str(
                    "Those marked not set up aren't in settings.json; add them there first.\n",
                );
            }
        }
        PluginReview::Uninstall {
            target,
            release,
            kept_sources,
            falls_back,
            dependents,
            refreshes,
            unchecked,
        } => {
            let (name, home) = (&target.name, home_text(&target.scope));
            let _ = writeln!(text, "uninstall {name} {release} for {home}");
            text.push_str(
                "  removes the install record, and the installed copy unless another install uses it\n",
            );
            match falls_back {
                Some(host) => {
                    let _ = writeln!(
                        text,
                        "  this project will use {name} {host} from the whole host instead; its panels ask for approval first"
                    );
                }
                None => text.push_str(
                    "  panels already placed stay where they are and show \"Plugin missing\"\n",
                ),
            }
            if !dependents.is_empty() {
                let _ = writeln!(
                    text,
                    "  used by, and may stop working: {}",
                    dependents.join(", ")
                );
            }
            if !refreshes.is_empty() {
                let _ = writeln!(text, "  refreshes on its events: {}", refreshes.join(", "));
            }
            if !unchecked.is_empty() {
                let _ = writeln!(
                    text,
                    "  couldn't check, because the installed copy can't be read: {}",
                    unchecked.join(", ")
                );
            }
            match kept_sources {
                KeptSources::Known { labels } if labels.is_empty() => {}
                KeptSources::Known { labels } => {
                    let _ = writeln!(text, "  still set up and approved: {}", labels.join(", "));
                }
                KeptSources::CopyUnusable {} => text.push_str(
                    "  the installed copy can't be read, so its sources can't be listed; they stay as they are\n",
                ),
                KeptSources::SettingsUnusable {} => text.push_str(
                    "  settings.json can't be used, so the sources that stay approved can't be listed; it isn't changed\n",
                ),
            }
            text.push_str(
                "  if you install the same files again, panels you approved before run without asking\n",
            );
        }
        PluginReview::Sources { .. } => {}
    }
    text
}

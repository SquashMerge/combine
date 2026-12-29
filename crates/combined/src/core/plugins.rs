//! Plugins in core: the manifest checks that need the shipped record types, and how a panel's
//! plugin reference resolves against the installs and the project's lockfile (SPEC.md, Plugins).
//! Pure: no I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::{Number, Value};
use sha2::{Digest, Sha256};

use super::canonical::canonical_json;
use super::event_delivery::{PATTERNS_MAX, PATTERN_MAX_BYTES};
use super::event_triggers::check_on_event;
use super::kinds::{Kind, KindRecord};
use super::params::ParamLevel;
use super::records::{
    ColumnSpec, Descriptor, DescriptorSpec, RecordType, RecordTypeRegistry, RunDescriptor, Schema,
    SchemaRoot,
};
use super::threads::is_worktree_path;
use super::trust::{Problem, ProblemCode};
use crate::model::{
    ApprovedPlugin, BaseName, ChangesHead, ChangesTarget, ContentHash, EventEmitter, LockEntry,
    ManifestError, ManifestErrorKind, PanelType, ParamKind, ParamProperty, ParamSchema,
    PluginInstall, PluginLock, PluginManifest, PluginPanelFile, PluginRef, RefreshPolicy, Release,
    Scope, Subject, EVENTS_KEEP_DEFAULT, EVENTS_KEEP_MAX,
};
use crate::ports::LoadedPlugin;

const PRODUCES: &str = "combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1";

fn refuse(detail: String) -> ManifestError {
    ManifestError::new(ManifestErrorKind::Panel, detail)
}

/// Phase 2 of the manifest checks, for each panel type in byte order: what it `produces` against
/// the record types this daemon ships, then `min_minor`, then its descriptor. A panel type that
/// fills a kind or draws its own page has none of these checks: its kind decides them, or its
/// result is always `combine/page@1`, which no type names itself.
pub fn check_plugin(manifest: &PluginManifest) -> Result<(), ManifestError> {
    let registry = RecordTypeRegistry::shipped()
        .map_err(|error| refuse(format!("the record types failed to load: {error}")))?;
    for (t, panel) in &manifest.panels {
        if let Some(produces) = &panel.produces {
            let known = registry.lookup(produces);
            if known.is_none_or(|known| known == RecordType::Page) {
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
            panel_descriptor(&manifest.name, t, panel)?;
        }
        if let RefreshPolicy::OnEvent { triggers } = &panel.refresh {
            check_on_event(t, triggers)?;
        }
    }
    Ok(())
}

const COLUMNS_SHAPE: &str = "columns must be a list of objects with a string id, label and type";

/// The checked descriptor of a panel type, built as `run_loader` builds it from its `type`,
/// `paging`, `columns`, `x_axis` and `plugin` arguments.
pub fn panel_descriptor(
    plugin_name: &str,
    panel_type: &str,
    panel: &PanelType,
) -> Result<Descriptor, ManifestError> {
    let shape = |what: &str| refuse(format!("panels.{panel_type}: {what}"));
    let produces = match (&panel.produces, &panel.page) {
        (Some(produces), _) => produces.as_str(),
        (None, Some(_)) => RecordType::Page.name(),
        (None, None) => {
            let kind = "which decides its record type: use kind_descriptor";
            return Err(refuse(format!("panels.{panel_type} fills a kind, {kind}")));
        }
    };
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
                let exact = item.as_object().is_some_and(|object| object.len() == 3);
                match (exact, text("id"), text("label"), text("type")) {
                    (true, Some(id), Some(label), Some(column_type)) => specs.push(ColumnSpec {
                        id,
                        label,
                        column_type,
                    }),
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
    Descriptor::check(&DescriptorSpec {
        record_type: produces,
        paging,
        columns,
        x_axis,
        plugin: Some(plugin_name),
    })
    .map_err(|refusal| shape(&refusal.message()))
}

/// The descriptor of a panel type that fills an accepted kind.
pub fn kind_descriptor(plugin_name: &str, kind: &Kind) -> RunDescriptor {
    match kind.record() {
        KindRecord::Registry(record_type) => RunDescriptor::Registry(Descriptor::of_kind(
            *record_type,
            kind.paging().cloned(),
            Some(plugin_name),
        )),
        KindRecord::Own(_) => RunDescriptor::own(kind.record_type_name(), kind.paging().cloned()),
    }
}

/// What a plugin reference resolves to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Availability {
    Installed,
    Missing,
    WrongMajor,
    UnknownPanelType,
    LockfileMismatch,
    Unavailable,
    /// Part of the daemon: the Events panel, which has no install.
    BuiltIn,
}

impl Availability {
    /// The stable snake_case spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Availability::Installed => "installed",
            Availability::Missing => "missing",
            Availability::WrongMajor => "wrong_major",
            Availability::UnknownPanelType => "unknown_panel_type",
            Availability::LockfileMismatch => "lockfile_mismatch",
            Availability::Unavailable => "unavailable",
            Availability::BuiltIn => "built_in",
        }
    }
}

/// What is known of a panel's plugin, whether or not it resolved.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PluginFacts {
    pub reference: String,
    /// None while the evaluation is pending.
    pub availability: Option<Availability>,
    pub scope: Option<Scope>,
    pub release: Option<Release>,
    pub hash: Option<String>,
}

/// What the space's plugins.lock.json offers a resolution.
#[derive(Debug, Clone, Copy)]
pub enum LockInput<'a> {
    /// There is no lockfile: no plugin is pinned.
    Missing,
    Loaded(&'a PluginLock),
    /// The file can't be used, for the reason given.
    Unusable(&'a str),
}

/// The verified install that owns a declaration. The time of approval is not its identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventInstall {
    pub scope: Scope,
    pub name: String,
    pub release: Release,
    pub hash: String,
}

/// A compiled declaration, shared by all spaces in which this install wins the namespace.
#[derive(Debug)]
pub struct EventDeclaration {
    pub topic: String,
    pub install: Arc<EventInstall>,
    pub description: String,
    pub emitters: BTreeSet<EventEmitter>,
    pub schema: Schema,
    pub schema_digest: ContentHash,
}

#[derive(Default)]
pub(super) struct EventIndex(BTreeMap<String, BTreeMap<Scope, IndexedInstall>>);

struct IndexedInstall {
    identity: Arc<EventInstall>,
    declarations: Vec<Arc<EventDeclaration>>,
}

impl IndexedInstall {
    fn new(loaded: &LoadedPlugin) -> Self {
        let install = &loaded.install;
        let identity = Arc::new(EventInstall {
            scope: install.scope.clone(),
            name: install.name.clone(),
            release: install.release,
            hash: install.hash.clone(),
        });
        let declarations = loaded
            .approved
            .as_ref()
            .ok()
            .and_then(|plugin| {
                plugin
                    .manifest
                    .events
                    .iter()
                    .map(|(topic, declaration)| {
                        let schema = Schema::from_value_limited(
                            declaration.schema.clone(),
                            SchemaRoot::Object,
                        )
                        .ok()?;
                        let schema_digest =
                            ContentHash(Sha256::digest(canonical_json(schema.json())).into());
                        Some(Arc::new(EventDeclaration {
                            topic: topic.clone(),
                            install: Arc::clone(&identity),
                            description: declaration.description.clone(),
                            emitters: declaration.emitters.clone(),
                            schema,
                            schema_digest,
                        }))
                    })
                    .collect::<Option<Vec<_>>>()
            })
            .unwrap_or_default();
        Self {
            identity,
            declarations,
        }
    }
}

/// One space's last accepted topics, ordered by full topic name.
#[derive(Debug, Default)]
pub struct PluginEventTopics {
    pub declarations: BTreeMap<String, Arc<EventDeclaration>>,
    /// None for an empty catalogue. Content only: a replacement with the same public
    /// declaration need not announce a change even though its emitting authority has changed.
    pub digest: Option<ContentHash>,
}

impl EventIndex {
    pub(super) fn new(plugins: &[LoadedPlugin]) -> Self {
        let mut by_name = BTreeMap::<_, BTreeMap<_, _>>::new();
        for loaded in plugins {
            by_name
                .entry(loaded.install.name.clone())
                .or_default()
                .insert(loaded.install.scope.clone(), IndexedInstall::new(loaded));
        }
        Self(by_name)
    }

    pub(super) fn project(&self, project: Option<&str>, lock: LockInput<'_>) -> PluginEventTopics {
        if matches!(lock, LockInput::Unusable(_)) {
            return PluginEventTopics::default();
        }
        let project = project.map(|path| Scope::Project(path.to_owned()));
        let mut declarations = BTreeMap::new();
        for (name, scoped) in &self.0 {
            let pin = match lock {
                LockInput::Loaded(lock) => lock.entries.get(name),
                _ => None,
            };
            let project_install = project.as_ref().and_then(|scope| scoped.get(scope));
            let host_install = scoped.get(&Scope::Host);
            let chosen = [project_install, host_install]
                .into_iter()
                .flatten()
                .find(|install| {
                    pin.is_none_or(|pin| pin.release.major == install.identity.release.major)
                });
            let Some(chosen) = chosen else { continue };
            if pin.is_some_and(|pin| {
                pin.release != chosen.identity.release || pin.hash != chosen.identity.hash
            }) {
                continue;
            }
            // Do not skip an unavailable install or one without declarations when choosing:
            // either one still shadows the other scope.
            declarations.extend(
                chosen
                    .declarations
                    .iter()
                    .map(|d| (d.topic.clone(), Arc::clone(d))),
            );
        }
        let digest = if declarations.is_empty() {
            None
        } else {
            let rows: Vec<_> = declarations
                .values()
                .map(|d| {
                    (
                        &d.topic,
                        format!("{}@{}", d.install.name, d.install.release.major),
                        &d.description,
                        d.schema_digest.0,
                        d.emitters
                            .iter()
                            .map(|emitter| emitter.as_str())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect();
            serde_json::to_vec(&rows)
                .ok()
                .map(|bytes| ContentHash(Sha256::digest(bytes).into()))
        };
        PluginEventTopics {
            declarations,
            digest,
        }
    }
}

/// A reference that resolved to an installed plugin and one of its panel types.
#[derive(Debug, Clone)]
pub struct Resolved<'a> {
    pub install: &'a PluginInstall,
    pub plugin: Arc<ApprovedPlugin>,
    pub panel_type: &'a PanelType,
    /// The panel type's name.
    pub panel_type_name: String,
    pub facts: PluginFacts,
}

pub(crate) fn scope_word(scope: &Scope) -> &'static str {
    match scope {
        Scope::Host => "for this host",
        Scope::Project(_) => "for this project",
    }
}

fn short(hash: &str) -> &str {
    hash.get(..12).unwrap_or(hash)
}

fn facts_of(
    reference: &PluginRef,
    availability: Availability,
    install: Option<&PluginInstall>,
) -> PluginFacts {
    PluginFacts {
        reference: reference.to_string(),
        availability: Some(availability),
        scope: install.map(|install| install.scope.clone()),
        release: install.map(|install| install.release),
        hash: install.map(|install| install.hash.clone()),
    }
}

/// The project's install of `name` for `space` and the host's, if there are any.
pub(crate) fn installs_named<'a>(
    name: &str,
    space: &str,
    plugins: &'a [LoadedPlugin],
) -> (Option<&'a LoadedPlugin>, Option<&'a LoadedPlugin>) {
    let named = |loaded: &&LoadedPlugin| loaded.install.name == name;
    let project = plugins
        .iter()
        .filter(named)
        .find(|loaded| matches!(&loaded.install.scope, Scope::Project(path) if path == space));
    let host = plugins
        .iter()
        .filter(named)
        .find(|loaded| loaded.install.scope == Scope::Host);
    (project, host)
}

/// The install of `name` at `major` that serves `space`: the project's when its major matches,
/// else the host's.
pub fn chosen_install<'a>(
    name: &str,
    major: u32,
    space: &str,
    plugins: &'a [LoadedPlugin],
) -> Option<&'a LoadedPlugin> {
    let (project, host) = installs_named(name, space, plugins);
    [project, host]
        .into_iter()
        .flatten()
        .find(|loaded| loaded.install.release.major == major)
}

pub(crate) fn mismatched_pin<'a>(
    install: &PluginInstall,
    lock: &LockInput<'a>,
) -> Option<&'a LockEntry> {
    let LockInput::Loaded(pinned) = lock else {
        return None;
    };
    pinned
        .entries
        .get(&install.name)
        .filter(|entry| entry.release != install.release || entry.hash != install.hash)
}

/// The approved copy of a chosen install when it can be used: its files verified, and the
/// lockfile, if it pins the plugin, agreeing with it. The error is what stops it and the problem
/// to show.
pub fn usable_install<'a>(
    loaded: &'a LoadedPlugin,
    lock: &LockInput<'_>,
) -> Result<&'a Arc<ApprovedPlugin>, Box<(Availability, Problem)>> {
    let install = &loaded.install;
    let name = install.name.as_str();
    let word = scope_word(&install.scope);
    let plugin = match &loaded.approved {
        Ok(plugin) => plugin,
        Err(reason) => {
            return Err(Box::new((
                Availability::Unavailable,
                Problem::new(
                    ProblemCode::PluginUnavailable,
                    format!(
                        "{name} {} ({word}) can't be used: {reason}",
                        install.release
                    ),
                ),
            )));
        }
    };
    if let Some(entry) = mismatched_pin(install, lock) {
        return Err(Box::new((
            Availability::LockfileMismatch,
            Problem::new(
                ProblemCode::LockfileMismatch,
                format!(
                        "the project's plugins.lock.json pins {name} {} with plugin hash {}\u{2026}, but the installed {name} is {} with plugin hash {}\u{2026} ({word})",
                        entry.release,
                        short(&entry.hash),
                        install.release,
                        short(&install.hash),
                ),
            ),
        )));
    }
    Ok(plugin)
}

/// Resolves `reference` for the space `space`: the project's install if its major matches, else
/// the host's. Then, in order: the install's files usable, the lockfile agreeing, the panel type
/// existing. An unusable lockfile stops every reference before that.
pub fn resolve<'a>(
    reference: &PluginRef,
    space: &str,
    plugins: &'a [LoadedPlugin],
    lock: &LockInput<'_>,
) -> Result<Resolved<'a>, Box<(PluginFacts, Problem)>> {
    let name = reference.plugin.as_str();
    if let LockInput::Unusable(reason) = lock {
        return Err(Box::new((
            facts_of(reference, Availability::Unavailable, None),
            Problem::new(
                ProblemCode::LockfileUnusable,
                format!("the plugin lockfile can't be used: {reason}"),
            ),
        )));
    }
    let Some(loaded) = chosen_install(name, reference.major, space, plugins) else {
        let (project, host) = installs_named(name, space, plugins);
        return Err(Box::new(not_installed(reference, project, host)));
    };
    let install = &loaded.install;
    let word = scope_word(&install.scope);
    let plugin = match usable_install(loaded, lock) {
        Ok(plugin) => plugin,
        Err(stopped) => {
            let (availability, problem) = *stopped;
            return Err(Box::new((
                facts_of(reference, availability, Some(install)),
                problem,
            )));
        }
    };
    let Some(panel_type) = plugin.manifest.panels.get(&reference.panel_type) else {
        return Err(Box::new((
            facts_of(reference, Availability::UnknownPanelType, Some(install)),
            Problem::new(
                ProblemCode::UnknownPanelType,
                format!(
                    "{name} {} ({word}) has no panel type {}",
                    install.release, reference.panel_type
                ),
            ),
        )));
    };
    // This Combine can install and approve such a type, but not draw it yet.
    if panel_type.page.is_some() && !page_types_allowed() {
        return Err(Box::new((
            facts_of(reference, Availability::Installed, Some(install)),
            Problem::new(
                ProblemCode::PluginUnavailable,
                format!(
                    "{} of {name} {} ({word}) draws its own page, which isn't ready in this Combine",
                    reference.panel_type, install.release
                ),
            ),
        )));
    }
    Ok(Resolved {
        install,
        plugin: Arc::clone(plugin),
        panel_type,
        panel_type_name: reference.panel_type.clone(),
        facts: facts_of(reference, Availability::Installed, Some(install)),
    })
}

#[cfg(feature = "test-support")]
static PAGE_TYPES_ALLOWED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Lets this test process resolve page types, which [`resolve`] refuses until they are ready.
#[cfg(feature = "test-support")]
pub fn allow_page_types() {
    PAGE_TYPES_ALLOWED.store(true, std::sync::atomic::Ordering::Relaxed);
}

#[cfg(feature = "test-support")]
pub(crate) fn page_types_allowed() -> bool {
    PAGE_TYPES_ALLOWED.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(not(feature = "test-support"))]
pub(crate) fn page_types_allowed() -> bool {
    false
}

/// What this host has of a plugin, as `<release> <scope word>` for the host's install and then
/// the project's.
pub(crate) fn installed_releases(
    project: Option<&LoadedPlugin>,
    host: Option<&LoadedPlugin>,
) -> Vec<String> {
    [host, project]
        .into_iter()
        .flatten()
        .map(|loaded| {
            format!(
                "{} {}",
                loaded.install.release,
                scope_word(&loaded.install.scope)
            )
        })
        .collect()
}

fn not_installed(
    reference: &PluginRef,
    project: Option<&LoadedPlugin>,
    host: Option<&LoadedPlugin>,
) -> (PluginFacts, Problem) {
    let name = &reference.plugin;
    let has = installed_releases(project, host);
    if has.is_empty() {
        return (
            facts_of(reference, Availability::Missing, None),
            Problem::new(
                ProblemCode::PluginMissing,
                format!(
                    "the plugin {name} isn't installed on this host; the user installs it with combine plugin install"
                ),
            ),
        );
    }
    (
        facts_of(reference, Availability::WrongMajor, None),
        Problem::new(
            ProblemCode::PluginWrongMajor,
            format!(
                "{name}@{} isn't installed: this host has {name} {}",
                reference.major,
                has.join(" and ")
            ),
        ),
    )
}

/// The reference of the built-in Events panel.
pub const EVENTS_REFERENCE: &str = "combine@1/events";

/// Whether `reference` is the built-in Events panel: the plugin name `combine` is reserved, so
/// no install can stand in for it, and any other `combine@N/x` is an ordinary missing plugin.
pub fn is_events_reference(reference: &PluginRef) -> bool {
    reference.to_string() == EVENTS_REFERENCE
}

/// The reference of the built-in local changes panel.
pub const CHANGES_REFERENCE: &str = "combine@1/changes";

/// The space setting that names what a local changes panel compares with.
pub const BASE_SETTING: &str = "git.base";
/// The parameter that names the worktree a local changes panel shows.
pub const WORKTREE_PARAM: &str = "worktree";

/// The space setting that names the panel type that fills Reviews beside local changes.
pub const REVIEWS_SETTING: &str = "git.reviews";

/// Whether `reference` is the built-in local changes panel; see [`is_events_reference`].
pub fn is_changes_reference(reference: &PluginRef) -> bool {
    reference.to_string() == CHANGES_REFERENCE
}

/// Whether `reference` is a panel built into the daemon, which no install stands behind.
pub fn is_built_in_reference(reference: &PluginRef) -> bool {
    is_events_reference(reference) || is_changes_reference(reference)
}

/// The local changes panel's parameter: `worktree`, the top folder of the worktree it shows. Left
/// out, it shows the space's folder.
pub fn changes_param_schema() -> ParamSchema {
    let worktree = ParamProperty {
        kind: ParamKind::String,
        title: Some("Worktree".to_owned()),
        description: None,
        enum_values: None,
        const_value: None,
        default: None,
        min_length: None,
        max_length: None,
        minimum: None,
        maximum: None,
        pattern: None,
        format: None,
        setting: None,
    };
    ParamSchema {
        title: None,
        description: None,
        required: BTreeSet::new(),
        properties: BTreeMap::from([(WORKTREE_PARAM.to_owned(), worktree)]),
    }
}

/// The worktree the panel `file` was made to show, as its `panel.json` names it, when it is a local
/// changes panel.
pub fn chosen_worktree(file: &PluginPanelFile) -> Option<String> {
    is_changes_reference(&file.reference).then(|| changes_worktree(&file.params).ok().flatten())?
}

/// The worktree a local changes panel's `params` name.
pub fn changes_worktree(params: &BTreeMap<String, Value>) -> Result<Option<String>, Problem> {
    let Some(value) = params.get(WORKTREE_PARAM) else {
        return Ok(None);
    };
    let path = value.as_str().filter(|path| is_worktree_path(path));
    path.map(|path| Some(path.to_owned())).ok_or(Problem {
        code: ProblemCode::InvalidParams,
        message: "\"worktree\" must be the absolute path of a git worktree.".to_owned(),
        param: Some(WORKTREE_PARAM.to_owned()),
        level: Some(ParamLevel::Panel),
        setting: None,
    })
}

/// The base of a local changes panel is no parameter of it. It is a space setting, which every panel
/// of the space follows, so this binds it as a parameter would without offering it to a panel.
pub fn changes_base_schema() -> ParamSchema {
    let base = ParamProperty {
        kind: ParamKind::String,
        title: None,
        description: None,
        enum_values: None,
        const_value: None,
        default: Some(Value::from("")),
        min_length: None,
        max_length: None,
        minimum: None,
        maximum: None,
        pattern: None,
        format: None,
        setting: Some(BASE_SETTING.to_owned()),
    };
    ParamSchema {
        title: None,
        description: None,
        required: BTreeSet::new(),
        properties: BTreeMap::from([("base".to_owned(), base)]),
    }
}

/// What the local changes panel's plugin is: built in, as the Events panel's.
pub fn changes_facts() -> PluginFacts {
    PluginFacts {
        reference: CHANGES_REFERENCE.to_owned(),
        ..events_facts()
    }
}

/// The local changes panel's stand-in for a manifest hash: SHA-256 hex of its reference, base and
/// worktree, so another of either drops what the last one drew.
pub fn changes_digest(target: &ChangesTarget) -> String {
    let base = target.base.as_ref().map_or("", BaseName::as_str);
    let mut text = format!("{CHANGES_REFERENCE}\n{base}");
    if let Some(worktree) = &target.worktree {
        text.push('\n');
        text.push_str(worktree);
    }
    ContentHash(Sha256::digest(text.as_bytes()).into()).to_hex()
}

/// What a comment on the local changes panel is filed under: the panel itself and the worktree it
/// shows, so another base or branch keeps the drafts and another worktree has its own. The label
/// says what the old lines were.
pub fn changes_subject(head: &ChangesHead) -> Subject {
    let mut hashed = CHANGES_REFERENCE.to_owned();
    let mut of = "local changes".to_owned();
    if let Some(worktree) = &head.worktree {
        hashed.push('\n');
        hashed.push_str(worktree);
        let name = worktree.rsplit('/').next().unwrap_or(worktree);
        of.push_str(" in ");
        of.push_str(name);
    }
    let mut id = ContentHash(Sha256::digest(hashed.as_bytes()).into()).to_hex();
    id.truncate(16);
    let base = &head.base_name;
    let label = match &head.base_commit {
        Some(commit) => {
            let short: String = commit.chars().take(7).collect();
            format!("{of} since {base} ({short})")
        }
        None => format!("{of} since {base}"),
    };
    Subject {
        id,
        label,
        worktree: head.worktree.clone(),
    }
}

/// The Events panel's parameters: `topics`, a string of 1 to [`PATTERNS_MAX`] patterns separated
/// by single spaces, and `keep`, an integer from 1 to [`EVENTS_KEEP_MAX`], the maximum `ctx.events.recent`'s limit shares.
pub fn events_param_schema() -> ParamSchema {
    let property = |kind: ParamKind| ParamProperty {
        kind,
        title: None,
        description: None,
        enum_values: None,
        const_value: None,
        default: None,
        min_length: None,
        max_length: None,
        minimum: None,
        maximum: None,
        pattern: None,
        format: None,
        setting: None,
    };
    let topics = ParamProperty {
        min_length: Some(1),
        max_length: Some((PATTERNS_MAX * (PATTERN_MAX_BYTES + 1) - 1) as u64),
        ..property(ParamKind::String)
    };
    let keep = ParamProperty {
        minimum: Some(Number::from(1)),
        maximum: Some(Number::from(EVENTS_KEEP_MAX as u64)),
        default: Some(Value::from(EVENTS_KEEP_DEFAULT as u64)),
        ..property(ParamKind::Integer)
    };
    ParamSchema {
        title: None,
        description: None,
        required: BTreeSet::from(["topics".to_owned()]),
        properties: BTreeMap::from([("topics".to_owned(), topics), ("keep".to_owned(), keep)]),
    }
}

/// What the Events panel's plugin is: built in, with no scope, release or hash.
pub fn events_facts() -> PluginFacts {
    PluginFacts {
        reference: EVENTS_REFERENCE.to_owned(),
        availability: Some(Availability::BuiltIn),
        scope: None,
        release: None,
        hash: None,
    }
}

/// The Events panel's stand-in for a manifest hash: SHA-256 hex of its reference and resolved
/// params, so a changed param changes it.
pub fn events_params_digest(params_json: &str) -> String {
    let text = format!("{EVENTS_REFERENCE}\n{params_json}");
    ContentHash(Sha256::digest(text.as_bytes()).into()).to_hex()
}

/// The descriptor an Events panel's lines are drawn by: a `combine/log@1` log.
pub fn events_descriptor() -> Result<Descriptor, ManifestError> {
    Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        plugin: Some("combine"),
    })
    .map_err(|refusal| refuse(refusal.message()))
}

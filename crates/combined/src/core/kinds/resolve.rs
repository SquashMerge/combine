//! Resolving the kinds a panel type names, across the installed plugins and the built-in kinds
//! (SPEC.md, Kinds across plugins). Pure: no I/O.

use std::{mem, sync::Arc};

use super::installed::KindIndex;
use super::{Kind, BUILT_IN_KIND_MAJOR};
use crate::core::plugins::{
    chosen_install, installed_releases, installs_named, is_built_in_reference, mismatched_pin,
    page_types_allowed, scope_word, usable_install, LockInput, Resolved,
};
use crate::core::trust::{ManifestRead, PanelKinds, Problem, ProblemCode};
use crate::model::{ApprovedPlugin, KindRef, PageType, PluginInstall, PluginRef, RefreshPolicy};
use crate::ports::LoadedPlugin;

/// The kinds the panel type of `resolved` fills and follows, in `space`: the kind it fills first,
/// then each `reads` entry in order, which must resolve, set a key, and set a key no earlier
/// entry sets. Without `reads`, the filled kind's own `selection.reads` is the one read, unless
/// the panel refreshes on events. A page type fills no kind and reads the keys its `loads_for`
/// names. The error is the `kind_missing` problem to show.
pub fn resolve_panel_kinds(
    resolved: &Resolved<'_>,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    index: &KindIndex,
) -> Result<PanelKinds, Problem> {
    let (filled, reads) = resolved.panel_kinds(space, plugins, lock, index);
    Ok(PanelKinds {
        filled,
        reads: reads?,
    })
}

impl Resolved<'_> {
    /// A modal's target needs the source's actual Ref setter contract, not just its key.
    pub(crate) fn detail_reads(
        &self,
        source: &Kind,
        space: &str,
        plugins: &[LoadedPlugin],
        lock: &LockInput<'_>,
        index: &KindIndex,
    ) -> Option<Vec<String>> {
        use crate::core::canonical::canonical_json;
        let setter = source.selection()?;
        if setter.value()? != "/ref"
            || matches!(self.panel_type.refresh, RefreshPolicy::OnEvent { .. })
        {
            return None;
        }
        let source_key = setter.sets()?;
        let source_schema = canonical_json(setter.schema()?.json());
        let (fill, reads) = self.panel_kinds(space, plugins, lock, index);
        let fill = fill?;
        if !is_detail_fill(&fill) {
            return None;
        }
        let reads = reads.ok()?;
        let matches = reads.iter().any(|read| match read {
            ManifestRead::Default { key } => key == source_key,
            ManifestRead::Reference {
                key, value, schema, ..
            } => key == source_key && value == "/ref" && canonical_json(schema) == source_schema,
        });
        matches.then(|| {
            reads
                .into_iter()
                .map(|read| match read {
                    ManifestRead::Default { key } | ManifestRead::Reference { key, .. } => key,
                })
                .collect()
        })
    }

    /// Keep an accepted fill even when a later follow prevents execution.
    pub(crate) fn panel_kinds(
        &self,
        space: &str,
        plugins: &[LoadedPlugin],
        lock: &LockInput<'_>,
        index: &KindIndex,
    ) -> (Option<Arc<Kind>>, Result<Vec<ManifestRead>, Problem>) {
        let panel = self.panel_type;
        let Some(reference) = &panel.kind else {
            let loads_for = panel.page.iter().flat_map(|page| page.loads_for.clone());
            let reads = loads_for.map(|key| ManifestRead::Default { key }).collect();
            return (None, Ok(reads));
        };
        let kind_of = |reference: &KindRef| {
            find_kind(
                reference,
                (&self.plugin, self.install),
                space,
                plugins,
                lock,
                index,
            )
        };
        let filled = match kind_of(reference) {
            Ok(filled) => filled,
            Err(reason) => {
                return (
                    None,
                    Err(kind_missing(format!(
                "This panel fills {reference}, which isn't installed on this host: {reason}"
            ))),
                )
            }
        };
        let reads = match &panel.reads {
            Some(references) => explicit_reads(references, kind_of),
            None if matches!(panel.refresh, RefreshPolicy::OnEvent { .. }) => Ok(Vec::new()),
            None => Ok(ManifestRead::default_of(&filled).into_iter().collect()),
        };
        (Some(filled), reads)
    }
}

fn is_detail_fill(kind: &Kind) -> bool {
    kind.view().is_some()
        && kind
            .selection()
            .and_then(|selection| selection.sets())
            .is_none()
        && !matches!(
            kind.record(),
            super::KindRecord::Registry(crate::core::records::RecordType::Log)
        )
}

fn explicit_reads(
    references: &[KindRef],
    kind_of: impl Fn(&KindRef) -> Result<Arc<Kind>, String>,
) -> Result<Vec<ManifestRead>, Problem> {
    let mut reads: Vec<ManifestRead> = Vec::new();
    let mut earlier: Vec<(&KindRef, String)> = Vec::new();
    for reference in references {
        let kind = kind_of(reference).map_err(|reason| {
            kind_missing(format!(
                "This panel follows {reference}, which isn't installed on this host: {reason}"
            ))
        })?;
        let read = ManifestRead::reference(reference, &kind).ok_or_else(|| {
            kind_missing(format!(
                "This panel follows {reference}, whose kind sets no key"
            ))
        })?;
        let ManifestRead::Reference { key, .. } = &read else {
            unreachable!("a reference read is a Reference");
        };
        if let Some((first, _)) = earlier.iter().find(|(_, other)| other == key) {
            return Err(kind_missing(format!(
                "This panel follows {reference}, which sets {key} as {first} does"
            )));
        }
        earlier.push((reference, key.clone()));
        reads.push(read);
    }
    Ok(reads)
}

fn kind_missing(message: String) -> Problem {
    Problem::new(ProblemCode::KindMissing, message)
}

/// One reference, resolved for `space` from the panel type of `owner`, a plugin and its install.
/// The error is the reason it doesn't.
pub(crate) fn find_kind(
    reference: &KindRef,
    owner: (&ApprovedPlugin, &PluginInstall),
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    index: &KindIndex,
) -> Result<Arc<Kind>, String> {
    let name = reference.plugin.as_str();
    if name == "combine" {
        return built_in_kind(reference, index);
    }
    let (plugin, install) = owner;
    let manifest = &plugin.manifest;
    if name == manifest.name && reference.major == manifest.release.major {
        return index
            .plugin_kind(&plugin.hash, &reference.kind)
            .ok_or_else(|| {
                format!(
                    "{name} {} ({}) has no kind {}",
                    install.release,
                    scope_word(&install.scope),
                    reference.kind
                )
            });
    }
    chosen_kind(reference, space, plugins, lock, index)
}

/// One reference, resolved in `space` as a panel type of another plugin naming it would be
/// (`get_kind`). An unusable lockfile stops every reference but a built-in one. The error is the
/// reason it doesn't resolve.
pub fn space_kind(
    reference: &KindRef,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    index: &KindIndex,
) -> Result<Arc<Kind>, String> {
    if reference.plugin == "combine" {
        return built_in_kind(reference, index);
    }
    if let LockInput::Unusable(reason) = lock {
        return Err(format!("the plugin lockfile can't be used: {reason}"));
    }
    chosen_kind(reference, space, plugins, lock, index)
}

fn built_in_kind(reference: &KindRef, index: &KindIndex) -> Result<Arc<Kind>, String> {
    if reference.major != BUILT_IN_KIND_MAJOR {
        return Err(format!(
            "Combine's built-in kinds are at major {BUILT_IN_KIND_MAJOR}"
        ));
    }
    index
        .built_in(reference.major, &reference.kind)
        .ok_or_else(|| format!("Combine has no built-in kind combine/{}", reference.kind))
}

fn chosen_kind(
    reference: &KindRef,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    index: &KindIndex,
) -> Result<Arc<Kind>, String> {
    let name = reference.plugin.as_str();
    let Some(loaded) = chosen_install(name, reference.major, space, plugins) else {
        let (project, host) = installs_named(name, space, plugins);
        let has = installed_releases(project, host);
        return Err(if has.is_empty() {
            format!("the plugin {name} isn't installed")
        } else {
            format!("this host has {name} {}", has.join(" and "))
        });
    };
    let plugin = usable_install(loaded, lock).map_err(|stopped| stopped.1.message)?;
    index
        .plugin_kind(&plugin.hash, &reference.kind)
        .ok_or_else(|| {
            format!(
                "{name} {} ({}) has no kind {}",
                loaded.install.release,
                scope_word(&loaded.install.scope),
                reference.kind
            )
        })
}

#[derive(Debug, Default)]
pub(crate) struct SelectionKinds {
    fill: Option<SelectionBinding>,
    reads: Vec<SelectionBinding>,
    reads_default: bool,
    default_pending: bool,
    detail_sources: Vec<SelectionBinding>,
    detail_role: Option<bool>,
    page: Option<PageKeys>,
}

/// The keys of a page type, which fills no kind.
#[derive(Debug)]
struct PageKeys {
    reference: PluginRef,
    loads_for: Vec<String>,
    /// Each key it sets, with the plugin's own kind that sets it, if there is one.
    selects: Vec<(String, Option<Arc<Kind>>)>,
}

#[derive(Debug)]
struct SelectionBinding {
    reference: KindRef,
    kind: Option<Arc<Kind>>,
    pending: bool,
}

impl SelectionKinds {
    /// Match and exclusion are definitive; missing facts cannot authorize admission.
    pub(crate) fn follows_as_detail(&self, key: &str) -> Option<bool> {
        if self.detail_role == Some(false) {
            return Some(false);
        }
        let matches = self.default_read() == Some(key)
            || self
                .explicit_reads()
                .any(|kind| kind.selection().and_then(|selection| selection.sets()) == Some(key));
        if self.detail_role == Some(true) && matches {
            return Some(true);
        }
        if !matches && !self.reads_pending() {
            return Some(false);
        }
        None
    }

    fn reads_pending(&self) -> bool {
        // Without an accepted declaration, no bindings is not the same as no reads.
        self.fill.is_none()
            || self.default_pending
            || self.reads.iter().any(|read| read.pending)
            || (self.reads_default && self.fill.as_ref().is_some_and(|fill| fill.pending))
    }

    fn reads_detail_source(&self, source: &Kind, canonical_ref: &str) -> bool {
        use crate::core::canonical::canonical_json;

        let Some(setter) = source.selection() else {
            return false;
        };
        let Some(key) = setter.sets() else {
            return false;
        };
        if setter.value() != Some("/ref")
            || setter
                .schema()
                .is_none_or(|schema| canonical_json(schema.json()) != canonical_ref)
        {
            return false;
        }
        self.default_read() == Some(key)
            || self.explicit_reads().any(|read| {
                read.selection().is_some_and(|contract| {
                    contract.sets() == Some(key)
                        && contract.value() == Some("/ref")
                        && contract
                            .schema()
                            .is_some_and(|schema| canonical_json(schema.json()) == canonical_ref)
                })
            })
    }

    pub(crate) fn filled(&self) -> Option<&Arc<Kind>> {
        self.fill.as_ref()?.kind.as_ref()
    }

    pub(crate) fn explicit_reads(&self) -> impl Iterator<Item = &Arc<Kind>> {
        self.reads.iter().filter_map(|read| read.kind.as_ref())
    }

    pub(crate) fn default_read(&self) -> Option<&str> {
        if self.reads_default {
            self.filled()?.selection()?.reads()
        } else {
            None
        }
    }

    /// The keys a page type's loader runs again for.
    pub(crate) fn page_loads(&self) -> impl Iterator<Item = &str> {
        let page = self.page.iter();
        page.flat_map(|page| page.loads_for.iter().map(String::as_str))
    }

    /// The keys a page type sets, each with the plugin's own kind that sets it.
    pub(crate) fn page_selects(&self) -> impl Iterator<Item = (&str, Option<&Arc<Kind>>)> {
        let page = self.page.iter();
        page.flat_map(|page| page.selects.iter())
            .map(|(key, kind)| (key.as_str(), kind.as_ref()))
    }
}

/// The keys of the page type `reference` names. Without usable lock evidence they are those held
/// before that the type still has, each with the schema it had. A key whose own kind the plugin no
/// longer declares goes, and gets no other schema before the lockfile can be used.
fn page_keys(
    held: Option<PageKeys>,
    reference: &PluginRef,
    page: &PageType,
    plugin: &ApprovedPlugin,
    lock: Option<&LockInput<'_>>,
    index: &KindIndex,
) -> Option<PageKeys> {
    if lock.is_none() {
        let mut held = held.filter(|held| held.reference == *reference)?;
        held.loads_for.retain(|key| page.loads_for.contains(key));
        let declared = |kind: &Arc<Kind>| {
            let kinds = &plugin.manifest.kinds;
            kinds.iter().any(|name| name == kind.id().kind())
        };
        held.selects
            .retain(|(key, own)| page.selects.contains(key) && own.as_ref().is_none_or(declared));
        return Some(held);
    }
    // An install refuses a plugin whose own kinds set one key with different schemas.
    let own_kind = |key: &String| {
        index
            .plugin_kinds(&plugin.hash)
            .find(|kind| kind.selection().and_then(|s| s.sets()) == Some(key))
            .cloned()
    };
    Some(PageKeys {
        reference: reference.clone(),
        loads_for: page.loads_for.clone(),
        selects: page
            .selects
            .iter()
            .map(|key| (key.clone(), own_kind(key)))
            .collect(),
    })
}

/// Merge one member's binding facts. Unlike K2's runnable resolver, unavailable input
/// leaves matching facts in place, and an excluded or unavailable slot can't mask its peers.
/// Without usable lock evidence, an accepted catalogue or declaration can rule out a
/// binding, but can't supply a replacement kind.
pub(crate) fn resolve_selection_kinds(
    held: &mut SelectionKinds,
    reference: &PluginRef,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: Option<&LockInput<'_>>,
    index: &KindIndex,
) {
    let candidate = |name: &str, major| {
        chosen_install(name, major, space, plugins).filter(|candidate| {
            !lock.is_some_and(|lock| mismatched_pin(&candidate.install, lock).is_some())
        })
    };
    let owner = (!is_built_in_reference(reference))
        .then(|| candidate(&reference.plugin, reference.major))
        .flatten();
    let Some(owner) = owner else {
        *held = SelectionKinds {
            detail_role: Some(false),
            ..SelectionKinds::default()
        };
        return;
    };
    let Ok(plugin) = &owner.approved else {
        return;
    };
    let Some(panel) = plugin.manifest.panels.get(&reference.panel_type) else {
        *held = SelectionKinds {
            detail_role: Some(false),
            ..SelectionKinds::default()
        };
        return;
    };
    let Some(fill) = &panel.kind else {
        let before = held.page.take();
        *held = SelectionKinds {
            detail_role: Some(false),
            page: panel
                .page
                .as_ref()
                // A page that can't be used yet has no part in the selection.
                .filter(|_| page_types_allowed())
                .and_then(|page| page_keys(before, reference, page, plugin, lock, index)),
            ..SelectionKinds::default()
        };
        return;
    };
    held.page = None;
    let bind = |reference: &KindRef, previous: Option<SelectionBinding>| {
        let previous = previous.and_then(|binding| binding.kind);
        let (kind, unavailable) = if reference.plugin == "combine" {
            if lock.is_some() {
                (index.built_in(reference.major, &reference.kind), false)
            } else {
                (previous, true)
            }
        } else {
            let install = if reference.plugin == plugin.manifest.name
                && reference.major == plugin.manifest.release.major
            {
                Some(owner)
            } else {
                candidate(&reference.plugin, reference.major)
            };
            match install.map(|candidate| &candidate.approved) {
                None => (None, false),
                Some(Err(_)) => (previous, true),
                Some(Ok(plugin)) if plugin.manifest.kinds.contains(&reference.kind) => (
                    lock.and_then(|_| index.plugin_kind(&plugin.hash, &reference.kind))
                        .or(previous),
                    true,
                ),
                Some(Ok(_)) => (None, false),
            }
        };
        SelectionBinding {
            reference: reference.clone(),
            pending: unavailable && kind.is_none(),
            kind,
        }
    };

    let had_default = held.reads_default;
    let previous = held.fill.take().filter(|slot| slot.reference == *fill);
    let same_fill = previous.is_some();
    held.fill = Some(bind(fill, previous));
    let on_event = matches!(panel.refresh, RefreshPolicy::OnEvent { .. });
    // Without usable lock evidence, keep a default only if its established fill survives.
    let wants_default = panel.reads.is_none() && !on_event;
    held.reads_default =
        wants_default && (lock.is_some() || (had_default && same_fill && held.filled().is_some()));
    held.default_pending = wants_default && !held.reads_default;
    let mut previous = mem::take(&mut held.reads);
    if let Some(reads) = panel.reads.as_ref().filter(|_| !on_event) {
        held.reads = reads
            .iter()
            .map(|reference| {
                // Removing the first match pairs equal references by occurrence, not position.
                let old = previous
                    .iter()
                    .position(|slot| slot.reference == *reference)
                    .map(|at| previous.remove(at));
                bind(reference, old)
            })
            .collect();
    }
    let declared_sources = {
        plugin
            .manifest
            .detail_panels
            .iter()
            .filter(|(_, targets)| targets.contains(&reference.panel_type))
            .filter_map(|(source, _)| plugin.manifest.panels[source].kind.as_ref())
    };
    let built_in = fill.plugin == "combine"
        && fill.major == 1
        && matches!(
            fill.kind.as_str(),
            "issue-detail" | "pr-detail" | "checks" | "diff"
        );
    let mut previous = mem::take(&mut held.detail_sources);
    if !on_event && !built_in {
        held.detail_sources = declared_sources
            .map(|reference| {
                let old = previous
                    .iter()
                    .position(|slot| slot.reference == *reference)
                    .map(|at| previous.remove(at));
                bind(reference, old)
            })
            .collect();
    }
    held.detail_role = if on_event || (!built_in && held.detail_sources.is_empty()) {
        Some(false)
    } else if let Some(fill) = held.filled() {
        if !is_detail_fill(fill) || built_in {
            Some(is_detail_fill(fill))
        } else {
            use crate::core::{
                canonical::canonical_json,
                records::{RecordType, RecordTypeRegistry},
            };

            let canonical_ref = RecordTypeRegistry::shipped()
                .ok()
                .and_then(|registry| {
                    registry
                        .schema(RecordType::Issue)
                        .json()
                        .pointer("/properties/ref")
                })
                .map(canonical_json);
            if held
                .detail_sources
                .iter()
                .filter_map(|source| source.kind.as_deref())
                .any(|source| {
                    canonical_ref
                        .as_deref()
                        .is_some_and(|schema| held.reads_detail_source(source, schema))
                })
            {
                Some(true)
            } else if held.reads_pending()
                || held.detail_sources.iter().any(|source| source.pending)
            {
                None
            } else {
                Some(false)
            }
        }
    } else if held.fill.as_ref().is_some_and(|fill| fill.pending) {
        None
    } else {
        Some(false)
    };
}

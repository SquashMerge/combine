//! Resolving the kinds a panel type names, across the installed plugins and the built-in kinds
//! (SPEC.md, Kinds across plugins). Pure: no I/O.

use std::sync::Arc;

use super::installed::KindIndex;
use super::{Kind, BUILT_IN_KIND_MAJOR};
use crate::core::plugins::{
    chosen_install, installed_releases, installs_named, scope_word, usable_install, LockInput,
    Resolved,
};
use crate::core::trust::{ManifestRead, PanelKinds, Problem, ProblemCode};
use crate::model::{ApprovedPlugin, KindRef, PluginInstall, RefreshPolicy};
use crate::ports::LoadedPlugin;

/// The kinds the panel type of `resolved` fills and follows, in `space`: the kind it fills first,
/// then each `reads` entry in order, which must resolve, set a key, and set a key no earlier
/// entry sets. Without `reads`, the filled kind's own `selection.reads` is the one read, unless
/// the panel refreshes on events. The error is the `kind_missing` problem to show.
pub fn resolve_panel_kinds(
    resolved: &Resolved<'_>,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    index: &KindIndex,
) -> Result<PanelKinds, Problem> {
    let panel = resolved.panel_type;
    let Some(reference) = &panel.kind else {
        return Ok(PanelKinds::none());
    };
    let kind_of = |reference: &KindRef| {
        find_kind(
            reference,
            (&resolved.plugin, resolved.install),
            space,
            plugins,
            lock,
            index,
        )
    };
    let missing = |message: String| Problem::new(ProblemCode::KindMissing, message);

    let filled = kind_of(reference).map_err(|reason| {
        missing(format!(
            "This panel fills {reference}, which isn't installed on this host: {reason}"
        ))
    })?;
    let mut reads: Vec<ManifestRead> = Vec::new();
    match &panel.reads {
        Some(references) => {
            let mut earlier: Vec<(&KindRef, String)> = Vec::new();
            for reference in references {
                let kind = kind_of(reference).map_err(|reason| {
                    missing(format!(
                        "This panel follows {reference}, which isn't installed on this host: {reason}"
                    ))
                })?;
                let read = ManifestRead::reference(reference, &kind).ok_or_else(|| {
                    missing(format!(
                        "This panel follows {reference}, whose kind sets no key"
                    ))
                })?;
                let ManifestRead::Reference { key, .. } = &read else {
                    unreachable!("a reference read is a Reference");
                };
                if let Some((first, _)) = earlier.iter().find(|(_, other)| other == key) {
                    return Err(missing(format!(
                        "This panel follows {reference}, which sets {key} as {first} does"
                    )));
                }
                earlier.push((reference, key.clone()));
                reads.push(read);
            }
        }
        None if !matches!(panel.refresh, RefreshPolicy::OnEvent { .. }) => {
            reads.extend(ManifestRead::default_of(&filled));
        }
        None => {}
    }
    Ok(PanelKinds {
        filled: Some(filled),
        reads,
    })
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
        if reference.major != BUILT_IN_KIND_MAJOR {
            return Err(format!(
                "Combine's built-in kinds are at major {BUILT_IN_KIND_MAJOR}"
            ));
        }
        return index
            .built_in(reference.major, &reference.kind)
            .ok_or_else(|| format!("Combine has no built-in kind combine/{}", reference.kind));
    }
    let (plugin, install) = owner;
    let manifest = &plugin.manifest;
    let own = name == manifest.name && reference.major == manifest.release.major;
    let (hash, release, scope) = if own {
        (
            plugin.hash.as_str(),
            install.release,
            scope_word(&install.scope),
        )
    } else {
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
        (
            plugin.hash.as_str(),
            loaded.install.release,
            scope_word(&loaded.install.scope),
        )
    };
    index
        .plugin_kind(hash, &reference.kind)
        .ok_or_else(|| format!("{name} {release} ({scope}) has no kind {}", reference.kind))
}

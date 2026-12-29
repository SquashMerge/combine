//! The plugins a space offers for a panel picker: every plugin its host and its project install,
//! each with its panel types, parameters and availability (SPEC.md, Plugins). Pure: no I/O.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use serde_json::Value;

use super::kinds::{find_kind, Kind, KindIndex};
use super::plugins::{chosen_install, usable_install, Availability, LockInput};
use super::records::RecordType;
use crate::model::{KindRef, ParamSchema, Release, Scope};
use crate::ports::LoadedPlugin;

/// Whether a space can place a plugin's panels now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListedAvailability {
    Available,
    PluginUnavailable,
    LockfileMismatch,
    LockfileUnusable,
}

/// One panel type of a listed plugin.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedType {
    /// `<plugin>@<major>/<panel type>`.
    pub reference: String,
    pub panel_type: String,
    pub title: String,
    pub produces: String,
    /// The kind the type fills, if it fills one.
    pub fills: Option<String>,
    pub params: ParamSchema,
}

/// One plugin a space can see.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedPlugin {
    pub name: String,
    pub major: u32,
    pub release: Release,
    pub scope: Scope,
    pub description: Option<String>,
    pub availability: ListedAvailability,
    /// Set exactly when the plugin isn't `available`.
    pub message: Option<String>,
    /// In panel type order; empty when the plugin's files can't be used.
    pub types: Vec<ListedType>,
}

/// How far a space's settings have been read, and what they hold.
#[derive(Debug, Clone, PartialEq)]
pub enum SettingsView {
    /// The settings or the lockfile haven't had their first read.
    Loading,
    Missing,
    Loaded(BTreeMap<String, Value>),
    Unusable(String),
}

/// The plugin listing of one space.
#[derive(Debug, Clone, PartialEq)]
pub struct SpaceListing {
    pub plugins: Vec<ListedPlugin>,
    pub settings: SettingsView,
}

/// The panel types of `loaded`. A type that fills a kind `produces` that kind's record type as
/// `space` resolves it, else the kind's reference text.
fn types_of(
    loaded: &LoadedPlugin,
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    kinds: &KindIndex,
) -> Vec<ListedType> {
    let Ok(plugin) = &loaded.approved else {
        return Vec::new();
    };
    let name = &loaded.install.name;
    let major = loaded.install.release.major;
    plugin
        .manifest
        .panels
        .iter()
        .map(|(panel_type, panel)| ListedType {
            reference: format!("{name}@{major}/{panel_type}"),
            panel_type: panel_type.clone(),
            title: panel.title.clone(),
            produces: match (&panel.produces, &panel.kind) {
                _ if panel.page.is_some() => RecordType::Page.name().to_owned(),
                (Some(produces), _) => produces.clone(),
                (None, Some(reference)) => find_kind(
                    reference,
                    (plugin, &loaded.install),
                    space,
                    plugins,
                    lock,
                    kinds,
                )
                .map_or_else(|_| reference.to_string(), |kind| kind.record_type_name()),
                (None, None) => String::new(),
            },
            fills: panel.kind.as_ref().map(ToString::to_string),
            params: panel.params.clone(),
        })
        .collect()
}

fn listed(
    loaded: &LoadedPlugin,
    availability: ListedAvailability,
    message: Option<String>,
    types: Vec<ListedType>,
) -> ListedPlugin {
    ListedPlugin {
        name: loaded.install.name.clone(),
        major: loaded.install.release.major,
        release: loaded.install.release,
        scope: loaded.install.scope.clone(),
        description: loaded
            .approved
            .as_ref()
            .ok()
            .and_then(|plugin| plugin.manifest.description.clone()),
        availability,
        message,
        types,
    }
}

/// The plugins `space` can place, sorted by name and major: for each (name, major) the host
/// installs or the space's own project installs, the project's winning as `resolve` chooses it.
/// A plugin the lockfile can't be checked against is `lockfile_unusable`, and its types are listed
/// when its files loaded. A kind panel type's `produces` comes from `kinds`.
pub fn list_plugins(
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    kinds: &KindIndex,
) -> Vec<ListedPlugin> {
    let offered: BTreeSet<(&str, u32)> = plugins
        .iter()
        .filter(|loaded| match &loaded.install.scope {
            Scope::Host => true,
            Scope::Project(project) => project == space,
        })
        .map(|loaded| (loaded.install.name.as_str(), loaded.install.release.major))
        .collect();
    offered
        .into_iter()
        .filter_map(|(name, major)| chosen_install(name, major, space, plugins))
        .map(|loaded| {
            if let LockInput::Unusable(reason) = lock {
                let message = format!("the plugin lockfile can't be used: {reason}");
                return listed(
                    loaded,
                    ListedAvailability::LockfileUnusable,
                    Some(message),
                    types_of(loaded, space, plugins, lock, kinds),
                );
            }
            match usable_install(loaded, lock) {
                Ok(_) => listed(
                    loaded,
                    ListedAvailability::Available,
                    None,
                    types_of(loaded, space, plugins, lock, kinds),
                ),
                Err(stopped) => {
                    let (availability, problem) = *stopped;
                    match availability {
                        Availability::LockfileMismatch => listed(
                            loaded,
                            ListedAvailability::LockfileMismatch,
                            Some(problem.message),
                            types_of(loaded, space, plugins, lock, kinds),
                        ),
                        _ => listed(
                            loaded,
                            ListedAvailability::PluginUnavailable,
                            Some(problem.message),
                            Vec::new(),
                        ),
                    }
                }
            }
        })
        .collect()
}

/// One kind a space can fill, as `list_kinds` lists it.
#[derive(Debug, Clone, PartialEq)]
pub struct ListedKind {
    /// `<plugin>@<major>/<kind>`.
    pub reference: KindRef,
    pub kind: Arc<Kind>,
    /// The plugin's availability as `list_plugins` gives it; `None` for a built-in kind.
    pub availability: Option<ListedAvailability>,
}

/// The kinds a panel type in `space` can fill: the built-in kinds, then the kinds of each plugin
/// `list_plugins` lists, each part sorted by reference. A plugin whose files can't be used lists
/// no kinds.
pub fn list_kinds(
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
    kinds: &KindIndex,
) -> Vec<ListedKind> {
    let listed_kind = |kind: &Arc<Kind>, availability| ListedKind {
        reference: KindRef {
            plugin: kind.id().plugin().to_owned(),
            major: kind.major(),
            kind: kind.id().kind().to_owned(),
        },
        kind: Arc::clone(kind),
        availability,
    };
    let mut listed: Vec<ListedKind> = kinds
        .built_ins()
        .iter()
        .map(|kind| listed_kind(kind, None))
        .collect();
    listed.sort_by_cached_key(|entry| entry.reference.to_string());
    let mut plugin_kinds = Vec::new();
    for plugin in list_plugins(space, plugins, lock, kinds) {
        let Some(loaded) = chosen_install(&plugin.name, plugin.major, space, plugins) else {
            continue;
        };
        let Ok(approved) = &loaded.approved else {
            continue;
        };
        plugin_kinds.extend(
            kinds
                .plugin_kinds(&approved.hash)
                .map(|kind| listed_kind(kind, Some(plugin.availability))),
        );
    }
    plugin_kinds.sort_by_cached_key(|entry| entry.reference.to_string());
    listed.append(&mut plugin_kinds);
    listed
}

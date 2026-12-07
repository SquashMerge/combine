//! The plugins a space offers for a panel picker: every plugin its host and its project install,
//! each with its panel types, parameters and availability (SPEC.md, Plugins). Pure: no I/O.

use std::collections::{BTreeMap, BTreeSet};

use serde_json::Value;

use super::plugins::{chosen_install, usable_install, Availability, LockInput};
use crate::model::{ParamSchema, Release, Scope};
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

fn types_of(loaded: &LoadedPlugin) -> Vec<ListedType> {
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
            produces: panel.produces.clone().unwrap_or_else(|| {
                panel
                    .kind
                    .as_ref()
                    .map_or_else(String::new, ToString::to_string)
            }),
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
/// when its files loaded.
pub fn list_plugins(
    space: &str,
    plugins: &[LoadedPlugin],
    lock: &LockInput<'_>,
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
                    types_of(loaded),
                );
            }
            match usable_install(loaded, lock) {
                Ok(_) => listed(
                    loaded,
                    ListedAvailability::Available,
                    None,
                    types_of(loaded),
                ),
                Err(stopped) => {
                    let (availability, problem) = *stopped;
                    match availability {
                        Availability::LockfileMismatch => listed(
                            loaded,
                            ListedAvailability::LockfileMismatch,
                            Some(problem.message),
                            types_of(loaded),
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

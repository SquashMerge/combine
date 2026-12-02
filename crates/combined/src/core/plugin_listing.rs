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
            produces: panel.produces.clone(),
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

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::model::{
        parse_plugin_manifest, ApprovedPlugin, LockEntry, PluginInstall, PluginLock,
    };

    fn manifest(name: &str, release: &str, panels: &str) -> String {
        format!(
            r#"{{"version":1,"name":"{name}","release":"{release}","description":"about {name}",
"capabilities":{{"cli":[]}},"panels":{panels}}}"#
        )
    }

    const PANELS: &str = r#"{
 "zeta":{"title":"Zeta","produces":"combine/issue@1","loader":"l.js"},
 "alpha":{"title":"Alpha","produces":"combine/issue@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
   "project":{"type":"string","x-combine-setting":"jira.project"},
   "limit":{"type":"integer","default":100}}}}}"#;

    fn loaded(scope: Scope, text: &str, hash: &str) -> LoadedPlugin {
        let manifest = parse_plugin_manifest(text.as_bytes()).unwrap();
        LoadedPlugin {
            install: PluginInstall {
                scope,
                name: manifest.name.clone(),
                release: manifest.release,
                hash: hash.to_owned(),
                at_ms: 0,
            },
            approved: Ok(Arc::new(ApprovedPlugin {
                manifest,
                hash: hash.to_owned(),
                loaders: BTreeMap::new(),
            })),
        }
    }

    fn project(path: &str) -> Scope {
        Scope::Project(path.to_owned())
    }

    #[test]
    fn plugins_are_sorted_by_name_and_major_and_types_by_panel_type() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("zed", "1.0.0", PANELS), "z1"),
            loaded(project("/p"), &manifest("jira", "2.0.0", PANELS), "j2"),
            loaded(Scope::Host, &manifest("jira", "1.4.0", PANELS), "j1"),
        ];
        let listing = list_plugins("/p", &plugins, &LockInput::Missing);
        let names: Vec<(&str, u32)> = listing
            .iter()
            .map(|plugin| (plugin.name.as_str(), plugin.major))
            .collect();
        assert_eq!(names, [("jira", 1), ("jira", 2), ("zed", 1)]);
        let jira = &listing[0];
        assert_eq!(jira.availability, ListedAvailability::Available);
        assert_eq!(jira.message, None);
        assert_eq!(jira.description.as_deref(), Some("about jira"));
        assert_eq!(jira.release.to_string(), "1.4.0");
        let types: Vec<&str> = jira.types.iter().map(|t| t.reference.as_str()).collect();
        assert_eq!(types, ["jira@1/alpha", "jira@1/zeta"]);
        assert!(jira.types[0].params.required.contains("project"));
    }

    #[test]
    fn a_project_install_wins_for_its_own_space_only() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "host"),
            loaded(project("/p"), &manifest("jira", "1.1.0", PANELS), "proj"),
        ];
        let own = list_plugins("/p", &plugins, &LockInput::Missing);
        assert_eq!(own.len(), 1);
        assert_eq!(own[0].scope, project("/p"));
        assert_eq!(own[0].release.to_string(), "1.1.0");
        let other = list_plugins("/q", &plugins, &LockInput::Missing);
        assert_eq!(other.len(), 1);
        assert_eq!(other[0].scope, Scope::Host);
    }

    #[test]
    fn a_project_install_of_another_major_lists_beside_the_hosts() {
        let plugins = vec![
            loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "host"),
            loaded(project("/p"), &manifest("jira", "2.0.0", PANELS), "proj"),
        ];
        let listing = list_plugins("/p", &plugins, &LockInput::Missing);
        let seen: Vec<(u32, Scope)> = listing
            .iter()
            .map(|plugin| (plugin.major, plugin.scope.clone()))
            .collect();
        assert_eq!(seen, [(1, Scope::Host), (2, project("/p"))]);
    }

    #[test]
    fn an_install_whose_files_cant_be_used_is_unavailable_with_no_types() {
        let mut broken = loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "h");
        broken.approved = Err("a file changed".to_owned());
        let listing = list_plugins("/p", &[broken], &LockInput::Missing);
        assert_eq!(
            listing[0].availability,
            ListedAvailability::PluginUnavailable
        );
        assert_eq!(
            listing[0].message.as_deref(),
            Some("jira 1.0.0 (for this host) can't be used: a file changed")
        );
        assert!(listing[0].types.is_empty());
        assert_eq!(listing[0].description, None);
    }

    #[test]
    fn a_lockfile_that_pins_another_copy_is_a_mismatch_that_keeps_the_types() {
        let plugin = loaded(
            Scope::Host,
            &manifest("jira", "1.0.0", PANELS),
            &"a".repeat(64),
        );
        let lock = PluginLock {
            entries: BTreeMap::from([(
                "jira".to_owned(),
                LockEntry {
                    release: plugin.install.release,
                    hash: "b".repeat(64),
                },
            )]),
        };
        let listing = list_plugins(
            "/p",
            std::slice::from_ref(&plugin),
            &LockInput::Loaded(&lock),
        );
        assert_eq!(
            listing[0].availability,
            ListedAvailability::LockfileMismatch
        );
        assert!(listing[0].message.as_deref().is_some_and(
            |text| text.starts_with("the project's plugins.lock.json pins jira 1.0.0")
        ));
        assert_eq!(listing[0].types.len(), 2);
        let lock = PluginLock {
            entries: BTreeMap::from([(
                "jira".to_owned(),
                LockEntry {
                    release: plugin.install.release,
                    hash: "a".repeat(64),
                },
            )]),
        };
        let listing = list_plugins("/p", &[plugin], &LockInput::Loaded(&lock));
        assert_eq!(listing[0].availability, ListedAvailability::Available);
    }

    #[test]
    fn an_unusable_lockfile_marks_every_plugin_and_lists_the_loaded_types() {
        let good = loaded(Scope::Host, &manifest("jira", "1.0.0", PANELS), "a");
        let mut broken = loaded(Scope::Host, &manifest("zed", "1.0.0", PANELS), "z");
        broken.approved = Err("gone".to_owned());
        let listing = list_plugins("/p", &[good, broken], &LockInput::Unusable("bad json"));
        for plugin in &listing {
            assert_eq!(plugin.availability, ListedAvailability::LockfileUnusable);
            assert_eq!(
                plugin.message.as_deref(),
                Some("the plugin lockfile can't be used: bad json")
            );
        }
        assert_eq!(listing[0].types.len(), 2);
        assert!(listing[1].types.is_empty());
    }
}

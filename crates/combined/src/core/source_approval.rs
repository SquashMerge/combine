//! Whether a plugin panel's plugin still has a source to approve, and which install to review
//! for it. Pure.

use std::sync::Arc;

use combine_protocol::{PluginHome, PluginTarget};

use crate::core::plugins::EventInstall;
use crate::model::{EntryState, HostSettings, Scope};

/// The install that serves a resolved plugin panel and the sources its manifest declares.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PanelSources {
    pub install: Arc<EventInstall>,
    /// CLI labels.
    pub cli: Arc<[String]>,
    /// MCP `server/tool` names.
    pub mcp: Arc<[String]>,
}

impl PanelSources {
    /// The install as its record names it, while `settings` don't approve every declared source:
    /// one isn't set up, isn't approved or changed since it was approved.
    pub fn to_review(&self, settings: &HostSettings) -> Option<PluginTarget> {
        let cli = |label: &String| {
            settings
                .entry(label)
                .is_some_and(|entry| settings.state(entry) == EntryState::Approved)
        };
        let mcp = |name: &String| {
            name.split_once('/').is_some_and(|(label, tool)| {
                settings.mcp().server(label).is_some_and(|server| {
                    let approved = settings.mcp().effective_tools(server);
                    approved.iter().any(|approved| approved == tool)
                })
            })
        };
        if self.cli.iter().all(cli) && self.mcp.iter().all(mcp) {
            return None;
        }
        Some(PluginTarget {
            name: self.install.name.clone(),
            scope: match &self.install.scope {
                Scope::Host => PluginHome::Host {},
                Scope::Project(path) => PluginHome::Project { path: path.clone() },
            },
        })
    }
}

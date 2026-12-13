//! The host's settings.json, as the daemon last read it.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::watch;

use super::McpTool;
use crate::model::{EntryState, HostSettings, McpServer, SettingsError};

/// What the last read of settings.json found.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum SettingsState {
    /// There is no settings.json, or no place for one.
    #[default]
    Missing,
    Loaded,
    /// The file was refused; the snapshot keeps the last good settings.
    Invalid(SettingsError),
}

impl SettingsState {
    /// The stable lower-case spelling.
    pub fn as_str(&self) -> &'static str {
        match self {
            SettingsState::Missing => "missing",
            SettingsState::Loaded => "loaded",
            SettingsState::Invalid(_) => "invalid",
        }
    }
}

/// The settings now in force.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsSnapshot {
    pub settings: Arc<HostSettings>,
    pub state: SettingsState,
    /// Goes up each time `settings` is replaced.
    pub generation: u64,
}

impl SettingsSnapshot {
    /// The empty settings, missing, at generation 0.
    pub fn missing() -> SettingsSnapshot {
        SettingsSnapshot {
            settings: Arc::new(HostSettings::empty()),
            state: SettingsState::Missing,
            generation: 0,
        }
    }
}

/// Where the daemon reads the CLI allowlist and its approvals from.
pub trait SettingsWatch: Send + Sync {
    /// The settings now in force; never blocks on the file.
    fn current(&self) -> SettingsSnapshot;

    /// Snapshot-only settings providers have no publication fence and cannot grant MCP access.
    fn mcp_grant(&self, _tool: &McpTool) -> Option<McpGrant> {
        None
    }
}

#[derive(Clone)]
pub struct McpGrant(Arc<Grant>);

struct Grant {
    generation: u64,
    gate: Arc<Mutex<()>>,
    current: watch::Sender<bool>,
    definition: McpDefinition,
    tool: McpTool,
}

/// Lifetime of one continuously approved server definition, independent of its tool grants.
#[derive(Clone)]
pub struct McpDefinition(Arc<Definition>);

struct Definition {
    server: McpServer,
    current: watch::Sender<bool>,
}

impl McpDefinition {
    pub fn server(&self) -> &McpServer {
        &self.0.server
    }

    pub fn same_lifetime(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_current(&self) -> bool {
        *self.0.current.borrow()
    }

    pub async fn revoked(&self) {
        let _ = self
            .0
            .current
            .subscribe()
            .wait_for(|current| !*current)
            .await;
    }
}

impl PartialEq for McpGrant {
    fn eq(&self, other: &Self) -> bool {
        self.generation() == other.generation()
    }
}

impl Eq for McpGrant {}

impl Hash for McpGrant {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.generation().hash(state);
    }
}

impl McpGrant {
    pub fn generation(&self) -> u64 {
        self.0.generation
    }

    pub fn server(&self) -> &McpServer {
        self.definition().server()
    }

    pub fn definition(&self) -> &McpDefinition {
        &self.0.definition
    }

    pub fn tool(&self) -> &McpTool {
        &self.0.tool
    }

    pub fn is_current(&self) -> bool {
        *self.0.current.borrow()
    }

    pub async fn revoked(&self) {
        let _ = self
            .0
            .current
            .subscribe()
            .wait_for(|current| !*current)
            .await;
    }

    /// Commit a nonblocking start marker under the publication gate. The callback must
    /// not do I/O, wait for anything, or call back into the publisher.
    pub fn try_admit_start<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let gate = self.0.gate.lock().unwrap();
        if !self.is_current() {
            drop(gate);
            return None;
        }
        Some(commit())
    }
}

/// Keep this beside the snapshot under the publisher's existing lock. `publish` also
/// orders the snapshot replacement and grant transition with admissions on old handles.
#[derive(Default)]
pub struct McpGrants {
    gate: Arc<Mutex<()>>,
    definitions: BTreeMap<(String, String), McpDefinition>,
    handles: BTreeMap<(String, String, String), McpGrant>,
}

impl McpGrants {
    pub fn get(&self, tool: &McpTool) -> Option<McpGrant> {
        self.handles
            .values()
            .find(|grant| grant.tool() == tool)
            .cloned()
    }

    pub fn publish(&mut self, settings: &HostSettings, replace_snapshot: impl FnOnce()) {
        static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

        let _gate = self.gate.lock().unwrap();
        let mut next = BTreeMap::new();
        let mut definitions = BTreeMap::new();
        let mcp = settings.mcp();
        for server in mcp.servers() {
            if mcp.state(server) != EntryState::Approved {
                continue;
            }
            let identity = (server.label.clone(), server.definition_hash.clone());
            let definition = self.definitions.remove(&identity).unwrap_or_else(|| {
                McpDefinition(Arc::new(Definition {
                    server: server.clone(),
                    current: watch::Sender::new(true),
                }))
            });
            for name in mcp.effective_tools(server) {
                let Ok(tool) = McpTool::new(&server.label, name) else {
                    continue;
                };
                let key = (
                    server.label.clone(),
                    server.definition_hash.clone(),
                    name.clone(),
                );
                let grant = self.handles.remove(&key).unwrap_or_else(|| {
                    McpGrant(Arc::new(Grant {
                        generation: NEXT_GENERATION.fetch_add(1, Ordering::Relaxed),
                        gate: Arc::clone(&self.gate),
                        current: watch::Sender::new(true),
                        definition: definition.clone(),
                        tool,
                    }))
                });
                next.insert(key, grant);
            }
            definitions.insert(identity, definition);
        }
        for removed in self.handles.values() {
            removed.0.current.send_replace(false);
        }
        for removed in self.definitions.values() {
            removed.0.current.send_replace(false);
        }
        self.handles = next;
        self.definitions = definitions;
        replace_snapshot();
    }
}

impl Drop for McpGrants {
    fn drop(&mut self) {
        let _gate = self.gate.lock().unwrap();
        for grant in self.handles.values() {
            grant.0.current.send_replace(false);
        }
        for definition in self.definitions.values() {
            definition.0.current.send_replace(false);
        }
    }
}

/// No settings: every read answers [`SettingsSnapshot::missing`].
#[derive(Debug, Clone, Copy, Default)]
pub struct NoSettings;

impl SettingsWatch for NoSettings {
    fn current(&self) -> SettingsSnapshot {
        SettingsSnapshot::missing()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::parse_host_settings;

    fn approved(tools: &[&str]) -> HostSettings {
        let mut file = serde_json::json!({
            "version":1, "mcp":{"servers":[{"label":"host","transport":"http","url":"https://example.test/mcp"}]}
        });
        let bare = parse_host_settings(&file.to_string()).unwrap();
        file["mcp"]["approvals"]["host"] = serde_json::json!({
            "hash":bare.mcp().servers()[0].definition_hash, "tools":tools
        });
        parse_host_settings(&file.to_string()).unwrap()
    }

    #[tokio::test]
    async fn publication_invalidates_only_removed_tools_and_renewal_has_a_new_identity() {
        let mut grants = McpGrants::default();
        let read = McpTool::new("host", "Read").unwrap();
        let other = McpTool::new("host", "Other").unwrap();
        let both = approved(&["Read", "Other"]);
        grants.publish(&both, || {});
        let read_first = grants.get(&read).unwrap();
        let other_first = grants.get(&other).unwrap();
        assert!(read_first.try_admit_start(|| true).unwrap());
        let wait = tokio::spawn({
            let read_first = read_first.clone();
            async move { read_first.revoked().await }
        });
        grants.publish(&approved(&["Other"]), || {});
        tokio::time::timeout(std::time::Duration::from_secs(2), wait)
            .await
            .unwrap()
            .unwrap();
        assert!(!read_first.is_current());
        assert!(read_first
            .try_admit_start(|| panic!("old grant admitted a start"))
            .is_none());
        assert!(grants.get(&read).is_none());
        assert!(other_first.is_current());
        assert_eq!(
            grants.get(&other).unwrap().generation(),
            other_first.generation()
        );
        grants.publish(&both, || {});
        assert_ne!(
            grants.get(&read).unwrap().generation(),
            read_first.generation()
        );
        assert!(!read_first.is_current());
        let read_renewed = grants.get(&read).unwrap();
        assert!(read_renewed.is_current());
        assert!(read_first
            .definition()
            .same_lifetime(read_renewed.definition()));

        grants.publish(&HostSettings::empty(), || {});
        grants.publish(&both, || {});
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            read_renewed.definition().revoked(),
        )
        .await
        .unwrap();
        let next = grants.get(&read).unwrap();
        assert_eq!(
            read_renewed.server().definition_hash,
            next.server().definition_hash
        );
        assert!(!read_renewed.definition().same_lifetime(next.definition()));
        assert!(next.definition().is_current());
    }

    #[test]
    fn snapshot_only_provider_cannot_admit_an_mcp_start() {
        struct SnapshotOnly(SettingsSnapshot);
        impl SettingsWatch for SnapshotOnly {
            fn current(&self) -> SettingsSnapshot {
                self.0.clone()
            }
        }
        let watch = SnapshotOnly(SettingsSnapshot {
            settings: Arc::new(approved(&["Read"])),
            state: SettingsState::Loaded,
            generation: 1,
        });
        assert!(watch
            .mcp_grant(&McpTool::new("host", "Read").unwrap())
            .is_none());
    }
}

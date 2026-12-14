//! The host's settings.json, as the daemon last read it.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use super::{ChangeSignal, McpTool};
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
    current: Current,
    definition: McpDefinition,
    tool: McpTool,
}

/// Whether a grant or definition is still in force, and a signal for those waiting on its end.
struct Current {
    current: AtomicBool,
    changed: ChangeSignal,
}

impl Current {
    fn new() -> Current {
        Current {
            current: AtomicBool::new(true),
            changed: ChangeSignal::new(),
        }
    }

    fn get(&self) -> bool {
        self.current.load(Ordering::SeqCst)
    }

    fn revoke(&self) {
        self.current.store(false, Ordering::SeqCst);
        self.changed.notify();
    }

    async fn revoked(&self) {
        // Listen before reading the flag, so a revoke between the read and the wait wakes it.
        let mut changed = self.changed.listen();
        while self.get() {
            changed.changed().await;
        }
    }
}

/// Lifetime of one continuously approved server definition, independent of its tool grants.
#[derive(Clone)]
pub struct McpDefinition(Arc<Definition>);

struct Definition {
    server: McpServer,
    current: Current,
}

impl McpDefinition {
    pub fn server(&self) -> &McpServer {
        &self.0.server
    }

    pub fn same_lifetime(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    pub fn is_current(&self) -> bool {
        self.0.current.get()
    }

    pub async fn revoked(&self) {
        self.0.current.revoked().await;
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
        self.0.current.get()
    }

    pub async fn revoked(&self) {
        self.0.current.revoked().await;
    }

    /// Commit a nonblocking start marker under the publication gate. The callback must
    /// not do I/O, wait for anything, or call back into the publisher.
    pub fn try_admit_start<T>(&self, commit: impl FnOnce() -> T) -> Option<T> {
        let gate = self.0.gate.lock().unwrap_or_else(PoisonError::into_inner);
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

        let _gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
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
                    current: Current::new(),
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
                        current: Current::new(),
                        definition: definition.clone(),
                        tool,
                    }))
                });
                next.insert(key, grant);
            }
            definitions.insert(identity, definition);
        }
        for removed in self.handles.values() {
            removed.0.current.revoke();
        }
        for removed in self.definitions.values() {
            removed.0.current.revoke();
        }
        self.handles = next;
        self.definitions = definitions;
        replace_snapshot();
    }
}

impl Drop for McpGrants {
    fn drop(&mut self) {
        let _gate = self.gate.lock().unwrap_or_else(PoisonError::into_inner);
        for grant in self.handles.values() {
            grant.0.current.revoke();
        }
        for definition in self.definitions.values() {
            definition.0.current.revoke();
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

#![cfg(feature = "test-support")]
//! A [`HostTrust`] a test sets by hand: the installs, their approved copies and the approvals.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::adapters::fs::host_trust::check_event_schema;
use crate::model::{
    parse_plugin_manifest_with_events, plugin_hash, ApprovedPlugin, ContentHash, ManifestApproval,
    Origin, PageFileInfo, PluginInstall, PopupApproval, Scope, TrustFile, ValueApproval,
};
use crate::ports::{
    HostTrust, HostTrustSnapshot, LoadedPlugin, PageFile, PageWrite, TrustState, TrustWriteError,
};

struct State {
    snapshot: HostTrustSnapshot,
    recorded: Vec<ManifestApproval>,
    recorded_popups: Vec<PopupApproval>,
    recorded_values: Vec<ValueApproval>,
    fail_records: bool,
    writes: usize,
    staged: Vec<LoadedPlugin>,
    /// The files of the installs, by the plugin's hash and the path.
    store: BTreeMap<(String, String), Vec<u8>>,
    hooks: Vec<Arc<dyn Fn() + Send + Sync>>,
}

/// Trust state held in memory. Every change bumps the generation and calls the registered hooks.
pub struct FixedHostTrust {
    state: Mutex<State>,
}

impl Default for FixedHostTrust {
    fn default() -> Self {
        FixedHostTrust::new()
    }
}

impl FixedHostTrust {
    /// Nothing installed and nothing approved, state `Missing`.
    pub fn new() -> FixedHostTrust {
        FixedHostTrust {
            state: Mutex::new(State {
                snapshot: HostTrustSnapshot::missing(),
                recorded: Vec::new(),
                recorded_popups: Vec::new(),
                recorded_values: Vec::new(),
                fail_records: false,
                writes: 0,
                staged: Vec::new(),
                store: BTreeMap::new(),
                hooks: Vec::new(),
            }),
        }
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Applies `change` to the snapshot, bumps the generation and calls the hooks.
    fn update(&self, change: impl FnOnce(&mut State)) {
        let hooks = {
            let mut state = self.state();
            change(&mut state);
            state.snapshot.generation += 1;
            state.hooks.clone()
        };
        for hook in hooks {
            hook();
        }
    }

    /// Replaces the file and the plugins, in state `Loaded`.
    pub fn set(&self, file: TrustFile, plugins: Vec<LoadedPlugin>) {
        self.update(|state| {
            state.snapshot.state = TrustState::Loaded;
            state.snapshot.file = Arc::new(file);
            state.snapshot.plugins = Arc::new(plugins);
        });
    }

    /// Puts `files` in a folder no install names, for [`HostTrust::read_copy`] to find by their
    /// plugin hash, which it returns.
    pub fn stage(&self, scope: Scope, files: &[(&str, &str)]) -> String {
        let loaded = loaded(scope, files);
        let hash = loaded.install.hash.clone();
        self.state().staged.push(loaded);
        hash
    }

    /// Installs a plugin from `files` (path and text), checking the manifest but not its kind
    /// files or loaders. Returns the plugin hash.
    pub fn install(&self, scope: Scope, files: &[(&str, &str)]) -> String {
        let loaded = loaded(scope, files);
        let install = loaded.install.clone();
        let hash = install.hash.clone();
        let (file, mut plugins) = {
            let state = self.state();
            (
                (*state.snapshot.file).clone(),
                (*state.snapshot.plugins).clone(),
            )
        };
        let file = file
            .with_install(install.clone())
            .unwrap_or_else(|error| panic!("the test install is refused: {error}"));
        plugins.retain(|plugin| {
            plugin.install.scope != install.scope || plugin.install.name != install.name
        });
        plugins.push(loaded);
        for (path, text) in files {
            self.change_stored(&hash, path, text);
        }
        self.set(file, plugins);
        hash
    }

    /// Writes over a file in the copy of the plugin `hash`, which nobody is told of.
    pub fn change_stored(&self, hash: &str, path: &str, text: &str) {
        let at = (hash.to_string(), path.to_string());
        self.state().store.insert(at, text.as_bytes().to_vec());
    }

    /// Removes the install of the plugin `name` in `scope` from the loaded plugins, as an
    /// uninstall does; the trust file keeps its record.
    pub fn uninstall(&self, scope: &Scope, name: &str) {
        self.update(|state| {
            let mut plugins = (*state.snapshot.plugins).clone();
            plugins.retain(|plugin| plugin.install.scope != *scope || plugin.install.name != name);
            state.snapshot.plugins = Arc::new(plugins);
        });
    }

    /// Makes every install of `hash` unavailable for `reason`.
    pub fn break_plugin(&self, hash: &str, reason: &str) {
        self.update(|state| {
            let mut plugins = (*state.snapshot.plugins).clone();
            for plugin in plugins.iter_mut().filter(|p| p.install.hash == hash) {
                plugin.approved = Err(reason.to_string());
            }
            state.snapshot.plugins = Arc::new(plugins);
        });
    }

    /// Adds a user approval of the manifest `hash`.
    pub fn approve(&self, hash: &str, space: &str, panel: &str, settings: BTreeMap<String, Value>) {
        self.update(|state| {
            state.snapshot.state = TrustState::Loaded;
            state.snapshot.file = Arc::new(state.snapshot.file.with_approval(ManifestApproval {
                hash: hash.to_string(),
                space: space.to_string(),
                panel: panel.to_string(),
                origin: Origin::User,
                at_ms: 0,
                settings,
            }));
        });
    }

    /// The approvals written through [`HostTrust::record`], in order.
    pub fn recorded(&self) -> Vec<ManifestApproval> {
        self.state().recorded.clone()
    }

    /// The approvals written through [`HostTrust::record_popup`], in order.
    pub fn recorded_popups(&self) -> Vec<PopupApproval> {
        self.state().recorded_popups.clone()
    }

    /// Replaces trust.json's approvals and values, as an edit of the file does. The installs stay.
    pub fn set_file(&self, file: TrustFile) {
        self.update(|state| state.snapshot.file = Arc::new(file));
    }

    /// How many times approvals were written, however many each write held.
    pub fn writes(&self) -> usize {
        self.state().writes
    }

    /// The value approvals written through [`HostTrust::record_value`], in order.
    pub fn recorded_values(&self) -> Vec<ValueApproval> {
        self.state().recorded_values.clone()
    }

    /// While set, [`HostTrust::record`] and [`HostTrust::record_value`] fail.
    pub fn fail_records(&self, fail: bool) {
        self.state().fail_records = fail;
    }
}

/// The plugin `files` make, loaded for `scope`.
fn loaded(scope: Scope, files: &[(&str, &str)]) -> LoadedPlugin {
    let refs: Vec<(&str, &[u8])> = files
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect();
    let hash = plugin_hash(&refs);
    let manifest_text = files
        .iter()
        .find(|(path, _)| *path == "plugin.json")
        .map(|(_, text)| *text)
        .unwrap_or_default();
    let manifest = parse_plugin_manifest_with_events(manifest_text.as_bytes(), check_event_schema)
        .unwrap_or_else(|error| panic!("the test plugin.json is refused: {error}"));
    let loaders = manifest
        .panels
        .values()
        .filter_map(|panel| {
            files
                .iter()
                .find(|(path, _)| *path == panel.loader)
                .map(|(path, text)| ((*path).to_string(), Arc::<str>::from(*text)))
        })
        .collect();
    let kinds = manifest
        .kinds
        .iter()
        .filter_map(|name| {
            let path = format!("kinds/{name}.json");
            files
                .iter()
                .find(|(file, _)| *file == path)
                .map(|(_, text)| (name.clone(), Arc::<[u8]>::from(text.as_bytes())))
        })
        .collect();
    let page_files = PageFileInfo::of(&manifest, &refs);
    let install = PluginInstall {
        scope,
        name: manifest.name.clone(),
        release: manifest.release,
        hash: hash.clone(),
        at_ms: 0,
    };
    let approved = Arc::new(ApprovedPlugin {
        manifest,
        hash,
        loaders,
        kinds,
        page_files,
    });
    LoadedPlugin {
        install,
        approved: Ok(approved),
    }
}

impl HostTrust for FixedHostTrust {
    fn current(&self) -> HostTrustSnapshot {
        self.state().snapshot.clone()
    }

    fn on_change(&self, wake: Box<dyn Fn() + Send + Sync>) {
        self.state().hooks.push(Arc::from(wake));
    }

    fn record_all(&self, approvals: Vec<ManifestApproval>) -> Result<(), TrustWriteError> {
        if self.state().fail_records {
            return Err(TrustWriteError::Io("a scripted failure".to_string()));
        }
        let file = self.current().file.with_approvals(approvals.clone());
        let file = file.ok_or(TrustWriteError::Full)?;
        self.update(|state| {
            state.writes += 1;
            state.recorded.extend(approvals);
            state.snapshot.file = Arc::new(file);
            state.snapshot.state = TrustState::Loaded;
        });
        Ok(())
    }

    fn record_popup(&self, approval: PopupApproval) -> Result<(), TrustWriteError> {
        if self.state().fail_records {
            return Err(TrustWriteError::Io("a scripted failure".to_string()));
        }
        self.update(|state| {
            state.writes += 1;
            state.recorded_popups.push(approval.clone());
            state.snapshot.state = TrustState::Loaded;
            state.snapshot.file = Arc::new(state.snapshot.file.with_popup(approval));
        });
        Ok(())
    }

    fn record_values(&self, approvals: Vec<ValueApproval>) -> Result<(), TrustWriteError> {
        if self.state().fail_records {
            return Err(TrustWriteError::Io("a scripted failure".to_string()));
        }
        let file = self.current().file.with_values(&approvals);
        let file = file.ok_or(TrustWriteError::Full)?;
        self.update(|state| {
            state.recorded_values.extend(approvals);
            state.snapshot.state = TrustState::Loaded;
            state.snapshot.file = Arc::new(file);
        });
        Ok(())
    }

    fn read_copy(&self, _: &Path, install: &PluginInstall) -> Option<LoadedPlugin> {
        let state = self.state();
        let same = |copy: &&LoadedPlugin| copy.install == *install;
        state.staged.iter().find(same).cloned()
    }

    fn read_page_file(&self, hash: &str, path: &str, file: &PageFile) -> Option<Vec<u8>> {
        let state = self.state();
        let bytes = state.store.get(&(hash.to_string(), path.to_string()))?;
        (ContentHash(Sha256::digest(bytes).into()) == file.hash).then(|| bytes.clone())
    }

    fn forget_value(&self, approval: &ValueApproval) -> Result<(), TrustWriteError> {
        if self.state().fail_records {
            return Err(TrustWriteError::Io("a scripted failure".to_string()));
        }
        self.update(|state| {
            let (space, key) = (&approval.space, &approval.key);
            let file = &state.snapshot.file;
            state.snapshot.file = Arc::new(file.without_value(space, key, &approval.value));
        });
        Ok(())
    }

    fn write_page(&self, write: PageWrite) -> Result<(), TrustWriteError> {
        if self.state().fail_records {
            return Err(TrustWriteError::Io("a scripted failure".to_string()));
        }
        let mut result = Ok(());
        self.update(|state| match write.apply(&state.snapshot.file) {
            Some(file) => {
                state.snapshot.state = TrustState::Loaded;
                state.snapshot.file = Arc::new(file);
            }
            None => result = Err(TrustWriteError::Changed),
        });
        result
    }
}

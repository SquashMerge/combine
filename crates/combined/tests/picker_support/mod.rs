#![cfg(feature = "test-support")]
#![allow(dead_code)]
//! Test support for the panel picker on the client wire: a daemon with two plugins installed, a
//! held loader engine, a fixed host trust and a client that watches the project's space. It
//! sends `create_and_place` and `save_setting` and reads their answers and the `space_plugins`
//! listings the client's decoder sets aside.

use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, ErrorMessage, ExecutionManifest,
    GetExecutionManifest, Layout, PanelSummary, Panels, RequestId, SaveSetting, ScalarValue,
    SettingsState, SpacePlugins, TermId,
};
use combined::core::{LayoutTiming, LAYOUT_FILE};
use combined::model::{Scope, SpaceId};
use combined::testing::{FixedHostTrust, HeldLoaderEngine, MemoryFileStore, WireClient};
use serde_json::{json, Value};

use crate::panel_support::{watch_panels, PanelRig, PanelServerConfig, ANSWER_WAIT, START_WALL_MS};

/// How long a test waits to be sure nothing is sent.
pub const QUIET: Duration = Duration::from_millis(400);
pub const SETTINGS: &str = "settings.json";

/// One plugin with a panel type of each kind the picker tests need: no parameters, one required
/// setting-bound parameter, two of them, and one with a default.
pub const JIRA: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{
 "log":{"title":"Log","produces":"combine/log@1","loader":"l.js"},
 "proj":{"title":"Proj","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"}}}},
 "pair":{"title":"Pair","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project","board"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"},
    "board":{"type":"string","x-combine-setting":"jira.board"}}}},
 "tick":{"title":"Tick","produces":"combine/log@1","loader":"l.js","refresh":{"interval_secs":3600},
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"}}}},
 "limited":{"title":"Limited","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":[],"properties":{
    "limit":{"type":"integer","minimum":1,"maximum":50,"default":5,"x-combine-setting":"jira.limit"}}}}}}"#;
pub const LOADER: &str = "export default function load(ctx) { return []; }";

/// Two tiles, `main` and `side`.
pub const TWO_TILES: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
    "a":{"type":"tile","id":"main","panels":[],"active":null},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;

/// Writes soon after a placement.
pub const PROMPT: LayoutTiming = LayoutTiming {
    debounce_ms: 20,
    max_wait_ms: 100,
    retry_ms: 3_600_000,
};

/// One tile of a stored layout: its id and its panels.
pub type Tile = (String, Vec<String>);

pub fn settings_text(values: Value) -> String {
    json!({"version": 1, "settings": values}).to_string()
}

pub fn scalars(params: Value) -> CreateParams {
    CreateParams(
        params
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    ScalarValue::try_from(value.clone()).expect("a scalar"),
                )
            })
            .collect(),
    )
}

pub fn scalar(value: Value) -> ScalarValue {
    ScalarValue::try_from(value).expect("a scalar")
}

/// The daemon with the plugin installed and one watching client.
pub struct Picker {
    pub rig: PanelRig,
    pub trust: Arc<FixedHostTrust>,
    pub engine: HeldLoaderEngine,
    pub plugin_hash: String,
    pub client: WireClient,
    pub space: SpaceId,
    pub term: TermId,
    next_request: u64,
}

impl Picker {
    pub fn start() -> Picker {
        Picker::start_with(PanelServerConfig::default())
    }

    /// A picker whose server is built from `config`, with the trust and the engine replaced.
    pub fn start_with(config: PanelServerConfig) -> Picker {
        Picker::start_after(config, |_| {})
    }

    /// [`Picker::start_with`], with `setup` run before the terminal that makes the project a
    /// space starts, so the daemon's first reads of the space find what `setup` wrote. A file
    /// written once the daemon knows the space races those reads: it is seen only through its
    /// change event, which can land after a settled listing that doesn't show it, and is lost if
    /// it comes before the space's watch is in place (#201).
    pub fn start_after(config: PanelServerConfig, setup: impl FnOnce(&Outside)) -> Picker {
        let trust = Arc::new(FixedHostTrust::new());
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", JIRA), ("l.js", LOADER)]);
        let engine = HeldLoaderEngine::new();
        let rig = PanelRig::with_config(PanelServerConfig {
            layout_timing: PROMPT,
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..config
        });
        setup(&Outside {
            store: &rig.store,
            space: &rig.space,
        });
        let term = rig.spawn_terminal();
        let space = rig.space.clone();
        let client = rig.client();
        Picker {
            rig,
            trust,
            engine,
            plugin_hash,
            client,
            space,
            term,
            next_request: 100,
        }
    }

    pub fn request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    /// The space's files as someone outside the daemon sees them.
    pub fn outside(&self) -> Outside<'_> {
        Outside {
            store: &self.rig.store,
            space: &self.space,
        }
    }

    /// Writes a file under `.workspace/` as someone outside the daemon would.
    pub fn write(&self, path: &str, text: &str) {
        self.outside().write(path, text);
    }

    /// `watch_layout` on the picker's client: the layout and the panels that answer it.
    pub fn watch(&mut self) -> (Layout, Panels) {
        watch_panels(&mut self.client, &self.space, 1)
    }

    /// The first listing, set aside, whose settings have been read.
    pub fn settled_listing(&self) -> SpacePlugins {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let listing = self
                .client
                .space_plugins(left)
                .expect("the listing never settled");
            if listing.settings.state != SettingsState::Loading {
                return listing;
            }
        }
    }

    /// The last listing set aside within [`QUIET`] of the one before it, `None` if none came.
    pub fn last_listing(&self) -> Option<SpacePlugins> {
        let mut last = None;
        while let Some(listing) = self.client.space_plugins(QUIET) {
            last = Some(listing);
        }
        last
    }

    /// The listings that come within [`QUIET`].
    pub fn listings(&self) -> Vec<SpacePlugins> {
        let mut found = Vec::new();
        while let Some(listing) = self.client.space_plugins(QUIET) {
            found.push(listing);
        }
        found
    }

    pub fn send_create(
        &mut self,
        plugin: &str,
        params: Value,
        title: Option<&str>,
        tile: Option<&str>,
    ) -> RequestId {
        let request = self.request();
        self.client
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: self.space.0.clone(),
                plugin: plugin.to_owned(),
                params: scalars(params),
                title: title.map(str::to_owned),
                tile: tile.map(str::to_owned),
            }));
        request
    }

    /// `create_and_place`, answered: the panel created, or the error.
    pub fn create(
        &mut self,
        plugin: &str,
        params: Value,
        tile: Option<&str>,
    ) -> Result<String, ErrorMessage> {
        let request = self.send_create(plugin, params, None, tile);
        match self.answer(request) {
            DaemonMessage::PanelCreated(created) => {
                assert_eq!(created.space, self.space.0);
                Ok(created.panel)
            }
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected panel_created or an error, got {other:?}"),
        }
    }

    pub fn send_save(&mut self, key: &str, value: Value, expected: Option<Value>) -> RequestId {
        let request = self.request();
        self.client.send(&ClientMessage::SaveSetting(SaveSetting {
            request,
            space: self.space.0.clone(),
            key: key.to_owned(),
            value: scalar(value),
            expected: expected.map(scalar),
        }));
        request
    }

    /// `save_setting`, answered: whether the value was approved, or the error.
    pub fn save(
        &mut self,
        key: &str,
        value: Value,
        expected: Option<Value>,
    ) -> Result<bool, ErrorMessage> {
        let request = self.send_save(key, value, expected);
        match self.answer(request) {
            DaemonMessage::SettingSaved(saved) => {
                assert_eq!(
                    (saved.space.as_str(), saved.key.as_str()),
                    (self.space.0.as_str(), key)
                );
                Ok(saved.approved)
            }
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected setting_saved or an error, got {other:?}"),
        }
    }

    /// The message answering `request`, other messages skipped.
    pub fn answer(&self, request: RequestId) -> DaemonMessage {
        self.next(ANSWER_WAIT, |message| {
            let answers = match message {
                DaemonMessage::PanelCreated(created) => created.request == request,
                DaemonMessage::SettingSaved(saved) => saved.request == request,
                DaemonMessage::ExecutionManifest(manifest) => manifest.request == request,
                DaemonMessage::PanelApproved(approved) => approved.request == request,
                DaemonMessage::Error(error) => error.request == Some(request),
                _ => false,
            };
            answers.then(|| message.clone())
        })
        .unwrap_or_else(|| panic!("no answer to request {}", request.0))
    }

    /// The next message `pick` takes, within `within`; other messages are dropped.
    pub fn next_within<T>(
        &self,
        within: Duration,
        pick: impl FnMut(&DaemonMessage) -> Option<T>,
    ) -> Option<T> {
        self.next(within, pick)
    }

    fn next<T>(
        &self,
        within: Duration,
        mut pick: impl FnMut(&DaemonMessage) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.client.recv_within(left)?;
            if let Some(found) = pick(&message) {
                return Some(found);
            }
        }
    }

    /// `get_execution_manifest` on the picker's client.
    pub fn manifest(&mut self, panel: &str) -> Result<ExecutionManifest, ErrorMessage> {
        let request = self.request();
        self.client
            .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request,
                space: self.space.0.clone(),
                panel: panel.to_owned(),
            }));
        match self.answer(request) {
            DaemonMessage::ExecutionManifest(manifest) => Ok(manifest),
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected an execution manifest or an error, got {other:?}"),
        }
    }

    /// The manifest once the scheduler has one.
    pub fn wait_manifest(&mut self, panel: &str) -> ExecutionManifest {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            match self.manifest(panel) {
                Ok(manifest) => return manifest,
                Err(error) => assert!(
                    Instant::now() < deadline,
                    "panel {panel} never had a manifest: {error:?}"
                ),
            }
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The manifest once `until` holds of it.
    pub fn manifest_until(
        &mut self,
        panel: &str,
        until: impl Fn(&ExecutionManifest) -> bool,
    ) -> ExecutionManifest {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let manifest = self.wait_manifest(panel);
            if until(&manifest) {
                return manifest;
            }
            assert!(
                Instant::now() < deadline,
                "the manifest never matched: {manifest:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// Approves the panel's manifest as a user would, bypassing the wire, and returns the hash.
    pub fn approve_directly(&mut self, panel: &str) -> String {
        let manifest = self.wait_manifest(panel);
        let settings = manifest
            .params
            .iter()
            .filter_map(|param| Some((param.setting.clone()?, param.value.clone())))
            .collect();
        self.trust
            .approve(&manifest.manifest_hash, &self.space.0, panel, settings);
        manifest.manifest_hash
    }

    /// Answers the `i`th held run with an empty log.
    pub fn finish(&self, i: usize) {
        let text = r#"{"type":"combine/log@1","records":[],"as_of":"2023-11-14T22:13:20.500Z"}"#;
        self.engine.finish(
            i,
            Ok(HeldLoaderEngine::returned(text, START_WALL_MS + 1_000)),
        );
    }

    /// Writes the plugin panel `id`, of `plugin` (`jira@1/proj`), as someone outside would.
    pub fn panel(&self, id: &str, plugin: &str) {
        self.outside().panel(id, plugin);
    }

    /// The bytes of the space's `settings.json`, if it has any.
    pub fn settings_bytes(&self) -> Option<Vec<u8>> {
        self.rig.bytes(SETTINGS)
    }

    /// The tiles of the stored layout.
    pub fn stored_tiles(&self) -> Option<Vec<Tile>> {
        let bytes = self.rig.bytes(LAYOUT_FILE)?;
        let layout: Value = serde_json::from_slice(&bytes).unwrap();
        let mut tiles = Vec::new();
        collect_tiles(&layout["root"], &mut tiles);
        Some(tiles)
    }

    /// Waits until the stored layout's tile `id` holds `panel`.
    pub fn wait_placed(&self, panel: &str, id: &str) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let tiles = self.stored_tiles();
            let placed = tiles
                .iter()
                .flatten()
                .any(|(tile, panels)| tile == id && panels.iter().any(|name| name == panel));
            if placed {
                return;
            }
            assert!(
                Instant::now() < deadline,
                "{panel} never landed in {id}; the layout is {tiles:?}"
            );
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The summary of `id` in the next `panels` that holds it and that `until` holds of.
    pub fn entry_until(&self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        self.next(ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) => panels
                .panels
                .iter()
                .find(|panel| panel.id == id && until(panel))
                .cloned(),
            _ => None,
        })
        .expect("the entry never matched")
    }
}

/// The picker's space in the rig's memory store, written as someone outside the daemon would.
pub struct Outside<'a> {
    store: &'a MemoryFileStore,
    space: &'a SpaceId,
}

impl Outside<'_> {
    /// The space the files are in.
    pub fn space(&self) -> &SpaceId {
        self.space
    }

    /// Writes a file under `.workspace/`.
    pub fn write(&self, path: &str, text: &str) {
        self.store
            .write_outside(self.space, path, text.as_bytes().to_vec());
    }

    /// Writes the plugin panel `id`, of `plugin` (`jira@1/proj`).
    pub fn panel(&self, id: &str, plugin: &str) {
        self.write(
            &format!("panels/{id}/panel.json"),
            &json!({"version": 1, "plugin": plugin, "title": "Issues"}).to_string(),
        );
    }
}

fn collect_tiles(node: &Value, into: &mut Vec<Tile>) {
    if node["type"] == "tile" {
        let panels = node["panels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|panel| panel.as_str().unwrap().to_string())
            .collect();
        into.push((node["id"].as_str().unwrap().to_string(), panels));
    } else {
        collect_tiles(&node["a"], into);
        collect_tiles(&node["b"], into);
    }
}

pub fn wall_ms() -> u64 {
    START_WALL_MS
}

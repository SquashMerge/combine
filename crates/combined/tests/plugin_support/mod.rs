#![cfg(feature = "test-support")]
#![allow(dead_code)]
//! Test support for plugin panels on the client wire: a daemon with one plugin installed, a held
//! loader engine, a fixed host trust, a watching client and an open MCP channel.

use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ApprovePanel, ClientMessage, DaemonMessage, ErrorCode, ErrorMessage, ExecutionManifest,
    GetExecutionManifest, GetKind, GetPanelResult, Kind, Layout, PanelResult, PanelSummary, Panels,
    RequestId, TermId,
};
use combined::core::{PanelTiming, SchedulerLimits, SchedulerSettings};
use combined::model::{Scope, SpaceId, ACTIVE_TERMINAL_TAB};
use combined::ports::{LocalChanges, PluginHost};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, FixedHostTrust, HeldLoaderEngine, WireClient, TEST_TIMING};
use serde_json::{json, Value};

use crate::mcp_era::Era;
use crate::mcp_support::{cwd_caller, wire_options, McpWire};
use crate::panel_support::{
    watch_panels, PanelRig, PanelServerConfig, StallingStore, ANSWER_WAIT, START_WALL_MS,
};

pub const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{
 "log":{"title":"Log","produces":"combine/log@1","loader":"l.js"},
 "rows":{"title":"Rows","produces":"combine/row@1","loader":"l.js",
  "columns":[{"id":"a","label":"A","type":"text"}]},
 "proj":{"title":"Proj","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["project"],"properties":{
    "project":{"type":"string","pattern":"^[A-Z0-9]+$","x-combine-setting":"jira.project"}}}}}}"#;
pub const LOADER: &str = "export default function load(ctx) { return []; }";
pub const SETTINGS: &str = "settings.json";

/// How long a test waits to be sure nothing is sent.
pub const QUIET: Duration = Duration::from_millis(400);

/// The `as_of` of the results a run returns: before the run finished, at
/// [`finished_ms`].
pub fn as_of_ms() -> u64 {
    START_WALL_MS + 500
}

/// When the held runs finish.
pub fn finished_ms() -> u64 {
    START_WALL_MS + 1_000
}

/// A `combine/log@1` result of `lines` lines, `as_of` [`as_of_ms`].
pub fn log_result(lines: usize) -> String {
    let records: Vec<String> = (0..lines)
        .map(|n| {
            format!(
                r#"{{"at":"2023-11-14T22:13:20.000Z","text":"line {n:05} {}"}}"#,
                "x".repeat(60)
            )
        })
        .collect();
    format!(
        r#"{{"type":"combine/log@1","records":[{}],"as_of":"2023-11-14T22:13:20.500Z"}}"#,
        records.join(",")
    )
}

/// A `combine/row@1` result of `rows` rows.
pub fn row_result(rows: usize) -> String {
    let records: Vec<String> = (0..rows)
        .map(|n| format!(r#"{{"key":"k{n:05}","cells":{{"a":"cell {n}"}}}}"#))
        .collect();
    format!(
        r#"{{"type":"combine/row@1","records":[{}],"as_of":"2023-11-14T22:13:20.500Z"}}"#,
        records.join(",")
    )
}

pub fn panel_json(plugin: &str) -> String {
    json!({"version": 1, "plugin": plugin, "title": "Issues"}).to_string()
}

pub fn panel_path(id: &str) -> String {
    format!("panels/{id}/panel.json")
}

pub fn settings_text(project: &str) -> String {
    json!({"version": 1, "settings": {"jira.project": project}}).to_string()
}

/// The daemon with the plugin installed, one watching client and an open MCP channel.
pub struct World {
    pub rig: PanelRig,
    pub trust: Arc<FixedHostTrust>,
    pub engine: HeldLoaderEngine,
    pub plugin_hash: String,
    pub client: WireClient,
    pub mcp: McpWire,
    pub space: SpaceId,
    pub term: TermId,
    next_request: u64,
}

impl World {
    /// Two independent registry setters and a reader from another plugin. The wrong-schema
    /// declarations are installed but contribute nothing until a test tries to create one.
    pub fn selection() -> World {
        Self::selection_in(World::start())
    }

    pub fn selection_in(mut world: World) -> World {
        let reference = combined::core::RecordTypeRegistry::shipped()
            .unwrap()
            .schema(combined::core::RecordType::Issue)
            .json()["properties"]["ref"]
            .clone();
        let kind = |record: &str, key: &str, schema: Value| {
            json!({
                "version":1, "title":"Choices", "record":record,
                "selection":{"sets":key,"value":"/ref","schema":schema}, "view":{}
            })
            .to_string()
        };
        let issues = kind("combine/issue@1", "selected_issue", reference.clone());
        let prs = kind("combine/pull_request@1", "selected_pr", reference);
        let wrong = kind("combine/log@1", "selected_issue", json!({"type":"string"}));
        world.trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"choices","release":"1.0.0","kinds":["issue","pr","wrong"],"panels":{
                "issues":{"title":"Issues","kind":"choices@1/issue","loader":"l.js"},
                "prs":{"title":"Pull requests","kind":"choices@1/pr","loader":"l.js"},
                "wrong-fill":{"title":"Wrong fill","kind":"choices@1/wrong","loader":"l.js"},
                "wrong-event":{"title":"Wrong event fill","kind":"choices@1/wrong","loader":"l.js","refresh":{"on_event":[{"topic":"terminal.*"}]}}
            }}"#),
            ("l.js", LOADER), ("kinds/issue.json", &issues),
            ("kinds/pr.json", &prs), ("kinds/wrong.json", &wrong),
        ]);
        world.trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"reader","release":"1.0.0","kinds":["detail"],"panels":{
                "detail":{"title":"Detail","kind":"reader@1/detail","reads":["choices@1/issue"],"loader":"l.js"},
                "pr-detail":{"title":"PR detail","kind":"reader@1/detail","reads":["choices@1/pr"],"loader":"l.js"},
                "both":{"title":"Both","kind":"reader@1/detail","reads":["choices@1/issue","choices@1/pr"],"loader":"l.js"},
                "wrong-read":{"title":"Wrong read","kind":"reader@1/detail","reads":["choices@1/wrong"],"loader":"l.js"},
                "unresolved":{"title":"Unresolved","kind":"missing@1/detail","loader":"l.js"}
            }}"#),
            ("l.js", LOADER),
            ("kinds/detail.json", r#"{"version":1,"title":"Detail","record":"combine/log@1","view":{}}"#),
        ]);
        world.panel("issues", "choices@1/issues");
        world.panel("prs", "choices@1/prs");
        world.panel("detail", "reader@1/detail");
        world.watch_entry("detail", |panel| {
            panel.state == combine_protocol::PanelState::Untrusted
        });
        for panel in ["issues", "prs", "detail"] {
            world.approve_directly(panel);
        }
        assert!(world.engine.wait_for_runs(2));
        world.finish(0, "[]");
        world.finish(1, "[]");
        world.entry_until("detail", |panel| {
            panel
                .plugin
                .as_ref()
                .is_some_and(|plugin| plugin.selection_empty)
        });
        world
    }

    pub fn start() -> World {
        World::serving(wire_options())
    }

    /// A world whose local changes panels read `git`.
    pub fn reading(git: Arc<dyn LocalChanges>) -> World {
        World::build_with(wire_options(), None, |config| {
            PanelRig::with_config(PanelServerConfig {
                local_changes: Some(git),
                ..config
            })
        })
    }

    /// A world whose plugins `host` manages.
    pub fn managed_by(host: Arc<dyn PluginHost>) -> World {
        World::build_with(wire_options(), None, |config| {
            PanelRig::with_config(PanelServerConfig {
                plugin_host: Some(host),
                ..config
            })
        })
    }

    /// A world whose terminals' agents have a status.
    pub fn with_agents() -> World {
        World::build_with(wire_options(), None, |config| {
            let mut backend = FakeConfig::default();
            backend.capabilities.agent_state = true;
            PanelRig::with_config_and_backend(config, backend)
        })
    }

    /// A world whose server flushes at most every `flush_interval`.
    pub fn flushing(flush_interval: Duration) -> World {
        World::serving(ServeOptions {
            flush_interval,
            ..wire_options()
        })
    }

    /// A world with the scheduler's results held to `results_max_bytes`.
    pub fn holding(results_max_bytes: usize) -> World {
        let mut settings = SchedulerSettings::production();
        settings.limits = SchedulerLimits {
            results_max_bytes,
            ..settings.limits
        };
        World::build(wire_options(), Some(settings))
    }

    /// A world whose file store is a [`StallingStore`] over the rig's memory store, so a read of
    /// the space's settings or lockfile can be held.
    pub fn stalling() -> (World, Arc<StallingStore>) {
        World::stalling_as(wire_options(), TEST_TIMING)
    }

    /// [`World::stalling`] with nothing periodic to wake an idle server for half a minute:
    /// housekeeping is far off and the panel store keeps production's timing.
    pub fn stalling_quiet() -> (World, Arc<StallingStore>) {
        let options = ServeOptions {
            housekeeping: Duration::from_secs(60),
            ..wire_options()
        };
        World::stalling_as(options, PanelTiming::default())
    }

    fn stalling_as(options: ServeOptions, timing: PanelTiming) -> (World, Arc<StallingStore>) {
        let mut stalling = None;
        let world = World::build_with(options, None, |config| {
            let (rig, store) = PanelRig::stalling_with(PanelServerConfig { timing, ..config });
            stalling = Some(store);
            rig
        });
        (world, stalling.expect("the stalling store"))
    }

    fn serving(options: ServeOptions) -> World {
        World::build(options, None)
    }

    fn build(options: ServeOptions, scheduler: Option<SchedulerSettings>) -> World {
        World::build_with(options, scheduler, PanelRig::with_config)
    }

    fn build_with(
        options: ServeOptions,
        scheduler: Option<SchedulerSettings>,
        rig_of: impl FnOnce(PanelServerConfig) -> PanelRig,
    ) -> World {
        let trust = Arc::new(FixedHostTrust::new());
        let plugin_hash = trust.install(Scope::Host, &[("plugin.json", PLUGIN), ("l.js", LOADER)]);
        let engine = HeldLoaderEngine::new();
        let rig = rig_of(PanelServerConfig {
            options,
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            scheduler,
            ..PanelServerConfig::default()
        });
        let term = rig.spawn_terminal();
        let mut mcp = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
        mcp.wait_loaded();
        let space = rig.space.clone();
        let client = rig.client();
        World {
            rig,
            trust,
            engine,
            plugin_hash,
            client,
            mcp,
            space,
            term,
            next_request: 100,
        }
    }

    pub fn request(&mut self) -> RequestId {
        self.next_request += 1;
        RequestId(self.next_request)
    }

    /// Writes a file under `.workspace/` as someone outside the daemon would.
    pub fn write(&self, path: &str, text: &str) {
        self.rig
            .store
            .write_outside(&self.space, path, text.as_bytes().to_vec());
    }

    /// Writes the plugin panel `id`, of `plugin` (`jira@1/log`).
    pub fn panel(&self, id: &str, plugin: &str) {
        self.write(&panel_path(id), &panel_json(plugin));
    }

    /// `watch_layout` on the world's client: the `panels` that follows the answer.
    pub fn watch(&mut self) -> Panels {
        watch_panels(&mut self.client, &self.space, 1).1
    }

    /// A correlated replacement watch, after pushes from earlier work may already be queued.
    pub fn rewatch(&mut self) -> (Layout, Panels) {
        let request = self.request();
        crate::panel_support::rewatch_panels(&mut self.client, &self.space, request.0)
    }

    /// The next message `pick` takes, within `within`; other messages are dropped.
    pub fn next<T>(
        &self,
        client: &WireClient,
        within: Duration,
        mut pick: impl FnMut(&DaemonMessage) -> Option<T>,
    ) -> Option<T> {
        let deadline = Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = client.recv_within(left)?;
            if let Some(found) = pick(&message) {
                return Some(found);
            }
        }
    }

    /// The next `panels` of the world's client that `until` holds of.
    pub fn panels_until(&self, until: impl Fn(&Panels) -> bool) -> Panels {
        self.next(&self.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if until(panels) => Some(panels.clone()),
            _ => None,
        })
        .expect("the panels never matched")
    }

    /// The entry for `id` that `until` holds of, in the answer to a watch or else in a push.
    pub fn watch_entry(&mut self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let panels = self.watch();
        match panels
            .panels
            .iter()
            .find(|panel| panel.id == id && until(panel))
        {
            Some(found) => found.clone(),
            None => self.entry_until(id, until),
        }
    }

    /// The panels the space's layout names, in tile order, once it names `count` of them.
    pub fn placed(&mut self, count: usize) -> Vec<String> {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let (layout, _) = watch_panels(&mut self.client, &self.space, 2);
            let names = layout_names(&layout);
            if names.len() >= count || Instant::now() > deadline {
                return names;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The next `panels` of the world's client within [`QUIET`], if one comes.
    pub fn quiet_panels(&self) -> Option<Panels> {
        self.next(&self.client, QUIET, |message| match message {
            DaemonMessage::Panels(panels) => Some(panels.clone()),
            _ => None,
        })
    }

    /// `get_execution_manifest` on the world's client.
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

    pub fn send_result_request(&mut self, panel: &str, result_id: u64) -> RequestId {
        let request = self.request();
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.space.0.clone(),
                panel: panel.to_owned(),
                result_id,
            }));
        request
    }

    /// `get_panel_result` on the world's client, answered.
    pub fn result(&mut self, panel: &str, result_id: u64) -> Result<PanelResult, ErrorMessage> {
        let request = self.send_result_request(panel, result_id);
        match self.answer(request) {
            DaemonMessage::PanelResult(result) => Ok(result),
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected a result or an error, got {other:?}"),
        }
    }

    pub fn kind(&mut self, hash: &str) -> Result<Kind, ErrorMessage> {
        let request = self.request();
        self.client.send(&ClientMessage::GetKind(GetKind {
            request,
            hash: hash.to_owned(),
        }));
        match self.answer(request) {
            DaemonMessage::Kind(kind) => Ok(kind),
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected a kind or an error, got {other:?}"),
        }
    }

    /// `approve_panel` on the world's client, answered: the hash that came back, or the error.
    pub fn approve_with(&mut self, panel: &str, hash: &str) -> Result<String, ErrorMessage> {
        let request = self.request();
        self.client.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request,
            space: self.space.0.clone(),
            panel: panel.to_owned(),
            manifest_hash: hash.to_owned(),
        }));
        match self.answer(request) {
            DaemonMessage::PanelApproved(approved) => {
                assert_eq!(approved.panel, panel);
                Ok(approved.manifest_hash)
            }
            DaemonMessage::Error(error) => Err(error),
            other => panic!("expected panel_approved or an error, got {other:?}"),
        }
    }

    /// The message answering `request`, other messages skipped.
    pub fn answer(&self, request: RequestId) -> DaemonMessage {
        self.next(&self.client, ANSWER_WAIT, |message| {
            let answers = match message {
                DaemonMessage::PanelResult(result) => result.request == request,
                DaemonMessage::Kind(kind) => kind.request == request,
                DaemonMessage::ExecutionManifest(manifest) => manifest.request == request,
                DaemonMessage::PanelApproved(approved) => approved.request == request,
                DaemonMessage::Panel(panel) => panel.request == request,
                DaemonMessage::Error(error) => error.request == Some(request),
                _ => false,
            };
            answers.then(|| message.clone())
        })
        .unwrap_or_else(|| panic!("no answer to request {}", request.0))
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

    /// Answers the `i`th held run with a loader that returned `text`.
    pub fn finish(&self, i: usize, text: &str) {
        self.engine
            .finish(i, Ok(HeldLoaderEngine::returned(text, finished_ms())));
    }

    /// Runs the panel once to a result: approves it, waits for its run and finishes it with
    /// `text`. `run` is the run's index in the engine.
    pub fn run_to_result(&mut self, panel: &str, run: usize, text: &str) {
        self.approve_directly(panel);
        assert!(self.engine.wait_for_runs(run + 1));
        self.finish(run, text);
    }

    /// `refresh_panel` through the MCP channel.
    pub fn refresh(&mut self, panel: &str) {
        let refreshed = self.mcp.tool("refresh_panel", json!({"panel": panel}));
        assert!(!refreshed.is_error, "{:?}", refreshed.body);
    }

    /// The `panels` entry for `id` once `until` holds of it, as the world's client is pushed it.
    pub fn entry_until(&self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let panels = self.panels_until(|panels| {
            panels
                .panels
                .iter()
                .any(|panel| panel.id == id && until(panel))
        });
        entry(&panels, id).clone()
    }
}

/// The panel IDs a layout's tiles name, without the terminal tab.
pub fn layout_names(layout: &Layout) -> Vec<String> {
    fn walk(node: &Value, into: &mut Vec<String>) {
        if node["type"] == "tile" {
            into.extend(
                node["panels"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|panel| panel.as_str().unwrap().to_string())
                    .filter(|panel| panel != ACTIVE_TERMINAL_TAB),
            );
        } else {
            walk(&node["a"], into);
            walk(&node["b"], into);
        }
    }
    let mut found = Vec::new();
    walk(
        &serde_json::to_value(&layout.layout.tabs[0].root).unwrap(),
        &mut found,
    );
    found
}

pub fn entry<'a>(panels: &'a Panels, id: &str) -> &'a PanelSummary {
    panels
        .panels
        .iter()
        .find(|panel| panel.id == id)
        .unwrap_or_else(|| panic!("no panel {id} in {panels:?}"))
}

/// Whether `error` is of `code`.
pub fn is_error(error: &ErrorMessage, code: ErrorCode) -> bool {
    error.code == code
}

pub fn value(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

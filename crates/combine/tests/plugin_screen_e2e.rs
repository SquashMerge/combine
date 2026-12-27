//! The Plugins screen end to end: an app client's wire messages to an in-process daemon, which
//! runs the real `combine` installed in a scratch folder with its starters beside it. The daemon
//! keeps trust.json and settings.json in that folder's config directory and reads them again only
//! after a commit. CLI sources run stand-in scripts; no MCP server is reached.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use combine_cli::trust_file::parse_trust_file;
use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, HostId, InstallAction, KeptSources,
    LayoutSnapshot, PanelManifest, PanelRefreshProvenance, PanelRefreshRequestedOutcome,
    PanelState, PanelSummary, PluginHome, PluginManagement, PluginOp, PluginOutcome, PluginPreview,
    PluginRefusalCode, PluginReview, PluginTarget, RequestId, RequestPanelRefresh, SourceState,
    WatchLayout,
};
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::fs::settings::FsSettingsWatch;
use combined::adapters::plugin_host::{HelperPluginHost, PLUGIN_HELPER_LIMIT};
use combined::adapters::sources::CliRunner;
use combined::core::{SourceBroker, SourceParts};
use combined::model::parse_host_settings;
use combined::rpc::ServeOptions;
use combined::testing::{
    write_executable, NoMcpRunner, PanelServer, PanelServerConfig, ShortTempDir, WireClient,
    ANSWER_WAIT,
};
use combined::wiring::clock::{MonotonicClock, SystemWallClock};
use serde_json::{json, Value};

/// The host ID a [`PanelServer`] is configured with.
const HOST: &str = "host-a";
const LINEAR_TOOLS: [&str; 3] = ["get_issue", "list_comments", "list_issues"];
const LOADER: &str = "export default async function load(ctx) {
    await ctx.cli.run('tracker-list');
    return [{at: '2023-11-14T22:13:20.000Z', text: 'listed'}];
}";

/// Each test copies `combine` before it runs it. A child that another test forks in between
/// would hold the copy open for writing, so the tests run one at a time.
static ONE_AT_A_TIME: Mutex<()> = Mutex::new(());

/// A host's files: `release/` with `combine` and its starters, the config directory `cfg/`, and
/// the stand-in source program.
struct Host {
    dir: ShortTempDir,
}

impl Host {
    fn new() -> Host {
        let host = Host {
            dir: ShortTempDir::new(),
        };
        for made in ["release", "cfg", "home"] {
            fs::create_dir(host.root().join(made)).unwrap();
        }
        fs::copy(env!("CARGO_BIN_EXE_combine"), host.combine()).unwrap();
        for name in ["github", "jira", "linear"] {
            copy_folder(
                &shipped().join(name),
                &host.root().join("release/combine-starters").join(name),
            );
        }
        write_executable(
            &host.root().join("tracker-list"),
            &format!(
                "#!/bin/sh\necho run >> {}\necho listed\n",
                host.root().join("runs").display()
            ),
        );
        host
    }

    fn root(&self) -> PathBuf {
        self.dir.path().canonicalize().unwrap()
    }

    fn combine(&self) -> PathBuf {
        self.root().join("release/combine")
    }

    fn cfg(&self) -> PathBuf {
        self.root().join("cfg")
    }

    /// How often the stand-in source has run.
    fn runs(&self) -> usize {
        fs::read_to_string(self.root().join("runs")).map_or(0, |text| text.lines().count())
    }

    /// `settings.json` with the stand-in as the CLI source `tracker-list`, not yet approved.
    fn define_tracker_source(&self) {
        let program = self.root().join("tracker-list");
        let settings = json!({"version": 1, "cli": [
            {"label": "tracker-list", "program": program, "ttl_ms": 0}]});
        fs::write(self.cfg().join("settings.json"), settings.to_string()).unwrap();
    }

    fn settings_bytes(&self) -> Option<Vec<u8>> {
        fs::read(self.cfg().join("settings.json")).ok()
    }

    fn settings(&self) -> Value {
        serde_json::from_slice(&self.settings_bytes().expect("a settings.json")).unwrap()
    }

    /// The installed plugins as `(name, release)`, from trust.json.
    fn installed(&self) -> Vec<(String, String)> {
        let trust = fs::read(self.cfg().join("trust.json")).unwrap();
        let trust = parse_trust_file(&trust).unwrap();
        trust
            .plugins()
            .iter()
            .map(|install| (install.name.clone(), install.release.to_string()))
            .collect()
    }

    /// The panel approvals trust.json holds, as written.
    fn approvals(&self) -> Vec<Value> {
        let trust = fs::read(self.cfg().join("trust.json")).unwrap();
        let trust: Value = serde_json::from_slice(&trust).unwrap();
        trust["manifests"].as_array().cloned().unwrap_or_default()
    }

    /// A third-party plugin folder whose one panel runs the `tracker-list` source.
    fn tracker_folder(&self) -> PathBuf {
        let folder = self.root().join("src/tracker");
        fs::create_dir_all(&folder).unwrap();
        let manifest = json!({
            "version": 1, "name": "tracker", "release": "1.0.0",
            "capabilities": {"cli": ["tracker-list"]},
            "panels": {"log": {"title": "Tracker log", "produces": "combine/log@1",
                "loader": "l.js"}}
        });
        fs::write(folder.join("plugin.json"), manifest.to_string()).unwrap();
        fs::write(folder.join("l.js"), LOADER).unwrap();
        folder
    }

    /// The shipped `linear` as an older release that didn't use `list_comments` and, like any
    /// third-party folder, brings no source definitions.
    fn older_linear(&self) -> PathBuf {
        let folder = self.root().join("src/linear");
        copy_folder(&shipped().join("linear"), &folder);
        fs::remove_file(folder.join("sources.json")).unwrap();
        let path = folder.join("plugin.json");
        let mut manifest: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        manifest["release"] = json!("1.0.0");
        manifest["capabilities"]["mcp"] = json!(["linear/list_issues", "linear/get_issue"]);
        fs::write(path, manifest.to_string()).unwrap();
        folder
    }
}

fn shipped() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../plugins")
}

fn copy_folder(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    for entry in fs::read_dir(from).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), to.join(entry.file_name())).unwrap();
    }
}

/// The daemon on `host`'s files, and the app's two connections to it: one for plugin requests
/// and one that watches the project's space.
struct App {
    plugins: WireClient,
    space: WireClient,
    /// The panels as the space connection's last push listed them.
    panels: Vec<PanelSummary>,
    server: PanelServer,
    host: Host,
    request: u64,
}

impl App {
    fn start(host: Host) -> App {
        let settings = Arc::new(FsSettingsWatch::unwatched(
            host.cfg().join("settings.json"),
            Arc::new(|_: &str| {}),
        ));
        let trust = FsHostTrust::unwatched(host.cfg(), Arc::new(|_: &str| {}));
        let wall = Arc::new(SystemWallClock);
        let sources = Arc::new(SourceBroker::new(SourceParts {
            settings: settings.clone(),
            runner: Arc::new(CliRunner::new(Some(host.root().join("home")))),
            mcp_runner: Arc::new(NoMcpRunner),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(MonotonicClock::new()),
            wall,
        }));
        let helper = HelperPluginHost::new(
            host.combine(),
            host.cfg().join("daemon.json"),
            Some(host.root().join("home")),
            PLUGIN_HELPER_LIMIT,
            Box::new({
                let (settings, trust) = (Arc::clone(&settings), Arc::clone(&trust));
                move || {
                    settings.reread();
                    trust.reread();
                }
            }),
        );
        let server = PanelServer::start(PanelServerConfig {
            options: ServeOptions::default(),
            host_trust: Some(trust),
            settings: Some(settings),
            sources: Some(sources),
            plugin_host: Some(Arc::new(helper)),
            ..PanelServerConfig::default()
        });
        let terminal = server.spawn_terminal();
        server.wait_terminal_in_space(&terminal, &server.space);
        let plugins = WireClient::open(&server.socket).0;
        let space = WireClient::open(&server.socket).0;
        let mut app = App {
            plugins,
            space,
            panels: Vec::new(),
            server,
            host,
            request: 0,
        };
        app.watch();
        app
    }

    fn next(&mut self) -> RequestId {
        self.request += 1;
        RequestId(self.request)
    }

    /// The next message on the space connection. A panel can change before the answer to the
    /// request that caused it, so every push is kept.
    fn read(&mut self, wait: Duration) -> DaemonMessage {
        let message = self.space.recv_waiting(wait);
        match &message {
            DaemonMessage::Panels(push) => self.panels = push.panels.clone(),
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
        message
    }

    fn ask(&mut self, op: PluginOp) -> PluginOutcome {
        let request = self.next();
        self.plugins
            .send(&ClientMessage::PluginManagement(PluginManagement {
                request,
                host_id: HostId(HOST.to_string()),
                op,
            }));
        // The helper's own limit is the longest an answer can take.
        match self.plugins.recv_waiting(PLUGIN_HELPER_LIMIT + ANSWER_WAIT) {
            DaemonMessage::PluginManagementResult(reply) if reply.request == request => {
                reply.result
            }
            other => panic!("expected the plugin result, got {other:?}"),
        }
    }

    /// A review with something to confirm, and its offer.
    fn review(&mut self, of: PluginPreview) -> (u64, PluginReview) {
        match self.ask(PluginOp::Preview { of }) {
            PluginOutcome::Review {
                offer: Some(offer),
                review,
                ..
            } => (offer, *review),
            other => panic!("expected a review to confirm, got {other:?}"),
        }
    }

    /// Confirms `offer`, expecting `done`, and says whether sources still need approval.
    ///
    /// The daemon can still hold the trust lock just after saving a panel's approval, and a
    /// confirm just then is `busy`. That keeps the offer, so the user confirms again, which
    /// works while trust.json is as the review read it ([`Self::create_panel`] sees to that).
    fn confirm(&mut self, offer: u64) -> bool {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            match self.ask(PluginOp::Confirm { offer }) {
                PluginOutcome::Done { needs_approval, .. } => return needs_approval,
                PluginOutcome::Refused {
                    code: PluginRefusalCode::Busy,
                    ..
                } if Instant::now() < deadline => std::thread::sleep(Duration::from_millis(50)),
                other => panic!("expected done, got {other:?}"),
            }
        }
    }

    fn install_folder(&mut self, folder: &Path) -> bool {
        let (offer, _) = self.review(folder_preview(folder));
        self.confirm(offer)
    }

    /// The installed plugins as `(name, release, update offered, sources needing approval)`,
    /// and the starters offered.
    #[allow(clippy::type_complexity)]
    fn listed(
        &mut self,
    ) -> (
        Vec<(String, String, Option<String>, Vec<String>)>,
        Vec<String>,
    ) {
        match self.ask(PluginOp::List {}) {
            PluginOutcome::Listed {
                installed,
                starters,
                starters_missing,
                settings_unusable,
            } => {
                assert!(!starters_missing && !settings_unusable);
                let installed = installed
                    .into_iter()
                    .map(|row| (row.target.name, row.release, row.update, row.needs_approval))
                    .collect();
                let starters = starters.into_iter().map(|row| row.name).collect();
                (installed, starters)
            }
            other => panic!("expected the list, got {other:?}"),
        }
    }

    /// Watches the space from now on and returns what it holds.
    fn watch(&mut self) -> (LayoutSnapshot, Vec<PanelSummary>) {
        let request = self.next();
        self.space.send(&ClientMessage::WatchLayout(WatchLayout {
            request,
            space: self.server.space.0.clone(),
        }));
        let mut layout = None;
        loop {
            match self.read(ANSWER_WAIT) {
                DaemonMessage::Layout(reply) if reply.request == Some(request) => {
                    layout = Some(reply.layout);
                }
                DaemonMessage::Panels(reply) if reply.request == Some(request) => {
                    return (layout.expect("the layout comes first"), reply.panels);
                }
                _ => {}
            }
        }
    }

    /// The names the panel picker offers once `until` holds of them.
    fn picker(&self, until: impl Fn(&[String]) -> bool) -> Vec<String> {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let listing = self
                .space
                .space_plugins(left)
                .expect("the picker never listed what was expected");
            let names: Vec<String> = listing.plugins.into_iter().map(|p| p.name).collect();
            if until(&names) {
                return names;
            }
        }
    }

    /// Makes a panel as the app's picker does, which approves it, and returns its ID once the
    /// approval is in trust.json. The panel itself runs before that, and a review made in
    /// between is out of date when the file changes.
    fn create_panel(&mut self, plugin: &str, params: Value) -> String {
        let approved = self.host.approvals().len();
        let request = self.next();
        let params: CreateParams = serde_json::from_value(params).unwrap();
        self.space
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: self.server.space.0.clone(),
                plugin: plugin.to_string(),
                params,
                title: None,
                tile: None,
            }));
        loop {
            if let DaemonMessage::PanelCreated(created) = self.read(ANSWER_WAIT) {
                if created.request == request {
                    let deadline = Instant::now() + ANSWER_WAIT;
                    while self.host.approvals().len() == approved {
                        assert!(Instant::now() < deadline, "the approval was never saved");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    return created.panel;
                }
            }
        }
    }

    /// The panel `id` in the first push, from the last one read, that `until` holds of.
    fn pushed(&mut self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let found = self.panels.iter().find(|panel| panel.id == id);
            if let Some(panel) = found.filter(|panel| until(panel)) {
                return panel.clone();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "the panel {id} never matched: {found:?}");
            self.read(left);
        }
    }

    fn validated(&mut self, id: &str) -> PanelSummary {
        self.pushed(id, |panel| {
            panel.state == PanelState::Validated && panel.error.is_none()
        })
    }

    /// Retries a failed panel that has no result, as its Retry button does.
    fn retry(&mut self, panel: &PanelSummary) {
        let request = self.next();
        let plugin = panel.plugin.as_ref().expect("a plugin panel");
        self.space
            .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request,
                space: self.server.space.0.clone(),
                panel: panel.id.clone(),
                result_id: None,
                revision: Some(panel.revision),
                target_generation: plugin.failed_generation,
                provenance: PanelRefreshProvenance::Gesture,
            }));
        loop {
            if let DaemonMessage::PanelRefreshRequested(reply) = self.read(ANSWER_WAIT) {
                if reply.request == request {
                    assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
                    return;
                }
            }
        }
    }

    /// The space's `layout.json` and the panel's `panel.json`, once the layout holds the panel.
    fn space_files(&self, panel: &str) -> [Vec<u8>; 2] {
        let deadline = Instant::now() + ANSWER_WAIT;
        let store = &self.server.store;
        loop {
            if let Some(layout) = store.bytes(&self.server.space, "layout.json") {
                if String::from_utf8_lossy(&layout).contains(panel) {
                    let file = store
                        .bytes(&self.server.space, &format!("panels/{panel}/panel.json"))
                        .expect("the panel's file");
                    return [layout, file];
                }
            }
            assert!(Instant::now() < deadline, "the layout never held {panel}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }
}

fn one_at_a_time() -> MutexGuard<'static, ()> {
    ONE_AT_A_TIME.lock().unwrap_or_else(PoisonError::into_inner)
}

fn host_target(name: &str) -> PluginTarget {
    PluginTarget {
        name: name.to_string(),
        scope: PluginHome::Host {},
    }
}

fn starter(name: &str) -> PluginPreview {
    PluginPreview::Starter {
        target: host_target(name),
    }
}

fn folder_preview(folder: &Path) -> PluginPreview {
    PluginPreview::Folder {
        folder: folder.to_str().unwrap().to_string(),
    }
}

fn uninstall(name: &str) -> PluginPreview {
    PluginPreview::Uninstall {
        target: host_target(name),
    }
}

fn names(items: &[&str]) -> Vec<String> {
    items.iter().map(|item| item.to_string()).collect()
}

fn link_of(panel: &PanelSummary) -> Option<PluginTarget> {
    panel.plugin.as_ref()?.source_approval.as_deref().cloned()
}

/// A host with the tracker plugin installed, its source approved and one panel of it running.
fn running_tracker() -> (App, String) {
    let host = Host::new();
    host.define_tracker_source();
    let mut app = App::start(host);
    let folder = app.host.tracker_folder();
    assert!(
        app.install_folder(&folder),
        "a folder install approves nothing"
    );
    let (offer, _) = app.review(PluginPreview::Sources {
        target: host_target("tracker"),
    });
    app.confirm(offer);
    let panel = app.create_panel("tracker@1/log", json!({}));
    app.validated(&panel);
    assert_eq!(app.host.runs(), 1);
    (app, panel)
}

/// Uninstalls `tracker` and returns the panel as it is listed afterwards.
fn uninstall_tracker(app: &mut App, panel: &str) -> PanelSummary {
    let (offer, review) = app.review(uninstall("tracker"));
    let PluginReview::Uninstall {
        release,
        kept_sources,
        dependents,
        refreshes,
        ..
    } = review
    else {
        panic!("expected an uninstall review, got {review:?}");
    };
    assert_eq!(release, "1.0.0");
    assert_eq!(
        kept_sources,
        KeptSources::Known {
            labels: names(&["cli tracker-list"])
        }
    );
    assert!(dependents.is_empty() && refreshes.is_empty());
    app.confirm(offer);
    app.pushed(panel, |panel| {
        panel
            .error
            .as_ref()
            .is_some_and(|error| error.code == "plugin_missing")
    })
}

#[test]
fn install_linear_from_the_app() {
    let _one = one_at_a_time();
    let mut app = App::start(Host::new());
    let (installed, starters) = app.listed();
    assert!(installed.is_empty());
    assert!(starters.contains(&"linear".to_string()), "{starters:?}");

    let (offer, review) = app.review(starter("linear"));
    let PluginReview::Install {
        release,
        action,
        panels,
        sources,
        ..
    } = review
    else {
        panic!("expected an install review, got {review:?}");
    };
    assert_eq!(
        (release.as_str(), action),
        ("1.1.0", InstallAction::Install {})
    );
    assert_eq!(panels.len(), 2);
    assert_eq!(sources.len(), 1);
    assert_eq!(sources[0].label, "linear");
    assert_eq!(sources[0].state, SourceState::Add);
    let tools: Vec<&str> = sources[0].tools.iter().map(|t| t.name.as_str()).collect();
    assert_eq!(tools, LINEAR_TOOLS);
    // The review alone writes nothing.
    assert!(!app.host.cfg().join("trust.json").exists());
    assert_eq!(app.host.settings_bytes(), None);

    assert!(!app.confirm(offer), "the one click approved the sources");
    assert_eq!(
        app.host.installed(),
        [("linear".to_string(), "1.1.0".to_string())]
    );
    let settings = app.host.settings();
    assert_eq!(settings["mcp"]["servers"][0]["label"], "linear");
    assert_eq!(
        settings["mcp"]["approvals"]["linear"]["tools"],
        json!(LINEAR_TOOLS)
    );
    for line in [
        "plugin install name=linear release=1.1.0 scope=host",
        "source approve kind=mcp label=linear tools=get_issue,list_comments,list_issues",
    ] {
        app.server
            .wait_audit(|seen| seen.contains(line) && seen.contains("outcome=done origin=user"));
    }
    let (installed, starters) = app.listed();
    assert_eq!(
        installed,
        [("linear".to_string(), "1.1.0".to_string(), None, vec![])]
    );
    assert!(!starters.contains(&"linear".to_string()), "{starters:?}");

    app.picker(|offered| offered.contains(&"linear".to_string()));
    // No MCP server is reached here, so the run fails; the daemon has the grant, so it links to
    // no source review.
    let panel = app.create_panel(
        "linear@1/issue-list",
        json!({"workspace": "acme", "team": "ENG"}),
    );
    let failed = app.pushed(&panel, |panel| panel.state == PanelState::Failed);
    assert_eq!(link_of(&failed), None, "{:?}", failed.error);
}

/// Criteria 4, 5 and 9: a folder installs without approving its source, the failed panel links
/// to the source review, and that approval lets the panel run.
#[test]
fn install_a_folder_from_the_app() {
    let _one = one_at_a_time();
    let host = Host::new();
    host.define_tracker_source();
    let mut app = App::start(host);
    let folder = app.host.tracker_folder();
    assert!(app.install_folder(&folder));
    assert!(app.host.settings()["approvals"].is_null());
    let (installed, _) = app.listed();
    assert_eq!(installed[0].3, names(&["tracker-list"]));

    let panel = app.create_panel("tracker@1/log", json!({}));
    let failed = app.pushed(&panel, |panel| panel.state == PanelState::Failed);
    let target = link_of(&failed).expect("a link to the source review");
    assert_eq!(target, host_target("tracker"));
    assert_eq!(app.host.runs(), 0);

    let (offer, review) = app.review(PluginPreview::Sources { target });
    let PluginReview::Sources { sources, .. } = review else {
        panic!("expected a source review, got {review:?}");
    };
    assert_eq!(sources[0].state, SourceState::Approve);
    let command = app.host.root().join("tracker-list");
    assert_eq!(sources[0].command.as_deref(), command.to_str());
    app.confirm(offer);

    // The daemon has read the approval, so the link is gone before the panel runs again.
    let unlinked = app.pushed(&panel, |panel| link_of(panel).is_none());
    app.retry(&unlinked);
    app.validated(&panel);
    assert_eq!(app.host.runs(), 1);
}

#[test]
fn update_a_starter_from_the_app() {
    let _one = one_at_a_time();
    let mut app = App::start(Host::new());
    let folder = app.host.older_linear();
    app.install_folder(&folder);
    let (installed, _) = app.listed();
    assert_eq!(installed[0].1, "1.0.0");
    assert_eq!(installed[0].2.as_deref(), Some("1.1.0"));

    let (offer, review) = app.review(starter("linear"));
    let PluginReview::Install {
        action,
        sources,
        removed_sources,
        removed_panels,
        ..
    } = review
    else {
        panic!("expected an install review, got {review:?}");
    };
    assert_eq!(
        action,
        InstallAction::Update {
            from: "1.0.0".to_string()
        }
    );
    assert!(removed_sources.is_empty() && removed_panels.is_empty());
    assert!(!sources[0].added);
    let added: Vec<&str> = sources[0]
        .tools
        .iter()
        .filter(|tool| tool.added)
        .map(|tool| tool.name.as_str())
        .collect();
    assert_eq!(added, ["list_comments"]);

    app.confirm(offer);
    assert_eq!(
        app.host.installed(),
        [("linear".to_string(), "1.1.0".to_string())]
    );
    assert_eq!(
        app.host.settings()["mcp"]["approvals"]["linear"]["tools"],
        json!(LINEAR_TOOLS)
    );
    let (installed, _) = app.listed();
    assert_eq!(installed[0].2, None);
}

/// Matrix row 26: placed panels stay, say their plugin is missing, and no file changes.
#[test]
fn uninstall_leaves_panels_in_place() {
    let _one = one_at_a_time();
    let (mut app, panel) = running_tracker();
    let files = app.space_files(&panel);
    let (layout, _) = app.watch();
    let settings = app.host.settings_bytes();
    parse_host_settings(std::str::from_utf8(settings.as_deref().unwrap()).unwrap()).unwrap();

    uninstall_tracker(&mut app, &panel);

    assert!(app.host.installed().is_empty());
    app.server.wait_audit(|line| {
        line.contains("plugin uninstall name=tracker release=1.0.0 scope=host outcome=done")
    });
    assert_eq!(app.host.settings_bytes(), settings);
    assert_eq!(app.space_files(&panel), files);
    let (after, panels) = app.watch();
    assert_eq!(after, layout);
    assert!(panels.iter().any(|listed| listed.id == panel));
    let (installed, _) = app.listed();
    assert!(installed.is_empty());
}

/// Matrix row 27: the same bytes installed again run the panel approved before, unasked.
#[test]
fn a_reinstall_keeps_panel_approval() {
    let _one = one_at_a_time();
    let (mut app, panel) = running_tracker();
    let approvals = app.host.approvals();
    assert_eq!(approvals.len(), 1);
    uninstall_tracker(&mut app, &panel);
    assert_eq!(app.host.approvals(), approvals);

    let folder = app.host.tracker_folder();
    assert!(!app.install_folder(&folder), "the source stayed approved");

    app.validated(&panel);
    let deadline = Instant::now() + ANSWER_WAIT;
    while app.host.runs() < 2 {
        assert!(Instant::now() < deadline, "the panel didn't run again");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(app.host.approvals(), approvals);
}

/// The panels in use are named in the review of an update, read from the folder that would be
/// installed, and one approval afterwards lets them run on.
#[test]
fn an_update_and_the_approval_of_the_panels_in_use() {
    let _one = one_at_a_time();
    let (mut app, panel) = running_tracker();
    let folder = app.host.tracker_folder();
    let manifest = fs::read_to_string(folder.join("plugin.json")).unwrap();
    fs::write(
        folder.join("plugin.json"),
        manifest.replace("1.0.0", "1.1.0"),
    )
    .unwrap();
    let of = folder_preview(&folder);
    let (offer, updated) = match app.ask(PluginOp::Preview { of }) {
        PluginOutcome::Review {
            offer: Some(offer),
            updated_panels: Some(updated),
            ..
        } => (offer, updated),
        other => panic!("expected the panels in use, got {other:?}"),
    };
    assert_eq!(updated.panels.len(), 1);
    assert_eq!(updated.panels[0].panel, panel);
    assert_eq!(updated.panels[0].space, app.server.space.0);
    app.confirm(offer);
    app.pushed(&panel, |panel| panel.state == PanelState::Untrusted);

    let approvals = app.host.approvals().len();
    let shown = &updated.panels[0];
    let approve = PluginOp::ApprovePanels {
        panels: vec![PanelManifest {
            space: shown.space.clone(),
            panel: shown.panel.clone(),
            manifest_hash: shown.manifest_hash.clone(),
            approved_hash: shown.approved_hash.clone(),
        }],
    };
    assert_eq!(
        app.ask(approve),
        PluginOutcome::PanelsApproved {
            not_approved: Vec::new()
        }
    );
    let written = app.host.approvals();
    assert_eq!(written.len(), approvals + 1);
    // trust.json keeps its approvals in the order of their hashes.
    let shown = shown.manifest_hash.as_str();
    assert!(written.iter().any(|approval| approval["hash"] == shown));
    let deadline = Instant::now() + ANSWER_WAIT;
    while app.host.runs() < 2 {
        assert!(Instant::now() < deadline, "the panel didn't run again");
        std::thread::sleep(Duration::from_millis(10));
    }
    app.validated(&panel);
}

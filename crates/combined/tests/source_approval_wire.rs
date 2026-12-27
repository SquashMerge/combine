#![cfg(feature = "test-support")]
//! `source_approval` on the client wire: a `failed` panel or detail view names the plugin that has
//! a source to approve. Over the running server, with the real loader engine and source broker, a
//! settings file in a temporary folder and stand-ins for the CLI and MCP runners.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ApprovePanel, ClientMessage, DaemonMessage, DetailModalState, DetailModalView,
    GetExecutionManifest, HostId, PanelRefreshProvenance, PanelState, PanelSummary,
    PluginHelperAction, PluginHelperReply, PluginHelperRequest, PluginHome, PluginManagement,
    PluginOp, PluginOutcome, PluginPreview, PluginReview, PluginTarget, RequestId,
    RequestPanelRefresh, ResultMark, SelectDetailRow, SelectionJson, SelectionReason, SetSelection,
    PROTOCOL_VERSION,
};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::fs::settings::FsSettingsWatch;
use combined::adapters::loader::{EngineShape, QuickJsLoaderEngine};
use combined::adapters::sources::McpBroker;
use combined::core::{RecordType, RecordTypeRegistry, SourceBroker, SourceParts};
use combined::model::{parse_host_settings, Scope};
use combined::ports::{
    ApprovedMcp, CliCommand, CommandDone, CommandEnd, CommandFailure, McpExecution, McpFailure,
    McpResult, McpRunner, PluginHost, PluginHostError, RunningCommand, SettingsState,
    SettingsWatch, SourceRunner,
};
use combined::testing::{
    wait_until, FixedHostTrust, PanelServer, PanelServerConfig, ShortTempDir, WireClient,
    ANSWER_WAIT,
};
use combined::wiring::clock::{MonotonicClock, SystemWallClock};
use mcp_era::Era;
use mcp_support::{cwd_caller, wire_options, McpWire};
use panel_support::{rewatch_panels, watch_panels};
use serde_json::{json, Value};

const OK: &str = "/fixture/ok";
const MISSING: &str = "/fixture/missing";
const FAILS: &str = "/fixture/fails";

const LINE: &str = r#"{at: "2023-11-14T22:13:20.000Z", text: "line"}"#;

/// Answers at once, by the entry's program.
struct Programs;

struct Ended;

impl RunningCommand for Ended {
    fn cancel(&self) {}
}

impl SourceRunner for Programs {
    fn start(&self, command: CliCommand, done: CommandDone) -> Box<dyn RunningCommand> {
        done(match command.program.as_str() {
            MISSING => CommandEnd::Failed(CommandFailure::Spawn),
            FAILS => CommandEnd::Failed(CommandFailure::Status(1)),
            _ => CommandEnd::Exited {
                stdout: b"ok".to_vec(),
            },
        });
        Box::new(Ended)
    }
}

/// The server `locked` lacks its variable; `signin` refuses the call for want of a sign-in.
struct Servers;

#[async_trait::async_trait]
impl McpRunner for Servers {
    fn eligible(&self, approved: &ApprovedMcp) -> Result<(), McpFailure> {
        match approved.server().label.as_str() {
            "locked" => Err(McpFailure::AuthRequired),
            _ => Ok(()),
        }
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        match execution.approved.server().label.as_str() {
            "signin" => Err(McpFailure::AuthRequired),
            _ => McpResult::new(json!({"content": [], "structuredContent": null})),
        }
    }

    async fn retire(&self, _: &str, _: &str) {}
    async fn shutdown(&self) {}
}

#[derive(Clone, Copy)]
enum Grant {
    Approved,
    Pending,
    Changed,
}

/// A settings file of CLI entries (label, program, approval) and MCP servers (label, approved
/// tools, approval).
fn settings(cli: &[(&str, &str, Grant)], mcp: &[(&str, &[&str], Grant)]) -> String {
    let entries: Vec<Value> = cli
        .iter()
        .map(|(label, program, _)| {
            let mut entry = json!({"label": label, "program": program});
            if label.starts_with("tail") {
                entry["mode"] = json!("stream");
            }
            entry
        })
        .collect();
    let servers: Vec<Value> = mcp
        .iter()
        .map(|(label, ..)| {
            json!({"label": label, "transport": "stdio", "program": "/fixture/no-process",
                "cwd": "/work", "ttl_ms": 0})
        })
        .collect();
    let mut file = json!({"version": 1, "cli": entries, "mcp": {"servers": servers}});
    let parsed = parse_host_settings(&file.to_string()).expect("valid settings");
    let other = "0".repeat(64);
    for (label, _, grant) in cli {
        let hash = &parsed.entry(label).unwrap().definition_hash;
        match grant {
            Grant::Approved => file["approvals"][*label] = json!(hash),
            Grant::Changed => file["approvals"][*label] = json!(other),
            Grant::Pending => {}
        }
    }
    for (label, tools, grant) in mcp {
        let hash = &parsed.mcp().server(label).unwrap().definition_hash;
        let hash = match grant {
            Grant::Approved => hash.as_str(),
            Grant::Changed => other.as_str(),
            Grant::Pending => continue,
        };
        file["mcp"]["approvals"][*label] = json!({"hash": hash, "tools": tools});
    }
    file.to_string()
}

fn nothing_set_up() -> String {
    settings(&[], &[])
}

/// The `plugin.json` of `jira` at `release`, declaring `capabilities`, with one log panel.
fn manifest(release: &str, capabilities: Value) -> String {
    json!({"version": 1, "name": "jira", "release": release, "capabilities": capabilities,
        "panels": {"log": {"title": "Log", "produces": "combine/log@1", "loader": "l.js"}}})
    .to_string()
}

fn load(body: &str) -> String {
    format!("export default async function load(ctx) {{ {body} }}")
}

/// The host's settings file and the watch every reader of it shares, which sees a change only
/// when it is told to read again.
struct SettingsFile {
    dir: ShortTempDir,
    watch: Arc<FsSettingsWatch>,
}

impl SettingsFile {
    fn new(text: &str) -> Arc<SettingsFile> {
        let dir = ShortTempDir::new();
        let path = dir.path().join("settings.json");
        fs::write(&path, text).unwrap();
        let watch = Arc::new(FsSettingsWatch::unwatched(path, Arc::new(|_: &str| {})));
        Arc::new(SettingsFile { dir, watch })
    }

    fn write(&self, text: &str) {
        fs::write(self.dir.path().join("settings.json"), text).unwrap();
        self.watch.reread();
    }
}

struct Rig {
    server: PanelServer,
    client: WireClient,
    mcp: McpWire,
    trust: Arc<FixedHostTrust>,
    settings: Arc<SettingsFile>,
    request: u64,
    _runtime: tokio::runtime::Runtime,
}

impl Rig {
    /// A daemon with `jira@1` installed for the host, declaring `capabilities`, its loader
    /// running `body`.
    fn with_plugin(settings: &str, capabilities: Value, body: &str) -> Rig {
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(
            Scope::Host,
            &[
                ("plugin.json", &manifest("1.0.0", capabilities)),
                ("l.js", &load(body)),
            ],
        );
        Rig::start(SettingsFile::new(settings), trust, None)
    }

    fn start(
        settings: Arc<SettingsFile>,
        trust: Arc<FixedHostTrust>,
        plugin_host: Option<Arc<dyn PluginHost>>,
    ) -> Rig {
        let wall = Arc::new(SystemWallClock);
        let sources = Arc::new(SourceBroker::new(SourceParts {
            settings: settings.watch.clone(),
            runner: Arc::new(Programs),
            mcp_runner: Arc::new(Servers),
            dirs: Arc::new(FsProjectDirs),
            clock: Arc::new(MonotonicClock::new()),
            wall: wall.clone(),
        }));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1)
            .enable_all()
            .build()
            .unwrap();
        let engine = QuickJsLoaderEngine::start_with_mcp(
            EngineShape::loaders(),
            wall,
            sources.clone(),
            Arc::new(McpBroker::new(&sources)),
            runtime.handle().clone(),
        );
        let server = PanelServer::start(PanelServerConfig {
            options: wire_options(),
            host_trust: Some(trust.clone()),
            settings: Some(settings.watch.clone()),
            loader_engine: Some(Arc::new(engine)),
            plugin_host,
            ..PanelServerConfig::default()
        });
        server.spawn_terminal();
        let mut mcp = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
        mcp.wait_loaded();
        let mut client = WireClient::open(&server.socket).0;
        watch_panels(&mut client, &server.space, 1);
        Rig {
            server,
            client,
            mcp,
            trust,
            settings,
            request: 1,
            _runtime: runtime,
        }
    }

    fn create(&mut self, id: &str, plugin: &str) {
        let made = self
            .mcp
            .tool("create_panel", json!({"id": id, "plugin": plugin}));
        assert!(!made.is_error, "{:?}", made.body);
    }

    /// The panel as the next push that `until` holds of lists it.
    fn pushed(&self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let deadline = Instant::now() + ANSWER_WAIT;
        let mut last = None;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let Some(message) = self.client.recv_within(left) else {
                panic!("the panel {id} never matched; last was {last:?}");
            };
            if let DaemonMessage::Panels(panels) = message {
                if let Some(panel) = panels.panels.into_iter().find(|panel| panel.id == id) {
                    if until(&panel) {
                        return panel;
                    }
                    last = Some(panel);
                }
            }
        }
    }

    fn failed(&self, id: &str) -> PanelSummary {
        self.pushed(id, |panel| panel.state == PanelState::Failed)
    }

    /// The panel as a new watch lists it now.
    fn listed(&mut self, id: &str) -> PanelSummary {
        self.request += 1;
        let (_, panels) = rewatch_panels(&mut self.client, &self.server.space, self.request);
        panels
            .panels
            .into_iter()
            .find(|panel| panel.id == id)
            .expect("the panel is listed")
    }

    /// Runs `jira@1/log` to its failure.
    fn fail(&mut self) -> PanelSummary {
        self.create("log", "jira@1/log");
        self.failed("log")
    }
}

fn link_of(panel: &PanelSummary) -> Option<PluginTarget> {
    panel.plugin.as_ref()?.source_approval.as_deref().cloned()
}

fn error_of(panel: &PanelSummary) -> (&str, &str) {
    let error = panel.error.as_ref().expect("the panel has an error");
    (&error.code, &error.message)
}

fn jira(scope: PluginHome) -> PluginTarget {
    PluginTarget {
        name: "jira".into(),
        scope,
    }
}

fn host_jira() -> Option<PluginTarget> {
    Some(jira(PluginHome::Host {}))
}

#[test]
fn an_unapproved_cli_source_names_its_plugin() {
    for entries in [
        &[][..],
        &[("list", OK, Grant::Pending)][..],
        &[("list", OK, Grant::Changed)][..],
    ] {
        let mut rig = Rig::with_plugin(
            &settings(entries, &[]),
            json!({"cli": ["list"]}),
            "await ctx.cli.run('list'); return [];",
        );
        let panel = rig.fail();
        assert_eq!(link_of(&panel), host_jira(), "{:?}", panel.error);

        // The link is the app's: the agent's answers carry no such field.
        for tool in ["list_panels", "panel_status"] {
            let args = match tool {
                "panel_status" => json!({"panel": "log"}),
                _ => json!({}),
            };
            let answer = rig.mcp.tool(tool, args);
            assert!(!answer.is_error, "{:?}", answer.body);
            assert!(!answer.body.to_string().contains("source_approval"));
        }
    }
}

#[test]
fn an_unapproved_mcp_tool_names_its_plugin() {
    let call = "await ctx.mcp.call('tracker', 'Issue.Read', {}); return [];";
    let tools: &[&str] = &["Issue.Read"];
    for servers in [
        &[][..],
        &[("tracker", tools, Grant::Pending)][..],
        &[("tracker", tools, Grant::Changed)][..],
        &[("tracker", &["Issue.List"][..], Grant::Approved)][..],
    ] {
        let mut rig = Rig::with_plugin(
            &settings(&[], servers),
            json!({"mcp": ["tracker/Issue.Read"]}),
            call,
        );
        let panel = rig.fail();
        assert_eq!(link_of(&panel), host_jira(), "{:?}", panel.error);
    }
}

#[test]
fn an_unapproved_stream_names_its_plugin() {
    let mut rig = Rig::with_plugin(
        &settings(&[("tail", OK, Grant::Pending)], &[]),
        json!({"cli": ["tail"]}),
        &format!("ctx.cli.stream('tail', {{}}); return [{LINE}];"),
    );
    let panel = rig.fail();
    assert_eq!(link_of(&panel), host_jira(), "{:?}", panel.error);
}

#[test]
fn a_caught_refusal_still_names_its_plugin() {
    let mut rig = Rig::with_plugin(
        &nothing_set_up(),
        json!({"cli": ["list"]}),
        "try { await ctx.cli.run('list'); } catch (e) { return {type: 'combine/log@1', records: [], \
         errors: [{source: 'jira', code: 'rate_limited', message: 'slow down'}], \
         as_of: '2023-11-14T22:13:20.000Z'}; }",
    );
    let panel = rig.fail();
    assert_eq!(error_of(&panel).0, "empty_with_errors");
    assert_eq!(link_of(&panel), host_jira());
}

/// "Last run failed": the earlier result stays on show, and the link with it.
#[test]
fn a_failed_panel_with_an_old_result_names_its_plugin() {
    let approved = settings(&[("list", OK, Grant::Approved)], &[]);
    let mut rig = Rig::with_plugin(
        &approved,
        json!({"cli": ["list"]}),
        &format!("await ctx.cli.run('list'); return [{LINE}];"),
    );
    rig.create("log", "jira@1/log");
    let good = rig.pushed("log", |panel| panel.state == PanelState::Validated);
    assert_eq!(link_of(&good), None);
    let drawn = good.plugin.unwrap().announcement.unwrap();

    rig.settings
        .write(&settings(&[("list", OK, Grant::Pending)], &[]));
    rig.client
        .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            request: RequestId(20),
            space: rig.server.space.0.clone(),
            panel: "log".to_owned(),
            result_id: Some(drawn.result_id),
            revision: None,
            target_generation: drawn.target_generation,
            provenance: PanelRefreshProvenance::Gesture,
        }));
    let failed = rig.failed("log");
    let shown = failed.plugin.as_ref().unwrap().announcement.as_ref();
    assert_eq!(shown.map(|result| result.mark), Some(ResultMark::Failed));
    assert_eq!(link_of(&failed), host_jira());
}

/// The link reads the settings, not the error: another source's failure shows it too.
#[test]
fn another_cause_with_an_unapproved_source_names_its_plugin() {
    let mut rig = Rig::with_plugin(
        &settings(
            &[
                ("list", FAILS, Grant::Approved),
                ("other", OK, Grant::Pending),
            ],
            &[],
        ),
        json!({"cli": ["list", "other"]}),
        "await ctx.cli.run('list'); return [];",
    );
    let panel = rig.fail();
    assert_eq!(link_of(&panel), host_jira(), "{:?}", panel.error);
}

#[test]
fn a_partial_result_has_no_link() {
    let mut rig = Rig::with_plugin(
        &nothing_set_up(),
        json!({"cli": ["list"]}),
        &format!(
            "try {{ await ctx.cli.run('list'); }} catch (e) {{ return {{type: 'combine/log@1', \
             records: [{LINE}], errors: [{{source: 'jira', code: 'source_failed', message: e.message}}], \
             as_of: '2023-11-14T22:13:20.000Z'}}; }}"
        ),
    );
    rig.create("log", "jira@1/log");
    let panel = rig.pushed("log", |panel| panel.state == PanelState::Validated);
    assert_eq!(link_of(&panel), None);
}

#[test]
fn an_undeclared_label_has_no_link() {
    let mut rig = Rig::with_plugin(
        &settings(
            &[("list", OK, Grant::Approved), ("other", OK, Grant::Pending)],
            &[],
        ),
        json!({"cli": ["list"]}),
        "await ctx.cli.run('other'); return [];",
    );
    let panel = rig.fail();
    assert_eq!(link_of(&panel), None, "{:?}", panel.error);
}

#[test]
fn auth_and_command_failures_have_no_link() {
    // Each loader reports the code it caught, so the panel's error names the cause.
    let caught = |call: &str| {
        format!(
            "try {{ {call}; }} catch (e) {{ return {{type: 'combine/log@1', records: [], \
             errors: [{{source: 'jira', code: e.code, message: e.message}}], \
             as_of: '2023-11-14T22:13:20.000Z'}}; }} return [];"
        )
    };
    let call = |server: &str| caught(&format!("await ctx.mcp.call('{server}', 'Read', {{}})"));
    let run = caught("await ctx.cli.run('list')");
    let tools: &[&str] = &["Read"];
    let cases = [
        (
            settings(&[], &[("signin", tools, Grant::Approved)]),
            json!({"mcp": ["signin/Read"]}),
            call("signin"),
            "auth_required",
        ),
        (
            settings(&[], &[("locked", tools, Grant::Approved)]),
            json!({"mcp": ["locked/Read"]}),
            call("locked"),
            "auth_required",
        ),
        (
            settings(&[("list", MISSING, Grant::Approved)], &[]),
            json!({"cli": ["list"]}),
            run.clone(),
            "source_failed",
        ),
        (
            settings(&[("list", FAILS, Grant::Approved)], &[]),
            json!({"cli": ["list"]}),
            run.clone(),
            "source_failed",
        ),
    ];
    for (settings, capabilities, body, code) in cases {
        let mut rig = Rig::with_plugin(&settings, capabilities, &body);
        let panel = rig.fail();
        assert!(error_of(&panel).1.contains(code), "{:?}", panel.error);
        assert_eq!(link_of(&panel), None, "{:?}", panel.error);
    }
}

#[test]
fn a_panel_that_cannot_run_has_no_link() {
    let mut rig = Rig::with_plugin(
        &nothing_set_up(),
        json!({"cli": ["list"]}),
        "await ctx.cli.run('list'); return [];",
    );

    // A panel no one approved: it never ran, whatever its plugin's sources are.
    rig.server.store.write_outside(
        &rig.server.space,
        "panels/untrusted/panel.json",
        json!({"version": 1, "plugin": "jira@1/log"})
            .to_string()
            .into_bytes(),
    );
    let panel = rig.pushed("untrusted", |panel| panel.state == PanelState::Untrusted);
    assert_eq!(link_of(&panel), None);

    rig.server.store.write_outside(
        &rig.server.space,
        "panels/ghost/panel.json",
        json!({"version": 1, "plugin": "ghost@1/log"})
            .to_string()
            .into_bytes(),
    );
    let panel = rig.failed("ghost");
    assert_eq!(link_of(&panel), None, "{:?}", panel.error);

    assert_eq!(link_of(&rig.fail()), host_jira());
    rig.trust.uninstall(&Scope::Host, "jira");
    let panel = rig.pushed("log", plugin_missing);
    assert_eq!(panel.state, PanelState::Failed);
    assert_eq!(link_of(&panel), None, "{:?}", panel.error);
}

fn plugin_missing(panel: &PanelSummary) -> bool {
    panel
        .error
        .as_ref()
        .is_some_and(|error| error.code == "plugin_missing")
}

/// The target is the install that serves the panel, as its record names it.
#[test]
fn the_link_names_the_install_that_serves_the_panel() {
    for (project_release, project_serves) in [("1.1.0", true), ("2.0.0", false)] {
        let mut rig = Rig::with_plugin(
            &nothing_set_up(),
            json!({"cli": ["list"]}),
            "await ctx.cli.run('list'); return [];",
        );
        let path = rig.server.space.0.clone();
        rig.trust.install(
            Scope::Project(path.clone()),
            &[
                (
                    "plugin.json",
                    &manifest(project_release, json!({"cli": ["list"]})),
                ),
                ("l.js", &load("await ctx.cli.run('list'); return [];")),
            ],
        );
        let serving = if project_serves {
            PluginHome::Project { path }
        } else {
            PluginHome::Host {}
        };
        assert_eq!(link_of(&rig.fail()), Some(jira(serving)));
    }
}

/// Approves what its review shows: it writes the settings file and reads it again, as the real
/// host does after a commit.
struct Grants {
    settings: Arc<SettingsFile>,
    after: String,
}

impl PluginHost for Grants {
    fn call(&self, request: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        let (outcome, digest) = match request.action {
            PluginHelperAction::Preview {
                of: PluginPreview::Sources { target },
            } => (
                PluginOutcome::Review {
                    offer: None,
                    review: Box::new(PluginReview::Sources {
                        target,
                        release: "1.0.0".into(),
                        sources: Vec::new(),
                    }),
                    updated_panels: None,
                },
                Some("digest".to_owned()),
            ),
            PluginHelperAction::Commit { .. } => {
                self.settings.write(&self.after);
                (
                    PluginOutcome::Done {
                        release: None,
                        guidance: None,
                        needs_approval: false,
                    },
                    None,
                )
            }
            other => panic!("only a sources review is asked for, got {other:?}"),
        };
        Ok(PluginHelperReply {
            version: PROTOCOL_VERSION,
            outcome,
            digest,
            copy: None,
        })
    }

    fn shutdown(&self) {}
}

fn plugin_request(client: &mut WireClient, request: u64, op: PluginOp) -> PluginOutcome {
    client.send(&ClientMessage::PluginManagement(PluginManagement {
        request: RequestId(request),
        host_id: HostId("host-a".into()),
        op,
    }));
    loop {
        if let DaemonMessage::PluginManagementResult(result) = client.recv() {
            assert_eq!(result.request, RequestId(request));
            return result.result;
        }
    }
}

#[test]
fn a_grant_clears_the_link() {
    let settings_file = SettingsFile::new(&settings(&[("list", OK, Grant::Pending)], &[]));
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &manifest("1.0.0", json!({"cli": ["list"]}))),
            ("l.js", &load("await ctx.cli.run('list'); return [];")),
        ],
    );
    let grants = Arc::new(Grants {
        settings: settings_file.clone(),
        after: settings(&[("list", OK, Grant::Approved)], &[]),
    });
    let mut rig = Rig::start(settings_file, trust, Some(grants));
    let failed = rig.fail();
    let target = link_of(&failed).expect("the failed panel names its plugin");

    // The app sends the target back on its own connection, which watches no space.
    let mut app = WireClient::open(&rig.server.socket).0;
    let of = PluginPreview::Sources { target };
    let offer = match plugin_request(&mut app, 1, PluginOp::Preview { of }) {
        PluginOutcome::Review {
            offer: Some(offer), ..
        } => offer,
        other => panic!("expected an offer, got {other:?}"),
    };
    let done = plugin_request(&mut app, 2, PluginOp::Confirm { offer });
    assert!(matches!(done, PluginOutcome::Done { .. }), "{done:?}");

    let cleared = rig.pushed("log", |panel| link_of(panel).is_none());
    // Nothing ran again: it is the same failure, without the link.
    assert_eq!(cleared.state, PanelState::Failed);
    assert_eq!(cleared.error, failed.error);
    assert_eq!(link_of(&rig.listed("log")), None);
}

#[test]
fn an_invalid_settings_file_keeps_the_last_answer() {
    let cases = [
        (Grant::Pending, OK, host_jira()),
        (Grant::Approved, FAILS, None),
    ];
    for (grant, program, link) in cases {
        let mut rig = Rig::with_plugin(
            &settings(&[("list", program, grant)], &[]),
            json!({"cli": ["list"]}),
            "await ctx.cli.run('list'); return [];",
        );
        assert_eq!(link_of(&rig.fail()), link);

        rig.settings.write("{");
        assert!(matches!(
            rig.settings.watch.current().state,
            SettingsState::Invalid(_)
        ));
        let panel = rig.listed("log");
        assert_eq!(panel.state, PanelState::Failed);
        assert_eq!(link_of(&panel), link);
    }
}

/// A list whose row opens a detail view, and the detail that runs `gh`.
fn detail_plugin(trust: &FixedHostTrust) {
    let reference = &RecordTypeRegistry::shipped()
        .unwrap()
        .schema(RecordType::Issue)
        .json()["properties"]["ref"];
    let list = json!({"version": 1, "title": "Issues", "record": "combine/issue@1",
        "selection": {"sets": "selected_issue", "value": "/ref", "schema": reference},
        "view": {"node": "table",
            "columns": [{"label": "Title", "cell": {"node": "text", "value": "/title"}}]}});
    let detail = json!({"version": 1, "title": "Issue", "record": "combine/issue_detail@1",
        "selection": {"reads": "selected_issue"},
        "view": {"node": "fields",
            "fields": [{"label": "Title", "value": {"node": "text", "value": "/issue/title"}}]}});
    let plugin = json!({"version": 1, "name": "jira", "release": "1.0.0",
        "kinds": ["list", "detail"], "capabilities": {"cli": ["gh"]},
        "detail_panels": [{"source": "list", "targets": ["detail"]}],
        "panels": {
            "list": {"title": "Issues", "kind": "jira@1/list", "loader": "list.js"},
            "detail": {"title": "Issue", "kind": "jira@1/detail", "loader": "detail.js"}}});
    let rows = json!({"type": "combine/issue@1", "as_of": "2023-11-14T22:13:20.000Z",
        "records": [{"ref": issue_ref(), "title": "A bug", "state": "Open",
            "native_state": "open", "url": "https://example.test/item/1",
            "labels": [], "assignees": []}]});
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &plugin.to_string()),
            ("kinds/list.json", &list.to_string()),
            ("kinds/detail.json", &detail.to_string()),
            ("list.js", &load(&format!("return {rows};"))),
            ("detail.js", &load("await ctx.cli.run('gh'); return [];")),
        ],
    );
}

fn issue_ref() -> Value {
    json!({"backend": "github", "site": "github.com", "scope": "acme/other", "id": "1"})
}

/// The open detail's one view, once `until` holds of it.
#[track_caller]
fn view_of(client: &WireClient, until: impl Fn(&DetailModalView) -> bool) -> DetailModalView {
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut last = Vec::new();
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = client.recv_within(left) else {
            panic!("no detail view matched; the last were {last:?}");
        };
        match message {
            DaemonMessage::DetailModalState(DetailModalState { views, .. }) => {
                if let Some(view) = views.iter().find(|view| until(view)) {
                    return view.clone();
                }
                last = views;
            }
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
}

/// Waits for the server to stop flushing: something it owes and can't send would keep it at it.
fn settle(server: &PanelServer) {
    let stats = server.server.stats();
    let quiet = Duration::from_millis(500);
    let settled = wait_until(ANSWER_WAIT, || {
        let before = stats.flushes();
        thread::sleep(quiet);
        stats.flushes() == before
    });
    assert!(settled, "the server never stopped flushing");
}

/// A tile that follows the selection is given its state for each client, apart from the rest.
#[test]
fn a_tile_that_follows_the_selection_names_its_plugin() {
    let trust = Arc::new(FixedHostTrust::new());
    detail_plugin(&trust);
    let mut rig = Rig::start(SettingsFile::new(&nothing_set_up()), trust, None);
    rig.create("list", "jira@1/list");
    rig.create("detail", "jira@1/detail");
    let waiting = rig.pushed("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.selection_empty)
    });
    assert_eq!(link_of(&waiting), None);
    rig.client.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(20),
        space: rig.server.space.0.clone(),
        key: "selected_issue".to_owned(),
        value: SelectionJson::new(issue_ref().to_string()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    let panel = rig.failed("detail");
    assert_eq!(link_of(&panel), host_jira(), "{:?}", panel.error);
}

#[test]
fn a_detail_view_names_its_plugin() {
    let trust = Arc::new(FixedHostTrust::new());
    detail_plugin(&trust);
    let mut rig = Rig::start(SettingsFile::new(&nothing_set_up()), trust, None);
    rig.create("list", "jira@1/list");
    let listed = rig.pushed("list", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_some())
    });
    let offered = listed.plugin.unwrap().announcement.unwrap();

    rig.client
        .send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(20),
            rig.server.space.0.clone(),
            "selected_issue".to_owned(),
            SelectionJson::new(issue_ref().to_string()).unwrap(),
            "list".to_owned(),
            offered.result_id,
            offered.result_id,
            0,
            offered.target_generation,
        )));
    let untrusted = view_of(&rig.client, |view| {
        view.state == PanelState::Untrusted && view.plugin.manifest_hash.is_some()
    });
    assert_eq!(untrusted.plugin.source_approval, None);
    rig.client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(21),
        space: rig.server.space.0.clone(),
        panel: untrusted.panel.clone(),
        manifest_hash: untrusted.plugin.manifest_hash.unwrap(),
    }));
    let failed = view_of(&rig.client, |view| view.state == PanelState::Failed);
    assert_eq!(
        failed.plugin.source_approval.as_deref().cloned(),
        host_jira()
    );
    // Once the view with its link is sent, the server owes nothing more.
    settle(&rig.server);

    // Approved in a terminal: the open view follows the settings.
    rig.settings
        .write(&settings(&[("gh", OK, Grant::Approved)], &[]));
    // Any request makes the server look at what the client is owed again.
    rig.client
        .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request: RequestId(22),
            space: rig.server.space.0.clone(),
            panel: "list".to_owned(),
        }));
    let approved = view_of(&rig.client, |view| view.plugin.source_approval.is_none());
    assert_eq!(approved.state, PanelState::Failed);
    assert_eq!(approved.error, failed.error);
}

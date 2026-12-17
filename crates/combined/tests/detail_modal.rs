#![cfg(feature = "test-support")]

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::*;
use combined::adapters::{
    fs::project_dirs::FsProjectDirs,
    loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine},
    sources::{CliRunner, McpBroker},
};
use combined::core::{SourceBroker, SourceParts};
use combined::model::{parse_host_settings, ManifestApproval, Origin, Scope, ValueApproval};
use combined::ports::{ApprovedMcp, HostTrust, McpExecution, McpFailure, McpResult, McpRunner};
use combined::testing::{
    write_executable, FakeSourceRunner, FakeWallClock, FixedHostTrust, FixedSettings,
    HeldLoaderEngine, NoMcpRunner, PanelServer, PanelServerConfig, ShortTempDir, WireClient,
    ANSWER_WAIT,
};
use combined::wiring::clock::MonotonicClock;
use serde_json::{json, Value};

const PROGRESS: Duration = Duration::from_secs(1);

#[track_caller]
fn receive<T>(
    client: &WireClient,
    wait: Duration,
    mut take: impl FnMut(DaemonMessage) -> Option<T>,
) -> T {
    let deadline = Instant::now() + wait;
    let mut last = None;
    loop {
        let Some(message) = client.recv_within(deadline.saturating_duration_since(Instant::now()))
        else {
            panic!("no matching message within {wait:?}; last was {last:?}");
        };
        last = Some(message.type_name());
        if let Some(value) = take(message) {
            return value;
        }
    }
}

fn barrier(client: &mut WireClient, id: u64) {
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(id),
    }));
    receive(client, PROGRESS, |message| match message {
        DaemonMessage::Terminals(list) if list.request == Some(RequestId(id)) => Some(()),
        _ => None,
    });
}

fn install(trust: &FixedHostTrust, provider: &str) {
    if provider == "append-fixture" {
        use combined::core::{RecordType, RecordTypeRegistry};
        let reference = &RecordTypeRegistry::shipped()
            .unwrap()
            .schema(RecordType::Issue)
            .json()["properties"]["ref"];
        let list = json!({"version":1,"title":"Issues","record":"combine/issue@1",
            "selection":{"sets":"selected_issue","value":"/ref","schema":reference},
            "paging":{"mode":"append","key":"/ref"},
            "view":{"node":"table","columns":[{"label":"Title","cell":{"node":"text","value":"/title"}}]}
        }).to_string();
        trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"append-fixture","release":"1.0.0","kinds":["list","detail"],
                "detail_panels":[{"source":"list","targets":["detail"]}],"panels":{
                "list":{"title":"Issues","kind":"append-fixture@1/list","loader":"l.js"},
                "detail":{"title":"Issue inspector","kind":"append-fixture@1/detail","loader":"l.js"}}}"#),
            ("kinds/list.json", &list),
            ("kinds/detail.json", r#"{"version":1,"title":"Issue inspector","record":"combine/issue_detail@1",
                "selection":{"reads":"selected_issue"},
                "view":{"node":"fields","fields":[{"label":"Title","value":{"node":"text","value":"/issue/title"}}]}}"#),
            ("l.js", "export default () => [];"),
        ]);
        return;
    }
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(provider);
    let files: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            matches!(
                path.extension().and_then(|ext| ext.to_str()),
                Some("js" | "json")
            )
        })
        .map(|path| {
            (
                path.file_name().unwrap().to_str().unwrap().to_owned(),
                std::fs::read_to_string(path).unwrap(),
            )
        })
        .collect();
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    trust.install(Scope::Host, &borrowed);
}

fn watch(client: &mut WireClient, space: &str, id: u64) -> LayoutSnapshot {
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(id),
        space: space.to_owned(),
    }));
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Layout(layout) if layout.request == Some(RequestId(id)) => {
            Some(layout.layout)
        }
        _ => None,
    })
}

fn source_panel(client: &WireClient, test: impl Fn(&PluginPanel) -> bool) -> PluginPanel {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) => {
            assert!(panels
                .panels
                .iter()
                .all(|panel| !panel.id.starts_with(DETAIL_HANDLE_PREFIX)));
            panels
                .panels
                .into_iter()
                .find(|panel| panel.id == "list")
                .and_then(|panel| {
                    assert_ne!(
                        panel.state,
                        PanelState::Failed,
                        "list failed: {:?}",
                        panel.error
                    );
                    panel.plugin
                })
                .filter(&test)
        }
        _ => None,
    })
}

fn held_result(engine: &HeldLoaderEngine, slot: usize, result: Value) {
    engine.finish(
        slot,
        Ok(HeldLoaderEngine::returned(
            &result.to_string(),
            1_800_000_000_000,
        )),
    );
}

fn manifest(client: &mut WireClient, space: &str, panel: &str, id: u64) -> ExecutionManifest {
    client.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
        request: RequestId(id),
        space: space.to_owned(),
        panel: panel.to_owned(),
    }));
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::ExecutionManifest(manifest) if manifest.request == RequestId(id) => {
            Some(manifest)
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => panic!("{error:?}"),
        _ => None,
    })
}

fn approve(
    client: &mut WireClient,
    space: &str,
    panel: &str,
    hash: String,
    id: u64,
) -> Vec<DetailModalState> {
    client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(id),
        space: space.to_owned(),
        panel: panel.to_owned(),
        manifest_hash: hash,
    }));
    let mut snapshots = Vec::new();
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelApproved(reply) if reply.request == RequestId(id) => Some(()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => panic!("{error:?}"),
        DaemonMessage::DetailModalState(state) => {
            snapshots.push(state);
            None
        }
        _ => None,
    });
    snapshots
}

fn outcome(client: &WireClient, id: u64) -> DetailOutcome {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::DetailRowSelected(row) if row.request == RequestId(id) => {
            match row.outcome {
                DetailRowSelectedOutcome::Applied { detail_outcome, .. }
                | DetailRowSelectedOutcome::Ignored { detail_outcome, .. } => Some(detail_outcome),
                refusal => panic!("ordinary selection unexpectedly refused: {refusal:?}"),
            }
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => panic!("{error:?}"),
        _ => None,
    })
}

#[track_caller]
fn snapshot(
    client: &WireClient,
    id: u64,
    predicate: impl Fn(&DetailModalState) -> bool,
) -> DetailModalState {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::DetailModalState(state)
            if state.activation == RequestId(id) && predicate(&state) =>
        {
            Some(state)
        }
        _ => None,
    })
}

struct Draw {
    server: PanelServer,
    owner: WireClient,
    engine: HeldLoaderEngine,
    trust: Arc<FixedHostTrust>,
    layout: LayoutSnapshot,
    first: ResultAnnouncement,
    value: Value,
    key: &'static str,
}

impl Draw {
    fn open(
        provider: &str,
        source: &str,
        panel_params: Value,
        settings: Value,
        value: Value,
        pr: bool,
    ) -> Self {
        let trust = Arc::new(FixedHostTrust::new());
        install(&trust, provider);
        let engine = HeldLoaderEngine::new();
        let server = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..Default::default()
        });
        server.store.write_outside(
            &server.space,
            "panels/list/panel.json",
            json!({"version":1,"plugin":source,"params":panel_params})
                .to_string()
                .into_bytes(),
        );
        server.store.write_outside(&server.space, "layout.json",
            json!({"version":1,"root":{"type":"tile","id":"main","panels":["list"],"active":"list"}}).to_string().into_bytes());
        if settings != json!({}) {
            server.store.write_outside(
                &server.space,
                "settings.json",
                json!({"version":1,"settings":settings})
                    .to_string()
                    .into_bytes(),
            );
        }
        server.spawn_terminal();
        server.wait_listed(Path::new(&server.space.0));
        let (mut owner, _) = WireClient::open(&server.socket);
        let layout = watch(&mut owner, &server.space.0, 1);
        let src = source_panel(&owner, |panel| panel.manifest_hash.is_some());
        owner.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request: RequestId(2),
            space: server.space.0.clone(),
            panel: "list".to_owned(),
            manifest_hash: src.manifest_hash.unwrap(),
        }));
        receive(&owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelApproved(approval) if approval.request == RequestId(2) => Some(()),
            DaemonMessage::Error(error) if error.request == Some(RequestId(2)) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        assert!(engine.wait_for_runs(1));
        let (record, key) = if pr {
            (
                json!({"type":"combine/pull_request@1","page":{"next_cursor":null,"truncated":false},"records":[{"ref":value,"title":"A change","state":"Open",
                "author":"dev","url":"https://github.com/acme/other/pull/7","head":"feature","base":"main",
                "updated_at":"2026-12-01T00:00:00Z"}]}),
                "selected_pr",
            )
        } else {
            (
                json!({"type":"combine/issue@1","page":{"next_cursor":(provider == "append-fixture").then_some("more"),"truncated":false},"records":[{"ref":value,"title":"A bug","state":"Open","native_state":"open",
                "url":"https://example.test/item/7","labels":[],"assignees":[]}]}),
                "selected_issue",
            )
        };
        held_result(&engine, 0, record);
        let first = source_panel(&owner, |panel| panel.announcement.is_some())
            .announcement
            .unwrap();
        Self {
            server,
            owner,
            engine,
            trust,
            layout,
            first,
            value,
            key,
        }
    }

    fn row(&mut self, id: u64, index: u16) {
        self.owner
            .send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
                RequestId(id),
                self.server.space.0.clone(),
                self.key.to_owned(),
                SelectionJson::new(self.value.to_string()).unwrap(),
                "list".to_owned(),
                self.first.result_id,
                self.first.result_id,
                index,
                self.first.target_generation,
            )));
    }
}

#[test]
fn github_pr_open_is_private_and_an_inactive_checks_pin_retires_it() {
    let mut draw = Draw::open(
        "github",
        "github@2/pull-requests",
        json!({}),
        json!({}),
        json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"}),
        true,
    );
    let space = draw.server.space.0.clone();
    draw.row(3, 1);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::StaleSource);
    draw.row(4, 0);
    assert_eq!(outcome(&draw.owner, 4), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 4, |state| !state.views.is_empty());
    assert_eq!(
        opened
            .views
            .iter()
            .map(|view| view.plugin.reference.as_str())
            .collect::<Vec<_>>(),
        ["github@2/pr-detail", "github@2/checks", "github@2/diff"]
    );
    assert!(opened
        .views
        .iter()
        .all(|view| view.state == PanelState::Untrusted));
    let handle = &opened.views[2].panel;
    let (mut stranger, _) = WireClient::open(&draw.server.socket);
    watch(&mut stranger, &space, 1);
    stranger.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
        request: RequestId(2),
        space: space.clone(),
        panel: handle.clone(),
    }));
    receive(&stranger, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(2)) => {
            assert_eq!(error.code, ErrorCode::UnknownPanel);
            Some(())
        }
        DaemonMessage::DetailModalState(_) => panic!("private state reached a stranger"),
        _ => None,
    });
    let approved = manifest(&mut draw.owner, &space, handle, 5);
    assert!(!approved.approved);
    assert!(approved
        .also
        .iter()
        .all(|id| !id.starts_with(DETAIL_HANDLE_PREFIX)));
    assert_eq!(draw.engine.runs(), 1, "no implicit approval for any detail");
    draw.owner.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(9),
        space: space.clone(),
        panel: handle.clone(),
        manifest_hash: approved.manifest_hash,
    }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelApproved(reply) if reply.request == RequestId(9) => Some(()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(9)) => panic!("{error:?}"),
        _ => None,
    });
    assert!(draw.engine.wait_for_runs(2));
    let selection = draw.engine.run(1).request.selection.unwrap();
    assert_eq!(selection.last.as_deref(), Some("selected_pr"));
    assert_eq!(selection.state["selected_pr"], draw.value);
    let diff = |path: &str, cursor: Option<&str>| {
        json!({
            "type":"combine/diff@1", "records":[{
                "path":path, "status":"Added", "binary":false, "additions":1, "deletions":0,
                "patch":"@@ -0,0 +1 @@\n+text\n", "truncated":false
            }], "page":{"next_cursor":cursor,"truncated":false}
        })
    };
    held_result(&draw.engine, 1, diff("a.txt", Some("second")));
    let first = snapshot(&draw.owner, 4, |state| {
        state
            .views
            .get(2)
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    let result = first.views[2]
        .plugin
        .announcement
        .as_ref()
        .unwrap()
        .result_id;
    draw.owner
        .send(&ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(10),
            space: space.clone(),
            panel: handle.clone(),
            result_id: result,
        }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(result) if result.request == RequestId(10) => Some(()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(10)) => panic!("{error:?}"),
        _ => None,
    });
    draw.owner.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(11),
        space: space.clone(),
        panel: handle.clone(),
        cursor: "second".to_owned(),
    }));
    barrier(&mut draw.owner, 12);
    assert!(draw.engine.wait_for_runs(3));

    draw.server.store.write_outside(
        &draw.server.space,
        "panels/checks/panel.json",
        json!({"version":1,"plugin":"github@2/checks"})
            .to_string()
            .into_bytes(),
    );
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) if panels.panels.iter().any(|panel| panel.id == "checks") => {
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(6),
        space: space.clone(),
        base_layout_revision: draw.layout.layout_revision,
        ops: vec![
            LayoutOp::AddPanel {
                panel: "checks".to_owned(),
                tile: Some("main".to_owned()),
            },
            LayoutOp::SetActive {
                tile: "main".to_owned(),
                panel: "list".to_owned(),
            },
        ],
    }));
    receive(&draw.owner, PROGRESS, |message| match message {
        DaemonMessage::PageRequested(page) if page.request == RequestId(11) => {
            assert_eq!(page.outcome, PageRequestedOutcome::Superseded);
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(6)) => panic!("{error:?}"),
        _ => None,
    });
    held_result(&draw.engine, 2, diff("b.txt", None));
    barrier(&mut draw.owner, 13);
    draw.row(14, 0);
    assert_eq!(outcome(&draw.owner, 14), DetailOutcome::Pinned);
    let saved = draw
        .server
        .store
        .bytes(&draw.server.space, "layout.json")
        .unwrap();
    assert!(!String::from_utf8(saved)
        .unwrap()
        .contains(DETAIL_HANDLE_PREFIX));
    assert!(draw
        .server
        .store
        .bytes(&draw.server.space, &format!("panels/{handle}/panel.json"))
        .is_none());
}

#[test]
fn github_issue_detail_routes_to_the_row_repository_under_separate_cli_approval() {
    let scratch = ShortTempDir::new();
    let program = scratch.path().join("fixture-gh");
    write_executable(
        &program,
        r#"#!/bin/sh
case "$1" in
  list)
    printf '%s\n' '[{"number":7,"title":"Row","state":"OPEN","labels":[],"assignees":[],"updatedAt":"2026-12-01T00:00:00Z","url":"https://github.com/acme/other/issues/7"}]'
    ;;
  view)
    test "$2" = 7 && test "$3" = github.com/acme/other || exit 91
    printf '%s\n' '{"number":7,"title":"Cross-repo detail","state":"OPEN","labels":[],"assignees":[],"updatedAt":"2026-12-01T00:00:00Z","url":"https://github.com/acme/other/issues/7","body":"Detail body","comments":[]}'
    ;;
  *) exit 92 ;;
esac
"#,
    );
    let mut config = json!({"version":1,"cli":[
        {"label":"github-issues","program":program,"args":["list","{limit}"],
         "slots":{"limit":{"type":"integer","min":1,"max":200}},"output":"json","timeout_ms":1000},
        {"label":"github-issue-detail","program":program,"args":["view","{number}","{repo}"],
         "slots":{"number":{"type":"integer","min":1,"max":2147483647},
             "repo":{"type":"string","pattern":"github\\.com/[a-z-]+/[a-z-]+"}},
         "output":"json","timeout_ms":1000,"ttl_ms":0},
    ]});
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    config["approvals"] =
        json!({"github-issues":parsed.entry("github-issues").unwrap().definition_hash});
    let settings = Arc::new(FixedSettings::loaded(&config.to_string()));
    let broker = Arc::new(SourceBroker::new(SourceParts {
        settings: settings.clone(),
        runner: Arc::new(CliRunner::new(Some(scratch.path().to_owned()))),
        mcp_runner: Arc::new(NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(1_800_000_000_000)),
    }));
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        sources: Some(broker),
        ..Default::default()
    });
    let space = &server.space.0;
    server.store.write_outside(
        &server.space,
        "panels/list/panel.json",
        json!({"version":1,"plugin":"github@2/issues"})
            .to_string()
            .into_bytes(),
    );
    server.store.write_outside(
        &server.space,
        "layout.json",
        json!({"version":1,"root":{"type":"tile","id":"main","panels":["list"],"active":"list"}})
            .to_string()
            .into_bytes(),
    );
    server.spawn_terminal();
    server.wait_listed(Path::new(space));
    let (mut client, _) = WireClient::open(&server.socket);
    watch(&mut client, space, 1);
    let list = source_panel(&client, |panel| panel.manifest_hash.is_some());
    approve(&mut client, space, "list", list.manifest_hash.unwrap(), 2);
    // A result can arrive before the approval receipt.
    watch(&mut client, space, 8);
    let first = source_panel(&client, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    let gesture = |id| {
        ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(id),
            space.clone(),
            "selected_issue".to_owned(),
            SelectionJson::new(
                r#"{"backend":"github","site":"github.com","scope":"acme/other","id":"7"}"#
                    .to_owned(),
            )
            .unwrap(),
            "list".to_owned(),
            first.result_id,
            first.result_id,
            0,
            first.target_generation,
        ))
    };
    client.send(&gesture(3));
    assert_eq!(outcome(&client, 3), DetailOutcome::Opened);
    let opened = snapshot(&client, 3, |state| !state.views.is_empty());
    let panel = &opened.views[0].panel;
    let shown = manifest(&mut client, space, panel, 4);
    let observed = approve(&mut client, space, panel, shown.manifest_hash, 5);
    let is_failed = |state: &DetailModalState| {
        state
            .views
            .first()
            .is_some_and(|view| view.state == PanelState::Failed)
    };
    let failed = observed
        .into_iter()
        .find(is_failed)
        .unwrap_or_else(|| snapshot(&client, 3, is_failed));
    assert!(
        failed.views[0].plugin.announcement.is_none(),
        "no result without a separate source grant"
    );
    config["approvals"]["github-issue-detail"] =
        json!(parsed.entry("github-issue-detail").unwrap().definition_hash);
    settings.set_text(&config.to_string()).unwrap();
    client.send(&gesture(6));
    assert_eq!(outcome(&client, 6), DetailOutcome::Opened);
    let published = snapshot(&client, 6, |state| {
        state.views.first().is_some_and(|view| {
            assert_ne!(
                view.state,
                PanelState::Failed,
                "approved detail failed: {:?}",
                view.error
            );
            view.plugin.announcement.is_some()
        })
    });
    let view = &published.views[0];
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(7),
        space: space.clone(),
        panel: view.panel.clone(),
        result_id: view.plugin.announcement.as_ref().unwrap().result_id,
    }));
    let body = receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(reply) if reply.request == RequestId(7) => Some(reply.result),
        DaemonMessage::Error(error) if error.request == Some(RequestId(7)) => panic!("{error:?}"),
        _ => None,
    });
    let body: Value = serde_json::from_str(body.as_str()).unwrap();
    assert_eq!(body["records"][0]["issue"]["ref"]["scope"], "acme/other");
    assert_eq!(body["records"][0]["issue"]["title"], "Cross-repo detail");
}

#[test]
fn jira_and_linear_keep_required_parameter_provenance_in_the_private_manifest() {
    for (family, source, params, settings, selected, expected) in [
        (
            "jira",
            "jira@2/issue-list",
            json!({"project":"LIST","site":"override.atlassian.net"}),
            json!({"jira.project":"FILTER","jira.site":"configured.atlassian.net"}),
            json!({"backend":"jira","site":"override.atlassian.net","scope":"LIST","id":"LIST-7"}),
            vec![
                ("project", "FILTER", ParamSource::Setting),
                ("site", "override.atlassian.net", ParamSource::Panel),
            ],
        ),
        (
            "jira",
            "jira@2/issue-list",
            json!({"project":"LIST"}),
            json!({"jira.project":"FILTER","jira.site":"configured.atlassian.net"}),
            json!({"backend":"jira","site":"configured.atlassian.net","scope":"LIST","id":"LIST-7"}),
            vec![
                ("project", "FILTER", ParamSource::Setting),
                ("site", "configured.atlassian.net", ParamSource::Setting),
            ],
        ),
        (
            "linear",
            "linear@1/issue-list",
            json!({"workspace":"acme"}),
            json!({"linear.workspace":"other","linear.team":"ENG"}),
            json!({"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-7"}),
            vec![
                ("team", "ENG", ParamSource::Setting),
                ("workspace", "acme", ParamSource::Panel),
            ],
        ),
    ] {
        let mut draw = Draw::open(family, source, params, settings, selected, false);
        let space = draw.server.space.0.clone();
        draw.row(3, 0);
        assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
        let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
        assert_eq!(opened.views.len(), 1);
        let view = &opened.views[0];
        assert_eq!(
            view.plugin.reference,
            source.replace("issue-list", "issue-detail")
        );
        let shown = manifest(&mut draw.owner, &space, &view.panel, 4);
        assert_eq!(
            shown
                .params
                .iter()
                .map(|param| (
                    param.name.as_str(),
                    param.value.as_str().unwrap(),
                    param.from,
                ))
                .collect::<Vec<_>>(),
            expected
        );
        approve(&mut draw.owner, &space, &view.panel, shown.manifest_hash, 5);
        assert!(draw.engine.wait_for_runs(2));
        let run = draw.engine.run(1);
        assert_eq!(
            run.request.selection.as_ref().unwrap().last.as_deref(),
            Some("selected_issue")
        );
        assert_eq!(
            run.request.selection.unwrap().state["selected_issue"],
            draw.value
        );
        held_result(
            &draw.engine,
            1,
            json!({"type":"combine/issue_detail@1","records":[]}),
        );
        let published = snapshot(&draw.owner, 3, |state| {
            state
                .views
                .first()
                .is_some_and(|view| view.plugin.announcement.is_some())
        });
        assert_eq!(
            published.views[0]
                .plugin
                .announcement
                .as_ref()
                .unwrap()
                .records,
            0
        );
    }
}

#[test]
fn append_winner_matches_current_offer() {
    let mut draw = Draw::open(
        "append-fixture",
        "append-fixture@1/list",
        json!({}),
        json!({}),
        json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"}),
        false,
    );
    let space = draw.server.space.0.clone();
    let record = |title| {
        json!({"ref":draw.value,"title":title,"state":"Open","native_state":"open",
        "url":"https://example.test/item/7","labels":[],"assignees":[]})
    };
    let page = |records| json!({"type":"combine/issue@1","page":{"next_cursor":null,"truncated":false},"records":records});
    let ask = |id| {
        ClientMessage::RequestPage(RequestPage {
            request: RequestId(id),
            space: space.clone(),
            panel: "list".to_owned(),
            cursor: "more".to_owned(),
        })
    };
    draw.owner.send(&ask(3));
    assert!(draw.engine.wait_for_runs(2));
    held_result(
        &draw.engine,
        1,
        page(vec![record("second"), record("duplicate")]),
    );
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(3) => {
            assert!(matches!(reply.outcome, PageRequestedOutcome::Failed { .. }));
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&ask(4));
    assert!(draw.engine.wait_for_runs(3));
    held_result(&draw.engine, 2, page(vec![record("replacement")]));
    let later = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(4) => match reply.outcome
        {
            PageRequestedOutcome::Published { result_id } => Some(result_id),
            other => panic!("{other:?}"),
        },
        _ => None,
    });
    draw.row(5, 0);
    assert_eq!(outcome(&draw.owner, 5), DetailOutcome::StaleSource);
    draw.owner
        .send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(6),
            space.clone(),
            draw.key.to_owned(),
            SelectionJson::new(draw.value.to_string()).unwrap(),
            "list".to_owned(),
            draw.first.result_id,
            later,
            0,
            draw.first.target_generation,
        )));
    assert_eq!(outcome(&draw.owner, 6), DetailOutcome::Opened);
    let state = snapshot(&draw.owner, 6, |state| !state.views.is_empty());
    assert_eq!(state.views[0].plugin.reference, "append-fixture@1/detail");
}

#[test]
fn restart_private_approval_has_no_preferential_history() {
    let mut draw = Draw::open(
        "jira",
        "jira@2/issue-list",
        json!({"project":"LIST","site":"company.atlassian.net"}),
        json!({"jira.project":"FIRST"}),
        json!({"backend":"jira","site":"company.atlassian.net","scope":"LIST","id":"LIST-7"}),
        false,
    );
    let space = draw.server.space.0.clone();
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let handle = &opened.views[0].panel;
    let original = manifest(&mut draw.owner, &space, handle, 4);
    approve(
        &mut draw.owner,
        &space,
        handle,
        original.manifest_hash.clone(),
        5,
    );
    assert!(draw.engine.wait_for_runs(2));
    let empty = || json!({"type":"combine/issue_detail@1","records":[]});
    held_result(&draw.engine, 1, empty());
    snapshot(&draw.owner, 3, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    assert!(draw
        .trust
        .recorded()
        .iter()
        .any(|record| record.panel == *handle && record.hash == original.manifest_hash));

    let trust = draw.trust.current();
    let approved_setting = trust.file.with_value(ValueApproval {
        space: space.clone(),
        key: "jira.project".to_owned(),
        value: json!("SECOND"),
        at_ms: 1,
    });
    let mut crowded = approved_setting.clone();
    for i in 0..16 {
        crowded = crowded.with_approval(ManifestApproval {
            hash: format!("{i:064x}"),
            space: space.clone(),
            panel: format!("unrelated-{i}"),
            origin: Origin::User,
            at_ms: 1_900_000_000_000 + i,
            settings: [("jira.project".to_owned(), json!("NO_MATCH"))].into(),
        });
    }
    draw.trust.set(crowded, trust.plugins.as_ref().clone());
    draw.server.restart();
    (draw.owner, _) = WireClient::open(&draw.server.socket);
    watch(&mut draw.owner, &space, 1);
    assert!(draw.engine.wait_for_runs(3));
    held_result(
        &draw.engine,
        2,
        json!({
            "type":"combine/issue@1", "page":{"next_cursor":null,"truncated":false},
            "records":[{"ref":draw.value,"title":"Issue","state":"Open","native_state":"open",
                 "url":"https://company.atlassian.net/browse/LIST-7","assignees":[],"labels":[]}]
        }),
    );
    draw.first = source_panel(&draw.owner, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    draw.row(2, 0);
    assert_eq!(outcome(&draw.owner, 2), DetailOutcome::Opened);
    let revived = snapshot(&draw.owner, 2, |state| !state.views.is_empty());
    assert_eq!(revived.views[0].panel, *handle);
    let exact = manifest(&mut draw.owner, &space, handle, 3);
    assert_eq!(exact.manifest_hash, original.manifest_hash);
    assert!(exact.approved, "an exact approval still qualifies");
    assert!(draw.engine.wait_for_runs(4));
    held_result(&draw.engine, 3, empty());

    draw.owner.send(&ClientMessage::SaveSetting(SaveSetting {
        request: RequestId(6),
        space: space.clone(),
        key: "jira.project".to_owned(),
        value: ScalarValue::String("SECOND".to_owned()),
        expected: Some(ScalarValue::String("FIRST".to_owned())),
    }));
    let changed = snapshot(&draw.owner, 2, |state| {
        assert!(
            !state.views.is_empty(),
            "a detail-only setting change must not retire the View"
        );
        state.views.first().is_some_and(|view| {
            view.plugin
                .manifest_hash
                .as_ref()
                .is_some_and(|hash| hash != &exact.manifest_hash)
        })
    });
    assert_eq!(changed.views[0].state, PanelState::Untrusted);
    let shown = manifest(&mut draw.owner, &space, handle, 4);
    assert!(
        !shown.approved,
        "the same spelling must not promote the older candidate past sixteen"
    );
    assert!(
        shown.unapproved_settings.is_empty(),
        "the value itself was approved"
    );
    draw.trust
        .set(approved_setting, trust.plugins.as_ref().clone());
    assert!(
        draw.engine.wait_for_runs(5),
        "the ordinary candidate qualifies inside the bound"
    );
    held_result(&draw.engine, 4, empty());
    assert!(manifest(&mut draw.owner, &space, handle, 5).approved);
}

#[derive(Default)]
struct LinearStub(Mutex<Vec<(String, Value)>>);

#[async_trait::async_trait]
impl McpRunner for LinearStub {
    fn eligible(&self, _: &ApprovedMcp) -> Result<(), McpFailure> {
        Ok(())
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        let tool = execution.approved.tool().tool();
        let args = Value::Object(execution.arguments.into_object());
        self.0.lock().unwrap().push((tool.to_owned(), args));
        let fixture: Value =
            serde_json::from_str(include_str!("fixtures/linear/detail.json")).unwrap();
        let payload = match tool {
            "list_issues" => json!({"issues":[fixture["issue"]],"hasNextPage":false}),
            "get_issue" => fixture["issue"].clone(),
            "list_comments" => json!({"comments":[fixture["comment"]],"hasNextPage":false}),
            _ => panic!("unexpected Linear tool {tool}"),
        };
        McpResult::new(json!({"content":[],"structuredContent":payload}))
    }

    async fn retire(&self, _: &str, _: &str) {}
    async fn shutdown(&self) {}
}

#[test]
fn linear_detail_uses_the_brokers_separate_tool_grants() {
    let mut config = json!({"version":1,"mcp":{"servers":[{
        "label":"linear","transport":"http","url":"https://linear.invalid/mcp","ttl_ms":0,
        "timeout_ms":1000
    }]}});
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    let hash = &parsed.mcp().server("linear").unwrap().definition_hash;
    config["mcp"]["approvals"]["linear"] = json!({"hash":hash,"tools":["list_issues"]});
    let settings = Arc::new(FixedSettings::loaded(&config.to_string()));
    let transport = Arc::new(LinearStub::default());
    let wall = Arc::new(FakeWallClock::new(1_800_000_000_000));
    let broker = Arc::new(SourceBroker::new(SourceParts {
        settings: settings.clone(),
        runner: Arc::new(FakeSourceRunner::new()),
        mcp_runner: transport.clone(),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: wall.clone(),
    }));
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(2)
        .build()
        .unwrap();
    let mcp = Arc::new(McpBroker::new(&broker));
    let loader = QuickJsLoaderEngine::start_with_mcp(
        EngineShape::loaders_with(LoaderLimits::default()),
        wall,
        broker,
        mcp,
        runtime.handle().clone(),
    );
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "linear");
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        loader_engine: Some(Arc::new(loader)),
        ..Default::default()
    });
    let space = &server.space.0;
    server.store.write_outside(
        &server.space,
        "settings.json",
        json!({"version":1,"settings":{"linear.workspace":"other","linear.team":"ENG"}})
            .to_string()
            .into_bytes(),
    );
    server.store.write_outside(
        &server.space,
        "panels/list/panel.json",
        json!({"version":1,"plugin":"linear@1/issue-list","params":{"workspace":"acme"}})
            .to_string()
            .into_bytes(),
    );
    server.store.write_outside(
        &server.space,
        "layout.json",
        json!({"version":1,"root":{"type":"tile","id":"main","panels":["list"],"active":"list"}})
            .to_string()
            .into_bytes(),
    );
    server.spawn_terminal();
    server.wait_listed(Path::new(space));
    let (mut client, _) = WireClient::open(&server.socket);
    watch(&mut client, space, 1);
    let list = source_panel(&client, |panel| panel.manifest_hash.is_some());
    approve(&mut client, space, "list", list.manifest_hash.unwrap(), 2);
    watch(&mut client, space, 8);
    let first = source_panel(&client, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    let gesture = |id| {
        ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(id),
            space.clone(),
            "selected_issue".to_owned(),
            SelectionJson::new(
                r#"{"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-1"}"#
                    .to_owned(),
            )
            .unwrap(),
            "list".to_owned(),
            first.result_id,
            first.result_id,
            0,
            first.target_generation,
        ))
    };
    client.send(&gesture(3));
    assert_eq!(outcome(&client, 3), DetailOutcome::Opened);
    let opened = snapshot(&client, 3, |state| !state.views.is_empty());
    let handle = &opened.views[0].panel;
    let shown = manifest(&mut client, space, handle, 4);
    let observed = approve(&mut client, space, handle, shown.manifest_hash, 5);
    let failed = |state: &DetailModalState| {
        state
            .views
            .first()
            .is_some_and(|view| view.state == PanelState::Failed)
    };
    let state = observed
        .into_iter()
        .find(failed)
        .unwrap_or_else(|| snapshot(&client, 3, failed));
    assert!(state.views[0].plugin.announcement.is_none());
    assert_eq!(
        transport.0.lock().unwrap().as_slice(),
        &[(
            "list_issues".to_owned(),
            json!({"team":"ENG","limit":20,"orderBy":"updatedAt"})
        )]
    );
    config["mcp"]["approvals"]["linear"]["tools"] =
        json!(["list_issues", "get_issue", "list_comments"]);
    settings.set_text(&config.to_string()).unwrap();
    client.send(&gesture(6));
    assert_eq!(outcome(&client, 6), DetailOutcome::Opened);
    let state = snapshot(&client, 6, |state| {
        state.views.first().is_some_and(|view| {
            assert_ne!(view.state, PanelState::Failed, "{:?}", view.error);
            view.plugin.announcement.is_some()
        })
    });
    let view = &state.views[0];
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(7),
        space: space.clone(),
        panel: view.panel.clone(),
        result_id: view.plugin.announcement.as_ref().unwrap().result_id,
    }));
    let body = receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(result) if result.request == RequestId(7) => Some(result.result),
        DaemonMessage::Error(error) if error.request == Some(RequestId(7)) => panic!("{error:?}"),
        _ => None,
    });
    let body: Value = serde_json::from_str(body.as_str()).unwrap();
    assert_eq!(body["records"][0]["issue"]["ref"]["scope"], "acme/ENG");
    assert_eq!(
        &transport.0.lock().unwrap()[1..],
        &[
            ("get_issue".to_owned(), json!({"id":"ENG-1"})),
            (
                "list_comments".to_owned(),
                json!({"issueId":"ENG-1","limit":100,"orderBy":"createdAt"})
            ),
        ]
    );
}

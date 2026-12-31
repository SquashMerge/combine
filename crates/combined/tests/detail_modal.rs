#![cfg(feature = "test-support")]

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::cell::Cell;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::*;
use combined::adapters::{
    fs::project_dirs::FsProjectDirs,
    loader::{EngineShape, LoaderLimits, QuickJsLoaderEngine},
    sources::{CliRunner, McpBroker},
};
use combined::core::{
    finish_run, kind_descriptor, KindRegistry, RecordTypeRegistry, ResultOutcome, RunDescriptor,
    RunReport, Scheduler, SourceBroker, SourceParts, PANELS_LOADING,
};
use combined::model::{
    parse_host_settings, KindId, ManifestApproval, Origin, Scope, SpaceId, ValueApproval,
};
use combined::ports::{
    ApprovedMcp, CliCommand, CommandDone, HostTrust, LoaderEngine, LoaderEngineError, LoaderOutput,
    LoaderRequest, LoaderRun, McpExecution, McpFailure, McpResult, McpRunner, RunFence,
    RunningCommand, ScheduledLoaderRequest, ScheduledLoaderRun, ScheduledViewOutcome, SourceRunner,
};
use combined::testing::{
    write_executable, FakeSourceRunner, FakeWallClock, FixedHostTrust, FixedSettings,
    HeldLoaderEngine, NoMcpRunner, PanelServer, PanelServerConfig, ShortTempDir, WireClient,
    ANSWER_WAIT,
};
use combined::wiring::clock::MonotonicClock;
use serde_json::{json, Value};
use tokio::sync::oneshot;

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

#[track_caller]
fn refused(client: &WireClient, id: u64, code: ErrorCode) {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => {
            assert_eq!(error.code, code, "{error:?}");
            Some(())
        }
        DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
            panic!("unauthorized private state: {state:?}")
        }
        _ => None,
    });
}

/// `refused`, while the owner legitimately holds an open modal `open`: that modal's own states
/// may arrive in any order around the refusal; any other activation's views are still a leak.
#[track_caller]
fn refused_beside_open(client: &WireClient, id: u64, code: ErrorCode, open: u64) {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => {
            assert_eq!(error.code, code, "{error:?}");
            Some(())
        }
        DaemonMessage::DetailModalState(state)
            if !state.views.is_empty() && state.activation != RequestId(open) =>
        {
            panic!("unauthorized private state: {state:?}")
        }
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
    install_variant(trust, Scope::Host, provider, |_| {});
}

fn install_variant(
    trust: &FixedHostTrust,
    scope: Scope,
    provider: &str,
    edit: impl FnOnce(&mut Value),
) -> String {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../plugins")
        .join(provider);
    let mut files: Vec<_> = std::fs::read_dir(dir)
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
    let (_, text) = files
        .iter_mut()
        .find(|(path, _)| path == "plugin.json")
        .unwrap();
    let original = serde_json::from_str::<Value>(text).unwrap();
    let mut manifest = original.clone();
    edit(&mut manifest);
    if manifest != original {
        *text = manifest.to_string();
    }
    let borrowed: Vec<_> = files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    trust.install(scope, &borrowed)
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

fn cli_broker(scratch: &ShortTempDir, settings: Arc<FixedSettings>) -> Arc<SourceBroker> {
    Arc::new(SourceBroker::new(SourceParts {
        settings,
        runner: Arc::new(CliRunner::new(Some(scratch.path().to_owned()))),
        mcp_runner: Arc::new(NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(1_800_000_000_000)),
    }))
}

fn pull_result(client: &mut WireClient, space: &str, view: &DetailModalView, id: u64) -> Value {
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(id),
        space: space.to_owned(),
        panel: view.panel.clone(),
        result_id: view.plugin.announcement.as_ref().unwrap().result_id,
    }));
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(reply) if reply.request == RequestId(id) => {
            Some(serde_json::from_str(reply.result.as_str()).unwrap())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => panic!("{error:?}"),
        _ => None,
    })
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
    /// The layout tab the window shows, as its rows name it.
    tab: Option<&'static str>,
    /// The panels it shows, as its rows name them.
    shown: Option<&'static [&'static str]>,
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
        Self::with_install(trust, source, panel_params, settings, value, pr)
    }

    fn with_install(
        trust: Arc<FixedHostTrust>,
        source: &str,
        panel_params: Value,
        settings: Value,
        value: Value,
        pr: bool,
    ) -> Self {
        Self::with_rows(trust, source, panel_params, settings, &[value], pr, None)
    }

    fn with_rows(
        trust: Arc<FixedHostTrust>,
        source: &str,
        panel_params: Value,
        settings: Value,
        values: &[Value],
        pr: bool,
        placed_source: Option<&str>,
    ) -> Self {
        Self::with_tabs(
            trust,
            source,
            panel_params,
            settings,
            values,
            pr,
            placed_source,
            None,
        )
    }

    /// `later` is a panel and its plugin, placed alone in a second layout tab.
    #[allow(clippy::too_many_arguments)]
    fn with_tabs(
        trust: Arc<FixedHostTrust>,
        source: &str,
        panel_params: Value,
        settings: Value,
        values: &[Value],
        pr: bool,
        placed_source: Option<&str>,
        later: Option<(&str, &str)>,
    ) -> Self {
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
        let (panels, active): (&[&str], &str) = if let Some(plugin) = placed_source {
            server.store.write_outside(
                &server.space,
                "panels/source/panel.json",
                json!({"version":1,"plugin":plugin,"params":{}})
                    .to_string()
                    .into_bytes(),
            );
            (&["list", "source"], "source")
        } else {
            (&["list"], "list")
        };
        let root = json!({"type":"tile","id":"main","panels":panels,"active":active});
        let layout_file = if let Some((panel, plugin)) = later {
            server.store.write_outside(
                &server.space,
                &format!("panels/{panel}/panel.json"),
                json!({"version":1,"plugin":plugin})
                    .to_string()
                    .into_bytes(),
            );
            json!({"version":2,"tabs":[
                {"id":"main","root":root},
                {"id":"lt-1","root":{"type":"tile","id":"t-1","panels":[panel],"active":panel}},
            ]})
        } else {
            json!({"version":1,"root":root})
        };
        server.store.write_outside(
            &server.space,
            "layout.json",
            layout_file.to_string().into_bytes(),
        );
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
        let (record_type, key) = if pr {
            ("combine/pull_request@1", "selected_pr")
        } else {
            ("combine/issue@1", "selected_issue")
        };
        let records: Vec<_> = values
            .iter()
            .map(|value| {
                let id = value["id"].as_str().unwrap();
                if pr {
                    let scope = value["scope"].as_str().unwrap();
                    json!({"ref":value,"title":"A change","state":"Open",
                        "author":"dev","url":format!("https://github.com/{scope}/pull/{id}"),
                        "head":"feature","base":"main","updated_at":"2026-12-01T00:00:00Z"})
                } else {
                    json!({"ref":value,"title":"A bug","state":"Open","native_state":"open",
                        "url":format!("https://example.test/item/{id}"),"labels":[],"assignees":[]})
                }
            })
            .collect();
        let cursor = matches!(source, "append-fixture@1/list" | "future@1/list").then_some("more");
        held_result(
            &engine,
            0,
            json!({"type":record_type,"page":{"next_cursor":cursor,"truncated":false},"records":records}),
        );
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
            value: values[0].clone(),
            key,
            tab: None,
            shown: None,
        }
    }

    fn row(&mut self, id: u64, index: u16) {
        let row = self.row_message(id, index, &self.value);
        self.owner.send(&row);
    }

    fn row_message(&self, id: u64, index: u16, value: &Value) -> ClientMessage {
        let mut row = SelectDetailRow::new(
            RequestId(id),
            self.server.space.0.clone(),
            self.key.to_owned(),
            SelectionJson::new(value.to_string()).unwrap(),
            "list".to_owned(),
            self.first.result_id,
            self.first.result_id,
            index,
            self.first.target_generation,
        );
        row.layout_tab = self.tab.map(str::to_owned);
        row.shown_panels = self.shown.map(owned);
        ClientMessage::SelectDetailRow(row)
    }
}

fn owned(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_owned()).collect()
}

fn assert_inactive_tab(layout: &LayoutSnapshot, follower: &str) {
    assert!(
        matches!(&layout.tabs[0].root, LayoutNode::Tile { panels, active, .. }
        if active.as_deref() == Some("list") && panels.iter().any(|panel| panel == follower))
    );
}

fn github_ref(id: u32) -> Value {
    json!({"backend":"github","site":"github.com","scope":"acme/other","id":id.to_string()})
}

struct RelatedSource {
    panel: String,
    activation: Option<RequestId>,
    offer: ResultAnnouncement,
}

impl RelatedSource {
    fn locator(
        &self,
        space: &str,
        request: u64,
        list: RelatedDetailList,
        index: u8,
    ) -> SelectRelatedDetail {
        SelectRelatedDetail::new(
            RequestId(request),
            space.to_owned(),
            self.panel.clone(),
            self.offer.result_id,
            self.offer.target_generation,
            RelatedDetailLocator {
                list,
                index,
                source_activation: self.activation,
            },
        )
    }

    fn redraw(&mut self, draw: &mut Draw, request: u64, result: Value) {
        let slot = draw.engine.runs();
        draw.owner
            .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(request),
                space: draw.server.space.0.clone(),
                panel: self.panel.clone(),
                result_id: Some(self.offer.result_id),
                revision: None,
                target_generation: self.offer.target_generation,
                provenance: PanelRefreshProvenance::Gesture,
            }));
        receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(request) => {
                assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
                Some(())
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        assert!(draw.engine.wait_for_runs(slot + 1));
        held_result(&draw.engine, slot, result);
        let previous = self.offer.result_id;
        self.offer = if let Some(activation) = self.activation {
            snapshot(&draw.owner, activation.0, |state| {
                state
                    .views
                    .first()
                    .and_then(|view| view.plugin.announcement.as_ref())
                    .is_some_and(|offer| offer.result_id != previous)
            })
            .views[0]
                .plugin
                .announcement
                .clone()
                .unwrap()
        } else {
            placed_offer(&draw.owner, &self.panel, Some(previous))
        };
    }
}

fn link(kind: &str, target: Value) -> Value {
    json!({"rel":"relates","label":"Related item","type":kind,"ref":target})
}

fn linked_record(selected: &Value, pr: bool, detail: Value, record: Value) -> Value {
    let scope = selected["scope"].as_str().unwrap();
    let id = selected["id"].as_str().unwrap();
    let (record_type, fields) = if pr {
        (
            "combine/pull_request_detail@1",
            json!({"pull_request": {
                "ref":selected,"title":"A change","state":"Open","author":"dev",
                "url":format!("https://github.com/{scope}/pull/{id}"),"head":"feature","base":"main",
                "updated_at":"2026-12-01T00:00:00Z","links":record
            }}),
        )
    } else {
        (
            "combine/issue_detail@1",
            json!({"issue": {
                "ref":selected,"title":"An issue","state":"Open","native_state":"open",
                "url":format!("https://github.com/{scope}/issues/{id}"),"labels":[],"assignees":[],
                "updated_at":"2026-12-01T00:00:00Z","links":record
            }}),
        )
    };
    let mut fields = fields;
    fields["body_markdown"] = json!("Detail");
    fields["comments"] = json!([]);
    fields["links"] = detail;
    json!({"type":record_type,"records":[fields]})
}

fn publish_private_source(draw: &mut Draw, result: Value) -> RelatedSource {
    let space = draw.server.space.0.clone();
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let view = &opened.views[0];
    let shown = manifest(&mut draw.owner, &space, &view.panel, 4);
    let slot = draw.engine.runs();
    approve(&mut draw.owner, &space, &view.panel, shown.manifest_hash, 5);
    assert!(draw.engine.wait_for_runs(slot + 1));
    held_result(&draw.engine, slot, result);
    let published = snapshot(&draw.owner, 3, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    RelatedSource {
        panel: view.panel.clone(),
        activation: Some(opened.activation),
        offer: published.views[0].plugin.announcement.clone().unwrap(),
    }
}

fn place_detail(
    draw: &mut Draw,
    panel: &str,
    plugin: &str,
    params: Value,
    active: &str,
    request: u64,
) {
    let space = draw.server.space.0.clone();
    draw.server.store.write_outside(
        &draw.server.space,
        &format!("panels/{panel}/panel.json"),
        json!({"version":1,"plugin":plugin,"params":params})
            .to_string()
            .into_bytes(),
    );
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels)
            if panels.panels.iter().any(|item| {
                item.id == panel
                    && item
                        .plugin
                        .as_ref()
                        .is_some_and(|plugin| plugin.manifest_hash.is_some())
            }) =>
        {
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(request),
        space,
        base_layout_revision: draw.layout.layout_revision,
        ops: vec![
            LayoutOp::AddPanel {
                panel: panel.to_owned(),
                tile: Some("main".to_owned()),
            },
            LayoutOp::SetActive {
                tile: "main".to_owned(),
                panel: active.to_owned(),
            },
        ],
    }));
    draw.layout = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Layout(reply) if reply.request == Some(RequestId(request)) => {
            Some(reply.layout)
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
            panic!("{error:?}")
        }
        _ => None,
    });
}

fn ordinary_gesture(draw: &mut Draw, request: u64, value: &Value) {
    draw.owner.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(request),
        space: draw.server.space.0.clone(),
        key: draw.key.to_owned(),
        value: SelectionJson::new(value.to_string()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::SelectionSet(reply) if reply.request == RequestId(request) => {
            assert!(
                matches!(reply.outcome, SelectionSetOutcome::Applied { .. }),
                "{reply:?}"
            );
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
            panic!("{error:?}")
        }
        _ => None,
    });
}

fn placed_offer(client: &WireClient, panel: &str, previous: Option<u64>) -> ResultAnnouncement {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) => {
            let panel = panels.panels.into_iter().find(|item| item.id == panel)?;
            assert_ne!(panel.state, PanelState::Failed, "{:?}", panel.error);
            panel
                .plugin?
                .announcement
                .filter(|offer| Some(offer.result_id) != previous)
        }
        _ => None,
    })
}

fn github_detail_plugin(pr: bool) -> &'static str {
    if pr {
        "github@2/pr-detail"
    } else {
        "github@2/issue-detail"
    }
}

fn publish_placed_source(draw: &mut Draw, result: Value, pr: bool) -> RelatedSource {
    let plugin = github_detail_plugin(pr);
    place_detail(draw, "source", plugin, json!({}), "source", 3);
    publish_existing_placed_source(draw, result)
}

fn publish_existing_placed_source(draw: &mut Draw, result: Value) -> RelatedSource {
    let space = draw.server.space.0.clone();
    let shown = manifest(&mut draw.owner, &space, "source", 4);
    approve(&mut draw.owner, &space, "source", shown.manifest_hash, 5);
    let slot = draw.engine.runs();
    ordinary_gesture(draw, 6, &draw.value.clone());
    assert!(draw.engine.wait_for_runs(slot + 1));
    held_result(&draw.engine, slot, result);
    RelatedSource {
        panel: "source".to_owned(),
        activation: None,
        offer: placed_offer(&draw.owner, "source", None),
    }
}

fn related_draw(panel_type: &str, pr: bool, placed: bool) -> Draw {
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    // Seed the placed source before watching. A live placement's write echo can make
    // the layout temporarily non-authoritative while the test is exercising draw replacement.
    Draw::with_rows(
        trust,
        panel_type,
        json!({}),
        json!({}),
        &[github_ref(7)],
        pr,
        placed.then(|| github_detail_plugin(pr)),
    )
}

#[track_caller]
fn related_receipt(
    client: &WireClient,
    request: u64,
    key: &str,
    expected: &Value,
) -> DetailOutcome {
    receive(client, ANSWER_WAIT, |message| match message {
        DaemonMessage::DetailRowSelected(reply) if reply.request == RequestId(request) => {
            assert_eq!(reply.key, key);
            match reply.outcome {
                DetailRowSelectedOutcome::Applied {
                    value,
                    detail_outcome,
                } => {
                    assert_eq!(
                        &serde_json::from_str::<Value>(value.as_str()).unwrap(),
                        expected
                    );
                    Some(detail_outcome)
                }
                other => panic!("expected an ordinary applied gesture: {other:?}"),
            }
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
            panic!("{error:?}")
        }
        _ => None,
    })
}

#[test]
fn related_ref_current_entry() {
    for (pr, kind, panel_type) in [
        (false, "issue", "github@2/issues"),
        (true, "pull_request", "github@2/pull-requests"),
    ] {
        for private in [false, true] {
            for (list, expected) in [
                (RelatedDetailList::Detail, 82),
                (RelatedDetailList::Record, 92),
            ] {
                let mut draw = related_draw(panel_type, pr, !private);
                let mut noncanonical = github_ref(7);
                noncanonical["id"] = json!("07");
                let mut mixed_case = github_ref(7);
                mixed_case["scope"] = json!("Acme/Other");
                let mut unsupported = github_ref(7);
                unsupported["backend"] = json!("other");
                let entries = |first| {
                    json!([
                        link(kind, github_ref(first)),
                        link(kind, github_ref(first + 1)),
                        json!({"rel":"relates","label":"URL only","url":"https://example.test/item"}),
                        link("check", github_ref(7)),
                        link(kind, noncanonical.clone()),
                        link(kind, unsupported.clone()),
                        link(kind, mixed_case.clone()),
                    ])
                };
                let result = linked_record(&draw.value, pr, entries(81), entries(91));
                let mut source = if private {
                    publish_private_source(&mut draw, result.clone())
                } else {
                    publish_existing_placed_source(&mut draw, result.clone())
                };
                let space = draw.server.space.0.clone();
                let (mut foreign, _) = WireClient::open(&draw.server.socket);
                foreign.send(&ClientMessage::SelectRelatedDetail(
                    source.locator(&space, 20, list, 1),
                ));
                refused(&foreign, 20, ErrorCode::InvalidRequest);
                watch(&mut foreign, &space, 1);
                foreign.send(&ClientMessage::SelectRelatedDetail(
                    source.locator(&space, 21, list, 1),
                ));
                refused(&foreign, 21, ErrorCode::InvalidRequest);

                for (request, index) in (20..).zip(2..=7) {
                    let bad = source.locator(&space, request, list, index);
                    draw.owner.send(&ClientMessage::SelectRelatedDetail(bad));
                    refused(&draw.owner, request, ErrorCode::InvalidRequest);
                }
                for request in 26..30 {
                    let mut bad = source.locator(&space, request, list, 1);
                    match request {
                        26 => bad.target_generation = None,
                        27 => bad.target_generation = Some(u64::MAX),
                        28 => bad.related.source_activation = Some(RequestId(u64::MAX)),
                        _ => bad.first_result_id = u64::MAX,
                    }
                    draw.owner.send(&ClientMessage::SelectRelatedDetail(bad));
                    refused(&draw.owner, request, ErrorCode::InvalidRequest);
                }
                if private {
                    let mut missing = source.locator(&space, 30, list, 1);
                    missing.related.source_activation = None;
                    draw.owner
                        .send(&ClientMessage::SelectRelatedDetail(missing));
                    refused(&draw.owner, 30, ErrorCode::InvalidRequest);
                    assert!(manifest(&mut draw.owner, &space, &source.panel, 31).approved);
                }

                // The bytes have not changed, but the old result/target is no longer this offer.
                let stale = source.locator(&space, 41, list, 1);
                source.redraw(&mut draw, 40, result);
                draw.owner.send(&ClientMessage::SelectRelatedDetail(stale));
                refused(&draw.owner, 41, ErrorCode::InvalidRequest);
                let original = draw.value.clone();
                assert_related_value_held(&mut draw, 42, &original);

                let request = source.locator(&space, 43, list, 1);
                draw.owner
                    .send(&ClientMessage::SelectRelatedDetail(request));
                assert_eq!(
                    related_receipt(&draw.owner, 43, draw.key, &github_ref(expected)),
                    if private {
                        DetailOutcome::Opened
                    } else {
                        DetailOutcome::Pinned
                    },
                    "pr={pr} private={private} list={list:?}",
                );
                if private {
                    let opened = snapshot(&draw.owner, 43, |state| !state.views.is_empty());
                    let references: Vec<_> = opened
                        .views
                        .iter()
                        .map(|view| view.plugin.reference.as_str())
                        .collect();
                    assert_eq!(
                        references,
                        if pr {
                            &["github@2/pr-detail", "github@2/checks", "github@2/diff"][..]
                        } else {
                            &["github@2/issue-detail"][..]
                        }
                    );
                }
            }
        }
    }

    let mut draw = related_draw("github@2/issues", false, true);
    let body = linked_record(
        &draw.value,
        false,
        json!([link("issue", github_ref(9))]),
        json!([]),
    );
    let mut source = publish_existing_placed_source(&mut draw, body);
    let space = draw.server.space.0.clone();
    draw.owner
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(source.locator(
            &space,
            7,
            RelatedDetailList::Detail,
            0,
        )));
    refused(&draw.owner, 7, ErrorCode::InvalidRequest);
    watch(&mut draw.owner, &space, 8);
    source.offer = placed_offer(&draw.owner, &source.panel, None);
    let original = draw.value.clone();
    assert_related_value_held(&mut draw, 9, &original);
    let held = github_ref(8);
    draw.owner.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(10),
        space: space.clone(),
        key: draw.key.to_owned(),
        value: SelectionJson::new(held.to_string()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    let old_id = source.offer.result_id;
    source.offer = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels) => panels
            .panels
            .into_iter()
            .find(|panel| panel.id == source.panel)?
            .plugin?
            .announcement
            .filter(|offer| offer.mark == ResultMark::Stale && offer.result_id == old_id),
        _ => None,
    });
    // Use even the newly announced target generation, not a stamp from before the gesture.
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(source.locator(
            &space,
            11,
            RelatedDetailList::Detail,
            0,
        )));
    refused(&draw.owner, 11, ErrorCode::InvalidRequest);
    assert_related_value_held(&mut draw, 12, &held);
}

#[test]
fn related_ref_ordinary_route() {
    for (pin, installed, starter) in [
        (None, true, true),
        (Some("list"), true, true),
        (Some("jira"), true, true),
        (None, false, false),
        (None, true, false),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        install(&trust, "github");
        if installed {
            install_variant(&trust, Scope::Host, "jira", |manifest| {
                manifest["panels"]["issue-alias"] = manifest["panels"]["issue-detail"].clone();
                if !starter {
                    manifest["panels"]
                        .as_object_mut()
                        .unwrap()
                        .remove("issue-detail");
                }
            });
        }
        let site = if pin.is_some() {
            "override.atlassian.net"
        } else {
            "company.atlassian.net"
        };
        let target = json!({"backend":"jira","site":site,"scope":"OTHER","id":"OTHER-23"});
        let mut draw = Draw::with_install(
            trust,
            "github@2/issues",
            json!({}),
            json!({"jira.site":"company.atlassian.net","jira.project":"FILTER"}),
            github_ref(7),
            false,
        );
        let result = linked_record(
            &draw.value,
            false,
            json!([link("issue", target.clone())]),
            json!([]),
        );
        let source = publish_placed_source(&mut draw, result, false);
        let space = draw.server.space.0.clone();
        if let Some(active) = pin {
            place_detail(
                &mut draw,
                "jira",
                "jira@2/issue-detail",
                json!({"site":site}),
                active,
                10,
            );
            assert!(
                matches!(&draw.layout.tabs[0].root, LayoutNode::Tile { active: actual, .. } if actual.as_deref() == Some(active))
            );
        } else if installed {
            place_detail(
                &mut draw,
                "unrelated",
                "jira@2/issue-alias",
                json!({"site":site}),
                "source",
                10,
            );
        }
        let mut slot = draw.engine.runs();
        let request = source.locator(&space, 20, RelatedDetailList::Detail, 0);
        draw.owner
            .send(&ClientMessage::SelectRelatedDetail(request));
        let outcome = related_receipt(&draw.owner, 20, "selected_issue", &target);
        let panel = match (pin, starter) {
            (_, false) => {
                assert_eq!(outcome, DetailOutcome::Unavailable);
                assert_related_value_held(&mut draw, 24, &target);
                continue;
            }
            (Some(_), _) => {
                assert_eq!(outcome, DetailOutcome::Pinned);
                "jira".to_owned()
            }
            (None, _) => {
                assert_eq!(outcome, DetailOutcome::Opened);
                let opened = snapshot(&draw.owner, 20, |state| !state.views.is_empty());
                assert_eq!(opened.views[0].plugin.reference, "jira@2/issue-detail");
                opened.views[0].panel.clone()
            }
        };
        let shown = manifest(&mut draw.owner, &space, &panel, 21);
        assert!(!shown.approved, "route selection cannot grant approval");
        let param = |name| {
            shown
                .params
                .iter()
                .find(|param| param.name == name)
                .unwrap()
        };
        assert_eq!(param("site").value.as_str(), Some(site));
        assert_eq!(
            param("site").from,
            if pin.is_some() {
                ParamSource::Panel
            } else {
                ParamSource::Setting
            }
        );
        assert_eq!(param("project").value.as_str(), Some("FILTER"));
        approve(&mut draw.owner, &space, &panel, shown.manifest_hash, 22);
        let loader = include_str!("../../../plugins/jira/issue-detail.js");
        let run = loop {
            assert!(draw.engine.wait_for_runs(slot + 1));
            let run = draw.engine.run(slot);
            if run.request.source == loader {
                break run;
            }
            assert_eq!(
                run.request.source,
                include_str!("../../../plugins/github/issue-detail.js")
            );
            held_result(
                &draw.engine,
                slot,
                json!({"type":"combine/issue_detail@1","records":[]}),
            );
            slot += 1;
        };
        let selection = run.request.selection.unwrap();
        assert_eq!(selection.last.as_deref(), Some("selected_issue"));
        assert_eq!(selection.state["selected_issue"], target);
        draw.engine.finish(
            slot,
            Err(combined::ports::LoaderEngineError::Unavailable(
                "fixture loader failure".into(),
            )),
        );
        if let Some(active) = pin {
            receive(&draw.owner, ANSWER_WAIT, |message| match message {
                DaemonMessage::Panels(panels)
                    if panels
                        .panels
                        .iter()
                        .any(|item| item.id == panel && item.state == PanelState::Failed) =>
                {
                    Some(())
                }
                DaemonMessage::Layout(layout) => {
                    assert!(
                        matches!(&layout.layout.tabs[0].root, LayoutNode::Tile { active: actual, .. } if actual.as_deref() == Some(active))
                    );
                    None
                }
                DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
                    panic!("pinned navigation opened a popup: {state:?}")
                }
                _ => None,
            });
        } else {
            snapshot(&draw.owner, 20, |state| {
                state
                    .views
                    .first()
                    .is_some_and(|view| view.state == PanelState::Failed)
            });
        }
        assert_related_value_held(&mut draw, 24, &target);
    }

    for (team, expected) in [
        ("eng", DetailOutcome::Opened),
        ("OPS", DetailOutcome::Unavailable),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        install(&trust, "github");
        install(&trust, "linear");
        let mut draw = Draw::with_install(
            trust,
            "github@2/pull-requests",
            json!({}),
            json!({"linear.workspace":"Acme","linear.team":team}),
            github_ref(7),
            true,
        );
        let target =
            json!({"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-23"});
        let result = linked_record(
            &draw.value,
            true,
            json!([link("issue", target.clone())]),
            json!([]),
        );
        let source = publish_placed_source(&mut draw, result, true);
        // The other key has an agreed setter but no loaded list/result to witness the gesture.
        place_detail(
            &mut draw,
            "issues",
            "github@2/issues",
            json!({}),
            "source",
            10,
        );
        let space = draw.server.space.0.clone();
        let request = source.locator(&space, 20, RelatedDetailList::Detail, 0);
        draw.owner
            .send(&ClientMessage::SelectRelatedDetail(request));
        assert_eq!(
            related_receipt(&draw.owner, 20, "selected_issue", &target),
            expected
        );
        if expected == DetailOutcome::Opened {
            let opened = snapshot(&draw.owner, 20, |state| !state.views.is_empty());
            assert_eq!(opened.views[0].plugin.reference, "linear@1/issue-detail");
        }
    }
}

fn assert_related_value_held(draw: &mut Draw, request: u64, expected: &Value) {
    draw.owner.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(request),
        space: draw.server.space.0.clone(),
        key: draw.key.to_owned(),
        value: SelectionJson::new(draw.value.to_string()).unwrap(),
        reason: SelectionReason::Restore,
        expected: None,
        chosen_in: None,
    }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::SelectionSet(reply) if reply.request == RequestId(request) => {
            match reply.outcome {
                SelectionSetOutcome::Ignored { value } => {
                    assert_eq!(
                        &serde_json::from_str::<Value>(value.as_str()).unwrap(),
                        expected
                    );
                    Some(())
                }
                other => panic!("expected the existing selection to win over restore: {other:?}"),
            }
        }
        _ => None,
    });
}

#[test]
fn related_ref_replacement_anchor() {
    for lose_agreement in [false, true] {
        assert_related_anchor_after_source_loss(lose_agreement);
    }
}

fn assert_related_anchor_after_source_loss(lose_agreement: bool) {
    let mut draw = Draw::open(
        "github",
        "github@2/issues",
        json!({}),
        json!({}),
        github_ref(7),
        false,
    );
    let target = github_ref(23);
    let linked = linked_record(
        &draw.value,
        false,
        json!([link("issue", target.clone())]),
        json!([]),
    );
    let source = publish_private_source(&mut draw, linked);
    let space = draw.server.space.0.clone();
    let slot = draw.engine.runs();
    let request = source.locator(&space, 20, RelatedDetailList::Detail, 0);
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(request.clone()));
    assert_eq!(
        related_receipt(&draw.owner, 20, "selected_issue", &target),
        DetailOutcome::Opened
    );
    let replacement = snapshot(&draw.owner, 20, |state| !state.views.is_empty());
    let panel = &replacement.views[0].panel;
    assert_ne!(&source.panel, panel);
    assert!(draw.engine.wait_for_runs(slot + 1));
    assert_eq!(
        draw.engine.run(slot).request.selection.unwrap().state["selected_issue"],
        target
    );

    // The source handle is gone before the replacement publishes. It cannot navigate again.
    let mut retired_source = request;
    retired_source.request = RequestId(21);
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(retired_source));
    // The replacement (activation 20) is the owner's own open modal; its loading state can
    // arrive before or after this refusal.
    refused_beside_open(&draw.owner, 21, ErrorCode::InvalidRequest, 20);
    let record = linked_record(&target, false, json!([]), json!([]));
    held_result(&draw.engine, slot, record.clone());
    let published = snapshot(&draw.owner, 20, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    let pulled = pull_result(&mut draw.owner, &space, &published.views[0], 22);
    assert_eq!(pulled["records"], record["records"]);

    if lose_agreement {
        let kind = json!({
            "version": 1, "title": "Other setter", "record": "combine/issue@1", "view": {},
            "selection": { "sets": "selected_issue", "value": "/title", "schema":
                combined::core::RecordTypeRegistry::shipped().unwrap().schema(combined::core::RecordType::Issue).json()["properties"]["ref"] }
        });
        draw.trust.install(Scope::Host, &[
            ("plugin.json", r#"{"version":1,"name":"other-setter","release":"1.0.0","kinds":["issue"],"panels":{"issues":{"title":"Other setter","kind":"other-setter@1/issue","loader":"l.js"}}}"#),
            ("kinds/issue.json", &kind.to_string()),
            ("l.js", "export default () => [];"),
        ]);
        draw.server.store.write_outside(
            &draw.server.space,
            "panels/other/panel.json",
            json!({"version":1,"plugin":"other-setter@1/issues"})
                .to_string()
                .into_bytes(),
        );
        snapshot(&draw.owner, 20, |state| state.views.is_empty());
        assert_related_value_held(&mut draw, 23, &target);
    } else {
        ordinary_gesture(&mut draw, 23, &github_ref(24));
        snapshot(&draw.owner, 20, |state| state.views.is_empty());
    }
    draw.owner
        .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request: RequestId(24),
            space,
            panel: panel.clone(),
        }));
    refused(&draw.owner, 24, ErrorCode::UnknownPanel);
}

fn assert_pinned_follower(
    draw: &mut Draw,
    panel: &str,
    loader: &str,
    record_type: &str,
    next: &Value,
    request: u64,
) {
    assert_ne!(&draw.value, next);
    let space = draw.server.space.0.clone();
    let row = draw.row_message(request + 2, 1, next);
    let first_run = draw.engine.runs();
    let shown = manifest(&mut draw.owner, &space, panel, request);
    assert!(!shown.approved);
    let notices = approve(
        &mut draw.owner,
        &space,
        panel,
        shown.manifest_hash,
        request + 1,
    );
    assert!(notices.iter().all(|notice| notice.views.is_empty()));

    let finish_run = |slot, reference: &Value| {
        assert!(draw.engine.wait_for_runs(slot + 1), "{panel} did not run");
        let run = draw.engine.run(slot);
        assert_eq!(run.request.source, loader);
        let selection = run.request.selection.unwrap();
        assert_eq!(selection.last.as_deref(), Some(draw.key));
        assert_eq!(&selection.state[draw.key], reference);
        held_result(&draw.engine, slot, json!({"type":record_type,"records":[]}));
    };
    let public_result = |client: &WireClient, previous| {
        receive(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) => {
                let follower = panels.panels.iter().find(|item| item.id == panel)?;
                assert_ne!(follower.state, PanelState::Failed, "{:?}", follower.error);
                let result = follower.plugin.as_ref()?.announcement.as_ref()?;
                (result.mark == ResultMark::Current && Some(result.result_id) != previous)
                    .then_some(result.result_id)
            }
            DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
                panic!("a placed follower must not open a modal: {state:?}")
            }
            _ => None,
        })
    };
    finish_run(first_run, &draw.value);
    let first_result = public_result(&draw.owner, None);

    draw.owner.send(&row);
    let selected = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::DetailRowSelected(reply) if reply.request == RequestId(request + 2) => {
            Some(reply)
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(request + 2)) => {
            panic!("{error:?}")
        }
        DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
            panic!("a placed follower must not open a modal: {state:?}")
        }
        _ => None,
    });
    assert_eq!(selected.space, space);
    assert_eq!(selected.key, draw.key);
    let DetailRowSelectedOutcome::Applied {
        value,
        detail_outcome,
    } = selected.outcome
    else {
        panic!("a different winning Ref must update the ordinary selection: {selected:?}");
    };
    assert_eq!(
        serde_json::from_str::<Value>(value.as_str()).unwrap(),
        *next
    );
    assert_eq!(detail_outcome, DetailOutcome::Pinned);

    finish_run(first_run + 1, next);
    public_result(&draw.owner, Some(first_result));
    let deadline = Instant::now() + Duration::from_millis(250);
    while let Some(message) = draw
        .owner
        .recv_within(deadline.saturating_duration_since(Instant::now()))
    {
        if let DaemonMessage::DetailModalState(state) = message {
            assert!(
                state.views.is_empty(),
                "unexpected private activation: {state:?}"
            );
        }
        if Instant::now() >= deadline {
            break;
        }
    }
}

#[test]
fn github_pr_open_is_private_and_an_inactive_checks_pin_retires_it() {
    private_diff_page_lifetime(false);
}

#[test]
fn changing_watched_space_supersedes_an_owed_private_page() {
    private_diff_page_lifetime(true);
}

fn private_diff_page_lifetime(switch_space: bool) {
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    let selected = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    let mut next = selected.clone();
    next["id"] = json!("8");
    let mut draw = Draw::with_rows(
        trust,
        "github@2/pull-requests",
        json!({}),
        json!({}),
        &[selected, next.clone()],
        true,
        None,
    );
    let space = draw.server.space.0.clone();
    draw.row(3, 2);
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
    let kind_hash = opened.views[2].plugin.kind.as_ref().unwrap().hash.clone();
    let (mut stranger, _) = WireClient::open(&draw.server.socket);
    watch(&mut stranger, &space, 1);
    let approved = manifest(&mut draw.owner, &space, handle, 5);
    assert!(!approved.approved);
    assert!(approved
        .also
        .iter()
        .all(|id| !id.starts_with(DETAIL_HANDLE_PREFIX)));
    assert_eq!(draw.engine.runs(), 1, "no implicit approval for any detail");
    let calls = |id, result, generation| {
        [
            ClientMessage::GetPanelResult(GetPanelResult {
                request: RequestId(id),
                space: space.clone(),
                panel: handle.clone(),
                result_id: result,
            }),
            ClientMessage::GetKind(GetKind {
                request: RequestId(id + 1),
                hash: kind_hash.clone(),
            }),
            ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request: RequestId(id + 2),
                space: space.clone(),
                panel: handle.clone(),
            }),
            ClientMessage::ApprovePanel(ApprovePanel {
                request: RequestId(id + 3),
                space: space.clone(),
                panel: handle.clone(),
                manifest_hash: approved.manifest_hash.clone(),
            }),
            ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(id + 4),
                space: space.clone(),
                panel: handle.clone(),
                result_id: Some(result),
                revision: None,
                target_generation: generation,
                provenance: PanelRefreshProvenance::Gesture,
            }),
            ClientMessage::RequestPage(RequestPage {
                request: RequestId(id + 5),
                space: space.clone(),
                panel: handle.clone(),
                cursor: "second".to_owned(),
            }),
        ]
    };
    draw.owner.send(&calls(20, 0, None)[1]);
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Kind(kind) if kind.request == RequestId(21) => {
            assert_eq!(kind.hash, kind_hash);
            Some(())
        }
        _ => None,
    });
    approve(
        &mut draw.owner,
        &space,
        handle,
        approved.manifest_hash.clone(),
        9,
    );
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
    let mut partial = diff("a.txt", Some("old"));
    partial["errors"] = json!([{"source":"github-pr-diff","code":"source_failed","message":"Some changes are not available"}]);
    held_result(&draw.engine, 1, partial);
    let first = snapshot(&draw.owner, 4, |state| {
        state
            .views
            .get(2)
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    let first = first.views[2].plugin.announcement.as_ref().unwrap();
    let result = first.result_id;
    let generation = first.target_generation;
    assert_eq!((first.records, first.errors), (1, 1));
    for (i, call) in calls(30, result, generation).iter().enumerate() {
        stranger.send(call);
        refused(
            &stranger,
            30 + i as u64,
            if i == 1 {
                ErrorCode::InvalidRequest
            } else {
                ErrorCode::UnknownPanel
            },
        );
    }
    draw.owner.send(&calls(40, 0, generation)[0]);
    refused(&draw.owner, 40, ErrorCode::ResultGone);
    draw.owner.send(&calls(40, result, None)[4]);
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(44) => {
            assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Ignored);
            Some(())
        }
        _ => None,
    });
    draw.owner
        .send(&ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(10),
            space: space.clone(),
            panel: handle.clone(),
            result_id: result,
        }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(result) if result.request == RequestId(10) => {
            let body: Value = serde_json::from_str(result.result.as_str()).unwrap();
            assert_eq!(body["records"][0]["path"], "a.txt");
            assert_eq!(body["errors"][0]["code"], "source_failed");
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(10)) => panic!("{error:?}"),
        _ => None,
    });
    draw.owner.send(&calls(60, result, generation)[4]);
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(64) => {
            assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(64)) => panic!("{error:?}"),
        _ => None,
    });
    assert!(draw.engine.wait_for_runs(3));
    held_result(&draw.engine, 2, diff("refreshed.txt", Some("second")));
    let refreshed = snapshot(&draw.owner, 4, |state| {
        state.views[2]
            .plugin
            .announcement
            .as_ref()
            .is_some_and(|a| a.result_id != result)
    });
    let refreshed = refreshed.views[2].plugin.announcement.as_ref().unwrap();
    draw.owner.send(&calls(65, result, generation)[0]);
    refused(&draw.owner, 65, ErrorCode::ResultGone);
    draw.owner
        .send(&calls(65, refreshed.result_id, generation)[4]);
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(69) => {
            assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Ignored);
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(68),
        space: space.clone(),
        panel: handle.clone(),
        cursor: "old".to_owned(),
    }));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(68) => {
            assert!(matches!(
                reply.outcome,
                PageRequestedOutcome::Refused {
                    code: PageRefusalCode::NotOffered,
                    ..
                }
            ));
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&calls(70, result, generation)[5]);
    assert!(draw.engine.wait_for_runs(4));
    held_result(&draw.engine, 3, diff("second.txt", Some("third")));
    let page = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(75) => {
            match reply.outcome {
                PageRequestedOutcome::Published { result_id } => Some(result_id),
                outcome => panic!("{outcome:?}"),
            }
        }
        _ => None,
    });
    draw.owner.send(&calls(80, page, generation)[0]);
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelResult(reply) if reply.request == RequestId(80) => {
            assert!(reply.result.as_str().contains("second.txt"));
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(80)) => panic!("{error:?}"),
        _ => None,
    });
    draw.owner.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(81),
        space: space.clone(),
        panel: handle.clone(),
        cursor: "third".to_owned(),
    }));
    barrier(&mut draw.owner, 12);
    assert!(draw.engine.wait_for_runs(5));

    if switch_space {
        let other = draw.server.dir.path().join("other-space");
        std::fs::create_dir_all(other.join(".git")).unwrap();
        draw.server.spawn_terminal_in(&other);
        draw.server.wait_listed(&other);
        draw.owner.send(&ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(82),
            space: other.to_str().unwrap().to_owned(),
        }));
        let (mut layout, mut superseded) = (false, false);
        receive(&draw.owner, PROGRESS, |message| {
            match message {
                DaemonMessage::Layout(reply) if reply.request == Some(RequestId(82)) => {
                    layout = true
                }
                DaemonMessage::PageRequested(reply) if reply.request == RequestId(81) => {
                    assert_eq!(reply.outcome, PageRequestedOutcome::Superseded);
                    superseded = true;
                }
                DaemonMessage::DetailModalState(state) => {
                    panic!("old scope sent a private notice: {state:?}")
                }
                _ => {}
            }
            (layout && superseded).then_some(())
        });
        held_result(&draw.engine, 4, diff("late.txt", None));
        for (i, call) in calls(90, refreshed.result_id, refreshed.target_generation)
            .iter()
            .enumerate()
        {
            draw.owner.send(call);
            refused(&draw.owner, 90 + i as u64, ErrorCode::InvalidRequest);
        }
        barrier(&mut stranger, 96);
        return;
    }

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
    let (mut placed, mut superseded) = (false, false);
    receive(&draw.owner, PROGRESS, |message| {
        match message {
            DaemonMessage::Layout(reply) if reply.request == Some(RequestId(6)) => {
                assert_inactive_tab(&reply.layout, "checks");
                placed = true;
            }
            DaemonMessage::PageRequested(page) if page.request == RequestId(81) => {
                assert_eq!(page.outcome, PageRequestedOutcome::Superseded);
                superseded = true;
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(6)) => {
                panic!("{error:?}")
            }
            _ => {}
        }
        (placed && superseded).then_some(())
    });
    held_result(&draw.engine, 4, diff("b.txt", None));
    barrier(&mut draw.owner, 13);
    assert_pinned_follower(
        &mut draw,
        "checks",
        include_str!("../../../plugins/github/checks.js"),
        "combine/check@1",
        &next,
        14,
    );
    for (i, call) in calls(50, result, generation).iter().enumerate() {
        draw.owner.send(call);
        refused(
            &draw.owner,
            50 + i as u64,
            if i == 1 {
                ErrorCode::InvalidRequest
            } else {
                ErrorCode::UnknownPanel
            },
        );
    }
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
fn github_placed_pr_followers_track_list_selection() {
    github_placed_selection(
        "pull-requests",
        "github-prs-repo",
        "selected_pr",
        &[
            ("pr-detail", "github-pr-detail", "json"),
            ("checks", "github-pr-checks", "json"),
            ("diff", "github-pr-diff", "text"),
        ],
        r#"#!/bin/sh
pr() {
    printf '{"number":%s,"url":"https://github.com/acme/other/pull/%s","title":"%s","state":"OPEN","isDraft":false,"author":{"login":"dev"},"updatedAt":"2026-12-01T00:00:00Z","headRefName":"feature","baseRefName":"main","reviewDecision":"APPROVED","statusCheckRollup":[],"assignees":[],"additions":1,"deletions":0,"body":"%s","comments":[]}' "$1" "$1" "$2" "$3"
}
case "$*" in
  'list acme/other 20')
    printf '[%s,%s]\n' "$(pr 7 'First PR' '')" "$(pr 8 'Second PR' '')"
    ;;
  'pr-detail 7 github.com/acme/other') pr 7 'First PR' 'PR body seven' ;;
  'pr-detail 8 github.com/acme/other') pr 8 'Second PR' 'PR body eight' ;;
  'checks 7 github.com/acme/other'|'checks 8 github.com/acme/other')
    printf '[{"name":"build-pr-%s","state":"SUCCESS","bucket":"pass","link":"","startedAt":"0001-01-01T00:00:00Z","completedAt":"0001-01-01T00:00:00Z"}]\n' "$2"
    ;;
  'diff 7 github.com/acme/other'|'diff 8 github.com/acme/other')
    file="pr-$2.txt"
    cat <<PATCH
diff --git a/$file b/$file
new file mode 100644
index 0000000..abcd123
--- /dev/null
+++ b/$file
@@ -0,0 +1 @@
+patch for PR $2
PATCH
    ;;
  *) printf 'unexpected fake gh arguments: %s\n' "$*" >&2; exit 92 ;;
esac
"#,
        |panel, number, reference, record| match panel {
            "pr-detail" => {
                assert_eq!(record["pull_request"]["ref"], *reference);
                let body = if number == 7 {
                    "PR body seven"
                } else {
                    "PR body eight"
                };
                assert_eq!(record["body_markdown"], body);
            }
            "checks" => {
                assert_eq!(record["subject"]["ref"], *reference);
                assert_eq!(record["name"], format!("build-pr-{number}"));
            }
            "diff" => {
                assert_eq!(record["path"], format!("pr-{number}.txt"));
                let patch = record["patch"].as_str().unwrap();
                let added = format!("+patch for PR {number}");
                assert!(patch.lines().any(|line| line == added), "{patch}");
                if number == 8 {
                    assert!(!patch.contains("patch for PR 7"));
                    assert!(!patch.contains("pr-7.txt"));
                }
            }
            _ => unreachable!(),
        },
    );
}

#[test]
fn github_placed_issue_follower_tracks_list_selection() {
    github_placed_selection(
        "issues",
        "github-issues-repo",
        "selected_issue",
        &[("issue-detail", "github-issue-detail", "json")],
        r#"#!/bin/sh
issue() {
    printf '{"number":%s,"url":"https://github.com/acme/other/issues/%s","title":"%s","state":"OPEN","labels":[],"assignees":[],"updatedAt":"2026-12-01T00:00:00Z","body":"%s","comments":[]}' "$1" "$1" "$2" "$3"
}
case "$*" in
  'list acme/other 20')
    printf '[%s,%s]\n' "$(issue 7 'First issue' '')" "$(issue 8 'Second issue' '')"
    ;;
  'issue-detail 7 github.com/acme/other') issue 7 'First issue' 'Issue body seven' ;;
  'issue-detail 8 github.com/acme/other') issue 8 'Second issue' 'Issue body eight' ;;
  *) printf 'unexpected fake gh arguments: %s\n' "$*" >&2; exit 92 ;;
esac
"#,
        |_, number, reference, record| {
            assert_eq!(record["issue"]["ref"], *reference);
            let body = if number == 7 {
                "Issue body seven"
            } else {
                "Issue body eight"
            };
            assert_eq!(record["body_markdown"], body);
        },
    );
}

fn github_placed_selection(
    list: &str,
    list_label: &str,
    key: &str,
    followers: &[(&str, &str, &str)],
    gh: &str,
    check_record: impl Fn(&str, u32, &Value, &Value),
) {
    let scratch = ShortTempDir::new();
    let program = scratch.path().join("fixture-gh");
    write_executable(&program, gh);
    let mut entries = vec![json!({
        "label":list_label,"program":program,"args":["list","{repo}","{limit}"],
        "slots":{"repo":{"type":"string","pattern":"acme/other"},
            "limit":{"type":"integer","min":1,"max":200}},
        "output":"json","timeout_ms":1000,"ttl_ms":0
    })];
    for (panel, label, output) in followers {
        entries.push(json!({
            "label":label,"program":program,"args":[panel,"{number}","{repo}"],
            "slots":{"number":{"type":"integer","min":1,"max":2147483647},
                "repo":{"type":"string","pattern":"github\\.com/acme/other"}},
            "output":output,"timeout_ms":1000,"ttl_ms":0
        }));
    }
    let mut config = json!({"version":1,"cli":entries});
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    for label in std::iter::once(list_label).chain(followers.iter().map(|&(_, label, _)| label)) {
        config["approvals"][label] = json!(parsed.entry(label).unwrap().definition_hash);
    }
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        sources: Some(cli_broker(
            &scratch,
            Arc::new(FixedSettings::loaded(&config.to_string())),
        )),
        ..Default::default()
    });
    let space = &server.space.0;
    let mut placed = Vec::new();
    for (panel, plugin) in
        std::iter::once(("list", list)).chain(followers.iter().map(|&(panel, _, _)| (panel, panel)))
    {
        placed.push(panel);
        server.store.write_outside(
            &server.space,
            &format!("panels/{panel}/panel.json"),
            json!({"version":1,"plugin":format!("github@2/{plugin}")})
                .to_string()
                .into_bytes(),
        );
    }
    server.store.write_outside(
        &server.space,
        "layout.json",
        json!({"version":1,"root":{"type":"tile","id":"main","panels":placed,"active":"list"}})
            .to_string()
            .into_bytes(),
    );
    server.store.write_outside(
        &server.space,
        "settings.json",
        json!({"version":1,"settings":{"github.repo":"acme/other"}})
            .to_string()
            .into_bytes(),
    );
    server.spawn_terminal();
    server.wait_listed(Path::new(space));
    let (mut client, _) = WireClient::open(&server.socket);
    let layout = watch(&mut client, space, 1);
    for &(panel, _, _) in followers {
        assert_inactive_tab(&layout, panel);
    }
    let hashes = receive_without_popup(&client, |message| match message {
        DaemonMessage::Panels(panels) if panels.space == *space => placed
            .iter()
            .map(|&panel| {
                let summary = panels.panels.iter().find(|item| item.id == panel)?;
                let hash = summary.plugin.as_ref()?.manifest_hash.clone()?;
                assert_eq!(summary.state, PanelState::Untrusted, "{summary:?}");
                Some(hash)
            })
            .collect::<Option<Vec<_>>>(),
        _ => None,
    });
    let mut requests = 2..;
    for (panel, hash) in placed.into_iter().zip(hashes) {
        let notices = approve(&mut client, space, panel, hash, requests.next().unwrap());
        assert!(notices.iter().all(|notice| notice.views.is_empty()));
    }

    // Re-read the public draw: approval receipts can arrive after a loader publishes.
    watch(&mut client, space, requests.next().unwrap());
    let (mut list_offer, mut previous) = receive_without_popup(&client, |message| match message {
        DaemonMessage::Panels(panels) if panels.space == *space => {
            let list_offer = current_placed_offer(&panels, "list")?;
            let previous = followers
                .iter()
                .map(|&(panel, _, _)| {
                    current_placed_offer(&panels, panel).map(|offer| offer.result_id)
                })
                .collect::<Vec<_>>();
            Some((list_offer.clone(), previous))
        }
        _ => None,
    });
    for (index, number) in [7, 8].into_iter().enumerate() {
        let list = pull_placed_result(
            &mut client,
            space,
            "list",
            &list_offer,
            requests.next().unwrap(),
        );
        assert_eq!(list["records"].as_array().unwrap().len(), 2, "{list}");
        let reference = &list["records"][index]["ref"];
        assert_eq!(reference, &github_ref(number));
        let request = RequestId(requests.next().unwrap());
        client.send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
            request,
            space.clone(),
            key.to_owned(),
            SelectionJson::new(reference.to_string()).unwrap(),
            "list".to_owned(),
            list_offer.result_id,
            list_offer.result_id,
            index as u16,
            list_offer.target_generation,
        )));

        // Retain the latest matching public snapshot even if it precedes the receipt.
        let mut selected = false;
        let mut public = None;
        let (next_list, offers) = receive_without_popup(&client, |message| {
            match message {
                DaemonMessage::DetailRowSelected(reply) if reply.request == request => {
                    assert_eq!(reply.space, *space);
                    assert_eq!(reply.key, key);
                    let DetailRowSelectedOutcome::Applied {
                        value,
                        detail_outcome,
                    } = reply.outcome
                    else {
                        panic!("{reference}: expected an applied selection, got {reply:?}");
                    };
                    assert_eq!(detail_outcome, DetailOutcome::Pinned, "{reference}");
                    assert_eq!(
                        &serde_json::from_str::<Value>(value.as_str()).unwrap(),
                        reference
                    );
                    selected = true;
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    panic!("{reference}: {error:?}");
                }
                DaemonMessage::Panels(panels)
                    if panels.space == *space && panels.request.is_none() =>
                {
                    let next_list = current_placed_offer(&panels, "list").cloned();
                    let offers = followers
                        .iter()
                        .zip(&previous)
                        .map(|(&(panel, _, _), &old)| {
                            current_placed_offer(&panels, panel)
                                .filter(|offer| Some(offer.result_id) != old)
                                .cloned()
                        })
                        .collect::<Option<Vec<_>>>();
                    public = next_list.zip(offers);
                }
                _ => {}
            }
            if selected {
                public.take()
            } else {
                None
            }
        });
        for ((&(panel, _, _), offer), old) in followers.iter().zip(&offers).zip(&mut previous) {
            let result =
                pull_placed_result(&mut client, space, panel, offer, requests.next().unwrap());
            // These fixtures each produce one record. Requiring that record rules out
            // retaining A alongside B, as well as leaving A on screen instead of B.
            let records = result["records"].as_array().unwrap();
            assert_eq!(
                records.len(),
                1,
                "{panel} after selecting {reference}: {result}"
            );
            check_record(panel, number, reference, &records[0]);
            *old = Some(offer.result_id);
        }
        list_offer = next_list;
    }
}

#[track_caller]
fn receive_without_popup<T>(
    client: &WireClient,
    mut take: impl FnMut(DaemonMessage) -> Option<T>,
) -> T {
    receive(client, ANSWER_WAIT, |message| {
        if let DaemonMessage::DetailModalState(state) = &message {
            assert!(state.views.is_empty(), "unexpected popup: {state:?}");
        }
        take(message)
    })
}

fn current_placed_offer<'a>(panels: &'a Panels, panel: &str) -> Option<&'a ResultAnnouncement> {
    let follower = panels.panels.iter().find(|item| item.id == panel)?;
    assert_ne!(
        follower.state,
        PanelState::Failed,
        "{panel}: {:?}",
        follower.error
    );
    follower
        .plugin
        .as_ref()?
        .announcement
        .as_ref()
        .filter(|offer| offer.mark == ResultMark::Current)
}

fn pull_placed_result(
    client: &mut WireClient,
    space: &str,
    panel: &str,
    offer: &ResultAnnouncement,
    id: u64,
) -> Value {
    let request = RequestId(id);
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request,
        space: space.to_owned(),
        panel: panel.to_owned(),
        result_id: offer.result_id,
    }));
    receive_without_popup(client, |message| match message {
        DaemonMessage::PanelResult(reply) if reply.request == request => {
            assert_eq!(reply.space, space);
            assert_eq!(reply.panel, panel);
            assert_eq!(reply.result_id, offer.result_id);
            assert_eq!(reply.descriptor_hash, offer.descriptor_hash);
            Some(serde_json::from_str(reply.result.as_str()).unwrap())
        }
        DaemonMessage::Error(error) if error.request == Some(request) => {
            panic!("{panel} offer {offer:?}: {error:?}");
        }
        _ => None,
    })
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
    let broker = cli_broker(&scratch, settings.clone());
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
    let body = pull_result(&mut client, space, &published.views[0], 7);
    assert_eq!(body["records"][0]["issue"]["ref"]["scope"], "acme/other");
    assert_eq!(body["records"][0]["issue"]["title"], "Cross-repo detail");
}

#[test]
fn github_only_opens_a_complete_unambiguous_set_from_the_chosen_install() {
    let selected = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    for (minor, pr, omit, duplicate, expected) in [
        (
            0,
            false,
            &["issue-detail", "pr-detail", "checks", "diff"][..],
            false,
            DetailOutcome::Unavailable,
        ),
        (
            1,
            false,
            &["pr-detail", "checks", "diff"][..],
            false,
            DetailOutcome::Opened,
        ),
        (
            1,
            true,
            &["pr-detail", "checks", "diff"][..],
            false,
            DetailOutcome::Unavailable,
        ),
        (2, true, &["checks"][..], false, DetailOutcome::Unavailable),
        (2, true, &[][..], true, DetailOutcome::Unavailable),
        (2, true, &[][..], false, DetailOutcome::Opened),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        let release = format!("2.{minor}.0");
        let hash = install_variant(&trust, Scope::Host, "github", |manifest| {
            manifest["release"] = json!(release);
            let panels = manifest["panels"].as_object_mut().unwrap();
            for member in omit {
                panels.remove(*member).unwrap();
            }
            if duplicate {
                panels.insert("ambiguous".to_owned(), panels["checks"].clone());
            }
        });
        let mut draw = Draw::with_install(
            trust,
            if pr {
                "github@2/pull-requests"
            } else {
                "github@2/issues"
            },
            json!({}),
            json!({}),
            selected.clone(),
            pr,
        );
        draw.row(3, 0);
        assert_eq!(
            outcome(&draw.owner, 3),
            expected,
            "{release} pr={pr} omit={omit:?} duplicate={duplicate}"
        );
        if expected == DetailOutcome::Opened {
            let state = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
            assert_eq!(state.views.len(), if pr { 3 } else { 1 });
            for (i, view) in state.views.iter().enumerate() {
                let shown = manifest(
                    &mut draw.owner,
                    &draw.server.space.0,
                    &view.panel,
                    4 + i as u64,
                );
                let text: Value = serde_json::from_str(&shown.manifest).unwrap();
                assert_eq!(text["plugin"]["hash"], hash);
                assert_eq!(text["plugin"]["release"], release);
            }
        }
    }
}

#[test]
fn github_pr_private_views_run_all_three_shipped_loaders() {
    let scratch = ShortTempDir::new();
    let program = scratch.path().join("fixture-gh");
    let pr = json!({
        "number":7, "url":"https://github.com/acme/other/pull/7", "title":"Cross-repo PR",
        "state":"OPEN", "isDraft":false, "author":{"login":"dev"},
        "updatedAt":"2026-12-01T00:00:00Z", "headRefName":"feature", "baseRefName":"main",
        "additions":1, "deletions":0, "body":"Private details", "comments":[],
        "reviewDecision":"APPROVED", "statusCheckRollup":[], "assignees":[]
    });
    let mut failing_pr = pr.clone();
    failing_pr["number"] = json!(8);
    failing_pr["url"] = json!("https://github.com/acme/other/pull/8");
    let mut foreign_pr = pr.clone();
    foreign_pr["number"] = json!(9);
    foreign_pr["url"] = json!("https://github.example.test/acme/other/pull/9");
    write_executable(
        &program,
        &format!(
            r#"#!/bin/sh
if [ "$1" = list ]; then
    if [ -f "${{0%/*}}/foreign-list" ]; then
        cat <<'PR'
[{foreign_pr}]
PR
    else
        cat <<'PR'
[{pr},{failing_pr}]
PR
    fi
    exit 0
fi
test "$2" = 7 && test "$3" = github.com/acme/other || exit 91
case "$1" in
  view)
    test ! -f "${{0%/*}}/fail-view" || exit 93
    cat <<'PR'
{pr}
PR
    ;;
  checks)
    printf '%s\n' '[{{"name":"build","state":"SUCCESS","bucket":"pass","link":"","startedAt":"0001-01-01T00:00:00Z","completedAt":"0001-01-01T00:00:00Z"}},{{"name":"lint","state":"FAILURE","bucket":"fail","link":"","startedAt":"0001-01-01T00:00:00Z","completedAt":"0001-01-01T00:00:00Z"}}]'
    ;;
  diff)
    cat <<'PATCH'
diff --git a/a.txt b/a.txt
new file mode 100644
index 0000000..abcd123
--- /dev/null
+++ b/a.txt
@@ -0,0 +1 @@
+text
PATCH
    ;;
  *) exit 92 ;;
esac
"#
        ),
    );
    let mut config = json!({"version":1,"cli":[
        {"label":"github-prs","program":program,"args":["list","{limit}"],
         "slots":{"limit":{"type":"integer","min":1,"max":200}},"output":"json","timeout_ms":1000,"ttl_ms":0}
    ]});
    for (label, action, output) in [
        ("github-pr-detail", "view", "json"),
        ("github-pr-checks", "checks", "json"),
        ("github-pr-diff", "diff", "text"),
    ] {
        config["cli"].as_array_mut().unwrap().push(json!({
            "label":label,"program":program,"args":[action,"{number}","{repo}"],
            "slots":{"number":{"type":"integer","min":1,"max":2147483647},
                "repo":{"type":"string","pattern":"github\\.com/[a-z-]+/[a-z-]+"}},
            "output":output,"timeout_ms":1000,"ttl_ms":0,
        }));
    }
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    for label in [
        "github-prs",
        "github-pr-detail",
        "github-pr-checks",
        "github-pr-diff",
    ] {
        config["approvals"][label] = json!(parsed.entry(label).unwrap().definition_hash);
    }
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        sources: Some(cli_broker(
            &scratch,
            Arc::new(FixedSettings::loaded(&config.to_string())),
        )),
        options: mcp_support::wire_options(),
        ..Default::default()
    });
    let space = &server.space.0;
    server.store.write_outside(
        &server.space,
        "panels/list/panel.json",
        json!({"version":1,"plugin":"github@2/pull-requests"})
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
    watch(&mut client, space, 3);
    let first = source_panel(&client, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    let selected = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    let row = |id, index, reference: &Value, draw: &ResultAnnouncement| {
        ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(id),
            space.clone(),
            "selected_pr".to_owned(),
            SelectionJson::new(reference.to_string()).unwrap(),
            "list".to_owned(),
            draw.result_id,
            draw.result_id,
            index,
            draw.target_generation,
        ))
    };
    client.send(&row(4, 0, &selected, &first));
    assert_eq!(outcome(&client, 4), DetailOutcome::Opened);
    let opened = snapshot(&client, 4, |state| !state.views.is_empty());
    assert_eq!(opened.views.len(), 3);
    let mut original = None;
    for (i, view) in opened.views.iter().enumerate() {
        let shown = manifest(&mut client, space, &view.panel, 5 + 3 * i as u64);
        let ready = |state: &DetailModalState| {
            let view = &state.views[i];
            assert_ne!(view.state, PanelState::Failed, "{:?}", view.error);
            view.plugin.announcement.is_some()
        };
        let observed = approve(
            &mut client,
            space,
            &view.panel,
            shown.manifest_hash,
            6 + 3 * i as u64,
        );
        let state = observed
            .into_iter()
            .find(ready)
            .unwrap_or_else(|| snapshot(&client, 4, ready));
        let body = pull_result(&mut client, space, &state.views[i], 7 + 3 * i as u64);
        match i {
            0 => {
                original = Some(state.views[i].clone());
                assert_eq!(body["records"][0]["pull_request"]["ref"], selected);
                assert_eq!(body["records"][0]["body_markdown"], "Private details");
            }
            1 => {
                assert_eq!(body["records"][0]["state"], "Passed");
                assert_eq!(body["records"][1]["state"], "Failed");
                assert_eq!(body["records"][1]["subject"]["ref"], selected);
            }
            2 => {
                assert_eq!(body["records"][0]["path"], "a.txt");
                assert!(body["records"][0]["patch"]
                    .as_str()
                    .unwrap()
                    .contains("+text"));
            }
            _ => unreachable!(),
        }
    }
    let public_events = server.wait_events(&server.space, |events| {
        ["pull_request.refreshed", "pull_request.selected"]
            .iter()
            .all(|topic| events.iter().any(|event| event.topic == *topic))
    });
    let selected_events: Vec<_> = public_events
        .iter()
        .filter(|event| event.topic == "pull_request.selected")
        .collect();
    assert_eq!(selected_events.len(), 1);
    assert_eq!(
        serde_json::from_str::<Value>(&selected_events[0].payload).unwrap()["value"],
        selected
    );
    assert!(public_events
        .iter()
        .any(|event| event.topic == "pull_request.refreshed"
            && serde_json::from_str::<Value>(&event.payload).unwrap()["panel"] == "list"));
    assert!(public_events
        .iter()
        .all(|event| !event.payload.contains(DETAIL_HANDLE_PREFIX)));

    let mut mcp = mcp_support::McpWire::open(
        &server,
        mcp_support::cwd_caller(&server),
        mcp_era::Era::Modern,
    );
    let listed = mcp.tool("list_panels", json!({}));
    assert!(!listed.is_error, "{:?}", listed.body);
    assert!(listed.body.to_string().contains("\"list\""));
    assert!(!listed.body.to_string().contains(DETAIL_HANDLE_PREFIX));
    assert!(!mcp.tool("panel_status", json!({"panel":"list"})).is_error);
    for private in &opened.views {
        assert!(
            mcp.tool("panel_status", json!({"panel":private.panel}))
                .is_error
        );
    }
    let (mut observer, _) = WireClient::open(&server.socket);
    watch(&mut observer, space, 17);
    let public = source_panel(&observer, |panel| panel.announcement.is_some());
    assert_eq!(public.reference, "github@2/pull-requests");

    let original = original.unwrap();
    let offered = original.plugin.announcement.as_ref().unwrap();
    std::fs::write(scratch.path().join("fail-view"), []).unwrap();
    client.send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
        request: RequestId(20),
        space: space.clone(),
        panel: original.panel.clone(),
        result_id: Some(offered.result_id),
        revision: None,
        target_generation: offered.target_generation,
        provenance: PanelRefreshProvenance::Gesture,
    }));
    let (mut admitted, mut failed) = (false, None);
    let state = receive(&client, ANSWER_WAIT, |message| {
        match message {
            DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(20) => {
                assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
                admitted = true;
            }
            DaemonMessage::DetailModalState(state)
                if state.activation == RequestId(4)
                    && state
                        .views
                        .first()
                        .is_some_and(|view| view.state == PanelState::Failed) =>
            {
                failed = Some(state);
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(20)) => {
                panic!("{error:?}")
            }
            _ => {}
        }
        admitted.then(|| failed.take()).flatten()
    });
    let stale = state.views[0].plugin.announcement.as_ref().unwrap();
    assert_eq!(stale.result_id, offered.result_id);
    assert_eq!(stale.mark, ResultMark::Failed);
    assert!(!stale.fresh_publication);
    assert_eq!(
        pull_result(&mut client, space, &state.views[0], 21)["records"][0]["pull_request"]["ref"],
        selected
    );

    let mut selected_failure = selected.clone();
    selected_failure["id"] = json!("8");
    watch(&mut client, space, 27);
    let first = source_panel(&client, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    client.send(&row(22, 1, &selected_failure, &first));
    assert_eq!(outcome(&client, 22), DetailOutcome::Opened);
    let state = snapshot(&client, 22, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.state == PanelState::Failed)
    });
    assert!(state.views[0].plugin.announcement.is_none());

    // #425: a private View whose first run failed is retried with a refresh that names no
    // result. Only the owning watch may ask; it is admitted like any explicit refresh.
    let failed_generation = state.views[0].plugin.failed_generation;
    assert!(failed_generation.is_some());
    let retry = |request: u64| RequestPanelRefresh {
        request: RequestId(request),
        space: space.clone(),
        panel: state.views[0].panel.clone(),
        result_id: None,
        revision: None,
        target_generation: failed_generation,
        provenance: PanelRefreshProvenance::Gesture,
    };
    let (mut stranger, _) = WireClient::open(&server.socket);
    watch(&mut stranger, space, 60);
    stranger.send(&ClientMessage::RequestPanelRefresh(retry(61)));
    receive(&stranger, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(61)) => Some(()),
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(61) => {
            panic!("another watch retried a private View: {reply:?}")
        }
        _ => None,
    });
    client.send(&ClientMessage::RequestPanelRefresh(retry(62)));
    receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(62) => {
            assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(62)) => panic!("{error:?}"),
        _ => None,
    });

    std::fs::write(scratch.path().join("foreign-list"), []).unwrap();
    client.send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
        request: RequestId(23),
        space: space.clone(),
        panel: "list".to_owned(),
        result_id: Some(first.result_id),
        revision: None,
        target_generation: first.target_generation,
        provenance: PanelRefreshProvenance::Gesture,
    }));
    receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(23) => {
            assert_eq!(reply.outcome, PanelRefreshRequestedOutcome::Admitted);
            Some(())
        }
        _ => None,
    });
    watch(&mut client, space, 24);
    let foreign_draw = source_panel(&client, |panel| {
        panel
            .announcement
            .as_ref()
            .is_some_and(|result| result.result_id != first.result_id)
    })
    .announcement
    .unwrap();
    let mut selected_empty = selected;
    selected_empty["id"] = json!("9");
    selected_empty["site"] = json!("github.example.test");
    client.send(&row(25, 0, &selected_empty, &foreign_draw));
    assert_eq!(outcome(&client, 25), DetailOutcome::Opened);
    let state = snapshot(&client, 25, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    assert_eq!(state.views[0].state, PanelState::Validated);
    assert_eq!(
        pull_result(&mut client, space, &state.views[0], 26)["records"],
        json!([])
    );
    let events = server.wait_events(&server.space, |events| {
        events.iter().any(|event| {
            event.topic == "pull_request.selected"
                && serde_json::from_str::<Value>(&event.payload).unwrap()["value"] == selected_empty
        })
    });
    assert!(events
        .iter()
        .all(|event| !event.payload.contains(DETAIL_HANDLE_PREFIX)));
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
fn jira_private_detail_uses_the_row_site_and_its_own_filter() {
    let scratch = ShortTempDir::new();
    let program = scratch.path().join("fixture-acli");
    let fixture: Value =
        serde_json::from_str(include_str!("fixtures/jira/issue-detail.json")).unwrap();
    let data = &fixture["cases"][0]["view"];
    assert_eq!(data["key"], "PROJ-45");
    write_executable(
        &program,
        &format!(
            r#"#!/bin/sh
case "$1" in
  search)
    case "$2" in 'project = "PROJ" AND '*) ;; *) exit 91 ;; esac
    cat <<'JIRA'
[{data}]
JIRA
    ;;
  auth) printf '%s\n' 'Authenticated' ;;
  workitem)
    test "$2" = PROJ-45 || exit 92
    cat <<'JIRA'
{data}
JIRA
    ;;
  *) exit 93 ;;
esac
"#,
        ),
    );
    let mut config = json!({"version":1,"cli":[
        {"label":"jira-issues","program":program,"args":["search","{jql}","{limit}"],
         "slots":{"jql":{"type":"string","pattern":".{1,512}"},"limit":{"type":"integer","min":1,"max":50}},
         "output":"json","timeout_ms":1000},
        {"label":"jira-auth-status","program":program,"args":["auth"],"output":"text","timeout_ms":1000},
        {"label":"jira-issue-detail","program":program,"args":["workitem","{key}"],
         "slots":{"key":{"type":"string","pattern":"[A-Z]{2,10}-[1-9][0-9]*"}},"output":"json","timeout_ms":1000}
    ]});
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    for label in ["jira-issues", "jira-auth-status"] {
        config["approvals"][label] = json!(parsed.entry(label).unwrap().definition_hash);
    }
    let settings = Arc::new(FixedSettings::loaded(&config.to_string()));
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "jira");
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        sources: Some(cli_broker(&scratch, settings.clone())),
        ..Default::default()
    });
    let space = &server.space.0;
    server.store.write_outside(&server.space, "settings.json",
        json!({"version":1,"settings":{"jira.project":"FILTER","jira.site":"configured.atlassian.net"}}).to_string().into_bytes());
    server.store.write_outside(&server.space, "panels/list/panel.json",
        json!({"version":1,"plugin":"jira@2/issue-list","params":{"project":"PROJ","site":"acme.atlassian.net"}})
            .to_string().into_bytes());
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
    watch(&mut client, space, 3);
    let first = source_panel(&client, |panel| panel.announcement.is_some())
        .announcement
        .unwrap();
    let selected =
        json!({"backend":"jira","site":"acme.atlassian.net","scope":"PROJ","id":"PROJ-45"});
    let row = |id| {
        ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(id),
            space.clone(),
            "selected_issue".to_owned(),
            SelectionJson::new(selected.to_string()).unwrap(),
            "list".to_owned(),
            first.result_id,
            first.result_id,
            0,
            first.target_generation,
        ))
    };
    client.send(&row(4));
    assert_eq!(outcome(&client, 4), DetailOutcome::Opened);
    let opened = snapshot(&client, 4, |state| !state.views.is_empty());
    let handle = &opened.views[0].panel;
    let shown = manifest(&mut client, space, handle, 5);
    assert_eq!(shown.params[0].value, "FILTER");
    assert_eq!(shown.params[0].from, ParamSource::Setting);
    assert_eq!(shown.params[1].value, "acme.atlassian.net");
    assert_eq!(shown.params[1].from, ParamSource::Panel);
    let observed = approve(&mut client, space, handle, shown.manifest_hash.clone(), 6);
    let failed = |state: &DetailModalState| {
        state.views.first().is_some_and(|view| {
            view.state == PanelState::Failed && view.plugin.announcement.is_none()
        })
    };
    if !observed.iter().any(failed) {
        snapshot(&client, 4, failed);
    }
    config["approvals"]["jira-issue-detail"] =
        json!(parsed.entry("jira-issue-detail").unwrap().definition_hash);
    settings.set_text(&config.to_string()).unwrap();
    client.send(&row(7));
    assert_eq!(outcome(&client, 7), DetailOutcome::Opened);
    let ready = snapshot(&client, 7, |state| {
        state.views.first().is_some_and(|view| {
            assert_ne!(view.state, PanelState::Failed, "{:?}", view.error);
            view.plugin.announcement.is_some()
        })
    });
    let body = pull_result(&mut client, space, &ready.views[0], 8);
    assert_eq!(body["records"][0]["issue"]["ref"], selected);
    assert_eq!(
        body["records"][0]["issue"]["title"],
        data["fields"]["summary"]
    );

    server.store.write_outside(
        &server.space,
        "panels/equivalent/panel.json",
        json!({"version":1,"plugin":"jira@2/issue-detail","params":{"site":"acme.atlassian.net"}})
            .to_string()
            .into_bytes(),
    );
    receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(list) if list.panels.iter().any(|panel| panel.id == "equivalent") => {
            Some(())
        }
        _ => None,
    });
    let layout = watch(&mut client, space, 9);
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(10),
        space: space.clone(),
        base_layout_revision: layout.layout_revision,
        ops: vec![LayoutOp::AddPanel {
            panel: "equivalent".to_owned(),
            tile: Some("main".to_owned()),
        }],
    }));
    receive(&client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Layout(reply) if reply.request == Some(RequestId(10)) => Some(()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(10)) => panic!("{error:?}"),
        _ => None,
    });
    let placed = manifest(&mut client, space, "equivalent", 11);
    assert_eq!(placed.manifest_hash, shown.manifest_hash);
    assert_eq!(placed.manifest, shown.manifest);
    assert_eq!(placed.params, shown.params);
    assert!(placed.approved);
}

#[test]
fn jira_detail_counts_as_an_inactive_pin_for_both_read_keys() {
    for pr in [false, true] {
        let trust = Arc::new(FixedHostTrust::new());
        install(&trust, "jira");
        if pr {
            install(&trust, "github");
        }
        let selected = if pr {
            json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"})
        } else {
            json!({"backend":"jira","site":"company.atlassian.net","scope":"LIST","id":"LIST-7"})
        };
        let mut next = selected.clone();
        next["id"] = if pr { json!("8") } else { json!("LIST-8") };
        let mut draw = Draw::with_rows(
            trust,
            if pr {
                "github@2/pull-requests"
            } else {
                "jira@2/issue-list"
            },
            if pr {
                json!({})
            } else {
                json!({"project":"LIST","site":"company.atlassian.net"})
            },
            json!({}),
            &[selected, next.clone()],
            pr,
            None,
        );
        draw.server.store.write_outside(
            &draw.server.space, "panels/jira/panel.json",
            json!({"version":1,"plugin":"jira@2/issue-detail","params":{"site":"company.atlassian.net"}})
                .to_string().into_bytes(),
        );
        receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels)
                if panels.panels.iter().any(|panel| panel.id == "jira") =>
            {
                Some(())
            }
            _ => None,
        });
        draw.row(3, 0);
        assert_eq!(
            outcome(&draw.owner, 3),
            DetailOutcome::Opened,
            "a stored but unplaced Jira panel is not a pin"
        );
        snapshot(&draw.owner, 3, |state| !state.views.is_empty());
        draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
            request: RequestId(4),
            space: draw.server.space.0.clone(),
            base_layout_revision: draw.layout.layout_revision,
            ops: vec![
                LayoutOp::AddPanel {
                    panel: "jira".to_owned(),
                    tile: Some("main".to_owned()),
                },
                LayoutOp::SetActive {
                    tile: "main".to_owned(),
                    panel: "list".to_owned(),
                },
            ],
        }));
        let (mut placed, mut retired) = (false, false);
        receive(&draw.owner, PROGRESS, |message| {
            match message {
                DaemonMessage::Layout(reply) if reply.request == Some(RequestId(4)) => {
                    assert_inactive_tab(&reply.layout, "jira");
                    placed = true;
                }
                DaemonMessage::DetailModalState(state)
                    if state.activation == RequestId(3) && state.views.is_empty() =>
                {
                    retired = true;
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(4)) => {
                    panic!("{error:?}")
                }
                _ => {}
            }
            (placed && retired).then_some(())
        });
        assert_pinned_follower(
            &mut draw,
            "jira",
            include_str!("../../../plugins/jira/issue-detail.js"),
            "combine/issue_detail@1",
            &next,
            5,
        );
    }
}

#[test]
fn jira_mapped_defaults_must_match_at_their_own_provenance() {
    for (target_default, expected) in [
        (Some("company.atlassian.net"), DetailOutcome::Opened),
        (Some("other.atlassian.net"), DetailOutcome::Unavailable),
        (None, DetailOutcome::Unavailable),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        install_variant(&trust, Scope::Host, "jira", |manifest| {
            manifest["panels"]["issue-list"]["params"]["properties"]["site"]["default"] =
                json!("company.atlassian.net");
            if let Some(default) = target_default {
                manifest["panels"]["issue-detail"]["params"]["properties"]["site"]["default"] =
                    json!(default);
            }
        });
        let mut draw = Draw::with_install(
            trust,
            "jira@2/issue-list",
            json!({"project":"LIST"}),
            json!({}),
            json!({"backend":"jira","site":"company.atlassian.net","scope":"LIST","id":"LIST-7"}),
            false,
        );
        draw.row(3, 0);
        assert_eq!(outcome(&draw.owner, 3), expected);
        if expected == DetailOutcome::Opened {
            let state = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
            let read = manifest(
                &mut draw.owner,
                &draw.server.space.0,
                &state.views[0].panel,
                4,
            );
            let site = read
                .params
                .iter()
                .find(|param| param.name == "site")
                .unwrap();
            assert_eq!(site.value, "company.atlassian.net");
            assert_eq!(site.from, ParamSource::Default);
        }
    }
}

#[test]
fn append_winner_uses_highest_record_index() {
    let wanted = [42; 32];
    let other = [7; 32];
    let page = [wanted, other, wanted];
    assert!(
        !Scheduler::append_winner_for_test(&page, 0, &wanted, std::iter::empty::<&[_]>()),
        "the later occurrence in the same page wins"
    );
    assert!(Scheduler::append_winner_for_test(
        &page,
        2,
        &wanted,
        [[other]]
    ));
    assert!(!Scheduler::append_winner_for_test(
        &page,
        2,
        &wanted,
        [[wanted]]
    ));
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

#[derive(Clone, Copy, Debug)]
enum FutureRead {
    Default,
    Explicit,
    DifferentPointer,
    DifferentSchema,
    AlsoSets,
}

fn install_future(trust: &FixedHostTrust, read: FutureRead) {
    use combined::core::{RecordType, RecordTypeRegistry};

    let reference = &RecordTypeRegistry::shipped()
        .unwrap()
        .schema(RecordType::Issue)
        .json()["properties"]["ref"];
    let list = json!({
        "version":1,"title":"Issues","record":"combine/issue@1",
        "selection":{"sets":"selected_issue","value":"/ref","schema":reference},
        "paging":{"mode":"snapshot","key":"/ref"},
        "view":{"node":"table","columns":[{"label":"Title","cell":{"node":"text","value":"/title"}}]}
    });
    let mut other_list = list.clone();
    match read {
        FutureRead::DifferentPointer => other_list["selection"]["value"] = json!("/title"),
        FutureRead::DifferentSchema => other_list["selection"]["schema"] = json!({"type":"string"}),
        _ => {}
    }
    let mut detail = json!({
        "version":1,"title":"Inspector","record":"combine/issue@1",
        "selection":{"reads":"selected_issue"},
        "view":{"node":"table","columns":[{"label":"Title","cell":{"node":"text","value":"/title"}}]}
    });
    let unrelated = detail.clone();
    if matches!(read, FutureRead::AlsoSets) {
        detail["selection"] = json!({"reads":"selected_issue","sets":"inspector_choice","value":"/ref","schema":reference});
    }
    let mut manifest = json!({
        "version":1,"name":"future","release":"1.0.0","kinds":["list","detail","unrelated"],
        "detail_panels":[{"source":"list","targets":["detail"]}],
        "panels":{
            "list":{"title":"Issues","kind":"future@1/list","loader":"loader.js"},
            "detail":{"title":"Inspector","kind":"future@1/detail","loader":"loader.js"},
            "unrelated":{"title":"Unrelated","kind":"future@1/unrelated","loader":"loader.js"}
        }
    });
    if matches!(
        read,
        FutureRead::Explicit | FutureRead::DifferentPointer | FutureRead::DifferentSchema
    ) {
        manifest["panels"]["detail"]["reads"] = json!(["future-contract@1/list"]);
        trust.install(
            Scope::Host,
            &[
                (
                    "plugin.json",
                    r#"{"version":1,"name":"future-contract","release":"1.0.0","kinds":["list"]}"#,
                ),
                ("kinds/list.json", &other_list.to_string()),
            ],
        );
    }
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", &manifest.to_string()),
            ("kinds/list.json", &list.to_string()),
            ("kinds/detail.json", &detail.to_string()),
            ("kinds/unrelated.json", &unrelated.to_string()),
            ("loader.js", "export default () => [];"),
        ],
    );
}

#[test]
fn future_read_contract_and_pinned_role() {
    let selected = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    for (read, expected) in [
        (FutureRead::Default, DetailOutcome::Opened),
        (FutureRead::Explicit, DetailOutcome::Opened),
        (FutureRead::DifferentPointer, DetailOutcome::Unavailable),
        (FutureRead::DifferentSchema, DetailOutcome::Unavailable),
        (FutureRead::AlsoSets, DetailOutcome::Unavailable),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        install_future(&trust, read);
        let mut draw = Draw::with_install(
            trust,
            "future@1/list",
            json!({}),
            json!({}),
            selected.clone(),
            false,
        );
        draw.row(3, 0);
        assert_eq!(outcome(&draw.owner, 3), expected, "{read:?}");
        if expected == DetailOutcome::Opened {
            let state = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
            assert_eq!(state.views[0].plugin.reference, "future@1/detail");
        }
        assert_eq!(draw.engine.runs(), 1);
    }

    for (read, member, expected) in [
        (FutureRead::Explicit, "detail", DetailOutcome::Pinned),
        (FutureRead::Explicit, "unrelated", DetailOutcome::Opened),
        (FutureRead::AlsoSets, "detail", DetailOutcome::Opened),
    ] {
        let trust = Arc::new(FixedHostTrust::new());
        install(&trust, "github");
        install_future(&trust, read);
        let mut draw = Draw::with_install(
            trust,
            "github@2/issues",
            json!({}),
            json!({}),
            selected.clone(),
            false,
        );
        draw.server.store.write_outside(
            &draw.server.space,
            "panels/future/panel.json",
            json!({"version":1,"plugin":format!("future@1/{member}")})
                .to_string()
                .into_bytes(),
        );
        receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels)
                if panels.panels.iter().any(|panel| panel.id == "future") =>
            {
                Some(())
            }
            _ => None,
        });
        draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
            request: RequestId(3),
            space: draw.server.space.0.clone(),
            base_layout_revision: draw.layout.layout_revision,
            ops: vec![
                LayoutOp::AddPanel {
                    panel: "future".to_owned(),
                    tile: Some("main".to_owned()),
                },
                LayoutOp::SetActive {
                    tile: "main".to_owned(),
                    panel: "list".to_owned(),
                },
            ],
        }));
        receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::Layout(layout) if layout.request == Some(RequestId(3)) => Some(()),
            DaemonMessage::Error(error) if error.request == Some(RequestId(3)) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        draw.row(4, 0);
        assert_eq!(outcome(&draw.owner, 4), expected, "{read:?} {member}");
    }
}

#[test]
fn unresolved_detail_role_only_gates_when_reads_could_match() {
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    let contract = trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"pending-contract","release":"1.0.0","kinds":["list"]}"#,
            ),
            (
                "kinds/list.json",
                include_str!("../src/core/kinds/issue-list.json"),
            ),
        ],
    );
    trust.break_plugin(&contract, "the declared source kind is unavailable");
    trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"future-pin","release":"1.0.0","kinds":["detail"],
                    "detail_panels":[{"source":"source","targets":["other","matching","pending"]}],
                    "panels":{
                        "source":{"title":"Source","kind":"pending-contract@1/list","loader":"loader.js"},
                        "other":{"title":"Other","kind":"future-pin@1/detail","loader":"loader.js",
                            "reads":["combine@1/pr-list"]},
                        "matching":{"title":"Matching","kind":"future-pin@1/detail","loader":"loader.js",
                            "reads":["combine@1/issue-list"]},
                        "pending":{"title":"Pending","kind":"future-pin@1/detail","loader":"loader.js",
                            "reads":["pending-contract@1/list"]}
                    }}"#,
            ),
            (
                "kinds/detail.json",
                include_str!("../src/core/kinds/issue-detail.json"),
            ),
            ("loader.js", "export default () => [];"),
        ],
    );
    let mut draw = Draw::with_install(
        trust,
        "github@2/issues",
        json!({}),
        json!({}),
        json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"}),
        false,
    );
    let space = draw.server.space.0.clone();
    for (id, panel_type) in [
        ("other", "other"),
        ("another", "other"),
        ("matching", "matching"),
        ("pending", "pending"),
    ] {
        draw.server.store.write_outside(
            &draw.server.space,
            &format!("panels/{id}/panel.json"),
            json!({"version":1,"plugin":format!("future-pin@1/{panel_type}")})
                .to_string()
                .into_bytes(),
        );
    }
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels)
            if ["other", "another", "matching", "pending"]
                .iter()
                .all(|id| panels.panels.iter().any(|panel| panel.id == *id)) =>
        {
            Some(())
        }
        _ => None,
    });
    let place = |draw: &mut Draw, request, add: Option<&str>, remove: Option<&str>| {
        let mut ops = Vec::new();
        if let Some(panel) = remove {
            ops.push(LayoutOp::RemovePanel {
                panel: panel.to_owned(),
                tile: "main".to_owned(),
            });
        }
        if let Some(panel) = add {
            ops.push(LayoutOp::AddPanel {
                panel: panel.to_owned(),
                tile: Some("main".to_owned()),
            });
        }
        draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
            request: RequestId(request),
            space: space.clone(),
            base_layout_revision: draw.layout.layout_revision,
            ops,
        }));
        draw.layout = receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::Layout(layout) if layout.request == Some(RequestId(request)) => {
                Some(layout.layout)
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        assert!(
            matches!(&draw.layout.tabs[0].root, LayoutNode::Tile { panels, .. }
            if add.is_none_or(|id| panels.iter().any(|panel| panel == id))
                && remove.is_none_or(|id| panels.iter().all(|panel| panel != id)))
        );
    };
    place(&mut draw, 3, Some("other"), None);
    let shown = manifest(&mut draw.owner, &space, "other", 4);
    let text: Value = serde_json::from_str(&shown.manifest).unwrap();
    assert_eq!(text["reads"].as_array().unwrap().len(), 1);
    assert_eq!(text["reads"][0]["key"], "selected_pr");

    draw.row(5, 0);
    assert_eq!(
        outcome(&draw.owner, 5),
        DetailOutcome::Opened,
        "settled reads omit the clicked key even though the declared source is unavailable"
    );
    let opened = snapshot(&draw.owner, 5, |state| !state.views.is_empty());
    let view = &opened.views[0];
    let hash = view.plugin.manifest_hash.as_ref().unwrap();
    let approve_view = |request| {
        ClientMessage::ApprovePanel(ApprovePanel {
            request: RequestId(request),
            space: space.clone(),
            panel: view.panel.clone(),
            manifest_hash: hash.clone(),
        })
    };

    place(&mut draw, 6, Some("another"), None);
    let shown = manifest(&mut draw.owner, &space, &view.panel, 7);
    assert_eq!(&shown.manifest_hash, hash);
    assert!(!shown.approved);

    for (request, candidate, remove) in [(8, "matching", None), (11, "pending", Some("matching"))] {
        place(&mut draw, request, Some(candidate), remove);
        draw.row(request + 1, 0);
        assert_eq!(
            outcome(&draw.owner, request + 1),
            DetailOutcome::NotReady,
            "{candidate} could still be a matching pin"
        );
        draw.owner.send(&approve_view(request + 2));
        receive(&draw.owner, PROGRESS, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(request + 2)) => {
                assert_eq!(error.code, ErrorCode::ManifestChanged, "{error:?}");
                Some(())
            }
            DaemonMessage::PanelApproved(reply) if reply.request == RequestId(request + 2) => {
                panic!("{candidate} did not fence the active modal's approval")
            }
            _ => None,
        });
        assert_eq!(draw.engine.runs(), 1);
        assert!(draw
            .trust
            .recorded()
            .iter()
            .all(|approval| approval.panel == "list"));
    }

    place(&mut draw, 14, None, Some("pending"));
    approve(&mut draw.owner, &space, &view.panel, hash.clone(), 15);
    assert!(draw.engine.wait_for_runs(2));
    let selection = draw.engine.run(1).request.selection.unwrap();
    assert_eq!(selection.state[draw.key], draw.value);
}

#[test]
fn snapshot_row_proof_and_watch_scope_are_per_connection() {
    let trust = Arc::new(FixedHostTrust::new());
    install_future(&trust, FutureRead::Default);
    let first_ref = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    let second_ref = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"8"});
    let mut draw = Draw::with_install(
        trust,
        "future@1/list",
        json!({}),
        json!({}),
        first_ref.clone(),
        false,
    );
    let space = &draw.server.space.0;
    let (mut other, _) = WireClient::open(&draw.server.socket);
    watch(&mut other, space, 1);
    source_panel(&other, |panel| panel.announcement.is_some());
    draw.owner.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(3),
        space: space.clone(),
        panel: "list".to_owned(),
        cursor: "more".to_owned(),
    }));
    assert!(draw.engine.wait_for_runs(2));
    let issue = |value: &Value, title| {
        json!({
            "ref":value,"title":title,"state":"Open","native_state":"open","labels":[],"assignees":[],
            "url":"https://example.test/"
        })
    };
    held_result(
        &draw.engine,
        1,
        json!({
            "type":"combine/issue@1","page":{"next_cursor":null,"truncated":false},
            "records":[issue(&first_ref, "First"), issue(&second_ref, "Second")]
        }),
    );
    let page = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(3) => match reply.outcome
        {
            PageRequestedOutcome::Published { result_id } => Some(result_id),
            outcome => panic!("{outcome:?}"),
        },
        _ => None,
    });
    let first = &draw.first;
    let row = |id, value: &Value, row_result, index, generation| {
        ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(id),
            space.clone(),
            draw.key.to_owned(),
            SelectionJson::new(value.to_string()).unwrap(),
            "list".to_owned(),
            first.result_id,
            row_result,
            index,
            generation,
        ))
    };
    draw.owner.send(&row(
        4,
        &first_ref,
        first.result_id,
        0,
        first.target_generation,
    ));
    assert_eq!(outcome(&draw.owner, 4), DetailOutcome::StaleSource);
    other.send(&row(5, &second_ref, u64::MAX, 1, first.target_generation));
    assert_eq!(
        outcome(&other, 5),
        DetailOutcome::StaleSource,
        "an unoffered result cannot establish row provenance"
    );
    draw.owner
        .send(&row(6, &second_ref, page, 0, first.target_generation));
    assert_eq!(outcome(&draw.owner, 6), DetailOutcome::StaleSource);
    draw.owner
        .send(&row(7, &second_ref, page, 1, Some(u64::MAX)));
    assert_eq!(outcome(&draw.owner, 7), DetailOutcome::StaleSource);
    draw.owner
        .send(&row(8, &second_ref, page, 1, first.target_generation));
    assert_eq!(outcome(&draw.owner, 8), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 8, |state| !state.views.is_empty());
    let owner_handle = &opened.views[0].panel;
    other.send(&row(9, &first_ref, page, 0, first.target_generation));
    assert_eq!(outcome(&other, 9), DetailOutcome::Opened);
    let other_view = snapshot(&other, 9, |state| !state.views.is_empty());
    let other_handle = &other_view.views[0].panel;
    assert_ne!(other_handle, owner_handle);

    let get = |id, handle: &str| {
        ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request: RequestId(id),
            space: space.clone(),
            panel: handle.to_owned(),
        })
    };
    other.send(&get(10, owner_handle));
    refused(&other, 10, ErrorCode::UnknownPanel);
    draw.owner.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(11),
        space: format!("{space}/unlisted"),
    }));
    refused(&draw.owner, 11, ErrorCode::UnknownSpace);
    let mcp = |id, cwd| {
        ClientMessage::McpOpen(McpOpen {
            request: RequestId(id),
            caller: McpCaller {
                terminal_id: None,
                terminal_socket: None,
                cwd: Some(cwd),
                agent_socket: None,
                agent_program: None,
            },
        })
    };
    draw.owner.send(&mcp(12, "relative".to_owned()));
    refused(&draw.owner, 12, ErrorCode::UnknownCaller);
    assert!(!manifest(&mut draw.owner, space, owner_handle, 13).approved);

    watch(&mut draw.owner, space, 14);
    draw.owner.send(&get(15, owner_handle));
    refused(&draw.owner, 15, ErrorCode::UnknownPanel);
    assert!(!manifest(&mut other, space, other_handle, 16).approved);
    other.send(&mcp(17, space.clone()));
    receive(&other, PROGRESS, |message| match message {
        DaemonMessage::McpOpened(open) if open.request == RequestId(17) => Some(()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(17)) => panic!("{error:?}"),
        _ => None,
    });
    other.send(&get(18, other_handle));
    refused(&other, 18, ErrorCode::UnknownPanel);
    other.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    barrier(&mut other, 19);
    other.send(&get(20, other_handle));
    refused(&other, 20, ErrorCode::InvalidRequest);
}

#[test]
fn ordinary_restore_refusal_and_clear_do_not_open_a_detail() {
    let selected = json!({"backend":"github","site":"github.com","scope":"acme/other","id":"7"});
    let mut draw = Draw::open(
        "github",
        "github@2/issues",
        json!({}),
        json!({}),
        selected.clone(),
        false,
    );
    let space = draw.server.space.0.clone();
    let select = |id, reason, value: Value, expected: Option<Value>| {
        ClientMessage::SetSelection(SetSelection {
            request: RequestId(id),
            space: space.clone(),
            key: "selected_issue".to_owned(),
            reason,
            value: SelectionJson::new(value.to_string()).unwrap(),
            expected: expected.map(|value| SelectionJson::new(value.to_string()).unwrap()),
            chosen_in: None,
        })
    };
    draw.owner
        .send(&select(3, SelectionReason::Restore, selected.clone(), None));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::SelectionSet(reply) if reply.request == RequestId(3) => {
            assert!(matches!(reply.outcome, SelectionSetOutcome::Applied { .. }));
            Some(())
        }
        DaemonMessage::DetailModalState(_) => panic!("restoring is not a detail gesture"),
        _ => None,
    });
    draw.owner
        .send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
            RequestId(4),
            space.clone(),
            draw.key.to_owned(),
            SelectionJson::new("\"not-a-ref\"".to_owned()).unwrap(),
            "list".to_owned(),
            draw.first.result_id,
            draw.first.result_id,
            0,
            draw.first.target_generation,
        )));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::DetailRowSelected(reply) if reply.request == RequestId(4) => {
            assert!(matches!(
                reply.outcome,
                DetailRowSelectedOutcome::Refused {
                    code: SelectionRefusalCode::SchemaMismatch,
                    ..
                }
            ));
            Some(())
        }
        DaemonMessage::DetailModalState(_) => panic!("a selection refusal must not open a modal"),
        _ => None,
    });
    for id in [5, 6] {
        draw.row(id, 0);
        assert_eq!(
            outcome(&draw.owner, id),
            DetailOutcome::Opened,
            "a fresh gesture reselects the same Ref"
        );
        snapshot(&draw.owner, id, |state| !state.views.is_empty());
    }
    draw.owner.send(&select(
        7,
        SelectionReason::Cleared,
        Value::Null,
        Some(selected),
    ));
    receive(&draw.owner, PROGRESS, |message| match message {
        DaemonMessage::DetailModalState(state) => {
            assert_eq!(state.activation, RequestId(6));
            assert!(state.views.is_empty());
            Some(())
        }
        _ => None,
    });
    assert_eq!(
        draw.engine.runs(),
        1,
        "unapproved private targets do not dispatch"
    );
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

const D2_GITHUB_BODY: &str = "Inspect the GitHub issue importer.";
const D2_LINEAR_BODY: &str = "### Reproduce\n\nCheck the `statusType` mapping.";
const D2_OVERLAP_WAIT: Duration = Duration::from_secs(6);
const D2_GATE_WAIT: Duration = Duration::from_secs(7);

#[derive(Clone, Copy)]
struct D2Panel {
    id: &'static str,
    reference: &'static str,
    kind: &'static str,
    record_type: &'static str,
}

const fn d2_issue_list(id: &'static str, reference: &'static str) -> D2Panel {
    D2Panel {
        id,
        reference,
        kind: "combine/issue-list",
        record_type: "combine/issue@1",
    }
}

const fn d2_issue_detail(id: &'static str, reference: &'static str) -> D2Panel {
    D2Panel {
        id,
        reference,
        kind: "combine/issue-detail",
        record_type: "combine/issue_detail@1",
    }
}

const D2_GITHUB_LIST: D2Panel = d2_issue_list("github-list", "github@2/issues");
const D2_JIRA_LIST: D2Panel = d2_issue_list("jira-list", "jira@2/issue-list");
const D2_LINEAR_LIST: D2Panel = d2_issue_list("linear-list", "linear@1/issue-list");
const D2_GITHUB_DETAIL: D2Panel = d2_issue_detail("github-detail", "github@2/issue-detail");
const D2_JIRA_DETAIL: D2Panel = d2_issue_detail("jira-detail", "jira@2/issue-detail");
const D2_LINEAR_DETAIL: D2Panel = d2_issue_detail("linear-detail", "linear@1/issue-detail");
const D2_PR_LIST: D2Panel = D2Panel {
    id: "pr-list",
    reference: "github@2/pull-requests",
    kind: "combine/pr-list",
    record_type: "combine/pull_request@1",
};
const D2_DETAILS: [D2Panel; 3] = [D2_GITHUB_DETAIL, D2_JIRA_DETAIL, D2_LINEAR_DETAIL];
const D2_ISSUE_PANELS: [D2Panel; 6] = [
    D2_GITHUB_LIST,
    D2_JIRA_LIST,
    D2_LINEAR_LIST,
    D2_GITHUB_DETAIL,
    D2_JIRA_DETAIL,
    D2_LINEAR_DETAIL,
];

fn d2_fixtures() -> Value {
    serde_json::from_str(include_str!("fixtures/d2-pr-jira.json")).unwrap()
}

fn d2_jira_ref() -> Value {
    json!({"backend":"jira","site":"acme.atlassian.net","scope":"PROJ","id":"PROJ-45"})
}

fn d2_linear_ref() -> Value {
    json!({"backend":"linear","site":"linear.app","scope":"acme/ENG","id":"ENG-1"})
}

struct D2CliRunner {
    cli: CliRunner,
    scratch: Arc<ShortTempDir>,
}

impl SourceRunner for D2CliRunner {
    fn start(&self, command: CliCommand, done: CommandDone) -> Box<dyn RunningCommand> {
        // The real runner calls back after reaping the child, even on a timeout.
        let scratch = Arc::clone(&self.scratch);
        self.cli.start(
            command,
            Box::new(move |end| {
                done(end);
                drop(scratch);
            }),
        )
    }
}

fn d2_sources(scratch: Arc<ShortTempDir>, mcp_runner: Arc<dyn McpRunner>) -> Arc<SourceBroker> {
    let gh = scratch.path().join("fake-gh");
    let acli = scratch.path().join("fake-acli");
    write_executable(
        &gh,
        &format!(
            r#"#!/bin/sh
set -eu
case "$1" in
  issues)
    printf '%s\n' '[{{"number":7,"title":"GitHub list row","state":"OPEN","updatedAt":"2026-12-01T00:00:00Z","url":"https://github.com/acme/other/issues/7"}}]'
    ;;
  issue)
    test "$2" = 7 && test "$3" = github.com/acme/other || exit 91
    printf '%s\n' '{{"number":7,"title":"GitHub issue detail","state":"OPEN","updatedAt":"2026-12-01T00:00:00Z","url":"https://github.com/acme/other/issues/7","body":"{D2_GITHUB_BODY}","labels":[],"assignees":[],"comments":[]}}'
    ;;
  prs)
    cat <<'PRS'
[{{"number":21,"title":"PROJ-45 Preserve the redirect","url":"https://github.com/acme/other/pull/21","state":"OPEN","isDraft":false,"author":{{"login":"ada"}},"headRefName":"fix-redirect","baseRefName":"main","updatedAt":"2026-12-01T00:00:00Z"}},
 {{"number":22,"title":"Polish the help text","url":"https://github.com/acme/other/pull/22","state":"OPEN","isDraft":false,"author":{{"login":"ada"}},"headRefName":"help-text","baseRefName":"main","updatedAt":"2026-12-01T00:00:00Z"}}]
PRS
    ;;
  pr)
    test "$3" = github.com/acme/other || exit 92
    case "$2" in
      21) printf '%s\n' '{{"number":21,"title":"PROJ-45 Preserve the redirect","headRefName":"fix-redirect","body":"Retain the destination."}}' ;;
      22) printf '%s\n' '{{"number":22,"title":"Polish the help text","headRefName":"help-text","body":"Explain the return path."}}' ;;
      *) exit 93 ;;
    esac
    ;;
  *) exit 94 ;;
esac
"#,
        ),
    );
    let workitem = json!({"key":"PROJ-45","fields":{
        "summary":"Fix the login redirect",
        "status":{"name":"In Progress","statusCategory":{"key":"indeterminate"}},
        "updated":"2026-12-01T00:00:00Z",
        "description":{"type":"doc","version":1,"content":[
            {"type":"paragraph","content":[{"type":"text","text":"Keep the return path after signing in"}]}
        ]}
    }});
    write_executable(
        &acli,
        &format!(
            r#"#!/bin/sh
set -eu
case "$1" in
  search)
    case "$2" in 'project = "PROJ" AND '*) ;; *) exit 91 ;; esac
    printf '%s\n' '[{workitem}]'
    ;;
  auth) printf '%s\n' 'Authenticated' ;;
  workitem)
    test "$2" = PROJ-45 || exit 92
    printf '%s\n' "$2" >> "$HOME/jira-lookups"
    printf '%s\n' '{workitem}'
    ;;
  *) exit 93 ;;
esac
"#,
        ),
    );

    let number = json!({"type":"integer","min":1,"max":2147483647});
    let repo = json!({"type":"string","pattern":"github\\.com/acme/other"});
    let limit = json!({"type":"integer","min":1,"max":200});
    let mut config = json!({"version":1,"cli":[
        {"label":"github-issues","program":gh,"args":["issues","{limit}"],
         "slots":{"limit":limit},"output":"json","timeout_ms":5000,"ttl_ms":0},
        {"label":"github-issue-detail","program":gh,"args":["issue","{number}","{repo}"],
         "slots":{"number":number,"repo":repo},"output":"json","timeout_ms":5000,"ttl_ms":0},
        {"label":"github-prs","program":gh,"args":["prs","{limit}"],
         "slots":{"limit":limit},"output":"json","timeout_ms":5000,"ttl_ms":0},
        {"label":"jira-pr-view","program":gh,"args":["pr","{number}","{repo}"],
         "slots":{"number":number,"repo":repo},"output":"json","timeout_ms":5000,"ttl_ms":0},
        {"label":"jira-issues","program":acli,"args":["search","{jql}","{limit}"],
         "slots":{"jql":{"type":"string","pattern":".{1,512}"},"limit":{"type":"integer","min":1,"max":50}},
         "output":"json","timeout_ms":5000,"ttl_ms":0},
        {"label":"jira-auth-status","program":acli,"args":["auth"],
         "output":"text","timeout_ms":5000,"ttl_ms":0},
        {"label":"jira-issue-detail","program":acli,"args":["workitem","{key}"],
         "slots":{"key":{"type":"string","pattern":"[A-Z]{2,10}-[1-9][0-9]*"}},
         "output":"json","timeout_ms":5000,"ttl_ms":0,"not_found":{"status":1,"check":"jira-auth-status"}}
    ],"mcp":{"servers":[{
        "label":"linear","transport":"http","url":"https://linear.invalid/mcp","ttl_ms":0,
        "timeout_ms":8000
    }]}});
    let parsed = parse_host_settings(&config.to_string()).unwrap();
    let mut approvals = serde_json::Map::new();
    for entry in config["cli"].as_array().unwrap() {
        let label = entry["label"].as_str().unwrap();
        approvals.insert(
            label.to_owned(),
            json!(parsed.entry(label).unwrap().definition_hash),
        );
    }
    config["approvals"] = Value::Object(approvals);
    config["mcp"]["approvals"]["linear"] = json!({
        "hash":parsed.mcp().server("linear").unwrap().definition_hash,
        "tools":["list_issues","get_issue","list_comments"]
    });
    Arc::new(SourceBroker::new(SourceParts {
        settings: Arc::new(FixedSettings::loaded(&config.to_string())),
        runner: Arc::new(D2CliRunner {
            cli: CliRunner::new(Some(scratch.path().to_owned())),
            scratch,
        }),
        mcp_runner,
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(1_800_000_000_000)),
    }))
}

type D2Reply = Result<ScheduledLoaderRun, LoaderEngineError>;

struct D2LinearGate {
    entered: mpsc::SyncSender<()>,
    release: oneshot::Receiver<()>,
    exited: D2SourceExit,
}

struct D2SourceExit(mpsc::SyncSender<()>);

impl Drop for D2SourceExit {
    fn drop(&mut self) {
        let _ = self.0.try_send(());
    }
}

struct D2HeldLinear {
    stub: LinearStub,
    gate: Mutex<Option<D2LinearGate>>,
}

#[async_trait::async_trait]
impl McpRunner for D2HeldLinear {
    fn eligible(&self, approved: &ApprovedMcp) -> Result<(), McpFailure> {
        self.stub.eligible(approved)
    }

    async fn execute(&self, execution: McpExecution) -> Result<McpResult, McpFailure> {
        if execution.approved.tool().tool() != "get_issue" {
            return self.stub.execute(execution).await;
        }
        assert_eq!(execution.arguments.compact(), r#"{"id":"ENG-1"}"#);
        let D2LinearGate {
            entered,
            release,
            exited: _exited,
        } = self.gate.lock().unwrap().take().expect("one Linear lookup");
        let _ = entered.try_send(());
        match tokio::time::timeout(D2_GATE_WAIT, release).await {
            Ok(Ok(())) => self.stub.execute(execution).await,
            Ok(Err(_)) => Err(McpFailure::Cancelled),
            Err(_) => Err(McpFailure::Timeout),
        }
    }

    async fn retire(&self, server: &str, hash: &str) {
        self.stub.retire(server, hash).await;
    }

    async fn shutdown(&self) {
        self.stub.shutdown().await;
    }
}

struct D2ObservedLoader {
    engine: QuickJsLoaderEngine,
    older: mpsc::SyncSender<D2Reply>,
}

#[async_trait::async_trait]
impl LoaderEngine for D2ObservedLoader {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run(request).await
    }

    async fn run_in(
        &self,
        space: SpaceId,
        request: LoaderRequest,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run_in(space, request).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> D2Reply {
        let old_linear = request.loader.selection.as_ref().is_some_and(|selection| {
            selection.state.get("selected_issue") == Some(&d2_linear_ref())
                && request.loader.source == include_str!("../../../plugins/linear/issue-detail.js")
        });
        let reply = self.engine.run_scheduled(space, request, fence).await;
        if old_linear {
            let _ = self.older.try_send(reply.clone());
        }
        reply
    }
}

struct D2Overlap {
    release: Option<oneshot::Sender<()>>,
    entered: mpsc::Receiver<()>,
    exited: mpsc::Receiver<()>,
    older: mpsc::Receiver<D2Reply>,
}

impl Drop for D2Overlap {
    fn drop(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
struct D2Offer {
    announcement: ResultAnnouncement,
    kind_hash: String,
}

#[derive(Debug, PartialEq, Eq)]
struct D2Draw {
    panel: String,
    offer: D2Offer,
    body: Value,
}

impl D2Draw {
    fn d2_assert_detail(&self, expected: Option<(&Value, &str)>) {
        let records = self.body["records"].as_array().unwrap();
        if let Some((reference, body)) = expected {
            assert_eq!(records.len(), 1, "{}: {:?}", self.panel, self.body);
            assert_eq!(&records[0]["issue"]["ref"], reference, "{}", self.panel);
            assert_eq!(records[0]["body_markdown"], body, "{}", self.panel);
        } else {
            assert!(records.is_empty(), "{}: {:?}", self.panel, self.body);
        }
    }
}

struct D2Space {
    // On unwind, open the gate before closing the client or stopping the server and runtime.
    overlap: Option<D2Overlap>,
    client: WireClient,
    server: PanelServer,
    _runtime: tokio::runtime::Runtime,
    sources: Arc<ShortTempDir>,
    layout: LayoutNode,
    serial: u64,
    /// Set by the first settled `panels` list. Until then the daemon may answer with the
    /// documented `the space's panels are loading` placeholder; after it, never again.
    served: Cell<bool>,
}

#[track_caller]
fn d2_remaining(deadline: Instant) -> Duration {
    let left = deadline.saturating_duration_since(Instant::now());
    assert!(!left.is_zero(), "D2 deadline expired");
    left
}

impl D2Space {
    fn d2_start(panels: &[D2Panel], hold_linear: bool) -> Self {
        let scratch = Arc::new(ShortTempDir::new());
        let (entered, entry) = mpsc::sync_channel(1);
        let (exited, exit) = mpsc::sync_channel(1);
        let (release, gate) = oneshot::channel();
        let (older, reply) = mpsc::sync_channel(1);
        let mcp_runner: Arc<dyn McpRunner> = if hold_linear {
            Arc::new(D2HeldLinear {
                stub: LinearStub::default(),
                gate: Mutex::new(Some(D2LinearGate {
                    entered,
                    release: gate,
                    exited: D2SourceExit(exited),
                })),
            })
        } else {
            Arc::new(LinearStub::default())
        };
        let broker = d2_sources(Arc::clone(&scratch), mcp_runner);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .unwrap();
        let mcp = Arc::new(McpBroker::new(&broker));
        let loader = QuickJsLoaderEngine::start_with_mcp(
            EngineShape::loaders_with(LoaderLimits::default()),
            Arc::new(FakeWallClock::new(1_800_000_000_000)),
            broker,
            mcp,
            runtime.handle().clone(),
        );
        let loader_engine: Arc<dyn LoaderEngine> = if hold_linear {
            Arc::new(D2ObservedLoader {
                engine: loader,
                older,
            })
        } else {
            Arc::new(loader)
        };
        let trust = Arc::new(FixedHostTrust::new());
        for provider in ["github", "jira", "linear"] {
            if panels
                .iter()
                .any(|panel| panel.reference.starts_with(provider))
            {
                install(&trust, provider);
            }
        }
        let server = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust),
            loader_engine: Some(loader_engine),
            ..Default::default()
        });
        let space = &server.space;
        // Seed the persisted fixture before the watch; its first evaluation reads these inputs.
        for panel in panels {
            server.store.write_quiet(
                space,
                &format!("panels/{}/panel.json", panel.id),
                json!({"version":1,"plugin":panel.reference})
                    .to_string()
                    .into_bytes(),
            );
        }
        server.store.write_quiet(
            space,
            "settings.json",
            json!({"version":1,"settings":{
                "jira.project":"PROJ","jira.site":"acme.atlassian.net",
                "linear.workspace":"acme","linear.team":"ENG"
            }})
            .to_string()
            .into_bytes(),
        );
        let layout = panels
            .iter()
            .map(|panel| LayoutNode::Tile {
                id: format!("tile-{}", panel.id),
                panels: vec![panel.id.to_owned()],
                active: Some(panel.id.to_owned()),
            })
            .reduce(|a, b| LayoutNode::Split {
                dir: SplitDirection::H,
                ratio: Ratio::try_from(0.5).unwrap(),
                a: Box::new(a),
                b: Box::new(b),
            })
            .unwrap();
        server.store.write_quiet(
            space,
            "layout.json",
            json!({"version":1,"root":layout}).to_string().into_bytes(),
        );
        let terminal = server.spawn_terminal();
        server.wait_terminal_in_space(&terminal, space);
        let (client, _) = WireClient::open(&server.socket);
        let mut test = Self {
            overlap: hold_linear.then_some(D2Overlap {
                release: Some(release),
                entered: entry,
                exited: exit,
                older: reply,
            }),
            client,
            server,
            _runtime: runtime,
            sources: scratch,
            layout,
            serial: 0,
            served: Cell::new(false),
        };
        let deadline = Instant::now() + ANSWER_WAIT;
        let first = test.d2_watch(deadline);
        let ready = test.d2_until_panels(first, deadline, |snapshot| {
            panels.iter().all(|panel| {
                snapshot.panels.iter().any(|summary| {
                    summary.id == panel.id
                        && summary.plugin.as_ref().is_some_and(|plugin| {
                            plugin.reference == panel.reference
                                && plugin.manifest_hash.is_some()
                                && plugin
                                    .kind
                                    .as_ref()
                                    .is_some_and(|kind| kind.id == panel.kind)
                        })
                })
            })
        });
        for panel in panels {
            let hash = ready
                .panels
                .iter()
                .find(|entry| entry.id == panel.id)
                .and_then(|entry| entry.plugin.as_ref()?.manifest_hash.as_deref())
                .expect("the watched panel published its manifest");
            test.d2_approve(panel.id, hash);
        }
        let deadline = Instant::now() + ANSWER_WAIT;
        let first = test.d2_watch(deadline);
        test.d2_until_panels(first, deadline, |snapshot| {
            panels
                .iter()
                .filter(|panel| panel.kind == D2_JIRA_DETAIL.kind)
                .all(|panel| {
                    let Some(summary) = snapshot.panels.iter().find(|shown| shown.id == panel.id)
                    else {
                        return false;
                    };
                    assert_ne!(summary.state, PanelState::Failed, "{summary:?}");
                    let plugin = summary.plugin.as_ref().unwrap();
                    assert!(
                        plugin.announcement.is_none(),
                        "draw before a gesture: {summary:?}"
                    );
                    plugin.selection_empty
                })
        });
        test
    }

    fn d2_request(&mut self) -> RequestId {
        self.serial += 1;
        RequestId(self.serial)
    }

    #[track_caller]
    fn d2_answer<T>(
        &self,
        deadline: Instant,
        mut take: impl FnMut(DaemonMessage) -> Option<T>,
    ) -> T {
        receive(
            &self.client,
            d2_remaining(deadline),
            |message| match message {
                DaemonMessage::DetailModalState(state) if !state.views.is_empty() => {
                    panic!("a placed selection opened a private view: {state:?}")
                }
                message => take(message),
            },
        )
    }

    fn d2_watch(&mut self, deadline: Instant) -> Panels {
        let request = self.d2_request();
        let space = self.server.space.0.clone();
        self.client.send(&ClientMessage::WatchLayout(WatchLayout {
            request,
            space: space.clone(),
        }));
        self.d2_answer(deadline, |message| match message {
            DaemonMessage::Layout(reply) if reply.request == Some(request) => {
                assert_eq!(reply.layout.space, space);
                assert_eq!(reply.layout.error, None);
                assert_eq!(reply.layout.tabs[0].root, self.layout);
                Some(())
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        self.d2_answer(deadline, |message| match message {
            DaemonMessage::Panels(panels) if panels.request == Some(request) => {
                assert_eq!(panels.space, space);
                Some(panels)
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{error:?}")
            }
            _ => None,
        })
    }

    fn d2_until_panels(
        &self,
        first: Panels,
        deadline: Instant,
        ready: impl Fn(&Panels) -> bool,
    ) -> Panels {
        let check = |panels: &Panels| {
            // A watch can be answered, and pushed to, with the loading placeholder before the
            // space's selection has loaded and any announcement is built (SPEC.md, Selection
            // contract, Initial load). Only the settled list that follows it counts.
            if panels.error.as_deref() == Some(PANELS_LOADING) && !self.served.get() {
                return false;
            }
            self.served.set(true);
            assert_eq!(panels.error, None);
            assert!(panels.skipped.is_empty(), "{:?}", panels.skipped);
            ready(panels)
        };
        if check(&first) {
            return first;
        }
        self.d2_answer(deadline, |message| match message {
            DaemonMessage::Panels(panels)
                if panels.request.is_none() && panels.space == self.server.space.0 =>
            {
                check(&panels).then_some(panels)
            }
            _ => None,
        })
    }

    fn d2_approve(&mut self, panel: &str, hash: &str) {
        let deadline = Instant::now() + ANSWER_WAIT;
        let space = self.server.space.0.clone();
        let request = self.d2_request();
        self.client
            .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                request,
                space: space.clone(),
                panel: panel.to_owned(),
            }));
        let manifest = self.d2_answer(deadline, |message| match message {
            DaemonMessage::ExecutionManifest(reply) if reply.request == request => Some(reply),
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{panel}: {error:?}")
            }
            _ => None,
        });
        assert_eq!(manifest.space, space);
        assert_eq!(manifest.panel, panel);
        assert_eq!(manifest.manifest_hash, hash);
        assert!(
            !manifest.approved,
            "{panel} must need separate execution approval"
        );
        let request = self.d2_request();
        self.client.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request,
            space: space.clone(),
            panel: panel.to_owned(),
            manifest_hash: manifest.manifest_hash.clone(),
        }));
        self.d2_answer(deadline, |message| match message {
            DaemonMessage::PanelApproved(reply) if reply.request == request => {
                assert_eq!(reply.space, space);
                assert_eq!(reply.panel, panel);
                assert_eq!(reply.manifest_hash, manifest.manifest_hash);
                Some(())
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{error:?}")
            }
            _ => None,
        });
    }

    fn d2_offer(panels: &Panels, panel: D2Panel, after: &[D2Draw]) -> Option<D2Offer> {
        let summary = panels.panels.iter().find(|entry| entry.id == panel.id)?;
        assert_ne!(summary.state, PanelState::Failed, "{summary:?}");
        let plugin = summary.plugin.as_ref()?;
        let kind = plugin.kind.as_ref()?;
        let announcement = plugin.announcement.as_ref()?;
        if announcement.mark != ResultMark::Current
            || after.iter().any(|draw| {
                draw.panel == panel.id
                    && announcement.result_id == draw.offer.announcement.result_id
            })
        {
            return None;
        }
        assert_eq!(summary.state, PanelState::Validated, "{summary:?}");
        assert_eq!(summary.lifetime, PanelLifetime::Persistent);
        assert_eq!(summary.error, None);
        assert_eq!(plugin.reference, panel.reference);
        assert_eq!(kind.id, panel.kind);
        assert!(!plugin.selection_empty, "{summary:?}");
        assert_eq!(announcement.record_type, panel.record_type);
        assert_eq!(announcement.errors, 0, "{summary:?}");
        assert!(!announcement.records_capped, "{summary:?}");
        assert!(announcement.later_pages.is_empty(), "{summary:?}");
        if panel.kind == D2_JIRA_DETAIL.kind {
            assert!(announcement.fresh_publication, "{summary:?}");
            assert_eq!(
                announcement.target_generation,
                Some(announcement.generation)
            );
            if let Some(draw) = after.iter().find(|draw| draw.panel == panel.id) {
                assert!(announcement.generation > draw.offer.announcement.generation);
            }
        }
        Some(D2Offer {
            announcement: announcement.clone(),
            kind_hash: kind.hash.clone(),
        })
    }

    fn d2_draws(&mut self, panels: &[D2Panel], after: &[D2Draw], deadline: Instant) -> Vec<D2Draw> {
        let first = self.d2_watch(deadline);
        let snapshot = self.d2_until_panels(first, deadline, |snapshot| {
            panels
                .iter()
                .all(|panel| Self::d2_offer(snapshot, *panel, after).is_some())
        });
        panels
            .iter()
            .map(|panel| {
                let offer = Self::d2_offer(&snapshot, *panel, after).unwrap();
                self.d2_pull(*panel, offer, deadline)
            })
            .collect()
    }

    fn d2_pull(&mut self, panel: D2Panel, offer: D2Offer, deadline: Instant) -> D2Draw {
        let request = self.d2_request();
        let space = self.server.space.0.clone();
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: space.clone(),
                panel: panel.id.to_owned(),
                result_id: offer.announcement.result_id,
            }));
        let body: Value = self.d2_answer(deadline, |message| match message {
            DaemonMessage::PanelResult(reply) if reply.request == request => {
                assert_eq!(reply.space, space);
                assert_eq!(reply.panel, panel.id);
                assert_eq!(reply.result_id, offer.announcement.result_id);
                assert_eq!(reply.descriptor_hash, offer.announcement.descriptor_hash);
                assert_eq!(reply.kind_hash.as_deref(), Some(offer.kind_hash.as_str()));
                assert_eq!(
                    reply.descriptor,
                    ResultDescriptor {
                        record_type: panel.record_type.to_owned(),
                        columns: None,
                        x_axis: None,
                        y_axis: None,
                    }
                );
                assert_eq!((reply.appended, reply.lines_dropped), (0, 0));
                Some(serde_json::from_str(reply.result.as_str()).unwrap())
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{error:?}")
            }
            _ => None,
        });
        assert_eq!(body["type"], panel.record_type);
        assert_eq!(
            body["records"].as_array().unwrap().len() as u64,
            offer.announcement.records
        );
        assert!(body.get("errors").is_none_or(|errors| *errors == json!([])));
        D2Draw {
            panel: panel.id.to_owned(),
            offer,
            body,
        }
    }

    fn d2_select(
        &mut self,
        list: &D2Draw,
        key: &str,
        index: u16,
        value: &Value,
        deadline: Instant,
    ) {
        assert_eq!(list.body["records"][usize::from(index)]["ref"], *value);
        let request = self.d2_request();
        let space = self.server.space.0.clone();
        let first = &list.offer.announcement;
        assert_eq!(first.mark, ResultMark::Current);
        self.client
            .send(&ClientMessage::SelectDetailRow(SelectDetailRow::new(
                request,
                space.clone(),
                key.to_owned(),
                SelectionJson::new(value.to_string()).unwrap(),
                list.panel.clone(),
                first.result_id,
                first.result_id,
                index,
                first.target_generation,
            )));
        self.d2_answer(deadline, |message| match message {
            DaemonMessage::DetailRowSelected(reply) if reply.request == request => {
                assert_eq!(reply.space, space);
                assert_eq!(reply.key, key);
                let DetailRowSelectedOutcome::Applied {
                    detail_outcome: DetailOutcome::Pinned,
                    value: applied,
                } = reply.outcome
                else {
                    panic!(
                        "{} row {index} was not applied and pinned: {:?}",
                        list.panel, reply.outcome
                    );
                };
                assert_eq!(
                    serde_json::from_str::<Value>(applied.as_str()).unwrap(),
                    *value
                );
                Some(())
            }
            DaemonMessage::Error(error) if error.request == Some(request) => {
                panic!("{error:?}")
            }
            _ => None,
        });
    }

    fn d2_issue(&mut self, list: D2Panel, value: &Value, deadline: Instant) {
        let mut draws = self.d2_draws(&[list], &[], deadline);
        self.d2_select(&draws.remove(0), "selected_issue", 0, value, deadline);
    }

    fn d2_jira_lookups(&self) -> String {
        std::fs::read_to_string(self.sources.path().join("jira-lookups")).unwrap()
    }
}

#[test]
fn d2_issue_rows_share_selected_issue() {
    let mut space = D2Space::d2_start(&D2_ISSUE_PANELS, false);
    let fixtures = d2_fixtures();
    let jira_body = fixtures["jira_detail"]["records"][0]["body_markdown"]
        .as_str()
        .unwrap();
    let mut previous = Vec::new();
    for (list, detail, reference, body) in [
        (
            D2_GITHUB_LIST,
            D2_GITHUB_DETAIL,
            github_ref(7),
            D2_GITHUB_BODY,
        ),
        (D2_JIRA_LIST, D2_JIRA_DETAIL, d2_jira_ref(), jira_body),
        (
            D2_LINEAR_LIST,
            D2_LINEAR_DETAIL,
            d2_linear_ref(),
            D2_LINEAR_BODY,
        ),
    ] {
        space.d2_issue(list, &reference, Instant::now() + ANSWER_WAIT);
        let current = space.d2_draws(&D2_DETAILS, &previous, Instant::now() + ANSWER_WAIT);
        for draw in &current {
            draw.d2_assert_detail((draw.panel == detail.id).then_some((&reference, body)));
        }
        previous = current;
    }
}

#[test]
fn d2_pr_rows_replace_placed_jira_with_successful_empty() {
    let fixtures = d2_fixtures();
    let mut space = D2Space::d2_start(&[D2_PR_LIST, D2_JIRA_DETAIL], false);
    let mut previous = Vec::new();
    for (index, expected) in [(0, "jira_detail"), (1, "jira_empty")] {
        let deadline = Instant::now() + ANSWER_WAIT;
        let list = space.d2_draws(&[D2_PR_LIST], &[], deadline).remove(0);
        assert_eq!(list.body, fixtures["pr_list"]);
        let value = github_ref(21 + u32::from(index));
        space.d2_select(&list, "selected_pr", index, &value, deadline);
        let current = space.d2_draws(&[D2_JIRA_DETAIL], &previous, deadline);
        assert_eq!(current[0].body, fixtures[expected]);
        assert_eq!(space.d2_jira_lookups(), "PROJ-45\n");
        previous = current;
    }
}

#[test]
fn d2_linear_jira_loads_overlap_and_later_selection_wins() {
    let mut space = D2Space::d2_start(&D2_ISSUE_PANELS, true);
    let deadline = Instant::now() + D2_OVERLAP_WAIT;
    space.d2_issue(D2_LINEAR_LIST, &d2_linear_ref(), deadline);
    space
        .overlap
        .as_ref()
        .unwrap()
        .entered
        .recv_timeout(d2_remaining(deadline))
        .expect("the earlier get_issue must enter the local Linear source");
    let earlier = space.d2_draws(&[D2_GITHUB_DETAIL, D2_JIRA_DETAIL], &[], deadline);
    for draw in &earlier {
        draw.d2_assert_detail(None);
    }
    assert!(!space.sources.path().join("jira-lookups").exists());

    space.d2_issue(D2_JIRA_LIST, &d2_jira_ref(), deadline);
    let current = space.d2_draws(&D2_DETAILS, &earlier, deadline);
    let fixtures = d2_fixtures();
    current[0].d2_assert_detail(None);
    assert_eq!(current[1].body, fixtures["jira_detail"]);
    current[2].d2_assert_detail(None);
    assert_eq!(
        space.d2_jira_lookups(),
        "PROJ-45\n",
        "the later acli lookup must have run"
    );

    let overlap = space.overlap.as_mut().unwrap();
    assert_eq!(
        overlap.exited.try_recv(),
        Err(mpsc::TryRecvError::Empty),
        "Linear source left its gate before Jira drew"
    );
    assert_eq!(
        overlap.older.try_recv(),
        Err(mpsc::TryRecvError::Empty),
        "the earlier loader already answered"
    );
    d2_remaining(deadline);
    let released = overlap.release.take().unwrap().send(()).is_ok();
    overlap
        .exited
        .recv_timeout(d2_remaining(deadline))
        .expect("Linear must leave the gate");
    match overlap
        .older
        .recv_timeout(d2_remaining(deadline))
        .expect("earlier scheduled loader disposition")
    {
        Ok(reply) => {
            assert!(
                released,
                "Linear returned successfully without the test release"
            );
            let (run, view) = reply.into_parts();
            assert!(matches!(view, ScheduledViewOutcome::Checked(_)), "{view:?}");
            let LoaderOutput::Returned(text) = run.output else {
                panic!(
                    "the earlier Linear loader did not return a result: {:?}",
                    run.output
                );
            };
            let body: Value = serde_json::from_str(&text).unwrap();
            assert_eq!(body["type"], D2_LINEAR_DETAIL.record_type);
            assert!(body.get("errors").is_none_or(|errors| *errors == json!([])));
            assert_eq!(body["records"].as_array().unwrap().len(), 1);
            assert_eq!(body["records"][0]["issue"]["ref"], d2_linear_ref());
            assert_eq!(body["records"][0]["body_markdown"], D2_LINEAR_BODY);
        }
        Err(LoaderEngineError::Cancelled) => {}
        Err(error) => panic!("unexpected earlier loader disposition: {error:?}"),
    }

    // The observer sees the adapter handoff, not scheduler admission. The held-ticket
    // companion submits a known successful reply to the scheduler itself.
    let after_release = space.d2_draws(&D2_DETAILS, &[], deadline);
    assert_eq!(after_release, current);
}

#[test]
fn d2_mounted_pr_fixtures_pass_daemon_validation() {
    let fixtures = d2_fixtures();
    let registry = RecordTypeRegistry::shipped().unwrap();
    let kinds = KindRegistry::with_built_ins().unwrap();
    for (name, panel, count) in [
        ("pr_list", D2_PR_LIST, 2),
        ("jira_detail", D2_JIRA_DETAIL, 1),
        ("jira_empty", D2_JIRA_DETAIL, 0),
    ] {
        let kind = kinds.resolve(&KindId::parse(panel.kind).unwrap()).unwrap();
        let (plugin, _) = panel.reference.split_once('@').unwrap();
        let RunDescriptor::Registry(descriptor) = kind_descriptor(plugin, &kind) else {
            panic!("{} must use the shipped registry", panel.kind);
        };
        let run = HeldLoaderEngine::returned(&fixtures[name].to_string(), 1_800_000_000_000);
        let report = finish_run(registry, &descriptor, &run);
        let RunReport::Valid(valid) = report else {
            panic!("{name}: {report:?}");
        };
        assert_eq!(valid.outcome(), ResultOutcome::Complete, "{name}");
        assert_eq!(valid.records.len(), count, "{name}");
        assert!(valid.errors.is_empty(), "{name}: {:?}", valid.errors);
        assert_eq!(
            valid.page,
            (name == "pr_list").then(|| json!({"next_cursor":null,"truncated":false})),
            "{name}"
        );
    }
}

/// #425: a private View whose first run failed is retried once per failure shown: a duplicate
/// behind the held retry is ignored, a retry of the first failure can't rerun a second one, and
/// once a result is offered a retry naming none is ignored too.
#[test]
fn a_private_retry_is_single_use_while_its_run_is_held() {
    let mut draw = Draw::open(
        "github",
        "github@2/issues",
        json!({}),
        json!({}),
        github_ref(7),
        false,
    );
    let space = draw.server.space.0.clone();
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let panel = opened.views[0].panel.clone();
    let shown = manifest(&mut draw.owner, &space, &panel, 4);
    let slot = draw.engine.runs();
    approve(&mut draw.owner, &space, &panel, shown.manifest_hash, 5);
    assert!(draw.engine.wait_for_runs(slot + 1));
    let fail = |draw: &Draw, run: usize, summary: &str| {
        draw.engine.finish(
            run,
            Ok(LoaderRun {
                output: LoaderOutput::Failed(combined::ports::LoaderFailure {
                    code: combined::ports::RunErrorCode::LoaderError,
                    summary: summary.to_owned(),
                    loader_message: None,
                }),
                trace: combined::ports::Trace::new(),
                finished_ms: 1_800_000_000_000,
                stream: None,
            }),
        );
        let failed = snapshot(&draw.owner, 3, |state| {
            state.views.first().is_some_and(|view| {
                view.state == PanelState::Failed
                    && view.plugin.announcement.is_none()
                    && view
                        .error
                        .as_ref()
                        .is_some_and(|error| error.message.contains(summary))
            })
        });
        failed.views[0]
            .plugin
            .failed_generation
            .expect("a failed private View names its failed run")
    };
    let first = fail(&draw, slot, "gh timed out");

    let ask = |draw: &mut Draw, request: u64, failed_generation: u64| {
        draw.owner
            .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(request),
                space: space.clone(),
                panel: panel.clone(),
                result_id: None,
                revision: None,
                target_generation: Some(failed_generation),
                provenance: PanelRefreshProvenance::Gesture,
            }));
        receive(&draw.owner, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelRefreshRequested(reply) if reply.request == RequestId(request) => {
                Some(reply.outcome)
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                panic!("{error:?}")
            }
            _ => None,
        })
    };
    assert_eq!(
        ask(&mut draw, 9, first + 1),
        PanelRefreshRequestedOutcome::Ignored
    );
    assert_eq!(
        ask(&mut draw, 10, first),
        PanelRefreshRequestedOutcome::Admitted
    );
    assert!(draw.engine.wait_for_runs(slot + 2));
    assert_eq!(
        ask(&mut draw, 11, first),
        PanelRefreshRequestedOutcome::Ignored
    );
    assert_eq!(
        draw.engine.runs(),
        slot + 2,
        "the duplicate started nothing"
    );

    let second = fail(&draw, slot + 1, "gh timed out again");
    assert_ne!(second, first);
    assert_eq!(
        ask(&mut draw, 12, first),
        PanelRefreshRequestedOutcome::Ignored,
        "a retry of the first failure can't rerun the second"
    );
    assert_eq!(draw.engine.runs(), slot + 2);
    assert_eq!(
        ask(&mut draw, 13, second),
        PanelRefreshRequestedOutcome::Admitted
    );
    assert!(draw.engine.wait_for_runs(slot + 3));

    held_result(
        &draw.engine,
        slot + 2,
        linked_record(&draw.value, false, json!([]), json!([])),
    );
    snapshot(&draw.owner, 3, |state| {
        state
            .views
            .first()
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    assert_eq!(
        ask(&mut draw, 14, second),
        PanelRefreshRequestedOutcome::Ignored
    );
    assert_eq!(draw.engine.runs(), slot + 3);
}

/// Sends every approval before it reads an answer, as the popup's one Approve does.
fn approve_at_once(
    draw: &mut Draw,
    asked: &[(u64, &str, &str)],
) -> BTreeMap<u64, Option<ErrorCode>> {
    for (id, panel, hash) in asked {
        draw.owner.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request: RequestId(*id),
            space: draw.server.space.0.clone(),
            panel: (*panel).to_owned(),
            manifest_hash: (*hash).to_owned(),
        }));
    }
    let mut answers = BTreeMap::new();
    receive(&draw.owner, ANSWER_WAIT, |message| {
        match message {
            DaemonMessage::PanelApproved(reply) => {
                answers.insert(reply.request.0, None);
            }
            DaemonMessage::Error(error) => {
                answers.insert(error.request.unwrap().0, Some(error.code));
            }
            _ => {}
        }
        (answers.len() == asked.len()).then_some(())
    });
    answers
}

#[test]
fn the_three_views_of_a_popup_are_approved_at_once_and_one_that_changed_is_refused_alone() {
    let stale = "0".repeat(64);
    for changed in [None, Some(1)] {
        let mut draw = Draw::open(
            "github",
            "github@2/pull-requests",
            json!({}),
            json!({}),
            github_ref(7),
            true,
        );
        let space = draw.server.space.0.clone();
        draw.row(3, 0);
        assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
        let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
        let handles: Vec<_> = opened.views.iter().map(|view| view.panel.clone()).collect();
        let hashes: Vec<_> = (10..)
            .zip(&handles)
            .map(|(id, panel)| manifest(&mut draw.owner, &space, panel, id).manifest_hash)
            .collect();
        let slot = draw.engine.runs();
        let asked: Vec<_> = (0..3)
            .map(|at| {
                let hash = if changed == Some(at) {
                    &stale
                } else {
                    &hashes[at]
                };
                (20 + at as u64, handles[at].as_str(), hash.as_str())
            })
            .collect();
        let answers = approve_at_once(&mut draw, &asked);
        for (id, answer) in answers {
            let refused = changed.map(|at| 20 + at as u64) == Some(id);
            assert_eq!(
                answer,
                refused.then_some(ErrorCode::ManifestChanged),
                "{id}"
            );
        }
        let runs = if changed.is_some() { 2 } else { 3 };
        assert!(
            draw.engine.wait_for_runs(slot + runs),
            "each approved view runs"
        );
    }
}

/// Adds a detail panel to the tile `t-1`, in the later layout tab `lt-1`.
fn place_in_later_tab(draw: &mut Draw, panel: &str, plugin: &str, request: u64) {
    let space = draw.server.space.0.clone();
    draw.server.store.write_outside(
        &draw.server.space,
        &format!("panels/{panel}/panel.json"),
        json!({"version":1,"plugin":plugin})
            .to_string()
            .into_bytes(),
    );
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels)
            if panels.panels.iter().any(|item| {
                item.id == panel
                    && item
                        .plugin
                        .as_ref()
                        .is_some_and(|plugin| plugin.manifest_hash.is_some())
            }) =>
        {
            Some(())
        }
        _ => None,
    });
    draw.owner.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(request),
        space,
        base_layout_revision: draw.layout.layout_revision,
        ops: vec![LayoutOp::AddPanel {
            panel: panel.to_owned(),
            tile: Some("t-1".to_owned()),
        }],
    }));
    draw.layout = receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::Layout(reply) if reply.request == Some(RequestId(request)) => {
            Some(reply.layout)
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
            panic!("{error:?}")
        }
        _ => None,
    });
}

/// A pull request list with a checks panel in the later tab. Both tabs are on
/// disk before the daemon starts, so no write of its own is being read back at
/// a gesture.
fn draw_beside_a_later_follower() -> Draw {
    let trust = Arc::new(FixedHostTrust::new());
    install(&trust, "github");
    Draw::with_tabs(
        trust,
        "github@2/pull-requests",
        json!({}),
        json!({}),
        &[github_ref(7)],
        true,
        None,
        Some(("checks", "github@2/checks")),
    )
}

fn diff_page(path: &str, cursor: Option<&str>) -> Value {
    json!({
        "type":"combine/diff@1", "records":[{
            "path":path, "status":"Added", "binary":false, "additions":1, "deletions":0,
            "patch":"@@ -0,0 +1 @@\n+text\n", "truncated":false
        }], "page":{"next_cursor":cursor,"truncated":false}
    })
}

/// Approves the popup's Diff view and draws its first page. Returns that run's slot.
fn approve_the_diff(draw: &mut Draw, activation: u64, handle: &str) -> usize {
    let space = draw.server.space.0.clone();
    let shown = manifest(&mut draw.owner, &space, handle, 30);
    let slot = draw.engine.runs();
    approve(&mut draw.owner, &space, handle, shown.manifest_hash, 31);
    assert!(draw.engine.wait_for_runs(slot + 1));
    held_result(&draw.engine, slot, diff_page("a.txt", Some("second")));
    snapshot(&draw.owner, activation, |state| {
        state
            .views
            .get(2)
            .is_some_and(|view| view.plugin.announcement.is_some())
    });
    slot
}

/// Asks for the Diff view's second page, after the first ran in `slot`.
fn page_the_diff(draw: &mut Draw, handle: &str, slot: usize) {
    let space = draw.server.space.0.clone();
    draw.owner.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(32),
        space,
        panel: handle.to_owned(),
        cursor: "second".to_owned(),
    }));
    assert!(draw.engine.wait_for_runs(slot + 2));
    held_result(&draw.engine, slot + 1, diff_page("second.txt", None));
    receive(&draw.owner, ANSWER_WAIT, |message| match message {
        DaemonMessage::PageRequested(reply) if reply.request == RequestId(32) => {
            assert!(
                matches!(reply.outcome, PageRequestedOutcome::Published { .. }),
                "{reply:?}"
            );
            Some(())
        }
        DaemonMessage::Error(error) if error.request == Some(RequestId(32)) => panic!("{error:?}"),
        _ => None,
    });
}

#[test]
fn a_hidden_tabs_detail_panel_lets_a_row_open_and_page_the_popup() {
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("main");
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let handle = &opened.views[2].panel;
    let slot = approve_the_diff(&mut draw, 3, handle);
    page_the_diff(&mut draw, handle, slot);
}

#[test]
fn a_hidden_tabs_detail_panel_lets_a_related_link_open_and_page_the_popup() {
    // A pull request link: the checks panel in the later tab is its follower, and
    // the list is what makes the space agree on `selected_pr`.
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("main");
    let body = linked_record(
        &draw.value,
        true,
        json!([link("pull_request", github_ref(9))]),
        json!([]),
    );
    let source = publish_private_source(&mut draw, body);
    let space = draw.server.space.0.clone();
    let mut request = source.locator(&space, 20, RelatedDetailList::Detail, 0);
    request.layout_tab = Some("main".to_owned());
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(request));
    assert_eq!(
        related_receipt(&draw.owner, 20, "selected_pr", &github_ref(9)),
        DetailOutcome::Opened
    );
    let opened = snapshot(&draw.owner, 20, |state| !state.views.is_empty());
    let handle = &opened.views[2].panel;
    let slot = approve_the_diff(&mut draw, 20, handle);
    page_the_diff(&mut draw, handle, slot);
}

#[test]
fn a_detail_panel_in_the_shown_later_tab_takes_the_row() {
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("lt-1");
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Pinned);
}

#[test]
fn a_detail_panel_placed_in_the_named_tab_closes_the_popup() {
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("main");
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    place_detail(
        &mut draw,
        "detail",
        "github@2/pr-detail",
        json!({}),
        "list",
        41,
    );
    snapshot(&draw.owner, 3, |state| state.views.is_empty());
}

#[test]
fn a_detail_panel_in_the_shown_later_tab_takes_a_related_link() {
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("main");
    let body = linked_record(
        &draw.value,
        true,
        json!([link("pull_request", github_ref(9))]),
        json!([]),
    );
    let source = publish_private_source(&mut draw, body);
    let mut request = source.locator(&draw.server.space.0, 20, RelatedDetailList::Detail, 0);
    request.layout_tab = Some("lt-1".to_owned());
    draw.owner
        .send(&ClientMessage::SelectRelatedDetail(request));
    assert_eq!(
        related_receipt(&draw.owner, 20, "selected_pr", &github_ref(9)),
        DetailOutcome::Pinned
    );
}

#[test]
fn a_popup_stays_when_another_layout_tab_changes() {
    let mut draw = draw_beside_a_later_follower();
    draw.tab = Some("main");
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let handle = &opened.views[2].panel;
    // Approved first: the change's write is read back, and an approval is
    // refused until it has been. A page request is held until then.
    let slot = approve_the_diff(&mut draw, 3, handle);
    place_in_later_tab(&mut draw, "detail", "github@2/pr-detail", 41);
    page_the_diff(&mut draw, handle, slot);
}

#[test]
fn a_row_that_names_no_tab_counts_every_tab_and_an_unknown_tab_holds_none() {
    let mut draw = draw_beside_a_later_follower();
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Pinned);
    draw.tab = Some("lt-gone");
    draw.row(4, 0);
    assert_eq!(outcome(&draw.owner, 4), DetailOutcome::Opened);
}

/// The list with a detail panel behind it in the same tile, which each window shows or not. It
/// is a Checks panel: a Pull request detail one would share its approval, and so its runs, with the
/// popup's first View.
fn draw_with_a_detail_panel_behind_the_list() -> Draw {
    let mut draw = Draw::open(
        "github",
        "github@2/pull-requests",
        json!({}),
        json!({}),
        github_ref(7),
        true,
    );
    place_detail(
        &mut draw,
        "detail",
        "github@2/checks",
        json!({}),
        "list",
        41,
    );
    assert_inactive_tab(&draw.layout, "detail");
    draw.tab = Some("main");
    draw
}

#[test]
fn only_a_detail_panel_the_window_shows_takes_the_row() {
    let mut draw = draw_with_a_detail_panel_behind_the_list();
    for (id, tab, shown, expected) in [
        (3, "main", &["list", "detail"][..], DetailOutcome::Pinned),
        (4, "main", &["list"][..], DetailOutcome::Opened),
        (5, "main", &["list", "detail"][..], DetailOutcome::Pinned),
        (6, "main", &[][..], DetailOutcome::Opened),
        // Named, but in no tile of the layout tab the window shows.
        (7, "lt-1", &["list", "detail"][..], DetailOutcome::Opened),
    ] {
        draw.tab = Some(tab);
        draw.shown = Some(shown);
        draw.row(id, 0);
        assert_eq!(outcome(&draw.owner, id), expected, "{tab} {shown:?}");
    }
}

#[test]
fn a_detail_panel_behind_another_tab_still_follows_the_row_the_popup_shows() {
    let mut draw = draw_with_a_detail_panel_behind_the_list();
    let space = draw.server.space.0.clone();
    let shown = manifest(&mut draw.owner, &space, "detail", 50);
    approve(&mut draw.owner, &space, "detail", shown.manifest_hash, 51);
    let slot = draw.engine.runs();
    draw.shown = Some(&["list"]);
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    assert!(
        draw.engine.wait_for_runs(slot + 1),
        "the hidden panel runs for the row"
    );
}

#[test]
fn a_related_link_opens_the_popup_over_a_hidden_detail_panel_and_not_over_a_shown_one() {
    for (shown, expected) in [
        (&["list"][..], DetailOutcome::Opened),
        (&["list", "detail"][..], DetailOutcome::Pinned),
    ] {
        let mut draw = draw_with_a_detail_panel_behind_the_list();
        draw.shown = Some(&["list"]);
        let body = linked_record(
            &draw.value,
            true,
            json!([link("pull_request", github_ref(9))]),
            json!([]),
        );
        let source = publish_private_source(&mut draw, body);
        let mut request = source.locator(&draw.server.space.0, 20, RelatedDetailList::Detail, 0);
        request.layout_tab = Some("main".to_owned());
        request.shown_panels = Some(owned(shown));
        draw.owner
            .send(&ClientMessage::SelectRelatedDetail(request));
        assert_eq!(
            related_receipt(&draw.owner, 20, "selected_pr", &github_ref(9)),
            expected,
            "{shown:?}"
        );
    }
}

#[test]
fn two_windows_each_go_by_what_they_show_themselves() {
    let mut draw = draw_with_a_detail_panel_behind_the_list();
    let (mut other, _) = WireClient::open(&draw.server.socket);
    watch(&mut other, &draw.server.space.0, 1);
    source_panel(&other, |panel| panel.announcement.is_some());
    draw.shown = Some(&["list", "detail"]);
    let theirs = draw.row_message(3, 0, &draw.value);
    draw.shown = Some(&["list"]);
    draw.row(3, 0);
    other.send(&theirs);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    assert_eq!(outcome(&other, 3), DetailOutcome::Pinned);
    // And the other way round, with the first window's popup still open.
    snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    other.send(&draw.row_message(4, 0, &draw.value));
    assert_eq!(outcome(&other, 4), DetailOutcome::Opened);
    draw.shown = Some(&["list", "detail"]);
    draw.row(4, 0);
    assert_eq!(outcome(&draw.owner, 4), DetailOutcome::Pinned);
}

#[test]
fn a_popup_stays_when_a_panel_the_window_did_not_show_comes_and_ends_when_a_shown_one_follows() {
    for (shown, stays) in [(&["list"][..], true), (&["list", "detail"][..], false)] {
        let mut draw = draw_beside_a_later_follower();
        draw.tab = Some("main");
        draw.shown = Some(shown);
        draw.row(3, 0);
        assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
        let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
        let handle = opened.views[2].panel.clone();
        // Approved first, as in `a_popup_stays_when_another_layout_tab_changes`.
        let slot = approve_the_diff(&mut draw, 3, &handle);
        place_detail(
            &mut draw,
            "detail",
            "github@2/pr-detail",
            json!({}),
            "list",
            41,
        );
        if stays {
            page_the_diff(&mut draw, &handle, slot);
        } else {
            snapshot(&draw.owner, 3, |state| state.views.is_empty());
        }
    }
}

/// A plugin whose list opens one View of its own in the popup; `edit` changes its plugin.json.
fn install_inspector(trust: &FixedHostTrust, scope: Scope, edit: impl FnOnce(&mut Value)) {
    use combined::core::RecordType;
    let reference = &RecordTypeRegistry::shipped()
        .unwrap()
        .schema(RecordType::Issue)
        .json()["properties"]["ref"];
    let view = json!({"node":"table","columns":[{"label":"Title","cell":{"node":"text","value":"/title"}}]});
    let list = json!({"version":1,"title":"Issues","record":"combine/issue@1",
        "selection":{"sets":"selected_issue","value":"/ref","schema":reference},"view":view});
    let detail = json!({"version":1,"title":"Inspector","record":"combine/issue@1",
        "selection":{"reads":"selected_issue"},"view":view});
    let mut manifest = json!({
        "version":1,"name":"inspect","release":"1.0.0","kinds":["list","detail"],
        "detail_panels":[{"source":"list","targets":["detail"]}],
        "panels":{
            "list":{"title":"Issues","kind":"inspect@1/list","loader":"l.js"},
            "detail":{"title":"Inspector","kind":"inspect@1/detail","loader":"l.js"}}
    });
    edit(&mut manifest);
    trust.install(
        scope,
        &[
            ("plugin.json", &manifest.to_string()),
            ("kinds/list.json", &list.to_string()),
            ("kinds/detail.json", &detail.to_string()),
            ("l.js", "export default () => [];"),
        ],
    );
}

/// Gives the inspector's popup View a parameter that a space setting can fill.
fn read_a_setting(manifest: &mut Value) {
    manifest["panels"]["detail"]["params"] = json!({"type":"object","additionalProperties":false,
        "properties":{"team":{"type":"string","x-combine-setting":"inspect.team"}}});
}

/// A window on one space whose shown list opens the popup.
struct ListWindow {
    space: String,
    client: WireClient,
    first: ResultAnnouncement,
    request: u64,
}

/// The inspector's server, with windows on as many spaces as a test wants.
struct Spaces {
    server: PanelServer,
    engine: HeldLoaderEngine,
    trust: Arc<FixedHostTrust>,
}

impl Spaces {
    fn start() -> Spaces {
        Spaces::start_with(|_| {})
    }

    fn start_with(edit: impl FnOnce(&mut Value)) -> Spaces {
        let trust = Arc::new(FixedHostTrust::new());
        install_inspector(&trust, Scope::Host, edit);
        let engine = HeldLoaderEngine::new();
        let server = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..Default::default()
        });
        Spaces {
            server,
            engine,
            trust,
        }
    }

    /// The folder the space `name` has, made if it isn't there.
    fn folder(&self, name: &str) -> String {
        let folder = Path::new(&self.server.space.0).with_file_name(name);
        std::fs::create_dir_all(folder.join(".git")).unwrap();
        folder.to_str().unwrap().to_owned()
    }

    fn window(&self, name: &str, settings: Value) -> ListWindow {
        let space = self.folder(name);
        let id = SpaceId(space.clone());
        let write = |path: &str, value: Value| {
            self.server
                .store
                .write_outside(&id, path, value.to_string().into_bytes());
        };
        write(
            "panels/list/panel.json",
            json!({"version":1,"plugin":"inspect@1/list"}),
        );
        // The popup's own type as a panel of the layout, behind the list.
        write(
            "panels/placed/panel.json",
            json!({"version":1,"plugin":"inspect@1/detail"}),
        );
        write(
            "layout.json",
            json!({"version":1,"root":{"type":"tile","id":"main","panels":["list","placed"],"active":"list"}}),
        );
        write("settings.json", json!({"version":1,"settings":settings}));
        self.server.spawn_terminal_in(Path::new(&space));
        self.server.wait_listed(Path::new(&space));
        let (mut client, _) = WireClient::open(&self.server.socket);
        watch(&mut client, &space, 1);
        let slot = self.engine.runs();
        let list = source_panel(&client, |panel| panel.manifest_hash.is_some());
        approve(&mut client, &space, "list", list.manifest_hash.unwrap(), 2);
        self.lists_next(slot);
        let first = source_panel(&client, |panel| panel.announcement.is_some())
            .announcement
            .unwrap();
        ListWindow {
            space,
            client,
            first,
            request: 10,
        }
    }

    /// Waits for the load `slot`, a list's, and finishes it with one issue.
    fn lists_next(&self, slot: usize) {
        assert!(self.engine.wait_for_runs(slot + 1), "the list runs");
        held_result(
            &self.engine,
            slot,
            json!({"type":"combine/issue@1",
                "records":[{"ref":github_ref(7),"title":"A bug","state":"Open","native_state":"open",
                    "url":"https://example.test/item/7","labels":[],"assignees":[]}]}),
        );
    }

    /// Waits for the load `slot` and finishes it with no records.
    fn runs_next(&self, slot: usize) {
        assert!(self.engine.wait_for_runs(slot + 1), "the View runs");
        held_result(
            &self.engine,
            slot,
            json!({"type":"combine/issue@1","records":[]}),
        );
    }
}

impl ListWindow {
    fn next(&mut self) -> u64 {
        self.request += 1;
        self.request
    }

    /// Opens the popup over the hidden detail panel; what approving its one View covers.
    fn open(&mut self) -> ExecutionManifest {
        let id = self.next();
        let mut row = SelectDetailRow::new(
            RequestId(id),
            self.space.clone(),
            "selected_issue".to_owned(),
            SelectionJson::new(github_ref(7).to_string()).unwrap(),
            "list".to_owned(),
            self.first.result_id,
            self.first.result_id,
            0,
            self.first.target_generation,
        );
        row.layout_tab = Some("main".to_owned());
        row.shown_panels = Some(vec!["list".to_owned()]);
        self.client.send(&ClientMessage::SelectDetailRow(row));
        assert_eq!(outcome(&self.client, id), DetailOutcome::Opened);
        let opened = snapshot(&self.client, id, |state| !state.views.is_empty());
        let read = self.next();
        manifest(&mut self.client, &self.space, &opened.views[0].panel, read)
    }

    fn approve(&mut self, shown: &ExecutionManifest) {
        let id = self.next();
        approve(
            &mut self.client,
            &self.space,
            &shown.panel,
            shown.manifest_hash.clone(),
            id,
        );
    }

    /// Waits until the open popup's View is approved, or isn't; what approving it covers then.
    fn until(&mut self, handle: &str, approved: bool) -> ExecutionManifest {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let id = self.next();
            self.client
                .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request: RequestId(id),
                    space: self.space.clone(),
                    panel: handle.to_owned(),
                }));
            // Refused while a change is still being taken in.
            let read = receive(&self.client, ANSWER_WAIT, |message| match message {
                DaemonMessage::ExecutionManifest(read) if read.request == RequestId(id) => {
                    Some(Some(read))
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => Some(None),
                _ => None,
            });
            if let Some(read) = read.filter(|read| read.approved == approved) {
                return read;
            }
            assert!(
                Instant::now() < deadline,
                "{} approved={approved}",
                self.space
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn placed(&mut self) -> ExecutionManifest {
        let id = self.next();
        manifest(&mut self.client, &self.space, "placed", id)
    }
}

/// What trust.json names of its approvals for every space.
fn popups_of(trust: &FixedHostTrust) -> Vec<(String, String)> {
    let file = trust.current().file;
    let popups = file.popups().iter();
    popups
        .map(|held| (held.plugin.clone(), held.panel_type.clone()))
        .collect()
}

#[test]
fn one_approval_of_a_popup_view_counts_in_every_space_and_for_no_placed_panel() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let mut waiting = spaces.window("waiting", json!({}));
    let shown_there = waiting.open();
    assert!(!shown_there.approved && shown_there.every_space);
    let shown = a.open();
    assert!(!shown.approved && shown.every_space);
    assert_ne!(shown.manifest_hash, shown_there.manifest_hash);
    assert!(shown.also.is_empty(), "the placed panel isn't covered");

    let slot = spaces.engine.runs();
    a.approve(&shown);
    // Both popups run: the one approved, and the one open and waiting in the other space.
    a.until(&shown.panel, true);
    waiting.until(&shown_there.panel, true);
    assert!(spaces.engine.wait_for_runs(slot + 2));
    let mut ran: Vec<_> = (slot..slot + 2)
        .map(|at| spaces.engine.run(at).space.unwrap().0)
        .collect();
    ran.sort();
    assert_eq!(ran, [a.space.clone(), waiting.space.clone()]);
    for at in slot..slot + 2 {
        spaces.runs_next(at);
    }
    assert_eq!(
        popups_of(&spaces.trust),
        [("inspect".to_owned(), "detail".to_owned())]
    );
    assert!(spaces
        .trust
        .recorded()
        .iter()
        .all(|record| record.panel == "list"));

    // The other window's own approval, on its way meanwhile, has nothing left to write.
    waiting.approve(&shown_there);
    assert_eq!(spaces.trust.recorded_popups().len(), 1);

    // A space first seen after the approval doesn't ask.
    let mut later = spaces.window("later", json!({}));
    let slot = spaces.engine.runs();
    let there = later.open();
    assert!(there.approved);
    spaces.runs_next(slot);

    // A panel in a layout asks by itself, in every one of them.
    for window in [&mut a, &mut waiting, &mut later] {
        let placed = window.placed();
        assert!(!placed.approved && !placed.every_space, "{}", window.space);
    }
}

#[test]
fn a_popups_loader_keeps_the_usual_time_limit() {
    let spaces = Spaces::start_with(|manifest| {
        for panel in ["list", "detail"] {
            manifest["panels"][panel]["time_limit_secs"] = json!(30);
        }
    });
    let mut window = spaces.window("a", json!({}));
    assert_eq!(spaces.engine.run(0).request.time_limit_secs, 30);
    let shown = window.open();
    let slot = spaces.engine.runs();
    window.approve(&shown);
    assert!(spaces.engine.wait_for_runs(slot + 1));
    assert_eq!(spaces.engine.run(slot).request.time_limit_secs, 10);
}

#[test]
fn an_approval_of_one_space_still_counts_there_and_nowhere_else() {
    // As a file from before holds it, for the popup or for a placed panel; or an agent's.
    for (panel, origin) in [
        ("@detail/1/0", Origin::User),
        ("placed", Origin::User),
        ("placed", Origin::Agent),
    ] {
        let spaces = Spaces::start();
        let mut a = spaces.window("a", json!({}));
        let mut b = spaces.window("b", json!({}));
        let shown = a.open();
        let there = b.open();
        let file = spaces.trust.current().file;
        spaces.trust.set_file(file.with_approval(ManifestApproval {
            hash: shown.manifest_hash.clone(),
            space: a.space.clone(),
            panel: panel.to_owned(),
            origin,
            at_ms: 1,
            settings: BTreeMap::new(),
        }));
        a.until(&shown.panel, true);
        assert!(a.placed().approved, "it is the placed panel's approval too");
        assert!(popups_of(&spaces.trust).is_empty());
        b.until(&there.panel, false);
        b.approve(&there);
        b.until(&there.panel, true);
        assert_eq!(popups_of(&spaces.trust).len(), 1);
        assert!(!b.placed().approved);
    }
}

#[test]
fn an_approval_of_the_space_that_lands_while_the_sheet_is_open_does_not_stand_in_for_every_space() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let shown = a.open();
    assert!(shown.every_space && !shown.approved);
    // Another window approves the placed panel, whose manifest is the same.
    let (mut other, _) = WireClient::open(&spaces.server.socket);
    watch(&mut other, &a.space, 1);
    let slot = spaces.engine.runs();
    approve(
        &mut other,
        &a.space,
        "placed",
        shown.manifest_hash.clone(),
        2,
    );
    a.until(&shown.panel, true);
    assert!(popups_of(&spaces.trust).is_empty());
    assert!(spaces.engine.wait_for_runs(slot + 1));

    a.approve(&shown);
    assert_eq!(popups_of(&spaces.trust).len(), 1);
    a.until(&shown.panel, true);
    // Asked once more it is approved already.
    a.approve(&shown);
    assert_eq!(spaces.trust.recorded_popups().len(), 1);
    for at in slot..spaces.engine.runs() {
        spaces.runs_next(at);
    }
    let mut b = spaces.window("b", json!({}));
    assert!(b.open().approved);
}

#[test]
fn a_view_a_space_setting_can_fill_is_approved_for_its_space_alone() {
    let spaces = Spaces::start();
    install_inspector(&spaces.trust, Scope::Host, read_a_setting);
    let mut unset = spaces.window("unset", json!({}));
    let mut also_unset = spaces.window("also-unset", json!({}));
    let mut set = spaces.window("set", json!({"inspect.team":"core"}));
    let shown = unset.open();
    assert!(!shown.every_space, "this space gives no value, another can");
    assert_eq!(shown.also, ["placed"]);
    unset.approve(&shown);
    assert!(unset.placed().approved);
    let there = also_unset.open();
    assert!(!there.approved && !there.every_space);
    let there = set.open();
    assert!(!there.approved && !there.every_space);
    assert_eq!(there.unapproved_settings, ["inspect.team"]);
    set.approve(&there);
    assert!(popups_of(&spaces.trust).is_empty());
}

#[test]
fn a_projects_own_plugin_of_that_name_asks_for_its_space() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let shown = a.open();
    a.approve(&shown);
    // The same files, so that only the scope tells the two installs apart.
    let project = Scope::Project(spaces.folder("shadowed"));
    install_inspector(&spaces.trust, project.clone(), |_| {});
    let mut shadowed = spaces.window("shadowed", json!({}));
    let there = shadowed.open();
    assert!(!there.approved && !there.every_space);
    shadowed.approve(&there);
    assert_eq!(popups_of(&spaces.trust).len(), 1, "the host plugin's alone");
    // Without it the host's plugin is in force there again, and approved.
    spaces.trust.uninstall(&project, "inspect");
    let mut again = spaces.window("again", json!({}));
    assert!(again.open().approved);
}

#[test]
fn an_update_asks_again_and_the_same_files_installed_again_do_not() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let mut b = spaces.window("b", json!({}));
    let first = a.open();
    let there = b.open();
    let slot = spaces.engine.runs();
    a.approve(&first);
    b.until(&there.panel, true);
    spaces.runs_next(slot);
    spaces.runs_next(slot + 1);

    // The files change and nothing else does.
    install_inspector(&spaces.trust, Scope::Host, |manifest| {
        manifest["release"] = json!("1.0.1");
    });
    let mut c = spaces.window("c", json!({}));
    let updated = c.open();
    assert!(!updated.approved && updated.every_space);
    let slot = spaces.engine.runs();
    c.approve(&updated);
    spaces.runs_next(slot);
    let mut d = spaces.window("d", json!({}));
    let slot = spaces.engine.runs();
    assert!(d.open().approved);
    spaces.runs_next(slot);

    // An update whose View starts to read a setting asks for each space.
    install_inspector(&spaces.trust, Scope::Host, |manifest| {
        manifest["release"] = json!("1.0.2");
        read_a_setting(manifest);
    });
    for name in ["e", "f"] {
        let mut window = spaces.window(name, json!({}));
        let reads = window.open();
        assert!(!reads.approved && !reads.every_space, "{name}");
        let slot = spaces.engine.runs();
        window.approve(&reads);
        spaces.runs_next(slot);
    }
    assert_eq!(popups_of(&spaces.trust).len(), 2);

    // The first files, uninstalled and installed again: approved before, so nothing asks.
    spaces.trust.uninstall(&Scope::Host, "inspect");
    let slot = spaces.engine.runs();
    install_inspector(&spaces.trust, Scope::Host, |_| {});
    // The two lists that were approved with these files load again.
    spaces.lists_next(slot);
    spaces.lists_next(slot + 1);
    let mut later = spaces.window("later", json!({}));
    assert!(later.open().approved);
}

#[test]
fn taking_the_record_out_of_the_file_ends_the_approval_in_every_space() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let mut b = spaces.window("b", json!({}));
    let shown = a.open();
    let there = b.open();
    let before = spaces.trust.current().file;
    a.approve(&shown);
    a.until(&shown.panel, true);
    b.until(&there.panel, true);
    spaces.trust.set_file((*before).clone());
    a.until(&shown.panel, false);
    b.until(&there.panel, false);
}

#[test]
fn a_popup_approval_that_cannot_be_written_approves_nothing_anywhere() {
    let spaces = Spaces::start();
    let mut a = spaces.window("a", json!({}));
    let shown = a.open();
    spaces.trust.fail_records(true);
    let id = a.next();
    a.client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(id),
        space: a.space.clone(),
        panel: shown.panel.clone(),
        manifest_hash: shown.manifest_hash.clone(),
    }));
    receive(&a.client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(id)) => {
            assert_eq!(error.code, ErrorCode::Internal, "{error:?}");
            Some(())
        }
        _ => None,
    });
    spaces.trust.fail_records(false);
    a.until(&shown.panel, false);
    let mut b = spaces.window("b", json!({}));
    assert!(!b.open().approved);
}

#[test]
fn a_popup_can_hold_views_approved_for_every_space_and_views_approved_for_its_own() {
    let trust = Arc::new(FixedHostTrust::new());
    install_variant(&trust, Scope::Host, "github", |manifest| {
        manifest["panels"]["diff"]["params"] = json!({"type":"object","additionalProperties":false,
            "properties":{"style":{"type":"string","x-combine-setting":"github.diff_style"}}});
    });
    let mut draw = Draw::with_install(
        trust,
        "github@2/pull-requests",
        json!({}),
        json!({}),
        github_ref(7),
        true,
    );
    let space = draw.server.space.0.clone();
    draw.row(3, 0);
    assert_eq!(outcome(&draw.owner, 3), DetailOutcome::Opened);
    let opened = snapshot(&draw.owner, 3, |state| !state.views.is_empty());
    let shown: Vec<_> = (10..)
        .zip(&opened.views)
        .map(|(id, view)| manifest(&mut draw.owner, &space, &view.panel, id))
        .collect();
    let every: Vec<_> = shown.iter().map(|shown| shown.every_space).collect();
    assert_eq!(every, [true, true, false]);
    let asked: Vec<_> = (20..)
        .zip(&shown)
        .map(|(id, shown)| (id, shown.panel.as_str(), shown.manifest_hash.as_str()))
        .collect();
    let answers = approve_at_once(&mut draw, &asked);
    assert!(answers.values().all(Option::is_none), "{answers:?}");
    let mut held = popups_of(&draw.trust);
    held.sort();
    assert_eq!(
        held,
        [("github", "checks"), ("github", "pr-detail")].map(|(a, b)| (a.to_owned(), b.to_owned()))
    );
    let recorded = draw.trust.recorded();
    let last = recorded.last().unwrap();
    assert_eq!((&last.panel, &last.space), (&shown[2].panel, &space));
}

//! A streaming log panel's appended lines reach the client through the hosts service: the daemon
//! pushes `panel_result_append`, the session hands it to the service's host events, and the service
//! forwards it to the layout sink. In-process daemon on the fake backend with a held loader engine,
//! a fake stream runner and scripted `onLines` lane; no ssh, no network listener and no herdr-core.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, HostsSnapshot};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::panels::{PanelReply, SessionPanels};
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    ApprovePanel, ClientMessage, ErrorCode, GetExecutionManifest, HostId, LayoutSnapshot,
    PanelResultAppend, PanelResultReplace, PanelStreamState, Panels, RequestId, SpacePlugins,
    WatchLayout,
};
use combined::adapters::fs::data_dir::DataDir;
use combined::core::{LayoutTiming, StreamLimits};
use combined::model::{Scope, SpaceId};
use combined::ports::{
    FileStore, LoaderOutput, LoaderRun, SettingsWatch, StreamLine, StreamMode, StreamRequest,
    StreamSpec, TerminalBackend, Trace,
};
use combined::rpc::socket::bind;
use combined::rpc::{self, ServeOptions, StreamParts};
use combined::testing::{
    approve_all, FakeBackend, FakeConfig, FakeDiagramCheck, FakeStreamRunner, FakeWallClock,
    FixedHostTrust, FixedSettings, HeldLoaderEngine, MemoryFileStore, MemoryScratchStore,
    ScriptedLinesEngine, START_WALL_MS, TEST_TIMING,
};
use combined::wiring::ids::IdReservation;
use combined::wiring::panels::PanelParts;
use combined::wiring::server_parts_with_panels;
use support::{log_result, write_hosts, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000195";
const DEADLINE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);
const PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#;
const TABLE: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{"log":{"title":"Table","produces":"combine/row@1","loader":"l.js",
"columns":[{"id":"cpu","label":"CPU","type":"number"}]}}}"#;
const CHART: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"capabilities":{"cli":["jira-search"]},
"panels":{"log":{"title":"Chart","produces":"combine/series@1","x_axis":"time","loader":"l.js"}}}"#;
const LOADER: &str = "export default function load(ctx) { return []; }";
const ENTRY: &str =
    r#"{"version":1,"cli":[{"label":"tail","program":"/usr/bin/tail","mode":"stream"}]}"#;

struct NoSpawns;
impl SpawnSink for NoSpawns {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

struct NoTerminals;
impl TerminalSink for NoTerminals {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}

struct IgnoreSnapshots;
impl SnapshotSink for IgnoreSnapshots {
    fn publish(&self, _: &HostsSnapshot) {}
}

enum Seen {
    Reply(PanelReply),
    Append(HostId, PanelResultAppend),
    Replace(HostId, PanelResultReplace),
    State(PanelStreamState),
}

/// A layout sink that records panel lists, panel replies and appends.
struct Sink(Mutex<Sender<Seen>>);

impl Sink {
    fn new() -> (Arc<Sink>, Receiver<Seen>) {
        let (tx, rx) = mpsc::channel();
        (Arc::new(Sink(Mutex::new(tx))), rx)
    }
    fn send(&self, seen: Seen) {
        let _ = self.0.lock().expect("sender").send(seen);
    }
}

impl LayoutSink for Sink {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn panels(&self, _: &HostId, _: Panels) {}
    fn space_plugins(&self, _: &HostId, _: SpacePlugins) {}
    fn panel_reply(&self, _: &HostId, reply: PanelReply) {
        self.send(Seen::Reply(reply));
    }
    fn panel_result_append(&self, host_id: &HostId, append: &PanelResultAppend) {
        self.send(Seen::Append(host_id.clone(), append.clone()));
    }
    fn session_panels(&self, host_id: &HostId, _: u64, event: SessionPanels) {
        match event {
            SessionPanels::Reply(reply) => self.panel_reply(host_id, reply),
            SessionPanels::Append(append) => self.panel_result_append(host_id, &append),
            SessionPanels::Replace(replace) => {
                self.send(Seen::Replace(host_id.clone(), replace));
            }
            SessionPanels::StreamState(state) => self.send(Seen::State(state)),
            _ => {}
        }
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

fn next(events: &Receiver<Seen>, what: &str) -> Seen {
    events
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

#[test]
fn appended_lines_of_a_streaming_panel_reach_the_client_through_the_service() {
    streamed(
        PLUGIN,
        StreamMode::Log,
        log_result(0),
        "hello",
        |host, events| {
            let (from, append) = loop {
                if let Seen::Append(from, append) = next(events, "the append") {
                    break (from, append);
                }
            };
            assert_eq!(from, *host);
            assert_eq!(append.panel, "p");
            assert_eq!(append.from_seq, 0);
            assert_eq!((append.kept, append.updated_ms), (None, None));
            let records: serde_json::Value =
                serde_json::from_str(append.records.as_str()).expect("JSON");
            assert_eq!(records[0]["text"], "hello");
        },
    );
}

#[test]
fn a_table_and_a_charts_points_that_a_stream_updates_reach_the_client() {
    let rows = r#"[{"key":"a","cells":{"cpu":1.5}}]"#;
    streamed(
        TABLE,
        StreamMode::Replace,
        "[]".into(),
        rows,
        |host, events| {
            let (from, replace) = loop {
                if let Seen::Replace(from, replace) = next(events, "the rows") {
                    break (from, replace);
                }
            };
            assert_eq!(from, *host);
            assert_eq!((replace.panel.as_str(), replace.seq), ("p", 1));
            let json = |text: &str| serde_json::from_str::<serde_json::Value>(text).expect("JSON");
            assert_eq!(json(replace.records.as_str()), json(rows));
            assert!(replace.updated_ms > 0);
        },
    );
    let points = r#"[{"series":"cpu","x":"2026-12-30T10:00:00Z","y":1.5}]"#;
    streamed(
        CHART,
        StreamMode::Points,
        "[]".into(),
        points,
        |_, events| {
            let append = loop {
                if let Seen::Append(_, append) = next(events, "the points") {
                    break append;
                }
            };
            assert_eq!((append.from_seq, append.kept), (0, Some(1)));
            assert!(append.updated_ms.is_some());
        },
    );
    // One that breaks a rule changes nothing and is counted.
    streamed(
        TABLE,
        StreamMode::Replace,
        "[]".into(),
        "{}",
        |_, events| loop {
            if let Seen::State(state) = next(events, "the count") {
                if state.lines_dropped == 1 {
                    assert!(state.live);
                    break;
                }
            }
        },
    );
}

/// Starts a panel of `plugin` on `base`, feeds its stream one line, which `onLines` of a chart or a
/// table answers with, and gives `check` what the client hears from then on.
fn streamed(
    plugin: &str,
    mode: StreamMode,
    base: String,
    line: &str,
    check: impl FnOnce(&HostId, &Receiver<Seen>),
) {
    let scratch = ScratchDir::new();
    let root = scratch.path.join("plugin");
    let data_path = root.join("data");
    let work = root.join("work");
    fs::create_dir_all(work.join(".git")).expect("create the project");
    let (backend, _control) = FakeBackend::new(FakeConfig::default());
    let spec = combined::model::SpawnSpec {
        argv: vec!["sh".to_string()],
        cwd: work.to_string_lossy().into_owned(),
        env: Default::default(),
        labels: Default::default(),
        cols: 80,
        rows: 24,
        group: None,
    };
    futures::executor::block_on(TerminalBackend::spawn(&*backend, spec)).expect("seed a terminal");
    let space = SpaceId(work.to_string_lossy().into_owned());
    let store = Arc::new(MemoryFileStore::new());
    store.write_outside(
        &space,
        "panels/p/panel.json",
        br#"{"version":1,"plugin":"jira@1/log","title":"Log"}"#.to_vec(),
    );
    store.write_outside(
        &space,
        "layout.json",
        br#"{"version":1,"root":{"type":"tile","id":"main","panels":["p"],"active":"p"},"groups":[]}"#
            .to_vec(),
    );
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(Scope::Host, &[("plugin.json", plugin), ("l.js", LOADER)]);
    let engine = HeldLoaderEngine::new();
    let settings = Arc::new(FixedSettings::loaded(&approve_all(ENTRY)));
    let runner = Arc::new(FakeStreamRunner::new());
    let lane = ScriptedLinesEngine::new();
    lane.echo();

    let data_dir = DataDir::open(&data_path).expect("open the data dir");
    let (ids, id_base) = IdReservation::start(&data_dir.ids_json()).expect("reserve IDs");
    let socket_path = data_path.join("combined.sock");
    let socket = bind(&socket_path).expect("bind the socket");
    let backend: Arc<dyn TerminalBackend> = backend;
    let served: Arc<dyn FileStore> = store;
    let (loader, stream_runner, stream_lane, stream_settings) = (
        engine.clone(),
        runner.clone(),
        lane.clone(),
        settings.clone(),
    );
    let mut server = rpc::spawn(
        socket,
        move || {
            drop(data_dir);
            let mut parts = server_parts_with_panels(
                backend,
                id_base,
                HostId(HOST.to_string()),
                ids,
                served,
                LayoutTiming::default(),
                PanelParts {
                    diagram_check: Arc::new(FakeDiagramCheck::new()),
                    wall_clock: Arc::new(FakeWallClock::new(START_WALL_MS)),
                    scratch: Arc::new(MemoryScratchStore::new()),
                    timing: TEST_TIMING,
                    loader: Arc::new(loader),
                },
            )
            .expect("build the server");
            parts.host_trust = trust;
            parts.streams = Some(StreamParts {
                runner: stream_runner,
                lane: Arc::new(stream_lane),
                settings: stream_settings,
                limits: StreamLimits::production(),
            });
            parts
        },
        ServeOptions::default(),
    )
    .expect("start the server");

    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": socket_path }]),
    );
    let (sink, events) = Sink::new();
    let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    let service = HostsService::start(Path::new(&client_dir), deps, Arc::new(IgnoreSnapshots));

    wait_until("the host to connect", || {
        service
            .snapshot()
            .hosts
            .iter()
            .any(|view| view.connection == ConnectionState::Connected && view.host_id.is_some())
    });
    let host = service
        .snapshot()
        .hosts
        .iter()
        .find_map(|view| view.host_id.clone())
        .expect("a host ID");
    let outbound = service.outbound();
    let space_path = space.0.clone();
    outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space_path.clone(),
            })
        })
        .expect("send the watch");

    // Approve the panel's manifest.
    let manifest = loop {
        let request = outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space: space_path.clone(),
                    panel: "p".to_string(),
                })
            })
            .expect("send the manifest request");
        let answer = loop {
            match next(&events, "the manifest") {
                Seen::Reply(PanelReply::Manifest(m)) if m.request.0 == request.0 => break Some(m),
                Seen::Reply(PanelReply::Error { request: r, .. }) if r.0 == request.0 => {
                    break None
                }
                _ => {}
            }
        };
        match answer {
            Some(manifest) => break manifest,
            None => thread::sleep(POLL),
        }
    };
    let approval = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::ApprovePanel(ApprovePanel {
                request,
                space: space_path.clone(),
                panel: "p".to_string(),
                manifest_hash: manifest.manifest_hash.clone(),
            })
        })
        .expect("send the approval");
    loop {
        if let Seen::Reply(PanelReply::Approved(a)) = next(&events, "the approval") {
            if a.request.0 == approval.0 {
                break;
            }
        }
    }

    // The first run asks to stream `tail`; the stream starts because the layout is watched.
    let snapshot = SettingsWatch::current(&*settings);
    let entry = snapshot.settings.entry("tail").expect("the tail entry");
    assert!(engine.wait_for_runs(1), "the loader never ran");
    engine.finish(
        0,
        Ok(LoaderRun {
            output: LoaderOutput::Returned(base),
            trace: Trace::new(),
            finished_ms: START_WALL_MS + 1_000,
            stream: Some(StreamRequest {
                spec: StreamSpec {
                    label: "tail".to_owned(),
                    definition_hash: entry.definition_hash.clone(),
                    program: entry.program.clone(),
                    args: Vec::new(),
                    env: BTreeMap::new(),
                },
                on_lines: mode != StreamMode::Log,
                mode,
                window_secs: None,
            }),
        }),
    );
    assert!(runner.wait_for_starts(1), "the stream never started");
    runner.feed(
        0,
        StreamLine {
            bytes: line.as_bytes().to_vec(),
            cut: false,
        },
    );

    check(&host, &events);

    service.stop();
    assert!(
        server.shutdown().is_none(),
        "the server stopped with an error"
    );
}

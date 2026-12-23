#![cfg(feature = "test-support")]
//! `events/stream` through the MCP channel in the server loop: the notifications an open stream
//! gets, tagged with its request id, the in-flight rule for ids, the cancel race, the 16-stream
//! limit, exclusivity with typed subscriptions in both directions, and the audit lines.
//!
//! Every test follows one set of rules. A frame is waited for by reading and keeping everything
//! until it arrives, and an order between a reply and a notification is never asserted. An
//! absence is read through a barrier of two `tools/list` round trips, the second sent after the
//! first reply is read. Hand-written ids are strings starting `s-`, except `1000001`, which is
//! the one number id: the helpers number their own requests from 1.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::io::{Cursor, Read};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, JsonRpcMessage, Mcp, McpCaller, McpOpen, RequestId, TermId,
    WatchTerminals,
};
use combined::core::{EventLimits, PanelUpdate};
use combined::model::EventCursor;
use combined::model::{AgentState, AgentStatus, Scope, SpaceId, TermGroup};
use combined::rpc::ServeOptions;
use combined::testing::{FakeAgentInbox, FakeConfig, FixedHostTrust};
use daemon_support::{wait_until, WireClient, BEFORE_WRITE_TIMEOUT};
use mcp_era::{modern_meta, params_in, Era};
use mcp_support::{cwd_caller, terminal_caller, wire_options, HeldBytes, McpWire, RawMcp};
use panel_support::{
    markdown, named, settled_read_count, PanelRig, PanelServer, PanelServerConfig, Stall,
    StallingStore, ANSWER_WAIT,
};
use serde_json::{json, Value};

/// The agent `app` the tests subscribe with, accepted through `extra_verified_apps`.
const APP: &str = "combinetest";
const HELD: &str = "graph TD; A-->B";
const CONTENT: &str = "panels/p/content.md";
const ACTIVE: &str = "notifications/events/active";
const EVENT: &str = "notifications/events/event";
const HEARTBEAT: &str = "notifications/events/heartbeat";
const TAG: &str = "io.modelcontextprotocol/subscriptionId";
/// A heartbeat time no test that isn't about heartbeats reaches.
const QUIET: u64 = 300_000;

#[test]
fn plugin_stream_keeps_opening_space_and_advances_through_replacement_and_removal() {
    const PLUGIN: &str = "plugin/build/ready";
    const CHANGED: &str = "notifications/events/list_changed";
    const LOCK: &str = "plugins.lock.json";
    let trust = Arc::new(FixedHostTrust::new());
    let rig = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..config()
    });
    let away = rig.dir.path().join("elsewhere");
    std::fs::create_dir_all(away.join(".git")).unwrap();
    let home_scope = Scope::Project(rig.space.0.clone());
    let away_scope = Scope::Project(away.to_str().unwrap().to_owned());
    let install = |scope: &Scope, release: &str, field: &str| {
        trust.install(scope.clone(), &[("plugin.json", &json!({
            "version":1, "name":"build", "release":release,
            "panels":{"card":{"title":"Card","produces":"combine/log@1","loader":"card.js"}},
            "events":{"ready":{"description":"Ready","emitters":["agent"],"schema":{
                "type":"object","required":[field],"properties":{(field):{"type":"integer"}}
            }}}
        }).to_string())])
    };
    install(&home_scope, "1.0.0", "a");
    install(&away_scope, "2.0.0", "away");
    rig.spawn_terminal_in(&away);
    let terminal = rig.spawn_terminal();
    rig.control.set_group(
        &terminal,
        Some(TermGroup {
            key: "moving-plugin-stream".into(),
            space_name: None,
            tab_name: None,
        }),
    );
    let mut moving = McpWire::open(&rig, terminal_caller(&rig, &terminal), Era::Modern);
    let mut producer = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    let mut observer = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
    settled_read_count(&rig.store, &rig.space, LOCK, 2);
    settled_read_count(&rig.store, &SpaceId(away.to_str().unwrap().into()), LOCK, 2);
    let head = observer.call("events/poll", json!({"name":PLUGIN}));
    let start = &head["result"]["cursor"];
    assert!(start.is_string());
    let emit = |producer: &mut McpWire, topic: &str, payload: Value| {
        let reply = producer.tool("emit_event", json!({"topic":topic,"payload":payload}));
        assert!(!reply.is_error, "{reply:?}");
        reply.body["cursor"]["seq"].as_u64().unwrap()
    };
    let obsolete = emit(&mut producer, PLUGIN, json!({"a":1}));
    install(&home_scope, "1.0.1", "c");
    assert_eq!(observer.recv()["method"], CHANGED);
    let retained_c = emit(&mut producer, PLUGIN, json!({"c":1}));
    assert!(obsolete < retained_c);
    install(&home_scope, "1.1.0", "b");
    assert_eq!(observer.recv()["method"], CHANGED);
    let id = json!("s-plugin");
    let pending = open(
        &mut moving,
        &id,
        json!({"name":PLUGIN,"input":null,"cursor":start,"heartbeatMs":50}),
    );
    let progress = gather(&mut moving, pending, |frames| {
        frames
            .iter()
            .any(|frame| on(frame, &id, HEARTBEAT) && cursor_seq(frame) >= retained_c)
    });
    assert_eq!(
        count(&progress, &id, EVENT),
        0,
        "retained A and C are obsolete under B"
    );
    assert_eq!(progress[0]["method"], ACTIVE);
    assert_eq!(progress[0]["params"]["truncated"], false);

    rig.control.set_foreground_cwd(&terminal, away.to_str());
    moving.read_until(ANSWER_WAIT, |frame| frame["method"] == CHANGED);
    let (catalogue, _) = moving.call_streaming("events/list", json!({}));
    let rows = catalogue["result"]["events"].as_array().unwrap();
    let current = rows.iter().find(|row| row["name"] == PLUGIN).unwrap();
    assert_eq!(current["payloadSchema"]["required"], json!(["away"]));
    let on_b = emit(&mut producer, PLUGIN, json!({"b":2}));
    let delivered = moving.read_until(ANSWER_WAIT, |frame| on(frame, &id, EVENT));
    assert_eq!(event_seq(delivered.last().unwrap()), on_b);
    assert_eq!(delivered.last().unwrap()["params"]["data"], json!({"b":2}));

    // The name remains declared, and the channel is already elsewhere. The pinned stream
    // must use C immediately, but must not replay the compatible C it passed under B.
    install(&home_scope, "1.1.1", "c");
    assert_eq!(observer.recv()["method"], CHANGED);
    let on_c = emit(&mut producer, PLUGIN, json!({"c":3}));
    assert!(on_b < on_c);
    let replacement = moving.read_until(ANSWER_WAIT, |frame| on(frame, &id, EVENT));
    let delivered = replacement.last().unwrap();
    assert_eq!(
        event_seq(delivered),
        on_c,
        "direct replacement replayed history"
    );
    assert_eq!(delivered["params"]["data"], json!({"c":3}));
    assert_eq!(
        count(&replacement, &id, ACTIVE),
        0,
        "replacement reset the stream"
    );
    assert!(replacement.iter().all(|frame| frame["method"] != CHANGED));

    trust.uninstall(&home_scope, "build");
    assert_eq!(observer.recv()["method"], CHANGED);
    let noise = emit(&mut producer, "agent/noise", json!({}));
    let absent = moving.read_until(ANSWER_WAIT, |frame| {
        on(frame, &id, HEARTBEAT) && cursor_seq(frame) >= noise
    });
    assert_eq!(count(&absent, &id, EVENT), 0);
    assert!(absent.iter().all(|frame| frame["method"] != CHANGED));

    install(&home_scope, "1.2.0", "a");
    assert_eq!(observer.recv()["method"], CHANGED);
    let raw = "{\n \"a\" : 3, \"text\" : \"\\u0061\"\n}";
    producer.send_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":"s-payload","method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":"{PLUGIN}","payload":{raw}}}}}}}"#
    ));
    let receipt = mcp_support::tool_result(&producer.recv());
    assert!(!receipt.is_error);
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        assert!(
            Instant::now() < deadline,
            "no event after schema restoration"
        );
        let text = moving.recv_raw();
        let frame: Value = serde_json::from_str(&text).unwrap();
        if on(&frame, &id, EVENT) {
            assert_eq!(frame["params"]["name"], PLUGIN);
            assert_eq!(
                event_seq(&frame),
                receipt.body["cursor"]["seq"].as_u64().unwrap()
            );
            assert!(text.contains(&format!(r#""data":{raw}"#)));
            assert_eq!(
                frame["params"]["_meta"]["com.squashmerge.combine/event"],
                json!({"source":{"type":"agent","terminal":null},"provenance":"agent"})
            );
            break;
        }
        assert!(on(&frame, &id, HEARTBEAT), "{frame}");
    }

    moving.cancel(id.clone());
    moving.sync_streaming();
    rig.wait_audit(|line| {
        line.starts_with(&format!("mcp events/stream space={:?}", rig.space.0))
            && line.ends_with(&format!("name={PLUGIN:?} result=ended"))
    });
    emit(&mut producer, PLUGIN, json!({"a":4}));
    assert!(moving.barrier().is_empty());
}

#[test]
fn a_backpressured_plugin_stream_skips_an_unread_event_on_removal_without_replay() {
    const PLUGIN: &str = "plugin/build/ready";
    const CHANGED: &str = "notifications/events/list_changed";
    let trust = Arc::new(FixedHostTrust::new());
    let install = |name: &str, events: Value| {
        trust.install(
            Scope::Host,
            &[(
                "plugin.json",
                &json!({
                    "version":1,"name":name,"release":"1.0.0",
                    "panels":{"card":{"title":"Card","produces":"combine/log@1","loader":"card.js"}},
                    "events":events
                })
                .to_string(),
            )],
        )
    };
    let ready = json!({"ready":{"description":"Ready","emitters":["agent"],"schema":{
        "type":"object","required":["n"],"properties":{"n":{"type":"integer"}}
    }}});
    let installed = install("build", ready.clone());
    // As in the catalogue backpressure tests, make one reply larger than the socket buffers.
    let padding = json!({
        "description":"Reply padding","emitters":["agent"],
        "schema":{"type":"object","properties":{"pad":{"const":"x".repeat(15_000)}}}
    });
    for n in 0..12 {
        install(
            &format!("large{n:02}"),
            json!({"a":padding,"b":padding,"c":padding,"d":padding}),
        );
    }
    let rig = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust.clone()),
        options: ServeOptions {
            write_timeout: Duration::from_secs(30),
            ..options()
        },
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut witness = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
    let mut producer = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
    settled_read_count(&rig.store, &rig.space, "plugins.lock.json", 2);
    let head = witness.call("events/poll", json!({"name":PLUGIN}));
    assert!(head["result"]["cursor"].is_string(), "{head}");

    let mut socket = daemon_support::connect_and_never_read(&rig.socket);
    let held = HeldBytes::cap(&socket);
    socket.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    combine_protocol::write_message(
        &mut socket,
        &ClientMessage::McpOpen(McpOpen {
            request: RequestId(1),
            caller: cwd_caller(&rig),
        }),
    )
    .unwrap();
    assert!(matches!(
        combine_protocol::read_message::<DaemonMessage, _>(&mut socket).unwrap(),
        Some(DaemonMessage::McpOpened(_))
    ));
    let send = |socket: &mut UnixStream, id: &Value, method, params: Value| {
        let params = params_in(Era::Modern, &params.to_string());
        let message = JsonRpcMessage::new(format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#
        ))
        .unwrap();
        combine_protocol::write_message(socket, &ClientMessage::Mcp(Mcp { message })).unwrap();
    };
    let read = |input: &mut dyn Read| {
        let Some(DaemonMessage::Mcp(frame)) =
            combine_protocol::read_message::<DaemonMessage, _>(input).unwrap()
        else {
            panic!("expected an MCP frame on the open slow connection");
        };
        serde_json::from_str::<Value>(frame.message.as_str()).unwrap()
    };
    let id = json!("s-unread");
    send(
        &mut socket,
        &id,
        "events/stream",
        json!({"name":PLUGIN,"heartbeatMs":50}),
    );
    let active = read(&mut socket);
    assert!(on(&active, &id, ACTIVE), "{active}");
    assert_eq!(active["params"]["cursor"], head["result"]["cursor"]);
    assert_eq!(active["params"]["truncated"], false);

    send(&mut socket, &json!("s-page"), "events/list", json!({}));
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut header = [0; 4];
    loop {
        socket.read_exact(&mut header).unwrap();
        if u32::from_be_bytes(header) as usize > held.total() + header.len() {
            break;
        }
        let frame = read(&mut Cursor::new(header).chain(&mut socket));
        assert!(
            on(&frame, &id, HEARTBEAT),
            "expected a list larger than {held}: {frame}"
        );
        assert!(Instant::now() < deadline, "no large catalogue reply");
    }

    // Leaving just the header read blocks the write in progress. A second batch must
    // also be queued: the writer channel has room even while its first write is blocked.
    send(&mut socket, &json!("s-queued"), "tools/list", json!({}));
    send(
        &mut socket,
        &json!("s-marker"),
        "tools/call",
        json!({"name":"emit_event","arguments":{"topic":"agent/queued","payload":{}}}),
    );
    rig.wait_events(&rig.space, |events| {
        events.iter().any(|event| event.topic == "agent/queued")
    });
    // The slow channel's tool thread handed off its tools/list reply before running the
    // marker. This independent reply crosses a flush after that handoff, so the slow
    // writer now has a queued batch and its streams cannot be pumped.
    let before = witness.call("events/poll", json!({"name":PLUGIN}));
    let before = before["result"]["cursor"].as_str().unwrap();
    let (epoch, seq) = before.split_once('.').unwrap();
    let append = |producer: &mut McpWire, topic, payload: Value| {
        let reply = producer.tool("emit_event", json!({"topic":topic,"payload":payload}));
        assert!(!reply.is_error, "{reply:?}");
        reply.body["cursor"]["seq"].as_u64().unwrap()
    };
    let unread = append(&mut producer, PLUGIN, json!({"n":1}));
    assert!(unread > seq.parse::<u64>().unwrap());
    trust.uninstall(&Scope::Host, "build");
    assert_eq!(witness.recv()["method"], CHANGED);
    let absent = witness.call("events/poll", json!({"name":PLUGIN,"cursor":before}));
    assert_eq!(absent["error"]["code"], -32023, "{absent}");
    let past = append(&mut producer, "agent/past", json!({}));
    assert!(past > unread);

    socket.set_read_timeout(Some(BEFORE_WRITE_TIMEOUT)).unwrap();
    let deadline = Instant::now() + BEFORE_WRITE_TIMEOUT;
    let page = read(&mut Cursor::new(header).chain(&mut socket));
    assert_eq!(page["id"], "s-page");
    assert!(page["result"]["events"]
        .as_array()
        .unwrap()
        .iter()
        .any(|row| row["name"] == PLUGIN));
    let mut queued_reply = false;
    loop {
        assert!(
            Instant::now() < deadline,
            "no cursor advance after drainage"
        );
        let frame = read(&mut socket);
        assert!(
            !on(&frame, &id, EVENT),
            "unread event {unread} leaked: {frame}"
        );
        assert!(!on(&frame, &id, ACTIVE), "stream was reset: {frame}");
        queued_reply |= frame["id"] == "s-queued" && frame["result"].is_object();
        if on(&frame, &id, HEARTBEAT) && cursor_seq(&frame) >= past {
            assert!(queued_reply, "the queued batch did not drain");
            assert!(cursor_seq(&frame) > unread);
            break;
        }
    }
    assert!(Instant::now() < deadline, "drain exceeded the write bound");

    assert_eq!(install("build", ready), installed);
    assert_eq!(witness.recv()["method"], CHANGED);
    // The old occurrence is still retained and compatible for an explicit historical poll.
    let history = witness.call("events/poll", json!({"name":PLUGIN,"cursor":before}));
    let retained = history["result"]["events"].as_array().unwrap();
    assert_eq!(retained.len(), 1, "{history}");
    assert_eq!(retained[0]["eventId"], format!("{epoch}:{unread}"));
    assert_eq!(retained[0]["data"], json!({"n":1}));

    let fresh = append(&mut producer, PLUGIN, json!({"n":2}));
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(!left.is_zero(), "no event after identical restoration");
        socket.set_read_timeout(Some(left)).unwrap();
        let frame = read(&mut socket);
        assert!(!on(&frame, &id, ACTIVE), "stream was reset: {frame}");
        if on(&frame, &id, EVENT) {
            assert_eq!(
                event_seq(&frame),
                fresh,
                "restoration replayed event {unread}"
            );
            assert_eq!(frame["params"]["name"], PLUGIN);
            assert_eq!(frame["params"]["data"], json!({"n":2}));
            break;
        }
    }
}

fn event_limits() -> EventLimits {
    EventLimits {
        heartbeat_min_ms: 50,
        heartbeat_default_ms: 100,
        ..EventLimits::default()
    }
}

fn options() -> ServeOptions {
    ServeOptions {
        housekeeping: Duration::from_millis(20),
        events: event_limits(),
        mcp_wait: Duration::from_secs(30),
        mcp_poll: Duration::from_millis(10),
        extra_verified_apps: vec![APP.to_owned()],
        ..wire_options()
    }
}

fn backend() -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = true;
    config
}

fn config() -> PanelServerConfig {
    PanelServerConfig {
        options: options(),
        ..PanelServerConfig::default()
    }
}

/// A server with a terminal in its project folder, which makes the folder a space.
fn start() -> PanelServer {
    let server = PanelServer::start_with_backend(config(), backend());
    server.spawn_terminal();
    server
}

/// A modern channel for a caller matched by its working directory, with the space loaded.
fn cwd_wire(server: &PanelServer) -> McpWire {
    let mut wire = McpWire::open(server, cwd_caller(server), Era::Modern);
    wire.wait_loaded();
    wire
}

/// A terminal in the project folder, listed and reporting an idle agent of the test app.
fn agent_terminal(server: &PanelServer) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    server.control.set_agent(
        &term,
        Some(AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(AgentState::Idle)
        }),
    );
    server.wait_events(&server.space, |events| {
        events.iter().rev().any(|event| {
            let payload: Value = serde_json::from_str(&event.payload).unwrap_or(Value::Null);
            event.topic == "agent.status"
                && payload["terminal"] == term.0
                && payload["status"]["state"] == "idle"
        })
    });
    term
}

/// A modern channel for the terminal itself, with the space loaded.
fn terminal_wire(server: &PanelServer, term: &TermId) -> McpWire {
    let mut wire = McpWire::open(server, terminal_caller(server, term), Era::Modern);
    wire.wait_loaded();
    wire
}

fn agent_stream(heartbeat_ms: u64) -> Value {
    json!({
        "name": "space.agent_events",
        "input": {"topics": ["agent/*"]},
        "heartbeatMs": heartbeat_ms,
    })
}

fn panel_stream(heartbeat_ms: u64) -> Value {
    json!({"name": "panel.created", "heartbeatMs": heartbeat_ms})
}

/// The subscription tag of a notification.
fn tag(frame: &Value) -> &Value {
    &frame["params"]["_meta"][TAG]
}

/// Whether `frame` is a notification `method` of the stream `id`.
fn on(frame: &Value, id: &Value, method: &str) -> bool {
    frame["method"] == method && tag(frame) == id
}

fn count(frames: &[Value], id: &Value, method: &str) -> usize {
    frames.iter().filter(|frame| on(frame, id, method)).count()
}

fn event_seq(frame: &Value) -> u64 {
    frame["params"]["eventId"]
        .as_str()
        .and_then(|id| id.split_once(':'))
        .and_then(|(_, seq)| seq.parse().ok())
        .unwrap_or_else(|| panic!("no event id: {frame}"))
}

fn cursor_seq(frame: &Value) -> u64 {
    frame["params"]["cursor"]
        .as_str()
        .and_then(|cursor| cursor.split_once('.'))
        .and_then(|(_, seq)| seq.parse().ok())
        .unwrap_or_else(|| panic!("no cursor: {frame}"))
}

/// Opens the stream `id` and reads until its `active`; every frame read, `active` last.
fn open(wire: &mut McpWire, id: &Value, params: Value) -> Vec<Value> {
    wire.send_with_id(id.clone(), "events/stream", params);
    wire.read_until(ANSWER_WAIT, |frame| on(frame, id, ACTIVE))
}

/// Reads one frame at a time onto `frames` until `done` holds of all of them, within one
/// `ANSWER_WAIT` for the whole gather: frames that keep coming, heartbeats say, never extend it.
fn gather(
    wire: &mut McpWire,
    mut frames: Vec<Value>,
    done: impl Fn(&[Value]) -> bool,
) -> Vec<Value> {
    let deadline = Instant::now() + ANSWER_WAIT;
    while !done(&frames) {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(
            !left.is_zero(),
            "the gather wasn't done within {ANSWER_WAIT:?}; read {frames:#?}"
        );
        frames.extend(wire.read_until(left, |_| true));
    }
    frames
}

/// Reads until an `event` of the stream `id` whose `data.topic` or name matches arrives.
fn read_event(wire: &mut McpWire, id: &Value, topic: &str) -> Vec<Value> {
    wire.read_until(ANSWER_WAIT, |frame| {
        on(frame, id, EVENT) && frame["params"]["data"]["topic"] == topic
    })
}

fn emit(server: &PanelServer, space: &SpaceId, topic: &str) -> EventCursor {
    server
        .panels
        .emit(space, topic, "{}", None)
        .unwrap()
        .expect("the bus took the event")
}

/// The audit lines of `events/stream`.
fn stream_lines(server: &PanelServer) -> Vec<String> {
    server
        .audit
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("mcp events/stream "))
        .collect()
}

/// Holds the tool thread: a `create_panel` that waits on a held diagram check. Returns the hold
/// and the id of that call.
fn hold_tool_thread(server: &PanelServer, wire: &mut McpWire) -> (impl Drop, u64) {
    let hold = server.check.hold(HELD);
    let id = wire.send_call(
        "create_panel",
        json!({"id": "c1", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the create never reached its wait"
    );
    (hold, id)
}

/// [`config`], with the count of `events/stream` requests a tool thread handed to the server
/// loop.
fn counted_config() -> (PanelServerConfig, Arc<AtomicUsize>) {
    let handoffs = Arc::new(AtomicUsize::new(0));
    let mut config = config();
    config.options.event_stream_handoffs = Arc::clone(&handoffs);
    (config, handoffs)
}

/// Waits until the tool thread has handed `n` event streams to the server loop in all. The
/// last of them is then the running request, taken from the queue and waiting on the loop.
fn wait_handoffs(handoffs: &AtomicUsize, n: usize) {
    assert!(
        wait_until(ANSWER_WAIT, || handoffs.load(Ordering::SeqCst) == n),
        "the tool thread handed over {} event streams, not {n}",
        handoffs.load(Ordering::SeqCst)
    );
}

/// A rig whose panel lane can be stalled, with a terminal, its space loaded and a panel `p`,
/// and the count of event streams its tool threads handed to the loop.
fn lane_rig() -> (PanelRig, Arc<StallingStore>, McpWire, Arc<AtomicUsize>) {
    let (config, handoffs) = counted_config();
    let (rig, store) = PanelRig::stalling_with(config);
    rig.spawn_terminal();
    let mut wire = cwd_wire(&rig);
    rig.create(named("p", markdown("base"))).unwrap();
    rig.wait_state("p", combine_protocol::PanelState::Validated);
    settled_read_count(&rig.store, &rig.space, CONTENT, 1);
    wire.wait_loaded();
    (rig, store, wire, handoffs)
}

/// Stalls the panel lane: an update of `p` waits inside its comparing read.
fn hold_lane(rig: &PanelRig, store: &StallingStore) -> (Stall, JoinHandle<()>) {
    let stall = store.stall(&rig.space, CONTENT);
    let panels = rig.panels.clone();
    let space = rig.space.clone();
    let update = thread::spawn(move || {
        let _ = panels.update(
            &space,
            "p",
            PanelUpdate {
                content: Some("u1".to_owned()),
                title: None,
            },
        );
    });
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the update never reached its read"
    );
    (stall, update)
}

#[test]
fn a_tool_call_answers_while_a_stream_is_open() {
    let server = start();
    let mut wire = cwd_wire(&server);
    open(&mut wire, &json!("s-1"), agent_stream(QUIET));

    let (listed, _) = wire.tool_streaming("list_panels", json!({}));
    assert!(!listed.is_error, "{listed:?}");
}

#[test]
fn a_stream_sends_active_events_and_heartbeats_tagged_with_its_request_id() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let text = json!("s-1");
    let number = json!(1_000_001);
    wire.send_with_id(text.clone(), "events/stream", agent_stream(50));
    wire.send_with_id(number.clone(), "events/stream", agent_stream(50));
    let mut frames = gather(&mut wire, Vec::new(), |frames| {
        count(frames, &text, ACTIVE) == 1 && count(frames, &number, ACTIVE) == 1
    });

    for n in 1..=3 {
        server
            .panels
            .emit(&server.space, "agent/x", &format!(r#"{{"n":{n}}}"#), None)
            .unwrap()
            .unwrap();
    }
    frames = gather(&mut wire, frames, |frames| {
        [&text, &number]
            .iter()
            .all(|id| count(frames, id, EVENT) >= 3 && count(frames, id, HEARTBEAT) >= 1)
    });

    for id in [&text, &number] {
        let mut seen: Option<u64> = None;
        let mut beat = 0;
        for frame in frames.iter().filter(|frame| tag(frame) == id) {
            if frame["method"] == ACTIVE {
                assert!(seen.is_none(), "active comes first: {frame}");
                seen = Some(0);
            } else if frame["method"] == EVENT {
                let seq = event_seq(frame);
                assert!(seq > seen.unwrap().max(beat), "{frame}");
                seen = Some(seq);
                assert_eq!(frame["params"]["name"], "space.agent_events");
                assert_eq!(frame["params"]["data"]["topic"], "agent/x");
            } else {
                assert_eq!(frame["method"], HEARTBEAT);
                beat = cursor_seq(frame);
            }
        }
    }
    assert_eq!(tag(&frames[0]), &text);
}

#[test]
fn cancel_ends_a_stream_and_writes_its_ended_line() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let id = json!("s-cancel");
    open(&mut wire, &id, agent_stream(QUIET));

    wire.cancel(id.clone());
    let mut frames = wire.sync_streaming();
    let lines = stream_lines(&server);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines[1].ends_with("result=ended"), "{lines:?}");

    emit(&server, &server.space, "agent/x");
    frames.extend(wire.barrier());
    assert_eq!(
        count(&frames, &id, EVENT),
        0,
        "an event reached a cancelled stream: {frames:?}"
    );
}

#[test]
fn a_cancel_of_a_queued_stream_opens_nothing() {
    let (config, handoffs) = counted_config();
    let server = PanelServer::start_with_backend(config, backend());
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    let (hold, create) = hold_tool_thread(&server, &mut wire);

    let id = json!("s-5");
    wire.send_with_id(id.clone(), "events/stream", agent_stream(QUIET));
    wire.cancel(id.clone());
    let mut frames = wire.sync_streaming();
    drop(hold);
    frames.extend(wire.read_until(ANSWER_WAIT, |frame| frame["id"] == create));
    frames.extend(wire.barrier());

    // The cancel removed the request from the queue: the tool thread never took it.
    assert_eq!(handoffs.load(Ordering::SeqCst), 0);
    assert_eq!(count(&frames, &id, ACTIVE), 0, "{frames:?}");
    assert!(
        stream_lines(&server).is_empty(),
        "{:?}",
        stream_lines(&server)
    );
}

#[test]
fn a_cancel_while_the_open_waits_for_the_loop_opens_nothing() {
    let (rig, store, mut wire, handoffs) = lane_rig();
    let (stall, update) = hold_lane(&rig, &store);

    let id = json!("s-5");
    wire.send_with_id(id.clone(), "events/stream", agent_stream(QUIET));
    // The request is running, past the queue, so the cancel can only mark it.
    wait_handoffs(&handoffs, 1);
    wire.cancel(id.clone());
    let mut frames = wire.sync_streaming();
    stall.release();
    update.join().unwrap();
    frames.extend(wire.barrier());

    assert_eq!(count(&frames, &id, ACTIVE), 0, "{frames:?}");
    assert!(stream_lines(&rig).is_empty(), "{:?}", stream_lines(&rig));
}

#[test]
fn closing_the_channel_ends_its_streams_and_frees_the_terminal() {
    let server = start();
    let term = agent_terminal(&server);
    let mut a = terminal_wire(&server, &term);
    open(&mut a, &json!("s-x"), agent_stream(QUIET));
    let lines = stream_lines(&server);
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(
        lines[0].contains(&format!("terminal={:?}", term.0)),
        "{lines:?}"
    );

    drop(a);
    server.wait_audit(|line| {
        line.starts_with("mcp events/stream ") && line.ends_with("result=ended")
    });
    let mut b = terminal_wire(&server, &term);
    let subscribed = b.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{subscribed:?}");
}

#[test]
fn heartbeat_cursor_advances_past_filtered_events() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let id = json!("s-hb");
    open(&mut wire, &id, panel_stream(50));

    let mut last = 0;
    for topic in ["agent/a", "agent/b", "agent/c"] {
        last = emit(&server, &server.space, topic).seq;
    }
    let frames = gather(&mut wire, Vec::new(), |frames| {
        frames
            .iter()
            .any(|frame| on(frame, &id, HEARTBEAT) && cursor_seq(frame) >= last)
    });
    assert_eq!(count(&frames, &id, EVENT), 0, "{frames:?}");
}

#[test]
fn a_seventeenth_stream_gets_32025() {
    let server = start();
    let mut wire = cwd_wire(&server);
    for n in 1..=16 {
        open(&mut wire, &json!(format!("s-{n}")), agent_stream(QUIET));
    }

    let (reply, _) = wire.call_with_id(json!("s-17"), "events/stream", agent_stream(QUIET));
    assert_eq!(reply["error"]["code"], -32025, "{reply}");
    assert_eq!(
        reply["error"]["data"],
        json!({"limit": "subscriptions", "max": 16})
    );
}

#[test]
fn a_request_reusing_an_open_streams_id_gets_32600() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let id = json!("s-5");
    open(&mut wire, &id, agent_stream(QUIET));

    let (reply, _) = wire.call_with_id(
        id.clone(),
        "tools/call",
        json!({"name": "list_panels", "arguments": {}}),
    );
    assert_eq!(reply["error"]["code"], -32600, "{reply}");
    let (reply, _) = wire.call_with_id(id.clone(), "events/stream", agent_stream(QUIET));
    assert_eq!(reply["error"]["code"], -32600, "{reply}");

    emit(&server, &server.space, "agent/x");
    read_event(&mut wire, &id, "agent/x");
}

#[test]
fn a_request_reusing_a_queued_streams_id_gets_32600() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let (hold, create) = hold_tool_thread(&server, &mut wire);

    let id = json!("s-5");
    wire.send_with_id(id.clone(), "events/stream", agent_stream(QUIET));
    wire.send_call_with_id(id.clone(), "list_panels", json!({}));
    let refused = wire.read_until(ANSWER_WAIT, |frame| frame["id"] == id);
    assert_eq!(refused.last().unwrap()["error"]["code"], -32600);

    drop(hold);
    let mut frames = refused;
    frames = gather(&mut wire, frames, |frames| {
        count(frames, &id, ACTIVE) == 1 && frames.iter().any(|frame| frame["id"] == create)
    });
    frames.extend(wire.barrier());
    let with_id = frames.iter().filter(|frame| frame["id"] == id).count();
    assert_eq!(with_id, 1, "{frames:?}");
}

#[test]
fn a_request_reusing_the_id_of_a_stream_not_yet_opened_gets_32600() {
    let (rig, store, mut wire, handoffs) = lane_rig();
    let (stall, update) = hold_lane(&rig, &store);

    let id = json!("s-5");
    wire.send_with_id(id.clone(), "events/stream", agent_stream(QUIET));
    // The stream is the running request, not a waiting one.
    wait_handoffs(&handoffs, 1);
    wire.send_call_with_id(id.clone(), "list_panels", json!({}));
    let refused = wire.read_until(ANSWER_WAIT, |frame| frame["id"] == id);
    assert_eq!(refused.last().unwrap()["error"]["code"], -32600);

    stall.release();
    update.join().unwrap();
    let mut frames = gather(&mut wire, refused, |frames| count(frames, &id, ACTIVE) == 1);
    frames.extend(wire.barrier());
    let with_id = frames.iter().filter(|frame| frame["id"] == id).count();
    assert_eq!(with_id, 1, "{frames:?}");
}

#[test]
fn a_stream_reusing_a_waiting_or_running_requests_id_gets_32600() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let hold = server.check.hold(HELD);
    wire.send_call_with_id(
        json!("s-7"),
        "create_panel",
        json!({"id": "c1", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the create never reached its wait"
    );
    wire.send_call_with_id(json!("s-8"), "list_panels", json!({}));

    for id in ["s-7", "s-8"] {
        let (reply, _) = wire.call_with_id(json!(id), "events/stream", agent_stream(QUIET));
        assert_eq!(reply["error"]["code"], -32600, "{id}: {reply}");
    }
    drop(hold);
    let mut frames = Vec::new();
    for id in ["s-7", "s-8"] {
        let reply = wire.read_until(ANSWER_WAIT, |frame| frame["id"] == id);
        assert!(reply.last().unwrap().get("result").is_some(), "{reply:?}");
        frames.extend(reply);
    }
    frames.extend(wire.barrier());

    assert!(
        frames.iter().all(|frame| frame["method"] != ACTIVE),
        "{frames:?}"
    );
    assert!(
        stream_lines(&server).is_empty(),
        "{:?}",
        stream_lines(&server)
    );
}

#[test]
fn a_lone_surrogate_stream_id_is_32600() {
    let server = start();
    let mut wire = cwd_wire(&server);

    let params = params_in(Era::Modern, r#"{"name":"panel.created"}"#);
    wire.send_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":"\ud800","method":"events/stream","params":{params}}}"#
    ));
    let reply = wire.recv_raw();
    assert!(reply.contains(r#""id":"\ud800""#), "{reply}");
    assert!(reply.contains(r#""code":-32600"#), "{reply}");
}

/// Reads frames from `raw` onto `frames` until `done` holds; the connection must stay open.
fn read_raw(
    raw: &mut RawMcp,
    mut frames: Vec<Value>,
    done: &dyn Fn(&[Value]) -> bool,
) -> Vec<Value> {
    while !done(&frames) {
        match raw.read_frame() {
            Some(DaemonMessage::Mcp(mcp)) => {
                frames.push(serde_json::from_str(mcp.message.as_str()).unwrap());
            }
            other => panic!("the slow reader's connection ended or broke: {other:?}"),
        }
    }
    frames
}

/// The bytes of one event in the slow reader's flood.
const FLOOD_EVENT_BYTES: usize = 8_000;

#[test]
fn a_slow_reader_is_never_disconnected_and_sees_a_truncated_active() {
    let rig = PanelRig::with_options(ServeOptions {
        write_timeout: Duration::from_secs(30),
        events: EventLimits {
            ring_events: 32,
            appends_per_sec: 10_000,
            append_burst: 10_000,
            ..EventLimits::default()
        },
        ..wire_options()
    });
    rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the space's panels were never read"
    );
    let mut raw = RawMcp::connect(&rig.socket);
    raw.open(cwd_caller(&rig));
    let id = json!("s-slow");
    raw.send(&format!(
        r#"{{"jsonrpc":"2.0","id":"s-slow","method":"events/stream","params":{}}}"#,
        params_in(Era::Modern, &agent_stream(QUIET).to_string())
    ));
    server_audit_opened(&rig);
    let before = rig.connections();

    let buffers = raw.buffer_bytes();
    let fill = 2 * buffers + 4 * 32 * FLOOD_EVENT_BYTES;
    let first = fill.div_ceil(FLOOD_EVENT_BYTES);
    assert!(
        first <= 2_000,
        "precondition: this host's Unix-socket buffers (SO_SNDBUF + SO_RCVBUF = {buffers} bytes) are too large for this test to fill within write_timeout; it needs at most about 8 MiB"
    );
    let payload = format!(r#"{{"p":"{}"}}"#, "x".repeat(FLOOD_EVENT_BYTES - 8));
    assert_eq!(payload.len(), FLOOD_EVENT_BYTES);
    let flood = |count: usize, pause: bool| {
        for burst in (0..count).step_by(32) {
            for _ in burst..(burst + 32).min(count) {
                rig.panels
                    .emit(&rig.space, "agent/load", &payload, None)
                    .unwrap()
                    .unwrap();
            }
            if pause {
                thread::sleep(Duration::from_millis(100));
            }
        }
    };
    flood(first, true);
    flood(64, false);

    let frames = read_raw(&mut raw, Vec::new(), &|frames| {
        let truncated_after_first = frames
            .iter()
            .filter(|frame| on(frame, &id, ACTIVE))
            .skip(1)
            .any(|frame| frame["params"]["truncated"] == true);
        frames.iter().filter(|frame| tag(frame) == &id).count() > 16 && truncated_after_first
    });
    assert!(on(
        frames.iter().find(|frame| tag(frame) == &id).unwrap(),
        &id,
        ACTIVE
    ));
    let params = params_in(Era::Modern, r#"{"name":"list_panels","arguments":{}}"#);
    raw.send(&format!(
        r#"{{"jsonrpc":"2.0","id":"s-slow-call","method":"tools/call","params":{params}}}"#
    ));
    read_raw(&mut raw, frames, &|frames| {
        frames.iter().any(|frame| frame["id"] == "s-slow-call")
    });
    assert_eq!(rig.connections(), before);
}

/// Waits until the loop has written an `opened` line.
fn server_audit_opened(server: &PanelServer) {
    server.wait_audit(|line| line.starts_with("mcp events/stream ") && line.ends_with("opened"));
}

#[test]
fn subscribe_events_is_refused_while_the_terminal_streams() {
    let server = start();
    let term = agent_terminal(&server);
    let mut a = terminal_wire(&server, &term);
    let id = json!("s-x");
    open(&mut a, &id, agent_stream(QUIET));

    let (refused, _) = a.tool_streaming("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "delivery_mode_active", "{refused:?}");
    assert!(
        refused.body["error"]["message"]
            .as_str()
            .unwrap()
            .contains("cancel the stream"),
        "{refused:?}"
    );
    let mut b = terminal_wire(&server, &term);
    let refused = b.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "delivery_mode_active", "{refused:?}");

    a.cancel(id);
    let (subscribed, _) = a.tool_streaming("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{subscribed:?}");
}

#[test]
fn events_stream_is_refused_while_the_terminal_is_subscribed() {
    let server = start();
    let term = agent_terminal(&server);
    let mut a = terminal_wire(&server, &term);
    let subscribed = a.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{subscribed:?}");

    let mut b = terminal_wire(&server, &term);
    let (reply, _) = b.call_with_id(json!("s-x"), "events/stream", agent_stream(QUIET));
    assert_eq!(reply["error"]["code"], -32030, "{reply}");
    assert_eq!(reply["error"]["data"]["mode"], "prompt");
    let poll = b.call(
        "events/poll",
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}}),
    );
    assert!(poll.get("result").is_some(), "{poll}");
}

#[test]
fn unsubscribe_events_leaves_an_event_stream_open() {
    let server = start();
    let term = agent_terminal(&server);
    let mut a = terminal_wire(&server, &term);
    let id = json!("s-u");
    open(&mut a, &id, agent_stream(QUIET));

    let (ended, _) = a.tool_streaming("unsubscribe_events", json!({}));
    assert!(!ended.is_error, "{ended:?}");
    assert_eq!(ended.body, json!({"ended": false}));
    emit(&server, &server.space, "agent/x");
    read_event(&mut a, &id, "agent/x");
}

#[test]
fn a_terminal_callers_stream_skips_its_own_events() {
    let server = start();
    let term = agent_terminal(&server);
    let mut a = terminal_wire(&server, &term);
    let id = json!("s-own");
    open(&mut a, &id, agent_stream(QUIET));
    let lines = stream_lines(&server);
    assert!(
        lines[0].contains(&format!("terminal={:?}", term.0)),
        "{lines:?}"
    );

    let (own, mut frames) =
        a.tool_streaming("emit_event", json!({"topic": "agent/own", "payload": {}}));
    assert!(!own.is_error, "{own:?}");
    let mut c = cwd_wire(&server);
    let other = c.tool("emit_event", json!({"topic": "agent/other", "payload": {}}));
    assert!(!other.is_error, "{other:?}");

    frames.extend(read_event(&mut a, &id, "agent/other"));
    let topics: Vec<&Value> = frames
        .iter()
        .filter(|frame| on(frame, &id, EVENT))
        .map(|frame| &frame["params"]["data"]["topic"])
        .collect();
    assert_eq!(topics, ["agent/other"], "{frames:?}");
}

#[test]
fn a_cwd_caller_streams_with_no_exclusivity_or_self_filter() {
    let server = start();
    let term = agent_terminal(&server);
    let mut wire = cwd_wire(&server);
    let created = json!("s-pc");
    let agents = json!("s-ag");
    open(&mut wire, &created, panel_stream(QUIET));
    open(&mut wire, &agents, agent_stream(QUIET));
    let lines = stream_lines(&server);
    assert!(
        lines.iter().all(|line| line.contains("terminal=null")),
        "{lines:?}"
    );

    // A terminal may subscribe while a cwd stream is open.
    let mut agent = terminal_wire(&server, &term);
    let subscribed = agent.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{subscribed:?}");

    server
        .panels
        .create(&server.space, markdown("note"))
        .unwrap();
    emit(&server, &server.space, "agent/z");
    gather(&mut wire, Vec::new(), |frames| {
        count(frames, &created, EVENT) == 1 && count(frames, &agents, EVENT) == 1
    });
}

#[test]
fn a_stream_keeps_the_space_it_opened_in() {
    let server = PanelServer::start_with_backend(config(), backend());
    let first = std::path::PathBuf::from(&server.space.0);
    let moved_dir = server.dir.path().join("moved");
    std::fs::create_dir_all(moved_dir.join(".git")).unwrap();
    let moved = SpaceId(moved_dir.to_str().unwrap().to_owned());
    let term = server.spawn_terminal_in(&first);
    server.control.set_group(
        &term,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("agent".to_owned()),
        }),
    );
    server.wait_listed(&first);
    let mut wire = terminal_wire(&server, &term);
    let id = json!("s-space");
    open(&mut wire, &id, agent_stream(QUIET));

    server.control.set_foreground_cwd(&term, Some(&moved.0));
    wait_placed(&server, &term, &moved.0);
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let (probe, _) =
            wire.tool_streaming("emit_event", json!({"topic": "agent/probe", "payload": {}}));
        if probe.is_error {
            assert_eq!(probe.code(), "rate_limited", "{probe:?}");
        } else if probe.body["space"] == moved.0 {
            break;
        }
        assert!(Instant::now() < deadline, "the channel never followed");
        thread::sleep(Duration::from_millis(10));
    }

    emit(&server, &moved, "agent/x");
    emit(&server, &server.space, "agent/y");
    let mut frames = read_event(&mut wire, &id, "agent/y");
    frames.extend(wire.barrier());
    let topics: Vec<&Value> = frames
        .iter()
        .filter(|frame| on(frame, &id, EVENT))
        .map(|frame| &frame["params"]["data"]["topic"])
        .collect();
    assert_eq!(topics, ["agent/y"], "{frames:?}");
}

/// Waits until the server lists `term` in `space`.
fn wait_placed(server: &PanelServer, term: &TermId, space: &str) {
    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(9),
    }));
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        if let DaemonMessage::Terminals(list) = client.recv() {
            if list
                .spaces
                .iter()
                .any(|listed| listed.id == space && listed.terminals.contains(term))
            {
                return;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} never moved to {space}",
            term.0
        );
    }
}

#[test]
fn stream_open_and_end_write_audit_lines_and_polls_write_none() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let id = json!("s-audit");
    open(&mut wire, &id, agent_stream(QUIET));
    let opened = format!(
        "mcp events/stream space={:?} terminal=null name=\"space.agent_events\" result=opened",
        server.space.0
    );
    assert_eq!(stream_lines(&server), std::slice::from_ref(&opened));

    wire.cancel(id);
    wire.sync_streaming();
    let ended = opened.replace("result=opened", "result=ended");
    assert_eq!(stream_lines(&server), [opened, ended]);

    let lines = server.audit.lines();
    let (reply, _) = wire.call_streaming(
        "events/poll",
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}}),
    );
    assert!(reply.get("result").is_some(), "{reply}");
    assert_eq!(server.audit.lines(), lines);
}

/// The `heartbeatMs` the `active` of the stream `id` announces.
fn announced_heartbeat(frames: &[Value], id: &Value) -> u64 {
    frames
        .iter()
        .find(|frame| on(frame, id, ACTIVE))
        .and_then(|frame| frame["params"]["heartbeatMs"].as_u64())
        .unwrap_or_else(|| panic!("no active heartbeatMs: {frames:?}"))
}

#[test]
fn heartbeat_ms_is_clamped_to_its_range_and_defaults_when_absent() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let limits = event_limits();

    let low = open(&mut wire, &json!("s-low"), agent_stream(1));
    assert_eq!(
        announced_heartbeat(&low, &json!("s-low")),
        limits.heartbeat_min_ms
    );

    let high = open(&mut wire, &json!("s-high"), agent_stream(u64::MAX));
    assert_eq!(
        announced_heartbeat(&high, &json!("s-high")),
        limits.heartbeat_max_ms
    );

    let inside = open(&mut wire, &json!("s-in"), agent_stream(QUIET - 1));
    assert_eq!(announced_heartbeat(&inside, &json!("s-in")), QUIET - 1);

    let absent = open(
        &mut wire,
        &json!("s-none"),
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}}),
    );
    assert_eq!(
        announced_heartbeat(&absent, &json!("s-none")),
        limits.heartbeat_default_ms
    );

    let null = open(
        &mut wire,
        &json!("s-null"),
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}, "heartbeatMs": null}),
    );
    assert_eq!(
        announced_heartbeat(&null, &json!("s-null")),
        limits.heartbeat_default_ms
    );
}

#[test]
fn the_shipped_heartbeat_limits_are_5s_to_300s_default_30s() {
    let limits = EventLimits::default();
    assert_eq!(limits.heartbeat_min_ms, 5_000);
    assert_eq!(limits.heartbeat_max_ms, 300_000);
    assert_eq!(limits.heartbeat_default_ms, 30_000);
    assert_eq!(limits.stream_flush_bytes, 1_048_576);
}

#[test]
fn events_stream_refuses_bad_params_with_32602_and_an_unknown_name_with_32023() {
    let server = start();
    let mut wire = cwd_wire(&server);
    let agent = |extra: Value| {
        let mut params = json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        params
    };
    let bad = [
        agent(json!({"heartbeatMs": -1})),
        agent(json!({"heartbeatMs": "soon"})),
        agent(json!({"heartbeatMs": 1.5})),
        agent(json!({"cursor": "not-a-cursor"})),
        agent(json!({"cursor": "1.2.3"})),
        agent(json!({"maxAgeMs": -5})),
        json!({"input": {"topics": ["agent/*"]}}),
        json!({"name": "space.agent_events"}),
        json!({"name": "space.agent_events", "input": {"topics": []}}),
        json!({"name": "space.agent_events", "input": {"topics": ["terminal.*"]}}),
        json!({"name": "space.agent_events", "input": [["agent/*"]]}),
        json!({"name": "panel.created", "input": "text"}),
    ];
    for (n, params) in bad.into_iter().enumerate() {
        let (reply, _) =
            wire.call_with_id(json!(format!("s-bad-{n}")), "events/stream", params.clone());
        assert_eq!(reply["error"]["code"], -32602, "{params}: {reply}");
    }
    let (reply, _) = wire.call_with_id(
        json!("s-unknown"),
        "events/stream",
        json!({"name": "no.such.type"}),
    );
    assert_eq!(reply["error"]["code"], -32023, "{reply}");
    assert_eq!(reply["error"]["data"]["kind"], "event", "{reply}");
}

#[test]
fn a_flush_budget_cut_loses_and_repeats_no_event() {
    // A one-byte flush budget takes one item per flush, so every event rides its own flush.
    // The wire can't show where one flush ends, so this test pins that the budget reaches the
    // flush and that streaming goes on whole across the cuts; the cap and the retry boundary
    // are asserted on the flush batch itself in `rpc/server/mcp_events.rs`'s unit tests.
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                events: EventLimits {
                    stream_flush_bytes: 1,
                    ..event_limits()
                },
                ..options()
            },
            ..PanelServerConfig::default()
        },
        backend(),
    );
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    let id = json!("s-cut");
    open(&mut wire, &id, agent_stream(QUIET));
    let mut last = 0;
    for n in 0..6 {
        last = emit(&server, &server.space, &format!("agent/cut{n}")).seq;
    }
    let frames = gather(&mut wire, Vec::new(), |frames| {
        frames
            .iter()
            .any(|frame| on(frame, &id, EVENT) && event_seq(frame) == last)
    });
    let seqs: Vec<u64> = frames
        .iter()
        .filter(|frame| on(frame, &id, EVENT))
        .map(event_seq)
        .collect();
    assert_eq!(seqs, (last - 5..=last).collect::<Vec<_>>(), "{frames:?}");
}

/// Sends a `subscribe_events` call OpenCode stamped, under `id`.
fn send_session_subscribe(wire: &mut McpWire, id: &str) {
    let mut meta = modern_meta();
    meta["ai.opencode/sessionID"] = json!("ses_PUSH-377");
    let params = json!({
        "name": "subscribe_events",
        "arguments": {"topics": ["agent/*"]},
        "_meta": meta,
    });
    wire.send(&json!({"jsonrpc": "2.0", "id": id, "method": "tools/call", "params": params}));
}

#[test]
fn sessions_exclude_push() {
    let inbox = Arc::new(FakeAgentInbox::new());
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            agent_inbox: Some(Arc::clone(&inbox) as _),
            ..config()
        },
        backend(),
    );
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let caller = McpCaller {
        agent_program: Some("opencode".to_owned()),
        ..cwd_caller(&server)
    };
    let mut wire = McpWire::open(&server, caller, Era::Modern);
    wire.wait_loaded();
    let code = |reply: &Value| reply["result"]["structuredContent"]["error"]["code"].clone();

    // A stream open on the channel refuses the session.
    open(&mut wire, &json!("s-1"), agent_stream(QUIET));
    send_session_subscribe(&mut wire, "c-1");
    let refused = wire.recv();
    assert!(
        refused.to_string().contains("delivery_mode_active"),
        "{refused}"
    );
    assert!(
        server.delivery().subscriptions.is_empty(),
        "{}",
        code(&refused)
    );
    wire.cancel(json!("s-1"));
    wire.sync_streaming();

    // A stream asked for while the check is out is refused once the subscription is made.
    let hold = inbox.hold_checks();
    send_session_subscribe(&mut wire, "c-2");
    assert!(wait_until(ANSWER_WAIT, || inbox.checks().len() == 1));
    wire.send_with_id(json!("s-2"), "events/stream", agent_stream(QUIET));
    drop(hold);
    let subscribed = wire.recv();
    assert_eq!(subscribed["id"], "c-2", "{subscribed}");
    assert_eq!(subscribed["result"]["isError"], false, "{subscribed}");
    let refused = wire.recv();
    assert_eq!(refused["error"]["code"], -32030, "{refused}");
    assert_eq!(refused["error"]["data"], json!({"mode": "prompt"}));
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

#[test]
fn inbox_and_push_exclude() {
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            agent_inbox: Some(Arc::new(FakeAgentInbox::new())),
            ..config()
        },
        backend(),
    );
    server.spawn_terminal();
    let term = agent_terminal(&server);
    server.control.set_agent(
        &term,
        Some(AgentStatus {
            app: Some("claude-code".to_owned()),
            ..AgentStatus::new(AgentState::Idle)
        }),
    );
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains("claude-code"))
    });
    let caller = McpCaller {
        agent_socket: Some("/scratch/claude.sock".to_owned()),
        ..terminal_caller(&server, &term)
    };
    let mut wire = McpWire::open(&server, caller, Era::Modern);
    wire.wait_loaded();
    let subscribed = wire.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(subscribed.body["delivery"], "inbox", "{subscribed:?}");

    let (reply, _) = wire.call_with_id(json!("s-x"), "events/stream", agent_stream(QUIET));
    assert_eq!(reply["error"]["code"], -32030, "{reply}");
    assert_eq!(
        reply["error"]["message"],
        "Delivery mode conflict: this agent already receives events through subscribe_events; call unsubscribe_events first"
    );
    assert_eq!(reply["error"]["data"], json!({"mode": "prompt"}), "{reply}");

    assert!(!wire.tool("unsubscribe_events", json!({})).is_error);
    open(&mut wire, &json!("s-y"), agent_stream(QUIET));
    let (refused, _) = wire.tool_streaming("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "delivery_mode_active", "{refused:?}");
    assert!(
        refused.body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("this agent receives events through an events/stream push;"),
        "{refused:?}"
    );
}

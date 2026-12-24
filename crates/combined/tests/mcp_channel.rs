#![cfg(feature = "test-support")]
//! The MCP channel in the server loop: `mcp_open`, the cap, the frames before it, the closed
//! channel's slot and the order of the replies.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::io::{BufReader, Cursor, Read, Write};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, JsonRpcMessage, Mcp, McpCaller, McpOpen, RequestId,
    WatchTerminals,
};
use combined::core::PanelApiError;
use combined::model::Scope;
use combined::rpc::ServeOptions;
use combined::testing::{FixedHostTrust, ANSWER_WAIT};
use daemon_support::{wait_until, WireClient, BEFORE_HANDSHAKE_TIMEOUT};
use mcp_era::Era;
use mcp_support::{cwd_caller, tool_result, wire_options, HeldBytes, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::json;
use std::os::unix::net::UnixStream;

fn server_with(options: ServeOptions) -> PanelServer {
    PanelServer::start(PanelServerConfig {
        options,
        ..PanelServerConfig::default()
    })
}

/// A server with a terminal in its project folder, which makes the folder a space.
fn server() -> PanelServer {
    let server = server_with(wire_options());
    server.spawn_terminal();
    server
}

fn ping() -> serde_json::Value {
    json!({"jsonrpc": "2.0", "id": 1, "method": "ping"})
}

#[test]
fn a_blocked_writer_coalesces_a_catalogue_reversion_without_queueing_notices() {
    blocked_writer_catalogue(false);
}

#[test]
fn a_blocked_writer_sends_one_surviving_catalogue_notice_when_drained_without_requests() {
    blocked_writer_catalogue(true);
}

fn blocked_writer_catalogue(survives: bool) {
    const CHANGED: &str = "notifications/events/list_changed";
    let trust = Arc::new(FixedHostTrust::new());
    let install = |name: &str, events: serde_json::Value| {
        trust.install(Scope::Host, &[("plugin.json", &json!({
            "version":1, "name":name, "release":"1.0.0",
            "panels":{"card":{"title":"Card","produces":"combine/log@1","loader":"card.js"}},
            "events":events
        }).to_string())]);
    };
    let declaration = json!({
        "description":"Reply padding","schema":{"type":"object","properties":{"pad":{"const":"x".repeat(15_000)}}},"emitters":["agent"]
    });
    for n in 0..12 {
        install(
            &format!("large{n:02}"),
            json!({
                "a":declaration, "b":declaration, "c":declaration, "d":declaration
            }),
        );
    }
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust.clone()),
        options: ServeOptions {
            write_timeout: Duration::from_secs(30),
            ..wire_options()
        },
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    let mut witness = McpWire::open(&server, cwd_caller(&server), Era::Modern);
    panel_support::settled_read_count(&server.store, &server.space, "plugins.lock.json", 2);
    witness.call("tools/list", json!({}));

    let mut socket = daemon_support::connect_and_never_read(&server.socket);
    let held = HeldBytes::cap(&socket);
    socket.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    combine_protocol::write_message(
        &mut socket,
        &ClientMessage::McpOpen(McpOpen {
            request: RequestId(1),
            caller: cwd_caller(&server),
        }),
    )
    .unwrap();
    assert!(matches!(
        combine_protocol::read_message::<DaemonMessage, _>(&mut socket).unwrap(),
        Some(DaemonMessage::McpOpened(_))
    ));
    let send =
        |socket: &mut UnixStream, id, method| {
            let message = JsonRpcMessage::new(json!({
            "jsonrpc":"2.0", "id":id,"method":method, "params":{"_meta":mcp_era::modern_meta()}
        }).to_string()).unwrap();
            combine_protocol::write_message(socket, &ClientMessage::Mcp(Mcp { message })).unwrap();
        };
    send(&mut socket, 11, "events/list");
    let mut header = [0; 4];
    socket.read_exact(&mut header).unwrap();
    let length = u32::from_be_bytes(header) as usize;
    assert!(
        length > held.total() + header.len(),
        "the list frame ({length}) must still be in progress after the header is read ({held})"
    );

    // The witness proves each change was accepted while the first reply was still blocking
    // the slow channel's writer. The slow channel sends no requests.
    install(
        "pulse",
        json!({"ready":{"description":"Pulse","schema":{"type":"object"},"emitters":["agent"]}}),
    );
    assert_eq!(witness.recv()["method"], CHANGED);
    if survives {
        install(
            "pulse",
            json!({"later":{"description":"Final pulse","schema":{"type":"object"},"emitters":["agent"]}}),
        );
    } else {
        trust.uninstall(&Scope::Host, "pulse");
    }
    assert_eq!(witness.recv()["method"], CHANGED);

    let read = |input: &mut dyn Read| {
        let Some(DaemonMessage::Mcp(frame)) =
            combine_protocol::read_message::<DaemonMessage, _>(input).unwrap()
        else {
            panic!("expected a JSON-RPC frame");
        };
        serde_json::from_str::<serde_json::Value>(frame.message.as_str()).unwrap()
    };
    assert_eq!(read(&mut Cursor::new(header).chain(&mut socket))["id"], 11);
    if survives {
        assert_eq!(read(&mut socket), json!({"jsonrpc":"2.0","method":CHANGED}));
        // Allow several housekeeping turns without any new frame or registry update.
        socket
            .set_read_timeout(Some(ServeOptions::default().housekeeping * 4))
            .unwrap();
        let error = socket.read(&mut [0]).expect_err("no second notice or EOF");
        assert!(matches!(
            error.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ));
        return;
    }
    for id in [12, 13] {
        send(&mut socket, id, "tools/list");
        assert_eq!(
            read(&mut socket)["id"],
            id,
            "the net reversion must leave no notice"
        );
    }
    install("pulse", json!({"ready":declaration}));
    assert_eq!(read(&mut socket), json!({"jsonrpc":"2.0","method":CHANGED}));
}

#[test]
fn mcp_open_names_the_terminals_space() {
    let server = server_with(wire_options());
    let other = server.dir.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let term = server.spawn_terminal_in(&other);
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));

    // The terminal names `other`, the working directory names the project folder: the terminal
    // wins.
    let caller = McpCaller {
        terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_string()),
        terminal_socket: Some(socket),
        cwd: Some(server.space.0.clone()),
        agent_socket: None,
        agent_program: None,
    };
    let wire = McpWire::open(&server, caller, Era::Legacy);
    assert_eq!(wire.space, other.to_str().unwrap());
}

#[test]
fn a_second_mcp_open_is_refused() {
    let server = server();
    let mut wire = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    let error = wire.try_open(cwd_caller(&server)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "the MCP channel is already open on this connection"
    );
    let reply = wire.call("ping", json!({}));
    assert_eq!(reply["result"], json!({}));
}

#[test]
fn mcp_frames_before_mcp_open_are_ignored() {
    let server = server();
    let mut wire = McpWire::unopened(WireClient::open(&server.socket).0);
    wire.send(&ping());
    assert!(wire.recv_within(Duration::from_millis(300)).is_none());

    let mut client = wire.into_client();
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(7),
    }));
    assert!(matches!(client.recv(), DaemonMessage::Terminals(_)));
}

#[test]
fn mcp_open_without_a_match_is_unknown_caller() {
    let server = server();
    let mut wire = McpWire::unopened(WireClient::open(&server.socket).0);
    let nowhere = McpCaller {
        terminal_id: None,
        terminal_socket: None,
        cwd: Some("/nowhere".to_string()),
        agent_socket: None,
        agent_program: None,
    };
    let error = wire.try_open(nowhere).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownCaller);
    assert_eq!(error.message, "no terminal or space matches the caller");
    // A refused open may be retried on the same connection.
    assert!(wire.try_open(cwd_caller(&server)).is_ok());
}

#[test]
fn a_terminal_with_an_empty_cwd_does_not_make_every_caller_match() {
    let server = server();
    let term = server.spawn_terminal_in(std::path::Path::new(""));
    wait_listed(&server, &term);
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));
    let mut wire = McpWire::unopened(WireClient::open(&server.socket).0);
    let nowhere = McpCaller {
        terminal_id: None,
        terminal_socket: None,
        cwd: Some("/nowhere".to_string()),
        agent_socket: None,
        agent_program: None,
    };
    let error = wire.try_open(nowhere).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownCaller);
    // The terminal itself names the empty space, which holds no panels: it counts as no
    // terminal.
    let in_empty = McpCaller {
        terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_string()),
        terminal_socket: Some(socket),
        cwd: None,
        agent_socket: None,
        agent_program: None,
    };
    let error = wire.try_open(in_empty).unwrap_err();
    assert_eq!(error.code, ErrorCode::UnknownCaller);
    assert!(wire.try_open(cwd_caller(&server)).is_ok());
}

/// Waits until the server's terminal list holds `term`.
fn wait_listed(server: &PanelServer, term: &combine_protocol::TermId) {
    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    let listed = wait_until(ANSWER_WAIT, || {
        matches!(
            client.recv_within(Duration::from_millis(50)),
            Some(DaemonMessage::Terminals(list)) if list.terminals.iter().any(|t| t.id == *term)
        )
    });
    assert!(listed, "{term:?} was never listed");
}

#[test]
fn mcp_open_beyond_the_cap_is_refused() {
    let server = server_with(ServeOptions {
        max_mcp_connections: 2,
        ..wire_options()
    });
    server.spawn_terminal();
    let _first = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    let _second = McpWire::open(&server, cwd_caller(&server), Era::Legacy);

    let mut third = McpWire::unopened(WireClient::open(&server.socket).0);
    let error = third.try_open(cwd_caller(&server)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "too many MCP connections; the limit is 2");
    assert_eq!(server.server.stats().mcp_channels(), 2);
}

#[test]
fn a_closed_channel_frees_its_slot_within_1s() {
    let server = server_with(ServeOptions {
        max_mcp_connections: 2,
        ..wire_options()
    });
    server.spawn_terminal();
    let stats = server.server.stats();
    let first = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    let _second = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    assert_eq!(stats.mcp_channels(), 2);

    drop(first.into_client());
    assert!(
        wait_until(Duration::from_secs(1), || stats.mcp_channels() == 1),
        "the closed channel kept its slot"
    );
    let mut again = McpWire::unopened(WireClient::open(&server.socket).0);
    assert!(again.try_open(cwd_caller(&server)).is_ok());
}

#[test]
fn mcp_connections_take_no_client_slot() {
    let server = server_with(ServeOptions {
        max_connections: 1,
        ..wire_options()
    });
    server.spawn_terminal();
    let _channel = McpWire::open(&server, cwd_caller(&server), Era::Legacy);

    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    assert!(matches!(client.recv(), DaemonMessage::Terminals(_)));

    let third = WireClient::connect(&server.socket);
    third.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
}

fn a_connection_that_queues_more_than_16_requests_is_disconnected(era: Era) {
    let server = server_with(ServeOptions {
        mcp_wait: Duration::from_secs(2),
        ..wire_options()
    });
    server.spawn_terminal();
    let mut wire = McpWire::open(&server, cwd_caller(&server), era);
    wire.wait_loaded();
    let _hold = server.check.hold("graph TD; A-->B");
    wire.send_call(
        "create_panel",
        json!({"renderer": "mermaid", "content": "graph TD; A-->B"}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the first call never reached its wait"
    );

    // One request runs and 16 may wait: the 18th is one too many.
    for n in 0..17 {
        wire.send(&json!({"jsonrpc": "2.0", "id": 100 + n, "method": "ping"}));
    }
    wire.into_client().expect_closed();
}

both_eras!(a_connection_that_queues_more_than_16_requests_is_disconnected);

fn mcp_replies_keep_request_order(era: Era) {
    let server = server();
    let mut wire = McpWire::open(&server, cwd_caller(&server), era);
    wire.wait_loaded();
    let hold = server.check.hold("graph TD; A-->B");
    let slow = wire.send_call(
        "create_panel",
        json!({"renderer": "mermaid", "content": "graph TD; A-->B"}),
    );
    let second = wire.send_call("list_panels", json!({}));
    let third = wire.send_call("list_panels", json!({}));

    let ids: Vec<u64> = (0..3)
        .map(|_| wire.recv()["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [slow, second, third]);
    drop(hold);
}

both_eras!(mcp_replies_keep_request_order);

fn a_closed_connections_queued_calls_never_run_and_its_slot_frees(era: Era) {
    const SRC1: &str = "graph TD; A-->B";
    let server = server_with(ServeOptions {
        mcp_wait: Duration::from_secs(30),
        mcp_poll: Duration::from_millis(10),
        ..wire_options()
    });
    server.spawn_terminal();
    let stats = server.server.stats();
    let mut wire = McpWire::open(&server, cwd_caller(&server), era);
    wire.wait_loaded();
    let hold = server.check.hold(SRC1);
    server
        .panels
        .create(
            &server.space,
            combined::core::PanelCreate {
                id: Some("keep".to_string()),
                lifetime: combined::model::Lifetime::Persistent,
                body: combined::model::PanelBody::Static(combine_protocol::Renderer::Markdown),
                title: None,
                idempotency_key: None,
                created_by: None,
                placement: None,
                content: "kept".to_string(),
            },
        )
        .unwrap();

    wire.send_call(
        "create_panel",
        json!({"id": "q1", "renderer": "mermaid", "content": SRC1}),
    );
    for id in ["q2", "q3", "q4"] {
        wire.send_call(
            "create_panel",
            json!({"id": id, "renderer": "markdown", "content": id}),
        );
    }
    wire.send_call("remove_panel", json!({"panel": "keep"}));

    assert!(
        wait_until(ANSWER_WAIT, || server
            .panels
            .status(&server.space, "q1")
            .is_ok()),
        "q1 was never created"
    );
    drop(wire.into_client());

    assert!(
        // Tight on purpose: the call's 30 s wait would also free the slot, so a long bound
        // couldn't tell a prompt release on close from one at the call's deadline.
        wait_until(Duration::from_secs(1), || stats.mcp_channels() == 0),
        "the closed connection's tool thread kept its slot"
    );
    for id in ["q2", "q3", "q4"] {
        assert!(
            matches!(
                server.panels.status(&server.space, id),
                Err(PanelApiError::UnknownPanel { .. })
            ),
            "{id} was created"
        );
    }
    let keep = server.panels.status(&server.space, "keep").unwrap();
    assert_ne!(keep.state, combine_protocol::PanelState::Removed);
    let lines = server.audit.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].contains(r#"panel="q1""#), "{}", lines[0]);
    assert!(lines[0].contains("state=validating"), "{}", lines[0]);
    drop(hold);
}

both_eras!(a_closed_connections_queued_calls_never_run_and_its_slot_frees);

const HELD: &str = "graph TD; A-->B";

/// A server whose tool calls may wait long enough for a held check, with a loaded space.
fn cancel_rig(era: Era) -> (PanelServer, McpWire) {
    let server = server_with(ServeOptions {
        mcp_wait: Duration::from_secs(30),
        mcp_poll: Duration::from_millis(10),
        ..wire_options()
    });
    server.spawn_terminal();
    let mut wire = McpWire::open(&server, cwd_caller(&server), era);
    wire.wait_loaded();
    (server, wire)
}

fn audit_names(server: &PanelServer, panel: &str) -> bool {
    let needle = format!(r#"panel="{panel}""#);
    server
        .audit
        .lines()
        .iter()
        .any(|line| line.contains(&needle))
}

fn a_cancelled_waiting_request_is_dropped_unrun(era: Era) {
    let (server, mut wire) = cancel_rig(era);
    let hold = server.check.hold(HELD);
    let c1 = wire.send_call(
        "create_panel",
        json!({"id": "c1", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the first call never reached its wait"
    );
    let c2 = wire.send_call(
        "create_panel",
        json!({"id": "c2", "renderer": "markdown", "content": "c2"}),
    );
    let list = wire.send_call("list_panels", json!({}));
    wire.cancel(json!(c2));
    wire.sync();
    drop(hold);

    let ids: Vec<u64> = (0..2)
        .map(|_| wire.recv()["id"].as_u64().unwrap())
        .collect();
    assert_eq!(ids, [c1, list]);
    assert!(wire.recv_within(Duration::from_millis(300)).is_none());
    assert!(matches!(
        server.panels.status(&server.space, "c2"),
        Err(PanelApiError::UnknownPanel { .. })
    ));
    assert!(audit_names(&server, "c1"));
    assert!(!audit_names(&server, "c2"), "{:?}", server.audit.lines());
}

both_eras!(a_cancelled_waiting_request_is_dropped_unrun);

fn a_cancelled_running_call_finishes_and_sends_no_reply(era: Era) {
    let (server, mut wire) = cancel_rig(era);
    let hold = server.check.hold(HELD);
    let r1 = wire.send_call(
        "create_panel",
        json!({"id": "r1", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the call never reached its wait"
    );
    wire.cancel(json!(r1));
    wire.sync();
    let list = wire.send_call("list_panels", json!({}));
    drop(hold);

    let reply = wire.recv();
    assert_eq!(reply["id"], list, "{reply}");
    let listed = tool_result(&reply);
    assert!(listed.body.to_string().contains("r1"), "{:?}", listed.body);
    assert!(audit_names(&server, "r1"), "{:?}", server.audit.lines());
    assert!(wire.recv_within(Duration::from_millis(300)).is_none());
    server.panels.status(&server.space, "r1").unwrap();
}

both_eras!(a_cancelled_running_call_finishes_and_sends_no_reply);

fn a_cancel_for_an_unknown_or_finished_id_is_ignored(era: Era) {
    let server = server();
    let mut wire = McpWire::open(&server, cwd_caller(&server), era);
    wire.wait_loaded();
    let finished = wire.send_call("list_panels", json!({}));
    assert_eq!(wire.recv()["id"], finished);

    wire.cancel(json!(finished));
    wire.cancel(json!(9999));
    wire.cancel(json!({}));
    wire.cancel(json!("x".repeat(1_100)));
    for params in [json!([]), json!(null)] {
        wire.send(&json!({
            "jsonrpc": "2.0",
            "method": "notifications/cancelled",
            "params": params,
        }));
    }
    wire.send(&json!({"jsonrpc": "2.0", "method": "notifications/cancelled"}));
    wire.sync();

    wire.send(&json!({"jsonrpc": "2.0", "id": finished, "method": "ping"}));
    assert_eq!(wire.recv()["id"], finished);
    assert!(!wire.tool("list_panels", json!({})).is_error);
}

both_eras!(a_cancel_for_an_unknown_or_finished_id_is_ignored);

fn cancels_never_wait_or_count_toward_the_16(era: Era) {
    let (server, mut wire) = cancel_rig(era);
    let hold = server.check.hold(HELD);
    let first = wire.send_call(
        "create_panel",
        json!({"id": "q1", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the call never reached its wait"
    );
    // Notifications fill the 16 waiting slots without 16 replies, which a slow reader of this
    // test could leave unread long enough to be disconnected for.
    for _ in 0..16 {
        wire.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));
    }
    for n in 0..40 {
        wire.cancel(json!(5_000 + n));
    }
    wire.sync();
    drop(hold);

    assert_eq!(wire.recv()["id"], first);
    assert!(wire.recv_within(Duration::from_millis(300)).is_none());
    assert!(!wire.tool("list_panels", json!({})).is_error);
}

both_eras!(cancels_never_wait_or_count_toward_the_16);

/// A `tools/call` that creates the markdown panel `panel`, its `id` written as this raw JSON text.
fn raw_create(era: Era, id: &str, panel: &str) -> String {
    let params = mcp_era::params_in(
        era,
        &format!(
            r#"{{"name":"create_panel","arguments":{{"id":"{panel}","renderer":"markdown","content":"{panel}","placement":"main"}}}}"#
        ),
    );
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{params}}}"#)
}

/// A `notifications/cancelled` whose `requestId` is written as this raw JSON text.
fn raw_cancel(request_id: &str) -> String {
    format!(
        r#"{{"jsonrpc":"2.0","method":"notifications/cancelled","params":{{"requestId":{request_id}}}}}"#
    )
}

/// The ids and cancels are hand-written lines, so a request and its cancel spell one string two
/// ways: JSON string equality, not the escapes, decides the match.
fn a_cancel_matches_a_string_id_by_its_decoded_text(era: Era) {
    let (server, mut wire) = cancel_rig(era);
    let hold = server.check.hold(HELD);
    let first = wire.send_call(
        "create_panel",
        json!({"id": "s0", "renderer": "mermaid", "content": HELD}),
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the first call never reached its wait"
    );
    wire.send_raw(&raw_create(era, r#""\u0061b""#, "s1"));
    wire.send_raw(&raw_create(era, r#""cd""#, "s2"));
    wire.send_raw(&raw_create(era, r#""\/x""#, "s3"));
    wire.send_raw(&raw_create(era, r#""7""#, "s4"));
    wire.send_raw(&raw_create(era, r#""\u0065f""#, "s5"));
    wire.send_raw(&raw_cancel(r#""ab""#));
    wire.send_raw(&raw_cancel(r#""\u0063\u0064""#));
    wire.send_raw(&raw_cancel(r#""/x""#));
    // A number never matches a string: `7` leaves `"7"` waiting.
    wire.send_raw(&raw_cancel("7"));
    wire.sync();
    drop(hold);

    assert_eq!(wire.recv()["id"], first);
    // The requests that ran are answered with their ids exactly as they were written.
    let s4 = wire.recv_raw();
    assert!(s4.contains(r#""id":"7","#), "{s4}");
    let s5 = wire.recv_raw();
    assert!(s5.contains(r#""id":"\u0065f","#), "{s5}");
    for reply in [&s4, &s5] {
        let reply: serde_json::Value = serde_json::from_str(reply).unwrap();
        assert!(!tool_result(&reply).is_error, "{reply}");
    }
    assert!(wire.recv_within(Duration::from_millis(300)).is_none());
    for panel in ["s1", "s2", "s3"] {
        assert!(
            matches!(
                server.panels.status(&server.space, panel),
                Err(PanelApiError::UnknownPanel { .. })
            ),
            "{panel} was created"
        );
        assert!(!audit_names(&server, panel), "{:?}", server.audit.lines());
    }
    for panel in ["s4", "s5"] {
        server.panels.status(&server.space, panel).unwrap();
        assert!(audit_names(&server, panel), "{:?}", server.audit.lines());
    }
}

both_eras!(a_cancel_matches_a_string_id_by_its_decoded_text);

/// A connection closing after a malformed frame keeps its MCP slot until its socket is closed,
/// even when the channel's tool thread has already ended and the writer is stuck on a batch.
#[test]
fn a_closing_mcp_connection_keeps_its_slot_until_its_socket_closes() {
    let server = server_with(ServeOptions {
        max_connections: 1,
        max_mcp_connections: 1,
        mcp_wait: Duration::from_secs(30),
        mcp_poll: Duration::from_millis(10),
        ..wire_options()
    });
    server.spawn_terminal();
    let stats = server.server.stats();
    let panels = server.server.panels();
    assert!(
        wait_until(ANSWER_WAIT, || panels.list(&server.space).is_ok()),
        "the space never loaded"
    );
    for n in 0..99 {
        server
            .panels
            .create(
                &server.space,
                combined::core::PanelCreate {
                    id: Some(format!("p{n:03}")),
                    lifetime: combined::model::Lifetime::Persistent,
                    body: combined::model::PanelBody::Static(combine_protocol::Renderer::Markdown),
                    title: Some("t".repeat(512)),
                    idempotency_key: None,
                    created_by: None,
                    placement: None,
                    content: "x".to_string(),
                },
            )
            .unwrap();
    }

    // A peer that never reads: the list reply fills the socket and the writer keeps its batch.
    let mut stream = UnixStream::connect(&server.socket).unwrap();
    stream.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    combine_protocol::client_handshake(&mut reader, &mut stream).unwrap();
    combine_protocol::write_message(
        &mut stream,
        &ClientMessage::McpOpen(McpOpen {
            request: RequestId(1),
            caller: cwd_caller(&server),
        }),
    )
    .unwrap();
    assert!(matches!(
        combine_protocol::read_message::<DaemonMessage, _>(&mut reader).unwrap(),
        Some(DaemonMessage::McpOpened(_))
    ));
    let send = |stream: &mut UnixStream, text: &str| {
        let message = JsonRpcMessage::new(text.to_string()).unwrap();
        combine_protocol::write_message(stream, &ClientMessage::Mcp(Mcp { message })).unwrap();
    };
    for id in 10..18 {
        send(
            &mut stream,
            &format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"list_panels"}}}}"#
            ),
        );
    }
    let _hold = server.check.hold("graph TD; A-->B");
    send(
        &mut stream,
        r#"{"jsonrpc":"2.0","id":3,"method":"tools/call","params":{"name":"create_panel","arguments":{"renderer":"mermaid","content":"graph TD; A-->B","placement":"main"}}}"#,
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.check.in_flight() == 1),
        "the create never reached the check"
    );

    stream.write_all(&[0, 0, 0, 1, b'!']).unwrap();

    // The tool thread ends within a 50 ms check, while the socket stays open.
    let mut replacement = McpWire::unopened(WireClient::open(&server.socket).0);
    let until = Instant::now() + Duration::from_millis(500);
    while Instant::now() < until {
        let error = replacement.try_open(cwd_caller(&server)).unwrap_err();
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(error.message, "too many MCP connections; the limit is 1");
        assert_eq!(stats.mcp_channels(), 1);
        std::thread::sleep(Duration::from_millis(25));
    }

    // Draining the old socket lets the writer finish and close it, which frees the slot. The
    // drain's reads stay tight (as on main): a socket left open well past the drain would
    // otherwise pass on the long read timeout before the slot check even starts.
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    while let Ok(Some(_)) = combine_protocol::read_message::<DaemonMessage, _>(&mut reader) {}
    assert!(
        // Under the daemon's 10 s write timeout, which would also free the slot.
        wait_until(Duration::from_secs(5), || stats.mcp_channels() == 0),
        "the closed socket's slot was never freed"
    );
    replacement
        .try_open(cwd_caller(&server))
        .expect("the replacement opens once the old socket is closed");
}

/// Waits until the server lists `term` in `space`.
fn wait_placed(server: &PanelServer, term: &combine_protocol::TermId, space: &str) {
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

/// A channel opened for a verified terminal follows it: once the terminal's group moves to
/// another folder, the channel's next create_panel and emit_event land there, while a channel
/// opened by working directory keeps the space it opened in.
#[test]
fn a_terminal_channel_follows_its_terminal_to_another_space() {
    let server = server_with(wire_options());
    let first = std::path::PathBuf::from(&server.space.0);
    let moved = server.dir.path().join("moved");
    std::fs::create_dir_all(moved.join(".git")).unwrap();
    let moved_id = moved.to_str().unwrap().to_string();
    let term = server.spawn_terminal_in(&first);
    server.control.set_group(
        &term,
        Some(combined::model::TermGroup {
            key: "sp1".to_string(),
            space_name: Some("app".to_string()),
            tab_name: Some("agent".to_string()),
        }),
    );
    server.wait_listed(&first);
    let mut agent = McpWire::open(
        &server,
        mcp_support::terminal_caller(&server, &term),
        Era::Legacy,
    );
    assert_eq!(agent.space, server.space.0);
    let mut by_cwd = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
    agent.wait_loaded();

    server
        .control
        .set_foreground_cwd(&term, Some(moved.to_str().unwrap()));
    wait_placed(&server, &term, &moved_id);

    let created = agent.tool(
        "create_panel",
        json!({"id": "notes", "renderer": "markdown", "content": "x"}),
    );
    assert!(!created.is_error, "{created:?}");
    let moved_space = combined::model::SpaceId(moved_id.clone());
    assert!(server
        .store
        .bytes(&moved_space, "panels/notes/panel.json")
        .is_some());
    assert!(server
        .store
        .bytes(&server.space, "panels/notes/panel.json")
        .is_none());

    let emitted = agent.tool("emit_event", json!({"topic": "agent/moved", "payload": {}}));
    assert!(!emitted.is_error, "{emitted:?}");
    let fixed = by_cwd.tool(
        "emit_event",
        json!({"topic": "agent/stayed", "payload": {}}),
    );
    assert!(!fixed.is_error, "{fixed:?}");
    let topics = |space: &combined::model::SpaceId| -> Vec<String> {
        server
            .events(space, None)
            .events
            .into_iter()
            .map(|event| event.topic)
            .collect()
    };
    assert!(topics(&moved_space).contains(&"agent/moved".to_string()));
    assert!(!topics(&server.space).contains(&"agent/moved".to_string()));
    assert!(topics(&server.space).contains(&"agent/stayed".to_string()));
    assert!(!topics(&moved_space).contains(&"agent/stayed".to_string()));
}

/// A create in flight when its terminal moves stays in the space it started in: the panel is
/// written there and the reply is that panel, never the same ID in the new space.
#[test]
fn a_create_in_flight_when_its_terminal_moves_stays_in_its_space() {
    let server = server_with(wire_options());
    let first = std::path::PathBuf::from(&server.space.0);
    let moved = server.dir.path().join("moved");
    std::fs::create_dir_all(moved.join(".git")).unwrap();
    let moved_id = moved.to_str().unwrap().to_string();
    let moved_space = combined::model::SpaceId(moved_id.clone());

    // The other space already holds a panel with the same ID.
    let resident = server.spawn_terminal_in(&moved);
    wait_placed(&server, &resident, &moved_id);
    let mut there = McpWire::open(
        &server,
        McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(moved_id.clone()),
            agent_socket: None,
            agent_program: None,
        },
        Era::Legacy,
    );
    there.wait_loaded();
    let made = there.tool(
        "create_panel",
        json!({"id": "notes", "renderer": "markdown", "content": "x", "title": "destination"}),
    );
    assert!(!made.is_error, "{made:?}");

    let term = server.spawn_terminal_in(&first);
    server.control.set_group(
        &term,
        Some(combined::model::TermGroup {
            key: "sp1".to_string(),
            space_name: Some("app".to_string()),
            tab_name: Some("agent".to_string()),
        }),
    );
    wait_placed(&server, &term, &server.space.0);
    let mut agent = McpWire::open(
        &server,
        mcp_support::terminal_caller(&server, &term),
        Era::Legacy,
    );
    agent.wait_loaded();

    let source = "flowchart LR\n  a --> b";
    let hold = server.check.hold(source);
    let id = agent.send_call(
        "create_panel",
        json!({"id": "notes", "renderer": "mermaid", "content": source, "title": "origin"}),
    );
    assert!(wait_until(ANSWER_WAIT, || server.check.in_flight() == 1));
    server
        .control
        .set_foreground_cwd(&term, Some(moved.to_str().unwrap()));
    wait_placed(&server, &term, &moved_id);
    hold.release();

    let reply = agent.recv();
    assert_eq!(reply["id"], id, "{reply}");
    let created = tool_result(&reply);
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["title"], "origin", "{:?}", created.body);
    assert_eq!(created.body["renderer"], "mermaid", "{:?}", created.body);
    let home = String::from_utf8(
        server
            .store
            .bytes(&server.space, "panels/notes/panel.json")
            .unwrap(),
    )
    .unwrap();
    assert!(home.contains("origin"), "{home}");
    let away = String::from_utf8(
        server
            .store
            .bytes(&moved_space, "panels/notes/panel.json")
            .unwrap(),
    )
    .unwrap();
    assert!(away.contains("destination"), "{away}");

    // The channel's next call is in the new space.
    let listed = agent.tool("list_panels", json!({}));
    assert_eq!(listed.body["space"], moved_id.as_str(), "{:?}", listed.body);
}

//! The real `combine mcp` binary over stdio, against an in-process daemon.

mod shim_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{ClientMessage, CreatedBy, DaemonMessage, McpCaller, McpOpen, RequestId};
use combined::adapters::loader::DiagramLimits;
use combined::core::{parse_view_panel, EventLimits, BUILT_IN_TYPES};
use combined::model::{BusEvent, EventSource, Provenance, SpaceId};
use combined::ports::{DiagramCheck, DiagramFailure, DiagramVerdict, FailureCode, ScratchDir};
use combined::rpc::ServeOptions;
use combined::testing::{attach, read_until_tail, wait_until, FakeConfig, WireClient, ANSWER_WAIT};
use serde_json::{json, Value};
use shim_support::{
    tool_reply, PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck, MODERN_META,
};

const MERMAID: &str = "graph TD; A-->B";
const OTHER_MERMAID: &str = "graph TD; B-->C";
const BROKEN: &str = "graph TD; A-->";
/// The source of the `syntax` fixture that `combined`'s `tests/diagram_check.rs` asserts the
/// position 6:3 for.
const PELE_BROKEN: &str =
    "classDiagram\n  class Animal {\n    +String name\n  }\n  Animal <|-- Dog\n  @@@ not a statement\n";
const PELE_VALID: &str = "classDiagram\n  class Animal\n  class Dog\n  Animal <|-- Dog\n";

fn options(mcp_wait: Duration) -> ServeOptions {
    ServeOptions {
        mcp_wait,
        mcp_poll: Duration::from_millis(10),
        ..ServeOptions::default()
    }
}

fn server_with(options: ServeOptions) -> PanelServer {
    PanelServer::start(PanelServerConfig {
        options,
        diagram: TestDiagramCheck::Fake,
        ..PanelServerConfig::default()
    })
}

/// A server with a terminal in its project folder, whose space the daemon already lists.
fn server() -> PanelServer {
    server_ready(server_with(options(Duration::from_millis(200))))
}

/// The daemon's real diagram check, built as `combined serve` builds it.
fn pele() -> Arc<dyn DiagramCheck> {
    combined::wiring::diagram::build(DiagramLimits::default())
}

fn server_ready(server: PanelServer) -> PanelServer {
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
}

/// A shim for the project folder, once its space has read its panels.
fn shim_for(server: &PanelServer) -> Shim {
    let mut shim = Shim::spawn(server, ShimEnv::new(server));
    shim.wait_loaded();
    shim
}

fn failure(line: u32, column: u32) -> DiagramVerdict {
    DiagramVerdict::Failed(DiagramFailure {
        code: FailureCode::Syntax,
        message: "unexpected end of input".to_string(),
        line: Some(line),
        column: Some(column),
        snippet: None,
    })
}

fn mermaid(source: &str) -> Value {
    json!({"renderer": "mermaid", "content": source, "placement": "main"})
}

fn status_of(shim: &mut Shim, panel: &str) -> Value {
    let status = shim.call_tool("panel_status", json!({"panel": panel}));
    assert!(!status.is_error, "{status:?}");
    status.body
}

// AC1

#[test]
fn tools_list_through_the_shim_is_exactly_the_registry() {
    let server = server();
    let mut shim = shim_for(&server);
    let reply = shim.request("tools/list", json!({}));
    let names: Vec<&str> = reply["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "create_panel",
            "update_panel",
            "show_diagram",
            "panel_status",
            "list_panels",
            "remove_panel",
            "emit_event",
            "list_event_topics",
            "run_loader",
            "list_sources",
            "subscribe_events",
            "unsubscribe_events",
            "refresh_panel",
            "list_kinds",
            "get_kind",
            "list_tiles",
            "respond",
            "tracker_add",
            "tracker_update",
            "tracker_remove",
            "tracker_list",
            "show_file",
            "page_check",
            "page_read",
            "page_act"
        ]
    );
    for tool in reply["result"]["tools"].as_array().unwrap().iter().skip(6) {
        assert!(!tool["description"].as_str().unwrap().is_empty());
    }
}

#[test]
fn an_item_is_registered_through_the_shim() {
    let server = server();
    let mut shim = shim_for(&server);
    let added = shim.call_tool(
        "tracker_add",
        json!({"title": "Review the retry change", "status": "waiting_on_operator"}),
    );
    assert!(!added.is_error, "{added:?}");
    let listed = shim.call_tool("tracker_list", json!({}));
    assert!(!listed.is_error, "{listed:?}");
    assert_eq!(listed.body["items"][0]["id"], added.body["item"]["id"]);
    assert_eq!(listed.body["items"][0]["title"], "Review the retry change");
}

// AC12

#[test]
fn a_dual_era_client_probes_server_discover_and_works_in_the_modern_era() {
    let server = server();
    let mut shim = shim_for(&server);

    let discover = shim.request_modern("server/discover", json!({}));
    let result = &discover["result"];
    assert_eq!(result["resultType"], "complete", "{discover}");
    assert_eq!(result["supportedVersions"], json!(["2026-07-28"]));
    assert_eq!(result["capabilities"]["tools"], json!({}));
    assert_eq!(
        result["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "combine"
    );

    let listed = shim.request_modern("tools/list", json!({}));
    assert_eq!(listed["result"]["resultType"], "complete", "{listed}");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 25);

    // A cancel for an id the server doesn't know gets no reply and doesn't disturb the channel.
    shim.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": 9_999},
    }));
    let created = shim.request_modern(
        "tools/call",
        json!({"name": "create_panel", "arguments": mermaid(MERMAID)}),
    );
    assert_eq!(created["result"]["resultType"], "complete", "{created}");
    assert_eq!(
        created["result"]["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
        "combine"
    );
    let created = tool_reply(&created);
    assert!(!created.is_error, "{created:?}");
    let panel = created.body["panel"].as_str().unwrap().to_string();
    let status = status_of(&mut shim, &panel);
    assert_eq!(status["panel"], panel.as_str());
}

#[test]
fn a_dual_era_client_retries_after_32022() {
    let server = server();
    let mut shim = shim_for(&server);

    let mut meta: Value = serde_json::from_str(MODERN_META).unwrap();
    meta["io.modelcontextprotocol/protocolVersion"] = json!("2099-01-01");
    let refused = shim.request("tools/list", json!({"_meta": meta}));
    assert_eq!(refused["error"]["code"], -32022, "{refused}");
    assert_eq!(refused["error"]["data"]["requested"], "2099-01-01");
    let supported = refused["error"]["data"]["supported"].as_array().unwrap();
    assert!(!supported.is_empty(), "{refused}");

    meta["io.modelcontextprotocol/protocolVersion"] = supported[0].clone();
    let retried = shim.request("tools/list", json!({"_meta": meta}));
    assert_eq!(retried["result"]["resultType"], "complete", "{retried}");
    assert_eq!(retried["result"]["tools"].as_array().unwrap().len(), 25);
}

#[test]
fn a_legacy_client_still_works() {
    let server = server();
    let mut shim = shim_for(&server);

    let initialized = shim.request(
        "initialize",
        json!({
            "protocolVersion": "2025-06-18",
            "capabilities": {},
            "clientInfo": {"name": "legacy-client", "version": "0"},
        }),
    );
    assert!(initialized["result"]["protocolVersion"].is_string());
    assert!(initialized["result"].get("resultType").is_none());
    assert!(shim.request("ping", json!({}))["result"].is_object());

    let listed = shim.request("tools/list", json!({}));
    assert!(listed["result"].get("resultType").is_none(), "{listed}");
    assert_eq!(listed["result"]["tools"].as_array().unwrap().len(), 25);

    let created = shim.request(
        "tools/call",
        json!({"name": "create_panel", "arguments": mermaid(MERMAID)}),
    );
    assert!(created["result"].get("resultType").is_none(), "{created}");
    assert!(created["result"].get("_meta").is_none(), "{created}");
    let created = tool_reply(&created);
    assert!(!created.is_error, "{created:?}");
}

// AC2

fn assert_a_broken_diagram_fails_with_a_position(
    server: &PanelServer,
    source: &str,
    line: u64,
    column: u64,
) {
    let mut shim = shim_for(server);
    let started = Instant::now();
    let created = shim.call_tool("create_panel", mermaid(source));
    let elapsed = started.elapsed();
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["state"], "failed", "{}", created.body);
    assert_eq!(created.body["error"]["line"], line, "{}", created.body);
    assert_eq!(created.body["error"]["column"], column, "{}", created.body);
    assert!(elapsed < Duration::from_secs(5), "took {elapsed:?}");
}

#[test]
fn broken_mermaid_fails_with_line_and_column_within_5s() {
    let server = server_ready(server_with(ServeOptions::default()));
    server.check.answer(BROKEN, Ok(failure(2, 5)));
    assert_a_broken_diagram_fails_with_a_position(&server, BROKEN, 2, 5);
}

#[test]
fn broken_mermaid_fails_with_line_and_column_within_5s_with_pele() {
    let server = server_ready(PanelServer::start(PanelServerConfig {
        diagram: TestDiagramCheck::Built(pele),
        ..PanelServerConfig::default()
    }));
    // Pele starts its engine beside the server: the timed call is the second, on a warm engine.
    let mut warm = shim_for(&server);
    let shown = warm.call_tool(
        "show_diagram",
        json!({"source": PELE_VALID, "placement": "main"}),
    );
    assert!(!shown.is_error, "{shown:?}");
    let id = shown.body["panel"].as_str().unwrap().to_string();
    assert!(
        wait_until(ANSWER_WAIT, || {
            let status = status_of(&mut warm, &id);
            status["state"] == "validated"
        }),
        "the engine never validated a valid diagram"
    );
    drop(warm);
    assert_a_broken_diagram_fails_with_a_position(&server, PELE_BROKEN, 6, 3);
}

// AC3 and AC16

#[test]
fn an_update_validates_at_a_higher_revision() {
    let server = server();
    let mut shim = shim_for(&server);
    let created = shim.call_tool("create_panel", mermaid(MERMAID));
    assert!(!created.is_error, "{created:?}");
    assert_eq!(created.body["state"], "validated");
    let id = created.body["panel"].as_str().unwrap().to_string();
    let r1 = created.body["revision"].as_u64().unwrap();

    let updated = shim.call_tool(
        "update_panel",
        json!({"panel": id, "content": OTHER_MERMAID}),
    );
    assert!(!updated.is_error, "{updated:?}");
    let r2 = updated.body["revision"].as_u64().unwrap();
    assert!(r2 > r1, "{r2} is not above {r1}");
    assert_eq!(updated.body["state"], "validated");
    assert_eq!(updated.body["superseded"], false);

    let old = shim.call_tool("panel_status", json!({"panel": id, "revision": r1}));
    assert_eq!(old.body["superseded"], true, "{:?}", old.body);
    assert_eq!(old.body["revision"], r2);
    let current = shim.call_tool("panel_status", json!({"panel": id, "revision": r2}));
    assert_eq!(current.body["superseded"], false);
}

// AC4

#[test]
fn idempotency_holds_across_a_daemon_restart() {
    let mut server = server();
    let args = json!({
        "renderer": "mermaid",
        "content": MERMAID,
        "idempotency_key": "K",
        "placement": "main",
    });
    let mut first = shim_for(&server);
    let created = first.call_tool("create_panel", args.clone());
    assert!(!created.is_error, "{created:?}");
    let id = created.body["panel"].as_str().unwrap().to_string();
    first.close_stdin();
    assert!(first.wait_exit(ANSWER_WAIT).success());

    server.restart();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let mut second = shim_for(&server);
    let again = second.call_tool("create_panel", args.clone());
    assert!(!again.is_error, "{again:?}");
    assert_eq!(again.body["panel"], id.as_str());

    let removed = second.call_tool("remove_panel", json!({"panel": id}));
    assert_eq!(removed.body["state"], "removed", "{removed:?}");
    let renewed = second.call_tool("create_panel", args);
    assert!(!renewed.is_error, "{renewed:?}");
    assert_ne!(renewed.body["panel"], id.as_str());
}

// AC5

#[test]
fn the_caller_resolves_by_terminal_only_on_the_daemons_socket() {
    let server = server();
    let work = std::path::PathBuf::from(&server.space.0);
    let w2 = server.dir.path().join("w2");
    std::fs::create_dir_all(w2.join(".git")).unwrap();
    let term = server.spawn_terminal_in(&w2);
    server.wait_listed(&w2);
    let id = term.0.strip_prefix("fake:").unwrap().to_string();
    let daemon_socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&daemon_socket));
    let elsewhere = server.dir.path().join("elsewhere");
    let wrong_socket = server
        .dir
        .sock("not-the-daemon.sock")
        .to_str()
        .unwrap()
        .to_string();

    let space_of = |env: ShimEnv| -> String {
        let mut shim = Shim::spawn(&server, env);
        let listed = shim.wait_loaded();
        listed.body["space"].as_str().unwrap().to_string()
    };
    let terminal = |socket: &str| ShimEnv {
        terminal_id: Some(id.clone()),
        terminal_socket: Some(socket.to_string()),
        cwd: elsewhere.clone(),
        ..ShimEnv::new(&server)
    };

    // (a) the id and the daemon's socket, with a working directory in no space: the terminal's.
    assert_eq!(space_of(terminal(&daemon_socket)), w2.to_str().unwrap());

    // (b) another socket and a working directory in no space: nobody.
    let mut refused = Shim::spawn(&server, terminal(&wrong_socket));
    let status = refused.wait_exit(ANSWER_WAIT);
    assert_eq!(status.code(), Some(1), "{}", refused.stderr());
    assert!(
        refused
            .stderr()
            .contains("no terminal or space matches the caller"),
        "{}",
        refused.stderr()
    );

    // (c) another socket, a working directory below the project: the project.
    let sub = ShimEnv {
        cwd: work.join("sub"),
        ..terminal(&wrong_socket)
    };
    assert_eq!(space_of(sub), server.space.0);

    // (d) no HC_* at all, the project as the working directory: the project.
    let plain = ShimEnv {
        cwd: work.clone(),
        ..ShimEnv::new(&server)
    };
    assert_eq!(space_of(plain), server.space.0);

    // (e) a terminal in W2 on the daemon's socket, a working directory in the project: W2.
    let both = ShimEnv {
        cwd: work.clone(),
        ..terminal(&daemon_socket)
    };
    assert_eq!(space_of(both), w2.to_str().unwrap());
}

// AC6

#[test]
fn a_slow_validator_answers_validating_then_status_validated() {
    let server = server_ready(server_with(ServeOptions::default()));
    let mut shim = shim_for(&server);
    let hold = server.check.hold(MERMAID);
    let started = Instant::now();
    let created = shim.call_tool("create_panel", mermaid(MERMAID));
    let elapsed = started.elapsed();
    assert!(!created.is_error, "{created:?}");
    assert!(
        elapsed >= Duration::from_secs(5) && elapsed < Duration::from_secs(9),
        "took {elapsed:?}"
    );
    assert_eq!(created.body["state"], "validating");
    let id = created.body["panel"].as_str().unwrap().to_string();

    hold.release();
    assert!(
        wait_until(ANSWER_WAIT, || {
            status_of(&mut shim, &id)["state"] == "validated"
        }),
        "the panel never validated"
    );
}

// AC7

#[test]
fn terminal_output_flows_while_a_tool_waits() {
    let server = server_ready(server_with(ServeOptions::default()));
    let term = server.spawn_terminal();
    let mut shim = shim_for(&server);
    let (mut viewer, _) = WireClient::open(&server.socket);
    let attachment = attach(&mut viewer, &term);
    let _hold = server.check.hold(MERMAID);

    let started = Instant::now();
    let id = shim.start_call("create_panel", mermaid(MERMAID));
    for (n, at) in [(1, Duration::from_secs(1)), (2, Duration::from_secs(3))] {
        std::thread::sleep(at.saturating_sub(started.elapsed()));
        let marker = format!("marker_{n}");
        server.control.emit(&term, marker.as_bytes());
        let read = read_until_tail(
            &mut viewer,
            attachment,
            marker.as_bytes(),
            Duration::from_secs(2),
        );
        assert!(read.is_some(), "{marker} didn't reach the viewer in 2 s");
        assert!(
            shim.try_reply(id).is_none(),
            "the tool answered before the wait ended, at {:?}",
            started.elapsed()
        );
    }
    let reply = shim
        .reply(id, ANSWER_WAIT)
        .expect("the create never answered");
    assert_eq!(reply["result"]["isError"], false, "{reply}");
}

// AC8

#[test]
fn the_shim_finds_the_socket_through_daemon_json() {
    let server = server();
    let home = server.dir.path().join("home");
    let config = home.join(".config/combine");
    std::fs::create_dir_all(&config).unwrap();
    let json = json!({"version": 1, "socket": server.socket});
    std::fs::write(config.join("daemon.json"), json.to_string()).unwrap();
    let env = ShimEnv {
        socket: None,
        ..ShimEnv::new(&server)
    };
    let mut shim = Shim::spawn(&server, env);
    let listed = shim.wait_loaded();
    assert_eq!(listed.body["space"], server.space.0.as_str());
}

// AC10

#[test]
fn created_by_is_agent_with_null_slot_and_no_terminal_id_is_written() {
    let server = server();
    let term = server.spawn_terminal();
    let id = term.0.strip_prefix("fake:").unwrap().to_string();
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));
    // The working directory is outside every space, so only the terminal's space can resolve.
    let outside = server.dir.path().join("outside");
    assert!(!outside.starts_with(&server.space.0));
    assert!(wait_until(ANSWER_WAIT, || {
        let (mut client, _) = WireClient::open(&server.socket);
        client.send(&ClientMessage::McpOpen(McpOpen {
            request: RequestId(1),
            caller: McpCaller {
                terminal_id: Some(id.clone()),
                terminal_socket: Some(socket.clone()),
                cwd: Some(outside.to_str().unwrap().to_string()),
                agent_socket: None,
                agent_program: None,
            },
        }));
        matches!(client.recv(), DaemonMessage::McpOpened(_))
    }));
    let mut shim = Shim::spawn(
        &server,
        ShimEnv {
            terminal_id: Some(id.clone()),
            terminal_socket: Some(socket),
            cwd: outside,
            ..ShimEnv::new(&server)
        },
    );
    shim.wait_loaded();

    let persistent = shim.call_tool(
        "create_panel",
        json!({"id": "kept", "renderer": "markdown", "content": "a note", "placement": "main"}),
    );
    assert!(!persistent.is_error, "{persistent:?}");
    let scratch = shim.call_tool(
        "show_diagram",
        json!({"id": "shown", "source": MERMAID, "placement": "main"}),
    );
    assert!(!scratch.is_error, "{scratch:?}");
    assert!(
        wait_until(ANSWER_WAIT, || {
            server
                .store
                .bytes(&server.space, "panels/kept/panel.json")
                .is_some()
        }),
        "the persistent panel was never written"
    );

    let dir = ScratchDir {
        key: server.space.sha256_hex(),
        panel: "shown".to_string(),
    };
    let stored = [
        server.store.bytes(&server.space, "panels/kept/panel.json"),
        server.store.bytes(&server.space, "panels/kept/content.md"),
        server.scratch.bytes(&dir, "panel.json"),
        server.scratch.bytes(&dir, "diagram.mmd"),
        server.scratch.bytes(&dir, "scratch.json"),
    ];
    for (panel, bytes) in [("kept", &stored[0]), ("shown", &stored[2])] {
        let bytes = bytes
            .as_ref()
            .unwrap_or_else(|| panic!("{panel} has no panel.json"));
        let file = parse_view_panel(panel, bytes).unwrap();
        assert_eq!(
            file.created_by,
            Some(CreatedBy::Agent { slot: None }),
            "{panel}"
        );
    }
    for bytes in stored.iter().flatten() {
        let text = String::from_utf8_lossy(bytes);
        assert!(!text.contains("fake:"), "{text}");
        assert!(!text.contains(&id), "{text}");
    }
}

// AC12

#[test]
fn the_mcp_cap_refuses_the_third_shim_and_frees_slots() {
    let server = server_ready(server_with(ServeOptions {
        max_mcp_connections: 2,
        ..options(Duration::from_millis(200))
    }));
    let mut first = shim_for(&server);
    let mut second = shim_for(&server);
    let stats = server.server.stats();
    assert_eq!(stats.mcp_channels(), 2);

    let mut third = Shim::spawn(&server, ShimEnv::new(&server));
    let status = third.wait_exit(ANSWER_WAIT);
    assert_eq!(status.code(), Some(1), "{}", third.stderr());
    assert!(
        third
            .stderr()
            .contains("too many MCP connections; the limit is 2"),
        "{}",
        third.stderr()
    );

    first.close_stdin();
    assert!(first.wait_exit(ANSWER_WAIT).success());
    assert!(
        wait_until(ANSWER_WAIT, || stats.mcp_channels() == 1),
        "the closed shim's slot was never freed"
    );
    let mut fourth = shim_for(&server);
    assert_eq!(fourth.request("ping", json!({}))["result"], json!({}));
    assert_eq!(second.request("ping", json!({}))["result"], json!({}));
}

// AC15

fn assert_error(line: &Value, code: i64, id: &Value) {
    assert_eq!(line["jsonrpc"], "2.0", "{line}");
    assert_eq!(line["error"]["code"], code, "{line}");
    assert_eq!(&line["id"], id, "{line}");
}

/// A `ping` whose line is exactly `len` bytes, padded in `params`.
fn padded_ping(id: u64, len: usize) -> Vec<u8> {
    let head = format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"ping","params":{{"pad":""#);
    let tail = r#""}}"#;
    let pad = len - head.len() - tail.len();
    let mut line = head.into_bytes();
    line.extend(std::iter::repeat_n(b'x', pad));
    line.extend_from_slice(tail.as_bytes());
    assert_eq!(line.len(), len);
    line
}

#[test]
fn the_shim_answers_malformed_lines_itself_and_keeps_going() {
    let server = server();
    let mut shim = shim_for(&server);
    let wait = ANSWER_WAIT;

    shim.send_line(b"this is not json");
    assert_error(&shim.next_line(wait), -32700, &Value::Null);

    shim.send_line(b"[1, 2]");
    assert_error(&shim.next_line(wait), -32600, &Value::Null);

    shim.send_line(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"\xff\"}");
    assert_error(&shim.next_line(wait), -32700, &Value::Null);

    shim.send_line(&padded_ping(77, 1_048_560));
    assert_error(&shim.next_line(wait), -32600, &json!(77));

    shim.send_line(&padded_ping(78, 2 * 1024 * 1024));
    assert_error(&shim.next_line(wait), -32600, &Value::Null);

    let reply = shim.request("ping", json!({}));
    assert_eq!(reply["result"], json!({}), "{reply}");
    assert!(shim.unread().is_empty());
}

// AC19

fn assert_closed_with_exit_1(shim: &mut Shim) {
    let status = shim.wait_exit(ANSWER_WAIT);
    assert_eq!(status.code(), Some(1), "stderr: {}", shim.stderr());
    assert!(
        shim.stderr().contains("closed the connection"),
        "{}",
        shim.stderr()
    );
}

#[test]
fn the_shim_exits_1_when_the_daemon_stops() {
    let mut idle = server();
    let mut shim = shim_for(&idle);
    assert!(idle.server.shutdown().is_none());
    assert_closed_with_exit_1(&mut shim);

    let mut busy = server_ready(server_with(options(Duration::from_secs(30))));
    let mut shim = shim_for(&busy);
    let hold = busy.check.hold(MERMAID);
    let call = shim.start_call("create_panel", mermaid(MERMAID));
    assert!(
        wait_until(ANSWER_WAIT, || busy.check.in_flight() == 1),
        "the check never started"
    );
    assert!(busy.server.shutdown().is_none());
    assert_closed_with_exit_1(&mut shim);
    assert!(shim.try_reply(call).is_none());
    drop(hold);
}

#[test]
fn the_shim_exits_1_after_a_restart() {
    let mut server = server();
    let mut shim = shim_for(&server);
    server.restart();
    assert_closed_with_exit_1(&mut shim);
}

#[test]
fn the_shim_exits_0_when_stdin_closes() {
    let server = server();
    let mut shim = shim_for(&server);
    shim.close_stdin();
    let status = shim.wait_exit(ANSWER_WAIT);
    assert_eq!(status.code(), Some(0), "stderr: {}", shim.stderr());
    assert_eq!(shim.stderr(), "");
    assert!(shim.unread().is_empty());
}

// Space events (M3-E2a)

fn agent_events(server: &PanelServer, space: &SpaceId) -> Vec<BusEvent> {
    server
        .events(space, None)
        .events
        .into_iter()
        .filter(|event| event.topic.starts_with("agent/"))
        .collect()
}

/// A shim whose terminal the daemon vouches for, in the server's project space.
fn terminal_shim(server: &PanelServer, term: &combine_protocol::TermId) -> Shim {
    let socket = server.socket.to_str().unwrap().to_string();
    server.callers.set_socket(Some(&socket));
    let id = term.0.split_once(':').unwrap().1.to_string();
    let mut shim = Shim::spawn(
        server,
        ShimEnv {
            terminal_id: Some(id),
            terminal_socket: Some(socket),
            ..ShimEnv::new(server)
        },
    );
    shim.wait_loaded();
    shim
}

#[test]
fn emit_event_answers_its_space_and_cursor_and_stamps_the_agent() {
    let server = server();
    let term = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let mut by_terminal = terminal_shim(&server, &term);
    let payload = json!({"to": "review", "n": [1, true]});
    let answered = by_terminal.call_tool(
        "emit_event",
        json!({"topic": "agent/handoff", "payload": payload}),
    );
    assert!(!answered.is_error, "{answered:?}");
    assert_eq!(answered.body["space"], server.space.0.as_str());
    let events = agent_events(&server, &server.space);
    assert_eq!(events.len(), 1);
    let read = server.events(&server.space, None);
    assert_eq!(answered.body["cursor"]["epoch"], read.epoch.unwrap());
    assert_eq!(answered.body["cursor"]["seq"], events[0].seq);
    assert_eq!(events[0].payload, payload.to_string());
    assert_eq!(events[0].provenance, Provenance::Agent);
    assert_eq!(
        events[0].source,
        EventSource::Agent {
            terminal: Some(term.clone())
        }
    );

    let mut by_cwd = shim_for(&server);
    let answered = by_cwd.call_tool("emit_event", json!({"topic": "agent/again", "payload": {}}));
    assert!(!answered.is_error, "{answered:?}");
    let events = agent_events(&server, &server.space);
    assert_eq!(events.len(), 2);
    assert_eq!(events[1].source, EventSource::Agent { terminal: None });
    assert_eq!(events[1].payload, "{}");
}

#[test]
fn list_event_topics_lists_the_built_ins_with_their_listeners_and_types() {
    let server = server();
    let mut shim = shim_for(&server);
    let emitted = shim.call_tool(
        "emit_event",
        json!({"topic": "agent/handoff", "payload": {}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");
    let listed = shim.call_tool("list_event_topics", json!({"typescript": true}));
    assert!(!listed.is_error, "{listed:?}");
    assert_eq!(listed.body["space"], server.space.0.as_str());
    assert_eq!(listed.body["truncated"], false);
    let names: Vec<&str> = listed.body["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        [
            "agent.status",
            "agent.turn",
            "terminal.created",
            "terminal.finished",
            "terminal.lost",
            "terminal.restarted",
            "panel.created",
            "panel.state",
            "panel.rendered",
            "panel.render_failed",
            "panel.closed",
            "panel.removed",
            "panel.pinned",
            "layout.changed",
            "issue.selected",
            "issue.refreshed",
            "pull_request.selected",
            "pull_request.refreshed",
        ]
    );
    for topic in listed.body["topics"].as_array().unwrap() {
        assert_eq!(
            topic["listeners"],
            json!({"panels": [], "loaders": [], "agents": []})
        );
    }
    assert!(listed.body["types"]
        .as_str()
        .unwrap()
        .starts_with(BUILT_IN_TYPES));
    let lines = server.audit.lines();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert!(lines[0].starts_with("mcp emit_event "), "{lines:?}");
}

#[test]
fn reserved_topics_are_forbidden_and_the_burst_is_rate_limited() {
    let server = server_ready(server_with(ServeOptions {
        events: EventLimits {
            emit_per_sec: 0,
            ..EventLimits::default()
        },
        ..options(Duration::from_millis(200))
    }));
    let mut shim = shim_for(&server);
    let reserved = shim.call_tool(
        "emit_event",
        json!({"topic": "agent.status", "payload": {}}),
    );
    assert_eq!(reserved.code(), "forbidden_topic");
    for call in 1..=20 {
        let answered = shim.call_tool("emit_event", json!({"topic": "agent/x", "payload": {}}));
        assert!(!answered.is_error, "call {call}: {answered:?}");
    }
    for call in [21, 22] {
        let refused = shim.call_tool("emit_event", json!({"topic": "agent/x", "payload": {}}));
        assert_eq!(refused.code(), "rate_limited", "call {call}");
    }
    let lines = server.audit.lines();
    assert_eq!(lines.len(), 23, "{lines:?}");
    assert!(lines[0].ends_with(r#"topic="agent.status" error=forbidden_topic"#));
    assert_eq!(
        lines.iter().filter(|line| line.contains(" seq=")).count(),
        20
    );
    assert!(lines[21].ends_with(" error=rate_limited"));
    assert!(lines[22].ends_with(" error=rate_limited"));
    assert_eq!(agent_events(&server, &server.space).len(), 20);
}

#[test]
fn two_shims_in_two_spaces_see_only_their_own_events() {
    let server = server();
    let other_dir = server.dir.path().join("w2");
    std::fs::create_dir_all(other_dir.join(".git")).unwrap();
    server.spawn_terminal_in(&other_dir);
    server.wait_listed(&other_dir);
    let other = SpaceId(other_dir.to_str().unwrap().to_owned());
    let mut first = shim_for(&server);
    let mut second = Shim::spawn(
        &server,
        ShimEnv {
            cwd: other_dir.clone(),
            ..ShimEnv::new(&server)
        },
    );
    second.wait_loaded();
    let a = first.call_tool(
        "emit_event",
        json!({"topic": "agent/one", "payload": {"a": 1}}),
    );
    let b = second.call_tool(
        "emit_event",
        json!({"topic": "agent/two", "payload": {"b": 2}}),
    );
    assert_eq!(a.body["space"], server.space.0.as_str());
    assert_eq!(b.body["space"], other.0.as_str());
    let in_first = agent_events(&server, &server.space);
    let in_second = agent_events(&server, &other);
    assert_eq!(in_first.len(), 1);
    assert_eq!(in_first[0].topic, "agent/one");
    assert_eq!(in_second.len(), 1);
    assert_eq!(in_second[0].topic, "agent/two");
    assert_eq!(
        first.call_tool("list_event_topics", json!({})).body["space"],
        server.space.0.as_str()
    );
    assert_eq!(
        second.call_tool("list_event_topics", json!({})).body["space"],
        other.0.as_str()
    );
}

#[test]
fn no_log_line_holds_an_event_payload_or_status_text() {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                events: EventLimits {
                    emit_per_sec: 0,
                    emit_burst: 3,
                    ..EventLimits::default()
                },
                ..options(Duration::from_millis(200))
            },
            ..PanelServerConfig::default()
        },
        backend,
    );
    drop(WireClient::open(&server.socket));
    let term = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server.control.set_agent(
        &term,
        Some(combined::model::AgentStatus {
            msg: Some("SECRET-MSG-7f3a".to_owned()),
            title: Some("SECRET-TITLE-7f3a".to_owned()),
            ..combined::model::AgentStatus::new(combined::model::AgentState::Working)
        }),
    );
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains("SECRET-MSG"))
    });
    let mut shim = shim_for(&server);
    let secret = json!({"x": "SECRET-PAYLOAD-7f3a"});
    let big = json!({"x": format!("SECRET-PAYLOAD-7f3a{}", "a".repeat(17_000))});
    let calls = [
        ("agent/x", secret.clone(), None),
        ("agent.status", secret.clone(), Some("forbidden_topic")),
        ("agent/x", big, Some("payload_too_large")),
        (
            "agent/x",
            json!("SECRET-PAYLOAD-7f3a"),
            Some("invalid_payload"),
        ),
        ("agent/x", secret.clone(), None),
        ("agent/x", secret.clone(), None),
        ("agent/x", secret, Some("rate_limited")),
    ];
    let mut replies = String::new();
    for (topic, payload, refusal) in calls {
        let reply = shim.call_tool("emit_event", json!({"topic": topic, "payload": payload}));
        replies.push_str(&reply.body.to_string());
        match refusal {
            Some(code) => assert_eq!(reply.code(), code),
            None => assert!(!reply.is_error, "{reply:?}"),
        }
    }
    assert!(!replies.contains("SECRET-"), "{replies}");
    for line in server.audit.lines() {
        assert!(!line.contains("SECRET-"), "{line}");
    }
    assert!(!shim.stderr().contains("SECRET-"), "{}", shim.stderr());
}

#[test]
fn terminal_output_still_flows_while_agents_emit() {
    let server = server();
    let term = server.spawn_terminal();
    let mut shim = shim_for(&server);
    let (mut viewer, _) = WireClient::open(&server.socket);
    let attachment = attach(&mut viewer, &term);
    for call in 0..25 {
        let answered = shim.call_tool(
            "emit_event",
            json!({"topic": "agent/busy", "payload": {"n": call}}),
        );
        assert!(
            !answered.is_error || answered.code() == "rate_limited",
            "{answered:?}"
        );
    }
    server.control.emit(&term, b"marker-events");
    let read = read_until_tail(
        &mut viewer,
        attachment,
        b"marker-events",
        Duration::from_secs(5),
    );
    assert!(read.is_some(), "the marker didn't reach the viewer in 5 s");
}

//! Space events across the daemon and the real `combine mcp` shim: the built-in events a
//! scripted terminal and a panel change produce, and an agent's `emit_event` after them, in one
//! ring, in order and in one space only (M3-E2a AC1, AC8, AC10, AC11, AC14, AC15, AC16, AC19,
//! AC26).

mod shim_support;

use std::path::Path;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, JsonRpcMessage, Mcp, McpCaller, McpOpen, RequestId,
};
use combined::model::{AgentState, AgentStatus, BusEvent, EventSource, SpaceId};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, WireClient, ANSWER_WAIT};
use serde_json::{json, Value};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck, MODERN_META};

fn start() -> PanelServer {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                mcp_wait: Duration::from_millis(200),
                mcp_poll: Duration::from_millis(10),
                ..ServeOptions::default()
            },
            diagram: TestDiagramCheck::Fake,
            ..PanelServerConfig::default()
        },
        backend,
    )
}

fn shim_in(server: &PanelServer, cwd: &Path) -> Shim {
    let mut shim = Shim::spawn(
        server,
        ShimEnv {
            cwd: cwd.to_path_buf(),
            ..ShimEnv::new(server)
        },
    );
    shim.wait_loaded();
    shim
}

fn topics(events: &[BusEvent]) -> Vec<&str> {
    events.iter().map(|event| event.topic.as_str()).collect()
}

fn listed_names(body: &Value) -> Vec<String> {
    body["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn built_in_events_and_an_agent_emit_land_in_one_space_ring_in_order() {
    let server = start();
    let root = SpaceId(server.space.0.clone());
    let other_dir = server.dir.path().join("w2");
    std::fs::create_dir_all(other_dir.join(".git")).unwrap();
    let other = SpaceId(other_dir.to_str().unwrap().to_owned());

    // A connection first, so the daemon has taken its first-load baseline before any terminal.
    drop(WireClient::open(&server.socket));
    let term = server.spawn_terminal();
    server.spawn_terminal_in(&other_dir);
    server.wait_listed(Path::new(&root.0));
    server.wait_listed(&other_dir);
    let mut shim = shim_in(&server, Path::new(&root.0));
    let mut other_shim = shim_in(&server, &other_dir);

    // A scripted agent status change, then a panel change, then the agent's own emit.
    server.control.set_agent(
        &term,
        Some(AgentStatus {
            msg: Some("thinking".to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    server.wait_events(&root, |events| {
        events.iter().any(|event| event.topic == "agent.status")
    });
    let created = shim.call_tool(
        "create_panel",
        json!({"renderer": "mermaid", "content": "graph TD; A-->B", "placement": "main"}),
    );
    assert!(!created.is_error, "{created:?}");
    let panel = created.body["panel"].as_str().unwrap().to_owned();
    let emitted = shim.call_tool(
        "emit_event",
        json!({"topic": "agent/handoff", "payload": {"n": 1}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");

    let read = server.events(&root, None);
    let events = read.events;
    let names = topics(&events);
    let at = |topic: &str| {
        names
            .iter()
            .position(|name| *name == topic)
            .unwrap_or_else(|| panic!("no {topic} in {names:?}"))
    };
    assert!(at("terminal.created") < at("agent.status"), "{names:?}");
    assert!(at("agent.status") < at("panel.created"), "{names:?}");
    assert!(at("panel.created") < at("agent/handoff"), "{names:?}");
    assert_eq!(
        names.last().copied(),
        Some("agent/handoff"),
        "the emit is last: {names:?}"
    );
    // One epoch, seq counting up by one, no gaps.
    for pair in events.windows(2) {
        assert_eq!(pair[1].seq, pair[0].seq + 1, "{names:?}");
    }
    assert_eq!(events[0].seq, 1);

    // The built-ins carry the daemon's stamp, the emit the agent's, and the reply's cursor is
    // the emit's own place in the ring.
    let status = &events[at("agent.status")];
    assert_eq!(status.source, EventSource::Daemon);
    let status_payload: Value = serde_json::from_str(&status.payload).unwrap();
    assert_eq!(status_payload["terminal"], term.0.as_str());
    assert_eq!(status_payload["status"]["state"], "working");
    let created_event = &events[at("panel.created")];
    let created_payload: Value = serde_json::from_str(&created_event.payload).unwrap();
    assert_eq!(created_payload["panel"], panel.as_str());
    let emit = events.last().unwrap();
    assert!(matches!(emit.source, EventSource::Agent { .. }));
    assert_eq!(emitted.body["cursor"]["seq"], emit.seq);
    assert_eq!(emitted.body["cursor"]["epoch"], read.epoch.unwrap());

    // The other space saw none of it: only its own terminal's events, no panel, agent status or
    // agent/ topic.
    let other_names: Vec<String> = server
        .events(&other, None)
        .events
        .iter()
        .map(|event| event.topic.clone())
        .collect();
    assert!(
        other_names.iter().all(|name| name.starts_with("terminal.")),
        "{other_names:?}"
    );

    // list_event_topics lists every built-in in both spaces, in that space's own answer.
    let here = shim.call_tool("list_event_topics", json!({}));
    let there = other_shim.call_tool("list_event_topics", json!({}));
    assert_eq!(here.body["space"], root.0.as_str());
    assert_eq!(there.body["space"], other.0.as_str());
    let here_names = listed_names(&here.body);
    assert_eq!(here_names.len(), 18, "{here_names:?}");
    assert_eq!(
        &here_names[14..],
        [
            "issue.selected",
            "issue.refreshed",
            "pull_request.selected",
            "pull_request.refreshed",
        ]
    );
    assert!(here_names.contains(&"agent.status".to_owned()));
    assert!(here_names.contains(&"panel.created".to_owned()));
    assert_eq!(here_names, listed_names(&there.body));
    // The emitted topic has no listener, so it is not listed anywhere, and never leaks across.
    assert!(!here_names.iter().any(|name| name.starts_with("agent/")));
    assert!(server
        .events(&other, None)
        .events
        .iter()
        .all(|event| !event.topic.starts_with("agent/")));
}

#[test]
fn subscribe_and_unsubscribe_events_are_listed_tools() {
    let server = start();
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut shim = shim_in(&server, Path::new(&server.space.0));
    let listed = shim.request("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 16, "{names:?}");
    assert!(names.contains(&"list_sources"));
    assert!(names.contains(&"subscribe_events"));
    assert!(names.contains(&"unsubscribe_events"));

    // A caller matched by its working directory can't subscribe, and has nothing to end.
    let subscribed = shim.call_tool("subscribe_events", json!({"topics": ["agent.status"]}));
    assert_eq!(subscribed.code(), "caller_not_terminal");
    let ended = shim.call_tool("unsubscribe_events", json!({}));
    assert!(!ended.is_error, "{ended:?}");
    assert_eq!(ended.body, json!({"ended": false}));
}

fn is_event_of(line: &Value, id: &str) -> bool {
    line["method"] == "notifications/events/event"
        && line["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"] == id
}

#[test]
fn an_events_stream_through_the_real_shim_carries_notifications_and_tool_replies() {
    let server = start();
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut a = shim_in(&server, Path::new(&server.space.0));
    let mut b = shim_in(&server, Path::new(&server.space.0));
    let timeout = ANSWER_WAIT;

    a.send_modern_with_id(
        json!("s-e2e"),
        "events/stream",
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}, "heartbeatMs": 300_000}),
    );
    a.read_until(timeout, |line| {
        line["method"] == "notifications/events/active"
            && line["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"] == "s-e2e"
    });

    for n in 1..=2 {
        let emitted = b.call_tool(
            "emit_event",
            json!({"topic": "agent/handoff", "payload": {"n": n}}),
        );
        assert!(!emitted.is_error, "{emitted:?}");
    }
    let listed = a.call_tool("list_event_topics", json!({}));
    assert!(!listed.is_error, "{listed:?}");

    let mut lines = Vec::new();
    while lines
        .iter()
        .filter(|line| is_event_of(line, "s-e2e"))
        .count()
        < 2
    {
        lines.extend(a.read_until(timeout, |_| true));
    }
    let events: Vec<&Value> = lines.iter().filter(|l| is_event_of(l, "s-e2e")).collect();
    for (n, event) in events.iter().enumerate() {
        assert_eq!(event["params"]["name"], "space.agent_events");
        assert_eq!(event["params"]["data"]["topic"], "agent/handoff");
        assert_eq!(event["params"]["data"]["payload"], json!({"n": n + 1}));
    }
    let seq = |event: &Value| -> u64 {
        event["params"]["eventId"]
            .as_str()
            .unwrap()
            .split_once(':')
            .unwrap()
            .1
            .parse()
            .unwrap()
    };
    assert!(seq(events[0]) < seq(events[1]));

    a.send(&json!({
        "jsonrpc": "2.0",
        "method": "notifications/cancelled",
        "params": {"requestId": "s-e2e"},
    }));
    a.request_modern("tools/list", json!({}));
    let emitted = b.call_tool(
        "emit_event",
        json!({"topic": "agent/handoff", "payload": {"n": 3}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");
    a.request_modern("tools/list", json!({}));
    a.request_modern("tools/list", json!({}));
    let after = a.drain();
    assert!(
        after.iter().all(|line| !is_event_of(line, "s-e2e")),
        "{after:?}"
    );
}

/// A caller on the daemon's own socket, with no shim: it sends `mcp` frames as they are.
fn framed_caller(server: &PanelServer) -> WireClient {
    let (mut client, _) = WireClient::open(&server.socket);
    client.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(1),
        caller: McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(server.space.0.clone()),
            agent_socket: None,
            agent_program: None,
        },
    }));
    match client.recv() {
        DaemonMessage::McpOpened(_) => client,
        other => panic!("expected mcp_opened, got {other:?}"),
    }
}

/// Sends `text` as one `mcp` frame and returns the text of the next `mcp` frame back.
fn framed_request(client: &mut WireClient, text: String) -> String {
    client.send(&ClientMessage::Mcp(Mcp {
        message: JsonRpcMessage::new(text).unwrap(),
    }));
    loop {
        if let DaemonMessage::Mcp(Mcp { message }) = client.recv() {
            return message.as_str().to_owned();
        }
    }
}

/// A pretty-printed payload: literal CR and LF between its tokens, and an escaped newline in a
/// string.
const PRETTY: &str = "{\r\n  \"note\": \"two\\nlines\",\n  \"n\": 7\n}";

#[test]
fn a_multiline_payload_reaches_the_shims_stdout_as_one_line_per_message() {
    let server = start();
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut shim = shim_in(&server, Path::new(&server.space.0));
    let timeout = ANSWER_WAIT;
    let agents = json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}});

    let mut stream = agents.clone();
    stream["heartbeatMs"] = json!(300_000);
    shim.send_modern_with_id(json!("s-pretty"), "events/stream", stream);
    let active = shim.read_until(timeout, |line| {
        line["method"] == "notifications/events/active"
            && line["params"]["_meta"]["io.modelcontextprotocol/subscriptionId"] == "s-pretty"
    });
    let cursor = active.last().unwrap()["params"]["cursor"].clone();

    // A framed caller emits the payload as written, line breaks and all.
    let mut framed = framed_caller(&server);
    let emit = format!(
        "{{\n  \"jsonrpc\": \"2.0\",\n  \"id\": 1,\n  \"method\": \"tools/call\",\n  \"params\": {{\n    \"name\": \"emit_event\",\n    \"arguments\": {{\"topic\": \"agent/pretty\", \"payload\": {PRETTY}}}\n  }}\n}}"
    );
    let emitted: Value = serde_json::from_str(&framed_request(&mut framed, emit)).unwrap();
    assert_eq!(emitted["result"]["isError"], false, "{emitted}");
    let payload = json!({"note": "two\nlines", "n": 7});

    // The push: Shim fails on any stdout line that isn't one whole JSON value, so a message cut
    // across lines can't be read past.
    let pushed = shim.read_until(timeout, |line| is_event_of(line, "s-pretty"));
    let event = &pushed.last().unwrap()["params"];
    assert_eq!(event["data"]["topic"], "agent/pretty");
    assert_eq!(event["data"]["payload"], payload);

    // The poll reply, read from the same cursor, is one line too.
    let mut poll = agents.clone();
    poll["cursor"] = cursor.clone();
    let reply = shim.request_modern("events/poll", poll);
    let events = reply["result"]["events"].as_array().unwrap();
    assert_eq!(events.len(), 1, "{reply}");
    assert_eq!(events[0]["data"]["payload"], payload);

    // On the framed connection the payload is still its exact text.
    let mut poll = agents;
    poll["cursor"] = cursor;
    poll["_meta"] = serde_json::from_str(MODERN_META).unwrap();
    let raw = framed_request(
        &mut framed,
        json!({"jsonrpc": "2.0", "id": 2, "method": "events/poll", "params": poll}).to_string(),
    );
    assert!(raw.contains(PRETTY), "{raw}");
}

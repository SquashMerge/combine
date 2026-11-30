//! Space events across the daemon and the real `combine mcp` shim: the built-in events a
//! scripted terminal and a panel change produce, and an agent's `emit_event` after them, in one
//! ring, in order and in one space only (M3-E2a AC1, AC8, AC10, AC11, AC14, AC15, AC16, AC19,
//! AC26).

mod shim_support;

use std::path::Path;
use std::time::Duration;

use combined::model::{AgentState, AgentStatus, BusEvent, EventSource, SpaceId};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, WireClient};
use serde_json::{json, Value};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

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
        json!({"renderer": "mermaid", "content": "graph TD; A-->B"}),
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
    assert_eq!(here_names.len(), 14, "{here_names:?}");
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
fn subscribe_and_unsubscribe_events_are_unknown_tools_until_e2b() {
    let server = start();
    server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut shim = shim_in(&server, Path::new(&server.space.0));
    for tool in ["subscribe_events", "unsubscribe_events"] {
        let reply = shim.request(
            "tools/call",
            json!({"name": tool, "arguments": {"topics": ["agent.status"]}}),
        );
        assert_eq!(reply["error"]["code"], -32602, "{reply}");
        assert_eq!(
            reply["error"]["message"],
            format!("Unknown tool: {tool}"),
            "{reply}"
        );
        assert!(reply.get("result").is_none(), "{reply}");
    }
    let listed = shim.request("tools/list", json!({}));
    let names: Vec<&str> = listed["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|tool| tool["name"].as_str().unwrap())
        .collect();
    assert_eq!(names.len(), 10, "{names:?}");
    assert!(!names.contains(&"subscribe_events"));
    assert!(!names.contains(&"unsubscribe_events"));
}

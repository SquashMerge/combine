//! Event delivery across the daemon and the real `combine mcp` shim: an agent's shim subscribes,
//! another caller emits, and the prompt lands in the agent's terminal on the fake backend
//! (M3-E2b AC4 to AC8, AC18, AC23, AC28). Every wait is a poll with a deadline, and an absence is
//! read through the delivery view after a tool reply.

mod shim_support;

use std::path::Path;
use std::time::Duration;

use combine_protocol::TermId;
use combined::core::{prompt_header, DeliveryLimits};
use combined::model::{AgentState, AgentStatus, BusEvent, SpaceId};
use combined::rpc::ServeOptions;
use combined::testing::{
    attach, read_until_tail, wait_until, FakeConfig, FakePromptEnd, WireClient, ANSWER_WAIT,
};
use serde_json::{json, Value};
use shim_support::{PanelServer, PanelServerConfig, Shim, ShimEnv, TestDiagramCheck};

const APP: &str = "combinetest";

fn backend(agent_state: bool, prompt_delivery: bool) -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = agent_state;
    config.capabilities.prompt_delivery = prompt_delivery;
    config
}

fn start_with(config: FakeConfig) -> PanelServer {
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                mcp_wait: Duration::from_millis(200),
                mcp_poll: Duration::from_millis(10),
                delivery: DeliveryLimits {
                    spacing_ms: 0,
                    send_timeout_ms: 600_000,
                    ..DeliveryLimits::default()
                },
                extra_verified_apps: vec![APP.to_owned()],
                ..ServeOptions::default()
            },
            diagram: TestDiagramCheck::Fake,
            ..PanelServerConfig::default()
        },
        config,
    );
    drop(WireClient::open(&server.socket));
    server
}

fn start() -> PanelServer {
    start_with(backend(true, true))
}

fn payload(event: &BusEvent) -> Value {
    serde_json::from_str(&event.payload).unwrap()
}

/// Reports `app` in `state` for the terminal and waits until the daemon has taken it.
fn set_status(server: &PanelServer, space: &SpaceId, term: &TermId, app: &str, state: &str) {
    let state_value = match state {
        "working" => AgentState::Working,
        "blocked" => AgentState::Blocked,
        other => panic!("no state {other}"),
    };
    server.control.set_agent(
        term,
        Some(AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(state_value)
        }),
    );
    server.wait_events(space, |events| {
        events
            .iter()
            .rev()
            .find(|event| event.topic == "agent.status" && payload(event)["terminal"] == term.0)
            .is_some_and(|event| payload(event)["status"]["state"] == state)
    });
}

/// A terminal in `cwd`, listed, and reporting the test app as working.
fn agent_in(server: &PanelServer, cwd: &Path) -> TermId {
    let term = server.spawn_terminal_in(cwd);
    server.wait_listed(cwd);
    set_status(
        server,
        &SpaceId(cwd.to_str().unwrap().to_owned()),
        &term,
        APP,
        "working",
    );
    term
}

fn agent(server: &PanelServer) -> TermId {
    agent_in(server, Path::new(&server.space.0))
}

fn terminal_shim(server: &PanelServer, term: &TermId, cwd: &Path) -> Shim {
    let socket = server.socket.to_str().unwrap().to_owned();
    server.callers.set_socket(Some(&socket));
    let mut shim = Shim::spawn(
        server,
        ShimEnv {
            cwd: cwd.to_path_buf(),
            terminal_id: Some(term.0.strip_prefix("fake:").unwrap().to_owned()),
            terminal_socket: Some(socket),
            ..ShimEnv::new(server)
        },
    );
    shim.wait_loaded();
    shim
}

fn cwd_shim(server: &PanelServer, cwd: &Path) -> Shim {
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

fn subscribe(shim: &mut Shim, topics: Value) -> Value {
    let answered = shim.call_tool("subscribe_events", json!({ "topics": topics }));
    assert!(!answered.is_error, "{answered:?}");
    answered.body
}

fn emit(shim: &mut Shim, topic: &str, payload: Value) {
    let answered = shim.call_tool("emit_event", json!({"topic": topic, "payload": payload}));
    assert!(!answered.is_error, "{answered:?}");
}

/// An emit and its reply, then the barrier: no send began and no prompt was recorded.
fn assert_nothing_sent(server: &PanelServer, emitter: &mut Shim, started: u64) {
    emit(emitter, "agent/after", json!({"n": 0}));
    assert_eq!(server.delivery().sends_started, started);
    assert!(server.control.prompts().is_empty());
}

// AC28

#[test]
fn subscribe_events_then_an_event_is_delivered_as_one_framed_prompt() {
    let server = start();
    let space = SpaceId(server.space.0.clone());
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, Path::new(&server.space.0));
    let subscribed = subscribe(&mut sub, json!(["agent/*"]));
    assert_eq!(subscribed["terminal"], term.0);
    assert_eq!(subscribed["space"], space.0);
    let epoch = subscribed["cursor"]["epoch"].as_u64().unwrap();
    let seq = subscribed["cursor"]["seq"].as_u64().unwrap();

    let mut emitter = cwd_shim(&server, Path::new(&server.space.0));
    emit(&mut emitter, "agent/handoff", json!({"task": "review"}));
    let prompts = server.wait_prompts(1);
    assert_eq!(prompts[0].term, term);
    let lines: Vec<&str> = prompts[0].text.lines().collect();
    assert_eq!(
        lines,
        [
            prompt_header(&space, epoch, 1, combined::core::Dollar::Plain).as_str(),
            format!(
                "[combine event] #{} agent/handoff from agent (no terminal), provenance agent: {{\"task\":\"review\"}}",
                seq + 1
            )
            .as_str(),
        ]
    );
    let line = server.wait_audit(|line| line.starts_with("event delivery "));
    assert_eq!(
        line,
        format!(
            "event delivery space={:?} terminal={:?} events=1 dropped=0 route=typed result=ok",
            space.0, term.0
        )
    );
}

// AC4, AC5, AC6

#[test]
fn caller_not_terminal_no_agent_status_and_not_supported() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let _ = agent(&server);
    let mut cwd = cwd_shim(&server, &work);
    let refused = cwd.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "caller_not_terminal");

    let silent = server.spawn_terminal();
    server.wait_listed(&work);
    let mut no_status = terminal_shim(&server, &silent, &work);
    let refused = no_status.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "no_agent_status");

    let space = SpaceId(server.space.0.clone());
    set_status(&server, &space, &silent, "other-agent", "working");
    let refused = no_status.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "not_supported");
    assert!(server.delivery().subscriptions.is_empty());

    for config in [backend(true, false), backend(false, true)] {
        let server = start_with(config);
        let work = Path::new(&server.space.0).to_path_buf();
        let term = server.spawn_terminal();
        server.wait_listed(&work);
        let mut shim = terminal_shim(&server, &term, &work);
        let refused = shim.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
        assert_eq!(refused.code(), "not_supported");
    }
}

// AC7

#[test]
fn unsubscribe_events_ends_it_and_nothing_is_sent_after() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    assert_eq!(
        sub.call_tool("unsubscribe_events", json!({})).body,
        json!({"ended": true})
    );
    assert_eq!(
        sub.call_tool("unsubscribe_events", json!({})).body,
        json!({"ended": false})
    );
    let mut emitter = cwd_shim(&server, &work);
    assert!(server.delivery().subscriptions.is_empty());
    assert_nothing_sent(&server, &mut emitter, 0);
}

// AC8

#[test]
fn terminal_exit_and_loss_end_it() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let exits = agent(&server);
    let lost = agent(&server);
    let mut first = terminal_shim(&server, &exits, &work);
    let mut second = terminal_shim(&server, &lost, &work);
    subscribe(&mut first, json!(["agent/*"]));
    subscribe(&mut second, json!(["agent/*"]));
    assert_eq!(server.delivery().subscriptions.len(), 2);

    server.control.exit(&exits, Some(0));
    server.control.lose(&lost);
    server.wait_delivery(|view| view.subscriptions.is_empty());
    let mut emitter = cwd_shim(&server, &work);
    assert_nothing_sent(&server, &mut emitter, 0);
}

// AC8

#[test]
fn closing_the_shim_ends_it() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    sub.close_stdin();
    sub.wait_exit(ANSWER_WAIT);
    server.wait_delivery(|view| view.subscriptions.is_empty());
    let mut emitter = cwd_shim(&server, &work);
    assert_nothing_sent(&server, &mut emitter, 0);
}

// AC8

#[test]
fn a_daemon_restart_ends_it() {
    let mut server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    assert_eq!(server.delivery().subscriptions.len(), 1);

    server.restart();
    drop(WireClient::open(&server.socket));
    server.wait_listed(&work);
    assert!(server.delivery().subscriptions.is_empty());
    let mut emitter = cwd_shim(&server, &work);
    assert_nothing_sent(&server, &mut emitter, 0);
}

// AC28

#[test]
fn two_spaces_see_only_their_own_events() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let other = server.dir.path().join("w2");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let in_a = agent(&server);
    let in_b = agent_in(&server, &other);
    let mut sub_a = terminal_shim(&server, &in_a, &work);
    let mut sub_b = terminal_shim(&server, &in_b, &other);
    subscribe(&mut sub_a, json!(["agent/*"]));
    subscribe(&mut sub_b, json!(["agent/*"]));
    let mut emit_a = cwd_shim(&server, &work);
    let mut emit_b = cwd_shim(&server, &other);

    emit(&mut emit_a, "agent/in-a", json!({"n": 1}));
    server.wait_prompts(1);
    emit(&mut emit_b, "agent/in-b", json!({"n": 2}));
    let prompts = server.wait_prompts(2);
    assert_eq!(prompts.len(), 2);
    assert_eq!(prompts[0].term, in_a);
    assert!(prompts[0]
        .text
        .contains(&format!("in {:?}", server.space.0)));
    assert!(prompts[0].text.contains(" agent/in-a "));
    assert!(!prompts[0].text.contains("agent/in-b"));
    assert_eq!(prompts[1].term, in_b);
    assert!(prompts[1]
        .text
        .contains(&format!("in {:?}", other.to_str().unwrap())));
    assert!(prompts[1].text.contains(" agent/in-b "));
    assert!(!prompts[1].text.contains("agent/in-a"));
}

// AC23

#[test]
fn terminal_output_flows_while_a_send_is_held() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let hold = server.control.hold_sends();
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    let mut emitter = cwd_shim(&server, &work);
    emit(&mut emitter, "agent/held", json!({"n": 1}));
    let prompts = server.wait_prompts(1);
    assert_eq!(prompts[0].end, FakePromptEnd::Waiting);

    let (mut viewer, _) = WireClient::open(&server.socket);
    let attachment = attach(&mut viewer, &term);
    server.control.emit(&term, b"marker-delivery");
    let read = read_until_tail(
        &mut viewer,
        attachment,
        b"marker-delivery",
        Duration::from_secs(5),
    );
    assert!(read.is_some(), "the marker didn't reach the viewer in 5 s");

    hold.release();
    server.wait_audit(|line| line.starts_with("event delivery ") && line.ends_with("result=ok"));
    assert!(wait_until(ANSWER_WAIT, || server
        .delivery()
        .slots
        .is_empty()));
}

// Acceptance tests across the prompt port, the delivery core, the daemon and the shim (#163).

fn start_spaced(spacing_ms: u64, extra_apps: Vec<String>) -> PanelServer {
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                mcp_wait: Duration::from_millis(200),
                mcp_poll: Duration::from_millis(10),
                delivery: DeliveryLimits {
                    spacing_ms,
                    send_timeout_ms: 600_000,
                    ..DeliveryLimits::default()
                },
                extra_verified_apps: extra_apps,
                ..ServeOptions::default()
            },
            diagram: TestDiagramCheck::Fake,
            ..PanelServerConfig::default()
        },
        backend(true, true),
    );
    drop(WireClient::open(&server.socket));
    server
}

// AC15, AC29 (fake backend): nothing is typed while blocked; one prompt once it leaves blocked.
#[test]
fn nothing_is_typed_while_blocked_then_one_prompt_when_it_leaves() {
    let server = start();
    let space = SpaceId(server.space.0.clone());
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    set_status(&server, &space, &term, APP, "blocked");
    let mut emitter = cwd_shim(&server, &work);
    emit(&mut emitter, "agent/one", json!({"n": 1}));
    emit(&mut emitter, "agent/two", json!({"n": 2}));
    assert_nothing_sent(&server, &mut emitter, 0);

    set_status(&server, &space, &term, APP, "working");
    let prompts = server.wait_prompts(1);
    assert_eq!(prompts[0].term, term);
    assert!(prompts[0].text.contains(" agent/one "));
    assert!(prompts[0].text.contains(" agent/two "));
    assert_eq!(
        server.control.prompts().len(),
        1,
        "one prompt for the batch"
    );
}

// AC20, AC6: the shipped verified list gates; an unverified app gets not_supported, without
// echoing the app name; the verified app is accepted.
#[test]
fn an_unverified_app_gets_not_supported_and_the_verified_list_is_accepted() {
    let server = start_spaced(0, vec![]);
    let space = SpaceId(server.space.0.clone());
    let work = Path::new(&server.space.0).to_path_buf();
    let term = server.spawn_terminal();
    server.wait_listed(&work);
    set_status(&server, &space, &term, APP, "working");
    let mut shim = terminal_shim(&server, &term, &work);
    let refused = shim.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "not_supported");
    assert!(!refused.body.to_string().contains(APP), "{}", refused.body);
    assert!(server.delivery().subscriptions.is_empty());

    // A second terminal reports the verified app from its first status, a presence change.
    let verified = combined::core::AGENT_PROGRAMS
        .iter()
        .find(|program| program.typed_events)
        .expect("events can be typed into one program")
        .app;
    let second = server.spawn_terminal();
    server.wait_listed(&work);
    set_status(&server, &space, &second, verified, "working");
    let mut second_shim = terminal_shim(&server, &second, &work);
    let ok = second_shim.call_tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!ok.is_error, "{ok:?}");
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

// AC9, AC22: audit lines for subscribe, unsubscribe, errors and delivery hold no payload.
#[test]
fn audit_lines_never_hold_the_payload() {
    let server = start();
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    let mut cwd = cwd_shim(&server, &work);
    assert_eq!(
        cwd.call_tool("subscribe_events", json!({"topics": ["agent/*"]}))
            .code(),
        "caller_not_terminal"
    );
    subscribe(&mut sub, json!(["agent/*"]));
    emit(
        &mut cwd,
        "agent/note",
        json!({"x": "SECRET-PAYLOAD-163", "msg": "SECRET-MSG-163"}),
    );
    let prompts = server.wait_prompts(1);
    assert!(prompts[0].text.contains("SECRET-PAYLOAD-163"));
    server.wait_audit(|line| line.starts_with("event delivery ") && line.ends_with("result=ok"));
    sub.call_tool("unsubscribe_events", json!({}));
    let lines = server.audit.lines();
    assert!(
        lines.iter().any(|l| l.starts_with("mcp subscribe_events ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.starts_with("mcp unsubscribe_events ")),
        "{lines:?}"
    );
    assert!(
        lines
            .iter()
            .any(|l| l.contains("error=caller_not_terminal")),
        "{lines:?}"
    );
    for line in &lines {
        assert!(!line.contains("SECRET-"), "{line}");
    }
}

// AC14: the spacing between prompts holds; the second batch waits behind a spacing that never
// elapses in the test. The hold is read through the delivery view, with no wall-clock assertion.
#[test]
fn the_second_batch_waits_out_the_spacing() {
    let server = start_spaced(600_000, vec![APP.to_owned()]);
    let work = Path::new(&server.space.0).to_path_buf();
    let term = agent(&server);
    let mut sub = terminal_shim(&server, &term, &work);
    subscribe(&mut sub, json!(["agent/*"]));
    let mut emitter = cwd_shim(&server, &work);
    emit(&mut emitter, "agent/a", json!({"n": 1}));
    server.wait_prompts(1);
    server.wait_audit(|line| line.starts_with("event delivery ") && line.ends_with("result=ok"));
    emit(&mut emitter, "agent/b", json!({"n": 2}));
    emit(&mut emitter, "agent/c", json!({"n": 3}));
    let view = server.delivery();
    assert_eq!(view.sends_started, 1);
    assert_eq!(view.subscriptions.len(), 1);
    assert_eq!(view.subscriptions[0].pending, 2);
    assert_eq!(server.control.prompts().len(), 1, "inside the spacing");
}

#![cfg(feature = "test-support")]
//! Event delivery on the running server (fake backend, in-memory stores): when a subscription's
//! prompt goes out, how every outcome and every end plays out, and what the log holds. Every wait
//! is a poll with a deadline, and an absence is read through the delivery view after a tool
//! reply, which a later loop pass has already pumped.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::path::Path;
use std::process::Command;
use std::sync::Arc;

use combine_protocol::{DaemonMessage, ErrorCode, McpCaller, TermId};
use combined::core::{prompt_header, CallSource, ConnectionId, DeliveryLimits, DeliveryView};
use combined::model::{AgentState, AgentStatus, BusEvent, SpaceId};
use combined::rpc::ServeOptions;
use combined::testing::{
    FakeAgentInbox, FakeConfig, FakePromptEnd, FakeSendAnswer, WireClient, ANSWER_WAIT,
};
use daemon_support::{
    combined_command, wait_until, write_daemon_config, DaemonPaths, ShortTempDir,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// The agent `app` the tests subscribe with: accepted through `extra_verified_apps`, so no test
/// depends on the verified list.
const APP: &str = "combinetest";

fn backend(prompt_delivery: bool, submit_guard: bool) -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = prompt_delivery;
    config.capabilities.submit_guard = submit_guard;
    config
}

fn limits() -> DeliveryLimits {
    DeliveryLimits {
        spacing_ms: 0,
        send_timeout_ms: 600_000,
        ..DeliveryLimits::default()
    }
}

fn start_with(config: FakeConfig) -> PanelServer {
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                delivery: limits(),
                extra_verified_apps: vec![APP.to_owned()],
                ..wire_options()
            },
            ..PanelServerConfig::default()
        },
        config,
    );
    drop(WireClient::open(&server.socket));
    server
}

fn start() -> PanelServer {
    start_with(backend(true, false))
}

/// A terminal in the project folder, listed and reporting `state` as the test app.
fn agent(server: &PanelServer, state: AgentState) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    set_state(server, &term, state);
    term
}

fn word(state: AgentState) -> &'static str {
    match state {
        AgentState::Working => "working",
        AgentState::Blocked => "blocked",
        AgentState::Idle => "idle",
        AgentState::Done => "done",
        other => panic!("no word for {other:?}"),
    }
}

fn payload(event: &BusEvent) -> Value {
    serde_json::from_str(&event.payload).unwrap()
}

/// Reports `state` for the terminal and waits until the daemon has taken it, which its
/// `agent.status` event shows.
fn set_state(server: &PanelServer, term: &TermId, state: AgentState) {
    set_app_state(server, term, APP, state);
}

/// As [`set_state`], for a terminal that runs `app`. The wait sees the state and the app, so
/// change one of them.
fn set_app_state(server: &PanelServer, term: &TermId, app: &str, state: AgentState) {
    server.control.set_agent(
        term,
        Some(AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(state)
        }),
    );
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .rev()
            .find(|event| event.topic == "agent.status" && payload(event)["terminal"] == term.0)
            .is_some_and(|event| {
                let status = &payload(event)["status"];
                status["state"] == word(state) && status["app"] == app
            })
    });
}

/// An open channel for the terminal, as an agent in it has.
fn subscriber(server: &PanelServer, term: &TermId) -> McpWire {
    McpWire::open(server, terminal_caller(server, term), Era::Legacy)
}

fn emitter(server: &PanelServer) -> McpWire {
    McpWire::open(server, cwd_caller(server), Era::Legacy)
}

fn subscribe(wire: &mut McpWire, topics: Value) -> Value {
    let answered = wire.tool("subscribe_events", json!({ "topics": topics }));
    assert!(!answered.is_error, "{answered:?}");
    answered.body
}

fn emit(wire: &mut McpWire, topic: &str, payload: Value) -> Value {
    let answered = wire.tool("emit_event", json!({"topic": topic, "payload": payload}));
    assert!(!answered.is_error, "{answered:?}");
    answered.body
}

fn delivery_lines(server: &PanelServer) -> Vec<String> {
    server
        .audit
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("event delivery "))
        .collect()
}

fn result_of(code: &'static str) -> impl Fn(&str) -> bool {
    move |line| line.starts_with("event delivery ") && line.ends_with(&format!("result={code}"))
}

fn has_slot(view: &DeliveryView, term: &TermId, cancelled: bool) -> bool {
    view.slots
        .iter()
        .any(|slot| slot.terminal.as_ref() == Some(term) && slot.cancelled == cancelled)
}

// AC15

#[test]
fn a_batch_pending_while_blocked_goes_out_as_one_prompt_when_the_status_leaves_blocked() {
    let server = start();
    let term = agent(&server, AgentState::Blocked);
    let mut sub = subscriber(&server, &term);
    let cursor = subscribe(&mut sub, json!(["agent/*"]))["cursor"].clone();
    let mut emit_wire = emitter(&server);
    for n in 1..=3 {
        emit(&mut emit_wire, "agent/note", json!({ "n": n }));
    }

    let view = server.delivery();
    assert_eq!(view.sends_started, 0);
    assert_eq!(view.subscriptions[0].pending, 3);
    assert!(server.control.prompts().is_empty());

    set_state(&server, &term, AgentState::Working);
    let prompt = server.wait_prompts(1).remove(0);
    assert_eq!(prompt.term, term);
    let lines: Vec<&str> = prompt.text.lines().collect();
    assert_eq!(lines.len(), 4, "{}", prompt.text);
    assert_eq!(
        lines[0],
        prompt_header(
            &SpaceId(server.space.0.clone()),
            cursor["epoch"].as_u64().unwrap(),
            3,
            combined::core::Dollar::Plain
        )
    );
    let first = cursor["seq"].as_u64().unwrap() + 1;
    for (n, line) in lines[1..].iter().enumerate() {
        assert_eq!(
            *line,
            format!(
                "[combine event] #{} agent/note from agent (no terminal), provenance agent: {{\"n\":{}}}",
                first + n as u64,
                n + 1
            )
        );
    }
    server.wait_audit(result_of("ok"));
}

// AC15

#[test]
fn a_working_agent_gets_its_batch_at_once() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note", json!({"n": 1}));
    let prompts = server.wait_prompts(1);
    assert_eq!(prompts[0].text.lines().count(), 2, "{}", prompts[0].text);
    let line = server.wait_audit(result_of("ok"));
    assert_eq!(
        line,
        format!(
            "event delivery space={:?} terminal={:?} events=1 dropped=0 route=typed result=ok",
            server.space.0, term.0
        )
    );
}

// AC16

#[test]
fn held_by_the_backend_keeps_the_batch_until_the_status_changes() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    server.control.answer_next_send(FakeSendAnswer::Blocked);
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note", json!({"n": 1}));
    server.wait_audit(result_of("blocked"));

    // The same status starts nothing; a blocked one does not either; leaving blocked does.
    let view = server.delivery();
    assert_eq!(view.sends_started, 1);
    assert_eq!(view.subscriptions[0].pending, 1);
    set_state(&server, &term, AgentState::Blocked);
    set_state(&server, &term, AgentState::Working);
    let prompts = server.wait_prompts(2);
    assert_eq!(prompts[1].text, prompts[0].text);
}

// AC16

#[test]
fn a_refusal_that_comes_after_the_terminal_left_blocked_is_retried() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    server.control.answer_next_send(FakeSendAnswer::Blocked);
    let hold = server.control.hold_sends();
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note", json!({"n": 1}));
    server.wait_prompts(1);

    // The daemon sees blocked come and go while the send is out; the refusal comes after.
    set_state(&server, &term, AgentState::Blocked);
    set_state(&server, &term, AgentState::Working);
    drop(hold);
    server.wait_audit(result_of("blocked"));
    let prompts = server.wait_prompts(2);
    assert_eq!(prompts[1].text, prompts[0].text);
    server.wait_audit(result_of("ok"));
}

// AC20

#[test]
fn an_agent_that_stops_being_a_verified_one_ends_the_subscription_and_its_send() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let hold = server.control.hold_sends();
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one", json!({"n": 1}));
    server.wait_prompts(1);

    server.control.set_agent(
        &term,
        Some(AgentStatus {
            app: Some("not-verified".to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    server.wait_delivery(|view| view.subscriptions.is_empty());
    server.wait_audit(|line| {
        result_of("cancelled")(line) && line.contains(&format!("terminal={:?}", term.0))
    });
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[0].end == FakePromptEnd::Cancelled
        }),
        "the send was never cancelled"
    );

    // Back on a verified agent, nothing restarts without a new subscribe.
    set_state(&server, &term, AgentState::Working);
    emit(&mut emit_wire, "agent/two", json!({"n": 2}));
    assert_eq!(server.delivery().sends_started, 1);
    assert_eq!(server.control.prompts().len(), 1);
    drop(hold);
}

#[test]
fn an_inbox_agent_that_becomes_another_program_ends_the_subscription() {
    let inbox = Arc::new(FakeAgentInbox::new());
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                delivery: limits(),
                extra_verified_apps: vec![APP.to_owned()],
                ..wire_options()
            },
            agent_inbox: Some(inbox.clone()),
            ..PanelServerConfig::default()
        },
        backend(true, false),
    );
    drop(WireClient::open(&server.socket));
    let term = agent(&server, AgentState::Working);
    set_app_state(&server, &term, "claude-code", AgentState::Idle);
    let hold = inbox.hold_deliveries();
    let caller = McpCaller {
        agent_socket: Some("/scratch/claude.sock".to_owned()),
        ..terminal_caller(&server, &term)
    };
    let mut sub = McpWire::open(&server, caller, Era::Legacy);
    assert_eq!(subscribe(&mut sub, json!(["agent/*"]))["delivery"], "inbox");
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one", json!({"n": 1}));
    assert!(wait_until(ANSWER_WAIT, || inbox.deliveries().len() == 1));

    // The new program takes typed events, so only the session's own rule ends this.
    set_state(&server, &term, AgentState::Working);
    server.wait_delivery(|view| view.subscriptions.is_empty());
    server.wait_audit(|line| result_of("cancelled")(line) && line.contains("route=inbox"));
    assert!(wait_until(ANSWER_WAIT, || {
        inbox.deliveries()[0].end == FakePromptEnd::Cancelled
    }));
    assert!(server.control.prompts().is_empty());
    drop(hold);
}

// AC16

#[test]
fn a_timeout_drops_the_batch_and_the_next_prompt_says_so() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    server.control.answer_next_send(FakeSendAnswer::Timeout);
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/first", json!({"n": 1}));
    server.wait_audit(result_of("failed"));
    assert_eq!(server.delivery().subscriptions.len(), 1);

    emit(&mut emit_wire, "agent/second", json!({"n": 2}));
    let prompts = server.wait_prompts(2);
    let lines: Vec<&str> = prompts[1].text.lines().collect();
    assert_eq!(lines.len(), 3, "{}", prompts[1].text);
    assert!(lines[1].contains(" agent/second "), "{}", lines[1]);
    assert_eq!(
        lines[2],
        "[combine] Some events may not have arrived: an earlier delivery's outcome is unknown."
    );
    assert!(!prompts[1].text.contains("agent/first"));
}

// AC16

#[test]
fn not_found_and_finished_end_the_subscription() {
    for (answer, code) in [
        (FakeSendAnswer::NotFound, "not_found"),
        (FakeSendAnswer::Finished, "finished"),
    ] {
        let server = start();
        let term = agent(&server, AgentState::Working);
        let mut sub = subscriber(&server, &term);
        subscribe(&mut sub, json!(["agent/*"]));
        server.control.answer_next_send(answer);
        let mut emit_wire = emitter(&server);
        emit(&mut emit_wire, "agent/note", json!({"n": 1}));
        server.wait_audit(result_of(code));
        server.wait_delivery(|view| view.subscriptions.is_empty());

        emit(&mut emit_wire, "agent/note", json!({"n": 2}));
        assert_eq!(server.delivery().sends_started, 1, "{code}");
        assert_eq!(server.control.prompts().len(), 1, "{code}");
    }
}

// AC16

#[test]
fn submit_guard_unsubmitted_counts_as_delivered() {
    let server = start_with(backend(true, true));
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    server.control.answer_next_send(FakeSendAnswer::Unsubmitted);
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/first", json!({"n": 1}));
    server.wait_audit(result_of("unsubmitted"));

    emit(&mut emit_wire, "agent/second", json!({"n": 2}));
    let prompts = server.wait_prompts(2);
    assert_eq!(prompts[1].text.lines().count(), 2, "{}", prompts[1].text);
    assert!(prompts[1].text.contains(" agent/second "));
}

// AC18

#[test]
fn a_replacing_subscription_waits_for_the_one_send_in_flight() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let hold = server.control.hold_sends();
    let mut first = subscriber(&server, &term);
    subscribe(&mut first, json!(["agent/*"]));
    let mut emit_wire = emitter(&server);
    let sent = emit(&mut emit_wire, "agent/one", json!({"n": 1}));
    server.wait_prompts(1);

    let mut second = subscriber(&server, &term);
    let replaced = subscribe(&mut second, json!(["agent/*"]));
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[0].end == FakePromptEnd::Cancelled
        }),
        "the replaced subscription's send was never cancelled"
    );
    emit(&mut emit_wire, "agent/two", json!({"n": 2}));

    let view = server.delivery();
    assert!(has_slot(&view, &term, true), "{view:?}");
    assert_eq!(view.sends_started, 1);
    assert_eq!(server.control.prompts().len(), 1);
    assert!(replaced["cursor"]["seq"].as_u64().unwrap() >= sent["cursor"]["seq"].as_u64().unwrap());
    drop(hold);
}

// AC18

#[test]
fn unsubscribe_and_channel_close_cancel_the_send_in_flight() {
    let server = start();
    let by_tool = agent(&server, AgentState::Working);
    let by_close = server.spawn_terminal();
    set_state(&server, &by_close, AgentState::Working);
    let hold = server.control.hold_sends();

    let mut first = subscriber(&server, &by_tool);
    subscribe(&mut first, json!(["agent/*"]));
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one", json!({"n": 1}));
    server.wait_prompts(1);
    let answered = first.tool("unsubscribe_events", json!({}));
    assert_eq!(answered.body, json!({"ended": true}));
    server.wait_audit(|line| {
        result_of("cancelled")(line) && line.contains(&format!("terminal={:?}", by_tool.0))
    });
    assert_eq!(server.control.prompts()[0].end, FakePromptEnd::Cancelled);

    let mut second = subscriber(&server, &by_close);
    subscribe(&mut second, json!(["agent/*"]));
    emit(&mut emit_wire, "agent/two", json!({"n": 2}));
    server.wait_prompts(2);
    drop(second.into_client());
    server.wait_audit(|line| {
        result_of("cancelled")(line) && line.contains(&format!("terminal={:?}", by_close.0))
    });
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[1].end == FakePromptEnd::Cancelled
        }),
        "the closed channel's send was never cancelled"
    );
    server.wait_delivery(|view| view.subscriptions.is_empty());
    drop(hold);
}

// AC22

#[test]
fn no_delivery_line_holds_a_payload_msg_or_title() {
    let server = start();
    let listener = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &listener);
    subscribe(&mut sub, json!(["agent/*", "agent.*"]));

    let other = server.spawn_terminal();
    server
        .control
        .set_title(&other, Some("SECRET-TITLE-163".to_owned()));
    server.control.set_agent(
        &other,
        Some(AgentStatus {
            app: Some(APP.to_owned()),
            msg: Some("SECRET-MSG-163".to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let mut emit_wire = emitter(&server);
    emit(
        &mut emit_wire,
        "agent/note",
        json!({"x": "SECRET-PAYLOAD-163"}),
    );
    // The status and the note are both delivered, together or not.
    let delivered = |secret: &str| {
        let prompts = server.control.prompts();
        prompts.iter().any(|prompt| prompt.text.contains(secret))
    };
    assert!(
        wait_until(ANSWER_WAIT, || delivered("SECRET-MSG-163")
            && delivered("SECRET-PAYLOAD-163")),
        "the status or the note was never delivered"
    );
    // Each send has its line by now, not only the first.
    let sent = || {
        let lines = server.audit.lines();
        lines.iter().filter(|line| result_of("ok")(line)).count()
    };
    assert!(
        wait_until(ANSWER_WAIT, || sent() == server.control.prompts().len()),
        "a send never ended: {:?}",
        server.audit.lines()
    );

    let prompts: String = server
        .control
        .prompts()
        .iter()
        .map(|prompt| prompt.text.clone())
        .collect();
    assert!(prompts.contains("SECRET-PAYLOAD-163"), "{prompts}");
    let lines = server.audit.lines();
    assert!(!delivery_lines(&server).is_empty());
    for line in &lines {
        assert!(!line.contains("SECRET-"), "{line}");
    }
}

// AC8

#[test]
fn the_status_going_to_none_ends_the_subscription() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    assert_eq!(server.delivery().subscriptions.len(), 1);

    server.control.set_agent(&term, None);
    server.wait_delivery(|view| view.subscriptions.is_empty());
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note", json!({"n": 1}));
    assert_eq!(server.delivery().sends_started, 0);
    assert!(server.control.prompts().is_empty());
}

// AC8

#[test]
fn a_malformed_frame_on_the_subscribers_connection_ends_it() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/*"]));
    assert_eq!(server.delivery().subscriptions.len(), 1);

    let mut client = sub.into_client();
    // A control frame (length 4, kind 1) whose payload isn't JSON.
    client.send_bytes(b"\x00\x00\x00\x04\x01{x}");
    loop {
        match client.recv_waiting(ANSWER_WAIT) {
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, ErrorCode::Malformed);
                break;
            }
            _ => continue,
        }
    }
    client.expect_closed();
    server.wait_delivery(|view| view.subscriptions.is_empty());

    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note", json!({"n": 1}));
    assert_eq!(server.delivery().sends_started, 0);
    assert!(server.control.prompts().is_empty());
}

// AC8

#[test]
fn a_subscribe_from_a_closed_connection_creates_nothing() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let space = SpaceId(server.space.0.clone());
    let refused = server
        .panels
        .subscribe(
            &space,
            ConnectionId(u64::MAX),
            CallSource {
                terminal: Some(term),
                session: None,
            },
            vec!["agent/*".to_owned()],
        )
        .unwrap_err();
    assert_eq!(refused, combined::core::PanelApiError::Stopped);
    assert!(server.delivery().subscriptions.is_empty());
}

// Decision 7

#[test]
fn list_event_topics_names_subscribed_terminals() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub, json!(["agent/handoff", "panel.*"]));

    let listed = sub.tool("list_event_topics", json!({}));
    assert!(!listed.is_error, "{listed:?}");
    let topics = listed.body["topics"].as_array().unwrap();
    let agents = |name: &str| -> Option<Value> {
        topics
            .iter()
            .find(|topic| topic["topic"] == name)
            .map(|topic| topic["listeners"]["agents"].clone())
    };
    let panel_topics: Vec<&Value> = topics
        .iter()
        .filter(|topic| topic["topic"].as_str().unwrap().starts_with("panel."))
        .collect();
    assert!(!panel_topics.is_empty());
    for topic in panel_topics {
        assert_eq!(topic["listeners"]["agents"], json!([term.0]), "{topic}");
    }
    assert_eq!(agents("agent.status"), Some(json!([])));
    assert_eq!(agents("agent/handoff"), Some(json!([term.0])));
}

// Hook

fn serve_stderr(variable: Option<&str>) -> String {
    let scratch = ShortTempDir::new();
    let paths = DaemonPaths::in_scratch(&scratch, "hook");
    let config = write_daemon_config(&scratch, &paths, "herdr-core");
    let mut command = combined_command(&scratch);
    if let Some(value) = variable {
        command.env("COMBINE_TEST_VERIFIED_APP", value);
    }
    let output = Command::new(command.get_program())
        .env_clear()
        .envs(command.get_envs().filter_map(|(k, v)| Some((k, v?))))
        .args(["serve", "--config"])
        .arg(&config)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn a_test_build_reads_the_test_app_variable() {
    let stderr = serve_stderr(Some("combinetest"));
    assert!(
        stderr.contains("combined: test build: subscriptions also accept the agent app \"combinetest\" (COMBINE_TEST_VERIFIED_APP)"),
        "{stderr}"
    );
    assert!(
        !stderr
            .lines()
            .any(|line| line.starts_with("combined: event delivery ")),
        "{stderr}"
    );

    let too_long = serve_stderr(Some(&"a".repeat(65)));
    assert!(
        too_long.contains("combined: test build: COMBINE_TEST_VERIFIED_APP ignored: not 1 to 64 bytes without control characters"),
        "{too_long}"
    );
    assert!(
        !too_long.contains("subscriptions also accept"),
        "{too_long}"
    );

    let unset = serve_stderr(None);
    assert!(!unset.contains("test build"), "{unset}");
}

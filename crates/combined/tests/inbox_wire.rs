#![cfg(feature = "test-support")]
//! The inbox route on the running server (fake backend, fake inbox): the check before a
//! subscription is made, what can happen while it runs, and the sends beside the loop. Every
//! wait is a poll with a deadline, and an absence is read through the delivery view after a tool
//! reply, which a later loop pass has already pumped.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::path::Path;
use std::sync::{mpsc, Arc};
use std::thread;

use combine_protocol::{
    ClientMessage, DaemonMessage, EndSubscription, ErrorCode, McpCaller, RequestId, SendPrompt,
    SubscriptionDelivery, TermId, WatchLayout,
};
use combined::core::DeliveryLimits;
use combined::model::{AgentSession, AgentState, AgentStatus, Foreground, TermGroup};
use combined::ports::{InboxOutcome, NoInbox};
use combined::rpc::ServeOptions;
use combined::testing::{FakeAgentInbox, FakeConfig, FakePromptEnd, WireClient, ANSWER_WAIT};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, tool_result, wire_options, McpWire, ToolResult};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// The socket the subscriber's environment names. It must reach no log line.
const SOCKET: &str = "/scratch/claude/SOCKET-377.sock";
const PID: u32 = 4242;

const INBOX_NOTE: &str =
    "Events are written to this session's inbox. Combine can't confirm that a delivery was read.";
const BYPASS_NOTE: &str = "This session bypasses permission prompts, so its inbox would hold the events. They are typed into the terminal instead.";
const UNPROVEN_NOTE: &str =
    "This session's inbox couldn't be confirmed, so events are typed into the terminal instead.";

fn start_with(inbox: Option<Arc<FakeAgentInbox>>) -> PanelServer {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = true;
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                delivery: DeliveryLimits {
                    spacing_ms: 0,
                    send_timeout_ms: 600_000,
                    ..DeliveryLimits::default()
                },
                ..wire_options()
            },
            agent_inbox: inbox.map(|inbox| inbox as _),
            ..PanelServerConfig::default()
        },
        config,
    );
    drop(WireClient::open(&server.socket));
    server
}

fn start() -> (PanelServer, Arc<FakeAgentInbox>) {
    let inbox = Arc::new(FakeAgentInbox::new());
    (start_with(Some(Arc::clone(&inbox))), inbox)
}

fn process() -> Foreground {
    Foreground {
        pid: PID,
        argv: vec!["claude".to_owned()],
    }
}

fn session() -> AgentSession {
    AgentSession::ClaudeCode {
        socket: SOCKET.to_owned(),
    }
}

fn set_app(server: &PanelServer, term: &TermId, app: &str) {
    server.control.set_agent(
        term,
        Some(AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
}

/// A listed terminal running Claude Code, working.
fn claude(server: &PanelServer) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    set_app(server, &term, "claude-code");
    server.control.set_foreground(&term, Ok(Some(process())));
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
    });
    term
}

fn claude_caller(server: &PanelServer, term: &TermId) -> McpCaller {
    McpCaller {
        agent_socket: Some(SOCKET.to_owned()),
        ..terminal_caller(server, term)
    }
}

fn subscriber(server: &PanelServer, term: &TermId) -> McpWire {
    McpWire::open(server, claude_caller(server, term), Era::Legacy)
}

fn emitter(server: &PanelServer) -> McpWire {
    McpWire::open(server, cwd_caller(server), Era::Legacy)
}

fn subscribe(wire: &mut McpWire) -> Value {
    let answered = wire.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!answered.is_error, "{answered:?}");
    answered.body
}

fn emit(wire: &mut McpWire, topic: &str) {
    let answered = wire.tool("emit_event", json!({"topic": topic, "payload": {"n": 1}}));
    assert!(!answered.is_error, "{answered:?}");
}

/// Sends a `subscribe_events` for `topic` and returns once the inbox has been asked for its
/// `checks`th check, so the reply is still to come.
fn begin_subscribe(wire: &mut McpWire, inbox: &FakeAgentInbox, topic: &str, checks: usize) -> u64 {
    let id = wire.send_call("subscribe_events", json!({"topics": [topic]}));
    assert!(
        wait_until(ANSWER_WAIT, || inbox.checks().len() == checks),
        "the check never started"
    );
    id
}

fn answer(wire: &McpWire, id: u64) -> ToolResult {
    let reply = wire.recv();
    assert_eq!(reply["id"], id, "{reply}");
    tool_result(&reply)
}

fn wait_deliveries(inbox: &FakeAgentInbox, count: usize) {
    assert!(
        wait_until(ANSWER_WAIT, || inbox.deliveries().len() == count),
        "the inbox saw {:?}",
        inbox.deliveries()
    );
}

/// A client that watches the project's layout, as one that may stop its subscriptions does.
fn watcher(server: &PanelServer) -> WireClient {
    let mut client = WireClient::open(&server.socket).0;
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(1),
        space: server.space.0.clone(),
    }));
    loop {
        if let DaemonMessage::Layout(layout) = client.recv() {
            if layout.request == Some(RequestId(1)) {
                return client;
            }
        }
    }
}

fn stop(client: &mut WireClient, server: &PanelServer, term: &TermId) -> bool {
    client.send(&ClientMessage::EndSubscription(EndSubscription {
        request: RequestId(2),
        space: server.space.0.clone(),
        terminal: Some(term.clone()),
        session: None,
    }));
    loop {
        if let DaemonMessage::SubscriptionEnded(reply) = client.recv() {
            return reply.ended;
        }
    }
}

#[test]
fn nothing_is_typed() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let subscribed = subscribe(&mut sub);
    assert_eq!(subscribed["delivery"], "inbox");
    assert_eq!(subscribed["note"], INBOX_NOTE);
    assert_eq!(subscribed["terminal"], term.0);
    let checks = inbox.checks();
    assert_eq!(checks.len(), 1);
    assert_eq!(checks[0].session, session());
    assert_eq!(checks[0].foreground, Some(process()));

    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    server.wait_audit(|line| {
        line.starts_with("event delivery ") && line.ends_with("route=inbox result=written")
    });
    let delivery = inbox.deliveries().remove(0);
    assert_eq!(delivery.session, session());
    assert_eq!(delivery.foreground, Some(process()));
    assert!(delivery.text.starts_with("[combine events] 1 event in "));
    assert!(server.control.prompts().is_empty());
    for line in server.audit.lines() {
        assert!(!line.contains("SOCKET-377"), "{line}");
    }
}

#[test]
fn bypass_is_typed() {
    let (server, inbox) = start();
    inbox.answer_checks(Err(NoInbox::HoldsMessages));
    inbox.answer_deliveries(InboxOutcome::NotDelivered(NoInbox::HoldsMessages));
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let subscribed = subscribe(&mut sub);
    assert_eq!(subscribed["delivery"], "prompt");
    assert_eq!(subscribed["note"], BYPASS_NOTE);

    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    let prompt = server.wait_prompts(1).remove(0);
    assert_eq!(prompt.term, term);
    assert_eq!(prompt.text, inbox.deliveries()[0].text);
    server.wait_audit(|line| line.ends_with("route=typed result=ok"));
    server.wait_audit(|line| line.ends_with("reason=holds_messages result=not_delivered"));
}

/// A daemon with no adapter for any inbox types a Claude Code subscriber's events.
#[test]
fn with_no_adapter_events_are_typed() {
    let server = start_with(None);
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let subscribed = subscribe(&mut sub);
    assert_eq!(subscribed["delivery"], "prompt");
    assert_eq!(subscribed["note"], UNPROVEN_NOTE);

    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    server.wait_prompts(1);
    server.wait_audit(|line| line.ends_with("reason=none result=not_delivered"));
}

#[test]
fn another_session_is_refused() {
    let (server, inbox) = start();
    inbox.answer_checks(Err(NoInbox::OtherSession));
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let refused = sub.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert_eq!(refused.code(), "caller_not_terminal", "{refused:?}");
    assert_eq!(
        refused.body["error"]["message"],
        "This Claude Code session isn't the one in its terminal, so Combine can't deliver events to it."
    );

    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    assert!(server.delivery().subscriptions.is_empty());
    assert!(inbox.deliveries().is_empty());
    assert!(server.control.prompts().is_empty());
}

#[test]
fn describe_waits_for_the_terminals_slot() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let hold = inbox.hold_deliveries();
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    wait_deliveries(&inbox, 1);

    let mut client = WireClient::open(&server.socket).0;
    client.send(&ClientMessage::SendPrompt(SendPrompt {
        request: RequestId(7),
        terminal: term,
        text: "describe".to_owned(),
    }));
    match client.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.request, Some(RequestId(7)));
            assert_eq!(error.code, ErrorCode::TerminalBusy);
        }
        other => panic!("expected terminal_busy, got {other:?}"),
    }
    assert!(server.control.prompts().is_empty());
    drop(hold);
}

#[test]
fn stop_cancels_an_inbox_send() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let hold = inbox.hold_deliveries();
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    wait_deliveries(&inbox, 1);

    let mut client = watcher(&server);
    assert!(stop(&mut client, &server, &term));
    server.wait_audit(|line| line.ends_with("route=inbox result=cancelled"));
    assert!(wait_until(ANSWER_WAIT, || {
        inbox.deliveries()[0].end == FakePromptEnd::Cancelled
    }));
    assert!(server.delivery().subscriptions.is_empty());
    assert!(server.control.prompts().is_empty());
    drop(hold);
}

#[test]
fn inbox_subscription_keeps_its_space() {
    let (server, inbox) = start();
    let away = server.dir.path().join("elsewhere");
    std::fs::create_dir_all(away.join(".git")).unwrap();
    let term = claude(&server);
    // A grouped terminal's space is where it works now.
    server.control.set_group(
        &term,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("agent".to_owned()),
        }),
    );
    server.wait_listed(Path::new(&server.space.0));
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);

    server
        .control
        .set_foreground_cwd(&term, Some(away.to_str().unwrap()));
    assert!(
        wait_until(ANSWER_WAIT, || {
            subscriber(&server, &term).space == away.to_str().unwrap()
        }),
        "the terminal never moved"
    );
    server
        .panels
        .emit(&server.space, "agent/note", "{}", None)
        .unwrap()
        .unwrap();
    wait_deliveries(&inbox, 1);
    let view = server.delivery();
    assert_eq!(view.subscriptions[0].space, server.space);

    // A new request is made in the terminal's current space.
    let mut moved = subscriber(&server, &term);
    let subscribed = subscribe(&mut moved);
    assert_eq!(subscribed["space"], away.to_str().unwrap());
    assert_eq!(
        server.delivery().subscriptions[0].space.0,
        subscribed["space"]
    );
}

#[test]
fn a_silent_foreground_holds_up_nothing_else() {
    let (mut server, inbox) = start();
    let term = claude(&server);
    let other = claude(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let hold = server.control.hold_foreground();
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    server.wait_delivery(|view| view.sends_started == 1);

    let mut second = McpWire::open(&server, terminal_caller(&server, &other), Era::Legacy);
    emit(&mut second, "agent/more");
    let view = server.delivery();
    assert_eq!(view.slots.len(), 1, "the first send is still out");
    assert!(inbox.deliveries().is_empty());

    let (stopped, stop) = mpsc::channel();
    thread::spawn(move || stopped.send(server.server.shutdown().is_none()));
    assert_eq!(stop.recv_timeout(ANSWER_WAIT), Ok(true));
    drop(hold);
}

#[test]
fn a_stream_opened_during_the_check_wins() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let hold = inbox.hold_checks();
    let id = begin_subscribe(&mut sub, &inbox, "agent/*", 1);

    let mut stream = McpWire::open(&server, claude_caller(&server, &term), Era::Modern);
    stream.wait_loaded();
    stream.send_with_id(
        json!("s-x"),
        "events/stream",
        json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}}),
    );
    stream.read_until(ANSWER_WAIT, |frame| {
        frame["method"] == "notifications/events/active"
    });
    hold.release();

    let refused = answer(&sub, id);
    assert_eq!(refused.code(), "delivery_mode_active", "{refused:?}");
    assert!(server.delivery().subscriptions.is_empty());
}

#[test]
fn a_terminal_that_ends_during_the_check() {
    let (server, inbox) = start();
    let exits = claude(&server);
    let changes = claude(&server);
    let mut first = subscriber(&server, &exits);
    let mut second = subscriber(&server, &changes);

    let hold = inbox.hold_checks();
    let left = begin_subscribe(&mut first, &inbox, "agent/*", 1);
    server.control.exit(&exits, Some(0));
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "terminal.finished" && event.payload.contains(&exits.0))
    });
    let changed = begin_subscribe(&mut second, &inbox, "agent/*", 2);
    set_app(&server, &changes, "codex");
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains("codex"))
    });
    hold.release();

    assert_eq!(answer(&first, left).code(), "no_agent_status");
    assert_eq!(answer(&second, changed).code(), "not_supported");
    assert!(server.delivery().subscriptions.is_empty());
}

#[test]
fn a_closed_channel_subscribes_nothing() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    let hold = inbox.hold_checks();
    begin_subscribe(&mut sub, &inbox, "agent/*", 1);

    let open = server.server.stats().connections();
    drop(sub.into_client());
    assert!(
        wait_until(ANSWER_WAIT, || server.server.stats().connections() < open),
        "the channel was never removed"
    );
    hold.release();

    let line = server.wait_audit(|line| line.starts_with("mcp subscribe_events "));
    assert!(line.contains("error="), "{line}");
    assert!(server.delivery().subscriptions.is_empty());
}

#[test]
fn the_last_check_to_end_wins() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut first = subscriber(&server, &term);
    let mut second = subscriber(&server, &term);

    let early = inbox.hold_checks();
    let first_id = begin_subscribe(&mut first, &inbox, "agent/first", 1);
    let late = inbox.hold_checks();
    let second_id = begin_subscribe(&mut second, &inbox, "agent/second", 2);
    late.release();
    assert!(!answer(&second, second_id).is_error);
    assert_eq!(server.delivery().subscriptions[0].topics, ["agent/second"]);
    early.release();
    assert!(!answer(&first, first_id).is_error);

    let view = server.delivery();
    assert_eq!(view.subscriptions.len(), 1);
    assert_eq!(view.subscriptions[0].topics, ["agent/first"]);
}

#[test]
fn stop_during_a_check() {
    let (server, inbox) = start();
    let term = claude(&server);
    let mut first = subscriber(&server, &term);
    subscribe(&mut first);

    let mut second = subscriber(&server, &term);
    let hold = inbox.hold_checks();
    let id = begin_subscribe(&mut second, &inbox, "agent/next", 2);
    let mut client = watcher(&server);
    assert!(stop(&mut client, &server, &term));
    assert!(server.delivery().subscriptions.is_empty());
    hold.release();

    assert!(!answer(&second, id).is_error);
    let view = server.delivery();
    assert_eq!(view.subscriptions.len(), 1);
    assert_eq!(view.subscriptions[0].topics, ["agent/next"]);
}

#[test]
fn restart_restores_nothing() {
    let (mut server, inbox) = start();
    let term = claude(&server);
    let mut sub = subscriber(&server, &term);
    assert_eq!(subscribe(&mut sub)["delivery"], "inbox");
    let hold = inbox.hold_deliveries();
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");
    wait_deliveries(&inbox, 1);

    server.restart();
    drop(WireClient::open(&server.socket));
    drop(hold);
    let mut client = WireClient::open(&server.socket).0;
    server.wait_listed(Path::new(&server.space.0));
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/note");

    let view = server.delivery();
    assert!(view.subscriptions.is_empty() && view.slots.is_empty());
    assert_eq!(view.sends_started, 0);
    assert_eq!(inbox.deliveries().len(), 1);
    assert!(server.control.prompts().is_empty());
    client.send(&ClientMessage::WatchTerminals(
        combine_protocol::WatchTerminals {
            request: RequestId(3),
        },
    ));
    loop {
        if let DaemonMessage::Terminals(terminals) = client.recv() {
            assert!(terminals
                .terminals
                .iter()
                .all(|info| info.subscribed != Some(SubscriptionDelivery::Inbox)));
            break;
        }
    }
}

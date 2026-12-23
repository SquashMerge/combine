#![cfg(feature = "test-support")]
//! Event subscriptions on the app's wire (fake backend, in-memory stores): the `subscribed` field
//! of every `terminals` message, the push that follows each way a subscription starts or ends,
//! and the client's `end_subscription`.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, EndSubscription, ErrorCode, McpCaller, RequestId,
    SubscriptionDelivery, TermId, Terminals, WatchLayout, WatchTerminals,
};
use combined::core::{describe_refusal, DeliveryLimits};
use combined::model::{AgentState, AgentStatus};
use combined::ports::{InboxOutcome, NoInbox};
use combined::rpc::ServeOptions;
use combined::testing::{
    FakeAgentInbox, FakeConfig, FakePromptEnd, FakeSendAnswer, ShortTempDir, WireClient,
    ANSWER_WAIT,
};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::json;

/// The agent `app` the tests use: accepted through `extra_verified_apps`.
const APP: &str = "combinetest";

/// A flush interval wide enough that what a test does right after a flush goes out together in
/// the next one.
const WIDE_FLUSH: Duration = Duration::from_millis(1500);

fn start() -> PanelServer {
    start_flushing(ServeOptions::default().flush_interval)
}

/// [`start`] with the server flushing at most every `flush_interval`.
fn start_flushing(flush_interval: Duration) -> PanelServer {
    start_with(flush_interval, None)
}

fn start_with(flush_interval: Duration, inbox: Option<Arc<FakeAgentInbox>>) -> PanelServer {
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
                extra_verified_apps: vec![APP.to_owned()],
                flush_interval,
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

fn status(state: AgentState) -> Option<AgentStatus> {
    Some(AgentStatus {
        app: Some(APP.to_owned()),
        ..AgentStatus::new(state)
    })
}

/// A terminal in the project folder, listed and reporting `state` as the test app.
fn agent(server: &PanelServer, state: AgentState) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    server.control.set_agent(&term, status(state));
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
    });
    term
}

fn subscriber(server: &PanelServer, term: &TermId) -> McpWire {
    McpWire::open(server, terminal_caller(server, term), Era::Legacy)
}

fn emitter(server: &PanelServer) -> McpWire {
    McpWire::open(server, cwd_caller(server), Era::Legacy)
}

fn subscribe(wire: &mut McpWire) {
    let answered = wire.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!answered.is_error, "{answered:?}");
}

fn emit(wire: &mut McpWire, topic: &str) {
    let answered = wire.tool("emit_event", json!({"topic": topic, "payload": {"n": 1}}));
    assert!(!answered.is_error, "{answered:?}");
}

/// Reads until the answer to `watch_terminals` request 1.
fn watch_terminals(client: &mut WireClient) -> Terminals {
    client.send(&combine_protocol::ClientMessage::WatchTerminals(
        WatchTerminals {
            request: RequestId(1),
        },
    ));
    loop {
        if let DaemonMessage::Terminals(terminals) = client.recv() {
            if terminals.request == Some(RequestId(1)) {
                return terminals;
            }
        }
    }
}

/// A client that watches the host's terminals and the project's layout, with both answers read.
fn watcher(server: &PanelServer) -> WireClient {
    let mut client = WireClient::open(&server.socket).0;
    watch_terminals(&mut client);
    client.send(&combine_protocol::ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(2),
        space: server.space.0.clone(),
    }));
    loop {
        if let DaemonMessage::Layout(layout) = client.recv() {
            if layout.request == Some(RequestId(2)) {
                return client;
            }
        }
    }
}

fn delivery_of(terminals: &Terminals, term: &TermId) -> Option<SubscriptionDelivery> {
    terminals
        .terminals
        .iter()
        .find(|info| info.id == *term)
        .unwrap_or_else(|| panic!("{term:?} is not listed"))
        .subscribed
}

/// Reads until a `terminals` push, not an answer, shows `term` as `want`.
fn push_with(client: &WireClient, term: &TermId, want: Option<SubscriptionDelivery>) {
    loop {
        if let DaemonMessage::Terminals(push) = client.recv() {
            if push.request.is_none()
                && push.terminals.iter().any(|info| info.id == *term)
                && delivery_of(&push, term) == want
            {
                return;
            }
        }
    }
}

/// Fails when a `terminals` push arrives within a moment.
fn assert_no_push(client: &WireClient) {
    while let Some(message) = client.recv_within(Duration::from_millis(400)) {
        assert!(
            !matches!(message, DaemonMessage::Terminals(_)),
            "unexpected push: {message:?}"
        );
    }
}

fn expect_error(client: &WireClient, request: u64, code: ErrorCode, text: &str) {
    loop {
        if let DaemonMessage::Error(error) = client.recv() {
            if error.request == Some(RequestId(request)) {
                assert_eq!(error.code, code, "{}", error.message);
                assert_eq!(error.message, text);
                return;
            }
        }
    }
}

/// Reads until the `subscription_ended` for `request`, which must carry `ended`.
fn expect_ended(client: &WireClient, request: u64, space: &str, term: &TermId, ended: bool) {
    loop {
        if let DaemonMessage::SubscriptionEnded(reply) = client.recv() {
            if reply.request == RequestId(request) {
                assert_eq!(reply.space, space);
                assert_eq!(reply.terminal.as_ref(), Some(term));
                assert_eq!(reply.session, None);
                assert_eq!(reply.ended, ended);
                return;
            }
        }
    }
}

#[test]
fn subscribing_pushes_the_terminal_as_prompt() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let shell = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    loop {
        if let DaemonMessage::Terminals(push) = client.recv() {
            if push.request.is_none() && delivery_of(&push, &term).is_some() {
                assert_eq!(
                    delivery_of(&push, &term),
                    Some(SubscriptionDelivery::Prompt)
                );
                assert_eq!(delivery_of(&push, &shell), None);
                break;
            }
        }
    }
}

#[test]
fn end_subscription_pushes_null_then_answers_ended() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    client.end_subscription(RequestId(61), &server.space.0, term.clone());
    loop {
        match client.recv() {
            DaemonMessage::SubscriptionEnded(reply) => {
                panic!("subscription_ended arrived before the push: {reply:?}")
            }
            DaemonMessage::Terminals(push)
                if push.request.is_none() && delivery_of(&push, &term).is_none() =>
            {
                break
            }
            _ => {}
        }
    }
    expect_ended(&client, 61, &server.space.0, &term, true);
    server.wait_delivery(|view| view.subscriptions.is_empty());
}

/// Reads until the `subscription_ended` for `request`, which must carry `ended: true`, and
/// returns every `terminals` message before it as its `request` and `term`'s `subscribed`.
fn listings_before_ended(
    client: &WireClient,
    request: u64,
    term: &TermId,
) -> Vec<(Option<RequestId>, Option<SubscriptionDelivery>)> {
    let mut listings = Vec::new();
    loop {
        match client.recv() {
            DaemonMessage::Terminals(terminals) => {
                listings.push((terminals.request, delivery_of(&terminals, term)));
            }
            DaemonMessage::SubscriptionEnded(reply) if reply.request == RequestId(request) => {
                assert!(reply.ended, "{reply:?}");
                return listings;
            }
            _ => {}
        }
    }
}

/// The agent subscribes again after the end and before the next flush: the requester's listing
/// shows the replacement, and comes before `subscription_ended { ended: true }`.
#[test]
fn a_resubscribe_before_the_flush_lists_the_replacement_before_ended() {
    let server = start_flushing(WIDE_FLUSH);
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    // A flush has just written this push, so the next is at least `WIDE_FLUSH` away.
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    client.end_subscription(RequestId(71), &server.space.0, term.clone());
    server.wait_delivery(|view| view.subscriptions.is_empty());
    // Answered in the next flush, the one that carries the end's reply.
    subscribe(&mut sub);
    assert_eq!(
        listings_before_ended(&client, 71, &term),
        vec![(None, Some(SubscriptionDelivery::Prompt))],
        "one push showing the replacement must come before subscription_ended"
    );
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

/// A `watch_terminals` and an `end_subscription` in one flush: the request's answer stands for
/// the push, reports `subscribed: null` and comes before `subscription_ended`.
#[test]
fn a_watch_answer_in_the_ending_flush_reports_null_before_ended() {
    let server = start_flushing(WIDE_FLUSH);
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    // A flush has just written this push, so the next is at least `WIDE_FLUSH` away.
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    client.send(&combine_protocol::ClientMessage::WatchTerminals(
        WatchTerminals {
            request: RequestId(72),
        },
    ));
    client.end_subscription(RequestId(73), &server.space.0, term.clone());
    assert_eq!(
        listings_before_ended(&client, 73, &term),
        vec![(Some(RequestId(72)), None)],
        "the answer, reporting null, must come before subscription_ended"
    );
    assert!(server.delivery().subscriptions.is_empty());
}

#[test]
fn end_subscription_without_one_answers_ended_false() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    client.end_subscription(RequestId(62), &server.space.0, term.clone());
    expect_ended(&client, 62, &server.space.0, &term, false);
    while let Some(message) = client.recv_within(Duration::from_millis(400)) {
        assert!(
            !matches!(
                message,
                DaemonMessage::Error(_) | DaemonMessage::Terminals(_)
            ),
            "ended false sends no error and no push: {message:?}"
        );
    }
}

/// No session has a subscription yet, so naming one ends nothing; the terminal's stays.
#[test]
fn end_subscription_of_a_session_answers_ended_false() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    client.send(&stop(63, &server.space.0, None, Some("s1")));
    loop {
        if let DaemonMessage::SubscriptionEnded(reply) = client.recv() {
            assert_eq!(reply.request, RequestId(63));
            assert_eq!(reply.terminal, None);
            assert_eq!(reply.session.as_deref(), Some("s1"));
            assert!(!reply.ended);
            break;
        }
    }
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

#[test]
fn end_subscription_names_exactly_one_of_terminal_and_session() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let both = stop(64, &server.space.0, Some(&term), Some("s1"));
    let neither = stop(65, &server.space.0, None, None);
    for (request, message) in [(64, both), (65, neither)] {
        client.send(&message);
        expect_error(
            &client,
            request,
            ErrorCode::InvalidRequest,
            "name one terminal or one session",
        );
    }
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

/// Every terminal with an agent status Describe can't reach says why, and no other does.
#[test]
fn the_listing_carries_describes_refusal() {
    let server = start();
    let apps = ["claude-code", "opencode", "antigravity", "codex", APP];
    let terms: Vec<TermId> = apps
        .into_iter()
        .map(|app| {
            let term = agent(&server, AgentState::Idle);
            server.control.set_agent(
                &term,
                Some(AgentStatus {
                    app: Some(app.to_owned()),
                    ..AgentStatus::new(AgentState::Working)
                }),
            );
            term
        })
        .collect();
    let shell = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    server.wait_events(&server.space, |events| {
        terms.iter().all(|term| {
            events.iter().any(|event| {
                event.payload.contains(&term.0) && event.payload.contains(r#""state":"working""#)
            })
        })
    });

    let mut client = WireClient::open(&server.socket).0;
    let listed = watch_terminals(&mut client);
    let refusal_of = |term: &TermId| {
        let info = listed.terminals.iter().find(|info| info.id == *term);
        info.unwrap().prompt_refusal.clone()
    };
    for (term, app) in terms.iter().zip(apps) {
        let want = (app == "codex").then(|| describe_refusal(Some("codex")));
        assert_eq!(refusal_of(term), want, "{app}");
    }
    assert_eq!(refusal_of(&shell), None);
}

fn stop(request: u64, space: &str, term: Option<&TermId>, session: Option<&str>) -> ClientMessage {
    ClientMessage::EndSubscription(EndSubscription {
        request: RequestId(request),
        space: space.to_owned(),
        terminal: term.cloned(),
        session: session.map(str::to_owned),
    })
}

#[test]
fn end_subscription_refuses_an_unknown_space() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    client.end_subscription(RequestId(63), "/nowhere", term);
    expect_error(
        &client,
        63,
        ErrorCode::UnknownSpace,
        "the host lists no such space",
    );
}

#[test]
fn end_subscription_refuses_an_unwatched_space() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let mut client = WireClient::open(&server.socket).0;
    watch_terminals(&mut client);
    client.end_subscription(RequestId(64), &server.space.0, term);
    expect_error(
        &client,
        64,
        ErrorCode::InvalidRequest,
        "the connection isn't watching that space",
    );
    assert_eq!(server.delivery().subscriptions.len(), 1);
}

/// The other space is a fresh scratch folder of this run, removed when the test ends.
#[test]
fn end_subscription_refuses_a_terminal_outside_the_space() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let other_scratch = ShortTempDir::new();
    let other_dir = other_scratch.path().to_owned();
    let other = server.spawn_terminal_in(&other_dir);
    server.wait_listed(&other_dir);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let mut client = watcher(&server);
    for (request, terminal) in [(65, TermId("hc:nope".to_owned())), (66, other)] {
        client.end_subscription(RequestId(request), &server.space.0, terminal);
        expect_error(
            &client,
            request,
            ErrorCode::UnknownTerminal,
            "the space lists no such terminal",
        );
    }
    assert_eq!(server.delivery().subscriptions.len(), 1);
    drop(other_scratch);
    assert!(
        !other_dir.exists(),
        "{} was left behind",
        other_dir.display()
    );
}

#[test]
fn end_subscription_cancels_the_send_in_flight() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = watcher(&server);
    let hold = server.control.hold_sends();
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one");
    server.wait_prompts(1);

    client.end_subscription(RequestId(67), &server.space.0, term.clone());
    expect_ended(&client, 67, &server.space.0, &term, true);
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[0].end == FakePromptEnd::Cancelled
        }),
        "the send was never cancelled"
    );
    drop(hold);
}

#[test]
fn unsubscribe_events_pushes_null() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));
    let answered = sub.tool("unsubscribe_events", json!({}));
    assert_eq!(answered.body, json!({"ended": true}));
    push_with(&client, &term, None);
}

#[test]
fn closing_the_mcp_channel_pushes_null() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));
    drop(sub.into_client());
    push_with(&client, &term, None);
}

#[test]
fn the_terminals_exit_pushes_null() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));
    server.control.exit(&term, Some(0));
    push_with(&client, &term, None);
}

#[test]
fn status_going_to_none_pushes_null() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));
    server.control.set_agent(&term, None);
    push_with(&client, &term, None);
}

#[test]
fn a_send_answered_finished_pushes_null() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));
    server.control.answer_next_send(FakeSendAnswer::Finished);
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one");
    server.wait_prompts(1);
    push_with(&client, &term, None);
    server.wait_delivery(|view| view.subscriptions.is_empty());
}

#[test]
fn a_replacing_subscription_stays_prompt() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let client = watcher(&server);
    let mut first = subscriber(&server, &term);
    subscribe(&mut first);
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    let mut second = subscriber(&server, &term);
    subscribe(&mut second);
    assert_eq!(server.delivery().subscriptions.len(), 1);
    assert_no_push(&client);
    let mut fresh = WireClient::open(&server.socket).0;
    let answer = watch_terminals(&mut fresh);
    assert_eq!(
        delivery_of(&answer, &term),
        Some(SubscriptionDelivery::Prompt)
    );
}

#[test]
fn watch_terminals_answer_carries_subscribed() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let shell = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    let mut before = WireClient::open(&server.socket).0;
    let answer = watch_terminals(&mut before);
    assert_eq!(delivery_of(&answer, &term), None);
    assert_eq!(delivery_of(&answer, &shell), None);

    let mut sub = subscriber(&server, &term);
    subscribe(&mut sub);
    let mut after = WireClient::open(&server.socket).0;
    let answer = watch_terminals(&mut after);
    assert_eq!(
        delivery_of(&answer, &term),
        Some(SubscriptionDelivery::Prompt)
    );
    assert_eq!(delivery_of(&answer, &shell), None);
}

#[test]
fn route_change_is_pushed() {
    let inbox = Arc::new(FakeAgentInbox::new());
    let server = start_with(
        ServeOptions::default().flush_interval,
        Some(Arc::clone(&inbox)),
    );
    let term = agent(&server, AgentState::Working);
    server.control.set_agent(
        &term,
        Some(AgentStatus {
            app: Some("claude-code".to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let client = watcher(&server);
    let caller = McpCaller {
        agent_socket: Some("/scratch/claude.sock".to_owned()),
        ..terminal_caller(&server, &term)
    };
    let mut sub = McpWire::open(&server, caller, Era::Legacy);
    subscribe(&mut sub);
    push_with(&client, &term, Some(SubscriptionDelivery::Inbox));

    inbox.answer_deliveries(InboxOutcome::NotDelivered(NoInbox::Unavailable("connect")));
    let mut emit_wire = emitter(&server);
    emit(&mut emit_wire, "agent/one");
    push_with(&client, &term, Some(SubscriptionDelivery::Prompt));

    inbox.answer_deliveries(InboxOutcome::Written);
    emit(&mut emit_wire, "agent/two");
    push_with(&client, &term, Some(SubscriptionDelivery::Inbox));
}

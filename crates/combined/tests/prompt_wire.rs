#![cfg(feature = "test-support")]
//! The client's `send_prompt` on the running server (fake backend, in-memory stores): the one
//! typed call, the checks that refuse it, the send slot it shares with event delivery, and how
//! every backend outcome and failure is answered. Waits are polls with a deadline.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::thread;
use std::time::Duration;

use combine_protocol::{DaemonMessage, ErrorCode, PromptOutcome, RequestId, TermId};
use combined::core::{check_prompt_text, DeliveryLimits};
use combined::model::{AgentState, AgentStatus};
use combined::ports::{BackendError, BackendResult, CursorRow};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, FakePromptEnd, FakeSendAnswer, WireClient, ANSWER_WAIT};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::json;

/// The agent `app` the tests use: accepted through `extra_verified_apps`.
const APP: &str = "combinetest";

fn backend(prompt_delivery: bool) -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = prompt_delivery;
    config
}

fn limits() -> DeliveryLimits {
    DeliveryLimits {
        spacing_ms: 0,
        send_timeout_ms: 600_000,
        ..DeliveryLimits::default()
    }
}

fn start_with(config: FakeConfig, delivery: DeliveryLimits) -> PanelServer {
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                delivery,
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
    start_with(backend(true), limits())
}

fn status(app: Option<&str>, state: AgentState) -> Option<AgentStatus> {
    Some(AgentStatus {
        app: app.map(str::to_owned),
        ..AgentStatus::new(state)
    })
}

/// A terminal in the project folder, listed and reporting `state` as the test app.
fn agent(server: &PanelServer, state: AgentState) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server.control.set_agent(&term, status(Some(APP), state));
    wait_agent(server, &term);
    term
}

/// Waits until the daemon has taken the terminal's status, which a send then checks.
fn wait_agent(server: &PanelServer, term: &TermId) {
    server.wait_events(&server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
    });
}

/// The next `prompt_sent` or `error` that answers `request`.
fn reply(client: &WireClient, request: u64) -> DaemonMessage {
    loop {
        let message = client.recv();
        match &message {
            DaemonMessage::PromptSent(sent) if sent.request == RequestId(request) => {
                return message
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return message
            }
            _ => {}
        }
    }
}

fn expect_sent(message: DaemonMessage, outcome: PromptOutcome) {
    match message {
        DaemonMessage::PromptSent(sent) => assert_eq!(sent.outcome, outcome),
        other => panic!("expected prompt_sent, got {other:?}"),
    }
}

fn expect_error(message: DaemonMessage, code: ErrorCode, text: &str) {
    match message {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, code, "{}", error.message);
            assert_eq!(error.message, text);
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

/// What a send's answer becomes: the outcome, or the error code and text.
type Expected = Result<PromptOutcome, (ErrorCode, String)>;

fn subscriber(server: &PanelServer, term: &TermId) -> McpWire {
    McpWire::open(server, terminal_caller(server, term), Era::Legacy)
}

fn emitter(server: &PanelServer) -> McpWire {
    McpWire::open(server, cwd_caller(server), Era::Legacy)
}

#[test]
fn send_prompt_types_the_text_once_and_answers_sent() {
    let server = start();
    let term = agent(&server, AgentState::Idle);
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(41), term.clone(), "Please build a panel.");
    expect_sent(reply(&client, 41), PromptOutcome::Sent);
    let prompts = server.control.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].term, term);
    assert_eq!(prompts[0].text, "Please build a panel.");
    server.wait_delivery(|view| view.slots.is_empty());
}

#[test]
fn a_multi_line_prompt_is_one_send_prompt_call() {
    let server = start();
    let term = agent(&server, AgentState::Idle);
    let mut client = WireClient::open(&server.socket).0;
    let text = "line one\nline two\n\tindented line three";
    client.send_prompt(RequestId(1), term, text);
    expect_sent(reply(&client, 1), PromptOutcome::Sent);
    let prompts = server.control.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].text, text);
}

#[test]
fn each_verified_program_is_typed_once() {
    let server = start();
    let terms: Vec<TermId> = ["claude-code", "opencode", "antigravity"]
        .into_iter()
        .map(|app| {
            let term = server.spawn_terminal();
            server.wait_listed(std::path::Path::new(&server.space.0));
            server
                .control
                .set_agent(&term, status(Some(app), AgentState::Idle));
            wait_agent(&server, &term);
            term
        })
        .collect();
    let mut client = WireClient::open(&server.socket).0;
    let text = "line one\nline two\n\tindented line three";
    for (request, term) in (1..).zip(&terms) {
        client.send_prompt(RequestId(request), term.clone(), text);
        expect_sent(reply(&client, request), PromptOutcome::Sent);
    }
    let prompts = server.control.prompts();
    assert_eq!(prompts.len(), terms.len());
    for (prompt, term) in prompts.iter().zip(&terms) {
        assert_eq!((&prompt.term, prompt.text.as_str()), (term, text));
    }
}

/// A terminal that reports Codex, idle.
fn codex(server: &PanelServer) -> TermId {
    let term = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
        .control
        .set_agent(&term, status(Some("codex"), AgentState::Idle));
    wait_agent(server, &term);
    term
}

fn cursor(column: u16, text: &str) -> BackendResult<Option<CursorRow>> {
    let dim = text.strip_prefix("› ").unwrap_or_default().to_owned();
    Ok(Some(CursorRow {
        column,
        text: text.to_owned(),
        dim,
        above: "an answer".to_owned(),
    }))
}

/// Codex reports no `blocked` for its menus: a prompt typed there is lost and its submit key picks
/// an entry.
#[test]
fn codex_is_typed_only_into_its_empty_message_box() {
    let server = start();
    let term = codex(&server);
    let mut client = WireClient::open(&server.socket).0;
    let shut = "Codex shows a menu or has a draft; close or clear it and send again.";
    let unseen = "Combine couldn't see Codex's screen, so it typed nothing; send again.";
    let empty = cursor(2, "› Ask Codex to do anything").unwrap().unwrap();
    // The same words as a draft, and an image attached to an empty one.
    let draft = CursorRow {
        dim: String::new(),
        ..empty.clone()
    };
    let image = CursorRow {
        above: "[Image #12]".to_owned(),
        ..empty
    };
    let cases = [
        (Ok(Some(draft)), shut),
        (Ok(Some(image)), shut),
        (Ok(None), shut),
        (cursor(9, "› hello m"), shut),
        (cursor(2, "› half a draft"), shut),
        (cursor(2, "!"), shut),
        (cursor(4, "› Ask Codex to do anything"), shut),
        (cursor(2, "› Ask Codex to do anything   p  Presets"), shut),
        (cursor(2, ""), shut),
        (Err(BackendError::Failed("no paint".to_owned())), unseen),
    ];
    for (request, (row, why)) in (1..).zip(cases) {
        server.control.set_cursor_row(&term, row);
        client.send_prompt(RequestId(request), term.clone(), "hello");
        expect_error(reply(&client, request), ErrorCode::TerminalBusy, why);
        server.wait_delivery(|view| view.slots.is_empty());
    }
    assert!(server.control.prompts().is_empty());

    // The line feed ends a name Codex would complete instead of sending.
    server
        .control
        .set_cursor_row(&term, cursor(2, "› Ask Codex to do anything"));
    client.send_prompt(RequestId(90), term, "Look at @main");
    expect_sent(reply(&client, 90), PromptOutcome::Sent);
    let prompts = server.control.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].text, "Look at @main\n");
}

/// A program that redraws hides its cursor for a moment.
#[test]
fn codex_is_looked_at_again_before_it_is_refused() {
    let server = start();
    let term = codex(&server);
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(1), term.clone(), "hello");
    server.wait_delivery(|view| view.sends_started == 1);
    server
        .control
        .set_cursor_row(&term, cursor(2, "› Ask Codex to do anything"));
    expect_sent(reply(&client, 1), PromptOutcome::Sent);
}

#[test]
fn send_prompt_and_event_delivery_share_the_terminal_slot() {
    let server = start();
    let term = agent(&server, AgentState::Working);
    let mut client = WireClient::open(&server.socket).0;
    let mut sub = subscriber(&server, &term);
    let subscribed = sub.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!subscribed.is_error, "{subscribed:?}");
    let mut emit = emitter(&server);

    // A prompt holds the slot: the subscription's batch waits, then goes out after it.
    let hold = server.control.hold_sends();
    client.send_prompt(RequestId(1), term.clone(), "typed by the client");
    server.wait_prompts(1);
    let emitted = emit.tool(
        "emit_event",
        json!({"topic": "agent/note", "payload": {"n": 1}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");
    let view = server.delivery();
    assert_eq!(view.sends_started, 1);
    assert_eq!(view.subscriptions[0].pending, 1);
    drop(hold);
    expect_sent(reply(&client, 1), PromptOutcome::Sent);
    let prompts = server.wait_prompts(2);
    assert_eq!(prompts[0].text, "typed by the client");
    assert!(prompts[1].text.contains(" agent/note "));
    server.wait_delivery(|view| view.slots.is_empty());

    // A subscription's send holds the slot: a prompt is busy and types nothing.
    let hold = server.control.hold_sends();
    let emitted = emit.tool(
        "emit_event",
        json!({"topic": "agent/note", "payload": {"n": 2}}),
    );
    assert!(!emitted.is_error, "{emitted:?}");
    server.wait_prompts(3);
    client.send_prompt(RequestId(2), term, "too soon");
    expect_error(
        reply(&client, 2),
        ErrorCode::TerminalBusy,
        "a prompt is already being typed into this terminal; try again shortly",
    );
    assert_eq!(server.control.prompts().len(), 3);
    drop(hold);
}

#[test]
fn refusals_type_nothing() {
    let server = start();
    let idle = agent(&server, AgentState::Idle);
    let plain = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let other = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
        .control
        .set_agent(&other, status(Some("other-agent"), AgentState::Idle));
    wait_agent(&server, &other);
    let mut client = WireClient::open(&server.socket).0;

    client.send_prompt(RequestId(1), TermId("fake:nope".to_owned()), "hello");
    expect_error(
        reply(&client, 1),
        ErrorCode::UnknownTerminal,
        "the host lists no such terminal",
    );
    client.send_prompt(RequestId(2), plain, "hello");
    expect_error(
        reply(&client, 2),
        ErrorCode::NoAgentStatus,
        "the terminal reports no agent status",
    );
    client.send_prompt(RequestId(3), other, "hello");
    expect_error(
        reply(&client, 3),
        ErrorCode::NotSupported,
        &combined::core::describe_refusal(Some("other-agent")),
    );
    client.send_prompt(RequestId(4), idle.clone(), "");
    expect_error(
        reply(&client, 4),
        ErrorCode::InvalidRequest,
        "the prompt is empty",
    );
    client.send_prompt(RequestId(5), idle.clone(), "bad \u{1b}[31m escape");
    expect_error(
        reply(&client, 5),
        ErrorCode::InvalidRequest,
        "the prompt holds a control character other than line feed or tab",
    );
    let long = "a".repeat(16_385);
    assert_eq!(
        check_prompt_text(&long, 16_384),
        Err("the prompt is 16385 bytes; the limit is 16384".to_owned())
    );
    client.send_prompt(RequestId(6), idle, &long);
    expect_error(
        reply(&client, 6),
        ErrorCode::InvalidRequest,
        "the prompt is 16385 bytes; the limit is 16384",
    );
    assert!(server.control.prompts().is_empty());
    assert_eq!(server.delivery().sends_started, 0);

    let server = start_with(backend(false), limits());
    let term = server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    server
        .control
        .set_agent(&term, status(Some(APP), AgentState::Idle));
    wait_agent(&server, &term);
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(7), term, "hello");
    expect_error(
        reply(&client, 7),
        ErrorCode::NotSupported,
        "this host's terminal backend can't type a prompt into a terminal",
    );
    assert!(server.control.prompts().is_empty());
}

#[test]
fn a_connection_may_have_four_prompts_running() {
    let server = start();
    let terms: Vec<TermId> = (0..5).map(|_| agent(&server, AgentState::Idle)).collect();
    let mut client = WireClient::open(&server.socket).0;
    let hold = server.control.hold_sends();
    for (n, term) in terms.iter().take(4).enumerate() {
        client.send_prompt(RequestId(n as u64 + 1), term.clone(), "hello");
    }
    server.wait_prompts(4);
    client.send_prompt(RequestId(5), terms[4].clone(), "hello");
    expect_error(
        reply(&client, 5),
        ErrorCode::InvalidRequest,
        "too many prompt requests in flight; the limit is 4",
    );
    assert_eq!(server.control.prompts().len(), 4);
    drop(hold);
    // The four sends end in any order.
    let mut answered = Vec::new();
    while answered.len() < 4 {
        match client.recv() {
            DaemonMessage::PromptSent(sent) => {
                assert_eq!(sent.outcome, PromptOutcome::Sent);
                answered.push(sent.request.0);
            }
            other => panic!("expected prompt_sent, got {other:?}"),
        }
    }
    answered.sort_unstable();
    assert_eq!(answered, [1, 2, 3, 4]);
}

#[test]
fn blocked_is_answered_held() {
    let server = start();
    let term = agent(&server, AgentState::Blocked);
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(1), term, "hello");
    expect_sent(reply(&client, 1), PromptOutcome::Held);
    assert!(server.control.prompts().is_empty());
    let view = server.delivery();
    assert!(view.slots.is_empty());
    assert_eq!(view.sends_started, 0);
}

#[test]
fn backend_outcomes_and_failures_map_to_their_answers() {
    let server = start();
    let term = agent(&server, AgentState::Idle);
    let mut client = WireClient::open(&server.socket).0;
    let failed = BackendError::Failed("the connection closed before the reply".to_owned());
    let cases: Vec<(FakeSendAnswer, Expected)> = vec![
        (FakeSendAnswer::Sent { turn: 3 }, Ok(PromptOutcome::Sent)),
        (FakeSendAnswer::Blocked, Ok(PromptOutcome::Held)),
        (FakeSendAnswer::Unsubmitted, Ok(PromptOutcome::Unsubmitted)),
        (
            FakeSendAnswer::NotFound,
            Err((
                ErrorCode::UnknownTerminal,
                "the host lists no such terminal".to_owned(),
            )),
        ),
        (
            FakeSendAnswer::Finished,
            Err((
                ErrorCode::InvalidRequest,
                "the terminal has exited".to_owned(),
            )),
        ),
        (
            FakeSendAnswer::Lost,
            Err((
                ErrorCode::Internal,
                format!("couldn't type the prompt: {failed}"),
            )),
        ),
    ];
    for (n, (answer, expected)) in cases.into_iter().enumerate() {
        let request = n as u64 + 1;
        server.control.answer_next_send(answer);
        client.send_prompt(RequestId(request), term.clone(), "hello");
        match expected {
            Ok(outcome) => expect_sent(reply(&client, request), outcome),
            Err((code, text)) => expect_error(reply(&client, request), code, &text),
        }
        server.wait_delivery(|view| view.slots.is_empty());
    }
    assert_eq!(server.control.prompts().len(), 6);
}

#[test]
fn a_backend_timeout_is_answered_internal_with_its_reason() {
    let server = start();
    let term = agent(&server, AgentState::Idle);
    let mut client = WireClient::open(&server.socket).0;
    server.control.answer_next_send(FakeSendAnswer::Timeout);
    client.send_prompt(RequestId(1), term, "hello");
    expect_error(
        reply(&client, 1),
        ErrorCode::Internal,
        &format!(
            "couldn't type the prompt: {}",
            BackendError::Failed("terminal.send timed out".to_string())
        ),
    );
    server.wait_delivery(|view| view.slots.is_empty());
}

#[test]
fn a_closed_connection_leaves_the_prompt_running() {
    let server = start();
    let term = agent(&server, AgentState::Idle);
    let hold = server.control.hold_sends();
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(1), term.clone(), "hello");
    server.wait_prompts(1);
    drop(client);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(server.control.prompts()[0].end, FakePromptEnd::Waiting);
    let view = server.delivery();
    assert!(
        view.slots
            .iter()
            .any(|slot| slot.terminal.as_ref() == Some(&term) && !slot.cancelled),
        "{view:?}"
    );
    drop(hold);
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[0].end == FakePromptEnd::Answered
        }),
        "the send never finished"
    );
    server.wait_delivery(|view| view.slots.is_empty());
}

#[test]
fn a_prompt_past_its_slot_deadline_is_stopped_and_answered_internal() {
    let server = start_with(
        backend(true),
        DeliveryLimits {
            send_timeout_ms: 200,
            spacing_ms: 0,
            ..DeliveryLimits::default()
        },
    );
    let term = agent(&server, AgentState::Idle);
    let hold = server.control.hold_sends();
    let mut client = WireClient::open(&server.socket).0;
    client.send_prompt(RequestId(1), term.clone(), "hello");
    server.wait_prompts(1);
    thread::sleep(Duration::from_millis(300));
    // Nothing runs the slot expiry until a later wake; a status change is one.
    server
        .control
        .set_agent(&term, status(Some(APP), AgentState::Working));
    expect_error(
        reply(&client, 1),
        ErrorCode::Internal,
        "the terminal didn't answer within 200 ms; the prompt may have been typed",
    );
    assert!(
        wait_until(ANSWER_WAIT, || {
            server.control.prompts()[0].end == FakePromptEnd::Cancelled
        }),
        "the send was never stopped"
    );
    server.wait_delivery(|view| view.slots.is_empty());
    drop(hold);
}

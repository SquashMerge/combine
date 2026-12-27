#![cfg(feature = "test-support")]
//! Subscriptions of OpenCode sessions, on the running server (fake backend, fake inbox): who may
//! subscribe, which terminal a session is linked to, where its batches go, and whose an event is
//! between sessions and terminals. Every wait is a poll with a deadline, and an absence is read
//! through the delivery view after a tool reply, which a later loop pass has already pumped.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::path::Path;
use std::sync::Arc;

use combine_protocol::{
    ClientMessage, DaemonMessage, McpCaller, RequestId, TermId, Terminals, WatchLayout,
    WatchTerminals,
};
use combined::core::{events_refusal, unknown_session_refusal, DeliveryLimits, SubscriptionView};
use combined::model::{AgentState, AgentStatus, Foreground, SpaceId, TermGroup};
use combined::ports::{BackendError, InboxOutcome, NoInbox, SessionFacts};
use combined::rpc::ServeOptions;
use combined::testing::{
    FakeAgentInbox, FakeConfig, FakeDelivery, FakePromptEnd, WireClient, ANSWER_WAIT,
};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, tool_result, wire_options, McpWire, ToolResult};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// The sessions OpenCode stamps and the titles it gives them. None may reach a log line.
const SESSION: &str = "ses_SUB-377";
const OTHER_SESSION: &str = "ses_OTHER-377";
const TITLE: &str = "Fix the SECRET build";

const SERVICE: &str = "opencode";
const STANDALONE: &str = "opencode --standalone";
const STANDALONE_REFUSAL: &str =
    "Combine can't deliver events to opencode --standalone. Run opencode without it.";
const UNCONFIRMED_SERVER: &str = "Combine couldn't confirm that this agent runs in OpenCode's shared service, so it can't deliver events to it. Restart this MCP server and try again.";
const QUEUED_NOTE: &str = "Events are queued in this session's inbox.";

/// How long a retried send waits in these tests: long enough that a test can look in between.
const RETRY_MS: u64 = 200;

struct Rig {
    server: PanelServer,
    inbox: Arc<FakeAgentInbox>,
    /// A shell in the project folder, which makes the folder a space.
    home: TermId,
}

fn rig() -> Rig {
    rig_spaced(0)
}

fn rig_spaced(spacing_ms: u64) -> Rig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = true;
    let inbox = Arc::new(FakeAgentInbox::new());
    let server = PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                delivery: DeliveryLimits {
                    spacing_ms,
                    send_timeout_ms: 600_000,
                    ..DeliveryLimits::default()
                },
                ..wire_options()
            },
            agent_inbox: Some(Arc::clone(&inbox) as _),
            ..PanelServerConfig::default()
        },
        config,
    );
    let home = server.spawn_terminal();
    server.wait_listed(Path::new(&server.space.0));
    Rig {
        server,
        inbox,
        home,
    }
}

fn titled(title: &str) -> SessionFacts {
    SessionFacts {
        title: Some(title.to_owned()),
    }
}

fn process(argv: &[&str]) -> Foreground {
    Foreground {
        pid: 4242,
        argv: argv.iter().map(|arg| (*arg).to_owned()).collect(),
    }
}

/// A `tools/call` whose `_meta` is `meta`.
fn call_with_meta(wire: &mut McpWire, meta: Value, tool: &str, arguments: Value) -> ToolResult {
    let params = json!({"name": tool, "arguments": arguments, "_meta": meta});
    wire.send(&json!({"jsonrpc": "2.0", "id": "s-1", "method": "tools/call", "params": params}));
    let reply = wire.recv();
    assert_eq!(reply["id"], "s-1", "{reply}");
    tool_result(&reply)
}

/// A call OpenCode stamped with `session`.
fn stamped(wire: &mut McpWire, session: &str, tool: &str, arguments: Value) -> ToolResult {
    call_with_meta(
        wire,
        json!({"ai.opencode/sessionID": session}),
        tool,
        arguments,
    )
}

fn topics(patterns: &[&str]) -> Value {
    json!({ "topics": patterns })
}

impl Rig {
    fn set_agent(&self, term: &TermId, app: &str, state: AgentState) {
        self.server.control.set_agent(
            term,
            Some(AgentStatus {
                app: Some(app.to_owned()),
                ..AgentStatus::new(state)
            }),
        );
    }

    /// A listed terminal running `app`, working, once the daemon has heard of its status.
    fn terminal(&self, app: &str, title: Option<&str>) -> TermId {
        let term = self.server.spawn_terminal();
        self.server.wait_listed(Path::new(&self.server.space.0));
        self.server
            .control
            .set_title(&term, title.map(str::to_owned));
        self.server
            .control
            .set_foreground(&term, Ok(Some(process(&[app]))));
        self.set_agent(&term, app, AgentState::Working);
        self.server.wait_events(&self.server.space, |events| {
            events
                .iter()
                .any(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
        });
        term
    }

    /// An OpenCode terminal whose window shows the session titled `title`.
    fn showing(&self, title: &str) -> TermId {
        self.terminal("opencode", Some(&format!("OC | {title}")))
    }

    /// A caller the shim reports `program` for, claiming `claim` or no terminal.
    fn caller(&self, program: Option<&str>, claim: Option<&TermId>) -> McpCaller {
        let caller = match claim {
            Some(term) => terminal_caller(&self.server, term),
            None => cwd_caller(&self.server),
        };
        McpCaller {
            agent_program: program.map(str::to_owned),
            ..caller
        }
    }

    fn open(&self, program: Option<&str>, claim: Option<&TermId>) -> McpWire {
        McpWire::open(&self.server, self.caller(program, claim), Era::Legacy)
    }

    /// A channel of OpenCode's shared service that claims no terminal.
    fn service(&self) -> McpWire {
        self.open(Some(SERVICE), None)
    }

    /// Subscribes `session`, whose check answers `title`, from `wire`.
    fn subscribe(
        &self,
        wire: &mut McpWire,
        session: &str,
        title: Option<&str>,
        patterns: &[&str],
    ) -> Value {
        self.inbox.answer_checks(Ok(SessionFacts {
            title: title.map(str::to_owned),
        }));
        let answered = stamped(wire, session, "subscribe_events", topics(patterns));
        assert!(!answered.is_error, "{answered:?}");
        answered.body
    }

    fn subscriptions(&self) -> Vec<SubscriptionView> {
        self.server.delivery().subscriptions
    }

    fn wait_links(&self, links: &[Option<&TermId>]) {
        let want: Vec<Option<TermId>> = links.iter().map(|link| link.cloned()).collect();
        self.server.wait_delivery(|view| {
            let found: Vec<Option<TermId>> = view
                .subscriptions
                .iter()
                .map(|sub| sub.terminal.clone())
                .collect();
            found == want
        });
    }

    fn wait_subscriptions(&self, count: usize) {
        self.server
            .wait_delivery(|view| view.subscriptions.len() == count);
    }

    fn wait_deliveries(&self, count: usize) -> Vec<FakeDelivery> {
        assert!(
            wait_until(ANSWER_WAIT, || self.inbox.deliveries().len() >= count),
            "the inbox saw {:?}",
            self.inbox.deliveries()
        );
        self.inbox.deliveries()
    }

    /// Emits `agent/<name>` from a caller that is no one's terminal or session.
    fn emit(&self, name: &str) {
        let mut wire = McpWire::open(&self.server, cwd_caller(&self.server), Era::Legacy);
        let topic = format!("agent/{name}");
        let answered = wire.tool("emit_event", json!({"topic": topic, "payload": {}}));
        assert!(!answered.is_error, "{answered:?}");
    }

    fn assert_nothing_typed(&self) {
        assert_eq!(self.server.control.prompts(), []);
    }

    /// No line names a session, its title or the other session.
    fn assert_no_line_names_a_session(&self) {
        for line in self.server.audit.lines() {
            for secret in [SESSION, OTHER_SESSION, TITLE, "SECRET"] {
                assert!(!line.contains(secret), "{line}");
            }
        }
    }
}

/// The `terminals` a client that starts watching is sent.
fn listing(server: &PanelServer) -> Terminals {
    let mut client = WireClient::open(&server.socket).0;
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    loop {
        if let DaemonMessage::Terminals(terminals) = client.recv() {
            if terminals.request == Some(RequestId(1)) {
                return terminals;
            }
        }
    }
}

fn assert_refused(answered: &ToolResult, code: &str, text: &str) {
    assert_eq!(answered.code(), code, "{answered:?}");
    assert_eq!(answered.body["error"]["message"], text);
}

/// The refusal of `subscribe_events` stores nothing, asks the inbox nothing and types nothing.
fn assert_untouched(rig: &Rig) {
    assert!(rig.subscriptions().is_empty());
    assert!(rig.inbox.checks().is_empty());
    assert!(rig.inbox.deliveries().is_empty());
    rig.assert_nothing_typed();
}

#[test]
fn standalone_is_refused() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.open(Some(STANDALONE), Some(&term));
    let refused = stamped(&mut wire, SESSION, "subscribe_events", topics(&["agent/*"]));
    assert_refused(&refused, "not_supported", STANDALONE_REFUSAL);
    assert_untouched(&rig);
    rig.assert_no_line_names_a_session();
}

#[test]
fn standalone_is_refused_without_a_claim() {
    let rig = rig();
    rig.showing(TITLE);
    let mut wire = rig.open(Some(STANDALONE), None);
    let refused = stamped(&mut wire, SESSION, "subscribe_events", topics(&["agent/*"]));
    assert_refused(&refused, "not_supported", STANDALONE_REFUSAL);
    assert_untouched(&rig);
}

#[test]
fn an_unconfirmed_server_is_refused() {
    let rig = rig();
    let term = rig.showing(TITLE);
    for program in [None, Some("opencode --elsewhere")] {
        for claim in [None, Some(&term)] {
            let mut wire = rig.open(program, claim);
            let refused = stamped(&mut wire, SESSION, "subscribe_events", topics(&["agent/*"]));
            assert_refused(&refused, "inbox_unavailable", UNCONFIRMED_SERVER);
        }
    }
    assert_untouched(&rig);
}

#[test]
fn an_inbox_that_does_not_confirm_is_refused() {
    let rig = rig();
    let mut wire = rig.service();
    for why in [NoInbox::Gone, NoInbox::Unavailable("connect")] {
        rig.inbox.answer_checks(Err(why));
        let refused = stamped(&mut wire, SESSION, "subscribe_events", topics(&["agent/*"]));
        assert_refused(
            &refused,
            "inbox_unavailable",
            "Combine couldn't confirm this session with OpenCode, so it can't deliver events to it. Try again.",
        );
    }
    rig.inbox.answer_checks(Err(NoInbox::Subagent));
    let refused = stamped(&mut wire, SESSION, "subscribe_events", topics(&["agent/*"]));
    assert_refused(
        &refused,
        "not_supported",
        "A subagent's session can't subscribe; the main agent can.",
    );
    assert!(rig.subscriptions().is_empty());
    rig.assert_nothing_typed();
}

#[test]
fn a_borrowed_terminal_is_never_typed() {
    let rig = rig();
    // A terminal that would take a typed prompt, to show none is meant for it.
    let claude = rig.terminal("claude-code", None);
    let opencode = rig.terminal("opencode", Some("OC | somebody else"));
    for claim in [&claude, &opencode] {
        let mut wire = rig.open(Some(SERVICE), Some(claim));
        let subscribed = rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
        assert_eq!(subscribed["terminal"], Value::Null);
        assert_eq!(subscribed["delivery"], "inbox");
        assert_eq!(subscribed["space"], rig.server.space.0);
        let before = rig.inbox.deliveries().len();
        rig.emit("ping");
        let deliveries = rig.wait_deliveries(before + 1);
        assert_eq!(deliveries[before].foreground, None);
        rig.assert_nothing_typed();
        let stopped = stamped(&mut wire, SESSION, "unsubscribe_events", json!({}));
        assert_eq!(stopped.body, json!({"ended": true}));
    }
    rig.assert_no_line_names_a_session();
}

#[test]
fn a_borrowed_terminals_subscription_stays() {
    let rig = rig();
    let claude = rig.terminal("claude-code", None);
    let mut owner = McpWire::open(
        &rig.server,
        terminal_caller(&rig.server, &claude),
        Era::Legacy,
    );
    assert!(
        !owner
            .tool("subscribe_events", topics(&["agent/*"]))
            .is_error
    );

    let mut wire = rig.open(Some(SERVICE), Some(&claude));
    let ended = stamped(&mut wire, SESSION, "unsubscribe_events", json!({}));
    assert_eq!(ended.body, json!({"ended": false}));
    assert_eq!(rig.subscriptions().len(), 1);

    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.wait_subscriptions(2);
    let ended = stamped(&mut wire, SESSION, "unsubscribe_events", json!({}));
    assert_eq!(ended.body, json!({"ended": true}));
    let left = rig.subscriptions();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].terminal, Some(claude));
}

#[test]
fn unstamped_opencode_is_refused() {
    let rig = rig();
    let term = rig.showing(TITLE);
    for program in [None, Some(STANDALONE), Some(SERVICE)] {
        let mut wire = rig.open(program, Some(&term));
        let refused = wire.tool("subscribe_events", topics(&["agent/*"]));
        assert_refused(&refused, "caller_not_terminal", &unknown_session_refusal());
    }
    let mut wire = rig.service();
    let refused = wire.tool("subscribe_events", topics(&["agent/*"]));
    assert_refused(&refused, "caller_not_terminal", &unknown_session_refusal());
    assert_untouched(&rig);

    // Another agent's terminal, borrowed: it is neither subscribed nor unsubscribed.
    let claude = rig.terminal("claude-code", None);
    let mut owner = McpWire::open(
        &rig.server,
        terminal_caller(&rig.server, &claude),
        Era::Legacy,
    );
    for program in [SERVICE, STANDALONE] {
        let mut wire = rig.open(Some(program), Some(&claude));
        let refused = wire.tool("subscribe_events", topics(&["agent/*"]));
        assert_refused(&refused, "caller_not_terminal", &unknown_session_refusal());
        assert_untouched(&rig);
    }
    assert!(
        !owner
            .tool("subscribe_events", topics(&["agent/*"]))
            .is_error
    );
    for program in [SERVICE, STANDALONE] {
        let mut wire = rig.open(Some(program), Some(&claude));
        let ended = wire.tool("unsubscribe_events", json!({}));
        assert_eq!(ended.body, json!({"ended": false}), "{program}");
    }
    assert_eq!(rig.subscriptions().len(), 1);
}

#[test]
fn an_ignored_claim_subscribes_in_the_callers_folder() {
    let rig = rig();
    let other = rig.server.dir.path().join("other");
    std::fs::create_dir_all(other.join(".git")).unwrap();
    let elsewhere = SpaceId(other.to_str().unwrap().to_owned());
    let claimed = rig.server.spawn_terminal_in(&other);
    rig.server.wait_terminal_in_space(&claimed, &elsewhere);

    let mut wire = rig.open(Some(SERVICE), Some(&claimed));
    let subscribed = rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    assert_eq!(subscribed["space"], rig.server.space.0);

    let from_there = McpCaller {
        terminal_id: None,
        cwd: Some(elsewhere.0.clone()),
        ..cwd_caller(&rig.server)
    };
    let mut there = McpWire::open(&rig.server, from_there, Era::Legacy);
    assert_eq!(there.space, elsewhere.0);
    let event = json!({"topic": "agent/elsewhere", "payload": {}});
    assert!(!there.tool("emit_event", event).is_error);
    rig.emit("here");
    let deliveries = rig.wait_deliveries(1);
    assert!(deliveries[0].text.contains("agent/here"));
    assert!(!deliveries[0].text.contains("agent/elsewhere"));
}

#[test]
fn stamped_call_subscribes() {
    let rig = rig();
    let mut wire = rig.service();
    let subscribed = rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    assert_eq!(subscribed["terminal"], Value::Null);
    assert_eq!(subscribed["delivery"], "inbox");
    assert_eq!(subscribed["note"], QUEUED_NOTE);
    assert_eq!(rig.inbox.checks().len(), 1);
    assert_eq!(rig.inbox.checks()[0].foreground, None);

    rig.emit("ping");
    let deliveries = rig.wait_deliveries(1);
    assert!(deliveries[0].text.contains("agent/ping"));
    rig.server.wait_delivery(|view| view.slots.is_empty());
    assert_eq!(rig.inbox.deliveries().len(), 1);
    rig.assert_nothing_typed();
    let lines = rig.server.audit.lines();
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("mcp subscribe_events ")
                && line.ends_with(r#"terminal=null topics=["agent/*"] agent=opencode"#)),
        "{lines:?}"
    );
    let delivered = rig
        .server
        .wait_audit(|line| line.starts_with("event delivery "));
    assert!(
        delivered.ends_with(
            "terminal=null events=1 dropped=0 route=inbox agent=opencode result=written"
        ),
        "{delivered}"
    );
    rig.assert_no_line_names_a_session();
}

#[test]
fn bad_stamps_count_as_absent() {
    let rig = rig();
    let mut wire = rig.service();
    let long = "a".repeat(129);
    for stamp in [
        json!(""),
        json!(long),
        json!("ses 1"),
        json!(7),
        json!(null),
    ] {
        let refused = call_with_meta(
            &mut wire,
            json!({"ai.opencode/sessionID": stamp}),
            "subscribe_events",
            topics(&["agent/*"]),
        );
        assert_refused(&refused, "caller_not_terminal", &unknown_session_refusal());
    }
    // A stamp written twice is none either.
    wire.send_raw(
        r#"{"jsonrpc":"2.0","id":"s-2","method":"tools/call","params":{"name":"subscribe_events","arguments":{"topics":["agent/*"]},"_meta":{"ai.opencode/sessionID":"a","ai.opencode/sessionID":"b"}}}"#,
    );
    let refused = tool_result(&wire.recv());
    assert_eq!(refused.code(), "caller_not_terminal", "{refused:?}");
    assert_untouched(&rig);
}

#[test]
fn a_session_argument_is_refused() {
    let rig = rig();
    let mut wire = rig.service();
    let refused = stamped(
        &mut wire,
        SESSION,
        "subscribe_events",
        json!({"topics": ["agent/*"], "session": OTHER_SESSION}),
    );
    assert_eq!(refused.code(), "invalid_arguments", "{refused:?}");
    assert_untouched(&rig);
}

#[test]
fn codex_is_named() {
    let rig = rig();
    let codex = rig.terminal("codex", None);
    for claim in [None, Some(&codex)] {
        let mut wire = rig.open(None, claim);
        let refused = call_with_meta(
            &mut wire,
            json!({"x-codex-turn-metadata": {"thread_id": "THREAD-377"}}),
            "subscribe_events",
            topics(&["agent/*"]),
        );
        assert_refused(&refused, "not_supported", &events_refusal(Some("codex")));
    }
    assert_untouched(&rig);
    let lines = rig.server.audit.lines();
    assert!(
        lines
            .iter()
            .any(|line| line.contains(" agent=codex error=not_supported")),
        "{lines:?}"
    );
    assert!(lines.iter().all(|line| !line.contains("THREAD-377")));
}

#[test]
fn unavailable_keeps_the_batch() {
    let rig = rig_spaced(RETRY_MS);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.inbox
        .answer_deliveries(InboxOutcome::NotDelivered(NoInbox::Unavailable("connect")));
    rig.emit("first");
    let tries = rig.wait_deliveries(3);
    assert!(tries.iter().all(|sent| sent.text.contains("agent/first")));
    assert_eq!(rig.subscriptions().len(), 1);
    rig.assert_nothing_typed();
    let refusals: Vec<String> = rig
        .server
        .audit
        .lines()
        .into_iter()
        .filter(|line| line.ends_with("reason=connect result=not_delivered"))
        .collect();
    assert_eq!(refusals.len(), 1, "{refusals:?}");

    rig.inbox.answer_deliveries(InboxOutcome::Written);
    rig.server
        .wait_audit(|line| line.ends_with("result=written"));
    rig.server
        .wait_delivery(|view| view.slots.is_empty() && view.subscriptions[0].pending == 0);
    rig.assert_nothing_typed();
}

#[test]
fn gone_session_ends() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    rig.inbox
        .answer_deliveries(InboxOutcome::NotDelivered(NoInbox::Gone));
    rig.emit("ping");
    rig.wait_deliveries(1);
    rig.wait_subscriptions(0);
    rig.server
        .wait_audit(|line| line.ends_with("route=inbox agent=opencode result=gone"));
    rig.assert_nothing_typed();
    rig.assert_no_line_names_a_session();
}

#[test]
fn links_the_one_titled_terminal() {
    // 41 characters, which a window cuts to 37 and marks.
    let long = "a title that is one past forty characters";
    for (title, shown) in [
        (TITLE, TITLE.to_owned()),
        (long, format!("{}…", &long[..37])),
        (long, format!("{}...", &long[..37])),
    ] {
        let rig = rig();
        rig.terminal("opencode", Some("OC | something else"));
        rig.terminal("claude-code", Some(&format!("OC | {shown}")));
        let term = rig.showing(&shown);
        let mut wire = rig.service();
        let subscribed = rig.subscribe(&mut wire, SESSION, Some(title), &["agent.*"]);
        assert_eq!(subscribed["terminal"], term.0, "{shown}");
        rig.wait_links(&[Some(&term)]);
        let listed = wire.tool("list_event_topics", json!({}));
        assert!(listed.body.to_string().contains(&term.0), "{listed:?}");
    }
}

#[test]
fn ambiguous_titles_never_link() {
    let rig = rig();
    let first = rig.showing(TITLE);
    let second = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent.*"]);
    rig.wait_links(&[None]);
    let listed = wire.tool("list_event_topics", json!({}));
    assert!(
        listed.body.to_string().contains("opencode (no terminal)"),
        "{listed:?}"
    );

    rig.server.control.lose(&second);
    rig.wait_links(&[Some(&first)]);
    rig.subscribe(&mut wire, OTHER_SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[None, None]);
}

#[test]
fn a_send_refreshes_the_title() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.wait_links(&[None]);
    rig.inbox.answer_deliveries(InboxOutcome::Queued {
        title: Some(TITLE.to_owned()),
    });
    rig.emit("ping");
    rig.wait_deliveries(1);
    rig.wait_links(&[Some(&term)]);
}

#[test]
fn a_retitle_unlinks() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    rig.server
        .control
        .set_title(&term, Some("OC | another session".to_owned()));
    rig.wait_links(&[None]);
    rig.emit("ping");
    rig.wait_deliveries(1);
    rig.assert_nothing_typed();
}

#[test]
fn a_closed_tui_ends_it() {
    for way in ["exit", "lost", "left"] {
        let rig = rig();
        rig.terminal("claude-code", None);
        let term = rig.showing(TITLE);
        let mut wire = rig.service();
        rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
        rig.wait_links(&[Some(&term)]);
        match way {
            "exit" => rig.server.control.exit(&term, Some(0)),
            "lost" => rig.server.control.lose(&term),
            _ => rig.server.control.set_agent(&term, None),
        }
        rig.wait_subscriptions(0);
        rig.assert_nothing_typed();
    }
}

/// A session subscribed and linked to a window that runs `opencode --standalone`.
fn linked_to_a_window(rig: &Rig) -> (TermId, McpWire) {
    let term = rig.showing(TITLE);
    rig.server
        .control
        .set_foreground(&term, Ok(Some(process(&["opencode", "--standalone"]))));
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    (term, wire)
}

#[test]
fn a_standalone_window_holds_the_batch() {
    let rig = rig_spaced(RETRY_MS);
    let (term, _wire) = linked_to_a_window(&rig);
    rig.emit("first");
    // The subscribe check, then one with each held try.
    assert!(wait_until(ANSWER_WAIT, || rig.inbox.checks().len() >= 3));
    assert_eq!(rig.inbox.deliveries(), []);
    assert_eq!(rig.subscriptions().len(), 1);
    rig.server
        .wait_audit(|line| line.ends_with("reason=standalone_window result=not_delivered"));
    rig.assert_nothing_typed();

    // The link changes while the next read is out: that try still posts nothing.
    // First a try is stopped in its check, so that no read from before the hold is waiting.
    let (checks_hold, checked) = rig.inbox.hold_checks_counted();
    assert!(wait_until(ANSWER_WAIT, || rig.inbox.checks().len() > checked));
    let hold = rig.server.control.hold_foreground();
    // A try started since the hold is one whose read is out.
    let started = rig.server.delivery().sends_started;
    drop(checks_hold);
    rig.server
        .wait_delivery(|view| view.sends_started > started && view.slots.len() == 1);
    let checked = rig.inbox.checks().len();
    rig.server
        .control
        .set_title(&term, Some("OC | another session".to_owned()));
    rig.wait_links(&[None]);
    assert_eq!(rig.inbox.deliveries(), []);
    drop(hold);
    let deliveries = rig.wait_deliveries(1);
    // The held try looked the session up, as one that posts nothing does, before any post.
    assert_eq!(rig.inbox.checks().len(), checked + 1);
    assert!(deliveries[0].text.contains("agent/first"));
    rig.assert_nothing_typed();
}

#[test]
fn a_renamed_session_is_released() {
    let rig = rig_spaced(RETRY_MS);
    let (_, _wire) = linked_to_a_window(&rig);
    rig.emit("first");
    assert!(wait_until(ANSWER_WAIT, || rig.inbox.checks().len() >= 2));
    assert_eq!(rig.inbox.deliveries(), []);

    rig.inbox.answer_checks(Ok(titled("renamed since")));
    let deliveries = rig.wait_deliveries(1);
    assert!(deliveries[0].text.contains("agent/first"));
    rig.wait_links(&[None]);
    rig.assert_nothing_typed();
}

#[test]
fn an_unread_linked_terminal_keeps_the_batch() {
    let rig = rig_spaced(RETRY_MS);
    let term = rig.showing(TITLE);
    rig.server
        .control
        .set_foreground(&term, Err(BackendError::Failed("unreadable".to_owned())));
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    rig.emit("first");
    rig.server
        .wait_audit(|line| line.ends_with("reason=terminal_unread result=not_delivered"));
    // The inbox was asked nothing but the subscribe's own check.
    assert_eq!(rig.inbox.checks().len(), 1);
    assert_eq!(rig.inbox.deliveries(), []);
    assert_eq!(rig.subscriptions().len(), 1);

    rig.server
        .control
        .set_foreground(&term, Ok(Some(process(&["opencode"]))));
    let deliveries = rig.wait_deliveries(1);
    assert!(deliveries[0].text.contains("agent/first"));
    rig.assert_nothing_typed();
}

#[test]
fn a_standalone_call_ends_its_old_subscription() {
    let rig = rig();
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.subscribe(&mut wire, OTHER_SESSION, None, &["agent/*"]);
    rig.wait_subscriptions(2);

    let mut window = rig.open(Some(STANDALONE), None);
    assert!(!stamped(&mut window, SESSION, "list_panels", json!({})).is_error);
    assert_eq!(rig.subscriptions().len(), 1);

    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.wait_subscriptions(2);
    let refused = stamped(
        &mut window,
        SESSION,
        "subscribe_events",
        topics(&["agent/*"]),
    );
    assert_refused(&refused, "not_supported", STANDALONE_REFUSAL);
    assert_eq!(rig.subscriptions().len(), 1);
    // The other session's is the one left.
    let ended = stamped(&mut wire, OTHER_SESSION, "unsubscribe_events", json!({}));
    assert_eq!(ended.body, json!({"ended": true}));
}

#[test]
fn linked_blocked_holds() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    rig.set_agent(&term, "opencode", AgentState::Blocked);
    rig.server.wait_events(&rig.server.space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains("blocked"))
    });
    rig.emit("ping");
    assert_eq!(rig.subscriptions()[0].pending, 1);
    assert_eq!(rig.inbox.deliveries(), []);
    rig.set_agent(&term, "opencode", AgentState::Idle);
    rig.wait_deliveries(1);
}

#[test]
fn describe_ignores_a_sessions_slot() {
    let rig = rig();
    let term = rig.showing(TITLE);
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    let hold = rig.inbox.hold_deliveries();
    rig.emit("ping");
    rig.wait_deliveries(1);

    let mut client = WireClient::open(&rig.server.socket).0;
    client.send_prompt(RequestId(1), term.clone(), "describe this");
    let prompts = rig.server.wait_prompts(1);
    assert_eq!(prompts[0].text, "describe this");
    assert_eq!(rig.inbox.deliveries()[0].end, FakePromptEnd::Waiting);
    drop(hold);
}

#[test]
fn agents_share_a_channel() {
    let rig = rig();
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, None, &["agent/first"]);
    rig.subscribe(&mut wire, OTHER_SESSION, None, &["agent/second"]);
    rig.wait_subscriptions(2);
    let ended = stamped(&mut wire, SESSION, "unsubscribe_events", json!({}));
    assert_eq!(ended.body, json!({"ended": true}));
    let left = rig.subscriptions();
    assert_eq!(left.len(), 1);
    assert_eq!(left[0].topics, ["agent/second"]);
    let again = stamped(&mut wire, SESSION, "unsubscribe_events", json!({}));
    assert_eq!(again.body, json!({"ended": false}));
}

#[test]
fn same_session_replaces() {
    let rig = rig();
    let mut first = rig.service();
    rig.subscribe(&mut first, SESSION, Some(TITLE), &["agent/first"]);
    let conn = rig.subscriptions()[0].conn;
    let row = |rig: &Rig| {
        let terminals = listing(&rig.server);
        let rows: Vec<_> = terminals
            .spaces
            .iter()
            .flat_map(|space| space.sessions.clone())
            .collect();
        assert_eq!(rows.len(), 1, "{rows:?}");
        rows[0].clone()
    };
    rig.showing("elsewhere");
    let before = row(&rig);
    let mut second = rig.service();
    rig.subscribe(&mut second, SESSION, Some(TITLE), &["agent/second"]);
    let now = rig.subscriptions();
    assert_eq!(now.len(), 1);
    assert_eq!(now[0].topics, ["agent/second"]);
    assert_ne!(now[0].conn, conn);
    assert_eq!(row(&rig), before);
    assert_ne!(before.id, SESSION);

    // The first channel's end leaves the second's subscription.
    drop(first);
    rig.emit("second");
    rig.wait_deliveries(1);
    assert_eq!(rig.subscriptions().len(), 1);
}

#[test]
fn an_unlisted_space_ends_it() {
    let rig = rig();
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    rig.server.control.lose(&rig.home);
    rig.wait_subscriptions(0);
}

/// Two subscribers that wake each other, counted until the pair cool-down.
const ROUNDS: usize = 6;

struct Pair {
    rig: Rig,
    /// The next state a terminal is set to, so each change is news.
    states: std::collections::BTreeMap<String, bool>,
}

impl Pair {
    fn new() -> Pair {
        Pair {
            rig: rig(),
            states: Default::default(),
        }
    }

    /// Changes `term`'s status, which the daemon reports as one `agent.status`.
    fn change(&mut self, term: &TermId, app: &str) {
        let working = self.states.entry(term.0.clone()).or_insert(true);
        *working = !*working;
        let state = if *working {
            AgentState::Working
        } else {
            AgentState::Idle
        };
        self.rig.set_agent(term, app, state);
    }

    /// Waits for the `count`th prompt typed into a terminal, and for its send to end.
    fn typed(&self, count: usize) -> String {
        let prompts = self.rig.server.wait_prompts(count);
        self.rig.server.wait_delivery(|view| view.slots.is_empty());
        prompts[count - 1].text.clone()
    }

    /// Waits for the `count`th delivery to an inbox, and for its send to end.
    fn queued(&self, count: usize) -> String {
        let deliveries = self.rig.wait_deliveries(count);
        self.rig.server.wait_delivery(|view| view.slots.is_empty());
        deliveries[count - 1].text.clone()
    }

    fn pauses(&self) -> Vec<String> {
        self.rig
            .server
            .audit
            .lines()
            .into_iter()
            .filter(|line| line.starts_with("event delivery paused "))
            .collect()
    }

    /// A terminal's subscription, typed, in a Claude Code terminal.
    fn claude(&self, patterns: &[&str]) -> (TermId, McpWire) {
        let term = self.rig.terminal("claude-code", None);
        let mut wire = McpWire::open(
            &self.rig.server,
            terminal_caller(&self.rig.server, &term),
            Era::Legacy,
        );
        assert!(!wire.tool("subscribe_events", topics(patterns)).is_error);
        (term, wire)
    }

    /// Both directions are paused, and the events between the two are dropped.
    fn assert_paused(&self) {
        assert!(
            wait_until(ANSWER_WAIT, || self.pauses().len() == 2),
            "{:?}",
            self.pauses()
        );
    }
}

/// A terminal key and an unlinked session, woken by each other's `agent.status`, the last
/// `ROUNDS - linked_after` rounds with the session linked to its terminal.
fn terminal_and_session_by_status(linked_after: usize) {
    let mut pair = Pair::new();
    let theirs = pair.rig.terminal("opencode", Some("OC | not yet"));
    let (claude, _claude_wire) = pair.claude(&["agent.*"]);
    let mut wire = pair.rig.service();
    pair.rig
        .subscribe(&mut wire, SESSION, Some(TITLE), &["agent.*"]);
    for round in 1..=ROUNDS {
        if round == linked_after + 1 {
            pair.rig
                .server
                .control
                .set_title(&theirs, Some(format!("OC | {TITLE}")));
            pair.rig.wait_links(&[Some(&claude), Some(&theirs)]);
        }
        pair.change(&theirs, "opencode");
        assert!(pair.typed(round).contains(&theirs.0));
        pair.change(&claude, "claude-code");
        assert!(pair.queued(round).contains(&claude.0));
    }
    pair.assert_paused();
    pair.change(&theirs, "opencode");
    pair.rig.emit("unheard");
    assert_eq!(pair.rig.server.control.prompts().len(), ROUNDS);
}

#[test]
fn cool_down_unlinked_by_status() {
    terminal_and_session_by_status(ROUNDS);
}

#[test]
fn linking_keeps_the_count() {
    terminal_and_session_by_status(3);
}

#[test]
fn cool_down_unlinked_mixed() {
    let mut pair = Pair::new();
    let theirs = pair.rig.terminal("opencode", Some("OC | not matched"));
    let (_claude, mut claude_wire) = pair.claude(&["agent.*"]);
    let mut wire = pair.rig.service();
    pair.rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    for round in 1..=ROUNDS {
        pair.change(&theirs, "opencode");
        pair.typed(round);
        let emitted = claude_wire.tool("emit_event", json!({"topic": "agent/ping", "payload": {}}));
        assert!(!emitted.is_error, "{emitted:?}");
        pair.queued(round);
    }
    pair.assert_paused();
}

#[test]
fn cool_down_linked() {
    let mut pair = Pair::new();
    let theirs = pair.rig.showing(TITLE);
    let (claude, _claude_wire) = pair.claude(&["agent.*", "agent/*"]);
    let mut wire = pair.rig.service();
    pair.rig
        .subscribe(&mut wire, SESSION, Some(TITLE), &["agent.*"]);
    pair.rig.wait_links(&[Some(&claude), Some(&theirs)]);
    for round in 1..=ROUNDS {
        pair.change(&theirs, "opencode");
        pair.typed(round);
        pair.change(&claude, "claude-code");
        pair.queued(round);
    }
    pair.assert_paused();
    let named = format!("partner={:?}", theirs.0);
    let pauses = pair.pauses();
    assert!(
        pauses.iter().any(|line| line.contains(&named)),
        "{pauses:?}"
    );
    pair.rig.emit("other");
    let note = format!("between you and agent \"{}\" is paused", theirs.0);
    let prompt = pair.typed(ROUNDS + 1);
    assert!(prompt.contains(&note), "{prompt}");
}

#[test]
fn cool_down_two_sessions() {
    let pair = Pair::new();
    pair.rig.terminal("claude-code", None);
    let mut first = pair.rig.service();
    let mut second = pair.rig.service();
    pair.rig.subscribe(&mut first, SESSION, None, &["agent/*"]);
    pair.rig
        .subscribe(&mut second, OTHER_SESSION, None, &["agent/*"]);
    let ping = json!({"topic": "agent/ping", "payload": {}});
    for round in 0..ROUNDS {
        for (wire, session, count) in [
            (&mut first, SESSION, 2 * round + 1),
            (&mut second, OTHER_SESSION, 2 * round + 2),
        ] {
            assert!(!stamped(wire, session, "emit_event", ping.clone()).is_error);
            pair.queued(count);
        }
    }
    pair.assert_paused();
    assert!(pair.pauses()[0].contains("terminal=null partner=null"));
    pair.rig.emit("other");
    let both = pair.rig.wait_deliveries(2 * ROUNDS + 2);
    for delivery in &both[2 * ROUNDS..] {
        assert!(
            delivery
                .text
                .contains("between you and an OpenCode agent is paused"),
            "{}",
            delivery.text
        );
    }
    pair.rig.assert_no_line_names_a_session();
}

#[test]
fn cool_down_linked_and_unlinked() {
    let mut pair = Pair::new();
    let linked = pair.rig.showing(TITLE);
    let unmatched = pair.rig.terminal("opencode", Some("OC | not matched"));
    let mut first = pair.rig.service();
    let mut second = pair.rig.service();
    pair.rig
        .subscribe(&mut first, SESSION, Some(TITLE), &["agent.*"]);
    pair.rig
        .subscribe(&mut second, OTHER_SESSION, None, &["agent.*"]);
    pair.rig.wait_links(&[None, Some(&linked)]);
    for round in 0..ROUNDS {
        pair.change(&linked, "opencode");
        assert!(pair.queued(2 * round + 1).contains(&linked.0));
        pair.change(&unmatched, "opencode");
        assert!(pair.queued(2 * round + 2).contains(&unmatched.0));
    }
    pair.assert_paused();
}

#[test]
fn unlinked_never_hears_itself() {
    let mut pair = Pair::new();
    let theirs = pair.rig.terminal("opencode", Some("OC | not matched"));
    let mut wire = pair.rig.service();
    pair.rig
        .subscribe(&mut wire, SESSION, None, &["agent.*", "agent/*"]);
    pair.change(&theirs, "opencode");
    pair.rig
        .server
        .wait_events(&pair.rig.server.space, |events| {
            events
                .iter()
                .any(|event| event.topic == "agent.status" && event.payload.contains("idle"))
        });
    assert_eq!(pair.rig.subscriptions()[0].pending, 0);
    assert_eq!(pair.rig.inbox.deliveries(), []);
    pair.rig.emit("ping");
    let text = pair.queued(1);
    assert!(!text.contains("agent.status"), "{text}");
    assert!(text.contains("1 event was dropped"), "{text}");
}

#[test]
fn unlinked_hears_a_linked_terminal() {
    let mut pair = Pair::new();
    let linked = pair.rig.showing(TITLE);
    let mut first = pair.rig.service();
    let mut second = pair.rig.service();
    pair.rig
        .subscribe(&mut first, SESSION, Some(TITLE), &["agent.*"]);
    pair.rig
        .subscribe(&mut second, OTHER_SESSION, None, &["agent.*"]);
    pair.rig.wait_links(&[None, Some(&linked)]);
    pair.change(&linked, "opencode");
    assert!(pair.queued(1).contains(&linked.0));
    assert_eq!(pair.rig.inbox.deliveries().len(), 1);
    assert!(format!("{:?}", pair.rig.inbox.deliveries()[0].session).contains("OpenCode"));
}

#[test]
fn own_emit_is_excluded() {
    let pair = Pair::new();
    pair.rig.terminal("claude-code", None);
    let mut wire = pair.rig.service();
    pair.rig.subscribe(&mut wire, SESSION, None, &["agent/*"]);
    let own = json!({"topic": "agent/own", "payload": {}});
    assert!(!stamped(&mut wire, SESSION, "emit_event", own).is_error);
    assert_eq!(pair.rig.subscriptions()[0].pending, 0);
    assert_eq!(pair.rig.inbox.deliveries(), []);
    let other = json!({"topic": "agent/theirs", "payload": {}});
    assert!(!stamped(&mut wire, OTHER_SESSION, "emit_event", other).is_error);
    let text = pair.queued(1);
    assert!(text.contains("agent/theirs") && !text.contains("agent/own"));
}

/// A second space: a folder of its own with an OpenCode terminal showing `title`.
fn elsewhere(rig: &Rig, title: &str) -> (SpaceId, TermId) {
    let folder = rig.server.dir.path().join("elsewhere");
    std::fs::create_dir_all(folder.join(".git")).unwrap();
    let space = SpaceId(folder.to_str().unwrap().to_owned());
    let term = rig.server.spawn_terminal_in(&folder);
    rig.server.wait_terminal_in_space(&term, &space);
    rig.server
        .control
        .set_title(&term, Some(format!("OC | {title}")));
    rig.set_agent(&term, "opencode", AgentState::Working);
    rig.server.wait_events(&space, |events| {
        events
            .iter()
            .any(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
    });
    (space, term)
}

#[test]
fn a_title_in_both_spaces_matches_the_sessions_own() {
    let rig = rig();
    let own = rig.showing(TITLE);
    elsewhere(&rig, TITLE);
    let mut wire = rig.service();
    let subscribed = rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    assert_eq!(subscribed["terminal"], own.0);
    rig.wait_links(&[Some(&own)]);
}

#[test]
fn another_spaces_terminal_is_never_matched_or_stops_the_session() {
    let rig = rig();
    let (space, other) = elsewhere(&rig, TITLE);
    let mut wire = rig.service();
    let subscribed = rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    assert_eq!(subscribed["terminal"], Value::Null);
    rig.wait_links(&[None]);
    assert_eq!(
        listing(&rig.server)
            .spaces
            .iter()
            .flat_map(|s| &s.sessions)
            .count(),
        1
    );

    let mut client = WireClient::open(&rig.server.socket).0;
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(1),
        space: space.0.clone(),
    }));
    client.end_subscription(RequestId(2), &space.0, other.clone());
    loop {
        if let DaemonMessage::SubscriptionEnded(reply) = client.recv() {
            assert!(!reply.ended, "{reply:?}");
            break;
        }
    }
    rig.server.control.lose(&other);
    rig.server.wait_events(&space, |events| {
        events.iter().any(|event| event.topic == "terminal.lost")
    });
    // An event emitted after the loss reaches the session, so the loss didn't end it.
    rig.emit("after");
    assert!(rig.wait_deliveries(1)[0].text.contains("agent/after"));
    assert_eq!(rig.subscriptions().len(), 1);
}

#[test]
fn a_terminal_moved_to_another_space_gives_the_row_back() {
    let rig = rig();
    let term = rig.showing(TITLE);
    rig.server.control.set_group(
        &term,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("agent".to_owned()),
        }),
    );
    let mut wire = rig.service();
    rig.subscribe(&mut wire, SESSION, Some(TITLE), &["agent/*"]);
    rig.wait_links(&[Some(&term)]);
    let (space, _) = elsewhere(&rig, "something else");
    rig.server.control.set_foreground_cwd(&term, Some(&space.0));
    rig.server.wait_terminal_in_space(&term, &space);
    rig.wait_links(&[None]);
    let rows: Vec<_> = listing(&rig.server)
        .spaces
        .into_iter()
        .filter(|listed| !listed.sessions.is_empty())
        .collect();
    assert_eq!(rows.len(), 1, "{rows:?}");
    assert_eq!(rows[0].id, rig.server.space.0);
}

/// A session matched to no terminal skips the news that an OpenCode terminal no session is
/// matched to has closed, as it may be its own window.
#[test]
fn unlinked_never_hears_its_window_close() {
    for way in ["terminal.finished", "terminal.lost"] {
        let pair = Pair::new();
        let theirs = pair.rig.terminal("opencode", Some("OC | not matched"));
        let mut wire = pair.rig.service();
        let patterns = ["agent.*", "terminal.*", "agent/*"];
        pair.rig.subscribe(&mut wire, SESSION, None, &patterns);
        match way {
            "terminal.finished" => pair.rig.server.control.exit(&theirs, Some(0)),
            _ => pair.rig.server.control.lose(&theirs),
        }
        pair.rig
            .server
            .wait_events(&pair.rig.server.space, |events| {
                events.iter().any(|event| event.topic == way)
            });
        assert_eq!(pair.rig.subscriptions()[0].pending, 0, "{way}");
        assert_eq!(pair.rig.inbox.deliveries(), [], "{way}");
        pair.rig.emit("ping");
        let text = pair.queued(1);
        assert!(
            !text.contains(way) && !text.contains("agent.status"),
            "{text}"
        );
    }
}

/// So does a session in the space its window moved to before it closed, though the window's
/// status was cleared before the move, so that space never saw one.
#[test]
fn unlinked_never_hears_a_window_moved_into_its_space_close() {
    let pair = Pair::new();
    let server = &pair.rig.server;
    let (space, theirs) = elsewhere(&pair.rig, "not matched");
    // A terminal alone in its group moves with its program's folder.
    server.control.set_group(
        &theirs,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("agent".to_owned()),
        }),
    );
    server.control.set_agent(&theirs, None);
    server.wait_events(&space, |events| {
        events.iter().any(|event| {
            event.topic == "agent.status" && event.payload.contains(r#""status":null"#)
        })
    });
    server
        .control
        .set_foreground_cwd(&theirs, Some(&server.space.0));
    server.wait_terminal_in_space(&theirs, &server.space);
    let mut wire = pair.rig.service();
    let patterns = ["terminal.*", "agent/*"];
    pair.rig.subscribe(&mut wire, SESSION, None, &patterns);
    server.control.lose(&theirs);
    server.wait_events(&server.space, |events| {
        events.iter().any(|event| event.topic == "terminal.lost")
    });
    pair.rig.emit("ping");
    let text = pair.queued(1);
    assert!(text.contains("agent/ping"), "{text}");
    assert!(!text.contains("terminal.lost"), "{text}");
}

#[test]
fn a_standalone_window_ends_a_session_that_is_over() {
    for why in [NoInbox::Gone, NoInbox::Subagent] {
        let rig = rig_spaced(RETRY_MS);
        let (_, _wire) = linked_to_a_window(&rig);
        rig.inbox.answer_checks(Err(why));
        rig.emit("first");
        rig.wait_subscriptions(0);
        assert_eq!(rig.inbox.deliveries(), []);
        rig.assert_nothing_typed();
    }
}

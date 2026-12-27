#![cfg(feature = "test-support")]
//! `respond` and creator binding on the running server: agents on their own MCP channels
//! (fake backend, in-memory panel store), and a client that sends their requests and reads the
//! threads it is pushed. Waits are polls with a deadline.

#[macro_use]
mod mcp_era;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;

use combine_protocol::{
    Anchor, ClientMessage, DaemonMessage, DiffAnchor, DiffSide, ErrorCode, McpCaller, PanelThread,
    PanelThreadAction, RequestId, SavePanelDraft, SendPanelRequest, TermId, ThreadAction,
    ThreadDelivery, ThreadHold, ThreadMessage, ThreadPhase, ThreadReplyKind,
};
use combined::core::{DeliveryLimits, ResolvedCaller, LAYOUT_FILE};
use combined::model::{AgentState, AgentStatus, TermGroup};
use combined::testing::{FakeConfig, FakeSendAnswer, MemoryFileStore, WireClient, ANSWER_WAIT};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire, ToolResult};
use panel_support::{markdown, named, watch_panels, PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// The agent `app` the tests type into, accepted through `extra_verified_apps`.
const APP: &str = "combinetest";
const PANEL: &str = "checks";

/// A key of its own for each new comment or request.
fn new_key() -> String {
    static KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{:032x}",
        KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

struct Rig {
    server: PanelServer,
    store: Arc<MemoryFileStore>,
    /// The first terminal of the project, idle. It makes the project a space.
    term: TermId,
}

fn rig() -> Rig {
    rig_with(600_000)
}

fn rig_with(send_timeout_ms: u64) -> Rig {
    let store = Arc::new(MemoryFileStore::new());
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    backend.capabilities.submit_guard = true;
    let mut options = wire_options();
    options.delivery = DeliveryLimits {
        spacing_ms: 0,
        send_timeout_ms,
        ..DeliveryLimits::default()
    };
    options.extra_verified_apps = vec![APP.to_owned()];
    let mut server = PanelServer::start_with_backend(
        PanelServerConfig {
            options,
            served: Some(store.clone()),
            ..PanelServerConfig::default()
        },
        backend,
    );
    server.store = Arc::clone(&store);
    let mut rig = Rig {
        server,
        store,
        term: TermId(String::new()),
    };
    rig.term = rig.agent(APP);
    rig
}

impl Rig {
    /// An idle agent running `app` in a terminal of the project folder.
    fn agent(&self, app: &str) -> TermId {
        let term = self.server.spawn_terminal();
        self.server.control.set_group(
            &term,
            Some(TermGroup {
                key: "sp1".to_owned(),
                space_name: Some("app".to_owned()),
                tab_name: Some("shell".to_owned()),
            }),
        );
        self.server
            .wait_terminal_in_space(&term, &self.server.space);
        self.report(&term, app, AgentState::Idle);
        term
    }

    /// Reports a status and waits until the daemon has taken it.
    fn report(&self, term: &TermId, app: &str, state: AgentState) {
        let status = AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(state)
        };
        self.server.control.set_agent(term, Some(status));
        let state = format!("\"{}\"", format!("{state:?}").to_lowercase());
        self.server.wait_events(&self.server.space, |events| {
            events.iter().any(|event| {
                event.topic == "agent.status"
                    && event.payload.contains(&term.0)
                    && event.payload.contains(app)
                    && event.payload.contains(&state)
            })
        });
    }

    fn open(&self, caller: McpCaller) -> McpWire {
        McpWire::open(&self.server, caller, Era::Legacy)
    }

    /// The channel of the agent in `term`.
    fn channel(&self, term: &TermId) -> McpWire {
        self.open(terminal_caller(&self.server, term))
    }

    /// The channel of an agent whose OpenCode server is `program`.
    fn opencode(&self, term: &TermId, program: &str) -> McpWire {
        let mut caller = terminal_caller(&self.server, term);
        caller.agent_program = Some(program.to_owned());
        self.open(caller)
    }

    fn window(&self) -> Window {
        let (mut client, _) = WireClient::open(&self.server.socket);
        watch_panels(&mut client, &self.server.space, 1);
        Window {
            client,
            space: self.server.space.0.clone(),
            threads: BTreeMap::new(),
            requests: 1,
        }
    }

    /// A panel the user made, so that no agent is bound to it.
    fn user_panel(&self, id: &str) {
        assert!(wait_until(ANSWER_WAIT, || self
            .server
            .panels
            .create(&self.server.space, named(id, markdown("one")))
            .is_ok()));
    }

    /// The terminal the thread of `panel` is bound to, as a request that names none finds it.
    fn bound(&self, panel: &str) -> Option<TermId> {
        let mut window = self.window();
        window.ask(panel, "who?", None);
        let thread = window.wait(panel, |thread| {
            thread.agent.is_some() || thread.hold == Some(ThreadHold::NoAgent)
        });
        thread.agent.map(|agent| agent.terminal)
    }

    /// The panel `checks` with `count` requests typed into the first terminal, and their numbers.
    fn sent(&self, count: usize) -> (Window, Vec<u64>) {
        self.user_panel(PANEL);
        let mut window = self.window();
        let mut ids = Vec::new();
        for at in 0..count {
            ids.push(window.ask(PANEL, &format!("question {at}"), Some(&self.term)));
            window.wait(PANEL, |thread| {
                delivery(thread, at) == Some(ThreadDelivery::Sent)
            });
        }
        (window, ids)
    }

    /// The thread as a client that starts watching now is told it.
    fn thread(&self, panel: &str) -> PanelThread {
        self.window().wait(panel, |_| true)
    }
}

/// A client watching the project, and the threads it was pushed.
struct Window {
    client: WireClient,
    space: String,
    threads: BTreeMap<String, Option<PanelThread>>,
    requests: u64,
}

impl Window {
    fn take(&mut self, message: DaemonMessage) {
        if let DaemonMessage::PanelThread(push) = message {
            assert_eq!(push.space, self.space);
            self.threads.insert(push.panel, push.thread);
        }
    }

    /// Reads pushes until the panel's thread satisfies `until`.
    fn wait(&mut self, panel: &str, until: impl Fn(&PanelThread) -> bool) -> PanelThread {
        loop {
            if let Some(Some(thread)) = self.threads.get(panel) {
                if until(thread) {
                    return thread.clone();
                }
            }
            let Some(message) = self.client.recv_within(ANSWER_WAIT) else {
                panic!("{panel} never got there: {:?}", self.threads.get(panel));
            };
            self.take(message);
        }
    }

    fn removed(&mut self, panel: &str) {
        while self.threads.get(panel) != Some(&None) {
            let message = self.client.recv();
            self.take(message);
        }
    }

    fn reply(&mut self, request: u64) -> Result<Option<u64>, (ErrorCode, String)> {
        loop {
            match self.client.recv() {
                DaemonMessage::PanelThreadDone(done) if done.request == RequestId(request) => {
                    return Ok(done.id)
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                    return Err((error.code, error.message))
                }
                other => self.take(other),
            }
        }
    }

    /// A new request that is accepted, and its number.
    fn ask(&mut self, panel: &str, text: &str, terminal: Option<&TermId>) -> u64 {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::SendPanelRequest(SendPanelRequest {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                text: text.to_owned(),
                terminal: terminal.cloned(),
                reply_to: None,
                key: Some(new_key()),
                worktree: None,
            }));
        self.reply(request).unwrap().unwrap()
    }

    fn send_again(&mut self, panel: &str, id: u64, terminal: &TermId) {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::PanelThreadAction(PanelThreadAction {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                action: ThreadAction::Send {
                    requests: vec![id],
                    terminal: terminal.clone(),
                },
            }));
        self.reply(request).unwrap();
    }

    /// A new draft that is accepted, and its number.
    fn draft(&mut self, panel: &str, text: &str) -> u64 {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::SavePanelDraft(SavePanelDraft {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                id: None,
                anchor: Some(Box::new(Anchor::Diff(DiffAnchor {
                    path: "a.rs".to_owned(),
                    side: DiffSide::New,
                    section: 0,
                    start: 1,
                    end: 1,
                    blob: None,
                    lines: Vec::new(),
                    subject: None,
                    lost: false,
                    about: None,
                }))),
                text: text.to_owned(),
                key: Some(new_key()),
            }));
        self.reply(request).unwrap().unwrap()
    }

    fn close(&mut self, panel: &str, id: u64) {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::PanelThreadAction(PanelThreadAction {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                action: ThreadAction::Close { id },
            }));
        self.reply(request).unwrap();
    }
}

fn delivery(thread: &PanelThread, at: usize) -> Option<ThreadDelivery> {
    match thread.requests.get(at)?.messages.first()? {
        ThreadMessage::User { delivery, .. } => Some(*delivery),
        ThreadMessage::Agent { .. } => None,
    }
}

/// The agent's messages of a request, as kind, text and the answering terminal.
fn answers(thread: &PanelThread, at: usize) -> Vec<(ThreadReplyKind, String, Option<TermId>)> {
    thread.requests[at]
        .messages
        .iter()
        .filter_map(|message| match message {
            ThreadMessage::Agent { kind, text, by, .. } => Some((
                *kind,
                text.clone(),
                by.as_ref().map(|agent| agent.terminal.clone()),
            )),
            ThreadMessage::User { .. } => None,
        })
        .collect()
}

fn respond(wire: &mut McpWire, panel: &str, requests: &[u64], phase: &str, text: &str) -> Value {
    let mut arguments = json!({"panel": panel, "requests": requests, "phase": phase});
    if !text.is_empty() {
        arguments["text"] = json!(text);
    }
    let answered = wire.tool("respond", arguments);
    assert!(!answered.is_error, "{}", answered.body);
    answered.body
}

fn refused(wire: &mut McpWire, panel: &str, requests: &[u64], phase: &str) -> ToolResult {
    let answered = wire.tool(
        "respond",
        json!({"panel": panel, "requests": requests, "phase": phase, "text": "t"}),
    );
    assert!(answered.is_error, "{}", answered.body);
    answered
}

fn create(wire: &mut McpWire, arguments: Value) -> ToolResult {
    wire.tool("create_panel", arguments)
}

fn note(id: &str) -> Value {
    json!({"id": id, "renderer": "markdown", "content": "one"})
}

fn made(wire: &mut McpWire, id: &str) {
    let created = create(wire, note(id));
    assert!(!created.is_error, "{}", created.body);
}

#[test]
fn a_creator_is_bound() {
    let rig = rig();
    let claude = rig.agent("claude-code");
    let antigravity = rig.agent("antigravity");
    let codex = rig.agent("codex");
    let standalone = rig.agent("opencode");
    let channels = [
        ("claude", rig.channel(&claude), &claude),
        ("codex", rig.channel(&codex), &codex),
        ("antigravity", rig.channel(&antigravity), &antigravity),
        (
            "standalone",
            rig.opencode(&standalone, ResolvedCaller::STANDALONE),
            &standalone,
        ),
    ];
    for (panel, mut wire, terminal) in channels {
        made(&mut wire, panel);
        assert_eq!(rig.bound(panel).as_ref(), Some(terminal), "{panel}");
    }
}

#[test]
fn an_unproven_creator_isnt_bound() {
    let rig = rig();
    let shared = rig.agent("opencode");
    let unknown = rig.agent("another");
    let channels = [
        ("shared", rig.opencode(&shared, "opencode")),
        ("unknown", rig.channel(&unknown)),
        ("folder", rig.open(cwd_caller(&rig.server))),
    ];
    for (panel, mut wire) in channels {
        made(&mut wire, panel);
        assert_eq!(rig.bound(panel), None, "{panel}");
    }
    rig.user_panel("user");
    assert_eq!(rig.bound("user"), None);
}

#[test]
fn only_a_user_moves_a_binding() {
    let rig = rig();
    let other = rig.agent(APP);
    let mut creator = rig.channel(&rig.term);
    let mut second = rig.channel(&other);
    let keyed = |id: &str| {
        let mut arguments = note(id);
        arguments["idempotency_key"] = json!(id);
        arguments
    };
    assert!(!create(&mut creator, keyed("mine")).is_error);
    let mut folder = rig.open(cwd_caller(&rig.server));
    assert!(!create(&mut folder, keyed("nobodys")).is_error);
    for (panel, bound) in [("mine", Some(rig.term.clone())), ("nobodys", None)] {
        assert_eq!(rig.bound(panel), bound);
        assert!(!create(&mut second, keyed(panel)).is_error);
        let updated = second.tool("update_panel", json!({"panel": panel, "content": "two"}));
        assert!(!updated.is_error, "{}", updated.body);
        assert_eq!(rig.bound(panel), bound, "{panel}");
    }
}

#[test]
fn a_refused_create_binds_nothing() {
    let rig = rig();
    let two_tabs = r#"{"version":2,"tabs":[
        {"id":"main","root":{"type":"tile","id":"main","panels":[],"active":null}},
        {"id":"lt-1","root":{"type":"tile","id":"review","panels":[],"active":null}}]}"#;
    rig.store
        .write_outside(&rig.server.space, LAYOUT_FILE, two_tabs.as_bytes().to_vec());
    let mut wire = rig.channel(&rig.term);
    assert!(wait_until(ANSWER_WAIT, || wire
        .tool("list_tiles", json!({}))
        .body
        .to_string()
        .contains("review")));
    for placement in [Value::Null, json!("nowhere")] {
        let mut arguments = note(PANEL);
        arguments["placement"] = placement;
        assert_eq!(create(&mut wire, arguments).code(), "invalid_field");
    }
    assert_eq!(wire.tool("list_panels", json!({})).body["count"], 0);
    assert_eq!(
        fs::read_dir(rig.server.dir.path().join("p/data/threads"))
            .map_or(0, |entries| entries.count()),
        0
    );

    let mut arguments = note(PANEL);
    arguments["placement"] = json!("review");
    assert!(!create(&mut wire, arguments).is_error);
    assert_eq!(rig.bound(PANEL), Some(rig.term.clone()));
}

#[test]
fn respond_moves_requests() {
    let rig = rig();
    let (mut window, ids) = rig.sent(3);
    let mut wire = rig.channel(&rig.term);
    let (one, two, three) = (ids[0], ids[1], ids[2]);

    let started = respond(&mut wire, PANEL, &[one, two], "start", "");
    assert_eq!(
        started,
        json!({"space": rig.server.space.0, "panel": PANEL, "requests": [
            {"id": one, "phase": "working"}, {"id": two, "phase": "working"}]})
    );
    respond(&mut wire, PANEL, &[one], "progress", "reading");
    respond(&mut wire, PANEL, &[one], "progress", "writing");
    let thread = window.wait(PANEL, |thread| {
        thread.requests[0].progress.as_deref() == Some("writing")
    });
    assert_eq!(thread.requests[0].phase, ThreadPhase::Working);
    assert_eq!(answers(&thread, 0), []);

    respond(&mut wire, PANEL, &[one], "reply", "half done");
    let asked = respond(&mut wire, PANEL, &[two], "needs-reply", "which one?");
    assert_eq!(asked["requests"][0]["phase"], "waiting");
    let finished = respond(&mut wire, PANEL, &[one], "done", "all done");
    assert_eq!(finished["requests"][0]["phase"], "done");
    respond(&mut wire, PANEL, &[three], "error", "no access");

    let thread = window.wait(PANEL, |thread| {
        thread.requests[2].phase == ThreadPhase::Error
    });
    let by = Some(rig.term.clone());
    assert_eq!(thread.requests[0].phase, ThreadPhase::Done);
    assert_eq!(thread.requests[0].progress, None);
    assert_eq!(
        answers(&thread, 0),
        [
            (ThreadReplyKind::Reply, "half done".to_owned(), by.clone()),
            (ThreadReplyKind::Done, "all done".to_owned(), by.clone()),
        ]
    );
    assert_eq!(thread.requests[1].phase, ThreadPhase::Waiting);
    assert_eq!(
        answers(&thread, 1),
        [(
            ThreadReplyKind::Question,
            "which one?".to_owned(),
            by.clone()
        )]
    );
    assert_eq!(
        answers(&thread, 2),
        [(ThreadReplyKind::Error, "no access".to_owned(), by)]
    );
}

#[test]
fn an_unsent_request_answers_request_not_sent() {
    let rig = rig();
    rig.user_panel(PANEL);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", None);
    let mut wire = rig.channel(&rig.term);
    assert_eq!(
        refused(&mut wire, PANEL, &[id], "done").code(),
        "request_not_sent"
    );
    let thread = rig.thread(PANEL);
    assert_eq!(thread.requests[0].phase, ThreadPhase::Open);
    assert_eq!(delivery(&thread, 0), Some(ThreadDelivery::Queued));
}

#[test]
fn an_answer_while_the_send_is_out_stays_sent() {
    let rig = rig_with(5_000);
    rig.user_panel(PANEL);
    let _hold = rig.server.control.hold_sends();
    let mut wire = rig.channel(&rig.term);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    rig.server.wait_prompts(1);

    respond(&mut wire, PANEL, &[id], "start", "");
    window.wait(PANEL, |thread| {
        delivery(thread, 0) == Some(ThreadDelivery::Sent)
    });
    assert!(
        !rig.server.delivery().slots.is_empty(),
        "the send is still out"
    );

    rig.server.wait_delivery(|view| view.slots.is_empty());
    assert_eq!(delivery(&rig.thread(PANEL), 0), Some(ThreadDelivery::Sent));
    assert_eq!(rig.server.control.prompts().len(), 1);
}

/// The first send is still out when the agent answers and the user sends the request again to
/// another agent: how the first send ends is nothing to the second.
#[test]
fn a_settled_send_that_fails_late_leaves_the_resend_alone() {
    let rig = rig();
    rig.user_panel(PANEL);
    let other = rig.agent(APP);
    rig.server.control.answer_next_send(FakeSendAnswer::Timeout);
    let first_send = rig.server.control.hold_sends();
    let mut wire = rig.channel(&rig.term);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    rig.server.wait_prompts(1);
    respond(&mut wire, PANEL, &[id], "start", "");
    window.wait(PANEL, |thread| {
        delivery(thread, 0) == Some(ThreadDelivery::Sent)
    });

    let second_send = rig.server.control.hold_sends();
    window.send_again(PANEL, id, &other);
    assert_eq!(rig.server.wait_prompts(2)[1].term, other);
    assert_eq!(rig.server.delivery().slots.len(), 2, "both sends are out");

    drop(first_send);
    rig.server.wait_delivery(|view| view.slots.len() == 1);
    assert_eq!(
        delivery(&rig.thread(PANEL), 0),
        Some(ThreadDelivery::Sending)
    );

    drop(second_send);
    rig.server.wait_delivery(|view| view.slots.is_empty());
    assert_eq!(delivery(&rig.thread(PANEL), 0), Some(ThreadDelivery::Sent));
    assert_eq!(rig.server.control.prompts().len(), 2);
}

#[test]
fn respond_finds_the_panel_by_the_id_the_prompt_gives() {
    let rig = rig();
    let id = "a[b]\u{2028}c\u{202e}\"d";
    let mut wire = rig.channel(&rig.term);
    assert!(!create(&mut wire, note(id)).is_error);
    let mut window = rig.window();
    let request = window.ask(id, "why?", Some(&rig.term));
    window.wait(id, |thread| thread.requests[0].reached);

    let prompt = rig.server.control.prompts().remove(0).text;
    let quoted = &prompt[prompt.find("(ID ").unwrap() + "(ID ".len()..];
    let mut read = serde_json::Deserializer::from_str(quoted).into_iter::<String>();
    respond(
        &mut wire,
        &read.next().unwrap().unwrap(),
        &[request],
        "done",
        "ok",
    );

    window.wait(id, |thread| thread.requests[0].phase == ThreadPhase::Done);
}

#[test]
fn respond_is_all_or_nothing() {
    let rig = rig();
    let (_window, ids) = rig.sent(1);
    let mut wire = rig.channel(&rig.term);
    let before = rig.thread(PANEL);

    let unknown = refused(&mut wire, PANEL, &[ids[0], ids[0] + 100], "done");
    assert_eq!(unknown.code(), "unknown_request");
    let twice = refused(&mut wire, PANEL, &[ids[0], ids[0]], "done");
    assert_eq!(twice.code(), "invalid_field");
    assert_eq!(twice.body["error"]["field"], "requests");
    let two_questions = refused(&mut wire, PANEL, &[ids[0], 1], "needs-reply");
    assert_eq!(two_questions.body["error"]["field"], "requests");
    let long = wire.tool(
        "respond",
        json!({"panel": PANEL, "requests": ids, "phase": "done", "text": "x".repeat(8_193)}),
    );
    assert_eq!(long.body["error"]["field"], "text");
    for arguments in [
        json!({"panel": PANEL, "requests": [], "phase": "done"}),
        json!({"panel": PANEL, "requests": [0], "phase": "done"}),
        json!({"panel": PANEL, "requests": (1..=21).collect::<Vec<u64>>(), "phase": "done"}),
        json!({"panel": PANEL, "requests": ids, "phase": "finished"}),
    ] {
        assert_eq!(wire.tool("respond", arguments).code(), "invalid_arguments");
    }
    assert_eq!(rig.thread(PANEL), before);
}

#[test]
fn respond_stays_in_its_space() {
    let rig = rig();
    let (mut window, ids) = rig.sent(1);
    let elsewhere = rig.server.dir.path().join("elsewhere");
    fs::create_dir_all(elsewhere.join(".git")).unwrap();
    let stranger = rig.server.spawn_terminal_in(&elsewhere);
    rig.server.wait_listed(&elsewhere);
    let mut caller = terminal_caller(&rig.server, &stranger);
    caller.cwd = Some(elsewhere.to_str().unwrap().to_owned());
    let mut outside = rig.open(caller);
    assert_eq!(outside.tool("list_panels", json!({})).body["count"], 0);
    assert_eq!(
        refused(&mut outside, PANEL, &ids, "done").code(),
        "unknown_panel"
    );
    assert_eq!(rig.thread(PANEL).requests[0].phase, ThreadPhase::Open);

    let second = rig.agent(APP);
    respond(&mut rig.channel(&second), PANEL, &ids, "done", "");
    window.wait(PANEL, |thread| {
        thread.requests[0].phase == ThreadPhase::Done
    });
}

#[test]
fn a_hidden_panel_cant_be_answered() {
    let mut rig = rig();
    let (window, ids) = rig.sent(1);
    drop(window);
    assert!(rig.server.server.shutdown().is_none());
    for file in ["panel.json", "content.md"] {
        rig.store
            .remove_quiet(&rig.server.space, &format!("panels/{PANEL}/{file}"));
    }
    rig.server.restart();
    let mut agent = rig.channel(&rig.term);
    assert_eq!(
        refused(&mut agent, PANEL, &ids, "done").code(),
        "unknown_panel"
    );
}

#[test]
fn an_answer_names_only_a_proven_agent() {
    let rig = rig();
    let (mut window, ids) = rig.sent(1);
    let second = rig.agent(APP);
    let shared = rig.agent("opencode");

    respond(&mut rig.channel(&second), PANEL, &ids, "reply", "mine");
    respond(
        &mut rig.opencode(&shared, "opencode"),
        PANEL,
        &ids,
        "reply",
        "ours",
    );

    let thread = window.wait(PANEL, |thread| answers(thread, 0).len() == 2);
    assert_eq!(
        answers(&thread, 0),
        [
            (ThreadReplyKind::Reply, "mine".to_owned(), Some(second)),
            (ThreadReplyKind::Reply, "ours".to_owned(), None),
        ]
    );
    assert_eq!(thread.agent.unwrap().terminal, rig.term);
}

#[test]
fn respond_works_on_a_closed_panel() {
    let rig = rig();
    let (mut window, ids) = rig.sent(1);
    let mut wire = rig.channel(&rig.term);
    let away = Some(ThreadHold::PanelUnavailable);
    // A queued request shows the hold the panel's state puts on the thread.
    rig.report(&rig.term, APP, AgentState::Blocked);
    window.ask(PANEL, "later", None);
    window.wait(PANEL, |thread| thread.hold == Some(ThreadHold::Blocked));

    rig.server.panels.close(&rig.server.space, PANEL).unwrap();
    window.wait(PANEL, |thread| thread.hold == away);
    respond(&mut wire, PANEL, &ids, "reply", "while closed");

    rig.store.write_outside(
        &rig.server.space,
        &format!("panels/{PANEL}/panel.json"),
        b"{".to_vec(),
    );
    assert!(wait_until(ANSWER_WAIT, || {
        !wire.tool("panel_status", json!({"panel": PANEL})).body["file_error"].is_null()
    }));
    respond(&mut wire, PANEL, &ids, "reply", "while unreadable");

    for file in ["panel.json", "content.md"] {
        rig.store
            .remove_outside(&rig.server.space, &format!("panels/{PANEL}/{file}"));
    }
    window.removed(PANEL);
    assert_eq!(
        refused(&mut wire, PANEL, &ids, "done").code(),
        "unknown_panel"
    );
}

#[test]
fn a_closed_request_tells_the_agent() {
    let rig = rig();
    let (mut window, ids) = rig.sent(1);
    window.close(PANEL, ids[0]);
    let mut wire = rig.channel(&rig.term);
    assert_eq!(
        refused(&mut wire, PANEL, &ids, "done").code(),
        "request_closed"
    );
    assert_eq!(rig.thread(PANEL).requests[0].phase, ThreadPhase::Closed);
}

#[test]
fn respond_audits_no_text() {
    let rig = rig();
    let (_window, ids) = rig.sent(2);
    let mut wire = rig.channel(&rig.term);
    respond(&mut wire, PANEL, &ids, "done", "the secret answer");
    refused(&mut wire, PANEL, &ids[..1], "done");
    wire.tool("respond", json!({"text": "the secret answer"}));

    let space = &rig.server.space.0;
    let named = format!("mcp respond space={space:?} slot=null panel=\"{PANEL}\"");
    let lines: Vec<String> = rig
        .server
        .audit
        .lines()
        .into_iter()
        .filter(|line| line.starts_with("mcp respond"))
        .collect();
    assert_eq!(
        lines,
        [
            format!("{named} requests=[{},{}] phase=done", ids[0], ids[1]),
            format!(
                "{named} requests=[{}] phase=done error=request_closed",
                ids[0]
            ),
            format!(
                "mcp respond space={space:?} slot=null panel=null requests=null phase=null \
                 error=invalid_arguments"
            ),
        ]
    );
}

#[test]
fn a_draft_cant_be_answered() {
    let rig = rig();
    let (mut window, ids) = rig.sent(1);
    let draft = window.draft(PANEL, "not sent yet");
    let before = window.wait(PANEL, |thread| !thread.drafts.is_empty());
    let mut wire = rig.channel(&rig.term);
    for requests in [vec![draft], vec![ids[0], draft]] {
        let answered = refused(&mut wire, PANEL, &requests, "done");
        assert_eq!(answered.code(), "unknown_request");
    }
    assert_eq!(rig.thread(PANEL), before);
}

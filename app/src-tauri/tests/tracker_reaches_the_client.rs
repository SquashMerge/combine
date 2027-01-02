//! The Tracker from the daemon to the client's snapshot, and the user's actions back, against the
//! real `combined` serving in this process on the fake backend, through the real hosts service.
//! The items are added at the daemon, as its agents' tools do. No ssh, no network listener and no
//! herdr-core.

mod support;

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::dock::badge_count;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{
    ConnectionState, ExpectedSession, HostView, HostsSnapshot, TrackerItemView,
};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::service::{HostsService, ServiceDeps, SessionSendError, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_app::hosts::terminal_actions::TerminalActionReply;
use combine_app::hosts::threads::IpcThreadMessage;
use combine_protocol::{
    ActOnItem, ClientMessage, ErrorCode, HostId, ItemAction, ItemDoneBy, ItemSet, ItemStatus,
    LayoutSnapshot, OwnerPresence, RequestId, SentPress, TermId, ThreadDelivery, ThreadHold,
};
use combined::core::{ItemFields, TrackerCall};
use combined::model::{self as daemon, AgentState, AgentStatus, TermGroup};
use combined::testing::FakeConfig;
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000381";
const DEADLINE: Duration = Duration::from_secs(30);
const WAITING: daemon::ItemStatus = daemon::ItemStatus::WaitingOnOperator;

/// Records every snapshot published and every answer to an action.
struct Recorder {
    snapshots: Mutex<Vec<HostView>>,
    replies: Mutex<Sender<TerminalActionReply>>,
}

impl LayoutSink for Recorder {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn terminal_action_reply(&self, _: &HostId, reply: TerminalActionReply) {
        let _ = self.replies.lock().expect("the sender").send(reply);
    }
}
impl SpawnSink for Recorder {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}
impl TerminalSink for Recorder {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}
impl SnapshotSink for Recorder {
    fn publish(&self, snapshot: &HostsSnapshot) {
        let host = snapshot.hosts[0].clone();
        self.snapshots.lock().expect("snapshots").push(host);
    }
}

struct Rig {
    daemon: PanelDaemon,
    service: HostsService,
    recorder: Arc<Recorder>,
    replies: Receiver<TerminalActionReply>,
}

fn start_service(client_dir: &Path, recorder: &Arc<Recorder>) -> HostsService {
    let mut deps = ServiceDeps::system(recorder.clone(), recorder.clone(), recorder.clone());
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    HostsService::start(client_dir, deps, recorder.clone())
}

fn live(host: &HostView) -> bool {
    host.connection == ConnectionState::Connected && host.spaces_live
}

impl Rig {
    /// A daemon that has an item before the client first connects.
    fn start(scratch: &ScratchDir) -> Rig {
        let mut config = FakeConfig::default();
        config.capabilities.agent_state = true;
        config.capabilities.prompt_delivery = true;
        config.capabilities.submit_guard = true;
        let mut daemon = PanelDaemon::with_config(scratch, "core", HOST, config);
        daemon.keep_tracker(true);
        daemon.start();
        add(&daemon, "Review the retry change", WAITING);
        let client_dir = scratch.path.join("client");
        write_hosts(
            &client_dir,
            serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
        );
        let (tx, replies) = mpsc::channel();
        let recorder = Arc::new(Recorder {
            snapshots: Mutex::default(),
            replies: Mutex::new(tx),
        });
        let service = start_service(&client_dir, &recorder);
        let rig = Rig {
            daemon,
            service,
            recorder,
            replies,
        };
        rig.wait("the host's terminal list", live);
        rig
    }

    fn host(&self) -> HostView {
        self.service.snapshot().hosts.remove(0)
    }

    fn wait(&self, what: &str, done: impl Fn(&HostView) -> bool) -> HostView {
        let deadline = Instant::now() + DEADLINE;
        loop {
            let host = self.host();
            if done(&host) {
                return host;
            }
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The items of the first snapshot published with a live list since the last call. The list
    /// must be right as soon as the host counts as live, not one snapshot later.
    fn first_live(&self) -> Vec<TrackerItemView> {
        let mut snapshots = self.recorder.snapshots.lock().expect("snapshots");
        let taken = std::mem::take(&mut *snapshots);
        let first = taken.into_iter().find(live).expect("a live snapshot");
        first.tracker
    }

    /// The items the webview was sent last. A change is published under the lock `wait` reads
    /// under, so what `wait` saw is in it.
    fn published(&self) -> Vec<TrackerItemView> {
        let snapshots = self.recorder.snapshots.lock().expect("snapshots");
        snapshots.last().expect("a snapshot").tracker.clone()
    }

    fn session(&self) -> ExpectedSession {
        let host = self.host();
        ExpectedSession {
            connection_number: host.connection_number,
            instance: host.backend.expect("a backend").instance,
        }
    }

    fn act(
        &self,
        item: u64,
        action: ItemAction,
        expected: &ExpectedSession,
    ) -> Result<RequestId, SessionSendError> {
        self.service.send_in_session(
            &self.daemon.host_id,
            expected,
            RequestKind::TerminalAction,
            |request| {
                ClientMessage::ActOnItem(ActOnItem {
                    request,
                    item,
                    seen: None,
                    name: None,
                    action,
                })
            },
        )
    }

    /// The terminal's agent as it is from now on, once the client has heard of it.
    fn agent(&self, app: &str, state: AgentState) -> HostView {
        let term = &self.daemon.term;
        let mut status = AgentStatus::new(state);
        status.app = Some(app.to_string());
        // A grouped terminal's space is where it works now.
        let group = TermGroup {
            key: term.0.clone(),
            space_name: None,
            tab_name: None,
        };
        self.daemon.control.set_group(term, Some(group));
        self.daemon.control.set_agent(term, Some(status));
        self.wait("the agent's status", |host| {
            let mut terminals = host.spaces.iter().flat_map(|space| &space.terminals);
            let agent = terminals.find(|terminal| terminal.id == *term);
            let agent = agent.and_then(|terminal| terminal.agent.as_ref());
            agent.is_some_and(|agent| format!("{:?}", agent.state) == format!("{state:?}"))
        })
    }

    /// Waits until the item's Start is as told: its message's delivery and why it waits.
    fn started(&self, item: u64, delivery: ThreadDelivery, hold: Option<ThreadHold>) {
        self.wait("the Start", |host| {
            let item = host.tracker.iter().find(|it| it.id.0 == item);
            let Some(start) = item.and_then(|item| item.start.as_ref()) else {
                return false;
            };
            let [request] = &start.requests[..] else {
                panic!("a Start is one request: {start:?}");
            };
            let [IpcThreadMessage::User { delivery: is, .. }] = &request.messages[..] else {
                panic!("with one message of the user's: {request:?}");
            };
            (*is, start.hold) == (delivery, hold)
        });
    }

    fn reply(&self) -> TerminalActionReply {
        self.replies.recv_timeout(DEADLINE).expect("an answer")
    }

    fn drop_host(&mut self) -> HostView {
        self.daemon.stop();
        self.wait("the host to drop", |h| {
            h.connection != ConnectionState::Connected
        })
    }

    /// Starts the daemon again and waits for the client to connect. Every snapshot on the way
    /// there still has the items `kept`.
    fn bring_back(&mut self, kept: &[&str]) -> HostView {
        self.recorder.snapshots.lock().expect("snapshots").clear();
        self.daemon.start();
        let host = self.wait("the host to come back", live);
        let snapshots = self.recorder.snapshots.lock().expect("snapshots");
        for host in snapshots
            .iter()
            .take_while(|host| host.connection != ConnectionState::Connected)
        {
            assert_eq!(titles(&host.tracker), kept, "{:?}", host.connection);
        }
        host
    }
}

fn add(daemon: &PanelDaemon, title: &str, status: daemon::ItemStatus) -> u64 {
    let call = TrackerCall::Add {
        key: None,
        fields: ItemFields {
            title: Some(title.to_string()),
            status: Some(status),
            ..ItemFields::default()
        },
    };
    let by = Some(daemon.term.clone());
    let added = daemon.panels().tracker(&daemon.space(), by, call);
    added.expect("the daemon answers").expect("an item").item.id
}

fn titles(items: &[TrackerItemView]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
}

#[test]
fn the_list_reaches_the_webview() {
    const FIRST: &str = "Review the retry change";
    const SECOND: &str = "Pick a name";
    let scratch = ScratchDir::new();
    let mut rig = Rig::start(&scratch);
    assert_eq!(titles(&rig.first_live()), [FIRST]);
    let item = rig.host().tracker.remove(0);
    assert_eq!(item.space, rig.daemon.space().0);
    assert_eq!(item.status, ItemStatus::WaitingOnOperator);
    assert_eq!(item.owner, None, "no agent had been seen there yet");

    // A later list of terminals says nothing about the items. The next push replaces them.
    let term = rig.daemon.term.clone();
    let host = rig.agent("combinetest", AgentState::Working);
    assert_eq!(titles(&host.tracker), [FIRST]);
    add(&rig.daemon, SECOND, WAITING);
    let host = rig.wait("the second item", |h| h.tracker.len() == 2);
    assert_eq!(titles(&host.tracker), [FIRST, SECOND]);
    assert_eq!(titles(&rig.published()), [FIRST, SECOND]);
    let owner = host.tracker[1].owner.clone().expect("an owner");
    assert_eq!(
        (owner.terminal, owner.presence),
        (term, OwnerPresence::Here)
    );

    // Dropped: the last list stays, and the host isn't live. A webview that loads now gets it
    // with its first snapshot.
    let host = rig.drop_host();
    assert!(!host.spaces_live);
    assert_eq!(titles(&host.tracker), [FIRST, SECOND]);
    rig.bring_back(&[FIRST, SECOND]);
    assert_eq!(titles(&rig.first_live()), [FIRST, SECOND]);

    // It comes back with no items, and says nothing about them: the old list goes.
    assert_eq!(titles(&rig.drop_host().tracker), [FIRST, SECOND]);
    rig.daemon.keep_tracker(false);
    rig.bring_back(&[FIRST, SECOND]);
    assert_eq!(titles(&rig.first_live()), [""; 0]);

    rig.service.stop();
    rig.daemon.stop();
}

#[test]
fn a_stale_action_isnt_sent() {
    let scratch = ScratchDir::new();
    let mut rig = Rig::start(&scratch);
    let item = rig.host().tracker[0].id.0;
    let old = rig.session();
    let start = ItemAction::Start {
        terminal: rig.daemon.term.clone(),
        app: None,
        postponed_until_ms: None,
    };
    let actions = [start, ItemAction::Done];

    rig.drop_host();
    for action in actions.clone() {
        let refused = rig.act(item, action, &old);
        assert_eq!(refused, Err(SessionSendError::SessionChanged), "dropped");
    }
    rig.bring_back(&["Review the retry change"]);
    for action in actions {
        let refused = rig.act(item, action, &old);
        assert_eq!(
            refused,
            Err(SessionSendError::SessionChanged),
            "reconnected"
        );
    }
    while let Ok(reply) = rig.replies.try_recv() {
        assert_eq!(reply, TerminalActionReply::Disconnected);
    }

    // The current session's action is the first to reach the daemon, and is answered.
    assert_eq!(rig.host().tracker[0].status, ItemStatus::WaitingOnOperator);
    let request = rig.act(item, ItemAction::Done, &rig.session());
    let request = request.expect("sent");
    let set = TerminalActionReply::ItemSet(ItemSet { request, item });
    assert_eq!(rig.reply(), set);
    let host = rig.wait("the item to be done", |h| {
        h.tracker[0].status == ItemStatus::Done
    });
    assert_eq!(host.tracker[0].done_by, Some(ItemDoneBy::User));
    assert_eq!(rig.published(), host.tracker);

    // An item that is gone is refused in words for the user.
    let sent = rig.act(item + 1_000, ItemAction::Done, &rig.session());
    let error = TerminalActionReply::Error {
        request: sent.expect("sent"),
        code: ErrorCode::InvalidRequest,
        message: "That item isn't on the list any more".to_string(),
    };
    assert_eq!(rig.reply(), error);

    rig.service.stop();
    rig.daemon.stop();
}

#[test]
fn start_and_drop_request_reach_the_agent_and_come_back() {
    let scratch = ScratchDir::new();
    let mut rig = Rig::start(&scratch);
    let term = rig.daemon.term.clone();
    let start = || ItemAction::Start {
        terminal: term.clone(),
        app: None,
        postponed_until_ms: None,
    };
    let act = |item: u64, action: ItemAction| {
        let request = rig.act(item, action, &rig.session()).expect("sent");
        (request, rig.reply())
    };
    let set = |item: u64, action: ItemAction| {
        let (request, reply) = act(item, action);
        assert_eq!(
            reply,
            TerminalActionReply::ItemSet(ItemSet { request, item })
        );
    };
    let refused = |item: u64, action: ItemAction, why: &str| {
        let (request, reply) = act(item, action);
        let error = TerminalActionReply::Error {
            request,
            code: ErrorCode::InvalidRequest,
            message: why.to_string(),
        };
        assert_eq!(reply, error);
    };

    // An agent with a question in its terminal isn't typed to: the Start waits, and can be dropped.
    rig.agent("claude-code", AgentState::Blocked);
    let item = add(&rig.daemon, "Split the tests", daemon::ItemStatus::Todo);
    set(item, start());
    rig.started(item, ThreadDelivery::Queued, Some(ThreadHold::Blocked));
    assert_eq!(rig.published(), rig.host().tracker);
    let host = rig.host();
    let known = host.tracker.iter().find(|known| known.id.0 == item);
    let known = known.expect("the item");
    let sent = SentPress {
        request: known.start.as_ref().expect("a Start").requests[0].id.0,
        press: known.start_press.expect("a press").0,
        delivery: ThreadDelivery::Queued,
    };
    set(item, ItemAction::DropStart { sent });
    let host = rig.wait("the Start to go", |host| {
        host.tracker.iter().all(|item| item.start.is_none())
    });
    assert_eq!(host.tracker.len(), 2, "the item stays");

    // Once it is idle the next Start is typed, and only that one.
    rig.agent("claude-code", AgentState::Idle);
    set(item, start());
    rig.started(item, ThreadDelivery::Sent, None);
    let prompts = rig.daemon.control.prompts();
    let [prompt] = &prompts[..] else {
        panic!("one prompt: {prompts:?}");
    };
    assert_eq!(prompt.term, term);
    assert!(prompt.text.starts_with(&format!("start item {item} ")));

    // The refusals are sentences for the row.
    let other = ItemAction::Start {
        terminal: TermId("another".to_string()),
        app: None,
        postponed_until_ms: None,
    };
    let unstarted = add(&rig.daemon, "Sort the tests", daemon::ItemStatus::Todo);
    refused(unstarted, other, "The item's agent has changed");
    // A first Start by a window that didn't know of this one.
    let (request, late) = act(item, start());
    assert!(matches!(
        late,
        TerminalActionReply::Error { request: of, code: ErrorCode::ItemChanged, .. } if of == request
    ));
    let first = rig.host().tracker[0].id.0;
    refused(first, start(), "The item isn't a to-do any more");

    // An answer goes the same way, and its item waits no longer.
    let answer = |wait: u64, text: &str| ItemAction::Answer {
        terminal: term.clone(),
        wait,
        text: text.to_string(),
        replaces: None,
        postponed_until_ms: None,
    };
    refused(
        item,
        answer(1, "Five"),
        "The item doesn't wait for you any more",
    );
    let asked = add(
        &rig.daemon,
        "Pick a number",
        daemon::ItemStatus::WaitingOnOperator,
    );
    let host = rig.wait("the item that waits", |host| {
        host.tracker.iter().any(|item| item.id.0 == asked)
    });
    let item = host.tracker.iter().find(|item| item.id.0 == asked);
    let wait = item.and_then(|item| item.wait).expect("a wait").0;
    assert_eq!(badge_count(&rig.service.snapshot()).count(0), 2);
    set(asked, answer(wait, "Five\nor six"));
    let host = rig.wait("the answer to be typed", |host| {
        let mut items = host.tracker.iter();
        items.any(|item| item.id.0 == asked && item.status == ItemStatus::InProgress)
    });
    assert_eq!(badge_count(&rig.service.snapshot()).count(0), 1);
    let item = host.tracker.iter().find(|item| item.id.0 == asked);
    let thread = item.and_then(|item| item.answer.as_ref()).expect("answer");
    assert!(matches!(
        &thread.requests[0].messages[0],
        IpcThreadMessage::User { text, delivery: ThreadDelivery::Sent, .. } if text == "Five\nor six"
    ));
    let prompts = rig.daemon.control.prompts();
    assert!(prompts[1].text.contains("Five\nor six"), "{prompts:?}");
    let sent = SentPress {
        request: thread.requests[0].id.0,
        press: item.and_then(|item| item.answer_press).expect("a press").0,
        delivery: ThreadDelivery::Sent,
    };
    set(asked, ItemAction::DropAnswer { sent });

    rig.service.stop();
    rig.daemon.stop();
}

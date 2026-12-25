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
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{
    ConnectionState, ExpectedSession, HostView, HostsSnapshot, TrackerItemView,
};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::service::{HostsService, ServiceDeps, SessionSendError, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_app::hosts::terminal_actions::TerminalActionReply;
use combine_protocol::{
    ActOnItem, ClientMessage, ErrorCode, HostId, ItemAction, ItemDoneBy, ItemSet, ItemStatus,
    LayoutSnapshot, OwnerPresence, RequestId,
};
use combined::core::{ItemFields, TrackerCall};
use combined::model::{self as daemon, AgentState, AgentStatus, TermGroup};
use combined::testing::FakeConfig;
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000381";
const DEADLINE: Duration = Duration::from_secs(30);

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
        let mut daemon = PanelDaemon::with_config(scratch, "core", HOST, config);
        daemon.keep_tracker(true);
        daemon.start();
        add(&daemon, "Review the retry change");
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
                    action,
                })
            },
        )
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

fn add(daemon: &PanelDaemon, title: &str) -> u64 {
    let call = TrackerCall::Add {
        key: None,
        fields: ItemFields {
            title: Some(title.to_string()),
            status: Some(daemon::ItemStatus::WaitingOnOperator),
            ..ItemFields::default()
        },
    };
    let by = Some(daemon.term.clone());
    let added = daemon.panels().tracker(&daemon.space(), by, call);
    added.expect("the daemon answers").expect("an item").id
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
    let mut status = AgentStatus::new(AgentState::Working);
    status.app = Some("combinetest".to_string());
    // A grouped terminal's space is where it works now.
    let group = TermGroup {
        key: term.0.clone(),
        space_name: None,
        tab_name: None,
    };
    rig.daemon.control.set_group(&term, Some(group));
    rig.daemon.control.set_agent(&term, Some(status));
    let host = rig.wait("the agent's status", |h| {
        let mut terminals = h.spaces.iter().flat_map(|space| &space.terminals);
        terminals.any(|terminal| terminal.id == term && terminal.agent.is_some())
    });
    assert_eq!(titles(&host.tracker), [FIRST]);
    add(&rig.daemon, SECOND);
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

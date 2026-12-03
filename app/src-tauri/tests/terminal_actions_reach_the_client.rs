//! Ending and removing a terminal reach the host through the hosts service: an end stops the
//! program, a remove of one that still runs is refused, and a remove of an exited one takes it
//! off the host's list. In-process daemon on the fake backend; no ssh, no network listener and
//! no herdr-core.

mod support;

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, HostsSnapshot, TerminalState};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_app::hosts::terminal_actions::TerminalActionReply;
use combine_protocol::{
    ClientMessage, EndSubscription, EndTerminal, ErrorCode, HostId, LayoutSnapshot, RemoveTerminal,
    RequestId, SubscriptionEnded, TermId, TerminalEnded, TerminalRemoved, WatchLayout,
};
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000150";

const POLL: Duration = Duration::from_millis(20);
const DEADLINE: Duration = Duration::from_secs(30);

struct NoSpawns;

impl SpawnSink for NoSpawns {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

struct NoTerminals;

impl TerminalSink for NoTerminals {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}

struct IgnoreSnapshots;

impl SnapshotSink for IgnoreSnapshots {
    fn publish(&self, _: &HostsSnapshot) {}
}

/// A [`LayoutSink`] that records the replies to end and remove; its other methods do nothing.
struct RecordingActions {
    replies: Mutex<Sender<TerminalActionReply>>,
}

impl RecordingActions {
    fn new() -> (Arc<RecordingActions>, Receiver<TerminalActionReply>) {
        let (tx, rx) = mpsc::channel();
        (
            Arc::new(RecordingActions {
                replies: Mutex::new(tx),
            }),
            rx,
        )
    }
}

impl LayoutSink for RecordingActions {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}

    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}

    fn layout_disconnected(&self, _: &HostId) {}

    fn terminal_action_reply(&self, _: &HostId, reply: TerminalActionReply) {
        let _ = self.replies.lock().expect("the sender").send(reply);
    }
}

fn start_service(client_dir: &Path, sink: Arc<RecordingActions>) -> HostsService {
    let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    HostsService::start(client_dir, deps, Arc::new(IgnoreSnapshots))
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

fn next_reply(replies: &Receiver<TerminalActionReply>, what: &str) -> TerminalActionReply {
    replies
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

/// The state the service's snapshot gives a terminal, or `None` when it isn't listed.
fn state_of(service: &HostsService, term: &TermId) -> Option<TerminalState> {
    service
        .snapshot()
        .hosts
        .iter()
        .flat_map(|view| &view.spaces)
        .flat_map(|space| &space.terminals)
        .find(|terminal| &terminal.id == term)
        .map(|terminal| terminal.state.clone())
}

#[test]
fn terminal_actions_reach_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "actions", HOST);
    let second = daemon.seed_terminal();
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "actions", "socket": daemon.checked_socket() }]),
    );
    let (sink, replies) = RecordingActions::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space();
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();

    wait_until("both terminals to be listed running", || {
        state_of(&service, &term) == Some(TerminalState::Running)
            && state_of(&service, &second) == Some(TerminalState::Running)
    });
    let outbound = service.outbound();
    outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.0.clone(),
            })
        })
        .expect("send the watch");

    let refused = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::RemoveTerminal(RemoveTerminal {
                request,
                space: space.0.clone(),
                terminal: second.clone(),
            })
        })
        .expect("send the remove");
    let TerminalActionReply::Error {
        request,
        code,
        message: _,
    } = next_reply(&replies, "the refusal")
    else {
        panic!("a running terminal can't be removed");
    };
    assert_eq!((request, code), (refused, ErrorCode::StillRunning));

    let end = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndTerminal(EndTerminal {
                request,
                space: space.0.clone(),
                terminal: term.clone(),
            })
        })
        .expect("send the end");
    assert_eq!(
        next_reply(&replies, "the end"),
        TerminalActionReply::Ended(TerminalEnded {
            request: end,
            space: space.0.clone(),
            terminal: term.clone(),
        })
    );

    wait_until("the ended terminal to show exited", || {
        state_of(&service, &term) == Some(TerminalState::Exited)
    });
    let remove = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::RemoveTerminal(RemoveTerminal {
                request,
                space: space.0.clone(),
                terminal: term.clone(),
            })
        })
        .expect("send the remove");
    assert_eq!(
        next_reply(&replies, "the remove"),
        TerminalActionReply::Removed(TerminalRemoved {
            request: remove,
            space: space.0.clone(),
            terminal: term.clone(),
        })
    );

    wait_until("the removed terminal to leave the list", || {
        state_of(&service, &term).is_none()
    });
    assert_eq!(state_of(&service, &second), Some(TerminalState::Running));
    assert!(service.snapshot().hosts.iter().any(|view| {
        view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(&host)
    }));
}

#[test]
fn end_subscription_reaches_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "subscriptions", HOST);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "subscriptions", "socket": daemon.checked_socket() }]),
    );
    let (sink, replies) = RecordingActions::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space();
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();

    wait_until("the terminal to be listed running", || {
        state_of(&service, &term) == Some(TerminalState::Running)
    });
    let outbound = service.outbound();
    outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.0.clone(),
            })
        })
        .expect("send the watch");

    let unsubscribed = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndSubscription(EndSubscription {
                request,
                space: space.0.clone(),
                terminal: term.clone(),
            })
        })
        .expect("send the end_subscription");
    assert_eq!(
        next_reply(&replies, "the end_subscription"),
        TerminalActionReply::SubscriptionEnded(SubscriptionEnded {
            request: unsubscribed,
            space: space.0.clone(),
            terminal: term.clone(),
            ended: false,
        })
    );

    let nope = TermId("hc:nope".to_string());
    let unknown = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndSubscription(EndSubscription {
                request,
                space: space.0.clone(),
                terminal: nope.clone(),
            })
        })
        .expect("send the end_subscription");
    let TerminalActionReply::Error {
        request,
        code,
        message: _,
    } = next_reply(&replies, "the refusal")
    else {
        panic!("an unlisted terminal has no subscription to end");
    };
    assert_eq!((request, code), (unknown, ErrorCode::UnknownTerminal));
}

//! Ending and removing a terminal reach the host through the hosts service: an end stops the
//! program, a remove of one that still runs is refused, and a remove of an exited one takes it
//! off the host's list. An agent's event subscription reaches the host list as the terminal's
//! `subscribed`, and ending it clears that. In-process daemon on the fake backend; no ssh, no
//! network listener and no herdr-core.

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
    ClientMessage, DaemonMessage, EndSubscription, EndTerminal, ErrorCode, HostId, JsonRpcMessage,
    LayoutSnapshot, Mcp, McpCaller, McpOpen, RemoveTerminal, RequestId, SubscriptionDelivery,
    SubscriptionEnded, TermId, TerminalEnded, TerminalRemoved, WatchLayout,
};
use combined::model::{AgentState, AgentStatus};
use combined::testing::{FakeConfig, WireClient};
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

/// The `subscribed` the service's snapshot gives a listed terminal of a connected host whose list
/// has arrived, or `None` when it isn't listed there.
fn subscribed_of(service: &HostsService, term: &TermId) -> Option<Option<SubscriptionDelivery>> {
    service
        .snapshot()
        .hosts
        .iter()
        .filter(|view| view.connection == ConnectionState::Connected && view.spaces_live)
        .flat_map(|view| &view.spaces)
        .flat_map(|space| &space.terminals)
        .find(|terminal| &terminal.id == term)
        .map(|terminal| terminal.subscribed)
}

/// Opens an MCP channel on `daemon` as an agent running in its seeded terminal, and calls
/// `subscribe_events` until the daemon accepts it: the terminal's status must have reached
/// event delivery first.
fn subscribe_as_the_agent(daemon: &PanelDaemon) -> WireClient {
    let (mut wire, _) = WireClient::open(daemon.socket());
    wire.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(1),
        caller: McpCaller {
            terminal_id: Some(daemon.term.0.strip_prefix("fake:").unwrap().to_string()),
            terminal_socket: Some(daemon.socket().to_string_lossy().into_owned()),
            cwd: Some(daemon.space().0),
            agent_socket: None,
            agent_program: None,
        },
    }));
    match wire.recv() {
        DaemonMessage::McpOpened(opened) => assert_eq!(opened.space, daemon.space().0),
        other => panic!("expected mcp_opened, got {other:?}"),
    }
    let deadline = Instant::now() + DEADLINE;
    for id in 1.. {
        let call = serde_json::json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": "tools/call",
            "params": {"name": "subscribe_events", "arguments": {"topics": ["agent/*"]}},
        });
        wire.send(&ClientMessage::Mcp(Mcp {
            message: JsonRpcMessage::new(call.to_string()).unwrap(),
        }));
        let reply: serde_json::Value = match wire.recv() {
            DaemonMessage::Mcp(mcp) => serde_json::from_str(mcp.message.as_str()).unwrap(),
            other => panic!("expected an mcp frame, got {other:?}"),
        };
        assert_eq!(reply["id"], id, "{reply}");
        if reply["result"]["isError"] == false {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "subscribe_events was never accepted: {reply}"
        );
        thread::sleep(POLL);
    }
    wire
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
                terminal: Some(term.clone()),
                session: None,
            })
        })
        .expect("send the end_subscription");
    assert_eq!(
        next_reply(&replies, "the end_subscription"),
        TerminalActionReply::SubscriptionEnded(SubscriptionEnded {
            request: unsubscribed,
            space: space.0.clone(),
            terminal: Some(term.clone()),
            session: None,
            ended: false,
        })
    );

    let nope = TermId("hc:nope".to_string());
    let unknown = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndSubscription(EndSubscription {
                request,
                space: space.0.clone(),
                terminal: Some(nope.clone()),
                session: None,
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

/// A subscription made by the agent in a terminal reaches the client's host list from a real
/// daemon, as the terminal's `subscribed`, and Stop events' `end_subscription` clears it.
#[test]
fn a_subscription_reaches_the_host_list_and_ending_it_clears_it() {
    let scratch = ScratchDir::new();
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = true;
    let mut daemon = PanelDaemon::with_config(&scratch, "subscribed", HOST, config);
    daemon.accept_terminal_callers();
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "subscribed", "socket": daemon.checked_socket() }]),
    );
    let (sink, replies) = RecordingActions::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space();
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();

    wait_until("the terminal to be listed unsubscribed", || {
        subscribed_of(&service, &term) == Some(None)
    });
    daemon.control.set_agent(
        &term,
        Some(AgentStatus {
            app: Some("claude-code".to_string()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    let agent = subscribe_as_the_agent(&daemon);
    wait_until("the terminal to be listed subscribed", || {
        subscribed_of(&service, &term) == Some(Some(SubscriptionDelivery::Prompt))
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
    let ended = outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndSubscription(EndSubscription {
                request,
                space: space.0.clone(),
                terminal: Some(term.clone()),
                session: None,
            })
        })
        .expect("send the end_subscription");
    assert_eq!(
        next_reply(&replies, "the end_subscription"),
        TerminalActionReply::SubscriptionEnded(SubscriptionEnded {
            request: ended,
            space: space.0.clone(),
            terminal: Some(term.clone()),
            session: None,
            ended: true,
        })
    );
    // The listing that reports the end comes before the reply, so the host list already has it.
    assert_eq!(subscribed_of(&service, &term), Some(None));
    drop(agent);
    service.stop();
    daemon.stop();
}

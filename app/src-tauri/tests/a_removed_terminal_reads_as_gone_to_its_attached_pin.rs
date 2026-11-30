//! A client with a stream attached to a running terminal (a pinned tab) ends it, sees it exit,
//! removes it, and then sees the stream close as exited and the terminal leave the host's list.
//! The web reads "gone" from that absence from the list; the daemon's own check is that a
//! reattach is then refused as `unknown_terminal`, which this test also covers. In-process daemon
//! on the fake backend; no ssh, no listener, no herdr-core. Ends before removes, as the daemon
//! requires (a running terminal's remove is refused with `still_running`).

mod support;

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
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
    Ack, AttachRequestOptions, ClientMessage, CloseReason, DaemonMessage, Display, EndTerminal,
    ErrorCode, HostId, LayoutSnapshot, RemoveTerminal, RequestId, TermId, WatchLayout,
};
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000151";
const STREAM: StreamId = StreamId(1);
const PAGE: &str = "0123456789abcdef0123456789abcdef";
const DEADLINE: Duration = Duration::from_secs(30);

struct Stream(Mutex<Sender<DaemonMessage>>);

impl TerminalSink for Stream {
    fn deliver(&self, _: StreamId, event: StreamDelivery<'_>) {
        if let StreamDelivery::Message(message) = event {
            let _ = self.0.lock().expect("sender").send(message.clone());
        }
    }
}

struct Actions(Mutex<Sender<TerminalActionReply>>);

impl LayoutSink for Actions {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn terminal_action_reply(&self, _: &HostId, reply: TerminalActionReply) {
        let _ = self.0.lock().expect("sender").send(reply);
    }
}

struct Ignore;

impl SpawnSink for Ignore {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

impl SnapshotSink for Ignore {
    fn publish(&self, _: &HostsSnapshot) {}
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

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

fn options() -> AttachRequestOptions {
    AttachRequestOptions {
        cols: 80,
        rows: 24,
        display: Display {
            foreground: "#ffffff".to_string(),
            background: "#000000".to_string(),
            cursor_color: "#ffffff".to_string(),
            cell_width: 8,
            cell_height: 17,
        },
        observe: false,
        history: 1000,
    }
}

fn start_service(
    client_dir: &Path,
) -> (
    HostsService,
    Receiver<DaemonMessage>,
    Receiver<TerminalActionReply>,
) {
    let (stream_tx, stream_rx) = mpsc::channel();
    let (action_tx, action_rx) = mpsc::channel();
    let mut deps = ServiceDeps::system(
        Arc::new(Actions(Mutex::new(action_tx))),
        Arc::new(Ignore),
        Arc::new(Stream(Mutex::new(stream_tx))),
    );
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    (
        HostsService::start(client_dir, deps, Arc::new(Ignore)),
        stream_rx,
        action_rx,
    )
}

#[test]
fn ending_then_removing_a_terminal_closes_its_stream_empties_the_list_and_refuses_a_reattach() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "pin", HOST);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "pin", "socket": daemon.checked_socket() }]),
    );
    let (service, stream, replies) = start_service(&client_dir);
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();
    let space = daemon.space();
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

    // A pinned tab's stream, attached to the running terminal.
    let attachments = service.attachments();
    attachments
        .register_page(&outbound, PAGE.to_string(), 1.0)
        .expect("register the page");
    attachments
        .open_stream(STREAM, host.clone(), PAGE)
        .expect("open the stream");
    attachments
        .attach(&outbound, STREAM, term.clone(), options(), None)
        .expect("attach");
    loop {
        match stream.recv_timeout(DEADLINE).expect("the attach reply") {
            DaemonMessage::Attached(_) => break,
            DaemonMessage::Error(e) => panic!("the attach was refused: {e:?}"),
            _ => {}
        }
    }

    // End it: the reply, the attached stream closes as exited, and the list shows it exited.
    outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::EndTerminal(EndTerminal {
                request,
                space: space.0.clone(),
                terminal: term.clone(),
            })
        })
        .expect("send the end");
    assert!(matches!(
        replies.recv_timeout(DEADLINE).expect("the end reply"),
        TerminalActionReply::Ended(_)
    ));
    let closed = loop {
        if let DaemonMessage::Closed(c) = stream.recv_timeout(DEADLINE).expect("the stream closes")
        {
            break c;
        }
    };
    assert_eq!(closed.reason, CloseReason::Exited);
    attachments
        .forward(
            &outbound,
            STREAM,
            ClientMessage::Ack(Ack {
                cursor: closed.cursor,
            }),
        )
        .expect("ack the close");
    wait_until("the list to show it exited", || {
        state_of(&service, &term) == Some(TerminalState::Exited)
    });

    // Remove it: the reply, the list loses it, and attaching to it again is refused as an
    // unknown terminal, which the web reads as the pinned tab being gone.
    outbound
        .send(&host, RequestKind::TerminalAction, |request| {
            ClientMessage::RemoveTerminal(RemoveTerminal {
                request,
                space: space.0.clone(),
                terminal: term.clone(),
            })
        })
        .expect("send the remove");
    assert!(matches!(
        replies.recv_timeout(DEADLINE).expect("the remove reply"),
        TerminalActionReply::Removed(_)
    ));
    wait_until("the list to lose the terminal", || {
        state_of(&service, &term).is_none()
    });
    attachments
        .attach(&outbound, STREAM, term.clone(), options(), None)
        .expect("attach again");
    loop {
        match stream.recv_timeout(DEADLINE).expect("the attach answer") {
            DaemonMessage::Error(e) => {
                assert_eq!(e.code, ErrorCode::UnknownTerminal);
                break;
            }
            DaemonMessage::Attached(_) => panic!("a removed terminal attached"),
            _ => {}
        }
    }
    assert!(service.snapshot().hosts.iter().any(|view| {
        view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(&host)
    }));

    service.stop();
    daemon.stop();
}

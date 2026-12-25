//! A terminal panel's traffic through the hosts service and the attachment router, against the
//! real `combined` serving in this process on the fake backend: attach, output, ack and detach
//! end to end, with each ack observed on the daemon's side through its answer to a resume, and
//! `not connected` while the host is down and again after it drops, with the stream working once
//! it reconnects. The calls are the ones the terminal commands make
//! (`service.attachments()` with `service.outbound()`). No ssh, no network listener and no
//! herdr-core.

mod support;

use std::path::Path;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{ForwardError, StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, HostsSnapshot};
use combine_app::hosts::panels::PanelReply;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    Ack, AttachRequestOptions, AttachmentId, ClientMessage, CloseReason, Cursor, DaemonMessage,
    Detach, Display, ErrorCode, Focus, HostId, Input, LayoutSnapshot, Panels, RequestId, TermId,
};
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000126";
const STREAM: StreamId = StreamId(1);
const DEADLINE: Duration = Duration::from_secs(30);

/// What a stream received.
#[derive(Debug, Clone)]
enum Seen {
    Connection(bool),
    Message(Box<DaemonMessage>),
}

impl Seen {
    fn message(&self) -> Option<&DaemonMessage> {
        match self {
            Seen::Connection(_) => None,
            Seen::Message(message) => Some(message),
        }
    }
}

struct RecordingTerminals(Mutex<Sender<(StreamId, Seen)>>);

impl TerminalSink for RecordingTerminals {
    fn deliver(&self, stream: StreamId, event: StreamDelivery<'_>) {
        let seen = match event {
            StreamDelivery::Connection { connected, .. } => Seen::Connection(connected),
            StreamDelivery::Message(message) => Seen::Message(Box::new(message.clone())),
        };
        let _ = self.0.lock().expect("sender").send((stream, seen));
    }
}

struct Ignore;

impl LayoutSink for Ignore {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn panels(&self, _: &HostId, _: Panels) {}
    fn panel_reply(&self, _: &HostId, _: PanelReply) {}
}

impl SpawnSink for Ignore {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

impl SnapshotSink for Ignore {
    fn publish(&self, _: &HostsSnapshot) {}
}

/// The hosts service with the real router and outbound queue, over the local socket only.
fn start_service(client_dir: &Path) -> (HostsService, Receiver<(StreamId, Seen)>) {
    let (tx, rx) = mpsc::channel();
    let terminals = Arc::new(RecordingTerminals(Mutex::new(tx)));
    let mut deps = ServiceDeps::system(Arc::new(Ignore), Arc::new(Ignore), terminals);
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    (HostsService::start(client_dir, deps, Arc::new(Ignore)), rx)
}

/// The next delivery to `STREAM` that `wanted` picks, skipping the rest.
fn next<T>(
    seen: &Receiver<(StreamId, Seen)>,
    what: &str,
    wanted: impl Fn(&Seen) -> Option<T>,
) -> T {
    let deadline = Instant::now() + DEADLINE;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let (stream, event) = seen
            .recv_timeout(left)
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        assert_eq!(stream, STREAM, "a delivery for a stream nobody opened");
        if let Some(found) = wanted(&event) {
            return found;
        }
    }
}

fn connection(seen: &Receiver<(StreamId, Seen)>, connected: bool) {
    next(seen, &format!("connected: {connected}"), |event| {
        matches!(event, Seen::Connection(c) if *c == connected).then_some(())
    });
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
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

fn attach(service: &HostsService, term: &TermId) -> Result<(), ForwardError> {
    service
        .attachments()
        .attach(&service.outbound(), STREAM, term.clone(), options(), None)
}

fn forward(service: &HostsService, message: ClientMessage) -> Result<(), ForwardError> {
    service
        .attachments()
        .forward(&service.outbound(), STREAM, message)
}

/// Asks the daemon to resume `cursor`'s attachment from `cursor`, and returns its answer:
/// `resumed`, or `gap` when it can't serve it exactly (the attachment is finished, or `cursor`
/// is before the point it was acked to).
fn resumed_or_gap(
    service: &HostsService,
    seen: &Receiver<(StreamId, Seen)>,
    cursor: Cursor,
) -> DaemonMessage {
    service
        .attachments()
        .resume(&service.outbound(), STREAM, cursor, None)
        .expect("resume");
    next(seen, "the answer to the resume", |event| {
        match event.message() {
            Some(m @ (DaemonMessage::Resumed(_) | DaemonMessage::Gap(_))) => Some(m.clone()),
            _ => None,
        }
    })
}

/// Emits `text` on `term` and collects the attachment's `data` until it has arrived, checking
/// the cursors rise from `after`. Returns the last cursor.
fn output(
    daemon: &PanelDaemon,
    seen: &Receiver<(StreamId, Seen)>,
    term: &TermId,
    attachment: AttachmentId,
    after: Cursor,
    text: &str,
) -> Cursor {
    daemon.control.emit(term, text.as_bytes());
    let mut got = Vec::new();
    let mut last = after;
    while !String::from_utf8_lossy(&got).contains(text) {
        let (cursor, bytes) = next(seen, "the terminal's output", |event| {
            match event.message() {
                Some(DaemonMessage::Data(d)) => Some((d.cursor, d.bytes.clone())),
                _ => None,
            }
        });
        assert_eq!(cursor.attachment, attachment);
        assert!(cursor.seq > last.seq, "{cursor:?} after {last:?}");
        got.extend_from_slice(&bytes);
        last = cursor;
    }
    last
}

/// Attaches and waits for the reply, returning the attachment.
fn attached(
    service: &HostsService,
    seen: &Receiver<(StreamId, Seen)>,
    term: &TermId,
) -> AttachmentId {
    attach(service, term).expect("attach");
    next(seen, "attached", |event| match event.message() {
        Some(DaemonMessage::Attached(a)) => Some(a.attachment),
        Some(DaemonMessage::Error(e)) => panic!("the attach was refused: {e:?}"),
        _ => None,
    })
}

/// The page this test's document registers; every stream opens under it.
const PAGE: &str = "0123456789abcdef0123456789abcdef";

/// Registers the page, as the document does first thing, and opens the stream under it.
fn open(service: &HostsService, host: &HostId) {
    let attachments = service.attachments();
    attachments
        .register_page(&service.outbound(), PAGE.to_string(), 1.0)
        .expect("the page registers");
    attachments
        .open_stream(STREAM, host.clone(), PAGE)
        .expect("the stream opens");
}

fn connected_to(service: &HostsService, host: &HostId) -> bool {
    service.snapshot().hosts.iter().any(|view| {
        view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(host)
    })
}

#[test]
fn attach_output_ack_and_detach_go_through_the_router_to_the_real_daemon() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (service, seen) = start_service(&client_dir);
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();
    wait_until("the host to connect", || connected_to(&service, &host));

    open(&service, &host);
    connection(&seen, true);

    // Attach: the reply, then the first epoch.
    let attachment = attached(&service, &seen, &term);
    let started: Cursor = next(&seen, "started", |event| match event.message() {
        Some(DaemonMessage::Started(s)) => Some(s.cursor),
        _ => None,
    });
    assert_eq!(started.attachment, attachment);

    // Output from the terminal arrives in order, after `started`, and is acked.
    let last = output(
        &daemon,
        &seen,
        &term,
        attachment,
        started,
        "hello from the fake",
    );
    forward(&service, ClientMessage::Ack(Ack { cursor: last })).expect("ack the output");

    // Input reaches the terminal.
    forward(
        &service,
        ClientMessage::Input(Input {
            attachment,
            bytes: b"typed".to_vec(),
        }),
    )
    .expect("send input");
    wait_until("the input to reach the terminal", || {
        daemon.control.typed_input(&term) == b"typed"
    });

    // Detach: the final event, whose ack ends the route.
    forward(&service, ClientMessage::Detach(Detach { attachment })).expect("detach");
    let closed = next(&seen, "closed", |event| match event.message() {
        Some(DaemonMessage::Closed(c)) => Some(c.clone()),
        _ => None,
    });
    assert_eq!(
        (closed.cursor.attachment, closed.reason),
        (attachment, CloseReason::Detached)
    );
    forward(
        &service,
        ClientMessage::Ack(Ack {
            cursor: closed.cursor,
        }),
    )
    .expect("ack the close");
    assert_eq!(
        forward(&service, ClientMessage::Focus(Focus { attachment })),
        Err(ForwardError::UnknownAttachment),
        "the route ends with the final ack"
    );
    wait_until("the daemon to close the attachment's halves", || {
        daemon.control.open_halves(&term) == 0
    });

    // The final ack reached the daemon, which finished the attachment: a resume from the last
    // output is a `gap`. Had the ack not arrived, the daemon would still hold the attachment
    // and answer `resumed`.
    assert!(
        matches!(
            resumed_or_gap(&service, &seen, last),
            DaemonMessage::Gap(g) if g.attachment == attachment && g.request.is_some()
        ),
        "the daemon still held the attachment after its final ack"
    );

    service.stop();
    daemon.stop();
}

#[test]
fn a_mid_stream_ack_advances_the_daemons_cursor() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (service, seen) = start_service(&client_dir);
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();
    wait_until("the host to connect", || connected_to(&service, &host));
    open(&service, &host);
    connection(&seen, true);
    let attachment = attached(&service, &seen, &term);
    let started: Cursor = next(&seen, "started", |event| match event.message() {
        Some(DaemonMessage::Started(s)) => Some(s.cursor),
        _ => None,
    });

    let first = output(&daemon, &seen, &term, attachment, started, "first");
    let second = output(&daemon, &seen, &term, attachment, first, "second");
    assert!(second.seq > first.seq);

    // Acking the second output frees everything up to it on the daemon, so a resume from the
    // first is before the acked point and gets `gap`. Had the ack not arrived, the first would
    // still be in the daemon's log and the resume would be answered with `resumed`.
    forward(&service, ClientMessage::Ack(Ack { cursor: second })).expect("ack");
    assert!(
        matches!(
            resumed_or_gap(&service, &seen, first),
            DaemonMessage::Gap(g) if g.attachment == attachment && g.request.is_some()
        ),
        "the daemon still had output before the acked point"
    );

    service.stop();
    daemon.stop();
}

#[test]
fn terminal_commands_get_not_connected_while_the_host_is_down_and_work_once_it_reconnects() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (service, seen) = start_service(&client_dir);
    let host = daemon.host_id.clone();
    let term = daemon.term.clone();

    // Down from the start: nothing is serving the socket.
    open(&service, &host);
    connection(&seen, false);
    assert_eq!(attach(&service, &term), Err(ForwardError::NotConnected));

    // The daemon starts; a host that never connected is retried by hand, as Retry does.
    daemon.start();
    wait_until("the host to connect", || {
        let _ = service.retry("core");
        connected_to(&service, &host)
    });
    connection(&seen, true);
    attached(&service, &seen, &term);

    // The daemon goes away: the stream hears it, and commands are refused as not connected.
    daemon.stop();
    connection(&seen, false);
    assert_eq!(attach(&service, &term), Err(ForwardError::NotConnected));

    // It comes back: the supervisor reconnects by itself, and the stream works again.
    daemon.start();
    wait_until("the host to reconnect", || connected_to(&service, &host));
    connection(&seen, true);
    attached(&service, &seen, &term);

    service.stop();
    daemon.stop();
}

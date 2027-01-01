//! One client connection: a reader thread that does the handshake and then feeds the server's
//! inbox, and a writer thread that writes the batches the server hands it.

use std::io::{self, BufWriter, Read, Write};
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    daemon_handshake, read_message, write_message, ClientMessage, DaemonMessage, DecodeError,
    EncodeError, ErrorCode, ErrorMessage, HandshakeError, HostId, JsonRpcMessage, ReadError,
    WriteError,
};
use tokio::sync::mpsc;

use crate::core::ConnectionId;

const WRITE_BUFFER: usize = 64 * 1024;

/// What a connection's threads tell the server.
#[derive(Debug)]
pub(super) enum ConnEvent {
    Message(ConnectionId, ClientMessage),
    /// A frame that could not be decoded, after the handshake. The reader has stopped.
    Malformed(ConnectionId, String),
    /// The connection ended or failed.
    Closed(ConnectionId),
    /// A reply of the connection's MCP channel, sent by its tool thread.
    McpReply(ConnectionId, JsonRpcMessage),
    /// The connection's tool thread ended.
    McpEnded(ConnectionId),
}

/// What the server tells a connection's writer.
#[derive(Debug)]
pub(super) enum WriterCmd {
    /// Messages to write in order. `results` of them answer `get_panel_result`s: the writer
    /// takes them off the connection's [`Spawn::results_unwritten`] once the batch is written.
    Batch {
        messages: Vec<DaemonMessage>,
        results: usize,
    },
    /// Writes the message if there is one, then closes the socket.
    Close(Option<DaemonMessage>),
}

pub(super) struct Spawn {
    pub conn: ConnectionId,
    pub stream: UnixStream,
    pub commands: mpsc::Receiver<WriterCmd>,
    pub inbox: mpsc::Sender<ConnEvent>,
    pub host_id: HostId,
    pub handshake_timeout: Duration,
    /// When the server took the connection: the hello deadline counts from here.
    pub admitted: Instant,
    /// The connection's result answers the server has handed the writer and the writer hasn't
    /// written yet. They count as unanswered until their frames are on the socket.
    pub results_unwritten: Arc<AtomicUsize>,
    /// Batches accepted by the writer but not yet flushed to the socket, including any batch
    /// it has taken off the queue and is still writing.
    pub batches_unwritten: Arc<AtomicUsize>,
    pub management: Arc<ManagementWire>,
}

/// Reservations remain debited until the writer has flushed the actual receipts.
pub(super) struct ManagementWire {
    pub open: AtomicBool,
    pub replies: AtomicUsize,
}

impl Default for ManagementWire {
    fn default() -> Self {
        Self {
            open: AtomicBool::new(true),
            replies: AtomicUsize::new(0),
        }
    }
}

pub(super) fn spawn(parts: Spawn) -> std::io::Result<()> {
    let name = format!("combined-conn-{}", parts.conn.0);
    thread::Builder::new()
        .name(name)
        .spawn(move || read_side(parts))
        .map(drop)
}

fn error_message(code: ErrorCode, message: String) -> DaemonMessage {
    DaemonMessage::Error(ErrorMessage {
        code,
        message,
        request: None,
        attachment: None,
    })
}

/// Reads from the stream until one deadline. Before each read it sets the socket's receive
/// timeout to the time left, so a client that sends a byte at a time can't stretch the hello
/// past the deadline; once the deadline has passed it reads nothing and reports a timeout.
struct DeadlineReader<'a> {
    stream: &'a mut UnixStream,
    deadline: Instant,
}

impl Read for DeadlineReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let left = self
            .deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "hello deadline passed"))?;
        self.stream.set_read_timeout(Some(left))?;
        self.stream.read(buf)
    }
}

/// Writes `message` and flushes, for the replies that go out of turn during the handshake.
fn reply(stream: &mut UnixStream, message: DaemonMessage) {
    let _ = write_message(stream, &message).and_then(|()| stream.flush().map_err(WriteError::from));
}

fn read_side(parts: Spawn) {
    let Spawn {
        conn,
        mut stream,
        commands,
        inbox,
        host_id,
        handshake_timeout,
        admitted,
        results_unwritten,
        batches_unwritten,
        management,
    } = parts;
    let Ok(mut write_half) = stream.try_clone() else {
        let _ = inbox.blocking_send(ConnEvent::Closed(conn));
        return;
    };
    let mut reader = DeadlineReader {
        stream: &mut stream,
        deadline: admitted + handshake_timeout,
    };
    let handshake = daemon_handshake(&mut reader, &mut write_half, &host_id);
    match handshake {
        Ok(_) => {}
        Err(failure) => {
            match failure {
                HandshakeError::Read(ReadError::Decode(error)) => {
                    reply(&mut write_half, malformed(&error));
                }
                HandshakeError::UnexpectedMessage { type_name } => reply(
                    &mut write_half,
                    error_message(
                        ErrorCode::InvalidRequest,
                        format!("expected hello, got {type_name}"),
                    ),
                ),
                _ => {}
            }
            let _ = stream.shutdown(Shutdown::Both);
            let _ = inbox.blocking_send(ConnEvent::Closed(conn));
            return;
        }
    }
    if stream.set_read_timeout(None).is_err() {
        let _ = stream.shutdown(Shutdown::Both);
        let _ = inbox.blocking_send(ConnEvent::Closed(conn));
        return;
    }
    let writer_inbox = inbox.clone();
    let writer_management = Arc::clone(&management);
    let spawned = thread::Builder::new()
        .name(format!("combined-write-{}", conn.0))
        .spawn(move || {
            write_side(
                conn,
                write_half,
                commands,
                writer_inbox,
                &results_unwritten,
                &batches_unwritten,
                &writer_management,
            );
        });
    if spawned.is_err() {
        let _ = stream.shutdown(Shutdown::Both);
        let _ = inbox.blocking_send(ConnEvent::Closed(conn));
        return;
    }
    loop {
        let event = match read_message::<ClientMessage, _>(&mut stream) {
            Ok(Some(message)) => ConnEvent::Message(conn, message),
            Ok(None) | Err(ReadError::Io(_)) => {
                management.open.store(false, Ordering::SeqCst);
                let _ = inbox.blocking_send(ConnEvent::Closed(conn));
                return;
            }
            Err(ReadError::Decode(error)) => {
                management.open.store(false, Ordering::SeqCst);
                let _ = inbox.blocking_send(ConnEvent::Malformed(conn, error.to_string()));
                return;
            }
        };
        if inbox.blocking_send(event).is_err() {
            return;
        }
    }
}

fn malformed(error: &DecodeError) -> DaemonMessage {
    error_message(ErrorCode::Malformed, format!("malformed frame: {error}"))
}

/// Writes one message. A message too large for a frame is replaced by an `internal` error that
/// names its kind and carries the request it answers, if any. A Tracker list is replaced by one
/// that says it couldn't be sent.
fn write_one<W: Write>(out: &mut W, message: &DaemonMessage) -> Result<(), WriteError> {
    match write_message(out, message) {
        Err(WriteError::Encode(EncodeError::FrameTooLarge { .. }))
            if matches!(message, DaemonMessage::Tracker(_)) =>
        {
            let unsent = combine_protocol::Tracker { items: None };
            write_message(out, &DaemonMessage::Tracker(unsent))
        }
        Err(WriteError::Encode(EncodeError::FrameTooLarge { .. }))
            if !matches!(message, DaemonMessage::SpaceManagementResult(_)) =>
        {
            let (what, request) = match message {
                DaemonMessage::Terminals(terminals) => (TERMINALS.to_owned(), terminals.request),
                DaemonMessage::Templates(templates) => {
                    ("the template list".to_string(), Some(templates.request))
                }
                DaemonMessage::Panels(panels) => ("the panel list".to_string(), panels.request),
                DaemonMessage::Panel(panel) => ("the panel".to_string(), Some(panel.request)),
                DaemonMessage::PanelResult(result) => {
                    ("the result".to_string(), Some(result.request))
                }
                DaemonMessage::Kind(kind) => {
                    ("the kind definition".to_string(), Some(kind.request))
                }
                DaemonMessage::ExecutionManifest(manifest) => {
                    ("the execution manifest".to_string(), Some(manifest.request))
                }
                DaemonMessage::EventEmitted(reply) => {
                    ("the event receipt".to_string(), Some(reply.request))
                }
                DaemonMessage::SpacePlugins(plugins) => {
                    ("the plugin list".to_string(), plugins.request)
                }
                DaemonMessage::Worktrees(list) => {
                    ("the list of worktrees".to_string(), Some(list.request))
                }
                DaemonMessage::WorktreeCount(count) => {
                    ("the count".to_string(), Some(count.request))
                }
                DaemonMessage::WorktreeChosen(chosen) => {
                    ("the answer".to_string(), Some(chosen.request))
                }
                other => (format!("a {} message", other.type_name()), None),
            };
            write_message(
                out,
                &DaemonMessage::Error(ErrorMessage {
                    code: ErrorCode::Internal,
                    message: too_large(&what),
                    request,
                    attachment: None,
                }),
            )
        }
        other => other,
    }
}

/// What the list in `terminals` is called when it doesn't fit.
pub(super) const TERMINALS: &str = "the terminal list";

/// The `internal` error in the place of a message that doesn't fit a frame.
pub(super) fn too_large(what: &str) -> String {
    format!("{what} is larger than one frame")
}

fn write_side(
    conn: ConnectionId,
    stream: UnixStream,
    mut commands: mpsc::Receiver<WriterCmd>,
    inbox: mpsc::Sender<ConnEvent>,
    results_unwritten: &AtomicUsize,
    batches_unwritten: &AtomicUsize,
    management: &ManagementWire,
) {
    let Ok(socket) = stream.try_clone() else {
        let _ = inbox.blocking_send(ConnEvent::Closed(conn));
        return;
    };
    let mut out = BufWriter::with_capacity(WRITE_BUFFER, stream);
    loop {
        let result = match commands.blocking_recv() {
            Some(WriterCmd::Batch { messages, results }) => messages
                .iter()
                .try_for_each(|message| write_one(&mut out, message))
                .and_then(|()| out.flush().map_err(WriteError::from))
                .map(|()| {
                    // Only now are the batch's result frames on the socket, answered.
                    results_unwritten.fetch_sub(results, Ordering::SeqCst);
                    let receipts = messages
                        .iter()
                        .filter(|msg| {
                            matches!(
                                msg,
                                DaemonMessage::SpaceManagementResult(_)
                                    | DaemonMessage::PluginManagementResult(_)
                            )
                        })
                        .count();
                    management.replies.fetch_sub(receipts, Ordering::SeqCst);
                    batches_unwritten.fetch_sub(1, Ordering::SeqCst);
                }),
            Some(WriterCmd::Close(message)) => {
                if let Some(message) = message {
                    let _ = write_one(&mut out, &message);
                }
                let _ = out.flush();
                let _ = socket.shutdown(Shutdown::Both);
                let _ = inbox.blocking_send(ConnEvent::Closed(conn));
                return;
            }
            None => {
                let _ = out.flush();
                let _ = socket.shutdown(Shutdown::Both);
                return;
            }
        };
        if result.is_err() {
            management.open.store(false, Ordering::SeqCst);
            let _ = socket.shutdown(Shutdown::Both);
            let _ = inbox.blocking_send(ConnEvent::Closed(conn));
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use combine_protocol::{
        client_handshake, read_message, EmitEvent, EventCursor, EventEmitted, EventPayload,
        ExecutionManifest, Panel, PanelResult, PanelState, Panels, Renderer, RequestId,
        ResultDescriptor, ResultJson, SkippedPanel, MAX_FRAME_LEN,
    };

    /// Writes `message`, which is too large for a frame, and reads back what was written.
    fn written(message: DaemonMessage) -> DaemonMessage {
        let mut out = Vec::new();
        write_one(&mut out, &message).unwrap();
        read_message::<DaemonMessage, _>(&mut out.as_slice())
            .unwrap()
            .unwrap()
    }

    #[test]
    fn oversized_management_receipt_is_not_replaced_with_a_no_effect_reply() {
        use combine_protocol::{ManagedSpace, SpaceManagementOutcome, SpaceManagementResult};

        let receipt = DaemonMessage::SpaceManagementResult(SpaceManagementResult {
            request: RequestId(1),
            result: SpaceManagementOutcome::CommitUnknown {
                space: ManagedSpace {
                    id: "candidate".into(),
                    name: "x".repeat(MAX_FRAME_LEN as usize),
                    folder: "/work".into(),
                },
                message: "The layout write could not be confirmed.".into(),
            },
        });
        let mut wire = Vec::new();
        assert!(matches!(
            write_one(&mut wire, &receipt),
            Err(WriteError::Encode(EncodeError::FrameTooLarge { .. })),
        ));
        assert!(wire.is_empty());
    }

    #[test]
    fn an_oversized_tracker_never_looks_empty() {
        use combine_protocol::{ItemStatus, Tracker, TrackerItem};

        let item = TrackerItem {
            id: 1,
            space: "/work".into(),
            title: "x".repeat(MAX_FRAME_LEN as usize),
            status: ItemStatus::Todo,
            detail: None,
            links: Vec::new(),
            owner: None,
            written_ms: 1,
            checked_ms: 1,
            status_ms: 1,
            wait: None,
            done_by: None,
            postponed_until_ms: None,
            start: None,
            answer: None,
            answer_to: None,
            start_press: None,
            answer_press: None,
        };
        let list = |items| DaemonMessage::Tracker(Tracker { items });
        assert_eq!(written(list(Some(vec![item]))), list(None));
    }

    fn expect_internal(message: DaemonMessage, what: &str, request: RequestId) {
        match message {
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, ErrorCode::Internal);
                assert_eq!(error.request, Some(request));
                assert!(error.message.contains(what), "{}", error.message);
            }
            other => panic!("expected an error, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn e4_emit_wire_connection_separates_admission_from_malformed_frames() {
        let (mut client, stream) = UnixStream::pair().unwrap();
        let timeout = Duration::from_secs(5);
        client.set_read_timeout(Some(timeout)).unwrap();
        client.set_write_timeout(Some(timeout)).unwrap();
        let mut reader = client.try_clone().unwrap();
        let conn = ConnectionId(1);
        let (_writer, commands) = mpsc::channel(1);
        let (inbox, mut events) = mpsc::channel(4);
        spawn(Spawn {
            conn,
            stream,
            commands,
            inbox,
            host_id: HostId("test".into()),
            handshake_timeout: timeout,
            admitted: Instant::now(),
            results_unwritten: Arc::new(AtomicUsize::new(0)),
            batches_unwritten: Arc::new(AtomicUsize::new(0)),
            management: Arc::default(),
        })
        .unwrap();
        client_handshake(&mut reader, &mut client).unwrap();

        // A non-object payload is syntactically valid; only admission may judge it.
        let emit = ClientMessage::EmitEvent(EmitEvent {
            request: RequestId(19),
            space: "/work".into(),
            panel: "issues".into(),
            result_id: 7,
            target_generation: None,
            topic: "plugin/issues/chosen".into(),
            payload: EventPayload::new("null").unwrap(),
        });
        write_message(&mut client, &emit).unwrap();
        let event = tokio::time::timeout(timeout, events.recv()).await.unwrap();
        assert!(
            matches!(event, Some(ConnEvent::Message(id, ref message)) if id == conn && *message == emit),
            "{event:?}"
        );

        let malformed = br#"{"type":"emit_event","request":20,"space":"/work","panel":"issues","result_id":7,"target_generation":null,"topic":"plugin/issues/chosen","payload":{}}"#;
        client
            .write_all(&(malformed.len() as u32 + 1).to_be_bytes())
            .unwrap();
        client.write_all(&[1]).unwrap();
        client.write_all(malformed).unwrap();
        let event = tokio::time::timeout(timeout, events.recv()).await.unwrap();
        assert!(
            matches!(event, Some(ConnEvent::Malformed(id, _)) if id == conn),
            "{event:?}"
        );
    }

    #[test]
    fn e4_emit_wire_oversize_receipt_error_keeps_its_request() {
        let reply = EventEmitted {
            request: RequestId(54),
            space: "s".repeat(MAX_FRAME_LEN as usize),
            cursor: EventCursor { epoch: 2, seq: 3 },
        };
        let request = reply.request;
        expect_internal(
            written(DaemonMessage::EventEmitted(reply)),
            "the event receipt",
            request,
        );
    }

    #[test]
    fn write_one_names_the_request_of_an_oversize_panel_list() {
        let big = Panels {
            request: Some(RequestId(8)),
            space: "/s".to_string(),
            panels: Vec::new(),
            closed: Vec::new(),
            skipped: vec![SkippedPanel {
                panel: "p".to_string(),
                reason: "\u{1}".repeat(300_000),
            }],
            error: None,
        };
        expect_internal(
            written(DaemonMessage::Panels(big)),
            "the panel list",
            RequestId(8),
        );
    }

    #[test]
    fn write_one_names_the_request_of_an_oversize_list_of_worktrees() {
        let big = combine_protocol::Worktrees {
            request: RequestId(6),
            result: combine_protocol::WorktreesResult::Problem {
                code: "changes_failed".to_string(),
                message: "\u{1}".repeat(300_000),
            },
        };
        expect_internal(
            written(DaemonMessage::Worktrees(big)),
            "the list of worktrees",
            RequestId(6),
        );
    }

    #[test]
    fn write_one_names_the_request_of_an_oversize_panel() {
        let big = Panel {
            request: RequestId(9),
            space: "/s".to_string(),
            id: "p".to_string(),
            revision: 1,
            renderer: Renderer::Markdown,
            source: "\u{1}".repeat(300_000),
            state: PanelState::Validated,
            error: None,
            descriptor: None,
            result: None,
            next: None,
        };
        expect_internal(
            written(DaemonMessage::Panel(big)),
            "the panel",
            RequestId(9),
        );
    }

    #[test]
    fn write_one_names_the_request_of_an_oversize_result() {
        let big = PanelResult {
            request: RequestId(10),
            space: "/s".to_string(),
            panel: "p".to_string(),
            result_id: 1,
            descriptor_hash: "h".to_string(),
            kind_hash: None,
            descriptor: ResultDescriptor {
                record_type: "combine/log@1".to_string(),
                columns: None,
                x_axis: None,
                y_axis: None,
            },
            result: ResultJson::new(format!("[\"{}\"]", "x".repeat(2_000_000))).unwrap(),
            appended: 0,
            lines_dropped: 0,
            stream: None,
        };
        expect_internal(
            written(DaemonMessage::PanelResult(big)),
            "the result",
            RequestId(10),
        );
    }

    #[test]
    fn write_one_names_the_request_of_an_oversize_execution_manifest() {
        let big = ExecutionManifest {
            request: RequestId(11),
            space: "/s".to_string(),
            panel: "p".to_string(),
            manifest_hash: "h".to_string(),
            approved: false,
            manifest: "x".repeat(2_000_000),
            params: Vec::new(),
            unapproved_settings: Vec::new(),
            also: Vec::new(),
            every_space: false,
        };
        expect_internal(
            written(DaemonMessage::ExecutionManifest(big)),
            "the execution manifest",
            RequestId(11),
        );
    }
}

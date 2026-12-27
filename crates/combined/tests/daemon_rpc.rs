#![cfg(feature = "test-support")]
//! The daemon's server in this process, over a real Unix socket and the fake backend: binding,
//! the flush cadence, the first-frame rule, and the terminal list.

mod common;
mod daemon_support;

use std::fs;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use combine_protocol::{
    AgentKind, AgentState as WireState, AttachmentId, ClientMessage, Cursor, DaemonMessage,
    ErrorCode, Hello, HostId, RequestId, TermId, TerminalInfo, TerminalState, Terminals,
    WatchTerminals, MAX_FRAME_LEN, PROTOCOL_VERSION,
};
use combined::adapters::fs::data_dir::DataDir;
use combined::model::{
    json_len, AgentKind as ModelKind, AgentState, AgentStatus, Millis, SpawnSpec, TermEvent,
    TermGroup, TermInfo, APP_MAX_BYTES, MSG_MAX_BYTES, STATUS_TITLE_MAX_BYTES,
    TERMINAL_TITLE_MAX_BYTES, WORD_MAX_BYTES,
};
use combined::ports::{
    AttachOptions, Attachment, BackendResult, Capabilities, PromptOutcome, TerminalBackend,
};
use combined::rpc::connect::relay_input;
use combined::rpc::flush::{FlushAt, FlushSchedule};
use combined::rpc::socket::{bind, BindError};
use combined::rpc::{ServeOptions, ServerHandle, ServerStats};
use combined::testing::{FakeBackend, FakeConfig, FakeControl, ANSWER_WAIT};
use common::{request_options, spawn_spec};
use daemon_support::{
    connect_and_never_read, fake_server, wait_until, work_dir, DaemonPaths, ShortTempDir,
    WireClient, BEFORE_HANDSHAKE_TIMEOUT, BEFORE_WRITE_TIMEOUT,
};
use futures::executor::block_on;
use futures::stream::BoxStream;

const HOST: &str = "5b0c1f3e-6a3d-4c52-9d0e-2f7a1b8c4d90";

// ---- binding ----

fn mode(path: &std::path::Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn bind_creates_a_0600_socket_in_a_0700_directory() {
    let scratch = ShortTempDir::new();
    let dir = scratch.path().join("run");
    let path = dir.join("combined.sock");
    let bound = bind(&path).unwrap();
    assert_eq!(mode(&dir), 0o700);
    assert_eq!(mode(&path), 0o600);
    assert!(fs::metadata(&path).unwrap().file_type().is_socket());
    assert!(dir.join("combined.sock.lock").is_file());
    UnixStream::connect(&path).unwrap();
    drop(bound);
}

#[test]
fn bind_replaces_a_stale_socket() {
    let scratch = ShortTempDir::new();
    let path = scratch.sock("s.sock");
    drop(bind(&path).unwrap());
    assert!(fs::metadata(&path).unwrap().file_type().is_socket());
    assert!(UnixStream::connect(&path).is_err());

    let again = bind(&path).unwrap();
    UnixStream::connect(&path).unwrap();
    drop(again);
}

#[test]
fn one_socket_path_with_two_data_dirs_refuses_the_second_bind() {
    let scratch = ShortTempDir::new();
    let _a = DataDir::open(&scratch.path().join("a")).unwrap();
    let _b = DataDir::open(&scratch.path().join("b")).unwrap();
    let path = scratch.sock("shared.sock");

    let first = bind(&path).unwrap();
    let second = bind(&path);
    assert!(matches!(second, Err(BindError::InUse { .. })), "{second:?}");

    first.listener.set_nonblocking(false).unwrap();
    let client = UnixStream::connect(&path).unwrap();
    first.listener.accept().unwrap();
    drop(client);
    assert!(fs::metadata(&path).unwrap().file_type().is_socket());
    assert_eq!(mode(&path), 0o600);
}

#[test]
fn bind_refuses_a_second_bind_while_the_lock_is_held_and_nothing_listens() {
    let scratch = ShortTempDir::new();
    let path = scratch.sock("locked.sock");
    let first = bind(&path).unwrap();
    drop(first.listener);
    assert!(UnixStream::connect(&path).is_err());

    let second = bind(&path);
    assert!(matches!(second, Err(BindError::InUse { .. })), "{second:?}");
    assert!(fs::symlink_metadata(&path).unwrap().file_type().is_socket());
    // `first` still holds its lock here: only the listener was moved out of it.
}

#[test]
fn bind_refuses_a_live_listener_without_the_lock() {
    let scratch = ShortTempDir::new();
    let path = scratch.sock("foreign.sock");
    let foreign = UnixListener::bind(&path).unwrap();

    let result = bind(&path);
    assert!(matches!(result, Err(BindError::InUse { .. })), "{result:?}");
    assert_eq!(result.unwrap_err().exit_code(), 2);
    UnixStream::connect(&path).unwrap();
    drop(foreign);
}

#[test]
fn bind_refuses_a_path_that_is_not_a_socket() {
    let scratch = ShortTempDir::new();
    let path = scratch.sock("plain");
    fs::write(&path, b"keep me").unwrap();

    let result = bind(&path);
    assert!(
        matches!(result, Err(BindError::NotASocket { .. })),
        "{result:?}"
    );
    assert_eq!(fs::read(&path).unwrap(), b"keep me");
}

#[test]
fn bind_refuses_a_directory_open_to_others() {
    let scratch = ShortTempDir::new();
    let dir = scratch.path().join("open");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();

    let result = bind(&dir.join("s.sock"));
    assert!(
        matches!(result, Err(BindError::DirectoryOpen { .. })),
        "{result:?}"
    );
    assert!(!dir.join("s.sock").exists());
}

#[test]
fn bind_refuses_a_path_over_103_bytes() {
    let scratch = ShortTempDir::new();
    let path = scratch.path().join("x".repeat(100)).join("s.sock");
    assert!(path.as_os_str().len() > 103);

    let result = bind(&path);
    assert!(
        matches!(result, Err(BindError::TooLong { .. })),
        "{result:?}"
    );
    assert!(!scratch.path().join("x".repeat(100)).exists());
}

// ---- flush schedule ----

#[test]
fn flush_schedule_flushes_at_once_after_an_idle_frame() {
    let mut schedule = FlushSchedule::new(Duration::from_millis(16));
    assert_eq!(schedule.request(Millis(5)), FlushAt::Now);
    schedule.flushed(Millis(5));
    assert_eq!(schedule.request(Millis(21)), FlushAt::Now);
    assert_eq!(schedule.request(Millis(10_000)), FlushAt::Now);
}

#[test]
fn flush_schedule_waits_out_the_interval_while_busy() {
    let mut schedule = FlushSchedule::new(Duration::from_millis(16));
    schedule.flushed(Millis(100));
    assert_eq!(schedule.request(Millis(100)), FlushAt::At(Millis(116)));
    assert_eq!(schedule.request(Millis(105)), FlushAt::At(Millis(116)));
    assert_eq!(schedule.request(Millis(116)), FlushAt::Now);
}

#[test]
fn flush_schedule_refuses_an_early_timer() {
    let mut schedule = FlushSchedule::new(Duration::from_millis(16));
    schedule.flushed(Millis(100));
    assert_eq!(schedule.request(Millis(115)), FlushAt::At(Millis(116)));
    assert_eq!(schedule.request(Millis(116)), FlushAt::Now);
}

#[test]
fn flush_schedule_spaces_continuous_flushes_16ms_apart() {
    let mut schedule = FlushSchedule::new(Duration::from_millis(16));
    let mut now = Millis(0);
    let mut passes = Vec::new();
    while passes.len() < 20 {
        match schedule.request(now) {
            FlushAt::Now => {
                schedule.flushed(now);
                passes.push(now.0);
                now = Millis(now.0 + 1);
            }
            FlushAt::At(at) => now = at,
        }
    }
    for pair in passes.windows(2) {
        assert!(pair[1] - pair[0] >= 16, "{passes:?}");
    }
    assert_eq!(passes[1] - passes[0], 16);
}

// ---- running server ----

struct Env {
    server: ServerHandle,
    backend: Arc<FakeBackend>,
    control: FakeControl,
    socket: PathBuf,
    work: PathBuf,
    scratch: ShortTempDir,
}

impl Env {
    fn new() -> Env {
        Env::with(ServeOptions::default())
    }

    fn with(options: ServeOptions) -> Env {
        Env::with_config(FakeConfig::default(), options)
    }

    fn with_config(config: FakeConfig, options: ServeOptions) -> Env {
        let scratch = ShortTempDir::new();
        let (backend, control) = FakeBackend::new(config);
        let server = fake_server(&scratch, "d", Arc::clone(&backend), HOST, options);
        Env {
            server,
            backend,
            control,
            socket: DaemonPaths::in_scratch(&scratch, "d").socket,
            work: work_dir(&scratch),
            scratch,
        }
    }

    fn stats(&self) -> Arc<ServerStats> {
        self.server.stats()
    }

    fn spawn_terminal(&self) -> TermId {
        let spec = spawn_spec(self.work.to_str().unwrap(), 80, 24);
        block_on(combined::ports::TerminalBackend::spawn(
            &*self.backend,
            spec,
        ))
        .unwrap()
    }

    fn client(&self) -> WireClient {
        WireClient::open(&self.socket).0
    }

    fn wait_connections(&self, count: usize) {
        self.wait_connections_within(count, ANSWER_WAIT);
    }

    /// [`Env::wait_connections`] with its own bound.
    fn wait_connections_within(&self, count: usize, bound: Duration) {
        let stats = self.stats();
        assert!(
            wait_until(bound, || stats.connections() == count),
            "connections() is {}, expected {count}",
            stats.connections()
        );
    }

    /// Waits, through a probe client of its own, until the daemon's terminal list is what
    /// `done` looks for. The daemon learns of the fake's changes from the backend's watch,
    /// apart from the socket, so a client that connects right after a change can be answered
    /// before the daemon has it. A test that asserts on the first answer to a watch waits here
    /// first: every later answer is built from a list that already holds the change.
    fn wait_listed(&self, what: &str, done: impl Fn(&Terminals) -> bool) {
        self.wait_message(
            what,
            |message| matches!(message, DaemonMessage::Terminals(terminals) if done(terminals)),
        );
    }

    /// Like [`Env::wait_listed`], but `done` sees every message the probe gets, errors included.
    fn wait_message(&self, what: &str, done: impl Fn(&DaemonMessage) -> bool) {
        let mut probe = self.client();
        watch(&mut probe, 1);
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                panic!("the daemon never listed {what} within {ANSWER_WAIT:?}");
            };
            match probe.recv_within(left) {
                Some(message) if done(&message) => return,
                Some(_) => {}
                None => panic!("the daemon never listed {what} within {ANSWER_WAIT:?}"),
            }
        }
    }
}

fn frame(kind: u8, payload: &[u8]) -> Vec<u8> {
    let mut bytes = u32::try_from(payload.len() + 1)
        .unwrap()
        .to_be_bytes()
        .to_vec();
    bytes.push(kind);
    bytes.extend_from_slice(payload);
    bytes
}

fn watch_frame(request: u64) -> Vec<u8> {
    frame(
        1,
        format!(r#"{{"type":"watch_terminals","request":{request}}}"#).as_bytes(),
    )
}

/// Attaches and returns the attachment, with everything up to and including `started` read.
fn attach(client: &mut WireClient, term: &TermId) -> (AttachmentId, Vec<DaemonMessage>) {
    client.send(&ClientMessage::Attach(combine_protocol::Attach {
        request: RequestId(1),
        terminal: term.clone(),
        options: request_options(80, 24, false),
        instance: None,
    }));
    let mut seen = Vec::new();
    loop {
        let message = client.recv();
        let done = matches!(message, DaemonMessage::Started(_));
        seen.push(message);
        if done {
            break;
        }
    }
    let attachment = seen
        .iter()
        .find_map(|message| match message {
            DaemonMessage::Attached(attached) => Some(attached.attachment),
            _ => None,
        })
        .unwrap();
    (attachment, seen)
}

/// Reads until the bytes of `attachment`'s data end with `tail`, acking each event.
fn read_until_tail(
    client: &mut WireClient,
    attachment: AttachmentId,
    tail: &[u8],
) -> (Vec<u8>, Vec<Cursor>) {
    let mut bytes = Vec::new();
    let mut cursors = Vec::new();
    while !bytes.ends_with(tail) {
        let message = client.recv();
        if let Some(cursor) = message.cursor().filter(|c| c.attachment == attachment) {
            cursors.push(cursor);
            if let DaemonMessage::Data(data) = &message {
                bytes.extend_from_slice(&data.bytes);
            }
            client.ack(cursor);
        }
    }
    (bytes, cursors)
}

fn next_terminals(client: &WireClient) -> Terminals {
    loop {
        if let DaemonMessage::Terminals(terminals) = client.recv() {
            return terminals;
        }
    }
}

// ---- AC6: ordering and cadence ----

#[test]
fn flushes_are_never_closer_than_16ms_under_continuous_output() {
    let env = Env::new();
    let term = env.spawn_terminal();
    let mut client = env.client();
    let (attachment, _) = attach(&mut client, &term);
    let stats = env.stats();
    let flushes_before = stats.flushes();

    let control = env.control.clone();
    let emit_term = term.clone();
    let start = Instant::now();
    let emitter = thread::spawn(move || {
        for _ in 0..240 {
            control.emit(&emit_term, &[b'x'; 512]);
            thread::sleep(Duration::from_millis(2));
        }
        control.emit(&emit_term, b"END");
    });
    let (bytes, _) = read_until_tail(&mut client, attachment, b"END");
    emitter.join().unwrap();
    let elapsed_ms = u64::try_from(start.elapsed().as_millis()).unwrap();

    assert!(bytes.len() >= 240 * 512);
    assert!(
        stats.min_flush_gap() >= Some(16),
        "min gap {:?}",
        stats.min_flush_gap()
    );
    let flushes = stats.flushes() - flushes_before;
    assert!(
        flushes >= 2.max(elapsed_ms / 160),
        "{flushes} flushes in {elapsed_ms} ms"
    );
}

#[test]
fn control_messages_precede_stream_messages_in_a_flush() {
    let env = Env::new();
    let term = env.spawn_terminal();
    let mut client = env.client();
    let (_, seen) = attach(&mut client, &term);

    let position = |name: &str| seen.iter().position(|m| m.type_name() == name).unwrap();
    assert!(position("attached") < position("ownership"));
    assert!(position("ownership") < position("started"));
}

#[test]
fn two_attachments_on_one_connection_keep_their_order() {
    let env = Env::new();
    let (first, second) = (env.spawn_terminal(), env.spawn_terminal());
    let mut client = env.client();
    let (a, _) = attach(&mut client, &first);
    let (b, _) = attach(&mut client, &second);

    for n in 0..20 {
        env.control.emit(&first, format!("a{n:02}.").as_bytes());
        env.control.emit(&second, format!("b{n:02}.").as_bytes());
    }
    let expected = |letter: char| {
        (0..20)
            .map(|n| format!("{letter}{n:02}."))
            .collect::<String>()
    };
    let mut seen: [(Vec<u8>, Vec<Cursor>); 2] = Default::default();
    let tails = [expected('a'), expected('b')];
    let deadline = Instant::now() + ANSWER_WAIT;
    while seen
        .iter()
        .zip(&tails)
        .any(|((bytes, _), tail)| !bytes.ends_with(tail.as_bytes()))
    {
        assert!(Instant::now() < deadline, "output did not arrive");
        let Some(message) = client.recv_within(Duration::from_millis(100)) else {
            continue;
        };
        let Some(cursor) = message.cursor() else {
            continue;
        };
        let slot = usize::from(cursor.attachment == b);
        assert!(cursor.attachment == a || cursor.attachment == b);
        seen[slot].1.push(cursor);
        if let DaemonMessage::Data(data) = &message {
            seen[slot].0.extend_from_slice(&data.bytes);
        }
        client.ack(cursor);
    }
    for (_, cursors) in &seen {
        assert!(cursors.windows(2).all(|pair| pair[0].seq < pair[1].seq));
    }
}

// ---- AC11: the first frame and what follows ----

fn expect_error(client: &WireClient, code: ErrorCode) -> String {
    match client.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, code, "{}", error.message);
            error.message
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

fn first_frame_gets_malformed_then_close(bytes: &[u8], half_close: bool) -> String {
    let env = Env::new();
    let mut client = WireClient::connect(&env.socket);
    client.send_bytes(bytes);
    if half_close {
        client.shutdown_write();
    }
    let message = expect_error(&client, ErrorCode::Malformed);
    client.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    env.wait_connections(0);
    message
}

#[test]
fn undecodable_first_frame_gets_malformed_then_close() {
    let message = first_frame_gets_malformed_then_close(&frame(1, b"not json"), false);
    assert!(message.starts_with("malformed frame: "), "{message}");
}

#[test]
fn unknown_kind_first_frame_gets_malformed_then_close() {
    let message = first_frame_gets_malformed_then_close(&frame(9, b"x"), false);
    assert!(message.contains("unknown frame kind 9"), "{message}");
}

#[test]
fn oversized_first_frame_gets_malformed_then_close() {
    let header = (MAX_FRAME_LEN + 1).to_be_bytes();
    let message = first_frame_gets_malformed_then_close(&header, false);
    assert!(message.starts_with("malformed frame: "), "{message}");
}

#[test]
fn truncated_first_frame_gets_malformed_then_close() {
    let mut bytes = 10u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"\x01{\"");
    let message = first_frame_gets_malformed_then_close(&bytes, true);
    assert!(
        message.starts_with("malformed frame: truncated frame"),
        "{message}"
    );
}

#[test]
fn non_hello_first_message_gets_invalid_request_then_close() {
    let env = Env::new();
    let mut client = WireClient::connect(&env.socket);
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    let message = expect_error(&client, ErrorCode::InvalidRequest);
    assert_eq!(message, "expected hello, got watch_terminals");
    client.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    env.wait_connections(0);
}

#[test]
fn undecodable_frame_after_handshake_gets_malformed_then_close() {
    let env = Env::new();
    let mut client = env.client();
    env.wait_connections(1);
    client.send_bytes(&frame(1, b"not json"));
    let message = expect_error(&client, ErrorCode::Malformed);
    assert!(message.starts_with("malformed frame: "), "{message}");
    client.expect_closed();
    env.wait_connections(0);
}

#[test]
fn truncated_frame_after_handshake_gets_malformed_then_close() {
    let env = Env::new();
    let mut client = env.client();
    let mut bytes = 10u32.to_be_bytes().to_vec();
    bytes.extend_from_slice(b"\x01{\"");
    client.send_bytes(&bytes);
    client.shutdown_write();
    let message = expect_error(&client, ErrorCode::Malformed);
    assert!(
        message.starts_with("malformed frame: truncated frame"),
        "{message}"
    );
    client.expect_closed();
    env.wait_connections(0);
}

#[test]
fn handshake_timeout_closes_a_silent_connection() {
    // Long enough that a loaded machine still sees the connection counted before the deadline
    // closes it, and well inside `expect_closed`'s 5 s wait.
    let env = Env::with(ServeOptions {
        handshake_timeout: Duration::from_millis(1_500),
        ..ServeOptions::default()
    });
    let client = WireClient::connect(&env.socket);
    env.wait_connections(1);
    client.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    env.wait_connections(0);
}

#[test]
fn handshake_deadline_is_absolute_not_per_read() {
    let env = Env::with(ServeOptions {
        handshake_timeout: Duration::from_millis(500),
        ..ServeOptions::default()
    });
    let mut client = WireClient::connect(&env.socket);
    let hello = combine_protocol::WireMessage::encode(&ClientMessage::Hello(Hello {
        protocol_version: PROTOCOL_VERSION,
    }))
    .unwrap();
    let start = Instant::now();
    let mut closed_after = None;
    // One byte every 80 ms never leaves a read idle for 500 ms, yet the whole hello would take
    // longer than the deadline.
    for byte in &hello[..16] {
        if client.try_send_bytes(&[*byte]).is_err() {
            closed_after = Some(start.elapsed());
            break;
        }
        thread::sleep(Duration::from_millis(80));
    }
    let closed_after = closed_after.expect("the daemon kept reading a hello past its deadline");
    assert!(
        closed_after < Duration::from_millis(900),
        "closed after {closed_after:?}"
    );
    client.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    env.wait_connections(0);
}

#[test]
fn client_eof_disconnects_and_keeps_attachments_for_resume() {
    let env = Env::new();
    let term = env.spawn_terminal();
    let mut client = env.client();
    let (attachment, _) = attach(&mut client, &term);
    env.control.emit(&term, b"one");
    let (_, cursors) = read_until_tail(&mut client, attachment, b"one");
    let last = *cursors.last().unwrap();
    drop(client);
    env.wait_connections(0);

    env.control.emit(&term, b"two");
    let mut second = env.client();
    second.send(&ClientMessage::Resume(combine_protocol::Resume {
        request: RequestId(2),
        cursor: last,
        instance: None,
    }));
    loop {
        match second.recv() {
            DaemonMessage::Resumed(resumed) => {
                assert_eq!(resumed.attachment, attachment);
                break;
            }
            DaemonMessage::Terminals(_) => {}
            other => panic!("expected resumed, got {other:?}"),
        }
    }
    let (bytes, _) = read_until_tail(&mut second, attachment, b"two");
    assert_eq!(bytes, b"two");
}

#[test]
fn connections_over_the_limit_are_closed() {
    let env = Env::with(ServeOptions {
        max_connections: 2,
        ..ServeOptions::default()
    });
    let mut first = env.client();
    let second = env.client();
    env.wait_connections(2);

    let third = WireClient::connect(&env.socket);
    third.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    assert_eq!(env.stats().connections(), 2);

    first.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(1),
    }));
    assert_eq!(next_terminals(&first).request, Some(RequestId(1)));
    drop(second);
    env.wait_connections(1);
}

#[test]
fn a_closing_connection_still_counts_toward_the_limit_until_its_writer_is_done() {
    const WRITE_TIMEOUT: Duration = Duration::from_secs(3);
    let env = Env::with(ServeOptions {
        max_connections: 1,
        write_timeout: WRITE_TIMEOUT,
        ..ServeOptions::default()
    });
    let mut spec = spawn_spec(env.work.to_str().unwrap(), 80, 24);
    spec.argv.push("x".repeat(512 * 1024));
    block_on(combined::ports::TerminalBackend::spawn(&*env.backend, spec)).unwrap();

    let mut first = connect_and_never_read(&env.socket);
    env.wait_connections(1);
    std::io::Write::write_all(&mut first, &watch_frame(1)).unwrap();
    thread::sleep(Duration::from_millis(200));
    let malformed_at = Instant::now();
    std::io::Write::write_all(&mut first, &frame(1, b"not json")).unwrap();
    thread::sleep(Duration::from_millis(200));

    // The writer is stuck on the unread snapshot, so the connection is still closing and
    // still holds the only slot: every newcomer is refused without a byte.
    let mut refused = 0;
    while malformed_at.elapsed() < WRITE_TIMEOUT / 2 {
        assert_eq!(env.stats().connections(), 1);
        WireClient::connect(&env.socket).expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
        refused += 1;
    }
    assert!(refused >= 1);

    env.wait_connections(0);
    let (_admitted, welcome) = WireClient::open(&env.socket);
    assert_eq!(welcome.host_id, HostId(HOST.to_string()));
}

#[test]
fn removed_connection_is_counted_once_and_its_queued_messages_are_dropped() {
    let env = Env::with(ServeOptions {
        flush_interval: Duration::from_secs(10),
        ..ServeOptions::default()
    });
    let term = env.spawn_terminal();
    let mut stream = connect_and_never_read(&env.socket);
    env.wait_connections(1);

    let mut burst: Vec<u8> = (1..=40).flat_map(watch_frame).collect();
    let attach = ClientMessage::Attach(combine_protocol::Attach {
        request: RequestId(99),
        terminal: term.clone(),
        options: request_options(80, 24, false),
        instance: None,
    });
    burst.extend(combine_protocol::WireMessage::encode(&attach).unwrap());
    std::io::Write::write_all(&mut stream, &burst).unwrap();

    env.wait_connections_within(0, BEFORE_WRITE_TIMEOUT);
    let (_fresh, welcome) = WireClient::open(&env.socket);
    assert_eq!(welcome.host_id, HostId(HOST.to_string()));
    env.wait_connections(1);
    thread::sleep(Duration::from_millis(300));
    assert_eq!(env.stats().connections(), 1);
    assert!(env.control.attachments(&term).is_empty());
}

// ---- AC12: serving ----

#[test]
fn welcome_carries_the_host_id() {
    let env = Env::new();
    let (_client, welcome) = WireClient::open(&env.socket);
    assert_eq!(welcome.host_id, HostId(HOST.to_string()));
    assert_eq!(welcome.protocol_version, PROTOCOL_VERSION);
}

#[test]
fn v1_hello_gets_version_mismatch_then_close() {
    let env = Env::new();
    let mut client = WireClient::connect(&env.socket);
    client.send(&ClientMessage::Hello(Hello {
        protocol_version: 1,
    }));
    let message = expect_error(&client, ErrorCode::VersionMismatch);
    assert_eq!(
        message,
        format!("protocol version mismatch: client 1, daemon {PROTOCOL_VERSION}")
    );
    client.expect_closed_within(BEFORE_HANDSHAKE_TIMEOUT);
    env.wait_connections(0);
}

#[test]
fn watch_terminals_answers_with_a_snapshot() {
    let env = Env::new();
    let term = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(7),
    }));

    let snapshot = next_terminals(&client);
    assert_eq!(snapshot.request, Some(RequestId(7)));
    assert_eq!(snapshot.terminals.len(), 1);
    assert_eq!(snapshot.terminals[0].id, term);
    assert_eq!(snapshot.terminals[0].state, TerminalState::Running);
    assert_eq!(snapshot.spaces.len(), 1);
    assert_eq!(snapshot.spaces[0].id, env.work.to_str().unwrap());
    assert_eq!(snapshot.spaces[0].terminals, vec![term]);
}

#[test]
fn terminal_changes_push_a_new_snapshot() {
    let env = Env::new();
    let first = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(7),
    }));
    assert_eq!(next_terminals(&client).terminals.len(), 1);

    let until = |client: &WireClient, done: &dyn Fn(&Terminals) -> bool| loop {
        let snapshot = next_terminals(client);
        assert_eq!(snapshot.request, None);
        if done(&snapshot) {
            return snapshot;
        }
    };

    let second = env.spawn_terminal();
    let snapshot = until(&client, &|t| t.terminals.len() == 2);
    assert!(snapshot.terminals.iter().any(|info| info.id == second));

    let moved = env.scratch.path().join("elsewhere");
    env.control.set_cwd(&first, moved.to_str().unwrap());
    let snapshot = until(&client, &|t| {
        t.terminals
            .iter()
            .any(|info| info.id == first && info.cwd == moved.to_str().unwrap())
    });
    assert_eq!(snapshot.terminals.len(), 2);

    env.control.exit(&first, Some(0));
    let snapshot = until(&client, &|t| {
        t.terminals
            .iter()
            .any(|info| info.id == first && info.state == TerminalState::Exited)
    });
    let info = snapshot.terminals.iter().find(|i| i.id == first).unwrap();
    assert_eq!(info.exit_code, Some(0));
}

/// Grouped terminals (herdr's tabs, as the adapter reads them): the daemon puts a group in the
/// folder its terminals work in now, and names the space and the terminals from the group, on
/// the wire, as a `cd` moves them.
#[test]
fn herdr_tabs_follow_their_space_and_carry_its_names() {
    let env = Env::new();
    let first = env.spawn_terminal();
    let second = env.spawn_terminal();
    let elsewhere = env.scratch.path().join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    let elsewhere = elsewhere.to_str().unwrap().to_string();
    let tab = |name: &str| {
        Some(TermGroup {
            key: "sp1".to_string(),
            space_name: Some("app".to_string()),
            tab_name: Some(name.to_string()),
        })
    };
    env.control.set_group(&first, tab("claude"));
    env.control.set_group(&second, tab("OpenCode"));
    let names = |snapshot: &Terminals| -> Vec<String> {
        snapshot.terminals.iter().map(|t| t.name.clone()).collect()
    };
    env.wait_listed("the tab names", |t| names(t) == ["claude", "OpenCode"]);
    let mut client = env.client();
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(7),
    }));
    let snapshot = next_terminals(&client);
    assert_eq!(snapshot.request, Some(RequestId(7)));
    assert_eq!(names(&snapshot), ["claude", "OpenCode"]);
    assert_eq!(snapshot.spaces.len(), 1);
    assert_eq!(snapshot.spaces[0].id, env.work.to_str().unwrap());
    assert_eq!(snapshot.spaces[0].name, "app");

    env.control.set_foreground_cwd(&first, Some(&elsewhere));
    env.control.set_foreground_cwd(&second, Some(&elsewhere));
    let snapshot = loop {
        let snapshot = next_terminals(&client);
        if snapshot.spaces.iter().any(|space| space.id == elsewhere) {
            break snapshot;
        }
    };
    assert_eq!(snapshot.spaces.len(), 1);
    assert_eq!(snapshot.spaces[0].name, "app");
    assert_eq!(snapshot.spaces[0].terminals, vec![first, second]);
}

#[test]
fn unread_watch_answers_over_the_bound_disconnect() {
    let env = Env::new();
    let mut spec = spawn_spec(env.work.to_str().unwrap(), 80, 24);
    spec.argv.push("x".repeat(4096));
    block_on(combined::ports::TerminalBackend::spawn(&*env.backend, spec)).unwrap();

    let mut stream = connect_and_never_read(&env.socket);
    env.wait_connections(1);
    let burst: Vec<u8> = (1..=64).flat_map(watch_frame).collect();
    std::io::Write::write_all(&mut stream, &burst).unwrap();

    env.wait_connections_within(0, BEFORE_WRITE_TIMEOUT);
}

#[test]
fn a_client_that_never_reads_is_closed_by_the_write_timeout() {
    let env = Env::with(ServeOptions {
        write_timeout: Duration::from_millis(200),
        ..ServeOptions::default()
    });
    let mut spec = spawn_spec(env.work.to_str().unwrap(), 80, 24);
    spec.argv.push("x".repeat(200 * 1024));
    block_on(combined::ports::TerminalBackend::spawn(&*env.backend, spec)).unwrap();

    let mut stream = connect_and_never_read(&env.socket);
    env.wait_connections(1);
    // Twelve answers, spread over many flushes: under the bound of 16 unflushed answers, so
    // only the write timeout can end the connection.
    for request in 1..=12 {
        if std::io::Write::write_all(&mut stream, &watch_frame(request)).is_err() {
            break; // the daemon has already closed the connection
        }
        thread::sleep(Duration::from_millis(30));
    }
    env.wait_connections(0);
}

#[test]
fn relaying_input_half_closes_at_eof_and_reports_a_read_error() {
    struct Failing;
    impl std::io::Read for Failing {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(std::io::Error::other("stdin failed"))
        }
    }

    let (mut near, mut far) = UnixStream::pair().unwrap();
    relay_input(&mut &b"frame"[..], &mut near).unwrap();
    let mut received = Vec::new();
    std::io::Read::read_to_end(&mut far, &mut received).unwrap();
    assert_eq!(received, b"frame");

    let (mut near, far) = UnixStream::pair().unwrap();
    let error = relay_input(&mut Failing, &mut near).unwrap_err();
    assert_eq!(error.to_string(), "stdin failed");
    far.set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let mut byte = [0; 1];
    let still_open = std::io::Read::read(&mut &far, &mut byte).unwrap_err();
    assert!(matches!(
        still_open.kind(),
        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
    ));
}

#[test]
fn oversized_snapshot_becomes_an_internal_error() {
    let env = Env::new();
    let mut spec = spawn_spec(env.work.to_str().unwrap(), 80, 24);
    spec.argv.push("x".repeat(MAX_FRAME_LEN as usize));
    block_on(combined::ports::TerminalBackend::spawn(&*env.backend, spec)).unwrap();
    env.wait_message("the oversized terminal", |message| {
        matches!(message, DaemonMessage::Error(error) if error.code == ErrorCode::Internal)
    });

    let mut client = env.client();
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(3),
    }));
    match client.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::Internal);
            assert_eq!(error.message, "the terminal list is larger than one frame");
            assert_eq!(error.request, Some(RequestId(3)));
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

// ---- agent status on the wire ----

/// A latency allowance for "arrives within the bound": the 250 ms bound plus scheduling.
const ARRIVES: Duration = Duration::from_millis(750);

fn agent_config() -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config
}

fn status(state: AgentState) -> AgentStatus {
    AgentStatus::new(state)
}

fn progress(value: u8) -> AgentStatus {
    AgentStatus {
        progress: Some(value),
        ..status(AgentState::Working)
    }
}

fn watch(client: &mut WireClient, request: u64) {
    client.send(&ClientMessage::WatchTerminals(WatchTerminals {
        request: RequestId(request),
    }));
}

/// The next `terminals` message and the instant it arrived, within `wait`.
fn terminals_timed(client: &WireClient, wait: Duration) -> Option<(Instant, Terminals)> {
    let end = Instant::now() + wait;
    loop {
        let left = end.checked_duration_since(Instant::now())?;
        if let (at, DaemonMessage::Terminals(terminals)) = client.recv_timed(left)? {
            return Some((at, terminals));
        }
    }
}

fn first_agent(terminals: &Terminals) -> Option<&combine_protocol::AgentInfo> {
    terminals.terminals[0].agent.as_ref()
}

#[test]
fn scripted_agent_states_reach_a_watching_client_within_the_bound() {
    let env = Env::with_config(agent_config(), ServeOptions::default());
    let term = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    watch(&mut client, 7);
    assert!(first_agent(&next_terminals(&client)).is_none());

    let blocked = AgentStatus {
        kind: Some(ModelKind::Permission),
        ..status(AgentState::Blocked)
    };
    let script = [
        (status(AgentState::Working), WireState::Working, None),
        (blocked, WireState::Blocked, Some(AgentKind::Permission)),
        (status(AgentState::Done), WireState::Done, None),
    ];
    for (agent, state, kind) in script {
        let scripted = Instant::now();
        env.control.set_agent(&term, Some(agent));
        let (arrived, terminals) =
            terminals_timed(&client, ANSWER_WAIT).expect("no terminals message arrived");
        let info = first_agent(&terminals).expect("no agent listed");
        assert_eq!(info.state, state);
        assert_eq!(info.kind, kind);
        assert_eq!(terminals.request, None);
        let late = arrived.saturating_duration_since(scripted);
        assert!(
            late <= ARRIVES,
            "{state:?} arrived {late:?} after it was scripted"
        );
    }
}

#[test]
fn status_only_changes_push_at_most_once_per_250_ms() {
    let env = Env::with_config(agent_config(), ServeOptions::default());
    let term = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    watch(&mut client, 7);
    next_terminals(&client);

    let first = Instant::now();
    for value in 1..=60 {
        env.control.set_agent(&term, Some(progress(value)));
        thread::sleep(Duration::from_millis(10));
    }
    let last = Instant::now();

    let mut count = 0u128;
    let mut final_value = None;
    while final_value != Some(60) {
        let (_, terminals) =
            terminals_timed(&client, Duration::from_secs(2)).expect("progress 60 never arrived");
        count += 1;
        final_value = first_agent(&terminals).and_then(|agent| agent.progress);
    }
    let span = last.duration_since(first).as_millis();
    let bound = span.div_ceil(250) + 2;
    assert!(
        count <= bound,
        "{count} pushes for a span of {span} ms; at most {bound} are allowed"
    );
    assert!(
        client.recv_within(Duration::from_millis(600)).is_none(),
        "a push followed the one carrying the final value"
    );

    let scripted = Instant::now();
    let blocked = AgentStatus {
        kind: Some(ModelKind::Permission),
        ..status(AgentState::Blocked)
    };
    env.control.set_agent(&term, Some(blocked));
    let (arrived, terminals) = terminals_timed(&client, ANSWER_WAIT).expect("no push for blocked");
    assert_eq!(first_agent(&terminals).unwrap().state, WireState::Blocked);
    let late = arrived.saturating_duration_since(scripted);
    assert!(
        late <= ARRIVES,
        "blocked arrived {late:?} after it was scripted"
    );
}

#[test]
fn status_only_changes_wait_and_other_pushes_go_at_once() {
    let env = Env::with_config(
        agent_config(),
        ServeOptions {
            status_push_interval: Duration::from_secs(2),
            ..ServeOptions::default()
        },
    );
    let term = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    watch(&mut client, 7);
    next_terminals(&client);

    env.control
        .set_agent(&term, Some(status(AgentState::Working)));
    assert!(
        terminals_timed(&client, Duration::from_millis(1000)).is_none(),
        "a status-only change was pushed inside the window"
    );
    let (_, terminals) =
        terminals_timed(&client, Duration::from_millis(2000)).expect("no push after the window");
    assert_eq!(first_agent(&terminals).unwrap().state, WireState::Working);

    let moved = env.scratch.path().join("elsewhere");
    let scripted = Instant::now();
    env.control.set_agent(
        &term,
        Some(AgentStatus {
            kind: Some(ModelKind::Question),
            ..status(AgentState::Blocked)
        }),
    );
    env.control.set_cwd(&term, moved.to_str().unwrap());
    let (arrived, terminals) = terminals_timed(&client, ANSWER_WAIT).expect("no push for the cwd");
    assert!(arrived.saturating_duration_since(scripted) <= ARRIVES);
    assert_eq!(terminals.terminals[0].cwd, moved.to_str().unwrap());
    assert_eq!(first_agent(&terminals).unwrap().state, WireState::Blocked);

    env.control
        .set_agent(&term, Some(status(AgentState::Error)));
    // Once the daemon has the error, time the answer to request 9 alone: the held-back
    // status-only push may arrive first, and it neither passes nor fails the check.
    env.wait_listed("the error status", |t| {
        first_agent(t).is_some_and(|agent| agent.state == WireState::Error)
    });
    let asked = Instant::now();
    watch(&mut client, 9);
    let (arrived, terminals) = loop {
        let left = (asked + ANSWER_WAIT)
            .checked_duration_since(Instant::now())
            .expect("no answer to request 9");
        let (arrived, terminals) = terminals_timed(&client, left).expect("no answer to request 9");
        if terminals.request == Some(RequestId(9)) {
            break (arrived, terminals);
        }
    };
    assert!(arrived.saturating_duration_since(asked) <= ARRIVES);
    assert_eq!(first_agent(&terminals).unwrap().state, WireState::Error);
}

/// The status-only push has its own timer: with housekeeping far off, the trailing push still
/// arrives on its deadline, not at the next housekeeping tick.
#[test]
fn a_status_only_push_arrives_on_its_own_deadline_without_housekeeping() {
    let env = Env::with_config(
        agent_config(),
        ServeOptions {
            status_push_interval: Duration::from_millis(300),
            housekeeping: Duration::from_secs(60),
            ..ServeOptions::default()
        },
    );
    let term = env.spawn_terminal();
    env.wait_listed("the terminal", |t| t.terminals.len() == 1);
    let mut client = env.client();
    watch(&mut client, 7);
    next_terminals(&client);

    let scripted = Instant::now();
    env.control
        .set_agent(&term, Some(status(AgentState::Working)));
    let (arrived, terminals) = terminals_timed(&client, Duration::from_secs(10))
        .expect("no status-only push without a housekeeping tick");
    assert!(
        arrived.saturating_duration_since(scripted) < Duration::from_secs(5),
        "the push waited for something other than its own deadline: {:?}",
        arrived.saturating_duration_since(scripted)
    );
    assert_eq!(first_agent(&terminals).unwrap().state, WireState::Working);
}

/// The fake behind a backend that says it has no agent status. The fake itself still reports it.
struct NoAgentState(Arc<FakeBackend>);

#[async_trait]
impl TerminalBackend for NoAgentState {
    fn id(&self) -> &'static str {
        self.0.id()
    }

    fn instance(&self) -> Option<String> {
        self.0.instance()
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            agent_state: false,
            ..self.0.capabilities()
        }
    }

    async fn list(&self) -> BackendResult<Vec<TermInfo>> {
        self.0.list().await
    }

    async fn watch(&self) -> BackendResult<BoxStream<'static, TermEvent>> {
        self.0.watch().await
    }

    async fn spawn(&self, spec: SpawnSpec) -> BackendResult<TermId> {
        self.0.spawn(spec).await
    }

    async fn attach(&self, id: &TermId, opts: AttachOptions) -> BackendResult<Box<dyn Attachment>> {
        self.0.attach(id, opts).await
    }

    async fn kill(&self, id: &TermId) -> BackendResult<()> {
        self.0.kill(id).await
    }

    async fn remove(&self, id: &TermId) -> BackendResult<()> {
        self.0.remove(id).await
    }

    async fn send_prompt(&self, id: &TermId, text: &str) -> BackendResult<PromptOutcome> {
        self.0.send_prompt(id, text).await
    }
}

#[test]
fn a_backend_without_agent_state_always_lists_agent_null() {
    let scratch = ShortTempDir::new();
    let (fake, control) = FakeBackend::new(agent_config());
    let work = work_dir(&scratch);
    let term = block_on(TerminalBackend::spawn(
        &*fake,
        spawn_spec(work.to_str().unwrap(), 80, 24),
    ))
    .unwrap();
    control.set_agent(&term, Some(status(AgentState::Blocked)));
    let _server = daemon_support::server_with_backend(
        &scratch,
        "d",
        Arc::new(NoAgentState(Arc::clone(&fake))),
        HOST,
        ServeOptions::default(),
    );
    let mut client = WireClient::open(&DaemonPaths::in_scratch(&scratch, "d").socket).0;
    watch(&mut client, 7);
    assert!(first_agent(&next_terminals(&client)).is_none());

    control.set_agent(&term, Some(status(AgentState::Working)));
    control.set_title(&term, Some("renamed".to_string()));
    let (_, terminals) = terminals_timed(&client, ANSWER_WAIT).expect("no push for the title");
    assert_eq!(terminals.terminals[0].title.as_deref(), Some("renamed"));
    assert!(first_agent(&terminals).is_none());
}

#[test]
fn worst_case_agent_text_fits_one_frame_up_to_the_bound() {
    let env = Env::with_config(agent_config(), ServeOptions::default());
    let control_text = "\u{1}".repeat(2048);
    let fill = |term: &TermId| {
        env.control.set_title(term, Some(control_text.clone()));
        env.control.set_agent(
            term,
            Some(AgentStatus {
                word: Some(control_text.clone()),
                kind: Some(ModelKind::Permission),
                progress: Some(100),
                msg: Some(control_text.clone()),
                title: Some(control_text.clone()),
                app: Some(control_text.clone()),
                turn: u64::MAX,
                changed_ms: Some(u64::MAX),
                ..status(AgentState::Unknown)
            }),
        );
    };
    let first = env.spawn_terminal();
    fill(&first);
    env.wait_listed("the filled terminal", |t| {
        t.terminals.len() == 1 && t.terminals[0].agent.is_some()
    });

    let mut probe = env.client();
    watch(&mut probe, 1);
    let entry = next_terminals(&probe).terminals[0].clone();
    drop(probe);
    let agent = entry.agent.clone().expect("the filled agent is listed");
    let text = |field: &Option<String>| field.as_deref().map(json_len).unwrap_or(0);
    assert!(text(&entry.title) <= TERMINAL_TITLE_MAX_BYTES);
    assert!(text(&agent.word) <= WORD_MAX_BYTES);
    assert!(text(&agent.msg) <= MSG_MAX_BYTES);
    assert!(text(&agent.title) <= STATUS_TITLE_MAX_BYTES);
    assert!(text(&agent.app) <= APP_MAX_BYTES);
    assert!(text(&agent.msg) > 0 && text(&entry.title) > 0);

    let encoded = |info: &TerminalInfo| serde_json::to_string(info).unwrap().len();
    let base_entry = TerminalInfo {
        title: None,
        agent: None,
        subscribed: None,
        prompt_refusal: None,
        ..entry.clone()
    };
    let base = encoded(&base_entry);
    let delta = encoded(&entry) - base;
    assert!(delta <= 2048, "an entry grew by {delta} bytes");

    let id = entry.id.0.len();
    let fits = (MAX_FRAME_LEN as usize - 4096) / (base + 2048 + id + 3);
    for _ in 1..fits {
        let term = env.spawn_terminal();
        fill(&term);
    }
    // The daemon learns of each change from the backend's watch, so ask until it has caught up.
    let mut client = env.client();
    let mut request = 10;
    let deadline = Instant::now() + ANSWER_WAIT;
    let answer = loop {
        request += 1;
        match answer_to(&mut client, request) {
            Ok(answer)
                if answer.terminals.len() == fits
                    && answer.terminals.iter().all(|info| info.agent.is_some()) =>
            {
                break answer
            }
            other => assert!(
                Instant::now() < deadline,
                "the list never filled: {other:?}"
            ),
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(answer.request, Some(RequestId(request)));

    let over = MAX_FRAME_LEN as usize / (encoded(&entry) + 1) + 10;
    for _ in fits..over {
        let term = env.spawn_terminal();
        fill(&term);
    }
    let message = loop {
        request += 1;
        match answer_to(&mut client, request) {
            Err(message) => break message,
            Ok(_) => assert!(
                Instant::now() < deadline,
                "the list never grew past a frame"
            ),
        }
        thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(message, "the terminal list is larger than one frame");
}

/// Asks to watch and reads until the answer to `request`: the list, or the error text.
fn answer_to(client: &mut WireClient, request: u64) -> Result<Terminals, String> {
    watch(client, request);
    loop {
        match client.recv() {
            DaemonMessage::Terminals(terminals)
                if terminals.request == Some(RequestId(request)) =>
            {
                return Ok(terminals)
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                assert_eq!(error.code, ErrorCode::Internal);
                return Err(error.message);
            }
            _ => {}
        }
    }
}

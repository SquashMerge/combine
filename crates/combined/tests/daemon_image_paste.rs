#![cfg(feature = "test-support")]
//! The client's `paste_image` on the running server (fake backend, in-memory stores): the upload
//! in image data frames, the ownership checks, the size checks, the one put, its answers and
//! its audit line. Waits are polls with a deadline.

mod daemon_support;
mod panel_support;

use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    AttachRequestOptions, AttachmentId, ClientMessage, DaemonMessage, Display, ErrorCode,
    ImageFormat, RequestId, RequestOwnership, TermId, MAX_IMAGE_CHUNK,
};
use combined::testing::{attach, FakeCall, FakeConfig, FakePutAnswer, WireClient, ANSWER_WAIT};
use panel_support::{PanelServer, PanelServerConfig};

const NOT_OWNER: &str = "only the terminal's input owner can paste an image; take input first";

fn start_with(config: FakeConfig) -> PanelServer {
    let server = PanelServer::start_with_backend(PanelServerConfig::default(), config);
    drop(WireClient::open(&server.socket));
    server
}

fn start() -> PanelServer {
    start_with(FakeConfig::default())
}

fn open(server: &PanelServer) -> WireClient {
    WireClient::open(&server.socket).0
}

fn take_input(client: &mut WireClient, attachment: AttachmentId) {
    client.send(&ClientMessage::RequestOwnership(RequestOwnership {
        attachment,
        if_vacant: None,
    }));
    loop {
        if let DaemonMessage::Ownership(ownership) = client.recv() {
            if ownership.owner == Some(attachment) {
                return;
            }
        }
    }
}

/// A client attached to `term` that owns its input.
fn owner_of(server: &PanelServer, term: &TermId) -> (WireClient, AttachmentId) {
    let mut client = open(server);
    let attachment = attach(&mut client, term);
    take_input(&mut client, attachment);
    (client, attachment)
}

/// A watch-only attachment on `term`.
fn watcher_of(server: &PanelServer, term: &TermId) -> (WireClient, AttachmentId) {
    let mut client = open(server);
    client.send(&ClientMessage::Attach(combine_protocol::Attach {
        request: RequestId(1),
        terminal: term.clone(),
        options: AttachRequestOptions {
            cols: 80,
            rows: 24,
            display: Display {
                foreground: "#d4d4d4".to_string(),
                background: "#1e1e1e".to_string(),
                cursor_color: "#ffffff".to_string(),
                cell_width: 8,
                cell_height: 16,
            },
            observe: true,
            history: 0,
        },
        instance: None,
    }));
    loop {
        if let DaemonMessage::Attached(attached) = client.recv() {
            return (client, attached.attachment);
        }
    }
}

/// The next `image_pasted` or `error` that answers `request`.
fn reply(client: &WireClient, request: u64) -> DaemonMessage {
    loop {
        let message = client.recv();
        match &message {
            DaemonMessage::ImagePasted(pasted) if pasted.request == RequestId(request) => {
                return message
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return message
            }
            _ => {}
        }
    }
}

fn expect_error(message: DaemonMessage, code: ErrorCode, text: &str) {
    match message {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, code, "{}", error.message);
            assert_eq!(error.message, text);
            assert_eq!(error.attachment, None);
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

fn expect_path(message: DaemonMessage) -> String {
    match message {
        DaemonMessage::ImagePasted(pasted) => pasted.path,
        other => panic!("expected image_pasted, got {other:?}"),
    }
}

/// The bytes of a pasted image: a PNG signature, filler, and a marker that must never reach a log.
fn image(size: usize) -> Vec<u8> {
    let mut bytes = b"\x89PNG\r\n\x1a\nSECRET-IMAGE-MARKER".to_vec();
    let mut next = 7u8;
    while bytes.len() < size {
        next = next.wrapping_mul(31).wrapping_add(17);
        bytes.push(next);
    }
    bytes.truncate(size);
    bytes
}

/// Sends the whole image: the request, then its data in frames of the largest size.
fn paste(client: &mut WireClient, request: u64, attachment: AttachmentId, bytes: &[u8]) {
    client.paste_image(
        RequestId(request),
        attachment,
        ImageFormat::Png,
        bytes.len() as u64,
    );
    for chunk in bytes.chunks(MAX_IMAGE_CHUNK) {
        client.image_data(RequestId(request), chunk);
    }
}

fn writes(server: &PanelServer) -> usize {
    server
        .control
        .calls()
        .iter()
        .filter(|call| matches!(call, FakeCall::Write { .. }))
        .count()
}

fn paste_lines(server: &PanelServer) -> Vec<String> {
    server
        .audit
        .lines()
        .into_iter()
        .filter(|line| line.contains("paste_image"))
        .collect()
}

fn wait_for(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + ANSWER_WAIT;
    while !ready() {
        assert!(Instant::now() < deadline, "never: {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn an_image_in_three_frames_makes_one_named_put_and_types_nothing() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    let bytes = image(2_500_000);
    assert_eq!(bytes.chunks(MAX_IMAGE_CHUNK).count(), 3);
    paste(&mut client, 61, attachment, &bytes);
    let path = expect_path(reply(&client, 61));
    let puts = server.control.puts();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].term, term);
    assert_eq!(puts[0].name, "combine-paste-1.png");
    assert_eq!(puts[0].bytes, bytes);
    assert!(path.ends_with("/combine-paste-1.png"), "{path}");
    assert_eq!(writes(&server), 0);

    client.paste_image(RequestId(62), attachment, ImageFormat::Jpeg, 3);
    client.image_data(RequestId(62), b"abc");
    expect_path(reply(&client, 62));
    let puts = server.control.puts();
    assert_eq!(puts[1].name, "combine-paste-2.jpg");
    assert_eq!(writes(&server), 0);
}

#[test]
fn each_put_writes_one_audit_line_without_the_content_the_name_or_the_path() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    let bytes = image(2_500_000);
    paste(&mut client, 61, attachment, &bytes);
    let path = expect_path(reply(&client, 61));
    let expected = format!(
        "paste_image terminal={:?} bytes=2500000 result=written",
        term.0
    );
    assert_eq!(
        server.wait_audit(|line| line.contains("paste_image")),
        expected
    );
    let lines = paste_lines(&server);
    assert_eq!(lines, [expected]);
    for line in server.audit.lines() {
        assert!(!line.contains("SECRET-IMAGE-MARKER"), "{line}");
        assert!(!line.contains("combine-paste"), "{line}");
        assert!(!line.contains(&path), "{line}");
    }

    server
        .control
        .answer_next_put(FakePutAnswer::Failed("boom".into()));
    paste(&mut client, 62, attachment, b"abc");
    reply(&client, 62);
    wait_for("the failed line", || paste_lines(&server).len() == 2);
    assert_eq!(
        paste_lines(&server)[1],
        format!("paste_image terminal={:?} bytes=3 result=failed", term.0)
    );
}

#[test]
fn a_non_owner_is_refused_and_nothing_changes() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut owner, owning) = owner_of(&server, &term);
    let mut other = open(&server);
    let other_attachment = attach(&mut other, &term);
    paste(&mut other, 5, other_attachment, b"abc");
    expect_error(reply(&other, 5), ErrorCode::NotOwner, NOT_OWNER);
    assert!(server.control.puts().is_empty());
    assert_eq!(writes(&server), 0);
    assert!(paste_lines(&server).is_empty());

    paste(&mut owner, 6, owning, b"abc");
    expect_path(reply(&owner, 6));
}

#[test]
fn watch_only_and_unknown_attachments_are_refused() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut watcher, watching) = watcher_of(&server, &term);
    paste(&mut watcher, 5, watching, b"abc");
    expect_error(
        reply(&watcher, 5),
        ErrorCode::WatchOnly,
        "a watch-only attachment can't paste an image",
    );
    let (mut client, attachment) = owner_of(&server, &term);
    paste(
        &mut client,
        6,
        AttachmentId(attachment.0 + 1_000_000),
        b"abc",
    );
    expect_error(
        reply(&client, 6),
        ErrorCode::UnknownAttachment,
        "the connection has no such live attachment",
    );
    assert!(server.control.puts().is_empty());
}

#[test]
fn ownership_lost_during_the_upload_refuses_at_completion() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    client.paste_image(RequestId(5), attachment, ImageFormat::Png, 10);
    client.image_data(RequestId(5), b"12345");
    let mut taker = open(&server);
    let taking = attach(&mut taker, &term);
    take_input(&mut taker, taking);
    client.image_data(RequestId(5), b"67890");
    expect_error(reply(&client, 5), ErrorCode::NotOwner, NOT_OWNER);
    assert!(server.control.puts().is_empty());
    assert_eq!(writes(&server), 0);
    assert!(paste_lines(&server).is_empty());
}

#[test]
fn the_size_is_checked_before_anything_is_kept() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    client.paste_image(RequestId(5), attachment, ImageFormat::Png, 8_000_001);
    expect_error(
        reply(&client, 5),
        ErrorCode::InvalidRequest,
        "the image is 8000001 bytes; the limit is 8000000",
    );
    client.paste_image(RequestId(6), attachment, ImageFormat::Png, 0);
    expect_error(
        reply(&client, 6),
        ErrorCode::InvalidRequest,
        "the image is empty",
    );
    client.paste_image(RequestId(7), attachment, ImageFormat::Png, 4);
    client.image_data(RequestId(7), b"abcdef");
    expect_error(
        reply(&client, 7),
        ErrorCode::InvalidRequest,
        "the image's data is longer than its size",
    );
    client.image_data(RequestId(7), b"x");
    assert!(server.control.puts().is_empty());
    assert_eq!(writes(&server), 0);

    paste(&mut client, 8, attachment, b"abcd");
    expect_path(reply(&client, 8));
    assert_eq!(server.control.puts().len(), 1);
}

#[test]
fn a_second_paste_is_refused_while_the_put_runs() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    server.control.hold_puts();
    paste(&mut client, 5, attachment, b"abc");
    wait_for("the held put", || server.control.puts().len() == 1);
    paste(&mut client, 6, attachment, b"abc");
    expect_error(
        reply(&client, 6),
        ErrorCode::InvalidRequest,
        "an image paste is already running on this connection; try again shortly",
    );
    server.control.release_puts();
    expect_path(reply(&client, 5));
    assert_eq!(server.control.puts().len(), 1);
}

#[test]
fn a_newer_paste_replaces_an_incomplete_upload() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    client.paste_image(RequestId(5), attachment, ImageFormat::Png, 10);
    client.image_data(RequestId(5), b"123");
    paste(&mut client, 6, attachment, b"abcd");
    expect_error(
        reply(&client, 5),
        ErrorCode::InvalidRequest,
        "a newer image paste replaced this one before all its data arrived",
    );
    expect_path(reply(&client, 6));
    let puts = server.control.puts();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].bytes, b"abcd");
}

#[test]
fn a_fifth_paste_on_the_host_is_refused() {
    let server = start();
    server.control.hold_puts();
    let mut clients = Vec::new();
    for request in 1..=4u64 {
        let term = server.spawn_terminal();
        let (mut client, attachment) = owner_of(&server, &term);
        paste(&mut client, request, attachment, b"abc");
        clients.push(client);
    }
    wait_for("four held puts", || server.control.puts().len() == 4);
    let term = server.spawn_terminal();
    let (mut fifth, attachment) = owner_of(&server, &term);
    paste(&mut fifth, 9, attachment, b"abc");
    expect_error(
        reply(&fifth, 9),
        ErrorCode::InvalidRequest,
        "too many image pastes in progress on this host; the limit is 4",
    );
    server.control.release_puts();
    for (index, client) in clients.iter().enumerate() {
        expect_path(reply(client, index as u64 + 1));
    }
    paste(&mut fifth, 10, attachment, b"abc");
    expect_path(reply(&fifth, 10));
}

#[test]
fn backend_outcomes_map_to_their_answers() {
    let server = start();
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    let cases = [
        (
            FakePutAnswer::NotFound,
            ErrorCode::UnknownTerminal,
            "the host lists no such terminal".to_owned(),
        ),
        (
            FakePutAnswer::Finished,
            ErrorCode::InvalidRequest,
            "the terminal has exited".to_owned(),
        ),
        (
            FakePutAnswer::Failed("disk full".to_owned()),
            ErrorCode::Internal,
            "couldn't write the image beside the terminal: backend failure: disk full".to_owned(),
        ),
        (
            FakePutAnswer::Path("/files/a\u{1b}[201~b.png".to_owned()),
            ErrorCode::Internal,
            "the terminal backend answered a path that can't be typed".to_owned(),
        ),
        (
            FakePutAnswer::Path("relative.png".to_owned()),
            ErrorCode::Internal,
            "the terminal backend answered a path that can't be typed".to_owned(),
        ),
    ];
    for (index, (answer, code, text)) in cases.into_iter().enumerate() {
        let request = 20 + index as u64;
        server.control.answer_next_put(answer);
        paste(&mut client, request, attachment, b"abc");
        expect_error(reply(&client, request), code, &text);
    }
    server
        .control
        .answer_next_put(FakePutAnswer::Path("/files/ok.png".to_owned()));
    paste(&mut client, 30, attachment, b"abc");
    assert_eq!(expect_path(reply(&client, 30)), "/files/ok.png");
}

#[test]
fn a_closed_connection_releases_its_upload_and_its_running_put() {
    let server = start();
    let mut uploads = Vec::new();
    for request in 1..=4u64 {
        let term = server.spawn_terminal();
        let (mut client, attachment) = owner_of(&server, &term);
        client.paste_image(RequestId(request), attachment, ImageFormat::Png, 10);
        uploads.push((client, attachment));
    }
    let term = server.spawn_terminal();
    let (mut fifth, attachment) = owner_of(&server, &term);
    let mut request = 100;
    let mut refused = false;
    wait_for("the fifth paste refused", || {
        request += 1;
        paste(&mut fifth, request, attachment, b"abc");
        refused = matches!(reply(&fifth, request), DaemonMessage::Error(_));
        refused
    });
    drop(uploads.remove(0));
    wait_for("the fifth paste accepted", || {
        request += 1;
        paste(&mut fifth, request, attachment, b"abc");
        matches!(reply(&fifth, request), DaemonMessage::ImagePasted(_))
    });
    drop(uploads);

    server.control.hold_puts();
    let (mut sixth, sixth_attachment) = owner_of(&server, &term);
    paste(&mut sixth, 200, sixth_attachment, b"abc");
    wait_for("the held put", || {
        server
            .control
            .puts()
            .iter()
            .any(|put| put.end == combined::testing::FakePromptEnd::Waiting)
    });
    drop(sixth);
    server.control.release_puts();
    wait_for("the audit line of the unanswered put", || {
        paste_lines(&server).len() == 2
    });
}

#[test]
fn a_backend_without_file_put_answers_not_supported() {
    let mut config = FakeConfig::default();
    config.capabilities.file_put = false;
    let server = start_with(config);
    let term = server.spawn_terminal();
    let (mut client, attachment) = owner_of(&server, &term);
    paste(&mut client, 5, attachment, b"abc");
    expect_error(
        reply(&client, 5),
        ErrorCode::NotSupported,
        "this host's terminal backend can't paste images; update herdr-core on that host",
    );
    assert!(server.control.puts().is_empty());
}

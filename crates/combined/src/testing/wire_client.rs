#![cfg(feature = "test-support")]
//! A client of the daemon's socket, for tests.

use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    read_message, write_message, Ack, AttachRequestOptions, AttachmentId, ClientMessage, Cursor,
    DaemonMessage, Display, EndSubscription, ImageData, ImageFormat, PanelResultAppend, PasteImage,
    RequestId, SendPrompt, SpacePlugins, TermId, Welcome,
};

/// How long a test waits for something it expects to arrive: a reply, a push, an event, a file,
/// a process exit. Only liveness is at stake, so the ceiling is generous: a wait returns as soon
/// as what it waits for arrives, and on a loaded host (other builds, both heavy-lock slots busy)
/// a correct daemon can answer seconds late (#374). A test that asserts nothing more arrives
/// keeps a short quiet window of its own instead.
pub const ANSWER_WAIT: Duration = Duration::from_secs(60);

/// A client of the daemon's socket. A thread decodes the daemon's frames as they arrive.
///
/// The `space_plugins` messages a watch brings are set aside by default, so a test written
/// before protocol 12 reads the stream it always read. Read them with
/// [`WireClient::space_plugins`], or keep them in the stream with
/// [`WireClient::keep_space_plugins_inline`]. That a space has no app URLs, which a watch brings too,
/// is left out unless [`WireClient::keep_empty_app_urls`] asks for it.
pub struct WireClient {
    stream: UnixStream,
    frames: mpsc::Receiver<(Instant, DaemonMessage)>,
    listings: mpsc::Receiver<(Instant, SpacePlugins)>,
    inline: Arc<AtomicBool>,
    no_app_urls: Arc<AtomicBool>,
}

impl WireClient {
    /// Connects without a handshake.
    pub fn connect(socket: &Path) -> WireClient {
        let stream = UnixStream::connect(socket).unwrap();
        let mut reader = stream.try_clone().unwrap();
        let (sender, frames) = mpsc::channel();
        let (listing_sender, listings) = mpsc::channel();
        let inline = Arc::new(AtomicBool::new(false));
        let keep_inline = Arc::clone(&inline);
        let no_app_urls = Arc::new(AtomicBool::new(false));
        let keep_empty = Arc::clone(&no_app_urls);
        thread::spawn(move || {
            while let Ok(Some(message)) = read_message::<DaemonMessage, _>(&mut reader) {
                let at = Instant::now();
                let sent = match message {
                    DaemonMessage::SpacePlugins(listing) if !keep_inline.load(Ordering::SeqCst) => {
                        listing_sender.send((at, listing)).is_ok()
                    }
                    DaemonMessage::AppUrls(list)
                        if list.urls.is_empty()
                            && list.problem.is_none()
                            && !keep_empty.load(Ordering::SeqCst) =>
                    {
                        true
                    }
                    message => sender.send((at, message)).is_ok(),
                };
                if !sent {
                    break;
                }
            }
        });
        WireClient {
            stream,
            frames,
            listings,
            inline,
            no_app_urls,
        }
    }

    /// Connects and says `hello` at the current protocol version.
    pub fn open(socket: &Path) -> (WireClient, Welcome) {
        let mut client = WireClient::connect(socket);
        client.send(&ClientMessage::Hello(combine_protocol::Hello {
            protocol_version: combine_protocol::PROTOCOL_VERSION,
        }));
        match client.recv() {
            DaemonMessage::Welcome(welcome) => (client, welcome),
            other => panic!("expected welcome, got {other:?}"),
        }
    }

    pub fn send(&mut self, message: &ClientMessage) {
        write_message(&mut self.stream, message).unwrap();
        self.stream.flush().unwrap();
    }

    /// Sends a `send_prompt` for `terminal`.
    pub fn send_prompt(&mut self, request: RequestId, terminal: TermId, text: &str) {
        self.send(&ClientMessage::SendPrompt(SendPrompt {
            request,
            terminal,
            text: text.to_owned(),
        }));
    }

    /// Sends a `paste_image` for the terminal `attachment` holds. Its bytes follow in
    /// [`WireClient::image_data`] frames.
    pub fn paste_image(
        &mut self,
        request: RequestId,
        attachment: AttachmentId,
        format: ImageFormat,
        size: u64,
    ) {
        self.send(&ClientMessage::PasteImage(PasteImage {
            request,
            attachment,
            format,
            size,
        }));
    }

    /// Sends one image data frame of the paste `request`.
    pub fn image_data(&mut self, request: RequestId, bytes: &[u8]) {
        self.send(&ClientMessage::ImageData(ImageData {
            request,
            bytes: bytes.to_vec(),
        }));
    }

    /// Sends an `end_subscription` for `terminal` in `space`.
    pub fn end_subscription(&mut self, request: RequestId, space: &str, terminal: TermId) {
        self.send(&ClientMessage::EndSubscription(EndSubscription {
            request,
            space: space.to_owned(),
            terminal: Some(terminal),
            session: None,
        }));
    }

    pub fn send_bytes(&mut self, bytes: &[u8]) {
        self.stream.write_all(bytes).unwrap();
        self.stream.flush().unwrap();
    }

    /// Like [`WireClient::send_bytes`], but reports a write failure, such as the daemon having
    /// closed the connection.
    pub fn try_send_bytes(&mut self, bytes: &[u8]) -> std::io::Result<()> {
        self.stream.write_all(bytes)?;
        self.stream.flush()
    }

    /// From now on `space_plugins` messages arrive in the stream, in order with the rest, and
    /// not apart.
    pub fn keep_space_plugins_inline(&self) {
        self.inline.store(true, Ordering::SeqCst);
    }

    /// From now on the stream also has the `app_urls` that say a space has none.
    pub fn keep_empty_app_urls(&self) {
        self.no_app_urls.store(true, Ordering::SeqCst);
    }

    /// The next `space_plugins` set aside, or `None` if none arrives within `wait`.
    pub fn space_plugins(&self, wait: Duration) -> Option<SpacePlugins> {
        self.space_plugins_timed(wait).map(|(_, listing)| listing)
    }

    /// [`WireClient::space_plugins`] with the instant the decoder thread read the message.
    pub fn space_plugins_timed(&self, wait: Duration) -> Option<(Instant, SpacePlugins)> {
        self.listings.recv_timeout(wait).ok()
    }

    /// Closes the write side, so the daemon reads end of stream after what was sent.
    pub fn shutdown_write(&self) {
        self.stream.shutdown(Shutdown::Write).unwrap();
    }

    /// The next message; panics if none arrives within [`ANSWER_WAIT`] or the daemon closed.
    pub fn recv(&self) -> DaemonMessage {
        self.recv_waiting(ANSWER_WAIT)
    }

    /// [`WireClient::recv`] with its own bound.
    pub fn recv_waiting(&self, wait: Duration) -> DaemonMessage {
        match self.frames.recv_timeout(wait) {
            Ok((_, message)) => message,
            Err(RecvTimeoutError::Timeout) => panic!("no message within {wait:?}"),
            Err(RecvTimeoutError::Disconnected) => panic!("the daemon closed the connection"),
        }
    }

    /// The next message, which must be a `panel_result_append`.
    pub fn expect_append(&self) -> PanelResultAppend {
        match self.recv() {
            DaemonMessage::PanelResultAppend(append) => append,
            other => panic!("expected panel_result_append, got {other:?}"),
        }
    }

    /// The next message, or `None` if none arrives within `wait` or the daemon closed.
    pub fn recv_within(&self, wait: Duration) -> Option<DaemonMessage> {
        self.recv_timed(wait).map(|(_, message)| message)
    }

    /// The next message with the instant the decoder thread read it, or `None`.
    pub fn recv_timed(&self, wait: Duration) -> Option<(Instant, DaemonMessage)> {
        self.frames.recv_timeout(wait).ok()
    }

    /// Panics unless the daemon closes the connection, with nothing more to read, within
    /// [`ANSWER_WAIT`].
    pub fn expect_closed(&self) {
        self.expect_closed_within(ANSWER_WAIT);
    }

    /// [`WireClient::expect_closed`] with its own bound.
    pub fn expect_closed_within(&self, bound: Duration) {
        match self.frames.recv_timeout(bound) {
            Err(RecvTimeoutError::Disconnected) => {}
            Err(RecvTimeoutError::Timeout) => panic!("the daemon did not close the connection"),
            Ok((_, message)) => panic!("expected the close, got {message:?}"),
        }
    }

    /// Acknowledges everything up to `cursor`.
    pub fn ack(&mut self, cursor: Cursor) {
        self.send(&ClientMessage::Ack(Ack { cursor }));
    }
}

impl Drop for WireClient {
    /// Closes the socket even though the decoder thread still holds a handle to it.
    fn drop(&mut self) {
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

/// Attaches `client` to `term` and returns the attachment, with everything up to and including
/// `started` read.
pub fn attach(client: &mut WireClient, term: &TermId) -> AttachmentId {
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
            observe: false,
            history: 0,
        },
        instance: None,
    }));
    let mut attachment = None;
    loop {
        let message = client.recv();
        if let DaemonMessage::Attached(attached) = &message {
            attachment = Some(attached.attachment);
        }
        if matches!(message, DaemonMessage::Started(_)) {
            return attachment.expect("started before attached");
        }
    }
}

/// Reads until the bytes of `attachment`'s data end with `tail`, acking each event, or until
/// `within` passes: then `None`.
pub fn read_until_tail(
    client: &mut WireClient,
    attachment: AttachmentId,
    tail: &[u8],
    within: Duration,
) -> Option<Vec<u8>> {
    let deadline = Instant::now() + within;
    let mut bytes = Vec::new();
    while !bytes.ends_with(tail) {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.recv_within(left)?;
        if let Some(cursor) = message
            .cursor()
            .filter(|c: &Cursor| c.attachment == attachment)
        {
            if let DaemonMessage::Data(data) = &message {
                bytes.extend_from_slice(&data.bytes);
            }
            client.ack(cursor);
        }
    }
    Some(bytes)
}

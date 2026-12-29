//! The attachment router: which panel stream owns which attachment, and where each daemon
//! message for an attachment goes.
//!
//! A panel stream asks for an attach or a resume and the router remembers which stream sent
//! each request. The daemon's reply carries the request ID, so the reply is delivered to that
//! stream and only when that request is still pending on it. A send that fails leaves no
//! pending entry, and a session's end clears every pending request and route.
//!
//! After `attached` or `resumed` the attachment is routed to its stream, and the attachment's
//! events go by the attachment ID in their cursor. A route stays until its stream forwards the
//! `ack` of the final event (`closed` or `lost`), or until the attachment's `gap` is delivered.
//!
//! The orphan boundary: Rust may send the final ack and detach only for an attachment whose
//! webview owner is gone (a reload, a closed window, or a closed panel stream), only to finish
//! it, and never for an attachment on an open panel stream. Otherwise Rust never resumes and
//! never acks, and it forwards acks untouched.
//!
//! Pages: neither Tauri nor the webview names the document an IPC request came from, so each
//! document names itself. At the start of its script it picks a random page ID and registers it
//! with its `performance.timeOrigin`, the moment its navigation started
//! ([`Attachments::register_page`]), and it names that ID in every stream it opens. IPC requests
//! from the webview can be handled out of order, so registrations are ordered by document, not
//! by arrival: a registration becomes current only if its time origin is later than that of
//! every registration accepted before it, and one that isn't is refused, so its document's opens
//! are refused too. A reload or a closed window ends the current page
//! ([`Attachments::close_all_streams`]) without lowering that bar. An accepted registration
//! closes whatever an earlier page still had open. An open naming any page but the current one
//! is refused and records nothing, so an open the old document sent before it was torn down
//! can't outlive the reload. The pages are kept under the router lock, so a stream is either
//! opened under a page that is still current, and closed when that page ends, or refused. Every
//! close returns the streams it closed, so their IPC channels can be released with them.
//!
//! Lock order is always the router, then [`Outbound`]. The sink is called under the router
//! lock, which keeps each stream's deliveries in order, and so it must never call back into
//! the router.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use combine_protocol::{
    Ack, Attach, AttachRequestOptions, AttachmentId, ClientMessage, Cursor, DaemonMessage, Detach,
    HostId, ImageData, ImageFormat, PasteImage, RequestId, Resume, TermId, MAX_AUTOMATIC_REPLY,
    MAX_IMAGE_CHUNK, MAX_IMAGE_PASTE_BYTES, MAX_INPUT_CHUNK,
};

use super::outbound::{Outbound, RequestKind, SendError};

/// Names one open panel stream. The app entry layer allocates these.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct StreamId(pub u64);

/// What a panel stream receives.
#[derive(Debug)]
pub enum StreamDelivery<'a> {
    /// Whether the stream's host has a live session that is ready for attachments, and which
    /// backend instance that session's daemon serves. Sent when the stream opens and on each
    /// change. A session is ready once its first `terminals` reply has named the instance, so
    /// a panel pinned to one instance never attaches before it knows the session's. `instance`
    /// is `None` while not connected and for a daemon that names none.
    Connection {
        connected: bool,
        instance: Option<&'a str>,
    },
    Message(&'a DaemonMessage),
}

/// Where deliveries go. It is called under the router lock and must never call back into
/// [`Attachments`].
pub trait TerminalSink: Send + Sync {
    fn deliver(&self, stream: StreamId, event: StreamDelivery<'_>);
}

/// An open named a page that isn't current: the webview reloaded or closed since that page
/// registered, or it never registered.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StalePage;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForwardError {
    NotConnected,
    UnknownStream,
    UnknownAttachment,
    TooLarge,
    Invalid,
    /// Another image's data is still waiting on the host's queue.
    ImageBusy,
}

impl From<SendError> for ForwardError {
    fn from(error: SendError) -> Self {
        match error {
            SendError::NotConnected => ForwardError::NotConnected,
            SendError::Unencodable(_) => ForwardError::TooLarge,
            SendError::ImageBusy => ForwardError::ImageBusy,
        }
    }
}

/// Who a request's reply, or an attachment's events, belong to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Target {
    Stream(StreamId),
    /// The owning stream closed, so nobody receives the events. They are only finished.
    Orphan,
}

#[derive(Debug)]
struct Route {
    target: Target,
    detached: bool,
    /// The cursor of the `closed` or `lost` delivered for this attachment, once it has been.
    final_event: Option<Cursor>,
}

#[derive(Debug, Default)]
struct HostState {
    connected: bool,
    /// The backend instance of the current session's daemon, once it is connected.
    instance: Option<String>,
    pending: BTreeMap<u64, Target>,
    routes: BTreeMap<u64, Route>,
    /// Counts the sessions started for this host, so a session's end can tell it was replaced.
    session: u64,
}

#[derive(Debug, Default)]
struct RouterState {
    hosts: BTreeMap<String, HostState>,
    streams: BTreeMap<StreamId, HostId>,
    /// The page the current document registered. `None` after a reload or a closed window until
    /// the next registration.
    page: Option<String>,
    /// The time origin of the newest registration accepted so far, current or ended. A
    /// registration must be later to be accepted.
    newest: Option<f64>,
}

impl RouterState {
    fn host(&mut self, host_id: &HostId) -> &mut HostState {
        self.hosts.entry(host_id.0.clone()).or_default()
    }

    /// Closes every stream, finishing what they owned, and returns them.
    fn close_all(&mut self, outbound: &Outbound) -> Vec<StreamId> {
        let closed: Vec<StreamId> = std::mem::take(&mut self.streams).into_keys().collect();
        self.orphan(outbound, |_| true);
        closed
    }

    /// Turns everything owned by a stream in `closing` into orphans and detaches the attachments
    /// that are not detached yet.
    fn orphan(&mut self, outbound: &Outbound, closing: impl Fn(StreamId) -> bool) {
        for (host, state) in &mut self.hosts {
            let host_id = HostId(host.clone());
            let owned = |target: &Target| matches!(target, Target::Stream(s) if closing(*s));
            for target in state.pending.values_mut().filter(|t| owned(t)) {
                *target = Target::Orphan;
            }
            let mut finished = Vec::new();
            for (attachment, route) in state.routes.iter_mut().filter(|(_, r)| owned(&r.target)) {
                route.target = Target::Orphan;
                if let Some(cursor) = route.final_event {
                    // The final event was delivered but never acked. The ack finishes the
                    // attachment on the daemon, and a detach would not, detached or not.
                    let _ = outbound.send_untracked(&host_id, ClientMessage::Ack(Ack { cursor }));
                    finished.push(*attachment);
                } else if !route.detached {
                    let detach = ClientMessage::Detach(Detach {
                        attachment: AttachmentId(*attachment),
                    });
                    route.detached = outbound.send_untracked(&host_id, detach).is_ok();
                }
            }
            for attachment in finished {
                state.routes.remove(&attachment);
            }
        }
    }
}

pub struct Attachments {
    sink: Arc<dyn TerminalSink>,
    state: Mutex<RouterState>,
}

impl Attachments {
    pub fn new(sink: Arc<dyn TerminalSink>) -> Self {
        Attachments {
            sink,
            state: Mutex::new(RouterState::default()),
        }
    }

    fn state(&self) -> MutexGuard<'_, RouterState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn deliver(&self, target: Target, message: &DaemonMessage) {
        if let Target::Stream(stream) = target {
            self.sink.deliver(stream, StreamDelivery::Message(message));
        }
    }

    /// A document registers the page ID it chose, with the time its navigation started. It
    /// becomes the current page only if that time is later than every registration accepted so
    /// far; then whatever an earlier page still had open is closed, as on a reload, and the
    /// closed streams are returned so their channels can be released. A registration that isn't
    /// later is refused and changes nothing. Registering the current page again changes nothing.
    pub fn register_page(
        &self,
        outbound: &Outbound,
        page: String,
        origin: f64,
    ) -> Result<Vec<StreamId>, StalePage> {
        let mut state = self.state();
        if state.page.as_deref() == Some(page.as_str()) {
            return Ok(Vec::new());
        }
        if state.newest.is_some_and(|newest| origin <= newest) {
            return Err(StalePage);
        }
        state.page = Some(page);
        state.newest = Some(origin);
        Ok(state.close_all(outbound))
    }

    /// Records the stream's host and tells the stream whether that host is connected. `page` is
    /// the ID the opening document registered; an open naming any page but the current one is
    /// refused and records nothing.
    pub fn open_stream(
        &self,
        stream: StreamId,
        host_id: HostId,
        page: &str,
    ) -> Result<(), StalePage> {
        let mut state = self.state();
        if state.page.as_deref() != Some(page) {
            return Err(StalePage);
        }
        let host = state.host(&host_id);
        let (connected, instance) = (host.connected, host.instance.clone());
        state.streams.insert(stream, host_id);
        self.sink.deliver(
            stream,
            StreamDelivery::Connection {
                connected,
                instance: instance.as_deref(),
            },
        );
        Ok(())
    }

    /// Closes a stream. Whatever it still owns becomes an orphan, and is finished.
    pub fn close_stream(&self, outbound: &Outbound, stream: StreamId) {
        let mut state = self.state();
        if state.streams.remove(&stream).is_some() {
            state.orphan(outbound, |s| s == stream);
        }
    }

    /// Closes every stream and returns them: the webview that owned them reloaded or closed. The
    /// current page ends, so an open the old document still sends is refused; the next
    /// registration that is later than every earlier one starts the new page.
    pub fn close_all_streams(&self, outbound: &Outbound) -> Vec<StreamId> {
        let mut state = self.state();
        state.page = None;
        state.close_all(outbound)
    }

    /// Sends an `attach` for `stream`. Its reply is delivered to the stream only while the request
    /// is pending. `instance` is the backend instance a pinned panel expects; the daemon refuses
    /// the attach with `backend_mismatch` when its own differs.
    pub fn attach(
        &self,
        outbound: &Outbound,
        stream: StreamId,
        terminal: TermId,
        options: AttachRequestOptions,
        instance: Option<String>,
    ) -> Result<(), ForwardError> {
        self.request(outbound, stream, RequestKind::Attach, |request| {
            ClientMessage::Attach(Attach {
                request,
                terminal,
                options,
                instance,
            })
        })
    }

    /// Sends a `resume` for `stream`, from the cursor the webview last applied. `instance` is
    /// as for [`Attachments::attach`].
    pub fn resume(
        &self,
        outbound: &Outbound,
        stream: StreamId,
        cursor: Cursor,
        instance: Option<String>,
    ) -> Result<(), ForwardError> {
        self.request(outbound, stream, RequestKind::Resume, |request| {
            ClientMessage::Resume(Resume {
                request,
                cursor,
                instance,
            })
        })
    }

    fn request(
        &self,
        outbound: &Outbound,
        stream: StreamId,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<(), ForwardError> {
        let mut state = self.state();
        let host_id = state
            .streams
            .get(&stream)
            .cloned()
            .ok_or(ForwardError::UnknownStream)?;
        let host = state.host(&host_id);
        if !host.connected {
            return Err(ForwardError::NotConnected);
        }
        let request = outbound.send(&host_id, kind, build)?;
        host.pending.insert(request.0, Target::Stream(stream));
        Ok(())
    }

    /// Forwards a message from `stream` to its host. Only the messages an attached panel sends
    /// are accepted, and only for an attachment routed to this stream.
    pub fn forward(
        &self,
        outbound: &Outbound,
        stream: StreamId,
        message: ClientMessage,
    ) -> Result<(), ForwardError> {
        let attachment = match &message {
            ClientMessage::Detach(m) => m.attachment,
            ClientMessage::Ack(m) => m.cursor.attachment,
            ClientMessage::Resize(m) => m.attachment,
            ClientMessage::Focus(m) => m.attachment,
            ClientMessage::SetDisplay(m) => m.attachment,
            ClientMessage::RequestOwnership(m) => m.attachment,
            ClientMessage::Input(m) => m.attachment,
            ClientMessage::AutomaticReply(m) => m.attachment,
            _ => return Err(ForwardError::Invalid),
        };
        let mut state = self.state();
        let host_id = state
            .streams
            .get(&stream)
            .cloned()
            .ok_or(ForwardError::UnknownStream)?;
        let route = state
            .host(&host_id)
            .routes
            .get_mut(&attachment.0)
            .filter(|route| route.target == Target::Stream(stream))
            .ok_or(ForwardError::UnknownAttachment)?;
        match message {
            ClientMessage::Input(input) => {
                for chunk in input.bytes.chunks(MAX_INPUT_CHUNK) {
                    let chunk = combine_protocol::Input {
                        attachment,
                        bytes: chunk.to_vec(),
                    };
                    outbound.send_untracked(&host_id, ClientMessage::Input(chunk))?;
                }
            }
            ClientMessage::AutomaticReply(reply) => {
                if reply.bytes.len() > MAX_AUTOMATIC_REPLY {
                    return Err(ForwardError::TooLarge);
                }
                outbound.send_untracked(&host_id, ClientMessage::AutomaticReply(reply))?;
            }
            ClientMessage::Detach(detach) => {
                outbound.send_untracked(&host_id, ClientMessage::Detach(detach))?;
                route.detached = true;
            }
            ClientMessage::Ack(Ack { cursor }) => {
                outbound.send_untracked(&host_id, ClientMessage::Ack(Ack { cursor }))?;
                if route.final_event == Some(cursor) {
                    state.host(&host_id).routes.remove(&attachment.0);
                }
            }
            other => outbound.send_untracked(&host_id, other)?,
        }
        Ok(())
    }

    /// Sends an image paste for the attachment `stream` holds: a `paste_image`, then the image's
    /// `ImageData` frames, each at most [`MAX_IMAGE_CHUNK`]. They go on the host's queue as one
    /// batch, so they are contiguous on the connection whatever else sends, and the host's
    /// image budget allows one such batch at a time: a second paste while the first's data is
    /// still queued is [`ForwardError::ImageBusy`]. The request is a terminal action, so its
    /// reply and any refusal route like a prompt's, and nothing joins `pending`. The caller
    /// waits for that reply.
    pub fn paste_image(
        &self,
        outbound: &Outbound,
        stream: StreamId,
        attachment: AttachmentId,
        format: ImageFormat,
        bytes: Vec<u8>,
    ) -> Result<RequestId, ForwardError> {
        let mut state = self.state();
        let host_id = state
            .streams
            .get(&stream)
            .cloned()
            .ok_or(ForwardError::UnknownStream)?;
        let host = state.host(&host_id);
        if !host.connected {
            return Err(ForwardError::NotConnected);
        }
        host.routes
            .get(&attachment.0)
            .filter(|route| route.target == Target::Stream(stream))
            .ok_or(ForwardError::UnknownAttachment)?;
        if bytes.is_empty() {
            return Err(ForwardError::Invalid);
        }
        let size = bytes.len() as u64;
        if size > MAX_IMAGE_PASTE_BYTES {
            return Err(ForwardError::TooLarge);
        }
        let request = outbound.send_image(&host_id, RequestKind::TerminalAction, |request| {
            let mut messages = Vec::with_capacity(1 + bytes.len().div_ceil(MAX_IMAGE_CHUNK));
            messages.push(ClientMessage::PasteImage(PasteImage {
                request,
                attachment,
                format,
                size,
            }));
            messages.extend(bytes.chunks(MAX_IMAGE_CHUNK).map(|chunk| {
                ClientMessage::ImageData(ImageData {
                    request,
                    bytes: chunk.to_vec(),
                })
            }));
            messages
        })?;
        Ok(request)
    }

    /// A session for `host_id` is ready for attachments: its daemon has named `instance`, the
    /// backend instance it serves, in its first `terminals` reply. Nothing from an earlier
    /// session survives. The returned number names this session for
    /// [`Attachments::session_ended_by`].
    pub fn session_started(&self, host_id: &HostId, instance: Option<String>) -> u64 {
        self.set_connected(host_id, Some(instance), None)
            .unwrap_or_default()
    }

    /// The session `session_started` numbered `session` started without an instance (its first
    /// terminal list was refused), and a later list names `instance`. The streams are told, and
    /// later ones hear it when they open; the session keeps its pending requests and routes.
    /// Nothing changes for another session, or once the session already has an instance.
    pub fn instance_learned(&self, host_id: &HostId, session: u64, instance: String) {
        let mut state = self.state();
        let host = state.host(host_id);
        if host.session != session || !host.connected || host.instance.is_some() {
            return;
        }
        host.instance = Some(instance.clone());
        for (stream, _) in state.streams.iter().filter(|(_, host)| *host == host_id) {
            self.sink.deliver(
                *stream,
                StreamDelivery::Connection {
                    connected: true,
                    instance: Some(&instance),
                },
            );
        }
    }

    /// The session for `host_id` is gone, and so are its pending requests and attachments.
    pub fn session_ended(&self, host_id: &HostId) {
        self.set_connected(host_id, None, None);
    }

    /// Ends the session that `session_started` numbered `session`, unless a newer session for
    /// the host has started since: that session's state is not this one's to clear.
    pub fn session_ended_by(&self, host_id: &HostId, session: u64) {
        self.set_connected(host_id, None, Some(session));
    }

    /// `started` is the new session's backend instance, or `None` when the session ends.
    fn set_connected(
        &self,
        host_id: &HostId,
        started: Option<Option<String>>,
        only: Option<u64>,
    ) -> Option<u64> {
        let mut state = self.state();
        let host = state.host(host_id);
        if only.is_some_and(|session| session != host.session) {
            return None;
        }
        let connected = started.is_some();
        if connected {
            host.session += 1;
        }
        let session = host.session;
        host.connected = connected;
        host.instance = started.flatten();
        host.pending.clear();
        host.routes.clear();
        let instance = host.instance.clone();
        for (stream, _) in state.streams.iter().filter(|(_, host)| *host == host_id) {
            self.sink.deliver(
                *stream,
                StreamDelivery::Connection {
                    connected,
                    instance: instance.as_deref(),
                },
            );
        }
        Some(session)
    }

    /// Routes a daemon message. `None` means the router consumed it. Anything that is not an
    /// attachment's traffic comes back untouched.
    pub fn route(
        &self,
        outbound: &Outbound,
        host_id: &HostId,
        message: DaemonMessage,
    ) -> Option<DaemonMessage> {
        let mut state = self.state();
        let host = state.host(host_id);
        if self.dispatch(outbound, host_id, host, &message) {
            None
        } else {
            Some(message)
        }
    }

    /// Returns whether the router consumed `message`.
    fn dispatch(
        &self,
        outbound: &Outbound,
        host_id: &HostId,
        host: &mut HostState,
        message: &DaemonMessage,
    ) -> bool {
        match message {
            DaemonMessage::Attached(m) => {
                self.opened(outbound, host_id, host, m.request, m.attachment, message);
            }
            DaemonMessage::Resumed(m) => {
                self.opened(outbound, host_id, host, m.request, m.attachment, message);
            }
            DaemonMessage::Gap(gap) => match gap.request {
                Some(request) => {
                    if let Some(target) = host.pending.remove(&request.0) {
                        self.deliver(target, message);
                        host.routes.remove(&gap.attachment.0);
                    }
                }
                None => {
                    if let Some(route) = host.routes.remove(&gap.attachment.0) {
                        self.deliver(route.target, message);
                    }
                }
            },
            DaemonMessage::Ownership(m) => {
                if let Some(route) = host.routes.get(&m.attachment.0) {
                    self.deliver(route.target, message);
                }
            }
            DaemonMessage::Error(e) => {
                if let Some(request) = e.request {
                    match host.pending.remove(&request.0) {
                        Some(target) => self.deliver(target, message),
                        None => return false,
                    }
                } else if let Some(attachment) = e.attachment {
                    if let Some(route) = host.routes.get(&attachment.0) {
                        self.deliver(route.target, message);
                    }
                } else {
                    return false;
                }
            }
            _ => match message.cursor() {
                Some(cursor) => self.event(outbound, host_id, host, cursor, message),
                None => return false,
            },
        }
        true
    }

    fn opened(
        &self,
        outbound: &Outbound,
        host_id: &HostId,
        host: &mut HostState,
        request: RequestId,
        attachment: AttachmentId,
        message: &DaemonMessage,
    ) {
        let Some(target) = host.pending.remove(&request.0) else {
            return;
        };
        let mut route = Route {
            target,
            detached: false,
            final_event: None,
        };
        match target {
            Target::Stream(_) => self.deliver(target, message),
            Target::Orphan => {
                let detach = ClientMessage::Detach(Detach { attachment });
                route.detached = outbound.send_untracked(host_id, detach).is_ok();
            }
        }
        host.routes.insert(attachment.0, route);
    }

    fn event(
        &self,
        outbound: &Outbound,
        host_id: &HostId,
        host: &mut HostState,
        cursor: Cursor,
        message: &DaemonMessage,
    ) {
        let is_final = matches!(message, DaemonMessage::Closed(_) | DaemonMessage::Lost(_));
        let Some(route) = host.routes.get_mut(&cursor.attachment.0) else {
            return;
        };
        match route.target {
            Target::Stream(_) => {
                if is_final {
                    route.final_event = Some(cursor);
                }
                self.deliver(route.target, message);
            }
            Target::Orphan if is_final => {
                let _ = outbound.send_untracked(host_id, ClientMessage::Ack(Ack { cursor }));
                host.routes.remove(&cursor.attachment.0);
            }
            Target::Orphan => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc::{self, Receiver};

    use combine_protocol::{Attached, BackendGeneration, BackendInfo, Fidelity};
    use combine_protocol::{
        AutomaticReply, CloseReason, Closed, Data, Display, Epoch, ErrorCode, ErrorMessage, Focus,
        Gap, Input, Lost, Ownership, OwnershipGeneration, Resumed, Seq, Started, Terminals,
    };

    use super::super::outbound::{Outgoing, Registration};
    use super::super::testing::{host_id, HOST_A, HOST_B};
    use super::*;

    #[derive(Debug, PartialEq)]
    enum Seen {
        Connection(bool, Option<String>),
        Message(DaemonMessage),
    }

    #[derive(Default)]
    struct RecordingSink(Mutex<Vec<(StreamId, Seen)>>);

    impl TerminalSink for RecordingSink {
        fn deliver(&self, stream: StreamId, event: StreamDelivery<'_>) {
            let seen = match event {
                StreamDelivery::Connection {
                    connected,
                    instance,
                } => Seen::Connection(connected, instance.map(str::to_string)),
                StreamDelivery::Message(m) => Seen::Message(m.clone()),
            };
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((stream, seen));
        }
    }

    struct Rig {
        router: Attachments,
        sink: Arc<RecordingSink>,
        outbound: Arc<Outbound>,
        host: HostId,
        rx: Receiver<Outgoing>,
        registration: Option<Registration>,
    }

    const S1: StreamId = StreamId(1);
    const S2: StreamId = StreamId(2);
    const CORE_A: &str = "core-a";

    fn up() -> Seen {
        Seen::Connection(true, Some(CORE_A.to_string()))
    }

    fn down() -> Seen {
        Seen::Connection(false, None)
    }

    fn connect(
        outbound: &Arc<Outbound>,
        router: &Attachments,
        host: &HostId,
    ) -> (Receiver<Outgoing>, Registration) {
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(host, tx);
        router.session_started(host, Some(CORE_A.to_string()));
        (rx, registration)
    }

    impl Rig {
        fn new() -> Rig {
            let sink = Arc::new(RecordingSink::default());
            let router = Attachments::new(sink.clone());
            let outbound = Arc::new(Outbound::default());
            let host = host_id(HOST_A);
            let (rx, registration) = connect(&outbound, &router, &host);
            Rig {
                router,
                sink,
                outbound,
                host,
                rx,
                registration: Some(registration),
            }
        }

        fn with_streams() -> Rig {
            let rig = Rig::new();
            let page = page(&rig.router, &rig.outbound);
            rig.router
                .open_stream(S1, rig.host.clone(), page)
                .expect("opened");
            rig.router
                .open_stream(S2, rig.host.clone(), page)
                .expect("opened");
            rig.seen();
            rig
        }

        fn seen(&self) -> Vec<(StreamId, Seen)> {
            std::mem::take(&mut *self.sink.0.lock().expect("sink"))
        }

        fn sent(&self) -> Vec<ClientMessage> {
            self.rx
                .try_iter()
                .flat_map(|o| match o {
                    Outgoing::Message(m) => vec![m],
                    Outgoing::Batch(batch) => batch.into_messages(),
                    Outgoing::Receipts | Outgoing::Stop => Vec::new(),
                })
                .collect()
        }

        fn route(&self, message: DaemonMessage) -> Option<DaemonMessage> {
            self.router.route(&self.outbound, &self.host, message)
        }

        fn attach(&self, stream: StreamId) -> Result<(), ForwardError> {
            self.router.attach(
                &self.outbound,
                stream,
                TermId("t1".to_string()),
                options(),
                None,
            )
        }

        fn forward(&self, stream: StreamId, message: ClientMessage) -> Result<(), ForwardError> {
            self.router.forward(&self.outbound, stream, message)
        }

        /// Attaches `stream` and answers with `attached`, leaving the attachment routed to it.
        fn attached(&self, stream: StreamId, attachment: u64) {
            self.attach(stream).expect("attach");
            let request = match self.sent().pop() {
                Some(ClientMessage::Attach(a)) => a.request,
                other => panic!("expected an attach, got {other:?}"),
            };
            assert!(self
                .route(DaemonMessage::Attached(Attached {
                    request,
                    attachment: AttachmentId(attachment),
                }))
                .is_none());
            self.seen();
        }
    }

    const PAGE: &str = "00112233445566778899aabbccddeeff";

    /// Registers the tests' page on `router` and returns it. Registering it again changes nothing.
    fn page(router: &Attachments, outbound: &Outbound) -> &'static str {
        router
            .register_page(outbound, PAGE.to_string(), 1.0)
            .expect("registered");
        PAGE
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
                cell_height: 16,
            },
            observe: false,
            history: 1000,
        }
    }

    fn cursor(attachment: u64, seq: u64) -> Cursor {
        Cursor {
            attachment: AttachmentId(attachment),
            epoch: Epoch(1),
            seq: Seq(seq),
        }
    }

    fn started(attachment: u64) -> DaemonMessage {
        DaemonMessage::Started(Started {
            cursor: cursor(attachment, 0),
            backend_generation: BackendGeneration(1),
            cols: 80,
            rows: 24,
            fidelity: Fidelity::Exact,
            ordered_resizes: true,
        })
    }

    fn data(attachment: u64, seq: u64) -> DaemonMessage {
        DaemonMessage::Data(Data {
            cursor: cursor(attachment, seq),
            bytes: vec![b'x'],
        })
    }

    fn closed(attachment: u64, seq: u64) -> DaemonMessage {
        DaemonMessage::Closed(Closed {
            cursor: cursor(attachment, seq),
            reason: CloseReason::Detached,
        })
    }

    fn lost(attachment: u64, seq: u64) -> DaemonMessage {
        DaemonMessage::Lost(Lost {
            cursor: cursor(attachment, seq),
        })
    }

    fn error(request: Option<u64>, attachment: Option<u64>) -> DaemonMessage {
        DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: "boom".to_string(),
            request: request.map(RequestId),
            attachment: attachment.map(AttachmentId),
        })
    }

    fn gap(attachment: u64, request: Option<u64>) -> DaemonMessage {
        DaemonMessage::Gap(Gap {
            attachment: AttachmentId(attachment),
            request: request.map(RequestId),
        })
    }

    fn attached_reply(request: u64, attachment: u64) -> DaemonMessage {
        DaemonMessage::Attached(Attached {
            request: RequestId(request),
            attachment: AttachmentId(attachment),
        })
    }

    #[test]
    fn attach_reply_routes_to_its_stream() {
        let rig = Rig::with_streams();
        rig.attach(S1).expect("attach");
        rig.attach(S2).expect("attach");
        let requests: Vec<_> = rig
            .sent()
            .into_iter()
            .map(|m| match m {
                ClientMessage::Attach(a) => a.request.0,
                other => panic!("expected an attach, got {other:?}"),
            })
            .collect();
        assert_eq!(requests, [1, 2]);
        assert_eq!(
            rig.outbound.kind_of(&rig.host, RequestId(1)),
            Some(RequestKind::Attach)
        );
        assert!(rig.route(attached_reply(2, 20)).is_none());
        assert_eq!(rig.seen(), [(S2, Seen::Message(attached_reply(2, 20)))]);
        assert!(rig.route(attached_reply(1, 10)).is_none());
        assert_eq!(rig.seen(), [(S1, Seen::Message(attached_reply(1, 10)))]);
        rig.forward(
            S1,
            ClientMessage::Focus(Focus {
                attachment: AttachmentId(10),
            }),
        )
        .expect("routed to S1");
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(20),
                }),
            ),
            Err(ForwardError::UnknownAttachment)
        );
    }

    #[test]
    fn close_stream_detaches_once_and_acks_orphan_final_event() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.router.close_stream(&rig.outbound, S1);
        assert_eq!(
            rig.sent(),
            [ClientMessage::Detach(Detach {
                attachment: AttachmentId(10)
            })]
        );
        rig.router.close_stream(&rig.outbound, S1);
        assert!(rig.sent().is_empty());
        assert!(rig.route(data(10, 1)).is_none());
        assert!(rig.sent().is_empty());
        assert!(rig.route(closed(10, 2)).is_none());
        assert_eq!(
            rig.sent(),
            [ClientMessage::Ack(Ack {
                cursor: cursor(10, 2)
            })]
        );
        assert!(rig.seen().is_empty());
        assert!(rig.route(lost(10, 3)).is_none());
        assert!(rig.sent().is_empty());
    }

    #[test]
    fn a_reply_to_an_attach_whose_stream_closed_is_detached_not_delivered() {
        let rig = Rig::with_streams();
        rig.attach(S1).expect("attach");
        rig.sent();
        rig.router.close_stream(&rig.outbound, S1);
        assert!(rig.route(attached_reply(1, 10)).is_none());
        assert!(rig.seen().is_empty());
        assert_eq!(
            rig.sent(),
            [ClientMessage::Detach(Detach {
                attachment: AttachmentId(10)
            })]
        );
    }

    #[test]
    fn acks_are_forwarded_untouched() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.route(data(10, 1));
        let ack = ClientMessage::Ack(Ack {
            cursor: cursor(10, 1),
        });
        rig.forward(S1, ack.clone()).expect("ack");
        rig.forward(S1, ack.clone()).expect("a repeated ack");
        assert_eq!(rig.sent(), [ack.clone(), ack]);
        assert!(rig.route(data(10, 2)).is_none());
        assert_eq!(rig.seen().len(), 2);
        assert!(rig.sent().is_empty());
    }

    #[test]
    fn stream_events_route_by_attachment_in_order() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.attached(S2, 20);
        for message in [started(10), data(20, 1), data(10, 1), data(10, 2)] {
            assert!(rig.route(message).is_none());
        }
        assert_eq!(
            rig.seen(),
            [
                (S1, Seen::Message(started(10))),
                (S2, Seen::Message(data(20, 1))),
                (S1, Seen::Message(data(10, 1))),
                (S1, Seen::Message(data(10, 2))),
            ]
        );
        assert!(rig.route(data(99, 1)).is_none());
        assert!(rig.seen().is_empty());
    }

    #[test]
    fn route_stays_until_the_final_event_is_acked() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.route(closed(10, 1));
        let ack = ClientMessage::Ack(Ack {
            cursor: cursor(10, 1),
        });
        rig.forward(S1, ack.clone()).expect("the final ack");
        assert_eq!(rig.forward(S1, ack), Err(ForwardError::UnknownAttachment));
    }

    #[test]
    fn resume_gap_routes_by_request_and_finishes_route() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.router
            .resume(&rig.outbound, S1, cursor(10, 5), None)
            .expect("resume");
        assert!(matches!(
            rig.sent().as_slice(),
            [ClientMessage::Resume(r)] if r.request == RequestId(2) && r.cursor == cursor(10, 5)
        ));
        assert_eq!(
            rig.outbound.kind_of(&rig.host, RequestId(2)),
            Some(RequestKind::Resume)
        );
        assert!(rig.route(gap(10, Some(2))).is_none());
        assert_eq!(rig.seen(), [(S1, Seen::Message(gap(10, Some(2))))]);
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(10)
                })
            ),
            Err(ForwardError::UnknownAttachment)
        );
    }

    #[test]
    fn gap_with_a_request_that_is_not_pending_is_not_delivered_and_keeps_the_route() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        assert!(rig.route(gap(10, Some(99))).is_none());
        assert_eq!(rig.seen(), []);
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(10)
                })
            ),
            Ok(())
        );
    }

    #[test]
    fn resumed_reply_routes_to_its_stream() {
        let rig = Rig::with_streams();
        rig.router
            .resume(&rig.outbound, S2, cursor(10, 5), None)
            .expect("resume");
        rig.sent();
        let resumed = DaemonMessage::Resumed(Resumed {
            request: RequestId(1),
            attachment: AttachmentId(10),
            replay_through: None,
        });
        assert!(rig.route(resumed.clone()).is_none());
        assert_eq!(rig.seen(), [(S2, Seen::Message(resumed))]);
        assert!(rig.route(data(10, 6)).is_none());
        assert_eq!(rig.seen(), [(S2, Seen::Message(data(10, 6)))]);
    }

    #[test]
    fn in_order_gap_finishes_route() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.route(data(10, 1));
        assert!(rig.route(gap(10, None)).is_none());
        assert_eq!(
            rig.seen(),
            [
                (S1, Seen::Message(data(10, 1))),
                (S1, Seen::Message(gap(10, None)))
            ]
        );
        assert!(rig.route(data(10, 2)).is_none());
        assert!(rig.seen().is_empty());
    }

    #[test]
    fn error_routes_by_request_or_attachment() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.attach(S2).expect("attach");
        rig.sent();
        assert!(rig.route(error(None, Some(10))).is_none());
        assert_eq!(rig.seen(), [(S1, Seen::Message(error(None, Some(10))))]);
        assert!(rig.route(error(Some(2), None)).is_none());
        assert_eq!(rig.seen(), [(S2, Seen::Message(error(Some(2), None)))]);
        assert!(rig.route(error(Some(2), None)).is_some());
        let owner = DaemonMessage::Ownership(Ownership {
            attachment: AttachmentId(10),
            ownership_generation: OwnershipGeneration(1),
            owner: Some(AttachmentId(10)),
        });
        assert!(rig.route(owner.clone()).is_none());
        assert_eq!(rig.seen(), [(S1, Seen::Message(owner))]);
    }

    #[test]
    fn unrelated_messages_are_returned() {
        let rig = Rig::with_streams();
        let terminals = DaemonMessage::Terminals(Terminals {
            request: None,
            terminals: Vec::new(),
            spaces: Vec::new(),
            backend: BackendInfo {
                id: "herdr-core".to_string(),
                instance: Some("core-a".to_string()),
                version: None,
            },
            daemon_version: None,
        });
        assert_eq!(rig.route(terminals.clone()), Some(terminals));
        assert_eq!(rig.route(error(None, None)), Some(error(None, None)));
        assert_eq!(rig.route(error(Some(7), None)), Some(error(Some(7), None)));
        assert!(rig.seen().is_empty());
    }

    #[test]
    fn forward_rejects_attachment_of_another_stream() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        let focus = |attachment| {
            ClientMessage::Focus(Focus {
                attachment: AttachmentId(attachment),
            })
        };
        assert_eq!(
            rig.forward(S2, focus(10)),
            Err(ForwardError::UnknownAttachment)
        );
        assert_eq!(
            rig.forward(StreamId(9), focus(10)),
            Err(ForwardError::UnknownStream)
        );
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::WatchTerminals(combine_protocol::WatchTerminals {
                    request: RequestId(1)
                })
            ),
            Err(ForwardError::Invalid)
        );
        assert!(rig.sent().is_empty());
    }

    #[test]
    fn input_is_split_into_max_input_chunk_frames_in_order() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        let mut bytes = vec![1; MAX_INPUT_CHUNK];
        bytes.extend([2; 3]);
        rig.forward(
            S1,
            ClientMessage::Input(Input {
                attachment: AttachmentId(10),
                bytes,
            }),
        )
        .expect("input");
        let sent = rig.sent();
        let lengths: Vec<_> = sent
            .iter()
            .map(|m| match m {
                ClientMessage::Input(i) => (i.attachment.0, i.bytes.len(), i.bytes[0]),
                other => panic!("expected input, got {other:?}"),
            })
            .collect();
        assert_eq!(lengths, [(10, MAX_INPUT_CHUNK, 1), (10, 3, 2)]);
    }

    fn paste(
        rig: &Rig,
        stream: StreamId,
        attachment: u64,
        len: usize,
    ) -> Result<RequestId, ForwardError> {
        rig.router.paste_image(
            &rig.outbound,
            stream,
            AttachmentId(attachment),
            ImageFormat::Png,
            vec![7; len],
        )
    }

    #[test]
    fn paste_image_refuses_in_order_and_sends_nothing() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        assert_eq!(
            paste(&rig, StreamId(99), 10, 1),
            Err(ForwardError::UnknownStream)
        );
        assert_eq!(paste(&rig, S2, 10, 1), Err(ForwardError::UnknownAttachment));
        assert_eq!(paste(&rig, S1, 11, 1), Err(ForwardError::UnknownAttachment));
        assert_eq!(paste(&rig, S1, 10, 0), Err(ForwardError::Invalid));
        assert!(rig.sent().is_empty());
        let mut disconnected = Rig::with_streams();
        disconnected.registration = None;
        disconnected.router.session_ended(&disconnected.host);
        assert_eq!(
            paste(&disconnected, S1, 10, 1),
            Err(ForwardError::NotConnected)
        );
    }

    #[test]
    fn an_image_over_the_cap_is_too_large_and_one_at_the_cap_is_sent() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        assert_eq!(
            paste(&rig, S1, 10, MAX_IMAGE_PASTE_BYTES as usize + 1),
            Err(ForwardError::TooLarge)
        );
        assert!(rig.sent().is_empty());
        paste(&rig, S1, 10, MAX_IMAGE_PASTE_BYTES as usize).expect("at the cap");
        assert!(!rig.sent().is_empty());
    }

    #[test]
    fn paste_image_adds_nothing_to_pending_and_forward_still_refuses_image_data() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        let request = paste(&rig, S1, 10, 3).expect("sent");
        assert_eq!(
            rig.outbound.kind_of(&rig.host, request),
            Some(RequestKind::TerminalAction)
        );
        let error = ErrorMessage {
            request: Some(request),
            code: ErrorCode::NotOwner,
            message: "not the owner".to_string(),
            attachment: None,
        };
        let routed = rig.route(DaemonMessage::Error(error.clone()));
        assert_eq!(routed, Some(DaemonMessage::Error(error)));
        assert!(rig.seen().is_empty());
        let data = ClientMessage::ImageData(ImageData {
            request,
            bytes: vec![1],
        });
        assert_eq!(rig.forward(S1, data), Err(ForwardError::Invalid));
    }

    #[test]
    fn a_stream_on_host_b_pastes_only_to_host_b_in_contiguous_chunks() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        let host_b = host_id(HOST_B);
        let (rx_b, _registration_b) = connect(&rig.outbound, &rig.router, &host_b);
        let page = page(&rig.router, &rig.outbound);
        let s3 = StreamId(3);
        rig.router
            .open_stream(s3, host_b.clone(), page)
            .expect("opened");
        rig.router
            .attach(&rig.outbound, s3, TermId("t1".to_string()), options(), None)
            .expect("attach");
        let attach = match rx_b.try_iter().last() {
            Some(Outgoing::Message(ClientMessage::Attach(a))) => a,
            other => panic!("expected an attach, got {other:?}"),
        };
        rig.router.route(
            &rig.outbound,
            &host_b,
            DaemonMessage::Attached(Attached {
                request: attach.request,
                attachment: AttachmentId(20),
            }),
        );
        rig.sent();
        let len = 2 * MAX_IMAGE_CHUNK + 1;
        let request = rig
            .router
            .paste_image(
                &rig.outbound,
                s3,
                AttachmentId(20),
                ImageFormat::Jpeg,
                vec![9; len],
            )
            .expect("sent");
        assert!(rig.sent().is_empty(), "host A hears nothing");
        let sent: Vec<ClientMessage> = rx_b
            .try_iter()
            .flat_map(|o| match o {
                Outgoing::Message(m) => vec![m],
                Outgoing::Batch(batch) => batch.into_messages(),
                Outgoing::Receipts | Outgoing::Stop => Vec::new(),
            })
            .collect();
        assert_eq!(sent.len(), 4);
        assert_eq!(
            sent[0],
            ClientMessage::PasteImage(PasteImage {
                request,
                attachment: AttachmentId(20),
                format: ImageFormat::Jpeg,
                size: len as u64,
            })
        );
        let lengths: Vec<_> = sent[1..]
            .iter()
            .map(|m| match m {
                ClientMessage::ImageData(d) => (d.request, d.bytes.len()),
                other => panic!("expected image data, got {other:?}"),
            })
            .collect();
        assert_eq!(
            lengths,
            [
                (request, MAX_IMAGE_CHUNK),
                (request, MAX_IMAGE_CHUNK),
                (request, 1)
            ]
        );
    }

    #[test]
    fn a_second_image_is_refused_while_the_first_is_still_queued() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.attached(S2, 11);
        paste(&rig, S1, 10, 3).expect("the first image is queued");
        let second = paste(&rig, S2, 11, 3);
        assert!(second.is_err(), "a second image queued: {second:?}");
        assert_eq!(second, Err(ForwardError::ImageBusy));
        // Only the first image's frames are queued.
        assert_eq!(rig.sent().len(), 2);
        // Writing (here, draining) the first releases the host's budget.
        paste(&rig, S2, 11, 3).expect("the budget came back once the first left the queue");
    }

    #[test]
    fn an_image_paste_is_one_item_on_the_queue() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        paste(&rig, S1, 10, 2 * MAX_IMAGE_CHUNK + 1).expect("sent");
        // One item: no other producer's message can land between its frames.
        assert_eq!(rig.rx.try_iter().count(), 1);
        let other = rig.outbound.send_untracked(
            &rig.host,
            ClientMessage::Detach(Detach {
                attachment: AttachmentId(10),
            }),
        );
        other.expect("another producer still sends");
        let request = paste(&rig, S1, 10, MAX_IMAGE_CHUNK + 1).expect("the budget came back");
        rig.outbound
            .send_untracked(
                &rig.host,
                ClientMessage::Detach(Detach {
                    attachment: AttachmentId(10),
                }),
            )
            .expect("sent");
        let items: Vec<Outgoing> = rig.rx.try_iter().collect();
        assert_eq!(items.len(), 3);
        match &items[1] {
            Outgoing::Batch(batch) => {
                assert_eq!(batch.messages().len(), 3);
                assert!(matches!(batch.messages()[0], ClientMessage::PasteImage(_)));
                assert!(batch.messages()[1..]
                    .iter()
                    .all(|m| matches!(m, ClientMessage::ImageData(d) if d.request == request)));
            }
            other => panic!("expected the image batch, got {other:?}"),
        }
    }

    #[test]
    fn automatic_reply_over_the_limit_is_too_large() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        let reply = |len| {
            ClientMessage::AutomaticReply(AutomaticReply {
                attachment: AttachmentId(10),
                epoch: Epoch(1),
                ownership_generation: OwnershipGeneration(1),
                bytes: vec![0; len],
            })
        };
        assert_eq!(
            rig.forward(S1, reply(MAX_AUTOMATIC_REPLY + 1)),
            Err(ForwardError::TooLarge)
        );
        assert!(rig.sent().is_empty());
        rig.forward(S1, reply(MAX_AUTOMATIC_REPLY))
            .expect("at the limit");
        assert_eq!(rig.sent().len(), 1);
    }

    #[test]
    fn no_detach_or_ack_for_an_attachment_routed_to_an_open_stream() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.route(started(10));
        rig.route(data(10, 1));
        rig.route(closed(10, 2));
        rig.router.close_stream(&rig.outbound, S2);
        rig.router
            .open_stream(S2, rig.host.clone(), page(&rig.router, &rig.outbound))
            .expect("opened");
        assert!(rig.sent().is_empty());
        let sent_by_the_panel = ClientMessage::Detach(Detach {
            attachment: AttachmentId(10),
        });
        rig.forward(S1, sent_by_the_panel.clone()).expect("detach");
        rig.forward(S1, sent_by_the_panel.clone()).expect("detach");
        assert_eq!(rig.sent(), [sent_by_the_panel.clone(), sent_by_the_panel]);
        rig.router.close_stream(&rig.outbound, S1);
        // Amended with the driver's authorization (driver-authorization-b-delivery.md): the
        // final event was delivered and never acked, so closing the stream sends the final ack.
        assert_eq!(
            rig.sent(),
            [ClientMessage::Ack(Ack {
                cursor: cursor(10, 2)
            })]
        );
    }

    #[test]
    fn closing_after_detach_and_final_event_sends_the_final_ack_and_no_second_detach() {
        for close_all in [false, true] {
            let rig = Rig::with_streams();
            rig.attached(S1, 10);
            rig.forward(
                S1,
                ClientMessage::Detach(Detach {
                    attachment: AttachmentId(10),
                }),
            )
            .expect("detach");
            assert!(rig
                .route(DaemonMessage::Closed(Closed {
                    cursor: cursor(10, 1),
                    reason: CloseReason::Detached,
                }))
                .is_none());
            rig.sent();
            if close_all {
                rig.router.close_all_streams(&rig.outbound);
            } else {
                rig.router.close_stream(&rig.outbound, S1);
            }
            assert_eq!(
                rig.sent(),
                [ClientMessage::Ack(Ack {
                    cursor: cursor(10, 1)
                })]
            );
            assert!(rig.router.state().host(&rig.host).routes.is_empty());
        }
    }

    #[test]
    fn close_all_streams_orphans_every_attachment() {
        let rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.attached(S2, 20);
        rig.router.close_all_streams(&rig.outbound);
        let mut detached: Vec<_> = rig
            .sent()
            .into_iter()
            .map(|m| match m {
                ClientMessage::Detach(d) => d.attachment.0,
                other => panic!("expected detach, got {other:?}"),
            })
            .collect();
        detached.sort_unstable();
        assert_eq!(detached, [10, 20]);
        assert_eq!(rig.attach(S1), Err(ForwardError::UnknownStream));
    }

    #[test]
    fn an_open_from_a_page_that_ended_is_refused_and_records_nothing() {
        let rig = Rig::new();
        let old = page(&rig.router, &rig.outbound);
        rig.router
            .open_stream(S1, rig.host.clone(), old)
            .expect("the current page opens");
        // A reload: every stream closes and the page ends.
        assert_eq!(rig.router.close_all_streams(&rig.outbound), [S1]);
        rig.seen();
        rig.sent();

        // The old document sent this before it was torn down; it arrives after the reload,
        // before the new document registers and after it.
        assert_eq!(
            rig.router.open_stream(S2, rig.host.clone(), old),
            Err(StalePage)
        );
        let new = "ffeeddccbbaa99887766554433221100";
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, new.to_string(), 2.0),
            Ok(Vec::new())
        );
        assert_eq!(
            rig.router.open_stream(S2, rig.host.clone(), old),
            Err(StalePage)
        );
        assert!(rig.seen().is_empty(), "a refused open is told nothing");
        assert_eq!(rig.attach(S2), Err(ForwardError::UnknownStream));
        assert!(rig.sent().is_empty(), "nothing reached the daemon");

        // The new document's own open works.
        rig.router
            .open_stream(S2, rig.host.clone(), new)
            .expect("the new page opens");
        assert_eq!(rig.attach(S2), Ok(()));
    }

    #[test]
    fn a_page_that_never_registered_opens_nothing() {
        let rig = Rig::new();
        assert_eq!(
            rig.router.open_stream(S1, rig.host.clone(), PAGE),
            Err(StalePage)
        );
        assert!(rig.seen().is_empty());
    }

    /// The old document's registration was still on its way at the reload and is handled after
    /// it, before the new document's. It is later than every earlier registration, so it is
    /// current until the new document's arrives; that one is later still, and closes whatever
    /// the old page opened in between, as a reload does.
    #[test]
    fn a_late_old_registration_is_superseded_by_the_newer_document() {
        let rig = Rig::new();
        page(&rig.router, &rig.outbound);
        rig.router.close_all_streams(&rig.outbound);
        let old = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, old.to_string(), 2.0),
            Ok(Vec::new())
        );
        rig.router
            .open_stream(S1, rig.host.clone(), old)
            .expect("the late old registration is current for now");
        rig.attached(S1, 10);

        let new = "fedcba9876543210fedcba9876543210";
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, new.to_string(), 3.0),
            Ok(vec![S1]),
            "the superseded page's stream is returned, to release its channel"
        );
        assert_eq!(
            rig.sent(),
            [ClientMessage::Detach(Detach {
                attachment: AttachmentId(10)
            })],
            "the old page's attachment is finished as an orphan"
        );
        assert_eq!(rig.attach(S1), Err(ForwardError::UnknownStream));
        assert_eq!(
            rig.router.open_stream(S2, rig.host.clone(), old),
            Err(StalePage)
        );
        rig.router
            .open_stream(S2, rig.host.clone(), new)
            .expect("the new page opens");

        // The new document registering again keeps its streams.
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, new.to_string(), 3.0),
            Ok(Vec::new())
        );
        assert_eq!(rig.attach(S2), Ok(()));
    }

    /// IPC from the webview isn't handled in send order: the old document's registration can
    /// arrive after the new document's. It is earlier, so it is refused, and the new page and
    /// its stream stay.
    #[test]
    fn a_delayed_old_registration_after_the_newer_one_is_refused() {
        let rig = Rig::new();
        page(&rig.router, &rig.outbound);
        rig.router.close_all_streams(&rig.outbound);
        let new = "fedcba9876543210fedcba9876543210";
        rig.router
            .register_page(&rig.outbound, new.to_string(), 3.0)
            .expect("the new document registers");
        rig.router
            .open_stream(S2, rig.host.clone(), new)
            .expect("the new page opens");
        rig.seen();

        let old = "0123456789abcdef0123456789abcdef";
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, old.to_string(), 2.0),
            Err(StalePage)
        );
        assert_eq!(
            rig.router.open_stream(S1, rig.host.clone(), old),
            Err(StalePage)
        );
        assert_eq!(rig.attach(S2), Ok(()), "the new page's stream survives");
    }

    /// After a reload the next registration must still be later than the page that ended, and a
    /// registration as old as the current one, under another ID, is refused.
    #[test]
    fn a_registration_must_be_later_than_every_one_accepted_before() {
        let rig = Rig::new();
        let first = "0123456789abcdef0123456789abcdef";
        rig.router
            .register_page(&rig.outbound, first.to_string(), 5.0)
            .expect("the first page");
        let twin = "1123456789abcdef0123456789abcdef";
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, twin.to_string(), 5.0),
            Err(StalePage),
            "the same time origin under another ID"
        );
        rig.router.close_all_streams(&rig.outbound);
        assert_eq!(
            rig.router
                .register_page(&rig.outbound, twin.to_string(), 4.0),
            Err(StalePage),
            "earlier than the page that ended"
        );
        rig.router
            .register_page(&rig.outbound, twin.to_string(), 6.0)
            .expect("a later page");
    }

    #[test]
    fn session_start_reports_connected() {
        let sink = Arc::new(RecordingSink::default());
        let router = Attachments::new(sink.clone());
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        router
            .open_stream(S1, host.clone(), page(&router, &Outbound::default()))
            .expect("opened");
        assert_eq!(
            router.attach(&outbound, S1, TermId("t".to_string()), options(), None),
            Err(ForwardError::NotConnected)
        );
        let (_rx, _registration) = connect(&outbound, &router, &host);
        router
            .open_stream(S2, host, page(&router, &Outbound::default()))
            .expect("opened");
        let seen = std::mem::take(&mut *sink.0.lock().expect("sink"));
        assert_eq!(seen, [(S1, down()), (S1, up()), (S2, up()),]);
    }

    #[test]
    fn a_session_reports_the_instance_it_started_with_and_forgets_it_at_its_end() {
        let sink = Arc::new(RecordingSink::default());
        let router = Attachments::new(sink.clone());
        let host = host_id(HOST_A);
        router
            .open_stream(S1, host.clone(), page(&router, &Outbound::default()))
            .expect("opened");
        let first = router.session_started(&host, Some("core-a".to_string()));
        router.session_ended_by(&host, first);
        router.session_started(&host, Some("core-b".to_string()));
        router
            .open_stream(S2, host.clone(), page(&router, &Outbound::default()))
            .expect("opened");
        router.session_ended(&host);
        router.session_started(&host, None);
        let seen = std::mem::take(&mut *sink.0.lock().expect("sink"));
        assert_eq!(
            seen,
            [
                (S1, down()),
                (S1, Seen::Connection(true, Some("core-a".to_string()))),
                (S1, down()),
                (S1, Seen::Connection(true, Some("core-b".to_string()))),
                (S2, Seen::Connection(true, Some("core-b".to_string()))),
                (S1, down()),
                (S2, down()),
                (S1, Seen::Connection(true, None)),
                (S2, Seen::Connection(true, None)),
            ]
        );
    }

    #[test]
    fn an_instance_learned_later_reaches_the_streams_and_keeps_the_sessions_routes() {
        let rig = Rig::with_streams();
        let host = rig.host.clone();
        rig.router.session_ended(&host);
        let session = rig.router.session_started(&host, None);
        rig.attached(S1, 10);
        rig.seen();
        rig.router
            .instance_learned(&host, session + 1, "core-x".to_string());
        assert!(
            rig.seen().is_empty(),
            "another session's list changes nothing"
        );
        rig.router
            .instance_learned(&host, session, "core-b".to_string());
        let core_b = || Seen::Connection(true, Some("core-b".to_string()));
        assert_eq!(rig.seen(), [(S1, core_b()), (S2, core_b())]);
        rig.router
            .instance_learned(&host, session, "core-c".to_string());
        assert!(rig.seen().is_empty(), "the first instance stays");
        rig.router
            .open_stream(StreamId(3), host.clone(), page(&rig.router, &rig.outbound))
            .expect("opened");
        assert_eq!(rig.seen(), [(StreamId(3), core_b())]);
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(10)
                })
            ),
            Ok(()),
            "the route made before the instance was learned survives"
        );
    }

    #[test]
    fn an_attach_and_a_resume_carry_the_expected_instance() {
        let rig = Rig::with_streams();
        rig.router
            .attach(
                &rig.outbound,
                S1,
                TermId("t1".to_string()),
                options(),
                Some("core-a".to_string()),
            )
            .expect("attach");
        rig.router
            .resume(&rig.outbound, S2, cursor(10, 5), Some("core-a".to_string()))
            .expect("resume");
        let sent = rig.sent();
        let [ClientMessage::Attach(attach), ClientMessage::Resume(resume)] = sent.as_slice() else {
            panic!("expected an attach and a resume, got {sent:?}");
        };
        assert_eq!(attach.instance.as_deref(), Some("core-a"));
        assert_eq!(resume.instance.as_deref(), Some("core-a"));
    }

    #[test]
    fn session_end_clears_routes_and_reports_disconnected() {
        let mut rig = Rig::with_streams();
        rig.attached(S1, 10);
        rig.registration = None;
        rig.router.session_ended(&rig.host);
        assert_eq!(rig.seen(), [(S1, down()), (S2, down())]);
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(10)
                })
            ),
            Err(ForwardError::UnknownAttachment)
        );
        assert_eq!(rig.attach(S1), Err(ForwardError::NotConnected));
        assert!(rig.route(data(10, 1)).is_none());
        assert!(rig.seen().is_empty());
    }

    #[test]
    fn a_failed_send_leaves_no_pending_request() {
        let mut rig = Rig::with_streams();
        let (tx, rx) = mpsc::channel();
        drop(rx);
        rig.registration = Some(rig.outbound.register(&rig.host, tx));
        assert_eq!(rig.attach(S1), Err(ForwardError::NotConnected));
        assert!(rig.route(attached_reply(1, 10)).is_none());
        assert!(rig.seen().is_empty());
        assert!(rig
            .route(error(Some(1), None))
            .is_some_and(|m| m == error(Some(1), None)));
    }

    #[test]
    fn a_reply_from_an_earlier_session_is_not_delivered() {
        let mut rig = Rig::with_streams();
        rig.attach(S1).expect("attach");
        rig.registration = None;
        rig.router.session_ended(&rig.host);
        let (rx, registration) = connect(&rig.outbound, &rig.router, &rig.host);
        rig.rx = rx;
        rig.registration = Some(registration);
        rig.seen();
        assert!(rig.route(attached_reply(1, 10)).is_none());
        assert!(rig.route(gap(10, Some(1))).is_none());
        assert!(rig.seen().is_empty());
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(10)
                })
            ),
            Err(ForwardError::UnknownAttachment)
        );
    }

    #[test]
    fn a_reply_is_delivered_once_and_only_to_the_stream_that_asked() {
        let rig = Rig::with_streams();
        rig.attach(S1).expect("attach");
        assert!(rig.route(attached_reply(1, 10)).is_none());
        assert_eq!(rig.seen(), [(S1, Seen::Message(attached_reply(1, 10)))]);
        assert!(rig.route(attached_reply(1, 11)).is_none());
        assert!(rig.seen().is_empty());
        assert_eq!(
            rig.forward(
                S1,
                ClientMessage::Focus(Focus {
                    attachment: AttachmentId(11)
                })
            ),
            Err(ForwardError::UnknownAttachment)
        );
    }

    #[test]
    fn closing_a_stream_after_the_final_event_sends_the_final_ack_and_no_detach() {
        for final_event in [closed(10, 3), lost(10, 3)] {
            let rig = Rig::with_streams();
            rig.attached(S1, 10);
            assert!(rig.route(final_event).is_none());
            rig.seen();
            rig.router.close_stream(&rig.outbound, S1);
            assert_eq!(
                rig.sent(),
                [ClientMessage::Ack(Ack {
                    cursor: cursor(10, 3)
                })]
            );
            assert!(rig.route(data(10, 4)).is_none());
            assert!(rig.sent().is_empty());
            assert!(rig.router.state().host(&rig.host).routes.is_empty());
        }
    }
}

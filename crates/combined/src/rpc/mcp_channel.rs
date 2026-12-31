//! One MCP channel: the plain thread that runs a connection's tool calls, and the link the
//! server loop keeps to it. The loop never blocks on a call: it hands each request over to a
//! bounded queue, and the thread's replies come back through the loop's inbox. A cancel removes
//! a waiting request, or marks the running one so only its reply is dropped; the call itself is
//! never cut short.

use std::cell::Cell;
use std::collections::VecDeque;
use std::io;
#[cfg(feature = "test-support")]
use std::sync::atomic::AtomicUsize;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use combine_protocol::{DroppedNotice, JsonRpcMessage, PageHosts, PageTask, TermId};
use tokio::sync::mpsc::Sender;

use super::connection::ConnEvent;
use super::panel_calls::PanelHandle;
use crate::core::{
    sample_data_lines_json, sample_lines_json, AgentItem, AskedPage, CallSource, CallerMatch,
    ClientRender, ConnectionId, EmitRefusal, EventLimits, EventPoll, EventStreamOpened,
    EventStreamRefusal, EventStreamSpec, EventType, Kind, ListedKind, PageDriveEnd, PanelApiError,
    PanelCreate, PanelList, PanelUpdate, PanelView, PluginEventTopics, PluginPanelStatus,
    RefreshRefusal, Refreshed, ResolvedCaller, Responded, SubscribeRefusal, Subscribed,
    TokenBucket, TopicList, TrackerCall, TrackerRefusal,
};
use crate::mcp_server::{
    CancelKey, ChannelSpace, McpAudit, McpOptions, McpServer, PanelApi, RespondArgs, RespondError,
};
use crate::model::{ContentHash, EventCursor, KindRef, Millis, SpaceId, SpaceLayout};
use crate::ports::{
    BlockCheck, BlockReply, DiagramCheck, LoaderEngine, LoaderEngineError, LoaderRequest,
    LoaderRun, SourceCatalog, StreamMode, WallClock,
};

/// The server loop's end of a channel. Dropping it closes the channel.
pub(super) struct McpLink {
    queue: Arc<Queue>,
    closed: Arc<AtomicBool>,
    /// The channel's space now.
    space: ChannelSpace,
    /// For a channel opened for a verified terminal: the terminal, whose space the server loop
    /// moves the channel's with. `None` for a channel that keeps its space.
    follows: Option<TermId>,
    /// The caller's folder, where a stamped call may act.
    folder: Option<SpaceId>,
    /// Debited only by the server loop. A new binding is still the same channel.
    pub(super) emit_bucket: TokenBucket,
    /// `None` until enrollment; an enrolled channel can have an empty catalogue (`Some(None)`).
    pub(super) events_baseline: Option<Option<ContentHash>>,
}

/// What became of a request offered to the tool thread.
pub(super) enum Offer {
    Queued,
    /// More requests are waiting than the channel's queue holds.
    Full,
    /// The tool thread has ended.
    Gone,
    /// The request's id is in flight with an `events/stream`: the request waits or runs under
    /// that id, and one of the two opens a stream. It is handed back, unqueued.
    InFlight(JsonRpcMessage),
}

/// A request waiting for the tool thread, with the key of its id when it has one.
struct Queued {
    message: JsonRpcMessage,
    key: Option<CancelKey>,
    /// The request is an `events/stream`.
    stream: bool,
}

/// The call the tool thread is running.
struct Running {
    key: Option<CancelKey>,
    stream: bool,
    cancelled: bool,
}

#[derive(Default)]
struct Waiting {
    requests: VecDeque<Queued>,
    running: Option<Running>,
    /// The link is gone: nothing more is offered.
    hung_up: bool,
    /// The tool thread has ended: nothing more is taken.
    ended: bool,
}

/// The channel's bounded queue. Only requests that wait count toward its capacity. The lock is
/// never held across a call.
struct Queue {
    waiting: Mutex<Waiting>,
    ready: Condvar,
    capacity: usize,
}

impl Queue {
    fn new(capacity: usize) -> Queue {
        Queue {
            waiting: Mutex::new(Waiting::default()),
            ready: Condvar::new(),
            capacity,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Waiting> {
        self.waiting.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Queues `message` unless its id is in flight with an `events/stream` (`stream` is whether
    /// `message` is one): a waiting or running request with the same key, where either of the
    /// two opens a stream. The check and the push happen under one lock, so a request that is
    /// taken meanwhile is still seen as running.
    fn offer(&self, message: JsonRpcMessage, key: Option<CancelKey>, stream: bool) -> Offer {
        let mut waiting = self.lock();
        if waiting.ended {
            return Offer::Gone;
        }
        if let Some(key) = &key {
            let running = waiting.running.iter().map(|r| (&r.key, r.stream));
            let queued = waiting.requests.iter().map(|q| (&q.key, q.stream));
            let shared = running.chain(queued).any(|(other, other_stream)| {
                other.as_ref() == Some(key) && (stream || other_stream)
            });
            if shared {
                return Offer::InFlight(message);
            }
        }
        if waiting.requests.len() >= self.capacity {
            return Offer::Full;
        }
        waiting.requests.push_back(Queued {
            message,
            key,
            stream,
        });
        self.ready.notify_one();
        Offer::Queued
    }

    /// Drops every waiting request whose id has this key unrun, and marks the running one. A
    /// string id is matched by its decoded text and a number by its JSON text (`CancelKey`), and
    /// nothing is remembered: a cancel for a finished or unknown id changes nothing.
    fn cancel(&self, key: &CancelKey) {
        let mut waiting = self.lock();
        waiting
            .requests
            .retain(|queued| queued.key.as_ref() != Some(key));
        if let Some(running) = waiting.running.as_mut() {
            if running.key.as_ref() == Some(key) {
                running.cancelled = true;
            }
        }
    }

    /// Whether the running call was cancelled: the server loop asks this when the tool thread's
    /// `events/stream` reaches it, and opens nothing for a cancelled one.
    fn running_cancelled(&self) -> bool {
        self.lock()
            .running
            .as_ref()
            .is_some_and(|running| running.cancelled)
    }

    /// Blocks for the next request and makes it the running one. `None` once the link is gone
    /// and nothing waits.
    fn take(&self) -> Option<JsonRpcMessage> {
        let mut waiting = self.lock();
        loop {
            if let Some(Queued {
                message,
                key,
                stream,
            }) = waiting.requests.pop_front()
            {
                waiting.running = Some(Running {
                    key,
                    stream,
                    cancelled: false,
                });
                return Some(message);
            }
            if waiting.hung_up {
                return None;
            }
            waiting = self
                .ready
                .wait(waiting)
                .unwrap_or_else(PoisonError::into_inner);
        }
    }

    /// Ends the running call and says whether it was cancelled.
    fn finish(&self) -> bool {
        self.lock()
            .running
            .take()
            .is_some_and(|running| running.cancelled)
    }

    fn hang_up(&self) {
        self.lock().hung_up = true;
        self.ready.notify_one();
    }

    fn end(&self) {
        let mut waiting = self.lock();
        waiting.ended = true;
        waiting.requests.clear();
    }
}

impl McpLink {
    /// The verified terminal the channel was opened for.
    pub(super) fn follows(&self) -> Option<&TermId> {
        self.follows.as_ref()
    }

    /// Hands `message` to the tool thread without waiting. `key` is the key of its request id,
    /// which a cancel matches, and `stream` is whether it is an `events/stream`.
    pub(super) fn offer(
        &self,
        message: JsonRpcMessage,
        key: Option<CancelKey>,
        stream: bool,
    ) -> Offer {
        self.queue.offer(message, key, stream)
    }

    /// Whether the call the tool thread is running was cancelled.
    pub(super) fn running_cancelled(&self) -> bool {
        self.queue.running_cancelled()
    }

    /// Cancels the requests whose id has this key.
    pub(super) fn cancel(&self, key: &CancelKey) {
        self.queue.cancel(key);
    }

    /// The new space of a channel whose verified terminal moved to another absolute folder.
    /// The loop prepares that space before moving the channel.
    pub(super) fn next_space(
        &self,
        space_of: impl Fn(&TermId) -> Option<SpaceId>,
    ) -> Option<SpaceId> {
        space_of(self.follows.as_ref()?)
            .filter(|now| now.0.starts_with('/') && *now != self.space())
    }

    /// The folder a stamped call of the channel has acted in instead of its space.
    pub(super) fn visited(&self) -> Option<SpaceId> {
        self.space.visited()
    }

    /// The caller's folder: a stamped call of the channel may act there at any time.
    pub(super) fn folder(&self) -> Option<&SpaceId> {
        self.folder.as_ref()
    }

    pub(super) fn move_to(&self, space: SpaceId) {
        self.space.set(space);
    }

    /// The space the channel answers for now.
    pub(super) fn space(&self) -> SpaceId {
        self.space.latest()
    }

    /// Sets the closed flag: the tool thread runs nothing more.
    pub(super) fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

impl Drop for McpLink {
    /// Removing the connection closes its channel.
    fn drop(&mut self) {
        self.close();
        self.queue.hang_up();
    }
}

pub(super) struct ChannelStart {
    pub conn: ConnectionId,
    pub caller: ResolvedCaller,
    pub panels: PanelHandle,
    pub inbox: Sender<ConnEvent>,
    pub audit: Arc<dyn McpAudit>,
    pub loader: Arc<dyn LoaderEngine>,
    pub diagram_check: Arc<dyn DiagramCheck>,
    /// Stamps `run_loader`'s sample lines with when they were read.
    pub wall: Arc<dyn WallClock>,
    pub options: McpOptions,
    /// The space event bounds the channel's limiter follows.
    pub events: EventLimits,
    pub now: Millis,
    /// How many requests may wait for the thread.
    pub queue: usize,
    /// Test builds only: counts the `events/stream` requests the thread hands to the loop.
    #[cfg(feature = "test-support")]
    pub event_stream_handoffs: Arc<AtomicUsize>,
}

/// Spawns the tool thread `combined-mcp-<conn>`.
pub(super) fn start(start: ChannelStart) -> io::Result<McpLink> {
    let ChannelStart {
        conn,
        caller,
        panels,
        inbox,
        audit,
        loader,
        diagram_check,
        wall,
        options,
        events,
        now,
        queue,
        #[cfg(feature = "test-support")]
        event_stream_handoffs,
    } = start;
    let queue = Arc::new(Queue::new(queue));
    let thread_queue = Arc::clone(&queue);
    let space = ChannelSpace::new(caller.space.clone());
    let follows = match (caller.by, &caller.terminal) {
        (CallerMatch::Terminal, Some(terminal)) => Some(terminal.clone()),
        _ => None,
    };
    let link_space = space.clone();
    let folder = caller.folder.clone();
    let closed = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&closed);
    thread::Builder::new()
        .name(format!("combined-mcp-{}", conn.0))
        .spawn(move || {
            let _ended = Ended {
                conn,
                inbox: inbox.clone(),
            };
            let api = SpacePanels {
                space: space.clone(),
                conn,
                handle: panels,
                loader,
                diagram_check,
                wall,
                events_enrolled: Cell::new(false),
                #[cfg(feature = "test-support")]
                event_stream_handoffs,
            };
            let server = McpServer::new(caller, options, audit)
                .with_space(space)
                .with_events(events);
            serve(&thread_queue, &flag, &server, &api, |reply| {
                inbox
                    .blocking_send(ConnEvent::McpReply(conn, reply))
                    .is_ok()
            });
        })?;
    Ok(McpLink {
        queue,
        closed,
        space: link_space,
        follows,
        folder,
        emit_bucket: TokenBucket::full(events.emit_per_sec, events.emit_burst, now),
        events_baseline: None,
    })
}

/// Runs the channel's requests one at a time, in arrival order, until the channel closes or
/// `deliver` says the server is gone.
///
/// `take` keeps handing out waiting requests after the link has dropped, so the closed flag,
/// not the end of the queue, is what stops a removed connection's calls. It is checked after
/// each `take` and after each call: a reply that finished after the flag was set is dropped,
/// whatever the call was, so nothing is written for a connection that is gone. A call that was
/// cancelled while it ran has finished all its work; only its reply is dropped.
fn serve(
    queue: &Queue,
    closed: &AtomicBool,
    server: &McpServer,
    api: &dyn PanelApi,
    mut deliver: impl FnMut(JsonRpcMessage) -> bool,
) {
    struct EndOnExit<'a>(&'a Queue);
    impl Drop for EndOnExit<'_> {
        fn drop(&mut self) {
            self.0.end();
        }
    }
    let _end = EndOnExit(queue);
    while let Some(message) = queue.take() {
        if closed.load(Ordering::SeqCst) {
            return;
        }
        let reply = server.handle(message.as_str(), api, closed);
        let cancelled = queue.finish();
        if closed.load(Ordering::SeqCst) {
            return;
        }
        if cancelled {
            continue;
        }
        if let Some(reply) = reply {
            if !deliver(reply) {
                return;
            }
        }
    }
}

/// Tells the server loop the thread ended, however it ended, a panic included.
struct Ended {
    conn: ConnectionId,
    inbox: Sender<ConnEvent>,
}

impl Drop for Ended {
    fn drop(&mut self) {
        let _ = self.inbox.blocking_send(ConnEvent::McpEnded(self.conn));
    }
}

/// One space's panel API over the server's panel channel. Every call blocks, so it runs only on
/// the tool thread. Each call goes to the channel's space as it is when the call is made.
struct SpacePanels {
    space: ChannelSpace,
    /// The connection whose channel this is: the owner of the subscriptions it makes.
    conn: ConnectionId,
    handle: PanelHandle,
    loader: Arc<dyn LoaderEngine>,
    diagram_check: Arc<dyn DiagramCheck>,
    wall: Arc<dyn WallClock>,
    events_enrolled: Cell<bool>,
    #[cfg(feature = "test-support")]
    event_stream_handoffs: Arc<AtomicUsize>,
}

impl PanelApi for SpacePanels {
    fn selected_status(
        &self,
        id: &str,
        revision: Option<u64>,
        selector: crate::core::StatusSelector,
    ) -> Result<crate::core::SelectedPanelStatus, crate::core::SelectedStatusRefusal> {
        self.handle
            .selected_status(&self.space.get(), id, revision, selector)
    }

    fn refresh_selected(
        &self,
        panel: &str,
        input: Option<crate::core::SelectionContext>,
    ) -> Result<Refreshed, crate::core::SelectionRefreshRefusal> {
        self.handle
            .refresh_selected(&self.space.get(), panel, input)
    }

    fn create(&self, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        self.create_by(create, None)
    }

    fn create_by(
        &self,
        create: PanelCreate,
        creator: Option<TermId>,
    ) -> Result<PanelView, PanelApiError> {
        self.handle
            .create_for_agent(&self.space.get(), create, creator)
    }

    fn respond(&self, args: RespondArgs) -> Result<Responded, RespondError> {
        self.handle.respond(&self.space.get(), args)
    }

    fn tracker(
        &self,
        by: Option<TermId>,
        call: TrackerCall,
    ) -> Result<Result<AgentItem, TrackerRefusal>, PanelApiError> {
        self.handle.tracker(&self.space.get(), by, call)
    }

    fn tracker_list(&self, by: Option<TermId>) -> Result<Vec<AgentItem>, PanelApiError> {
        self.handle.tracker_list(&self.space.get(), by)
    }

    fn layout(&self) -> Result<SpaceLayout, PanelApiError> {
        self.handle.layout(&self.space.get())
    }

    fn is_placed(&self, panel: &str) -> Result<bool, PanelApiError> {
        self.handle.is_placed(&self.space.get(), panel)
    }

    fn update(&self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError> {
        self.handle.update(&self.space.get(), id, update)
    }

    fn update_page(
        &self,
        id: &str,
        update: PanelUpdate,
        hosts: PageHosts,
    ) -> Result<PanelView, PanelApiError> {
        self.handle
            .update_page(&self.space.get(), id, update, Some(hosts))
    }

    fn remove(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.handle.remove(&self.space.get(), id)
    }

    fn status(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.handle.status(&self.space.get(), id)
    }

    fn read_file(&self, id: &str) -> std::sync::mpsc::Receiver<()> {
        self.handle.read_file(&self.space.get(), id)
    }

    fn drive_page(
        &self,
        page: AskedPage,
        task: PageTask,
    ) -> std::sync::mpsc::Receiver<PageDriveEnd> {
        self.handle
            .drive_page(self.conn, &self.space.get(), page, task)
    }

    fn end_page_drive(&self) {
        self.handle.end_page_drive(self.conn);
    }

    fn list(&self) -> Result<PanelList, PanelApiError> {
        self.handle.list(&self.space.get())
    }

    fn render_status(&self, id: &str) -> Result<Vec<ClientRender>, PanelApiError> {
        self.handle.render_status(&self.space.get(), id)
    }

    fn layout_dropped(&self) -> Result<Option<DroppedNotice>, PanelApiError> {
        self.handle.layout_dropped(&self.space.get())
    }

    fn emit(
        &self,
        topic: &str,
        payload: &str,
        source: &CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.handle
            .emit_from_mcp(self.conn, self.space.get(), topic, payload, source.clone())
    }

    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        #[cfg(feature = "test-support")]
        self.handle.await_mcp_handoff();
        self.handle.list_topics(&self.space.get())
    }

    fn enroll_events(&self) -> Result<(), PanelApiError> {
        if !self.events_enrolled.get() {
            #[cfg(feature = "test-support")]
            self.handle.await_mcp_handoff();
            self.handle.enroll_events(self.conn)?;
            self.events_enrolled.set(true);
        }
        Ok(())
    }

    fn event_catalogue(&self) -> Result<PluginEventTopics, PanelApiError> {
        #[cfg(feature = "test-support")]
        self.handle.await_mcp_handoff();
        self.handle.event_catalogue(&self.space.get())
    }

    fn plugin_event_known(&self, name: &str) -> Result<bool, PanelApiError> {
        self.handle.plugin_event_known(&self.space.get(), name)
    }

    fn poll_events(
        &self,
        event_type: &EventType,
        after: Option<EventCursor>,
    ) -> Result<Option<EventPoll>, PanelApiError> {
        self.handle
            .poll_events(&self.space.get(), event_type, after)
    }

    fn open_event_stream(
        &self,
        key: CancelKey,
        id_text: &str,
        spec: EventStreamSpec,
    ) -> Result<Result<EventStreamOpened, EventStreamRefusal>, PanelApiError> {
        #[cfg(feature = "test-support")]
        self.event_stream_handoffs.fetch_add(1, Ordering::SeqCst);
        self.handle
            .open_event_stream(&self.space.get(), self.conn, key, id_text, spec)
    }

    fn subscribe(
        &self,
        source: &CallSource,
        patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        self.handle.subscribe(
            &self.space.get(),
            self.conn,
            source.clone(),
            patterns.to_vec(),
        )
    }

    fn unsubscribe(&self, source: &CallSource) -> Result<bool, PanelApiError> {
        self.handle.unsubscribe(source.clone())
    }

    fn plugin_panels(&self) -> Result<Vec<PluginPanelStatus>, PanelApiError> {
        self.handle.plugin_panels(&self.space.get())
    }

    fn list_kinds(&self) -> Result<Vec<ListedKind>, PanelApiError> {
        self.handle.list_kinds(&self.space.get())
    }

    fn space_kind(&self, reference: &KindRef) -> Result<Result<Arc<Kind>, String>, PanelApiError> {
        self.handle.space_kind(&self.space.get(), reference)
    }

    fn refresh(&self, panel: &str) -> Result<Refreshed, RefreshRefusal> {
        self.handle.refresh(&self.space.get(), panel)
    }

    fn content(&self, id: &str) -> Result<(PanelView, String), PanelApiError> {
        self.handle.get(&self.space.get(), id)
    }

    fn check_block(&self, block: BlockCheck) -> BlockReply {
        self.diagram_check.check_block(block)
    }

    /// Blocks the tool thread, never the server loop.
    fn run_loader(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        futures::executor::block_on(self.loader.run_in(self.space.get(), request))
    }

    /// Blocks the tool thread, never the server loop.
    fn run_lines(
        &self,
        request: LoaderRequest,
        texts: &[String],
        mode: StreamMode,
    ) -> Result<LoaderRun, LoaderEngineError> {
        let now = self.wall.now_unix_ms();
        let lines = match mode {
            StreamMode::Log | StreamMode::Off => sample_lines_json(texts, now),
            StreamMode::Points | StreamMode::Replace => sample_data_lines_json(texts, now),
        };
        futures::executor::block_on(self.loader.run_loader_lines(request, lines))
    }

    fn list_sources(&self) -> SourceCatalog {
        self.loader.list_sources()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;
    use std::time::Duration;

    use super::*;
    use crate::core::CallerMatch;
    use crate::mcp_server::StderrAudit;

    /// An API that sets the closed flag during its first call, as a connection closing would.
    struct ClosingApi<'a> {
        closed: &'a AtomicBool,
        calls: AtomicUsize,
    }

    impl ClosingApi<'_> {
        fn call<T>(&self) -> Result<T, PanelApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.closed.store(true, Ordering::SeqCst);
            Err(PanelApiError::Stopped)
        }
    }

    impl PanelApi for ClosingApi<'_> {
        fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
            self.call()
        }

        fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
            self.call()
        }

        fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
            self.call()
        }

        fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
            self.call()
        }

        fn list(&self) -> Result<PanelList, PanelApiError> {
            self.call()
        }

        fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
            self.call()
        }
    }

    /// The key of an id written as this JSON text.
    fn key(text: &str) -> Option<CancelKey> {
        CancelKey::of(serde_json::from_str::<&serde_json::value::RawValue>(text).unwrap())
    }

    fn id(text: &str) -> CancelKey {
        key(text).unwrap()
    }

    fn call(id: u32, tool: &str, arguments: &str) -> JsonRpcMessage {
        JsonRpcMessage::new(format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"{tool}","arguments":{arguments}}}}}"#
        ))
        .unwrap()
    }

    fn server() -> McpServer {
        McpServer::new(
            ResolvedCaller {
                space: SpaceId("/work".to_string()),
                slot: None,
                by: CallerMatch::Cwd,
                terminal: None,
                folder: None,
                agent_socket: None,
                agent_program: None,
            },
            McpOptions {
                wait: Duration::from_millis(50),
                poll: Duration::from_millis(5),
            },
            Arc::new(StderrAudit),
        )
    }

    /// An API on the channel's space that moves the channel to `/elsewhere` during its first
    /// call, as the server loop does when the terminal moves, and records the space each call
    /// was made in.
    struct MovingApi {
        space: ChannelSpace,
        seen: Mutex<Vec<String>>,
    }

    impl MovingApi {
        fn note<T>(&self, answer: T) -> T {
            self.seen.lock().unwrap().push(self.space.get().0);
            self.space.set(SpaceId("/elsewhere".to_string()));
            answer
        }
    }

    impl PanelApi for MovingApi {
        fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn list(&self) -> Result<PanelList, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
            self.note(Err(PanelApiError::Stopped))
        }

        fn emit(
            &self,
            _: &str,
            _: &str,
            _: &CallSource,
        ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
            self.note(Ok(Ok(EventCursor { epoch: 7, seq: 1 })))
        }
    }

    struct Lines(Mutex<Vec<String>>);

    impl McpAudit for Lines {
        fn record(&self, line: &str) {
            self.0.lock().unwrap().push(line.to_string());
        }
    }

    /// One request acts on the space pinned when it started: a move while it runs changes
    /// neither the space of its calls, nor its reply, nor its audit line. The next request
    /// takes the new space.
    #[test]
    fn a_move_during_a_request_leaves_the_request_in_its_space() {
        let space = ChannelSpace::new(SpaceId("/work".to_string()));
        let audit = Arc::new(Lines(Mutex::new(Vec::new())));
        let server = McpServer::new(
            ResolvedCaller {
                space: SpaceId("/work".to_string()),
                slot: None,
                by: CallerMatch::Terminal,
                terminal: Some(TermId("hc:t1".to_string())),
                folder: None,
                agent_socket: None,
                agent_program: None,
            },
            McpOptions {
                wait: Duration::from_millis(50),
                poll: Duration::from_millis(5),
            },
            audit.clone(),
        )
        .with_space(space.clone());
        let api = MovingApi {
            space,
            seen: Mutex::new(Vec::new()),
        };
        let closed = AtomicBool::new(false);
        let emit = call(1, "emit_event", r#"{"topic":"agent/x","payload":{}}"#);
        let reply = server.handle(emit.as_str(), &api, &closed).unwrap();
        assert!(
            reply.as_str().contains(r#"\"space\":\"/work\""#),
            "{}",
            reply.as_str()
        );
        assert!(audit.0.lock().unwrap()[0].contains(r#"space="/work""#));

        let again = call(2, "emit_event", r#"{"topic":"agent/x","payload":{}}"#);
        let reply = server.handle(again.as_str(), &api, &closed).unwrap();
        assert!(
            reply.as_str().contains(r#"\"space\":\"/elsewhere\""#),
            "{}",
            reply.as_str()
        );
        assert_eq!(*api.seen.lock().unwrap(), ["/work", "/elsewhere"]);
    }

    /// Runs `message` on a channel whose connection closes during the call, and returns how
    /// many API calls ran and what was delivered.
    fn closed_during(message: JsonRpcMessage) -> (usize, Vec<JsonRpcMessage>) {
        let closed = AtomicBool::new(false);
        let api = ClosingApi {
            closed: &closed,
            calls: AtomicUsize::new(0),
        };
        let queue = Queue::new(4);
        queue.offer(message, key("1"), false);
        queue.offer(call(2, "list_panels", "{}"), key("2"), false);
        queue.hang_up();
        let mut delivered = Vec::new();
        serve(&queue, &closed, &server(), &api, |reply| {
            delivered.push(reply);
            true
        });
        (api.calls.load(Ordering::SeqCst), delivered)
    }

    #[test]
    fn a_reply_finished_after_the_channel_closed_is_dropped() {
        for message in [
            call(1, "list_panels", "{}"),
            call(1, "panel_status", r#"{"panel":"p"}"#),
            call(1, "remove_panel", r#"{"panel":"p"}"#),
        ] {
            let (calls, delivered) = closed_during(message.clone());
            assert_eq!(calls, 1, "{message:?}: the queued request ran");
            assert!(delivered.is_empty(), "{message:?} replied: {delivered:?}");
        }
    }

    #[test]
    fn an_open_channel_delivers_each_reply_in_order() {
        let closed = AtomicBool::new(false);
        struct Gone;
        impl PanelApi for Gone {
            fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
            fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
            fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
            fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
            fn list(&self) -> Result<PanelList, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
            fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
                Err(PanelApiError::Stopped)
            }
        }
        let queue = Queue::new(4);
        queue.offer(call(1, "list_panels", "{}"), key("1"), false);
        queue.offer(call(2, "list_panels", "{}"), key("2"), false);
        queue.hang_up();
        let mut delivered = Vec::new();
        serve(&queue, &closed, &server(), &Gone, |reply| {
            delivered.push(reply);
            true
        });
        let ids: Vec<bool> = delivered
            .iter()
            .enumerate()
            .map(|(n, reply)| reply.as_str().contains(&format!(r#""id":{}"#, n + 1)))
            .collect();
        assert_eq!(ids, [true, true]);
    }

    /// An API whose `list` runs `during` first, as a cancel arriving mid-call would.
    struct HookedApi<F: Fn()> {
        during: F,
        calls: AtomicUsize,
    }

    impl<F: Fn()> PanelApi for HookedApi<F> {
        fn create(&self, _: PanelCreate) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }

        fn update(&self, _: &str, _: PanelUpdate) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }

        fn remove(&self, _: &str) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }

        fn status(&self, _: &str) -> Result<PanelView, PanelApiError> {
            Err(PanelApiError::Stopped)
        }

        fn list(&self) -> Result<PanelList, PanelApiError> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            (self.during)();
            Err(PanelApiError::Stopped)
        }

        fn render_status(&self, _: &str) -> Result<Vec<ClientRender>, PanelApiError> {
            Err(PanelApiError::Stopped)
        }
    }

    fn list_call(id: &str) -> JsonRpcMessage {
        JsonRpcMessage::new(format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"list_panels","arguments":{{}}}}}}"#
        ))
        .unwrap()
    }

    /// Serves everything queued, running `during` inside each `list_panels` call, and returns
    /// how many calls ran and the ids replied to.
    fn served(queue: &Queue, during: impl Fn()) -> (usize, Vec<String>) {
        let api = HookedApi {
            during,
            calls: AtomicUsize::new(0),
        };
        let closed = AtomicBool::new(false);
        queue.hang_up();
        let mut delivered = Vec::new();
        serve(queue, &closed, &server(), &api, |reply| {
            delivered.push(reply.as_str().to_owned());
            true
        });
        let replied = delivered
            .iter()
            .map(|reply| {
                let rest = reply.split(r#""id":"#).nth(1).unwrap();
                rest.split(',').next().unwrap().to_owned()
            })
            .collect();
        (api.calls.load(Ordering::SeqCst), replied)
    }

    #[test]
    fn a_cancelled_waiting_request_never_runs() {
        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"), false);
        queue.offer(list_call("2"), key("2"), false);
        queue.offer(list_call("3"), key("3"), false);
        queue.cancel(&id("2"));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 2);
        assert_eq!(replied, ["1", "3"]);
    }

    #[test]
    fn a_cancelled_running_call_finishes_and_its_reply_is_dropped() {
        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"), false);
        queue.offer(list_call("2"), key("2"), false);
        let (calls, replied) = served(&queue, || {
            if queue.lock().running.as_ref().and_then(|r| r.key.as_ref()) == key("1").as_ref() {
                queue.cancel(&id("1"));
            }
        });
        assert_eq!(calls, 2, "the cancelled call still ran");
        assert_eq!(replied, ["2"]);
    }

    #[test]
    fn a_cancel_for_an_unknown_or_finished_id_changes_nothing() {
        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"), false);
        queue.cancel(&id("9999"));
        let (calls, replied) = served(&queue, || {});
        assert_eq!((calls, replied), (1, vec!["1".to_owned()]));

        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"), false);
        let message = queue.take().unwrap();
        assert!(!queue.finish());
        drop(message);
        queue.cancel(&id("1"));
        queue.offer(list_call("1"), key("1"), false);
        let (calls, replied) = served(&queue, || {});
        assert_eq!((calls, replied), (1, vec!["1".to_owned()]), "a reused id");
    }

    #[test]
    fn cancel_matches_a_string_decoded_and_a_number_by_its_text() {
        let queue = Queue::new(8);
        queue.offer(list_call("1"), key("1"), false);
        queue.offer(list_call(r#""1""#), key(r#""1""#), false);
        queue.offer(list_call("1.0"), key("1.0"), false);
        queue.cancel(&id(r#""1""#));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 2);
        assert_eq!(replied, ["1", "1.0"]);

        let queue = Queue::new(8);
        queue.offer(list_call("1"), key("1"), false);
        queue.offer(list_call("1.0"), key("1.0"), false);
        queue.cancel(&id("1"));
        let (_, replied) = served(&queue, || {});
        assert_eq!(replied, ["1.0"]);

        let escaped = r#""\u0031""#;
        let queue = Queue::new(8);
        queue.offer(list_call(escaped), key(escaped), false);
        queue.offer(list_call("1"), key("1"), false);
        queue.offer(list_call(r#""a""#), key(r#""a""#), false);
        queue.cancel(&id(r#""1""#));
        queue.cancel(&id(r#""\u0061""#));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 1);
        assert_eq!(replied, ["1"]);
    }

    #[test]
    fn offers_past_the_capacity_are_full_and_after_the_thread_ends_gone() {
        let queue = Queue::new(2);
        assert!(matches!(
            queue.offer(list_call("1"), None, false),
            Offer::Queued
        ));
        assert!(matches!(
            queue.offer(list_call("2"), None, false),
            Offer::Queued
        ));
        assert!(matches!(
            queue.offer(list_call("3"), None, false),
            Offer::Full
        ));
        queue.take().unwrap();
        assert!(
            matches!(queue.offer(list_call("3"), None, false), Offer::Queued),
            "a running call takes no slot"
        );
        queue.cancel(&id(r#""never""#));
        queue.end();
        assert!(matches!(
            queue.offer(list_call("4"), None, false),
            Offer::Gone
        ));
    }

    #[test]
    fn a_cancelled_waiting_request_frees_its_slot() {
        let queue = Queue::new(1);
        queue.offer(list_call("1"), key("1"), false);
        assert!(matches!(
            queue.offer(list_call("2"), None, false),
            Offer::Full
        ));
        queue.cancel(&id("1"));
        assert!(matches!(
            queue.offer(list_call("2"), None, false),
            Offer::Queued
        ));
    }

    fn in_flight(offer: Offer) -> bool {
        matches!(offer, Offer::InFlight(_))
    }

    #[test]
    fn offer_refuses_any_request_sharing_a_key_with_a_waiting_or_running_stream() {
        let queue = Queue::new(4);
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), true),
            Offer::Queued
        ));
        assert!(in_flight(queue.offer(list_call("1"), key("1"), false)));
        assert!(in_flight(queue.offer(list_call("1"), key("1"), true)));
        assert!(matches!(
            queue.offer(list_call("2"), key("2"), false),
            Offer::Queued
        ));
        queue.take().unwrap();
        assert!(
            in_flight(queue.offer(list_call("1"), key("1"), false)),
            "the running stream still holds its key"
        );
        assert!(matches!(
            queue.offer(list_call(r#""1""#), key(r#""1""#), false),
            Offer::Queued
        ));
    }

    #[test]
    fn offer_refuses_a_stream_sharing_a_key_with_a_waiting_or_running_request() {
        let queue = Queue::new(4);
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), false),
            Offer::Queued
        ));
        assert!(in_flight(queue.offer(list_call("1"), key("1"), true)));
        queue.take().unwrap();
        assert!(
            in_flight(queue.offer(list_call("1"), key("1"), true)),
            "the running request still holds its key"
        );
        assert!(!queue.finish());
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), true),
            Offer::Queued
        ));
    }

    #[test]
    fn offer_still_queues_two_plain_requests_with_one_key() {
        let queue = Queue::new(4);
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), false),
            Offer::Queued
        ));
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), false),
            Offer::Queued
        ));
        queue.take().unwrap();
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), false),
            Offer::Queued
        ));
    }

    #[test]
    fn a_refused_duplicate_takes_no_waiting_place() {
        let queue = Queue::new(1);
        assert!(matches!(
            queue.offer(list_call("1"), key("1"), true),
            Offer::Queued
        ));
        assert!(in_flight(queue.offer(list_call("1"), key("1"), false)));
        queue.take().unwrap();
        assert!(in_flight(queue.offer(list_call("1"), key("1"), false)));
        assert!(
            matches!(queue.offer(list_call("2"), key("2"), false), Offer::Queued),
            "the one place is still free"
        );
        assert!(matches!(
            queue.offer(list_call("3"), key("3"), false),
            Offer::Full
        ));
    }

    #[test]
    fn running_cancelled_is_set_only_by_a_cancel_of_the_running_key() {
        let queue = Queue::new(4);
        assert!(!queue.running_cancelled(), "nothing runs");
        queue.offer(list_call("1"), key("1"), true);
        queue.offer(list_call("2"), key("2"), false);
        queue.take().unwrap();
        assert!(!queue.running_cancelled());
        queue.cancel(&id("2"));
        queue.cancel(&id(r#""1""#));
        assert!(
            !queue.running_cancelled(),
            "another key, and a string for a number"
        );
        queue.cancel(&id("1"));
        assert!(queue.running_cancelled());
        assert!(queue.finish());
        assert!(!queue.running_cancelled(), "a finished call is not running");
    }
}

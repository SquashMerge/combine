//! One MCP channel: the plain thread that runs a connection's tool calls, and the link the
//! server loop keeps to it. The loop never blocks on a call: it hands each request over to a
//! bounded queue, and the thread's replies come back through the loop's inbox. A cancel removes
//! a waiting request, or marks the running one so only its reply is dropped; the call itself is
//! never cut short.

use std::collections::VecDeque;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::thread;

use combine_protocol::{DroppedNotice, JsonRpcMessage, TermId};
use tokio::sync::mpsc::Sender;

use super::connection::ConnEvent;
use super::panel_calls::PanelHandle;
use crate::core::{
    sample_lines_json, CallerMatch, ClientRender, ConnectionId, EmitRefusal, EventLimits,
    EventPoll, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView, PluginPanelStatus,
    RefreshRefusal, Refreshed, ResolvedCaller, SubscribeRefusal, Subscribed, TopicList,
};
use crate::mcp_server::{CancelKey, ChannelSpace, McpAudit, McpOptions, McpServer, PanelApi};
use crate::model::{EventCursor, SpaceId};
use crate::ports::{
    LoaderEngine, LoaderEngineError, LoaderRequest, LoaderRun, SourceCatalog, WallClock,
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
}

/// What became of a request offered to the tool thread.
pub(super) enum Offer {
    Queued,
    /// More requests are waiting than the channel's queue holds.
    Full,
    /// The tool thread has ended.
    Gone,
}

/// A request waiting for the tool thread, with the key of its id when it has one.
struct Queued {
    message: JsonRpcMessage,
    key: Option<CancelKey>,
}

/// The call the tool thread is running.
struct Running {
    key: Option<CancelKey>,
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

    fn offer(&self, message: JsonRpcMessage, key: Option<CancelKey>) -> Offer {
        let mut waiting = self.lock();
        if waiting.ended {
            return Offer::Gone;
        }
        if waiting.requests.len() >= self.capacity {
            return Offer::Full;
        }
        waiting.requests.push_back(Queued { message, key });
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

    /// Blocks for the next request and makes it the running one. `None` once the link is gone
    /// and nothing waits.
    fn take(&self) -> Option<JsonRpcMessage> {
        let mut waiting = self.lock();
        loop {
            if let Some(Queued { message, key }) = waiting.requests.pop_front() {
                waiting.running = Some(Running {
                    key,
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
    /// Hands `message` to the tool thread without waiting. `key` is the key of its request id,
    /// which a cancel matches.
    pub(super) fn offer(&self, message: JsonRpcMessage, key: Option<CancelKey>) -> Offer {
        self.queue.offer(message, key)
    }

    /// Cancels the requests whose id has this key.
    pub(super) fn cancel(&self, key: &CancelKey) {
        self.queue.cancel(key);
    }

    /// Moves a channel opened for a verified terminal to the space the terminal is listed in
    /// now, as `space_of` gives it; a space that isn't an absolute folder holds no panels and is
    /// not followed. A channel that keeps its space, and one whose terminal is no longer listed,
    /// stay where they are.
    pub(super) fn follow(&self, space_of: impl Fn(&TermId) -> Option<SpaceId>) {
        if let Some(terminal) = &self.follows {
            if let Some(now) = space_of(terminal).filter(|now| now.0.starts_with('/')) {
                self.space.set(now);
            }
        }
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
    /// Stamps `run_loader`'s sample lines with when they were read.
    pub wall: Arc<dyn WallClock>,
    pub options: McpOptions,
    /// The space event bounds the channel's limiter follows.
    pub events: EventLimits,
    /// How many requests may wait for the thread.
    pub queue: usize,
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
        wall,
        options,
        events,
        queue,
    } = start;
    let queue = Arc::new(Queue::new(queue));
    let thread_queue = Arc::clone(&queue);
    let space = ChannelSpace::new(caller.space.clone());
    let follows = match (caller.by, &caller.terminal) {
        (CallerMatch::Terminal, Some(terminal)) => Some(terminal.clone()),
        _ => None,
    };
    let link_space = space.clone();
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
                wall,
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
    wall: Arc<dyn WallClock>,
}

impl PanelApi for SpacePanels {
    fn create(&self, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        self.handle.create(&self.space.get(), create)
    }

    fn update(&self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError> {
        self.handle.update(&self.space.get(), id, update)
    }

    fn remove(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.handle.remove(&self.space.get(), id)
    }

    fn status(&self, id: &str) -> Result<PanelView, PanelApiError> {
        self.handle.status(&self.space.get(), id)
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
        terminal: Option<&TermId>,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.handle
            .emit(&self.space.get(), topic, payload, terminal.cloned())
    }

    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        self.handle.list_topics(&self.space.get())
    }

    fn poll_events(&self, after: Option<EventCursor>) -> Result<EventPoll, PanelApiError> {
        self.handle.poll_events(&self.space.get(), after)
    }

    fn subscribe(
        &self,
        terminal: &TermId,
        patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        self.handle.subscribe(
            &self.space.get(),
            self.conn,
            terminal.clone(),
            patterns.to_vec(),
        )
    }

    fn unsubscribe(&self, terminal: &TermId) -> Result<bool, PanelApiError> {
        self.handle.unsubscribe(terminal.clone())
    }

    fn plugin_panels(&self) -> Result<Vec<PluginPanelStatus>, PanelApiError> {
        self.handle.plugin_panels(&self.space.get())
    }

    fn refresh(&self, panel: &str) -> Result<Refreshed, RefreshRefusal> {
        self.handle.refresh(&self.space.get(), panel)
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
    ) -> Result<LoaderRun, LoaderEngineError> {
        let lines = sample_lines_json(texts, self.wall.now_unix_ms());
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
            _: Option<&TermId>,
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
        queue.offer(message, key("1"));
        queue.offer(call(2, "list_panels", "{}"), key("2"));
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
        queue.offer(call(1, "list_panels", "{}"), key("1"));
        queue.offer(call(2, "list_panels", "{}"), key("2"));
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
        queue.offer(list_call("1"), key("1"));
        queue.offer(list_call("2"), key("2"));
        queue.offer(list_call("3"), key("3"));
        queue.cancel(&id("2"));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 2);
        assert_eq!(replied, ["1", "3"]);
    }

    #[test]
    fn a_cancelled_running_call_finishes_and_its_reply_is_dropped() {
        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"));
        queue.offer(list_call("2"), key("2"));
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
        queue.offer(list_call("1"), key("1"));
        queue.cancel(&id("9999"));
        let (calls, replied) = served(&queue, || {});
        assert_eq!((calls, replied), (1, vec!["1".to_owned()]));

        let queue = Queue::new(4);
        queue.offer(list_call("1"), key("1"));
        let message = queue.take().unwrap();
        assert!(!queue.finish());
        drop(message);
        queue.cancel(&id("1"));
        queue.offer(list_call("1"), key("1"));
        let (calls, replied) = served(&queue, || {});
        assert_eq!((calls, replied), (1, vec!["1".to_owned()]), "a reused id");
    }

    #[test]
    fn cancel_matches_a_string_decoded_and_a_number_by_its_text() {
        let queue = Queue::new(8);
        queue.offer(list_call("1"), key("1"));
        queue.offer(list_call(r#""1""#), key(r#""1""#));
        queue.offer(list_call("1.0"), key("1.0"));
        queue.cancel(&id(r#""1""#));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 2);
        assert_eq!(replied, ["1", "1.0"]);

        let queue = Queue::new(8);
        queue.offer(list_call("1"), key("1"));
        queue.offer(list_call("1.0"), key("1.0"));
        queue.cancel(&id("1"));
        let (_, replied) = served(&queue, || {});
        assert_eq!(replied, ["1.0"]);

        let escaped = r#""\u0031""#;
        let queue = Queue::new(8);
        queue.offer(list_call(escaped), key(escaped));
        queue.offer(list_call("1"), key("1"));
        queue.offer(list_call(r#""a""#), key(r#""a""#));
        queue.cancel(&id(r#""1""#));
        queue.cancel(&id(r#""\u0061""#));
        let (calls, replied) = served(&queue, || {});
        assert_eq!(calls, 1);
        assert_eq!(replied, ["1"]);
    }

    #[test]
    fn offers_past_the_capacity_are_full_and_after_the_thread_ends_gone() {
        let queue = Queue::new(2);
        assert!(matches!(queue.offer(list_call("1"), None), Offer::Queued));
        assert!(matches!(queue.offer(list_call("2"), None), Offer::Queued));
        assert!(matches!(queue.offer(list_call("3"), None), Offer::Full));
        queue.take().unwrap();
        assert!(
            matches!(queue.offer(list_call("3"), None), Offer::Queued),
            "a running call takes no slot"
        );
        queue.cancel(&id(r#""never""#));
        queue.end();
        assert!(matches!(queue.offer(list_call("4"), None), Offer::Gone));
    }

    #[test]
    fn a_cancelled_waiting_request_frees_its_slot() {
        let queue = Queue::new(1);
        queue.offer(list_call("1"), key("1"));
        assert!(matches!(queue.offer(list_call("2"), None), Offer::Full));
        queue.cancel(&id("1"));
        assert!(matches!(queue.offer(list_call("2"), None), Offer::Queued));
    }
}

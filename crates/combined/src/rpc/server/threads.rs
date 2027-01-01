//! The request threads of panels: the client's sends, the typing of queued messages, their
//! outcomes and the pushes. What a thread may do is `core::threads`; a send takes the
//! terminal's send slot, as `send_prompt` does. The Start of a tracker item and the user's answer to
//! it are threads too, under IDs no panel can have; they reach clients inside their item.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::future::Future;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use combine_protocol::{
    self as wire, AnswerQuestion, DaemonMessage, ErrorCode, ErrorMessage, PanelThreadAction,
    PanelThreadDone, PanelThreadPush, QuestionAnswered, RequestId, SavePanelDraft,
    SendPanelRequest, TermId, ThreadAction,
};
use futures::future::{self, Aborted, BoxFuture, FutureExt};
use futures::stream::FuturesUnordered;

use super::{ConnectionId, Server};
use crate::core::{
    add_draft, add_request, add_request_in, anchor_worktree, answer_question, close_request,
    comment_sent, edit_draft, finish_send, hold, keyed, oldest_queued, other_program,
    question_title, release, remove, respond, restore_thread, rewrite_draft, send_drafts,
    sent_differs, start_text, take_answer, take_prompt, take_start, taken_out, user_message,
    DeliveryFacts, DeliveryView, Hold, HoldFacts, ItemThread, Keyed, PanelApiError, Parts,
    PromptStart, Responded, Response, ResponsePhase, SendOutcome, SendTicket, ThreadRefusal,
    HELD_MAX_AGE_MS, HIDDEN_THREADS_MAX, HIDDEN_THREAD_MS,
};
use crate::mcp_server::{RespondArgs, RespondError};
use crate::model::{
    AboutThread, AgentStatus, Anchor, Delivery, DiffAnchor, DiffSide, Draft, DraftPlace, ItemText,
    NoteBlock, Only, PanelPresence, PanelRequest, PartAnchor, PartKind, PassageAnchor, QuotedLine,
    ReplyKind, RequestOrigin, RequestPhase, Said, SpaceId, Subject, TermState, TextPart, Thread,
    ThreadAgent, ThreadMessage, TrackerItem,
};
use crate::ports::{BackendError, BackendResult, NoThreadStore, PromptOutcome, ThreadStore};

/// A thread's space and panel ID.
pub(super) type ThreadKey = (SpaceId, String);

/// Why a client's send or action is refused.
pub(super) type Refusal = (ErrorCode, String);

/// One prompt of a thread whose send is running.
struct ThreadSend {
    key: ThreadKey,
    terminal: TermId,
    /// What the agent reported when the send started.
    started: AgentStatus,
    /// The terminal reported another status while the send was out.
    changed: bool,
    /// Its prompt, fixed when it is made: until it is typed a message can only be taken out of it.
    parts: Parts,
    /// The messages in it that its outcome settles: those no answer has proved to have arrived.
    messages: Vec<(u64, usize)>,
    /// Resolves once the messages are on disk as being sent; `None` once the send took it.
    stored: Option<BoxFuture<'static, bool>>,
    /// They are.
    on_disk: Arc<AtomicBool>,
    typing: Typing,
}

enum Handover {
    /// Not yet; with the text to type instead when part of it was withdrawn.
    Waiting(Option<String>),
    Typing,
    Withdrawn,
}

/// Whether a send's prompt was handed to the backend or withdrawn: one of the two, decided once.
#[derive(Clone)]
pub(super) struct Typing(Arc<Mutex<Handover>>);

impl Default for Typing {
    fn default() -> Typing {
        Typing(Arc::new(Mutex::new(Handover::Waiting(None))))
    }
}

impl Typing {
    fn state(&self) -> MutexGuard<'_, Handover> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the prompt to be typed: `text`, or what is left of it. `None` when it was withdrawn.
    pub(super) fn begin(&self, text: String) -> Option<String> {
        let mut state = self.state();
        let Handover::Waiting(less) = &mut *state else {
            return None;
        };
        let text = less.take().unwrap_or(text);
        *state = Handover::Typing;
        Some(text)
    }

    /// Keeps the prompt from ever being typed, unless it was handed over already.
    fn withdraw(&self) {
        self.reduce(None);
    }

    /// Has `less` typed instead, or nothing; `false` when the prompt was handed over or withdrawn
    /// already.
    fn reduce(&self, less: Option<String>) -> bool {
        let mut state = self.state();
        let waiting = matches!(*state, Handover::Waiting(_));
        if waiting {
            *state = less.map_or(Handover::Withdrawn, |less| Handover::Waiting(Some(less)));
        }
        waiting
    }

    fn waiting(&self) -> bool {
        matches!(*self.state(), Handover::Waiting(_))
    }

    fn began(&self) -> bool {
        matches!(*self.state(), Handover::Typing)
    }

    fn withdrawn(&self) -> bool {
        matches!(*self.state(), Handover::Withdrawn)
    }
}

/// What a thread's send waits on before it types, and tells.
pub(super) struct SendGate {
    pub(super) stored: BoxFuture<'static, bool>,
    /// Set once `stored` resolved to `true`.
    pub(super) on_disk: Arc<AtomicBool>,
    pub(super) typing: Typing,
}

/// A step of looking at a held terminal again.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Look {
    /// It is time to look.
    Due,
    /// It was looked at: whether its program takes a prompt.
    Seen { taken: bool },
}

pub(super) struct Threads {
    store: Arc<dyn ThreadStore>,
    threads: BTreeMap<ThreadKey, Thread>,
    sends: BTreeMap<SendTicket, ThreadSend>,
    /// The terminals whose last send typed nothing, with what the agent reported then: nothing
    /// more goes to one until that changes.
    held: HashMap<TermId, AgentStatus>,
    /// The held terminals whose screen will be looked at, and each step of that.
    looking: HashSet<TermId>,
    pub(super) looks: FuturesUnordered<BoxFuture<'static, (TermId, Look)>>,
    /// Why each thread's queued messages waited at the last pass, for those that did.
    holds: BTreeMap<ThreadKey, Hold>,
    /// The other program in each bound terminal that runs one, as watchers were last owed it.
    other_apps: BTreeMap<ThreadKey, String>,
    /// The threads whose messages couldn't be stored as being sent, until the store recovers.
    unsaved: BTreeSet<ThreadKey>,
    pub(super) recoveries: FuturesUnordered<BoxFuture<'static, ThreadKey>>,
    /// Each resolves once the answer to a Tracker item, by its request, is on disk as sent, or to
    /// `None` when it never will be.
    pub(super) answers: FuturesUnordered<BoxFuture<'static, Option<(ThreadKey, u64)>>>,
}

impl Threads {
    pub(super) fn load(store: Arc<dyn ThreadStore>) -> Threads {
        let threads: BTreeMap<ThreadKey, Thread> = store
            .load()
            .into_iter()
            .map(|mut thread| {
                restore_thread(&mut thread);
                ((thread.space.clone(), thread.panel.clone()), thread)
            })
            .collect();
        // A crash may have come before their items were settled.
        let answers = threads
            .iter()
            .filter_map(|(key, thread)| Some((key.clone(), sent_answer(thread)?)))
            .map(|sent| future::ready(Some(sent)).boxed())
            .collect();
        Threads {
            answers,
            store,
            threads,
            sends: BTreeMap::new(),
            held: HashMap::new(),
            looking: HashSet::new(),
            looks: FuturesUnordered::new(),
            holds: BTreeMap::new(),
            other_apps: BTreeMap::new(),
            unsaved: BTreeSet::new(),
            recoveries: FuturesUnordered::new(),
        }
    }

    pub(super) fn all(&self) -> impl Iterator<Item = (&ThreadKey, &Thread)> {
        self.threads.iter()
    }

    /// The gate of a send that is starting, when it is a thread's.
    pub(super) fn gate(&mut self, ticket: SendTicket) -> Option<SendGate> {
        let send = self.sends.get_mut(&ticket)?;
        Some(SendGate {
            stored: send.stored.take()?,
            on_disk: Arc::clone(&send.on_disk),
            typing: send.typing.clone(),
        })
    }

    /// The terminal of a send that is running, when it is a thread's.
    pub(super) fn sending_to(&self, ticket: SendTicket) -> Option<TermId> {
        Some(self.sends.get(&ticket)?.terminal.clone())
    }

    /// Runs `step` for a held terminal, unless one runs for it already.
    pub(super) fn look_later(
        &mut self,
        terminal: TermId,
        step: impl Future<Output = Look> + Send + 'static,
    ) {
        if self.looking.insert(terminal.clone()) {
            self.looks.push(step.map(|look| (terminal, look)).boxed());
        }
    }

    /// Takes a step's end. Whether to go on: the terminal is still held, and a message still waits
    /// for it.
    pub(super) fn looked(&mut self, terminal: &TermId, look: Look) -> bool {
        self.looking.remove(terminal);
        let waits = self.threads.values().any(|thread| {
            thread.agent.as_ref().map(|agent| &agent.terminal) == Some(terminal)
                && oldest_queued(thread).is_some()
        });
        if look == (Look::Seen { taken: true }) || !waits {
            self.held.remove(terminal);
        }
        self.held.contains_key(terminal)
    }

    /// Whether the user's answer to what `item` asks now was handed over to be typed.
    pub(super) fn heard(&self, item: &TrackerItem) -> bool {
        let Some(thread) = self.answer_of(item).filter(|it| it.wait == item.wait) else {
            return false;
        };
        let request = thread.requests.first().map(|request| request.id);
        let handed_over = |send: &ThreadSend| {
            send.typing.began() && send.parts.ids().any(|id| Some(id) == request)
        };
        user_message(thread).is_some_and(|(_, delivery)| match delivery {
            Delivery::Sent | Delivery::Unsure => true,
            Delivery::Queued | Delivery::Sending => self.sends.values().any(handed_over),
        })
    }

    fn answer_of(&self, item: &TrackerItem) -> Option<&Thread> {
        let key = (item.space.clone(), ItemThread::Answer(item.id).panel_id());
        self.threads.get(&key)
    }

    /// The item's Start or answer as a client names the one it saw.
    pub(super) fn sent_press(
        &self,
        item: &TrackerItem,
        what: ItemThread,
    ) -> Option<wire::SentPress> {
        let thread = self.threads.get(&(item.space.clone(), what.panel_id()))?;
        Some(wire::SentPress {
            request: thread.requests.first()?.id,
            press: thread.last_press()?,
            delivery: wire_delivery(user_message(thread)?.1),
        })
    }

    /// Whether the last press of it was the one the client calls `name`.
    pub(super) fn pressed_as(&self, item: &TrackerItem, what: ItemThread, name: &str) -> bool {
        let thread = self.threads.get(&(item.space.clone(), what.panel_id()));
        thread.is_some_and(|thread| thread.pressed_as.as_deref() == Some(name))
    }

    /// Whether the user's answer to `wait` of the item is there, with these words.
    pub(super) fn has_answer(&self, item: &TrackerItem, wait: u64, text: &str) -> bool {
        self.answer_of(item).is_some_and(|thread| {
            thread.wait == Some(wait) && user_message(thread).is_some_and(|(kept, _)| kept == text)
        })
    }

    /// Which wait of the item the user's answer that is there is for.
    pub(super) fn answer_to(&self, item: &TrackerItem) -> Option<u64> {
        self.answer_of(item)?.wait
    }

    fn await_stored(&self, key: ThreadKey, request: u64) {
        let store = Arc::clone(&self.store);
        self.answers.push(
            async move {
                let stored = on_disk(&*store, &key).await;
                stored.then_some((key, request))
            }
            .boxed(),
        );
    }

    /// Lets the store go, which waits for the writes still queued.
    pub(super) fn close(&mut self) {
        self.answers.clear();
        self.store = Arc::new(NoThreadStore);
    }
}

impl Server {
    /// Drops the threads of panels that are gone, then types what may go. Runs once in each
    /// settle pass, before the sends start.
    pub(super) fn pump_threads(&mut self) {
        self.watch_thread_terminals();
        // First: a workspace panel may already hold the ID of an ended scratch panel.
        self.drop_left_over();
        let idle = self.panel_lane_idle();
        self.drop_withdrawn_items();
        if idle {
            self.hide_gone_threads();
        }
        if self.threads.threads.is_empty() {
            return;
        }
        self.watch_other_apps();
        let mut order: Vec<(u64, ThreadKey)> = self
            .threads
            .threads
            .iter()
            .filter(|(_, thread)| thread.hidden_ms.is_none())
            .filter_map(|(key, thread)| Some((oldest_queued(thread)?, key.clone())))
            .collect();
        order.sort_unstable();
        // A hold goes with the thread's last queued message.
        let over: Vec<ThreadKey> = self
            .threads
            .holds
            .keys()
            .filter(|key| {
                let thread = self.threads.threads.get(*key);
                thread.and_then(oldest_queued).is_none()
            })
            .cloned()
            .collect();
        for key in over {
            self.threads.holds.remove(&key);
            self.thread_changed(&key);
        }
        let mut view = self.delivery.view();
        for (_, key) in order {
            let now_held = self.thread_hold(&key, &view);
            let before = match now_held {
                Some(hold) => self.threads.holds.insert(key.clone(), hold),
                None => self.threads.holds.remove(&key),
            };
            if before != now_held {
                self.thread_changed(&key);
            }
            // The panels may be behind while their files are read; the items never are.
            let current = idle || ItemThread::of(&key.1).is_some();
            if current && now_held.is_none() {
                self.send_thread(&key);
                view = self.delivery.view();
            }
        }
    }

    /// Deletes each Start and answer whose item isn't there for it any more. The items are never
    /// behind, as the panels are while their files are read, and none comes back.
    pub(super) fn drop_withdrawn_items(&mut self) {
        let gone: Vec<ThreadKey> = self
            .threads
            .threads
            .iter()
            .filter(|(key, thread)| {
                ItemThread::of(&key.1).is_some()
                    && self.thread_presence(key, thread) == PanelPresence::Gone
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in gone {
            self.drop_thread(&key);
        }
    }

    /// An answer is on disk as sent: its item waits no longer. Never before that, so that a crash
    /// between the two leaves an answer that says so, not a started item with a doubtful one.
    pub(super) fn answer_stored(&mut self, key: &ThreadKey, request: u64) {
        let Some(thread) = self.threads.threads.get(key) else {
            return;
        };
        if sent_answer(thread) != Some(request) {
            return;
        }
        if let (Some(ItemThread::Answer(item)), Some(wait)) = (ItemThread::of(&key.1), thread.wait)
        {
            self.tracker.answered(item, wait, self.wall.now_unix_ms());
        }
    }

    /// Hides the thread of a panel that is gone, shows it again once the panel is back, and
    /// deletes it after a day, or when too many are hidden.
    fn hide_gone_threads(&mut self) {
        let now = self.wall.now_unix_ms();
        let mut moved = Vec::new();
        let mut expired = Vec::new();
        // Those with nothing but a binding go first when there are too many, then the oldest.
        let mut hidden = Vec::new();
        for (key, thread) in &self.threads.threads {
            if ItemThread::of(&key.1).is_some() {
                continue;
            }
            let empty = thread.requests.is_empty() && thread.drafts.is_empty();
            match (self.panels.presence(&key.0, &key.1), thread.hidden_ms) {
                (PanelPresence::Shown, Some(_)) => moved.push((key.clone(), None)),
                // Hidden while the clock was ahead: its day starts over from now.
                (_, Some(since)) if since > now => {
                    moved.push((key.clone(), Some(now)));
                    hidden.push((!empty, now, key.clone()));
                }
                (PanelPresence::Gone, None) => {
                    moved.push((key.clone(), Some(now)));
                    hidden.push((!empty, now, key.clone()));
                }
                (PanelPresence::Gone, Some(since))
                    if now.saturating_sub(since) >= HIDDEN_THREAD_MS =>
                {
                    expired.push(key.clone());
                }
                (_, Some(since)) => hidden.push((!empty, since, key.clone())),
                _ => {}
            }
        }
        for (key, hidden_ms) in moved {
            let Some(mut thread) = self.threads.threads.get(&key).cloned() else {
                continue;
            };
            thread.hidden_ms = hidden_ms;
            self.threads.holds.remove(&key);
            self.keep_thread(thread);
        }
        hidden.sort();
        let over = hidden.len().saturating_sub(HIDDEN_THREADS_MAX);
        expired.extend(hidden.into_iter().take(over).map(|(_, _, key)| key));
        for key in expired {
            self.drop_thread(&key);
        }
    }

    fn hidden(&self, key: &ThreadKey) -> bool {
        self.threads
            .threads
            .get(key)
            .is_some_and(|thread| thread.hidden_ms.is_some())
    }

    /// A panel an agent removes takes its hidden thread with it.
    pub(super) fn drop_hidden_thread(&mut self, key: &ThreadKey) {
        if self.hidden(key) {
            self.drop_thread(key);
        }
    }

    /// Ends the hold of each terminal whose status isn't the one its send started with, and
    /// notes that of each send still out. The daemon pumps after every status it takes in, so
    /// one that came and went is seen here.
    fn watch_thread_terminals(&mut self) {
        let terminals = &self.terminals;
        self.threads.held.retain(|terminal, status| {
            terminals.terminal_state(terminal) == Some(TermState::Running)
                && terminals.terminal_agent(terminal) == Some(status)
        });
        for send in self.threads.sends.values_mut() {
            send.changed |= terminals
                .terminal_agent(&send.terminal)
                .is_some_and(|status| *status != send.started);
        }
    }

    /// A space nothing has used for a while isn't watched: what is held of it may be old.
    fn at_rest(&self, space: &SpaceId) -> bool {
        !self.ever_watched.contains(space) && !self.unwatched.contains_key(space)
    }

    /// Whether what the thread is about is there. An item is while the thread's agent can still
    /// be told to start it or be answered, also in a space at rest: the terminal list covers every
    /// space.
    fn thread_presence(&self, key: &ThreadKey, thread: &Thread) -> PanelPresence {
        let (space, panel) = key;
        match ItemThread::of(panel) {
            Some(what) if self.tracker.awaits(space, what, thread) => PanelPresence::Shown,
            Some(_) => PanelPresence::Gone,
            None => self.panels.presence(space, panel),
        }
    }

    fn thread_hold(&self, key: &ThreadKey, view: &DeliveryView) -> Option<Hold> {
        let thread = self.threads.threads.get(key)?;
        let presence = match self.thread_presence(key, thread) {
            PanelPresence::Shown if ItemThread::of(&key.1).is_none() && self.at_rest(&key.0) => {
                PanelPresence::Away
            }
            presence => presence,
        };
        let terminal = thread.agent.as_ref().map(|agent| &agent.terminal);
        let status = self
            .bound_terminal(thread)
            .and_then(|terminal| self.terminals.terminal_agent(terminal));
        let capabilities = self.driver.backend().capabilities();
        let instance = self.backend_instance();
        let facts = HoldFacts {
            presence,
            instance: &instance,
            terminal: status,
            typable: capabilities.agent_state
                && capabilities.prompt_delivery
                && status.is_some_and(|status| {
                    self.delivery
                        .prompt_refusal(status.app.as_deref())
                        .is_none()
                }),
            held: terminal.is_some_and(|terminal| {
                self.threads.held.get(terminal) == status && status.is_some()
            }),
            busy: view
                .slots
                .iter()
                .any(|slot| slot.terminal.as_ref() == terminal),
            unsaved: self.threads.unsaved.contains(key),
        };
        hold(thread, facts, self.wall.now_unix_ms())
    }

    /// The bound agent's terminal, while the space lists it running.
    fn bound_terminal<'a>(&self, thread: &'a Thread) -> Option<&'a TermId> {
        let terminal = &thread.agent.as_ref()?.terminal;
        let listed = self.terminals.space_of_terminal(terminal).as_ref() == Some(&thread.space)
            && self.terminals.terminal_state(terminal) == Some(TermState::Running);
        listed.then_some(terminal)
    }

    /// The program in the bound terminal when it is another than the thread's agent.
    fn other_app(&self, thread: &Thread) -> Option<String> {
        let agent = thread
            .agent
            .as_ref()
            .filter(|_| thread.hidden_ms.is_none())
            .filter(|agent| agent.instance == self.backend_instance())?;
        match self.terminals.terminal_agent(self.bound_terminal(thread)?) {
            Some(status) => other_program(agent, status).map(str::to_owned),
            // The terminal is still there and no program reports in it.
            None => Some(String::new()),
        }
    }

    /// Has each thread pushed whose terminal now runs another program, or no longer does.
    fn watch_other_apps(&mut self) {
        let moved: Vec<(ThreadKey, Option<String>)> = self
            .threads
            .threads
            .iter()
            .filter_map(|(key, thread)| {
                let now = self.other_app(thread);
                (self.threads.other_apps.get(key) != now.as_ref()).then(|| (key.clone(), now))
            })
            .collect();
        for (key, now) in moved {
            self.thread_changed(&key);
            self.note_other_app(key, now);
        }
    }

    fn note_other_app(&mut self, key: ThreadKey, app: Option<String>) {
        match app {
            Some(app) => self.threads.other_apps.insert(key, app),
            None => self.threads.other_apps.remove(&key),
        };
    }

    pub(super) fn backend_instance(&self) -> String {
        self.driver.backend().instance().unwrap_or_default()
    }

    fn thread_title(&self, key: &ThreadKey) -> String {
        self.panels
            .get(&key.0, &key.1)
            .ok()
            .and_then(|(view, _)| view.file.title)
            .unwrap_or_else(|| key.1.clone())
    }

    /// Types the oldest queued messages of a thread that fit one prompt. They are stored as
    /// being sent before the send starts.
    fn send_thread(&mut self, key: &ThreadKey) {
        let Some(mut next) = self.threads.threads.get(key).cloned() else {
            return;
        };
        let Some(terminal) = next.agent.as_ref().map(|agent| agent.terminal.clone()) else {
            return;
        };
        let Some(status) = self.terminals.terminal_agent(&terminal).cloned() else {
            return;
        };
        let batch = match ItemThread::of(&key.1) {
            Some(ItemThread::Start(_)) => take_start(&mut next),
            Some(ItemThread::Answer(item)) => take_answer(&mut next, item),
            None => {
                let title = self.thread_title(key);
                take_prompt(&mut next, &title, self.delivery.limits().prompt_max_bytes)
            }
        };
        let Some(batch) = batch else {
            return;
        };
        let facts = DeliveryFacts {
            terminals: &self.terminals,
            capabilities: self.driver.backend().capabilities(),
        };
        let at = self.append_time();
        // A refusal changes nothing: the next pass says why the messages wait.
        let Ok(PromptStart::Started(ticket)) =
            self.delivery
                .start_prompt(&terminal, batch.prompt, facts, at)
        else {
            return;
        };
        self.keep_thread(next);
        self.threads.sends.insert(
            ticket,
            ThreadSend {
                key: key.clone(),
                terminal,
                started: status,
                changed: false,
                parts: batch.parts,
                messages: batch.sends,
                stored: Some(self.threads.store.stored(&key.0, &key.1)),
                on_disk: Arc::default(),
                typing: Typing::default(),
            },
        );
    }

    /// Takes the outcome of a send, when it was a thread's.
    pub(super) fn thread_outcome(
        &mut self,
        ticket: SendTicket,
        result: Result<&BackendResult<PromptOutcome>, Aborted>,
    ) {
        let Some(send) = self.threads.sends.remove(&ticket) else {
            return;
        };
        // Its thread was dropped, and one under the same ID now is another; or its requests were
        // closed, and their messages are queued again.
        if send.typing.withdrawn() {
            return;
        }
        let on_disk = send.on_disk.load(Ordering::SeqCst);
        let typing = send.typing.began();
        let outcome = match result {
            _ if !typing => SendOutcome::NotTyped,
            Ok(Ok(PromptOutcome::Sent { .. })) => SendOutcome::Sent,
            Ok(Ok(PromptOutcome::Held(_))) => SendOutcome::NotTyped,
            Ok(Ok(PromptOutcome::Unsubmitted)) => SendOutcome::Unsure,
            Ok(Err(
                BackendError::UnknownTerminal(_)
                | BackendError::RemoteTerminal(_)
                | BackendError::InvalidRequest(_),
            )) => SendOutcome::NotTyped,
            Ok(Err(_)) | Err(Aborted) => SendOutcome::Unsure,
        };
        match outcome {
            _ if !on_disk => {}
            // A status seen while the send was out is the change the hold would wait for.
            SendOutcome::NotTyped if !send.changed => {
                self.threads.held.insert(send.terminal, send.started);
            }
            _ => {
                self.threads.held.remove(&send.terminal);
            }
        }
        let Some(mut thread) = self.threads.threads.get(&send.key).cloned() else {
            return;
        };
        let mut changed = false;
        for (id, index) in send.messages {
            changed |= finish_send(&mut thread, id, index, outcome);
        }
        if changed {
            let sent = sent_answer(&thread);
            self.keep_thread(thread);
            if let Some(request) = sent {
                self.threads.await_stored(send.key.clone(), request);
            }
        }
        if !on_disk {
            self.threads.unsaved.insert(send.key.clone());
            let recovered = self.threads.store.recovered(&send.key.0, &send.key.1);
            self.threads
                .recoveries
                .push(recovered.map(|_| send.key).boxed());
        }
    }

    /// The store has written what it couldn't: the thread's messages may go.
    pub(super) fn thread_recovered(&mut self, key: &ThreadKey) {
        self.threads.unsaved.remove(key);
    }

    /// Takes the requests the user closed or removed out of the thread's prompts that aren't typed
    /// yet. Nothing else changes a prompt once it is made: not who the thread is bound to now, not
    /// what is queued since, not an answer. What was taken out is queued again, which a closed
    /// request's messages never leave.
    fn withdraw_closed(&mut self, key: &ThreadKey, thread: &mut Thread) {
        for send in self.threads.sends.values_mut().filter(|it| it.key == *key) {
            // One that was withdrawn may be of an earlier thread of this panel.
            if !send.typing.waiting() {
                continue;
            }
            let Some(left) = send.parts.without(|id| taken_out(thread, id)) else {
                continue;
            };
            if !send.typing.reduce((!left.is_empty()).then(|| left.text())) {
                continue;
            }
            send.parts = left;
            send.messages.retain(|(id, index)| {
                let out = taken_out(thread, *id);
                if out {
                    finish_send(thread, *id, *index, SendOutcome::NotTyped);
                }
                !out
            });
        }
    }

    /// Stores a thread that changed and has it pushed.
    fn keep_thread(&mut self, mut thread: Thread) {
        let key = (thread.space.clone(), thread.panel.clone());
        self.withdraw_closed(&key, &mut thread);
        self.threads.store.put(&thread);
        let other_app = self.other_app(&thread);
        self.note_other_app(key.clone(), other_app);
        self.threads.threads.insert(key.clone(), thread);
        self.thread_changed(&key);
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(super) fn test_hide_thread(&mut self, space: &SpaceId, panel: &str) {
        let mut thread = Thread::new(space.clone(), panel.to_owned());
        thread.hidden_ms = Some(self.wall.now_unix_ms());
        self.keep_thread(thread);
    }

    #[cfg(all(test, feature = "test-support"))]
    pub(super) fn test_has_thread(&self, space: &SpaceId, panel: &str) -> bool {
        self.threads
            .threads
            .contains_key(&(space.clone(), panel.to_owned()))
    }

    /// Drops the threads of panels removed for good, and what a new panel finds under its ID.
    fn drop_left_over(&mut self) {
        let ended = self.panels.take_ended();
        for key in ended.into_iter().chain(self.panels.take_made()) {
            self.drop_thread(&key);
        }
    }

    /// Starts the thread of a panel just made, bound to the agent that made it when a prompt
    /// can be typed into it.
    pub(super) fn start_thread(&mut self, key: ThreadKey, creator: Option<TermId>) {
        // What the ID's earlier panel left goes first, so that it doesn't take this one too.
        self.drop_left_over();
        let Some(agent) = creator.and_then(|terminal| self.thread_agent(&key.0, terminal).ok())
        else {
            return;
        };
        let mut thread = Thread::new(key.0, key.1);
        thread.agent = Some(agent);
        self.keep_thread(thread);
    }

    /// An agent's `respond`: the thread changes as a whole or not at all, and the sends still
    /// out forget the messages the answer proves arrived.
    pub(super) fn answer_requests(
        &mut self,
        space: SpaceId,
        args: RespondArgs,
    ) -> Result<Responded, RespondError> {
        let key = (space, args.panel);
        let away =
            self.hidden(&key) && self.panels.presence(&key.0, &key.1) != PanelPresence::Shown;
        if away || check_panel_id(&key).is_err() {
            return Err(RespondError::Panel(PanelApiError::UnknownPanel {
                id: key.1,
            }));
        }
        let by = args.by.map(|terminal| ThreadAgent {
            instance: self.backend_instance(),
            app: self
                .terminals
                .terminal_agent(&terminal)
                .and_then(|status| status.app.clone())
                .unwrap_or_default(),
            terminal,
        });
        let response = Response {
            requests: args.requests,
            phase: args.phase,
            text: args.text,
            by,
        };
        let known = self.threads.threads.contains_key(&key);
        let mut thread = self.thread_or_new(&key);
        let asks = response.phase == ResponsePhase::NeedsReply;
        let done = respond(&mut thread, &response, self.wall.now_unix_ms()).map_err(|refusal| {
            let field = |field, rule: String| {
                RespondError::Panel(PanelApiError::InvalidField { field, rule })
            };
            match refusal {
                ThreadRefusal::UnknownRequest(id) => {
                    if !known && self.panels.presence(&key.0, &key.1) == PanelPresence::Gone {
                        RespondError::Panel(PanelApiError::UnknownPanel { id: key.1.clone() })
                    } else {
                        RespondError::UnknownRequest(id)
                    }
                }
                ThreadRefusal::RequestClosed(id) => RespondError::RequestClosed(id),
                ThreadRefusal::NotSent(id) => RespondError::NotSent(id),
                ThreadRefusal::ThreadFull => RespondError::ThreadFull,
                ThreadRefusal::Text(rule) => field("text", rule),
                other => field("requests", format!("can't be taken: {other}")),
            }
        })?;
        for send in self.threads.sends.values_mut() {
            if send.key == key {
                send.messages
                    .retain(|message| !done.settled.contains(message));
            }
        }
        if asks {
            if let Ok((view, _)) = self.panels.get(&key.0, &key.1) {
                thread.title = view.file.title.as_deref().and_then(question_title);
            }
        }
        self.keep_thread(thread);
        Ok(done)
    }

    fn drop_thread(&mut self, key: &ThreadKey) {
        if self.threads.threads.remove(key).is_none() {
            return;
        }
        // A send of it may still wait for the store: it must not type after this.
        for send in self.threads.sends.values().filter(|send| send.key == *key) {
            send.typing.withdraw();
        }
        self.threads.holds.remove(key);
        self.threads.unsaved.remove(key);
        self.threads.other_apps.remove(key);
        self.threads.store.remove(&key.0, &key.1);
        self.thread_changed(key);
    }

    fn thread_changed(&mut self, key: &ThreadKey) {
        if ItemThread::of(&key.1).is_some() {
            self.tracker.raise();
            return;
        }
        let layouts = &self.layouts;
        for (conn, state) in &mut self.conns {
            if layouts.watched(*conn) == Some(&key.0) {
                state.threads_out.insert(key.clone());
            }
        }
    }

    /// A new watch is sent every thread of its space.
    pub(super) fn offer_threads(&mut self, conn: ConnectionId, space: &SpaceId) {
        let keys: Vec<ThreadKey> = self
            .threads
            .threads
            .iter()
            .filter(|(key, thread)| {
                key.0 == *space && thread.hidden_ms.is_none() && ItemThread::of(&key.1).is_none()
            })
            .map(|(key, _)| key.clone())
            .collect();
        if let Some(state) = self.conns.get_mut(&conn) {
            state.threads_out.extend(keys);
        }
    }

    /// The messages of the threads any connection is owed, as they are now.
    pub(super) fn thread_messages(&self) -> BTreeMap<ThreadKey, DaemonMessage> {
        let owed: BTreeSet<&ThreadKey> = self
            .conns
            .values()
            .flat_map(|state| &state.threads_out)
            .collect();
        if owed.is_empty() {
            return BTreeMap::new();
        }
        let view = self.delivery.view();
        let instance = self.backend_instance();
        owed.into_iter()
            .map(|key| {
                let thread = self.threads.threads.get(key);
                let shown = thread.filter(|thread| thread.hidden_ms.is_none());
                let thread = shown.map(|thread| {
                    let hold = self.thread_hold(key, &view);
                    wire_thread(thread, hold, self.other_app(thread), &instance)
                });
                let push = PanelThreadPush {
                    space: key.0 .0.clone(),
                    panel: key.1.clone(),
                    thread,
                };
                (key.clone(), DaemonMessage::PanelThread(push))
            })
            .collect()
    }

    pub(super) fn send_panel_request(&mut self, conn: ConnectionId, message: SendPanelRequest) {
        let SendPanelRequest {
            request,
            space,
            panel,
            text,
            terminal,
            reply_to,
            key: named,
            worktree,
        } = message;
        let key = (SpaceId(space), panel);
        let taken = self.take_request(conn, &key, &text, terminal, (reply_to, named), worktree);
        self.answer_thread_call(conn, request, key, taken);
    }

    pub(super) fn save_panel_draft(&mut self, conn: ConnectionId, message: SavePanelDraft) {
        let SavePanelDraft {
            request,
            space,
            panel,
            id,
            anchor,
            text,
            key: named,
        } = message;
        let key = (SpaceId(space), panel);
        let taken = self.take_draft(conn, &key, id, anchor, &text, named);
        self.answer_thread_call(conn, request, key, taken);
    }

    pub(super) fn panel_thread_action(&mut self, conn: ConnectionId, message: PanelThreadAction) {
        let PanelThreadAction {
            request,
            space,
            panel,
            action,
        } = message;
        let key = (SpaceId(space), panel);
        let taken = self
            .take_action(conn, &key, action)
            .map(|()| Taken::default());
        self.answer_thread_call(conn, request, key, taken);
    }

    fn take_request(
        &mut self,
        conn: ConnectionId,
        key: &ThreadKey,
        text: &str,
        terminal: Option<TermId>,
        (reply_to, named): (Option<u64>, Option<String>),
        worktree: Option<String>,
    ) -> Result<Taken, Refusal> {
        self.check_watched(conn, &key.0)?;
        check_panel_id(key)?;
        self.check_shown(key)?;
        let named = match reply_to {
            Some(_) => None,
            None => Some(client_key(named)?),
        };
        // Made already: nothing more is stored or typed.
        let known = named
            .as_deref()
            .and_then(|named| keyed(&self.thread_or_new(key), named));
        if let Some(Keyed::Sent(id)) = known {
            let differs = sent_differs(&self.thread_or_new(key), id, text, None);
            return Ok(Taken::sent(id, differs));
        }
        self.check_worktree(key, worktree.as_deref())?;
        let agent = terminal
            .clone()
            .map(|terminal| self.thread_agent(&key.0, terminal))
            .transpose()?;
        let mut thread = self.thread_or_new(key);
        let now = self.wall.now_unix_ms();
        let id = match reply_to {
            Some(id) => {
                answer_question(&mut thread, id, None, text, agent, now).map_err(refused)?;
                None
            }
            None => {
                let id = self.driver.core_mut().take_id();
                add_request_in(&mut thread, id, text, agent, named, worktree, now)
                    .map_err(refused)?;
                Some(id)
            }
        };
        // The user's own send tries a held terminal again.
        if let Some(terminal) = terminal {
            self.threads.held.remove(&terminal);
        }
        self.keep_thread(thread);
        Ok(Taken { id, differs: false })
    }

    /// An agent is told to work in `worktree` only once git let the panel read it: `panel.json`,
    /// or another client, can name any folder.
    fn check_worktree(&self, key: &ThreadKey, worktree: Option<&str>) -> Result<(), Refusal> {
        let read = |path| self.scheduler.read_worktree(&key.0, &key.1, path);
        match worktree {
            Some(path) if !read(path) => Err((
                ErrorCode::InvalidRequest,
                "This panel hasn't read the changes of this worktree, so no agent is told to work \
                 in it. Wait until they show, or choose another worktree."
                    .to_owned(),
            )),
            _ => Ok(()),
        }
    }

    fn take_draft(
        &mut self,
        conn: ConnectionId,
        key: &ThreadKey,
        id: Option<u64>,
        anchor: Option<Box<wire::Anchor>>,
        text: &str,
        named: Option<String>,
    ) -> Result<Taken, Refusal> {
        self.check_watched(conn, &key.0)?;
        check_panel_id(key)?;
        self.check_shown(key)?;
        let mut thread = self.thread_or_new(key);
        let now = self.wall.now_unix_ms();
        let id = match (id, anchor) {
            (Some(id), None) => {
                if comment_sent(&thread, id) {
                    return Ok(Taken::sent(id, sent_differs(&thread, id, text, None)));
                }
                edit_draft(&mut thread, id, text, now).map_err(refused)?;
                id
            }
            (None, Some(anchor)) => {
                let anchor = model_anchor(*anchor);
                let named = client_key(named)?;
                let known = keyed(&thread, &named);
                if let Some(Keyed::Sent(id)) = known {
                    let differs = sent_differs(&thread, id, text, Some(&anchor));
                    return Ok(Taken::sent(id, differs));
                }
                self.check_worktree(key, anchor_worktree(&anchor))?;
                match known.and_then(Keyed::draft) {
                    Some(id) => {
                        rewrite_draft(&mut thread, id, text, Some(anchor), now).map_err(refused)?;
                        id
                    }
                    None => {
                        let id = self.driver.core_mut().take_id();
                        add_draft(&mut thread, id, text, anchor, Some(named), now)
                            .map_err(refused)?;
                        id
                    }
                }
            }
            _ => {
                return Err((
                    ErrorCode::InvalidRequest,
                    "a new draft names its lines, and an edit doesn't".to_owned(),
                ))
            }
        };
        self.keep_thread(thread);
        Ok(Taken {
            id: Some(id),
            differs: false,
        })
    }

    fn take_action(
        &mut self,
        conn: ConnectionId,
        key: &ThreadKey,
        action: ThreadAction,
    ) -> Result<(), Refusal> {
        self.check_watched(conn, &key.0)?;
        check_panel_id(key)?;
        let now = self.wall.now_unix_ms();
        let thread = match action {
            ThreadAction::Send { requests, terminal } => {
                self.check_shown(key)?;
                let agent = self.thread_agent(&key.0, terminal.clone())?;
                let mut thread = self.thread_or_new(key);
                release(&mut thread, &requests, agent, now).map_err(refused)?;
                self.threads.held.remove(&terminal);
                thread
            }
            ThreadAction::Close { id } => {
                let mut thread = self.thread_or_new(key);
                close_request(&mut thread, id, now).map_err(refused)?;
                thread
            }
            ThreadAction::SendDrafts { drafts, terminal } => {
                self.check_shown(key)?;
                let agent = terminal
                    .clone()
                    .map(|terminal| self.thread_agent(&key.0, terminal))
                    .transpose()?;
                let drafts: Vec<(u64, DraftPlace)> = drafts
                    .into_iter()
                    .map(|draft| (draft.id, model_place(draft.place)))
                    .collect();
                let mut thread = self.thread_or_new(key);
                send_drafts(&mut thread, &drafts, agent, now).map_err(refused)?;
                if let Some(terminal) = terminal {
                    self.threads.held.remove(&terminal);
                }
                thread
            }
            ThreadAction::Remove { id } => {
                let mut thread = self.thread_or_new(key);
                remove(&mut thread, id).map_err(refused)?;
                thread
            }
        };
        self.keep_thread(thread);
        Ok(())
    }

    fn thread_or_new(&self, key: &ThreadKey) -> Thread {
        self.threads
            .threads
            .get(key)
            .cloned()
            .unwrap_or_else(|| Thread::new(key.0.clone(), key.1.clone()))
    }

    fn check_watched(&self, conn: ConnectionId, space: &SpaceId) -> Result<(), Refusal> {
        if self.layouts.watched(conn) == Some(space) {
            return Ok(());
        }
        Err((
            ErrorCode::InvalidRequest,
            "the connection doesn't watch that space".to_owned(),
        ))
    }

    /// A send needs its panel in sight. Whether the space is at rest doesn't matter: the
    /// sender's watch has just brought it back.
    fn check_shown(&self, key: &ThreadKey) -> Result<(), Refusal> {
        let why = match self.panels.presence(&key.0, &key.1) {
            PanelPresence::Shown => return Ok(()),
            PanelPresence::Away => format!("the panel {} can't be read now", key.1),
            PanelPresence::Gone => format!("the space has no panel {}", key.1),
        };
        Err((ErrorCode::UnknownPanel, why))
    }

    /// The agent of a terminal a send names, which must take a typed prompt.
    pub(super) fn thread_agent(
        &self,
        space: &SpaceId,
        terminal: TermId,
    ) -> Result<ThreadAgent, Refusal> {
        if self.terminals.space_of_terminal(&terminal).as_ref() != Some(space) {
            return Err((
                ErrorCode::UnknownTerminal,
                "the space lists no such terminal".to_owned(),
            ));
        }
        if self.terminals.terminal_state(&terminal) != Some(TermState::Running) {
            return Err((
                ErrorCode::InvalidRequest,
                "the terminal has exited".to_owned(),
            ));
        }
        let capabilities = self.driver.backend().capabilities();
        if !(capabilities.agent_state && capabilities.prompt_delivery) {
            return Err((
                ErrorCode::NotSupported,
                "this host's terminal backend can't type a prompt into a terminal".to_owned(),
            ));
        }
        let Some(status) = self.terminals.terminal_agent(&terminal) else {
            return Err((
                ErrorCode::NoAgentStatus,
                "the terminal reports no agent status".to_owned(),
            ));
        };
        let app = status.app.as_deref();
        if let Some(why) = self.delivery.prompt_refusal(app) {
            return Err((ErrorCode::NotSupported, why));
        }
        Ok(ThreadAgent {
            instance: self.backend_instance(),
            app: app.unwrap_or_default().to_owned(),
            terminal,
        })
    }

    /// The user pressed Start on an item that has none, whose owner is `agent`.
    pub(super) fn press_start(
        &mut self,
        item: u64,
        space: &SpaceId,
        agent: ThreadAgent,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let mut thread = Thread::new(space.clone(), ItemThread::Start(item).panel_id());
        thread.pressed_as = name;
        self.press_new(thread, &start_text(item), agent)
    }

    /// The user answers an item that waits for them, whose owner is `agent`. It takes the place of
    /// an answer that may have been sent, and is refused while one waits or is being typed, so that
    /// no words are lost unseen.
    pub(super) fn press_answer(
        &mut self,
        item: &TrackerItem,
        agent: ThreadAgent,
        text: &str,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let key = (item.space.clone(), ItemThread::Answer(item.id).panel_id());
        let there = self.threads.threads.get(&key).and_then(user_message);
        if there.is_some_and(|(_, delivery)| delivery != Delivery::Unsure) {
            return Err((
                ErrorCode::InvalidRequest,
                "Another answer is still on its way to the agent. Drop it first, or wait until it \
                 was sent."
                    .to_owned(),
            ));
        }
        let mut thread = Thread::new(key.0, key.1);
        thread.wait = item.wait;
        thread.pressed_as = name;
        thread.title = Some(item.title.clone());
        self.press_new(thread, text, agent)
    }

    fn press_new(
        &mut self,
        mut thread: Thread,
        text: &str,
        agent: ThreadAgent,
    ) -> Result<(), Refusal> {
        let now = self.wall.now_unix_ms();
        let terminal = agent.terminal.clone();
        let id = self.driver.core_mut().take_id();
        add_request(&mut thread, id, text, Some(agent), None, now).map_err(refused)?;
        self.threads.held.remove(&terminal);
        self.keep_thread(thread);
        Ok(())
    }

    /// Sends the item's Start or answer again. While it waits for less than a day, or is being
    /// typed, only the press is another.
    pub(super) fn press_again(
        &mut self,
        item: &TrackerItem,
        what: ItemThread,
        agent: ThreadAgent,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let key = (item.space.clone(), what.panel_id());
        let mut thread = self.thread_or_new(&key);
        thread.press = Some(self.driver.core_mut().take_id());
        thread.pressed_as = name;
        let now = self.wall.now_unix_ms();
        let terminal = agent.terminal.clone();
        let waiting = oldest_queued(&thread)
            .is_some_and(|queued| now.saturating_sub(queued) < HELD_MAX_AGE_MS);
        if waiting {
            self.keep_thread(thread);
            return Ok(());
        }
        let ids: Vec<u64> = thread.requests.iter().map(|request| request.id).collect();
        // It leaves a line that is being typed alone.
        release(&mut thread, &ids, agent, now).map_err(refused)?;
        self.threads.held.remove(&terminal);
        self.keep_thread(thread);
        Ok(())
    }

    /// The user withdraws a Start or an answer. What was typed stays typed.
    pub(super) fn drop_item_thread(&mut self, what: ItemThread, space: &SpaceId) {
        self.drop_thread(&(space.clone(), what.panel_id()));
    }

    /// A Postpone withdraws a Start or an answer that hasn't been handed over to be typed. One
    /// that has is kept, so the item's row says so.
    pub(super) fn withdraw_item_thread(&mut self, what: ItemThread, space: &SpaceId) {
        let key = (space.clone(), what.panel_id());
        let Some(thread) = self.threads.threads.get(&key) else {
            return;
        };
        // By the request, not the key: a send of an earlier one of the item, dropped, has that key
        // too, and may still be out.
        let request = thread.requests.first().map(|request| request.id);
        // Withdrawn here, or too late for that: the last send says which, since one before it may
        // still be out.
        let mut handed_over = oldest_queued(thread).is_none();
        for send in self.threads.sends.values() {
            if send.parts.ids().any(|id| Some(id) == request) {
                send.typing.withdraw();
                handed_over = send.typing.began();
            }
        }
        if !handed_over {
            self.drop_thread(&key);
        }
    }

    /// An item's Start or answer as clients see it.
    pub(super) fn item_message(
        &self,
        what: ItemThread,
        space: &SpaceId,
        view: &DeliveryView,
        instance: &str,
    ) -> Option<wire::PanelThread> {
        let key = (space.clone(), what.panel_id());
        let thread = self.threads.threads.get(&key)?;
        let hold = self.thread_hold(&key, view);
        Some(wire_thread(thread, hold, self.other_app(thread), instance))
    }

    /// The user's answer to one of the `questions`, from a connection that needn't watch its space.
    pub(super) fn answer_question(&mut self, conn: ConnectionId, message: AnswerQuestion) {
        let AnswerQuestion {
            request,
            space,
            panel,
            question,
            asking,
            terminal,
            text,
        } = message;
        let key = (SpaceId(space), panel);
        let taken = self.take_question_answer(conn, &key, (question, asking), terminal, &text);
        let answer = match taken {
            Ok(()) => DaemonMessage::QuestionAnswered(QuestionAnswered { request }),
            Err((code, message)) => DaemonMessage::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_terminal_out(conn, answer);
    }

    fn take_question_answer(
        &mut self,
        conn: ConnectionId,
        key: &ThreadKey,
        (question, asking): (u64, u64),
        terminal: TermId,
        text: &str,
    ) -> Result<(), Refusal> {
        self.check_watching(conn)?;
        check_panel_id(key)?;
        // One that can't be read now is listed too, and its answer waits as in its thread.
        if self.hidden(key) || self.panels.presence(&key.0, &key.1) == PanelPresence::Gone {
            return Err((
                ErrorCode::UnknownPanel,
                format!("the space has no panel {}", key.1),
            ));
        }
        let mut thread = self.thread_or_new(key);
        let now = self.wall.now_unix_ms();
        answer_question(&mut thread, question, Some(asking), text, None, now).map_err(refused)?;
        // Nobody can choose another agent here, and an answer nobody gets would go unseen.
        let Some(agent) = thread.agent.clone() else {
            return Err((
                ErrorCode::InvalidRequest,
                "The panel has no agent to tell. Answer on the panel, where you can choose one."
                    .to_owned(),
            ));
        };
        // Another window may have sent the panel's thread to another agent since.
        if agent.terminal != terminal || self.thread_agent(&key.0, terminal)? != agent {
            return Err((
                ErrorCode::InvalidRequest,
                "The panel's agent has changed. Answer on the panel, where you can choose one."
                    .to_owned(),
            ));
        }
        self.threads.held.remove(&agent.terminal);
        self.keep_thread(thread);
        Ok(())
    }

    pub(super) fn check_watching(&self, conn: ConnectionId) -> Result<(), Refusal> {
        if self.conns.get(&conn).is_some_and(|state| state.watching) {
            return Ok(());
        }
        Err((
            ErrorCode::InvalidRequest,
            "the connection doesn't watch terminals".to_owned(),
        ))
    }

    fn answer_thread_call(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        (space, panel): ThreadKey,
        taken: Result<Taken, Refusal>,
    ) {
        let message = match taken {
            Ok(Taken { id, differs }) => DaemonMessage::PanelThreadDone(PanelThreadDone {
                request,
                space: space.0,
                panel,
                id,
                differs,
            }),
            Err((code, message)) => DaemonMessage::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_terminal_out(conn, message);
    }
}

/// Whether the thread is on disk as it was last put, once it is; `false` when it never will be.
async fn on_disk(store: &dyn ThreadStore, (space, panel): &ThreadKey) -> bool {
    while !store.stored(space, panel).await {
        if !store.recovered(space, panel).await {
            return false;
        }
    }
    true
}

/// The request of a user's answer to a Tracker item that was sent.
fn sent_answer(thread: &Thread) -> Option<u64> {
    let answer = matches!(ItemThread::of(&thread.panel), Some(ItemThread::Answer(_)));
    let sent = answer && user_message(thread)?.1 == Delivery::Sent;
    sent.then(|| thread.requests[0].id)
}

/// What a client's thread call is answered with.
#[derive(Default)]
struct Taken {
    id: Option<u64>,
    differs: bool,
}

impl Taken {
    /// What was sent already, and whether with other words or lines than the call's.
    fn sent(id: u64, differs: bool) -> Taken {
        Taken {
            id: Some(id),
            differs,
        }
    }
}

/// An ID with a dot first isn't a panel's: the threads of Tracker items are out of reach of what
/// acts on panels.
fn check_panel_id(key: &ThreadKey) -> Result<(), Refusal> {
    if key.1.starts_with('.') {
        return Err((
            ErrorCode::UnknownPanel,
            format!("the space has no panel {}", key.1),
        ));
    }
    Ok(())
}

/// The key a client gives a new comment or request.
fn client_key(key: Option<String>) -> Result<String, Refusal> {
    match key {
        Some(key) if key.len() == 32 && key.bytes().all(|byte| byte.is_ascii_hexdigit()) => Ok(key),
        _ => Err((
            ErrorCode::InvalidRequest,
            "a new comment or request names its key, 32 hex digits".to_owned(),
        )),
    }
}

fn refused(refusal: ThreadRefusal) -> Refusal {
    (ErrorCode::InvalidRequest, refusal.to_string())
}

/// The thread as clients see it: an agent of another backend instance isn't named.
pub(super) fn wire_thread(
    thread: &Thread,
    hold: Option<Hold>,
    other_app: Option<String>,
    instance: &str,
) -> wire::PanelThread {
    wire::PanelThread {
        agent: wire_agent(thread.agent.as_ref(), instance),
        hold: hold.map(wire_hold),
        requests: thread
            .requests
            .iter()
            .map(|request| wire_request(request, instance))
            .collect(),
        other_app,
        drafts: thread.drafts.iter().map(wire_draft).collect(),
    }
}

fn wire_draft(draft: &Draft) -> wire::ThreadDraft {
    wire::ThreadDraft {
        id: draft.id,
        text: draft.text.clone(),
        anchor: wire_anchor(&draft.anchor),
        created_ms: draft.created_ms,
        updated_ms: draft.updated_ms,
    }
}

fn wire_anchor(anchor: &Anchor) -> wire::Anchor {
    match anchor {
        Anchor::Diff(diff) => wire::Anchor::Diff(wire_diff(diff)),
        Anchor::Passage(passage) => wire::Anchor::Passage(wire::PassageAnchor {
            file: passage.file.clone(),
            start: passage.start,
            end: passage.end,
            text: passage.text.clone(),
            cut: passage.cut,
            before: passage.before.clone(),
            after: passage.after.clone(),
            only: wire::Only {
                text: passage.only.text,
                before: passage.only.before,
                after: passage.only.after,
                both: passage.only.both,
                gap: passage.only.gap,
            },
            lost: passage.lost,
            whole: passage.whole,
            of: passage.of.as_ref().map(wire_item_text),
        }),
        Anchor::Part(part) => wire::Anchor::Part(wire::PartAnchor {
            kind: match part.kind {
                PartKind::Node => wire::PartKind::Node,
                PartKind::Group => wire::PartKind::Group,
            },
            id: part.id.clone(),
            text: part.text.clone(),
            cut: part.cut,
            lost: part.lost,
            note: part.note.as_ref().map(|note| wire::NoteBlock {
                file: note.file.clone(),
                start: note.start,
                end: note.end,
                hash: note.hash.clone(),
                before: note.before.clone(),
                after: note.after.clone(),
                once: note.once,
                between: note.between,
                alone: note.alone,
                relabelled: note.relabelled,
            }),
        }),
    }
}

fn wire_item_text(of: &ItemText) -> wire::ItemText {
    wire::ItemText {
        subject: wire::Subject {
            id: of.subject.id.clone(),
            label: of.subject.label.clone(),
            worktree: of.subject.worktree.clone(),
        },
        part: match of.part {
            TextPart::Description => wire::TextPart::Description,
            TextPart::Comment => wire::TextPart::Comment,
            TextPart::Review => wire::TextPart::Review,
        },
        id: of.id.clone(),
        author: of.author.clone(),
        url: of.url.clone(),
    }
}

fn wire_diff(diff: &DiffAnchor) -> wire::DiffAnchor {
    wire::DiffAnchor {
        path: diff.path.clone(),
        side: match diff.side {
            DiffSide::Old => wire::DiffSide::Old,
            DiffSide::New => wire::DiffSide::New,
        },
        section: diff.section,
        start: diff.start,
        end: diff.end,
        blob: diff.blob.clone(),
        lines: diff
            .lines
            .iter()
            .map(|line| wire::QuotedLine {
                text: line.text.clone(),
                changed: line.changed,
                cut: line.cut,
            })
            .collect(),
        subject: diff.subject.as_ref().map(|subject| wire::Subject {
            id: subject.id.clone(),
            label: subject.label.clone(),
            worktree: subject.worktree.clone(),
        }),
        lost: diff.lost,
        about: diff.about.as_ref().map(|about| wire::AboutThread {
            url: about.url.clone(),
            said: about
                .said
                .iter()
                .map(|said| wire::Said {
                    author: said.author.clone(),
                    text: said.text.clone(),
                    cut: said.cut,
                })
                .collect(),
            left: about.left,
        }),
    }
}

fn model_anchor(anchor: wire::Anchor) -> Anchor {
    match anchor {
        wire::Anchor::Diff(diff) => Anchor::Diff(model_diff(diff)),
        wire::Anchor::Passage(passage) => Anchor::Passage(PassageAnchor {
            file: passage.file,
            start: passage.start,
            end: passage.end,
            text: passage.text,
            cut: passage.cut,
            before: passage.before,
            after: passage.after,
            only: Only {
                text: passage.only.text,
                before: passage.only.before,
                after: passage.only.after,
                both: passage.only.both,
                gap: passage.only.gap,
            },
            lost: passage.lost,
            whole: passage.whole,
            of: passage.of.map(model_item_text),
        }),
        wire::Anchor::Part(part) => Anchor::Part(PartAnchor {
            kind: match part.kind {
                wire::PartKind::Node => PartKind::Node,
                wire::PartKind::Group => PartKind::Group,
            },
            id: part.id,
            text: part.text,
            cut: part.cut,
            lost: part.lost,
            note: part.note.map(|note| NoteBlock {
                file: note.file,
                start: note.start,
                end: note.end,
                hash: note.hash,
                before: note.before,
                after: note.after,
                once: note.once,
                between: note.between,
                alone: note.alone,
                relabelled: note.relabelled,
            }),
        }),
    }
}

fn model_item_text(of: wire::ItemText) -> ItemText {
    ItemText {
        subject: Subject {
            id: of.subject.id,
            label: of.subject.label,
            worktree: of.subject.worktree,
        },
        part: match of.part {
            wire::TextPart::Description => TextPart::Description,
            wire::TextPart::Comment => TextPart::Comment,
            wire::TextPart::Review => TextPart::Review,
        },
        id: of.id,
        author: of.author,
        url: of.url,
    }
}

fn model_diff(diff: wire::DiffAnchor) -> DiffAnchor {
    DiffAnchor {
        path: diff.path,
        side: match diff.side {
            wire::DiffSide::Old => DiffSide::Old,
            wire::DiffSide::New => DiffSide::New,
        },
        section: diff.section,
        start: diff.start,
        end: diff.end,
        blob: diff.blob,
        lines: diff
            .lines
            .into_iter()
            .map(|line| QuotedLine {
                text: line.text,
                changed: line.changed,
                cut: line.cut,
            })
            .collect(),
        subject: diff.subject.map(|subject| Subject {
            id: subject.id,
            label: subject.label,
            worktree: subject.worktree,
        }),
        lost: diff.lost,
        about: diff.about.map(|about| AboutThread {
            url: about.url,
            said: about
                .said
                .into_iter()
                .map(|said| Said {
                    author: said.author,
                    text: said.text,
                    cut: said.cut,
                })
                .collect(),
            left: about.left,
        }),
    }
}

fn model_place(place: wire::DraftPlace) -> DraftPlace {
    match place {
        wire::DraftPlace::At {
            start,
            end,
            section,
            blob,
        } => DraftPlace::At {
            start,
            end,
            section,
            blob,
        },
        wire::DraftPlace::Relabelled { start, end } => DraftPlace::Relabelled { start, end },
        wire::DraftPlace::Lost => DraftPlace::Lost,
        wire::DraftPlace::Unchecked => DraftPlace::Unchecked,
    }
}

fn wire_agent(agent: Option<&ThreadAgent>, instance: &str) -> Option<wire::ThreadAgent> {
    agent
        .filter(|agent| agent.instance == instance)
        .map(|agent| wire::ThreadAgent {
            terminal: agent.terminal.clone(),
            app: agent.app.clone(),
        })
}

fn wire_hold(hold: Hold) -> wire::ThreadHold {
    match hold {
        Hold::PanelUnavailable => wire::ThreadHold::PanelUnavailable,
        Hold::NoAgent => wire::ThreadHold::NoAgent,
        Hold::Gone => wire::ThreadHold::Gone,
        Hold::OtherProgram => wire::ThreadHold::OtherProgram,
        Hold::Old => wire::ThreadHold::Old,
        Hold::Blocked => wire::ThreadHold::Blocked,
        Hold::Busy => wire::ThreadHold::Busy,
        Hold::NotSaved => wire::ThreadHold::NotSaved,
    }
}

fn wire_request(request: &PanelRequest, instance: &str) -> wire::ThreadRequest {
    wire::ThreadRequest {
        anchor: request.anchor.as_ref().map(wire_anchor),
        id: request.id,
        origin: match request.origin {
            RequestOrigin::User => wire::ThreadOrigin::User,
            RequestOrigin::Panel => wire::ThreadOrigin::Panel,
        },
        reached: request.reached,
        phase: match request.phase {
            RequestPhase::Open => wire::ThreadPhase::Open,
            RequestPhase::Working => wire::ThreadPhase::Working,
            RequestPhase::Waiting => wire::ThreadPhase::Waiting,
            RequestPhase::Done => wire::ThreadPhase::Done,
            RequestPhase::Error => wire::ThreadPhase::Error,
            RequestPhase::Closed => wire::ThreadPhase::Closed,
        },
        progress: request.progress.clone(),
        messages: request
            .messages
            .iter()
            .map(|message| wire_message(message, instance))
            .collect(),
        created_ms: request.created_ms,
        updated_ms: request.updated_ms,
    }
}

fn wire_delivery(delivery: Delivery) -> wire::ThreadDelivery {
    match delivery {
        Delivery::Queued => wire::ThreadDelivery::Queued,
        Delivery::Sending => wire::ThreadDelivery::Sending,
        Delivery::Sent => wire::ThreadDelivery::Sent,
        Delivery::Unsure => wire::ThreadDelivery::Unsure,
    }
}

fn wire_message(message: &ThreadMessage, instance: &str) -> wire::ThreadMessage {
    match message {
        ThreadMessage::User {
            text,
            at_ms,
            queued_ms,
            delivery,
        } => wire::ThreadMessage::User {
            text: text.clone(),
            at_ms: *at_ms,
            queued_ms: *queued_ms,
            delivery: wire_delivery(*delivery),
        },
        ThreadMessage::Agent {
            text,
            at_ms,
            kind,
            by,
        } => wire::ThreadMessage::Agent {
            text: text.clone(),
            at_ms: *at_ms,
            kind: match kind {
                ReplyKind::Reply => wire::ThreadReplyKind::Reply,
                ReplyKind::Question => wire::ThreadReplyKind::Question,
                ReplyKind::Done => wire::ThreadReplyKind::Done,
                ReplyKind::Error => wire::ThreadReplyKind::Error,
            },
            by: wire_agent(by.as_ref(), instance),
        },
    }
}

#[cfg(all(test, feature = "test-support"))]
mod tests {
    use super::*;
    use crate::model::AgentState;
    use crate::rpc::server::tests::acceptance::Rig;

    fn key(rig: &Rig, panel: &str) -> ThreadKey {
        (rig.space.clone(), panel.to_owned())
    }

    #[tokio::test]
    async fn only_a_thread_with_a_queued_message_is_held() {
        let mut rig = Rig::new().await;
        // Nothing has read this space, so its panels aren't taken for gone.
        let unread = SpaceId(format!("{}-unread", rig.space.0));
        let (quiet, waiting) = (
            (unread.clone(), "quiet".to_owned()),
            (unread, "waiting".to_owned()),
        );
        let mut queued = Thread::new(waiting.0.clone(), waiting.1.clone());
        add_request(&mut queued, 1, "why?", None, None, 0).unwrap();
        let threads = &mut rig.server.threads.threads;
        threads.insert(quiet.clone(), Thread::new(quiet.0, quiet.1));
        threads.insert(waiting.clone(), queued);

        rig.server.pump_threads();
        assert_eq!(
            rig.server.threads.holds.keys().collect::<Vec<_>>(),
            [&waiting]
        );

        let thread = rig.server.threads.threads.get_mut(&waiting).unwrap();
        close_request(thread, 1, 0).unwrap();
        rig.server.pump_threads();
        assert!(rig.server.threads.holds.is_empty());
    }

    #[tokio::test]
    async fn a_hold_of_a_gone_terminal_is_forgotten() {
        let mut rig = Rig::new().await;
        rig.server.threads.held.insert(
            TermId("fake:gone".to_owned()),
            AgentStatus::new(AgentState::Idle),
        );

        rig.server.pump_threads();

        assert!(rig.server.threads.held.is_empty());
    }

    /// A message for another terminal doesn't keep this one looked at.
    #[tokio::test]
    async fn a_terminal_no_message_waits_for_is_not_looked_at_again() {
        let mut rig = Rig::new().await;
        let terminal = TermId("fake:t1".to_owned());
        let waiting = key(&rig, "waiting");
        let mut queued = Thread::new(waiting.0.clone(), waiting.1.clone());
        add_request(&mut queued, 1, "why?", None, None, 0).unwrap();
        let agent = |terminal: &str| {
            Some(ThreadAgent {
                terminal: TermId(terminal.to_owned()),
                app: "codex".to_owned(),
                instance: String::new(),
            })
        };
        let threads = &mut rig.server.threads;
        for (bound, goes_on) in [("fake:t1", true), ("fake:t2", false)] {
            queued.agent = agent(bound);
            threads.threads.insert(waiting.clone(), queued.clone());
            for look in [Look::Due, Look::Seen { taken: false }] {
                let status = AgentStatus::new(AgentState::Idle);
                threads.held.insert(terminal.clone(), status);
                assert_eq!(threads.looked(&terminal, look), goes_on, "{bound} {look:?}");
                assert_eq!(threads.held.contains_key(&terminal), goes_on);
            }
        }
    }

    #[tokio::test]
    async fn a_send_of_a_dropped_thread_leaves_nothing_to_its_id() {
        let mut rig = Rig::new().await;
        let ticket = SendTicket(1);
        let mut thread = Thread::new(rig.space.clone(), "dropped".to_owned());
        add_request(&mut thread, 1, "why?", None, None, 0).unwrap();
        let batch = take_prompt(&mut thread, "Checks", 16_384).unwrap();
        let send = ThreadSend {
            key: key(&rig, "dropped"),
            terminal: TermId("fake:t1".to_owned()),
            started: AgentStatus::new(AgentState::Idle),
            changed: false,
            parts: batch.parts,
            messages: batch.sends,
            stored: None,
            on_disk: Arc::default(),
            typing: Typing::default(),
        };
        rig.server.threads.sends.insert(ticket, send);

        // Dropped while its send waited for the store: nothing was typed.
        rig.server.thread_outcome(ticket, Err(Aborted));

        assert!(rig.server.threads.unsaved.is_empty());
        assert!(rig.server.threads.recoveries.is_empty());
    }

    /// As the store is once its writer has died.
    struct Stopped;

    impl ThreadStore for Stopped {
        fn load(&self) -> Vec<Thread> {
            Vec::new()
        }

        fn put(&self, _: &Thread) {}

        fn remove(&self, _: &SpaceId, _: &str) {}

        fn stored(&self, _: &SpaceId, _: &str) -> BoxFuture<'static, bool> {
            future::ready(false).boxed()
        }

        fn recovered(&self, _: &SpaceId, _: &str) -> BoxFuture<'static, bool> {
            future::ready(false).boxed()
        }
    }

    #[test]
    fn an_answer_that_is_never_stored_is_waited_for_no_longer() {
        let mut threads = Threads::load(Arc::new(Stopped));
        threads.await_stored((SpaceId("/p".to_owned()), ".answer/1".to_owned()), 1);
        let answer = futures::StreamExt::next(&mut threads.answers).now_or_never();
        assert_eq!(answer, Some(Some(None)));
        assert!(threads.answers.is_empty());
    }
}

//! The client's outbound channel: one slot per connected host, through which anything in the
//! app sends a message to that host's daemon while the session's reader is blocked.
//!
//! A session registers its writer's channel and gets a [`Registration`]. Dropping it removes
//! the slot, but only when no newer session has replaced it.
//!
//! An image paste's frames go on the queue as one [`Batch`], so the writer writes them back to
//! back whatever else is sending, and each host's queue holds at most one image at a time.
//!
//! Request IDs count up per host across its sessions and are never reused while the app runs, so
//! a reply from one session, or a webview that learns an ID late, can't be taken for a request of
//! the next.

use std::collections::BTreeMap;
use std::fmt;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, EmitEvent, HostId, RequestId, RequestPanelRefresh, SetSelection, WireMessage,
};

/// How many request kinds a slot remembers. The oldest is evicted first.
const MAX_KINDS: usize = 1024;
const MAX_SELECTIONS: usize = 16;
const SELECTION_DEADLINE: Duration = Duration::from_secs(15);
const MAX_DRAW_REQUESTS: usize = 4;
const DRAW_DEADLINE: Duration = Duration::from_secs(5);

/// What a request was for, so its reply can be routed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RequestKind {
    Terminals,
    Layout,
    Spawn,
    Attach,
    Resume,
    Panel,
    Selection,
    /// `end_terminal`, `remove_terminal`, `send_prompt`, `end_subscription` and `paste_image`.
    TerminalAction,
}

/// What the writer thread receives.
#[derive(Debug, PartialEq, Eq)]
pub enum Outgoing {
    Message(ClientMessage),
    /// Messages written back to back: no other sender's message can come between them.
    Batch(Batch),
    Stop,
}

/// Messages the writer writes back to back, as one item on the queue. An image paste's batch
/// holds its host's image budget, which comes back when the batch is dropped: once the writer
/// has written it, when a failed write stops the writer, or with the queue when the session ends.
#[derive(Debug)]
pub struct Batch {
    messages: Vec<ClientMessage>,
    _image: Option<ImageLease>,
}

impl Batch {
    pub fn messages(&self) -> &[ClientMessage] {
        &self.messages
    }

    /// The messages, releasing any image budget.
    pub fn into_messages(self) -> Vec<ClientMessage> {
        self.messages
    }
}

impl PartialEq for Batch {
    fn eq(&self, other: &Self) -> bool {
        self.messages == other.messages
    }
}

impl Eq for Batch {}

/// A host's image budget, taken: one image's data may wait on that host's queue.
#[derive(Debug)]
struct ImageLease(Arc<AtomicBool>);

impl Drop for ImageLease {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

/// Why a message wasn't queued.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendError {
    NotConnected,
    /// It can't be encoded as one frame. It is refused here, where its sender hears of it,
    /// rather than stopping the writer with its request unanswered.
    Unencodable(String),
    /// Another image's data is still waiting on the host's queue.
    ImageBusy,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            SendError::NotConnected => f.write_str("not connected"),
            SendError::Unencodable(reason) => write!(f, "cannot send the message: {reason}"),
            SendError::ImageBusy => f.write_str(IMAGE_BUSY),
        }
    }
}

impl std::error::Error for SendError {}

/// A selection's transport failure or exhausted per-registration correlation budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SelectionSendError {
    Transport(SendError),
    Busy,
}

impl From<SendError> for SelectionSendError {
    fn from(error: SendError) -> Self {
        Self::Transport(error)
    }
}

impl fmt::Display for SelectionSendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Transport(error) => error.fmt(f),
            Self::Busy => f.write_str("too many pending selection requests"),
        }
    }
}

impl std::error::Error for SelectionSendError {}

/// Why a second image paste to a host is refused while the first is still queued.
pub const IMAGE_BUSY: &str = "an image is still being sent to this host; try again shortly";

/// Refuses a message the writer couldn't encode.
fn encodable(message: &ClientMessage) -> Result<(), SendError> {
    message
        .encode()
        .map(drop)
        .map_err(|error| SendError::Unencodable(error.to_string()))
}

struct SessionSlot {
    generation: u64,
    tx: Sender<Outgoing>,
    kinds: BTreeMap<u64, RequestKind>,
    selections: BTreeMap<u64, PendingSelection>,
    refreshes: BTreeMap<u64, DrawOwner>,
    emits: BTreeMap<u64, DrawOwner>,
}

#[derive(Debug, Clone)]
pub struct PendingSelection {
    pub mutation: String,
    pub space: String,
    pub key: String,
    expires: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingDraw {
    pub request: RequestId,
    pub native_session: u64,
    pub space: String,
    pub panel: String,
    pub token: String,
}

struct DrawOwner {
    pending: PendingDraw,
    expires: Instant,
}

enum DrawOperation {
    Refresh,
    Emit,
}

enum DrawRequest {
    Refresh(RequestPanelRefresh),
    Emit(EmitEvent),
}

fn valid_draw_token(token: &str) -> bool {
    token.len() == 32
        && token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

impl SessionSlot {
    fn expire_selections(&mut self, now: Instant) {
        self.selections.retain(|_, pending| pending.expires > now);
    }

    fn draw_owners(&mut self, operation: DrawOperation) -> &mut BTreeMap<u64, DrawOwner> {
        match operation {
            DrawOperation::Refresh => &mut self.refreshes,
            DrawOperation::Emit => &mut self.emits,
        }
    }
}

#[derive(Default)]
struct State {
    next_generation: u64,
    slots: BTreeMap<String, SessionSlot>,
    /// Each host's next request ID. It outlives the host's sessions.
    next_requests: BTreeMap<String, u64>,
    /// Each host's image budget: true while an image's data waits on its queue. It outlives
    /// the host's sessions, so an old session's batch still holds it until that batch is dropped.
    image_budgets: BTreeMap<String, Arc<AtomicBool>>,
}

#[derive(Default)]
pub struct Outbound {
    state: Mutex<State>,
}

impl Outbound {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Makes `tx` the host's channel, replacing any older session's.
    pub fn register(self: &Arc<Self>, host_id: &HostId, tx: Sender<Outgoing>) -> Registration {
        let mut state = self.state();
        state.next_generation += 1;
        let generation = state.next_generation;
        state.slots.insert(
            host_id.0.clone(),
            SessionSlot {
                generation,
                tx,
                kinds: BTreeMap::new(),
                selections: BTreeMap::new(),
                refreshes: BTreeMap::new(),
                emits: BTreeMap::new(),
            },
        );
        Registration {
            outbound: Arc::clone(self),
            host_id: host_id.clone(),
            generation,
        }
    }

    /// Checks registration and installs correlation before the writer can expose the request.
    /// A queued request is not an acknowledgement from the daemon.
    pub fn send_selection(
        &self,
        host_id: &HostId,
        native_session: u64,
        mutation: String,
        build: impl FnOnce(RequestId) -> SetSelection,
    ) -> Result<RequestId, SelectionSendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host_id.0)
            .filter(|slot| slot.generation == native_session)
            .ok_or(SendError::NotConnected)?;
        let now = Instant::now();
        slot.expire_selections(now);
        if slot.selections.len() >= MAX_SELECTIONS {
            return Err(SelectionSendError::Busy);
        }
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = RequestId(*next);
        let selection = build(request);
        let pending = PendingSelection {
            mutation,
            space: selection.space.clone(),
            key: selection.key.clone(),
            expires: now + SELECTION_DEADLINE,
        };
        let message = ClientMessage::SetSelection(selection);
        encodable(&message)?;
        slot.selections.insert(request.0, pending);
        if slot.tx.send(Outgoing::Message(message)).is_err() {
            slot.selections.remove(&request.0);
            return Err(SendError::NotConnected.into());
        }
        *next += 1;
        slot.kinds.insert(request.0, RequestKind::Selection);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    pub fn send_refresh(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> RequestPanelRefresh,
    ) -> Result<(), String> {
        if !valid_draw_token(&token) {
            return Err("the refresh token must be 32 lowercase hex digits".to_owned());
        }
        self.send_draw(host_id, native_session, token, |request| {
            DrawRequest::Refresh(build(request))
        })
    }

    pub fn send_emit(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> EmitEvent,
    ) -> Result<(), String> {
        if !valid_draw_token(&token) {
            return Err("the emit token must be 32 lowercase hex digits".to_owned());
        }
        self.send_draw(host_id, native_session, token, |request| {
            DrawRequest::Emit(build(request))
        })
    }

    /// Installs an operation-specific owner and enqueues under the same registration lock.
    /// Neither kind-table eviction nor another draw operation owns these requests.
    fn send_draw(
        &self,
        host_id: &HostId,
        native_session: u64,
        token: String,
        build: impl FnOnce(RequestId) -> DrawRequest,
    ) -> Result<(), String> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots
            .get_mut(&host_id.0)
            .filter(|slot| slot.generation == native_session)
            .ok_or_else(|| SendError::NotConnected.to_string())?;
        let request = RequestId(next_requests.get(&host_id.0).copied().unwrap_or(1));
        let next = request
            .0
            .checked_add(1)
            .ok_or_else(|| "the host has run out of request IDs".to_owned())?;
        let (operation, kind, space, panel, message) = match build(request) {
            DrawRequest::Refresh(refresh) => (
                DrawOperation::Refresh,
                "refresh",
                refresh.space.clone(),
                refresh.panel.clone(),
                ClientMessage::RequestPanelRefresh(refresh),
            ),
            DrawRequest::Emit(emit) => (
                DrawOperation::Emit,
                "emit",
                emit.space.clone(),
                emit.panel.clone(),
                ClientMessage::EmitEvent(emit),
            ),
        };
        let tx = &slot.tx;
        let owners = match operation {
            DrawOperation::Refresh => &mut slot.refreshes,
            DrawOperation::Emit => &mut slot.emits,
        };
        let now = Instant::now();
        owners.retain(|_, owner| owner.expires > now);
        if owners.values().any(|owner| owner.pending.token == token) {
            return Err(format!("that {kind} token is already in use"));
        }
        if owners.len() >= MAX_DRAW_REQUESTS {
            return Err(format!("too many pending panel {kind} requests"));
        }
        let pending = PendingDraw {
            request,
            native_session,
            space,
            panel,
            token,
        };
        encodable(&message).map_err(|error| error.to_string())?;
        owners.insert(
            request.0,
            DrawOwner {
                pending,
                expires: now + DRAW_DEADLINE,
            },
        );
        if tx.send(Outgoing::Message(message)).is_err() {
            owners.remove(&request.0);
            return Err(SendError::NotConnected.to_string());
        }
        next_requests.insert(host_id.0.clone(), next);
        Ok(())
    }

    /// Sends the message `build` makes for a fresh request ID, and remembers its `kind`.
    pub fn send(
        &self,
        host_id: &HostId,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> ClientMessage,
    ) -> Result<RequestId, SendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            ..
        } = &mut *state;
        let slot = slots.get_mut(&host_id.0).ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = RequestId(*next);
        let message = build(request);
        encodable(&message)?;
        slot.tx
            .send(Outgoing::Message(message))
            .map_err(|_| SendError::NotConnected)?;
        *next += 1;
        slot.kinds.insert(request.0, kind);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    /// Queues the messages `build` makes for a fresh request ID as one [`Batch`], holding the
    /// host's image budget until the batch is dropped, and remembers the request's `kind`. A host
    /// whose budget is taken refuses with [`SendError::ImageBusy`] before `build` runs.
    pub fn send_image(
        &self,
        host_id: &HostId,
        kind: RequestKind,
        build: impl FnOnce(RequestId) -> Vec<ClientMessage>,
    ) -> Result<RequestId, SendError> {
        let mut state = self.state();
        let State {
            slots,
            next_requests,
            image_budgets,
            ..
        } = &mut *state;
        let slot = slots.get_mut(&host_id.0).ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        let budget = Arc::clone(image_budgets.entry(host_id.0.clone()).or_default());
        if budget
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Err(SendError::ImageBusy);
        }
        // From here, any early return drops the lease and so releases the budget.
        let lease = ImageLease(budget);
        let next = next_requests.entry(host_id.0.clone()).or_insert(1);
        let request = RequestId(*next);
        let messages = build(request);
        for message in &messages {
            encodable(message)?;
        }
        let batch = Batch {
            messages,
            _image: Some(lease),
        };
        slot.tx
            .send(Outgoing::Batch(batch))
            .map_err(|_| SendError::NotConnected)?;
        *next += 1;
        slot.kinds.insert(request.0, kind);
        while slot.kinds.len() > MAX_KINDS {
            slot.kinds.pop_first();
        }
        Ok(request)
    }

    /// Sends a message whose reply nobody routes.
    pub fn send_untracked(
        &self,
        host_id: &HostId,
        message: ClientMessage,
    ) -> Result<(), SendError> {
        encodable(&message)?;
        let mut state = self.state();
        let slot = state
            .slots
            .get_mut(&host_id.0)
            .ok_or(SendError::NotConnected)?;
        slot.expire_selections(Instant::now());
        slot.tx
            .send(Outgoing::Message(message))
            .map_err(|_| SendError::NotConnected)
    }

    pub fn kind_of(&self, host_id: &HostId, request: RequestId) -> Option<RequestKind> {
        self.state()
            .slots
            .get(&host_id.0)
            .and_then(|slot| slot.kinds.get(&request.0).copied())
    }

    #[cfg(test)]
    pub(super) fn set_next_request(&self, host_id: &HostId, request: RequestId) {
        self.state()
            .next_requests
            .insert(host_id.0.clone(), request.0);
    }
}

/// Proof that a session is registered. Dropping it unregisters the session, unless a newer one
/// has taken the host's slot.
pub struct Registration {
    outbound: Arc<Outbound>,
    host_id: HostId,
    generation: u64,
}

impl Registration {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    /// Consumes an answer once, on its producing registration, before emitting under the same
    /// lock. Errors have no space/key; semantic answers must match both.
    pub(super) fn selection_reply(
        &self,
        request: RequestId,
        identity: Option<(&str, &str)>,
        emit: impl FnOnce(PendingSelection),
    ) {
        let mut state = self.outbound.state();
        if !self.is_current(&state) {
            return;
        }
        let slot = state.slots.get_mut(&self.host_id.0).expect("current slot");
        slot.expire_selections(Instant::now());
        let Some(pending) = slot.selections.remove(&request.0) else {
            return;
        };
        if identity.is_none_or(|(space, key)| pending.space == space && pending.key == key) {
            emit(pending);
        }
    }

    /// A wrong semantic tuple must not consume the live owner. An operational error only
    /// carries a request ID, so its space and panel come from that owner.
    pub(super) fn refresh_reply(
        &self,
        request: RequestId,
        identity: Option<(&str, &str)>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        self.draw_reply(
            DrawOperation::Refresh,
            request,
            identity.map(|(space, panel)| (space, Some(panel))),
            emit,
        )
    }

    pub(super) fn emit_reply(
        &self,
        request: RequestId,
        space: Option<&str>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        self.draw_reply(
            DrawOperation::Emit,
            request,
            space.map(|space| (space, None)),
            emit,
        )
    }

    fn draw_reply(
        &self,
        operation: DrawOperation,
        request: RequestId,
        identity: Option<(&str, Option<&str>)>,
        emit: impl FnOnce(PendingDraw),
    ) -> bool {
        let mut state = self.outbound.state();
        let Some(slot) = state
            .slots
            .get_mut(&self.host_id.0)
            .filter(|slot| slot.generation == self.generation)
        else {
            return false;
        };
        let owners = slot.draw_owners(operation);
        let now = Instant::now();
        owners.retain(|_, owner| owner.expires > now);
        let std::collections::btree_map::Entry::Occupied(owner) = owners.entry(request.0) else {
            return false;
        };
        let pending = &owner.get().pending;
        if identity.is_some_and(|(space, panel)| {
            pending.space != space || panel.is_some_and(|panel| pending.panel != panel)
        }) {
            return false;
        }
        emit(owner.remove().pending);
        true
    }

    /// Discards the failed item and everything behind it. Close the queue under the enqueue
    /// lock: a draw request sent during the failed write is either in this drain or refused.
    /// A reply for an earlier, successfully written request can still arrive.
    pub(super) fn discard_failed_writes(&self, failed: Outgoing, queue: Receiver<Outgoing>) {
        let mut state = self.outbound.state();
        let Some(slot) = state
            .slots
            .get_mut(&self.host_id.0)
            .filter(|slot| slot.generation == self.generation)
        else {
            return;
        };
        for item in std::iter::once(failed).chain(queue.try_iter()) {
            match item {
                Outgoing::Message(ClientMessage::RequestPanelRefresh(refresh)) => {
                    slot.refreshes.remove(&refresh.request.0);
                }
                Outgoing::Message(ClientMessage::EmitEvent(emit)) => {
                    slot.emits.remove(&emit.request.0);
                }
                _ => {}
            }
        }
        drop(queue);
    }

    fn is_current(&self, state: &State) -> bool {
        state
            .slots
            .get(&self.host_id.0)
            .is_some_and(|slot| slot.generation == self.generation)
    }

    /// Enqueues a notification only while this session still owns the host slot. Keep the lock
    /// through notification so a replacement cannot register and start replying first.
    pub(super) fn notify(&self, emit: impl FnOnce()) {
        let state = self.outbound.state();
        if self.is_current(&state) {
            emit();
        }
    }

    /// Removes the slot and announces its end before another session can register.
    pub(super) fn retire(&self, disconnected: impl FnOnce()) {
        let mut state = self.outbound.state();
        if self.is_current(&state) {
            state.slots.remove(&self.host_id.0);
            disconnected();
        }
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        self.retire(|| {});
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use combine_protocol::{ImageData, WatchLayout, WatchTerminals, MAX_FRAME_LEN};

    use super::super::testing::{host_id, HOST_A};
    use super::*;

    fn watch(request: RequestId) -> ClientMessage {
        ClientMessage::WatchTerminals(WatchTerminals { request })
    }

    fn selection(request: RequestId) -> SetSelection {
        SetSelection {
            request,
            space: "/work".to_string(),
            key: "selected_issue".to_string(),
            value: combine_protocol::SelectionJson::new(
                r#"{"id":18446744073709551615}"#.to_string(),
            )
            .unwrap(),
            reason: combine_protocol::SelectionReason::Gesture,
            expected: None,
        }
    }

    #[test]
    fn selection_send_is_registration_fenced_and_registered_before_an_early_reply() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let old = outbound.register(&host, tx);
        let (tx, current_rx) = mpsc::channel();
        let current = outbound.register(&host, tx);
        assert_eq!(
            outbound.send_selection(&host, old.generation(), "old".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
        assert!(rx.try_recv().is_err());
        let request = outbound
            .send_selection(&host, current.generation(), "live".into(), selection)
            .unwrap();
        assert_eq!(
            current_rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::SetSelection(selection(request)))
        );
        let mut mutations = Vec::new();
        old.selection_reply(request, None, |pending| mutations.push(pending.mutation));
        current.selection_reply(request, Some(("/work", "selected_issue")), |pending| {
            mutations.push(pending.mutation)
        });
        current.selection_reply(request, None, |pending| mutations.push(pending.mutation));
        assert_eq!(mutations, ["live"]);
        let request = outbound
            .send_selection(&host, current.generation(), "retire".into(), selection)
            .unwrap();
        current.retire(|| {});
        current.selection_reply(request, None, |_| panic!("retired correlation"));
        assert_eq!(
            outbound.send_selection(&host, current.generation(), "late".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
    }

    #[test]
    fn selection_correlation_is_capped_expires_on_send_and_demux_and_checks_identity() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        for n in 0..MAX_SELECTIONS {
            outbound
                .send_selection(&host, registration.generation(), n.to_string(), selection)
                .unwrap();
        }
        assert_eq!(
            outbound.send_selection(&host, registration.generation(), "over".into(), selection),
            Err(SelectionSendError::Busy)
        );
        let expire = || {
            let mut state = outbound.state();
            for pending in state
                .slots
                .get_mut(&host.0)
                .unwrap()
                .selections
                .values_mut()
            {
                pending.expires = Instant::now() - Duration::from_secs(1);
            }
        };
        expire();
        registration.selection_reply(RequestId(1), None, |_| panic!("expired reply"));
        assert!(outbound.state().slots[&host.0].selections.is_empty());
        let first = outbound
            .send_selection(
                &host,
                registration.generation(),
                "expired".into(),
                selection,
            )
            .unwrap();
        expire();
        let second = outbound
            .send_selection(&host, registration.generation(), "new".into(), selection)
            .unwrap();
        assert_eq!(outbound.state().slots[&host.0].selections.len(), 1);
        registration.selection_reply(first, None, |_| panic!("expired reply"));
        registration.selection_reply(second, Some(("/other", "selected_issue")), |_| {
            panic!("wrong space")
        });
        registration.selection_reply(second, None, |_| panic!("already consumed"));
        let third = outbound
            .send_selection(
                &host,
                registration.generation(),
                "wrong-key".into(),
                selection,
            )
            .unwrap();
        registration.selection_reply(third, Some(("/work", "selected_pr")), |_| {
            panic!("wrong key")
        });
        assert!(outbound.state().slots[&host.0].selections.is_empty());
    }

    #[test]
    fn a_failed_selection_encode_or_enqueue_leaves_no_correlation() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let too_big =
            outbound.send_selection(&host, registration.generation(), "big".into(), |request| {
                SetSelection {
                    space: "x".repeat(MAX_FRAME_LEN as usize + 1),
                    ..selection(request)
                }
            });
        assert!(matches!(
            too_big,
            Err(SelectionSendError::Transport(SendError::Unencodable(_)))
        ));
        assert!(rx.try_recv().is_err());
        assert!(outbound.state().slots[&host.0].selections.is_empty());
        drop(rx);
        assert_eq!(
            outbound.send_selection(&host, registration.generation(), "closed".into(), selection),
            Err(SelectionSendError::Transport(SendError::NotConnected))
        );
        let state = outbound.state();
        assert!(state.slots[&host.0].selections.is_empty());
        assert!(!state.slots[&host.0]
            .kinds
            .values()
            .any(|kind| *kind == RequestKind::Selection));
    }

    #[test]
    fn kinds_are_capped_and_the_oldest_is_evicted() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let mut first = None;
        let mut last = None;
        for _ in 0..=MAX_KINDS {
            let request = outbound
                .send(&host, RequestKind::Terminals, watch)
                .expect("registered");
            first.get_or_insert(request);
            last = Some(request);
        }
        assert_eq!(outbound.kind_of(&host, first.expect("sent")), None);
        assert_eq!(
            outbound.kind_of(&host, last.expect("sent")),
            Some(RequestKind::Terminals)
        );
    }

    #[test]
    fn request_ids_are_not_reused_by_the_next_session() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, _rx) = mpsc::channel();
        let first = outbound.register(&host, tx);
        let one = outbound
            .send(&host, RequestKind::TerminalAction, watch)
            .expect("registered");
        drop(first);
        let (tx, _rx) = mpsc::channel();
        let _second = outbound.register(&host, tx);
        let two = outbound
            .send(&host, RequestKind::TerminalAction, watch)
            .expect("registered");
        assert_eq!((one, two), (RequestId(1), RequestId(2)));
        assert_eq!(
            outbound.kind_of(&host, one),
            None,
            "the old session's kinds went with it"
        );
        // Another host counts on its own.
        let other = host_id(super::super::testing::HOST_B);
        let (tx, _rx) = mpsc::channel();
        let _other = outbound.register(&other, tx);
        assert_eq!(
            outbound.send(&other, RequestKind::Terminals, watch),
            Ok(RequestId(1))
        );
    }

    fn image(request: RequestId) -> Vec<ClientMessage> {
        vec![
            watch(request),
            ClientMessage::ImageData(ImageData {
                request,
                bytes: vec![1, 2, 3],
            }),
        ]
    }

    #[test]
    fn an_image_is_one_batch_and_holds_the_budget_until_it_is_dropped() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let first = outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("queued");
        assert_eq!(
            outbound.kind_of(&host, first),
            Some(RequestKind::TerminalAction)
        );
        let mut built = false;
        assert_eq!(
            outbound.send_image(&host, RequestKind::TerminalAction, |request| {
                built = true;
                image(request)
            }),
            Err(SendError::ImageBusy)
        );
        assert!(!built, "a refused image isn't built");
        // Other traffic still goes, after the batch.
        let other = outbound
            .send(&host, RequestKind::Terminals, watch)
            .expect("sent");
        let batch = match rx.try_recv() {
            Ok(Outgoing::Batch(batch)) => batch,
            other => panic!("expected a batch, got {other:?}"),
        };
        assert_eq!(batch.messages(), image(first).as_slice());
        assert_eq!(rx.try_recv(), Ok(Outgoing::Message(watch(other))));
        assert_eq!(
            outbound.send_image(&host, RequestKind::TerminalAction, image),
            Err(SendError::ImageBusy),
            "taken off the queue but not yet written"
        );
        drop(batch);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the written batch released the budget");
    }

    #[test]
    fn a_dropped_queue_releases_the_image_budget() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("queued");
        // The session ends: its slot goes, and its writer drops the queue unwritten.
        drop(registration);
        drop(rx);
        let (tx, _rx) = mpsc::channel();
        let _next = outbound.register(&host, tx);
        outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the dropped queue released the budget");
    }

    #[test]
    fn a_refused_image_releases_the_budget_and_another_host_has_its_own() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let space = "x".repeat(MAX_FRAME_LEN as usize);
        let refused = outbound.send_image(&host, RequestKind::TerminalAction, |request| {
            vec![ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })]
        });
        assert!(matches!(refused, Err(SendError::Unencodable(_))));
        assert!(rx.try_recv().is_err(), "nothing reached the writer");
        let _held = outbound
            .send_image(&host, RequestKind::TerminalAction, image)
            .expect("the refusal released the budget");
        let other = host_id(super::super::testing::HOST_B);
        let (tx, _rx_b) = mpsc::channel();
        let _other = outbound.register(&other, tx);
        outbound
            .send_image(&other, RequestKind::TerminalAction, image)
            .expect("host B's budget is its own");
        assert_eq!(
            outbound.send_image(&host_id("unregistered"), RequestKind::TerminalAction, image),
            Err(SendError::NotConnected)
        );
    }

    #[test]
    fn an_unencodable_message_is_refused_and_the_slot_keeps_working() {
        let outbound = Arc::new(Outbound::default());
        let host = host_id(HOST_A);
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let space = "x".repeat(MAX_FRAME_LEN as usize);
        let refused = outbound.send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })
        });
        assert!(
            matches!(refused, Err(SendError::Unencodable(_))),
            "{refused:?}"
        );
        let untracked = outbound.send_untracked(
            &host,
            ClientMessage::WatchLayout(WatchLayout {
                request: RequestId(9),
                space,
            }),
        );
        assert!(matches!(untracked, Err(SendError::Unencodable(_))));
        assert!(rx.try_recv().is_err(), "nothing reached the writer");
        let sent = outbound
            .send(&host, RequestKind::Terminals, watch)
            .expect("the slot still works");
        assert_eq!(sent, RequestId(1));
        assert_eq!(rx.try_recv(), Ok(Outgoing::Message(watch(sent))));
    }
}
#[test]
fn v5_refresh_budget_expiry_and_failed_send_do_not_displace_paging() {
    use combine_protocol::{PanelRefreshProvenance, RequestPage};

    let outbound = Arc::new(Outbound::default());
    let host = HostId("host".to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    let registration = outbound.register(&host, tx);
    let page = |request| {
        ClientMessage::RequestPage(RequestPage {
            request,
            space: "/work".to_owned(),
            panel: "issues".to_owned(),
            cursor: "c2".to_owned(),
        })
    };
    let paging = outbound.send(&host, RequestKind::Panel, page).unwrap();
    assert_eq!(rx.try_recv().unwrap(), Outgoing::Message(page(paging)));

    let build = |request| RequestPanelRefresh {
        request,
        space: "/work".to_owned(),
        panel: "issues".to_owned(),
        result_id: 9,
        target_generation: None,
        provenance: PanelRefreshProvenance::Gesture,
    };
    let send = |n: u64| {
        outbound.send_refresh(&host, registration.generation(), format!("{n:032x}"), build)
    };
    for n in 2..=5 {
        send(n).unwrap();
        assert_eq!(
            rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RequestPanelRefresh(build(RequestId(n))))
        );
    }
    assert!(send(6).is_err());
    assert!(rx.try_recv().is_err());
    assert_eq!(outbound.kind_of(&host, paging), Some(RequestKind::Panel));
    outbound
        .state()
        .slots
        .get_mut(&host.0)
        .unwrap()
        .refreshes
        .get_mut(&2)
        .unwrap()
        .expires = Instant::now();
    assert!(!registration.refresh_reply(RequestId(2), None, |_| panic!("expired owner")));

    send(2).expect("the expired token and slot can be reused");
    assert_eq!(
        rx.try_recv().unwrap(),
        Outgoing::Message(ClientMessage::RequestPanelRefresh(build(RequestId(6))))
    );
    assert!(registration.refresh_reply(RequestId(3), Some(("/work", "issues")), |_| {}));
    drop(rx);
    assert!(send(7).is_err(), "writer dropped before enqueue");
    assert!(!registration.refresh_reply(RequestId(7), None, |_| panic!("send failed")));
    assert_eq!(outbound.kind_of(&host, paging), Some(RequestKind::Panel));
    assert_eq!(outbound.state().slots[&host.0].refreshes.len(), 3);
}

#[test]
fn e4_emit_owners_expire_and_release_failed_writes_without_displacing_other_operations() {
    use combine_protocol::{EventPayload, PanelRefreshProvenance, RequestPage};

    let outbound = Arc::new(Outbound::default());
    let host = HostId("host".to_owned());
    let (tx, rx) = std::sync::mpsc::channel();
    let registration = outbound.register(&host, tx);
    let send = |token: u64| {
        outbound.send_emit(
            &host,
            registration.generation(),
            format!("{token:032x}"),
            |request| EmitEvent {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: 17,
                target_generation: None,
                topic: "plugin/cards/chosen".to_owned(),
                payload: EventPayload::new("{}").unwrap(),
            },
        )
    };
    let page = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::RequestPage(RequestPage {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                cursor: "c2".to_owned(),
            })
        })
        .unwrap();
    outbound
        .send_refresh(
            &host,
            registration.generation(),
            format!("{:032x}", 1),
            |request| RequestPanelRefresh {
                request,
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: 17,
                target_generation: None,
                provenance: PanelRefreshProvenance::Gesture,
            },
        )
        .unwrap();
    for token in 1..=4 {
        send(token).unwrap();
    }
    assert!(send(5).unwrap_err().contains("too many pending"));
    assert_eq!(outbound.kind_of(&host, page), Some(RequestKind::Panel));
    assert!(!registration.emit_reply(page, None, |_| panic!("paging owner")));
    assert!(!registration.emit_reply(RequestId(2), None, |_| panic!("refresh owner")));
    assert!(!registration.refresh_reply(RequestId(3), None, |_| panic!("emit owner")));
    outbound
        .state()
        .slots
        .get_mut(&host.0)
        .unwrap()
        .emits
        .get_mut(&3)
        .unwrap()
        .expires = Instant::now();
    assert!(!registration.emit_reply(RequestId(3), None, |_| panic!("expired owner")));
    send(5).unwrap();

    for _ in 0..4 {
        rx.try_recv().unwrap();
    }
    let failed = rx.try_recv().unwrap();
    assert!(
        matches!(&failed, Outgoing::Message(ClientMessage::EmitEvent(emit)) if emit.request == RequestId(5))
    );
    registration.discard_failed_writes(failed, rx);
    assert!(
        registration.emit_reply(RequestId(4), Some("/work"), |_| {}),
        "a written request still owns its reply"
    );
    for request in 5..=7 {
        assert!(!registration.emit_reply(RequestId(request), None, |_| panic!("discarded owner")));
    }
    assert!(send(6).is_err(), "failed writer no longer accepts requests");
    assert!(outbound.state().slots[&host.0].emits.is_empty());
    assert!(registration.refresh_reply(RequestId(2), Some(("/work", "issues")), |_| {}));
}

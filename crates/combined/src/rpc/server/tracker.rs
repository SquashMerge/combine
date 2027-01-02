//! The Tracker on the server: what agents and the user do to its items, whether their owners are
//! there, and the list every client is sent. What may happen to an item is `core::tracker`; a Start
//! and the user's answer are request threads (`threads`).

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{
    self as wire, ActOnItem, DaemonMessage, ErrorCode, ErrorMessage, ItemAction, ItemSeen, ItemSet,
    SentPress, TermId, ThreadDelivery, WireMessage as _,
};

use super::threads::Refusal;
use super::{ConnState, ConnectionId, Server};
use crate::core::{
    cut_text, oldest_queued, other_program, AgentItem, IdSource, ItemCall, ItemThread,
    PanelApiError, TerminalList, Tracker, TrackerCall, TrackerRefusal, ANSWER_CUTS,
};
use crate::model::{
    DoneBy, ItemLink, ItemStatus, SpaceId, TermState, Thread, ThreadAgent, TrackerItem,
};
use crate::ports::{NoTrackerStore, TrackerStore};

/// The most bytes of a client's own name of a press.
const PRESS_NAME_MAX: usize = 64;

/// Whether the owner of an item can be told something. Computed, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Presence {
    Here,
    Moved,
    OtherProgram,
    Gone,
}

pub(super) struct KeptTracker {
    store: Arc<dyn TrackerStore>,
    tracker: Tracker,
    /// Of each item with an owner, as the last pass found it.
    presence: BTreeMap<u64, Presence>,
}

impl KeptTracker {
    pub(super) fn load(
        store: Arc<dyn TrackerStore>,
        now_ms: u64,
        ids: &mut dyn IdSource,
    ) -> KeptTracker {
        let mut tracker = Tracker::new(store.load(), now_ms);
        let before = tracker.items().to_vec();
        // A file of protocol 28 has no `wait`.
        tracker.name_waits(ids);
        if tracker.items() != before {
            store.put(tracker.items());
        }
        KeptTracker {
            tracker,
            store,
            presence: BTreeMap::new(),
        }
    }

    /// Whether the connection is owed the list.
    pub(super) fn owed(&self, state: &ConnState) -> bool {
        state.watching && state.tracker_sent != self.tracker.revision()
    }

    pub(super) fn revision(&self) -> u64 {
        self.tracker.revision()
    }

    /// Something a client sees of an item changed that isn't kept with it.
    pub(super) fn raise(&mut self) {
        self.tracker.raise();
    }

    /// Whether the item still has a place for its Start or answer, whose agent is its owner.
    pub(super) fn awaits(&self, space: &SpaceId, what: ItemThread, thread: &Thread) -> bool {
        self.item(what.item()).is_some_and(|item| {
            item.space == *space
                && what.stands(item, thread)
                // A postponed item keeps only one that has nothing left to type.
                && (oldest_queued(thread).is_none() || item.postponed_until_ms.is_none())
                && item.owner.is_some()
                && item.owner == thread.agent
        })
    }

    pub(super) fn item(&self, id: u64) -> Option<&TrackerItem> {
        self.tracker.items().iter().find(|item| item.id == id)
    }

    pub(super) fn answered(&mut self, id: u64, wait: u64, now_ms: u64) {
        self.change(|tracker| tracker.answered(id, wait, now_ms));
    }

    /// Lets the store go, which waits for its last write.
    pub(super) fn close(&mut self) {
        self.store = Arc::new(NoTrackerStore);
    }

    /// Runs a call, and stores the items when it changed any.
    fn change<T>(&mut self, call: impl FnOnce(&mut Tracker) -> T) -> T {
        let before = self.tracker.revision();
        let answer = call(&mut self.tracker);
        if self.tracker.revision() != before {
            self.store.put(self.tracker.items());
        }
        answer
    }
}

impl Server {
    /// Works out anew where the owners are, once in each settle pass.
    pub(super) fn pump_tracker(&mut self) {
        if self.tracker.tracker.items().is_empty() && self.tracker.presence.is_empty() {
            return;
        }
        let instance = self.backend_instance();
        let now = self
            .tracker
            .tracker
            .items()
            .iter()
            .filter_map(|item| {
                let owner = item.owner.as_ref()?;
                let presence = presence(&self.terminals, &instance, &item.space, owner);
                Some((item.id, presence))
            })
            .collect();
        if self.tracker.presence != now {
            self.tracker.presence = now;
            self.tracker.raise();
        }
    }

    /// The list as every client is sent it.
    pub(super) fn tracker_message(&self) -> DaemonMessage {
        let kept = &self.tracker;
        let view = self.delivery.view();
        let instance = self.backend_instance();
        let items = kept.tracker.items().iter().map(|item| {
            let told = |what| self.item_message(what, &item.space, &view, &instance);
            let press = |what| Some(self.threads.sent_press(item, what)?.press);
            wire::TrackerItem {
                start: told(ItemThread::Start(item.id)),
                answer: told(ItemThread::Answer(item.id)),
                answer_to: self.threads.answer_to(item),
                start_press: press(ItemThread::Start(item.id)),
                answer_press: press(ItemThread::Answer(item.id)),
                ..wire_item(item, kept.presence.get(&item.id).copied())
            }
        });
        fitted(items.collect())
    }

    /// An agent's call. `by` is its terminal, only when proven.
    pub(super) fn call_tracker(
        &mut self,
        space: &SpaceId,
        by: Option<TermId>,
        call: TrackerCall,
    ) -> Result<AgentItem, TrackerRefusal> {
        let done = self.with_items(space, by, |tracker, ids, item_call| {
            let item = match call {
                TrackerCall::Add { key, fields } => tracker.add(item_call, ids, key, fields),
                TrackerCall::Update { id, fields } => tracker.update(item_call, id, fields),
                TrackerCall::Remove { id } => tracker.remove(item_call, id),
            };
            item.map(|item| told(item, item_call.caller))
        });
        // At once: another call may come before the next pass.
        self.drop_withdrawn_items();
        done
    }

    /// The items of a space, for an agent there.
    pub(super) fn list_items(&mut self, space: &SpaceId, by: Option<TermId>) -> Vec<AgentItem> {
        self.with_items(space, by, |tracker, _, item_call| {
            let items = tracker.list(item_call).into_iter();
            items.map(|item| told(item, item_call.caller)).collect()
        })
    }

    fn with_items<T>(
        &mut self,
        space: &SpaceId,
        by: Option<TermId>,
        run: impl FnOnce(&mut Tracker, &mut dyn IdSource, ItemCall<'_>) -> T,
    ) -> T {
        let instance = self.backend_instance();
        let caller = by.and_then(|terminal| {
            let app = self.terminals.terminal_agent(&terminal)?.app.clone()?;
            Some(ThreadAgent {
                instance: instance.clone(),
                terminal,
                app,
            })
        });
        let now_ms = self.wall.now_unix_ms();
        let Server {
            tracker,
            terminals,
            driver,
            panels,
            threads,
            ..
        } = self;
        let item_call = ItemCall {
            space,
            caller: caller.as_ref(),
            owner_here: &|owner| presence(terminals, &instance, space, owner) == Presence::Here,
            heard: &|item| threads.heard(item),
            panel: &|id| match panels.get(space, id)? {
                (view, _) if view.state == wire::PanelState::Removed => {
                    Err(PanelApiError::Removed { id: view.id })
                }
                (view, _) => Ok(view.file.title),
            },
            now_ms,
        };
        tracker.change(|tracker| {
            let ids = driver.core_mut();
            let answer = run(tracker, ids, item_call);
            tracker.name_waits(ids);
            answer
        })
    }

    pub(super) fn act_on_item(&mut self, conn: ConnectionId, message: ActOnItem) {
        let (request, item) = (message.request, message.item);
        let done = self
            .check_watching(conn)
            .and_then(|()| self.take_act(message));
        let answer = match done {
            Ok(()) => DaemonMessage::ItemSet(ItemSet { request, item }),
            Err((code, message)) => DaemonMessage::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_terminal_out(conn, answer);
    }

    /// Looks whether all is as the user saw it, and does it at once: nothing comes in between.
    fn take_act(&mut self, message: ActOnItem) -> Result<(), Refusal> {
        let ActOnItem {
            item: id,
            seen,
            name,
            action,
            ..
        } = message;
        if name
            .as_ref()
            .is_some_and(|name| !(1..=PRESS_NAME_MAX).contains(&name.len()))
        {
            let why = format!("a press has a name of 1 to {PRESS_NAME_MAX} bytes");
            return Err((ErrorCode::InvalidRequest, why));
        }
        let what = match action {
            ItemAction::Start { .. } | ItemAction::StartAgain { .. } => Some(ItemThread::Start(id)),
            ItemAction::Answer { .. } | ItemAction::SendAnswerAgain { .. } => {
                Some(ItemThread::Answer(id))
            }
            _ => None,
        };
        let known = self.tracker.item(id);
        // That very press again, after a lost reply.
        if let (Some(known), Some(what), Some(name)) = (known, what, &name) {
            if self.threads.pressed_as(known, what, name) {
                return Ok(());
            }
        }
        if let Some(seen) = &seen {
            let known = known.ok_or_else(changed)?;
            if is_so(known, &action) {
                return Ok(());
            }
            if !is_as_seen(known, seen, &action) {
                return Err(changed());
            }
        }
        let now_ms = self.wall.now_unix_ms();
        match action {
            ItemAction::Done => self
                .tracker
                .change(|tracker| tracker.finish(id, now_ms))
                .map_err(refused)
                // At once: a Reopen may come before the next pass.
                .map(|known| self.drop_item_thread(ItemThread::Answer(id), &known.space)),
            ItemAction::Reopen => {
                let ids = self.driver.core_mut();
                let reopen = |tracker: &mut Tracker| {
                    let done = tracker.reopen(id, now_ms);
                    tracker.name_waits(ids);
                    done
                };
                self.tracker.change(reopen).map(drop).map_err(refused)
            }
            ItemAction::Start {
                terminal,
                app,
                postponed_until_ms,
            } => {
                // Another program may have taken the item over, in the same terminal.
                let other = |item: &TrackerItem| {
                    app.is_some() && app.as_ref() != item.owner.as_ref().map(|owner| &owner.app)
                };
                if known.is_some_and(other) {
                    return Err(changed());
                }
                self.start_item(id, terminal, None, postponed_until_ms, name)
            }
            ItemAction::StartAgain {
                terminal,
                sent,
                postponed_until_ms,
            } => self.start_item(id, terminal, Some(&sent), postponed_until_ms, name),
            ItemAction::DropStart { sent } => self.drop_sent(id, ItemThread::Start(id), &sent),
            ItemAction::Answer {
                terminal,
                wait,
                text,
                replaces,
                postponed_until_ms,
            } => {
                let item = self.listed(id)?;
                // A second press, or one made again after a lost reply, by a client that names none.
                if name.is_none() && self.threads.has_answer(&item, wait, &text) {
                    return Ok(());
                }
                let to = (terminal, postponed_until_ms);
                self.answer_item(&item, to, wait, &text, replaces.as_ref(), name)
            }
            ItemAction::SendAnswerAgain {
                terminal,
                sent,
                postponed_until_ms,
            } => self.send_answer_again(id, terminal, &sent, postponed_until_ms, name),
            ItemAction::DropAnswer { sent } => self.drop_sent(id, ItemThread::Answer(id), &sent),
            ItemAction::Postpone { until_ms } => self
                .tracker
                .change(|tracker| tracker.postpone(id, until_ms, now_ms))
                .map_err(refused)
                .map(|known| {
                    self.withdraw_item_thread(ItemThread::Start(id), &known.space);
                    self.withdraw_item_thread(ItemThread::Answer(id), &known.space);
                }),
            ItemAction::BringBack => self.bring_back(id, now_ms),
        }
    }

    /// Whether the item's Start or answer is the one the user saw, or there is none as they saw.
    fn check_sent(
        &self,
        item: &TrackerItem,
        what: ItemThread,
        seen: Option<&SentPress>,
    ) -> Result<(), Refusal> {
        match self.threads.sent_press(item, what).as_ref() == seen {
            true => Ok(()),
            false => Err(changed()),
        }
    }

    fn drop_sent(&mut self, id: u64, what: ItemThread, sent: &SentPress) -> Result<(), Refusal> {
        let item = self.listed(id)?;
        self.check_sent(&item, what, Some(sent))?;
        self.drop_item_thread(what, &item.space);
        Ok(())
    }

    fn bring_back(&mut self, id: u64, now_ms: u64) -> Result<(), Refusal> {
        self.tracker
            .change(|tracker| tracker.bring_back(id, now_ms))
            .map(drop)
            .map_err(refused)
    }

    fn listed(&self, id: u64) -> Result<TrackerItem, Refusal> {
        self.tracker
            .item(id)
            .cloned()
            .ok_or_else(|| refused(TrackerRefusal::UnknownItem(id)))
    }

    /// `again` is the Start the user saw, for one that is sent again.
    fn start_item(
        &mut self,
        id: u64,
        terminal: TermId,
        again: Option<&SentPress>,
        seen: Option<u64>,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let item = self.listed(id)?;
        if item.status != ItemStatus::Todo {
            let why = "The item isn't a to-do any more".to_owned();
            return Err((ErrorCode::InvalidRequest, why));
        }
        let what = ItemThread::Start(id);
        self.check_sent(&item, what, again)?;
        let owner = self.owner_to_tell(&item, terminal, seen)?;
        // One that is due can be started; the daemon doesn't know which are.
        self.bring_back(id, self.wall.now_unix_ms())?;
        match again {
            None => self.press_start(id, &item.space, owner, name),
            Some(_) => self.press_again(&item, what, owner, name),
        }
    }

    fn answer_item(
        &mut self,
        item: &TrackerItem,
        (terminal, seen): (TermId, Option<u64>),
        wait: u64,
        text: &str,
        replaces: Option<&SentPress>,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let refused = |why: &str| Err((ErrorCode::InvalidRequest, why.to_owned()));
        if item.status != ItemStatus::WaitingOnOperator {
            return refused("The item doesn't wait for you any more");
        }
        if item.wait != Some(wait) {
            return refused("The item asks something else now. Read it before you answer.");
        }
        self.check_sent(item, ItemThread::Answer(item.id), replaces)?;
        let owner = self.owner_to_tell(item, terminal, seen)?;
        self.press_answer(item, owner, text, name)?;
        self.bring_back(item.id, self.wall.now_unix_ms())
    }

    /// Whatever the agent has done with the item meanwhile, the answer stays the one to what it was
    /// written for.
    fn send_answer_again(
        &mut self,
        id: u64,
        terminal: TermId,
        sent: &SentPress,
        seen: Option<u64>,
        name: Option<String>,
    ) -> Result<(), Refusal> {
        let item = self.listed(id)?;
        let what = ItemThread::Answer(id);
        self.check_sent(&item, what, Some(sent))?;
        if sent.delivery == ThreadDelivery::Sent {
            return Ok(());
        }
        let owner = self.owner_to_tell(&item, terminal, seen)?;
        self.press_again(&item, what, owner, name)?;
        self.bring_back(id, self.wall.now_unix_ms())
    }

    /// Only the owner is told, and only while it is the agent the user saw in `terminal`.
    fn owner_to_tell(
        &self,
        item: &TrackerItem,
        terminal: TermId,
        seen: Option<u64>,
    ) -> Result<ThreadAgent, Refusal> {
        let refused = |why: &str| (ErrorCode::InvalidRequest, why.to_owned());
        // One from before a Postpone mustn't undo it.
        if item
            .postponed_until_ms
            .is_some_and(|until| seen != Some(until))
        {
            return Err(refused("The item was postponed meanwhile"));
        }
        let changed = || refused("The item's agent has changed");
        let owner = item
            .owner
            .clone()
            .filter(|owner| owner.terminal == terminal)
            .ok_or_else(changed)?;
        let agent = self.thread_agent(&item.space, terminal)?;
        if agent != owner {
            return Err(changed());
        }
        Ok(owner)
    }
}

fn changed() -> Refusal {
    let why = "It has changed meanwhile, so nothing was done. Look at it again.";
    (ErrorCode::ItemChanged, why.to_owned())
}

/// Whether the item is as `action` would make it.
fn is_so(item: &TrackerItem, action: &ItemAction) -> bool {
    let is_done = item.status == ItemStatus::Done;
    match action {
        ItemAction::Done => is_done,
        ItemAction::Reopen => !is_done,
        ItemAction::Postpone { until_ms } => !is_done && item.postponed_until_ms == Some(*until_ms),
        ItemAction::BringBack => item.postponed_until_ms.is_none(),
        _ => false,
    }
}

/// Whether the item is the one the user saw, and the agent they want told its owner.
fn is_as_seen(item: &TrackerItem, seen: &ItemSeen, action: &ItemAction) -> bool {
    let (ItemAction::Start { terminal, .. }
    | ItemAction::StartAgain { terminal, .. }
    | ItemAction::Answer { terminal, .. }
    | ItemAction::SendAnswerAgain { terminal, .. }) = action
    else {
        return is_same(item, seen);
    };
    let owner = item.owner.as_ref();
    is_same(item, seen) && owner.is_some_and(|owner| owner.terminal == *terminal)
}

fn is_same(item: &TrackerItem, seen: &ItemSeen) -> bool {
    *seen
        == ItemSeen {
            written_ms: item.written_ms,
            status_ms: item.status_ms,
            wait: item.wait,
            postponed_until_ms: item.postponed_until_ms,
        }
}

/// The list as one frame carries it: the answers' texts give way when it is too long.
fn fitted(mut items: Vec<wire::TrackerItem>) -> DaemonMessage {
    for max in ANSWER_CUTS {
        if items.iter().all(|item| item.answer.is_none()) {
            break;
        }
        let message = DaemonMessage::Tracker(wire::Tracker { items: Some(items) });
        if message.encode().is_ok() {
            return message;
        }
        let DaemonMessage::Tracker(wire::Tracker { items: Some(list) }) = message else {
            unreachable!("built above");
        };
        items = list;
        let messages = items
            .iter_mut()
            .filter_map(|item| item.answer.as_mut())
            .flat_map(|answer| &mut answer.requests)
            .flat_map(|request| &mut request.messages);
        for message in messages {
            if let wire::ThreadMessage::User { text, .. } = message {
                *text = cut_text(text, max).unwrap_or_else(|| std::mem::take(text));
            }
        }
    }
    DaemonMessage::Tracker(wire::Tracker { items: Some(items) })
}

fn told(item: TrackerItem, caller: Option<&ThreadAgent>) -> AgentItem {
    AgentItem {
        mine: caller.is_some() && item.owner.as_ref() == caller,
        item,
    }
}

/// A refusal in words for the user.
fn refused(refusal: TrackerRefusal) -> Refusal {
    let why = match refusal {
        TrackerRefusal::UnknownItem(_) => "That item isn't on the list any more".to_owned(),
        TrackerRefusal::ItemDone(_) => "That item is done already".to_owned(),
        other => other.to_string(),
    };
    (ErrorCode::InvalidRequest, why)
}

pub(super) fn presence(
    terminals: &TerminalList,
    instance: &str,
    space: &SpaceId,
    owner: &ThreadAgent,
) -> Presence {
    let running = terminals.terminal_state(&owner.terminal) == Some(TermState::Running);
    if owner.instance != instance || !running {
        return Presence::Gone;
    }
    let same_program = terminals
        .terminal_agent(&owner.terminal)
        .is_some_and(|status| other_program(owner, status).is_none());
    if !same_program {
        Presence::OtherProgram
    } else if terminals.space_of_terminal(&owner.terminal).as_ref() != Some(space) {
        Presence::Moved
    } else {
        Presence::Here
    }
}

/// The item as clients see it, without its Start and answer. One without a presence yet has its
/// owner gone.
fn wire_item(item: &TrackerItem, presence: Option<Presence>) -> wire::TrackerItem {
    wire::TrackerItem {
        id: item.id,
        space: item.space.0.clone(),
        title: item.title.clone(),
        status: match item.status {
            ItemStatus::Todo => wire::ItemStatus::Todo,
            ItemStatus::InProgress => wire::ItemStatus::InProgress,
            ItemStatus::WaitingOnOperator => wire::ItemStatus::WaitingOnOperator,
            ItemStatus::Blocked => wire::ItemStatus::Blocked,
            ItemStatus::Done => wire::ItemStatus::Done,
        },
        detail: item.detail.clone(),
        links: item
            .links
            .iter()
            .map(|link| match link.clone() {
                ItemLink::Url(url) => wire::ItemLink::Url(url),
                ItemLink::Panel { id, title } => wire::ItemLink::Panel { id, title },
                ItemLink::File(path) => wire::ItemLink::File(path),
            })
            .collect(),
        owner: item
            .owner
            .as_ref()
            .map(|owner| wire_owner(owner, presence.unwrap_or(Presence::Gone))),
        written_ms: item.written_ms,
        checked_ms: item.checked_ms,
        status_ms: item.status_ms,
        wait: item.wait,
        postponed_until_ms: item.postponed_until_ms,
        done_by: item.done.map(|done| match done.by {
            DoneBy::Agent => wire::ItemDoneBy::Agent,
            DoneBy::User => wire::ItemDoneBy::User,
        }),
        start: None,
        answer: None,
        answer_to: None,
        start_press: None,
        answer_press: None,
    }
}

pub(super) fn wire_owner(owner: &ThreadAgent, presence: Presence) -> wire::ItemOwner {
    wire::ItemOwner {
        terminal: owner.terminal.clone(),
        app: owner.app.clone(),
        presence: match presence {
            Presence::Here => wire::OwnerPresence::Here,
            Presence::Moved => wire::OwnerPresence::Moved,
            Presence::OtherProgram => wire::OwnerPresence::OtherProgram,
            Presence::Gone => wire::OwnerPresence::Gone,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::super::threads::wire_thread;
    use super::*;
    use crate::core::{
        add_request, encode_items, start_text, take_start, Hold, DONE_ITEMS_MAX,
        OPEN_ITEMS_HOST_MAX, REQUEST_TEXT_MAX_BYTES, TRACKER_MAX_BYTES,
    };
    use crate::model::{ItemDone, Thread, APP_MAX_BYTES};
    use combine_protocol::MAX_FRAME_LEN;

    /// As full as the store may be of items without an owner, when each then gets one, which isn't
    /// measured, and each open one a Start, or an answer as long as may be of characters that take
    /// twice their room: the list still fits a frame, with all of every item.
    #[test]
    fn the_fullest_list_fits_a_frame() {
        let app = "a".repeat(APP_MAX_BYTES);
        let owner = ThreadAgent {
            instance: String::new(),
            terminal: TermId("t".repeat(128)),
            app: app.clone(),
        };
        let space = SpaceId("/p".to_owned());
        let item = |at: usize| {
            let done = at >= OPEN_ITEMS_HOST_MAX;
            TrackerItem {
                id: u64::MAX,
                space: space.clone(),
                title: "t".to_owned(),
                status: if done {
                    ItemStatus::Done
                } else {
                    ItemStatus::Todo
                },
                detail: None,
                links: Vec::new(),
                key: None,
                owner: None,
                written_ms: u64::MAX,
                checked_ms: u64::MAX,
                status_ms: u64::MAX,
                wait: None,
                postponed_until_ms: None,
                done: done.then_some(ItemDone {
                    by: DoneBy::Agent,
                    before: ItemStatus::Todo,
                }),
            }
        };
        let mut items: Vec<_> = (0..OPEN_ITEMS_HOST_MAX + DONE_ITEMS_MAX)
            .map(item)
            .collect();
        // What the items themselves leave goes to text, which takes the same room in both.
        let left = TRACKER_MAX_BYTES - encode_items(&items).len();
        items[0].title = "t".repeat(left + 1);
        assert_eq!(encode_items(&items).len(), TRACKER_MAX_BYTES);

        let sent = |text: &str| {
            let mut thread = Thread::new(space.clone(), ItemThread::Start(u64::MAX).panel_id());
            add_request(
                &mut thread,
                u64::MAX,
                text,
                Some(owner.clone()),
                None,
                u64::MAX,
            )
            .unwrap();
            take_start(&mut thread).unwrap();
            wire_thread(&thread, Some(Hold::OtherProgram), Some(app.clone()), "")
        };
        let start = sent(&start_text(u64::MAX));
        let answer = sent(&"\"".repeat(REQUEST_TEXT_MAX_BYTES));
        let list = |answered: bool| -> Vec<wire::TrackerItem> {
            let items = items.iter().cloned();
            items
                .map(|mut item| {
                    item.owner = Some(owner.clone());
                    item.wait = Some(u64::MAX);
                    let open = item.done.is_none();
                    item.postponed_until_ms = open.then_some(u64::MAX);
                    let sent = open.then_some(if answered { &answer } else { &start });
                    let mut item = wire_item(&item, Some(Presence::OtherProgram));
                    let place = if answered {
                        &mut item.answer
                    } else {
                        &mut item.start
                    };
                    *place = sent.cloned();
                    item.answer_to = item.answer.is_some().then_some(u64::MAX);
                    item.answer_press = item.answer_to;
                    item.start_press = item.start.is_some().then_some(u64::MAX);
                    item
                })
                .collect()
        };
        for answered in [false, true] {
            let message = fitted(list(answered));
            let frame = message.encode();
            let size = frame.expect("the list is larger than a frame").len();
            // Room for fields still to come.
            assert!(size + 8 * 1024 <= MAX_FRAME_LEN as usize, "{size}");
        }

        // A few fit whole.
        let mut few = list(true);
        few[3..].iter_mut().for_each(|item| item.answer = None);
        let whole = DaemonMessage::Tracker(wire::Tracker {
            items: Some(few.clone()),
        });
        assert_eq!(fitted(few), whole);
    }
}

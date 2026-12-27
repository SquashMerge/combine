//! The Tracker on the server: what agents and the user do to its items, whether their owners are
//! there, and the list every client is sent. What may happen to an item is `core::tracker`; a Start
//! is a request thread (`threads`).

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{
    self as wire, ActOnItem, DaemonMessage, ErrorCode, ErrorMessage, ItemAction, ItemSet, TermId,
};

use super::threads::Refusal;
use super::{ConnState, ConnectionId, Server};
use crate::core::{
    other_program, AgentItem, IdSource, ItemCall, PanelApiError, TerminalList, Tracker,
    TrackerCall, TrackerRefusal,
};
use crate::model::{DoneBy, ItemLink, ItemStatus, SpaceId, TermState, ThreadAgent, TrackerItem};
use crate::ports::{NoTrackerStore, TrackerStore};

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
    pub(super) fn load(store: Arc<dyn TrackerStore>, now_ms: u64) -> KeptTracker {
        KeptTracker {
            tracker: Tracker::new(store.load(), now_ms),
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

    /// Whether the item still waits for `agent`, its owner, to be told to start it.
    pub(super) fn awaits_start(
        &self,
        space: &SpaceId,
        id: u64,
        agent: Option<&ThreadAgent>,
        told: bool,
    ) -> bool {
        self.tracker.items().iter().any(|item| {
            item.id == id
                && item.space == *space
                && item.status == ItemStatus::Todo
                // A postponed item keeps only a Start that has nothing left to type.
                && (told || item.postponed_until_ms.is_none())
                && item.owner.is_some()
                && item.owner.as_ref() == agent
        })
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
            let start = self.start_message(item, &view, &instance);
            wire_item(item, kept.presence.get(&item.id).copied(), start)
        });
        DaemonMessage::Tracker(wire::Tracker {
            items: Some(items.collect()),
        })
    }

    /// An agent's call. `by` is its terminal, only when proven.
    pub(super) fn call_tracker(
        &mut self,
        space: &SpaceId,
        by: Option<TermId>,
        call: TrackerCall,
    ) -> Result<AgentItem, TrackerRefusal> {
        self.with_items(space, by, |tracker, ids, item_call| {
            let item = match call {
                TrackerCall::Add { key, fields } => tracker.add(item_call, ids, key, fields),
                TrackerCall::Update { id, fields } => tracker.update(item_call, id, fields),
                TrackerCall::Remove { id } => tracker.remove(item_call, id),
            };
            item.map(|item| told(item, item_call.caller))
        })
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
            ..
        } = self;
        let item_call = ItemCall {
            space,
            caller: caller.as_ref(),
            owner_here: &|owner| presence(terminals, &instance, space, owner) == Presence::Here,
            panel: &|id| match panels.get(space, id)? {
                (view, _) if view.state == wire::PanelState::Removed => {
                    Err(PanelApiError::Removed { id: view.id })
                }
                (view, _) => Ok(view.file.title),
            },
            now_ms,
        };
        tracker.change(|tracker| run(tracker, driver.core_mut(), item_call))
    }

    pub(super) fn act_on_item(&mut self, conn: ConnectionId, message: ActOnItem) {
        let ActOnItem {
            request,
            item,
            action,
        } = message;
        let watching = self.conns.get(&conn).is_some_and(|state| state.watching);
        let now_ms = self.wall.now_unix_ms();
        let done = match action {
            _ if !watching => Err((
                ErrorCode::InvalidRequest,
                "the connection doesn't watch terminals".to_owned(),
            )),
            ItemAction::Done => self
                .tracker
                .change(|tracker| tracker.finish(item, now_ms))
                .map(drop)
                .map_err(refused),
            ItemAction::Reopen => self
                .tracker
                .change(|tracker| tracker.reopen(item, now_ms))
                .map(drop)
                .map_err(refused),
            ItemAction::Start {
                terminal,
                postponed_until_ms,
            } => self.start_item(item, terminal, postponed_until_ms),
            ItemAction::DropStart => self
                .listed(item)
                .map(|known| self.drop_start(item, &known.space)),
            ItemAction::Postpone { until_ms } => self
                .tracker
                .change(|tracker| tracker.postpone(item, until_ms, now_ms))
                .map_err(refused)
                .map(|known| self.withdraw_start(item, &known.space)),
            ItemAction::BringBack => self.bring_back(item, now_ms),
        };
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

    fn bring_back(&mut self, id: u64, now_ms: u64) -> Result<(), Refusal> {
        self.tracker
            .change(|tracker| tracker.bring_back(id, now_ms))
            .map(drop)
            .map_err(refused)
    }

    fn listed(&self, id: u64) -> Result<TrackerItem, Refusal> {
        let mut items = self.tracker.tracker.items().iter();
        items
            .find(|item| item.id == id)
            .cloned()
            .ok_or_else(|| refused(TrackerRefusal::UnknownItem(id)))
    }

    /// Only the owner is told, and only while it is the agent the user saw in `terminal`.
    fn start_item(&mut self, id: u64, terminal: TermId, seen: Option<u64>) -> Result<(), Refusal> {
        let item = self.listed(id)?;
        let refused = |why: &str| (ErrorCode::InvalidRequest, why.to_owned());
        if item.status != ItemStatus::Todo {
            return Err(refused("The item isn't a to-do any more"));
        }
        // A Start from before a Postpone mustn't undo it.
        if item
            .postponed_until_ms
            .is_some_and(|until| seen != Some(until))
        {
            return Err(refused("The item was postponed meanwhile"));
        }
        let changed = || refused("The item's agent has changed");
        let owner = item
            .owner
            .filter(|owner| owner.terminal == terminal)
            .ok_or_else(changed)?;
        let agent = self.thread_agent(&item.space, terminal)?;
        if agent != owner {
            return Err(changed());
        }
        // One that is due can be started; the daemon doesn't know which are.
        self.bring_back(id, self.wall.now_unix_ms())?;
        self.press_start(id, &item.space, owner)
    }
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

/// The item as clients see it. One without a presence yet has its owner gone.
fn wire_item(
    item: &TrackerItem,
    presence: Option<Presence>,
    start: Option<wire::PanelThread>,
) -> wire::TrackerItem {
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
        postponed_until_ms: item.postponed_until_ms,
        done_by: item.done.map(|done| match done.by {
            DoneBy::Agent => wire::ItemDoneBy::Agent,
            DoneBy::User => wire::ItemDoneBy::User,
        }),
        start,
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
        add_request, encode_items, start_text, start_thread_id, take_start, Hold, DONE_ITEMS_MAX,
        OPEN_ITEMS_HOST_MAX, TRACKER_MAX_BYTES,
    };
    use crate::model::{ItemDone, Thread, APP_MAX_BYTES};
    use combine_protocol::{WireMessage as _, MAX_FRAME_LEN};

    /// As full as the store may be of items without an owner, when each then gets one, which isn't
    /// measured, and each open one a Start: the list still fits a frame.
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

        let start = || {
            let mut thread = Thread::new(space.clone(), start_thread_id(u64::MAX));
            add_request(
                &mut thread,
                u64::MAX,
                &start_text(u64::MAX),
                Some(owner.clone()),
                None,
                u64::MAX,
            )
            .unwrap();
            take_start(&mut thread).unwrap();
            wire_thread(&thread, Some(Hold::OtherProgram), Some(app.clone()), "")
        };
        let items = items
            .into_iter()
            .map(|mut item| {
                item.owner = Some(owner.clone());
                item.postponed_until_ms = item.done.is_none().then_some(u64::MAX);
                let start = item.done.is_none().then(&start);
                wire_item(&item, Some(Presence::OtherProgram), start)
            })
            .collect();
        let frame = DaemonMessage::Tracker(wire::Tracker { items: Some(items) }).encode();
        let size = frame.expect("the list is larger than a frame").len();
        // Room for fields still to come.
        assert!(size + 32 * 1024 <= MAX_FRAME_LEN as usize, "{size}");
    }
}

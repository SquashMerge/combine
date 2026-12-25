//! The Tracker on the server: what agents and the user do to its items, whether their owners are
//! there, and the list every client is sent. What may happen to an item is `core::tracker`.

use std::collections::BTreeMap;
use std::sync::Arc;

use combine_protocol::{
    self as wire, ActOnItem, DaemonMessage, ErrorCode, ErrorMessage, ItemAction, ItemSet, TermId,
};

use super::{ConnState, ConnectionId, Server};
use crate::core::{other_program, ItemCall, TerminalList, Tracker, TrackerCall, TrackerRefusal};
use crate::model::{DoneBy, ItemLink, ItemStatus, SpaceId, TermState, ThreadAgent, TrackerItem};
use crate::ports::{NoTrackerStore, TrackerStore};

/// Whether the owner of an item can be told something. Computed, never stored.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Presence {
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
            self.tracker.tracker.raise();
        }
    }

    /// The list, when a connection that can be written to is owed it.
    pub(super) fn tracker_message(&self) -> Option<DaemonMessage> {
        self.conns
            .values()
            .any(|state| {
                self.tracker.owed(state)
                    && !state.closing
                    && state.writer.capacity() == state.writer.max_capacity()
            })
            .then(|| {
                let kept = &self.tracker;
                let items = kept.tracker.items().iter();
                DaemonMessage::Tracker(wire::Tracker {
                    items: items
                        .map(|item| wire_item(item, kept.presence.get(&item.id).copied(), None))
                        .collect(),
                })
            })
    }

    /// An agent's call. `by` is its terminal, only when proven.
    pub(super) fn call_tracker(
        &mut self,
        space: &SpaceId,
        by: Option<TermId>,
        call: TrackerCall,
    ) -> Result<TrackerItem, TrackerRefusal> {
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
            ..
        } = self;
        let item_call = ItemCall {
            space,
            caller: caller.as_ref(),
            owner_here: &|owner| presence(terminals, &instance, space, owner) == Presence::Here,
            now_ms,
        };
        tracker.change(|tracker| match call {
            TrackerCall::Add { key, fields } => {
                tracker.add(item_call, driver.core_mut(), key, fields)
            }
            TrackerCall::Update { id, fields } => tracker.update(item_call, id, fields),
            TrackerCall::Remove { id } => tracker.remove(item_call, id),
        })
    }

    pub(super) fn act_on_item(&mut self, conn: ConnectionId, message: ActOnItem) {
        let ActOnItem {
            request,
            item,
            action,
        } = message;
        let watching = self.conns.get(&conn).is_some_and(|state| state.watching);
        let now_ms = self.wall.now_unix_ms();
        let refused = |refusal: TrackerRefusal| {
            let why = match refusal {
                TrackerRefusal::UnknownItem(_) => "That item isn't on the list any more".to_owned(),
                other => other.to_string(),
            };
            (ErrorCode::InvalidRequest, why)
        };
        let done = match action {
            _ if !watching => Err((
                ErrorCode::InvalidRequest,
                "the connection doesn't watch terminals".to_owned(),
            )),
            ItemAction::Done => self
                .tracker
                .change(|tracker| tracker.finish(item, now_ms))
                .map_err(refused),
            ItemAction::Reopen => self
                .tracker
                .change(|tracker| tracker.reopen(item, now_ms))
                .map_err(refused),
            ItemAction::Start { .. } | ItemAction::DropStart => Err((
                ErrorCode::NotSupported,
                "This host can't start items yet".to_owned(),
            )),
        };
        let answer = match done {
            Ok(_) => DaemonMessage::ItemSet(ItemSet { request, item }),
            Err((code, message)) => DaemonMessage::Error(ErrorMessage {
                code,
                message,
                request: Some(request),
                attachment: None,
            }),
        };
        self.queue_terminal_out(conn, answer);
    }
}

fn presence(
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
            .map(|ItemLink::Url(url)| wire::ItemLink::Url(url.clone()))
            .collect(),
        owner: item.owner.as_ref().map(|owner| wire::ItemOwner {
            terminal: owner.terminal.clone(),
            app: owner.app.clone(),
            presence: match presence.unwrap_or(Presence::Gone) {
                Presence::Here => wire::OwnerPresence::Here,
                Presence::Moved => wire::OwnerPresence::Moved,
                Presence::OtherProgram => wire::OwnerPresence::OtherProgram,
                Presence::Gone => wire::OwnerPresence::Gone,
            },
        }),
        written_ms: item.written_ms,
        checked_ms: item.checked_ms,
        status_ms: item.status_ms,
        done_by: item.done.map(|done| match done.by {
            DoneBy::Agent => wire::ItemDoneBy::Agent,
            DoneBy::User => wire::ItemDoneBy::User,
        }),
        start,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::{encode_items, DONE_ITEMS_MAX, OPEN_ITEMS_HOST_MAX, TRACKER_MAX_BYTES};
    use crate::model::{ItemDone, APP_MAX_BYTES};
    use combine_protocol::{WireMessage as _, MAX_FRAME_LEN};

    /// The longest line a Start types is under this.
    const START_TEXT: usize = 200;

    /// As full as the store may be, with every item's owner elsewhere and a Start on each open
    /// one, the list still fits a frame. An oversized one would never reach a client.
    #[test]
    fn the_fullest_list_fits_a_frame() {
        let app = "a".repeat(APP_MAX_BYTES);
        let terminal = TermId("t".repeat(128));
        let item = |at: usize| {
            let done = at >= OPEN_ITEMS_HOST_MAX;
            TrackerItem {
                id: u64::MAX,
                space: SpaceId("/p".to_owned()),
                title: "t".to_owned(),
                status: if done {
                    ItemStatus::Done
                } else {
                    ItemStatus::Todo
                },
                detail: None,
                links: Vec::new(),
                key: None,
                owner: Some(ThreadAgent {
                    instance: String::new(),
                    terminal: terminal.clone(),
                    app: app.clone(),
                }),
                written_ms: u64::MAX,
                checked_ms: u64::MAX,
                status_ms: u64::MAX,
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

        let start = || wire::PanelThread {
            agent: Some(wire::ThreadAgent {
                terminal: terminal.clone(),
                app: app.clone(),
            }),
            hold: Some(wire::ThreadHold::PanelUnavailable),
            requests: vec![wire::ThreadRequest {
                id: u64::MAX,
                origin: wire::ThreadOrigin::Panel,
                reached: false,
                phase: wire::ThreadPhase::Working,
                progress: None,
                messages: vec![wire::ThreadMessage::User {
                    text: "s".repeat(START_TEXT),
                    at_ms: u64::MAX,
                    queued_ms: u64::MAX,
                    delivery: wire::ThreadDelivery::Sending,
                }],
                created_ms: u64::MAX,
                updated_ms: u64::MAX,
                anchor: None,
            }],
            other_app: Some(app.clone()),
            drafts: Vec::new(),
        };
        let items = items
            .iter()
            .map(|item| {
                let start = item.done.is_none().then(start);
                wire_item(item, Some(Presence::OtherProgram), start)
            })
            .collect();
        let frame = DaemonMessage::Tracker(wire::Tracker { items }).encode();
        let size = frame.expect("the list is larger than a frame").len();
        // Room for fields still to come.
        assert!(size + 32 * 1024 <= MAX_FRAME_LEN as usize, "{size}");
    }
}

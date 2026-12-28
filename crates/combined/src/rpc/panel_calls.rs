//! The panel API's seam: calls queued to the server loop, answered from it.

use std::sync::Arc;
#[cfg(feature = "test-support")]
use std::sync::{mpsc as thread, Mutex, PoisonError};

use combine_protocol::{DroppedNotice, PageHosts, PageTask, Renderer, TermId};
use tokio::sync::{mpsc, oneshot};

use super::server::PageDriveCall;
use crate::core::AskedPage;
use crate::core::{
    AgentItem, CallSource, ClientRender, ConnectionId, EmitRefusal, EventPoll, EventStreamOpened,
    EventStreamRefusal, EventStreamSpec, EventType, Kind, ListedKind, PageDriveEnd, PanelApiError,
    PanelCreate, PanelList, PanelUpdate, PanelView, PluginEventTopics, PluginPanelStatus,
    RefreshRefusal, Refreshed, Responded, SelectedPanelStatus, SelectedStatusRefusal,
    SelectionContext, SelectionRefreshRefusal, StatusSelector, SubscribeRefusal, Subscribed,
    TopicList, TrackerCall, TrackerRefusal,
};
#[cfg(feature = "test-support")]
use crate::core::{DeliveryView, EventRead};
use crate::mcp_server::{CancelKey, RespondArgs, RespondError};
use crate::model::{EventCursor, KindRef, SpaceId, SpaceLayout};

/// One call to the panel API, with where its answer goes. The server runs it between two wakes
/// and sends the answer after the call's file work has run.
pub enum PanelCall {
    Create {
        space: SpaceId,
        create: PanelCreate,
        /// An agent's create of a panel that goes in a tile: refused unless its placement
        /// names one.
        needs_placement: bool,
        /// The proven terminal of the agent that asks.
        creator: Option<TermId>,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    Respond {
        space: SpaceId,
        args: RespondArgs,
        reply: oneshot::Sender<Result<Result<Responded, RespondError>, PanelApiError>>,
    },
    /// An agent's call on the space's tracker items. The outer error is the call failing, the
    /// inner one the tracker refusing it.
    Tracker {
        space: SpaceId,
        /// The proven terminal of the agent that calls.
        by: Option<TermId>,
        call: TrackerCall,
        reply: oneshot::Sender<Result<Result<AgentItem, TrackerRefusal>, PanelApiError>>,
    },
    TrackerList {
        space: SpaceId,
        by: Option<TermId>,
        reply: oneshot::Sender<Result<Vec<AgentItem>, PanelApiError>>,
    },
    Layout {
        space: SpaceId,
        reply: oneshot::Sender<Result<SpaceLayout, PanelApiError>>,
    },
    Placed {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<bool, PanelApiError>>,
    },
    Update {
        space: SpaceId,
        id: String,
        update: PanelUpdate,
        /// The sites to set, for a web panel only.
        hosts: Option<PageHosts>,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    Remove {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    Close {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    Pin {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    List {
        space: SpaceId,
        reply: oneshot::Sender<Result<PanelList, PanelApiError>>,
    },
    /// Answers with the panel, without its source.
    Status {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<PanelView, PanelApiError>>,
    },
    /// Reads the file of a file panel again. `reply` hears when that read has ended, and is
    /// dropped when there is nothing to read.
    ReadFile {
        space: SpaceId,
        id: String,
        reply: std::sync::mpsc::Sender<()>,
    },
    /// An agent does something with a web page.
    DrivePage(PageDriveCall),
    /// The agent waits for it no more.
    EndPageDrive { agent: ConnectionId },
    SelectedStatus {
        space: SpaceId,
        id: String,
        revision: Option<u64>,
        selector: StatusSelector,
        reply: oneshot::Sender<
            Result<Result<SelectedPanelStatus, SelectedStatusRefusal>, PanelApiError>,
        >,
    },
    /// Answers with the panel and its served source.
    Get {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<(PanelView, String), PanelApiError>>,
    },
    /// Answers with what each connected client last reported drawing of the panel, in
    /// connection order.
    RenderStatus {
        space: SpaceId,
        id: String,
        reply: oneshot::Sender<Result<Vec<ClientRender>, PanelApiError>>,
    },
    /// Answers with the space's dropped-changes notice, `None` when nothing was dropped or no
    /// layout is held.
    LayoutDropped {
        space: SpaceId,
        reply: oneshot::Sender<Result<Option<DroppedNotice>, PanelApiError>>,
    },
    /// Appends an agent event to the space's bus. The outer error is the call failing, the inner
    /// one the bus refusing the event.
    Emit {
        conn: Option<ConnectionId>,
        space: SpaceId,
        source: CallSource,
        topic: String,
        payload: String,
        reply: oneshot::Sender<Result<Result<EventCursor, EmitRefusal>, PanelApiError>>,
    },
    /// Answers with the space's event topics.
    ListTopics {
        space: SpaceId,
        reply: oneshot::Sender<Result<TopicList, PanelApiError>>,
    },
    EnrollEvents {
        conn: ConnectionId,
        reply: oneshot::Sender<Result<(), PanelApiError>>,
    },
    EventCatalogue {
        space: SpaceId,
        reply: oneshot::Sender<Result<PluginEventTopics, PanelApiError>>,
    },
    PluginEventKnown {
        space: SpaceId,
        name: String,
        reply: oneshot::Sender<Result<bool, PanelApiError>>,
    },
    /// Reads the space's bus for an `events/poll`: its head, creating the bus when it has none,
    /// and the events after `after`.
    PollEvents {
        space: SpaceId,
        event_type: EventType,
        after: Option<EventCursor>,
        reply: oneshot::Sender<Result<Option<EventPoll>, PanelApiError>>,
    },
    /// Opens an `events/stream` of the space for the MCP channel of `conn`, as the request `key`
    /// whose id is `id_text`. The outer error is the call failing, the inner one the loop
    /// refusing the stream. Answered at once.
    OpenEventStream {
        space: SpaceId,
        conn: ConnectionId,
        key: CancelKey,
        id_text: String,
        spec: EventStreamSpec,
        reply:
            oneshot::Sender<Result<Result<EventStreamOpened, EventStreamRefusal>, PanelApiError>>,
    },
    /// Subscribes `source` to the space's events from the MCP channel of `conn`. The outer
    /// error is the call failing, the inner one delivery refusing the subscription.
    Subscribe {
        space: SpaceId,
        conn: ConnectionId,
        source: CallSource,
        patterns: Vec<String>,
        reply: oneshot::Sender<Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>>,
    },
    /// Ends the subscription of `source`, whichever channel made it. Answers whether there was
    /// one.
    Unsubscribe {
        source: CallSource,
        reply: oneshot::Sender<Result<bool, PanelApiError>>,
    },
    /// Answers with what the run scheduler knows of the space's plugin panels.
    PluginPanels {
        space: SpaceId,
        reply: oneshot::Sender<Result<Vec<PluginPanelStatus>, PanelApiError>>,
    },
    /// Answers with the kinds the space can fill; SpaceLoading until its first reads.
    ListKinds {
        space: SpaceId,
        reply: oneshot::Sender<Result<Vec<ListedKind>, PanelApiError>>,
    },
    /// Answers with the kind a reference names in the space. The outer error is the call
    /// failing, the inner one why the reference doesn't resolve.
    SpaceKind {
        space: SpaceId,
        reference: KindRef,
        reply: oneshot::Sender<Result<Result<Arc<Kind>, String>, PanelApiError>>,
    },
    /// Asks the scheduler to run a plugin panel's loader now. The outer error is the call
    /// failing, the inner one the scheduler or the store refusing the request.
    Refresh {
        space: SpaceId,
        panel: String,
        reply: oneshot::Sender<Result<Result<Refreshed, RefreshRefusal>, PanelApiError>>,
    },
    RefreshSelected {
        space: SpaceId,
        panel: String,
        input: Option<SelectionContext>,
        reply: oneshot::Sender<Result<Result<Refreshed, SelectionRefreshRefusal>, PanelApiError>>,
    },
    /// Answers with what event delivery holds: the way tests read it.
    #[cfg(feature = "test-support")]
    ReadDelivery {
        reply: oneshot::Sender<Result<DeliveryView, PanelApiError>>,
    },
    /// Answers with the spaces whose interval and event-triggered runs wait: the way tests read
    /// which spaces are in use.
    #[cfg(feature = "test-support")]
    ReadInactive {
        reply: oneshot::Sender<Result<std::collections::BTreeSet<SpaceId>, PanelApiError>>,
    },
    /// Answers with the space's ring after `after`: the way tests read the bus.
    #[cfg(feature = "test-support")]
    ReadEvents {
        space: SpaceId,
        after: Option<EventCursor>,
        reply: oneshot::Sender<Result<EventRead, PanelApiError>>,
    },
    #[cfg(feature = "test-support")]
    HoldMcpHandoff {
        hold: HeldMcpHandoff,
        reply: oneshot::Sender<Result<(), PanelApiError>>,
    },
}

#[cfg(feature = "test-support")]
pub struct HeldMcpHandoff {
    entered: thread::Sender<()>,
    release: thread::Receiver<()>,
}

/// A way to call the panel API of a running server. The plain methods block until the server
/// answers: call them from outside a runtime. The `_async` methods may be awaited inside one.
#[derive(Clone)]
pub struct PanelHandle(
    mpsc::Sender<PanelCall>,
    #[cfg(feature = "test-support")] Arc<Mutex<Option<HeldMcpHandoff>>>,
);

fn stopped() -> PanelApiError {
    PanelApiError::Stopped
}

impl PanelHandle {
    pub(super) fn new(calls: mpsc::Sender<PanelCall>) -> PanelHandle {
        PanelHandle(
            calls,
            #[cfg(feature = "test-support")]
            Arc::default(),
        )
    }

    fn call<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, PanelApiError>>) -> PanelCall,
    ) -> Result<T, PanelApiError> {
        let (reply, answer) = oneshot::channel();
        self.0.blocking_send(make(reply)).map_err(|_| stopped())?;
        answer.blocking_recv().map_err(|_| stopped())?
    }

    async fn call_async<T>(
        &self,
        make: impl FnOnce(oneshot::Sender<Result<T, PanelApiError>>) -> PanelCall,
    ) -> Result<T, PanelApiError> {
        let (reply, answer) = oneshot::channel();
        self.0.send(make(reply)).await.map_err(|_| stopped())?;
        answer.await.map_err(|_| stopped())?
    }

    pub fn create(&self, space: &SpaceId, create: PanelCreate) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Create {
            space: space.clone(),
            create,
            needs_placement: false,
            creator: None,
            reply,
        })
    }

    /// [`PanelHandle::create`] for an agent: the placement must name a tile of the space's
    /// layout, except for a records panel, which goes in none.
    pub fn create_for_agent(
        &self,
        space: &SpaceId,
        create: PanelCreate,
        creator: Option<TermId>,
    ) -> Result<PanelView, PanelApiError> {
        let needs_placement = create.body.renderer() != Some(Renderer::Records);
        self.call(|reply| PanelCall::Create {
            space: space.clone(),
            create,
            needs_placement,
            creator,
            reply,
        })
    }

    pub fn respond(&self, space: &SpaceId, args: RespondArgs) -> Result<Responded, RespondError> {
        self.call(|reply| PanelCall::Respond {
            space: space.clone(),
            args,
            reply,
        })
        .map_err(RespondError::Panel)?
    }

    /// An agent's call on the space's tracker items. `by` is its terminal, only when proven.
    pub fn tracker(
        &self,
        space: &SpaceId,
        by: Option<TermId>,
        call: TrackerCall,
    ) -> Result<Result<AgentItem, TrackerRefusal>, PanelApiError> {
        self.call(|reply| PanelCall::Tracker {
            space: space.clone(),
            by,
            call,
            reply,
        })
    }

    pub fn tracker_list(
        &self,
        space: &SpaceId,
        by: Option<TermId>,
    ) -> Result<Vec<AgentItem>, PanelApiError> {
        self.call(|reply| PanelCall::TrackerList {
            space: space.clone(),
            by,
            reply,
        })
    }

    pub fn layout(&self, space: &SpaceId) -> Result<SpaceLayout, PanelApiError> {
        self.call(|reply| PanelCall::Layout {
            space: space.clone(),
            reply,
        })
    }

    pub fn is_placed(&self, space: &SpaceId, id: &str) -> Result<bool, PanelApiError> {
        self.call(|reply| PanelCall::Placed {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    pub fn update(
        &self,
        space: &SpaceId,
        id: &str,
        update: PanelUpdate,
    ) -> Result<PanelView, PanelApiError> {
        self.update_page(space, id, update, None)
    }

    /// [`PanelHandle::update`], which can set a web panel's sites too.
    pub fn update_page(
        &self,
        space: &SpaceId,
        id: &str,
        update: PanelUpdate,
        hosts: Option<PageHosts>,
    ) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Update {
            space: space.clone(),
            id: id.to_owned(),
            update,
            hosts,
            reply,
        })
    }

    pub fn remove(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Remove {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    pub fn close(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Close {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    pub fn pin(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Pin {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    pub fn list(&self, space: &SpaceId) -> Result<PanelList, PanelApiError> {
        self.call(|reply| PanelCall::List {
            space: space.clone(),
            reply,
        })
    }

    /// The panel as it is now, without its source: a read that changes nothing.
    pub fn status(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call(|reply| PanelCall::Status {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    pub fn read_file(&self, space: &SpaceId, id: &str) -> std::sync::mpsc::Receiver<()> {
        let (reply, ended) = std::sync::mpsc::channel();
        // A stopped server drops the sender, as when there is nothing to read.
        drop(self.0.blocking_send(PanelCall::ReadFile {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        }));
        ended
    }

    /// Asks a page of the space for something. The receiver is closed at once by a stopped
    /// server. The agent's next call waits for this one's end, or gives it up first.
    pub fn drive_page(
        &self,
        agent: ConnectionId,
        space: &SpaceId,
        page: AskedPage,
        task: PageTask,
    ) -> std::sync::mpsc::Receiver<PageDriveEnd> {
        let (reply, end) = std::sync::mpsc::channel();
        drop(self.0.blocking_send(PanelCall::DrivePage(PageDriveCall {
            agent,
            space: space.clone(),
            page,
            task,
            reply,
        })));
        end
    }

    pub fn end_page_drive(&self, agent: ConnectionId) {
        drop(self.0.blocking_send(PanelCall::EndPageDrive { agent }));
    }

    pub fn selected_status(
        &self,
        space: &SpaceId,
        id: &str,
        revision: Option<u64>,
        selector: StatusSelector,
    ) -> Result<SelectedPanelStatus, SelectedStatusRefusal> {
        self.call(|reply| PanelCall::SelectedStatus {
            space: space.clone(),
            id: id.to_owned(),
            revision,
            selector,
            reply,
        })
        .map_err(SelectedStatusRefusal::Api)?
    }

    pub fn get(&self, space: &SpaceId, id: &str) -> Result<(PanelView, String), PanelApiError> {
        self.call(|reply| PanelCall::Get {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    /// What each connected client last reported drawing of the panel, in connection order.
    pub fn render_status(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Result<Vec<ClientRender>, PanelApiError> {
        self.call(|reply| PanelCall::RenderStatus {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
    }

    /// The space's dropped-changes notice, `None` when nothing was dropped or no layout is held.
    pub fn layout_dropped(&self, space: &SpaceId) -> Result<Option<DroppedNotice>, PanelApiError> {
        self.call(|reply| PanelCall::LayoutDropped {
            space: space.clone(),
            reply,
        })
    }

    /// Appends an agent event to the space's bus.
    pub fn emit(
        &self,
        space: &SpaceId,
        topic: &str,
        payload: &str,
        terminal: Option<TermId>,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.call(|reply| PanelCall::Emit {
            conn: None,
            space: space.clone(),
            source: CallSource {
                terminal,
                session: None,
            },
            topic: topic.to_owned(),
            payload: payload.to_owned(),
            reply,
        })
    }

    pub(super) fn emit_from_mcp(
        &self,
        conn: ConnectionId,
        space: SpaceId,
        topic: &str,
        payload: &str,
        source: CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        #[cfg(feature = "test-support")]
        self.await_mcp_handoff();
        self.call(|reply| PanelCall::Emit {
            conn: Some(conn),
            space,
            source,
            topic: topic.to_owned(),
            payload: payload.to_owned(),
            reply,
        })
    }

    /// Holds the next MCP emit or topic listing after the thread has started the request,
    /// but before sending the call to the loop. Dropping the release sender also unblocks it.
    #[cfg(feature = "test-support")]
    pub fn hold_mcp_handoff(
        &self,
    ) -> Result<(thread::Receiver<()>, thread::Sender<()>), PanelApiError> {
        let (entered, reached) = thread::channel();
        let (release, wait) = thread::channel();
        self.call(|reply| PanelCall::HoldMcpHandoff {
            hold: HeldMcpHandoff {
                entered,
                release: wait,
            },
            reply,
        })?;
        Ok((reached, release))
    }

    #[cfg(feature = "test-support")]
    pub(super) fn arm_mcp_handoff(&self, hold: HeldMcpHandoff) {
        *self.1.lock().unwrap_or_else(PoisonError::into_inner) = Some(hold);
    }

    #[cfg(feature = "test-support")]
    pub(super) fn await_mcp_handoff(&self) {
        let hold = self.1.lock().unwrap_or_else(PoisonError::into_inner).take();
        if let Some(hold) = hold {
            let _ = hold.entered.send(());
            let _ = hold.release.recv();
        }
    }

    /// The space's event topics.
    pub fn list_topics(&self, space: &SpaceId) -> Result<TopicList, PanelApiError> {
        self.call(|reply| PanelCall::ListTopics {
            space: space.clone(),
            reply,
        })
    }

    pub(super) fn enroll_events(&self, conn: ConnectionId) -> Result<(), PanelApiError> {
        self.call(|reply| PanelCall::EnrollEvents { conn, reply })
    }

    pub(super) fn event_catalogue(
        &self,
        space: &SpaceId,
    ) -> Result<PluginEventTopics, PanelApiError> {
        self.call(|reply| PanelCall::EventCatalogue {
            space: space.clone(),
            reply,
        })
    }

    pub(super) fn plugin_event_known(
        &self,
        space: &SpaceId,
        name: &str,
    ) -> Result<bool, PanelApiError> {
        self.call(|reply| PanelCall::PluginEventKnown {
            space: space.clone(),
            name: name.to_owned(),
            reply,
        })
    }

    /// Reads the space's bus for an `events/poll`.
    pub fn poll_events(
        &self,
        space: &SpaceId,
        event_type: &EventType,
        after: Option<EventCursor>,
    ) -> Result<Option<EventPoll>, PanelApiError> {
        self.call(|reply| PanelCall::PollEvents {
            space: space.clone(),
            event_type: event_type.clone(),
            after,
            reply,
        })
    }

    /// Opens an `events/stream` of the space for the MCP channel of `conn`.
    pub fn open_event_stream(
        &self,
        space: &SpaceId,
        conn: ConnectionId,
        key: CancelKey,
        id_text: &str,
        spec: EventStreamSpec,
    ) -> Result<Result<EventStreamOpened, EventStreamRefusal>, PanelApiError> {
        self.call(|reply| PanelCall::OpenEventStream {
            space: space.clone(),
            conn,
            key,
            id_text: id_text.to_owned(),
            spec,
            reply,
        })
    }

    /// Subscribes `source` to the space's events, from the MCP channel of `conn`.
    pub fn subscribe(
        &self,
        space: &SpaceId,
        conn: ConnectionId,
        source: CallSource,
        patterns: Vec<String>,
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        self.call(|reply| PanelCall::Subscribe {
            space: space.clone(),
            conn,
            source,
            patterns,
            reply,
        })
    }

    /// Ends the subscription of `source`: whether there was one.
    pub fn unsubscribe(&self, source: CallSource) -> Result<bool, PanelApiError> {
        self.call(|reply| PanelCall::Unsubscribe { source, reply })
    }

    /// What the run scheduler knows of the space's plugin panels.
    pub fn plugin_panels(&self, space: &SpaceId) -> Result<Vec<PluginPanelStatus>, PanelApiError> {
        self.call(|reply| PanelCall::PluginPanels {
            space: space.clone(),
            reply,
        })
    }

    /// The kinds the space can fill.
    pub fn list_kinds(&self, space: &SpaceId) -> Result<Vec<ListedKind>, PanelApiError> {
        self.call(|reply| PanelCall::ListKinds {
            space: space.clone(),
            reply,
        })
    }

    /// `reference` as a panel type naming it would fill it in the space. The outer error is the
    /// call failing, the inner one why the reference doesn't resolve.
    pub fn space_kind(
        &self,
        space: &SpaceId,
        reference: &KindRef,
    ) -> Result<Result<Arc<Kind>, String>, PanelApiError> {
        self.call(|reply| PanelCall::SpaceKind {
            space: space.clone(),
            reference: reference.clone(),
            reply,
        })
    }

    /// Asks the scheduler to run the plugin panel's loader now.
    pub fn refresh(&self, space: &SpaceId, panel: &str) -> Result<Refreshed, RefreshRefusal> {
        self.call(|reply| PanelCall::Refresh {
            space: space.clone(),
            panel: panel.to_owned(),
            reply,
        })
        .map_err(RefreshRefusal::Api)?
    }

    pub fn refresh_selected(
        &self,
        space: &SpaceId,
        panel: &str,
        input: Option<SelectionContext>,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        self.call(|reply| PanelCall::RefreshSelected {
            space: space.clone(),
            panel: panel.to_owned(),
            input,
            reply,
        })
        .map_err(|error| SelectionRefreshRefusal::Evaluation(RefreshRefusal::Api(error)))?
    }

    /// What event delivery holds, for tests.
    #[cfg(feature = "test-support")]
    pub fn delivery_view(&self) -> Result<DeliveryView, PanelApiError> {
        self.call(|reply| PanelCall::ReadDelivery { reply })
    }

    /// The spaces whose interval and event-triggered runs wait, for tests.
    #[cfg(feature = "test-support")]
    pub fn inactive_spaces(&self) -> Result<std::collections::BTreeSet<SpaceId>, PanelApiError> {
        self.call(|reply| PanelCall::ReadInactive { reply })
    }

    /// The space's ring after `after`, for tests.
    #[cfg(feature = "test-support")]
    pub fn read_events(
        &self,
        space: &SpaceId,
        after: Option<EventCursor>,
    ) -> Result<EventRead, PanelApiError> {
        self.call(|reply| PanelCall::ReadEvents {
            space: space.clone(),
            after,
            reply,
        })
    }

    pub async fn create_async(
        &self,
        space: &SpaceId,
        create: PanelCreate,
    ) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Create {
            space: space.clone(),
            create,
            needs_placement: false,
            creator: None,
            reply,
        })
        .await
    }

    pub async fn update_async(
        &self,
        space: &SpaceId,
        id: &str,
        update: PanelUpdate,
    ) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Update {
            space: space.clone(),
            id: id.to_owned(),
            update,
            hosts: None,
            reply,
        })
        .await
    }

    pub async fn remove_async(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Remove {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn close_async(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Close {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn pin_async(&self, space: &SpaceId, id: &str) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Pin {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn list_async(&self, space: &SpaceId) -> Result<PanelList, PanelApiError> {
        self.call_async(|reply| PanelCall::List {
            space: space.clone(),
            reply,
        })
        .await
    }

    pub async fn get_async(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Result<(PanelView, String), PanelApiError> {
        self.call_async(|reply| PanelCall::Get {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn status_async(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Result<PanelView, PanelApiError> {
        self.call_async(|reply| PanelCall::Status {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn render_status_async(
        &self,
        space: &SpaceId,
        id: &str,
    ) -> Result<Vec<ClientRender>, PanelApiError> {
        self.call_async(|reply| PanelCall::RenderStatus {
            space: space.clone(),
            id: id.to_owned(),
            reply,
        })
        .await
    }

    pub async fn layout_dropped_async(
        &self,
        space: &SpaceId,
    ) -> Result<Option<DroppedNotice>, PanelApiError> {
        self.call_async(|reply| PanelCall::LayoutDropped {
            space: space.clone(),
            reply,
        })
        .await
    }

    pub async fn emit_async(
        &self,
        space: &SpaceId,
        topic: &str,
        payload: &str,
        terminal: Option<TermId>,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.call_async(|reply| PanelCall::Emit {
            conn: None,
            space: space.clone(),
            source: CallSource {
                terminal,
                session: None,
            },
            topic: topic.to_owned(),
            payload: payload.to_owned(),
            reply,
        })
        .await
    }

    pub async fn list_topics_async(&self, space: &SpaceId) -> Result<TopicList, PanelApiError> {
        self.call_async(|reply| PanelCall::ListTopics {
            space: space.clone(),
            reply,
        })
        .await
    }
}

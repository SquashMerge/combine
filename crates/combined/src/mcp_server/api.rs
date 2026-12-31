//! The panel API as the tools call it.

use std::sync::{mpsc, Arc};

use combine_protocol::{DroppedNotice, PageHosts, PageTask, TermId};

use super::CancelKey;
use crate::core::{
    AgentItem, AskedPage, CallSource, ClientRender, EmitRefusal, EventPoll, EventStreamOpened,
    EventStreamRefusal, EventStreamSpec, EventType, Kind, ListedKind, PageDriveEnd, PanelApiError,
    PanelCreate, PanelList, PanelUpdate, PanelView, PluginEventTopics, PluginPanelStatus,
    RefreshRefusal, Refreshed, Responded, ResponsePhase, SelectedPanelStatus,
    SelectedStatusRefusal, SelectionContext, SelectionRefreshRefusal, StatusSelector,
    SubscribeRefusal, Subscribed, TopicList, TrackerCall, TrackerRefusal,
};
use crate::model::{EventCursor, KindRef, SpaceLayout};
use crate::ports::{
    BlockCheck, BlockReply, LoaderEngineError, LoaderRequest, LoaderRun, SourceCatalog, StreamMode,
};

/// One `respond` call, as the panel API takes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RespondArgs {
    pub panel: String,
    pub requests: Vec<u64>,
    pub phase: ResponsePhase,
    pub text: Option<String>,
    /// The caller's terminal, only when proven.
    pub by: Option<TermId>,
}

/// Why a `respond` call changed nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RespondError {
    Panel(PanelApiError),
    UnknownRequest(u64),
    RequestClosed(u64),
    NotSent(u64),
    ThreadFull,
}

/// One space's panel API as the tools call it. Each call blocks until the server loop answers.
pub trait PanelApi {
    fn create(&self, create: PanelCreate) -> Result<PanelView, PanelApiError>;
    /// [`PanelApi::create`], naming the terminal that asks when that is proven: the new panel's
    /// requests go to it.
    fn create_by(
        &self,
        create: PanelCreate,
        _creator: Option<TermId>,
    ) -> Result<PanelView, PanelApiError> {
        self.create(create)
    }
    /// Answers requests of a panel's thread.
    fn respond(&self, _args: RespondArgs) -> Result<Responded, RespondError> {
        Err(RespondError::Panel(PanelApiError::Stopped))
    }
    /// Adds, changes or removes a Tracker item of the space. `by` is the caller's terminal, only
    /// when proven. The outer error is the call failing, the inner one the tracker refusing it.
    fn tracker(
        &self,
        _by: Option<TermId>,
        _call: TrackerCall,
    ) -> Result<Result<AgentItem, TrackerRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// The space's Tracker items.
    fn tracker_list(&self, _by: Option<TermId>) -> Result<Vec<AgentItem>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// The space's layout.
    fn layout(&self) -> Result<SpaceLayout, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Whether a tile of the space's layout holds the panel. `LayoutLoading` before the layout's
    /// first read.
    fn is_placed(&self, _panel: &str) -> Result<bool, PanelApiError> {
        Ok(true)
    }
    fn update(&self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError>;
    /// [`PanelApi::update`] of a web panel with the sites it may reach.
    fn update_page(
        &self,
        _id: &str,
        _update: PanelUpdate,
        _hosts: PageHosts,
    ) -> Result<PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, id: &str) -> Result<PanelView, PanelApiError>;
    fn status(&self, id: &str) -> Result<PanelView, PanelApiError>;
    /// The panel and its source, both of one revision.
    fn content(&self, _id: &str) -> Result<(PanelView, String), PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Reads the file a file panel follows again. The receiver hears when that read has ended,
    /// and is closed at once when there is nothing to read.
    fn read_file(&self, _id: &str) -> mpsc::Receiver<()> {
        mpsc::channel().1
    }
    /// Asks a web page of the space for something, through an app. The answer comes later, and the
    /// receiver is closed at once by a server that has none.
    fn drive_page(&self, _page: AskedPage, _task: PageTask) -> mpsc::Receiver<PageDriveEnd> {
        mpsc::channel().1
    }
    /// Gives up what [`PanelApi::drive_page`] asked last.
    fn end_page_drive(&self) {}
    /// Checks one Mermaid block of a Markdown panel. An API with no diagram check hangs up.
    fn check_block(&self, _block: BlockCheck) -> BlockReply {
        mpsc::channel().1
    }
    /// A coherent status read, including revision, evaluation and selected run facts.
    fn selected_status(
        &self,
        id: &str,
        revision: Option<u64>,
        selector: StatusSelector,
    ) -> Result<SelectedPanelStatus, SelectedStatusRefusal> {
        let view = self.status(id).map_err(SelectedStatusRefusal::Api)?;
        if let Some(asked) = revision.filter(|asked| *asked > view.revision) {
            return Err(SelectedStatusRefusal::UnknownRevision {
                asked,
                current: view.revision,
            });
        }
        if selector != StatusSelector::Default {
            return Err(SelectedStatusRefusal::Api(PanelApiError::Stopped));
        }
        let scheduled = if view.file.body.renderer().is_none()
            && view.state != combine_protocol::PanelState::Removed
        {
            self.plugin_panels()
                .map_err(SelectedStatusRefusal::Api)?
                .into_iter()
                .find(|status| status.panel == id)
        } else {
            None
        };
        let renders = self.render_status(id).map_err(SelectedStatusRefusal::Api)?;
        Ok(SelectedPanelStatus {
            superseded: revision.is_some_and(|asked| asked < view.revision),
            view,
            scheduled,
            renders,
        })
    }
    fn list(&self) -> Result<PanelList, PanelApiError>;
    /// What each connected client last reported drawing of the panel, in connection order.
    fn render_status(&self, id: &str) -> Result<Vec<ClientRender>, PanelApiError>;
    /// The space's dropped-changes notice, `None` when nothing was dropped or no layout is held.
    fn layout_dropped(&self) -> Result<Option<DroppedNotice>, PanelApiError> {
        Ok(None)
    }
    /// Appends an agent event to the space's bus. The outer error is the call failing, the inner
    /// one the bus refusing the event.
    fn emit(
        &self,
        _topic: &str,
        _payload: &str,
        _source: &CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// The space's event topics.
    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Enrolls the live channel, not the request's pinned space, before its first modern call.
    fn enroll_events(&self) -> Result<(), PanelApiError> {
        Ok(())
    }
    /// The accepted plugin declarations in the request's pinned space.
    fn event_catalogue(&self) -> Result<PluginEventTopics, PanelApiError> {
        Ok(PluginEventTopics::default())
    }
    /// Checks a plugin name when invalid params preclude a read or an open.
    fn plugin_event_known(&self, _name: &str) -> Result<bool, PanelApiError> {
        Ok(false)
    }
    /// Reads the space's bus for an `events/poll`: its head, creating the bus when it has none,
    /// and the events after `after`.
    /// `None` means the plugin topic is absent. The schema and read are from the same turn.
    fn poll_events(
        &self,
        _event_type: &EventType,
        _after: Option<EventCursor>,
    ) -> Result<Option<EventPoll>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Hands the server loop an `events/stream` to open on the space, keyed by its request id.
    /// The outer error is the call failing, the inner one the loop refusing the stream. From
    /// then on the loop writes the stream's notifications.
    fn open_event_stream(
        &self,
        _key: CancelKey,
        _id_text: &str,
        _spec: EventStreamSpec,
    ) -> Result<Result<EventStreamOpened, EventStreamRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Subscribes `source` to the space's events, replacing any subscription it has: an OpenCode
    /// session to its own inbox; any other caller's terminal, to the inbox of its session when
    /// the terminal's agent has one, else as prompts typed into it. The outer error is the call
    /// failing, the inner one delivery refusing the subscription.
    fn subscribe(
        &self,
        _source: &CallSource,
        _patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Ends the subscription of `source`, whichever channel made it: whether there was one.
    fn unsubscribe(&self, _source: &CallSource) -> Result<bool, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// What the run scheduler knows of the space's plugin panels, by ID.
    fn plugin_panels(&self) -> Result<Vec<PluginPanelStatus>, PanelApiError> {
        Ok(Vec::new())
    }
    /// The kinds the space can fill: the built-in kinds, then the kinds of the plugins it can place.
    fn list_kinds(&self) -> Result<Vec<ListedKind>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// `reference` as a panel type naming it would fill it in the space. The outer error is the
    /// call failing, the inner one why the reference doesn't resolve.
    fn space_kind(&self, _reference: &KindRef) -> Result<Result<Arc<Kind>, String>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Asks the scheduler to run the plugin panel's loader now, ahead of interval refreshes.
    fn refresh(&self, panel: &str) -> Result<Refreshed, RefreshRefusal> {
        Err(RefreshRefusal::Api(PanelApiError::UnknownPanel {
            id: panel.to_owned(),
        }))
    }
    fn refresh_selected(
        &self,
        panel: &str,
        input: Option<SelectionContext>,
    ) -> Result<Refreshed, SelectionRefreshRefusal> {
        if input.is_some() {
            return Err(SelectionRefreshRefusal::Input(
                crate::core::SelectionReadRefusal::InvalidInput,
            ));
        }
        self.refresh(panel)
            .map_err(SelectionRefreshRefusal::Evaluation)
    }
    /// Runs one loader in the loader engine and waits for it; makes no panel.
    fn run_loader(&self, _request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this panel API runs no loader engine".to_owned(),
        ))
    }
    /// Maps sample lines through a loader's `onLines`, as a stream's batch would be, and waits
    /// for it; `texts` are the lines' text, read now, for a stream of this `mode`.
    fn run_lines(
        &self,
        _request: LoaderRequest,
        _texts: &[String],
        _mode: StreamMode,
    ) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this panel API runs no loader engine".to_owned(),
        ))
    }
    /// The CLI allowlist and stored MCP server metadata. An API with no catalog lists neither.
    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

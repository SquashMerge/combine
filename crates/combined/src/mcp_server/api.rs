//! The panel API as the tools call it.

use combine_protocol::{DroppedNotice, TermId};

use super::CancelKey;
use crate::core::{
    ClientRender, EmitRefusal, EventPoll, EventStreamOpened, EventStreamRefusal, EventStreamSpec,
    PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView, PluginPanelStatus,
    RefreshRefusal, Refreshed, SubscribeRefusal, Subscribed, TopicList,
};
use crate::model::EventCursor;
use crate::ports::{LoaderEngineError, LoaderRequest, LoaderRun, SourceCatalog};

/// One space's panel API as the tools call it. Each call blocks until the server loop answers.
pub trait PanelApi {
    fn create(&self, create: PanelCreate) -> Result<PanelView, PanelApiError>;
    fn update(&self, id: &str, update: PanelUpdate) -> Result<PanelView, PanelApiError>;
    fn remove(&self, id: &str) -> Result<PanelView, PanelApiError>;
    fn status(&self, id: &str) -> Result<PanelView, PanelApiError>;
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
        _terminal: Option<&TermId>,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// The space's event topics.
    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Reads the space's bus for an `events/poll`: its head, creating the bus when it has none,
    /// and the events after `after`.
    fn poll_events(&self, _after: Option<EventCursor>) -> Result<EventPoll, PanelApiError> {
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
    /// Subscribes `terminal` to the space's events as prompts typed into it, replacing any
    /// subscription it has. The outer error is the call failing, the inner one delivery
    /// refusing the subscription.
    fn subscribe(
        &self,
        _terminal: &TermId,
        _patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// Ends the subscription of `terminal`, whichever channel made it: whether there was one.
    fn unsubscribe(&self, _terminal: &TermId) -> Result<bool, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    /// What the run scheduler knows of the space's plugin panels, by ID.
    fn plugin_panels(&self) -> Result<Vec<PluginPanelStatus>, PanelApiError> {
        Ok(Vec::new())
    }
    /// Asks the scheduler to run the plugin panel's loader now, ahead of interval refreshes.
    fn refresh(&self, panel: &str) -> Result<Refreshed, RefreshRefusal> {
        Err(RefreshRefusal::Api(PanelApiError::UnknownPanel {
            id: panel.to_owned(),
        }))
    }
    /// Runs one loader in the loader engine and waits for it; makes no panel.
    fn run_loader(&self, _request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this panel API runs no loader engine".to_owned(),
        ))
    }
    /// Maps sample lines through a loader's `onLines`, as a stream's batch would be, and waits
    /// for it; `texts` are the lines' text, read now.
    fn run_lines(
        &self,
        _request: LoaderRequest,
        _texts: &[String],
    ) -> Result<LoaderRun, LoaderEngineError> {
        Err(LoaderEngineError::Unavailable(
            "this panel API runs no loader engine".to_owned(),
        ))
    }
    /// The CLI sources a loader may call; an API with none lists none.
    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }
}

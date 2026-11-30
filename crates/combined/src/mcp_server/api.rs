//! The panel API as the tools call it.

use combine_protocol::{DroppedNotice, TermId};

use crate::core::{
    ClientRender, EmitRefusal, PanelApiError, PanelCreate, PanelList, PanelUpdate, PanelView,
    TopicList,
};
use crate::model::EventCursor;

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
}

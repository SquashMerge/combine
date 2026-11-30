//! Plain data shared by core, ports and adapters. No I/O.

mod agent;
mod content_hash;
mod events;
mod layout;
mod panel;
mod space;
mod terminal;
mod time;

pub use agent::{
    cut_json, json_len, AgentKind, AgentState, AgentStatus, APP_MAX_BYTES, MSG_MAX_BYTES,
    STATUS_TITLE_MAX_BYTES, TERMINAL_TITLE_MAX_BYTES, WORD_MAX_BYTES,
};
pub use content_hash::ContentHash;
pub use events::{BusEvent, EventCursor, EventSource, Provenance};
pub use layout::{
    InvalidId, LayoutRevision, PanelId, SpaceLayout, Split, SplitDir, SplitNode, Tile, TileId,
    ACTIVE_TERMINAL_TAB,
};
pub use panel::{Lifetime, ViewPanelFile};
pub use space::{RootKind, Space, SpaceId};
pub use terminal::{SpawnSpec, TermEvent, TermInfo, TermState};
pub use time::Millis;

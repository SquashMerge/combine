//! Plain data shared by core, ports and adapters. No I/O.

mod agent;
mod cli_settings;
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
pub use cli_settings::{
    parse_host_settings, ArgWord, CliEntry, EntryState, HostSettings, OutputFormat, SettingsError,
    SettingsErrorKind, Slot, SlotPattern, CLI_ARGS_MAX_BYTES, CLI_ARGS_WORDS_MAX, CLI_ENTRIES_MAX,
    CLI_ENV_MAX, CLI_ENV_NAME_MAX_BYTES, CLI_ONE_OF_MAX, CLI_PATTERN_MAX_BYTES, CLI_SLOTS_MAX,
    CLI_TIMEOUT_MAX_MS, CLI_TTL_DEFAULT_MS, CLI_TTL_MAX_MS, CLI_WORD_MAX_BYTES, SETTINGS_MAX_BYTES,
    SETTINGS_VERSION,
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

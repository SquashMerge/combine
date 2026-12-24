//! The on-disk shape of a client state file, version 1.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const VERSION: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientStateFile {
    pub version: u32,
    pub last_space: Option<LastSpace>,
    pub spaces: BTreeMap<String, ClientSpaceState>,
    /// The user's order of this host's spaces in the rail, by space ID (#290). Stored and
    /// returned, never read; left out while empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub space_order: Vec<String>,
    /// The host's rail section is collapsed (#290); left out while false.
    #[serde(default, skip_serializing_if = "is_false")]
    pub collapsed: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for ClientStateFile {
    fn default() -> Self {
        ClientStateFile {
            version: VERSION,
            last_space: None,
            spaces: BTreeMap::new(),
            space_order: Vec::new(),
            collapsed: false,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LastSpace {
    pub space_id: String,
    pub selected_at_ms: u64,
}

/// What the client remembers about one space.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredSpaceState")]
pub struct ClientSpaceState {
    pub space_id: String,
    pub focused_tile: Option<String>,
    pub active_terminal: Option<String>,
    pub active_tabs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selection_state: BTreeMap<String, Value>,
    /// Per panel, the client's view state by key (`table`: a records table's view state, #267).
    /// Stored and returned, never read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub view_state: BTreeMap<String, BTreeMap<String, Value>>,
    /// The layout tab shown (#289); left out while the layout has one tab. Stored and returned,
    /// never read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_tab: Option<String>,
    /// The focused tile of each layout tab but the shown one, whose focus is `focused_tile`.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tab_focus: BTreeMap<String, String>,
}

/// Only the retired field is tolerated. Its value is skipped, not interpreted or retained.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct StoredSpaceState {
    space_id: String,
    focused_tile: Option<String>,
    active_terminal: Option<String>,
    active_tabs: BTreeMap<String, String>,
    #[serde(default, rename = "group_state")]
    _retired: serde::de::IgnoredAny,
    #[serde(default)]
    selection_state: BTreeMap<String, Value>,
    #[serde(default)]
    view_state: BTreeMap<String, BTreeMap<String, Value>>,
    #[serde(default)]
    shown_tab: Option<String>,
    #[serde(default)]
    tab_focus: BTreeMap<String, String>,
}

impl From<StoredSpaceState> for ClientSpaceState {
    fn from(state: StoredSpaceState) -> Self {
        Self {
            space_id: state.space_id,
            focused_tile: state.focused_tile,
            active_terminal: state.active_terminal,
            active_tabs: state.active_tabs,
            selection_state: state.selection_state,
            view_state: state.view_state,
            shown_tab: state.shown_tab,
            tab_focus: state.tab_focus,
        }
    }
}

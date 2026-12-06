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

/// What the client remembers about one space. `group_state` is opaque: stored and returned, never read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ClientSpaceState {
    pub space_id: String,
    pub focused_tile: Option<String>,
    pub active_terminal: Option<String>,
    pub active_tabs: BTreeMap<String, String>,
    pub group_state: Value,
    /// Per panel, the client's view state by key (`table`: a records table's view state, #267).
    /// Stored and returned, never read.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub view_state: BTreeMap<String, BTreeMap<String, Value>>,
}

//! Tauri commands for the per-client state files. The DTOs carry `selected_at_ms` as a `DecimalU64`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tauri::State;

use crate::hosts::model::DecimalU64;
use crate::state::model::{ClientSpaceState, ClientStateFile, LastSpace};
use crate::state::popups::{Popup, PopupBox, PopupBoxes};
use crate::state::service::{ClientStateView, ClientStates};

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClientStateDto {
    pub version: u32,
    pub last_space: Option<LastSpaceDto>,
    pub spaces: BTreeMap<String, ClientSpaceStateDto>,
    /// The user's order of the host's spaces in the rail; left out while empty.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub space_order: Vec<String>,
    /// The host's rail section is collapsed; left out while false.
    #[serde(skip_serializing_if = "is_false")]
    pub collapsed: bool,
    pub error: Option<String>,
}

fn is_false(value: &bool) -> bool {
    !*value
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LastSpaceDto {
    pub space_id: String,
    pub selected_at_ms: DecimalU64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientSpaceStateDto {
    pub space_id: String,
    pub focused_tile: Option<String>,
    pub active_terminal: Option<String>,
    pub active_tabs: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub selection_state: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub view_state: BTreeMap<String, BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shown_tab: Option<String>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub tab_focus: BTreeMap<String, String>,
}

impl From<ClientSpaceState> for ClientSpaceStateDto {
    fn from(s: ClientSpaceState) -> Self {
        ClientSpaceStateDto {
            space_id: s.space_id,
            focused_tile: s.focused_tile,
            active_terminal: s.active_terminal,
            active_tabs: s.active_tabs,
            selection_state: s
                .selection_state
                .into_iter()
                .map(|(key, value)| {
                    (
                        key,
                        serde_json::to_string(&value).expect("a JSON value serializes"),
                    )
                })
                .collect(),
            view_state: s.view_state,
            shown_tab: s.shown_tab,
            tab_focus: s.tab_focus,
        }
    }
}

impl TryFrom<ClientSpaceStateDto> for ClientSpaceState {
    type Error = serde_json::Error;

    fn try_from(s: ClientSpaceStateDto) -> Result<Self, Self::Error> {
        Ok(ClientSpaceState {
            space_id: s.space_id,
            focused_tile: s.focused_tile,
            active_terminal: s.active_terminal,
            active_tabs: s.active_tabs,
            selection_state: s
                .selection_state
                .into_iter()
                .map(|(key, text)| serde_json::from_str(&text).map(|value| (key, value)))
                .collect::<Result<_, _>>()?,
            view_state: s.view_state,
            shown_tab: s.shown_tab,
            tab_focus: s.tab_focus,
        })
    }
}

impl From<ClientStateView> for ClientStateDto {
    fn from(view: ClientStateView) -> Self {
        let ClientStateFile {
            version,
            last_space,
            spaces,
            space_order,
            collapsed,
        } = view.file;
        ClientStateDto {
            version,
            last_space: last_space.map(|l| LastSpaceDto {
                space_id: l.space_id,
                selected_at_ms: DecimalU64(l.selected_at_ms),
            }),
            spaces: spaces.into_iter().map(|(k, v)| (k, v.into())).collect(),
            space_order,
            collapsed,
            error: view.error,
        }
    }
}

/// The saved state for a host: defaults, plus the error to show, when its file is invalid.
#[tauri::command]
pub fn client_state(
    states: State<'_, ClientStates>,
    host_id: String,
) -> Result<ClientStateDto, String> {
    states
        .client_state(&host_id)
        .map(ClientStateDto::from)
        .map_err(|err| err.to_string())
}

/// Stores one space's state under its path. The write is not debounced.
#[tauri::command]
pub fn set_client_space_state(
    states: State<'_, ClientStates>,
    host_id: String,
    path: String,
    state: ClientSpaceStateDto,
) -> Result<(), String> {
    replace_space(&states, &host_id, &path, state)
}

fn replace_space(
    states: &ClientStates,
    host_id: &str,
    path: &str,
    state: ClientSpaceStateDto,
) -> Result<(), String> {
    let state = state
        .try_into()
        .map_err(|err: serde_json::Error| err.to_string())?;
    states
        .set_space_state(host_id, path, state)
        .map_err(|err| err.to_string())
}

/// Records which space the user selected last, and when.
#[tauri::command]
pub fn set_last_space(
    states: State<'_, ClientStates>,
    host_id: String,
    space_id: String,
    selected_at_ms: DecimalU64,
) -> Result<(), String> {
    states
        .set_last_space(
            &host_id,
            LastSpace {
                space_id,
                selected_at_ms: selected_at_ms.0,
            },
        )
        .map_err(|err| err.to_string())
}

/// Stores the user's order of the host's spaces in the rail, by space ID; an empty order
/// clears it.
#[tauri::command]
pub fn set_space_order(
    states: State<'_, ClientStates>,
    host_id: String,
    space_order: Vec<String>,
) -> Result<(), String> {
    states
        .set_space_order(&host_id, space_order)
        .map_err(|err| err.to_string())
}

/// Records whether the host's rail section is collapsed.
#[tauri::command]
pub fn set_host_collapsed(
    states: State<'_, ClientStates>,
    host_id: String,
    collapsed: bool,
) -> Result<(), String> {
    states
        .set_collapsed(&host_id, collapsed)
        .map_err(|err| err.to_string())
}

/// Where the user left the app's popups; a popup that was never moved is left out.
#[tauri::command]
pub fn popup_boxes(boxes: State<'_, PopupBoxes>) -> BTreeMap<Popup, PopupBox> {
    boxes.load()
}

/// Stores where the user left one popup, or forgets it when `place` is null.
#[tauri::command]
pub fn set_popup_box(
    boxes: State<'_, PopupBoxes>,
    popup: Popup,
    place: Option<PopupBox>,
) -> Result<(), String> {
    boxes
        .set(popup, place)
        .map_err(|err| format!("could not write the popups' places: {err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn complete_dto_replacement_clears_omitted_selection_and_reopens_atomically() {
        use combined::testing::ShortTempDir;
        const ID_A: &str = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
        let dir = ShortTempDir::new();
        let states = ClientStates::new(dir.path().to_owned());
        let value = r#"{"id":18446744073709551615,"negative":-0.0,"nested":{"a":[1.0,true,null]}}"#;
        let mut dto: ClientSpaceStateDto = serde_json::from_value(serde_json::json!({
            "spaceId": "s", "focusedTile": "tile", "activeTerminal": "terminal",
            "activeTabs": {"tile":"panel"}, "selectionState": {"selected_issue": value},
            "viewState": {"panel": {"table": {"version":1}}}
        }))
        .unwrap();
        replace_space(&states, ID_A, "/work", dto.clone()).unwrap();
        let saved = ClientStateDto::from(
            ClientStates::new(dir.path().to_owned())
                .client_state(ID_A)
                .unwrap(),
        );
        assert_eq!(
            saved.spaces["/work"].selection_state["selected_issue"],
            value
        );
        dto.selection_state
            .insert("selected_pr".into(), "{bad".into());
        assert!(replace_space(&states, ID_A, "/work", dto.clone()).is_err());
        assert_eq!(
            ClientStateDto::from(states.client_state(ID_A).unwrap()),
            saved
        );
        let mut replacement = serde_json::to_value(dto).unwrap();
        replacement
            .as_object_mut()
            .unwrap()
            .remove("selectionState");
        replacement["activeTerminal"] = serde_json::json!("new-terminal");
        let dto = serde_json::from_value(replacement).unwrap();
        replace_space(&states, ID_A, "/work", dto).unwrap();
        let reopened = ClientStateDto::from(
            ClientStates::new(dir.path().to_owned())
                .client_state(ID_A)
                .unwrap(),
        );
        let state = &reopened.spaces["/work"];
        assert!(
            state.selection_state.is_empty(),
            "omission replaces rather than merges"
        );
        assert_eq!(state.active_terminal.as_deref(), Some("new-terminal"));
        assert_eq!(state.focused_tile.as_deref(), Some("tile"));
        assert_eq!(state.active_tabs["tile"], "panel");
        assert_eq!(
            state.view_state["panel"]["table"],
            serde_json::json!({"version":1})
        );
        let json = serde_json::to_value(state).unwrap();
        assert!(json.get("selectionState").is_none());
        assert!(json.get("groupState").is_none());
    }

    #[test]
    fn popup_places_cross_as_the_webview_reads_and_sends_them() {
        let fixture = |name: &str| -> Value {
            let path = format!("{}/../web/test/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
            serde_json::from_str(&std::fs::read_to_string(path).expect("fixture is readable"))
                .expect("fixture is JSON")
        };
        let places = fixture("popup-boxes.json");
        let read: BTreeMap<Popup, PopupBox> =
            serde_json::from_value(places.clone()).expect("reads");
        assert_eq!(read.len(), 2);
        assert_eq!(serde_json::to_value(read).expect("serialize"), places);
        let commands = &fixture("ipc-contract.json")["commands"];
        assert_eq!(commands["popupBoxes"], "popup_boxes");
        assert_eq!(commands["setPopupBox"], "set_popup_box");
    }

    #[test]
    fn dto_matches_fixture() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/client-state.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        let fixture: Value = serde_json::from_str(&text).expect("fixture is JSON");
        let dto = ClientStateDto {
            version: 1,
            last_space: Some(LastSpaceDto {
                space_id: "space-1".to_string(),
                selected_at_ms: DecimalU64(18_446_744_073_709_551_615),
            }),
            spaces: BTreeMap::from([(
                "/work/a".to_string(),
                ClientSpaceStateDto {
                    space_id: "space-1".to_string(),
                    focused_tile: Some("t1".to_string()),
                    active_terminal: Some("7".to_string()),
                    active_tabs: BTreeMap::from([("t1".to_string(), "p2".to_string())]),
                    selection_state: BTreeMap::new(),
                    view_state: BTreeMap::new(),
                    shown_tab: None,
                    tab_focus: BTreeMap::new(),
                },
            )]),
            space_order: Vec::new(),
            collapsed: false,
            error: None,
        };
        assert_eq!(serde_json::to_value(&dto).expect("serialize"), fixture);
    }

    fn view_state_fixture() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/client-state-view-state.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    fn table_view() -> Value {
        serde_json::json!({
            "version": 1,
            "hidden": ["assignees"],
            "widths": { "title": 320 },
            "filters": { "state": { "values": ["Open"] } }
        })
    }

    fn panel_view() -> Value {
        serde_json::json!({
            "version": 1,
            "kind": "k1",
            "sites": {
                "/children/0": {
                    "sort": { "id": "view-column-1", "descending": true },
                    "query": "bug",
                    "place": { "key": "\"ISS-41\"", "index": 40, "offset": -10, "left": 120 }
                }
            }
        })
    }

    #[test]
    fn dto_with_view_state_matches_fixture() {
        let fixture = view_state_fixture();
        let space = ClientSpaceStateDto {
            space_id: "space-1".to_string(),
            focused_tile: Some("t1".to_string()),
            active_terminal: Some("7".to_string()),
            active_tabs: BTreeMap::from([("t1".to_string(), "p2".to_string())]),
            selection_state: BTreeMap::new(),
            view_state: BTreeMap::from([(
                "p1".to_string(),
                BTreeMap::from([
                    ("table".to_string(), table_view()),
                    ("view".to_string(), panel_view()),
                ]),
            )]),
            shown_tab: None,
            tab_focus: BTreeMap::new(),
        };
        let dto = ClientStateDto {
            version: 1,
            last_space: Some(LastSpaceDto {
                space_id: "space-1".to_string(),
                selected_at_ms: DecimalU64(18_446_744_073_709_551_615),
            }),
            spaces: BTreeMap::from([("/work/a".to_string(), space)]),
            space_order: Vec::new(),
            collapsed: false,
            error: None,
        };
        assert_eq!(serde_json::to_value(&dto).expect("serialize"), fixture);
    }

    #[test]
    fn a_dto_without_view_state_reads_as_empty() {
        let fixture = view_state_fixture();
        let mut space = fixture["spaces"]["/work/a"].clone();
        let with: ClientSpaceStateDto = serde_json::from_value(space.clone()).expect("reads");
        assert_eq!(with.view_state.len(), 1);
        space.as_object_mut().expect("object").remove("viewState");
        let without: ClientSpaceStateDto = serde_json::from_value(space).expect("reads");
        assert!(without.view_state.is_empty());
        let state: ClientSpaceState = without.try_into().expect("valid selection text");
        assert!(state.view_state.is_empty());
    }

    #[test]
    fn the_layout_tab_fields_cross_the_dto_both_ways_and_are_left_out_while_empty() {
        let json = serde_json::json!({
            "spaceId": "s", "focusedTile": "r1", "activeTerminal": null, "activeTabs": {},
            "shownTab": "lt-1", "tabFocus": {"main": "t2"}
        });
        let dto: ClientSpaceStateDto = serde_json::from_value(json.clone()).expect("reads");
        let state: ClientSpaceState = dto.try_into().expect("valid selection text");
        assert_eq!(state.shown_tab.as_deref(), Some("lt-1"));
        assert_eq!(state.tab_focus["main"], "t2");
        assert_eq!(
            serde_json::to_value(ClientSpaceStateDto::from(state.clone())).expect("serialize"),
            json
        );
        let bare = ClientSpaceState {
            shown_tab: None,
            tab_focus: BTreeMap::new(),
            ..state
        };
        let written = serde_json::to_value(ClientSpaceStateDto::from(bare)).expect("serialize");
        assert!(written.get("shownTab").is_none(), "{written}");
        assert!(written.get("tabFocus").is_none(), "{written}");
    }

    fn rail_fixture() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/client-state-rail.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn dto_with_the_rail_fields_matches_fixture() {
        let dto = ClientStateDto::from(ClientStateView {
            file: ClientStateFile {
                version: 1,
                last_space: None,
                spaces: BTreeMap::new(),
                space_order: vec!["/work/b".to_string(), "/work/a".to_string()],
                collapsed: true,
            },
            error: None,
        });
        assert_eq!(
            serde_json::to_value(&dto).expect("serialize"),
            rail_fixture()
        );
    }

    #[test]
    fn a_file_without_the_rail_fields_gives_a_dto_without_them() {
        let dto = ClientStateDto::from(ClientStateView {
            file: ClientStateFile::default(),
            error: None,
        });
        let json = serde_json::to_value(&dto).expect("serialize");
        let object = json.as_object().expect("object");
        assert!(!object.contains_key("spaceOrder"), "{json}");
        assert!(!object.contains_key("collapsed"), "{json}");
    }
}

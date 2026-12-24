//! Layout files: parsing, validation, encoding and the typed ops that change a layout. No I/O.
//!
//! A pending change is a list of [`LayoutOp`]s. Besides the new layout, applying them reports
//! which [`FieldPath`]s they touched, in the coordinates of the file as last read from disk, so
//! the layout sync can tell whether an outside edit overlaps them.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde_json::{Map, Number, Value};

use crate::model::{
    InvalidId, LayoutTab, LayoutTabId, PanelId, SpaceLayout, Split, SplitDir, SplitNode, Tile,
    TileId,
};

/// The largest encoded layout the daemon accepts or writes.
pub const LAYOUT_MAX_BYTES: usize = 256 * 1024;
/// The most nodes on one path from the root to a tile.
pub const LAYOUT_MAX_DEPTH: usize = 64;
/// The most tabs a layout holds.
pub const LAYOUT_MAX_TABS: usize = 16;
/// The longest name of a layout tab.
pub const LAYOUT_TAB_NAME_MAX_BYTES: usize = 64;
/// A file with a `root`: the one tab `main`, without a name.
const SINGLE_TAB_VERSION: u32 = 1;
/// A file with a list of `tabs`.
const TABBED_VERSION: u32 = 2;

/// Why a layout, or a change to it, was refused. The text is shown to the user.
#[derive(Debug, Clone, PartialEq)]
pub enum LayoutError {
    Malformed(String),
    MissingVersion,
    UnsupportedVersion(u64),
    TooLarge(usize),
    TooDeep,
    InvalidId(InvalidId),
    RatioOutOfRange(f64),
    DuplicateTile(TileId),
    DuplicatePanel(PanelId),
    ActiveNotInPanels(TileId),
    EmptyTileHasActive(TileId),
    Encode(String),
    UnknownTile(TileId),
    UnknownPanel(PanelId),
    UnknownSplit,
    PanelNotInTile(TileId, PanelId),
    TileIdInUse(TileId),
    CannotCloseRoot,
    PanelInLayout(PanelId),
    NoTabs,
    TooManyTabs(usize),
    DuplicateTab(LayoutTabId),
    UnknownTab(LayoutTabId),
    TabIdInUse(LayoutTabId),
    InvalidTabName,
    CannotCloseLastTab,
}

impl fmt::Display for LayoutError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LayoutError::Malformed(why) => write!(f, "the layout is malformed: {why}"),
            LayoutError::MissingVersion => write!(f, "the layout has no version"),
            LayoutError::UnsupportedVersion(version) => {
                write!(
                    f,
                    "layout version {version} isn't supported (expected {SINGLE_TAB_VERSION} or \
                     {TABBED_VERSION})"
                )
            }
            LayoutError::TooLarge(bytes) => {
                write!(
                    f,
                    "the layout is {bytes} bytes; the limit is {LAYOUT_MAX_BYTES}"
                )
            }
            LayoutError::TooDeep => {
                write!(
                    f,
                    "the layout nests more than {LAYOUT_MAX_DEPTH} levels deep"
                )
            }
            LayoutError::InvalidId(why) => write!(f, "invalid ID: {why}"),
            LayoutError::RatioOutOfRange(ratio) => {
                write!(
                    f,
                    "split ratio {ratio} must be greater than 0 and less than 1"
                )
            }
            LayoutError::DuplicateTile(id) => write!(f, "tile {} appears twice", id.as_str()),
            LayoutError::DuplicatePanel(id) => write!(f, "panel {} appears twice", id.as_str()),
            LayoutError::ActiveNotInPanels(id) => {
                write!(
                    f,
                    "tile {} has an active panel that isn't one of its panels",
                    id.as_str()
                )
            }
            LayoutError::EmptyTileHasActive(id) => {
                write!(
                    f,
                    "tile {} has no panels but has an active panel",
                    id.as_str()
                )
            }
            LayoutError::Encode(why) => write!(f, "can't encode the layout: {why}"),
            LayoutError::UnknownTile(id) => write!(f, "there is no tile {}", id.as_str()),
            LayoutError::UnknownPanel(id) => {
                write!(f, "there is no panel {} in the layout", id.as_str())
            }
            LayoutError::UnknownSplit => write!(f, "there is no split with those tiles"),
            LayoutError::PanelNotInTile(tile, panel) => {
                write!(
                    f,
                    "panel {} isn't in tile {}",
                    panel.as_str(),
                    tile.as_str()
                )
            }
            LayoutError::TileIdInUse(id) => write!(f, "tile {} already exists", id.as_str()),
            LayoutError::CannotCloseRoot => write!(f, "the only tile can't be closed"),
            LayoutError::PanelInLayout(id) => {
                write!(f, "panel {} is already in the layout", id.as_str())
            }
            LayoutError::NoTabs => write!(f, "the layout has no tabs"),
            LayoutError::TooManyTabs(count) => {
                write!(
                    f,
                    "the layout has {count} tabs; the limit is {LAYOUT_MAX_TABS}"
                )
            }
            LayoutError::DuplicateTab(id) => write!(f, "tab {} appears twice", id.as_str()),
            LayoutError::UnknownTab(id) => write!(f, "there is no tab {}", id.as_str()),
            LayoutError::TabIdInUse(id) => write!(f, "tab {} already exists", id.as_str()),
            LayoutError::InvalidTabName => write!(
                f,
                "a tab's name must be 1 to {LAYOUT_TAB_NAME_MAX_BYTES} bytes on one line"
            ),
            LayoutError::CannotCloseLastTab => write!(f, "the only tab can't be closed"),
        }
    }
}

impl std::error::Error for LayoutError {}

impl From<InvalidId> for LayoutError {
    fn from(why: InvalidId) -> LayoutError {
        LayoutError::InvalidId(why)
    }
}

/// A new layout with one tab of a single tile holding the follow-active tab, used until the
/// first change is accepted.
pub fn default_layout() -> SpaceLayout {
    SpaceLayout {
        tabs: vec![new_tab(LayoutTabId::main(), TileId::main())],
        extra: Map::new(),
    }
}

/// An unnamed tab of one tile holding the follow-active tab.
fn new_tab(id: LayoutTabId, tile: TileId) -> LayoutTab {
    LayoutTab {
        id,
        name: None,
        root: SplitNode::Tile(Tile {
            id: tile,
            panels: vec![PanelId::active_terminal()],
            active: Some(PanelId::active_terminal()),
            extra: Map::new(),
        }),
        extra: Map::new(),
    }
}

/// Reads the structure of a layout. Unknown keys go to `extra`.
/// Whether the layout is acceptable beyond its shape is [`validate_layout`]'s question.
pub fn parse_layout(value: &Value) -> Result<SpaceLayout, LayoutError> {
    let object = value
        .as_object()
        .ok_or_else(|| LayoutError::Malformed("the top level must be an object".to_string()))?;
    let version = match object.get("version") {
        None => return Err(LayoutError::MissingVersion),
        Some(version) => version
            .as_u64()
            .ok_or_else(|| LayoutError::Malformed("version must be a whole number".to_string()))?,
    };
    let mut extra = object.clone();
    extra.remove("version");
    let tabs = if version == u64::from(SINGLE_TAB_VERSION) {
        let root = extra
            .remove("root")
            .ok_or_else(|| LayoutError::Malformed("root is missing".to_string()))?;
        vec![LayoutTab {
            id: LayoutTabId::main(),
            name: None,
            root: parse_node(&root, 1)?,
            extra: Map::new(),
        }]
    } else if version == u64::from(TABBED_VERSION) {
        match extra.remove("tabs") {
            Some(Value::Array(tabs)) => tabs.iter().map(parse_tab).collect::<Result<_, _>>()?,
            _ => return Err(LayoutError::Malformed("tabs must be a list".to_string())),
        }
    } else {
        return Err(LayoutError::UnsupportedVersion(version));
    };
    Ok(SpaceLayout { tabs, extra })
}

fn parse_tab(value: &Value) -> Result<LayoutTab, LayoutError> {
    let mut extra = value
        .as_object()
        .ok_or_else(|| LayoutError::Malformed("a tab must be an object".to_string()))?
        .clone();
    let id = match extra.remove("id") {
        Some(Value::String(id)) => LayoutTabId::new(id)?,
        _ => {
            return Err(LayoutError::Malformed(
                "a tab's id must be a string".to_string(),
            ))
        }
    };
    let name = match extra.remove("name") {
        None | Some(Value::Null) => None,
        Some(Value::String(name)) => Some(name),
        Some(_) => {
            return Err(LayoutError::Malformed(
                "a tab's name must be a string".to_string(),
            ))
        }
    };
    let root = extra
        .remove("root")
        .ok_or_else(|| LayoutError::Malformed("a tab is missing root".to_string()))?;
    Ok(LayoutTab {
        id,
        name,
        root: parse_node(&root, 1)?,
        extra,
    })
}

fn parse_node(value: &Value, depth: usize) -> Result<SplitNode, LayoutError> {
    if depth > LAYOUT_MAX_DEPTH {
        return Err(LayoutError::TooDeep);
    }
    let object = value
        .as_object()
        .ok_or_else(|| LayoutError::Malformed("a node must be an object".to_string()))?;
    let mut extra = object.clone();
    extra.remove("type");
    match object.get("type").and_then(Value::as_str) {
        Some("split") => {
            for known in ["dir", "ratio", "a", "b"] {
                extra.remove(known);
            }
            let dir = match object.get("dir").and_then(Value::as_str) {
                Some("h") => SplitDir::H,
                Some("v") => SplitDir::V,
                _ => {
                    return Err(LayoutError::Malformed(
                        "a split's dir must be \"h\" or \"v\"".to_string(),
                    ))
                }
            };
            let ratio = object.get("ratio").and_then(Value::as_f64).ok_or_else(|| {
                LayoutError::Malformed("a split's ratio must be a number".to_string())
            })?;
            let child = |key: &str| -> Result<Box<SplitNode>, LayoutError> {
                let child = object
                    .get(key)
                    .ok_or_else(|| LayoutError::Malformed(format!("a split is missing {key}")))?;
                Ok(Box::new(parse_node(child, depth + 1)?))
            };
            Ok(SplitNode::Split(Split {
                dir,
                ratio,
                a: child("a")?,
                b: child("b")?,
                extra,
            }))
        }
        Some("tile") => {
            for known in ["id", "panels", "active"] {
                extra.remove(known);
            }
            let id = object.get("id").and_then(Value::as_str).ok_or_else(|| {
                LayoutError::Malformed("a tile's id must be a string".to_string())
            })?;
            let panels = object
                .get("panels")
                .and_then(Value::as_array)
                .ok_or_else(|| {
                    LayoutError::Malformed("a tile's panels must be a list".to_string())
                })?
                .iter()
                .map(|panel| {
                    let text = panel.as_str().ok_or_else(|| {
                        LayoutError::Malformed("a panel ID must be a string".to_string())
                    })?;
                    Ok(PanelId::new(text)?)
                })
                .collect::<Result<Vec<_>, LayoutError>>()?;
            let active = match object.get("active") {
                None | Some(Value::Null) => None,
                Some(Value::String(text)) => Some(PanelId::new(text.as_str())?),
                Some(_) => {
                    return Err(LayoutError::Malformed(
                        "a tile's active must be a panel ID or null".to_string(),
                    ))
                }
            };
            Ok(SplitNode::Tile(Tile {
                id: TileId::new(id)?,
                panels,
                active,
                extra,
            }))
        }
        _ => Err(LayoutError::Malformed(
            "a node's type must be \"split\" or \"tile\"".to_string(),
        )),
    }
}

/// Checks everything the daemon requires of a layout: 1 to [`LAYOUT_MAX_TABS`] tabs with unique
/// IDs and valid names, at most [`LAYOUT_MAX_BYTES`] encoded, at most [`LAYOUT_MAX_DEPTH`] deep,
/// finite ratios strictly between 0 and 1, tile IDs unique across all tabs, a data panel in one
/// tile of one tab, a terminal tab at most once per layout tab, and an active panel that matches
/// each tile's panels.
pub fn validate_layout(layout: &SpaceLayout) -> Result<(), LayoutError> {
    if layout.tabs.is_empty() {
        return Err(LayoutError::NoTabs);
    }
    if layout.tabs.len() > LAYOUT_MAX_TABS {
        return Err(LayoutError::TooManyTabs(layout.tabs.len()));
    }
    let mut ids = BTreeSet::new();
    let mut seen = Seen::default();
    for tab in &layout.tabs {
        if !ids.insert(&tab.id) {
            return Err(LayoutError::DuplicateTab(tab.id.clone()));
        }
        check_name(tab.name.as_deref())?;
        seen.terminal_tabs.clear();
        check_node(&tab.root, 1, &mut seen)?;
    }
    let size = encode_layout(layout)?.len();
    if size > LAYOUT_MAX_BYTES {
        return Err(LayoutError::TooLarge(size));
    }
    Ok(())
}

fn check_name(name: Option<&str>) -> Result<(), LayoutError> {
    let valid = name.is_none_or(|name| {
        name.len() <= LAYOUT_TAB_NAME_MAX_BYTES
            && !name.trim().is_empty()
            && !name.chars().any(char::is_control)
    });
    if valid {
        Ok(())
    } else {
        Err(LayoutError::InvalidTabName)
    }
}

/// The IDs met while checking a layout. `terminal_tabs` covers one layout tab, the others all.
#[derive(Default)]
struct Seen {
    tiles: BTreeSet<TileId>,
    data_panels: BTreeSet<PanelId>,
    terminal_tabs: BTreeSet<PanelId>,
}

fn check_node(node: &SplitNode, depth: usize, seen: &mut Seen) -> Result<(), LayoutError> {
    if depth > LAYOUT_MAX_DEPTH {
        return Err(LayoutError::TooDeep);
    }
    match node {
        SplitNode::Split(split) => {
            if !(split.ratio.is_finite() && split.ratio > 0.0 && split.ratio < 1.0) {
                return Err(LayoutError::RatioOutOfRange(split.ratio));
            }
            check_node(&split.a, depth + 1, seen)?;
            check_node(&split.b, depth + 1, seen)
        }
        SplitNode::Tile(tile) => {
            if !seen.tiles.insert(tile.id.clone()) {
                return Err(LayoutError::DuplicateTile(tile.id.clone()));
            }
            for panel in &tile.panels {
                let held = if panel.is_terminal_tab() {
                    &mut seen.terminal_tabs
                } else {
                    &mut seen.data_panels
                };
                if !held.insert(panel.clone()) {
                    return Err(LayoutError::DuplicatePanel(panel.clone()));
                }
            }
            match &tile.active {
                None if tile.panels.is_empty() => Ok(()),
                Some(_) if tile.panels.is_empty() => {
                    Err(LayoutError::EmptyTileHasActive(tile.id.clone()))
                }
                Some(active) if tile.panels.contains(active) => Ok(()),
                _ => Err(LayoutError::ActiveNotInPanels(tile.id.clone())),
            }
        }
    }
}

/// The file's bytes: pretty-printed JSON and a trailing newline. Version 1 when the layout is
/// one unnamed tab `main` without unknown keys, and version 2 otherwise.
pub fn encode_layout(layout: &SpaceLayout) -> Result<Vec<u8>, LayoutError> {
    let mut object = layout.extra.clone();
    match layout.tabs.as_slice() {
        [tab] if tab.id == LayoutTabId::main() && tab.name.is_none() && tab.extra.is_empty() => {
            object.insert("version".to_string(), Value::from(SINGLE_TAB_VERSION));
            object.insert("root".to_string(), node_value(&tab.root)?);
        }
        tabs => {
            object.insert("version".to_string(), Value::from(TABBED_VERSION));
            let tabs = tabs.iter().map(tab_value).collect::<Result<_, _>>()?;
            object.insert("tabs".to_string(), Value::Array(tabs));
        }
    }
    let mut bytes = serde_json::to_vec_pretty(&Value::Object(object))
        .map_err(|why| LayoutError::Encode(why.to_string()))?;
    bytes.push(b'\n');
    Ok(bytes)
}

fn tab_value(tab: &LayoutTab) -> Result<Value, LayoutError> {
    let mut object = tab.extra.clone();
    object.insert("id".to_string(), Value::from(tab.id.as_str()));
    if let Some(name) = &tab.name {
        object.insert("name".to_string(), Value::from(name.as_str()));
    }
    object.insert("root".to_string(), node_value(&tab.root)?);
    Ok(Value::Object(object))
}

fn node_value(node: &SplitNode) -> Result<Value, LayoutError> {
    match node {
        SplitNode::Split(split) => {
            let mut object = split.extra.clone();
            object.insert("type".to_string(), Value::from("split"));
            let dir = match split.dir {
                SplitDir::H => "h",
                SplitDir::V => "v",
            };
            object.insert("dir".to_string(), Value::from(dir));
            let ratio = Number::from_f64(split.ratio)
                .ok_or_else(|| LayoutError::Encode("a split ratio isn't finite".to_string()))?;
            object.insert("ratio".to_string(), Value::Number(ratio));
            object.insert("a".to_string(), node_value(&split.a)?);
            object.insert("b".to_string(), node_value(&split.b)?);
            Ok(Value::Object(object))
        }
        SplitNode::Tile(tile) => {
            let mut object = tile.extra.clone();
            object.insert("type".to_string(), Value::from("tile"));
            object.insert("id".to_string(), Value::from(tile.id.as_str()));
            let panels = tile
                .panels
                .iter()
                .map(|panel| Value::from(panel.as_str()))
                .collect();
            object.insert("panels".to_string(), Value::Array(panels));
            let active = tile
                .active
                .as_ref()
                .map_or(Value::Null, |panel| Value::from(panel.as_str()));
            object.insert("active".to_string(), active);
            Ok(Value::Object(object))
        }
    }
}

/// Names a split by the tiles under it, which is unique within a layout and survives a change
/// to the split's own ratio.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SplitKey(pub BTreeSet<TileId>);

/// A part of a layout that changes independently of the others.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum FieldPath {
    /// A tab's splits and tiles, each split's direction and where each tile sits.
    Structure(LayoutTabId),
    /// Whether the tab is in the layout.
    Tab(LayoutTabId),
    TabName(LayoutTabId),
    /// The order of the tabs.
    TabOrder,
    Ratio(SplitKey),
    TilePanels(TileId),
    TileActive(TileId),
    Extra,
}

/// Maps each split's current key to its key in the file as last read, or to `None` when a
/// pending [`LayoutOp::SplitTile`] created it.
pub type Origins = BTreeMap<SplitKey, Option<SplitKey>>;

/// One change to a layout. New tab and tile IDs come from the client, so core needs no
/// randomness.
#[derive(Debug, Clone, PartialEq)]
pub enum LayoutOp {
    SetActive {
        tile: TileId,
        panel: PanelId,
    },
    SetRatio {
        leaves: BTreeSet<TileId>,
        ratio: f64,
    },
    /// Takes the panel out of the tile `from`, or out of the first tile in tab order that holds
    /// it, and puts it in `to_tile`. Refused for a terminal tab that another tile of the target's
    /// layout tab holds.
    MovePanel {
        panel: PanelId,
        from: Option<TileId>,
        to_tile: TileId,
        index: usize,
    },
    SplitTile {
        tile: TileId,
        dir: SplitDir,
        new_tile: TileId,
        ratio: f64,
        panel: Option<PanelId>,
        /// The new tile is the split's `a`: left of `tile` or above it.
        new_first: bool,
    },
    CloseTile {
        tile: TileId,
    },
    /// Puts a panel ID at the end of a tile's `panels`: the tile `tile` names, else the first
    /// tile of the first tab (also when `tile` is None). Refused for a data panel any tab holds,
    /// and for a terminal tab the target's layout tab holds. With `activate`, or in an empty
    /// tile, the panel becomes the tile's `active`. Never creates, splits or closes a tile.
    AddPanel {
        panel: PanelId,
        tile: Option<TileId>,
        activate: bool,
    },
    /// [`LayoutOp::AddPanel`] into the tile `tile` only: with no such tile it succeeds and
    /// changes nothing. The daemon places an agent's panel with it.
    PlacePanel {
        panel: PanelId,
        tile: TileId,
        activate: bool,
    },
    /// Takes a panel ID out of the tile `tile`, or out of the first tile in tab order that holds
    /// it; that tile's `active` moves as `remove_panel` does.
    RemovePanel {
        panel: PanelId,
        tile: Option<TileId>,
    },
    /// Appends an unnamed tab of one tile holding the follow-active tab.
    AddTab {
        new_tab: LayoutTabId,
        new_tile: TileId,
    },
    RenameTab {
        tab: LayoutTabId,
        name: Option<String>,
    },
    CloseTab {
        tab: LayoutTabId,
    },
    /// `index` counts the tabs without the moved one and is clamped to their number.
    MoveTab {
        tab: LayoutTabId,
        index: usize,
    },
}

/// What one op reached: the fields it touched and the layout tabs it names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OpReach {
    pub touched: BTreeSet<FieldPath>,
    pub tabs: BTreeSet<LayoutTabId>,
}

/// The result of [`apply_ops`].
#[derive(Debug, Clone, PartialEq)]
pub struct AppliedOps {
    pub layout: SpaceLayout,
    /// Every field any of the ops touched.
    pub touched: BTreeSet<FieldPath>,
    pub origins: Origins,
    /// One entry per op, in order.
    pub reach: Vec<OpReach>,
}

/// The origin map of a layout with nothing pending: every split is its own origin.
pub fn identity_origins(layout: &SpaceLayout) -> Origins {
    flat(layout)
        .splits
        .into_keys()
        .map(|key| (key.clone(), Some(key)))
        .collect()
}

/// Applies the ops in order to a copy of `layout`, then validates the result. Any failure
/// leaves nothing changed. `origins` is the map for `layout` and comes back updated.
pub fn apply_ops(
    layout: &SpaceLayout,
    origins: &Origins,
    ops: &[LayoutOp],
) -> Result<AppliedOps, LayoutError> {
    let mut layout = layout.clone();
    let mut origins = origins.clone();
    let mut touched = BTreeSet::new();
    let mut reach = Vec::with_capacity(ops.len());
    for op in ops {
        let reached = OpReach {
            touched: touched_with_origins(&layout, &origins, op),
            tabs: named_tabs(&layout, op),
        };
        touched.extend(reached.touched.iter().cloned());
        reach.push(reached);
        origins = next_origins(&layout, &origins, op);
        apply_op(&mut layout, op)?;
        if layout
            .tabs
            .iter()
            .any(|tab| depth(&tab.root) > LAYOUT_MAX_DEPTH)
        {
            return Err(LayoutError::TooDeep);
        }
    }
    validate_layout(&layout)?;
    Ok(AppliedOps {
        layout,
        touched,
        origins,
        reach,
    })
}

/// The fields `op` touches when applied to `layout`, with a split's ratio named by its origin
/// key. A ratio change to a split a pending op created touches nothing more than that op did.
pub fn touched_with_origins(
    layout: &SpaceLayout,
    origins: &Origins,
    op: &LayoutOp,
) -> BTreeSet<FieldPath> {
    let mut touched = BTreeSet::new();
    let mut tile_fields = |tile: &TileId| {
        touched.insert(FieldPath::TilePanels(tile.clone()));
        touched.insert(FieldPath::TileActive(tile.clone()));
    };
    match op {
        LayoutOp::SetActive { tile, .. } => {
            touched.insert(FieldPath::TileActive(tile.clone()));
        }
        LayoutOp::SetRatio { leaves, .. } => {
            if let Some(Some(origin)) = origins.get(&SplitKey(leaves.clone())) {
                touched.insert(FieldPath::Ratio(origin.clone()));
            }
        }
        LayoutOp::MovePanel {
            panel,
            from,
            to_tile,
            ..
        } => {
            if let Some(source) = source_tile(layout, from.as_ref(), panel) {
                tile_fields(&source.id);
            }
            tile_fields(to_tile);
        }
        LayoutOp::SplitTile { tile, panel, .. } => {
            if panel.is_some() {
                tile_fields(tile);
            }
            if let Some(tab) = tab_of_tile(layout, tile) {
                touched.insert(FieldPath::Structure(tab.id.clone()));
            }
        }
        LayoutOp::CloseTile { tile } => {
            tile_fields(tile);
            if let Some(tab) = tab_of_tile(layout, tile) {
                touched.insert(FieldPath::Structure(tab.id.clone()));
            }
        }
        LayoutOp::AddPanel { tile, .. } => {
            if let Some(target) = target_tile(layout, tile.as_ref()) {
                tile_fields(&target.id);
            }
        }
        LayoutOp::PlacePanel { tile, .. } => {
            if has_tile(layout, tile) {
                tile_fields(tile);
            }
        }
        LayoutOp::RemovePanel { panel, tile } => {
            if let Some(source) = source_tile(layout, tile.as_ref(), panel) {
                tile_fields(&source.id);
            }
        }
        LayoutOp::AddTab { new_tab, .. } => {
            touched.insert(FieldPath::Tab(new_tab.clone()));
        }
        LayoutOp::RenameTab { tab, .. } => {
            touched.insert(FieldPath::TabName(tab.clone()));
        }
        LayoutOp::CloseTab { tab } => {
            if let Some(closed) = layout.tabs.iter().find(|held| held.id == *tab) {
                leaves(&closed.root).iter().for_each(tile_fields);
            }
            touched.insert(FieldPath::Tab(tab.clone()));
            touched.insert(FieldPath::Structure(tab.clone()));
        }
        LayoutOp::MoveTab { .. } => {
            touched.insert(FieldPath::TabOrder);
        }
    }
    touched
}

/// The layout tabs `op` names when applied to `layout`: the tabs of its tiles, or its own tab.
fn named_tabs(layout: &SpaceLayout, op: &LayoutOp) -> BTreeSet<LayoutTabId> {
    let tab = |tile: &TileId| tab_of_tile(layout, tile).map(|tab| tab.id.clone());
    let source = |from: &Option<TileId>, panel: &PanelId| {
        source_tile(layout, from.as_ref(), panel).and_then(|source| tab(&source.id))
    };
    match op {
        LayoutOp::SetActive { tile, .. }
        | LayoutOp::SplitTile { tile, .. }
        | LayoutOp::CloseTile { tile }
        | LayoutOp::PlacePanel { tile, .. } => tab(tile).into_iter().collect(),
        LayoutOp::SetRatio { leaves, .. } => leaves.iter().filter_map(tab).collect(),
        LayoutOp::MovePanel {
            panel,
            from,
            to_tile,
            ..
        } => source(from, panel)
            .into_iter()
            .chain(tab(to_tile))
            .collect(),
        LayoutOp::AddPanel { tile, .. } => target_tile(layout, tile.as_ref())
            .and_then(|target| tab(&target.id))
            .into_iter()
            .collect(),
        LayoutOp::RemovePanel { panel, tile } => source(tile, panel).into_iter().collect(),
        LayoutOp::AddTab { new_tab: id, .. }
        | LayoutOp::RenameTab { tab: id, .. }
        | LayoutOp::CloseTab { tab: id }
        | LayoutOp::MoveTab { tab: id, .. } => [id.clone()].into(),
    }
}

/// The tile an op takes `panel` from: `from` if it holds it, or without `from` the first holder.
fn source_tile<'a>(
    layout: &'a SpaceLayout,
    from: Option<&TileId>,
    panel: &PanelId,
) -> Option<&'a Tile> {
    match from {
        Some(id) => layout
            .tabs
            .iter()
            .find_map(|tab| find_tile(&tab.root, id))
            .filter(|tile| tile.panels.contains(panel)),
        None => tile_holding(layout, panel),
    }
}

fn next_origins(layout: &SpaceLayout, origins: &Origins, op: &LayoutOp) -> Origins {
    match op {
        LayoutOp::SplitTile { tile, new_tile, .. } => {
            let mut next: Origins = origins
                .iter()
                .map(|(key, origin)| {
                    let mut key = key.clone();
                    if key.0.contains(tile) {
                        key.0.insert(new_tile.clone());
                    }
                    (key, origin.clone())
                })
                .collect();
            let pair = [tile.clone(), new_tile.clone()].into_iter().collect();
            next.insert(SplitKey(pair), None);
            next
        }
        LayoutOp::CloseTile { tile } => {
            let parent = layout
                .tabs
                .iter()
                .find_map(|tab| parent_leaves(&tab.root, tile))
                .map(SplitKey);
            origins
                .iter()
                .filter(|(key, _)| Some(*key) != parent.as_ref())
                .map(|(key, origin)| {
                    let mut key = key.clone();
                    key.0.remove(tile);
                    (key, origin.clone())
                })
                .collect()
        }
        LayoutOp::CloseTab { tab } => {
            let closed = layout
                .tabs
                .iter()
                .find(|held| held.id == *tab)
                .map(|held| leaves(&held.root))
                .unwrap_or_default();
            origins
                .iter()
                .filter(|(key, _)| key.0.is_disjoint(&closed))
                .map(|(key, origin)| (key.clone(), origin.clone()))
                .collect()
        }
        _ => origins.clone(),
    }
}

fn apply_op(layout: &mut SpaceLayout, op: &LayoutOp) -> Result<(), LayoutError> {
    match op {
        LayoutOp::SetActive { tile: id, panel } => {
            let tile = find_tile_mut(layout, id)?;
            if !tile.panels.contains(panel) {
                return Err(LayoutError::PanelNotInTile(id.clone(), panel.clone()));
            }
            tile.active = Some(panel.clone());
        }
        LayoutOp::SetRatio { leaves, ratio } => {
            let split = layout
                .tabs
                .iter_mut()
                .find_map(|tab| find_split_mut(&mut tab.root, leaves))
                .ok_or(LayoutError::UnknownSplit)?;
            split.ratio = *ratio;
        }
        LayoutOp::MovePanel {
            panel,
            from,
            to_tile,
            index,
        } => move_panel(layout, panel, from.as_ref(), to_tile, *index)?,
        LayoutOp::SplitTile {
            tile: id,
            dir,
            new_tile,
            ratio,
            panel,
            new_first,
        } => split_tile(
            layout,
            id,
            *dir,
            new_tile,
            *ratio,
            panel.as_ref(),
            *new_first,
        )?,
        LayoutOp::CloseTile { tile } => close_tile(layout, tile)?,
        LayoutOp::AddPanel {
            panel,
            tile,
            activate,
        } => add_panel(layout, panel, tile.as_ref(), *activate)?,
        LayoutOp::PlacePanel {
            panel,
            tile,
            activate,
        } => {
            if has_tile(layout, tile) {
                add_panel(layout, panel, Some(tile), *activate)?;
            }
        }
        LayoutOp::RemovePanel { panel, tile: from } => {
            let source = source_of(layout, from.as_ref(), panel)?;
            remove_panel(find_tile_mut(layout, &source)?, panel);
        }
        LayoutOp::AddTab {
            new_tab: id,
            new_tile: tile,
        } => {
            if layout.tabs.iter().any(|tab| tab.id == *id) {
                return Err(LayoutError::TabIdInUse(id.clone()));
            }
            if layout.tabs.len() >= LAYOUT_MAX_TABS {
                return Err(LayoutError::TooManyTabs(layout.tabs.len() + 1));
            }
            if tab_of_tile(layout, tile).is_some() {
                return Err(LayoutError::TileIdInUse(tile.clone()));
            }
            layout.tabs.push(new_tab(id.clone(), tile.clone()));
        }
        LayoutOp::RenameTab { tab, name } => {
            check_name(name.as_deref())?;
            let index = tab_index(layout, tab)?;
            layout.tabs[index].name.clone_from(name);
        }
        LayoutOp::CloseTab { tab } => {
            let index = tab_index(layout, tab)?;
            if layout.tabs.len() == 1 {
                return Err(LayoutError::CannotCloseLastTab);
            }
            layout.tabs.remove(index);
        }
        LayoutOp::MoveTab { tab, index } => {
            let moved = layout.tabs.remove(tab_index(layout, tab)?);
            layout.tabs.insert((*index).min(layout.tabs.len()), moved);
        }
    }
    Ok(())
}

fn tab_index(layout: &SpaceLayout, id: &LayoutTabId) -> Result<usize, LayoutError> {
    layout
        .tabs
        .iter()
        .position(|tab| tab.id == *id)
        .ok_or_else(|| LayoutError::UnknownTab(id.clone()))
}

/// [`source_tile`]'s ID, or why there is none.
fn source_of(
    layout: &SpaceLayout,
    from: Option<&TileId>,
    panel: &PanelId,
) -> Result<TileId, LayoutError> {
    match source_tile(layout, from, panel) {
        Some(tile) => Ok(tile.id.clone()),
        None => Err(match from {
            Some(id) if tab_of_tile(layout, id).is_some() => {
                LayoutError::PanelNotInTile(id.clone(), panel.clone())
            }
            Some(id) => LayoutError::UnknownTile(id.clone()),
            None => LayoutError::UnknownPanel(panel.clone()),
        }),
    }
}

fn move_panel(
    layout: &mut SpaceLayout,
    panel: &PanelId,
    from: Option<&TileId>,
    to_tile: &TileId,
    index: usize,
) -> Result<(), LayoutError> {
    let source = source_of(layout, from, panel)?;
    let target =
        tab_of_tile(layout, to_tile).ok_or_else(|| LayoutError::UnknownTile(to_tile.clone()))?;
    let mut in_target = Flat::default();
    flatten(&target.root, &mut in_target);
    if in_target
        .tiles
        .values()
        .any(|tile| tile.id != source && tile.panels.contains(panel))
    {
        return Err(LayoutError::PanelInLayout(panel.clone()));
    }
    remove_panel(find_tile_mut(layout, &source)?, panel);
    let tile = find_tile_mut(layout, to_tile)?;
    tile.panels
        .insert(index.min(tile.panels.len()), panel.clone());
    tile.active = Some(panel.clone());
    Ok(())
}

fn split_tile(
    layout: &mut SpaceLayout,
    id: &TileId,
    dir: SplitDir,
    new_tile: &TileId,
    ratio: f64,
    panel: Option<&PanelId>,
    new_first: bool,
) -> Result<(), LayoutError> {
    if tab_of_tile(layout, id).is_none() {
        return Err(LayoutError::UnknownTile(id.clone()));
    }
    if tab_of_tile(layout, new_tile).is_some() {
        return Err(LayoutError::TileIdInUse(new_tile.clone()));
    }
    let node = layout
        .tabs
        .iter_mut()
        .find_map(|tab| find_tile_node_mut(&mut tab.root, id))
        .ok_or_else(|| LayoutError::UnknownTile(id.clone()))?;
    let SplitNode::Tile(tile) = node else {
        return Err(LayoutError::UnknownTile(id.clone()));
    };
    let mut created = Tile {
        id: new_tile.clone(),
        panels: Vec::new(),
        active: None,
        extra: Map::new(),
    };
    if let Some(panel) = panel {
        if !tile.panels.contains(panel) {
            return Err(LayoutError::PanelNotInTile(id.clone(), panel.clone()));
        }
        remove_panel(tile, panel);
        created.panels.push(panel.clone());
        created.active = Some(panel.clone());
    }
    let kept = tile.clone();
    let (a, b) = if new_first {
        (created, kept)
    } else {
        (kept, created)
    };
    *node = SplitNode::Split(Split {
        dir,
        ratio,
        a: Box::new(SplitNode::Tile(a)),
        b: Box::new(SplitNode::Tile(b)),
        extra: Map::new(),
    });
    Ok(())
}

fn close_tile(layout: &mut SpaceLayout, id: &TileId) -> Result<(), LayoutError> {
    if layout.tabs.iter().any(|tab| is_tile(&tab.root, id)) {
        return Err(LayoutError::CannotCloseRoot);
    }
    if layout
        .tabs
        .iter_mut()
        .any(|tab| close_in(&mut tab.root, id))
    {
        Ok(())
    } else {
        Err(LayoutError::UnknownTile(id.clone()))
    }
}

fn close_in(node: &mut SplitNode, id: &TileId) -> bool {
    let SplitNode::Split(split) = node else {
        return false;
    };
    let sibling = if is_tile(&split.a, id) {
        Some((*split.b).clone())
    } else if is_tile(&split.b, id) {
        Some((*split.a).clone())
    } else {
        None
    };
    if let Some(sibling) = sibling {
        *node = sibling;
        return true;
    }
    let SplitNode::Split(split) = node else {
        return false;
    };
    close_in(&mut split.a, id) || close_in(&mut split.b, id)
}

fn is_tile(node: &SplitNode, id: &TileId) -> bool {
    matches!(node, SplitNode::Tile(tile) if &tile.id == id)
}

/// Removes `panel`. If it was the active one, the panel now at its index becomes active, else
/// the previous one, else none.
fn remove_panel(tile: &mut Tile, panel: &PanelId) {
    let Some(index) = tile.panels.iter().position(|candidate| candidate == panel) else {
        return;
    };
    tile.panels.remove(index);
    if tile.active.as_ref() == Some(panel) {
        tile.active = tile
            .panels
            .get(index)
            .or_else(|| {
                index
                    .checked_sub(1)
                    .and_then(|previous| tile.panels.get(previous))
            })
            .cloned();
    }
}

fn find_tile_node_mut<'a>(node: &'a mut SplitNode, id: &TileId) -> Option<&'a mut SplitNode> {
    if is_tile(node, id) {
        return Some(node);
    }
    match node {
        SplitNode::Split(split) => {
            find_tile_node_mut(&mut split.a, id).or_else(|| find_tile_node_mut(&mut split.b, id))
        }
        SplitNode::Tile(_) => None,
    }
}

fn find_tile_mut<'a>(
    layout: &'a mut SpaceLayout,
    id: &TileId,
) -> Result<&'a mut Tile, LayoutError> {
    layout
        .tabs
        .iter_mut()
        .find_map(|tab| find_tile_node_mut(&mut tab.root, id))
        .and_then(|node| match node {
            SplitNode::Tile(tile) => Some(tile),
            SplitNode::Split(_) => None,
        })
        .ok_or_else(|| LayoutError::UnknownTile(id.clone()))
}

/// The first tile in tree order: depth first, a split's `a` before its `b`.
pub fn first_tile(node: &SplitNode) -> &Tile {
    match node {
        SplitNode::Tile(tile) => tile,
        SplitNode::Split(split) => first_tile(&split.a),
    }
}

/// The tile `hint` names, else the first tile of the first tab. `None` only without tabs,
/// which [`validate_layout`] refuses.
pub fn target_tile<'a>(layout: &'a SpaceLayout, hint: Option<&TileId>) -> Option<&'a Tile> {
    hint.and_then(|id| layout.tabs.iter().find_map(|tab| find_tile(&tab.root, id)))
        .or_else(|| layout.tabs.first().map(|tab| first_tile(&tab.root)))
}

/// A tile of some tab has this ID.
pub fn has_tile(layout: &SpaceLayout, id: &TileId) -> bool {
    tab_of_tile(layout, id).is_some()
}

fn add_panel(
    layout: &mut SpaceLayout,
    panel: &PanelId,
    hint: Option<&TileId>,
    activate: bool,
) -> Result<(), LayoutError> {
    let target = target_tile(layout, hint)
        .ok_or(LayoutError::NoTabs)?
        .id
        .clone();
    let held = if panel.is_terminal_tab() {
        tab_of_tile(layout, &target).and_then(|tab| tab_tile_holding(tab, panel))
    } else {
        tile_holding(layout, panel)
    };
    if held.is_some() {
        return Err(LayoutError::PanelInLayout(panel.clone()));
    }
    let tile = find_tile_mut(layout, &target)?;
    tile.panels.push(panel.clone());
    if activate || tile.active.is_none() {
        tile.active = Some(panel.clone());
    }
    Ok(())
}

pub(crate) fn find_tile<'a>(node: &'a SplitNode, id: &TileId) -> Option<&'a Tile> {
    match node {
        SplitNode::Tile(tile) => (&tile.id == id).then_some(tile),
        SplitNode::Split(split) => find_tile(&split.a, id).or_else(|| find_tile(&split.b, id)),
    }
}

fn tab_of_tile<'a>(layout: &'a SpaceLayout, id: &TileId) -> Option<&'a LayoutTab> {
    layout
        .tabs
        .iter()
        .find(|tab| find_tile(&tab.root, id).is_some())
}

/// The first tile in tab order whose `panels` hold `panel`.
pub fn tile_holding<'a>(layout: &'a SpaceLayout, panel: &PanelId) -> Option<&'a Tile> {
    layout
        .tabs
        .iter()
        .find_map(|tab| tab_tile_holding(tab, panel))
}

/// The tile of `tab` whose `panels` hold `panel`.
pub fn tab_tile_holding<'a>(tab: &'a LayoutTab, panel: &PanelId) -> Option<&'a Tile> {
    node_holding(&tab.root, panel)
}

fn node_holding<'a>(node: &'a SplitNode, panel: &PanelId) -> Option<&'a Tile> {
    match node {
        SplitNode::Tile(tile) => tile.panels.contains(panel).then_some(tile),
        SplitNode::Split(split) => {
            node_holding(&split.a, panel).or_else(|| node_holding(&split.b, panel))
        }
    }
}

fn find_split_mut<'a>(node: &'a mut SplitNode, key: &BTreeSet<TileId>) -> Option<&'a mut Split> {
    let SplitNode::Split(split) = node else {
        return None;
    };
    let in_a = leaves(&split.a);
    let in_b = leaves(&split.b);
    if in_a.union(&in_b).cloned().collect::<BTreeSet<_>>() == *key {
        Some(split)
    } else if key.is_subset(&in_a) {
        find_split_mut(&mut split.a, key)
    } else if key.is_subset(&in_b) {
        find_split_mut(&mut split.b, key)
    } else {
        None
    }
}

fn parent_leaves(node: &SplitNode, id: &TileId) -> Option<BTreeSet<TileId>> {
    let SplitNode::Split(split) = node else {
        return None;
    };
    if is_tile(&split.a, id) || is_tile(&split.b, id) {
        return Some(leaves(node));
    }
    parent_leaves(&split.a, id).or_else(|| parent_leaves(&split.b, id))
}

fn leaves(node: &SplitNode) -> BTreeSet<TileId> {
    match node {
        SplitNode::Tile(tile) => [tile.id.clone()].into_iter().collect(),
        SplitNode::Split(split) => leaves(&split.a).union(&leaves(&split.b)).cloned().collect(),
    }
}

fn depth(node: &SplitNode) -> usize {
    match node {
        SplitNode::Tile(_) => 1,
        SplitNode::Split(split) => 1 + depth(&split.a).max(depth(&split.b)),
    }
}

#[derive(Default)]
struct Flat<'a> {
    tiles: BTreeMap<&'a TileId, &'a Tile>,
    splits: BTreeMap<SplitKey, &'a Split>,
}

fn flatten<'a>(node: &'a SplitNode, flat: &mut Flat<'a>) -> BTreeSet<TileId> {
    match node {
        SplitNode::Tile(tile) => {
            flat.tiles.insert(&tile.id, tile);
            [tile.id.clone()].into_iter().collect()
        }
        SplitNode::Split(split) => {
            let mut under = flatten(&split.a, flat);
            under.extend(flatten(&split.b, flat));
            flat.splits.insert(SplitKey(under.clone()), split);
            under
        }
    }
}

/// The splits and tiles of every tab.
fn flat(layout: &SpaceLayout) -> Flat<'_> {
    let mut flat = Flat::default();
    for tab in &layout.tabs {
        flatten(&tab.root, &mut flat);
    }
    flat
}

fn same_shape(a: &SplitNode, b: &SplitNode) -> bool {
    match (a, b) {
        (SplitNode::Tile(a), SplitNode::Tile(b)) => a.id == b.id,
        (SplitNode::Split(a), SplitNode::Split(b)) => {
            a.dir == b.dir && same_shape(&a.a, &b.a) && same_shape(&a.b, &b.b)
        }
        _ => false,
    }
}

/// The fields that differ between the layout on disk and `new`. Tabs are matched by ID, and
/// splits and tiles by key and ID across all tabs, so a field of one present in only one layout
/// counts as its tab's `Structure` or `Tab`.
pub fn diff_fields(disk: &SpaceLayout, new: &SpaceLayout) -> BTreeSet<FieldPath> {
    let mut fields = BTreeSet::new();
    let mut extra_differs = disk.extra != new.extra;
    let old_tabs: BTreeMap<&LayoutTabId, &LayoutTab> =
        disk.tabs.iter().map(|tab| (&tab.id, tab)).collect();
    let new_tabs: BTreeMap<&LayoutTabId, &LayoutTab> =
        new.tabs.iter().map(|tab| (&tab.id, tab)).collect();
    for (id, old) in &old_tabs {
        let Some(current) = new_tabs.get(id) else {
            fields.insert(FieldPath::Tab((*id).clone()));
            continue;
        };
        if !same_shape(&old.root, &current.root) {
            fields.insert(FieldPath::Structure((*id).clone()));
        }
        if old.name != current.name {
            fields.insert(FieldPath::TabName((*id).clone()));
        }
        extra_differs |= old.extra != current.extra;
    }
    for id in new_tabs.keys().filter(|id| !old_tabs.contains_key(*id)) {
        fields.insert(FieldPath::Tab((*id).clone()));
    }
    let kept_before = disk
        .tabs
        .iter()
        .filter(|tab| new_tabs.contains_key(&tab.id));
    let kept_after = new.tabs.iter().filter(|tab| old_tabs.contains_key(&tab.id));
    if !kept_before
        .map(|tab| &tab.id)
        .eq(kept_after.map(|tab| &tab.id))
    {
        fields.insert(FieldPath::TabOrder);
    }
    let (before, after) = (flat(disk), flat(new));
    for (key, old) in &before.splits {
        if let Some(current) = after.splits.get(key) {
            if old.ratio != current.ratio {
                fields.insert(FieldPath::Ratio(key.clone()));
            }
            extra_differs |= old.extra != current.extra;
        }
    }
    for (id, old) in &before.tiles {
        if let Some(current) = after.tiles.get(id) {
            if old.panels != current.panels {
                fields.insert(FieldPath::TilePanels((*id).clone()));
            }
            if old.active != current.active {
                fields.insert(FieldPath::TileActive((*id).clone()));
            }
            extra_differs |= old.extra != current.extra;
        }
    }
    if extra_differs {
        fields.insert(FieldPath::Extra);
    }
    fields
}

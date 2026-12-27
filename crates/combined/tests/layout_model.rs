//! Layout files: parsing, validation, round-tripping and encoding.

use combined::core::{
    apply_ops, default_layout, encode_layout, identity_origins, parse_layout, validate_layout,
    LayoutError, LayoutOp, LAYOUT_MAX_BYTES, LAYOUT_MAX_DEPTH,
};
use combined::model::{LayoutTabId, PanelId, SplitDir, SplitNode, TileId, ACTIVE_TERMINAL_TAB};
use serde_json::{json, Value};

fn load(value: &Value) -> Result<combined::model::SpaceLayout, LayoutError> {
    let layout = parse_layout(value)?;
    validate_layout(&layout)?;
    Ok(layout)
}

fn tile(id: &str, panels: &[&str], active: Option<&str>) -> Value {
    json!({ "type": "tile", "id": id, "panels": panels, "active": active })
}

fn file(root: Value) -> Value {
    json!({ "version": 1, "root": root })
}

fn split(ratio: f64, a: Value, b: Value) -> Value {
    json!({ "type": "split", "dir": "h", "ratio": ratio, "a": a, "b": b })
}

#[test]
fn parses_minimal_layout() {
    let layout = load(&file(tile("main", &[], None))).unwrap();
    let SplitNode::Tile(root) = &layout.tabs[0].root else {
        panic!("root should be a tile");
    };
    assert_eq!(root.id, TileId::new("main").unwrap());
    assert!(root.panels.is_empty());
    assert_eq!(root.active, None);
    assert_eq!(layout.tabs.len(), 1);
    assert_eq!(layout.tabs[0].id, LayoutTabId::main());
    assert_eq!(layout.tabs[0].name, None);
}

#[test]
fn s1_groups_are_unknown() {
    let mut value = json!({
        "version": 1,
        "future": { "k": [1, 2] },
        "root": {
            "type": "split", "dir": "v", "ratio": 0.25, "note": "n",
            "a": { "type": "tile", "id": "t1", "panels": ["p1"], "active": "p1", "color": "red" },
            "b": tile("t2", &[], None)
        }
    });
    for groups in [
        json!([{ "id": "g", "plugin": "github@1" }]),
        json!({ "arbitrary": [false, 3] }),
        Value::Null,
    ] {
        value["groups"] = groups;
        let layout = load(&value).unwrap();
        assert_eq!(layout.extra.get("groups"), value.get("groups"));
        assert_eq!(layout.extra.get("future"), value.get("future"));
        let bytes = encode_layout(&layout).unwrap();
        let again: Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(again, value);
    }
}

#[test]
fn missing_groups_stays_absent_on_rewrite() {
    let value = file(tile("main", &[], None));
    let layout = load(&value).unwrap();
    let again: Value = serde_json::from_slice(&encode_layout(&layout).unwrap()).unwrap();
    assert_eq!(again, value);
}

#[test]
fn tile_and_panel_ids_stable_across_reload() {
    let value = file(split(
        0.5,
        tile("left", &["p2", "p1"], Some("p1")),
        tile("right", &["p3"], Some("p3")),
    ));
    let first = load(&value).unwrap();
    let second = load(&serde_json::from_slice(&encode_layout(&first).unwrap()).unwrap()).unwrap();
    assert_eq!(first, second);
    let SplitNode::Split(root) = &second.tabs[0].root else {
        panic!("root should be a split");
    };
    let SplitNode::Tile(left) = &*root.a else {
        panic!("a should be a tile");
    };
    assert_eq!(
        left.panels,
        vec![PanelId::new("p2").unwrap(), PanelId::new("p1").unwrap()]
    );
}

#[test]
fn dangling_panel_ids_preserved() {
    let value = file(tile("main", &["gone-1", "gone-2"], Some("gone-2")));
    let layout = load(&value).unwrap();
    let again: Value = serde_json::from_slice(&encode_layout(&layout).unwrap()).unwrap();
    assert_eq!(again["root"]["panels"], json!(["gone-1", "gone-2"]));
    assert_eq!(again["root"]["active"], json!("gone-2"));
}

#[test]
fn default_layout_holds_the_follow_active_tab() {
    let layout = default_layout();
    validate_layout(&layout).unwrap();
    let SplitNode::Tile(root) = &layout.tabs[0].root else {
        panic!("root should be a tile");
    };
    assert_eq!(root.id.as_str(), "main");
    assert_eq!(root.panels, vec![PanelId::active_terminal()]);
    assert_eq!(root.active, Some(PanelId::active_terminal()));
    assert_eq!(ACTIVE_TERMINAL_TAB, ".active-terminal");
    assert_eq!(PanelId::active_terminal().as_str(), ACTIVE_TERMINAL_TAB);
    let written: Value = serde_json::from_slice(&encode_layout(&layout).unwrap()).unwrap();
    assert_eq!(written.get("groups"), None);
}

#[test]
fn encode_is_pretty_with_trailing_newline() {
    let bytes = encode_layout(&default_layout()).unwrap();
    let text = String::from_utf8(bytes).unwrap();
    assert!(text.ends_with("}\n"));
    assert!(text.contains("\n  \"version\": 1"));
    assert!(!text.ends_with("\n\n"));
}

#[test]
fn rejects_ratio_out_of_range() {
    for ratio in [0.0, 1.0, -0.5, 1.5] {
        let value = file(split(ratio, tile("a", &[], None), tile("b", &[], None)));
        assert!(
            matches!(load(&value), Err(LayoutError::RatioOutOfRange(_))),
            "ratio {ratio}"
        );
    }
    let ok = file(split(0.5, tile("a", &[], None), tile("b", &[], None)));
    assert!(load(&ok).is_ok());
}

#[test]
fn rejects_missing_or_unsupported_version() {
    let missing = json!({ "root": tile("main", &[], None) });
    assert_eq!(load(&missing).unwrap_err(), LayoutError::MissingVersion);
    for version in [0, 3] {
        let other = json!({ "version": version, "root": tile("main", &[], None) });
        let refused = load(&other).unwrap_err();
        assert_eq!(refused, LayoutError::UnsupportedVersion(version));
        assert_eq!(
            refused.to_string(),
            format!("layout version {version} isn't supported (expected 1 or 2)")
        );
    }
}

#[test]
fn rejects_duplicate_ids() {
    let tiles = file(split(0.5, tile("t", &[], None), tile("t", &[], None)));
    assert!(matches!(load(&tiles), Err(LayoutError::DuplicateTile(_))));
    let panels = file(split(
        0.5,
        tile("a", &["p"], Some("p")),
        tile("b", &["p"], Some("p")),
    ));
    assert!(matches!(load(&panels), Err(LayoutError::DuplicatePanel(_))));
}

#[test]
fn rejects_active_not_in_panels() {
    let value = file(tile("main", &["p1"], Some("p9")));
    assert!(matches!(
        load(&value),
        Err(LayoutError::ActiveNotInPanels(_))
    ));
    let none = file(tile("main", &["p1"], None));
    assert!(matches!(
        load(&none),
        Err(LayoutError::ActiveNotInPanels(_))
    ));
}

#[test]
fn empty_tile_requires_null_active() {
    let value = file(tile("main", &[], Some("p1")));
    assert!(matches!(
        load(&value),
        Err(LayoutError::EmptyTileHasActive(_))
    ));
}

#[test]
fn rejects_oversized_file() {
    let mut value = file(tile("main", &[], None));
    value["groups"] = json!(["x".repeat(LAYOUT_MAX_BYTES)]);
    assert!(matches!(load(&value), Err(LayoutError::TooLarge(_))));
}

#[test]
fn size_limit_holds_at_its_exact_edge() {
    let mut layout = default_layout();
    layout.extra.insert("groups".to_string(), json!([""]));
    let bare = encode_layout(&layout).unwrap().len();
    layout.extra.insert(
        "groups".to_string(),
        json!(["x".repeat(LAYOUT_MAX_BYTES - bare)]),
    );
    assert_eq!(encode_layout(&layout).unwrap().len(), LAYOUT_MAX_BYTES);
    validate_layout(&layout).unwrap();
    layout.extra.insert(
        "groups".to_string(),
        json!(["x".repeat(LAYOUT_MAX_BYTES - bare + 1)]),
    );
    assert_eq!(
        validate_layout(&layout).unwrap_err(),
        LayoutError::TooLarge(LAYOUT_MAX_BYTES + 1)
    );
}

#[test]
fn depth_limit_holds_at_its_exact_edge() {
    // A root tile is one level deep, and each split around it adds one.
    let nest = |splits: usize| {
        let mut node = tile("leaf", &[], None);
        for level in 0..splits {
            node = split(0.5, node, tile(&format!("t{level}"), &[], None));
        }
        file(node)
    };
    load(&nest(LAYOUT_MAX_DEPTH - 1)).unwrap();
    assert_eq!(
        load(&nest(LAYOUT_MAX_DEPTH)).unwrap_err(),
        LayoutError::TooDeep
    );
}

#[test]
fn rejects_malformed_and_overdeep_layouts() {
    assert!(matches!(load(&json!([])), Err(LayoutError::Malformed(_))));
    assert!(matches!(
        load(&file(json!({ "type": "tile", "id": "", "panels": [] }))),
        Err(LayoutError::InvalidId(_))
    ));
    let mut deep = tile("leaf", &[], None);
    for level in 0..70 {
        deep = split(0.5, deep, tile(&format!("t{level}"), &[], None));
    }
    assert_eq!(load(&file(deep)).unwrap_err(), LayoutError::TooDeep);
}

#[test]
fn ids_enforce_their_rules() {
    assert!(TileId::new("").is_err());
    assert!(TileId::new("a\nb").is_err());
    assert!(TileId::new("x".repeat(257)).is_err());
    assert!(TileId::new("x".repeat(256)).is_ok());
    assert!(PanelId::new("").is_err());
    assert!(PanelId::new("panel-1").is_ok());
}

#[test]
fn a_new_first_split_is_written_with_the_new_tile_as_a() {
    let base = default_layout();
    let op = LayoutOp::SplitTile {
        tile: TileId::new("main").unwrap(),
        dir: SplitDir::V,
        new_tile: TileId::new("above").unwrap(),
        ratio: 0.25,
        panel: None,
        new_first: true,
    };
    let applied = apply_ops(&base, &identity_origins(&base), &[op])
        .unwrap()
        .layout;
    let bytes = encode_layout(&applied).unwrap();
    let written: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(written["root"]["a"]["id"], "above");
    assert_eq!(written["root"]["b"]["id"], "main");
    assert_eq!(written["root"]["ratio"], 0.25);
    assert_eq!(load(&written).unwrap(), applied);
}

// Layout tabs

fn tabbed(tabs: Value) -> Value {
    json!({ "version": 2, "tabs": tabs })
}

fn tab(id: &str, root: Value) -> Value {
    json!({ "id": id, "root": root })
}

fn follow(id: &str) -> Value {
    tile(id, &[".active-terminal"], Some(".active-terminal"))
}

fn written(layout: &combined::model::SpaceLayout) -> Value {
    serde_json::from_slice(&encode_layout(layout).unwrap()).unwrap()
}

fn add_tab(id: &str, tile: &str) -> LayoutOp {
    LayoutOp::AddTab {
        new_tab: LayoutTabId::new(id).unwrap(),
        new_tile: TileId::new(tile).unwrap(),
    }
}

fn close_tab(id: &str) -> LayoutOp {
    LayoutOp::CloseTab {
        tab: LayoutTabId::new(id).unwrap(),
    }
}

fn applied(layout: &combined::model::SpaceLayout, op: LayoutOp) -> combined::model::SpaceLayout {
    apply_ops(layout, &identity_origins(layout), &[op])
        .unwrap()
        .layout
}

#[test]
fn a_version_2_file_round_trips_with_its_names() {
    let value = tabbed(json!([
        tab("main", follow("main")),
        { "id": "lt-1", "name": "Review", "root": tile("t-1", &[], None) },
    ]));
    let layout = load(&value).unwrap();
    assert_eq!(layout.tabs.len(), 2);
    assert_eq!(layout.tabs[1].name.as_deref(), Some("Review"));
    assert_eq!(written(&layout), value);
    let text = String::from_utf8(encode_layout(&layout).unwrap()).unwrap();
    assert!(text.ends_with("}\n") && !text.ends_with("\n\n"));
    assert!(text.contains("\n  \"version\": 2"));
}

#[test]
fn a_null_name_reads_as_none_and_is_left_out() {
    let value = tabbed(json!([
        { "id": "main", "name": null, "root": follow("main") },
        tab("b", follow("t")),
    ]));
    let layout = load(&value).unwrap();
    assert_eq!(layout.tabs[0].name, None);
    assert!(written(&layout)["tabs"][0].get("name").is_none());
}

#[test]
fn version_1_is_written_only_for_one_plain_tab_main() {
    let one = default_layout();
    assert_eq!(written(&one)["version"], 1);

    let two = applied(&one, add_tab("b", "t"));
    assert_eq!(written(&two)["version"], 2);
    assert_eq!(written(&applied(&two, close_tab("b"))), written(&one));

    let other = applied(&two, close_tab("main"));
    assert_eq!(written(&other)["version"], 2);
    assert_eq!(written(&other)["tabs"][0]["id"], "b");

    let mut named = one.clone();
    named.tabs[0].name = Some("x".to_string());
    assert_eq!(written(&named)["version"], 2);
    let mut marked = one.clone();
    marked.tabs[0]
        .extra
        .insert("color".to_string(), json!("red"));
    assert_eq!(written(&marked)["version"], 2);
    let mut top = one;
    top.extra.insert("groups".to_string(), json!([]));
    assert_eq!(written(&top)["version"], 1);

    let lone = load(&tabbed(json!([tab("main", follow("main"))]))).unwrap();
    assert_eq!(written(&lone)["version"], 1);
}

#[test]
fn unknown_keys_are_kept_on_the_file_tabs_splits_and_tiles() {
    let value = json!({
        "version": 2,
        "future": 1,
        "root": "stray",
        "tabs": [{
            "id": "main",
            "color": "red",
            "root": {
                "type": "split", "dir": "h", "ratio": 0.5, "note": "n",
                "a": { "type": "tile", "id": "a", "panels": [], "active": null, "k": [1] },
                "b": tile("b", &[], None),
            },
        }],
    });
    let layout = load(&value).unwrap();
    assert_eq!(written(&layout), value);
}

#[test]
fn a_known_key_wins_over_a_stray_one_of_the_same_name() {
    let mut layout = default_layout();
    layout.extra.insert("tabs".to_string(), json!("stray"));
    layout.tabs = applied(&layout, add_tab("b", "t")).tabs;
    assert_eq!(written(&layout)["tabs"].as_array().unwrap().len(), 2);
}

#[test]
fn rejects_no_tabs_too_many_and_repeated_ids() {
    let tabs = |count: usize| {
        tabbed(Value::Array(
            (0..count)
                .map(|n| tab(&format!("lt-{n}"), follow(&format!("t-{n}"))))
                .collect(),
        ))
    };
    assert!(load(&tabs(16)).is_ok());
    let empty = load(&tabs(0)).unwrap_err();
    assert_eq!(empty, LayoutError::NoTabs);
    assert_eq!(empty.to_string(), "the layout has no tabs");
    let many = load(&tabs(17)).unwrap_err();
    assert_eq!(many, LayoutError::TooManyTabs(17));
    assert_eq!(many.to_string(), "the layout has 17 tabs; the limit is 16");

    let twice = load(&tabbed(json!([
        tab("x", follow("a")),
        tab("x", follow("b"))
    ])))
    .unwrap_err();
    assert_eq!(twice.to_string(), "tab x appears twice");
    let bad_id = load(&tabbed(json!([tab("", follow("a"))])));
    assert!(matches!(bad_id, Err(LayoutError::InvalidId(_))));
}

#[test]
fn a_tab_name_is_one_line_of_1_to_64_bytes() {
    let with_name =
        |name: &str| tabbed(json!([{ "id": "main", "name": name, "root": follow("main") }]));
    for name in ["x", &"x".repeat(64), &"é".repeat(32), " padded "] {
        assert!(load(&with_name(name)).is_ok(), "{name:?}");
    }
    for name in ["", "   ", "a\nb", "a\tb", &"x".repeat(65), &"é".repeat(33)] {
        let refused = load(&with_name(name)).unwrap_err();
        assert_eq!(refused, LayoutError::InvalidTabName, "{name:?}");
        assert_eq!(
            refused.to_string(),
            "a tab's name must be 1 to 64 bytes on one line"
        );
    }
}

#[test]
fn tile_ids_and_data_panels_are_unique_across_tabs_and_terminal_tabs_per_tab() {
    let pair = |a: Value, b: Value| load(&tabbed(json!([tab("main", a), tab("two", b)])));
    assert!(matches!(
        pair(tile("t", &[], None), tile("t", &[], None)),
        Err(LayoutError::DuplicateTile(_))
    ));
    assert!(matches!(
        pair(tile("a", &["p"], Some("p")), tile("b", &["p"], Some("p"))),
        Err(LayoutError::DuplicatePanel(_))
    ));
    assert!(pair(follow("a"), follow("b")).is_ok());
    assert!(matches!(
        pair(follow("a"), split(0.5, follow("b"), follow("c"))),
        Err(LayoutError::DuplicatePanel(_))
    ));
    // Tab IDs and tile IDs are separate namespaces.
    assert!(pair(follow("two"), follow("main")).is_ok());
}

#[test]
fn every_tabs_tree_is_held_to_the_depth_limit() {
    let mut deep = tile("t0", &[], None);
    for n in 0..LAYOUT_MAX_DEPTH {
        deep = split(0.5, deep, tile(&format!("s{n}"), &[], None));
    }
    let value = tabbed(json!([tab("main", follow("main")), tab("two", deep)]));
    assert_eq!(load(&value).unwrap_err(), LayoutError::TooDeep);
}

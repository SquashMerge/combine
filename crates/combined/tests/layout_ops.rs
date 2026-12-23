//! Typed layout ops: effects, touched fields, the origin map and atomicity.

use std::collections::BTreeSet;

use combined::core::{
    apply_ops, default_layout, diff_fields, encode_layout, identity_origins, validate_layout,
    AppliedOps, FieldPath, LayoutError, LayoutOp, SplitKey, LAYOUT_MAX_BYTES, LAYOUT_MAX_DEPTH,
};
use combined::model::{
    LayoutTab, LayoutTabId, PanelId, SpaceLayout, Split, SplitDir, SplitNode, Tile, TileId,
};
use serde_json::{json, Map};

fn t(id: &str) -> TileId {
    TileId::new(id).unwrap()
}

fn p(id: &str) -> PanelId {
    PanelId::new(id).unwrap()
}

fn tile(id: &str, panels: &[&str], active: Option<&str>) -> SplitNode {
    SplitNode::Tile(Tile {
        id: t(id),
        panels: panels.iter().map(|panel| p(panel)).collect(),
        active: active.map(p),
        extra: Map::new(),
    })
}

fn split(ratio: f64, a: SplitNode, b: SplitNode) -> SplitNode {
    SplitNode::Split(Split {
        dir: SplitDir::H,
        ratio,
        a: Box::new(a),
        b: Box::new(b),
        extra: Map::new(),
    })
}

fn layout(root: SplitNode) -> SpaceLayout {
    SpaceLayout {
        tabs: vec![LayoutTab {
            id: LayoutTabId::main(),
            name: None,
            root,
            extra: Map::new(),
        }],
        extra: Map::new(),
    }
}

fn key(ids: &[&str]) -> SplitKey {
    SplitKey(ids.iter().map(|id| t(id)).collect())
}

fn apply(layout: &SpaceLayout, ops: &[LayoutOp]) -> Result<AppliedOps, LayoutError> {
    apply_ops(layout, &identity_origins(layout), ops)
}

fn tile_of<'a>(node: &'a SplitNode, id: &str) -> Option<&'a Tile> {
    match node {
        SplitNode::Tile(tile) => (tile.id.as_str() == id).then_some(tile),
        SplitNode::Split(split) => tile_of(&split.a, id).or_else(|| tile_of(&split.b, id)),
    }
}

fn two_tiles() -> SpaceLayout {
    layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        tile("b", &["p4"], Some("p4")),
    ))
}

#[test]
fn set_active_touches_tile_active() {
    let applied = apply(
        &two_tiles(),
        &[LayoutOp::SetActive {
            tile: t("a"),
            panel: p("p3"),
        }],
    )
    .unwrap();
    assert_eq!(
        tile_of(&applied.layout.tabs[0].root, "a").unwrap().active,
        Some(p("p3"))
    );
    assert_eq!(
        applied.touched,
        [FieldPath::TileActive(t("a"))].into_iter().collect()
    );
    let missing = apply(
        &two_tiles(),
        &[LayoutOp::SetActive {
            tile: t("a"),
            panel: p("p4"),
        }],
    );
    assert!(matches!(missing, Err(LayoutError::PanelNotInTile(..))));
}

#[test]
fn set_ratio_addresses_split_by_leaf_set() {
    let nested = layout(split(
        0.5,
        tile("a", &[], None),
        split(0.5, tile("b", &[], None), tile("c", &[], None)),
    ));
    let op = LayoutOp::SetRatio {
        leaves: key(&["c", "b"]).0,
        ratio: 0.8,
    };
    let applied = apply(&nested, &[op]).unwrap();
    let SplitNode::Split(root) = &applied.layout.tabs[0].root else {
        panic!("split")
    };
    assert_eq!(root.ratio, 0.5);
    let SplitNode::Split(inner) = &*root.b else {
        panic!("split")
    };
    assert_eq!(inner.ratio, 0.8);
    assert_eq!(
        applied.touched,
        [FieldPath::Ratio(key(&["b", "c"]))].into_iter().collect()
    );
    let unknown = LayoutOp::SetRatio {
        leaves: key(&["a", "b"]).0,
        ratio: 0.8,
    };
    assert_eq!(
        apply(&nested, &[unknown]).unwrap_err(),
        LayoutError::UnknownSplit
    );
}

#[test]
fn move_panel_updates_both_tiles_and_rule_r() {
    let op = LayoutOp::MovePanel {
        from: None,
        panel: p("p2"),
        to_tile: t("b"),
        index: 0,
    };
    let applied = apply(&two_tiles(), &[op]).unwrap();
    let a = tile_of(&applied.layout.tabs[0].root, "a").unwrap();
    assert_eq!(a.panels, vec![p("p1"), p("p3")]);
    assert_eq!(a.active, Some(p("p3")));
    let b = tile_of(&applied.layout.tabs[0].root, "b").unwrap();
    assert_eq!(b.panels, vec![p("p2"), p("p4")]);
    assert_eq!(b.active, Some(p("p2")));
    let expected: BTreeSet<_> = [
        FieldPath::TilePanels(t("a")),
        FieldPath::TileActive(t("a")),
        FieldPath::TilePanels(t("b")),
        FieldPath::TileActive(t("b")),
    ]
    .into_iter()
    .collect();
    assert_eq!(applied.touched, expected);

    let last = LayoutOp::MovePanel {
        from: None,
        panel: p("p3"),
        to_tile: t("b"),
        index: 99,
    };
    let after_last = apply(&two_tiles(), &[last]).unwrap();
    let a = tile_of(&after_last.layout.tabs[0].root, "a").unwrap();
    assert_eq!(a.active, Some(p("p2")));
    let b = tile_of(&after_last.layout.tabs[0].root, "b").unwrap();
    assert_eq!(b.panels, vec![p("p4"), p("p3")]);

    let only = layout(split(
        0.5,
        tile("a", &["p1"], Some("p1")),
        tile("b", &[], None),
    ));
    let emptied = apply(
        &only,
        &[LayoutOp::MovePanel {
            from: None,
            panel: p("p1"),
            to_tile: t("b"),
            index: 0,
        }],
    )
    .unwrap();
    assert_eq!(
        tile_of(&emptied.layout.tabs[0].root, "a").unwrap().active,
        None
    );

    let kept = LayoutOp::MovePanel {
        from: None,
        panel: p("p1"),
        to_tile: t("b"),
        index: 0,
    };
    let non_active = apply(&two_tiles(), &[kept]).unwrap();
    assert_eq!(
        tile_of(&non_active.layout.tabs[0].root, "a")
            .unwrap()
            .active,
        Some(p("p2"))
    );
}

#[test]
fn split_tile_moves_panel_out_and_recomputes_active() {
    let op = LayoutOp::SplitTile {
        tile: t("a"),
        dir: SplitDir::V,
        new_tile: t("n"),
        ratio: 0.4,
        panel: Some(p("p2")),
        new_first: false,
    };
    let applied = apply(&two_tiles(), &[op]).unwrap();
    let a = tile_of(&applied.layout.tabs[0].root, "a").unwrap();
    assert_eq!(a.panels, vec![p("p1"), p("p3")]);
    assert_eq!(a.active, Some(p("p3")));
    let n = tile_of(&applied.layout.tabs[0].root, "n").unwrap();
    assert_eq!(n.panels, vec![p("p2")]);
    assert_eq!(n.active, Some(p("p2")));
    let expected: BTreeSet<_> = [
        FieldPath::Structure(LayoutTabId::main()),
        FieldPath::TilePanels(t("a")),
        FieldPath::TileActive(t("a")),
    ]
    .into_iter()
    .collect();
    assert_eq!(applied.touched, expected);

    let empty = LayoutOp::SplitTile {
        tile: t("b"),
        dir: SplitDir::H,
        new_tile: t("e"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    let applied = apply(&two_tiles(), &[empty]).unwrap();
    let e = tile_of(&applied.layout.tabs[0].root, "e").unwrap();
    assert!(e.panels.is_empty() && e.active.is_none());
    assert_eq!(
        applied.touched,
        [FieldPath::Structure(LayoutTabId::main())]
            .into_iter()
            .collect()
    );
}

#[test]
fn split_tile_new_first_puts_new_tile_first() {
    for dir in [SplitDir::H, SplitDir::V] {
        for panel in [None, Some(p("p2"))] {
            let split_a = |new_first| LayoutOp::SplitTile {
                tile: t("a"),
                dir,
                new_tile: t("n"),
                ratio: 0.3,
                panel: panel.clone(),
                new_first,
            };
            let second = apply(&two_tiles(), &[split_a(false)]).unwrap();
            let first = apply(&two_tiles(), &[split_a(true)]).unwrap();

            let SplitNode::Split(root) = &first.layout.tabs[0].root else {
                panic!("split")
            };
            let SplitNode::Split(inner) = &*root.a else {
                panic!("split")
            };
            assert_eq!((inner.dir, inner.ratio), (dir, 0.3));
            let (SplitNode::Tile(a), SplitNode::Tile(b)) = (&*inner.a, &*inner.b) else {
                panic!("two tiles")
            };
            assert_eq!((&a.id, &b.id), (&t("n"), &t("a")));
            assert_eq!(a.panels, panel.iter().cloned().collect::<Vec<_>>());
            assert_eq!(a.active, panel);
            assert_eq!(Some(b), tile_of(&second.layout.tabs[0].root, "a"));
            assert_eq!(first.touched, second.touched);
            assert_eq!(first.origins, second.origins);
        }
    }

    let mut current = default_layout();
    let mut tile_id = "main".to_string();
    let split_first = |tile: &str, new_tile: &str| LayoutOp::SplitTile {
        tile: t(tile),
        dir: SplitDir::H,
        new_tile: t(new_tile),
        ratio: 0.5,
        panel: None,
        new_first: true,
    };
    for level in 0..LAYOUT_MAX_DEPTH - 1 {
        let new_tile = format!("n{level}");
        current = apply(&current, &[split_first(&tile_id, &new_tile)])
            .unwrap()
            .layout;
        tile_id = new_tile;
    }
    assert_eq!(
        apply(&current, &[split_first(&tile_id, "deepest")]).unwrap_err(),
        LayoutError::TooDeep
    );
}

#[test]
fn split_tile_rejects_used_or_malformed_id() {
    let used = LayoutOp::SplitTile {
        tile: t("a"),
        dir: SplitDir::H,
        new_tile: t("b"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    assert_eq!(
        apply(&two_tiles(), &[used]).unwrap_err(),
        LayoutError::TileIdInUse(t("b"))
    );
    assert!(TileId::new("").is_err());
    assert!(TileId::new("bad\u{7}id").is_err());
    let foreign = LayoutOp::SplitTile {
        tile: t("a"),
        dir: SplitDir::H,
        new_tile: t("n"),
        ratio: 0.5,
        panel: Some(p("p4")),
        new_first: false,
    };
    assert!(matches!(
        apply(&two_tiles(), &[foreign]),
        Err(LayoutError::PanelNotInTile(..))
    ));
    let bad_ratio = LayoutOp::SplitTile {
        tile: t("a"),
        dir: SplitDir::H,
        new_tile: t("n"),
        ratio: 1.0,
        panel: None,
        new_first: false,
    };
    assert!(matches!(
        apply(&two_tiles(), &[bad_ratio]),
        Err(LayoutError::RatioOutOfRange(_))
    ));
}

#[test]
fn close_tile_touches_structure_panels_active() {
    let three = layout(split(
        0.5,
        tile("a", &["p1"], Some("p1")),
        split(0.3, tile("b", &["p2"], Some("p2")), tile("c", &[], None)),
    ));
    let applied = apply(&three, &[LayoutOp::CloseTile { tile: t("b") }]).unwrap();
    let SplitNode::Split(root) = &applied.layout.tabs[0].root else {
        panic!("split")
    };
    assert!(matches!(&*root.b, SplitNode::Tile(tile) if tile.id == t("c")));
    assert!(tile_of(&applied.layout.tabs[0].root, "b").is_none());
    let expected: BTreeSet<_> = [
        FieldPath::Structure(LayoutTabId::main()),
        FieldPath::TilePanels(t("b")),
        FieldPath::TileActive(t("b")),
    ]
    .into_iter()
    .collect();
    assert_eq!(applied.touched, expected);
}

#[test]
fn close_root_tile_rejected() {
    let result = apply(
        &default_layout(),
        &[LayoutOp::CloseTile { tile: t("main") }],
    );
    assert_eq!(result.unwrap_err(), LayoutError::CannotCloseRoot);
    let unknown = apply(&two_tiles(), &[LayoutOp::CloseTile { tile: t("zzz") }]);
    assert_eq!(unknown.unwrap_err(), LayoutError::UnknownTile(t("zzz")));
}

#[test]
fn ops_apply_atomically() {
    let before = two_tiles();
    let origins = identity_origins(&before);
    let ops = [
        LayoutOp::SetActive {
            tile: t("a"),
            panel: p("p1"),
        },
        LayoutOp::SetActive {
            tile: t("a"),
            panel: p("nope"),
        },
    ];
    assert!(apply_ops(&before, &origins, &ops).is_err());
    assert_eq!(before, two_tiles());
    assert_eq!(origins, identity_origins(&before));
    let invalid_at_end = [LayoutOp::SetRatio {
        leaves: key(&["a", "b"]).0,
        ratio: 2.0,
    }];
    assert!(matches!(
        apply_ops(&before, &origins, &invalid_at_end),
        Err(LayoutError::RatioOutOfRange(_))
    ));
    let transient = [
        LayoutOp::SetRatio {
            leaves: key(&["a", "b"]).0,
            ratio: 2.0,
        },
        LayoutOp::SetRatio {
            leaves: key(&["a", "b"]).0,
            ratio: 0.9,
        },
    ];
    assert!(apply_ops(&before, &origins, &transient).is_ok());
}

#[test]
fn ops_exceeding_depth_rejected() {
    let mut current = default_layout();
    let mut tile_id = "main".to_string();
    for level in 0..LAYOUT_MAX_DEPTH - 1 {
        let new_tile = format!("n{level}");
        let op = LayoutOp::SplitTile {
            tile: t(&tile_id),
            dir: SplitDir::H,
            new_tile: t(&new_tile),
            ratio: 0.5,
            panel: None,
            new_first: false,
        };
        current = apply(&current, &[op]).unwrap().layout;
        tile_id = new_tile;
    }
    validate_layout(&current).unwrap();
    let one_more = LayoutOp::SplitTile {
        tile: t(&tile_id),
        dir: SplitDir::H,
        new_tile: t("deepest"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    assert_eq!(
        apply(&current, &[one_more]).unwrap_err(),
        LayoutError::TooDeep
    );
}

/// `layout` padded with an unknown key so it encodes to `size` bytes.
fn padded_to(layout: &SpaceLayout, size: usize) -> SpaceLayout {
    let mut padded = layout.clone();
    padded.extra.insert("pad".to_string(), json!(""));
    let bare = encode_layout(&padded).unwrap().len();
    padded
        .extra
        .insert("pad".to_string(), json!("x".repeat(size - bare)));
    assert_eq!(encode_layout(&padded).unwrap().len(), size);
    padded
}

#[test]
fn ops_exceeding_size_cap_rejected() {
    let op = LayoutOp::SplitTile {
        tile: t("main"),
        dir: SplitDir::H,
        new_tile: t("n"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    let small = padded_to(&default_layout(), 1_000);
    let grown = encode_layout(&apply(&small, std::slice::from_ref(&op)).unwrap().layout)
        .unwrap()
        .len()
        - 1_000;
    // The op takes a valid layout to exactly the cap, and one byte more is over it.
    let at_cap = padded_to(&default_layout(), LAYOUT_MAX_BYTES - grown);
    let applied = apply(&at_cap, std::slice::from_ref(&op)).unwrap().layout;
    assert_eq!(encode_layout(&applied).unwrap().len(), LAYOUT_MAX_BYTES);
    let over = padded_to(&default_layout(), LAYOUT_MAX_BYTES - grown + 1);
    validate_layout(&over).unwrap();
    assert_eq!(
        apply(&over, &[op]).unwrap_err(),
        LayoutError::TooLarge(LAYOUT_MAX_BYTES + 1)
    );
}

#[test]
fn origin_map_tracks_split_and_close() {
    let base = layout(split(
        0.5,
        tile("a", &[], None),
        split(0.5, tile("b", &[], None), tile("c", &[], None)),
    ));
    let origins = identity_origins(&base);
    assert_eq!(
        origins.get(&key(&["a", "b", "c"])),
        Some(&Some(key(&["a", "b", "c"])))
    );
    assert_eq!(
        origins.get(&key(&["b", "c"])),
        Some(&Some(key(&["b", "c"])))
    );

    let split_b = LayoutOp::SplitTile {
        tile: t("b"),
        dir: SplitDir::V,
        new_tile: t("n"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    let after_split = apply_ops(&base, &origins, &[split_b]).unwrap();
    let origins = after_split.origins;
    assert_eq!(origins.get(&key(&["b", "n"])), Some(&None));
    assert_eq!(
        origins.get(&key(&["b", "c", "n"])),
        Some(&Some(key(&["b", "c"])))
    );
    assert_eq!(
        origins.get(&key(&["a", "b", "c", "n"])),
        Some(&Some(key(&["a", "b", "c"])))
    );
    assert_eq!(origins.len(), 3);

    let set_new = LayoutOp::SetRatio {
        leaves: key(&["b", "n"]).0,
        ratio: 0.7,
    };
    let touched_new = apply_ops(&after_split.layout, &origins, &[set_new]).unwrap();
    assert!(touched_new.touched.is_empty());
    let set_ancestor = LayoutOp::SetRatio {
        leaves: key(&["b", "c", "n"]).0,
        ratio: 0.6,
    };
    let touched_ancestor = apply_ops(&after_split.layout, &origins, &[set_ancestor]).unwrap();
    assert_eq!(
        touched_ancestor.touched,
        [FieldPath::Ratio(key(&["b", "c"]))].into_iter().collect()
    );

    let close_c = LayoutOp::CloseTile { tile: t("c") };
    let after_close = apply_ops(&after_split.layout, &origins, &[close_c]).unwrap();
    let origins = after_close.origins;
    assert_eq!(origins.get(&key(&["b", "n"])), Some(&None));
    assert_eq!(
        origins.get(&key(&["a", "b", "n"])),
        Some(&Some(key(&["a", "b", "c"])))
    );
    assert_eq!(origins.len(), 2);
}

#[test]
fn diff_fields_reports_ratio_active_panels_structure() {
    let disk = two_tiles();
    assert!(diff_fields(&disk, &disk).is_empty());

    let mut changed = two_tiles();
    let SplitNode::Split(root) = &mut changed.tabs[0].root else {
        panic!("split")
    };
    root.ratio = 0.7;
    if let SplitNode::Tile(a) = &mut *root.a {
        a.active = Some(p("p1"));
    }
    if let SplitNode::Tile(b) = &mut *root.b {
        b.panels.push(p("p5"));
    }
    let expected: BTreeSet<_> = [
        FieldPath::Ratio(key(&["a", "b"])),
        FieldPath::TileActive(t("a")),
        FieldPath::TilePanels(t("b")),
    ]
    .into_iter()
    .collect();
    assert_eq!(diff_fields(&disk, &changed), expected);

    let closed = apply(&disk, &[LayoutOp::CloseTile { tile: t("b") }])
        .unwrap()
        .layout;
    assert!(diff_fields(&disk, &closed).contains(&FieldPath::Structure(LayoutTabId::main())));

    let mut turned = two_tiles();
    let SplitNode::Split(root) = &mut turned.tabs[0].root else {
        panic!("split")
    };
    root.dir = SplitDir::V;
    assert_eq!(
        diff_fields(&disk, &turned),
        [FieldPath::Structure(LayoutTabId::main())]
            .into_iter()
            .collect()
    );

    let mut swapped = two_tiles();
    let SplitNode::Split(root) = &mut swapped.tabs[0].root else {
        panic!("split")
    };
    std::mem::swap(&mut root.a, &mut root.b);
    assert_eq!(
        diff_fields(&disk, &swapped),
        [FieldPath::Structure(LayoutTabId::main())]
            .into_iter()
            .collect()
    );

    let mut extra = two_tiles();
    extra.extra.insert("k".to_string(), json!(1));
    assert_eq!(
        diff_fields(&disk, &extra),
        BTreeSet::from([FieldPath::Extra])
    );
}

#[test]
fn s1_groups_only_diff_is_extra() {
    let disk = two_tiles();
    let mut edited = disk.clone();
    edited.extra.insert(
        "groups".to_string(),
        json!([{ "id": "g", "plugin": "github@1" }]),
    );
    assert_eq!(
        diff_fields(&disk, &edited),
        BTreeSet::from([FieldPath::Extra])
    );
}

fn add(panel: &str, tile: Option<&str>, activate: bool) -> LayoutOp {
    LayoutOp::AddPanel {
        panel: p(panel),
        tile: tile.map(t),
        activate,
    }
}

fn remove(panel: &str) -> LayoutOp {
    LayoutOp::RemovePanel {
        panel: p(panel),
        tile: None,
    }
}

fn panels_of(layout: &SpaceLayout, id: &str) -> Vec<String> {
    tile_of(&layout.tabs[0].root, id)
        .unwrap()
        .panels
        .iter()
        .map(|panel| panel.as_str().to_string())
        .collect()
}

#[test]
fn add_panel_appends_to_the_hinted_tile_and_activates_it() {
    let applied = apply(&two_tiles(), &[add("p9", Some("b"), true)]).unwrap();
    let b = tile_of(&applied.layout.tabs[0].root, "b").unwrap();
    assert_eq!(panels_of(&applied.layout, "b"), ["p4", "p9"]);
    assert_eq!(b.active, Some(p("p9")));
    assert_eq!(panels_of(&applied.layout, "a"), ["p1", "p2", "p3"]);

    let quiet = apply(&two_tiles(), &[add("p9", Some("b"), false)]).unwrap();
    assert_eq!(panels_of(&quiet.layout, "b"), ["p4", "p9"]);
    assert_eq!(
        tile_of(&quiet.layout.tabs[0].root, "b").unwrap().active,
        Some(p("p4"))
    );

    let empty = layout(split(
        0.5,
        tile("a", &[], None),
        tile("b", &["p4"], Some("p4")),
    ));
    let applied = apply(&empty, &[add("p9", Some("a"), false)]).unwrap();
    assert_eq!(
        tile_of(&applied.layout.tabs[0].root, "a").unwrap().active,
        Some(p("p9"))
    );

    let held = apply(&two_tiles(), &[add("p1", Some("b"), true)]);
    assert!(matches!(held, Err(LayoutError::PanelInLayout(id)) if id == p("p1")));
    assert_eq!(
        LayoutError::PanelInLayout(p("p1")).to_string(),
        "panel p1 is already in the layout"
    );
}

#[test]
fn with_no_hint_the_first_tile_in_tree_order_gets_it() {
    // Tile `z` is first in tree order, tile `a` sorts first by ID.
    let tree = layout(split(
        0.5,
        split(0.5, tile("z", &["p1"], Some("p1")), tile("y", &[], None)),
        tile("a", &["p2"], Some("p2")),
    ));
    let applied = apply(&tree, &[add("p9", None, true)]).unwrap();
    assert_eq!(panels_of(&applied.layout, "z"), ["p1", "p9"]);
    assert_eq!(panels_of(&applied.layout, "a"), ["p2"]);
    assert_eq!(
        applied.touched,
        [FieldPath::TilePanels(t("z")), FieldPath::TileActive(t("z"))]
            .into_iter()
            .collect()
    );
    assert_eq!(combined::core::first_tile(&tree.tabs[0].root).id, t("z"));
}

#[test]
fn a_hint_naming_no_tile_falls_back_to_the_first_tile() {
    let applied = apply(&two_tiles(), &[add("p9", Some("nope"), true)]).unwrap();
    assert_eq!(panels_of(&applied.layout, "a"), ["p1", "p2", "p3", "p9"]);
    assert_eq!(
        combined::core::target_tile(&two_tiles(), Some(&t("nope")))
            .unwrap()
            .id,
        t("a")
    );
    assert_eq!(
        combined::core::target_tile(&two_tiles(), Some(&t("b")))
            .unwrap()
            .id,
        t("b")
    );
}

#[test]
fn add_and_remove_panel_never_change_the_tiles() {
    let tiles = |layout: &SpaceLayout| {
        let mut flat = Vec::new();
        fn walk(node: &SplitNode, out: &mut Vec<String>) {
            match node {
                SplitNode::Tile(tile) => out.push(tile.id.as_str().to_string()),
                SplitNode::Split(split) => {
                    walk(&split.a, out);
                    walk(&split.b, out);
                }
            }
        }
        walk(&layout.tabs[0].root, &mut flat);
        flat
    };
    let before = two_tiles();
    let added = apply(&before, &[add("p9", None, true)]).unwrap();
    assert_eq!(tiles(&added.layout), tiles(&before));
    assert!(!added
        .touched
        .contains(&FieldPath::Structure(LayoutTabId::main())));
    let removed = apply(&before, &[remove("p4")]).unwrap();
    assert_eq!(tiles(&removed.layout), tiles(&before));

    // RemovePanel moves active to the panel now at its index, else the one before, else none.
    let middle = apply(&before, &[remove("p2")]).unwrap();
    assert_eq!(
        tile_of(&middle.layout.tabs[0].root, "a").unwrap().active,
        Some(p("p3"))
    );
    let end = apply(&before, &[set_active_op("a", "p3"), remove("p3")]).unwrap();
    assert_eq!(
        tile_of(&end.layout.tabs[0].root, "a").unwrap().active,
        Some(p("p2"))
    );
    assert_eq!(
        tile_of(&removed.layout.tabs[0].root, "b").unwrap().active,
        None
    );
    let inactive = apply(&before, &[remove("p1")]).unwrap();
    assert_eq!(
        tile_of(&inactive.layout.tabs[0].root, "a").unwrap().active,
        Some(p("p2"))
    );
    assert!(matches!(
        apply(&before, &[remove("nope")]),
        Err(LayoutError::UnknownPanel(_))
    ));
}

fn set_active_op(tile: &str, panel: &str) -> LayoutOp {
    LayoutOp::SetActive {
        tile: t(tile),
        panel: p(panel),
    }
}

#[test]
fn panel_ops_touch_only_the_target_tiles_fields() {
    let before = two_tiles();
    let only = |tile: &str| -> BTreeSet<FieldPath> {
        [
            FieldPath::TilePanels(t(tile)),
            FieldPath::TileActive(t(tile)),
        ]
        .into_iter()
        .collect()
    };
    assert_eq!(
        apply(&before, &[add("p9", Some("b"), false)])
            .unwrap()
            .touched,
        only("b")
    );
    assert_eq!(
        apply(&before, &[add("p9", None, true)]).unwrap().touched,
        only("a")
    );
    assert_eq!(apply(&before, &[remove("p4")]).unwrap().touched, only("b"));
    let applied = apply(&before, &[add("p9", Some("b"), true)]).unwrap();
    let changed = diff_fields(&before, &applied.layout);
    assert_eq!(changed, only("b"));
}

#[test]
fn reserved_terminal_tab_ids_are_ordinary_panel_ids() {
    let pinned = ".terminal/instance/7";
    let applied = apply(
        &two_tiles(),
        &[
            add(".active-terminal", Some("a"), false),
            add(pinned, Some("b"), true),
        ],
    )
    .unwrap();
    assert_eq!(
        panels_of(&applied.layout, "a"),
        ["p1", "p2", "p3", ".active-terminal"]
    );
    assert_eq!(panels_of(&applied.layout, "b"), ["p4", pinned]);
    assert_eq!(
        tile_of(&applied.layout.tabs[0].root, "b").unwrap().active,
        Some(p(pinned))
    );

    let active = LayoutOp::SetActive {
        tile: t("b"),
        panel: p(".active-terminal"),
    };
    assert!(matches!(
        apply(&applied.layout, &[active]),
        Err(LayoutError::PanelNotInTile(..))
    ));
    let moved = LayoutOp::MovePanel {
        from: None,
        panel: p(pinned),
        to_tile: t("a"),
        index: 0,
    };
    let moved = apply(&applied.layout, &[moved]).unwrap().layout;
    assert_eq!(panels_of(&moved, "a")[0], pinned);
    let removed = apply(&moved, &[remove(pinned), remove(".active-terminal")])
        .unwrap()
        .layout;
    assert_eq!(panels_of(&removed, "a"), ["p1", "p2", "p3"]);

    let twice = apply(
        &two_tiles(),
        &[add(pinned, None, true), add(pinned, Some("b"), true)],
    );
    assert!(matches!(twice, Err(LayoutError::PanelInLayout(id)) if id == p(pinned)));
}

#[test]
fn split_then_add_into_the_new_tile_in_one_batch() {
    let pinned = ".terminal/instance/7";
    let split = LayoutOp::SplitTile {
        tile: t("a"),
        dir: SplitDir::H,
        new_tile: t("n"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    let applied = apply(&two_tiles(), &[split, add(pinned, Some("n"), true)]).unwrap();
    assert_eq!(panels_of(&applied.layout, "n"), [pinned]);
    assert_eq!(
        tile_of(&applied.layout.tabs[0].root, "n").unwrap().active,
        Some(p(pinned))
    );
    assert_eq!(panels_of(&applied.layout, "a"), ["p1", "p2", "p3"]);
    assert!(applied
        .touched
        .contains(&FieldPath::Structure(LayoutTabId::main())));
    assert!(applied.touched.contains(&FieldPath::TilePanels(t("n"))));
}

// Layout tabs

const FOLLOW: &str = ".active-terminal";
const PINNED: &str = ".terminal/core/t1";

fn tab_id(id: &str) -> LayoutTabId {
    LayoutTabId::new(id).unwrap()
}

fn tab(id: &str, root: SplitNode) -> LayoutTab {
    LayoutTab {
        id: tab_id(id),
        name: None,
        root,
        extra: Map::new(),
    }
}

fn tabbed(tabs: Vec<LayoutTab>) -> SpaceLayout {
    SpaceLayout {
        tabs,
        extra: Map::new(),
    }
}

/// Tab `main`: `a` | `b`. Tab `two`: `c` over `d`, each holding a copy of the pinned terminal
/// and of the follow-active tab that `main` also holds.
fn two_tabs() -> SpaceLayout {
    tabbed(vec![
        tab(
            "main",
            split(
                0.5,
                tile("a", &["p1", FOLLOW], Some("p1")),
                tile("b", &[PINNED], Some(PINNED)),
            ),
        ),
        tab(
            "two",
            split(
                0.5,
                tile("c", &[FOLLOW, "p2"], Some("p2")),
                tile("d", &[PINNED], Some(PINNED)),
            ),
        ),
    ])
}

fn tab_ids(layout: &SpaceLayout) -> Vec<&str> {
    layout.tabs.iter().map(|tab| tab.id.as_str()).collect()
}

fn held_by(layout: &SpaceLayout, id: &str) -> Vec<String> {
    let tile = layout
        .tabs
        .iter()
        .find_map(|tab| tile_of(&tab.root, id))
        .unwrap();
    tile.panels
        .iter()
        .map(|panel| panel.as_str().to_string())
        .collect()
}

fn move_panel(panel: &str, from: Option<&str>, to: &str) -> LayoutOp {
    LayoutOp::MovePanel {
        panel: p(panel),
        from: from.map(t),
        to_tile: t(to),
        index: 9,
    }
}

fn remove_from(panel: &str, tile: &str) -> LayoutOp {
    LayoutOp::RemovePanel {
        panel: p(panel),
        tile: Some(t(tile)),
    }
}

fn add_tab(id: &str, tile: &str) -> LayoutOp {
    LayoutOp::AddTab {
        new_tab: tab_id(id),
        new_tile: t(tile),
    }
}

fn rename(id: &str, name: Option<&str>) -> LayoutOp {
    LayoutOp::RenameTab {
        tab: tab_id(id),
        name: name.map(str::to_string),
    }
}

fn close_tab(id: &str) -> LayoutOp {
    LayoutOp::CloseTab { tab: tab_id(id) }
}

fn move_tab(id: &str, index: usize) -> LayoutOp {
    LayoutOp::MoveTab {
        tab: tab_id(id),
        index,
    }
}

fn tile_fields(ids: &[&str]) -> BTreeSet<FieldPath> {
    ids.iter()
        .flat_map(|id| [FieldPath::TilePanels(t(id)), FieldPath::TileActive(t(id))])
        .collect()
}

fn named(ids: &[&str]) -> BTreeSet<LayoutTabId> {
    ids.iter().map(|id| tab_id(id)).collect()
}

#[test]
fn tile_and_split_ops_reach_any_tab() {
    let applied = apply(
        &two_tabs(),
        &[
            LayoutOp::SetActive {
                tile: t("c"),
                panel: p(FOLLOW),
            },
            LayoutOp::SetRatio {
                leaves: key(&["c", "d"]).0,
                ratio: 0.3,
            },
        ],
    )
    .unwrap();
    let SplitNode::Split(second) = &applied.layout.tabs[1].root else {
        panic!("not a split");
    };
    assert_eq!(second.ratio, 0.3);
    assert_eq!(
        applied.touched,
        BTreeSet::from([
            FieldPath::TileActive(t("c")),
            FieldPath::Ratio(key(&["c", "d"]))
        ])
    );
    assert_eq!(applied.reach[0].tabs, named(&["two"]));
    assert_eq!(applied.reach[1].tabs, named(&["two"]));
}

#[test]
fn a_split_touches_its_own_tab_and_takes_an_id_unused_in_every_tab() {
    let split_c = |new_tile: &str| LayoutOp::SplitTile {
        tile: t("c"),
        dir: SplitDir::V,
        new_tile: t(new_tile),
        ratio: 0.5,
        panel: None,
        new_first: false,
    };
    let applied = apply(&two_tabs(), &[split_c("n")]).unwrap();
    assert_eq!(
        applied.touched,
        BTreeSet::from([FieldPath::Structure(tab_id("two"))])
    );
    assert_eq!(
        apply(&two_tabs(), &[split_c("a")]).unwrap_err(),
        LayoutError::TileIdInUse(t("a"))
    );
}

#[test]
fn close_tile_is_refused_on_any_tabs_root() {
    let layout = tabbed(vec![
        tab("main", tile("a", &[], None)),
        tab("two", tile("c", &[], None)),
    ]);
    for id in ["a", "c"] {
        let refused = apply(&layout, &[LayoutOp::CloseTile { tile: t(id) }]).unwrap_err();
        assert_eq!(refused, LayoutError::CannotCloseRoot);
    }
    let applied = apply(&two_tabs(), &[LayoutOp::CloseTile { tile: t("d") }]).unwrap();
    assert!(applied
        .touched
        .contains(&FieldPath::Structure(tab_id("two"))));
    assert!(matches!(applied.layout.tabs[1].root, SplitNode::Tile(_)));
}

#[test]
fn add_panel_holds_a_data_panel_once_and_a_terminal_tab_once_per_tab() {
    let data = apply(&two_tabs(), &[add("p2", Some("a"), true)]);
    assert_eq!(data.unwrap_err(), LayoutError::PanelInLayout(p("p2")));
    let terminal = apply(&two_tabs(), &[add(FOLLOW, Some("d"), true)]);
    assert_eq!(terminal.unwrap_err(), LayoutError::PanelInLayout(p(FOLLOW)));

    let applied = apply(
        &two_tabs(),
        &[
            remove_from(FOLLOW, "c"),
            add(FOLLOW, Some("d"), true),
            add("p9", None, true),
        ],
    )
    .unwrap();
    assert_eq!(held_by(&applied.layout, "d"), [PINNED, FOLLOW]);
    assert_eq!(held_by(&applied.layout, "a"), ["p1", FOLLOW, "p9"]);
    assert_eq!(applied.reach[1].tabs, named(&["two"]));
    assert_eq!(applied.reach[2].tabs, named(&["main"]));
}

#[test]
fn move_panel_takes_the_copy_its_source_names() {
    let base = apply(&two_tabs(), &[remove_from(FOLLOW, "a")])
        .unwrap()
        .layout;
    let applied = apply(&base, &[move_panel(FOLLOW, Some("c"), "b")]).unwrap();
    assert_eq!(held_by(&applied.layout, "b"), [PINNED, FOLLOW]);
    assert_eq!(held_by(&applied.layout, "c"), ["p2"]);
    assert_eq!(applied.touched, tile_fields(&["b", "c"]));
    assert_eq!(applied.reach[0].tabs, named(&["main", "two"]));

    let first = apply(&two_tabs(), &[move_panel(FOLLOW, None, "b")]).unwrap();
    assert_eq!(held_by(&first.layout, "a"), ["p1"]);
    assert_eq!(held_by(&first.layout, "c"), [FOLLOW, "p2"]);

    // Within one tile, the move only reorders.
    let kept = apply(&two_tabs(), &[move_panel(FOLLOW, Some("c"), "c")]).unwrap();
    assert_eq!(held_by(&kept.layout, "c"), ["p2", FOLLOW]);
}

#[test]
fn move_panel_is_refused_for_what_it_cant_take_or_put() {
    let refused = |op: LayoutOp| apply(&two_tabs(), &[op]).unwrap_err();
    assert_eq!(
        refused(move_panel("p1", Some("c"), "d")),
        LayoutError::PanelNotInTile(t("c"), p("p1"))
    );
    assert_eq!(
        refused(move_panel("p1", Some("nope"), "d")),
        LayoutError::UnknownTile(t("nope"))
    );
    assert_eq!(
        refused(move_panel("p1", None, "nope")),
        LayoutError::UnknownTile(t("nope"))
    );
    assert_eq!(
        refused(move_panel("gone", None, "a")),
        LayoutError::UnknownPanel(p("gone"))
    );
    // Another tile of the target's tab holds the terminal, from within it or from outside.
    for (from, to) in [("c", "b"), ("c", "a"), ("d", "a")] {
        let panel = if from == "d" { PINNED } else { FOLLOW };
        assert_eq!(
            refused(move_panel(panel, Some(from), to)),
            LayoutError::PanelInLayout(p(panel)),
            "{from} to {to}"
        );
    }
}

#[test]
fn removing_or_moving_one_copy_of_a_terminal_leaves_the_other_tabs_copy() {
    let removed = apply(&two_tabs(), &[remove_from(PINNED, "d")]).unwrap();
    assert_eq!(held_by(&removed.layout, "b"), [PINNED]);
    assert!(held_by(&removed.layout, "d").is_empty());
    assert_eq!(removed.touched, tile_fields(&["d"]));
    assert_eq!(removed.reach[0].tabs, named(&["two"]));

    let moved = apply(&two_tabs(), &[move_panel(PINNED, Some("d"), "c")]).unwrap();
    assert_eq!(held_by(&moved.layout, "b"), [PINNED]);
    assert_eq!(held_by(&moved.layout, "c"), [FOLLOW, "p2", PINNED]);

    assert_eq!(
        apply(&two_tabs(), &[remove_from("p2", "a")]).unwrap_err(),
        LayoutError::PanelNotInTile(t("a"), p("p2"))
    );
    // Without a tile, the first holder in tab order loses it.
    let first = apply(&two_tabs(), &[remove(PINNED)]).unwrap();
    assert!(held_by(&first.layout, "b").is_empty());
    assert_eq!(held_by(&first.layout, "d"), [PINNED]);
}

#[test]
fn add_tab_appends_an_unnamed_tab_with_the_follow_active_terminal() {
    let applied = apply(&two_tabs(), &[add_tab("three", "n")]).unwrap();
    assert_eq!(tab_ids(&applied.layout), ["main", "two", "three"]);
    assert_eq!(applied.layout.tabs[2].name, None);
    assert_eq!(held_by(&applied.layout, "n"), [FOLLOW]);
    assert_eq!(
        applied.touched,
        BTreeSet::from([FieldPath::Tab(tab_id("three"))])
    );
    assert_eq!(applied.reach[0].tabs, named(&["three"]));

    assert_eq!(
        apply(&two_tabs(), &[add_tab("two", "n")]).unwrap_err(),
        LayoutError::TabIdInUse(tab_id("two"))
    );
    assert_eq!(
        apply(&two_tabs(), &[add_tab("three", "d")]).unwrap_err(),
        LayoutError::TileIdInUse(t("d"))
    );
}

#[test]
fn a_seventeenth_tab_is_refused() {
    let adds: Vec<LayoutOp> = (1..16)
        .map(|n| add_tab(&format!("lt-{n}"), &format!("t-{n}")))
        .collect();
    let full = apply(&default_layout(), &adds).unwrap().layout;
    assert_eq!(full.tabs.len(), 16);
    let refused = apply(&full, &[add_tab("lt-16", "t-16")]).unwrap_err();
    assert_eq!(refused, LayoutError::TooManyTabs(17));
    assert_eq!(
        refused.to_string(),
        "the layout has 17 tabs; the limit is 16"
    );
}

#[test]
fn rename_tab_sets_and_clears_the_name() {
    let named_two = apply(&two_tabs(), &[rename("two", Some("Review"))]).unwrap();
    assert_eq!(named_two.layout.tabs[1].name.as_deref(), Some("Review"));
    assert_eq!(
        named_two.touched,
        BTreeSet::from([FieldPath::TabName(tab_id("two"))])
    );
    let cleared = apply(&named_two.layout, &[rename("two", None)]).unwrap();
    assert_eq!(cleared.layout.tabs[1].name, None);

    let refused = apply(&two_tabs(), &[rename("nope", Some("x"))]).unwrap_err();
    assert_eq!(refused, LayoutError::UnknownTab(tab_id("nope")));
    assert_eq!(refused.to_string(), "there is no tab nope");
    for name in ["", " ", "a\nb", &"x".repeat(65)] {
        let refused = apply(&two_tabs(), &[rename("two", Some(name))]).unwrap_err();
        assert_eq!(refused, LayoutError::InvalidTabName, "{name:?}");
    }
}

#[test]
fn close_tab_touches_everything_it_held_and_drops_its_splits_origins() {
    let applied = apply(&two_tabs(), &[close_tab("two")]).unwrap();
    assert_eq!(tab_ids(&applied.layout), ["main"]);
    let mut touched = tile_fields(&["c", "d"]);
    touched.insert(FieldPath::Tab(tab_id("two")));
    touched.insert(FieldPath::Structure(tab_id("two")));
    assert_eq!(applied.touched, touched);
    assert_eq!(applied.reach[0].tabs, named(&["two"]));
    assert_eq!(
        applied.origins,
        identity_origins(&applied.layout),
        "only the kept tab's split is left"
    );

    let refused = apply(&applied.layout, &[close_tab("main")]).unwrap_err();
    assert_eq!(refused, LayoutError::CannotCloseLastTab);
    assert_eq!(refused.to_string(), "the only tab can't be closed");
    assert_eq!(
        apply(&two_tabs(), &[close_tab("nope")]).unwrap_err(),
        LayoutError::UnknownTab(tab_id("nope"))
    );
}

#[test]
fn move_tab_counts_without_the_moved_tab_and_clamps() {
    let base = apply(&two_tabs(), &[add_tab("three", "n")]).unwrap().layout;
    for (tab, index, order) in [
        ("main", 1, ["two", "main", "three"]),
        ("main", 99, ["two", "three", "main"]),
        ("three", 0, ["three", "main", "two"]),
    ] {
        let applied = apply(&base, &[move_tab(tab, index)]).unwrap();
        assert_eq!(tab_ids(&applied.layout), order, "{tab} to {index}");
        assert_eq!(applied.touched, BTreeSet::from([FieldPath::TabOrder]));
    }
    assert_eq!(
        apply(&base, &[move_tab("nope", 0)]).unwrap_err(),
        LayoutError::UnknownTab(tab_id("nope"))
    );
}

#[test]
fn diff_fields_tells_tabs_names_and_order_apart() {
    let disk = apply(&two_tabs(), &[add_tab("three", "n")]).unwrap().layout;
    let changed = |ops: &[LayoutOp]| diff_fields(&disk, &apply(&disk, ops).unwrap().layout);

    assert_eq!(
        changed(&[close_tab("two")]),
        BTreeSet::from([FieldPath::Tab(tab_id("two"))])
    );
    assert_eq!(
        changed(&[add_tab("four", "m")]),
        BTreeSet::from([FieldPath::Tab(tab_id("four"))])
    );
    assert_eq!(
        changed(&[rename("two", Some("x"))]),
        BTreeSet::from([FieldPath::TabName(tab_id("two"))])
    );
    assert_eq!(
        changed(&[move_tab("three", 0)]),
        BTreeSet::from([FieldPath::TabOrder])
    );
    assert_eq!(
        changed(&[remove_from("p2", "c")]),
        tile_fields(&["c"]),
        "a tile in a later tab is compared"
    );
    assert_eq!(
        changed(&[LayoutOp::CloseTile { tile: t("d") }]),
        BTreeSet::from([FieldPath::Structure(tab_id("two"))])
    );

    let mut edited = disk.clone();
    edited.tabs[2]
        .extra
        .insert("color".to_string(), json!("red"));
    assert_eq!(
        diff_fields(&disk, &edited),
        BTreeSet::from([FieldPath::Extra])
    );
}

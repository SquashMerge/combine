//! The layout sync: debounce, self-write detection, conflicts, invalid files and read-only
//! projects.

mod layout_support;

use combined::core::{
    apply_ops, diff_fields, identity_origins, layout_snapshot, ConnectionId, FieldPath,
    LayoutEffect, LayoutOp, LayoutRead, LayoutTiming, LayoutWritten, MutateError, SplitKey,
    WatchError, WriteStart, LAYOUT_MAX_BYTES,
};
use combined::model::{LayoutRevision, Millis, SpaceId, SpaceLayout, SplitNode};
use layout_support::*;
use serde_json::{json, Value};

fn two_tiles() -> SpaceLayout {
    layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        tile("b", &["p4"], Some("p4")),
    ))
}

fn with_ratio(layout: &SpaceLayout, ratio: f64) -> SpaceLayout {
    let mut layout = layout.clone();
    if let SplitNode::Split(split) = &mut layout.tabs[0].root {
        split.ratio = ratio;
    }
    layout
}

fn root_ratio(layout: &SpaceLayout) -> f64 {
    match &layout.tabs[0].root {
        SplitNode::Split(split) => split.ratio,
        SplitNode::Tile(_) => panic!("the root is a tile"),
    }
}

fn find_tile<'a>(node: &'a SplitNode, id: &str) -> Option<&'a combined::model::Tile> {
    match node {
        SplitNode::Tile(tile) => (tile.id.as_str() == id).then_some(tile),
        SplitNode::Split(split) => find_tile(&split.a, id).or_else(|| find_tile(&split.b, id)),
    }
}

fn active_of(layout: &SpaceLayout, id: &str) -> Option<String> {
    find_tile(&layout.tabs[0].root, id)?
        .active
        .as_ref()
        .map(|panel| panel.as_str().to_string())
}

fn with_active(layout: &SpaceLayout, id: &str, panel: &str) -> SpaceLayout {
    let mut layout = layout.clone();
    fn walk(node: &mut SplitNode, id: &str, panel: &str) {
        match node {
            SplitNode::Tile(tile) if tile.id.as_str() == id => tile.active = Some(p(panel)),
            SplitNode::Tile(_) => {}
            SplitNode::Split(split) => {
                walk(&mut split.a, id, panel);
                walk(&mut split.b, id, panel);
            }
        }
    }
    walk(&mut layout.tabs[0].root, id, panel);
    layout
}

fn write_effects(effects: &[LayoutEffect]) -> Vec<(String, usize)> {
    effects
        .iter()
        .filter_map(|effect| match effect {
            LayoutEffect::Write {
                space, op_count, ..
            } => Some((space.0.clone(), *op_count)),
            _ => None,
        })
        .collect()
}

fn alternate(n: u64) -> Vec<LayoutOp> {
    vec![set_active(
        "a",
        if n.is_multiple_of(2) { "p3" } else { "p1" },
    )]
}

// AC2: debounce

#[test]
fn burst_of_mutations_produces_one_write() {
    let mut sim = Sim::open(&two_tiles());
    for n in 0..3 {
        sim.mutate(alternate(n), Millis(n * 100)).unwrap();
    }
    sim.layouts.tick(Millis(699));
    assert!(sim.layouts.take_effects().is_empty());
    sim.layouts.tick(Millis(700));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 3)]);
    sim.layouts.tick(Millis(10_000));
    assert!(sim.layouts.take_effects().is_empty());
}

#[test]
fn trailing_deadline_moves_with_each_mutation() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(500)));
    sim.mutate(alternate(1), Millis(300)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(800)));
}

#[test]
fn max_wait_forces_write_during_continuous_burst() {
    let mut sim = Sim::open(&two_tiles());
    for n in 0..5 {
        sim.mutate(alternate(n), Millis(n * 400)).unwrap();
        sim.layouts.tick(Millis(n * 400));
        assert!(sim.layouts.take_effects().is_empty());
    }
    sim.mutate(alternate(5), Millis(2_000 - 1)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(2_000)));
    sim.layouts.tick(Millis(2_000));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 6)]);
}

#[test]
fn watch_switch_flushes_immediately() {
    let mut sim = Sim::open(&two_tiles());
    sim.disk.insert(space("other"), bytes_of(&two_tiles()));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.layouts
        .watch(MAIN, space("other"), 2, true, Millis(10))
        .unwrap();
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
    assert!(effects.contains(&LayoutEffect::Read {
        space: space("other")
    }));
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn unwatch_flushes_immediately() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.layouts.unwatch(MAIN, Millis(10));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
}

#[test]
fn disconnect_flushes_immediately() {
    let mut sim = Sim::open(&two_tiles());
    sim.watch(ConnectionId(2), "main", Millis(0));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.layouts.unwatch(MAIN, Millis(10));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
    assert_eq!(sim.layouts.subscribers(&space("main")), [ConnectionId(2)]);
}

#[test]
fn flush_all_writes_every_pending_space() {
    let mut sim = Sim::open(&two_tiles());
    sim.disk.insert(space("other"), bytes_of(&two_tiles()));
    sim.watch(ConnectionId(2), "other", Millis(0));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    let base = sim.revision("other");
    sim.layouts
        .mutate(
            ConnectionId(2),
            &space("other"),
            1,
            base,
            alternate(0),
            Millis(0),
        )
        .unwrap();
    sim.layouts.flush_all(Millis(1));
    let mut writes = write_effects(&sim.layouts.take_effects());
    writes.sort();
    assert_eq!(writes, [("main".to_string(), 1), ("other".to_string(), 1)]);
}

#[test]
fn no_write_until_first_mutation() {
    let mut sim = Sim::open(&two_tiles());
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.layouts.tick(Millis(100_000));
    sim.layouts.flush_all(Millis(100_000));
    sim.layouts.unwatch(MAIN, Millis(100_000));
    assert!(sim.layouts.take_effects().is_empty());
}

#[test]
fn tick_leaves_no_deadline_at_or_before_now() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    assert_eq!(write_effects(&sim.layouts.take_effects()).len(), 1);
    assert_eq!(sim.layouts.next_deadline(), None);

    sim.write_outcomes
        .push_back(LayoutWritten::Failed("busy".to_string()));
    sim.settle(Millis(500));
    let now = Millis(500);
    assert!(sim
        .layouts
        .next_deadline()
        .is_none_or(|deadline| deadline > now));
    sim.mutate(alternate(1), Millis(600)).unwrap();
    sim.layouts.tick(Millis(1_200));
    sim.layouts.take_effects();
    assert!(sim
        .layouts
        .next_deadline()
        .is_none_or(|deadline| deadline > Millis(1_200)));
}

#[test]
fn next_deadline_none_while_invalid_file_suppresses_writes() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    assert!(sim.layouts.next_deadline().is_some());
    sim.outside_write(b"{ nope".to_vec(), Millis(100));
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.mutate(alternate(1), Millis(200)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn custom_timing_is_honoured() {
    let mut sim = Sim::new(LayoutTiming {
        debounce_ms: 10,
        max_wait_ms: 30,
        retry_ms: 100,
    });
    sim.disk.insert(space("main"), bytes_of(&two_tiles()));
    sim.watch(MAIN, "main", Millis(0));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(10)));
    sim.mutate(alternate(1), Millis(8)).unwrap();
    sim.mutate(alternate(2), Millis(16)).unwrap();
    sim.mutate(alternate(3), Millis(24)).unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(30)));
    sim.layouts.tick(Millis(30));
    sim.write_outcomes
        .push_back(LayoutWritten::Failed("busy".to_string()));
    sim.settle(Millis(30));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(130)));
}

// AC3: self-writes and outside reloads

#[test]
fn own_write_change_causes_no_reload() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    assert_eq!(sim.written(), 1);
    sim.layouts.take_changed();
    sim.layouts.take_replies();
    let revision = sim.revision("main");
    let status = sim.layouts.status(&space("main")).unwrap();

    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(510));

    assert_eq!(sim.revision("main"), revision);
    assert_eq!(sim.layouts.status(&space("main")).unwrap(), status);
    assert!(sim.layouts.take_changed().is_empty());
    assert!(sim.layouts.take_effects().is_empty());
}

#[test]
fn identical_outside_reload_still_bumps_revision() {
    let mut sim = Sim::open(&two_tiles());
    let revision = sim.revision("main");
    let mut bytes = bytes_of(&two_tiles());
    bytes.push(b'\n');
    sim.outside_write(bytes, Millis(10));
    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
    assert_eq!(sim.layouts.take_changed(), [space("main")]);
    assert_eq!(sim.current("main"), two_tiles());
}

#[test]
fn outside_edit_with_new_hash_reloads() {
    let mut sim = Sim::open(&two_tiles());
    let revision = sim.revision("main");
    let edited = with_ratio(&two_tiles(), 0.3);
    sim.outside_write(bytes_of(&edited), Millis(10));
    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
    assert_eq!(sim.current("main"), edited);
    assert_eq!(sim.layouts.take_changed(), [space("main")]);
}

#[test]
fn outside_revert_to_earlier_daemon_write_reloads() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.layouts.flush_all(Millis(1));
    sim.settle(Millis(1));
    sim.mutate(vec![set_active("a", "p1")], Millis(2)).unwrap();
    sim.layouts.flush_all(Millis(3));
    sim.settle(Millis(3));
    assert_eq!(sim.written(), 2);
    let first = sim.writes[0].1.clone();
    let revision = sim.revision("main");

    sim.outside_write(first, Millis(10));

    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
    assert_eq!(active_of(&sim.current("main"), "a").as_deref(), Some("p3"));
}

#[test]
fn invalid_then_revert_to_last_good_bytes_reloads_and_resumes_writes() {
    let mut sim = Sim::open(&two_tiles());
    let good = bytes_of(&two_tiles());
    sim.outside_write(b"[]".to_vec(), Millis(10));
    assert!(sim.layouts.status(&space("main")).unwrap().error.is_some());
    let revision = sim.revision("main");

    sim.outside_write(good, Millis(20));

    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
    sim.mutate(alternate(0), Millis(30)).unwrap();
    sim.layouts.tick(Millis(530));
    assert_eq!(write_effects(&sim.layouts.take_effects()).len(), 1);
}

#[test]
fn missing_with_no_known_hash_is_ignored() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.watch(MAIN, "main", Millis(0));
    assert_eq!(sim.revision("main"), LayoutRevision(0));
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));
    assert_eq!(sim.revision("main"), LayoutRevision(0));
    assert!(sim.layouts.take_changed().is_empty());
}

// AC4: conflicts

#[test]
fn outside_edit_disjoint_fields_reapplies_pending() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let deadline = sim.layouts.next_deadline();

    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.3)), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.dropped, None);
    assert_eq!(root_ratio(&status.layout), 0.3);
    assert_eq!(active_of(&status.layout, "a").as_deref(), Some("p3"));
    assert_eq!(sim.layouts.next_deadline(), deadline);
    sim.layouts.tick(Millis(500));
    assert_eq!(
        write_effects(&sim.layouts.take_effects()),
        [("main".to_string(), 1)]
    );
}

#[test]
fn s1_groups_rebase_as_extra() {
    let main = space("main");
    let mut outside: Value = serde_json::from_slice(&bytes_of(&two_tiles())).unwrap();
    outside["groups"] = json!([{ "id": "old", "plugin": "github@1" }]);
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk
        .insert(main.clone(), serde_json::to_vec(&outside).unwrap());
    sim.watch(MAIN, "main", Millis(0));
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();

    outside["groups"] = json!([{ "id": "g", "plugin": "github@1" }]);
    sim.outside_write(serde_json::to_vec(&outside).unwrap(), Millis(100));

    let status = sim.layouts.status(&main).unwrap();
    assert_eq!(status.dropped, None);
    assert_eq!(active_of(&status.layout, "a").as_deref(), Some("p3"));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    assert_eq!(sim.written(), 1);
    let stored: Value = serde_json::from_slice(&sim.disk[&main]).unwrap();
    outside["root"]["a"]["active"] = json!("p3");
    assert_eq!(stored, outside);
}

#[test]
fn s1_layout_snapshot_omits_legacy_extras() {
    let main = space("main");
    let value = json!({
        "version": 1,
        "groups": [{ "id": "g", "plugin": "github@1" }],
        "future": true,
        "root": {
            "type": "tile", "id": "a", "panels": ["p1"], "active": "p1", "color": "red"
        }
    });
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk
        .insert(main.clone(), serde_json::to_vec(&value).unwrap());
    sim.watch(MAIN, "main", Millis(0));

    let status = sim.layouts.status(&main).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.layout.extra.get("groups"), value.get("groups"));
    let snapshot = serde_json::to_value(layout_snapshot(&main, &status).unwrap()).unwrap();
    assert!(snapshot.get("groups").is_none());
    assert!(snapshot.get("future").is_none());
    assert_eq!(
        snapshot["tabs"],
        json!([{
            "id": "main",
            "name": null,
            "root": { "type": "tile", "id": "a", "panels": ["p1"], "active": "p1" }
        }])
    );
}

#[test]
fn outside_edit_overlapping_fields_drops_and_reports() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let outside = with_active(&two_tiles(), "a", "p1");

    sim.outside_write(bytes_of(&outside), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    let dropped = status.dropped.unwrap();
    assert_eq!(dropped.op_count, 1);
    assert!(dropped.fields.contains(&FieldPath::TileActive(t("a"))));
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn outside_structure_change_drops_pending_split() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(
        vec![LayoutOp::SplitTile {
            tile: t("b"),
            dir: combined::model::SplitDir::V,
            new_tile: t("c"),
            ratio: 0.5,
            panel: None,
            new_first: false,
        }],
        Millis(0),
    )
    .unwrap();
    let outside = layout(tile("a", &["p1", "p2", "p3"], Some("p2")));

    sim.outside_write(bytes_of(&outside), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    assert!(status
        .dropped
        .unwrap()
        .fields
        .contains(&FieldPath::Structure(combined::model::LayoutTabId::main())));
}

#[test]
fn reapply_precondition_failure_drops() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let outside = layout(split(
        0.5,
        tile("a", &["p1", "p2"], Some("p2")),
        tile("b", &["p4"], Some("p4")),
    ));

    sim.outside_write(bytes_of(&outside), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    assert_eq!(status.dropped.unwrap().op_count, 1);
}

#[test]
fn reapply_invalid_result_drops() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_ratio(&["a", "b"], 0.123456789012345)], Millis(0))
        .unwrap();
    let mut outside = two_tiles();
    outside.extra.insert("pad".to_string(), json!(""));
    let overhead = bytes_of(&outside).len();
    outside.extra.insert(
        "pad".to_string(),
        json!("x".repeat(LAYOUT_MAX_BYTES - overhead)),
    );
    let bytes = bytes_of(&outside);
    assert_eq!(bytes.len(), LAYOUT_MAX_BYTES);

    sim.outside_write(bytes, Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    assert_eq!(status.error, None);
    assert_eq!(status.dropped.unwrap().op_count, 1);
}

#[test]
fn rebase_recomputes_touched_and_origins() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    // A disjoint outside edit that changes structure: b splits into {b, d}.
    let outside = layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        split(0.5, tile("b", &["p4"], Some("p4")), tile("d", &[], None)),
    ));
    sim.outside_write(bytes_of(&outside), Millis(10));
    assert_eq!(sim.layouts.status(&space("main")).unwrap().dropped, None);

    // The origins were rebuilt for the new tree, so this ratio is keyed by the root's origin.
    sim.mutate(vec![set_ratio(&["a", "b", "d"], 0.4)], Millis(20))
        .unwrap();
    sim.outside_write(bytes_of(&with_ratio(&outside, 0.7)), Millis(30));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(root_ratio(&status.layout), 0.7);
    let key = SplitKey([t("a"), t("b"), t("d")].into_iter().collect());
    let dropped = status.dropped.unwrap();
    assert!(dropped.fields.contains(&FieldPath::Ratio(key)));
    assert_eq!(dropped.op_count, 2);
}

#[test]
fn write_ack_retires_only_the_ops_it_carried() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    let effects = sim.layouts.take_effects();
    let [LayoutEffect::Write {
        space: written,
        bytes,
        op_count: 1,
    }] = effects.as_slice()
    else {
        panic!("expected one write of one op, got {effects:?}");
    };
    sim.mutate(vec![set_active("a", "p1")], Millis(600))
        .unwrap();

    sim.layouts.apply_write(
        written,
        LayoutWritten::Ok {
            hash: hash(bytes),
            read_only: false,
        },
        Millis(700),
    );

    assert_eq!(active_of(&sim.current("main"), "a").as_deref(), Some("p1"));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_200)));
    sim.layouts.tick(Millis(1_200));
    assert_eq!(
        write_effects(&sim.layouts.take_effects()),
        [("main".to_string(), 1)]
    );
}

fn three_tiles_closable() -> SpaceLayout {
    layout(split(
        0.5,
        split(0.5, tile("t1", &[], None), tile("t2", &[], None)),
        tile("t3", &[], None),
    ))
}

#[test]
fn pending_close_then_set_ratio_vs_outside_ratio_on_same_split_drops() {
    let mut sim = Sim::open(&three_tiles_closable());
    sim.mutate(vec![close("t3"), set_ratio(&["t1", "t2"], 0.3)], Millis(0))
        .unwrap();
    let mut outside = three_tiles_closable();
    if let SplitNode::Split(root) = &mut outside.tabs[0].root {
        if let SplitNode::Split(inner) = &mut *root.a {
            inner.ratio = 0.8;
        }
    }

    sim.outside_write(bytes_of(&outside), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    let key = SplitKey([t("t1"), t("t2")].into_iter().collect());
    assert!(status
        .dropped
        .unwrap()
        .fields
        .contains(&FieldPath::Ratio(key)));
}

#[test]
fn pending_close_then_set_ratio_on_ancestor_vs_outside_ancestor_ratio_drops() {
    let start = layout(split(
        0.5,
        tile("t1", &[], None),
        split(0.5, tile("t2", &[], None), tile("t3", &[], None)),
    ));
    let mut sim = Sim::open(&start);
    sim.mutate(vec![close("t3"), set_ratio(&["t1", "t2"], 0.3)], Millis(0))
        .unwrap();

    sim.outside_write(bytes_of(&with_ratio(&start, 0.9)), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(root_ratio(&status.layout), 0.9);
    let key = SplitKey([t("t1"), t("t2"), t("t3")].into_iter().collect());
    assert!(status
        .dropped
        .unwrap()
        .fields
        .contains(&FieldPath::Ratio(key)));
}

#[test]
fn pending_close_vs_outside_panel_added_to_closed_tile_drops() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![close("b")], Millis(0)).unwrap();
    let outside = layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        tile("b", &["p4", "p9"], Some("p4")),
    ));

    sim.outside_write(bytes_of(&outside), Millis(100));

    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, outside);
    assert!(status
        .dropped
        .unwrap()
        .fields
        .contains(&FieldPath::TilePanels(t("b"))));
}

#[test]
fn dropped_report_clears_on_next_mutation() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.outside_write(bytes_of(&with_active(&two_tiles(), "a", "p1")), Millis(10));
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_some());
    sim.mutate(vec![set_active("a", "p2")], Millis(20)).unwrap();
    assert_eq!(sim.layouts.status(&space("main")).unwrap().dropped, None);

    sim.outside_write(bytes_of(&with_active(&two_tiles(), "a", "p3")), Millis(30));
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_some());
    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.2)), Millis(40));
    assert_eq!(sim.layouts.status(&space("main")).unwrap().dropped, None);
}

// AC5: invalid files

#[test]
fn invalid_json_keeps_last_good_and_reports() {
    let mut sim = Sim::open(&two_tiles());
    let revision = sim.revision("main");
    sim.outside_write(b"{ not json".to_vec(), Millis(10));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, two_tiles());
    assert!(status
        .error
        .unwrap()
        .starts_with("layout.json can't be used: "));
    assert_eq!(status.layout_revision, LayoutRevision(revision.0 + 1));
    assert_eq!(sim.layouts.take_changed(), [space("main")]);
}

#[test]
fn invalid_error_says_changes_unsaved() {
    let mut sim = Sim::open(&two_tiles());
    sim.outside_write(b"[]".to_vec(), Millis(10));
    let error = sim.layouts.status(&space("main")).unwrap().error.unwrap();
    assert!(error.contains(
        "Showing the last good layout. Changes made now aren't saved, and are lost if the \
         daemon restarts, until layout.json is fixed."
    ));
}

#[test]
fn unsupported_version_keeps_last_good() {
    let mut sim = Sim::open(&two_tiles());
    let mut value: Value = serde_json::from_slice(&bytes_of(&two_tiles())).unwrap();
    value["version"] = json!(3);
    sim.outside_write(serde_json::to_vec(&value).unwrap(), Millis(10));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, two_tiles());
    assert!(status.error.unwrap().contains("isn't supported"));
}

#[test]
fn invalid_file_never_written_after_later_mutation() {
    let mut sim = Sim::open(&two_tiles());
    sim.outside_write(b"garbage".to_vec(), Millis(10));
    sim.mutate(alternate(0), Millis(20)).unwrap();
    sim.layouts.tick(Millis(100_000));
    sim.layouts.flush_all(Millis(100_000));
    sim.layouts.unwatch(MAIN, Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&space("main")], b"garbage".to_vec());
}

#[test]
fn valid_fix_resumes_writes_under_conflict_policy() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.outside_write(b"garbage".to_vec(), Millis(100));
    sim.layouts.tick(Millis(10_000));
    assert!(sim.layouts.take_effects().is_empty());

    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.3)), Millis(20_000));

    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(20_500)));
    sim.layouts.tick(Millis(20_500));
    sim.settle(Millis(20_500));
    let written = &sim.writes[0].1;
    let current = sim.current("main");
    assert_eq!(written, &bytes_of(&current));
    assert_eq!(root_ratio(&current), 0.3);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p3"));

    // A fix that conflicts with the held batch drops it instead.
    sim.mutate(vec![set_active("a", "p1")], Millis(21_000))
        .unwrap();
    sim.outside_write(b"garbage".to_vec(), Millis(21_100));
    sim.outside_write(bytes_of(&with_active(&current, "a", "p2")), Millis(21_200));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.dropped.unwrap().op_count, 1);
    assert_eq!(sim.layouts.next_deadline(), None);
}

// AC6: read-only

#[test]
fn read_only_write_outcome_marks_space() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    let revision = sim.revision("main");
    sim.write_outcomes
        .push_back(LayoutWritten::ReadOnly("permission denied".to_string()));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert!(status.read_only);
    assert_eq!(
        status.error.as_deref(),
        Some(
            "Can't write .workspace/ (permission denied). Changes aren't saved, and are lost \
             if the daemon restarts."
        )
    );
    assert_eq!(status.layout_revision, LayoutRevision(revision.0 + 1));

    sim.layouts.tick(Millis(5_500));
    sim.settle(Millis(5_500));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert!(!status.read_only);
    assert_eq!(status.error, None);
}

#[test]
fn read_only_without_fallback_keeps_pending_and_retries() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.write_outcomes
        .push_back(LayoutWritten::ReadOnly("permission denied".to_string()));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_500)));
    sim.layouts.tick(Millis(5_499));
    assert!(sim.layouts.take_effects().is_empty());
    sim.layouts.tick(Millis(5_500));
    assert_eq!(
        write_effects(&sim.layouts.take_effects()),
        [("main".to_string(), 1)]
    );
}

// AC7: restarts

#[test]
fn restart_over_same_disk_restores_identical_layout() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(
        vec![set_active("a", "p3"), set_ratio(&["a", "b"], 0.25)],
        Millis(0),
    )
    .unwrap();
    sim.layouts.flush_all(Millis(1));
    sim.settle(Millis(1));
    let before = sim.current("main");

    let mut restarted = Sim::new(LayoutTiming::default());
    restarted.disk = sim.disk.clone();
    restarted.watch(MAIN, "main", Millis(0));

    assert_eq!(restarted.current("main"), before);
}

#[test]
fn start_treats_disk_as_authoritative() {
    let mut sim = Sim::open(&two_tiles());
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, two_tiles());
    assert_eq!(status.layout_revision, LayoutRevision(0));
    assert_eq!(status.dropped, None);
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.layouts.flush_all(Millis(1));
    assert!(sim.layouts.take_effects().is_empty());

    let mut missing = Sim::new(LayoutTiming::default());
    missing.watch(MAIN, "main", Millis(0));
    assert_eq!(missing.current("main"), combined::core::default_layout());
}

// Protocol errors

#[test]
fn mutate_with_stale_base_rejected() {
    let mut sim = Sim::open(&two_tiles());
    let revision = sim.revision("main");
    let stale = LayoutRevision(revision.0 + 1);
    assert_eq!(
        sim.layouts
            .mutate(MAIN, &space("main"), 1, stale, alternate(0), Millis(0)),
        Err(MutateError::Stale)
    );
    sim.mutate(alternate(0), Millis(0)).unwrap();
    assert_eq!(
        sim.layouts
            .mutate(MAIN, &space("main"), 1, revision, alternate(1), Millis(1)),
        Err(MutateError::Stale)
    );
    assert_eq!(
        sim.layouts.status(&space("main")).unwrap().layout_revision,
        LayoutRevision(1)
    );
}

#[test]
fn watch_unknown_space_rejected() {
    let mut sim = Sim::new(LayoutTiming::default());
    assert_eq!(
        sim.layouts
            .watch(MAIN, space("nowhere"), 1, false, Millis(0)),
        Err(WatchError::UnknownSpace)
    );
    assert!(sim.layouts.take_effects().is_empty());
    assert!(sim.layouts.subscribers(&space("nowhere")).is_empty());
    assert!(sim.layouts.take_replies().is_empty());
}

#[test]
fn mutate_without_watch_rejected() {
    let mut sim = Sim::open(&two_tiles());
    let base = sim.revision("main");
    assert_eq!(
        sim.layouts.mutate(
            ConnectionId(2),
            &space("main"),
            1,
            base,
            alternate(0),
            Millis(0)
        ),
        Err(MutateError::NotWatched)
    );
    assert_eq!(
        sim.layouts
            .mutate(MAIN, &space("nowhere"), 1, base, alternate(0), Millis(0)),
        Err(MutateError::UnknownSpace)
    );
    assert_eq!(sim.revision("main"), base);
}

#[test]
fn subscribers_follow_watch_switch_and_unwatch() {
    let mut sim = Sim::open(&two_tiles());
    sim.disk.insert(space("other"), bytes_of(&two_tiles()));
    sim.watch(ConnectionId(2), "main", Millis(0));
    assert_eq!(
        sim.layouts.subscribers(&space("main")),
        [MAIN, ConnectionId(2)]
    );
    sim.watch(ConnectionId(2), "other", Millis(1));
    assert_eq!(sim.layouts.subscribers(&space("main")), [MAIN]);
    assert_eq!(sim.layouts.subscribers(&space("other")), [ConnectionId(2)]);
    sim.layouts.unwatch(MAIN, Millis(2));
    assert!(sim.layouts.subscribers(&space("main")).is_empty());
}

#[test]
fn write_failure_retries_after_retry_interval() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.write_outcomes
        .push_back(LayoutWritten::Failed("disk full".to_string()));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(
        status.error.as_deref(),
        Some("Couldn't save layout.json (disk full); retrying.")
    );
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_500)));
    sim.layouts.tick(Millis(5_500));
    sim.settle(Millis(5_500));
    assert_eq!(sim.written(), 2);
    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
}

#[test]
fn failed_read_keeps_state_and_reports_once() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    let revision = sim.revision("main");
    let layout_before = sim.current("main");
    sim.layouts.take_changed();

    let failed = || LayoutRead::Failed("permission denied".to_string());
    sim.layouts.apply_read(&space("main"), failed(), Millis(10));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, layout_before);
    assert_eq!(status.error.as_deref(), Some(READ_FAILED));
    assert_eq!(status.layout_revision, LayoutRevision(revision.0 + 1));
    assert_eq!(sim.layouts.take_changed(), [space("main")]);

    sim.layouts.apply_read(&space("main"), failed(), Millis(20));
    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
    assert!(sim.layouts.take_changed().is_empty());

    // The file's content is unknown, so the held op isn't written when its debounce ends.
    sim.layouts.tick(Millis(500));
    assert!(write_effects(&sim.layouts.take_effects()).is_empty());
    // A good re-read of the unchanged file clears the error and releases the op.
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(600));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.layout, layout_before);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_100)));
    sim.layouts.tick(Millis(1_100));
    sim.settle(Millis(1_100));
    assert_eq!(sim.written(), 1);
    assert_eq!(sim.disk[&space("main")], bytes_of(&layout_before));
}

// Finding 4: an oversized file is invalid, and the store reports it without its bytes.

fn oversized() -> Vec<u8> {
    let mut bytes = bytes_of(&two_tiles());
    bytes.resize(LAYOUT_MAX_BYTES + 1, b' ');
    bytes
}

const TOO_LARGE: &str = "layout.json can't be used: the layout is 262145 bytes; the limit is \
     262144. Showing the last good layout. Changes made now aren't saved, and are lost if the \
     daemon restarts, until layout.json is fixed.";

#[test]
fn oversized_file_is_invalid_and_never_written() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let revision = sim.revision("main");
    sim.outside_write(oversized(), Millis(10));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error.as_deref(), Some(TOO_LARGE));
    assert_eq!(status.layout_revision, LayoutRevision(revision.0 + 1));
    assert_eq!(active_of(&status.layout, "a").as_deref(), Some("p3"));
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.mutate(vec![set_ratio(&["a", "b"], 0.25)], Millis(20))
        .unwrap();
    for how in FLUSHES {
        assert_eq!(try_flush(&mut sim, how, Millis(100_000)), 0, "{how:?}");
    }
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&space("main")], oversized());
}

#[test]
fn oversized_file_at_start_shows_the_error_over_defaults() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), oversized());
    sim.watch(MAIN, "main", Millis(0));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, combined::core::default_layout());
    assert_eq!(status.error.as_deref(), Some(TOO_LARGE));
    assert_eq!(status.layout_revision, LayoutRevision(0));
}

#[test]
fn oversized_file_read_again_is_not_ignored() {
    let mut sim = Sim::open(&two_tiles());
    sim.outside_write(oversized(), Millis(10));
    let revision = sim.revision("main");
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(20));
    assert_eq!(sim.revision("main"), LayoutRevision(revision.0 + 1));
}

#[test]
fn removing_an_oversized_file_reloads_defaults() {
    let mut sim = Sim::open(&two_tiles());
    sim.outside_write(oversized(), Millis(10));
    sim.mutate(vec![set_active("a", "p3")], Millis(20)).unwrap();
    let revision = sim.revision("main");
    sim.disk.remove(&space("main"));
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(30));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout_revision, LayoutRevision(revision.0 + 1));
    assert_eq!(status.error, None);
    assert_eq!(status.layout, combined::core::default_layout());
    assert_eq!(status.dropped.unwrap().op_count, 1);
}

#[test]
fn fixing_an_oversized_file_runs_the_conflict_rule() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.outside_write(oversized(), Millis(10));
    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.3)), Millis(1_000));
    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_500)));
    sim.layouts.tick(Millis(1_500));
    sim.settle(Millis(1_500));
    let current = sim.current("main");
    assert_eq!(root_ratio(&current), 0.3);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p3"));
    assert_eq!(sim.disk[&space("main")], bytes_of(&current));
}

#[test]
fn store_too_large_error_becomes_a_too_large_read() {
    use combined::ports::StoreError;
    assert_eq!(
        LayoutRead::from(StoreError::TooLarge {
            size: 9,
            read_only: true
        }),
        LayoutRead::TooLarge {
            size: 9,
            read_only: true
        }
    );
}

// Finding 1: a failed read blocks every write until a read succeeds.

const READ_FAILED: &str = "Couldn't read layout.json (permission denied). Showing the last good \
     layout. Changes made now aren't saved, and are lost if the daemon restarts, until \
     layout.json can be read.";

/// How a held batch could reach the disk.
#[derive(Debug, Clone, Copy)]
enum Flush {
    Debounce,
    Unwatch,
    Switch,
    Shutdown,
}

const FLUSHES: [Flush; 4] = [
    Flush::Debounce,
    Flush::Unwatch,
    Flush::Switch,
    Flush::Shutdown,
];

/// Tries `how` at `now`, runs whatever it caused, and returns how many writes went out.
fn try_flush(sim: &mut Sim, how: Flush, now: Millis) -> usize {
    let before = sim.written();
    match how {
        Flush::Debounce => sim.layouts.tick(now),
        Flush::Unwatch => sim.layouts.unwatch(MAIN, now),
        Flush::Switch => {
            sim.disk.insert(space("other"), bytes_of(&two_tiles()));
            let failing = sim.failing_reads.take();
            sim.layouts
                .watch(MAIN, space("other"), 9, true, now)
                .unwrap();
            sim.settle(now);
            sim.failing_reads = failing;
        }
        Flush::Shutdown => sim.layouts.flush_all(now),
    }
    sim.settle(now);
    sim.writes[before..]
        .iter()
        .filter(|(written, _, _)| *written == space("main"))
        .count()
}

fn split_main() -> LayoutOp {
    LayoutOp::SplitTile {
        tile: t("main"),
        dir: combined::model::SplitDir::H,
        new_tile: t("side"),
        ratio: 0.5,
        panel: None,
        new_first: false,
    }
}

#[test]
fn initial_failed_read_holds_mutations_and_never_writes() {
    for how in FLUSHES {
        let mut sim = Sim::new(LayoutTiming::default());
        sim.disk.insert(space("main"), b"{ unread".to_vec());
        sim.failing_reads = Some("permission denied".to_string());
        sim.watch(MAIN, "main", Millis(0));
        let status = sim.layouts.status(&space("main")).unwrap();
        assert_eq!(status.layout, combined::core::default_layout(), "{how:?}");
        assert_eq!(status.layout_revision, LayoutRevision(0), "{how:?}");
        assert_eq!(status.error.as_deref(), Some(READ_FAILED), "{how:?}");

        // Accepted in memory, like an invalid file's.
        sim.mutate(vec![split_main()], Millis(10)).unwrap();
        assert_eq!(sim.revision("main"), LayoutRevision(1), "{how:?}");

        let at = match how {
            Flush::Debounce => Millis(100_000),
            _ => Millis(20),
        };
        assert_eq!(try_flush(&mut sim, how, at), 0, "{how:?}");
        sim.layouts.flush_all(Millis(200_000));
        sim.settle(Millis(200_000));
        assert_eq!(sim.written(), 0, "{how:?}");
        assert_eq!(sim.disk[&space("main")], b"{ unread".to_vec(), "{how:?}");
    }
}

#[test]
fn later_failed_read_holds_pending_and_never_writes() {
    for how in FLUSHES {
        let mut sim = Sim::open(&two_tiles());
        sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
        sim.failing_reads = Some("permission denied".to_string());
        sim.layouts.apply_change(&space("main"));
        sim.settle(Millis(10));
        assert_eq!(
            sim.layouts.status(&space("main")).unwrap().error.as_deref(),
            Some(READ_FAILED),
            "{how:?}"
        );
        // A mutation made after the failure is held too.
        sim.mutate(vec![set_ratio(&["a", "b"], 0.25)], Millis(20))
            .unwrap();

        let at = match how {
            Flush::Debounce => Millis(100_000),
            _ => Millis(30),
        };
        assert_eq!(try_flush(&mut sim, how, at), 0, "{how:?}");
        sim.layouts.flush_all(Millis(200_000));
        sim.settle(Millis(200_000));
        assert_eq!(sim.written(), 0, "{how:?}");
        assert_eq!(sim.disk[&space("main")], bytes_of(&two_tiles()), "{how:?}");
    }
}

#[test]
fn failed_read_rereads_after_retry_interval_while_ops_are_held() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(100));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_100)));
    // Later mutations don't push the re-read back.
    sim.mutate(vec![set_ratio(&["a", "b"], 0.25)], Millis(4_000))
        .unwrap();
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_100)));

    let reads = sim.reads;
    sim.layouts.tick(Millis(5_100));
    assert_eq!(
        sim.layouts.take_effects(),
        [LayoutEffect::Read {
            space: space("main")
        }]
    );
    sim.layouts.apply_read(
        &space("main"),
        LayoutRead::Failed("permission denied".to_string()),
        Millis(5_100),
    );
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(10_100)));

    sim.failing_reads = None;
    sim.layouts.tick(Millis(10_100));
    sim.settle(Millis(10_100));
    assert_eq!(sim.reads, reads + 1);
    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(10_600)));
    sim.layouts.tick(Millis(10_600));
    sim.settle(Millis(10_600));
    assert_eq!(sim.written(), 1);
    let current = sim.current("main");
    assert_eq!(active_of(&current, "a").as_deref(), Some("p3"));
    assert_eq!(root_ratio(&current), 0.25);
    assert_eq!(sim.disk[&space("main")], bytes_of(&current));
}

#[test]
fn failed_read_with_nothing_pending_schedules_nothing() {
    let mut sim = Sim::open(&two_tiles());
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn recovery_after_failed_read_rebases_disjoint_pending_ops() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));

    sim.failing_reads = None;
    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.3)), Millis(1_000));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.dropped, None);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_500)));
    sim.layouts.tick(Millis(1_500));
    sim.settle(Millis(1_500));
    let current = sim.current("main");
    assert_eq!(root_ratio(&current), 0.3);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p3"));
    assert_eq!(sim.writes.len(), 1);
    assert_eq!(sim.disk[&space("main")], bytes_of(&current));
}

#[test]
fn recovery_after_failed_read_drops_conflicting_pending_ops() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));

    sim.failing_reads = None;
    let outside = with_active(&two_tiles(), "a", "p1");
    sim.outside_write(bytes_of(&outside), Millis(1_000));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.layout, outside);
    assert_eq!(status.dropped.unwrap().op_count, 1);
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&space("main")], bytes_of(&outside));
}

#[test]
fn recovery_after_initial_failed_read_applies_conflict_policy_to_the_real_file() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), bytes_of(&two_tiles()));
    sim.failing_reads = Some("permission denied".to_string());
    sim.watch(MAIN, "main", Millis(0));
    sim.mutate(vec![split_main()], Millis(10)).unwrap();

    // The real file has a different tree than the default the split was made on: it wins.
    sim.failing_reads = None;
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(100));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error, None);
    assert_eq!(status.layout, two_tiles());
    assert_eq!(status.dropped.unwrap().op_count, 1);
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
}

#[test]
fn recovery_after_initial_failed_read_of_missing_file_writes_held_ops() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.failing_reads = Some("permission denied".to_string());
    sim.watch(MAIN, "main", Millis(0));
    sim.mutate(vec![split_main()], Millis(10)).unwrap();
    let held = sim.current("main");

    sim.failing_reads = None;
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(100));
    assert_eq!(sim.layouts.status(&space("main")).unwrap().error, None);
    assert_eq!(sim.current("main"), held);
    sim.layouts.flush_all(Millis(200));
    sim.settle(Millis(200));
    assert_eq!(sim.written(), 1);
    assert_eq!(sim.disk[&space("main")], bytes_of(&held));
}

#[test]
fn failed_read_then_invalid_read_stays_blocked() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));
    sim.failing_reads = None;
    sim.outside_write(b"garbage".to_vec(), Millis(20));
    let error = sim.layouts.status(&space("main")).unwrap().error.unwrap();
    assert!(error.starts_with("layout.json can't be used: "), "{error}");
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&space("main")], b"garbage".to_vec());
}

#[test]
fn write_outcome_during_failed_read_keeps_the_read_error_and_the_block() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects).len(), 1);
    sim.layouts.apply_read(
        &space("main"),
        LayoutRead::Failed("permission denied".to_string()),
        Millis(510),
    );
    sim.mutate(vec![set_ratio(&["a", "b"], 0.25)], Millis(520))
        .unwrap();
    sim.layouts.apply_write(
        &space("main"),
        LayoutWritten::Failed("disk full".to_string()),
        Millis(530),
    );
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.error.as_deref(), Some(READ_FAILED));
    sim.layouts.flush_all(Millis(600));
    sim.layouts.unwatch(MAIN, Millis(600));
    assert!(write_effects(&sim.layouts.take_effects()).is_empty());
}

// #34: the hash the server compares before every write, and a write that found an outside edit

#[test]
fn known_hash_tracks_reads_and_writes() {
    let mut sim = Sim::open(&two_tiles());
    let main = space("main");
    assert_eq!(sim.layouts.known_hash(&space("other")), None);
    assert_eq!(
        sim.layouts.known_hash(&main),
        Some(hash(&bytes_of(&two_tiles())))
    );

    sim.mutate(alternate(1), Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    let written = sim.writes[0].1.clone();
    assert_eq!(sim.layouts.known_hash(&main), Some(hash(&written)));

    let outside = bytes_of(&with_ratio(&two_tiles(), 0.3));
    sim.outside_write(outside.clone(), Millis(600));
    assert_eq!(sim.layouts.known_hash(&main), Some(hash(&outside)));

    let mut missing = Sim::new(LayoutTiming::default());
    missing.watch(MAIN, "main", Millis(0));
    assert_eq!(missing.layouts.known_hash(&main), None);
}

fn found(bytes: &[u8]) -> LayoutRead {
    LayoutRead::Found {
        hash: hash(bytes),
        bytes: bytes.to_vec(),
        read_only: false,
    }
}

#[test]
fn apply_write_conflict_keeps_pending_ops_and_reads_the_edit() {
    let mut sim = Sim::open(&two_tiles());
    let main = space("main");
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
    let before = sim.revision("main");

    let outside = bytes_of(&with_ratio(&two_tiles(), 0.3));
    sim.layouts
        .apply_write_conflict(&main, found(&outside), Millis(500));

    assert_eq!(sim.layouts.known_hash(&main), Some(hash(&outside)));
    let now = sim.current("main");
    assert_eq!(root_ratio(&now), 0.3);
    assert_eq!(active_of(&now, "a").as_deref(), Some("p3"));
    assert!(sim.revision("main") > before);
    assert!(sim.layouts.status(&main).unwrap().dropped.is_none());
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_000)));

    sim.layouts.tick(Millis(1_000));
    sim.settle(Millis(1_000));
    assert_eq!(sim.written(), 1);
    let stored = &sim.writes[0].1;
    assert_eq!(stored, &sim.disk[&main]);
    let text = String::from_utf8(stored.clone()).unwrap();
    assert!(text.contains("0.3") && text.contains("\"p3\""), "{text}");
}

#[test]
fn apply_write_conflict_drops_ops_that_clash_with_the_edit() {
    let mut sim = Sim::open(&two_tiles());
    let main = space("main");
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    assert_eq!(sim.layouts.take_effects().len(), 1);

    let outside = bytes_of(&with_active(&two_tiles(), "a", "p1"));
    sim.layouts
        .apply_write_conflict(&main, found(&outside), Millis(500));

    let status = sim.layouts.status(&main).unwrap();
    assert_eq!(status.dropped.map(|batch| batch.op_count), Some(1));
    assert_eq!(active_of(&status.layout, "a").as_deref(), Some("p1"));
    assert_eq!(sim.layouts.next_deadline(), None);
    sim.layouts.tick(Millis(10_000));
    assert!(sim.layouts.take_effects().is_empty());
}

// Daemon-held placement

fn holds(layout: &SpaceLayout, panel: &str) -> bool {
    combined::core::tile_holding(layout, &p(panel)).is_some()
}

fn tile_of_panel(layout: &SpaceLayout, panel: &str) -> Option<String> {
    combined::core::tile_holding(layout, &p(panel)).map(|tile| tile.id.as_str().to_string())
}

fn panels_in(layout: &SpaceLayout, id: &str) -> Vec<String> {
    find_tile(&layout.tabs[0].root, id)
        .unwrap()
        .panels
        .iter()
        .map(|panel| panel.as_str().to_string())
        .collect()
}

/// A sync over `layout` that nobody watches: the space is read because a panel is placed.
fn unwatched(layout: &SpaceLayout) -> Sim {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), bytes_of(layout));
    sim.layouts.place(&space("main"), p("p9"), None, Millis(0));
    sim.settle(Millis(0));
    sim.layouts.take_changed();
    sim
}

fn place(sim: &mut Sim, panel: &str, hint: Option<&str>, now: Millis) {
    sim.layouts
        .place(&space("main"), p(panel), hint.map(t), now);
    sim.settle(now);
}

fn unplace(sim: &mut Sim, panel: &str, now: Millis) {
    sim.layouts.unplace(&space("main"), &p(panel), now);
    sim.settle(now);
}

fn last_write_is_current(sim: &Sim) {
    let (_, bytes, _) = sim.writes.last().unwrap();
    assert_eq!(*bytes, bytes_of(&sim.current("main")));
}

#[test]
fn a_placement_is_written_after_the_debounce_with_no_watcher() {
    let mut sim = unwatched(&two_tiles());
    assert!(sim.layouts.watched(MAIN).is_none());
    assert_eq!(
        panels_in(&sim.current("main"), "a"),
        ["p1", "p2", "p3", "p9"]
    );
    assert_eq!(active_of(&sim.current("main"), "a").as_deref(), Some("p9"));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(500)));
    sim.layouts.tick(Millis(499));
    assert!(sim.layouts.take_effects().is_empty());
    sim.layouts.tick(Millis(500));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
}

#[test]
fn a_placement_before_the_first_read_waits_and_bumps_the_revision_once_applied() {
    let mut layouts = combined::core::Layouts::new(LayoutTiming::default());
    layouts.place(&space("main"), p("p9"), None, Millis(0));
    assert!(layouts.status(&space("main")).is_none());
    layouts.place(&space("main"), p("p9"), None, Millis(0));
    assert_eq!(
        layouts.take_effects(),
        [
            LayoutEffect::Watch {
                space: space("main")
            },
            LayoutEffect::Read {
                space: space("main")
            },
        ]
    );
    assert!(layouts.take_replies().is_empty());
    let found = bytes_of(&two_tiles());
    layouts.apply_read(
        &space("main"),
        LayoutRead::Found {
            hash: hash(&found),
            bytes: found,
            read_only: false,
        },
        Millis(5),
    );
    let status = layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout_revision, LayoutRevision(1));
    assert_eq!(panels_in(&status.layout, "a").last().unwrap(), "p9");
    assert!(layouts.has_work());
    assert_eq!(layouts.take_changed(), [space("main")]);
}

#[test]
fn placements_queued_before_the_first_read_are_one_publication_and_one_revision() {
    let mut layouts = combined::core::Layouts::new(LayoutTiming::default());
    layouts.place(&space("main"), p("p9"), None, Millis(0));
    layouts.place(&space("main"), p("p8"), None, Millis(0));
    layouts.take_effects();
    let found = bytes_of(&two_tiles());
    layouts.apply_read(
        &space("main"),
        LayoutRead::Found {
            hash: hash(&found),
            bytes: found,
            read_only: false,
        },
        Millis(5),
    );
    let status = layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout_revision, LayoutRevision(1));
    let held = panels_in(&status.layout, "a");
    assert!(held.contains(&"p9".to_string()) && held.contains(&"p8".to_string()));
    assert_eq!(layouts.take_changed(), [space("main")]);
}

#[test]
fn place_and_unplace_only_queue_effects() {
    let mut layouts = combined::core::Layouts::new(LayoutTiming::default());
    layouts.place(&space("main"), p("p9"), None, Millis(0));
    layouts.unplace(&space("main"), &p("p8"), Millis(0));
    assert_eq!(
        layouts.take_effects(),
        [
            LayoutEffect::Watch {
                space: space("main")
            },
            LayoutEffect::Read {
                space: space("main")
            },
        ]
    );
    assert_eq!(layouts.next_deadline(), None);
    assert!(!layouts.has_work());
}

#[test]
fn daemon_ops_never_change_the_structure() {
    let before = two_tiles();
    let mut sim = unwatched(&before);
    place(&mut sim, "p8", Some("b"), Millis(10));
    unplace(&mut sim, "p1", Millis(20));
    let current = sim.current("main");
    assert!(!diff_fields(&before, &current)
        .contains(&FieldPath::Structure(combined::model::LayoutTabId::main())));
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    let (_, bytes, _) = sim.writes.last().unwrap();
    assert_eq!(*bytes, bytes_of(&current));
    assert!(!diff_fields(&before, &current)
        .contains(&FieldPath::Structure(combined::model::LayoutTabId::main())));
}

#[test]
fn placements_in_a_burst_are_written_by_two_seconds_after_the_first() {
    let mut sim = unwatched(&two_tiles());
    sim.layouts.tick(Millis(0));
    for (n, panel) in ["p1x", "p2x", "p3x", "p4x"].iter().enumerate() {
        place(&mut sim, panel, None, Millis(400 * (n as u64 + 1)));
    }
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(2_000)));
    sim.layouts.tick(Millis(1_999));
    assert!(sim.layouts.take_effects().is_empty());
    sim.layouts.tick(Millis(2_000));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 5)]);
}

#[test]
fn unwatch_flushes_a_pending_placement() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.unwatch(MAIN, Millis(10));
    let effects = sim.layouts.take_effects();
    assert_eq!(write_effects(&effects), [("main".to_string(), 1)]);
}

#[test]
fn a_placement_on_an_invalid_layout_waits_and_is_never_written() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), b"{ not json".to_vec());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.tick(Millis(100_000));
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&space("main")], b"{ not json".to_vec());
    assert!(!holds(&sim.current("main"), "p9"));
    assert_eq!(sim.revision("main"), LayoutRevision(0));

    let fixed = bytes_of(&two_tiles());
    sim.outside_write(fixed, Millis(200_000));
    assert!(holds(&sim.current("main"), "p9"));
}

#[test]
fn a_placement_on_an_unreadable_layout_waits_and_is_never_written() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), bytes_of(&two_tiles()));
    sim.failing_reads = Some("permission denied".to_string());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.flush_all(Millis(100));
    sim.settle(Millis(100));
    assert_eq!(sim.written(), 0);
    assert!(!holds(&sim.current("main"), "p9"));
    assert_eq!(sim.disk[&space("main")], bytes_of(&two_tiles()));
}

#[test]
fn a_placement_held_on_a_failed_read_lands_after_retry_ms() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), bytes_of(&two_tiles()));
    sim.failing_reads = Some("permission denied".to_string());
    place(&mut sim, "p9", None, Millis(0));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_000)));
    sim.layouts.tick(Millis(4_999));
    assert!(sim.layouts.take_effects().is_empty());
    sim.failing_reads = None;
    sim.layouts.tick(Millis(5_000));
    sim.settle(Millis(5_000));
    assert!(holds(&sim.current("main"), "p9"));
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(5_500)));
    sim.layouts.tick(Millis(5_500));
    sim.settle(Millis(5_500));
    assert_eq!(sim.written(), 1);
    last_write_is_current(&sim);
}

#[test]
fn a_failed_read_with_a_waiting_placement_does_not_spin() {
    let mut sim = Sim::new(LayoutTiming::default());
    sim.failing_reads = Some("permission denied".to_string());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.tick(Millis(5_000));
    sim.settle(Millis(5_000));
    assert_eq!(sim.reads, 2);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(10_000)));
    sim.layouts.tick(Millis(5_001));
    assert!(sim.layouts.take_effects().is_empty());
}

#[test]
fn a_close_on_an_unreadable_layout_is_held_and_applied_after_a_good_read() {
    let mut sim = Sim::open(&two_tiles());
    sim.failing_reads = Some("permission denied".to_string());
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));
    unplace(&mut sim, "p1", Millis(20));
    assert!(!holds(&sim.current("main"), "p1"));
    sim.layouts.flush_all(Millis(30));
    sim.settle(Millis(30));
    assert_eq!(sim.written(), 0);

    sim.failing_reads = None;
    sim.layouts.tick(Millis(5_020));
    sim.settle(Millis(5_020));
    assert!(!holds(&sim.current("main"), "p1"));
    sim.layouts.tick(Millis(5_520));
    sim.settle(Millis(5_520));
    assert_eq!(sim.written(), 1);
    last_write_is_current(&sim);
    assert!(!holds(&sim.current("main"), "p1"));
}

#[test]
fn a_panel_recreated_before_its_removal_is_written_is_placed() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    assert_eq!(sim.written(), 1);
    assert!(holds(&layout_of_disk(&sim), "p9"));

    unplace(&mut sim, "p9", Millis(1_000));
    assert!(!holds(&sim.current("main"), "p9"));
    place(&mut sim, "p9", None, Millis(1_100));
    assert!(holds(&sim.current("main"), "p9"));
    assert_eq!(active_of(&sim.current("main"), "a").as_deref(), Some("p9"));
    sim.layouts.tick(Millis(1_600));
    sim.settle(Millis(1_600));
    assert_eq!(sim.written(), 2);
    last_write_is_current(&sim);
    assert!(holds(&layout_of_disk(&sim), "p9"));
}

fn layout_of_disk(sim: &Sim) -> SpaceLayout {
    let value = serde_json::from_slice(&sim.disk[&space("main")]).unwrap();
    combined::core::parse_layout(&value).unwrap()
}

#[test]
fn a_panel_closed_while_invalid_and_recreated_is_placed_once_the_file_is_fixed() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    sim.outside_write(b"{ broken".to_vec(), Millis(600));
    unplace(&mut sim, "p9", Millis(700));
    place(&mut sim, "p9", None, Millis(710));

    let fixed = layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        tile("b", &["p4", "p9"], Some("p4")),
    ));
    sim.outside_write(bytes_of(&fixed), Millis(800));
    let current = sim.current("main");
    assert_eq!(panels_in(&current, "a"), ["p1", "p2", "p3", "p9"]);
    assert_eq!(panels_in(&current, "b"), ["p4"]);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p9"));
    sim.layouts.tick(Millis(1_300));
    sim.settle(Millis(1_300));
    last_write_is_current(&sim);
}

#[test]
fn a_panel_recreated_before_the_first_read_is_removed_then_placed() {
    let on_disk = layout(split(
        0.5,
        tile("a", &["p1"], Some("p1")),
        tile("b", &["p4", "p9"], Some("p4")),
    ));
    let mut sim = Sim::new(LayoutTiming::default());
    sim.disk.insert(space("main"), bytes_of(&on_disk));
    unplace(&mut sim, "p9", Millis(0));
    place(&mut sim, "p9", None, Millis(0));
    let current = sim.current("main");
    assert_eq!(panels_in(&current, "b"), ["p4"]);
    assert_eq!(panels_in(&current, "a"), ["p1", "p9"]);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p9"));
}

#[test]
fn a_daemon_op_does_not_clear_dropped() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    sim.outside_write(bytes_of(&with_active(&two_tiles(), "a", "p1")), Millis(10));
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_some());
    place(&mut sim, "p9", None, Millis(20));
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_some());
    unplace(&mut sim, "p9", Millis(30));
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_some());
    sim.mutate(vec![set_active("a", "p2")], Millis(40)).unwrap();
    assert!(sim
        .layouts
        .status(&space("main"))
        .unwrap()
        .dropped
        .is_none());
}

#[test]
fn an_outside_edit_to_the_placed_tiles_panels_drops_the_placement() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", Some("a"), Millis(0));
    let edited = layout(split(
        0.5,
        tile("a", &["p2", "p3"], Some("p2")),
        tile("b", &["p4"], Some("p4")),
    ));
    sim.outside_write(bytes_of(&edited), Millis(10));
    let dropped = sim.layouts.status(&space("main")).unwrap().dropped.unwrap();
    assert_eq!(dropped.op_count, 1);
    assert!(dropped.fields.contains(&FieldPath::TilePanels(t("a"))));
}

#[test]
fn a_dropped_placement_is_placed_again_without_activating() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", Some("a"), Millis(0));
    let edited = layout(split(
        0.5,
        tile("a", &["p2", "p3"], Some("p2")),
        tile("b", &["p4"], Some("p4")),
    ));
    sim.outside_write(bytes_of(&edited), Millis(10));
    let current = sim.current("main");
    assert_eq!(panels_in(&current, "a"), ["p2", "p3", "p9"]);
    assert_eq!(active_of(&current, "a").as_deref(), Some("p2"));
    sim.layouts.tick(Millis(510));
    sim.settle(Millis(510));
    last_write_is_current(&sim);
}

#[test]
fn an_outside_edit_to_another_tile_keeps_the_placement() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", Some("a"), Millis(0));
    let edited = layout(split(
        0.5,
        tile("a", &["p1", "p2", "p3"], Some("p2")),
        tile("b", &["p4", "p5"], Some("p4")),
    ));
    sim.outside_write(bytes_of(&edited), Millis(10));
    let status = sim.layouts.status(&space("main")).unwrap();
    assert!(status.dropped.is_none());
    assert_eq!(active_of(&status.layout, "a").as_deref(), Some("p9"));
    assert_eq!(panels_in(&status.layout, "b"), ["p4", "p5"]);
    sim.layouts.tick(Millis(510));
    sim.settle(Millis(510));
    assert_eq!(sim.written(), 1);
    last_write_is_current(&sim);
}

#[test]
fn removing_the_file_moves_a_pending_placement_to_the_default_tile() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", Some("b"), Millis(0));
    sim.disk.remove(&space("main"));
    sim.layouts.apply_change(&space("main"));
    sim.settle(Millis(10));
    let current = sim.current("main");
    let default = combined::core::default_layout();
    let first = combined::core::first_tile(&default.tabs[0].root).id.clone();
    assert_eq!(
        tile_of_panel(&current, "p9").as_deref(),
        Some(first.as_str())
    );
}

#[test]
fn a_written_placement_is_not_placed_again_after_an_outside_removal() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", None, Millis(0));
    sim.layouts.tick(Millis(500));
    sim.settle(Millis(500));
    sim.outside_write(bytes_of(&two_tiles()), Millis(600));
    assert!(!holds(&sim.current("main"), "p9"));
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    assert_eq!(sim.written(), 1);
}

#[test]
fn a_client_close_tile_before_the_write_ends_the_placement() {
    let mut sim = Sim::open(&two_tiles());
    place(&mut sim, "p9", Some("b"), Millis(0));
    sim.mutate(vec![close("b")], Millis(10)).unwrap();
    assert!(!holds(&sim.current("main"), "p9"));
    sim.layouts.tick(Millis(510));
    sim.settle(Millis(510));
    assert!(!holds(&sim.current("main"), "p9"));
    last_write_is_current(&sim);
}

#[test]
fn a_client_mutate_against_the_pre_placement_revision_is_stale() {
    let mut sim = Sim::open(&two_tiles());
    let before = sim.revision("main");
    place(&mut sim, "p9", None, Millis(0));
    assert_eq!(sim.revision("main"), LayoutRevision(before.0 + 1));
    let result = sim.layouts.mutate(
        MAIN,
        &space("main"),
        3,
        before,
        vec![set_active("a", "p3")],
        Millis(1),
    );
    assert_eq!(result, Err(MutateError::Stale));
}

// Writes take their bytes when they start

/// Runs the debounce out and leaves the write effect unanswered, as when the server queues it.
fn flush_and_hold(sim: &mut Sim, now: Millis) -> SpaceId {
    sim.layouts.tick(now);
    let effects = sim.layouts.take_effects();
    let [LayoutEffect::Write { space, .. }] = effects.as_slice() else {
        panic!("expected one write, got {effects:?}");
    };
    space.clone()
}

fn read_found(sim: &mut Sim, bytes: Vec<u8>, now: Millis) {
    sim.layouts.apply_read(
        &space("main"),
        LayoutRead::Found {
            hash: hash(&bytes),
            bytes,
            read_only: false,
        },
        now,
    );
}

#[test]
fn a_write_started_after_a_rebasing_read_carries_the_rebased_layout() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    read_found(
        &mut sim,
        bytes_of(&with_ratio(&two_tiles(), 0.3)),
        Millis(510),
    );

    let start = sim.layouts.start_write(&held, Millis(520)).unwrap();

    let expected = with_active(&with_ratio(&two_tiles(), 0.3), "a", "p3");
    assert_eq!(start.bytes, bytes_of(&expected));
    assert_eq!(
        start.known_hash,
        Some(hash(&bytes_of(&with_ratio(&two_tiles(), 0.3))))
    );
    sim.layouts.apply_write(
        &held,
        LayoutWritten::Ok {
            hash: hash(&start.bytes),
            read_only: false,
        },
        Millis(530),
    );
    assert_eq!(sim.current("main"), expected);
}

#[test]
fn a_write_whose_batch_a_read_dropped_writes_nothing() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    let outside = with_active(&two_tiles(), "a", "p1");
    read_found(&mut sim, bytes_of(&outside), Millis(510));

    assert_eq!(sim.layouts.start_write(&held, Millis(520)), None);

    assert_eq!(sim.current("main"), outside);
    assert_eq!(sim.layouts.next_deadline(), None);
    assert_eq!(sim.layouts.start_write(&held, Millis(530)), None);
}

#[test]
fn a_write_started_after_a_failed_read_writes_nothing_until_a_read_succeeds() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    sim.layouts.apply_read(
        &held,
        LayoutRead::Failed("permission denied".to_string()),
        Millis(510),
    );

    assert_eq!(sim.layouts.start_write(&held, Millis(520)), None);
    assert!(sim.layouts.next_deadline().is_some());

    sim.layouts.apply_change(&held);
    sim.settle(Millis(600));
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    assert_eq!(sim.written(), 1);
}

#[test]
fn a_write_started_after_an_invalid_read_writes_nothing() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(alternate(0), Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    read_found(&mut sim, b"garbage".to_vec(), Millis(510));

    assert_eq!(sim.layouts.start_write(&held, Millis(520)), None);

    assert_eq!(sim.layouts.next_deadline(), None);
    sim.layouts.tick(Millis(100_000));
    assert!(write_effects(&sim.layouts.take_effects()).is_empty());
}

#[test]
fn ops_accepted_before_a_write_starts_go_out_with_it() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    sim.mutate(vec![set_ratio(&["a", "b"], 0.4)], Millis(510))
        .unwrap();

    let start = sim.layouts.start_write(&held, Millis(520)).unwrap();
    let expected = with_active(&with_ratio(&two_tiles(), 0.4), "a", "p3");
    assert_eq!(start.bytes, bytes_of(&expected));

    sim.layouts.apply_write(
        &held,
        LayoutWritten::Ok {
            hash: hash(&start.bytes),
            read_only: false,
        },
        Millis(530),
    );
    assert_eq!(sim.current("main"), expected);
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn ops_accepted_after_a_write_starts_stay_pending() {
    let mut sim = Sim::open(&two_tiles());
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let held = flush_and_hold(&mut sim, Millis(500));
    let start = sim.layouts.start_write(&held, Millis(510)).unwrap();
    assert_eq!(start.bytes, bytes_of(&with_active(&two_tiles(), "a", "p3")));
    sim.mutate(vec![set_ratio(&["a", "b"], 0.4)], Millis(520))
        .unwrap();

    sim.layouts.apply_write(
        &held,
        LayoutWritten::Ok {
            hash: hash(&start.bytes),
            read_only: false,
        },
        Millis(530),
    );

    let expected = with_active(&with_ratio(&two_tiles(), 0.4), "a", "p3");
    assert_eq!(sim.current("main"), expected);
    assert_eq!(sim.layouts.next_deadline(), Some(Millis(1_030)));
    sim.layouts.tick(Millis(1_030));
    assert_eq!(
        write_effects(&sim.layouts.take_effects()),
        [("main".to_string(), 1)]
    );
}

#[test]
fn start_write_with_no_write_in_flight_is_none() {
    let mut sim = Sim::open(&two_tiles());
    assert_eq!(sim.layouts.start_write(&space("main"), Millis(0)), None);
    assert_eq!(sim.layouts.start_write(&space("other"), Millis(0)), None);

    sim.mutate(alternate(0), Millis(0)).unwrap();
    let deadline = sim.layouts.next_deadline();
    assert_eq!(sim.layouts.start_write(&space("main"), Millis(10)), None);
    assert_eq!(sim.layouts.next_deadline(), deadline);
    assert!(sim.layouts.take_effects().is_empty());

    let held = flush_and_hold(&mut sim, Millis(500));
    let start: WriteStart = sim.layouts.start_write(&held, Millis(510)).unwrap();
    assert!(!start.bytes.is_empty());
    sim.layouts.apply_write(
        &held,
        LayoutWritten::Ok {
            hash: hash(&start.bytes),
            read_only: false,
        },
        Millis(520),
    );
    assert_eq!(sim.layouts.start_write(&held, Millis(530)), None);
}

#[test]
fn event_revision_starts_after_the_first_read() {
    let mut sim = Sim::new(LayoutTiming::default());
    assert_eq!(sim.layouts.event_revision(&space("main")), None);
    sim.disk.insert(space("main"), bytes_of(&two_tiles()));
    sim.watch(MAIN, "main", Millis(0));
    assert_eq!(sim.layouts.event_revision(&space("main")), None);
    let read = sim.revision("main");
    sim.outside_write(bytes_of(&with_ratio(&two_tiles(), 0.3)), Millis(10));
    assert_eq!(
        sim.layouts.event_revision(&space("main")),
        Some(LayoutRevision(read.0 + 1))
    );
}

// Layout tabs: an outside edit against pending changes

/// Tabs `main` (`a` | `b`), `two` (`c` | `d`) and `three` (`e`).
fn three_tabs() -> SpaceLayout {
    tabbed(vec![
        tab(
            "main",
            split(
                0.5,
                tile("a", &["p1", "p2"], Some("p1")),
                tile("b", &["p3"], Some("p3")),
            ),
        ),
        tab(
            "two",
            split(
                0.5,
                tile("c", &["p4", "p5"], Some("p4")),
                tile("d", &["p6"], Some("p6")),
            ),
        ),
        tab("three", tile("e", &["p7", "p8"], Some("p7"))),
    ])
}

fn after(base: &SpaceLayout, ops: &[LayoutOp]) -> SpaceLayout {
    apply_ops(base, &identity_origins(base), ops)
        .unwrap()
        .layout
}

fn add_tab(id: &str, tile: &str) -> LayoutOp {
    LayoutOp::AddTab {
        new_tab: tab_id(id),
        new_tile: t(tile),
    }
}

fn rename(id: &str, name: &str) -> LayoutOp {
    LayoutOp::RenameTab {
        tab: tab_id(id),
        name: Some(name.to_string()),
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

fn split_tile(tile: &str, new_tile: &str) -> LayoutOp {
    LayoutOp::SplitTile {
        tile: t(tile),
        dir: combined::model::SplitDir::V,
        new_tile: t(new_tile),
        ratio: 0.5,
        panel: None,
        new_first: false,
    }
}

fn add_panel(panel: &str, tile: &str) -> LayoutOp {
    LayoutOp::AddPanel {
        panel: p(panel),
        tile: Some(t(tile)),
        activate: true,
    }
}

fn move_panel(panel: &str, from: &str, to: &str) -> LayoutOp {
    LayoutOp::MovePanel {
        panel: p(panel),
        from: Some(t(from)),
        to_tile: t(to),
        index: 0,
    }
}

fn remove_panel(panel: &str, tile: &str) -> LayoutOp {
    LayoutOp::RemovePanel {
        panel: p(panel),
        tile: Some(t(tile)),
    }
}

/// Holds `pending`, lands `outside` over `base`, and checks that exactly the ops at `kept`
/// survive, on top of the outside edit, and are written once.
#[track_caller]
fn outside_edit(
    case: &str,
    base: &SpaceLayout,
    pending: &[LayoutOp],
    outside: &SpaceLayout,
    kept: &[usize],
) {
    let mut sim = Sim::open(base);
    sim.mutate(pending.to_vec(), Millis(0)).unwrap();

    sim.outside_write(bytes_of(outside), Millis(100));

    let survivors: Vec<LayoutOp> = kept.iter().map(|&n| pending[n].clone()).collect();
    let expected = after(outside, &survivors);
    let status = sim.layouts.status(&space("main")).unwrap();
    assert_eq!(status.layout, expected, "{case}");
    let dropped = pending.len() - kept.len();
    assert_eq!(
        status.dropped.map_or(0, |batch| batch.op_count),
        dropped,
        "{case}"
    );
    assert_eq!(
        sim.layouts.next_deadline().is_some(),
        !kept.is_empty(),
        "{case}"
    );
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    assert_eq!(sim.written(), usize::from(!kept.is_empty()), "{case}");
    assert_eq!(sim.disk[&space("main")], bytes_of(&expected), "{case}");
}

#[test]
fn a_pending_change_survives_an_outside_edit_elsewhere() {
    let base = three_tabs();
    let edit = |ops: &[LayoutOp]| after(&base, ops);
    let in_a = [set_active("a", "p2")];

    let other_tab = edit(&[set_active("c", "p5")]);
    outside_edit("an edit in another tab", &base, &in_a, &other_tab, &[0]);
    let added = edit(&[add_tab("four", "f")]);
    outside_edit("a new tab", &base, &in_a, &added, &[0]);
    let removed = edit(&[close_tab("two")]);
    outside_edit("another tab removed", &base, &in_a, &removed, &[0]);

    let reshaped = edit(&[split_tile("a", "n")]);
    outside_edit(
        "a rename against a tree edit",
        &base,
        &[rename("main", "x")],
        &reshaped,
        &[0],
    );
    let resized = edit(&[set_ratio(&["a", "b"], 0.3)]);
    outside_edit(
        "a close against a ratio",
        &base,
        &[close_tab("main")],
        &resized,
        &[0],
    );
    let renamed = edit(&[rename("main", "theirs")]);
    outside_edit(
        "a close against a name",
        &base,
        &[close_tab("main")],
        &renamed,
        &[0],
    );

    let ours = [add_tab("ours", "o")];
    for (case, outside) in [
        ("a new tab", &added),
        ("a removed tab", &removed),
        ("a tree edit", &reshaped),
    ] {
        outside_edit(
            &format!("add tab against {case}"),
            &base,
            &ours,
            outside,
            &[0],
        );
    }

    let reorder = [move_tab("three", 0)];
    outside_edit("reorder against a new tab", &base, &reorder, &added, &[0]);
    outside_edit(
        "reorder against a removed tab, its index clamped",
        &base,
        &[move_tab("main", 2)],
        &removed,
        &[0],
    );

    let split_elsewhere = edit(&[split_tile("c", "m")]);
    outside_edit(
        "splits in two tabs",
        &base,
        &[split_tile("a", "n")],
        &split_elsewhere,
        &[0],
    );
}

#[test]
fn only_the_conflicting_tabs_changes_are_dropped() {
    let base = three_tabs();
    let edit = |ops: &[LayoutOp]| after(&base, ops);

    // The ops in `three` share no tab with the refused ones, and survive each edit.
    let in_three = set_active("e", "p8");
    let with = |ops: &[LayoutOp]| {
        let mut all = ops.to_vec();
        all.push(in_three.clone());
        all
    };

    let theirs = edit(&[rename("main", "theirs")]);
    outside_edit(
        "rename against rename",
        &base,
        &with(&[rename("main", "ours")]),
        &theirs,
        &[1],
    );
    for (case, ops) in [
        (
            "contents",
            vec![set_active("b", "p3"), remove_panel("p3", "b")],
        ),
        ("shape", vec![split_tile("a", "n")]),
    ] {
        let outside = edit(&ops);
        outside_edit(
            &format!("close against a change of {case}"),
            &base,
            &with(&[close_tab("main")]),
            &outside,
            &[1],
        );
    }
    let reordered = edit(&[move_tab("two", 0)]);
    outside_edit(
        "reorder against reorder",
        &base,
        &with(&[move_tab("main", 2)]),
        &reordered,
        &[1],
    );
    let split_there = edit(&[split_tile("a", "m")]);
    outside_edit(
        "splits in one tab",
        &base,
        &with(&[set_active("a", "p2"), split_tile("b", "n")]),
        &split_there,
        &[2],
    );
    let source_changed = edit(&[set_active("a", "p2")]);
    let target_changed = edit(&[set_active("c", "p5")]);
    for (case, outside) in [("source", source_changed), ("target", target_changed)] {
        outside_edit(
            &format!("a move between tabs against a change of its {case}"),
            &base,
            &with(&[
                set_ratio(&["a", "b"], 0.3),
                move_panel("p1", "a", "c"),
                set_ratio(&["c", "d"], 0.3),
            ]),
            &outside,
            &[3],
        );
    }
}

#[test]
fn an_outside_edit_that_removes_a_tab_drops_only_that_tabs_changes() {
    let base = three_tabs();
    let removed = after(&base, &[close_tab("two")]);
    outside_edit(
        "a removed tab",
        &base,
        &[
            set_active("c", "p5"),
            set_active("a", "p2"),
            rename("two", "gone"),
        ],
        &removed,
        &[1],
    );
}

#[test]
fn the_file_wins_over_a_pending_data_panel_or_the_close_of_what_became_the_last_tab() {
    let base = three_tabs();
    let held_in_two = after(&base, &[add_panel("new", "d")]);
    outside_edit(
        "a panel added here and there",
        &base,
        &[add_panel("new", "a"), set_active("e", "p8")],
        &held_in_two,
        &[1],
    );
    let moved_to_two = after(&base, &[move_panel("p7", "e", "d")]);
    outside_edit(
        "a panel moved here and there",
        &base,
        &[move_panel("p7", "e", "a"), set_active("c", "p5")],
        &moved_to_two,
        &[1],
    );

    let only_main = after(&base, &[close_tab("two"), close_tab("three")]);
    outside_edit(
        "the close of the last tab",
        &base,
        &[close_tab("main"), add_tab("ours", "o")],
        &only_main,
        &[1],
    );
}

#[test]
fn a_tab_added_past_the_limit_drops_only_the_ops_that_no_longer_fit() {
    let more: Vec<LayoutOp> = (0..11)
        .map(|n| add_tab(&format!("lt-{n}"), &format!("t-{n}")))
        .collect();
    let base = after(&three_tabs(), &more);
    let theirs = after(&base, &[add_tab("theirs", "z")]);
    outside_edit(
        "two new tabs where one fits",
        &base,
        &[add_tab("x", "tx"), add_tab("y", "ty")],
        &theirs,
        &[0],
    );
}

#[test]
fn with_one_tab_a_conflict_drops_the_whole_batch() {
    let base = two_tiles();
    let outside = with_active(&base, "a", "p1");
    outside_edit(
        "one tab",
        &base,
        &[set_ratio(&["a", "b"], 0.3), set_active("a", "p3")],
        &outside,
        &[],
    );
}

/// Holds `ops` and starts their write, so that an outside edit lands while it is in flight.
fn write_in_flight(sim: &mut Sim, ops: Vec<LayoutOp>) -> WriteStart {
    sim.mutate(ops, Millis(0)).unwrap();
    sim.layouts.tick(Millis(500));
    assert_eq!(sim.layouts.take_effects().len(), 1);
    sim.layouts
        .start_write(&space("main"), Millis(500))
        .unwrap()
}

#[test]
fn a_write_in_flight_carries_the_survivors_and_they_are_written_once() {
    let main = space("main");
    let base = three_tabs();
    let mut sim = Sim::open(&base);
    write_in_flight(&mut sim, vec![set_active("a", "p2"), add_tab("ours", "o")]);
    let outside = bytes_of(&after(&base, &[remove_panel("p1", "a")]));

    sim.layouts
        .apply_write_conflict(&main, found(&outside), Millis(600));

    let status = sim.layouts.status(&main).unwrap();
    assert_eq!(status.dropped.map(|batch| batch.op_count), Some(1));
    sim.disk.insert(main.clone(), outside);
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    assert_eq!(sim.written(), 1);
    assert_eq!(sim.disk[&main], bytes_of(&sim.current("main")));
    assert_eq!(sim.current("main").tabs.len(), 4);
    assert_eq!(sim.layouts.next_deadline(), None);
}

#[test]
fn a_write_counts_only_its_survivors_when_it_ends_after_an_outside_read() {
    let main = space("main");
    let base = three_tabs();
    let mut sim = Sim::open(&base);
    let start = write_in_flight(&mut sim, vec![set_active("a", "p2"), add_tab("ours", "o")]);
    sim.mutate(vec![set_active("e", "p8")], Millis(550))
        .unwrap();
    let outside = bytes_of(&after(&base, &[remove_panel("p1", "a")]));
    sim.outside_write(outside, Millis(600));
    assert_eq!(
        sim.layouts
            .status(&main)
            .unwrap()
            .dropped
            .map(|batch| batch.op_count),
        Some(1)
    );

    sim.layouts.apply_write(
        &main,
        LayoutWritten::Ok {
            hash: hash(&start.bytes),
            read_only: false,
        },
        Millis(700),
    );

    // The survivor in the write is done with; the later op is still to be written.
    assert_eq!(
        sim.layouts.status(&main).unwrap().dropped.unwrap().op_count,
        1
    );
    sim.layouts.tick(Millis(10_000));
    sim.settle(Millis(10_000));
    assert_eq!(sim.written(), 1);
    assert_eq!(sim.disk[&main], bytes_of(&sim.current("main")));
    assert_eq!(
        active_of_tab(&sim.current("main"), 2, "e").as_deref(),
        Some("p8")
    );
}

fn active_of_tab(layout: &SpaceLayout, tab: usize, tile: &str) -> Option<String> {
    find_tile(&layout.tabs[tab].root, tile)?
        .active
        .as_ref()
        .map(|panel| panel.as_str().to_string())
}

#[test]
fn an_unusable_file_keeps_the_last_good_tabs_and_is_not_written() {
    let main = space("main");
    let base = three_tabs();
    let mut sim = Sim::open(&base);
    sim.mutate(vec![add_tab("ours", "o")], Millis(0)).unwrap();
    let held = sim.current("main");
    let unusable = br#"{"version":2,"tabs":[]}"#.to_vec();

    sim.outside_write(unusable.clone(), Millis(100));

    let status = sim.layouts.status(&main).unwrap();
    assert_eq!(status.layout, held);
    assert!(status.error.unwrap().contains("the layout has no tabs"));
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
    assert_eq!(sim.disk[&main], unusable);
}

#[test]
fn opening_a_file_of_either_version_writes_nothing() {
    for base in [two_tiles(), three_tabs()] {
        let mut sim = Sim::open(&base);
        sim.layouts.flush_all(Millis(100_000));
        sim.settle(Millis(100_000));
        assert_eq!(sim.written(), 0);
        assert_eq!(sim.current("main"), base);
    }
}

#[test]
fn a_panel_in_a_later_tab_counts_as_placed_and_is_taken_out_of_it() {
    let main = space("main");
    let mut sim = Sim::open(&three_tabs());
    assert!(sim.layouts.is_placed(&main, &p("p7")));

    sim.layouts.place(&main, p("p7"), None, Millis(0));
    assert_eq!(
        sim.current("main"),
        three_tabs(),
        "not placed a second time"
    );

    sim.layouts.unplace(&main, &p("p7"), Millis(0));
    assert!(!sim.layouts.is_placed(&main, &p("p7")));
}

#[test]
fn a_snapshot_carries_every_tab_in_order_with_its_name() {
    let sim = Sim::open(&three_tabs());
    let status = sim.layouts.status(&space("main")).unwrap();
    let snapshot = layout_snapshot(&space("main"), &status).unwrap();
    let tabs: Vec<(&str, Option<&str>)> = snapshot
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.name.as_deref()))
        .collect();
    let stored: Vec<(&str, Option<&str>)> = status
        .layout
        .tabs
        .iter()
        .map(|tab| (tab.id.as_str(), tab.name.as_deref()))
        .collect();
    assert_eq!(tabs, stored);
    assert_eq!(tabs.len(), 3);
}

#[test]
fn an_agents_placement_goes_in_its_tile_or_nowhere() {
    let main = space("main");
    let mut sim = Sim::open(&three_tabs());
    let before = sim.current("main");

    sim.layouts.place_in(&main, p("new"), t("gone"), Millis(0));
    assert_eq!(sim.current("main"), before);
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
}

/// A pending add into a tab that an outside edit removes: the daemon's strict placement is
/// forgotten, not reported as dropped, and isn't applied when the tab comes back before a flush.
#[test]
fn a_placement_into_a_tab_removed_outside_is_forgotten() {
    let main = space("main");
    let kept = tab("main", tile("a", &[], None));
    let removed = tab("other", tile("b", &[], None));
    let mut sim = Sim::open(&tabbed(vec![kept.clone(), removed.clone()]));
    sim.layouts.place_in(&main, p("new"), t("b"), Millis(0));
    assert!(sim.layouts.is_placed(&main, &p("new")));

    sim.outside_write(bytes_of(&tabbed(vec![kept.clone()])), Millis(10));
    assert!(!sim.layouts.is_placed(&main, &p("new")));
    assert_eq!(sim.layouts.status(&main).unwrap().dropped, None);

    let restored = tabbed(vec![kept, removed]);
    sim.outside_write(bytes_of(&restored), Millis(20));
    assert!(!sim.layouts.is_placed(&main, &p("new")));
    assert_eq!(sim.current("main"), restored);
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0);
}

#[test]
fn a_clients_add_into_a_tile_removed_outside_stays_in_its_layout_tab() {
    let first = tab("main", tile("a", &[], None));
    let second = tab(
        "other",
        split(0.5, tile("b", &[], None), tile("c", &[], None)),
    );
    let mut sim = Sim::open(&tabbed(vec![first.clone(), second]));
    sim.mutate(vec![add_panel("mine", "c")], Millis(0)).unwrap();

    let closed = tabbed(vec![first.clone(), tab("other", tile("b", &[], None))]);
    sim.outside_write(bytes_of(&closed), Millis(10));
    let kept = tabbed(vec![
        first,
        tab("other", tile("b", &["mine"], Some("mine"))),
    ]);
    assert_eq!(sim.current("main"), kept);
    assert_eq!(sim.layouts.status(&space("main")).unwrap().dropped, None);
}

#[test]
fn a_clients_add_into_a_layout_tab_removed_outside_is_dropped() {
    let first = tab("main", tile("a", &[], None));
    let mut sim = Sim::open(&tabbed(vec![
        first.clone(),
        tab("other", tile("b", &[], None)),
    ]));
    sim.mutate(vec![add_panel("mine", "b")], Millis(0)).unwrap();

    let removed = tabbed(vec![first]);
    sim.outside_write(bytes_of(&removed), Millis(10));
    assert_eq!(sim.current("main"), removed);
    let dropped = sim.layouts.status(&space("main")).unwrap().dropped;
    assert_eq!(dropped.map(|batch| batch.op_count), Some(1));
}

/// The daemon's own add isn't a client's: it keeps the first tile of the first tab.
#[test]
fn a_daemon_add_into_a_tile_removed_outside_goes_to_the_first_tile() {
    let first = tab("main", tile("a", &[], None));
    let second = tab(
        "other",
        split(0.5, tile("b", &[], None), tile("c", &[], None)),
    );
    let mut sim = Sim::open(&tabbed(vec![first.clone(), second]));
    place(&mut sim, "p9", Some("c"), Millis(0));

    let other = tab("other", tile("b", &[], None));
    sim.outside_write(bytes_of(&tabbed(vec![first, other.clone()])), Millis(10));
    let first = tab("main", tile("a", &["p9"], Some("p9")));
    assert_eq!(sim.current("main"), tabbed(vec![first, other]));
}

/// Forgetting a placement costs the tab's other pending changes nothing.
#[test]
fn a_change_beside_a_forgotten_placement_survives() {
    let main = space("main");
    let mut sim = Sim::open(&two_tiles());
    sim.layouts.place_in(&main, p("new"), t("b"), Millis(0));
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();

    let closed = layout(tile("a", &["p1", "p2", "p3"], Some("p2")));
    sim.outside_write(bytes_of(&closed), Millis(10));
    assert_eq!(sim.current("main"), with_active(&closed, "a", "p3"));
    assert_eq!(sim.layouts.status(&main).unwrap().dropped, None);
}

/// A placement whose tile the outside edit removed isn't one of the dropped changes, though the
/// others in its tab are.
#[test]
fn a_forgotten_placement_is_not_counted_among_the_dropped_changes() {
    let main = space("main");
    let closed = layout(tile("a", &["p1", "p2", "p3"], Some("p1")));
    let mut sim = Sim::open(&two_tiles());
    sim.layouts.place_in(&main, p("new"), t("b"), Millis(0));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.mutate(alternate(1), Millis(0)).unwrap();

    sim.outside_write(bytes_of(&closed), Millis(10));
    assert_eq!(sim.current("main"), closed);
    let dropped = sim.layouts.status(&main).unwrap().dropped;
    assert_eq!(dropped.map(|batch| batch.op_count), Some(2));

    // One whose tile is still there is dropped with them, and counted.
    let edited = with_active(&two_tiles(), "a", "p1");
    let mut sim = Sim::open(&two_tiles());
    sim.layouts.place_in(&main, p("new"), t("b"), Millis(0));
    sim.mutate(alternate(0), Millis(0)).unwrap();
    sim.mutate(alternate(1), Millis(0)).unwrap();
    sim.outside_write(bytes_of(&edited), Millis(10));
    let dropped = sim.layouts.status(&main).unwrap().dropped;
    assert_eq!(dropped.map(|batch| batch.op_count), Some(3));
}

/// What a surviving change touched is still known once a placement before it is forgotten, so a
/// second outside edit of the same field wins over it as the first would.
#[test]
fn a_change_kept_beside_a_forgotten_placement_gives_way_to_a_second_outside_edit() {
    let main = space("main");
    let mut sim = Sim::open(&two_tiles());
    sim.layouts.place_in(&main, p("new"), t("b"), Millis(0));
    sim.mutate(vec![set_active("a", "p3")], Millis(0)).unwrap();
    let closed = layout(tile("a", &["p1", "p2", "p3"], Some("p2")));
    sim.outside_write(bytes_of(&closed), Millis(10));
    assert_eq!(sim.current("main"), with_active(&closed, "a", "p3"));

    let edited = with_active(&closed, "a", "p1");
    sim.outside_write(bytes_of(&edited), Millis(20));
    assert_eq!(sim.current("main"), edited);
    let dropped = sim.layouts.status(&main).unwrap().dropped;
    assert_eq!(dropped.map(|batch| batch.op_count), Some(1));
    sim.layouts.flush_all(Millis(100_000));
    sim.settle(Millis(100_000));
    assert_eq!(sim.written(), 0, "the outside edit was overwritten");
}

#![cfg(feature = "test-support")]
//! Direct proofs of dependent result retention, without a scheduler or event bus.

use combined::core::{
    canonical_json, DependentCache, DependentCacheLimits, RefDigest, RetainedOutcome,
    RetainedResult, RowTitles,
};
use combined::model::{Millis, SpaceId};
use serde_json::json;

const PANEL: &str = "detail";

fn space() -> SpaceId {
    SpaceId("/test/project".into())
}

fn result(id: u64, finished_at: u64) -> RetainedResult<&'static str> {
    RetainedResult {
        result_id: id,
        finished_at: Millis(finished_at),
        outcome: RetainedOutcome::Ok,
        value: "[]",
    }
}

#[test]
fn exact_input_selects_newest_matching_result() {
    let mut cache = DependentCache::new(DependentCacheLimits::default());
    let space = space();
    let other_space = SpaceId("/test/other".into());
    let input = json!({
        "revision": 2,
        "manifest": "manifest-1",
        "kind": "kind-1",
        "params": {"limit": 10},
        "state": {"selected_pr": {"id": "123"}},
        "last": "selected_pr",
        "cursor": null
    });
    let canonical = canonical_json(&input);
    let partial = RetainedResult {
        outcome: RetainedOutcome::Partial,
        value: r#"{"records":[{}],"errors":[{"code":"source_failed"}]}"#,
        ..result(4, 20)
    };
    for (space, panel, result) in [
        (&space, PANEL, partial),
        (&space, PANEL, result(3, 20)),
        (&space, PANEL, result(8, 19)),
        (&other_space, PANEL, result(9, 21)),
        (&space, "other", result(10, 22)),
    ] {
        assert!(cache
            .prepare(space.clone(), panel.into(), canonical.clone(), result)
            .unwrap()
            .commit()
            .is_empty());
    }

    let newest = cache.newest(&space, PANEL, &canonical).unwrap();
    assert_eq!(newest.result_id, 4);
    assert_eq!(newest.outcome, RetainedOutcome::Partial);
    assert!(newest.value.contains("source_failed"));
    assert_eq!(
        cache.get(&space, PANEL, &canonical, 3).unwrap().outcome,
        RetainedOutcome::Ok
    );
    assert!(cache.get(&space, PANEL, &canonical, 4).is_some());
    assert!(cache.get(&other_space, PANEL, &canonical, 4).is_none());
    assert!(cache.get(&space, "other", &canonical, 4).is_none());
    assert!(cache.get(&space, PANEL, &canonical, 1).is_none());
    assert_eq!(cache.get_by_id(&space, PANEL, 4).unwrap().result_id, 4);
    assert!(cache.get_by_id(&other_space, PANEL, 4).is_none());
    assert!(cache.get_by_id(&space, "other", 4).is_none());

    for (field, value) in [
        ("revision", json!(3)),
        ("manifest", json!("manifest-2")),
        ("kind", json!("kind-2")),
        ("params", json!({"limit": 20})),
        ("state", json!({"selected_pr": {"id": "456"}})),
        ("last", json!(null)),
        ("cursor", json!("next")),
    ] {
        let mut other = input.clone();
        other[field] = value;
        let other = canonical_json(&other);
        assert!(cache.get(&space, PANEL, &other, 4).is_none(), "{field}");
        assert!(cache.newest(&space, PANEL, &other).is_none(), "{field}");
    }
}

fn keep<T: AsRef<str>>(
    cache: &mut DependentCache<T>,
    space: &SpaceId,
    panel: &str,
    input: &str,
    result: RetainedResult<T>,
) -> Vec<u64> {
    cache
        .prepare(space.clone(), panel.into(), input.into(), result)
        .unwrap()
        .commit()
}

#[test]
fn production_entry_limit_holds_at_most_256_results() {
    let mut cache = DependentCache::new(DependentCacheLimits::default());
    let space = space();
    for id in 1..=256 {
        assert!(keep(&mut cache, &space, PANEL, "{}", result(id, id)).is_empty());
    }
    assert_eq!(keep(&mut cache, &space, PANEL, "{}", result(257, 257)), [1]);
    assert!(cache.get(&space, PANEL, "{}", 1).is_none());
    for id in 2..=257 {
        assert!(cache.get(&space, PANEL, "{}", id).is_some());
    }
}

#[test]
fn production_byte_limit_is_32_mib() {
    let mut cache = DependentCache::new(DependentCacheLimits::default());
    let space = space();
    let charge_without_body = 256 + space.0.len() + PANEL.len() + "{}".len() + "[\"\"]".len();
    let output = format!(
        "[\"{}\"]",
        "a".repeat(32 * 1024 * 1024 / 64 - charge_without_body)
    );
    for id in 1..=64 {
        let entry = RetainedResult {
            value: output.as_str(),
            ..result(id, id)
        };
        assert!(keep(&mut cache, &space, PANEL, "{}", entry).is_empty());
    }
    assert_eq!(keep(&mut cache, &space, PANEL, "{}", result(65, 65)), [1]);
    assert!(cache.get(&space, PANEL, "{}", 1).is_none());
    assert!(cache.get(&space, PANEL, "{}", 2).is_some());
}

#[test]
fn byte_limit_charges_output_and_key_and_evicts_oldest_then_lowest_id() {
    let space = SpaceId("/test/prøject".into());
    let panel = "détail";
    let input = r#"{"last":"clé"}"#;
    let output = r#"["λ"]"#;
    let charge = 256 + space.0.len() + panel.len() + input.len() + output.len();
    let mut cache = DependentCache::new(DependentCacheLimits {
        max_bytes: 3 * charge,
        max_entries: 10,
    });
    for (id, finished_at) in [(5, 10), (1, 20), (3, 10)] {
        let entry = RetainedResult {
            value: output,
            ..result(id, finished_at)
        };
        assert!(keep(&mut cache, &space, panel, input, entry).is_empty());
    }
    assert_eq!(cache.get(&space, panel, input, 3).unwrap().value, output);

    // The new entry needs one more byte than each old entry, so one eviction isn't enough.
    let bigger = RetainedResult {
        value: r#"["λx"]"#,
        ..result(7, 30)
    };
    assert_eq!(keep(&mut cache, &space, panel, input, bigger), [3, 5]);
    assert!(cache.get(&space, panel, input, 3).is_none());
    assert!(cache.get(&space, panel, input, 5).is_none());
    assert!(cache.get(&space, panel, input, 1).is_some());
    assert!(cache.get(&space, panel, input, 7).is_some());
}

#[test]
fn oversized_overflowing_and_duplicate_results_leave_retention_intact() {
    let space = space();
    let mut cache = DependentCache::new(DependentCacheLimits {
        max_bytes: 256 + space.0.len() + PANEL.len() + "{}".len() + "[]".len(),
        max_entries: 1,
    });
    assert!(keep(&mut cache, &space, PANEL, "{}", result(1, 1)).is_empty());

    let oversized = RetainedResult {
        value: "[{}]",
        ..result(2, 2)
    };
    assert!(cache
        .prepare(space.clone(), PANEL.into(), "{}".into(), oversized)
        .is_none());
    assert!(cache.get(&space, PANEL, "{}", 1).is_some());

    assert!(cache
        .prepare_with_size_for_test(
            space.clone(),
            PANEL.into(),
            "{}".into(),
            result(2, 2),
            usize::MAX,
        )
        .is_none());
    assert!(cache.get(&space, PANEL, "{}", 1).is_some());

    assert!(cache
        .prepare(space.clone(), PANEL.into(), "[]".into(), result(1, 3))
        .is_none());
    assert!(cache.get(&space, PANEL, "{}", 1).is_some());
    assert_eq!(keep(&mut cache, &space, PANEL, "{}", result(2, 2)), [1]);
}

#[test]
fn either_zero_limit_refuses_admission() {
    let space = space();
    for (max_bytes, max_entries) in [(0, 1), (1024, 0)] {
        let mut cache = DependentCache::new(DependentCacheLimits {
            max_bytes,
            max_entries,
        });
        assert!(cache
            .prepare(space.clone(), PANEL.into(), "{}".into(), result(1, 1))
            .is_none());
        assert!(cache.get_by_id(&space, PANEL, 1).is_none());
    }
}

#[test]
fn abandoned_preflight_does_not_evict_or_install() {
    let space = space();
    let mut cache = DependentCache::new(DependentCacheLimits {
        max_bytes: 1024,
        max_entries: 1,
    });
    assert!(keep(&mut cache, &space, PANEL, "{}", result(1, 1)).is_empty());

    {
        let _prepared = cache
            .prepare(space.clone(), PANEL.into(), "[]".into(), result(2, 2))
            .unwrap();
    }
    assert!(cache.get(&space, PANEL, "{}", 1).is_some());
    assert!(cache.get_by_id(&space, PANEL, 2).is_none());
    assert_eq!(keep(&mut cache, &space, PANEL, "[]", result(2, 2)), [1]);
    assert!(cache.get(&space, PANEL, "[]", 2).is_some());
}

#[test]
fn purge_panel_returns_only_its_ids_and_reclaims_their_charge() {
    let space = space();
    let other = SpaceId("/test/another".into());
    let charge = 256 + space.0.len() + PANEL.len() + r#"{"n":1}"#.len() + "[]".len();
    let mut cache = DependentCache::new(DependentCacheLimits {
        max_bytes: 4 * charge,
        max_entries: 5,
    });
    for (space, panel, input, id) in [
        (&space, PANEL, r#"{"n":1}"#, 4),
        (&space, PANEL, r#"{"n":2}"#, 2),
        (&other, PANEL, r#"{"n":1}"#, 1),
        (&space, "nearby", r#"{"n":1}"#, 3),
    ] {
        assert!(keep(&mut cache, space, panel, input, result(id, id)).is_empty());
    }
    assert_eq!(cache.purge_panel(&space, PANEL), [2, 4]);
    assert!(cache.purge_panel(&space, PANEL).is_empty());
    for id in [5, 6] {
        assert!(keep(&mut cache, &space, PANEL, r#"{"n":1}"#, result(id, id)).is_empty());
    }
    assert!(cache.get_by_id(&other, PANEL, 1).is_some());
    assert!(cache.get_by_id(&space, "nearby", 3).is_some());
    assert!(cache.get_by_id(&space, PANEL, 2).is_none());
    assert!(cache.get_by_id(&space, PANEL, 4).is_none());
}

/// #524: a line's title is found by its place or its ref, and what the titles are charged is
/// known when they are made, so neither goes through a result's records again.
#[test]
fn a_results_titles_are_indexed_and_charged_once() {
    let digest = |n: u8| -> RefDigest { [n; 32] };
    let rows = [(1, "One"), (2, ""), (1, "One again"), (3, "Three"), (3, "")];
    let titles = RowTitles::new(rows.map(|(n, title)| (digest(n), title.to_owned())));
    assert_eq!(titles.at(0, &digest(1)), Some("One"));
    assert_eq!(titles.at(2, &digest(1)), Some("One again"));
    // A place that holds another ref, or no title, or nothing.
    assert_eq!(titles.at(0, &digest(3)), None);
    assert_eq!(titles.at(1, &digest(2)), None);
    assert_eq!(titles.at(5, &digest(1)), None);
    assert_eq!(titles.of(&digest(1)), Some("One again"));
    assert_eq!(titles.of(&digest(3)), Some("Three"));
    assert_eq!(titles.of(&digest(2)), None);
    let refs = (rows.len() + 2) * std::mem::size_of::<RefDigest>();
    let text: usize = rows.iter().map(|(_, title)| title.len()).sum();
    assert!(titles.bytes() >= refs + text, "{}", titles.bytes());
}

//! The list a worktree menu opens with: its order, what it remembers and where it is cut.

use combine_protocol::WorktreesResult;
use combined::core::WorktreeTimes;
use combined::model::{SpaceId, Worktree, Worktrees, WORKTREES_MAX};

/// How many spaces' times are remembered.
const SPACES_MAX: usize = 64;

fn space() -> SpaceId {
    SpaceId("/w".to_owned())
}

fn found(rows: &[(&str, u64)]) -> Worktrees {
    let rows = rows
        .iter()
        .enumerate()
        .map(|(at, (path, changed))| Worktree {
            path: (*path).to_owned(),
            branch: None,
            commit: None,
            changed_ms: Some(*changed),
            locked: false,
            own: at == 0,
        });
    Worktrees {
        worktrees: rows.collect(),
        left_out: 0,
    }
}

fn rows(result: WorktreesResult) -> (Vec<(String, u64)>, u64) {
    let WorktreesResult::List {
        worktrees,
        left_out,
    } = result
    else {
        panic!("a problem");
    };
    let rows = worktrees.into_iter();
    let rows = rows.map(|row| (row.path, row.changed_ms.unwrap()));
    (rows.collect(), left_out)
}

fn named(rows: &[(&str, u64)]) -> (Vec<(String, u64)>, u64) {
    let rows = rows.iter().map(|(path, at)| ((*path).to_owned(), *at));
    (rows.collect(), 0)
}

#[test]
fn a_time_a_look_found_orders_the_next_list() {
    let mut times = WorktreeTimes::default();
    let listed = found(&[("/w", 1), ("/a", 30), ("/b", 20), ("/c", 20)]);
    // Nothing is listed yet, so nothing is kept.
    times.found(&space(), "/b", Some(90));
    let first = times.list(&space(), listed.clone());
    assert_eq!(
        rows(first),
        named(&[("/w", 1), ("/a", 30), ("/b", 20), ("/c", 20)])
    );
    times.found(&space(), "/c", Some(50));
    times.found(&space(), "/a", Some(10));
    times.found(&space(), "/nowhere", Some(99));
    let next = times.list(&space(), listed);
    assert_eq!(
        rows(next),
        named(&[("/w", 1), ("/c", 50), ("/a", 30), ("/b", 20)])
    );
    // One that was away is known by what the list says again.
    times.list(&space(), found(&[("/w", 1)]));
    let back = times.list(&space(), found(&[("/w", 1), ("/c", 20)]));
    assert_eq!(rows(back), named(&[("/w", 1), ("/c", 20)]));
}

#[test]
fn a_list_is_cut_at_the_newest_by_rows_and_by_bytes() {
    let paths: Vec<_> = (0..WORKTREES_MAX + 10)
        .map(|n| format!("/{n:03}"))
        .collect();
    let many: Vec<_> = paths.iter().map(String::as_str).zip(1..).collect();
    let (kept, left_out) = rows(WorktreeTimes::default().list(&space(), found(&many)));
    assert_eq!((kept.len(), left_out), (WORKTREES_MAX, 10));
    assert_eq!(kept[0].0, "/000");
    assert_eq!(kept[1].0, "/209");

    // Bytes that JSON writes as six each.
    let mut wide = found(&many[..150]);
    for worktree in &mut wide.worktrees {
        worktree.branch = Some("\u{1}".repeat(2_000));
    }
    let result = WorktreeTimes::default().list(&space(), wide);
    let bytes = serde_json::to_vec(&result).unwrap().len();
    assert!(bytes < combine_protocol::MAX_FRAME_LEN as usize, "{bytes}");
    let (kept, left_out) = rows(result);
    assert_eq!(kept.len() as u64 + left_out, 150);
    assert!(kept.len() > 60, "{}", kept.len());
    assert_eq!(kept[1].0, "/149");
}

#[test]
fn times_are_kept_for_a_bounded_number_of_spaces() {
    let mut times = WorktreeTimes::default();
    let listed = || found(&[("/w", 1)]);
    let space = |n: usize| SpaceId(format!("/{n}"));
    times.list(&space(0), listed());
    times.found(&space(0), "/w", Some(9));
    for n in 1..SPACES_MAX {
        times.list(&space(n), listed());
    }
    assert_eq!(rows(times.list(&space(0), listed())), named(&[("/w", 9)]));
    // One more, and they start over.
    times.list(&space(SPACES_MAX), listed());
    assert_eq!(rows(times.list(&space(0), listed())), named(&[("/w", 1)]));
}

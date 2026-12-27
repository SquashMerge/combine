//! When a space's watch rests and when it comes back (`core::WatchPause`), with the time given.

use std::collections::BTreeSet;

use combined::core::{WatchChanges, WatchPause, WATCH_GRACE};
use combined::model::{Millis, SpaceId};

const GRACE: u64 = WATCH_GRACE.0;

/// The server's part: it stops watching what is paused, and watches what is resumed.
#[derive(Default)]
struct Rig {
    pause: WatchPause,
    watched: BTreeSet<SpaceId>,
    busy: bool,
}

fn space(name: &str) -> SpaceId {
    SpaceId(format!("/{name}"))
}

fn spaces(names: &[&str]) -> BTreeSet<SpaceId> {
    names.iter().map(|name| space(name)).collect()
}

fn changes(pause: &[&str], resume: &[&str]) -> WatchChanges {
    WatchChanges {
        pause: pause.iter().map(|name| space(name)).collect(),
        resume: resume.iter().map(|name| space(name)).collect(),
    }
}

impl Rig {
    fn watching(names: &[&str]) -> Rig {
        Rig {
            watched: spaces(names),
            ..Rig::default()
        }
    }

    fn at(&mut self, now: u64, used: &[&str]) -> WatchChanges {
        let busy = self.busy;
        let changes = self
            .pause
            .update(&self.watched, &spaces(used), |_| !busy, Millis(now));
        for paused in &changes.pause {
            self.watched.remove(paused);
        }
        self.watched.extend(changes.resume.iter().cloned());
        changes
    }
}

#[test]
fn the_grace_is_ten_minutes() {
    assert_eq!(WATCH_GRACE, Millis(600_000));
}

#[test]
fn a_use_inside_the_grace_changes_nothing() {
    let mut rig = Rig::watching(&["a"]);
    assert_eq!(rig.at(5, &["a"]), changes(&[], &[]));
    assert_eq!(rig.at(10, &[]), changes(&[], &[]));
    assert_eq!(rig.at(10 + GRACE - 1, &[]), changes(&[], &[]));
    assert_eq!(rig.at(10 + GRACE, &["a"]), changes(&[], &[]));
}

#[test]
fn each_use_restarts_the_grace() {
    let mut rig = Rig::watching(&["a"]);
    let mut now = 0;
    for _ in 0..8 {
        assert_eq!(rig.at(now, &[]), changes(&[], &[]));
        now += GRACE - 1;
        assert_eq!(rig.at(now, &[]), changes(&[], &[]));
        assert_eq!(rig.at(now, &["a"]), changes(&[], &[]));
        now += 1;
    }
}

#[test]
fn an_unused_space_is_paused_once() {
    let mut rig = Rig::watching(&["a", "b"]);
    assert_eq!(rig.at(0, &["b"]), changes(&[], &[]));
    assert_eq!(rig.at(GRACE, &["b"]), changes(&["a"], &[]));
    assert_eq!(rig.at(GRACE, &["b"]), changes(&[], &[]));
    assert_eq!(rig.at(5 * GRACE, &["b"]), changes(&[], &[]));
}

#[test]
fn a_use_resumes_at_once() {
    let mut rig = Rig::watching(&["a"]);
    rig.at(0, &[]);
    assert_eq!(rig.at(GRACE, &[]), changes(&["a"], &[]));
    assert_eq!(rig.at(GRACE, &["a"]), changes(&[], &["a"]));
    assert_eq!(rig.at(GRACE, &["a"]), changes(&[], &[]));
    // It gets the whole grace again.
    assert_eq!(rig.at(GRACE + 1, &[]), changes(&[], &[]));
    assert_eq!(rig.at(2 * GRACE, &[]), changes(&[], &[]));
    assert_eq!(rig.at(2 * GRACE + 1, &[]), changes(&["a"], &[]));
}

#[test]
fn every_space_pauses_and_resumes_once() {
    let mut rig = Rig::watching(&["a", "b", "c"]);
    rig.at(0, &[]);
    assert_eq!(rig.at(GRACE, &[]), changes(&["a", "b", "c"], &[]));
    assert_eq!(rig.at(GRACE, &[]), changes(&[], &[]));
    let all = ["a", "b", "c"];
    assert_eq!(rig.at(2 * GRACE, &all), changes(&[], &all));
    assert_eq!(rig.at(2 * GRACE, &all), changes(&[], &[]));
}

/// A use of a space that was never watched is no resume: its first watch isn't ours to ask for.
#[test]
fn a_space_that_was_never_watched_is_left_alone() {
    let mut rig = Rig::watching(&[]);
    assert_eq!(rig.at(0, &["a"]), changes(&[], &[]));
    assert_eq!(rig.at(3 * GRACE, &[]), changes(&[], &[]));
}

/// While its watch is being set up a space can't be paused, but its time goes on.
#[test]
fn a_space_that_is_not_ready_is_paused_once_it_is() {
    let mut rig = Rig::watching(&["a"]);
    rig.at(0, &[]);
    rig.busy = true;
    assert_eq!(rig.at(GRACE, &[]), changes(&[], &[]));
    rig.busy = false;
    assert_eq!(rig.at(GRACE + 1, &[]), changes(&["a"], &[]));
}

/// A closed space is paused as soon as nothing uses its folder, and only then.
#[test]
fn a_closed_space_has_no_grace() {
    let mut rig = Rig::watching(&["a", "b"]);
    rig.pause.closed(space("a"), Millis(0));
    // Its terminals are still listed, or another space has the same folder.
    assert_eq!(rig.at(0, &["a", "b"]), changes(&[], &[]));
    assert_eq!(rig.at(50, &[]), changes(&["a"], &[]));
    // The close counted once: opened again, it gets the grace.
    assert_eq!(rig.at(60, &["a"]), changes(&[], &["a"]));
    assert_eq!(rig.at(70, &[]), changes(&[], &[]));
}

/// A folder still used long after a space of it was closed gets the grace again.
#[test]
fn a_close_is_forgotten_after_the_grace() {
    let mut rig = Rig::watching(&["a"]);
    rig.pause.closed(space("a"), Millis(0));
    assert_eq!(rig.at(GRACE, &["a"]), changes(&[], &[]));
    assert_eq!(rig.at(GRACE + 1, &[]), changes(&[], &[]));
    assert_eq!(rig.at(2 * GRACE + 1, &[]), changes(&["a"], &[]));
}

/// A paused space some call watched without using it is paused again after the grace.
#[test]
fn a_space_watched_without_a_use_is_paused_again() {
    let mut rig = Rig::watching(&["a"]);
    rig.at(0, &[]);
    assert_eq!(rig.at(GRACE, &[]), changes(&["a"], &[]));
    rig.watched.insert(space("a"));
    assert_eq!(rig.at(GRACE + 1, &[]), changes(&[], &[]));
    assert_eq!(rig.at(2 * GRACE + 1, &[]), changes(&["a"], &[]));
}

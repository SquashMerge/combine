#![cfg(feature = "test-support")]
//! `FsSettingsWatch` on a real settings.json.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::adapters::fs::settings::FsSettingsWatch;
use combined::model::SettingsErrorKind;
use combined::ports::{SettingsSnapshot, SettingsState, SettingsWatch};
use combined::testing::{wait_until, ShortTempDir};

/// How long a test waits for the watch to read a change; it only matters when one is missing.
const BOUND: Duration = Duration::from_secs(10);

const ONE: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"}]}"#;
const TWO: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"},{"label":"two","program":"/bin/ls"}]}"#;
/// Not valid settings, and carrying text that must never be logged.
const SECRET: &str =
    r#"{"version":1,"cli":[{"label":"SECRET-155","program":"/bin/date","bogus":1}]}"#;

type Lines = Arc<Mutex<Vec<String>>>;

struct Rig {
    _scratch: ShortTempDir,
    path: PathBuf,
    lines: Lines,
}

impl Rig {
    fn new() -> Rig {
        let scratch = ShortTempDir::new();
        let path = scratch.path().join("settings.json");
        Rig {
            _scratch: scratch,
            path,
            lines: Lines::default(),
        }
    }

    fn log(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        let lines = Arc::clone(&self.lines);
        Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_string()))
    }

    fn unwatched(&self) -> FsSettingsWatch {
        FsSettingsWatch::unwatched(self.path.clone(), self.log())
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

fn labels(snapshot: &SettingsSnapshot) -> Vec<String> {
    snapshot
        .settings
        .entries()
        .iter()
        .map(|entry| entry.label.clone())
        .collect()
}

fn invalid_kind(snapshot: &SettingsSnapshot) -> SettingsErrorKind {
    match &snapshot.state {
        SettingsState::Invalid(error) => error.kind,
        other => panic!("expected invalid, got {other:?}"),
    }
}

#[test]
fn a_missing_file_is_an_empty_allowlist() {
    let rig = Rig::new();
    let snapshot = rig.unwatched().current();
    assert_eq!(snapshot, SettingsSnapshot::missing());
    assert!(rig.lines().is_empty());
}

#[test]
fn a_valid_file_loads() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Loaded);
    assert_eq!(labels(&snapshot), ["one"]);
    assert!(snapshot.generation > 0);
    let lines = rig.lines();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains(rig.path.to_str().unwrap()));
    assert!(lines[0].contains("1 CLI sources, 0 approved"));
}

#[test]
fn an_invalid_file_at_start_gives_an_empty_allowlist_and_its_error() {
    let rig = Rig::new();
    fs::write(&rig.path, "{").unwrap();
    let snapshot = rig.unwatched().current();
    assert!(labels(&snapshot).is_empty());
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Json);
    assert_eq!(rig.lines().len(), 1);
}

#[test]
fn an_invalid_change_keeps_the_last_good_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let good = watch.current();
    fs::write(&rig.path, SECRET).unwrap();
    watch.reread();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(snapshot.generation, good.generation);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Schema);
    let lines = rig.lines();
    assert_eq!(lines.len(), 2, "one line per distinct content: {lines:?}");
    assert!(lines[1].contains(rig.path.to_str().unwrap()));
    assert!(lines[1].contains("schema"));
    assert!(lines.iter().all(|line| !line.contains("SECRET-155")));
    fs::write(&rig.path, TWO).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Loaded);
    assert_eq!(labels(&snapshot), ["one", "two"]);
}

#[test]
fn a_removed_file_empties_the_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let loaded = watch.current();
    fs::remove_file(&rig.path).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Missing);
    assert!(labels(&snapshot).is_empty());
    assert!(snapshot.generation > loaded.generation);
    assert!(rig.lines().last().unwrap().contains("is gone"));
}

#[test]
fn an_unreadable_file_keeps_the_last_good_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    fs::remove_file(&rig.path).unwrap();
    fs::create_dir(&rig.path).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Unreadable);
    assert!(rig.lines().last().unwrap().contains("InvalidInput"));
}

#[test]
fn a_file_over_1_mib_that_is_not_utf8_is_too_large() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let mut bytes = " ".repeat(1_048_576).into_bytes();
    bytes.extend_from_slice("é".as_bytes());
    fs::write(&rig.path, bytes).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::TooLarge);
}

#[test]
fn a_file_over_1_mib_is_too_large() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    fs::write(&rig.path, " ".repeat(1_048_577)).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::TooLarge);
}

#[test]
fn a_rename_over_the_file_is_read_by_the_watch() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_with_log(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one"]);
    let next = rig.path.with_file_name("settings.json.next");
    fs::write(&next, TWO).unwrap();
    fs::rename(&next, &rig.path).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()).len() == 2),
        "the watch read the new file"
    );
}

// #320: under heavy file activity elsewhere on the host, `fseventsd` delivers the watch's events
// minutes late, so a revoke written by `combine approvals` went unseen until the 30 s re-read.
// The watch here never reports anything; only the identity check can see the edits in time.

#[test]
fn a_rename_over_the_file_the_watch_never_reports_is_read_well_before_the_30_s_reread() {
    let rig = Rig::new();
    fs::write(&rig.path, TWO).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one", "two"]);
    let next = rig.path.with_file_name(".settings.json.next");
    fs::write(&next, ONE).unwrap();
    fs::rename(&next, &rig.path).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()) == ["one"]),
        "the rename over the file was never read"
    );
}

#[test]
fn an_edit_in_place_of_the_same_size_the_watch_never_reports_is_read() {
    const OTHER: &str = r#"{"version":1,"cli":[{"label":"two","program":"/bin/date"}]}"#;
    assert_eq!(OTHER.len(), ONE.len());
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one"]);
    fs::write(&rig.path, OTHER).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()) == ["two"]),
        "the edit in place was never read"
    );
}

#[test]
fn a_removal_the_watch_never_reports_empties_the_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(watch.current().state, SettingsState::Loaded);
    fs::remove_file(&rig.path).unwrap();
    assert!(
        wait_until(BOUND, || watch.current().state == SettingsState::Missing),
        "the removal was never read"
    );
}

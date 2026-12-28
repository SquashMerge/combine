#![cfg(feature = "test-support")]
//! The Tracker's file in the daemon's data directory.

mod common;
mod daemon_support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combined::adapters::fs::data_dir::DataDir;
use combined::adapters::fs::tracker_store::FsTrackerStore;
use combined::core::encode_items;
use combined::model::{ItemStatus, SpaceId, TrackerItem};
use combined::ports::TrackerStore;
use daemon_support::ShortTempDir;

fn item(id: u64) -> TrackerItem {
    TrackerItem {
        id,
        space: SpaceId("/p".to_owned()),
        title: "A private title".to_owned(),
        status: ItemStatus::Todo,
        detail: None,
        links: Vec::new(),
        key: None,
        owner: None,
        written_ms: 1,
        checked_ms: 1,
        status_ms: 1,
        wait: None,
        postponed_until_ms: None,
        done: None,
    }
}

/// A store whose log lines can be read, and waited for.
fn store(path: &Path) -> (FsTrackerStore, mpsc::Receiver<String>) {
    let (lines, log) = mpsc::channel();
    let lines = Mutex::new(lines);
    let say = move |line: &str| {
        let _ = lines.lock().unwrap().send(line.to_owned());
    };
    let store = FsTrackerStore::with_log(path.to_path_buf(), Arc::new(say));
    (store, log)
}

fn wait_written(path: &Path, wanted: &[u8]) {
    let until = Instant::now() + Duration::from_secs(30);
    while fs::read(path).ok().as_deref() != Some(wanted) {
        assert!(Instant::now() < until, "the newest state isn't written");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn load(path: &Path) -> (Vec<TrackerItem>, Vec<String>) {
    let (store, log) = store(path);
    let items = store.load();
    drop(store);
    (items, log.iter().collect())
}

fn data_dir(scratch: &ShortTempDir) -> (DataDir, PathBuf) {
    let data = DataDir::open(&scratch.path().join("data")).unwrap();
    let path = data.tracker_json();
    (data, path)
}

#[test]
fn a_bad_file_doesnt_stop_the_daemon() {
    let scratch = ShortTempDir::new();
    let (data, path) = data_dir(&scratch);
    let aside = data.path().join("tracker.unreadable.json");
    assert_eq!(load(&path), (Vec::new(), Vec::new()));

    let good = encode_items(&[item(1)]);
    fs::write(&path, &good).unwrap();
    assert_eq!(load(&path), (vec![item(1)], Vec::new()));

    let newer = String::from_utf8(good.clone())
        .unwrap()
        .replace("\"version\":1", "\"version\":2");
    let too_large = [good.as_slice(), &[b' '; 2 << 20]].concat();
    for bad in [
        b"{\"A private title".to_vec(),
        newer.into_bytes(),
        too_large,
    ] {
        fs::write(&path, &bad).unwrap();
        let (items, log) = load(&path);
        assert_eq!((items.len(), log.len()), (0, 1), "{log:?}");
        assert!(!log[0].contains("private"), "{log:?}");
        assert!(!path.exists());
        assert_eq!(fs::read(&aside).unwrap(), bad);
    }

    // Neither read nor written through, and left as it is.
    let target = scratch.path().join("target.json");
    fs::write(&target, &good).unwrap();
    symlink(&target, &path).unwrap();
    let (store, log) = store(&path);
    assert_eq!(store.load(), Vec::new());
    store.put(&[item(2)]);
    drop(store);
    assert_eq!(log.iter().count(), 2);
    assert_eq!(fs::read(&target).unwrap(), good);
    assert!(fs::symlink_metadata(&path).unwrap().is_symlink());
}

#[test]
fn a_time_no_date_holds_is_dropped_and_the_item_kept() {
    let scratch = ShortTempDir::new();
    let (_data, path) = data_dir(&scratch);
    let postponed = |until_ms| TrackerItem {
        postponed_until_ms: Some(until_ms),
        ..item(1)
    };
    fs::write(&path, encode_items(&[postponed(8_640_000_000_000_001)])).unwrap();
    assert_eq!(load(&path), (vec![item(1)], Vec::new()));
    fs::write(&path, encode_items(&[postponed(8_640_000_000_000_000)])).unwrap();
    assert_eq!(load(&path).0, [postponed(8_640_000_000_000_000)]);
}

#[test]
fn saving_goes_on_once_a_symlink_is_gone() {
    let scratch = ShortTempDir::new();
    let (_data, path) = data_dir(&scratch);
    let target = scratch.path().join("target.json");
    fs::write(&target, b"kept").unwrap();
    symlink(&target, &path).unwrap();
    let (store, log) = store(&path);
    store.load();
    store.put(&[item(1)]);
    for _ in 0..2 {
        log.recv_timeout(Duration::from_secs(30)).unwrap();
    }
    fs::remove_file(&path).unwrap();
    wait_written(&path, &encode_items(&[item(1)]));
    assert_eq!(fs::read(&target).unwrap(), b"kept");
}

/// A broken file that can't be moved aside isn't written over.
#[test]
fn a_bad_file_that_cant_be_moved_is_kept() {
    let scratch = ShortTempDir::new();
    let (data, path) = data_dir(&scratch);
    let aside = data.path().join("tracker.unreadable.json");
    fs::create_dir(&aside).unwrap();
    fs::write(&path, b"broken").unwrap();
    let (store, log) = store(&path);
    assert_eq!(store.load(), []);
    store.put(&[item(1)]);
    let said = |part: &str| {
        let line = log.recv_timeout(Duration::from_secs(30)).unwrap();
        assert!(line.contains(part), "{line}");
    };
    said("isn't saved until");
    said("cannot save the tracker");
    assert_eq!(fs::read(&path).unwrap(), b"broken");
    fs::remove_dir(&aside).unwrap();
    wait_written(&path, &encode_items(&[item(1)]));
    assert_eq!(fs::read(&aside).unwrap(), b"broken");
}

#[test]
fn a_failed_write_is_tried_again() {
    let scratch = ShortTempDir::new();
    let (data, path) = data_dir(&scratch);
    let writable =
        |mode| fs::set_permissions(data.path(), fs::Permissions::from_mode(mode)).unwrap();
    let (store, log) = store(&path);
    writable(0o500);
    store.put(&[item(1)]);
    let line = log.recv_timeout(Duration::from_secs(30)).unwrap();
    assert!(line.starts_with("cannot save the tracker"), "{line}");
    // Fails too, without a second line.
    store.put(&[item(2)]);
    std::thread::sleep(Duration::from_millis(50));
    assert!(!path.exists());
    writable(0o700);
    let newest = encode_items(&[item(2)]);
    wait_written(&path, &newest);
    drop(store);
    assert_eq!(log.iter().count(), 0);
    assert_eq!(load(&path).0, [item(2)]);
}

#[test]
fn the_last_state_is_written() {
    let scratch = ShortTempDir::new();
    let (data, path) = data_dir(&scratch);
    let (first, _log) = store(&path);
    for id in 1..=200 {
        first.put(&[item(id)]);
    }
    first.put(&[item(300), item(301)]);
    drop(first);
    assert_eq!(load(&path).0, [item(300), item(301)]);
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );

    // One that still fails gets a last try as the store goes.
    let writable =
        |mode| fs::set_permissions(data.path(), fs::Permissions::from_mode(mode)).unwrap();
    let (second, log) = store(&path);
    writable(0o500);
    second.put(&[]);
    log.recv_timeout(Duration::from_secs(30)).unwrap();
    writable(0o700);
    drop(second);
    assert_eq!(load(&path).0, []);
}

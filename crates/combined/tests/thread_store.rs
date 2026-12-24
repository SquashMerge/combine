#![cfg(feature = "test-support")]
//! The thread files in the daemon's data directory.

mod common;
mod daemon_support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};

use combined::adapters::fs::thread_store::FsThreadStore;
use combined::core::{add_request, encode_thread, sha256_hex};
use combined::model::{SpaceId, Thread};
use combined::ports::ThreadStore;
use daemon_support::ShortTempDir;

fn thread(panel: &str) -> Thread {
    let mut thread = Thread::new(SpaceId("/p".to_owned()), panel.to_owned());
    add_request(&mut thread, 1, "why?", None, 10).unwrap();
    thread
}

fn file(root: &Path, thread: &Thread) -> PathBuf {
    root.join(thread.space.sha256_hex())
        .join(format!("{}.json", sha256_hex(&thread.panel)))
}

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o777
}

#[test]
fn an_unusable_file_is_skipped() {
    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    let good = thread("good");
    let long = thread(&"p".repeat(255));
    let store = FsThreadStore::new(root.clone());
    store.put(&good);
    store.put(&long);
    drop(store);

    let bad = thread("bad");
    fs::write(file(&root, &bad), b"{").unwrap();
    let newer = thread("newer");
    let text = String::from_utf8(encode_thread(&newer)).unwrap();
    fs::write(
        file(&root, &newer),
        text.replace("\"version\":1", "\"version\":2"),
    )
    .unwrap();
    let linked = thread("linked");
    let target = scratch.path().join("target.json");
    fs::write(&target, encode_thread(&linked)).unwrap();
    symlink(&target, file(&root, &linked)).unwrap();
    fs::write(file(&root, &thread("misnamed")), encode_thread(&good)).unwrap();
    let elsewhere = scratch.path().join("elsewhere");
    let mut other = thread("other");
    other.space = SpaceId("/q".to_owned());
    fs::create_dir(&elsewhere).unwrap();
    fs::write(
        elsewhere.join(format!("{}.json", sha256_hex("other"))),
        encode_thread(&other),
    )
    .unwrap();
    symlink(&elsewhere, root.join(other.space.sha256_hex())).unwrap();

    let loaded = FsThreadStore::new(root.clone()).load();
    let mut expected = vec![good, long];
    expected.sort_by(|a, b| a.panel.cmp(&b.panel));
    assert_eq!(loaded, expected);
    assert_eq!(fs::read(file(&root, &bad)).unwrap(), b"{");

    let outside = elsewhere.join(format!("{}.json", sha256_hex("other")));
    let before = fs::read(&outside).unwrap();
    let mut changed = other.clone();
    changed.requests[0].updated_ms = 99;
    let store = FsThreadStore::new(root.clone());
    store.put(&changed);
    store.remove(&other.space, "other");
    store.put(&bad);
    drop(store);
    assert_eq!(fs::read(&outside).unwrap(), before);
    assert_eq!(FsThreadStore::new(root).load().len(), 3);
}

#[test]
fn jobs_run_in_order_and_drain() {
    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    let removed = thread("removed");
    let mut kept = thread("kept");
    let store = FsThreadStore::new(root.clone());
    for round in 0..50 {
        kept.requests[0].updated_ms = round;
        store.put(&removed);
        store.put(&kept);
        store.remove(&removed.space, &removed.panel);
    }
    drop(store);

    assert!(!file(&root, &removed).exists());
    assert_eq!(FsThreadStore::new(root.clone()).load(), vec![kept.clone()]);
    assert_eq!(mode(&root), 0o700);
    assert_eq!(mode(&root.join(kept.space.sha256_hex())), 0o700);
    assert_eq!(mode(&file(&root, &kept)), 0o600);

    let store = FsThreadStore::new(root.clone());
    store.remove(&kept.space, &kept.panel);
    store.remove(&kept.space, &kept.panel);
    drop(store);
    assert!(!root.join(kept.space.sha256_hex()).exists());
}

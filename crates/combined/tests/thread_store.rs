#![cfg(feature = "test-support")]
//! The thread files in the daemon's data directory.

mod common;
mod daemon_support;

use std::fs;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use combined::adapters::fs::thread_store::FsThreadStore;
use combined::core::{add_draft, add_request, decode_thread, encode_thread, sha256_hex};
use combined::model::{
    AboutThread, Anchor, DiffAnchor, DiffSide, ItemText, NoteBlock, Only, PartAnchor, PartKind,
    PassageAnchor, QuotedLine, Said, SpaceId, Subject, TextPart, Thread,
};
use combined::ports::ThreadStore;
use daemon_support::ShortTempDir;

fn thread(panel: &str) -> Thread {
    let mut thread = Thread::new(SpaceId("/p".to_owned()), panel.to_owned());
    add_request(&mut thread, 1, "why?", None, None, 10).unwrap();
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

#[tokio::test]
async fn a_failed_write_is_tried_again_until_it_lands() {
    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    let mut kept = thread("kept");
    let store = FsThreadStore::new(root.clone());
    store.put(&kept);
    assert!(store.stored(&kept.space, "kept").await);
    let folder = root.join(kept.space.sha256_hex());
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();

    kept.requests[0].updated_ms = 2;
    store.put(&kept);
    kept.requests[0].updated_ms = 3;
    store.put(&kept);
    assert!(!store.stored(&kept.space, "kept").await);
    assert_eq!(
        FsThreadStore::new(root.clone()).load()[0].requests[0].updated_ms,
        10
    );
    let recovered = store.recovered(&kept.space, "kept");
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    let recovered = tokio::time::timeout(Duration::from_secs(30), recovered).await;
    assert!(recovered.unwrap());
    assert!(store.stored(&kept.space, "kept").await);
    assert_eq!(FsThreadStore::new(root.clone()).load(), vec![kept.clone()]);

    // What still fails when the store is dropped gets one more try.
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    kept.requests[0].updated_ms = 4;
    store.put(&kept);
    assert!(!store.stored(&kept.space, "kept").await);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    drop(store);
    assert_eq!(FsThreadStore::new(root).load(), vec![kept]);
}

/// A later write that lands drops the one that failed, which would otherwise come back with
/// the next retry.
#[tokio::test]
async fn a_later_write_replaces_a_failed_one() {
    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    let mut kept = thread("kept");
    let folder = root.join(kept.space.sha256_hex());
    let writable = |mode| fs::set_permissions(&folder, fs::Permissions::from_mode(mode)).unwrap();
    let past_a_retry = || tokio::time::sleep(Duration::from_millis(1_500));
    let store = FsThreadStore::new(root.clone());
    store.put(&kept);
    assert!(store.stored(&kept.space, "kept").await);

    writable(0o500);
    kept.requests[0].updated_ms = 2;
    store.put(&kept);
    assert!(!store.stored(&kept.space, "kept").await);
    writable(0o700);
    kept.requests[0].updated_ms = 3;
    store.put(&kept);
    past_a_retry().await;
    assert_eq!(FsThreadStore::new(root.clone()).load(), vec![kept.clone()]);

    writable(0o500);
    store.put(&kept);
    assert!(!store.stored(&kept.space, "kept").await);
    writable(0o700);
    store.remove(&kept.space, "kept");
    past_a_retry().await;
    assert!(!file(&root, &kept).exists());
}

#[test]
fn a_thread_file_keeps_drafts_and_anchors() {
    let old = thread("old");
    let bytes = encode_thread(&old);
    let text = String::from_utf8(bytes).unwrap();
    assert!(!text.contains("drafts") && !text.contains("anchor"));

    let on_lines = DiffAnchor {
        path: "src/retry.ts".to_owned(),
        side: DiffSide::Old,
        section: 2,
        start: 9,
        end: 11,
        blob: Some("1a2b3c4".to_owned()),
        lines: vec![QuotedLine {
            text: "private words".to_owned(),
            changed: true,
            cut: true,
        }],
        subject: Some(Subject {
            id: "0123456789abcdef".to_owned(),
            label: "acme/widgets#12".to_owned(),
            worktree: None,
        }),
        lost: false,
        about: None,
    };
    let anchor = Anchor::Diff(on_lines.clone());
    let handed_over = Anchor::Diff(DiffAnchor {
        about: Some(AboutThread {
            url: Some("https://git.example/r1".to_owned()),
            said: vec![Said {
                author: "ann".to_owned(),
                text: "private\r\nreview \u{202e}".to_owned(),
                cut: true,
            }],
            left: 3,
        }),
        ..on_lines
    });
    let mut commented = thread("commented");
    add_draft(&mut commented, 2, "a draft", anchor.clone(), None, 20).unwrap();
    commented.requests[0].anchor = Some(anchor);
    // A comment that is about no review thread is stored as it was before there were any.
    let text = String::from_utf8(encode_thread(&commented)).unwrap();
    assert!(!text.contains("about"), "{text}");
    assert_eq!(decode_thread(text.as_bytes()).unwrap(), commented);
    add_draft(&mut commented, 3, "Address this.", handed_over, None, 30).unwrap();

    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    let store = FsThreadStore::new(root.clone());
    store.put(&commented);
    store.put(&old);
    drop(store);
    assert_eq!(FsThreadStore::new(root).load(), [commented.clone(), old]);

    let unknown = String::from_utf8(encode_thread(&commented))
        .unwrap()
        .replace("\"type\":\"diff\"", "\"type\":\"figure\"");
    let why = decode_thread(unknown.as_bytes()).unwrap_err();
    assert!(why.starts_with("it doesn't parse (line "), "{why}");
    assert!(!why.contains("figure") && !why.contains("private"), "{why}");
}

#[test]
fn a_thread_file_keeps_passages_and_parts() {
    let mut commented = thread("plan");
    let before = encode_thread(&commented);
    for (id, file) in [(2, Some("docs/plan.md".to_owned())), (3, None)] {
        let passage = Anchor::Passage(PassageAnchor {
            file,
            start: 41,
            end: 43,
            text: "We wait\ntwice as long. \u{202e}".to_owned(),
            cut: true,
            before: "again. ".to_owned(),
            after: String::new(),
            only: Only {
                text: false,
                before: true,
                after: false,
                both: true,
                gap: false,
            },
            lost: false,
            whole: id == 2,
            of: None,
        });
        add_draft(&mut commented, id, "why?", passage.clone(), None, id).unwrap();
        let Anchor::Passage(passage) = passage else {
            unreachable!()
        };
        let of = ItemText {
            subject: Subject {
                id: "0123456789abcdef".to_owned(),
                label: "acme/widgets#12".to_owned(),
                worktree: None,
            },
            part: TextPart::Review,
            id: Some("https://example.com/1".to_owned()),
            author: Some("ann".to_owned()),
            url: None,
        };
        let of_text = Anchor::Passage(PassageAnchor {
            file: None,
            of: Some(of),
            ..passage
        });
        add_draft(&mut commented, id + 10, "why?", of_text, None, id).unwrap();
    }
    let part = Anchor::Part(PartAnchor {
        kind: PartKind::Group,
        id: "B".to_owned(),
        text: "Retry?".to_owned(),
        cut: false,
        lost: true,
        note: Some(NoteBlock {
            file: None,
            start: 1,
            end: 2,
            hash: "0123456789abcdef".to_owned(),
            before: String::new(),
            after: String::new(),
            once: true,
            between: true,
            alone: false,
            relabelled: false,
        }),
    });
    commented.requests[0].anchor = Some(part);

    let scratch = ShortTempDir::new();
    let root = scratch.path().join("threads");
    // A file of before there were any loads as it was.
    let old = file(&root, &thread("old"));
    fs::create_dir_all(old.parent().unwrap()).unwrap();
    let bytes = String::from_utf8(before).unwrap().replace("plan", "old");
    fs::write(&old, bytes).unwrap();
    let store = FsThreadStore::new(root.clone());
    store.put(&commented);
    drop(store);
    let loaded = FsThreadStore::new(root).load();
    assert_eq!(loaded.len(), 2);
    assert!(loaded.contains(&commented) && loaded.contains(&thread("old")));
}

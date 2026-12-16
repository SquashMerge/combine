#![cfg(feature = "test-support")]
//! `FsFileStore`'s revisions lock is never held across file I/O: a read held in the middle of
//! its work doesn't hold any other call.

mod daemon_support;

use std::fs;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::thread;

use combined::adapters::fs::file_store::FsFileStore;
use combined::model::SpaceId;
use combined::ports::{FileStore, StoreRevision};
use combined::testing::ANSWER_WAIT;
use daemon_support::ShortTempDir;
use futures::executor::block_on;

#[test]
fn a_held_read_holds_no_other_call() {
    let scratch = ShortTempDir::new();
    let folder = scratch.path().join("project");
    fs::create_dir_all(folder.join(".workspace")).unwrap();
    fs::write(folder.join(".workspace/layout.json"), b"{}").unwrap();
    let space = SpaceId(folder.to_str().unwrap().to_string());

    let store = Arc::new(FsFileStore::new());
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Mutex::new(release_rx);
    let entered_tx = Mutex::new(entered_tx);
    store.on_read(move |_, path| {
        if path == "layout.json" {
            let _ = entered_tx.lock().unwrap().send(());
            // A dropped sender ends the wait, so a failed assertion can't leave A held.
            let _ = release_rx.lock().unwrap().recv();
        }
    });

    let (a_done_tx, a_done_rx) = mpsc::channel();
    let a = {
        let store = Arc::clone(&store);
        let space = space.clone();
        thread::spawn(move || {
            let read = block_on(store.read(&space, "layout.json", 1 << 20));
            a_done_tx.send(()).unwrap();
            read
        })
    };
    entered_rx
        .recv_timeout(ANSWER_WAIT)
        .expect("the read is held");

    let (b_done_tx, b_done_rx) = mpsc::channel();
    let b = {
        let store = Arc::clone(&store);
        let space = space.clone();
        thread::spawn(move || {
            block_on(async {
                store.read(&space, "notes.json", 1 << 20).await.unwrap();
                b_done_tx.send("read").unwrap();
                store
                    .write(&space, "notes.json", b"[]".to_vec())
                    .await
                    .unwrap();
                b_done_tx.send("write").unwrap();
                store
                    .write_project(&space, "panels/p/panel.json", b"{}".to_vec())
                    .await
                    .unwrap();
                b_done_tx.send("write_project").unwrap();
                store.revision(&space).await.unwrap();
                b_done_tx.send("revision").unwrap();
            });
        })
    };
    for call in ["read", "write", "write_project", "revision"] {
        assert_eq!(
            b_done_rx.recv_timeout(ANSWER_WAIT),
            Ok(call),
            "{call} finishes while another read is held"
        );
    }
    assert!(a_done_rx.try_recv().is_err(), "the held read is still held");
    b.join().unwrap();

    drop(release_tx);
    a_done_rx
        .recv_timeout(ANSWER_WAIT)
        .expect("the read is released");
    let file = a.join().unwrap().unwrap().expect("layout.json exists");
    assert_eq!(file.revision, StoreRevision(0));
    assert_eq!(block_on(store.revision(&space)), Ok(StoreRevision(2)));
}

//! `host_files`' reads: bounded, regular files only, and never waiting on a FIFO. (They make
//! FIFOs with `mkfifo`, which the shim's own source may not name, so they live here.)

use std::io;
use std::path::Path;
use std::process::Command;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use combine_cli::host_files::{open_for_read, read_bytes};
use combined::testing::ShortTempDir;

fn mkfifo(path: &Path) {
    let made = Command::new("mkfifo").arg(path).status().unwrap();
    assert!(made.success());
}

/// Runs `read` on another thread, and gives up after 5 s: a read that waits on a FIFO with no
/// writer never returns.
fn within_5s<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(read());
    });
    rx.recv_timeout(Duration::from_secs(5)).ok()
}

#[test]
fn a_fifo_is_refused_without_blocking() {
    let dir = ShortTempDir::new();
    let fifo = dir.path().join("trust.json");
    mkfifo(&fifo);
    let answer = within_5s(move || read_bytes(&fifo, 16).map_err(|e| e.kind()));
    assert_eq!(
        answer,
        Some(Err(io::ErrorKind::InvalidInput)),
        "a FIFO with no writer blocked the read"
    );
}

#[test]
fn a_read_stops_one_byte_past_the_cap() {
    let dir = ShortTempDir::new();
    let path = dir.path().join("trust.json");
    std::fs::write(&path, vec![b'x'; 100]).unwrap();
    assert_eq!(read_bytes(&path, 10).unwrap().map(|b| b.len()), Some(11));
    assert_eq!(read_bytes(&path, 100).unwrap().map(|b| b.len()), Some(100));
    assert_eq!(read_bytes(&dir.path().join("none"), 10).unwrap(), None);
}

#[test]
fn opening_a_fifo_does_not_block_and_a_symlink_is_not_followed() {
    let dir = ShortTempDir::new();
    let fifo = dir.path().join("l.js");
    mkfifo(&fifo);
    let opened = within_5s(move || open_for_read(&fifo, false).map(|file| file.metadata()));
    let meta = opened
        .expect("opening a FIFO with no writer blocked")
        .unwrap()
        .unwrap();
    assert!(!meta.is_file(), "the caller's type check sees the FIFO");

    let real = dir.path().join("real.js");
    std::fs::write(&real, "x").unwrap();
    let link = dir.path().join("link.js");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let error = open_for_read(&link, false).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ELOOP));
    assert!(
        open_for_read(&link, true).is_ok(),
        "follow opens the target"
    );
}

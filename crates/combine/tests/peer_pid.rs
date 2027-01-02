#![cfg(target_os = "macos")]
//! `src/peer_pid.rs`, with a socket between two processes, and with processes of its own.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};

#[path = "../src/peer_pid.rs"]
mod peer_pid;

use peer_pid::{parent_and_args, peer_pid, program_of};

const SOCKET: &str = "COMBINE_TEST_PEER_SOCKET";

/// The other process of the test below. Alone it does nothing.
#[test]
fn answers_as_the_peer() {
    let Some(path) = std::env::var_os(SOCKET) else {
        return;
    };
    let listener = UnixListener::bind(path).unwrap();
    let mut stream = listener.accept().unwrap().0;
    stream.write_all(b"x").unwrap();
    let _ = stream.read(&mut [0]);
}

#[test]
fn the_peer_is_the_process_that_listens() {
    let dir = combined::testing::ShortTempDir::new();
    let path = dir.path().join("s");
    let mut child = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "answers_as_the_peer", "--nocapture"])
        .env(SOCKET, &path)
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    let mut stream = None;
    combined::testing::wait_until(std::time::Duration::from_secs(60), || {
        stream = UnixStream::connect(&path).ok();
        stream.is_some()
    });
    let mut stream = stream.expect("a listener");
    // Before it accepted, and after it answered.
    assert_eq!(peer_pid(&stream).unwrap(), child.id());
    stream.read_exact(&mut [0]).unwrap();
    assert_eq!(peer_pid(&stream).unwrap(), child.id());
    stream.write_all(b"x").unwrap();
    assert!(child.wait().unwrap().success());
    // The other end is closed.
    assert!(peer_pid(&stream).is_err());

    let (one, _other) = UnixStream::pair().unwrap();
    assert_eq!(peer_pid(&one).unwrap(), std::process::id());

    let this = std::env::current_exe().unwrap().canonicalize().unwrap();
    let program = program_of(std::process::id()).unwrap();
    assert_eq!(program.canonicalize().unwrap(), this);
    // It ended above.
    let error = program_of(child.id()).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::ESRCH));
}

#[test]
fn a_process_has_its_parent_and_its_arguments() {
    let mut child = Command::new("/bin/sh")
        .args(["-c", "read line; exit", "two words", "", "last"])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let args = "/bin/sh -c read line; exit two words  last".to_owned();
    assert_eq!(
        parent_and_args(child.id()).unwrap(),
        (std::process::id(), args)
    );
    drop(child.stdin.take());
    child.wait().unwrap();
    assert!(parent_and_args(child.id()).is_err());
    // Another user's tells only its name.
    assert_eq!(parent_and_args(1).unwrap(), (0, "launchd".to_owned()));
}

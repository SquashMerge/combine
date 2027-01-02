#![cfg(target_os = "macos")]
//! `src/peer_pid.rs`, with a socket between two processes, and with processes of its own.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::process::{Command, Stdio};

#[path = "../src/peer_pid.rs"]
mod peer_pid;

use combine_cli::ancestry::Program;
use peer_pid::{listed, parent_and_program, peer_pid, program_of};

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
    let args = [
        "-c",
        "read line; exit",
        "two words",
        "",
        "a\ttab\nand a line",
        "",
    ];
    let mut child = Command::new("/bin/sh")
        .args(args)
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    let (parent, program) = parent_and_program(child.id()).unwrap();
    assert_eq!(parent, std::process::id());
    let Program::Args(read) = program else {
        panic!("only a name");
    };
    assert_eq!(read[0], "/bin/sh");
    assert_eq!(read[1..], args);
    drop(child.stdin.take());
    child.wait().unwrap();
    assert!(parent_and_program(child.id()).is_err());
    // Another user's tells only its name.
    let (parent, program) = parent_and_program(1).unwrap();
    assert_eq!(parent, 0);
    assert!(matches!(program, Program::Name(name) if name == "launchd"));
}

#[test]
fn arguments_that_are_not_all_there_are_refused() {
    let answer = |count: i32, rest: &[u8]| listed(&[&count.to_ne_bytes()[..], rest].concat());
    let two = b"/x/p\0\0\0p\0serve\0";
    assert_eq!(
        answer(2, two),
        Some(vec!["p".to_owned(), "serve".to_owned()])
    );
    assert_eq!(answer(1, two), Some(vec!["p".to_owned()]));
    assert_eq!(answer(3, two), None);
    assert_eq!(answer(2, b"/x/p\0\0p\0ser"), None);
    assert_eq!(answer(0, two), None);
    assert_eq!(answer(-1, two), None);
    assert_eq!(answer(1, b"/x/p\0\0\0"), None);
    assert_eq!(listed(b"\x01"), None);
}

//! `combine license` prints the LICENSE the release ships, whole.

use std::process::{Command, Stdio};

fn combine(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_combine"));
    command.args(args);
    command
}

#[test]
fn it_prints_the_license_and_says_where_the_third_party_notices_are() {
    let output = combine(&["license"]).output().unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
    let shipped = concat!(env!("CARGO_MANIFEST_DIR"), "/../../LICENSE");
    let shipped = std::fs::read_to_string(shipped).unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    let rest = text.strip_prefix(&shipped).expect("the whole LICENSE");
    assert_eq!(rest.trim().lines().count(), 1, "{rest}");
    assert!(rest.contains("THIRD-PARTY-NOTICES.txt"), "{rest}");
}

#[test]
fn a_reader_that_stops_early_is_no_failure() {
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);
    let output = combine(&["license"])
        .stdout(writer)
        .stderr(Stdio::piped())
        .output()
        .unwrap();
    assert!(output.status.success() && output.stderr.is_empty());
}

#[test]
fn the_version_stays_one_line() {
    let output = combine(&["--version"]).output().unwrap();
    let text = String::from_utf8(output.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
}

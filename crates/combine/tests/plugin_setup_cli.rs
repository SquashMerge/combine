//! The actual setup executable, with no daemon, herdr-core or provider.

use std::fs;
use std::path::Path;
use std::process::{Command, Stdio};

use combined::testing::ShortTempDir;

const CLI: &str = env!("CARGO_BIN_EXE_combine");

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
}

#[test]
fn setup_linear_pty_contract() {
    let scratch = ShortTempDir::new();
    let status = Command::new("python3")
        .arg("-B")
        .arg(root().join("tools/release/starter_setup_pty.py"))
        .args(["--contract", CLI])
        .arg(root().join("plugins/linear"))
        .current_dir(scratch.path())
        .stdin(Stdio::null())
        .status()
        .unwrap();
    assert!(status.success(), "Linear terminal contract: {status}");
}

#[test]
fn copied_cli_has_no_cwd_fallback() {
    let scratch = ShortTempDir::new();
    let bin = scratch.path().join("bin");
    fs::create_dir(&bin).unwrap();
    let exe = bin.join("combine");
    // Copied by another process: on Linux a program can't start while any process has its file
    // open for writing, and the other test here forks (as `testing::write_executable` says).
    let copied = Command::new("/usr/bin/install")
        .args(["-m", "755", CLI])
        .arg(&exe)
        .status()
        .unwrap();
    assert!(copied.success(), "install: {copied}");
    let cwd = scratch.path().join("elsewhere");
    let plausible = cwd.join("combine-starters/linear");
    fs::create_dir_all(&plausible).unwrap();
    for entry in fs::read_dir(root().join("plugins/linear")).unwrap() {
        let entry = entry.unwrap();
        fs::copy(entry.path(), plausible.join(entry.file_name())).unwrap();
    }
    let config = scratch.path().join("host");
    let output = Command::new(exe)
        .args(["plugin", "setup", "linear", "--config"])
        .arg(config.join("daemon.json"))
        .current_dir(cwd)
        .env_clear()
        .env("HOME", scratch.path())
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(2), "{output:?}");
    let error = String::from_utf8(output.stderr).unwrap();
    assert!(
        error.contains("install the matching Combine release archive"),
        "{error}"
    );
    assert!(!error.contains("none is attached"), "{error}");
    assert!(!config.exists());
}

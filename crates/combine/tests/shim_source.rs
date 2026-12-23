//! The shim's source: it only connects (it listens on nothing, and the one process it starts is
//! `ps`, to read who runs it), and the limits it repeats are the daemon's.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

const BANNED: &[&str] = &[
    "Command",
    "spawn_process",
    "posix_spawn",
    "fork",
    "execvp",
    "TcpListener",
    "TcpStream",
    "UdpSocket",
    "UnixListener",
    "UnixDatagram",
    "listen",
    "bind",
    "ssh",
];

fn sources(dir: &Path, found: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, found);
        } else {
            found.push(path);
        }
    }
}

fn tokens(text: &str) -> BTreeSet<String> {
    let mut found = BTreeSet::new();
    for line in text.lines().filter(|line| !line.trim().starts_with("//")) {
        for token in line.split(|c: char| !c.is_ascii_alphanumeric() && c != '_') {
            if !token.is_empty() {
                found.insert(token.to_owned());
            }
        }
    }
    found
}

#[test]
fn the_shim_spawns_only_ps_and_listens_on_nothing() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&src, &mut files);
    assert!(!files.is_empty(), "no files under {}", src.display());
    let ancestry = src.join("ancestry.rs");
    let mut all = BTreeSet::new();
    for file in &files {
        let found = tokens(&std::fs::read_to_string(file).unwrap());
        for banned in BANNED {
            if *banned == "Command" && *file == ancestry {
                continue;
            }
            assert!(
                !found.contains(*banned),
                "{} uses `{banned}`: the shim only connects",
                file.display()
            );
        }
        all.extend(found);
    }
    assert!(all.contains("UnixStream"), "the shim never uses UnixStream");
}

/// `ancestry.rs` may use `Command`, only to run `ps`.
#[test]
fn the_only_program_the_shim_runs_is_ps() {
    let ancestry = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/ancestry.rs");
    let text = std::fs::read_to_string(&ancestry).unwrap();
    let named = text.matches("Command::new(").count();
    assert_eq!(named, 1, "ancestry.rs names {named} programs");
    assert!(
        text.contains(r#"Command::new("/bin/ps")"#),
        "ancestry.rs runs something other than /bin/ps"
    );
}

/// The value of `const <name>: usize = <n>;` in `text`.
fn usize_const(text: &str, name: &str) -> usize {
    let prefix = format!("const {name}: usize = ");
    let line = text
        .lines()
        .find_map(|line| line.trim().strip_prefix(prefix.as_str()))
        .unwrap_or_else(|| panic!("no `{prefix}` in relay.rs"));
    let digits: String = line.trim_end_matches(';').replace('_', "");
    digits
        .parse()
        .unwrap_or_else(|_| panic!("`{name}` isn't a plain number: {line}"))
}

/// The shim answers some lines itself, so it repeats the daemon's message and `id` limits.
#[test]
fn the_shims_limits_are_the_daemons() {
    let relay = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/relay.rs");
    let text = std::fs::read_to_string(&relay).unwrap();
    assert_eq!(
        usize_const(&text, "MAX_LINE"),
        combined::mcp_server::MCP_MESSAGE_MAX_BYTES
    );
    assert_eq!(
        usize_const(&text, "MAX_ID_BYTES"),
        combined::mcp_server::MCP_ID_MAX_BYTES
    );
}

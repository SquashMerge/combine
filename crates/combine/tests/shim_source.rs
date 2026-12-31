//! The shim's source: it only connects (it listens on nothing, and the one process it starts is
//! `ps`, to read who runs it), and the limits it repeats are the daemon's. `combine setup` is in
//! the same crate and does run programs, all of them in `setup/ask.rs`; the shim never uses it.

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
    let may_run = [src.join("ancestry.rs"), src.join("setup/ask.rs")];
    for file in &may_run {
        assert!(files.contains(file), "{} is gone", file.display());
    }
    let mut all = BTreeSet::new();
    for file in &files {
        let found = tokens(&std::fs::read_to_string(file).unwrap());
        for banned in BANNED {
            if *banned == "Command" && may_run.contains(file) {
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

/// The modules that a path names right after its `crate::`, several in a grouped import.
fn names(path: &str) -> Vec<&str> {
    let word = |from: usize| {
        let part = path[from..].trim_start();
        let end = part.find(|c: char| !c.is_alphanumeric() && c != '_');
        &part[..end.unwrap_or(part.len())]
    };
    if !path.starts_with('{') {
        return vec![word(0)];
    }
    let mut found = Vec::new();
    let mut depth = 0;
    for (at, c) in path.char_indices() {
        match c {
            '{' => depth += 1,
            '}' => depth -= 1,
            _ => {}
        }
        if depth == 0 {
            break;
        }
        if depth == 1 && (c == ',' || at == 0) {
            found.push(word(at + 1));
        }
    }
    found
}

/// `combine setup` runs programs, so nothing of the shim may reach it.
#[test]
fn the_shim_never_uses_setup() {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    for name in ["ancestry.rs", "event_trigger.rs", "relay.rs", "socket.rs"] {
        let found = tokens(&std::fs::read_to_string(src.join(name)).unwrap());
        assert!(!found.contains("setup"), "{name} uses `setup`");
    }

    // Nor may another command run a program through it. Only `cli.rs` imports it.
    let mut files = Vec::new();
    sources(&src, &mut files);
    for file in &files {
        if file.starts_with(src.join("setup")) || *file == src.join("cli.rs") {
            continue;
        }
        let text = std::fs::read_to_string(file).unwrap();
        for path in text.split("crate::").skip(1) {
            assert!(
                !names(path).contains(&"setup"),
                "{} reaches `crate::setup`",
                file.display()
            );
        }
    }

    // `cli.rs` starts both. It calls `setup` where it starts `combine setup` and nowhere else, so
    // neither in the shim's arm nor in what follows the last arm. `plugins::setup` runs nothing.
    let text = std::fs::read_to_string(src.join("cli.rs")).unwrap();
    let (code, _tests) = text.split_once("#[cfg(test)]").expect("cli.rs has tests");
    let mut arm = "";
    let mut arms = BTreeSet::new();
    for line in code.lines() {
        if let Some(rest) = line.trim().strip_prefix("Invocation::") {
            arm = rest.split(|c: char| !c.is_alphanumeric()).next().unwrap();
            arms.insert(arm);
        }
        // The arms end with their function.
        if line == "}" {
            arm = "";
        }
        // Naming the tasks runs nothing. Any other import could hide a call.
        let calls = line != "use crate::setup::Task;"
            && line.replace("plugins::setup::", "").contains("setup::");
        assert!(
            !calls || arm.starts_with("Setup"),
            "`{arm}` calls `setup`: {line}"
        );
    }
    assert!(
        arms.contains("Mcp") && arms.contains("SetupPlan"),
        "{arms:?}"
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

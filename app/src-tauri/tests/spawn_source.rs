//! S8's AC3 on the Tauri side: the app starts a terminal only through the `spawn_terminal`
//! command, the user's click in Add terminal. These textual checks hold that layout: outside
//! `commands/spawn.rs`, no production code builds a `spawn_terminal` or `list_templates`
//! message. Test modules at the end of a file are left out, and so are comment lines.
//!
//! This is a guard over today's spellings, not a proof of exclusivity: an imported variant (`use
//! ClientMessage::SpawnTerminal`) or an aliased payload type would get past it. Review still owns
//! that rule.

use std::fs;
use std::path::{Path, PathBuf};

const BUILDERS: [&str; 4] = [
    "ClientMessage::SpawnTerminal(",
    "ClientMessage::ListTemplates(",
    "SpawnTerminal {",
    "ListTemplates {",
];

fn src_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src")
}

fn rust_files(dir: &Path, found: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            rust_files(&path, found);
        } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
            found.push(path);
        }
    }
}

/// The file's code before its test module, without comment lines.
fn production_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut previous = "";
    for line in text.lines() {
        let trimmed = line.trim();
        if previous == "#[cfg(test)]" && trimmed.starts_with("mod ") {
            lines.pop();
            break;
        }
        previous = trimmed;
        if !trimmed.starts_with("//") {
            lines.push(line);
        }
    }
    lines
}

fn builders_in(path: &Path) -> Vec<String> {
    let text = fs::read_to_string(path).unwrap_or_else(|err| panic!("{}: {err}", path.display()));
    production_lines(&text)
        .into_iter()
        .filter(|line| BUILDERS.iter().any(|builder| line.contains(builder)))
        .map(|line| line.trim().to_string())
        .collect()
}

#[test]
fn only_the_spawn_command_builds_spawn_requests() {
    let src = src_dir();
    let command = src.join("commands").join("spawn.rs");
    let mut files = Vec::new();
    rust_files(&src, &mut files);
    assert!(files.contains(&command), "commands/spawn.rs is missing");

    let found = builders_in(&command);
    for builder in [
        "ClientMessage::SpawnTerminal(",
        "ClientMessage::ListTemplates(",
    ] {
        assert!(
            found.iter().any(|line| line.contains(builder)),
            "commands/spawn.rs no longer builds {builder}: this check would pass on nothing"
        );
    }

    let mut elsewhere = Vec::new();
    for file in files.iter().filter(|file| **file != command) {
        for line in builders_in(file) {
            elsewhere.push(format!("{}: {line}", file.display()));
        }
    }
    assert!(
        elsewhere.is_empty(),
        "spawn requests built outside commands/spawn.rs:\n{}",
        elsewhere.join("\n")
    );
}

#[test]
fn a_test_module_and_comments_are_not_production() {
    let text = "use a;\n// ClientMessage::SpawnTerminal(\nfn f() {}\n#[cfg(test)]\nmod tests {\n    ClientMessage::SpawnTerminal(x)\n}\n";
    assert_eq!(production_lines(text), ["use a;", "fn f() {}"]);
}

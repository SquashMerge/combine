//! The systemd user unit that Linux release tarballs ship (docs/install.md): it runs
//! `combined serve` and restarts it the way the launchd plist does on macOS.

use std::fs;
use std::path::Path;

const UNIT: &str = "systemd/combined.service";

/// The `key=value` entries of one `[section]`, comments and blank lines left out.
fn section(unit: &str, name: &str) -> Vec<(String, String)> {
    let header = format!("[{name}]");
    let mut inside = false;
    let mut entries = Vec::new();
    for line in unit.lines().map(str::trim) {
        if line.starts_with('[') {
            inside = line == header;
            continue;
        }
        if !inside || line.is_empty() || line.starts_with('#') || line.starts_with(';') {
            continue;
        }
        let (key, value) = line
            .split_once('=')
            .unwrap_or_else(|| panic!("not key=value in [{name}]: {line}"));
        entries.push((key.trim().to_string(), value.trim().to_string()));
    }
    entries
}

fn value<'a>(entries: &'a [(String, String)], key: &str) -> &'a str {
    let found: Vec<&str> = entries
        .iter()
        .filter(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
        .collect();
    assert_eq!(found.len(), 1, "{key} should be set once, got {found:?}");
    found[0]
}

#[test]
fn the_unit_runs_combined_serve_and_always_restarts_it_every_10_seconds() {
    let unit = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join(UNIT)).unwrap();

    let service = section(&unit, "Service");
    assert_eq!(value(&service, "Type"), "simple");
    assert_eq!(value(&service, "ExecStart"), "%h/.local/bin/combined serve");
    assert_eq!(value(&service, "Restart"), "always");
    assert_eq!(value(&service, "RestartSec"), "10");

    // A daemon that exits 3 until herdr-core runs must not hit systemd's start limit.
    assert_eq!(value(&section(&unit, "Unit"), "StartLimitIntervalSec"), "0");
    assert_eq!(
        value(&section(&unit, "Install"), "WantedBy"),
        "default.target"
    );
}

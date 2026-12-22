//! The look stays on the client: only the look layer names herdr's folder, it reaches no daemon,
//! and the wire display facts are unchanged. Textual checks over the sources, as
//! `csp_probe_gate` does.

use std::fs;
use std::path::{Path, PathBuf};

use serde_json::json;

const HERDR_NAMES: [&str; 2] = ["HERDR_APP_HOME", ".config/herdr-app"];

fn manifest_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn files_under(dir: &Path, extensions: &[&str], found: &mut Vec<PathBuf>) {
    let entries = fs::read_dir(dir).unwrap_or_else(|err| panic!("read {}: {err}", dir.display()));
    for entry in entries {
        let path = entry.expect("directory entry").path();
        if path.is_dir() {
            files_under(&path, extensions, found);
        } else if path
            .extension()
            .and_then(|extension| extension.to_str())
            .is_some_and(|extension| extensions.contains(&extension))
        {
            found.push(path);
        }
    }
}

fn read(path: &Path) -> String {
    fs::read_to_string(path).unwrap_or_else(|err| panic!("read {}: {err}", path.display()))
}

#[test]
fn only_the_look_layer_names_herdrs_folder() {
    let app = manifest_dir();
    let root = app.join("..").join("..");
    let mut roots = vec![
        (app.join("src"), vec!["rs"]),
        (
            root.join("app").join("web").join("src"),
            vec!["ts", "tsx", "css", "json"],
        ),
    ];
    for member in fs::read_dir(root.join("crates")).expect("crates") {
        let src = member.expect("crate").path().join("src");
        if src.is_dir() {
            roots.push((src, vec!["rs"]));
        }
    }
    let look = app.join("src").join("look");
    let mut named = 0;
    for (dir, extensions) in roots {
        let mut files = Vec::new();
        files_under(&dir, &extensions, &mut files);
        for file in files {
            let text = read(&file);
            let Some(name) = HERDR_NAMES.iter().find(|name| text.contains(**name)) else {
                continue;
            };
            assert!(
                file.starts_with(&look),
                "{} names {name}, outside src/look/",
                file.display()
            );
            named += 1;
        }
    }
    assert!(named > 0, "the look layer no longer names herdr's folder");
}

#[test]
fn the_look_reaches_no_daemon() {
    let src = manifest_dir().join("src");
    let mut files = vec![src.join("look.rs")];
    files_under(&src.join("look"), &["rs"], &mut files);
    assert!(files.len() > 5, "the look layer moved");
    for file in &files {
        let text = read(file);
        for banned in [
            "combine_protocol",
            "crate::hosts",
            "crate::state",
            "tauri::",
            "use tauri",
        ] {
            assert!(!text.contains(banned), "{} names {banned}", file.display());
        }
    }
    let commands = read(&src.join("commands").join("look.rs"));
    for banned in ["combine_protocol", "crate::hosts", "HostsService"] {
        assert!(
            !commands.contains(banned),
            "commands/look.rs names {banned}"
        );
    }
}

#[test]
fn the_wire_display_facts_are_unchanged() {
    assert_eq!(combine_protocol::PROTOCOL_VERSION, 24);
    let web_shape = json!({
        "foreground": "#d2d4d9",
        "background": "#17191d",
        "cursor_color": "#d2d4d9",
        "cell_width": 8,
        "cell_height": 17
    });
    let display: combine_protocol::Display =
        serde_json::from_value(web_shape.clone()).expect("the web's display facts");
    assert_eq!(
        serde_json::to_value(&display).expect("serialize"),
        web_shape
    );
}

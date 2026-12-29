//! Whether a page has WebKit's own sandbox, and that it opens without one where there is none. What
//! works here can't change while a program runs, so `tools/linux-pages-test` runs these two apart,
//! each on a system that is right for it.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use combine_app::pages::service::PageState;
use serde_json::json;

use super::app::{App, Rig};
use super::net::Net;

const PAGE: &str = "<!doctype html><title>page</title><body>page";

/// `bwrap` as WebKit needs it, with a process list of its own.
fn bwrap_works() -> bool {
    let tried = Command::new("bwrap")
        .args(["--unshare-pid", "--ro-bind", "/", "/", "--proc", "/proc"])
        .arg("true")
        .output();
    tried.is_ok_and(|tried| tried.status.success())
}

/// The processes that run a page or Combine's own view, by the names of their mount namespaces. The
/// test's own is first.
fn mounts() -> (PathBuf, Vec<(u32, PathBuf)>) {
    let of = |id: &str| fs::read_link(format!("/proc/{id}/ns/mnt")).ok();
    let mut found = Vec::new();
    for entry in fs::read_dir("/proc").expect("the processes").flatten() {
        let Some(id) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        let name = fs::read_to_string(entry.path().join("comm")).unwrap_or_default();
        if name.starts_with("WebKitWebProc") {
            found.extend(id.parse().ok().zip(of(&id)));
        }
    }
    (of("self").expect("our own"), found)
}

/// Opens a page and gives whether its tile was told that it goes without the sandbox.
fn opened(app: &App, rig: &Rig<'_>) -> bool {
    rig.put("p", &[], &[("index.html", PAGE)]);
    rig.open("p");
    let state = rig.event("p", |state| {
        matches!(state, PageState::Loaded { .. } | PageState::Failed { .. })
    });
    let PageState::Loaded { unsandboxed, .. } = state else {
        panic!("{state:?}");
    };
    let page = rig.view("p").expect("the page's view");
    let wrote = app.js(&page, "localStorage.a = 'b'; return localStorage.a;");
    assert_eq!(wrote, json!("b"));
    unsandboxed
}

pub fn sandbox_on(app: &App, _: &Net, dir: &Path) {
    assert!(bwrap_works(), "bubblewrap is refused here");
    let home = PathBuf::from(std::env::var_os("HOME").expect("a home folder"));
    let kept = home.join("of the user");
    fs::write(&kept, "").expect("a file");
    let rig = Rig::new(app, dir);
    assert!(!opened(app, &rig));
    let (ours, all) = mounts();
    let (apart, with_us): (Vec<_>, Vec<_>) = all.into_iter().partition(|(_, at)| *at != ours);
    let seen_by = |id: u32| {
        let root = PathBuf::from(format!("/proc/{id}/root"));
        assert!(root.join("usr").exists(), "what it sees can't be looked at");
        root.join(kept.strip_prefix("/").expect("a full path"))
            .exists()
    };
    // The app's own view has none, and sees the file.
    assert!(with_us.iter().any(|(id, _)| seen_by(*id)));
    assert!(!apart.is_empty(), "the page's process has our files");
    assert!(!apart.iter().any(|(id, _)| seen_by(*id)));
}

pub fn sandbox_that_cant_run_ends_nothing(app: &App, _: &Net, dir: &Path) {
    assert!(!bwrap_works(), "bubblewrap works here");
    let rig = Rig::new(app, dir);
    assert!(opened(app, &rig));
    let (ours, all) = mounts();
    assert!(all.iter().all(|(_, at)| *at == ours));
    // Another one doesn't try it again, and is told the same.
    rig.put("q", &[], &[("index.html", PAGE)]);
    rig.open("q");
    rig.event("q", |state| {
        matches!(
            state,
            PageState::Loaded {
                unsandboxed: true,
                ..
            }
        )
    });
}

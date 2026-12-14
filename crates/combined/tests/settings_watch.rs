#![cfg(feature = "test-support")]
//! `FsSettingsWatch` on a real settings.json.

use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combined::adapters::fs::settings::FsSettingsWatch;
use combined::model::SettingsErrorKind;
use combined::ports::{McpTool, SettingsSnapshot, SettingsState, SettingsWatch};
use combined::testing::{wait_until, ShortTempDir};

/// How long a test waits for the watch to read a change; it only matters when one is missing.
const BOUND: Duration = Duration::from_secs(10);

const ONE: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"}]}"#;
const TWO: &str = r#"{"version":1,"cli":[{"label":"one","program":"/bin/date"},{"label":"two","program":"/bin/ls"}]}"#;
/// Not valid settings, and carrying text that must never be logged.
const SECRET: &str =
    r#"{"version":1,"cli":[{"label":"SECRET-155","program":"/bin/date","bogus":1}]}"#;

type Lines = Arc<Mutex<Vec<String>>>;

struct Rig {
    _scratch: ShortTempDir,
    path: PathBuf,
    lines: Lines,
}

impl Rig {
    fn new() -> Rig {
        let scratch = ShortTempDir::new();
        let path = scratch.path().join("settings.json");
        Rig {
            _scratch: scratch,
            path,
            lines: Lines::default(),
        }
    }

    fn log(&self) -> Arc<dyn Fn(&str) + Send + Sync> {
        let lines = Arc::clone(&self.lines);
        Arc::new(move |line: &str| lines.lock().unwrap().push(line.to_string()))
    }

    fn unwatched(&self) -> FsSettingsWatch {
        FsSettingsWatch::unwatched(self.path.clone(), self.log())
    }

    fn lines(&self) -> Vec<String> {
        self.lines.lock().unwrap().clone()
    }
}

fn labels(snapshot: &SettingsSnapshot) -> Vec<String> {
    snapshot
        .settings
        .entries()
        .iter()
        .map(|entry| entry.label.clone())
        .collect()
}

fn invalid_kind(snapshot: &SettingsSnapshot) -> SettingsErrorKind {
    match &snapshot.state {
        SettingsState::Invalid(error) => error.kind,
        other => panic!("expected invalid, got {other:?}"),
    }
}

#[test]
fn a_missing_file_is_an_empty_allowlist() {
    let rig = Rig::new();
    let snapshot = rig.unwatched().current();
    assert_eq!(snapshot, SettingsSnapshot::missing());
    assert!(rig.lines().is_empty());
}

#[test]
fn a_valid_file_loads() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Loaded);
    assert_eq!(labels(&snapshot), ["one"]);
    assert!(snapshot.generation > 0);
    let lines = rig.lines();
    assert_eq!(lines.len(), 1);
    assert!(lines[0].contains(rig.path.to_str().unwrap()));
    assert!(lines[0].contains("1 CLI sources, 0 approved"));
}

#[test]
fn an_invalid_file_at_start_gives_an_empty_allowlist_and_its_error() {
    let rig = Rig::new();
    fs::write(&rig.path, "{").unwrap();
    let snapshot = rig.unwatched().current();
    assert!(labels(&snapshot).is_empty());
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Json);
    assert_eq!(rig.lines().len(), 1);
}

#[test]
fn an_invalid_change_keeps_the_last_good_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let good = watch.current();
    fs::write(&rig.path, SECRET).unwrap();
    watch.reread();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(snapshot.generation, good.generation);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Schema);
    let lines = rig.lines();
    assert_eq!(lines.len(), 2, "one line per distinct content: {lines:?}");
    assert!(lines[1].contains(rig.path.to_str().unwrap()));
    assert!(lines[1].contains("schema"));
    assert!(lines.iter().all(|line| !line.contains("SECRET-155")));
    fs::write(&rig.path, TWO).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Loaded);
    assert_eq!(labels(&snapshot), ["one", "two"]);
}

#[test]
fn a_removed_file_empties_the_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let loaded = watch.current();
    fs::remove_file(&rig.path).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(snapshot.state, SettingsState::Missing);
    assert!(labels(&snapshot).is_empty());
    assert!(snapshot.generation > loaded.generation);
    assert!(rig.lines().last().unwrap().contains("is gone"));
}

#[test]
fn an_unreadable_file_keeps_the_last_good_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    fs::remove_file(&rig.path).unwrap();
    fs::create_dir(&rig.path).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::Unreadable);
    assert!(rig.lines().last().unwrap().contains("InvalidInput"));
}

#[test]
fn a_file_over_1_mib_that_is_not_utf8_is_too_large() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    let mut bytes = " ".repeat(1_048_576).into_bytes();
    bytes.extend_from_slice("é".as_bytes());
    fs::write(&rig.path, bytes).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::TooLarge);
}

#[test]
fn a_file_over_1_mib_is_too_large() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = rig.unwatched();
    fs::write(&rig.path, " ".repeat(1_048_577)).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(labels(&snapshot), ["one"]);
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::TooLarge);
}

#[test]
fn a_rename_over_the_file_is_read_by_the_watch() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_with_log(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one"]);
    let next = rig.path.with_file_name("settings.json.next");
    fs::write(&next, TWO).unwrap();
    fs::rename(&next, &rig.path).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()).len() == 2),
        "the watch read the new file"
    );
}

fn mcp_file() -> serde_json::Value {
    serde_json::json!({
        "version": 1,
        "cli": [{"label":"sample","program":"/bin/date"}],
        "mcp": {"servers": [
            {"label":"sample","transport":"stdio","program":"/opt/mcp/server",
             "cwd":"/workspace","env":{"TOKEN":"LITERAL-MCP-ENV"}},
            {"label":"remote","transport":"http","url":"https://example.test/mcp",
             "bearer_env":"MCP_API_KEY"}
        ]}
    })
}

fn approved_mcp_file() -> serde_json::Value {
    let mut file = mcp_file();
    let parsed = combined::model::parse_host_settings(&file.to_string()).unwrap();
    let hash = &parsed.mcp().servers()[0].definition_hash;
    file["mcp"]["approvals"] = serde_json::json!({
        "sample":{"hash":hash,"tools":["issues.read"]},
        "gone":{"hash":"a".repeat(64),"tools":["orphan.read"]}
    });
    file
}

fn assert_only_settings(rig: &Rig, expected: &[u8]) {
    assert_eq!(fs::read(&rig.path).unwrap(), expected);
    let names = fs::read_dir(rig.path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    assert_eq!(names, ["settings.json"]);
}

#[tokio::test]
async fn mcp_publication_orders_tool_and_definition_lifetimes() {
    let rig = Rig::new();
    let mut approved = approved_mcp_file();
    approved["mcp"]["approvals"]["sample"]["tools"] = serde_json::json!(["issues.read", "Other"]);
    fs::write(&rig.path, approved.to_string()).unwrap();
    let watch = rig.unwatched();
    let read = McpTool::new("sample", "issues.read").unwrap();
    let other = McpTool::new("sample", "Other").unwrap();
    let first = watch.mcp_grant(&read).unwrap();
    let untouched = watch.mcp_grant(&other).unwrap();
    assert!(first.definition().same_lifetime(untouched.definition()));

    fs::write(&rig.path, SECRET).unwrap();
    watch.reread();
    assert!(
        first.is_current(),
        "invalid settings must keep the last good MCP grant"
    );
    assert_eq!(
        watch.mcp_grant(&read).unwrap().generation(),
        first.generation()
    );

    let mut partial = approved.clone();
    partial["mcp"]["approvals"]["sample"]["tools"] = serde_json::json!(["Other"]);
    fs::write(&rig.path, partial.to_string()).unwrap();
    watch.reread();
    tokio::time::timeout(BOUND, first.revoked()).await.unwrap();
    assert!(first.try_admit_start(|| ()).is_none());
    assert!(first.definition().is_current());
    assert_eq!(
        watch.mcp_grant(&other).unwrap().generation(),
        untouched.generation()
    );
    assert!(watch.mcp_grant(&read).is_none());

    fs::remove_file(&rig.path).unwrap();
    watch.reread();
    fs::write(&rig.path, approved.to_string()).unwrap();
    watch.reread();
    tokio::time::timeout(BOUND, first.definition().revoked())
        .await
        .unwrap();
    let fresh = watch.mcp_grant(&read).unwrap();
    assert!(!untouched.is_current());
    assert!(!first.definition().same_lifetime(fresh.definition()));
    assert_ne!(fresh.generation(), first.generation());
    assert_eq!(
        fresh.server().definition_hash,
        first.server().definition_hash
    );
    assert!(fresh.is_current());
}

#[test]
fn mcp_reload_is_read_only_and_keeps_last_good_until_missing() {
    let rig = Rig::new();
    let original = format!(
        "{}\n",
        serde_json::to_string_pretty(&approved_mcp_file()).unwrap()
    );
    fs::write(&rig.path, &original).unwrap();
    let watch = rig.unwatched();
    let good = watch.current();
    let mcp = good.settings.mcp();
    assert_eq!(good.state, SettingsState::Loaded);
    assert_eq!(mcp.state(&mcp.servers()[0]).as_str(), "approved");
    assert_eq!(mcp.effective_tools(&mcp.servers()[0]), ["issues.read"]);
    assert_eq!(mcp.state(&mcp.servers()[1]).as_str(), "pending");
    assert!(mcp.effective_tools(&mcp.servers()[1]).is_empty());
    assert_eq!(mcp.orphans(), ["gone"]);
    watch.reread();
    assert_only_settings(&rig, original.as_bytes());

    let mut changed = approved_mcp_file();
    changed["mcp"]["servers"][0]["args"] = serde_json::json!(["changed"]);
    let changed = changed.to_string();
    fs::write(&rig.path, &changed).unwrap();
    watch.reread();
    let last_good = watch.current();
    let mcp = last_good.settings.mcp();
    assert!(last_good.generation > good.generation);
    assert_eq!(mcp.state(&mcp.servers()[0]).as_str(), "changed");
    assert!(mcp.effective_tools(&mcp.servers()[0]).is_empty());
    assert_eq!(mcp.approvals()["sample"].tools, ["issues.read"]);
    assert_only_settings(&rig, changed.as_bytes());

    for invalid in [
        r#"{"version":1,"mcp":{"servers":null}}"#,
        r#"{"version":1,"mcp":{"servers":[{"label":"SECRET-MCP","transport":"stdio","program":"relative","cwd":"/workspace"}]}}"#,
        "{",
    ] {
        fs::write(&rig.path, invalid).unwrap();
        watch.reread();
        let snapshot = watch.current();
        assert!(matches!(snapshot.state, SettingsState::Invalid(_)));
        assert_eq!(snapshot.settings, last_good.settings);
        assert_eq!(snapshot.generation, last_good.generation);
        assert_only_settings(&rig, invalid.as_bytes());
    }
    let oversized = " ".repeat(1_048_577);
    fs::write(&rig.path, &oversized).unwrap();
    watch.reread();
    let snapshot = watch.current();
    assert_eq!(invalid_kind(&snapshot), SettingsErrorKind::TooLarge);
    assert_eq!(snapshot.settings, last_good.settings);
    assert_only_settings(&rig, oversized.as_bytes());
    fs::remove_file(&rig.path).unwrap();
    fs::create_dir(&rig.path).unwrap();
    watch.reread();
    let unreadable = watch.current();
    assert_eq!(invalid_kind(&unreadable), SettingsErrorKind::Unreadable);
    assert_eq!(unreadable.settings, last_good.settings);
    assert!(fs::read_dir(&rig.path).unwrap().next().is_none());
    fs::remove_dir(&rig.path).unwrap();
    watch.reread();
    let missing = watch.current();
    assert_eq!(missing.state, SettingsState::Missing);
    assert!(missing.settings.entries().is_empty());
    assert!(missing.settings.mcp().servers().is_empty());
    assert!(missing.settings.mcp().approvals().is_empty());
    assert!(fs::read_dir(rig.path.parent().unwrap())
        .unwrap()
        .next()
        .is_none());
    for line in rig.lines() {
        for secret in [
            "SECRET-MCP",
            "LITERAL-MCP-ENV",
            "MCP_API_KEY",
            "issues.read",
        ] {
            assert!(!line.contains(secret), "{line}");
        }
    }
}

#[test]
fn the_directory_watch_reloads_changed_mcp_without_writing() {
    let rig = Rig::new();
    let original = approved_mcp_file().to_string();
    fs::write(&rig.path, &original).unwrap();
    let watch = FsSettingsWatch::start_with_log(rig.path.clone(), rig.log());
    assert_only_settings(&rig, original.as_bytes());
    let mut next = approved_mcp_file();
    next["mcp"]["servers"][0]["program"] = serde_json::json!("/opt/mcp/other");
    let next = next.to_string();
    let staged = rig.path.with_file_name("settings.json.next");
    fs::write(&staged, &next).unwrap();
    fs::rename(staged, &rig.path).unwrap();
    assert!(wait_until(BOUND, || {
        let snapshot = watch.current();
        let mcp = snapshot.settings.mcp();
        mcp.server("sample").is_some_and(|server| {
            mcp.state(server).as_str() == "changed" && mcp.effective_tools(server).is_empty()
        })
    }));
    assert_only_settings(&rig, next.as_bytes());
}

// #320: under heavy file activity elsewhere on the host, `fseventsd` delivers the watch's events
// minutes late, so a revoke written by `combine approvals` went unseen until the 30 s re-read.
// The watch here never reports anything; only the identity check can see the edits in time.

#[test]
fn a_rename_over_the_file_the_watch_never_reports_is_read_well_before_the_30_s_reread() {
    let rig = Rig::new();
    fs::write(&rig.path, TWO).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one", "two"]);
    let next = rig.path.with_file_name(".settings.json.next");
    fs::write(&next, ONE).unwrap();
    fs::rename(&next, &rig.path).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()) == ["one"]),
        "the rename over the file was never read"
    );
}

#[test]
fn an_edit_in_place_of_the_same_size_the_watch_never_reports_is_read() {
    const OTHER: &str = r#"{"version":1,"cli":[{"label":"two","program":"/bin/date"}]}"#;
    assert_eq!(OTHER.len(), ONE.len());
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(labels(&watch.current()), ["one"]);
    fs::write(&rig.path, OTHER).unwrap();
    assert!(
        wait_until(BOUND, || labels(&watch.current()) == ["two"]),
        "the edit in place was never read"
    );
}

#[test]
fn a_removal_the_watch_never_reports_empties_the_allowlist() {
    let rig = Rig::new();
    fs::write(&rig.path, ONE).unwrap();
    let watch = FsSettingsWatch::start_without_events(rig.path.clone(), rig.log());
    assert_eq!(watch.current().state, SettingsState::Loaded);
    fs::remove_file(&rig.path).unwrap();
    assert!(
        wait_until(BOUND, || watch.current().state == SettingsState::Missing),
        "the removal was never read"
    );
}

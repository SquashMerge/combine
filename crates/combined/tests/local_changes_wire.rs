#![cfg(feature = "test-support")]
//! Local changes panels over the running server: with a scripted git, and once with the host's
//! git in a scratch repository with its own `HOME` and git settings.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, GetPanelResult, PanelState, PanelSummary, RequestId, RequestPage,
    ResultAnnouncement, ResultMark, UnwatchLayout,
};
use combined::adapters::git::{default_programs, GitConfig, GitLocalChanges};
use combined::model::{ChangeStatus, ChangedFile, ChangesError};
use combined::ports::LocalChanges;
use combined::testing::{
    changed_file, FakeLocalChanges, PanelServerConfig, ShortTempDir, WireClient,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, McpWire};
use panel_support::{rewatch_panels, watch_panels, PanelRig, ANSWER_WAIT};
use serde_json::{json, Value};

const PANEL: &str = r#"{"version":1,"plugin":"combine@1/changes"}"#;
/// Longer than the wait between two checks of a folder that answers at once.
const TWO_CHECKS: Duration = Duration::from_millis(4_500);

struct Rig {
    server: PanelRig,
    client: WireClient,
    request: u64,
}

impl Rig {
    /// A server with `git` and a watched space holding the panels of `ids`.
    fn start(git: Arc<dyn LocalChanges>, ids: &[&str]) -> Rig {
        let server = PanelRig::with_config(PanelServerConfig {
            local_changes: Some(git),
            ..PanelServerConfig::default()
        });
        server.spawn_terminal();
        let client = server.client();
        let mut rig = Rig {
            server,
            client,
            request: 1,
        };
        watch_panels(&mut rig.client, &rig.server.space, rig.request);
        rig.place(ids);
        rig
    }

    /// Makes the panels of `ids` and shows them in the space's layout, so they are watched.
    fn place(&self, ids: &[&str]) {
        let mut agent = McpWire::open(&self.server, cwd_caller(&self.server), Era::Legacy);
        agent.wait_loaded();
        for id in ids {
            let made = agent.tool(
                "create_panel",
                json!({"plugin": "combine@1/changes", "id": id, "placement": "main"}),
            );
            assert!(!made.is_error, "{made:?}");
        }
    }

    /// The entry of `id` as a fresh watch reads it, once `until` holds of it.
    fn entry(&mut self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            self.request += 1;
            let (_, panels) = rewatch_panels(&mut self.client, &self.server.space, self.request);
            let found = panels.panels.into_iter().find(|panel| panel.id == id);
            if let Some(found) = found.as_ref().filter(|found| until(found)) {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "{id} never matched: {found:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn announced(
        &mut self,
        id: &str,
        until: impl Fn(&ResultAnnouncement) -> bool,
    ) -> ResultAnnouncement {
        let entry = self.entry(id, |entry| announcement(entry).is_some_and(&until));
        announcement(&entry).unwrap().clone()
    }

    /// The announcement of a result other than `before`.
    fn next_result(&mut self, id: &str, before: u64) -> ResultAnnouncement {
        self.announced(id, |found| found.result_id != before)
    }

    fn records(&mut self, id: &str, result_id: u64) -> Vec<Value> {
        self.request += 1;
        let request = RequestId(self.request);
        self.client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.server.space.0.clone(),
                panel: id.to_owned(),
                result_id,
            }));
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            match self.client.recv_within(left).expect("no result") {
                DaemonMessage::PanelResult(result) if result.request == request => {
                    let value: Value = serde_json::from_str(result.result.as_str()).unwrap();
                    return value["records"].as_array().unwrap().clone();
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    panic!("{error:?}")
                }
                _ => {}
            }
        }
    }

    fn paths(&mut self, id: &str, result_id: u64) -> Vec<String> {
        self.records(id, result_id)
            .iter()
            .map(|record| record["path"].as_str().unwrap().to_owned())
            .collect()
    }

    fn load_more(&mut self, id: &str, cursor: &str) {
        self.request += 1;
        self.client.send(&ClientMessage::RequestPage(RequestPage {
            request: RequestId(self.request),
            space: self.server.space.0.clone(),
            panel: id.to_owned(),
            cursor: cursor.to_owned(),
        }));
    }

    fn refresh_panel(&self, id: &str) {
        let mut agent = McpWire::open(&self.server, cwd_caller(&self.server), Era::Legacy);
        agent.wait_loaded();
        let asked = agent.tool("refresh_panel", json!({"panel": id}));
        assert!(!asked.is_error, "{asked:?}");
    }

    fn write(&self, path: &str, text: &str) {
        write(&self.server, path, text);
    }
}

fn write(server: &PanelRig, path: &str, text: &str) {
    server
        .store
        .write_outside(&server.space, path, text.as_bytes().to_vec());
}

fn announcement(entry: &PanelSummary) -> Option<&ResultAnnouncement> {
    entry.plugin.as_ref()?.announcement.as_ref()
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + ANSWER_WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn scripted(path: &str) -> Arc<FakeLocalChanges> {
    let git = Arc::new(FakeLocalChanges::default());
    git.change(vec![changed_file(path, "@@ -0,0 +1 @@\n+a\n")]);
    git
}

fn file(path: &str) -> Vec<ChangedFile> {
    vec![changed_file(path, "@@ -0,0 +1 @@\n+a\n")]
}

/// `count` files whose paths begin with `prefix`.
fn files(prefix: &str, count: usize) -> Vec<ChangedFile> {
    (0..count)
        .map(|n| changed_file(&format!("{prefix}{n:05}"), "@@ -0,0 +1 @@\n+a\n"))
        .collect()
}

#[test]
fn the_changes_panel_needs_no_approval() {
    let git = scripted("a.rs");
    let mut rig = Rig::start(git.clone(), &["local"]);
    let entry = rig.entry("local", |entry| announcement(entry).is_some());
    assert_eq!(entry.state, PanelState::Validated);
    let plugin = entry.plugin.unwrap();
    assert_eq!(plugin.manifest_hash, None);
    let first = plugin.announcement.unwrap();
    assert_eq!(first.record_type, "combine/diff@1");
    let changes = first.changes.as_deref().unwrap();
    assert_eq!(changes.base, "origin/main");
    assert_eq!(changes.branch.as_deref(), Some("work"));
    assert_eq!(rig.paths("local", first.result_id), ["a.rs"]);

    // One committed in `.workspace/` runs as one an agent made does.
    rig.write("panels/committed/panel.json", PANEL);
    let committed = rig.announced("committed", |_| true);
    assert_eq!(rig.paths("committed", committed.result_id), ["a.rs"]);

    // And after a restart of the daemon.
    let before = git.reads().len();
    rig.server.restart();
    rig.client = rig.server.client();
    watch_panels(&mut rig.client, &rig.server.space, 1);
    rig.announced("local", |found| found.records == 1);
    assert!(git.reads().len() > before);
}

#[test]
fn a_change_is_read_once() {
    let git = scripted("a.rs");
    let mut rig = Rig::start(git.clone(), &["local"]);
    let first = rig.announced("local", |_| true);
    wait_for("checked twice", || git.checks() >= 2);
    assert_eq!(git.reads().len(), 1);

    git.change(file("b.rs"));
    let second = rig.next_result("local", first.result_id);
    assert_eq!(rig.paths("local", second.result_id), ["b.rs"]);
    thread::sleep(TWO_CHECKS);
    assert_eq!(git.reads().len(), 2);

    // A change during a read is seen by the next check.
    git.hold();
    git.change(file("c.rs"));
    wait_for("the read began", || git.reads().len() == 3);
    git.change(file("d.rs"));
    git.release();
    let third = rig.next_result("local", second.result_id);
    let last = rig.next_result("local", third.result_id);
    assert_eq!(rig.paths("local", last.result_id), ["d.rs"]);
    thread::sleep(TWO_CHECKS);
    assert_eq!(git.reads().len(), 4);
}

#[test]
fn a_refresh_wins_over_a_check() {
    let git = scripted("a.rs");
    let mut rig = Rig::start(git.clone(), &["local"]);
    let first = rig.announced("local", |_| true);

    git.hold();
    git.change(file("old.rs"));
    wait_for("the read began", || git.reads().len() == 2);
    git.change(file("new.rs"));
    rig.refresh_panel("local");
    // The older read is withdrawn, and the one asked for begins once it has ended.
    wait_for("the refresh began", || git.reads().len() == 3);
    assert_eq!(git.cancelled(), 1);
    git.release();
    let second = rig.next_result("local", first.result_id);
    assert_eq!(rig.paths("local", second.result_id), ["new.rs"]);
    assert_eq!(git.reads().len(), 3);
}

#[test]
fn a_withdrawn_read_is_dropped() {
    let git = scripted("a.rs");
    let mut rig = Rig::start(git.clone(), &["local"]);
    let first = rig.announced("local", |_| true);

    git.hold();
    git.change(file("b.rs"));
    wait_for("the read began", || git.reads().len() == 2);
    // A setting that isn't the base: the read goes on.
    rig.write(
        "settings.json",
        r#"{"version":1,"settings":{"jira.project":"ABC"}}"#,
    );
    thread::sleep(Duration::from_secs(1));
    assert_eq!((git.cancelled(), git.reads().len()), (0, 2));

    // Another base while it reads.
    rig.write(
        "settings.json",
        r#"{"version":1,"settings":{"git.base":"release"}}"#,
    );
    wait_for("the old read was cancelled", || git.cancelled() == 1);
    git.release();
    let based = rig.announced("local", |found| {
        found
            .changes
            .as_ref()
            .is_some_and(|changes| changes.base == "release")
    });
    assert_ne!(based.result_id, first.result_id);
    // Another base, the same subject for comments.
    let (was, now) = (first.subject.as_ref(), based.subject.as_ref());
    assert_eq!(
        was.map(|s| s.label.as_str()),
        Some("local changes since origin/main (2222222)")
    );
    assert_eq!(
        now.map(|s| s.label.as_str()),
        Some("local changes since release (2222222)")
    );
    assert_eq!(was.map(|s| &s.id), now.map(|s| &s.id));
    assert_eq!(was.map(|s| s.id.len()), Some(16));
    assert_eq!(git.reads().last().unwrap().as_deref(), Some("release"));

    // The last client leaves while it reads.
    let reads = git.reads().len();
    git.hold();
    git.change(file("c.rs"));
    wait_for("the read began", || git.reads().len() == reads + 1);
    rig.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    wait_for("the read was cancelled", || git.cancelled() == 2);
    git.release();
    thread::sleep(TWO_CHECKS);
    assert_eq!(git.reads().len(), reads + 1);
    // Back again, the folder is found changed.
    let back = rig.next_result("local", based.result_id);
    assert_eq!(rig.paths("local", back.result_id), ["c.rs"]);

    // The panel goes while it reads.
    let reads = git.reads().len();
    git.hold();
    git.change(file("d.rs"));
    wait_for("the read began", || git.reads().len() == reads + 1);
    rig.server
        .store
        .remove_outside(&rig.server.space, "panels/local/panel.json");
    wait_for("the read was cancelled", || git.cancelled() == 3);
    git.release();
}

#[test]
fn later_pages_come_from_one_read() {
    let git = Arc::new(FakeLocalChanges::default());
    git.change(files("a", 2_500));
    let mut rig = Rig::start(git.clone(), &["local"]);
    let first = rig.announced("local", |_| true);
    assert_eq!(first.records, 1_000);
    let records = rig.records("local", first.result_id);
    assert_eq!(records.len(), 1_000);

    rig.load_more("local", "s1.1000");
    let two = rig.announced("local", |found| found.later_pages.len() == 1);
    assert_eq!(
        rig.paths("local", two.later_pages[0]).first().unwrap(),
        "a01000"
    );
    rig.load_more("local", "s1.2000");
    let three = rig.announced("local", |found| found.later_pages.len() == 2);
    assert_eq!(rig.paths("local", three.later_pages[1]).len(), 500);
    assert_eq!(git.reads().len(), 1);

    // The pages loaded again are the new read's.
    git.change(files("b", 2_500));
    let new = rig.announced("local", |found| {
        found.result_id != first.result_id && found.later_pages.len() == 2
    });
    assert_eq!(
        rig.paths("local", new.later_pages[1]).first().unwrap(),
        "b02000"
    );
    // Comments are still filed under it.
    assert!(new.subject.is_some());
    assert_eq!(git.reads().len(), 2);
}

#[test]
fn a_page_of_a_read_no_longer_kept_reads_again() {
    // Each panel's read is 11 MB, and the host keeps 48.
    let patch = "a".repeat(190 * 1024);
    let git = Arc::new(FakeLocalChanges::default());
    git.change(
        (0..60)
            .map(|n| changed_file(&format!("f{n:02}"), &patch))
            .collect(),
    );
    let ids = ["p1", "p2", "p3", "p4", "p5"];
    let mut rig = Rig::start(git.clone(), &ids);
    let mut firsts = Vec::new();
    for id in ids {
        firsts.push(rig.announced(id, |_| true));
    }
    let reads = git.reads().len();
    assert_eq!(reads, 5);

    // The oldest read, the first panel's, has gone.
    rig.load_more("p1", "s1.5");
    let entry = rig.entry("p1", |entry| {
        entry.error.is_some() || git.reads().len() > reads
    });
    if let Some(error) = entry.error {
        assert!(
            error.message.contains("The files have changed"),
            "{error:?}"
        );
    }
    wait_for("it was read again", || git.reads().len() == reads + 1);
    let again = rig.next_result("p1", firsts[0].result_id);
    assert_eq!(again.mark, ResultMark::Current);
}

#[test]
fn a_change_behind_a_waiting_later_page_is_read() {
    let git = Arc::new(FakeLocalChanges::default());
    git.change(files("a", 1_500));
    let mut rig = Rig::start(git.clone(), &["p1", "p2"]);
    let first = rig.announced("p1", |_| true);
    rig.announced("p2", |_| true);

    // The later page waits behind the other panel's read while the folder changes.
    git.hold();
    rig.refresh_panel("p2");
    wait_for("the read began", || git.reads().len() == 3);
    rig.load_more("p1", "s1.1000");
    git.change(files("b", 1_500));
    // Kept short: a slow read is waited for thirty times over before the next check.
    thread::sleep(Duration::from_millis(50));
    git.release();
    let new = rig.announced("p1", |found| {
        found.result_id != first.result_id && found.mark == ResultMark::Current
    });
    assert_eq!(rig.paths("p1", new.result_id).first().unwrap(), "b00000");
}

#[test]
fn a_failed_read_does_not_stay_when_its_client_returns() {
    let git = scripted("a.rs");
    let mut rig = Rig::start(git.clone(), &["local"]);
    let first = rig.announced("local", |_| true);

    git.fail_reads(Some(ChangesError::TookTooLong));
    rig.refresh_panel("local");
    rig.entry("local", |entry| entry.error.is_some());
    rig.client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    git.fail_reads(None);
    let reads = git.reads().len();
    thread::sleep(TWO_CHECKS);
    assert_eq!(git.reads().len(), reads);

    // The folder never changed.
    let back = rig.entry("local", |entry| {
        entry.error.is_none() && entry.state == PanelState::Validated
    });
    assert!(git.reads().len() > reads);
    assert_ne!(announcement(&back).unwrap().result_id, first.result_id);
}

#[test]
fn a_busy_folder_still_refreshes_every_page() {
    let git = Arc::new(FakeLocalChanges::default());
    git.change(files("a", 2_500));
    let mut rig = Rig::start(git.clone(), &["local"]);
    let mut shown = rig.announced("local", |_| true);
    rig.load_more("local", "s1.1000");
    rig.announced("local", |found| found.later_pages.len() == 1);
    rig.load_more("local", "s1.2000");
    rig.announced("local", |found| found.later_pages.len() == 2);

    for prefix in ["b", "c", "d"] {
        git.change(files(prefix, 2_500));
        shown = rig.announced("local", |found| {
            found.result_id != shown.result_id && found.later_pages.len() == 2
        });
        assert_eq!(
            rig.paths("local", shown.later_pages[1]).first().unwrap(),
            &format!("{prefix}02000")
        );
    }
}

/// Every shape of record the adapter makes passes the built-in diff kind's schema, and the
/// pointers its View binds are there.
#[test]
fn the_diff_view_binds_local_changes() {
    let registry = combined::core::RecordTypeRegistry::shipped().unwrap();
    let diff = combined::core::KindRegistry::with_built_ins()
        .unwrap()
        .resolve(&combined::model::KindId::parse("combine/diff").unwrap())
        .unwrap();
    let view = diff.view().unwrap();
    let item = view["item"].as_object().unwrap();
    let shape = |status, old_path: Option<&str>, binary, truncated, patch: &str| ChangedFile {
        path: "a".to_owned(),
        old_path: old_path.map(str::to_owned),
        status,
        binary,
        additions: 0,
        deletions: 0,
        patch: patch.to_owned(),
        truncated,
    };
    for record in [
        shape(
            ChangeStatus::Added,
            None,
            false,
            false,
            "@@ -0,0 +1 @@\n+a\n",
        ),
        shape(ChangeStatus::Modified, None, true, false, ""),
        shape(ChangeStatus::Deleted, None, false, true, ""),
        shape(ChangeStatus::Renamed, Some("b"), false, false, ""),
        shape(ChangeStatus::Copied, Some("b"), false, false, ""),
    ] {
        let record = serde_json::to_value(&record).unwrap();
        let envelope = json!({"type": "combine/diff@1", "records": [record]}).to_string();
        combined::core::check_result_records(
            registry.schema(combined::core::RecordType::Diff),
            "combine/diff@1",
            &envelope,
        )
        .unwrap();
        for (name, pointer) in item.iter().filter(|(name, _)| *name != "node") {
            let found = record.pointer(pointer.as_str().unwrap());
            // Reviewers' threads are a pull request's: a change in the folder never has any.
            if name == "threads" {
                assert_eq!(found, None, "{record}");
            } else {
                assert!(found.is_some() || name == "old_path", "{name} of {record}");
            }
        }
    }
}

/// A repository with one commit, its git run with a `HOME` of its own.
struct Repository {
    temp: ShortTempDir,
    git: PathBuf,
}

impl Repository {
    fn new() -> Repository {
        let temp = ShortTempDir::new();
        let git = default_programs()
            .into_iter()
            .find(|path| path.is_file())
            .expect("this test needs git");
        for folder in ["home", "data"] {
            fs::create_dir(temp.path().join(folder)).unwrap();
        }
        Repository { temp, git }
    }

    fn adapter(&self) -> GitLocalChanges {
        let mut config = GitConfig::new(
            self.temp.path().join("data"),
            Some(self.temp.path().join("home").into()),
        );
        config.environment = vec![("GIT_CONFIG_NOSYSTEM".into(), "1".into())];
        GitLocalChanges::new(config).unwrap()
    }

    fn run(&self, folder: &str, args: &[&str]) {
        let output = Command::new(&self.git)
            .current_dir(folder)
            .args(args)
            .env_clear()
            .env("HOME", self.temp.path().join("home"))
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

#[test]
fn a_saved_file_reaches_the_client() {
    let repository = Repository::new();
    // The panel is made once the space's folder is a repository.
    let mut rig = Rig::start(Arc::new(repository.adapter()), &[]);
    let folder = rig.server.space.0.clone();
    let path = PathBuf::from(&folder).join("f");
    repository.run(&folder, &["init", "-q", "-b", "main"]);
    fs::write(&path, "one\n").unwrap();
    repository.run(&folder, &["add", "f"]);
    repository.run(&folder, &["commit", "-q", "-m", "first"]);
    fs::write(&path, "one\ntwo\n").unwrap();
    rig.place(&["local"]);

    let first = rig.announced("local", |_| true);
    assert_eq!(first.changes.as_deref().unwrap().base, "main");
    let records = rig.records("local", first.result_id);
    assert!(
        records[0]["patch"].as_str().unwrap().contains("+two"),
        "{records:?}"
    );

    fs::write(&path, "one\nthree\n").unwrap();
    let second = rig.next_result("local", first.result_id);
    let records = rig.records("local", second.result_id);
    assert!(
        records[0]["patch"].as_str().unwrap().contains("+three"),
        "{records:?}"
    );
}

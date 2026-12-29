#![cfg(feature = "test-support")]
//! Local changes panels over the running server: with a scripted git, and once with the host's
//! git in a scratch repository with its own `HOME` and git settings.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ChangesReviews, ChooseWorktree, ClientMessage, ClosePanel, DaemonMessage, DetailModalView,
    ErrorCode, GetPanelResult, PanelRefreshProvenance, PanelState, PanelSummary, RequestId,
    RequestPage, RequestPanelRefresh, ResultAnnouncement, ResultMark, SendPanelRequest,
    UnwatchLayout, WorktreeReviews, REVIEWS_HANDLE, REVIEWS_HANDLE_PREFIX,
};
use combined::adapters::git::{default_programs, GitConfig, GitLocalChanges};
use combined::model::{parse_trust_file, ChangeStatus, ChangedFile, ChangesError, Scope};
use combined::ports::{HostTrust, LocalChanges};
use combined::testing::{
    changed_file, FakeLocalChanges, PanelServerConfig, ShortTempDir, WireClient,
};
use mcp_era::Era;
use mcp_support::{cwd_caller, McpWire};
use panel_support::{rewatch_panels, watch_panels, PanelRig, ANSWER_WAIT};
use plugin_support::{panel_json, World, SETTINGS};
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
            // Reviewers' threads and a link to the web are a pull request's: a change in the
            // folder never has any.
            if name == "threads" || name == "url" {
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

const VIEWS: &str = r#"{"version":1,"name":"reviewer","release":"1.0.0","panels":{
 "mine":{"title":"Mine","kind":"combine@1/branch-review","loader":"l.js"},
 "theirs":{"title":"Theirs","kind":"combine@1/branch-review","loader":"l.js"},
 "log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#;

fn review(path: &str) -> String {
    json!({"type": "combine/diff@1", "records": file(path)}).to_string()
}

/// A space with a watched local changes panel, `local`, and the view types installed.
fn reviewing(git: &Arc<FakeLocalChanges>) -> World {
    let mut world = World::reading(git.clone());
    world.trust.install(
        Scope::Host,
        &[("plugin.json", VIEWS), ("l.js", plugin_support::LOADER)],
    );
    world.watch();
    place(&mut world, "local");
    world
}

fn place(world: &mut World, id: &str) {
    let made = world.mcp.tool(
        "create_panel",
        json!({"plugin": "combine@1/changes", "id": id, "placement": "main"}),
    );
    assert!(!made.is_error, "{made:?}");
}

fn close(world: &mut World, id: &str) {
    let revision = plugin_support::entry(&world.rewatch().1, id).revision;
    let request = world.request();
    world.client.send(&ClientMessage::ClosePanel(ClosePanel {
        request,
        space: world.space.0.clone(),
        panel: id.to_owned(),
        revision,
    }));
}

fn set_reviews(world: &World, value: &str) {
    let settings = json!({"version": 1, "settings": {"git.reviews": value}});
    world.write(SETTINGS, &settings.to_string());
}

fn told(world: &World, until: impl Fn(&ChangesReviews) -> bool) -> ChangesReviews {
    told_on(&world.client, until)
}

fn told_on(client: &WireClient, until: impl Fn(&ChangesReviews) -> bool) -> ChangesReviews {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        match client.recv_within(left).expect("no changes_reviews") {
            DaemonMessage::ChangesReviews(told) if until(&told) => return *told,
            _ => {}
        }
    }
}

fn state_is(state: PanelState) -> impl Fn(&ChangesReviews) -> bool {
    move |told| told.view.as_ref().is_some_and(|view| view.state == state)
}

fn result_of(told: &ChangesReviews) -> Option<u64> {
    Some(told.view.as_ref()?.plugin.announcement.as_ref()?.result_id)
}

fn has_result(told: &ChangesReviews) -> bool {
    result_of(told).is_some()
}

fn gone(told: &ChangesReviews) -> bool {
    told.view.is_none() && told.error.is_none()
}

fn approve(world: &mut World) {
    told(world, state_is(PanelState::Untrusted));
    let manifest = world.wait_manifest(REVIEWS_HANDLE);
    // Only a View of the detail popup is approved for every space.
    assert!(!manifest.every_space);
    world
        .approve_with(REVIEWS_HANDLE, &manifest.manifest_hash)
        .unwrap();
}

/// Runs the `run`th load to a view of `path`, and returns what the client is then told.
fn answer(world: &World, run: usize, path: &str) -> ChangesReviews {
    assert!(world.engine.wait_for_runs(run + 1), "run {run}");
    world.finish(run, &review(path));
    told(world, has_result)
}

fn reviewed_paths(world: &mut World, told: &ChangesReviews) -> Vec<String> {
    paths_of(world, REVIEWS_HANDLE, result_of(told).unwrap())
}

fn paths_of(world: &mut World, handle: &str, result_id: u64) -> Vec<String> {
    let result = world.result(handle, result_id).unwrap();
    let value: Value = serde_json::from_str(result.result.as_str()).unwrap();
    value["records"]
        .as_array()
        .unwrap()
        .iter()
        .map(|record| record["path"].as_str().unwrap().to_owned())
        .collect()
}

/// A space whose view has run once, showing `a.rs`.
fn running() -> (Arc<FakeLocalChanges>, World, ChangesReviews) {
    let git = scripted("a.rs");
    let mut world = reviewing(&git);
    // The folder's branch, first known with this read, starts the view anew.
    entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    set_reviews(&world, "reviewer@1/mine");
    approve(&mut world);
    let shown = answer(&world, 0, "a.rs");
    (git, world, shown)
}

/// The entry of `id` as a fresh watch reads it, once `until` holds of it. A view's messages
/// may be waiting, which a first watch refuses.
fn entry_of(world: &mut World, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let found = plugin_support::entry(&world.rewatch().1, id).clone();
        if until(&found) {
            return found;
        }
        assert!(Instant::now() < deadline, "{id} never matched: {found:?}");
        thread::sleep(Duration::from_millis(20));
    }
}

fn no_more_runs(world: &World, runs: usize) {
    thread::sleep(plugin_support::QUIET);
    assert_eq!(world.engine.runs(), runs);
}

#[test]
fn unset_runs_nothing() {
    let git = scripted("a.rs");
    let world = reviewing(&git);
    wait_for("the changes were read", || !git.reads().is_empty());
    let pushed = world.next(&world.client, plugin_support::QUIET, |message| {
        matches!(message, DaemonMessage::ChangesReviews(_)).then_some(())
    });
    assert_eq!(pushed, None);
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn a_repo_setting_approves_nothing() {
    let git = scripted("a.rs");
    let world = reviewing(&git);
    set_reviews(&world, "reviewer@1/mine");
    let asked = told(&world, state_is(PanelState::Untrusted));
    assert_eq!(result_of(&asked), None);
    assert_eq!(asked.view.unwrap().panel, REVIEWS_HANDLE);
    no_more_runs(&world, 0);
    assert!(world.trust.recorded().is_empty());
}

#[test]
fn an_approved_view_runs_beside_the_changes() {
    let (_git, mut world, shown) = running();
    assert_eq!(reviewed_paths(&mut world, &shown), ["a.rs"]);
    let view = shown.view.unwrap();
    assert_eq!(view.title, "Reviews");
    assert_eq!(view.state, PanelState::Validated);

    // Each watch of the space is told again, one of the same space too.
    while world
        .next(&world.client, plugin_support::QUIET, |_| Some(()))
        .is_some()
    {}
    world.rewatch();
    assert!(has_result(&told(&world, |_| true)));
}

#[test]
fn refreshing_the_changes_refreshes_the_reviews() {
    let (git, mut world, first) = running();
    let reads = git.reads().len();
    world.refresh("local");
    assert!(world.engine.wait_for_runs(2), "an agent's refresh");
    wait_for("the changes were read again", || git.reads().len() > reads);
    world.finish(1, &review("b.rs"));
    let shown = told(&world, |told| {
        has_result(told) && result_of(told) != result_of(&first)
    });
    assert_eq!(reviewed_paths(&mut world, &shown), ["b.rs"]);

    let entry = entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    let drawn = announcement(&entry).unwrap();
    let request = world.request();
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
            request,
            space: world.space.0.clone(),
            panel: "local".to_owned(),
            result_id: Some(drawn.result_id),
            revision: None,
            target_generation: drawn.target_generation,
            provenance: PanelRefreshProvenance::Gesture,
        }));
    assert!(world.engine.wait_for_runs(3), "the app's Refresh");
}

#[test]
fn clearing_git_reviews_removes_the_view() {
    let (_git, mut world, shown) = running();
    set_reviews(&world, "");
    told(&world, gone);
    let asked = world.result(REVIEWS_HANDLE, result_of(&shown).unwrap());
    assert_eq!(asked.unwrap_err().code, ErrorCode::UnknownPanel);
    no_more_runs(&world, 1);
}

#[test]
fn closing_the_panel_stops_reviews() {
    let (_git, mut world, _) = running();
    close(&mut world, "local");
    told(&world, gone);
    no_more_runs(&world, 1);
}

const OTHER: &str = "/elsewhere/other";

fn choose(world: &mut World, panel: &str, path: Option<&str>) {
    let request = world.request();
    world
        .client
        .send(&ClientMessage::ChooseWorktree(ChooseWorktree {
            request,
            space: world.space.0.clone(),
            panel: panel.to_owned(),
            path: path.map(str::to_owned),
        }));
}

/// What `told` says of the worktree at `path`.
fn of<'a>(told: &'a ChangesReviews, path: &str) -> Option<&'a WorktreeReviews> {
    told.worktrees.iter().find(|one| one.worktree == path)
}

fn view_of<'a>(told: &'a ChangesReviews, path: &str) -> Option<&'a DetailModalView> {
    of(told, path)?.view.as_ref()
}

fn result_in(told: &ChangesReviews, path: &str) -> Option<u64> {
    let view = view_of(told, path)?;
    Some(view.plugin.announcement.as_ref()?.result_id)
}

/// Why the worktree at `path` has no view.
fn refused(told: &ChangesReviews, path: &str) -> Option<String> {
    let one = of(told, path).filter(|one| one.view.is_none())?;
    Some(one.error.as_ref()?.message.clone())
}

/// The folder the `run`th load's commands start in, once it arrived.
fn folder_of(world: &World, run: usize) -> Option<String> {
    assert!(world.engine.wait_for_runs(run + 1), "run {run}");
    let checkout = world.engine.run(run).request.checkout.unwrap();
    checkout.path().map(str::to_owned)
}

/// The paths of the shown reviews of the worktree at `path`.
fn paths_in(world: &mut World, told: &ChangesReviews, path: &str) -> Vec<String> {
    let handle = view_of(told, path).unwrap().panel.clone();
    paths_of(world, &handle, result_in(told, path).unwrap())
}

/// [`running`], with `local` showing the worktree at `OTHER`, whose reviews show `other.rs`. That
/// was run 1.
fn elsewhere() -> (Arc<FakeLocalChanges>, World, ChangesReviews) {
    let (git, mut world, _) = running();
    git.worktree_at(OTHER, file("changed.rs"));
    choose(&mut world, "local", Some(OTHER));
    assert_eq!(folder_of(&world, 1).as_deref(), Some(OTHER));
    world.finish(1, &review("other.rs"));
    let shown = told(&world, |told| result_in(told, OTHER).is_some());
    (git, world, shown)
}

#[test]
fn another_worktree_has_reviews_of_its_own() {
    let (_git, mut world, shown) = elsewhere();
    // The view of the space's folder went when nobody looked at it, and no approval was asked.
    assert!(gone(&shown));
    assert_eq!(folder_of(&world, 0), None);
    let branch = |told: &ChangesReviews| of(told, OTHER).unwrap().branch.clone();
    assert_eq!(branch(&shown).as_deref(), Some("work"));
    let view = view_of(&shown, OTHER).unwrap();
    assert_eq!(view.state, PanelState::Validated);
    assert!(view.panel.starts_with(REVIEWS_HANDLE_PREFIX));
    assert_ne!(view.panel, REVIEWS_HANDLE);
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["other.rs"]);

    // Closed, nobody looks at it.
    let handle = view.panel.clone();
    close(&mut world, "local");
    told(&world, |told| gone(told) && told.worktrees.is_empty());
    let asked = world.result(&handle, result_in(&shown, OTHER).unwrap());
    assert_eq!(asked.unwrap_err().code, ErrorCode::UnknownPanel);
    no_more_runs(&world, 2);
}

#[test]
fn the_folder_and_two_worktrees_have_reviews_side_by_side() {
    const THIRD: &str = "/elsewhere/third";
    let (git, mut world, first) = running();
    for path in [OTHER, THIRD] {
        git.worktree_at(path, file("changed.rs"));
    }
    for (id, path) in [("one", OTHER), ("two", THIRD), ("three", THIRD)] {
        place(&mut world, id);
        entry_of(&mut world, id, |entry| announcement(entry).is_some());
        choose(&mut world, id, Some(path));
    }
    // Two panels of one worktree share its view.
    assert!(world.engine.wait_for_runs(3));
    no_more_runs(&world, 3);
    let mut folders: Vec<_> = (1..3).map(|run| folder_of(&world, run).unwrap()).collect();
    for (run, folder) in folders.iter().enumerate() {
        world.finish(run + 1, &review(&format!("{}.rs", &folder[11..])));
    }
    let shown = told(&world, |told| {
        result_in(told, OTHER).is_some() && result_in(told, THIRD).is_some()
    });
    folders.sort();
    assert_eq!(folders, [OTHER, THIRD]);
    assert_eq!(result_of(&shown), result_of(&first));
    assert_eq!(reviewed_paths(&mut world, &shown), ["a.rs"]);
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["other.rs"]);
    assert_eq!(paths_in(&mut world, &shown, THIRD), ["third.rs"]);

    // One of the two closes: the other still looks at the worktree.
    close(&mut world, "two");
    no_more_runs(&world, 3);
    close(&mut world, "one");
    let left = told(&world, |told| of(told, OTHER).is_none());
    assert!(result_in(&left, THIRD).is_some() && has_result(&left));
}

#[test]
fn a_late_answer_is_never_another_worktrees() {
    let (git, mut world, _) = running();
    git.worktree_at(OTHER, file("changed.rs"));
    choose(&mut world, "local", Some(OTHER));
    assert_eq!(folder_of(&world, 1).as_deref(), Some(OTHER));
    // Back to the folder while the worktree's run is going; its answer comes after.
    choose(&mut world, "local", None);
    assert_eq!(folder_of(&world, 2), None);
    world.finish(1, &review("other.rs"));
    // The first read of the folder tells its branch, which starts the view anew.
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut finished = 2;
    let shown = loop {
        assert!(Instant::now() < deadline, "no reviews");
        while finished < world.engine.runs() {
            world.finish(finished, &review("own.rs"));
            finished += 1;
        }
        let shown = world.next(&world.client, Duration::from_millis(50), |message| {
            let DaemonMessage::ChangesReviews(told) = message else {
                return None;
            };
            assert_eq!(result_in(told, OTHER), None);
            has_result(told).then(|| (**told).clone())
        });
        if let Some(shown) = shown {
            break shown;
        }
    };
    assert!(shown.worktrees.is_empty());
    assert_eq!(reviewed_paths(&mut world, &shown), ["own.rs"]);
}

#[test]
fn a_branch_switch_in_a_worktree_drops_its_old_threads() {
    let (git, mut world, shown) = elsewhere();
    git.check_out(OTHER, Some("next"));
    assert_eq!(folder_of(&world, 2).as_deref(), Some(OTHER));
    // The new branch's view keeps the name, so an open approval sheet stays about it.
    let next = told(&world, |told| result_in(told, OTHER).is_none());
    let handle = |told: &ChangesReviews| view_of(told, OTHER).unwrap().panel.clone();
    assert_eq!(handle(&next), handle(&shown));
    world.finish(2, &review("next.rs"));
    let shown = told(&world, |told| result_in(told, OTHER).is_some());
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["next.rs"]);
}

#[test]
fn a_folder_without_a_branch_asks_for_no_reviews() {
    let (git, mut world, _) = elsewhere();
    git.check_out(OTHER, None);
    told(&world, |told| of(told, OTHER).is_none());
    no_more_runs(&world, 2);
    git.check_out("", None);
    choose(&mut world, "local", None);
    entry_of(&mut world, "local", |entry| {
        entry.plugin.as_ref().unwrap().worktree.is_none() && announcement(entry).is_some()
    });
    let runs = world.engine.runs();
    thread::sleep(plugin_support::QUIET);
    assert_eq!(world.engine.runs(), runs);
    git.check_out("", Some("work"));
    assert!(world.engine.wait_for_runs(runs + 1));
}

#[test]
fn a_removed_worktree_says_so_until_it_is_back() {
    let (git, mut world, _) = elsewhere();
    git.remove_worktree(OTHER);
    let told_gone = told(&world, |told| refused(told, OTHER).is_some());
    assert_eq!(
        refused(&told_gone, OTHER).unwrap(),
        "This worktree is gone, so there are no reviews to show."
    );
    no_more_runs(&world, 2);
    git.worktree_at(OTHER, file("changed.rs"));
    world.refresh("local");
    assert_eq!(folder_of(&world, 2).as_deref(), Some(OTHER));
    world.finish(2, &review("back.rs"));
    let shown = told(&world, |told| result_in(told, OTHER).is_some());
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["back.rs"]);
}

#[test]
fn a_space_has_reviews_of_at_most_four_other_worktrees() {
    let (git, mut world, _) = running();
    let path = |index: usize| format!("/elsewhere/tree-{index}");
    // The last by path comes first, and keeps its view.
    for (run, index) in [5, 1, 2, 3].into_iter().enumerate() {
        git.worktree_at(&path(index), file("changed.rs"));
        let id = format!("p{index}");
        place(&mut world, &id);
        entry_of(&mut world, &id, |entry| announcement(entry).is_some());
        choose(&mut world, &id, Some(&path(index)));
        assert_eq!(folder_of(&world, run + 1), Some(path(index)));
        world.finish(run + 1, &review("theirs.rs"));
    }
    git.worktree_at(&path(4), file("changed.rs"));
    choose(&mut world, "local", Some(&path(4)));
    let full = told(&world, |told| refused(told, &path(4)).is_some());
    let why = refused(&full, &path(4)).unwrap();
    assert!(
        why.starts_with("Reviews are shown for 4 other worktrees of a space at a time."),
        "{why}"
    );
    assert!([1, 2, 3, 5]
        .iter()
        .all(|index| view_of(&full, &path(*index)).is_some()));
    no_more_runs(&world, 5);
    close(&mut world, "p5");
    assert_eq!(folder_of(&world, 5), Some(path(4)));
}

#[test]
fn a_refresh_covers_the_worktrees_reviews() {
    let (_git, mut world, first) = elsewhere();
    world.refresh("local");
    assert_eq!(folder_of(&world, 2).as_deref(), Some(OTHER));
    world.finish(2, &review("again.rs"));
    let shown = told(&world, |told| {
        result_in(told, OTHER).is_some() && result_in(told, OTHER) != result_in(&first, OTHER)
    });
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["again.rs"]);
}

#[test]
fn one_approval_covers_every_worktree() {
    let git = scripted("a.rs");
    git.worktree_at(OTHER, file("changed.rs"));
    let mut world = reviewing(&git);
    entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    choose(&mut world, "local", Some(OTHER));
    set_reviews(&world, "reviewer@1/mine");
    let asked = told(&world, |told| {
        view_of(told, OTHER).is_some_and(|view| view.state == PanelState::Untrusted)
    });
    no_more_runs(&world, 0);
    // Approved for the worktree's view, it holds for that of the space's folder too.
    let handle = view_of(&asked, OTHER).unwrap().panel.clone();
    let manifest = world.wait_manifest(&handle);
    world
        .approve_with(&handle, &manifest.manifest_hash)
        .unwrap();
    assert_eq!(folder_of(&world, 0).as_deref(), Some(OTHER));
    choose(&mut world, "local", None);
    assert_eq!(folder_of(&world, 1), None);
    assert_eq!(
        world.wait_manifest(REVIEWS_HANDLE).manifest_hash,
        manifest.manifest_hash
    );
}

#[test]
fn a_space_in_a_subfolder_asks_in_that_folder_of_the_worktree() {
    let (git, mut world, _) = running();
    git.in_folder("app/web/");
    git.worktree_at(OTHER, file("changed.rs"));
    choose(&mut world, "local", Some(OTHER));
    assert_eq!(
        folder_of(&world, 1).as_deref(),
        Some("/elsewhere/other/app/web")
    );
}

#[test]
fn clearing_the_setting_ends_the_worktrees_reviews() {
    let (_git, world, _) = elsewhere();
    set_reviews(&world, "");
    told(&world, |told| gone(told) && told.worktrees.is_empty());
    no_more_runs(&world, 2);
}

#[test]
fn the_spaces_own_worktree_has_its_reviews_when_named() {
    let (_git, mut world, _) = running();
    let folder = world.space.0.clone();
    let made = world.mcp.tool(
        "create_panel",
        json!({"plugin": "combine@1/changes", "id": "named", "placement": "main", "params": {"worktree": folder}}),
    );
    assert!(!made.is_error, "{made:?}");
    entry_of(&mut world, "named", |entry| announcement(entry).is_some());
    close(&mut world, "local");
    no_more_runs(&world, 1);
    world.rewatch();
    told(&world, has_result);
}

#[test]
fn two_panels_share_one_read() {
    let (_git, mut world, _) = running();
    place(&mut world, "second");
    no_more_runs(&world, 1);
    close(&mut world, "local");
    no_more_runs(&world, 1);
    world.rewatch();
    told(&world, has_result);
    close(&mut world, "second");
    told(&world, gone);
}

#[test]
fn no_watcher_no_review_reads() {
    let (_git, mut world, _) = running();
    world
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    no_more_runs(&world, 1);
    world.rewatch();
    // Back again, the view is read at once.
    assert_eq!(result_of(&told(&world, |told| told.view.is_some())), None);
    let shown = answer(&world, 1, "b.rs");
    assert_eq!(reviewed_paths(&mut world, &shown), ["b.rs"]);
}

#[test]
fn a_space_left_empty_drops_reviews() {
    let (_git, mut world, _) = running();
    world.rig.control.exit(&world.term, Some(0));
    world
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    no_more_runs(&world, 1);
    let manifest = world.manifest(REVIEWS_HANDLE);
    assert!(manifest.is_err(), "{manifest:?}");
}

#[test]
fn a_second_window_keeps_the_view_running() {
    let (_git, mut world, shown) = running();
    let mut other = world.rig.client();
    watch_panels(&mut other, &world.space, 1);
    // A window that comes, or comes back, is told what the others were.
    assert_eq!(result_of(&told_on(&other, has_result)), result_of(&shown));
    world
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    no_more_runs(&world, 1);
    other.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    // The last watcher has left before anyone comes back.
    thread::sleep(plugin_support::QUIET);
    world.rewatch();
    assert!(world.engine.wait_for_runs(2));
}

#[test]
fn only_the_panels_watchers_are_told() {
    let (_git, world, shown) = running();
    let mut stranger = world.rig.client();
    let pushed = world.next(&stranger, plugin_support::QUIET, |message| {
        matches!(message, DaemonMessage::ChangesReviews(_)).then_some(())
    });
    assert_eq!(pushed, None);
    stranger.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(9),
        space: world.space.0.clone(),
        panel: REVIEWS_HANDLE.to_owned(),
        result_id: result_of(&shown).unwrap(),
    }));
    let answered = world.next(&stranger, ANSWER_WAIT, |message| match message {
        DaemonMessage::Error(error) if error.request == Some(RequestId(9)) => Some(error.code),
        _ => None,
    });
    assert_eq!(answered, Some(ErrorCode::InvalidRequest));
}

#[test]
fn an_open_request_about_the_panel_stays() {
    let (_git, mut world, _) = running();
    world
        .client
        .send(&ClientMessage::SendPanelRequest(SendPanelRequest {
            request: RequestId(7),
            space: world.space.0.clone(),
            panel: "local".to_owned(),
            text: "why this file?".to_owned(),
            terminal: None,
            reply_to: None,
            key: Some("1".repeat(32)),
            worktree: None,
        }));
    let threads = |world: &World| {
        world
            .next(&world.client, ANSWER_WAIT, |message| match message {
                DaemonMessage::PanelThread(push) if push.panel == "local" => Some(push.clone()),
                DaemonMessage::Error(error) => panic!("{error:?}"),
                _ => None,
            })
            .expect("the panel's thread")
    };
    let saved = threads(&world);
    set_reviews(&world, "");
    told(&world, gone);
    world.rewatch();
    assert_eq!(threads(&world), saved);
}

#[test]
fn the_views_name_is_not_a_panels() {
    let (_git, mut world, _) = running();
    let listed = world.mcp.tool("list_panels", json!({}));
    assert!(
        !listed.body.to_string().contains("@reviews"),
        "{:?}",
        listed.body
    );
    for (tool, args) in [
        ("refresh_panel", json!({"panel": REVIEWS_HANDLE})),
        ("remove_panel", json!({"panel": REVIEWS_HANDLE})),
        (
            "update_panel",
            json!({"panel": REVIEWS_HANDLE, "content": "mine"}),
        ),
        (
            "create_panel",
            json!({"id": REVIEWS_HANDLE, "renderer": "markdown", "content": "mine"}),
        ),
    ] {
        let refused = world.mcp.tool(tool, args);
        assert!(refused.is_error, "{tool}: {:?}", refused.body);
    }
    // The CLI and the app name a panel in these.
    world.client.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(11),
        space: world.space.0.clone(),
        panel: REVIEWS_HANDLE.to_owned(),
        cursor: "s1.0".to_owned(),
    }));
    let DaemonMessage::Error(refused) = world.answer(RequestId(11)) else {
        panic!("a page of the view was taken");
    };
    assert_eq!(refused.code, ErrorCode::InvalidRequest);

    // A folder of the user's can't have the name, and one called `@reviews` is only itself.
    world.write("panels/@reviews/branch/panel.json", PANEL);
    world.write("panels/@reviews/panel.json", &panel_json("reviewer@1/log"));
    world.watch_entry("@reviews", |entry| entry.state == PanelState::Untrusted);
    let listed = world.rewatch().1;
    assert!(listed.panels.iter().all(|panel| panel.id != REVIEWS_HANDLE));

    wait_for("the layout was written", || {
        world.rig.store.bytes(&world.space, "layout.json").is_some()
    });
    // A layout that names it shows no panel and changes nothing.
    let mut layout: Value =
        serde_json::from_slice(&world.rig.store.bytes(&world.space, "layout.json").unwrap())
            .unwrap();
    name_in_first_tile(&mut layout, REVIEWS_HANDLE);
    world.write("layout.json", &layout.to_string());
    let deadline = Instant::now() + ANSWER_WAIT;
    let panels = loop {
        let (placed, panels) = world.rewatch();
        if plugin_support::layout_names(&placed).contains(&REVIEWS_HANDLE.to_owned()) {
            break panels;
        }
        assert!(Instant::now() < deadline, "the layout was never read");
        thread::sleep(Duration::from_millis(20));
    };
    assert!(panels.panels.iter().all(|panel| panel.id != REVIEWS_HANDLE));
}

fn name_in_first_tile(node: &mut Value, name: &str) -> bool {
    if node["type"] == "tile" {
        node["panels"].as_array_mut().unwrap().push(json!(name));
        return true;
    }
    match node {
        Value::Object(fields) => fields
            .values_mut()
            .any(|child| name_in_first_tile(child, name)),
        Value::Array(items) => items
            .iter_mut()
            .any(|child| name_in_first_tile(child, name)),
        _ => false,
    }
}

#[test]
fn a_missing_view_is_its_own_error() {
    let git = scripted("a.rs");
    let mut world = reviewing(&git);
    set_reviews(&world, "nobody@1/mine");
    let missing = told(&world, state_is(PanelState::Failed));
    assert!(missing.view.unwrap().error.is_some());
    set_reviews(&world, "reviewer@1/log");
    told(&world, |told| {
        told.view.as_ref().is_some_and(|view| {
            view.error
                .as_ref()
                .is_some_and(|error| error.message.contains("can't fill Reviews"))
        })
    });
    set_reviews(&world, "not a type");
    let named = told(&world, |told| told.error.is_some());
    assert!(named.view.is_none() && named.branch.is_none());
    entry_of(&mut world, "local", |entry| {
        entry.state == PanelState::Validated && entry.error.is_none()
    });
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn a_failed_view_leaves_the_diff() {
    let git = scripted("a.rs");
    let mut world = reviewing(&git);
    set_reviews(&world, "reviewer@1/mine");
    approve(&mut world);
    assert!(world.engine.wait_for_runs(1));
    world.finish(0, "not json");
    told(&world, state_is(PanelState::Failed));
    let entry = entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    assert_eq!(entry.error, None);
    let diff = announcement(&entry).unwrap().result_id;
    assert!(world.result("local", diff).is_ok());
}

#[test]
fn a_branch_switch_drops_the_old_threads() {
    let git = scripted("a.rs");
    let mut world = reviewing(&git);
    set_reviews(&world, "reviewer@1/mine");
    approve(&mut world);
    assert!(world.engine.wait_for_runs(1));
    wait_for("the changes were read", || !git.reads().is_empty());
    git.switch("other");
    // The new branch's view loads while the old one's still runs.
    assert!(world.engine.wait_for_runs(2));
    world.finish(0, &review("old.rs"));
    let shown = answer(&world, 1, "new.rs");
    assert_eq!(reviewed_paths(&mut world, &shown), ["new.rs"]);
}

#[test]
fn a_view_waits_until_the_branch_is_known() {
    let git = scripted("a.rs");
    git.fail_reads(Some(ChangesError::TookTooLong));
    let mut world = reviewing(&git);
    set_reviews(&world, "reviewer@1/mine");
    let unread = told(&world, |told| told.error.is_some());
    assert_eq!(
        unread.error.unwrap().message,
        "The changes here can't be read, so the reviews aren't either."
    );
    assert!(unread.view.is_none() && unread.branch.is_none());
    // The folder can be read now, and names its branch for the first time.
    git.fail_reads(None);
    approve(&mut world);
    let shown = answer(&world, 0, "new.rs");
    assert_eq!(shown.branch.as_deref(), Some("work"));
    assert_eq!(reviewed_paths(&mut world, &shown), ["new.rs"]);
}

#[test]
fn a_worktree_that_is_not_let_in_any_more_ends_its_reviews() {
    for error in [
        ChangesError::NoFolderInWorktree("app".to_owned()),
        ChangesError::WorktreeElsewhere,
        ChangesError::WorktreeReplaced,
    ] {
        let (git, mut world, shown) = elsewhere();
        let handle = view_of(&shown, OTHER).unwrap().panel.clone();
        git.fail_reads(Some(error));
        world.refresh("local");
        let ended = told(&world, |told| refused(told, OTHER).is_some());
        assert!(refused(&ended, OTHER)
            .unwrap()
            .starts_with("The changes here can't be read"));
        let asked = world.result(&handle, result_in(&shown, OTHER).unwrap());
        assert_eq!(asked.unwrap_err().code, ErrorCode::UnknownPanel);
        let runs = world.engine.runs();
        no_more_runs(&world, runs);
        git.fail_reads(None);
        world.refresh("local");
        told(&world, |told| view_of(told, OTHER).is_some());
        assert!(world.engine.wait_for_runs(runs + 1));
    }
}

#[test]
fn a_read_that_only_failed_keeps_a_worktrees_reviews() {
    let (git, mut world, shown) = elsewhere();
    git.fail_reads(Some(ChangesError::TookTooLong));
    let reads = git.reads().len();
    world.refresh("local");
    wait_for("the changes were asked for", || git.reads().len() > reads);
    entry_of(&mut world, "local", |entry| entry.error.is_some());
    let still = told(&world, |told| of(told, OTHER).is_some());
    assert_eq!(result_in(&still, OTHER), result_in(&shown, OTHER));
}

#[test]
fn two_panels_of_a_worktree_are_told_which_branch_the_reviews_are_of() {
    let (git, mut world, _) = elsewhere();
    place(&mut world, "second");
    entry_of(&mut world, "second", |entry| announcement(entry).is_some());
    choose(&mut world, "second", Some(OTHER));
    entry_of(&mut world, "second", |entry| {
        entry.plugin.as_ref().unwrap().worktree.is_some() && announcement(entry).is_some()
    });
    git.check_out(OTHER, Some("next"));
    // Whichever panel reads the switch first, the view says `next`, and has only its own result.
    let mut finished = 2;
    let deadline = Instant::now() + ANSWER_WAIT;
    let shown = loop {
        assert!(Instant::now() < deadline, "no reviews");
        while finished < world.engine.runs() {
            let run = world.engine.run(finished).request.checkout.unwrap();
            world.finish(finished, &review(&format!("{}.rs", run.branch)));
            finished += 1;
        }
        let shown = world.next(&world.client, Duration::from_millis(50), |message| {
            let DaemonMessage::ChangesReviews(told) = message else {
                return None;
            };
            let there = of(told, OTHER)?;
            (there.branch.as_deref() == Some("next") && result_in(told, OTHER).is_some())
                .then(|| (**told).clone())
        });
        if let Some(shown) = shown {
            break shown;
        }
    };
    assert_eq!(paths_in(&mut world, &shown, OTHER), ["next.rs"]);
}

#[test]
fn another_view_never_shows_the_last_ones_result() {
    let git = scripted("a.rs");
    let mut world = reviewing(&git);
    set_reviews(&world, "reviewer@1/mine");
    approve(&mut world);
    assert!(world.engine.wait_for_runs(1));
    set_reviews(&world, "reviewer@1/theirs");
    approve(&mut world);
    assert!(world.engine.wait_for_runs(2));
    world.finish(0, &review("old.rs"));
    let shown = answer(&world, 1, "new.rs");
    assert_eq!(reviewed_paths(&mut world, &shown), ["new.rs"]);
}

#[test]
fn withdrawn_approval_asks_again() {
    let (_git, world, _) = running();
    let snapshot = world.trust.current();
    let mut file: Value = serde_json::from_str(&snapshot.file.encode()).unwrap();
    file["manifests"] = json!([]);
    let trust = parse_trust_file(file.to_string().as_bytes()).unwrap();
    world.trust.set(trust, (*snapshot.plugins).clone());
    let asked = told(&world, state_is(PanelState::Untrusted));
    assert_eq!(result_of(&asked), None);
}

#[test]
fn an_updated_plugin_needs_approval() {
    let (_git, world, _) = running();
    world.trust.install(
        Scope::Host,
        &[
            ("plugin.json", &VIEWS.replace("1.0.0", "1.1.0")),
            ("l.js", plugin_support::LOADER),
        ],
    );
    let asked = told(&world, state_is(PanelState::Untrusted));
    assert_eq!(result_of(&asked), None);
    no_more_runs(&world, 1);
}

#[test]
fn a_changes_panel_that_cant_run_reads_no_reviews() {
    let (_git, world, _) = running();
    let settings = json!({"version": 1, "settings": {
        "git.reviews": "reviewer@1/mine", "git.base": 1,
    }});
    world.write(SETTINGS, &settings.to_string());
    told(&world, gone);
    no_more_runs(&world, 1);
}

#[test]
fn another_base_keeps_the_reviews() {
    let (git, mut world, shown) = running();
    git.hold();
    let reads = git.reads().len();
    let settings = json!({"version": 1, "settings": {
        "git.reviews": "reviewer@1/mine", "git.base": "release",
    }});
    world.write(SETTINGS, &settings.to_string());
    wait_for("the changes are read again", || git.reads().len() > reads);
    // It stays while the panel has no result, and after.
    entry_of(&mut world, "local", |entry| announcement(entry).is_none());
    let during = told(&world, has_result);
    assert_eq!(result_of(&during), result_of(&shown));
    git.release();
    entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    let after = told(&world, has_result);
    assert_eq!(result_of(&after), result_of(&shown));
    no_more_runs(&world, 1);
}

#[test]
fn a_restart_brings_the_view_back_with_the_panel() {
    let (_git, mut world, _) = running();
    world.rig.restart();
    world.client = world.rig.client();
    watch_panels(&mut world.client, &world.space, 1);
    assert!(world.engine.wait_for_runs(2), "the view runs again");
    entry_of(&mut world, "local", |entry| announcement(entry).is_some());
    // The first read of the folder names the branch, which may have started another run.
    thread::sleep(plugin_support::QUIET);
    for run in 1..world.engine.runs() {
        world.finish(run, &review("a.rs"));
    }
    // Whatever was told before the rewatches is gone, so another one tells it again.
    world.rewatch();
    let shown = told(&world, has_result);
    assert_eq!(reviewed_paths(&mut world, &shown), ["a.rs"]);
}

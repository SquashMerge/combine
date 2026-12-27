#![cfg(feature = "test-support")]
//! The worktree menu of a local changes panel over the running server, with a scripted git: the
//! list, the counts, the choice, and what a panel shows once its worktree is gone or back.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    ChooseWorktree, ClientMessage, ClosePanel, CountWorktree, DaemonMessage, ErrorCode,
    GetPanelResult, ListWorktrees, PanelState, PanelSummary, RequestId, ResultAnnouncement,
    UnwatchLayout, WorktreeChosenResult, WorktreeCountResult, WorktreesResult,
};
use combined::model::{ChangedFile, ChangesError};
use combined::ports::StoreError;
use combined::testing::{changed_file, FakeLocalChanges, PanelServerConfig, WireClient};
use mcp_era::Era;
use mcp_support::{cwd_caller, McpWire};
use panel_support::{rewatch_panels, watch_panels, PanelRig, Stall, StallingStore, ANSWER_WAIT};
use serde_json::{json, Value};

const ONE: &str = "/w/one";
const TWO: &str = "/w/two";
/// Longer than the wait between two checks of a folder that answers at once.
const TWO_CHECKS: Duration = Duration::from_millis(4_500);

fn file(path: &str) -> Vec<ChangedFile> {
    vec![changed_file(path, "@@ -0,0 +1 @@\n+a\n")]
}

/// A repository with changes in the space's folder and in two other worktrees.
fn scripted() -> Arc<FakeLocalChanges> {
    let git = Arc::new(FakeLocalChanges::default());
    git.change(file("own.rs"));
    git.worktree_at(ONE, file("one.rs"));
    git.worktree_at(TWO, file("two.rs"));
    git
}

fn announcement(entry: &PanelSummary) -> Option<&ResultAnnouncement> {
    entry.plugin.as_ref()?.announcement.as_ref()
}

fn chosen(entry: &PanelSummary) -> Option<&str> {
    entry
        .plugin
        .as_ref()?
        .worktree
        .as_ref()
        .map(|name| name.as_str())
}

/// The worktree the panel's result is of, `None` while it has no result.
fn drawn(entry: &PanelSummary) -> Option<Option<&str>> {
    let changes = announcement(entry)?.changes.as_deref()?;
    Some(changes.worktree.as_deref())
}

fn wait_for(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + ANSWER_WAIT;
    while !done() {
        assert!(Instant::now() < deadline, "{what}");
        thread::sleep(Duration::from_millis(5));
    }
}

struct Window {
    client: WireClient,
    space: String,
    request: u64,
}

impl Window {
    fn open(server: &PanelRig) -> Window {
        let mut client = server.client();
        watch_panels(&mut client, &server.space, 1);
        Window {
            client,
            space: server.space.0.clone(),
            request: 1,
        }
    }

    fn next_request(&mut self) -> RequestId {
        self.request += 1;
        RequestId(self.request)
    }

    /// The first answer to `request`, or its error.
    fn answer(&mut self, request: RequestId) -> Result<DaemonMessage, (ErrorCode, String)> {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let message = self.client.recv_within(left).expect("no answer");
            let answers = match &message {
                DaemonMessage::Worktrees(answer) => answer.request,
                DaemonMessage::WorktreeCount(answer) => answer.request,
                DaemonMessage::WorktreeChosen(answer) => answer.request,
                DaemonMessage::PanelClosed(answer) => answer.request,
                DaemonMessage::PanelResult(answer) => answer.request,
                DaemonMessage::Error(error) => match error.request {
                    Some(at) if at == request => {
                        return Err((error.code, error.message.clone()));
                    }
                    _ => continue,
                },
                _ => continue,
            };
            if answers == request {
                return Ok(message);
            }
        }
    }

    fn list(&mut self) -> Vec<(String, bool)> {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::ListWorktrees(ListWorktrees {
                request,
                space: self.space.clone(),
            }));
        match self.answer(request) {
            Ok(DaemonMessage::Worktrees(answer)) => match answer.result {
                WorktreesResult::List { worktrees, .. } => worktrees
                    .into_iter()
                    .map(|worktree| (worktree.path, worktree.own))
                    .collect(),
                other => panic!("no list: {other:?}"),
            },
            other => panic!("no list: {other:?}"),
        }
    }

    fn choose(
        &mut self,
        panel: &str,
        path: Option<&str>,
    ) -> Result<WorktreeChosenResult, (ErrorCode, String)> {
        let request = self.ask_choice(panel, path);
        self.chosen(request)
    }

    fn ask_choice(&mut self, panel: &str, path: Option<&str>) -> RequestId {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::ChooseWorktree(ChooseWorktree {
                request,
                space: self.space.clone(),
                panel: panel.to_owned(),
                path: path.map(str::to_owned),
            }));
        request
    }

    fn chosen(&mut self, request: RequestId) -> Result<WorktreeChosenResult, (ErrorCode, String)> {
        match self.answer(request)? {
            DaemonMessage::WorktreeChosen(answer) => Ok(answer.result),
            other => panic!("no choice: {other:?}"),
        }
    }

    fn ask_count(&mut self, panel: &str, path: Option<&str>) -> RequestId {
        self.ask_look(panel, path, true)
    }

    fn ask_look(&mut self, panel: &str, path: Option<&str>, files: bool) -> RequestId {
        let request = self.next_request();
        self.client
            .send(&ClientMessage::CountWorktree(CountWorktree {
                request,
                space: self.space.clone(),
                panel: panel.to_owned(),
                path: path.map(str::to_owned),
                files,
            }));
        request
    }

    fn counted(&mut self, request: RequestId) -> WorktreeCountResult {
        match self.answer(request) {
            Ok(DaemonMessage::WorktreeCount(answer)) => answer.result,
            other => panic!("no count: {other:?}"),
        }
    }

    fn close(&mut self, panel: &str, revision: u64) {
        let request = self.next_request();
        self.client.send(&ClientMessage::ClosePanel(ClosePanel {
            request,
            space: self.space.clone(),
            panel: panel.to_owned(),
            revision,
        }));
        self.answer(request).unwrap();
    }
}

struct Rig {
    server: PanelRig,
    stall: Arc<StallingStore>,
    git: Arc<FakeLocalChanges>,
    window: Window,
}

impl Rig {
    /// A server over `git` with a watched space that shows the panels of `ids`.
    fn start(git: Arc<FakeLocalChanges>, ids: &[&str]) -> Rig {
        let (server, stall) = PanelRig::stalling_with(PanelServerConfig {
            local_changes: Some(git.clone()),
            ..PanelServerConfig::default()
        });
        server.spawn_terminal();
        let window = Window::open(&server);
        let rig = Rig {
            server,
            stall,
            git,
            window,
        };
        for id in ids {
            rig.create(id, json!({}));
        }
        rig
    }

    fn create(&self, id: &str, params: Value) {
        let mut agent = McpWire::open(&self.server, cwd_caller(&self.server), Era::Legacy);
        agent.wait_loaded();
        let made = agent.tool(
            "create_panel",
            json!({"plugin": "combine@1/changes", "id": id, "placement": "main", "params": params}),
        );
        assert!(!made.is_error, "{made:?}");
    }

    /// The entry of `id` as a fresh watch reads it, once `until` holds of it.
    fn entry(&mut self, id: &str, until: impl Fn(&PanelSummary) -> bool) -> PanelSummary {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let request = self.window.next_request().0;
            let (_, panels) = rewatch_panels(&mut self.window.client, &self.server.space, request);
            let found = panels.panels.into_iter().find(|panel| panel.id == id);
            if let Some(found) = found.as_ref().filter(|found| until(found)) {
                return found.clone();
            }
            assert!(Instant::now() < deadline, "{id} never matched: {found:?}");
            thread::sleep(Duration::from_millis(20));
        }
    }

    fn shows(&mut self, id: &str, worktree: Option<&str>) -> PanelSummary {
        self.entry(id, |entry| drawn(entry) == Some(worktree))
    }

    fn paths(&mut self, id: &str, entry: &PanelSummary) -> Vec<String> {
        let request = self.window.next_request();
        self.window
            .client
            .send(&ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: self.server.space.0.clone(),
                panel: id.to_owned(),
                result_id: announcement(entry).unwrap().result_id,
            }));
        let Ok(DaemonMessage::PanelResult(result)) = self.window.answer(request) else {
            panic!("no result");
        };
        let value: Value = serde_json::from_str(result.result.as_str()).unwrap();
        let records = value["records"].as_array().unwrap().iter();
        records
            .map(|record| record["path"].as_str().unwrap().to_owned())
            .collect()
    }

    /// Holds the next save of the panel's `panel.json` where it compares the file it replaces.
    fn hold_save(&self, id: &str) -> Stall {
        let path = format!("panels/{id}/panel.json");
        self.stall.stall(&self.server.space, &path)
    }

    fn panel_json(&self, id: &str) -> Value {
        let path = format!("panels/{id}/panel.json");
        let bytes = self.server.store.bytes(&self.server.space, &path);
        serde_json::from_slice(&bytes.expect("no panel.json")).unwrap()
    }
}

#[test]
fn a_panel_shows_the_worktree_chosen_for_it() {
    let mut rig = Rig::start(scripted(), &["local"]);
    let own = rig.shows("local", None);
    assert_eq!(rig.paths("local", &own), ["own.rs"]);
    assert_eq!(chosen(&own), None);

    let answer = rig.window.choose("local", Some(ONE));
    assert_eq!(answer, Ok(WorktreeChosenResult::Chosen));
    assert_eq!(rig.panel_json("local")["params"], json!({"worktree": ONE}));
    // Nothing of the folder it showed is left once the choice is made.
    let one = rig.entry("local", |entry| {
        assert_ne!(drawn(entry), Some(None), "the other folder is shown");
        drawn(entry).is_some()
    });
    assert_eq!((chosen(&one), drawn(&one)), (Some(ONE), Some(Some(ONE))));
    assert_eq!(rig.paths("local", &one), ["one.rs"]);

    // The comments of one are not the other's, and the label says which it is.
    let subject = |entry: &PanelSummary| announcement(entry).unwrap().subject.clone().unwrap();
    assert_ne!(subject(&own).id, subject(&one).id);
    assert_eq!(subject(&own).worktree, None);
    assert_eq!(subject(&one).worktree.as_deref(), Some(ONE));
    assert_eq!(
        subject(&one).label,
        "local changes in one since origin/main (2222222)"
    );

    // After a restart of the daemon it is still the choice.
    rig.server.restart();
    rig.window = Window::open(&rig.server);
    rig.shows("local", Some(ONE));

    // The space's folder again, by leaving the choice out, with the subject it had.
    let answer = rig.window.choose("local", None);
    assert_eq!(answer, Ok(WorktreeChosenResult::Chosen));
    let back = rig.shows("local", None);
    assert_eq!(subject(&back), subject(&own));
    let params = rig.panel_json("local")["params"].clone();
    assert!(params.is_null() || params == json!({}), "{params}");
    // Naming the space's own worktree is the same choice.
    let folder = rig.server.space.0.clone();
    rig.window.choose("local", Some(&folder)).unwrap();
    assert_eq!(chosen(&rig.shows("local", None)), None);
}

#[test]
fn an_agent_shows_its_own_worktree() {
    let mut rig = Rig::start(scripted(), &[]);
    rig.create("mine", json!({"worktree": TWO}));
    let entry = rig.shows("mine", Some(TWO));
    assert_eq!(rig.paths("mine", &entry), ["two.rs"]);
    for params in [
        json!({"worktree": "relative/path"}),
        json!({"worktree": ""}),
        json!({"worktree": format!("/{}", "x".repeat(1_024))}),
        json!({"worktree": "/a\nb"}),
        json!({"worktree": 7}),
        json!({"folder": "/w/one"}),
    ] {
        let mut agent = McpWire::open(&rig.server, cwd_caller(&rig.server), Era::Legacy);
        agent.wait_loaded();
        let made = agent.tool(
            "create_panel",
            json!({"plugin": "combine@1/changes", "params": params}),
        );
        assert!(made.is_error, "{params}: {made:?}");
        assert_eq!(made.body["error"]["field"], "params", "{made:?}");
    }
    assert!(rig
        .git
        .read_in()
        .iter()
        .all(|at| at.as_deref() == Some(TWO)));
}

#[test]
fn two_panels_show_different_worktrees() {
    let mut rig = Rig::start(scripted(), &["a", "b"]);
    rig.window.choose("a", Some(ONE)).unwrap();
    rig.window.choose("b", Some(TWO)).unwrap();
    let a = rig.shows("a", Some(ONE));
    let b = rig.shows("b", Some(TWO));
    assert_eq!(rig.paths("a", &a), ["one.rs"]);
    assert_eq!(rig.paths("b", &b), ["two.rs"]);
    // A change in one is read there, live.
    rig.git.worktree_at(ONE, file("later.rs"));
    let before = announcement(&a).unwrap().result_id;
    let later = rig.entry("a", |entry| {
        announcement(entry).is_some_and(|found| found.result_id != before)
    });
    assert_eq!(rig.paths("a", &later), ["later.rs"]);
    // One panel's choice leaves the other's.
    rig.window.choose("a", None).unwrap();
    rig.shows("a", None);
    assert_eq!(chosen(&rig.shows("b", Some(TWO))), Some(TWO));
}

#[test]
fn only_the_shown_worktree_is_looked_at() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    rig.window.choose("local", Some(ONE)).unwrap();
    let entry = rig.shows("local", Some(ONE));
    let reads = rig.git.read_in().len();
    let checks = rig.git.checks();
    wait_for("it is checked", || rig.git.checks() > checks);
    assert_eq!(rig.git.read_in().len(), reads);
    // With the panel closed nothing is.
    rig.window.close("local", entry.revision);
    thread::sleep(Duration::from_millis(200));
    let checks = rig.git.checks();
    thread::sleep(TWO_CHECKS);
    assert_eq!(rig.git.checks(), checks);
}

#[test]
fn another_window_follows_the_choice() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    let mut other = Window::open(&rig.server);
    assert_eq!(
        rig.window.choose("local", Some(ONE)),
        Ok(WorktreeChosenResult::Chosen)
    );
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = other.client.recv_within(left).expect("never told");
        let DaemonMessage::Panels(listed) = message else {
            continue;
        };
        let entry = listed.panels.iter().find(|entry| entry.id == "local");
        let Some(entry) = entry else { continue };
        if chosen(entry) == Some(ONE) && drawn(entry) == Some(Some(ONE)) {
            break;
        }
    }
    // Both choose: the last one stands, for both.
    other.choose("local", Some(TWO)).unwrap();
    rig.window.choose("local", Some(ONE)).unwrap();
    let entry = rig.shows("local", Some(ONE));
    assert_eq!(chosen(&entry), Some(ONE));
    // One leaving takes nothing from the other.
    drop(other);
    rig.git.worktree_at(ONE, file("later.rs"));
    let before = announcement(&entry).unwrap().result_id;
    rig.entry("local", |entry| {
        announcement(entry).is_some_and(|found| found.result_id != before)
    });
}

#[test]
fn a_panel_whose_worktree_is_gone_keeps_its_choice() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.window.choose("local", Some(ONE)).unwrap();
    let shown = rig.shows("local", Some(ONE));
    rig.git.remove_worktree(ONE);
    let gone = rig.entry("local", |entry| entry.error.is_some());
    let error = gone.error.as_ref().unwrap();
    assert_eq!(error.message, "This worktree is gone. Choose another one.");
    assert_eq!(chosen(&gone), Some(ONE));
    // Its last changes may stay, and never another folder's.
    assert_ne!(drawn(&gone), Some(None));
    // It can't be chosen, and the list is without it.
    let folder = rig.server.space.0.clone();
    assert_eq!(rig.window.list(), [(folder, true), (TWO.to_owned(), false)]);
    let answer = rig.window.choose("local", Some(ONE)).unwrap();
    let WorktreeChosenResult::Problem { code, message } = answer else {
        panic!("chosen");
    };
    assert_eq!(
        (code.as_str(), message.as_str()),
        ("changes_failed", error.message.as_str())
    );

    // A client that comes now is told the same, and one made again is read by itself.
    rig.server.restart();
    rig.window = Window::open(&rig.server);
    let fresh = rig.entry("local", |entry| entry.state == PanelState::Failed);
    assert_eq!((chosen(&fresh), drawn(&fresh)), (Some(ONE), None));
    rig.git.worktree_at(ONE, file("again.rs"));
    let back = rig.entry("local", |entry| {
        entry.error.is_none() && drawn(entry) == Some(Some(ONE))
    });
    assert_eq!(rig.paths("local", &back), ["again.rs"]);
    assert_ne!(announcement(&back).unwrap().result_id, 0);
    drop(shown);
}

#[test]
fn a_choice_git_does_not_list_changes_nothing() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.window.choose("local", Some(ONE)).unwrap();
    let before = rig.shows("local", Some(ONE));
    let answer = rig.window.choose("local", Some("/etc")).unwrap();
    assert!(matches!(answer, WorktreeChosenResult::Problem { .. }));
    let after = rig.shows("local", Some(ONE));
    assert_eq!(after.revision, before.revision);
    assert_eq!(rig.panel_json("local")["params"], json!({"worktree": ONE}));

    let refused = rig.window.choose("nothing", Some(TWO)).unwrap_err();
    assert_eq!(refused.0, ErrorCode::UnknownPanel);
    // A panel of another kind.
    let mut agent = McpWire::open(&rig.server, cwd_caller(&rig.server), Era::Legacy);
    agent.wait_loaded();
    let made = agent.tool(
        "create_panel",
        json!({"renderer": "markdown", "content": "a", "id": "note"}),
    );
    assert!(!made.is_error, "{made:?}");
    for path in [None, Some(ONE)] {
        let refused = rig.window.choose("note", path).unwrap_err();
        assert_eq!(refused.0, ErrorCode::InvalidRequest);
    }
}

#[test]
fn a_worktree_made_while_the_menu_is_open_is_in_the_next_list() {
    let mut rig = Rig::start(scripted(), &["local"]);
    let folder = rig.server.space.0.clone();
    let listed = [
        (folder, true),
        (ONE.to_owned(), false),
        (TWO.to_owned(), false),
    ];
    assert_eq!(rig.window.list(), listed);
    rig.git.worktree_at("/w/zero", file("z.rs"));
    let mut after = listed.to_vec();
    after.push(("/w/zero".to_owned(), false));
    assert_eq!(rig.window.list(), after);
    // A git that fails says why.
    rig.git.fail(ChangesError::TookTooLong);
    let request = rig.window.next_request();
    let space = rig.window.space.clone();
    rig.window
        .client
        .send(&ClientMessage::ListWorktrees(ListWorktrees {
            request,
            space,
        }));
    let Ok(DaemonMessage::Worktrees(answer)) = rig.window.answer(request) else {
        panic!("no answer");
    };
    assert_eq!(
        answer.result,
        WorktreesResult::Problem {
            code: "changes_failed".to_owned(),
            message: "Git took too long.".to_owned()
        }
    );
}

#[test]
fn a_running_count_makes_way_for_a_read() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    rig.git.hold_counts(true);
    let count = rig.window.ask_count("local", Some(TWO));
    wait_for("the count began", || rig.git.counts().len() == 1);
    // The choice goes ahead of it, and so does the read it leads to.
    rig.window.choose("local", Some(ONE)).unwrap();
    rig.shows("local", Some(ONE));
    wait_for("the count began again", || rig.git.counts().len() >= 2);
    rig.git.hold_counts(false);
    assert_eq!(
        rig.window.counted(count),
        WorktreeCountResult::Count {
            files: Some(1),
            changed_ms: Some(7)
        }
    );
    assert!(rig.git.counts().iter().all(|path| path == TWO));
}

#[test]
fn a_panel_has_one_count_at_a_time() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    rig.git.hold_counts(true);
    let first = rig.window.ask_count("local", Some(ONE));
    wait_for("the count began", || rig.git.counts().len() == 1);
    let second = rig.window.ask_count("local", Some(TWO));
    assert_eq!(rig.window.counted(first), WorktreeCountResult::Stopped);
    wait_for("the next began", || rig.git.counts().last().unwrap() == TWO);
    let stop = rig.window.ask_count("local", None);
    assert_eq!(rig.window.counted(second), WorktreeCountResult::Stopped);
    assert_eq!(rig.window.counted(stop), WorktreeCountResult::Stopped);
    rig.git.hold_counts(false);
    // One of a worktree that is gone says so.
    rig.git.remove_worktree(ONE);
    let gone = rig.window.ask_count("local", Some(ONE));
    assert_eq!(
        rig.window.counted(gone),
        WorktreeCountResult::Problem {
            code: "changes_failed".to_owned(),
            message: "This worktree is gone. Choose another one.".to_owned()
        }
    );
}

#[test]
fn a_lost_connection_or_a_closed_panel_ends_its_count() {
    let mut rig = Rig::start(scripted(), &["local", "other"]);
    rig.shows("local", None);
    let entry = rig.shows("other", None);
    rig.git.hold_counts(true);
    let mut leaving = Window::open(&rig.server);
    leaving.ask_count("local", Some(ONE));
    wait_for("the count began", || rig.git.counts().len() == 1);
    drop(leaving);
    // The lane is free again: another window's count runs.
    let count = rig.window.ask_count("other", Some(TWO));
    wait_for("the next began", || rig.git.counts().last().unwrap() == TWO);
    rig.window.request += 1;
    let request = RequestId(rig.window.request);
    rig.window
        .client
        .send(&ClientMessage::ClosePanel(ClosePanel {
            request,
            space: rig.window.space.clone(),
            panel: "other".to_owned(),
            revision: entry.revision,
        }));
    let refused = rig.window.answer(count).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidRequest, "{refused:?}");
    rig.git.hold_counts(false);
    let last = rig.window.ask_count("local", Some(TWO));
    assert!(matches!(
        rig.window.counted(last),
        WorktreeCountResult::Count { files: Some(1), .. }
    ));
}

#[test]
fn counts_and_calls_have_limits() {
    let ids = ["a", "b", "c", "d", "e"];
    let mut rig = Rig::start(scripted(), &ids);
    for id in ids {
        rig.shows(id, None);
    }
    rig.git.hold_counts(true);
    for id in &ids[..4] {
        rig.window.ask_count(id, Some(ONE));
    }
    let fifth = rig.window.ask_count("e", Some(ONE));
    let refused = rig.window.answer(fifth).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidRequest, "{refused:?}");
    rig.git.hold_counts(false);
}

#[test]
fn a_worktree_can_not_be_asked_for_from_another_space() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.window.space = "/somewhere/else".to_owned();
    let refused = rig.window.choose("local", Some(ONE)).unwrap_err();
    assert_eq!(refused.0, ErrorCode::UnknownSpace, "{refused:?}");
}

#[test]
fn a_worktree_is_called_what_git_calls_it() {
    const LINK: &str = "/link/one";
    let git = scripted();
    git.name(LINK, ONE);
    let mut rig = Rig::start(git, &[]);
    let folder = rig.server.space.0.clone();
    rig.git.name("/link/own", &folder);
    rig.create("linked", json!({"worktree": LINK}));
    let entry = rig.shows("linked", Some(ONE));
    assert_eq!(chosen(&entry), Some(ONE));
    // The file says what its author wrote.
    let params = json!({"worktree": LINK});
    assert_eq!(rig.panel_json("linked")["params"], params);
    // A choice is written as git has it.
    rig.window.choose("linked", None).unwrap();
    rig.window.choose("linked", Some(LINK)).unwrap();
    let params = json!({"worktree": ONE});
    assert_eq!(rig.panel_json("linked")["params"], params);

    // The space's own worktree, whatever its name, is no choice.
    for (id, name) in [("named", folder.as_str()), ("by-link", "/link/own")] {
        rig.create(id, json!({ "worktree": name }));
        let entry = rig.shows(id, None);
        assert_eq!(chosen(&entry), None, "{id}");
        assert_eq!(rig.paths(id, &entry), ["own.rs"]);
    }
}

#[test]
fn a_choice_is_answered_once_it_is_in_the_file() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    let space = rig.server.space.clone();
    let failed = StoreError::Unavailable("no room".to_owned());
    rig.server.store.fail_writes(&space, Some(failed));
    let answer = rig.window.choose("local", Some(ONE)).unwrap();
    let WorktreeChosenResult::Problem { message, .. } = answer else {
        panic!("chosen, and not written");
    };
    assert!(message.contains("Couldn't save"), "{message}");
    assert_eq!(rig.panel_json("local")["params"], Value::Null);
    rig.server.store.fail_writes(&space, None);
    let answer = rig.window.choose("local", Some(TWO));
    assert_eq!(answer, Ok(WorktreeChosenResult::Chosen));

    // Someone else's edit of the file goes before the choice. The read that is held can also be
    // one the daemon still owes to an earlier write: then the edit is taken in, and the choice is
    // made on top of it.
    for turn in 0.. {
        assert!(turn < 20, "the edit was taken in each time");
        let title = format!("Mine {turn}");
        let mut edited = rig.panel_json("local");
        edited["title"] = title.clone().into();
        edited["params"] = json!({"worktree": TWO});
        let held = rig.hold_save("local");
        let request = rig.window.ask_choice("local", Some(ONE));
        wait_for("the save began", || rig.stall.entered());
        let path = "panels/local/panel.json";
        let bytes = serde_json::to_vec(&edited).unwrap();
        rig.server.store.write_quiet(&space, path, bytes);
        held.release();
        let answer = rig.window.chosen(request).unwrap();
        let kept = rig.panel_json("local");
        assert_eq!(kept["title"], title.as_str());
        match answer {
            WorktreeChosenResult::Chosen => {
                assert_eq!(kept["params"]["worktree"], ONE, "turn {turn}");
                // A choice of what the panel shows already saves nothing.
                let back = rig.window.choose("local", Some(TWO));
                assert_eq!(back, Ok(WorktreeChosenResult::Chosen));
            }
            WorktreeChosenResult::Problem { message, .. } => {
                assert!(message.contains("changed elsewhere"), "{message}");
                assert_eq!(kept["params"]["worktree"], TWO);
                break;
            }
        }
    }
    assert_eq!(chosen(&rig.shows("local", Some(TWO))), Some(TWO));
}

#[test]
fn a_choice_that_waited_is_dropped_when_its_window_leaves() {
    let mut rig = Rig::start(scripted(), &["local", "other"]);
    rig.shows("local", None);
    rig.shows("other", None);
    let space = rig.server.space.0.clone();
    let mut leaving = Window::open(&rig.server);
    let held = rig.hold_save("other");
    let busy = rig.window.ask_choice("other", Some(TWO));
    wait_for("the save began", || rig.stall.entered());
    // Eight wait for the file, and one more is refused.
    let waiting: Vec<_> = (0..8).map(|_| leaving.ask_choice("local", None)).collect();
    let ninth = leaving.ask_choice("local", Some(ONE));
    let refused = leaving.chosen(ninth).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidRequest);
    assert!(refused.1.contains("the limit is 8"), "{refused:?}");
    let late = rig.window.ask_choice("local", Some(ONE));
    let list = rig.window.next_request();
    rig.window
        .client
        .send(&ClientMessage::ListWorktrees(ListWorktrees {
            request: list,
            space,
        }));
    // Git has answered both, so the choice waits for the file alone.
    rig.window.answer(list).unwrap();
    rig.window
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    let refused = rig.window.choose("local", None).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidRequest, "{refused:?}");
    held.release();
    rig.window.chosen(busy).unwrap();
    let refused = rig.window.chosen(late).unwrap_err();
    assert_eq!(refused.0, ErrorCode::InvalidRequest, "{refused:?}");
    for request in waiting {
        assert_eq!(leaving.chosen(request), Ok(WorktreeChosenResult::Chosen));
    }
    assert_eq!(rig.panel_json("local")["params"], Value::Null);
}

#[test]
fn the_next_list_has_the_times_that_were_found() {
    let mut rig = Rig::start(scripted(), &["local"]);
    rig.shows("local", None);
    let folder = rig.server.space.0.clone();
    let order = |list: Vec<(String, bool)>| {
        let paths = list.into_iter().map(|(path, _)| path);
        paths.collect::<Vec<_>>()
    };
    let known = [folder.clone(), ONE.to_owned(), TWO.to_owned()];
    assert_eq!(order(rig.window.list()), known);
    rig.git.changed_at(TWO, 900);
    let look = rig.window.ask_look("local", Some(TWO), false);
    assert_eq!(
        rig.window.counted(look),
        WorktreeCountResult::Count {
            files: None,
            changed_ms: Some(900)
        }
    );
    let known = [folder, TWO.to_owned(), ONE.to_owned()];
    // Every window's.
    assert_eq!(order(Window::open(&rig.server).list()), known);
}

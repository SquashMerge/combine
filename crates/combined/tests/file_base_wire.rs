#![cfg(feature = "test-support")]
//! `get_file_base` over the running server: with a scripted git, and once with the host's git in
//! a scratch repository with its own `HOME` and git settings.

mod daemon_support;
mod git_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    BasePart, ClientMessage, ClosePanel, DaemonMessage, ErrorCode, FileBase, FileBaseResult,
    GetFileBase, McpOpen, RequestId, TermId, WatchLayout,
};
use combined::core::{PanelCreate, WATCH_GRACE};
use combined::model::{ChangesError, FollowedPath, PanelBody, SpaceId, TermGroup};
use combined::ports::{BaseProblem, BaseVersion, LocalChanges};
use combined::rpc::ServeOptions;
use combined::testing::{
    changed_file, BaseAsk, FakeLocalChanges, FakeMonotonic, PanelServerConfig, WireClient,
};
use daemon_support::wait_until;
use git_support::Scratch;
use mcp_era::Era;
use mcp_support::{cwd_caller, McpWire};
use panel_support::{
    markdown, named, rewatch_panels, watch_panels, PanelRig, StallingStore, StoreOp, ANSWER_WAIT,
};
use serde_json::json;

const PLAN: &str = "docs/plan.md";
/// Long enough for an answer that shouldn't come.
const QUIET: Duration = Duration::from_millis(500);

type Answer = Result<FileBase, (ErrorCode, String)>;

struct Rig {
    server: PanelRig,
    /// What lists the space.
    terminal: TermId,
    client: WireClient,
    request: u64,
}

fn file_panel(id: &str) -> PanelCreate {
    let body = PanelBody::File(FollowedPath::parse(PLAN).unwrap());
    named(
        id,
        PanelCreate {
            body,
            ..markdown("")
        },
    )
}

fn text(blob: &str, text: &str) -> BaseVersion {
    BaseVersion::Text {
        blob: blob.to_owned(),
        text: text.to_owned(),
    }
}

/// The refusal of a request that is about nothing.
fn invalid(why: &str) -> Answer {
    Err((ErrorCode::InvalidRequest, why.to_owned()))
}

impl Rig {
    /// A server with `git` whose panel `plan` shows `docs/plan.md`, and a client that watches
    /// the space.
    fn start(git: Arc<dyn LocalChanges>) -> Rig {
        Rig::on(PanelRig::with_config(PanelServerConfig {
            local_changes: Some(git),
            ..PanelServerConfig::default()
        }))
    }

    fn on(server: PanelRig) -> Rig {
        let terminal = server.spawn_terminal();
        let plan = PathBuf::from(&server.space.0).join(PLAN);
        fs::create_dir_all(plan.parent().unwrap()).unwrap();
        fs::write(plan, "now\n").unwrap();
        server.create_when_loaded(file_panel("plan")).unwrap();
        let mut client = server.client();
        watch_panels(&mut client, &server.space, 1);
        Rig {
            server,
            terminal,
            client,
            request: 1,
        }
    }

    fn send(&mut self, panel: &str, known: Option<&str>, from: Option<(&str, u32)>) -> u64 {
        self.request += 1;
        self.client.send(&ClientMessage::GetFileBase(GetFileBase {
            request: RequestId(self.request),
            space: self.server.space.0.clone(),
            panel: panel.to_owned(),
            known: known.map(str::to_owned),
            from: from.map(|(blob, offset)| BasePart {
                blob: blob.to_owned(),
                offset,
            }),
        }));
        self.request
    }

    fn answer(&self, request: u64) -> Answer {
        self.answer_within(request, ANSWER_WAIT)
            .expect("no answer to the request")
    }

    fn answer_within(&self, request: u64, wait: Duration) -> Option<Answer> {
        let request = RequestId(request);
        loop {
            match self.client.recv_within(wait)? {
                DaemonMessage::FileBase(found) if found.request == request => {
                    return Some(Ok(found))
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    return Some(Err((error.code, error.message)))
                }
                _ => {}
            }
        }
    }

    fn ask(&mut self, known: Option<&str>, from: Option<(&str, u32)>) -> Answer {
        let request = self.send("plan", known, from);
        self.answer(request)
    }

    fn result(&mut self, known: Option<&str>) -> FileBaseResult {
        self.ask(known, None).unwrap().result
    }

    fn compare_with(&mut self, base: &str) {
        self.server
            .store
            .write_outside(&self.server.space, SETTINGS, comparing(base));
    }

    /// A new client watches the space, once its panel is served.
    fn come_back(&mut self) {
        self.client = self.server.client();
        assert!(wait_until(ANSWER_WAIT, || {
            let (_, panels) = watch_panels(&mut self.client, &self.server.space, 1);
            panels.error.is_none() && panels.panels.iter().any(|panel| panel.id == "plan")
        }));
    }
}

const SETTINGS: &str = "settings.json";

fn comparing(base: &str) -> Vec<u8> {
    let settings = json!({"version": 1, "settings": {"git.base": base}});
    settings.to_string().into_bytes()
}

/// A rig whose store can hold a read of the settings.
fn stalling(git: &Arc<FakeLocalChanges>, config: PanelServerConfig) -> (Rig, Arc<StallingStore>) {
    let (server, stall) = PanelRig::stalling_with(PanelServerConfig {
        local_changes: Some(git.clone()),
        ..config
    });
    (Rig::on(server), stall)
}

fn scripted(version: BaseVersion) -> Arc<FakeLocalChanges> {
    let git = Arc::new(FakeLocalChanges::default());
    git.in_base(version);
    git
}

fn asked(base: Option<&str>, known: Option<&str>) -> BaseAsk {
    BaseAsk {
        path: PLAN.to_owned(),
        base: base.map(str::to_owned),
        known: known.map(str::to_owned),
    }
}

#[test]
fn the_answer_is_the_text_unless_the_client_has_it() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    let first = rig.ask(None, None).unwrap();
    assert_eq!(first.base.as_deref(), Some("origin/main"));
    assert_eq!(first.commit, Some("2".repeat(40)));
    let whole = |blob: &str, part: &str| FileBaseResult::Text {
        blob: blob.to_owned(),
        part: part.to_owned(),
        next: None,
    };
    assert_eq!(first.result, whole("1a", "old\n"));
    assert_eq!(rig.result(Some("1a")), FileBaseResult::Same);
    assert_eq!(rig.result(Some("0f")), whole("1a", "old\n"));
    // A commit moves the base.
    git.in_base(text("2b", ""));
    assert_eq!(rig.result(Some("1a")), whole("2b", ""));
    git.in_base(BaseVersion::Absent);
    assert_eq!(rig.result(Some("2b")), FileBaseResult::Absent);
    git.in_base(BaseVersion::Refused(BaseProblem::Link));
    let problem = |code: &str, message: &str| FileBaseResult::Problem {
        code: code.to_owned(),
        message: message.to_owned(),
    };
    assert_eq!(
        rig.result(None),
        problem(
            "base_link",
            "The version in origin/main can't be shown: it was a link."
        )
    );
    assert_eq!(
        git.asks()[..2],
        [asked(None, None), asked(None, Some("1a"))]
    );

    git.fail(ChangesError::NoRepository);
    let failed = rig.ask(None, None).unwrap();
    assert_eq!((failed.base, failed.commit), (None, None));
    assert_eq!(
        failed.result,
        problem("changes_failed", "This folder isn't in a git repository.")
    );
}

#[test]
fn the_base_is_the_spaces_setting() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    rig.compare_with("v1");
    assert!(wait_until(ANSWER_WAIT, || {
        rig.ask(None, None).unwrap().base.as_deref() == Some("v1")
    }));
    assert_eq!(git.asks().last(), Some(&asked(Some("v1"), None)));

    rig.compare_with("a b");
    let mut found = None;
    assert!(wait_until(ANSWER_WAIT, || {
        let answer = rig.ask(None, None).unwrap();
        let refused = matches!(answer.result, FileBaseResult::Problem { .. });
        found = Some(answer);
        refused
    }));
    let looked = git.asks().len();
    let found = found.unwrap();
    assert_eq!((found.base, found.commit), (None, None));
    assert_eq!(
        found.result,
        FileBaseResult::Problem {
            code: "invalid_params".to_owned(),
            message: "\"a b\" isn't a branch or commit.".to_owned(),
        }
    );
    rig.ask(None, None).unwrap();
    assert_eq!(git.asks().len(), looked);
}

#[test]
fn a_restarted_daemon_reads_the_setting_before_it_looks() {
    let git = scripted(text("1a", "old\n"));
    let (mut rig, stall) = stalling(&git, PanelServerConfig::default());
    let space = rig.server.space.clone();
    rig.server
        .store
        .write_quiet(&space, SETTINGS, comparing("v1"));
    let held = stall.stall(&space, SETTINGS);
    rig.server.restart();
    assert!(wait_until(ANSWER_WAIT, || stall.entered()
        && rig.server.get("plan").is_ok()));
    // The layout is read after the settings, so this watch has no answer yet.
    rig.client = rig.server.client();
    rig.client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(1),
        space: space.0.clone(),
    }));
    // The held ones count as unanswered.
    let sent: Vec<u64> = (0..5).map(|_| rig.send("plan", None, None)).collect();
    assert_eq!(
        rig.answer(sent[4]),
        invalid("too many files asked for; the limit is 4")
    );
    assert!(rig.answer_within(sent[0], QUIET).is_none());
    assert_eq!(git.asks(), []);
    held.release();
    for request in &sent[..4] {
        let found = rig.answer(*request).unwrap();
        assert_eq!(found.base.as_deref(), Some("v1"));
    }
    assert_eq!(git.asks(), vec![asked(Some("v1"), None); 4]);
}

#[test]
fn a_space_used_again_reads_the_setting_before_it_looks() {
    let git = scripted(text("1a", "old\n"));
    let clock = Arc::new(FakeMonotonic::new(1_000));
    let (mut rig, stall) = stalling(
        &git,
        PanelServerConfig {
            unused_clock: Some(clock.clone()),
            options: ServeOptions {
                housekeeping: Duration::from_millis(10),
                ..ServeOptions::default()
            },
            ..PanelServerConfig::default()
        },
    );
    let space = rig.server.space.clone();
    rig.compare_with("v1");
    assert!(wait_until(ANSWER_WAIT, || {
        rig.ask(None, None).unwrap().base.as_deref() == Some("v1")
    }));

    // Nothing uses the space until its watch stops.
    let away = rig.server.dir.path().join("away");
    fs::create_dir_all(away.join(".git")).unwrap();
    let away = SpaceId(away.to_str().unwrap().to_owned());
    let terminal = rig.terminal.clone();
    let group = TermGroup {
        key: "sp1".to_owned(),
        space_name: None,
        tab_name: None,
    };
    rig.server.control.set_group(&terminal, Some(group));
    rig.client = rig.server.client();
    rig.server
        .control
        .set_foreground_cwd(&terminal, Some(&away.0));
    assert!(wait_until(ANSWER_WAIT, || {
        clock.advance(WATCH_GRACE.0);
        !rig.server.store.is_watched(&space)
    }));

    rig.server
        .store
        .write_quiet(&space, SETTINGS, comparing("v2"));
    let held = stall.stall(&space, SETTINGS);
    let looked = git.asks().len();
    rig.server
        .control
        .set_foreground_cwd(&terminal, Some(&space.0));
    rig.come_back();
    assert!(wait_until(ANSWER_WAIT, || stall.entered()));
    let request = rig.send("plan", None, None);
    assert!(rig.answer_within(request, QUIET).is_none());
    assert_eq!(git.asks().len(), looked);
    held.release();
    assert_eq!(rig.answer(request).unwrap().base.as_deref(), Some("v2"));
    assert_eq!(git.asks()[looked..], [asked(Some("v2"), None)]);
}

#[test]
fn settings_that_cant_be_read_hold_a_look_for_a_while() {
    let git = scripted(text("1a", "old\n"));
    let (mut rig, stall) = stalling(&git, PanelServerConfig::default());
    let space = rig.server.space.clone();
    // The settings are read when the space is there and again once it is watched, which can be
    // after its panels were sent. A look asked for before that is over waits for it.
    let read = StoreOp::Read(SETTINGS.to_owned());
    assert!(wait_until(ANSWER_WAIT, || {
        stall.log().iter().filter(|op| **op == read).count() == 2
    }));
    assert_eq!(rig.ask(None, None).unwrap().commit, Some("2".repeat(40)));
    let held = stall.stall(&space, SETTINGS);
    // The settings change under a look that has begun, which is stopped.
    git.hold();
    let request = rig.send("plan", None, None);
    assert!(wait_until(ANSWER_WAIT, || git.asks().len() == 2));
    rig.compare_with("v1");
    assert_eq!(
        rig.answer(request).unwrap().result,
        FileBaseResult::Problem {
            code: "settings_unread".to_owned(),
            message: "The space's settings are still being read.".to_owned(),
        }
    );
    assert!(stall.entered());
    assert_eq!((git.asks().len(), git.cancelled()), (2, 1));
    git.release();
    held.release();
    assert_eq!(rig.ask(None, None).unwrap().base.as_deref(), Some("v1"));
}

fn part(answer: Answer) -> (String, String, Option<u32>) {
    match answer.unwrap().result {
        FileBaseResult::Text { blob, part, next } => (blob, part, next),
        other => panic!("no text: {other:?}"),
    }
}

/// `bytes` bytes of lines that say `word` and need escapes.
fn long(word: &str, bytes: usize) -> String {
    let line = format!("{word} \u{20ac} \"{}\"\n", "-".repeat(60));
    let mut text = line.repeat(bytes / line.len());
    text.push_str(&"x".repeat(bytes - text.len()));
    text
}

#[test]
fn a_long_text_comes_in_parts_of_one_blob() {
    let old = long("old", 2_097_152);
    let git = scripted(text("1a", &old));
    let mut rig = Rig::start(git.clone());
    let (mut read, mut from) = (String::new(), None);
    let mut parts = 0;
    loop {
        // What the client knows doesn't matter while it reads on.
        let known = from.map(|_| "1a");
        let (blob, part, next) = part(rig.ask(known, from.map(|at| ("1a", at))));
        assert_eq!(blob, "1a");
        read.push_str(&part);
        parts += 1;
        from = next;
        if from.is_none() {
            break;
        }
        assert_eq!(from, Some(u32::try_from(read.len()).unwrap()));
    }
    assert!(parts >= 3, "{parts}");
    assert!(read == old);

    // The base moves between two parts: the text starts over.
    let (_, _, next) = part(rig.ask(None, None));
    let new = long("new", 1_300_000);
    git.in_base(text("2b", &new));
    let (blob, start, next) = part(rig.ask(None, next.map(|at| ("1a", at))));
    assert_eq!(blob, "2b");
    assert!(new.starts_with(&start) && start.len() < new.len());
    let (_, rest, end) = part(rig.ask(None, next.map(|at| ("2b", at))));
    assert!(start + &rest == new);
    assert_eq!(end, None);
}

#[test]
fn a_part_must_start_at_a_character() {
    let git = scripted(text("1a", "a\u{20ac}b"));
    let mut rig = Rig::start(git);
    assert_eq!(part(rig.ask(None, Some(("1a", 1)))).1, "\u{20ac}b");
    for offset in [2, 6] {
        assert_eq!(
            rig.ask(None, Some(("1a", offset))),
            invalid("the part doesn't start at a character")
        );
    }
}

#[test]
fn a_look_waits_for_a_running_read_and_then_goes_first() {
    let git = scripted(text("1a", "old\n"));
    git.change(vec![changed_file("a.rs", "@@ -0,0 +1 @@\n+a\n")]);
    let mut rig = Rig::start(git.clone());
    git.hold();
    let mut agent = McpWire::open(&rig.server, cwd_caller(&rig.server), Era::Legacy);
    agent.wait_loaded();
    let made = agent.tool(
        "create_panel",
        json!({"plugin": "combine@1/changes", "id": "local", "placement": "main"}),
    );
    assert!(!made.is_error, "{made:?}");
    assert!(wait_until(ANSWER_WAIT, || git.reads().len() == 1));

    let request = rig.send("plan", None, None);
    assert!(rig.answer_within(request, QUIET).is_none());
    assert_eq!(git.asks(), []);
    git.release();
    assert_eq!(part(rig.answer(request)).1, "old\n");
    // The read it waited for wasn't stopped.
    assert_eq!((git.reads().len(), git.cancelled()), (1, 0));
}

#[test]
fn four_requests_wait_at_most() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    git.hold();
    let sent: Vec<u64> = (0..5).map(|_| rig.send("plan", None, None)).collect();
    assert_eq!(
        rig.answer(sent[4]),
        invalid("too many files asked for; the limit is 4")
    );
    git.release();
    for request in &sent[..4] {
        assert_eq!(part(rig.answer(*request)).1, "old\n");
    }
    // One git at a time, each for one request.
    assert_eq!(git.asks().len(), 4);
}

#[test]
fn only_a_shown_file_panel_has_a_base() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    let note = named("note", markdown("# a"));
    rig.server.create_when_loaded(note).unwrap();
    let request = rig.send("note", None, None);
    assert_eq!(
        rig.answer(request),
        invalid("the panel note shows no project file")
    );
    let request = rig.send("nothing", None, None);
    assert_eq!(rig.answer(request).unwrap_err().0, ErrorCode::UnknownPanel);
    let closed = file_panel("closed");
    let body = PanelBody::File(FollowedPath::parse("other.md").unwrap());
    let closed = PanelCreate { body, ..closed };
    let revision = rig.server.create_when_loaded(closed).unwrap().revision;
    rig.request += 1;
    rig.client.send(&ClientMessage::ClosePanel(ClosePanel {
        request: RequestId(rig.request),
        space: rig.server.space.0.clone(),
        panel: "closed".to_owned(),
        revision,
    }));
    while !matches!(rig.client.recv(), DaemonMessage::PanelClosed(_)) {}
    let request = rig.send("closed", None, None);
    assert_eq!(rig.answer(request), invalid("the panel closed was removed"));

    let base = |space: &str| {
        ClientMessage::GetFileBase(GetFileBase {
            request: RequestId(900),
            space: space.to_owned(),
            panel: "plan".to_owned(),
            known: None,
            from: None,
        })
    };
    rig.client.send(&base("/nowhere"));
    assert_eq!(rig.answer(900).unwrap_err().0, ErrorCode::UnknownSpace);

    let space = rig.server.space.0.clone();
    let refusal = |client: &WireClient| loop {
        match client.recv() {
            DaemonMessage::Error(error) if error.request == Some(RequestId(900)) => {
                return error.message
            }
            DaemonMessage::FileBase(found) => panic!("{found:?}"),
            _ => {}
        }
    };
    let mut stranger = rig.server.client();
    stranger.send(&base(&space));
    assert_eq!(
        refusal(&stranger),
        "the connection isn't watching that space"
    );
    let mut channel = rig.server.client();
    watch_panels(&mut channel, &rig.server.space, 1);
    channel.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(2),
        caller: cwd_caller(&rig.server),
    }));
    while !matches!(channel.recv(), DaemonMessage::McpOpened(_)) {}
    channel.send(&base(&space));
    assert_eq!(refusal(&channel), "only the app can ask for a file's base");
    assert_eq!(git.asks(), []);
}

#[test]
fn git_stops_when_nobody_waits_for_it() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    git.hold();
    let request = rig.send("plan", None, None);
    assert!(wait_until(ANSWER_WAIT, || git.asks().len() == 1));
    let (view, _) = rig.server.get("plan").unwrap();
    rig.client.send(&ClientMessage::ClosePanel(ClosePanel {
        request: RequestId(800),
        space: rig.server.space.0.clone(),
        panel: "plan".to_owned(),
        revision: view.revision,
    }));
    assert_eq!(rig.answer(request), invalid("the panel plan was removed"));
    assert!(wait_until(ANSWER_WAIT, || git.cancelled() == 1));

    // A client that goes, with one look running and one waiting.
    // Opening the file again brings its panel back.
    rig.server.create_when_loaded(file_panel("plan")).unwrap();
    rig.send("plan", None, None);
    rig.send("plan", None, None);
    assert!(wait_until(ANSWER_WAIT, || git.asks().len() == 2));
    rig.client = rig.server.client();
    assert!(wait_until(ANSWER_WAIT, || git.cancelled() == 2));
    git.release();
    watch_panels(&mut rig.client, &rig.server.space, 1);
    let request = rig.send("plan", None, None);
    assert_eq!(part(rig.answer(request)).1, "old\n");
    assert_eq!(git.asks().len(), 3);
}

#[test]
fn a_base_changed_meanwhile_is_looked_at_again() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    git.hold();
    let request = rig.send("plan", None, None);
    assert!(wait_until(ANSWER_WAIT, || git.asks().len() == 1));
    let reads = rig
        .server
        .store
        .read_count(&rig.server.space, "settings.json");
    rig.compare_with("v1");
    assert!(wait_until(ANSWER_WAIT, || {
        rig.server
            .store
            .read_count(&rig.server.space, "settings.json")
            > reads
    }));
    // The settings are taken in before the panels of a watch that comes after them.
    std::thread::sleep(QUIET);
    let mut other = rig.server.client();
    rewatch_panels(&mut other, &rig.server.space, 1);
    git.release();
    assert_eq!(rig.answer(request).unwrap().base.as_deref(), Some("v1"));
    assert_eq!(git.asks(), [asked(None, None), asked(Some("v1"), None)]);
}

/// The app never compares another file with the answer, so each one says which file it is about.
#[test]
fn an_answer_names_the_file_the_panel_shows_by_then() {
    let git = scripted(text("1a", "old\n"));
    let mut rig = Rig::start(git.clone());
    assert_eq!(rig.ask(None, None).unwrap().path, PLAN);
    git.hold();
    let request = rig.send("plan", None, None);
    assert!(wait_until(ANSWER_WAIT, || git.asks().len() == 2));
    fs::write(
        PathBuf::from(&rig.server.space.0).join("other.md"),
        "other\n",
    )
    .unwrap();
    rig.server.store.write_outside(
        &rig.server.space,
        "panels/plan/panel.json",
        json!({"version": 1, "renderer": "markdown", "file": "other.md"})
            .to_string()
            .into_bytes(),
    );
    let mut other = rig.server.client();
    let mut watch = 0;
    assert!(wait_until(ANSWER_WAIT, || {
        watch += 1;
        let (_, panels) = rewatch_panels(&mut other, &rig.server.space, watch);
        let shown = panels.panels.iter().find(|panel| panel.id == "plan");
        shown.and_then(|panel| Some(panel.file.as_ref()?.path == "other.md")) == Some(true)
    }));
    git.release();
    // Git is asked again: nothing it said of the first file is given for the second.
    assert_eq!(rig.answer(request).unwrap().path, "other.md");
    let paths: Vec<_> = git.asks().into_iter().map(|ask| ask.path).collect();
    assert_eq!(paths, [PLAN, PLAN, "other.md"]);

    git.fail(ChangesError::NoRepository);
    assert_eq!(rig.ask(None, None).unwrap().path, "other.md");
    rig.compare_with("a b");
    assert!(wait_until(ANSWER_WAIT, || {
        let found = rig.ask(None, None).unwrap();
        assert_eq!(found.path, "other.md");
        matches!(found.result, FileBaseResult::Problem { code, .. } if code == "invalid_params")
    }));
}

#[test]
fn a_commit_moves_what_the_client_is_told() {
    let scratch = Scratch::empty();
    let mut rig = Rig::start(Arc::new(scratch.adapter()));
    let folder = PathBuf::from(&rig.server.space.0);
    let commit = |message: &str| {
        scratch.git_in(&folder, &["add", PLAN]);
        scratch.git_in(&folder, &["commit", "-q", "-m", message]);
        scratch.git_in(&folder, &["rev-parse", &format!("HEAD:{PLAN}")])
    };
    assert!(matches!(
        rig.result(None),
        FileBaseResult::Problem { code, .. } if code == "changes_failed"
    ));
    scratch.git_in(&folder, &["init", "-q", "-b", "main"]);
    assert_eq!(rig.result(None), FileBaseResult::Absent);
    let first = commit("first");
    fs::write(folder.join(PLAN), "next\n").unwrap();
    let (blob, old, _) = part(rig.ask(None, None));
    assert_eq!((blob, old.as_str()), (first.clone(), "now\n"));
    assert_eq!(rig.result(Some(&first)), FileBaseResult::Same);
    let second = commit("second");
    let (blob, old, _) = part(rig.ask(Some(&first), None));
    assert_eq!((blob, old.as_str()), (second, "next\n"));
}

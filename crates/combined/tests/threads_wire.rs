#![cfg(feature = "test-support")]
//! The request threads of panels on the running server (fake backend, in-memory panel and
//! scratch stores, thread files on disk): the client's sends, what is typed and when, what is
//! pushed, and what a restart, a rest or the end of a panel does. Waits are polls with a
//! deadline.

mod daemon_support;
mod panel_support;

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    AboutThread, Anchor, AnswerQuestion, ChooseWorktree, ClientMessage, CreateAndPlace,
    CreateParams, DaemonMessage, DiffAnchor, DiffSide, DraftPlace, DraftSend, ErrorCode, ItemText,
    NoteBlock, Only, OwnerPresence, PanelSummary, PanelThread, PanelThreadAction, PartAnchor,
    PartKind, PassageAnchor, Questions, QuotedLine, Renderer, ReopenPanel, RequestId, Said,
    SavePanelDraft, ScalarValue, SendPanelRequest, Subject, TermId, TextPart, ThreadAction,
    ThreadDelivery, ThreadHold, ThreadMessage, ThreadPhase, WatchTerminals,
};
use combined::adapters::fs::thread_store::FsThreadStore;
use combined::core::{
    add_request, finish_send, respond, take_prompt, DeliveryLimits, PanelCreate, Response,
    ResponsePhase, SendOutcome, HELD_MAX_AGE_MS, HIDDEN_THREADS_MAX, HIDDEN_THREAD_MS,
    SCRATCH_TTL_MS, WATCH_GRACE,
};
use combined::mcp_server::RespondArgs;
use combined::model::{AgentState, AgentStatus, PanelBody, SpaceId, TermGroup, Thread};
use combined::ports::{CursorRow, StoreError, ThreadStore, WallClock};
use combined::rpc::ServeOptions;
use combined::testing::{
    changed_file, FakeConfig, FakeLocalChanges, FakeMonotonic, FakePrompt, FakeSendAnswer,
    HeldReceipts, MemoryFileStore, WireClient, ANSWER_WAIT,
};
use daemon_support::wait_until;
use panel_support::{
    markdown, named, rewatch_panels, scratch, watch_panels, PanelServer, PanelServerConfig,
    StallingStore,
};

/// The agent `app` the tests use: accepted through `extra_verified_apps`.
const APP: &str = "combinetest";
const PANEL: &str = "checks";
/// How long a test looks for what must not come.
const QUIET: Duration = Duration::from_millis(300);

fn options(send_timeout_ms: u64) -> ServeOptions {
    ServeOptions {
        delivery: DeliveryLimits {
            spacing_ms: 0,
            send_timeout_ms,
            ..DeliveryLimits::default()
        },
        extra_verified_apps: vec![APP.to_owned()],
        housekeeping: Duration::from_millis(10),
        watch_retry: Duration::from_millis(50),
        ..ServeOptions::default()
    }
}

/// A key of its own for each new comment or request.
fn new_key() -> String {
    static KEYS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    format!(
        "{:032x}",
        KEYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
    )
}

struct Rig {
    server: PanelServer,
    store: Arc<MemoryFileStore>,
    stall: Arc<StallingStore>,
    /// Times how long a space has been unused.
    unused: Arc<FakeMonotonic>,
    receipts: HeldReceipts,
    /// The first terminal of the project, idle. It makes the project a space.
    term: TermId,
    home: SpaceId,
}

fn rig() -> Rig {
    rig_with(options(600_000))
}

fn rig_with(options: ServeOptions) -> Rig {
    rig_over(options, None)
}

fn rig_over(options: ServeOptions, git: Option<Arc<FakeLocalChanges>>) -> Rig {
    let store = Arc::new(MemoryFileStore::new());
    let stall = Arc::new(StallingStore::new(Arc::clone(&store)));
    let unused = Arc::new(FakeMonotonic::new(1_000));
    let receipts = HeldReceipts::default();
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    backend.capabilities.submit_guard = true;
    let mut server = PanelServer::start_with_backend(
        PanelServerConfig {
            options,
            served: Some(stall.clone()),
            unused_clock: Some(unused.clone()),
            receipts: Some(receipts.clone()),
            local_changes: git.map(|git| git as _),
            ..PanelServerConfig::default()
        },
        backend,
    );
    server.store = Arc::clone(&store);
    let home = server.space.clone();
    let mut rig = Rig {
        server,
        store,
        stall,
        unused,
        receipts,
        term: TermId(String::new()),
        home,
    };
    rig.term = rig.agent(AgentState::Idle);
    rig.create(PanelCreate {
        title: Some("Checks".to_owned()),
        ..named(PANEL, markdown("one"))
    });
    rig
}

impl Rig {
    /// A terminal in the project folder, listed and reporting `state` as the test app.
    fn agent(&self, state: AgentState) -> TermId {
        let term = self.server.spawn_terminal();
        self.server.control.set_group(
            &term,
            Some(TermGroup {
                key: "sp1".to_owned(),
                space_name: Some("app".to_owned()),
                tab_name: Some("shell".to_owned()),
            }),
        );
        self.server
            .wait_terminal_in_space(&term, &self.server.space);
        self.set(&term, state);
        term
    }

    fn set(&self, term: &TermId, state: AgentState) {
        self.set_app(term, APP, state);
    }

    /// Reports a status and waits until the daemon has taken it.
    fn set_app(&self, term: &TermId, app: &str, state: AgentState) {
        let status = AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(state)
        };
        self.server.control.set_agent(term, Some(status));
        let state = format!("\"{}\"", format!("{state:?}").to_lowercase());
        self.server.wait_events(&self.server.space, |events| {
            events
                .iter()
                .rev()
                .find(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
                .is_some_and(|event| event.payload.contains(&state) && event.payload.contains(app))
        });
    }

    /// Reports a status the daemon has no event to tell of yet: it is down, the space rests or
    /// the status is the first it sees.
    fn report(&self, term: &TermId, state: AgentState) {
        let status = AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(state)
        };
        self.server.control.set_agent(term, Some(status));
    }

    fn create(&self, create: PanelCreate) {
        assert!(wait_until(ANSWER_WAIT, || self
            .server
            .panels
            .create(&self.server.space, create.clone())
            .is_ok()));
    }

    fn window(&self) -> Window {
        Window::open(&self.server.socket, &self.home)
    }

    fn prompts(&self) -> Vec<FakePrompt> {
        self.server.control.prompts()
    }

    /// Looks for a while and finds `count` prompts typed.
    fn stays_at(&self, count: usize) {
        std::thread::sleep(QUIET);
        let prompts = self.prompts();
        assert_eq!(prompts.len(), count, "{prompts:?}");
    }

    fn threads_dir(&self) -> PathBuf {
        self.server.dir.path().join("p/data/threads")
    }

    /// Writes a thread's file as an earlier daemon would have; a restart reads it.
    fn seed(&self, thread: &Thread) {
        FsThreadStore::new(self.threads_dir()).put(thread);
    }

    fn stop(&mut self) {
        assert!(self.server.server.shutdown().is_none());
    }

    fn move_terminal(&self, to: &str) {
        self.server.control.set_foreground_cwd(&self.term, Some(to));
        self.server
            .wait_terminal_in_space(&self.term, &SpaceId(to.to_owned()));
    }

    /// Another project folder.
    fn folder(&self, name: &str) -> String {
        let dir = self.server.dir.path().join(name);
        fs::create_dir_all(dir.join(".git")).unwrap();
        dir.to_str().unwrap().to_owned()
    }

    /// The terminal leaves, ten minutes pass and the space is unwatched.
    fn rest(&self) {
        let away = self.folder("away");
        self.move_terminal(&away);
        assert!(wait_until(ANSWER_WAIT, || self
            .server
            .panels
            .inactive_spaces()
            .unwrap()
            .contains(&self.home)));
        self.unused.advance(WATCH_GRACE.0);
        assert!(wait_until(ANSWER_WAIT, || !self
            .store
            .is_watched(&self.home)));
    }

    fn come_back(&self) {
        let home = self.home.0.clone();
        self.move_terminal(&home);
    }

    /// The files of a panel someone else wrote into the workspace.
    fn write_panel(&self, id: &str, text: &str) {
        self.store.write_outside(
            &self.home,
            &format!("panels/{id}/panel.json"),
            br#"{"version":1,"renderer":"markdown"}"#.to_vec(),
        );
        self.store.write_outside(
            &self.home,
            &format!("panels/{id}/content.md"),
            text.as_bytes().to_vec(),
        );
    }
}

/// Sends again while a daemon that was just restarted hasn't read `PANEL` yet. It says so then,
/// and does nothing, as with a panel that is away.
fn once_read<T: PartialEq>(
    mut send: impl FnMut() -> Result<T, (ErrorCode, String)>,
) -> Result<T, (ErrorCode, String)> {
    let deadline = Instant::now() + ANSWER_WAIT;
    let away = Err((
        ErrorCode::UnknownPanel,
        format!("the panel {PANEL} can't be read now"),
    ));
    loop {
        let done = send();
        if done != away || Instant::now() >= deadline {
            return done;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// A client watching the project, and the threads it was pushed.
struct Window {
    client: WireClient,
    space: String,
    threads: BTreeMap<String, Option<PanelThread>>,
    requests: u64,
    /// The last accepted call found its comment or request sent already with other words.
    differed: bool,
}

impl Window {
    fn open(socket: &Path, space: &SpaceId) -> Window {
        let (mut client, _) = WireClient::open(socket);
        watch_panels(&mut client, space, 1);
        Window {
            client,
            space: space.0.clone(),
            threads: BTreeMap::new(),
            requests: 1,
            differed: false,
        }
    }

    fn take(&mut self, message: DaemonMessage) {
        if let DaemonMessage::PanelThread(push) = message {
            assert_eq!(push.space, self.space);
            self.threads.insert(push.panel, push.thread);
        }
    }

    /// Reads for a while and finds no push of the panel's thread.
    fn stays(&mut self, panel: &str) {
        while let Some(message) = self.client.recv_within(QUIET) {
            assert!(
                !matches!(&message, DaemonMessage::PanelThread(push) if push.panel == panel),
                "{message:?}"
            );
        }
    }

    /// Reads pushes until the panel's thread satisfies `until`.
    fn wait(&mut self, panel: &str, until: impl Fn(&PanelThread) -> bool) -> PanelThread {
        loop {
            if let Some(Some(thread)) = self.threads.get(panel) {
                if until(thread) {
                    return thread.clone();
                }
            }
            let Some(message) = self.client.recv_within(ANSWER_WAIT) else {
                panic!("{panel} never got there: {:?}", self.threads.get(panel));
            };
            self.take(message);
        }
    }

    fn held(&mut self, panel: &str, hold: ThreadHold) -> PanelThread {
        self.wait(panel, |thread| thread.hold == Some(hold))
    }

    /// Waits until the user messages of the thread are exactly in these states.
    fn delivered(&mut self, panel: &str, states: &[ThreadDelivery]) -> PanelThread {
        self.wait(panel, |thread| deliveries(thread) == states)
    }

    fn removed(&mut self, panel: &str) {
        while self.threads.get(panel) != Some(&None) {
            let message = self.client.recv();
            self.take(message);
        }
    }

    fn reply(&mut self, request: u64) -> Result<Option<u64>, (ErrorCode, String)> {
        loop {
            match self.client.recv() {
                DaemonMessage::PanelThreadDone(done) if done.request == RequestId(request) => {
                    self.differed = done.differs;
                    return Ok(done.id);
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                    return Err((error.code, error.message))
                }
                other => self.take(other),
            }
        }
    }

    fn send(
        &mut self,
        panel: &str,
        text: &str,
        terminal: Option<&TermId>,
        reply_to: Option<u64>,
    ) -> Result<Option<u64>, (ErrorCode, String)> {
        self.send_in(panel, text, terminal, reply_to, None)
    }

    /// A new request about the changes of `worktree`.
    fn send_about(
        &mut self,
        panel: &str,
        text: &str,
        terminal: Option<&TermId>,
        worktree: Option<&str>,
    ) -> Result<Option<u64>, (ErrorCode, String)> {
        self.send_in(panel, text, terminal, None, worktree)
    }

    fn send_in(
        &mut self,
        panel: &str,
        text: &str,
        terminal: Option<&TermId>,
        reply_to: Option<u64>,
        worktree: Option<&str>,
    ) -> Result<Option<u64>, (ErrorCode, String)> {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::SendPanelRequest(SendPanelRequest {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                text: text.to_owned(),
                terminal: terminal.cloned(),
                reply_to,
                key: reply_to.is_none().then(new_key),
                worktree: worktree.map(str::to_owned),
            }));
        self.reply(request)
    }

    /// A new request that is accepted, and its number.
    fn ask(&mut self, panel: &str, text: &str, terminal: Option<&TermId>) -> u64 {
        self.send(panel, text, terminal, None).unwrap().unwrap()
    }

    fn act(&mut self, panel: &str, action: ThreadAction) -> Result<(), (ErrorCode, String)> {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::PanelThreadAction(PanelThreadAction {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                action,
            }));
        self.reply(request).map(|id| assert_eq!(id, None))
    }

    fn save(
        &mut self,
        panel: &str,
        id: Option<u64>,
        anchor: Option<Anchor>,
        text: &str,
    ) -> Result<Option<u64>, (ErrorCode, String)> {
        self.requests += 1;
        let request = self.requests;
        self.client
            .send(&ClientMessage::SavePanelDraft(SavePanelDraft {
                request: RequestId(request),
                space: self.space.clone(),
                panel: panel.to_owned(),
                id,
                key: anchor.is_some().then(new_key),
                anchor: anchor.map(Box::new),
                text: text.to_owned(),
            }));
        self.reply(request)
    }

    /// Sends a new comment or request under `key` and reads no reply, as before a lost one.
    fn post(&mut self, panel: &str, key: &str, text: &str, comment: bool) -> u64 {
        self.requests += 1;
        let request = RequestId(self.requests);
        let message = if comment {
            ClientMessage::SavePanelDraft(SavePanelDraft {
                request,
                space: self.space.clone(),
                panel: panel.to_owned(),
                id: None,
                anchor: Some(Box::new(anchor())),
                text: text.to_owned(),
                key: Some(key.to_owned()),
            })
        } else {
            ClientMessage::SendPanelRequest(SendPanelRequest {
                request,
                space: self.space.clone(),
                panel: panel.to_owned(),
                text: text.to_owned(),
                terminal: None,
                reply_to: None,
                key: Some(key.to_owned()),
                worktree: None,
            })
        };
        self.client.send(&message);
        self.requests
    }

    /// The same, answered: the number, and whether it had been sent with other words.
    fn keyed(&mut self, panel: &str, key: &str, text: &str, comment: bool) -> (u64, bool) {
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let request = self.post(panel, key, text, comment);
            match self.reply(request) {
                Ok(id) => return (id.unwrap(), self.differed),
                // A restarted daemon refuses until it has read the panel again.
                Err((ErrorCode::UnknownPanel, _)) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(refused) => panic!("{refused:?}"),
            }
        }
    }

    /// A new draft that is accepted, and its number.
    fn draft(&mut self, panel: &str, text: &str) -> u64 {
        self.save(panel, None, Some(anchor()), text)
            .unwrap()
            .unwrap()
    }

    fn send_drafts(&mut self, panel: &str, ids: &[u64], terminal: Option<&TermId>) {
        let drafts = ids
            .iter()
            .map(|id| DraftSend {
                id: *id,
                place: DraftPlace::Unchecked,
            })
            .collect();
        let action = ThreadAction::SendDrafts {
            drafts,
            terminal: terminal.cloned(),
        };
        self.act(panel, action).unwrap();
    }

    fn release(&mut self, panel: &str, requests: &[u64], terminal: &TermId) {
        let action = ThreadAction::Send {
            requests: requests.to_vec(),
            terminal: terminal.clone(),
        };
        self.act(panel, action).unwrap();
    }
}

fn anchor() -> Anchor {
    Anchor::Diff(diff_anchor())
}

fn diff_anchor() -> DiffAnchor {
    DiffAnchor {
        path: "src/retry.ts".to_owned(),
        side: DiffSide::New,
        section: 0,
        start: 13,
        end: 13,
        blob: Some("1a2b3c4".to_owned()),
        lines: vec![QuotedLine {
            text: "return max;".to_owned(),
            changed: true,
            cut: false,
        }],
        subject: None,
        lost: false,
        about: None,
    }
}

fn drafts(thread: &PanelThread) -> Vec<(u64, &str)> {
    thread
        .drafts
        .iter()
        .map(|draft| (draft.id, draft.text.as_str()))
        .collect()
}

/// Which of the comments `ids` a prompt holds, in the order it holds them.
fn comments(prompt: &FakePrompt, ids: &[u64]) -> Vec<u64> {
    let mut found: Vec<(usize, u64)> = ids
        .iter()
        .filter_map(|id| {
            let at = prompt
                .text
                .find(&format!("\n[request {id}] A comment on "))?;
            Some((at, *id))
        })
        .collect();
    found.sort_unstable();
    found.into_iter().map(|(_, id)| id).collect()
}

fn deliveries(thread: &PanelThread) -> Vec<ThreadDelivery> {
    thread
        .requests
        .iter()
        .flat_map(|request| &request.messages)
        .filter_map(|message| match message {
            ThreadMessage::User { delivery, .. } => Some(*delivery),
            ThreadMessage::Agent { .. } => None,
        })
        .collect()
}

fn texts(thread: &PanelThread) -> Vec<String> {
    thread
        .requests
        .iter()
        .flat_map(|request| &request.messages)
        .map(|message| match message {
            ThreadMessage::User { text, .. } | ThreadMessage::Agent { text, .. } => text.clone(),
        })
        .collect()
}

use ThreadDelivery::{Queued, Sending, Sent, Unsure};

/// Where `text` of request `id` is in a prompt.
fn line(prompt: &FakePrompt, id: u64, text: &str) -> usize {
    prompt
        .text
        .find(&format!("\n[request {id}] {text}"))
        .unwrap_or_else(|| panic!("request {id} isn't in {:?}", prompt.text))
}

#[test]
fn a_request_is_typed_and_pushed_to_every_watcher() {
    let rig = rig();
    let mut first = rig.window();
    let mut second = rig.window();
    let id = first.ask(PANEL, "why?", Some(&rig.term));
    let thread = first.delivered(PANEL, &[Sent]);
    assert_eq!(second.delivered(PANEL, &[Sent]), thread);
    assert_eq!(thread.hold, None);
    let agent = thread.agent.unwrap();
    assert_eq!(
        (agent.terminal, agent.app.as_str()),
        (rig.term.clone(), APP)
    );
    assert_eq!(thread.requests[0].id, id);
    assert_eq!(thread.requests[0].phase, ThreadPhase::Open);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].term, rig.term);
    assert!(prompts[0].text.starts_with("[combine request]"));
    assert!(prompts[0].text.contains("\"Checks\" (ID \"checks\")"));
    line(&prompts[0], id, "why?");
}

/// Makes a local changes panel in the main tile that names `worktree`, and answers its ID.
fn changes_panel(rig: &Rig, client: &mut WireClient, worktree: Option<&str>) -> String {
    let request = RequestId(700);
    let params = worktree.map(|path| ("worktree".to_owned(), ScalarValue::String(path.to_owned())));
    client.send(&ClientMessage::CreateAndPlace(CreateAndPlace {
        request,
        space: rig.home.0.clone(),
        plugin: "combine@1/changes".to_owned(),
        params: CreateParams(params.into_iter().collect()),
        title: None,
        tile: Some("main".to_owned()),
    }));
    loop {
        match client.recv() {
            DaemonMessage::PanelCreated(made) if made.request == request => break made.panel,
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
}

/// Waits until the panel's result is of `worktree`.
fn reads(rig: &Rig, client: &mut WireClient, panel: &str, worktree: &str) {
    let shown = |entry: &PanelSummary| {
        let plugin = entry.plugin.as_ref()?;
        plugin
            .announcement
            .as_ref()?
            .changes
            .as_ref()?
            .worktree
            .clone()
    };
    let deadline = Instant::now() + ANSWER_WAIT;
    for request in 800.. {
        let (_, panels) = rewatch_panels(client, &rig.home, request);
        let entry = panels.panels.iter().find(|entry| entry.id == panel);
        if entry.and_then(shown).as_deref() == Some(worktree) {
            return;
        }
        assert!(Instant::now() < deadline, "{entry:?}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn a_request_and_a_comment_name_the_worktree_that_was_looked_at() {
    let git = Arc::new(FakeLocalChanges::default());
    let files = || vec![changed_file("a.rs", "@@ -0,0 +1 @@\n+a\n")];
    git.worktree_at("/w/one", files());
    git.worktree_at("/w/two", files());
    let rig = rig_over(options(600_000), Some(git.clone()));
    let mut client = WireClient::open(&rig.server.socket).0;
    watch_panels(&mut client, &rig.home, 1);
    let panel = changes_panel(&rig, &mut client, Some("/w/one"));
    let mut window = rig.window();
    let ask = |window: &mut Window, text: &str, worktree: Option<&str>| {
        window.send_about(&panel, text, Some(&rig.term), worktree)
    };
    reads(&rig, &mut client, &panel, "/w/one");
    let id = ask(&mut window, "why?", Some("/w/one")).unwrap().unwrap();
    window.delivered(&panel, &[Sent]);
    let within = |path: &str| {
        format!("[about the git worktree \"{path}\": work in that folder, not in the space's]")
    };
    line(&rig.prompts()[0], id, &format!("{} why?", within("/w/one")));

    // Another window's choice, which this one doesn't show yet.
    client.send(&ClientMessage::ChooseWorktree(ChooseWorktree {
        request: RequestId(701),
        space: rig.home.0.clone(),
        panel: panel.clone(),
        path: Some("/w/two".to_owned()),
    }));
    reads(&rig, &mut client, &panel, "/w/two");
    let id = ask(&mut window, "fix this", Some("/w/one"));
    let id = id.unwrap().unwrap();
    window.delivered(&panel, &[Sent, Sent]);
    let asked = format!("{} fix this", within("/w/one"));
    line(&rig.prompts()[1], id, &asked);
    let id = ask(&mut window, "and here", None).unwrap().unwrap();
    window.delivered(&panel, &[Sent, Sent, Sent]);
    line(&rig.prompts()[2], id, "and here");

    let about = |worktree: &str| {
        let mut anchor = diff_anchor();
        anchor.subject = Some(Subject {
            id: "0123456789abcdef".to_owned(),
            label: "local changes in one".to_owned(),
            worktree: Some(worktree.to_owned()),
        });
        Some(Anchor::Diff(anchor))
    };
    let draft = window.save(&panel, None, about("/w/one"), "Rename it");
    let draft = draft.unwrap().unwrap();
    window.send_drafts(&panel, &[draft], Some(&rig.term));
    window.delivered(&panel, &[Sent, Sent, Sent, Sent]);
    let asked = format!("{} A comment on", within("/w/one"));
    line(&rig.prompts()[3], draft, &asked);

    // A folder the panel never read, whoever names it.
    for refused in [
        ask(&mut window, "and this", Some("/etc")),
        window.save(&panel, None, about("/etc"), "And this"),
        window.send_about(PANEL, "and this", Some(&rig.term), Some("/w/one")),
    ] {
        let (code, why) = refused.unwrap_err();
        assert_eq!(code, ErrorCode::InvalidRequest);
        assert!(why.contains("hasn't read the changes of this worktree"));
    }
    rig.stays_at(4);
}

#[test]
fn a_folder_only_panel_json_names_is_in_no_prompt() {
    let git = Arc::new(FakeLocalChanges::default());
    let rig = rig_over(options(600_000), Some(git));
    let mut client = WireClient::open(&rig.server.socket).0;
    watch_panels(&mut client, &rig.home, 1);
    let panel = changes_panel(&rig, &mut client, Some("/etc"));
    let mut window = rig.window();
    let refused = window.send_about(&panel, "why?", Some(&rig.term), Some("/etc"));
    assert_eq!(refused.unwrap_err().0, ErrorCode::InvalidRequest);
    rig.stays_at(0);
}

#[test]
fn a_working_agent_gets_a_request() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Working);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 1);
}

#[test]
fn requests_held_while_blocked_go_together() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let one = window.ask(PANEL, "first", Some(&rig.term));
    let two = window.ask(PANEL, "second", None);
    window.wait(PANEL, |thread| {
        thread.requests.len() == 2 && thread.hold == Some(ThreadHold::Blocked)
    });
    rig.stays_at(0);
    rig.set(&rig.term, AgentState::Idle);
    window.delivered(PANEL, &[Sent, Sent]);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(line(&prompts[0], one, "first") < line(&prompts[0], two, "second"));
}

#[test]
fn a_held_send_waits_for_a_status_change() {
    let rig = rig();
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    let thread = window.held(PANEL, ThreadHold::Blocked);
    assert_eq!(deliveries(&thread), [Queued]);
    assert!(!thread.requests[0].reached);
    rig.stays_at(1);
    rig.set(&rig.term, AgentState::Working);
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn a_held_send_goes_after_the_status_leaves_and_comes_back() {
    let rig = rig();
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.set(&rig.term, AgentState::Blocked);
    rig.set(&rig.term, AgentState::Idle);
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn a_status_change_during_a_held_send_leaves_no_hold() {
    let rig = rig();
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sending]);
    assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 1));
    rig.set(&rig.term, AgentState::Blocked);
    rig.set(&rig.term, AgentState::Idle);
    hold.release();
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn the_users_next_send_ends_a_held_send() {
    for again in [true, false] {
        let rig = rig();
        rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
        let mut window = rig.window();
        let id = window.ask(PANEL, "why?", Some(&rig.term));
        window.held(PANEL, ThreadHold::Blocked);
        rig.stays_at(1);
        if again {
            window.release(PANEL, &[id], &rig.term);
            window.delivered(PANEL, &[Sent]);
        } else {
            window.ask(PANEL, "and?", Some(&rig.term));
            window.delivered(PANEL, &[Sent, Sent]);
        }
        assert_eq!(rig.prompts().len(), 2);
    }
}

#[test]
fn sending_comments_ends_a_held_send() {
    let rig = rig();
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let draft = window.draft(PANEL, "and this?");
    rig.stays_at(1);
    window.send_drafts(PANEL, &[draft], Some(&rig.term));
    window.delivered(PANEL, &[Sent, Sent]);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn a_busy_slot_delays_a_request() {
    let rig = rig();
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    window
        .client
        .send_prompt(RequestId(900), rig.term.clone(), "Please build a panel.");
    rig.server.wait_prompts(1);
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Busy);
    rig.stays_at(1);
    hold.release();
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn two_panels_share_one_slot() {
    let rig = rig();
    rig.create(named("other", markdown("two")));
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    window.ask(PANEL, "first", Some(&rig.term));
    rig.server.wait_prompts(1);
    window.ask("other", "second", Some(&rig.term));
    window.held("other", ThreadHold::Busy);
    rig.stays_at(1);
    hold.release();
    window.delivered(PANEL, &[Sent]);
    window.delivered("other", &[Sent]);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 2);
    assert!(prompts[1].text.contains("second") && !prompts[1].text.contains("first"));
}

#[test]
fn an_unsure_send_is_never_repeated() {
    for answer in [
        Some(FakeSendAnswer::Unsubmitted),
        Some(FakeSendAnswer::Lost),
        Some(FakeSendAnswer::Timeout),
        // The daemon's own send timeout.
        None,
    ] {
        let rig = rig_with(options(if answer.is_some() { 600_000 } else { 200 }));
        let _hold = match answer.clone() {
            Some(answer) => {
                rig.server.control.answer_next_send(answer);
                None
            }
            None => Some(rig.server.control.hold_sends()),
        };
        let mut window = rig.window();
        window.ask(PANEL, "why?", Some(&rig.term));
        let thread = window.delivered(PANEL, &[Unsure]);
        assert!(thread.requests[0].reached, "{answer:?}");
        assert_eq!(thread.hold, None);
        for state in [AgentState::Working, AgentState::Idle] {
            rig.set(&rig.term, state);
        }
        rig.stays_at(1);
    }
}

#[test]
fn the_user_can_send_again() {
    let rig = rig();
    rig.server.control.answer_next_send(FakeSendAnswer::Lost);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Unsure]);
    window.release(PANEL, &[id], &rig.term);
    window.delivered(PANEL, &[Sent]);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 2);
    line(&prompts[1], id, "why?");
}

#[test]
fn a_gone_agent_holds_until_the_user_picks() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.server.control.exit(&rig.term, Some(0));
    window.held(PANEL, ThreadHold::Gone);
    let next = rig.agent(AgentState::Idle);
    rig.stays_at(0);
    window.release(PANEL, &[], &next);
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts()[0].term, next);
}

#[test]
fn another_program_gets_nothing() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.set_app(&rig.term, "claude-code", AgentState::Idle);
    window.held(PANEL, ThreadHold::OtherProgram);
    rig.stays_at(0);
}

#[test]
fn a_restarted_agent_gets_only_recent_requests() {
    for (away, typed) in [(HELD_MAX_AGE_MS - 60_000, 1), (HELD_MAX_AGE_MS, 0)] {
        let rig = rig();
        rig.set(&rig.term, AgentState::Blocked);
        let mut window = rig.window();
        window.ask(PANEL, "why?", Some(&rig.term));
        window.held(PANEL, ThreadHold::Blocked);
        rig.server.control.set_agent(&rig.term, None);
        window.held(PANEL, ThreadHold::Gone);
        rig.server.wall.advance(away);
        rig.set(&rig.term, AgentState::Idle);
        if typed == 1 {
            window.delivered(PANEL, &[Sent]);
        } else {
            window.held(PANEL, ThreadHold::Old);
        }
        rig.stays_at(typed);
    }
}

#[test]
fn an_agent_in_another_space_gets_nothing() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let away = rig.folder("away");
    rig.move_terminal(&away);
    window.held(PANEL, ThreadHold::Gone);
    rig.report(&rig.term, AgentState::Idle);
    rig.stays_at(0);
}

#[test]
fn a_send_cant_name_a_terminal_of_another_space() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    let away = rig.folder("away");
    let other = rig.server.spawn_terminal_in(Path::new(&away));
    rig.server.wait_terminal_in_space(&other, &SpaceId(away));

    let request = window.send(PANEL, "and?", Some(&other), None);
    assert_eq!(request.unwrap_err().0, ErrorCode::UnknownTerminal);
    let again = ThreadAction::Send {
        requests: vec![id],
        terminal: other.clone(),
    };
    assert_eq!(
        window.act(PANEL, again).unwrap_err().0,
        ErrorCode::UnknownTerminal
    );
    let draft = window.draft(PANEL, "and this?");
    let comments = ThreadAction::SendDrafts {
        drafts: vec![DraftSend {
            id: draft,
            place: DraftPlace::Unchecked,
        }],
        terminal: Some(other),
    };
    assert_eq!(
        window.act(PANEL, comments).unwrap_err().0,
        ErrorCode::UnknownTerminal
    );
    rig.stays_at(0);
}

#[test]
fn send_again_while_a_send_is_out_types_once() {
    let rig = rig();
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sending]);
    window.release(PANEL, &[id], &rig.term);
    hold.release();
    window.delivered(PANEL, &[Sent]);
    rig.stays_at(1);
}

#[test]
fn another_program_in_the_bound_terminal_is_pushed() {
    let rig = rig();
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    let thread = window.delivered(PANEL, &[Sent]);
    assert_eq!(thread.other_app, None);

    rig.set(&rig.term, AgentState::Working);
    window.stays(PANEL);

    rig.set_app(&rig.term, "claude-code", AgentState::Idle);
    window.wait(PANEL, |thread| {
        thread.other_app.as_deref() == Some("claude-code")
    });
    let unnamed = AgentStatus::new(AgentState::Idle);
    rig.server.control.set_agent(&rig.term, Some(unnamed));
    window.wait(PANEL, |thread| thread.other_app.as_deref() == Some(""));
    rig.set(&rig.term, AgentState::Idle);
    window.wait(PANEL, |thread| thread.other_app.is_none());

    rig.set_app(&rig.term, "claude-code", AgentState::Idle);
    window.wait(PANEL, |thread| thread.other_app.is_some());
    rig.set(&rig.term, AgentState::Idle);
    window.wait(PANEL, |thread| thread.other_app.is_none());
    rig.server.control.set_agent(&rig.term, None);
    window.wait(PANEL, |thread| thread.other_app.as_deref() == Some(""));
    rig.server.control.exit(&rig.term, Some(0));
    window.wait(PANEL, |thread| thread.other_app.is_none());
}

#[test]
fn send_again_picks_the_program_now_in_the_terminal() {
    let rig = rig();
    let mut window = rig.window();
    let first = window.ask(PANEL, "first", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    rig.set(&rig.term, AgentState::Blocked);
    window.ask(PANEL, "second", None);
    rig.set_app(&rig.term, "claude-code", AgentState::Idle);
    window.held(PANEL, ThreadHold::OtherProgram);
    rig.stays_at(1);

    window.release(PANEL, &[first], &rig.term);

    let thread = window.delivered(PANEL, &[Sent, Sent]);
    assert_eq!(thread.agent.unwrap().app, "claude-code");
    assert_eq!(thread.other_app, None);
    assert_eq!(rig.prompts().len(), 2);
}

#[test]
fn a_new_pick_takes_the_queue_along() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let one = window.ask(PANEL, "first", Some(&rig.term));
    let two = window.ask(PANEL, "second", None);
    let next = rig.agent(AgentState::Idle);
    rig.stays_at(0);
    let three = window.ask(PANEL, "third", Some(&next));
    window.delivered(PANEL, &[Sent, Sent, Sent]);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(prompts[0].term, next);
    assert!(line(&prompts[0], one, "first") < line(&prompts[0], two, "second"));
    assert!(line(&prompts[0], two, "second") < line(&prompts[0], three, "third"));
}

#[test]
fn an_agent_that_takes_no_prompt_is_refused() {
    let rig = rig();
    let unknown = rig.agent(AgentState::Idle);
    rig.set_app(&unknown, "another", AgentState::Idle);
    let silent = rig.server.spawn_terminal();
    rig.server.wait_terminal_in_space(&silent, &rig.home);
    let mut window = rig.window();
    for terminal in [&unknown, &silent] {
        window
            .client
            .send_prompt(RequestId(900), terminal.clone(), "Describe");
        let describe = window.reply(900).unwrap_err();
        assert_eq!(
            window.send(PANEL, "why?", Some(terminal), None),
            Err(describe.clone())
        );
        let action = ThreadAction::Send {
            requests: Vec::new(),
            terminal: terminal.clone(),
        };
        assert_eq!(window.act(PANEL, action), Err(describe));
    }
    let mut late = rig.window();
    let id = late.ask(PANEL, "first of the thread", None);
    let thread = late.held(PANEL, ThreadHold::NoAgent);
    assert_eq!(thread.requests.len(), 1);
    assert_eq!(thread.requests[0].id, id);
}

/// Codex says nothing when its menu closes, so Combine looks until the message can go.
#[test]
fn a_request_to_codex_waits_until_its_menu_is_closed() {
    let rig = rig();
    let codex = rig.agent(AgentState::Idle);
    rig.set_app(&codex, "codex", AgentState::Idle);
    let mut window = rig.window();
    window.ask(PANEL, "first", Some(&codex));
    let thread = window.held(PANEL, ThreadHold::Blocked);
    assert_eq!(deliveries(&thread), [Queued]);
    // Long enough for a second look, which finds the menu still open.
    std::thread::sleep(Duration::from_secs(6));
    assert!(rig.prompts().is_empty());
    let empty = CursorRow {
        column: 2,
        text: "› Ask Codex to do anything".to_owned(),
        dim: "Ask Codex to do anything".to_owned(),
        above: String::new(),
    };
    rig.server.control.set_cursor_row(&codex, Ok(Some(empty)));
    window.delivered(PANEL, &[Sent]);
    assert_eq!(rig.prompts().len(), 1);
}

/// A request dropped before its prompt is typed: during the look at Codex, or while any agent's
/// send waits for the thread store. The others of the prompt still go.
#[test]
fn a_request_dropped_before_it_is_typed_is_left_out() {
    for (app, both) in [("codex", false), ("codex", true), (APP, false), (APP, true)] {
        let rig = rig();
        let control = &rig.server.control;
        rig.set_app(&rig.term, app, AgentState::Blocked);
        let mut window = rig.window();
        let dropped = window.ask(PANEL, "first", Some(&rig.term));
        let other = both.then(|| window.ask(PANEL, "second", None));
        window.held(PANEL, ThreadHold::Blocked);
        let empty = CursorRow {
            column: 2,
            text: "› Ask Codex to do anything".to_owned(),
            dim: "Ask Codex to do anything".to_owned(),
            above: String::new(),
        };
        control.set_cursor_row(&rig.term, Ok(Some(empty)));
        let look = (app == "codex").then(|| control.hold_looks());
        if look.is_none() {
            rig.receipts.hold();
        }
        rig.set_app(&rig.term, app, AgentState::Idle);
        let sending = if both {
            vec![Sending; 2]
        } else {
            vec![Sending]
        };
        window.delivered(PANEL, &sending);
        if look.is_some() {
            assert!(wait_until(ANSWER_WAIT, || control.looks() == 1));
        }
        window
            .act(PANEL, ThreadAction::Close { id: dropped })
            .unwrap();
        match look {
            Some(look) => look.release(),
            None => rig.receipts.release(),
        }
        let Some(other) = other else {
            rig.stays_at(0);
            // The terminal is free for the next one.
            let next = window.ask(PANEL, "next", None);
            window.delivered(PANEL, &[Queued, Sent]);
            line(&rig.prompts()[0], next, "next");
            continue;
        };
        window.delivered(PANEL, &[Queued, Sent]);
        rig.stays_at(1);
        let prompt = &rig.prompts()[0];
        line(prompt, other, "second");
        assert!(prompt.text.contains("The user wrote each request below on"));
        assert!(!prompt.text.contains("first"), "{}", prompt.text);
    }
}

/// An agent's answer to the first copy marks the message sent, but the second copy still waits: a
/// drop keeps it from being typed, and without one it is typed.
#[test]
fn a_resend_answered_before_it_is_typed_can_still_be_dropped() {
    for (phase, drop) in [
        (ResponsePhase::Start, true),
        (ResponsePhase::Start, false),
        (ResponsePhase::Done, false),
    ] {
        let rig = rig();
        let mut window = rig.window();
        let id = window.ask(PANEL, "why?", Some(&rig.term));
        window.delivered(PANEL, &[Sent]);
        rig.receipts.hold();
        window.release(PANEL, &[id], &rig.term);
        window.delivered(PANEL, &[Sending]);
        let args = RespondArgs {
            panel: PANEL.to_owned(),
            requests: vec![id],
            phase,
            text: None,
            by: Some(rig.term.clone()),
        };
        rig.server.panels.respond(&rig.home, args).unwrap();
        window.delivered(PANEL, &[Sent]);
        if drop {
            window.act(PANEL, ThreadAction::Close { id }).unwrap();
        }
        rig.receipts.release();
        if drop {
            rig.stays_at(1);
        } else {
            assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 2));
            let prompts = rig.prompts();
            assert_eq!(prompts[0].text, prompts[1].text);
        }
        // The terminal is free for the next one.
        let next = window.ask(PANEL, "next", None);
        window.delivered(PANEL, &[Sent, Sent]);
        line(rig.prompts().last().unwrap(), next, "next");
    }
}

/// The agent goes on with a request while the user's answer to it waits in a prompt, which marks
/// the answer sent. Dropping the other request of that prompt leaves the answer in it.
#[test]
fn an_answer_marked_sent_is_typed_after_another_request_is_dropped() {
    let rig = rig();
    let mut window = rig.window();
    let one = window.ask(PANEL, "first", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    asks(&rig, one, "Which?");
    rig.set(&rig.term, AgentState::Blocked);
    window.send(PANEL, "that one", None, Some(one)).unwrap();
    let two = window.ask(PANEL, "second", None);
    window.held(PANEL, ThreadHold::Blocked);
    rig.receipts.hold();
    rig.set(&rig.term, AgentState::Idle);
    window.delivered(PANEL, &[Sent, Sending, Sending]);

    let args = RespondArgs {
        panel: PANEL.to_owned(),
        requests: vec![one],
        phase: ResponsePhase::Reply,
        text: Some("Still at it".to_owned()),
        by: Some(rig.term.clone()),
    };
    rig.server.panels.respond(&rig.home, args).unwrap();
    window.delivered(PANEL, &[Sent, Sent, Sending]);
    window.act(PANEL, ThreadAction::Close { id: two }).unwrap();
    rig.receipts.release();

    window.delivered(PANEL, &[Sent, Sent, Queued]);
    assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 2));
    rig.stays_at(2);
    let text = &rig.prompts()[1].text;
    let answer = format!("\n[request {one}, answer to the question] that one");
    assert!(text.contains(&answer), "{text}");
    assert!(!text.contains("second"), "{text}");
}

/// The text of two requests as the daemon types them together.
fn both(rig: &Rig, requests: [(u64, &str); 2]) -> String {
    let mut thread = Thread::new(rig.home.clone(), PANEL.to_owned());
    for (id, text) in requests {
        add_request(&mut thread, id, text, None, None, id).unwrap();
    }
    let most = DeliveryLimits::default().prompt_max_bytes;
    let batch = take_prompt(&mut thread, "Checks", most).unwrap();
    assert_eq!(batch.sends.len(), 2);
    batch.prompt
}

/// A comment for another terminal comes while two requests wait to be typed, small ones or ones
/// that only just fit together: they are typed as they were, where they were going.
#[test]
fn a_comment_for_another_terminal_changes_nothing_of_a_waiting_send() {
    for fills in [false, true] {
        let rig = rig();
        let other = rig.agent(AgentState::Idle);
        rig.set(&rig.term, AgentState::Blocked);
        let mut window = rig.window();
        let first = "x".repeat(if fills { 8_000 } else { 10 });
        let one = window.ask(PANEL, &first, Some(&rig.term));
        let most = DeliveryLimits::default().prompt_max_bytes;
        let room = most - both(&rig, [(one, &first), (one + 1, "y")]).len();
        // Less room is left than the words for one more comment take.
        let second = "y".repeat(if fills { room - 9 } else { 10 });
        let two = window.ask(PANEL, &second, None);
        window.held(PANEL, ThreadHold::Blocked);
        rig.receipts.hold();
        rig.set(&rig.term, AgentState::Idle);
        window.delivered(PANEL, &[Sending, Sending]);

        let mut elsewhere = rig.window();
        let comment = elsewhere.draft(PANEL, "over there");
        elsewhere.send_drafts(PANEL, &[comment], Some(&other));
        window.delivered(PANEL, &[Sending, Sending, Sending]);
        rig.receipts.release();
        window.delivered(PANEL, &[Sent, Sent, Sent]);

        rig.stays_at(2);
        let typed = |term: &TermId| {
            let prompts = rig.prompts();
            let mut at = prompts.into_iter().filter(|it| it.term == *term);
            at.next().unwrap()
        };
        let text = both(&rig, [(one, &first), (two, &second)]);
        assert_eq!(typed(&rig.term).text, text);
        assert_eq!(comments(&typed(&other), &[comment]), [comment]);
    }
}

#[test]
fn a_request_with_no_agent_waits_for_the_users_pick() {
    let mut rig = rig();
    let mut window = rig.window();
    let one = window.ask(PANEL, "first", None);
    let two = window.ask(PANEL, "second", None);
    window.wait(PANEL, |thread| {
        thread.requests.len() == 2 && thread.hold == Some(ThreadHold::NoAgent)
    });
    rig.stays_at(0);
    rig.server.restart();
    let mut window = rig.window();
    let thread = window.held(PANEL, ThreadHold::NoAgent);
    assert_eq!(texts(&thread), ["first", "second"]);
    assert_eq!(thread.agent, None);
    rig.stays_at(0);
    window.release(PANEL, &[], &rig.term);
    window.delivered(PANEL, &[Sent, Sent]);
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(line(&prompts[0], one, "first") < line(&prompts[0], two, "second"));
}

/// The first create in a space waits for the space's panels to be listed. Its creator goes
/// with it, and the thread is bound once it runs. A records panel takes no placement, so the
/// create doesn't also wait for the space's layout.
#[test]
fn a_create_that_waits_for_its_space_binds_its_creator() {
    let rig = rig();
    let away = rig.folder("cold");
    let space = SpaceId(away.clone());
    let listing = rig.stall.stall_list(&space, "panels");
    let panels = rig.server.panels.clone();
    let (cold, term) = (space.clone(), rig.term.clone());
    let creating = std::thread::spawn(move || {
        let create = scratch(PanelCreate {
            body: PanelBody::Static(Renderer::Records),
            ..named(
                "cold",
                markdown(r#"{"descriptor":{"record_type":"combine/log@1"},"result":[]}"#),
            )
        });
        panels
            .create_for_agent(&cold, create, Some(term))
            .map(|_| ())
    });
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    assert!(!creating.is_finished(), "the create is parked");
    // The creator's terminal is listed in the space before the create runs.
    rig.move_terminal(&away);
    listing.release();
    creating.join().unwrap().unwrap();

    let mut window = Window::open(&rig.server.socket, &space);
    window.ask("cold", "who?", None);
    let thread = window.wait("cold", |thread| thread.requests.len() == 1);
    assert_eq!(
        thread.agent.map(|agent| agent.terminal),
        Some(rig.term.clone())
    );
}

#[test]
fn a_send_without_a_terminal_keeps_the_binding() {
    let rig = rig();
    let other = rig.agent(AgentState::Idle);
    let mut window = rig.window();
    window.ask(PANEL, "first", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    window.ask(PANEL, "second", None);
    window.delivered(PANEL, &[Sent, Sent]);
    let prompts = rig.prompts();
    assert!(prompts.iter().all(|prompt| prompt.term == rig.term));
    assert_ne!(rig.term, other);
    rig.server.control.exit(&rig.term, Some(0));
    rig.server.wait_events(&rig.home, |events| {
        events
            .iter()
            .any(|event| event.topic == "terminal.finished" && event.payload.contains(&rig.term.0))
    });
    window.ask(PANEL, "third", None);
    window.held(PANEL, ThreadHold::Gone);
    rig.stays_at(2);
}

#[test]
fn a_restart_keeps_the_queue_and_never_retypes() {
    let mut rig = rig();
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    window.ask(PANEL, "in flight", Some(&rig.term));
    rig.server.wait_prompts(1);
    let queued = window.ask(PANEL, "waiting", None);
    window.wait(PANEL, |thread| {
        deliveries(thread) == [Sending, Queued] && thread.hold == Some(ThreadHold::Busy)
    });
    rig.server.restart();
    drop(hold);
    let mut window = rig.window();
    window.delivered(PANEL, &[Unsure, Sent]);
    rig.stays_at(2);
    let prompts = rig.prompts();
    line(&prompts[1], queued, "waiting");
    assert!(!prompts[1].text.contains("in flight"));
}

#[test]
fn a_closed_request_isnt_typed() {
    let rig = rig();
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    let sending = window.ask(PANEL, "first", Some(&rig.term));
    rig.server.wait_prompts(1);
    window
        .act(PANEL, ThreadAction::Close { id: sending })
        .unwrap();
    hold.release();
    let thread = window.delivered(PANEL, &[Sent]);
    assert_eq!(thread.requests[0].phase, ThreadPhase::Closed);

    rig.set(&rig.term, AgentState::Blocked);
    let queued = window.ask(PANEL, "second", None);
    window.held(PANEL, ThreadHold::Blocked);
    window
        .act(PANEL, ThreadAction::Close { id: queued })
        .unwrap();
    rig.set(&rig.term, AgentState::Idle);
    rig.stays_at(1);
}

#[test]
fn the_first_answer_wins() {
    let mut rig = rig();
    let mut thread = Thread::new(rig.home.clone(), PANEL.to_owned());
    add_request(&mut thread, 7, "why?", None, None, 10).unwrap();
    take_prompt(&mut thread, "Checks", 16_384).unwrap();
    finish_send(&mut thread, 7, 0, SendOutcome::Sent);
    let question = Response {
        requests: vec![7],
        phase: ResponsePhase::NeedsReply,
        text: Some("Which?".to_owned()),
        by: None,
    };
    respond(&mut thread, &question, 20).unwrap();
    rig.stop();
    rig.seed(&thread);
    rig.server.restart();

    let mut first = rig.window();
    let mut second = rig.window();
    assert_eq!(
        once_read(|| first.send(PANEL, "this one", None, Some(7))),
        Ok(None)
    );
    assert_eq!(
        second.send(PANEL, "that one", None, Some(7)),
        Err((
            ErrorCode::InvalidRequest,
            "that question was already answered".to_owned()
        ))
    );
    let thread = second.wait(PANEL, |thread| thread.requests[0].messages.len() == 3);
    assert_eq!(texts(&thread), ["why?", "Which?", "this one"]);
}

#[test]
fn a_thread_goes_only_with_its_panel() {
    let rig = rig();
    rig.create(named("removed", markdown("two")));
    rig.create(scratch(named("closed", markdown("three"))));
    rig.create(scratch(named("expired", markdown("four"))));
    let mut window = rig.window();
    for panel in [PANEL, "removed", "closed", "expired"] {
        window.ask(panel, "why?", None);
        window.held(panel, ThreadHold::NoAgent);
    }
    let panels = &rig.server.panels;
    panels.close(&rig.home, PANEL).unwrap();
    window.held(PANEL, ThreadHold::PanelUnavailable);
    panels.close(&rig.home, "closed").unwrap();
    window.removed("closed");
    panels.remove(&rig.home, "removed").unwrap();
    window.removed("removed");
    rig.server.wall.advance(SCRATCH_TTL_MS);
    window.removed("expired");
    // Deleted at once, not hidden.
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 1));
    assert!(
        window.threads[PANEL].is_some(),
        "a closed panel keeps its thread"
    );

    let mut late = rig.window();
    late.held(PANEL, ThreadHold::PanelUnavailable);
    std::thread::sleep(QUIET);
    while let Some(message) = late.client.recv_within(QUIET) {
        late.take(message);
    }
    assert_eq!(late.threads.keys().collect::<Vec<_>>(), [PANEL]);
}

#[test]
fn a_closed_panel_holds_its_queue_until_it_reopens() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.server.panels.close(&rig.home, PANEL).unwrap();
    window.held(PANEL, ThreadHold::PanelUnavailable);
    rig.set(&rig.term, AgentState::Idle);
    rig.stays_at(0);
    window.client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(900),
        space: rig.home.0.clone(),
        panel: PANEL.to_owned(),
        tile: None,
    }));
    window.delivered(PANEL, &[Sent]);
    rig.stays_at(1);
}

#[test]
fn nothing_is_typed_before_the_panel_is_listed() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let listing = rig.stall.stall_list(&rig.home, "panels");
    rig.stop();
    rig.report(&rig.term, AgentState::Idle);
    rig.server.restart();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    rig.stays_at(0);
    listing.release();
    let prompts = rig.server.wait_prompts(1);
    assert!(prompts[0].text.contains("\"Checks\""), "{prompts:?}");
    rig.window().delivered(PANEL, &[Sent]);
    rig.stays_at(1);
}

#[test]
fn a_panel_removed_while_down_takes_its_queue() {
    let mut rig = rig();
    rig.create(scratch(named("temp", markdown("two"))));
    rig.create(scratch(named("broken", markdown("three"))));
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    for panel in [PANEL, "temp", "broken"] {
        window.ask(panel, "why?", Some(&rig.term));
        window.held(panel, ThreadHold::Blocked);
    }
    assert!(wait_until(ANSWER_WAIT, || rig.server.scratch.dirs().len()
        == 2
        && rig.server.scratch.dirs().iter().all(|dir| rig
            .server
            .scratch
            .bytes(dir, "panel.json")
            .is_some())));
    rig.stop();
    for file in ["panel.json", "content.md"] {
        rig.store
            .remove_quiet(&rig.home, &format!("panels/{PANEL}/{file}"));
    }
    for dir in rig.server.scratch.dirs() {
        if dir.panel == "broken" {
            rig.server.scratch.put(&dir, "panel.json", b"{".to_vec());
        } else {
            futures::executor::block_on(combined::ports::ScratchStore::remove(
                &*rig.server.scratch,
                &dir,
            ))
            .unwrap();
        }
    }
    rig.report(&rig.term, AgentState::Idle);
    rig.server.restart();
    let mut window = rig.window();
    std::thread::sleep(QUIET);
    while let Some(message) = window.client.recv_within(QUIET) {
        window.take(message);
    }
    // All three are gone, so they are hidden: pushed as none, and kept.
    assert!(window.threads.values().all(Option::is_none));
    assert_eq!(thread_files(&rig.threads_dir()), 3);
    rig.server.wall.advance(HIDDEN_THREAD_MS);
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 0));
    rig.stays_at(0);
}

/// Deletes the panel's files and has the daemon read that.
fn lose_folder(rig: &mut Rig) {
    rig.stop();
    for file in ["panel.json", "content.md"] {
        rig.store
            .remove_quiet(&rig.home, &format!("panels/{PANEL}/{file}"));
    }
    rig.server.restart();
}

#[test]
fn a_thread_hides_with_its_panel_and_comes_back_with_it() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let draft = window.draft(PANEL, "note");
    lose_folder(&mut rig);
    rig.report(&rig.term, AgentState::Idle);
    std::thread::sleep(QUIET);
    rig.stays_at(0);

    // Part of a day on, and across another restart, it is still there.
    rig.server.wall.advance(HIDDEN_THREAD_MS - 60_000);
    rig.stop();
    rig.server.restart();
    std::thread::sleep(QUIET);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
    rig.stays_at(0);

    rig.stop();
    rig.write_panel(PANEL, "one");
    rig.server.restart();
    let mut window = rig.window();
    let thread = window.delivered(PANEL, &[Sent]);
    assert_eq!(drafts(&thread), [(draft, "note")]);
    rig.stays_at(1);
    line(&rig.prompts()[0], id, "why?");
    // Shown again, the day no longer counts.
    rig.server.wall.advance(HIDDEN_THREAD_MS);
    std::thread::sleep(QUIET);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
}

#[test]
fn past_the_cap_hidden_threads_with_nothing_go_first_then_the_oldest() {
    let mut rig = rig();
    rig.stop();
    rig.server.wall.advance(1_000);
    let now = rig.server.wall.now_unix_ms();
    let gone = |at: usize| {
        let mut thread = Thread::new(rig.home.clone(), format!("gone-{at}"));
        thread.hidden_ms = Some(now - 1_000 + at as u64);
        thread
    };
    // The two oldest hold a request; of the rest, which hold nothing, the oldest two go.
    for at in 0..HIDDEN_THREADS_MAX + 2 {
        let mut thread = gone(at);
        if at < 2 {
            add_request(&mut thread, at as u64 + 1, "why?", None, None, now).unwrap();
        }
        rig.seed(&thread);
    }
    rig.server.restart();
    let dir = rig.threads_dir();
    assert!(wait_until(ANSWER_WAIT, || thread_files(&dir) == HIDDEN_THREADS_MAX));
    let left: Vec<String> = FsThreadStore::new(dir)
        .load()
        .into_iter()
        .map(|thread| thread.panel)
        .collect();
    for (at, kept) in [(0, true), (1, true), (2, false), (3, false), (4, true)] {
        assert_eq!(left.contains(&format!("gone-{at}")), kept, "{at}");
    }
}

#[test]
fn a_thread_hidden_while_the_clock_was_ahead_is_kept_only_a_day() {
    let mut rig = rig();
    rig.stop();
    let now = rig.server.wall.now_unix_ms();
    let mut thread = Thread::new(rig.home.clone(), "gone".to_owned());
    thread.hidden_ms = Some(now + 10 * HIDDEN_THREAD_MS);
    rig.seed(&thread);
    rig.server.restart();
    let dir = rig.threads_dir();
    assert!(wait_until(ANSWER_WAIT, || FsThreadStore::new(dir.clone())
        .load()
        .iter()
        .any(|thread| thread.hidden_ms == Some(now))));
    rig.server.wall.advance(HIDDEN_THREAD_MS);
    assert!(wait_until(ANSWER_WAIT, || thread_files(&dir) == 0));
}

#[test]
fn removing_a_hidden_panel_deletes_its_thread() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    lose_folder(&mut rig);
    std::thread::sleep(QUIET);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
    let _ = rig.server.panels.remove(&rig.home, PANEL);
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 0));
}

/// The thread files written whole. The writer's temp file ends in no `.json`.
fn thread_files(root: &Path) -> usize {
    fs::read_dir(root)
        .into_iter()
        .flatten()
        .flatten()
        .flat_map(|space| fs::read_dir(space.path()).into_iter().flatten().flatten())
        .filter(|file| file.path().extension().is_some_and(|ext| ext == "json"))
        .count()
}

#[test]
fn a_failed_delete_keeps_the_thread() {
    // A scratch close whose delete fails.
    let rig = rig();
    rig.create(scratch(named("temp", markdown("two"))));
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask("temp", "why?", Some(&rig.term));
    window.held("temp", ThreadHold::Blocked);
    rig.server
        .scratch
        .fail_next_remove(StoreError::Unavailable("disk".to_owned()));
    rig.server.panels.close(&rig.home, "temp").unwrap_err();
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .panels
        .get(&rig.home, "temp")
        .is_ok_and(|(_, source)| source == "two")));
    rig.set(&rig.term, AgentState::Idle);
    window.delivered("temp", &[Sent]);
    rig.stays_at(1);

    // A remove that meets a changed file, then one whose delete fails.
    rig.set(&rig.term, AgentState::Blocked);
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let hold = rig
        .stall
        .stall_write(&rig.home, &format!("panels/{PANEL}/content.md"));
    rig.store.write_quiet(
        &rig.home,
        &format!("panels/{PANEL}/content.md"),
        b"changed".to_vec(),
    );
    rig.server.panels.remove(&rig.home, PANEL).unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .panels
        .get(&rig.home, PANEL)
        .is_ok_and(|(_, source)| source == "changed")));
    drop(hold);
    window.held(PANEL, ThreadHold::Blocked);
    rig.store.set_read_only(&rig.home, true);
    rig.server.panels.remove(&rig.home, PANEL).unwrap();
    window.held(PANEL, ThreadHold::PanelUnavailable);
    rig.set(&rig.term, AgentState::Idle);
    rig.stays_at(1);
    assert_eq!(thread_files(&rig.threads_dir()), 2);
}

/// A scratch panel `temp` that shadows a workspace folder written after it, with one request
/// queued for the blocked terminal.
fn shadowing(rig: &Rig) -> Window {
    rig.create(scratch(named("temp", markdown("scratch"))));
    rig.write_panel("temp", "workspace");
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask("temp", "why?", Some(&rig.term));
    window.held("temp", ThreadHold::Blocked);
    window
}

/// Waits until `temp` is the workspace's panel and then finds nothing typed and no thread.
fn workspace_starts_clean(rig: &Rig, window: &mut Window) {
    window.removed("temp");
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .panels
        .get(&rig.home, "temp")
        .is_ok_and(|(_, source)| source == "workspace")));
    rig.set(&rig.term, AgentState::Idle);
    rig.stays_at(0);
    assert_eq!(thread_files(&rig.threads_dir()), 0);
}

#[test]
fn an_ended_scratch_panel_leaves_nothing_to_its_id() {
    // Closed.
    let rig_ = rig();
    let mut window = shadowing(&rig_);
    rig_.server.panels.close(&rig_.home, "temp").unwrap();
    workspace_starts_clean(&rig_, &mut window);

    // Expired.
    let rig_ = rig();
    let mut window = shadowing(&rig_);
    rig_.server.wall.advance(SCRATCH_TTL_MS);
    workspace_starts_clean(&rig_, &mut window);

    // Closed with a delete that fails: the panel and its thread are back.
    let rig_ = rig();
    let mut window = shadowing(&rig_);
    rig_.server
        .scratch
        .fail_next_remove(StoreError::Unavailable("disk".to_owned()));
    rig_.server.panels.close(&rig_.home, "temp").unwrap_err();
    assert!(wait_until(ANSWER_WAIT, || rig_
        .server
        .panels
        .get(&rig_.home, "temp")
        .is_ok_and(|(_, source)| source == "scratch")));
    rig_.set(&rig_.term, AgentState::Idle);
    window.delivered("temp", &[Sent]);
}

#[test]
fn an_unreadable_panel_keeps_its_thread() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.stop();
    rig.store.write_quiet(
        &rig.home,
        &format!("panels/{PANEL}/panel.json"),
        b"{".to_vec(),
    );
    rig.report(&rig.term, AgentState::Idle);
    rig.server.restart();
    let mut window = rig.window();
    window.held(PANEL, ThreadHold::PanelUnavailable);
    rig.stays_at(0);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
}

#[test]
fn a_repaired_panel_keeps_its_queue() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.stop();
    let file = format!("panels/{PANEL}/panel.json");
    rig.store.write_quiet(&rig.home, &file, b"{".to_vec());
    rig.report(&rig.term, AgentState::Idle);
    rig.server.restart();
    let mut window = rig.window();
    window.held(PANEL, ThreadHold::PanelUnavailable);
    rig.stays_at(0);
    rig.store.write_quiet(
        &rig.home,
        &file,
        br#"{"version":1,"renderer":"markdown","title":"Checks"}"#.to_vec(),
    );
    drop(window);
    // The memory store tells a restarted daemon of no change, so the repair is read on the
    // space's next return.
    rig.rest();
    rig.come_back();
    let mut window = rig.window();
    window.delivered(PANEL, &[Sent]);
    rig.stays_at(1);
    line(&rig.prompts()[0], id, "why?");
}

#[test]
fn a_queued_request_outlives_its_spaces_rest() {
    let rig = rig();
    rig.create(named("other", markdown("two")));
    let hold = rig.server.control.hold_sends();
    let mut window = rig.window();
    window.ask("other", "in flight", Some(&rig.term));
    rig.server.wait_prompts(1);
    window.ask(PANEL, "waiting", Some(&rig.term));
    window.held(PANEL, ThreadHold::Busy);
    drop(window);
    rig.rest();
    hold.release();
    rig.stays_at(1);
    assert_eq!(thread_files(&rig.threads_dir()), 2);
    let listing = rig.stall.stall_list(&rig.home, "panels");
    rig.come_back();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    rig.stays_at(1);
    listing.release();
    let prompts = rig.server.wait_prompts(2);
    assert!(prompts[1].text.contains("waiting") && !prompts[1].text.contains("in flight"));
    let mut window = rig.window();
    window.delivered(PANEL, &[Sent]);
    window.delivered("other", &[Sent]);
    rig.stays_at(2);
}

#[test]
fn a_panel_deleted_while_its_space_rests_takes_its_queue() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    drop(window);
    rig.rest();
    for file in ["panel.json", "content.md"] {
        rig.store
            .remove_quiet(&rig.home, &format!("panels/{PANEL}/{file}"));
    }
    rig.report(&rig.term, AgentState::Idle);
    rig.stays_at(0);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
    rig.come_back();
    std::thread::sleep(QUIET);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
    rig.stays_at(0);
    rig.server.wall.advance(HIDDEN_THREAD_MS);
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 0));
    rig.stays_at(0);
}

#[test]
fn a_restart_in_an_unused_space_keeps_the_queue() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    drop(window);
    rig.stop();
    let away = rig.folder("away");
    rig.server
        .control
        .set_foreground_cwd(&rig.term, Some(&away));
    rig.report(&rig.term, AgentState::Idle);
    rig.server.restart();
    rig.server.wait_terminal_in_space(&rig.term, &SpaceId(away));
    rig.stays_at(0);
    assert_eq!(thread_files(&rig.threads_dir()), 1);
    rig.come_back();
    rig.server.wait_prompts(1);
    rig.window().delivered(PANEL, &[Sent]);
    rig.stays_at(1);
}

#[test]
fn a_send_into_a_space_coming_back_is_accepted() {
    let rig = rig();
    drop(rig.window());
    rig.server.control.lose(&rig.term);
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .panels
        .inactive_spaces()
        .unwrap()
        .contains(&rig.home)));
    rig.unused.advance(WATCH_GRACE.0);
    assert!(wait_until(ANSWER_WAIT, || !rig.store.is_watched(&rig.home)));

    // A space is listed again with a terminal in it, and its watch takes a while.
    let watch = rig.stall.stall_watch(&rig.home);
    let term = rig.server.spawn_terminal();
    rig.server.wait_terminal_in_space(&term, &rig.home);
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    let mut window = rig.window();
    window.ask(PANEL, "why?", None);
    window.held(PANEL, ThreadHold::PanelUnavailable);
    watch.release();
    window.held(PANEL, ThreadHold::NoAgent);
    rig.stays_at(0);
}

#[test]
fn a_watch_gets_every_thread() {
    let rig = rig();
    rig.create(named("other", markdown("two")));
    let mut window = rig.window();
    window.ask(PANEL, "first", None);
    window.ask("other", "second", None);
    for _ in 0..2 {
        // `watch_panels` fails on a thread that comes before the panels.
        let mut late = rig.window();
        late.held(PANEL, ThreadHold::NoAgent);
        late.held("other", ThreadHold::NoAgent);
    }
    // The same connection watching again is sent them again.
    window.threads.clear();
    window
        .client
        .send(&ClientMessage::WatchLayout(combine_protocol::WatchLayout {
            request: RequestId(900),
            space: rig.home.0.clone(),
        }));
    window.held(PANEL, ThreadHold::NoAgent);
    window.held("other", ThreadHold::NoAgent);
}

#[test]
fn a_request_needs_a_watched_panel() {
    let rig = rig();
    let unwatched = |panel: &str| {
        (
            ErrorCode::InvalidRequest,
            format!("the connection doesn't watch that space{panel}"),
        )
    };
    let mut idle = Window {
        client: WireClient::open(&rig.server.socket).0,
        space: rig.home.0.clone(),
        threads: BTreeMap::new(),
        requests: 1,
        differed: false,
    };
    assert_eq!(idle.send(PANEL, "why?", None, None), Err(unwatched("")));
    assert_eq!(
        idle.act(PANEL, ThreadAction::Close { id: 1 }),
        Err(unwatched(""))
    );

    let mut window = rig.window();
    assert_eq!(
        window.send("nothing", "why?", None, None),
        Err((
            ErrorCode::UnknownPanel,
            "the space has no panel nothing".to_owned()
        ))
    );
    rig.server.panels.close(&rig.home, PANEL).unwrap();
    assert_eq!(
        window.send(PANEL, "why?", None, None),
        Err((
            ErrorCode::UnknownPanel,
            "the panel checks can't be read now".to_owned()
        ))
    );
    rig.create(named("other", markdown("two")));
    assert_eq!(
        window.send("other", "", None, None).unwrap_err().0,
        ErrorCode::InvalidRequest
    );
    assert_eq!(thread_files(&rig.threads_dir()), 0);
}

#[test]
fn a_request_that_cant_be_stored_isnt_typed() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    let folder = rig.threads_dir().join(rig.home.sha256_hex());
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 1));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    rig.set(&rig.term, AgentState::Idle);
    let thread = window.held(PANEL, ThreadHold::NotSaved);
    assert_eq!(deliveries(&thread), [Queued]);
    rig.stays_at(0);

    // The daemon stops with the folder still unwritable: the disk has the message as queued.
    rig.stop();
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    rig.server.restart();
    let mut window = rig.window();
    window.delivered(PANEL, &[Sent]);
    rig.stays_at(1);

    // Writable again while the daemon runs: the request goes by itself.
    rig.set(&rig.term, AgentState::Blocked);
    window.ask(PANEL, "again", None);
    window.held(PANEL, ThreadHold::Blocked);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    rig.set(&rig.term, AgentState::Idle);
    window.held(PANEL, ThreadHold::NotSaved);
    rig.stays_at(1);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    window.delivered(PANEL, &[Sent, Sent]);
    rig.stays_at(2);
}

#[test]
fn a_queued_write_is_kept_through_shutdown() {
    let mut rig = rig();
    let mut window = rig.window();
    window.ask(PANEL, "why?", None);
    let folder = rig.threads_dir().join(rig.home.sha256_hex());
    assert!(wait_until(ANSWER_WAIT, || thread_files(&rig.threads_dir()) == 1));
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o500)).unwrap();
    window.ask(PANEL, "kept", None);
    fs::set_permissions(&folder, fs::Permissions::from_mode(0o700)).unwrap();
    rig.server.restart();
    let thread = rig.window().held(PANEL, ThreadHold::NoAgent);
    assert_eq!(texts(&thread), ["why?", "kept"]);
}

#[test]
fn comments_past_one_prompt_follow_in_order() {
    for (count, bytes, first, more) in [
        (25, 10, 20, " 5 more comments follow in later messages."),
        (3, 6_000, 2, " 1 more comment follows in the next message."),
    ] {
        let rig = rig();
        let mut window = rig.window();
        let ids: Vec<u64> = (0..count)
            .map(|_| window.draft(PANEL, &"x".repeat(bytes)))
            .rev()
            .collect();
        window.send_drafts(PANEL, &ids, Some(&rig.term));
        window.delivered(PANEL, &vec![Sent; count]);
        let prompts = rig.prompts();
        assert_eq!(prompts.len(), 2);
        assert_eq!(comments(&prompts[0], &ids), ids[..first]);
        assert_eq!(comments(&prompts[1], &ids), ids[first..]);
        assert!(
            prompts[0].text.contains(more),
            "{}",
            &prompts[0].text[..900]
        );
        assert!(!prompts[1].text.contains("follow"));
    }
}

#[test]
fn drafts_survive_a_restart_untyped() {
    let mut rig = rig();
    let mut window = rig.window();
    window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    let id = window.draft(PANEL, "kept");
    let before = window.wait(PANEL, |thread| thread.drafts.len() == 1);
    drop(window);
    rig.server.restart();

    let mut window = rig.window();
    let after = window.wait(PANEL, |thread| thread.drafts.len() == 1);
    assert_eq!(after.drafts, before.drafts);
    assert_eq!(drafts(&after), [(id, "kept")]);
    rig.stays_at(1);
}

#[test]
fn every_watcher_sees_drafts() {
    let rig = rig();
    let mut first = rig.window();
    let mut second = rig.window();
    let id = first.draft(PANEL, "one");
    let seen = second.wait(PANEL, |thread| !thread.drafts.is_empty());
    assert_eq!(drafts(&seen), [(id, "one")]);
    assert_eq!(seen.drafts[0].anchor, anchor());

    assert_eq!(first.save(PANEL, Some(id), None, "two"), Ok(Some(id)));
    assert_eq!(second.save(PANEL, Some(id), None, "three"), Ok(Some(id)));
    for window in [&mut first, &mut second] {
        window.wait(PANEL, |thread| drafts(thread) == [(id, "three")]);
    }
    first.act(PANEL, ThreadAction::Remove { id }).unwrap();
    second.wait(PANEL, |thread| thread.drafts.is_empty());
    let (code, _) = second.save(PANEL, Some(id), None, "late").unwrap_err();
    assert_eq!(code, ErrorCode::InvalidRequest);
    rig.stays_at(0);
}

#[test]
fn comments_wait_for_an_agent() {
    let rig = rig();
    let mut window = rig.window();
    let one = window.draft(PANEL, "first");
    let two = window.draft(PANEL, "second");
    window.send_drafts(PANEL, &[one, two], None);
    window.wait(PANEL, |thread| {
        thread.drafts.is_empty() && thread.hold == Some(ThreadHold::NoAgent)
    });
    rig.stays_at(0);
    window.release(PANEL, &[], &rig.term);
    let thread = window.delivered(PANEL, &[Sent, Sent]);
    assert_eq!(thread.requests[0].anchor, Some(anchor()));
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert_eq!(comments(&prompts[0], &[two, one]), [one, two]);
}

#[test]
fn a_held_comment_keeps_its_thread() {
    let rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let reviewed = Anchor::Diff(DiffAnchor {
        about: Some(AboutThread {
            url: Some("https://git.example/r1".to_owned()),
            said: vec![Said {
                author: "ann".to_owned(),
                text: "Clamp it to the cap?".to_owned(),
                cut: false,
            }],
            left: 2,
        }),
        ..diff_anchor()
    });
    window
        .save(PANEL, None, Some(reviewed.clone()), "Address this.")
        .unwrap();
    let thread = window.wait(PANEL, |thread| !thread.drafts.is_empty());
    assert_eq!(thread.drafts[0].anchor, reviewed);
    window.send_drafts(PANEL, &[thread.drafts[0].id], Some(&rig.term));
    let thread = window.held(PANEL, ThreadHold::Blocked);
    assert_eq!(thread.requests[0].anchor, Some(reviewed.clone()));
    rig.stays_at(0);
    rig.set(&rig.term, AgentState::Idle);
    let thread = window.delivered(PANEL, &[Sent]);
    assert_eq!(thread.requests[0].anchor, Some(reviewed));
    rig.stays_at(1);
    let typed = "\nIt is about a review thread. Its link, and what the reviewers wrote:\n\
                 | https://git.example/r1\n\
                 | \"ann\": Clamp it to the cap?\n\
                 | … 2 more comments not shown\n\
                 The comment: Address this.";
    assert_eq!(rig.prompts()[0].text.matches(typed).count(), 1);
}

fn passage() -> PassageAnchor {
    PassageAnchor {
        file: None,
        start: 41,
        end: 43,
        text: "We wait twice as long.".to_owned(),
        cut: false,
        before: "Try again. ".to_owned(),
        after: String::new(),
        only: Only {
            text: true,
            before: true,
            after: true,
            both: true,
            gap: true,
        },
        lost: false,
        whole: true,
        of: None,
    }
}

fn passage_of_text() -> PassageAnchor {
    PassageAnchor {
        of: Some(ItemText {
            subject: Subject {
                id: "0123456789abcdef".to_owned(),
                label: "acme/widgets#12".to_owned(),
                worktree: None,
            },
            part: TextPart::Comment,
            id: Some("IC_1".to_owned()),
            author: Some("ann".to_owned()),
            url: Some("https://example.com/1".to_owned()),
        }),
        ..passage()
    }
}

fn part() -> Anchor {
    Anchor::Part(PartAnchor {
        kind: PartKind::Node,
        id: "B".to_owned(),
        text: "Retry?".to_owned(),
        cut: false,
        lost: false,
        note: Some(NoteBlock {
            file: None,
            start: 3,
            end: 9,
            hash: "0123456789abcdef".to_owned(),
            before: "Try again. ".to_owned(),
            after: String::new(),
            once: true,
            between: false,
            alone: true,
            relabelled: false,
        }),
    })
}

#[test]
fn a_held_passage_keeps_its_place() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Blocked);
    let mut window = rig.window();
    let on_text = window
        .save(
            PANEL,
            None,
            Some(Anchor::Passage(passage())),
            "Say how long.",
        )
        .unwrap()
        .unwrap();
    let on_part = window
        .save(PANEL, None, Some(part()), "Say when.")
        .unwrap()
        .unwrap();
    let action = ThreadAction::SendDrafts {
        drafts: vec![
            DraftSend {
                id: on_text,
                place: DraftPlace::At {
                    start: 50,
                    end: 50,
                    section: 0,
                    blob: None,
                },
            },
            DraftSend {
                id: on_part,
                place: DraftPlace::Relabelled { start: 5, end: 12 },
            },
        ],
        terminal: Some(rig.term.clone()),
    };
    window.act(PANEL, action).unwrap();
    let thread = window.held(PANEL, ThreadHold::Blocked);
    let moved = Anchor::Passage(PassageAnchor {
        start: 50,
        end: 50,
        ..passage()
    });
    assert_eq!(thread.requests[0].anchor, Some(moved.clone()));
    rig.stays_at(0);
    rig.set(&rig.term, AgentState::Idle);
    window.delivered(PANEL, &[Sent, Sent]);
    let typed = format!(
        "\n[request {on_text}] A comment on the panel's Markdown source, line 50:\n\
         | We wait twice as long.\n\
         | (after \"Try again. \")\n\
         The comment: Say how long.\n\
         [request {on_part}] A comment on node \"B\" of the Mermaid diagram in the panel's Markdown \
         source, lines 5-12, which had this label when the user wrote this and has another now:\n\
         | Retry?\n\
         The comment: Say when."
    );
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].text.ends_with(&typed), "{}", prompts[0].text);

    // Nothing sent is typed again after a restart, and a draft waits as before.
    let kept = window
        .save(PANEL, None, Some(part()), "Later.")
        .unwrap()
        .unwrap();
    window.wait(PANEL, |thread| drafts(thread) == [(kept, "Later.")]);
    drop(window);
    rig.server.restart();
    let mut window = rig.window();
    let thread = window.wait(PANEL, |thread| drafts(thread) == [(kept, "Later.")]);
    assert_eq!(thread.drafts[0].anchor, part());
    assert_eq!(thread.requests[0].anchor, Some(moved));
    rig.stays_at(1);
}

/// Every part of a text comes back as it was saved, also after a restart, and the agent gets it.
#[test]
fn a_passage_of_an_issues_text_is_typed_with_its_author() {
    let mut rig = rig();
    rig.set(&rig.term, AgentState::Idle);
    let mut window = rig.window();
    let mut review = passage_of_text();
    let of = review.of.as_mut().unwrap();
    (of.part, of.author, of.url) = (TextPart::Review, None, None);
    let mut description = passage_of_text();
    let of = description.of.as_mut().unwrap();
    (of.part, of.id, of.author) = (TextPart::Description, None, None);
    let anchors = [passage_of_text(), review, description].map(Anchor::Passage);
    let ids: Vec<u64> = anchors
        .iter()
        .map(|anchor| {
            window
                .save(PANEL, None, Some(anchor.clone()), "Say how long.")
                .unwrap()
                .unwrap()
        })
        .collect();
    let thread = window.wait(PANEL, |thread| thread.drafts.len() == 3);
    for (draft, anchor) in thread.drafts.iter().zip(&anchors) {
        assert_eq!(draft.anchor, *anchor);
    }
    drop(window);
    rig.server.restart();
    let mut window = rig.window();
    let thread = window.wait(PANEL, |thread| thread.drafts.len() == 3);
    for (draft, anchor) in thread.drafts.iter().zip(&anchors) {
        assert_eq!(draft.anchor, *anchor);
    }
    let action = ThreadAction::SendDrafts {
        drafts: vec![DraftSend {
            id: ids[0],
            place: DraftPlace::Lost,
        }],
        terminal: Some(rig.term.clone()),
    };
    once_read(|| window.act(PANEL, action.clone())).unwrap();
    window.delivered(PANEL, &[Sent]);
    let typed = format!(
        "\n[request {}] A comment on a passage of a comment on \"acme/widgets#12\", as it was when \
         the user wrote this; the text has changed since. Its link, and what its author wrote:\n\
         | https://example.com/1\n\
         | \"ann\": We wait twice as long.\n\
         | (after \"Try again. \")\n\
         The comment: Say how long.",
        ids[0]
    );
    let prompts = rig.prompts();
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].text.ends_with(&typed), "{}", prompts[0].text);
}

#[test]
fn a_bad_passage_is_refused() {
    let rig = rig();
    let mut window = rig.window();
    let blank = Anchor::Passage(PassageAnchor {
        text: " \n".to_owned(),
        ..passage()
    });
    let outside = Anchor::Passage(PassageAnchor {
        file: Some("../plan.md".to_owned()),
        ..passage()
    });
    let of_both = Anchor::Passage(PassageAnchor {
        file: Some("docs/plan.md".to_owned()),
        ..passage_of_text()
    });
    for anchor in [blank, outside, of_both] {
        let (code, _) = window.save(PANEL, None, Some(anchor), "why?").unwrap_err();
        assert_eq!(code, ErrorCode::InvalidRequest);
    }
    // A Mermaid panel's own diagram has no lines.
    let Anchor::Part(alone) = part() else {
        unreachable!()
    };
    let alone = Anchor::Part(PartAnchor {
        note: None,
        ..alone
    });
    let id = window
        .save(PANEL, None, Some(alone), "why?")
        .unwrap()
        .unwrap();
    let action = ThreadAction::SendDrafts {
        drafts: vec![DraftSend {
            id,
            place: DraftPlace::At {
                start: 1,
                end: 1,
                section: 0,
                blob: None,
            },
        }],
        terminal: Some(rig.term.clone()),
    };
    let (code, _) = window.act(PANEL, action).unwrap_err();
    assert_eq!(code, ErrorCode::InvalidRequest);
    let thread = window.wait(PANEL, |thread| !thread.drafts.is_empty());
    assert_eq!(drafts(&thread), [(id, "why?")]);
    rig.stays_at(0);
}

#[test]
fn a_bad_anchor_is_refused() {
    let rig = rig();
    let mut window = rig.window();
    let line = diff_anchor().lines[0].clone();
    let bad = [
        DiffAnchor {
            path: "a\nb".to_owned(),
            ..diff_anchor()
        },
        DiffAnchor {
            start: 14,
            ..diff_anchor()
        },
        DiffAnchor {
            end: 100,
            lines: vec![line.clone(); 21],
            ..diff_anchor()
        },
        DiffAnchor {
            path: "p".repeat(1_023),
            ..diff_anchor()
        },
        DiffAnchor {
            blob: Some("xyz1".to_owned()),
            ..diff_anchor()
        },
        DiffAnchor {
            lines: vec![QuotedLine {
                text: "x".repeat(401),
                ..line
            }],
            ..diff_anchor()
        },
        DiffAnchor {
            about: Some(AboutThread {
                url: None,
                said: Vec::new(),
                left: 1,
            }),
            ..diff_anchor()
        },
    ];
    for anchor in bad {
        let refused = window.save(PANEL, None, Some(Anchor::Diff(anchor)), "why?");
        assert_eq!(refused.unwrap_err().0, ErrorCode::InvalidRequest);
    }
    for (id, anchor) in [(None, None), (Some(1), Some(anchor()))] {
        let refused = window.save(PANEL, id, anchor, "why?");
        assert_eq!(refused.unwrap_err().0, ErrorCode::InvalidRequest);
    }
    window
        .save(
            PANEL,
            None,
            Some(Anchor::Diff(DiffAnchor {
                path: "p".repeat(1_022),
                lost: true,
                ..diff_anchor()
            })),
            "fits",
        )
        .unwrap();
    let thread = window.wait(PANEL, |thread| !thread.drafts.is_empty());
    assert_eq!(thread.drafts.len(), 1);
    let Anchor::Diff(kept) = &thread.drafts[0].anchor else {
        panic!("{thread:?}");
    };
    assert!(!kept.lost);
}

#[test]
fn drafts_go_only_with_their_panel() {
    let rig = rig();
    rig.create(named("removed", markdown("two")));
    let mut window = rig.window();
    let kept = window.draft(PANEL, "kept");
    window.draft("removed", "dropped");
    let files = || thread_files(&rig.threads_dir());
    assert!(wait_until(ANSWER_WAIT, || files() == 2));

    rig.server.panels.close(&rig.home, PANEL).unwrap();
    rig.server.panels.remove(&rig.home, "removed").unwrap();
    window.removed("removed");
    assert!(wait_until(ANSWER_WAIT, || files() == 1));
    let mut late = rig.window();
    let thread = late.wait(PANEL, |thread| !thread.drafts.is_empty());
    assert_eq!(drafts(&thread), [(kept, "kept")]);
}

#[test]
fn drafts_need_a_watched_space_and_a_panel_in_sight() {
    let rig = rig();
    let mut window = rig.window();
    let draft = window.draft(PANEL, "and this?");
    let mut idle = Window {
        client: WireClient::open(&rig.server.socket).0,
        space: rig.home.0.clone(),
        threads: BTreeMap::new(),
        requests: 1,
        differed: false,
    };
    let unwatched = idle.save(PANEL, None, Some(anchor()), "why?");
    assert_eq!(unwatched.unwrap_err().0, ErrorCode::InvalidRequest);
    let unknown = window.save("nothing", None, Some(anchor()), "why?");
    assert_eq!(unknown.unwrap_err().0, ErrorCode::UnknownPanel);
    let send = ThreadAction::SendDrafts {
        drafts: vec![DraftSend {
            id: draft,
            place: DraftPlace::Unchecked,
        }],
        terminal: None,
    };
    assert_eq!(
        window.act("nothing", send).unwrap_err().0,
        ErrorCode::UnknownPanel
    );
}

#[test]
fn a_comment_saved_again_after_a_drop_is_stored_once() {
    let mut rig = rig();
    let agent = rig.agent(AgentState::Idle);
    let key = new_key();

    // The connection drops with the save on its way, then again with a second one unread.
    rig.window().post(PANEL, &key, "first words", true);
    let mut window = rig.window();
    window.post(PANEL, &key, "first words", true);
    let (id, differs) = window.keyed(PANEL, &key, "second words", true);
    assert!(!differs);
    let thread = window.wait(PANEL, |thread| {
        drafts(thread).first().map(|draft| draft.1) == Some("second words")
    });
    assert_eq!(drafts(&thread), [(id, "second words")]);

    // The key is on disk with the draft.
    drop(window);
    rig.server.restart();
    let mut window = rig.window();
    assert_eq!(window.keyed(PANEL, &key, "third words", true), (id, false));
    let thread = window.wait(PANEL, |thread| {
        drafts(thread).first().map(|draft| draft.1) == Some("third words")
    });
    assert_eq!(drafts(&thread), [(id, "third words")]);

    // A send made again is no error and types nothing more.
    window.send_drafts(PANEL, &[id], Some(&agent));
    window.send_drafts(PANEL, &[id], Some(&agent));
    window.delivered(PANEL, &[Sent]);
    // The words that were sent are plain success; others are said to differ.
    assert_eq!(window.keyed(PANEL, &key, "third words", true), (id, false));
    assert_eq!(window.keyed(PANEL, &key, "late words", true), (id, true));
    assert_eq!(
        window.save(PANEL, Some(id), None, "third words"),
        Ok(Some(id))
    );
    assert!(!window.differed);
    assert_eq!(
        window.save(PANEL, Some(id), None, "late words"),
        Ok(Some(id))
    );
    assert!(window.differed);
    rig.stays_at(1);

    // And it is on the request made from it.
    drop(window);
    rig.server.restart();
    let mut window = rig.window();
    assert_eq!(window.keyed(PANEL, &key, "late words", true), (id, true));
    let thread = window.wait(PANEL, |thread| !thread.requests.is_empty());
    assert_eq!(texts(&thread), ["third words"]);
    assert!(thread.drafts.is_empty(), "{:?}", thread.drafts);
}

#[test]
fn a_request_asked_again_after_a_drop_is_typed_once() {
    let mut rig = rig();
    let agent = rig.agent(AgentState::Idle);
    let mut window = rig.window();
    window.ask(PANEL, "an earlier one", Some(&agent));
    window.delivered(PANEL, &[Sent]);

    let key = new_key();
    window.post(PANEL, &key, "Rename this step", false);
    drop(window);
    let mut window = rig.window();
    let (id, differs) = window.keyed(PANEL, &key, "Rename this step", false);
    assert!(!differs);
    assert_eq!(
        window.keyed(PANEL, &key, "Rename that step", false),
        (id, true)
    );
    rig.set(&agent, AgentState::Working);
    rig.set(&agent, AgentState::Idle);
    window.delivered(PANEL, &[Sent, Sent]);
    drop(window);
    rig.server.restart();
    let mut window = rig.window();
    assert_eq!(
        window.keyed(PANEL, &key, "Rename this step", false),
        (id, false)
    );
    let thread = window.wait(PANEL, |thread| !thread.requests.is_empty());
    assert_eq!(thread.requests.len(), 2);
    rig.stays_at(2);
}

#[test]
fn a_new_comment_or_request_names_a_key() {
    let rig = rig();
    let mut window = rig.window();
    for key in ["", "0123", &"g".repeat(32), &"0".repeat(33)] {
        for comment in [true, false] {
            let request = window.post(PANEL, key, "why?", comment);
            let refused = window.reply(request).unwrap_err();
            assert_eq!(refused.0, ErrorCode::InvalidRequest, "{key:?}");
        }
    }
}

/// A window that watches terminals, and the questions it was last sent.
struct Watcher {
    client: WireClient,
    questions: Option<Questions>,
}

impl Watcher {
    /// Watches terminals: what comes before the first list of them is taken.
    fn open(socket: &Path) -> Watcher {
        let (mut client, _) = WireClient::open(socket);
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        let mut watcher = Watcher {
            client,
            questions: None,
        };
        while !matches!(watcher.next(), DaemonMessage::Terminals(_)) {}
        watcher
    }

    fn next(&mut self) -> DaemonMessage {
        let message = self.client.recv();
        if let DaemonMessage::Questions(questions) = &message {
            self.questions = Some(questions.clone());
        }
        message
    }

    fn answer(&mut self, message: AnswerQuestion) -> Result<(), (ErrorCode, String)> {
        let request = message.request;
        self.client.send(&ClientMessage::AnswerQuestion(message));
        loop {
            match self.next() {
                DaemonMessage::QuestionAnswered(done) if done.request == request => return Ok(()),
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    return Err((error.code, error.message))
                }
                _ => {}
            }
        }
    }

    fn wait(&mut self, until: impl Fn(&Questions) -> bool) -> Questions {
        loop {
            if let Some(questions) = self.questions.as_ref().filter(|list| until(list)) {
                return questions.clone();
            }
            self.next();
        }
    }
}

fn asks(rig: &Rig, request: u64, text: &str) {
    let args = RespondArgs {
        panel: PANEL.to_owned(),
        requests: vec![request],
        phase: ResponsePhase::NeedsReply,
        text: Some(text.to_owned()),
        by: Some(rig.term.clone()),
    };
    rig.server.panels.respond(&rig.home, args).unwrap();
}

/// A thread with `count` questions, numbered from `first`, as a daemon left it.
fn asked(rig: &Rig, panel: &str, first: u64, count: u64) -> Thread {
    let mut thread = Thread::new(rig.home.clone(), panel.to_owned());
    for id in first..first + count {
        add_request(&mut thread, id, "why?", None, None, id).unwrap();
        take_prompt(&mut thread, "Checks", 16_384).unwrap();
        finish_send(&mut thread, id, 0, SendOutcome::Sent);
        let question = Response {
            requests: vec![id],
            phase: ResponsePhase::NeedsReply,
            text: Some("Which?".to_owned()),
            by: None,
        };
        respond(&mut thread, &question, id).unwrap();
    }
    thread
}

#[test]
fn a_question_reaches_every_watching_window_until_it_is_answered() {
    let rig = rig();
    let mut early = Watcher::open(&rig.server.socket);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    // A request that only waits for the agent is no question, and none was ever sent.
    assert_eq!(early.questions, None);

    asks(&rig, id, "Three\n or\u{7} five?");
    let listed = early.wait(|list| list.total == 1);
    let question = &listed.questions[0];
    assert_eq!(
        (
            question.space.as_str(),
            question.panel.as_str(),
            question.request
        ),
        (rig.home.0.as_str(), PANEL, id)
    );
    assert_eq!(
        (question.title.as_deref(), question.text.as_str()),
        (Some("Checks"), "Three\n or  five?")
    );
    assert!(!question.closed);
    let agent = question.agent.as_ref().unwrap();
    assert_eq!(
        (&agent.terminal, agent.app.as_str(), agent.presence),
        (&rig.term, APP, OwnerPresence::Here)
    );

    // Before the `terminals`, so that a window knows at its first one that it has the list.
    let late = Watcher::open(&rig.server.socket);
    assert_eq!(late.questions, Some(listed));

    assert_eq!(window.send(PANEL, "five", None, Some(id)), Ok(None));
    let listed = early.wait(|list| list.total == 0);
    assert_eq!(listed.questions, []);
}

#[test]
fn a_closed_panel_keeps_its_question() {
    let rig = rig();
    let mut watcher = Watcher::open(&rig.server.socket);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    asks(&rig, id, "Which?");
    watcher.wait(|list| list.total == 1);

    rig.server.panels.close(&rig.home, PANEL).unwrap();
    watcher.wait(|list| list.total == 1 && list.questions[0].closed);
    window.client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(900),
        space: rig.home.0.clone(),
        panel: PANEL.to_owned(),
        tile: None,
    }));
    watcher.wait(|list| list.total == 1 && !list.questions[0].closed);
    rig.server.panels.remove(&rig.home, PANEL).unwrap();
    watcher.wait(|list| list.total == 0);
}

#[test]
fn a_question_of_a_hidden_panel_or_an_unlisted_space_is_left_out() {
    let mut rig = rig();
    let thread = asked(&rig, PANEL, 7, 1);
    rig.stop();
    rig.seed(&thread);
    rig.server.restart();
    let mut watcher = Watcher::open(&rig.server.socket);
    watcher.wait(|list| list.total == 1);

    let away = rig.folder("away");
    rig.move_terminal(&away);
    watcher.wait(|list| list.total == 0);
    rig.come_back();
    watcher.wait(|list| list.total == 1);

    lose_folder(&mut rig);
    let mut watcher = Watcher::open(&rig.server.socket);
    std::thread::sleep(QUIET);
    // It may have had the list before the folder was found gone.
    while let Some(message) = watcher.client.recv_within(QUIET) {
        if let DaemonMessage::Questions(list) = message {
            watcher.questions = Some(list);
        }
    }
    assert!(watcher.questions.is_none_or(|list| list.total == 0));
    rig.stop();
    rig.write_panel(PANEL, "one");
    rig.server.restart();
    Watcher::open(&rig.server.socket).wait(|list| list.total == 1);
}

#[test]
fn a_restart_keeps_a_question_and_the_thread_keeps_the_panels_title() {
    let mut rig = rig();
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    asks(&rig, id, "Which?");
    rig.stop();
    let stored = FsThreadStore::new(rig.threads_dir()).load();
    assert_eq!(stored[0].title.as_deref(), Some("Checks"));
    rig.server.restart();
    Watcher::open(&rig.server.socket)
        .wait(|list| list.total == 1 && list.questions[0].title.as_deref() == Some("Checks"));
}

#[test]
fn a_hundred_of_the_oldest_questions_are_sent_and_all_are_counted() {
    let mut rig = rig();
    rig.create(named("second", markdown("two")));
    let threads = [
        asked(&rig, PANEL, 100, 50),
        asked(&rig, "second", 1, 50),
        asked(&rig, "third", 200, 1),
    ];
    rig.create(named("third", markdown("three")));
    rig.stop();
    threads.iter().for_each(|thread| rig.seed(thread));
    rig.server.restart();

    let listed = Watcher::open(&rig.server.socket).wait(|list| list.total == 101);

    let ids: Vec<u64> = listed.questions.iter().map(|one| one.request).collect();
    let oldest: Vec<u64> = (1..51).chain(100..150).collect();
    assert_eq!(ids, oldest);
}

/// An answer to the first question of a request.
fn answers(rig: &Rig, panel: &str, question: u64, text: &str) -> AnswerQuestion {
    AnswerQuestion {
        request: RequestId(500),
        space: rig.home.0.clone(),
        panel: panel.to_owned(),
        question,
        asking: 1,
        terminal: rig.term.clone(),
        text: text.to_owned(),
    }
}

/// From a window that watches no space.
#[test]
fn a_question_is_answered_from_the_list_once() {
    let rig = rig();
    let mut watcher = Watcher::open(&rig.server.socket);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    let early = watcher.answer(answers(&rig, PANEL, id, "five"));
    let answered = Err((
        ErrorCode::InvalidRequest,
        "that question was already answered".to_owned(),
    ));
    assert_eq!(early, answered, "nothing was asked");
    asks(&rig, id, "Three\nor five?");
    watcher.wait(|list| list.total == 1);
    let (code, _) = watcher.answer(answers(&rig, PANEL, id, "")).unwrap_err();
    assert_eq!(code, ErrorCode::InvalidRequest);
    let second = watcher.answer(answers(&rig, PANEL, id + 100, "five"));
    assert_eq!(second.unwrap_err().0, ErrorCode::InvalidRequest);
    for panel in ["none", ".item/1", ".answer/1"] {
        let refused = watcher.answer(answers(&rig, panel, id, "five"));
        assert_eq!(refused.unwrap_err().0, ErrorCode::UnknownPanel);
    }

    assert_eq!(
        watcher.answer(answers(&rig, PANEL, id, "five\nor six")),
        Ok(())
    );
    assert_eq!(
        watcher.answer(answers(&rig, PANEL, id, "five\nor six")),
        answered
    );
    watcher.wait(|list| list.total == 0);
    window.delivered(PANEL, &[Sent, Sent]);
    rig.server.wait_prompts(2);
    std::thread::sleep(QUIET);
    let prompts = rig.server.control.prompts();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    let typed = format!("\n[request {id}, answer to the question] five\nor six");
    assert!(prompts[1].text.contains(&typed), "{}", prompts[1].text);

    let mut blind = Watcher::open(&rig.server.socket);
    blind.client = WireClient::open(&rig.server.socket).0;
    asks(&rig, id, "Sure?");
    let (_, why) = blind.answer(answers(&rig, PANEL, id, "yes")).unwrap_err();
    assert_eq!(why, "the connection doesn't watch terminals");

    // The answer to the first question is none to the second.
    let asking = watcher.wait(|list| list.total == 1).questions[0].asking;
    assert_eq!(asking, 3);
    let (_, why) = watcher
        .answer(answers(&rig, PANEL, id, "five\nor six"))
        .unwrap_err();
    assert_eq!(
        why,
        "The agent has asked something else since. Read it before you answer."
    );
    let yes = AnswerQuestion {
        asking,
        ..answers(&rig, PANEL, id, "yes")
    };
    assert_eq!(watcher.answer(yes), Ok(()));
    rig.server.wait_prompts(3);
}

#[test]
fn an_answer_from_the_list_ends_a_held_send() {
    let rig = rig();
    let mut watcher = Watcher::open(&rig.server.socket);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    asks(&rig, id, "Which?");
    watcher.wait(|list| list.total == 1);
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    window.ask(PANEL, "and?", Some(&rig.term));
    window.held(PANEL, ThreadHold::Blocked);
    rig.stays_at(2);
    assert_eq!(watcher.answer(answers(&rig, PANEL, id, "five")), Ok(()));
    window.delivered(PANEL, &[Sent, Sent, Sent]);
}

/// Another window sends a request about the panel to a second agent, which gets the thread.
#[test]
fn an_answer_goes_only_to_the_agent_the_user_saw() {
    let rig = rig();
    let mut watcher = Watcher::open(&rig.server.socket);
    let mut window = rig.window();
    let id = window.ask(PANEL, "why?", Some(&rig.term));
    window.delivered(PANEL, &[Sent]);
    asks(&rig, id, "Which?");
    let shown = watcher.wait(|list| list.total == 1).questions[0].clone();
    assert_eq!(shown.agent.unwrap().terminal, rig.term);
    let other = rig.agent(AgentState::Idle);
    window.ask(PANEL, "and?", Some(&other));
    window.delivered(PANEL, &[Sent, Sent]);
    let refused = watcher.answer(answers(&rig, PANEL, id, "five"));
    let (code, why) = refused.unwrap_err();
    assert_eq!(code, ErrorCode::InvalidRequest);
    assert!(why.starts_with("The panel's agent has changed."), "{why}");
    rig.stays_at(2);
    // Seen again, it goes to the one it names.
    let now = AnswerQuestion {
        terminal: other.clone(),
        ..answers(&rig, PANEL, id, "five")
    };
    assert_eq!(watcher.answer(now), Ok(()));
    rig.server.wait_prompts(3);
    assert_eq!(rig.server.control.prompts()[2].term, other);
}

/// Its answer would wait where nobody sees it, so the user is sent to the panel.
#[test]
fn a_question_without_its_agent_is_answered_on_the_panel() {
    let mut rig = rig();
    let thread = asked(&rig, PANEL, 7, 1);
    rig.stop();
    rig.seed(&thread);
    rig.server.restart();
    let mut watcher = Watcher::open(&rig.server.socket);
    watcher.wait(|list| list.total == 1);
    let refused = watcher.answer(answers(&rig, PANEL, 7, "five"));
    assert!(refused.unwrap_err().1.starts_with("The panel has no agent"));
    assert_eq!(watcher.wait(|_| true).total, 1);
}

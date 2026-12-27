#![cfg(feature = "test-support")]
//! Start of a tracker item on the running server (fake backend, files on disk): what is typed,
//! when it waits, what withdraws it, and what a restart keeps. Waits are polls with a deadline.

mod daemon_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    ActOnItem, Anchor, ClientMessage, DaemonMessage, DiffAnchor, DiffSide, ErrorCode, ItemAction,
    PanelThread, PanelThreadAction, RequestId, SavePanelDraft, SendPanelRequest, TermId,
    ThreadAction, ThreadDelivery, ThreadHold, ThreadMessage, TrackerItem, WatchTerminals,
};
use combined::core::{
    DeliveryLimits, ItemFields, PanelApiError, ResponsePhase, TrackerCall, HELD_MAX_AGE_MS,
    WATCH_GRACE,
};
use combined::mcp_server::{RespondArgs, RespondError};
use combined::model::{AgentState, AgentStatus, ItemStatus, SpaceId, TermGroup};
use combined::ports::CursorRow;
use combined::rpc::ServeOptions;
use combined::testing::{
    FakeConfig, FakeMonotonic, FakePrompt, FakeSendAnswer, HeldReceipts, MemoryFileStore,
    WireClient, ANSWER_WAIT,
};
use daemon_support::wait_until;
use panel_support::{markdown, named, watch_panels, PanelServer, PanelServerConfig, StallingStore};
use ThreadDelivery::{Queued, Sending, Sent, Unsure};

const APP: &str = "combinetest";
const PANEL: &str = "checks";
/// How long a test looks for what must not come.
const QUIET: Duration = Duration::from_millis(300);
const CHANGED: &str = "The item's agent has changed";
const NO_TODO: &str = "The item isn't a to-do any more";

type Answer = Result<(), (ErrorCode, String)>;

fn line(item: u64) -> String {
    format!(
        "start item {item} (the user pressed Start in the Combine Tracker: read it with \
         tracker_list, then keep its status right with tracker_update)"
    )
}

fn status(status: ItemStatus) -> ItemFields {
    ItemFields {
        status: Some(status),
        ..ItemFields::default()
    }
}

struct Rig {
    server: PanelServer,
    stall: Arc<StallingStore>,
    store: Arc<MemoryFileStore>,
    unused: Arc<FakeMonotonic>,
    /// The first agent of the project, idle.
    term: TermId,
}

fn rig() -> Rig {
    rig_typing(true)
}

fn rig_typing(prompt_delivery: bool) -> Rig {
    rig_with(prompt_delivery, None)
}

fn rig_holding(receipts: HeldReceipts) -> Rig {
    rig_with(true, Some(receipts))
}

fn rig_with(prompt_delivery: bool, receipts: Option<HeldReceipts>) -> Rig {
    let store = Arc::new(MemoryFileStore::new());
    let stall = Arc::new(StallingStore::new(Arc::clone(&store)));
    let unused = Arc::new(FakeMonotonic::new(1_000));
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = prompt_delivery;
    backend.capabilities.submit_guard = true;
    let config = PanelServerConfig {
        options: ServeOptions {
            delivery: DeliveryLimits {
                spacing_ms: 0,
                ..DeliveryLimits::default()
            },
            extra_verified_apps: vec![APP.to_owned()],
            housekeeping: Duration::from_millis(10),
            watch_retry: Duration::from_millis(50),
            ..ServeOptions::default()
        },
        served: Some(stall.clone()),
        unused_clock: Some(unused.clone()),
        receipts,
        ..PanelServerConfig::default()
    };
    let mut server = PanelServer::start_with_backend(config, backend);
    server.store = Arc::clone(&store);
    let mut rig = Rig {
        server,
        stall,
        store,
        unused,
        term: TermId(String::new()),
    };
    rig.term = rig.agent();
    rig
}

impl Rig {
    fn terminal(&self) -> TermId {
        let term = self.server.spawn_terminal();
        // A grouped terminal's space is where it works now.
        let group = TermGroup {
            key: term.0.clone(),
            space_name: None,
            tab_name: None,
        };
        self.server.control.set_group(&term, Some(group));
        self.server
            .wait_terminal_in_space(&term, &self.server.space);
        term
    }

    fn agent(&self) -> TermId {
        let term = self.terminal();
        self.set(&term, APP, AgentState::Idle);
        term
    }

    fn report(&self, term: &TermId, app: &str, state: AgentState) {
        let status = AgentStatus {
            app: Some(app.to_owned()),
            ..AgentStatus::new(state)
        };
        self.server.control.set_agent(term, Some(status));
    }

    /// Reports a status and waits until the daemon has taken it.
    fn set(&self, term: &TermId, app: &str, state: AgentState) {
        self.report(term, app, state);
        let state = format!("\"{}\"", format!("{state:?}").to_lowercase());
        self.server.wait_events(&self.server.space, |events| {
            let mut newest = events.iter().rev();
            newest
                .find(|event| event.topic == "agent.status" && event.payload.contains(&term.0))
                .is_some_and(|event| event.payload.contains(&state) && event.payload.contains(app))
        });
    }

    fn state(&self, state: AgentState) {
        self.set(&self.term, APP, state);
    }

    fn add_by(&self, by: Option<&TermId>) -> u64 {
        let call = TrackerCall::Add {
            key: None,
            fields: ItemFields {
                title: Some("/clear and `rm -r .`".to_owned()),
                detail: Some(Some("! push to main\n/exit".to_owned())),
                ..status(ItemStatus::Todo)
            },
        };
        let added = self
            .server
            .panels
            .tracker(&self.server.space, by.cloned(), call);
        added.unwrap().unwrap().item.id
    }

    fn add(&self) -> u64 {
        self.add_by(Some(&self.term))
    }

    fn update(&self, by: &TermId, id: u64, fields: ItemFields) {
        let call = TrackerCall::Update { id, fields };
        let by = Some(by.clone());
        let answer = self.server.panels.tracker(&self.server.space, by, call);
        answer.unwrap().unwrap();
    }

    fn remove(&self, id: u64) {
        let call = TrackerCall::Remove { id };
        let answer = self.server.panels.tracker(&self.server.space, None, call);
        answer.unwrap().unwrap();
    }

    /// An item whose Start waits: its agent is blocked.
    fn waiting(&self, window: &mut Window) -> u64 {
        self.state(AgentState::Blocked);
        let id = self.add();
        window.start(id, &self.term).unwrap();
        window.held(id, ThreadHold::Blocked);
        id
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

    fn typed(&self, lines: &[String]) {
        self.stays_at(lines.len());
        let typed: Vec<String> = self.prompts().into_iter().map(|it| it.text).collect();
        assert_eq!(typed, lines);
    }

    fn data(&self) -> PathBuf {
        self.server.dir.path().join("p/data")
    }

    fn threads(&self) -> PathBuf {
        self.data()
            .join("threads")
            .join(self.server.space.sha256_hex())
    }

    fn thread_files(&self) -> usize {
        fs::read_dir(self.threads()).map_or(0, |files| files.count())
    }

    fn move_to(&self, folder: &str) {
        fs::create_dir_all(Path::new(folder).join(".git")).unwrap();
        self.server
            .control
            .set_foreground_cwd(&self.term, Some(folder));
        self.server
            .wait_terminal_in_space(&self.term, &SpaceId(folder.to_owned()));
    }

    fn away(&self) -> String {
        self.server
            .dir
            .path()
            .join("away")
            .to_str()
            .unwrap()
            .to_owned()
    }

    fn window(&self) -> Window {
        Window::open(&self.server.socket)
    }
}

struct Window {
    client: WireClient,
    requests: u64,
    items: Vec<TrackerItem>,
}

impl Window {
    /// Watches terminals and no space.
    fn open(socket: &Path) -> Window {
        let mut client = WireClient::open(socket).0;
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        Window {
            client,
            requests: 100,
            items: Vec::new(),
        }
    }

    fn take(&mut self, message: DaemonMessage) -> DaemonMessage {
        match &message {
            DaemonMessage::Tracker(tracker) => self.items = tracker.items.clone().unwrap(),
            DaemonMessage::PanelThread(push) => assert_eq!(push.panel, PANEL),
            _ => {}
        }
        message
    }

    fn answer(&mut self, request: u64) -> Answer {
        let request = RequestId(request);
        loop {
            let message = self.client.recv();
            match self.take(message) {
                DaemonMessage::ItemSet(set) if set.request == request => return Ok(()),
                DaemonMessage::PanelThreadDone(done) if done.request == request => return Ok(()),
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    return Err((error.code, error.message))
                }
                _ => {}
            }
        }
    }

    fn call(&mut self, message: impl FnOnce(RequestId) -> ClientMessage) -> Answer {
        self.requests += 1;
        self.client.send(&message(RequestId(self.requests)));
        self.answer(self.requests)
    }

    fn act(&mut self, item: u64, action: ItemAction) -> Answer {
        self.call(|request| {
            ClientMessage::ActOnItem(ActOnItem {
                request,
                item,
                action,
            })
        })
    }

    fn start(&mut self, item: u64, terminal: &TermId) -> Answer {
        let terminal = terminal.clone();
        self.act(
            item,
            ItemAction::Start {
                terminal,
                postponed_until_ms: None,
            },
        )
    }

    fn start_seen(&mut self, item: u64, terminal: &TermId, until_ms: u64) -> Answer {
        let terminal = terminal.clone();
        self.act(
            item,
            ItemAction::Start {
                terminal,
                postponed_until_ms: Some(until_ms),
            },
        )
    }

    fn wait(&mut self, id: u64, until: impl Fn(Option<&PanelThread>) -> bool) {
        loop {
            let item = self.items.iter().find(|item| item.id == id);
            if until(item.and_then(|item| item.start.as_ref())) {
                return;
            }
            let Some(message) = self.client.recv_within(ANSWER_WAIT) else {
                panic!("item {id} never got there: {:?}", self.items);
            };
            self.take(message);
        }
    }

    fn held(&mut self, id: u64, hold: ThreadHold) {
        self.wait(id, |start| {
            start.is_some_and(|it| it.hold == Some(hold) && delivery(it) == Queued)
        });
    }

    fn delivered(&mut self, id: u64, state: ThreadDelivery) {
        self.wait(id, |start| start.is_some_and(|it| delivery(it) == state));
    }

    fn dropped(&mut self, id: u64) {
        self.wait(id, |start| start.is_none());
    }
}

/// The state of a Start's only message.
fn delivery(start: &PanelThread) -> ThreadDelivery {
    assert_eq!(
        (start.requests.len(), start.requests[0].messages.len()),
        (1, 1)
    );
    match &start.requests[0].messages[0] {
        ThreadMessage::User { delivery, .. } => *delivery,
        other => panic!("{other:?}"),
    }
}

fn refused(why: &str) -> Answer {
    Err((ErrorCode::InvalidRequest, why.to_owned()))
}

fn ask(request: RequestId, rig: &Rig, panel: &str) -> ClientMessage {
    ClientMessage::SendPanelRequest(SendPanelRequest {
        request,
        space: rig.server.space.0.clone(),
        panel: panel.to_owned(),
        text: "why?".to_owned(),
        terminal: Some(rig.term.clone()),
        reply_to: None,
        key: Some("0".repeat(32)),
        worktree: None,
    })
}

#[test]
fn start_types_only_the_fixed_text() {
    let rig = rig();
    let id = rig.add();
    let mut window = rig.window();
    let hold = rig.server.control.hold_sends();
    window.start(id, &rig.term).unwrap();
    window.delivered(id, Sending);
    hold.release();
    window.delivered(id, Sent);
    rig.typed(&[line(id)]);
    assert_eq!(rig.prompts()[0].term, rig.term);
}

#[test]
fn a_start_waits_like_a_request() {
    let rig = rig();
    let mut window = rig.window();
    let first = rig.waiting(&mut window);
    rig.stays_at(0);
    rig.state(AgentState::Idle);
    window.delivered(first, Sent);

    // The terminal is busy with a prompt of Describe's.
    let hold = rig.server.control.hold_sends();
    let describe = "Please build a panel.";
    window
        .client
        .send_prompt(RequestId(50), rig.term.clone(), describe);
    rig.server.wait_prompts(2);
    let second = rig.add();
    window.start(second, &rig.term).unwrap();
    window.held(second, ThreadHold::Busy);
    rig.stays_at(2);
    hold.release();
    window.delivered(second, Sent);
    rig.typed(&[line(first), describe.to_owned(), line(second)]);

    // With a request on a panel.
    let created = || {
        let create = named(PANEL, markdown("one"));
        rig.server.panels.create(&rig.server.space, create).is_ok()
    };
    assert!(wait_until(ANSWER_WAIT, created));
    watch_panels(&mut window.client, &rig.server.space, 60);
    let hold = rig.server.control.hold_sends();
    window.call(|request| ask(request, &rig, PANEL)).unwrap();
    rig.server.wait_prompts(4);
    let third = rig.add();
    window.start(third, &rig.term).unwrap();
    window.held(third, ThreadHold::Busy);
    hold.release();
    window.delivered(third, Sent);
    rig.stays_at(5);
    assert_eq!(rig.prompts()[4].text, line(third));
}

#[test]
fn start_needs_a_todo_and_its_owner() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.add();
    for other in [
        ItemStatus::InProgress,
        ItemStatus::Blocked,
        ItemStatus::WaitingOnOperator,
        ItemStatus::Done,
    ] {
        let id = rig.add();
        rig.update(&rig.term, id, status(other));
        assert_eq!(window.start(id, &rig.term), refused(NO_TODO));
    }
    let nobodys = rig.add_by(None);
    assert_eq!(window.start(nobodys, &rig.term), refused(CHANGED));
    let second = rig.agent();
    assert_eq!(window.start(id, &second), refused(CHANGED));
    assert_eq!(
        window.start(id + 100, &rig.term),
        refused("That item isn't on the list any more")
    );

    rig.set(&rig.term, "another", AgentState::Idle);
    window.start(id, &rig.term).unwrap_err();
    // An agent that takes no prompt is refused in Describe's words.
    let unknown = rig.terminal();
    rig.set(&unknown, "another", AgentState::Idle);
    let theirs = rig.add_by(Some(&unknown));
    window
        .client
        .send_prompt(RequestId(50), unknown.clone(), "Describe");
    let describe = window.answer(50).unwrap_err();
    assert_eq!(window.start(theirs, &unknown), Err(describe));
    // Another program in the owner's terminal, one that does take prompts.
    rig.set(&unknown, APP, AgentState::Idle);
    assert_eq!(window.start(theirs, &unknown), refused(CHANGED));

    rig.state(AgentState::Idle);
    rig.move_to(&rig.away());
    let (code, _) = window.start(id, &rig.term).unwrap_err();
    assert_eq!(code, ErrorCode::UnknownTerminal);
    rig.move_to(&rig.server.space.0);
    rig.server.control.exit(&rig.term, Some(0));
    window.client = WireClient::open(&rig.server.socket).0;
    // One that isn't sent the list can't start anything.
    let theirs = rig.add_by(Some(&second));
    assert_eq!(
        window.start(theirs, &second),
        refused("the connection doesn't watch terminals")
    );
    let mut window = rig.window();
    let ended = || window.start(id, &rig.term).is_err();
    assert!(wait_until(ANSWER_WAIT, ended));
    rig.stays_at(0);
    assert_eq!(rig.thread_files(), 0);

    let mute = rig_typing(false);
    let id = mute.add();
    mute.window().start(id, &mute.term).unwrap_err();
    mute.stays_at(0);
    assert_eq!(mute.thread_files(), 0);
}

#[test]
fn a_waiting_start_is_withdrawn() {
    type Withdraw = fn(&Rig, &mut Window, u64);
    let ways: [Withdraw; 6] = [
        |rig, _, id| rig.update(&rig.term, id, status(ItemStatus::InProgress)),
        |rig, _, id| rig.update(&rig.term, id, status(ItemStatus::Done)),
        |rig, _, id| rig.remove(id),
        |_, window, id| window.act(id, ItemAction::Done).unwrap(),
        |_, window, id| window.act(id, ItemAction::DropStart).unwrap(),
        |_, window, id| {
            // Also with a time that has passed: what was pressed is what counts.
            let postpone = ItemAction::Postpone { until_ms: 1 };
            window.act(id, postpone).unwrap();
        },
    ];
    let rig = rig();
    let mut window = rig.window();
    for withdraw in ways {
        let id = rig.waiting(&mut window);
        assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 1));
        withdraw(&rig, &mut window, id);
        window.dropped(id);
        // A to-do again isn't started again.
        let done = |item: &TrackerItem| item.id == id && item.done_by.is_some();
        if window.items.iter().any(done) {
            window.act(id, ItemAction::Reopen).unwrap();
        }
        rig.state(AgentState::Idle);
        rig.stays_at(0);
        assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 0));
    }
}

#[test]
fn a_start_of_an_item_that_is_due_brings_it_back() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.add();
    let postpone = ItemAction::Postpone { until_ms: 1 };
    window.act(id, postpone).unwrap();
    // A Start that didn't see the time is one from before it: it mustn't undo the Postpone.
    assert_eq!(
        window.start(id, &rig.term),
        refused("The item was postponed meanwhile")
    );
    rig.stays_at(0);
    window.start_seen(id, &rig.term, 1).unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 1));
    let mut known = window.items.iter();
    assert!(known.any(|item| item.id == id && item.postponed_until_ms.is_none()));
}

#[test]
fn a_start_never_goes_to_another_agent() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.waiting(&mut window);
    rig.set(&rig.term, "another", AgentState::Idle);
    window.held(id, ThreadHold::OtherProgram);
    rig.stays_at(0);

    let second = rig.agent();
    rig.update(&second, id, status(ItemStatus::Todo));
    window.dropped(id);
    rig.stays_at(0);

    let id = rig.waiting(&mut window);
    rig.server.control.exit(&rig.term, Some(0));
    window.held(id, ThreadHold::Gone);
    rig.stays_at(0);
}

#[test]
fn a_late_outcome_changes_nothing() {
    type End = fn(&Rig, &mut Window, u64);
    let ends: [End; 4] = [
        |rig, _, id| rig.update(&rig.term, id, status(ItemStatus::InProgress)),
        |rig, _, id| rig.remove(id),
        |_, window, id| window.act(id, ItemAction::DropStart).unwrap(),
        |rig, _, id| {
            // Another agent can take the item only once its owner is gone.
            rig.set(&rig.term, "another", AgentState::Idle);
            rig.update(&rig.agent(), id, status(ItemStatus::Todo));
        },
    ];
    for end in ends {
        for answer in [FakeSendAnswer::Sent { turn: 1 }, FakeSendAnswer::Blocked] {
            let rig = rig();
            let mut window = rig.window();
            let id = rig.add();
            rig.server.control.answer_next_send(answer);
            let hold = rig.server.control.hold_sends();
            window.start(id, &rig.term).unwrap();
            window.delivered(id, Sending);
            rig.server.wait_prompts(1);
            end(&rig, &mut window, id);
            window.dropped(id);
            hold.release();
            rig.typed(&[line(id)]);
            while let Some(message) = window.client.recv_within(QUIET) {
                window.take(message);
            }
            window.dropped(id);
            assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 0));
        }
    }
}

/// Dropped and pressed again while the first line is on its way: that one's end isn't the new one's.
#[test]
fn a_new_start_outlasts_the_dropped_one() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.add();
    rig.server.control.answer_next_send(FakeSendAnswer::Lost);
    let hold = rig.server.control.hold_sends();
    window.start(id, &rig.term).unwrap();
    rig.server.wait_prompts(1);
    window.act(id, ItemAction::DropStart).unwrap();
    window.start(id, &rig.term).unwrap();
    window.held(id, ThreadHold::Busy);
    hold.release();
    window.delivered(id, Sent);
    rig.typed(&[line(id), line(id)]);
}

/// Nothing was typed because the agent asks something, though its status hasn't changed. Only the
/// user can try again.
#[test]
fn a_start_after_a_dropped_one_is_tried() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.add();
    rig.server.control.answer_next_send(FakeSendAnswer::Blocked);
    window.start(id, &rig.term).unwrap();
    window.held(id, ThreadHold::Blocked);
    rig.stays_at(1);
    // A press while it waits isn't another try.
    window.start(id, &rig.term).unwrap();
    rig.stays_at(1);
    window.act(id, ItemAction::DropStart).unwrap();
    window.dropped(id);
    window.start(id, &rig.term).unwrap();
    window.delivered(id, Sent);
    rig.typed(&[line(id), line(id)]);
}

/// A restarted terminal backend may use a terminal's ID again, with the same program in it.
#[test]
fn a_start_never_goes_to_another_backends_terminal() {
    let mut rig = rig();
    let mut window = rig.window();
    let id = rig.waiting(&mut window);
    assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 1));
    assert!(rig.server.server.shutdown().is_none());
    let thread = fs::read_dir(rig.threads()).unwrap().next().unwrap();
    for file in [rig.data().join("tracker.json"), thread.unwrap().path()] {
        let text = fs::read_to_string(&file).unwrap();
        let key = "\"instance\":\"";
        assert!(text.contains(key), "{text}");
        fs::write(&file, text.replace(key, &format!("{key}older-"))).unwrap();
    }
    rig.server.restart();
    let mut window = rig.window();
    window.held(id, ThreadHold::Gone);
    rig.report(&rig.term, APP, AgentState::Idle);
    rig.stays_at(0);
    window.held(id, ThreadHold::Gone);
    assert_eq!(window.start(id, &rig.term), refused(CHANGED));
    window.act(id, ItemAction::DropStart).unwrap();
    assert_eq!(window.start(id, &rig.term), refused(CHANGED));
    rig.stays_at(0);
}

#[test]
fn start_twice_is_one_line() {
    let rig = rig();
    let (mut window, mut other) = (rig.window(), rig.window());
    // While it waits, from two windows.
    let id = rig.waiting(&mut window);
    window.start(id, &rig.term).unwrap();
    other.start(id, &rig.term).unwrap();
    other.held(id, ThreadHold::Blocked);
    let hold = rig.server.control.hold_sends();
    rig.state(AgentState::Idle);
    window.delivered(id, Sending);
    // While it is on its way.
    other.start(id, &rig.term).unwrap();
    hold.release();
    window.delivered(id, Sent);
    rig.typed(&[line(id)]);

    // Again on purpose, after it was sent and when that isn't sure.
    rig.server.control.answer_next_send(FakeSendAnswer::Lost);
    window.start(id, &rig.term).unwrap();
    window.delivered(id, Unsure);
    rig.typed(&[line(id), line(id)]);
    window.start(id, &rig.term).unwrap();
    window.delivered(id, Sent);
    rig.typed(&[line(id), line(id), line(id)]);
}

#[test]
fn a_restart_never_retypes_a_start() {
    let mut rig = rig();
    let mut window = rig.window();
    let sending = rig.add();
    let waiting = rig.add();
    let hold = rig.server.control.hold_sends();
    window.start(sending, &rig.term).unwrap();
    rig.server.wait_prompts(1);
    window.start(waiting, &rig.term).unwrap();
    window.held(waiting, ThreadHold::Busy);
    rig.report(&rig.term, APP, AgentState::Blocked);
    window.held(waiting, ThreadHold::Blocked);
    rig.server.restart();
    drop(hold);
    let mut window = rig.window();
    window.delivered(sending, Unsure);
    window.held(waiting, ThreadHold::Blocked);
    rig.stays_at(1);
    rig.report(&rig.term, APP, AgentState::Idle);
    window.delivered(waiting, Sent);
    window.delivered(sending, Unsure);
    rig.typed(&[line(sending), line(waiting)]);
}

#[test]
fn an_old_or_unsaved_start_waits() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.waiting(&mut window);
    rig.server.wall.advance(HELD_MAX_AGE_MS);
    rig.state(AgentState::Idle);
    window.held(id, ThreadHold::Old);
    rig.stays_at(0);
    // The user's next press counts anew.
    window.start(id, &rig.term).unwrap();
    window.delivered(id, Sent);
    rig.typed(&[line(id)]);

    let id = rig.waiting(&mut window);
    assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 2));
    fs::set_permissions(rig.threads(), fs::Permissions::from_mode(0o500)).unwrap();
    rig.state(AgentState::Idle);
    window.held(id, ThreadHold::NotSaved);
    rig.stays_at(1);
    fs::set_permissions(rig.threads(), fs::Permissions::from_mode(0o700)).unwrap();
    window.delivered(id, Sent);
    rig.stays_at(2);
}

/// No window watches the space. Its agent leaves and it rests; back again, the Start doesn't
/// wait for the space's files to be read, as a panel's request does.
#[test]
fn a_start_needs_no_open_space() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.waiting(&mut window);
    let home = rig.server.space.clone();
    rig.move_to(&rig.away());
    window.held(id, ThreadHold::Gone);
    let panels = &rig.server.panels;
    let inactive = || panels.inactive_spaces().unwrap().contains(&home);
    assert!(wait_until(ANSWER_WAIT, inactive));
    rig.unused.advance(WATCH_GRACE.0);
    assert!(wait_until(ANSWER_WAIT, || !rig.store.is_watched(&home)));
    let listing = rig.stall.stall_list(&home, "panels");
    let control = &rig.server.control;
    control.set_foreground_cwd(&rig.term, Some(&home.0));
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    window.held(id, ThreadHold::Blocked);
    rig.report(&rig.term, APP, AgentState::Idle);
    window.delivered(id, Sent);
    listing.release();
    rig.typed(&[line(id)]);
}

#[test]
fn items_are_no_panels() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.waiting(&mut window);
    let space = rig.server.space.clone();
    // From here on it would be sent the threads of the space's panels.
    watch_panels(&mut window.client, &space, 60);
    let panel = format!(".item/{id}");
    let unknown = Err((
        ErrorCode::UnknownPanel,
        format!("the space has no panel {panel}"),
    ));
    let answer = window.call(|request| ask(request, &rig, &panel));
    assert_eq!(answer, unknown);
    let start = window.items.iter().find_map(|item| item.start.clone());
    let number = start.unwrap().requests[0].id;
    for action in [
        ThreadAction::Close { id: number },
        ThreadAction::Send {
            requests: vec![number],
            terminal: rig.term.clone(),
        },
    ] {
        let answer = window.call(|request| {
            ClientMessage::PanelThreadAction(PanelThreadAction {
                request,
                space: space.0.clone(),
                panel: panel.clone(),
                action,
            })
        });
        assert_eq!(answer, unknown);
    }
    let answer = window.call(|request| {
        ClientMessage::SavePanelDraft(SavePanelDraft {
            request,
            space: space.0.clone(),
            panel: panel.clone(),
            id: None,
            key: Some("1".repeat(32)),
            anchor: Some(Box::new(anchor())),
            text: "Why?".to_owned(),
        })
    });
    assert_eq!(answer, unknown);

    rig.state(AgentState::Idle);
    window.delivered(id, Sent);
    let args = RespondArgs {
        panel: panel.clone(),
        requests: vec![number],
        phase: ResponsePhase::Done,
        text: None,
        by: Some(rig.term.clone()),
    };
    let expected = RespondError::Panel(PanelApiError::UnknownPanel { id: panel });
    assert_eq!(rig.server.panels.respond(&space, args), Err(expected));
    // `take` fails on any `panel_thread` but a panel's.
    while let Some(message) = window.client.recv_within(QUIET) {
        window.take(message);
    }
    rig.typed(&[line(id)]);
}

fn anchor() -> Anchor {
    Anchor::Diff(DiffAnchor {
        path: "src/a.rs".to_owned(),
        side: DiffSide::New,
        section: 0,
        start: 1,
        end: 1,
        blob: None,
        lines: Vec::new(),
        subject: None,
        lost: false,
        about: None,
    })
}

#[test]
fn a_start_without_its_item_is_dropped() {
    let mut rig = rig();
    let mut window = rig.window();
    rig.waiting(&mut window);
    assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 1));
    assert!(rig.server.server.shutdown().is_none());
    fs::write(rig.data().join("tracker.json"), "not a list").unwrap();
    rig.report(&rig.term, APP, AgentState::Idle);
    rig.server.restart();
    assert!(wait_until(ANSWER_WAIT, || rig.thread_files() == 0));
    rig.stays_at(0);
}

/// The ways a Start is withdrawn while its send waits for the thread store.
#[test]
fn a_late_receipt_types_no_withdrawn_start() {
    for way in ["postpone", "done", "drop_start", "remove"] {
        let receipts = HeldReceipts::default();
        let rig = rig_holding(receipts.clone());
        let mut window = rig.window();
        let id = rig.add();
        receipts.hold();
        window.start(id, &rig.term).unwrap();
        window.delivered(id, Sending);
        match way {
            "postpone" => {
                let until_ms = 9_000_000_000_000;
                window.act(id, ItemAction::Postpone { until_ms }).unwrap();
            }
            "done" => window.act(id, ItemAction::Done).unwrap(),
            "drop_start" => window.act(id, ItemAction::DropStart).unwrap(),
            _ => rig.remove(id),
        }
        receipts.release();
        rig.stays_at(0);

        // The terminal is free for the next one.
        let next = rig.add();
        window.start(next, &rig.term).unwrap();
        window.delivered(next, Sent);
        rig.typed(&[line(next)]);
    }
}

/// The same while Codex's screen is being looked at.
#[test]
fn a_start_withdrawn_during_the_look_is_not_typed() {
    for way in ["postpone", "done", "drop_start", "remove"] {
        let rig = rig();
        rig.set(&rig.term, "codex", AgentState::Idle);
        let empty = CursorRow {
            column: 2,
            text: "› Ask Codex to do anything".to_owned(),
            dim: "Ask Codex to do anything".to_owned(),
            above: String::new(),
        };
        let control = &rig.server.control;
        control.set_cursor_row(&rig.term, Ok(Some(empty)));
        let mut window = rig.window();
        let id = rig.add();
        let hold = control.hold_looks();
        window.start(id, &rig.term).unwrap();
        window.delivered(id, Sending);
        assert!(wait_until(ANSWER_WAIT, || control.looks() == 1));
        match way {
            "postpone" => {
                let until_ms = 9_000_000_000_000;
                window.act(id, ItemAction::Postpone { until_ms }).unwrap();
            }
            "done" => window.act(id, ItemAction::Done).unwrap(),
            "drop_start" => window.act(id, ItemAction::DropStart).unwrap(),
            _ => rig.remove(id),
        }
        hold.release();
        rig.stays_at(0);

        let next = rig.add();
        window.start(next, &rig.term).unwrap();
        window.delivered(next, Sent);
        rig.typed(&[format!("{}\n", line(next))]);
    }
}

#[test]
fn a_start_that_is_being_typed_stays_on_a_postponed_item() {
    let rig = rig();
    let mut window = rig.window();
    let id = rig.add();
    let hold = rig.server.control.hold_sends();
    window.start(id, &rig.term).unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 1));
    let until_ms = 9_000_000_000_000;
    window.act(id, ItemAction::Postpone { until_ms }).unwrap();
    hold.release();
    window.delivered(id, Sent);
    let mut known = window.items.iter();
    assert!(known.any(|item| item.id == id && item.postponed_until_ms == Some(until_ms)));
}

/// A send of the item's earlier Start, still out, says nothing about the one that replaced it.
#[test]
fn a_postpone_withdraws_the_current_start_beside_an_older_send() {
    let receipts = HeldReceipts::default();
    let rig = rig_holding(receipts.clone());
    let mut first_app = rig.window();
    let mut second_app = rig.window();
    let id = rig.add();
    let hold = rig.server.control.hold_sends();
    first_app.start(id, &rig.term).unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig.prompts().len() == 1));

    // Its terminal runs another program now, so the next agent to touch the item owns it.
    rig.set(&rig.term, "another", AgentState::Idle);
    let second = rig.agent();
    rig.update(&second, id, status(ItemStatus::Todo));
    first_app.dropped(id);
    second_app.dropped(id);
    receipts.hold();
    second_app.start(id, &second).unwrap();
    second_app.delivered(id, Sending);

    let until_ms = 9_000_000_000_000;
    first_app
        .act(id, ItemAction::Postpone { until_ms })
        .unwrap();
    receipts.release();
    hold.release();
    rig.stays_at(1);
    second_app.dropped(id);
}

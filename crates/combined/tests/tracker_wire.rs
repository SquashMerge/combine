#![cfg(feature = "test-support")]
//! The Tracker on the running server (fake backend, its file on disk): what clients are sent and
//! when, what the user's actions do, where the owners are, and what a restart keeps. Waits are
//! polls with a deadline.

mod daemon_support;

use std::fs;
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

use combine_protocol::{
    read_message, write_message, ActOnItem, ClientMessage, DaemonMessage, ErrorCode, ItemAction,
    ItemDoneBy, ItemOwner, ItemStatus, OwnerPresence, RequestId, SentPress, TermId, ThreadDelivery,
    TrackerItem, WatchLayout, WatchTerminals, MAX_TIME_MS,
};
use combined::adapters::fs::tracker_store::FsTrackerStore;
use combined::core::{
    ItemFields, TrackerCall, TrackerRefusal, DONE_ITEM_MAX_AGE_MS, OPEN_ITEMS_SPACE_MAX,
};
use combined::model::{self, AgentState, AgentStatus, SpaceId, TermGroup};
use combined::ports::TrackerStore;
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, PanelServer, PanelServerConfig, WireClient, ANSWER_WAIT};

const APP: &str = "combinetest";
/// How long a test looks for what must not come.
const QUIET: Duration = Duration::from_millis(300);

type Outcome = Result<model::TrackerItem, TrackerRefusal>;

fn start() -> PanelServer {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    PanelServer::start_with_backend(PanelServerConfig::default(), backend)
}

fn titled(title: &str) -> ItemFields {
    ItemFields {
        title: Some(title.to_owned()),
        status: Some(model::ItemStatus::Todo),
        ..ItemFields::default()
    }
}

fn add_as(server: &PanelServer, by: Option<&TermId>, title: &str) -> u64 {
    let call = TrackerCall::Add {
        key: None,
        fields: titled(title),
    };
    let added = server.panels.tracker(&server.space, by.cloned(), call);
    added.unwrap().unwrap().item.id
}

fn add(server: &PanelServer, title: &str) -> u64 {
    add_as(server, None, title)
}

fn update(server: &PanelServer, id: u64, fields: ItemFields) -> Outcome {
    let call = TrackerCall::Update { id, fields };
    let answer = server.panels.tracker(&server.space, None, call).unwrap();
    answer.map(|told| told.item)
}

fn remove(server: &PanelServer, id: u64) -> Outcome {
    let call = TrackerCall::Remove { id };
    let answer = server.panels.tracker(&server.space, None, call).unwrap();
    answer.map(|told| told.item)
}

fn report(server: &PanelServer, terminal: &TermId, app: &str) {
    let status = AgentStatus {
        app: Some(app.to_owned()),
        ..AgentStatus::new(AgentState::Idle)
    };
    server.control.set_agent(terminal, Some(status));
}

/// A terminal in the project folder that reports the test app, once the daemon knows.
fn agent(server: &PanelServer) -> TermId {
    let terminal = server.spawn_terminal();
    // A grouped terminal's space is where it works now.
    let group = TermGroup {
        key: terminal.0.clone(),
        space_name: None,
        tab_name: None,
    };
    server.control.set_group(&terminal, Some(group));
    server.wait_terminal_in_space(&terminal, &server.space);
    report(server, &terminal, APP);
    let mut window = Window::connect(&server.socket);
    window.watch();
    loop {
        if let DaemonMessage::Terminals(list) = window.next() {
            let mut known = list.terminals.iter();
            if known.any(|known| known.id == terminal && known.agent.is_some()) {
                return terminal;
            }
        }
    }
}

fn folder(server: &PanelServer, name: &str) -> String {
    let dir = server.dir.path().join(name);
    fs::create_dir_all(dir.join(".git")).unwrap();
    dir.to_str().unwrap().to_owned()
}

fn file(server: &PanelServer) -> PathBuf {
    server.dir.path().join("p/data/tracker.json")
}

fn titles(items: &[TrackerItem]) -> Vec<&str> {
    items.iter().map(|item| item.title.as_str()).collect()
}

struct Window {
    client: WireClient,
    requests: u64,
    /// The last list it was sent.
    items: Option<Vec<TrackerItem>>,
}

impl Window {
    fn connect(socket: &Path) -> Window {
        Window {
            client: WireClient::open(socket).0,
            requests: 0,
            items: None,
        }
    }

    fn watch(&mut self) {
        self.requests += 1;
        self.client
            .send(&ClientMessage::WatchTerminals(WatchTerminals {
                request: RequestId(self.requests),
            }));
    }

    /// Watches terminals: the first list of them has come, and what came before it is taken.
    fn open(socket: &Path) -> Window {
        let mut window = Window::connect(socket);
        window.watch();
        while !matches!(window.next(), DaemonMessage::Terminals(_)) {}
        window
    }

    fn next(&mut self) -> DaemonMessage {
        let message = self.client.recv();
        if let DaemonMessage::Tracker(tracker) = &message {
            self.items = tracker.items.clone();
        }
        message
    }

    fn wait(&mut self, until: impl Fn(&[TrackerItem]) -> bool) -> Vec<TrackerItem> {
        loop {
            if let Some(items) = self.items.as_ref().filter(|items| until(items)) {
                return items.clone();
            }
            self.next();
        }
    }

    fn shows(&mut self, wanted: &[&str]) {
        self.wait(|items| titles(items) == wanted);
    }

    fn act(&mut self, item: u64, action: ItemAction) -> Result<u64, (ErrorCode, String)> {
        self.requests += 1;
        let request = RequestId(self.requests);
        self.client.send(&ClientMessage::ActOnItem(ActOnItem {
            request,
            item,
            seen: None,
            name: None,
            action,
        }));
        loop {
            match self.next() {
                DaemonMessage::ItemSet(set) if set.request == request => return Ok(set.item),
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    return Err((error.code, error.message))
                }
                _ => {}
            }
        }
    }

    fn presence(&mut self, item: u64, wanted: Option<OwnerPresence>) {
        self.wait(|items| {
            let item = items.iter().find(|known| known.id == item);
            item.is_some_and(|item| item.owner.as_ref().map(|owner| owner.presence) == wanted)
        });
    }
}

#[test]
fn a_window_gets_the_list() {
    let server = start();
    let mut early = Window::open(&server.socket);
    assert_eq!(early.items, None);

    let id = add(&server, "One");
    let items = early.wait(|items| items.len() == 1);
    let item = &items[0];
    assert_eq!((item.id, item.space.as_str()), (id, &*server.space.0));
    assert_eq!(
        (item.title.as_str(), item.status),
        ("One", ItemStatus::Todo)
    );
    assert_eq!((&item.owner, &item.start), (&None, &None));

    // It comes first, so that a client knows at its first `terminals` that it has it.
    let mut late = Window::connect(&server.socket);
    late.watch();
    assert!(matches!(late.next(), DaemonMessage::Tracker(_)));
    assert_eq!(late.items, Some(items));
    assert!(matches!(late.next(), DaemonMessage::Terminals(_)));
}

#[test]
fn every_window_follows() {
    let server = start();
    let away = folder(&server, "away");
    let there = server.spawn_terminal_in(Path::new(&away));
    server.wait_terminal_in_space(&there, &SpaceId(away.clone()));
    let mut home = Window::open(&server.socket);
    let mut other = Window::open(&server.socket);
    other.client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(99),
        space: away,
    }));
    let none = Window::connect(&server.socket);

    let id = add(&server, "One");
    home.shows(&["One"]);
    other.shows(&["One"]);
    other.act(id, ItemAction::Done).unwrap();
    for window in [&mut home, &mut other] {
        let items = window.wait(|items| items[0].status == ItemStatus::Done);
        assert_eq!(items[0].done_by, Some(ItemDoneBy::User));
    }
    assert_eq!(none.client.recv_within(QUIET), None);
}

/// A client that stops reading in the middle of its first list, which no socket buffer takes whole,
/// holds the daemon's writer there.
#[test]
fn a_busy_window_gets_the_newest_list() {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    let config = PanelServerConfig {
        options: ServeOptions {
            write_timeout: ANSWER_WAIT,
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    };
    let server = PanelServer::start_with_backend(config, backend);
    for at in 0..40 {
        let link =
            |n| model::ItemLink::Url(format!("https://example.com/{n}/{}", "x".repeat(2_000)));
        let fields = ItemFields {
            detail: Some(Some("x".repeat(2_000))),
            links: Some((0..5).map(link).collect()),
            ..titled("Long")
        };
        let call = TrackerCall::Add { key: None, fields };
        let space = SpaceId(format!("/{}", at / 20));
        server.panels.tracker(&space, None, call).unwrap().unwrap();
    }
    let id = add(&server, "Change 0");
    let mut busy = daemon_support::connect_and_never_read(&server.socket);
    busy.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    let watch = WatchTerminals {
        request: RequestId(1),
    };
    write_message(&mut busy, &ClientMessage::WatchTerminals(watch)).unwrap();
    let mut begun = [0; 1];
    busy.read_exact(&mut begun).unwrap();
    let mut other = Window::open(&server.socket);
    for change in 1..=10 {
        let title = format!("Change {change}");
        update(&server, id, titled(&title)).unwrap();
        other.wait(|items| items[40].title == title);
    }

    let first = read_message(&mut begun.as_slice().chain(&busy));
    let first: DaemonMessage = first.unwrap().unwrap();
    let mut size = Vec::new();
    write_message(&mut size, &first).unwrap();
    assert!(size.len() > 400_000, "{}", size.len());
    let title = |message| match message {
        DaemonMessage::Tracker(tracker) => Some(tracker.items.unwrap()[40].title.clone()),
        _ => None,
    };
    let mut lists = vec![title(first).expect("the list it was held at")];
    while lists.last().unwrap() != "Change 10" {
        let message = read_message(&mut busy).unwrap().unwrap();
        lists.extend(title(message));
    }
    // One was being written and one was ready behind it; then came the newest, once.
    assert!(lists.len() <= 3, "{lists:?}");
    busy.set_read_timeout(Some(QUIET)).unwrap();
    while let Ok(Some(message)) = read_message(&mut busy) {
        assert_eq!(title(message), None);
    }
}

#[test]
fn an_emptied_list_is_sent() {
    let server = start();
    let id = add(&server, "One");
    let mut window = Window::open(&server.socket);
    window.shows(&["One"]);
    remove(&server, id).unwrap();
    window.shows(&[]);
}

#[test]
fn the_first_one_wins() {
    let server = start();
    let (first, second) = (add(&server, "First"), add(&server, "Second"));
    let mut window = Window::open(&server.socket);
    let mut other = Window::open(&server.socket);

    // The user, then the agent.
    assert_eq!(window.act(first, ItemAction::Done), Ok(first));
    let refused = update(&server, first, titled("Changed"));
    assert_eq!(refused, Err(TrackerRefusal::ItemDone(first)));

    // The agent, then the user.
    update(&server, second, titled("Changed")).unwrap();
    assert_eq!(window.act(second, ItemAction::Done), Ok(second));
    let items = window.wait(|items| items[1].status == ItemStatus::Done);
    assert_eq!(titles(&items), ["First", "Changed"]);

    // Two windows.
    assert_eq!(other.act(second, ItemAction::Done), Ok(second));
    assert_eq!(other.act(second, ItemAction::Reopen), Ok(second));
    assert_eq!(window.act(second, ItemAction::Reopen), Ok(second));
    let items = window.wait(|items| items[1].status == ItemStatus::Todo);
    assert_eq!(items[1].done_by, None);
}

#[test]
fn a_refused_action_says_why() {
    let server = start();
    let id = add(&server, "One");
    let mut window = Window::open(&server.socket);
    let invalid = |why: &str| Err((ErrorCode::InvalidRequest, why.to_owned()));
    let drop = ItemAction::DropStart {
        sent: SentPress {
            request: 1,
            press: 1,
            delivery: ThreadDelivery::Queued,
        },
    };
    for action in [ItemAction::Done, ItemAction::Reopen, drop] {
        assert_eq!(
            window.act(id + 1, action),
            invalid("That item isn't on the list any more")
        );
    }
    window.act(id, ItemAction::Done).unwrap();
    for _ in 0..OPEN_ITEMS_SPACE_MAX {
        add(&server, "More");
    }
    assert_eq!(
        window.act(id, ItemAction::Reopen),
        invalid("This space already has 50 open items; finish or remove some first")
    );

    // One that isn't sent the list can't act on it.
    let mut blind = Window::connect(&server.socket);
    assert_eq!(
        blind.act(id, ItemAction::Done),
        invalid("the connection doesn't watch terminals")
    );
}

/// Any call drops the done items past their time, a refused one too: that is saved and sent.
#[test]
fn a_refused_action_can_change_the_list() {
    let mut server = start();
    let (old, kept) = (add(&server, "Old"), add(&server, "Kept"));
    let mut window = Window::open(&server.socket);
    window.act(old, ItemAction::Done).unwrap();
    server.wall.advance(DONE_ITEM_MAX_AGE_MS);
    window.act(old, ItemAction::Reopen).unwrap_err();
    window.shows(&["Kept"]);
    assert!(server.server.shutdown().is_none());
    let saved = FsTrackerStore::new(file(&server)).load();
    assert_eq!(saved.iter().map(|item| item.id).collect::<Vec<_>>(), [kept]);
}

#[test]
fn the_owners_presence_is_worked_out() {
    let mut server = start();
    let terminal = agent(&server);
    let mut window = Window::open(&server.socket);
    let id = add_as(&server, Some(&terminal), "Owned");
    window.presence(id, Some(OwnerPresence::Here));
    let owner = ItemOwner {
        terminal: terminal.clone(),
        app: APP.to_owned(),
        presence: OwnerPresence::Here,
    };
    assert_eq!(window.items.as_ref().unwrap()[0].owner, Some(owner));
    let nobodys = add(&server, "Nobody's");
    window.presence(nobodys, None);

    report(&server, &terminal, "another");
    window.presence(id, Some(OwnerPresence::OtherProgram));
    report(&server, &terminal, APP);
    window.presence(id, Some(OwnerPresence::Here));
    server.control.set_agent(&terminal, None);
    window.presence(id, Some(OwnerPresence::OtherProgram));
    report(&server, &terminal, APP);
    window.presence(id, Some(OwnerPresence::Here));
    let away = folder(&server, "away");
    let control = &server.control;
    control.set_foreground_cwd(&terminal, Some(&away));
    window.presence(id, Some(OwnerPresence::Moved));
    control.set_foreground_cwd(&terminal, Some(&server.space.0));
    window.presence(id, Some(OwnerPresence::Here));
    control.exit(&terminal, Some(0));
    window.presence(id, Some(OwnerPresence::Gone));

    // An owner of another run of the terminal backend, whose IDs mean nothing here.
    let live = agent(&server);
    let older = add_as(&server, Some(&live), "Older");
    window.presence(older, Some(OwnerPresence::Here));
    assert!(server.server.shutdown().is_none());
    let mut items = FsTrackerStore::new(file(&server)).load();
    let owner = items.last_mut().and_then(|item| item.owner.as_mut());
    owner.unwrap().instance = "another-core".to_owned();
    FsTrackerStore::new(file(&server)).put(&items);
    server.restart();
    Window::open(&server.socket).presence(older, Some(OwnerPresence::Gone));
}

#[test]
fn items_survive_a_restart() {
    let mut server = start();
    let (first, second) = (add(&server, "First"), add(&server, "Second"));
    let mut window = Window::open(&server.socket);
    window.act(second, ItemAction::Done).unwrap();
    let before = window.wait(|items| items.len() == 2 && items[1].done_by.is_some());

    server.restart();

    let mut window = Window::open(&server.socket);
    // Nothing had to change for it to be sent.
    assert_eq!(window.items.as_ref(), Some(&before));
    let third = add(&server, "Third");
    assert!(third > second && second > first);
    window.shows(&["First", "Second", "Third"]);
}

#[test]
fn items_outlive_their_agent() {
    let server = start();
    let terminal = agent(&server);
    let id = add_as(&server, Some(&terminal), "One");
    let mut window = Window::open(&server.socket);
    window.shows(&["One"]);
    server.control.exit(&terminal, Some(0));
    fs::remove_dir_all(&server.space.0).unwrap();
    window.presence(id, Some(OwnerPresence::Gone));
    assert_eq!(update(&server, id, titled("Still here")).unwrap().id, id);
    window.shows(&["Still here"]);
}

#[test]
fn an_item_is_postponed() {
    let mut server = start();
    let (first, second) = (add(&server, "First"), add(&server, "Second"));
    let mut window = Window::open(&server.socket);
    window.shows(&["First", "Second"]);
    let before = window.items.clone().unwrap();
    let until = |window: &mut Window, id: u64, wanted: Option<u64>| {
        let list = window.wait(|items| {
            let mut known = items.iter();
            known.any(|item| item.id == id && item.postponed_until_ms == wanted)
        });
        list
    };
    let postpone = |until_ms| ItemAction::Postpone { until_ms };

    // A past time is stored too: what is due is the client's to say.
    assert_eq!(window.act(first, postpone(1)), Ok(first));
    until(&mut window, first, Some(1));
    assert_eq!(window.act(first, postpone(MAX_TIME_MS)), Ok(first));
    let list = until(&mut window, first, Some(MAX_TIME_MS));
    let mut wanted = before.clone();
    wanted[0].postponed_until_ms = Some(MAX_TIME_MS);
    // A little later with each change.
    wanted[0].written_ms += 2;
    assert_eq!(list, wanted, "nothing else of it changes, nor its place");

    // Its agent may change it, and it stays put off.
    update(&server, first, titled("First, again")).unwrap();
    window.shows(&["First, again", "Second"]);
    until(&mut window, first, Some(MAX_TIME_MS));

    server.restart();
    let mut window = Window::open(&server.socket);
    until(&mut window, first, Some(MAX_TIME_MS));
    assert_eq!(window.act(first, ItemAction::BringBack), Ok(first));
    until(&mut window, first, None);
    assert_eq!(window.act(first, ItemAction::BringBack), Ok(first));

    // Finishing it, by either, ends the postponement, and reopening doesn't bring it back.
    let done = ItemFields {
        status: Some(model::ItemStatus::Done),
        ..ItemFields::default()
    };
    for (id, by_agent) in [(first, true), (second, false)] {
        window.act(id, postpone(MAX_TIME_MS)).unwrap();
        if by_agent {
            update(&server, id, done.clone()).unwrap();
        } else {
            window.act(id, ItemAction::Done).unwrap();
        }
        let finished = window.wait(|items| {
            let mut known = items.iter();
            known.any(|item| item.id == id && item.done_by.is_some())
        });
        let item = finished.iter().find(|item| item.id == id).unwrap();
        assert_eq!(item.postponed_until_ms, None);
        assert_eq!(
            window.act(id, postpone(MAX_TIME_MS)),
            Err((
                ErrorCode::InvalidRequest,
                "That item is done already".into()
            ))
        );
        window.act(id, ItemAction::Reopen).unwrap();
        window.wait(|items| {
            let mut known = items.iter();
            known.any(|item| {
                item.id == id && item.done_by.is_none() && item.postponed_until_ms.is_none()
            })
        });
    }

    let gone = Err((
        ErrorCode::InvalidRequest,
        "That item isn't on the list any more".into(),
    ));
    remove(&server, second).unwrap();
    assert_eq!(window.act(second, postpone(2)), gone);
    assert_eq!(window.act(second, ItemAction::BringBack), gone);
}

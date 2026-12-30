#![cfg(feature = "test-support")]
//! `end_terminal` and `remove_terminal` over the running server: a real Unix socket and the fake
//! backend. A test that makes a terminal exit reads the `terminals` push showing it exited before
//! it sends `remove_terminal`, because the daemon decides on its own list, which changes only
//! when the server loop handles the backend's watch event.

mod daemon_support;

use std::collections::BTreeMap;
use std::fs;
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, EndTerminal, ErrorCode, RemoveTerminal, RenameTerminal,
    RequestId, TermId, TerminalState, Terminals, WatchLayout, WatchTerminals,
};
use combined::core::LayoutTiming;
use combined::model::SpawnSpec;
use combined::ports::{BackendError, TerminalBackend};
use combined::testing::{FakeBackend, FakeCall, FakeControl, MemoryFileStore, ANSWER_WAIT};
use daemon_support::{
    layout_server, refuse_default_herdr_core, LayoutServer, ShortTempDir, WireClient,
};

const HOUR: LayoutTiming = LayoutTiming {
    debounce_ms: 3_600_000,
    max_wait_ms: 3_600_000,
    retry_ms: 3_600_000,
};

fn spawn_in(backend: &Arc<FakeBackend>, cwd: &str) -> TermId {
    let spec = SpawnSpec {
        argv: vec!["sh".to_string()],
        cwd: cwd.to_string(),
        env: BTreeMap::new(),
        labels: BTreeMap::new(),
        cols: 80,
        rows: 24,
        group: None,
    };
    futures::executor::block_on(TerminalBackend::spawn(&**backend, spec)).unwrap()
}

/// A wire client that remembers the newest `terminals` push it has read, so a push that arrives
/// before the reply a test is waiting for still counts.
struct Client {
    wire: WireClient,
    last: Option<Terminals>,
}

impl Client {
    fn recv(&mut self) -> DaemonMessage {
        self.next(self.wire.recv())
    }

    fn recv_waiting(&mut self, wait: Duration) -> DaemonMessage {
        self.next(self.wire.recv_waiting(wait))
    }

    fn next(&mut self, message: DaemonMessage) -> DaemonMessage {
        if let DaemonMessage::Terminals(push) = &message {
            self.last = Some(push.clone());
        }
        message
    }

    fn send(&mut self, message: &ClientMessage) {
        self.wire.send(message);
    }
}

struct Env {
    server: LayoutServer,
    /// The project the connections watch.
    space: String,
    t1: TermId,
    t2: TermId,
    /// A terminal in a second project the tests never watch.
    t3: TermId,
    /// Last: fields drop in order, so the server stops before its folder goes.
    _scratch: ShortTempDir,
}

impl Env {
    fn new() -> Env {
        let scratch = ShortTempDir::new();
        let other = scratch.path().join("other");
        fs::create_dir_all(other.join(".git")).unwrap();
        let mut seeded = Vec::new();
        let server = layout_server(
            &scratch,
            "d",
            Arc::new(MemoryFileStore::new()),
            HOUR,
            |_, backend| {
                let work = daemon_support::work_dir(&scratch);
                let work = work.to_str().unwrap();
                seeded.push(spawn_in(backend, work));
                seeded.push(spawn_in(backend, work));
                seeded.push(spawn_in(backend, other.to_str().unwrap()));
            },
        );
        refuse_default_herdr_core(&server.socket, &scratch);
        let space = server.work.to_str().unwrap().to_string();
        let t3 = seeded.pop().unwrap();
        let t2 = seeded.pop().unwrap();
        let t1 = seeded.pop().unwrap();
        Env {
            _scratch: scratch,
            server,
            space,
            t1,
            t2,
            t3,
        }
    }

    fn control(&self) -> &FakeControl {
        &self.server.control
    }

    /// A client that watches terminals and, with `layout`, the project's layout.
    fn client(&self, layout: bool) -> Client {
        let mut client = Client {
            wire: WireClient::open(&self.server.socket).0,
            last: None,
        };
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        wait_terminals(&mut client, |_| true);
        if layout {
            client.send(&ClientMessage::WatchLayout(WatchLayout {
                request: RequestId(2),
                space: self.space.clone(),
            }));
            loop {
                if let DaemonMessage::Layout(layout) = client.recv() {
                    assert_eq!(layout.request, Some(RequestId(2)));
                    break;
                }
            }
        }
        client
    }

    fn end(&self, client: &mut Client, request: u64, terminal: &TermId) {
        self.end_in(client, request, &self.space, terminal);
    }

    fn end_in(&self, client: &mut Client, request: u64, space: &str, terminal: &TermId) {
        client.send(&ClientMessage::EndTerminal(EndTerminal {
            request: RequestId(request),
            space: space.to_string(),
            terminal: terminal.clone(),
        }));
    }

    fn remove(&self, client: &mut Client, request: u64, terminal: &TermId) {
        self.remove_in(client, request, &self.space, terminal);
    }

    fn remove_in(&self, client: &mut Client, request: u64, space: &str, terminal: &TermId) {
        client.send(&ClientMessage::RemoveTerminal(RemoveTerminal {
            request: RequestId(request),
            space: space.to_string(),
            terminal: terminal.clone(),
        }));
    }

    fn calls_naming(&self, terminal: &TermId) -> Vec<FakeCall> {
        self.control()
            .calls()
            .into_iter()
            .filter(|call| {
                matches!(call, FakeCall::Kill { term } | FakeCall::Remove { term } if term == terminal)
            })
            .collect()
    }

    fn calls_of_kind(&self, remove: bool) -> usize {
        self.control()
            .calls()
            .iter()
            .filter(|call| match call {
                FakeCall::Kill { .. } => !remove,
                FakeCall::Remove { .. } => remove,
                _ => false,
            })
            .count()
    }
}

/// The next `terminals` message that satisfies `wanted`, skipping every other message.
fn wait_terminals(client: &mut Client, wanted: impl Fn(&Terminals) -> bool) -> Terminals {
    if let Some(last) = client.last.as_ref().filter(|last| wanted(last)) {
        return last.clone();
    }
    loop {
        if let DaemonMessage::Terminals(push) = client.recv() {
            if wanted(&push) {
                return push;
            }
        }
    }
}

fn state_in(push: &Terminals, terminal: &TermId) -> Option<TerminalState> {
    push.terminals
        .iter()
        .find(|known| known.id == *terminal)
        .map(|known| known.state)
}

/// Reads until a `terminals` push shows `terminal` exited.
fn wait_exited(client: &mut Client, terminal: &TermId) -> Terminals {
    wait_terminals(client, |push| {
        state_in(push, terminal) == Some(TerminalState::Exited)
    })
}

fn wait_gone(client: &mut Client, terminal: &TermId) -> Terminals {
    wait_terminals(client, |push| state_in(push, terminal).is_none())
}

/// The next reply that isn't a push, which must answer `request`.
fn reply(client: &mut Client, request: u64) -> DaemonMessage {
    loop {
        match client.recv_waiting(ANSWER_WAIT) {
            DaemonMessage::Terminals(_) | DaemonMessage::Layout(_) | DaemonMessage::Panels(_) => {}
            other => {
                match &other {
                    DaemonMessage::TerminalEnded(done) => {
                        assert_eq!(done.request, RequestId(request))
                    }
                    DaemonMessage::TerminalRemoved(done) => {
                        assert_eq!(done.request, RequestId(request))
                    }
                    DaemonMessage::TerminalRenamed(done) => {
                        assert_eq!(done.request, RequestId(request))
                    }
                    DaemonMessage::Error(error) => {
                        assert_eq!(error.request, Some(RequestId(request)))
                    }
                    unexpected => panic!("unexpected {unexpected:?}"),
                }
                return other;
            }
        }
    }
}

fn expect_error(client: &mut Client, request: u64, code: ErrorCode) -> String {
    match reply(client, request) {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, code, "{}", error.message);
            error.message
        }
        other => panic!("expected an error, got {other:?}"),
    }
}

fn expect_ended(client: &mut Client, request: u64, terminal: &TermId) {
    match reply(client, request) {
        DaemonMessage::TerminalEnded(done) => assert_eq!(&done.terminal, terminal),
        other => panic!("expected terminal_ended, got {other:?}"),
    }
}

fn expect_removed(client: &mut Client, request: u64, terminal: &TermId) {
    match reply(client, request) {
        DaemonMessage::TerminalRemoved(done) => assert_eq!(&done.terminal, terminal),
        other => panic!("expected terminal_removed, got {other:?}"),
    }
}

#[test]
fn remove_takes_an_exited_terminal_off_every_watching_clients_list() {
    let env = Env::new();
    let mut a = env.client(true);
    let mut b = env.client(false);

    env.control().exit(&env.t1, None);
    wait_exited(&mut a, &env.t1);

    env.remove(&mut a, 7, &env.t1);
    expect_removed(&mut a, 7, &env.t1);
    assert_eq!(
        env.control()
            .calls()
            .iter()
            .filter(|call| matches!(call, FakeCall::Remove { term } if *term == env.t1))
            .count(),
        1
    );
    let a_push = wait_gone(&mut a, &env.t1);
    let b_push = wait_gone(&mut b, &env.t1);
    for push in [&a_push, &b_push] {
        assert!(state_in(push, &env.t2).is_some());
        assert!(
            push.spaces.iter().any(|space| space.id == env.space),
            "work is still in spaces, since T2 holds it"
        );
    }

    env.end(&mut a, 8, &env.t2);
    expect_ended(&mut a, 8, &env.t2);
    wait_exited(&mut a, &env.t2);
    env.remove(&mut a, 9, &env.t2);
    expect_removed(&mut a, 9, &env.t2);
    let last = wait_terminals(&mut a, |push| {
        state_in(push, &env.t2).is_none() && !push.spaces.iter().any(|space| space.id == env.space)
    });
    assert!(last.spaces.iter().all(|space| space.id != env.space));
}

#[test]
fn a_new_name_reaches_every_list_and_an_empty_one_brings_the_old_one_back() {
    let env = Env::new();
    let mut a = env.client(true);
    let mut b = env.client(false);
    let name_in = |push: &Terminals| {
        push.terminals
            .iter()
            .find(|known| known.id == env.t1)
            .map(|known| known.name.clone())
    };
    let old = name_in(&wait_terminals(&mut a, |_| true)).unwrap();
    for (request, name, shown) in [(5, " Build ", "Build"), (6, "", old.as_str())] {
        a.send(&ClientMessage::RenameTerminal(RenameTerminal {
            request: RequestId(request),
            space: env.space.clone(),
            terminal: env.t1.clone(),
            name: name.to_owned(),
        }));
        match reply(&mut a, request) {
            DaemonMessage::TerminalRenamed(done) => assert_eq!(done.terminal, env.t1),
            other => panic!("expected terminal_renamed, got {other:?}"),
        }
        for client in [&mut a, &mut b] {
            wait_terminals(client, |push| name_in(push).as_deref() == Some(shown));
        }
    }
    b.send(&ClientMessage::RenameTerminal(RenameTerminal {
        request: RequestId(7),
        space: env.space.clone(),
        terminal: env.t1.clone(),
        name: "x".to_owned(),
    }));
    expect_error(&mut b, 7, ErrorCode::InvalidRequest);
}

#[test]
fn end_kills_a_running_terminal_and_the_list_shows_it_exited() {
    let env = Env::new();
    let mut client = env.client(true);

    env.end(&mut client, 3, &env.t1);
    expect_ended(&mut client, 3, &env.t1);
    assert_eq!(
        env.calls_naming(&env.t1),
        vec![FakeCall::Kill {
            term: env.t1.clone()
        }]
    );
    wait_exited(&mut client, &env.t1);

    env.remove(&mut client, 4, &env.t1);
    expect_removed(&mut client, 4, &env.t1);
}

#[test]
fn ending_an_exited_terminal_calls_no_kill() {
    let env = Env::new();
    let mut client = env.client(true);
    env.control().exit(&env.t1, Some(0));
    wait_exited(&mut client, &env.t1);

    env.end(&mut client, 3, &env.t1);
    expect_ended(&mut client, 3, &env.t1);
    assert_eq!(env.calls_of_kind(false), 0);
}

#[test]
fn a_space_the_connection_doesnt_watch_is_refused_without_a_backend_call() {
    let env = Env::new();
    let other = env
        ._scratch
        .path()
        .join("other")
        .to_str()
        .unwrap()
        .to_string();

    let mut watching = env.client(true);
    env.end_in(&mut watching, 1, &other, &env.t3);
    let text = expect_error(&mut watching, 1, ErrorCode::InvalidRequest);
    assert_eq!(text, "the connection isn't watching that space");
    env.remove_in(&mut watching, 2, &other, &env.t3);
    expect_error(&mut watching, 2, ErrorCode::InvalidRequest);
    env.end_in(&mut watching, 3, "/nonexistent", &env.t1);
    expect_error(&mut watching, 3, ErrorCode::UnknownSpace);

    let mut never_watched = env.client(false);
    env.end(&mut never_watched, 4, &env.t1);
    expect_error(&mut never_watched, 4, ErrorCode::InvalidRequest);
    env.control().exit(&env.t2, None);
    wait_exited(&mut never_watched, &env.t2);
    env.remove(&mut never_watched, 5, &env.t2);
    expect_error(&mut never_watched, 5, ErrorCode::InvalidRequest);

    for terminal in [&env.t1, &env.t2, &env.t3] {
        assert_eq!(env.calls_naming(terminal), Vec::new());
    }
}

#[test]
fn backend_refusals_map_to_codes() {
    let env = Env::new();
    let mut client = env.client(true);

    env.control().exit(&env.t1, None);
    wait_exited(&mut client, &env.t1);
    env.control()
        .fail_next_remove(BackendError::StillRunning(env.t1.clone()));
    env.remove(&mut client, 1, &env.t1);
    expect_error(&mut client, 1, ErrorCode::StillRunning);
    env.control()
        .fail_next_remove(BackendError::RemoteTerminal(env.t1.clone()));
    env.remove(&mut client, 2, &env.t1);
    expect_error(&mut client, 2, ErrorCode::RemoteTerminal);
    env.remove(&mut client, 3, &env.t1);
    expect_removed(&mut client, 3, &env.t1);
    assert_eq!(
        env.calls_naming(&env.t1),
        vec![FakeCall::Remove {
            term: env.t1.clone()
        }],
        "both hooks were consumed by the daemon's calls and none leaked"
    );

    env.control()
        .fail_next_kill(BackendError::UnknownTerminal(env.t2.clone()));
    env.end(&mut client, 4, &env.t2);
    expect_ended(&mut client, 4, &env.t2);
    assert_eq!(env.calls_naming(&env.t2), Vec::new());
    env.control()
        .fail_next_kill(BackendError::Failed("boom".to_string()));
    env.end(&mut client, 5, &env.t2);
    let text = expect_error(&mut client, 5, ErrorCode::Internal);
    assert_eq!(text, "couldn't end the terminal: backend failure: boom");
    env.end(&mut client, 6, &env.t2);
    expect_ended(&mut client, 6, &env.t2);
    assert_eq!(
        env.calls_naming(&env.t2),
        vec![FakeCall::Kill {
            term: env.t2.clone()
        }]
    );
}

#[test]
fn an_unlisted_or_remote_terminal_is_unknown_terminal_with_no_backend_call() {
    let env = Env::new();
    let mut client = env.client(true);
    let remote = env.control().remote_twin(&env.t1);
    let missing = TermId("fake:t99".to_string());

    let mut request = 1;
    for terminal in [&missing, &remote, &env.t3] {
        env.end(&mut client, request, terminal);
        expect_error(&mut client, request, ErrorCode::UnknownTerminal);
        env.remove(&mut client, request + 1, terminal);
        expect_error(&mut client, request + 1, ErrorCode::UnknownTerminal);
        request += 2;
    }
    for terminal in [&missing, &remote, &env.t3] {
        assert_eq!(env.calls_naming(terminal), Vec::new());
    }
    assert_eq!(env.calls_of_kind(false) + env.calls_of_kind(true), 0);
}

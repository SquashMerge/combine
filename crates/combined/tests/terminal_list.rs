#![cfg(feature = "test-support")]
//! The terminal list: terminals and spaces as `terminals` snapshots report them.

mod common;

use combine_protocol::HostId;
use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, RequestId, SpaceInfo, SpaceKind, TermId,
    TerminalState, WatchTerminals,
};
use combined::core::{
    AppendTime, BuiltIn, BuiltInNote, Core, CoreConfig, EventBus, EventLimits, IdSource,
    TerminalList,
};
use combined::model::{AgentState, AgentStatus, Millis, SpaceId, TermEvent, TermInfo, TermState};
use combined::ports::Capabilities;
use common::{fake_backend_info, FakeGitProbe};

fn id(text: &str) -> TermId {
    TermId(text.to_string())
}

fn info(term: &str, cwd: &str) -> TermInfo {
    TermInfo {
        id: id(term),
        cwd: cwd.to_string(),
        argv: vec!["sh".to_string()],
        state: TermState::Running,
        labels: Default::default(),
        cols: 80,
        rows: 24,
        title: None,
        agent: None,
    }
}

fn list() -> TerminalList {
    TerminalList::new(
        Box::new(FakeGitProbe::default().with_repository("/work/repo")),
        fake_backend_info(),
    )
}

fn ids(list: &TerminalList) -> Vec<String> {
    list.snapshot(None)
        .terminals
        .into_iter()
        .map(|terminal| terminal.id.0)
        .collect()
}

#[test]
fn list_then_snapshot_reports_terminals_and_spaces_in_list_order() {
    let mut list = list();
    list.apply_list(&[
        info("fake:b", "/work/repo/src"),
        info("fake:a", "/work/repo"),
        info("fake:c", "/tmp/scratch"),
    ]);
    let snapshot = list.snapshot(Some(RequestId(7)));
    assert_eq!(snapshot.request, Some(RequestId(7)));
    assert_eq!(ids(&list), ["fake:b", "fake:a", "fake:c"]);
    assert_eq!(
        snapshot.spaces,
        [
            SpaceInfo {
                id: "/tmp/scratch".to_string(),
                kind: SpaceKind::Folder,
                terminals: vec![id("fake:c")],
            },
            SpaceInfo {
                id: "/work/repo".to_string(),
                kind: SpaceKind::Repository,
                terminals: vec![id("fake:b"), id("fake:a")],
            },
        ]
    );
    assert_eq!(snapshot.terminals[0].state, TerminalState::Running);
    assert_eq!(snapshot.terminals[0].exit_code, None);
}

#[test]
fn order_is_not_id_order() {
    let mut list = list();
    list.apply_list(&[
        info("fake:t2", "/work/repo"),
        info("fake:t10", "/work/repo"),
        info("fake:t1", "/work/repo"),
    ]);
    assert_eq!(ids(&list), ["fake:t2", "fake:t10", "fake:t1"]);
    assert_eq!(
        list.snapshot(None).spaces[0].terminals,
        [id("fake:t2"), id("fake:t10"), id("fake:t1")]
    );
}

#[test]
fn created_for_known_id_replaces_in_place() {
    let mut list = list();
    list.apply_list(&[
        info("fake:b", "/work/repo"),
        info("fake:a", "/work/repo"),
        info("fake:c", "/work/repo"),
    ]);
    let mut again = info("fake:a", "/work/repo");
    again.cols = 100;
    list.apply_event(&TermEvent::Created(again));
    let snapshot = list.snapshot(None);
    assert_eq!(ids(&list), ["fake:b", "fake:a", "fake:c"]);
    assert_eq!(snapshot.terminals[1].cols, 100);
    assert_eq!(
        snapshot.spaces[0].terminals,
        [id("fake:b"), id("fake:a"), id("fake:c")]
    );
}

#[test]
fn changed_keeps_place_and_unknown_changed_is_appended() {
    let mut list = list();
    list.apply_list(&[info("fake:b", "/work/repo"), info("fake:a", "/work/repo")]);
    let mut resized = info("fake:b", "/work/repo");
    resized.cols = 90;
    list.apply_event(&TermEvent::Changed(resized));
    list.apply_event(&TermEvent::Changed(info("fake:0", "/work/repo")));
    let snapshot = list.snapshot(None);
    assert_eq!(ids(&list), ["fake:b", "fake:a", "fake:0"]);
    assert_eq!(snapshot.terminals[0].cols, 90);
    assert_eq!(
        snapshot.spaces[0].terminals,
        [id("fake:b"), id("fake:a"), id("fake:0")]
    );
}

#[test]
fn exited_keeps_place_lost_removes_restarted_changes_nothing() {
    let mut list = list();
    list.apply_list(&[
        info("fake:c", "/work/repo"),
        info("fake:a", "/work/repo"),
        info("fake:b", "/work/repo"),
    ]);
    list.take_changed();
    list.apply_event(&TermEvent::Exited {
        id: id("fake:a"),
        exit_code: Some(1),
    });
    assert_eq!(ids(&list), ["fake:c", "fake:a", "fake:b"]);
    assert_eq!(
        list.snapshot(None).terminals[1].state,
        TerminalState::Exited
    );
    assert!(list.take_changed());
    list.apply_event(&TermEvent::Restarted { id: id("fake:c") });
    assert!(!list.take_changed());
    assert_eq!(ids(&list), ["fake:c", "fake:a", "fake:b"]);
    list.apply_event(&TermEvent::Lost { id: id("fake:a") });
    assert_eq!(ids(&list), ["fake:c", "fake:b"]);
    assert_eq!(
        list.snapshot(None).spaces[0].terminals,
        [id("fake:c"), id("fake:b")]
    );
}

#[test]
fn recreated_after_lost_is_appended() {
    let mut list = list();
    list.apply_list(&[info("fake:b", "/work/repo"), info("fake:a", "/work/repo")]);
    list.apply_event(&TermEvent::Lost { id: id("fake:b") });
    list.apply_event(&TermEvent::Created(info("fake:b", "/work/repo")));
    assert_eq!(ids(&list), ["fake:a", "fake:b"]);
    assert_eq!(
        list.snapshot(None).spaces[0].terminals,
        [id("fake:a"), id("fake:b")]
    );
}

#[test]
fn duplicate_ids_in_a_list_keep_the_first() {
    let mut list = list();
    let mut second = info("fake:a", "/tmp/scratch");
    second.cols = 111;
    list.apply_list(&[
        info("fake:a", "/work/repo"),
        info("fake:b", "/work/repo"),
        second,
    ]);
    let snapshot = list.snapshot(None);
    assert_eq!(ids(&list), ["fake:a", "fake:b"]);
    assert_eq!(snapshot.terminals[0].cols, 80);
    assert_eq!(snapshot.spaces.len(), 1);
    assert_eq!(snapshot.spaces[0].id, "/work/repo");
    assert_eq!(snapshot.spaces[0].terminals, [id("fake:a"), id("fake:b")]);
}

#[test]
fn space_listed_tracks_placements() {
    let mut list = list();
    let repo = SpaceId("/work/repo".to_string());
    assert!(!list.space_listed(&repo));
    list.apply_list(&[info("fake:1", "/work/repo/src")]);
    assert!(list.space_listed(&repo));
    assert!(!list.space_listed(&SpaceId("/elsewhere".to_string())));
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    assert!(!list.space_listed(&repo));
    list.apply_event(&TermEvent::Created(info("fake:2", "/work/repo")));
    assert!(list.space_listed(&repo));
}

#[test]
fn created_and_changed_events_update_the_terminal() {
    let mut list = list();
    list.apply_event(&TermEvent::Created(info("fake:1", "/work/repo")));
    assert_eq!(ids(&list), ["fake:1"]);
    let mut resized = info("fake:1", "/work/repo");
    resized.cols = 120;
    list.apply_event(&TermEvent::Changed(resized));
    let snapshot = list.snapshot(None);
    assert_eq!(snapshot.terminals.len(), 1);
    assert_eq!(snapshot.terminals[0].cols, 120);
}

#[test]
fn exited_event_keeps_the_terminal_with_its_exit_code() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: Some(3),
    });
    let snapshot = list.snapshot(None);
    assert_eq!(snapshot.terminals[0].state, TerminalState::Exited);
    assert_eq!(snapshot.terminals[0].exit_code, Some(3));
    assert_eq!(snapshot.spaces[0].terminals, [id("fake:1")]);
}

#[test]
fn lost_event_removes_the_terminal_and_empties_its_space() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    let snapshot = list.snapshot(None);
    assert!(snapshot.terminals.is_empty());
    assert!(snapshot.spaces.is_empty());
}

#[test]
fn restarted_event_changes_nothing() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    assert!(list.take_changed());
    let before = list.snapshot(None);
    list.apply_event(&TermEvent::Restarted { id: id("fake:1") });
    assert!(!list.take_changed());
    assert_eq!(list.snapshot(None), before);
}

#[test]
fn take_changed_reports_each_change_once() {
    let mut list = list();
    assert!(!list.take_changed());
    list.apply_list(&[]);
    assert!(list.take_changed());
    assert!(!list.take_changed());
    list.apply_event(&TermEvent::Created(info("fake:1", "/work/repo")));
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    assert!(list.take_changed());
    assert!(!list.take_changed());
}

#[test]
fn core_answers_watch_terminals_with_invalid_request() {
    let capabilities = Capabilities {
        ordered_attach: true,
        byte_credit: false,
        initial_credit: 0,
        display_queries: true,
        automatic_replies: true,
        resync_signal: true,
        agent_state: false,
        prompt_delivery: false,
        submit_guard: false,
    };
    let mut core = Core::new(CoreConfig::default(), capabilities).unwrap();
    let connection = core.connect();
    core.client_message(
        connection,
        ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(5),
        }),
        Millis(0),
    );
    let messages = core.pull(connection, usize::MAX, Millis(0));
    assert_eq!(messages.len(), 1);
    match &messages[0] {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            assert_eq!(error.message, "unexpected watch_terminals");
            assert_eq!(error.request, Some(RequestId(5)));
            assert_eq!(error.attachment, None);
        }
        other => panic!("not an error: {other:?}"),
    }
}

fn status(state: AgentState, turn: u64) -> AgentStatus {
    AgentStatus {
        turn,
        ..AgentStatus::new(state)
    }
}

fn with_agent(mut info: TermInfo, agent: AgentStatus) -> TermInfo {
    info.agent = Some(agent);
    info
}

fn kinds(notes: &[BuiltInNote]) -> Vec<&'static str> {
    notes.iter().map(|note| note.event.topic()).collect()
}

fn repo() -> SpaceId {
    SpaceId("/work/repo".to_string())
}

#[test]
fn changes_note_created_status_turn_finished_and_lost() {
    let mut list = list();
    list.apply_event(&TermEvent::Created(with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Working, 0),
    )));
    let notes = list.take_notes();
    assert_eq!(kinds(&notes), ["terminal.created", "agent.status"]);
    assert!(notes.iter().all(|note| note.space == repo()));
    assert_eq!(
        notes[0].event.payload_text(),
        r#"{"terminal":"fake:1","argv":["sh"],"cwd":"/work/repo"}"#
    );
    list.apply_event(&TermEvent::Changed(with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Done, 1),
    )));
    assert_eq!(kinds(&list.take_notes()), ["agent.status", "agent.turn"]);
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: Some(3),
    });
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    assert_eq!(
        kinds(&list.take_notes()),
        ["agent.status", "terminal.finished", "terminal.lost"]
    );
}

#[test]
fn exit_notes_a_null_status_before_finished() {
    let mut list = list();
    list.apply_list(&[with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Working, 0),
    )]);
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: None,
    });
    let notes = list.take_notes();
    assert_eq!(kinds(&notes), ["agent.status", "terminal.finished"]);
    match &notes[0].event {
        BuiltIn::AgentStatusChanged(change) => {
            assert!(change.ending);
            assert_eq!(change.status, None);
            assert_eq!(change.previous, Some(status(AgentState::Working, 0)));
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(
        notes[1].event.payload_text(),
        r#"{"terminal":"fake:1","exit_code":null}"#
    );
}

#[test]
fn restarted_is_noted_before_the_early_return() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    list.apply_event(&TermEvent::Restarted { id: id("fake:1") });
    assert_eq!(kinds(&list.take_notes()), ["terminal.restarted"]);
    list.apply_event(&TermEvent::Restarted { id: id("fake:9") });
    assert!(list.take_notes().is_empty());
}

#[test]
fn a_changed_size_alone_notes_nothing() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    let mut resized = info("fake:1", "/work/repo");
    resized.cols = 120;
    list.apply_event(&TermEvent::Changed(resized));
    assert!(list.take_notes().is_empty());
}

#[test]
fn lost_reads_the_space_before_the_placement_goes() {
    let mut list = list();
    list.apply_list(&[info("fake:1", "/work/repo")]);
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    let notes = list.take_notes();
    assert_eq!(kinds(&notes), ["terminal.lost"]);
    assert_eq!(notes[0].space, repo());
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    assert!(list.take_notes().is_empty());
}

#[test]
fn a_repeated_created_is_not_a_new_terminal() {
    let mut list = list();
    list.apply_event(&TermEvent::Created(info("fake:1", "/work/repo")));
    list.apply_event(&TermEvent::Created(info("fake:1", "/work/repo")));
    assert_eq!(kinds(&list.take_notes()), ["terminal.created"]);
    list.apply_event(&TermEvent::Changed(info("fake:2", "/work/repo")));
    assert_eq!(kinds(&list.take_notes()), ["terminal.created"]);
}

#[test]
fn apply_list_notes_nothing() {
    let mut list = list();
    list.apply_list(&[with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Working, 2),
    )]);
    list.apply_list(&[]);
    assert!(list.take_notes().is_empty());
}

#[test]
fn a_turn_jump_gives_one_turn_note_with_the_new_count() {
    let mut list = list();
    list.apply_list(&[with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Working, 3),
    )]);
    list.apply_event(&TermEvent::Changed(with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Done, 7),
    )));
    let notes = list.take_notes();
    assert_eq!(kinds(&notes), ["agent.status", "agent.turn"]);
    assert_eq!(
        notes[1].event.payload_text(),
        r#"{"terminal":"fake:1","turn":7,"state":"done"}"#
    );
}

#[test]
fn a_list_without_agent_state_notes_no_agent_events() {
    let mut list = list();
    list.set_agent_state(false);
    list.apply_event(&TermEvent::Created(with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Working, 0),
    )));
    list.apply_event(&TermEvent::Changed(with_agent(
        info("fake:1", "/work/repo"),
        status(AgentState::Done, 4),
    )));
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: Some(0),
    });
    assert_eq!(
        kinds(&list.take_notes()),
        ["terminal.created", "terminal.finished"]
    );
}

struct Counter(u64);

impl IdSource for Counter {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn new_bus() -> EventBus {
    EventBus::new(HostId("host".to_string()), EventLimits::default())
}

/// Feeds the list's notes into a bus at time `t`.
fn feed(list: &mut TerminalList, bus: &mut EventBus, ids: &mut Counter, t: u64) {
    for note in list.take_notes() {
        bus.publish(
            note,
            AppendTime {
                now: Millis(t),
                time_ms: t,
            },
            ids,
        );
    }
}

fn bus_events(bus: &EventBus) -> Vec<String> {
    bus.read(&repo(), None)
        .events
        .into_iter()
        .map(|event| format!("{}:{}", event.topic, event.payload))
        .collect()
}

/// A running terminal that spends its status bucket with 20 state changes, then has its
/// status cleared (herdr-core's `status: null`, or the `Changed` of a missed watch's diff).
/// The clear waits, so the list holds no status when the terminal ends.
fn spend_then_clear(list: &mut TerminalList) {
    list.apply_event(&TermEvent::Created(info("fake:1", "/work/repo")));
    for n in 0..20 {
        let state = if n % 2 == 0 {
            AgentState::Working
        } else {
            AgentState::Blocked
        };
        list.apply_event(&TermEvent::Changed(with_agent(
            info("fake:1", "/work/repo"),
            status(state, 0),
        )));
    }
    list.apply_event(&TermEvent::Changed(info("fake:1", "/work/repo")));
}

/// herdr-core sends `status: null` just before `finished` (fixture seq 15, 16). The bus
/// appends that clear before `terminal.finished`, though the list noted no status change at
/// the exit.
#[test]
fn a_clear_that_waits_lands_before_finished_through_the_list() {
    let mut list = list();
    let mut bus = new_bus();
    let mut ids = Counter(0);
    spend_then_clear(&mut list);
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: Some(0),
    });
    feed(&mut list, &mut bus, &mut ids, 0);
    bus.flush(AppendTime {
        now: Millis(50),
        time_ms: 50,
    });
    let got = bus_events(&bus);
    assert_eq!(
        got[got.len() - 2..],
        [
            r#"agent.status:{"terminal":"fake:1","status":null}"#.to_owned(),
            r#"terminal.finished:{"terminal":"fake:1","exit_code":0}"#.to_owned()
        ],
        "{got:?}"
    );
    assert_eq!(bus.next_deadline(Millis(50)), None);
}

/// The same for a terminal the backend removes before the clear's turn comes.
#[test]
fn a_clear_that_waits_lands_before_lost_through_the_list() {
    let mut list = list();
    let mut bus = new_bus();
    let mut ids = Counter(0);
    spend_then_clear(&mut list);
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    feed(&mut list, &mut bus, &mut ids, 0);
    let got = bus_events(&bus);
    assert_eq!(
        got[got.len() - 2..],
        [
            r#"agent.status:{"terminal":"fake:1","status":null}"#.to_owned(),
            r#"terminal.lost:{"terminal":"fake:1"}"#.to_owned()
        ],
        "{got:?}"
    );
    assert_eq!(bus.next_deadline(Millis(0)), None);
}

/// A terminal listed at start (the baseline) ends with no status ever appended: no clear is
/// added. A backend without `agent_state` gives the bus no status either.
#[test]
fn a_terminal_with_no_status_ends_with_no_clear() {
    let mut start = list();
    let mut bus = new_bus();
    let mut ids = Counter(0);
    start.apply_list(&[info("fake:1", "/work/repo")]);
    start.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: None,
    });
    start.apply_event(&TermEvent::Lost { id: id("fake:1") });
    feed(&mut start, &mut bus, &mut ids, 0);
    assert_eq!(
        bus_events(&bus),
        [
            r#"terminal.finished:{"terminal":"fake:1","exit_code":null}"#.to_owned(),
            r#"terminal.lost:{"terminal":"fake:1"}"#.to_owned()
        ]
    );
    let mut off = list();
    off.set_agent_state(false);
    let mut quiet = new_bus();
    off.apply_event(&TermEvent::Created(with_agent(
        info("fake:2", "/work/repo"),
        status(AgentState::Working, 0),
    )));
    off.apply_event(&TermEvent::Exited {
        id: id("fake:2"),
        exit_code: Some(0),
    });
    feed(&mut off, &mut quiet, &mut ids, 0);
    assert_eq!(
        bus_events(&quiet),
        [
            r#"terminal.created:{"terminal":"fake:2","argv":["sh"],"cwd":"/work/repo"}"#.to_owned(),
            r#"terminal.finished:{"terminal":"fake:2","exit_code":0}"#.to_owned()
        ]
    );
}

/// A terminal listed at start with a status: the bus appended none for it (the baseline
/// appends nothing), so its exit or loss adds no clear either.
#[test]
fn a_status_at_start_ends_with_no_clear() {
    for lost in [false, true] {
        let mut start = list();
        let mut bus = new_bus();
        let mut ids = Counter(0);
        start.apply_list(&[with_agent(
            info("fake:1", "/work/repo"),
            status(AgentState::Working, 0),
        )]);
        assert!(start.take_notes().is_empty());
        let end = if lost {
            start.apply_event(&TermEvent::Lost { id: id("fake:1") });
            r#"terminal.lost:{"terminal":"fake:1"}"#
        } else {
            start.apply_event(&TermEvent::Exited {
                id: id("fake:1"),
                exit_code: Some(0),
            });
            r#"terminal.finished:{"terminal":"fake:1","exit_code":0}"#
        };
        feed(&mut start, &mut bus, &mut ids, 0);
        assert_eq!(bus_events(&bus), [end.to_owned()], "lost: {lost}");
    }
}

#[test]
fn terminal_state_reads_running_exited_and_unlisted() {
    let mut list = list();
    list.apply_list(&[info("fake:a", "/work/repo"), info("fake:b", "/work/repo")]);
    list.apply_event(&TermEvent::Exited {
        id: id("fake:b"),
        exit_code: Some(3),
    });
    assert_eq!(list.terminal_state(&id("fake:a")), Some(TermState::Running));
    assert_eq!(
        list.terminal_state(&id("fake:b")),
        Some(TermState::Exited { exit_code: Some(3) })
    );
    assert_eq!(list.terminal_state(&id("fake:z")), None);
    list.apply_event(&TermEvent::Lost { id: id("fake:b") });
    assert_eq!(list.terminal_state(&id("fake:b")), None);
}

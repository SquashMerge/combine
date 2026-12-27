#![cfg(feature = "test-support")]
//! The terminal list: terminals and spaces as `terminals` snapshots report them.

mod common;

use combine_protocol::HostId;
use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, RequestId, SpaceInfo, SpaceKind, TermId,
    TerminalState, WatchTerminals,
};
use combined::core::{
    AppendTime, BuiltIn, BuiltInNote, Core, CoreConfig, Departure, EventBus, EventLimits, IdSource,
    ListChange, TerminalList,
};
use combined::model::{
    AgentState, AgentStatus, Millis, SpaceId, TermEvent, TermGroup, TermInfo, TermState,
};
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
        foreground_cwd: None,
        group: None,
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
                name: "scratch".to_string(),
                sessions: Vec::new(),
            },
            SpaceInfo {
                id: "/work/repo".to_string(),
                kind: SpaceKind::Repository,
                terminals: vec![id("fake:b"), id("fake:a")],
                name: "repo".to_string(),
                sessions: Vec::new(),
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
        file_put: false,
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

/// A terminal in a terminal manager's group `key`, named `"<space> / <tab>"` there.
fn herdr_tab(term: &str, cwd: &str, now_in: Option<&str>, key: &str, place: &str) -> TermInfo {
    let mut info = info(term, cwd);
    let (space, tab) = place.split_once(" / ").expect("a place");
    info.group = Some(TermGroup {
        key: key.to_string(),
        space_name: Some(space.to_string()),
        tab_name: Some(tab.to_string()),
    });
    info.foreground_cwd = now_in.map(str::to_string);
    info
}

fn snapshot_spaces(list: &TerminalList) -> Vec<(String, String, Vec<String>)> {
    list.snapshot(None)
        .spaces
        .into_iter()
        .map(|space| {
            (
                space.id,
                space.name,
                space.terminals.into_iter().map(|t| t.0).collect(),
            )
        })
        .collect()
}

#[test]
fn snapshot_names_terminals_from_labels_where_and_argv() {
    let mut list = list();
    let mut named = info("fake:1", "/work/repo");
    named.labels = [("name".to_string(), "build \u{202E}box".to_string())].into();
    named.group = herdr_tab("fake:1", "/work/repo", None, "sp1", "repo / ignored").group;
    let mut tab = herdr_tab("fake:2", "/work/repo", None, "sp1", "repo / OpenCode");
    tab.argv = vec![
        "sh".to_string(),
        "-c".to_string(),
        "exec opencode".to_string(),
    ];
    let mut program = info("fake:3", "/work/repo");
    program.argv = vec!["/usr/local/bin/claude".to_string()];
    let mut bare = info("fake:4", "/work/repo");
    bare.argv = Vec::new();
    list.apply_list(&[named, tab, program, bare]);
    let names: Vec<String> = list
        .snapshot(None)
        .terminals
        .into_iter()
        .map(|terminal| terminal.name)
        .collect();
    assert_eq!(names, ["build box", "OpenCode", "claude", "fake:4"]);
    assert_eq!(
        snapshot_spaces(&list),
        [(
            "/work/repo".to_string(),
            "repo".to_string(),
            vec![
                "fake:1".to_string(),
                "fake:2".to_string(),
                "fake:3".to_string(),
                "fake:4".to_string()
            ]
        )]
    );
}

#[test]
fn an_events_name_has_the_id_only_when_the_space_has_the_name_twice() {
    let mut list = list();
    let named = |id: &str, folder: &str| {
        let mut info = info(id, folder);
        info.argv = vec!["/usr/local/bin/claude".to_owned()];
        info
    };
    list.apply_list(&[
        named("fake:1", "/work/repo"),
        named("fake:2", "/work/repo"),
        info("fake:3", "/work/repo"),
        named("fake:4", "/elsewhere"),
    ]);
    let names: Vec<String> = list
        .event_names()
        .into_iter()
        .map(|(_, name)| name)
        .collect();
    assert_eq!(names[0], "claude \u{b7} fake:1");
    assert_eq!(names[1], "claude \u{b7} fake:2");
    assert_eq!(names[2], list.snapshot(None).terminals[2].name);
    assert_eq!(names[3], "claude");
    list.apply_event(&TermEvent::Lost {
        id: TermId("fake:2".to_owned()),
    });
    assert_eq!(list.event_names()[0].1, "claude");
}

#[test]
fn an_events_names_are_compared_as_they_are_seen() {
    let mut list = list();
    let called = |id: &str, name: &str| {
        let mut info = info(id, "/work/repo");
        info.group = Some(TermGroup {
            key: id.to_owned(),
            space_name: None,
            tab_name: Some(name.to_owned()),
        });
        info
    };
    let mut names = |names: &[&str]| -> Vec<String> {
        let infos = (1..)
            .zip(names)
            .map(|(at, name)| called(&format!("t{at}"), name));
        list.apply_list(&infos.collect::<Vec<_>>());
        let names = list.event_names().into_iter();
        names.map(|(_, name)| name).collect()
    };
    // Zero-width, a soft hyphen, a variation selector and a tag character draw nothing.
    for hidden in [
        "\u{200b}",
        "\u{ad}",
        "\u{fe0f}",
        "\u{e0061}",
        "\u{2060}",
        "\u{3164}",
    ] {
        let twin = format!("build{hidden}er");
        assert_eq!(
            names(&["builder", &twin]),
            ["builder \u{b7} t1".to_owned(), format!("{twin} \u{b7} t2")],
            "{hidden:?}"
        );
    }
    // One that draws nothing at all is told by its ID.
    assert_eq!(names(&["\u{2060}\u{200b}", "builder"]), ["t1", "builder"]);
    // Nor can a name be what another one's is with its ID.
    assert_eq!(
        names(&["claude", "claude", "claude \u{b7} t1"]),
        [
            "claude \u{b7} t1",
            "claude \u{b7} t2",
            "claude \u{b7} t1 \u{b7} t3"
        ]
    );
    // Nor what another one has in its name's place, or got only because of a third.
    assert_eq!(names(&["\u{200b}", "t1"]), ["t1", "t1 \u{b7} t2"]);
    assert_eq!(
        names(&[
            "build",
            "build",
            "build \u{b7} t1",
            "build \u{b7} t1 \u{b7} t3"
        ]),
        [
            "build \u{b7} t1",
            "build \u{b7} t2",
            "build \u{b7} t1 \u{b7} t3",
            "build \u{b7} t1 \u{b7} t3 \u{b7} t4"
        ]
    );
}

#[test]
fn a_foreground_change_that_moves_no_space_tells_no_client() {
    let mut list = list();
    list.apply_list(&[
        herdr_tab(
            "fake:1",
            "/work/repo",
            Some("/work/repo"),
            "sp1",
            "repo / a",
        ),
        herdr_tab(
            "fake:2",
            "/work/repo",
            Some("/work/repo"),
            "sp1",
            "repo / b",
        ),
    ]);
    list.take_change();
    list.apply_event(&TermEvent::Changed(herdr_tab(
        "fake:2",
        "/work/repo",
        Some("/elsewhere"),
        "sp1",
        "repo / b",
    )));
    assert_eq!(list.take_change(), ListChange::None);
    assert_eq!(
        list.space_of_terminal(&id("fake:2")),
        Some(SpaceId("/work/repo".to_string()))
    );
}

#[test]
fn a_foreground_change_that_moves_a_space_is_a_terminals_change() {
    let mut list = list();
    list.apply_list(&[
        info("fake:0", "/work/repo"),
        herdr_tab("fake:1", "/work/repo", Some("/work/repo"), "sp1", "app / a"),
    ]);
    list.take_change();
    list.apply_event(&TermEvent::Changed(herdr_tab(
        "fake:1",
        "/work/repo",
        Some("/work/app"),
        "sp1",
        "app / a",
    )));
    assert_eq!(list.take_change(), ListChange::Terminals);
    assert_eq!(
        snapshot_spaces(&list),
        [
            (
                "/work/app".to_string(),
                "app".to_string(),
                vec!["fake:1".to_string()]
            ),
            (
                "/work/repo".to_string(),
                "repo".to_string(),
                vec!["fake:0".to_string()]
            ),
        ]
    );
    assert!(list.space_listed(&SpaceId("/work/app".to_string())));
    assert_eq!(
        list.space_for_cwd("/work/app/src"),
        Some(SpaceId("/work/app".to_string()))
    );
}

#[test]
fn an_exited_tab_counts_where_it_started() {
    let mut list = list();
    list.apply_list(&[herdr_tab(
        "fake:1",
        "/work/repo",
        Some("/work/app"),
        "sp1",
        "app / a",
    )]);
    assert_eq!(
        list.space_of_terminal(&id("fake:1")),
        Some(SpaceId("/work/app".to_string()))
    );
    list.take_change();
    list.apply_event(&TermEvent::Exited {
        id: id("fake:1"),
        exit_code: Some(0),
    });
    assert_eq!(list.take_change(), ListChange::Terminals);
    assert_eq!(
        list.space_of_terminal(&id("fake:1")),
        Some(SpaceId("/work/repo".to_string()))
    );
}

/// A new group renames terminals and may move them, so it is never a status-only change.
#[test]
fn a_change_of_group_alone_is_a_terminals_change() {
    let mut list = list();
    list.apply_list(&[herdr_tab("fake:1", "/work/repo", None, "sp1", "repo / a")]);
    list.take_change();
    list.apply_event(&TermEvent::Changed(herdr_tab(
        "fake:1",
        "/work/repo",
        None,
        "sp1",
        "repo / b",
    )));
    assert_eq!(list.take_change(), ListChange::Terminals);
    assert_eq!(list.snapshot(None).terminals[0].name, "b");
}

/// Feeds the list's departures, then its notes, into a bus at time `t`, as the server does.
fn feed_moves(list: &mut TerminalList, bus: &mut EventBus, ids: &mut Counter, t: u64) {
    let at = AppendTime {
        now: Millis(t),
        time_ms: t,
    };
    for departure in list.take_departures() {
        bus.terminal_left(&departure.space, &departure.terminal, at);
    }
    feed(list, bus, ids, t);
}

fn working(progress: u8) -> AgentStatus {
    AgentStatus {
        progress: Some(progress),
        ..status(AgentState::Working, 0)
    }
}

fn statuses_in(bus: &EventBus, space: &str, terminal: &str) -> Vec<String> {
    bus.read(&SpaceId(space.to_string()), None)
        .events
        .into_iter()
        .filter(|event| event.topic == "agent.status" && event.payload.contains(terminal))
        .map(|event| event.payload)
        .collect()
}

/// The reviewed case: a tab's status is appended in A and a newer one waits; the tab's `cd`
/// ties its group and moves it to B; the tab is then lost. A's bus gets a null status at the
/// move and nothing of the tab afterwards, though the wait has long passed.
#[test]
fn a_move_drops_the_status_waiting_in_the_old_space() {
    let mut list = list();
    let mut bus = new_bus();
    let mut ids = Counter(0);
    let a = "/work/repo";
    list.apply_list(&[
        herdr_tab("fake:1", a, Some(a), "sp1", "repo / one"),
        herdr_tab("fake:2", a, Some(a), "sp1", "repo / two"),
    ]);
    let tab = |now_in: &str, agent: AgentStatus| {
        with_agent(
            herdr_tab("fake:1", a, Some(now_in), "sp1", "repo / one"),
            agent,
        )
    };
    list.apply_event(&TermEvent::Changed(tab(a, working(10))));
    feed_moves(&mut list, &mut bus, &mut ids, 0);
    list.apply_event(&TermEvent::Changed(tab(a, working(20))));
    feed_moves(&mut list, &mut bus, &mut ids, 10);
    assert!(bus.next_deadline(Millis(10)).is_some(), "progress 20 waits");

    list.apply_event(&TermEvent::Changed(tab("/work/app", working(20))));
    let departures = list.take_departures();
    assert_eq!(
        departures,
        [
            Departure {
                space: repo(),
                terminal: id("fake:1")
            },
            Departure {
                space: repo(),
                terminal: id("fake:2")
            },
        ]
    );
    let at = AppendTime {
        now: Millis(20),
        time_ms: 20,
    };
    for departure in departures {
        bus.terminal_left(&departure.space, &departure.terminal, at);
    }
    feed(&mut list, &mut bus, &mut ids, 20);
    list.apply_event(&TermEvent::Lost { id: id("fake:1") });
    feed_moves(&mut list, &mut bus, &mut ids, 30);
    bus.flush(AppendTime {
        now: Millis(10_000),
        time_ms: 10_000,
    });

    let old = statuses_in(&bus, a, "fake:1");
    assert_eq!(old.len(), 2, "{old:?}");
    assert!(old[0].contains(r#""progress":10"#), "{old:?}");
    assert_eq!(old[1], r#"{"terminal":"fake:1","status":null}"#);
    assert_eq!(bus.next_deadline(Millis(10_000)), None);
}

/// A tab's exit changes its vote to the folder it started in, and that moves its group: every
/// tab still listed leaves the old space, whose bus clears the status it last appended.
#[test]
fn an_exit_that_changes_the_winning_folder_clears_the_old_space() {
    let mut list = list();
    let mut bus = new_bus();
    let mut ids = Counter(0);
    let (a, b) = ("/work/repo", "/work/app");
    list.apply_list(&[
        herdr_tab("fake:1", b, Some(b), "sp1", "repo / one"),
        herdr_tab("fake:2", b, Some(a), "sp1", "repo / two"),
        herdr_tab("fake:3", a, Some(a), "sp1", "repo / three"),
    ]);
    assert_eq!(list.space_of_terminal(&id("fake:3")), Some(repo()));
    list.apply_event(&TermEvent::Changed(with_agent(
        herdr_tab("fake:3", a, Some(a), "sp1", "repo / three"),
        working(10),
    )));
    feed_moves(&mut list, &mut bus, &mut ids, 0);

    list.apply_event(&TermEvent::Exited {
        id: id("fake:2"),
        exit_code: Some(0),
    });
    assert_eq!(
        list.space_of_terminal(&id("fake:3")),
        Some(SpaceId(b.to_string()))
    );
    let left: Vec<String> = list
        .take_departures()
        .into_iter()
        .inspect(|departure| assert_eq!(departure.space, repo()))
        .map(|departure| departure.terminal.0)
        .collect();
    assert_eq!(left, ["fake:1", "fake:2", "fake:3"]);
    for terminal in &left {
        bus.terminal_left(
            &repo(),
            &TermId(terminal.clone()),
            AppendTime {
                now: Millis(5),
                time_ms: 5,
            },
        );
    }
    assert_eq!(
        statuses_in(&bus, a, "fake:3").last().map(String::as_str),
        Some(r#"{"terminal":"fake:3","status":null}"#)
    );
    assert_eq!(statuses_in(&bus, a, "fake:1"), Vec::<String>::new());
}

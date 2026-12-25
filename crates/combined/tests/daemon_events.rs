#![cfg(feature = "test-support")]
//! The space event bus on the running server (fake backend, in-memory stores): each append
//! point, read through the test-only reader. Times are the fake wall clock's and the waits are
//! polls with a deadline, so nothing here measures a gap.

mod daemon_support;
mod panel_support;

use std::fs;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, GetPanel, PanelError, PanelState, RenderStatus,
    ReportRender, RequestId,
};
use combined::core::{EmitRefusal, EventLimits, TopicRefusal};
use combined::model::{
    AgentKind, AgentState, AgentStatus, BusEvent, EventCursor, EventSource, Provenance, SpaceId,
};
use combined::rpc::ServeOptions;
use combined::testing::{FakeConfig, PanelServer, PanelServerConfig, WireClient, START_WALL_MS};
use daemon_support::wait_until;
use panel_support::{markdown, mermaid, named, scratch, watch_panels, ANSWER_WAIT};
use serde_json::{json, Value};

fn agent_config() -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config
}

/// Returns once the server is serving, so it is already watching the backend: a terminal spawned
/// before that would be in its start-up list, which appends nothing.
fn serving(server: PanelServer) -> PanelServer {
    drop(WireClient::open(&server.socket));
    server
}

fn server_with_events(events: EventLimits, backend: FakeConfig) -> PanelServer {
    serving(PanelServer::start_with_backend(
        PanelServerConfig {
            options: ServeOptions {
                events,
                ..ServeOptions::default()
            },
            ..PanelServerConfig::default()
        },
        backend,
    ))
}

fn topics(events: &[BusEvent]) -> Vec<&str> {
    events.iter().map(|event| event.topic.as_str()).collect()
}

fn payload(event: &BusEvent) -> Value {
    serde_json::from_str(&event.payload).unwrap()
}

fn of_topic<'a>(events: &'a [BusEvent], topic: &str) -> Vec<&'a BusEvent> {
    events.iter().filter(|event| event.topic == topic).collect()
}

fn has(events: &[BusEvent], topic: &str) -> bool {
    events.iter().any(|event| event.topic == topic)
}

fn working(progress: u8) -> AgentStatus {
    AgentStatus {
        progress: Some(progress),
        ..AgentStatus::new(AgentState::Working)
    }
}

fn emitted(server: &PanelServer, topic: &str) -> EventCursor {
    server
        .panels
        .emit(&server.space, topic, "{}", None)
        .unwrap()
        .unwrap()
}

// AC28

#[test]
fn scripted_agent_and_terminal_changes_produce_the_built_in_events() {
    let server = server_with_events(EventLimits::default(), agent_config());
    let (t, t2) = (server.spawn_terminal(), server.spawn_terminal());
    server.control.set_agent(&t, Some(working(10)));
    server.control.set_agent(
        &t,
        Some(AgentStatus {
            turn: 1,
            ..AgentStatus::new(AgentState::Done)
        }),
    );
    server.control.exit(&t, Some(3));
    server.control.lose(&t2);
    let events = server.wait_events(&server.space, |events| has(events, "terminal.lost"));
    assert_eq!(
        topics(&events),
        [
            "terminal.created",
            "terminal.created",
            "agent.status",
            "agent.status",
            "agent.turn",
            "agent.status",
            "terminal.finished",
            "terminal.lost",
        ]
    );
    for (index, event) in events.iter().enumerate() {
        assert_eq!(event.seq, index as u64 + 1, "seqs are contiguous from 1");
        assert_eq!(event.time_ms, START_WALL_MS);
        assert_eq!(event.v, 1);
    }
    assert_eq!(
        events[4].payload,
        format!(r#"{{"terminal":"{}","turn":1,"state":"done"}}"#, t.0)
    );
    assert_eq!(events[4].source, EventSource::Daemon);
    assert_eq!(events[4].provenance, Provenance::Backend);
    assert_eq!(
        payload(&events[5]),
        json!({"terminal": t.0, "status": null})
    );
    assert_eq!(
        events[6].payload,
        format!(r#"{{"terminal":"{}","exit_code":3}}"#, t.0)
    );
    assert_eq!(events[7].payload, format!(r#"{{"terminal":"{}"}}"#, t2.0));
    assert_eq!(payload(&events[2])["status"]["progress"], 10);
}

#[test]
fn a_backend_without_agent_state_never_produces_agent_events() {
    let server = serving(PanelServer::start(PanelServerConfig::default()));
    let t = server.spawn_terminal();
    server.control.set_agent(&t, Some(working(10)));
    server.control.exit(&t, Some(0));
    let events = server.wait_events(&server.space, |events| has(events, "terminal.finished"));
    assert_eq!(topics(&events), ["terminal.created", "terminal.finished"]);
}

#[test]
fn events_go_to_the_space_the_terminal_was_placed_in() {
    let server = serving(PanelServer::start(PanelServerConfig::default()));
    let project = server.space.clone();
    let worktree_dir = std::path::Path::new(&project.0).join("wt");
    fs::create_dir_all(&worktree_dir).unwrap();
    fs::write(worktree_dir.join(".git"), "gitdir: elsewhere").unwrap();
    let other_dir = server.dir.path().join("other");
    fs::create_dir_all(other_dir.join(".git")).unwrap();
    let worktree = SpaceId(worktree_dir.to_str().unwrap().to_owned());
    let other = SpaceId(other_dir.to_str().unwrap().to_owned());
    let in_project = server.spawn_terminal();
    let in_worktree = server.spawn_terminal_in(&worktree_dir);
    let in_other = server.spawn_terminal_in(&other_dir);
    for (space, term) in [
        (&project, &in_project),
        (&worktree, &in_worktree),
        (&other, &in_other),
    ] {
        let events = server.wait_events(space, |events| has(events, "terminal.created"));
        assert_eq!(topics(&events), ["terminal.created"], "{}", space.0);
        assert_eq!(payload(&events[0])["terminal"], term.0);
    }
    server.control.set_cwd(&in_project, other.0.as_str());
    server.control.exit(&in_project, Some(0));
    let events = server.wait_events(&project, |events| has(events, "terminal.finished"));
    assert_eq!(topics(&events), ["terminal.created", "terminal.finished"]);
    assert_eq!(
        topics(&server.events(&worktree, None).events),
        ["terminal.created"]
    );
    assert_eq!(
        topics(&server.events(&other, None).events),
        ["terminal.created"]
    );
}

#[test]
fn missed_and_lost_watch_diffs_produce_their_events() {
    let server = server_with_events(EventLimits::default(), agent_config());
    let t = server.spawn_terminal();
    let at_turn = |state: AgentState, turn: u64| AgentStatus {
        turn,
        ..AgentStatus::new(state)
    };
    server
        .control
        .set_agent(&t, Some(at_turn(AgentState::Working, 3)));
    server
        .control
        .set_agent(&t, Some(at_turn(AgentState::Done, 7)));
    let events = server.wait_events(&server.space, |events| has(events, "agent.turn"));
    assert_eq!(
        topics(&events),
        [
            "terminal.created",
            "agent.status",
            "agent.status",
            "agent.turn"
        ]
    );
    assert_eq!(
        events[3].payload,
        format!(r#"{{"terminal":"{}","turn":7,"state":"done"}}"#, t.0)
    );
    server.control.restart_backend();
    server.control.set_agent(
        &t,
        Some(AgentStatus {
            kind: Some(AgentKind::Permission),
            turn: 7,
            ..AgentStatus::new(AgentState::Blocked)
        }),
    );
    let events = server.wait_events(&server.space, |events| {
        of_topic(events, "agent.status").len() == 3
    });
    assert_eq!(
        topics(&events)[4..],
        ["terminal.restarted", "agent.status"],
        "no agent.turn: the turn is unchanged"
    );
    assert_eq!(payload(&events[5])["status"]["state"], "blocked");
}

#[test]
fn panel_render_and_layout_events_are_appended() {
    let server = serving(PanelServer::start(PanelServerConfig::default()));
    let space = server.space.clone();
    server.spawn_terminal();
    assert!(wait_until(ANSWER_WAIT, || server
        .panels
        .list(&space)
        .is_ok()));
    let notes = server
        .panels
        .create(&space, named("notes", markdown("one")))
        .unwrap();
    let events = server.wait_events(&space, |events| {
        of_topic(events, "panel.state")
            .iter()
            .any(|event| payload(event)["state"] == "validated")
    });
    let panel_topics: Vec<&str> = topics(&events)
        .into_iter()
        .filter(|topic| topic.starts_with("panel.") || topic.starts_with("layout."))
        .collect();
    assert_eq!(
        panel_topics,
        ["panel.created", "panel.state", "panel.state"]
    );
    let created = of_topic(&events, "panel.created")[0];
    assert_eq!(payload(created)["created_by"], Value::Null);
    assert_eq!(payload(created)["panel"], "notes");
    // `layout.changed` is only for a revision above the one the first layout read left, and a
    // placement made before that read is part of it. A watch is answered once that read has
    // landed, so the placement of `notes2` is always after it.
    let (mut watcher, _) = WireClient::open(&server.socket);
    watch_panels(&mut watcher, &space, 800);
    server
        .panels
        .create(&space, named("notes2", markdown("two")))
        .unwrap();
    let events = server.wait_events(&space, |events| has(events, "layout.changed"));
    let revisions: Vec<u64> = of_topic(&events, "layout.changed")
        .iter()
        .map(|event| payload(event)["layout_revision"].as_u64().unwrap())
        .collect();
    assert!(revisions[0] >= 2, "{revisions:?}");
    assert!(
        revisions.windows(2).all(|pair| pair[0] < pair[1]),
        "{revisions:?}"
    );

    let report = |client: &mut WireClient, status, error| {
        client.send(&ClientMessage::ReportRender(ReportRender {
            space: space.0.clone(),
            panel: "notes".to_owned(),
            revision: notes.revision,
            status,
            error,
        }));
    };
    let sync = |client: &mut WireClient| {
        client.send(&ClientMessage::GetPanel(GetPanel {
            request: RequestId(900),
            space: space.0.clone(),
            panel: "a/b".to_owned(),
            from: None,
        }));
        match client.recv() {
            DaemonMessage::Error(error) => assert_eq!(error.code, ErrorCode::InvalidRequest),
            other => panic!("expected the refusal that ends the sync, got {other:?}"),
        }
    };
    let (mut first, _) = WireClient::open(&server.socket);
    report(&mut first, RenderStatus::Rendered, None);
    sync(&mut first);
    let events = server.events(&space, None).events;
    let rendered = of_topic(&events, "panel.rendered");
    assert_eq!(rendered.len(), 1);
    assert!(matches!(rendered[0].source, EventSource::Client { .. }));
    assert_eq!(rendered[0].provenance, Provenance::Automatic);
    report(&mut first, RenderStatus::Rendered, None);
    sync(&mut first);
    assert_eq!(
        of_topic(&server.events(&space, None).events, "panel.rendered").len(),
        1,
        "a repeat on the same connection is nothing"
    );
    let error = PanelError {
        code: "boom".to_owned(),
        message: "it broke".to_owned(),
        line: None,
        column: None,
        snippet: None,
    };
    report(&mut first, RenderStatus::RenderFailed, Some(error));
    sync(&mut first);
    let events = server.events(&space, None).events;
    let failed = of_topic(&events, "panel.render_failed");
    assert_eq!(failed.len(), 1);
    assert_eq!(payload(failed[0])["error"]["code"], "boom");
    let (mut second, _) = WireClient::open(&server.socket);
    report(&mut second, RenderStatus::Rendered, None);
    sync(&mut second);
    let events = server.events(&space, None).events;
    assert_eq!(of_topic(&events, "panel.rendered").len(), 2);
    assert_ne!(
        of_topic(&events, "panel.rendered")[0].source,
        of_topic(&events, "panel.rendered")[1].source
    );

    server.panels.close(&space, "notes2").unwrap();
    server
        .panels
        .create(&space, named("s", scratch(markdown("scratch"))))
        .unwrap();
    server.panels.pin(&space, "s").unwrap();
    server
        .panels
        .create(&space, named("r", markdown("remove me")))
        .unwrap();
    server.panels.remove(&space, "r").unwrap();
    let events = server.wait_events(&space, |events| {
        has(events, "panel.closed") && has(events, "panel.pinned") && has(events, "panel.removed")
    });
    let panel_of = |topic: &str| payload(of_topic(&events, topic)[0])["panel"].clone();
    assert_eq!(panel_of("panel.closed"), "notes2");
    assert_eq!(panel_of("panel.pinned"), "s");
    assert_eq!(panel_of("panel.removed"), "r");
    let created: Vec<Value> = of_topic(&events, "panel.created")
        .iter()
        .map(|event| payload(event)["panel"].clone())
        .collect();
    assert_eq!(
        created.iter().filter(|panel| **panel == "s").count(),
        1,
        "a pin is no creation"
    );
}

#[test]
fn a_restart_appends_nothing_for_existing_panels() {
    let mut server = serving(PanelServer::start(PanelServerConfig::default()));
    let space = server.space.clone();
    server.spawn_terminal();
    assert!(wait_until(ANSWER_WAIT, || server
        .panels
        .list(&space)
        .is_ok()));
    server
        .panels
        .create(&space, named("notes", markdown("one")))
        .unwrap();
    server
        .panels
        .create(&space, named("d", mermaid("graph TD; A-->B")))
        .unwrap();
    let settled = |server: &PanelServer, id: &str| {
        wait_until(ANSWER_WAIT, || {
            matches!(
                server.panels.status(&space, id),
                Ok(view) if view.state != PanelState::Validating
            )
        })
    };
    assert!(settled(&server, "notes") && settled(&server, "d"));
    server.restart();
    assert!(settled(&server, "d"), "d never left validating");
    assert!(settled(&server, "notes"));
    let cursor = emitted(&server, "agent/x");
    assert_eq!(cursor.seq, 1);
    std::thread::sleep(Duration::from_millis(200));
    let read = server.events(&space, None);
    assert_eq!(
        topics(&read.events),
        ["agent/x"],
        "no panel.* and no layout.changed"
    );
}

#[test]
fn a_restart_starts_every_bus_at_a_new_epoch() {
    let mut server = serving(PanelServer::start(PanelServerConfig::default()));
    let before = emitted(&server, "agent/x");
    assert_eq!(before.seq, 1);
    server.restart();
    let after = emitted(&server, "agent/x");
    assert!(after.epoch > before.epoch, "{before:?} then {after:?}");
    assert_eq!(after.seq, 1);
    let read = server.events(&server.space, Some(before));
    assert!(read.missed, "the old cursor is from another epoch");
    assert_eq!(read.epoch, Some(after.epoch));
    assert_eq!(read.events.len(), 1);
}

#[test]
fn agent_status_text_changes_are_coalesced_and_the_latest_kept() {
    let server = server_with_events(EventLimits::default(), agent_config());
    let t = server.spawn_terminal();
    let progress_of = |event: &BusEvent| payload(event)["status"]["progress"].as_u64();
    server.control.set_agent(&t, Some(working(0)));
    server.wait_events(&server.space, |events| {
        of_topic(events, "agent.status")
            .iter()
            .any(|event| progress_of(event) == Some(0))
    });
    let first = Instant::now();
    for progress in 1..=50 {
        server.control.set_agent(&t, Some(working(progress)));
    }
    let events = server.wait_events(&server.space, |events| {
        of_topic(events, "agent.status")
            .iter()
            .any(|event| progress_of(event) == Some(50))
    });
    let seen = Instant::now();
    let statuses: Vec<Option<u64>> = of_topic(&events, "agent.status")
        .iter()
        .map(|event| progress_of(event))
        .collect();
    let changed = statuses
        .iter()
        .filter(|p| p.is_some_and(|p| p >= 1))
        .count() as u128;
    assert!(
        changed <= 1 + (seen - first).as_millis() / 250,
        "{statuses:?} in {:?}",
        seen - first
    );
    assert_eq!(statuses.last(), Some(&Some(50)));
}

#[test]
fn a_state_change_is_appended_while_a_text_change_waits() {
    let limits = EventLimits {
        status_text_ms: 60_000,
        ..EventLimits::default()
    };
    let server = server_with_events(limits, agent_config());
    let t = server.spawn_terminal();
    server
        .control
        .set_agent(&t, Some(AgentStatus::new(AgentState::Working)));
    server.control.set_agent(&t, Some(working(40)));
    server.control.set_agent(
        &t,
        Some(AgentStatus {
            progress: Some(40),
            kind: Some(AgentKind::Permission),
            ..AgentStatus::new(AgentState::Blocked)
        }),
    );
    let events = server.wait_events(&server.space, |events| {
        of_topic(events, "agent.status")
            .iter()
            .any(|event| payload(event)["status"]["state"] == "blocked")
    });
    let statuses: Vec<Value> = of_topic(&events, "agent.status")
        .iter()
        .map(|event| payload(event)["status"].clone())
        .collect();
    assert_eq!(statuses.len(), 2, "{statuses:?}");
    assert_eq!(statuses[0]["state"], "working");
    assert_eq!(statuses[0]["progress"], Value::Null);
    assert_eq!(statuses[1]["state"], "blocked");
    assert_eq!(statuses[1]["progress"], 40);
}

#[test]
fn s1_record_topic_server_emit_does_not_append() {
    let server = serving(PanelServer::start(PanelServerConfig::default()));
    let first = emitted(&server, "agent/issue.selected");
    let before = server.events(&server.space, None);

    for topic in ["issue.selected", "pull_request.selected"] {
        let refused = server
            .panels
            .emit(&server.space, topic, "{}", None)
            .unwrap();
        assert_eq!(
            refused,
            Err(EmitRefusal::Topic(TopicRefusal::Forbidden)),
            "{topic}"
        );
    }
    assert_eq!(server.events(&server.space, None), before);

    let next = emitted(&server, "agent/pull_request.selected");
    assert_eq!(next.epoch, first.epoch);
    assert_eq!(next.seq, first.seq + 1);
    assert_eq!(
        topics(&server.events(&server.space, Some(first)).events),
        ["agent/pull_request.selected"]
    );
}

#[test]
fn the_space_bucket_limits_emits_and_never_built_ins() {
    let limits = EventLimits {
        appends_per_sec: 0,
        append_burst: 3,
        ..EventLimits::default()
    };
    let server = server_with_events(limits, FakeConfig::default());
    for _ in 0..3 {
        emitted(&server, "agent/x");
    }
    let refused = server
        .panels
        .emit(&server.space, "agent/x", "{}", None)
        .unwrap();
    assert_eq!(refused, Err(EmitRefusal::RateLimited));
    let t = server.spawn_terminal();
    server.control.exit(&t, Some(0));
    let events = server.wait_events(&server.space, |events| has(events, "terminal.finished"));
    assert_eq!(
        topics(&events),
        [
            "agent/x",
            "agent/x",
            "agent/x",
            "terminal.created",
            "terminal.finished"
        ],
        "the refused emit never entered the ring"
    );
}

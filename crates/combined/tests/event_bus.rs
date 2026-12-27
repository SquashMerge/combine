//! The space event bus: rings, epochs, cursors, limits, token buckets, topic rules and the
//! `agent.status` coalescing. Time is injected, so nothing here sleeps.

use combine_protocol::{CreatedBy, HostId, PanelError, PanelState, Renderer, TermId};
use combined::core::{
    check_emit, classify_topic, AppendTime, BuiltIn, BuiltInNote, EmitRefusal, EventBus,
    EventLimits, IdSource, ListenedTopic, Listeners, StatusChange, TokenBucket, TopicRefusal,
    BUILT_IN_PAYLOAD_MAX, BUILT_IN_TEXT_MAX, BUILT_IN_TOPICS, CUT_MARK, TOPIC_MAX_BYTES,
};
use combined::model::{
    AgentKind, AgentState, AgentStatus, BusEvent, EventCursor, EventSource, Millis, Provenance,
    RefreshAppendRefusal, RefreshedEvent, RefreshedTopic, SpaceId,
};

struct Ids {
    next: u64,
    drawn: u32,
}

impl Ids {
    fn new() -> Ids {
        Ids {
            next: 100,
            drawn: 0,
        }
    }
}

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.next += 1;
        self.drawn += 1;
        self.next
    }
}

fn space(name: &str) -> SpaceId {
    SpaceId(format!("/work/{name}"))
}

fn term(name: &str) -> TermId {
    TermId(format!("fake:{name}"))
}

fn at(t: u64) -> AppendTime {
    AppendTime {
        now: Millis(t),
        time_ms: t,
    }
}

fn bus(limits: EventLimits) -> EventBus {
    EventBus::new(HostId("host".to_owned()), limits)
}

/// A JSON object of exactly `len` bytes.
fn payload(len: usize) -> String {
    let text = format!("{{\"k\":\"{}\"}}", "x".repeat(len - 8));
    assert_eq!(text.len(), len);
    text
}

fn emit(bus: &mut EventBus, ids: &mut Ids, name: &str, body: &str, t: u64) -> EventCursor {
    bus.emit(&space(name), "agent/x", body, None, at(t), ids)
        .unwrap()
}

fn seqs(bus: &EventBus, name: &str) -> Vec<u64> {
    bus.read(&space(name), None)
        .events
        .iter()
        .map(|event| event.seq)
        .collect()
}

#[test]
fn two_spaces_never_see_each_others_events() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    emit(&mut bus, &mut ids, "a", r#"{"in":"a"}"#, 0);
    emit(&mut bus, &mut ids, "b", r#"{"in":"b"}"#, 0);
    emit(&mut bus, &mut ids, "a", r#"{"in":"a2"}"#, 0);
    let a = bus.read(&space("a"), None);
    let b = bus.read(&space("b"), None);
    assert_eq!(
        a.events
            .iter()
            .map(|e| e.payload.as_str())
            .collect::<Vec<_>>(),
        [r#"{"in":"a"}"#, r#"{"in":"a2"}"#]
    );
    assert_eq!(
        b.events
            .iter()
            .map(|e| e.payload.as_str())
            .collect::<Vec<_>>(),
        [r#"{"in":"b"}"#]
    );
    assert_ne!(a.epoch, b.epoch);
    assert_eq!(bus.host(), &HostId("host".to_owned()));
}

#[test]
fn seq_starts_at_one_and_counts_each_append() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let first = emit(&mut bus, &mut ids, "a", "{}", 0);
    assert_eq!(first.seq, 1);
    bus.publish(
        BuiltInNote {
            space: space("a"),
            event: BuiltIn::TerminalLost {
                terminal: term("1"),
            },
        },
        at(1),
        &mut ids,
    );
    let third = emit(&mut bus, &mut ids, "a", "{}", 2);
    assert_eq!(third.seq, 3);
    assert_eq!(seqs(&bus, "a"), [1, 2, 3]);
    assert_eq!(first.epoch, third.epoch);
}

#[test]
fn built_in_payloads_and_stamps() {
    let status = AgentStatus {
        kind: Some(AgentKind::Permission),
        progress: Some(40),
        msg: Some("m".to_owned()),
        turn: 2,
        changed_ms: Some(9),
        ..AgentStatus::new(AgentState::Blocked)
    };
    let change = |status: Option<AgentStatus>| {
        BuiltIn::AgentStatusChanged(Box::new(StatusChange {
            terminal: term("1"),
            previous: None,
            status,
            ending: false,
        }))
    };
    let error = PanelError {
        code: "c".to_owned(),
        message: "m".to_owned(),
        line: Some(1),
        column: Some(2),
        snippet: None,
    };
    let panel = || "p".to_owned();
    let daemon = (EventSource::Daemon, Provenance::Daemon);
    let backend = (EventSource::Daemon, Provenance::Backend);
    let client = |connection| (EventSource::Client { connection }, Provenance::Automatic);
    let table: Vec<(BuiltIn, &str, &str, (EventSource, Provenance))> = vec![
        (
            change(Some(status)),
            "agent.status",
            r#"{"terminal":"fake:1","status":{"state":"blocked","word":null,"kind":"permission","progress":40,"msg":"m","title":null,"app":null,"turn":2,"changed_ms":9}}"#,
            backend.clone(),
        ),
        (
            change(None),
            "agent.status",
            r#"{"terminal":"fake:1","status":null}"#,
            backend.clone(),
        ),
        (
            BuiltIn::AgentTurn {
                terminal: term("1"),
                turn: 7,
                state: AgentState::Done,
            },
            "agent.turn",
            r#"{"terminal":"fake:1","turn":7,"state":"done"}"#,
            backend.clone(),
        ),
        (
            BuiltIn::TerminalCreated {
                terminal: term("1"),
                argv: vec!["sh".to_owned(), "-c".to_owned()],
                cwd: "/w".to_owned(),
            },
            "terminal.created",
            r#"{"terminal":"fake:1","argv":["sh","-c"],"cwd":"/w"}"#,
            backend.clone(),
        ),
        (
            BuiltIn::TerminalFinished {
                terminal: term("1"),
                exit_code: Some(3),
            },
            "terminal.finished",
            r#"{"terminal":"fake:1","exit_code":3}"#,
            backend.clone(),
        ),
        (
            BuiltIn::TerminalFinished {
                terminal: term("1"),
                exit_code: None,
            },
            "terminal.finished",
            r#"{"terminal":"fake:1","exit_code":null}"#,
            backend.clone(),
        ),
        (
            BuiltIn::TerminalLost {
                terminal: term("1"),
            },
            "terminal.lost",
            r#"{"terminal":"fake:1"}"#,
            backend.clone(),
        ),
        (
            BuiltIn::TerminalRestarted {
                terminal: term("1"),
            },
            "terminal.restarted",
            r#"{"terminal":"fake:1"}"#,
            backend,
        ),
        (
            BuiltIn::PanelCreated {
                panel: panel(),
                revision: 5,
                renderer: Renderer::Markdown,
                created_by: Some(CreatedBy::Agent {
                    slot: Some("a".to_owned()),
                }),
            },
            "panel.created",
            r#"{"panel":"p","revision":5,"renderer":"markdown","created_by":{"type":"agent","slot":"a"}}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelCreated {
                panel: panel(),
                revision: 5,
                renderer: Renderer::Mermaid,
                created_by: None,
            },
            "panel.created",
            r#"{"panel":"p","revision":5,"renderer":"mermaid","created_by":null}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelStateChanged {
                panel: panel(),
                revision: 5,
                state: PanelState::Failed,
                error: Some(error.clone()),
            },
            "panel.state",
            r#"{"panel":"p","revision":5,"state":"failed","error":{"code":"c","message":"m","line":1,"column":2,"snippet":null}}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelStateChanged {
                panel: panel(),
                revision: 5,
                state: PanelState::ValidatedParserOnly,
                error: None,
            },
            "panel.state",
            r#"{"panel":"p","revision":5,"state":"validated_parser_only","error":null}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelRendered {
                panel: panel(),
                revision: 5,
                connection: 8,
            },
            "panel.rendered",
            r#"{"panel":"p","revision":5}"#,
            client(8),
        ),
        (
            BuiltIn::PanelRenderFailed {
                panel: panel(),
                revision: 5,
                error: Some(error),
                connection: 9,
            },
            "panel.render_failed",
            r#"{"panel":"p","revision":5,"error":{"code":"c","message":"m","line":1,"column":2,"snippet":null}}"#,
            client(9),
        ),
        (
            BuiltIn::PanelClosed {
                panel: panel(),
                revision: 5,
            },
            "panel.closed",
            r#"{"panel":"p","revision":5}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelRemoved {
                panel: panel(),
                revision: 5,
            },
            "panel.removed",
            r#"{"panel":"p","revision":5}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::PanelPinned {
                panel: panel(),
                revision: 5,
            },
            "panel.pinned",
            r#"{"panel":"p","revision":5}"#,
            daemon.clone(),
        ),
        (
            BuiltIn::LayoutChanged { layout_revision: 4 },
            "layout.changed",
            r#"{"layout_revision":4}"#,
            daemon,
        ),
    ];
    for (event, topic, text, (source, provenance)) in table {
        assert_eq!(event.topic(), topic);
        assert_eq!(event.payload_text(), text, "{topic}");
        assert_eq!(event.source(), source, "{topic}");
        assert_eq!(event.provenance(), provenance, "{topic}");
    }
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    bus.publish(
        BuiltInNote {
            space: space("a"),
            event: BuiltIn::LayoutChanged { layout_revision: 2 },
        },
        at(77),
        &mut ids,
    );
    let event = &bus.read(&space("a"), None).events[0];
    assert_eq!((event.v, event.time_ms), (1, 77));
}

#[test]
fn envelope_json_spells_every_field() {
    let mut event = BusEvent {
        seq: 3,
        topic: "agent/x".to_owned(),
        v: 1,
        time_ms: 99,
        source: EventSource::Agent {
            terminal: Some(term("1")),
        },
        provenance: Provenance::Agent,
        cause: None,
        payload: r#"{"a":1}"#.to_owned(),
        schema_digest: None,
        emitter: None,
        program: None,
        // What a line of the Events panel adds stays out of what others get.
        about: combined::model::EventAbout {
            name: Some("builder".to_owned()),
            titles: vec!["A title".to_owned()],
        },
    };
    assert_eq!(
        event.to_json(),
        r#"{"seq":3,"topic":"agent/x","v":1,"time_ms":99,"source":{"type":"agent","terminal":"fake:1"},"provenance":"agent","cause":null,"payload":{"a":1}}"#
    );
    event.source = EventSource::Agent { terminal: None };
    event.provenance = Provenance::Gesture;
    assert!(event
        .to_json()
        .contains(r#""source":{"type":"agent","terminal":null},"provenance":"gesture""#));
    event.source = EventSource::Client { connection: 4 };
    event.provenance = Provenance::Automatic;
    assert!(event
        .to_json()
        .contains(r#""source":{"type":"client","connection":4},"provenance":"automatic""#));
    event.source = EventSource::Daemon;
    event.provenance = Provenance::Backend;
    assert!(event
        .to_json()
        .contains(r#""source":{"type":"daemon"},"provenance":"backend""#));
    event.provenance = Provenance::Daemon;
    assert!(event
        .to_json()
        .contains(r#""provenance":"daemon","cause":null"#));
}

#[test]
fn the_epoch_is_drawn_once_per_bus() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let refused = bus.emit(&space("a"), "agent.status", "{}", None, at(0), &mut ids);
    assert_eq!(refused, Err(EmitRefusal::Topic(TopicRefusal::Forbidden)));
    assert_eq!((ids.drawn, bus.epoch(&space("a"))), (0, None));
    let first = emit(&mut bus, &mut ids, "a", "{}", 0);
    assert_eq!((ids.drawn, bus.epoch(&space("a"))), (1, Some(first.epoch)));
    emit(&mut bus, &mut ids, "a", "{}", 1);
    bus.publish(
        BuiltInNote {
            space: space("a"),
            event: BuiltIn::LayoutChanged { layout_revision: 2 },
        },
        at(2),
        &mut ids,
    );
    assert_eq!(ids.drawn, 1);
    let other = emit(&mut bus, &mut ids, "b", "{}", 3);
    assert_eq!(ids.drawn, 2);
    assert!(other.epoch > first.epoch);
    let limits = EventLimits {
        append_burst: 0,
        appends_per_sec: 0,
        ..EventLimits::default()
    };
    let mut empty = EventBus::new(HostId("h".to_owned()), limits);
    let before = ids.drawn;
    let result = empty.emit(&space("c"), "agent/x", "{}", None, at(0), &mut ids);
    assert_eq!(result, Err(EmitRefusal::RateLimited));
    assert_eq!(ids.drawn, before);
}

fn five_in_a_ring_of_three() -> (EventBus, u64) {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        ring_events: 3,
        ..EventLimits::default()
    });
    let mut epoch = 0;
    for t in 0..5 {
        epoch = emit(&mut bus, &mut ids, "a", "{}", t).epoch;
    }
    (bus, epoch)
}

#[test]
fn reading_after_a_cursor_inside_the_ring_returns_the_rest() {
    let (bus, epoch) = five_in_a_ring_of_three();
    let after = |seq| {
        let read = bus.read(&space("a"), Some(EventCursor { epoch, seq }));
        let seqs: Vec<u64> = read.events.iter().map(|e| e.seq).collect();
        (seqs, read.missed)
    };
    assert_eq!(after(2), (vec![3, 4, 5], false));
    assert_eq!(after(4), (vec![5], false));
    assert_eq!(after(5), (vec![], false));
    let whole = bus.read(&space("a"), None);
    assert_eq!((whole.events.len(), whole.missed), (3, false));
    assert_eq!(whole.epoch, Some(epoch));
}

#[test]
fn a_cursor_older_than_the_ring_is_missed() {
    let (bus, epoch) = five_in_a_ring_of_three();
    for seq in [0, 1] {
        let read = bus.read(&space("a"), Some(EventCursor { epoch, seq }));
        assert!(read.missed, "{seq}");
        assert_eq!(read.events.len(), 3);
    }
}

#[test]
fn a_cursor_from_another_epoch_is_missed() {
    let (bus, epoch) = five_in_a_ring_of_three();
    let read = bus.read(
        &space("a"),
        Some(EventCursor {
            epoch: epoch + 1,
            seq: 4,
        }),
    );
    assert!(read.missed);
    assert_eq!(read.events.len(), 3);
}

#[test]
fn a_cursor_past_the_head_is_missed() {
    let (bus, epoch) = five_in_a_ring_of_three();
    let read = bus.read(&space("a"), Some(EventCursor { epoch, seq: 6 }));
    assert!(read.missed);
    assert_eq!(read.events.len(), 3);
}

#[test]
fn behind_agrees_with_read_missed() {
    let (bus, epoch) = five_in_a_ring_of_three();
    let cursors = [
        EventCursor { epoch, seq: 0 },
        EventCursor { epoch, seq: 1 },
        EventCursor { epoch, seq: 2 },
        EventCursor { epoch, seq: 5 },
        EventCursor { epoch, seq: 6 },
        EventCursor {
            epoch: epoch + 1,
            seq: 4,
        },
    ];
    for cursor in cursors {
        assert_eq!(
            bus.behind(&space("a"), cursor),
            bus.read(&space("a"), Some(cursor)).missed,
            "{cursor:?}"
        );
    }
    let cursor = EventCursor { epoch, seq: 0 };
    assert!(bus.behind(&space("none"), cursor));
    assert_eq!(
        bus.behind(&space("none"), cursor),
        bus.read(&space("none"), Some(cursor)).missed
    );
}

#[test]
fn a_space_without_a_bus_reads_empty() {
    let bus = bus(EventLimits::default());
    let read = bus.read(&space("a"), None);
    assert_eq!(
        (read.epoch, read.events.len(), read.missed),
        (None, 0, false)
    );
    let read = bus.read(&space("a"), Some(EventCursor { epoch: 1, seq: 1 }));
    assert_eq!(
        (read.epoch, read.events.len(), read.missed),
        (None, 0, true)
    );
    assert_eq!(
        (bus.ring_len(&space("a")), bus.ring_bytes(&space("a"))),
        (0, 0)
    );
}

#[test]
fn the_ring_drops_the_oldest_past_its_event_count() {
    let (bus, _) = five_in_a_ring_of_three();
    assert_eq!(seqs(&bus, "a"), [3, 4, 5]);
    assert_eq!(bus.ring_len(&space("a")), 3);
}

#[test]
fn the_ring_drops_the_oldest_past_its_payload_bytes() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        ring_bytes: 100,
        ..EventLimits::default()
    });
    for t in 0..3 {
        emit(&mut bus, &mut ids, "a", &payload(40), t);
    }
    assert_eq!(seqs(&bus, "a"), [2, 3]);
    assert_eq!((bus.ring_bytes(&space("a")), bus.host_bytes()), (80, 80));
}

#[test]
fn the_host_cap_takes_from_the_space_with_the_oldest_event() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        host_bytes: 150,
        ..EventLimits::default()
    });
    for (t, name) in ["a", "b", "a", "b"].into_iter().enumerate() {
        emit(&mut bus, &mut ids, name, &payload(40), t as u64);
    }
    assert_eq!(seqs(&bus, "a"), [2]);
    assert_eq!(seqs(&bus, "b"), [1, 2]);
    assert_eq!(bus.host_bytes(), 120);
}

/// Every payload fits its cap (16 KiB for an emit or a built-in) and the caps are far above
/// it, so evicting the older events always brings a ring back under its byte cap: the newest
/// event is never evicted, and no ring holds more than its cap.
#[test]
fn the_newest_event_is_never_evicted() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        ring_bytes: 60,
        host_bytes: 60,
        ..EventLimits::default()
    });
    emit(&mut bus, &mut ids, "a", &payload(40), 0);
    assert_eq!(seqs(&bus, "a"), [1]);
    emit(&mut bus, &mut ids, "a", &payload(40), 1);
    assert_eq!(seqs(&bus, "a"), [2]);
    assert_eq!(bus.ring_bytes(&space("a")), 40);
    emit(&mut bus, &mut ids, "b", &payload(40), 2);
    assert_eq!(seqs(&bus, "b"), [1]);
    assert_eq!(bus.ring_len(&space("a")), 0);
    assert_eq!(bus.host_bytes(), 40);
}

fn created(terminal: &str, argv: Vec<String>, cwd: String) -> BuiltIn {
    BuiltIn::TerminalCreated {
        terminal: term(terminal),
        argv,
        cwd,
    }
}

#[derive(serde::Deserialize)]
struct CreatedBack {
    argv: Vec<String>,
    cwd: String,
}

#[test]
fn a_terminal_created_with_a_huge_argv_is_cut_to_fit_and_the_ring_stays_under_its_cap() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let huge = "\u{1}".repeat(180_000);
    let event = created(
        "1",
        vec!["echo".to_owned(), huge.clone()],
        format!("/w{huge}"),
    );
    let text = event.payload_text();
    assert!(text.len() <= BUILT_IN_PAYLOAD_MAX, "{} bytes", text.len());
    let back: CreatedBack = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(back.argv[0], "echo");
    assert!(back.argv[1].ends_with(CUT_MARK));
    assert!(back.argv[1].starts_with('\u{1}'));
    assert!(back.cwd.starts_with("/w") && back.cwd.ends_with(CUT_MARK));
    assert!(serde_json::to_string(&back.argv[1]).unwrap().len() <= BUILT_IN_TEXT_MAX);
    for t in 0..8 {
        bus.publish(
            BuiltInNote {
                space: space("a"),
                event: event.clone(),
            },
            at(t),
            &mut ids,
        );
        assert!(bus.ring_bytes(&space("a")) <= EventLimits::default().ring_bytes);
    }
}

#[test]
fn a_terminal_created_with_many_args_keeps_those_that_fit_and_marks_the_rest() {
    let args: Vec<String> = (0..10_000).map(|n| format!("arg-{n}")).collect();
    let text = created("1", args.clone(), "/w".to_owned()).payload_text();
    assert!(text.len() <= BUILT_IN_PAYLOAD_MAX);
    let back: CreatedBack = serde_json::from_str(&text).expect("valid JSON");
    let kept = back.argv.len() - 1;
    assert!(kept > 100);
    assert_eq!(back.argv[..kept], args[..kept]);
    assert_eq!(back.argv[kept], CUT_MARK);
    assert_eq!(back.cwd, "/w");
}

#[test]
fn a_terminal_created_that_fits_is_kept_whole() {
    let args = vec!["sh".to_owned(), "-c".to_owned(), "x".repeat(2_000)];
    let event = created("1", args.clone(), "/w".to_owned());
    let back: CreatedBack = serde_json::from_str(&event.payload_text()).expect("valid JSON");
    assert_eq!(back.argv, args);
}

/// opencode-164's boundary: the first argument is cut to 1 KiB, and then every entry fits in
/// exactly 16,384 bytes. All are kept; the marker's room is taken only when entries are left
/// out.
fn exact_fit_args(last: usize) -> Vec<String> {
    let mut args = vec!["a".repeat(2_048)];
    args.extend((0..14).map(|_| "a".repeat(1_022)));
    args.push("b".repeat(last));
    args
}

fn exact_fit_text(last: usize) -> String {
    BuiltIn::TerminalCreated {
        terminal: TermId("hc:t1".to_owned()),
        argv: exact_fit_args(last),
        cwd: "/work".to_owned(),
    }
    .payload_text()
}

#[test]
fn a_cut_terminal_created_that_fits_exactly_keeps_every_entry() {
    let text = exact_fit_text(963);
    assert_eq!(text.len(), BUILT_IN_PAYLOAD_MAX);
    let back: CreatedBack = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(back.argv.len(), 16);
    assert!(back.argv[0].ends_with(CUT_MARK));
    assert_eq!(back.argv[15], "b".repeat(963));
}

#[test]
fn a_cut_terminal_created_one_byte_over_leaves_out_the_last_entry() {
    let text = exact_fit_text(964);
    assert!(text.len() <= BUILT_IN_PAYLOAD_MAX);
    let back: CreatedBack = serde_json::from_str(&text).expect("valid JSON");
    assert_eq!(back.argv.len(), 16);
    assert_eq!(back.argv[14], "a".repeat(1_022));
    assert_eq!(back.argv[15], CUT_MARK);
}

#[test]
fn emits_past_the_space_bucket_are_rate_limited_and_built_ins_are_not() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        appends_per_sec: 0,
        append_burst: 3,
        ..EventLimits::default()
    });
    for t in 0..3 {
        emit(&mut bus, &mut ids, "a", "{}", t);
    }
    let fourth = bus.emit(&space("a"), "agent/x", "{}", None, at(3), &mut ids);
    assert_eq!(fourth, Err(EmitRefusal::RateLimited));
    for event in [
        BuiltIn::TerminalCreated {
            terminal: term("1"),
            argv: vec![],
            cwd: "/w".to_owned(),
        },
        BuiltIn::PanelStateChanged {
            panel: "p".to_owned(),
            revision: 1,
            state: PanelState::Validated,
            error: None,
        },
    ] {
        bus.publish(
            BuiltInNote {
                space: space("a"),
                event,
            },
            at(4),
            &mut ids,
        );
    }
    assert_eq!(seqs(&bus, "a"), [1, 2, 3, 4, 5]);
}

#[test]
fn token_bucket_refills_at_its_rate_up_to_its_burst() {
    let mut bucket = TokenBucket::full(2, 3, Millis(0));
    assert!(bucket.take(Millis(0)));
    assert!(bucket.take(Millis(0)));
    assert!(bucket.take(Millis(0)));
    assert!(!bucket.take(Millis(0)));
    assert_eq!(bucket.ready_at(Millis(0)), Some(Millis(500)));
    assert!(!bucket.available(Millis(499)));
    assert!(bucket.available(Millis(500)));
    assert_eq!(bucket.ready_at(Millis(499)), Some(Millis(500)));
    assert!(bucket.take(Millis(500)));
    assert!(!bucket.take(Millis(500)));
    assert!(bucket.take(Millis(100_000)));
    assert!(bucket.take(Millis(100_000)));
    assert!(bucket.take(Millis(100_000)));
    assert!(!bucket.take(Millis(100_000)));
    assert_eq!(bucket.ready_at(Millis(100_000)), Some(Millis(100_500)));
    assert!(bucket.take(Millis(100_500)));
    assert_eq!(bucket.ready_at(Millis(100_500)), Some(Millis(101_000)));
    let before = bucket.clone();
    assert!(!bucket.take(Millis(5)));
    assert_eq!(bucket, before);
}

#[test]
fn a_zero_rate_bucket_never_refills() {
    let mut bucket = TokenBucket::full(0, 1, Millis(0));
    assert_eq!(bucket.ready_at(Millis(0)), Some(Millis(0)));
    assert!(bucket.take(Millis(0)));
    assert_eq!(bucket.ready_at(Millis(0)), None);
    assert!(!bucket.available(Millis(u64::MAX)));
    assert!(!bucket.take(Millis(u64::MAX)));
    assert_eq!(TokenBucket::full(5, 0, Millis(0)).ready_at(Millis(9)), None);
}

#[test]
fn topic_grammar_and_reserved_namespaces() {
    let name64 = format!("agent/{}", "a".repeat(64));
    let name65 = format!("agent/{}", "a".repeat(65));
    let long = "a".repeat(TOPIC_MAX_BYTES + 1);
    let table: Vec<(&str, Result<(), TopicRefusal>)> = vec![
        ("agent/x", Ok(())),
        ("agent/a.b_c-1", Ok(())),
        (&name64, Ok(())),
        ("agent/", Err(TopicRefusal::Invalid)),
        (&name65, Err(TopicRefusal::Invalid)),
        ("agent/X", Err(TopicRefusal::Invalid)),
        ("agent/a/b", Err(TopicRefusal::Invalid)),
        ("", Err(TopicRefusal::Invalid)),
        (&long, Err(TopicRefusal::Invalid)),
        ("agent.status", Err(TopicRefusal::Forbidden)),
        ("terminal.created", Err(TopicRefusal::Forbidden)),
        ("panel.state", Err(TopicRefusal::Forbidden)),
        ("layout", Err(TopicRefusal::Forbidden)),
        ("space.x", Err(TopicRefusal::Forbidden)),
        ("plugin/p/x", Err(TopicRefusal::Unknown)),
        ("panel/x", Err(TopicRefusal::Unknown)),
        ("foo.bar", Err(TopicRefusal::Unknown)),
        ("foo", Err(TopicRefusal::Unknown)),
    ];
    for (topic, expected) in table {
        assert_eq!(classify_topic(topic), expected, "{topic:?}");
    }
}

#[test]
fn s1_record_topic_reservation() {
    let mut bus = bus(EventLimits::default());
    let mut ids = Ids::new();
    let project = space("a");
    let too_large = payload(16_385);

    for namespace in ["issue", "pull_request"] {
        let selected = format!("{namespace}.selected");
        let refreshed = format!("{namespace}.refreshed");
        let other = format!("{namespace}.other");
        let slash = format!("{namespace}/selected");
        for (topic, body, refusal) in [
            (
                selected.as_str(),
                "{}",
                EmitRefusal::Topic(TopicRefusal::Forbidden),
            ),
            (
                &refreshed,
                "{}",
                EmitRefusal::Topic(TopicRefusal::Forbidden),
            ),
            (&other, "{}", EmitRefusal::Topic(TopicRefusal::Forbidden)),
            (
                &selected,
                &too_large,
                EmitRefusal::TooLarge {
                    bytes: 16_385,
                    max: 16_384,
                },
            ),
            (&selected, "not json", EmitRefusal::NotJson),
            (&selected, "[]", EmitRefusal::NotAnObject),
            (&slash, "{}", EmitRefusal::Topic(TopicRefusal::Unknown)),
        ] {
            assert_eq!(
                bus.emit(&project, topic, body, None, at(0), &mut ids),
                Err(refusal),
                "{topic}"
            );
        }
    }
    assert_eq!(bus.ring_len(&project), 0);
    assert_eq!((bus.epoch(&project), ids.drawn), (None, 0));

    for (index, topic) in ["agent/issue.selected", "agent/pull_request.selected"]
        .into_iter()
        .enumerate()
    {
        let cursor = bus
            .emit(&project, topic, "{}", None, at(0), &mut ids)
            .unwrap();
        assert_eq!(cursor.seq, index as u64 + 1);
    }
    assert_eq!(seqs(&bus, "a"), [1, 2]);
}

#[test]
fn the_payload_cap_is_16384_bytes_of_json_text_checked_first() {
    let limits = EventLimits::default();
    assert_eq!(check_emit("agent/x", &payload(16_384), &limits), Ok(()));
    assert_eq!(
        check_emit("agent/x", &payload(16_385), &limits),
        Err(EmitRefusal::TooLarge {
            bytes: 16_385,
            max: 16_384
        })
    );
    let junk = "z".repeat(20_000);
    assert!(matches!(
        check_emit("agent/x", &junk, &limits),
        Err(EmitRefusal::TooLarge { .. })
    ));
    assert_eq!(
        check_emit("agent/x", "not json", &limits),
        Err(EmitRefusal::NotJson)
    );
    assert_eq!(
        check_emit("agent/x", "{} trailing", &limits),
        Err(EmitRefusal::NotJson)
    );
    assert_eq!(
        check_emit("agent/x", "[1]", &limits),
        Err(EmitRefusal::NotAnObject)
    );
    assert_eq!(
        check_emit("agent/x", "  \"s\"", &limits),
        Err(EmitRefusal::NotAnObject)
    );
    assert_eq!(check_emit("agent/x", "  {}", &limits), Ok(()));
    assert!(matches!(
        check_emit("agent.status", &payload(16_385), &limits),
        Err(EmitRefusal::TooLarge { .. })
    ));
    assert_eq!(
        check_emit("agent.status", "[1]", &limits),
        Err(EmitRefusal::NotAnObject)
    );
    assert_eq!(
        check_emit("agent.status", "{}", &limits),
        Err(EmitRefusal::Topic(TopicRefusal::Forbidden))
    );
}

#[test]
fn selected_descriptors_keep_holder_source_order_and_builtin_capacity_policy() {
    let project = space("selected");
    let selected = combined::core::SelectedEvent {
        topic: "pull_request.selected",
        space: project.clone(),
        source: EventSource::Client { connection: 7 },
        provenance: Provenance::Gesture,
        cause: None,
        v: 1,
        payload: serde_json::json!({"key":"selected_pr","value":{
            "backend":"github","site":"github.com","scope":"demo/project","id":"7"
        }}),
    };
    let limits = EventLimits {
        append_burst: 0,
        appends_per_sec: 0,
        ..EventLimits::default()
    };
    let mut events = bus(limits);
    let mut ids = Ids::new();
    events.publish_selected(selected.clone(), None, at(1), &mut ids);
    let mut cleared = selected.clone();
    cleared.source = EventSource::Client { connection: 8 };
    cleared.provenance = Provenance::Automatic;
    cleared.payload = serde_json::json!({"key":"selected_pr","value":null});
    events.publish_selected(cleared.clone(), None, at(2), &mut ids);
    let read = events.read(&project, None);
    assert_eq!(
        read.events
            .iter()
            .map(|event| event.seq)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert_eq!(read.events[0].source, selected.source);
    assert_eq!(read.events[0].provenance, Provenance::Gesture);
    assert_eq!(read.events[1].source, cleared.source);
    assert_eq!(read.events[1].provenance, Provenance::Automatic);
    assert!(read
        .events
        .iter()
        .all(|event| event.cause.is_none() && event.v == 1));
    assert_eq!(ids.drawn, 1, "only the first append creates a ring");

    let mut full = bus(EventLimits {
        ring_bytes: 1,
        ..EventLimits::default()
    });
    let mut unused = Ids::new();
    full.publish_selected(selected.clone(), None, at(1), &mut unused);
    assert_eq!(
        full.ring_len(&project),
        1,
        "built-ins preserve the newest event"
    );
    assert_eq!(unused.drawn, 1);
    #[cfg(feature = "test-support")]
    {
        let mut exhausted = bus(EventLimits::default());
        exhausted.seed_append_counters(&project, u64::MAX, 1);
        let mut unused = Ids::new();
        exhausted.publish_selected(selected, None, at(1), &mut unused);
        assert_eq!(exhausted.ring_len(&project), 0);
        assert_eq!(
            unused.drawn, 0,
            "an exhausted append does not draw an epoch"
        );
    }
}

#[test]
fn nothing_refused_enters_the_ring() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    for (topic, body) in [
        ("agent.status", "{}"),
        ("agent/x", "[]"),
        ("agent/x", "nope"),
        ("agent/X", "{}"),
        ("plugin/p/x", "{}"),
    ] {
        assert!(bus
            .emit(&space("a"), topic, body, None, at(0), &mut ids)
            .is_err());
    }
    let big = payload(16_385);
    assert!(bus
        .emit(&space("a"), "agent/x", &big, None, at(0), &mut ids)
        .is_err());
    assert_eq!(bus.ring_len(&space("a")), 0);
    assert_eq!((bus.epoch(&space("a")), ids.drawn), (None, 0));
    emit(&mut bus, &mut ids, "a", "{}", 0);
    assert_eq!(seqs(&bus, "a"), [1]);
}

#[test]
fn emit_stamps_the_agent_and_keeps_the_payload_text() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let body = r#"{ "b" : 1,"a":[ 2 ] }"#;
    bus.emit(
        &space("a"),
        "agent/x",
        body,
        Some(term("7")),
        at(5),
        &mut ids,
    )
    .unwrap();
    let event = &bus.read(&space("a"), None).events[0];
    assert_eq!(event.payload, body);
    assert_eq!(
        event.source,
        EventSource::Agent {
            terminal: Some(term("7"))
        }
    );
    assert_eq!((event.provenance, event.time_ms), (Provenance::Agent, 5));
}

#[test]
fn layout_changed_is_appended_once_per_new_revision() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let layout = |name: &str, revision| BuiltInNote {
        space: space(name),
        event: BuiltIn::LayoutChanged {
            layout_revision: revision,
        },
    };
    for (name, revision) in [("a", 2), ("a", 2), ("a", 1), ("b", 2), ("a", 3)] {
        bus.publish(layout(name, revision), at(0), &mut ids);
    }
    let revisions = |name: &str| -> Vec<String> {
        bus.read(&space(name), None)
            .events
            .into_iter()
            .map(|event| event.payload)
            .collect()
    };
    assert_eq!(
        revisions("a"),
        [r#"{"layout_revision":2}"#, r#"{"layout_revision":3}"#]
    );
    assert_eq!(revisions("b"), [r#"{"layout_revision":2}"#]);
}

// ---- agent.status coalescing

const STATES: [AgentState; 6] = [
    AgentState::Idle,
    AgentState::Working,
    AgentState::Done,
    AgentState::Blocked,
    AgentState::Error,
    AgentState::Unknown,
];

fn status(state: AgentState, msg: &str, progress: Option<u8>) -> AgentStatus {
    AgentStatus {
        msg: (!msg.is_empty()).then(|| msg.to_owned()),
        progress,
        ..AgentStatus::new(state)
    }
}

fn status_note(
    previous: Option<AgentStatus>,
    status: Option<AgentStatus>,
    ending: bool,
) -> BuiltInNote {
    BuiltInNote {
        space: space("a"),
        event: BuiltIn::AgentStatusChanged(Box::new(StatusChange {
            terminal: term("1"),
            previous,
            status,
            ending,
        })),
    }
}

/// Drives `script` (time-ordered) through the bus: each deadline strictly before a change is
/// flushed first, a change and a deadline at the same instant go change first, and the rest
/// are flushed after the last change.
fn drive(bus: &mut EventBus, ids: &mut Ids, script: &[(u64, Option<AgentStatus>)]) {
    let mut current: Option<AgentStatus> = None;
    let mut cur = Millis(0);
    for (t, next) in script {
        while let Some(d) = bus.next_deadline(cur) {
            if d.0 < *t {
                bus.flush(at(d.0));
                cur = d;
            } else {
                break;
            }
        }
        let ending = next.is_none();
        bus.publish(
            status_note(current.clone(), next.clone(), ending),
            at(*t),
            ids,
        );
        current = next.clone();
        cur = Millis(*t);
    }
    while let Some(d) = bus.next_deadline(cur) {
        bus.flush(at(d.0));
        cur = d;
    }
}

/// The `(time_ms, payload)` of each `agent.status` appended.
fn appended(bus: &EventBus) -> Vec<(u64, String)> {
    bus.read(&space("a"), None)
        .events
        .into_iter()
        .filter(|event| event.topic == "agent.status")
        .map(|event| (event.time_ms, event.payload))
        .collect()
}

fn payload_of(status: Option<AgentStatus>) -> String {
    BuiltIn::AgentStatusChanged(Box::new(StatusChange {
        terminal: term("1"),
        previous: None,
        status,
        ending: false,
    }))
    .payload_text()
}

#[test]
fn a_steady_twenty_state_changes_a_second_are_never_coalesced() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        appends_per_sec: 0,
        append_burst: 0,
        ..EventLimits::default()
    });
    let script: Vec<_> = (0..100u64)
        .map(|i| {
            let state = if i % 2 == 0 {
                AgentState::Working
            } else {
                AgentState::Done
            };
            (i * 50, Some(status(state, &format!("s{i}"), None)))
        })
        .collect();
    let mut current = None;
    for (t, next) in &script {
        let before = bus.ring_len(&space("a"));
        bus.publish(
            status_note(current.clone(), next.clone(), false),
            at(*t),
            &mut ids,
        );
        assert_eq!(
            bus.ring_len(&space("a")),
            before + 1,
            "appended at once at {t}"
        );
        assert_eq!(bus.next_deadline(Millis(*t)), None);
        current = next.clone();
    }
    let expected: Vec<_> = script
        .iter()
        .map(|(t, s)| (*t, payload_of(s.clone())))
        .collect();
    assert_eq!(appended(&bus), expected);
}

#[test]
fn state_changes_past_twenty_a_second_are_coalesced_to_the_latest() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let script: Vec<_> = (1..=40usize)
        .map(|i| (0, Some(status(STATES[i % 6], &format!("s{i}"), None))))
        .collect();
    drive(&mut bus, &mut ids, &script);
    let got = appended(&bus);
    assert_eq!(got.len(), 21);
    for (i, (t, text)) in got.iter().take(20).enumerate() {
        assert_eq!((*t, text), (0, &payload_of(script[i].1.clone())));
    }
    assert_eq!(got[20], (50, payload_of(script[39].1.clone())));
    assert!(got[20].1.contains("s40"));
}

#[test]
fn text_changes_are_coalesced_to_one_per_250_ms_and_the_latest_kept() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let mut script = vec![(0, Some(status(AgentState::Working, "", None)))];
    for k in 1..=100u64 {
        script.push((10 * k, Some(status(AgentState::Working, "", Some(k as u8)))));
    }
    drive(&mut bus, &mut ids, &script);
    let progress = |k: u8| payload_of(Some(status(AgentState::Working, "", Some(k))));
    assert_eq!(
        appended(&bus),
        [
            (0, payload_of(Some(status(AgentState::Working, "", None)))),
            (250, progress(25)),
            (500, progress(50)),
            (750, progress(75)),
            (1000, progress(100)),
        ]
    );
}

#[test]
fn a_text_change_waits_for_a_space_token() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        appends_per_sec: 1,
        append_burst: 1,
        ..EventLimits::default()
    });
    emit(&mut bus, &mut ids, "a", "{}", 0);
    let first = status(AgentState::Working, "", None);
    let second = status(AgentState::Working, "", Some(5));
    bus.publish(
        status_note(None, Some(first.clone()), false),
        at(0),
        &mut ids,
    );
    bus.publish(
        status_note(Some(first), Some(second.clone()), false),
        at(300),
        &mut ids,
    );
    assert_eq!(appended(&bus).len(), 1);
    assert_eq!(bus.next_deadline(Millis(300)), Some(Millis(1000)));
    bus.flush(at(999));
    assert_eq!(appended(&bus).len(), 1);
    bus.flush(at(1000));
    let got = appended(&bus);
    assert_eq!(got.len(), 2);
    assert_eq!(got[1], (1000, payload_of(Some(second))));
    assert_eq!(bus.next_deadline(Millis(1000)), None);
}

#[test]
fn an_exit_appends_the_null_status_at_once_and_drops_pending() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let first = status(AgentState::Working, "", None);
    let second = status(AgentState::Working, "", Some(5));
    bus.publish(
        status_note(None, Some(first.clone()), false),
        at(0),
        &mut ids,
    );
    bus.publish(
        status_note(Some(first), Some(second.clone()), false),
        at(10),
        &mut ids,
    );
    assert!(bus.next_deadline(Millis(10)).is_some());
    bus.publish(status_note(Some(second), None, true), at(20), &mut ids);
    assert_eq!(bus.next_deadline(Millis(20)), None);
    bus.flush(at(5_000));
    let got = appended(&bus);
    assert_eq!(got.len(), 2);
    assert_eq!(got[1], (20, payload_of(None)));
    bus.publish(
        BuiltInNote {
            space: space("a"),
            event: BuiltIn::TerminalLost {
                terminal: term("1"),
            },
        },
        at(21),
        &mut ids,
    );
    assert_eq!(appended(&bus).len(), 2);
}

#[test]
fn a_change_back_to_the_last_appended_status_drops_pending() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let base = status(AgentState::Working, "", None);
    let bumped = status(AgentState::Working, "", Some(5));
    bus.publish(
        status_note(None, Some(base.clone()), false),
        at(0),
        &mut ids,
    );
    bus.publish(
        status_note(Some(base.clone()), Some(bumped.clone()), false),
        at(10),
        &mut ids,
    );
    bus.publish(
        status_note(Some(bumped), Some(base), false),
        at(20),
        &mut ids,
    );
    assert_eq!(bus.next_deadline(Millis(20)), None);
    assert_eq!(appended(&bus).len(), 1);
}

#[test]
fn each_pending_text_change_takes_its_own_space_token() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        appends_per_sec: 1,
        append_burst: 2,
        ..EventLimits::default()
    });
    let note = |terminal: &str, previous: Option<AgentStatus>, status: AgentStatus| BuiltInNote {
        space: space("a"),
        event: BuiltIn::AgentStatusChanged(Box::new(StatusChange {
            terminal: term(terminal),
            previous,
            status: Some(status),
            ending: false,
        })),
    };
    let base = status(AgentState::Working, "", None);
    let first = status(AgentState::Working, "", Some(5));
    let latest = status(AgentState::Working, "", Some(6));
    for name in ["1", "2"] {
        bus.publish(note(name, None, base.clone()), at(0), &mut ids);
    }
    assert_eq!(bus.ring_len(&space("a")), 2);
    for name in ["1", "2"] {
        bus.publish(
            note(name, Some(base.clone()), first.clone()),
            at(300),
            &mut ids,
        );
        bus.publish(
            note(name, Some(first.clone()), latest.clone()),
            at(310),
            &mut ids,
        );
    }
    assert_eq!(bus.ring_len(&space("a")), 2);
    assert_eq!(bus.next_deadline(Millis(310)), Some(Millis(1000)));
    bus.flush(at(1000));
    assert_eq!(bus.ring_len(&space("a")), 3);
    assert_eq!(bus.next_deadline(Millis(1000)), Some(Millis(2000)));
    bus.flush(at(2000));
    let events = bus.read(&space("a"), None).events;
    assert_eq!(events.len(), 4);
    let want = |terminal: &str| {
        BuiltIn::AgentStatusChanged(Box::new(StatusChange {
            terminal: term(terminal),
            previous: None,
            status: Some(latest.clone()),
            ending: false,
        }))
        .payload_text()
    };
    assert_eq!(
        (events[2].time_ms, events[2].payload.clone()),
        (1000, want("1"))
    );
    assert_eq!(
        (events[3].time_ms, events[3].payload.clone()),
        (2000, want("2"))
    );
    assert_eq!(bus.next_deadline(Millis(2000)), None);
}

fn note(event: BuiltIn) -> BuiltInNote {
    BuiltInNote {
        space: space("a"),
        event,
    }
}

/// Spends the terminal's status bucket with 20 state changes at `t`, then reports a clear at
/// `t` that has to wait, as herdr-core's capture does (`status: null` just before `finished`).
fn clear_waits(bus: &mut EventBus, ids: &mut Ids, t: u64) {
    let mut current: Option<AgentStatus> = None;
    for n in 0..20 {
        let state = if n % 2 == 0 {
            AgentState::Working
        } else {
            AgentState::Blocked
        };
        let next = Some(status(state, "", None));
        bus.publish(status_note(current, next.clone(), false), at(t), ids);
        current = next;
    }
    bus.publish(status_note(current, None, false), at(t), ids);
    assert!(bus.next_deadline(Millis(t)).is_some(), "the clear waits");
}

fn topics(bus: &EventBus) -> Vec<String> {
    bus.read(&space("a"), None)
        .events
        .into_iter()
        .map(|event| event.topic)
        .collect()
}

#[test]
fn a_waiting_clear_is_appended_before_finished() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    clear_waits(&mut bus, &mut ids, 0);
    bus.publish(
        note(BuiltIn::TerminalFinished {
            terminal: term("1"),
            exit_code: Some(0),
        }),
        at(0),
        &mut ids,
    );
    let topics = topics(&bus);
    assert_eq!(
        topics[topics.len() - 2..],
        ["agent.status", "terminal.finished"]
    );
    assert_eq!(
        appended(&bus).last().map(|(_, p)| p.clone()),
        Some(payload_of(None))
    );
    assert_eq!(bus.next_deadline(Millis(0)), None);
    bus.flush(at(5_000));
    assert_eq!(topics.len(), bus.ring_len(&space("a")));
}

#[test]
fn a_waiting_clear_is_appended_before_lost() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    clear_waits(&mut bus, &mut ids, 0);
    bus.publish(
        note(BuiltIn::TerminalLost {
            terminal: term("1"),
        }),
        at(0),
        &mut ids,
    );
    let topics = topics(&bus);
    assert_eq!(
        topics[topics.len() - 2..],
        ["agent.status", "terminal.lost"]
    );
    assert_eq!(
        appended(&bus).last().map(|(_, p)| p.clone()),
        Some(payload_of(None))
    );
    assert_eq!(bus.next_deadline(Millis(0)), None);
}

#[test]
fn a_finish_or_loss_with_no_status_appended_adds_no_clear() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    // A terminal the bus never saw a status for (baseline at start, or no agent_state).
    bus.publish(
        note(BuiltIn::TerminalFinished {
            terminal: term("1"),
            exit_code: None,
        }),
        at(0),
        &mut ids,
    );
    bus.publish(
        note(BuiltIn::TerminalLost {
            terminal: term("1"),
        }),
        at(1),
        &mut ids,
    );
    // A terminal whose clear was already appended.
    let working = Some(status(AgentState::Working, "", None));
    bus.publish(status_note(None, working.clone(), false), at(2), &mut ids);
    bus.publish(status_note(working, None, true), at(3), &mut ids);
    bus.publish(
        note(BuiltIn::TerminalFinished {
            terminal: term("1"),
            exit_code: Some(0),
        }),
        at(4),
        &mut ids,
    );
    assert_eq!(
        topics(&bus),
        [
            "terminal.finished",
            "terminal.lost",
            "agent.status",
            "agent.status",
            "terminal.finished"
        ]
    );
}

#[test]
fn head_and_events_after_follow_the_ring() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        ring_events: 3,
        ..EventLimits::default()
    });
    let s = space("a");
    assert_eq!(bus.head(&s), None);
    assert_eq!(bus.oldest_seq(&s), None);
    assert_eq!(bus.events_after(&s, 0).count(), 0);
    for t in 1..=5 {
        emit(&mut bus, &mut ids, "a", "{}", t);
    }
    let head = bus.head(&s).unwrap();
    assert_eq!(head.seq, 5);
    assert_eq!(bus.oldest_seq(&s), Some(3));
    let after = |seq: u64| -> Vec<u64> { bus.events_after(&s, seq).map(|e| e.seq).collect() };
    assert_eq!(after(0), [3, 4, 5]);
    assert_eq!(after(2), [3, 4, 5]);
    assert_eq!(after(3), [4, 5]);
    assert_eq!(after(5), Vec::<u64>::new());
    assert_eq!(after(99), Vec::<u64>::new());
    assert_eq!(bus.event(&s, 4).map(|e| e.seq), Some(4));
    assert!(bus.event(&s, 2).is_none());
    assert!(bus.event(&s, 6).is_none());
}

#[test]
fn ring_accessors_use_each_events_seq_not_the_host_order() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let (a, b) = (space("a"), space("b"));
    for t in 1..=3 {
        emit(&mut bus, &mut ids, "a", "{}", t);
    }
    for t in 4..=5 {
        emit(&mut bus, &mut ids, "b", "{}", t);
    }
    emit(&mut bus, &mut ids, "a", "{}", 6);
    let after =
        |s: &SpaceId, seq: u64| -> Vec<u64> { bus.events_after(s, seq).map(|e| e.seq).collect() };
    assert_eq!(bus.oldest_seq(&b), Some(1));
    assert_eq!(after(&b, 0), [1, 2]);
    assert_eq!(after(&b, 1), [2]);
    assert_eq!(after(&b, 2), Vec::<u64>::new());
    assert_eq!(bus.event(&b, 2).map(|e| e.seq), Some(2));
    assert_eq!(bus.oldest_seq(&a), Some(1));
    assert_eq!(after(&a, 3), [4]);
    assert_eq!(bus.event(&a, 4).map(|e| e.seq), Some(4));
}

#[test]
fn head_cursor_creates_the_bus_once() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let s = space("a");
    let first = bus.head_cursor(&s, at(1), &mut ids);
    assert_eq!(first, EventCursor { epoch: 101, seq: 0 });
    assert_eq!(bus.head_cursor(&s, at(2), &mut ids), first);
    assert_eq!(ids.drawn, 1);
    emit(&mut bus, &mut ids, "a", "{}", 3);
    assert_eq!(bus.head_cursor(&s, at(4), &mut ids).seq, 1);
    assert_eq!(ids.drawn, 1);
}

#[test]
fn topics_with_merges_built_in_listeners() {
    let bus = bus(EventLimits::default());
    let s = space("a");
    assert_eq!(bus.topics(&s), bus.topics_with(&s, &[]));
    let listened = [
        ListenedTopic {
            topic: "panel.state".to_owned(),
            listeners: Listeners {
                agents: vec!["fake:a".to_owned()],
                ..Listeners::default()
            },
        },
        ListenedTopic {
            topic: "agent/x".to_owned(),
            listeners: Listeners::default(),
        },
    ];
    let list = bus.topics_with(&s, &listened);
    assert_eq!(list.topics.len(), BUILT_IN_TOPICS.len() + 1);
    let state = list
        .topics
        .iter()
        .find(|t| t.topic == "panel.state")
        .unwrap();
    assert_eq!(state.listeners.agents, ["fake:a"]);
    assert_eq!(
        list.topics
            .iter()
            .filter(|t| t.topic == "panel.state")
            .count(),
        1
    );
    assert_eq!(list.topics[BUILT_IN_TOPICS.len()].topic, "agent/x");
}

fn empty_refresh() -> RefreshedEvent<'static> {
    RefreshedEvent {
        topic: RefreshedTopic::Issue,
        panel: "list",
        count: 0,
        as_of: "2024-06-01T00:00:00Z",
        refs: &[],
        titles: &[],
    }
}

#[test]
fn s2_refresh_append_needs_fresh_epoch_but_not_rate_token() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits {
        appends_per_sec: 0,
        append_burst: 1,
        ..EventLimits::default()
    });
    let a = space("a");
    let b = space("b");
    let root = emit(&mut bus, &mut ids, "a", "{}", 0);
    assert!(matches!(
        bus.prepare_refreshed(&b, empty_refresh(), at(1), None, || None),
        Err(RefreshAppendRefusal::EpochUnavailable)
    ));
    assert!(matches!(
        bus.prepare_refreshed(&b, empty_refresh(), at(1), None, || Some(root.epoch)),
        Err(RefreshAppendRefusal::DuplicateEpoch)
    ));
    assert_eq!(bus.head(&b), None);
    let prepared = bus.prepare_refreshed(&a, empty_refresh(), at(1), None, || {
        panic!("an existing ring already has an epoch")
    });
    assert!(
        prepared.is_ok(),
        "a refreshed built-in bypasses an empty rate bucket"
    );
    let refreshed = prepared.unwrap().commit();
    assert_eq!(
        refreshed,
        EventCursor {
            epoch: root.epoch,
            seq: 2,
        }
    );
    let fresh = bus
        .prepare_refreshed(&b, empty_refresh(), at(1), None, || Some(200))
        .unwrap()
        .commit();
    assert_eq!(fresh, EventCursor { epoch: 200, seq: 1 });
    assert_eq!(
        bus.emit(&b, "agent/x", "{}", None, at(1), &mut ids),
        Err(EmitRefusal::RateLimited),
        "the refreshed append spent the token when one was available"
    );
}

#[cfg(feature = "test-support")]
#[test]
fn s2_bus_identity_exhaustion_preserves_cursors_and_refuses_writes() {
    let mut ids = Ids::new();
    let mut bus = bus(EventLimits::default());
    let a = space("a");
    let b = space("b");
    let epoch = bus.head_cursor(&a, at(0), &mut ids).epoch;
    bus.seed_append_counters(&a, 0, u64::MAX - 2);

    let first = status(AgentState::Working, "first", None);
    bus.publish(
        status_note(None, Some(first.clone()), false),
        at(0),
        &mut ids,
    );
    bus.publish(
        status_note(
            Some(first),
            Some(status(AgentState::Working, "pending", None)),
            false,
        ),
        at(1),
        &mut ids,
    );
    assert_eq!(bus.next_deadline(Millis(1)), Some(Millis(250)));
    let last = bus
        .prepare_refreshed(&a, empty_refresh(), at(2), None, || None)
        .unwrap()
        .commit();
    assert_eq!(
        last,
        EventCursor {
            epoch,
            seq: u64::MAX - 1,
        }
    );
    assert_eq!(bus.head(&a), Some(last));
    assert_eq!(bus.oldest_seq(&a), Some(u64::MAX - 2));
    assert!(!bus.behind(&a, last));
    assert!(bus.read(&a, Some(last)).events.is_empty());
    assert_eq!(bus.events_after(&a, u64::MAX).count(), 0);
    let past = EventCursor {
        epoch,
        seq: u64::MAX,
    };
    assert!(bus.behind(&a, past));
    assert!(bus.read(&a, Some(past)).missed);
    assert!(matches!(
        bus.prepare_refreshed(&a, empty_refresh(), at(2), None, || None),
        Err(RefreshAppendRefusal::SequenceExhausted)
    ));
    assert_eq!(bus.next_deadline(Millis(2)), None);
    bus.flush(at(250));
    assert_eq!(bus.head(&a), Some(last));

    bus.seed_append_counters(&b, u64::MAX - 1, 1);
    let fresh = emit(&mut bus, &mut ids, "b", "{}", 250);
    assert_eq!(
        fresh.seq, 1,
        "one exhausted ring does not exhaust other rings"
    );
    let previous_bytes = bus.host_bytes();
    let c = space("c");
    assert!(matches!(
        bus.prepare_refreshed(&c, empty_refresh(), at(250), None, || {
            panic!("host exhaustion must precede epoch allocation")
        }),
        Err(RefreshAppendRefusal::OrderExhausted)
    ));
    assert_eq!(
        bus.emit(&c, "agent/x", "{}", None, at(250), &mut ids),
        Err(EmitRefusal::RateLimited)
    );
    bus.publish(
        BuiltInNote {
            space: c.clone(),
            event: BuiltIn::LayoutChanged { layout_revision: 1 },
        },
        at(250),
        &mut ids,
    );
    assert_eq!(bus.head(&c), None);
    assert_eq!(ids.drawn, 2);
    assert_eq!(bus.host_bytes(), previous_bytes);
    assert_eq!(bus.head(&a), Some(last));
    assert_eq!(bus.head(&b), Some(fresh));
}

#[test]
fn s2_refresh_payload_preserves_whole_refs_and_normalizes_only_event_time() {
    use serde_json::{json, Value};

    let mut bus = bus(EventLimits::default());
    let a = space("a");
    let panel = "\"".repeat(255);
    let as_of = format!("2024-06-30t18:59:60.123{}-05:00", "9".repeat(4_067));
    assert_eq!(as_of.len(), 4_096);
    let refs: Vec<_> = (0..20)
        .map(|i| {
            json!({
                "backend": "git".repeat(10) + "gh",
                "site": "a".repeat(253),
                "scope": "\\".repeat(128),
                "id": format!("{i:02}{}", "\"".repeat(63)),
            })
        })
        .collect();
    {
        let _abandoned = bus
            .prepare_refreshed(&a, empty_refresh(), at(0), None, || Some(199))
            .unwrap();
    }
    assert_eq!(bus.head(&a), None);
    assert_eq!(bus.host_bytes(), 0);
    let too_large = "a".repeat(BUILT_IN_PAYLOAD_MAX);
    assert!(matches!(
        bus.prepare_refreshed(
            &a,
            RefreshedEvent {
                panel: &too_large,
                ..empty_refresh()
            },
            at(0),
            None,
            || panic!("a refused payload must not reserve an epoch"),
        ),
        Err(RefreshAppendRefusal::PayloadTooLarge)
    ));
    let zero = bus
        .prepare_refreshed(&a, empty_refresh(), at(0), None, || Some(200))
        .unwrap()
        .commit();
    assert_eq!(zero.seq, 1);
    assert_eq!(
        bus.event(&a, 1).unwrap().payload,
        r#"{"panel":"list","count":0,"as_of":"2024-06-01T00:00:00.000Z","refs":[],"truncated":false}"#
    );
    for count in [20, 21, 983_040] {
        let cursor = bus
            .prepare_refreshed(
                &a,
                RefreshedEvent {
                    topic: RefreshedTopic::PullRequest,
                    panel: &panel,
                    count,
                    as_of: &as_of,
                    refs: &refs,
                    titles: &[],
                },
                at(50),
                None,
                || None,
            )
            .unwrap()
            .commit();
        let event = bus.event(&a, cursor.seq).unwrap();
        assert_eq!(
            (event.topic.as_str(), event.v, event.time_ms),
            ("pull_request.refreshed", 1, 50)
        );
        assert_eq!(event.source, EventSource::Daemon);
        assert_eq!(event.provenance, Provenance::Automatic);
        assert!(event.cause.is_none());
        let payload: Value = serde_json::from_str(&event.payload).unwrap();
        assert_eq!(
            payload,
            json!({
                "panel": panel, "count": count, "as_of": "2024-06-30t18:59:60.123-05:00",
                "refs": refs, "truncated": count > 20,
            })
        );
        assert!(event.payload.len() <= 14_863);
        if count == 983_040 {
            assert_eq!(event.payload.len(), 14_863);
        }
    }
}

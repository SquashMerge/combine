//! The core table of open event streams: opening, the per-pass order of notifications, the
//! heartbeat clock, the per-channel limit and the terminal exclusivity checks. Time is injected,
//! so nothing here sleeps.

use combine_protocol::{HostId, TermId};
use combined::core::{
    AppendTime, ConnectionId, EventBus, EventFilter, EventLimits, EventStreamOut,
    EventStreamRefusal, EventStreamSpec, EventStreams, EventType, IdSource, AGENT_EVENTS_TYPE,
};
use combined::model::{EventCursor, Millis, SpaceId};

struct Ids(u64);

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

const HEARTBEAT: u64 = 5_000;

fn space() -> SpaceId {
    SpaceId("/work/a".to_owned())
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

fn conn(n: u64) -> ConnectionId {
    ConnectionId(n)
}

fn bus_with(limits: EventLimits) -> EventBus {
    EventBus::new(HostId("host".to_owned()), limits)
}

fn bus() -> EventBus {
    bus_with(EventLimits::default())
}

fn emit(bus: &mut EventBus, topic: &str, from: Option<&str>, t: u64) -> EventCursor {
    bus.emit(&space(), topic, "{}", from.map(term), at(t), &mut Ids(900))
        .unwrap()
}

fn spec(own: Option<&str>, after: Option<EventCursor>) -> EventStreamSpec {
    EventStreamSpec {
        filter: EventFilter {
            event_type: EventType::AgentEvents {
                patterns: vec!["agent/build.*".to_owned()],
            },
            own: own.map(term),
        },
        after,
        max_age_ms: None,
        heartbeat_ms: HEARTBEAT,
    }
}

fn table() -> EventStreams<u32> {
    EventStreams::new(EventLimits::default().streams_per_channel)
}

fn open(
    streams: &mut EventStreams<u32>,
    bus: &mut EventBus,
    c: u64,
    key: u32,
    spec: EventStreamSpec,
    t: u64,
) -> Result<combined::core::EventStreamOpened, EventStreamRefusal> {
    streams.open(
        conn(c),
        key,
        format!("{key}"),
        space(),
        spec,
        false,
        false,
        bus,
        at(t),
        &mut Ids(0),
    )
}

/// What a pull emitted, as short words, and whether it was allowed to continue.
fn pull(streams: &mut EventStreams<u32>, bus: &EventBus, c: u64, now: u64) -> Vec<String> {
    let mut seen = Vec::new();
    streams.pull(
        conn(c),
        bus,
        Millis(now),
        now,
        |_, _| None,
        |id, out| {
            seen.push(word(id, out));
            true
        },
    );
    seen
}

fn word(id: &str, out: EventStreamOut<'_>) -> String {
    match out {
        EventStreamOut::Active {
            cursor,
            truncated,
            heartbeat_ms,
        } => format!(
            "{id} active {}.{} truncated={truncated} hb={heartbeat_ms}",
            cursor.epoch, cursor.seq
        ),
        EventStreamOut::Event {
            event_type,
            epoch,
            event,
        } => format!("{id} event {} {epoch}:{}", event_type.name(), event.seq),
        EventStreamOut::Heartbeat { cursor } => {
            format!("{id} heartbeat {}.{}", cursor.epoch, cursor.seq)
        }
    }
}

#[test]
fn open_starts_at_the_head_and_sends_active_first() {
    let mut bus = bus();
    let mut streams = table();
    let opened = open(&mut streams, &mut bus, 1, 7, spec(None, None), 0).unwrap();
    let head = bus.head(&space()).unwrap();
    assert_eq!(opened.cursor, head);
    assert_eq!(head.seq, 0);
    assert!(!opened.truncated);
    assert_eq!(opened.space, space());
    assert_eq!(
        pull(&mut streams, &bus, 1, 0),
        vec![format!("7 active {}.0 truncated=false hb=5000", head.epoch)]
    );
    assert!(pull(&mut streams, &bus, 1, 0).is_empty());
}

#[test]
fn open_with_a_cursor_replays_after_it_and_a_stale_cursor_is_truncated() {
    let mut bus = bus_with(EventLimits {
        ring_events: 3,
        ..EventLimits::default()
    });
    let first = emit(&mut bus, "agent/build.a", None, 1);
    emit(&mut bus, "agent/build.b", None, 2);
    let epoch = first.epoch;
    let mut streams = table();
    let opened = open(&mut streams, &mut bus, 1, 1, spec(None, Some(first)), 3).unwrap();
    assert_eq!(opened.cursor, first);
    assert!(!opened.truncated);
    assert_eq!(
        pull(&mut streams, &bus, 1, 3),
        vec![
            format!("1 active {epoch}.1 truncated=false hb=5000"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:2"),
        ]
    );

    emit(&mut bus, "agent/build.c", None, 4);
    emit(&mut bus, "agent/build.d", None, 5);
    emit(&mut bus, "agent/build.e", None, 6);
    let stale = open(&mut streams, &mut bus, 1, 2, spec(None, Some(first)), 7).unwrap();
    assert!(stale.truncated);
    assert_eq!(stale.cursor, EventCursor { epoch, seq: 2 });
    let other_epoch = EventCursor {
        epoch: epoch + 1,
        seq: 5,
    };
    let foreign = open(
        &mut streams,
        &mut bus,
        1,
        3,
        spec(None, Some(other_epoch)),
        7,
    )
    .unwrap();
    assert!(foreign.truncated);
    assert_eq!(foreign.cursor, EventCursor { epoch, seq: 2 });
}

#[test]
fn a_cancelled_open_opens_nothing() {
    let mut bus = bus();
    let mut streams = table();
    let refused = streams.open(
        conn(1),
        1,
        "1".to_owned(),
        space(),
        spec(None, None),
        true,
        false,
        &mut bus,
        at(0),
        &mut Ids(0),
    );
    assert_eq!(refused.unwrap_err(), EventStreamRefusal::Cancelled);
    assert!(!streams.has_key(conn(1), &1));
    assert!(streams.spaces().is_empty());
    assert!(bus.head(&space()).is_none());
    assert!(!streams.pending(conn(1), &bus, Millis(1_000_000)));
}

#[test]
fn pull_sends_active_then_events_then_a_due_heartbeat_with_the_head_cursor() {
    let mut bus = bus();
    let mut streams = table();
    let head = open(&mut streams, &mut bus, 1, 1, spec(None, None), 0)
        .unwrap()
        .cursor;
    let epoch = head.epoch;
    emit(&mut bus, "agent/build.a", None, 1);
    emit(&mut bus, "agent/build.b", None, 2);
    assert_eq!(
        pull(&mut streams, &bus, 1, HEARTBEAT),
        vec![
            format!("1 active {epoch}.0 truncated=false hb=5000"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:1"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:2"),
        ]
    );
    assert_eq!(
        pull(&mut streams, &bus, 1, 2 * HEARTBEAT),
        vec![format!("1 heartbeat {epoch}.2")]
    );
}

#[test]
fn a_heartbeat_waits_until_exactly_heartbeat_ms_after_the_last_notification() {
    let mut bus = bus();
    let mut streams = table();
    let epoch = open(&mut streams, &mut bus, 1, 1, spec(None, None), 100)
        .unwrap()
        .cursor
        .epoch;
    assert_eq!(pull(&mut streams, &bus, 1, 100).len(), 1);
    assert!(pull(&mut streams, &bus, 1, 100 + HEARTBEAT - 1).is_empty());
    assert!(!streams.pending(conn(1), &bus, Millis(100 + HEARTBEAT - 1)));
    assert!(streams.pending(conn(1), &bus, Millis(100 + HEARTBEAT)));
    assert_eq!(
        pull(&mut streams, &bus, 1, 100 + HEARTBEAT),
        vec![format!("1 heartbeat {epoch}.0")]
    );
    assert!(pull(&mut streams, &bus, 1, 100 + 2 * HEARTBEAT - 1).is_empty());
    emit(&mut bus, "agent/build.a", None, 1);
    let event_at = 100 + HEARTBEAT + 10;
    assert_eq!(pull(&mut streams, &bus, 1, event_at).len(), 1);
    assert!(pull(&mut streams, &bus, 1, event_at + HEARTBEAT - 1).is_empty());
    assert_eq!(pull(&mut streams, &bus, 1, event_at + HEARTBEAT).len(), 1);
}

#[test]
fn filtered_events_advance_the_cursor_without_a_notification() {
    let mut bus = bus();
    let mut streams = table();
    let epoch = open(&mut streams, &mut bus, 1, 1, spec(Some("me"), None), 0)
        .unwrap()
        .cursor
        .epoch;
    assert_eq!(pull(&mut streams, &bus, 1, 0).len(), 1);
    emit(&mut bus, "agent/other", None, 1);
    emit(&mut bus, "agent/build.mine", Some("me"), 2);
    emit(&mut bus, "agent/other.two", None, 3);
    assert!(streams.pending(conn(1), &bus, Millis(3)));
    assert!(pull(&mut streams, &bus, 1, 3).is_empty());
    assert!(!streams.pending(conn(1), &bus, Millis(3)));
    assert_eq!(
        pull(&mut streams, &bus, 1, HEARTBEAT),
        vec![format!("1 heartbeat {epoch}.3")]
    );
}

#[test]
fn a_max_age_consumes_old_events_silently() {
    let mut bus = bus();
    let mut streams = table();
    let mut aged = spec(None, None);
    aged.max_age_ms = Some(100);
    let epoch = open(&mut streams, &mut bus, 1, 1, aged, 0)
        .unwrap()
        .cursor
        .epoch;
    pull(&mut streams, &bus, 1, 0);
    emit(&mut bus, "agent/build.old", None, 899);
    emit(&mut bus, "agent/build.new", None, 900);
    assert_eq!(
        pull(&mut streams, &bus, 1, 1_000),
        vec![format!("1 event {AGENT_EVENTS_TYPE} {epoch}:2")]
    );
}

#[test]
fn falling_behind_the_ring_sends_a_fresh_truncated_active() {
    let mut bus = bus_with(EventLimits {
        ring_events: 3,
        ..EventLimits::default()
    });
    let mut streams = table();
    let epoch = open(&mut streams, &mut bus, 1, 1, spec(None, None), 0)
        .unwrap()
        .cursor
        .epoch;
    assert_eq!(pull(&mut streams, &bus, 1, 0).len(), 1);
    for n in 1..=5 {
        emit(&mut bus, &format!("agent/build.{n}"), None, n);
    }
    assert!(streams.pending(conn(1), &bus, Millis(5)));
    assert_eq!(
        pull(&mut streams, &bus, 1, 5),
        vec![
            format!("1 active {epoch}.2 truncated=true hb=5000"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:3"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:4"),
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:5"),
        ]
    );
}

#[test]
fn a_refused_emit_stops_the_pull_without_advancing() {
    let mut bus = bus();
    let mut streams = table();
    let epoch = open(&mut streams, &mut bus, 1, 1, spec(None, None), 0)
        .unwrap()
        .cursor
        .epoch;
    open(&mut streams, &mut bus, 1, 2, spec(None, None), 0).unwrap();
    emit(&mut bus, "agent/build.a", None, 1);
    emit(&mut bus, "agent/build.b", None, 2);

    let mut taken = 0;
    let mut offered = Vec::new();
    streams.pull(
        conn(1),
        &bus,
        Millis(2),
        2,
        |_, _| None,
        |id, out| {
            offered.push(word(id, out));
            taken += 1;
            taken <= 2
        },
    );
    assert_eq!(offered.len(), 3);
    assert!(offered[2].starts_with("1 event"));
    assert_eq!(
        pull(&mut streams, &bus, 1, 2),
        vec![
            format!("1 event {AGENT_EVENTS_TYPE} {epoch}:2"),
            format!("2 active {epoch}.0 truncated=false hb=5000"),
            format!("2 event {AGENT_EVENTS_TYPE} {epoch}:1"),
            format!("2 event {AGENT_EVENTS_TYPE} {epoch}:2"),
        ]
    );

    let mut refused_first = Vec::new();
    open(&mut streams, &mut bus, 3, 1, spec(None, None), 3).unwrap();
    streams.pull(
        conn(3),
        &bus,
        Millis(3),
        3,
        |_, _| None,
        |id, out| {
            refused_first.push(word(id, out));
            false
        },
    );
    assert_eq!(refused_first.len(), 1);
    assert_eq!(pull(&mut streams, &bus, 3, 3).len(), 1);
}

#[test]
fn the_seventeenth_stream_of_a_channel_is_refused_with_the_limit() {
    let mut bus = bus();
    let mut streams = table();
    for key in 0..16 {
        open(&mut streams, &mut bus, 1, key, spec(None, None), 0).unwrap();
    }
    assert_eq!(
        open(&mut streams, &mut bus, 1, 16, spec(None, None), 0).unwrap_err(),
        EventStreamRefusal::Limit { max: 16 }
    );
    assert!(!streams.has_key(conn(1), &16));
    open(&mut streams, &mut bus, 2, 16, spec(None, None), 0).unwrap();
    streams.end(conn(1), &0).unwrap();
    open(&mut streams, &mut bus, 1, 16, spec(None, None), 0).unwrap();
}

#[test]
fn a_subscribed_terminal_is_refused_and_cwd_streams_are_not() {
    let mut bus = bus();
    let mut streams = table();
    let refused = streams.open(
        conn(1),
        1,
        "1".to_owned(),
        space(),
        spec(Some("t1"), None),
        false,
        true,
        &mut bus,
        at(0),
        &mut Ids(0),
    );
    assert_eq!(refused.unwrap_err(), EventStreamRefusal::PromptActive);
    assert!(!streams.has_key(conn(1), &1));
    streams
        .open(
            conn(1),
            2,
            "2".to_owned(),
            space(),
            spec(None, None),
            false,
            true,
            &mut bus,
            at(0),
            &mut Ids(0),
        )
        .unwrap();
    assert!(streams.has_key(conn(1), &2));
}

#[test]
fn has_terminal_matches_only_streams_with_that_terminal_and_never_cwd_streams() {
    let mut bus = bus();
    let mut streams = table();
    open(&mut streams, &mut bus, 1, 1, spec(None, None), 0).unwrap();
    assert!(!streams.has_terminal(&term("t1")));
    open(&mut streams, &mut bus, 1, 2, spec(Some("t1"), None), 0).unwrap();
    assert!(streams.has_terminal(&term("t1")));
    assert!(!streams.has_terminal(&term("t2")));
    streams.end(conn(1), &2).unwrap();
    assert!(!streams.has_terminal(&term("t1")));
}

#[test]
fn end_channel_ends_every_stream_of_that_channel_only() {
    let mut bus = bus();
    let mut streams = table();
    open(&mut streams, &mut bus, 1, 1, spec(Some("t1"), None), 0).unwrap();
    open(&mut streams, &mut bus, 2, 1, spec(None, None), 0).unwrap();
    open(&mut streams, &mut bus, 1, 2, spec(None, None), 0).unwrap();
    let ended = streams.end_channel(conn(1));
    assert_eq!(ended.len(), 2);
    assert_eq!(ended[0].terminal, Some(term("t1")));
    assert_eq!(ended[0].space, space());
    assert_eq!(ended[0].name, AGENT_EVENTS_TYPE);
    assert_eq!(ended[1].terminal, None);
    assert!(!streams.has_key(conn(1), &1));
    assert!(!streams.has_key(conn(1), &2));
    assert!(streams.has_key(conn(2), &1));
    assert!(streams.end(conn(1), &1).is_none());
    assert_eq!(streams.spaces(), vec![space()]);
    assert!(streams.end_channel(conn(1)).is_empty());
}

#[test]
fn pending_reports_active_new_events_behind_and_due_heartbeats_only() {
    let mut bus = bus_with(EventLimits {
        ring_events: 2,
        ..EventLimits::default()
    });
    let mut streams = table();
    assert!(!streams.pending(conn(1), &bus, Millis(0)));
    open(&mut streams, &mut bus, 1, 1, spec(None, None), 0).unwrap();
    assert!(streams.pending(conn(1), &bus, Millis(0)));
    assert!(!streams.pending(conn(2), &bus, Millis(0)));
    pull(&mut streams, &bus, 1, 0);
    assert!(!streams.pending(conn(1), &bus, Millis(HEARTBEAT - 1)));
    emit(&mut bus, "agent/build.a", None, 1);
    assert!(streams.pending(conn(1), &bus, Millis(1)));
    pull(&mut streams, &bus, 1, 1);
    assert!(!streams.pending(conn(1), &bus, Millis(1)));
    emit(&mut bus, "agent/build.b", None, 2);
    emit(&mut bus, "agent/build.c", None, 3);
    emit(&mut bus, "agent/build.d", None, 4);
    assert!(streams.pending(conn(1), &bus, Millis(4)));
    pull(&mut streams, &bus, 1, 4);
    assert!(!streams.pending(conn(1), &bus, Millis(4)));
    assert!(streams.pending(conn(1), &bus, Millis(4 + HEARTBEAT)));
}

//! Event triggers: the install checks of `on_event`, the ingest check of an `agent/` payload,
//! the admission gate, the firing cursor, and what a loader's `ctx.events` reads. Pure core:
//! time is injected and nothing sleeps.

use combine_protocol::HostId;
use combined::core::{
    check_on_event, check_payload, classify_trigger_topic, compile_triggers, covering, covers,
    loader_events, on_answer, payload_passes, select_recent, trigger_listeners, trigger_schemas,
    AppendTime, BuiltIn, BuiltInNote, CompiledTrigger, EventBus, EventGate, EventLimits,
    GateDecision, IdSource, OnAnswer, Schema, TableEntry, TriggerClass, TriggerCursor,
    TriggerEvent, TriggerRejection, Undeclared, EVENT_RUN_GAP_MS, REJECTION_MAX_BYTES,
};
use combined::model::{
    parse_on_event, parse_strict, EventCursor, EventTrigger, ManifestErrorKind, Millis, Provenance,
    RefreshAppendRefusal, RefreshedEvent, RefreshedTopic, SpaceId,
};
use serde_json::{json, Value};

struct Ids(u64);

impl IdSource for Ids {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

fn space() -> SpaceId {
    SpaceId("/work/a".to_owned())
}

fn at(t: u64) -> AppendTime {
    AppendTime {
        now: Millis(t),
        time_ms: t,
    }
}

fn bus_with(limits: EventLimits) -> EventBus {
    EventBus::new(HostId("host".to_owned()), limits)
}

fn emit(bus: &mut EventBus, ids: &mut Ids, topic: &str, body: &str, t: u64) {
    bus.emit(&space(), topic, body, None, at(t), ids).unwrap();
}

fn closed(bus: &mut EventBus, ids: &mut Ids, t: u64) {
    let note = BuiltInNote {
        space: space(),
        event: BuiltIn::PanelClosed {
            panel: "p".to_owned(),
            revision: 1,
        },
    };
    bus.publish(note, at(t), ids);
}

fn on_event(text: &str) -> Result<Vec<EventTrigger>, String> {
    let value = parse_strict(text.as_bytes()).expect("test JSON");
    parse_on_event("build", &value).map_err(|error| {
        assert_eq!(error.kind, ManifestErrorKind::Panel);
        error.detail
    })
}

fn trigger(topic: &str, schema: Option<Value>) -> EventTrigger {
    EventTrigger {
        topic: topic.to_owned(),
        schema,
    }
}

fn object_schema() -> Value {
    json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer","minimum":1}}})
}

#[test]
fn phase_one_reads_a_valid_list_in_order() {
    let triggers =
        on_event(r#"[{"topic":"agent/build","schema":{"type":"object"}},{"topic":"panel.*"}]"#)
            .unwrap();
    assert_eq!(
        triggers,
        [
            trigger("agent/build", Some(json!({"type":"object"}))),
            trigger("panel.*", None),
        ]
    );
}

#[test]
fn phase_one_messages_and_their_order() {
    let list = "panels.build.refresh.on_event must be a list of 1 to 16 triggers";
    for text in [
        "{}",
        "[]",
        "\"x\"",
        &format!("[{}]", vec![r#"{"topic":"a"}"#; 17].join(",")),
    ] {
        assert_eq!(on_event(text).unwrap_err(), list, "{text}");
    }
    let shape = "panels.build.refresh.on_event[0] must be an object with a string topic and an optional schema";
    for text in [
        "[1]",
        r#"[{"topic":"a","extra":1}]"#,
        r#"[{"schema":{}}]"#,
        r#"[{"topic":3}]"#,
    ] {
        assert_eq!(on_event(text).unwrap_err(), shape, "{text}");
    }
    assert_eq!(
        on_event(r#"[{"topic":"a"},{"topic":"b","schema":[]}]"#).unwrap_err(),
        "panels.build.refresh.on_event[1].schema must be an object"
    );
    assert_eq!(
        on_event(r#"[{"topic":"a"},{"topic":"b"},{"topic":"a"}]"#).unwrap_err(),
        "panels.build.refresh.on_event[2].topic repeats on_event[0]"
    );
    // Entry 0 is checked completely before entry 1: its shape error wins over entry 1's.
    assert_eq!(
        on_event(r#"[{"topic":"a","x":1},{"topic":"b","schema":3}]"#).unwrap_err(),
        "panels.build.refresh.on_event[0] must be an object with a string topic and an optional schema"
    );
    // Within an entry the schema check comes before the repeat check.
    assert_eq!(
        on_event(r#"[{"topic":"a"},{"topic":"a","schema":1}]"#).unwrap_err(),
        "panels.build.refresh.on_event[1].schema must be an object"
    );
}

fn meaning(triggers: &[EventTrigger]) -> String {
    let error = check_on_event("build", triggers).unwrap_err();
    assert_eq!(error.kind, ManifestErrorKind::Panel);
    error.detail
}

#[test]
fn phase_two_messages_and_their_order() {
    let schema = Some(object_schema());
    assert_eq!(
        meaning(&[trigger("Agent/x", schema.clone())]),
        "panels.build.refresh.on_event[0].topic must be 1 to 128 bytes of a-z, 0-9, _, ., - and /, starting with a letter or digit: an exact topic, or a prefix ending in .* or /*"
    );
    assert_eq!(
        meaning(&[trigger("deploy/x", schema.clone())]),
        "panels.build.refresh.on_event[0].topic names no topic: give a built-in, agent/<name> or plugin/<plugin>/<name> topic, or a prefix of them ending in .* or /*"
    );
    assert_eq!(
        meaning(&[trigger("agent/x", None)]),
        "panels.build.refresh.on_event[0] listens to agent/ topics, so it must give the schema their payloads must pass"
    );
    assert_eq!(
        meaning(&[trigger("panel.*", schema.clone())]),
        "panels.build.refresh.on_event[0] listens to built-in topics, whose payloads are fixed, so it must not give a schema"
    );
    assert_eq!(
        meaning(&[trigger(
            "agent/x",
            Some(json!({"type":"object","properties":{"a":{"$ref":"#/x"}}}))
        )]),
        "panels.build.refresh.on_event[0].schema/properties/a: $ref isn't in the schema subset"
    );
    assert_eq!(
        meaning(&[trigger("agent/x", Some(json!({"type":"string"})))]),
        "panels.build.refresh.on_event[0].schema must have \"type\": \"object\" at its root: an event payload is a JSON object"
    );
    assert_eq!(
        meaning(&[trigger("agent/x", Some(json!({"properties":{}})))]),
        "panels.build.refresh.on_event[0].schema must have \"type\": \"object\" at its root: an event payload is a JSON object"
    );
    // The first failing entry wins, in index order.
    assert_eq!(
        meaning(&[
            trigger("panel.*", None),
            trigger("agent/x", None),
            trigger("Bad", None)
        ]),
        "panels.build.refresh.on_event[1] listens to agent/ topics, so it must give the schema their payloads must pass"
    );
    check_on_event(
        "build",
        &[
            trigger("agent/x", schema.clone()),
            trigger("agent/*", schema),
            trigger("panel.*", None),
            trigger("agent.status", None),
            trigger("agent.*", None),
            trigger("terminal.finished", None),
        ],
    )
    .unwrap();
}

#[test]
fn trigger_topics_are_classified() {
    use TriggerClass::{Agent, BuiltIn};
    for (topic, class) in [
        ("agent/build", Some(Agent)),
        ("agent/build.", Some(Agent)),
        ("agent/*", Some(Agent)),
        ("agent/x.*", Some(Agent)),
        ("agent.status", Some(BuiltIn)),
        ("agent.*", Some(BuiltIn)),
        ("panel.*", Some(BuiltIn)),
        ("panel.rend*", None),
        ("layout.changed", Some(BuiltIn)),
        ("layout.changed.*", None),
        ("layout.*", Some(BuiltIn)),
        ("terminal.fin", None),
        ("deploy/x", None),
        ("deploy/*", None),
        ("agent", None),
    ] {
        assert_eq!(classify_trigger_topic(topic), class, "{topic}");
    }
}

#[test]
fn schema_from_value_behaves_like_load() {
    let texts = [
        r#"{"type":"object","properties":{"n":{"type":"integer"}}}"#,
        r##"{"$ref":"#"}"##,
        r#"{"type":"object","properties":{"a":{"nope":1}}}"#,
        r#"{"pattern":"("}"#,
        r#"[]"#,
    ];
    for text in texts {
        let loaded = Schema::load(text);
        let value = Schema::from_value(serde_json::from_str(text).unwrap());
        match (loaded, value) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.json(), b.json());
                let sample = json!({"n": "x"});
                assert_eq!(a.validate(&sample), b.validate(&sample));
            }
            (Err(a), Err(b)) => assert_eq!(a, b),
            other => panic!("load and from_value disagree on {text}: {other:?}"),
        }
    }
}

fn compiled(topic: &str, schema: Option<Value>) -> CompiledTrigger {
    compile_triggers(&[trigger(topic, schema)])
        .expect("loads")
        .pop()
        .unwrap()
}

#[test]
fn a_payload_that_fails_a_schema_is_rejected_naming_the_panel_and_pointer() {
    let triggers = [compiled("agent/build", Some(object_schema()))];
    let table = [TableEntry {
        panel: "panel-1",
        loader: Some("p@1/t"),
        triggers: &triggers,
    }];
    check_payload(&table, "agent/build", r#"{"n":3}"#).unwrap();
    check_payload(&table, "agent/other", r#"{"n":"bad"}"#).unwrap();
    let rejection = check_payload(&table, "agent/build", r#"{"n":0}"#).unwrap_err();
    assert_eq!(rejection.panel, "panel-1");
    assert_eq!(rejection.pointer, "/n");
    assert_eq!(
        rejection.message(),
        "the payload fails panel \"panel-1\"'s trigger on agent/build: /n must be at least 1"
    );
    let missing = check_payload(&table, "agent/build", "{}").unwrap_err();
    assert_eq!(
        missing.message(),
        "the payload fails panel \"panel-1\"'s trigger on agent/build: /n is required"
    );
    let root = check_payload(&table, "agent/build", "[1]").unwrap_err();
    assert_eq!(
        root.message(),
        "the payload fails panel \"panel-1\"'s trigger on agent/build: the payload must be an object"
    );
}

#[test]
fn the_first_failing_panel_in_byte_order_and_trigger_in_index_order_wins() {
    let strict = compiled("agent/*", Some(json!({"type":"object","required":["a"]})));
    let other = compiled("agent/x", Some(json!({"type":"object","required":["b"]})));
    let both = [strict, other];
    let lone = [compiled(
        "agent/x",
        Some(json!({"type":"object","required":["z"]})),
    )];
    // Listed out of order on purpose: "alpha" is checked before "beta".
    let table = [
        TableEntry {
            panel: "beta",
            loader: None,
            triggers: &lone,
        },
        TableEntry {
            panel: "alpha",
            loader: None,
            triggers: &both,
        },
    ];
    let rejection = check_payload(&table, "agent/x", "{}").unwrap_err();
    assert_eq!(
        (rejection.panel.as_str(), rejection.pointer.as_str()),
        ("alpha", "/a")
    );
    let rejection = check_payload(&table, "agent/x", r#"{"a":1}"#).unwrap_err();
    assert_eq!(
        (rejection.panel.as_str(), rejection.pointer.as_str()),
        ("alpha", "/b")
    );
    let rejection = check_payload(&table, "agent/x", r#"{"a":1,"b":1}"#).unwrap_err();
    assert_eq!(
        (rejection.panel.as_str(), rejection.pointer.as_str()),
        ("beta", "/z")
    );
    check_payload(&table, "agent/x", r#"{"a":1,"b":1,"z":1}"#).unwrap();
}

#[test]
fn a_rejection_is_bounded_and_quotes_only_a_pointer_key() {
    let key = "k".repeat(2_000);
    let schema = json!({"type":"object","additionalProperties":false});
    let triggers = [compiled("agent/x", Some(schema))];
    let table = [TableEntry {
        panel: "p",
        loader: None,
        triggers: &triggers,
    }];
    let body = format!("{{\"{key}\":\"SECRET-VALUE\"}}");
    let rejection = check_payload(&table, "agent/x", &body).unwrap_err();
    let message = rejection.message();
    assert!(message.len() <= REJECTION_MAX_BYTES, "{}", message.len());
    assert!(message.contains("/kkkk"));
    assert!(message.contains("\u{2026} isn't an allowed field"));
    assert!(!message.contains("SECRET-VALUE"));

    let long = TriggerRejection {
        panel: "p".repeat(255),
        topic: "agent/".to_owned() + &"x".repeat(64),
        pointer: "/é".repeat(500),
        violation: "é".repeat(600),
    };
    let message = long.message();
    assert!(message.len() <= REJECTION_MAX_BYTES);
    assert!(message.is_char_boundary(message.len()));
    assert!(message.contains("\u{2026} "), "the pointer is cut");
    assert!(message.ends_with('\u{2026}'), "the violation is cut");
    let empty = TriggerRejection {
        pointer: String::new(),
        ..long
    };
    assert!(empty.message().contains(": the payload é"));
}

#[test]
fn payload_passes_checks_only_matching_schemas() {
    let triggers = [
        compiled("agent/a", Some(object_schema())),
        compiled("agent/*", Some(json!({"type":"object","required":["m"]}))),
        compiled("panel.*", None),
    ];
    assert!(payload_passes(&triggers, "agent/a", r#"{"n":1,"m":1}"#));
    assert!(!payload_passes(&triggers, "agent/a", r#"{"m":1}"#));
    assert!(!payload_passes(&triggers, "agent/b", r#"{"n":1}"#));
    assert!(payload_passes(&triggers, "other.topic", "{}"));
}

#[test]
fn listeners_and_schemas_come_from_the_table_in_byte_order() {
    let a = [compiled("agent/x", Some(object_schema()))];
    let b = [
        compiled("agent/*", Some(json!({"type":"object"}))),
        compiled("panel.*", None),
    ];
    let c = [compiled("panel.closed", None)];
    let table = [
        TableEntry {
            panel: "z",
            loader: Some("p@1/t"),
            triggers: &a,
        },
        TableEntry {
            panel: "m",
            loader: Some("p@1/t"),
            triggers: &b,
        },
        TableEntry {
            panel: "a",
            loader: None,
            triggers: &c,
        },
    ];
    let listeners = trigger_listeners(&table, "agent/x");
    assert_eq!(listeners.panels, ["m", "z"]);
    assert_eq!(listeners.loaders, ["p@1/t"]);
    let listeners = trigger_listeners(&table, "panel.closed");
    assert_eq!(listeners.panels, ["a", "m"]);
    assert_eq!(listeners.loaders, ["p@1/t"]);
    assert!(trigger_listeners(&table, "terminal.lost").panels.is_empty());
    assert_eq!(trigger_schemas(&table, "agent/x").len(), 2);
    assert_eq!(trigger_schemas(&table, "panel.closed").len(), 0);
}

#[test]
fn the_gate_drops_while_pending_for_every_provenance() {
    let mut gate = EventGate::default();
    for provenance in [
        Provenance::Gesture,
        Provenance::Automatic,
        Provenance::Agent,
        Provenance::Backend,
        Provenance::Daemon,
    ] {
        assert_eq!(
            gate.offer(provenance, true, Millis(5)),
            GateDecision::DropPending
        );
    }
    assert_eq!(gate.dropped(), 5);
}

#[test]
fn the_gap_drops_only_agent_and_automatic_events() {
    let mut gate = EventGate::default();
    assert_eq!(
        gate.offer(Provenance::Agent, false, Millis(0)),
        GateDecision::Admit
    );
    assert_eq!(gate.started(Millis(1_000)), 0);
    let gap = Millis(1_000 + EVENT_RUN_GAP_MS);
    for provenance in [Provenance::Agent, Provenance::Automatic] {
        assert_eq!(
            gate.offer(provenance, false, Millis(gap.0 - 1)),
            GateDecision::DropGap
        );
    }
    for provenance in [Provenance::Gesture, Provenance::Backend, Provenance::Daemon] {
        assert_eq!(
            gate.offer(provenance, false, Millis(1_001)),
            GateDecision::Admit
        );
    }
    assert_eq!(
        gate.offer(Provenance::Agent, false, gap),
        GateDecision::Admit
    );
    assert_eq!(gate.dropped(), 2);
}

#[test]
fn started_takes_the_drops_and_resets_them() {
    let mut gate = EventGate::default();
    gate.offer(Provenance::Daemon, true, Millis(0));
    gate.offer(Provenance::Daemon, true, Millis(0));
    assert_eq!(gate.dropped(), 2);
    assert_eq!(gate.started(Millis(10)), 2);
    assert_eq!(gate.dropped(), 0);
    assert_eq!(gate.started(Millis(20)), 0);
    // The gap restarted at the second start.
    assert_eq!(
        gate.offer(Provenance::Agent, false, Millis(20 + EVENT_RUN_GAP_MS - 1)),
        GateDecision::DropGap
    );
}

fn seqs(fired: &[(EventCursor, &combined::model::BusEvent)]) -> Vec<u64> {
    fired.iter().map(|(cursor, _)| cursor.seq).collect()
}

#[test]
fn the_cursor_anchors_without_firing_and_then_reads_new_events_once() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    emit(&mut bus, &mut ids, "agent/x", "{}", 1);
    emit(&mut bus, &mut ids, "agent/x", "{}", 2);
    let mut cursor = TriggerCursor::default();
    assert!(cursor.advance(&bus, &space()).is_empty());
    assert_eq!(cursor.position(), bus.head(&space()));
    emit(&mut bus, &mut ids, "agent/x", "{}", 3);
    closed(&mut bus, &mut ids, 4);
    let fired = cursor.advance(&bus, &space());
    assert_eq!(seqs(&fired), [3, 4]);
    assert!(fired.iter().all(|(c, _)| c.epoch == 101));
    assert!(cursor.advance(&bus, &space()).is_empty());
    emit(&mut bus, &mut ids, "agent/x", "{}", 5);
    assert_eq!(seqs(&cursor.advance(&bus, &space())), [5]);
}

#[test]
fn a_bus_created_after_anchoring_is_read_from_the_start() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    let mut cursor = TriggerCursor::default();
    assert!(cursor.advance(&bus, &space()).is_empty());
    assert!(cursor.advance(&bus, &space()).is_empty());
    emit(&mut bus, &mut ids, "agent/x", "{}", 1);
    emit(&mut bus, &mut ids, "agent/x", "{}", 2);
    assert_eq!(seqs(&cursor.advance(&bus, &space())), [1, 2]);
    assert!(cursor.advance(&bus, &space()).is_empty());
}

#[test]
fn events_the_ring_evicted_before_a_pull_fire_nothing() {
    let mut ids = Ids(100);
    let limits = EventLimits {
        ring_events: 3,
        ..EventLimits::default()
    };
    let mut bus = bus_with(limits);
    emit(&mut bus, &mut ids, "agent/x", "{}", 1);
    let mut cursor = TriggerCursor::default();
    cursor.advance(&bus, &space());
    for t in 2..=9 {
        emit(&mut bus, &mut ids, "agent/x", "{}", t);
    }
    assert_eq!(bus.oldest_seq(&space()), Some(7));
    assert_eq!(seqs(&cursor.advance(&bus, &space())), [7, 8, 9]);
    assert!(cursor.advance(&bus, &space()).is_empty());
}

#[test]
fn a_new_epoch_is_read_from_seq_zero() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    for t in 1..=3 {
        emit(&mut bus, &mut ids, "agent/x", "{}", t);
    }
    let mut cursor = TriggerCursor::default();
    cursor.advance(&bus, &space());
    emit(&mut bus, &mut ids, "agent/x", "{}", 4);
    assert_eq!(seqs(&cursor.advance(&bus, &space())), [4]);

    let mut next_ids = Ids(500);
    let mut restarted = bus_with(EventLimits::default());
    emit(&mut restarted, &mut next_ids, "agent/y", "{}", 1);
    emit(&mut restarted, &mut next_ids, "agent/y", "{}", 2);
    let fired = cursor.advance(&restarted, &space());
    assert_eq!(seqs(&fired), [1, 2]);
    assert!(fired.iter().all(|(c, _)| c.epoch == 501));
    assert!(cursor.advance(&restarted, &space()).is_empty());
}

#[test]
fn a_trigger_event_captures_the_envelope() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    emit(&mut bus, &mut ids, "agent/x", r#"{"a":1}"#, 7);
    let event = bus.events_after(&space(), 0).next().unwrap();
    let trigger = TriggerEvent::of(101, event);
    assert_eq!(trigger.cursor, EventCursor { epoch: 101, seq: 1 });
    assert_eq!(trigger.topic, "agent/x");
    assert_eq!(trigger.provenance, Provenance::Agent);
    assert_eq!(trigger.coalesced, 0);
    assert_eq!(&*trigger.envelope, event.to_json());
}

fn refresh_input() -> RefreshedEvent<'static> {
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
fn s2_pre_append_anchor_separates_backlog_from_the_first_refresh() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    let known = space();
    let new = SpaceId("/work/new".to_owned());
    emit(&mut bus, &mut ids, "agent/backlog", "{}", 0);
    let mut known_cursor = TriggerCursor::default();
    let mut new_cursor = TriggerCursor::default();
    known_cursor.anchor(&bus, &known);
    new_cursor.anchor(&bus, &new);
    assert_eq!(bus.head(&new), None);
    bus.prepare_refreshed(&known, refresh_input(), at(1), None, || None)
        .unwrap()
        .commit();
    bus.prepare_refreshed(&new, refresh_input(), at(1), None, || Some(102))
        .unwrap()
        .commit();
    assert_eq!(seqs(&known_cursor.advance(&bus, &known)), [2]);
    assert_eq!(seqs(&new_cursor.advance(&bus, &new)), [1]);
    assert!(new_cursor.advance(&bus, &new).is_empty());
}

#[test]
fn s2_cause_is_present_in_full_event_and_recent() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits {
        ring_events: 1,
        ..EventLimits::default()
    });
    let space = space();
    bus.emit(&space, "agent/root", "{}", None, at(0), &mut ids)
        .unwrap();
    let capture = |bus: &EventBus, cursor: EventCursor| {
        TriggerEvent::of(cursor.epoch, bus.event(&space, cursor.seq).unwrap())
    };
    let mut parent = capture(&bus, bus.head(&space).unwrap());
    let mut ancestors = Vec::new();
    let declared = ["issue.*".to_owned()];
    for hops in 1..=4 {
        bus.emit(&space, "agent/other", "{}", None, at(hops), &mut ids)
            .unwrap();
        assert!(bus.event(&space, parent.cursor.seq).is_none());
        ancestors.push(json!({"seq": parent.cursor.seq, "topic": parent.topic}));
        let child = bus
            .prepare_refreshed(&space, refresh_input(), at(hops), Some(&parent), || None)
            .unwrap()
            .commit();
        parent = capture(&bus, child);
        let ctx = loader_events(&bus, &space, &declared, Some(child), Some(&parent));
        let current = &ctx.recent[0].envelope;
        assert_eq!(*current, ctx.trigger.unwrap().envelope);
        let event: Value = serde_json::from_str(current).unwrap();
        assert_eq!(event["cause"], json!({"hops": hops, "chain": ancestors}));
        assert_eq!(parent.cause.as_ref().unwrap().chain().len(), hops as usize);
    }
    let head = bus.head(&space).unwrap();
    assert!(matches!(
        bus.prepare_refreshed(&space, refresh_input(), at(5), Some(&parent), || None),
        Err(RefreshAppendRefusal::LoopLimit)
    ));
    assert_eq!(bus.head(&space), Some(head));
    let without_parent = bus
        .prepare_refreshed(&space, refresh_input(), at(5), None, || None)
        .unwrap()
        .commit();
    assert_eq!(without_parent.seq, head.seq + 1);
    assert!(bus
        .event(&space, without_parent.seq)
        .unwrap()
        .cause
        .is_none());
}

#[test]
fn coverage_follows_the_declared_patterns() {
    assert!(covers("agent/*", "agent/build"));
    assert!(covers("agent/*", "agent/x.*"));
    assert!(covers("agent/build", "agent/build"));
    assert!(covers("agent/*", "agent/*"));
    assert!(covers("agent.*", "agent.status"));
    assert!(!covers("agent/*", "agent/"));
    assert!(!covers("agent/build", "agent/build2"));
    assert!(!covers("agent/build", "agent/*"));
    assert!(!covers("agent/*", "Agent/x"));
    assert!(!covers("agent/*", "agent/ x"));
    assert!(!covers("agent/*", ""));
    let declared = [
        "panel.closed".to_owned(),
        "agent/*".to_owned(),
        "agent/x".to_owned(),
    ];
    assert_eq!(covering(&declared, "agent/x"), Some("agent/*"));
    assert_eq!(covering(&declared, "panel.closed"), Some("panel.closed"));
    assert_eq!(covering(&declared, "panel.removed"), None);
}

fn declared(topics: &[&str]) -> Vec<String> {
    topics.iter().map(|topic| (*topic).to_owned()).collect()
}

#[test]
fn the_snapshot_holds_every_matching_ring_event_up_to_the_cursor() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    emit(&mut bus, &mut ids, "agent/a", r#"{"i":1}"#, 1);
    emit(&mut bus, &mut ids, "agent/zzz", r#"{"i":2}"#, 2);
    closed(&mut bus, &mut ids, 3);
    emit(&mut bus, &mut ids, "agent/a", r#"{"i":4}"#, 4);
    let through = bus.head(&space());
    emit(&mut bus, &mut ids, "agent/a", r#"{"i":5}"#, 5);
    let want = declared(&["agent/a", "panel.*"]);
    let events = loader_events(&bus, &space(), &want, through, None);
    assert_eq!(events.declared, want);
    assert_eq!(events.through, through);
    assert!(events.trigger.is_none());
    let topics: Vec<&str> = events.recent.iter().map(|e| e.topic.as_str()).collect();
    assert_eq!(topics, ["agent/a", "panel.closed", "agent/a"]);
    let first: Value = serde_json::from_str(&events.recent[0].envelope).unwrap();
    assert_eq!(first["payload"], json!({"i":1}));
    assert_eq!(first["seq"], 1);

    let none = loader_events(&bus, &space(), &want, None, None);
    assert!(none.recent.is_empty());
    let other_epoch = loader_events(
        &bus,
        &space(),
        &want,
        Some(EventCursor { epoch: 9, seq: 5 }),
        None,
    );
    assert!(other_epoch.recent.is_empty());
}

#[test]
fn the_snapshot_carries_the_trigger_event() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    emit(&mut bus, &mut ids, "agent/a", "{}", 1);
    let mut trigger = TriggerEvent::of(101, bus.events_after(&space(), 0).next().unwrap());
    trigger.coalesced = 3;
    let events = loader_events(
        &bus,
        &space(),
        &declared(&["agent/*"]),
        bus.head(&space()),
        Some(&trigger),
    );
    let context = events.trigger.as_ref().unwrap();
    assert_eq!(context.topic, "agent/a");
    assert_eq!(context.coalesced, 3);
    assert_eq!(context.envelope, trigger.envelope);
}

fn snapshot(
    bus: &EventBus,
    want: &[&str],
    trigger: Option<&TriggerEvent>,
) -> combined::ports::LoaderEvents {
    loader_events(bus, &space(), &declared(want), bus.head(&space()), trigger)
}

#[test]
fn on_answers_undeclared_match_or_no_match() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    emit(&mut bus, &mut ids, "agent/build", "{}", 1);
    let trigger = TriggerEvent::of(101, bus.events_after(&space(), 0).next().unwrap());
    let with = snapshot(&bus, &["agent/*", "panel.closed"], Some(&trigger));
    assert_eq!(on_answer(&with, "agent/build"), OnAnswer::Match);
    assert_eq!(on_answer(&with, "agent/*"), OnAnswer::Match);
    assert_eq!(on_answer(&with, "agent/other"), OnAnswer::NoMatch);
    assert_eq!(on_answer(&with, "panel.closed"), OnAnswer::NoMatch);
    assert_eq!(on_answer(&with, "panel.removed"), OnAnswer::Undeclared);
    assert_eq!(on_answer(&with, "Bad"), OnAnswer::Undeclared);
    let without = snapshot(&bus, &["agent/*"], None);
    assert_eq!(on_answer(&without, "agent/build"), OnAnswer::NoMatch);
    assert_eq!(
        on_answer(&combined::ports::LoaderEvents::default(), "agent/build"),
        OnAnswer::Undeclared
    );
}

fn payloads(picked: &[std::sync::Arc<str>]) -> Vec<u64> {
    picked
        .iter()
        .map(|envelope| {
            let value: Value = serde_json::from_str(envelope).unwrap();
            value["payload"]["i"].as_u64().unwrap()
        })
        .collect()
}

#[test]
fn select_recent_is_exact_and_labels_with_the_declared_topic() {
    let mut ids = Ids(100);
    let mut bus = bus_with(EventLimits::default());
    for (i, topic) in ["agent/a", "agent/b", "agent/a", "agent/c", "agent/a"]
        .into_iter()
        .enumerate()
    {
        emit(
            &mut bus,
            &mut ids,
            topic,
            &format!("{{\"i\":{i}}}"),
            i as u64,
        );
    }
    closed(&mut bus, &mut ids, 9);
    let events = snapshot(&bus, &["agent/*", "panel.closed"], None);
    let args = declared(&["agent/a"]);
    let (picked, labels) = select_recent(&events, &args, 50).unwrap();
    assert_eq!(payloads(&picked), [0, 2, 4]);
    assert_eq!(labels, ["agent/*"]);
    let (picked, _) = select_recent(&events, &args, 2).unwrap();
    assert_eq!(payloads(&picked), [2, 4]);
    let args = declared(&["agent/b", "agent/c", "panel.closed"]);
    let (picked, labels) = select_recent(&events, &args, 2).unwrap();
    assert_eq!(picked.len(), 2);
    assert_eq!(payloads(&picked[..1]), [3]);
    assert_eq!(labels, ["agent/*", "agent/*", "panel.closed"]);
    let all = declared(&["agent/*"]);
    assert_eq!(select_recent(&events, &all, 200).unwrap().0.len(), 5);
    assert_eq!(
        select_recent(&events, &declared(&["agent/a", "panel.removed"]), 5).unwrap_err(),
        Undeclared
    );
}

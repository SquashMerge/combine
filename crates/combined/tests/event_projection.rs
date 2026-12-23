//! The Events panel's projection: which ring events it keeps, how each topic reads as a log
//! line, the escaping and the cut, and that the result passes the `combine/log@1` check.

use combine_protocol::{HostId, TermId};
use combined::core::{
    check_result, parse_topics_param, projection_line, render, select, AppendTime, BuiltIn,
    BuiltInNote, Descriptor, DescriptorSpec, EventBus, EventLimits, IdSource, ProjectionInput,
    RecordTypeRegistry, LINE_TEXT_MAX_BYTES,
};
use combined::model::{
    json_len, AgentState, AgentStatus, BusEvent, EventSource, Millis, Provenance, SpaceId,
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

fn event(topic: &str, payload: Value, time_ms: u64) -> BusEvent {
    BusEvent {
        seq: 1,
        topic: topic.to_owned(),
        v: 1,
        time_ms,
        source: EventSource::Daemon,
        provenance: Provenance::Daemon,
        cause: None,
        payload: payload.to_string(),
        schema_digest: None,
        emitter: None,
        program: None,
    }
}

fn line(topic: &str, payload: Value) -> (String, String) {
    let line = projection_line(&event(topic, payload, 0));
    (line.level.to_owned(), line.text)
}

fn text(topic: &str, payload: Value) -> String {
    line(topic, payload).1
}

#[test]
fn s2_refreshed_projects_with_topic_name_fallback() {
    assert_eq!(
        parse_topics_param("issue.refreshed pull_request.*").unwrap(),
        ["issue.refreshed", "pull_request.*"]
    );
    for topic in ["issue.refreshed", "pull_request.refreshed"] {
        let event = event(
            topic,
            json!({
                "panel": "list", "count": 0, "as_of": "2024-06-01T00:00:00.000Z",
                "refs": [], "truncated": false,
            }),
            0,
        );
        let line = projection_line(&event);
        assert_eq!((line.level, &*line.text), ("info", topic));
    }
}

fn status(state: &str, extra: Value) -> Value {
    let mut status = json!({"state": state});
    for (key, value) in extra.as_object().unwrap() {
        status[key] = value.clone();
    }
    json!({"terminal": "t1", "status": status})
}

#[test]
fn agent_status_reads_state_progress_and_message() {
    assert_eq!(
        line(
            "agent.status",
            status("working", json!({"progress": 40, "msg": "Building Z"}))
        ),
        (
            "info".to_owned(),
            "working 40% \u{2014} Building Z".to_owned()
        )
    );
    assert_eq!(
        text("agent.status", json!({"terminal":"t","status":null})),
        "no status"
    );
    assert_eq!(
        text(
            "agent.status",
            status("unknown", json!({"word": "thinking"}))
        ),
        "unknown (thinking)"
    );
    assert_eq!(
        text("agent.status", status("idle", json!({"word": "x"}))),
        "idle"
    );
    assert_eq!(
        text("agent.status", status("done", json!({"msg": ""}))),
        "done"
    );
}

#[test]
fn progress_prints_only_for_an_integer() {
    assert_eq!(
        text("agent.status", status("working", json!({"progress": null}))),
        "working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": 0}))),
        "working 0%"
    );
    assert_eq!(
        text("agent.status", status("working", json!({}))),
        "working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": 2.5}))),
        "working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": "5"}))),
        "working"
    );
    let rendered = text(
        "agent.status",
        status("working", json!({"progress": null, "msg": "m"})),
    );
    assert!(!rendered.contains("null"), "{rendered}");
}

#[test]
fn blocked_and_error_agents_are_warnings() {
    for (state, level) in [
        ("blocked", "warn"),
        ("error", "warn"),
        ("working", "info"),
        ("done", "info"),
    ] {
        assert_eq!(
            line("agent.status", status(state, json!({}))).0,
            level,
            "{state}"
        );
    }
    assert_eq!(
        line(
            "agent.turn",
            json!({"terminal":"t","turn":1,"state":"error"})
        )
        .0,
        "info"
    );
}

#[test]
fn each_topic_has_its_wording() {
    let cases = [
        (
            "agent.turn",
            json!({"terminal":"t","turn":3,"state":"done"}),
            "turn 3 (done)",
        ),
        (
            "terminal.created",
            json!({"terminal":"t","argv":["sh","-c","ls"],"cwd":"/"}),
            "t created: sh -c ls",
        ),
        (
            "terminal.finished",
            json!({"terminal":"t","exit_code":2}),
            "t finished (exit code 2)",
        ),
        (
            "terminal.finished",
            json!({"terminal":"t","exit_code":null}),
            "t finished",
        ),
        ("terminal.lost", json!({"terminal":"t"}), "t lost"),
        ("terminal.restarted", json!({"terminal":"t"}), "t restarted"),
        (
            "panel.created",
            json!({"panel":"p","revision":1,"renderer":"markdown","created_by":null}),
            "p created (markdown)",
        ),
        (
            "panel.state",
            json!({"panel":"p","revision":4,"state":"validated","error":null}),
            "p revision 4: validated",
        ),
        (
            "panel.state",
            json!({"panel":"p","revision":4,"state":"failed","error":{"code":"x","message":"bad"}}),
            "p revision 4: failed \u{2014} bad",
        ),
        (
            "panel.rendered",
            json!({"panel":"p","revision":2}),
            "p revision 2 rendered",
        ),
        (
            "panel.render_failed",
            json!({"panel":"p","revision":2,"error":null}),
            "p revision 2 failed to render",
        ),
        (
            "panel.render_failed",
            json!({"panel":"p","revision":2,"error":{"code":"c","message":"boom"}}),
            "p revision 2 failed to render \u{2014} boom",
        ),
        (
            "panel.closed",
            json!({"panel":"p","revision":2}),
            "p closed",
        ),
        (
            "panel.removed",
            json!({"panel":"p","revision":2}),
            "p removed",
        ),
        (
            "panel.pinned",
            json!({"panel":"p","revision":2}),
            "p pinned",
        ),
        (
            "layout.changed",
            json!({"layout_revision":9}),
            "layout revision 9",
        ),
    ];
    for (topic, payload, want) in cases {
        assert_eq!(text(topic, payload), want, "{topic}");
    }
}

#[test]
fn an_unknown_topic_or_a_bad_field_reads_as_the_topic_name() {
    assert_eq!(text("agent/build", json!({"a":1})), "agent/build");
    assert_eq!(
        text(
            "agent.turn",
            json!({"terminal":"t","turn":"x","state":"done"})
        ),
        "agent.turn"
    );
    assert_eq!(
        text(
            "terminal.created",
            json!({"terminal":"t","argv":[1],"cwd":"/"})
        ),
        "terminal.created"
    );
    assert_eq!(
        text("terminal.finished", json!({"terminal":"t","exit_code":"1"})),
        "terminal.finished"
    );
    assert_eq!(
        text(
            "panel.state",
            json!({"panel":"p","revision":1,"state":"x","error":3})
        ),
        "panel.state"
    );
    assert_eq!(text("layout.changed", json!({})), "layout.changed");
    assert_eq!(
        text("agent.status", json!({"terminal":"t"})),
        "agent.status"
    );
    let bad = BusEvent {
        payload: "not json".to_owned(),
        ..event("panel.closed", json!({}), 0)
    };
    assert_eq!(projection_line(&bad).text, "panel.closed");
}

#[test]
fn controls_and_bidi_characters_are_escaped_in_capitals() {
    let raw =
        "a\nb\u{1b}\u{7f}\u{85}\u{2028}\u{2029}\u{202e}\u{200f}\u{61c}\u{2066}c\u{e9}\u{1f600}";
    let got = text("agent.status", status("working", json!({"msg": raw})));
    assert_eq!(
        got,
        "working \u{2014} a\\u000Ab\\u001B\\u007F\\u0085\\u2028\\u2029\\u202E\\u200F\\u061C\\u2066c\u{e9}\u{1f600}"
    );
    assert!(!got.chars().any(char::is_control));
}

#[test]
fn a_long_text_is_cut_to_the_json_bound_with_a_mark() {
    for filler in ["a", "\"", "\u{1b}", "\u{1f600}", "\u{e9}"] {
        let msg = filler.repeat(5_000);
        let got = text("agent.status", status("working", json!({"msg": msg})));
        assert!(
            json_len(&got) <= LINE_TEXT_MAX_BYTES,
            "{filler:?}: {}",
            json_len(&got)
        );
        assert!(got.ends_with('\u{2026}'), "{filler:?}");
        assert!(json_len(&got) > LINE_TEXT_MAX_BYTES - 8, "{filler:?}");
    }
    let fits = text(
        "agent.status",
        status("working", json!({"msg": "a".repeat(4_000)})),
    );
    assert!(!fits.ends_with('\u{2026}'));
}

fn emit(bus: &mut EventBus, ids: &mut Ids, topic: &str, body: &str, t: u64) {
    bus.emit(&space(), topic, body, None, at(t), ids).unwrap();
}

fn patterns(text: &str) -> Vec<String> {
    parse_topics_param(text).unwrap()
}

#[test]
fn select_keeps_the_last_matching_events_oldest_first() {
    let mut ids = Ids(100);
    let mut bus = EventBus::new(HostId("h".to_owned()), EventLimits::default());
    for i in 0..6u64 {
        let topic = if i % 2 == 0 { "agent/a" } else { "agent/b" };
        emit(&mut bus, &mut ids, topic, &format!("{{\"i\":{i}}}"), i);
    }
    bus.publish(
        BuiltInNote {
            space: space(),
            event: BuiltIn::PanelClosed {
                panel: "p".to_owned(),
                revision: 1,
            },
        },
        at(9),
        &mut ids,
    );
    let input = select(&bus, &space(), &patterns("agent/a panel.*"), 3);
    let topics: Vec<&str> = input.events.iter().map(|e| e.topic.as_str()).collect();
    assert_eq!(topics, ["agent/a", "agent/a", "panel.closed"]);
    assert_eq!(input.events[0].seq, 3);
    assert_eq!(input.through, bus.head(&space()));
    let all = select(&bus, &space(), &patterns("agent/*"), 50);
    assert_eq!(all.events.len(), 6);
    assert!(
        select(&bus, &SpaceId("/none".to_owned()), &patterns("agent/*"), 5)
            .events
            .is_empty()
    );
    assert_eq!(
        select(&bus, &SpaceId("/none".to_owned()), &patterns("agent/*"), 5).through,
        None
    );
}

#[test]
fn render_writes_log_records_that_pass_the_result_check() {
    let mut ids = Ids(100);
    let mut bus = EventBus::new(HostId("h".to_owned()), EventLimits::default());
    emit(
        &mut bus,
        &mut ids,
        "agent/a",
        r#"{"x":"y"}"#,
        1_700_000_000_123,
    );
    bus.publish(
        BuiltInNote {
            space: space(),
            event: BuiltIn::AgentStatusChanged(Box::new(combined::core::StatusChange {
                terminal: TermId("fake:t".to_owned()),
                previous: None,
                status: Some(AgentStatus {
                    progress: Some(40),
                    msg: Some("a\"b\nc".to_owned()),
                    ..AgentStatus::new(AgentState::Blocked)
                }),
                ending: false,
            })),
        },
        at(1_700_000_001_000),
        &mut ids,
    );
    let input = select(&bus, &space(), &patterns("agent/* agent.status"), 50);
    let projection = render(&input);
    assert_eq!(projection.records, 2);
    let value: Value = serde_json::from_str(&projection.text).unwrap();
    assert_eq!(value["type"], "combine/log@1");
    let records = value["records"].as_array().unwrap();
    assert_eq!(records[0]["at"], "2023-11-14T22:13:20.123Z");
    assert_eq!(records[0]["source"], "agent/a");
    assert_eq!(records[0]["text"], "agent/a");
    assert_eq!(records[1]["level"], "warn");
    assert_eq!(records[1]["source"], "agent.status");
    assert_eq!(records[1]["text"], "blocked 40% \u{2014} a\"b\\u000Ac");
    checked(&projection.text);

    let empty = render(&ProjectionInput {
        events: Vec::new(),
        through: None,
    });
    assert_eq!(empty.text, r#"{"type":"combine/log@1","records":[]}"#);
    assert_eq!(empty.records, 0);
}

fn checked(text: &str) {
    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        plugin: None,
    })
    .expect("a valid descriptor");
    if let Err(invalid) = check_result(registry, &descriptor, text, 1_800_000_000_000) {
        panic!("the projection fails the log check: {invalid:?}");
    }
}

#[test]
fn two_hundred_worst_case_lines_fit_the_bound() {
    let msg = "\"".repeat(5_000);
    let worst = event(
        "agent.status",
        status("working", json!({"msg": msg})),
        253_402_300_799_999,
    );
    let events: Vec<BusEvent> = (0..200).map(|_| worst.clone()).collect();
    let projection = render(&ProjectionInput {
        events,
        through: None,
    });
    assert_eq!(projection.records, 200);
    assert!(
        projection.text.len() <= 859_036,
        "{}",
        projection.text.len()
    );
    assert!(projection.text.len() > 800_000);
    checked(&projection.text);
}

#[test]
fn topics_param_takes_one_to_sixteen_classified_patterns() {
    assert_eq!(
        parse_topics_param("agent/* panel.closed layout.changed").unwrap(),
        ["agent/*", "panel.closed", "layout.changed"]
    );
    let many = vec!["agent/x"; 16].join(" ");
    assert_eq!(parse_topics_param(&many).unwrap().len(), 16);
    for bad in [
        "",
        " ",
        "agent/x ",
        " agent/x",
        "agent/x  panel.*",
        &vec!["agent/x"; 17].join(" "),
        "deploy/x",
        "Agent/x",
        "panel.nope",
        "agent/x\tpanel.*",
    ] {
        assert!(parse_topics_param(bad).is_err(), "{bad:?}");
    }
}

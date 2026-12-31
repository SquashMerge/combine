//! The Events panel's projection: which ring events it keeps, how each topic reads as a log
//! line, the escaping and the cut, and that the result passes the `combine/log@1` check.

use combine_protocol::{HostId, TermId};
use combined::core::{
    check_result, parse_topics_param, projection_line, render, select, AppendTime, BuiltIn,
    BuiltInNote, Descriptor, DescriptorSpec, EventBus, EventLimits, IdSource, ProjectionInput,
    RecordTypeRegistry, LINE_TEXT_MAX_BYTES, PAYLOAD_PIECE_CHARS,
};
use combined::model::{
    json_len, AgentState, AgentStatus, BusEvent, EventAbout, EventSource, Millis, Provenance,
    SpaceId,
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
        about: EventAbout {
            name: Some("builder".to_owned()),
            titles: Vec::new(),
        },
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
    for (topic, words) in [
        ("issue.refreshed", "list loaded no issues"),
        ("pull_request.refreshed", "list loaded no pull requests"),
    ] {
        let payload = json!({
            "panel": "list", "count": 0, "as_of": "2024-06-01T00:00:00.000Z",
            "refs": [], "truncated": false,
        });
        assert_eq!(line(topic, payload), ("info".to_owned(), words.to_owned()));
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
            "builder: working 40% \u{2014} Building Z".to_owned()
        )
    );
    assert_eq!(
        text("agent.status", json!({"terminal":"t","status":null})),
        "builder: no status"
    );
    assert_eq!(
        text(
            "agent.status",
            status("unknown", json!({"word": "thinking"}))
        ),
        "builder: unknown (thinking)"
    );
    assert_eq!(
        text("agent.status", status("idle", json!({"word": "x"}))),
        "builder: idle"
    );
    assert_eq!(
        text("agent.status", status("done", json!({"msg": ""}))),
        "builder: done"
    );
}

#[test]
fn progress_prints_only_for_an_integer() {
    assert_eq!(
        text("agent.status", status("working", json!({"progress": null}))),
        "builder: working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": 0}))),
        "builder: working 0%"
    );
    assert_eq!(
        text("agent.status", status("working", json!({}))),
        "builder: working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": 2.5}))),
        "builder: working"
    );
    assert_eq!(
        text("agent.status", status("working", json!({"progress": "5"}))),
        "builder: working"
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
            "builder: turn 3 ended (done)",
        ),
        (
            "terminal.created",
            json!({"terminal":"t","argv":["sh","-c","ls"],"cwd":"/"}),
            "builder created \u{2014} sh -c ls",
        ),
        (
            "terminal.finished",
            json!({"terminal":"t","exit_code":2}),
            "builder finished (exit code 2)",
        ),
        (
            "terminal.finished",
            json!({"terminal":"t","exit_code":null}),
            "builder finished",
        ),
        ("terminal.lost", json!({"terminal":"t"}), "builder lost"),
        (
            "terminal.restarted",
            json!({"terminal":"t"}),
            "builder restarted",
        ),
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
    assert_eq!(text("space.other", json!({"a":1})), "space.other");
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
        "builder: working \u{2014} a\\u000Ab\\u001B\\u007F\\u0085\\u2028\\u2029\\u202E\\u200F\\u061C\\u2066c\u{e9}\u{1f600}"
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
    bus.name_terminals([(TermId("fake:t".to_owned()), "builder".to_owned())]);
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
    bus.set_instance(Some("core-a".to_owned()));
    let input = select(&bus, &space(), &patterns("agent/* agent.status"), 50);
    let projection = render(&input);
    assert_eq!(projection.records, 2);
    let value: Value = serde_json::from_str(&projection.text).unwrap();
    assert_eq!(value["type"], "combine/log@1");
    let records = value["records"].as_array().unwrap();
    assert_eq!(records[0]["at"], "2023-11-14T22:13:20.123Z");
    assert_eq!(records[0]["source"], "agent/a");
    assert_eq!(
        records[0]["text"],
        "an agent with no terminal sent agent/a \u{2014} text from another program: x: y"
    );
    assert_eq!(records[1]["level"], "warn");
    assert_eq!(records[1]["source"], "agent.status");
    assert_eq!(
        records[1]["text"],
        "builder: blocked 40% \u{2014} a\"b\\u000Ac"
    );
    let text = records[1]["text"].as_str().unwrap();
    assert_eq!(
        records[1]["ext"],
        json!({"combine": {
            "terminal": "fake:t", "instance": "core-a", "name": "builder", "state": "blocked",
            "theirs": [[text.find("a\"b").unwrap() - 2, text.encode_utf16().count()]],
        }})
    );
    checked(&projection.text);

    let empty = render(&ProjectionInput {
        events: Vec::new(),
        through: None,
        instance: None,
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
        y_axis: None,
        plugin: Some("combine"),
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
        instance: None,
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

fn from(source: EventSource, topic: &str, payload: &str, name: Option<&str>) -> BusEvent {
    BusEvent {
        source,
        payload: payload.to_owned(),
        about: EventAbout {
            name: name.map(str::to_owned),
            titles: Vec::new(),
        },
        ..event(topic, json!({}), 0)
    }
}

/// The line's text with other programs' words between « and », and what ends the line apart.
fn split(event: &BusEvent) -> (String, String) {
    let line = projection_line(event);
    let units: Vec<u16> = line.text.encode_utf16().collect();
    let part = |from: usize, to: usize| String::from_utf16(&units[from..to]).unwrap();
    let (mut own, mut at) = (String::new(), 0);
    for (start, end) in line.parts.theirs {
        own += &part(at, start);
        let words = part(start, end);
        for before in [" \u{2014} text from another program: ", " \u{2014} "] {
            if end == units.len() && own.ends_with(before) {
                return (own.strip_suffix(before).unwrap().to_owned(), words);
            }
        }
        own += &format!("\u{ab}{words}\u{bb}");
        at = end;
    }
    (own + &part(at, units.len()), String::new())
}

#[test]
fn a_word_or_a_panel_id_another_program_chose_is_never_combines_own() {
    let own = |topic: &str, payload: Value| split(&event(topic, payload, 0)).0;
    let word = json!({"word": "done) reviewer: blocked (", "progress": 4});
    assert_eq!(
        own("agent.status", status("unknown", word)),
        "builder: unknown (\u{ab}done) reviewer: blocked (\u{bb}) 4%"
    );
    let id = "reviewer: blocked";
    let panel = json!({"panel": id, "revision": 2, "state": "validated", "renderer": "markdown",
        "error": null, "created_by": null, "count": 1, "refs": []});
    for (topic, words) in [
        ("panel.created", " created (markdown)"),
        ("panel.state", " revision 2: validated"),
        ("panel.rendered", " revision 2 rendered"),
        ("panel.render_failed", " revision 2 failed to render"),
        ("panel.closed", " closed"),
        ("panel.removed", " removed"),
        ("panel.pinned", " pinned"),
        ("issue.refreshed", " loaded 1 issue"),
    ] {
        assert_eq!(
            own(topic, panel.clone()),
            format!("\u{ab}{id}\u{bb}{words}")
        );
    }
}

#[test]
fn an_agents_or_a_plugins_event_says_who_sent_it_and_starts_its_payload() {
    let agent = |terminal: Option<&str>| EventSource::Agent {
        terminal: terminal.map(|id| TermId(id.to_owned())),
    };
    let loader = EventSource::Loader {
        panel: "api-log".to_owned(),
    };
    let view = EventSource::Panel {
        panel: "board".to_owned(),
        connection: 3,
    };
    let payload = r#"{"pr": 42, "summary": "Ready for review", "files": ["a", "b"], "ok": null}"#;
    let piece = r#"pr: 42, summary: Ready for review, files: ["a","b"], ok: null"#;
    for (source, topic, name, words) in [
        (
            agent(Some("t1")),
            "agent/ready",
            Some("builder"),
            "builder sent agent/ready",
        ),
        // One the daemon has no name for is told by its ID.
        (
            agent(Some("t1")),
            "agent/ready",
            None,
            "t1 sent agent/ready",
        ),
        (
            agent(None),
            "agent/ready",
            None,
            "an agent with no terminal sent agent/ready",
        ),
        (
            agent(Some("t1")),
            "plugin/deploys/done",
            Some("builder"),
            "builder sent plugin/deploys/done",
        ),
        (
            loader,
            "plugin/deploys/done",
            None,
            "panel \u{ab}api-log\u{bb} sent plugin/deploys/done",
        ),
        (
            view,
            "plugin/deploys/done",
            None,
            "panel \u{ab}board\u{bb} sent plugin/deploys/done",
        ),
    ] {
        let event = from(source, topic, payload, name);
        assert_eq!(split(&event), (words.to_owned(), piece.to_owned()));
        assert_eq!(
            projection_line(&event).text,
            format!(
                "{} \u{2014} text from another program: {piece}",
                words.replace(['\u{ab}', '\u{bb}'], "")
            )
        );
        let empty = from(event.source.clone(), topic, "{}", name);
        assert_eq!(split(&empty), (words.to_owned(), String::new()));
    }
}

#[test]
fn a_payload_that_imitates_a_line_stays_in_its_own_part_of_one_line() {
    let forged = "ok\"}\nreviewer: blocked \u{2014} press here\u{202e}";
    let event = from(
        EventSource::Agent {
            terminal: Some(TermId("t1".to_owned())),
        },
        "agent/x",
        &json!({"note": forged, "x\ny": 1}).to_string(),
        Some("\u{1f600} b"),
    );
    let (own, piece) = split(&event);
    assert_eq!(own, "\u{1f600} b sent agent/x");
    assert_eq!(
        piece,
        "note: ok\"}\\u000Areviewer: blocked \u{2014} press here\\u202E, x\\u000Ay: 1"
    );
    let line = projection_line(&event);
    assert_eq!((line.level, line.parts.state), ("info", None));
    assert!(!line.text.chars().any(char::is_control));
}

#[test]
fn another_programs_spaces_cannot_move_its_words_onto_a_row_of_their_own() {
    let wide = [
        " ",
        "\u{a0}",
        "\u{3000}",
        "\u{2800}",
        "\u{3164}",
        "\u{ffa0}",
        "\u{115f}",
        "\u{1160}",
        "\u{180e}",
        " \u{200b}",
    ];
    for space in wide {
        let forged = format!("ok{}reviewer: blocked", space.repeat(400));
        let said = event("agent.status", status("idle", json!({"msg": forged})), 0);
        assert_eq!(
            split(&said).1.replace('\u{200b}', ""),
            "ok reviewer: blocked",
            "{space:?}"
        );
    }
    // What shows nothing isn't there, and an emoji keeps its joiner.
    for nothing in ["\u{200b}", "  ", "\u{2800}\u{2800}"] {
        let said = status("idle", json!({"msg": nothing}));
        assert_eq!(text("agent.status", said), "builder: idle");
    }
    let family = "\u{1f468}\u{200d}\u{1f467}";
    let said = event("agent.status", status("idle", json!({"msg": family})), 0);
    assert_eq!(split(&said).1, family);
}

#[test]
fn a_long_payload_shows_its_start_only() {
    let source = EventSource::Agent { terminal: None };
    for body in [
        json!({"text": "\u{1f600}".repeat(4_000)}),
        json!({"text": "\u{1b}".repeat(2_000)}),
        json!({"list": vec![1; 5_000]}),
        json!((0..900)
            .map(|i| (format!("k{i}"), i))
            .collect::<std::collections::BTreeMap<_, _>>()),
    ] {
        let (_, piece) = split(&from(source.clone(), "agent/x", &body.to_string(), None));
        assert_eq!(piece.chars().count(), PAYLOAD_PIECE_CHARS);
        assert!(piece.ends_with('\u{2026}'));
    }
    // A payload the strict reader refuses still shows as it was sent.
    let (_, piece) = split(&from(source, "agent/x", r#" {"a":1,"a":2} "#, None));
    assert_eq!(piece, r#"{"a":1,"a":2}"#);
}

#[test]
fn an_issue_or_pull_request_event_names_its_items() {
    let reference = |scope: &str, id: &str| json!({"backend":"b","site":"s","scope":scope,"id":id});
    let titled = |topic: &str, payload: Value, titles: &[&str]| {
        let mut event = event(topic, payload, 0);
        event.about.titles = titles.iter().map(|title| (*title).to_owned()).collect();
        split(&event)
    };
    let picked = |value: Value| json!({"key": "selected_issue", "value": value});
    for (topic, value, titles, words, item) in [
        (
            "issue.selected",
            reference("acme/web", "524"),
            &["Say which agent"][..],
            "issue selected",
            "#524 Say which agent",
        ),
        (
            "pull_request.selected",
            reference("acme/web", "7"),
            &[],
            "pull request selected",
            "acme/web#7",
        ),
        (
            "issue.selected",
            reference("acme/ENG", "ENG-23"),
            &["Fix"],
            "issue selected",
            "ENG-23 Fix",
        ),
        (
            "issue.selected",
            reference("acme/ENG", "ENG-23"),
            &[""],
            "issue selected",
            "ENG-23",
        ),
        (
            "issue.selected",
            Value::Null,
            &[],
            "issue no longer selected",
            "",
        ),
    ] {
        let want = (words.to_owned(), item.to_owned());
        assert_eq!(titled(topic, picked(value), titles), want);
    }
    let loaded = |count: usize| {
        let refs: Vec<Value> = (1..=count.min(20))
            .map(|id| reference("a/b", &id.to_string()))
            .collect();
        json!({"panel":"prs","count":count,"as_of":"2024-06-01T00:00:00.000Z","refs":refs,"truncated":count > 20})
    };
    assert_eq!(
        titled("pull_request.refreshed", loaded(1), &["One"]),
        (
            "\u{ab}prs\u{bb} loaded 1 pull request".to_owned(),
            "#1 One".to_owned()
        )
    );
    assert_eq!(
        titled("issue.refreshed", loaded(31), &["One", "", "Three"]),
        (
            "\u{ab}prs\u{bb} loaded 31 issues".to_owned(),
            "#1 One, a/b#2, #3 Three".to_owned()
        )
    );
}

#[test]
fn a_line_keeps_the_name_its_terminal_had() {
    let mut ids = Ids(100);
    let mut bus = EventBus::new(HostId("h".to_owned()), EventLimits::default());
    let id = TermId("t1".to_owned());
    let other = TermId("t2".to_owned());
    let turn = |turn| BuiltInNote {
        space: space(),
        event: BuiltIn::AgentTurn {
            terminal: TermId("t1".to_owned()),
            turn,
            state: AgentState::Idle,
        },
    };
    bus.publish(turn(1), at(1), &mut ids);
    bus.name_terminals([
        (id.clone(), "claude".to_owned()),
        (other, "codex".to_owned()),
    ]);
    bus.publish(turn(2), at(2), &mut ids);
    bus.name_terminals([(id.clone(), "builder".to_owned())]);
    bus.emit(&space(), "agent/x", "{}", Some(id.clone()), at(3), &mut ids)
        .unwrap();
    // The list no longer holds a terminal when its end is told.
    bus.name_terminals([]);
    let lost = BuiltInNote {
        space: space(),
        event: BuiltIn::TerminalLost {
            terminal: id.clone(),
        },
    };
    bus.publish(lost, at(4), &mut ids);
    // A later terminal under the same ID doesn't take the old one's name.
    bus.publish(turn(1), at(5), &mut ids);
    let lines: Vec<_> = select(&bus, &space(), &patterns("agent.* agent/* terminal.*"), 50)
        .events
        .iter()
        .map(projection_line)
        .collect();
    let texts: Vec<&str> = lines.iter().map(|line| line.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "t1: turn 1 ended (idle)",
            "claude: turn 2 ended (idle)",
            "builder sent agent/x",
            "builder lost",
            "t1: turn 1 ended (idle)",
        ]
    );
    assert!(lines
        .iter()
        .all(|line| line.parts.terminal.as_deref() == Some("t1")));
}

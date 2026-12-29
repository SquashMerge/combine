//! Protocol version 9: the `terminals` entries' `title` and `agent`.

mod common;

use combine_protocol::*;
use common::control_frame;

const SPEC_EXAMPLE: &str = r#"{"type":"terminals","request":7,"terminals":[{"id":"hc:t8","cwd":"/Users/me/src/trellis/crates","argv":["claude"],"state":"running","exit_code":null,"labels":{},"cols":120,"rows":40,"title":"claude","agent":{"state":"blocked","word":null,"kind":"permission","progress":null,"msg":"Allow Bash: cargo test?","title":null,"app":"claude","turn":4,"changed_ms":1795705183200},"subscribed":"prompt","prompt_refusal":null,"name":"claude"}],"spaces":[{"id":"/Users/me/src/trellis","kind":"repository","terminals":["hc:t8"],"name":"trellis","sessions":[]}],"backend":{"id":"herdr-core","instance":"4bcff4a58f4d97d505396e5a43a807e6"}}"#;

const ENTRY_HEAD: &str = r#"{"id":"t","cwd":"","argv":[],"state":"running","exit_code":null,"labels":{},"cols":1,"rows":1"#;
const AGENT_KEYS: [&str; 9] = [
    "state",
    "word",
    "kind",
    "progress",
    "msg",
    "title",
    "app",
    "turn",
    "changed_ms",
];

fn agent_json(state: &str, kind: &str, progress: &str) -> String {
    format!(
        r#"{{"state":"{state}","word":null,"kind":{kind},"progress":{progress},"msg":null,"title":null,"app":null,"turn":1,"changed_ms":null}}"#
    )
}

fn terminals_json(entry_tail: &str) -> Vec<u8> {
    control_frame(&format!(
        r#"{{"type":"terminals","request":null,"terminals":[{ENTRY_HEAD}{entry_tail},"subscribed":null,"prompt_refusal":null,"name":"t"}}],"spaces":[],"backend":{{"id":"b","instance":null}}}}"#
    ))
}

fn decode(frame: &[u8]) -> Result<DaemonMessage, DecodeError> {
    DaemonMessage::decode(frame).map(|(message, _)| message)
}

fn is_bad_json(result: Result<DaemonMessage, DecodeError>) -> bool {
    matches!(result, Err(DecodeError::BadJson { .. }))
}

fn only_entry(message: DaemonMessage) -> TerminalInfo {
    match message {
        DaemonMessage::Terminals(mut list) => list.terminals.remove(0),
        other => panic!("expected terminals, got {other:?}"),
    }
}

fn entry_with(agent: Option<AgentInfo>) -> TerminalInfo {
    TerminalInfo {
        id: TermId("t".into()),
        cwd: String::new(),
        argv: Vec::new(),
        state: TerminalState::Running,
        exit_code: None,
        labels: Default::default(),
        cols: 1,
        rows: 1,
        title: None,
        agent,
        subscribed: None,
        prompt_refusal: None,
        name: "t".into(),
    }
}

fn agent(state: AgentState) -> AgentInfo {
    AgentInfo {
        state,
        word: None,
        kind: None,
        progress: None,
        msg: None,
        title: None,
        app: None,
        turn: 0,
        changed_ms: None,
    }
}

fn encoded_len(info: &TerminalInfo) -> usize {
    serde_json::to_string(info).unwrap().len()
}

#[test]
fn a_terminals_entry_without_title_or_agent_is_malformed() {
    assert!(is_bad_json(decode(&terminals_json(r#","agent":null"#))));
    assert!(is_bad_json(decode(&terminals_json(r#","title":null"#))));
    assert!(is_bad_json(decode(&terminals_json(""))));
    assert!(decode(&terminals_json(r#","title":null,"agent":null"#)).is_ok());
}

#[test]
fn an_agent_without_any_of_its_fields_is_malformed() {
    let full = agent_json("working", "null", "40");
    let tail = |agent: &str| format!(r#","title":null,"agent":{agent}"#);
    assert!(decode(&terminals_json(&tail(&full))).is_ok());
    for key in AGENT_KEYS {
        let mut value: serde_json::Value = serde_json::from_str(&full).unwrap();
        value.as_object_mut().unwrap().remove(key);
        let result = decode(&terminals_json(&tail(&value.to_string())));
        assert!(is_bad_json(result), "agent without {key} was accepted");
    }
}

#[test]
fn progress_above_100_is_malformed() {
    let tail = |progress: &str| {
        format!(
            r#","title":null,"agent":{}"#,
            agent_json("working", "null", progress)
        )
    };
    for ok in ["0", "100", "null"] {
        assert!(decode(&terminals_json(&tail(ok))).is_ok(), "{ok}");
    }
    for bad in ["101", "255", "256", "-1", "1.5", r#""40""#] {
        assert!(is_bad_json(decode(&terminals_json(&tail(bad)))), "{bad}");
    }
}

#[test]
fn every_agent_state_and_kind_word_round_trips() {
    let states = [
        ("idle", AgentState::Idle),
        ("working", AgentState::Working),
        ("done", AgentState::Done),
        ("blocked", AgentState::Blocked),
        ("error", AgentState::Error),
        ("unknown", AgentState::Unknown),
    ];
    let kinds = [
        ("permission", AgentKind::Permission),
        ("question", AgentKind::Question),
        ("auth", AgentKind::Auth),
    ];
    for (word, state) in states {
        let json = format!(
            r#","title":null,"agent":{}"#,
            agent_json(word, "null", "null")
        );
        let info = only_entry(decode(&terminals_json(&json)).unwrap());
        assert_eq!(info.agent.unwrap().state, state, "{word}");
        assert_eq!(
            serde_json::to_string(&state).unwrap(),
            format!("\"{word}\"")
        );
    }
    for (word, kind) in kinds {
        let json = format!(
            r#","title":null,"agent":{}"#,
            agent_json("blocked", &format!("\"{word}\""), "null")
        );
        let info = only_entry(decode(&terminals_json(&json)).unwrap());
        assert_eq!(info.agent.unwrap().kind, Some(kind), "{word}");
        assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{word}\""));
    }
}

#[test]
fn unknown_state_or_kind_words_are_malformed() {
    let tail = |agent: String| format!(r#","title":null,"agent":{agent}"#);
    for state in ["thinking", "Working", "", "waiting"] {
        let json = tail(agent_json(state, "null", "null"));
        assert!(is_bad_json(decode(&terminals_json(&json))), "{state}");
    }
    for kind in [r#""approval""#, r#""Permission""#, r#""""#] {
        let json = tail(agent_json("blocked", kind, "null"));
        assert!(is_bad_json(decode(&terminals_json(&json))), "{kind}");
    }
}

#[test]
fn the_agent_object_carries_only_combines_fields() {
    let info = entry_with(Some(AgentInfo {
        word: Some("w".into()),
        kind: Some(AgentKind::Auth),
        progress: Some(1),
        msg: Some("m".into()),
        title: Some("t".into()),
        app: Some("a".into()),
        changed_ms: Some(2),
        ..agent(AgentState::Unknown)
    }));
    let value = serde_json::to_value(&info).unwrap();
    let mut keys: Vec<&str> = value["agent"]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut expected = AGENT_KEYS.to_vec();
    expected.sort_unstable();
    assert_eq!(keys, expected);
    let json = serde_json::to_string(&info).unwrap();
    let json = &json[json.find(r#""agent":"#).unwrap()..];
    let positions: Vec<usize> = AGENT_KEYS
        .iter()
        .map(|key| json.find(&format!(r#""{key}":"#)).unwrap())
        .collect();
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]), "{json}");
}

#[test]
fn a_worst_case_entry_adds_under_2_kib() {
    let base = encoded_len(&entry_with(None));
    let control = |n: usize| "\u{1}".repeat(n);
    let worst = TerminalInfo {
        title: Some(control(42)),
        agent: Some(AgentInfo {
            state: AgentState::Unknown,
            word: Some(control(10)),
            kind: Some(AgentKind::Permission),
            progress: Some(100),
            msg: Some(control(170)),
            title: Some(control(42)),
            app: Some(control(10)),
            turn: u64::MAX,
            changed_ms: Some(u64::MAX),
        }),
        ..entry_with(None)
    };
    let delta = encoded_len(&worst) - base;
    assert!(delta <= 2048, "an entry grew by {delta} bytes");
}

#[test]
fn terminals_round_trips_agent_and_title() {
    let message = DaemonMessage::Terminals(Terminals {
        request: None,
        terminals: vec![
            TerminalInfo {
                title: Some("claude".into()),
                agent: Some(AgentInfo {
                    kind: Some(AgentKind::Question),
                    progress: Some(40),
                    msg: Some("Which one?".into()),
                    turn: 3,
                    changed_ms: Some(9),
                    ..agent(AgentState::Blocked)
                }),
                ..entry_with(None)
            },
            entry_with(Some(AgentInfo {
                word: Some("thinking".into()),
                ..agent(AgentState::Unknown)
            })),
            entry_with(None),
        ],
        spaces: Vec::new(),
        backend: BackendInfo {
            id: "b".into(),
            instance: None,
            version: None,
        },
        daemon_version: None,
    });
    let frame = message.encode().unwrap();
    assert_eq!(DaemonMessage::decode(&frame).unwrap().0, message);
}

#[test]
fn spec_example_decodes() {
    let frame = control_frame(SPEC_EXAMPLE);
    let (message, used) = DaemonMessage::decode(&frame).unwrap();
    assert_eq!(used, frame.len());
    let info = match &message {
        DaemonMessage::Terminals(list) => &list.terminals[0],
        other => panic!("expected terminals, got {other:?}"),
    };
    assert_eq!(info.title.as_deref(), Some("claude"));
    let agent = info.agent.as_ref().unwrap();
    assert_eq!(agent.state, AgentState::Blocked);
    assert_eq!(agent.kind, Some(AgentKind::Permission));
    assert_eq!(agent.turn, 4);
    assert_eq!(message.encode().unwrap(), frame);
}

//! Protocol version 16: the `terminals` entries' and the `spaces` entries' `name`.

use combine_protocol::*;

const EXAMPLE: &str = r#"{"type":"terminals","request":7,"terminals":[{"id":"hc:t8","cwd":"/Users/me/src/trellis","argv":["sh","-c","exec opencode"],"state":"running","exit_code":null,"labels":{"herdr.space":"sp1","where":"trellis / OpenCode"},"cols":120,"rows":40,"title":null,"agent":null,"subscribed":null,"prompt_refusal":null,"name":"OpenCode"}],"spaces":[{"id":"/Users/me/src/trellis","kind":"repository","terminals":["hc:t8"],"name":"trellis","sessions":[]}],"backend":{"id":"herdr-core","instance":"4bcff4a58f4d97d505396e5a43a807e6"}}"#;
const ENTRY: &str = r#"{"id":"t","cwd":"","argv":[],"state":"running","exit_code":null,"labels":{},"cols":1,"rows":1,"title":null,"agent":null,"subscribed":null,"prompt_refusal":null"#;

fn framed(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

fn terminals_json(entry_tail: &str, space_tail: &str) -> Vec<u8> {
    framed(&format!(
        r#"{{"type":"terminals","request":null,"terminals":[{ENTRY}{entry_tail}}}],"spaces":[{{"id":"/w","kind":"folder","terminals":["t"],"sessions":[]{space_tail}}}],"backend":{{"id":"b","instance":null}}}}"#
    ))
}

fn is_bad_json<T: std::fmt::Debug>(result: Result<T, DecodeError>) -> bool {
    matches!(result, Err(DecodeError::BadJson { .. }))
}

#[test]
fn the_example_round_trips_with_both_names() {
    let message = DaemonMessage::Terminals(Terminals {
        request: Some(RequestId(7)),
        terminals: vec![TerminalInfo {
            id: TermId("hc:t8".into()),
            cwd: "/Users/me/src/trellis".into(),
            argv: vec!["sh".into(), "-c".into(), "exec opencode".into()],
            state: TerminalState::Running,
            exit_code: None,
            labels: [
                ("herdr.space".to_string(), "sp1".to_string()),
                ("where".to_string(), "trellis / OpenCode".to_string()),
            ]
            .into(),
            cols: 120,
            rows: 40,
            title: None,
            agent: None,
            subscribed: None,
            prompt_refusal: None,
            name: "OpenCode".into(),
        }],
        spaces: vec![SpaceInfo {
            id: "/Users/me/src/trellis".into(),
            kind: SpaceKind::Repository,
            terminals: vec![TermId("hc:t8".into())],
            name: "trellis".into(),
            sessions: Vec::new(),
        }],
        backend: BackendInfo {
            id: "herdr-core".into(),
            instance: Some("4bcff4a58f4d97d505396e5a43a807e6".into()),
            version: None,
        },
        daemon_version: None,
    });
    let bytes = message.encode().unwrap();
    assert_eq!(&bytes[5..], EXAMPLE.as_bytes());
    assert_eq!(
        DaemonMessage::decode(&bytes).unwrap(),
        (message, bytes.len())
    );
}

#[test]
fn both_names_decode_as_sent() {
    let frame = terminals_json(r#","name":"build""#, r#","name":"a space""#);
    match DaemonMessage::decode(&frame).unwrap().0 {
        DaemonMessage::Terminals(list) => {
            assert_eq!(list.terminals[0].name, "build");
            assert_eq!(list.spaces[0].name, "a space");
        }
        other => panic!("expected terminals, got {other:?}"),
    }
}

#[test]
fn a_missing_or_non_string_name_is_malformed() {
    for (entry, space) in [
        ("", r#","name":"s""#),
        (r#","name":"t""#, ""),
        (r#","name":null"#, r#","name":"s""#),
        (r#","name":"t""#, r#","name":null"#),
        (r#","name":7"#, r#","name":"s""#),
    ] {
        assert!(
            is_bad_json(DaemonMessage::decode(&terminals_json(entry, space))),
            "{entry} {space}"
        );
    }
}

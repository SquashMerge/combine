//! Protocol version 15: `end_subscription`, `subscription_ended`, the `terminals` entries'
//! `subscribed` and the `spawned` reply's `instance`.

use combine_protocol::*;

const END: &str = r#"{"type":"end_subscription","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null}"#;
const ENDED: &str = r#"{"type":"subscription_ended","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null,"ended":true}"#;
const UNKNOWN: &str = r#"{"type":"error","code":"unknown_terminal","message":"the space lists no such terminal","request":51,"attachment":null}"#;
const SPAWNED: &str = r#"{"type":"spawned","request":11,"space":"/Users/me/src/trellis","terminal":"t12","instance":"4bcff4a58f4d97d505396e5a43a807e6"}"#;
const SPAWNED_NO_INSTANCE: &str = r#"{"type":"spawned","request":12,"space":"/Users/me/src/trellis","terminal":"t13","instance":null}"#;
const ENTRY_HEAD: &str = r#"{"id":"t","cwd":"","argv":[],"state":"running","exit_code":null,"labels":{},"cols":1,"rows":1,"title":null,"agent":null"#;

fn framed(json: &str) -> Vec<u8> {
    let mut bytes = ((json.len() + 1) as u32).to_be_bytes().to_vec();
    bytes.push(1);
    bytes.extend_from_slice(json.as_bytes());
    bytes
}

fn terminals_json(entry_tail: &str) -> Vec<u8> {
    framed(&format!(
        r#"{{"type":"terminals","request":null,"terminals":[{ENTRY_HEAD}{entry_tail},"prompt_refusal":null,"name":"t"}}],"spaces":[],"backend":{{"id":"b","instance":null}}}}"#
    ))
}

fn only_entry(frame: &[u8]) -> TerminalInfo {
    match DaemonMessage::decode(frame).unwrap().0 {
        DaemonMessage::Terminals(mut list) => list.terminals.remove(0),
        other => panic!("expected terminals, got {other:?}"),
    }
}

fn is_bad_json<T: std::fmt::Debug>(result: Result<T, DecodeError>) -> bool {
    matches!(result, Err(DecodeError::BadJson { .. }))
}

#[test]
fn round_trips_the_spec_examples() {
    let end = ClientMessage::EndSubscription(EndSubscription {
        request: RequestId(51),
        space: "/Users/me/src/trellis".into(),
        terminal: Some(TermId("hc:t8".into())),
        session: None,
    });
    let bytes = end.encode().unwrap();
    assert_eq!(&bytes[5..], END.as_bytes());
    assert_eq!(ClientMessage::decode(&bytes).unwrap(), (end, bytes.len()));

    let ended = DaemonMessage::SubscriptionEnded(SubscriptionEnded {
        request: RequestId(51),
        space: "/Users/me/src/trellis".into(),
        terminal: Some(TermId("hc:t8".into())),
        session: None,
        ended: true,
    });
    let bytes = ended.encode().unwrap();
    assert_eq!(&bytes[5..], ENDED.as_bytes());
    assert_eq!(DaemonMessage::decode(&bytes).unwrap(), (ended, bytes.len()));

    let unknown = DaemonMessage::Error(ErrorMessage {
        code: ErrorCode::UnknownTerminal,
        message: "the space lists no such terminal".into(),
        request: Some(RequestId(51)),
        attachment: None,
    });
    let bytes = unknown.encode().unwrap();
    assert_eq!(&bytes[5..], UNKNOWN.as_bytes());
    assert_eq!(
        DaemonMessage::decode(&bytes).unwrap(),
        (unknown, bytes.len())
    );

    let spawned = DaemonMessage::Spawned(Spawned {
        request: RequestId(11),
        space: "/Users/me/src/trellis".into(),
        terminal: TermId("t12".into()),
        instance: Some("4bcff4a58f4d97d505396e5a43a807e6".into()),
    });
    let bytes = spawned.encode().unwrap();
    assert_eq!(&bytes[5..], SPAWNED.as_bytes());
    assert_eq!(
        DaemonMessage::decode(&bytes).unwrap(),
        (spawned, bytes.len())
    );
}

#[test]
fn spawned_with_no_instance_round_trips() {
    let spawned = DaemonMessage::Spawned(Spawned {
        request: RequestId(12),
        space: "/Users/me/src/trellis".into(),
        terminal: TermId("t13".into()),
        instance: None,
    });
    let bytes = spawned.encode().unwrap();
    assert_eq!(&bytes[5..], SPAWNED_NO_INSTANCE.as_bytes());
    assert_eq!(
        DaemonMessage::decode(&bytes).unwrap(),
        (spawned, bytes.len())
    );
}

#[test]
fn subscribed_takes_null_prompt_and_stream() {
    for (value, expected) in [
        ("null", None),
        (r#""prompt""#, Some(SubscriptionDelivery::Prompt)),
        (r#""stream""#, Some(SubscriptionDelivery::Stream)),
    ] {
        let frame = terminals_json(&format!(r#","subscribed":{value}"#));
        assert_eq!(only_entry(&frame).subscribed, expected, "{value}");
    }
}

#[test]
fn a_missing_or_unknown_subscribed_is_malformed() {
    for tail in ["", r#","subscribed":"push""#, r#","subscribed":true"#] {
        assert!(
            is_bad_json(DaemonMessage::decode(&terminals_json(tail))),
            "{tail}"
        );
    }
}

#[test]
fn a_missing_instance_ended_or_terminal_is_malformed() {
    for json in [
        r#"{"type":"spawned","request":12,"space":"/Users/me/src/trellis","terminal":"t13"}"#,
        r#"{"type":"subscription_ended","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null}"#,
        r#"{"type":"subscription_ended","request":51,"space":"/Users/me/src/trellis","terminal":"hc:t8","session":null,"ended":"yes"}"#,
    ] {
        assert!(is_bad_json(DaemonMessage::decode(&framed(json))), "{json}");
    }
    let json = r#"{"type":"end_subscription","request":51,"space":"/Users/me/src/trellis"}"#;
    assert!(is_bad_json(ClientMessage::decode(&framed(json))), "{json}");
}

#[test]
fn type_names_spell_as_in_spec() {
    let end = ClientMessage::EndSubscription(EndSubscription {
        request: RequestId(1),
        space: String::new(),
        terminal: Some(TermId(String::new())),
        session: None,
    });
    assert_eq!(end.type_name(), "end_subscription");
    let ended = DaemonMessage::SubscriptionEnded(SubscriptionEnded {
        request: RequestId(1),
        space: String::new(),
        terminal: Some(TermId(String::new())),
        session: None,
        ended: false,
    });
    assert_eq!(ended.type_name(), "subscription_ended");
    assert_eq!(
        serde_json::to_string(&SubscriptionDelivery::Prompt).unwrap(),
        r#""prompt""#
    );
    assert_eq!(
        serde_json::to_string(&SubscriptionDelivery::Stream).unwrap(),
        r#""stream""#
    );
}

//! Protocol 24's messages for agent inboxes (#377): `mcp_open`'s `agent_socket` and
//! `agent_program`, the `terminals` entries' `prompt_refusal` and `inbox` delivery, the spaces'
//! `sessions`, and the session that `end_subscription` and `subscription_ended` may name.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon};

const OPEN: &str = r#"{"type":"mcp_open","request":1,"caller":{"terminal_id":"t8","terminal_socket":"/tmp/core/demo.sock","cwd":"/work","agent_socket":"/tmp/claude/9.sock","agent_program":"opencode --standalone"}}"#;
const ENTRY: &str = r#"{"id":"t","cwd":"","argv":[],"state":"running","exit_code":null,"labels":{},"cols":1,"rows":1,"title":null,"agent":null"#;
const LIST: &str = r#"{"type":"terminals","request":null,"terminals":[{"id":"t","cwd":"","argv":[],"state":"running","exit_code":null,"labels":{},"cols":1,"rows":1,"title":null,"agent":null,"subscribed":"inbox","prompt_refusal":"Combine can't type a prompt into Codex yet.","name":"t"}],"spaces":[{"id":"/w","kind":"folder","terminals":["t"],"name":"w","sessions":[{"id":"s12","agent":"OpenCode","title":"Fix the build"},{"id":"s13","agent":"OpenCode","title":null}]}],"backend":{"id":"b","instance":null}}"#;
const END_SESSION: &str =
    r#"{"type":"end_subscription","request":5,"space":"/w","terminal":null,"session":"s12"}"#;
const ENDED_SESSION: &str = r#"{"type":"subscription_ended","request":5,"space":"/w","terminal":null,"session":"s12","ended":false}"#;

fn client_round_trips(message: ClientMessage, json: &str) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_client(json).unwrap(), message);
}

fn daemon_round_trips(message: DaemonMessage, json: &str) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), message);
}

#[test]
fn the_callers_inbox_fields_round_trip() {
    client_round_trips(
        ClientMessage::McpOpen(McpOpen {
            request: RequestId(1),
            caller: McpCaller {
                terminal_id: Some("t8".into()),
                terminal_socket: Some("/tmp/core/demo.sock".into()),
                cwd: Some("/work".into()),
                agent_socket: Some("/tmp/claude/9.sock".into()),
                agent_program: Some("opencode --standalone".into()),
            },
        }),
        OPEN,
    );
}

#[test]
fn an_absent_inbox_field_of_the_caller_is_null() {
    let json = r#"{"type":"mcp_open","request":1,"caller":{"cwd":"/work"}}"#;
    match decode_client(json).unwrap() {
        ClientMessage::McpOpen(open) => {
            assert_eq!(open.caller.agent_socket, None);
            assert_eq!(open.caller.agent_program, None);
        }
        other => panic!("expected mcp_open, got {other:?}"),
    }
}

#[test]
fn a_list_with_an_inbox_delivery_a_refusal_and_sessions_round_trips() {
    let session = |id: &str, title: Option<&str>| SessionInfo {
        id: id.into(),
        agent: "OpenCode".into(),
        title: title.map(str::to_owned),
    };
    daemon_round_trips(
        DaemonMessage::Terminals(Terminals {
            request: None,
            terminals: vec![TerminalInfo {
                id: TermId("t".into()),
                cwd: String::new(),
                argv: Vec::new(),
                state: TerminalState::Running,
                exit_code: None,
                labels: Default::default(),
                cols: 1,
                rows: 1,
                title: None,
                agent: None,
                subscribed: Some(SubscriptionDelivery::Inbox),
                prompt_refusal: Some("Combine can't type a prompt into Codex yet.".into()),
                name: "t".into(),
            }],
            spaces: vec![SpaceInfo {
                id: "/w".into(),
                kind: SpaceKind::Folder,
                terminals: vec![TermId("t".into())],
                name: "w".into(),
                sessions: vec![session("s12", Some("Fix the build")), session("s13", None)],
            }],
            backend: BackendInfo {
                id: "b".into(),
                instance: None,
                version: None,
            },
            daemon_version: None,
        }),
        LIST,
    );
}

#[test]
fn the_new_list_fields_are_required() {
    for (from, to) in [
        (
            r#","prompt_refusal":"Combine can't type a prompt into Codex yet.""#,
            "",
        ),
        (r#","title":null"#, ""),
    ] {
        let json = LIST.replace(from, to);
        assert_ne!(json, LIST);
        assert!(decode_daemon(&json).is_err(), "{json}");
    }
    let without_sessions = format!(
        r#"{{"type":"terminals","request":null,"terminals":[{ENTRY},"subscribed":null,"prompt_refusal":null,"name":"t"}}],"spaces":[{{"id":"/w","kind":"folder","terminals":["t"],"name":"w"}}],"backend":{{"id":"b","instance":null}}}}"#
    );
    assert!(decode_daemon(&without_sessions).is_err());
}

#[test]
fn a_session_is_stopped_and_answered_by_name() {
    client_round_trips(
        ClientMessage::EndSubscription(EndSubscription {
            request: RequestId(5),
            space: "/w".into(),
            terminal: None,
            session: Some("s12".into()),
        }),
        END_SESSION,
    );
    daemon_round_trips(
        DaemonMessage::SubscriptionEnded(SubscriptionEnded {
            request: RequestId(5),
            space: "/w".into(),
            terminal: None,
            session: Some("s12".into()),
            ended: false,
        }),
        ENDED_SESSION,
    );
}

#[test]
fn both_names_of_a_subscription_are_written_even_when_null() {
    for field in [r#""terminal":null,"#, r#","session":"s12""#] {
        let end = END_SESSION.replace(field, "");
        assert!(decode_client(&end).is_err(), "{end}");
        let ended = ENDED_SESSION.replace(field, "");
        assert!(decode_daemon(&ended).is_err(), "{ended}");
    }
}

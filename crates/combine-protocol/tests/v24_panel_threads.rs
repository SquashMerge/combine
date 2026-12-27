//! Protocol 24: the request threads of panels (#378). `send_panel_request` and
//! `panel_thread_action` are answered `panel_thread_done`; `panel_thread` pushes a thread.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const SEND: &str = r#"{"type":"send_panel_request","request":7,"space":"/work","panel":"checks","text":"Rerun the tests","terminal":"hc:t8","reply_to":null,"key":"0123456789abcdef0123456789abcdef"}"#;
const ANSWER: &str = r#"{"type":"send_panel_request","request":8,"space":"/work","panel":"checks","text":"Yes","terminal":null,"reply_to":3,"key":null}"#;
const RESEND: &str = r#"{"type":"panel_thread_action","request":9,"space":"/work","panel":"checks","action":{"type":"send","requests":[3,4],"terminal":"hc:t8"}}"#;
const CLOSE: &str = r#"{"type":"panel_thread_action","request":10,"space":"/work","panel":"checks","action":{"type":"close","id":3}}"#;
const DONE: &str = r#"{"type":"panel_thread_done","request":7,"space":"/work","panel":"checks","id":3,"differs":false}"#;
const REMOVED: &str = r#"{"type":"panel_thread","space":"/work","panel":"checks","thread":null}"#;
const THREAD: &str = r#"{"type":"panel_thread","space":"/work","panel":"checks","thread":{"agent":{"terminal":"hc:t8","app":"codex"},"hold":"panel_unavailable","requests":[{"id":3,"origin":"user","reached":true,"phase":"waiting","progress":null,"messages":[{"from":"user","text":"Rerun","at_ms":1,"queued_ms":2,"delivery":"unsure"},{"from":"agent","text":"Which?","at_ms":3,"kind":"question","by":null}],"created_ms":1,"updated_ms":3,"anchor":null}],"other_app":"claude-code","drafts":[]}}"#;

fn thread() -> DaemonMessage {
    DaemonMessage::PanelThread(PanelThreadPush {
        space: "/work".into(),
        panel: "checks".into(),
        thread: Some(PanelThread {
            agent: Some(ThreadAgent {
                terminal: TermId("hc:t8".into()),
                app: "codex".into(),
            }),
            hold: Some(ThreadHold::PanelUnavailable),
            requests: vec![ThreadRequest {
                id: 3,
                origin: ThreadOrigin::User,
                reached: true,
                phase: ThreadPhase::Waiting,
                progress: None,
                messages: vec![
                    ThreadMessage::User {
                        text: "Rerun".into(),
                        at_ms: 1,
                        queued_ms: 2,
                        delivery: ThreadDelivery::Unsure,
                    },
                    ThreadMessage::Agent {
                        text: "Which?".into(),
                        at_ms: 3,
                        kind: ThreadReplyKind::Question,
                        by: None,
                    },
                ],
                created_ms: 1,
                updated_ms: 3,
                anchor: None,
            }],
            other_app: Some("claude-code".into()),
            drafts: Vec::new(),
        }),
    })
}

fn send(request: u64, text: &str, terminal: Option<&str>, reply_to: Option<u64>) -> ClientMessage {
    ClientMessage::SendPanelRequest(SendPanelRequest {
        request: RequestId(request),
        space: "/work".into(),
        panel: "checks".into(),
        text: text.into(),
        terminal: terminal.map(|terminal| TermId(terminal.into())),
        reply_to,
        key: reply_to
            .is_none()
            .then(|| "0123456789abcdef0123456789abcdef".into()),
        worktree: None,
    })
}

fn action(request: u64, action: ThreadAction) -> ClientMessage {
    ClientMessage::PanelThreadAction(PanelThreadAction {
        request: RequestId(request),
        space: "/work".into(),
        panel: "checks".into(),
        action,
    })
}

#[test]
fn the_client_messages_round_trip() {
    let resend = ThreadAction::Send {
        requests: vec![3, 4],
        terminal: TermId("hc:t8".into()),
    };
    for (json, message, tag) in [
        (
            SEND,
            send(7, "Rerun the tests", Some("hc:t8"), None),
            "send_panel_request",
        ),
        (ANSWER, send(8, "Yes", None, Some(3)), "send_panel_request"),
        (RESEND, action(9, resend), "panel_thread_action"),
        (
            CLOSE,
            action(10, ThreadAction::Close { id: 3 }),
            "panel_thread_action",
        ),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
        assert_eq!(message.type_name(), tag);
    }
}

#[test]
fn the_daemon_messages_round_trip() {
    let done = DaemonMessage::PanelThreadDone(PanelThreadDone {
        request: RequestId(7),
        space: "/work".into(),
        panel: "checks".into(),
        id: Some(3),
        differs: false,
    });
    let removed = DaemonMessage::PanelThread(PanelThreadPush {
        space: "/work".into(),
        panel: "checks".into(),
        thread: None,
    });
    for (json, message, tag) in [
        (DONE, done, "panel_thread_done"),
        (REMOVED, removed, "panel_thread"),
        (THREAD, thread(), "panel_thread"),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_daemon(json).unwrap(), message);
        assert_eq!(message.type_name(), tag);
    }
}

#[test]
fn a_nullable_field_must_be_sent() {
    for (json, field) in [
        (SEND.replace(r#","reply_to":null"#, ""), "reply_to"),
        (ANSWER.replace(r#","terminal":null"#, ""), "terminal"),
    ] {
        assert!(client_detail(&json).contains(field), "{json}");
    }
    for (json, field) in [
        (REMOVED.replace(r#","thread":null"#, ""), "thread"),
        (DONE.replace(r#","id":3"#, ""), "id"),
        (THREAD.replace(r#","by":null"#, ""), "by"),
        (THREAD.replace(r#""progress":null,"#, ""), "progress"),
        (
            THREAD.replace(r#","other_app":"claude-code""#, ""),
            "other_app",
        ),
    ] {
        assert!(daemon_detail(&json).contains(field), "{json}");
    }
}

#[test]
fn another_programs_name_is_a_string_or_null() {
    let none = THREAD.replace(r#""claude-code""#, "null");
    let DaemonMessage::PanelThread(push) = decode_daemon(&none).unwrap() else {
        panic!("expected panel_thread");
    };
    assert_eq!(push.thread.unwrap().other_app, None);
    for wrong in ["7", r#"["codex"]"#, r#"{"app":"codex"}"#] {
        let json = THREAD.replace(r#""claude-code""#, wrong);
        assert!(daemon_detail(&json).contains("string"), "{json}");
    }
}

//! Protocol 37: each press of a Start or an answer has its own number, and an act says what the user
//! saw, so that the daemon refuses what isn't so any more.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, decode_client, decode_daemon};

const SENT: &str = r#""sent":{"request":42,"press":45,"delivery":"sent"}"#;
const AGAIN: &str = r#"{"type":"act_on_item","request":7,"item":41,"seen":{"written_ms":1,"status_ms":3,"wait":null,"postponed_until_ms":9},"name":"a-1","action":{"type":"start_again","terminal":"hc:t8","sent":{"request":42,"press":45,"delivery":"sent"},"postponed_until_ms":9}}"#;
const DROP: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"drop_start","sent":{"request":42,"press":45,"delivery":"sent"}}}"#;
const ANSWER: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"answer","terminal":"hc:t8","wait":43,"text":"Six","replaces":{"request":42,"press":45,"delivery":"sent"}}}"#;
const START: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"start","terminal":"hc:t8","app":"codex"}}"#;
const CHANGED: &str =
    r#"{"type":"error","code":"item_changed","message":"Why","request":7,"attachment":null}"#;

#[test]
fn the_messages_round_trip() {
    let sent = SentPress {
        request: 42,
        press: 45,
        delivery: ThreadDelivery::Sent,
    };
    let terminal = TermId("hc:t8".into());
    let act = |action| ActOnItem {
        request: RequestId(7),
        item: 41,
        seen: None,
        name: None,
        action,
    };
    let again = ActOnItem {
        seen: Some(ItemSeen {
            written_ms: 1,
            status_ms: 3,
            wait: None,
            postponed_until_ms: Some(9),
        }),
        name: Some("a-1".into()),
        ..act(ItemAction::StartAgain {
            terminal: terminal.clone(),
            sent: sent.clone(),
            postponed_until_ms: Some(9),
        })
    };
    let drop = act(ItemAction::DropStart { sent: sent.clone() });
    let answer = act(ItemAction::Answer {
        terminal,
        wait: 43,
        text: "Six".into(),
        replaces: Some(sent),
        postponed_until_ms: None,
    });
    let start = act(ItemAction::Start {
        terminal: TermId("hc:t8".into()),
        app: Some("codex".into()),
        postponed_until_ms: None,
    });
    for (json, message) in [
        (START, start),
        (AGAIN, again),
        (DROP, drop),
        (ANSWER, answer),
    ] {
        let message = ClientMessage::ActOnItem(message);
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
    }
    let changed = DaemonMessage::Error(ErrorMessage {
        code: ErrorCode::ItemChanged,
        message: "Why".into(),
        request: Some(RequestId(7)),
        attachment: None,
    });
    assert_eq!(changed.encode().unwrap(), control_frame(CHANGED));
    assert_eq!(decode_daemon(CHANGED).unwrap(), changed);
}

#[test]
fn malformed_ones_are_refused() {
    for (json, detail) in [
        (
            AGAIN.replace(&format!(",{SENT}"), ""),
            "missing field `sent`",
        ),
        (
            DROP.replace(&format!(",{SENT}"), ""),
            "missing field `sent`",
        ),
        (DROP.replace(r#""press":45,"#, ""), "press"),
        (DROP.replace(r#":"sent"}"#, r#":"lost"}"#), "lost"),
        (AGAIN.replace(r#""written_ms":1,"#, ""), "written_ms"),
        (AGAIN.replace(r#""wait":null,"#, ""), "wait"),
    ] {
        assert!(client_detail(&json).contains(detail), "{json}");
    }
}

#[test]
fn an_item_has_a_press_only_with_what_was_pressed() {
    let item = r#"{"id":41,"space":"/work","title":"It","status":"todo","detail":null,"links":[],"owner":null,"written_ms":1,"checked_ms":1,"status_ms":3,"wait":null,"done_by":null,"postponed_until_ms":null,"start":null,"answer":null,"answer_to":null"#;
    for (more, presses) in [
        ("", (None, None)),
        (
            r#","start_press":45,"answer_press":46"#,
            (Some(45), Some(46)),
        ),
    ] {
        let json = format!(r#"{{"type":"tracker","items":[{item}{more}}}]}}"#);
        let list = decode_daemon(&json).unwrap();
        assert_eq!(list.encode().unwrap(), control_frame(&json));
        let DaemonMessage::Tracker(Tracker { items: Some(items) }) = list else {
            panic!("{list:?}");
        };
        assert_eq!((items[0].start_press, items[0].answer_press), presses);
    }
}

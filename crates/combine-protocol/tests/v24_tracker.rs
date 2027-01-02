//! Protocol 24: the Tracker (#381). `tracker` pushes every item of the host; `act_on_item` is
//! answered `item_set`.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const START: &str =
    r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"start","terminal":"hc:t8"}}"#;
const DONE: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"done"}}"#;
const REOPEN: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"reopen"}}"#;
const START_SEEN: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"start","terminal":"hc:t8","postponed_until_ms":8640000000000000}}"#;
const POSTPONE: &str =
    r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"postpone","until_ms":9}}"#;
const BRING_BACK: &str =
    r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"bring_back"}}"#;
const SET: &str = r#"{"type":"item_set","request":7,"item":41}"#;
const EMPTY: &str = r#"{"type":"tracker","items":[]}"#;
/// The list doesn't fit a frame.
const UNSENT: &str = r#"{"type":"tracker","items":null}"#;
const LIST: &str = r#"{"type":"tracker","items":[{"id":41,"space":"/work","title":"Split the tests","status":"todo","detail":"Why","links":[{"url":"https://example.com/1"},{"panel":{"id":"plan","title":"The plan"}},{"panel":{"id":"p-7","title":null}},{"file":"docs/plan.md"}],"owner":{"terminal":"hc:t8","app":"codex","presence":"other_program"},"written_ms":1,"checked_ms":2,"status_ms":1,"wait":null,"done_by":null,"postponed_until_ms":9,"start":{"agent":{"terminal":"hc:t8","app":"codex"},"hold":"other_program","requests":[],"other_app":"claude-code","drafts":[]},"answer":null,"answer_to":null},{"id":42,"space":"/work","title":"Pick a name","status":"done","detail":null,"links":[],"owner":null,"written_ms":1,"checked_ms":1,"status_ms":3,"wait":43,"done_by":"user","postponed_until_ms":null,"start":null,"answer":null,"answer_to":null}]}"#;

fn list() -> DaemonMessage {
    let terminal = TermId("hc:t8".into());
    let first = TrackerItem {
        id: 41,
        space: "/work".into(),
        title: "Split the tests".into(),
        status: ItemStatus::Todo,
        detail: Some("Why".into()),
        links: vec![
            ItemLink::Url("https://example.com/1".into()),
            ItemLink::Panel {
                id: "plan".into(),
                title: Some("The plan".into()),
            },
            ItemLink::Panel {
                id: "p-7".into(),
                title: None,
            },
            ItemLink::File("docs/plan.md".into()),
        ],
        owner: Some(ItemOwner {
            terminal: terminal.clone(),
            app: "codex".into(),
            presence: OwnerPresence::OtherProgram,
        }),
        written_ms: 1,
        checked_ms: 2,
        status_ms: 1,
        wait: None,
        done_by: None,
        postponed_until_ms: Some(9),
        start: Some(PanelThread {
            agent: Some(ThreadAgent {
                terminal,
                app: "codex".into(),
            }),
            hold: Some(ThreadHold::OtherProgram),
            requests: Vec::new(),
            other_app: Some("claude-code".into()),
            drafts: Vec::new(),
        }),
        answer: None,
        answer_to: None,
        start_press: None,
        answer_press: None,
    };
    let second = TrackerItem {
        id: 42,
        title: "Pick a name".into(),
        status: ItemStatus::Done,
        detail: None,
        links: Vec::new(),
        owner: None,
        checked_ms: 1,
        status_ms: 3,
        wait: Some(43),
        done_by: Some(ItemDoneBy::User),
        postponed_until_ms: None,
        start: None,
        ..first.clone()
    };
    DaemonMessage::Tracker(Tracker {
        items: Some(vec![first, second]),
    })
}

#[test]
fn the_client_messages_round_trip() {
    let terminal = TermId("hc:t8".into());
    for (json, action) in [
        (
            START,
            ItemAction::Start {
                terminal,
                app: None,
                postponed_until_ms: None,
            },
        ),
        (DONE, ItemAction::Done),
        (REOPEN, ItemAction::Reopen),
        (
            START_SEEN,
            ItemAction::Start {
                terminal: TermId("hc:t8".to_owned()),
                app: None,
                postponed_until_ms: Some(8_640_000_000_000_000),
            },
        ),
        (POSTPONE, ItemAction::Postpone { until_ms: 9 }),
        (BRING_BACK, ItemAction::BringBack),
    ] {
        let message = ClientMessage::ActOnItem(ActOnItem {
            request: RequestId(7),
            item: 41,
            seen: None,
            name: None,
            action,
        });
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
        assert_eq!(message.type_name(), "act_on_item");
    }
}

#[test]
fn the_daemon_messages_round_trip() {
    let set = DaemonMessage::ItemSet(ItemSet {
        request: RequestId(7),
        item: 41,
    });
    let empty = DaemonMessage::Tracker(Tracker {
        items: Some(Vec::new()),
    });
    let unsent = DaemonMessage::Tracker(Tracker { items: None });
    for (json, message, tag) in [
        (SET, set, "item_set"),
        (EMPTY, empty, "tracker"),
        (UNSENT, unsent, "tracker"),
        (LIST, list(), "tracker"),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_daemon(json).unwrap(), message);
        assert_eq!(message.type_name(), tag);
    }
}

#[test]
fn malformed_ones_are_refused() {
    for (json, detail) in [
        (START.replace(r#","terminal":"hc:t8""#, ""), "terminal"),
        (START.replace(r#""hc:t8""#, "8"), "string"),
        (DONE.replace("\"done\"", "\"finish\""), "finish"),
        (DONE.replace(r#""item":41,"#, ""), "item"),
        (DONE.replace("41", "-1"), "u64"),
        (POSTPONE.replace(r#","until_ms":9"#, ""), "until_ms"),
        (POSTPONE.replace(":9}", ":-9}"), "u64"),
        // Past what a JavaScript date holds.
        (
            POSTPONE.replace(":9}", ":8640000000000001}"),
            "out of range",
        ),
        (
            START_SEEN.replace("8640000000000000", "8640000000000001"),
            "out of range",
        ),
    ] {
        assert!(client_detail(&json).contains(detail), "{json}");
    }
    for (json, detail) in [
        (SET.replace(r#","item":41"#, ""), "item"),
        (EMPTY.replace(r#","items":[]"#, ""), "items"),
        (LIST.replace(r#""owner":null,"#, ""), "owner"),
        (LIST.replace(r#""detail":null,"#, ""), "detail"),
        (LIST.replace(r#""start":null,"#, ""), "start"),
        (LIST.replace(r#","answer":null"#, ""), "answer"),
        (LIST.replace(r#","answer_to":null"#, ""), "answer_to"),
        (
            LIST.replace(r#""postponed_until_ms":null,"#, ""),
            "postponed_until_ms",
        ),
        (LIST.replace(r#""done_by":null,"#, ""), "done_by"),
        (LIST.replace(r#"{"url":"#, r#"{"path":"#), "path"),
        (LIST.replace("\"todo\"", "\"later\""), "later"),
    ] {
        assert!(daemon_detail(&json).contains(detail), "{json}");
    }
}

/// A list past the frame cap isn't cut: it can't be sent, so the daemon keeps it smaller.
#[test]
fn an_oversized_list_is_refused() {
    let DaemonMessage::Tracker(mut tracker) = list() else {
        unreachable!()
    };
    tracker.items.as_mut().unwrap()[0].title = "x".repeat(MAX_FRAME_LEN as usize);
    let refused = DaemonMessage::Tracker(tracker).encode();
    assert!(matches!(refused, Err(EncodeError::FrameTooLarge { .. })));
}

#[test]
fn the_questions_round_trip() {
    let json = r#"{"type":"questions","total":101,"questions":[{"space":"/work","panel":"plan","request":7,"asking":1,"title":null,"text":"Which?","cut":false,"asked_ms":3,"agent":{"terminal":"hc:t8","app":"codex","presence":"here"},"closed":true}]}"#;
    let message = DaemonMessage::Questions(Questions {
        total: 101,
        questions: vec![Question {
            space: "/work".into(),
            panel: "plan".into(),
            request: 7,
            asking: 1,
            title: None,
            text: "Which?".into(),
            cut: false,
            asked_ms: 3,
            agent: Some(ItemOwner {
                terminal: TermId("hc:t8".into()),
                app: "codex".into(),
                presence: OwnerPresence::Here,
            }),
            closed: true,
        }],
    });
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), message);
    assert_eq!(message.type_name(), "questions");
}

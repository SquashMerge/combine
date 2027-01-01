//! Protocol 29: the user answers from the Tracker (#546). `act_on_item` takes an answer to an item,
//! which comes back in the item, and `answer_question` one to a question about a panel.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const ANSWER: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"answer","terminal":"hc:t8","wait":43,"text":"Five.\nAnd say so."}}"#;
const ANSWER_SEEN: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"answer","terminal":"hc:t8","wait":43,"text":"Five.\nAnd say so.","postponed_until_ms":9}}"#;
const AGAIN: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"send_answer_again","terminal":"hc:t8","sent":{"request":42,"press":45,"delivery":"unsure"}}}"#;
const AGAIN_SEEN: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"send_answer_again","terminal":"hc:t8","sent":{"request":42,"press":45,"delivery":"unsure"},"postponed_until_ms":9}}"#;
const DROP: &str = r#"{"type":"act_on_item","request":7,"item":41,"action":{"type":"drop_answer","sent":{"request":42,"press":45,"delivery":"unsure"}}}"#;
const SENT: &str = r#","sent":{"request":42,"press":45,"delivery":"unsure"}"#;
const QUESTION: &str = r#"{"type":"answer_question","request":7,"space":"/work","panel":"plan","question":42,"asking":1,"terminal":"hc:t8","text":"Five."}"#;
const ANSWERED: &str = r#"{"type":"question_answered","request":7}"#;
const ITEM: &str = r#"{"type":"tracker","items":[{"id":41,"space":"/work","title":"Three or five?","status":"in_progress","detail":null,"links":[],"owner":{"terminal":"hc:t8","app":"codex","presence":"here"},"written_ms":1,"checked_ms":1,"status_ms":3,"wait":43,"done_by":null,"postponed_until_ms":null,"start":null,"answer":{"agent":{"terminal":"hc:t8","app":"codex"},"hold":null,"requests":[{"id":42,"origin":"user","reached":true,"phase":"open","progress":null,"messages":[{"from":"user","text":"Five.","at_ms":2,"queued_ms":2,"delivery":"sent"}],"created_ms":2,"updated_ms":2,"anchor":null}],"other_app":null,"drafts":[]},"answer_to":43,"answer_press":45}]}"#;

fn sent() -> SentPress {
    SentPress {
        request: 42,
        press: 45,
        delivery: ThreadDelivery::Unsure,
    }
}

#[test]
fn the_client_messages_round_trip() {
    let act = |action| {
        ClientMessage::ActOnItem(ActOnItem {
            request: RequestId(7),
            item: 41,
            seen: None,
            name: None,
            action,
        })
    };
    let answer = |postponed_until_ms| {
        act(ItemAction::Answer {
            terminal: TermId("hc:t8".into()),
            wait: 43,
            text: "Five.\nAnd say so.".into(),
            replaces: None,
            postponed_until_ms,
        })
    };
    let again = |postponed_until_ms| {
        act(ItemAction::SendAnswerAgain {
            terminal: TermId("hc:t8".into()),
            sent: sent(),
            postponed_until_ms,
        })
    };
    let drop = act(ItemAction::DropAnswer { sent: sent() });
    let question = ClientMessage::AnswerQuestion(AnswerQuestion {
        request: RequestId(7),
        space: "/work".into(),
        panel: "plan".into(),
        question: 42,
        asking: 1,
        terminal: TermId("hc:t8".into()),
        text: "Five.".into(),
    });
    for (json, message, tag) in [
        (ANSWER, answer(None), "act_on_item"),
        (ANSWER_SEEN, answer(Some(9)), "act_on_item"),
        (AGAIN, again(None), "act_on_item"),
        (AGAIN_SEEN, again(Some(9)), "act_on_item"),
        (DROP, drop, "act_on_item"),
        (QUESTION, question, "answer_question"),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
        assert_eq!(message.type_name(), tag);
    }
}

#[test]
fn the_daemon_messages_round_trip() {
    let answered = DaemonMessage::QuestionAnswered(QuestionAnswered {
        request: RequestId(7),
    });
    assert_eq!(answered.encode().unwrap(), control_frame(ANSWERED));
    assert_eq!(decode_daemon(ANSWERED).unwrap(), answered);
    assert_eq!(answered.type_name(), "question_answered");

    let list = decode_daemon(ITEM).unwrap();
    assert_eq!(list.encode().unwrap(), control_frame(ITEM));
    let DaemonMessage::Tracker(Tracker { items: Some(items) }) = list else {
        panic!("{list:?}");
    };
    let answer = items[0].answer.as_ref().unwrap();
    assert_eq!(answer.requests[0].id, 42);
    assert_eq!((items[0].wait, items[0].answer_to), (Some(43), Some(43)));
}

#[test]
fn malformed_ones_are_refused() {
    let past = ":8640000000000001}";
    for (json, detail) in [
        (ANSWER.replace(r#","terminal":"hc:t8""#, ""), "terminal"),
        (
            ANSWER.replace(r#","text":"Five.\nAnd say so.""#, ""),
            "missing field `text`",
        ),
        (ANSWER.replace(r#","wait":43"#, ""), "missing field `wait`"),
        (ANSWER.replace(r#""Five.\nAnd say so.""#, "5"), "string"),
        (ANSWER_SEEN.replace(":9}", past), "out of range"),
        (AGAIN.replace(SENT, ""), "missing field `sent`"),
        (AGAIN.replace(r#","terminal":"hc:t8""#, ""), "terminal"),
        (AGAIN_SEEN.replace(":9}", past), "out of range"),
        (DROP.replace(SENT, ""), "missing field `sent`"),
        (QUESTION.replace(r#","terminal":"hc:t8""#, ""), "terminal"),
        (QUESTION.replace(r#","question":42"#, ""), "question"),
        (QUESTION.replace(r#","asking":1"#, ""), "asking"),
        (QUESTION.replace(r#","text":"Five.""#, ""), "text"),
        (QUESTION.replace("42", "-1"), "u64"),
    ] {
        assert!(client_detail(&json).contains(detail), "{json}");
    }
    let without = ANSWERED.replace(r#","request":7"#, "");
    assert!(daemon_detail(&without).contains("request"));
    for field in ["wait", "answer_to"] {
        let without = ITEM.replace(&format!(r#","{field}":43"#), "");
        assert!(daemon_detail(&without).contains(field));
    }
}

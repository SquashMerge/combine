//! Comments on a passage of a Markdown panel and on a part of a diagram (#379): their anchors, in a
//! save and in a pushed thread.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const PASSAGE: &str = r#"{"type":"passage","file":"docs/plan.md","start":41,"end":43,"text":"We wait.","cut":false,"before":"again. ","after":" The cap","only":{"text":true,"before":true,"after":true,"both":true,"gap":true},"lost":false}"#;
const PART: &str =
    r#"{"type":"part","kind":"group","id":"B","text":"Retry?","cut":true,"lost":false}"#;
const NEW: &str = r#"{"type":"save_panel_draft","request":7,"space":"/work","panel":"plan","id":null,"anchor":ANCHOR,"text":"Why?","key":"0123456789abcdef0123456789abcdef"}"#;
const THREAD: &str = r#"{"type":"panel_thread","space":"/work","panel":"plan","thread":{"agent":null,"hold":null,"requests":[{"id":40,"origin":"user","reached":false,"phase":"open","progress":null,"messages":[],"created_ms":1,"updated_ms":2,"anchor":ANCHOR}],"other_app":null,"drafts":[{"id":41,"text":"Why?","anchor":ANCHOR,"created_ms":3,"updated_ms":4}]}}"#;

fn passage() -> Anchor {
    Anchor::Passage(PassageAnchor {
        file: Some("docs/plan.md".into()),
        start: 41,
        end: 43,
        text: "We wait.".into(),
        cut: false,
        before: "again. ".into(),
        after: " The cap".into(),
        only: Only {
            text: true,
            before: true,
            after: true,
            both: true,
            gap: true,
        },
        lost: false,
    })
}

fn part() -> Anchor {
    Anchor::Part(PartAnchor {
        kind: PartKind::Group,
        id: "B".into(),
        text: "Retry?".into(),
        cut: true,
        lost: false,
    })
}

fn save(anchor: Anchor) -> ClientMessage {
    ClientMessage::SavePanelDraft(SavePanelDraft {
        request: RequestId(7),
        space: "/work".into(),
        panel: "plan".into(),
        id: None,
        anchor: Some(Box::new(anchor)),
        text: "Why?".into(),
        key: Some("0123456789abcdef0123456789abcdef".into()),
    })
}

#[test]
fn passages_and_parts_cross_the_wire_as_their_json() {
    let own = PASSAGE.replace(r#""docs/plan.md""#, "null");
    let Anchor::Passage(of_file) = passage() else {
        unreachable!();
    };
    let of_panel = Anchor::Passage(PassageAnchor {
        file: None,
        ..of_file
    });
    for (json, anchor) in [
        (PASSAGE, passage()),
        (own.as_str(), of_panel),
        (PART, part()),
    ] {
        let frame = NEW.replace("ANCHOR", json);
        let message = save(anchor.clone());
        assert_eq!(message.encode().expect("encode"), control_frame(&frame));
        assert_eq!(decode_client(&frame).expect("decode"), message);

        let frame = THREAD.replace("ANCHOR", json);
        let message = decode_daemon(&frame).expect("decode");
        let DaemonMessage::PanelThread(push) = &message else {
            panic!("{message:?}");
        };
        let thread = push.thread.as_ref().expect("a thread");
        assert_eq!(thread.drafts[0].anchor, anchor);
        assert_eq!(thread.requests[0].anchor, Some(anchor));
        assert_eq!(message.encode().expect("encode"), control_frame(&frame));
    }
}

#[test]
fn an_anchor_names_every_field_of_its_kind() {
    for (json, fields) in [
        (
            PASSAGE,
            vec![
                (r#""file":"docs/plan.md","#, "file"),
                (r#""start":41,"#, "start"),
                (r#""end":43,"#, "end"),
                (r#""text":"We wait.","#, "text"),
                (r#""cut":false,"#, "cut"),
                (r#""before":"again. ","#, "before"),
                (r#""after":" The cap","#, "after"),
                (
                    r#""only":{"text":true,"before":true,"after":true,"both":true,"gap":true},"#,
                    "only",
                ),
                (r#","lost":false"#, "lost"),
            ],
        ),
        (
            PART,
            vec![
                (r#""kind":"group","#, "kind"),
                (r#""id":"B","#, "id"),
                (r#""text":"Retry?","#, "text"),
                (r#""cut":true,"#, "cut"),
                (r#","lost":false"#, "lost"),
            ],
        ),
    ] {
        for (field, name) in fields {
            let without = json.replacen(field, "", 1);
            assert_ne!(without, json);
            let expected = format!("missing field `{name}`");
            for detail in [
                client_detail(&NEW.replace("ANCHOR", &without)),
                daemon_detail(&THREAD.replace("ANCHOR", &without)),
            ] {
                assert!(detail.contains(&expected), "{name}: {detail}");
            }
        }
    }
    let line = PART.replace(r#""kind":"group""#, r#""kind":"edge""#);
    assert!(client_detail(&NEW.replace("ANCHOR", &line)).contains("unknown variant"));
}

#[test]
fn a_field_of_another_kind_is_ignored() {
    for (json, extra, anchor) in [
        (
            PASSAGE,
            r#""kind":"node","id":"B","path":"a.rs","blob":null,"new":[1],"#,
            passage(),
        ),
        (
            PART,
            r#""start":1,"end":2,"file":null,"only":{"text":false,"before":false,"after":false,"both":false,"gap":false},"subject":null,"#,
            part(),
        ),
    ] {
        let more = json.replacen(r#","text""#, &format!(",{extra}\"text\""), 1);
        assert_eq!(
            decode_client(&NEW.replace("ANCHOR", &more)).expect("decode"),
            save(anchor)
        );
    }
}

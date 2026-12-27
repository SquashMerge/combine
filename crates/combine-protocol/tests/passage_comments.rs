//! Comments on a passage of a Markdown panel and on a part of a diagram (#379): their anchors, in a
//! save and in a pushed thread.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const PASSAGE: &str = r#"{"type":"passage","file":"docs/plan.md","start":41,"end":43,"text":"We wait.","cut":false,"before":"again. ","after":" The cap","only":{"text":true,"before":true,"after":true,"both":true,"gap":true},"lost":false}"#;
/// A passage of a comment on an issue.
const TEXT: &str = r#"{"type":"passage","file":null,"start":41,"end":43,"text":"We wait.","cut":false,"before":"again. ","after":" The cap","only":{"text":true,"before":true,"after":true,"both":true,"gap":true},"lost":false,"of":{"subject":{"id":"0123456789abcdef","label":"acme/widgets#12"},"part":"comment","id":"IC_1","author":"ann","url":"https://example.com/1"}}"#;
const PART: &str =
    r#"{"type":"part","kind":"group","id":"B","text":"Retry?","cut":true,"lost":false}"#;
const NOTE: &str = r#"{"type":"part","kind":"group","id":"B","text":"Retry?","cut":true,"lost":false,"note":{"file":null,"start":12,"end":30,"hash":"0123456789abcdef","before":"a","after":"","once":true,"between":false,"alone":true,"relabelled":false}}"#;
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
        whole: false,
        of: None,
    })
}

fn passage_of(part: TextPart, id: Option<&str>, author: Option<&str>, url: Option<&str>) -> Anchor {
    let Anchor::Passage(passage) = passage() else {
        unreachable!();
    };
    Anchor::Passage(PassageAnchor {
        file: None,
        of: Some(ItemText {
            subject: Subject {
                id: "0123456789abcdef".into(),
                label: "acme/widgets#12".into(),
                worktree: None,
            },
            part,
            id: id.map(Into::into),
            author: author.map(Into::into),
            url: url.map(Into::into),
        }),
        ..passage
    })
}

fn part() -> Anchor {
    Anchor::Part(PartAnchor {
        kind: PartKind::Group,
        id: "B".into(),
        text: "Retry?".into(),
        cut: true,
        lost: false,
        note: None,
    })
}

fn part_of_note() -> Anchor {
    let Anchor::Part(part) = part() else {
        unreachable!();
    };
    Anchor::Part(PartAnchor {
        note: Some(NoteBlock {
            file: None,
            start: 12,
            end: 30,
            hash: "0123456789abcdef".into(),
            before: "a".into(),
            after: String::new(),
            once: true,
            between: false,
            alone: true,
            relabelled: false,
        }),
        ..part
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
    let named = r#""part":"comment","id":"IC_1","author":"ann","url":"https://example.com/1""#;
    let unnamed = |part: &str| {
        let bare = format!(r#""part":"{part}","id":null,"author":null,"url":null"#);
        TEXT.replace(named, &bare)
    };
    let (description, review) = (unnamed("description"), unnamed("review"));
    for (json, anchor) in [
        (
            TEXT,
            passage_of(
                TextPart::Comment,
                Some("IC_1"),
                Some("ann"),
                Some("https://example.com/1"),
            ),
        ),
        (
            description.as_str(),
            passage_of(TextPart::Description, None, None, None),
        ),
        (
            review.as_str(),
            passage_of(TextPart::Review, None, None, None),
        ),
        (PASSAGE, passage()),
        (own.as_str(), of_panel),
        (PART, part()),
        (NOTE, part_of_note()),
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
            TEXT,
            vec![
                (
                    r#""subject":{"id":"0123456789abcdef","label":"acme/widgets#12"},"#,
                    "subject",
                ),
                (r#""part":"comment","#, "part"),
                (r#""id":"IC_1","#, "id"),
                (r#""author":"ann","#, "author"),
                (r#","url":"https://example.com/1""#, "url"),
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
        (
            NOTE,
            vec![
                (r#""file":null,"#, "file"),
                (r#""start":12,"#, "start"),
                (r#""end":30,"#, "end"),
                (r#""hash":"0123456789abcdef","#, "hash"),
                (r#""before":"a","#, "before"),
                (r#""after":"","#, "after"),
                (r#""once":true,"#, "once"),
                (r#""between":false,"#, "between"),
                (r#""alone":true,"#, "alone"),
                (r#","relabelled":false"#, "relabelled"),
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
fn a_passage_says_when_it_was_whole_blocks() {
    let Anchor::Passage(passage) = passage() else {
        unreachable!();
    };
    let whole = Anchor::Passage(PassageAnchor {
        whole: true,
        ..passage
    });
    let json = PASSAGE.replace(r#""lost":false"#, r#""lost":false,"whole":true"#);
    assert_eq!(serde_json::to_string(&whole).unwrap(), json);
    assert_eq!(serde_json::from_str::<Anchor>(&json).unwrap(), whole);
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

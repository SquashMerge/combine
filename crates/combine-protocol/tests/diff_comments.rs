//! Comments on lines of a diff (#382): `save_panel_draft`, the two thread actions on drafts, the
//! drafts and anchors of a pushed thread and the subject of a result.

mod common;

use combine_protocol::*;
use common::{client_detail, control_frame, daemon_detail, decode_client, decode_daemon};

const ANCHOR: &str = r#"{"type":"diff","path":"src/retry.ts","side":"new","section":0,"start":12,"end":14,"blob":"1a2b3c4","lines":[{"text":"  return wait;","changed":true,"cut":false}],"subject":{"id":"0123456789abcdef","label":"acme/widgets#12"},"lost":false}"#;
const NEW: &str = r#"{"type":"save_panel_draft","request":7,"space":"/work","panel":"diff","id":null,"anchor":ANCHOR,"text":"Why?","key":"0123456789abcdef0123456789abcdef"}"#;
const EDIT: &str = r#"{"type":"save_panel_draft","request":8,"space":"/work","panel":"diff","id":41,"anchor":null,"text":"Why so?","key":null}"#;
const SEND: &str = r#"{"type":"panel_thread_action","request":9,"space":"/work","panel":"diff","action":{"type":"send_drafts","drafts":[{"id":41,"place":{"type":"at","start":20,"end":22,"section":1,"blob":null}},{"id":42,"place":{"type":"lost"}},{"id":43,"place":{"type":"unchecked"}},{"id":44,"place":{"type":"relabelled","start":5,"end":9}}],"terminal":null}}"#;
const REMOVE: &str = r#"{"type":"panel_thread_action","request":10,"space":"/work","panel":"diff","action":{"type":"remove","id":41}}"#;
const THREAD: &str = r#"{"type":"panel_thread","space":"/work","panel":"diff","thread":{"agent":null,"hold":"no_agent","requests":[{"id":40,"origin":"user","reached":false,"phase":"open","progress":null,"messages":[],"created_ms":1,"updated_ms":2,"anchor":ANCHOR}],"other_app":null,"drafts":[{"id":41,"text":"Why?","anchor":ANCHOR,"created_ms":3,"updated_ms":4}]}}"#;
const SUBJECT: &str = r#"{"result_id":7,"generation":3,"descriptor_hash":"d","record_type":"combine/diff@1","bytes":1,"records":1,"errors":0,"records_capped":false,"as_of_ms":1,"finished_ms":2,"mark":"current","subject":{"id":"0123456789abcdef","label":""}}"#;

fn anchored(json: &str) -> String {
    json.replace("ANCHOR", ANCHOR)
}

fn on_lines() -> DiffAnchor {
    DiffAnchor {
        path: "src/retry.ts".into(),
        side: DiffSide::New,
        section: 0,
        start: 12,
        end: 14,
        blob: Some("1a2b3c4".into()),
        lines: vec![QuotedLine {
            text: "  return wait;".into(),
            changed: true,
            cut: false,
        }],
        subject: Some(Subject {
            id: "0123456789abcdef".into(),
            label: "acme/widgets#12".into(),
            worktree: None,
        }),
        lost: false,
        about: None,
    }
}

fn anchor() -> Anchor {
    Anchor::Diff(on_lines())
}

fn save(request: u64, id: Option<u64>, anchor: Option<Anchor>, text: &str) -> ClientMessage {
    ClientMessage::SavePanelDraft(SavePanelDraft {
        request: RequestId(request),
        space: "/work".into(),
        panel: "diff".into(),
        id,
        anchor: anchor.map(Box::new),
        text: text.into(),
        key: id
            .is_none()
            .then(|| "0123456789abcdef0123456789abcdef".into()),
    })
}

fn action(request: u64, action: ThreadAction) -> ClientMessage {
    ClientMessage::PanelThreadAction(PanelThreadAction {
        request: RequestId(request),
        space: "/work".into(),
        panel: "diff".into(),
        action,
    })
}

#[test]
fn drafts_cross_the_wire_as_their_json() {
    let sent = ThreadAction::SendDrafts {
        drafts: vec![
            DraftSend {
                id: 41,
                place: DraftPlace::At {
                    start: 20,
                    end: 22,
                    section: 1,
                    blob: None,
                },
            },
            DraftSend {
                id: 42,
                place: DraftPlace::Lost,
            },
            DraftSend {
                id: 43,
                place: DraftPlace::Unchecked,
            },
            DraftSend {
                id: 44,
                place: DraftPlace::Relabelled { start: 5, end: 9 },
            },
        ],
        terminal: None,
    };
    let cases = [
        (
            anchored(NEW),
            save(7, None, Some(anchor()), "Why?"),
            "save_panel_draft",
        ),
        (
            EDIT.to_owned(),
            save(8, Some(41), None, "Why so?"),
            "save_panel_draft",
        ),
        (SEND.to_owned(), action(9, sent), "panel_thread_action"),
        (
            REMOVE.to_owned(),
            action(10, ThreadAction::Remove { id: 41 }),
            "panel_thread_action",
        ),
    ];
    for (json, message, name) in cases {
        assert_eq!(message.type_name(), name);
        let frame = message.encode().expect("encode");
        assert_eq!(frame, control_frame(&json), "{json}");
        assert_eq!(decode_client(&json).expect("decode"), message);
    }
}

#[test]
fn a_thread_pushes_its_drafts_and_anchors() {
    let json = anchored(THREAD);
    let message = DaemonMessage::PanelThread(PanelThreadPush {
        space: "/work".into(),
        panel: "diff".into(),
        thread: Some(PanelThread {
            agent: None,
            hold: Some(ThreadHold::NoAgent),
            other_app: None,
            requests: vec![ThreadRequest {
                id: 40,
                origin: ThreadOrigin::User,
                reached: false,
                phase: ThreadPhase::Open,
                progress: None,
                messages: Vec::new(),
                created_ms: 1,
                updated_ms: 2,
                anchor: Some(anchor()),
            }],
            drafts: vec![ThreadDraft {
                id: 41,
                text: "Why?".into(),
                anchor: anchor(),
                created_ms: 3,
                updated_ms: 4,
            }],
        }),
    });
    assert_eq!(message.type_name(), "panel_thread");
    let frame = message.encode().expect("encode");
    assert_eq!(frame, control_frame(&json));
    assert_eq!(decode_daemon(&json).expect("decode"), message);
}

#[test]
fn a_result_announces_its_subject_only_when_it_has_one() {
    let announced: ResultAnnouncement = serde_json::from_str(SUBJECT).expect("parse");
    assert_eq!(
        announced.subject,
        Some(Box::new(Subject {
            id: "0123456789abcdef".into(),
            label: String::new(),
            worktree: None,
        }))
    );
    assert_eq!(serde_json::to_string(&announced).expect("encode"), SUBJECT);
    let without = ResultAnnouncement {
        subject: None,
        ..announced
    };
    assert!(!serde_json::to_string(&without)
        .expect("encode")
        .contains("subject"));
}

#[test]
fn a_comment_can_carry_the_review_thread_it_is_about() {
    const ABOUT: &str =
        r#","about":{"url":null,"said":[{"author":"ann","text":"Why?","cut":false}],"left":3}"#;
    let about = Anchor::Diff(DiffAnchor {
        about: Some(AboutThread {
            url: None,
            said: vec![Said {
                author: "ann".into(),
                text: "Why?".into(),
                cut: false,
            }],
            left: 3,
        }),
        ..on_lines()
    });
    let json = ANCHOR.replace(r#""lost":false"#, &format!(r#""lost":false{ABOUT}"#));
    assert_eq!(serde_json::to_string(&about).expect("encode"), json);
    assert_eq!(serde_json::from_str::<Anchor>(&json).expect("parse"), about);
    let frame = NEW.replace("ANCHOR", &json);
    assert_eq!(
        decode_client(&frame).expect("decode"),
        save(7, None, Some(about), "Why?")
    );
    for (field, name) in [
        (r#""url":null,"#, "url"),
        (r#""cut":false"#, "cut"),
        (r#","left":3"#, "left"),
    ] {
        let part = ABOUT
            .replace(field, "")
            .replace(r#""Why?",}"#, r#""Why?"}"#);
        let bad = frame.replace(ABOUT, &part);
        assert!(
            client_detail(&bad).contains(&format!("missing field `{name}`")),
            "{name}"
        );
    }
}

#[test]
fn a_draft_names_every_field_and_a_known_anchor() {
    let missing = [r#""id":null,"#, r#""anchor":ANCHOR,"#];
    for field in missing {
        let json = anchored(&NEW.replace(field, ""));
        assert!(client_detail(&json).contains("missing field"), "{field}");
    }
    let figure = anchored(NEW).replace(r#"{"type":"diff""#, r#"{"type":"figure""#);
    assert!(client_detail(&figure).contains("unknown variant"));
    let pushed = anchored(THREAD).replace(r#","drafts":["#, r#","other":["#);
    assert!(daemon_detail(&pushed).contains("missing field `drafts`"));
}

//! Protocol 28: what an agent does with a web page through an app (#458). The daemon's asks, the
//! app's answers, and their parts in frame kind 8.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon};

fn client(json: &str, message: ClientMessage) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_client(json).unwrap(), message);
}

fn daemon(json: &str, message: DaemonMessage) {
    assert_eq!(message.encode().unwrap(), control_frame(json));
    assert_eq!(decode_daemon(json).unwrap(), message);
}

#[test]
fn the_daemons_asks_round_trip() {
    daemon(
        r#"{"type":"drive_page","run":3,"agent":9,"agent_name":"builder","space":"/work","page":{"type":"panel","panel":"map","version":"v","key":"k","hosts":["api.example.com"]},"what":{"type":"check","width":420,"height":800,"scheme":"dark"}}"#,
        DaemonMessage::DrivePage(Box::new(DrivePage {
            run: 3,
            agent: 9,
            agent_name: "builder".to_owned(),
            terminal: None,
            space: "/work".to_owned(),
            page: DrivenPage::Panel {
                panel: "map".to_owned(),
                version: "v".to_owned(),
                key: "k".to_owned(),
                edition: None,
                hosts: vec!["api.example.com".to_owned()],
            },
            what: PageTask::Check {
                width: 420,
                height: 800,
                scheme: PageScheme::Dark,
            },
        })),
    );
    daemon(
        r#"{"type":"stop_page_drive","run":3}"#,
        DaemonMessage::StopPageDrive(StopPageDrive { run: 3 }),
    );
    daemon(
        r#"{"type":"page_agent_gone","agent":9}"#,
        DaemonMessage::PageAgentGone(PageAgentGone { agent: 9 }),
    );
    let arrived = DaemonMessage::PagePartArrived(PagePartArrived { run: 3, bytes: 5 });
    assert_eq!(arrived.type_name(), "page_part_arrived");
    daemon(r#"{"type":"page_part_arrived","run":3,"bytes":5}"#, arrived);
}

#[test]
fn the_apps_answers_round_trip() {
    client(r#"{"type":"app_used"}"#, ClientMessage::AppUsed(AppUsed {}));
    let driven = |outcome| ClientMessage::PageDriven(PageDriven { run: 3, outcome });
    for (word, why) in [
        ("not_supported", PageRefusal::NotSupported),
        ("not_approved", PageRefusal::NotApproved),
        ("busy", PageRefusal::Busy),
        ("ended", PageRefusal::Ended),
        ("no_copy", PageRefusal::NoCopy),
        ("not_shown", PageRefusal::NotShown),
        ("user_has_port", PageRefusal::UserHasPort),
        ("user_took_over", PageRefusal::UserTookOver),
    ] {
        client(
            &format!(
                r#"{{"type":"page_driven","run":3,"outcome":{{"type":"refused","why":"{word}"}}}}"#
            ),
            driven(PageOutcome::Refused { why }),
        );
    }
    let done = |report| {
        driven(PageOutcome::Done {
            report: Box::new(report),
        })
    };
    client(
        r#"{"type":"page_driven","run":3,"outcome":{"type":"done","report":{"loaded":false}}}"#,
        done(PageReport::default()),
    );
    client(
        r#"{"type":"page_driven","run":3,"outcome":{"type":"done","report":{"version":"v","loaded":true,"problem":"p","title":"t","console":[{"level":"error","text":"x","source":"app.js","line":4},{"level":"log","text":"y"}],"console_more":2,"words":7,"picture":{"width":1000,"height":700,"bytes":5}}}}"#,
        done(PageReport {
            version: "v".to_owned(),
            loaded: true,
            problem: Some("p".to_owned()),
            title: Some("t".to_owned()),
            console: vec![
                PageLine {
                    level: "error".to_owned(),
                    text: "x".to_owned(),
                    source: Some("app.js".to_owned()),
                    line: Some(4),
                },
                PageLine {
                    level: "log".to_owned(),
                    text: "y".to_owned(),
                    source: None,
                    line: None,
                },
            ],
            console_more: 2,
            words: 7,
            picture: Some(PagePicture {
                width: 1000,
                height: 700,
                bytes: 5,
            }),
            ..PageReport::default()
        }),
    );
}

#[test]
fn steps_and_what_they_found_round_trip() {
    let task = |json: &str, what: PageTask| {
        assert_eq!(serde_json::to_string(&what).unwrap(), json);
        assert_eq!(serde_json::from_str::<PageTask>(json).unwrap(), what);
    };
    let target = PageTarget::Shown;
    task(
        r#"{"type":"read","target":"shown","visible":false,"text":true}"#,
        PageTask::Read {
            target,
            visible: false,
            text: true,
        },
    );
    task(
        r#"{"type":"act","target":"test","steps":[{"type":"click","at":{"control":3}},{"type":"type","text":"Ada","at":{"text":"Name"},"clear":true},{"type":"key","key":"Enter"},{"type":"scroll","dx":0,"dy":-40,"at":{"x":5,"y":6}},{"type":"choose","at":{"control":4},"value":"b"},{"type":"wait","ms":5,"text":null}]}"#,
        PageTask::Act {
            target: PageTarget::Test,
            steps: vec![
                PageStep::Click {
                    at: PageAt::Control { control: 3 },
                },
                PageStep::Type {
                    text: "Ada".to_owned(),
                    at: Some(PageAt::Text {
                        text: "Name".to_owned(),
                    }),
                    clear: true,
                },
                PageStep::Key {
                    key: "Enter".to_owned(),
                },
                PageStep::Scroll {
                    dx: 0,
                    dy: -40,
                    at: Some(PageAt::Point { x: 5, y: 6 }),
                },
                PageStep::Choose {
                    at: PageAt::Control { control: 4 },
                    value: "b".to_owned(),
                },
                PageStep::Wait {
                    ms: Some(5),
                    text: None,
                },
            ],
        },
    );
    let report = PageReport {
        loaded: true,
        view: Some(PageView {
            text: "Hi".to_owned(),
            controls: vec![PageControl {
                control: 1,
                kind: "button".to_owned(),
                name: "Go".to_owned(),
                value: None,
                disabled: true,
                x: 1,
                y: -2,
                width: 3,
                height: 4,
            }],
            width: 400,
            height: 300,
            scroll_height: 900,
            ..PageView::default()
        }),
        steps_done: Some(1),
        ended: Some(PageEnd::UserTookOver),
        ..PageReport::default()
    };
    let json = r#"{"loaded":true,"view":{"text":"Hi","controls":[{"control":1,"kind":"button","name":"Go","disabled":true,"x":1,"y":-2,"width":3,"height":4}],"width":400,"height":300,"scroll_y":0,"scroll_height":900},"steps_done":1,"ended":"user_took_over"}"#;
    assert_eq!(serde_json::to_string(&report).unwrap(), json);
    assert_eq!(serde_json::from_str::<PageReport>(json).unwrap(), report);
}

#[test]
fn an_apps_page_round_trips() {
    let ask = |page, what| {
        DaemonMessage::DrivePage(Box::new(DrivePage {
            run: 3,
            agent: 9,
            agent_name: "builder".to_owned(),
            terminal: None,
            space: "/work".to_owned(),
            page,
            what,
        }))
    };
    let app = |ports: &[u16], path: Option<&str>| DrivenPage::App {
        url: "http://localhost:3000/".to_owned(),
        ports: ports.to_vec(),
        path: path.map(str::to_owned),
    };
    let check = PageTask::Check {
        width: 420,
        height: 800,
        scheme: PageScheme::Dark,
    };
    daemon(
        r#"{"type":"drive_page","run":3,"agent":9,"agent_name":"builder","space":"/work","page":{"type":"app","url":"http://localhost:3000/","ports":[4000],"path":"/tasks"},"what":{"type":"check","width":420,"height":800,"scheme":"dark"}}"#,
        ask(app(&[4000], Some("/tasks")), check),
    );
    let go = PageTask::Act {
        target: PageTarget::Test,
        steps: vec![PageStep::Go {
            path: "/done".to_owned(),
        }],
    };
    daemon(
        r#"{"type":"drive_page","run":3,"agent":9,"agent_name":"builder","space":"/work","page":{"type":"app","url":"http://localhost:3000/"},"what":{"type":"act","target":"test","steps":[{"type":"go","path":"/done"}]}}"#,
        ask(app(&[], None), go),
    );
    let report = PageReport {
        loaded: true,
        address: Some("http://localhost:3000/done".to_owned()),
        ..PageReport::default()
    };
    client(
        r#"{"type":"page_driven","run":3,"outcome":{"type":"done","report":{"loaded":true,"address":"http://localhost:3000/done"}}}"#,
        ClientMessage::PageDriven(PageDriven {
            run: 3,
            outcome: PageOutcome::Done {
                report: Box::new(report),
            },
        }),
    );
}

/// The limits count bytes of text, and a control character is six in JSON.
#[test]
fn what_a_page_says_goes_before_the_report_and_is_cut_to_its_limit() {
    let hostile = |bytes: usize| "\u{1}".repeat(bytes);
    let line = PageLine {
        level: "log".to_owned(),
        text: hostile(PAGE_LINE_MAX_BYTES),
        source: None,
        line: None,
    };
    let control = PageControl {
        control: 1,
        kind: hostile(PAGE_CONTROL_MAX_BYTES),
        name: hostile(PAGE_CONTROL_MAX_BYTES),
        value: Some(hostile(PAGE_CONTROL_MAX_BYTES)),
        disabled: false,
        x: 0,
        y: 0,
        width: 1,
        height: 1,
    };
    let mut report = PageReport {
        loaded: true,
        steps_done: Some(3),
        console: vec![line; PAGE_LINES_MAX],
        view: Some(PageView {
            text: hostile(PAGE_TEXT_MAX_BYTES),
            controls: vec![control; PAGE_CONTROLS_MAX],
            ..PageView::default()
        }),
        ..PageReport::default()
    };
    let words = report.take_words();
    assert!(words.len() <= PAGE_WORDS_MAX && words.len() > PAGE_WORDS_MAX / 4);
    // Nothing of the page is left in what goes last.
    let left = PageReport {
        loaded: true,
        steps_done: Some(3),
        words: words.len() as u64,
        ..PageReport::default()
    };
    assert_eq!(report, left);
    assert!(!report.put_words(&words[1..]));
    assert!(report.put_words(&words));
    assert_eq!(report.words, 0);
    // Something of each is left, and what isn't is counted.
    let view = report.view.as_ref().unwrap();
    assert_eq!(report.steps_done, Some(3));
    assert!(!report.console.is_empty() && !view.controls.is_empty() && !view.text.is_empty());
    assert_eq!(
        report.console.len() as u64 + report.console_more,
        PAGE_LINES_MAX as u64
    );
    assert_eq!(
        view.controls.len() as u64 + view.controls_more,
        PAGE_CONTROLS_MAX as u64
    );
    let mut short = PageReport::default();
    assert!(short.take_words().is_empty());
    assert_eq!(short, PageReport::default());
    assert!(!short.shorten());
}

#[test]
fn a_part_travels_as_kind_eight_from_the_app_only() {
    let message = ClientMessage::PagePart(PagePart {
        run: 0x0102,
        bytes: vec![0xff, 0xd8, 0],
    });
    let mut wire = vec![0, 0, 0, 12, 8];
    wire.extend_from_slice(&0x0102u64.to_be_bytes());
    wire.extend_from_slice(&[0xff, 0xd8, 0]);
    assert_eq!(message.encode().unwrap(), wire);
    assert_eq!(ClientMessage::decode(&wire).unwrap(), (message, wire.len()));
    assert_eq!(
        DaemonMessage::decode(&wire),
        Err(DecodeError::UnknownKind { kind: 8 })
    );
}

#[test]
fn a_part_of_an_answer_is_at_most_12_kib() {
    let part = |bytes: usize| {
        let bytes = vec![0; bytes];
        let part = PagePart { run: 1, bytes };
        ClientMessage::PagePart(part).encode().unwrap()
    };
    assert!(ClientMessage::decode(&part(PAGE_PART_MAX)).is_ok());
    assert!(matches!(
        ClientMessage::decode(&part(PAGE_PART_MAX + 1)),
        Err(DecodeError::FrameTooLarge { .. })
    ));
}

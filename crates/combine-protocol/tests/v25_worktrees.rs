//! Protocol 25: the worktrees a local changes panel can show, how many files differ in each, and
//! the choice of one (#526).

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client};

fn s(text: &str) -> String {
    text.to_owned()
}

fn decode_daemon(json: &str) -> Result<DaemonMessage, DecodeError> {
    DaemonMessage::decode(&control_frame(json)).map(|(message, _)| message)
}

#[test]
fn the_requests_round_trip() {
    let path = "/work/app-fix";
    for (name, message, json) in [
        (
            "list_worktrees",
            ClientMessage::ListWorktrees(ListWorktrees {
                request: RequestId(1),
                space: s("/work/app"),
            }),
            r#"{"type":"list_worktrees","request":1,"space":"/work/app"}"#,
        ),
        (
            "count_worktree",
            ClientMessage::CountWorktree(CountWorktree {
                request: RequestId(2),
                space: s("/work/app"),
                panel: s("changes"),
                path: Some(s(path)),
                files: true,
            }),
            r#"{"type":"count_worktree","request":2,"space":"/work/app","panel":"changes","path":"/work/app-fix","files":true}"#,
        ),
        (
            "count_worktree",
            ClientMessage::CountWorktree(CountWorktree {
                request: RequestId(3),
                space: s("/work/app"),
                panel: s("changes"),
                path: None,
                files: false,
            }),
            r#"{"type":"count_worktree","request":3,"space":"/work/app","panel":"changes","path":null,"files":false}"#,
        ),
        (
            "choose_worktree",
            ClientMessage::ChooseWorktree(ChooseWorktree {
                request: RequestId(4),
                space: s("/work/app"),
                panel: s("changes"),
                path: Some(s(path)),
            }),
            r#"{"type":"choose_worktree","request":4,"space":"/work/app","panel":"changes","path":"/work/app-fix"}"#,
        ),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
        assert_eq!(message.type_name(), name);
    }
}

#[test]
fn a_request_must_say_which_folder_it_means() {
    for json in [
        r#"{"type":"count_worktree","request":2,"space":"/w","panel":"c"}"#,
        r#"{"type":"choose_worktree","request":2,"space":"/w","panel":"c"}"#,
        r#"{"type":"choose_worktree","request":2,"space":"/w","panel":"c","path":7}"#,
        r#"{"type":"list_worktrees","request":2}"#,
    ] {
        assert!(
            matches!(decode_client(json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
}

#[test]
fn the_answers_round_trip() {
    let problem = (s("changes_failed"), s("Git took too long."));
    for (name, message, json) in [
        (
            "worktrees",
            DaemonMessage::Worktrees(Worktrees {
                request: RequestId(1),
                result: WorktreesResult::List {
                    worktrees: vec![
                        Worktree {
                            path: s("/work/app"),
                            branch: Some(s("main")),
                            commit: Some("1".repeat(40)),
                            changed_ms: Some(5),
                            locked: false,
                            own: true,
                        },
                        Worktree {
                            path: s("/tmp/x"),
                            branch: None,
                            commit: None,
                            changed_ms: None,
                            locked: true,
                            own: false,
                        },
                    ],
                    left_out: 2,
                },
            }),
            r#"{"type":"worktrees","request":1,"result":{"type":"list","worktrees":[{"path":"/work/app","branch":"main","commit":"1111111111111111111111111111111111111111","changed_ms":5,"locked":false,"own":true},{"path":"/tmp/x","branch":null,"commit":null,"changed_ms":null,"locked":true,"own":false}],"left_out":2}}"#,
        ),
        (
            "worktrees",
            DaemonMessage::Worktrees(Worktrees {
                request: RequestId(1),
                result: WorktreesResult::Problem {
                    code: problem.0.clone(),
                    message: problem.1.clone(),
                },
            }),
            r#"{"type":"worktrees","request":1,"result":{"type":"problem","code":"changes_failed","message":"Git took too long."}}"#,
        ),
        (
            "worktree_count",
            DaemonMessage::WorktreeCount(WorktreeCount {
                request: RequestId(2),
                result: WorktreeCountResult::Count {
                    files: Some(12),
                    changed_ms: Some(9),
                },
            }),
            r#"{"type":"worktree_count","request":2,"result":{"type":"count","files":12,"changed_ms":9}}"#,
        ),
        (
            "worktree_count",
            DaemonMessage::WorktreeCount(WorktreeCount {
                request: RequestId(2),
                result: WorktreeCountResult::Count {
                    files: None,
                    changed_ms: Some(9),
                },
            }),
            r#"{"type":"worktree_count","request":2,"result":{"type":"count","files":null,"changed_ms":9}}"#,
        ),
        (
            "worktree_count",
            DaemonMessage::WorktreeCount(WorktreeCount {
                request: RequestId(2),
                result: WorktreeCountResult::Stopped,
            }),
            r#"{"type":"worktree_count","request":2,"result":{"type":"stopped"}}"#,
        ),
        (
            "worktree_chosen",
            DaemonMessage::WorktreeChosen(WorktreeChosen {
                request: RequestId(4),
                result: WorktreeChosenResult::Chosen,
            }),
            r#"{"type":"worktree_chosen","request":4,"result":{"type":"chosen"}}"#,
        ),
        (
            "worktree_chosen",
            DaemonMessage::WorktreeChosen(WorktreeChosen {
                request: RequestId(4),
                result: WorktreeChosenResult::Problem {
                    code: problem.0,
                    message: problem.1,
                },
            }),
            r#"{"type":"worktree_chosen","request":4,"result":{"type":"problem","code":"changes_failed","message":"Git took too long."}}"#,
        ),
    ] {
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_daemon(json).unwrap(), message);
        assert_eq!(message.type_name(), name);
    }
}

#[test]
fn an_answer_without_its_parts_is_malformed() {
    for json in [
        r#"{"type":"worktrees","request":1,"result":{"type":"list","worktrees":[]}}"#,
        r#"{"type":"worktrees","request":1,"result":{"type":"other"}}"#,
        r#"{"type":"worktree_count","request":1,"result":{"type":"count"}}"#,
        r#"{"type":"worktree_chosen","request":1,"result":{"type":"problem","code":"a"}}"#,
    ] {
        assert!(
            matches!(decode_daemon(json), Err(DecodeError::BadJson { .. })),
            "{json}"
        );
    }
}

#[test]
fn a_request_names_a_worktree_only_when_it_has_one() {
    let mut send = SendPanelRequest {
        request: RequestId(7),
        space: s("/work"),
        panel: s("changes"),
        text: s("why?"),
        terminal: None,
        reply_to: None,
        key: None,
        worktree: None,
    };
    let plain = r#"{"type":"send_panel_request","request":7,"space":"/work","panel":"changes","text":"why?","terminal":null,"reply_to":null,"key":null}"#;
    let named = plain.replace(r#""key":null"#, r#""key":null,"worktree":"/w""#);
    for (json, worktree) in [(plain, None), (named.as_str(), Some(s("/w")))] {
        send.worktree = worktree;
        let message = ClientMessage::SendPanelRequest(send.clone());
        assert_eq!(message.encode().unwrap(), control_frame(json));
        assert_eq!(decode_client(json).unwrap(), message);
    }
}

#[test]
fn a_subject_names_a_worktree_only_when_it_has_one() {
    let mut subject = Subject {
        id: s("0123456789abcdef"),
        label: s("local changes"),
        worktree: None,
    };
    let plain = r#"{"id":"0123456789abcdef","label":"local changes"}"#;
    assert_eq!(serde_json::to_string(&subject).unwrap(), plain);
    assert_eq!(serde_json::from_str::<Subject>(plain).unwrap(), subject);
    subject.worktree = Some(s("/w"));
    let named = r#"{"id":"0123456789abcdef","label":"local changes","worktree":"/w"}"#;
    assert_eq!(serde_json::to_string(&subject).unwrap(), named);
    assert_eq!(serde_json::from_str::<Subject>(named).unwrap(), subject);
}

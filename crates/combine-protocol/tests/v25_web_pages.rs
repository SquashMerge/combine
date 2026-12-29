//! Protocol 25: web pages (#458). A panel's `page`, the files of a version, the parts of a file in
//! frame kind 6, the user's decisions, and the change notice.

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
fn the_requests_round_trip() {
    let (request, space, panel) = (RequestId(6), "/work".to_owned(), "p".to_owned());
    let version = "ab".repeat(32);
    let at = format!(r#""request":6,"space":"/work","panel":"p","version":"{version}""#);
    client(
        &format!(r#"{{"type":"page_version",{at}}}"#),
        ClientMessage::PageVersion(PageVersion {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: version.clone(),
        }),
    );
    client(
        &format!(r#"{{"type":"read_page_file",{at},"path":"js/app.js"}}"#),
        ClientMessage::ReadPageFile(ReadPageFile {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: version.clone(),
            path: "js/app.js".to_owned(),
        }),
    );
    client(
        &format!(r#"{{"type":"approve_page",{at}}}"#),
        ClientMessage::ApprovePage(ApprovePage {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: version.clone(),
        }),
    );
    client(
        &format!(r#"{{"type":"allow_page_changes",{at}}}"#),
        ClientMessage::AllowPageChanges(AllowPageChanges {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version,
        }),
    );
    client(
        r#"{"type":"revoke_page","request":6,"space":"/work","panel":"p"}"#,
        ClientMessage::RevokePage(RevokePage {
            request,
            space,
            panel,
        }),
    );
    // A click without the version it showed is no click.
    let bare = r#"{"type":"approve_page","request":6,"space":"/work","panel":"p"}"#;
    assert!(decode_client(bare).is_err());
}

#[test]
fn the_answers_and_the_notice_round_trip() {
    let (request, space, panel) = (RequestId(6), "/work".to_owned(), "p".to_owned());
    daemon(
        r#"{"type":"page_files","request":6,"space":"/work","panel":"p","version":"v","key":"k","hosts":["*"],"files":[{"path":"index.html","size":3,"hash":"h"}]}"#,
        DaemonMessage::PageFiles(PageFiles {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: "v".to_owned(),
            key: "k".to_owned(),
            edition: None,
            hosts: vec!["*".to_owned()],
            files: vec![PageFileInfo {
                path: "index.html".to_owned(),
                size: 3,
                hash: "h".to_owned(),
            }],
        }),
    );
    daemon(
        r#"{"type":"page_problem","request":6,"space":"/work","panel":"p","version":"v","key":"k"}"#,
        DaemonMessage::PageProblem(PageProblem {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: "v".to_owned(),
            key: "k".to_owned(),
        }),
    );
    let bare = r#"{"type":"page_problem","request":6,"space":"/work","panel":"p","version":"v"}"#;
    assert!(decode_daemon(bare).is_err(), "key is always there");
    daemon(
        r#"{"type":"page_approved","request":6,"space":"/work","panel":"p","version":"v","changes":true}"#,
        DaemonMessage::PageApproved(PageApproved {
            request,
            space: space.clone(),
            panel: panel.clone(),
            version: "v".to_owned(),
            changes: true,
        }),
    );
    daemon(
        r#"{"type":"page_revoked","request":6,"space":"/work","panel":"p"}"#,
        DaemonMessage::PageRevoked(PageRevoked {
            request,
            space: space.clone(),
            panel: panel.clone(),
        }),
    );
    daemon(
        r#"{"type":"page_changed","space":"/work","panel":"p","version":null,"allowed":false}"#,
        DaemonMessage::PageChanged(PageChanged {
            space: space.clone(),
            panel: panel.clone(),
            version: None,
            allowed: false,
            key: None,
            edition: None,
            problem: false,
        }),
    );
    daemon(
        r#"{"type":"page_changed","space":"/work","panel":"p","version":"v","allowed":true,"key":"k"}"#,
        DaemonMessage::PageChanged(PageChanged {
            space,
            panel,
            version: Some("v".to_owned()),
            allowed: true,
            key: Some("k".to_owned()),
            edition: None,
            problem: false,
        }),
    );
    let bare = r#"{"type":"page_changed","space":"/work","panel":"p","allowed":false}"#;
    assert!(decode_daemon(bare).is_err(), "version is always there");
}

#[test]
fn a_part_of_a_file_is_a_binary_frame_under_the_cap() {
    let part = DaemonMessage::PageData(PageData {
        request: RequestId(6),
        offset: 2,
        size: 5,
        bytes: b"abc".to_vec(),
    });
    let mut frame = vec![0, 0, 0, 28, 6];
    for word in [6u64, 2, 5] {
        frame.extend(word.to_be_bytes());
    }
    frame.extend(b"abc");
    assert_eq!(part.encode().unwrap(), frame);
    assert_eq!(DaemonMessage::decode(&frame).unwrap(), (part, 32));

    let of = |len: usize| {
        DaemonMessage::PageData(PageData {
            request: RequestId(6),
            offset: 0,
            size: len as u64,
            bytes: vec![0; len],
        })
    };
    assert_eq!(
        of(MAX_PAGE_CHUNK).encode().unwrap().len(),
        4 + MAX_FRAME_LEN as usize
    );
    assert!(matches!(
        of(MAX_PAGE_CHUNK + 1).encode(),
        Err(EncodeError::FrameTooLarge { .. })
    ));

    let mut short = vec![0, 0, 0, 24, 6];
    short.extend([0; 23]);
    assert!(matches!(
        DaemonMessage::decode(&short),
        Err(DecodeError::ShortPayload { kind: 6, .. })
    ));
}

#[test]
fn a_panels_page_says_what_waits_and_omits_what_is_empty() {
    let mut page = PageSummary {
        version: None,
        hosts: Vec::new(),
        files: 0,
        bytes: 0,
        made_here: false,
        ask: None,
        new_hosts: Vec::new(),
        changed: Vec::new(),
        changed_more: 0,
        problem: None,
        key: None,
        plugin: None,
    };
    let small = r#"{"version":null,"hosts":[],"files":0,"bytes":0,"made_here":false}"#;
    assert_eq!(serde_json::to_string(&page).unwrap(), small);
    assert_eq!(serde_json::from_str::<PageSummary>(small).unwrap(), page);

    page.version = Some("v".to_owned());
    page.hosts = vec!["a.example".to_owned()];
    page.ask = Some(PageAskReason::Sites);
    page.new_hosts = page.hosts.clone();
    page.changed = vec!["index.html".to_owned()];
    page.changed_more = 2;
    page.problem = Some("why".to_owned());
    page.key = Some("k".to_owned());
    let full = r#"{"version":"v","hosts":["a.example"],"files":0,"bytes":0,"made_here":false,"ask":"sites","new_hosts":["a.example"],"changed":["index.html"],"changed_more":2,"problem":"why","key":"k"}"#;
    assert_eq!(serde_json::to_string(&page).unwrap(), full);
    assert_eq!(serde_json::from_str::<PageSummary>(full).unwrap(), page);
}

#[test]
fn the_new_codes_and_the_renderer_have_their_names() {
    let name = |value| serde_json::to_string(&value).unwrap();
    assert_eq!(name(ErrorCode::VersionChanged), r#""version_changed""#);
    assert_eq!(name(ErrorCode::NotApproved), r#""not_approved""#);
    assert_eq!(name(ErrorCode::PageProblem), r#""page_problem""#);
    assert_eq!(serde_json::to_string(&Renderer::Web).unwrap(), r#""web""#);
}

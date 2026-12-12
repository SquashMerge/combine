//! Protocol 20: asking for the next page, its correlated answer, and the announced later pages.

mod common;

use combine_protocol::*;
use common::{control_frame, decode_client, decode_daemon, HASH};

const SPACE: &str = "/Users/me/src/trellis";

fn request_json(fields: &str) -> String {
    format!(r#"{{"type":"request_page",{fields}}}"#)
}

fn answer_json(outcome: &str) -> String {
    format!(
        r#"{{"type":"page_requested","request":31,"space":"{SPACE}","panel":"issues",{outcome}}}"#
    )
}

fn is_bad_json<T: std::fmt::Debug>(result: Result<T, DecodeError>) -> bool {
    matches!(result, Err(DecodeError::BadJson { .. }))
}

#[test]
fn request_page_round_trips_byte_for_byte() {
    let json = format!(
        r#"{{"type":"request_page","request":18446744073709551615,"space":"{SPACE}","panel":"issues","cursor":"c2"}}"#
    );
    let message = decode_client(&json).unwrap();
    assert_eq!(message.type_name(), "request_page");
    assert_eq!(
        message,
        ClientMessage::RequestPage(RequestPage {
            request: RequestId(u64::MAX),
            space: SPACE.into(),
            panel: "issues".into(),
            cursor: "c2".into(),
        })
    );
    assert_eq!(message.encode().unwrap(), control_frame(&json));
}

#[test]
fn request_page_rejects_extra_missing_null_and_mistyped_fields() {
    let valid = request_json(&format!(
        r#""request":31,"space":"{SPACE}","panel":"issues","cursor":"c2""#
    ));
    assert!(decode_client(&valid).is_ok());
    for json in [
        valid.replace(r#""cursor":"c2""#, r#""cursor":"c2","extra":1"#),
        valid.replace(r#","cursor":"c2""#, ""),
        valid.replace(r#""request":31,"#, ""),
        valid.replace(r#""panel":"issues","#, ""),
        valid.replace(r#""cursor":"c2""#, r#""cursor":null"#),
        valid.replace(r#""cursor":"c2""#, r#""cursor":2"#),
        valid.replace(r#""panel":"issues""#, r#""panel":null"#),
        valid.replace(r#""request":31"#, r#""request":"31""#),
    ] {
        assert!(is_bad_json(decode_client(&json)), "{json}");
    }
}

#[test]
fn page_requested_round_trips_its_four_outcomes() {
    for (outcome, expected) in [
        (
            r#""outcome":"published","result_id":9"#,
            PageRequestedOutcome::Published { result_id: 9 },
        ),
        (
            r#""outcome":"failed","code":"loader_failed","message":"the loader exited with status 1""#,
            PageRequestedOutcome::Failed {
                code: "loader_failed".into(),
                message: "the loader exited with status 1".into(),
            },
        ),
        (
            r#""outcome":"superseded""#,
            PageRequestedOutcome::Superseded,
        ),
        (
            r#""outcome":"refused","code":"not_offered","message":"the cursor isn't the panel's next page""#,
            PageRequestedOutcome::Refused {
                code: PageRefusalCode::NotOffered,
                message: "the cursor isn't the panel's next page".into(),
            },
        ),
    ] {
        let json = answer_json(outcome);
        let message = decode_daemon(&json).unwrap();
        assert_eq!(message.type_name(), "page_requested");
        assert_eq!(
            message,
            DaemonMessage::PageRequested(PageRequested {
                request: RequestId(31),
                space: SPACE.into(),
                panel: "issues".into(),
                outcome: expected,
            })
        );
        assert_eq!(message.encode().unwrap(), control_frame(&json));
    }
}

#[test]
fn every_refusal_code_round_trips() {
    for (code, tag) in [
        (PageRefusalCode::NotPaged, "not_paged"),
        (PageRefusalCode::NotOffered, "not_offered"),
        (PageRefusalCode::Busy, "busy"),
        (PageRefusalCode::Full, "full"),
        (PageRefusalCode::NotRunnable, "not_runnable"),
    ] {
        let json = answer_json(&format!(
            r#""outcome":"refused","code":"{tag}","message":"no""#
        ));
        let message = decode_daemon(&json).unwrap();
        let DaemonMessage::PageRequested(answer) = &message else {
            panic!("expected page_requested");
        };
        assert_eq!(
            answer.outcome,
            PageRequestedOutcome::Refused {
                code,
                message: "no".into()
            }
        );
        assert_eq!(message.encode().unwrap(), control_frame(&json));
    }
}

#[test]
fn page_requested_rejects_fields_that_do_not_match_the_outcome() {
    for outcome in [
        r#""outcome":"published""#,
        r#""outcome":"published","result_id":9,"code":"x","message":"m""#,
        r#""outcome":"published","result_id":9,"message":"m""#,
        r#""outcome":"published","result_id":null"#,
        r#""outcome":"published","result_id":"9""#,
        r#""outcome":"failed","code":"loader_failed""#,
        r#""outcome":"failed","message":"m""#,
        r#""outcome":"failed","result_id":9,"code":"loader_failed","message":"m""#,
        r#""outcome":"failed","code":"Loader-Failed","message":"m""#,
        r#""outcome":"failed","code":"","message":"m""#,
        r#""outcome":"superseded","result_id":9"#,
        r#""outcome":"superseded","code":"x""#,
        r#""outcome":"superseded","message":"m""#,
        r#""outcome":"refused","message":"m""#,
        r#""outcome":"refused","code":"busy""#,
        r#""outcome":"refused","code":"unknown_code","message":"m""#,
        r#""outcome":"refused","result_id":9,"code":"busy","message":"m""#,
        r#""outcome":"done""#,
        r#""outcome":"superseded","extra":1"#,
    ] {
        let json = answer_json(outcome);
        assert!(is_bad_json(decode_daemon(&json)), "{json}");
    }
    let missing = format!(
        r#"{{"type":"page_requested","space":"{SPACE}","panel":"issues","outcome":"superseded"}}"#
    );
    assert!(is_bad_json(decode_daemon(&missing)));
}

#[test]
fn a_failed_page_with_a_bad_code_does_not_encode() {
    for code in ["", "Loader", "a-b", &"a".repeat(65)] {
        let message = DaemonMessage::PageRequested(PageRequested {
            request: RequestId(31),
            space: SPACE.into(),
            panel: "issues".into(),
            outcome: PageRequestedOutcome::Failed {
                code: code.into(),
                message: "m".into(),
            },
        });
        assert!(message.encode().is_err(), "{code}");
    }
}

fn panels_with(extra: &str) -> String {
    format!(
        r#"{{"type":"panels","request":null,"space":"/workspace","panels":[{{"id":"issues","title":null,"renderer":"records","revision":7,"state":"validated","error":null,"created_by":null,"lifetime":"persistent","plugin":{{"reference":"jira@1/issue-list","kind":null,"refresh":null,"manifest_hash":null,"announcement":{{"result_id":7,"generation":3,"descriptor_hash":"{HASH}","record_type":"combine/issue@1","bytes":48213,"records":96,"errors":0,"records_capped":false,"as_of_ms":1,"finished_ms":2,"mark":"current"{extra}}}}}}}],"closed":[],"skipped":[],"error":null}}"#
    )
}

fn later_pages_of(json: &str) -> Vec<u64> {
    let DaemonMessage::Panels(list) = decode_daemon(json).unwrap() else {
        panic!("expected panels");
    };
    list.panels[0]
        .plugin
        .as_ref()
        .and_then(|plugin| plugin.announcement.as_ref())
        .map(|announcement| announcement.later_pages.clone())
        .unwrap()
}

#[test]
fn later_pages_round_trips_and_absent_means_empty() {
    assert_eq!(LATER_PAGES_MAX, 64);

    let absent = panels_with("");
    assert_eq!(later_pages_of(&absent), Vec::<u64>::new());
    assert_eq!(
        decode_daemon(&absent).unwrap().encode().unwrap(),
        control_frame(&absent),
        "an empty list encodes as absent"
    );

    let listed = panels_with(r#","later_pages":[9,18446744073709551615]"#);
    assert_eq!(later_pages_of(&listed), vec![9, u64::MAX]);
    assert_eq!(
        decode_daemon(&listed).unwrap().encode().unwrap(),
        control_frame(&listed)
    );

    let empty = panels_with(r#","later_pages":[]"#);
    assert_eq!(
        decode_daemon(&empty).unwrap().encode().unwrap(),
        control_frame(&absent)
    );
}

#[test]
fn later_pages_accepts_64_and_rejects_65_null_and_non_integers() {
    let pages = |n: u64| {
        let ids: Vec<String> = (1..=n).map(|id| id.to_string()).collect();
        panels_with(&format!(r#","later_pages":[{}]"#, ids.join(",")))
    };
    assert_eq!(later_pages_of(&pages(64)).len(), 64);
    assert!(is_bad_json(decode_daemon(&pages(65))));
    for bad in [
        r#","later_pages":null"#,
        r#","later_pages":["9"]"#,
        r#","later_pages":[1.5]"#,
        r#","later_pages":[-1]"#,
        r#","later_pages":[null]"#,
        r#","later_pages":9"#,
    ] {
        assert!(is_bad_json(decode_daemon(&panels_with(bad))), "{bad}");
    }
}

#[test]
fn later_pages_encodes_64_and_refuses_65() {
    let with_pages = |n: u64| {
        let mut message = decode_daemon(&panels_with("")).unwrap();
        let DaemonMessage::Panels(list) = &mut message else {
            panic!("expected panels");
        };
        let announcement = list.panels[0]
            .plugin
            .as_mut()
            .and_then(|plugin| plugin.announcement.as_mut())
            .expect("an announcement");
        announcement.later_pages = (1..=n).collect();
        message
    };
    let encoded = with_pages(LATER_PAGES_MAX as u64).encode().unwrap();
    let ids: Vec<String> = (1..=64).map(|id| id.to_string()).collect();
    assert_eq!(
        encoded,
        control_frame(&panels_with(&format!(
            r#","later_pages":[{}]"#,
            ids.join(",")
        )))
    );
    assert!(matches!(
        with_pages(LATER_PAGES_MAX as u64 + 1).encode(),
        Err(EncodeError::Json { .. })
    ));
}

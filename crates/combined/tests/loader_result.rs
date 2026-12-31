//! What the daemon checks in a loader's result: the envelope, each record type's schema and the
//! Combine rules on top of it, the caps, and the run codes (SPEC.md, Loader output).

use std::collections::BTreeMap;

use combined::core::{
    check_result, empty_with_errors_summary, finish_run, finish_scheduled_run, format_rfc3339_ms,
    kind_descriptor, parse_kind, result_problem, ColumnSpec, Descriptor, DescriptorSpec,
    InvalidOutput, KindRegistry, Paging, PagingMode, RecordType, RecordTypeRegistry, ResultOutcome,
    RunDescriptor, RunReport, ValidResult, FIRST_ERROR_CHARS_MAX, PANEL_ERROR_TEXT_MAX,
    RECORD_MAX_BYTES, RESULT_MAX_BYTES,
};
use combined::model::KindId;
use combined::ports::{
    LoaderFailure, LoaderOutput, LoaderRun, RunErrorCode, Trace, TraceEntry, TraceKind,
    TraceOutcome, NOT_APPROVED,
};
use serde::Deserialize;
use serde_json::{json, Value};

const NOW: u64 = 1_700_000_000_000;
const WHEN: &str = "2023-11-14T22:13:20Z";

fn registry() -> &'static RecordTypeRegistry {
    RecordTypeRegistry::shipped().expect("the shipped schemas load")
}

fn spec(record_type: &str) -> DescriptorSpec<'_> {
    DescriptorSpec {
        record_type,
        paging: None,
        columns: None,
        x_axis: None,
        y_axis: None,
        plugin: None,
    }
}

fn descriptor(spec: &DescriptorSpec<'_>) -> Descriptor {
    Descriptor::check(spec).expect("a valid descriptor")
}

fn plain(record_type: &str) -> Descriptor {
    descriptor(&spec(record_type))
}

fn paged(record_type: &str) -> Descriptor {
    let key = if record_type == "combine/row@1" {
        "/key"
    } else {
        "/ref"
    };
    descriptor(&DescriptorSpec {
        paging: Some(("snapshot", key)),
        columns: (record_type == "combine/row@1").then(|| vec![column("a", "text")]),
        ..spec(record_type)
    })
}

fn column<'a>(id: &'a str, column_type: &'a str) -> ColumnSpec<'a> {
    ColumnSpec {
        id,
        label: "Label",
        column_type,
        highlight: false,
    }
}

fn row_descriptor() -> Descriptor {
    descriptor(&DescriptorSpec {
        columns: Some(vec![
            column("t", "text"),
            column("n", "number"),
            column("tm", "time"),
            column("u", "url"),
            column("s", "state"),
            column("us", "user"),
            column("tg", "tags"),
        ]),
        ..spec("combine/row@1")
    })
}

fn series_descriptor(x_axis: &str) -> Descriptor {
    descriptor(&DescriptorSpec {
        x_axis: Some(x_axis),
        y_axis: None,
        ..spec("combine/series@1")
    })
}

fn with_plugin(record_type: &str) -> Descriptor {
    descriptor(&DescriptorSpec {
        plugin: Some("jira"),
        ..spec(record_type)
    })
}

fn check(descriptor: &Descriptor, text: &str) -> Result<ValidResult, InvalidOutput> {
    check_result(registry(), descriptor, text, NOW)
}

fn check_value(descriptor: &Descriptor, value: &Value) -> Result<ValidResult, InvalidOutput> {
    check(descriptor, &value.to_string())
}

fn records(descriptor: &Descriptor, records: Vec<Value>) -> Result<ValidResult, InvalidOutput> {
    let envelope = json!({"type": descriptor.record_type.name(), "records": records});
    check_value(descriptor, &envelope)
}

fn refusal(result: Result<ValidResult, InvalidOutput>) -> InvalidOutput {
    result.expect_err("a refusal")
}

fn reference() -> Value {
    json!({"backend": "github", "site": "github.com", "scope": "o/r", "id": "1"})
}

fn issue() -> Value {
    json!({
        "ref": reference(), "title": "T", "state": "Open", "native_state": "open",
        "url": "https://example.com/1", "assignees": [], "labels": [], "updated_at": WHEN,
    })
}

fn pull_request() -> Value {
    json!({
        "ref": reference(), "title": "T", "state": "Open", "author": "a",
        "url": "https://example.com/1", "head": "h", "base": "b", "updated_at": WHEN,
    })
}

fn details() -> [(&'static str, &'static str, Value); 2] {
    [
        ("combine/issue_detail@1", "issue", detail("issue", issue())),
        (
            "combine/pull_request_detail@1",
            "pull_request",
            detail("pull_request", pull_request()),
        ),
    ]
}

fn detail(field: &str, list: Value) -> Value {
    json!({ (field): list, "body_markdown": "", "comments": [] })
}

fn comment(body_bytes: usize) -> Value {
    json!({
        "author": "dev", "created_at": "2026-01-01T00:00:00Z", "body_markdown": "c".repeat(body_bytes)
    })
}

fn sized_detail(mut detail: Value, full_comments: usize, bytes: usize) -> Value {
    let mut comments = vec![comment(16_384); full_comments];
    comments.push(comment(0));
    detail["body_markdown"] = json!("b".repeat(65_536));
    detail["comments"] = json!(comments);
    let remaining = bytes - detail.to_string().len();
    assert!(remaining < 16_384);
    detail["comments"][full_comments] = comment(remaining);
    assert_eq!(detail.to_string().len(), bytes);
    detail
}

fn check_record() -> Value {
    json!({
        "ref": reference(), "name": "ci", "state": "Passed", "native_state": "success",
        "url": "https://example.com/1",
    })
}

fn log() -> Value {
    json!({"at": WHEN, "text": "line"})
}

fn series_point() -> Value {
    json!({"series": "s", "x": "2023-11-14T22:13:20Z", "y": 1.5, "unit": "ms"})
}

fn with(mut record: Value, key: &str, value: Value) -> Value {
    record[key] = value;
    record
}

fn ref_with(id: &str) -> Value {
    json!({"backend": "github", "site": "github.com", "scope": "o/r", "id": id})
}

#[test]
fn an_envelope_is_type_records_page_as_of_errors() {
    let descriptor = paged("combine/row@1");
    let older = "2023-11-14T22:00:00Z";
    let envelope = json!({
        "type": "combine/row@1",
        "records": [{"key": "a", "cells": {"a": "x"}}],
        "page": {"next_cursor": null, "truncated": false},
        "as_of": older,
        "errors": [{"source": "jira", "code": "rate_limited", "message": "slow down"}],
    });
    let valid = check_value(&descriptor, &envelope).expect("valid");
    assert_eq!(valid.records.len(), 1);
    assert_eq!(valid.as_of, older);
    assert_eq!(
        valid.page,
        Some(json!({"next_cursor": null, "truncated": false}))
    );
    assert_eq!(valid.errors.len(), 1);
    let cursor = json!({"next_cursor": "abc", "truncated": true});
    let with_cursor = json!({"type": "combine/row@1", "records": [], "page": cursor});
    assert_eq!(
        check_value(&descriptor, &with_cursor).expect("valid").page,
        Some(cursor)
    );
}

#[test]
fn retry_secs_is_a_whole_number_of_seconds_up_to_a_day() {
    let descriptor = plain("combine/log@1");
    let own = own_kind(false);
    let own_descriptor = kind_descriptor("producer", &own);
    let own_type = own_descriptor.name();
    let envelope = |record_type: &str, retry: &str| {
        format!(r#"{{"type":"{record_type}","records":[],"retry_secs":{retry}}}"#)
    };
    for (text, secs) in [("1", 1), ("60", 60), ("60.0", 60), ("86400", 86_400)] {
        let valid = check(&descriptor, &envelope("combine/log@1", text)).expect("valid");
        assert_eq!(valid.retry_secs, Some(secs), "{text}");
        assert_eq!(valid.outcome(), ResultOutcome::Complete);
        let RunReport::Valid(valid) = own_report(&own, envelope(own_type, text)) else {
            panic!("{text} was refused for a kind's own records");
        };
        assert_eq!(valid.retry_secs, Some(secs), "{text}");
    }
    for (text, message) in [
        ("0", "must be at least 1"),
        ("-5", "must be at least 1"),
        ("86401", "must be at most 86400"),
        ("1e99", "must be at most 86400"),
        ("1.5", "must be an integer"),
        ("null", "must be an integer"),
        ("\"60\"", "must be an integer"),
        ("[60]", "must be an integer"),
    ] {
        let refused = refusal(check(&descriptor, &envelope("combine/log@1", text)));
        assert_eq!(
            (refused.index, refused.pointer.as_str()),
            (None, "/retry_secs")
        );
        let summary = format!("the value at the pointer {message}");
        assert_eq!(refused.summary, summary, "{text}");
        let refused = failure(own_report(&own, envelope(own_type, text)));
        assert_eq!(refused.code, RunErrorCode::InvalidOutput);
        assert_eq!(refused.pointer.as_deref(), Some("/retry_secs"), "{text}");
    }
    let none = json!({"type": "combine/log@1", "records": []});
    assert_eq!(
        check_value(&descriptor, &none).expect("valid").retry_secs,
        None
    );
    assert_eq!(check(&descriptor, "[]").expect("valid").retry_secs, None);
}

#[test]
fn a_bare_array_is_shorthand_without_paging() {
    let valid = check_value(&plain("combine/log@1"), &json!([log(), log()])).expect("valid");
    assert_eq!(valid.records.len(), 2);
    assert_eq!(valid.page, None);
    assert!(valid.errors.is_empty());
    assert_eq!(valid.as_of, format_rfc3339_ms(NOW));
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    assert!(check(&plain("combine/log@1"), "[]").is_ok());
}

#[test]
fn a_bare_array_with_paging_is_invalid() {
    let refused = refusal(check_value(&paged("combine/issue@1"), &json!([issue()])));
    assert_eq!(refused.index, None);
    assert_eq!(refused.pointer, "");
    assert_eq!(
        refused.summary,
        "a bare array of records is allowed only without paging: return {type, records, page}"
    );
}

#[test]
fn page_is_required_with_paging_and_refused_without() {
    let page = json!({"next_cursor": null, "truncated": false});
    let with_page = json!({"type": "combine/issue@1", "records": [], "page": page});
    let without = json!({"type": "combine/issue@1", "records": []});
    let missing = refusal(check_value(&paged("combine/issue@1"), &without));
    assert_eq!(missing.pointer, "/page");
    assert_eq!(
        missing.summary,
        "the value at the pointer is required: the panel type declares paging"
    );
    let extra = refusal(check_value(&plain("combine/issue@1"), &with_page));
    assert_eq!(extra.pointer, "/page");
    assert_eq!(
        extra.summary,
        "the value at the pointer isn't allowed: the panel type declares no paging"
    );
    assert!(check_value(&paged("combine/issue@1"), &with_page).is_ok());
    assert!(check_value(&plain("combine/issue@1"), &without).is_ok());
    let bad_page = json!({"type": "combine/issue@1", "records": [], "page": {"next_cursor": null}});
    assert_eq!(
        refusal(check_value(&paged("combine/issue@1"), &bad_page)).pointer,
        "/page/truncated"
    );
}

#[test]
fn unknown_top_level_fields_are_refused() {
    let envelope = json!({"type": "combine/log@1", "records": [], "extra": 1});
    let refused = refusal(check_value(&plain("combine/log@1"), &envelope));
    assert_eq!(refused.index, None);
    assert_eq!(refused.pointer, "/extra");
    assert_eq!(
        refused.summary,
        "the value at the pointer isn't an allowed field"
    );
}

#[test]
fn type_must_be_the_declared_type() {
    for declared in ["combine/issue@1", "combine/log@1@2", "log", ""] {
        let envelope = json!({"type": declared, "records": []});
        let refused = refusal(check_value(&plain("combine/log@1"), &envelope));
        assert_eq!(refused.pointer, "/type", "{declared}");
        assert_eq!(
            refused.summary,
            "the value at the pointer must be the declared record type, combine/log@1"
        );
    }
}

#[test]
fn type_and_records_are_required() {
    let descriptor = plain("combine/log@1");
    assert_eq!(refusal(check(&descriptor, "{}")).pointer, "/type");
    let refused = refusal(check(&descriptor, r#"{"type":"combine/log@1"}"#));
    assert_eq!(refused.pointer, "/records");
    assert_eq!(refused.summary, "the value at the pointer is required");
    assert_eq!(
        refusal(check(
            &descriptor,
            r#"{"type":"combine/log@1","records":{}}"#
        ))
        .pointer,
        "/records"
    );
}

#[test]
fn a_result_that_isnt_an_object_or_array_is_invalid() {
    for text in ["1", "\"x\"", "null", "true", "1.5"] {
        let refused = refusal(check(&plain("combine/log@1"), text));
        assert_eq!(
            refused.summary, "the result must be an envelope object or an array of records",
            "{text}"
        );
        assert_eq!((refused.index, refused.pointer.as_str()), (None, ""));
    }
}

#[test]
fn a_valid_record_of_each_type_passes() {
    assert!(records(&plain("combine/issue@1"), vec![issue()]).is_ok());
    let full_issue = with(
        with(issue(), "priority", json!("Urgent")),
        "links",
        json!([{"rel": "fixes", "label": "L", "url": "https://example.com"}]),
    );
    assert!(records(&plain("combine/issue@1"), vec![full_issue]).is_ok());
    let full_pr = with(
        with(
            pull_request(),
            "checks",
            json!({"state": "Passing", "total": 3, "failed": 0}),
        ),
        "review",
        json!({"state": "Approved"}),
    );
    assert!(records(&plain("combine/pull_request@1"), vec![full_pr]).is_ok());
    let full_check = with(
        check_record(),
        "subject",
        json!({"type": "commit", "ref": reference()}),
    );
    assert!(records(&plain("combine/check@1"), vec![full_check]).is_ok());
    assert!(records(&plain("combine/log@1"), vec![log()]).is_ok());
    assert!(records(&series_descriptor("time"), vec![series_point()]).is_ok());
    let row = json!({"key": "k", "url": "https://example.com", "cells": {"t": "x", "n": 1}});
    assert!(records(&row_descriptor(), vec![row]).is_ok());
    for (name, _, record) in details() {
        assert_eq!(
            records(&plain(name), vec![record.clone()]).unwrap().records,
            [record]
        );
    }
    assert!(records(&plain("combine/diff@1"), vec![diff("src/lib.rs")]).is_ok());
}

fn field(value: Value) -> Value {
    json!({"label": "L", "value": value})
}

fn object(fields: Vec<Value>) -> Value {
    json!({ "fields": fields })
}

/// `inner` inside `levels` lists.
fn nested(levels: usize, inner: Value) -> Value {
    (0..levels).fold(inner, |value, _| json!([value]))
}

#[test]
fn an_object_takes_any_value_and_repeats_labels() {
    let descriptor = plain("combine/object@1");
    let all = vec![
        json!({"title": "", "fields": [field(Value::Null), field(json!(false)), field(json!(1.5))]}),
        object(vec![field(json!("")), field(json!([])), field(json!({}))]),
        object(vec![field(json!({"a/b": [{"c": "d\ne"}]}))]),
    ];
    assert_eq!(
        records(&descriptor, all.clone()).expect("valid").records,
        all
    );
    assert!(check(&descriptor, "[]").expect("valid").records.is_empty());
}

#[test]
fn each_object_limit_holds_at_it_and_refuses_one_past() {
    let descriptor = plain("combine/object@1");
    let titled = |title: Value| json!({"title": title, "fields": [field(json!(1))]});
    let labelled = |label: Value| object(vec![json!({"label": label, "value": 1})]);
    let record_of = |bytes: usize| {
        let texts = |last: usize| {
            object(vec![
                field(json!("x".repeat(4_096))),
                field(json!("y".repeat(last))),
            ])
        };
        let empty = texts(0).to_string().len();
        texts(bytes - empty)
    };
    assert_eq!(record_of(8_192).to_string().len(), 8_192);
    let map_of = |text: String| object(vec![field(json!({"a/b": [text]}))]);
    let cases: Vec<(Value, Value, &str, &str)> = vec![
        (
            titled(json!("t".repeat(512))),
            titled(json!("t".repeat(513))),
            "/title",
            "is 513 bytes of JSON text; the limit is 512",
        ),
        (
            object(vec![field(json!(1))]),
            object(vec![]),
            "/fields",
            "holds 0 entries; the least is 1",
        ),
        (
            object(vec![json!({"label": "L", "value": 1}); 256]),
            object(vec![json!({"label": "L", "value": 1}); 257]),
            "/fields",
            "holds 257 entries; the limit is 256",
        ),
        (
            labelled(json!("l")),
            labelled(json!("")),
            "/fields/0/label",
            "is 0 bytes of JSON text; the least is 1",
        ),
        (
            labelled(json!("é".repeat(128))),
            labelled(json!("l".repeat(257))),
            "/fields/0/label",
            "is 257 bytes of JSON text; the limit is 256",
        ),
        (
            labelled(json!("a b")),
            labelled(json!("a\nb")),
            "/fields/0/label",
            r"doesn't match the pattern ^[^\r\n]*$",
        ),
        (
            object(vec![field(json!(1)), field(nested(8, json!("x")))]),
            object(vec![field(json!(1)), field(nested(9, json!("x")))]),
            "/fields/1/value",
            "nests deeper than 8 levels",
        ),
        (
            object(vec![field(nested(7, json!({"a": 1})))]),
            object(vec![field(nested(8, json!({"a": 1})))]),
            "/fields/0/value",
            "nests deeper than 8 levels",
        ),
        (
            object(vec![field(json!("x".repeat(4_096)))]),
            object(vec![field(json!("x".repeat(4_097)))]),
            "/fields/0/value",
            "is 4097 bytes of JSON text; the limit is 4096",
        ),
        (
            map_of("x".repeat(4_096)),
            map_of("x".repeat(4_097)),
            "/fields/0/value/a~1b/0",
            "is 4097 bytes of JSON text; the limit is 4096",
        ),
        (
            object(vec![field(json!({"n".repeat(4_096): 1}))]),
            object(vec![field(json!([{"n".repeat(4_097): 1}]))]),
            "/fields/0/value/0",
            "holds a name of 4097 bytes of JSON text; the limit is 4096",
        ),
    ];
    // `ctx.check` says before the run ends what the run would.
    let asked = |records: Vec<Value>| {
        result_problem(
            registry().schema(RecordType::Object),
            "combine/object@1",
            &json!({"type": "combine/object@1", "records": records}).to_string(),
        )
    };
    for (at_limit, past, pointer, message) in cases {
        assert_eq!(asked(vec![at_limit.clone()]), None, "{message}");
        let problem = asked(vec![labelled(json!("ok")), past.clone()]).expect("a problem");
        assert!(
            problem.starts_with(&format!("/records/1{pointer}: ")) && problem.ends_with(message),
            "{problem}"
        );
        records(&descriptor, vec![at_limit])
            .unwrap_or_else(|error| panic!("{pointer}: {message}: {error:?}"));
        let refused = refusal(records(&descriptor, vec![labelled(json!("ok")), past]));
        assert_eq!(refused.index, Some(1), "{message}");
        assert_eq!(refused.pointer, pointer, "{message}");
        assert_eq!(
            refused.summary,
            format!("record 1: the value at the pointer {message}")
        );
    }

    for past in [vec![record_of(8_193)], vec![labelled(json!("a")); 101]] {
        let summary = refusal(records(&descriptor, past.clone())).summary;
        let problem = asked(past).expect("a problem");
        assert!(problem.ends_with(&summary), "{problem}");
    }
    assert!(records(&descriptor, vec![record_of(8_192)]).is_ok());
    let refused = refusal(records(&descriptor, vec![record_of(8_193)]));
    assert_eq!((refused.index, refused.pointer.as_str()), (Some(0), ""));
    assert_eq!(
        refused.summary,
        "record 0 is 8193 bytes of JSON; a record holds at most 8192"
    );

    assert!(records(&descriptor, vec![labelled(json!("a")); 100]).is_ok());
    let refused = refusal(records(&descriptor, vec![labelled(json!("a")); 101]));
    assert_eq!(
        (refused.index, refused.pointer.as_str()),
        (None, "/records")
    );
    assert_eq!(
        refused.summary,
        "the value at the pointer holds 101 records; an object result holds at most 100"
    );
}

#[test]
fn an_object_has_no_ref_url_or_ext() {
    let descriptor = with_plugin("combine/object@1");
    for (key, value) in [
        ("ref", reference()),
        ("url", json!("https://example.com")),
        ("ext", json!({"jira": {}})),
    ] {
        let record = with(object(vec![field(json!(1))]), key, value.clone());
        let refused = refusal(records(&descriptor, vec![record]));
        assert_eq!(refused.pointer, format!("/{key}"));
        assert_eq!(
            refused.summary,
            "record 0: the value at the pointer isn't an allowed field"
        );
        let inner = object(vec![with(field(json!(1)), key, value)]);
        assert_eq!(
            refusal(records(&descriptor, vec![inner])).pointer,
            format!("/fields/0/{key}")
        );
    }
    let missing = refusal(records(
        &descriptor,
        vec![object(vec![json!({"label": "L"})])],
    ));
    assert_eq!(missing.pointer, "/fields/0/value");
}

#[test]
fn k4_starter_records_fit_registry_and_paging() {
    #[derive(Deserialize)]
    struct Corpus {
        cases: Vec<Case>,
    }

    #[derive(Deserialize)]
    struct Case {
        name: String,
        kind: String,
        records: Vec<Value>,
        page: Option<Value>,
        #[serde(default)]
        view_only: bool,
    }

    let corpus: Corpus = serde_json::from_str(include_str!(
        "../../../app/web/test/fixtures/starter-kinds.json"
    ))
    .expect("read the shared starter-kind corpus");
    let kinds = KindRegistry::with_built_ins().expect("the shipped kinds load");
    let mut admitted = 0;
    for case in corpus.cases.into_iter().filter(|case| !case.view_only) {
        let name = &case.name;
        assert!(!case.records.is_empty(), "{name}: no records to admit");
        let id = KindId::parse(&case.kind).unwrap_or_else(|| panic!("{name}: invalid kind ID"));
        let kind = kinds
            .resolve(&id)
            .unwrap_or_else(|error| panic!("{name}: {error}"));
        let RunDescriptor::Registry(descriptor) = kind_descriptor("producer", &kind) else {
            panic!("{name}: expected a registry descriptor");
        };
        let mut envelope = json!({"type": kind.record_type_name(), "records": case.records});
        if let Some(page) = &case.page {
            envelope["page"] = page.clone();
        }
        let check = |envelope: &Value| {
            check_result(
                registry(),
                &descriptor,
                &envelope.to_string(),
                1_767_326_400_000,
            )
        };
        let valid = check(&envelope).unwrap_or_else(|error| panic!("{name}: {error:?}"));
        assert_eq!(valid.records, case.records, "{name}");
        assert_eq!(valid.page, case.page, "{name}");
        admitted += 1;

        let assert_refused = |envelope: &Value, index, pointer, summary| {
            let error = check(envelope).expect_err(name);
            assert_eq!(
                (error.index, error.pointer.as_str(), error.summary.as_str()),
                (index, pointer, summary),
                "{name}"
            );
        };
        if case.page.is_some() {
            let mut missing_page = envelope.clone();
            missing_page.as_object_mut().unwrap().remove("page");
            assert_refused(
                &missing_page,
                None,
                "/page",
                "the value at the pointer is required: the panel type declares paging",
            );
        }
        match case.kind.as_str() {
            "combine/issue-list" | "combine/pr-list" => {
                let mut duplicate = envelope.clone();
                let records = duplicate["records"].as_array_mut().unwrap();
                if records.len() == 1 {
                    records.push(records[0].clone());
                }
                records[1]["ref"] = records[0]["ref"].clone();
                assert_refused(
                    &duplicate,
                    Some(1),
                    "/ref",
                    "record 1: the value at the pointer repeats the ref of an earlier record",
                );
            }
            "combine/diff" => {
                let mut duplicate = envelope.clone();
                duplicate["records"][1]["path"] = envelope["records"][0]["path"].clone();
                assert_refused(
                    &duplicate,
                    Some(1),
                    "/path",
                    "record 1: the value at the pointer repeats the key of an earlier record",
                );
            }
            _ => {}
        }

        match case.kind.as_str() {
            "combine/issue-list" => {
                let mut without_time = envelope.clone();
                for record in without_time["records"].as_array_mut().unwrap() {
                    record.as_object_mut().unwrap().remove("updated_at");
                }
                let valid =
                    check(&without_time).unwrap_or_else(|error| panic!("{name}: {error:?}"));
                assert_eq!(
                    valid.records,
                    without_time["records"].as_array().unwrap().as_slice(),
                    "{name}"
                );
            }
            "combine/issue-detail" => {
                let mut missing_time = envelope.clone();
                assert!(missing_time
                    .pointer_mut("/records/0/issue")
                    .unwrap()
                    .as_object_mut()
                    .unwrap()
                    .remove("updated_at")
                    .is_some());
                assert_refused(
                    &missing_time,
                    Some(0),
                    "/issue/updated_at",
                    "record 0: the value at the pointer is required",
                );
            }
            _ => {}
        }
    }
    assert_eq!(admitted, 11, "admitted shared envelopes");
}

fn diff(path: &str) -> Value {
    json!({
        "path": path, "status": "Modified", "binary": false,
        "additions": 0, "deletions": 0, "patch": "", "truncated": false
    })
}

#[test]
fn diff_count_is_independent_of_table_paging() {
    let plain = plain("combine/diff@1");
    let paged = Descriptor::of_kind(
        RecordType::Diff,
        Some(Paging {
            mode: PagingMode::Append,
            key: "/path".to_owned(),
        }),
        None,
    );
    for descriptor in [&plain, &paged] {
        for count in [0, 1_000, 1_001] {
            let mut envelope = json!({
                "type": "combine/diff@1",
                "records": (0..count).map(|n| diff(&format!("src/file-{n}"))).collect::<Vec<_>>(),
            });
            if descriptor.paging.is_some() {
                envelope["page"] = json!({"next_cursor": "next", "truncated": false});
            }
            let result = check_value(descriptor, &envelope);
            if count == 1_001 {
                assert_eq!(
                    result.err().map(|error| (error.index, error.pointer, error.summary)),
                    Some((None, "/records".to_owned(), "the value at the pointer holds 1001 records; a diff result holds at most 1000".to_owned())),
                );
            } else {
                assert_eq!(
                    result.expect("diff result within the cap").records.len(),
                    count
                );
            }
        }
    }
}

#[test]
fn an_issue_detail_can_hold_a_100_kib_record() {
    let record = sized_detail(detail("issue", issue()), 2, 102_400);
    let valid = records(&plain("combine/issue_detail@1"), vec![record.clone()]).unwrap();
    assert_eq!(valid.records, [record]);
}

#[test]
fn each_detail_type_has_a_256_kib_compact_record_cap() {
    for (name, _, record) in details() {
        let descriptor = plain(name);
        let mut record = sized_detail(record, 11, 262_144);
        assert!(records(&descriptor, vec![record.clone()]).is_ok(), "{name}");
        let body = record["comments"][11]["body_markdown"].as_str().unwrap();
        assert!(body.len() < 16_384);
        record["comments"][11]["body_markdown"] = json!(format!("{body}x"));
        assert_eq!(record.to_string().len(), 262_145);
        assert_eq!(
            refusal(records(&descriptor, vec![record])),
            InvalidOutput {
                index: Some(0),
                pointer: String::new(),
                summary: "record 0 is 262145 bytes of JSON; a record holds at most 262144"
                    .to_owned(),
            },
            "{name}"
        );
    }
}

#[test]
fn detail_bodies_and_authors_use_encoded_string_lengths() {
    let descriptor = plain("combine/issue_detail@1");
    let original = with(detail("issue", issue()), "comments", json!([comment(0)]));
    for (pointer, limit) in [
        ("/body_markdown", 65_536),
        ("/comments/0/body_markdown", 16_384),
        ("/comments/0/author", 4_096),
    ] {
        // UTF-8 é, backslash, quote and newline count as 2, 2, 2 and 6 bytes.
        let mut at_limit = format!("{}é\\\"\n", "é".repeat((limit - 12) / 2));
        let mut record = original.clone();
        *record.pointer_mut(pointer).unwrap() = json!(at_limit);
        assert!(
            records(&descriptor, vec![record.clone()]).is_ok(),
            "{pointer}"
        );
        at_limit.push('x');
        *record.pointer_mut(pointer).unwrap() = json!(at_limit);
        let error = refusal(records(&descriptor, vec![record]));
        assert_eq!((error.index, error.pointer.as_str()), (Some(0), pointer));
        assert_eq!(
            error.summary,
            format!(
                "record 0: the value at the pointer is {} bytes of JSON text; the limit is {limit}",
                limit + 1
            )
        );
    }
}

#[test]
fn comments_have_a_count_cap_and_rfc3339_timestamps() {
    let descriptor = plain("combine/issue_detail@1");
    let mut record = with(
        detail("issue", issue()),
        "comments",
        json!(vec![comment(0); 100]),
    );
    assert!(records(&descriptor, vec![record.clone()]).is_ok());
    record["comments"].as_array_mut().unwrap().push(comment(0));
    let error = refusal(records(&descriptor, vec![record.clone()]));
    assert_eq!(error.pointer, "/comments");
    assert_eq!(
        error.summary,
        "record 0: the value at the pointer holds 101 entries; the limit is 100"
    );

    let time = format!("2026-01-01T00:00:00.{}Z", "0".repeat(4_075));
    assert_eq!(time.len(), 4_096);
    record["comments"] = json!([comment(0)]);
    record["comments"][0]["created_at"] = json!(time);
    assert!(records(&descriptor, vec![record.clone()]).is_ok());
    for (time, message) in [
        (
            format!("2026-01-01T00:00:00.{}Z", "0".repeat(4_076)),
            "is 4097 bytes of JSON text; the limit is 4096",
        ),
        (
            "2026-02-30T00:00:00Z".to_owned(),
            "must be an RFC 3339 time",
        ),
    ] {
        record["comments"][0]["created_at"] = json!(time);
        let error = refusal(records(&descriptor, vec![record.clone()]));
        assert_eq!(
            (error.index, error.pointer.as_str()),
            (Some(0), "/comments/0/created_at")
        );
        assert_eq!(
            error.summary,
            format!("record 0: the value at the pointer {message}")
        );
    }
}

#[test]
fn detail_comments_total_is_a_safe_integer_greater_than_the_returned_count() {
    for (name, field, mut record) in details() {
        let descriptor = plain(name);
        record["comments"] = json!([comment(0)]);
        assert!(records(&descriptor, vec![record.clone()]).is_ok(), "{name}");
        for (token, message) in [
            ("2", None),
            ("2.0", None),
            ("2e0", None),
            ("9007199254740991", None),
            ("0", Some("must exceed the number of returned comments")),
            ("1.0", Some("must exceed the number of returned comments")),
            ("-1", Some("must be at least 0")),
            ("1.5", Some("must be an integer")),
            ("9007199254740992", Some("must be at most 9007199254740991")),
            ("null", Some("must be an integer")),
        ] {
            let raw = format!(
                r#"{{"type":"{name}","records":[{{{},"comments_total":{token}}}]}}"#,
                record
                    .to_string()
                    .strip_prefix('{')
                    .unwrap()
                    .strip_suffix('}')
                    .unwrap()
            );
            let result = check(&descriptor, &raw);
            if let Some(message) = message {
                let error = refusal(result);
                assert_eq!(
                    (error.index, error.pointer.as_str()),
                    (Some(0), "/comments_total"),
                    "{name} {token}"
                );
                assert_eq!(
                    error.summary,
                    format!("record 0: the value at the pointer {message}"),
                    "{name} {token}"
                );
            } else {
                assert!(result.is_ok(), "{name} {token}: {result:?}");
            }
        }

        record["comments_total"] = json!(1.0);
        record[field]["links"] = json!([{"rel": "relates", "label": "Where?"}]);
        let error = refusal(records(&descriptor, vec![record]));
        assert_eq!(error.pointer, format!("/{field}/links/0"));
        assert_eq!(
            error.summary,
            "record 0: the value at the pointer needs ref or url"
        );
    }
}

#[test]
fn issue_detail_coverage_is_one_of_two_and_never_beside_a_total() {
    let (name, _, mut record) = details().into_iter().next().unwrap();
    assert_eq!(name, "combine/issue_detail@1");
    let descriptor = plain(name);
    record["comments"] = json!([comment(0)]);
    for coverage in ["All comments shown", "More comments not counted"] {
        record["comments_coverage"] = json!(coverage);
        assert!(
            records(&descriptor, vec![record.clone()]).is_ok(),
            "{coverage}"
        );
    }
    record["comments_total"] = json!(2);
    let error = refusal(records(&descriptor, vec![record.clone()]));
    assert_eq!(error.pointer, "/comments_coverage");
    record.as_object_mut().unwrap().remove("comments_total");
    record["comments_coverage"] = json!("Some");
    let error = refusal(records(&descriptor, vec![record]));
    assert_eq!(error.pointer, "/comments_coverage");
}

#[test]
fn detail_and_comment_objects_are_closed() {
    for (name, field, mut record) in details() {
        let descriptor = plain(name);
        record["comments"] = json!([comment(0)]);
        let absent = |at: &str, key: &str| {
            let mut broken = record.clone();
            broken
                .pointer_mut(at)
                .unwrap()
                .as_object_mut()
                .unwrap()
                .remove(key);
            refusal(records(&descriptor, vec![broken]))
        };
        for (object, key) in [
            ("".to_owned(), field),
            ("".to_owned(), "body_markdown"),
            ("".to_owned(), "comments"),
            (format!("/{field}"), "updated_at"),
            ("/comments/0".to_owned(), "author"),
            ("/comments/0".to_owned(), "created_at"),
            ("/comments/0".to_owned(), "body_markdown"),
        ] {
            let error = absent(&object, key);
            assert_eq!(error.pointer, format!("{object}/{key}"));
            assert_eq!(
                error.summary,
                "record 0: the value at the pointer is required"
            );
        }
        for (pointer, value) in [("", json!(0)), ("/comments/0", Value::Null)] {
            let mut extra = record.clone();
            extra.pointer_mut(pointer).unwrap()["extra"] = value;
            let error = refusal(records(&descriptor, vec![extra]));
            assert_eq!(error.pointer, format!("{pointer}/extra"));
        }
        record["comments"][0]["author"] = json!("");
        let error = refusal(records(&descriptor, vec![record]));
        assert_eq!(error.pointer, "/comments/0/author");
        assert!(error.summary.contains("the least is 1"));
    }
}

#[test]
fn a_detail_does_not_raise_the_embedded_list_record_cap() {
    let url = "https://example.com/";
    for (name, field, mut record) in details() {
        let descriptor = plain(name);
        let text_field = if field == "issue" {
            "native_state"
        } else {
            "head"
        };
        record[field]["url"] = json!(format!("{url}{}", "u".repeat(4_096 - url.len())));
        record[field][text_field] = json!("");
        let pad = 8_192 - record[field].to_string().len();
        assert!(pad < 4_096);
        record[field][text_field] = json!("x".repeat(pad));
        assert_eq!(record[field].to_string().len(), 8_192);
        assert!(records(&descriptor, vec![record.clone()]).is_ok());
        record[field][text_field] = json!("x".repeat(pad + 1));
        let error = refusal(records(&descriptor, vec![record.clone()]));
        assert_eq!(error.index, Some(0));
        assert_eq!(error.pointer, format!("/{field}"));
        assert_eq!(
            error.summary,
            "record 0 is 8193 bytes of JSON; a record holds at most 8192"
        );

        record["links"] = json!([{"rel": "relates", "label": "Where?"}]);
        assert_eq!(
            refusal(records(&descriptor, vec![record])).pointer,
            "/links/0"
        );
    }
}

#[test]
fn a_detail_checks_links_and_extensions_independently_on_both_objects() {
    let linked = json!({"rel": "fixes", "label": "L", "type": "issue", "ref": ref_with("2"), "state": "Open"});
    let bounded_ext = |pad| json!({"jira": "x".repeat(pad)});
    let at_limit = 4_096 - bounded_ext(0).to_string().len();
    let ext = bounded_ext(at_limit);
    assert_eq!(ext.to_string().len(), 4_096);
    let mut links = vec![json!({"rel": "fixes", "label": "", "url": "https://x"}); 31];
    links.push(linked.clone());
    for (name, field, mut record) in details() {
        let plugin = with_plugin(name);
        record["links"] = json!(links);
        record["ext"] = ext.clone();
        record[field]["links"] = json!(links);
        record[field]["ext"] = ext.clone();
        assert!(records(&plugin, vec![record.clone()]).is_ok(), "{name}");
        for base in [String::new(), format!("/{field}")] {
            for (property, replacement, suffix, message) in [
                (
                    "links",
                    json!([{"rel": "fixes", "label": "L", "ref": ref_with("2")}]),
                    "/links/0/type",
                    "is required on a link with ref",
                ),
                (
                    "links",
                    json!([with(linked.clone(), "state", json!("Merged"))]),
                    "/links/0/state",
                    "must be a state of the link's type: Open, InProgress, Closed",
                ),
                (
                    "links",
                    json!(vec![linked.clone(); 33]),
                    "/links",
                    "holds 33 entries; the limit is 32",
                ),
                (
                    "ext",
                    json!({"other/~": {}}),
                    "/ext/other~1~0",
                    "isn't the producing plugin's key",
                ),
                (
                    "ext",
                    bounded_ext(at_limit + 1),
                    "/ext",
                    "is 4097 bytes of JSON; the limit is 4096",
                ),
            ] {
                let mut broken = record.clone();
                broken.pointer_mut(&base).unwrap()[property] = replacement;
                let error = refusal(records(&plugin, vec![broken]));
                assert_eq!(error.index, Some(0));
                assert_eq!(error.pointer, format!("{base}{suffix}"), "{name}");
                assert_eq!(
                    error.summary,
                    format!("record 0: the value at the pointer {message}")
                );
            }
            let mut retired = record.clone();
            retired.pointer_mut(&base).unwrap()["links"] =
                json!([{"kind": "issue", "label": "L", "url": "https://example.com"}]);
            assert!(refusal(records(&plugin, vec![retired]))
                .pointer
                .starts_with(&format!("{base}/links/0/")));
        }
        let no_plugin = plain(name);
        let error = refusal(records(&no_plugin, vec![record.clone()]));
        assert_eq!((error.index, error.pointer.as_str()), (Some(0), "/ext"));
        record.as_object_mut().unwrap().remove("ext");
        let error = refusal(records(&no_plugin, vec![record.clone()]));
        assert_eq!(error.index, Some(0));
        assert_eq!(error.pointer, format!("/{field}/ext"));
        assert_eq!(
            error.summary,
            "record 0: the value at the pointer isn't allowed: no producing plugin is named"
        );

        // The unprefixed pointer fits; adding the list field must make it drop the last segment.
        record[field]["ext"] = json!({"k".repeat(1_018): {}});
        let error = refusal(records(&plugin, vec![record]));
        assert_eq!(error.index, Some(0));
        assert_eq!(error.pointer, format!("/{field}/ext"));
        assert_eq!(
            error.summary,
            "record 0: the value at the pointer isn't the producing plugin's key"
        );
    }
}

#[test]
fn detail_count_and_error_only_policy_are_separate() {
    let source_error = json!({"source": "detail", "code": "not_found", "message": "Missing"});
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (name, items) in &fixture {
        let descriptor = plain(name);
        let finish = |value: &Value| {
            finish_run(
                registry(),
                &descriptor,
                &run_of(LoaderOutput::Returned(value.to_string())),
            )
        };
        for count in 0..=1 {
            let raw = json!({"type": name, "records": items[..count]});
            let static_result = check_value(&descriptor, &raw).unwrap();
            assert_eq!(static_result.records, items[..count], "{name}");
            let RunReport::Valid(valid) = finish(&raw) else {
                panic!("{name}: {count} records without errors must succeed");
            };
            assert_eq!(valid.records, items[..count], "{name}");
            assert_eq!(valid.outcome(), ResultOutcome::Complete);
        }
        let raw = json!({"type": name, "records": items});
        let expected =
            "the value at the pointer holds 2 records; a detail result holds at most one record";
        let error = refusal(check_value(&descriptor, &raw));
        assert_eq!((error.index, error.pointer.as_str()), (None, "/records"));
        assert_eq!(error.summary, expected);
        let error = failure(finish(&raw));
        assert_eq!(error.code, RunErrorCode::InvalidOutput);
        assert_eq!(
            (error.index, error.pointer.as_deref()),
            (None, Some("/records"))
        );
        assert_eq!(error.summary, expected);

        let raw = json!({"type": name, "records": [], "errors": [source_error.clone()]});
        let RunReport::Valid(valid) = finish(&raw) else {
            panic!("{name}: source errors must reach the loader's outcome policy");
        };
        assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
        assert_eq!(valid.errors.as_slice(), std::slice::from_ref(&source_error));
        let error = refusal(check_value(&descriptor, &raw));
        assert_eq!((error.index, error.pointer.as_str()), (None, "/records"));
        assert_eq!(
            error.summary,
            "the value at the pointer cannot be empty: a static detail result cannot contain errors without a record"
        );
        let raw = json!({"type": name, "records": [], "errors": [{"source": "detail", "code": "not_found"}]});
        assert_eq!(
            refusal(check_value(&descriptor, &raw)).pointer,
            "/errors/0/message"
        );
        let error = failure(finish(&raw));
        assert_eq!(error.code, RunErrorCode::InvalidOutput);
        assert_eq!(error.index, None);
        assert_eq!(error.pointer.as_deref(), Some("/errors/0/message"));
        assert_eq!(error.summary, "the value at the pointer is required");

        let raw = json!({"type": name, "records": items[..1], "errors": [source_error.clone()]});
        let RunReport::Valid(valid) = finish(&raw) else {
            panic!("{name}: a detail with source errors may be partial");
        };
        assert_eq!(valid.records.len(), 1);
        assert_eq!(valid.outcome(), ResultOutcome::Partial);
    }
}

#[test]
fn a_diff_kind_requires_an_initial_page_and_keeps_patch_truncation_separate() {
    let descriptor = Descriptor::of_kind(
        RecordType::Diff,
        Some(Paging {
            mode: PagingMode::Append,
            key: "/path".to_owned(),
        }),
        None,
    );
    let record = diff("src/lib.rs");
    let bare = json!([record.clone()]);
    assert!(refusal(check_value(&descriptor, &bare))
        .summary
        .contains("a bare array of records is allowed only without paging"));
    let mut envelope = json!({"type": "combine/diff@1", "records": [record]});
    assert_eq!(
        refusal(check_value(&descriptor, &envelope)).pointer,
        "/page"
    );
    for (patch_cut, page_cut) in [(true, false), (false, true)] {
        envelope["records"][0]["truncated"] = json!(patch_cut);
        envelope["page"] = json!({"next_cursor": "next", "truncated": page_cut});
        let valid = check_value(&descriptor, &envelope).unwrap();
        assert_eq!(valid.records[0]["truncated"], patch_cut);
        assert_eq!(valid.page.unwrap()["truncated"], page_cut);
    }
    envelope["records"][0]
        .as_object_mut()
        .unwrap()
        .remove("truncated");
    let error = refusal(check_value(&descriptor, &envelope));
    assert_eq!(
        (error.index, error.pointer.as_str()),
        (Some(0), "/truncated")
    );
    assert_eq!(
        error.summary,
        "record 0: the value at the pointer is required"
    );
    for value in [Value::Null, json!("true")] {
        envelope["records"][0]["truncated"] = value;
        let error = refusal(check_value(&descriptor, &envelope));
        assert_eq!(
            (error.index, error.pointer.as_str()),
            (Some(0), "/truncated")
        );
        assert_eq!(
            error.summary,
            "record 0: the value at the pointer must be a boolean"
        );
    }
}

#[test]
fn diff_fields_are_bounded_but_not_interpreted() {
    let descriptor = plain("combine/diff@1");
    for status in ["Added", "Modified", "Deleted", "Renamed", "Copied"] {
        let mut record = with(diff("src/lib.rs"), "status", json!(status));
        record["binary"] = json!(true);
        record["additions"] = json!(9_007_199_254_740_991u64);
        assert!(records(&descriptor, vec![record]).is_ok(), "{status}");
    }
    let base = diff("src/lib.rs");
    for (field, invalid) in [
        ("path", json!("")),
        ("old_path", json!("x".repeat(4_097))),
        ("old_path", Value::Null),
        ("status", json!("Changed")),
        ("binary", json!(0)),
        ("additions", json!(9_007_199_254_740_992u64)),
        ("deletions", json!(-1)),
        ("deletions", json!(0.5)),
        ("links", json!([])),
        ("ext", json!({})),
    ] {
        let error = refusal(records(
            &descriptor,
            vec![with(base.clone(), field, invalid)],
        ));
        assert_eq!(error.index, Some(0));
        assert_eq!(error.pointer, format!("/{field}"));
    }
    let mut at_limit = with(base, "patch", json!("p".repeat(196_608)));
    at_limit["old_path"] = json!("x".repeat(4_096));
    assert!(records(&descriptor, vec![at_limit.clone()]).is_ok());
    at_limit["patch"] = json!("p".repeat(196_609));
    assert!(at_limit.to_string().len() < 262_144);
    let error = refusal(records(&descriptor, vec![at_limit]));
    assert_eq!((error.index, error.pointer.as_str()), (Some(0), "/patch"));
    assert_eq!(
        error.summary,
        "record 0: the value at the pointer is 196609 bytes of JSON text; the limit is 196608"
    );
}

#[test]
fn individually_valid_diffs_share_a_960_kib_raw_result_limit() {
    let descriptor = plain("combine/diff@1");
    let mut items: Vec<_> = (0..6).map(|n| diff(&format!("src/file-{n}"))).collect();
    for record in &mut items[..5] {
        record["patch"] = json!("x".repeat(160 * 1_024));
    }
    let mut envelope = json!({"type": "combine/diff@1", "records": items});
    let pad = 983_040 - envelope.to_string().len();
    envelope["records"][5]["patch"] = json!("p".repeat(pad));
    for record in envelope["records"].as_array().unwrap() {
        assert!(records(&descriptor, vec![record.clone()]).is_ok());
    }
    let raw = envelope.to_string();
    assert_eq!(raw.len(), 983_040);
    let valid = check(&descriptor, &raw).unwrap();
    assert_eq!(valid.records, *envelope["records"].as_array().unwrap());

    envelope["records"][5]["patch"] = json!("p".repeat(pad + 1));
    assert!(records(&descriptor, vec![envelope["records"][5].clone()]).is_ok());
    for too_big in [envelope.to_string(), format!("{raw} ")] {
        assert_eq!(too_big.len(), 983_041);
        assert_eq!(
            refusal(check(&descriptor, &too_big)),
            InvalidOutput {
                index: None,
                pointer: String::new(),
                summary: "the result is 983041 bytes of JSON; the limit is 983040".to_owned(),
            }
        );
    }
}

#[test]
fn a_missing_required_field_names_its_pointer() {
    let cases = [
        ("combine/issue@1", issue(), "title"),
        ("combine/pull_request@1", pull_request(), "author"),
        ("combine/check@1", check_record(), "native_state"),
        ("combine/log@1", log(), "at"),
    ];
    for (name, record, field) in cases {
        let mut broken = record;
        broken.as_object_mut().expect("an object").remove(field);
        let refused = refusal(records(&plain(name), vec![broken]));
        assert_eq!(refused.index, Some(0), "{name}");
        assert_eq!(refused.pointer, format!("/{field}"), "{name}");
        assert_eq!(
            refused.summary, "record 0: the value at the pointer is required",
            "{name}"
        );
    }
}

#[test]
fn enums_are_closed() {
    let cases = [
        (
            "combine/issue@1",
            with(issue(), "state", json!("open")),
            "/state",
        ),
        (
            "combine/issue@1",
            with(issue(), "priority", json!("Critical")),
            "/priority",
        ),
        (
            "combine/pull_request@1",
            with(pull_request(), "state", json!("Reopened")),
            "/state",
        ),
        (
            "combine/pull_request@1",
            with(
                pull_request(),
                "checks",
                json!({"state": "Green", "total": 0, "failed": 0}),
            ),
            "/checks/state",
        ),
        (
            "combine/pull_request@1",
            with(pull_request(), "review", json!({"state": "Done"})),
            "/review/state",
        ),
        (
            "combine/check@1",
            with(check_record(), "state", json!("Passing")),
            "/state",
        ),
        (
            "combine/log@1",
            with(log(), "level", json!("trace")),
            "/level",
        ),
    ];
    for (name, record, pointer) in cases {
        let refused = refusal(records(&plain(name), vec![record]));
        assert_eq!(refused.pointer, pointer, "{name}");
        assert!(
            refused.summary.contains("must be one of"),
            "{name}: {}",
            refused.summary
        );
    }
}

#[test]
fn unknown_record_fields_are_refused() {
    let cases = [
        ("combine/issue@1", with(issue(), "extra", json!(1))),
        (
            "combine/pull_request@1",
            with(pull_request(), "extra", json!(1)),
        ),
        ("combine/check@1", with(check_record(), "extra", json!(1))),
        ("combine/log@1", with(log(), "extra", json!(1))),
    ];
    for (name, record) in cases {
        let refused = refusal(records(&plain(name), vec![record]));
        assert_eq!(refused.pointer, "/extra", "{name}");
        assert_eq!(refused.index, Some(0), "{name}");
        assert_eq!(
            refused.summary, "record 0: the value at the pointer isn't an allowed field",
            "{name}"
        );
    }
    let row = json!({"key": "k", "cells": {}, "ext": {}});
    assert_eq!(
        refusal(records(&row_descriptor(), vec![row])).pointer,
        "/ext"
    );
    assert_eq!(
        refusal(records(
            &with_plugin("combine/log@1"),
            vec![with(log(), "bogus", json!(1))]
        ))
        .pointer,
        "/bogus"
    );
    assert_eq!(
        refusal(records(&plain("combine/log@1"), vec![json!("a line")])).summary,
        "record 0: the value at the pointer must be an object"
    );
}

#[test]
fn ref_fields_follow_their_lengths_and_case() {
    let descriptor = plain("combine/issue@1");
    let cases: Vec<(Value, &str)> = vec![
        (
            json!({"backend": "GitHub", "site": "s", "scope": "o", "id": "1"}),
            "/ref/backend",
        ),
        (
            json!({"backend": "", "site": "s", "scope": "o", "id": "1"}),
            "/ref/backend",
        ),
        (
            json!({"backend": "a".repeat(33), "site": "s", "scope": "o", "id": "1"}),
            "/ref/backend",
        ),
        (
            json!({"backend": "-x", "site": "s", "scope": "o", "id": "1"}),
            "/ref/backend",
        ),
        (
            json!({"backend": "b", "site": "Example.com", "scope": "o", "id": "1"}),
            "/ref/site",
        ),
        (
            json!({"backend": "b", "site": "a-", "scope": "o", "id": "1"}),
            "/ref/site",
        ),
        (
            json!({"backend": "b", "site": "a".repeat(254), "scope": "o", "id": "1"}),
            "/ref/site",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "", "id": "1"}),
            "/ref/scope",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "o".repeat(257), "id": "1"}),
            "/ref/scope",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "o", "id": ""}),
            "/ref/id",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "o", "id": "i".repeat(129)}),
            "/ref/id",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "o"}),
            "/ref/id",
        ),
        (
            json!({"backend": "b", "site": "s", "scope": "o", "id": "1", "x": 1}),
            "/ref/x",
        ),
    ];
    for (reference, pointer) in cases {
        let refused = refusal(records(&descriptor, vec![with(issue(), "ref", reference)]));
        assert_eq!(refused.pointer, pointer);
    }
    for good in [
        json!({"backend": "a".repeat(32), "site": "s", "scope": "o", "id": "1"}),
        json!({"backend": "b.c-d_e1", "site": "a.b-c", "scope": "o".repeat(256), "id": "i".repeat(128)}),
        json!({"backend": "b", "site": "a".repeat(253), "scope": "O/Case", "id": "ABC"}),
    ] {
        assert!(records(&descriptor, vec![with(issue(), "ref", good)]).is_ok());
    }
}

#[test]
fn refs_are_unique_within_a_result() {
    for (name, record) in [
        ("combine/issue@1", issue()),
        ("combine/pull_request@1", pull_request()),
        ("combine/check@1", check_record()),
    ] {
        let other = with(record.clone(), "ref", ref_with("2"));
        assert!(
            records(&plain(name), vec![record.clone(), other]).is_ok(),
            "{name}"
        );
        let refused = refusal(records(&plain(name), vec![record.clone(), record]));
        assert_eq!(refused.index, Some(1), "{name}");
        assert_eq!(refused.pointer, "/ref");
        assert_eq!(
            refused.summary,
            "record 1: the value at the pointer repeats the ref of an earlier record"
        );
    }
    let other_site = with(
        issue(),
        "ref",
        json!({"backend": "github", "site": "ghe.example.com", "scope": "o/r", "id": "1"}),
    );
    assert!(records(&plain("combine/issue@1"), vec![issue(), other_site]).is_ok());
    let other_case = with(issue(), "ref", ref_with("1 "));
    assert!(records(&plain("combine/issue@1"), vec![issue(), other_case]).is_ok());
}

#[test]
fn row_keys_are_unique_within_a_result() {
    let row = |key: &str| json!({"key": key, "cells": {}});
    assert!(records(&row_descriptor(), vec![row("a"), row("b"), row("A")]).is_ok());
    let refused = refusal(records(
        &row_descriptor(),
        vec![row("a"), row("b"), row("a")],
    ));
    assert_eq!(refused.index, Some(2));
    assert_eq!(refused.pointer, "/key");
    assert_eq!(
        refused.summary,
        "record 2: the value at the pointer repeats the key of an earlier record"
    );
    assert!(records(&row_descriptor(), vec![row(""), row("x")]).is_ok());
    assert!(records(&row_descriptor(), vec![row(""), row("")]).is_err());
}

fn link_issue(link: Value) -> Result<ValidResult, InvalidOutput> {
    records(
        &plain("combine/issue@1"),
        vec![with(issue(), "links", json!([link]))],
    )
}

#[test]
fn a_link_needs_ref_or_url() {
    let refused = refusal(link_issue(json!({"rel": "relates", "label": "L"})));
    assert_eq!(refused.pointer, "/links/0");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer needs ref or url"
    );
    let url_only = json!({"rel": "relates", "label": "L", "url": "https://example.com"});
    assert!(link_issue(url_only).is_ok());
    let by_ref = json!({"rel": "relates", "label": "", "type": "issue", "ref": ref_with("2")});
    assert!(link_issue(by_ref).is_ok());
    let second = records(
        &plain("combine/pull_request@1"),
        vec![with(
            pull_request(),
            "links",
            json!([
                {"rel": "checks", "label": "L", "url": "https://example.com"},
                {"rel": "checks", "label": "L"},
            ]),
        )],
    );
    assert_eq!(refusal(second).pointer, "/links/1");
}

#[test]
fn a_link_with_ref_needs_type() {
    let refused = refusal(link_issue(
        json!({"rel": "fixes", "label": "L", "ref": ref_with("2")}),
    ));
    assert_eq!(refused.pointer, "/links/0/type");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is required on a link with ref"
    );
    let typed = json!({"rel": "fixes", "label": "L", "type": "check", "ref": ref_with("2")});
    assert!(link_issue(typed).is_ok());
    let bad_type = json!({"rel": "fixes", "label": "L", "type": "commit", "ref": ref_with("2")});
    assert_eq!(refusal(link_issue(bad_type)).pointer, "/links/0/type");
    let bad_rel = json!({"rel": "mentions", "label": "L", "url": "https://example.com"});
    assert_eq!(refusal(link_issue(bad_rel)).pointer, "/links/0/rel");
}

#[test]
fn link_state_needs_type_and_ref_and_a_word_of_its_type() {
    let link = |kind: &str, state: &str| json!({"rel": "checks", "label": "L", "type": kind, "ref": ref_with("2"), "state": state});
    for (kind, state) in [
        ("issue", "InProgress"),
        ("pull_request", "Merged"),
        ("check", "Skipped"),
    ] {
        assert!(link_issue(link(kind, state)).is_ok(), "{kind} {state}");
    }
    let wrong = refusal(link_issue(link("issue", "Merged")));
    assert_eq!(wrong.pointer, "/links/0/state");
    assert_eq!(
        wrong.summary,
        "record 0: the value at the pointer must be a state of the link's type: Open, InProgress, Closed"
    );
    assert_eq!(
        refusal(link_issue(link("pull_request", "Queued"))).summary,
        "record 0: the value at the pointer must be a state of the link's type: Open, Draft, Merged, Closed"
    );
    assert_eq!(
        refusal(link_issue(link("check", "Open"))).summary,
        "record 0: the value at the pointer must be a state of the link's type: Queued, Running, Passed, Failed, Cancelled, Skipped"
    );
    let url_only =
        json!({"rel": "relates", "label": "L", "url": "https://example.com", "state": "Open"});
    let refused = refusal(link_issue(url_only));
    assert_eq!(refused.pointer, "/links/0/state");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is allowed only on a link with type and ref"
    );
}

#[test]
fn links_hold_at_most_32() {
    let link = json!({"rel": "relates", "label": "L", "url": "https://example.com"});
    let links = |n: usize| {
        records(
            &plain("combine/pull_request@1"),
            vec![with(pull_request(), "links", json!(vec![link.clone(); n]))],
        )
    };
    assert!(links(32).is_ok());
    let refused = refusal(links(33));
    assert_eq!(refused.pointer, "/links");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer holds 33 entries; the limit is 32"
    );
}

#[test]
fn ext_without_a_plugin_is_invalid() {
    for ext in [json!({}), json!({"jira": {}})] {
        let refused = refusal(records(
            &plain("combine/log@1"),
            vec![with(log(), "ext", ext)],
        ));
        assert_eq!(refused.pointer, "/ext");
        assert_eq!(
            refused.summary,
            "record 0: the value at the pointer isn't allowed: no producing plugin is named"
        );
    }
    let refused = refusal(records(
        &plain("combine/issue@1"),
        vec![with(issue(), "ext", json!({}))],
    ));
    assert_eq!(refused.pointer, "/ext");
    assert!(with_plugin("combine/log@1").plugin.is_some());
    assert!(records(
        &with_plugin("combine/log@1"),
        vec![with(log(), "ext", json!({}))]
    )
    .is_ok());
}

#[test]
fn ext_holds_only_the_producing_plugins_key() {
    let descriptor = with_plugin("combine/log@1");
    let own = with(log(), "ext", json!({"jira": {"a": 1}}));
    assert!(records(&descriptor, vec![own]).is_ok());
    let other = with(log(), "ext", json!({"github": {"a": 1}}));
    let refused = refusal(records(&descriptor, vec![other]));
    assert_eq!(refused.pointer, "/ext/github");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer isn't the producing plugin's key"
    );
    let both = with(log(), "ext", json!({"jira": 1, "zzz": 2, "aaa": 3}));
    assert_eq!(
        refusal(records(&descriptor, vec![both])).pointer,
        "/ext/aaa"
    );
    let not_object = with(log(), "ext", json!([1]));
    assert_eq!(
        refusal(records(&descriptor, vec![not_object])).pointer,
        "/ext"
    );
}

#[test]
fn ext_holds_at_most_4_kib() {
    let descriptor = with_plugin("combine/log@1");
    // `{"jira":"..."}` is 11 bytes around the text.
    let ext = |n: usize| with(log(), "ext", json!({"jira": "x".repeat(n)}));
    assert!(records(&descriptor, vec![ext(4_096 - 11)]).is_ok());
    let refused = refusal(records(&descriptor, vec![ext(4_096 - 10)]));
    assert_eq!(refused.pointer, "/ext");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is 4097 bytes of JSON; the limit is 4096"
    );
}

fn cell(cells: Value) -> Result<ValidResult, InvalidOutput> {
    records(&row_descriptor(), vec![json!({"key": "k", "cells": cells})])
}

#[test]
fn cells_fit_their_columns() {
    let table: Vec<(&str, Value, bool)> = vec![
        ("t", json!("x"), true),
        ("t", json!(1), true),
        ("t", json!(true), true),
        ("t", json!(null), true),
        ("t", json!({"a": 1}), false),
        ("t", json!(["a"]), false),
        ("n", json!(1.5), true),
        ("n", json!("1"), false),
        ("n", json!(true), false),
        ("n", json!(null), true),
        ("tm", json!(WHEN), true),
        ("tm", json!("yesterday"), false),
        ("tm", json!(5), false),
        ("u", json!("https://example.com"), true),
        ("u", json!("example.com"), false),
        ("u", json!(5), false),
        ("s", json!("Open"), true),
        ("s", json!(5), false),
        ("us", json!("ann"), true),
        ("us", json!(false), false),
        ("tg", json!(["a", "b"]), true),
        ("tg", json!([]), true),
        ("tg", json!("a"), false),
        ("tg", json!(null), true),
        ("tg", json!({"a": 1}), false),
    ];
    for (column, value, fits) in table {
        let result = cell(json!({ column: value.clone() }));
        assert_eq!(result.is_ok(), fits, "{column} {value}");
        if !fits {
            let refused = refusal(result);
            assert_eq!(refused.pointer, format!("/cells/{column}"));
            assert!(
                refused.summary.contains("doesn't fit its column's type, "),
                "{}",
                refused.summary
            );
        }
    }
    let refused = refusal(cell(json!({"t": {"a": 1}})));
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer doesn't fit its column's type, text"
    );
    let long = "x".repeat(4_097);
    let refused = refusal(cell(json!({ "t": long })));
    assert_eq!(refused.pointer, "/cells/t");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is 4097 bytes of JSON text; the limit is 4096"
    );
    assert!(cell(json!({"t": "x".repeat(4_096)})).is_ok());
}

#[test]
fn cells_name_only_declared_columns() {
    let refused = refusal(cell(json!({"zzz": 1, "t": "x"})));
    assert_eq!(refused.pointer, "/cells/zzz");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer isn't a declared column"
    );
    assert!(cell(json!({"t": "x", "n": 1})).is_ok());
    assert_eq!(refusal(cell(json!({"b/c": 1}))).pointer, "/cells/b~1c");
    assert!(cell(json!({})).is_ok());
}

#[test]
fn tags_lists_only_in_tags_columns() {
    for column in ["t", "n", "tm", "u", "s", "us"] {
        let refused = refusal(cell(json!({ column: ["a"] })));
        assert_eq!(refused.pointer, format!("/cells/{column}"));
    }
    assert!(cell(json!({"tg": vec!["tag"; 16]})).is_ok());
    let refused = refusal(cell(json!({"tg": vec!["tag"; 17]})));
    assert_eq!(refused.pointer, "/cells/tg");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer holds 17 tags; the limit is 16"
    );
    let refused = refusal(cell(json!({"tg": ["a", 2]})));
    assert_eq!(refused.pointer, "/cells/tg/1");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer must be a string"
    );
    assert!(cell(json!({"tg": ["t".repeat(64)]})).is_ok());
    let refused = refusal(cell(json!({"tg": ["a", "t".repeat(65)]})));
    assert_eq!(refused.pointer, "/cells/tg/1");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is 65 bytes of JSON text; the limit is 64"
    );
}

#[test]
fn cells_hold_at_most_32() {
    let ids: Vec<String> = (0..32).map(|n| format!("c{n}")).collect();
    let columns: Vec<ColumnSpec<'_>> = ids.iter().map(|id| column(id, "text")).collect();
    let descriptor = descriptor(&DescriptorSpec {
        columns: Some(columns),
        ..spec("combine/row@1")
    });
    let mut cells: serde_json::Map<String, Value> =
        ids.iter().map(|id| (id.clone(), json!("x"))).collect();
    let row = |cells: &serde_json::Map<String, Value>| {
        records(&descriptor, vec![json!({"key": "k", "cells": cells})])
    };
    assert!(row(&cells).is_ok());
    cells.insert("extra".to_owned(), json!("x"));
    let refused = refusal(row(&cells));
    assert_eq!(refused.pointer, "/cells");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer holds 33 entries; the limit is 32"
    );
}

fn point(series: &str, x: &str, unit: Option<&str>) -> Value {
    let mut point = json!({"series": series, "x": x, "y": 1});
    if let Some(unit) = unit {
        point["unit"] = json!(unit);
    }
    point
}

#[test]
fn series_x_matches_x_axis() {
    let time = series_descriptor("time");
    let refused = refusal(records(&time, vec![point("s", "Monday", None)]));
    assert_eq!(refused.pointer, "/x");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer must be an RFC 3339 time: x_axis is time"
    );
    assert!(records(&time, vec![point("s", WHEN, None)]).is_ok());
    let category = series_descriptor("category");
    assert!(records(&category, vec![point("s", "Monday", None)]).is_ok());
    assert_eq!(
        refusal(records(
            &category,
            vec![with(point("s", "a", None), "x", json!(1))]
        ))
        .pointer,
        "/x"
    );
}

#[test]
fn one_unit_per_series() {
    let descriptor = series_descriptor("category");
    let ok = records(
        &descriptor,
        vec![
            point("a", "1", Some("ms")),
            point("b", "1", Some("s")),
            point("a", "2", Some("ms")),
            point("c", "1", None),
            point("c", "2", None),
        ],
    );
    assert!(ok.is_ok());
    for points in [
        vec![point("a", "1", Some("ms")), point("a", "2", Some("s"))],
        vec![point("a", "1", Some("ms")), point("a", "2", None)],
        vec![point("a", "1", None), point("a", "2", Some("ms"))],
    ] {
        let refused = refusal(records(&descriptor, points));
        assert_eq!(refused.index, Some(1));
        assert_eq!(refused.pointer, "/unit");
        assert_eq!(
            refused.summary,
            "record 1: the value at the pointer differs from an earlier point of the same series"
        );
    }
    let long_unit = with(point("a", "1", None), "unit", json!("u".repeat(33)));
    assert_eq!(
        refusal(records(&descriptor, vec![long_unit])).pointer,
        "/unit"
    );
}

#[test]
fn no_two_points_share_series_and_x() {
    let descriptor = series_descriptor("category");
    let refused = refusal(records(
        &descriptor,
        vec![
            point("a", "1", None),
            point("b", "1", None),
            point("a", "1", None),
        ],
    ));
    assert_eq!(refused.index, Some(2));
    assert_eq!(refused.pointer, "/x");
    assert_eq!(
        refused.summary,
        "record 2: the value at the pointer repeats the series and x of an earlier point"
    );
    assert!(records(
        &descriptor,
        vec![point("a", "1", None), point("a", "01", None)]
    )
    .is_ok());
}

#[test]
fn record_urls_follow_the_url_rule() {
    for bad in [
        "example.com",
        "ftp://x",
        "https://",
        " https://example.com",
        "https://a b",
    ] {
        let refused = refusal(records(
            &plain("combine/issue@1"),
            vec![with(issue(), "url", json!(bad))],
        ));
        assert_eq!(refused.pointer, "/url", "{bad}");
        assert!(refused
            .summary
            .contains("must be an absolute https or http URL"));
    }
    let row = json!({"key": "k", "url": "javascript:alert(1)", "cells": {}});
    assert_eq!(
        refusal(records(&row_descriptor(), vec![row])).pointer,
        "/url"
    );
    let link = json!({"rel": "relates", "label": "L", "url": "file:///etc/passwd"});
    assert_eq!(refusal(link_issue(link)).pointer, "/links/0/url");
    let url_4096 = format!("https://example.com/{}", "a".repeat(4_096 - 20));
    assert_eq!(url_4096.len(), 4_096);
    assert!(records(
        &plain("combine/issue@1"),
        vec![with(issue(), "url", json!(url_4096))]
    )
    .is_ok());
    let too_long = format!("{url_4096}a");
    assert_eq!(
        refusal(records(
            &plain("combine/issue@1"),
            vec![with(issue(), "url", json!(too_long))]
        ))
        .pointer,
        "/url"
    );
}

#[test]
fn a_result_over_960_kib_is_invalid() {
    let at_limit = format!("\"{}\"", " ".repeat(983_038));
    assert_eq!(at_limit.len(), 983_040);
    let refused = refusal(check(&plain("combine/log@1"), &at_limit));
    assert_eq!(
        refused.summary,
        "the result must be an envelope object or an array of records"
    );
    let over = " ".repeat(983_041);
    let refused = refusal(check(&plain("combine/log@1"), &over));
    assert_eq!(
        refused.summary,
        "the result is 983041 bytes of JSON; the limit is 983040"
    );
    assert_eq!((refused.index, refused.pointer.as_str()), (None, ""));
}

#[test]
fn a_record_over_8_kib_is_invalid() {
    let sized = |total: usize| {
        let build = |tail: usize| {
            let mut labels = vec!["l".repeat(1_500); 4];
            labels.push("m".repeat(tail));
            with(issue(), "labels", json!(labels))
        };
        let base = serde_json::to_string(&build(0)).expect("json").len();
        let tail = total - base;
        assert!(tail <= 4_096, "{tail}");
        let record = build(tail);
        assert_eq!(serde_json::to_string(&record).expect("json").len(), total);
        record
    };
    assert!(records(&plain("combine/issue@1"), vec![sized(8_192)]).is_ok());
    let refused = refusal(records(
        &plain("combine/issue@1"),
        vec![issue(), sized(8_193)],
    ));
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer, "");
    assert_eq!(
        refused.summary,
        "record 1 is 8193 bytes of JSON; a record holds at most 8192"
    );
}

#[test]
fn a_series_result_over_1000_points_is_invalid() {
    let points = |n: usize| {
        let items: Vec<String> = (0..n)
            .map(|i| json!({"series": "s", "x": i.to_string(), "y": 1}).to_string())
            .collect();
        format!("[{}]", items.join(","))
    };
    let descriptor = series_descriptor("category");
    assert_eq!(
        check(&descriptor, &points(1_000))
            .expect("at the cap")
            .records
            .len(),
        1_000
    );
    let refused = refusal(check(&descriptor, &points(1_001)));
    assert_eq!(refused.pointer, "/records");
    assert_eq!(
        refused.summary,
        "the value at the pointer holds 1001 points; a series result holds at most 1000"
    );
    assert_eq!(refused.index, None);
}

#[test]
fn a_table_result_over_1000_records_is_invalid() {
    let lines = |n: usize| {
        let items: Vec<String> = (0..n).map(|_| log().to_string()).collect();
        format!("[{}]", items.join(","))
    };
    let valid = check(&plain("combine/log@1"), &lines(1_001)).expect("a log is not a table");
    assert_eq!(valid.records.len(), 1_001);
    let rows = |n: usize| {
        let items: Vec<String> = (0..n)
            .map(|i| json!({"key": i.to_string(), "cells": {}}).to_string())
            .collect();
        format!("[{}]", items.join(","))
    };
    assert!(check(&row_descriptor(), &rows(1_000)).is_ok());
    let refused = refusal(check(&row_descriptor(), &rows(1_001)));
    assert_eq!(refused.pointer, "/records");
    assert_eq!(
        refused.summary,
        "the value at the pointer holds 1001 records; a table result holds at most 1000"
    );
    assert_eq!(refused.index, None);
}

#[test]
fn titles_and_labels_hold_512_bytes() {
    let descriptor = plain("combine/issue@1");
    let title = |n: usize| with(issue(), "title", json!("t".repeat(n)));
    assert!(records(&descriptor, vec![title(512)]).is_ok());
    let refused = refusal(records(&descriptor, vec![title(513)]));
    assert_eq!(refused.pointer, "/title");
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is 513 bytes of JSON text; the limit is 512"
    );
    let link =
        |n: usize| json!({"rel": "relates", "label": "l".repeat(n), "url": "https://example.com"});
    assert!(link_issue(link(512)).is_ok());
    assert_eq!(refusal(link_issue(link(513))).pointer, "/links/0/label");
    // A quote costs two bytes.
    assert!(records(
        &descriptor,
        vec![with(issue(), "title", json!("\"".repeat(256)))]
    )
    .is_ok());
    assert!(records(
        &descriptor,
        vec![with(issue(), "title", json!("\"".repeat(257)))]
    )
    .is_err());
}

#[test]
fn other_strings_hold_4_kib() {
    let descriptor = plain("combine/issue@1");
    let long = |n: usize| with(issue(), "native_state", json!("n".repeat(n)));
    assert!(records(&descriptor, vec![long(4_096)]).is_ok());
    assert_eq!(
        refusal(records(&descriptor, vec![long(4_097)])).pointer,
        "/native_state"
    );
    let text = |n: usize| with(log(), "text", json!("x".repeat(n)));
    assert!(records(&plain("combine/log@1"), vec![text(4_096)]).is_ok());
    assert_eq!(
        refusal(records(&plain("combine/log@1"), vec![text(4_097)])).pointer,
        "/text"
    );
    let source = with(log(), "source", json!("s".repeat(4_097)));
    assert_eq!(
        refusal(records(&plain("combine/log@1"), vec![source])).pointer,
        "/source"
    );
    let long_series = with(series_point(), "series", json!("s".repeat(4_097)));
    assert_eq!(
        refusal(records(&series_descriptor("time"), vec![long_series])).pointer,
        "/series"
    );
}

#[test]
fn labels_and_assignees_hold_64() {
    let descriptor = plain("combine/issue@1");
    for field in ["labels", "assignees"] {
        let list = |n: usize| with(issue(), field, json!(vec!["x"; n]));
        assert!(records(&descriptor, vec![list(64)]).is_ok());
        let refused = refusal(records(&descriptor, vec![list(65)]));
        assert_eq!(refused.pointer, format!("/{field}"));
        assert_eq!(
            refused.summary,
            "record 0: the value at the pointer holds 65 entries; the limit is 64"
        );
        let long = with(issue(), field, json!(["x".repeat(4_097)]));
        assert_eq!(
            refusal(records(&descriptor, vec![long])).pointer,
            format!("/{field}/0")
        );
    }
}

#[test]
fn errors_hold_32_with_1_kib_messages() {
    let descriptor = plain("combine/log@1");
    let error =
        |message: String| json!({"source": "jira", "code": "not_found", "message": message});
    let envelope = |errors: Vec<Value>| {
        check_value(
            &descriptor,
            &json!({"type": "combine/log@1", "records": [], "errors": errors}),
        )
    };
    assert!(envelope(vec![error("m".into()); 32]).is_ok());
    let refused = refusal(envelope(vec![error("m".into()); 33]));
    assert_eq!(refused.pointer, "/errors");
    assert_eq!(
        refused.summary,
        "the value at the pointer holds 33 entries; the limit is 32"
    );
    assert!(envelope(vec![error("m".repeat(1_024))]).is_ok());
    let refused = refusal(envelope(vec![error("m".repeat(1_025))]));
    assert_eq!(refused.pointer, "/errors/0/message");
    let bad_code = json!({"source": "jira", "code": "boom", "message": "m"});
    assert_eq!(refusal(envelope(vec![bad_code])).pointer, "/errors/0/code");
    let extra = json!({"source": "jira", "code": "not_found", "message": "m", "detail": 1});
    assert_eq!(refusal(envelope(vec![extra])).pointer, "/errors/0/detail");
    let missing = json!({"source": "jira", "code": "not_found"});
    assert_eq!(
        refusal(envelope(vec![missing])).pointer,
        "/errors/0/message"
    );
}

fn nest(depth: usize) -> Value {
    (0..depth).fold(json!(1), |inner, _| json!([inner]))
}

#[test]
fn a_result_nested_deeper_than_32_is_invalid() {
    let descriptor = with_plugin("combine/log@1");
    // The envelope is level 1, `records` 2, the record 3 and `ext` 4, so `ext.jira` may nest
    // 28 more arrays before the result is 32 deep.
    let result = |arrays: usize| {
        let record = with(log(), "ext", json!({"jira": nest(arrays)}));
        json!({"type": "combine/log@1", "records": [record]}).to_string()
    };
    assert!(check(&descriptor, &result(27)).is_ok());
    let at_limit = check(&descriptor, &result(28));
    assert!(at_limit.is_ok(), "{at_limit:?}");
    let refused = refusal(check(&descriptor, &result(29)));
    assert_eq!(refused.summary, "the result nests deeper than 32 levels");
    assert_eq!((refused.index, refused.pointer.as_str()), (None, ""));
    let bare = format!("{}{}", "[".repeat(33), "]".repeat(33));
    assert_eq!(
        refusal(check(&descriptor, &bare)).summary,
        "the result nests deeper than 32 levels"
    );
    // Brackets inside a string don't count.
    let in_string = with(log(), "text", json!("[".repeat(100)));
    assert!(records(&plain("combine/log@1"), vec![in_string]).is_ok());
}

#[test]
fn as_of_defaults_to_the_finish_time() {
    let valid = records(&plain("combine/log@1"), vec![]).expect("valid");
    assert_eq!(valid.as_of, "2023-11-14T22:13:20.000Z");
}

#[test]
fn as_of_may_be_older_never_newer() {
    let descriptor = plain("combine/log@1");
    let envelope = |as_of: &str| json!({"type": "combine/log@1", "records": [], "as_of": as_of});
    for ok in [
        WHEN,
        "2023-11-14T22:13:19.999Z",
        "2023-11-14T22:13:19.9999999Z",
        "2023-11-14T22:13:20.000000Z",
        "2023-11-14T23:13:20+01:00",
        "2000-01-01T00:00:00Z",
    ] {
        assert_eq!(check_value(&descriptor, &envelope(ok)).expect(ok).as_of, ok);
    }
    for later in [
        "2023-11-14T22:13:20.001Z",
        "2023-11-14T22:13:20.000001Z",
        "2023-11-14T22:13:20.0000000000000000001Z",
        "2023-11-14T23:13:20.0005+01:00",
        "2023-11-14T22:13:21Z",
        "2023-11-14T22:13:20-01:00",
    ] {
        let refused = refusal(check_value(&descriptor, &envelope(later)));
        assert_eq!(refused.pointer, "/as_of", "{later}");
        assert_eq!(
            refused.summary,
            "the value at the pointer is later than the run finished"
        );
    }
}

#[test]
fn a_leap_second_as_of_orders_before_the_next_midnight() {
    let descriptor = plain("combine/log@1");
    let envelope = |as_of: &str| json!({"type": "combine/log@1", "records": [], "as_of": as_of});
    let midnight = 1_483_228_800_000; // 2017-01-01T00:00:00.000Z, after 2016's last leap second.
    for ok in [
        "2016-12-31T23:59:60Z",
        "2016-12-31T23:59:60.5Z",
        "2016-12-31T23:59:60.999999Z",
        "2016-12-31T18:59:60.5-05:00",
    ] {
        let value = envelope(ok).to_string();
        let valid = check_result(registry(), &descriptor, &value, midnight).expect(ok);
        assert_eq!(valid.as_of, ok);
    }
    // Before the leap second, it is later than the run's finish.
    let refused = refusal(check_result(
        registry(),
        &descriptor,
        &envelope("2016-12-31T23:59:60.5Z").to_string(),
        midnight - 1_001,
    ));
    assert_eq!(refused.pointer, "/as_of");
}

#[test]
fn as_of_must_be_rfc3339() {
    let envelope = |as_of: Value| json!({"type": "combine/log@1", "records": [], "as_of": as_of});
    for bad in [
        json!("yesterday"),
        json!("2023-11-14"),
        json!(5),
        json!("2023-02-30T00:00:00Z"),
    ] {
        let refused = refusal(check_value(&plain("combine/log@1"), &envelope(bad)));
        assert_eq!(refused.pointer, "/as_of");
    }
}

#[test]
fn records_with_errors_are_partial() {
    let error = json!({"source": "s", "code": "source_failed", "message": "m"});
    let envelope = json!({"type": "combine/log@1", "records": [log()], "errors": [error]});
    let valid = check_value(&plain("combine/log@1"), &envelope).expect("valid");
    assert_eq!(valid.outcome(), ResultOutcome::Partial);
}

#[test]
fn no_records_with_errors_is_empty_with_errors() {
    let error = json!({"source": "s", "code": "source_failed", "message": "m"});
    let envelope = json!({"type": "combine/log@1", "records": [], "errors": [error]});
    let valid = check_value(&plain("combine/log@1"), &envelope).expect("valid");
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
}

/// An `empty_with_errors` result of `errors`, checked.
fn empty_with(errors: Vec<Value>) -> ValidResult {
    let envelope = json!({"type": "combine/log@1", "records": [], "errors": errors});
    let valid = check_value(&plain("combine/log@1"), &envelope).expect("valid");
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
    valid
}

/// The text after `; the first is <code>: ` in a summary.
fn first_message<'a>(summary: &'a str, code: &str) -> &'a str {
    let marker = format!("; the first is {code}: ");
    let at = summary.find(&marker).unwrap_or_else(|| panic!("{summary}"));
    &summary[at + marker.len()..]
}

#[test]
fn the_empty_with_errors_summary_carries_the_first_errors_code_message_and_count() {
    let said = "gh isn't signed in to GitHub on this host: run gh auth login (the command exited with status 4)";
    let valid = empty_with(vec![
        json!({"source": "github-issues", "code": "auth_required", "message": said}),
        json!({"source": "github-prs", "code": "source_failed", "message": "second"}),
    ]);
    let summary = empty_with_errors_summary(&valid, &Trace::new());
    assert_eq!(
        summary,
        format!("the loader returned no records and 2 errors; the first is auth_required: {said}")
    );
    assert!(!summary.contains("github-issues"), "{summary}");
    assert!(!summary.contains("second"), "{summary}");

    let one = empty_with(vec![
        json!({"source": "s", "code": "source_failed", "message": "the folder isn't a GitHub repository"}),
    ]);
    assert_eq!(
        empty_with_errors_summary(&one, &Trace::new()),
        "the loader returned no records and 1 error; the first is source_failed: the folder isn't a GitHub repository"
    );
}

#[test]
fn the_first_errors_message_is_clipped() {
    let long = "word ".repeat(200);
    let valid = empty_with(vec![
        json!({"source": "s", "code": "source_failed", "message": long}),
    ]);
    let summary = empty_with_errors_summary(&valid, &Trace::new());
    let message = first_message(&summary, "source_failed");
    assert!(message.ends_with('…'), "{message}");
    assert!(
        message.chars().count() <= FIRST_ERROR_CHARS_MAX,
        "{message}"
    );
    assert!(
        message.chars().count() > FIRST_ERROR_CHARS_MAX - 8,
        "{message}"
    );
    assert!(message.starts_with("word word"), "{message}");

    // Four-byte characters: fewer than 256, but the byte cut holds the summary to the panel error
    // bound.
    let wide = "\u{1F600}".repeat(255);
    let valid = empty_with(vec![
        json!({"source": "s", "code": "source_failed", "message": wide}),
    ]);
    let summary = empty_with_errors_summary(&valid, &Trace::new());
    assert!(summary.len() <= PANEL_ERROR_TEXT_MAX, "{}", summary.len());
    assert!(summary.ends_with('…'), "{summary}");
}

#[test]
fn the_first_errors_message_has_no_control_or_bidi_characters() {
    let said =
        "line one\nline\ttwo\u{1b}[31m red \u{202E}evil\u{2066}x\u{2069} \u{200F}\u{061C}end\u{7f}";
    let valid = empty_with(vec![
        json!({"source": "s", "code": "auth_required", "message": said}),
    ]);
    let summary = empty_with_errors_summary(&valid, &Trace::new());
    let message = first_message(&summary, "auth_required");
    assert_eq!(message, "line one line two [31m red evil x end");
    assert!(
        !summary.chars().any(|c| c.is_control()
            || matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')),
        "{summary:?}"
    );
}

#[test]
fn a_refused_call_reported_as_an_error_never_shows_the_loaders_label() {
    let label = "secret-label";
    let valid = empty_with(vec![json!({
        "source": label,
        "code": "source_failed",
        "message": format!("{label} isn't approved: approve {label}"),
    })]);
    let mut trace = Trace::new();
    trace.record(TraceEntry::denied(TraceKind::Cli));
    let summary = empty_with_errors_summary(&valid, &trace);
    assert_eq!(
        summary,
        format!("the loader returned no records and 1 error; the first is source_failed: {NOT_APPROVED}")
    );
    assert!(!summary.contains(label), "{summary}");

    // A call refused for its arguments is traced under its label, and is no not-approved refusal.
    let mut bad_args = Trace::new();
    bad_args.record(TraceEntry::cli("github-issues", TraceOutcome::Denied));
    let summary = empty_with_errors_summary(&valid, &bad_args);
    assert!(
        summary.ends_with("isn't approved: approve secret-label"),
        "{summary}"
    );
}

#[test]
fn no_records_without_errors_is_ok() {
    let valid = records(&plain("combine/log@1"), vec![]).expect("valid");
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
    let empty_errors = json!({"type": "combine/log@1", "records": [], "errors": []});
    let valid = check_value(&plain("combine/log@1"), &empty_errors).expect("valid");
    assert_eq!(valid.outcome(), ResultOutcome::Complete);
}

fn run_of(output: LoaderOutput) -> LoaderRun {
    LoaderRun {
        output,
        trace: Trace::new(),
        finished_ms: NOW,
        stream: None,
    }
}

fn own_kind(paged: bool) -> combined::core::Kind {
    let mut definition = json!({
        "version": 1, "title": "Own", "view": {},
        "record": {
            "type": "object", "properties": {"key": {"type": "string"}}
        }
    });
    if paged {
        definition["paging"] = json!({"mode": "append", "key": "/key"});
    }
    let id = KindId::new(&"p".repeat(32), &"k".repeat(32)).unwrap();
    parse_kind(id, 999_999_999, definition.to_string().as_bytes()).unwrap()
}

fn own_report(kind: &combined::core::Kind, text: impl Into<String>) -> RunReport {
    let descriptor = kind_descriptor("producer", kind);
    finish_scheduled_run(
        registry(),
        &descriptor,
        Some(kind),
        &run_of(LoaderOutput::Returned(text.into())),
    )
}

#[test]
fn own_envelopes_keep_initial_paging_metadata_without_registry_rules() {
    let bare = r#"[{"key":"a","links":1,"ext":"own"},{"key":"b"}]"#;
    let plain = own_kind(false);
    let paged = own_kind(true);
    assert_eq!(paged.record_type_name().len(), 75);
    assert!(matches!(own_report(&plain, bare), RunReport::Valid(_)));
    let mut envelope = json!({"type": plain.record_type_name(), "records": serde_json::from_str::<Value>(bare).unwrap()});
    assert!(matches!(
        own_report(&plain, envelope.to_string()),
        RunReport::Valid(_)
    ));
    assert_eq!(
        failure(own_report(&paged, envelope.to_string()))
            .pointer
            .as_deref(),
        Some("/page")
    );
    assert!(failure(own_report(&paged, bare))
        .summary
        .contains("bare array"));
    envelope["page"] = json!({"next_cursor":"next", "truncated":true});
    let RunReport::Valid(result) = own_report(&paged, envelope.to_string()) else {
        panic!("expected the initial page");
    };
    assert_eq!(result.records.len(), 2, "the keys are unique");
    assert_eq!(result.page, Some(envelope["page"].clone()));
    assert_eq!(
        failure(own_report(&plain, envelope.to_string()))
            .pointer
            .as_deref(),
        Some("/page")
    );
    envelope["type"] = json!("wrong");
    assert_eq!(
        failure(own_report(&paged, envelope.to_string()))
            .pointer
            .as_deref(),
        Some("/type")
    );
    let registry_error = check_value(
        &descriptor(&spec("combine/log@1")),
        &json!({"type": paged.record_type_name(), "records": []}),
    )
    .unwrap_err();
    assert_eq!(registry_error.pointer, "/type");
    assert!(registry_error.summary.contains("64"));
}

#[test]
fn own_result_limits_are_inclusive_and_measure_escaped_bytes() {
    let kind = own_kind(false);
    let record = |n| format!(r#"{{"key":"{}"}}"#, "\\n".repeat(n));
    let record_at_limit = record((RECORD_MAX_BYTES - record(0).len()) / 2);
    assert_eq!(record_at_limit.len(), RECORD_MAX_BYTES);
    assert!(matches!(
        own_report(&kind, format!("[{record_at_limit}]")),
        RunReport::Valid(_)
    ));
    let too_big = format!("[{}]", record_at_limit.replacen("\"}", "x\"}", 1));
    assert_eq!(too_big.len() - 2, 8_193);
    assert_eq!(
        failure(own_report(&kind, too_big)).summary,
        "record 0 is 8193 bytes of JSON; a record holds at most 8192"
    );

    let many = |n| Value::Array(vec![json!({}); n]).to_string();
    assert!(matches!(
        own_report(&kind, many(1_000)),
        RunReport::Valid(_)
    ));
    assert!(failure(own_report(&kind, many(1_001)))
        .summary
        .contains("1000"));

    let raw = |n| format!("[{}]", " ".repeat(n - 2));
    assert!(matches!(
        own_report(&kind, raw(RESULT_MAX_BYTES)),
        RunReport::Valid(_)
    ));
    assert!(failure(own_report(&kind, raw(RESULT_MAX_BYTES + 1)))
        .summary
        .contains("983040"));
    let nested = |n| format!(r#"[{{"x":{}0{}}}]"#, "[".repeat(n), "]".repeat(n));
    assert!(matches!(own_report(&kind, nested(30)), RunReport::Valid(_)));
    assert!(failure(own_report(&kind, nested(31)))
        .summary
        .contains("32 levels"));
}

#[test]
fn own_schema_reports_the_first_record_before_envelope_and_count_checks() {
    let kind = own_kind(false);
    let mut records = vec![json!({}); 1_001];
    records[0] = json!({"data": "x".repeat(RECORD_MAX_BYTES)});
    records[1] = json!({"key":12});
    records[2] = json!({"key":false});
    let mut envelope = json!({"type": kind.record_type_name(), "records":records, "other":true});
    let rejected = failure(own_report(&kind, envelope.to_string()));
    assert_eq!(rejected.index, Some(1));
    assert_eq!(rejected.pointer.as_deref(), Some("/key"));
    assert_eq!(failure(own_report(&kind, "[")).index, None);
    envelope.as_object_mut().unwrap().remove("other");
    envelope["type"] = json!("wrong");
    let rejected = failure(own_report(&kind, envelope.to_string()));
    assert_eq!(rejected.index, None);
    assert_eq!(rejected.pointer.as_deref(), Some("/type"));
}

fn failure(report: RunReport) -> combined::core::RunFailure {
    match report {
        RunReport::Failed(failure) => failure,
        RunReport::Valid(valid) => panic!("expected a failure, got {valid:?}"),
    }
}

#[test]
fn finish_run_maps_engine_failures() {
    let descriptor = plain("combine/log@1");
    for code in RunErrorCode::ALL {
        let run = run_of(LoaderOutput::Failed(LoaderFailure {
            code,
            summary: "the loader threw".to_owned(),
            loader_message: Some("Error: boom".to_owned()),
        }));
        let failed = failure(finish_run(registry(), &descriptor, &run));
        assert_eq!(failed.code, code);
        assert_eq!(failed.summary, "the loader threw");
        assert_eq!(failed.loader_message.as_deref(), Some("Error: boom"));
        assert_eq!((failed.index, failed.pointer), (None, None));
    }
    let silent = run_of(LoaderOutput::Failed(LoaderFailure {
        code: RunErrorCode::TimeLimit,
        summary: "s".to_owned(),
        loader_message: None,
    }));
    assert_eq!(
        failure(finish_run(registry(), &descriptor, &silent)).loader_message,
        None
    );
    let returned = run_of(LoaderOutput::Returned(json!([log()]).to_string()));
    match finish_run(registry(), &descriptor, &returned) {
        RunReport::Valid(valid) => assert_eq!(valid.records.len(), 1),
        RunReport::Failed(failed) => panic!("{failed:?}"),
    }
}

#[test]
fn no_value_and_not_json_are_invalid_output() {
    let descriptor = plain("combine/log@1");
    let none = failure(finish_run(
        registry(),
        &descriptor,
        &run_of(LoaderOutput::NoValue),
    ));
    assert_eq!(none.code, RunErrorCode::InvalidOutput);
    assert_eq!(
        none.summary,
        "the loader returned no value: return ok(type, records) or an array of records"
    );
    assert_eq!(none.loader_message, None);
    let not_json = failure(finish_run(
        registry(),
        &descriptor,
        &run_of(LoaderOutput::NotJson),
    ));
    assert_eq!(not_json.code, RunErrorCode::InvalidOutput);
    assert_eq!(
        not_json.summary,
        "the loader's result can't be written as JSON: a cycle, a BigInt, or a toJSON that threw"
    );
    let too_deep = failure(finish_run(
        registry(),
        &descriptor,
        &run_of(LoaderOutput::TooDeep),
    ));
    assert_eq!(too_deep.code, RunErrorCode::InvalidOutput);
    assert_eq!(
        too_deep.summary,
        "the loader's result can't be written as JSON: writing it ran out of stack, so it nests \
         far deeper than the 32 levels a result may have, or a toJSON recursed without end"
    );
    assert_eq!((too_deep.index, too_deep.pointer), (None, None));
}

#[test]
fn invalid_json_text_is_invalid_output() {
    let descriptor = plain("combine/log@1");
    for text in ["{", "", "[1,]", "{\"a\":}", "undefined"] {
        let refused = refusal(check(&descriptor, text));
        assert_eq!(refused.summary, "the result isn't valid JSON", "{text:?}");
    }
    let failed = failure(finish_run(
        registry(),
        &descriptor,
        &run_of(LoaderOutput::Returned("{".to_owned())),
    ));
    assert_eq!(failed.code, RunErrorCode::InvalidOutput);
    assert_eq!(failed.summary, "the result isn't valid JSON");
    let bad_record = run_of(LoaderOutput::Returned(
        json!([log(), with(log(), "x", json!(1))]).to_string(),
    ));
    let failed = failure(finish_run(registry(), &descriptor, &bad_record));
    assert_eq!(failed.code, RunErrorCode::InvalidOutput);
    assert_eq!(failed.index, Some(1));
    assert_eq!(failed.pointer.as_deref(), Some("/x"));
}

const LONE: &str = "holds a string with a lone UTF-16 surrogate, as when a string is cut inside \
                    an emoji; JSON text can't carry one";

#[test]
fn a_lone_surrogate_names_its_record_and_pointer_not_invalid_json() {
    let descriptor = plain("combine/log@1");
    // JSON.stringify writes half an emoji as an escape, which serde_json refuses.
    let cases = [
        (
            r#"[{"at":"2023-11-14T22:13:20Z","text":"ok"},{"at":"2023-11-14T22:13:20Z","text":"cut \ud83d"}]"#,
            Some(1),
            "/text",
        ),
        (
            r#"{"type":"combine/log@1","records":[{"at":"2023-11-14T22:13:20Z","text":"x","source":"\ude00 low"}]}"#,
            Some(0),
            "/source",
        ),
        (
            r#"[{"at":"2023-11-14T22:13:20Z","text":"x","ext":{"a/b~c":{"k\ud83d":1}}}]"#,
            Some(0),
            "/ext/a~1b~0c",
        ),
        (
            r#"[{"at":"2023-11-14T22:13:20Z","text":"x","ext":{"l":["a","b\\","\ud800A"]}}]"#,
            Some(0),
            "/ext/l/2",
        ),
        (
            r#"{"type":"combine/log@1","records":[],"errors":[{"source":"s","code":"source_failed","message":"\udbff"}]}"#,
            None,
            "/errors/0/message",
        ),
        (r#""\ud800""#, None, ""),
    ];
    for (text, index, pointer) in cases {
        let refused = refusal(check(&descriptor, text));
        assert_eq!(refused.index, index, "{text}");
        assert_eq!(refused.pointer, pointer, "{text}");
        let expected = match (index, pointer) {
            (Some(index), _) => format!("record {index}: the value at the pointer {LONE}"),
            (None, "") => format!("the result {LONE}"),
            (None, _) => format!("the value at the pointer {LONE}"),
        };
        assert_eq!(refused.summary, expected, "{text}");
    }
    let failed = failure(finish_run(
        registry(),
        &descriptor,
        &run_of(LoaderOutput::Returned(cases[0].0.to_owned())),
    ));
    assert_eq!(failed.code, RunErrorCode::InvalidOutput);
    assert_eq!(
        (failed.index, failed.pointer.as_deref()),
        (Some(1), Some("/text"))
    );

    // A whole pair is fine, and an escaped backslash before "u" is no escape at all.
    let paired = r#"[{"at":"2023-11-14T22:13:20Z","text":"😀 \\ud800"}]"#;
    assert!(check(&descriptor, paired).is_ok());
    let broken = r#"[{"at":"2023-11-14T22:13:20Z","text":"\\ud800"},"#;
    assert_eq!(
        refusal(check(&descriptor, broken)).summary,
        "the result isn't valid JSON"
    );
}

#[test]
fn the_first_invalid_record_by_index_is_reported() {
    let bad_state = with(issue(), "state", json!("nope"));
    let bad_title = with(issue(), "title", json!(5));
    let refused = refusal(records(
        &plain("combine/issue@1"),
        vec![issue_with_id("1"), bad_state, bad_title],
    ));
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer, "/state");
}

fn issue_with_id(id: &str) -> Value {
    with(issue(), "ref", ref_with(id))
}

#[test]
fn messages_never_quote_record_text() {
    let secret = "SECRET-154";
    let descriptor = row_descriptor();
    let issues = plain("combine/issue@1");
    let cases: Vec<(Descriptor, Vec<Value>)> = vec![
        (issues.clone(), vec![with(issue(), "state", json!(secret))]),
        (issues.clone(), vec![with(issue(), secret, json!(secret))]),
        (
            issues.clone(),
            vec![with(issue(), "title", json!(secret.repeat(100)))],
        ),
        (issues.clone(), vec![with(issue(), "url", json!(secret))]),
        (
            issues.clone(),
            vec![with(issue(), "updated_at", json!(secret))],
        ),
        (
            issues.clone(),
            vec![with(issue(), "ref", json!({"backend": secret}))],
        ),
        (
            issues.clone(),
            vec![with(issue(), "ext", json!({secret: secret}))],
        ),
        (
            issues,
            vec![with(
                issue(),
                "links",
                json!([{"rel": secret, "label": secret}]),
            )],
        ),
        (
            descriptor.clone(),
            vec![json!({"key": secret, "cells": {secret: secret}})],
        ),
        (
            descriptor.clone(),
            vec![json!({"key": secret, "cells": {"n": secret}})],
        ),
        (
            descriptor.clone(),
            vec![json!({"key": secret, "cells": {"tg": [secret.repeat(10)]}})],
        ),
        (
            descriptor,
            vec![
                json!({"key": secret, "cells": {}}),
                json!({"key": secret, "cells": {}}),
            ],
        ),
        (
            series_descriptor("time"),
            vec![json!({"series": secret, "x": secret, "y": 1})],
        ),
    ];
    for (descriptor, records_in) in cases {
        let refused = refusal(records(&descriptor, records_in));
        assert!(
            !refused.summary.contains(secret),
            "the summary quotes the record: {}",
            refused.summary
        );
    }
    let envelope = json!({"type": secret, "records": []});
    assert!(!refusal(check_value(&plain("combine/log@1"), &envelope))
        .summary
        .contains(secret));
    let extra = json!({"type": "combine/log@1", "records": [], secret: 1});
    assert!(!refusal(check_value(&plain("combine/log@1"), &extra))
        .summary
        .contains(secret));
    let failed = failure(finish_run(
        registry(),
        &plain("combine/log@1"),
        &run_of(LoaderOutput::Returned(
            json!([with(log(), "level", json!(secret))]).to_string(),
        )),
    ));
    assert!(!failed.summary.contains(secret));
    assert_eq!(failed.loader_message, None);
}

#[test]
fn a_long_pointer_is_cut_at_a_whole_segment() {
    let key = "k".repeat(2_000);
    let refused = refusal(cell(json!({ key: 1 })));
    assert_eq!(refused.pointer, "/cells");
    assert!(refused.pointer.len() <= 1_024);
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer isn't a declared column"
    );
    let near = "k".repeat(1_000);
    assert_eq!(
        refusal(cell(json!({ near.clone(): 1 }))).pointer,
        format!("/cells/{near}")
    );
    // Escapes count as two bytes and are never split.
    let tilde = "~".repeat(600);
    let refused = refusal(cell(json!({ tilde: 1 })));
    assert_eq!(refused.pointer, "/cells");
    // The cap counts the pointer as a JSON string: a quotation mark or backslash is two bytes
    // there, and a control character six.
    for (key, kept) in [
        ("\"".repeat(600), false),
        ("\\".repeat(600), false),
        ("\u{1}".repeat(200), false),
        ("\"".repeat(505), true),
    ] {
        let refused = refusal(cell(json!({ key.clone(): 1 })));
        let expected = if kept {
            format!("/cells/{key}")
        } else {
            "/cells".to_owned()
        };
        assert_eq!(refused.pointer, expected);
        let encoded = serde_json::to_string(&refused.pointer).expect("a JSON string");
        assert!(encoded.len() - 2 <= 1_024, "{}", encoded.len());
    }
    let failed = failure(finish_run(
        registry(),
        &row_descriptor(),
        &run_of(LoaderOutput::Returned(
            json!([{"key": "k", "cells": {"k".repeat(2_000): 1}}]).to_string(),
        )),
    ));
    assert_eq!(failed.pointer.as_deref(), Some("/cells"));
}

fn run_with_fetch(output: &str, fetch: Option<u64>) -> LoaderRun {
    let mut trace = Trace::new();
    if let Some(unix_ms) = fetch {
        trace.note_fetch(unix_ms);
    }
    LoaderRun {
        output: LoaderOutput::Returned(output.to_owned()),
        trace,
        finished_ms: NOW,
        stream: None,
    }
}

fn finished_as_of(run: &LoaderRun) -> String {
    match finish_run(registry(), &plain("combine/log@1"), run) {
        RunReport::Valid(valid) => valid.as_of,
        RunReport::Failed(failed) => panic!("{failed:?}"),
    }
}

#[test]
fn as_of_defaults_to_the_oldest_source_fetch() {
    let oldest = NOW - 60_000;
    let mut run = run_with_fetch("[]", Some(NOW - 1_000));
    run.trace.note_fetch(oldest);
    assert_eq!(finished_as_of(&run), format_rfc3339_ms(oldest));
    let bare = run_with_fetch("{\"type\":\"combine/log@1\",\"records\":[]}", Some(oldest));
    assert_eq!(finished_as_of(&bare), format_rfc3339_ms(oldest));
    assert_eq!(
        finished_as_of(&run_with_fetch("[]", None)),
        format_rfc3339_ms(NOW)
    );
}

#[test]
fn a_fetch_after_the_finish_defaults_to_the_finish() {
    let run = run_with_fetch("[]", Some(NOW + 5_000));
    assert_eq!(finished_as_of(&run), format_rfc3339_ms(NOW));
}

#[test]
fn a_loader_as_of_may_still_be_any_time_up_to_the_finish() {
    let oldest = NOW - 60_000;
    let newer = format_rfc3339_ms(NOW - 1_000);
    let text = json!({"type": "combine/log@1", "records": [], "as_of": newer}).to_string();
    assert_eq!(finished_as_of(&run_with_fetch(&text, Some(oldest))), newer);
    let later = format_rfc3339_ms(NOW + 1_000);
    let text = json!({"type": "combine/log@1", "records": [], "as_of": later}).to_string();
    let run = run_with_fetch(&text, Some(oldest));
    let failed = failure(finish_run(registry(), &plain("combine/log@1"), &run));
    assert_eq!(failed.pointer.as_deref(), Some("/as_of"));
}

#[test]
fn finish_run_reports_a_host_validator_refusal_as_invalid_output() {
    let refused = |pointer: &str, index| {
        failure(finish_run(
            registry(),
            &plain("combine/log@1"),
            &run_of(LoaderOutput::Refused(combined::ports::RecordRefusal {
                index,
                pointer: pointer.to_owned(),
                summary: "record 2: the value at the pointer must be a string".to_owned(),
            })),
        ))
    };
    let failed = refused("/at", Some(2));
    assert_eq!(failed.code, RunErrorCode::InvalidOutput);
    assert_eq!(
        failed.summary,
        "record 2: the value at the pointer must be a string"
    );
    assert_eq!(failed.loader_message, None);
    assert_eq!(failed.index, Some(2));
    assert_eq!(failed.pointer.as_deref(), Some("/at"));

    let whole = refused("", None);
    assert_eq!(whole.index, None);
    assert_eq!(whole.pointer, None);
}

fn kind_paged_by(record: Value, key: &str) -> combined::core::Kind {
    let definition = json!({
        "version": 1, "title": "Paged", "view": {},
        "record": record,
        "paging": {"mode": "append", "key": key},
    });
    let id = KindId::new(&"p".repeat(32), &"k".repeat(32)).unwrap();
    parse_kind(id, 999_999_999, definition.to_string().as_bytes()).unwrap()
}

fn paged_text(kind: &combined::core::Kind, records: Value) -> String {
    json!({
        "type": kind.record_type_name(),
        "records": records,
        "page": {"next_cursor": null, "truncated": false},
    })
    .to_string()
}

#[test]
fn a_paged_result_must_not_repeat_its_paging_key() {
    let kind = kind_paged_by(json!({"type": "object"}), "/id");
    let refused = failure(own_report(
        &kind,
        paged_text(&kind, json!([{"id": 1}, {"id": 1}])),
    ));
    assert_eq!(refused.code, RunErrorCode::InvalidOutput);
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer.as_deref(), Some("/id"));
    assert_eq!(
        refused.summary,
        "record 1: the value at the pointer repeats the key of an earlier record"
    );
    let objects = failure(own_report(
        &kind,
        paged_text(
            &kind,
            json!([{"id": {"a": 1, "b": 2}}, {"id": {"b": 2, "a": 1}}]),
        ),
    ));
    assert_eq!(objects.index, Some(1));
    assert!(matches!(
        own_report(&kind, paged_text(&kind, json!([{"id": 1}, {"id": "1"}]))),
        RunReport::Valid(_)
    ));
}

#[test]
fn a_paged_record_must_hold_its_paging_key() {
    let kind = kind_paged_by(json!({"type": "object"}), "/id");
    let refused = failure(own_report(&kind, paged_text(&kind, json!([{"name": "x"}]))));
    assert_eq!(refused.code, RunErrorCode::InvalidOutput);
    assert_eq!(refused.index, Some(0));
    assert_eq!(refused.pointer.as_deref(), Some("/id"));
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is missing: the panel pages by this key"
    );
}

#[test]
fn a_registry_kind_pages_by_its_own_key() {
    let issues = || {
        json!([
            with(issue(), "ref", ref_with("1")),
            with(issue(), "ref", ref_with("2")),
        ])
    };
    let paged = kind_paged_by(json!("combine/issue@1"), "/url");
    let refused = failure(own_report(&paged, paged_text(&paged, issues())));
    assert_eq!(refused.code, RunErrorCode::InvalidOutput);
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer.as_deref(), Some("/url"));

    let plain = json!({"version": 1, "title": "Plain", "view": {}, "record": "combine/issue@1"});
    let id = KindId::new(&"p".repeat(32), &"k".repeat(32)).unwrap();
    let plain = parse_kind(id, 999_999_999, plain.to_string().as_bytes()).unwrap();
    assert!(matches!(
        own_report(&plain, issues().to_string()),
        RunReport::Valid(_)
    ));
}

/// What the run of a page's loader that returned `text` comes to.
fn page_run(text: impl Into<String>) -> RunReport {
    let run = run_of(LoaderOutput::Returned(text.into()));
    finish_run(registry(), &plain("combine/page@1"), &run)
}

fn page_result(records: &Value) -> String {
    json!({"type": "combine/page@1", "records": records}).to_string()
}

/// What `ctx.check` says of a page's result.
fn page_problem(text: &str) -> Option<String> {
    let schema = registry().schema(RecordType::Page);
    result_problem(schema, "combine/page@1", text)
}

#[test]
fn a_page_value_is_any_json() {
    let large = "x".repeat(600_000);
    for value in [
        Value::Null,
        json!(false),
        json!(1.5),
        json!("text"),
        json!([]),
        json!([1, [2], {"a": null}]),
        json!({"ref": 1, "ext": {"other": true}, "url": "not a url"}),
        // Neither a record's cap nor a string's.
        json!({ "text": large }),
        nested(30, json!(1)),
    ] {
        let text = page_result(&json!([value]));
        match page_run(text.clone()) {
            RunReport::Valid(valid) => {
                assert_eq!(valid.records, [value]);
                assert_eq!(valid.outcome(), ResultOutcome::Complete);
            }
            RunReport::Failed(failed) => panic!("{failed:?}"),
        }
        assert_eq!(page_problem(&text), None);
    }
    // The depth of a result still holds.
    let deep = failure(page_run(page_result(&json!([nested(31, json!(1))]))));
    assert_eq!(deep.code, RunErrorCode::InvalidOutput);
}

#[test]
fn a_page_result_is_one_value() {
    for (records, count) in [(json!([1, 2]), 2), (json!([]), 0)] {
        let text = page_result(&records);
        let failed = failure(page_run(text.clone()));
        assert_eq!(failed.code, RunErrorCode::InvalidOutput);
        assert_eq!(failed.pointer.as_deref(), Some("/records"));
        let says = format!("holds {count} records; a page's result holds exactly one, of any JSON");
        assert!(failed.summary.ends_with(&says), "{}", failed.summary);
        assert!(page_problem(&text).expect("a problem").contains(&says));
    }

    // One value in an array and an array as the value look alike.
    for bare in ["[]", "[1]", r#"[{"a":1}]"#] {
        let failed = failure(page_run(bare));
        assert_eq!(failed.code, RunErrorCode::InvalidOutput);
        let says = "an array alone isn't a page's result, since it could be the value itself: return ok(\"combine/page@1\", value)";
        assert_eq!(failed.summary, says);
        assert!(page_problem(bare).expect("a problem").contains(says));
    }

    let empty = page_result(&json!([""])).len();
    let filled = |bytes: usize| page_result(&json!(["x".repeat(bytes - empty)]));
    assert_eq!(filled(RESULT_MAX_BYTES).len(), RESULT_MAX_BYTES);
    assert!(matches!(
        page_run(filled(RESULT_MAX_BYTES)),
        RunReport::Valid(_)
    ));
    let failed = failure(page_run(filled(RESULT_MAX_BYTES + 1)));
    assert_eq!(failed.code, RunErrorCode::InvalidOutput);

    // With no value, what the loader says went wrong is the answer.
    let errors = json!({"type": "combine/page@1", "records": [],
        "errors": [{"source": "gh", "code": "source_failed", "message": "down"}]});
    let RunReport::Valid(valid) = page_run(errors.to_string()) else {
        panic!("the errors are the loader's own");
    };
    assert_eq!(valid.outcome(), ResultOutcome::EmptyWithErrors);
}

#[test]
fn nothing_but_a_run_gives_a_pages_value() {
    let refused = refusal(records(&plain("combine/page@1"), vec![json!(1)]));
    assert_eq!(
        refused.summary,
        "combine/page@1 is only for a plugin panel type that draws its own page"
    );
}

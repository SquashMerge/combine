//! The host validator, through the real loader engine: a `load` run's records are checked in the
//! isolate against the run's record schema, a kind's own or a registry type's (SPEC.md, Loader
//! output, validation pipeline step 1).

use std::{collections::BTreeMap, sync::Arc};

use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    check_result, finish_run, Descriptor, DescriptorSpec, KindRegistry, RecordType,
    RecordTypeRegistry, ResultOutcome, RunReport,
};
use combined::model::KindId;
use combined::ports::{
    LoaderEngine, LoaderEvents, LoaderOutput, LoaderRequest, LoaderRun, RecordRefusal,
    RecordSchema, RunErrorCode, WallClock,
};
use serde_json::{json, Value};

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

fn engine() -> QuickJsLoaderEngine {
    QuickJsLoaderEngine::start(LoaderLimits::default(), Arc::new(FixedClock))
}

fn request(source: &str, record_schema: Option<RecordSchema>) -> LoaderRequest {
    LoaderRequest {
        checkout: None,
        page: None,
        source: source.to_owned(),
        params: "{}".to_owned(),
        selection: None,
        allowed_cli: None,
        mcp_access: combined::ports::McpAccess::Denied,
        events: LoaderEvents::default(),
        stream_mode: combined::ports::StreamMode::Off,
        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
        record_schema,
    }
}

async fn run(source: &str, record_schema: Option<RecordSchema>) -> LoaderRun {
    engine()
        .run(request(source, record_schema))
        .await
        .expect("the engine answers")
}

fn loader(result: &str) -> String {
    format!("export default async function load(ctx) {{ return {result}; }}")
}

fn refusal(output: LoaderOutput) -> RecordRefusal {
    match output {
        LoaderOutput::Refused(refusal) => refusal,
        other => panic!("expected a refusal, got {other:?}"),
    }
}

fn notes_schema() -> RecordSchema {
    let id = KindId::parse("acme/note").expect("a valid kind id");
    KindRegistry::with_built_ins()
        .expect("the built-in kinds load")
        .register_plugin_kind(
            id,
            1,
            br#"{
                "version": 1, "title": "Note", "view": {},
                "record": {
                    "type": "object",
                    "properties": {
                        "key": { "type": "string", "minLength": 1, "maxLength": 128 },
                        "text": { "type": "string", "maxLength": 4096 }
                    },
                    "required": ["key", "text"],
                    "additionalProperties": false
                }
            }"#,
        )
        .expect("the note kind registers")
        .record_schema()
}

const KEY_SCHEMA: &str = r#"{"type":"object","properties":{"key":{"type":"string"}},"required":["key"],"additionalProperties":false}"#;

#[tokio::test]
async fn a_kind_schema_refusal_is_invalid_output_with_its_index_and_pointer() {
    let schema = RecordSchema::Kind {
        record_type: "acme/note@1".to_owned(),
        schema: Arc::from(KEY_SCHEMA),
    };
    let done = run(
        &loader(r#"{ type: "acme/note@1", records: [{ key: "a" }, { key: 2 }, {}], extra: true }"#),
        Some(schema.clone()),
    )
    .await;
    let refused = refusal(done.output);
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer, "/key");
    assert_eq!(
        refused.summary,
        "record 1: the value at the pointer must be a string"
    );
    let wrong_type = run(
        &loader(r#"{ type: "other", records: [{ key: 2 }] }"#),
        Some(schema),
    )
    .await;
    assert!(matches!(wrong_type.output, LoaderOutput::Returned(_)));
}

#[tokio::test]
async fn a_registry_type_refusal_reports_what_the_check_after_the_run_reports() {
    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        y_axis: None,
        plugin: None,
    })
    .expect("a valid descriptor");
    let source = loader(r#"[{ at: 5, text: "x" }]"#);
    let checked = run(
        &source,
        Some(RecordSchema::Registry("combine/log@1".to_owned())),
    )
    .await;
    assert!(matches!(checked.output, LoaderOutput::Refused(_)));
    let unchecked = run(&source, None).await;
    let (RunReport::Failed(with), RunReport::Failed(without)) = (
        finish_run(registry, &descriptor, &checked),
        finish_run(registry, &descriptor, &unchecked),
    ) else {
        panic!("both runs fail");
    };
    assert_eq!(with, without);
    assert_eq!(with.index, Some(0));
    assert_eq!(with.pointer.as_deref(), Some("/at"));
}

#[tokio::test]
async fn a_kind_from_the_registry_runs_with_its_own_record_schema() {
    let schema = notes_schema();
    assert!(matches!(schema, RecordSchema::Kind { .. }));
    let valid = run(
        &loader(r#"[{ key: "k", text: "t" }]"#),
        Some(schema.clone()),
    )
    .await;
    assert_eq!(
        valid.output,
        LoaderOutput::Returned(r#"[{"key":"k","text":"t"}]"#.to_owned())
    );
    let missing = refusal(
        run(&loader(r#"[{ key: "k" }]"#), Some(schema.clone()))
            .await
            .output,
    );
    assert_eq!(
        (missing.index, missing.pointer.as_str()),
        (Some(0), "/text")
    );
    let extra = refusal(
        run(
            &loader(r#"[{ key: "k", text: "t", x: 1 }]"#),
            Some(schema.clone()),
        )
        .await
        .output,
    );
    assert_eq!((extra.index, extra.pointer.as_str()), (Some(0), "/x"));
    let long_text = refusal(
        run(
            &loader(r#"[{ key: "k", text: "t".repeat(4097) }]"#),
            Some(schema),
        )
        .await
        .output,
    );
    assert_eq!(
        (long_text.index, long_text.pointer.as_str()),
        (Some(0), "/text")
    );
    assert_eq!(
        long_text.summary,
        "record 0: the value at the pointer is 4097 bytes of JSON text; the limit is 4096"
    );
}

#[tokio::test]
async fn a_valid_result_is_returned_unchanged_with_a_record_schema() {
    let source = loader(r#"[{ at: "2023-11-14T22:00:00Z", text: "hello" }]"#);
    let with = run(
        &source,
        Some(RecordSchema::Registry("combine/log@1".to_owned())),
    )
    .await;
    let without = run(&source, None).await;
    assert_eq!(with.output, without.output);
    assert_eq!(
        with.output,
        LoaderOutput::Returned(r#"[{"at":"2023-11-14T22:00:00Z","text":"hello"}]"#.to_owned())
    );
}

#[tokio::test]
async fn detail_count_is_decided_after_isolate_record_checks() {
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    let registry = RecordTypeRegistry::shipped().unwrap();
    let engine = engine();
    for (name, items) in fixture {
        let ty = RecordType::from_name(&name).unwrap();
        let descriptor = Descriptor::of_kind(ty, None, None);
        let source_error = json!({"source": "detail", "code": "not_found", "message": "Missing"});
        for (count, errors, outcome) in [
            (0, vec![], Some(ResultOutcome::Complete)),
            (1, vec![], Some(ResultOutcome::Complete)),
            (2, vec![], None),
            (0, vec![source_error], Some(ResultOutcome::EmptyWithErrors)),
        ] {
            let raw =
                json!({"type": name, "records": items[..count], "errors": errors}).to_string();
            let done = engine
                .run(request(&loader(&raw), Some(ty.record_schema())))
                .await
                .unwrap();
            assert_eq!(done.output, LoaderOutput::Returned(raw), "{name}: {count}");
            match (finish_run(registry, &descriptor, &done), outcome) {
                (RunReport::Valid(valid), Some(expected)) => {
                    assert_eq!(valid.outcome(), expected);
                    assert_eq!(valid.records, items[..count]);
                    assert_eq!(valid.errors, errors);
                }
                (RunReport::Failed(failure), None) => {
                    assert_eq!(failure.code, RunErrorCode::InvalidOutput);
                    assert_eq!(failure.index, None);
                    assert_eq!(failure.pointer.as_deref(), Some("/records"));
                    assert!(
                        failure.summary.contains("at most one record"),
                        "{failure:?}"
                    );
                }
                (report, expected) => panic!("{name}: expected {expected:?}, got {report:?}"),
            }
        }
    }
}

fn issue_detail(comment_count: usize) -> Value {
    let comment = json!({
        "author": "dev", "created_at": "2026-01-01T00:00:00Z", "body_markdown": "c".repeat(16_384),
    });
    json!({
        "issue": {
            "ref": {"backend": "github", "site": "github.com", "scope": "o/r", "id": "1"},
            "title": "Issue", "state": "Open", "native_state": "open",
            "url": "https://github.com/o/r/issues/1", "assignees": [], "labels": [],
            "updated_at": "2026-01-01T00:00:00Z",
        },
        "body_markdown": "b".repeat(65_536), "comments": vec![comment; comment_count],
    })
}

#[tokio::test]
async fn a_large_valid_detail_passes_the_isolate_and_post_run_checks() {
    let registry = RecordTypeRegistry::shipped().unwrap();
    let ty = RecordType::IssueDetail;
    let raw = json!({"type": ty.name(), "records": [issue_detail(3)]}).to_string();
    assert!(raw.len() > 102_400);
    let done = run(&loader(&raw), Some(ty.record_schema())).await;
    assert_eq!(done.output, LoaderOutput::Returned(raw));
    assert!(matches!(
        finish_run(registry, &Descriptor::of_kind(ty, None, None), &done),
        RunReport::Valid(result) if result.records.len() == 1
    ));
}

#[tokio::test]
async fn a_registry_schema_fault_in_the_isolate_precedes_the_post_run_compact_cap() {
    let registry = RecordTypeRegistry::shipped().unwrap();
    let ty = RecordType::IssueDetail;
    let descriptor = Descriptor::of_kind(ty, None, None);
    let mut record = issue_detail(12);
    let size = record.to_string().len();
    assert!(size > 262_144);
    record["comments"][0]["created_at"] = json!("2026-02-30T00:00:00Z");
    assert_eq!(record.to_string().len(), size);
    let raw = json!({"type": ty.name(), "records": [record]}).to_string();
    assert!(raw.len() <= 983_040);
    let source = loader(&raw);
    let unchecked = run(&source, None).await;
    assert_eq!(unchecked.output, LoaderOutput::Returned(raw.clone()));
    let checked = run(&source, Some(ty.record_schema())).await;
    let RunReport::Failed(failure) = finish_run(registry, &descriptor, &checked) else {
        panic!("the checked result must fail");
    };
    assert_eq!(failure.index, Some(0));
    assert_eq!(failure.pointer.as_deref(), Some("/comments/0/created_at"));
    let direct = check_result(registry, &descriptor, &raw, checked.finished_ms).unwrap_err();
    assert_eq!((direct.index, direct.pointer.as_str()), (Some(0), ""));
    assert_eq!(
        direct.summary,
        format!("record 0 is {size} bytes of JSON; a record holds at most 262144")
    );
}

#[tokio::test]
async fn a_diff_with_no_patch_truncation_flag_is_refused_in_the_isolate() {
    let done = run(
        &loader(r#"[{path:"src/lib.rs",status:"Modified",binary:false,additions:0,deletions:0,patch:""}]"#),
        Some(RecordType::Diff.record_schema()),
    )
    .await;
    let refused = refusal(done.output);
    assert_eq!(
        (refused.index, refused.pointer.as_str()),
        (Some(0), "/truncated")
    );
    assert_eq!(
        refused.summary,
        "record 0: the value at the pointer is required"
    );
}

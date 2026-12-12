//! The host validator, through the real loader engine: a `load` run's records are checked in the
//! isolate against the run's record schema, a kind's own or a registry type's (SPEC.md, Loader
//! output, validation pipeline step 1).

use std::sync::Arc;

use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::core::{
    finish_run, Descriptor, DescriptorSpec, KindRegistry, RecordTypeRegistry, RunReport,
};
use combined::model::KindId;
use combined::ports::{
    LoaderEngine, LoaderEvents, LoaderOutput, LoaderRequest, LoaderRun, RecordRefusal,
    RecordSchema, WallClock,
};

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
        page: None,
        source: source.to_owned(),
        params: "{}".to_owned(),
        selection: None,
        allowed_cli: None,
        events: LoaderEvents::default(),
        may_stream: false,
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
    let id = KindId::parse("combine/placeholder-notes").expect("a valid kind id");
    KindRegistry::with_built_ins()
        .expect("the built-in kinds load")
        .resolve(&id)
        .expect("the placeholder kind is built in")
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
        run(&loader(r#"[{ key: "k", text: "t", x: 1 }]"#), Some(schema))
            .await
            .output,
    );
    assert_eq!((extra.index, extra.pointer.as_str()), (Some(0), "/x"));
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

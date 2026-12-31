//! The limits on a schema a kind brings (D13), and the host validator's step-1 check of a
//! result's records (SPEC.md, Panel kinds and Loader output).

use combined::core::{
    check_result, check_result_records, Descriptor, DescriptorSpec, RecordType, RecordTypeRegistry,
    Schema, SchemaRefusal, SchemaRoot,
};
use serde_json::{json, Value};

fn limited(schema: Value) -> Result<(), SchemaRefusal> {
    Schema::from_value_limited(schema, SchemaRoot::Object)
        .map(|_| ())
        .map_err(|error| error.refusal)
}

fn any(schema: Value) -> Result<(), (String, SchemaRefusal)> {
    Schema::from_value_limited(schema, SchemaRoot::Any)
        .map(|_| ())
        .map_err(|e| (e.pointer, e.refusal))
}

#[test]
fn a_schema_of_16384_compact_bytes_loads_and_one_more_is_refused() {
    let with_title = |length: usize| json!({"type": "object", "title": "x".repeat(length)});
    let base = serde_json::to_string(&with_title(0)).unwrap().len();
    let exact = with_title(16_384 - base);
    assert_eq!(serde_json::to_string(&exact).unwrap().len(), 16_384);
    assert!(limited(exact).is_ok());
    let over = with_title(16_384 - base + 1);
    assert_eq!(limited(over), Err(SchemaRefusal::TooLarge(16_385)));

    let pretty = json!({"type": "object", "title": "x".repeat(16_384 - base)});
    let text = serde_json::to_string_pretty(&pretty).unwrap();
    assert!(text.len() > 16_384);
    assert!(limited(serde_json::from_str(&text).unwrap()).is_ok());

    assert_eq!(
        SchemaRefusal::TooLarge(16_385).to_string(),
        "is 16385 bytes of compact JSON text; a schema holds at most 16384"
    );
}

fn nested_properties(levels: usize) -> Value {
    let mut node = json!({"type": "string"});
    for _ in 1..levels {
        node = json!({"type": "object", "properties": {"a": node}});
    }
    node
}

fn nested_items(levels: usize) -> Value {
    let mut node = json!({"type": "string"});
    for _ in 1..levels {
        node = json!({"type": "array", "items": node});
    }
    node
}

#[test]
fn sixteen_subschemas_deep_loads_and_seventeen_is_refused() {
    let root = |node: Value| json!({"type": "object", "properties": {"a": node}});
    assert!(limited(root(nested_properties(15))).is_ok());
    assert_eq!(
        limited(root(nested_properties(16))),
        Err(SchemaRefusal::TooDeep)
    );
    assert!(limited(root(nested_items(15))).is_ok());
    assert_eq!(limited(root(nested_items(16))), Err(SchemaRefusal::TooDeep));
    assert!(any(nested_items(16)).is_ok());
    let (pointer, refusal) = any(nested_items(17)).unwrap_err();
    assert_eq!(refusal, SchemaRefusal::TooDeep);
    assert_eq!(pointer, "/items".repeat(16));
    assert_eq!(
        SchemaRefusal::TooDeep.to_string(),
        "nests subschemas deeper than 16"
    );
}

#[test]
fn sixty_four_properties_load_and_sixty_five_are_refused() {
    let with = |count: usize| {
        let properties: serde_json::Map<String, Value> = (0..count)
            .map(|at| (format!("p{at}"), json!({"type": "string"})))
            .collect();
        json!({"type": "object", "properties": properties})
    };
    assert!(limited(with(64)).is_ok());
    let refusal = limited(with(65)).unwrap_err();
    assert_eq!(refusal, SchemaRefusal::TooManyProperties(65));
    assert_eq!(
        refusal.to_string(),
        "has 65 properties; a schema object holds at most 64"
    );
}

#[test]
fn sixty_four_enum_values_load_and_sixty_five_are_refused() {
    let with = |count: usize| {
        let values: Vec<usize> = (0..count).collect();
        json!({"type": "object", "properties": {"a": {"enum": values}}})
    };
    assert!(limited(with(64)).is_ok());
    let refusal = limited(with(65)).unwrap_err();
    assert_eq!(refusal, SchemaRefusal::TooManyEnumValues(65));
    assert_eq!(refusal.to_string(), "lists 65 enum values; the limit is 64");
}

#[test]
fn a_1024_byte_pattern_loads_and_1025_is_refused() {
    let with = |length: usize| {
        let pattern = format!("^{}$", "a".repeat(length - 2));
        json!({"type": "object", "properties": {"a": {"type": "string", "pattern": pattern}}})
    };
    assert!(limited(with(1_024)).is_ok());
    let refusal = limited(with(1_025)).unwrap_err();
    assert_eq!(refusal, SchemaRefusal::PatternTooLong(1_025));
    assert_eq!(
        refusal.to_string(),
        "pattern is 1025 bytes; the limit is 1024"
    );
}

#[test]
fn a_pattern_with_lookaround_or_a_backreference_is_refused() {
    for pattern in ["^(?=a)a$", "^(?!a)b$", "^(?<=a)b$", "^(a)\\1$"] {
        let schema = json!({"type": "object", "properties": {"a": {"pattern": pattern}}});
        assert!(
            matches!(limited(schema), Err(SchemaRefusal::Pattern(_))),
            "{pattern}"
        );
    }
}

#[test]
fn a_record_schema_root_must_be_object_typed() {
    for root in [
        json!({"type": "string"}),
        json!({}),
        json!({"type": ["object", "null"]}),
    ] {
        assert_eq!(limited(root), Err(SchemaRefusal::RootNotObject));
    }
    assert_eq!(limited(json!([])), Err(SchemaRefusal::NotAnObject));
    assert!(limited(json!({"type": "object"})).is_ok());
    assert!(any(json!({"type": "string"})).is_ok());
    assert!(any(json!({})).is_ok());
    assert_eq!(
        SchemaRefusal::RootNotObject.to_string(),
        "must have type object at its root"
    );
}

#[test]
fn the_shipped_registry_loads_unlimited_as_before() {
    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    for record_type in RecordType::ALL {
        Schema::load(record_type.schema_text()).expect("loads without limits");
        let _ = registry.schema(record_type);
    }
    let deep = nested_properties(20);
    assert!(Schema::from_value(deep.clone()).is_ok());
    assert_eq!(
        Schema::from_value_limited(deep, SchemaRoot::Any)
            .unwrap_err()
            .refusal,
        SchemaRefusal::TooDeep
    );
}

fn log_schema() -> Schema {
    Schema::load(RecordType::Log.schema_text()).expect("the log schema loads")
}

fn good() -> Value {
    json!({"at": "2023-11-14T22:13:20Z", "text": "hi"})
}

fn bad() -> Value {
    json!({"at": 5, "text": "hi"})
}

const LOG: &str = "combine/log@1";

#[test]
fn check_result_records_reports_the_first_record_its_schema_refuses() {
    let schema = log_schema();
    let array = json!([good(), bad(), {"at": 6}]).to_string();
    let refused = check_result_records(&schema, LOG, &array).unwrap_err();
    assert_eq!(refused.index, Some(1));
    assert_eq!(refused.pointer, "/at");
    assert_eq!(
        refused.summary,
        "record 1: the value at the pointer must be a string"
    );
    let envelope =
        json!({"type": LOG, "records": [bad()], "as_of": "2999-01-01T00:00:00Z"}).to_string();
    let refused = check_result_records(&schema, LOG, &envelope).unwrap_err();
    assert_eq!(refused.index, Some(0));
    assert_eq!(refused.pointer, "/at");
    assert!(check_result_records(&schema, LOG, &json!([good()]).to_string()).is_ok());
}

#[test]
fn check_result_records_leaves_an_envelope_of_another_type_to_the_checks_after_the_run() {
    let schema = log_schema();
    for envelope in [
        json!({"type": "combine/issue@1", "records": [bad()]}),
        json!({"records": [bad()]}),
        json!({"type": 5, "records": [bad()]}),
    ] {
        assert!(check_result_records(&schema, LOG, &envelope.to_string()).is_ok());
    }
    assert!(check_result_records(&schema, LOG, "5").is_ok());
    assert!(check_result_records(&schema, LOG, &json!({"type": LOG}).to_string()).is_ok());
}

#[test]
fn check_result_records_leaves_text_over_the_result_caps_to_the_checks_after_the_run() {
    let schema = log_schema();
    let over_bytes = json!([bad(), "x".repeat(combined::core::RESULT_MAX_BYTES)]).to_string();
    assert!(check_result_records(&schema, LOG, &over_bytes).is_ok());
    let deep = format!("[{}{}]", "[".repeat(32), "]".repeat(32));
    assert!(check_result_records(&schema, LOG, &deep).is_ok());
    let deep_bad = format!("[{}, {}0{}]", bad(), "[".repeat(32), "]".repeat(32));
    assert!(check_result_records(&schema, LOG, &deep_bad).is_ok());
}

#[test]
fn check_result_records_leaves_text_that_isnt_json_to_the_checks_after_the_run() {
    let schema = log_schema();
    for text in ["", "[", "not json", "[1,]", "\"\\ud800\""] {
        assert!(check_result_records(&schema, LOG, text).is_ok(), "{text}");
    }
}

#[test]
fn check_result_records_agrees_with_check_result_for_a_single_fault_registry_result() {
    let registry = RecordTypeRegistry::shipped().expect("the shipped schemas load");
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: LOG,
        paging: None,
        columns: None,
        x_axis: None,
        y_axis: None,
        plugin: None,
    })
    .expect("a valid descriptor");
    let schema = registry.schema(RecordType::Log);
    let texts = [
        json!([good(), {"at": "2023-11-14T22:13:20Z", "text": 5}]),
        json!([{"at": "2023-11-14T22:13:20Z", "text": "hi", "x": 1}]),
        json!({"type": LOG, "records": [{"text": "hi"}]}),
    ];
    for value in texts {
        let text = value.to_string();
        let after = check_result(registry, &descriptor, &text, 1_700_000_000_000)
            .expect_err("the result is refused");
        let before = check_result_records(schema, LOG, &text).expect_err("the record is refused");
        assert_eq!(before, after, "{text}");
    }
}

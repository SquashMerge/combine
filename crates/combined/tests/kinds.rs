//! The kind model: ids, the registry, the built-in kinds, the kind file's metamodel and the
//! hashes (SPEC.md, Panel kinds).

use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use combined::core::{
    canonical_json, parse_kind, sha256_hex, Kind, KindError, KindRecord, KindRefusal, KindRegistry,
    RegisterRefusal, Schema, BUILT_IN_KINDS, BUILT_IN_KIND_MAJOR, KIND_FILE_MAX_BYTES,
};
use combined::core::{PagingMode, RecordType};
use combined::model::{valid_kind_name, KindId, KindRef};
use combined::ports::RecordSchema;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn id(text: &str) -> KindId {
    KindId::parse(text).expect("a valid kind id")
}

fn parse(value: &Value) -> Result<Kind, KindError> {
    parse_kind(id("acme/sprint"), 1, value.to_string().as_bytes())
}

fn base() -> Value {
    json!({"version": 1, "title": "T", "record": "combine/issue@1", "view": {}})
}

fn refusal(value: &Value) -> String {
    parse(value).expect_err("a kind error").to_string()
}

fn with(member: &str, value: Value) -> Value {
    let mut kind = base();
    kind[member] = value;
    kind
}

fn without(member: &str) -> Value {
    let mut kind = base();
    kind.as_object_mut().expect("an object").remove(member);
    kind
}

fn registry() -> KindRegistry {
    KindRegistry::with_built_ins().expect("the built-in kinds pass the metamodel")
}

fn built_in(name: &str) -> std::sync::Arc<Kind> {
    registry()
        .resolve(&id(&format!("combine/{name}")))
        .expect("built in")
}

#[test]
fn a_kind_id_is_plugin_slash_kind() {
    for text in ["combine/issues", "acme/sprint", "a/b", "a-1/b-2", "acme/x1"] {
        let parsed = id(text);
        assert_eq!(parsed.to_string(), text);
        assert_eq!(KindId::parse(&parsed.to_string()), Some(parsed));
    }
    let parsed = id("acme/sprint");
    assert_eq!((parsed.plugin(), parsed.kind()), ("acme", "sprint"));
    assert!(id("combine/x").is_built_in());
    assert!(!parsed.is_built_in());
    assert_eq!(parsed.record_type_name(2), "acme/sprint@2");
    let long = "a".repeat(33);
    let ok_long = "a".repeat(32);
    assert!(KindId::parse(&format!("{ok_long}/{ok_long}")).is_some());
    for text in [
        "Combine/x",
        "combine/X",
        "combine/x_y",
        "combine/",
        "/x",
        "combine",
        "a/b/c",
        "combine/-x",
        "combine/1x",
        &format!("combine/{long}"),
        &format!("{long}/x"),
    ] {
        assert_eq!(KindId::parse(text), None, "{text}");
    }
    assert!(valid_kind_name("a-b9") && !valid_kind_name(""));
}

#[test]
fn kind_reference_grammar() {
    for text in [
        "combine@1/issues",
        "acme@12/sprint",
        "a-1@0/b-2",
        "acme@999999999/x",
    ] {
        let parsed = KindRef::parse(text).unwrap();
        assert_eq!(parsed.to_string(), text);
        assert_eq!(KindRef::parse(&parsed.to_string()), Some(parsed));
    }
    let parsed = KindRef::parse("acme@3/sprint").unwrap();
    assert_eq!(
        (parsed.plugin.as_str(), parsed.major, parsed.kind.as_str()),
        ("acme", 3, "sprint")
    );
    assert_eq!(parsed.id(), id("acme/sprint"));
    for text in [
        "acme/sprint",
        "acme@/sprint",
        "acme@1",
        "acme@1/",
        "@1/x",
        "acme@01/x",
        "acme@-1/x",
        "acme@1000000000/x",
        "acme@x/x",
        "Acme@1/x",
        "acme@1/X",
        "acme@1/a/b",
        "acme@1@2/x",
        "ac_me@1/x",
        "acme@1/x_y",
    ] {
        assert_eq!(KindRef::parse(text), None, "{text}");
    }
}

#[test]
fn every_built_in_kind_resolves_by_its_id() {
    let registry = registry();
    for (name, _) in BUILT_IN_KINDS {
        let kind_id = id(&format!("combine/{name}"));
        let kind = registry.resolve(&kind_id).expect("resolves");
        assert_eq!(kind.id(), &kind_id);
        assert_eq!(kind.major(), BUILT_IN_KIND_MAJOR);
    }
}

#[test]
fn a_registered_plugin_kind_resolves() {
    let mut registry = registry();
    let own = json!({"version": 1, "title": "T", "view": {},
        "record": {"type": "object", "properties": {"a": {"type": "string"}}}});
    let registered = registry
        .register_plugin_kind(id("acme/sprint"), 2, own.to_string().as_bytes())
        .expect("registers");
    assert_eq!(registered.record_type_name(), "acme/sprint@2");
    let resolved = registry.resolve(&id("acme/sprint")).expect("resolves");
    assert_eq!(resolved.kind_hash(), registered.kind_hash());
    let issues = registry
        .register_plugin_kind(id("acme/issues"), 1, base().to_string().as_bytes())
        .expect("registers");
    assert_eq!(issues.record_type_name(), "combine/issue@1");
}

#[test]
fn an_unknown_id_is_not_found() {
    let error = registry().resolve(&id("acme/none")).expect_err("unknown");
    assert_eq!(
        error.to_string(),
        "the kind acme/none isn't built in or registered"
    );
}

#[test]
fn no_plugin_kind_registers_in_combine() {
    let mut registry = registry();
    let before: Vec<_> = registry.kinds().map(|kind| kind.id().clone()).collect();
    let first = id(&format!("combine/{}", BUILT_IN_KINDS[0].0));
    for reserved in [id("combine/anything"), first] {
        let error = registry
            .register_plugin_kind(reserved.clone(), 1, base().to_string().as_bytes())
            .expect_err("reserved");
        assert_eq!(error, RegisterRefusal::Reserved(reserved.clone()));
        assert_eq!(
            error.to_string(),
            format!("the kind {reserved} is in the reserved combine/ namespace")
        );
    }
    let after: Vec<_> = registry.kinds().map(|kind| kind.id().clone()).collect();
    assert_eq!(before, after);
}

#[test]
fn a_second_registration_of_one_id_is_refused() {
    let mut registry = registry();
    let bytes = base().to_string();
    registry
        .register_plugin_kind(id("acme/sprint"), 1, bytes.as_bytes())
        .expect("registers");
    let error = registry
        .register_plugin_kind(id("acme/sprint"), 1, bytes.as_bytes())
        .expect_err("a duplicate");
    assert_eq!(
        error.to_string(),
        "the kind acme/sprint is already registered"
    );
    let invalid = registry
        .register_plugin_kind(id("acme/other"), 1, b"[]")
        .expect_err("invalid");
    assert!(matches!(invalid, RegisterRefusal::Invalid(_)));
    assert_eq!(
        invalid.to_string(),
        "the kind acme/other isn't a JSON object"
    );
}

#[test]
fn the_kind_hash_is_sha256_of_the_canonical_definition() {
    let kind = parse(&base()).expect("parses");
    let text = r#"{"record":"combine/issue@1","title":"T","version":1,"view":{}}"#;
    assert_eq!(canonical_json(kind.definition()), text);
    let expected: String = Sha256::digest(text.as_bytes())
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    assert_eq!(kind.kind_hash(), expected);
    assert_eq!(kind.kind_hash(), sha256_hex(text));
}

#[test]
fn the_contract_hash_holds_paging_record_selection_with_absent_members_null() {
    let kind = parse(&base()).expect("parses");
    let text = r#"{"paging":null,"record":"combine/issue@1","selection":null}"#;
    assert_eq!(kind.contract_hash(), sha256_hex(text));
}

#[test]
fn whitespace_and_key_order_change_neither_hash() {
    let one = r#"{"version":1,"title":"T","record":"combine/issue@1","view":{"a":1,"b":2},
        "paging":{"mode":"append","key":"/ref"}}"#;
    let two = r#"{
        "view": {"b": 2, "a": 1},
        "paging": {"key": "/ref", "mode": "append"},
        "record": "combine/issue@1", "title": "T", "version": 1 }"#;
    let one = parse_kind(id("acme/x"), 1, one.as_bytes()).expect("parses");
    let two = parse_kind(id("acme/x"), 1, two.as_bytes()).expect("parses");
    assert_eq!(one.kind_hash(), two.kind_hash());
    assert_eq!(one.contract_hash(), two.contract_hash());
}

#[test]
fn a_title_description_or_view_edit_changes_only_the_kind_hash() {
    let original = parse(&base()).expect("parses");
    for edited in [
        with("title", json!("Other")),
        with("description", json!("d")),
        with("view", json!({"a": 1})),
    ] {
        let kind = parse(&edited).expect("parses");
        assert_ne!(kind.kind_hash(), original.kind_hash());
        assert_eq!(kind.contract_hash(), original.contract_hash());
    }
}

#[test]
fn a_record_selection_or_paging_edit_changes_both_hashes() {
    let original = parse(&base()).expect("parses");
    for edited in [
        with("record", json!("combine/pull_request@1")),
        with("selection", json!({"reads": "a"})),
        with("paging", json!({"mode": "append", "key": "/ref"})),
    ] {
        let kind = parse(&edited).expect("parses");
        assert_ne!(kind.kind_hash(), original.kind_hash());
        assert_ne!(kind.contract_hash(), original.contract_hash());
    }
}

#[test]
fn canonical_json_writes_keys_in_byte_order_at_every_level() {
    let value: Value =
        serde_json::from_str(r#"{"é":"x","a":{"d":0.1,"c":[true,null,"é"]},"B":1}"#).expect("json");
    assert_eq!(
        canonical_json(&value),
        r#"{"B":1,"a":{"c":[true,null,"é"],"d":0.1},"é":"x"}"#
    );
}

fn padded(length: usize) -> Vec<u8> {
    let head = br#"{"version":1,"title":"T","record":"combine/issue@1","view":{}}"#;
    let mut bytes = head.to_vec();
    bytes.resize(length, b' ');
    bytes
}

#[test]
fn a_kind_file_of_65536_bytes_loads_and_one_byte_more_is_refused() {
    assert!(parse_kind(id("acme/x"), 1, &padded(KIND_FILE_MAX_BYTES)).is_ok());
    let error = parse_kind(id("acme/x"), 1, &padded(KIND_FILE_MAX_BYTES + 1)).expect_err("big");
    assert_eq!(
        error.to_string(),
        "the kind acme/x is 65537 bytes; a kind file holds at most 65536"
    );
}

#[test]
fn a_kind_file_of_32_levels_loads_and_33_is_refused() {
    let nested = |levels: usize| {
        let mut view = json!(1);
        for _ in 1..levels {
            view = json!([view]);
        }
        with("view", view)
    };
    assert!(parse(&nested(32)).is_ok());
    let error = parse(&nested(33)).expect_err("deep");
    assert_eq!(
        error.to_string(),
        "the kind acme/sprint isn't strict JSON: nested deeper than 32 levels"
    );
}

#[test]
fn a_repeated_key_is_refused() {
    for text in [
        r#"{"version":1,"version":1,"title":"T","record":"combine/issue@1","view":{}}"#,
        r#"{"version":1,"title":"T","record":"combine/issue@1","view":{"a":1,"a":2}}"#,
    ] {
        let error = parse_kind(id("acme/x"), 1, text.as_bytes()).expect_err("repeated");
        assert!(matches!(
            error.refusal,
            KindRefusal::Strict(combined::model::StrictJsonError::DuplicateKey { .. })
        ));
        assert!(error
            .to_string()
            .starts_with("the kind acme/x isn't strict JSON: repeated key"));
    }
}

#[test]
fn text_that_isnt_json_is_refused() {
    for text in ["", "nope", "{", "{} {}"] {
        let error = parse_kind(id("acme/x"), 1, text.as_bytes()).expect_err("not json");
        assert!(matches!(error.refusal, KindRefusal::Strict(_)), "{text}");
    }
    for text in ["[]", "1", "null", "\"x\""] {
        let error = parse_kind(id("acme/x"), 1, text.as_bytes()).expect_err("not an object");
        assert_eq!(error.to_string(), "the kind acme/x isn't a JSON object");
    }
}

#[test]
fn the_kind_file_shape_is_closed() {
    let mut kind = base();
    kind["extra"] = json!(1);
    assert_eq!(
        refusal(&kind),
        "the kind acme/sprint has /extra, which a kind file doesn't take"
    );
    let mut kind = base();
    kind["a~b/c"] = json!(1);
    assert!(refusal(&kind).contains("/a~0b~1c"));
    let text = r#"{"zeta":1,"alpha":1,"version":2}"#;
    let error = parse_kind(id("acme/x"), 1, text.as_bytes()).expect_err("unknown first");
    assert_eq!(
        error.refusal,
        KindRefusal::UnknownMember("/zeta".to_owned())
    );
    let mut full = base();
    full["description"] = json!("d");
    let full = parse(&full).expect("parses");
    assert_eq!(full.description(), Some("d"));
    assert_eq!(full.title(), "T");
}

#[test]
fn each_required_member_is_needed() {
    for member in ["version", "title", "record", "view"] {
        assert_eq!(
            refusal(&without(member)),
            format!("the kind acme/sprint needs /{member}")
        );
    }
    assert_eq!(
        refusal(&with("title", json!(1))),
        "the kind acme/sprint: /title must be a string"
    );
    assert_eq!(
        refusal(&with("description", json!(1))),
        "the kind acme/sprint: /description must be a string"
    );
    let text = r#"{"version":1,"title":"T"}"#;
    let error = parse_kind(id("acme/x"), 1, text.as_bytes()).expect_err("no record");
    assert_eq!(error.refusal, KindRefusal::Missing("/record".to_owned()));
}

#[test]
fn version_must_be_1() {
    for version in [json!(2), json!(0), json!("1"), json!(1.5), json!(null)] {
        assert_eq!(
            refusal(&with("version", version)),
            "the kind acme/sprint: /version must be 1"
        );
    }
}

#[test]
fn record_names_a_registry_type_or_is_an_object_rooted_schema() {
    for name in [
        "combine/issue@1",
        "combine/pull_request@1",
        "combine/check@1",
        "combine/log@1",
        "combine/issue_detail@1",
        "combine/pull_request_detail@1",
        "combine/diff@1",
        "combine/object@1",
    ] {
        let kind = parse(&with("record", json!(name))).expect("parses");
        assert_eq!(kind.record_type_name(), name);
        assert!(matches!(kind.record(), KindRecord::Registry(_)));
    }
    // A page's value isn't a record a View could show.
    assert_eq!(
        refusal(&with("record", json!("combine/page@1"))),
        refusal(&with("record", json!("combine/nope@1")))
    );
    let own = json!({"type": "object", "properties": {"a": {"type": "string"}}});
    let kind = parse(&with("record", own.clone())).expect("parses");
    assert!(matches!(kind.record(), KindRecord::Own(_)));
    assert_eq!(kind.record_type_name(), "acme/sprint@1");
    assert_eq!(
        refusal(&with("record", json!({"type": "string"}))),
        "the kind acme/sprint: /record: must have type object at its root"
    );
    assert_eq!(
        refusal(&with("record", json!({"type": "object", "x": 1}))),
        "the kind acme/sprint: /record: x isn't in the schema subset"
    );
    for wrong in [json!(1), json!([]), json!(null), json!(true)] {
        assert_eq!(
            refusal(&with("record", wrong)),
            "the kind acme/sprint: /record must be a registry record type's name or a schema object"
        );
    }
}

#[test]
fn an_unknown_record_type_name_is_refused() {
    for name in ["combine/nope@1", "combine/issue@2", "combine/issue", ""] {
        assert_eq!(
            refusal(&with("record", json!(name))),
            "the kind acme/sprint: /record names no registry record type"
        );
    }
}

fn sel_schema() -> Value {
    json!({"type": "string"})
}

#[test]
fn selection_sets_value_and_schema_go_together() {
    let full = json!({"sets": "a", "value": "/x", "schema": sel_schema()});
    let kind = parse(&with("selection", full.clone())).expect("parses");
    let selection = kind.selection().expect("a selection");
    assert_eq!(selection.sets(), Some("a"));
    assert_eq!(selection.value(), Some("/x"));
    assert!(selection.schema().is_some());
    assert_eq!(selection.reads(), None);
    for member in ["sets", "value", "schema"] {
        let mut partial = full.clone();
        partial.as_object_mut().expect("object").remove(member);
        assert_eq!(
            refusal(&with("selection", partial)),
            "the kind acme/sprint: /selection needs sets, value and schema together"
        );
    }
    assert!(parse(&with("selection", json!({}))).is_ok());
}

#[test]
fn selection_sets_and_reads_one_key_each() {
    let both = json!({"sets": "a", "value": "/x", "schema": sel_schema(), "reads": "b"});
    let kind = parse(&with("selection", both)).expect("parses");
    let selection = kind.selection().expect("a selection");
    assert_eq!(
        (selection.sets(), selection.reads()),
        (Some("a"), Some("b"))
    );
    let only_reads = parse(&with("selection", json!({"reads": "b"}))).expect("parses");
    assert_eq!(only_reads.selection().expect("selection").sets(), None);
}

#[test]
fn selection_keys_follow_the_key_grammar() {
    let wanted = "a key: a-z, 0-9 and _, 1 to 64 bytes, starting with a letter";
    let long = "a".repeat(65);
    for good in ["a", "a_1", &"a".repeat(64)] {
        assert!(
            parse(&with("selection", json!({"reads": good}))).is_ok(),
            "{good}"
        );
    }
    for bad in ["", "A", "1a", "a-b", "_a", long.as_str()] {
        assert_eq!(
            refusal(&with("selection", json!({"reads": bad}))),
            format!("the kind acme/sprint: /selection/reads must be {wanted}")
        );
        let sets = json!({"sets": bad, "value": "/x", "schema": sel_schema()});
        assert_eq!(
            refusal(&with("selection", sets)),
            format!("the kind acme/sprint: /selection/sets must be {wanted}")
        );
    }
    assert!(refusal(&with("selection", json!({"reads": 1}))).contains("/selection/reads must be"));
}

#[test]
fn selection_value_and_paging_key_are_json_pointers() {
    for good in ["", "/", "/a", "/a/b", "/~0", "/~1x", "/a~0~1"] {
        let sel = json!({"sets": "a", "value": good, "schema": sel_schema()});
        assert!(parse(&with("selection", sel)).is_ok(), "{good}");
        assert!(parse(&with("paging", json!({"mode": "append", "key": good}))).is_ok());
    }
    for bad in ["a", "~", "/~", "/~2", "x/y", "/a~"] {
        let sel = json!({"sets": "a", "value": bad, "schema": sel_schema()});
        assert_eq!(
            refusal(&with("selection", sel)),
            "the kind acme/sprint: /selection/value must be a JSON pointer"
        );
        assert_eq!(
            refusal(&with("paging", json!({"mode": "append", "key": bad}))),
            "the kind acme/sprint: /paging/key must be a JSON pointer"
        );
    }
}

#[test]
fn a_selection_schema_may_have_any_root() {
    for schema in [
        json!({"type": "string"}),
        json!({}),
        json!({"type": "integer"}),
    ] {
        let sel = json!({"sets": "a", "value": "/x", "schema": schema});
        assert!(parse(&with("selection", sel)).is_ok());
    }
    let sel = json!({"sets": "a", "value": "/x", "schema": {"type": "string", "x": 1}});
    assert_eq!(
        refusal(&with("selection", sel)),
        "the kind acme/sprint: /selection/schema: x isn't in the schema subset"
    );
    let sel = json!({"sets": "a", "value": "/x", "schema": []});
    assert_eq!(
        refusal(&with("selection", sel)),
        "the kind acme/sprint: /selection/schema: isn't an object"
    );
}

#[test]
fn paging_mode_is_append_or_snapshot() {
    let append = parse(&with("paging", json!({"mode": "append", "key": "/k"}))).expect("parses");
    assert_eq!(append.paging().expect("paging").mode, PagingMode::Append);
    let snapshot =
        parse(&with("paging", json!({"mode": "snapshot", "key": "/k"}))).expect("parses");
    let paging = snapshot.paging().expect("paging");
    assert_eq!(
        (paging.mode, paging.key.as_str()),
        (PagingMode::Snapshot, "/k")
    );
    for bad in [json!("Append"), json!("page"), json!(1)] {
        assert_eq!(
            refusal(&with("paging", json!({"mode": bad, "key": "/k"}))),
            "the kind acme/sprint: /paging/mode must be append or snapshot"
        );
    }
    assert_eq!(
        refusal(&with("paging", json!({"key": "/k"}))),
        "the kind acme/sprint needs /paging/mode"
    );
    assert_eq!(
        refusal(&with("paging", json!({"mode": "append"}))),
        "the kind acme/sprint needs /paging/key"
    );
    assert_eq!(
        refusal(&with("paging", json!([]))),
        "the kind acme/sprint: /paging must be an object"
    );
}

#[test]
fn selection_and_paging_are_closed() {
    assert_eq!(
        refusal(&with("selection", json!({"reads": "a", "extra": 1}))),
        "the kind acme/sprint has /selection/extra, which a kind file doesn't take"
    );
    assert_eq!(
        refusal(&with(
            "paging",
            json!({"mode": "append", "key": "/k", "extra": 1})
        )),
        "the kind acme/sprint has /paging/extra, which a kind file doesn't take"
    );
    assert_eq!(
        refusal(&with("selection", json!("a"))),
        "the kind acme/sprint: /selection must be an object"
    );
}

#[test]
fn view_is_any_json_value() {
    for view in [
        json!({}),
        json!([]),
        json!(1),
        json!("x"),
        json!(null),
        json!({"a": [1]}),
    ] {
        let kind = parse(&with("view", view.clone())).expect("parses");
        assert_eq!(kind.view(), Some(&view));
    }
}

#[test]
fn a_kind_naming_row_or_series_is_a_kind_error_with_the_d47_text() {
    let mut registry = registry();
    for (name, record_type) in [
        ("combine/row@1", RecordType::Row),
        ("combine/series@1", RecordType::Series),
    ] {
        let text = format!(
            "the kind acme/sprint names {name}, which needs columns or x_axis that a kind can't declare in M4"
        );
        let kind = with("record", json!(name));
        let error = parse(&kind).expect_err("descriptor dependent");
        assert_eq!(error.refusal, KindRefusal::DescriptorDependent(record_type));
        assert_eq!(error.to_string(), text);
        let registered = registry
            .register_plugin_kind(id("acme/sprint"), 1, kind.to_string().as_bytes())
            .expect_err("refused");
        assert_eq!(registered.to_string(), text);
    }
}

#[test]
fn the_built_in_table_is_every_json_file_under_core_kinds() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src/core/kinds");
    let mut stems = BTreeSet::new();
    for entry in fs::read_dir(dir).expect("the kinds directory") {
        let path = entry.expect("an entry").path();
        if path.extension().is_some_and(|ext| ext == "json") {
            stems.insert(
                path.file_stem()
                    .expect("a stem")
                    .to_string_lossy()
                    .into_owned(),
            );
        }
    }
    let table: BTreeSet<String> = BUILT_IN_KINDS
        .iter()
        .map(|(name, _)| (*name).to_owned())
        .collect();
    assert_eq!(stems, table);
    assert_eq!(table.len(), BUILT_IN_KINDS.len());
}

#[test]
fn there_is_no_top_level_kinds_directory() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    assert!(!root.join("kinds").exists());
    assert!(!Path::new(env!("CARGO_MANIFEST_DIR")).join("kinds").exists());
}

#[test]
fn every_registry_holds_the_built_in_kinds() {
    let mut first = registry();
    first
        .register_plugin_kind(id("acme/sprint"), 1, base().to_string().as_bytes())
        .expect("registers");
    let second = registry();
    assert!(second.resolve(&id("acme/sprint")).is_err());
    for registry in [&first, &second] {
        let ids: BTreeSet<String> = registry
            .kinds()
            .filter(|kind| kind.id().is_built_in())
            .map(|kind| kind.id().to_string())
            .collect();
        let table: BTreeSet<String> = BUILT_IN_KINDS
            .iter()
            .map(|(name, _)| format!("combine/{name}"))
            .collect();
        assert_eq!(ids, table);
    }
}

#[test]
fn every_built_in_kind_passes_the_metamodel() {
    for (name, text) in BUILT_IN_KINDS {
        let kind = parse_kind(
            id(&format!("combine/{name}")),
            BUILT_IN_KIND_MAJOR,
            text.as_bytes(),
        )
        .unwrap_or_else(|error| panic!("{error}"));
        assert_eq!(kind.kind_hash().len(), 64);
        assert_eq!(kind.contract_hash().len(), 64);
    }
}

#[test]
fn starter_kinds_keep_their_record_selection_and_paging_contracts() {
    enum Selection {
        Reads(&'static str),
        Sets(&'static str),
        None,
    }
    let cases = [
        ("branch-review", RecordType::Diff, Selection::None, None),
        (
            "checks",
            RecordType::Check,
            Selection::Reads("selected_pr"),
            None,
        ),
        (
            "diff",
            RecordType::Diff,
            Selection::Reads("selected_pr"),
            Some((PagingMode::Append, "/path")),
        ),
        (
            "issue-detail",
            RecordType::IssueDetail,
            Selection::Reads("selected_issue"),
            None,
        ),
        (
            "issue-list",
            RecordType::Issue,
            Selection::Sets("selected_issue"),
            Some((PagingMode::Snapshot, "/ref")),
        ),
        (
            "pr-detail",
            RecordType::PullRequestDetail,
            Selection::Reads("selected_pr"),
            None,
        ),
        (
            "pr-list",
            RecordType::PullRequest,
            Selection::Sets("selected_pr"),
            Some((PagingMode::Snapshot, "/ref")),
        ),
    ];
    assert_eq!(
        BUILT_IN_KINDS.map(|(name, _)| name),
        cases.each_ref().map(|(name, ..)| *name)
    );

    let registry = registry();
    for (name, record, selection, paging) in cases {
        let id = id(&format!("combine/{name}"));
        let kind = registry.resolve(&id).expect("starter kind is built in");
        assert_eq!(kind.id(), &id);
        assert_eq!(kind.major(), 1, "{name}");
        assert_eq!(kind.description(), None, "{name}");
        assert_eq!(kind.record_schema(), record.record_schema(), "{name}");
        assert_eq!(
            kind.paging()
                .map(|paging| (paging.mode, paging.key.as_str())),
            paging,
            "{name}"
        );

        if matches!(selection, Selection::None) {
            assert!(kind.selection().is_none(), "{name}");
            continue;
        }
        let actual = kind.selection().expect("a starter kind selection contract");
        match selection {
            Selection::None => unreachable!("handled above"),
            Selection::Reads(key) => {
                assert_eq!(actual.reads(), Some(key), "{name}");
                assert_eq!((actual.sets(), actual.value()), (None, None), "{name}");
                assert!(actual.schema().is_none(), "{name}");
            }
            Selection::Sets(key) => {
                assert_eq!(
                    (actual.sets(), actual.value()),
                    (Some(key), Some("/ref")),
                    "{name}"
                );
                assert_eq!(actual.reads(), None, "{name}");
                let schema: Value = serde_json::from_str(record.schema_text()).unwrap();
                let expected = schema
                    .pointer("/properties/ref")
                    .expect("registry Ref schema");
                assert_eq!(
                    canonical_json(actual.schema().expect("selection schema").json()),
                    canonical_json(expected),
                    "{name}"
                );
            }
        }
    }
    for retired in ["combine/placeholder-issues", "combine/placeholder-notes"] {
        assert!(registry.resolve(&id(retired)).is_err(), "{retired}");
    }
}

#[test]
fn a_kind_gives_its_record_schema() {
    assert_eq!(
        built_in("issue-list").record_schema(),
        RecordSchema::Registry("combine/issue@1".to_owned())
    );
    let own = parse(&with(
        "record",
        json!({
            "type": "object",
            "properties": { "text": { "type": "string" } },
            "required": ["text"],
            "additionalProperties": false
        }),
    ))
    .expect("a kind with its own schema");
    let KindRecord::Own(schema) = own.record() else {
        panic!("acme/sprint has its own schema");
    };
    let text = canonical_json(schema.json());
    assert_eq!(
        own.record_schema(),
        RecordSchema::Kind {
            record_type: "acme/sprint@1".to_owned(),
            schema: text.as_str().into(),
        }
    );
    let reloaded: Value = serde_json::from_str(&text).expect("json");
    assert!(Schema::from_value(reloaded).is_ok());
    assert_eq!(
        RecordType::Issue.record_schema(),
        RecordSchema::Registry("combine/issue@1".to_owned())
    );
}

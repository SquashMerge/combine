//! The `combine` CLI repeats `combined`'s kind file metamodel (`parse_kind`, the schema subset's
//! limited load, canonical JSON and the two hashes). Each case here runs one kind file through
//! both crates and requires the same answer: accepted with the same hashes, or refused with the
//! same message.

use combine_cli::kinds as cli;
use combined::core as daemon;
use combined::model::KindId as DaemonKindId;
use serde_json::{json, Value};

/// A kind file's outcome: its kind and contract hashes, or the refusal's message.
type Outcome = Result<(String, String), String>;

fn daemon_outcome(major: u32, bytes: &[u8]) -> Outcome {
    let id = DaemonKindId::new("acme", "list").expect("a valid id");
    daemon::parse_kind(id, major, bytes)
        .map(|kind| (kind.kind_hash().to_owned(), kind.contract_hash().to_owned()))
        .map_err(|error| error.to_string())
}

fn cli_outcome(major: u32, bytes: &[u8]) -> Outcome {
    let id = cli::KindId::new("acme", "list").expect("a valid id");
    cli::parse_kind(id, major, bytes)
        .map(|kind| (kind.kind_hash().to_owned(), kind.contract_hash().to_owned()))
        .map_err(|error| error.to_string())
}

/// Requires both crates to answer alike and returns the answer.
fn alike(name: &str, bytes: &[u8]) -> Outcome {
    let daemon = daemon_outcome(1, bytes);
    let cli = cli_outcome(1, bytes);
    assert_eq!(cli, daemon, "{name}: the crates disagree");
    cli
}

fn bytes(value: &Value) -> Vec<u8> {
    serde_json::to_vec(value).expect("JSON text")
}

fn accepts(name: &str, value: &Value) {
    let outcome = alike(name, &bytes(value));
    assert!(
        outcome.is_ok(),
        "{name}: expected acceptance, got {outcome:?}"
    );
}

/// Requires both crates to refuse with a message that holds `fragment`.
fn refuses_raw(name: &str, kind_file: &[u8], fragment: &str) {
    match alike(name, kind_file) {
        Ok(_) => panic!("{name}: expected a refusal"),
        Err(message) => assert!(
            message.contains(fragment),
            "{name}: `{message}` lacks `{fragment}`"
        ),
    }
}

fn refuses(name: &str, value: &Value, fragment: &str) {
    refuses_raw(name, &bytes(value), fragment);
}

fn base() -> Value {
    json!({
        "version": 1,
        "title": "Acme list",
        "record": "combine/issue@1",
        "selection": {"sets": "selected_issue", "value": "/ref", "schema": {"type": "object"}},
        "paging": {"mode": "snapshot", "key": "/ref"},
        "view": {}
    })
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

/// An object schema nesting `depth` levels of subschemas, the root counting as 1. Levels past
/// the second nest through `items`, so the JSON stays inside the strict parse's depth limit.
fn nested(depth: usize) -> Value {
    let mut schema = json!({"type": "object"});
    for _ in 2..depth {
        schema = json!({"type": "array", "items": schema});
    }
    if depth < 2 {
        return schema;
    }
    json!({"type": "object", "properties": {"a": schema}})
}

#[test]
fn both_parse_every_kind_file_alike() {
    // Accepted: the brief's fixture kinds and their variations.
    accepts("acme/list", &base());
    accepts(
        "acme/prs",
        &json!({
            "version": 1,
            "title": "Acme list",
            "record": "combine/pull_request@1",
            "selection": {"sets": "selected_pr", "value": "/ref", "schema": {"type": "object"}},
            "paging": {"mode": "snapshot", "key": "/ref"},
            "view": {}
        }),
    );
    accepts(
        "jira/detail",
        &json!({
            "version": 1,
            "title": "Issue detail",
            "record": "combine/issue@1",
            "selection": {"reads": "selected_issue"},
            "view": {}
        }),
    );
    accepts("a description", &with("description", json!("Why")));
    accepts("no selection", &without("selection"));
    accepts("no paging", &without("paging"));
    accepts(
        "an append paging",
        &with("paging", json!({"mode": "append", "key": ""})),
    );
    accepts(
        "an own record schema",
        &with(
            "record",
            json!({"type": "object", "properties": {"key": {"type": "string"}}}),
        ),
    );
    accepts("16 levels deep", &with("record", nested(16)));

    // The checks before the members: size and strict JSON.
    let mut padded = bytes(&base());
    padded.resize(65_537, b' ');
    refuses_raw("65,537 bytes", &padded, "is 65537 bytes");
    padded.truncate(65_536);
    assert!(alike("65,536 bytes", &padded).is_ok());
    refuses_raw("bad JSON", b"{", "isn't strict JSON");
    refuses_raw(
        "a repeated key",
        br#"{"version":1,"version":1}"#,
        "repeated key",
    );
    refuses_raw("not an object", b"[]", "isn't a JSON object");

    // Members outside the shape, before any other check.
    refuses_raw(
        "an unknown root member beats a missing version",
        br#"{"zzz":1}"#,
        "has /zzz",
    );
    refuses(
        "an unknown root member",
        &with("extra", json!(1)),
        "has /extra, which a kind file doesn't take",
    );
    refuses(
        "an unknown selection member",
        &with("selection", json!({"nope": 1})),
        "has /selection/nope",
    );
    refuses(
        "an unknown paging member",
        &with("paging", json!({"mode": "append", "key": "", "x": 1})),
        "has /paging/x",
    );
    refuses_raw("an escaped member", br#"{"a/b~":1}"#, "has /a~1b~0");

    // Missing members.
    refuses("no version", &without("version"), "needs /version");
    refuses("no title", &without("title"), "needs /title");
    refuses("no record", &without("record"), "needs /record");
    refuses("no view", &without("view"), "needs /view");
    refuses(
        "no paging mode",
        &with("paging", json!({"key": "/k"})),
        "needs /paging/mode",
    );
    refuses(
        "no paging key",
        &with("paging", json!({"mode": "append"})),
        "needs /paging/key",
    );

    // The version.
    refuses(
        "version 2",
        &with("version", json!(2)),
        "/version must be 1",
    );
    refuses(
        "a string version",
        &with("version", json!("1")),
        "/version must be 1",
    );

    // Wrong types, each pointer.
    refuses(
        "a numeric title",
        &with("title", json!(1)),
        "/title must be a string",
    );
    refuses(
        "a numeric description",
        &with("description", json!(1)),
        "/description must be a string",
    );
    refuses(
        "a numeric record",
        &with("record", json!(1)),
        "/record must be a registry record type's name or a schema object",
    );
    refuses(
        "a string selection",
        &with("selection", json!("x")),
        "/selection must be an object",
    );
    refuses(
        "a bad selection key",
        &with(
            "selection",
            json!({"sets": "Bad", "value": "/v", "schema": {"type": "object"}}),
        ),
        "/selection/sets must be a key",
    );
    refuses(
        "a bad selection value",
        &with(
            "selection",
            json!({"sets": "k", "value": "no-slash", "schema": {"type": "object"}}),
        ),
        "/selection/value must be a JSON pointer",
    );
    refuses(
        "a bad selection reads",
        &with("selection", json!({"reads": 1})),
        "/selection/reads must be a key",
    );
    refuses(
        "a string paging",
        &with("paging", json!("x")),
        "/paging must be an object",
    );
    refuses(
        "a bad paging mode",
        &with("paging", json!({"mode": "x", "key": ""})),
        "/paging/mode must be append or snapshot",
    );
    refuses(
        "a bad paging key",
        &with("paging", json!({"mode": "append", "key": "~2"})),
        "/paging/key must be a JSON pointer",
    );

    // The record.
    refuses(
        "an unknown record type",
        &with("record", json!("combine/nope@1")),
        "/record names no registry record type",
    );
    refuses(
        "row needs a descriptor",
        &with("record", json!("combine/row@1")),
        "names combine/row@1, which needs columns or x_axis",
    );
    refuses(
        "series needs a descriptor",
        &with("record", json!("combine/series@1")),
        "names combine/series@1, which needs columns or x_axis",
    );

    // Schemas, under the limits.
    refuses(
        "a record schema that isn't an object type",
        &with("record", json!({"type": "string"})),
        "/record: must have type object at its root",
    );
    refuses(
        "17 levels deep",
        &with("record", nested(17)),
        "nests subschemas deeper than 16",
    );
    let properties: serde_json::Map<String, Value> = (0..65)
        .map(|n| (format!("p{n}"), json!({"type": "string"})))
        .collect();
    refuses(
        "65 properties",
        &with(
            "record",
            json!({"type": "object", "properties": properties}),
        ),
        "has 65 properties",
    );
    let values: Vec<Value> = (0..65).map(|n| json!(n)).collect();
    refuses(
        "65 enum values",
        &with(
            "record",
            json!({"type": "object", "properties": {"a": {"enum": values}}}),
        ),
        "lists 65 enum values",
    );
    refuses(
        "a 1,025-byte pattern",
        &with(
            "record",
            json!({"type": "object", "properties": {"a": {"pattern": "a".repeat(1_025)}}}),
        ),
        "pattern is 1025 bytes",
    );
    accepts(
        "a 1,024-byte pattern",
        &with(
            "record",
            json!({"type": "object", "properties": {"a": {"pattern": "a".repeat(1_024)}}}),
        ),
    );
    refuses(
        "a lookaround pattern",
        &with(
            "record",
            json!({"type": "object", "properties": {"a": {"pattern": "(?=a)a"}}}),
        ),
        "pattern doesn't compile",
    );
    refuses(
        "a schema over 16,384 bytes",
        &with(
            "record",
            json!({"type": "object", "title": "t".repeat(16_400)}),
        ),
        "bytes of compact JSON text",
    );
    refuses(
        "a $ref",
        &with("record", json!({"type": "object", "$ref": "#"})),
        "$ref isn't in the schema subset",
    );
    refuses(
        "an unknown keyword",
        &with("record", json!({"type": "object", "oneOf": []})),
        "oneOf isn't in the schema subset",
    );
    refuses(
        "a bad keyword value",
        &with("record", json!({"type": "object", "required": [1]})),
        "required has a value the subset refuses",
    );
    refuses(
        "a selection schema that isn't an object",
        &with(
            "selection",
            json!({"sets": "k", "value": "/v", "schema": []}),
        ),
        "/selection/schema: isn't an object",
    );
    refuses(
        "a selection schema 17 levels deep",
        &with(
            "selection",
            json!({"sets": "k", "value": "/v", "schema": nested(17)}),
        ),
        "/selection/schema",
    );
    accepts(
        "a selection schema of any type",
        &with(
            "selection",
            json!({"sets": "k", "value": "/v", "schema": {"type": "string"}}),
        ),
    );

    // Selection members that go together.
    refuses(
        "sets without value and schema",
        &with("selection", json!({"sets": "k"})),
        "/selection needs sets, value and schema together",
    );
    refuses(
        "schema without sets and value",
        &with("selection", json!({"schema": {"type": "object"}})),
        "/selection needs sets, value and schema together",
    );

    // The first failure is the same one in both crates.
    refuses(
        "size beats everything",
        &with("title", json!("x".repeat(70_000))),
        "is ",
    );
    refuses(
        "version beats title",
        &json!({"version": 2, "title": 1, "record": 1, "view": {}}),
        "/version must be 1",
    );
    refuses(
        "record beats selection",
        &{
            let mut kind = with("record", json!(1));
            kind["selection"] = json!("x");
            kind
        },
        "/record must be",
    );
    refuses(
        "selection beats paging",
        &{
            let mut kind = with("selection", json!("x"));
            kind["paging"] = json!("x");
            kind
        },
        "/selection must be an object",
    );
    refuses(
        "paging beats a missing view",
        &{
            let mut kind = without("view");
            kind["paging"] = json!("x");
            kind
        },
        "/paging must be an object",
    );
}

#[test]
fn both_hash_the_same_kind_alike_whatever_its_member_order() {
    let reordered = br#"{"view":{},"paging":{"key":"/ref","mode":"snapshot"},"selection":{"schema":{"type":"object"},"value":"/ref","sets":"selected_issue"},"record":"combine/issue@1","title":"Acme list","version":1}"#;
    let ordered = alike("ordered", &bytes(&base())).expect("accepted");
    let other = alike("reordered", reordered).expect("accepted");
    assert_eq!(ordered, other);
    let changed_view =
        alike("a changed view", &bytes(&with("view", json!({"a": 1})))).expect("accepted");
    assert_ne!(ordered.0, changed_view.0, "the kind hash covers the view");
    assert_eq!(ordered.1, changed_view.1, "the contract hash doesn't");
}

#[test]
fn both_parse_the_built_in_kind_files_alike() {
    let files = daemon::BUILT_IN_KINDS;
    let dir = format!("{}/../combined/src/core/kinds", env!("CARGO_MANIFEST_DIR"));
    let mut on_disk: Vec<String> = std::fs::read_dir(&dir)
        .expect("the built-in kinds folder")
        .map(|entry| entry.expect("a folder entry").file_name())
        .filter_map(|file| file.to_str()?.strip_suffix(".json").map(str::to_owned))
        .collect();
    on_disk.sort();
    let mut compiled: Vec<String> = files.iter().map(|(name, _)| (*name).to_owned()).collect();
    compiled.sort();
    assert_eq!(
        compiled, on_disk,
        "every kind file is compiled in, and no other"
    );
    for (name, text) in files {
        let outcome = alike(name, text.as_bytes());
        assert!(outcome.is_ok(), "{name}: {outcome:?}");
        let from_disk = std::fs::read(format!(
            "{}/../combined/src/core/kinds/{name}.json",
            env!("CARGO_MANIFEST_DIR")
        ))
        .expect("a built-in kind file");
        assert_eq!(from_disk, text.as_bytes(), "{name}");
    }
}

#[test]
fn the_cli_record_types_are_the_daemons() {
    let daemon_names: Vec<&str> = daemon::RecordType::ALL
        .iter()
        .map(|record_type| record_type.name())
        // Only a panel type that draws its own page returns it, and no plugin names it.
        .filter(|name| *name != "combine/page@1")
        .collect();
    assert_eq!(cli::RECORD_TYPES.to_vec(), daemon_names);
    for name in [
        "combine/issue_detail@1",
        "combine/pull_request_detail@1",
        "combine/diff@1",
        "combine/object@1",
    ] {
        alike(name, &bytes(&with("record", json!(name)))).expect("a registry kind");
    }
}

#[test]
fn the_cli_kind_name_grammar_is_the_daemons() {
    for name in [
        "a",
        "list",
        "a-b",
        "a1",
        "1a",
        "-a",
        "A",
        "a_b",
        "",
        &"a".repeat(32),
        &"a".repeat(33),
    ] {
        assert_eq!(
            cli::valid_kind_name(name),
            combined::model::valid_kind_name(name),
            "{name}"
        );
    }
}

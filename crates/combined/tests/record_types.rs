//! The record-type registry, the schema subset it is checked with, and the descriptor rules
//! (SPEC.md, Loader output).

use combined::core::{
    check_result, format_rfc3339_ms, parse_rfc3339_ms, valid_url, ColumnSpec, Descriptor,
    DescriptorRefusal, DescriptorSpec, PagingMode, RecordType, RecordTypeRegistry, Schema,
    SchemaRefusal, XAxis, CHECK_STATES, ISSUE_STATES, PULL_REQUEST_STATES, RECORD_MAX_BYTES,
    SCHEMA_KEYWORDS,
};
use serde_json::{json, Value};

const SHIPPED: [(&str, &str); 12] = [
    ("row", include_str!("../src/core/records/schemas/row.json")),
    (
        "issue",
        include_str!("../src/core/records/schemas/issue.json"),
    ),
    (
        "pull_request",
        include_str!("../src/core/records/schemas/pull_request.json"),
    ),
    (
        "check",
        include_str!("../src/core/records/schemas/check.json"),
    ),
    ("log", include_str!("../src/core/records/schemas/log.json")),
    (
        "series",
        include_str!("../src/core/records/schemas/series.json"),
    ),
    (
        "issue_detail",
        include_str!("../src/core/records/schemas/issue_detail.json"),
    ),
    (
        "pull_request_detail",
        include_str!("../src/core/records/schemas/pull_request_detail.json"),
    ),
    (
        "diff",
        include_str!("../src/core/records/schemas/diff.json"),
    ),
    (
        "object",
        include_str!("../src/core/records/schemas/object.json"),
    ),
    (
        "page",
        include_str!("../src/core/records/schemas/page.json"),
    ),
    (
        "envelope",
        include_str!("../src/core/records/schemas/envelope.json"),
    ),
];

fn registry() -> &'static RecordTypeRegistry {
    RecordTypeRegistry::shipped().expect("the shipped schemas load")
}

fn schema(text: &str) -> Schema {
    Schema::load(text).expect("a schema in the subset")
}

/// The pointer and message of the first violation of `value`, or `None` when it passes.
fn violation(schema: &Schema, value: Value) -> Option<(String, String)> {
    schema
        .validate(&value)
        .err()
        .map(|violation| (violation.pointer, violation.message))
}

fn texts(value: &Value) -> Vec<&str> {
    value
        .as_array()
        .expect("an array")
        .iter()
        .map(|item| item.as_str().expect("a string"))
        .collect()
}

#[test]
fn the_registry_holds_the_types_in_order() {
    let registry = registry();
    let names = [
        "combine/row@1",
        "combine/issue@1",
        "combine/pull_request@1",
        "combine/check@1",
        "combine/log@1",
        "combine/series@1",
        "combine/issue_detail@1",
        "combine/pull_request_detail@1",
        "combine/diff@1",
        "combine/object@1",
        "combine/page@1",
    ];
    assert_eq!(RecordType::ALL.len(), names.len());
    for (at, record_type) in RecordType::ALL.into_iter().enumerate() {
        assert_eq!(record_type.name(), names[at]);
        assert_eq!(record_type.short(), SHIPPED[at].0);
        assert_eq!(registry.lookup(names[at]), Some(record_type));
        assert_eq!(RecordType::from_name(names[at]), Some(record_type));
        assert_eq!(
            registry.schema(record_type).json(),
            schema(SHIPPED[at].1).json()
        );
        assert_eq!(
            record_type.record_max_bytes_override(),
            (6..9).contains(&at).then_some(262_144),
            "{}",
            names[at]
        );
    }
    let flags: Vec<(bool, bool, bool)> = RecordType::ALL
        .into_iter()
        .map(|t| (t.is_table(), t.has_ref(), t.has_links()))
        .collect();
    assert_eq!(
        flags,
        [
            (true, false, false),
            (true, true, true),
            (true, true, true),
            (true, true, false),
            (false, false, false),
            (false, false, false),
            (false, false, true),
            (false, false, true),
            (false, false, false),
            (false, false, false),
            (false, false, false),
        ]
    );
    assert_eq!(
        registry.envelope().json()["required"],
        json!(["type", "records"])
    );
}

#[test]
fn an_unknown_name_is_not_a_type() {
    for name in [
        "",
        "row",
        "combine/row",
        "combine/row@2",
        "Combine/row@1",
        "combine/row@1 ",
        "combine/envelope@1",
    ] {
        assert_eq!(registry().lookup(name), None, "{name:?}");
        assert_eq!(RecordType::from_name(name), None, "{name:?}");
    }
}

#[test]
fn every_shipped_schema_loads_in_the_subset() {
    assert_eq!(SHIPPED.len(), RecordType::ALL.len() + 1);
    for (name, text) in SHIPPED {
        let loaded = Schema::load(text).unwrap_or_else(|error| panic!("{name}: {error}"));
        // A page's value is any JSON.
        let root = (name != "page").then(|| json!("object"));
        assert_eq!(loaded.json().get("type"), root.as_ref(), "{name}");
        assert!(!text.contains("$ref"), "{name}");
    }
    assert_eq!(SCHEMA_KEYWORDS.len(), 18);
}

#[test]
fn the_subset_refuses_ref_and_unknown_keywords() {
    let table: [(&str, &str, SchemaRefusal); 14] = [
        ("{", "", SchemaRefusal::NotJson),
        ("true", "", SchemaRefusal::NotAnObject),
        ("[]", "", SchemaRefusal::NotAnObject),
        (r##"{"$ref":"#/x"}"##, "", SchemaRefusal::Ref),
        (
            r##"{"type":"object","properties":{"a":{"type":"array","items":{"$ref":"#/x"}}}}"##,
            "/properties/a/items",
            SchemaRefusal::Ref,
        ),
        (
            r#"{"oneOf":[{"type":"string"}]}"#,
            "",
            SchemaRefusal::Keyword("oneOf".to_owned()),
        ),
        (
            r#"{"x-combine-setting":true}"#,
            "",
            SchemaRefusal::Keyword("x-combine-setting".to_owned()),
        ),
        (
            r#"{"type":"object","additionalProperties":true}"#,
            "",
            SchemaRefusal::BadValue("additionalProperties"),
        ),
        (
            r#"{"type":"object","additionalProperties":{}}"#,
            "",
            SchemaRefusal::BadValue("additionalProperties"),
        ),
        (
            r#"{"type":"array","items":[{"type":"string"}]}"#,
            "",
            SchemaRefusal::BadValue("items"),
        ),
        (
            r#"{"type":"string","format":"email"}"#,
            "",
            SchemaRefusal::BadValue("format"),
        ),
        (r#"{"type":"date"}"#, "", SchemaRefusal::BadValue("type")),
        (
            r#"{"type":"string","minLength":-1}"#,
            "",
            SchemaRefusal::BadValue("minLength"),
        ),
        (
            r#"{"type":"object","required":[1]}"#,
            "",
            SchemaRefusal::BadValue("required"),
        ),
    ];
    for (text, pointer, refusal) in table {
        let error = Schema::load(text).expect_err(text);
        assert_eq!(error.pointer, pointer, "{text}");
        assert_eq!(error.refusal, refusal, "{text}");
        assert!(error.to_string().starts_with(pointer), "{text}");
    }
    let error = Schema::load(r#"{"type":"string","pattern":"(?=a)"}"#).expect_err("look-around");
    assert!(matches!(error.refusal, SchemaRefusal::Pattern(_)));
    assert_eq!(error.pointer, "");
    let error = Schema::load(r#"{"type":"object","properties":{"a":true}}"#).expect_err("true");
    assert_eq!(error.pointer, "/properties/a");
    assert_eq!(error.refusal, SchemaRefusal::NotAnObject);
    for keyword in SCHEMA_KEYWORDS {
        assert_ne!(keyword, "$ref");
    }
    for ok in [
        r#"{"type":["string","null"],"maxLength":4}"#,
        r#"{"type":"object","additionalProperties":false,"properties":{}}"#,
        r#"{"type":"string","format":"uri"}"#,
        r#"{"const":1,"default":2,"title":"t","description":"d"}"#,
    ] {
        Schema::load(ok).expect(ok);
    }
}

#[test]
fn the_shipped_enums_and_required_fields_are_the_proposals() {
    let registry = registry();
    let json = |t: RecordType| registry.schema(t).json().clone();
    let required = |t: RecordType| texts(&json(t)["required"]).join(",");
    assert_eq!(required(RecordType::Row), "key,cells");
    assert_eq!(
        required(RecordType::Issue),
        "ref,title,state,native_state,url,assignees,labels"
    );
    assert_eq!(
        required(RecordType::PullRequest),
        "ref,title,state,author,url,head,base,updated_at"
    );
    assert_eq!(
        required(RecordType::Check),
        "ref,name,state,native_state,url"
    );
    assert_eq!(required(RecordType::Log), "at,text");
    assert_eq!(required(RecordType::Series), "series,x,y");
    assert_eq!(
        required(RecordType::IssueDetail),
        "issue,body_markdown,comments"
    );
    assert_eq!(
        required(RecordType::PullRequestDetail),
        "pull_request,body_markdown,comments"
    );
    assert_eq!(
        required(RecordType::Diff),
        "path,status,binary,additions,deletions,patch,truncated"
    );

    let enum_of = |value: &Value| texts(&value["enum"]).join(",");
    assert_eq!(
        enum_of(&json(RecordType::Diff)["properties"]["status"]),
        "Added,Modified,Deleted,Renamed,Copied"
    );
    let issue = json(RecordType::Issue);
    assert_eq!(
        enum_of(&issue["properties"]["state"]),
        "Open,InProgress,Closed"
    );
    assert_eq!(
        enum_of(&issue["properties"]["priority"]),
        "Urgent,High,Medium,Low,None"
    );
    let pr = json(RecordType::PullRequest);
    assert_eq!(
        enum_of(&pr["properties"]["state"]),
        "Open,Draft,Merged,Closed"
    );
    assert_eq!(
        enum_of(&pr["properties"]["checks"]["properties"]["state"]),
        "Passing,Failing,Pending,None"
    );
    assert_eq!(
        enum_of(&pr["properties"]["review"]["properties"]["state"]),
        "Approved,ChangesRequested,ReviewRequired,None"
    );
    let check = json(RecordType::Check);
    assert_eq!(
        enum_of(&check["properties"]["state"]),
        "Queued,Running,Passed,Failed,Cancelled,Skipped"
    );
    assert_eq!(
        enum_of(&check["properties"]["subject"]["properties"]["type"]),
        "pull_request,commit"
    );
    let log = json(RecordType::Log);
    assert_eq!(
        enum_of(&log["properties"]["level"]),
        "error,warn,info,debug"
    );
    let link = &issue["properties"]["links"]["items"];
    assert_eq!(
        enum_of(&link["properties"]["rel"]),
        "implements,fixes,relates,blocks,blocked_by,parent,checks"
    );
    assert_eq!(
        enum_of(&link["properties"]["type"]),
        "issue,pull_request,check"
    );
    assert_eq!(link["required"], json!(["rel", "label"]));
    assert_eq!(issue["properties"]["links"]["maxItems"], 32);
    let errors = &registry.envelope().json()["properties"]["errors"]["items"];
    assert_eq!(
        enum_of(&errors["properties"]["code"]),
        "source_failed,source_timeout,auth_required,rate_limited,not_found"
    );
    assert!(json(RecordType::Row)["properties"].get("ext").is_none());
}

#[test]
fn link_states_match_the_schemas() {
    let registry = registry();
    let states = |t: RecordType| texts(&registry.schema(t).json()["properties"]["state"]["enum"]);
    assert_eq!(states(RecordType::Issue), ISSUE_STATES);
    assert_eq!(states(RecordType::PullRequest), PULL_REQUEST_STATES);
    assert_eq!(states(RecordType::Check), CHECK_STATES);
}

#[test]
fn string_lengths_count_json_text_bytes() {
    let s = schema(r#"{"type":"string","minLength":2,"maxLength":4}"#);
    assert_eq!(violation(&s, json!("ab")), None);
    assert_eq!(violation(&s, json!("abcd")), None);
    // Two bytes of UTF-8 each.
    assert_eq!(violation(&s, json!("\u{e9}\u{e9}")), None);
    assert_eq!(
        violation(&s, json!("\u{e9}\u{e9}a")).map(|v| v.1),
        Some("is 5 bytes of JSON text; the limit is 4".to_owned())
    );
    // A quote and a backslash cost 2 each.
    assert_eq!(violation(&s, json!("\"\"")), None);
    assert!(violation(&s, json!("\"\"\"")).is_some());
    assert!(violation(&s, json!("\\\\\\")).is_some());
    // A control character costs 6.
    assert_eq!(
        violation(&s, json!("\n")).map(|v| v.1),
        Some("is 6 bytes of JSON text; the limit is 4".to_owned())
    );
    assert_eq!(
        violation(&s, json!("a")).map(|v| v.1),
        Some("is 1 bytes of JSON text; the least is 2".to_owned())
    );
}

#[test]
fn keywords_apply_only_to_their_instance_types() {
    let s = schema(
        r#"{"maxLength":1,"minLength":5,"pattern":"^x$","format":"uri","minimum":10,"maximum":0,"minItems":3,"maxItems":0,"items":{"type":"string"},"required":["a"],"additionalProperties":false,"properties":{"a":{"type":"string"}}}"#,
    );
    for value in [json!(true), json!(null), json!({"a": "x"})] {
        assert_eq!(violation(&s, value.clone()), None, "{value}");
    }
    assert_eq!(
        violation(&s, json!(7)).map(|v| v.1),
        Some("must be at least 10".to_owned())
    );
    assert!(violation(&s, json!([])).is_some());
    assert_eq!(violation(&schema(r#"{"maxLength":1}"#), json!(12345)), None);
    assert_eq!(violation(&schema(r#"{"minimum":5}"#), json!("a")), None);
    assert_eq!(
        violation(&schema(r#"{"maxItems":0}"#), json!({"a":1})),
        None
    );
    assert_eq!(
        violation(&schema(r#"{"required":["a"]}"#), json!([1])),
        None
    );
}

#[test]
fn the_first_violation_follows_the_fixed_order() {
    let node = schema(r#"{"type":"string","const":"abc","enum":["abc"],"minLength":9}"#);
    assert_eq!(
        violation(&node, json!(1)).map(|v| v.1),
        Some("must be a string".to_owned())
    );
    assert_eq!(
        violation(&node, json!("zz")).map(|v| v.1),
        Some("must be \"abc\"".to_owned())
    );
    let node = schema(r#"{"enum":["a","b"],"minLength":9}"#);
    assert_eq!(
        violation(&node, json!("c")).map(|v| v.1),
        Some("must be one of a, b".to_owned())
    );
    let node = schema(
        r#"{"type":"string","minLength":3,"maxLength":1,"pattern":"^a$","format":"date-time"}"#,
    );
    assert_eq!(
        violation(&node, json!("b")).map(|v| v.1),
        Some("is 1 bytes of JSON text; the least is 3".to_owned())
    );
    let node = schema(r#"{"type":"string","pattern":"^a$","format":"date-time"}"#);
    assert_eq!(
        violation(&node, json!("b")).map(|v| v.1),
        Some("doesn't match the pattern ^a$".to_owned())
    );
    assert_eq!(
        violation(&schema(r#"{"format":"date-time"}"#), json!("b")).map(|v| v.1),
        Some("must be an RFC 3339 time".to_owned())
    );
    let node = schema(r#"{"type":"array","minItems":2,"maxItems":1,"items":{"type":"string"}}"#);
    assert_eq!(
        violation(&node, json!([1])).map(|v| v.1),
        Some("holds 1 entries; the least is 2".to_owned())
    );
    let node = schema(r#"{"type":"array","maxItems":3,"items":{"type":"string"}}"#);
    assert_eq!(
        violation(&node, json!(["a", 2, 3])),
        Some(("/1".to_owned(), "must be a string".to_owned()))
    );
    // required, then additionalProperties, then properties, with keys in byte order.
    let node = schema(
        r#"{"type":"object","required":["z","y"],"additionalProperties":false,"properties":{"a":{"type":"string"},"b":{"type":"string"},"y":{"type":"string"},"z":{"type":"string"}}}"#,
    );
    assert_eq!(
        violation(&node, json!({"a":1,"b":2,"q":1,"y":"","z":""})),
        Some(("/q".to_owned(), "isn't an allowed field".to_owned()))
    );
    assert_eq!(
        violation(&node, json!({"a":1,"b":2,"q":1})),
        Some(("/z".to_owned(), "is required".to_owned()))
    );
    assert_eq!(
        violation(&node, json!({"b":2,"a":1,"y":"","z":""})),
        Some(("/a".to_owned(), "must be a string".to_owned()))
    );
    assert_eq!(
        violation(&node, json!({"y":"","z":"","b/c":1,"a~":2})).map(|v| v.0),
        Some("/a~0".to_owned())
    );
}

#[test]
fn integers_and_numbers() {
    let integer = schema(r#"{"type":"integer","minimum":0,"maximum":10}"#);
    assert_eq!(violation(&integer, json!(3)), None);
    assert_eq!(violation(&integer, json!(3.0)), None);
    assert_eq!(violation(&integer, json!(10)), None);
    assert_eq!(violation(&integer, json!(0)), None);
    assert_eq!(
        violation(&integer, json!(2.5)).map(|v| v.1),
        Some("must be an integer".to_owned())
    );
    assert_eq!(
        violation(&integer, json!(-1)).map(|v| v.1),
        Some("must be at least 0".to_owned())
    );
    assert_eq!(
        violation(&integer, json!(11)).map(|v| v.1),
        Some("must be at most 10".to_owned())
    );
    assert!(violation(&integer, json!("3")).is_some());
    let number = schema(r#"{"type":"number","minimum":0.5}"#);
    assert_eq!(violation(&number, json!(1)), None);
    assert_eq!(violation(&number, json!(0.5)), None);
    assert_eq!(
        violation(&number, json!(0.25)).map(|v| v.1),
        Some("must be at least 0.5".to_owned())
    );
    let either = schema(r#"{"type":["string","null"]}"#);
    assert_eq!(violation(&either, json!(null)), None);
    assert_eq!(
        violation(&either, json!(1)).map(|v| v.1),
        Some("must be a string or null".to_owned())
    );
}

#[test]
fn pattern_is_unanchored_unless_the_schema_anchors_it() {
    let loose = schema(r#"{"type":"string","pattern":"b+"}"#);
    assert_eq!(violation(&loose, json!("aabbcc")), None);
    assert!(violation(&loose, json!("aacc")).is_some());
    let anchored = schema(r#"{"type":"string","pattern":"^b+$"}"#);
    assert_eq!(violation(&anchored, json!("bbb")), None);
    assert!(violation(&anchored, json!("abbb")).is_some());
    let one_line = registry().schema(RecordType::Log);
    let record = |text: &str| json!({"at":"2023-11-14T22:13:20Z","text":text});
    assert_eq!(violation(one_line, record("one line")), None);
    assert!(violation(one_line, record("two\nlines")).is_some());
    assert!(violation(one_line, record("cr\rhere")).is_some());
}

#[test]
fn urls_follow_the_url_rule() {
    for good in [
        "https://example.com",
        "http://example.com/a?b=c#d",
        "HTTPS://Example.com",
        "https://host:8080",
        "https://a?x",
        "https://example.test:65535/",
        "https://example.test:1",
        "https://user:pa%20ss@example.com/",
        "https://[::1]/",
        "https://[2001:db8::1]:8443/x",
        "https://[::]/",
        "https://[1:2:3:4:5:6:7:8]/",
        "https://[::ffff:192.0.2.1]/",
        "https://[64:ff9b::192.0.2.1]/",
        "http://127.0.0.1:8080/",
        "https://my_host.internal./a",
        "https://b\u{fc}cher.example/",
        "https://example.com/a%20b?q=a+b#frag",
        // The app's WHATWG parser (`url` 2.5.9, as `open_url` uses) accepts these, so a record
        // may hold them: an empty port, `@` in the userinfo, lax host labels, and IPv4 forms.
        "https://example.test:/",
        "https://a@b@example.com/",
        "https://exa_mple..com/",
        "https://.example.com/",
        "https://-example.com/",
        "https://example-.com/",
        "https://exa%41mple.com/",
        "https://01.2.3.4/",
        "https://1.2.3/",
    ] {
        assert!(valid_url(good), "{good}");
    }
    for bad in [
        "",
        "example.com",
        "ftp://example.com",
        "javascript:alert(1)",
        "https://",
        "https:///path",
        "https://?q",
        " https://example.com",
        "https://example.com ",
        "https://exa mple.com",
        "https://example.com/a\nb",
        "https://example.com/\u{7f}",
        "https://example.com/\u{0}",
        "\u{a0}https://example.com",
        "http:/example.com",
        "https://example.test:bad/",
        "https://example.test:65536/",
        "https://example.test:123456/",
        "https://example.test:-1/",
        "https://example.test:1:2/",
        "https://:8080/",
        "https://us er@example.com/",
        "https://example.com:8080:/",
        "https://[::1/",
        "https://[not-v6]/",
        "https://[1:2:3:4:5:6:7]/",
        "https://[1:2:3:4:5:6:7:8:9]/",
        "https://[1::2::3]/",
        "https://[12345::1]/",
        "https://[::1.2.3]/",
        "https://[1.2.3.4::]/",
        "https://[1:2:3:4:5:6:7::8]/",
        "https://1.2.3.256/",
        "https://[::1]x/",
        "https://999.1.1.1/",
        "https://example.com/a b",
        "https://example.com/a\tb",
        "https://example.com\\@evil.test/",
        "https://example.com/\u{2028}",
        "file:///etc/passwd",
        "data:text/html,hi",
        "ws://example.com/",
        "https:example.com",
        // The app's parser refuses an out-of-range IPv4 number.
        "https://0x100000000/",
        // Every `%` must start an escape of two hex digits.
        "https://us%zzer@example.com/",
        "https://example.com/%zz",
        "https://example.com/%4",
        "https://exa<mple.com/",
    ] {
        assert!(!valid_url(bad), "{bad:?}");
    }
    let uri = schema(r#"{"type":"string","format":"uri"}"#);
    assert_eq!(violation(&uri, json!("https://example.com")), None);
    assert!(violation(&uri, json!("mailto:a@b")).is_some());
}

#[test]
fn rfc3339_times_parse_and_format() {
    let parsed = [
        ("2023-11-14T22:13:20Z", Some(1_700_000_000_000)),
        ("2023-11-14t22:13:20z", Some(1_700_000_000_000)),
        ("2023-11-14T22:13:20.5Z", Some(1_700_000_000_500)),
        ("2023-11-14T22:13:20.123456Z", Some(1_700_000_000_123)),
        ("2023-11-14T23:13:20+01:00", Some(1_700_000_000_000)),
        ("2023-11-14T21:13:20-01:00", Some(1_700_000_000_000)),
        ("1970-01-01T00:00:00Z", Some(0)),
        ("2024-02-29T00:00:00Z", Some(1_709_164_800_000)),
        ("2023-12-31T23:59:60Z", Some(1_704_067_200_000)),
        ("2016-12-31T23:59:60.5Z", Some(1_483_228_800_500)),
        ("2015-06-30T23:59:60Z", Some(1_435_708_800_000)),
        ("2016-12-31T18:59:60-05:00", Some(1_483_228_800_000)),
        ("2017-01-01T00:59:60+01:00", Some(1_483_228_800_000)),
        ("2023-11-30T23:59:60Z", Some(1_701_388_800_000)),
        ("2023-11-14T12:34:60Z", None),
        ("2023-11-14T23:59:60Z", None),
        ("2023-12-31T23:58:60Z", None),
        ("2023-12-31T22:59:60Z", None),
        ("2016-12-31T23:59:60-05:00", None),
        ("2023-02-29T00:00:00Z", None),
        ("2100-02-29T00:00:00Z", None),
        ("2000-02-29T00:00:00Z", Some(951_782_400_000)),
        ("2023-13-01T00:00:00Z", None),
        ("2023-00-01T00:00:00Z", None),
        ("2023-04-31T00:00:00Z", None),
        ("2023-11-14T24:00:00Z", None),
        ("2023-11-14T22:60:00Z", None),
        ("2023-11-14T22:13:61Z", None),
        ("2023-11-14 22:13:20Z", None),
        ("2023-11-14T22:13:20", None),
        ("2023-11-14T22:13:20.Z", None),
        ("2023-11-14T22:13:20+24:00", None),
        ("2023-11-14T22:13:20+01:60", None),
        ("2023-11-14T22:13:20+0100", None),
        ("2023-11-14T22:13:20Z ", None),
        ("2023-11-14", None),
        ("", None),
    ];
    for (text, expected) in parsed {
        assert_eq!(parse_rfc3339_ms(text), expected, "{text}");
    }
    let log = registry().schema(RecordType::Log);
    let at = |at: &str| json!({"at": at, "text": "t"});
    assert_eq!(violation(log, at("2016-12-31T23:59:60Z")), None);
    assert!(violation(log, at("2023-11-14T12:34:60Z")).is_some());
    assert_eq!(
        format_rfc3339_ms(1_700_000_000_000),
        "2023-11-14T22:13:20.000Z"
    );
    assert_eq!(format_rfc3339_ms(0), "1970-01-01T00:00:00.000Z");
    assert_eq!(
        format_rfc3339_ms(1_709_164_800_007),
        "2024-02-29T00:00:00.007Z"
    );
    for ms in [
        0u64,
        1,
        86_399_999,
        951_782_400_000,
        1_700_000_000_123,
        4_102_444_800_000,
    ] {
        assert_eq!(
            parse_rfc3339_ms(&format_rfc3339_ms(ms)),
            i64::try_from(ms).ok()
        );
    }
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

fn column<'a>(id: &'a str, label: &'a str, column_type: &'a str) -> ColumnSpec<'a> {
    ColumnSpec {
        id,
        label,
        column_type,
        highlight: false,
    }
}

fn refused(spec: &DescriptorSpec<'_>) -> DescriptorRefusal {
    Descriptor::check(spec).expect_err("a refusal")
}

#[test]
fn embedded_list_schemas_and_detail_links_match_the_shipped_lists() {
    for (detail, field, list) in [
        (RecordType::IssueDetail, "issue", RecordType::Issue),
        (
            RecordType::PullRequestDetail,
            "pull_request",
            RecordType::PullRequest,
        ),
    ] {
        let properties = &registry().schema(detail).json()["properties"];
        let list_schema = registry().schema(list).json();
        let mut expected = list_schema.clone();
        if field == "issue" {
            expected["required"]
                .as_array_mut()
                .unwrap()
                .push(json!("updated_at"));
        }
        assert_eq!(&properties[field], &expected);
        assert!(texts(&properties[field]["required"]).contains(&"updated_at"));
        for name in ["links", "ext"] {
            assert_eq!(properties[name], list_schema["properties"][name]);
        }
        assert_eq!(
            properties["comments"]["items"]["required"],
            json!(["author", "created_at", "body_markdown"])
        );
    }
}

/// What a comment in a detail is known by. A loader that has neither leaves both out.
#[test]
fn a_details_comment_can_have_an_id_and_a_link() {
    for ty in [RecordType::IssueDetail, RecordType::PullRequestDetail] {
        let validator = &registry().schema(ty).json()["properties"]["comments"]["items"];
        assert_eq!(validator["additionalProperties"], json!(false));
        let mut keys: Vec<_> = validator["properties"]
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["author", "body_markdown", "created_at", "id", "url"]);
        let descriptor = Descriptor::check(&spec(ty.name())).expect("a valid descriptor");
        let check = |more: Value| {
            let mut comment =
                json!({"author": "ann", "created_at": "2026-01-01T00:00:00Z", "body_markdown": ""});
            for (key, value) in more.as_object().unwrap() {
                comment[key] = value.clone();
            }
            let record = detail_with(ty, json!([comment]));
            let envelope = json!({"type": ty.name(), "records": [record]}).to_string();
            check_result(registry(), &descriptor, &envelope, 1_800_000_000_000)
                .map_err(|e| e.pointer)
        };
        check(json!({})).expect("neither");
        check(json!({"id": "x".repeat(512), "url": "https://example.com/1"})).expect("both");
        for (more, pointer) in [
            (json!({"id": ""}), "/comments/0/id"),
            (json!({"id": "x".repeat(513)}), "/comments/0/id"),
            (json!({"id": 1}), "/comments/0/id"),
            (json!({"url": "http://example.com/1"}), "/comments/0/url"),
        ] {
            assert_eq!(check(more.clone()).expect_err("refused"), pointer, "{more}");
        }
    }
}

fn detail_with(ty: RecordType, comments: Value) -> Value {
    let reference = |id: &str| json!({"backend": "github", "site": "github.com", "scope": "acme/widgets", "id": id});
    if ty == RecordType::IssueDetail {
        return json!({"issue": {"ref": reference("1"), "title": "One", "state": "Open", "native_state": "open",
            "url": "https://github.com/acme/widgets/issues/1", "assignees": [], "labels": [],
            "updated_at": "2026-01-01T00:00:00Z"}, "body_markdown": "", "comments": comments});
    }
    json!({"pull_request": {"ref": reference("2"), "title": "Two", "state": "Open", "author": "ann",
        "url": "https://github.com/acme/widgets/pull/2", "head": "h", "base": "main",
        "updated_at": "2026-01-01T00:00:00Z"}, "body_markdown": "", "comments": comments})
}

#[test]
fn pull_request_assignees_match_the_issue_property() {
    let issue = registry().schema(RecordType::Issue).json();
    let pr = registry().schema(RecordType::PullRequest).json();
    assert_eq!(
        pr["properties"]["assignees"],
        issue["properties"]["assignees"]
    );
}

#[test]
fn pull_request_assignees_are_optional_and_bounded() {
    let base = json!({
        "ref": {"backend": "github", "site": "github.com", "scope": "o/r", "id": "1"},
        "title": "T", "state": "Draft", "author": "ada",
        "url": "https://github.com/o/r/pull/1", "head": "feature", "base": "main",
        "updated_at": "2023-11-14T22:13:20Z",
    });
    let name_at_limit = "é".repeat(2048);
    let cases = [
        ("absent", None, None),
        ("empty", Some(json!([])), None),
        ("populated", Some(json!(["ada", "lin"])), None),
        ("64 items", Some(json!(vec!["ada"; 64])), None),
        ("4096 bytes", Some(json!([&name_at_limit])), None),
        (
            "null",
            Some(Value::Null),
            Some(("/assignees", "must be an array")),
        ),
        (
            "non-array",
            Some(json!("ada")),
            Some(("/assignees", "must be an array")),
        ),
        (
            "non-string item",
            Some(json!(["ada", 1])),
            Some(("/assignees/1", "must be a string")),
        ),
        (
            "null item",
            Some(json!([null])),
            Some(("/assignees/0", "must be a string")),
        ),
        (
            "65 items",
            Some(json!(vec!["ada"; 65])),
            Some(("/assignees", "holds 65 entries; the limit is 64")),
        ),
        (
            "4097 bytes",
            Some(json!([format!("{name_at_limit}x")])),
            Some((
                "/assignees/0",
                "is 4097 bytes of JSON text; the limit is 4096",
            )),
        ),
    ];
    for (case, assignees, refusal) in cases {
        let mut pr = base.clone();
        if let Some(assignees) = assignees {
            pr["assignees"] = assignees;
        }
        let detail = json!({"pull_request": pr, "body_markdown": "", "comments": []});
        for (ty, record, prefix) in [
            (RecordType::PullRequest, pr, ""),
            (RecordType::PullRequestDetail, detail, "/pull_request"),
        ] {
            let name = ty.name();
            let case = format!("{name}: {case}");
            assert!(record.to_string().len() < RECORD_MAX_BYTES, "{case}");
            let descriptor = Descriptor::check(&spec(name)).expect("a valid descriptor");
            let envelope = json!({"type": name, "records": [record]}).to_string();
            let result = check_result(registry(), &descriptor, &envelope, 1_700_000_000_000);
            if let Some((pointer, message)) = refusal {
                let error = result.expect_err(&case);
                assert_eq!(error.index, Some(0), "{case}");
                assert_eq!(error.pointer, format!("{prefix}{pointer}"), "{case}");
                assert_eq!(
                    error.summary,
                    format!("record 0: the value at the pointer {message}"),
                    "{case}"
                );
            } else {
                let valid = result.unwrap_or_else(|error| panic!("{case}: {error:?}"));
                assert_eq!(valid.records, [record], "{case}");
            }
        }
    }
}

/// `value` with `new` at `pointer`, or without that member when `new` is `None`.
fn changed(value: &Value, pointer: &str, new: Option<Value>) -> Value {
    let mut value = value.clone();
    let (parent, name) = pointer.rsplit_once('/').unwrap();
    let parent = value.pointer_mut(parent).unwrap();
    match (new, parent) {
        (Some(new), Value::Array(items)) => items[name.parse::<usize>().unwrap()] = new,
        (Some(new), parent) => parent[name] = new,
        (None, parent) => {
            parent.as_object_mut().unwrap().remove(name).unwrap();
        }
    }
    value
}

#[test]
fn a_diffs_url_is_optional_and_https() {
    let check = |record: Value| violation(registry().schema(RecordType::Diff), record);
    let mut record = json!({"path": "a", "status": "Modified", "binary": false, "additions": 0,
        "deletions": 0, "patch": "", "truncated": true});
    assert_eq!(check(record.clone()), None);
    record["url"] = json!("https://example.com/files#diff-1");
    assert_eq!(check(record.clone()), None);
    for bad in [
        json!("http://example.com/1"),
        json!(""),
        Value::Null,
        json!(1),
    ] {
        record["url"] = bad.clone();
        let (at, _) = check(record.clone()).unwrap_or_else(|| panic!("{bad} was taken"));
        assert_eq!(at, "/url", "{bad}");
    }
}

#[test]
fn a_diffs_threads_are_optional_and_bounded() {
    let check = |record: Value| violation(registry().schema(RecordType::Diff), record);
    let bare = json!({"path": "a", "status": "Modified", "binary": false, "additions": 0,
        "deletions": 0, "patch": "", "truncated": false});
    assert_eq!(check(bare.clone()), None);
    let url = "https://example.com/1";
    let comment = json!({"author": "ada", "created_at": "2026-01-01T00:00:00Z", "url": url,
        "body_markdown": "Why?", "cut": false, "hidden": false});
    let line = json!({"text": "a", "changed": true, "cut": false});
    let thread = json!({"id": "one", "url": url, "side": "new", "start": 1, "end": 2,
        "was": {"start": 1, "end": 2, "lines": [line]}, "resolved": false, "outdated": false,
        "comments": [comment], "comments_total": 1});
    let mut record = bare;
    record["threads"] = json!({"items": [thread], "total": 1, "all": {"total": 1, "loaded": 1}});
    assert_eq!(check(record.clone()), None);
    let mut none = record.clone();
    none["threads"] = json!({"items": [], "total": 3});
    assert_eq!(check(none), None);
    for optional in ["start", "end", "was"] {
        let pointer = format!("/threads/items/0/{optional}");
        assert_eq!(check(changed(&record, &pointer, None)), None, "{optional}");
    }

    let item = "/threads/items/0";
    let of = |name: &str| format!("{item}/{name}");
    for (pointer, bad) in [
        ("/threads".to_owned(), Value::Null),
        (
            "/threads/items".to_owned(),
            json!(vec![thread.clone(); 101]),
        ),
        ("/threads/total".to_owned(), json!(-1)),
        ("/threads/all/loaded".to_owned(), json!("1")),
        (of("id"), json!("")),
        (of("url"), json!("http://example.com/1")),
        (of("url"), json!("javascript:alert(1)")),
        (of("side"), json!("left")),
        (of("end"), json!(0)),
        (of("resolved"), json!(1)),
        (of("was/lines"), json!([])),
        (of("was/lines"), json!(vec![line.clone(); 21])),
        (of("was/lines/0/text"), json!("a".repeat(401))),
        (of("comments"), json!([])),
        (of("comments"), json!(vec![comment.clone(); 11])),
        (of("comments/0/created_at"), json!("yesterday")),
        (of("comments/0/url"), json!("http://example.com/1")),
        (of("comments/0/body_markdown"), json!("a".repeat(4_001))),
        (of("comments/0/author"), json!("")),
    ] {
        let found = check(changed(&record, &pointer, Some(bad)));
        assert_eq!(found.map(|(at, _)| at), Some(pointer));
    }
    for pointer in ["/threads/total", "/threads/items/0/comments_total"] {
        assert!(
            check(changed(&record, pointer, None)).is_some(),
            "{pointer}"
        );
    }
    for parent in [
        "/threads",
        item,
        "/threads/items/0/was",
        "/threads/items/0/comments/0",
    ] {
        let extra = changed(&record, &format!("{parent}/extra"), Some(json!(1)));
        assert!(check(extra).is_some(), "{parent}");
    }
}

#[test]
fn a_details_reviews_are_optional_and_bounded() {
    let schema = registry().schema(RecordType::PullRequestDetail).json();
    let schema = json!({"type": "object", "additionalProperties": false, "properties": {
        "reviews": schema["properties"]["reviews"], "reviews_total": schema["properties"]["reviews_total"],
    }});
    let schema = self::schema(&schema.to_string());
    let review = json!({"author": "ada", "state": "Changes requested", "url": "https://example.com/1",
        "submitted_at": "2026-01-01T00:00:00Z", "body_markdown": ""});
    let record = json!({"reviews": [review], "reviews_total": 2});
    assert_eq!(violation(&schema, json!({})), None);
    assert_eq!(violation(&schema, record.clone()), None);
    for (pointer, bad) in [
        ("/reviews", json!(vec![review.clone(); 51])),
        ("/reviews/0/state", json!("Pending")),
        ("/reviews/0/url", json!("http://example.com/1")),
        ("/reviews/0/submitted_at", Value::Null),
        ("/reviews/0/body_markdown", json!("a".repeat(16_385))),
        ("/reviews_total", json!(-1)),
    ] {
        let found = violation(&schema, changed(&record, pointer, Some(bad)));
        assert_eq!(found.map(|(at, _)| at), Some(pointer.to_owned()));
    }
}

#[test]
fn descriptor_checks_follow_the_manifest_rules() {
    assert_eq!(
        refused(&spec("combine/nope@1")),
        DescriptorRefusal::UnknownType
    );
    assert_eq!(
        DescriptorRefusal::UnknownType.message(),
        "type must be one of combine/row@1, combine/issue@1, combine/pull_request@1, combine/check@1, combine/log@1, combine/series@1, combine/issue_detail@1, combine/pull_request_detail@1, combine/diff@1, combine/object@1 and combine/page@1"
    );

    let row = |columns| DescriptorSpec {
        columns: Some(columns),
        ..spec("combine/row@1")
    };
    assert_eq!(
        refused(&spec("combine/row@1")),
        DescriptorRefusal::ColumnsMissing
    );
    assert_eq!(
        DescriptorRefusal::ColumnsMissing.message(),
        "combine/row@1 needs columns: 1 to 32 of {id, label, type}"
    );
    assert_eq!(
        refused(&DescriptorSpec {
            columns: Some(vec![column("a", "A", "text")]),
            ..spec("combine/log@1")
        }),
        DescriptorRefusal::ColumnsNotRow
    );
    assert_eq!(
        DescriptorRefusal::ColumnsNotRow.message(),
        "columns are only for combine/row@1"
    );
    assert_eq!(refused(&row(vec![])), DescriptorRefusal::ColumnCount(0));
    let ids: Vec<String> = (0..33).map(|n| format!("c{n}")).collect();
    let many: Vec<ColumnSpec<'_>> = ids.iter().map(|id| column(id, "L", "text")).collect();
    let err = refused(&row(many.clone()));
    assert_eq!(err, DescriptorRefusal::ColumnCount(33));
    assert_eq!(
        err.message(),
        "columns holds 33 entries; combine/row@1 takes 1 to 32"
    );
    Descriptor::check(&row(many[..32].to_vec())).expect("32 columns");

    let long_id = "a".repeat(65);
    for bad in ["", "A", "1a", "a-b", "a b", &long_id] {
        assert_eq!(
            refused(&row(vec![column(bad, "L", "text")])),
            DescriptorRefusal::ColumnId,
            "{bad:?}"
        );
    }
    assert_eq!(
        DescriptorRefusal::ColumnId.message(),
        "a column id is 1 to 64 bytes of a-z, 0-9 and _, starting with a letter"
    );
    let id_64 = "a".repeat(64);
    Descriptor::check(&row(vec![
        column(&id_64, "L", "text"),
        column("a_1", "L", "tags"),
    ]))
    .expect("a 64 byte id");
    assert_eq!(
        refused(&row(vec![
            column("a", "A", "text"),
            column("a", "B", "text")
        ])),
        DescriptorRefusal::ColumnIdTaken
    );
    assert_eq!(
        DescriptorRefusal::ColumnIdTaken.message(),
        "two columns share an id"
    );
    let long_label = "l".repeat(513);
    for bad in ["", &long_label] {
        assert_eq!(
            refused(&row(vec![column("a", bad, "text")])),
            DescriptorRefusal::ColumnLabel
        );
    }
    let label_512 = "l".repeat(512);
    Descriptor::check(&row(vec![column("a", &label_512, "text")])).expect("512 bytes");
    assert_eq!(
        DescriptorRefusal::ColumnLabel.message(),
        "a column label is 1 to 512 bytes"
    );
    assert_eq!(
        refused(&row(vec![column("a", "A", "date")])),
        DescriptorRefusal::ColumnType
    );
    assert_eq!(
        DescriptorRefusal::ColumnType.message(),
        "a column type is text, number, time, url, state, user or tags"
    );
    for kind in ["text", "number", "time", "url", "state", "user", "tags"] {
        let descriptor = Descriptor::check(&row(vec![column("a", "A", kind)])).expect(kind);
        assert_eq!(descriptor.columns[0].column_type.as_str(), kind);
    }

    assert_eq!(
        refused(&spec("combine/series@1")),
        DescriptorRefusal::XAxisMissing
    );
    assert_eq!(
        DescriptorRefusal::XAxisMissing.message(),
        "combine/series@1 needs x_axis: time or category"
    );
    assert_eq!(
        refused(&DescriptorSpec {
            x_axis: Some("time"),
            y_axis: None,
            ..spec("combine/log@1")
        }),
        DescriptorRefusal::XAxisNotSeries
    );
    assert_eq!(
        DescriptorRefusal::XAxisNotSeries.message(),
        "x_axis is only for combine/series@1"
    );
    assert_eq!(
        refused(&DescriptorSpec {
            x_axis: Some("linear"),
            y_axis: None,
            ..spec("combine/series@1")
        }),
        DescriptorRefusal::XAxisValue
    );
    assert_eq!(
        DescriptorRefusal::XAxisValue.message(),
        "x_axis is time or category"
    );
    let series = Descriptor::check(&DescriptorSpec {
        x_axis: Some("category"),
        y_axis: None,
        ..spec("combine/series@1")
    })
    .expect("a category axis");
    assert_eq!(series.x_axis, Some(XAxis::Category));

    let ranged = |record_type, y_axis| {
        Descriptor::check(&DescriptorSpec {
            x_axis: (record_type == "combine/series@1").then_some("time"),
            y_axis: Some(y_axis),
            ..spec(record_type)
        })
    };
    assert_eq!(
        ranged("combine/log@1", (0.0, 1.0)),
        Err(DescriptorRefusal::YAxisNotSeries)
    );
    assert_eq!(
        DescriptorRefusal::YAxisNotSeries.message(),
        "y_axis is only for combine/series@1"
    );
    for bad in [(1.0, 1.0), (1.0, 0.0), (0.0, 2e15), (0.0, f64::NAN)] {
        assert_eq!(
            ranged("combine/series@1", bad),
            Err(DescriptorRefusal::YAxisValue)
        );
    }
    assert_eq!(
        DescriptorRefusal::YAxisValue.message(),
        "y_axis is {min, max}: two numbers from -1e15 to 1e15, min below max and not almost the same"
    );

    for name in ["combine/log@1", "combine/series@1"] {
        let paged = DescriptorSpec {
            paging: Some(("append", "/ref")),
            x_axis: (name == "combine/series@1").then_some("time"),
            y_axis: None,
            ..spec(name)
        };
        assert_eq!(refused(&paged), DescriptorRefusal::PagingNotAllowed);
    }
    assert_eq!(
        DescriptorRefusal::PagingNotAllowed.message(),
        "combine/log@1 and combine/series@1 take no paging"
    );
    for ty in [
        RecordType::IssueDetail,
        RecordType::PullRequestDetail,
        RecordType::Diff,
        RecordType::Object,
    ] {
        assert!(Descriptor::check(&spec(ty.name())).is_ok());
        let mut declaration = DescriptorSpec {
            paging: Some(("wrong-mode", "/wrong-key")),
            plugin: Some("!"),
            x_axis: Some("time"),
            y_axis: None,
            columns: Some(vec![]),
            ..spec(ty.name())
        };
        assert_eq!(refused(&declaration), DescriptorRefusal::ColumnsNotRow);
        declaration.columns = None;
        assert_eq!(refused(&declaration), DescriptorRefusal::XAxisNotSeries);
        declaration.x_axis = None;
        let error = refused(&declaration);
        assert_eq!(error, DescriptorRefusal::PagingNotAllowedFor(ty));
        assert_eq!(error.message(), format!("{} takes no paging", ty.name()));
        declaration.paging = None;
        assert_eq!(refused(&declaration), DescriptorRefusal::Plugin);
    }
    assert_eq!(
        refused(&DescriptorSpec {
            paging: Some(("stream", "/ref")),
            ..spec("combine/issue@1")
        }),
        DescriptorRefusal::PagingMode
    );
    assert_eq!(
        DescriptorRefusal::PagingMode.message(),
        "paging mode is append or snapshot"
    );
    for (name, key) in [
        ("combine/issue@1", "/key"),
        ("combine/pull_request@1", "/id"),
        ("combine/check@1", "/key"),
    ] {
        assert_eq!(
            refused(&DescriptorSpec {
                paging: Some(("append", key)),
                ..spec(name)
            }),
            DescriptorRefusal::PagingKey
        );
    }
    assert_eq!(
        refused(&DescriptorSpec {
            paging: Some(("append", "/ref")),
            columns: Some(vec![column("a", "A", "text")]),
            ..spec("combine/row@1")
        }),
        DescriptorRefusal::PagingKey
    );
    assert_eq!(
        DescriptorRefusal::PagingKey.message(),
        "paging key is /key for combine/row@1 and /ref for combine/issue@1, combine/pull_request@1 and combine/check@1"
    );
    let paged = Descriptor::check(&DescriptorSpec {
        paging: Some(("snapshot", "/key")),
        columns: Some(vec![column("a", "A", "text")]),
        ..spec("combine/row@1")
    })
    .expect("row paging");
    assert_eq!(paged.paging.expect("paging").mode, PagingMode::Snapshot);

    let long_plugin = "p".repeat(65);
    for bad in ["", "Plug", "a b", "a/b", &long_plugin] {
        assert_eq!(
            refused(&DescriptorSpec {
                plugin: Some(bad),
                ..spec("combine/log@1")
            }),
            DescriptorRefusal::Plugin,
            "{bad:?}"
        );
    }
    assert_eq!(
        DescriptorRefusal::Plugin.message(),
        "plugin is 1 to 64 bytes of a-z, 0-9, _, . and -"
    );
    let ok = Descriptor::check(&DescriptorSpec {
        plugin: Some("my-plugin_1.x"),
        ..spec("combine/log@1")
    })
    .expect("a plugin");
    assert_eq!(ok.plugin.as_deref(), Some("my-plugin_1.x"));
    assert_eq!(ok.record_type, RecordType::Log);
}

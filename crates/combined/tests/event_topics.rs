//! The built-in topic catalogue, its schemas and the fixed `.d.ts` text, which must agree.

use combine_protocol::{AgentKind, AgentState, PanelState};
use std::collections::BTreeMap;

use combined::core::{
    merge_listened, payload_type, schema_ts, topic_list, topics_dts_typed, ListenedTopic,
    Listeners, Schema, AGENT_TOPIC_DESCRIPTION, BUILT_IN_TOPICS, BUILT_IN_TYPES, CTX_TYPES,
    TYPES_END,
};
use combined::model::SpaceId;
use serde_json::{json, Value};

const TOPICS: [&str; 18] = [
    "agent.status",
    "agent.turn",
    "terminal.created",
    "terminal.finished",
    "terminal.lost",
    "terminal.restarted",
    "panel.created",
    "panel.state",
    "panel.rendered",
    "panel.render_failed",
    "panel.closed",
    "panel.removed",
    "panel.pinned",
    "layout.changed",
    "issue.selected",
    "issue.refreshed",
    "pull_request.selected",
    "pull_request.refreshed",
];

fn space() -> SpaceId {
    SpaceId("/work/app".to_owned())
}

fn schema(topic: &str) -> Value {
    let built_in = BUILT_IN_TOPICS
        .iter()
        .find(|built_in| built_in.topic == topic)
        .unwrap();
    serde_json::from_str(built_in.schema).unwrap()
}

fn word<T: serde::Serialize>(value: T) -> String {
    serde_json::to_value(value)
        .unwrap()
        .as_str()
        .unwrap()
        .to_owned()
}

fn enum_words(schema: &Value) -> Vec<String> {
    schema["enum"]
        .as_array()
        .unwrap()
        .iter()
        .map(|word| word.as_str().unwrap().to_owned())
        .collect()
}

#[test]
fn the_built_in_topics_are_listed_in_order_with_their_schemas() {
    let list = topic_list(&space(), &[]);
    assert_eq!(list.space, space());
    let names: Vec<&str> = list.topics.iter().map(|t| t.topic.as_str()).collect();
    assert_eq!(names, TOPICS);
    for info in &list.topics {
        assert_eq!(info.owner, "daemon");
        assert_eq!(info.to, "space");
        assert!(info.emitters.is_empty());
        assert_eq!(info.listeners, Listeners::default());
        assert!(!info.description.is_empty());
        let parsed: Value = serde_json::from_str(info.schema.as_ref().unwrap()).unwrap();
        assert_eq!(parsed["type"], "object", "{}", info.topic);
    }
    assert_eq!(BUILT_IN_TOPICS.map(|t| t.topic), TOPICS);
}

#[test]
fn the_state_enums_name_every_wire_word() {
    let states = [
        AgentState::Idle,
        AgentState::Working,
        AgentState::Done,
        AgentState::Blocked,
        AgentState::Error,
        AgentState::Unknown,
    ];
    let state_words: Vec<String> = states.into_iter().map(word).collect();
    assert_eq!(
        enum_words(&schema("agent.turn")["properties"]["state"]),
        state_words
    );
    let status = &schema("agent.status")["properties"]["status"]["anyOf"][1]["properties"];
    assert_eq!(enum_words(&status["state"]), state_words);
    let kinds: Vec<String> = [AgentKind::Permission, AgentKind::Question, AgentKind::Auth]
        .into_iter()
        .map(word)
        .collect();
    assert_eq!(enum_words(&status["kind"]["anyOf"][0]), kinds);
    let panel_states: Vec<String> = [
        PanelState::Validating,
        PanelState::Fetching,
        PanelState::Validated,
        PanelState::ValidatedParserOnly,
        PanelState::Failed,
        PanelState::Untrusted,
    ]
    .into_iter()
    .map(word)
    .collect();
    assert_eq!(
        enum_words(&schema("panel.state")["properties"]["state"]),
        panel_states
    );
}

fn line_of<'a>(topic: &str) -> &'a str {
    let key = format!("\"{topic}\": {{");
    BUILT_IN_TYPES
        .lines()
        .find(|line| line.trim_start().starts_with(&key))
        .unwrap_or_else(|| panic!("no line for {topic}"))
}

fn interface_line<'a>(name: &str) -> &'a str {
    let key = format!("export interface {name} ");
    BUILT_IN_TYPES
        .lines()
        .find(|line| line.starts_with(&key))
        .unwrap_or_else(|| panic!("no interface {name}"))
}

#[test]
fn the_fixed_types_name_every_built_in_topic_and_field() {
    for topic in TOPICS {
        let line = line_of(topic);
        let schema = schema(topic);
        for (field, _) in schema["properties"].as_object().unwrap() {
            assert!(line.contains(&format!("{field}:")), "{topic}.{field}");
        }
    }
    let status = &schema("agent.status")["properties"]["status"]["anyOf"][1]["properties"];
    let line = interface_line("AgentStatus");
    for (field, _) in status.as_object().unwrap() {
        assert!(line.contains(&format!("{field}:")), "status.{field}");
    }
    let error = &schema("panel.state")["$defs"]["error"]["properties"];
    let line = interface_line("PanelError");
    for (field, _) in error.as_object().unwrap() {
        assert!(line.contains(field.as_str()), "error.{field}");
    }
    assert_eq!(
        schema("panel.state")["$defs"],
        schema("panel.render_failed")["$defs"]
    );
    assert!(BUILT_IN_TYPES.contains("export interface Topics {\n"));
    assert_eq!(TYPES_END, "}\nexport type Topic = keyof Topics;\n");
}

#[test]
fn s2_refreshed_catalogue_schema_and_types() {
    for (topic, registry) in [
        (
            "issue.refreshed",
            include_str!("../src/core/records/schemas/issue.json"),
        ),
        (
            "pull_request.refreshed",
            include_str!("../src/core/records/schemas/pull_request.json"),
        ),
    ] {
        let payload = schema(topic);
        let registry: Value = serde_json::from_str(registry).unwrap();
        assert_eq!(
            payload["properties"]["refs"]["items"],
            registry["properties"]["ref"]
        );
        assert_eq!(
            payload["required"],
            json!(["panel", "count", "as_of", "refs", "truncated"])
        );
        let schema = Schema::from_value(payload).unwrap();
        let reference =
            json!({"backend": "git", "site": "example.test", "scope": "org/project", "id": "7"});
        let valid = json!({
            "panel": "list", "count": 20, "as_of": "2024-06-01T00:00:00.123Z",
            "refs": vec![reference.clone(); 20], "truncated": false,
        });
        assert!(schema.validate(&valid).is_ok());
        for (field, invalid) in [
            ("count", json!(-1)),
            ("as_of", json!("not a date")),
            ("refs", json!(vec![reference.clone(); 21])),
            ("truncated", json!(0)),
            ("extra", json!(true)),
        ] {
            let mut bad = valid.clone();
            bad[field] = invalid;
            assert!(schema.validate(&bad).is_err(), "{topic}.{field}");
        }
        assert_eq!(
            line_of(topic).trim(),
            format!(
                r#""{topic}": {{ panel: string; count: number; as_of: string; refs: Ref[]; truncated: boolean }};"#
            )
        );
    }
    assert_eq!(
        interface_line("Ref"),
        "export interface Ref { backend: string; site: string; scope: string; id: string }"
    );
    assert!(CTX_TYPES.contains(
        "export interface EventCause { hops: number; chain: { seq: number; topic: string }[] }"
    ));
    assert!(CTX_TYPES.contains("cause: EventCause | null;"));
}

#[test]
fn selected_catalogue_payloads_use_the_registry_ref_and_an_explicit_null_clear() {
    for (topic, registry) in [
        (
            "issue.selected",
            include_str!("../src/core/records/schemas/issue.json"),
        ),
        (
            "pull_request.selected",
            include_str!("../src/core/records/schemas/pull_request.json"),
        ),
    ] {
        let payload = schema(topic);
        let registry: Value = serde_json::from_str(registry).unwrap();
        assert_eq!(
            payload["properties"]["value"]["anyOf"][1],
            registry["properties"]["ref"]
        );
        assert_eq!(payload["required"], json!(["key", "value"]));
        assert_eq!(payload["additionalProperties"], false);
        assert_eq!(
            payload["properties"]["value"]["anyOf"][0],
            json!({"type":"null"})
        );
        assert_eq!(
            payload["properties"]["value"]["anyOf"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let checked = Schema::from_value(registry["properties"]["ref"].clone()).unwrap();
        checked
            .validate(&json!({
                "backend":"github","site":"github.com","scope":"demo/project","id":"7"
            }))
            .unwrap();
        assert!(checked.validate(&json!({"id":"7"})).is_err());
        assert!(line_of(topic).contains("{ key: string; value: Ref | null }"));
    }
}

#[test]
fn the_fixed_types_name_every_state_word() {
    for word in [
        "idle",
        "working",
        "done",
        "blocked",
        "error",
        "unknown",
        "permission",
        "question",
        "auth",
        "validating",
        "fetching",
        "validated",
        "validated_parser_only",
        "failed",
        "untrusted",
    ] {
        assert!(BUILT_IN_TYPES.contains(&format!("\"{word}\"")), "{word}");
    }
    assert!(!BUILT_IN_TYPES.contains("\"removed\""));
}

fn listened(name: &str) -> ListenedTopic {
    ListenedTopic {
        topic: name.to_owned(),
        listeners: Listeners {
            panels: vec!["p".to_owned()],
            loaders: vec![],
            agents: vec!["fake:t1".to_owned()],
        },
    }
}

#[test]
fn listened_agent_topics_follow_sorted_with_no_schema() {
    let list = topic_list(
        &space(),
        &[
            listened("agent/b"),
            listened("agent/a"),
            listened("agent/B"),
        ],
    );
    assert_eq!(list.topics.len(), TOPICS.len() + 3);
    let tail: Vec<&str> = list.topics[TOPICS.len()..]
        .iter()
        .map(|t| t.topic.as_str())
        .collect();
    assert_eq!(tail, ["agent/B", "agent/a", "agent/b"]);
    for info in &list.topics[TOPICS.len()..] {
        assert_eq!(info.owner, "agent");
        assert_eq!(info.schema, None);
        assert_eq!(info.description, AGENT_TOPIC_DESCRIPTION);
        assert_eq!(info.to, "space");
        assert_eq!(info.emitters, ["agent"]);
        assert_eq!(info.listeners.agents, ["fake:t1"]);
    }
}

#[test]
fn agent_topics_are_typed_unknown_with_json_quoted_names() {
    let plain = topic_list(&space(), &[]);
    assert_eq!(
        topics_dts_typed(&plain.topics, &plain.payload_types),
        format!("{BUILT_IN_TYPES}{TYPES_END}{CTX_TYPES}")
    );
    let list = topic_list(&space(), &[listened("agent/x")]);
    assert_eq!(
        topics_dts_typed(&list.topics, &list.payload_types),
        format!("{BUILT_IN_TYPES}  \"agent/x\": unknown;\n{TYPES_END}{CTX_TYPES}")
    );
    let quoted = topic_list(&space(), &[listened("agent/a\"b")]);
    assert!(topics_dts_typed(&quoted.topics, &quoted.payload_types)
        .contains("  \"agent/a\\\"b\": unknown;\n"));
}

#[test]
fn a_listened_built_in_is_merged_not_listed_twice() {
    let listed = [
        ListenedTopic {
            topic: "agent.status".to_owned(),
            listeners: Listeners {
                agents: vec!["fake:t".to_owned()],
                ..Listeners::default()
            },
        },
        ListenedTopic {
            topic: "agent/b".to_owned(),
            listeners: Listeners::default(),
        },
        ListenedTopic {
            topic: "agent/a".to_owned(),
            listeners: Listeners::default(),
        },
    ];
    let list = topic_list(&space(), &listed);
    assert_eq!(list.topics.len(), BUILT_IN_TOPICS.len() + 2);
    let status: Vec<_> = list
        .topics
        .iter()
        .filter(|t| t.topic == "agent.status")
        .collect();
    assert_eq!(status.len(), 1);
    assert_eq!(status[0].listeners.agents, ["fake:t"]);
    assert_eq!(status[0].owner, "daemon");
    assert_eq!(list.topics[TOPICS.len()].topic, "agent/a");
    assert_eq!(list.topics[TOPICS.len() + 1].topic, "agent/b");
}

fn ts(text: &str) -> String {
    schema_ts(&serde_json::from_str(text).unwrap())
}

fn loaded(text: &str) -> Schema {
    Schema::load(text).unwrap()
}

#[test]
fn schema_ts_types_scalars_and_arrays() {
    assert_eq!(ts(r#"{"type":"string","minLength":1}"#), "string");
    assert_eq!(ts(r#"{"type":"integer"}"#), "number");
    assert_eq!(ts(r#"{"type":"number"}"#), "number");
    assert_eq!(ts(r#"{"type":"boolean"}"#), "boolean");
    assert_eq!(ts(r#"{"type":"null"}"#), "null");
    assert_eq!(ts(r#"{"type":"array"}"#), "unknown[]");
    assert_eq!(
        ts(r#"{"type":"array","items":{"type":"string"}}"#),
        "Array<string>"
    );
    assert_eq!(ts(r#"{"type":["string","null"]}"#), "string | null");
    assert_eq!(ts(r#"{"type":["integer","number"]}"#), "number");
}

#[test]
fn schema_ts_turns_const_and_enum_into_scalar_literals() {
    assert_eq!(ts(r#"{"const":"a\"b"}"#), r#""a\"b""#);
    assert_eq!(ts(r#"{"const":3}"#), "3");
    assert_eq!(ts(r#"{"const":null}"#), "null");
    assert_eq!(
        ts(r#"{"enum":["a",1,true,null]}"#),
        r#""a" | 1 | true | null"#
    );
    assert_eq!(ts(r#"{"const":{"a":1}}"#), "unknown");
    assert_eq!(ts(r#"{"enum":["a",[1]]}"#), "unknown");
    assert_eq!(ts(r#"{"enum":["a",{}]}"#), "unknown");
}

#[test]
fn schema_ts_writes_objects_with_sorted_quoted_keys_and_required_marks() {
    assert_eq!(
        ts(
            r#"{"type":"object","required":["b"],"properties":{"b":{"type":"string"},"a\"x":{"type":"integer"}}}"#
        ),
        r#"{ "a\"x"?: number; "b": string; [key: string]: unknown }"#
    );
    assert_eq!(
        ts(
            r#"{"type":"object","additionalProperties":false,"required":["k"],"properties":{"k":{"type":"null"}}}"#
        ),
        r#"{ "k": null }"#
    );
    assert_eq!(ts(r#"{"type":"object"}"#), "{ [key: string]: unknown }");
    assert_eq!(
        ts(r#"{"type":"object","additionalProperties":false}"#),
        "{}"
    );
    assert_eq!(
        ts(
            r#"{"type":"object","properties":{"p":{"type":"array","items":{"type":"object","additionalProperties":false,"properties":{"q":{"enum":["x"]}}}}},"additionalProperties":false}"#
        ),
        r#"{ "p"?: Array<{ "q"?: "x" }> }"#
    );
}

#[test]
fn schema_ts_says_unknown_for_what_the_subset_doesnt_type() {
    assert_eq!(ts("{}"), "unknown");
    assert_eq!(ts(r#"{"minimum":1}"#), "unknown");
    assert_eq!(ts(r#"{"type":"nope"}"#), "unknown");
    assert_eq!(ts(r#"{"anyOf":[{"type":"string"}]}"#), "unknown");
    assert_eq!(ts("true"), "unknown");
    assert_eq!(
        ts(r#"{"type":"object","additionalProperties":false,"properties":{"a":{}}}"#),
        r#"{ "a"?: unknown }"#
    );
}

#[test]
fn payload_type_intersects_and_deduplicates() {
    assert_eq!(payload_type(&[]), "unknown");
    let a = loaded(
        r#"{"type":"object","additionalProperties":false,"required":["a"],"properties":{"a":{"type":"string"}}}"#,
    );
    let b = loaded(
        r#"{"type":"object","additionalProperties":false,"required":["b"],"properties":{"b":{"type":"integer"}}}"#,
    );
    let a_again = loaded(
        r#"{"type":"object","properties":{"a":{"type":"string"}},"required":["a"],"additionalProperties":false}"#,
    );
    assert_eq!(payload_type(&[&a]), r#"{ "a": string }"#);
    assert_eq!(
        payload_type(&[&a, &b, &a_again]),
        r#"({ "a": string }) & ({ "b": number })"#
    );
    assert_eq!(payload_type(&[&a, &a_again]), r#"{ "a": string }"#);
}

fn entry(topic: &str, panels: &[&str], loaders: &[&str], agents: &[&str]) -> ListenedTopic {
    let own = |names: &[&str]| names.iter().map(|name| (*name).to_owned()).collect();
    ListenedTopic {
        topic: topic.to_owned(),
        listeners: Listeners {
            panels: own(panels),
            loaders: own(loaders),
            agents: own(agents),
        },
    }
}

#[test]
fn merge_listened_unions_and_sorts() {
    let first = [
        entry("agent/b", &["p2"], &["l@1/x"], &["z"]),
        entry("agent/a", &["p1"], &[], &[]),
    ];
    let second = [
        entry("agent/b", &["p1", "p2"], &["l@1/x", "k@1/y"], &["a"]),
        entry("agent.status", &["p9"], &[], &[]),
    ];
    assert_eq!(
        merge_listened(&first, &second),
        [
            entry("agent.status", &["p9"], &[], &[]),
            entry("agent/a", &["p1"], &[], &[]),
            entry("agent/b", &["p1", "p2"], &["k@1/y", "l@1/x"], &["a", "z"]),
        ]
    );
    assert_eq!(merge_listened(&[], &[]), []);
}

#[test]
fn typed_dts_puts_each_agent_type_before_the_end_and_the_ctx_types_after() {
    let list = topic_list(
        &space(),
        &[
            listened("agent/b"),
            listened("agent/a"),
            listened("agent/c"),
        ],
    );
    let types = BTreeMap::from([
        ("agent/a".to_owned(), r#"{ "n": number }"#.to_owned()),
        ("agent/b".to_owned(), "(A) & (B)".to_owned()),
    ]);
    assert_eq!(
        topics_dts_typed(&list.topics, &types),
        format!(
            "{BUILT_IN_TYPES}  \"agent/a\": {{ \"n\": number }};\n  \"agent/b\": (A) & (B);\n  \"agent/c\": unknown;\n{TYPES_END}{CTX_TYPES}"
        )
    );
    let plain = topic_list(&space(), &[]);
    assert_eq!(
        topics_dts_typed(&plain.topics, &BTreeMap::new()),
        format!("{BUILT_IN_TYPES}{TYPES_END}{CTX_TYPES}")
    );
    assert!(CTX_TYPES.starts_with("export type Provenance = "));
    assert!(CTX_TYPES.ends_with("BusEvent[] }\n"));
}

#[test]
fn the_loader_isolate_hardcodes_the_event_limits_the_constants_name() {
    use combined::model::{EVENTS_KEEP_DEFAULT, EVENTS_KEEP_MAX, ON_EVENT_MAX};
    assert_eq!(EVENTS_KEEP_DEFAULT, 50);
    assert_eq!(EVENTS_KEEP_MAX, 200);
    assert_eq!(ON_EVENT_MAX, 16);
    let isolate = include_str!("../src/adapters/loader/loader_isolate.rs");
    for needle in [
        format!("topics.length > {ON_EVENT_MAX}"),
        format!("limit = {EVENTS_KEEP_DEFAULT};"),
        format!("limit > {EVENTS_KEEP_MAX}"),
        format!("takes a list of 1 to {ON_EVENT_MAX} declared topics and an optional limit from 1 to {EVENTS_KEEP_MAX}"),
    ] {
        assert!(isolate.contains(&needle), "loader_isolate.rs lacks {needle}");
    }
}

//! The built-in topic catalogue, its schemas and the fixed `.d.ts` text, which must agree.

use combine_protocol::{AgentKind, AgentState, PanelState};
use combined::core::{
    topic_list, topics_dts, ListenedTopic, Listeners, AGENT_TOPIC_DESCRIPTION, BUILT_IN_TOPICS,
    BUILT_IN_TYPES, TYPES_END,
};
use combined::model::SpaceId;
use serde_json::Value;

const TOPICS: [&str; 14] = [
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
    assert_eq!(list.topics.len(), 17);
    let tail: Vec<&str> = list.topics[14..].iter().map(|t| t.topic.as_str()).collect();
    assert_eq!(tail, ["agent/B", "agent/a", "agent/b"]);
    for info in &list.topics[14..] {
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
        topics_dts(&plain.topics),
        format!("{BUILT_IN_TYPES}{TYPES_END}")
    );
    let list = topic_list(&space(), &[listened("agent/x")]);
    assert_eq!(
        topics_dts(&list.topics),
        format!("{BUILT_IN_TYPES}  \"agent/x\": unknown;\n{TYPES_END}")
    );
    let quoted = topic_list(&space(), &[listened("agent/a\"b")]);
    assert!(topics_dts(&quoted.topics).contains("  \"agent/a\\\"b\": unknown;\n"));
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
    assert_eq!(list.topics[14].topic, "agent/a");
    assert_eq!(list.topics[15].topic, "agent/b");
}

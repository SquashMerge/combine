//! The space event topic listing and its `.d.ts`: fixed built-ins, accepted plugin declarations,
//! and listened agent topics.

use std::collections::BTreeMap;

use serde_json::Value;

use super::plugins::PluginEventTopics;
use super::records::Schema;
use crate::model::{RefreshedTopic, SpaceId};

/// One built-in topic, as `list_event_topics` lists it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BuiltInTopic {
    pub topic: &'static str,
    pub description: &'static str,
    /// The payload's JSON Schema, as compact JSON text.
    pub schema: &'static str,
}

/// The agents, panels and loaders listening to one topic, by name.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Listeners {
    pub panels: Vec<String>,
    pub loaders: Vec<String>,
    pub agents: Vec<String>,
}

/// A topic someone listens to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ListenedTopic {
    pub topic: String,
    pub listeners: Listeners,
}

/// One entry of a space's topic list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicInfo {
    pub topic: String,
    pub owner: String,
    pub description: String,
    pub schema: Option<String>,
    pub to: String,
    pub emitters: Vec<String>,
    pub listeners: Listeners,
}

/// A space's topics.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TopicList {
    pub space: SpaceId,
    pub topics: Vec<TopicInfo>,
    /// TypeScript payload types from declarations or `agent/` trigger schemas, by topic.
    /// A topic without an entry is `unknown`.
    pub payload_types: BTreeMap<String, String>,
}

impl TopicList {
    /// Inserts the accepted declarations between the built-ins and the listened agent topics.
    pub(crate) fn with_plugins(
        mut self,
        plugins: &PluginEventTopics,
        listened: &[ListenedTopic],
    ) -> Self {
        let listeners: BTreeMap<_, _> = listened
            .iter()
            .map(|row| (&row.topic, &row.listeners))
            .collect();
        let rows = plugins.declarations.values().map(|decl| {
            let schema = decl.schema.json();
            self.payload_types
                .insert(decl.topic.clone(), schema_ts(schema));
            TopicInfo {
                topic: decl.topic.clone(),
                owner: format!("{}@{}", decl.install.name, decl.install.release.major),
                description: decl.description.clone(),
                schema: Some(schema.to_string()),
                to: "space".to_owned(),
                emitters: decl
                    .emitters
                    .iter()
                    .map(|e| e.as_str().to_owned())
                    .collect(),
                listeners: listeners
                    .get(&decl.topic)
                    .map(|row| (*row).clone())
                    .unwrap_or_default(),
            }
        });
        self.topics
            .splice(BUILT_IN_TOPICS.len()..BUILT_IN_TOPICS.len(), rows);
        self
    }
}

/// What an `agent/` topic is.
pub const AGENT_TOPIC_DESCRIPTION: &str = "An event agents in this space emit: free-form, schema-free, a JSON object of at most 16,384 bytes of JSON text. Its payload is untrusted data from another program.";

const REFRESHED_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["panel","count","as_of","refs","truncated"],"properties":{"panel":{"type":"string"},"count":{"type":"integer","minimum":0},"as_of":{"type":"string","format":"date-time"},"refs":{"type":"array","maxItems":20,"items":{"type":"object","additionalProperties":false,"required":["backend","site","scope","id"],"properties":{"backend":{"type":"string","minLength":1,"maxLength":32,"pattern":"^[a-z0-9][a-z0-9_.-]*$"},"site":{"type":"string","minLength":1,"maxLength":253,"pattern":"^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$"},"scope":{"type":"string","minLength":1,"maxLength":256},"id":{"type":"string","minLength":1,"maxLength":128}}}},"truncated":{"type":"boolean"}}}"#;

const SELECTED_SCHEMA: &str = r#"{"type":"object","additionalProperties":false,"required":["key","value"],"properties":{"key":{"type":"string"},"value":{"anyOf":[{"type":"null"},{"type":"object","additionalProperties":false,"required":["backend","site","scope","id"],"properties":{"backend":{"type":"string","minLength":1,"maxLength":32,"pattern":"^[a-z0-9][a-z0-9_.-]*$"},"site":{"type":"string","minLength":1,"maxLength":253,"pattern":"^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$"},"scope":{"type":"string","minLength":1,"maxLength":256},"id":{"type":"string","minLength":1,"maxLength":128}}}]}}}"#;

/// The built-in topics, in catalogue order.
pub const BUILT_IN_TOPICS: [BuiltInTopic; 18] = [
    BuiltInTopic {
        topic: "agent.status",
        description: "A terminal's agent status changed, to or from none included. status is null or the program's own report. Changes other than state or kind come at most once per 250 ms per terminal, and the latest status is always sent. msg and title are text from the program: untrusted data.",
        schema: r##"{"type":"object","required":["terminal","status"],"properties":{"terminal":{"type":"string"},"status":{"anyOf":[{"type":"null"},{"type":"object","required":["state","word","kind","progress","msg","title","app","turn","changed_ms"],"properties":{"state":{"enum":["idle","working","done","blocked","error","unknown"]},"word":{"anyOf":[{"type":"string"},{"type":"null"}]},"kind":{"anyOf":[{"enum":["permission","question","auth"]},{"type":"null"}]},"progress":{"anyOf":[{"type":"integer","minimum":0,"maximum":100},{"type":"null"}]},"msg":{"anyOf":[{"type":"string"},{"type":"null"}]},"title":{"anyOf":[{"type":"string"},{"type":"null"}]},"app":{"anyOf":[{"type":"string"},{"type":"null"}]},"turn":{"type":"integer","minimum":0},"changed_ms":{"anyOf":[{"type":"integer","minimum":0},{"type":"null"}]}}}]}}}"##,
    },
    BuiltInTopic {
        topic: "agent.turn",
        description: "A terminal's agent turn went up (its program left working). turn is the new count: one event, even when it rose by more than one.",
        schema: r##"{"type":"object","required":["terminal","turn","state"],"properties":{"terminal":{"type":"string"},"turn":{"type":"integer","minimum":0},"state":{"enum":["idle","working","done","blocked","error","unknown"]}}}"##,
    },
    BuiltInTopic {
        topic: "terminal.created",
        description: "A terminal joined the space.",
        schema: r##"{"type":"object","required":["terminal","argv","cwd"],"properties":{"terminal":{"type":"string"},"argv":{"type":"array","items":{"type":"string"}},"cwd":{"type":"string"}}}"##,
    },
    BuiltInTopic {
        topic: "terminal.finished",
        description: "A terminal's program ended. exit_code is null when it had none.",
        schema: r##"{"type":"object","required":["terminal","exit_code"],"properties":{"terminal":{"type":"string"},"exit_code":{"anyOf":[{"type":"integer"},{"type":"null"}]}}}"##,
    },
    BuiltInTopic {
        topic: "terminal.lost",
        description: "The backend lost or removed a terminal.",
        schema: r##"{"type":"object","required":["terminal"],"properties":{"terminal":{"type":"string"}}}"##,
    },
    BuiltInTopic {
        topic: "terminal.restarted",
        description: "The backend recovered a terminal after it restarted.",
        schema: r##"{"type":"object","required":["terminal"],"properties":{"terminal":{"type":"string"}}}"##,
    },
    BuiltInTopic {
        topic: "panel.created",
        description: "A panel joined the space: a create, a panel folder appearing, a reopen, or a closed panel shown again.",
        schema: r##"{"type":"object","required":["panel","revision","renderer","created_by"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0},"renderer":{"type":"string"},"created_by":{"anyOf":[{"type":"null"},{"type":"object","required":["type"],"properties":{"type":{"type":"string"}}}]}}}"##,
    },
    BuiltInTopic {
        topic: "panel.state",
        description: "A panel's daemon state, revision or error changed: validating, validated, validated_parser_only, failed and so on.",
        schema: r##"{"type":"object","required":["panel","revision","state","error"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0},"state":{"enum":["validating","fetching","validated","validated_parser_only","failed","untrusted"]},"error":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/error"}]}},"$defs":{"error":{"type":"object","required":["code","message"],"properties":{"code":{"type":"string"},"message":{"type":"string"},"line":{"anyOf":[{"type":"integer"},{"type":"null"}]},"column":{"anyOf":[{"type":"integer"},{"type":"null"}]},"snippet":{"anyOf":[{"type":"string"},{"type":"null"}]}}}}}"##,
    },
    BuiltInTopic {
        topic: "panel.rendered",
        description: "A client's report changed its render status for a panel to rendered. A client repeats its reports after it reconnects, so treat a repeat as a no-op.",
        schema: r##"{"type":"object","required":["panel","revision"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0}}}"##,
    },
    BuiltInTopic {
        topic: "panel.render_failed",
        description: "A client's report changed its render status for a panel to render_failed, with the client's error: untrusted data.",
        schema: r##"{"type":"object","required":["panel","revision","error"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0},"error":{"anyOf":[{"type":"null"},{"$ref":"#/$defs/error"}]}},"$defs":{"error":{"type":"object","required":["code","message"],"properties":{"code":{"type":"string"},"message":{"type":"string"},"line":{"anyOf":[{"type":"integer"},{"type":"null"}]},"column":{"anyOf":[{"type":"integer"},{"type":"null"}]},"snippet":{"anyOf":[{"type":"string"},{"type":"null"}]}}}}}"##,
    },
    BuiltInTopic {
        topic: "panel.closed",
        description: "A panel was closed: a persistent one keeps its files, a scratch one is deleted.",
        schema: r##"{"type":"object","required":["panel","revision"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0}}}"##,
    },
    BuiltInTopic {
        topic: "panel.removed",
        description: "A panel was removed (remove_panel, or its files deleted outside Combine) or a scratch panel expired.",
        schema: r##"{"type":"object","required":["panel","revision"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0}}}"##,
    },
    BuiltInTopic {
        topic: "panel.pinned",
        description: "A scratch panel was pinned into the project and is persistent from now on.",
        schema: r##"{"type":"object","required":["panel","revision"],"properties":{"panel":{"type":"string"},"revision":{"type":"integer","minimum":0}}}"##,
    },
    BuiltInTopic {
        topic: "layout.changed",
        description: "The space's layout revision went up. Changes the daemon applies together are one event with the latest revision.",
        schema: r##"{"type":"object","required":["layout_revision"],"properties":{"layout_revision":{"type":"integer","minimum":0}}}"##,
    },
    BuiltInTopic {
        topic: "issue.selected",
        description: "A client's held issue reference changed. value is null for a clear; a restore appends nothing.",
        schema: SELECTED_SCHEMA,
    },
    BuiltInTopic {
        topic: RefreshedTopic::Issue.name(),
        description: "A panel published a new issue result. refs lists the first 20 records' references in result order; truncated means more records were published.",
        schema: REFRESHED_SCHEMA,
    },
    BuiltInTopic {
        topic: "pull_request.selected",
        description: "A client's held pull request reference changed. value is null for a clear; a restore appends nothing.",
        schema: SELECTED_SCHEMA,
    },
    BuiltInTopic {
        topic: RefreshedTopic::PullRequest.name(),
        description: "A panel published a new pull request result. refs lists the first 20 records' references in result order; truncated means more records were published.",
        schema: REFRESHED_SCHEMA,
    },
];

/// The first lines of the `.d.ts`: the shared types, and `Topics` up to its last built-in entry.
/// Written by hand to match [`BUILT_IN_TOPICS`]; `tests/event_topics.rs` checks that they agree.
pub const BUILT_IN_TYPES: &str = r##"// Space event payload types, from Combine's list_event_topics.
export type AgentState = "idle" | "working" | "done" | "blocked" | "error" | "unknown";
export type AgentKind = "permission" | "question" | "auth";
export interface AgentStatus { state: AgentState; word: string | null; kind: AgentKind | null; progress: number | null; msg: string | null; title: string | null; app: string | null; turn: number; changed_ms: number | null }
export type PanelState = "validating" | "fetching" | "validated" | "validated_parser_only" | "failed" | "untrusted";
export interface PanelError { code: string; message: string; line?: number | null; column?: number | null; snippet?: string | null }
export interface Ref { backend: string; site: string; scope: string; id: string }
export interface Topics {
  "agent.status": { terminal: string; status: AgentStatus | null };
  "agent.turn": { terminal: string; turn: number; state: AgentState };
  "terminal.created": { terminal: string; argv: string[]; cwd: string };
  "terminal.finished": { terminal: string; exit_code: number | null };
  "terminal.lost": { terminal: string };
  "terminal.restarted": { terminal: string };
  "panel.created": { panel: string; revision: number; renderer: string; created_by: { type: string; [key: string]: unknown } | null };
  "panel.state": { panel: string; revision: number; state: PanelState; error: PanelError | null };
  "panel.rendered": { panel: string; revision: number };
  "panel.render_failed": { panel: string; revision: number; error: PanelError | null };
  "panel.closed": { panel: string; revision: number };
  "panel.removed": { panel: string; revision: number };
  "panel.pinned": { panel: string; revision: number };
  "layout.changed": { layout_revision: number };
  "issue.selected": { key: string; value: Ref | null };
  "issue.refreshed": { panel: string; count: number; as_of: string; refs: Ref[]; truncated: boolean };
  "pull_request.selected": { key: string; value: Ref | null };
  "pull_request.refreshed": { panel: string; count: number; as_of: string; refs: Ref[]; truncated: boolean };
"##;

/// The last lines of the `.d.ts`.
pub const TYPES_END: &str = "}\nexport type Topic = keyof Topics;\n";

/// The built-ins in catalogue order, then the listened `agent/` topics by name.
/// A listened built-in is merged into its entry.
pub fn topic_list(space: &SpaceId, listened: &[ListenedTopic]) -> TopicList {
    let mut topics: Vec<TopicInfo> = BUILT_IN_TOPICS
        .iter()
        .map(|built_in| TopicInfo {
            topic: built_in.topic.to_owned(),
            owner: "daemon".to_owned(),
            description: built_in.description.to_owned(),
            schema: Some(built_in.schema.to_owned()),
            to: "space".to_owned(),
            emitters: Vec::new(),
            listeners: listened
                .iter()
                .find(|entry| entry.topic == built_in.topic)
                .map(|entry| entry.listeners.clone())
                .unwrap_or_default(),
        })
        .collect();
    let mut agents: Vec<&ListenedTopic> = listened
        .iter()
        .filter(|entry| entry.topic.starts_with("agent/"))
        .collect();
    agents.sort_by(|a, b| a.topic.as_bytes().cmp(b.topic.as_bytes()));
    topics.extend(agents.into_iter().map(|agent| TopicInfo {
        topic: agent.topic.clone(),
        owner: "agent".to_owned(),
        description: AGENT_TOPIC_DESCRIPTION.to_owned(),
        schema: None,
        to: "space".to_owned(),
        emitters: vec!["agent".to_owned()],
        listeners: agent.listeners.clone(),
    }));
    TopicList {
        space: space.clone(),
        topics,
        payload_types: BTreeMap::new(),
    }
}

/// The `.d.ts` lines after [`TYPES_END`]: what a loader's `ctx.events` and a trigger's event look
/// like.
pub const CTX_TYPES: &str = r##"export type Provenance = "gesture" | "automatic" | "agent" | "backend" | "daemon";
export interface EventCause { hops: number; chain: { seq: number; topic: string }[] }
export type EventSource = { type: "agent"; terminal: string | null } | { type: "client"; connection: number } | { type: "panel"; panel: string; connection: number } | { type: "loader"; panel: string } | { type: "daemon" };
export interface BusEvent<T extends Topic = Topic> { seq: number; topic: T; v: number; time_ms: number; source: EventSource; provenance: Provenance; cause: EventCause | null; payload: Topics[T] }
export interface TriggerEvent<T extends Topic = Topic> extends BusEvent<T> { coalesced: number }
export interface LoaderTopics {}
export interface EventCursor { epoch: number; seq: number }
export interface CtxEvents { emit<T extends keyof LoaderTopics>(topic: T, payload: LoaderTopics[T]): Promise<EventCursor>; on<R>(topic: string, handler: (event: TriggerEvent) => R): R | undefined; recent(topics: string[], limit?: number): BusEvent[] }
"##;

/// The TypeScript type of a payload schema in the subset. `const` and `enum` become scalar
/// literals, `type` names become a union, and anything the subset doesn't say is `unknown`.
pub fn schema_ts(schema: &Value) -> String {
    let Value::Object(node) = schema else {
        return "unknown".to_owned();
    };
    if let Some(value) = node.get("const") {
        return literal_ts(value).unwrap_or_else(|| "unknown".to_owned());
    }
    if let Some(Value::Array(members)) = node.get("enum") {
        let literals: Option<Vec<String>> = members.iter().map(literal_ts).collect();
        return match literals {
            Some(literals) => union_ts(literals),
            None => "unknown".to_owned(),
        };
    }
    let names: Vec<&str> = match node.get("type") {
        Some(Value::String(name)) => vec![name.as_str()],
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    if names.is_empty() {
        return "unknown".to_owned();
    }
    union_ts(
        names
            .into_iter()
            .map(|name| match name {
                "string" => "string".to_owned(),
                "integer" | "number" => "number".to_owned(),
                "boolean" => "boolean".to_owned(),
                "null" => "null".to_owned(),
                "array" => match node.get("items") {
                    Some(items) => format!("Array<{}>", schema_ts(items)),
                    None => "unknown[]".to_owned(),
                },
                "object" => object_ts(node),
                _ => "unknown".to_owned(),
            })
            .collect(),
    )
}

fn literal_ts(value: &Value) -> Option<String> {
    match value {
        Value::String(_) | Value::Number(_) | Value::Bool(_) | Value::Null => {
            serde_json::to_string(value).ok()
        }
        Value::Array(_) | Value::Object(_) => None,
    }
}

fn union_ts(members: Vec<String>) -> String {
    let mut distinct: Vec<String> = Vec::with_capacity(members.len());
    for member in members {
        if !distinct.contains(&member) {
            distinct.push(member);
        }
    }
    distinct.join(" | ")
}

fn object_ts(node: &serde_json::Map<String, Value>) -> String {
    let required: Vec<&str> = match node.get("required") {
        Some(Value::Array(names)) => names.iter().filter_map(Value::as_str).collect(),
        _ => Vec::new(),
    };
    let mut entries: Vec<String> = Vec::new();
    if let Some(Value::Object(properties)) = node.get("properties") {
        let mut names: Vec<&String> = properties.keys().collect();
        names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
        for name in names {
            let key = serde_json::to_string(name).unwrap_or_else(|_| "\"\"".to_owned());
            let mark = if required.contains(&name.as_str()) {
                ""
            } else {
                "?"
            };
            entries.push(format!("{key}{mark}: {}", schema_ts(&properties[name])));
        }
    }
    if node.get("additionalProperties") != Some(&Value::Bool(false)) {
        entries.push("[key: string]: unknown".to_owned());
    }
    if entries.is_empty() {
        "{}".to_owned()
    } else {
        format!("{{ {} }}", entries.join("; "))
    }
}

/// The type of an `agent/` topic's payload: the intersection of `schema_ts` over the schemas of
/// the triggers that match it, equal types listed once, or `unknown` when none has a schema.
pub fn payload_type(schemas: &[&Schema]) -> String {
    let mut distinct: Vec<String> = Vec::with_capacity(schemas.len());
    for schema in schemas {
        let text = schema_ts(schema.json());
        if !distinct.contains(&text) {
            distinct.push(text);
        }
    }
    match distinct.len() {
        0 => "unknown".to_owned(),
        1 => distinct.remove(0),
        _ => distinct
            .iter()
            .map(|text| format!("({text})"))
            .collect::<Vec<_>>()
            .join(" & "),
    }
}

/// Two lists of listened topics as one: a topic in both has the union of its listeners, each list
/// sorted in byte order without repeats, and the topics come out sorted by name.
pub fn merge_listened(first: &[ListenedTopic], second: &[ListenedTopic]) -> Vec<ListenedTopic> {
    let mut merged: BTreeMap<&str, Listeners> = BTreeMap::new();
    for entry in first.iter().chain(second) {
        let listeners = merged.entry(entry.topic.as_str()).or_default();
        listeners
            .panels
            .extend(entry.listeners.panels.iter().cloned());
        listeners
            .loaders
            .extend(entry.listeners.loaders.iter().cloned());
        listeners
            .agents
            .extend(entry.listeners.agents.iter().cloned());
    }
    merged
        .into_iter()
        .map(|(topic, mut listeners)| {
            for names in [
                &mut listeners.panels,
                &mut listeners.loaders,
                &mut listeners.agents,
            ] {
                names.sort_by(|a, b| a.as_bytes().cmp(b.as_bytes()));
                names.dedup();
            }
            ListenedTopic {
                topic: topic.to_owned(),
                listeners,
            }
        })
        .collect()
}

/// The `.d.ts` for `topics` with each topic that isn't the daemon's typed from `payload_types`
/// (`unknown` when it has no entry), then the closing lines and [`CTX_TYPES`].
pub fn topics_dts_typed(topics: &[TopicInfo], payload_types: &BTreeMap<String, String>) -> String {
    let mut text = BUILT_IN_TYPES.to_owned();
    for topic in topics.iter().filter(|topic| topic.owner != "daemon") {
        let name = serde_json::to_string(&topic.topic).unwrap_or_else(|_| "\"\"".to_owned());
        let payload = payload_types
            .get(&topic.topic)
            .map_or("unknown", String::as_str);
        text.push_str("  ");
        text.push_str(&name);
        text.push_str(": ");
        text.push_str(payload);
        text.push_str(";\n");
    }
    text.push_str(TYPES_END);
    let mut emittable = topics
        .iter()
        .filter(|row| row.emitters.iter().any(|e| e == "loader"))
        .peekable();
    if emittable.peek().is_some() {
        text.push_str("export interface LoaderTopics {\n");
        for topic in emittable {
            let name = serde_json::to_string(&topic.topic).unwrap_or_else(|_| "\"\"".to_owned());
            text.push_str(&format!("  {name}: Topics[{name}];\n"));
        }
        text.push_str("}\n");
    }
    text.push_str(CTX_TYPES);
    text
}

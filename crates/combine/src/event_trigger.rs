//! A panel's event triggers: the `refresh.on_event` entries of a plugin.json. It mirrors
//! `combined`'s `model/event_trigger.rs` (the shape checks) and `core/event_triggers.rs` (the
//! checks of what a topic and a schema mean), with the built-in topic names, the pattern grammar
//! and the schema subset's load refusals copied from `core`; `tests/plugin_parity.rs` locks the
//! two together. Pure: no I/O.

use serde_json::Value;

use crate::plugin_manifest::{valid_plugin_name, ManifestError, ManifestErrorKind};
use crate::schema_subset::load_schema;
use crate::strict_json::StrictValue;

/// The most triggers one panel type's `on_event` holds.
pub const ON_EVENT_MAX: usize = 16;

/// The most bytes of a topic pattern.
const PATTERN_MAX_BYTES: usize = 128;
/// The most bytes of an `agent/` topic.
const TOPIC_MAX_BYTES: usize = 128;
/// The most bytes of an `agent/` topic's name, after the slash.
const TOPIC_NAME_MAX_BYTES: usize = 64;

/// The built-in space event topics, in daemon catalogue order.
const BUILT_IN_TOPICS: [&str; 18] = [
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

/// One `refresh.on_event` entry: a topic pattern, and for `agent/` topics the JSON Schema the
/// payloads must pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTrigger {
    pub topic: String,
    pub schema: Option<Value>,
}

/// Parses the value of `panels.{t}.refresh.on_event`: a list of 1 to [`ON_EVENT_MAX`] objects
/// with a string `topic` and an optional object `schema`, no topic twice. The first failure
/// wins: the list, then each entry in index order (its shape, its schema, its topic).
pub fn parse_on_event(t: &str, value: &StrictValue) -> Result<Vec<EventTrigger>, ManifestError> {
    let panel = |detail: String| ManifestError::new(ManifestErrorKind::Panel, detail);
    let items = value
        .as_array()
        .filter(|items| (1..=ON_EVENT_MAX).contains(&items.len()))
        .ok_or_else(|| {
            panel(format!(
                "panels.{t}.refresh.on_event must be a list of 1 to {ON_EVENT_MAX} triggers"
            ))
        })?;
    let mut triggers: Vec<EventTrigger> = Vec::with_capacity(items.len());
    for (i, item) in items.iter().enumerate() {
        let shape = || {
            panel(format!(
                "panels.{t}.refresh.on_event[{i}] must be an object with a string topic and an optional schema"
            ))
        };
        let entries = item.as_object().ok_or_else(shape)?;
        if entries
            .iter()
            .any(|(key, _)| key != "topic" && key != "schema")
        {
            return Err(shape());
        }
        let topic = item
            .get("topic")
            .and_then(StrictValue::as_str)
            .ok_or_else(shape)?;
        let schema = match item.get("schema") {
            None => None,
            Some(schema @ StrictValue::Object(_)) => Some(schema.to_value()),
            Some(_) => {
                return Err(panel(format!(
                    "panels.{t}.refresh.on_event[{i}].schema must be an object"
                )))
            }
        };
        if let Some(j) = triggers.iter().position(|earlier| earlier.topic == topic) {
            return Err(panel(format!(
                "panels.{t}.refresh.on_event[{i}].topic repeats on_event[{j}]"
            )));
        }
        triggers.push(EventTrigger {
            topic: topic.to_owned(),
            schema,
        });
    }
    Ok(triggers)
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum TriggerClass {
    Agent,
    BuiltIn,
    Plugin,
}

fn is_prefix_pattern(pattern: &str) -> bool {
    pattern.ends_with(".*") || pattern.ends_with("/*")
}

fn name_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
}

/// Whether an agent may emit `topic`: `agent/<name>`, the name 1 to 64 bytes of `[a-z0-9_.-]`.
fn agent_topic(topic: &str) -> bool {
    if topic.is_empty() || topic.len() > TOPIC_MAX_BYTES {
        return false;
    }
    match topic.split_once('/') {
        Some(("agent", name)) => {
            !name.is_empty() && name.len() <= TOPIC_NAME_MAX_BYTES && name.chars().all(name_char)
        }
        _ => false,
    }
}

fn plugin_topic(topic: &str) -> bool {
    topic.len() <= TOPIC_MAX_BYTES
        && topic
            .strip_prefix("plugin/")
            .and_then(|path| path.split_once('/'))
            .is_some_and(|(plugin, name)| {
                valid_plugin_name(plugin)
                    && (1..=TOPIC_NAME_MAX_BYTES).contains(&name.len())
                    && name.chars().all(name_char)
            })
}

fn plugin_prefix(topic: &str) -> bool {
    if topic == "plugin/*" {
        return true;
    }
    if let Some(plugin) = topic
        .strip_prefix("plugin/")
        .and_then(|t| t.strip_suffix("/*"))
    {
        return valid_plugin_name(plugin);
    }
    topic.strip_suffix('*').is_some_and(|body| {
        plugin_topic(body)
            && body
                .rsplit_once('/')
                .is_some_and(|(_, name)| name.len() < TOPIC_NAME_MAX_BYTES)
    })
}

/// Exact agent/plugin names such as `agent/build.` are allowed by the topic grammar.
fn pattern_grammar(pattern: &str) -> bool {
    let prefix = is_prefix_pattern(pattern);
    if !prefix && (agent_topic(pattern) || plugin_topic(pattern)) {
        return true;
    }
    let body = if prefix {
        &pattern[..pattern.len() - 1]
    } else {
        pattern
    };
    let bytes = body.as_bytes();
    if prefix && bytes.len() < 2 {
        return false;
    }
    if !prefix && matches!(bytes.last(), Some(b'.' | b'/')) {
        return false;
    }
    match bytes.first() {
        Some(first) if first.is_ascii_lowercase() || first.is_ascii_digit() => {}
        _ => return false,
    }
    bytes.iter().all(|byte| {
        byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || matches!(byte, b'_' | b'.' | b'/' | b'-')
    })
}

fn classify_trigger_topic(topic: &str) -> Option<TriggerClass> {
    let prefix = is_prefix_pattern(topic);
    if (!prefix && agent_topic(topic)) || (prefix && topic.starts_with("agent/")) {
        return Some(TriggerClass::Agent);
    }
    if (prefix && plugin_prefix(topic)) || (!prefix && plugin_topic(topic)) {
        return Some(TriggerClass::Plugin);
    }
    let built_in = if prefix {
        let body = &topic[..topic.len() - 1];
        BUILT_IN_TOPICS
            .iter()
            .any(|known| known.len() > body.len() && known.starts_with(body))
    } else {
        BUILT_IN_TOPICS.contains(&topic)
    };
    built_in.then_some(TriggerClass::BuiltIn)
}

/// Phase 2 of the `on_event` checks (meaning), for panel type `t`: each trigger in index order,
/// its checks in order, and the first failure wins. All errors are kind `panel`.
pub fn check_on_event(t: &str, triggers: &[EventTrigger]) -> Result<(), ManifestError> {
    for (i, trigger) in triggers.iter().enumerate() {
        let at = format!("panels.{t}.refresh.on_event[{i}]");
        let fail = |detail: String| ManifestError::new(ManifestErrorKind::Panel, detail);
        if trigger.topic.is_empty()
            || trigger.topic.len() > PATTERN_MAX_BYTES
            || !pattern_grammar(&trigger.topic)
        {
            return Err(fail(format!(
                "{at}.topic must be 1 to 128 bytes of a-z, 0-9, _, ., - and /, starting with a letter or digit: an exact topic, or a prefix ending in .* or /*"
            )));
        }
        let Some(class) = classify_trigger_topic(&trigger.topic) else {
            return Err(fail(format!(
                "{at}.topic names no topic: give a built-in, agent/<name> or plugin/<plugin>/<name> topic, or a prefix of them ending in .* or /*"
            )));
        };
        match (class, &trigger.schema) {
            (TriggerClass::Agent, None) => {
                return Err(fail(format!(
                    "{at} listens to agent/ topics, so it must give the schema their payloads must pass"
                )))
            }
            (TriggerClass::BuiltIn, Some(_)) => {
                return Err(fail(format!(
                    "{at} listens to built-in topics, whose payloads are fixed, so it must not give a schema"
                )))
            }
            (TriggerClass::Plugin, Some(_)) => {
                return Err(fail(format!(
                    "{at} listens to plugin/ topics, whose owning plugins supply the schemas, so it must not give a schema"
                )))
            }
            _ => {}
        }
        if let Some(schema) = &trigger.schema {
            if let Err((pointer, refusal)) = load_schema(schema, "") {
                return Err(fail(format!("{at}.schema{pointer}: {refusal}")));
            }
            if schema.get("type") != Some(&Value::String("object".to_owned())) {
                return Err(fail(format!(
                    "{at}.schema must have \"type\": \"object\" at its root: an event payload is a JSON object"
                )));
            }
        }
    }
    Ok(())
}

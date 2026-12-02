//! A panel's event triggers: the `refresh.on_event` entries of a plugin manifest, and the
//! limits of the Events panel that share their topics. Phase 1 of the checks (shape) lives
//! here; the meaning of a topic or a schema is checked in core.

use super::plugin_manifest::{ManifestError, ManifestErrorKind};
use super::strict_json::StrictValue;

/// The most triggers one panel type's `on_event` holds.
pub const ON_EVENT_MAX: usize = 16;
/// How many events an Events panel keeps, and `ctx.events.recent` returns, when none is asked.
pub const EVENTS_KEEP_DEFAULT: usize = 50;
/// The most events an Events panel keeps, and `ctx.events.recent` returns.
pub const EVENTS_KEEP_MAX: usize = 200;

/// One `refresh.on_event` entry: a topic pattern, and for `agent/` topics the JSON Schema the
/// payloads must pass.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventTrigger {
    pub topic: String,
    pub schema: Option<serde_json::Value>,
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

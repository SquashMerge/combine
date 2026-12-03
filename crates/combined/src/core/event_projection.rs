//! The Events panel's projection: the last events of a space's ring that match a panel's
//! topics, written as `combine/log@1` lines. `select` is the cheap scan the server loop runs;
//! `render` builds the text and can run anywhere. Nothing is persisted.

use serde_json::Value;

use super::event_bus::EventBus;
use super::event_delivery::{check_patterns, pattern_matches};
use super::event_triggers::classify_trigger_topic;
use super::records::format_rfc3339_ms;
use crate::model::{cut_json, json_len, BusEvent, EventCursor, SpaceId};

/// The most bytes of JSON text one line's `text` takes, the cut mark included.
pub const LINE_TEXT_MAX_BYTES: usize = 4_096;

const CUT: &str = "\u{2026}";

/// The events a projection shows, and where in the ring they were read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionInput {
    /// The last `keep` matching events, oldest first.
    pub events: Vec<BusEvent>,
    /// The ring's head when they were read, `None` while the space had no bus.
    pub through: Option<EventCursor>,
}

/// A projection's result.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Projection {
    /// The `combine/log@1` result as JSON text.
    pub text: String,
    /// How many records it holds.
    pub records: usize,
}

/// One event as a log line, before it is written out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionLine {
    pub level: &'static str,
    pub text: String,
}

/// Why a `topics` param was refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TopicsRefusal;

/// Parses an Events panel's `topics` param: 1 to 16 patterns separated by single spaces, each
/// in the pattern grammar and naming a built-in or an `agent/` topic.
pub fn parse_topics_param(text: &str) -> Result<Vec<String>, TopicsRefusal> {
    let patterns: Vec<String> = text.split(' ').map(str::to_owned).collect();
    check_patterns(&patterns).map_err(|_| TopicsRefusal)?;
    if patterns
        .iter()
        .any(|pattern| classify_trigger_topic(pattern).is_none())
    {
        return Err(TopicsRefusal);
    }
    Ok(patterns)
}

/// The last `keep` events of `space`'s ring that match any of `patterns`, oldest first: one
/// scan of the ring, and a clone of the events kept.
pub fn select(
    bus: &EventBus,
    space: &SpaceId,
    patterns: &[String],
    keep: usize,
) -> ProjectionInput {
    let mut events: Vec<BusEvent> = bus
        .events_after(space, 0)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .filter(|event| {
            patterns
                .iter()
                .any(|pattern| pattern_matches(pattern, &event.topic))
        })
        .take(keep)
        .cloned()
        .collect();
    events.reverse();
    ProjectionInput {
        events,
        through: bus.head(space),
    }
}

/// Writes the `combine/log@1` result for `input`, one record per event.
pub fn render(input: &ProjectionInput) -> Projection {
    let mut text = String::from("{\"type\":\"combine/log@1\",\"records\":[");
    for (index, event) in input.events.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        let line = projection_line(event);
        text.push_str(&format!(
            "{{\"at\":{},\"level\":\"{}\",\"source\":{},\"text\":{}}}",
            quoted(&format_rfc3339_ms(event.time_ms)),
            line.level,
            quoted(&event.topic),
            quoted(&line.text),
        ));
    }
    text.push_str("]}");
    Projection {
        text,
        records: input.events.len(),
    }
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

/// One event's level and text: the topic's wording, control characters escaped, and the text
/// cut so its JSON text is at most [`LINE_TEXT_MAX_BYTES`].
pub fn projection_line(event: &BusEvent) -> ProjectionLine {
    let payload: Option<Value> = serde_json::from_str(&event.payload).ok();
    let (level, text) = payload
        .as_ref()
        .and_then(|payload| describe(&event.topic, payload))
        .unwrap_or(("info", event.topic.clone()));
    ProjectionLine {
        level,
        text: log_text(&text),
    }
}

/// A log line's text: control characters escaped, and cut with `…` so its JSON text is at most
/// [`LINE_TEXT_MAX_BYTES`].
pub(crate) fn log_text(text: &str) -> String {
    let escaped = escape_controls(text);
    if json_len(&escaped) <= LINE_TEXT_MAX_BYTES {
        escaped
    } else {
        let mut cut = cut_json(&escaped, LINE_TEXT_MAX_BYTES - json_len(CUT));
        cut.push_str(CUT);
        cut
    }
}

fn field<'a>(payload: &'a Value, name: &str) -> Option<&'a str> {
    payload.get(name)?.as_str()
}

fn number(payload: &Value, name: &str) -> Option<u64> {
    payload.get(name)?.as_u64()
}

/// The `error.message` of a payload: `Some(None)` for a null error, `None` when it is neither
/// null nor an object with a string message.
fn error_message(payload: &Value) -> Option<Option<&str>> {
    match payload.get("error")? {
        Value::Null => Some(None),
        error => Some(Some(error.get("message")?.as_str()?)),
    }
}

fn with_error(mut text: String, error: Option<&str>) -> String {
    if let Some(message) = error {
        text.push_str(" \u{2014} ");
        text.push_str(message);
    }
    text
}

fn describe(topic: &str, payload: &Value) -> Option<(&'static str, String)> {
    let info = |text: String| Some(("info", text));
    match topic {
        "agent.status" => {
            let status = payload.get("status")?;
            if status.is_null() {
                return info("no status".to_owned());
            }
            let state = field(status, "state")?;
            let mut text = state.to_owned();
            if state == "unknown" {
                if let Some(word) = field(status, "word") {
                    text.push_str(&format!(" ({word})"));
                }
            }
            if let Some(progress) = status
                .get("progress")
                .filter(|progress| progress.is_i64() || progress.is_u64())
            {
                text.push_str(&format!(" {progress}%"));
            }
            if let Some(msg) = field(status, "msg").filter(|msg| !msg.is_empty()) {
                text.push_str(&format!(" \u{2014} {msg}"));
            }
            let level = if matches!(state, "blocked" | "error") {
                "warn"
            } else {
                "info"
            };
            Some((level, text))
        }
        "agent.turn" => info(format!(
            "turn {} ({})",
            number(payload, "turn")?,
            field(payload, "state")?
        )),
        "terminal.created" => {
            let argv: Option<Vec<&str>> = payload
                .get("argv")?
                .as_array()?
                .iter()
                .map(Value::as_str)
                .collect();
            info(format!(
                "{} created: {}",
                field(payload, "terminal")?,
                argv?.join(" ")
            ))
        }
        "terminal.finished" => {
            let terminal = field(payload, "terminal")?;
            match payload.get("exit_code")? {
                Value::Null => info(format!("{terminal} finished")),
                code if code.is_i64() || code.is_u64() => {
                    info(format!("{terminal} finished (exit code {code})"))
                }
                _ => None,
            }
        }
        "terminal.lost" | "terminal.restarted" => {
            let word = topic.strip_prefix("terminal.")?;
            info(format!("{} {word}", field(payload, "terminal")?))
        }
        "panel.created" => info(format!(
            "{} created ({})",
            field(payload, "panel")?,
            field(payload, "renderer")?
        )),
        "panel.state" => {
            let text = format!(
                "{} revision {}: {}",
                field(payload, "panel")?,
                number(payload, "revision")?,
                field(payload, "state")?
            );
            info(with_error(text, error_message(payload)?))
        }
        "panel.rendered" => info(format!(
            "{} revision {} rendered",
            field(payload, "panel")?,
            number(payload, "revision")?
        )),
        "panel.render_failed" => {
            let text = format!(
                "{} revision {} failed to render",
                field(payload, "panel")?,
                number(payload, "revision")?
            );
            info(with_error(text, error_message(payload)?))
        }
        "panel.closed" | "panel.removed" | "panel.pinned" => {
            let word = topic.strip_prefix("panel.")?;
            info(format!("{} {word}", field(payload, "panel")?))
        }
        "layout.changed" => info(format!(
            "layout revision {}",
            number(payload, "layout_revision")?
        )),
        _ => None,
    }
}

fn needs_escape(c: char) -> bool {
    matches!(
        u32::from(c),
        0..=0x1f
            | 0x7f..=0x9f
            | 0x061c
            | 0x200e
            | 0x200f
            | 0x2028
            | 0x2029
            | 0x202a..=0x202e
            | 0x2066..=0x2069
    )
}

/// Replaces every control, line separator and bidi formatting character with its six
/// characters `\uXXXX`, hex in capitals.
fn escape_controls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if needs_escape(c) {
            out.push_str(&format!("\\u{:04X}", u32::from(c)));
        } else {
            out.push(c);
        }
    }
    out
}

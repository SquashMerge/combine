//! The Events panel's projection: the last events of a space's ring that match a panel's
//! topics, written as `combine/log@1` lines. `select` is the cheap scan the server loop runs;
//! `render` builds the text and can run anywhere. Nothing is persisted.
//!
//! What another program wrote or chose (an agent's message, an event's payload, a title, a panel's
//! ID) stands between Combine's own words, and the record's `ext.combine` says where, so the app
//! can draw the two apart whatever that text says.

use serde::Serialize;
use serde_json::Value;

use super::event_bus::EventBus;
use super::event_delivery::{check_patterns, pattern_matches};
use super::event_triggers::classify_trigger_topic;
use super::records::format_rfc3339_ms;
use crate::model::{
    cut_json, draws_nothing, json_len, parse_strict, BusEvent, EventCursor, EventSource,
    RefreshedEvent, SpaceId, StrictValue,
};

/// The most bytes of JSON text one line's `text` takes, the cut mark included.
pub const LINE_TEXT_MAX_BYTES: usize = 4_096;

/// The most characters of an agent's or a plugin's payload a line shows, the cut mark included.
pub const PAYLOAD_PIECE_CHARS: usize = 200;

const CUT: &str = "\u{2026}";
/// What stands before another program's text, for a reader of the plain text.
const DASH: &str = " \u{2014} ";
/// The same before a payload, which nothing else in the line introduces.
const FOREIGN: &str = " \u{2014} text from another program: ";

/// The events a projection shows, and where in the ring they were read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectionInput {
    /// The last `keep` matching events, oldest first.
    pub events: Vec<BusEvent>,
    /// The ring's head when they were read, `None` while the space had no bus.
    pub through: Option<EventCursor>,
    /// The backend instance the events' terminals are of.
    pub instance: Option<String>,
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
    pub parts: LineParts,
}

/// What a line is made of, as its record's `ext.combine`: only the Events panel can write that
/// key, since no plugin can be named `combine`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct LineParts {
    /// The terminal the line is about, or whose agent sent the event.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminal: Option<String>,
    /// The backend instance it is of. Another one may give its ID to another terminal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instance: Option<String>,
    /// Its name when the event came, which `text` starts with.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The agent's state, which follows the name and `: ` in `text`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    /// Where in `text` other programs' words stand: start and end in UTF-16 units, in order.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub theirs: Vec<(usize, usize)>,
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
        instance: bus.instance().map(str::to_owned),
    }
}

/// Writes the `combine/log@1` result for `input`, one record per event.
pub fn render(input: &ProjectionInput) -> Projection {
    let mut text = String::from("{\"type\":\"combine/log@1\",\"records\":[");
    for (index, event) in input.events.iter().enumerate() {
        if index > 0 {
            text.push(',');
        }
        let mut line = projection_line(event);
        if line.parts.terminal.is_some() {
            line.parts.instance.clone_from(&input.instance);
        }
        text.push_str(&format!(
            "{{\"at\":{},\"level\":\"{}\",\"source\":{},\"text\":{}",
            quoted(&format_rfc3339_ms(event.time_ms)),
            line.level,
            quoted(&event.topic),
            quoted(&line.text),
        ));
        // Written even when empty: a record without it is a line of an older daemon.
        if let Ok(parts) = serde_json::to_string(&line.parts) {
            text.push_str(&format!(",\"ext\":{{\"combine\":{parts}}}"));
        }
        text.push('}');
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

/// One event's level, text and parts: the topic's wording, control characters escaped, and the
/// text cut so its JSON text is at most [`LINE_TEXT_MAX_BYTES`].
pub fn projection_line(event: &BusEvent) -> ProjectionLine {
    let payload: Option<Value> = serde_json::from_str(&event.payload).ok();
    payload
        .as_ref()
        .and_then(|payload| describe(event, payload))
        .unwrap_or_else(|| Words::new(&event.topic))
        .line()
}

/// A line as it is put together, from its start.
#[derive(Default)]
struct Words {
    warn: bool,
    text: String,
    parts: LineParts,
}

impl Words {
    fn new(words: &str) -> Words {
        Words::default().own(words)
    }

    /// Combine's own words.
    fn own(mut self, words: &str) -> Words {
        self.text.push_str(&escape_controls(words));
        self
    }

    /// Words another program chose.
    fn theirs(mut self, words: &str) -> Words {
        let words = one_line(words);
        if !words.is_empty() {
            let start = utf16_len(&self.text);
            self.text.push_str(&escape_controls(&words));
            self.parts.theirs.push((start, utf16_len(&self.text)));
        }
        self
    }

    /// The same at the line's end, after `before`; neither when there are none.
    fn quoting(self, before: &str, words: &str) -> Words {
        if one_line(words).is_empty() {
            return self;
        }
        self.own(before).theirs(words)
    }

    /// The start of a line about `terminal`, or about what its agent did: the name.
    fn about(event: &BusEvent, terminal: &str) -> Words {
        let name = escape_controls(event.about.name.as_deref().unwrap_or(terminal));
        Words {
            warn: false,
            text: name.clone(),
            parts: LineParts {
                terminal: Some(terminal.to_owned()),
                name: Some(name),
                ..LineParts::default()
            },
        }
    }

    fn line(mut self) -> ProjectionLine {
        let text = log_text(&self.text);
        let end = utf16_len(&text);
        self.parts.theirs.retain_mut(|(start, to)| {
            *to = end.min(*to);
            *start < *to
        });
        ProjectionLine {
            level: if self.warn { "warn" } else { "info" },
            text,
            parts: self.parts,
        }
    }
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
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

fn describe(event: &BusEvent, payload: &Value) -> Option<Words> {
    let topic = event.topic.as_str();
    let about = |words: &str| Some(Words::about(event, field(payload, "terminal")?).own(words));
    let panel = || Some(Words::default().theirs(field(payload, "panel")?));
    let revision = || Some(panel()?.own(&format!(" revision {}", number(payload, "revision")?)));
    match topic {
        "agent.status" => {
            let status = payload.get("status")?;
            if status.is_null() {
                return about(": no status");
            }
            let state = field(status, "state")?;
            let mut words = about(&format!(": {state}"))?;
            words.parts.state = Some(state.to_owned());
            words.warn = matches!(state, "blocked" | "error");
            // What a blocked agent waits for, or a program's own word for a state Combine doesn't know.
            words = match (state, field(status, "kind"), field(status, "word")) {
                ("blocked", Some(kind), _) => words.own(&format!(" ({kind})")),
                ("unknown", _, Some(word)) => words.own(" (").theirs(word).own(")"),
                _ => words,
            };
            if let Some(progress) = status
                .get("progress")
                .filter(|progress| progress.is_i64() || progress.is_u64())
            {
                words = words.own(&format!(" {progress}%"));
            }
            Some(words.quoting(DASH, field(status, "msg").unwrap_or_default()))
        }
        "agent.turn" => about(&format!(
            ": turn {} ended ({})",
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
            Some(about(" created")?.quoting(DASH, &argv?.join(" ")))
        }
        "terminal.finished" => match payload.get("exit_code")? {
            Value::Null => about(" finished"),
            code if code.is_i64() || code.is_u64() => {
                about(&format!(" finished (exit code {code})"))
            }
            _ => None,
        },
        "terminal.lost" => about(" lost"),
        "terminal.restarted" => about(" restarted"),
        "panel.created" => {
            Some(panel()?.own(&format!(" created ({})", field(payload, "renderer")?)))
        }
        "panel.state" => {
            let words = revision()?.own(&format!(": {}", field(payload, "state")?));
            Some(words.quoting(DASH, error_message(payload)?.unwrap_or_default()))
        }
        "panel.rendered" => Some(revision()?.own(" rendered")),
        "panel.render_failed" => {
            let words = revision()?.own(" failed to render");
            Some(words.quoting(DASH, error_message(payload)?.unwrap_or_default()))
        }
        "panel.closed" => Some(panel()?.own(" closed")),
        "panel.removed" => Some(panel()?.own(" removed")),
        "panel.pinned" => Some(panel()?.own(" pinned")),
        "layout.changed" => Some(Words::new(&format!(
            "layout revision {}",
            number(payload, "layout_revision")?
        ))),
        "issue.selected" | "pull_request.selected" => {
            let (one, _) = item_words(topic);
            match payload.get("value")? {
                Value::Null => Some(Words::new(&format!("{one} no longer selected"))),
                chosen => Some(
                    Words::new(&format!("{one} selected"))
                        .quoting(DASH, &item(chosen, event.about.titles.first())?),
                ),
            }
        }
        "issue.refreshed" | "pull_request.refreshed" => {
            let (one, many) = item_words(topic);
            let loaded = match number(payload, "count")? {
                0 => format!(" loaded no {many}"),
                1 => format!(" loaded 1 {one}"),
                count => format!(" loaded {count} {many}"),
            };
            let first: Option<Vec<String>> = payload
                .get("refs")?
                .as_array()?
                .iter()
                .take(RefreshedEvent::TITLES_MAX)
                .enumerate()
                .map(|(at, reference)| item(reference, event.about.titles.get(at)))
                .collect();
            Some(panel()?.own(&loaded).quoting(DASH, &first?.join(", ")))
        }
        _ => Some(sent(event)?.quoting(FOREIGN, &payload_piece(&event.payload))),
    }
}

/// Who sent an `agent/` or `plugin/` event. `None` for any other topic.
fn sent(event: &BusEvent) -> Option<Words> {
    let topic = &event.topic;
    if !topic.starts_with("agent/") && !topic.starts_with("plugin/") {
        return None;
    }
    let sender = match &event.source {
        EventSource::Agent { terminal: Some(id) } => Words::about(event, &id.0),
        EventSource::Agent { terminal: None } => Words::new("an agent with no terminal"),
        EventSource::Panel { panel, .. } | EventSource::Loader { panel } => {
            Words::new("panel ").theirs(panel)
        }
        EventSource::Daemon | EventSource::Client { .. } => return None,
    };
    Some(sender.own(&format!(" sent {topic}")))
}

fn item_words(topic: &str) -> (&'static str, &'static str) {
    if topic.starts_with("issue.") {
        ("issue", "issues")
    } else {
        ("pull request", "pull requests")
    }
}

/// `#524 Its title`, `ENG-23 Its title`, or `<scope>#<id>` for one whose title isn't known.
fn item(reference: &Value, title: Option<&String>) -> Option<String> {
    let id = field(reference, "id")?;
    let numbered = id.bytes().all(|b| b.is_ascii_digit());
    Some(match title.filter(|title| !title.is_empty()) {
        Some(title) if numbered => format!("#{id} {title}"),
        Some(title) => format!("{id} {title}"),
        None if numbered => format!("{}#{id}", field(reference, "scope")?),
        None => id.to_owned(),
    })
}

/// The start of a payload as `name: value, name: value`, in its own order, on one line. A payload
/// with no fields gives none.
fn payload_piece(payload: &str) -> String {
    let mut piece = String::new();
    match parse_strict(payload.as_bytes()) {
        Ok(StrictValue::Object(fields)) => {
            for (name, value) in fields {
                if !piece.is_empty() {
                    piece.push_str(", ");
                }
                piece.push_str(&name);
                piece.push_str(": ");
                match value {
                    StrictValue::String(text) => piece.push_str(&text),
                    other => piece.push_str(&other.to_value().to_string()),
                }
                if piece.chars().nth(PAYLOAD_PIECE_CHARS).is_some() {
                    break;
                }
            }
        }
        _ => piece.push_str(payload.trim()),
    }
    let escaped = escape_controls(&piece);
    match escaped.char_indices().nth(PAYLOAD_PIECE_CHARS) {
        None => escaped,
        Some(_) => {
            let mut cut: String = escaped.chars().take(PAYLOAD_PIECE_CHARS - 1).collect();
            cut.push_str(CUT);
            cut
        }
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

/// Another program's words with each run of spaces, and of what looks like them, as one space:
/// enough of them would wrap what follows onto a row of its own. Empty when nothing would show.
fn one_line(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut spaced = false;
    for c in text.chars() {
        // The blank braille pattern, the Hangul fillers and the Mongolian vowel separator are drawn
        // as a gap.
        let blank = c.is_whitespace()
            || matches!(
                c,
                '\u{115F}' | '\u{1160}' | '\u{180E}' | '\u{2800}' | '\u{3164}' | '\u{FFA0}'
            );
        let space = !needs_escape(c) && (blank || (spaced && draws_nothing(c)));
        if !space {
            out.push(c);
        } else if !spaced {
            out.push(' ');
        }
        spaced = space;
    }
    let shows = |c: char| c != ' ' && (needs_escape(c) || !draws_nothing(c));
    if out.chars().any(shows) {
        out
    } else {
        String::new()
    }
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

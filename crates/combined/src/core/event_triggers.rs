//! Event triggers: what a panel's `on_event` may name, the check an `agent/` payload passes
//! before it is appended, which matching events a panel admits, the cursor that finds the new
//! events of a space, and the snapshot a loader's `ctx.events` reads. All of it is pure: the
//! scheduler and the server loop call it with the bus and the table in hand.

use std::slice;
use std::sync::Arc;

use serde_json::Value;

use super::event_bus::{classify_topic, is_plugin_topic, EventBus, TOPIC_NAME_MAX_BYTES};
use super::event_delivery::{check_patterns, pattern_matches};
use super::event_topics::BUILT_IN_TOPICS;
use super::records::{Schema, SchemaError, Violation};
use crate::model::{
    valid_plugin_name, BusEvent, EventCause, EventCursor, EventTrigger, ManifestError,
    ManifestErrorKind, Millis, Provenance, SpaceId,
};
use crate::ports::{LoaderEvents, RecentEvent, TriggerContext};

/// How long after a panel's event run starts its `agent` and `automatic` events are dropped.
pub const EVENT_RUN_GAP_MS: u64 = 2_000;
/// The most bytes of a [`TriggerRejection`]'s pointer, the cut mark included.
pub const REJECTION_POINTER_MAX_BYTES: usize = 256;
/// The most bytes of a [`TriggerRejection`]'s violation message, the cut mark included.
pub const REJECTION_MESSAGE_MAX_BYTES: usize = 512;
/// The most bytes of [`TriggerRejection::message`].
pub const REJECTION_MAX_BYTES: usize = 1_536;

const CUT: &str = "\u{2026}";

/// Which kind of topic a trigger names.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TriggerClass {
    /// `agent/` topics: free-form payloads that carry the trigger's schema.
    Agent,
    /// Built-in topics: fixed payloads, no schema.
    BuiltIn,
    /// Manifest-owned topics: the producer's declaration supplies the schema.
    Plugin,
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
        is_plugin_topic(body)
            && body
                .rsplit_once('/')
                .is_some_and(|(_, name)| name.len() < TOPIC_NAME_MAX_BYTES)
    })
}

/// What a trigger names, independent of which plugins are currently installed.
pub fn classify_trigger_topic(topic: &str) -> Option<TriggerClass> {
    let prefix = topic.ends_with(".*") || topic.ends_with("/*");
    if (!prefix && classify_topic(topic).is_ok()) || (prefix && topic.starts_with("agent/")) {
        return Some(TriggerClass::Agent);
    }
    if (prefix && plugin_prefix(topic)) || (!prefix && is_plugin_topic(topic)) {
        return Some(TriggerClass::Plugin);
    }
    let built_in = if prefix {
        let body = &topic[..topic.len() - 1];
        BUILT_IN_TOPICS
            .iter()
            .any(|known| known.topic.len() > body.len() && known.topic.starts_with(body))
    } else {
        BUILT_IN_TOPICS.iter().any(|known| known.topic == topic)
    };
    built_in.then_some(TriggerClass::BuiltIn)
}

/// Phase 2 of the `on_event` checks (meaning), for panel type `t`: each trigger in index order,
/// its checks in order, and the first failure wins. All errors are kind `panel`.
pub fn check_on_event(t: &str, triggers: &[EventTrigger]) -> Result<(), ManifestError> {
    for (i, trigger) in triggers.iter().enumerate() {
        let at = format!("panels.{t}.refresh.on_event[{i}]");
        let fail = |detail: String| ManifestError::new(ManifestErrorKind::Panel, detail);
        if check_patterns(slice::from_ref(&trigger.topic)).is_err() {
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
            if let Err(error) = Schema::from_value(schema.clone()) {
                return Err(fail(format!(
                    "{at}.schema{}: {}",
                    error.pointer, error.refusal
                )));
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

/// A trigger with its schema loaded.
#[derive(Debug)]
pub struct CompiledTrigger {
    pub topic: String,
    pub schema: Option<Schema>,
}

/// Loads each trigger's schema, in order; the first refusal is the error.
pub fn compile_triggers(triggers: &[EventTrigger]) -> Result<Vec<CompiledTrigger>, SchemaError> {
    triggers
        .iter()
        .map(|trigger| {
            let schema = trigger
                .schema
                .as_ref()
                .map(|schema| Schema::from_value(schema.clone()))
                .transpose()?;
            Ok(CompiledTrigger {
                topic: trigger.topic.clone(),
                schema,
            })
        })
        .collect()
}

/// One panel of a space's trigger table.
#[derive(Debug, Clone, Copy)]
pub struct TableEntry<'a> {
    pub panel: &'a str,
    /// `<plugin>@<major>/<panel type>` for a panel that runs a loader; `None` for an Events
    /// panel.
    pub loader: Option<&'a str>,
    pub triggers: &'a [CompiledTrigger],
}

/// Cuts `text` to at most `max` bytes on a character boundary, the cut mark included.
fn cut_marked(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max.saturating_sub(CUT.len());
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    format!("{}{CUT}", &text[..end])
}

/// Why an `agent/` payload was refused: the first matching trigger schema it failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerRejection {
    pub panel: String,
    pub topic: String,
    /// The JSON pointer of the failing node, empty for the payload itself.
    pub pointer: String,
    /// The validator's message.
    pub violation: String,
}

impl TriggerRejection {
    /// What `emit_event` answers: it names the panel and the topic, then where and why. A
    /// payload key may appear in the pointer; nothing else of the payload is quoted, because
    /// violation messages are built from schema text. The pointer is cut to 256 bytes, the
    /// violation to 512, and the whole to 1,536.
    pub fn message(&self) -> String {
        let panel = serde_json::to_string(&self.panel).unwrap_or_else(|_| "\"\"".to_owned());
        let pointer = if self.pointer.is_empty() {
            "the payload".to_owned()
        } else {
            cut_marked(&self.pointer, REJECTION_POINTER_MAX_BYTES)
        };
        let violation = cut_marked(&self.violation, REJECTION_MESSAGE_MAX_BYTES);
        cut_marked(
            &format!(
                "the payload fails panel {panel}'s trigger on {}: {pointer} {violation}",
                self.topic
            ),
            REJECTION_MAX_BYTES,
        )
    }
}

fn table_order<'a, 'b>(table: &'b [TableEntry<'a>]) -> Vec<&'b TableEntry<'a>> {
    let mut order: Vec<&TableEntry<'a>> = table.iter().collect();
    order.sort_by(|a, b| a.panel.cmp(b.panel));
    order
}

/// The ingest check: the first trigger of the table, panels in byte order and triggers in
/// index order, that matches `topic`, carries a schema and fails `payload`. The payload is
/// parsed once, and only when such a trigger exists.
pub fn check_payload(
    table: &[TableEntry<'_>],
    topic: &str,
    payload: &str,
) -> Result<(), TriggerRejection> {
    let mut parsed: Option<Result<Value, ()>> = None;
    for entry in table_order(table) {
        for trigger in &entry.triggers_for(topic) {
            let Some(schema) = &trigger.schema else {
                continue;
            };
            let value = parsed
                .get_or_insert_with(|| serde_json::from_str::<Value>(payload).map_err(|_| ()))
                .as_ref();
            let violation = match value {
                Ok(value) => schema.validate(value).err(),
                Err(()) => Some(Violation {
                    pointer: String::new(),
                    message: "isn't JSON".to_owned(),
                }),
            };
            if let Some(violation) = violation {
                return Err(TriggerRejection {
                    panel: entry.panel.to_owned(),
                    topic: topic.to_owned(),
                    pointer: violation.pointer,
                    violation: violation.message,
                });
            }
        }
    }
    Ok(())
}

impl TableEntry<'_> {
    fn triggers_for(&self, topic: &str) -> Vec<&CompiledTrigger> {
        self.triggers
            .iter()
            .filter(|trigger| pattern_matches(&trigger.topic, topic))
            .collect()
    }
}

/// Whether `payload` passes every schema among `triggers` that matches `topic`: the re-check
/// before a matching event is admitted to one panel.
pub fn payload_passes(triggers: &[CompiledTrigger], topic: &str, payload: &str) -> bool {
    let entry = TableEntry {
        panel: "",
        loader: None,
        triggers,
    };
    check_payload(slice::from_ref(&entry), topic, payload).is_ok()
}

/// The schemas of every trigger in the table that matches `topic`, panels in byte order.
pub fn trigger_schemas<'a>(table: &'a [TableEntry<'a>], topic: &str) -> Vec<&'a Schema> {
    table_order(table)
        .into_iter()
        .flat_map(|entry| entry.triggers.iter())
        .filter(|trigger| pattern_matches(&trigger.topic, topic))
        .filter_map(|trigger| trigger.schema.as_ref())
        .collect()
}

/// Who listens to a topic, by trigger.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TriggerListeners {
    /// The panel ids, in byte order.
    pub panels: Vec<String>,
    /// The distinct loader references of those panels that run a loader, in byte order.
    pub loaders: Vec<String>,
}

/// The table's panels with a trigger matching `topic`, and their loaders.
pub fn trigger_listeners(table: &[TableEntry<'_>], topic: &str) -> TriggerListeners {
    let mut listeners = TriggerListeners::default();
    for entry in table_order(table) {
        if entry.triggers_for(topic).is_empty() {
            continue;
        }
        listeners.panels.push(entry.panel.to_owned());
        if let Some(loader) = entry.loader {
            listeners.loaders.push(loader.to_owned());
        }
    }
    listeners.loaders.sort();
    listeners.loaders.dedup();
    listeners
}

/// What the gate decided about one matching event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GateDecision {
    Admit,
    /// The panel is reloading: running, queued, deferred or projecting.
    DropPending,
    /// An `agent` or `automatic` event within the gap of the panel's last event run start.
    DropGap,
}

/// Admission for one panel: the start of its last event run, and the events dropped since.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct EventGate {
    last_started: Option<Millis>,
    dropped: u32,
}

impl EventGate {
    /// Decides one matching event, counting it when it is dropped. While the panel is pending
    /// every provenance is dropped; otherwise only `agent` and `automatic` events are, within
    /// [`EVENT_RUN_GAP_MS`] of the last start.
    pub fn offer(&mut self, provenance: Provenance, pending: bool, now: Millis) -> GateDecision {
        let decision = if pending {
            GateDecision::DropPending
        } else if matches!(provenance, Provenance::Agent | Provenance::Automatic)
            && self
                .last_started
                .is_some_and(|at| now < at.saturating_add(Millis(EVENT_RUN_GAP_MS)))
        {
            GateDecision::DropGap
        } else {
            GateDecision::Admit
        };
        if decision != GateDecision::Admit {
            self.dropped = self.dropped.saturating_add(1);
        }
        decision
    }

    /// An event run starts at `now`: returns the drops since the last start, resets the count
    /// and restarts the gap.
    pub fn started(&mut self, now: Millis) -> u32 {
        self.last_started = Some(now);
        std::mem::take(&mut self.dropped)
    }

    /// When a run may follow for the events dropped, if any were: the end of the last gap.
    pub fn follow_up(&self, now: Millis) -> Option<Millis> {
        (self.dropped > 0).then(|| {
            let gap = |at: Millis| at.saturating_add(Millis(EVENT_RUN_GAP_MS));
            self.last_started.map_or(now, gap)
        })
    }

    /// The events dropped since the last start.
    pub fn dropped(&self) -> u32 {
        self.dropped
    }
}

/// An event admitted to a panel, with the envelope captured at admission.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TriggerEvent {
    pub cursor: EventCursor,
    pub topic: String,
    pub provenance: Provenance,
    pub cause: Option<EventCause>,
    pub envelope: Arc<str>,
    pub coalesced: u32,
}

impl TriggerEvent {
    /// The event of the bus with `epoch`, with no drops counted yet.
    pub fn of(epoch: u64, event: &BusEvent) -> TriggerEvent {
        TriggerEvent {
            cursor: EventCursor {
                epoch,
                seq: event.seq,
            },
            topic: event.topic.clone(),
            provenance: event.provenance,
            cause: event.cause.clone(),
            envelope: Arc::from(event.to_json()),
            coalesced: 0,
        }
    }
}

/// Where one space's firing has read to.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TriggerCursor {
    state: CursorState,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum CursorState {
    #[default]
    Unanchored,
    /// Read up to the cursor; `None` while the space had no bus.
    Anchored(Option<EventCursor>),
}

impl TriggerCursor {
    /// The new events of `space`, oldest first, each with its cursor. The first call anchors
    /// at the bus's head and returns nothing. After that, a bus that appeared later, or one of
    /// a new epoch, is read from `seq` 0; an existing one after the cursor. Events the ring
    /// evicted before a call are skipped, and none is returned twice.
    pub fn advance<'a>(
        &mut self,
        bus: &'a EventBus,
        space: &SpaceId,
    ) -> Vec<(EventCursor, &'a BusEvent)> {
        let head = bus.head(space);
        let after = match self.state {
            CursorState::Unanchored => {
                self.state = CursorState::Anchored(head);
                return Vec::new();
            }
            CursorState::Anchored(read) => read,
        };
        let Some(head) = head else {
            return Vec::new();
        };
        let from = match after {
            Some(read) if read.epoch == head.epoch => read.seq,
            _ => 0,
        };
        self.state = CursorState::Anchored(Some(head));
        bus.events_after(space, from)
            .map(|event| {
                (
                    EventCursor {
                        epoch: head.epoch,
                        seq: event.seq,
                    },
                    event,
                )
            })
            .collect()
    }

    /// Anchors at the bus's head, as the first [`advance`](Self::advance) does, when the
    /// cursor isn't anchored yet; an anchored cursor stays where it is. The scheduler takes
    /// its first sight of a space this way while the space is inactive, so the events that come
    /// while it waits are read once it is used again. Anchor before the first refreshed
    /// append so that event, unlike existing backlog, is visible to `advance`.
    pub fn anchor(&mut self, bus: &EventBus, space: &SpaceId) {
        if self.state == CursorState::Unanchored {
            self.state = CursorState::Anchored(bus.head(space));
        }
    }

    /// Where the cursor has read to, `None` before it anchors or while the space had no bus.
    pub fn position(&self) -> Option<EventCursor> {
        match self.state {
            CursorState::Unanchored => None,
            CursorState::Anchored(read) => read,
        }
    }
}

/// Whether the declared pattern `declared` covers the argument `arg`: `arg` passes the pattern
/// grammar and is either the same text, or longer than the body of a declared prefix and
/// starting with it. A declared `agent/*` covers `agent/build` and `agent/x.*`.
pub fn covers(declared: &str, arg: &str) -> bool {
    if check_patterns(&[arg.to_owned()]).is_err() {
        return false;
    }
    if declared == arg {
        return true;
    }
    if declared.ends_with(".*") || declared.ends_with("/*") {
        let body = &declared[..declared.len() - 1];
        return arg.len() > body.len() && arg.starts_with(body);
    }
    false
}

/// The first declared topic, in manifest order, that covers `arg`.
pub fn covering<'a>(declared: &'a [String], arg: &str) -> Option<&'a str> {
    declared
        .iter()
        .map(String::as_str)
        .find(|pattern| covers(pattern, arg))
}

/// What a run may read: every ring event up to `recent_through` that matches any declared
/// topic, oldest first, and the event that started it. A cursor of another epoch than the
/// ring's, or none, gives no events.
pub fn loader_events(
    bus: &EventBus,
    space: &SpaceId,
    declared: &[String],
    recent_through: Option<EventCursor>,
    trigger: Option<&TriggerEvent>,
) -> LoaderEvents {
    let recent = match (recent_through, bus.epoch(space)) {
        (Some(through), Some(epoch)) if through.epoch == epoch => bus
            .events_after(space, 0)
            .take_while(|event| event.seq <= through.seq)
            .filter(|event| {
                declared
                    .iter()
                    .any(|pattern| pattern_matches(pattern, &event.topic))
            })
            .map(|event| RecentEvent {
                topic: event.topic.clone(),
                envelope: Arc::from(event.to_json()),
            })
            .collect(),
        _ => Vec::new(),
    };
    LoaderEvents {
        declared: declared.to_vec(),
        trigger: trigger.map(|event| TriggerContext {
            topic: event.topic.clone(),
            envelope: Arc::clone(&event.envelope),
            coalesced: event.coalesced,
        }),
        recent,
        through: recent_through,
    }
}

/// The answer to `ctx.events.on(topic, …)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OnAnswer {
    /// No declared topic covers the argument.
    Undeclared,
    /// The run's event is on the argument's topics.
    Match,
    /// The run has no event, or one on other topics.
    NoMatch,
}

/// Answers `ctx.events.on(arg, …)` for a run.
pub fn on_answer(events: &LoaderEvents, arg: &str) -> OnAnswer {
    if covering(&events.declared, arg).is_none() {
        return OnAnswer::Undeclared;
    }
    match &events.trigger {
        Some(trigger) if pattern_matches(arg, &trigger.topic) => OnAnswer::Match,
        _ => OnAnswer::NoMatch,
    }
}

/// An argument no declared topic covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Undeclared;

/// Answers `ctx.events.recent(args, limit)`: the envelopes of the last `limit` snapshot events
/// matching any argument, oldest first, and one label per argument, the declared topic that
/// covers it. Any uncovered argument is [`Undeclared`].
pub fn select_recent(
    events: &LoaderEvents,
    args: &[String],
    limit: usize,
) -> Result<(Vec<Arc<str>>, Vec<String>), Undeclared> {
    let labels = args
        .iter()
        .map(|arg| {
            covering(&events.declared, arg)
                .map(str::to_owned)
                .ok_or(Undeclared)
        })
        .collect::<Result<Vec<String>, Undeclared>>()?;
    let mut picked: Vec<Arc<str>> = events
        .recent
        .iter()
        .rev()
        .filter(|event| args.iter().any(|arg| pattern_matches(arg, &event.topic)))
        .take(limit)
        .map(|event| Arc::clone(&event.envelope))
        .collect();
    picked.reverse();
    Ok((picked, labels))
}

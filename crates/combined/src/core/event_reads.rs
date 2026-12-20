//! What `events/poll` reads of a space's bus: the event types, the filter that picks a type's
//! events for a caller, and the shape of one read. No I/O.

use combine_protocol::TermId;

use super::event_bus::EventRead;
use super::event_delivery::{check_patterns, event_from, pattern_matches, PatternRefusal};
use super::event_topics::BUILT_IN_TOPICS;
use crate::model::{BusEvent, ContentHash, EventCursor};

/// The type of the events agents emit on `agent/` topics.
pub const AGENT_EVENTS_TYPE: &str = "space.agent_events";

/// The prefix every `agent/` topic starts with.
const AGENT_PREFIX: &str = "agent/";

/// One event type a client can poll.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventType {
    /// A built-in topic, named by the topic.
    BuiltIn(&'static str),
    /// An exact plugin topic. Its current schema is checked separately in the pinned space.
    Plugin(String),
    /// The events agents emitted on `agent/` topics that match `patterns`.
    AgentEvents { patterns: Vec<String> },
}

impl EventType {
    /// The built-in type called `name`, if there is one.
    pub fn built_in(name: &str) -> Option<EventType> {
        BUILT_IN_TOPICS
            .iter()
            .find(|topic| topic.topic == name)
            .map(|topic| EventType::BuiltIn(topic.topic))
    }

    /// The type's name as `events/list` gives it.
    pub fn name(&self) -> &str {
        match self {
            EventType::BuiltIn(topic) => topic,
            EventType::Plugin(topic) => topic,
            EventType::AgentEvents { .. } => AGENT_EVENTS_TYPE,
        }
    }
}

/// Which events of a type a caller sees.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventFilter {
    pub event_type: EventType,
    /// The caller's terminal, whose own events are skipped; `None` skips nothing.
    pub own: Option<TermId>,
}

impl EventFilter {
    /// Whether the event is of the requested type and current schema, from another source,
    /// and no older than `floor_ms`. A plugin topic with no current schema matches nothing.
    pub fn admits(
        &self,
        event: &BusEvent,
        floor_ms: Option<u64>,
        current_schema: Option<ContentHash>,
    ) -> bool {
        let of_type = match &self.event_type {
            EventType::BuiltIn(topic) => event.topic == *topic,
            EventType::Plugin(topic) => {
                event.topic == *topic
                    && current_schema.is_some()
                    && event.schema_digest == current_schema
            }
            EventType::AgentEvents { patterns } => {
                event.topic.starts_with(AGENT_PREFIX)
                    && patterns
                        .iter()
                        .any(|pattern| pattern_matches(pattern, &event.topic))
            }
        };
        of_type
            && floor_ms.is_none_or(|floor| event.time_ms >= floor)
            && !self
                .own
                .as_ref()
                .is_some_and(|own| event_from(event).as_deref() == Some(own.0.as_str()))
    }
}

/// Why `space.agent_events` patterns were refused.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AgentPatternRefusal {
    /// The patterns fail the subscription grammar.
    Pattern(PatternRefusal),
    /// A pattern that doesn't start with `agent/`.
    NotAgent,
}

/// Checks the patterns of a `space.agent_events` input: the subscription grammar, then that each
/// starts with `agent/`.
pub fn check_agent_patterns(patterns: &[String]) -> Result<(), AgentPatternRefusal> {
    check_patterns(patterns).map_err(AgentPatternRefusal::Pattern)?;
    if patterns
        .iter()
        .any(|pattern| !pattern.starts_with(AGENT_PREFIX))
    {
        return Err(AgentPatternRefusal::NotAgent);
    }
    Ok(())
}

/// What one `events/poll` read of the bus found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventPoll {
    /// The newest event the space's ring has taken.
    pub head: EventCursor,
    /// The events after the cursor, or the whole ring when `missed`; empty with no cursor.
    pub events: Vec<BusEvent>,
    /// The cursor was not one the ring could continue from.
    pub missed: bool,
    /// The wall time the read was made at, in milliseconds.
    pub now_ms: u64,
    /// The accepted schema for a plugin read, captured with the ring position.
    pub schema_digest: Option<ContentHash>,
}

impl EventPoll {
    /// The poll of a read: its events and whether it missed.
    pub fn from_read(head: EventCursor, read: EventRead, now_ms: u64) -> EventPoll {
        EventPoll {
            head,
            events: read.events,
            missed: read.missed,
            now_ms,
            schema_digest: None,
        }
    }
}

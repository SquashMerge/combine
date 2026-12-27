//! A space event: one entry of a space's bus, as the daemon stamps it. No I/O.

use combine_protocol::TermId;
use serde::Serialize;

use super::{AgentSession, ContentHash};

/// A point in a space's event stream: the bus's epoch and an event's `seq` in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventCursor {
    pub epoch: u64,
    pub seq: u64,
}

/// Who an event came from. Stamped by the daemon. E4 and M4 add the panel and loader shapes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EventSource {
    /// The daemon itself.
    Daemon,
    /// An agent that called `emit_event`, with its terminal when the call came from one.
    Agent { terminal: Option<TermId> },
    /// A client connection's report.
    Client { connection: u64 },
    /// A connection's offered plugin View.
    Panel { panel: String, connection: u64 },
    /// A shared loader run of this panel.
    Loader { panel: String },
}

/// How an event came about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Provenance {
    Gesture,
    Automatic,
    Agent,
    Backend,
    Daemon,
}

impl Provenance {
    pub(crate) fn word(self) -> &'static str {
        match self {
            Provenance::Gesture => "gesture",
            Provenance::Automatic => "automatic",
            Provenance::Agent => "agent",
            Provenance::Backend => "backend",
            Provenance::Daemon => "daemon",
        }
    }
}

/// How many parent events a cause can name.
pub const EVENT_HOPS_MAX: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventAncestor {
    pub seq: u64,
    pub topic: String,
}

/// The bounded history of a derived event, oldest ancestor first.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct EventCause {
    hops: usize,
    chain: Vec<EventAncestor>,
}

impl EventCause {
    pub fn chain(&self) -> &[EventAncestor] {
        &self.chain
    }

    pub(crate) fn from_parent(
        cause: Option<&Self>,
        seq: u64,
        topic: &str,
    ) -> Result<Self, RefreshAppendRefusal> {
        let chain = cause.map_or(&[][..], Self::chain);
        if chain.len() >= EVENT_HOPS_MAX {
            return Err(RefreshAppendRefusal::LoopLimit);
        }
        let mut chain = chain.to_vec();
        chain.push(EventAncestor {
            seq,
            topic: topic.to_owned(),
        });
        Ok(Self {
            hops: chain.len(),
            chain,
        })
    }
}

/// The two registry list types that emit a refreshed event on publication.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshedTopic {
    Issue,
    PullRequest,
}

impl RefreshedTopic {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Issue => "issue.refreshed",
            Self::PullRequest => "pull_request.refreshed",
        }
    }
}

/// A publication's event input. The count, resolved time and first `min(count, 20)` Refs
/// come from the same validated result, in record order.
pub struct RefreshedEvent<'a> {
    pub topic: RefreshedTopic,
    pub panel: &'a str,
    pub count: usize,
    pub as_of: &'a str,
    pub refs: &'a [serde_json::Value],
    /// The titles of the first [`RefreshedEvent::TITLES_MAX`] records, for the event's line.
    pub titles: &'a [String],
}

impl RefreshedEvent<'_> {
    pub const REFS_MAX: usize = 20;
    pub const TITLES_MAX: usize = 3;
}

/// What an event's line in an Events panel says that its payload doesn't, as it was when the
/// event was appended. It never leaves the daemon but in such a line.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EventAbout {
    /// The name of the terminal the event is about, or whose agent sent it.
    pub name: Option<String>,
    /// The titles of the payload's first issues or pull requests, in its order; empty text for
    /// one that isn't known.
    pub titles: Vec<String>,
}

/// The most characters kept of an issue's or a pull request's title for a line.
pub const EVENT_TITLE_CHARS: usize = 120;

/// The start of a title, as an event keeps it.
pub fn event_title(title: &str) -> String {
    if title.chars().nth(EVENT_TITLE_CHARS).is_none() {
        return title.to_owned();
    }
    let mut cut: String = title.chars().take(EVENT_TITLE_CHARS - 1).collect();
    cut.push('\u{2026}');
    cut
}

/// Why a refreshed event could not be prepared. Only the hop limit permits publication
/// without the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefreshAppendRefusal {
    LoopLimit,
    InvalidPayload,
    PayloadTooLarge,
    OrderExhausted,
    SequenceExhausted,
    BytesExhausted,
    EpochUnavailable,
    DuplicateEpoch,
}

/// One event of a space's bus. `payload` is a JSON object kept as its exact text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusEvent {
    pub seq: u64,
    pub topic: String,
    pub v: u32,
    pub time_ms: u64,
    pub source: EventSource,
    pub provenance: Provenance,
    pub cause: Option<EventCause>,
    pub payload: String,
    /// Internal compatibility stamp for typed plugin events, never part of the envelope.
    pub schema_digest: Option<ContentHash>,
    /// The session stamped on the call that emitted the event, never part of the envelope.
    pub emitter: Option<AgentSession>,
    /// The program last seen in the terminal the daemon's news is about, which outlives the
    /// terminal's status. Never part of the envelope.
    pub program: Option<String>,
    /// What its line in an Events panel adds to the payload. Never part of the envelope.
    pub about: EventAbout,
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

impl BusEvent {
    /// The daemon-stamped source as a JSON object.
    pub fn source_json(&self) -> String {
        match &self.source {
            EventSource::Daemon => "{\"type\":\"daemon\"}".to_owned(),
            EventSource::Agent { terminal } => {
                let terminal = terminal
                    .as_ref()
                    .map_or_else(|| "null".to_owned(), |term| quoted(&term.0));
                format!("{{\"type\":\"agent\",\"terminal\":{terminal}}}")
            }
            EventSource::Client { connection } => {
                format!("{{\"type\":\"client\",\"connection\":{connection}}}")
            }
            EventSource::Panel { panel, connection } => format!(
                "{{\"type\":\"panel\",\"panel\":{},\"connection\":{connection}}}",
                quoted(panel)
            ),
            EventSource::Loader { panel } => {
                format!("{{\"type\":\"loader\",\"panel\":{}}}", quoted(panel))
            }
        }
    }

    /// The event as one JSON object: seq, topic, v, time_ms, source, provenance, cause,
    /// then the payload, written as its exact text.
    pub fn to_json(&self) -> String {
        let source = self.source_json();
        let cause = serde_json::to_string(&self.cause).unwrap_or_else(|_| "null".to_owned());
        format!(
            "{{\"seq\":{},\"topic\":{},\"v\":{},\"time_ms\":{},\"source\":{},\"provenance\":\"{}\",\"cause\":{},\"payload\":{}}}",
            self.seq,
            quoted(&self.topic),
            self.v,
            self.time_ms,
            source,
            self.provenance.word(),
            cause,
            self.payload
        )
    }
}

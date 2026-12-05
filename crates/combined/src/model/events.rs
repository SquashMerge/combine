//! A space event: one entry of a space's bus, as the daemon stamps it. No I/O.

use combine_protocol::TermId;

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

/// One event of a space's bus. `cause` is always null in E2a; E4 adds its type with the cause
/// chain. `payload` is a JSON object kept as its exact text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BusEvent {
    pub seq: u64,
    pub topic: String,
    pub v: u32,
    pub time_ms: u64,
    pub source: EventSource,
    pub provenance: Provenance,
    pub payload: String,
}

fn quoted(text: &str) -> String {
    serde_json::to_string(text).unwrap_or_else(|_| "\"\"".to_owned())
}

impl BusEvent {
    /// The event's source as a JSON object: `{"type":"daemon"}`, `{"type":"agent","terminal":…}`
    /// or `{"type":"client","connection":…}`.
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
        }
    }

    /// The event as one JSON object: seq, topic, v, time_ms, source, provenance, cause (null),
    /// then the payload, written as its exact text.
    pub fn to_json(&self) -> String {
        let source = self.source_json();
        format!(
            "{{\"seq\":{},\"topic\":{},\"v\":{},\"time_ms\":{},\"source\":{},\"provenance\":\"{}\",\"cause\":null,\"payload\":{}}}",
            self.seq,
            quoted(&self.topic),
            self.v,
            self.time_ms,
            source,
            self.provenance.word(),
            self.payload
        )
    }
}

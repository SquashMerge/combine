//! The space event bus: one bounded in-memory ring per space, the built-in events core derives,
//! and the limits on appending. Nothing is written to disk; time and IDs come from the caller.

use std::collections::{BTreeMap, VecDeque};

use combine_protocol::{
    AgentInfo, AgentState as WireState, CreatedBy, HostId, PanelError, PanelState, Renderer, TermId,
};
use serde::Serialize;

use super::caller::CallSource;
use super::event_topics::{topic_list, ListenedTopic, TopicList};
use super::event_triggers::{TriggerEvent, TriggerRejection};
use super::panel_store::IdSource;
use super::plugins::EventDeclaration;
use super::records::parse_rfc3339_ms;
use super::terminal_list::agent_info;
use crate::model::{
    parse_strict, valid_plugin_name, AgentSession, AgentState, AgentStatus, BusEvent, ContentHash,
    EventAbout, EventCause, EventCursor, EventSource, Millis, Provenance, RefreshAppendRefusal,
    RefreshedEvent, SpaceId,
};

/// The most bytes of a topic name.
pub const TOPIC_MAX_BYTES: usize = 128;
/// The most bytes of an `agent/` topic's name, after the slash.
pub const TOPIC_NAME_MAX_BYTES: usize = 64;
/// The first segments only the daemon uses.
pub const RESERVED_NAMESPACES: [&str; 7] = [
    "agent",
    "terminal",
    "panel",
    "layout",
    "space",
    "issue",
    "pull_request",
];

/// The most bytes of a built-in event's payload JSON text. Only `terminal.created` carries
/// text that can grow past it (the program's `argv` and `cwd`), and it is cut to fit.
pub const BUILT_IN_PAYLOAD_MAX: usize = 16_384;
const EMIT_PAYLOAD_MAX: usize = 16_384;
/// The most bytes of the JSON text of one `argv` entry or the `cwd` of a cut
/// `terminal.created`, the cut marker included.
pub const BUILT_IN_TEXT_MAX: usize = 1_024;
/// What ends a cut string, and what a cut `argv` gains in place of the entries left out.
pub const CUT_MARK: &str = "\u{2026}";

/// The bounds and rates of the bus. Starting values (SPEC, Space events and Limits).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventLimits {
    /// The most events a space's ring holds.
    pub ring_events: usize,
    /// The most payload bytes a space's ring holds.
    pub ring_bytes: usize,
    /// The most payload bytes all rings of the host hold.
    pub host_bytes: usize,
    /// How many appends a second a space's bucket refills.
    pub appends_per_sec: u32,
    /// How many appends a space's bucket holds.
    pub append_burst: u32,
    /// How many `agent.status` state changes a second a terminal's bucket refills.
    pub status_changes_per_sec: u32,
    /// How many `agent.status` state changes a terminal's bucket holds.
    pub status_change_burst: u32,
    /// The least milliseconds between two `agent.status` text changes of a terminal.
    pub status_text_ms: u64,
    /// How many `emit_event` calls a second a channel's bucket refills.
    pub emit_per_sec: u32,
    /// How many `emit_event` calls a channel's bucket holds.
    pub emit_burst: u32,
    /// The most bytes of an `emit_event` payload's JSON text.
    pub payload_max: usize,
    /// The most bytes of a `list_event_topics` result.
    pub list_topics_max: usize,
    /// How many events an `events/poll` returns when `maxEvents` is absent.
    pub poll_events_default: usize,
    /// The most events an `events/poll` may ask for.
    pub poll_events_max: usize,
    /// The bytes an `events/poll` result stays under.
    pub poll_result_max: usize,
    /// The `nextPollMs` an `events/poll` answers.
    pub next_poll_ms: u64,
    /// How many event streams one channel holds.
    pub streams_per_channel: usize,
    /// The least `heartbeatMs` an event stream accepts; a smaller one is raised to it.
    pub heartbeat_min_ms: u64,
    /// The most `heartbeatMs` an event stream accepts; a larger one is cut to it.
    pub heartbeat_max_ms: u64,
    /// The `heartbeatMs` of an event stream that names none.
    pub heartbeat_default_ms: u64,
    /// The bytes of event stream notifications one connection takes in one flush.
    pub stream_flush_bytes: usize,
}

impl Default for EventLimits {
    fn default() -> EventLimits {
        EventLimits {
            ring_events: 1_024,
            ring_bytes: 1_048_576,
            host_bytes: 16_777_216,
            appends_per_sec: 200,
            append_burst: 400,
            status_changes_per_sec: 20,
            status_change_burst: 20,
            status_text_ms: 250,
            emit_per_sec: 10,
            emit_burst: 20,
            payload_max: EMIT_PAYLOAD_MAX,
            list_topics_max: 786_432,
            poll_events_default: 50,
            poll_events_max: 256,
            poll_result_max: 786_432,
            next_poll_ms: 2_000,
            streams_per_channel: 16,
            heartbeat_min_ms: 5_000,
            heartbeat_max_ms: 300_000,
            heartbeat_default_ms: 30_000,
            stream_flush_bytes: 1_048_576,
        }
    }
}

/// When an append happens: the monotonic time the limits run on, and the wall time stamped on
/// the event.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AppendTime {
    pub now: Millis,
    pub time_ms: u64,
}

/// Tokens that refill at a rate up to a burst. It counts thousandths of a token, and all of its
/// arithmetic saturates.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TokenBucket {
    per_sec: u64,
    burst_milli: u64,
    level_milli: u64,
    at: Millis,
}

const TOKEN_MILLI: u64 = 1_000;

impl TokenBucket {
    /// A bucket holding `burst` tokens at `now`.
    pub fn full(per_sec: u32, burst: u32, now: Millis) -> TokenBucket {
        let burst_milli = u64::from(burst).saturating_mul(TOKEN_MILLI);
        TokenBucket {
            per_sec: u64::from(per_sec),
            burst_milli,
            level_milli: burst_milli,
            at: now,
        }
    }

    fn level_at(&self, now: Millis) -> u64 {
        if now <= self.at {
            return self.level_milli;
        }
        let elapsed = now.0 - self.at.0;
        self.level_milli
            .saturating_add(elapsed.saturating_mul(self.per_sec))
            .min(self.burst_milli)
    }

    /// Whether a token is there at `now`.
    pub fn available(&self, now: Millis) -> bool {
        self.level_at(now) >= TOKEN_MILLI
    }

    /// Takes a token if one is there at `now`.
    pub fn take(&mut self, now: Millis) -> bool {
        let level = self.level_at(now);
        if now > self.at {
            self.at = now;
        }
        if level >= TOKEN_MILLI {
            self.level_milli = level - TOKEN_MILLI;
            true
        } else {
            self.level_milli = level;
            false
        }
    }

    /// When a token is there: `now` if one is, else when the refill gets there, and `None` for
    /// a bucket that never refills.
    pub fn ready_at(&self, now: Millis) -> Option<Millis> {
        let level = self.level_at(now);
        if level >= TOKEN_MILLI {
            return Some(now);
        }
        if self.per_sec == 0 || self.burst_milli < TOKEN_MILLI {
            return None;
        }
        let wait = (TOKEN_MILLI - level).div_ceil(self.per_sec);
        Some(now.saturating_add(Millis(wait)))
    }
}

/// Why a topic can't be emitted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TopicRefusal {
    /// Not a topic name at all.
    Invalid,
    /// In a namespace only the daemon writes.
    Forbidden,
    /// No one owns it.
    Unknown,
}

/// Why `emit_event` refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EmitRefusal {
    TooLarge {
        bytes: usize,
        max: usize,
    },
    NotJson,
    NotAnObject,
    Topic(TopicRefusal),
    /// The payload failed the schema of a trigger that matches the topic.
    Rejected(Box<TriggerRejection>),
    InvalidPluginTopic,
    PluginEmitterForbidden,
    InvalidPluginPayload,
    SpaceLoading,
    ChannelRateLimited,
    RateLimited,
}

fn name_char(c: char) -> bool {
    c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '_' | '.' | '-')
}

/// Whether an agent may emit `topic`. Only `agent/<name>` passes: the name is 1 to 64 bytes of
/// `[a-z0-9_.-]`. Any other text with a `/` has another owner and is unknown. A dotted topic
/// whose first segment is reserved belongs to the daemon.
pub fn classify_topic(topic: &str) -> Result<(), TopicRefusal> {
    if topic.is_empty() || topic.len() > TOPIC_MAX_BYTES {
        return Err(TopicRefusal::Invalid);
    }
    if let Some((owner, name)) = topic.split_once('/') {
        if owner != "agent" {
            return Err(TopicRefusal::Unknown);
        }
        let fits = !name.is_empty() && name.len() <= TOPIC_NAME_MAX_BYTES;
        return if fits && name.chars().all(name_char) {
            Ok(())
        } else {
            Err(TopicRefusal::Invalid)
        };
    }
    let first = topic.split('.').next().unwrap_or(topic);
    if RESERVED_NAMESPACES.contains(&first) {
        Err(TopicRefusal::Forbidden)
    } else {
        Err(TopicRefusal::Unknown)
    }
}

/// What an `emit_event` payload and topic must pass before anything is appended, in this order:
/// the payload's size, then that it is JSON, then that it is an object, then the topic.
pub fn check_emit(topic: &str, payload: &str, limits: &EventLimits) -> Result<(), EmitRefusal> {
    check_emit_object(payload, limits)?;
    classify_topic(topic).map_err(EmitRefusal::Topic)
}

/// The MCP precheck accepts structurally valid plugin names. It cannot authorize them.
pub(crate) fn check_mcp_emit(
    topic: &str,
    payload: &str,
    limits: &EventLimits,
) -> Result<(), EmitRefusal> {
    check_emit_object(payload, limits)?;
    if !topic.starts_with("plugin/") {
        return classify_topic(topic).map_err(EmitRefusal::Topic);
    }
    if is_plugin_topic(topic) {
        Ok(())
    } else {
        Err(EmitRefusal::InvalidPluginTopic)
    }
}

/// The spelling of an exact plugin topic, independent of any space's declarations.
pub(super) fn is_plugin_topic(topic: &str) -> bool {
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

fn check_emit_object(payload: &str, limits: &EventLimits) -> Result<(), EmitRefusal> {
    if payload.len() > limits.payload_max {
        return Err(EmitRefusal::TooLarge {
            bytes: payload.len(),
            max: limits.payload_max,
        });
    }
    if serde_json::from_str::<serde::de::IgnoredAny>(payload).is_err() {
        return Err(EmitRefusal::NotJson);
    }
    if !payload.trim_start().starts_with('{') {
        return Err(EmitRefusal::NotAnObject);
    }
    Ok(())
}

/// Only a payload checked against a daemon-selected declaration reaches the typed append.
pub(crate) struct CheckedPluginEvent<'a> {
    declaration: &'a EventDeclaration,
    raw: &'a str,
}

pub(crate) struct EventAttribution {
    pub source: EventSource,
    pub provenance: Provenance,
    pub cause: Option<EventCause>,
}

impl<'a> CheckedPluginEvent<'a> {
    pub(crate) fn check(
        declaration: &'a EventDeclaration,
        raw: &'a str,
        limits: &EventLimits,
    ) -> Result<Self, EmitRefusal> {
        let invalid = EmitRefusal::InvalidPluginPayload;
        if raw.len() > limits.payload_max.min(EMIT_PAYLOAD_MAX) {
            return Err(invalid);
        }
        let value = parse_strict(raw.as_bytes()).map_err(|_| EmitRefusal::InvalidPluginPayload)?;
        if value.as_object().is_none() || declaration.schema.validate(&value.to_value()).is_err() {
            return Err(invalid);
        }
        Ok(Self { declaration, raw })
    }
}

/// A change of a terminal's agent status, for `agent.status`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StatusChange {
    pub terminal: TermId,
    pub previous: Option<AgentStatus>,
    pub status: Option<AgentStatus>,
    /// The terminal exited or was lost: the bus appends a null status at once.
    pub ending: bool,
}

/// An event core derives for a built-in topic.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltIn {
    AgentStatusChanged(Box<StatusChange>),
    AgentTurn {
        terminal: TermId,
        turn: u64,
        state: AgentState,
    },
    TerminalCreated {
        terminal: TermId,
        argv: Vec<String>,
        cwd: String,
    },
    TerminalFinished {
        terminal: TermId,
        exit_code: Option<i32>,
    },
    TerminalLost {
        terminal: TermId,
    },
    TerminalRestarted {
        terminal: TermId,
    },
    PanelCreated {
        panel: String,
        revision: u64,
        renderer: Renderer,
        created_by: Option<CreatedBy>,
    },
    PanelStateChanged {
        panel: String,
        revision: u64,
        state: PanelState,
        error: Option<PanelError>,
    },
    PanelRendered {
        panel: String,
        revision: u64,
        connection: u64,
    },
    PanelRenderFailed {
        panel: String,
        revision: u64,
        error: Option<PanelError>,
        connection: u64,
    },
    PanelClosed {
        panel: String,
        revision: u64,
    },
    PanelRemoved {
        panel: String,
        revision: u64,
    },
    PanelPinned {
        panel: String,
        revision: u64,
    },
    LayoutChanged {
        layout_revision: u64,
    },
}

#[derive(Serialize)]
struct AgentStatusPayload<'a> {
    terminal: &'a str,
    status: Option<AgentInfo>,
}

#[derive(Serialize)]
struct AgentTurnPayload<'a> {
    terminal: &'a str,
    turn: u64,
    state: WireState,
}

#[derive(Serialize)]
struct TerminalCreatedPayload<'a> {
    terminal: &'a str,
    argv: &'a [String],
    cwd: &'a str,
}

#[derive(Serialize)]
struct TerminalFinishedPayload<'a> {
    terminal: &'a str,
    exit_code: Option<i32>,
}

#[derive(Serialize)]
struct TerminalPayload<'a> {
    terminal: &'a str,
}

#[derive(Serialize)]
struct PanelCreatedPayload<'a> {
    panel: &'a str,
    revision: u64,
    renderer: Renderer,
    created_by: &'a Option<CreatedBy>,
}

#[derive(Serialize)]
struct PanelStatePayload<'a> {
    panel: &'a str,
    revision: u64,
    state: PanelState,
    error: &'a Option<PanelError>,
}

#[derive(Serialize)]
struct PanelPayload<'a> {
    panel: &'a str,
    revision: u64,
}

#[derive(Serialize)]
struct PanelFailedPayload<'a> {
    panel: &'a str,
    revision: u64,
    error: &'a Option<PanelError>,
}

#[derive(Serialize)]
struct LayoutPayload {
    layout_revision: u64,
}

fn json_text<T: Serialize>(value: &T) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "{}".to_owned())
}

/// The bytes `text` takes as a JSON string, quotes included.
fn json_len(text: &str) -> usize {
    json_text(&text).len()
}

/// `text`, cut on a character boundary so that it and [`CUT_MARK`] take at most `max` bytes as
/// a JSON string. Text that already fits is kept whole.
fn cut_text(text: &str, max: usize) -> String {
    if json_len(text) <= max {
        return text.to_owned();
    }
    // The mark's own bytes, without the quotes `used` already counts.
    let room = max.saturating_sub(json_len(CUT_MARK) - 2);
    let mut used = 2;
    let mut end = 0;
    for (at, c) in text.char_indices() {
        let mut one = [0u8; 4];
        let width = json_len(c.encode_utf8(&mut one)) - 2;
        if used + width > room {
            break;
        }
        used += width;
        end = at + c.len_utf8();
    }
    let mut cut = text[..end].to_owned();
    cut.push_str(CUT_MARK);
    cut
}

/// The `terminal.created` payload. One whose JSON text would pass [`BUILT_IN_PAYLOAD_MAX`]
/// has `cwd` and each `argv` entry cut to [`BUILT_IN_TEXT_MAX`]. When all the cut entries fit,
/// all are kept; otherwise `argv` keeps the entries that still fit with room for a final
/// [`CUT_MARK`] entry, in order, and ends with that entry.
fn created_text(terminal: &str, argv: &[String], cwd: &str) -> String {
    let whole = json_text(&TerminalCreatedPayload {
        terminal,
        argv,
        cwd,
    });
    if whole.len() <= BUILT_IN_PAYLOAD_MAX {
        return whole;
    }
    let cwd = cut_text(cwd, BUILT_IN_TEXT_MAX);
    let cut: Vec<String> = argv
        .iter()
        .map(|arg| cut_text(arg, BUILT_IN_TEXT_MAX))
        .collect();
    let all = json_text(&TerminalCreatedPayload {
        terminal,
        argv: &cut,
        cwd: &cwd,
    });
    if all.len() <= BUILT_IN_PAYLOAD_MAX {
        return all;
    }
    let fixed = json_text(&TerminalCreatedPayload {
        terminal,
        argv: &[CUT_MARK.to_owned()],
        cwd: &cwd,
    })
    .len();
    let mut room = BUILT_IN_PAYLOAD_MAX.saturating_sub(fixed);
    let mut kept: Vec<String> = Vec::new();
    let mut left_out = false;
    for arg in cut {
        let width = json_len(&arg) + 1;
        if width > room {
            left_out = true;
            break;
        }
        room -= width;
        kept.push(arg);
    }
    if left_out {
        kept.push(CUT_MARK.to_owned());
    }
    json_text(&TerminalCreatedPayload {
        terminal,
        argv: &kept,
        cwd: &cwd,
    })
}

fn wire_state(state: AgentState) -> WireState {
    agent_info(&AgentStatus::new(state)).state
}

impl BuiltIn {
    /// The topic the event is appended under.
    pub fn topic(&self) -> &'static str {
        match self {
            BuiltIn::AgentStatusChanged(_) => "agent.status",
            BuiltIn::AgentTurn { .. } => "agent.turn",
            BuiltIn::TerminalCreated { .. } => "terminal.created",
            BuiltIn::TerminalFinished { .. } => "terminal.finished",
            BuiltIn::TerminalLost { .. } => "terminal.lost",
            BuiltIn::TerminalRestarted { .. } => "terminal.restarted",
            BuiltIn::PanelCreated { .. } => "panel.created",
            BuiltIn::PanelStateChanged { .. } => "panel.state",
            BuiltIn::PanelRendered { .. } => "panel.rendered",
            BuiltIn::PanelRenderFailed { .. } => "panel.render_failed",
            BuiltIn::PanelClosed { .. } => "panel.closed",
            BuiltIn::PanelRemoved { .. } => "panel.removed",
            BuiltIn::PanelPinned { .. } => "panel.pinned",
            BuiltIn::LayoutChanged { .. } => "layout.changed",
        }
    }

    /// Who the event came from: a client for a render report, else the daemon.
    pub fn source(&self) -> EventSource {
        match self {
            BuiltIn::PanelRendered { connection, .. }
            | BuiltIn::PanelRenderFailed { connection, .. } => EventSource::Client {
                connection: *connection,
            },
            _ => EventSource::Daemon,
        }
    }

    /// How the event came about.
    pub fn provenance(&self) -> Provenance {
        match self {
            BuiltIn::AgentStatusChanged(_)
            | BuiltIn::AgentTurn { .. }
            | BuiltIn::TerminalCreated { .. }
            | BuiltIn::TerminalFinished { .. }
            | BuiltIn::TerminalLost { .. }
            | BuiltIn::TerminalRestarted { .. } => Provenance::Backend,
            BuiltIn::PanelRendered { .. } | BuiltIn::PanelRenderFailed { .. } => {
                Provenance::Automatic
            }
            _ => Provenance::Daemon,
        }
    }

    /// The terminal the event is about.
    fn terminal(&self) -> Option<&TermId> {
        match self {
            BuiltIn::AgentStatusChanged(change) => Some(&change.terminal),
            BuiltIn::AgentTurn { terminal, .. }
            | BuiltIn::TerminalCreated { terminal, .. }
            | BuiltIn::TerminalFinished { terminal, .. }
            | BuiltIn::TerminalLost { terminal }
            | BuiltIn::TerminalRestarted { terminal } => Some(terminal),
            _ => None,
        }
    }

    /// The payload's JSON text, its fields in the catalogue's order.
    pub fn payload_text(&self) -> String {
        match self {
            BuiltIn::AgentStatusChanged(change) => json_text(&AgentStatusPayload {
                terminal: &change.terminal.0,
                status: change.status.as_ref().map(agent_info),
            }),
            BuiltIn::AgentTurn {
                terminal,
                turn,
                state,
            } => json_text(&AgentTurnPayload {
                terminal: &terminal.0,
                turn: *turn,
                state: wire_state(*state),
            }),
            BuiltIn::TerminalCreated {
                terminal,
                argv,
                cwd,
            } => created_text(&terminal.0, argv, cwd),
            BuiltIn::TerminalFinished {
                terminal,
                exit_code,
            } => json_text(&TerminalFinishedPayload {
                terminal: &terminal.0,
                exit_code: *exit_code,
            }),
            BuiltIn::TerminalLost { terminal } | BuiltIn::TerminalRestarted { terminal } => {
                json_text(&TerminalPayload {
                    terminal: &terminal.0,
                })
            }
            BuiltIn::PanelCreated {
                panel,
                revision,
                renderer,
                created_by,
            } => json_text(&PanelCreatedPayload {
                panel,
                revision: *revision,
                renderer: *renderer,
                created_by,
            }),
            BuiltIn::PanelStateChanged {
                panel,
                revision,
                state,
                error,
            } => json_text(&PanelStatePayload {
                panel,
                revision: *revision,
                state: *state,
                error,
            }),
            BuiltIn::PanelRendered {
                panel, revision, ..
            }
            | BuiltIn::PanelClosed { panel, revision }
            | BuiltIn::PanelRemoved { panel, revision }
            | BuiltIn::PanelPinned { panel, revision } => json_text(&PanelPayload {
                panel,
                revision: *revision,
            }),
            BuiltIn::PanelRenderFailed {
                panel,
                revision,
                error,
                ..
            } => json_text(&PanelFailedPayload {
                panel,
                revision: *revision,
                error,
            }),
            BuiltIn::LayoutChanged { layout_revision } => json_text(&LayoutPayload {
                layout_revision: *layout_revision,
            }),
        }
    }
}

/// A built-in event and the space it belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BuiltInNote {
    pub space: SpaceId,
    pub event: BuiltIn,
}

/// What [`EventBus::read`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventRead {
    pub space: SpaceId,
    /// The bus's epoch, or `None` for a space with no bus.
    pub epoch: Option<u64>,
    pub events: Vec<BusEvent>,
    /// The cursor was not one the ring could continue from, so `events` is the whole ring.
    pub missed: bool,
}

/// What the bus keeps for one terminal's `agent.status`.
struct StatusSlot {
    /// The last status appended, `None` for none (or one the slot was seeded without).
    appended: Option<AgentStatus>,
    /// Whether the bus appended an `agent.status` for the terminal. A slot seeded from core's
    /// previous status (one the bus never appended, such as a status at start) has none.
    recorded: bool,
    last_at: Option<Millis>,
    bucket: TokenBucket,
    /// The latest status not yet appended.
    pending: Option<Option<AgentStatus>>,
}

struct SpaceBus {
    epoch: u64,
    next_seq: u64,
    ring: VecDeque<(u64, BusEvent)>,
    bytes: usize,
    bucket: TokenBucket,
    status: BTreeMap<String, StatusSlot>,
}

impl SpaceBus {
    fn new(epoch: u64, limits: EventLimits, now: Millis) -> Self {
        Self {
            epoch,
            next_seq: 1,
            ring: VecDeque::new(),
            bytes: 0,
            bucket: TokenBucket::full(limits.appends_per_sec, limits.append_burst, now),
            status: BTreeMap::new(),
        }
    }

    /// Whether `cursor` is of another epoch, from before the ring's oldest event, or past its
    /// newest.
    fn behind(&self, cursor: EventCursor) -> bool {
        let oldest = self.ring.front().map_or(self.next_seq, |(_, e)| e.seq);
        let newest = self.next_seq - 1;
        cursor.epoch != self.epoch || cursor.seq.saturating_add(1) < oldest || cursor.seq > newest
    }
}

struct NewEvent {
    topic: String,
    source: EventSource,
    provenance: Provenance,
    cause: Option<EventCause>,
    payload: String,
    schema_digest: Option<ContentHash>,
    /// The terminal its line in an Events panel names.
    terminal: Option<TermId>,
    titles: Vec<String>,
}

impl From<&BuiltIn> for NewEvent {
    fn from(event: &BuiltIn) -> Self {
        Self {
            topic: event.topic().to_owned(),
            source: event.source(),
            provenance: event.provenance(),
            cause: None,
            payload: event.payload_text(),
            schema_digest: None,
            terminal: event.terminal().cloned(),
            titles: Vec::new(),
        }
    }
}

/// A checked append holding the only mutable borrow of its bus. Dropping it leaves the bus
/// unchanged; a caller-supplied epoch may already have been reserved.
#[must_use]
pub struct PreparedAppend<'a> {
    owner: &'a mut EventBus,
    space: SpaceId,
    epoch: u64,
    order: u64,
    next_seq: u64,
    space_bytes: usize,
    host_bytes: usize,
    now: Millis,
    event: BusEvent,
}

impl PreparedAppend<'_> {
    /// Remembers on the event the session stamped on the call that emits it.
    pub(crate) fn with_session(mut self, session: Option<AgentSession>) -> Self {
        self.event.emitter = session;
        self
    }

    /// Appends the prepared event without further validation, ID allocation or refusal.
    pub fn commit(self) -> EventCursor {
        let Self {
            owner,
            space,
            epoch,
            order,
            next_seq,
            space_bytes,
            host_bytes,
            now,
            event,
        } = self;
        let seq = event.seq;
        let limits = owner.limits;
        let bus = owner
            .spaces
            .entry(space)
            .or_insert_with(|| SpaceBus::new(epoch, limits, now));
        // Built-ins spend a space token when one is left, but never wait for one.
        bus.bucket.take(now);
        bus.next_seq = next_seq;
        bus.ring.push_back((order, event));
        bus.bytes = space_bytes;
        owner.order = order;
        owner.host_bytes = host_bytes;
        while bus.ring.len() > 1
            && (bus.ring.len() > limits.ring_events || bus.bytes > limits.ring_bytes)
        {
            if let Some((_, gone)) = bus.ring.pop_front() {
                bus.bytes = bus.bytes.saturating_sub(gone.payload.len());
                owner.host_bytes = owner.host_bytes.saturating_sub(gone.payload.len());
            }
        }
        if next_seq == u64::MAX {
            for slot in bus.status.values_mut() {
                slot.pending = None;
            }
        }
        if order == u64::MAX {
            for slot in owner
                .spaces
                .values_mut()
                .flat_map(|bus| bus.status.values_mut())
            {
                slot.pending = None;
            }
        }
        owner.evict_host_overflow(order);
        EventCursor { epoch, seq }
    }
}

fn refreshed_payload(input: RefreshedEvent<'_>) -> Result<String, RefreshAppendRefusal> {
    if input.refs.len() != input.count.min(RefreshedEvent::REFS_MAX) {
        return Err(RefreshAppendRefusal::InvalidPayload);
    }
    let millis = parse_rfc3339_ms(input.as_of).ok_or(RefreshAppendRefusal::InvalidPayload)?;
    // Keep the original date, offset and leap-second spelling. Only the fraction changes.
    let (date_time, suffix) = input.as_of.split_at(19);
    let offset = suffix.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    let as_of = format!("{date_time}.{:03}{offset}", millis.rem_euclid(1_000));
    #[derive(Serialize)]
    struct Payload<'a> {
        panel: &'a str,
        count: usize,
        as_of: String,
        refs: &'a [serde_json::Value],
        truncated: bool,
    }
    let text = serde_json::to_string(&Payload {
        panel: input.panel,
        count: input.count,
        as_of,
        refs: input.refs,
        truncated: input.count > RefreshedEvent::REFS_MAX,
    })
    .map_err(|_| RefreshAppendRefusal::InvalidPayload)?;
    if text.len() > BUILT_IN_PAYLOAD_MAX {
        return Err(RefreshAppendRefusal::PayloadTooLarge);
    }
    Ok(text)
}

/// Whether `new` differs from `old` in presence, state or kind. Anything else that differs is a
/// text change.
fn state_change(old: &Option<AgentStatus>, new: &Option<AgentStatus>) -> bool {
    match (old, new) {
        (Some(old), Some(new)) => old.state != new.state || old.kind != new.kind,
        (None, None) => false,
        _ => true,
    }
}

/// The space events of one host: a ring per space, each with its own epoch, `seq` and buckets.
/// A plain value changed through `&mut self`, so whoever holds it is its only writer.
pub struct EventBus {
    host: HostId,
    limits: EventLimits,
    spaces: BTreeMap<SpaceId, SpaceBus>,
    host_bytes: usize,
    order: u64,
    layout_seen: BTreeMap<SpaceId, u64>,
    /// The program of each terminal's last status that named one. It outlives a cleared status
    /// and a move to another space, and goes with the terminal.
    programs: BTreeMap<String, String>,
    /// Each terminal's name as the rail shows it, until the terminal is lost.
    names: BTreeMap<String, String>,
    /// The backend instance every terminal here is of.
    instance: Option<String>,
}

impl EventBus {
    pub fn new(host: HostId, limits: EventLimits) -> EventBus {
        EventBus {
            host,
            limits,
            spaces: BTreeMap::new(),
            host_bytes: 0,
            order: 0,
            layout_seen: BTreeMap::new(),
            programs: BTreeMap::new(),
            names: BTreeMap::new(),
            instance: None,
        }
    }

    /// Notes the backend instance, which is one for as long as the daemon runs.
    pub fn set_instance(&mut self, instance: Option<String>) {
        self.instance = instance;
    }

    pub fn instance(&self) -> Option<&str> {
        self.instance.as_deref()
    }

    /// Takes the terminals' names, which the events appended from now on keep. One that isn't
    /// among them keeps its last, so an event of its end still has it.
    pub fn name_terminals(&mut self, names: impl IntoIterator<Item = (TermId, String)>) {
        self.names
            .extend(names.into_iter().map(|(terminal, name)| (terminal.0, name)));
    }

    pub fn host(&self) -> &HostId {
        &self.host
    }

    pub fn limits(&self) -> &EventLimits {
        &self.limits
    }

    /// Appends a built-in event. Built-ins bypass the rate limit. `agent.status` follows the
    /// coalescing rules; `layout.changed` appends only a revision above the last one appended;
    /// everything else is appended at once. The space's bus is created, drawing its epoch from
    /// `ids`, when it has none. An exhausted append is dropped.
    pub fn publish(&mut self, note: BuiltInNote, at: AppendTime, ids: &mut dyn IdSource) {
        let BuiltInNote { space, event } = note;
        match event {
            BuiltIn::AgentStatusChanged(change) => self.status_changed(&space, *change, at, ids),
            BuiltIn::LayoutChanged { layout_revision } => {
                if self
                    .layout_seen
                    .get(&space)
                    .is_some_and(|seen| layout_revision <= *seen)
                {
                    return;
                }
                if self.append_built_in(
                    &space,
                    &BuiltIn::LayoutChanged { layout_revision },
                    at,
                    ids,
                ) {
                    self.layout_seen.insert(space, layout_revision);
                }
            }
            BuiltIn::TerminalFinished {
                terminal,
                exit_code,
            } => {
                self.end_status(&space, &terminal, at);
                let finished = BuiltIn::TerminalFinished {
                    terminal,
                    exit_code,
                };
                self.append_built_in(&space, &finished, at, ids);
            }
            BuiltIn::TerminalLost { terminal } => {
                self.end_status(&space, &terminal, at);
                let lost = BuiltIn::TerminalLost {
                    terminal: terminal.clone(),
                };
                self.append_built_in(&space, &lost, at, ids);
                if let Some(bus) = self.spaces.get_mut(&space) {
                    bus.status.remove(&terminal.0);
                }
                self.programs.remove(&terminal.0);
                self.names.remove(&terminal.0);
            }
            other => {
                self.append_built_in(&space, &other, at, ids);
            }
        }
    }

    /// S1 supplies the classification and affected holder. Like other built-ins, selected
    /// events bypass rate limits and drop an exhausted append without coalescing. `title` is that
    /// of what was selected, when a result holds it.
    pub fn publish_selected(
        &mut self,
        event: super::selection::SelectedEvent,
        title: Option<String>,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) {
        let payload = json_text(&event.payload);
        if let Ok(append) = self.prepare_append(
            &event.space,
            NewEvent {
                topic: event.topic.to_owned(),
                source: event.source,
                provenance: event.provenance,
                cause: None,
                payload,
                schema_digest: None,
                terminal: None,
                titles: title.into_iter().collect(),
            },
            at,
            |_| Ok(ids.take_id()),
        ) {
            append.commit();
        }
    }

    /// A terminal still listed left `space` for another space. As at its end there, whatever
    /// status waits is dropped, a null status is appended when the last one the bus appended
    /// wasn't null, and its status slot goes, so nothing of it is appended there later. The
    /// ring keeps what it holds. A space with no bus, or no slot for the terminal, changes
    /// nothing.
    pub fn terminal_left(&mut self, space: &SpaceId, terminal: &TermId, at: AppendTime) {
        self.end_status(space, terminal, at);
        if let Some(bus) = self.spaces.get_mut(space) {
            bus.status.remove(&terminal.0);
        }
    }

    /// Appends an agent's event. The check, the bucket and the append run in that order, and a
    /// refusal creates no bus and draws no epoch.
    pub fn emit(
        &mut self,
        space: &SpaceId,
        topic: &str,
        payload: &str,
        terminal: Option<TermId>,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> Result<EventCursor, EmitRefusal> {
        let source = CallSource {
            terminal,
            session: None,
        };
        self.emit_from(space, topic, payload, source, at, ids)
    }

    /// [`Self::emit`] for a call that may carry a stamped session.
    pub(crate) fn emit_from(
        &mut self,
        space: &SpaceId,
        topic: &str,
        payload: &str,
        source: CallSource,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> Result<EventCursor, EmitRefusal> {
        check_emit(topic, payload, &self.limits)?;
        let CallSource { terminal, session } = source;
        let append = self.prepare_external(space, at, ids, || NewEvent {
            topic: topic.to_owned(),
            source: EventSource::Agent {
                terminal: terminal.clone(),
            },
            provenance: Provenance::Agent,
            cause: None,
            payload: payload.to_owned(),
            schema_digest: None,
            terminal,
            titles: Vec::new(),
        })?;
        Ok(append.with_session(session).commit())
    }

    pub(crate) fn emit_plugin(
        &mut self,
        space: &SpaceId,
        event: CheckedPluginEvent<'_>,
        attribution: EventAttribution,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> Result<EventCursor, EmitRefusal> {
        self.prepare_plugin(space, event, attribution, at, ids)
            .map(PreparedAppend::commit)
    }

    /// Checks append capacity without spending a space token or changing the ring. A
    /// scheduled emitter can still withdraw this prepared append at its deadline.
    pub(crate) fn prepare_plugin(
        &mut self,
        space: &SpaceId,
        event: CheckedPluginEvent<'_>,
        attribution: EventAttribution,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> Result<PreparedAppend<'_>, EmitRefusal> {
        self.prepare_external(space, at, ids, || NewEvent {
            topic: event.declaration.topic.clone(),
            terminal: match &attribution.source {
                EventSource::Agent { terminal } => terminal.clone(),
                _ => None,
            },
            titles: Vec::new(),
            source: attribution.source,
            provenance: attribution.provenance,
            cause: attribution.cause,
            payload: event.raw.to_owned(),
            schema_digest: Some(event.declaration.schema_digest),
        })
    }

    fn prepare_external(
        &mut self,
        space: &SpaceId,
        at: AppendTime,
        ids: &mut dyn IdSource,
        event: impl FnOnce() -> NewEvent,
    ) -> Result<PreparedAppend<'_>, EmitRefusal> {
        let has_token = match self.spaces.get(space) {
            Some(bus) => bus.bucket.available(at.now),
            None => self.limits.append_burst > 0,
        };
        if !has_token {
            return Err(EmitRefusal::RateLimited);
        }
        self.prepare_append(space, event(), at, |_| Ok(ids.take_id()))
            .map_err(|_| EmitRefusal::RateLimited)
    }

    /// Prepares the daemon's event for one qualifying publication. Anchor the space's
    /// trigger cursor before calling this. The supplier is called only for a missing ring
    /// after all other checks; it must supply a fresh host-reserved epoch.
    pub fn prepare_refreshed(
        &mut self,
        space: &SpaceId,
        input: RefreshedEvent<'_>,
        at: AppendTime,
        parent: Option<&TriggerEvent>,
        next_epoch: impl FnOnce() -> Option<u64>,
    ) -> Result<PreparedAppend<'_>, RefreshAppendRefusal> {
        let cause = parent
            .map(|parent| {
                if parent.topic.is_empty() || parent.topic.len() > TOPIC_MAX_BYTES {
                    return Err(RefreshAppendRefusal::InvalidPayload);
                }
                EventCause::from_parent(parent.cause.as_ref(), parent.cursor.seq, &parent.topic)
            })
            .transpose()?;
        let topic = input.topic.name().to_owned();
        let titles = input.titles.to_vec();
        let payload = refreshed_payload(input)?;
        self.prepare_append(
            space,
            NewEvent {
                topic,
                source: EventSource::Daemon,
                provenance: Provenance::Automatic,
                cause,
                payload,
                schema_digest: None,
                terminal: None,
                titles,
            },
            at,
            |bus| {
                let epoch = next_epoch().ok_or(RefreshAppendRefusal::EpochUnavailable)?;
                if bus.spaces.values().any(|ring| ring.epoch == epoch) {
                    return Err(RefreshAppendRefusal::DuplicateEpoch);
                }
                Ok(epoch)
            },
        )
    }

    /// Appends each pending `agent.status` that is due at `at.now`.
    pub fn flush(&mut self, at: AppendTime) {
        let mut waiting: Vec<(SpaceId, String)> = Vec::new();
        for (space, bus) in &self.spaces {
            for (terminal, slot) in &bus.status {
                if slot.pending.is_some() {
                    waiting.push((space.clone(), terminal.clone()));
                }
            }
        }
        for (space, terminal) in waiting {
            let exhausted = self.append_order_and_sequence(&space).is_err();
            let due = self.spaces.get(&space).is_some_and(|bus| {
                bus.status
                    .get(&terminal)
                    .is_some_and(|slot| self.pending_due(bus, slot, at.now))
            });
            let Some(slot) = self
                .spaces
                .get_mut(&space)
                .and_then(|bus| bus.status.get_mut(&terminal))
            else {
                continue;
            };
            if exhausted || slot.pending.as_ref() == Some(&slot.appended) {
                slot.pending = None;
            } else if due {
                if let Some(status) = slot.pending.take() {
                    self.append_status(&space, &TermId(terminal), status, at);
                }
            }
        }
    }

    /// The earliest moment a pending `agent.status` is due, or `None` when nothing waits, or
    /// what waits needs a bucket that never refills.
    pub fn next_deadline(&self, now: Millis) -> Option<Millis> {
        self.spaces
            .iter()
            .filter(|(space, _)| self.append_order_and_sequence(space).is_ok())
            .map(|(_, bus)| bus)
            .flat_map(|bus| bus.status.values().map(move |slot| (bus, slot)))
            .filter_map(|(bus, slot)| self.pending_deadline(bus, slot, now))
            .min()
    }

    /// The events of `space` after `after`. `None` gives the whole ring. A cursor of another
    /// epoch, from before the ring's oldest event or past its newest gives the whole ring too,
    /// marked `missed`.
    pub fn read(&self, space: &SpaceId, after: Option<EventCursor>) -> EventRead {
        let Some(bus) = self.spaces.get(space) else {
            return EventRead {
                space: space.clone(),
                epoch: None,
                events: Vec::new(),
                missed: after.is_some(),
            };
        };
        let whole = || bus.ring.iter().map(|(_, event)| event.clone()).collect();
        let (events, missed) = match after {
            None => (whole(), false),
            Some(cursor) => {
                if bus.behind(cursor) {
                    (whole(), true)
                } else {
                    let rest = bus
                        .ring
                        .iter()
                        .filter(|(_, event)| event.seq > cursor.seq)
                        .map(|(_, event)| event.clone())
                        .collect();
                    (rest, false)
                }
            }
        };
        EventRead {
            space: space.clone(),
            epoch: Some(bus.epoch),
            events,
            missed,
        }
    }

    /// Whether `cursor` has missed events of `space`: the space has no bus, the cursor is of
    /// another epoch, it is from before the ring's oldest event, or past its newest. These are
    /// the cases in which `read` marks its result `missed`.
    pub fn behind(&self, space: &SpaceId, cursor: EventCursor) -> bool {
        self.spaces.get(space).is_none_or(|bus| bus.behind(cursor))
    }

    /// The topics of `space`, with no one listening.
    pub fn topics(&self, space: &SpaceId) -> TopicList {
        self.topics_with(space, &[])
    }

    /// The topics of `space`, with `listened` naming who listens to which.
    pub fn topics_with(&self, space: &SpaceId, listened: &[ListenedTopic]) -> TopicList {
        topic_list(space, listened)
    }

    /// The cursor of the newest event the space's ring has taken, or of its start while empty.
    /// `None` while the space has no bus.
    pub fn head(&self, space: &SpaceId) -> Option<EventCursor> {
        self.spaces.get(space).map(|bus| EventCursor {
            epoch: bus.epoch,
            seq: bus.next_seq - 1,
        })
    }

    /// The space's head, creating its bus first, and drawing its epoch from `ids`, when it has
    /// none. A new bus's head is `{epoch, 0}`.
    pub fn head_cursor(
        &mut self,
        space: &SpaceId,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> EventCursor {
        self.ensure_bus(space, at, ids);
        match self.spaces.get(space) {
            Some(bus) => EventCursor {
                epoch: bus.epoch,
                seq: bus.next_seq - 1,
            },
            None => EventCursor { epoch: 0, seq: 0 },
        }
    }

    /// The `seq` of the ring's oldest event, or the next `seq` while empty. `None` while the
    /// space has no bus. The last usable seq is MAX - 1, so an empty ring may return MAX.
    pub fn oldest_seq(&self, space: &SpaceId) -> Option<u64> {
        self.spaces
            .get(space)
            .map(|bus| bus.ring.front().map_or(bus.next_seq, |(_, e)| e.seq))
    }

    /// The ring's events with a `seq` above `seq`, oldest first. The ring's `seq`s are contiguous
    /// from its front, so the first one is found by position.
    pub fn events_after(&self, space: &SpaceId, seq: u64) -> impl Iterator<Item = &BusEvent> + '_ {
        let ring = seq.checked_add(1).and_then(|next| {
            self.spaces.get(space).map(|bus| {
                let front = bus.ring.front().map_or(0, |(_, e)| e.seq);
                let start = usize::try_from(next.saturating_sub(front)).unwrap_or(usize::MAX);
                bus.ring.range(start.min(bus.ring.len())..)
            })
        });
        ring.into_iter().flatten().map(|(_, event)| event)
    }

    /// The ring's event with `seq`, or `None` when the ring no longer holds it.
    pub fn event(&self, space: &SpaceId, seq: u64) -> Option<&BusEvent> {
        let bus = self.spaces.get(space)?;
        let front = bus.ring.front().map(|(_, e)| e.seq)?;
        let index = usize::try_from(seq.checked_sub(front)?).ok()?;
        bus.ring
            .get(index)
            .map(|(_, event)| event)
            .filter(|event| event.seq == seq)
    }

    /// The space's epoch, or `None` while it has no bus.
    pub fn epoch(&self, space: &SpaceId) -> Option<u64> {
        self.spaces.get(space).map(|bus| bus.epoch)
    }

    /// How many events the space's ring holds.
    pub fn ring_len(&self, space: &SpaceId) -> usize {
        self.spaces.get(space).map_or(0, |bus| bus.ring.len())
    }

    /// The payload bytes of the space's ring.
    pub fn ring_bytes(&self, space: &SpaceId) -> usize {
        self.spaces.get(space).map_or(0, |bus| bus.bytes)
    }

    /// The payload bytes of every ring.
    pub fn host_bytes(&self) -> usize {
        self.host_bytes
    }

    fn ensure_bus(&mut self, space: &SpaceId, at: AppendTime, ids: &mut dyn IdSource) {
        let limits = self.limits;
        self.spaces
            .entry(space.clone())
            .or_insert_with(|| SpaceBus::new(ids.take_id(), limits, at.now));
    }

    fn append_built_in(
        &mut self,
        space: &SpaceId,
        event: &BuiltIn,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> bool {
        let program = match event {
            BuiltIn::TerminalFinished { terminal, .. } | BuiltIn::TerminalLost { terminal } => {
                self.programs.get(&terminal.0).cloned()
            }
            _ => None,
        };
        let Ok(mut append) = self.prepare_append(space, event.into(), at, |_| Ok(ids.take_id()))
        else {
            return false;
        };
        append.event.program = program;
        append.commit();
        true
    }

    fn append_order_and_sequence(
        &self,
        space: &SpaceId,
    ) -> Result<(u64, u64), RefreshAppendRefusal> {
        let order = self
            .order
            .checked_add(1)
            .ok_or(RefreshAppendRefusal::OrderExhausted)?;
        let seq = self.spaces.get(space).map_or(1, |bus| bus.next_seq);
        let next_seq = seq
            .checked_add(1)
            .ok_or(RefreshAppendRefusal::SequenceExhausted)?;
        Ok((order, next_seq))
    }

    fn prepare_append(
        &mut self,
        space: &SpaceId,
        event: NewEvent,
        at: AppendTime,
        missing_epoch: impl FnOnce(&Self) -> Result<u64, RefreshAppendRefusal>,
    ) -> Result<PreparedAppend<'_>, RefreshAppendRefusal> {
        let (order, next_seq) = self.append_order_and_sequence(space)?;
        let bytes = event.payload.len();
        let space_bytes = self
            .ring_bytes(space)
            .checked_add(bytes)
            .ok_or(RefreshAppendRefusal::BytesExhausted)?;
        let host_bytes = self
            .host_bytes
            .checked_add(bytes)
            .ok_or(RefreshAppendRefusal::BytesExhausted)?;
        let epoch = match self.epoch(space) {
            Some(epoch) => epoch,
            None => missing_epoch(self)?,
        };
        let name = event.terminal.as_ref().map(|terminal| {
            let name = self.names.get(&terminal.0);
            name.unwrap_or(&terminal.0).clone()
        });
        Ok(PreparedAppend {
            owner: self,
            space: space.clone(),
            epoch,
            order,
            next_seq,
            space_bytes,
            host_bytes,
            now: at.now,
            event: BusEvent {
                seq: next_seq - 1,
                topic: event.topic,
                v: 1,
                time_ms: at.time_ms,
                source: event.source,
                provenance: event.provenance,
                cause: event.cause,
                payload: event.payload,
                schema_digest: event.schema_digest,
                emitter: None,
                program: None,
                about: EventAbout {
                    name,
                    titles: event.titles,
                },
            },
        })
    }

    fn evict_host_overflow(&mut self, just_appended: u64) {
        while self.host_bytes > self.limits.host_bytes {
            let oldest = self
                .spaces
                .iter()
                .filter_map(|(id, bus)| bus.ring.front().map(|(order, _)| (*order, id.clone())))
                .filter(|(front, _)| *front != just_appended)
                .min();
            let Some((_, id)) = oldest else {
                break;
            };
            if let Some(bus) = self.spaces.get_mut(&id) {
                if let Some((_, gone)) = bus.ring.pop_front() {
                    bus.bytes = bus.bytes.saturating_sub(gone.payload.len());
                    self.host_bytes = self.host_bytes.saturating_sub(gone.payload.len());
                }
            }
        }
    }

    /// Places counters near exhaustion for integration tests; never moves an existing
    /// sequence while the ring has entries.
    #[cfg(feature = "test-support")]
    pub fn seed_append_counters(&mut self, space: &SpaceId, order: u64, next_seq: u64) {
        self.order = self.order.max(order);
        if let Some(bus) = self.spaces.get_mut(space).filter(|bus| bus.ring.is_empty()) {
            bus.next_seq = bus.next_seq.max(next_seq);
        }
    }

    /// A terminal's `agent.status` changed, as core saw it.
    fn status_changed(
        &mut self,
        space: &SpaceId,
        change: StatusChange,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) {
        if self.append_order_and_sequence(space).is_err() {
            return;
        }
        self.ensure_bus(space, at, ids);
        let limits = self.limits;
        let StatusChange {
            terminal,
            previous,
            status,
            ending,
        } = change;
        let app = |status: &Option<AgentStatus>| status.as_ref()?.app.clone();
        if let Some(program) = app(&status).or_else(|| app(&previous)) {
            self.programs.insert(terminal.0.clone(), program);
        }
        let Some(bus) = self.spaces.get_mut(space) else {
            return;
        };
        let space_token = bus.bucket.available(at.now);
        let slot = bus
            .status
            .entry(terminal.0.clone())
            .or_insert_with(|| StatusSlot {
                appended: previous,
                recorded: false,
                last_at: None,
                bucket: TokenBucket::full(
                    limits.status_changes_per_sec,
                    limits.status_change_burst,
                    at.now,
                ),
                pending: None,
            });
        if ending {
            slot.pending = None;
            if slot.recorded && slot.appended.is_some() {
                self.append_status(space, &terminal, None, at);
            }
            return;
        }
        if status == slot.appended {
            slot.pending = None;
            return;
        }
        let due = if state_change(&slot.appended, &status) {
            slot.bucket.available(at.now)
        } else {
            let waited = slot
                .last_at
                .is_none_or(|last| at.now >= last.saturating_add(Millis(limits.status_text_ms)));
            waited && space_token
        };
        if due {
            slot.pending = None;
            self.append_status(space, &terminal, status, at);
        } else {
            slot.pending = Some(status);
        }
    }

    /// The terminal's program ended or the terminal left the list: whatever status waits is
    /// dropped, and when the last status the bus appended isn't null, a null one is appended at once,
    /// past both buckets, so it comes before `terminal.finished` or `terminal.lost`. Core may
    /// already hold no status for the terminal (a clear that arrived just before the end and
    /// is still waiting), so this goes by what the bus appended, not by what core saw.
    fn end_status(&mut self, space: &SpaceId, terminal: &TermId, at: AppendTime) {
        let Some(slot) = self
            .spaces
            .get_mut(space)
            .and_then(|bus| bus.status.get_mut(&terminal.0))
        else {
            return;
        };
        slot.pending = None;
        if slot.recorded && slot.appended.is_some() {
            self.append_status(space, terminal, None, at);
        }
    }

    /// Whether the slot's pending status is due at `now`.
    fn pending_due(&self, bus: &SpaceBus, slot: &StatusSlot, now: Millis) -> bool {
        let Some(pending) = &slot.pending else {
            return false;
        };
        if *pending == slot.appended {
            return false;
        }
        if state_change(&slot.appended, pending) {
            slot.bucket.available(now)
        } else {
            self.text_due(bus, slot, now)
        }
    }

    fn text_due(&self, bus: &SpaceBus, slot: &StatusSlot, now: Millis) -> bool {
        let waited = slot
            .last_at
            .is_none_or(|last| now >= last.saturating_add(Millis(self.limits.status_text_ms)));
        waited && bus.bucket.available(now)
    }

    fn pending_deadline(&self, bus: &SpaceBus, slot: &StatusSlot, now: Millis) -> Option<Millis> {
        let pending = slot.pending.as_ref()?;
        if *pending == slot.appended {
            return None;
        }
        if state_change(&slot.appended, pending) {
            return slot.bucket.ready_at(now);
        }
        let space_ready = bus.bucket.ready_at(now)?;
        let text_ready = slot.last_at.map_or(now, |last| {
            last.saturating_add(Millis(self.limits.status_text_ms))
        });
        Some(space_ready.max(text_ready))
    }

    /// Appends `status` as the terminal's `agent.status`, and makes it the last appended one.
    /// A state change spends the terminal's status token; the space token goes in `append`.
    fn append_status(
        &mut self,
        space: &SpaceId,
        terminal: &TermId,
        status: Option<AgentStatus>,
        at: AppendTime,
    ) {
        let Some(slot) = self
            .spaces
            .get(space)
            .and_then(|bus| bus.status.get(&terminal.0))
        else {
            return;
        };
        let changed_state = state_change(&slot.appended, &status);
        let program = self.programs.get(&terminal.0).cloned();
        let event = NewEvent {
            topic: "agent.status".to_owned(),
            source: EventSource::Daemon,
            provenance: Provenance::Backend,
            cause: None,
            payload: json_text(&AgentStatusPayload {
                terminal: &terminal.0,
                status: status.as_ref().map(agent_info),
            }),
            schema_digest: None,
            terminal: Some(terminal.clone()),
            titles: Vec::new(),
        };
        let Ok(mut append) = self.prepare_append(space, event, at, |_| {
            Err(RefreshAppendRefusal::EpochUnavailable)
        }) else {
            return;
        };
        append.event.program = program;
        append.commit();
        if let Some(slot) = self
            .spaces
            .get_mut(space)
            .and_then(|bus| bus.status.get_mut(&terminal.0))
        {
            if changed_state {
                slot.bucket.take(at.now);
            }
            slot.appended = status;
            slot.recorded = true;
            slot.last_at = Some(at.now);
        }
    }
}

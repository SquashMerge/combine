//! The open `events/stream` requests of the daemon's MCP channels: what each one reads, where it
//! has got to, and what is due to send. Each stream keeps the space pinned when it opened and its
//! own cursor on that space's bus. No I/O: time arrives as `Millis` and `wall_ms`, and what is
//! due goes out through the caller's `emit`.

use combine_protocol::TermId;

use super::effects::ConnectionId;
use super::event_bus::{AppendTime, EventBus};
use super::event_reads::{EventFilter, EventType};
use super::panel_store::IdSource;
use crate::model::{BusEvent, ContentHash, EventCursor, Millis, SpaceId};

/// What an event stream reads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventStreamSpec {
    pub filter: EventFilter,
    /// The cursor to continue from; `None` starts at the bus's head.
    pub after: Option<EventCursor>,
    /// Events older than this many milliseconds, by wall time, are consumed without being sent.
    pub max_age_ms: Option<u64>,
    /// The quiet time after which a heartbeat is due, in milliseconds.
    pub heartbeat_ms: u64,
}

/// Why a stream was not opened.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStreamRefusal {
    /// The request was cancelled before it opened.
    Cancelled,
    /// This plugin topic is not in the pinned space's accepted catalogue.
    UnknownTopic,
    /// The channel already holds `max` streams.
    Limit { max: usize },
    /// The stream's terminal has a typed-prompt subscription.
    PromptActive,
}

/// A stream that opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventStreamOpened {
    pub space: SpaceId,
    /// Where the stream starts: the events after this cursor are the ones it sends.
    pub cursor: EventCursor,
    /// The open cursor was stale, so the stream starts at the ring's oldest event.
    pub truncated: bool,
}

/// A stream that ended, for the audit line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EventStreamEnded {
    pub space: SpaceId,
    pub terminal: Option<TermId>,
    pub name: String,
}

/// One notification a stream has due. The caller frames it with the stream's id text, which
/// `pull` passes to `emit` beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EventStreamOut<'a> {
    /// The stream's start, or a fresh start after it fell behind the ring.
    Active {
        cursor: EventCursor,
        truncated: bool,
        heartbeat_ms: u64,
    },
    /// An event the stream's filter admits. `epoch` is the bus's epoch, taken from the stream's
    /// cursor, so the event's id `<epoch>:<seq>` needs no second read of the bus.
    Event {
        event_type: &'a EventType,
        epoch: u64,
        event: &'a BusEvent,
    },
    /// Nothing was sent for the stream's heartbeat time; `cursor` is how far it has read.
    Heartbeat { cursor: EventCursor },
}

struct Entry<K> {
    conn: ConnectionId,
    key: K,
    id_text: String,
    space: SpaceId,
    spec: EventStreamSpec,
    cursor: EventCursor,
    truncated: bool,
    needs_active: bool,
    last_sent: Millis,
}

impl<K> Entry<K> {
    fn ended(&self) -> EventStreamEnded {
        EventStreamEnded {
            space: self.space.clone(),
            terminal: self.spec.filter.own.clone(),
            name: self.spec.filter.event_type.name().to_owned(),
        }
    }

    fn heartbeat_due(&self, now: Millis) -> bool {
        now >= self
            .last_sent
            .saturating_add(Millis(self.spec.heartbeat_ms))
    }
}

/// The open event streams, in the order they opened. `K` names a stream within its channel (the
/// request id's cancel key).
pub struct EventStreams<K: PartialEq + Clone> {
    per_channel: usize,
    entries: Vec<Entry<K>>,
}

impl<K: PartialEq + Clone> EventStreams<K> {
    /// A table that holds `per_channel` streams for each channel.
    pub fn new(per_channel: usize) -> EventStreams<K> {
        EventStreams {
            per_channel,
            entries: Vec::new(),
        }
    }

    /// Opens a stream of `space` for `conn`. `subscribed` is whether the stream's terminal has a
    /// typed-prompt subscription. The bus is created when the space has none. The stream's first
    /// notification, an `active`, is pending.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &mut self,
        conn: ConnectionId,
        key: K,
        id_text: String,
        space: SpaceId,
        spec: EventStreamSpec,
        cancelled: bool,
        subscribed: bool,
        bus: &mut EventBus,
        at: AppendTime,
        ids: &mut dyn IdSource,
    ) -> Result<EventStreamOpened, EventStreamRefusal> {
        if cancelled {
            return Err(EventStreamRefusal::Cancelled);
        }
        if self.entries.iter().filter(|e| e.conn == conn).count() >= self.per_channel {
            return Err(EventStreamRefusal::Limit {
                max: self.per_channel,
            });
        }
        if spec.filter.own.is_some() && subscribed {
            return Err(EventStreamRefusal::PromptActive);
        }
        let head = bus.head_cursor(&space, at, ids);
        let (cursor, truncated) = match spec.after {
            None => (head, false),
            Some(after) if bus.behind(&space, after) => (stale_start(bus, &space, head), true),
            Some(after) => (after, false),
        };
        self.entries.push(Entry {
            conn,
            key,
            id_text,
            space: space.clone(),
            spec,
            cursor,
            truncated,
            needs_active: true,
            last_sent: at.now,
        });
        Ok(EventStreamOpened {
            space,
            cursor,
            truncated,
        })
    }

    /// Ends `conn`'s stream `key`, if it is open.
    pub fn end(&mut self, conn: ConnectionId, key: &K) -> Option<EventStreamEnded> {
        let index = self
            .entries
            .iter()
            .position(|e| e.conn == conn && e.key == *key)?;
        Some(self.entries.remove(index).ended())
    }

    /// Ends every stream of `conn`, in the order they opened.
    pub fn end_channel(&mut self, conn: ConnectionId) -> Vec<EventStreamEnded> {
        let mut ended = Vec::new();
        self.entries.retain(|entry| {
            let ours = entry.conn == conn;
            if ours {
                ended.push(entry.ended());
            }
            !ours
        });
        ended
    }

    /// Whether `conn` has a stream `key` open.
    pub fn has_key(&self, conn: ConnectionId, key: &K) -> bool {
        self.entries.iter().any(|e| e.conn == conn && e.key == *key)
    }

    /// Whether `conn` has a stream open.
    pub fn has_channel(&self, conn: ConnectionId) -> bool {
        self.entries.iter().any(|e| e.conn == conn)
    }

    /// Whether a stream filters out `terminal`'s own events: only a stream whose `own` is that
    /// terminal. A stream with no terminal never matches.
    pub fn has_terminal(&self, terminal: &TermId) -> bool {
        self.entries
            .iter()
            .any(|e| e.spec.filter.own.as_ref() == Some(terminal))
    }

    /// The spaces the open streams read, each once, in the order they first appear.
    pub fn spaces(&self) -> Vec<SpaceId> {
        let mut spaces: Vec<SpaceId> = Vec::new();
        for entry in &self.entries {
            if !spaces.contains(&entry.space) {
                spaces.push(entry.space.clone());
            }
        }
        spaces
    }

    /// Whether any of `conn`'s streams has something to send at `now`: an `active`, a stream that
    /// fell behind the ring, an event past its cursor, or a due heartbeat. An event the filter
    /// would skip still counts; `pull` consumes it.
    pub fn pending(&self, conn: ConnectionId, bus: &EventBus, now: Millis) -> bool {
        self.entries.iter().filter(|e| e.conn == conn).any(|e| {
            e.needs_active
                || bus.behind(&e.space, e.cursor)
                || bus
                    .head(&e.space)
                    .is_some_and(|head| head.seq > e.cursor.seq)
                || e.heartbeat_due(now)
        })
    }

    /// Hands `emit` what each of `conn`'s streams has due, stream by stream in the order they
    /// opened. `emit` gets the stream's id text and the notification, and returns whether it took
    /// it. When it returns `false` the pull stops for the whole connection, and the refused
    /// notification stays due.
    ///
    /// Per stream: a pending `active`; a fresh `active` with `truncated` when the stream fell
    /// behind the ring; the events after the cursor, those the filter skips and those older than
    /// `max_age_ms` before `wall_ms` consumed without a notification; a heartbeat when `now` is
    /// `heartbeat_ms` past the last notification taken. `schema_for` reads the accepted digest
    /// in each plugin stream's pinned space, not the channel's live space.
    pub fn pull(
        &mut self,
        conn: ConnectionId,
        bus: &EventBus,
        now: Millis,
        wall_ms: u64,
        schema_for: impl Fn(&SpaceId, &str) -> Option<ContentHash>,
        mut emit: impl FnMut(&str, EventStreamOut<'_>) -> bool,
    ) {
        for entry in self.entries.iter_mut().filter(|e| e.conn == conn) {
            let schema = match &entry.spec.filter.event_type {
                EventType::Plugin(topic) => schema_for(&entry.space, topic),
                _ => None,
            };
            if !pull_one(entry, bus, now, wall_ms, schema, &mut emit) {
                return;
            }
        }
    }
}

/// The start of a stream whose cursor the ring has passed: just before the ring's oldest event.
fn stale_start(bus: &EventBus, space: &SpaceId, head: EventCursor) -> EventCursor {
    EventCursor {
        epoch: head.epoch,
        seq: bus
            .oldest_seq(space)
            .map_or(head.seq, |oldest| oldest.saturating_sub(1)),
    }
}

/// One stream's pass; `false` when `emit` refused.
fn pull_one<K>(
    entry: &mut Entry<K>,
    bus: &EventBus,
    now: Millis,
    wall_ms: u64,
    current_schema: Option<ContentHash>,
    emit: &mut impl FnMut(&str, EventStreamOut<'_>) -> bool,
) -> bool {
    if entry.needs_active {
        let active = EventStreamOut::Active {
            cursor: entry.cursor,
            truncated: entry.truncated,
            heartbeat_ms: entry.spec.heartbeat_ms,
        };
        if !emit(&entry.id_text, active) {
            return false;
        }
        entry.needs_active = false;
        entry.last_sent = now;
    }
    if bus.behind(&entry.space, entry.cursor) {
        if let Some(head) = bus.head(&entry.space) {
            let cursor = stale_start(bus, &entry.space, head);
            let active = EventStreamOut::Active {
                cursor,
                truncated: true,
                heartbeat_ms: entry.spec.heartbeat_ms,
            };
            if !emit(&entry.id_text, active) {
                return false;
            }
            entry.cursor = cursor;
            entry.truncated = true;
            entry.last_sent = now;
        }
    }
    let floor = entry
        .spec
        .max_age_ms
        .map(|max_age| wall_ms.saturating_sub(max_age));
    for event in bus.events_after(&entry.space, entry.cursor.seq) {
        if entry.spec.filter.admits(event, floor, current_schema) {
            let out = EventStreamOut::Event {
                event_type: &entry.spec.filter.event_type,
                epoch: entry.cursor.epoch,
                event,
            };
            if !emit(&entry.id_text, out) {
                return false;
            }
            entry.last_sent = now;
        }
        entry.cursor.seq = event.seq;
    }
    if entry.heartbeat_due(now) {
        let beat = EventStreamOut::Heartbeat {
            cursor: entry.cursor,
        };
        if !emit(&entry.id_text, beat) {
            return false;
        }
        entry.last_sent = now;
    }
    true
}

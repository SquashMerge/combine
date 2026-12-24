//! The server loop's side of the events extension: one read of a space's bus for `events/poll`,
//! and the open `events/stream` requests, which the loop opens, ends and sends the notifications
//! of.

use combine_protocol::{DaemonMessage, Mcp};

use super::Server;
use crate::core::{
    AppendTime, ConnectionId, EventBus, EventPoll, EventStreamEnded, EventStreamOpened,
    EventStreamRefusal, EventStreamSpec, EventStreams, EventType, PanelApiError,
};
use crate::mcp_server::{event_stream_audit, stream_notification, CancelKey};
use crate::model::{ContentHash, EventCursor, SpaceId};

impl Server {
    /// The space's head, creating its bus when it has none, and the events after `after`. With
    /// no cursor the poll starts at the head and carries no events.
    pub(super) fn poll_events(
        &mut self,
        space: &SpaceId,
        event_type: &EventType,
        after: Option<EventCursor>,
    ) -> Option<EventPoll> {
        let schema_digest = match event_type {
            EventType::Plugin(name) => Some(self.plugin_event_schema(space, name)?),
            _ => None,
        };
        let at = self.append_time();
        let head = self.bus.head_cursor(space, at, self.driver.core_mut());
        let mut poll = match after {
            Some(cursor) => {
                let read = self.bus.read(space, Some(cursor));
                EventPoll::from_read(head, read, at.time_ms)
            }
            None => EventPoll {
                head,
                events: Vec::new(),
                missed: false,
                now_ms: at.time_ms,
                schema_digest: None,
            },
        };
        poll.schema_digest = schema_digest;
        Some(poll)
    }

    pub(super) fn plugin_event_schema(&self, space: &SpaceId, name: &str) -> Option<ContentHash> {
        Some(
            self.scheduler
                .plugin_events(space)?
                .declarations
                .get(name)?
                .schema_digest,
        )
    }

    /// Opens an `events/stream` of `space` for `conn`'s channel, and writes its `opened` line.
    /// A request that was cancelled while it waited for the loop opens nothing. The stream's
    /// notifications are built when the connection is flushed.
    pub(super) fn open_event_stream(
        &mut self,
        space: SpaceId,
        conn: ConnectionId,
        key: CancelKey,
        id_text: String,
        spec: EventStreamSpec,
    ) -> Result<Result<EventStreamOpened, EventStreamRefusal>, PanelApiError> {
        let Some(link) = self
            .conns
            .get(&conn)
            .filter(|state| !state.closing)
            .and_then(|state| state.mcp.as_ref())
        else {
            return Err(PanelApiError::Stopped);
        };
        let cancelled = link.running_cancelled();
        if cancelled {
            return Ok(Err(EventStreamRefusal::Cancelled));
        }
        if let EventType::Plugin(name) = &spec.filter.event_type {
            if self.plugin_event_schema(&space, name).is_none() {
                return Ok(Err(EventStreamRefusal::UnknownTopic));
            }
        }
        // A session takes pushes or prompts, not both, by the channel that subscribed it,
        // whether or not it is linked to a terminal.
        if self.delivery.has_session_from(conn) {
            return Ok(Err(EventStreamRefusal::PromptActive));
        }
        let subscribed = spec
            .filter
            .own
            .as_ref()
            .is_some_and(|terminal| self.delivery.delivery_of(terminal).is_some());
        let line = (
            spec.filter.own.clone(),
            spec.filter.event_type.name().to_owned(),
        );
        let at = self.append_time();
        let opened = self.event_streams.open(
            conn,
            key,
            id_text,
            space,
            spec,
            false,
            subscribed,
            &mut self.bus,
            at,
            self.driver.core_mut(),
        );
        if let Ok(opened) = &opened {
            let (terminal, name) = line;
            self.audit.record(&event_stream_audit(
                &opened.space,
                terminal.as_ref(),
                &name,
                true,
            ));
        }
        Ok(opened)
    }

    /// Ends `conn`'s stream `key` if it is open, and writes its `ended` line.
    pub(super) fn end_event_stream(&mut self, conn: ConnectionId, key: &CancelKey) {
        if let Some(ended) = self.event_streams.end(conn, key) {
            self.record_event_stream_ended(&ended);
        }
    }

    /// Ends every stream of `conn`, each with its `ended` line.
    pub(super) fn end_event_streams(&mut self, conn: ConnectionId) {
        for ended in self.event_streams.end_channel(conn) {
            self.record_event_stream_ended(&ended);
        }
    }

    fn record_event_stream_ended(&self, ended: &EventStreamEnded) {
        self.audit.record(&event_stream_audit(
            &ended.space,
            ended.terminal.as_ref(),
            &ended.name,
            false,
        ));
    }
}

pub(super) struct DirectEventBudget {
    pub limit: usize,
    pub used: usize,
}

/// Adds to `batch` what `conn`'s event streams have due, as `mcp` frames. `budget` bounds the
/// bytes taken: an item is taken when it is the connection's first in this flush or when it fits
/// what is left, and the streams run in the order they opened. A stream cut short keeps its
/// cursor, and what it still owes goes in a later flush. An item too large for one frame is
/// dropped.
pub(super) fn push_event_streams(
    streams: &mut EventStreams<CancelKey>,
    bus: &EventBus,
    schema_for: impl Fn(&SpaceId, &str) -> Option<ContentHash>,
    conn: ConnectionId,
    at: AppendTime,
    budget: DirectEventBudget,
    batch: &mut Vec<DaemonMessage>,
) {
    let mut remaining = budget.limit.saturating_sub(budget.used);
    let mut first = budget.used == 0;
    streams.pull(conn, bus, at.now, at.time_ms, schema_for, |id_text, out| {
        let Some(message) = stream_notification(id_text, &out) else {
            return true;
        };
        let length = message.as_str().len();
        if !first && length > remaining {
            return false;
        }
        first = false;
        remaining = remaining.saturating_sub(length);
        batch.push(DaemonMessage::Mcp(Mcp { message }));
        true
    });
}

#[cfg(test)]
mod tests {
    use combine_protocol::{DaemonMessage, HostId};
    use serde_json::value::RawValue;
    use serde_json::Value;

    use super::{push_event_streams, DirectEventBudget};
    use crate::core::{
        AppendTime, ConnectionId, EventBus, EventFilter, EventLimits, EventStreamSpec,
        EventStreams, EventType, IdSource,
    };
    use crate::mcp_server::CancelKey;
    use crate::model::{Millis, SpaceId};

    struct Ids(u64);

    impl IdSource for Ids {
        fn take_id(&mut self) -> u64 {
            self.0 += 1;
            self.0
        }
    }

    const CONN: ConnectionId = ConnectionId(1);

    fn at(t: u64) -> AppendTime {
        AppendTime {
            now: Millis(t),
            time_ms: t,
        }
    }

    /// One `agent/*` stream open on `CONN`, with a heartbeat no flush here reaches, and
    /// `events` events after its head, each the same length.
    fn rig(events: usize) -> (EventStreams<CancelKey>, EventBus) {
        let space = SpaceId("/work/a".to_owned());
        let mut bus = EventBus::new(HostId("host".to_owned()), EventLimits::default());
        let mut streams = EventStreams::new(16);
        let id = RawValue::from_string(r#""s-1""#.to_owned()).unwrap();
        let spec = EventStreamSpec {
            filter: EventFilter {
                event_type: EventType::AgentEvents {
                    patterns: vec!["agent/*".to_owned()],
                },
                own: None,
            },
            after: None,
            max_age_ms: None,
            heartbeat_ms: 300_000,
        };
        streams
            .open(
                CONN,
                CancelKey::of(&id).unwrap(),
                id.get().to_owned(),
                space.clone(),
                spec,
                false,
                false,
                &mut bus,
                at(0),
                &mut Ids(0),
            )
            .unwrap();
        for _ in 0..events {
            bus.emit(&space, "agent/x", "{}", None, at(0), &mut Ids(900))
                .unwrap();
        }
        (streams, bus)
    }

    /// One flush of `CONN` under `budget`: each item as the method and the seq of its event
    /// (0 for a notification that isn't an event), and its length.
    fn flush(
        streams: &mut EventStreams<CancelKey>,
        bus: &EventBus,
        budget: usize,
    ) -> Vec<(String, u64, usize)> {
        let mut batch = Vec::new();
        push_event_streams(
            streams,
            bus,
            |_, _| None,
            CONN,
            at(0),
            DirectEventBudget {
                limit: budget,
                used: 0,
            },
            &mut batch,
        );
        batch
            .into_iter()
            .map(|message| {
                let DaemonMessage::Mcp(mcp) = message else {
                    panic!("expected an mcp frame, got {message:?}");
                };
                let text = mcp.message.as_str();
                let value: Value = serde_json::from_str(text).unwrap();
                let seq = value["params"]["eventId"]
                    .as_str()
                    .and_then(|id| id.split_once(':'))
                    .map_or(0, |(_, seq)| seq.parse().unwrap());
                let method = value["method"].as_str().unwrap().to_owned();
                (method, seq, text.len())
            })
            .collect()
    }

    fn seqs(items: &[(String, u64, usize)]) -> Vec<u64> {
        items.iter().map(|(_, seq, _)| *seq).collect()
    }

    #[test]
    fn a_flush_takes_its_first_item_whatever_the_budget_and_then_only_what_fits() {
        let (mut streams, bus) = rig(4);
        let first = flush(&mut streams, &bus, 1);
        assert_eq!(first.len(), 1, "{first:?}");
        assert_eq!(first[0].0, "notifications/events/active");
        assert!(first[0].2 > 1);

        // The event the last flush left is the next one's first: none lost, none repeated.
        let one = flush(&mut streams, &bus, 0);
        assert_eq!(seqs(&one), [1]);
        assert_eq!(one[0].0, "notifications/events/event");
        let length = one[0].2;

        // An item exactly the size of what is left is taken; the next one, which no longer
        // fits, waits for the next flush.
        let two = flush(&mut streams, &bus, 2 * length);
        assert_eq!(seqs(&two), [2, 3]);
        assert!(two.iter().all(|(_, _, len)| *len == length));
        assert_eq!(seqs(&flush(&mut streams, &bus, 0)), [4]);
        assert!(flush(&mut streams, &bus, usize::MAX).is_empty());
    }

    #[test]
    fn one_byte_short_of_the_second_item_takes_only_the_first() {
        let (mut streams, bus) = rig(3);
        assert_eq!(flush(&mut streams, &bus, 1).len(), 1);
        let length = flush(&mut streams, &bus, 0)[0].2;

        // Event 1 is gone; events 2 and 3 are left, each `length` bytes.
        assert_eq!(seqs(&flush(&mut streams, &bus, 2 * length - 1)), [2]);
        assert_eq!(seqs(&flush(&mut streams, &bus, 2 * length - 1)), [3]);
        assert!(flush(&mut streams, &bus, usize::MAX).is_empty());
    }

    #[test]
    fn the_whole_backlog_fits_a_large_budget_in_one_flush() {
        let (mut streams, bus) = rig(5);
        let all = flush(&mut streams, &bus, 1 << 20);
        assert_eq!(seqs(&all), [0, 1, 2, 3, 4, 5]);
        assert!(flush(&mut streams, &bus, 1 << 20).is_empty());
    }
}

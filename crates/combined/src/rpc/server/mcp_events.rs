//! The server loop's side of the events extension: one read of a space's bus for `events/poll`,
//! and the open `events/stream` requests, which the loop opens, ends and sends the notifications
//! of.

use combine_protocol::{DaemonMessage, Mcp};

use super::Server;
use crate::core::{
    ConnectionId, EventBus, EventPoll, EventStreamEnded, EventStreamOpened, EventStreamRefusal,
    EventStreamSpec, EventStreams, PanelApiError,
};
use crate::mcp_server::{event_stream_audit, stream_notification, CancelKey};
use crate::model::{EventCursor, Millis, SpaceId};

impl Server {
    /// The space's head, creating its bus when it has none, and the events after `after`. With
    /// no cursor the poll starts at the head and carries no events.
    pub(super) fn poll_events(&mut self, space: &SpaceId, after: Option<EventCursor>) -> EventPoll {
        let at = self.append_time();
        let head = self.bus.head_cursor(space, at, self.driver.core_mut());
        match after {
            Some(cursor) => {
                let read = self.bus.read(space, Some(cursor));
                EventPoll::from_read(head, read, at.time_ms)
            }
            None => EventPoll {
                head,
                events: Vec::new(),
                missed: false,
                now_ms: at.time_ms,
            },
        }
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
        let subscribed = spec
            .filter
            .own
            .as_ref()
            .is_some_and(|terminal| self.delivery.delivery_of(terminal).is_some());
        let line = (spec.filter.own.clone(), spec.filter.event_type.name());
        let at = self.append_time();
        let opened = self.event_streams.open(
            conn,
            key,
            id_text,
            space,
            spec,
            cancelled,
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
                name,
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
            ended.name,
            false,
        ));
    }
}

/// Adds to `batch` what `conn`'s event streams have due, as `mcp` frames. `budget` bounds the
/// bytes taken: an item is taken when it is the connection's first in this flush or when it fits
/// what is left, and the streams run in the order they opened. A stream cut short keeps its
/// cursor, and what it still owes goes in a later flush. An item too large for one frame is
/// dropped.
pub(super) fn push_event_streams(
    streams: &mut EventStreams<CancelKey>,
    bus: &EventBus,
    conn: ConnectionId,
    now: Millis,
    wall_ms: u64,
    budget: usize,
    batch: &mut Vec<DaemonMessage>,
) {
    let mut remaining = budget;
    let mut first = true;
    streams.pull(conn, bus, now, wall_ms, |id_text, out| {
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

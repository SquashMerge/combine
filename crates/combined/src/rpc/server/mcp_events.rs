//! The server loop's side of `events/poll`: one read of a space's bus.

use super::Server;
use crate::core::EventPoll;
use crate::model::{EventCursor, SpaceId};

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
}

//! Event subscriptions as the app sees them: the `subscribed` field of every `terminals` message,
//! and the client's `end_subscription`. The subscriptions themselves are event delivery's
//! (`core::event_delivery`); a subscription started or ended by any path reaches the watching
//! connections as a fresh `terminals` message.

use combine_protocol::{
    DaemonMessage, EndSubscription, ErrorCode, ErrorMessage, RequestId, SubscriptionEnded,
    Terminals,
};

use super::{ConnectionId, Server};
use crate::core::{EventDelivery, TerminalList};
use crate::model::SpaceId;

/// What an `end_subscription` for a space the host doesn't list says.
const UNKNOWN_SPACE: &str = "the host lists no such space";
/// What an `end_subscription` from a connection that isn't watching the space says.
const NOT_WATCHED: &str = "the connection isn't watching that space";
/// What an `end_subscription` for a terminal the space doesn't list says.
const NOT_LISTED: &str = "the space lists no such terminal";

/// The `terminals` message the server sends: every terminal carries the delivery of its
/// subscription. Every `terminals` message goes through here.
pub(super) fn terminals_snapshot(
    terminals: &TerminalList,
    delivery: &EventDelivery,
    request: Option<RequestId>,
) -> Terminals {
    terminals.snapshot_subscribed(request, |id| delivery.delivery_of(id))
}

impl Server {
    /// Queues the refusal of an `end_subscription`.
    fn refuse_end_subscription(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        code: ErrorCode,
        message: &str,
    ) {
        let error = ErrorMessage {
            code,
            message: message.to_owned(),
            request: Some(request),
            attachment: None,
        };
        self.queue_terminal_out(conn, DaemonMessage::Error(error));
    }

    /// Ends the terminal's subscription for a connection watching its space. Nothing is sent to
    /// the backend: ending a subscription cancels a send in flight and nothing more. When one
    /// ended (`ended: true`) and the connection watches terminals, the reply follows a
    /// `terminals` listing built no earlier than the end, from which a terminal lost since is
    /// simply absent; `ended: false` changes nothing and causes no listing (SPEC Version 15,
    /// Order).
    pub(super) fn end_subscription(&mut self, conn: ConnectionId, message: EndSubscription) {
        let EndSubscription {
            request,
            space,
            terminal,
        } = message;
        let space = SpaceId(space);
        if !self.terminals.space_listed(&space) {
            self.refuse_end_subscription(conn, request, ErrorCode::UnknownSpace, UNKNOWN_SPACE);
            return;
        }
        if self.layouts.watched(conn) != Some(&space) {
            self.refuse_end_subscription(conn, request, ErrorCode::InvalidRequest, NOT_WATCHED);
            return;
        }
        if self.terminals.space_of_terminal(&terminal).as_ref() != Some(&space) {
            self.refuse_end_subscription(conn, request, ErrorCode::UnknownTerminal, NOT_LISTED);
            return;
        }
        let ended = self.delivery.unsubscribe(&terminal);
        let reply = SubscriptionEnded {
            request,
            space: space.0,
            terminal,
            ended,
        };
        self.queue_terminal_out(conn, DaemonMessage::SubscriptionEnded(reply));
    }

    /// Marks every watching connection's `terminals` list stale when the subscribed terminals
    /// differ from what the last push showed. One diff per settle pass covers every way a
    /// subscription starts or ends, including the ones event delivery drops on its own.
    pub(super) fn mark_subscription_changes(&mut self) {
        if self.delivery.subscribed_matches(&self.subscribed_pushed) {
            return;
        }
        self.subscribed_pushed = self.delivery.subscribed();
        for state in self.conns.values_mut().filter(|state| state.watching) {
            state.stale = true;
        }
    }
}

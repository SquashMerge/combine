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
/// What an `end_subscription` naming both a terminal and a session, or neither, says.
const NOT_ONE: &str = "name one terminal or one session";

/// The `terminals` message the server sends: every terminal carries the delivery of its
/// subscription and why Describe can't reach its agent, and every space the rows of its sessions
/// linked to no terminal. Every `terminals` message goes through here.
pub(super) fn terminals_snapshot(
    terminals: &TerminalList,
    delivery: &EventDelivery,
    request: Option<RequestId>,
) -> Terminals {
    terminals.snapshot_subscribed(
        request,
        |id| delivery.delivery_of(id),
        |app| delivery.prompt_refusal(app),
        |space| {
            delivery
                .session_rows()
                .into_iter()
                .filter(|(of, _)| of == space)
                .map(|(_, row)| row)
                .collect()
        },
    )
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

    /// Ends the subscription of a terminal or session for a connection watching its space. A
    /// terminal ends a session linked to it too; a session another space holds, or none, is
    /// answered `ended: false`. Nothing is sent to the backend: ending a subscription cancels a
    /// send in flight and nothing more. When one ended (`ended: true`) and the connection
    /// watches terminals, the reply follows a `terminals` listing built no earlier than the end,
    /// from which a terminal lost since is simply absent; `ended: false` changes nothing and
    /// causes no listing (SPEC Version 15, Order).
    pub(super) fn end_subscription(&mut self, conn: ConnectionId, message: EndSubscription) {
        let EndSubscription {
            request,
            space,
            terminal,
            session,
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
        let ended = match (&terminal, &session) {
            (Some(terminal), None) => {
                if self.terminals.space_of_terminal(terminal).as_ref() != Some(&space) {
                    let code = ErrorCode::UnknownTerminal;
                    self.refuse_end_subscription(conn, request, code, NOT_LISTED);
                    return;
                }
                self.delivery.stop_terminal(terminal)
            }
            (None, Some(session)) => self.delivery.stop_session(session, &space),
            _ => {
                let code = ErrorCode::InvalidRequest;
                self.refuse_end_subscription(conn, request, code, NOT_ONE);
                return;
            }
        };
        let reply = SubscriptionEnded {
            request,
            space: space.0,
            terminal,
            session,
            ended,
        };
        self.queue_terminal_out(conn, DaemonMessage::SubscriptionEnded(reply));
    }

    /// Marks every watching connection's `terminals` list stale when the subscribed terminals or
    /// the session rows differ from what the last push showed. One diff per settle pass covers
    /// every way a subscription starts or ends, including the ones event delivery drops on its
    /// own.
    pub(super) fn mark_subscription_changes(&mut self) {
        let sessions = self.delivery.session_rows();
        if sessions == self.sessions_pushed
            && self.delivery.subscribed_matches(&self.subscribed_pushed)
        {
            return;
        }
        self.sessions_pushed = sessions;
        self.subscribed_pushed = self.delivery.subscribed();
        for state in self.conns.values_mut().filter(|state| state.watching) {
            state.stale = true;
        }
    }
}

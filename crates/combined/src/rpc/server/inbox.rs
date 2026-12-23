//! The server loop's side of event delivery's two routes: the sends that run beside the loop,
//! typed or handed to an agent's inbox, and the check of a session's inbox before its
//! subscription is made. What each result does is `core::event_delivery`'s.

use std::sync::Arc;

use combine_protocol::TermId;
use futures::future::{abortable, Aborted};
use tokio::sync::oneshot;

use super::{PanelAnswer, Server};
use crate::core::{
    DeliveryFacts, DeliveryResult, PanelApiError, SendTicket, SendTo, SubscribeRefusal,
    SubscribeRequest, Subscribed,
};
use crate::model::{AgentSession, InboxTarget};
use crate::ports::{NoInbox, TerminalBackend};

type SubscribeReply = oneshot::Sender<Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>>;

/// A subscription whose inbox has been checked.
pub(super) struct CheckedSubscribe {
    request: SubscribeRequest,
    checked: Result<(), NoInbox>,
    reply: SubscribeReply,
}

/// What an inbox needs to know of `session`, which runs in `terminal`. A terminal whose
/// foreground program can't be read names none, and the inbox decides what that proves.
async fn inbox_target(
    backend: &dyn TerminalBackend,
    terminal: Option<&TermId>,
    session: AgentSession,
) -> InboxTarget {
    let foreground = match terminal {
        Some(terminal) => backend.foreground(terminal).await.ok().flatten(),
        None => None,
    };
    InboxTarget {
        session,
        foreground,
    }
}

impl Server {
    /// Runs one send beside the loop. Its result returns as `Wake::Delivered`.
    pub(super) fn start_delivery(&mut self, ticket: SendTicket, to: SendTo, text: String) {
        let backend = Arc::clone(self.driver.backend());
        let inbox = Arc::clone(&self.agent_inbox);
        let (send, abort) = abortable(async move {
            match to {
                SendTo::Terminal(terminal) => {
                    DeliveryResult::Typed(backend.send_prompt(&terminal, &text).await)
                }
                SendTo::Inbox { session, terminal } => {
                    let target = inbox_target(&*backend, terminal.as_ref(), session).await;
                    DeliveryResult::Inbox(inbox.deliver(&target, &text).await)
                }
            }
        });
        self.send_aborts.insert(ticket, abort);
        self.delivering
            .push(Box::pin(async move { (ticket, send.await) }));
    }

    /// Takes the result of a send, or that it was cancelled.
    pub(super) fn delivered(
        &mut self,
        ticket: SendTicket,
        result: Result<DeliveryResult, Aborted>,
    ) {
        self.send_aborts.remove(&ticket);
        let typed = match result {
            Ok(DeliveryResult::Inbox(outcome)) => {
                let at = self.append_time();
                self.delivery
                    .inbox_outcome(ticket, outcome, &self.terminals, at);
                return;
            }
            Ok(DeliveryResult::Typed(result)) => Ok(result),
            Err(aborted) => Err(aborted),
        };
        if let Some(call) = self.prompt_calls.remove(&ticket) {
            self.prompt_outcome(call, typed.as_ref().map_err(|_| Aborted));
        }
        if let Ok(result) = typed {
            let at = self.append_time();
            self.delivery.outcome(ticket, result, at);
        }
    }

    /// Answers a subscribe at once when it is refused or has no inbox to check. Otherwise the
    /// check runs beside the loop, and [`Self::subscribe_checked`] answers.
    pub(super) fn subscribe_call(
        &mut self,
        request: SubscribeRequest,
        reply: SubscribeReply,
    ) -> Option<PanelAnswer> {
        let session = match self.subscribe_refusal(&request) {
            Err(refused) => return Some(PanelAnswer::Subscribed(reply, refused)),
            Ok(session) => session,
        };
        let Some(session) = session else {
            let result = self.make_subscription(request, None);
            return Some(PanelAnswer::Subscribed(reply, result));
        };
        let backend = Arc::clone(self.driver.backend());
        let inbox = Arc::clone(&self.agent_inbox);
        self.subscribing.push(Box::pin(async move {
            let target = inbox_target(&*backend, Some(&request.terminal), session).await;
            let checked = inbox.check(&target).await.map(drop);
            CheckedSubscribe {
                request,
                checked,
                reply,
            }
        }));
        None
    }

    /// Makes the subscription whose inbox was checked, if it still may be made.
    pub(super) fn subscribe_checked(&mut self, done: CheckedSubscribe) {
        let CheckedSubscribe {
            request,
            checked,
            reply,
        } = done;
        let result = match self.subscribe_refusal(&request) {
            Err(refused) => refused,
            Ok(_) => self.make_subscription(request, Some(checked)),
        };
        self.panel_answers
            .push(PanelAnswer::Subscribed(reply, result));
    }

    /// The checks that change nothing, on the state of this moment: the inbox to check, or the
    /// answer that refuses the subscribe.
    fn subscribe_refusal(
        &self,
        request: &SubscribeRequest,
    ) -> Result<Option<AgentSession>, Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>>
    {
        if !self.channel_open(request.conn) {
            return Err(Err(PanelApiError::Stopped));
        }
        if self.event_streams.has_terminal(&request.terminal) {
            return Err(Ok(Err(SubscribeRefusal::EventStreamOpen)));
        }
        let facts = DeliveryFacts {
            terminals: &self.terminals,
            capabilities: self.driver.backend().capabilities(),
        };
        self.delivery
            .check_subscribe(request, facts)
            .map_err(|refusal| Ok(Err(refusal)))
    }

    /// Stores the subscription. The caller has passed [`Self::subscribe_refusal`].
    fn make_subscription(
        &mut self,
        request: SubscribeRequest,
        checked: Option<Result<(), NoInbox>>,
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        let at = self.append_time();
        let facts = DeliveryFacts {
            terminals: &self.terminals,
            capabilities: self.driver.backend().capabilities(),
        };
        Ok(self.delivery.subscribe(
            request,
            checked,
            facts,
            &mut self.bus,
            at,
            self.driver.core_mut(),
        ))
    }
}

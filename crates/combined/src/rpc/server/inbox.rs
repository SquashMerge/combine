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
use crate::ports::{
    AgentInbox, BackendError, InboxOutcome, NoInbox, SessionFacts, TerminalBackend,
};

type SubscribeReply = oneshot::Sender<Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>>;

/// A subscription whose inbox has been checked.
pub(super) struct CheckedSubscribe {
    request: SubscribeRequest,
    checked: Result<SessionFacts, NoInbox>,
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

/// Hands `text` to the session's inbox. A session linked to a terminal is posted to only while
/// that terminal is seen to run no `--standalone` window, where the session may now be open and
/// where a turn run for it elsewhere wouldn't show.
async fn deliver_to_inbox(
    backend: &dyn TerminalBackend,
    inbox: &dyn AgentInbox,
    session: AgentSession,
    terminal: Option<TermId>,
    text: &str,
) -> DeliveryResult {
    let linked = match (&session, &terminal) {
        (AgentSession::OpenCode { .. }, Some(terminal)) => Some(terminal),
        _ => None,
    };
    let Some(linked) = linked else {
        let target = inbox_target(backend, terminal.as_ref(), session).await;
        return DeliveryResult::Inbox(inbox.deliver(&target, text).await);
    };
    let target = InboxTarget {
        session,
        foreground: None,
    };
    match backend.foreground(linked).await {
        Ok(Some(foreground)) if foreground.argv.iter().any(|arg| arg == "--standalone") => {
            match inbox.check(&target).await {
                // An ended session or a subagent's ends the subscription, window or not.
                Err(why @ (NoInbox::Gone | NoInbox::Subagent)) => {
                    DeliveryResult::Inbox(InboxOutcome::NotDelivered(why))
                }
                checked => DeliveryResult::StandaloneWindow(checked.ok()),
            }
        }
        Ok(Some(_)) => DeliveryResult::Inbox(inbox.deliver(&target, text).await),
        Ok(None) | Err(_) => DeliveryResult::Inbox(InboxOutcome::NotDelivered(NoInbox::Unproven(
            "terminal_unread",
        ))),
    }
}

impl Server {
    /// Runs one send beside the loop. Its result returns as `Wake::Delivered`.
    pub(super) fn start_delivery(&mut self, ticket: SendTicket, to: SendTo, text: String) {
        let backend = Arc::clone(self.driver.backend());
        let inbox = Arc::clone(&self.agent_inbox);
        let gate = self.threads.gate(ticket);
        let (send, abort) = abortable(async move {
            match to {
                SendTo::Terminal(terminal) => {
                    if let Some(gate) = gate {
                        if !gate.stored.await {
                            return DeliveryResult::Typed(Err(BackendError::InvalidRequest(
                                "the request couldn't be stored".to_owned(),
                            )));
                        }
                        if !gate.typing.begin() {
                            return DeliveryResult::Typed(Err(BackendError::InvalidRequest(
                                "the request was withdrawn".to_owned(),
                            )));
                        }
                    }
                    DeliveryResult::Typed(backend.send_prompt(&terminal, &text).await)
                }
                SendTo::Inbox { session, terminal } => {
                    deliver_to_inbox(&*backend, &*inbox, session, terminal, &text).await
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
            Ok(DeliveryResult::StandaloneWindow(facts)) => {
                let at = self.append_time();
                self.delivery
                    .standalone_window(ticket, facts, &self.terminals, at);
                return;
            }
            Ok(DeliveryResult::Typed(result)) => Ok(result),
            Err(aborted) => Err(aborted),
        };
        if let Some(call) = self.prompt_calls.remove(&ticket) {
            self.prompt_outcome(call, typed.as_ref().map_err(|_| Aborted));
        }
        self.thread_outcome(ticket, typed.as_ref().map_err(|_| Aborted));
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
            let terminal = request
                .source
                .terminal
                .as_ref()
                .filter(|_| !request.of_session());
            let target = inbox_target(&*backend, terminal, session).await;
            let checked = inbox.check(&target).await;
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
        // A terminal gets typed prompts or a push by its own streams; a session, whose channel
        // may name no terminal, by the channel's.
        let pushed = if request.of_session() {
            self.event_streams.has_channel(request.conn)
        } else {
            request
                .source
                .terminal
                .as_ref()
                .is_some_and(|terminal| self.event_streams.has_terminal(terminal))
        };
        if pushed {
            return Err(Ok(Err(SubscribeRefusal::EventStreamOpen)));
        }
        if request.of_session() && !self.terminals.space_listed(&request.space) {
            return Err(Err(PanelApiError::UnknownSpace));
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
        checked: Option<Result<SessionFacts, NoInbox>>,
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

//! The server loop's side of event delivery's two routes: the sends that run beside the loop,
//! typed or handed to an agent's inbox, and the check of a session's inbox before its
//! subscription is made. What each result does is `core::event_delivery`'s.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::TermId;
use futures::future::{abortable, Aborted};
use tokio::sync::oneshot;

use super::threads::Look;
use super::{PanelAnswer, Server};
use crate::core::{
    agent_program, message_box_refusal, typed_text, unseen_refusal, AgentProgram, DeliveryFacts,
    DeliveryResult, MessageBox, PanelApiError, SendTicket, SendTo, SubscribeRefusal,
    SubscribeRequest, Subscribed,
};
use crate::model::{AgentSession, InboxTarget};
use crate::ports::{
    AgentInbox, BackendError, Blocked, InboxOutcome, NoInbox, PromptOutcome, SessionFacts,
    TerminalBackend,
};

/// How often a program's screen is read before a send is refused, and the time between: a program
/// that redraws hides the cursor for a moment.
const LOOKS: usize = 4;
const LOOK_SPACING: Duration = Duration::from_millis(120);
/// How long until a held message's terminal is looked at again.
const LOOK_AGAIN: Duration = Duration::from_secs(5);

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

/// Looks at the screen of `terminal` until a prompt typed there now would go into the program's
/// message box, or says why it wouldn't. What is seen can change before the prompt is typed.
async fn takes_prompt(
    backend: &dyn TerminalBackend,
    terminal: &TermId,
    program: &AgentProgram,
    message_box: MessageBox,
) -> Result<(), DeliveryResult> {
    let mut seen = false;
    for look in 0..LOOKS {
        if look > 0 {
            tokio::time::sleep(LOOK_SPACING).await;
        }
        match backend.cursor_row(terminal).await {
            Ok(cursor) if message_box.takes_prompt(cursor.as_ref()) => return Ok(()),
            Ok(_) => seen = true,
            Err(error @ (BackendError::UnknownTerminal(_) | BackendError::RemoteTerminal(_))) => {
                return Err(DeliveryResult::Typed(Err(error)))
            }
            // Each failure may have taken seconds.
            Err(_) => break,
        }
    }
    Err(DeliveryResult::NotTaken(if seen {
        message_box_refusal(program)
    } else {
        unseen_refusal(program)
    }))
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
        let program = match &to {
            SendTo::Terminal(terminal) => self.program_in(terminal),
            SendTo::Inbox { .. } => None,
        };
        let (send, abort) = abortable(async move {
            match to {
                SendTo::Terminal(terminal) => {
                    let mut typing = None;
                    if let Some(gate) = gate {
                        if !gate.stored.await {
                            return DeliveryResult::Typed(Err(BackendError::InvalidRequest(
                                "the request couldn't be stored".to_owned(),
                            )));
                        }
                        gate.on_disk.store(true, Ordering::SeqCst);
                        typing = Some(gate.typing);
                    }
                    if let Some((program, message_box)) =
                        program.and_then(|program| Some((program, program.message_box?)))
                    {
                        let taken = takes_prompt(&*backend, &terminal, program, message_box);
                        if let Err(refused) = taken.await {
                            return refused;
                        }
                    }
                    // Last, as requests can be withdrawn during the look.
                    let text = match typing {
                        Some(typing) => typing.begin(text),
                        None => Some(text),
                    };
                    let Some(text) = text else {
                        return DeliveryResult::Typed(Err(BackendError::InvalidRequest(
                            "the request was withdrawn".to_owned(),
                        )));
                    };
                    let text = typed_text(program, text);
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

    /// The known program that reports in `terminal`.
    fn program_in(&self, terminal: &TermId) -> Option<&'static AgentProgram> {
        agent_program(self.terminals.terminal_agent(terminal)?.app.as_deref())
    }

    /// Looks at `terminal` in a while, so that a message held for its program's menu or draft goes
    /// out after it: closing a menu changes no status.
    pub(super) fn look_again(&mut self, terminal: TermId) {
        self.threads.look_later(terminal, async {
            tokio::time::sleep(LOOK_AGAIN).await;
            Look::Due
        });
    }

    /// Goes on looking at a terminal for as long as a message is held for it.
    pub(super) fn looked(&mut self, terminal: TermId, look: Look) {
        if !self.threads.looked(&terminal, look) {
            return;
        }
        if look != Look::Due {
            return self.look_again(terminal);
        }
        let Some((program, message_box)) = self
            .program_in(&terminal)
            .and_then(|program| Some((program, program.message_box?)))
        else {
            return;
        };
        let backend = Arc::clone(self.driver.backend());
        self.threads.look_later(terminal.clone(), async move {
            let taken = takes_prompt(&*backend, &terminal, program, message_box).await;
            Look::Seen {
                taken: taken.is_ok(),
            }
        });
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
            Ok(DeliveryResult::NotTaken(why)) => {
                if let Some(call) = self.prompt_calls.remove(&ticket) {
                    self.prompt_not_taken(call, why);
                }
                // Like a send held for a `blocked` program, but the status won't say when it ends.
                let held = Ok(PromptOutcome::Held(Blocked));
                if let Some(terminal) = self.threads.sending_to(ticket) {
                    self.look_again(terminal);
                }
                self.thread_outcome(ticket, Ok(&held));
                let at = self.append_time();
                self.delivery.outcome(ticket, held, at);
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

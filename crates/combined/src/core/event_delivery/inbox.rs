//! The inbox route's side of delivery: where a send goes, and what each inbox outcome does.
//! Only a delivery that certainly reached nothing is followed by a typed copy.

use combine_protocol::{SubscriptionDelivery, TermId};

use super::{Batch, DeliveryEffect, DeliveryReport, EventDelivery, SendTicket, Slot, Sub};
use crate::core::event_bus::AppendTime;
use crate::core::terminal_list::TerminalList;
use crate::model::{AgentSession, AgentState, AgentStatus, Millis, TermState};
use crate::ports::{BackendResult, InboxOutcome, NoInbox, PromptOutcome};

/// Where a send goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTo {
    /// Typed into the terminal.
    Terminal(TermId),
    /// Handed to the session's inbox. `terminal` is the one the session runs in.
    Inbox {
        session: AgentSession,
        terminal: Option<TermId>,
    },
}

/// What a send came to, by the route it took.
#[derive(Debug)]
pub enum DeliveryResult {
    Typed(BackendResult<PromptOutcome>),
    Inbox(InboxOutcome),
}

/// What a new subscriber is told about its route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeNote {
    /// Events go to the session's inbox.
    Inbox,
    /// The session bypasses permission prompts, so its inbox would hold them: typed.
    Bypass,
    /// The inbox couldn't be confirmed: typed.
    Unproven,
    /// The agent has no inbox to use: typed.
    Typed,
}

impl SubscribeNote {
    /// The route a subscription starts on.
    pub(super) fn route(self) -> SubscriptionDelivery {
        match self {
            SubscribeNote::Inbox => SubscriptionDelivery::Inbox,
            SubscribeNote::Bypass | SubscribeNote::Unproven | SubscribeNote::Typed => {
                SubscriptionDelivery::Prompt
            }
        }
    }
}

/// Whether the terminal runs, and runs the program `session` belongs to.
pub(super) fn runs_program_of<'a>(
    terminals: &'a TerminalList,
    terminal: &TermId,
    session: &AgentSession,
) -> Option<&'a AgentStatus> {
    if matches!(
        terminals.terminal_state(terminal),
        None | Some(TermState::Exited { .. })
    ) {
        return None;
    }
    terminals
        .terminal_agent(terminal)
        .filter(|status| status.app.as_deref() == Some(session.app()))
}

impl EventDelivery {
    /// Takes the outcome of an inbox delivery. A batch the inbox may have received is never
    /// sent again by either route.
    pub fn inbox_outcome(
        &mut self,
        ticket: SendTicket,
        outcome: InboxOutcome,
        terminals: &TerminalList,
        at: AppendTime,
    ) {
        let Some((key, mut sub, batch)) = self.take_batch(ticket) else {
            return;
        };
        let code = match outcome {
            InboxOutcome::Queued { .. } => "queued",
            InboxOutcome::Written => "written",
            InboxOutcome::Unknown => "unknown",
            InboxOutcome::NotDelivered(why) => {
                return match why {
                    // The session is over, or was never the terminal's: the batch goes with
                    // the subscription.
                    NoInbox::Gone | NoInbox::Subagent => {
                        self.report_inbox(&sub, &batch, "gone", None)
                    }
                    NoInbox::OtherSession => {
                        self.report_inbox(&sub, &batch, "not_delivered", Some(why.reason()))
                    }
                    NoInbox::StandaloneWindow
                    | NoInbox::HoldsMessages
                    | NoInbox::Unproven(_)
                    | NoInbox::Unavailable(_) => {
                        if sub.not_delivered != Some(why.reason()) {
                            sub.not_delivered = Some(why.reason());
                            self.report_inbox(&sub, &batch, "not_delivered", Some(why.reason()));
                        }
                        self.fall_back(key, sub, batch, terminals, at)
                    }
                };
            }
        };
        self.report_inbox(&sub, &batch, code, None);
        sub.route = SubscriptionDelivery::Inbox;
        sub.not_delivered = None;
        if code == "unknown" {
            sub.notes.unsure = true;
            sub.next_at = at.now.saturating_add(Millis(self.limits.spacing_ms));
            self.subs.insert(key, sub);
        } else {
            self.delivered(key, sub, batch.from, at);
        }
    }

    fn report_inbox(
        &mut self,
        sub: &Sub,
        batch: &Batch,
        result: &'static str,
        reason: Option<&'static str>,
    ) {
        self.reports.push(DeliveryReport::Delivered {
            space: sub.space.clone(),
            terminal: sub.terminal.clone(),
            events: batch.events,
            dropped: batch.notes.dropped,
            route: SubscriptionDelivery::Inbox,
            reason,
            result,
        });
    }

    /// Types a batch the inbox certainly didn't get, once, in the same slot. While the terminal
    /// is blocked, or no longer runs the session's program, the batch is put back instead.
    fn fall_back(
        &mut self,
        key: String,
        mut sub: Sub,
        mut batch: Batch,
        terminals: &TerminalList,
        at: AppendTime,
    ) {
        let status = sub
            .inbox
            .as_ref()
            .and_then(|session| runs_program_of(terminals, &sub.terminal, session))
            .filter(|status| status.state != AgentState::Blocked)
            .cloned();
        let (Some(status), Some(text)) = (status, batch.inbox_text.take()) else {
            self.requeue(&mut sub, batch);
            self.subs.insert(key, sub);
            return;
        };
        let ticket = self.ticket();
        batch.ticket = ticket;
        batch.status = status;
        batch.changed = false;
        sub.route = SubscriptionDelivery::Prompt;
        self.slots.insert(
            key.clone(),
            Slot {
                ticket,
                owner: Some(sub.id),
                deadline: at.now.saturating_add(Millis(self.limits.send_timeout_ms)),
                cancelled: false,
                prompt: false,
            },
        );
        self.sends_started += 1;
        self.effects.push(DeliveryEffect::Send {
            ticket,
            to: SendTo::Terminal(sub.terminal.clone()),
            text,
        });
        sub.in_flight = Some(batch);
        self.subs.insert(key, sub);
    }
}

//! The inbox route's side of delivery: where a send goes, and what each inbox outcome does.
//! Only a delivery that certainly reached nothing is followed by a typed copy.

use combine_protocol::{SubscriptionDelivery, TermId};

use super::{Batch, DeliveryEffect, EventDelivery, SendTicket, Slot, Sub, SubKey};
use crate::core::event_bus::AppendTime;
use crate::core::terminal_list::TerminalList;
use crate::model::{AgentSession, AgentState, AgentStatus, Millis, TermState};
use crate::ports::{BackendResult, InboxOutcome, NoInbox, PromptOutcome, SessionFacts};

/// Where a send goes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SendTo {
    /// Typed into the terminal.
    Terminal(TermId),
    /// Handed to the session's inbox. `terminal` is the one the session runs in, or is linked
    /// to; nothing is ever typed there for this send.
    Inbox {
        session: AgentSession,
        terminal: Option<TermId>,
    },
}

/// What a send came to, by the route it took.
#[derive(Debug)]
pub enum DeliveryResult {
    Typed(BackendResult<PromptOutcome>),
    /// Nothing was typed: a prompt wouldn't have gone into the program's message box. Holds why,
    /// for the user.
    NotTaken(String),
    Inbox(InboxOutcome),
    /// Nothing was posted: the linked terminal runs `opencode --standalone`. Holds what a check
    /// of the session answered meanwhile, if it did.
    StandaloneWindow(Option<SessionFacts>),
}

/// What a new subscriber is told about its route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubscribeNote {
    /// Events go to the session's inbox.
    Inbox,
    /// Events are queued in the session's inbox by its harness.
    Queued,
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
            SubscribeNote::Inbox | SubscribeNote::Queued => SubscriptionDelivery::Inbox,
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
            InboxOutcome::Queued { title } => {
                if matches!(key, SubKey::Session(_)) {
                    sub.title = title;
                }
                "queued"
            }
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

    /// Takes a send that was held because the linked terminal runs a standalone window. A
    /// session renamed since stops matching that terminal, so its next try goes out.
    pub fn standalone_window(
        &mut self,
        ticket: SendTicket,
        facts: Option<SessionFacts>,
        terminals: &TerminalList,
        at: AppendTime,
    ) {
        let owner = self.slots.iter().find(|(_, slot)| slot.ticket == ticket);
        if let (Some((key, slot)), Some(facts)) = (owner, facts) {
            // A cancelled send's answer is older than what a replacement was told.
            let live = self
                .subs
                .get_mut(key)
                .filter(|sub| slot.owner == Some(sub.id));
            if let Some(sub) = live.filter(|_| !slot.cancelled) {
                sub.title = facts.title;
            }
        }
        let held = InboxOutcome::NotDelivered(NoInbox::StandaloneWindow);
        self.inbox_outcome(ticket, held, terminals, at);
    }

    fn report_inbox(
        &mut self,
        sub: &Sub,
        batch: &Batch,
        result: &'static str,
        reason: Option<&'static str>,
    ) {
        self.reports
            .push(sub.report(batch, SubscriptionDelivery::Inbox, reason, result));
    }

    /// Types a terminal subscription's batch that the inbox certainly didn't get, once, in the
    /// same slot. While the terminal is blocked, or no longer runs the session's program, the
    /// batch is put back instead. A session's batch is put back and tried again later: it is
    /// never typed.
    fn fall_back(
        &mut self,
        key: SubKey,
        mut sub: Sub,
        mut batch: Batch,
        terminals: &TerminalList,
        at: AppendTime,
    ) {
        let SubKey::Terminal(terminal) = &key else {
            self.requeue(&mut sub, batch);
            sub.next_at = at.now.saturating_add(Millis(self.limits.spacing_ms));
            self.subs.insert(key, sub);
            return;
        };
        let terminal = TermId(terminal.clone());
        let status = sub
            .inbox
            .as_ref()
            .and_then(|session| runs_program_of(terminals, &terminal, session))
            .filter(|status| status.state != AgentState::Blocked)
            .cloned();
        let (Some(status), Some(text)) = (status, batch.inbox_text.take()) else {
            self.requeue(&mut sub, batch);
            self.subs.insert(key, sub);
            return;
        };
        let ticket = self.ticket();
        batch.ticket = ticket;
        batch.status = Some(status);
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
            to: SendTo::Terminal(terminal),
            text,
        });
        sub.in_flight = Some(batch);
        self.subs.insert(key, sub);
    }
}

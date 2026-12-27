//! The client's `send_prompt`: one pasted prompt typed into an agent's terminal. Eligibility and
//! the terminal's send slot are event delivery's (`core::event_delivery`); the send runs through
//! the same abortable path as a subscription's, and its outcome returns as `Wake::Delivered`.

use combine_protocol::{
    DaemonMessage, ErrorCode, ErrorMessage, PromptOutcome as WirePromptOutcome, PromptSent,
    RequestId, SendPrompt,
};
use futures::future::Aborted;

use super::{ConnectionId, Server, PROMPT_REQUESTS_MAX};
use crate::core::{
    check_prompt_text, prompt_timeout_message, DeliveryFacts, PromptRefusal, PromptStart,
};
use crate::ports::{BackendError, BackendResult, PromptOutcome};

/// A `send_prompt` whose send is running, answered when it ends.
pub(super) struct PromptCall {
    conn: ConnectionId,
    request: RequestId,
}

impl Server {
    /// Queues an error for a prompt request.
    fn refuse_prompt(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        code: ErrorCode,
        message: String,
    ) {
        let error = ErrorMessage {
            code,
            message,
            request: Some(request),
            attachment: None,
        };
        self.queue_terminal_out(conn, DaemonMessage::Error(error));
    }

    fn answer_prompt(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        outcome: WirePromptOutcome,
    ) {
        let reply = PromptSent { request, outcome };
        self.queue_terminal_out(conn, DaemonMessage::PromptSent(reply));
    }

    /// Starts typing the prompt, or refuses it. A connection may have [`PROMPT_REQUESTS_MAX`]
    /// prompts running at once.
    pub(super) fn send_prompt(&mut self, conn: ConnectionId, message: SendPrompt) {
        let SendPrompt {
            request,
            terminal,
            text,
        } = message;
        let Some(state) = self.conns.get(&conn) else {
            return;
        };
        if state.prompts >= PROMPT_REQUESTS_MAX {
            let why =
                format!("too many prompt requests in flight; the limit is {PROMPT_REQUESTS_MAX}");
            return self.refuse_prompt(conn, request, ErrorCode::InvalidRequest, why);
        }
        if let Err(why) = check_prompt_text(&text, self.delivery.limits().prompt_max_bytes) {
            return self.refuse_prompt(conn, request, ErrorCode::InvalidRequest, why);
        }
        let facts = DeliveryFacts {
            terminals: &self.terminals,
            capabilities: self.driver.backend().capabilities(),
        };
        let at = self.append_time();
        match self.delivery.start_prompt(&terminal, text, facts, at) {
            Err(refusal) => {
                let (code, why) = match refusal {
                    PromptRefusal::UnknownTerminal => (
                        ErrorCode::UnknownTerminal,
                        "the host lists no such terminal".to_owned(),
                    ),
                    PromptRefusal::Exited => (
                        ErrorCode::InvalidRequest,
                        "the terminal has exited".to_owned(),
                    ),
                    PromptRefusal::Unsupported => (
                        ErrorCode::NotSupported,
                        "this host's terminal backend can't type a prompt into a terminal"
                            .to_owned(),
                    ),
                    PromptRefusal::NoAgentStatus => (
                        ErrorCode::NoAgentStatus,
                        "the terminal reports no agent status".to_owned(),
                    ),
                    PromptRefusal::UnverifiedApp(why) => (ErrorCode::NotSupported, why),
                    PromptRefusal::Busy => (
                        ErrorCode::TerminalBusy,
                        "a prompt is already being typed into this terminal; try again shortly"
                            .to_owned(),
                    ),
                };
                self.refuse_prompt(conn, request, code, why);
            }
            Ok(PromptStart::Held) => self.answer_prompt(conn, request, WirePromptOutcome::Held),
            Ok(PromptStart::Started(ticket)) => {
                self.prompt_calls
                    .insert(ticket, PromptCall { conn, request });
                if let Some(state) = self.conns.get_mut(&conn) {
                    state.prompts += 1;
                }
                self.pump_deliveries();
            }
        }
    }

    /// Refuses a prompt that the terminal's program wouldn't have taken; nothing was typed.
    pub(super) fn prompt_not_taken(&mut self, call: PromptCall, why: String) {
        let PromptCall { conn, request } = call;
        if let Some(state) = self.conns.get_mut(&conn) {
            state.prompts = state.prompts.saturating_sub(1);
            self.refuse_prompt(conn, request, ErrorCode::TerminalBusy, why);
        }
    }

    /// Answers the prompt whose send ended. A closed connection leaves the send running and
    /// drops the answer.
    pub(super) fn prompt_outcome(
        &mut self,
        call: PromptCall,
        result: Result<&BackendResult<PromptOutcome>, Aborted>,
    ) {
        let PromptCall { conn, request } = call;
        let Some(state) = self.conns.get_mut(&conn) else {
            return;
        };
        state.prompts = state.prompts.saturating_sub(1);
        let (code, why) = match result {
            Ok(Ok(PromptOutcome::Sent { .. })) => {
                return self.answer_prompt(conn, request, WirePromptOutcome::Sent)
            }
            Ok(Ok(PromptOutcome::Held(_))) => {
                return self.answer_prompt(conn, request, WirePromptOutcome::Held)
            }
            Ok(Ok(PromptOutcome::Unsubmitted)) => {
                return self.answer_prompt(conn, request, WirePromptOutcome::Unsubmitted)
            }
            Ok(Err(BackendError::UnknownTerminal(_))) => (
                ErrorCode::UnknownTerminal,
                "the host lists no such terminal".to_owned(),
            ),
            Ok(Err(BackendError::InvalidRequest(_))) => (
                ErrorCode::InvalidRequest,
                "the terminal has exited".to_owned(),
            ),
            Ok(Err(BackendError::RemoteTerminal(_))) => (
                ErrorCode::RemoteTerminal,
                "the terminal is another machine's".to_owned(),
            ),
            Ok(Err(error)) => (
                ErrorCode::Internal,
                format!("couldn't type the prompt: {error}"),
            ),
            Err(Aborted) => (
                ErrorCode::Internal,
                prompt_timeout_message(self.delivery.limits()),
            ),
        };
        self.refuse_prompt(conn, request, code, why);
    }
}

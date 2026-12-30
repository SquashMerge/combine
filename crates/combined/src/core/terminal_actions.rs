//! End, remove and rename: a client's `end_terminal`, `remove_terminal` and `rename_terminal`. The server reports what it
//! knows; this decides and says what to run. No I/O.

use std::collections::BTreeMap;

use combine_protocol::{
    DaemonMessage, ErrorCode, ErrorMessage, RequestId, TermId, TerminalEnded, TerminalRemoved,
    TerminalRenamed,
};

use crate::core::effects::ConnectionId;
use crate::model::{SpaceId, TermState};
use crate::ports::{BackendError, BackendResult};

/// How many end, remove and rename requests one connection may have waiting for the backend.
pub const MAX_TERMINAL_ACTIONS_IN_FLIGHT: usize = 4;

/// As for a new space's name.
const NAME_MAX_BYTES: usize = 256;

const UNKNOWN_SPACE: &str = "the host lists no such space";
const NOT_WATCHED: &str = "the connection isn't watching that space";
const NOT_LISTED: &str = "the space lists no such terminal";
const STILL_RUNNING: &str = "the terminal is still running; end it first";
const BAD_NAME: &str = "a name has at most 256 bytes and no control characters";
const REMOTE: &str = "the terminal is another machine's";

/// What a client asked for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalAction {
    End,
    Remove,
    /// An empty name takes the terminal's own away.
    Rename(String),
}

/// Names one request's backend call while the caller runs it. It never goes on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct ActionTicket(pub u64);

/// A backend call to run, reported back through [`TerminalActions::apply_result`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ActionEffect {
    Kill {
        ticket: ActionTicket,
        terminal: TermId,
    },
    Remove {
        ticket: ActionTicket,
        terminal: TermId,
    },
    Rename {
        ticket: ActionTicket,
        terminal: TermId,
        name: Option<String>,
    },
}

impl ActionEffect {
    fn ticket(&self) -> ActionTicket {
        match self {
            ActionEffect::Kill { ticket, .. }
            | ActionEffect::Remove { ticket, .. }
            | ActionEffect::Rename { ticket, .. } => *ticket,
        }
    }
}

/// What the daemon knows when the request arrives: whether the host lists the space, whether this
/// connection watches it, and the listed state of the terminal in that space (`None` when the
/// space doesn't list it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActionFacts {
    pub space_listed: bool,
    pub watched: bool,
    pub state: Option<TermState>,
}

struct Pending {
    conn: ConnectionId,
    request: RequestId,
    space: SpaceId,
    terminal: TermId,
    action: TerminalAction,
}

#[derive(Default)]
pub struct TerminalActions {
    next_ticket: u64,
    in_flight: BTreeMap<ConnectionId, usize>,
    tickets: BTreeMap<ActionTicket, Pending>,
    effects: Vec<ActionEffect>,
    replies: Vec<(ConnectionId, DaemonMessage)>,
}

fn error(request: RequestId, code: ErrorCode, message: String) -> DaemonMessage {
    DaemonMessage::Error(ErrorMessage {
        code,
        message,
        request: Some(request),
        attachment: None,
    })
}

impl TerminalActions {
    pub fn new() -> TerminalActions {
        TerminalActions::default()
    }

    /// Decides one request: it is refused, answered at once, or becomes a ticket with a backend
    /// call to run. The checks run in the order the protocol documents.
    pub fn request(
        &mut self,
        conn: ConnectionId,
        request: RequestId,
        space: SpaceId,
        terminal: TermId,
        action: TerminalAction,
        facts: ActionFacts,
    ) {
        if self.in_flight(conn) >= MAX_TERMINAL_ACTIONS_IN_FLIGHT {
            let message = format!(
                "too many end, remove and rename requests in flight; the limit is {MAX_TERMINAL_ACTIONS_IN_FLIGHT}"
            );
            self.refuse(conn, request, ErrorCode::InvalidRequest, message);
            return;
        }
        if !facts.space_listed {
            self.refuse(
                conn,
                request,
                ErrorCode::UnknownSpace,
                UNKNOWN_SPACE.to_owned(),
            );
            return;
        }
        if !facts.watched {
            self.refuse(
                conn,
                request,
                ErrorCode::InvalidRequest,
                NOT_WATCHED.to_owned(),
            );
            return;
        }
        let Some(state) = facts.state else {
            self.refuse(
                conn,
                request,
                ErrorCode::UnknownTerminal,
                NOT_LISTED.to_owned(),
            );
            return;
        };
        let exited = matches!(state, TermState::Exited { .. });
        match &action {
            TerminalAction::End if exited => {
                self.replies.push((
                    conn,
                    DaemonMessage::TerminalEnded(TerminalEnded {
                        request,
                        space: space.0,
                        terminal,
                    }),
                ));
                return;
            }
            TerminalAction::Remove if !exited => {
                self.refuse(
                    conn,
                    request,
                    ErrorCode::StillRunning,
                    STILL_RUNNING.to_owned(),
                );
                return;
            }
            TerminalAction::Rename(name)
                if name.trim().len() > NAME_MAX_BYTES || name.chars().any(char::is_control) =>
            {
                self.refuse(
                    conn,
                    request,
                    ErrorCode::InvalidRequest,
                    BAD_NAME.to_owned(),
                );
                return;
            }
            _ => {}
        }
        let ticket = ActionTicket(self.next_ticket);
        self.next_ticket += 1;
        *self.in_flight.entry(conn).or_insert(0) += 1;
        self.effects.push(match &action {
            TerminalAction::End => ActionEffect::Kill {
                ticket,
                terminal: terminal.clone(),
            },
            TerminalAction::Remove => ActionEffect::Remove {
                ticket,
                terminal: terminal.clone(),
            },
            TerminalAction::Rename(name) => ActionEffect::Rename {
                ticket,
                terminal: terminal.clone(),
                name: Some(name.trim().to_owned()).filter(|name| !name.is_empty()),
            },
        });
        self.tickets.insert(
            ticket,
            Pending {
                conn,
                request,
                space,
                terminal,
                action,
            },
        );
    }

    /// Answers a ticket with what its backend call returned. A ticket nobody waits for any more
    /// does nothing.
    pub fn apply_result(&mut self, ticket: ActionTicket, result: BackendResult<()>) {
        let Some(pending) = self.tickets.remove(&ticket) else {
            return;
        };
        if let Some(count) = self.in_flight.get_mut(&pending.conn) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                self.in_flight.remove(&pending.conn);
            }
        }
        let Pending {
            conn,
            request,
            space,
            terminal,
            action,
        } = pending;
        let reply = match (action, result) {
            (TerminalAction::End, Ok(()) | Err(BackendError::UnknownTerminal(_))) => {
                DaemonMessage::TerminalEnded(TerminalEnded {
                    request,
                    space: space.0,
                    terminal,
                })
            }
            (TerminalAction::Remove, Ok(()) | Err(BackendError::UnknownTerminal(_))) => {
                DaemonMessage::TerminalRemoved(TerminalRemoved {
                    request,
                    space: space.0,
                    terminal,
                })
            }
            (TerminalAction::Rename(_), Ok(())) => {
                DaemonMessage::TerminalRenamed(TerminalRenamed {
                    request,
                    space: space.0,
                    terminal,
                })
            }
            (TerminalAction::Rename(_), Err(BackendError::UnknownTerminal(_))) => {
                error(request, ErrorCode::UnknownTerminal, NOT_LISTED.to_owned())
            }
            (_, Err(BackendError::RemoteTerminal(_))) => {
                error(request, ErrorCode::RemoteTerminal, REMOTE.to_owned())
            }
            (TerminalAction::Remove, Err(BackendError::StillRunning(_))) => {
                error(request, ErrorCode::StillRunning, STILL_RUNNING.to_owned())
            }
            (TerminalAction::End, Err(failure)) => error(
                request,
                ErrorCode::Internal,
                format!("couldn't end the terminal: {failure}"),
            ),
            (TerminalAction::Remove, Err(failure)) => error(
                request,
                ErrorCode::Internal,
                format!("couldn't remove the terminal: {failure}"),
            ),
            (TerminalAction::Rename(_), Err(failure)) => error(
                request,
                ErrorCode::Internal,
                format!("couldn't rename the terminal: {failure}"),
            ),
        };
        self.replies.push((conn, reply));
    }

    /// Forgets the connection's requests: their tickets get no reply, and their calls, if
    /// already started, are left to finish unheard.
    pub fn disconnect(&mut self, conn: ConnectionId) {
        self.in_flight.remove(&conn);
        self.tickets.retain(|_, pending| pending.conn != conn);
    }

    /// The backend calls to start, for live tickets only.
    pub fn take_effects(&mut self) -> Vec<ActionEffect> {
        let mut effects = std::mem::take(&mut self.effects);
        effects.retain(|effect| self.tickets.contains_key(&effect.ticket()));
        effects
    }

    pub fn take_replies(&mut self) -> Vec<(ConnectionId, DaemonMessage)> {
        std::mem::take(&mut self.replies)
    }

    /// How many of the connection's requests are waiting for the backend.
    pub fn in_flight(&self, conn: ConnectionId) -> usize {
        self.in_flight.get(&conn).copied().unwrap_or(0)
    }

    fn refuse(&mut self, conn: ConnectionId, request: RequestId, code: ErrorCode, message: String) {
        self.replies.push((conn, error(request, code, message)));
    }
}

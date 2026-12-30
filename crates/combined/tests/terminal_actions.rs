//! End and remove: the pure state machine behind `end_terminal` and `remove_terminal`.

use combine_protocol::{
    DaemonMessage, ErrorCode, ErrorMessage, RequestId, TermId, TerminalEnded, TerminalRemoved,
    TerminalRenamed,
};
use combined::core::{
    ActionEffect, ActionFacts, ActionTicket, ConnectionId, TerminalAction, TerminalActions,
    MAX_TERMINAL_ACTIONS_IN_FLIGHT,
};
use combined::model::{SpaceId, TermState};
use combined::ports::BackendError;

const CONN: ConnectionId = ConnectionId(1);
const OTHER: ConnectionId = ConnectionId(2);

fn term(text: &str) -> TermId {
    TermId(text.to_string())
}

fn space() -> SpaceId {
    SpaceId("/work/repo".to_string())
}

fn facts(state: Option<TermState>) -> ActionFacts {
    ActionFacts {
        space_listed: true,
        watched: true,
        state,
    }
}

fn running() -> ActionFacts {
    facts(Some(TermState::Running))
}

fn exited() -> ActionFacts {
    facts(Some(TermState::Exited { exit_code: Some(0) }))
}

fn ask(
    actions: &mut TerminalActions,
    conn: ConnectionId,
    request: u64,
    action: TerminalAction,
    facts: ActionFacts,
) {
    actions.request(
        conn,
        RequestId(request),
        space(),
        term("fake:t1"),
        action,
        facts,
    );
}

fn error(request: u64, code: ErrorCode, message: &str) -> DaemonMessage {
    DaemonMessage::Error(ErrorMessage {
        code,
        message: message.to_string(),
        request: Some(RequestId(request)),
        attachment: None,
    })
}

fn ended(request: u64) -> DaemonMessage {
    DaemonMessage::TerminalEnded(TerminalEnded {
        request: RequestId(request),
        space: space().0,
        terminal: term("fake:t1"),
    })
}

fn removed(request: u64) -> DaemonMessage {
    DaemonMessage::TerminalRemoved(TerminalRemoved {
        request: RequestId(request),
        space: space().0,
        terminal: term("fake:t1"),
    })
}

/// The one effect a request took, and its ticket.
fn only_effect(actions: &mut TerminalActions) -> ActionEffect {
    let mut effects = actions.take_effects();
    assert_eq!(effects.len(), 1, "{effects:?}");
    effects.remove(0)
}

fn ticket_of(effect: &ActionEffect) -> ActionTicket {
    match effect {
        ActionEffect::Kill { ticket, .. }
        | ActionEffect::Remove { ticket, .. }
        | ActionEffect::Rename { ticket, .. } => *ticket,
    }
}

#[test]
fn refusals_follow_the_check_order() {
    let cap = format!(
        "too many end, remove and rename requests in flight; the limit is {MAX_TERMINAL_ACTIONS_IN_FLIGHT}"
    );
    let cases: Vec<(&str, TerminalAction, ActionFacts, DaemonMessage)> = vec![
        (
            "an unlisted space beats an unwatched one",
            TerminalAction::End,
            ActionFacts {
                space_listed: false,
                watched: false,
                state: None,
            },
            error(9, ErrorCode::UnknownSpace, "the host lists no such space"),
        ),
        (
            "a listed space the connection doesn't watch",
            TerminalAction::Remove,
            ActionFacts {
                space_listed: true,
                watched: false,
                state: Some(TermState::Exited { exit_code: None }),
            },
            error(
                9,
                ErrorCode::InvalidRequest,
                "the connection isn't watching that space",
            ),
        ),
        (
            "a terminal the space doesn't list",
            TerminalAction::End,
            facts(None),
            error(
                9,
                ErrorCode::UnknownTerminal,
                "the space lists no such terminal",
            ),
        ),
        (
            "a remove of a running terminal",
            TerminalAction::Remove,
            running(),
            error(
                9,
                ErrorCode::StillRunning,
                "the terminal is still running; end it first",
            ),
        ),
    ];
    for (name, action, facts, reply) in cases {
        let mut actions = TerminalActions::new();
        ask(&mut actions, CONN, 9, action, facts);
        assert_eq!(actions.take_replies(), vec![(CONN, reply)], "{name}");
        assert!(actions.take_effects().is_empty(), "{name}");
        assert_eq!(actions.in_flight(CONN), 0, "{name}");
    }

    let mut actions = TerminalActions::new();
    for request in 0..MAX_TERMINAL_ACTIONS_IN_FLIGHT as u64 {
        ask(&mut actions, CONN, request, TerminalAction::End, running());
    }
    assert_eq!(actions.take_effects().len(), MAX_TERMINAL_ACTIONS_IN_FLIGHT);
    ask(
        &mut actions,
        CONN,
        9,
        TerminalAction::End,
        ActionFacts {
            space_listed: false,
            watched: false,
            state: None,
        },
    );
    assert_eq!(
        actions.take_replies(),
        vec![(CONN, error(9, ErrorCode::InvalidRequest, &cap))],
        "the cap is checked before anything else"
    );
    assert!(actions.take_effects().is_empty());
    assert_eq!(actions.in_flight(OTHER), 0);
}

#[test]
fn end_of_a_running_terminal_asks_the_backend_to_kill_it() {
    let mut actions = TerminalActions::new();
    ask(&mut actions, CONN, 17, TerminalAction::End, running());
    assert!(actions.take_replies().is_empty());
    assert_eq!(actions.in_flight(CONN), 1);
    let effect = only_effect(&mut actions);
    assert_eq!(
        effect,
        ActionEffect::Kill {
            ticket: ticket_of(&effect),
            terminal: term("fake:t1"),
        }
    );
    actions.apply_result(ticket_of(&effect), Ok(()));
    assert_eq!(actions.take_replies(), vec![(CONN, ended(17))]);
    assert_eq!(actions.in_flight(CONN), 0);
}

#[test]
fn end_of_an_exited_terminal_answers_at_once_without_the_backend() {
    let mut actions = TerminalActions::new();
    ask(&mut actions, CONN, 17, TerminalAction::End, exited());
    assert_eq!(actions.take_replies(), vec![(CONN, ended(17))]);
    assert!(actions.take_effects().is_empty());
    assert_eq!(actions.in_flight(CONN), 0);
}

#[test]
fn remove_of_an_exited_terminal_asks_the_backend_and_answers_removed() {
    let mut actions = TerminalActions::new();
    ask(&mut actions, CONN, 18, TerminalAction::Remove, exited());
    assert!(actions.take_replies().is_empty());
    let effect = only_effect(&mut actions);
    assert_eq!(
        effect,
        ActionEffect::Remove {
            ticket: ticket_of(&effect),
            terminal: term("fake:t1"),
        }
    );
    actions.apply_result(ticket_of(&effect), Ok(()));
    assert_eq!(actions.take_replies(), vec![(CONN, removed(18))]);
}

#[test]
fn remove_of_a_running_terminal_is_still_running_without_the_backend() {
    let mut actions = TerminalActions::new();
    ask(&mut actions, CONN, 18, TerminalAction::Remove, running());
    assert_eq!(
        actions.take_replies(),
        vec![(
            CONN,
            error(
                18,
                ErrorCode::StillRunning,
                "the terminal is still running; end it first"
            )
        )]
    );
    assert!(actions.take_effects().is_empty());
}

#[test]
fn backend_answers_map_to_replies() {
    let id = term("fake:t1");
    let remote = error(
        5,
        ErrorCode::RemoteTerminal,
        "the terminal is another machine's",
    );
    let end_cases: Vec<(BackendError, DaemonMessage)> = vec![
        (BackendError::UnknownTerminal(id.clone()), ended(5)),
        (BackendError::RemoteTerminal(id.clone()), remote.clone()),
        (
            BackendError::Failed("boom".to_string()),
            error(
                5,
                ErrorCode::Internal,
                "couldn't end the terminal: backend failure: boom",
            ),
        ),
        (
            BackendError::Closed,
            error(
                5,
                ErrorCode::Internal,
                "couldn't end the terminal: the attachment has closed",
            ),
        ),
    ];
    for (failure, reply) in end_cases {
        let mut actions = TerminalActions::new();
        ask(&mut actions, CONN, 5, TerminalAction::End, running());
        let ticket = ticket_of(&only_effect(&mut actions));
        actions.apply_result(ticket, Err(failure.clone()));
        assert_eq!(actions.take_replies(), vec![(CONN, reply)], "end {failure}");
        assert_eq!(actions.in_flight(CONN), 0);
    }
    let remove_cases: Vec<(BackendError, DaemonMessage)> = vec![
        (BackendError::UnknownTerminal(id.clone()), removed(5)),
        (
            BackendError::StillRunning(id.clone()),
            error(
                5,
                ErrorCode::StillRunning,
                "the terminal is still running; end it first",
            ),
        ),
        (BackendError::RemoteTerminal(id.clone()), remote),
        (
            BackendError::Failed("boom".to_string()),
            error(
                5,
                ErrorCode::Internal,
                "couldn't remove the terminal: backend failure: boom",
            ),
        ),
    ];
    for (failure, reply) in remove_cases {
        let mut actions = TerminalActions::new();
        ask(&mut actions, CONN, 5, TerminalAction::Remove, exited());
        let ticket = ticket_of(&only_effect(&mut actions));
        actions.apply_result(ticket, Err(failure.clone()));
        assert_eq!(
            actions.take_replies(),
            vec![(CONN, reply)],
            "remove {failure}"
        );
    }
    let mut actions = TerminalActions::new();
    actions.apply_result(ActionTicket(99), Ok(()));
    assert!(actions.take_replies().is_empty());
}

#[test]
fn a_disconnect_forgets_its_requests() {
    let mut actions = TerminalActions::new();
    ask(&mut actions, CONN, 1, TerminalAction::End, running());
    ask(&mut actions, OTHER, 2, TerminalAction::End, running());
    let ticket = ticket_of(&actions.take_effects()[0]);
    ask(&mut actions, CONN, 3, TerminalAction::End, running());
    actions.disconnect(CONN);
    assert_eq!(actions.in_flight(CONN), 0);
    assert_eq!(actions.in_flight(OTHER), 1);
    actions.apply_result(ticket, Ok(()));
    assert!(actions.take_replies().is_empty());
    assert!(
        actions.take_effects().is_empty(),
        "the effect of a forgotten ticket is dropped"
    );
}

#[test]
fn immediate_answers_take_no_slot_and_answered_tickets_free_one() {
    let mut actions = TerminalActions::new();
    for request in 0..10 {
        ask(&mut actions, CONN, request, TerminalAction::End, exited());
    }
    assert_eq!(actions.in_flight(CONN), 0);
    assert_eq!(actions.take_replies().len(), 10);
    for request in 0..MAX_TERMINAL_ACTIONS_IN_FLIGHT as u64 {
        ask(&mut actions, CONN, request, TerminalAction::End, running());
    }
    let effects = actions.take_effects();
    assert_eq!(effects.len(), MAX_TERMINAL_ACTIONS_IN_FLIGHT);
    assert_eq!(actions.in_flight(CONN), MAX_TERMINAL_ACTIONS_IN_FLIGHT);
    actions.apply_result(ticket_of(&effects[0]), Ok(()));
    assert_eq!(actions.in_flight(CONN), MAX_TERMINAL_ACTIONS_IN_FLIGHT - 1);
    actions.take_replies();
    ask(&mut actions, CONN, 50, TerminalAction::End, running());
    assert_eq!(actions.take_effects().len(), 1);
    assert!(actions.take_replies().is_empty());
}

#[test]
fn a_rename_is_trimmed_and_an_empty_one_takes_the_name_away() {
    for (asked, name) in [("  Build ", Some("Build")), (" ", None), ("", None)] {
        for state in [TermState::Running, TermState::Exited { exit_code: None }] {
            let mut actions = TerminalActions::new();
            ask(
                &mut actions,
                CONN,
                4,
                TerminalAction::Rename(asked.to_owned()),
                facts(Some(state)),
            );
            let effect = only_effect(&mut actions);
            assert_eq!(
                effect,
                ActionEffect::Rename {
                    ticket: ticket_of(&effect),
                    terminal: term("fake:t1"),
                    name: name.map(str::to_owned),
                }
            );
            actions.apply_result(ticket_of(&effect), Ok(()));
            assert_eq!(
                actions.take_replies(),
                vec![(
                    CONN,
                    DaemonMessage::TerminalRenamed(TerminalRenamed {
                        request: RequestId(4),
                        space: space().0,
                        terminal: term("fake:t1"),
                    })
                )]
            );
        }
    }
}

#[test]
fn a_name_that_cannot_be_kept_is_refused_and_a_terminal_that_went_is_unknown() {
    let mut actions = TerminalActions::new();
    for name in ["x".repeat(257), "a\nb".to_owned()] {
        ask(
            &mut actions,
            CONN,
            5,
            TerminalAction::Rename(name),
            facts(Some(TermState::Running)),
        );
    }
    assert!(actions.take_effects().is_empty());
    let refusal = error(
        5,
        ErrorCode::InvalidRequest,
        "a name has at most 256 bytes and no control characters",
    );
    assert_eq!(
        actions.take_replies(),
        vec![(CONN, refusal.clone()), (CONN, refusal)]
    );

    ask(
        &mut actions,
        CONN,
        6,
        TerminalAction::Rename("x".repeat(256)),
        facts(Some(TermState::Running)),
    );
    let ticket = ticket_of(&only_effect(&mut actions));
    actions.apply_result(ticket, Err(BackendError::UnknownTerminal(term("fake:t1"))));
    assert_eq!(
        actions.take_replies(),
        vec![(
            CONN,
            error(
                6,
                ErrorCode::UnknownTerminal,
                "the space lists no such terminal"
            )
        )]
    );
}

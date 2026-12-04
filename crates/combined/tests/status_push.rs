#![cfg(feature = "test-support")]
//! Agent status in the terminal list: what counts as a status-only change, when its push is
//! due, and what the list keeps of the program's text.

mod common;

use std::time::Duration;

use combine_protocol::{AgentState as WireState, TermId, TerminalState};
use combined::core::{status_push, ListChange, StatusPush, TerminalList, STATUS_PUSH_INTERVAL};
use combined::model::{
    json_len, AgentState, AgentStatus, Millis, TermEvent, TermInfo, TermState, APP_MAX_BYTES,
    MSG_MAX_BYTES, STATUS_TITLE_MAX_BYTES, TERMINAL_TITLE_MAX_BYTES, WORD_MAX_BYTES,
};
use common::{fake_backend_info, FakeGitProbe};

fn info(term: &str) -> TermInfo {
    TermInfo {
        id: TermId(term.to_string()),
        cwd: "/work/repo".to_string(),
        argv: vec!["sh".to_string()],
        state: TermState::Running,
        labels: Default::default(),
        cols: 80,
        rows: 24,
        title: None,
        agent: None,
        foreground_cwd: None,
        group: None,
    }
}

fn working(progress: u8) -> AgentStatus {
    AgentStatus {
        progress: Some(progress),
        ..AgentStatus::new(AgentState::Working)
    }
}

fn list_of(infos: &[TermInfo]) -> TerminalList {
    let mut list = TerminalList::new(
        Box::new(FakeGitProbe::default().with_repository("/work/repo")),
        fake_backend_info(),
    );
    list.apply_list(infos);
    assert_eq!(list.take_change(), ListChange::Terminals);
    list
}

fn change_of(list: &mut TerminalList, event: TermEvent) -> ListChange {
    list.apply_event(&event);
    list.take_change()
}

#[test]
fn a_change_to_agent_or_title_alone_is_status_only() {
    let mut list = list_of(&[info("fake:a")]);
    let with_agent = TermInfo {
        agent: Some(working(10)),
        ..info("fake:a")
    };
    assert_eq!(
        change_of(&mut list, TermEvent::Changed(with_agent.clone())),
        ListChange::StatusOnly
    );
    let with_title = TermInfo {
        title: Some("claude".to_string()),
        ..with_agent.clone()
    };
    assert_eq!(
        change_of(&mut list, TermEvent::Changed(with_title.clone())),
        ListChange::StatusOnly
    );
    assert_eq!(
        change_of(&mut list, TermEvent::Changed(with_title)),
        ListChange::StatusOnly,
        "an identical change counts as status-only"
    );
    assert_eq!(list.take_change(), ListChange::None);
    let snapshot = list.snapshot(None);
    assert_eq!(snapshot.terminals[0].title.as_deref(), Some("claude"));
    assert_eq!(
        snapshot.terminals[0].agent.as_ref().unwrap().progress,
        Some(10)
    );
}

#[test]
fn any_other_change_is_a_terminals_change_and_wins() {
    let mut list = list_of(&[info("fake:a")]);
    for other in [
        TermInfo {
            cwd: "/work/repo/src".to_string(),
            ..info("fake:a")
        },
        TermInfo {
            cols: 100,
            ..info("fake:a")
        },
        TermInfo {
            argv: vec!["zsh".to_string()],
            ..info("fake:a")
        },
        TermInfo {
            labels: [("slot".to_string(), "a".to_string())].into(),
            ..info("fake:a")
        },
    ] {
        let mut reset = list_of(&[info("fake:a")]);
        assert_eq!(
            change_of(&mut reset, TermEvent::Changed(other)),
            ListChange::Terminals
        );
    }
    assert_eq!(
        change_of(&mut list, TermEvent::Created(info("fake:b"))),
        ListChange::Terminals
    );
    assert_eq!(
        change_of(&mut list, TermEvent::Changed(info("fake:unknown"))),
        ListChange::Terminals,
        "a change to a terminal the list lacks adds it"
    );
    assert_eq!(
        change_of(
            &mut list,
            TermEvent::Exited {
                id: TermId("fake:a".to_string()),
                exit_code: Some(0)
            }
        ),
        ListChange::Terminals
    );
    assert_eq!(
        change_of(
            &mut list,
            TermEvent::Lost {
                id: TermId("fake:b".to_string())
            }
        ),
        ListChange::Terminals
    );
    assert_eq!(
        change_of(
            &mut list,
            TermEvent::Restarted {
                id: TermId("fake:a".to_string())
            }
        ),
        ListChange::None
    );

    // A status-only change and another one before the list is read: the larger wins.
    let mut list = list_of(&[info("fake:a")]);
    list.apply_event(&TermEvent::Changed(TermInfo {
        agent: Some(working(1)),
        ..info("fake:a")
    }));
    list.apply_event(&TermEvent::Changed(TermInfo {
        cwd: "/elsewhere".to_string(),
        agent: Some(working(1)),
        ..info("fake:a")
    }));
    list.apply_event(&TermEvent::Changed(TermInfo {
        cwd: "/elsewhere".to_string(),
        agent: Some(working(2)),
        ..info("fake:a")
    }));
    assert_eq!(list.take_change(), ListChange::Terminals);
    assert!(!list.take_changed());
}

#[test]
fn status_push_is_due_250_ms_after_the_last_terminals_message() {
    assert_eq!(STATUS_PUSH_INTERVAL, Duration::from_millis(250));
    let interval = STATUS_PUSH_INTERVAL;
    assert_eq!(status_push(None, interval, Millis(0)), StatusPush::Now);
    assert_eq!(
        status_push(Some(Millis(1_000)), interval, Millis(1_000)),
        StatusPush::At(Millis(1_250))
    );
    assert_eq!(
        status_push(Some(Millis(1_000)), interval, Millis(1_249)),
        StatusPush::At(Millis(1_250))
    );
    assert_eq!(
        status_push(Some(Millis(1_000)), interval, Millis(1_250)),
        StatusPush::Now
    );
    assert_eq!(
        status_push(Some(Millis(1_000)), interval, Millis(9_000)),
        StatusPush::Now
    );
    assert_eq!(
        status_push(Some(Millis(1_000)), Duration::from_secs(2), Millis(2_000)),
        StatusPush::At(Millis(3_000))
    );
    assert_eq!(
        status_push(Some(Millis(u64::MAX)), interval, Millis(0)),
        StatusPush::At(Millis(u64::MAX))
    );
}

#[test]
fn listed_text_is_cut_to_its_caps() {
    let control = "\u{1}".repeat(2048);
    let mut list = list_of(&[]);
    list.apply_event(&TermEvent::Created(TermInfo {
        title: Some(control.clone()),
        agent: Some(AgentStatus {
            word: Some(control.clone()),
            msg: Some(control.clone()),
            title: Some(control.clone()),
            app: Some(control.clone()),
            ..AgentStatus::new(AgentState::Unknown)
        }),
        ..info("fake:a")
    }));
    let snapshot = list.snapshot(None);
    let listed = &snapshot.terminals[0];
    let agent = listed.agent.as_ref().unwrap();
    let len = |text: &Option<String>| json_len(text.as_deref().unwrap());
    assert_eq!(
        len(&listed.title),
        TERMINAL_TITLE_MAX_BYTES - TERMINAL_TITLE_MAX_BYTES % 6
    );
    assert_eq!(len(&agent.word), WORD_MAX_BYTES - WORD_MAX_BYTES % 6);
    assert_eq!(len(&agent.msg), MSG_MAX_BYTES - MSG_MAX_BYTES % 6);
    assert_eq!(
        len(&agent.title),
        STATUS_TITLE_MAX_BYTES - STATUS_TITLE_MAX_BYTES % 6
    );
    assert_eq!(len(&agent.app), APP_MAX_BYTES - APP_MAX_BYTES % 6);

    let mut list = list_of(&[]);
    list.apply_list(&[TermInfo {
        title: Some("x".repeat(1000)),
        ..info("fake:b")
    }]);
    let snapshot = list.snapshot(None);
    assert_eq!(snapshot.terminals[0].title.as_deref().unwrap().len(), 256);
}

#[test]
fn exited_terminals_and_backends_without_agent_state_list_no_agent() {
    let agent = Some(AgentStatus::new(AgentState::Blocked));
    let mut list = list_of(&[TermInfo {
        agent: agent.clone(),
        ..info("fake:a")
    }]);
    assert_eq!(
        list.snapshot(None).terminals[0]
            .agent
            .as_ref()
            .map(|a| a.state),
        Some(WireState::Blocked)
    );
    list.apply_event(&TermEvent::Exited {
        id: TermId("fake:a".to_string()),
        exit_code: Some(1),
    });
    let exited = &list.snapshot(None).terminals[0];
    assert_eq!(exited.state, TerminalState::Exited);
    assert!(exited.agent.is_none());

    let mut list = list_of(&[TermInfo {
        state: TermState::Exited { exit_code: None },
        agent: agent.clone(),
        ..info("fake:b")
    }]);
    assert!(list.snapshot(None).terminals[0].agent.is_none());
    list.apply_event(&TermEvent::Changed(TermInfo {
        state: TermState::Exited { exit_code: None },
        agent: agent.clone(),
        ..info("fake:b")
    }));
    assert!(list.snapshot(None).terminals[0].agent.is_none());

    let mut list = list_of(&[TermInfo {
        agent: agent.clone(),
        ..info("fake:c")
    }]);
    list.set_agent_state(false);
    assert!(list.snapshot(None).terminals[0].agent.is_none());
    list.apply_event(&TermEvent::Changed(TermInfo {
        agent: agent.clone(),
        title: Some("kept".to_string()),
        ..info("fake:c")
    }));
    list.apply_event(&TermEvent::Created(TermInfo {
        agent,
        ..info("fake:d")
    }));
    list.apply_list(&[TermInfo {
        agent: Some(AgentStatus::new(AgentState::Done)),
        ..info("fake:e")
    }]);
    let snapshot = list.snapshot(None);
    assert!(snapshot.terminals.iter().all(|t| t.agent.is_none()));
}

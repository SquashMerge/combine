//! The dock badge: how many blocked agents there are, and when to show a new count.
//!
//! Pure logic. The Tauri call that sets the badge is in `commands/hosts.rs`.

use combine_protocol::AgentState;

use super::model::{ConnectionState, HostsSnapshot};

/// The shortest time between two sets of the badge (a starting value).
pub const DOCK_INTERVAL_MS: u64 = 250;

/// Blocked agents of any kind over every space of every host that is connected and has sent its
/// terminal list on this connection. A host that dropped keeps its spaces, so it is left out.
pub fn blocked_count(snapshot: &HostsSnapshot) -> u32 {
    let blocked = snapshot
        .hosts
        .iter()
        .filter(|host| host.spaces_live && host.connection == ConnectionState::Connected)
        .flat_map(|host| &host.spaces)
        .flat_map(|space| &space.terminals)
        .filter(|terminal| {
            terminal
                .agent
                .as_ref()
                .is_some_and(|agent| agent.state == AgentState::Blocked)
        })
        .count();
    u32::try_from(blocked).unwrap_or(u32::MAX)
}

/// What the dock thread does next.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DockStep {
    /// Set the badge: `None` removes it.
    Set(Option<i64>),
    /// Look again at this time, in the caller's milliseconds.
    WaitUntil(u64),
    /// The badge already shows the wanted count.
    Idle,
}

/// A trailing limiter: the badge changes at most once per [`DOCK_INTERVAL_MS`], and always ends
/// on the latest count.
#[derive(Debug, Default)]
pub struct DockBadge {
    shown: u32,
    wanted: u32,
    last_set_ms: Option<u64>,
}

impl DockBadge {
    /// Records the latest count.
    pub fn want(&mut self, count: u32) {
        self.wanted = count;
    }

    /// Decides what to do at `now_ms`, a clock that only moves forward.
    pub fn step(&mut self, now_ms: u64) -> DockStep {
        if self.wanted == self.shown {
            return DockStep::Idle;
        }
        if let Some(last) = self.last_set_ms {
            let due = last.saturating_add(DOCK_INTERVAL_MS);
            if now_ms < due {
                return DockStep::WaitUntil(due);
            }
        }
        self.shown = self.wanted;
        self.last_set_ms = Some(now_ms);
        DockStep::Set((self.shown > 0).then_some(i64::from(self.shown)))
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::{AgentKind, AgentState, TermId};

    use super::super::model::{
        AgentView, BackendView, ConfigStatus, DecimalU64, HostView, SpaceKey, SpaceView,
        TerminalState, TerminalSummary,
    };
    use super::super::testing::{host_id, HOST_A, HOST_B};
    use super::*;

    fn agent(state: AgentState) -> AgentView {
        AgentView {
            state,
            word: None,
            kind: Some(AgentKind::Question),
            progress: None,
            msg: None,
            turn: DecimalU64(1),
        }
    }

    fn terminal(id: &str, agent: Option<AgentView>) -> TerminalSummary {
        TerminalSummary {
            id: TermId(id.to_string()),
            name: id.to_string(),
            command: id.to_string(),
            state: TerminalState::Running,
            agent,
        }
    }

    fn host(
        name: &str,
        id: &str,
        connection: ConnectionState,
        spaces_live: bool,
        states: &[Option<AgentState>],
    ) -> HostView {
        let terminals = states
            .iter()
            .enumerate()
            .map(|(i, state)| terminal(&format!("t{i}"), state.map(agent)))
            .collect();
        HostView {
            name: name.to_string(),
            host_id: Some(host_id(id)),
            connection,
            spaces: vec![SpaceView {
                key: SpaceKey {
                    host_id: host_id(id),
                    path: "/work".to_string(),
                },
                terminals,
            }],
            spaces_live,
            connection_number: DecimalU64(1),
            backend: Some(BackendView {
                id: "herdr-core".to_string(),
                instance: None,
            }),
        }
    }

    fn snapshot(hosts: Vec<HostView>) -> HostsSnapshot {
        HostsSnapshot {
            revision: DecimalU64(1),
            config: ConfigStatus {
                path: "hosts.json".to_string(),
                error: None,
            },
            hosts,
        }
    }

    const B: Option<AgentState> = Some(AgentState::Blocked);

    #[test]
    fn blocked_terminals_across_two_hosts_are_counted() {
        let snapshot = snapshot(vec![
            host("a", HOST_A, ConnectionState::Connected, true, &[B, None, B]),
            host("b", HOST_B, ConnectionState::Connected, true, &[B]),
        ]);
        assert_eq!(blocked_count(&snapshot), 3);
    }

    #[test]
    fn done_error_and_other_states_dont_count() {
        let states = [
            Some(AgentState::Done),
            Some(AgentState::Error),
            Some(AgentState::Working),
            Some(AgentState::Idle),
            Some(AgentState::Unknown),
            None,
        ];
        let snapshot = snapshot(vec![host(
            "a",
            HOST_A,
            ConnectionState::Connected,
            true,
            &states,
        )]);
        assert_eq!(blocked_count(&snapshot), 0);
    }

    #[test]
    fn a_disconnected_or_unlisted_host_drops_out() {
        let dropped = ConnectionState::Dropped {
            reason: "connection closed".to_string(),
            detail: None,
            retry_in_ms: 1000,
        };
        let snapshot = snapshot(vec![
            host("a", HOST_A, dropped, true, &[B]),
            host("b", HOST_B, ConnectionState::Connected, false, &[B]),
        ]);
        assert_eq!(blocked_count(&snapshot), 0);
    }

    #[test]
    fn zero_removes_the_badge() {
        let mut badge = DockBadge::default();
        badge.want(2);
        assert_eq!(badge.step(0), DockStep::Set(Some(2)));
        badge.want(0);
        assert_eq!(badge.step(250), DockStep::Set(None));
        assert_eq!(badge.step(251), DockStep::Idle);
    }

    #[test]
    fn updates_at_most_once_per_250_ms_and_end_on_the_latest() {
        let mut badge = DockBadge::default();
        badge.want(1);
        assert_eq!(badge.step(1_000), DockStep::Set(Some(1)));
        badge.want(2);
        assert_eq!(badge.step(1_100), DockStep::WaitUntil(1_250));
        badge.want(5);
        assert_eq!(badge.step(1_249), DockStep::WaitUntil(1_250));
        assert_eq!(badge.step(1_250), DockStep::Set(Some(5)));
        badge.want(5);
        assert_eq!(badge.step(1_251), DockStep::Idle);
        badge.want(6);
        assert_eq!(badge.step(1_300), DockStep::WaitUntil(1_500));
    }

    #[test]
    fn a_first_count_of_zero_sets_nothing() {
        let mut badge = DockBadge::default();
        badge.want(0);
        assert_eq!(badge.step(0), DockStep::Idle);
    }
}

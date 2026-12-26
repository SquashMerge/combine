//! The dock badge: how many blocked agents there are and how many tracker items wait for the user,
//! and when to show a new count.
//!
//! No Tauri here: the call that sets the badge is passed in from `commands/hosts.rs`.

use std::sync::mpsc::{self, RecvTimeoutError};
use std::time::{Duration, Instant};

use combine_protocol::{AgentState, ItemStatus};

use super::model::{ConnectionState, HostView, HostsSnapshot};

/// The shortest time between two sets of the badge (a starting value).
pub const DOCK_INTERVAL_MS: u64 = 250;

/// The hosts whose state is current: connected, with a terminal list of this connection.
fn live_hosts(snapshot: &HostsSnapshot) -> impl Iterator<Item = &HostView> {
    let live = |host: &&HostView| host.spaces_live && host.connection == ConnectionState::Connected;
    snapshot.hosts.iter().filter(live)
}

/// What the badge shows: what needs the user. Blocked agents, tracker items that wait for them
/// and questions agents asked about a panel, each a thing of its own.
pub fn badge_count(snapshot: &HostsSnapshot) -> u32 {
    blocked_count(snapshot)
        .saturating_add(waiting_count(snapshot))
        .saturating_add(question_count(snapshot))
}

/// Tracker items that wait for the user, over the same hosts as [`blocked_count`].
fn waiting_count(snapshot: &HostsSnapshot) -> u32 {
    let waiting = live_hosts(snapshot)
        .flat_map(|host| &host.tracker)
        .filter(|item| item.status == ItemStatus::WaitingOnOperator)
        .count();
    u32::try_from(waiting).unwrap_or(u32::MAX)
}

fn question_count(snapshot: &HostsSnapshot) -> u32 {
    let waiting = live_hosts(snapshot).fold(0u64, |count, host| {
        count.saturating_add(host.questions_total)
    });
    u32::try_from(waiting).unwrap_or(u32::MAX)
}

/// Blocked agents of any kind over every space of every host that is connected and has sent its
/// terminal list on this connection. A host that dropped keeps its spaces, so it is left out.
pub fn blocked_count(snapshot: &HostsSnapshot) -> u32 {
    let blocked = live_hosts(snapshot)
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

/// The dock thread: takes counts from `counts` and calls `set` at most once per
/// [`DOCK_INTERVAL_MS`], always ending on the latest count. `set` returns `false` when the badge
/// can no longer be set (the app's main thread is gone); the loop then stops. It also stops when
/// every sender is dropped.
pub fn run_dock(counts: &mpsc::Receiver<u32>, mut set: impl FnMut(Option<i64>) -> bool) {
    let start = Instant::now();
    let now_ms = || u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let mut badge = DockBadge::default();
    let mut wait_until: Option<u64> = None;
    loop {
        let received = match wait_until {
            None => counts.recv().map_err(|_| RecvTimeoutError::Disconnected),
            Some(at) => counts.recv_timeout(Duration::from_millis(at.saturating_sub(now_ms()))),
        };
        match received {
            Ok(count) => badge.want(count),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
        while let Ok(count) = counts.try_recv() {
            badge.want(count);
        }
        wait_until = match badge.step(now_ms()) {
            DockStep::Set(count) => {
                if !set(count) {
                    return;
                }
                None
            }
            DockStep::WaitUntil(at) => Some(at),
            DockStep::Idle => None,
        };
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::{AgentKind, AgentState, TermId};

    use super::super::model::{
        AgentView, BackendView, ConfigStatus, DecimalU64, HostView, SpaceKey, SpaceView,
        TerminalState, TerminalSummary, TrackerItemView,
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
            app: None,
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
            subscribed: None,
            prompt_refusal: None,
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
                name: "work".to_string(),
                sessions: Vec::new(),
            }],
            spaces_live,
            connection_number: DecimalU64(1),
            backend: Some(BackendView {
                id: "herdr-core".to_string(),
                instance: None,
            }),
            tracker: Vec::new(),
            tracker_unsent: false,
            questions: Vec::new(),
            questions_total: 0,
        }
    }

    fn item(status: ItemStatus) -> TrackerItemView {
        TrackerItemView {
            id: DecimalU64(1),
            space: "/work".to_string(),
            title: "Review it".to_string(),
            status,
            detail: None,
            links: Vec::new(),
            owner: None,
            written_ms: 1,
            checked_ms: 1,
            status_ms: 1,
            done_by: None,
            start: None,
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
    fn what_waits_counts() {
        use ItemStatus::{Blocked, Done, InProgress, Todo, WaitingOnOperator};
        let with_items = |mut host: HostView, statuses: &[ItemStatus]| {
            host.tracker = statuses.iter().copied().map(item).collect();
            host
        };
        let every = [
            Todo,
            InProgress,
            WaitingOnOperator,
            Blocked,
            Done,
            WaitingOnOperator,
        ];
        let connected = ConnectionState::Connected;
        let connecting = ConnectionState::Connecting;
        let snapshot = snapshot(vec![
            with_items(host("a", HOST_A, connected.clone(), true, &[B]), &every),
            with_items(host("b", HOST_B, connecting, true, &[B]), &every),
            with_items(host("c", HOST_B, connected.clone(), false, &[B]), &every),
            with_items(
                host("d", HOST_B, connected, true, &[]),
                &[WaitingOnOperator],
            ),
        ]);
        assert_eq!(waiting_count(&snapshot), 3);
        assert_eq!(blocked_count(&snapshot), 1, "an item is no blocked agent");
        assert_eq!(badge_count(&snapshot), 4);
    }

    #[test]
    fn questions_count_on_connected_hosts_beside_a_blocked_agent() {
        let asked = |mut host: HostView, total| {
            host.questions_total = total;
            host
        };
        let connected = ConnectionState::Connected;
        let snapshot = snapshot(vec![
            // The agent that asked is blocked too: that is another thing to do.
            asked(host("a", HOST_A, connected.clone(), true, &[B]), 1),
            asked(host("b", HOST_B, ConnectionState::Connecting, true, &[]), 5),
            asked(host("c", HOST_B, connected, false, &[]), 7),
        ]);
        assert_eq!(badge_count(&snapshot), 2);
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

    /// Each set the loop made, with the time it happened.
    type Calls = std::sync::Arc<std::sync::Mutex<Vec<(Instant, Option<i64>)>>>;

    /// Runs the dock loop on its own thread, recording each set with the time it happened.
    fn spawn_dock(answer: bool) -> (mpsc::Sender<u32>, std::thread::JoinHandle<()>, Calls) {
        let (tx, rx) = mpsc::channel();
        let calls = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = std::sync::Arc::clone(&calls);
        let handle = std::thread::spawn(move || {
            run_dock(&rx, |count| {
                seen.lock().expect("calls").push((Instant::now(), count));
                answer
            });
        });
        (tx, handle, calls)
    }

    #[test]
    fn the_loop_sets_at_once_then_ends_on_the_latest_after_the_interval() {
        let (tx, handle, calls) = spawn_dock(true);
        tx.send(1).expect("send");
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.lock().expect("calls").is_empty() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        tx.send(2).expect("send");
        tx.send(3).expect("send");
        wait_for_calls(&calls, 2);
        drop(tx);
        handle
            .join()
            .expect("the loop ends when the sender is dropped");
        let calls = calls.lock().expect("calls");
        let counts: Vec<Option<i64>> = calls.iter().map(|(_, count)| *count).collect();
        assert_eq!(counts, [Some(1), Some(3)], "the middle count is skipped");
        let gap = calls[1].0.saturating_duration_since(calls[0].0);
        assert!(
            gap >= Duration::from_millis(DOCK_INTERVAL_MS - 10),
            "the second set came after {gap:?}"
        );
    }

    /// Waits until `calls` holds `n` entries, or 5 s.
    fn wait_for_calls(calls: &Calls, n: usize) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while calls.lock().expect("calls").len() < n && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn the_loop_stops_once_the_badge_can_no_longer_be_set() {
        let (tx, handle, calls) = spawn_dock(false);
        tx.send(1).expect("send");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !handle.is_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(
            handle.is_finished(),
            "the loop kept running after a failed set, with its sender still alive"
        );
        assert_eq!(calls.lock().expect("calls").len(), 1);
        drop(tx);
        handle.join().expect("the loop thread didn't panic");
    }
}

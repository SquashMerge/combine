//! Agent status from the daemon to the client's snapshot and the dock count, against the real
//! `combined` serving in this process on the fake backend, through the real hosts service: a
//! terminal scripted working, then blocked (permission), then done shows each as the terminal's
//! `agent` in the snapshot, the dock count is 1 only while it is blocked, a host that drops
//! leaves the count, and a backend without `agent_state` yields `agent: null`. No ssh, no
//! network listener and no herdr-core.

mod support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::dock::blocked_count;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{
    AgentView, ConnectionState, DecimalU64, HostsSnapshot, TerminalSummary,
};
use combine_app::hosts::panels::PanelReply;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    AgentKind, AgentState, ErrorCode, HostId, LayoutSnapshot, Panels, RequestId,
};
use combined::model::{AgentKind as DaemonKind, AgentState as DaemonState, AgentStatus};
use combined::testing::FakeConfig;
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000144";
const DEADLINE: Duration = Duration::from_secs(30);

struct Ignore;

impl LayoutSink for Ignore {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn panels(&self, _: &HostId, _: Panels) {}
    fn panel_reply(&self, _: &HostId, _: PanelReply) {}
}
impl SpawnSink for Ignore {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}
impl SnapshotSink for Ignore {
    fn publish(&self, _: &HostsSnapshot) {}
}
impl TerminalSink for Ignore {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}

fn start_service(client_dir: &Path) -> HostsService {
    let mut deps = ServiceDeps::system(Arc::new(Ignore), Arc::new(Ignore), Arc::new(Ignore));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    HostsService::start(client_dir, deps, Arc::new(Ignore))
}

fn agent_config(on: bool) -> FakeConfig {
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = on;
    config
}

/// The seeded terminal as the client lists it, when the host is connected and its terminal list
/// has arrived.
fn listed(snapshot: &HostsSnapshot, daemon: &PanelDaemon) -> Option<TerminalSummary> {
    snapshot
        .hosts
        .iter()
        .filter(|h| h.connection == ConnectionState::Connected && h.spaces_live)
        .flat_map(|h| &h.spaces)
        .flat_map(|s| &s.terminals)
        .find(|t| t.id == daemon.term)
        .cloned()
}

fn wait_for(service: &HostsService, what: &str, done: impl Fn(&HostsSnapshot) -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done(&service.snapshot()) {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn working() -> AgentStatus {
    AgentStatus::new(DaemonState::Working)
}

fn blocked() -> AgentStatus {
    let mut status = AgentStatus::new(DaemonState::Blocked);
    status.kind = Some(DaemonKind::Permission);
    status.progress = Some(40);
    status.msg = Some("Allow Bash?".to_string());
    status.app = Some("claude-code".to_string());
    status
}

fn connect(scratch: &ScratchDir, on: bool) -> (PanelDaemon, HostsService) {
    let mut daemon = PanelDaemon::with_config(scratch, "core", HOST, agent_config(on));
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let service = start_service(&client_dir);
    wait_for(&service, "the host's terminal list", |s| {
        listed(s, &daemon).is_some()
    });
    (daemon, service)
}

#[test]
fn a_scripted_agent_reaches_the_client_snapshot_and_the_dock_count() {
    let scratch = ScratchDir::new();
    let (mut daemon, service) = connect(&scratch, true);
    let term = daemon.term.clone();

    // No report yet: no agent, nothing to count.
    assert_eq!(listed(&service.snapshot(), &daemon).unwrap().agent, None);
    assert_eq!(blocked_count(&service.snapshot()), 0);

    daemon.control.set_agent(&term, Some(working()));
    wait_for(&service, "working", |s| {
        listed(s, &daemon).and_then(|t| t.agent).map(|a| a.state) == Some(AgentState::Working)
    });
    assert_eq!(
        blocked_count(&service.snapshot()),
        0,
        "working is not blocked"
    );

    daemon.control.set_agent(&term, Some(blocked()));
    wait_for(&service, "blocked", |s| {
        listed(s, &daemon).and_then(|t| t.agent).map(|a| a.state) == Some(AgentState::Blocked)
    });
    let snapshot = service.snapshot();
    let agent = listed(&snapshot, &daemon).unwrap().agent.unwrap();
    assert_eq!(
        agent,
        AgentView {
            state: AgentState::Blocked,
            word: None,
            kind: Some(AgentKind::Permission),
            progress: Some(40),
            msg: Some("Allow Bash?".to_string()),
            app: Some("claude-code".to_string()),
            turn: DecimalU64(0),
        }
    );
    assert_eq!(blocked_count(&snapshot), 1, "one blocked agent in the dock");

    // A turn counted by the backend reaches the client with the next status.
    let mut done = AgentStatus::new(DaemonState::Done);
    done.turn = 1;
    daemon.control.set_agent(&term, Some(done));
    wait_for(&service, "done", |s| {
        listed(s, &daemon).and_then(|t| t.agent).map(|a| a.state) == Some(AgentState::Done)
    });
    assert_eq!(blocked_count(&service.snapshot()), 0, "done is not counted");

    // Blocked again, then the host drops: its terminals stay listed but leave the count.
    daemon.control.set_agent(&term, Some(blocked()));
    wait_for(&service, "blocked again", |s| blocked_count(s) == 1);
    daemon.stop();
    wait_for(&service, "the host to drop", |s| {
        s.hosts
            .iter()
            .all(|h| h.connection != ConnectionState::Connected)
    });
    assert_eq!(
        blocked_count(&service.snapshot()),
        0,
        "a dropped host is not counted"
    );
    service.stop();
}

#[test]
fn without_agent_state_the_client_sees_agent_null_and_a_zero_count() {
    let scratch = ScratchDir::new();
    let (mut daemon, service) = connect(&scratch, false);
    let term = daemon.term.clone();

    daemon.control.set_agent(&term, Some(blocked()));
    // A later terminal-list change that the client does see, so the absent push is not just slow.
    daemon.control.emit(&term, b"output");
    std::thread::sleep(Duration::from_millis(600));
    let snapshot = service.snapshot();
    assert_eq!(listed(&snapshot, &daemon).unwrap().agent, None);
    assert_eq!(blocked_count(&snapshot), 0);

    service.stop();
    daemon.stop();
}

//! A question an agent asks about a panel, from the daemon to the client's snapshot and the dock
//! count, against the real `combined` serving in this process on the fake backend, through the
//! real hosts service. No ssh, no network listener and no herdr-core.

mod support;

use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::dock::badge_count;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, ExpectedSession, HostsSnapshot};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_app::hosts::terminal_actions::TerminalActionReply;
use combine_protocol::{
    AnswerQuestion, ClientMessage, DaemonMessage, ErrorCode, HostId, LayoutSnapshot,
    QuestionAnswered, Renderer, RequestId, SendPanelRequest, WatchLayout,
};
use combined::core::{PanelCreate, ResponsePhase};
use combined::mcp_server::RespondArgs;
use combined::model::{AgentState, AgentStatus, Lifetime, PanelBody, TermGroup};
use combined::testing::{FakeConfig, WireClient};
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000503";
const DEADLINE: Duration = Duration::from_secs(30);

struct Quiet(Mutex<Sender<TerminalActionReply>>);

impl LayoutSink for Quiet {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
    fn terminal_action_reply(&self, _: &HostId, reply: TerminalActionReply) {
        let _ = self.0.lock().expect("the replies").send(reply);
    }
}
impl SpawnSink for Quiet {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}
impl TerminalSink for Quiet {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}
impl SnapshotSink for Quiet {
    fn publish(&self, _: &HostsSnapshot) {}
}

fn wait(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn a_question_reaches_the_snapshot_and_the_dock_until_the_host_drops() {
    let scratch = ScratchDir::new();
    let mut config = FakeConfig::default();
    config.capabilities.agent_state = true;
    config.capabilities.prompt_delivery = true;
    config.capabilities.submit_guard = true;
    let mut daemon = PanelDaemon::with_config(&scratch, "core", HOST, config);
    daemon.start();
    let term = daemon.term.clone();
    let space = daemon.space();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (replied, replies) = mpsc::channel();
    let sink = Arc::new(Quiet(Mutex::new(replied)));
    let mut deps = ServiceDeps::system(sink.clone(), sink.clone(), sink.clone());
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    let service = HostsService::start(&client_dir, deps, sink);
    // A grouped terminal's space is where it works now.
    let group = TermGroup {
        key: term.0.clone(),
        space_name: None,
        tab_name: None,
    };
    daemon.control.set_group(&term, Some(group));
    let mut status = AgentStatus::new(AgentState::Idle);
    status.app = Some("claude-code".to_string());
    daemon.control.set_agent(&term, Some(status));
    wait("the agent", || {
        let host = service.snapshot().hosts.remove(0);
        let mut terminals = host.spaces.iter().flat_map(|space| &space.terminals);
        terminals.any(|known| known.id == term && known.agent.is_some())
    });
    let create = PanelCreate {
        id: Some("plan".to_string()),
        lifetime: Lifetime::Persistent,
        body: PanelBody::Static(Renderer::Markdown),
        title: Some("Plan".to_string()),
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: "one".to_string(),
    };
    wait("the panel", || {
        daemon.panels().create(&space, create.clone()).is_ok()
    });

    // The user asks, as from another window, and the agent answers with a question.
    let (mut client, _) = WireClient::open(daemon.checked_socket());
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(1),
        space: space.0.clone(),
    }));
    client.send(&ClientMessage::SendPanelRequest(SendPanelRequest {
        request: RequestId(2),
        space: space.0.clone(),
        panel: "plan".to_string(),
        text: "why?".to_string(),
        terminal: Some(term.clone()),
        reply_to: None,
        key: Some("0".repeat(32)),
        worktree: None,
    }));
    let request = loop {
        match client.recv() {
            DaemonMessage::PanelThreadDone(done) => break done.id.expect("a new request"),
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    };
    wait("the prompt", || !daemon.control.prompts().is_empty());
    let asks = RespondArgs {
        panel: "plan".to_string(),
        requests: vec![request],
        phase: ResponsePhase::NeedsReply,
        text: Some("Which?\n\n- one\n- two".to_string()),
        by: Some(term.clone()),
    };
    wait("the answer to be taken", || {
        daemon.panels().respond(&space, asks.clone()).is_ok()
    });

    wait("the question", || {
        service.snapshot().hosts[0].questions_total == 1
    });
    let snapshot = service.snapshot();
    let question = &snapshot.hosts[0].questions[0];
    assert_eq!(
        (question.panel.as_str(), question.request.0),
        ("plan", request)
    );
    assert_eq!(
        (question.title.as_deref(), question.text.as_str()),
        (Some("Plan"), "Which?\n\n- one\n- two")
    );
    assert_eq!(badge_count(&snapshot).count(0), 1);

    // Answered from the snapshot alone, it goes; asked again it is back.
    let host = &snapshot.hosts[0];
    let expected = ExpectedSession {
        connection_number: host.connection_number,
        instance: host.backend.clone().expect("a backend").instance,
    };
    let answer = |id| {
        ClientMessage::AnswerQuestion(AnswerQuestion {
            request: id,
            space: question.space.clone(),
            panel: question.panel.clone(),
            question: question.request.0,
            asking: question.asking,
            terminal: question.agent.as_ref().expect("an agent").terminal.clone(),
            text: "One".to_string(),
        })
    };
    let host_id = HostId(HOST.to_string());
    let kind = RequestKind::TerminalAction;
    let sent = service.send_in_session(&host_id, &expected, kind, answer);
    let sent = sent.expect("sent");
    let done = TerminalActionReply::QuestionAnswered(QuestionAnswered { request: sent });
    assert_eq!(replies.recv_timeout(DEADLINE), Ok(done));
    wait("the question to go", || {
        service.snapshot().hosts[0].questions_total == 0
    });
    wait("the answer to be typed", || {
        daemon.control.prompts().len() == 2
    });
    wait("the next answer to be taken", || {
        daemon.panels().respond(&space, asks.clone()).is_ok()
    });
    wait("the next question", || {
        service.snapshot().hosts[0].questions_total == 1
    });

    // A dropped host keeps what it said, and counts for nothing.
    daemon.stop();
    wait("the host to drop", || {
        service.snapshot().hosts[0].connection != ConnectionState::Connected
    });
    let snapshot = service.snapshot();
    assert_eq!(snapshot.hosts[0].questions_total, 1);
    assert_eq!(badge_count(&snapshot).count(0), 0);

    service.stop();
}

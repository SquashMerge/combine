//! A panel made in core reaches the client through the hosts service: the watch answer carries
//! the panel list, a creation is pushed, a fetch returns the source, and a render report lands
//! in the daemon. In-process daemon on the fake backend; no ssh, no network listener and no
//! herdr-core.

mod support;

use std::path::Path;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, DecimalU64, ExpectedSession, HostsSnapshot};
use combine_app::hosts::outbound::{RequestKind, SendError};
use combine_app::hosts::panels::PanelReply;
use combine_app::hosts::service::{HostsService, ServiceDeps, SessionSendError, SnapshotSink};
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    Anchor, ClientMessage, ClosePanel, DiffAnchor, DiffSide, ErrorCode, GetPanel, HostId,
    LayoutNode, PanelState, Panels, PinPanel, QuotedLine, RenderStatus, Renderer, ReportRender,
    ThreadAction, ThreadHold, WatchLayout,
};
use combined::core::{PanelCreate, PANELS_LOADING};
use combined::model::{Lifetime, PanelBody, SpaceId};
use support::{write_hosts, PanelDaemon, PanelEvent, RecordingPanels, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000048";
const LAYOUT: &str = r#"{"version":1,"root":{"type":"tile","id":"main","panels":["doc"],"active":"doc"},"groups":[]}"#;
const SOURCE: &str = "# Doc\n\nA panel made in core.\n";

const POLL: Duration = Duration::from_millis(20);
const DEADLINE: Duration = Duration::from_secs(30);

struct NoSpawns;

impl SpawnSink for NoSpawns {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

struct NoTerminals;

impl TerminalSink for NoTerminals {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}

struct IgnoreSnapshots;

impl SnapshotSink for IgnoreSnapshots {
    fn publish(&self, _: &HostsSnapshot) {}
}

fn start_service(client_dir: &Path, sink: Arc<RecordingPanels>) -> HostsService {
    let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    HostsService::start(client_dir, deps, Arc::new(IgnoreSnapshots))
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

fn next_event(events: &Receiver<PanelEvent>, what: &str) -> PanelEvent {
    events
        .recv_timeout(DEADLINE)
        .unwrap_or_else(|_| panic!("timed out waiting for {what}"))
}

fn is_doc(panels: &Panels) -> bool {
    panels.panels.iter().any(|panel| panel.id == "doc")
}

#[test]
fn a_panel_created_in_core_reaches_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    daemon.seed_layout(LAYOUT);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (sink, events) = RecordingPanels::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space();
    let host = daemon.host_id.clone();

    wait_until("the host to connect", || {
        service.snapshot().hosts.iter().any(|view| {
            view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(&host)
        })
    });
    let outbound = service.outbound();
    let watch = outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.0.clone(),
            })
        })
        .expect("send the watch");

    let PanelEvent::Layout(layout_host, request, snapshot) = next_event(&events, "the layout")
    else {
        panic!("the layout must come first");
    };
    assert_eq!((layout_host, request), (host.clone(), Some(watch)));
    assert_eq!(snapshot.space, space.0);
    assert_eq!(
        snapshot.tabs[0].root,
        LayoutNode::Tile {
            id: "main".to_string(),
            panels: vec!["doc".to_string()],
            active: Some("doc".to_string()),
        }
    );
    let PanelEvent::Panels(panels_host, listed) = next_event(&events, "the panel list") else {
        panic!("the panel list must follow the layout");
    };
    assert_eq!((panels_host, listed.request), (host.clone(), Some(watch)));
    assert_eq!(listed.space, space.0);
    assert!(!is_doc(&listed), "doc is not made yet: {listed:?}");

    wait_until("the space's panels to be read", || {
        daemon.panels().list(&space).is_ok()
    });
    let made = daemon
        .panels()
        .create(
            &space,
            PanelCreate {
                id: Some("doc".to_string()),
                lifetime: Lifetime::Persistent,
                body: PanelBody::Static(Renderer::Markdown),
                title: Some("Doc".to_string()),
                idempotency_key: None,
                created_by: None,
                placement: None,
                content: SOURCE.to_string(),
            },
        )
        .expect("create doc");
    assert_eq!(made.id, "doc");

    let deadline = Instant::now() + DEADLINE;
    let (pushed_with_doc, validated) = loop {
        let PanelEvent::Panels(pushed_host, pushed) = next_event(&events, "the push with doc")
        else {
            continue;
        };
        assert_eq!(pushed_host, host);
        if is_doc(&pushed) {
            break (pushed.request, pushed);
        }
        assert!(Instant::now() < deadline, "no push held doc");
    };
    assert_eq!(pushed_with_doc, None, "a push answers no request");
    let mut summary = validated
        .panels
        .into_iter()
        .find(|p| p.id == "doc")
        .unwrap();
    let validating = Instant::now() + DEADLINE;
    while summary.state != PanelState::Validated {
        assert!(Instant::now() < validating, "doc never validated");
        let PanelEvent::Panels(_, pushed) = next_event(&events, "doc to validate") else {
            continue;
        };
        if let Some(found) = pushed.panels.into_iter().find(|p| p.id == "doc") {
            summary = found;
        }
    }
    assert_eq!(summary.title.as_deref(), Some("Doc"));
    assert_eq!(summary.renderer, Renderer::Markdown);

    let fetch = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::GetPanel(GetPanel {
                request,
                space: space.0.clone(),
                panel: "doc".to_string(),
                from: None,
            })
        })
        .expect("send the fetch");
    let replying = Instant::now() + DEADLINE;
    let panel = loop {
        assert!(Instant::now() < replying, "no panel reply");
        if let PanelEvent::PanelReply(reply_host, PanelReply::Panel(panel)) =
            next_event(&events, "the panel reply")
        {
            assert_eq!(reply_host, host);
            break panel;
        }
    };
    assert_eq!(panel.request, fetch);
    assert_eq!(panel.id, "doc");
    assert_eq!(panel.source, SOURCE);
    assert_eq!(panel.revision, summary.revision);

    outbound
        .send_untracked(
            &host,
            ClientMessage::ReportRender(ReportRender {
                space: space.0.clone(),
                panel: "doc".to_string(),
                revision: panel.revision,
                status: RenderStatus::Rendered,
                error: None,
            }),
        )
        .expect("send the report");
    wait_until("the render status", || {
        daemon
            .panels()
            .render_status(&space, "doc")
            .expect("read the render status")
            .iter()
            .any(|render| {
                render.revision == panel.revision && render.status == RenderStatus::Rendered
            })
    });

    service.stop();
    daemon.stop();
}

/// The next close, pin or refusal reply of the host, skipping every other event.
fn next_answer(events: &Receiver<PanelEvent>, what: &str) -> PanelReply {
    let deadline = Instant::now() + DEADLINE;
    loop {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        if let PanelEvent::PanelReply(
            _,
            reply @ (PanelReply::Closed(_)
            | PanelReply::Pinned(_)
            | PanelReply::ThreadDone(_)
            | PanelReply::Error { .. }),
        ) = next_event(events, what)
        {
            return reply;
        }
    }
}

fn markdown_create(id: &str, lifetime: Lifetime) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_string()),
        lifetime,
        body: PanelBody::Static(Renderer::Markdown),
        title: None,
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: SOURCE.to_string(),
    }
}

#[test]
fn close_and_pin_reach_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
    daemon.seed_layout(LAYOUT);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (sink, events) = RecordingPanels::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space();
    let host = daemon.host_id.clone();
    wait_until("the host to connect", || {
        service.snapshot().hosts.iter().any(|view| {
            view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(&host)
        })
    });
    let outbound = service.outbound();
    outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.0.clone(),
            })
        })
        .expect("send the watch");
    wait_until("the space's panels to be read", || {
        daemon.panels().list(&space).is_ok()
    });
    let doc = daemon
        .panels()
        .create(&space, markdown_create("doc", Lifetime::Persistent))
        .expect("create doc");
    daemon
        .panels()
        .create(&space, markdown_create("note", Lifetime::Scratch))
        .expect("create note");

    let closing = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::ClosePanel(ClosePanel {
                request,
                space: space.0.clone(),
                panel: "doc".to_string(),
                revision: doc.revision,
            })
        })
        .expect("send the close");
    match next_answer(&events, "the close") {
        PanelReply::Closed(closed) => {
            assert_eq!(closed.request, closing);
            assert_eq!(
                (closed.space.as_str(), closed.panel.as_str()),
                (space.0.as_str(), "doc")
            );
        }
        other => panic!("expected the close, got {other:?}"),
    }

    let pinning = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::PinPanel(PinPanel {
                request,
                space: space.0.clone(),
                panel: "note".to_string(),
            })
        })
        .expect("send the pin");
    match next_answer(&events, "the pin") {
        PanelReply::Pinned(pinned) => {
            assert_eq!(pinned.request, pinning);
            assert_eq!(pinned.panel, "note");
        }
        other => panic!("expected the pin, got {other:?}"),
    }

    let again = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::PinPanel(PinPanel {
                request,
                space: space.0.clone(),
                panel: "note".to_string(),
            })
        })
        .expect("send the second pin");
    match next_answer(&events, "the refusal") {
        PanelReply::Error {
            request,
            code,
            message,
        } => {
            assert_eq!((request, code), (again, ErrorCode::InvalidRequest));
            assert!(!message.is_empty());
        }
        other => panic!("expected a refusal, got {other:?}"),
    }

    service.stop();
    daemon.stop();
}

/// A client of a daemon with the panel "doc", its session, and two that have since changed.
struct ThreadClient {
    daemon: PanelDaemon,
    service: HostsService,
    sink: Arc<RecordingPanels>,
    events: Receiver<PanelEvent>,
    space: SpaceId,
    host: HostId,
    current: ExpectedSession,
    stale: [ExpectedSession; 2],
}

fn thread_client(scratch: &ScratchDir) -> ThreadClient {
    let mut daemon = PanelDaemon::new(scratch, "core", HOST);
    daemon.seed_layout(LAYOUT);
    daemon.start();
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (sink, events) = RecordingPanels::new();
    let service = start_service(&client_dir, Arc::clone(&sink));
    let space = daemon.space();
    let host = daemon.host_id.clone();
    let session = || {
        service.snapshot().hosts.iter().find_map(|view| {
            (view.host_id.as_ref() == Some(&host) && view.spaces_live).then(|| ExpectedSession {
                connection_number: view.connection_number,
                instance: view
                    .backend
                    .as_ref()
                    .and_then(|backend| backend.instance.clone()),
            })
        })
    };
    wait_until("the host's live list", || session().is_some());
    let current = session().expect("a session");
    service
        .outbound()
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.0.clone(),
            })
        })
        .expect("send the watch");
    wait_until("the space's panels to be read", || {
        daemon.panels().list(&space).is_ok()
    });
    daemon
        .panels()
        .create(&space, markdown_create("doc", Lifetime::Persistent))
        .expect("create doc");

    let stale = [
        ExpectedSession {
            connection_number: DecimalU64(current.connection_number.0 + 1),
            ..current.clone()
        },
        ExpectedSession {
            instance: Some("another-instance".to_string()),
            ..current.clone()
        },
    ];
    ThreadClient {
        daemon,
        service,
        sink,
        events,
        space,
        host,
        current,
        stale,
    }
}

#[test]
fn a_panel_request_to_a_changed_session_is_refused() {
    let scratch = ScratchDir::new();
    let ThreadClient {
        mut daemon,
        service,
        sink,
        events,
        space,
        host,
        current,
        stale,
    } = thread_client(&scratch);
    let send = |expected: &ExpectedSession, text: &str| {
        service.send_panel_request(
            &host,
            expected,
            space.0.clone(),
            "doc".to_string(),
            text.to_string(),
            None,
            None,
            Some("0123456789abcdef0123456789abcdef".to_string()),
            None,
        )
    };
    let close = |expected: &ExpectedSession, id: u64| {
        service.act_on_panel_thread(
            &host,
            expected,
            space.0.clone(),
            "doc".to_string(),
            ThreadAction::Close { id },
        )
    };
    for expected in &stale {
        assert_eq!(
            send(expected, "stale"),
            Err(SessionSendError::SessionChanged)
        );
    }

    // A detail modal's private panel handle is refused in both, before it is sent.
    let private = "@detail/1".to_string();
    assert!(matches!(
        service.send_panel_request(
            &host,
            &current,
            space.0.clone(),
            private.clone(),
            "Why?".to_string(),
            None,
            None,
            Some("0123456789abcdef0123456789abcdef".to_string()),
            None
        ),
        Err(SessionSendError::Send(SendError::Unencodable(_)))
    ));
    assert!(matches!(
        service.act_on_panel_thread(
            &host,
            &current,
            space.0.clone(),
            private,
            ThreadAction::Close { id: 1 },
        ),
        Err(SessionSendError::Send(SendError::Unencodable(_)))
    ));

    let sent = send(&current, "Rename this step").expect("send the request");
    let id = match next_answer(&events, "the stored request") {
        PanelReply::ThreadDone(done) => {
            assert_eq!(done.request, sent);
            done.id.expect("the new request's ID")
        }
        other => panic!("expected the stored request, got {other:?}"),
    };
    wait_until("the thread", || sink.thread().is_some());
    let thread = sink
        .thread()
        .and_then(|push| push.thread)
        .expect("a thread");
    assert_eq!(thread.hold, Some(ThreadHold::NoAgent));
    let stored: Vec<_> = thread.requests.iter().map(|request| request.id).collect();
    assert_eq!(stored, [id], "a refused send stored nothing");

    for expected in &stale {
        assert_eq!(close(expected, id), Err(SessionSendError::SessionChanged));
    }
    let closed = close(&current, id).expect("send the close");
    match next_answer(&events, "the close") {
        PanelReply::ThreadDone(done) => assert_eq!((done.request, done.id), (closed, None)),
        other => panic!("expected the close, got {other:?}"),
    }

    service.stop();
    daemon.stop();
}

#[test]
fn a_draft_to_a_changed_session_is_refused() {
    let scratch = ScratchDir::new();
    let ThreadClient {
        mut daemon,
        service,
        sink,
        events,
        space,
        host,
        current,
        stale,
    } = thread_client(&scratch);
    let anchor = Anchor::Diff(DiffAnchor {
        path: "src/retry.ts".to_string(),
        side: DiffSide::New,
        section: 0,
        start: 1,
        end: 1,
        blob: None,
        lines: vec![QuotedLine {
            text: "return wait;".to_string(),
            changed: true,
            cut: false,
        }],
        subject: None,
        lost: false,
        about: None,
    });
    let save = |expected: &ExpectedSession, panel: &str| {
        service.save_panel_draft(
            &host,
            expected,
            space.0.clone(),
            panel.to_string(),
            None,
            Some(anchor.clone()),
            "Why this?".to_string(),
            Some("0123456789abcdef0123456789abcdef".to_string()),
        )
    };
    for expected in &stale {
        assert_eq!(save(expected, "doc"), Err(SessionSendError::SessionChanged));
    }
    // A detail modal's private panel handle is refused, before it is sent.
    assert!(matches!(
        save(&current, "@detail/1"),
        Err(SessionSendError::Send(SendError::Unencodable(_)))
    ));

    let sent = save(&current, "doc").expect("save the draft");
    let id = match next_answer(&events, "the saved draft") {
        PanelReply::ThreadDone(done) => {
            assert_eq!(done.request, sent);
            done.id.expect("the draft's ID")
        }
        other => panic!("expected the saved draft, got {other:?}"),
    };
    wait_until("the thread", || sink.thread().is_some());
    let thread = sink
        .thread()
        .and_then(|push| push.thread)
        .expect("a thread");
    let stored: Vec<_> = thread.drafts.iter().map(|draft| draft.id).collect();
    assert_eq!(stored, [id], "a refused save stored nothing");

    service.stop();
    daemon.stop();
}

#[test]
fn the_loading_text_matches_the_shared_fixture() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../web/test/fixtures/panels-event.json");
    let fixture: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).expect("read the shared fixture"))
            .expect("parse the shared fixture");
    assert_eq!(
        fixture["loading"]["list"]["error"].as_str(),
        Some(PANELS_LOADING)
    );
}

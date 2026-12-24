//! Closing, reopening and the revision-checked close, across the client and the daemon: the real
//! hosts service and Tauri-side wiring against an in-process daemon on the fake backend. A close
//! lists the panel as closed in what the client receives, a `reopen_panel` built as the Tauri
//! command builds it brings the panel back live in the named tile with a new revision, and a close
//! that carries a revision the panel no longer has is refused with `stale_panel` while the
//! replacement keeps its folder. No ssh, no network listener and no herdr-core.
//!
//! The reopen runs on unchanged files: an edit made here would race the real file watcher, which
//! may revive the panel (unplaced) before the reopen arrives. That a reopen re-reads changed files
//! is proven in `crates/combined/tests/daemon_close_pin.rs`, whose store writes without an event.

mod support;

use std::fs;
use std::sync::mpsc::Receiver;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::{ConnectionState, HostsSnapshot};
use combine_app::hosts::outbound::RequestKind;
use combine_app::hosts::panels::PanelReply;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    ClientMessage, ClosePanel, ErrorCode, HostId, LayoutNode, PanelState, Panels, Renderer,
    ReopenPanel, WatchLayout,
};
use combined::core::PanelCreate;
use combined::model::{Lifetime, PanelBody};
use support::{write_hosts, PanelDaemon, PanelEvent, RecordingPanels, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000114";
const LAYOUT: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,"a":{"type":"tile","id":"left","panels":[],"active":null},"b":{"type":"tile","id":"right","panels":[],"active":null}},"groups":[]}"#;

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

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let deadline = Instant::now() + DEADLINE;
    while !done() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(POLL);
    }
}

/// Everything one test needs: a connected client watching the daemon's space.
struct Rig {
    scratch: ScratchDir,
    daemon: PanelDaemon,
    service: HostsService,
    events: Receiver<PanelEvent>,
    host: HostId,
    layout: Option<LayoutNode>,
    panels: Option<Panels>,
}

fn rig() -> Rig {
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
    let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    let service = HostsService::start(&client_dir, deps, Arc::new(IgnoreSnapshots));
    let host = daemon.host_id.clone();
    let space = daemon.space();
    wait_until("the host to connect", || {
        service.snapshot().hosts.iter().any(|view| {
            view.connection == ConnectionState::Connected && view.host_id.as_ref() == Some(&host)
        })
    });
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
    Rig {
        scratch,
        daemon,
        service,
        events,
        host,
        layout: None,
        panels: None,
    }
}

fn tile_panels<'a>(node: &'a LayoutNode, tile: &str) -> Option<&'a Vec<String>> {
    match node {
        LayoutNode::Tile { id, panels, .. } if id == tile => Some(panels),
        LayoutNode::Tile { .. } => None,
        LayoutNode::Split { a, b, .. } => tile_panels(a, tile).or_else(|| tile_panels(b, tile)),
    }
}

impl Rig {
    /// Takes the next event, keeping the latest layout and panel list the client received.
    fn next(&mut self, what: &str) -> PanelEvent {
        let event = self
            .events
            .recv_timeout(DEADLINE)
            .unwrap_or_else(|_| panic!("timed out waiting for {what}"));
        match &event {
            PanelEvent::Layout(_, _, snapshot) => self.layout = Some(snapshot.tabs[0].root.clone()),
            PanelEvent::Panels(_, panels) => self.panels = Some(panels.clone()),
            PanelEvent::SpacePlugins(..) | PanelEvent::PanelReply(..) => {}
        }
        event
    }

    /// Reads events until the latest panel list satisfies `done`.
    fn until_panels(&mut self, what: &str, done: impl Fn(&Panels) -> bool) {
        let deadline = Instant::now() + DEADLINE;
        while !self.panels.as_ref().is_some_and(&done) {
            assert!(Instant::now() < deadline, "no panel list with {what}");
            self.next(what);
        }
    }

    /// Reads events until the daemon answers `request`.
    fn answer(&mut self, request: u64, what: &str) -> PanelReply {
        let deadline = Instant::now() + DEADLINE;
        loop {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            if let PanelEvent::PanelReply(_, reply) = self.next(what) {
                let id = match &reply {
                    PanelReply::Closed(closed) => Some(closed.request.0),
                    PanelReply::Pinned(pinned) => Some(pinned.request.0),
                    PanelReply::Reopened(reopened) => Some(reopened.request.0),
                    PanelReply::Error { request, .. } => Some(request.0),
                    _ => None,
                };
                if id == Some(request) {
                    return reply;
                }
            }
        }
    }

    fn close(&mut self, panel: &str, revision: u64) -> u64 {
        let space = self.daemon.space();
        self.service
            .outbound()
            .send(&self.host, RequestKind::Panel, |request| {
                ClientMessage::ClosePanel(ClosePanel {
                    request,
                    space: space.0.clone(),
                    panel: panel.to_string(),
                    revision,
                })
            })
            .expect("send the close")
            .0
    }

    fn reopen(&mut self, panel: &str, tile: Option<&str>) -> u64 {
        let space = self.daemon.space();
        self.service
            .outbound()
            .send(&self.host, RequestKind::Panel, |request| {
                ClientMessage::ReopenPanel(ReopenPanel {
                    request,
                    space: space.0.clone(),
                    panel: panel.to_string(),
                    tile: tile.map(str::to_string),
                })
            })
            .expect("send the reopen")
            .0
    }

    fn stop(mut self) {
        self.service.stop();
        self.daemon.stop();
        drop(self.scratch);
    }
}

fn create(id: &str, lifetime: Lifetime, content: &str) -> PanelCreate {
    PanelCreate {
        id: Some(id.to_string()),
        lifetime,
        body: PanelBody::Static(Renderer::Markdown),
        title: Some("Doc".to_string()),
        idempotency_key: None,
        created_by: None,
        placement: None,
        content: content.to_string(),
    }
}

fn folder(daemon: &PanelDaemon, id: &str) -> std::path::PathBuf {
    daemon.work().join(".workspace/panels").join(id)
}

#[test]
fn a_closed_persistent_panel_reopens_live_in_the_named_tile_through_the_client() {
    let mut rig = rig();
    let space = rig.daemon.space();
    let doc = rig
        .daemon
        .panels()
        .create(&space, create("doc", Lifetime::Persistent, "# one\n"))
        .expect("create doc");
    wait_until("doc's files", || {
        folder(&rig.daemon, "doc").join("panel.json").exists()
            && folder(&rig.daemon, "doc").join("content.md").exists()
    });
    rig.until_panels("doc validated", |p| {
        p.panels
            .iter()
            .any(|s| s.id == "doc" && s.state == PanelState::Validated)
    });

    // Close it as the client does, with the revision it showed.
    let closing = rig.close("doc", doc.revision);
    match rig.answer(closing, "the close") {
        PanelReply::Closed(closed) => assert_eq!(closed.panel, "doc"),
        other => panic!("expected the close, got {other:?}"),
    }
    // The client's list now carries it as closed, and not as a live panel.
    rig.until_panels("doc closed", |p| p.closed.iter().any(|c| c.id == "doc"));
    let panels = rig.panels.clone().unwrap();
    assert!(panels.panels.iter().all(|p| p.id != "doc"), "{panels:?}");
    let closed = panels.closed.iter().find(|c| c.id == "doc").unwrap();
    assert_eq!(closed.renderer, Renderer::Markdown);
    assert_eq!(closed.title.as_deref(), Some("Doc"));
    // The folder is kept.
    assert_eq!(
        fs::read(folder(&rig.daemon, "doc").join("content.md")).unwrap(),
        b"# one\n"
    );

    let reopening = rig.reopen("doc", Some("right"));
    let reply = rig.answer(reopening, "the reopen");
    match &reply {
        PanelReply::Reopened(reopened) => {
            assert_eq!(
                (reopened.space.as_str(), reopened.panel.as_str()),
                (space.0.as_str(), "doc")
            );
        }
        other => panic!("expected the reopen, got {other:?}"),
    }

    rig.until_panels("doc live again", |p| {
        p.closed.is_empty()
            && p.panels
                .iter()
                .any(|s| s.id == "doc" && s.state == PanelState::Validated)
    });
    let layout = rig.layout.clone().expect("a layout");
    assert_eq!(
        tile_panels(&layout, "right"),
        Some(&vec!["doc".to_string()])
    );
    assert_eq!(tile_panels(&layout, "left"), Some(&Vec::new()));
    let live = rig
        .panels
        .as_ref()
        .unwrap()
        .panels
        .iter()
        .find(|s| s.id == "doc")
        .unwrap();
    assert!(
        live.revision > doc.revision,
        "a reopen takes a new revision"
    );
    let (_, source) = rig.daemon.panels().get(&space, "doc").expect("get doc");
    assert_eq!(source, "# one\n");

    // A second reopen of a live panel is refused, not duplicated.
    let again = rig.reopen("doc", Some("right"));
    match rig.answer(again, "the second reopen") {
        PanelReply::Error { code, .. } => assert_eq!(code, ErrorCode::InvalidRequest),
        other => panic!("expected a refusal, got {other:?}"),
    }
    rig.stop();
}

#[test]
fn a_close_with_an_old_revision_is_refused_and_the_replacement_keeps_its_folder() {
    let mut rig = rig();
    let space = rig.daemon.space();
    let old = rig
        .daemon
        .panels()
        .create(&space, create("x", Lifetime::Persistent, "old"))
        .expect("create x");
    wait_until("x's files", || {
        folder(&rig.daemon, "x").join("panel.json").exists()
    });
    rig.until_panels("x validated", |p| {
        p.panels
            .iter()
            .any(|s| s.id == "x" && s.state == PanelState::Validated)
    });
    // The question showed `old.revision`; the panel is then replaced: removed (folder deleted),
    // and made again with the same ID.
    rig.daemon.panels().remove(&space, "x").expect("remove x");
    wait_until("x's folder to go", || !folder(&rig.daemon, "x").exists());
    let new = rig
        .daemon
        .panels()
        .create(&space, create("x", Lifetime::Persistent, "new"))
        .expect("recreate x");
    assert_ne!(new.revision, old.revision);
    wait_until("the replacement's files", || {
        folder(&rig.daemon, "x").join("content.md").exists()
    });
    rig.until_panels("the replacement validated", |p| {
        p.panels
            .iter()
            .any(|s| s.id == "x" && s.revision == new.revision && s.state == PanelState::Validated)
    });

    let closing = rig.close("x", old.revision);
    match rig.answer(closing, "the refusal") {
        PanelReply::Error { code, message, .. } => {
            assert_eq!(code, ErrorCode::StalePanel);
            assert!(!message.is_empty());
        }
        other => panic!("expected a stale_panel refusal, got {other:?}"),
    }
    // Nothing closed: the replacement is live with its files, and no closed entry appeared.
    assert_eq!(
        fs::read(folder(&rig.daemon, "x").join("content.md")).unwrap(),
        b"new"
    );
    assert!(folder(&rig.daemon, "x").join("panel.json").exists());
    let (view, source) = rig.daemon.panels().get(&space, "x").expect("get x");
    assert_ne!(view.state, PanelState::Removed);
    assert_eq!(source, "new");
    assert!(rig.panels.as_ref().unwrap().closed.is_empty());

    // The same close with the current revision goes through.
    let closing = rig.close("x", new.revision);
    assert!(matches!(
        rig.answer(closing, "the close"),
        PanelReply::Closed(_)
    ));
    rig.until_panels("x closed", |p| p.closed.iter().any(|c| c.id == "x"));
    rig.stop();
}

//! The panel picker reaches the client through the hosts service: the watch answer is followed by
//! the space's plugin listing, a `create_and_place` is answered with the panel made, a
//! `list_files` with the project's Markdown files, an `open_file` with the file's panel, and a
//! `save_setting` with its saving or a `setting_conflict`. In-process daemon on the fake backend;
//! no ssh, no network listener and no herdr-core.

mod support;

use std::path::Path;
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
    ClientMessage, CreateAndPlace, CreateParams, ErrorCode, HostId, ListFiles, OpenFile,
    PluginAvailability, RequestId, SaveSetting, ScalarValue, WatchLayout,
};
use support::{write_hosts, PanelEvent, PluginDaemon, RecordingPanels, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000158";
const DEADLINE: Duration = Duration::from_secs(30);
const POLL: Duration = Duration::from_millis(20);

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

/// The reply that answers `request`, skipping every other event.
fn reply_to(events: &Receiver<PanelEvent>, request: RequestId, what: &str) -> PanelReply {
    loop {
        let PanelEvent::PanelReply(_, reply) = next_event(events, what) else {
            continue;
        };
        let answered = match &reply {
            PanelReply::Created(created) => created.request == request,
            PanelReply::Files(files) => files.request == request,
            PanelReply::SettingSaved(saved) => saved.request == request,
            PanelReply::Error { request: asked, .. } => *asked == request,
            _ => false,
        };
        if answered {
            return reply;
        }
    }
}

#[test]
fn the_listings_a_creation_an_open_and_a_saved_setting_reach_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PluginDaemon::start(&scratch, HOST, "p");
    let client_dir = scratch.path.join("client");
    write_hosts(
        &client_dir,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let (sink, events) = RecordingPanels::new();
    let service = start_service(&client_dir, sink);
    let space = daemon.space().0.clone();

    wait_until("the host to connect", || {
        service
            .snapshot()
            .hosts
            .iter()
            .any(|view| view.connection == ConnectionState::Connected && view.host_id.is_some())
    });
    let host = service
        .snapshot()
        .hosts
        .iter()
        .find_map(|view| view.host_id.clone())
        .expect("a host ID");
    let outbound = service.outbound();
    let watch = outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })
        })
        .expect("send the watch");

    let mut saw_panels = false;
    let listing = loop {
        match next_event(&events, "the plugin listing") {
            PanelEvent::Panels(..) => saw_panels = true,
            PanelEvent::SpacePlugins(listing_host, listing) => {
                assert!(saw_panels, "the listing must follow the panel list");
                assert_eq!(listing_host, host);
                break listing;
            }
            _ => {}
        }
    };
    assert_eq!(listing.request, Some(watch));
    assert_eq!(listing.space, space);
    let jira = listing
        .plugins
        .iter()
        .find(|plugin| plugin.name == "jira")
        .expect("the jira plugin is listed");
    assert_eq!(jira.availability, PluginAvailability::Available);
    assert!(jira
        .types
        .iter()
        .any(|panel_type| panel_type.reference == "jira@1/log"));

    let create = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: space.clone(),
                plugin: "jira@1/log".to_string(),
                params: CreateParams::default(),
                title: Some("Issues".to_string()),
                tile: None,
            })
        })
        .expect("send the creation");
    let PanelReply::Created(created) = reply_to(&events, RequestId(create.0), "the creation")
    else {
        panic!("the creation must be answered with panel_created");
    };
    assert_eq!(created.space, space);
    assert!(!created.panel.is_empty());

    std::fs::create_dir_all(std::path::Path::new(&space).join("docs")).expect("a folder");
    std::fs::write(std::path::Path::new(&space).join("docs/plan.md"), "# Plan").expect("a file");
    let list = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::ListFiles(ListFiles {
                request,
                space: space.clone(),
            })
        })
        .expect("send the listing");
    let PanelReply::Files(listed) = reply_to(&events, RequestId(list.0), "the files") else {
        panic!("the listing must be answered with files");
    };
    assert_eq!(listed.files, ["docs/plan.md"]);
    let open = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::OpenFile(OpenFile {
                request,
                space: space.clone(),
                path: listed.files[0].clone(),
                tile: None,
            })
        })
        .expect("send the open");
    let PanelReply::Created(opened) = reply_to(&events, RequestId(open.0), "the open") else {
        panic!("the open must be answered with panel_created");
    };
    assert_eq!(opened.space, space);
    assert_ne!(opened.panel, created.panel);

    let save = |value: &str, expected: Option<&str>| {
        outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::SaveSetting(SaveSetting {
                    request,
                    space: space.clone(),
                    key: "jira.project".to_string(),
                    value: ScalarValue::String(value.to_string()),
                    expected: expected.map(|text| ScalarValue::String(text.to_string())),
                })
            })
            .expect("send the save")
    };
    let first = save("PROJ", None);
    let PanelReply::SettingSaved(saved) = reply_to(&events, RequestId(first.0), "the save") else {
        panic!("the save must be answered with setting_saved");
    };
    assert_eq!(
        (saved.space.as_str(), saved.key.as_str()),
        (space.as_str(), "jira.project")
    );
    assert!(saved.approved);

    let stale = save("OTHER", None);
    let PanelReply::Error { code, .. } = reply_to(&events, RequestId(stale.0), "the conflict")
    else {
        panic!("a stale save must be refused");
    };
    assert_eq!(code, ErrorCode::SettingConflict);

    service.stop();
    daemon.stop();
}

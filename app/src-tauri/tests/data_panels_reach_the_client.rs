//! A plugin panel's data reaches the client through the hosts service: the panel list announces
//! the result once a run finishes, a pull returns the result, and a lookup returns its exact kind
//! definition. The manifest shows what approving would approve, and the approval lands in the
//! daemon. In-process daemon on the fake backend with a held loader engine; no herdr-core.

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
    ApprovePanel, ClientMessage, ErrorCode, GetExecutionManifest, GetKind, GetPanelResult, HostId,
    PanelState, Panels, RequestId, ResultMark, WatchLayout,
};
use support::{
    log_result, write_hosts, PanelEvent, PluginDaemon, RecordingPanels, ScratchDir,
    LOG_KIND_DEFINITION,
};

const HOST: &str = "00000000-0000-4000-8000-000000000157";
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

/// The first panel list the host pushes whose entry for `panel` satisfies `until`.
fn list_until(
    events: &Receiver<PanelEvent>,
    panel: &str,
    what: &str,
    until: impl Fn(&combine_protocol::PanelSummary) -> bool,
) -> combine_protocol::PanelSummary {
    loop {
        if let PanelEvent::Panels(_, Panels { panels, .. }) = next_event(events, what) {
            if let Some(found) = panels.into_iter().find(|p| p.id == panel && until(p)) {
                return found;
            }
        }
    }
}

/// The reply that answers `request`, skipping every other event.
fn reply_to(events: &Receiver<PanelEvent>, request: RequestId, what: &str) -> PanelReply {
    loop {
        let PanelEvent::PanelReply(_, reply) = next_event(events, what) else {
            continue;
        };
        let answered = match &reply {
            PanelReply::Result(r) => r.request == request,
            PanelReply::Kind(k) => k.request == request,
            PanelReply::Manifest(m) => m.request == request,
            PanelReply::Approved(a) => a.request == request,
            PanelReply::Error { request: asked, .. } => *asked == request,
            _ => false,
        };
        if answered {
            return reply;
        }
    }
}

#[test]
fn an_announcement_a_result_its_kind_a_manifest_and_an_approval_reach_the_client() {
    let scratch = ScratchDir::new();
    let mut daemon = PluginDaemon::start_with_log_kind(&scratch, HOST, "p");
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
    outbound
        .send(&host, RequestKind::Layout, |request| {
            ClientMessage::WatchLayout(WatchLayout {
                request,
                space: space.clone(),
            })
        })
        .expect("send the watch");

    let waiting = list_until(&events, "p", "the panel to wait for approval", |p| {
        p.state == PanelState::Untrusted
    });
    let plugin = waiting.plugin.expect("a plugin panel");
    assert_eq!(plugin.reference, "jira@1/log");
    assert!(plugin.announcement.is_none());
    let kind = plugin.kind.expect("a resolved kind even before approval");
    assert_eq!(kind.id, "jira/issues");

    let manifest = loop {
        let request = outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space: space.clone(),
                    panel: "p".to_string(),
                })
            })
            .expect("send the manifest request");
        match reply_to(&events, RequestId(request.0), "the manifest") {
            PanelReply::Manifest(manifest) => break manifest,
            PanelReply::Error { .. } => thread::sleep(POLL),
            other => panic!("expected a manifest, got {other:?}"),
        }
    };
    assert_eq!(manifest.panel, "p");
    assert!(!manifest.approved);
    assert!(manifest.manifest.contains("\"jira\""));

    let approval = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::ApprovePanel(ApprovePanel {
                request,
                space: space.clone(),
                panel: "p".to_string(),
                manifest_hash: manifest.manifest_hash.clone(),
            })
        })
        .expect("send the approval");
    let PanelReply::Approved(approved) = reply_to(&events, RequestId(approval.0), "the approval")
    else {
        panic!("the approval must be answered with panel_approved");
    };
    assert_eq!(
        (approved.panel.as_str(), &approved.manifest_hash),
        ("p", &manifest.manifest_hash)
    );

    let text = log_result(3);
    daemon.finish_run(&text);
    let announced = list_until(&events, "p", "the result announcement", |p| {
        p.plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_some())
    });
    let announcement = announced.plugin.unwrap().announcement.unwrap();
    assert_eq!(announcement.record_type, "combine/log@1");
    assert_eq!(
        (announcement.records, announcement.mark),
        (3, ResultMark::Current)
    );

    let pull = outbound
        .send(&host, RequestKind::Panel, |request| {
            ClientMessage::GetPanelResult(GetPanelResult {
                request,
                space: space.clone(),
                panel: "p".to_string(),
                result_id: announcement.result_id,
            })
        })
        .expect("send the pull");
    let PanelReply::Result(result) = reply_to(&events, RequestId(pull.0), "the result") else {
        panic!("the pull must be answered with panel_result");
    };
    assert_eq!(result.result_id, announcement.result_id);
    assert_eq!(result.descriptor_hash, announcement.descriptor_hash);
    assert_eq!(result.descriptor.record_type, "combine/log@1");
    assert_eq!(result.kind_hash.as_deref(), Some(kind.hash.as_str()));
    let pulled: serde_json::Value = serde_json::from_str(result.result.as_str()).expect("JSON");
    let sent: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    assert_eq!(pulled["records"], sent["records"]);

    let lookup = |hash: String| {
        let request = outbound
            .send(&host, RequestKind::Panel, |request| {
                ClientMessage::GetKind(GetKind { request, hash })
            })
            .expect("send the lookup");
        reply_to(&events, request, "the kind lookup")
    };
    let PanelReply::Kind(definition) =
        lookup(result.kind_hash.expect("the producing hash").into_string())
    else {
        panic!("expected the kind definition");
    };
    assert_eq!(definition.hash, kind.hash);
    assert_eq!(definition.definition.as_str(), LOG_KIND_DEFINITION);
    assert!(matches!(
        lookup("0".repeat(64)),
        PanelReply::Error { code: ErrorCode::InvalidRequest, message, .. }
            if message == "the kind definition is not available"
    ));

    service.stop();
    daemon.stop();
}

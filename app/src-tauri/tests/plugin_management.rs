//! Plugin requests through the desktop router against isolated duplex peers. Neither the local
//! socket path nor any SSH destination is opened.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::link::{
    ticking_reader, ConnectError, Connector, ExitInfo, ExitReport, FailureText, Link,
};
use combine_app::hosts::model::{DecimalU64, ExpectedSession, HostsSnapshot};
use combine_app::hosts::outbound::{
    ManagementFailure, ManagementReply, ManagementSendError, PluginReply,
};
use combine_app::hosts::service::{
    HostsService, PluginManagementSink, ServiceDeps, SnapshotSink, SpaceManagementSink,
};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
    ErrorCode, ErrorMessage, HostId, KeptSources, LayoutSnapshot, PluginHome, PluginManagement,
    PluginManagementResult, PluginOp, PluginOutcome, PluginPreview, PluginRefusalCode,
    PluginReview, PluginTarget, RequestId, SpaceManagement, SpaceManagementOp,
    SpaceManagementOutcome, SpaceManagementResult, Terminals,
};
use combined::testing::ShortTempDir;

const HOST: &str = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
const WAIT: Duration = Duration::from_secs(5);

struct Sink {
    snapshots: mpsc::Sender<HostsSnapshot>,
    plugins: mpsc::Sender<PluginReply>,
    spaces: mpsc::Sender<ManagementReply>,
}

impl SnapshotSink for Sink {
    fn publish(&self, snapshot: &HostsSnapshot) {
        let _ = self.snapshots.send(snapshot.clone());
    }
}

impl PluginManagementSink for Sink {
    fn plugin_reply(&self, reply: PluginReply) {
        self.plugins.send(reply).unwrap();
    }
}

impl SpaceManagementSink for Sink {
    fn management_reply(&self, reply: ManagementReply) {
        self.spaces.send(reply).unwrap();
    }
}

impl LayoutSink for Sink {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}
}

impl SpawnSink for Sink {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}

impl TerminalSink for Sink {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}

struct NoExit;

impl ExitReport for NoExit {
    fn finish(self: Box<Self>) -> Option<ExitInfo> {
        None
    }
}

struct PeerLinks(Mutex<VecDeque<Link>>);

impl Connector for PeerLinks {
    fn connect(&self) -> Result<Link, ConnectError> {
        self.0.lock().unwrap().pop_front().ok_or_else(|| {
            ConnectError::Permanent(FailureText {
                text: "no more peer links".into(),
                detail: None,
            })
        })
    }
}

fn pair() -> (Link, UnixStream) {
    let (client, peer) = UnixStream::pair().unwrap();
    peer.set_read_timeout(Some(WAIT)).unwrap();
    peer.set_write_timeout(Some(WAIT)).unwrap();
    let reader = ticking_reader(client.try_clone().unwrap()).unwrap();
    let close = client.try_clone().unwrap();
    let end = client.try_clone().unwrap();
    let link = Link::new(
        reader,
        Box::new(client),
        Arc::new(move || {
            let _ = close.shutdown(Shutdown::Both);
        }),
        Box::new(NoExit),
    )
    .with_end_writes(Arc::new(move || {
        let _ = end.shutdown(Shutdown::Write);
    }));
    (link, peer)
}

/// One host whose connector hands out two scripted links in turn.
struct Rig {
    service: HostsService,
    snapshots: mpsc::Receiver<HostsSnapshot>,
    replies: mpsc::Receiver<PluginReply>,
    space_replies: mpsc::Receiver<ManagementReply>,
    host: HostId,
    peer: UnixStream,
    reconnected: UnixStream,
    _data: ShortTempDir,
}

fn rig() -> Rig {
    let data = ShortTempDir::new();
    fs::write(
        data.path().join("hosts.json"),
        r#"{"version":1,"hosts":[{"name":"mac","socket":"/unused/combined.sock"}]}"#,
    )
    .unwrap();
    let (first, peer) = pair();
    let (second, reconnected) = pair();
    let links = Arc::new(PeerLinks(Mutex::new([first, second].into())));
    let (snapshots, snapshot_rx) = mpsc::channel();
    let (plugins, replies) = mpsc::channel();
    let (spaces, space_replies) = mpsc::channel();
    let sink = Arc::new(Sink {
        snapshots,
        plugins,
        spaces,
    });
    let mut deps = ServiceDeps::system(sink.clone(), sink.clone(), sink.clone());
    deps.connector_for = Box::new(move |_| links.clone());
    let service = HostsService::start_with_management(
        data.path(),
        deps,
        sink.clone(),
        Some(sink.clone()),
        Some(sink),
    );
    Rig {
        service,
        snapshots: snapshot_rx,
        replies,
        space_replies,
        host: HostId(HOST.into()),
        peer,
        reconnected,
        _data: data,
    }
}

/// Handshakes, then reports a backend that has no instance and isn't herdr-core.
fn connect(peer: &mut UnixStream, host: &HostId) {
    connect_to(
        peer,
        host,
        BackendInfo {
            id: "fake".into(),
            instance: None,
            version: None,
        },
    );
}

fn connect_to(peer: &mut UnixStream, host: &HostId, backend: BackendInfo) {
    daemon_handshake(&mut peer.try_clone().unwrap(), peer, host).unwrap();
    let ClientMessage::WatchTerminals(watch) = recv(peer) else {
        panic!("expected terminal watch");
    };
    send(
        peer,
        DaemonMessage::Terminals(Terminals {
            request: Some(watch.request),
            spaces: vec![],
            terminals: vec![],
            backend,
            daemon_version: None,
        }),
    );
}

fn recv(peer: &mut UnixStream) -> ClientMessage {
    read_message(peer).unwrap().expect("peer closed")
}

fn send(peer: &mut UnixStream, message: DaemonMessage) {
    write_message(peer, &message).unwrap();
}

fn answer(peer: &mut UnixStream, request: RequestId, result: PluginOutcome) {
    send(
        peer,
        DaemonMessage::PluginManagementResult(PluginManagementResult { request, result }),
    );
}

fn raw_control(peer: &mut UnixStream, body: &str) {
    let size = u32::try_from(body.len() + 1).unwrap();
    peer.write_all(&size.to_be_bytes()).unwrap();
    peer.write_all(&[1]).unwrap();
    peer.write_all(body.as_bytes()).unwrap();
}

impl Rig {
    fn session(&self, connection: u64) -> ExpectedSession {
        loop {
            let snapshot = self.snapshots.recv_timeout(WAIT).expect("host snapshot");
            if snapshot
                .hosts
                .iter()
                .any(|view| view.spaces_live && view.connection_number.0 == connection)
            {
                return ExpectedSession {
                    connection_number: DecimalU64(connection),
                    instance: None,
                };
            }
        }
    }

    /// Sends `op` and checks that the peer reads exactly it.
    fn enqueue(&mut self, session: &ExpectedSession, op: PluginOp) -> RequestId {
        let request = self
            .service
            .manage_plugins(&self.host, session, op.clone())
            .unwrap();
        assert_eq!(
            recv(&mut self.peer),
            ClientMessage::PluginManagement(PluginManagement {
                request,
                host_id: self.host.clone(),
                op,
            }),
        );
        request
    }

    fn expect_reply(
        &self,
        session: &ExpectedSession,
        request: RequestId,
        outcome: Result<PluginOutcome, ManagementFailure>,
    ) {
        assert_eq!(
            self.replies.recv_timeout(WAIT).unwrap(),
            PluginReply {
                host_id: self.host.clone(),
                connection_number: session.connection_number,
                request,
                outcome,
            }
        );
    }
}

fn target(name: &str) -> PluginTarget {
    PluginTarget {
        name: name.into(),
        scope: PluginHome::Host {},
    }
}

fn listed() -> PluginOutcome {
    PluginOutcome::Listed {
        installed: vec![],
        starters: vec![],
        starters_missing: false,
        settings_unusable: false,
    }
}

fn done() -> PluginOutcome {
    PluginOutcome::Done {
        release: None,
        guidance: None,
        needs_approval: false,
    }
}

fn approved() -> PluginOutcome {
    PluginOutcome::PanelsApproved {
        not_approved: vec![],
    }
}

fn uninstall_review(name: &str) -> PluginOutcome {
    PluginOutcome::Review {
        offer: Some(u64::MAX),
        review: Box::new(PluginReview::Uninstall {
            target: target(name),
            release: "1.0.0".into(),
            kept_sources: KeptSources::CopyUnusable {},
            falls_back: None,
            dependents: vec![],
            refreshes: vec![],
            unchecked: vec![],
        }),
        updated_panels: None,
    }
}

#[test]
fn a_plugin_request_ends_with_its_session() {
    let mut rig = rig();
    let host = rig.host.clone();
    connect(&mut rig.peer, &host);
    let expected = rig.session(1);
    let stale = ExpectedSession {
        connection_number: DecimalU64(2),
        instance: None,
    };
    let other_instance = ExpectedSession {
        instance: Some("core".into()),
        ..expected.clone()
    };
    for session in [&stale, &other_instance] {
        assert_eq!(
            rig.service
                .manage_plugins(&host, session, PluginOp::List {}),
            Err(ManagementSendError::SessionChanged),
        );
    }

    let commit = rig.enqueue(&expected, PluginOp::Confirm { offer: 7 });
    let list = rig.enqueue(&expected, PluginOp::List {});
    rig.peer.shutdown(Shutdown::Both).unwrap();
    for request in [commit, list] {
        rig.expect_reply(&expected, request, Err(ManagementFailure::Disconnected));
    }

    connect(&mut rig.reconnected, &host);
    let current = rig.session(2);
    assert_eq!(
        rig.service
            .manage_plugins(&host, &expected, PluginOp::Confirm { offer: 7 }),
        Err(ManagementSendError::SessionChanged),
    );
    std::mem::swap(&mut rig.peer, &mut rig.reconnected);
    // The first message on the new link is the new request: the lost commit isn't sent again.
    let request = rig.enqueue(&current, PluginOp::List {});
    assert!(request.0 > list.0);
    answer(&mut rig.peer, commit, done());
    answer(&mut rig.peer, list, listed());
    answer(&mut rig.peer, request, listed());
    rig.expect_reply(&current, request, Ok(listed()));

    rig.service.stop();
    assert!(rig.replies.try_recv().is_err());
}

#[test]
fn a_reply_must_answer_its_request() {
    let mut rig = rig();
    let host = rig.host.clone();
    connect(&mut rig.peer, &host);
    let expected = rig.session(1);
    let uninstall = PluginOp::Preview {
        of: PluginPreview::Uninstall {
            target: target("github"),
        },
    };
    let malformed = || Err(ManagementFailure::MalformedReply);

    for (op, result) in [
        (PluginOp::List {}, done()),
        (PluginOp::List {}, PluginOutcome::Unknown {}),
        (PluginOp::Confirm { offer: 1 }, listed()),
        (PluginOp::ApprovePanels { panels: vec![] }, done()),
        (PluginOp::Confirm { offer: 1 }, approved()),
        (uninstall.clone(), uninstall_review("linear")),
        (
            PluginOp::Preview {
                of: PluginPreview::Sources {
                    target: target("github"),
                },
            },
            uninstall_review("github"),
        ),
        (
            PluginOp::Preview {
                of: PluginPreview::Folder {
                    folder: "/work".into(),
                },
            },
            uninstall_review("github"),
        ),
    ] {
        let request = rig.enqueue(&expected, op);
        answer(&mut rig.peer, request, result);
        rig.expect_reply(&expected, request, malformed());
    }

    let refused = PluginOutcome::Refused {
        code: PluginRefusalCode::Busy,
        message: None,
    };
    for (op, result) in [
        (uninstall, uninstall_review("github")),
        (PluginOp::Confirm { offer: 1 }, PluginOutcome::Unknown {}),
        (PluginOp::Confirm { offer: 1 }, refused),
        (PluginOp::ApprovePanels { panels: vec![] }, approved()),
        (
            PluginOp::ApprovePanels { panels: vec![] },
            PluginOutcome::Unknown {},
        ),
    ] {
        let request = rig.enqueue(&expected, op);
        answer(&mut rig.peer, request, result.clone());
        rig.expect_reply(&expected, request, Ok(result));
    }

    // A space result can't settle a plugin request.
    let request = rig.enqueue(&expected, PluginOp::List {});
    send(
        &mut rig.peer,
        DaemonMessage::SpaceManagementResult(SpaceManagementResult {
            request,
            result: SpaceManagementOutcome::Inventory { spaces: vec![] },
        }),
    );
    answer(&mut rig.peer, request, listed());
    rig.expect_reply(&expected, request, Ok(listed()));

    // Neither a body the decoder refuses nor a daemon error ends the session.
    let request = rig.enqueue(&expected, PluginOp::List {});
    raw_control(
        &mut rig.peer,
        &format!(
            r#"{{"type":"plugin_management_result","request":{},"result":null}}"#,
            request.0
        ),
    );
    rig.expect_reply(&expected, request, malformed());
    let request = rig.enqueue(&expected, PluginOp::List {});
    send(
        &mut rig.peer,
        DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: "no".into(),
            request: Some(request),
            attachment: None,
        }),
    );
    rig.expect_reply(
        &expected,
        request,
        Err(ManagementFailure::Daemon {
            code: ErrorCode::Internal,
            message: "no".into(),
        }),
    );
    let request = rig.enqueue(&expected, PluginOp::List {});
    answer(&mut rig.peer, request, listed());
    rig.expect_reply(&expected, request, Ok(listed()));
    rig.service.stop();
}

#[test]
fn a_malformed_reply_settles_only_a_request_of_its_kind() {
    let mut rig = rig();
    let host = rig.host.clone();
    connect_to(
        &mut rig.peer,
        &host,
        BackendInfo {
            id: "herdr-core".into(),
            instance: Some("core".into()),
            version: None,
        },
    );
    let expected = ExpectedSession {
        instance: Some("core".into()),
        ..rig.session(1)
    };
    let malformed = |kind: &str, request: RequestId| {
        format!(
            r#"{{"type":"{kind}_management_result","request":{},"result":null}}"#,
            request.0
        )
    };

    let plugin = rig.enqueue(&expected, PluginOp::List {});
    let space = rig
        .service
        .manage_spaces(&host, &expected, SpaceManagementOp::Inventory {})
        .unwrap();
    assert!(matches!(
        recv(&mut rig.peer),
        ClientMessage::SpaceManagement(SpaceManagement { request, .. }) if request == space
    ));
    // Each names the other kind's request.
    raw_control(&mut rig.peer, &malformed("space", plugin));
    raw_control(&mut rig.peer, &malformed("plugin", space));

    answer(&mut rig.peer, plugin, listed());
    rig.expect_reply(&expected, plugin, Ok(listed()));
    send(
        &mut rig.peer,
        DaemonMessage::SpaceManagementResult(SpaceManagementResult {
            request: space,
            result: SpaceManagementOutcome::Inventory { spaces: vec![] },
        }),
    );
    assert_eq!(
        rig.space_replies.recv_timeout(WAIT).unwrap(),
        ManagementReply {
            host_id: host.clone(),
            connection_number: expected.connection_number,
            request: space,
            outcome: Ok(SpaceManagementOutcome::Inventory { spaces: vec![] }),
        }
    );

    // Its own kind does settle it.
    let space = rig
        .service
        .manage_spaces(&host, &expected, SpaceManagementOp::Inventory {})
        .unwrap();
    recv(&mut rig.peer);
    raw_control(&mut rig.peer, &malformed("space", space));
    let reply = rig.space_replies.recv_timeout(WAIT).unwrap();
    assert_eq!(reply.request, space);
    assert_eq!(reply.outcome, Err(ManagementFailure::MalformedReply));
    rig.service.stop();
}

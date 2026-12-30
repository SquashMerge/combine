//! The desktop router against isolated duplex peers. Neither the local socket path nor
//! the configured SSH destination is opened.

use std::collections::VecDeque;
use std::fs;
use std::io::Write;
use std::net::Shutdown;
use std::os::unix::net::UnixStream;
use std::sync::{mpsc, Arc, Mutex};
use std::time::Duration;

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::link::{
    ticking_reader, ConnectError, Connector, ExitInfo, ExitReport, FailureText, Link,
};
use combine_app::hosts::model::{DecimalU64, ExpectedSession, HostView, HostsSnapshot};
use combine_app::hosts::outbound::{ManagementFailure, ManagementReply, ManagementSendError};
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink, SpaceManagementSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
    ErrorCode, HostId, LayoutSnapshot, ManagedSpace, RequestId, SpaceManagement,
    SpaceManagementOp as Op, SpaceManagementOutcome as ResultBody, SpaceManagementResult, TermId,
    Terminals,
};
use combined::testing::ShortTempDir;

const LOCAL: &str = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
const REMOTE: &str = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";
const WAIT: Duration = Duration::from_secs(5);

struct Sink {
    snapshots: mpsc::Sender<HostsSnapshot>,
    management: mpsc::Sender<ManagementReply>,
}

impl SnapshotSink for Sink {
    fn publish(&self, snapshot: &HostsSnapshot) {
        let _ = self.snapshots.send(snapshot.clone());
    }
}

impl SpaceManagementSink for Sink {
    fn management_reply(&self, reply: ManagementReply) {
        self.management.send(reply).unwrap();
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

fn recv(peer: &mut UnixStream) -> ClientMessage {
    read_message(peer).unwrap().expect("peer closed")
}

fn send(peer: &mut UnixStream, message: DaemonMessage) {
    write_message(peer, &message).unwrap();
}

fn receipt(peer: &mut UnixStream, request: RequestId, result: ResultBody) {
    send(
        peer,
        DaemonMessage::SpaceManagementResult(SpaceManagementResult { request, result }),
    );
}

fn raw_control(peer: &mut UnixStream, body: &str) {
    let size = u32::try_from(body.len() + 1).unwrap();
    peer.write_all(&size.to_be_bytes()).unwrap();
    peer.write_all(&[1]).unwrap();
    peer.write_all(body.as_bytes()).unwrap();
}

fn handshake(peer: &mut UnixStream, host: &HostId) -> RequestId {
    daemon_handshake(&mut peer.try_clone().unwrap(), peer, host).unwrap();
    let ClientMessage::WatchTerminals(watch) = recv(peer) else {
        panic!("expected terminal watch");
    };
    watch.request
}

fn backend(peer: &mut UnixStream, request: Option<RequestId>, id: &str, pin: Option<&str>) {
    send(
        peer,
        DaemonMessage::Terminals(Terminals {
            request,
            spaces: vec![],
            terminals: vec![],
            backend: BackendInfo {
                id: id.into(),
                instance: pin.map(str::to_owned),
                version: None,
            },
            daemon_version: None,
        }),
    );
}

fn session(
    snapshots: &mpsc::Receiver<HostsSnapshot>,
    host: &HostId,
    matches: impl Fn(&HostView) -> bool,
) -> ExpectedSession {
    loop {
        let snapshot = snapshots.recv_timeout(WAIT).expect("host snapshot");
        if let Some(view) = snapshot
            .hosts
            .iter()
            .find(|view| view.host_id.as_ref() == Some(host) && view.spaces_live && matches(view))
        {
            return ExpectedSession {
                connection_number: view.connection_number,
                instance: view.backend.as_ref().unwrap().instance.clone(),
            };
        }
    }
}

#[test]
fn native_session_routing() {
    let data = ShortTempDir::new();
    fs::write(
        data.path().join("hosts.json"),
        r#"{"version":1,"hosts":[
        {"name":"local","socket":"/unused/combined.sock"},
        {"name":"remote","ssh":"user@example.test","combined_path":"/opt/combined"}
    ]}"#,
    )
    .unwrap();
    let (local_link, mut local) = pair();
    let (remote_link, mut remote) = pair();
    let (retry_link, mut reconnected) = pair();
    let local_links = Arc::new(PeerLinks(Mutex::new([local_link].into())));
    let remote_links = Arc::new(PeerLinks(Mutex::new([remote_link, retry_link].into())));
    let (snapshots, snapshot_rx) = mpsc::channel();
    let (management, reply_rx) = mpsc::channel();
    let sink = Arc::new(Sink {
        snapshots,
        management,
    });
    let mut deps = ServiceDeps::system(sink.clone(), sink.clone(), sink.clone());
    deps.connector_for = Box::new(move |host| match &host.transport {
        Transport::Local { .. } => local_links.clone(),
        Transport::Ssh { destination, .. } => {
            assert_eq!(destination, "user@example.test");
            remote_links.clone()
        }
    });
    // Burn generation 1 before either host connects. Both public connection numbers start at 1.
    let (tx, _) = mpsc::channel();
    assert_eq!(
        deps.outbound
            .register(&HostId("unused".into()), tx)
            .generation(),
        1
    );
    let service =
        HostsService::start_with_space_management(data.path(), deps, sink.clone(), Some(sink));
    let (local_id, remote_id) = (HostId(LOCAL.into()), HostId(REMOTE.into()));
    let local_watch = handshake(&mut local, &local_id);
    let remote_watch = handshake(&mut remote, &remote_id);
    let inventory = Op::Inventory {};
    let not_ready = ExpectedSession {
        connection_number: DecimalU64(1),
        instance: None,
    };
    assert_eq!(
        service.manage_spaces(&remote_id, &not_ready, inventory.clone()),
        Err(ManagementSendError::SessionChanged),
    );
    backend(
        &mut local,
        Some(local_watch),
        "herdr-core",
        Some("local-core"),
    );
    backend(&mut remote, Some(remote_watch), "herdr-core", None);
    let unpinned = session(&snapshot_rx, &remote_id, |h| {
        h.backend.as_ref().unwrap().instance.is_none()
    });
    assert_eq!(unpinned, not_ready);
    assert_eq!(
        service.manage_spaces(&remote_id, &unpinned, inventory.clone()),
        Err(ManagementSendError::InstanceUnavailable),
    );
    backend(&mut remote, None, "fake", Some("fake-instance"));
    let unsupported = session(&snapshot_rx, &remote_id, |h| {
        h.backend.as_ref().unwrap().id == "fake"
    });
    assert_eq!(
        service.manage_spaces(&remote_id, &unsupported, inventory.clone()),
        Err(ManagementSendError::UnsupportedHost),
    );

    backend(
        &mut remote,
        None,
        "herdr-core ",
        Some("normalized-label-core"),
    );
    let normalized_label = session(&snapshot_rx, &remote_id, |h| {
        let backend = h.backend.as_ref().unwrap();
        backend.id == "herdr-core" && backend.instance.as_deref() == Some("normalized-label-core")
    });
    assert_eq!(
        service.manage_spaces(&remote_id, &normalized_label, inventory.clone()),
        Err(ManagementSendError::UnsupportedHost),
        "a display label cannot authorize management",
    );

    backend(&mut remote, None, "herdr-core", Some("remote-core"));
    let expected = session(&snapshot_rx, &remote_id, |h| {
        h.backend.as_ref().unwrap().instance.as_deref() == Some("remote-core")
    });
    assert_eq!(expected.connection_number.0, 1);
    let wrong_number = ExpectedSession {
        connection_number: DecimalU64(2),
        ..expected.clone()
    };
    let wrong_pin = ExpectedSession {
        instance: Some("local-core".into()),
        ..expected.clone()
    };
    for (host, session) in [
        (remote_id.clone(), wrong_number),
        (remote_id.clone(), wrong_pin),
        (local_id.clone(), expected.clone()),
        (HostId("unknown".into()), expected.clone()),
    ] {
        assert_eq!(
            service.manage_spaces(&host, &session, inventory.clone()),
            Err(ManagementSendError::SessionChanged),
        );
    }

    let enqueue = |peer: &mut UnixStream, session: &ExpectedSession, op: Op| {
        let request = service
            .manage_spaces(&remote_id, session, op.clone())
            .unwrap();
        assert_eq!(
            recv(peer),
            ClientMessage::SpaceManagement(SpaceManagement {
                request,
                host_id: remote_id.clone(),
                instance: "remote-core".into(),
                op,
            }),
        );
        request
    };
    let expect_reply = |session: &ExpectedSession, request, outcome| {
        assert_eq!(
            reply_rx.recv_timeout(WAIT).unwrap(),
            ManagementReply {
                host_id: remote_id.clone(),
                connection_number: session.connection_number,
                request,
                outcome,
            }
        );
    };
    let empty = ResultBody::Inventory { spaces: vec![] };
    let request = enqueue(&mut remote, &expected, inventory.clone());
    assert_eq!(
        request,
        RequestId(remote_watch.0 + 1),
        "refused invokes did not consume a request ID"
    );
    receipt(&mut local, request, empty.clone());
    backend(&mut local, None, "herdr-core", Some("local-barrier"));
    session(&snapshot_rx, &local_id, |h| {
        h.backend.as_ref().unwrap().instance.as_deref() == Some("local-barrier")
    });
    assert!(
        reply_rx.try_recv().is_err(),
        "another host could settle the remote request"
    );
    raw_control(
        &mut remote,
        &format!(
            r#"{{"type":"space_management_result","request":{},"request":{},"result":null}}"#,
            request.0, request.0
        ),
    );
    receipt(&mut remote, request, empty.clone());
    expect_reply(&expected, request, Ok(empty.clone()));

    let space = ManagedSpace {
        id: "sp1".into(),
        name: "work".into(),
        folder: "/work".into(),
    };
    let term = TermId("hc:t2".into());
    let offer = u64::MAX;
    let created_ms = 9_007_199_254_740_993;
    let close = Op::Close {
        space: space.id.clone(),
        offer,
    };
    for (op, result) in [
        (
            Op::Browse {
                path: space.folder.clone(),
            },
            ResultBody::Directory {
                path: space.folder.clone(),
                parent: Some("/".into()),
                entries: vec![],
                truncated: false,
            },
        ),
        (
            Op::Browse { path: "~".into() },
            ResultBody::Directory {
                path: "/Users/ada".into(),
                parent: Some("/Users".into()),
                entries: vec![],
                truncated: false,
            },
        ),
        (
            Op::Create {
                folder: space.folder.clone(),
                name: space.name.clone(),
            },
            ResultBody::Created {
                space: space.clone(),
                terminal: term.clone(),
            },
        ),
        (
            Op::PreviewClose {
                space: space.id.clone(),
            },
            ResultBody::ClosePreview {
                offer,
                space: space.clone(),
                terminals: vec![],
                dependents: vec![],
            },
        ),
        (
            close.clone(),
            ResultBody::Closed {
                space: space.clone(),
                ended_count: 0,
            },
        ),
        (
            Op::InspectSpace {
                space: space.id.clone(),
            },
            ResultBody::SpaceInspection {
                space: space.clone(),
                empty: true,
                offer: Some(offer),
            },
        ),
        (
            Op::StartShell {
                space: space.id.clone(),
                offer,
            },
            ResultBody::ShellStarted {
                space: space.clone(),
                terminal: term.clone(),
            },
        ),
        (
            Op::CheckEndRecovery {
                terminal: term.clone(),
                created_ms,
            },
            ResultBody::EndRecovery {
                terminal: term.clone(),
                created_ms,
                current: true,
            },
        ),
        (
            Op::PreviewEndRecovery {
                terminal: term.clone(),
                created_ms,
            },
            ResultBody::EndRecoveryPreview {
                terminal: term.clone(),
                offer,
                dependents: vec![],
            },
        ),
        (
            Op::ConfirmEndRecovery {
                terminal: term.clone(),
                folder: space.folder.clone(),
                offer,
            },
            ResultBody::EndRecoveryResult {
                terminal: term,
                ended: true,
            },
        ),
    ] {
        let request = enqueue(&mut remote, &expected, op);
        receipt(&mut remote, request, result.clone());
        expect_reply(&expected, request, Ok(result));
    }

    for op in [inventory.clone(), close.clone()] {
        let request = enqueue(&mut remote, &expected, op);
        raw_control(
            &mut remote,
            &format!(
                r#"{{"type":"space_management_result","request":{},"result":null}}"#,
                request.0
            ),
        );
        expect_reply(&expected, request, Err(ManagementFailure::MalformedReply));
    }
    let request = enqueue(&mut remote, &expected, close.clone());
    receipt(
        &mut remote,
        request,
        ResultBody::Closed {
            space: ManagedSpace {
                id: "other".into(),
                ..space.clone()
            },
            ended_count: 0,
        },
    );
    expect_reply(&expected, request, Err(ManagementFailure::MalformedReply));

    let abandoned = enqueue(&mut remote, &expected, close);
    let kept = enqueue(&mut remote, &expected, inventory.clone());
    remote.shutdown(Shutdown::Both).unwrap();
    for request in [abandoned, kept] {
        expect_reply(&expected, request, Err(ManagementFailure::Disconnected));
    }
    let retry_watch = handshake(&mut reconnected, &remote_id);
    backend(
        &mut reconnected,
        Some(retry_watch),
        "herdr-core",
        Some("remote-core"),
    );
    let current = session(&snapshot_rx, &remote_id, |h| h.connection_number.0 == 2);
    assert_eq!(
        service.manage_spaces(&remote_id, &expected, inventory.clone()),
        Err(ManagementSendError::SessionChanged),
    );
    let request = enqueue(&mut reconnected, &current, inventory);
    assert_eq!(
        request,
        RequestId(retry_watch.0 + 1),
        "no replay or stale enqueue"
    );
    receipt(
        &mut reconnected,
        abandoned,
        ResultBody::Closed {
            space,
            ended_count: 0,
        },
    );
    receipt(&mut reconnected, kept, empty.clone());
    receipt(&mut reconnected, request, empty.clone());
    expect_reply(&current, request, Ok(empty));

    service.stop();
    assert_eq!(read_message::<ClientMessage, _>(&mut local).unwrap(), None);
    assert!(reply_rx.try_recv().is_err());
}

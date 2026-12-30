//! App URLs of an in-process daemon (#520): the app's real host connections and forward, for the
//! tests of the forward alone and of a page that goes through it.
//!
//! The "host" is this Mac, where the program has the port already. So a URL's port is one nobody
//! has, the app listens there, and what goes to the daemon names the program's port instead, which
//! the settings list with the URL.

use std::collections::BTreeMap;
use std::fs;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::forward::service::{
    ForwardQueue, ForwardService, FromHost, HostReports, Hosts, WaySink,
};
use combine_app::hosts::app_urls::AppUrlTraffic;
use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::HostsSnapshot;
use combine_app::hosts::outbound::{Outbound, RequestKind};
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_protocol::{
    AppUrl, AppUrls, ApproveAppUrl, ClientMessage, ErrorCode, HostId, LayoutSnapshot, RequestId,
    StartForward, WatchLayout,
};

use super::{write_hosts, PanelDaemon, ScratchDir};

const DEADLINE: Duration = Duration::from_secs(30);

struct NoSpawns;
impl SpawnSink for NoSpawns {
    fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
}
struct NoTerminals;
impl TerminalSink for NoTerminals {
    fn deliver(&self, _: StreamId, _: StreamDelivery<'_>) {}
}
struct NoSnapshots;
impl SnapshotSink for NoSnapshots {
    fn publish(&self, _: &HostsSnapshot) {}
}

/// Hands the ways what the app's own sink hands them.
struct ToWays {
    ways: HostReports,
    lists: Mutex<Sender<AppUrls>>,
}

impl LayoutSink for ToWays {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}

    fn app_urls(&self, host: &HostId, session: u64, traffic: AppUrlTraffic) {
        let said = match traffic {
            AppUrlTraffic::List(list) => {
                let _ = self.lists.lock().unwrap().send(list);
                return;
            }
            AppUrlTraffic::Connected => FromHost::Connected,
            AppUrlTraffic::Disconnected => FromHost::Disconnected,
            AppUrlTraffic::ForwardStarted(request) => FromHost::Started(request),
            AppUrlTraffic::ForwardEnded(ended) => FromHost::Ended(ended),
            AppUrlTraffic::Data(data) => FromHost::Data(data),
            AppUrlTraffic::Room(room) => FromHost::Room(room),
            AppUrlTraffic::Arrived(bytes) => FromHost::Arrived(bytes),
            AppUrlTraffic::ProgramEnded(stream) => FromHost::ProgramEnded(stream),
            AppUrlTraffic::Closed(closed) => FromHost::Closed(closed),
            AppUrlTraffic::Error {
                request,
                code,
                message,
            } => FromHost::Refused {
                request,
                code,
                message,
            },
            AppUrlTraffic::Saved { .. } | AppUrlTraffic::Approved(_) => return,
        };
        self.ways.send(host, session, said);
    }
}

/// The app's port, and the program's that stands for it on the "host".
pub type Ports = BTreeMap<u16, u16>;

/// The app's requests, with the program's port for the one that was asked for.
struct ToHosts {
    outbound: Arc<OnceLock<Arc<Outbound>>>,
    ports: Ports,
    host: HostId,
    strangers: Strangers,
}

/// What another host was told, which the test plays itself. It is asked for a way with the number
/// that this gives.
#[derive(Clone, Default)]
pub struct Strangers(Arc<Mutex<Vec<ClientMessage>>>);

impl Strangers {
    pub const ASKED: RequestId = RequestId(9);

    #[allow(dead_code)]
    pub fn told(&self) -> Vec<ClientMessage> {
        self.0.lock().unwrap().clone()
    }
}

impl Hosts for ToHosts {
    fn is_this_mac(&self, _: &HostId) -> bool {
        false
    }
    fn start(&self, host: &HostId, session: u64, space: &str, app: &AppUrl) -> Option<RequestId> {
        if *host != self.host {
            return Some(Strangers::ASKED);
        }
        let message = |request| {
            ClientMessage::StartForward(StartForward {
                request,
                space: space.to_owned(),
                url: app.url.clone(),
                ports: self.ports.values().copied().collect(),
            })
        };
        let outbound = self.outbound.get()?;
        let asked = outbound.ask_in(host, session, RequestKind::AppUrl, message);
        asked.ok()
    }
    fn send(&self, host: &HostId, session: u64, message: ClientMessage) -> bool {
        if *host != self.host {
            self.strangers.0.lock().unwrap().push(message);
            return true;
        }
        let message = match message {
            ClientMessage::OpenStream(mut open) => {
                open.port = self.ports[&open.port];
                ClientMessage::OpenStream(open)
            }
            other => other,
        };
        let outbound = self.outbound.get();
        outbound.is_some_and(|outbound| outbound.send_in(host, session, message).is_ok())
    }
}

/// Puts `urls` in the project's settings, each with the programs' ports, as a checkout does.
pub fn check_out(daemon: &PanelDaemon, urls: &[AppUrl], ports: &Ports) {
    let dir = daemon.work().join(".workspace");
    fs::create_dir_all(&dir).unwrap();
    let ports: Vec<u16> = ports.values().copied().collect();
    let entry =
        |app: &AppUrl| serde_json::json!({ "name": app.name, "url": app.url, "ports": ports });
    let urls: Vec<_> = urls.iter().map(entry).collect();
    let text = serde_json::json!({ "version": 1, "app_urls": urls }).to_string();
    fs::write(dir.join("settings.json"), text).unwrap();
}

/// Connects the app's real host service to a daemon that runs. `sink` gets what the daemon says.
pub fn connect(
    scratch: &ScratchDir,
    daemon: &PanelDaemon,
    sink: Arc<dyn LayoutSink>,
) -> HostsService {
    let folder = scratch.path.join("client");
    write_hosts(
        &folder,
        serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
    );
    let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
    deps.connector_for = Box::new(|host| match &host.transport {
        Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
            socket.clone(),
            SocketGuardEnv::from_process(),
        )),
        Transport::Ssh { .. } => panic!("this test never runs ssh"),
    });
    HostsService::start(&folder, deps, Arc::new(NoSnapshots))
}

/// Asks for the daemon's space once the host is there.
pub fn watch(service: &HostsService, daemon: &PanelDaemon) {
    let end = Instant::now() + DEADLINE;
    loop {
        let message = |request| {
            let space = daemon.space().0;
            ClientMessage::WatchLayout(WatchLayout { request, space })
        };
        let outbound = service.outbound();
        if outbound
            .send(&daemon.host_id, RequestKind::Layout, message)
            .is_ok()
        {
            return;
        }
        assert!(Instant::now() < end, "the host never came");
        thread::sleep(Duration::from_millis(20));
    }
}

/// The app's side of a daemon: its connection, and the forward over it.
pub struct Client {
    pub service: HostsService,
    pub ways: Arc<ForwardService>,
    pub lists: Receiver<AppUrls>,
    /// For what another host says.
    #[allow(dead_code)]
    pub reports: HostReports,
    #[allow(dead_code)]
    pub strangers: Strangers,
    host: HostId,
    space: String,
    ports: Ports,
}

impl Client {
    /// Connects to a daemon that runs, and watches its project's space.
    pub fn new(scratch: &ScratchDir, daemon: &PanelDaemon, ports: Ports, news: WaySink) -> Client {
        let queue = ForwardQueue::default();
        let (reports, strangers) = (queue.hosts(), Strangers::default());
        let (lists_tx, lists) = mpsc::channel();
        let sink = Arc::new(ToWays {
            ways: queue.hosts(),
            lists: Mutex::new(lists_tx),
        });
        let outbound = Arc::new(OnceLock::new());
        let hosts = ToHosts {
            outbound: Arc::clone(&outbound),
            ports: ports.clone(),
            host: daemon.host_id.clone(),
            strangers: strangers.clone(),
        };
        let ways = Arc::new(ForwardService::start(queue, Arc::new(hosts), news));
        let service = connect(scratch, daemon, sink);
        assert!(outbound.set(service.outbound()).is_ok());
        watch(&service, daemon);
        Client {
            service,
            ways,
            lists,
            reports,
            strangers,
            host: daemon.host_id.clone(),
            space: daemon.space().0,
            ports,
        }
    }

    /// Waits for a list of `count` URLs that all are, or all aren't, allowed.
    pub fn listed(&self, count: usize, allowed: bool) {
        loop {
            let list = self.lists.recv_timeout(DEADLINE).expect("the app URLs");
            if list.urls.len() == count && list.urls.iter().all(|url| url.allowed == allowed) {
                return;
            }
        }
    }

    /// The user's click on the card of `app`.
    pub fn approve(&self, app: &AppUrl) {
        let message = |request| {
            ClientMessage::ApproveAppUrl(ApproveAppUrl {
                request,
                space: self.space.clone(),
                url: app.url.clone(),
                ports: self.ports.values().copied().collect(),
            })
        };
        let outbound = self.service.outbound();
        outbound
            .send(&self.host, RequestKind::AppUrl, message)
            .unwrap();
    }
}

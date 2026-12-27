//! A web page's version on its way from a daemon to the app: the real hosts and pages services
//! against an in-process daemon on real project folders. A stand-in for the web engine notes what
//! it was given to show. No ssh, no network listener, no window and no herdr-core.

mod support;

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use combine_app::hosts::attachments::{StreamDelivery, StreamId, TerminalSink};
use combine_app::hosts::config::Transport;
use combine_app::hosts::local::{LocalSocketConnector, SocketGuardEnv};
use combine_app::hosts::model::HostsSnapshot;
use combine_app::hosts::outbound::{Outbound, RequestKind};
use combine_app::hosts::panels::SessionPanels;
use combine_app::hosts::service::{HostsService, ServiceDeps, SnapshotSink};
use combine_app::hosts::session::LayoutSink;
use combine_app::hosts::spawn::{SpawnReply, SpawnSink};
use combine_app::hosts::web_pages::PageTraffic;
use combine_app::pages::address::{PageRef, StoreId};
use combine_app::pages::engine::{
    Engine, EngineEvent, NotSupported, PageContent, Place, ViewEvent, ViewId,
};
use combine_app::pages::fetch::Ask;
use combine_app::pages::service::{
    Decision, EngineReports, FromHost, HostReports, Link, PageEvent, PageSink, PageState,
    PagesDirs, PagesQueue, PagesService,
};
use combine_protocol::{
    AllowPageChanges, ClientMessage, ErrorCode, HostId, LayoutSnapshot, PageVersion, Panels,
    ReadPageFile, RequestId, WatchLayout,
};
use support::{write_hosts, PanelDaemon, ScratchDir};

const HOST: &str = "00000000-0000-4000-8000-000000000458";
const PAGE: &str = "map";
const DEADLINE: Duration = Duration::from_secs(30);
/// Far more than a socket holds, so that a connection ends with most of it still to come.
const BIG: usize = 8 * 1024 * 1024;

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

/// Holds the client's reader at the first part of a file, for the test to end the connection.
struct Hold {
    reached: Sender<()>,
    go_on: Receiver<()>,
}

/// Hands the pages what the app's own sink hands them.
struct ToPages {
    pages: HostReports,
    hold: Mutex<Option<Hold>>,
    lists: Sender<Panels>,
}

impl LayoutSink for ToPages {
    fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
    fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
    fn layout_disconnected(&self, _: &HostId) {}

    fn session_panels(&self, host: &HostId, session: u64, event: SessionPanels) {
        if let SessionPanels::List(list) = event {
            let _ = self.lists.send(list.clone());
            self.pages.send(host, session, FromHost::Panels(list));
        }
    }

    fn page_traffic(&self, host: &HostId, session: u64, traffic: PageTraffic) {
        let is_part = matches!(traffic, PageTraffic::Data(_));
        self.pages.send(
            host,
            session,
            match traffic {
                PageTraffic::Connected => FromHost::Connected,
                PageTraffic::Disconnected => FromHost::Disconnected,
                PageTraffic::Changed(change) => FromHost::Changed(change),
                PageTraffic::Files(files) => FromHost::Files(files),
                PageTraffic::Problem(problem) => FromHost::Problem(problem),
                PageTraffic::Data(data) => FromHost::Data(data),
                PageTraffic::Decided(request) => FromHost::Decided(request),
                PageTraffic::Error {
                    request,
                    code,
                    message,
                } => FromHost::Error {
                    request,
                    code,
                    message,
                },
            },
        );
        if is_part {
            if let Some(hold) = self.hold.lock().unwrap().take() {
                let _ = hold.reached.send(());
                let _ = hold.go_on.recv_timeout(DEADLINE);
            }
        }
    }
}

struct ToHosts(Arc<OnceLock<Arc<Outbound>>>);

impl Link for ToHosts {
    fn ask(&self, ask: &Ask) -> Option<RequestId> {
        let (Ask::Version { page, .. } | Ask::File { page, .. }) = ask;
        let message = |request| match ask.clone() {
            Ask::Version { page, version } => ClientMessage::PageVersion(PageVersion {
                request,
                space: page.space,
                panel: page.panel,
                version,
            }),
            Ask::File {
                page,
                version,
                path,
            } => ClientMessage::ReadPageFile(ReadPageFile {
                request,
                space: page.space,
                panel: page.panel,
                version,
                path,
            }),
        };
        let outbound = self.0.get()?;
        outbound.send(&page.host, RequestKind::Page, message).ok()
    }

    fn decide(&self, _: &PageRef, _: &Decision) -> Option<RequestId> {
        None
    }
}

struct Events(Sender<PageEvent>);
impl PageSink for Events {
    fn page(&self, event: PageEvent) {
        let _ = self.0.send(event);
    }
}

/// Shows nothing, and notes the pages it was given.
struct Shown {
    pages: Sender<PageContent>,
    reports: EngineReports,
}
impl Engine for Shown {
    fn supported(&self) -> Result<(), NotSupported> {
        Ok(())
    }
    fn open(&self, view: ViewId, content: PageContent, _: Place, _: bool) {
        let _ = self.pages.send(content);
        self.reports
            .send(EngineEvent::View(view, ViewEvent::Loaded));
    }
    fn place(&self, _: ViewId, _: Place) {}
    fn show(&self, _: ViewId, _: bool) {}
    fn focus(&self, _: Option<ViewId>) {}
    fn close(&self, _: ViewId) {}
    fn delete(&self, _: StoreId) {}
}

struct Rig {
    daemon: PanelDaemon,
    service: HostsService,
    pages: PagesService,
    lists: Receiver<Panels>,
    events: Receiver<PageEvent>,
    shown: Receiver<PageContent>,
    reached: Receiver<()>,
    go_on: Sender<()>,
    _scratch: ScratchDir,
}

/// A page's two files, filled with `letter`.
fn files(letter: char) -> BTreeMap<&'static str, Vec<u8>> {
    let big = letter.to_string().repeat(BIG).into_bytes();
    BTreeMap::from([("big.js", big), ("index.html", letter.to_string().into())])
}

impl Rig {
    /// A page the user let load, and a client that watches its space.
    fn new() -> Rig {
        let scratch = ScratchDir::new();
        let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
        daemon.keep_trust();
        write(&daemon, 'a');
        fs::write(
            panel(&daemon).join("panel.json"),
            r#"{"version":1,"renderer":"web","hosts":[]}"#,
        )
        .unwrap();
        daemon.start();
        let client = scratch.path.join("client");
        write_hosts(
            &client,
            serde_json::json!([{ "name": "core", "socket": daemon.checked_socket() }]),
        );

        let queue = PagesQueue::default();
        let (reached_tx, reached) = mpsc::channel();
        let (go_on, go_on_rx) = mpsc::channel();
        let (lists_tx, lists) = mpsc::channel();
        let sink = Arc::new(ToPages {
            pages: queue.hosts(),
            hold: Mutex::new(Some(Hold {
                reached: reached_tx,
                go_on: go_on_rx,
            })),
            lists: lists_tx,
        });
        let outbound = Arc::new(OnceLock::new());
        let (events_tx, events) = mpsc::channel();
        let (shown_tx, shown) = mpsc::channel();
        let engine = Shown {
            pages: shown_tx,
            reports: queue.engine(),
        };
        let pages = PagesService::start(
            queue,
            &PagesDirs {
                cache: client.join("files"),
                stores: client.join("stores.json"),
            },
            Box::new(ToHosts(Arc::clone(&outbound))),
            Box::new(Events(events_tx)),
            Box::new(engine),
        );
        pages.app_loaded();
        let mut deps = ServiceDeps::system(sink, Arc::new(NoSpawns), Arc::new(NoTerminals));
        deps.connector_for = Box::new(|host| match &host.transport {
            Transport::Local { socket } => Arc::new(LocalSocketConnector::new(
                socket.clone(),
                SocketGuardEnv::from_process(),
            )),
            Transport::Ssh { .. } => panic!("this test never runs ssh"),
        });
        let service = HostsService::start(&client, deps, Arc::new(NoSnapshots));
        assert!(outbound.set(service.outbound()).is_ok());
        let rig = Rig {
            daemon,
            service,
            pages,
            lists,
            events,
            shown,
            reached,
            go_on,
            _scratch: scratch,
        };
        let version = rig.version_after(None);
        rig.send(|request, space| {
            ClientMessage::AllowPageChanges(AllowPageChanges {
                request,
                space,
                panel: PAGE.to_owned(),
                version: version.clone(),
            })
        });
        rig
    }

    fn page(&self) -> PageRef {
        PageRef {
            host: self.daemon.host_id.clone(),
            space: self.daemon.space().0,
            panel: PAGE.to_owned(),
        }
    }

    /// Sends a message as soon as the host is connected.
    fn send(&self, message: impl Fn(RequestId, String) -> ClientMessage) {
        let end = Instant::now() + DEADLINE;
        let page = self.page();
        while self
            .service
            .outbound()
            .send(&page.host, RequestKind::Layout, |request| {
                message(request, page.space.clone())
            })
            .is_err()
        {
            assert!(Instant::now() < end, "the host doesn't connect");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// Watches the space, and gives the page's version once it is another than `last`.
    fn version_after(&self, last: Option<&str>) -> String {
        let end = Instant::now() + DEADLINE;
        loop {
            self.send(|request, space| ClientMessage::WatchLayout(WatchLayout { request, space }));
            while let Ok(list) = self.lists.recv_timeout(Duration::from_millis(200)) {
                let page = list.panels.iter().find(|panel| panel.id == PAGE);
                let version = page.and_then(|panel| panel.page.as_ref()?.version.clone());
                if let Some(version) = version.filter(|version| Some(version.as_str()) != last) {
                    return version;
                }
            }
            assert!(Instant::now() < end, "no version of the page");
        }
    }

    fn open(&self) {
        let place = Place {
            x: 0.0,
            y: 0.0,
            width: 300.0,
            height: 200.0,
            under: false,
        };
        self.pages.open(self.page(), 1, place, true);
    }

    /// Ends the connection while the page's big file is on its way.
    fn lose(&mut self) {
        self.reached
            .recv_timeout(DEADLINE)
            .expect("a part of the page");
        self.daemon.stop();
        self.go_on.send(()).expect("the reader waits");
        self.wait_for(|state| *state == PageState::Waiting);
    }

    /// Opens the page and waits until it is shown.
    fn up(&self) {
        self.go_on.send(()).expect("the reader is there");
        self.open();
        self.one_page();
    }

    fn wait_for(&self, wanted: impl Fn(&PageState) -> bool) {
        let mut seen = Vec::new();
        while let Ok(event) = self.events.recv_timeout(DEADLINE) {
            if wanted(&event.event) {
                return;
            }
            seen.push(event.event);
        }
        panic!("it only said {seen:?}");
    }

    /// The files of the one page shown.
    fn one_page(&self) -> BTreeMap<&'static str, Vec<u8>> {
        self.wait_for(|state| matches!(state, PageState::Loaded { .. }));
        let shown: Vec<PageContent> = self.shown.try_iter().collect();
        assert_eq!(shown.len(), 1, "a page was shown more than once");
        ["big.js", "index.html"]
            .map(|path| {
                let url = format!("{}/{path}", shown[0].key.origin());
                let answer = shown[0].files.answer(&shown[0].key, "GET", &url, None);
                assert_eq!(answer.status, 200, "{path}");
                (path, answer.body)
            })
            .into()
    }
}

fn panel(daemon: &PanelDaemon) -> PathBuf {
    daemon.work().join(".workspace/panels").join(PAGE)
}

fn write(daemon: &PanelDaemon, letter: char) {
    let page = panel(daemon).join("page");
    fs::create_dir_all(&page).unwrap();
    for (path, bytes) in files(letter) {
        fs::write(page.join(path), bytes).unwrap();
    }
}

/// The version is the one it was.
#[test]
fn a_lost_connection_starts_the_same_version_again() {
    let mut rig = Rig::new();
    rig.open();
    rig.lose();
    assert_eq!(rig.shown.try_iter().count(), 0, "half a page was shown");
    rig.daemon.start();
    rig.version_after(None);
    assert!(rig.one_page() == files('a'), "not the page's files");
}

/// The page changed while the host was away, so nothing of the old version may be left in it.
#[test]
fn a_lost_connection_leaves_nothing_of_the_old_version() {
    let mut rig = Rig::new();
    let old = rig.version_after(None);
    rig.open();
    rig.lose();
    write(&rig.daemon, 'b');
    rig.daemon.start();
    rig.version_after(Some(&old));
    assert!(rig.one_page() == files('b'), "not the new version's files");
}

/// A daemon that just started lists the page before it has read it. That is no word against it.
#[test]
fn a_daemon_that_starts_again_ends_no_page_it_still_allows() {
    let mut rig = Rig::new();
    rig.up();
    for round in 0..6 {
        rig.daemon.stop();
        std::thread::sleep(Duration::from_millis(130 * round));
        rig.daemon.start();
        rig.version_after(None);
        let told = rig.events.recv_timeout(Duration::from_millis(200));
        assert!(told.is_err(), "round {round}: {told:?}");
        assert_eq!(rig.shown.try_iter().count(), 0, "it was loaded anew");
    }
}

/// The client doesn't watch the space, so only the answer to its own question can say so.
#[test]
fn a_page_revoked_and_broken_while_its_daemon_was_down_ends() {
    let mut rig = Rig::new();
    rig.up();
    rig.daemon.stop();
    let trust = rig.daemon.trust_file();
    let text = fs::read_to_string(&trust).unwrap();
    let revoked = text.replace("\"changes\"", "\"revoked\"");
    assert_ne!(text, revoked);
    fs::write(&trust, revoked).unwrap();
    fs::remove_file(panel(&rig.daemon).join("page/index.html")).unwrap();
    rig.daemon.start();
    let told = rig.events.recv_timeout(DEADLINE).expect("it ends");
    assert_eq!(told.event, PageState::NotAllowed);
}

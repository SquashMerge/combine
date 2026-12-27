//! A page service with a host, a sink and an engine a test plays itself.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::Duration;

use combine_protocol::{
    ErrorCode, HostId, PageChanged, PageData, PageFileInfo, PageFiles, PageHosts, PageProblem,
    PageSummary, PanelLifetime, PanelState, PanelSummary, Panels, Renderer, RequestId,
};
use combined::testing::ShortTempDir;

use super::address::{page_version, sha256_hex, PageRef, StoreId};
use super::engine::{Engine, EngineEvent, NotSupported, PageContent, Place, ViewEvent, ViewId};
use super::fetch::Ask;
use super::service::{
    Decision, EngineReports, FromHost, HostReports, Link, PageEvent, PageSink, PageState,
    PagesDirs, PagesQueue, PagesService,
};

const WAIT: Duration = Duration::from_secs(10);

pub fn page(panel: &str) -> PageRef {
    PageRef {
        host: HostId("h".to_owned()),
        space: "/s".to_owned(),
        panel: panel.to_owned(),
    }
}

/// The version of a page that may reach `hosts` and has only an `index.html` with this text.
pub fn version(text: &str, hosts: &[&str]) -> String {
    let hosts = PageHosts::parse(hosts).expect("sites");
    let hash = sha256_hex(text.as_bytes());
    page_version(&hosts, &[("index.html", &hash)]).expect("a version")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Open(ViewId),
    Place(ViewId),
    Show(ViewId, bool),
    Focus(Option<ViewId>),
    Close(ViewId),
    Delete(StoreId),
}

struct FakeEngine {
    unsupported: Option<NotSupported>,
    calls: Sender<(Call, Option<PageContent>)>,
}

impl FakeEngine {
    fn call(&self, call: Call) {
        let _ = self.calls.send((call, None));
    }
}

impl Engine for FakeEngine {
    fn supported(&self) -> Result<(), NotSupported> {
        self.unsupported.map_or(Ok(()), Err)
    }
    fn open(&self, view: ViewId, content: PageContent, _: Place, _: bool) {
        let _ = self.calls.send((Call::Open(view), Some(content)));
    }
    fn place(&self, view: ViewId, _: Place) {
        self.call(Call::Place(view));
    }
    fn show(&self, view: ViewId, visible: bool) {
        self.call(Call::Show(view, visible));
    }
    fn focus(&self, view: Option<ViewId>) {
        self.call(Call::Focus(view));
    }
    fn close(&self, view: ViewId) {
        self.call(Call::Close(view));
    }
    fn delete(&self, store: StoreId) {
        self.call(Call::Delete(store));
    }
}

struct FakeLink {
    next: AtomicU64,
    asks: Sender<(RequestId, Ask)>,
    decisions: Sender<(RequestId, Decision)>,
}

impl Link for FakeLink {
    fn ask(&self, ask: &Ask) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.asks.send((request, ask.clone())).ok()?;
        Some(request)
    }
    fn decide(&self, _: &PageRef, decision: &Decision) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.decisions.send((request, decision.clone())).ok()?;
        Some(request)
    }
}

struct FakeSink(Sender<PageEvent>);

impl PageSink for FakeSink {
    fn page(&self, event: PageEvent) {
        let _ = self.0.send(event);
    }
}

pub struct Rig {
    pub service: PagesService,
    /// The store of the page last opened.
    pub store: StoreId,
    /// The connection the host speaks over.
    session: Cell<u64>,
    /// The key of the page's record, in changes and lists of files.
    pub key: String,
    hosts: HostReports,
    engine: EngineReports,
    calls: Receiver<(Call, Option<PageContent>)>,
    asks: Receiver<(RequestId, Ask)>,
    decisions: Receiver<(RequestId, Decision)>,
    events: Receiver<PageEvent>,
    /// The texts a list promised, by hash.
    texts: RefCell<BTreeMap<String, String>>,
    temp: ShortTempDir,
}

impl Rig {
    pub fn new() -> Rig {
        let rig = Rig::with(None);
        rig.service.app_loaded();
        rig
    }

    pub fn with(unsupported: Option<NotSupported>) -> Rig {
        Rig::at(ShortTempDir::new(), unsupported)
    }

    fn at(temp: ShortTempDir, unsupported: Option<NotSupported>) -> Rig {
        let (call_tx, calls) = mpsc::channel();
        let (ask_tx, asks) = mpsc::channel();
        let (decision_tx, decisions) = mpsc::channel();
        let (event_tx, events) = mpsc::channel();
        let queue = PagesQueue::default();
        let (hosts, engine) = (queue.hosts(), queue.engine());
        let service = PagesService::start(
            queue,
            &PagesDirs {
                cache: temp.path().join("files"),
                stores: temp.path().join("stores.json"),
            },
            Box::new(FakeLink {
                next: AtomicU64::new(1),
                asks: ask_tx,
                decisions: decision_tx,
            }),
            Box::new(FakeSink(event_tx)),
            Box::new(FakeEngine {
                unsupported,
                calls: call_tx,
            }),
        );
        Rig {
            service,
            store: StoreId([0; 16]),
            session: Cell::new(0),
            key: "key".to_owned(),
            hosts,
            engine,
            calls,
            asks,
            decisions,
            events,
            texts: RefCell::default(),
            temp,
        }
    }

    /// The app ended and started again with the same folders.
    pub fn restarted(self) -> Rig {
        let Rig { service, temp, .. } = self;
        drop(service);
        Rig::at(temp, None)
    }

    pub fn open(&self, panel: &str, opened: u32) {
        self.service
            .open(page(panel), opened, Place::default(), true);
    }

    pub fn say(&self, said: FromHost) {
        self.say_over(self.session.get(), said);
    }

    pub fn say_over(&self, session: u64, said: FromHost) {
        self.hosts.send(&page("p").host, session, said);
    }

    pub fn connect(&self, session: u64) {
        self.session.set(session);
        self.say(FromHost::Connected);
    }

    pub fn disconnect(&self) {
        self.say(FromHost::Disconnected);
    }

    /// Where the pages' stores are written down.
    pub fn stores_file(&self) -> std::path::PathBuf {
        self.temp.path().join("stores.json")
    }

    /// Lists the space's panels, each a page that may load: ID, version, sites and key.
    pub fn list(&self, pages: &[(&str, &str, &[&str], &str)]) {
        self.list_with(pages, |_| {});
    }

    /// The same, after `change` to each panel's entry.
    pub fn list_with(
        &self,
        pages: &[(&str, &str, &[&str], &str)],
        change: impl Fn(&mut PanelSummary),
    ) {
        let panels = pages
            .iter()
            .map(|(id, version, hosts, key)| {
                let mut panel = PanelSummary {
                    page: Some(Box::new(PageSummary {
                        version: Some((*version).to_owned()),
                        hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
                        files: 1,
                        bytes: 1,
                        made_here: true,
                        ask: None,
                        new_hosts: Vec::new(),
                        changed: Vec::new(),
                        changed_more: 0,
                        problem: None,
                        key: Some((*key).to_owned()),
                    })),
                    ..panel(id)
                };
                change(&mut panel);
                panel
            })
            .collect();
        self.say(FromHost::Panels(Panels {
            request: None,
            space: page("p").space,
            panels,
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        }));
    }

    pub fn changed(&self, panel: &str, version: Option<&str>, allowed: bool) {
        self.say(FromHost::Changed(PageChanged {
            space: page(panel).space,
            panel: panel.to_owned(),
            version: version.map(str::to_owned),
            allowed,
            key: version.map(|_| self.key.clone()),
        }));
    }

    fn asked(&self) -> (RequestId, Ask) {
        self.asks.recv_timeout(WAIT).expect("something is asked")
    }

    pub fn decision(&self) -> (RequestId, Decision) {
        let decision = self.decisions.recv_timeout(WAIT);
        decision.expect("something is decided")
    }

    pub fn asked_nothing(&self) -> bool {
        self.asks.try_recv().is_err()
    }

    pub fn asked_version(&self) -> String {
        match self.asked() {
            (_, Ask::Version { version, .. }) => version,
            (_, ask) => panic!("{ask:?}"),
        }
    }

    pub fn answer_list(&self, version: &str, hosts: &[&str], files: &[(&str, &str)]) {
        let (request, ask) = self.asked();
        let page = page("p");
        assert_eq!(
            ask,
            Ask::Version {
                page: page.clone(),
                version: version.to_owned()
            }
        );
        let files = files
            .iter()
            .map(|(path, text)| {
                let hash = sha256_hex(text.as_bytes());
                self.texts
                    .borrow_mut()
                    .insert(hash.clone(), (*text).to_owned());
                PageFileInfo {
                    path: (*path).to_owned(),
                    size: text.len() as u64,
                    hash,
                }
            })
            .collect();
        self.say(FromHost::Files(PageFiles {
            request,
            space: page.space,
            panel: page.panel,
            version: version.to_owned(),
            key: self.key.clone(),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            files,
        }));
    }

    pub fn answer_file(&self, text: &str) {
        let (request, ask) = self.asked();
        assert!(matches!(ask, Ask::File { .. }), "{ask:?}");
        self.say(FromHost::Data(PageData {
            request,
            offset: 0,
            size: text.len() as u64,
            bytes: text.as_bytes().to_vec(),
        }));
    }

    pub fn refuse(&self, code: ErrorCode) {
        let (request, _) = self.asked();
        self.say(FromHost::Error {
            request,
            code,
            message: "refused".to_owned(),
        });
    }

    /// The version asked for may load, but its files are gone.
    pub fn problem(&self) {
        let (request, Ask::Version { page, version }) = self.asked() else {
            panic!("no version is asked for");
        };
        self.say(FromHost::Problem(PageProblem {
            request,
            space: page.space,
            panel: page.panel,
            version,
            key: self.key.clone(),
        }));
    }

    pub fn calls_nothing(&self) -> bool {
        self.calls.try_recv().is_err()
    }

    pub fn event(&self) -> PageEvent {
        self.events.recv_timeout(WAIT).expect("something is told")
    }

    pub fn state(&self) -> PageState {
        self.event().event
    }

    pub fn call(&self) -> Call {
        self.calls
            .recv_timeout(WAIT)
            .expect("the engine is called")
            .0
    }

    pub fn opened(&mut self) -> (ViewId, PageContent) {
        match self.calls.recv_timeout(WAIT) {
            Ok((Call::Open(view), Some(content))) => {
                self.store = content.store;
                (view, content)
            }
            other => panic!("not opened: {other:?}"),
        }
    }

    pub fn view(&self, view: ViewId, event: ViewEvent) {
        self.engine.send(EngineEvent::View(view, event));
    }

    pub fn delete_done(&self, store: StoreId, gone: bool) {
        self.engine.send(EngineEvent::Deleted(store, gone));
    }

    /// Opens the page `p` in tile 1, and has it loaded, with this text for `index.html`.
    pub fn shown(&mut self, text: &str, hosts: &[&str]) -> ViewId {
        let version = &version(text, hosts);
        self.connect(1);
        self.list(&[("p", version, hosts, "key")]);
        self.open("p", 1);
        assert!(matches!(self.state(), PageState::Loading { .. }));
        self.answer_list(version, hosts, &[("index.html", text)]);
        self.answer_file(text);
        let (view, _) = self.opened();
        self.view(view, ViewEvent::Loaded);
        assert!(matches!(self.state(), PageState::Loaded { .. }));
        view
    }
}

fn panel(id: &str) -> PanelSummary {
    PanelSummary {
        id: id.to_owned(),
        title: None,
        renderer: Renderer::Web,
        revision: 1,
        state: PanelState::Validated,
        error: None,
        created_by: None,
        lifetime: PanelLifetime::Persistent,
        plugin: None,
        file: None,
        page: None,
    }
}

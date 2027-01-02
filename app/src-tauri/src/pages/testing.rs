//! A page service with a host, a sink and an engine a test plays itself.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use combine_protocol::{
    DrivePage, DrivenPage, ErrorCode, HostId, PageChanged, PageData, PageDriven, PageFileInfo,
    PageFiles, PageHosts as Sites, PageOutcome, PagePart, PagePlugin, PageProblem, PageRefusal,
    PageReport, PageScheme, PageSummary, PageTask, PanelLifetime, PanelState, PanelSummary, Panels,
    PluginPanel, Renderer, RequestId, PAGE_PART_MAX,
};
use combined::testing::ShortTempDir;

use super::address::{page_version, sha256_hex, PageRef, Record, StoreId};
use super::drive::{CopySlot, DriveLink, Drives, PageHosts, Times, COPIES_MAX};
use super::engine::{
    Engine, EngineEvent, Gesture, InSight, NotSupported, PageContent, PictureTaken, Place, Rested,
    ViewEvent, ViewId,
};
use super::fetch::Ask;
use super::needs::PagesHandle;
use super::results::{News, Pull, Refresh};
use super::sdk;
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
    version_of(hosts, &[("index.html".to_owned(), text)])
}

/// The version of a page with these files.
pub fn version_of(hosts: &[&str], files: &[(String, &str)]) -> String {
    let hosts = Sites::parse(hosts).expect("sites");
    let hash = |(path, text): &(String, &str)| (path.clone(), sha256_hex(text.as_bytes()));
    let hashes: Vec<(String, String)> = files.iter().map(hash).collect();
    let hashes: Vec<(&str, &str)> = hashes
        .iter()
        .map(|(path, hash)| (&**path, &**hash))
        .collect();
    page_version(&hosts, &hashes).expect("a version")
}

#[derive(Debug, Clone, PartialEq)]
pub enum Call {
    Open(ViewId),
    Place(ViewId),
    Show(ViewId, bool),
    Focus(Option<ViewId>),
    Unfocus(ViewId),
    Close(ViewId),
    Delete(StoreId),
    Answer(ViewId, u64, sdk::Answer),
    Theme(sdk::Theme),
    ShowLive(ViewId, Place, u64),
    HideLive(u64),
}

struct FakeEngine {
    unsupported: Option<NotSupported>,
    /// Why another Combine has the pages, if so.
    refuses: Option<String>,
    calls: Sender<(Call, Option<PageContent>)>,
    /// Where a picture that is asked for is to go.
    pictures: Sender<(ViewId, PictureTaken)>,
    news: Sender<(ViewId, News)>,
    selections: Sender<(ViewId, News)>,
    reports: EngineReports,
    leaves: Sender<(ViewId, Option<Duration>)>,
    forgets: Sender<ViewId>,
    answers: Arc<Mutex<Option<bool>>>,
    due: Arc<Mutex<Option<Rested>>>,
    unsandboxed: Arc<AtomicBool>,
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
    fn refuses(&self) -> Option<String> {
        self.refuses.clone()
    }
    fn unsandboxed(&self) -> bool {
        self.unsandboxed.load(Ordering::Relaxed)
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
    fn unfocus(&self, view: ViewId) {
        self.call(Call::Unfocus(view));
    }
    fn close(&self, view: ViewId) {
        self.call(Call::Close(view));
    }
    fn forget(&self, view: ViewId) {
        let _ = self.forgets.send(view);
    }
    fn leave(&self, view: ViewId, rested: Option<Rested>) {
        let by_user = rested.is_none();
        let long = rested.as_ref().map(|rested| rested.long);
        *self.due.lock().unwrap() = rested;
        // Before the test hears of it, which then says what comes of the next one.
        let answer = *self.answers.lock().unwrap();
        let _ = self.leaves.send((view, long));
        if let Some(gone) = answer {
            let gone = ViewEvent::Gone(gone || by_user);
            self.reports.send(EngineEvent::View(view, gone));
        }
    }
    fn answer(&self, view: ViewId, call: u64, answer: sdk::Answer) {
        self.call(Call::Answer(view, call, answer));
    }
    fn news(&self, view: ViewId, news: News) {
        let _ = self.news.send((view, news));
    }
    fn selection(&self, view: ViewId, now: News) {
        let _ = self.selections.send((view, now));
    }
    fn theme(&self, theme: sdk::Theme) {
        self.call(Call::Theme(theme));
    }
    fn picture(&self, view: ViewId, taken: PictureTaken) {
        // Where no test looks at them, there is none, as in an engine that takes no pictures.
        if let Err(mpsc::SendError((_, taken))) = self.pictures.send((view, taken)) {
            taken(None);
        }
    }
    fn show_live(&self, view: ViewId, place: Place, turn: u64, in_sight: InSight) {
        self.call(Call::ShowLive(view, place, turn));
        in_sight.say(true);
    }
    fn hide_live(&self, turn: u64, in_sight: InSight) {
        self.call(Call::HideLive(turn));
        in_sight.say(false);
    }
    fn delete(&self, store: StoreId) {
        self.call(Call::Delete(store));
    }
}

struct FakeLink {
    next: AtomicU64,
    asks: Sender<(RequestId, Ask)>,
    decisions: Sender<(RequestId, Decision)>,
    data: Sender<(RequestId, String, sdk::Ask)>,
    parts: Sender<(RequestId, usize)>,
    pulls: Sender<(RequestId, Pull)>,
    refreshes: Sender<(RequestId, Refresh)>,
    /// Where what a page saves goes instead.
    saves: Option<Box<dyn Link>>,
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
    fn data(
        &self,
        page: &PageRef,
        session: u64,
        record: &Record,
        ask: &sdk::Ask,
    ) -> Option<RequestId> {
        if let Some(saves) = &self.saves {
            return saves.data(page, session, record, ask);
        }
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        let mut of = format!("{} {}", page.panel, record.key);
        if let Some(edition) = &record.edition {
            of = format!("{of} {edition}");
        }
        self.data.send((request, of, ask.clone())).ok()?;
        Some(request)
    }
    fn result(&self, _: &PageRef, pull: &Pull) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.pulls.send((request, pull.clone())).ok()?;
        Some(request)
    }
    fn refresh(&self, _: &PageRef, refresh: &Refresh) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.refreshes.send((request, refresh.clone())).ok()?;
        Some(request)
    }
    fn part(&self, host: &HostId, session: u64, request: RequestId, bytes: Vec<u8>) -> bool {
        if let Some(saves) = &self.saves {
            return saves.part(host, session, request, bytes);
        }
        self.parts.send((request, bytes.len())).is_ok()
    }
}

/// What the pages tell, one at a time while nobody has the lock.
struct FakeSink(Sender<PageEvent>, Arc<Mutex<()>>);

impl PageSink for FakeSink {
    fn page(&self, event: PageEvent) {
        let _held = self.1.lock().unwrap();
        let _ = self.0.send(event);
    }
}

pub struct Rig {
    pub service: PagesService,
    /// The store of the page last opened.
    pub store: StoreId,
    /// The connection the host speaks over.
    session: Cell<u64>,
    /// The watch that the next list answers.
    pub answers_watch: Cell<Option<RequestId>>,
    /// The key of the page's record, in changes and lists of files.
    pub key: String,
    /// Which install of its plugin the page is of, for a plugin's page.
    pub edition: Option<String>,
    hosts: HostReports,
    pub engine: EngineReports,
    calls: Receiver<(Call, Option<PageContent>)>,
    asks: Receiver<(RequestId, Ask)>,
    decisions: Receiver<(RequestId, Decision)>,
    data: Receiver<(RequestId, String, sdk::Ask)>,
    /// The parts of texts sent: of which save, and how long.
    pub parts: Receiver<(RequestId, usize)>,
    /// The results asked for, and the runs.
    pub pulls: Receiver<(RequestId, Pull)>,
    pub refreshes: Receiver<(RequestId, Refresh)>,
    /// What the views were told of their data, beside the other calls.
    pub news: Receiver<(ViewId, News)>,
    /// And of what is selected.
    pub selections: Receiver<(ViewId, News)>,
    /// The views the engine was asked to end for a new version, and for how long they must rest.
    pub leaves: Receiver<(ViewId, Option<Duration>)>,
    /// The views that no other follows.
    pub forgets: Receiver<ViewId>,
    /// What the engine says to that: that the view is gone, that the user uses it, or nothing. One
    /// the user reloads is gone in any case.
    pub answers: Arc<Mutex<Option<bool>>>,
    /// What it was asked with last.
    pub due: Arc<Mutex<Option<Rested>>>,
    /// Whether its pages go without the engine's sandbox.
    pub unsandboxed: Arc<AtomicBool>,
    pub events: Receiver<PageEvent>,
    /// While a test has this lock, the pages' thread stands still at the next thing it tells.
    pub held: Arc<Mutex<()>>,
    /// The page that was told last to be loading.
    loading: RefCell<Option<PageEvent>>,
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
        Rig::at(ShortTempDir::new(), unsupported, None, None)
    }

    /// Of a Combine that hasn't got the pages, and so no list of stores either.
    pub fn refused(why: &str) -> Rig {
        Rig::at(ShortTempDir::new(), None, None, Some(why.to_owned()))
    }

    /// What its pages save goes through `link`.
    pub fn saving(link: Box<dyn Link>) -> Rig {
        let rig = Rig::at(ShortTempDir::new(), None, Some(link), None);
        rig.service.app_loaded();
        rig
    }

    fn at(
        temp: ShortTempDir,
        unsupported: Option<NotSupported>,
        saves: Option<Box<dyn Link>>,
        refuses: Option<String>,
    ) -> Rig {
        let (call_tx, calls) = mpsc::channel();
        let (ask_tx, asks) = mpsc::channel();
        let (decision_tx, decisions) = mpsc::channel();
        let (data_tx, data) = mpsc::channel();
        let (part_tx, parts) = mpsc::channel();
        let (pull_tx, pulls) = mpsc::channel();
        let (refresh_tx, refreshes) = mpsc::channel();
        let (news_tx, news) = mpsc::channel();
        let (selection_tx, selections) = mpsc::channel();
        let (leave_tx, leaves) = mpsc::channel();
        let (forget_tx, forgets) = mpsc::channel();
        let answers = Arc::new(Mutex::new(Some(true)));
        let due = Arc::default();
        let unsandboxed = Arc::<AtomicBool>::default();
        let (event_tx, events) = mpsc::channel();
        let held = Arc::default();
        let queue = PagesQueue::default();
        let (hosts, engine) = (queue.hosts(), queue.engine());
        let service = PagesService::start(
            queue,
            &PagesDirs {
                cache: temp.path().join("files"),
                stores: refuses.is_none().then(|| temp.path().join("stores.json")),
            },
            Box::new(FakeLink {
                next: AtomicU64::new(1),
                asks: ask_tx,
                decisions: decision_tx,
                data: data_tx,
                parts: part_tx,
                pulls: pull_tx,
                refreshes: refresh_tx,
                saves,
            }),
            Box::new(FakeSink(event_tx, Arc::clone(&held))),
            Box::new(FakeEngine {
                unsupported,
                refuses,
                calls: call_tx,
                pictures: mpsc::channel().0,
                news: news_tx,
                selections: selection_tx,
                reports: engine.clone(),
                leaves: leave_tx,
                forgets: forget_tx,
                answers: Arc::clone(&answers),
                due: Arc::clone(&due),
                unsandboxed: Arc::clone(&unsandboxed),
            }),
        );
        Rig {
            service,
            store: StoreId([0; 16]),
            session: Cell::new(0),
            answers_watch: Cell::new(None),
            key: "key".to_owned(),
            edition: None,
            hosts,
            engine,
            calls,
            asks,
            decisions,
            data,
            parts,
            pulls,
            refreshes,
            news,
            selections,
            leaves,
            forgets,
            answers,
            due,
            unsandboxed,
            events,
            held,
            loading: RefCell::default(),
            texts: RefCell::default(),
            temp,
        }
    }

    /// The app ended and started again with the same folders.
    pub fn restarted(self) -> Rig {
        let Rig { service, temp, .. } = self;
        drop(service);
        Rig::at(temp, None, None, None)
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
                        plugin: self.edition.clone().map(|edition| {
                            Box::new(PagePlugin {
                                edition,
                                selects: Vec::new(),
                                follows: Vec::new(),
                                without_pages: None,
                            })
                        }),
                    })),
                    ..panel(id)
                };
                if self.edition.is_some() {
                    panel.renderer = Renderer::Records;
                    panel.plugin = Some(PluginPanel {
                        reference: "acme@1/items".to_owned(),
                        kind: None,
                        refresh: None,
                        manifest_hash: None,
                        announcement: None,
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: None,
                        worktree: None,
                        topics: None,
                    });
                }
                change(&mut panel);
                panel
            })
            .collect();
        self.say(FromHost::Panels(Panels {
            request: self.answers_watch.get(),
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
            edition: self.edition.clone(),
            problem: false,
        }));
    }

    /// The host can't say now whether the plugin's page may run, whose install it takes for this.
    pub fn unsettled(&self, edition: &str) {
        self.say(FromHost::Changed(PageChanged {
            space: page("p").space,
            panel: "p".to_owned(),
            version: None,
            allowed: false,
            key: None,
            edition: Some(edition.to_owned()),
            problem: false,
        }));
    }

    /// The page's version and whether its files are no page now, as a notice says it.
    pub fn changed_to(&self, panel: &str, version: &str, problem: bool) {
        self.say(FromHost::Changed(PageChanged {
            space: page(panel).space,
            panel: panel.to_owned(),
            version: Some(version.to_owned()),
            allowed: true,
            key: Some(self.key.clone()),
            edition: self.edition.clone(),
            problem,
        }));
    }

    /// The view the engine is asked to end for a new version, and how long it must rest.
    pub fn left(&self) -> (ViewId, Option<Duration>) {
        let left = self.leaves.recv_timeout(WAIT);
        left.expect("a view is to end")
    }

    fn asked(&self) -> (RequestId, Ask) {
        self.asks.recv_timeout(WAIT).expect("something is asked")
    }

    pub fn decision(&self) -> (RequestId, Decision) {
        let decision = self.decisions.recv_timeout(WAIT);
        decision.expect("something is decided")
    }

    /// What a page asks of its host for its data: the panel and the record's key, and what.
    pub fn data(&self) -> (RequestId, String, sdk::Ask) {
        self.data.recv_timeout(WAIT).expect("data is asked for")
    }

    pub fn no_data(&self) -> bool {
        self.data.try_recv().is_err()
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
            edition: self.edition.clone(),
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

    /// What is told next. The view a page loads in is left out here, and so is a second word that
    /// it loads which says no more than that.
    pub fn event(&self) -> PageEvent {
        loop {
            let mut event = self.any_event();
            let PageState::Loading { view, .. } = &mut event.event else {
                self.loading.take();
                return event;
            };
            *view = None;
            let before = self.loading.replace(Some(event.clone()));
            if before.as_ref() != Some(&event) {
                return event;
            }
        }
    }

    pub fn any_event(&self) -> PageEvent {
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
                self.store = content.store.expect("a store of its own");
                (view, content)
            }
            other => panic!("not opened: {other:?}"),
        }
    }

    pub fn view(&self, view: ViewId, event: ViewEvent) {
        self.engine.send(EngineEvent::View(view, event));
    }

    /// The page's script wants this of the user's gesture, in this document of the view. It is taken
    /// as the engine takes it.
    pub fn acts(&self, view: ViewId, act: sdk::Act, document: u64, gesture: Option<u64>) {
        let gesture = gesture.map(|number| Gesture { number, view });
        let watch = self.engine.watch();
        let acts = ViewEvent::Acts {
            act,
            document,
            watch,
            gesture,
        };
        self.view(view, acts);
    }

    pub fn delete_done(&self, store: StoreId, gone: bool) {
        self.engine.send(EngineEvent::Deleted(store, gone));
    }

    /// The same for a plugin's page of this install.
    pub fn shown_plugins(&mut self, text: &str, edition: &str) -> ViewId {
        self.edition = Some(edition.to_owned());
        self.shown(text, &[])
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

/// What the drives told a host.
#[derive(Debug, Clone, PartialEq)]
pub enum Told {
    Part(PagePart),
    Driven(PageDriven),
}

/// Tells a test, and says of each part that it arrived.
struct FakeDriveLink(Sender<Told>, Drives);

/// An answer as the daemon puts it together.
pub fn whole(mut outcome: PageOutcome, mut parts: Vec<u8>) -> (PageOutcome, Vec<u8>) {
    let mut jpeg = Vec::new();
    if let PageOutcome::Done { report } = &mut outcome {
        let words = usize::try_from(report.words).unwrap();
        jpeg = parts.split_off(words);
        assert!(words == 0 || report.put_words(&parts));
    }
    (outcome, jpeg)
}

impl DriveLink for FakeDriveLink {
    fn part(&self, host: &HostId, session: u64, part: PagePart) -> bool {
        self.1.arrived(host, session, part.run);
        self.0.send(Told::Part(part)).is_ok()
    }
    fn driven(&self, _: &HostId, _: u64, driven: PageDriven) {
        let _ = self.0.send(Told::Driven(driven));
    }
    fn opens_ports(&self, _: &HostId) -> bool {
        true
    }
}

/// One slot for a test copy, with an engine and answers a test plays.
pub struct SlotEnd {
    engine: EngineReports,
    calls: Receiver<(Call, Option<PageContent>)>,
    asks: Receiver<(RequestId, Ask)>,
    pictures: Receiver<(ViewId, PictureTaken)>,
    news: Receiver<(ViewId, News)>,
    selections: Receiver<(ViewId, News)>,
}

impl SlotEnd {
    /// Whether its page was told of no other data or selection since it opened.
    pub fn hears_nothing(&self) -> bool {
        self.news.try_recv().is_err() && self.selections.try_recv().is_err()
    }

    /// Whether no picture of its copy is asked for within `time`.
    pub fn no_picture(&self, time: Duration) -> bool {
        self.pictures.recv_timeout(time).is_err()
    }

    /// What its engine is asked within this time, if anything.
    pub fn next_call(&self, within: Duration) -> Option<Call> {
        self.calls.recv_timeout(within).ok().map(|(call, _)| call)
    }
}

/// A service of pages with an engine and answers a test plays.
fn slot(
    cache: PathBuf,
    sink: Box<dyn PageSink>,
    unsupported: Option<NotSupported>,
) -> (CopySlot, SlotEnd) {
    let (call_tx, calls) = mpsc::channel();
    let (ask_tx, asks) = mpsc::channel();
    let (picture_tx, pictures) = mpsc::channel();
    let (news_tx, news) = mpsc::channel();
    let (selection_tx, selections) = mpsc::channel();
    let queue = PagesQueue::default();
    let (hosts, engine) = (queue.hosts(), queue.engine());
    let link = FakeLink {
        next: AtomicU64::new(1),
        asks: ask_tx,
        decisions: mpsc::channel().0,
        data: mpsc::channel().0,
        parts: mpsc::channel().0,
        pulls: mpsc::channel().0,
        refreshes: mpsc::channel().0,
        saves: None,
    };
    let plays = FakeEngine {
        unsupported,
        refuses: None,
        calls: call_tx,
        pictures: picture_tx,
        news: news_tx,
        selections: selection_tx,
        reports: engine.clone(),
        leaves: mpsc::channel().0,
        forgets: mpsc::channel().0,
        answers: Arc::new(Mutex::new(Some(true))),
        due: Arc::default(),
        unsandboxed: Arc::default(),
    };
    let dirs = PagesDirs {
        cache,
        stores: None,
    };
    let service = PagesService::start(queue, &dirs, Box::new(link), sink, Box::new(plays));
    let end = SlotEnd {
        engine,
        calls,
        asks,
        pictures,
        news,
        selections,
    };
    (
        CopySlot {
            service,
            hosts,
            apps: None,
        },
        end,
    )
}

struct NoSink;

impl PageSink for NoSink {
    fn page(&self, _: PageEvent) {}
}

/// The agents' pages, with a host that has the page `p` in every space.
pub struct DriveRig {
    pub hosts: PageHosts,
    pub slots: Vec<SlotEnd>,
    /// The pages the user has open, which are none.
    _shown: PagesService,
    told: Receiver<Told>,
    /// Of a plugin's page: which install the host says it is.
    pub edition: Option<String>,
    _temp: ShortTempDir,
}

/// Short enough for a test that waits for one, and long enough for one that doesn't.
pub const LONG: Duration = Duration::from_secs(60);

pub const LONG_TIMES: Times = Times {
    load: LONG,
    shown: Duration::from_secs(8),
    // A title and what the page logged come after the word that it loaded.
    settle: Duration::from_millis(200),
    picture: LONG,
    idle: LONG,
    idle_with_ports: LONG,
    steps: Duration::from_secs(48),
    leave_alone: LONG,
    all: LONG,
};

impl DriveRig {
    pub fn new(times: Times, unsupported: Option<NotSupported>) -> DriveRig {
        DriveRig::with(COPIES_MAX, times, unsupported, None, None)
    }

    pub fn without_slots() -> DriveRig {
        DriveRig::with(0, LONG_TIMES, None, None, None)
    }

    /// Its runs in the page the user has open are at `shown`.
    pub fn at(times: Times, shown: PagesHandle) -> DriveRig {
        DriveRig::with(COPIES_MAX, times, None, Some(shown), None)
    }

    /// Its answers go through `link`.
    pub fn over(times: Times, link: Box<dyn DriveLink>) -> DriveRig {
        DriveRig::with(COPIES_MAX, times, None, None, Some(link))
    }

    fn with(
        count: usize,
        times: Times,
        unsupported: Option<NotSupported>,
        at: Option<PagesHandle>,
        link: Option<Box<dyn DriveLink>>,
    ) -> DriveRig {
        let temp = ShortTempDir::new();
        let drives = Drives::default();
        let (tell, told) = mpsc::channel();
        let (mut slots, mut ends) = (Vec::new(), Vec::new());
        for at in 0..count {
            let cache = temp.path().join(at.to_string());
            let (slot, end) = slot(cache, Box::new(drives.sink(at)), unsupported);
            slots.push(slot);
            ends.push(end);
        }
        let cache = temp.path().join("shown");
        let (shown, _) = slot(cache, Box::new(NoSink), unsupported);
        let CopySlot {
            service: shown,
            hosts: pages,
            ..
        } = shown;
        let fake = || Box::new(FakeDriveLink(tell, drives.clone())) as Box<dyn DriveLink>;
        let link = link.unwrap_or_else(fake);
        drives.start(slots, at.unwrap_or_else(|| shown.handle()), link, times);
        DriveRig {
            hosts: PageHosts { pages, drives },
            slots: ends,
            _shown: shown,
            told,
            edition: None,
            _temp: temp,
        }
    }

    pub fn ask(&self, run: u64, agent: u64, text: &str, hosts: &[&str]) {
        let what = PageTask::Check {
            width: 400,
            height: 300,
            scheme: PageScheme::Dark,
        };
        self.ask_for(what, run, agent, text, hosts);
    }

    /// Asks for a check of the version with exactly these files.
    pub fn ask_with(&self, run: u64, agent: u64, version: String) {
        let driven = DrivenPage::Panel {
            panel: page("p").panel,
            version,
            key: "key".to_owned(),
            edition: None,
            hosts: Vec::new(),
        };
        let what = PageTask::Check {
            width: 400,
            height: 300,
            scheme: PageScheme::Dark,
        };
        self.ask_of(driven, what, run, agent);
    }

    pub fn ask_for(&self, what: PageTask, run: u64, agent: u64, text: &str, hosts: &[&str]) {
        let of = page("p");
        let driven = DrivenPage::Panel {
            panel: of.panel,
            version: version(text, hosts),
            key: "key".to_owned(),
            edition: self.edition.clone(),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
        };
        self.ask_of(driven, what, run, agent);
    }

    pub fn ask_of(&self, driven: DrivenPage, what: PageTask, run: u64, agent: u64) {
        let of = page("p");
        let ask = DrivePage {
            run,
            agent,
            agent_name: format!("agent {agent}"),
            terminal: None,
            space: of.space,
            page: driven,
            what,
        };
        self.hosts.drives.ask(&of.host, 1, ask);
    }

    /// The host says what version the page is at, and whether it may load.
    pub fn changed(&self, version: &str, allowed: bool, key: &str) {
        let of = page("p");
        let changed = PageChanged {
            space: of.space,
            panel: of.panel,
            version: Some(version.to_owned()),
            allowed,
            key: Some(key.to_owned()),
            edition: None,
            problem: false,
        };
        self.hosts.send(&of.host, 1, FromHost::Changed(changed));
    }

    /// Hands the slot's copy its files, and answers its view.
    pub fn fetched(&self, slot: usize, text: &str, hosts: &[&str]) -> (ViewId, PageContent) {
        self.files(slot, text, hosts);
        self.opened(slot)
    }

    /// The same for files the slot has from before, so that only their list is asked for.
    pub fn listed(&self, slot: usize, text: &str, hosts: &[&str]) -> (ViewId, PageContent) {
        self.list(slot, text, hosts);
        self.opened(slot)
    }

    fn list(&self, slot: usize, text: &str, hosts: &[&str]) {
        let of = page("p");
        let asked = self.slots[slot].asks.recv_timeout(WAIT);
        let (request, ask) = asked.expect("a version is asked for");
        assert!(matches!(ask, Ask::Version { .. }), "{ask:?}");
        let list = FromHost::Files(PageFiles {
            request,
            space: of.space.clone(),
            panel: of.panel.clone(),
            version: version(text, hosts),
            key: "key".to_owned(),
            edition: self.edition.clone(),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            files: vec![PageFileInfo {
                path: "index.html".to_owned(),
                size: text.len() as u64,
                hash: sha256_hex(text.as_bytes()),
            }],
        });
        self.hosts.send(&of.host, 1, list);
    }

    /// Hands the slot's copy its files.
    pub fn files(&self, slot: usize, text: &str, hosts: &[&str]) {
        self.list(slot, text, hosts);
        let asked = self.slots[slot].asks.recv_timeout(WAIT);
        self.data(asked.expect("a file is asked for").0, text);
    }

    /// Answers the list of a version of these files, and gives the reads that are asked for then.
    pub fn lists(&self, slot: usize, files: &[(String, &str)]) -> Vec<RequestId> {
        let end = &self.slots[slot];
        let of = page("p");
        let (request, _) = end.asks.recv_timeout(WAIT).expect("a version is asked for");
        let file = |(path, text): &(String, &str)| PageFileInfo {
            path: path.clone(),
            size: text.len() as u64,
            hash: sha256_hex(text.as_bytes()),
        };
        let list = PageFiles {
            request,
            space: of.space,
            panel: of.panel,
            version: version_of(&[], files),
            key: "key".to_owned(),
            edition: None,
            hosts: Vec::new(),
            files: files.iter().map(file).collect(),
        };
        self.hosts.send(&of.host, 1, FromHost::Files(list));
        std::iter::from_fn(|| end.asks.recv_timeout(Duration::from_millis(300)).ok())
            .map(|(request, _)| request)
            .collect()
    }

    pub fn data(&self, request: RequestId, text: &str) {
        let data = PageData {
            request,
            offset: 0,
            size: text.len() as u64,
            bytes: text.as_bytes().to_vec(),
        };
        self.hosts.send(&page("p").host, 1, FromHost::Data(data));
    }

    pub fn opened(&self, slot: usize) -> (ViewId, PageContent) {
        loop {
            match self.slots[slot].calls.recv_timeout(WAIT) {
                Ok((Call::Open(view), Some(content))) => return (view, content),
                // A watched copy without a view is asked for with each of its events.
                Ok((Call::HideLive(_), _)) => {}
                other => panic!("not opened: {other:?}"),
            }
        }
    }

    pub fn view(&self, slot: usize, view: ViewId, event: ViewEvent) {
        self.slots[slot].engine.send(EngineEvent::View(view, event));
    }

    /// The picture that is asked for of a slot's copy.
    pub fn wants_picture(&self, slot: usize) -> PictureTaken {
        let picture = self.slots[slot].pictures.recv_timeout(WAIT);
        picture.expect("a picture is asked for").1
    }

    pub fn call(&self, slot: usize) -> Call {
        self.slots[slot].calls.recv_timeout(WAIT).expect("a call").0
    }

    /// Whether the slot's view is closed next.
    pub fn closes(&self, slot: usize, view: ViewId) {
        let call = self.slots[slot].calls.recv_timeout(WAIT);
        assert_eq!(call.expect("a call").0, Call::Close(view));
    }

    pub fn told(&self) -> Told {
        self.told.recv_timeout(WAIT).expect("the host is told")
    }

    pub fn told_nothing(&self) -> bool {
        self.told.recv_timeout(Duration::from_millis(50)).is_err()
    }

    /// The answer to a run, with the page's words and its picture.
    pub fn answer(&self, run: u64) -> (PageOutcome, Vec<u8>) {
        let mut parts = Vec::new();
        loop {
            match self.told() {
                Told::Part(part) => {
                    assert_eq!(part.run, run);
                    assert!(part.bytes.len() <= PAGE_PART_MAX);
                    parts.extend(part.bytes);
                }
                Told::Driven(driven) => {
                    assert_eq!(driven.run, run);
                    return whole(driven.outcome, parts);
                }
            }
        }
    }

    pub fn report(&self, run: u64) -> PageReport {
        match self.answer(run).0 {
            PageOutcome::Done { report } => *report,
            other => panic!("{other:?}"),
        }
    }

    pub fn refused(&self, run: u64) -> PageRefusal {
        match self.answer(run).0 {
            PageOutcome::Refused { why } => why,
            other => panic!("{other:?}"),
        }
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

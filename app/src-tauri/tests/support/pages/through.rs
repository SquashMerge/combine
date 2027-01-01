//! An app of another host, all the way (#520): the page in a real view, the app's port and forward,
//! the host connection, and a daemon in this process that leads to a dev server. How one computer
//! stands for two is in `support/app_urls.rs`. And an agent's hidden page of an app, here and there:
//! the user's tab, its data and its ports stay the user's.

use std::fmt::Debug;
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_app::forward::service::{Blocked as NoWay, ForwardService, Way, WayId};
use combine_app::pages::address::{PageRef, Record};
use combine_app::pages::apps::{
    app_page, AppState, AppsQueue, AppsService, Blocked, WayNews, WayReports, Ways,
};
use combine_app::pages::drive::{CopySlot, Drives, TabWays, Times, COPIES_MAX};
use combine_app::pages::engine::{AppEngine, Go, Place};
use combine_app::pages::fetch::Ask;
use combine_app::pages::results::{Pull, Refresh};
use combine_app::pages::sdk;
use combine_app::pages::service::{
    Decision, EngineReports, Link, PageEvent, PageState, PagesDirs, PagesQueue, PagesService,
};
use combine_protocol::{
    AppUrl, DrivePage, DrivenPage, HostId, PageEnd, PageOutcome, PageRefusal, PageReport,
    PageScheme, PageStep, PageTarget, PageTask, RequestId,
};
use combined::testing::free_port;
use serde_json::{json, Value};

use super::super::support::app_urls::{check_out, Client, Ports};
use super::super::support::{PanelDaemon, ScratchDir};
use super::apps::{self, url, Dev, Here, Sink, Views, BIG};
use super::host::host;
use super::runs::{hit, read_all, Copies};

/// Makes an engine that keeps its files in a folder.
pub type Draws<'a> = dyn Fn(&Path, EngineReports) -> Box<dyn AppEngine> + 'a;

/// The longest any one thing may take.
const PATIENCE: Duration = Duration::from_secs(20);

/// A host that is never asked for a page.
struct NoHost;
impl Link for NoHost {
    fn ask(&self, _: &Ask) -> Option<RequestId> {
        None
    }
    fn decide(&self, _: &PageRef, _: &Decision) -> Option<RequestId> {
        None
    }
    fn data(&self, _: &PageRef, _: u64, _: &Record, _: &sdk::Ask) -> Option<RequestId> {
        None
    }
    fn result(&self, _: &PageRef, _: &Pull) -> Option<RequestId> {
        None
    }
    fn refresh(&self, _: &PageRef, _: &Refresh) -> Option<RequestId> {
        None
    }
    fn part(&self, _: &HostId, _: u64, _: RequestId, _: Vec<u8>) -> bool {
        false
    }
}

/// Lets agents have hidden pages of apps, one for each of `queues`, by the ways `way` gives. They
/// hold ports of this Mac if `opens_ports`.
pub fn hidden_apps(
    engine: &Draws<'_>,
    dir: &Path,
    drives: &Drives,
    queues: Vec<AppsQueue>,
    way: impl Fn(&AppsQueue) -> Box<dyn Ways>,
    opens_ports: bool,
    times: Times,
) -> Copies {
    let slots = queues.into_iter().enumerate().map(|(slot, queue)| {
        let dir = dir.join(format!("hidden-{slot}"));
        let pages = PagesQueue::default();
        let hosts = pages.hosts();
        let dirs = PagesDirs {
            cache: dir.join("files"),
            stores: None,
        };
        let drawn = engine(&dir.join("of-panels"), pages.engine());
        let sink = Box::new(drives.sink(slot));
        let service = PagesService::start(pages, &dirs, Box::new(NoHost), sink, drawn);
        let (ways, drawn) = (way(&queue), engine(&dir, queue.engine()));
        let sink = Box::new(drives.sink(slot));
        CopySlot {
            service,
            hosts,
            apps: Some(AppsService::start(queue, None, ways, sink, drawn)),
        }
    });
    let slots: Vec<CopySlot> = slots.collect();
    let shown = slots[0].service.handle();
    Copies::start(drives, slots, shown, opens_ports, times)
}

pub const CHECK: PageTask = PageTask::Check {
    width: 500,
    height: 400,
    scheme: PageScheme::Light,
};

pub fn go(target: PageTarget, paths: &[&str]) -> PageTask {
    let steps = paths.iter().map(|path| PageStep::Go {
        path: (*path).to_owned(),
    });
    let steps = steps.collect();
    PageTask::Act { target, steps }
}

/// Asks for a run of agent 9 at the app at `url`.
pub fn ask(drives: &Drives, of: &PageRef, url: &str, path: Option<&str>, run: u64, what: PageTask) {
    let ask = DrivePage {
        run,
        agent: 9,
        agent_name: "an agent".to_owned(),
        terminal: None,
        space: of.space.clone(),
        page: DrivenPage::App {
            url: url.to_owned(),
            ports: Vec::new(),
            path: path.map(str::to_owned),
        },
        what,
    };
    drives.ask(&of.host, 1, ask);
}

pub fn says(report: &PageReport, what: &str) -> bool {
    report
        .problem
        .as_ref()
        .is_some_and(|why| why.contains(what))
}

const HOST: &str = "00000000-0000-4000-8000-000000000520";

pub struct Forwards(Arc<ForwardService>);
impl Ways for Forwards {
    fn open(&self, page: &PageRef, app: &AppUrl) -> u64 {
        let (host, space) = (page.host.clone(), page.space.clone());
        self.0.open(host, space, app.clone()).0
    }
    fn close(&self, way: u64) {
        self.0.close(WayId(way));
    }
    fn left(&self, way: u64) {
        self.0.left(WayId(way));
    }
}

/// What the app makes of a way's news (`commands/app_urls.rs`), as far as it comes here.
fn news(way: Way) -> WayNews {
    let blocked = |app| WayNews::Blocked(Blocked::For(app));
    match way {
        Way::Waiting => WayNews::Waiting,
        Way::Open => WayNews::Open,
        Way::NobodyAnswers => WayNews::NobodyAnswers,
        Way::Blocked(NoWay::Removed) => blocked(AppState::Removed),
        Way::Blocked(NoWay::NotApproved) => blocked(AppState::NotApproved),
        Way::Blocked(NoWay::Taken { port, by }) => {
            WayNews::Blocked(Blocked::Taken(AppState::PortTaken { port, by }))
        }
        Way::Blocked(NoWay::OtherHost { port, host, stays }) => {
            let host = host.0;
            WayNews::Blocked(Blocked::Taken(AppState::PortOfHost { port, host, stays }))
        }
        Way::Blocked(why) => blocked(AppState::Failed {
            text: format!("{why:?}"),
        }),
    }
}

/// The app with a host whose project names some app URLs, all of one program.
pub struct Rig<'a, A: Views> {
    pub app: &'a A,
    pub pages: AppsService,
    /// Keeps the connection and the forward.
    pub client: Client,
    /// The agents' hidden pages, whose ways are the same forward's.
    pub drives: Drives,
    pub copies: Copies,
    pub daemon: PanelDaemon,
    pub events: Receiver<PageEvent>,
    /// What the forward says of each way.
    #[allow(dead_code)]
    pub said: Receiver<(WayId, Way)>,
    pub urls: Vec<AppUrl>,
    pub ports: Ports,
    /// The port of this Mac, and the program's.
    pub port: u16,
    pub program: u16,
    _scratch: ScratchDir,
}

impl<A: Views> Drop for Rig<'_, A> {
    /// The hidden pages' services hold the drives, and the drives them: neither goes by itself.
    fn drop(&mut self) {
        self.drives.stop();
    }
}

impl<'a, A: Views> Rig<'a, A> {
    /// With a URL for each of `paths`, which the user allowed.
    pub fn new(app: &'a A, engine: &Draws<'_>, dir: &Path, paths: &[&str]) -> Self {
        Rig::with(app, engine, dir, paths, Times::default())
    }

    pub fn with(app: &'a A, engine: &Draws<'_>, dir: &Path, paths: &[&str], times: Times) -> Self {
        let scratch = ScratchDir::new();
        let mut daemon = PanelDaemon::new(&scratch, "core", HOST);
        daemon.keep_trust();
        let (port, program) = (free_port(), free_port());
        let url = |path: &&str| {
            let url = format!("http://localhost:{port}{path}");
            AppUrl::parse("Shop", &url, &[]).unwrap()
        };
        let urls: Vec<AppUrl> = paths.iter().map(url).collect();
        let ports = Ports::from([(port, program)]);
        check_out(&daemon, &urls, &ports);
        daemon.start();
        let queue = AppsQueue::default();
        let hidden: Vec<AppsQueue> = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
        let reports = std::iter::once(&queue).chain(&hidden).map(AppsQueue::ways);
        let reports: Vec<WayReports> = reports.collect();
        let (say, heard) = mpsc::channel();
        let said = move |WayId(way), what: Way| {
            let _ = say.send((WayId(way), what.clone()));
            let what = news(what);
            for reports in &reports {
                reports.send(way, what.clone());
            }
        };
        let client = Client::new(&scratch, &daemon, ports.clone(), Box::new(said));
        client.listed(urls.len(), false);
        for url in &urls {
            client.approve(url);
        }
        client.listed(urls.len(), true);
        let drawn = engine(dir, queue.engine());
        let (tx, events) = mpsc::channel();
        let drives = Drives::default();
        let pages = AppsService::start(
            queue,
            Some(&dir.join("app-stores.json")),
            Box::new(TabWays {
                ways: Forwards(Arc::clone(&client.ways)),
                drives: drives.clone(),
            }),
            Box::new(Sink(tx)),
            drawn,
        );
        pages.app_loaded();
        let way = |_: &AppsQueue| -> Box<dyn Ways> { Box::new(Forwards(Arc::clone(&client.ways))) };
        let copies = hidden_apps(engine, dir, &drives, hidden, way, true, times);
        Rig {
            app,
            pages,
            client,
            drives,
            copies,
            daemon,
            events,
            said: heard,
            urls,
            ports,
            port,
            program,
            _scratch: scratch,
        }
    }

    pub fn page(&self, at: usize) -> PageRef {
        let space = self.daemon.space().0;
        app_page(self.daemon.host_id.clone(), space, &self.urls[at].url)
    }

    pub fn open(&self, at: usize) {
        let place = Place {
            x: 20.0,
            y: 30.0,
            width: 400.0,
            height: 300.0,
            under: false,
        };
        self.pages
            .open(self.page(at), self.urls[at].clone(), 1, place, true);
    }

    #[track_caller]
    pub fn until(&self, at: usize, what: &str, is: impl Fn(&PageState) -> bool) {
        let panel = self.page(at).panel;
        let mut seen = Vec::new();
        let found = self.app.until(|| {
            while let Ok(event) = self.events.try_recv() {
                let found = event.panel == panel && is(&event.event);
                seen.push((event.panel, event.event));
                if found {
                    return true;
                }
            }
            false
        });
        assert!(found, "no {what}: {seen:?}");
    }

    #[track_caller]
    pub fn loaded(&self, at: usize) -> A::View {
        self.until(at, "page", |state| {
            matches!(state, PageState::Loaded { .. })
        });
        self.app.views().pop().expect("a view")
    }

    /// Waits until `script` gives `want`.
    #[track_caller]
    pub fn gives(&self, view: &A::View, script: &str, want: &Value) {
        let end = Instant::now() + PATIENCE;
        loop {
            let last = self.app.js(view, script);
            if last == *want {
                return;
            }
            assert!(Instant::now() < end, "{script}: {last}, not {want}");
            self.app.wait(Duration::from_millis(25));
        }
    }

    pub fn listens(&self) -> bool {
        let there = |address: &&str| TcpStream::connect((*address, self.port)).is_ok();
        ["127.0.0.1", "::1"].iter().any(there)
    }

    #[track_caller]
    pub fn closed(&self, why: &str) {
        assert!(
            self.app.until(|| !self.listens()),
            "{why}: the port is open"
        );
        let gone = self.app.until(|| self.app.views().is_empty());
        assert!(gone, "{why}: the page is there");
    }
}

/// What the dev server's page shows.
pub const TEXT: &str = "return document.querySelector('#text')?.textContent";

pub fn nobody(state: &PageState) -> bool {
    let nobody = AppState::NobodyAnswers;
    matches!(state, PageState::App { app } if *app == nobody)
}

/// From the first click to the end: hot reload, a sign-in, a large file, a crash, a stop, the host
/// gone and back, and the URL removed. The terminal beside it is never typed in: `typed_in` has the
/// user type in the page, and `nowhere` checks what they type then.
pub fn another_host<A: Views>(
    app: &A,
    engine: &Draws<'_>,
    dir: &Path,
    typed_in: &dyn Fn(&Rig<'_, A>, &A::View),
    kill: &dyn Fn(&A::View),
    nowhere: &dyn Fn(&str),
) {
    let mut rig = Rig::new(app, engine, dir, &["/"]);
    let dev = Dev::start(rig.program);
    assert!(!rig.listens(), "a port is open before the tab");
    rig.open(0);
    let view = rig.loaded(0);
    let origin = format!("http://localhost:{}", rig.port);
    assert_eq!(app.js(&view, "return location.origin"), json!(origin));
    rig.gives(&view, TEXT, &json!("first"));
    dev.change("second");
    rig.gives(&view, TEXT, &json!("second"));
    let big = "const all = await (await fetch('/big')).text();
        return [all.length, all === '0123456789abcdef'.repeat(all.length / 16)]";
    assert_eq!(app.js(&view, big), json!([BIG, true]));
    app.js(&view, "setTimeout(() => { location.href = '/in' }, 0)");
    let signed_in = format!("{origin}/signed-in");
    rig.until(0, "sign-in", |state| {
        matches!(state, PageState::App { app: AppState::At { address, .. } } if *address == signed_in)
    });
    let me = "return await (await fetch('/me')).text()";
    assert_eq!(app.js(&view, me), json!("sid=1"));

    // The page's process crashes.
    typed_in(&rig, &view);
    kill(&view);
    drop(view);
    rig.until(0, "crash", |state| *state == PageState::Crashed);
    nowhere("an app that crashed");
    rig.pages.go(rig.page(0), 1, Go::Reload);
    let view = rig.loaded(0);
    nowhere("an app that started again");

    // The host goes, and comes back.
    typed_in(&rig, &view);
    drop(view);
    rig.daemon.stop();
    rig.until(0, "waiting", |state| *state == PageState::Waiting);
    rig.closed("without its host");
    nowhere("an app whose host is gone");
    rig.daemon.start();
    let view = rig.loaded(0);
    nowhere("an app whose host is back");
    assert_eq!(app.js(&view, "return location.href"), json!(signed_in));
    assert_eq!(app.js(&view, me), json!("sid=1"));

    // The user stops it, and opens it again.
    typed_in(&rig, &view);
    drop(view);
    rig.pages.drop_page(rig.page(0), 1);
    rig.closed("stopped");
    nowhere("an app that was stopped");
    rig.open(0);
    let view = rig.loaded(0);

    // Somebody takes it out of the settings.
    typed_in(&rig, &view);
    drop(view);
    check_out(&rig.daemon, &[], &rig.ports);
    rig.until(0, "removal", |state| {
        *state
            == PageState::App {
                app: AppState::Removed,
            }
    });
    rig.closed("removed");
    nowhere("an app that was removed");
    dev.stop();
}

/// Two URLs of one program: each hears that nobody answers and comes by itself, and the end of one
/// cuts nothing of the other.
pub fn two_apps_on_one_port<A: Views>(app: &A, engine: &Draws<'_>, dir: &Path) {
    let rig = Rig::new(app, engine, dir, &["/", "/admin"]);
    for at in [0, 1] {
        rig.open(at);
        rig.until(at, "word that nobody answers", nobody);
    }
    let dev = Dev::start(rig.program);
    // Either may be the first.
    let mut left = vec![rig.page(0).panel, rig.page(1).panel];
    let both = app.until(|| {
        while let Ok(event) = rig.events.try_recv() {
            if matches!(event.event, PageState::Loaded { .. }) {
                left.retain(|panel| *panel != event.panel);
            }
        }
        left.is_empty()
    });
    assert!(both, "never came: {left:?}");

    let path = "return location.pathname";
    let views = app.views();
    let admin = views
        .iter()
        .find(|view| app.js(view, path) == json!("/admin"));
    let admin = admin.expect("the second page").clone();
    drop(views);
    rig.gives(&admin, TEXT, &json!("first"));
    rig.pages.drop_page(rig.page(0), 1);
    assert!(app.until(|| app.views().len() == 1), "the first is there");
    app.wait(Duration::from_millis(300));
    // Its WebSocket still brings each change.
    dev.change("second");
    rig.gives(&admin, TEXT, &json!("second"));
    assert_eq!(app.js(&admin, "return cut"), json!(0));

    // The same when the first is taken out of the settings while it is open.
    rig.open(0);
    drop(rig.loaded(0));
    check_out(&rig.daemon, &rig.urls[1..], &rig.ports);
    rig.until(0, "removal", |state| {
        *state
            == PageState::App {
                app: AppState::Removed,
            }
    });
    dev.change("third");
    rig.gives(&admin, TEXT, &json!("third"));
    assert_eq!(app.js(&admin, "return cut"), json!(0));
    drop(admin);
    rig.pages.drop_page(rig.page(1), 1);
    rig.closed("both ended");
    dev.stop();
}

/// `rig` has the user's tabs, and `stores` says what is kept of pages.
pub fn a_hidden_page_of_an_app<A: Views, S: PartialEq + Debug>(
    rig: &apps::Rig<'_, A>,
    engine: &Draws<'_>,
    dir: &Path,
    stores: impl Fn() -> S,
) {
    let app = rig.app;
    let dev = Dev::start(0);
    rig.open(dev.port);
    let tab = rig.loaded();
    let mine = "document.cookie = 'who=me'; localStorage.mine = 'yes'; return document.cookie";
    assert_eq!(app.js(&tab, mine), json!("who=me"));
    let before = stores();

    let drives = Drives::default();
    let queues = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
    let way = |queue: &AppsQueue| -> Box<dyn Ways> { Box::new(Here(queue.ways(), 1.into())) };
    let times = Times::default();
    let copies: Copies = hidden_apps(engine, dir, &drives, queues, way, false, times);
    let page = rig.page(dev.port);
    let address = url(dev.port).url;
    let origin = address.trim_end_matches('/');
    let run = |run, path, what| ask(&drives, &page, &address, path, run, what);

    run(1, Some("/tasks?a=1"), CHECK);
    let (report, jpeg) = copies.report(app, 1);
    assert!(report.loaded && !jpeg.is_empty(), "{report:?}");
    assert_eq!(report.title.as_deref(), Some("dev"));
    assert_eq!(report.address, Some(format!("{origin}/tasks?a=1")));
    // Nothing of the user's is in it.
    let has = "return [document.cookie, localStorage.mine ?? null, localStorage.visits]";
    assert_eq!(app.js(&app.views()[0], has), json!(["", null, "1"]));
    // An app has nothing of what Combine gives the pages of panels.
    let given = "return [typeof window.combine, typeof webkit.messageHandlers.combinePage,
        getComputedStyle(document.documentElement).getPropertyValue('--combine-text')]";
    let none = json!(["undefined", "undefined", ""]);
    assert_eq!(app.js(&app.views()[0], given), none);
    assert_eq!(app.js(&tab, given), none);
    assert_eq!(app.views().len(), 2);

    // The app's own redirect is followed, and leaves the agent a cookie of its own.
    run(2, None, go(PageTarget::Test, &["/other", "/in"]));
    let (report, _) = copies.report(app, 2);
    assert_eq!(report.steps_done, Some(2), "{report:?}");
    assert_eq!(report.address, Some(format!("{origin}/signed-in")));
    let me = "return await (await fetch('/me')).text()";
    assert_eq!(app.js(&app.views()[0], me), json!("sid=1"));
    assert_eq!(app.js(&tab, me), json!("who=me"));

    // One that leads elsewhere isn't, and the page stays where it was.
    let away = format!("/away?{}", free_port());
    run(3, None, go(PageTarget::Test, &[&away]));
    let (report, _) = copies.report(app, 3);
    assert_eq!(report.steps_done, Some(0));
    assert!(says(&report, "another site"), "{report:?}");
    assert_eq!(report.ended, None);
    // Nor is a file one of its pages, and nobody waits for it.
    let began = Instant::now();
    run(9, None, go(PageTarget::Test, &["/file"]));
    let (report, _) = copies.report(app, 9);
    assert_eq!((report.steps_done, report.ended), (Some(0), None));
    assert!(says(&report, "no page"), "{report:?}");
    assert!(began.elapsed() < Duration::from_secs(10));
    // Nor does it get Combine's shortcuts, or any other key with Command.
    let keys = ["Meta+k", "Meta+,", "Shift+Meta+[", "Shift+Meta+]", "Meta+c"];
    for (at, key) in (20..).zip(keys) {
        let steps = vec![hit(key)];
        let target = PageTarget::Test;
        run(at, None, PageTask::Act { target, steps });
        let (report, _) = copies.report(app, at);
        assert_eq!((report.steps_done, report.ended), (Some(0), None), "{key}");
        assert!(says(&report, "Command"), "{key}: {report:?}");
    }
    run(10, None, go(PageTarget::Test, &["/tasks"]));
    let (report, _) = copies.report(app, 10);
    assert_eq!(report.steps_done, Some(1), "{report:?}");
    assert_eq!(report.address, Some(format!("{origin}/tasks")));

    // The user's own tab is no agent's.
    run(4, None, go(PageTarget::Shown, &["/other"]));
    let why = PageRefusal::NotSupported;
    assert_eq!(copies.answer(app, 4).0, PageOutcome::Refused { why });

    // From the start it is no page of the app at all.
    run(5, Some(&away), CHECK);
    let (report, _) = copies.report(app, 5);
    assert!(
        !report.loaded && says(&report, "another site"),
        "{report:?}"
    );
    assert!(app.until(|| app.views().len() == 1), "the page stays");

    run(6, None, CHECK);
    assert!(copies.report(app, 6).0.loaded);
    assert_eq!(stores(), before, "a hidden page left a store");
    let still = "return [document.cookie, localStorage.mine, location.pathname]";
    assert_eq!(app.js(&tab, still), json!(["who=me", "yes", "/"]));

    // The app stops.
    dev.stop();
    run(7, None, go(PageTarget::Test, &["/other"]));
    let (report, _) = copies.report(app, 7);
    assert!(says(&report, "nothing answers"), "{report:?}");
    assert_eq!(report.ended, Some(PageEnd::PageGone));
    run(8, None, CHECK);
    let (report, _) = copies.report(app, 8);
    assert!(
        !report.loaded && says(&report, "nothing answers"),
        "{report:?}"
    );
    assert_eq!(page.host, host());
    drives.stop();
}

pub fn a_hidden_page_through_the_forward<A: Views>(app: &A, engine: &Draws<'_>, dir: &Path) {
    let mut rig = Rig::new(app, engine, dir, &["/"]);
    let dev = Dev::start(rig.program);
    let (page, address) = (rig.page(0), rig.urls[0].url.clone());
    let drives = rig.drives.clone();
    let check = |run| ask(&drives, &page, &address, None, run, CHECK);
    let loads = |rig: &Rig<'_, A>, run| {
        check(run);
        let (report, _) = rig.copies.report(app, run);
        assert!(report.loaded, "{report:?}");
        assert!(rig.listens());
    };
    assert!(!rig.listens(), "a port is open before any page");

    // Its ports are open while it is.
    loads(&rig, 1);
    drives.agent_gone(&page.host, 9);
    rig.closed("its agent left");

    // A page that breaks off is no page to go on with, and leaves no port open.
    loads(&rig, 11);
    let half = go(PageTarget::Test, &["/half"]);
    ask(&drives, &page, &address, None, 12, half);
    let (report, _) = rig.copies.report(app, 12);
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    assert_eq!(report.ended, Some(PageEnd::PageGone));
    rig.closed("its page broke off");

    // They are shared with the user's tab, whichever ends first.
    rig.open(0);
    drop(rig.loaded(0));
    loads(&rig, 2);
    rig.pages.drop_page(rig.page(0), 1);
    assert!(app.until(|| app.views().len() == 1), "the tab stays");
    app.wait(Duration::from_millis(300));
    assert!(rig.listens(), "the hidden page lost its port");
    drives.agent_gone(&page.host, 9);
    rig.closed("both ended");

    // The user wants the port for another host.
    loads(&rig, 3);
    let another = HostId("another".to_owned());
    drives.tab_opened(u64::MAX, &another, &rig.urls[0]);
    rig.closed("the port was given up");
    // The agent asks at once, before the tab tries again, and doesn't get it.
    check(13);
    let why = PageRefusal::UserHasPort;
    assert_eq!(rig.copies.answer(app, 13).0, PageOutcome::Refused { why });
    drop(TcpListener::bind(("127.0.0.1", rig.port)).expect("the port is free"));
    drives.tab_closed(u64::MAX);

    // Another program has the port.
    let taken = TcpListener::bind(("127.0.0.1", rig.port)).expect("the port");
    check(4);
    let (report, _) = rig.copies.report(app, 4);
    let port = rig.port.to_string();
    assert!(!report.loaded && says(&report, &port), "{report:?}");
    drop(taken);

    // Taken out of the settings while it is there, and asked for after.
    loads(&rig, 5);
    check_out(&rig.daemon, &[], &rig.ports);
    rig.closed("removed");
    // The daemon refuses an agent before the app is asked. Here it is asked all the same, and says
    // what the host says to its forward.
    check(6);
    let (report, _) = rig.copies.report(app, 6);
    let removed = says(&report, "settings don't have that app URL");
    assert!(!report.loaded && removed, "{report:?}");
    assert!(!rig.listens());
    check_out(&rig.daemon, &rig.urls, &rig.ports);
    rig.client.listed(1, true);

    // The host goes.
    loads(&rig, 7);
    rig.daemon.stop();
    rig.closed("its host is gone");
    rig.daemon.start();

    // The program is gone.
    dev.stop();
    app.wait(Duration::from_millis(200));
    let answer = |run| {
        check(run);
        rig.copies.report(app, run).0
    };
    let report = answer(8);
    assert!(
        !report.loaded && says(&report, "nothing answers"),
        "{report:?}"
    );
    rig.closed("nobody answers");
    drives.stop();
}

/// Its ports are the user's again soon after the agent's last step.
pub fn an_idle_hidden_page_frees_its_ports<A: Views>(app: &A, engine: &Draws<'_>, dir: &Path) {
    let times = Times {
        idle_with_ports: Duration::from_secs(2),
        ..Times::default()
    };
    let rig = Rig::with(app, engine, dir, &["/"], times);
    let dev = Dev::start(rig.program);
    let (page, address) = (rig.page(0), rig.urls[0].url.clone());
    let run = |run, what| ask(&rig.drives, &page, &address, None, run, what);
    let done = |run| {
        let (report, _) = rig.copies.report(app, run);
        assert!(report.loaded && report.ended.is_none(), "{report:?}");
    };

    run(1, CHECK);
    done(1);
    // Each use starts the time again.
    app.wait(Duration::from_millis(1200));
    run(2, go(PageTarget::Test, &["/other"]));
    done(2);
    app.wait(Duration::from_millis(1200));
    assert!(rig.listens(), "it went too soon");
    rig.closed("nobody uses it");
    drop(TcpListener::bind(("127.0.0.1", rig.port)).expect("the user's program gets the port"));
    let target = PageTarget::Test;
    run(3, read_all(target));
    let why = PageRefusal::NoCopy;
    assert_eq!(rig.copies.answer(app, 3).0, PageOutcome::Refused { why });

    // The user's tab keeps the port when it goes.
    rig.open(0);
    drop(rig.loaded(0));
    run(4, CHECK);
    done(4);
    assert!(app.until(|| app.views().len() == 1), "the idle page stays");
    app.wait(Duration::from_millis(300));
    assert!(rig.listens(), "the tab lost its port");
    rig.pages.drop_page(rig.page(0), 1);
    rig.closed("the tab ended");
    dev.stop();
    rig.drives.stop();
}

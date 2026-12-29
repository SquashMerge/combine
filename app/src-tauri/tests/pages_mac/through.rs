//! A running app of another host, all the way (#520): the page in a real WebKit view, the app's
//! port and forward, the host connection, and a daemon in this process that leads to a dev server.
//! How one Mac stands for two is in `support/app_urls.rs`.

use std::net::TcpStream;
use std::path::Path;
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_app::forward::service::{Blocked as NoWay, ForwardService, Way, WayId};
use combine_app::pages::address::PageRef;
use combine_app::pages::apps::{
    app_page, AppState, AppsQueue, AppsService, Blocked, WayNews, WayReports, Ways,
};
use combine_app::pages::drive::{Drives, TabWays, Times, COPIES_MAX};
use combine_app::pages::engine::{Go, Place};
use combine_app::pages::mac::{MacEngine, Needs};
use combine_app::pages::service::{PageEvent, PageState};
use combine_protocol::AppUrl;
use combined::testing::free_port;
use objc2::rc::Retained;
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{hidden_apps, rules_dir, App, Copies, PATIENCE};
use super::apps::{Dev, Sink, BIG};
use super::support::app_urls::{check_out, Client, Ports};
use super::support::{PanelDaemon, ScratchDir};
use super::window::{click, has_keyboard, kill, stand_in, types_nowhere};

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
        Way::Blocked(why) => blocked(AppState::Failed {
            text: format!("{why:?}"),
        }),
    }
}

/// The app with a host whose project names some app URLs, all of one program.
pub struct Rig<'a> {
    app: &'a App,
    pub pages: AppsService,
    /// Keeps the connection and the forward.
    pub client: Client,
    /// The agents' hidden pages, whose ways are the same forward's.
    pub drives: Drives,
    pub copies: Copies,
    pub daemon: PanelDaemon,
    events: Receiver<PageEvent>,
    pub urls: Vec<AppUrl>,
    pub ports: Ports,
    /// The port of this Mac, and the program's.
    pub port: u16,
    pub program: u16,
    _scratch: ScratchDir,
}

impl Drop for Rig<'_> {
    /// The hidden pages' services hold the drives, and the drives them: neither goes by itself.
    fn drop(&mut self) {
        self.drives.stop();
    }
}

impl<'a> Rig<'a> {
    /// With a URL for each of `paths`, which the user allowed.
    pub fn new(app: &'a App, dir: &Path, paths: &[&str]) -> Rig<'a> {
        Rig::with(app, dir, paths, Times::default())
    }

    pub fn with(app: &'a App, dir: &Path, paths: &[&str], times: Times) -> Rig<'a> {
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
        let said = move |WayId(way), what| {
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
        let engine = MacEngine::new(
            app.main_view().into_super(),
            Needs::new(rules_dir(dir)),
            queue.engine(),
            app.call(),
            app.mtm,
        );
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
            Box::new(engine),
        );
        pages.app_loaded();
        let way = |_: &AppsQueue| -> Box<dyn Ways> { Box::new(Forwards(Arc::clone(&client.ways))) };
        let copies = hidden_apps(app, dir, &drives, hidden, way, true, times);
        Rig {
            app,
            pages,
            client,
            drives,
            copies,
            daemon,
            events,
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
    fn until(&self, at: usize, what: &str, is: impl Fn(&PageState) -> bool) {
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
    pub fn loaded(&self, at: usize) -> Retained<WKWebView> {
        self.until(at, "page", |state| {
            matches!(state, PageState::Loaded { .. })
        });
        self.app.views().pop().expect("a view")
    }

    /// Waits until `script` gives `want`.
    #[track_caller]
    fn gives(&self, view: &WKWebView, script: &str, want: &Value) {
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

    /// The user types in the page, with a terminal beside it.
    #[track_caller]
    fn typed_in(&self, at: usize, view: &WKWebView) {
        stand_in(self.app);
        click(self.app, 200.0, 250.0);
        self.until(at, "press", |state| *state == PageState::Pressed);
        assert!(has_keyboard(self.app, view), "the page isn't typed in");
    }
}

const TEXT: &str = "return document.querySelector('#text')?.textContent";

fn nobody(state: &PageState) -> bool {
    let nobody = AppState::NobodyAnswers;
    matches!(state, PageState::App { app } if *app == nobody)
}

/// From the first click to the end: hot reload, a sign-in, a large file, a crash, a stop, the host
/// gone and back, and the URL removed. The terminal beside it is never typed in.
pub fn an_app_of_another_host(app: &App, dir: &Path) {
    app.as_key(|| another_host(app, dir));
}

fn another_host(app: &App, dir: &Path) {
    let mut rig = Rig::new(app, dir, &["/"]);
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
    rig.typed_in(0, &view);
    kill(&view);
    drop(view);
    rig.until(0, "crash", |state| *state == PageState::Crashed);
    types_nowhere(app, "an app that crashed");
    rig.pages.go(rig.page(0), 1, Go::Reload);
    let view = rig.loaded(0);
    types_nowhere(app, "an app that started again");

    // The host goes, and comes back.
    rig.typed_in(0, &view);
    drop(view);
    rig.daemon.stop();
    rig.until(0, "waiting", |state| *state == PageState::Waiting);
    rig.closed("without its host");
    types_nowhere(app, "an app whose host is gone");
    rig.daemon.start();
    let view = rig.loaded(0);
    types_nowhere(app, "an app whose host is back");
    assert_eq!(app.js(&view, "return location.href"), json!(signed_in));
    assert_eq!(app.js(&view, me), json!("sid=1"));

    // The user stops it, and opens it again.
    rig.typed_in(0, &view);
    drop(view);
    rig.pages.drop_page(rig.page(0), 1);
    rig.closed("stopped");
    types_nowhere(app, "an app that was stopped");
    rig.open(0);
    let view = rig.loaded(0);

    // Somebody takes it out of the settings.
    rig.typed_in(0, &view);
    drop(view);
    check_out(&rig.daemon, &[], &rig.ports);
    rig.until(0, "removal", |state| {
        *state
            == PageState::App {
                app: AppState::Removed,
            }
    });
    rig.closed("removed");
    types_nowhere(app, "an app that was removed");
    dev.stop();
}

/// Two URLs of one program: each hears that nobody answers and comes by itself, and the end of one
/// cuts nothing of the other.
pub fn two_apps_on_one_port(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir, &["/", "/admin"]);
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

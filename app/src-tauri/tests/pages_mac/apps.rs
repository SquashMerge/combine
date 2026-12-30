//! App URLs in real WebKit views (#520): a small dev server on this Mac's loopback, with hot
//! reload over a WebSocket, and what its page may and may not do.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use combine_app::pages::apps::{app_page, AppState};
use combine_app::pages::console::Level;
use combine_app::pages::engine::{Go, Place};
use combine_app::pages::service::PageState;
use combine_protocol::AppUrl;
use combined::testing::free_port;
use objc2::rc::Retained;
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{draws, host, App};
use super::pages::apps::{Dev, Views};

impl Views for App {
    type View = Retained<WKWebView>;
    fn views(&self) -> Vec<Self::View> {
        App::views(self)
    }
    fn wait(&self, time: Duration) {
        App::wait(self, time);
    }
    #[track_caller]
    fn js(&self, view: &Self::View, body: &str) -> Value {
        App::js(self, view, body)
    }
}

pub type Rig<'a> = super::pages::apps::Rig<'a, App>;

impl<'a> Rig<'a> {
    pub fn new(app: &'a App, dir: &Path) -> Rig<'a> {
        Rig::start(app, dir, |queue| draws(app)(dir, queue.engine()))
    }
}

/// Nobody answers, then somebody does; hot reload; moving about; and the server gone again.
pub fn a_running_app_with_hot_reload(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let port = free_port();
    let nobody = |state: &PageState| {
        matches!(
            state,
            PageState::App {
                app: AppState::NobodyAnswers
            }
        )
    };
    rig.open(port);
    rig.until("word that nobody answers", nobody);
    let dev = Dev::start(port);
    let view = rig.loaded();
    rig.shows(&view, "first");
    dev.change("second");
    rig.shows(&view, "second");
    // The page sees its own address, and nothing of Combine's.
    let origin = format!("http://localhost:{port}");
    assert_eq!(app.js(&view, "return location.origin"), json!(origin));
    let names = "return Object.getOwnPropertyNames(window).filter((n) => /tauri|^ipc$/i.test(n))";
    assert_eq!(app.js(&view, names), json!([]));
    let own = "return [typeof window.combine, typeof window.webkit?.messageHandlers?.combinePage]";
    assert_eq!(app.js(&view, own), json!(["undefined", "undefined"]));
    // Nothing that would show something of the system over the page, also at a secure address; and
    // what an app may well use, though a web page of Combine's has none.
    let offers = "return [isSecureContext, 'share' in navigator, 'wakeLock' in navigator, \
        'PublicKeyCredential' in window, 'webkitSpeechRecognition' in window, \
        'RTCPeerConnection' in window]";
    assert_eq!(
        app.js(&view, offers),
        json!([true, false, false, false, false, true])
    );
    // A script's own way through the page is told as well, and there is a way back.
    app.js(&view, "history.pushState(null, '', '/cart')");
    rig.at(&format!("{origin}/cart"));
    rig.service.go(rig.page(port), 1, Go::Back);
    rig.at(&format!("{origin}/"));
    app.js(&view, "setTimeout(() => { location.href = '/next' }, 0)");
    rig.at(&format!("{origin}/next"));
    // The server goes while the page is open. The next load finds nobody, and is tried again there.
    dev.stop();
    app.wait(Duration::from_millis(50));
    app.js(&view, "setTimeout(() => { location.href = '/later' }, 0)");
    rig.until("word that nobody answers", nobody);
    let dev = Dev::start(port);
    let view = rig.loaded();
    rig.at(&format!("{origin}/later"));
    // Its data is still there, and gone once it is cleared.
    assert_eq!(app.js(&view, "return localStorage.visits > 1"), json!(true));
    rig.service.clear(rig.page(port)).unwrap();
    rig.until("word that it was cleared", |state| {
        matches!(state, PageState::Cleared)
    });
    let view = rig.loaded();
    assert_eq!(app.js(&view, "return localStorage.visits"), json!("1"));
    assert!(!app.is_in_front());
    dev.stop();
}

/// Where the page is said to be, when it moves often and when it goes to an empty page.
pub fn an_apps_address_is_its_own(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let dev = Dev::start(0);
    rig.open(dev.port);
    let view = rig.loaded();
    app.js(
        &view,
        "for (let i = 0; i < 30; i++) history.replaceState(null, '', '/step/' + i)",
    );
    let last = format!("http://localhost:{}/step/29", dev.port);
    rig.at(&last);
    app.js(
        &view,
        "setTimeout(() => { location.href = 'about:blank' }, 0)",
    );
    // Asked of the view: a script's answer is lost when the page goes meanwhile.
    let is_at = |address: &str| {
        app.until(|| {
            // SAFETY: getters of a live view, on the main thread.
            let (url, loading) = unsafe { (view.URL(), view.isLoading()) };
            let url = url.and_then(|url| url.absoluteString());
            !loading && url.is_some_and(|url| url.to_string() == address)
        })
    };
    assert!(is_at("about:blank"), "the page went nowhere");
    rig.at(&last);
    rig.service.go(rig.page(dev.port), 1, Go::Reload);
    assert!(is_at(&last), "no way back");
    app.wait(Duration::from_millis(200));
    for event in rig.events.try_iter() {
        if let PageState::App { app } = event.event {
            let said = matches!(&app, AppState::At { address, .. } if *address == last);
            assert!(said, "{app:?}");
        }
    }
    dev.stop();
}

/// Links and redirects out of the origin are offered and never followed, and a page gets none of
/// the Mac's files, dialogs or windows.
pub fn an_app_stays_at_its_origin(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let (dev, second) = (Dev::start(0), Dev::start(0));
    rig.open(dev.port);
    let view = rig.loaded();
    rig.shows(&view, "first");
    let origin = format!("http://localhost:{}", dev.port);
    let elsewhere = format!("http://localhost:{}/", second.port);
    let link = |to: &str| {
        let to = to.to_owned();
        move |state: &PageState| matches!(state, PageState::Link { address } if *address == to)
    };
    app.js(
        &view,
        &format!("setTimeout(() => {{ location.href = '{elsewhere}' }}, 0)"),
    );
    rig.until("link to another port", link(&elsewhere));
    app.js(
        &view,
        &format!(
            "setTimeout(() => {{ location.href = '/away?{}' }}, 0)",
            second.port
        ),
    );
    let out = format!("http://127.0.0.1:{}/out", second.port);
    rig.until("redirect", link(&out));
    // A pressed link doesn't even connect to where it leads.
    let before = second.connections();
    let pressed = format!(
        "const a = document.createElement('a'); a.href = '{elsewhere}pressed'; a.textContent = 'x'; \
         document.body.append(a); a.click()"
    );
    app.js(&view, &pressed);
    rig.until("pressed link", link(&format!("{elsewhere}pressed")));
    app.wait(Duration::from_millis(500));
    assert_eq!(second.connections(), before, "a pressed link connected");
    // The same machine by another name is another origin too.
    app.js(&view, &format!("window.open('{elsewhere}x')"));
    rig.until("window", link(&format!("{elsewhere}x")));
    assert_eq!(app.js(&view, "return location.origin"), json!(origin));
    // A new window of its own takes the page's place.
    app.js(&view, "window.open('/own')");
    rig.at(&format!("{origin}/own"));
    let refused = |what: &'static str| {
        move |state: &PageState| {
            matches!(state, PageState::Console { line }
                if line.level == Level::Refused && line.text.contains(what))
        }
    };
    app.js(&view, "setTimeout(() => { location.href = '/file' }, 0)");
    rig.until("refused download", refused("download"));
    app.js(
        &view,
        "setTimeout(() => { location.href = 'file:///etc/hosts' }, 0)",
    );
    app.js(&view, "alert('hello')");
    rig.until("refused dialog", refused("alert"));
    // Two apps on two ports share a host name, and no cookies: each has a store of its own.
    app.js(&view, "document.cookie = 'mine=1'");
    rig.open(second.port);
    let other = rig.loaded();
    assert_eq!(app.js(&other, "return document.cookie"), json!(""));
    assert_eq!(app.main_asked.load(Ordering::Relaxed), 0);
    dev.stop();
    second.stop();
}

/// A certificate this Mac doesn't trust is said to be one.
pub fn a_self_signed_app_says_so(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let port = super::pages::net::self_signed(dir);
    let app_url = AppUrl::parse("tls", &format!("https://localhost:{port}/"), &[]).unwrap();
    let page = app_page(host(), "/space".to_owned(), &app_url.url);
    let place = Place {
        x: 0.0,
        y: 0.0,
        width: 100.0,
        height: 100.0,
        under: false,
    };
    rig.service.open(page, app_url, 1, place, true);
    rig.until("word on the certificate", |state| {
        matches!(
            state,
            PageState::App {
                app: AppState::Certificate
            }
        )
    });
}

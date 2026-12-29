//! App URLs in real WebKit views (#520): a small dev server on this Mac's loopback, with hot
//! reload over a WebSocket, and what its page may and may not do.

use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use combine_app::pages::address::PageRef;
use combine_app::pages::apps::{
    app_page, AppState, AppsQueue, AppsService, WayNews, WayReports, Ways,
};
use combine_app::pages::console::Level;
use combine_app::pages::engine::{Go, Place};
use combine_app::pages::mac::{MacEngine, Needs};
use combine_app::pages::service::{PageEvent, PageSink, PageState};
use combine_protocol::AppUrl;
use objc2::rc::Retained;
use objc2_web_kit::WKWebView;
use serde_json::json;

use super::app::{host, rules_dir, App};

/// A way that is always there: the program runs on this Mac.
pub struct Here(pub WayReports, pub AtomicU64);
impl Ways for Here {
    fn open(&self, _: &PageRef, _: &AppUrl) -> u64 {
        let way = self.1.fetch_add(1, Ordering::SeqCst);
        self.0.send(way, WayNews::Open);
        way
    }
    fn close(&self, _: u64) {}
    fn left(&self, _: u64) {}
}

pub struct Sink(pub Sender<PageEvent>);
impl PageSink for Sink {
    fn page(&self, event: PageEvent) {
        let _ = self.0.send(event);
    }
}

/// A dev server: its page shows `text`, and a change of it is pushed over the WebSocket.
pub struct Dev {
    pub port: u16,
    text: Arc<Mutex<String>>,
    hot: Arc<Mutex<Vec<TcpStream>>>,
    /// Every connection there was: a stopped program has none.
    open: Arc<Mutex<Vec<TcpStream>>>,
    stop: Arc<AtomicBool>,
}

const PAGE: &str = r#"<!doctype html><title>dev</title><body><p id=text></p><script>
const load = async () => { document.querySelector('#text').textContent = await (await fetch("/text")).text(); };
const hot = new WebSocket(`ws://${location.host}/hot`);
hot.onmessage = load;
hot.onopen = load;
window.cut = 0;
hot.onclose = () => { cut += 1; };
localStorage.visits = Number(localStorage.visits ?? 0) + 1;
</script>"#;

/// The size of `/big`.
pub const BIG: usize = 4 * 1024 * 1024;

fn serve(mut stream: TcpStream, text: &Mutex<String>, hot: &Mutex<Vec<TcpStream>>) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let (mut path, mut key, mut cookie) = (String::new(), None, String::new());
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let line = line.trim_end();
            if line.is_empty() {
                break;
            }
            if path.is_empty() {
                path = line.split(' ').nth(1).unwrap_or("/").to_owned();
            } else if let Some((name, value)) = line.split_once(": ") {
                if name.eq_ignore_ascii_case("sec-websocket-key") {
                    key = Some(value.to_owned());
                } else if name.eq_ignore_ascii_case("cookie") {
                    value.clone_into(&mut cookie);
                }
            }
        }
        if let Some(key) = key {
            let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept(&key));
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            hot.lock().unwrap().push(stream);
            return;
        }
        if let Some(to) = path.strip_prefix("/away?") {
            let head = format!(
                "HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:{to}/out\r\nContent-Length: 0\r\n\r\n"
            );
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            continue;
        }
        if path == "/half" {
            // More is promised than comes.
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 999999\r\n\r\n";
            let _ = stream.write_all((head.to_owned() + PAGE).as_bytes());
            std::thread::sleep(std::time::Duration::from_millis(500));
            // To drop it isn't enough: `open` has it as well.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
        let (status, more, body) = match path.as_str() {
            // A sign-in: the cookie comes with a redirect, and no script sees it.
            "/in" => (
                "303 See Other",
                "Location: /signed-in\r\nSet-Cookie: sid=1; HttpOnly; Path=/; Max-Age=9999\r\n"
                    .to_owned(),
                String::new(),
            ),
            "/me" => ("200 OK", String::new(), cookie),
            "/big" => ("200 OK", String::new(), "0123456789abcdef".repeat(BIG / 16)),
            "/text" => ("200 OK", String::new(), text.lock().unwrap().clone()),
            "/file" => (
                "200 OK",
                "Content-Disposition: attachment\r\n".to_owned(),
                "x".to_owned(),
            ),
            _ => ("200 OK", String::new(), PAGE.to_owned()),
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: text/html\r\nContent-Length: {}\r\n{more}\r\n",
            body.len()
        );
        if stream.write_all((head + &body).as_bytes()).is_err() {
            return;
        }
    }
}

/// What a WebSocket server answers a key with. The system's own openssl counts it.
fn accept(key: &str) -> String {
    let script = r#"printf %s "$1" | /usr/bin/openssl sha1 -binary | /usr/bin/base64"#;
    let said = Command::new("/bin/sh")
        .args(["-c", script, "sh"])
        .arg(format!("{key}258EAFA5-E914-47DA-95CA-C5AB0DC85B11"))
        .output()
        .expect("openssl");
    String::from_utf8(said.stdout)
        .expect("text")
        .trim()
        .to_owned()
}

impl Dev {
    pub fn start(port: u16) -> Dev {
        let listener = TcpListener::bind(("127.0.0.1", port)).expect("the dev server's port");
        listener.set_nonblocking(true).unwrap();
        let dev = Dev {
            port: listener.local_addr().unwrap().port(),
            text: Arc::new(Mutex::new("first".to_owned())),
            hot: Arc::default(),
            open: Arc::default(),
            stop: Arc::default(),
        };
        let (text, hot, open, stop) = (
            Arc::clone(&dev.text),
            Arc::clone(&dev.hot),
            Arc::clone(&dev.open),
            Arc::clone(&dev.stop),
        );
        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                open.lock().unwrap().push(stream.try_clone().unwrap());
                let (text, hot) = (Arc::clone(&text), Arc::clone(&hot));
                thread::spawn(move || serve(stream, &text, &hot));
            }
        });
        dev
    }

    /// The source changed.
    pub fn change(&self, to: &str) {
        to.clone_into(&mut self.text.lock().unwrap());
        for stream in self.hot.lock().unwrap().iter_mut() {
            // One text frame of six letters.
            let _ = stream.write_all(b"\x81\x06reload");
        }
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

pub struct Rig<'a> {
    pub app: &'a App,
    service: AppsService,
    events: Receiver<PageEvent>,
}

pub fn url(port: u16) -> AppUrl {
    AppUrl::parse("dev", &format!("http://localhost:{port}/"), &[]).unwrap()
}

impl<'a> Rig<'a> {
    pub fn new(app: &'a App, dir: &Path) -> Rig<'a> {
        let queue = AppsQueue::default();
        let (tx, events) = mpsc::channel();
        let engine = MacEngine::new(
            app.main_view().into_super(),
            Needs::new(rules_dir(dir)),
            queue.engine(),
            app.call(),
            app.mtm,
        );
        let ways = Here(queue.ways(), AtomicU64::new(1));
        let service = AppsService::start(
            queue,
            Some(&dir.join("app-stores.json")),
            Box::new(ways),
            Box::new(Sink(tx)),
            Box::new(engine),
        );
        service.app_loaded();
        Rig {
            app,
            service,
            events,
        }
    }

    pub fn page(&self, port: u16) -> PageRef {
        app_page(host(), "/space".to_owned(), &url(port).url)
    }

    pub fn open(&self, port: u16) {
        let place = Place {
            x: 20.0,
            y: 30.0,
            width: 400.0,
            height: 300.0,
            under: false,
        };
        self.service
            .open(self.page(port), url(port), 1, place, true);
    }

    #[track_caller]
    fn until(&self, what: &str, is: impl Fn(&PageState) -> bool) {
        let mut seen = Vec::new();
        let found = self.app.until(|| {
            while let Ok(event) = self.events.try_recv() {
                let found = is(&event.event);
                seen.push(event.event);
                if found {
                    return true;
                }
            }
            false
        });
        assert!(found, "no {what}: {seen:?}");
    }

    #[track_caller]
    pub fn loaded(&self) -> Retained<WKWebView> {
        self.until("page", |state| matches!(state, PageState::Loaded { .. }));
        self.app.views().pop().expect("a view")
    }

    #[track_caller]
    fn at(&self, address: &str) {
        self.until(
            address,
            |state| matches!(state, PageState::App { app: AppState::At { address: at, .. } } if at == address),
        );
    }

    /// Waits until the page shows `text`.
    #[track_caller]
    fn shows(&self, view: &WKWebView, text: &str) {
        let script = "return document.querySelector('#text')?.textContent";
        let mut last = json!(null);
        for _ in 0..200 {
            last = self.app.js(view, script);
            if last == json!(text) {
                return;
            }
            self.app.wait(Duration::from_millis(25));
        }
        panic!("the page shows {last}, not {text}");
    }
}

/// Nobody answers, then somebody does; hot reload; moving about; and the server gone again.
pub fn a_running_app_with_hot_reload(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let port = {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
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

//! App URLs in the tests, whatever engine draws them (#520): a small dev server on this computer's
//! loopback, with hot reload over a WebSocket, and the service that has its page open.

use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, Ipv4Addr, TcpListener, TcpStream};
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
use combine_app::pages::engine::{AppEngine, Place};
use combine_app::pages::service::{PageEvent, PageSink, PageState};
use combine_protocol::AppUrl;
use serde_json::{json, Value};

use super::host::host;
use super::rig::Turns;

/// The views of the program under test.
pub trait Views: Turns {
    type View: Clone;
    /// All of them, an agent's hidden ones first.
    fn views(&self) -> Vec<Self::View>;
    fn wait(&self, time: Duration);
    /// Runs `body` in a page, as an async function, and gives what it returns.
    #[track_caller]
    fn js(&self, view: &Self::View, body: &str) -> Value;
}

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
    /// The path of each request, and after it the number of an agent's step, if it had one.
    heard: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    listens: Option<thread::JoinHandle<()>>,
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

/// The header an engine may mark an agent's step with.
const STEP: &str = "x-combine-step";

fn serve(
    mut stream: TcpStream,
    text: &Mutex<String>,
    hot: &Mutex<Vec<TcpStream>>,
    heard: &Mutex<Vec<String>>,
) {
    let mut reader = BufReader::new(stream.try_clone().unwrap());
    loop {
        let (mut path, mut key, mut cookie) = (String::new(), None, String::new());
        let mut step = String::new();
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
                } else if name.eq_ignore_ascii_case(STEP) {
                    step = format!(" {value}");
                }
            }
        }
        heard.lock().unwrap().push(format!("{path}{step}"));
        if let Some(key) = key {
            let head = format!("HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {}\r\n\r\n", accept(&key));
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            hot.lock().unwrap().push(stream);
            return;
        }
        let away = path.strip_prefix("/away?");
        let away = away.map(|to| format!("http://127.0.0.1:{to}/out"));
        // To another path of its own.
        let on = path.strip_prefix("/to?").map(str::to_owned);
        if let Some(to) = away.or(on) {
            let head = format!("HTTP/1.1 302 Found\r\nLocation: {to}\r\nContent-Length: 0\r\n\r\n");
            if stream.write_all(head.as_bytes()).is_err() {
                return;
            }
            continue;
        }
        if path == "/half" {
            // More is promised than comes.
            let head =
                "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 999999\r\n\r\n";
            // An engine may wait for this much before it shows anything.
            let most = " ".repeat(100_000);
            let _ = stream.write_all((head.to_owned() + PAGE + &most).as_bytes());
            std::thread::sleep(std::time::Duration::from_millis(500));
            // To drop it isn't enough: `open` has it as well.
            let _ = stream.shutdown(std::net::Shutdown::Both);
            return;
        }
        if path.starts_with("/slow") {
            thread::sleep(Duration::from_millis(500));
        }
        let mut kind = "text/html";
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
            "/worker.js" => {
                kind = "text/javascript";
                let answers = "onfetch = (event) => {
                    if (event.request.url.endsWith('/by-worker')) event.respondWith(new Response('worker'));
                }; onactivate = (event) => event.waitUntil(clients.claim());";
                ("200 OK", String::new(), answers.to_owned())
            }
            "/data.bin" => {
                kind = "application/octet-stream";
                ("200 OK", String::new(), "x".to_owned())
            }
            // One with a part that takes its time.
            "/with-slow" => (
                "200 OK",
                String::new(),
                "<title>slow</title><img src=/slow/image>".to_owned(),
            ),
            "/file" => (
                "200 OK",
                "Content-Disposition: attachment\r\n".to_owned(),
                "x".to_owned(),
            ),
            other => {
                // A script that sends it on.
                let on = other.strip_prefix("/on?");
                let on = on
                    .map(|to| format!("<title>on</title><script>location.href = '{to}'</script>"));
                let page = on.unwrap_or_else(|| PAGE.to_owned());
                ("200 OK", String::new(), page)
            }
        };
        let head = format!(
            "HTTP/1.1 {status}\r\nContent-Type: {kind}\r\nContent-Length: {}\r\n{more}\r\n",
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
        Dev::start_at(Ipv4Addr::LOCALHOST.into(), port)
    }

    pub fn start_at(address: IpAddr, port: u16) -> Dev {
        let listener = TcpListener::bind((address, port)).expect("the dev server's port");
        listener.set_nonblocking(true).unwrap();
        let mut dev = Dev {
            port: listener.local_addr().unwrap().port(),
            text: Arc::new(Mutex::new("first".to_owned())),
            hot: Arc::default(),
            open: Arc::default(),
            heard: Arc::default(),
            stop: Arc::default(),
            listens: None,
        };
        let (text, hot, open, stop) = (
            Arc::clone(&dev.text),
            Arc::clone(&dev.hot),
            Arc::clone(&dev.open),
            Arc::clone(&dev.stop),
        );
        let heard = Arc::clone(&dev.heard);
        let listens = thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let Ok((stream, _)) = listener.accept() else {
                    thread::sleep(Duration::from_millis(5));
                    continue;
                };
                stream.set_nonblocking(false).unwrap();
                open.lock().unwrap().push(stream.try_clone().unwrap());
                let (text, hot) = (Arc::clone(&text), Arc::clone(&hot));
                let heard = Arc::clone(&heard);
                thread::spawn(move || serve(stream, &text, &hot, &heard));
            }
        });
        dev.listens = Some(listens);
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

    /// What it was asked for since the last call.
    // Only Linux's tests ask.
    #[allow(dead_code)]
    pub fn take_heard(&self) -> Vec<String> {
        std::mem::take(&mut *self.heard.lock().unwrap())
    }

    /// Whether it was asked for `path` since then.
    #[allow(dead_code)]
    pub fn heard(&self, path: &str) -> bool {
        let heard = self.heard.lock().unwrap();
        heard
            .iter()
            .any(|line| line.split(' ').next() == Some(path))
    }

    /// How many connections it had so far.
    #[allow(dead_code)]
    pub fn connections(&self) -> usize {
        self.open.lock().unwrap().len()
    }

    pub fn stop(self) {
        self.stop.store(true, Ordering::SeqCst);
        // Until then a connection could still be taken, and break off instead of being refused.
        if let Some(listens) = self.listens {
            listens.join().unwrap();
        }
        for stream in self.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
    }
}

/// The app with its tabs of app URLs, each of a program on this computer.
pub struct Rig<'a, A: Views> {
    pub app: &'a A,
    pub service: AppsService,
    pub events: Receiver<PageEvent>,
}

pub fn url(port: u16) -> AppUrl {
    AppUrl::parse("dev", &format!("http://localhost:{port}/"), &[]).unwrap()
}

impl<'a, A: Views> Rig<'a, A> {
    /// Starts the service with an engine made for its queue.
    pub fn start(
        app: &'a A,
        dir: &Path,
        engine: impl FnOnce(&AppsQueue) -> Box<dyn AppEngine>,
    ) -> Self {
        let queue = AppsQueue::default();
        let (tx, events) = mpsc::channel();
        let engine = engine(&queue);
        let ways = Here(queue.ways(), AtomicU64::new(1));
        let service = AppsService::start(
            queue,
            Some(&dir.join("app-stores.json")),
            Box::new(ways),
            Box::new(Sink(tx)),
            engine,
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
        self.open_at(self.page(port), url(port));
    }

    pub fn open_at(&self, page: PageRef, app: AppUrl) {
        let place = Place {
            x: 20.0,
            y: 30.0,
            width: 400.0,
            height: 300.0,
            under: false,
        };
        self.service.open(page, app, 1, place, true);
    }

    #[track_caller]
    pub fn until(&self, what: &str, is: impl Fn(&PageState) -> bool) {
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
    pub fn loaded(&self) -> A::View {
        self.until("page", |state| matches!(state, PageState::Loaded { .. }));
        self.app.views().pop().expect("a view")
    }

    #[track_caller]
    pub fn at(&self, address: &str) {
        self.until(
            address,
            |state| matches!(state, PageState::App { app: AppState::At { address: at, .. } } if at == address),
        );
    }

    /// Waits until the page shows `text`.
    #[track_caller]
    pub fn shows(&self, view: &A::View, text: &str) {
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

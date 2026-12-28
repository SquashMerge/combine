//! The program the pages run in: a window nobody sees, a main view standing in for Combine's
//! own, and the pages service with a host the test plays.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::{c_char, CStr};
use std::path::{Path, PathBuf};
use std::ptr::NonNull;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use block2::RcBlock;
use combine_app::pages::address::{page_version, sha256_hex, PageKey, PageRef, StoreId};
use combine_app::pages::apps::{AppsQueue, AppsService, Ways};
use combine_app::pages::drive::{CopySlot, DriveLink, Drives, PageHosts, Times, COPIES_MAX};
use combine_app::pages::engine::Place;
use combine_app::pages::fetch::Ask;
use combine_app::pages::mac::{MacEngine, Needs};
use combine_app::pages::sdk;
use combine_app::pages::service::{
    Decision, FromHost, HostReports, Link, PageEvent, PageSink, PageState, PagesDirs, PagesQueue,
    PagesService,
};
use combine_protocol::{
    ErrorCode, HostId, PageChanged, PageData, PageDriven, PageFileInfo, PageFiles,
    PageHosts as Sites, PageOutcome, PagePart, PageReport, PageSummary, PanelLifetime, PanelState,
    PanelSummary, Panels, Renderer, RequestId, MAX_PAGE_CHUNK,
};
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2::{class, define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSApplicationActivationPolicy, NSBackingStoreType, NSEvent, NSEventMask, NSView,
    NSWindow, NSWindowStyleMask,
};
use objc2_foundation::{
    NSArray, NSDate, NSError, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSUUID,
};
use objc2_web_kit::{WKWebView, WKWebsiteDataStore};
use raw_window_handle::{AppKitWindowHandle, HandleError, HasWindowHandle, WindowHandle};
use serde_json::Value;
use wry::{WebView, WebViewBuilder};

/// The longest any one thing may take. Nothing waits this long unless it is broken.
pub const PATIENCE: Duration = Duration::from_secs(20);

thread_local! {
    /// Whether the window says that it has the keyboard, which it never gets.
    static CLAIMS_KEY: Cell<bool> = const { Cell::new(false) };
}

define_class!(
    // SAFETY: NSWindow has no rules this breaks, and this one has no `Drop`.
    #[unsafe(super(NSWindow))]
    #[thread_kind = MainThreadOnly]
    struct TestWindow;

    impl TestWindow {
        #[unsafe(method(isKeyWindow))]
        fn is_key(&self) -> bool {
            CLAIMS_KEY.get()
        }
    }
);

type Call = Box<dyn FnOnce() + Send>;

/// The app's window and main thread. One per program.
pub struct App {
    pub mtm: MainThreadMarker,
    pub window: Retained<NSWindow>,
    /// Stands in for the view of Combine's own page.
    pub main: WebView,
    /// How often a page got through to one of the app's own schemes or its handler.
    pub main_asked: Arc<AtomicUsize>,
    calls: Receiver<Call>,
    calling: Sender<Call>,
}

pub struct Parent(pub Retained<NSView>);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view = std::ptr::NonNull::from(&*self.0).cast();
        // SAFETY: the view lives as long as `self`.
        Ok(unsafe { WindowHandle::borrow_raw(AppKitWindowHandle::new(view).into()) })
    }
}

impl App {
    pub fn new() -> App {
        let mtm = MainThreadMarker::new().expect("the main thread");
        let app = NSApplication::sharedApplication(mtm);
        app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
        app.finishLaunching();
        // Far off every screen, behind everything, and never the window that has the keyboard.
        let rect = NSRect::new(
            NSPoint::new(-20_000.0, -20_000.0),
            NSSize::new(640.0, 480.0),
        );
        // SAFETY: a plain window, made and kept on the main thread.
        let window = unsafe {
            let window: Retained<TestWindow> = msg_send![
                TestWindow::alloc(mtm),
                initWithContentRect: rect,
                styleMask: NSWindowStyleMask::Borderless,
                backing: NSBackingStoreType::Buffered,
                defer: false,
            ];
            let window = window.into_super();
            window.setReleasedWhenClosed(false);
            window
        };
        window.orderBack(None);
        let main_asked = Arc::new(AtomicUsize::new(0));
        let own = |asked: &Arc<AtomicUsize>| {
            let asked = Arc::clone(asked);
            move |_: wry::WebViewId<'_>, _: wry::http::Request<Vec<u8>>| {
                asked.fetch_add(1, Ordering::Relaxed);
                wry::http::Response::new(std::borrow::Cow::Borrowed(&b"<title>app</title>"[..]))
            }
        };
        let told = Arc::clone(&main_asked);
        let content = window.contentView().expect("a content view");
        let main = WebViewBuilder::new()
            .with_id("main")
            .with_incognito(true)
            .with_bounds(wry::Rect {
                position: wry::dpi::LogicalPosition::new(0, 0).into(),
                size: wry::dpi::LogicalSize::new(640, 480).into(),
            })
            .with_focused(false)
            .with_html("<title>main</title>")
            .with_custom_protocol("tauri".to_owned(), own(&main_asked))
            .with_custom_protocol("ipc".to_owned(), own(&main_asked))
            .with_custom_protocol("asset".to_owned(), own(&main_asked))
            .with_ipc_handler(move |_| {
                told.fetch_add(1, Ordering::Relaxed);
            })
            .build_as_child(&Parent(content))
            .expect("the main view");
        let (calling, calls) = mpsc::channel();
        let app = App {
            mtm,
            window,
            main,
            main_asked,
            calls,
            calling,
        };
        // Until its document is there, a script would run in the empty one before it.
        let loaded = || {
            // SAFETY: a plain getter of a live view.
            let title = unsafe { app.main_view().title() };
            title.is_some_and(|title| title.to_string() == "main")
        };
        assert!(app.until(loaded), "the main view's document");
        app
    }

    /// The way to this thread for an engine.
    pub fn call(&self) -> Box<dyn Fn(Call) + Send + Sync> {
        let calling = Mutex::new(self.calling.clone());
        Box::new(move |call| {
            let _ = calling.lock().unwrap().send(call);
        })
    }

    /// Lets the main thread work until `done`, or says false once `PATIENCE` is over.
    pub fn until(&self, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + PATIENCE;
        loop {
            self.turn();
            if done() {
                return true;
            }
            if Instant::now() > end {
                return false;
            }
        }
    }

    pub fn wait(&self, time: Duration) {
        let end = Instant::now() + time;
        while Instant::now() < end {
            self.turn();
        }
    }

    fn turn(&self) {
        // As the app's own loop does it, so that what was closed is really gone after a turn.
        autoreleasepool(|_| {
            while let Ok(call) = self.calls.try_recv() {
                call();
            }
            NSRunLoop::currentRunLoop().runUntilDate(&NSDate::dateWithTimeIntervalSinceNow(0.005));
        });
    }

    /// The pages' views, oldest first.
    pub fn views(&self) -> Vec<Retained<WKWebView>> {
        let main = Retained::as_ptr(&self.main_view()).cast::<NSView>();
        autoreleasepool(|_| {
            let content = self.window.contentView().expect("a content view");
            content
                .subviews()
                .iter()
                .filter(|view| Retained::as_ptr(view) != main)
                .filter_map(|view| view.downcast::<WKWebView>().ok())
                .collect()
        })
    }

    pub fn main_view(&self) -> Retained<WKWebView> {
        use wry::WebViewExtMacOS;
        self.main.webview().into_super()
    }

    /// Runs `body` in a page, as an async function, and gives what it returns.
    pub fn js(&self, view: &WKWebView, body: &str) -> Value {
        let body = format!("return JSON.stringify((await (async () => {{ {body} }})()) ?? null)");
        let answer: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
        let given = Rc::clone(&answer);
        let done = RcBlock::new(move |value: *mut AnyObject, error: *mut NSError| {
            // SAFETY: WebKit passes null or live objects.
            let said = unsafe {
                match (value.as_ref(), error.as_ref()) {
                    (_, Some(error)) => Err(format!("{:?}", error.userInfo())),
                    (Some(value), None) => Ok(value
                        .downcast_ref::<NSString>()
                        .map_or_else(String::new, NSString::to_string)),
                    (None, None) => Ok("null".to_owned()),
                }
            };
            *given.borrow_mut() = Some(said);
        });
        // SAFETY: a public call with the types it takes, on the main thread.
        autoreleasepool(|_| unsafe {
            let world: Retained<AnyObject> = msg_send![class!(WKContentWorld), pageWorld];
            let none: *const AnyObject = std::ptr::null();
            let _: () = msg_send![
                view,
                callAsyncJavaScript: &*NSString::from_str(&body),
                arguments: none,
                inFrame: none,
                inContentWorld: &*world,
                completionHandler: &*done
            ];
        });
        assert!(
            self.until(|| answer.borrow().is_some()),
            "the page didn't answer: {body}"
        );
        let answer = answer.borrow_mut().take().expect("an answer");
        let text = answer.unwrap_or_else(|error| panic!("the script failed: {error}\n{body}"));
        serde_json::from_str(&text).expect("JSON")
    }

    /// The names of the data stores that exist, as this program's WebKit lists them.
    pub fn stores(&self) -> Vec<String> {
        let found: Rc<RefCell<Option<Vec<String>>>> = Rc::default();
        let given = Rc::clone(&found);
        let done = RcBlock::new(move |ids: std::ptr::NonNull<NSArray<NSUUID>>| {
            // SAFETY: WebKit passes a live list.
            let ids = unsafe { ids.as_ref() };
            let hex =
                |id: Retained<NSUUID>| id.UUIDString().to_string().replace('-', "").to_lowercase();
            *given.borrow_mut() = Some(ids.iter().map(hex).collect());
        });
        // SAFETY: on the main thread, with the block type WebKit calls.
        unsafe { WKWebsiteDataStore::fetchAllDataStoreIdentifiers(&done, self.mtm) };
        assert!(self.until(|| found.borrow().is_some()), "no list of stores");
        let list = found.borrow_mut().take();
        list.expect("a list")
    }

    /// Whether this program has, or could have, the user's attention.
    pub fn is_in_front(&self) -> bool {
        let app = NSApplication::sharedApplication(self.mtm);
        app.isActive() || app.keyWindow().is_some() || self.window.isMainWindow()
    }

    /// Has the window say that it is the one with the keyboard while `run` runs. It isn't, so no
    /// key the user presses gets here.
    pub fn as_key<T>(&self, run: impl FnOnce() -> T) -> T {
        CLAIMS_KEY.set(true);
        let done = std::panic::catch_unwind(std::panic::AssertUnwindSafe(run));
        CLAIMS_KEY.set(false);
        done.unwrap_or_else(|panic| std::panic::resume_unwind(panic))
    }

    /// Hands the app an event as its own loop would. AppKit drops a key when no window of the
    /// program has the keyboard, so the window gets one here, unless a monitor kept it.
    pub fn send(&self, event: &NSEvent) {
        let passed = Rc::new(Cell::new(false));
        let mark = Rc::clone(&passed);
        // The last monitor to be added is the last to be asked.
        let seen = RcBlock::new(move |event: NonNull<NSEvent>| -> *mut NSEvent {
            mark.set(true);
            event.as_ptr()
        });
        autoreleasepool(|_| {
            // SAFETY: the block gives back the event it got, and the monitor goes again below.
            unsafe {
                let last = NSEvent::addLocalMonitorForEventsMatchingMask_handler(
                    NSEventMask::KeyDown,
                    &seen,
                )
                .expect("a monitor");
                NSApplication::sharedApplication(self.mtm).sendEvent(event);
                NSEvent::removeMonitor(&last);
            }
            if passed.get() {
                self.window.sendEvent(event);
            }
        });
    }
}

#[link(name = "Network", kind = "framework")]
extern "C" {
    fn nw_endpoint_create_host(host: *const c_char, port: *const c_char) -> *mut AnyObject;
    fn nw_proxy_config_create_socksv5(endpoint: *mut AnyObject) -> *mut AnyObject;
    fn nw_proxy_config_set_failover_allowed(config: *mut AnyObject, allowed: bool);
}

/// Sends every name a store's pages ask for to the proxy, so that none is looked up. WebKit
/// itself keeps this Mac's own names and addresses from any proxy.
pub fn set_proxy(store: &WKWebsiteDataStore, port: u16) {
    let port = std::ffi::CString::new(port.to_string()).expect("a number");
    let host: &CStr = c"127.0.0.1";
    // SAFETY: Network's calls with live strings; each gives an object this owns.
    unsafe {
        let endpoint = Retained::from_raw(nw_endpoint_create_host(host.as_ptr(), port.as_ptr()))
            .expect("an endpoint");
        let endpoint = Retained::as_ptr(&endpoint).cast_mut();
        let config = Retained::from_raw(nw_proxy_config_create_socksv5(endpoint)).expect("a proxy");
        nw_proxy_config_set_failover_allowed(Retained::as_ptr(&config).cast_mut(), false);
        let list = NSArray::from_retained_slice(&[config]);
        let key = NSString::from_str("proxyConfigurations");
        let _: () = msg_send![store, setValue: &*list, forKey: &*key];
    }
}

pub fn store(id: StoreId, mtm: MainThreadMarker) -> Retained<WKWebsiteDataStore> {
    // SAFETY: on the main thread, on a macOS that has it.
    autoreleasepool(|_| unsafe {
        WKWebsiteDataStore::dataStoreForIdentifier(&NSUUID::from_bytes(id.0), mtm)
    })
}

/// A page as its host has it.
#[derive(Clone, Default)]
pub struct HostPage {
    pub version: String,
    pub hosts: Vec<String>,
    pub key: String,
    pub allowed: bool,
    pub files: BTreeMap<String, String>,
}

/// The host the test plays. It answers each ask at once.
struct Host {
    pages: Arc<Mutex<BTreeMap<String, HostPage>>>,
    reports: HostReports,
    /// The number of the connection to it.
    session: Arc<AtomicU64>,
    next: AtomicU64,
    saved: Arc<Saved>,
}

/// What the pages of the host saved, by panel, and how the host takes what they ask.
#[derive(Default)]
pub struct Saved {
    pub texts: Mutex<BTreeMap<String, String>>,
    pub asked: AtomicUsize,
    /// It answers nothing for now.
    pub silent: AtomicBool,
}

pub fn host() -> HostId {
    HostId("host".to_owned())
}

pub fn page_ref(panel: &str) -> PageRef {
    PageRef {
        host: host(),
        space: "/space".to_owned(),
        panel: panel.to_owned(),
    }
}

impl Link for Host {
    fn ask(&self, ask: &Ask) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        let session = self.session.load(Ordering::Relaxed);
        let (Ask::Version { page, version } | Ask::File { page, version, .. }) = ask;
        let pages = self.pages.lock().unwrap();
        let known = pages.get(&page.panel);
        let Some(known) = known.filter(|known| known.allowed && known.version == *version) else {
            self.reports.send(
                &page.host,
                session,
                FromHost::Error {
                    request,
                    code: ErrorCode::NotApproved,
                    message: "not approved".to_owned(),
                },
            );
            return Some(request);
        };
        match ask {
            Ask::Version { .. } => {
                let files = known.files.iter().map(|(path, text)| PageFileInfo {
                    path: path.clone(),
                    size: text.len() as u64,
                    hash: sha256_hex(text.as_bytes()),
                });
                let files = PageFiles {
                    request,
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    version: version.clone(),
                    key: known.key.clone(),
                    hosts: known.hosts.clone(),
                    files: files.collect(),
                };
                self.reports
                    .send(&page.host, session, FromHost::Files(files));
            }
            Ask::File { path, .. } => {
                self.send(page, request, known.files[path].as_bytes());
            }
        }
        Some(request)
    }

    fn decide(&self, _: &PageRef, _: &Decision) -> Option<RequestId> {
        None
    }

    fn data(&self, page: &PageRef, _: u64, _: &str, ask: &sdk::Ask) -> Option<RequestId> {
        let request = RequestId(self.next.fetch_add(1, Ordering::Relaxed));
        self.saved.asked.fetch_add(1, Ordering::Relaxed);
        if self.saved.silent.load(Ordering::Relaxed) {
            return Some(request);
        }
        let mut texts = self.saved.texts.lock().unwrap();
        match ask {
            sdk::Ask::Save(text) => {
                texts.insert(page.panel.clone(), text.clone());
                self.say(page, FromHost::Decided(request));
            }
            sdk::Ask::Load => {
                let text = texts.get(&page.panel).cloned().unwrap_or_default();
                self.send(page, request, text.as_bytes());
            }
        }
        Some(request)
    }

    // It took the whole text when it was asked.
    fn part(&self, _: &HostId, _: u64, _: RequestId, _: Vec<u8>) -> bool {
        true
    }
}

impl Host {
    fn say(&self, page: &PageRef, said: FromHost) {
        let session = self.session.load(Ordering::Relaxed);
        self.reports.send(&page.host, session, said);
    }

    /// Sends bytes in the parts a host sends them in.
    fn send(&self, page: &PageRef, request: RequestId, bytes: &[u8]) {
        let mut offset = 0;
        loop {
            let end = bytes.len().min(offset + MAX_PAGE_CHUNK);
            let data = PageData {
                request,
                offset: offset as u64,
                size: bytes.len() as u64,
                bytes: bytes[offset..end].to_vec(),
            };
            self.say(page, FromHost::Data(data));
            offset = end;
            if offset == bytes.len() {
                return;
            }
        }
    }
}

struct Sink(Sender<PageEvent>);

impl PageSink for Sink {
    fn page(&self, event: PageEvent) {
        let _ = self.0.send(event);
    }
}

enum Told {
    Part(PagePart),
    Driven(PageDriven),
}

/// Whether apps of the host are reached at ports of this Mac, too.
struct Tells(Sender<Told>, bool, Drives);

impl DriveLink for Tells {
    fn part(&self, host: &HostId, session: u64, part: PagePart) -> bool {
        self.2.arrived(host, session, part.run);
        self.0.send(Told::Part(part)).is_ok()
    }
    fn driven(&self, _: &HostId, _: u64, driven: PageDriven) {
        let _ = self.0.send(Told::Driven(driven));
    }
    fn opens_ports(&self, _: &HostId) -> bool {
        self.1
    }
}

/// What the app told the host of the agents' runs.
pub struct Copies {
    told: Receiver<Told>,
    parts: RefCell<Vec<u8>>,
}

impl Copies {
    /// The answer to a run, and its picture.
    #[track_caller]
    pub fn answer(&self, app: &App, run: u64) -> (PageOutcome, Vec<u8>) {
        let mut outcome = None;
        let came = app.until(|| {
            while let Ok(told) = self.told.try_recv() {
                match told {
                    Told::Part(part) => self.parts.borrow_mut().extend(part.bytes),
                    Told::Driven(driven) => {
                        assert_eq!(driven.run, run);
                        outcome = Some(driven.outcome);
                        return true;
                    }
                }
            }
            false
        });
        assert!(came, "run {run} has no answer");
        let (mut outcome, mut parts) = (outcome.expect("an answer"), self.parts.take());
        let mut jpeg = Vec::new();
        if let PageOutcome::Done { report } = &mut outcome {
            let words = usize::try_from(report.words).unwrap();
            jpeg = parts.split_off(words);
            assert!(words == 0 || report.put_words(&parts));
        }
        (outcome, jpeg)
    }

    #[track_caller]
    pub fn report(&self, app: &App, run: u64) -> (PageReport, Vec<u8>) {
        match self.answer(app, run) {
            (PageOutcome::Done { report }, jpeg) => (*report, jpeg),
            (other, _) => panic!("{other:?}"),
        }
    }
}

/// A host that is never asked for a page.
struct NoHost;
impl Link for NoHost {
    fn ask(&self, _: &Ask) -> Option<RequestId> {
        None
    }
    fn decide(&self, _: &PageRef, _: &Decision) -> Option<RequestId> {
        None
    }
    fn data(&self, _: &PageRef, _: u64, _: &str, _: &sdk::Ask) -> Option<RequestId> {
        None
    }
    fn part(&self, _: &HostId, _: u64, _: RequestId, _: Vec<u8>) -> bool {
        false
    }
}

/// Lets agents have hidden pages of apps, one for each of `queues`, by the ways `way` gives. They
/// hold ports of this Mac if `opens_ports`.
pub fn hidden_apps(
    app: &App,
    dir: &Path,
    drives: &Drives,
    queues: Vec<AppsQueue>,
    way: impl Fn(&AppsQueue) -> Box<dyn Ways>,
    opens_ports: bool,
    times: Times,
) -> Copies {
    let (tell, told) = mpsc::channel();
    let slots = queues.into_iter().enumerate().map(|(slot, queue)| {
        let dir = dir.join(format!("hidden-{slot}"));
        let engine = |reports, rules: &str| {
            let needs = Needs::new(rules_dir(&dir.join(rules)));
            let main = app.main_view().into_super();
            Box::new(MacEngine::new(main, needs, reports, app.call(), app.mtm))
        };
        let pages = PagesQueue::default();
        let hosts = pages.hosts();
        let dirs = PagesDirs {
            cache: dir.join("files"),
            stores: None,
        };
        let drawn = engine(pages.engine(), "pages");
        let sink = Box::new(drives.sink(slot));
        let service = PagesService::start(pages, &dirs, Box::new(NoHost), sink, drawn);
        let (ways, drawn) = (way(&queue), engine(queue.engine(), "apps"));
        let sink = Box::new(drives.sink(slot));
        CopySlot {
            service,
            hosts,
            apps: Some(AppsService::start(queue, None, ways, sink, drawn)),
        }
    });
    let slots: Vec<CopySlot> = slots.collect();
    let shown = slots[0].service.handle();
    drives.start(
        slots,
        shown,
        Box::new(Tells(tell, opens_ports, drives.clone())),
        times,
    );
    Copies {
        told,
        parts: RefCell::default(),
    }
}

/// The pages of one run of the app, with its folders.
pub struct Rig<'a> {
    pub app: &'a App,
    pub service: PagesService,
    pages: Arc<Mutex<BTreeMap<String, HostPage>>>,
    pub hosts: PageHosts,
    session: Arc<AtomicU64>,
    pub saved: Arc<Saved>,
    events: Receiver<PageEvent>,
    /// The events taken from the service so far, by panel.
    seen: RefCell<Vec<PageEvent>>,
}

impl Drop for Rig<'_> {
    /// The copies' services hold the drives, and the drives them: neither goes by itself.
    fn drop(&mut self) {
        self.hosts.drives.stop();
    }
}

impl<'a> Rig<'a> {
    pub fn new(app: &'a App, dir: &Path) -> Rig<'a> {
        Rig::with(app, dir, Needs::new(rules_dir(dir)))
    }

    pub fn with(app: &'a App, dir: &Path, needs: Needs) -> Rig<'a> {
        let queue = PagesQueue::default();
        let hosts = queue.hosts();
        let (tx, events) = mpsc::channel();
        let pages: Arc<Mutex<BTreeMap<String, HostPage>>> = Arc::default();
        let calling = app.calling.clone();
        let engine = MacEngine::new(
            app.main_view().into_super(),
            needs,
            queue.engine(),
            Box::new(move |call| {
                let _ = calling.send(call);
            }),
            app.mtm,
        );
        let session = Arc::new(AtomicU64::new(1));
        let link = Host {
            pages: Arc::clone(&pages),
            reports: hosts.clone(),
            session: Arc::clone(&session),
            next: AtomicU64::new(1),
            saved: Arc::default(),
        };
        let saved = Arc::clone(&link.saved);
        let service = PagesService::start(
            queue,
            &PagesDirs {
                cache: dir.join("files"),
                stores: Some(dir.join("stores.json")),
            },
            Box::new(link),
            Box::new(Sink(tx)),
            Box::new(engine),
        );
        hosts.send(&host(), 1, FromHost::Connected);
        service.app_loaded();
        Rig {
            app,
            service,
            pages,
            hosts: PageHosts {
                pages: hosts,
                drives: Drives::default(),
            },
            session,
            saved,
            events,
            seen: RefCell::default(),
        }
    }

    /// Lets agents have test copies of the host's pages. Gives what the app tells the host.
    pub fn copies(&self, dir: &Path, times: Times) -> Copies {
        let drives = &self.hosts.drives;
        let (tell, told) = mpsc::channel();
        let slots = (0..COPIES_MAX).map(|slot| {
            let dir = dir.join(format!("copy-{slot}"));
            let queue = PagesQueue::default();
            let hosts = queue.hosts();
            let calling = self.app.calling.clone();
            let engine = MacEngine::new(
                self.app.main_view().into_super(),
                Needs::new(rules_dir(&dir)),
                queue.engine(),
                Box::new(move |call| {
                    let _ = calling.send(call);
                }),
                self.app.mtm,
            );
            let link = Host {
                pages: Arc::clone(&self.pages),
                reports: hosts.clone(),
                session: Arc::clone(&self.session),
                next: AtomicU64::new(1),
                saved: Arc::clone(&self.saved),
            };
            let dirs = PagesDirs {
                cache: dir.join("files"),
                stores: None,
            };
            let sink = Box::new(drives.sink(slot));
            let service = PagesService::start(queue, &dirs, Box::new(link), sink, Box::new(engine));
            CopySlot {
                service,
                hosts,
                apps: None,
            }
        });
        let link = Box::new(Tells(tell, false, drives.clone()));
        drives.start(slots.collect(), self.service.handle(), link, times);
        Copies {
            told,
            parts: RefCell::default(),
        }
    }

    /// The page as its host has it.
    pub fn host_page(&self, panel: &str) -> HostPage {
        self.pages.lock().unwrap()[panel].clone()
    }

    pub fn say(&self, said: FromHost) {
        let session = self.session.load(Ordering::Relaxed);
        self.hosts.send(&host(), session, said);
    }

    /// The host is back, over a new connection.
    pub fn connect_again(&self) {
        self.session.fetch_add(1, Ordering::Relaxed);
        self.say(FromHost::Connected);
    }

    /// Gives the host a page that may load, or a new version of one.
    pub fn put(&self, panel: &str, hosts: &[&str], files: &[(&str, &str)]) {
        let hashes: Vec<(&str, String)> = files
            .iter()
            .map(|(path, text)| (*path, sha256_hex(text.as_bytes())))
            .collect();
        let hashes: Vec<(&str, &str)> = hashes.iter().map(|(p, h)| (*p, h.as_str())).collect();
        let sites = Sites::parse(hosts).expect("sites");
        let page = HostPage {
            version: page_version(&sites, &hashes).expect("a version"),
            hosts: hosts.iter().map(|host| (*host).to_owned()).collect(),
            key: "record".to_owned(),
            allowed: true,
            files: files
                .iter()
                .map(|(path, text)| ((*path).to_owned(), (*text).to_owned()))
                .collect(),
        };
        self.pages.lock().unwrap().insert(panel.to_owned(), page);
        self.list();
    }

    pub fn remove(&self, panel: &str) {
        self.pages.lock().unwrap().remove(panel);
        self.list();
    }

    pub fn revoke(&self, panel: &str) {
        let mut pages = self.pages.lock().unwrap();
        let page = pages.get_mut(panel).expect("a page");
        page.allowed = false;
        self.say(FromHost::Changed(PageChanged {
            space: page_ref(panel).space,
            panel: panel.to_owned(),
            version: Some(page.version.clone()),
            allowed: false,
            key: Some(page.key.clone()),
            problem: false,
        }));
    }

    fn list(&self) {
        let pages = self.pages.lock().unwrap();
        let panels = pages.iter().map(|(id, page)| PanelSummary {
            id: id.clone(),
            title: None,
            renderer: Renderer::Web,
            revision: 1,
            state: PanelState::Validated,
            error: None,
            created_by: None,
            lifetime: PanelLifetime::Persistent,
            plugin: None,
            file: None,
            page: Some(Box::new(PageSummary {
                version: Some(page.version.clone()),
                hosts: page.hosts.clone(),
                files: 1,
                bytes: 1,
                made_here: true,
                ask: None,
                new_hosts: Vec::new(),
                changed: Vec::new(),
                changed_more: 0,
                problem: None,
                key: Some(page.key.clone()),
            })),
        });
        self.say(FromHost::Panels(Panels {
            request: None,
            space: page_ref("").space,
            panels: panels.collect(),
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        }));
    }

    pub fn open(&self, panel: &str) {
        let place = Place {
            x: 20.0,
            y: 30.0,
            width: 400.0,
            height: 300.0,
            under: false,
        };
        self.service.open(page_ref(panel), 1, place, true);
    }

    fn collect(&self) {
        let mut seen = self.seen.borrow_mut();
        while let Ok(event) = self.events.try_recv() {
            seen.push(event);
        }
    }

    /// Waits for the first event of a page that `wanted` takes, and forgets those before it.
    #[track_caller]
    pub fn event(&self, panel: &str, wanted: impl Fn(&PageState) -> bool) -> PageState {
        let mut found = None;
        self.app.until(|| {
            self.collect();
            let mut seen = self.seen.borrow_mut();
            let at = seen
                .iter()
                .position(|event| event.panel == panel && wanted(&event.event));
            if let Some(at) = at {
                found = Some(seen.remove(at).event);
                let mut place = 0..;
                seen.retain(|event| {
                    let before = place.next().is_some_and(|n: usize| n < at);
                    !before || event.panel != panel
                });
            }
            found.is_some()
        });
        let Some(found) = found else {
            panic!("{panel} told only this: {:#?}", self.seen.borrow());
        };
        found
    }

    /// Everything a page told since what was last waited for.
    pub fn told(&self, panel: &str) -> Vec<PageState> {
        self.collect();
        let mut told = Vec::new();
        self.seen.borrow_mut().retain(|event| {
            let own = event.panel == panel;
            if own {
                told.push(event.event.clone());
            }
            !own
        });
        told
    }

    /// Opens a page and gives its view once it loaded.
    #[track_caller]
    pub fn shown(&self, panel: &str) -> Retained<WKWebView> {
        self.open(panel);
        self.loaded(panel)
    }

    /// The view of a page once it loaded.
    #[track_caller]
    pub fn loaded(&self, panel: &str) -> Retained<WKWebView> {
        let state = self.event(panel, |state| {
            matches!(state, PageState::Loaded { .. } | PageState::Failed { .. })
        });
        assert!(matches!(state, PageState::Loaded { .. }), "{state:?}");
        let origin = key(panel).origin();
        let view = self.app.views().into_iter().rev().find(|view| {
            // SAFETY: getters of a live view.
            let url = unsafe { view.URL() }.and_then(|url| url.absoluteString());
            url.is_some_and(|url| url.to_string().starts_with(&origin))
        });
        let view = view.expect("the page's view");
        // Its window can't be seen, which WebKit would otherwise slow the page down for.
        // SAFETY: a private setter the macOS here has.
        unsafe {
            let _: () = msg_send![&*view, _setWindowOcclusionDetectionEnabled: false];
        }
        view
    }
}

pub fn rules_dir(dir: &Path) -> PathBuf {
    dir.join("rules")
}

pub fn key(panel: &str) -> PageKey {
    PageKey::new(&page_ref(panel), "record")
}

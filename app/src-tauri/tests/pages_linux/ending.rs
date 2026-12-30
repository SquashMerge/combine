//! When a page is said to be gone, and that it is.
//!
//! The engine's own programs are started through a small script here (`tools/linux-pages-test`), so
//! that a start can be held back.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use combine_app::pages::address::StoreId;
use combine_app::pages::engine::{Engine, EngineEvent, PageContent, Place, ViewId};
use combine_app::pages::linux::ending::{follow, Followed};
use combine_app::pages::linux::Needs;
use combine_app::pages::results::News;
use combine_app::pages::sdk::{Feed, Saves};
use combine_app::pages::serve::PageFolder;
use combine_app::pages::service::PagesQueue;
use combine_protocol::{PageHosts as Sites, PageScheme};
use gtk::prelude::*;
use webkit2gtk::{
    LoadEvent, URISchemeRequestExt, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager,
};

use super::app::{engine, needs, App};
use super::net::Net;
use super::pages::host::key;

pub const NETWORK: &str = "WebKitNetworkProcess";
/// A folder in which a file with one of the programs' names holds its start back, for as many
/// seconds as it says.
const HOLD: &str = "COMBINE_PAGES_HOLD";

/// Holds back the starts of one of the engine's programs, until this is dropped.
pub struct Held(PathBuf);

pub fn hold(program: &str, seconds: u32) -> Held {
    let folder = std::env::var_os(HOLD).expect("tools/linux-pages-test says where");
    let file = PathBuf::from(folder).join(program);
    let _ = fs::remove_file(file.with_extension("held"));
    fs::write(&file, seconds.to_string()).expect("the file");
    Held(file)
}

impl Held {
    /// How many starts are held back so far. One that comes once this is dropped isn't.
    pub fn starts(&self) -> usize {
        let told = fs::read_to_string(self.0.with_extension("held"));
        told.unwrap_or_default().lines().count()
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// A server that takes its time with each answer. It counts the connections, and those that are
/// there still.
struct Slow {
    port: u16,
    came: Arc<AtomicUsize>,
    there: Arc<AtomicUsize>,
}

impl Slow {
    fn new() -> Slow {
        let listener = TcpListener::bind("127.0.0.1:0").expect("a port");
        let port = listener.local_addr().expect("the port").port();
        let slow = Slow {
            port,
            came: Arc::default(),
            there: Arc::default(),
        };
        let (came, there) = (Arc::clone(&slow.came), Arc::clone(&slow.there));
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                came.fetch_add(1, Ordering::SeqCst);
                there.fetch_add(1, Ordering::SeqCst);
                let there = Arc::clone(&there);
                std::thread::spawn(move || {
                    serve(stream);
                    there.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        slow
    }

    fn there(&self) -> usize {
        self.there.load(Ordering::SeqCst)
    }

    fn came(&self) -> usize {
        self.came.load(Ordering::SeqCst)
    }
}

fn serve(mut stream: TcpStream) {
    let _ = stream.write_all(
        b"HTTP/1.1 200 OK\r\ncontent-type: text/plain\r\naccess-control-allow-origin: *\r\n\
          transfer-encoding: chunked\r\n\r\n2\r\nok\r\n",
    );
    // Until the other side is gone, or long after any page here is. The engine has only so many
    // connections to a server, and asks nothing more while all of them wait.
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    while matches!(stream.read(&mut [0; 1024]), Ok(size) if size > 0) {}
    let _ = stream.write_all(b"0\r\n\r\n");
}

/// The processes with a file of `folder` open, found without the code under test.
pub fn holders(folder: &Path) -> Vec<u32> {
    let mut holders = Vec::new();
    for entry in fs::read_dir("/proc").expect("the processes").flatten() {
        let Some(id) = entry.file_name().to_str().and_then(|id| id.parse().ok()) else {
            continue;
        };
        let files = fs::read_dir(entry.path().join("fd")).into_iter().flatten();
        let mut files = files
            .flatten()
            .filter_map(|file| fs::read_link(file.path()).ok());
        if files.any(|file| file.starts_with(folder)) {
            holders.push(id);
        }
    }
    holders
}

pub fn kill(process: u32) {
    signal(process, "KILL");
}

pub fn signal(process: u32, name: &str) {
    let sent = Command::new("kill")
        .args(["-s", name, &process.to_string()])
        .status();
    assert!(sent.expect("kill runs").success());
}

/// What was left of a page when it was said to be gone: processes, and the connections it had made.
type Left = (Vec<u32>, usize);

/// A page without any rules, which asks a server for something every tenth of a second.
struct Page {
    folder: PathBuf,
    server: Slow,
    open: RefCell<Option<(WebView, Followed)>>,
    loaded: Rc<Cell<bool>>,
    gone: Rc<RefCell<Option<Left>>>,
}

fn open(app: &App, folder: &Path) -> Page {
    fs::create_dir_all(folder).expect("a folder");
    let folder = folder.canonicalize().expect("a folder");
    let server = Slow::new();
    let followed = follow(&folder).expect("the processes can be told");
    let path = |name: &str| folder.join(name).to_str().expect("a path").to_owned();
    let data = WebsiteDataManager::builder()
        .base_data_directory(path("data"))
        .base_cache_directory(path("cache"))
        .build();
    let context = WebContext::with_website_data_manager(&data);
    let port = server.port;
    context.register_uri_scheme("combine-page", move |request| {
        let text = format!(
            "<title>page</title><script>
               setInterval(() => fetch('http://127.0.0.1:{port}/').catch(() => 0), 100)
             </script>"
        );
        let bytes = gtk::glib::Bytes::from_owned(text.into_bytes());
        let size = i64::try_from(bytes.len()).expect("a size");
        let stream = gtk::gio::MemoryInputStream::from_bytes(&bytes);
        request.finish(&stream, size, Some("text/html"));
    });
    let view = WebView::with_context(&context);
    followed.holds(&view);
    followed.holds(&context);
    followed.holds(&data);
    let loaded = Rc::new(Cell::new(false));
    let told = Rc::clone(&loaded);
    view.connect_load_changed(move |_, event| told.set(told.get() || event == LoadEvent::Finished));
    app.ground().add_overlay(&view);
    view.show();
    view.load_uri("combine-page://page/");
    Page {
        folder,
        server,
        open: RefCell::new(Some((view, followed))),
        loaded,
        gone: Rc::default(),
    }
}

impl Page {
    /// Waits until it has connections.
    #[track_caller]
    fn connects(&self, app: &App) {
        let more = self.server.came();
        assert!(app.until(|| self.loaded.get()), "it never loaded");
        assert!(app.until(|| self.server.came() > more), "it never asked");
        self.open.borrow().as_ref().expect("an open page").1.look();
    }

    fn close(&self) {
        let (view, followed) = self.open.take().expect("an open page");
        // SAFETY: the view is this test's, and nothing uses it after this.
        unsafe { view.destroy() };
        drop(view);
        let (folder, gone) = (self.folder.clone(), Rc::clone(&self.gone));
        let came = Arc::clone(&self.server.came);
        followed.closed(move || {
            let said = (holders(&folder), came.load(Ordering::SeqCst));
            assert!(gone.replace(Some(said)).is_none(), "it was said twice");
        });
    }

    /// Whether it was said to be gone, within `time`. If so, it has to be true.
    #[track_caller]
    fn gone(&self, app: &App, time: Duration) -> bool {
        if !app.within(time, || self.gone.borrow().is_some()) {
            return false;
        }
        let gone = self.gone.borrow();
        let (holders, came) = gone.as_ref().expect("what was left");
        assert!(holders.is_empty(), "gone, but these are left: {holders:?}");
        app.wait(Duration::from_millis(500));
        assert_eq!(self.server.there(), 0, "gone, but it is connected");
        assert_eq!(self.server.came(), *came, "gone, but it connected again");
        true
    }

    #[track_caller]
    fn is_gone(&self, app: &App) {
        assert!(self.gone(app, Duration::from_secs(10)), "never gone");
    }
}

const MOMENT: Duration = Duration::from_millis(1500);

pub fn the_end_of_a_page(app: &App, _: &Net, dir: &Path) {
    let stores = dir.join("stores");
    // Alone, with requests under way.
    let page = open(app, &stores.join("alone"));
    page.connects(app);
    assert!(page.server.there() > 0);
    page.close();
    page.is_gone(app);

    two_at_once(app, &stores.join("a"), &stores.join("b"));
    // A copy beside an open page. It has a data manager and a folder of its own, so it is as
    // another page.
    two_at_once(app, &stores.join("c"), &dir.join("copies/0"));
    two_at_once(app, &dir.join("copies/1"), &stores.join("d"));
    started_late(app, &stores.join("late"));
    started_again(app, &stores.join("again"));
    started_again_after_the_close(app, &stores.join("again-late"));
    nobody_knows(app, &stores);
    through_the_engine(app, dir);
}

fn two_at_once(app: &App, first: &Path, last: &Path) {
    let (first, last) = (open(app, first), open(app, last));
    first.connects(app);
    last.connects(app);
    let (one, other) = (holders(&first.folder), holders(&last.folder));
    assert!(!one.is_empty() && !other.is_empty());
    assert!(one.iter().all(|process| !other.contains(process)), "shared");
    first.close();
    first.is_gone(app);
    // The other goes on.
    assert!(!last.gone(app, MOMENT));
    last.connects(app);
    last.close();
    last.is_gone(app);
}

/// The page is closed before the process that would connect for it has begun.
fn started_late(app: &App, folder: &Path) {
    let held = hold(NETWORK, 3);
    let page = open(app, folder);
    app.wait(Duration::from_millis(300));
    page.close();
    drop(held);
    assert!(!page.gone(app, MOMENT), "it hasn't started yet");
    // Its process may be gone again before it was seen with a file of the page. Then nothing is
    // ever said, which is right too.
    let gone = page.gone(app, Duration::from_secs(8));
    println!(
        "a page whose process started late: gone is {}",
        if gone { "said" } else { "not said" }
    );
}

fn started_again(app: &App, folder: &Path) {
    let page = open(app, folder);
    page.connects(app);
    let first = holders(&page.folder);
    for process in &first {
        kill(*process);
    }
    let again = app.until(|| holders(&page.folder).iter().any(|now| !first.contains(now)));
    assert!(again, "it wasn't started again");
    page.connects(app);
    page.close();
    page.is_gone(app);
}

fn started_again_after_the_close(app: &App, folder: &Path) {
    let page = open(app, folder);
    page.connects(app);
    let held = hold(NETWORK, 3);
    for process in holders(&page.folder) {
        kill(process);
    }
    // The page asks again, which starts the process that is held back.
    assert!(app.until(|| held.starts() > 0));
    page.close();
    drop(held);
    assert!(!page.gone(app, MOMENT), "it may still come");
    page.is_gone(app);
}

/// Beside a process of which nobody knows whose it is, nothing is said of any page it may be of.
fn nobody_knows(app: &App, stores: &Path) {
    let page = open(app, &stores.join("known"));
    page.connects(app);
    let held = hold(NETWORK, 6);
    let unknown = open(app, &stores.join("unknown"));
    assert!(app.until(|| held.starts() > 0));
    drop(held);
    page.close();
    assert!(
        !page.gone(app, MOMENT * 2),
        "one is there that may be its own"
    );
    // It shows whose it is.
    unknown.connects(app);
    page.is_gone(app);
    unknown.close();
    unknown.is_gone(app);
}

thread_local! {
    /// How many pages the engine under test loaded.
    static LOADED: Cell<usize> = const { Cell::new(0) };
}

/// What the engine is given to open for a panel.
fn content(panel: &str, store: Option<StoreId>) -> PageContent {
    let text = "<title>page</title><script>
           const ask = () => fetch('https://a.named.test/busy').catch(() => 0);
           ask(); setInterval(ask, 100);
         </script>";
    let files = BTreeMap::from([("index.html".to_owned(), Arc::from(text.as_bytes()))]);
    PageContent {
        key: key(panel),
        store,
        hosts: Sites::Any,
        files: PageFolder(files),
        saves: Saves::Host,
        feed: Feed::None,
        news: News::default(),
        selection: News::default(),
        resume: None,
        scheme: PageScheme::default(),
    }
}

/// The engine says it of its pages, and of a copy of one that is open.
fn through_the_engine(app: &App, dir: &Path) {
    let dir = dir.join("engine");
    let queue = PagesQueue::default();
    LOADED.set(0);
    let counts = Needs {
        loaded: || LOADED.set(LOADED.get() + 1),
        ..needs(&dir)
    };
    let engine = engine(app, counts, queue.engine());
    let place = Place {
        x: 0.0,
        y: 0.0,
        width: 200.0,
        height: 200.0,
        under: false,
    };
    let told = RefCell::new(Vec::new());
    let hears = |wanted: EngineEvent, time: Duration| {
        app.within(time, || {
            told.borrow_mut()
                .extend(std::iter::from_fn(|| queue.reported()));
            told.borrow().contains(&wanted)
        })
    };
    // Longer than the check may take, so that the engine says first why a page wasn't opened.
    let loaded = |count: usize| {
        let there = app.within(Duration::from_secs(20), || LOADED.get() == count);
        let said: Vec<_> = std::iter::from_fn(|| queue.reported()).collect();
        assert!(there, "{} loaded, not {count}: {said:?}", LOADED.get());
        told.borrow_mut().extend(said);
    };
    let store = |panel: &str| StoreId::new(&key(panel), 0);
    let folder = |store: StoreId| dir.join("pages/stores").join(store.to_string());
    let long = Duration::from_secs(15);
    let (page, copy, other, late) = (ViewId(1), ViewId(2), ViewId(3), ViewId(4));
    for view in [page, copy, other, late] {
        queue.admit(view);
    }
    engine.open(page, content("p", Some(store("p"))), place, true);
    engine.open(copy, content("p", None), place, false);
    engine.open(other, content("q", Some(store("q"))), place, true);
    loaded(3);
    let copies = dir.join("pages/copies");
    let of_copy = holders(&copies);
    assert!(!of_copy.is_empty());
    let of_page = holders(&folder(store("p")));
    assert!(of_page.iter().all(|one| !of_copy.contains(one)), "shared");
    // The copy first, and then the pages.
    engine.close(copy);
    assert!(hears(EngineEvent::Closed(copy), long), "the copy's end");
    assert!(holders(&copies).is_empty());
    let left = fs::read_dir(&copies).expect("the copies").count();
    assert_eq!(left, 0, "the copy's folder is there");
    assert!(!hears(EngineEvent::Closed(page), MOMENT));
    engine.close(page);
    assert!(hears(EngineEvent::Closed(page), long), "the page's end");
    assert!(holders(&folder(store("p"))).is_empty());
    assert!(!hears(EngineEvent::Closed(other), MOMENT));
    // A copy that is there longer than its page.
    engine.open(late, content("q", None), place, false);
    loaded(4);
    engine.close(other);
    assert!(hears(EngineEvent::Closed(other), long), "the other's end");
    assert!(!hears(EngineEvent::Closed(late), MOMENT));
    engine.close(late);
    assert!(
        hears(EngineEvent::Closed(late), long),
        "the late copy's end"
    );
}

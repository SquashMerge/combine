//! Decides what each open app URL shows (#520): a page of a program that runs on the space's host.
//! A thread of its own gets everything as messages in one order, as with the other pages
//! (`service.rs`), and nothing here waits for anything else.
//!
//! A page is there only while its way is (`forward/`): were it left when the way closes, its next
//! request to `localhost` could reach another program on this Mac.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use combine_protocol::{AppAddress, AppUrl};
use serde::Serialize;

use super::address::{PageKey, PageRef, StoreId};
use super::console::{Console, Rate};
use super::engine::{
    AppContent, AppEngine, AppEvent, EngineEvent, Go, LoadError, OpenError, Place, ViewEvent,
    ViewId,
};
use super::queue::Queue;
use super::service::{EngineReports, PageEvent, PageSink, PageState, Problem};
use super::stores::Stores;

/// What the panel of a [`PageRef`] starts with when it stands for an app URL. A panel's ID is a
/// folder's name, so none has a slash.
const APP_PANEL: &str = "app/";
/// How often an app URL that can't be shown is tried again, while its tab is visible.
const TRY_AGAIN: Duration = Duration::from_secs(2);
/// The same for a port that another program or host has.
const TRY_PORT_AGAIN: Duration = Duration::from_secs(5);
const DELETE_AFTER: Duration = Duration::from_millis(400);
const DELETE_TRIES: u32 = 6;
/// The longest a caller waits to hear that a page's data was cleared.
const CLEAR_WAIT: Duration = Duration::from_secs(10);
/// How long after the way found nobody a load may still fail of it.
const NOBODY_FOR: Duration = Duration::from_secs(5);
/// The most addresses passed on in a second.
const SAID_PER_SECOND: u32 = 10;

/// The reference of an app URL's page.
pub fn app_page(host: combine_protocol::HostId, space: String, url: &str) -> PageRef {
    PageRef {
        host,
        space,
        panel: format!("{APP_PANEL}{url}"),
    }
}

/// Whether a page is an app URL's, and not a panel's, which the other service draws.
pub fn is_app(page: &PageRef) -> bool {
    page.panel.starts_with(APP_PANEL)
}

/// A way to the URL's program, by the number it was opened with.
pub trait Ways: Send {
    fn open(&self, page: &PageRef, app: &AppUrl) -> u64;
    fn close(&self, way: u64);
}

/// What a way says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WayNews {
    Waiting,
    Open,
    Blocked(Blocked),
    NobodyAnswers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Blocked {
    /// Another program of this Mac, or another host's app URL, has the port. It is tried again.
    Taken(AppState),
    For(AppState),
}

/// What only an app URL's page has to say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppState {
    /// No program answers at the address. It is tried again by itself.
    NobodyAnswers,
    /// A program of this Mac has a port the page needs.
    PortTaken {
        port: u16,
        by: Option<String>,
    },
    /// An app URL of another host is open on a port the page needs.
    PortOfHost {
        port: u16,
        #[serde(rename = "hostId")]
        host: String,
    },
    /// This Mac lets no program have the port.
    PortNotAllowed {
        port: u16,
    },
    /// The settings don't have the URL any more.
    Removed,
    /// It waits for the user's click.
    NotApproved,
    /// `https` with a certificate this Mac doesn't trust.
    Certificate,
    Failed {
        text: String,
    },
    /// Where the page is, and whether there is a way back and forward.
    At {
        address: String,
        back: bool,
        forward: bool,
    },
}

pub(super) enum Message {
    Open {
        page: PageRef,
        app: AppUrl,
        opened: u32,
        place: Place,
        visible: bool,
    },
    Place(PageRef, u32, Place),
    Show(PageRef, u32, bool),
    Go(PageRef, u32, Go),
    Drop(PageRef, u32),
    /// Answered on the sender: the page has a new store, or why not.
    Clear(PageRef, Sender<Result<(), String>>),
    Forget(PageRef),
    Focus(PageRef, u32),
    AppLoaded,
    Way(u64, WayNews),
    Engine(EngineEvent),
    Stop,
}

impl From<EngineEvent> for Message {
    fn from(event: EngineEvent) -> Message {
        Message::Engine(event)
    }
}

/// The service's queue, made before what reports to it. What a page says is limited before it gets
/// in, and comes after everything else (`queue.rs`).
pub struct AppsQueue(Queue<Message>);

impl Default for AppsQueue {
    fn default() -> Self {
        AppsQueue(Queue::new())
    }
}

/// The way for the ways to report, from any thread.
#[derive(Clone)]
pub struct WayReports(Queue<Message>);

impl WayReports {
    pub fn send(&self, way: u64, news: WayNews) {
        self.0.send(Message::Way(way, news));
    }
}

impl AppsQueue {
    pub fn engine(&self) -> EngineReports {
        EngineReports::of_apps(self.0.clone())
    }

    pub fn ways(&self) -> WayReports {
        WayReports(self.0.clone())
    }
}

pub struct AppsService {
    queue: Queue<Message>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl AppsService {
    pub fn start(
        queue: AppsQueue,
        stores: &Path,
        ways: Box<dyn Ways>,
        sink: Box<dyn PageSink>,
        engine: Box<dyn AppEngine>,
    ) -> AppsService {
        let AppsQueue(queue) = queue;
        let worker = Worker {
            queue: queue.clone(),
            stores: Stores::load(stores),
            ways,
            sink,
            engine,
            tabs: BTreeMap::new(),
            next_view: 0,
            app_loaded: false,
            delete_at: None,
            delete_tries: 0,
            started: Instant::now(),
        };
        let thread = thread::Builder::new()
            .name("app URL pages".to_owned())
            .spawn(move || worker.run())
            .map_err(|error| eprintln!("app URLs don't work: {error}"))
            .ok();
        AppsService {
            queue,
            thread: Mutex::new(thread),
        }
    }

    fn send(&self, message: Message) {
        self.queue.send(message);
    }

    /// Opens an app URL in the tile `opened` names. With other ports than before it starts anew.
    pub fn open(&self, page: PageRef, app: AppUrl, opened: u32, place: Place, visible: bool) {
        self.send(Message::Open {
            page,
            app,
            opened,
            place,
            visible,
        });
    }

    pub fn place(&self, page: PageRef, opened: u32, place: Place) {
        self.send(Message::Place(page, opened, place));
    }

    pub fn show(&self, page: PageRef, opened: u32, visible: bool) {
        self.send(Message::Show(page, opened, visible));
    }

    /// Moves in the page's history, or loads it again, also after it couldn't be shown.
    pub fn go(&self, page: PageRef, opened: u32, to: Go) {
        self.send(Message::Go(page, opened, to));
    }

    /// Ends a page, and its way. Its data stays.
    pub fn drop_page(&self, page: PageRef, opened: u32) {
        self.send(Message::Drop(page, opened));
    }

    /// Empties a page's data, or says why it is still there. An open page starts again without it.
    /// Waits for the service, so not for the main thread.
    pub fn clear(&self, page: PageRef) -> Result<(), String> {
        let (answer, answered) = mpsc::channel();
        self.send(Message::Clear(page, answer));
        let stopped = "Combine is about to quit, or its app URLs don't work";
        answered
            .recv_timeout(CLEAR_WAIT)
            .unwrap_or_else(|_| Err(stopped.to_owned()))
    }

    /// Ends a page whose URL the user removed, and deletes its data.
    pub fn forget(&self, page: PageRef) {
        self.send(Message::Forget(page));
    }

    pub fn focus(&self, page: PageRef, opened: u32) {
        self.send(Message::Focus(page, opened));
    }

    /// Combine's own page loaded: no tile of an earlier one is left.
    pub fn app_loaded(&self) {
        self.send(Message::AppLoaded);
    }

    pub fn stop(&self) {
        self.send(Message::Stop);
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for AppsService {
    fn drop(&mut self) {
        self.stop();
    }
}

struct Tab {
    app: AppUrl,
    opened: u32,
    place: Place,
    /// The tile is to be seen, whether the page can be shown in it or not.
    visible: bool,
    way: u64,
    way_open: bool,
    view: Option<ViewId>,
    /// The view has a page of the program's in it, so it is to be seen.
    shows: bool,
    /// Where it is, or was going: what a new try loads. Always an address of the app's.
    address: String,
    /// The view is at an empty page of the browser's, which no reload leads out of.
    astray: bool,
    /// When the way last found nobody at the address's port. A load that fails soon after failed of
    /// it: the two come on different ways, so when the load began says nothing.
    nobody: Option<Instant>,
    /// When to try again by itself.
    again: Option<Instant>,
    /// A way was asked for by itself, which the tile isn't told.
    quiet: bool,
    state: Option<PageState>,
    /// Where the page last said it is.
    at: Option<AppState>,
    /// When to say it, if the tile wasn't told since the page moves too often.
    at_owed: Option<Instant>,
    console: Console,
    said: Rate,
}

struct Worker {
    queue: Queue<Message>,
    stores: Stores,
    ways: Box<dyn Ways>,
    sink: Box<dyn PageSink>,
    engine: Box<dyn AppEngine>,
    tabs: BTreeMap<PageRef, Tab>,
    next_view: u64,
    app_loaded: bool,
    delete_at: Option<Instant>,
    delete_tries: u32,
    started: Instant,
}

impl Worker {
    fn run(mut self) {
        loop {
            let next = self
                .tabs
                .values()
                .filter(|tab| tab.visible)
                .filter_map(|tab| tab.again)
                .chain(self.tabs.values().filter_map(|tab| tab.at_owed))
                .chain(self.delete_at)
                .min();
            match self.queue.next(next) {
                Some(Message::Stop) => break,
                Some(message) => self.take(message),
                None => self.due(),
            }
        }
        let pages: Vec<PageRef> = self.tabs.keys().cloned().collect();
        for page in &pages {
            self.end(page);
        }
    }

    fn due(&mut self) {
        let now = Instant::now();
        if self.delete_at.is_some_and(|at| at <= now) {
            self.delete_at = None;
            for store in self.stores.to_delete() {
                self.engine.delete(*store);
            }
        }
        let due = |tab: &Tab| tab.visible && tab.again.is_some_and(|at| at <= now);
        let pages = self.tabs.iter().filter(|(_, tab)| due(tab));
        let pages: Vec<PageRef> = pages.map(|(page, _)| page.clone()).collect();
        for page in &pages {
            self.again(page);
        }
        let owed = |tab: &Tab| tab.at_owed.is_some_and(|at| at <= now);
        let pages = self.tabs.iter().filter(|(_, tab)| owed(tab));
        let pages: Vec<PageRef> = pages.map(|(page, _)| page.clone()).collect();
        for page in &pages {
            self.tell_at(page);
        }
    }

    fn tab(&mut self, page: &PageRef, opened: u32) -> Option<&mut Tab> {
        self.tabs.get_mut(page).filter(|tab| tab.opened == opened)
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Open {
                page,
                app,
                opened,
                place,
                visible,
            } => self.open(page, app, opened, place, visible),
            Message::Place(page, opened, place) => {
                if let Some(tab) = self.tab(&page, opened).filter(|_| place.is_sound()) {
                    tab.place = place;
                    if let Some(view) = tab.view {
                        self.engine.place(view, place);
                    }
                }
            }
            Message::Show(page, opened, visible) => {
                if let Some(tab) = self.tab(&page, opened) {
                    tab.visible = visible;
                    let seen = visible && tab.shows;
                    if let Some(view) = tab.view {
                        self.engine.show(view, seen);
                    }
                }
            }
            Message::Go(page, opened, to) => {
                if self.tab(&page, opened).is_some() {
                    self.go(&page, to);
                }
            }
            Message::Drop(page, opened) => {
                if self.tab(&page, opened).is_some() {
                    self.end(&page);
                }
            }
            Message::Clear(page, answer) => {
                let _ = answer.send(self.clear(&page));
            }
            Message::Forget(page) => {
                self.end(&page);
                self.stores
                    .forget(&page.host, &page.space, |one, _| *one == page);
                self.delete_soon();
            }
            Message::Focus(page, opened) => {
                let tab = self.tab(&page, opened).filter(|tab| tab.shows);
                if let Some(view) = tab.and_then(|tab| tab.view) {
                    self.engine.focus(Some(view));
                }
            }
            Message::AppLoaded => {
                let pages: Vec<PageRef> = self.tabs.keys().cloned().collect();
                for page in &pages {
                    self.end(page);
                }
                self.app_loaded = true;
                self.delete_soon();
            }
            Message::Way(way, news) => {
                let page = self.tabs.iter().find(|(_, tab)| tab.way == way);
                if let Some(page) = page.map(|(page, _)| page.clone()) {
                    self.way_said(&page, news);
                }
            }
            Message::Engine(EngineEvent::Deleted(store, gone)) => self.deleted(store, gone),
            Message::Engine(EngineEvent::View(view, event)) => {
                if let Some(page) = self.page_of(view) {
                    self.view_said(&page, event);
                }
            }
            Message::Engine(EngineEvent::App(view, event)) => {
                if let Some(page) = self.page_of(view) {
                    self.app_said(&page, event);
                }
            }
            Message::Stop => {}
        }
    }

    /// As with the other pages: a new store at once, and the old one is deleted when the engine
    /// lets go of it. After an error everything is as it was.
    fn clear(&mut self, page: &PageRef) -> Result<(), String> {
        self.stores.renew(page)?;
        if let Some(tab) = self.tabs.get(page) {
            let open = tab.way_open;
            self.close_view(page);
            self.tell(page, PageState::Cleared);
            if open {
                self.load(page);
            }
        }
        self.delete_soon();
        Ok(())
    }

    /// The page a view is of. What a closed view still says is of no use.
    fn page_of(&self, view: ViewId) -> Option<PageRef> {
        let tab = self.tabs.iter().find(|(_, tab)| tab.view == Some(view));
        tab.map(|(page, _)| page.clone())
    }

    fn open(&mut self, page: PageRef, app: AppUrl, opened: u32, place: Place, visible: bool) {
        if !place.is_sound() {
            return;
        }
        if self
            .tabs
            .get(&page)
            .is_some_and(|tab| tab.app.grant() == app.grant())
        {
            // Another tile shows it from now on, as it is.
            if let Some(tab) = self.tabs.get_mut(&page) {
                (tab.opened, tab.place, tab.visible) = (opened, place, visible);
                if let Some(view) = tab.view {
                    self.engine.place(view, place);
                    self.engine.show(view, visible && tab.shows);
                }
                let (state, at) = (tab.state.clone(), tab.at.clone());
                let at = at.map(|app| PageState::App { app });
                for state in state.into_iter().chain(at) {
                    self.tell(&page, state);
                }
            }
            return;
        }
        self.end(&page);
        if let Err(why) = self.engine.supported() {
            let problem = Problem::NotSupported { why };
            self.tell_as(&page, opened, PageState::Failed { problem });
            return;
        }
        let way = self.ways.open(&page, &app);
        let tab = Tab {
            address: app.url.clone(),
            astray: false,
            app,
            opened,
            place,
            visible,
            way,
            way_open: false,
            view: None,
            shows: false,
            nobody: None,
            again: None,
            quiet: false,
            state: None,
            at: None,
            at_owed: None,
            console: Console::default(),
            said: Rate::default(),
        };
        self.tabs.insert(page.clone(), tab);
        self.state(&page, PageState::Waiting);
    }

    fn close_view(&mut self, page: &PageRef) {
        if let Some(tab) = self.tabs.get_mut(page) {
            tab.shows = false;
            tab.again = None;
            tab.at = None;
            tab.at_owed = None;
            tab.astray = false;
            if let Some(view) = tab.view.take() {
                self.queue.dismiss(view);
                self.engine.close(view);
            }
        }
    }

    fn end(&mut self, page: &PageRef) {
        // The page before its way, so that it can't reach what comes to the port next.
        self.close_view(page);
        if let Some(tab) = self.tabs.remove(page) {
            self.ways.close(tab.way);
        }
    }

    fn way_said(&mut self, page: &PageRef, news: WayNews) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        match news {
            WayNews::NobodyAnswers => tab.nobody = Some(Instant::now()),
            WayNews::Open => {
                tab.way_open = true;
                tab.quiet = false;
                if tab.view.is_none() {
                    self.load(page);
                }
            }
            WayNews::Waiting => {
                tab.way_open = false;
                // A port that is tried again in the background keeps its sentence.
                let quiet = std::mem::take(&mut tab.quiet);
                self.close_view(page);
                if !quiet {
                    self.state(page, PageState::Waiting);
                }
            }
            WayNews::Blocked(why) => {
                tab.way_open = false;
                tab.quiet = false;
                self.close_view(page);
                let (app, again) = match why {
                    Blocked::Taken(app) => (app, true),
                    Blocked::For(app) => (app, false),
                };
                self.state(page, PageState::App { app });
                if let Some(tab) = self.tabs.get_mut(page).filter(|_| again) {
                    tab.again = Some(Instant::now() + TRY_PORT_AGAIN);
                }
            }
        }
    }

    /// Loads the page in a new view, where it was last.
    fn load(&mut self, page: &PageRef) {
        self.close_view(page);
        self.next_view += 1;
        let view = ViewId(self.next_view);
        let store = match self.stores.of(page, &PageKey::new(page, "app URL")) {
            Ok(store) => store,
            Err(text) => {
                return self.state(
                    page,
                    PageState::App {
                        app: AppState::Failed { text },
                    },
                )
            }
        };
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        let app = match AppAddress::parse(&tab.app.url) {
            Ok(app) => app,
            Err(why) => {
                let text = why.to_string();
                let app = AppState::Failed { text };
                return self.state(page, PageState::App { app });
            }
        };
        tab.view = Some(view);
        tab.nobody = None;
        tab.console = Console::default();
        let content = AppContent {
            app,
            store,
            address: tab.address.clone(),
        };
        self.queue.admit(view);
        self.engine.open_app(view, content, tab.place, false);
        self.loading(page);
    }

    fn loading(&mut self, page: &PageRef) {
        let version = String::new();
        self.state(
            page,
            PageState::Loading {
                version,
                hosts: None,
            },
        );
    }

    /// Tries again by itself, without a word of it.
    fn again(&mut self, page: &PageRef) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        match tab.view {
            Some(view) => {
                tab.again = None;
                tab.nobody = None;
                self.engine.go(view, Go::To(tab.address.clone()));
            }
            None => {
                tab.again = None;
                tab.quiet = true;
                self.ask_again(page);
            }
        }
    }

    /// Asks for a way anew.
    fn ask_again(&mut self, page: &PageRef) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        self.ways.close(tab.way);
        tab.way_open = false;
        tab.way = self.ways.open(page, &tab.app);
    }

    fn go(&mut self, page: &PageRef, to: Go) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        match (tab.view, to) {
            (Some(view), Go::Reload) if tab.shows && tab.astray => {
                self.engine.go(view, Go::To(tab.address.clone()));
            }
            (Some(view), to) if tab.shows => self.engine.go(view, to),
            (Some(view), Go::Reload) => {
                tab.again = None;
                tab.nobody = None;
                self.engine.go(view, Go::To(tab.address.clone()));
                self.loading(page);
            }
            (None, Go::Reload) => {
                tab.again = None;
                tab.quiet = false;
                if tab.way_open {
                    self.load(page);
                } else {
                    self.state(page, PageState::Waiting);
                    self.ask_again(page);
                }
            }
            _ => {}
        }
    }

    fn app_said(&mut self, page: &PageRef, event: AppEvent) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        match event {
            AppEvent::At {
                address,
                back,
                forward,
                new,
            } => {
                let app = AppAddress::parse(&tab.app.url);
                tab.astray = !app.is_ok_and(|app| app.owns(&address));
                if !tab.astray {
                    tab.address = address;
                }
                let address = tab.address.clone();
                if new {
                    tab.nobody = None;
                    if let Some(view) = tab.view.filter(|_| !tab.shows) {
                        self.engine.show(view, tab.visible);
                    }
                    tab.shows = true;
                    tab.again = None;
                    let version = String::new();
                    self.state(
                        page,
                        PageState::Loaded {
                            version,
                            hosts: Vec::new(),
                        },
                    );
                }
                let app = AppState::At {
                    address,
                    back,
                    forward,
                };
                if let Some(tab) = self.tabs.get_mut(page) {
                    tab.at = Some(app);
                }
                let second = self.started.elapsed().as_secs();
                if self.may_say(page, second) {
                    self.tell_at(page);
                } else if let Some(tab) = self.tabs.get_mut(page) {
                    // Where it ends up is said once it may speak again.
                    tab.at_owed = Some(self.started + Duration::from_secs(second + 1));
                }
            }
            AppEvent::NotLoaded { address, why } => {
                if AppAddress::parse(&tab.app.url).is_ok_and(|app| app.owns(&address)) {
                    tab.address = address;
                }
                tab.shows = false;
                if let Some(view) = tab.view {
                    self.engine.show(view, false);
                }
                let nobody = tab.nobody.take();
                let nobody = nobody.is_some_and(|at| at.elapsed() < NOBODY_FOR);
                let app = match why {
                    LoadError::Certificate => AppState::Certificate,
                    LoadError::Other(text) if !nobody => AppState::Failed { text },
                    LoadError::NobodyAnswers | LoadError::Other(_) => AppState::NobodyAnswers,
                };
                if app == AppState::NobodyAnswers {
                    tab.again = Some(Instant::now() + TRY_AGAIN);
                }
                self.state(page, PageState::App { app });
            }
        }
    }

    fn view_said(&mut self, page: &PageRef, event: ViewEvent) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        match event {
            // Said by an `AppEvent` already.
            ViewEvent::Loaded | ViewEvent::Failed(_) | ViewEvent::Title(_) => {}
            ViewEvent::NotOpened(OpenError::NotEnforced(text) | OpenError::Engine(text)) => {
                if let Some(view) = tab.view.take() {
                    self.queue.dismiss(view);
                }
                let app = AppState::Failed { text };
                self.state(page, PageState::App { app });
            }
            ViewEvent::Console(line) => {
                tab.console.keep(line.clone());
                self.tell(page, PageState::Console { line });
            }
            ViewEvent::LinkPressed(address) => self.tell(page, PageState::Link { address }),
            ViewEvent::Hangs(hangs) => self.tell(page, PageState::Hangs { hangs }),
            ViewEvent::Pressed => self.tell(page, PageState::Pressed),
            ViewEvent::LeftByKey => self.tell(page, PageState::Left),
            ViewEvent::Crashed | ViewEvent::Broke => {
                // What it wrote before that may say why.
                let view = tab.view;
                for last in view
                    .map(|view| self.queue.last_of_app(view))
                    .unwrap_or_default()
                {
                    self.app_said(page, last);
                }
                for last in view
                    .map(|view| self.queue.dismiss(view))
                    .unwrap_or_default()
                {
                    self.view_said(page, last);
                }
                self.close_view(page);
                let state = if event == ViewEvent::Crashed {
                    PageState::Crashed
                } else {
                    let text = "Combine failed at something the page did, and ended it.".to_owned();
                    PageState::App {
                        app: AppState::Failed { text },
                    }
                };
                self.state(page, state);
            }
        }
    }

    /// Whether the page may have one more of its words passed on in this second.
    fn may_say(&mut self, page: &PageRef, second: u64) -> bool {
        self.tabs
            .get_mut(page)
            .is_some_and(|tab| tab.said.count(second) <= SAID_PER_SECOND)
    }

    /// Tells the tile where the page is now.
    fn tell_at(&mut self, page: &PageRef) {
        let tab = self.tabs.get_mut(page);
        let at = tab.and_then(|tab| {
            tab.at_owed = None;
            tab.at.clone()
        });
        if let Some(app) = at {
            self.tell(page, PageState::App { app });
        }
    }

    /// Tells the tile a state, once.
    fn state(&mut self, page: &PageRef, state: PageState) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        if tab.state.as_ref() != Some(&state) {
            tab.state = Some(state.clone());
            self.tell(page, state);
        }
    }

    fn tell(&self, page: &PageRef, state: PageState) {
        if let Some(tab) = self.tabs.get(page) {
            self.tell_as(page, tab.opened, state);
        }
    }

    fn tell_as(&self, page: &PageRef, opened: u32, event: PageState) {
        self.sink.page(PageEvent {
            host: page.host.0.clone(),
            space: page.space.clone(),
            panel: page.panel.clone(),
            opened,
            event,
        });
    }

    /// The engine must not delete a store before Combine's own view is there.
    fn delete_soon(&mut self) {
        if self.app_loaded && !self.stores.to_delete().is_empty() {
            self.delete_tries = 0;
            self.delete_at = Some(Instant::now() + DELETE_AFTER);
        }
    }

    fn deleted(&mut self, store: StoreId, gone: bool) {
        if gone {
            self.stores.deleted(store);
        } else if self.delete_at.is_none() && self.delete_tries < DELETE_TRIES {
            // Something of the view that used it is still there. After the last try it waits for
            // the next start.
            self.delete_tries += 1;
            self.delete_at = Some(Instant::now() + DELETE_AFTER * 2_u32.pow(self.delete_tries));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use combine_protocol::HostId;
    use combined::testing::ShortTempDir;

    use super::super::console::{ConsoleLine, Level};
    use super::super::engine::{Engine, NotSupported, PageContent};
    use std::sync::mpsc::Receiver;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);
    const URL: &str = "http://localhost:3000/";

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        WayOpen(u64, Vec<u16>),
        WayClose(u64),
        Open(ViewId, StoreId, String),
        Go(ViewId, Go),
        Show(ViewId, bool),
        Focus(ViewId),
        Close(ViewId),
        Delete(StoreId),
    }

    struct FakeWays(Sender<Call>, Mutex<u64>);
    impl Ways for FakeWays {
        fn open(&self, _: &PageRef, app: &AppUrl) -> u64 {
            let mut next = self.1.lock().unwrap();
            *next += 1;
            let _ = self.0.send(Call::WayOpen(*next, app.all_ports()));
            *next
        }
        fn close(&self, way: u64) {
            let _ = self.0.send(Call::WayClose(way));
        }
    }

    struct FakeEngine(Sender<Call>, Result<(), NotSupported>);
    impl FakeEngine {
        fn call(&self, call: Call) {
            let _ = self.0.send(call);
        }
    }
    impl Engine for FakeEngine {
        fn supported(&self) -> Result<(), NotSupported> {
            self.1
        }
        fn open(&self, _: ViewId, _: PageContent, _: Place, _: bool) {
            panic!("an app URL isn't a panel's page");
        }
        fn place(&self, _: ViewId, _: Place) {}
        fn show(&self, view: ViewId, visible: bool) {
            self.call(Call::Show(view, visible));
        }
        fn focus(&self, view: Option<ViewId>) {
            self.call(Call::Focus(view.unwrap()));
        }
        fn close(&self, view: ViewId) {
            self.call(Call::Close(view));
        }
        fn delete(&self, store: StoreId) {
            self.call(Call::Delete(store));
        }
    }
    impl AppEngine for FakeEngine {
        fn open_app(&self, view: ViewId, content: AppContent, _: Place, visible: bool) {
            assert!(!visible, "it has nothing to show yet");
            self.call(Call::Open(view, content.store, content.address));
        }
        fn go(&self, view: ViewId, to: Go) {
            self.call(Call::Go(view, to));
        }
    }

    struct FakeSink(Sender<PageEvent>);
    impl PageSink for FakeSink {
        fn page(&self, event: PageEvent) {
            let _ = self.0.send(event);
        }
    }

    struct Rig {
        service: AppsService,
        ways: WayReports,
        engine: EngineReports,
        calls: Receiver<Call>,
        events: Receiver<PageEvent>,
        _temp: Arc<ShortTempDir>,
    }

    fn place() -> Place {
        serde_json::from_str(r#"{"x":0,"y":0,"width":400,"height":300,"under":false}"#).unwrap()
    }

    fn page() -> PageRef {
        app_page(HostId("a".to_owned()), "/s".to_owned(), URL)
    }

    fn loaded() -> PageState {
        PageState::Loaded {
            version: String::new(),
            hosts: Vec::new(),
        }
    }

    fn loading() -> PageState {
        PageState::Loading {
            version: String::new(),
            hosts: None,
        }
    }

    fn state(app: AppState) -> PageState {
        PageState::App { app }
    }

    fn at(address: &str, new: bool) -> AppEvent {
        AppEvent::At {
            address: address.to_owned(),
            back: false,
            forward: false,
            new,
        }
    }

    fn said_at(address: &str) -> PageState {
        state(AppState::At {
            address: address.to_owned(),
            back: false,
            forward: false,
        })
    }

    impl Rig {
        fn new() -> Rig {
            Rig::at(Arc::new(ShortTempDir::new()), Ok(()))
        }

        fn at(temp: Arc<ShortTempDir>, supported: Result<(), NotSupported>) -> Rig {
            let (call_tx, calls) = mpsc::channel();
            let (event_tx, events) = mpsc::channel();
            let queue = AppsQueue::default();
            let (ways, engine) = (queue.ways(), queue.engine());
            let service = AppsService::start(
                queue,
                &temp.path().join("app-stores.json"),
                Box::new(FakeWays(call_tx.clone(), Mutex::new(0))),
                Box::new(FakeSink(event_tx)),
                Box::new(FakeEngine(call_tx, supported)),
            );
            service.app_loaded();
            Rig {
                service,
                ways,
                engine,
                calls,
                events,
                _temp: temp,
            }
        }

        fn open(&self, opened: u32, ports: &[u16]) {
            let app = AppUrl::parse("Shop", URL, ports).unwrap();
            self.service.open(page(), app, opened, place(), true);
        }

        fn call(&self) -> Call {
            self.calls.recv_timeout(WAIT).expect("a call")
        }

        fn state(&self) -> PageState {
            self.events.recv_timeout(WAIT).expect("an event").event
        }

        fn app(&self, view: ViewId, event: AppEvent) {
            self.engine.send(EngineEvent::App(view, event));
        }

        /// Nothing more was done or said by now.
        fn quiet(&self) {
            // Answered by the same thread, so whatever came before is done.
            self.service.focus(page(), 0);
            assert_eq!(
                self.calls.recv_timeout(Duration::from_millis(150)).ok(),
                None
            );
            assert_eq!(self.events.try_recv().ok(), None);
        }

        /// An app URL whose page is there.
        fn shown(&self) -> (ViewId, StoreId) {
            self.open(1, &[]);
            assert_eq!(self.call(), Call::WayOpen(1, vec![3000]));
            assert_eq!(self.state(), PageState::Waiting);
            self.ways.send(1, WayNews::Open);
            let Call::Open(view, store, address) = self.call() else {
                panic!("no page");
            };
            assert_eq!(address, URL);
            assert_eq!(self.state(), loading());
            self.app(view, at(URL, true));
            assert_eq!(self.call(), Call::Show(view, true));
            assert_eq!(self.state(), loaded());
            assert_eq!(self.state(), said_at(URL));
            (view, store)
        }
    }

    #[test]
    fn a_page_opens_once_its_way_does_and_ends_before_it() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        // What the tile that had it before still says is of no use.
        rig.service.drop_page(page(), 7);
        rig.quiet();
        rig.service.drop_page(page(), 1);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::WayClose(1));
        // Nor is what its view or its way still says.
        rig.app(view, at(URL, true));
        rig.ways.send(1, WayNews::Open);
        rig.quiet();
    }

    #[test]
    fn nobody_answers_is_tried_again_quietly_while_visible_until_somebody_does() {
        let rig = Rig::new();
        rig.open(1, &[]);
        rig.call();
        rig.state();
        rig.ways.send(1, WayNews::Open);
        let Call::Open(view, ..) = rig.call() else {
            panic!("no page");
        };
        assert_eq!(rig.state(), loading());
        // Through a forward the page only sees its connection end; the way tells why.
        rig.ways.send(1, WayNews::NobodyAnswers);
        let lost = |text: &str| AppEvent::NotLoaded {
            address: URL.to_owned(),
            why: LoadError::Other(text.to_owned()),
        };
        rig.app(view, lost("The network connection was lost."));
        assert_eq!(rig.call(), Call::Show(view, false));
        assert_eq!(rig.state(), state(AppState::NobodyAnswers));
        let again = Call::Go(view, Go::To(URL.to_owned()));
        assert_eq!(rig.call(), again);
        // It fails again, and nothing is said twice.
        let refused = AppEvent::NotLoaded {
            address: URL.to_owned(),
            why: LoadError::NobodyAnswers,
        };
        rig.app(view, refused);
        assert_eq!(rig.call(), Call::Show(view, false));
        assert_eq!(rig.events.try_recv().ok(), None);
        // Hidden it rests, and shown again it tries at once.
        rig.service.show(page(), 1, false);
        assert_eq!(rig.call(), Call::Show(view, false));
        let more = TRY_AGAIN + Duration::from_millis(500);
        assert_eq!(rig.calls.recv_timeout(more).ok(), None);
        rig.service.show(page(), 1, true);
        assert_eq!(rig.call(), Call::Show(view, false));
        assert_eq!(rig.call(), again);
        // What the way said before a page came says nothing of the next load.
        rig.ways.send(1, WayNews::NobodyAnswers);
        rig.app(view, at(URL, true));
        assert_eq!(rig.call(), Call::Show(view, true));
        assert_eq!(rig.state(), loaded());
        // Any other failure says what it is, and isn't tried again.
        rig.state();
        rig.app(view, lost("too many redirects"));
        assert_eq!(rig.call(), Call::Show(view, false));
        let text = "too many redirects".to_owned();
        assert_eq!(rig.state(), state(AppState::Failed { text }));
    }

    #[test]
    fn a_taken_port_is_tried_again_and_a_removed_url_is_not() {
        let rig = Rig::new();
        rig.open(1, &[4000]);
        assert_eq!(rig.call(), Call::WayOpen(1, vec![3000, 4000]));
        assert_eq!(rig.state(), PageState::Waiting);
        let taken = AppState::PortTaken {
            port: 4000,
            by: Some("node".to_owned()),
        };
        let blocked = WayNews::Blocked(Blocked::Taken(taken.clone()));
        rig.ways.send(1, blocked.clone());
        assert_eq!(rig.state(), state(taken));
        // By itself, and without a word while the port is still taken.
        assert_eq!(rig.call(), Call::WayClose(1));
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000, 4000]));
        rig.ways.send(2, WayNews::Waiting);
        rig.ways.send(2, blocked);
        assert_eq!(rig.call(), Call::WayClose(2));
        assert_eq!(rig.events.try_recv().ok(), None);
        assert_eq!(rig.call(), Call::WayOpen(3, vec![3000, 4000]));
        rig.ways.send(3, WayNews::Open);
        assert!(matches!(rig.call(), Call::Open(..)));
        assert_eq!(rig.state(), loading());
        rig.ways
            .send(3, WayNews::Blocked(Blocked::For(AppState::Removed)));
        assert!(matches!(rig.call(), Call::Close(_)));
        assert_eq!(rig.state(), state(AppState::Removed));
        let more = TRY_PORT_AGAIN + Duration::from_millis(500);
        assert_eq!(rig.calls.recv_timeout(more).ok(), None);
        // The user may still ask.
        rig.service.go(page(), 1, Go::Reload);
        assert_eq!(rig.state(), PageState::Waiting);
        assert_eq!(rig.call(), Call::WayClose(3));
        assert!(matches!(rig.call(), Call::WayOpen(4, _)));
    }

    #[test]
    fn no_panel_passes_for_an_app_url() {
        let url = "http://localhost:3000/";
        let app = app_page(page().host, page().space, url);
        assert!(is_app(&app));
        assert!(!combined::core::valid_panel_folder(&app.panel));
        for panel in ["app:notes", "app:http:", "app", "notes"] {
            assert!(combined::core::valid_panel_folder(panel));
            let panel = panel.to_owned();
            assert!(!is_app(&PageRef { panel, ..page() }));
        }
    }

    #[test]
    fn a_page_that_moves_too_often_is_said_to_be_where_it_ends_up() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        for step in 0..50 {
            let address = format!("http://localhost:3000/step/{step}");
            // One that loads itself anew is no exception.
            rig.app(view, at(&address, step % 2 == 0));
            // Slow enough that they don't become one in the queue.
            std::thread::sleep(Duration::from_millis(5));
        }
        let last = said_at("http://localhost:3000/step/49");
        let mut told = 1;
        while rig.state() != last {
            told += 1;
        }
        // Ten a second, and the flood may cross into another.
        assert!(told <= 21, "{told}");
        // Said once.
        rig.quiet();
        std::thread::sleep(Duration::from_millis(1_100));
        rig.quiet();
    }

    #[test]
    fn an_empty_page_is_never_the_apps_address() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        let cart = "http://localhost:3000/cart";
        rig.app(view, at(cart, false));
        assert_eq!(rig.state(), said_at(cart));
        rig.app(view, at("about:blank", true));
        assert_eq!(rig.state(), said_at(cart));
        // Reload leads back, as it would nowhere from there.
        rig.service.go(page(), 1, Go::Reload);
        assert_eq!(rig.call(), Call::Go(view, Go::To(cart.to_owned())));
        rig.app(view, at("about:blank", false));
        assert_eq!(rig.state(), said_at(cart));
        // So does the host's return.
        rig.ways.send(1, WayNews::Waiting);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::Waiting);
        rig.ways.send(1, WayNews::Open);
        let Call::Open(next, _, address) = rig.call() else {
            panic!("no page");
        };
        assert_eq!(address, cart);
        assert_eq!(rig.state(), loading());
        // At its own address again, a reload is one.
        rig.app(next, at(cart, true));
        assert_eq!(rig.call(), Call::Show(next, true));
        rig.service.go(page(), 1, Go::Reload);
        assert_eq!(rig.call(), Call::Go(next, Go::Reload));
    }

    #[test]
    fn a_lost_host_ends_the_page_and_its_return_opens_it_where_it_was() {
        let rig = Rig::new();
        let (view, store) = rig.shown();
        let cart = "http://localhost:3000/cart";
        rig.app(view, at(cart, false));
        assert_eq!(rig.state(), said_at(cart));
        rig.ways.send(1, WayNews::Waiting);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::Waiting);
        rig.ways.send(1, WayNews::Open);
        let Call::Open(next, same, address) = rig.call() else {
            panic!("no page");
        };
        assert_ne!(next, view);
        assert_eq!((same, address.as_str()), (store, cart));
    }

    #[test]
    fn other_ports_open_a_new_way_and_another_tile_doesnt() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        rig.open(2, &[]);
        assert_eq!(rig.call(), Call::Show(view, true));
        assert_eq!(rig.state(), loaded());
        assert_eq!(rig.state(), said_at(URL));
        rig.open(3, &[4000]);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::WayClose(1));
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000, 4000]));
        assert_eq!(rig.state(), PageState::Waiting);
    }

    #[test]
    fn its_data_goes_when_the_user_clears_it_or_removes_the_url_and_not_before() {
        let temp = Arc::new(ShortTempDir::new());
        let rig = Rig::at(Arc::clone(&temp), Ok(()));
        let (view, store) = rig.shown();
        rig.service.clear(page()).unwrap();
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::Cleared);
        let Call::Open(second, fresh, _) = rig.call() else {
            panic!("no page");
        };
        assert_ne!(fresh, store);
        assert_eq!(rig.state(), loading());
        assert_eq!(rig.call(), Call::Delete(store));
        // The engine still holds it, so it is tried again.
        rig.engine.send(EngineEvent::Deleted(store, false));
        assert_eq!(rig.call(), Call::Delete(store));
        rig.engine.send(EngineEvent::Deleted(store, true));
        rig.service.drop_page(page(), 1);
        assert_eq!(rig.call(), Call::Close(second));
        assert_eq!(rig.call(), Call::WayClose(1));
        // Another start has the same store for it, until the URL is removed.
        drop(rig);
        let rig = Rig::at(temp, Ok(()));
        let (view, same) = rig.shown();
        assert_eq!(same, fresh);
        rig.service.forget(page());
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::WayClose(1));
        assert_eq!(rig.call(), Call::Delete(fresh));
    }

    #[test]
    fn a_crash_ends_the_view_and_a_reload_makes_another() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        // Where it was last counts, though it crashed there at once.
        let cart = "http://localhost:3000/cart";
        rig.app(view, at(cart, false));
        rig.engine.send(EngineEvent::View(view, ViewEvent::Crashed));
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), said_at(cart));
        assert_eq!(rig.state(), PageState::Crashed);
        rig.service.go(page(), 1, Go::Reload);
        assert!(matches!(rig.call(), Call::Open(_, _, address) if address == cart));
    }

    #[test]
    fn combines_own_reload_and_the_end_of_the_app_end_every_page() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        rig.service.app_loaded();
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::WayClose(1));
        rig.open(2, &[]);
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000]));
        rig.service.stop();
        assert_eq!(rig.call(), Call::WayClose(2));
    }

    #[test]
    fn an_old_mac_says_so_and_opens_no_way() {
        let why = NotSupported::System { needs: 14, has: 13 };
        let rig = Rig::at(Arc::new(ShortTempDir::new()), Err(why));
        rig.open(1, &[]);
        let problem = Problem::NotSupported { why };
        assert_eq!(rig.state(), PageState::Failed { problem });
        rig.quiet();
    }

    #[test]
    fn a_page_that_floods_doesnt_hold_up_its_end_and_one_combine_fails_at_is_ended() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        let line = |text: String| ConsoleLine::new(Level::Log, text, None, None);
        for n in 0..50_000 {
            let event = ViewEvent::Console(line(n.to_string()));
            rig.engine.send(EngineEvent::View(view, event));
        }
        rig.engine.send(EngineEvent::View(view, ViewEvent::Broke));
        assert_eq!(rig.call(), Call::Close(view));
        let said: Vec<PageState> = std::iter::repeat_with(|| rig.state())
            .take_while(|state| matches!(state, PageState::Console { .. }))
            .collect();
        // The seconds the flood took have a hundred each.
        assert!(said.len() < 5_000, "{}", said.len());
        rig.service.go(page(), 1, Go::Reload);
        assert!(matches!(rig.call(), Call::Open(other, ..) if other != view));
    }

    #[test]
    fn data_that_cant_be_cleared_stays_and_is_said_to() {
        let temp = Arc::new(ShortTempDir::new());
        let file = temp.path().join("app-stores.json");
        std::fs::write(&file, "from a later Combine").unwrap();
        let rig = Rig::at(temp, Ok(()));
        rig.open(1, &[]);
        assert_eq!(rig.call(), Call::WayOpen(1, vec![3000]));
        assert_eq!(rig.state(), PageState::Waiting);
        rig.ways.send(1, WayNews::Open);
        // Which data is the page's isn't known, so it isn't opened with any.
        assert!(matches!(
            rig.state(),
            PageState::App {
                app: AppState::Failed { .. }
            }
        ));
        assert!(rig.service.clear(page()).is_err());
        rig.quiet();
        assert_eq!(std::fs::read(&file).unwrap(), b"from a later Combine");
    }
}

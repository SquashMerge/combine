//! Decides what each open app URL shows (#520): a page of a program that runs on the space's host.
//! A thread of its own gets everything as messages in one order, as with the other pages
//! (`service.rs`), and nothing here waits for anything else.
//!
//! A page is there only while its way is (`forward/`): were it left when the way closes, its next
//! request to `localhost` could reach another program on this computer.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use combine_protocol::{AppAddress, AppUrl, PageScheme};
use serde::Serialize;

use super::address::{PageKey, PageRef, StoreId};
use super::console::{Console, ConsoleLine, Rate};
use super::engine::{
    AppContent, AppEngine, AppEvent, EngineEvent, Go, InSight, LoadError, OpenError, PictureTaken,
    Place, ViewEvent, ViewId, TOO_SLOW,
};
use super::hold::{Hold, HoldEnd};
use super::needs::{ask_engine, Approved, Lines, Need, NoUse, PagesHandle, Use, Used};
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
    /// The way is wanted no more, and nothing goes through it from now on. Something of its page
    /// may still be there, so its ports stay with its host until [`Ways::left`].
    fn close(&self, way: u64);
    /// The way ended, closed or by itself, and by now nothing of the page that used it is left:
    /// until then its ports are given to nobody else, since that page would reach them as its own.
    fn left(&self, way: u64);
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
    /// Another program of this computer, or another host's app URL, has the port. It is tried again.
    Taken(AppState),
    For(AppState),
}

/// What only an app URL's page has to say.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AppState {
    /// No program answers at the address. It is tried again by itself.
    NobodyAnswers,
    /// A program of this computer has a port the page needs.
    PortTaken {
        port: u16,
        by: Option<String>,
    },
    /// An app URL of another host is open on a port the page needs.
    PortOfHost {
        port: u16,
        #[serde(rename = "hostId")]
        host: String,
        /// It isn't open any more, but nothing says that its page is gone, so the port stays with
        /// that host until Combine quits.
        stays: bool,
    },
    /// This computer lets no program have the port.
    PortNotAllowed {
        port: u16,
    },
    /// The settings don't have the URL any more.
    Removed,
    /// It waits for the user's click.
    NotApproved,
    /// `https` with a certificate this computer doesn't trust.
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

/// What the user calls the computer this runs on.
const HERE: &str = if cfg!(target_os = "macos") {
    "Mac"
} else {
    "computer"
};

impl AppState {
    /// What an agent is told when its hidden page can't be shown. None when it can.
    pub fn trouble(&self) -> Option<String> {
        Some(match self {
            AppState::At { .. } => return None,
            AppState::NobodyAnswers => {
                "nothing answers at its address: the app isn't running there".to_owned()
            }
            AppState::PortTaken { port, by } => {
                let by = by.as_deref().unwrap_or("another program");
                format!("port {port} of the user's {HERE} is taken by {by}, and the app needs it. No other port is used in its place")
            }
            AppState::PortOfHost {
                port, stays: true, ..
            } => format!(
                "port {port} of the user's {HERE} stays with an app of another host until the user quits Combine. No other port is used in its place"
            ),
            AppState::PortOfHost { port, .. } => format!(
                "port {port} of the user's {HERE} is in use for an app of another host. No other port is used in its place"
            ),
            AppState::PortNotAllowed { port } => {
                format!("the user's {HERE} lets no program of theirs have port {port}, which the app needs")
            }
            AppState::Removed | AppState::NotApproved => "the user doesn't allow it".to_owned(),
            AppState::Certificate => {
                format!("the user's {HERE} doesn't trust the app's certificate")
            }
            AppState::Failed { text } => format!("it couldn't be loaded: {text}"),
        })
    }
}

/// How an agent's hidden page of an app starts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HiddenPage {
    /// The path to start at, or the URL's own.
    pub path: Option<String>,
    pub scheme: PageScheme,
}

pub(super) enum Message {
    Open {
        page: PageRef,
        app: AppUrl,
        opened: u32,
        place: Place,
        visible: bool,
        hidden: Option<HiddenPage>,
    },
    Picture(PageRef, u32, PictureTaken),
    ShowLive(PageRef, u32, Place, u64, InSight),
    Agent(Need),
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
    /// `stores` says which store each page has. Without it the service is for an agent's hidden
    /// pages, which keep nothing.
    pub fn start(
        queue: AppsQueue,
        stores: Option<&Path>,
        ways: Box<dyn Ways>,
        sink: Box<dyn PageSink>,
        engine: Box<dyn AppEngine>,
    ) -> AppsService {
        let AppsQueue(queue) = queue;
        let worker = Worker {
            queue: queue.clone(),
            stores: stores.map(Stores::load),
            ways,
            sink,
            engine,
            tabs: BTreeMap::new(),
            next_view: 0,
            closing: BTreeMap::new(),
            leaving: BTreeSet::new(),
            steps: 0,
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
            hidden: None,
        });
    }

    /// Opens an agent's hidden page of an app: empty, seen by nobody, and with a way of its own.
    pub fn open_hidden(
        &self,
        page: PageRef,
        app: AppUrl,
        opened: u32,
        place: Place,
        hidden: HiddenPage,
    ) {
        self.send(Message::Open {
            page,
            app,
            opened,
            place,
            visible: true,
            hidden: Some(hidden),
        });
    }

    /// Takes a picture of a page. None is taken when it isn't there.
    pub fn picture(&self, page: PageRef, opened: u32, taken: PictureTaken) {
        self.send(Message::Picture(page, opened, taken));
    }

    /// As [`PagesService::show_live`](super::service::PagesService::show_live).
    pub fn show_live(
        &self,
        page: PageRef,
        opened: u32,
        place: Place,
        turn: u64,
        in_sight: InSight,
    ) {
        self.send(Message::ShowLive(page, opened, place, turn, in_sight));
    }

    /// The way for an agent's steps to a hidden page.
    pub fn handle(&self) -> PagesHandle {
        let queue = self.queue.clone();
        PagesHandle::new(move |need| queue.send(Message::Agent(need)))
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

/// An app's page has no version, and no sites it is held to.
fn whole(unsandboxed: bool) -> PageState {
    PageState::Loaded {
        version: String::new(),
        hosts: Vec::new(),
        unsandboxed,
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
    /// Set for an agent's hidden page.
    hidden: Option<HiddenPage>,
    title: Option<String>,
    /// The agent's steps that are done in it.
    held: Option<Arc<Hold>>,
    /// The number of an agent's step that goes elsewhere, and who waits for it to be there.
    going: Option<(u64, Sender<Result<(), String>>)>,
}

impl Tab {
    fn went(&mut self, how: Result<(), String>) {
        if let Some((_, waits)) = self.going.take() {
            let _ = waits.send(how);
        }
    }
}

struct Worker {
    queue: Queue<Message>,
    /// None for hidden pages.
    stores: Option<Stores>,
    ways: Box<dyn Ways>,
    sink: Box<dyn PageSink>,
    engine: Box<dyn AppEngine>,
    tabs: BTreeMap<PageRef, Tab>,
    next_view: u64,
    /// The views the engine still has to close, with the way each used.
    closing: BTreeMap<ViewId, u64>,
    /// The ways that ended, and hear [`Ways::left`] once no closing view used them.
    leaving: BTreeSet<u64>,
    steps: u64,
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
        // A view that is still closing may use its ports, so they aren't let go of here: the
        // forward service frees them at its own end.
    }

    fn due(&mut self) {
        let now = Instant::now();
        if self.delete_at.is_some_and(|at| at <= now) {
            self.delete_at = None;
            for store in self.stores.iter().flat_map(Stores::to_delete) {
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
                hidden,
            } => self.open(page, app, opened, (place, visible), hidden),
            Message::Picture(page, opened, taken) => {
                match self.tab(&page, opened).and_then(|tab| tab.view) {
                    Some(view) => {
                        self.hear(view);
                        self.engine.picture(view, taken);
                    }
                    None => taken(None),
                }
            }
            Message::ShowLive(page, opened, place, turn, in_sight) => {
                match self.tab(&page, opened).and_then(|tab| tab.view) {
                    Some(view) => self.engine.show_live(view, place, turn, in_sight),
                    None => self.engine.hide_live(turn, in_sight),
                }
            }
            Message::Agent(need) => match ask_engine(&*self.engine, need) {
                Some(Need::Use(wish)) => self.use_page(wish),
                Some(Need::Unuse(page, hold)) => self.unuse(&page, &hold),
                Some(Need::Lines(page, view, said, answer)) => {
                    self.hear(view);
                    let _ = answer.send(self.lines(&page, view, said));
                }
                Some(Need::Go(page, view, path, answer)) => self.go_to(&page, view, &path, answer),
                _ => {}
            },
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
                if let Some(stores) = &mut self.stores {
                    stores.forget(&page.host, &page.space, |one, _| *one == page);
                }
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
            Message::Engine(EngineEvent::Closed(view)) => {
                if let Some(way) = self.closing.remove(&view) {
                    if self.leaving.remove(&way) {
                        self.let_go(way);
                    }
                }
            }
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
        if let Some(why) = self.engine.refuses() {
            return Err(why);
        }
        if let Some(stores) = &mut self.stores {
            stores.renew(page)?;
        }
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

    /// Holds a hidden page for an agent's steps. The user's tab is never held.
    fn use_page(&mut self, wish: Use) {
        if let Some(view) = self.tabs.get(&wish.page).and_then(|tab| tab.view) {
            self.hear(view);
        }
        let tab = self.tabs.get_mut(&wish.page);
        let tab = tab.filter(|tab| tab.hidden.is_some() && tab.shows && wish.shown_for.is_none());
        let may = |tab: &Tab| matches!(&wish.approved, Approved::App(app) if app.grant() == tab.app.grant());
        let answer = match tab.and_then(|tab| Some((tab.view?, tab))) {
            None => Err(NoUse::NotShown),
            Some((_, tab)) if !may(tab) => Err(NoUse::NotApproved),
            Some((_, tab)) if tab.held.is_some() => Err(NoUse::Busy),
            Some((view, tab)) => {
                let hold = Some(Arc::clone(&wish.hold));
                self.engine.hold(view, hold, Duration::ZERO);
                tab.held = Some(wish.hold);
                Ok(Used {
                    view,
                    version: String::new(),
                    loaded: matches!(tab.state, Some(PageState::Loaded { .. })),
                    said: tab.console.left_out() + tab.console.lines().count() as u64,
                })
            }
        };
        let _ = wish.answer.send(answer);
    }

    /// Hears at once what a view said so far. An agent's run counts from there, and its report, or
    /// that of a check, has all of it.
    fn hear(&mut self, view: ViewId) {
        for event in self.queue.said_by(view) {
            self.take(event.into());
        }
    }

    fn unuse(&mut self, page: &PageRef, hold: &Arc<Hold>) {
        let Some(tab) = self.tabs.get_mut(page) else {
            return;
        };
        if tab.held.take_if(|held| Arc::ptr_eq(held, hold)).is_some() {
            tab.going = None;
            if let Some(view) = tab.view {
                self.engine.hold(view, None, Duration::ZERO);
            }
        }
    }

    fn lines(&self, page: &PageRef, view: ViewId, said: u64) -> Lines {
        let tab = self.tabs.get(page).filter(|tab| tab.view == Some(view));
        tab.map_or_else(Lines::default, |tab| {
            let lines = Lines::since(said, &tab.console, tab.title.clone());
            let address = Some(tab.address.clone());
            Lines { address, ..lines }
        })
    }

    /// Takes a held page to another path of its app. Answered once it is there, or can't be.
    fn go_to(
        &mut self,
        page: &PageRef,
        view: ViewId,
        path: &str,
        answer: Sender<Result<(), String>>,
    ) {
        let tab = self.tabs.get_mut(page);
        let Some(tab) = tab.filter(|tab| tab.view == Some(view) && tab.held.is_some()) else {
            return;
        };
        let app = AppAddress::parse(&tab.app.url).ok();
        let Some(address) = app.and_then(|app| app.at(path)) else {
            let _ = answer.send(Err("that is no path of the app".to_owned()));
            return;
        };
        tab.nobody = None;
        self.steps += 1;
        tab.going = Some((self.steps, answer));
        self.engine.lead(view, address, self.steps);
    }

    fn open(
        &mut self,
        page: PageRef,
        app: AppUrl,
        opened: u32,
        (place, visible): (Place, bool),
        hidden: Option<HiddenPage>,
    ) {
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
        let path = hidden.as_ref().and_then(|hidden| hidden.path.as_deref());
        let address = match (path, AppAddress::parse(&app.url)) {
            (Some(path), Ok(of)) => of.at(path),
            _ => None,
        };
        let way = self.ways.open(&page, &app);
        let tab = Tab {
            address: address.unwrap_or_else(|| app.url.clone()),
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
            hidden,
            title: None,
            held: None,
            going: None,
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
            tab.title = None;
            tab.going = None;
            if let Some(hold) = &tab.held {
                hold.end(HoldEnd::PageGone);
            }
            if let Some(view) = tab.view.take() {
                self.queue.dismiss(view);
                self.closing.insert(view, tab.way);
                self.engine.close(view);
            }
        }
    }

    fn end(&mut self, page: &PageRef) {
        self.close_view(page);
        if let Some(tab) = self.tabs.remove(page) {
            self.close_way(tab.way);
        }
    }

    /// Ends a way at once. Its ports are let go of when nothing of its page is left.
    fn close_way(&mut self, way: u64) {
        self.ways.close(way);
        self.let_go(way);
    }

    /// Lets go of the ports of a way that ended, once no view that used it is left: it can't reach
    /// what comes to them next. The views may be gone in any order, or be gone already.
    fn let_go(&mut self, way: u64) {
        if self.closing.values().any(|of| *of == way) {
            self.leaving.insert(way);
        } else {
            self.ways.left(way);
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
                let was_open = std::mem::take(&mut tab.way_open);
                // A port that is tried again in the background keeps its sentence.
                let (quiet, way) = (std::mem::take(&mut tab.quiet), tab.way);
                self.close_view(page);
                if was_open {
                    self.let_go(way);
                }
                if !quiet {
                    self.state(page, PageState::Waiting);
                }
            }
            WayNews::Blocked(why) => {
                let was_open = std::mem::take(&mut tab.way_open);
                tab.quiet = false;
                let way = tab.way;
                self.close_view(page);
                if was_open {
                    self.let_go(way);
                }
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
        let stores = self.stores.as_mut();
        let store = stores.map(|stores| stores.of(page, &PageKey::new(page, "app URL"), false));
        let store = match store.transpose() {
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
        let way = tab.way;
        let content = AppContent {
            app,
            store,
            address: tab.address.clone(),
            scheme: tab
                .hidden
                .as_ref()
                .map_or_else(PageScheme::default, |of| of.scheme),
        };
        // A hidden page may draw from the start.
        let visible = content.is_copy();
        self.queue.admit(view);
        self.engine.open_app(view, content, tab.place, visible);
        // The way is used after all.
        self.leaving.remove(&way);
        self.loading(page);
    }

    fn loading(&mut self, page: &PageRef) {
        let version = String::new();
        self.state(
            page,
            PageState::Loading {
                version,
                hosts: None,
                view: None,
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
        let Some(before) = self.tabs.get(page).map(|tab| tab.way) else {
            return;
        };
        // The new one first, so that the user's wish for the port never lapses in between.
        if let Some(tab) = self.tabs.get_mut(page) {
            tab.way_open = false;
            tab.way = self.ways.open(page, &tab.app);
        }
        self.close_way(before);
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
                led,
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
                    // An agent looks at a page once it is whole.
                    if tab.hidden.is_none() {
                        self.state(page, whole(self.engine.unsandboxed()));
                    }
                }
                if let Some(led) = led {
                    let tab = self.tabs.get_mut(page);
                    let tab = tab.filter(|tab| {
                        let going = tab.going.as_ref();
                        going.is_some_and(|(step, _)| *step == led.step)
                    });
                    if let Some(tab) = tab {
                        tab.went(if led.there {
                            Ok(())
                        } else {
                            Err("it didn't go there: it leads to another site, or to something that is no page. The console may say more".to_owned())
                        });
                    }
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
                if let Some(why) = app.trouble() {
                    tab.went(Err(why));
                }
                self.state(page, PageState::App { app });
            }
            // The user sees for themselves what is there. An agent would wait for the rest.
            AppEvent::CutOff(_) if tab.hidden.is_none() => {}
            AppEvent::CutOff(text) => {
                let app = AppState::Failed { text };
                if let Some(why) = app.trouble() {
                    tab.went(Err(why));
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
            ViewEvent::Loaded if tab.hidden.is_some() => {
                self.state(page, whole(self.engine.unsandboxed()))
            }
            ViewEvent::Title(title) if tab.hidden.is_some() => {
                tab.title = Some(title.clone());
                self.tell(page, PageState::Title { title });
            }
            // Said by an `AppEvent` already; and no agent uses the user's tab.
            ViewEvent::Loaded | ViewEvent::Failed(_) | ViewEvent::Title(_) | ViewEvent::UserIn => {}
            ViewEvent::NotOpened(error) => {
                let text = match error {
                    OpenError::NotEnforced(text) | OpenError::Engine(text) => text,
                    OpenError::Slow => TOO_SLOW.to_owned(),
                };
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
            ViewEvent::LinkPressed(address) => {
                if self.stores.is_none() {
                    // For the agent whose step it was.
                    tab.console.keep(ConsoleLine::unopened(&address));
                }
                self.tell(page, PageState::Link { address });
            }
            ViewEvent::Hangs(hangs) => self.tell(page, PageState::Hangs { hangs }),
            ViewEvent::Pressed => self.tell(page, PageState::Pressed),
            // Nothing here reloads by itself, and an app's page has nothing of Combine's to ask.
            ViewEvent::Keyboard(_)
            | ViewEvent::Used
            | ViewEvent::Asked { .. }
            | ViewEvent::Document(_)
            | ViewEvent::Acts { .. }
            | ViewEvent::Gone(_) => {}
            ViewEvent::LeftByKey => self.tell(page, PageState::Left),
            ViewEvent::Crashed | ViewEvent::Broke | ViewEvent::Strayed => {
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
                let failed = |text: &str| PageState::App {
                    app: AppState::Failed {
                        text: text.to_owned(),
                    },
                };
                let state = match event {
                    ViewEvent::Crashed => PageState::Crashed,
                    ViewEvent::Strayed => {
                        failed("The page went to an address that isn't the app's, and was ended.")
                    }
                    _ => failed("Combine failed at something the page did, and ended it."),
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
        let left = self.stores.as_ref().map(Stores::to_delete);
        if self.app_loaded && left.is_some_and(|left| !left.is_empty()) {
            self.delete_tries = 0;
            self.delete_at = Some(Instant::now() + DELETE_AFTER);
        }
    }

    fn deleted(&mut self, store: StoreId, gone: bool) {
        if gone {
            if let Some(stores) = &mut self.stores {
                stores.deleted(store);
            }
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
    use super::super::engine::{Engine, Led, NotSupported, PageContent};
    use super::super::sdk;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::Receiver;

    use super::*;

    const WAIT: Duration = Duration::from_secs(10);
    const URL: &str = "http://localhost:3000/";

    #[derive(Debug, Clone, PartialEq, Eq)]
    enum Call {
        WayOpen(u64, Vec<u16>),
        WayClose(u64),
        WayLeft(u64),
        Open(ViewId, StoreId, String),
        /// A hidden page, which has no store.
        Hidden(ViewId, String),
        Go(ViewId, Go),
        Lead(ViewId, String, u64),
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
        fn left(&self, way: u64) {
            let _ = self.0.send(Call::WayLeft(way));
        }
    }

    /// With the way to say at once that a view is closed, unless the test says so itself.
    struct FakeEngine(
        Sender<Call>,
        Result<(), NotSupported>,
        Option<EngineReports>,
        /// Why another Combine has the pages, if so.
        Option<String>,
        /// Whether its pages go without the engine's sandbox.
        Arc<AtomicBool>,
    );
    impl FakeEngine {
        fn call(&self, call: Call) {
            let _ = self.0.send(call);
        }
    }
    impl Engine for FakeEngine {
        fn supported(&self) -> Result<(), NotSupported> {
            self.1
        }
        fn refuses(&self) -> Option<String> {
            self.3.clone()
        }
        fn unsandboxed(&self) -> bool {
            self.4.load(Ordering::Relaxed)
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
        fn unfocus(&self, _: ViewId) {}
        fn close(&self, view: ViewId) {
            self.call(Call::Close(view));
            if let Some(reports) = &self.2 {
                reports.send(EngineEvent::Closed(view));
            }
        }
        fn leave(&self, _: ViewId, _: Option<super::super::engine::Rested>) {}
        fn answer(&self, _: ViewId, _: u64, _: sdk::Answer) {}
        fn news(&self, _: ViewId, _: super::super::results::News) {}
        fn selection(&self, _: ViewId, _: super::super::results::News) {}
        fn theme(&self, _: sdk::Theme) {}
        fn delete(&self, store: StoreId) {
            self.call(Call::Delete(store));
        }
    }
    impl AppEngine for FakeEngine {
        fn open_app(&self, view: ViewId, content: AppContent, _: Place, visible: bool) {
            assert_eq!(visible, content.is_copy(), "a tab has nothing to show yet");
            self.call(match content.store {
                Some(store) => Call::Open(view, store, content.address),
                None => Call::Hidden(view, content.address),
            });
        }
        fn go(&self, view: ViewId, to: Go) {
            self.call(Call::Go(view, to));
        }
        fn lead(&self, view: ViewId, address: String, step: u64) {
            self.call(Call::Lead(view, address, step));
        }
    }

    struct FakeSink(Sender<PageEvent>, Arc<Mutex<()>>);
    impl PageSink for FakeSink {
        fn page(&self, event: PageEvent) {
            let _held = self.1.lock().unwrap();
            let _ = self.0.send(event);
        }
    }

    struct Rig {
        service: AppsService,
        ways: WayReports,
        engine: EngineReports,
        calls: Receiver<Call>,
        events: Receiver<PageEvent>,
        unsandboxed: Arc<AtomicBool>,
        /// While a test has this lock, the pages' thread stands still at the next thing it tells.
        held: Arc<Mutex<()>>,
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
            unsandboxed: false,
        }
    }

    fn loading() -> PageState {
        PageState::Loading {
            version: String::new(),
            hosts: None,
            view: None,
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
            led: None,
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
            Rig::with(temp, supported, true, true, None)
        }

        /// Of an agent's hidden pages, which have no stores.
        fn hidden() -> Rig {
            Rig::with(Arc::new(ShortTempDir::new()), Ok(()), true, false, None)
        }

        /// Of a Combine that hasn't got the pages, and so no list of stores either.
        fn refused(why: &str) -> Rig {
            let temp = Arc::new(ShortTempDir::new());
            Rig::with(temp, Ok(()), true, false, Some(why.to_owned()))
        }

        fn with(
            temp: Arc<ShortTempDir>,
            supported: Result<(), NotSupported>,
            closes_at_once: bool,
            has_stores: bool,
            refuses: Option<String>,
        ) -> Rig {
            let (call_tx, calls) = mpsc::channel();
            let (event_tx, events) = mpsc::channel();
            let queue = AppsQueue::default();
            let (ways, engine) = (queue.ways(), queue.engine());
            let closed = closes_at_once.then(|| queue.engine());
            let stores = temp.path().join("app-stores.json");
            let unsandboxed = Arc::<AtomicBool>::default();
            let held = Arc::<Mutex<()>>::default();
            let service = AppsService::start(
                queue,
                has_stores.then_some(&*stores),
                Box::new(FakeWays(call_tx.clone(), Mutex::new(0))),
                Box::new(FakeSink(event_tx, Arc::clone(&held))),
                Box::new(FakeEngine(
                    call_tx,
                    supported,
                    closed,
                    refuses,
                    Arc::clone(&unsandboxed),
                )),
            );
            service.app_loaded();
            Rig {
                service,
                ways,
                engine,
                calls,
                events,
                unsandboxed,
                held,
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

        /// The way is closed, and nothing of its page is left.
        fn closed_and_left(&self, way: u64) {
            assert_eq!(self.call(), Call::WayClose(way));
            assert_eq!(self.call(), Call::WayLeft(way));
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
    fn a_page_opens_once_its_way_does_and_ends_with_it() {
        let rig = Rig::new();
        let (view, _) = rig.shown();
        // What the tile that had it before still says is of no use.
        rig.service.drop_page(page(), 7);
        rig.quiet();
        rig.service.drop_page(page(), 1);
        assert_eq!(rig.call(), Call::Close(view));
        rig.closed_and_left(1);
        // Nor is what its view or its way still says.
        rig.app(view, at(URL, true));
        rig.ways.send(1, WayNews::Open);
        rig.quiet();
    }

    #[test]
    fn a_way_is_let_go_only_once_nothing_of_the_page_is_left() {
        let waits = || {
            let rig = Rig::with(Arc::new(ShortTempDir::new()), Ok(()), false, true, None);
            let (view, _) = rig.shown();
            (rig, view)
        };
        let gone = |rig: &Rig, view| rig.engine.send(EngineEvent::Closed(view));
        // The user closes it: the way ends at once, and only its ports wait.
        let (rig, view) = waits();
        rig.service.drop_page(page(), 1);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::WayClose(1));
        rig.quiet();
        gone(&rig, view);
        assert_eq!(rig.call(), Call::WayLeft(1));
        rig.quiet();

        // The way ends first, for a while and for good; then the tab is closed too.
        let news = [
            WayNews::Waiting,
            WayNews::Blocked(Blocked::For(AppState::NotApproved)),
        ];
        for news in news {
            for closed_meanwhile in [false, true] {
                let (rig, view) = waits();
                rig.ways.send(1, news.clone());
                assert_eq!(rig.call(), Call::Close(view));
                rig.state();
                rig.quiet();
                if closed_meanwhile {
                    rig.service.drop_page(page(), 1);
                    assert_eq!(rig.call(), Call::WayClose(1), "{news:?}");
                    rig.quiet();
                }
                gone(&rig, view);
                assert_eq!(rig.call(), Call::WayLeft(1), "{news:?}");
                rig.quiet();
                if !closed_meanwhile {
                    // Nothing is left to wait for.
                    rig.service.drop_page(page(), 1);
                    rig.closed_and_left(1);
                }
            }
        }

        // The host is back before the old view is gone: the new one has the way.
        let (rig, view) = waits();
        rig.ways.send(1, WayNews::Waiting);
        assert_eq!(rig.call(), Call::Close(view));
        rig.ways.send(1, WayNews::Open);
        let Call::Open(next, ..) = rig.call() else {
            panic!("no page");
        };
        while rig.state() != loading() {}
        gone(&rig, view);
        rig.quiet();
        rig.service.drop_page(page(), 1);
        assert_eq!(rig.call(), Call::Close(next));
        assert_eq!(rig.call(), Call::WayClose(1));
        rig.quiet();
        gone(&rig, next);
        assert_eq!(rig.call(), Call::WayLeft(1));
    }

    #[test]
    fn a_way_with_two_closing_views_is_closed_once_and_left_after_both_in_any_order() {
        let two_closing = || {
            let rig = Rig::with(Arc::new(ShortTempDir::new()), Ok(()), false, true, None);
            let (first, _) = rig.shown();
            let crashed = EngineEvent::View(first, ViewEvent::Crashed);
            rig.engine.send(crashed);
            assert_eq!(rig.call(), Call::Close(first));
            rig.service.go(page(), 1, Go::Reload);
            let Call::Open(second, ..) = rig.call() else {
                panic!("no page");
            };
            while rig.state() != loading() {}
            rig.service.drop_page(page(), 1);
            assert_eq!(rig.call(), Call::Close(second));
            assert_eq!(rig.call(), Call::WayClose(1));
            rig.quiet();
            (rig, first, second)
        };
        let gone = |rig: &Rig, view| rig.engine.send(EngineEvent::Closed(view));
        for later_first in [false, true] {
            let (rig, first, second) = two_closing();
            let (one, other) = if later_first {
                (second, first)
            } else {
                (first, second)
            };
            // Without the other's end it would never be left.
            gone(&rig, one);
            rig.quiet();
            gone(&rig, other);
            assert_eq!(rig.call(), Call::WayLeft(1));
            rig.quiet();
        }
        // The end of the app waits for none of them, and says of none that it is gone.
        let (rig, ..) = two_closing();
        rig.service.stop();
        assert_eq!(rig.calls.try_recv().ok(), None);
    }

    #[test]
    fn a_way_asked_for_anew_ends_the_one_before_at_once() {
        let rig = Rig::with(Arc::new(ShortTempDir::new()), Ok(()), false, true, None);
        let (view, _) = rig.shown();
        let blocked = Blocked::For(AppState::NotApproved);
        rig.ways.send(1, WayNews::Blocked(blocked));
        assert_eq!(rig.call(), Call::Close(view));
        rig.service.go(page(), 1, Go::Reload);
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000]));
        assert_eq!(rig.call(), Call::WayClose(1));
        // The new page may be there before the old one is gone.
        rig.ways.send(2, WayNews::Open);
        assert!(matches!(rig.call(), Call::Open(..)));
        while rig.state() != loading() {}
        rig.quiet();
        rig.engine.send(EngineEvent::Closed(view));
        assert_eq!(rig.call(), Call::WayLeft(1));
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
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000, 4000]));
        rig.closed_and_left(1);
        rig.ways.send(2, WayNews::Waiting);
        rig.ways.send(2, blocked);
        assert_eq!(rig.call(), Call::WayOpen(3, vec![3000, 4000]));
        assert_eq!(rig.events.try_recv().ok(), None);
        rig.closed_and_left(2);
        rig.ways.send(3, WayNews::Open);
        assert!(matches!(rig.call(), Call::Open(..)));
        assert_eq!(rig.state(), loading());
        rig.ways
            .send(3, WayNews::Blocked(Blocked::For(AppState::Removed)));
        assert!(matches!(rig.call(), Call::Close(_)));
        assert_eq!(rig.call(), Call::WayLeft(3));
        assert_eq!(rig.state(), state(AppState::Removed));
        let more = TRY_PORT_AGAIN + Duration::from_millis(500);
        assert_eq!(rig.calls.recv_timeout(more).ok(), None);
        // The user may still ask.
        rig.service.go(page(), 1, Go::Reload);
        assert_eq!(rig.state(), PageState::Waiting);
        assert!(matches!(rig.call(), Call::WayOpen(4, _)));
        rig.closed_and_left(3);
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
        assert_eq!(rig.call(), Call::WayLeft(1));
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
        assert_eq!(rig.call(), Call::WayLeft(1));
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
        // The old page's ports are free once nothing of it is left.
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000, 4000]));
        assert_eq!(rig.call(), Call::WayLeft(1));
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
        rig.closed_and_left(1);
        // Another start has the same store for it, until the URL is removed.
        drop(rig);
        let rig = Rig::at(temp, Ok(()));
        let (view, same) = rig.shown();
        assert_eq!(same, fresh);
        rig.service.forget(page());
        assert_eq!(rig.call(), Call::Close(view));
        rig.closed_and_left(1);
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
        rig.closed_and_left(1);
        rig.open(2, &[]);
        assert_eq!(rig.call(), Call::WayOpen(2, vec![3000]));
        rig.service.stop();
        rig.closed_and_left(2);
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

    /// An agent's hidden page of the app, whole.
    fn hidden(rig: &Rig) -> ViewId {
        let app = AppUrl::parse("Shop", URL, &[]).unwrap();
        let hidden = HiddenPage {
            path: Some("/cart".to_owned()),
            scheme: PageScheme::Dark,
        };
        rig.service.open_hidden(page(), app, 1, place(), hidden);
        assert_eq!(rig.call(), Call::WayOpen(1, vec![3000]));
        assert_eq!(rig.state(), PageState::Waiting);
        rig.ways.send(1, WayNews::Open);
        let Call::Hidden(view, address) = rig.call() else {
            panic!("it has a store");
        };
        let cart = format!("{URL}cart");
        assert_eq!(address, cart);
        assert_eq!(rig.state(), loading());
        rig.app(view, at(&cart, true));
        assert_eq!(rig.call(), Call::Show(view, true));
        // An agent looks at it once it is whole.
        assert_eq!(rig.state(), said_at(&cart));
        let title = "Cart".to_owned();
        let said = ViewEvent::Title(title.clone());
        rig.engine.send(EngineEvent::View(view, said));
        assert_eq!(rig.state(), PageState::Title { title });
        rig.engine.send(EngineEvent::View(view, ViewEvent::Loaded));
        assert_eq!(rig.state(), loaded());
        view
    }

    #[test]
    fn an_app_is_told_to_go_without_the_sandbox() {
        let rig = Rig::new();
        rig.unsandboxed.store(true, Ordering::Relaxed);
        rig.open(1, &[]);
        rig.call();
        rig.ways.send(1, WayNews::Open);
        let Call::Open(view, _, address) = rig.call() else {
            panic!("no view");
        };
        rig.app(view, at(&address, true));
        let without = loop {
            if let PageState::Loaded { unsandboxed, .. } = rig.state() {
                break unsandboxed;
            }
        };
        assert!(without);
    }

    #[test]
    fn a_run_tells_what_was_said_before_it_from_what_was_said_since() {
        let rig = Rig::hidden();
        let view = hidden(&rig);
        let pages = rig.service.handle();
        let says = |text: &str| {
            let line = ConsoleLine::new(Level::Log, text.to_owned(), None, None);
            let event = ViewEvent::Console(line);
            rig.engine.send(EngineEvent::View(view, event));
        };
        // The thread stands still at the first line, and the second waits.
        let waits = rig.held.lock().unwrap();
        says("before");
        says("just before");
        let app = AppUrl::parse("Shop", URL, &[]).unwrap();
        let used = pages.use_page(page(), Approved::App(app), Arc::default(), None);
        drop(waits);
        let used = used.recv_timeout(WAIT).unwrap().unwrap();
        assert_eq!(used.said, 2);

        let waits = rig.held.lock().unwrap();
        says("since");
        says("last");
        let paid = format!("{URL}paid");
        rig.app(view, at(&paid, false));
        let lines = std::thread::scope(|scope| {
            let lines = scope.spawn(|| pages.lines(page(), view, used.said));
            std::thread::sleep(Duration::from_millis(100));
            drop(waits);
            lines.join().unwrap().expect("the console")
        });
        let texts: Vec<&str> = lines.lines.iter().map(|line| &*line.text).collect();
        assert_eq!(texts, ["since", "last"]);
        assert_eq!(lines.address, Some(paid));
    }

    #[test]
    fn what_a_page_said_before_its_picture_is_told_before_it() {
        let rig = Rig::hidden();
        let view = hidden(&rig);
        let says = |text: &str| {
            let line = ConsoleLine::new(Level::Log, text.to_owned(), None, None);
            let event = ViewEvent::Console(line);
            rig.engine.send(EngineEvent::View(view, event));
        };
        // The thread stands still at the first line, and again at the picture.
        let waits = rig.held.lock().unwrap();
        says("before");
        says("just before");
        let (tell, taken) = mpsc::channel();
        let (go, goes) = mpsc::channel::<()>();
        let told = Box::new(move |_| {
            let _ = tell.send(());
            let _ = goes.recv();
        });
        rig.service.picture(page(), 1, told);
        drop(waits);
        taken.recv_timeout(WAIT).unwrap();
        let lines = rig.events.try_iter().map(|event| event.event);
        let lines = lines.filter(|event| matches!(event, PageState::Console { .. }));
        assert_eq!(lines.count(), 2);
        drop(go);
    }

    #[test]
    fn an_agent_goes_about_in_its_hidden_page_until_nobody_answers() {
        let rig = Rig::hidden();
        let view = hidden(&rig);
        let pages = rig.service.handle();
        let hold = Arc::new(Hold::default());
        let went = |path: &str| pages.go(page(), view, path.to_owned());
        let approved = |ports: &[u16]| Approved::App(AppUrl::parse("Shop", URL, ports).unwrap());
        // Only who holds it leads it anywhere.
        assert!(went("/a").recv_timeout(WAIT).is_err());
        // The address was approved with other ports meanwhile, and this page is of the old ones.
        let used = pages.use_page(page(), approved(&[4000]), Arc::default(), None);
        assert_eq!(used.recv_timeout(WAIT).unwrap(), Err(NoUse::NotApproved));
        let used = pages.use_page(page(), approved(&[]), Arc::clone(&hold), None);
        assert_eq!(used.recv_timeout(WAIT).unwrap().unwrap().view, view);
        let second = pages.use_page(page(), approved(&[]), Arc::default(), None);
        assert_eq!(second.recv_timeout(WAIT).unwrap(), Err(NoUse::Busy));

        let to = |path: &str| format!("{URL}{path}");
        let leads = || match rig.call() {
            Call::Lead(of, address, step) if of == view => (address, step),
            other => panic!("{other:?}"),
        };
        let led = |address: &str, step, there| AppEvent::At {
            address: address.to_owned(),
            back: false,
            forward: false,
            new: false,
            led: Some(Led { step, there }),
        };
        let tasks = went("/tasks");
        let (address, step) = leads();
        assert_eq!(address, to("tasks"));
        // What was loading before says nothing of it, nor does the end of an earlier step.
        rig.engine.send(EngineEvent::View(view, ViewEvent::Loaded));
        rig.app(view, at(&address, true));
        rig.app(view, led(&address, step - 1, true));
        assert!(
            tasks.recv_timeout(Duration::from_millis(150)).is_err(),
            "it isn't there yet"
        );
        // The program may have led it on.
        rig.app(view, led(&to("welcome"), step, true));
        assert_eq!(tasks.recv_timeout(WAIT).unwrap(), Ok(()));
        let file = went("/file.zip");
        let (_, step) = leads();
        rig.app(view, led(&to("welcome"), step, false));
        assert!(file.recv_timeout(WAIT).unwrap().is_err());
        assert!(went("https://example.com/")
            .recv_timeout(WAIT)
            .unwrap()
            .is_err());

        // It leads elsewhere: the console says where, and the view that it didn't go there.
        let away = went("/away");
        let (_, step) = leads();
        let link = ViewEvent::LinkPressed("https://example.com/".to_owned());
        rig.engine.send(EngineEvent::View(view, link));
        rig.app(view, led(&to("welcome"), step, false));
        assert!(away.recv_timeout(WAIT).unwrap().is_err());
        let said = pages.lines(page(), view, 0).expect("the console").lines;
        let where_to = |line: &ConsoleLine| {
            line.level == Level::Refused && line.text.contains("https://example.com/")
        };
        assert!(said.iter().any(where_to), "{said:?}");

        let last = went("/last");
        rig.call();
        let why = LoadError::NobodyAnswers;
        let address = to("last");
        rig.app(view, AppEvent::NotLoaded { address, why });
        let why = last.recv_timeout(WAIT).unwrap().unwrap_err();
        assert!(why.contains("nothing answers"), "{why}");
        rig.service.drop_page(page(), 1);
        assert!(hold.wait(WAIT).is_err(), "the agent still holds it");
    }

    #[test]
    fn a_page_that_breaks_off_ends_an_agents_step_and_is_nothing_to_a_tab() {
        let rig = Rig::hidden();
        let view = hidden(&rig);
        let pages = rig.service.handle();
        let app = AppUrl::parse("Shop", URL, &[]).unwrap();
        let used = pages.use_page(page(), Approved::App(app), Arc::default(), None);
        assert!(used.recv_timeout(WAIT).unwrap().is_ok());
        let went = pages.go(page(), view, "/big".to_owned());
        assert!(matches!(rig.call(), Call::Lead(..)));
        let lost = || AppEvent::CutOff("The network connection was lost.".to_owned());
        rig.app(view, lost());
        let why = went.recv_timeout(WAIT).unwrap().unwrap_err();
        assert!(why.contains("connection was lost"), "{why}");
        // The drives end the page for it.
        assert!(matches!(
            rig.state(),
            PageState::App {
                app: AppState::Failed { .. }
            }
        ));

        let rig = Rig::new();
        let (view, _) = rig.shown();
        rig.app(view, lost());
        rig.quiet();
    }

    #[test]
    fn the_users_tab_is_never_held() {
        let rig = Rig::new();
        rig.shown();
        let pages = rig.service.handle();
        for shown_for in [None, Some(("an agent".to_owned(), Duration::ZERO))] {
            let app = AppUrl::parse("Shop", URL, &[]).unwrap();
            let used = pages.use_page(page(), Approved::App(app), Arc::default(), shown_for);
            assert_eq!(used.recv_timeout(WAIT).unwrap(), Err(NoUse::NotShown));
        }
        rig.quiet();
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

    #[test]
    fn a_combine_without_the_pages_says_why_it_clears_nothing() {
        let rig = Rig::refused("another has them");
        let refused = Err("another has them".to_owned());
        assert_eq!(rig.service.clear(page()), refused);
        rig.quiet();
    }
}

//! Decides what each open page shows. It runs on a thread of its own, which gets everything as
//! messages in one order: what the user's tiles ask, what the hosts say, and what the engine
//! reports. Only what a page itself says comes after the rest. So a page's state has one owner, and nothing here waits for anything else.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use combine_protocol::{
    ErrorCode, HostId, PageChanged, PageData, PageFiles, PageHosts, PageProblem, PageScheme,
    PageSummary, PanelResult, PanelState, Panels, Renderer, RequestId,
};
use serde::{Deserialize, Serialize};

use super::address::{PageKey, PageRef, Record, StoreId};
use super::apps::{self, AppState};
use super::asks::{Caller, HostAsks, Want};
use super::cache::FileCache;
use super::console::{cut, Console, ConsoleLine, Level};
use super::engine::{
    Engine, EngineEvent, Gesture, InSight, NotSupported, OpenError, PageContent, PictureTaken,
    Place, Rested, ViewEvent, ViewId,
};
use super::fetch::{Ask, Fetched, Fetches, PLUGIN_SITES};
use super::hold::{Hold, HoldEnd};
use super::needs::{
    ask_engine, Approved, Lines, Loan, LoanTaken, Need, NoUse, PagesHandle, Use, Used, LEND_WITHIN,
};
use super::queue::{Message, Queue, Turn};
use super::results::{News, Pull, Refresh, Results};
use super::sdk::{self, About, Act, Feed, Pick, Refusal, Saves, SELECTION_MAX};
use super::selections::Selections;
use super::serve::PageFolder;
use super::stores::Stores;

/// How long to wait before each new try to delete a store. The engine refuses while it still
/// tidies up after a closed view. After the last try the store waits for the next start.
const DELETE_RETRIES: [Duration; 5] = [
    Duration::from_millis(400),
    Duration::from_secs(1),
    Duration::from_secs(2),
    Duration::from_secs(5),
    Duration::from_secs(10),
];
/// How long a page that is shown runs on after its host is back, or named another version, without
/// the host saying that it may.
pub const CONFIRM_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
/// How long after the user last used a page a newer version waits before it loads by itself.
pub const USED_FOR: Duration = Duration::from_millis(if cfg!(test) { 800 } else { 10_000 });
/// The least time between a page's loads that no user asked for: someone who goes on saving gets a
/// view of what they have, not a page that blinks.
const RENEW_EVERY: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 3_000 });
/// How long a page the user reloads has to say where it is scrolled to. One that hangs says nothing.
const LEAVE_WITHIN: Duration = Duration::from_millis(500);
/// The longest a caller waits to hear that a page's data was cleared.
const CLEAR_WAIT: Duration = Duration::from_secs(10);

/// The way to the hosts. It must not call back into the service.
pub trait Link: Send {
    /// Sends what `ask` stands for. None when the host isn't connected.
    fn ask(&self, ask: &Ask) -> Option<RequestId>;
    /// Sends what the user decided about a page. None when the host isn't connected.
    fn decide(&self, page: &PageRef, decision: &Decision) -> Option<RequestId>;
    /// Asks for what the page of `record` keeps on its host, or says how long a text to save there
    /// will be, through the connection with that number. None when it is over.
    fn data(
        &self,
        page: &PageRef,
        session: u64,
        record: &Record,
        ask: &sdk::Ask,
    ) -> Option<RequestId>;
    /// Asks for what a plugin's page shows, or for a run of its panel's loader if it is due, through
    /// the connection they name. None when that is over.
    fn result(&self, page: &PageRef, pull: &Pull) -> Option<RequestId>;
    fn refresh(&self, page: &PageRef, refresh: &Refresh) -> Option<RequestId>;
    /// Sends the next part of the text that `request` said will come, through the connection with
    /// that number. False when it is over.
    fn part(&self, host: &HostId, session: u64, request: RequestId, bytes: Vec<u8>) -> bool;
}

/// What the user decides about a page.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Decision {
    /// Lets the version the user saw load; with `changes`, later ones too.
    Approve {
        version: String,
        changes: bool,
    },
    Revoke,
}

/// Who wants something of the window for the user's input: which document of which view, and in
/// which of the window's watches of a space. The window drops what another one wanted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct Asker {
    pub view: u64,
    pub document: u64,
    pub watch: u64,
}

/// Why what a page wanted came to nothing in the window or on the host.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct Undone {
    why: WhyUndone,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum WhyUndone {
    /// The host didn't take the value.
    Refused,
    /// The page was replaced, or its space left, before that.
    Dropped,
    /// The user's request box is in use, or the user went on to something else.
    Busy,
    Offline,
    /// The host didn't answer.
    Unknown,
}

impl From<Undone> for Refusal {
    fn from(Undone { why, text }: Undone) -> Refusal {
        let code = match why {
            WhyUndone::Refused => "refused",
            WhyUndone::Dropped => "dropped",
            WhyUndone::Busy => "busy",
            WhyUndone::Offline => "offline",
            WhyUndone::Unknown => "unknown",
        };
        Refusal::new(code, text)
    }
}

/// Where the open pages' events go. It must not call back into the service.
pub trait PageSink: Send {
    fn page(&self, event: PageEvent);
}

/// What a host said, in the order it said it.
#[derive(Debug, Clone)]
pub enum FromHost {
    Connected,
    Disconnected,
    Panels(Panels),
    Changed(PageChanged),
    Files(PageFiles),
    Problem(PageProblem),
    Data(PageData),
    Result(Box<PanelResult>),
    /// It took in what the user decided, what a page saved, or that it wants its panel run again.
    Decided(RequestId),
    /// The part of a text to save that was under way arrived.
    Arrived(RequestId),
    Error {
        request: RequestId,
        code: ErrorCode,
        message: String,
    },
}

/// Something about the page open in one tile. `opened` is the number the tile gave when it opened
/// the page, so that a tile can tell its own events from those of the one before it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PageEvent {
    #[serde(rename = "hostId")]
    pub host: String,
    pub space: String,
    pub panel: String,
    pub opened: u32,
    pub event: PageState,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum PageState {
    /// The page isn't known yet, or its host isn't connected.
    Waiting,
    /// The page may not load: it waits for the user, was revoked, or is no page. Whatever it
    /// showed is gone.
    NotAllowed,
    Loading {
        version: String,
        /// The sites this version may reach, once the host has named them.
        #[serde(skip_serializing_if = "Option::is_none")]
        hosts: Option<Vec<String>>,
        /// The view it loads in, once there is one. Later views have higher numbers.
        #[serde(skip_serializing_if = "Option::is_none")]
        view: Option<u64>,
    },
    Loaded {
        version: String,
        /// The sites the page shown may reach. The panel may name others by now.
        hosts: Vec<String>,
        /// It runs without the system engine's own sandbox, which isn't there.
        #[serde(skip_serializing_if = "std::ops::Not::not")]
        unsandboxed: bool,
    },
    /// Nothing is shown, for the reason given.
    Failed {
        problem: Problem,
    },
    /// The version shown stays for now; a reload shows this one.
    Newer {
        version: String,
    },
    /// The version shown is the newest again.
    NotNewer,
    Title {
        title: String,
    },
    Console {
        line: ConsoleLine,
    },
    /// A link to another site was pressed. Only the user opens it.
    Link {
        address: String,
    },
    Crashed,
    /// The page's data was cleared, and it starts again.
    Cleared,
    /// The page doesn't answer the user, or answers again.
    Hangs {
        hangs: bool,
    },
    /// The user pressed the page.
    Pressed,
    /// The user left the page by the keyboard.
    Left,
    /// What the user decided holds, or why it doesn't.
    Decided {
        problem: Option<String>,
    },
    /// An agent uses the page, or none does any more.
    Driven {
        agent: Option<String>,
    },
    /// The host can't say just now whether the plugin's page shown may run, so it stays as it was,
    /// or the host can again.
    Unsettled {
        unsettled: bool,
    },
    /// The page wants to select something, just after the user's input in it. The window answers
    /// with [`PagesService::acted`], by the view and the call.
    Select {
        by: Asker,
        call: u64,
        key: String,
        /// The value's JSON, or null to clear the key.
        #[serde(rename = "valueJson")]
        value: Option<String>,
    },
    /// The page wants its panel's loader run, just after the user's input in it.
    Refresh {
        by: Asker,
    },
    /// The page wants to fill the user's request box about its panel, just after the user's input in
    /// it. Answered as a selection is.
    Ask {
        by: Asker,
        call: u64,
        label: String,
        text: String,
    },
    /// Another document is in the page's view, which the page may have loaded itself. What the one
    /// before still wants counts for nothing.
    Document {
        view: u64,
        document: u64,
    },
    /// Something only an app URL's page has (`apps.rs`).
    App {
        app: AppState,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Problem {
    NotSupported {
        why: NotSupported,
    },
    /// The page couldn't be held to its sites, so it wasn't loaded.
    NotEnforced {
        text: String,
    },
    /// It took too long to start, so it wasn't loaded.
    Slow,
    /// Its files couldn't be had, or couldn't be shown.
    Page {
        text: String,
    },
}

pub struct PagesDirs {
    /// Holds the files fetched; may be emptied at any time.
    pub cache: PathBuf,
    /// Says which store each page has. None for the service of an agent's test copies, whose pages
    /// keep nothing and touch no store.
    pub stores: Option<PathBuf>,
}

/// The way for the engine to report, from any thread.
#[derive(Clone)]
pub struct EngineReports(Reports);

#[derive(Clone)]
enum Reports {
    Pages(Queue<Message>),
    Apps(Queue<apps::Message>),
}

impl EngineReports {
    pub(super) fn of_apps(queue: Queue<apps::Message>) -> EngineReports {
        EngineReports(Reports::Apps(queue))
    }

    /// The window's watch of a space right now. An app's page needs none.
    pub fn watch(&self) -> u64 {
        match &self.0 {
            Reports::Pages(queue) => queue.watch(),
            Reports::Apps(_) => 0,
        }
    }

    pub fn send(&self, event: EngineEvent) {
        match &self.0 {
            Reports::Pages(queue) => queue.engine(event),
            Reports::Apps(queue) => queue.engine(event),
        }
    }

    /// For what a page can cause at any rate: `line` is only called, on this thread, when the
    /// page may still write to its console in this second.
    pub fn line(&self, view: ViewId, line: impl FnOnce() -> Option<ConsoleLine>) {
        match &self.0 {
            Reports::Pages(queue) => queue.line(view, line),
            Reports::Apps(queue) => queue.line(view, line),
        }
    }

    /// The same for a title or a link.
    pub fn said(&self, view: ViewId, event: impl FnOnce() -> ViewEvent) {
        match &self.0 {
            Reports::Pages(queue) => queue.said(view, event),
            Reports::Apps(queue) => queue.said(view, event),
        }
    }
}

/// The way for the host connections to report, from any thread.
#[derive(Clone)]
pub struct HostReports(Queue<Message>);

impl HostReports {
    /// `session` is the number of the connection that said it. A later connection has a higher one.
    pub fn send(&self, host: &HostId, session: u64, said: FromHost) {
        self.0.send(Message::Host(host.clone(), session, said));
    }
}

/// The service's queue, made before what it needs, since the hosts report to it and it asks them.
pub struct PagesQueue(Queue<Message>);

impl Default for PagesQueue {
    fn default() -> Self {
        PagesQueue(Queue::new())
    }
}

impl PagesQueue {
    pub fn hosts(&self) -> HostReports {
        HostReports(self.0.clone())
    }

    pub fn engine(&self) -> EngineReports {
        EngineReports(Reports::Pages(self.0.clone()))
    }

    /// Hears what a view says, as the service does for each it opens. For tests.
    #[cfg(any(test, target_os = "linux"))]
    pub fn admit(&self, view: ViewId) {
        self.0.admit(view);
    }

    /// What the engine reported next, if anything. For tests.
    #[cfg(any(test, target_os = "linux"))]
    pub fn reported(&self) -> Option<EngineEvent> {
        match self.0.next(Some(Instant::now()))? {
            Message::Engine(event) => Some(event),
            _ => None,
        }
    }
}

pub struct PagesService {
    queue: Queue<Message>,
    thread: Mutex<Option<JoinHandle<()>>>,
}

impl PagesService {
    pub fn start(
        queue: PagesQueue,
        dirs: &PagesDirs,
        link: Box<dyn Link>,
        sink: Box<dyn PageSink>,
        engine: Box<dyn Engine>,
    ) -> PagesService {
        let PagesQueue(queue) = queue;
        // The files belong to the Combine that has the pages, as their data does.
        let cache = match engine.refuses() {
            Some(_) => FileCache::none(),
            None => FileCache::new(&dirs.cache),
        };
        let worker = Worker {
            queue: queue.clone(),
            fetches: Fetches::default(),
            cache,
            stores: dirs.stores.as_deref().map(Stores::load),
            scheme: PageScheme::default(),
            link,
            sink,
            engine,
            app_loaded: false,
            sessions: BTreeMap::new(),
            known: BTreeMap::new(),
            tiles: BTreeMap::new(),
            next_view: 0,
            deciding: BTreeMap::new(),
            asks: BTreeMap::new(),
            results: Results::default(),
            lent: None,
            lends: Vec::new(),
            selections: Selections::default(),
            deleting: BTreeSet::new(),
            delete_round: BTreeSet::new(),
            delete_tries: 0,
            delete_at: None,
        };
        let thread = thread::Builder::new()
            .name("web pages".to_owned())
            .spawn(move || worker.run())
            .map_err(|error| eprintln!("web pages don't work: {error}"))
            .ok();
        PagesService {
            queue,
            thread: Mutex::new(thread),
        }
    }

    fn send(&self, message: Message) {
        self.queue.send(message);
    }

    /// Opens a page in a tile. An open page goes over to the tile that asks last, as it is.
    pub fn open(&self, page: PageRef, opened: u32, place: Place, visible: bool) {
        self.send(Message::Open {
            page,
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

    /// Loads the page's newest version in a new view.
    pub fn reload(&self, page: PageRef, opened: u32) {
        self.send(Message::Reload(page, opened));
    }

    /// Ends a page. Its data stays.
    pub fn drop_page(&self, page: PageRef, opened: u32) {
        self.send(Message::Drop(page, opened));
    }

    /// Empties a page's data, or says why it is still there, or that this isn't known yet. An
    /// open page starts again without it. Waits for the service, so not for the main thread.
    pub fn clear(&self, page: PageRef) -> Result<(), String> {
        let (answer, answered) = mpsc::channel();
        let turn = Turn::default();
        self.send(Message::Clear(page, turn.clone(), answer));
        answered.recv_timeout(CLEAR_WAIT).unwrap_or_else(|error| {
            Err(match error {
                RecvTimeoutError::Timeout if turn.give_up() => {
                    "Combine is busy, so the data wasn't cleared"
                }
                RecvTimeoutError::Timeout => {
                    "Combine is taking long, so it isn't known yet whether the data was cleared"
                }
                RecvTimeoutError::Disconnected => {
                    "Combine is about to quit, or its web pages don't work"
                }
            }
            .to_owned())
        })
    }

    /// Gives a page the keyboard, as the user asked.
    pub fn focus(&self, page: PageRef, opened: u32) {
        self.send(Message::Focus(page, opened));
    }

    /// Gives Combine's own page the keyboard, for something the user asked for there.
    pub fn focus_app(&self) {
        self.send(Message::FocusApp);
    }

    /// The same, but only if the page has it, still in this view.
    pub fn unfocus(&self, page: PageRef, opened: u32, view: ViewId) {
        self.send(Message::Unfocus(page, opened, view));
    }

    /// The appearance of the test copies opened from now on.
    pub fn set_scheme(&self, scheme: PageScheme) {
        self.send(Message::Scheme(scheme));
    }

    /// The way for agents' steps.
    pub fn handle(&self) -> PagesHandle {
        let queue = self.queue.clone();
        PagesHandle::new(move |need| queue.send(Message::Agent(need)))
    }

    /// Takes a picture of a page. None comes when it has no view, and nothing when its view ends.
    pub fn picture(&self, page: PageRef, opened: u32, taken: PictureTaken) {
        self.send(Message::Picture(page, opened, taken));
    }

    /// Shows an agent's test copy itself at a place of Combine's page, as [`Engine::show_live`].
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

    /// Shows no test copy any more, whoever has it.
    pub fn hide_live(&self, turn: u64, in_sight: InSight) {
        self.send(Message::HideLive(turn, in_sight));
    }

    /// Tells the host what the user decided about a page. A `Decided` event answers it.
    pub fn decide(&self, page: PageRef, opened: u32, decision: Decision) {
        self.send(Message::Decide(page, opened, decision));
    }

    /// How Combine looks from now on, which the pages are told.
    pub fn theme(&self, theme: sdk::Theme) {
        self.send(Message::Theme(theme));
    }

    /// The window watches no space of this host any more, until a watch is answered that is the
    /// request `next` or a later one.
    pub fn unwatched(&self, host: HostId, next: RequestId) {
        self.send(Message::Unwatched(host, next));
    }

    /// What is selected in a space now, as JSON by key. The window counts `number` up, since a later
    /// call of it may be the first to arrive.
    pub fn selection(
        &self,
        host: HostId,
        space: String,
        values: BTreeMap<String, String>,
        number: u64,
    ) {
        self.send(Message::Selection(host, space, values, number));
    }

    /// The window watches another space from now on, or the same one anew. It counts these up.
    pub fn watch(&self, number: u64) {
        self.queue.set_watch(number);
    }

    /// Hands a service of test copies what the page it opens next has where the user has it.
    pub(super) fn borrow(&self, page: PageRef, loan: Loan) {
        self.send(Message::Loan(page, loan));
    }

    /// Answers a [`PageState::Select`] or a [`PageState::Ask`].
    pub fn acted(
        &self,
        page: PageRef,
        opened: u32,
        view: ViewId,
        call: u64,
        done: Result<(), Undone>,
    ) {
        self.send(Message::Acted {
            page,
            opened,
            view,
            call,
            done,
        });
    }

    /// Combine's own page loaded. Called for each load, before that page's tiles open anything.
    pub fn app_loaded(&self) {
        // Its numbers are higher, unless the clock was set back.
        self.queue.forget_watch();
        self.send(Message::AppLoaded);
    }

    /// Ends every page, and returns once nothing is written to disk any more.
    pub fn stop(&self) {
        self.send(Message::Stop);
        let mut thread = self.thread.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(thread) = thread.take() {
            let _ = thread.join();
        }
    }
}

impl Drop for PagesService {
    fn drop(&mut self) {
        self.stop();
    }
}

/// What a host last said of a page.
#[derive(Debug, Default)]
struct Known {
    version: Option<String>,
    allowed: bool,
    key: Option<String>,
    /// Of a plugin's page only: which approved install it is.
    edition: Option<String>,
    /// The keys of the selection that a plugin's page may set, and those it is told of.
    selects: Vec<String>,
    follows: Vec<String>,
    /// The sites it may reach. None until the host names those of the version.
    hosts: Option<PageHosts>,
    /// The files on the host aren't the version now, so asking for it is of no use.
    problem: bool,
    /// The host can't say just now whether a plugin's page may run. Nothing of it opens, and what is
    /// open stays, for as long as that lasts.
    unsettled: bool,
    /// It is a plugin's page with a site, which none may have.
    refused: bool,
    /// Said over the connection there is now. What a host said before it was away says nothing
    /// about what holds since.
    fresh: bool,
}

impl Known {
    /// Whether another page than that of `record` is at the panel. Another edition of a plugin's
    /// page is one too, also with the same files.
    fn is_other(&self, record: &Record) -> bool {
        self.key
            .as_ref()
            .is_some_and(|key| *key != record.key || self.edition != record.edition)
    }

    /// Whether the host's last word lets `shown` run: that very version, or one that may reach
    /// all that `shown` may. None when its last word doesn't tell.
    fn allows(&self, shown: &Whole) -> Option<bool> {
        // The sites are always of the connection there is now.
        let fewer = |hosts: &PageHosts| !hosts.covers(&shown.hosts);
        if self.hosts.as_ref().is_some_and(fewer) {
            return Some(false);
        }
        if !self.fresh {
            return None;
        }
        if !self.allowed {
            return Some(false);
        }
        match &self.hosts {
            Some(_) => Some(true),
            None if self.version.as_ref() == Some(&shown.version) => Some(true),
            None => None,
        }
    }
}

/// The connection to a host: its number, and whether it is still there.
#[derive(Clone, Copy)]
struct Session {
    number: u64,
    live: bool,
}

struct Tile {
    opened: u32,
    place: Place,
    visible: bool,
    view: Option<View>,
    /// A version, whole, that waits for a reload: a newer one, or a crashed view's.
    ready: Option<Whole>,
    /// The tile was told that a newer version waits.
    offered: bool,
    /// The page has the keyboard, and when the user last used it.
    keyboard: bool,
    used: Option<Instant>,
    /// When a view was last made, and when it is to be looked again at whether the version that
    /// waits may load by itself.
    made: Option<Instant>,
    renew_at: Option<Instant>,
    /// The engine was asked to end the view for the version that waits.
    leaving: Option<Leaving>,
    /// The version that failed. It isn't tried again until something changes or the user asks.
    gave_up: Option<String>,
    /// The host didn't know the version asked for. It isn't asked again before it says more.
    waits: bool,
    /// When what is shown ends, unless its host lets it run on before that. None while the host
    /// is away or has just said so.
    unsure: Option<Instant>,
    /// The state last told, so that it is told again to another tile and not twice to one.
    state: Option<PageState>,
    /// The tile was told that nobody can say whether what it shows may run.
    unsettled: bool,
    title: Option<String>,
    console: Console,
    /// Who uses the page, and the name to say so with when it is the one the user has open.
    held: Option<(Arc<Hold>, Option<String>)>,
    /// When the user last clicked or typed in it.
    user_in: Option<Instant>,
    /// The page a test copy is of.
    copy_of: Option<Record>,
}

enum Leaving {
    /// If the user doesn't use it, and it is still due.
    Rested(Rested),
    /// As the user asked, and without its answer after this.
    Until(Instant),
}

struct View {
    id: ViewId,
    whole: Whole,
    /// The newest document in it that is known.
    document: u64,
    /// The number of the gesture that ran the loader last.
    refreshed: u64,
    /// And of the one that a request used up, for everything.
    spent: u64,
}

/// One version of a page, ready to be shown.
#[derive(Clone)]
struct Whole {
    version: String,
    key: PageKey,
    /// The page as its host knows it.
    record: Record,
    hosts: PageHosts,
    files: PageFolder,
}

struct Worker {
    queue: Queue<Message>,
    fetches: Fetches,
    cache: FileCache,
    /// None for test copies.
    stores: Option<Stores>,
    scheme: PageScheme,
    link: Box<dyn Link>,
    sink: Box<dyn PageSink>,
    engine: Box<dyn Engine>,
    app_loaded: bool,
    /// The last connection to each host.
    sessions: BTreeMap<HostId, Session>,
    known: BTreeMap<PageRef, Known>,
    tiles: BTreeMap<PageRef, Tile>,
    next_view: u64,
    /// The decisions sent and not answered.
    deciding: BTreeMap<(HostId, u64), (PageRef, u32)>,
    /// What pages load and save on each host.
    asks: BTreeMap<HostId, HostAsks>,
    /// What the panels of plugins' pages loaded. A test copy has what it was lent.
    results: Results,
    lent: Option<News>,
    selections: Selections,
    /// The copies that wait for what a page of this service has, and until when.
    lends: Vec<(PageRef, Record, Instant, LoanTaken)>,
    /// The stores the engine was asked to delete and hasn't answered for.
    deleting: BTreeSet<StoreId>,
    /// The stores of the present round of tries, and how many were made.
    delete_round: BTreeSet<StoreId>,
    delete_tries: usize,
    delete_at: Option<Instant>,
}

impl Tile {
    fn left_at(&self) -> Option<Instant> {
        match self.leaving {
            Some(Leaving::Until(at)) => Some(at),
            _ => None,
        }
    }
}

impl Worker {
    fn run(mut self) {
        self.cache.trim();
        loop {
            let unsure = self.tiles.values().filter_map(|tile| tile.unsure).min();
            // However much waits, nothing runs on unconfirmed.
            let now = Instant::now();
            if unsure.is_some_and(|until| until <= now) {
                self.end_unsure(now);
                continue;
            }
            let renew = self.tiles.values().filter_map(|tile| tile.renew_at).min();
            if renew.is_some_and(|at| at <= now) {
                self.renew_due(now);
                continue;
            }
            let left = self.tiles.values().filter_map(Tile::left_at).min();
            if left.is_some_and(|at| at <= now) {
                self.end_leaving(now);
                continue;
            }
            let asks = self.asks.values().filter_map(HostAsks::due).min();
            if asks.is_some_and(|at| at <= now) {
                let hosts: Vec<HostId> = self.asks.keys().cloned().collect();
                for host in &hosts {
                    self.pump_asks(host);
                }
                continue;
            }
            self.lend(now);
            let lends = self.lends.iter().map(|(_, _, until, _)| *until).min();
            let timers = [unsure, renew, left, asks, lends, self.delete_at];
            let until = timers.into_iter().flatten().min();
            match self.queue.next(until) {
                Some(Message::Stop) => break,
                Some(message) => self.take(message),
                None => {
                    let now = Instant::now();
                    if self.delete_at.is_some_and(|at| at <= now) {
                        self.delete_stores();
                    }
                    self.end_unsure(now);
                }
            }
        }
        for tile in self.tiles.values() {
            if let Some(view) = &tile.view {
                self.engine.close(view.id);
            }
        }
    }

    fn take(&mut self, message: Message) {
        match message {
            Message::Open {
                page,
                opened,
                place,
                visible,
            } => self.open(&page, opened, place, visible),
            Message::Place(page, opened, place) => {
                if let Some(tile) = self.tile(&page, opened).filter(|_| place.is_sound()) {
                    tile.place = place;
                    if let Some(id) = tile.view.as_ref().map(|view| view.id) {
                        self.engine.place(id, place);
                    }
                }
            }
            Message::Show(page, opened, visible) => {
                if let Some(tile) = self.tile(&page, opened) {
                    tile.visible = visible;
                    if let (false, Some((hold, Some(_)))) = (visible, &tile.held) {
                        hold.end(HoldEnd::NotShown);
                    }
                    if let Some(id) = tile.view.as_ref().map(|view| view.id) {
                        self.engine.show(id, visible);
                    }
                    self.renew(&page);
                }
            }
            Message::Theme(theme) => self.engine.theme(theme),
            Message::Loan(page, loan) => self.borrow(&page, loan),
            Message::Selection(host, space, values, number) => {
                self.selections
                    .set(host.clone(), space.clone(), values, number);
                for page in self.tiles_of(&host) {
                    if page.space == space {
                        self.tell_selection(&page);
                    }
                }
            }
            Message::Acted {
                page,
                opened,
                view,
                call,
                done,
            } => {
                let shown = self.tile(&page, opened).and_then(|tile| tile.view.as_ref());
                if shown.is_some_and(|shown| shown.id == view) {
                    // The window said what is selected before this. The page hears it with the
                    // answer too, whether it asks for the next word just now or not.
                    self.tell_selection(&page);
                    let now = self
                        .selections
                        .told(&page)
                        .map(|(_, text)| text.to_string());
                    let answer = done.map(|()| now).map_err(Refusal::from);
                    self.engine.answer(view, call, answer);
                }
            }
            Message::Reload(page, opened) => {
                if let Some(tile) = self.tile(&page, opened) {
                    tile.gave_up = None;
                    tile.waits = false;
                    self.leave(&page, true);
                }
            }
            Message::Drop(page, opened) => {
                if self.tile(&page, opened).is_some() {
                    self.end(&page);
                }
            }
            Message::Focus(page, opened) => {
                let view = self.tile(&page, opened).and_then(|tile| tile.view.as_ref());
                if let Some(id) = view.map(|view| view.id) {
                    self.engine.focus(Some(id));
                }
            }
            Message::FocusApp => self.engine.focus(None),
            Message::Unfocus(page, opened, id) => {
                let view = self.tile(&page, opened).and_then(|tile| tile.view.as_ref());
                if view.is_some_and(|view| view.id == id) {
                    self.engine.unfocus(id);
                }
            }
            Message::Scheme(scheme) => self.scheme = scheme,
            Message::Picture(page, opened, taken) => {
                let view = self.tile(&page, opened).and_then(|tile| tile.view.as_ref());
                match view.map(|view| view.id) {
                    Some(id) => {
                        self.hear(id);
                        self.engine.picture(id, taken);
                    }
                    None => taken(None),
                }
            }
            Message::HideLive(turn, in_sight) => self.engine.hide_live(turn, in_sight),
            Message::ShowLive(page, opened, place, turn, in_sight) => {
                let view = self.tile(&page, opened).and_then(|tile| tile.view.as_ref());
                match view.map(|view| view.id) {
                    Some(id) => self.engine.show_live(id, place, turn, in_sight),
                    None => self.engine.hide_live(turn, in_sight),
                }
            }
            Message::Agent(need) => match ask_engine(&*self.engine, need) {
                Some(Need::Use(wish)) => self.use_page(wish),
                Some(Need::Lend(page, record, taken)) => {
                    self.results.lend(&page);
                    let until = Instant::now() + LEND_WITHIN;
                    self.lends.push((page, record, until, taken));
                }
                Some(Need::Unuse(page, hold)) => self.unuse(&page, &hold),
                Some(Need::Lines(page, view, said, answer)) => {
                    self.hear(view);
                    let _ = answer.send(self.lines(&page, view, said));
                }
                Some(Need::Go(_, _, _, answer)) => {
                    let _ = answer.send(Err("this page has no other paths".to_owned()));
                }
                _ => {}
            },
            Message::Decide(page, opened, decision) => {
                // Only a page in sight can be approved. One that isn't open can be revoked too, and
                // isn't opened for it.
                let revoked = decision == Decision::Revoke && !self.tiles.contains_key(&page);
                if revoked || self.tile(&page, opened).is_some() {
                    self.decide(page, opened, &decision);
                }
            }
            Message::Clear(page, turn, answer) => {
                // Whoever asked may have been told already that it wasn't done.
                if turn.begin() {
                    let _ = answer.send(self.clear(&page));
                }
            }
            Message::AppLoaded => {
                let pages: Vec<PageRef> = self.tiles.keys().cloned().collect();
                for page in &pages {
                    self.end(page);
                }
                // Combine's page counts its openings anew.
                self.deciding.clear();
                self.selections.clear();
                self.app_loaded = true;
                self.delete_soon();
            }
            Message::Unwatched(host, next) => self.results.unwatched(&host, next),
            Message::Host(host, session, said) => self.host_said(&host, session, said),
            Message::Engine(EngineEvent::View(id, event)) => self.view_said(id, event),
            Message::Engine(EngineEvent::Deleted(store, gone)) => self.deleted(store, gone),
            // Of app URLs, which have a service of their own.
            Message::Engine(EngineEvent::App(..) | EngineEvent::Closed(_)) => {}
            Message::Stop => {}
        }
    }

    /// Hands out what the pages have that copies wait for. An open page fetches its result itself;
    /// one that isn't has it fetched here.
    fn lend(&mut self, now: Instant) {
        for (page, record, until, taken) in std::mem::take(&mut self.lends) {
            self.pull(&page);
            let known = self.known.get(&page);
            let known = known.filter(|known| known.fresh && !known.is_other(&record));
            let late = until <= now;
            let data = known.and_then(|_| self.results.loan(&page, &record, late));
            let loan = match (known, data) {
                (Some(known), Some(data)) => Loan {
                    selects: known.selects.clone(),
                    follows: known.follows.clone(),
                    data,
                    selected: self.selections.of(&page, &known.follows),
                },
                _ if late => Loan::default(),
                _ => {
                    self.lends.push((page, record, until, taken));
                    continue;
                }
            };
            self.results.lent(&page);
            taken(loan);
        }
    }

    /// A test copy gets what its page has. From here on it has its own.
    fn borrow(&mut self, page: &PageRef, loan: Loan) {
        let known = self.known.entry(page.clone()).or_default();
        (known.selects, known.follows) = (loan.selects, loan.follows);
        self.lent = loan.data.news;
        self.selections.clear();
        if let Some(selected) = loan.selected {
            let (host, space) = (page.host.clone(), page.space.clone());
            self.selections.set(host, space, selected, 1);
        }
    }

    /// The tile of `page`, when `opened` still is its number.
    fn tile(&mut self, page: &PageRef, opened: u32) -> Option<&mut Tile> {
        self.tiles
            .get_mut(page)
            .filter(|tile| tile.opened == opened)
    }

    fn tell(&self, page: &PageRef, event: PageState) {
        if let Some(tile) = self.tiles.get(page) {
            self.tell_as(page, tile.opened, event);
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

    /// Tells the tile's state, unless it is what the tile was told last.
    fn state(&mut self, page: &PageRef, state: PageState) {
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        if tile.state.as_ref() != Some(&state) {
            tile.state = Some(state.clone());
            self.tell(page, state);
        }
    }

    fn open(&mut self, page: &PageRef, opened: u32, place: Place, visible: bool) {
        let place = if place.is_sound() {
            place
        } else {
            Place::default()
        };
        if let Some(tile) = self.tiles.get_mut(page) {
            (tile.opened, tile.place, tile.visible) = (opened, place, visible);
            if let Some(view) = &tile.view {
                self.engine.place(view.id, place);
                self.engine.show(view.id, visible);
            }
            let mut told: Vec<PageState> = tile.state.clone().into_iter().collect();
            if tile.unsettled {
                told.push(PageState::Unsettled { unsettled: true });
            }
            told.extend(tile.title.clone().map(|title| PageState::Title { title }));
            let ready = tile.ready.as_ref().filter(|_| tile.view.is_some());
            if let Some(ready) = ready.filter(|_| tile.offered) {
                told.push(PageState::Newer {
                    version: ready.version.clone(),
                });
            }
            let lines = tile.console.lines().cloned();
            told.extend(lines.map(|line| PageState::Console { line }));
            if let Some((_, Some(agent))) = &tile.held {
                let agent = Some(agent.clone());
                told.push(PageState::Driven { agent });
            }
            for state in told {
                self.tell(page, state);
            }
            self.renew(page);
            return;
        }
        self.tiles.insert(
            page.clone(),
            Tile {
                opened,
                place,
                visible,
                view: None,
                ready: None,
                offered: false,
                keyboard: false,
                used: None,
                made: None,
                renew_at: None,
                leaving: None,
                gave_up: None,
                waits: false,
                unsure: None,
                state: None,
                unsettled: false,
                title: None,
                console: Console::default(),
                held: None,
                user_in: None,
                copy_of: None,
            },
        );
        self.results.opened(page);
        self.settle(page);
    }

    /// Lets an agent use the page's view.
    fn use_page(&mut self, wish: Use) {
        let tile = self.tiles.get(&wish.page);
        if let Some(view) = tile.and_then(|tile| tile.view.as_ref()) {
            self.hear(view.id);
        }
        let Use {
            page,
            approved,
            hold,
            shown_for,
            answer,
        } = wish;
        let tile = self.tiles.get_mut(&page);
        let tile = tile.filter(|tile| shown_for.is_none() || tile.visible);
        // One that is about to be loaded anew is as good as gone. An agent's own edit starts that in
        // the page the user has open, and nothing can be done in it before it is there.
        let comes = |tile: &Tile| {
            let loads = matches!(tile.state, Some(PageState::Loading { .. }));
            tile.leaving.is_some() || (loads && shown_for.is_some())
        };
        if tile.as_ref().is_some_and(|tile| comes(tile)) {
            let why = if shown_for.is_some() {
                NoUse::Loading
            } else {
                NoUse::NotShown
            };
            let _ = answer.send(Err(why));
            return;
        }
        let Some((tile, may, view)) = tile.and_then(|tile| {
            let View { id, whole, .. } = tile.view.as_ref()?;
            let may = match &approved {
                Approved::Page { record, hosts } => {
                    whole.record == *record && hosts.covers(&whole.hosts)
                }
                Approved::App(_) => false,
            };
            let (id, version) = (*id, whole.version.clone());
            Some((tile, may, (id, version)))
        }) else {
            let _ = answer.send(Err(NoUse::NotShown));
            return;
        };
        if !may {
            let _ = answer.send(Err(NoUse::NotApproved));
            return;
        }
        let is_theirs = |leave_alone| tile.user_in.is_some_and(|at| at.elapsed() < leave_alone);
        if shown_for.as_ref().is_some_and(|(_, time)| is_theirs(*time)) {
            let _ = answer.send(Err(NoUse::UserTookOver));
            return;
        }
        let alone = shown_for.as_ref().map_or(Duration::ZERO, |(_, time)| *time);
        let shown_for = shown_for.map(|(agent, _)| agent);
        if tile.held.is_some() {
            let _ = answer.send(Err(NoUse::Busy));
            return;
        }
        let (view, version) = view;
        let said = tile.console.left_out() + tile.console.lines().count() as u64;
        tile.held = Some((Arc::clone(&hold), shown_for.clone()));
        let loaded = matches!(tile.state, Some(PageState::Loaded { .. }));
        self.engine.hold(view, Some(hold), alone);
        if let Some(agent) = shown_for {
            let agent = Some(agent);
            self.tell(&page, PageState::Driven { agent });
        }
        let _ = answer.send(Ok(Used {
            view,
            version,
            loaded,
            said,
        }));
    }

    /// Hears at once what a view said so far. An agent's run counts from there, and its report, or
    /// that of a check, has all of it.
    fn hear(&mut self, view: ViewId) {
        for event in self.queue.said_by(view) {
            self.take(event.into());
        }
    }

    fn unuse(&mut self, page: &PageRef, hold: &Arc<Hold>) {
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        let Some((_, shown_for)) = tile.held.take_if(|(held, _)| Arc::ptr_eq(held, hold)) else {
            return;
        };
        // As after the user's own use, a version that waits doesn't load at once: the agent may
        // only be between two calls.
        tile.used = Some(Instant::now());
        if let Some(view) = &tile.view {
            self.engine.hold(view.id, None, Duration::ZERO);
        }
        if shown_for.is_some() {
            self.tell(page, PageState::Driven { agent: None });
        }
        self.renew(page);
    }

    fn lines(&self, page: &PageRef, view: ViewId, said: u64) -> Lines {
        let Some(tile) = self.tiles.get(page) else {
            return Lines::default();
        };
        // A view after it has a console of its own.
        if tile.view.as_ref().is_some_and(|now| now.id != view) {
            return Lines::default();
        }
        Lines::since(said, &tile.console, tile.title.clone())
    }

    /// Ends an agent's use of a page that may not run any more.
    fn not_approved(&self, page: &PageRef) {
        let held = self.tiles.get(page).and_then(|tile| tile.held.as_ref());
        if let Some((hold, _)) = held {
            hold.end(HoldEnd::NotApproved);
        }
    }

    /// Ends the view of a page. No other follows it.
    fn close(&mut self, page: &PageRef) {
        if let Some(view) = self.end_view(page) {
            self.engine.forget(view);
        }
    }

    /// Ends the view of a page, if it has one. The engine still knows how far it was scrolled.
    fn end_view(&mut self, page: &PageRef) -> Option<ViewId> {
        let tile = self.tiles.get_mut(page)?;
        tile.title = None;
        tile.leaving = None;
        (tile.keyboard, tile.used) = (false, None);
        if let Some((hold, _)) = &tile.held {
            hold.end(HoldEnd::PageGone);
        }
        let view = tile.view.take()?.id;
        self.engine.close(view);
        self.queue.dismiss(view);
        Some(view)
    }

    /// Ends the view of a page and everything on its way to it.
    fn blank(&mut self, page: &PageRef) {
        self.fetches.cancel(page);
        self.close(page);
        if let Some(tile) = self.tiles.get_mut(page) {
            tile.ready = None;
            tile.offered = false;
        }
    }

    /// Ends what its host didn't let run on in time.
    fn end_unsure(&mut self, now: Instant) {
        let late = |tile: &Tile| tile.unsure.is_some_and(|until| until <= now);
        let pages: Vec<PageRef> = self
            .tiles
            .iter()
            .filter(|(_, tile)| late(tile))
            .map(|(page, _)| page.clone())
            .collect();
        for page in &pages {
            self.close(page);
            if let Some(tile) = self.tiles.get_mut(page) {
                tile.ready = None;
                tile.unsure = None;
            }
            self.settle(page);
        }
    }

    fn is_live(&self, host: &HostId) -> bool {
        self.sessions.get(host).is_some_and(|session| session.live)
    }

    fn end(&mut self, page: &PageRef) {
        self.blank(page);
        self.tiles.remove(page);
        self.results.closed(page);
        self.selections.closed(page);
    }

    fn fail(&mut self, page: &PageRef, version: String, problem: Problem) {
        self.blank(page);
        if let Some(tile) = self.tiles.get_mut(page) {
            tile.gave_up = Some(version);
        }
        self.state(page, PageState::Failed { problem });
    }

    /// Brings a page in line with what is known of it: the only place that starts or ends a load
    /// for a reason other than the user's, and that decides whether what is shown may stay.
    ///
    /// A version that waits then loads by itself, if it may ([`Worker::renew`]).
    ///
    /// While its host is away it stays as it is. Once the host is there, its last word must let
    /// it run: a word that doesn't ends it at once, and none within [`CONFIRM_WITHIN`] does too.
    fn settle(&mut self, page: &PageRef) {
        self.retire_asks(page);
        self.bring(page);
        self.tell_unsettled(page);
        self.renew(page);
        self.feed(page);
        self.tell_selection(page);
    }

    /// Fetches what a plugin's page is to show, and tells it what is new.
    fn feed(&mut self, page: &PageRef) {
        if self.stores.is_none() {
            return;
        }
        self.pull(page);
        let view = self.tiles.get(page).and_then(|tile| tile.view.as_ref());
        if let Some(view) = view.filter(|view| view.whole.record.edition.is_some()) {
            if let Some(news) = self.results.news(page) {
                self.engine.news(view.id, news);
            }
        }
    }

    fn pull(&mut self, page: &PageRef) {
        if let Some(pull) = self.results.pull(page) {
            // Without a request the end of the session is on its way here.
            if let Some(request) = self.link.result(page, &pull) {
                self.results.asked(page, request);
            }
        }
    }

    /// The keys that a plugin's page follows, once its host named them for that very install.
    fn follows(&self, page: &PageRef, record: &Record) -> &[String] {
        let known = self.known.get(page).filter(|known| !known.is_other(record));
        known.map_or(&[], |known| &known.follows)
    }

    /// Tells a plugin's page what is selected now, if that is new to it.
    fn tell_selection(&mut self, page: &PageRef) {
        let view = self.tiles.get(page).and_then(|tile| tile.view.as_ref());
        let of = |view: &View| (view.id, view.whole.record.clone());
        let Some((id, record)) = view.map(of).filter(|(_, record)| record.edition.is_some()) else {
            return;
        };
        let follows = self.follows(page, &record).to_vec();
        if let Some(now) = self.selections.news(page, &follows) {
            self.engine.selection(id, now);
        }
    }

    /// A page's script wants what depends on the user's input. Its window does it.
    fn acts(
        &mut self,
        page: &PageRef,
        view: ViewId,
        act: Act,
        (document, watch): (u64, u64),
        gesture: Option<Gesture>,
    ) {
        // Another one may be there whose word still waits behind this.
        if self.queue.document_in(view) != Some(document) || !self.is_in(page, document) {
            // Nobody hears it, but the call takes a place until it ends.
            if let Act::Select { call, .. } | Act::Ask { call, .. } = act {
                let gone = Refusal::new("dropped", "The page loaded another document.");
                self.engine.answer(view, call, Err(gone));
            }
            return;
        }
        let by = Asker {
            view: view.0,
            document,
            watch,
        };
        let shown = self.tiles.get(page).and_then(|tile| tile.view.as_ref());
        let spent = shown.map_or(0, |view| view.spent);
        let gesture = gesture.filter(|gesture| gesture.number > spent);
        match act {
            Act::Ask { call, about } => match self.may_ask(page, &about, gesture) {
                Ok(Gesture { number, .. }) => {
                    let tile = self.tiles.get_mut(page);
                    if let Some(shown) = tile.and_then(|tile| tile.view.as_mut()) {
                        shown.spent = number;
                    }
                    let About { label, text } = about.escaped();
                    self.tell(
                        page,
                        PageState::Ask {
                            by,
                            call,
                            label,
                            text,
                        },
                    );
                }
                Err(why) => self.engine.answer(view, call, Err(why)),
            },
            Act::Refresh => {
                let shown = self.tiles.get_mut(page).and_then(|tile| tile.view.as_mut());
                // One for each gesture. After that it is as one the page makes by itself.
                let first = shown.zip(gesture).is_some_and(|(shown, gesture)| {
                    std::mem::replace(&mut shown.refreshed, gesture.number) != gesture.number
                });
                if !first {
                    return self.refresh(page);
                }
                match self.may_act(page) {
                    Ok(_) => self.tell(page, PageState::Refresh { by }),
                    Err(why) => {
                        let line = ConsoleLine::refused(format!("combine.refresh: {}", why.text));
                        self.view_said(view, ViewEvent::Console(line));
                    }
                }
            }
            Act::Select { call, pick } => match self.may_select(page, &pick, gesture) {
                Ok(()) if self.stores.is_none() => self.pick(page, view, call, pick),
                Ok(()) => {
                    let Pick { key, value } = pick;
                    self.tell(
                        page,
                        PageState::Select {
                            by,
                            call,
                            key,
                            value,
                        },
                    );
                }
                Err(why) => self.engine.answer(view, call, Err(why)),
            },
        }
    }

    /// A test copy selects something for itself: nobody else hears of it.
    fn pick(&mut self, page: &PageRef, view: ViewId, call: u64, Pick { key, value }: Pick) {
        let what = cut(value.clone().unwrap_or_else(|| "null".to_owned()), 200);
        let text = format!("Combine: {key} is now {what}, in this copy only. For the user's page the host checks the value, and may refuse it.");
        self.selections.pick(page, key, value);
        self.tell_selection(page);
        let line = ConsoleLine::new(Level::Info, text, None, None);
        self.view_said(view, ViewEvent::Console(line));
        let now = self.selections.told(page).map(|(_, text)| text.to_string());
        self.engine.answer(view, call, Ok(now));
    }

    /// Whether this is the newest document in the page's view. It may be the first word of a new one,
    /// which is passed on.
    fn is_in(&mut self, page: &PageRef, document: u64) -> bool {
        let shown = self.tiles.get_mut(page).and_then(|tile| tile.view.as_mut());
        let Some(shown) = shown.filter(|shown| shown.document <= document) else {
            return false;
        };
        if std::mem::replace(&mut shown.document, document) != document {
            let view = shown.id.0;
            self.tell(page, PageState::Document { view, document });
        }
        true
    }

    /// Whether what a page does may reach further than the page now: its host is there and said that
    /// it may run.
    fn may_act(&self, page: &PageRef) -> Result<&Known, Refusal> {
        if self.stores.is_none() {
            let text = "An agent's copy of the page changes nothing outside.";
            return Err(Refusal::new("copy", text));
        }
        if !self.is_live(&page.host) {
            return Err(Refusal::offline());
        }
        let shown = self.tiles.get(page).and_then(|tile| tile.view.as_ref());
        let settled = |known: &&Known| {
            let same = shown.is_some_and(|view| !known.is_other(&view.whole.record));
            known.fresh && known.allowed && !known.unsettled && same
        };
        self.known.get(page).filter(settled).ok_or_else(|| {
            let text = "The host can't tell just now whether this page may run.";
            Refusal::new("unsettled", text)
        })
    }

    fn may_select(
        &self,
        page: &PageRef,
        pick: &Pick,
        gesture: Option<Gesture>,
    ) -> Result<(), Refusal> {
        if gesture.is_none() {
            let text = "A page selects something only just after the user's click or key in it.";
            return Err(Refusal::new("no_gesture", text));
        }
        let selects = if self.stores.is_none() {
            // It selects for itself, which needs no host.
            self.known.get(page).map_or(&[][..], |known| &known.selects)
        } else {
            &self.may_act(page)?.selects
        };
        if !selects.contains(&pick.key) {
            let text = "The plugin doesn't name this key under \"selects\".";
            return Err(Refusal::new("not_declared", text));
        }
        let size = pick.value.as_ref().map_or(0, String::len);
        if size > SELECTION_MAX {
            let text = format!("A selection holds at most {SELECTION_MAX} bytes of JSON.");
            return Err(Refusal::new("too_large", text));
        }
        Ok(())
    }

    /// Whether a page may fill the user's request box, and by which gesture, which that uses up.
    fn may_ask(
        &self,
        page: &PageRef,
        about: &About,
        gesture: Option<Gesture>,
    ) -> Result<Gesture, Refusal> {
        let gesture = gesture.ok_or_else(|| {
            let text = "A page fills the request box only just after the user's click or key in it, once for each.";
            Refusal::new("no_gesture", text)
        })?;
        if let Some(why) = about.escaped().problem() {
            return Err(why);
        }
        if self.stores.is_none() {
            let label = &about.label;
            let text = format!("No box opens in an agent's copy. It would ask about {label:?}.");
            return Err(Refusal::new("copy", text));
        }
        self.may_act(page)?;
        // The user went on to something else, which keeps the keyboard.
        if !self.tiles.get(page).is_some_and(|tile| tile.keyboard) {
            let text = "The keyboard is somewhere else by now.";
            return Err(Refusal::new("busy", text));
        }
        Ok(gesture)
    }

    /// The script of a plugin's page wants newer data, by itself.
    fn refresh(&mut self, page: &PageRef) {
        if let Some(refresh) = self.results.refresh(page) {
            if let Some(request) = self.link.refresh(page, &refresh) {
                self.results.refreshing(page, request);
            }
        }
    }

    /// Drops what a page that may not run, or that another one replaced, still wants of its host: a
    /// save that waits must not go once the page may run again. A page without a tile has some too.
    fn retire_asks(&mut self, page: &PageRef) {
        let Some(known) = self.known.get(page) else {
            return;
        };
        let denied = known.fresh && !known.allowed;
        let ended = |of: &PageRef, by: &Record| of == page && (denied || known.is_other(by));
        let asks = self.asks.get_mut(&page.host);
        if asks.is_some_and(|asks| asks.retire(ended)) {
            self.pump_asks(&page.host);
        }
    }

    /// Tells the tile when what it shows begins or ceases to be a page nobody can tell of.
    fn tell_unsettled(&mut self, page: &PageRef) {
        let known = self.known.get(page).is_some_and(|known| known.unsettled);
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        self.results.unsettled(page, known);
        let unsettled = known && tile.view.is_some();
        if tile.unsettled != unsettled {
            tile.unsettled = unsettled;
            self.tell(page, PageState::Unsettled { unsettled });
        }
    }

    fn bring(&mut self, page: &PageRef) {
        if !self.tiles.contains_key(page) {
            return;
        }
        if let Err(why) = self.engine.supported() {
            let problem = Problem::NotSupported { why };
            self.state(page, PageState::Failed { problem });
            return;
        }
        let live = self.is_live(&page.host);
        let nothing = Known::default();
        let known = self.known.get(page).unwrap_or(&nothing);
        if known.refused {
            self.not_approved(page);
            self.blank(page);
            let text = PLUGIN_SITES.to_owned();
            let problem = Problem::Page { text };
            self.state(page, PageState::Failed { problem });
            return;
        }
        if known.fresh && !known.allowed {
            self.not_approved(page);
            self.blank(page);
            self.state(page, PageState::NotAllowed);
            return;
        }
        // A test copy is of the page that was asked for. When that goes, or may not run on, no other
        // takes its place: its agent would take what it sees for the page it checked.
        if self.stores.is_none() {
            let Some(tile) = self.tiles.get_mut(page) else {
                return;
            };
            if tile.copy_of.is_none() {
                tile.copy_of = known.key.clone().map(|key| Record {
                    key,
                    edition: known.edition.clone(),
                });
            }
            let view = tile.view.as_ref();
            let over = view.is_some_and(|view| known.allows(&view.whole) == Some(false));
            if over || tile.copy_of.as_ref().is_some_and(|of| known.is_other(of)) {
                self.not_approved(page);
                self.blank(page);
                self.state(page, PageState::NotAllowed);
                return;
            }
        }
        let (version, named) = (known.version.clone(), known.key.is_some());
        let (fresh, problem) = (known.fresh, known.problem);
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        let is_other = |whole: &Whole| known.is_other(&whole.record);
        let no_more = |whole: &Whole| known.allows(whole) == Some(false);
        if tile.ready.as_ref().is_some_and(|ready| {
            is_other(ready) || no_more(ready) || version.as_ref() != Some(&ready.version)
        }) {
            tile.ready = None;
            // What is on disk again is what is shown.
            let shown = tile.view.as_ref().map(|view| &view.whole.version);
            if tile.offered && shown == version.as_ref() {
                tile.offered = false;
                self.tell(page, PageState::NotNewer);
            }
        }
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        if let Some(view) = &tile.view {
            // Another key is another folder at its place: another page, with other data. Another
            // edition is another install of a plugin, whose page starts anew.
            if is_other(&view.whole) || no_more(&view.whole) {
                self.not_approved(page);
                self.close(page);
            }
        }
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        let known = self.known.get(page).unwrap_or(&nothing);
        let in_doubt = live && !known.unsettled;
        let doubt = |view: &View| in_doubt && known.allows(&view.whole).is_none();
        if tile.view.as_ref().is_some_and(doubt) {
            tile.unsure
                .get_or_insert_with(|| Instant::now() + CONFIRM_WITHIN);
        } else {
            tile.unsure = None;
        }
        let shows = tile.view.is_some();
        let Some(version) = version.filter(|_| named) else {
            if !shows {
                self.state(page, PageState::Waiting);
            }
            return;
        };
        let shown = tile.view.as_ref().map(|view| view.whole.version.as_str());
        let ready = tile.ready.as_ref().map(|whole| whole.version.as_str());
        let has = shown == Some(&version) || ready == Some(&version);
        // A crashed page is asked about when it is to start again.
        if has && (fresh || !live || !shows) {
            self.fetches.cancel(page);
            return;
        }
        let gave_up = !has && tile.gave_up.as_ref() == Some(&version);
        if gave_up && !tile.waits {
            if !shows && !matches!(tile.state, Some(PageState::Failed { .. })) {
                self.state(page, PageState::Waiting);
            }
            return;
        }
        if tile.waits || !live || known.unsettled || (fresh && problem) {
            if !shows {
                self.state(page, PageState::Waiting);
            }
            return;
        }
        // What is there already is asked for too, when the host was away: the answer says whether
        // it may still run.
        if self.fetches.version(page) != Some(&version) {
            let plugin = known.edition.is_some();
            self.fetches.start(page, &version, plugin);
        }
        if !shows {
            let hosts = known.hosts.as_ref().map(PageHosts::to_list);
            self.state(
                page,
                PageState::Loading {
                    version,
                    hosts,
                    view: None,
                },
            );
        }
        self.ask(&page.host);
    }

    /// Sends the host what may be sent to it now.
    fn ask(&mut self, host: &HostId) {
        while let Some(ask) = self.fetches.next(host) {
            let Some(request) = self.link.ask(&ask) else {
                // The end of the session is on its way here, and ends these loads.
                return;
            };
            self.fetches.sent(&ask, request);
        }
    }

    fn host_said(&mut self, host: &HostId, number: u64, said: FromHost) {
        let last = self.sessions.get(host).copied();
        if last.is_none_or(|last| last.number < number) {
            // Whatever it says first, it is there.
            self.connected(host, number);
        } else if last.is_none_or(|last| last.number != number || !last.live) {
            // A connection that was replaced, or that ended.
            return;
        }
        if let FromHost::Decided(request) | FromHost::Error { request, .. } = &said {
            if let Some((page, opened)) = self.deciding.remove(&(host.clone(), request.0)) {
                let problem = match said {
                    FromHost::Error { message, .. } => Some(message),
                    _ => None,
                };
                self.decided(&page, opened, problem);
                return;
            }
        }
        if let FromHost::Decided(request)
        | FromHost::Data(PageData { request, .. })
        | FromHost::Error { request, .. } = &said
        {
            let asks = self.asks.get_mut(host);
            if let Some(callers) = asks.and_then(|asks| asks.answered(*request)) {
                self.answer(callers, &page_answer(said));
                self.pump_asks(host);
                return;
            }
        }
        let page = match &said {
            FromHost::Result(result) => self.results.answered(host, result),
            FromHost::Decided(request) => self.results.refreshed(host, *request),
            FromHost::Error {
                request, message, ..
            } => self.results.refused(host, *request, message),
            _ => None,
        };
        if let Some(page) = page {
            self.feed(&page);
            return;
        }
        let fetched = match said {
            FromHost::Decided(_) | FromHost::Result(_) => return,
            FromHost::Arrived(request) => {
                if let Some(asks) = self.asks.get_mut(host) {
                    asks.arrived(request);
                }
                self.pump_asks(host);
                return;
            }
            FromHost::Connected => return,
            FromHost::Disconnected => {
                self.disconnected(host);
                return;
            }
            FromHost::Panels(list) => {
                self.results.listed(host, number, &list);
                self.listed(host, list);
                return;
            }
            FromHost::Changed(change) => {
                self.changed(host, change);
                return;
            }
            FromHost::Files(files) => self.fetches.listed(host, files, &self.cache),
            FromHost::Problem(problem) => self.fetches.problem(host, problem),
            FromHost::Data(data) => self.fetches.data(host, data, &self.cache),
            FromHost::Error {
                request,
                code,
                message,
            } => self.fetches.error(host, request, code, &message),
        };
        if let Some(fetched) = fetched {
            self.fetched(fetched);
        }
        self.ask(host);
    }

    fn decide(&mut self, page: PageRef, opened: u32, decision: &Decision) {
        // What came of an earlier one isn't told any more: the tile waits for this one.
        self.deciding
            .retain(|_, (of, by)| *of != page || *by != opened);
        match self.link.decide(&page, decision) {
            Some(request) => {
                let key = (page.host.clone(), request.0);
                self.deciding.insert(key, (page, opened));
            }
            None => self.decided(&page, opened, Some("The host isn't connected.".to_owned())),
        }
    }

    fn decided(&self, page: &PageRef, opened: u32, problem: Option<String>) {
        // Told to the opening that asked, also when that has no page any more. A later one may wait
        // for an answer of its own.
        self.tell_as(page, opened, PageState::Decided { problem });
    }

    fn tiles_of(&self, host: &HostId) -> Vec<PageRef> {
        let of = |page: &&PageRef| page.host == *host;
        self.tiles.keys().filter(of).cloned().collect()
    }

    fn connected(&mut self, host: &HostId, number: u64) {
        if self.is_live(host) {
            self.disconnected(host);
        }
        let session = Session { number, live: true };
        self.sessions.insert(host.clone(), session);
        for page in self.tiles_of(host) {
            if let Some(tile) = self.tiles.get_mut(&page) {
                tile.gave_up = None;
                tile.waits = false;
            }
            self.settle(&page);
        }
    }

    fn disconnected(&mut self, host: &HostId) {
        let (lost, left) = std::mem::take(&mut self.deciding)
            .into_iter()
            .partition(|((of, _), _)| of == host);
        self.deciding = left;
        for (page, opened) in BTreeMap::<_, (PageRef, u32)>::into_values(lost) {
            let problem = "The connection was lost before the host answered.".to_owned();
            self.decided(&page, opened, Some(problem));
        }
        for (caller, had) in self.asks.remove(host).unwrap_or_default().lost() {
            let why = had.map_or_else(sdk::Refusal::offline, sdk::Refusal::lost);
            self.answer(vec![caller], &Err(why));
        }
        if let Some(session) = self.sessions.get_mut(host) {
            session.live = false;
        }
        for (_, known) in self.known.iter_mut().filter(|(page, _)| page.host == *host) {
            known.fresh = false;
            known.hosts = None;
            known.problem = false;
            known.unsettled = false;
        }
        self.results.disconnected(host);
        for page in self.fetches.disconnected(host) {
            let tile = self.tiles.get(&page);
            if tile.is_some_and(|tile| tile.view.is_none()) {
                self.state(&page, PageState::Waiting);
            }
        }
        for page in self.tiles_of(host) {
            if let Some(tile) = self.tiles.get_mut(&page) {
                tile.unsure = None;
            }
            self.tell_unsettled(&page);
            self.keep_undue(&page);
            self.feed(&page);
        }
    }

    /// Takes what a list says of its space's pages. A page it doesn't name is gone, and its data
    /// goes too. A plugin's panel without a page may still be one: its plugin may not be installed
    /// now, or the host doesn't know its type yet.
    fn listed(&mut self, host: &HostId, list: Panels) {
        let space = list.space;
        let whole = list.error.is_none();
        let mut present: BTreeSet<String> = BTreeSet::new();
        present.extend(list.closed.into_iter().map(|panel| panel.id));
        present.extend(list.skipped.into_iter().map(|panel| panel.panel));
        let mut pages: Vec<PageRef> = Vec::new();
        let mut unread: BTreeSet<PageRef> = BTreeSet::new();
        let mut unsettled: BTreeSet<PageRef> = BTreeSet::new();
        for panel in list.panels {
            // A panel of another kind took the page's place, so the page is gone. One that is
            // closed or couldn't be read may still be it.
            if panel.renderer == Renderer::Web || panel.plugin.is_some() {
                present.insert(panel.id.clone());
            }
            let page = PageRef {
                host: host.clone(),
                space: space.clone(),
                panel: panel.id,
            };
            let Some(summary) = panel.page else {
                let known = self.known.get(&page);
                let was_plugins = known.is_some_and(|known| known.edition.is_some());
                if was_plugins && panel.plugin.is_some() && panel.state == PanelState::Validating {
                    pages.push(page.clone());
                    unsettled.insert(page);
                }
                continue;
            };
            let PageSummary {
                version,
                hosts,
                ask,
                problem,
                key,
                plugin,
                ..
            } = *summary;
            let refused = plugin.is_some() && !hosts.is_empty();
            let (edition, selects, follows) = plugin.map_or_else(Default::default, |plugin| {
                (Some(plugin.edition), plugin.selects, plugin.follows)
            });
            // Sites that can't be read are none.
            let hosts = Some(PageHosts::parse(&hosts).unwrap_or_default());
            pages.push(page.clone());
            if version.is_none() && ask.is_none() && problem.is_none() && key.is_none() {
                // The daemon hasn't looked at the page yet: only the sites are a word on it.
                let known = self.known.entry(page.clone()).or_default();
                (known.hosts, known.refused) = (hosts, refused);
                if edition.is_some() {
                    unsettled.insert(page);
                } else {
                    unread.insert(page);
                }
                continue;
            }
            let known = Known {
                allowed: ask.is_none() && key.is_some() && !refused,
                version,
                key,
                edition,
                selects,
                follows,
                hosts,
                problem: problem.is_some(),
                unsettled: false,
                refused,
                fresh: true,
            };
            let before = self.known.insert(page.clone(), known);
            let now = &self.known[&page];
            if before.is_some_and(|before| before.key != now.key || before.edition != now.edition) {
                // What is on its way is of the page that was there before.
                self.fetches.cancel(&page);
            }
        }
        if whole {
            // Its tile, if one is still open, shows nothing of it any more.
            for (page, known) in &mut self.known {
                if page.host == *host && page.space == space && !pages.contains(page) {
                    *known = Known {
                        fresh: true,
                        ..Known::default()
                    };
                }
            }
            let known = &self.known;
            if let Some(stores) = &mut self.stores {
                stores.forget(host, &space, |page, key| {
                    let record = known.get(page).and_then(|known| known.key.as_ref());
                    match record {
                        Some(record) => PageKey::new(page, record) != *key,
                        None => !present.contains(&page.panel),
                    }
                });
            }
        }
        for page in &unread {
            self.unread(page);
        }
        for page in &unsettled {
            self.unsettled(page);
        }
        for page in self.tiles_of(host) {
            if page.space == space && !unread.contains(&page) && !unsettled.contains(&page) {
                if let Some(tile) = self.tiles.get_mut(&page) {
                    tile.waits = false;
                }
                self.settle(&page);
            }
        }
        // Those without a tile, which can have left a save behind.
        let pages: Vec<PageRef> = self.known.keys().cloned().collect();
        for page in pages {
            if page.host == *host && page.space == space && !self.tiles.contains_key(&page) {
                self.retire_asks(&page);
            }
        }
        // After the views that used them were ended.
        self.known.retain(|page, known| {
            known.version.is_some() || known.key.is_some() || self.tiles.contains_key(page)
        });
        self.delete_soon();
        self.ask(host);
    }

    fn changed(&mut self, host: &HostId, change: PageChanged) {
        let page = PageRef {
            host: host.clone(),
            space: change.space,
            panel: change.panel,
        };
        let known = self.known.entry(page.clone()).or_default();
        if !known.fresh || known.version != change.version {
            known.hosts = None;
        }
        if change.version.is_none() {
            if change.edition.is_some() {
                self.unsettled(&page);
            } else if known.edition.is_some() {
                // The panel is gone, and what its page stored here goes too. A list may never say
                // so: the app may watch another space.
                *known = Known {
                    fresh: true,
                    ..Known::default()
                };
                self.settle(&page);
                self.forget_store(&page);
            } else {
                // The app may have started again since it showed the page, or a list may have named
                // it as closed. An ordinary page that wasn't read yet is told of in the same way.
                let ordinary = known.key.is_some();
                let stores = self.stores.as_ref();
                if !ordinary && stores.is_some_and(|stores| stores.is_plugins(&page)) {
                    self.forget_store(&page);
                }
                self.unread(&page);
            }
            return;
        }
        if known.edition != change.edition {
            // What was wrong with the one before, and its keys: the next list names its own.
            known.refused = false;
            (known.selects, known.follows) = (Vec::new(), Vec::new());
        }
        if known.key != change.key || known.edition != change.edition {
            // Another page is at the panel now: what is on its way isn't of this one.
            self.fetches.cancel(&page);
        }
        known.allowed = change.allowed && change.key.is_some();
        known.key = change.key;
        known.edition = change.edition;
        if let (Some(key), Some(_)) = (&known.key, &known.edition) {
            let (key, edition) = (key.clone(), known.edition.clone());
            self.results.is_of(&page, &Record { key, edition });
        }
        known.unsettled = false;
        known.version = change.version;
        known.problem = change.problem;
        known.fresh = true;
        if let Some(tile) = self.tiles.get_mut(&page) {
            tile.gave_up = None;
            tile.waits = false;
        }
        self.settle(&page);
    }

    /// Deletes what a page that is gone stored in the app.
    fn forget_store(&mut self, page: &PageRef) {
        if let Some(stores) = &mut self.stores {
            stores.forget_page(page);
        }
        self.delete_soon();
    }

    /// The host holds no version of the page, so it says nothing of whether it may run: what was
    /// known counts no more than after a lost connection. The host tells when it has read it.
    fn unread(&mut self, page: &PageRef) {
        if let Some(known) = self.known.get_mut(page) {
            known.fresh = false;
            known.problem = false;
        }
        if let Some(tile) = self.tiles.get_mut(page) {
            tile.gave_up = None;
        }
        self.stale(page);
    }

    /// The host can't say just now whether a plugin's page may run, and tells when it can. Unlike a
    /// page that wasn't read, an open one stays until then, however long that takes.
    fn unsettled(&mut self, page: &PageRef) {
        if let Some(known) = self.known.get_mut(page) {
            known.unsettled = true;
        }
        self.unread(page);
    }

    fn fetched(&mut self, fetched: Fetched) {
        match fetched {
            Fetched::Listed {
                page,
                version,
                record,
                hosts,
            } => {
                let known = self.known.entry(page.clone()).or_default();
                if known.hosts.as_ref().is_some_and(|now| !now.covers(&hosts)) {
                    // Its panel names fewer sites by now, so another version is on its way.
                    self.stale(&page);
                    return;
                }
                known.version = Some(version);
                known.key = Some(record.key);
                known.edition = record.edition;
                known.hosts = Some(hosts);
                known.allowed = true;
                known.problem = false;
                known.unsettled = false;
                known.fresh = true;
                self.settle(&page);
                // All of it may have been in the cache.
                if let Some(whole) = self.fetches.take_whole(&page) {
                    self.fetched(whole);
                }
            }
            Fetched::Whole {
                page,
                version,
                record,
                hosts,
                files,
            } => {
                let Some(known) = self.known.get(&page) else {
                    return;
                };
                let same = known.key.is_some() && !known.is_other(&record);
                let whole = Whole {
                    key: PageKey::new(&page, &record.key),
                    record,
                    version,
                    hosts,
                    files,
                };
                if same && known.allows(&whole) == Some(true) {
                    self.arrived(&page, whole);
                } else {
                    self.stale(&page);
                }
            }
            Fetched::Stale(page) => self.stale(&page),
            Fetched::Unsettled(page) => self.unsettled(&page),
            Fetched::Problem { page, version, key } => {
                if let Some(known) = self.known.get_mut(&page) {
                    // It is asked for in this order: another version, not approved, a problem. So
                    // the page with this key is at this version, and may run. One with another key
                    // may not, though it has the same files.
                    // Of a plugin's page it doesn't say which install it is of.
                    if known.version.as_ref() == Some(&version) && known.edition.is_none() {
                        known.key = Some(key);
                        known.allowed = true;
                        known.problem = true;
                        known.fresh = true;
                    }
                }
                self.stale(&page);
            }
            Fetched::Refused(page) => {
                if let Some(known) = self.known.get_mut(&page) {
                    known.allowed = false;
                    known.unsettled = false;
                    known.fresh = true;
                }
                self.settle(&page);
            }
            Fetched::Failed { page, reason } => {
                let Some(tile) = self.tiles.get_mut(&page) else {
                    return;
                };
                let version = self
                    .known
                    .get(&page)
                    .and_then(|known| known.version.clone())
                    .unwrap_or_default();
                if tile.view.is_some() {
                    eprintln!("a web page's version couldn't be read: {reason}");
                    tile.gave_up = Some(version);
                } else {
                    self.fail(&page, version, Problem::Page { text: reason });
                }
            }
        }
    }

    /// The version asked for can't be had now. The host says by itself when to ask again. It isn't
    /// said that what is shown may run on.
    fn stale(&mut self, page: &PageRef) {
        self.fetches.cancel(page);
        if let Some(tile) = self.tiles.get_mut(page) {
            tile.waits = true;
        }
        self.settle(page);
    }

    fn arrived(&mut self, page: &PageRef, whole: Whole) {
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        match &tile.view {
            None => self.show_whole(page, whole, None),
            Some(view) if view.whole.version == whole.version => self.settle(page),
            Some(_) => {
                tile.ready = Some(whole);
                tile.offered = false;
                self.renew(page);
            }
        }
    }

    /// Loads the version that waits, unless the user would lose something by it: the tile offers it
    /// while they use the page, and it loads once they no longer do. A hidden page is loaded anew
    /// when it is shown. Never a version its host doesn't let run right now, which a click must allow
    /// or which nobody confirms while the host is away, and none while its files are no page.
    fn renew(&mut self, page: &PageRef) {
        self.keep_undue(page);
        let now = Instant::now();
        let live = self.is_live(&page.host);
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        tile.renew_at = None;
        let (Some(_), Some(ready), None) = (&tile.view, &tile.ready, &tile.leaving) else {
            return;
        };
        // A test copy stays the version that was checked: another would undo an agent's steps, and
        // answer for files it didn't check. The page the user has open waits until its agent is
        // done, and says nothing before, since the line that says it moves the page.
        if self.stores.is_none() || tile.held.is_some() {
            return;
        }
        let known = self.known.get(page).filter(|known| known.fresh);
        if known.is_some_and(|known| known.problem) {
            return;
        }
        let may = live && known.and_then(|known| known.allows(ready)) == Some(true);
        // A page that never came to be seen is hidden too, and may never load.
        let starts = matches!(tile.state, Some(PageState::Loading { .. }));
        if may && !tile.visible && !starts {
            return;
        }
        let rests = tile.used.map(|used| used + USED_FOR);
        let used = tile.keyboard || rests.is_some_and(|rests| now < rests);
        if may && !used {
            let next = tile.made.map(|made| made + RENEW_EVERY);
            if let Some(next) = next.filter(|next| now < *next) {
                tile.renew_at = Some(next);
                return;
            }
            self.leave(page, false);
            return;
        }
        if may && !tile.keyboard {
            tile.renew_at = rests;
        }
        if !tile.offered {
            tile.offered = true;
            let version = ready.version.clone();
            self.tell(page, PageState::Newer { version });
        }
    }

    /// Whether the version that waits may load right now.
    fn may_renew(&self, page: &PageRef) -> bool {
        self.may_run(page) && self.known.get(page).is_some_and(|known| !known.problem)
    }

    /// Whether the host lets the version that waits run right now.
    fn may_run(&self, page: &PageRef) -> bool {
        let ready = self.tiles.get(page).and_then(|tile| tile.ready.as_ref());
        let known = self.known.get(page).filter(|known| known.fresh);
        let (Some(ready), Some(known)) = (ready, known) else {
            return false;
        };
        self.is_live(&page.host) && known.allows(ready) == Some(true)
    }

    /// The view that was to end by itself stays, if the engine hasn't ended it yet, once the version
    /// to come after it may not load any more.
    fn keep_undue(&self, page: &PageRef) {
        let leaving = self.tiles.get(page).and_then(|tile| tile.leaving.as_ref());
        if let Some(Leaving::Rested(rested)) = leaving.filter(|_| !self.may_renew(page)) {
            rested.due.store(false, Ordering::SeqCst);
        }
    }

    fn renew_due(&mut self, now: Instant) {
        let due = |tile: &Tile| tile.renew_at.is_some_and(|at| at <= now);
        let tiles = self.tiles.iter().filter(|(_, tile)| due(tile));
        let pages: Vec<PageRef> = tiles.map(|(page, _)| page.clone()).collect();
        for page in &pages {
            self.renew(page);
        }
    }

    /// A page's script asks for its data. The view is of one page, and its host is asked for exactly
    /// that one, by its record. Whether it still may, the host decides.
    fn asked(&mut self, page: &PageRef, view: ViewId, call: u64, ask: sdk::Ask) {
        let caller = Caller { view, call };
        let shown = self.tiles.get(page).and_then(|tile| tile.view.as_ref());
        let Some(shown) = shown.filter(|_| self.is_live(&page.host)) else {
            return self.answer(vec![caller], &Err(sdk::Refusal::offline()));
        };
        let want = Want {
            page: page.clone(),
            record: shown.whole.record.clone(),
            ask,
            callers: vec![caller],
        };
        self.asks.entry(page.host.clone()).or_default().want(want);
        self.pump_asks(&page.host);
    }

    fn answer(&self, callers: Vec<Caller>, answer: &sdk::Answer) {
        for Caller { view, call } in callers {
            self.engine.answer(view, call, answer.clone());
        }
    }

    /// Sends the host what pages want of it, as far as it takes it now.
    fn pump_asks(&mut self, host: &HostId) {
        let now = Instant::now();
        let session = self.sessions.get(host).map_or(0, |session| session.number);
        while let Some(asks) = self.asks.get_mut(host) {
            if let Some((request, bytes)) = asks.part() {
                if !self.link.part(host, session, request, bytes) {
                    // The end of the session is on its way here, and answers all of them.
                    return;
                }
            }
            let Some(want) = asks.next(now) else {
                return;
            };
            match self.link.data(&want.page, session, &want.record, &want.ask) {
                Some(request) => asks.sent(want, request, now),
                None => self.answer(want.callers, &Err(sdk::Refusal::offline())),
            }
        }
    }

    /// Shows a version in a new view, in place of the one there is, and scrolled as `resume` was.
    fn show_whole(&mut self, page: &PageRef, whole: Whole, resume: Option<ViewId>) {
        let stores = self.stores.as_mut();
        let plugin = whole.record.edition.is_some();
        let store = stores.map(|stores| stores.of(page, &whole.key, plugin));
        let store = match store.transpose() {
            Ok(store) => store,
            Err(text) => {
                let problem = Problem::Page { text };
                return self.fail(page, whole.version, problem);
            }
        };
        if resume.is_some() {
            self.end_view(page);
        }
        self.blank(page);
        self.next_view += 1;
        let id = ViewId(self.next_view);
        if !self.tiles.contains_key(page) {
            return;
        }
        let saves = if store.is_some() {
            Saves::Host
        } else {
            Saves::InView
        };
        let plugins = whole.record.edition.is_some();
        let feed = match (plugins, store.is_some()) {
            (false, _) => Feed::None,
            (true, true) => Feed::Panel,
            (true, false) => Feed::Copy,
        };
        let news = match feed {
            Feed::None => None,
            Feed::Panel => {
                self.results.is_of(page, &whole.record);
                self.results.now(page)
            }
            Feed::Copy => self.lent.clone(),
        };
        let none = || -> News { (0, "".into()) };
        let selection = plugins.then(|| {
            let follows = self.follows(page, &whole.record).to_vec();
            self.selections.now(page, &follows)
        });
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        let content = PageContent {
            key: whole.key.clone(),
            store,
            hosts: whole.hosts.clone(),
            files: whole.files.clone(),
            saves,
            feed,
            news: news.unwrap_or_else(none),
            selection: selection.flatten().unwrap_or_else(none),
            resume,
            scheme: self.scheme,
        };
        tile.made = Some(Instant::now());
        tile.console = Console::default();
        let version = whole.version.clone();
        let hosts = Some(whole.hosts.to_list());
        tile.view = Some(View {
            id,
            whole,
            document: 0,
            refreshed: 0,
            spent: 0,
        });
        self.queue.admit(id);
        self.engine.open(id, content, tile.place, tile.visible);
        self.state(
            page,
            PageState::Loading {
                version,
                hosts,
                view: Some(id.0),
            },
        );
        // It may have taken the place of another page's.
        self.delete_soon();
    }

    /// Has the view end for the newest version there is. The engine says when it did, or, unless the
    /// user asked for it, that they use the page after all.
    fn leave(&mut self, page: &PageRef, by_user: bool) {
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        let Some(view) = &tile.view else {
            return self.replace(page);
        };
        if tile.left_at().is_some() {
            return;
        }
        let rested = (!by_user).then(|| Rested {
            long: USED_FOR,
            due: Arc::new(AtomicBool::new(true)),
        });
        tile.leaving = Some(match &rested {
            None => Leaving::Until(Instant::now() + LEAVE_WITHIN),
            Some(rested) => Leaving::Rested(rested.clone()),
        });
        // Nothing more is done in a page the user has loaded anew.
        if let (true, Some((hold, _))) = (by_user, &tile.held) {
            hold.end(HoldEnd::PageGone);
        }
        self.engine.leave(view.id, rested);
    }

    /// Goes on without the answer of views that say nothing.
    fn end_leaving(&mut self, now: Instant) {
        let late = |tile: &Tile| tile.left_at().is_some_and(|at| at <= now);
        let tiles = self.tiles.iter().filter(|(_, tile)| late(tile));
        let pages: Vec<PageRef> = tiles.map(|(page, _)| page.clone()).collect();
        for page in &pages {
            self.replace(page);
        }
    }

    /// The newest version there is, in a new view: the one that waits, the one shown, or the one
    /// the host has. A plugin's page that isn't open, since it crashed, opens only with the host's
    /// word that it may run now: without it, it is asked for as any page that isn't open.
    fn replace(&mut self, page: &PageRef) {
        let may = self.may_run(page);
        let Some(tile) = self.tiles.get_mut(page) else {
            return;
        };
        if tile.view.is_none() && !may {
            tile.ready.take_if(|ready| ready.record.edition.is_some());
        }
        let whole = tile
            .ready
            .take()
            .or_else(|| tile.view.as_ref().map(|view| view.whole.clone()));
        let resume = tile.view.as_ref().map(|view| view.id);
        if let Some(whole) = whole {
            self.show_whole(page, whole, resume);
        }
        // A version may have come since, which `blank` stopped.
        self.settle(page);
    }

    fn clear(&mut self, page: &PageRef) -> Result<(), String> {
        if let Some(why) = self.engine.refuses() {
            return Err(why);
        }
        // The page gets a store that never held anything, and the old one is deleted. So it is
        // empty even when the engine can't delete the old one yet, and nothing the page still
        // writes while it ends can be in the new one.
        let Some(stores) = &mut self.stores else {
            return Err("a test copy keeps no data".to_owned());
        };
        stores.renew(page)?;
        let whole = self
            .tiles
            .get(page)
            .and_then(|tile| tile.view.as_ref())
            .map(|view| view.whole.clone());
        self.tell(page, PageState::Cleared);
        if let Some(whole) = whole {
            self.show_whole(page, whole, None);
            self.settle(page);
        }
        self.delete_soon();
        Ok(())
    }

    fn view_said(&mut self, id: ViewId, event: ViewEvent) {
        let of = |tile: &Tile| tile.view.as_ref().is_some_and(|view| view.id == id);
        let Some(page) = self
            .tiles
            .iter()
            .find(|(_, tile)| of(tile))
            .map(|(page, _)| page.clone())
        else {
            return;
        };
        if matches!(
            event,
            ViewEvent::Failed(_) | ViewEvent::Crashed | ViewEvent::Broke | ViewEvent::Strayed
        ) {
            // What it wrote before that may say why.
            for last in self.queue.dismiss(id) {
                self.view_said(id, last);
            }
        }
        let Some(tile) = self.tiles.get_mut(&page) else {
            return;
        };
        let Some(view) = tile.view.as_ref() else {
            return;
        };
        let version = view.whole.version.clone();
        match event {
            ViewEvent::Loaded => {
                let hosts = view.whole.hosts.to_list();
                let unsandboxed = self.engine.unsandboxed();
                let loaded = PageState::Loaded {
                    version,
                    hosts,
                    unsandboxed,
                };
                self.state(&page, loaded);
            }
            ViewEvent::NotOpened(OpenError::NotEnforced(text)) => {
                self.fail(&page, version, Problem::NotEnforced { text });
            }
            ViewEvent::NotOpened(OpenError::Slow) => self.fail(&page, version, Problem::Slow),
            ViewEvent::NotOpened(OpenError::Engine(text)) => {
                self.fail(&page, version, Problem::Page { text });
            }
            ViewEvent::Failed(text) => {
                self.fail(&page, version, Problem::Page { text });
            }
            ViewEvent::Broke => {
                let text = "Combine failed at something the page did, and ended it.".to_owned();
                self.fail(&page, version, Problem::Page { text });
            }
            ViewEvent::Strayed => {
                let text = "The page left its own address.".to_owned();
                self.fail(&page, version, Problem::Page { text });
            }
            ViewEvent::Title(title) => {
                if tile.title.as_ref() != Some(&title) {
                    tile.title = Some(title.clone());
                    self.tell(&page, PageState::Title { title });
                }
            }
            ViewEvent::Console(line) => {
                tile.console.keep(line.clone());
                self.tell(&page, PageState::Console { line });
            }
            ViewEvent::Hangs(hangs) => self.tell(&page, PageState::Hangs { hangs }),
            ViewEvent::Pressed => {
                tile.used = Some(Instant::now());
                self.tell(&page, PageState::Pressed);
            }
            ViewEvent::Used => tile.used = Some(Instant::now()),
            ViewEvent::Keyboard(has) => {
                if has != tile.keyboard {
                    tile.keyboard = has;
                    tile.used = Some(Instant::now());
                    self.renew(&page);
                }
            }
            ViewEvent::Asked { call, ask } => self.asked(&page, id, call, ask),
            ViewEvent::Document(document) => {
                self.is_in(&page, document);
            }
            ViewEvent::Acts {
                act,
                document,
                watch,
                gesture,
            } => self.acts(&page, id, act, (document, watch), gesture),
            ViewEvent::Gone(true) => {
                let by_itself = matches!(tile.leaving, Some(Leaving::Rested(_)));
                let undue = by_itself && !self.may_renew(&page);
                let tile = self.tiles.get_mut(&page).filter(|_| undue);
                match tile.and_then(|tile| tile.ready.take()) {
                    // Just before the host took it back: what was shown is shown again. The other
                    // waits on, for the user's Reload or until it may load.
                    Some(ready) => {
                        self.replace(&page);
                        if let Some(tile) = self.tiles.get_mut(&page) {
                            tile.ready = Some(ready);
                        }
                        self.settle(&page);
                    }
                    None => self.replace(&page),
                }
            }
            ViewEvent::Gone(false) => {
                if let Some(Leaving::Rested(rested)) = &tile.leaving {
                    if rested.is_due() {
                        tile.used = Some(Instant::now());
                    }
                    tile.leaving = None;
                    self.renew(&page);
                }
            }
            ViewEvent::UserIn => {
                tile.user_in = Some(Instant::now());
                // The engine may not have known of the hold yet.
                if let Some((hold, Some(_))) = &tile.held {
                    hold.end(HoldEnd::UserTookOver);
                }
            }
            ViewEvent::LeftByKey => self.tell(&page, PageState::Left),
            ViewEvent::LinkPressed(address) => {
                if self.stores.is_none() {
                    // For the agent whose step it was.
                    tile.console.keep(ConsoleLine::unopened(&address));
                }
                self.tell(&page, PageState::Link { address });
            }
            ViewEvent::Crashed => {
                // Its files are kept, so that a reload needs no host.
                let whole = tile.ready.take().unwrap_or_else(|| view.whole.clone());
                self.blank(&page);
                if let Some(tile) = self.tiles.get_mut(&page) {
                    tile.ready = Some(whole);
                }
                self.state(&page, PageState::Crashed);
            }
        }
    }

    /// Deletes the stores that are to go. A new one starts a new round of tries for all. Never
    /// before Combine's own page loaded: the engine can't delete a store before the app has a view.
    fn delete_soon(&mut self) {
        let Some(stores) = &self.stores else { return };
        let stores: BTreeSet<StoreId> = stores.to_delete().iter().copied().collect();
        if self.app_loaded && !stores.is_subset(&self.delete_round) {
            self.delete_round = stores;
            self.delete_tries = 0;
            self.delete_stores();
        }
    }

    fn delete_stores(&mut self) {
        self.delete_at = None;
        let Some(stores) = &self.stores else { return };
        for store in stores.to_delete() {
            if self.deleting.insert(*store) {
                self.engine.delete(*store);
            }
        }
    }

    fn deleted(&mut self, store: StoreId, gone: bool) {
        self.deleting.remove(&store);
        if gone {
            self.delete_round.remove(&store);
            if let Some(stores) = &mut self.stores {
                stores.deleted(store);
            }
        } else if self.delete_at.is_none() {
            if let Some(wait) = DELETE_RETRIES.get(self.delete_tries) {
                self.delete_tries += 1;
                self.delete_at = Some(Instant::now() + *wait);
            }
        }
    }
}

/// What a host's word comes to for the page that asked.
fn page_answer(said: FromHost) -> sdk::Answer {
    let failed = |text: &str| Err(sdk::Refusal::new("failed", text));
    match said {
        FromHost::Decided(_) => Ok(None),
        FromHost::Data(PageData { size: 0, .. }) => Ok(None),
        FromHost::Data(part) if part.offset == 0 && part.size == part.bytes.len() as u64 => {
            String::from_utf8(part.bytes).map_or_else(
                |_| failed("What was saved isn't text any more."),
                |text| Ok(Some(text)),
            )
        }
        FromHost::Error { code, message, .. } => Err(match code {
            ErrorCode::NotApproved
            | ErrorCode::VersionChanged
            | ErrorCode::UnknownPanel
            | ErrorCode::UnknownSpace => sdk::Refusal::new(
                "not_allowed",
                "The page may not run any more, or another page took its place.",
            ),
            _ => sdk::Refusal::new("failed", message),
        }),
        _ => failed("The host gave an answer that Combine can't read."),
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};

    use combine_protocol::{ClosedPanel, PageHosts as Sites};

    use super::super::console::Level;
    use super::super::testing::{page, version, Call, Rig};
    use super::*;

    fn loading(version: &str, hosts: &[&str]) -> PageState {
        PageState::Loading {
            version: version.to_owned(),
            hosts: Some(hosts.iter().map(|&host| host.to_owned()).collect()),
            view: None,
        }
    }

    /// The same before the host named the sites.
    fn loading_unnamed(version: &str) -> PageState {
        PageState::Loading {
            version: version.to_owned(),
            hosts: None,
            view: None,
        }
    }

    fn loaded(version: &str, hosts: &[&str]) -> PageState {
        PageState::Loaded {
            version: version.to_owned(),
            hosts: hosts.iter().map(|&host| host.to_owned()).collect(),
            unsandboxed: false,
        }
    }

    fn newer(version: &str) -> PageState {
        PageState::Newer {
            version: version.to_owned(),
        }
    }

    #[test]
    fn a_page_is_told_to_go_without_the_sandbox() {
        let mut rig = Rig::new();
        rig.unsandboxed.store(true, Ordering::Relaxed);
        let v1 = version("one", &[]);
        rig.connect(1);
        rig.list(&[("p", &v1, &[], "key")]);
        rig.open("p", 1);
        assert_eq!(rig.state(), loading(&v1, &[]));
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        let (view, _) = rig.opened();
        rig.view(view, ViewEvent::Loaded);
        let without = PageState::Loaded {
            version: v1,
            hosts: Vec::new(),
            unsandboxed: true,
        };
        assert_eq!(rig.state(), without);
    }

    #[test]
    fn a_page_is_shown_once_its_version_is_whole() {
        let mut rig = Rig::new();
        let v1 = version("one", &["a.example"]);
        rig.open("p", 7);
        assert_eq!(rig.state(), PageState::Waiting);
        rig.connect(1);
        rig.list(&[("p", &v1, &["a.example"], "key")]);
        assert_eq!(rig.state(), loading(&v1, &["a.example"]));
        rig.answer_list(&v1, &["a.example"], &[("index.html", "one")]);
        rig.answer_file("one");
        let (view, content) = rig.opened();
        assert_eq!(content.key, PageKey::new(&page("p"), "key"));
        assert_eq!(content.hosts.to_list(), ["a.example"]);
        assert_eq!(&*content.files.0["index.html"], b"one");
        rig.view(view, ViewEvent::Loaded);
        assert_eq!(rig.state(), loaded(&v1, &["a.example"]));
        // The place and the visibility go to the view; another tile's old number moves nothing.
        rig.service.show(page("p"), 6, false);
        rig.service.show(page("p"), 7, false);
        assert_eq!(rig.call(), Call::Show(view, false));
        let nowhere = Place {
            x: f64::NAN,
            ..Place::default()
        };
        rig.service.place(page("p"), 7, nowhere);
        rig.service.drop_page(page("p"), 6);
        rig.service.drop_page(page("p"), 7);
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_decision_is_answered_once_whatever_becomes_of_it() {
        let mut rig = Rig::new();
        rig.shown("v1", &[]);
        let approve = Decision::Approve {
            version: "v1".to_owned(),
            changes: true,
        };
        let decided = |problem: Option<&str>| PageState::Decided {
            problem: problem.map(str::to_owned),
        };
        rig.service.decide(page("p"), 9, Decision::Revoke);
        rig.service.decide(page("p"), 1, approve.clone());
        let (request, sent) = rig.decision();
        assert_eq!(sent, approve, "an old tile's number decides nothing");
        rig.say(FromHost::Decided(request));
        assert_eq!(rig.state(), decided(None));
        rig.service.decide(page("p"), 1, approve);
        let (request, _) = rig.decision();
        rig.say(FromHost::Error {
            request,
            code: ErrorCode::VersionChanged,
            message: "it changed".to_owned(),
        });
        assert_eq!(rig.state(), decided(Some("it changed")));
        rig.service.decide(page("p"), 1, Decision::Revoke);
        rig.decision();
        rig.disconnect();
        assert!(matches!(
            rig.state(),
            PageState::Decided { problem: Some(_) }
        ));
    }

    #[test]
    fn an_answer_is_told_to_the_opening_that_asked_and_to_no_other() {
        let mut rig = Rig::new();
        rig.shown("v1", &[]);
        let refused = |request| FromHost::Error {
            request,
            code: ErrorCode::VersionChanged,
            message: "it changed".to_owned(),
        };
        // The page is opened anew, by a tile that asks for something itself.
        rig.service.decide(page("p"), 1, Decision::Revoke);
        let (first, _) = rig.decision();
        rig.service.drop_page(page("p"), 1);
        rig.open("p", 2);
        while !matches!(
            rig.event().event,
            PageState::Loaded { .. } | PageState::Loading { .. }
        ) {}
        rig.service.decide(page("p"), 2, Decision::Revoke);
        let (second, _) = rig.decision();
        rig.say(refused(first));
        assert_eq!(rig.event().opened, 1);
        rig.say(FromHost::Decided(second));
        let told = rig.event();
        let done = PageState::Decided { problem: None };
        assert_eq!((told.opened, told.event), (2, done.clone()));
        // Of two of one opening, the last one is answered.
        rig.service.decide(page("p"), 2, Decision::Revoke);
        let (third, _) = rig.decision();
        rig.service.decide(page("p"), 2, Decision::Revoke);
        let (fourth, _) = rig.decision();
        rig.say(refused(third));
        rig.say(FromHost::Decided(fourth));
        assert_eq!(rig.event().event, done);
        // Combine's page was loaded again, and its first opening has the same number.
        rig.service.decide(page("p"), 2, Decision::Revoke);
        let (fifth, _) = rig.decision();
        rig.service.app_loaded();
        rig.say(refused(fifth));
        rig.open("p", 2);
        assert!(!matches!(rig.event().event, PageState::Decided { .. }));
    }

    /// The answer is of the opening, whichever page the panel has by then, and the new page's view
    /// has the key that came with its files.
    #[test]
    fn an_answer_is_told_also_when_another_page_took_the_panel_meanwhile() {
        let mut rig = Rig::new();
        let old = rig.shown("one", &[]);
        let v1 = version("one", &[]);
        let changes = false;
        let decision = Decision::Approve {
            version: v1.clone(),
            changes,
        };
        rig.service.decide(page("p"), 1, decision);
        let (request, _) = rig.decision();
        rig.key = "another".to_owned();
        rig.changed("p", Some(&v1), true);
        assert_eq!(rig.call(), Call::Close(old));
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        let (_, content) = rig.opened();
        assert_eq!(content.key, PageKey::new(&page("p"), "another"));
        rig.say(FromHost::Decided(request));
        loop {
            let told = rig.event();
            assert_eq!(told.opened, 1);
            if told.event == (PageState::Decided { problem: None }) {
                break;
            }
        }
    }

    #[test]
    fn a_page_that_is_not_open_can_be_revoked_and_not_approved() {
        let mut rig = Rig::new();
        rig.shown("v1", &[]);
        rig.service.drop_page(page("p"), 1);
        let version = "v1".to_owned();
        let changes = false;
        rig.service
            .decide(page("p"), 1, Decision::Approve { version, changes });
        rig.service.decide(page("p"), 1, Decision::Revoke);
        let (request, sent) = rig.decision();
        assert_eq!(sent, Decision::Revoke);
        rig.say(FromHost::Decided(request));
        let told = rig.event();
        assert_eq!(
            (told.opened, told.event),
            (1, PageState::Decided { problem: None })
        );
        assert_eq!(rig.call(), Call::Close(ViewId(1)));
        assert!(rig.asked_nothing(), "a revoke opens nothing");
    }

    #[test]
    fn the_keyboard_goes_to_the_view_there_is_and_its_word_to_its_tile() {
        let mut rig = Rig::new();
        let view = rig.shown("v1", &[]);
        rig.service.focus(page("p"), 9);
        rig.service.focus(page("p"), 1);
        assert_eq!(rig.call(), Call::Focus(Some(view)));
        rig.service.focus_app();
        assert_eq!(rig.call(), Call::Focus(None));
        // Not from another view than the one that asked for something.
        rig.service.unfocus(page("p"), 1, ViewId(view.0 + 7));
        rig.service.unfocus(page("p"), 9, view);
        rig.service.unfocus(page("p"), 1, view);
        assert_eq!(rig.call(), Call::Unfocus(view));
        for (event, state) in [
            (ViewEvent::Pressed, PageState::Pressed),
            (ViewEvent::Hangs(true), PageState::Hangs { hangs: true }),
            (ViewEvent::LeftByKey, PageState::Left),
        ] {
            rig.view(ViewId(view.0 + 7), event.clone());
            rig.view(view, event);
            assert_eq!(rig.state(), state);
        }
    }

    #[test]
    fn a_newer_version_waits_for_a_reload_and_a_replaced_view_is_not_heard() {
        let mut rig = Rig::new();
        let old = rig.shown("one", &[]);
        rig.view(old, ViewEvent::Keyboard(true));
        let v2 = version("two", &[]);
        rig.list(&[("p", &v2, &[], "key")]);
        rig.answer_list(&v2, &[], &[("index.html", "two")]);
        rig.answer_file("two");
        assert_eq!(rig.state(), newer(&v2));
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(old));
        let (new, content) = rig.opened();
        assert_eq!(&*content.files.0["index.html"], b"two");
        assert_eq!(rig.state(), loading(&v2, &[]));
        rig.view(old, ViewEvent::Crashed);
        rig.view(old, ViewEvent::Title("old".to_owned()));
        rig.view(new, ViewEvent::Loaded);
        assert_eq!(rig.state(), loaded(&v2, &[]));
    }

    #[test]
    fn a_revoked_page_and_one_that_lost_a_site_end_at_once() {
        let mut rig = Rig::new();
        let first = rig.shown("one", &["a.example", "b.example"]);
        // A site more only waits, while the page is in use.
        rig.view(first, ViewEvent::Keyboard(true));
        let more = ["a.example", "b.example", "c.example"];
        let v2 = version("one", &more);
        rig.list(&[("p", &v2, &more, "key")]);
        rig.answer_list(&v2, &more, &[("index.html", "one")]);
        assert_eq!(rig.state(), newer(&v2));
        // A site less ends the view before anything of the new version came.
        let v3 = version("three", &["a.example"]);
        rig.list(&[("p", &v3, &["a.example"], "key")]);
        assert_eq!(rig.call(), Call::Close(first));
        assert_eq!(rig.state(), loading(&v3, &["a.example"]));
        rig.answer_list(&v3, &["a.example"], &[("index.html", "three")]);
        rig.answer_file("three");
        let (second, content) = rig.opened();
        assert_eq!(content.hosts.to_list(), ["a.example"]);
        rig.changed("p", Some(&v3), false);
        assert_eq!(rig.call(), Call::Close(second));
        assert_eq!(rig.state(), PageState::NotAllowed);
        rig.service.reload(page("p"), 1);
        rig.changed("p", Some(&v3), true);
        assert_eq!(rig.state(), loading(&v3, &["a.example"]));
    }

    /// The host names the sites `panel.json` has now, also while the version is still the old one.
    #[test]
    fn a_list_with_fewer_sites_ends_a_page_of_the_same_version_too() {
        let mut rig = Rig::new();
        let sites = ["a.example", "b.example"];
        let view = rig.shown("one", &sites);
        let v1 = version("one", &sites);
        rig.list(&[("p", &v1, &["a.example"], "key")]);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), loading(&v1, &["a.example"]));
        // The files it has don't bring it back.
        rig.answer_list(&v1, &sites, &[("index.html", "one")]);
        assert_eq!(rig.state(), PageState::Waiting);
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.state(), loading(&v1, &["a.example"]));
        assert!(rig.calls_nothing());
    }

    #[test]
    fn a_page_that_waits_again_ends_with_the_list_that_says_so() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let v1 = version("one", &[]);
        rig.list_with(&[("p", &v1, &[], "key")], |panel| {
            if let Some(page) = &mut panel.page {
                page.ask = Some(combine_protocol::PageAskReason::Revoked);
            }
        });
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::NotAllowed);
        // Its data stays, and can be cleared.
        assert!(rig.calls_nothing());
        assert_eq!(rig.service.clear(page("p")), Ok(()));
        assert_eq!(rig.state(), PageState::Cleared);
        assert_eq!(rig.call(), Call::Delete(rig.store));
    }

    /// Neither a reload nor a clear answers the question whether the page may still run.
    #[test]
    fn a_page_revoked_while_its_host_was_away_ends_when_the_host_is_back() {
        for refusal in [ErrorCode::NotApproved, ErrorCode::VersionChanged] {
            for act in ["nothing", "reload", "clear"] {
                let mut rig = Rig::new();
                let mut view = rig.shown("one", &[]);
                let v1 = version("one", &[]);
                rig.disconnect();
                // It runs on, and its data can be cleared.
                rig.service.clear(page("p")).unwrap();
                assert_eq!(rig.state(), PageState::Cleared);
                assert_eq!(rig.call(), Call::Close(view));
                (view, _) = rig.opened();
                assert_eq!(rig.state(), loading(&v1, &[]));
                assert!(matches!(rig.call(), Call::Delete(_)));
                rig.connect(2);
                if act != "nothing" {
                    assert_eq!(rig.asked_version(), v1);
                    if act == "reload" {
                        rig.service.reload(page("p"), 1);
                    } else {
                        rig.service.clear(page("p")).unwrap();
                        assert_eq!(rig.state(), PageState::Cleared);
                    }
                    assert_eq!(rig.call(), Call::Close(view));
                    (view, _) = rig.opened();
                    if act == "clear" {
                        assert_eq!(rig.state(), loading(&v1, &[]));
                        assert!(matches!(rig.call(), Call::Delete(_)));
                    }
                }
                rig.refuse(refusal);
                assert_eq!(rig.call(), Call::Close(view), "{refusal:?} after {act}");
                let ended = match refusal {
                    ErrorCode::NotApproved => PageState::NotAllowed,
                    // That it is another version now says nothing of this one, so it ran only
                    // until the time was up.
                    _ => PageState::Waiting,
                };
                assert_eq!(rig.state(), ended);
            }
        }
    }

    #[test]
    fn a_host_that_just_started_ends_no_page_it_then_lists() {
        let mut rig = Rig::new();
        let v1 = version("one", &[]);
        let old = rig.shown("one", &[]);
        rig.disconnect();
        rig.connect(2);
        rig.refuse(ErrorCode::UnknownSpace);
        // Nothing changed: the page runs on, and nothing more is read.
        rig.list(&[("p", &v1, &[], "key")]);
        thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
        assert!(rig.calls_nothing());
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(old));
        rig.opened();
        assert_eq!(rig.state(), loading(&v1, &[]));
        assert!(rig.asked_nothing());
    }

    /// The daemon started again and hasn't read the page yet.
    #[test]
    fn a_page_its_host_has_not_looked_at_yet_runs_on_for_a_while() {
        let sites = ["a.example", "b.example"];
        let v1 = version("one", &sites);
        let list = |rig: &Rig, sites: &[&str]| {
            rig.list_with(&[("p", &version("one", sites), sites, "key")], |panel| {
                if let Some(page) = &mut panel.page {
                    page.version = None;
                    page.key = None;
                }
            });
        };
        for by_list in [true, false] {
            for then in ["allowed", "revoked", "nothing", "fewer sites"] {
                let mut rig = Rig::new();
                let view = rig.shown("one", &sites);
                rig.disconnect();
                rig.connect(2);
                rig.refuse(ErrorCode::InvalidRequest);
                if by_list {
                    list(&rig, &sites);
                } else {
                    rig.changed("p", None, false);
                }
                rig.service.show(page("p"), 1, false);
                assert_eq!(rig.call(), Call::Show(view, false), "it runs on");
                assert!(rig.asked_nothing(), "the host will say");
                match then {
                    "allowed" => {
                        rig.changed("p", Some(&v1), true);
                        thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
                        assert!(rig.calls_nothing());
                        continue;
                    }
                    "revoked" => rig.changed("p", Some(&v1), false),
                    "fewer sites" => list(&rig, &sites[..1]),
                    _ => {}
                }
                let since = Instant::now();
                assert_eq!(rig.call(), Call::Close(view), "{then}");
                let at_once = since.elapsed() < CONFIRM_WITHIN / 2;
                assert_eq!(at_once, then != "nothing", "{then}");
                let ended = if then == "revoked" {
                    PageState::NotAllowed
                } else {
                    PageState::Waiting
                };
                assert_eq!(rig.state(), ended, "{then}");
            }
        }
    }

    /// Nobody lists its space, so the change and the list of files must say which page it is.
    #[test]
    fn a_page_made_anew_at_the_same_panel_gets_nothing_of_the_one_before() {
        for (text, told) in [("one", true), ("two", true), ("one", false)] {
            let mut rig = Rig::new();
            let old = rig.shown("one", &[]);
            let before = rig.store;
            let new = version(text, &[]);
            rig.key = "another".to_owned();
            if told {
                rig.changed("p", None, false);
                rig.changed("p", Some(&new), true);
                assert_eq!(rig.call(), Call::Close(old));
            } else {
                // It happened while the host was away, and only the answer tells.
                rig.disconnect();
                rig.connect(2);
            }
            rig.answer_list(&new, &[], &[("index.html", text)]);
            if !told {
                assert_eq!(rig.call(), Call::Close(old));
            }
            if text != "one" {
                rig.answer_file(text);
            }
            let (_, content) = rig.opened();
            assert_eq!(content.key, PageKey::new(&page("p"), "another"));
            assert_ne!(content.store, Some(before));
            assert_eq!(rig.call(), Call::Delete(before));
        }
    }

    #[test]
    fn a_load_ends_when_another_page_takes_the_panel() {
        let mut rig = Rig::new();
        rig.connect(1);
        let v1 = version("one", &[]);
        rig.changed("p", Some(&v1), true);
        rig.open("p", 1);
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.key = "another".to_owned();
        rig.changed("p", Some(&v1), true);
        // The file of the first page comes, and then all of the second.
        rig.answer_file("one");
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        assert_eq!(rig.opened().1.key, PageKey::new(&page("p"), "another"));
        assert!(rig.calls_nothing());
    }

    #[test]
    fn a_clear_that_was_given_up_is_not_done() {
        let mut rig = Rig::new();
        rig.shown("one", &[]);
        let clear = |given_up: bool| {
            let (turn, (answer, answered)) = (Turn::default(), mpsc::channel());
            assert!(!given_up || turn.give_up());
            rig.service
                .send(Message::Clear(page("p"), turn.clone(), answer));
            (turn, answered.recv())
        };
        assert!(clear(true).1.is_err());
        assert!(rig.calls_nothing());
        let (turn, done) = clear(false);
        assert_eq!(done, Ok(Ok(())));
        assert!(!turn.give_up(), "it was begun");
        assert_eq!(rig.state(), PageState::Cleared);
    }

    #[test]
    fn an_unconfirmed_page_ends_in_time_however_much_waits() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        rig.disconnect();
        rig.connect(2);
        let since = Instant::now();
        let stop = AtomicBool::new(false);
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    while !stop.load(Ordering::Relaxed) && since.elapsed() < 4 * CONFIRM_WITHIN {
                        rig.service.show(page("nobody"), 1, true);
                    }
                });
            }
            let called = rig.call();
            let after = since.elapsed();
            stop.store(true, Ordering::Relaxed);
            assert_eq!(called, Call::Close(view));
            assert!(after < CONFIRM_WITHIN + CONFIRM_WITHIN / 2, "{after:?}");
        });
    }

    #[test]
    fn a_page_its_host_confirms_runs_on_and_one_it_is_silent_about_ends() {
        for answers in [true, false] {
            let mut rig = Rig::new();
            let v1 = version("one", &[]);
            let view = rig.shown("one", &[]);
            rig.disconnect();
            thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
            assert!(rig.calls_nothing(), "it runs while its host is away");
            rig.connect(2);
            if answers {
                rig.answer_list(&v1, &[], &[("index.html", "one")]);
                thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
                assert!(rig.calls_nothing());
                assert!(rig.asked_nothing(), "its files are here");
            } else {
                assert_eq!(rig.call(), Call::Close(view));
                // Over this connection nobody has named its sites.
                let (version, hosts) = (v1, None);
                let view = None;
                assert_eq!(
                    rig.state(),
                    PageState::Loading {
                        version,
                        hosts,
                        view
                    }
                );
            }
        }
    }

    #[test]
    fn another_version_whose_sites_nobody_names_ends_the_old_one_in_time() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &["a.example"]);
        let v2 = version("two", &[]);
        rig.changed("p", Some(&v2), true);
        rig.refuse(ErrorCode::VersionChanged);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::Waiting);
    }

    #[test]
    fn a_page_with_a_problem_stays_and_is_asked_for_when_it_has_none() {
        let mut rig = Rig::new();
        let v1 = version("one", &[]);
        let view = rig.shown("one", &[]);
        rig.disconnect();
        rig.connect(2);
        // It is still that page and version, so it may run.
        rig.problem();
        thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
        assert!(rig.calls_nothing());

        let v2 = version("two", &[]);
        let broken = |panel: &mut combine_protocol::PanelSummary| {
            if let Some(page) = &mut panel.page {
                page.problem = Some("page/index.html is missing".to_owned());
            }
        };
        rig.list_with(&[("p", &v2, &[], "key")], broken);
        assert!(rig.asked_nothing());
        rig.list(&[("p", &v2, &[], "key")]);
        rig.problem();
        rig.changed("p", Some(&v2), true);
        rig.answer_list(&v2, &[], &[("index.html", "two")]);
        rig.answer_file("two");
        assert_eq!(rig.call(), Call::Close(view));
        rig.opened();
        assert_ne!(v1, v2);
    }

    /// Nobody lists its space, and it was made anew from the same files while the host was away.
    #[test]
    fn a_problem_of_another_page_lets_none_run_on() {
        let mut rig = Rig::new();
        let old = rig.shown("one", &[]);
        let before = rig.store;
        rig.disconnect();
        rig.connect(2);
        rig.key = "another".to_owned();
        let since = Instant::now();
        rig.problem();
        assert_eq!(rig.call(), Call::Close(old));
        // By the message, not because the time to confirm it ran out.
        assert!(since.elapsed() < CONFIRM_WITHIN / 2);
        assert_eq!(rig.state(), PageState::Waiting);
        // Its files are back.
        let v1 = version("one", &[]);
        rig.changed("p", Some(&v1), true);
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        let (_, content) = rig.opened();
        assert_eq!(content.key, PageKey::new(&page("p"), "another"));
        assert_ne!(content.store, Some(before));
    }

    #[test]
    fn a_problem_that_names_no_page_puts_nothing_off() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        rig.disconnect();
        rig.connect(2);
        rig.refuse(ErrorCode::PageProblem);
        assert!(rig.calls_nothing());
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_replaced_connection_is_not_heard() {
        let mut rig = Rig::new();
        let v1 = version("one", &[]);
        let view = rig.shown("one", &[]);
        let revoked = || {
            FromHost::Changed(PageChanged {
                space: page("p").space,
                panel: "p".to_owned(),
                version: Some(v1.clone()),
                allowed: false,
                key: Some("key".to_owned()),
                edition: None,
                problem: false,
            })
        };
        rig.connect(2);
        let gone = FromHost::Panels(Panels {
            request: None,
            space: page("p").space,
            panels: Vec::new(),
            closed: Vec::new(),
            skipped: Vec::new(),
            error: None,
        });
        rig.say_over(1, revoked());
        rig.say_over(1, gone);
        rig.say_over(1, FromHost::Connected);
        rig.say_over(1, FromHost::Disconnected);
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.service.show(page("p"), 1, false);
        assert_eq!(rig.call(), Call::Show(view, false));
        // Nor is what the present one said after its end.
        rig.disconnect();
        rig.say(revoked());
        rig.service.show(page("p"), 1, true);
        assert_eq!(rig.call(), Call::Show(view, true));
        // A list may come before the word that the host answers.
        rig.say_over(3, revoked());
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_panel_of_another_kind_in_its_place_frees_the_pages_store() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let v1 = version("one", &[]);
        rig.list_with(&[("p", &v1, &[], "key")], |panel| {
            panel.renderer = Renderer::Markdown;
            panel.page = None;
        });
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::Delete(rig.store));
    }

    #[test]
    fn a_clear_that_is_not_saved_is_an_error_and_changes_nothing() {
        let mut rig = Rig::new();
        rig.shown("one", &[]);
        let store = rig.store;
        // Something else has the name the file's new text is written under.
        let blocker = rig.stores_file().with_extension("json.new");
        std::fs::create_dir(&blocker).unwrap();
        assert!(rig.service.clear(page("p")).is_err());
        assert!(rig.calls_nothing());
        std::fs::remove_dir(&blocker).unwrap();
        assert_eq!(rig.service.clear(page("p")), Ok(()));
        assert_eq!(rig.state(), PageState::Cleared);
        rig.call();
        assert_ne!(rig.opened().1.store, Some(store));
    }

    #[test]
    fn a_combine_without_the_pages_says_why_it_clears_nothing() {
        let rig = Rig::refused("another has them");
        rig.service.app_loaded();
        let refused = Err("another has them".to_owned());
        assert_eq!(rig.service.clear(page("p")), refused);
        assert!(rig.calls_nothing());
    }

    /// A page whose data was cleared must not find it again because the file that says so is
    /// unreadable.
    #[test]
    fn without_the_list_of_stores_no_page_opens() {
        let rig = Rig::new();
        std::fs::write(rig.stores_file(), "{").unwrap();
        let rig = rig.restarted();
        rig.service.app_loaded();
        let v1 = version("one", &[]);
        rig.connect(1);
        rig.list(&[("p", &v1, &[], "key")]);
        rig.open("p", 1);
        assert_eq!(rig.state(), loading(&v1, &[]));
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.answer_file("one");
        let state = rig.state();
        assert!(
            matches!(&state, PageState::Failed { problem: Problem::Page { text } }
                if text.contains("stores.json")),
            "{state:?}"
        );
        assert!(rig.service.clear(page("p")).is_err());
        assert!(rig.calls_nothing());
    }

    #[test]
    fn a_page_combine_failed_at_is_ended_and_says_so() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let line = ConsoleLine::new(Level::Log, "last words".to_owned(), None, None);
        rig.view(view, ViewEvent::Console(line.clone()));
        rig.view(view, ViewEvent::Broke);
        assert_eq!(rig.state(), PageState::Console { line });
        assert!(matches!(rig.state(), PageState::Failed { .. }));
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_run_tells_what_was_said_before_it_from_what_was_said_since() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let pages = rig.service.handle();
        let says = |text: &str| {
            let line = ConsoleLine::new(Level::Log, text.to_owned(), None, None);
            rig.view(view, ViewEvent::Console(line));
        };
        // The thread stands still at the first line, and the second waits.
        let waits = rig.held.lock().unwrap();
        says("before");
        says("just before");
        let approved = Approved::Page {
            record: Record {
                key: "key".to_owned(),
                edition: None,
            },
            hosts: Sites::default(),
        };
        let used = pages.use_page(page("p"), approved, Arc::default(), None);
        drop(waits);
        let used = used.recv_timeout(CLEAR_WAIT).unwrap().unwrap();
        assert_eq!(used.said, 2);

        let waits = rig.held.lock().unwrap();
        says("since");
        says("last");
        rig.view(view, ViewEvent::Title("Done".to_owned()));
        let lines = std::thread::scope(|scope| {
            let lines = scope.spawn(|| pages.lines(page("p"), view, used.said));
            std::thread::sleep(Duration::from_millis(100));
            drop(waits);
            lines.join().unwrap().expect("the console")
        });
        let texts: Vec<&str> = lines.lines.iter().map(|line| &*line.text).collect();
        assert_eq!(texts, ["since", "last"]);
        assert_eq!(lines.title.as_deref(), Some("Done"));
    }

    #[test]
    fn what_a_page_said_before_its_picture_is_told_before_it() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let says = |text: &str| {
            let line = ConsoleLine::new(Level::Log, text.to_owned(), None, None);
            rig.view(view, ViewEvent::Console(line));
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
        rig.service.picture(page("p"), 1, told);
        drop(waits);
        taken.recv_timeout(CLEAR_WAIT).unwrap();
        let lines = rig.events.try_iter().map(|event| event.event);
        let lines = lines.filter(|event| matches!(event, PageState::Console { .. }));
        assert_eq!(lines.count(), 2);
        drop(go);
    }

    #[test]
    fn a_page_that_left_its_address_is_ended_also_after_it_loaded() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        rig.view(view, ViewEvent::Strayed);
        let text = "The page left its own address.".to_owned();
        let problem = Problem::Page { text };
        assert_eq!(rig.state(), PageState::Failed { problem });
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_page_that_floods_is_revoked_as_fast_as_any() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        for n in 0..50_000 {
            let line = ConsoleLine::new(Level::Log, n.to_string(), None, None);
            rig.view(view, ViewEvent::Console(line));
        }
        rig.changed("p", Some(&version("one", &[])), false);
        assert_eq!(rig.call(), Call::Close(view));
        // A second or two of it at most was passed on.
        let mut lines = 0;
        while rig.state() != PageState::NotAllowed {
            lines += 1;
        }
        assert!(lines <= 1_000, "{lines}");
    }

    #[test]
    fn cleared_data_is_a_new_store_and_the_old_one_is_tried_until_it_is_gone() {
        let mut rig = Rig::new();
        let first = rig.shown("one", &[]);
        let before = rig.store;
        rig.service.clear(page("p")).unwrap();
        assert_eq!(rig.call(), Call::Close(first));
        let (second, content) = rig.opened();
        assert_ne!(content.store, Some(before));
        assert_eq!(rig.call(), Call::Delete(before));
        rig.delete_done(before, false);
        assert_eq!(rig.call(), Call::Delete(before));
        rig.delete_done(before, true);
        // The page was removed: its view and then its data go.
        rig.list(&[]);
        assert_eq!(rig.call(), Call::Close(second));
        assert_eq!(rig.call(), Call::Delete(content.store.expect("a store")));
        // It couldn't be deleted before the app ended. The next start tries again, but only once
        // Combine's own page is there.
        let rig = rig.restarted();
        rig.open("p", 1);
        assert_eq!(rig.state(), PageState::Waiting);
        rig.service.app_loaded();
        assert_eq!(rig.call(), Call::Delete(content.store.expect("a store")));
    }

    #[test]
    fn a_list_that_is_not_whole_removes_no_data() {
        let mut rig = Rig::new();
        rig.shown("one", &[]);
        let list = |error: Option<&str>| {
            FromHost::Panels(Panels {
                request: None,
                space: page("p").space,
                panels: Vec::new(),
                closed: Vec::new(),
                skipped: Vec::new(),
                error: error.map(str::to_owned),
            })
        };
        rig.say(list(Some("still loading")));
        rig.service.app_loaded();
        assert!(matches!(rig.call(), Call::Close(_)));
        rig.open("p", 2);
        assert!(matches!(rig.state(), PageState::Loading { .. }));
        rig.say(list(None));
        assert_eq!(rig.call(), Call::Delete(rig.store));
    }

    #[test]
    fn a_crashed_page_waits_and_needs_no_host_to_start_again() {
        let text = "no rules".to_owned();
        for (error, problem) in [
            (
                OpenError::NotEnforced(text.clone()),
                Problem::NotEnforced { text },
            ),
            (OpenError::Slow, Problem::Slow),
        ] {
            let mut rig = Rig::new();
            let view = rig.shown("one", &[]);
            rig.disconnect();
            rig.view(view, ViewEvent::Crashed);
            assert_eq!(rig.state(), PageState::Crashed);
            assert_eq!(rig.call(), Call::Close(view));
            rig.service.reload(page("p"), 1);
            let (view, _) = rig.opened();
            assert_eq!(rig.state(), loading(&version("one", &[]), &[]));
            rig.view(view, ViewEvent::NotOpened(error));
            assert_eq!(rig.state(), PageState::Failed { problem });
        }
    }

    #[test]
    fn another_tile_gets_the_page_as_it_is_and_what_it_said() {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let line = ConsoleLine::new(Level::Log, "hello".to_owned(), None, None);
        rig.view(view, ViewEvent::Title("T".to_owned()));
        rig.view(view, ViewEvent::Console(line.clone()));
        let title = PageState::Title {
            title: "T".to_owned(),
        };
        assert_eq!(rig.state(), title);
        assert_eq!(rig.state(), PageState::Console { line: line.clone() });
        rig.open("p", 2);
        assert!(matches!(rig.call(), Call::Place(_)));
        assert_eq!(rig.call(), Call::Show(view, true));
        assert_eq!(rig.state(), loaded(&version("one", &[]), &[]));
        assert_eq!(rig.state(), title);
        let event = rig.event();
        assert_eq!(
            (event.opened, event.event),
            (2, PageState::Console { line })
        );
        // The first tile ends after the second took the page over.
        rig.service.drop_page(page("p"), 1);
        rig.service.show(page("p"), 2, false);
        assert_eq!(rig.call(), Call::Show(view, false));
    }

    #[test]
    fn an_app_that_can_show_no_page_says_why() {
        let rig = Rig::with(Some(NotSupported::System { needs: 14, has: 13 }));
        rig.open("p", 1);
        let why = NotSupported::System { needs: 14, has: 13 };
        let problem = Problem::NotSupported { why };
        assert_eq!(rig.state(), PageState::Failed { problem });
        rig.connect(1);
        rig.list(&[("p", "v1", &[], "key")]);
        rig.service.clear(page("p")).unwrap();
        assert_eq!(rig.state(), PageState::Cleared);
        assert!(rig.asked_nothing());
    }

    /// Brings the rest of a page whose list was asked for, and gives its view once it loaded.
    fn brought(rig: &mut Rig, text: &str, new: bool) -> ViewId {
        let v = version(text, &[]);
        rig.answer_list(&v, &[], &[("index.html", text)]);
        if new {
            rig.answer_file(text);
        }
        let (view, content) = rig.opened();
        assert_eq!(content.resume, None, "it starts anew");
        rig.view(view, ViewEvent::Loaded);
        let mut state = rig.state();
        if state == loading(&v, &[]) {
            // A notice didn't name its sites; its files did.
            state = rig.state();
        }
        assert_eq!(state, loaded(&v, &[]));
        view
    }

    #[test]
    fn a_denied_plugin_page_closes_for_good() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let v1 = version("one", &[]);
        rig.changed("p", Some(&v1), false);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::NotAllowed);
        // Denied again while its files come: what still arrives opens nothing.
        let v2 = version("two", &[]);
        rig.edition = Some("e2".to_owned());
        rig.changed("p", Some(&v2), true);
        assert_eq!(rig.state(), loading_unnamed(&v2));
        rig.answer_list(&v2, &[], &[("index.html", "two")]);
        assert_eq!(rig.state(), loading(&v2, &[]));
        rig.changed("p", Some(&v2), false);
        assert_eq!(rig.state(), PageState::NotAllowed);
        rig.answer_file("two");
        rig.service.reload(page("p"), 1);
        rig.service.show(page("p"), 1, false);
        // The last call is dealt with after all of it.
        assert_eq!(rig.service.clear(page("p")), Ok(()));
        assert_eq!(rig.call(), Call::Delete(rig.store));
        assert!(rig.calls_nothing());
        assert!(rig.asked_nothing());
    }

    #[test]
    fn a_page_denied_while_away_closes() {
        for by_list in [true, false] {
            let mut rig = Rig::new();
            let view = rig.shown_plugins("one", "e1");
            let v1 = version("one", &[]);
            rig.disconnect();
            rig.service.show(page("p"), 1, false);
            assert_eq!(rig.call(), Call::Show(view, false), "it runs on");
            rig.connect(2);
            if by_list {
                rig.list_with(&[("p", &v1, &[], "key")], |panel| {
                    if let Some(page) = &mut panel.page {
                        page.ask = Some(combine_protocol::PageAskReason::Panel);
                    }
                });
            } else {
                rig.refuse(ErrorCode::NotApproved);
            }
            assert_eq!(rig.call(), Call::Close(view));
            assert_eq!(rig.state(), PageState::NotAllowed);
            assert!(rig.calls_nothing());
        }
    }

    /// Neither the same files nor the keyboard in the page keep a view of the install before.
    #[test]
    fn an_update_never_keeps_the_old_view() {
        for (text, by_list) in [("one", true), ("one", false), ("two", true), ("two", false)] {
            let mut rig = Rig::new();
            let old = rig.shown_plugins("one", "e1");
            rig.view(old, ViewEvent::Keyboard(true));
            let v = version(text, &[]);
            rig.edition = Some("e2".to_owned());
            if by_list {
                rig.list(&[("p", &v, &[], "key")]);
            } else {
                rig.changed("p", Some(&v), true);
            }
            assert_eq!(rig.call(), Call::Close(old), "{text}, {by_list}");
            assert!(matches!(rig.state(), PageState::Loading { .. }));
            if !by_list {
                rig.answer_list(&v, &[], &[("index.html", text)]);
                if text == "two" {
                    // The list names the sites of the new version, which are none.
                    assert_eq!(rig.state(), loading(&v, &[]));
                    rig.answer_file(text);
                }
                let (_, content) = rig.opened();
                assert_eq!(content.resume, None);
            } else {
                brought(&mut rig, text, text == "two");
            }
            assert!(rig.leaves.try_recv().is_err(), "it was offered as newer");
        }
    }

    /// It happened while the host was away: the answer to the app's question tells.
    #[test]
    fn an_update_while_the_host_was_away_closes_the_old_view_too() {
        let mut rig = Rig::new();
        let old = rig.shown_plugins("one", "e1");
        rig.disconnect();
        rig.connect(2);
        rig.edition = Some("e2".to_owned());
        rig.answer_list(&version("one", &[]), &[], &[("index.html", "one")]);
        assert_eq!(rig.call(), Call::Close(old));
        let (_, content) = rig.opened();
        assert_eq!(content.store, Some(rig.store), "its data stays");
    }

    /// The app watches another space, so no list comes: only the notice does.
    #[test]
    fn an_update_in_a_space_not_watched_closes_the_hidden_page() {
        let mut rig = Rig::new();
        let old = rig.shown_plugins("one", "e1");
        rig.service.show(page("p"), 1, false);
        assert_eq!(rig.call(), Call::Show(old, false));
        rig.edition = Some("e2".to_owned());
        rig.changed("p", Some(&version("one", &[])), false);
        assert_eq!(rig.call(), Call::Close(old));
        assert_eq!(rig.state(), PageState::NotAllowed);
        rig.changed("p", Some(&version("one", &[])), true);
        rig.answer_list(&version("one", &[]), &[], &[("index.html", "one")]);
        let (new, _) = rig.opened();
        assert_ne!(new, old);
    }

    fn unresolved(rig: &Rig, state: PanelState) {
        rig.list_with(&[("p", &version("one", &[]), &[], "key")], |panel| {
            panel.state = state;
            panel.page = None;
        });
    }

    #[test]
    fn an_unresolved_plugin_keeps_its_store() {
        // The daemon started again and doesn't know the type yet.
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.disconnect();
        rig.connect(2);
        rig.refuse(ErrorCode::InvalidRequest);
        unresolved(&rig, PanelState::Validating);
        thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
        assert!(rig.calls_nothing(), "it stays as it was");
        assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
        rig.changed("p", Some(&version("one", &[])), true);
        assert_eq!(rig.state(), PageState::Unsettled { unsettled: false });
        // The plugin is uninstalled.
        unresolved(&rig, PanelState::Failed);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::NotAllowed);
        assert!(rig.calls_nothing(), "its data stays");
        // It is installed again, and the page finds its data.
        rig.edition = Some("e2".to_owned());
        rig.list(&[("p", &version("one", &[]), &[], "key")]);
        assert_eq!(rig.state(), loading(&version("one", &[]), &[]));
        let store = rig.store;
        brought(&mut rig, "one", false);
        assert_eq!(rig.store, store);
        // The panel is removed.
        rig.list(&[]);
        assert!(matches!(rig.call(), Call::Close(_)));
        assert_eq!(rig.call(), Call::Delete(store));
    }

    /// Of whatever install: after a restart the host can't name the one there was.
    #[test]
    fn a_page_nobody_can_tell_of_stays_as_it_is_and_opens_nowhere() {
        let v1 = version("one", &[]);
        for edition in ["e1", "e2"] {
            let mut rig = Rig::new();
            let view = rig.shown_plugins("one", "e1");
            rig.unsettled(edition);
            thread::sleep(CONFIRM_WITHIN + Duration::from_millis(300));
            assert!(rig.calls_nothing());
            assert!(rig.asked_nothing());
            assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
            rig.changed("p", Some(&v1), true);
            assert_eq!(rig.state(), PageState::Unsettled { unsettled: false });
            rig.service.show(page("p"), 1, false);
            assert_eq!(rig.call(), Call::Show(view, false));
            assert!(rig.calls_nothing());
            rig.unsettled(edition);
            assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
            rig.changed("p", Some(&v1), false);
            assert_eq!(rig.call(), Call::Close(view));
            assert_eq!(rig.state(), PageState::NotAllowed);
            assert_eq!(rig.state(), PageState::Unsettled { unsettled: false });
            rig.unsettled(edition);
            assert_eq!(rig.state(), PageState::Waiting);
            assert!(rig.calls_nothing());
            assert!(rig.asked_nothing());
        }
    }

    /// The panel is gone, which the notice says by naming no install.
    #[test]
    fn a_plugin_page_that_is_gone_closes_at_once() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.edition = None;
        rig.changed("p", None, false);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::NotAllowed);
        // No list comes of a space that isn't watched, so the notice ends its store too.
        assert_eq!(rig.call(), Call::Delete(rig.store));
        // Another panel with its name and owner starts with nothing.
        let before = rig.store;
        rig.edition = Some("e1".to_owned());
        rig.changed("p", Some(&version("one", &[])), true);
        assert_eq!(rig.state(), loading_unnamed(&version("one", &[])));
        brought(&mut rig, "one", false);
        assert_ne!(rig.store, before);
    }

    /// Nothing but what is stored tells then that the page was a plugin's.
    #[test]
    fn a_plugin_page_that_is_gone_leaves_no_store_after_a_restart_or_a_close() {
        for restart in [true, false] {
            let mut rig = Rig::new();
            let view = rig.shown_plugins("one", "e1");
            let store = rig.store;
            if restart {
                rig = rig.restarted();
                rig.service.app_loaded();
                rig.connect(1);
            } else {
                rig.say(FromHost::Panels(Panels {
                    request: None,
                    space: page("p").space,
                    panels: Vec::new(),
                    closed: vec![ClosedPanel {
                        id: "p".to_owned(),
                        title: None,
                        renderer: Renderer::Records,
                    }],
                    skipped: Vec::new(),
                    error: None,
                }));
                assert_eq!(rig.call(), Call::Close(view));
                assert_eq!(rig.state(), PageState::NotAllowed);
                rig.service.drop_page(page("p"), 1);
            }
            assert!(rig.calls_nothing(), "its data stays");
            rig.edition = None;
            rig.changed("p", None, false);
            assert_eq!(rig.call(), Call::Delete(store), "restart: {restart}");
        }
    }

    #[test]
    fn an_ordinary_page_that_was_not_read_keeps_its_store() {
        let mut rig = Rig::new();
        rig.shown("one", &[]);
        let store = rig.store;
        rig.changed("p", None, false);
        assert!(rig.calls_nothing());
        // As a Combine without the mark wrote it.
        let written = std::fs::read_to_string(rig.stores_file()).unwrap();
        assert!(!written.contains("plugin"));
        let mut rig = rig.restarted();
        rig.service.app_loaded();
        rig.connect(1);
        rig.changed("p", None, false);
        assert!(rig.calls_nothing());
        let v1 = version("one", &[]);
        rig.changed("p", Some(&v1), true);
        rig.open("p", 1);
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.opened();
        assert_eq!(rig.store, store);
    }

    /// The files it crashed with are still here, and the tile asks for them at once.
    #[test]
    fn a_crashed_plugin_page_starts_again_only_when_it_may() {
        let v1 = version("one", &[]);
        for (away, allowed) in [(false, true), (false, false), (true, true), (true, false)] {
            let mut rig = Rig::new();
            let view = rig.shown_plugins("one", "e1");
            if away {
                rig.disconnect();
            } else {
                rig.unsettled("e1");
                assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
            }
            rig.view(view, ViewEvent::Crashed);
            assert_eq!(rig.state(), PageState::Crashed);
            assert_eq!(rig.call(), Call::Close(view));
            rig.service.reload(page("p"), 1);
            assert_eq!(rig.state(), PageState::Waiting);
            if !away {
                assert_eq!(rig.state(), PageState::Unsettled { unsettled: false });
            }
            rig.service.reload(page("p"), 1);
            assert!(rig.calls_nothing(), "away: {away}");
            assert!(rig.asked_nothing());
            if away {
                rig.connect(2);
                assert_eq!(rig.state(), loading_unnamed(&v1));
            }
            if !allowed {
                rig.changed("p", Some(&v1), false);
                assert_eq!(rig.state(), PageState::NotAllowed);
                rig.service.reload(page("p"), 1);
                assert!(rig.calls_nothing());
                continue;
            }
            if !away {
                rig.changed("p", Some(&v1), true);
                assert_eq!(rig.state(), loading_unnamed(&v1));
            }
            brought(&mut rig, "one", false);
        }
        // With the host's word it needs nothing more.
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.view(view, ViewEvent::Crashed);
        assert_eq!(rig.state(), PageState::Crashed);
        assert_eq!(rig.call(), Call::Close(view));
        rig.service.reload(page("p"), 1);
        rig.opened();
        assert!(rig.asked_nothing());
    }

    #[test]
    fn a_tile_hears_that_nobody_can_tell_of_its_page() {
        let unsettled = |unsettled| PageState::Unsettled { unsettled };
        let v1 = version("one", &[]);
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.unsettled("e1");
        rig.unsettled("e1");
        assert_eq!(rig.state(), unsettled(true));
        // Another tile that takes the page over hears it too.
        rig.open("p", 2);
        assert_eq!(rig.state(), loaded(&v1, &[]));
        assert_eq!(rig.state(), unsettled(true));
        rig.changed("p", Some(&v1), true);
        assert_eq!(rig.state(), unsettled(false));
        // The host may say so to a question as well, here after a new connection.
        rig.disconnect();
        rig.connect(2);
        rig.refuse(ErrorCode::InvalidRequest);
        assert_eq!(rig.state(), unsettled(true));
        rig.disconnect();
        assert_eq!(rig.state(), unsettled(false));
        rig.connect(3);
        rig.refuse(ErrorCode::InvalidRequest);
        assert_eq!(rig.state(), unsettled(true));
        rig.changed("p", Some(&v1), false);
        assert_eq!(rig.state(), PageState::NotAllowed);
        assert_eq!(rig.state(), unsettled(false));
        assert!(matches!(rig.call(), Call::Place(_)));
        assert_eq!(rig.call(), Call::Show(view, true));
        assert_eq!(rig.call(), Call::Close(view));
    }

    #[test]
    fn a_plugin_pages_store_follows_its_owner() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let (v1, first) = (version("one", &[]), rig.store);
        // Another major or type is another key.
        rig.key = "another".to_owned();
        rig.edition = Some("e2".to_owned());
        rig.list(&[("p", &v1, &[], "another")]);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), loading(&v1, &[]));
        assert_eq!(rig.call(), Call::Delete(first));
        let view = brought(&mut rig, "one", false);
        let second = rig.store;
        assert_ne!(second, first);
        // Clear page data empties the browser's part, and asks nothing of the host.
        assert_eq!(rig.service.clear(page("p")), Ok(()));
        assert_eq!(rig.state(), PageState::Cleared);
        assert_eq!(rig.call(), Call::Close(view));
        let (view, _) = rig.opened();
        let third = rig.store;
        assert_ne!(third, second);
        assert_eq!(rig.call(), Call::Delete(second));
        assert!(rig.no_data());
        // The panel is removed.
        rig.list(&[]);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.call(), Call::Delete(third));
    }

    #[test]
    fn an_absent_host_opens_no_page() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.disconnect();
        rig.service.show(page("p"), 1, false);
        assert_eq!(rig.call(), Call::Show(view, false), "an open page stays");
        assert!(rig.calls_nothing());
        // Its tile is gone, and with it the view. The files are still in the cache.
        rig.service.drop_page(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        rig.open("p", 2);
        assert_eq!(rig.state(), PageState::Waiting);
        assert!(rig.calls_nothing());
        rig.connect(2);
        assert_eq!(rig.state(), loading_unnamed(&version("one", &[])));
        rig.answer_list(&version("one", &[]), &[], &[("index.html", "one")]);
        rig.opened();
    }

    #[test]
    fn a_plugin_page_with_a_site_is_refused() {
        let sites = ["a.example"];
        let v = version("one", &sites);
        let failed = |state: PageState| {
            assert!(
                matches!(&state, PageState::Failed { problem: Problem::Page { text } }
                    if text == PLUGIN_SITES),
                "{state:?}"
            );
        };
        // In the list.
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.list(&[("p", &v, &sites, "key")]);
        assert_eq!(rig.call(), Call::Close(view));
        failed(rig.state());
        rig.service.reload(page("p"), 1);
        rig.changed("p", Some(&v), true);
        assert_eq!(rig.service.clear(page("p")), Ok(()));
        assert!(rig.asked_nothing());
        // In the answer with the files.
        let mut rig = Rig::new();
        rig.edition = Some("e1".to_owned());
        rig.connect(1);
        rig.changed("p", Some(&v), true);
        rig.open("p", 1);
        assert_eq!(rig.state(), loading_unnamed(&v));
        rig.answer_list(&v, &sites, &[("index.html", "one")]);
        failed(rig.state());
        assert!(rig.calls_nothing());
        assert!(rig.asked_nothing());
    }

    #[test]
    fn a_plugin_pages_data_is_asked_for_by_its_install() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.view(
            view,
            ViewEvent::Asked {
                call: 1,
                ask: sdk::Ask::Load,
            },
        );
        assert_eq!(rig.data().1, "p key e1");
    }

    /// Lists the page as one that may select these keys.
    fn selects(rig: &Rig, keys: &[&str]) {
        rig.list_with(&[("p", &version("one", &[]), &[], "key")], |panel| {
            let page = panel.page.as_mut().unwrap().plugin.as_mut().unwrap();
            page.selects = keys.iter().map(|key| (*key).to_owned()).collect();
        });
    }

    #[test]
    fn a_document_that_was_replaced_does_nothing_more() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let acts = |rig: &Rig, act, document, number| rig.acts(view, act, document, Some(number));
        let pick = |call| {
            let (key, value) = ("issue".to_owned(), None);
            let pick = Pick { key, value };
            Act::Select { call, pick }
        };
        let view = view.0;
        let is = |document| PageState::Document { view, document };
        selects(&rig, &["issue"]);
        rig.view(ViewId(view), ViewEvent::Document(1));
        assert_eq!(rig.state(), is(1));
        rig.view(ViewId(view), ViewEvent::Document(2));
        assert_eq!(rig.state(), is(2));
        acts(&rig, pick(1), 1, 1);
        acts(&rig, Act::Refresh, 1, 2);
        let Call::Answer(_, 1, Err(why)) = rig.call() else {
            panic!("no refusal");
        };
        assert_eq!(why.code, "dropped");
        // The word of a new document may wait behind what it asks, and is then no news.
        let waits = rig.held.lock().unwrap();
        let title = "waits".to_owned();
        rig.view(ViewId(view), ViewEvent::Pressed);
        rig.view(ViewId(view), ViewEvent::Document(3));
        acts(&rig, pick(2), 3, 3);
        rig.view(ViewId(view), ViewEvent::Title(title.clone()));
        drop(waits);
        let by = |document| Asker {
            view,
            document,
            watch: 0,
        };
        assert_eq!(rig.state(), PageState::Pressed);
        assert_eq!(rig.state(), is(3));
        let (key, value) = ("issue".to_owned(), None);
        let (by, call) = (by(3), 2);
        let select = PageState::Select {
            by,
            call,
            key,
            value,
        };
        assert_eq!(rig.state(), select);
        assert_eq!(rig.state(), PageState::Title { title });
    }

    /// The word of a document waits behind what the user's input asks for, and that mustn't pass it.
    #[test]
    fn what_waits_as_another_document_comes_is_dropped() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        selects(&rig, &["issue"]);
        rig.view(view, ViewEvent::Document(1));
        assert!(matches!(rig.state(), PageState::Document { .. }));
        let waits = rig.held.lock().unwrap();
        rig.view(view, ViewEvent::Pressed);
        let (key, value) = ("issue".to_owned(), None);
        let pick = Pick { key, value };
        rig.acts(view, Act::Select { call: 1, pick }, 1, Some(1));
        rig.acts(view, Act::Refresh, 1, Some(2));
        rig.view(view, ViewEvent::Document(2));
        drop(waits);
        assert_eq!(rig.state(), PageState::Pressed);
        let next = PageState::Document {
            view: view.0,
            document: 2,
        };
        assert_eq!(rig.state(), next);
        let Call::Answer(_, 1, Err(why)) = rig.call() else {
            panic!("no refusal");
        };
        assert_eq!(why.code, "dropped");
        rig.view(view, ViewEvent::Pressed);
        assert_eq!(rig.state(), PageState::Pressed);
    }

    /// The window goes from space A to B and back to A, while what the page wanted in the first
    /// watch waits.
    #[test]
    fn what_waits_keeps_the_watch_it_was_asked_in() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        selects(&rig, &["issue"]);
        rig.service.watch(1);
        let waits = rig.held.lock().unwrap();
        rig.view(view, ViewEvent::Pressed);
        rig.acts(view, Act::Refresh, 0, Some(1));
        let (key, value) = ("issue".to_owned(), None);
        let pick = Pick { key, value };
        rig.acts(view, Act::Select { call: 1, pick }, 0, Some(1));
        rig.service.watch(2);
        rig.service.watch(3);
        drop(waits);
        assert_eq!(rig.state(), PageState::Pressed);
        let watch = |state| match state {
            PageState::Refresh { by } | PageState::Select { by, .. } => by.watch,
            other => panic!("{other:?}"),
        };
        assert_eq!((watch(rig.state()), watch(rig.state())), (1, 1));
        rig.acts(view, Act::Refresh, 0, Some(2));
        assert_eq!(watch(rig.state()), 3);
        // One that arrives late changes nothing.
        rig.service.watch(2);
        assert_eq!(rig.engine.watch(), 3);
        // Combine's own page counts from the start again.
        rig.service.app_loaded();
        assert_eq!(rig.engine.watch(), 0);
        rig.service.watch(1);
        assert_eq!(rig.engine.watch(), 1);
    }

    #[test]
    fn the_window_hears_which_view_a_page_loads_in() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        rig.service.reload(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        let Call::Open(next) = rig.call() else {
            panic!("not opened");
        };
        let loads = rig.any_event().event;
        assert!(
            next > view && matches!(loads, PageState::Loading { view, .. } if view == Some(next.0)),
            "{loads:?}"
        );
    }

    #[test]
    fn a_pressed_refresh_runs_once_and_says_why_it_cant() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let press = |rig: &Rig, number| {
            rig.acts(view, Act::Refresh, 0, Some(number));
        };
        let by = Asker {
            view: view.0,
            document: 0,
            watch: 0,
        };
        let title = |rig: &Rig, title: &str| {
            let title = title.to_owned();
            rig.view(view, ViewEvent::Title(title.clone()));
            assert_eq!(rig.state(), PageState::Title { title });
        };
        press(&rig, 1);
        assert_eq!(rig.state(), PageState::Refresh { by });
        // Again after the same press, it is as one that the page makes by itself.
        press(&rig, 1);
        title(&rig, "nothing");
        press(&rig, 2);
        assert_eq!(rig.state(), PageState::Refresh { by });
        rig.disconnect();
        press(&rig, 3);
        let PageState::Console { line } = rig.state() else {
            panic!("no line");
        };
        assert!(line.text.starts_with("combine.refresh: "), "{}", line.text);
        press(&rig, 3);
        title(&rig, "one line");
    }

    #[test]
    fn an_ask_uses_the_users_input_up() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let act = |rig: &Rig, act, number: Option<u64>| {
            let gesture = number.map(|number| Gesture { number, view });
            let document = 0;
            let acts = ViewEvent::Acts {
                act,
                document,
                watch: 0,
                gesture,
            };
            rig.view(view, acts);
        };
        let ask = |rig: &Rig, call, label: &str, number| {
            let (label, text) = (label.to_owned(), "calls\nwrite".to_owned());
            let about = About { label, text };
            act(rig, Act::Ask { call, about }, number);
        };
        let refused = |rig: &Rig, call: u64, code: &str| match rig.call() {
            Call::Answer(to, of, Err(why)) => assert_eq!((to, of, why.code), (view, call, code)),
            other => panic!("{code}: {other:?}"),
        };
        ask(&rig, 1, "save", None);
        refused(&rig, 1, "no_gesture");
        // One that can't go in the box leaves the input for the next.
        ask(&rig, 2, "", Some(1));
        refused(&rig, 2, "empty");
        // The user has gone on to a terminal.
        ask(&rig, 2, "save", Some(1));
        refused(&rig, 2, "busy");
        rig.view(view, ViewEvent::Keyboard(true));
        ask(&rig, 3, "@save", Some(1));
        let asked = PageState::Ask {
            by: Asker {
                view: view.0,
                document: 0,
                watch: 0,
            },
            call: 3,
            label: "\\u0040save".to_owned(),
            text: "calls\nwrite".to_owned(),
        };
        assert_eq!(rig.state(), asked);
        assert!(rig.calls_nothing());
        ask(&rig, 4, "save", Some(1));
        refused(&rig, 4, "no_gesture");
        let (why, text) = (WhyUndone::Busy, "a draft".to_owned());
        rig.service
            .acted(page("p"), 1, view, 3, Err(Undone { why, text }));
        refused(&rig, 3, "busy");
        // A refresh needs another one too, to be more than what a page does by itself.
        act(&rig, Act::Refresh, Some(1));
        ask(&rig, 5, "again", Some(2));
        assert!(matches!(rig.state(), PageState::Ask { call: 5, .. }));
        rig.unsettled("e1");
        assert_eq!(rig.state(), PageState::Unsettled { unsettled: true });
        ask(&rig, 6, "save", Some(3));
        refused(&rig, 6, "unsettled");
        rig.disconnect();
        ask(&rig, 7, "save", Some(3));
        refused(&rig, 7, "offline");
    }

    #[test]
    fn a_page_sets_only_its_keys() {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        let v1 = version("one", &[]);
        let list = |rig: &Rig, selects: &[&str], follows: &[&str]| {
            let owned = |keys: &[&str]| keys.iter().map(|key| (*key).to_owned()).collect();
            rig.list_with(&[("p", &v1, &[], "key")], |panel| {
                let page = panel.page.as_mut().unwrap().plugin.as_mut().unwrap();
                (page.selects, page.follows) = (owned(selects), owned(follows));
            });
        };
        let gesture = Some(1);
        let ask = |rig: &Rig, call, key: &str, value: Option<&str>, gesture| {
            let (key, value) = (key.to_owned(), value.map(str::to_owned));
            let pick = Pick { key, value };
            let act = Act::Select { call, pick };
            rig.acts(view, act, 1, gesture);
        };
        let refused = |rig: &Rig, call: u64, code: &str| match rig.call() {
            Call::Answer(to, of, Err(why)) => {
                assert_eq!((to, of, why.code), (view, call, code));
            }
            other => panic!("{code}: {other:?}"),
        };
        list(&rig, &["issue", "file"], &["file"]);
        rig.service.watch(3);
        rig.view(view, ViewEvent::Document(1));
        ask(&rig, 1, "issue", Some(r#"{"id":1.0}"#), gesture);
        let select = |call, value: Option<&str>| PageState::Select {
            by: Asker {
                view: view.0,
                document: 1,
                watch: 3,
            },
            call,
            key: "issue".to_owned(),
            value: value.map(str::to_owned),
        };
        // Its document is new to the window.
        let document = PageState::Document {
            view: view.0,
            document: 1,
        };
        assert_eq!(rig.state(), document);
        assert_eq!(rig.state(), select(1, Some(r#"{"id":1.0}"#)));
        assert!(rig.calls_nothing());
        ask(&rig, 2, "issue", None, gesture);
        assert_eq!(rig.state(), select(2, None));
        // What came of it, for that very view alone.
        let tell = |view, call, done| rig.service.acted(page("p"), 1, view, call, done);
        tell(ViewId(view.0 + 1), 1, Ok(()));
        tell(view, 1, Ok(()));
        assert_eq!(rig.call(), Call::Answer(view, 1, Ok(None)));
        let (why, text) = (WhyUndone::Refused, "not an issue".to_owned());
        tell(view, 2, Err(Undone { why, text }));
        refused(&rig, 2, "refused");

        // Another key, no input of the user's, and too much.
        ask(&rig, 3, "team", Some("1"), gesture);
        refused(&rig, 3, "not_declared");
        ask(&rig, 4, "issue", Some("1"), None);
        refused(&rig, 4, "no_gesture");
        let long = format!("\"{}\"", "x".repeat(SELECTION_MAX - 1));
        ask(&rig, 5, "issue", Some(&long), gesture);
        refused(&rig, 5, "too_large");

        // It is told of the keys it follows, and of no other.
        let mut number = 0;
        let mut select = |values: &[(&str, &str)]| {
            number += 1;
            let values = values
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()));
            let PageRef { host, space, .. } = page("p");
            rig.service.selection(host, space, values.collect(), number);
        };
        let told = |rig: &Rig| {
            let (to, (_, text)) = rig
                .selections
                .recv_timeout(CLEAR_WAIT)
                .expect("a selection");
            assert_eq!(to, view);
            serde_json::from_str::<serde_json::Value>(&text).unwrap()["values"].take()
        };
        while rig.selections.try_recv().is_ok() {}
        select(&[("issue", "1"), ("file", r#""a""#)]);
        assert_eq!(told(&rig), serde_json::json!({"file": "a"}));
        select(&[("issue", "2"), ("file", r#""a""#)]);
        select(&[("issue", "2")]);
        assert_eq!(told(&rig), serde_json::json!({"file": null}));
        // What it selected comes with the answer: what the window said before that.
        select(&[("file", "1")]);
        tell(view, 1, Ok(()));
        let Call::Answer(to, 1, Ok(Some(now))) = rig.call() else {
            panic!("no answer with what is selected");
        };
        assert_eq!(to, view);
        assert!(now.ends_with(r#""values":{"file":1}}"#), "{now}");
        assert_eq!(told(&rig), serde_json::json!({"file": 1}));

        // The host can't tell whether it may run, or is away.
        rig.unsettled("e1");
        ask(&rig, 6, "issue", Some("1"), gesture);
        refused(&rig, 6, "unsettled");
        rig.disconnect();
        ask(&rig, 7, "issue", Some("1"), gesture);
        refused(&rig, 7, "offline");
    }

    /// What the host says is wrong with the copy it keeps reaches the tile.
    #[test]
    fn a_damaged_copy_of_a_plugin_page_says_so() {
        let mut rig = Rig::new();
        rig.edition = Some("e1".to_owned());
        let v1 = version("one", &[]);
        rig.connect(1);
        rig.list(&[("p", &v1, &[], "key")]);
        rig.open("p", 1);
        assert_eq!(rig.state(), loading(&v1, &[]));
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        rig.refuse(ErrorCode::PageProblem);
        let text = "refused".to_owned();
        let problem = Problem::Page { text };
        assert_eq!(rig.state(), PageState::Failed { problem });
    }
}

//! What pages need from a web engine, in words of neither the engine nor the platform.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{AppAddress, PageHosts, PageScheme};
use serde::{Deserialize, Serialize};

use super::address::{PageKey, StoreId};
use super::console::ConsoleLine;
use super::hold::Hold;
use super::results::News;
use super::sdk::{Act, Answer, Ask, Feed, Saves, Theme};
use super::serve::PageFolder;

/// One native view. Never used again, so that what a replaced view still says can be told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(pub u64);

/// How long after the user's input a page may do what it may do only then.
pub const GESTURE: Duration = Duration::from_secs(1);

/// A press or a key of the user's in the page of `view` (`gesture.rs`). Each view numbers its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Gesture {
    pub number: u64,
    pub view: ViewId,
}

/// Where a page is drawn, in the CSS pixels of Combine's own page, and whether it lies under that
/// page, because something of Combine's is over it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Deserialize)]
pub struct Place {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    #[serde(default)]
    pub under: bool,
}

impl Place {
    /// A place a view can have. A number that isn't one would end up in the window's geometry.
    pub fn is_sound(&self) -> bool {
        let numbers = [self.x, self.y, self.width, self.height];
        numbers
            .iter()
            .all(|n| n.is_finite() && n.abs() <= 100_000.0)
            && self.width >= 0.0
            && self.height >= 0.0
    }
}

/// One version of a page, whole.
#[derive(Debug, Clone)]
pub struct PageContent {
    pub key: PageKey,
    /// Where its data is kept. None for an agent's test copy, which keeps nothing.
    pub store: Option<StoreId>,
    pub hosts: PageHosts,
    pub files: PageFolder,
    /// Where `combine.save` puts what it is given. The view the user sees saves on the host; any
    /// other view of the page must not.
    pub saves: Saves,
    /// Whether it has the data of a panel, and what that is as it starts.
    pub feed: Feed,
    pub news: News,
    /// What is selected as it starts, of the keys it may know.
    pub selection: News,
    /// The view, closed just before, whose scroll position this one starts at.
    pub resume: Option<ViewId>,
    /// The appearance a test copy is shown in.
    pub scheme: PageScheme,
}

impl PageContent {
    /// Whether this is an agent's test copy, and not the page the user has open. A copy is hidden,
    /// starts empty, and must change nothing that is the shown page's.
    pub fn is_copy(&self) -> bool {
        self.store.is_none()
    }
}

/// A picture of a page, as a JPEG.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// Takes what came of a picture. It may never be called, when the view ends first.
pub type PictureTaken = Box<dyn FnOnce(Option<Picture>) + Send>;

/// Hears once what became of one wish to show a test copy live, or to show none: whether that copy is at
/// that very place now. When not, none is shown, unless a later wish has it so. One that is lost says no.
pub struct InSight(Option<Box<dyn FnOnce(bool) + Send>>);

impl InSight {
    pub fn new(hears: impl FnOnce(bool) + Send + 'static) -> InSight {
        InSight(Some(Box::new(hears)))
    }

    pub fn say(mut self, live: bool) {
        if let Some(hears) = self.0.take() {
            hears(live);
        }
    }
}

impl Drop for InSight {
    fn drop(&mut self) {
        if let Some(hears) = self.0.take() {
            hears(false);
        }
    }
}

/// Why this app can't show any page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum NotSupported {
    /// No engine for this platform.
    Platform,
    /// The system is older than the one the page's own data store needs.
    System { needs: u32, has: u32 },
}

/// [`OpenError::Slow`] in words, for an agent.
pub const TOO_SLOW: &str = "the page took too long to start";

/// Why the engine didn't open a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The page couldn't be held to its sites, so it wasn't loaded at all.
    NotEnforced(String),
    /// It took too long to start, and nothing of it ran.
    Slow,
    Engine(String),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ViewEvent {
    Loaded,
    /// The view was never made; nothing of the page ran.
    NotOpened(OpenError),
    /// Its first file couldn't be shown.
    Failed(String),
    Title(String),
    Console(ConsoleLine),
    /// A link to an `https:` address was pressed. Nothing was opened.
    LinkPressed(String),
    Crashed,
    /// The page doesn't answer the user, or answers again.
    Hangs(bool),
    /// The user pressed the page, so it has the keyboard.
    Pressed,
    /// The user clicked or typed in the page.
    UserIn,
    /// The user pressed Escape and the page had no use for it: Combine has the keyboard.
    LeftByKey,
    /// The user or Combine gave the page the keyboard, or it has it no more.
    Keyboard(bool),
    /// The user scrolled over the page.
    Used,
    /// The page's script asks for its data. Answered with [`Engine::answer`].
    Asked {
        call: u64,
        ask: Ask,
    },
    /// Another document is in the view, loaded by the page itself too: the one with this number.
    /// They are counted up.
    Document(u64),
    /// The page's script wants what depends on the user's input: the engine adds the gesture this
    /// came just after, if there is one. All but a refresh is answered with [`Engine::answer`].
    ///
    /// `document` is the one in the view that asks, as [`ViewEvent::Document`] numbers them, and
    /// `watch` the window's watch of a space at that moment. All of it is read where the page's
    /// message arrives, before this waits anywhere.
    Acts {
        act: Act,
        document: u64,
        watch: u64,
        gesture: Option<Gesture>,
    },
    /// What came of [`Engine::leave`]: the view is gone, or the user uses it.
    Gone(bool),
    /// Combine itself failed at something the page did. The view must be closed.
    Broke,
    /// The page went to an address that isn't its own, where the engine couldn't refuse it. The view
    /// must be closed.
    Strayed,
}

/// An app URL's page to be opened (#520): an ordinary web page of its own origin, with a store of
/// its own.
#[derive(Debug, Clone)]
pub struct AppContent {
    pub app: AppAddress,
    /// Where its data is kept. None for an agent's hidden page, which keeps nothing.
    pub store: Option<StoreId>,
    /// The address to start at, one of the app's.
    pub address: String,
    /// The appearance a hidden page is shown in.
    pub scheme: PageScheme,
}

impl AppContent {
    /// Whether this is an agent's hidden page, and not the user's tab, as of a page's copy.
    pub fn is_copy(&self) -> bool {
        self.store.is_none()
    }
}

/// Where an app URL's page is to go.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Go {
    Back,
    Forward,
    Reload,
    /// To this address, which is one of the app's.
    To(String),
}

/// Why an app URL's page wasn't loaded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LoadError {
    /// Nothing took the connection.
    NobodyAnswers,
    /// Its certificate isn't one this computer trusts.
    Certificate,
    Other(String),
}

/// What an app URL's view says beside what any page's does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AppEvent {
    /// What it shows now, and whether there is something before and after it. `new` when that was
    /// loaded, and not only its address changed.
    At {
        address: String,
        back: bool,
        forward: bool,
        new: bool,
        /// How what [`AppEngine::lead`] asked for last ended, if it did now.
        led: Option<Led>,
    },
    /// The address it was going to couldn't be loaded.
    NotLoaded { address: String, why: LoadError },
    /// What it was loading broke off after a part of it was shown.
    CutOff(String),
}

/// The end of one [`AppEngine::lead`], by its number.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Led {
    pub step: u64,
    /// False when it went nowhere: another site, a download, or the page went elsewhere first.
    pub there: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    View(ViewId, ViewEvent),
    App(ViewId, AppEvent),
    /// A view of [`Engine::close`] is gone, and nothing of it runs any more.
    Closed(ViewId),
    /// A store of [`Engine::delete`] is gone, or couldn't be deleted.
    Deleted(StoreId, bool),
}

/// An event that a user's hand would make, at a point of the page as its scripts count.
#[derive(Debug, Clone, PartialEq)]
pub enum Input {
    Move {
        x: f64,
        y: f64,
    },
    /// Pressed and let go in one, so that nothing ends it in between: a button left down would
    /// have to be let go in a page that is the user's again.
    Click {
        x: f64,
        y: f64,
    },
    KeyDown(Key),
    KeyUp(Key),
    /// Written at the cursor, as an input method does it.
    Text(String),
    Scroll {
        x: f64,
        y: f64,
        dx: i32,
        dy: i32,
    },
}

/// A key of the keyboard.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Key {
    /// What it writes with the keys held beside it, and without them, Shift apart.
    pub characters: String,
    pub plain: String,
    /// Its place on the keyboard.
    pub code: u16,
    pub shift: bool,
    pub control: bool,
    pub option: bool,
    /// Only of a shortcut of Combine's own, in its own view: no page gets one.
    pub with_command: bool,
}

/// A script of ours (`steps/`) to be run in a page, with what it is told, as JSON.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Script {
    /// In a world of its own, which the page's scripts can't get at.
    Find(String),
    /// The same, for what changes something in the page. An engine that knows which document was
    /// guarded last does it in no other.
    Change(String),
    /// Among the page's own scripts.
    Guard(String),
}

/// Why an event wasn't made.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotMade {
    /// The system takes no such one, or the agent may do nothing any more.
    No,
    /// The page has another document than the one that was guarded.
    Replaced,
    /// Something came into the page that can't be guarded.
    Unguarded,
    /// The key is for the clipboard, as the user has set up their system.
    Clipboard,
    /// Nothing in the page takes a text where the cursor is, or has room for any of it.
    NotTaken,
    /// The cursor has left the field that the text is for.
    Moved,
    /// The page got the text and dealt with it itself. Nothing changed at the cursor, so whether it
    /// took the text can't be told.
    ByPage,
}

pub type InputMade = Box<dyn FnOnce(Result<(), NotMade>) + Send>;

/// Gets what a script gave, or None. It may never come, when the page ends or hangs.
pub type ScriptAnswer = Box<dyn FnOnce(Option<String>) + Send>;

/// When a view may end by itself for another version.
#[derive(Debug, Clone)]
pub struct Rested {
    /// For how long the user must not have used it.
    pub long: Duration,
    /// False once the other version may not take its place any more.
    pub due: Arc<AtomicBool>,
}

impl Rested {
    pub fn is_due(&self) -> bool {
        self.due.load(Ordering::SeqCst)
    }
}

/// Draws pages. Its calls return at once, from any thread, and are carried out in order; what
/// comes of them goes to the sender the engine was made with.
pub trait Engine: Send {
    /// Whether this app can show pages at all. Asked before anything else.
    fn supported(&self) -> Result<(), NotSupported>;
    /// Why this Combine may not touch what the pages keep, if so. Another one that runs has it, or
    /// may have it.
    fn refuses(&self) -> Option<String> {
        None
    }
    /// Whether the pages it opened go without the system engine's own sandbox. They are held to their
    /// sites all the same.
    fn unsandboxed(&self) -> bool {
        false
    }
    /// Makes a view and loads `content`'s `index.html` in it, or says why not. It never takes the
    /// keyboard.
    fn open(&self, view: ViewId, content: PageContent, place: Place, visible: bool);
    fn place(&self, view: ViewId, place: Place);
    /// A page that is hidden has the keyboard no more; Combine gets it.
    fn show(&self, view: ViewId, visible: bool);
    /// Gives the keyboard to a page, or with None to Combine's own. Only for what the user did.
    fn focus(&self, view: Option<ViewId>);
    /// Gives the keyboard to Combine's own page if the page of `view` has it.
    fn unfocus(&self, view: ViewId);
    /// Drops a view with everything that runs in it. An [`EngineEvent::Closed`] says when it is done.
    fn close(&self, view: ViewId);
    /// No view follows this one, which is closed. So nobody needs to know how far it was scrolled.
    fn forget(&self, _: ViewId) {}
    /// Ends a view that another version of its page takes the place of, and says so with
    /// [`ViewEvent::Gone`]. With `rested` only if that is still due, and the user doesn't have the
    /// keyboard in it and hasn't used it for that long. This is asked where their input arrives, so
    /// what they did last counts though the pages' thread hasn't heard of it. Without, the user
    /// asked for it: it is first asked where it is scrolled to now.
    fn leave(&self, view: ViewId, rested: Option<Rested>);
    /// Answers what the page of `view` asked.
    fn answer(&self, view: ViewId, call: u64, answer: Answer);
    /// Tells the page of `view` what is new of its panel's data.
    fn news(&self, view: ViewId, news: News);
    /// Tells the page of `view` what is selected now.
    fn selection(&self, view: ViewId, now: News);
    /// How Combine looks from now on, for the pages there are and those to come.
    fn theme(&self, theme: Theme);
    /// Takes a picture of what the view draws, and of nothing else on the screen.
    fn picture(&self, _: ViewId, taken: PictureTaken) {
        taken(None);
    }
    /// Shows a test copy itself at a place of Combine's page, scaled to it: under that page and over every
    /// other that lies there. The one that was shown is hidden in the same step. Its own page notices none
    /// of it, and nobody but the agent can use it. `turn` goes up with each wish, over all engines, and one
    /// that is older than the last does nothing. An engine that can't do it says so.
    fn show_live(&self, _: ViewId, _: Place, _turn: u64, in_sight: InSight) {
        in_sight.say(false);
    }
    /// Shows none any more, and says so once nothing is left of the last one, also when its page ended.
    fn hide_live(&self, _turn: u64, in_sight: InSight) {
        in_sight.say(false);
    }
    /// Names who holds the page. The user's own click or key in it ends that at once, also one of
    /// the last `alone`: what they did just before may not have been heard of where this is asked.
    fn hold(&self, _: ViewId, _: Option<Arc<Hold>>, _alone: Duration) {}
    /// Runs a script of ours in the page, unless `hold` has ended by then.
    fn script(&self, _: ViewId, _: Script, _: Option<Arc<Hold>>, answer: ScriptAnswer) {
        answer(None);
    }
    /// Hands the page an event, unless its hold has ended by then. It reaches that page alone and
    /// moves the keyboard nowhere. `made` gets whether it was handed over.
    fn input(&self, _: ViewId, _: Input, _: Arc<Hold>, made: InputMade) {
        made(Err(NotMade::No));
    }
    /// Deletes a store with all its data. It fails while a view, or what is left of one, uses it.
    fn delete(&self, store: StoreId);
}

/// An engine that draws app URLs too.
pub trait AppEngine: Engine {
    /// Makes a view and loads `content` in it. It is an ordinary web page, but for what it may ask
    /// of Combine and of the Mac, which is nothing.
    fn open_app(&self, view: ViewId, content: AppContent, place: Place, visible: bool);
    fn go(&self, view: ViewId, to: Go);
    /// Goes to an address for an agent's step. A [`Led`] with its number says how that ended, unless
    /// the load failed or a later one took its place.
    fn lead(&self, view: ViewId, address: String, step: u64);
}

/// For an app whose window has no view for pages: it refuses everything.
pub struct NoEngine;

impl Engine for NoEngine {
    fn supported(&self) -> Result<(), NotSupported> {
        Err(NotSupported::Platform)
    }
    fn open(&self, _: ViewId, _: PageContent, _: Place, _: bool) {}
    fn place(&self, _: ViewId, _: Place) {}
    fn show(&self, _: ViewId, _: bool) {}
    fn focus(&self, _: Option<ViewId>) {}
    fn unfocus(&self, _: ViewId) {}
    fn close(&self, _: ViewId) {}
    fn leave(&self, _: ViewId, _: Option<Rested>) {}
    fn answer(&self, _: ViewId, _: u64, _: Answer) {}
    fn news(&self, _: ViewId, _: News) {}
    fn selection(&self, _: ViewId, _: News) {}
    fn theme(&self, _: Theme) {}
    fn delete(&self, _: StoreId) {}
}

impl AppEngine for NoEngine {
    fn open_app(&self, _: ViewId, _: AppContent, _: Place, _: bool) {}
    fn go(&self, _: ViewId, _: Go) {}
    fn lead(&self, _: ViewId, _: String, _: u64) {}
}

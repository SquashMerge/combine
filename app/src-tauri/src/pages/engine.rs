//! What pages need from a web engine, in words of neither the engine nor the platform.

use combine_protocol::{AppAddress, PageHosts};
use serde::{Deserialize, Serialize};

use super::address::{PageKey, StoreId};
use super::console::ConsoleLine;
use super::serve::PageFolder;

/// One native view. Never used again, so that what a replaced view still says can be told apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ViewId(pub u64);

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
    pub store: StoreId,
    pub hosts: PageHosts,
    pub files: PageFolder,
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

/// Why the engine didn't open a page.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpenError {
    /// The page couldn't be held to its sites, so it wasn't loaded at all.
    NotEnforced(String),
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
    /// The user pressed Escape and the page had no use for it: Combine has the keyboard.
    LeftByKey,
    /// Combine itself failed at something the page did. The view must be closed.
    Broke,
}

/// An app URL's page to be opened (#520): an ordinary web page of its own origin, with a store of
/// its own.
#[derive(Debug, Clone)]
pub struct AppContent {
    pub app: AppAddress,
    pub store: StoreId,
    /// The address to start at, one of the app's.
    pub address: String,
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
    /// Its certificate isn't one this Mac trusts.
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
    },
    /// The address it was going to couldn't be loaded.
    NotLoaded { address: String, why: LoadError },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineEvent {
    View(ViewId, ViewEvent),
    App(ViewId, AppEvent),
    /// A store of [`Engine::delete`] is gone, or couldn't be deleted.
    Deleted(StoreId, bool),
}

/// Draws pages. Its calls return at once, from any thread, and are carried out in order; what
/// comes of them goes to the sender the engine was made with.
pub trait Engine: Send {
    /// Whether this app can show pages at all. Asked before anything else.
    fn supported(&self) -> Result<(), NotSupported>;
    /// Makes a view and loads `content`'s `index.html` in it, or says why not. It never takes the
    /// keyboard.
    fn open(&self, view: ViewId, content: PageContent, place: Place, visible: bool);
    fn place(&self, view: ViewId, place: Place);
    /// A page that is hidden has the keyboard no more; Combine gets it.
    fn show(&self, view: ViewId, visible: bool);
    /// Gives the keyboard to a page, or with None to Combine's own. Only for what the user did.
    fn focus(&self, view: Option<ViewId>);
    /// Drops a view with everything that runs in it.
    fn close(&self, view: ViewId);
    /// Deletes a store with all its data. It fails while a view, or what is left of one, uses it.
    fn delete(&self, store: StoreId);
}

/// An engine that draws app URLs too.
pub trait AppEngine: Engine {
    /// Makes a view and loads `content` in it. It is an ordinary web page, but for what it may ask
    /// of Combine and of the Mac, which is nothing.
    fn open_app(&self, view: ViewId, content: AppContent, place: Place, visible: bool);
    fn go(&self, view: ViewId, to: Go);
}

/// For a platform without an engine: it refuses everything.
pub struct NoEngine;

impl Engine for NoEngine {
    fn supported(&self) -> Result<(), NotSupported> {
        Err(NotSupported::Platform)
    }
    fn open(&self, _: ViewId, _: PageContent, _: Place, _: bool) {}
    fn place(&self, _: ViewId, _: Place) {}
    fn show(&self, _: ViewId, _: bool) {}
    fn focus(&self, _: Option<ViewId>) {}
    fn close(&self, _: ViewId) {}
    fn delete(&self, _: StoreId) {}
}

impl AppEngine for NoEngine {
    fn open_app(&self, _: ViewId, _: AppContent, _: Place, _: bool) {}
    fn go(&self, _: ViewId, _: Go) {}
}

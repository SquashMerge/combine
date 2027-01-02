//! Draws pages in WebKit views (macOS 14 and later). Each page gets a view of its own beside
//! Combine's, made with wry and not with Tauri: it has no Tauri object, no handler and no scheme
//! of the app, but its own address scheme, its own data store, and rules on what it may reach
//! that are in place before the view is.
//!
//! WebKit's objects live on the main thread. The [`Engine`] calls come from any thread and are
//! carried out there, in order.

mod apps;
mod border;
mod copy;
mod delegates;
mod enforce;
mod fence;
mod files;
mod input;
mod keyboard;
mod messages;
#[doc(hidden)]
pub mod own_view;
mod picture;
mod scripts;
mod scroll;
mod sdk;
mod title;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use combine_protocol::PageScheme;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua,
    NSAutoresizingMaskOptions, NSPasteboard, NSPasteboardNameDrag, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{
    NSError, NSPoint, NSProcessInfo, NSRect, NSSize, NSString, NSURLRequest, NSURL, NSUUID,
};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use raw_window_handle::{AppKitWindowHandle, HandleError, HasWindowHandle, WindowHandle};
use wry::{
    DragDropEvent, WebView, WebViewBuilder, WebViewBuilderExtDarwin, WebViewBuilderExtMacos,
    WebViewExtMacOS,
};

use self::border::{answer, caught, text};
use self::copy::Holder;
use self::delegates::{Navigation, Permissions};
use self::fence::Fence;
use self::files::Files;
pub(super) use self::keyboard::shortcut;
#[cfg(test)]
pub use self::keyboard::shortcuts;
use self::messages::Messages;
use self::scroll::Scroll;
use self::sdk::Sdk;
use self::title::Title;
use super::address::{StoreId, SCHEME};
use super::console::{ConsoleLine, CONSOLE_SCRIPT, HANDLER};
use super::engine::{
    Engine, EngineEvent, InSight, Input, InputMade, NotMade, NotSupported, OpenError, PageContent,
    PictureTaken, Place, Rested, Script, ScriptAnswer, ViewEvent, ViewId,
};
use super::gesture::Gestures;
use super::hold::Hold;
use super::links::Home;
use super::results::News;
use super::rules::policy;
use super::scroll::{Left, Spot};
use super::sdk::{Answer, Theme};
use super::service::EngineReports;

/// Runs a function on the main thread, after those given before it.
pub type OnMain = Box<dyn Fn(Box<dyn FnOnce() + Send>) + Send>;

/// What a page can't do without. The defaults are the app's; a test asks for more than there is.
#[derive(Debug, Clone)]
pub struct Needs {
    /// The macOS version that first has a data store for each page.
    pub system: u32,
    /// The engine's features that reach the network past both kinds of rules.
    pub features_off: Vec<&'static str>,
    /// Where the engine keeps the rules it compiled. Emptied when the engine is made.
    pub rules: PathBuf,
}

impl Needs {
    pub fn new(rules: PathBuf) -> Needs {
        Needs {
            system: 14,
            features_off: vec![
                "WebTransportEnabled",
                "PeerConnectionEnabled",
                // Connects to where a link leads as soon as it is clicked, also by a script.
                "LinkPreconnect",
            ],
            rules,
        }
    }
}

/// A value that is only touched on the main thread. Dropped elsewhere, it is left as it is.
struct MainOnly<T>(ManuallyDrop<T>);

// SAFETY: `get` asks for the proof that this is the main thread, and `drop` checks for it.
unsafe impl<T> Send for MainOnly<T> {}
// SAFETY: as above.
unsafe impl<T> Sync for MainOnly<T> {}

impl<T> MainOnly<T> {
    fn new(value: T, _: MainThreadMarker) -> Self {
        MainOnly(ManuallyDrop::new(value))
    }

    fn get(&self, _: MainThreadMarker) -> &T {
        &self.0
    }
}

impl<T> Drop for MainOnly<T> {
    fn drop(&mut self) {
        if MainThreadMarker::new().is_some() {
            // SAFETY: nothing uses the value after this.
            unsafe { ManuallyDrop::drop(&mut self.0) }
        }
    }
}

struct Shared {
    needs: Needs,
    reports: EngineReports,
    state: MainOnly<State>,
}

struct State {
    /// The view Combine's own page is drawn in. Places are given in its terms.
    app: Retained<NSView>,
    views: RefCell<BTreeMap<ViewId, Entry>>,
    left: RefCell<Left>,
    /// How Combine looks: a number that is another one for each change, and whether it is light.
    theme: RefCell<(u64, Theme)>,
}

struct Entry {
    place: Place,
    visible: bool,
    /// None while the engine still compiles the rules.
    native: Option<Native>,
    /// What came in that time of the panel's data, and of what is selected. It is told once, so the
    /// view starts with it.
    news: Option<News>,
    selection: Option<News>,
}

struct Native {
    view: WebView,
    web: Retained<WKWebView>,
    /// WebKit doesn't keep its delegates alive.
    navigation: Retained<Navigation>,
    _permissions: Retained<Permissions>,
    title: Option<Title>,
    /// What an agent's test copy is in.
    holder: Option<Holder>,
    /// The user's input in it, and in an agent's copy the agent's.
    gestures: Gestures,
    fence: Fence,
    /// Only a page of a panel has these.
    own: Option<Own>,
}

/// What Combine does for a page of its own, and for no app URL.
struct Own {
    sdk: Retained<Sdk>,
    scroll: Retained<Scroll>,
}

pub struct MacEngine {
    on_main: OnMain,
    shared: Arc<Shared>,
}

/// The view a page's view is added to, as wry asks for it.
struct Parent(Retained<NSView>);

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<WindowHandle<'_>, HandleError> {
        let view: NonNull<c_void> = NonNull::from(&*self.0).cast();
        // SAFETY: the view lives as long as `self`, which the handle borrows.
        Ok(unsafe { WindowHandle::borrow_raw(AppKitWindowHandle::new(view).into()) })
    }
}

fn system_version() -> u32 {
    let version = NSProcessInfo::processInfo().operatingSystemVersion();
    u32::try_from(version.majorVersion).unwrap_or(0)
}

impl MacEngine {
    /// `app` is the view Combine's own page is drawn in.
    pub fn new(
        app: Retained<NSView>,
        needs: Needs,
        reports: EngineReports,
        on_main: OnMain,
        mtm: MainThreadMarker,
    ) -> MacEngine {
        // Rules are compiled for each view. What an earlier run left is of no use.
        let _ = std::fs::remove_dir_all(&needs.rules);
        keyboard::watch(&app);
        MacEngine {
            on_main,
            shared: Arc::new(Shared {
                needs,
                reports,
                state: MainOnly::new(
                    State {
                        app,
                        views: RefCell::default(),
                        left: RefCell::default(),
                        theme: RefCell::default(),
                    },
                    mtm,
                ),
            }),
        }
    }

    /// Runs `call` on the main thread. When it fails, `failed` is reported, if anything.
    fn run(
        &self,
        failed: Option<EngineEvent>,
        call: impl FnOnce(&Arc<Shared>, MainThreadMarker) + Send + 'static,
    ) {
        let shared = Arc::clone(&self.shared);
        (self.on_main)(Box::new(move || {
            if let Some(mtm) = MainThreadMarker::new() {
                if let (None, Some(failed)) = (caught(|| call(&shared, mtm)), failed) {
                    shared.reports.send(failed);
                }
            }
        }));
    }

    fn run_for(
        &self,
        view: ViewId,
        call: impl FnOnce(&Arc<Shared>, MainThreadMarker) + Send + 'static,
    ) {
        self.run(Some(EngineEvent::View(view, ViewEvent::Broke)), call);
    }
}

/// Hides the test copy that is shown, whichever engine has it, before this returns. On the main thread.
pub fn hide_live_now(turn: u64) {
    if MainThreadMarker::new().is_some() {
        copy::hide(turn);
    }
}

impl Engine for MacEngine {
    fn supported(&self) -> Result<(), NotSupported> {
        let (needs, has) = (self.shared.needs.system, system_version());
        if has < needs {
            return Err(NotSupported::System { needs, has });
        }
        Ok(())
    }

    fn open(&self, view: ViewId, content: PageContent, place: Place, visible: bool) {
        self.run_for(view, move |shared, mtm| {
            let entry = Entry {
                place,
                visible,
                native: None,
                news: None,
                selection: None,
            };
            shared.state.get(mtm).views.borrow_mut().insert(view, entry);
            shared.open(view, content, mtm);
        });
    }

    fn place(&self, view: ViewId, place: Place) {
        self.run_for(view, move |shared, mtm| {
            let state = shared.state.get(mtm);
            if let Some(entry) = state.views.borrow_mut().get_mut(&view) {
                entry.place = place;
                if let Some(native) = &entry.native {
                    state.put(native, place);
                }
            }
        });
    }

    fn show(&self, view: ViewId, visible: bool) {
        self.run_for(view, move |shared, mtm| {
            let state = shared.state.get(mtm);
            if let Some(entry) = state.views.borrow_mut().get_mut(&view) {
                entry.visible = visible;
                if let Some(native) = &entry.native {
                    native.web.setHidden(!visible);
                    if !visible {
                        keyboard::take_from(&native.web);
                    }
                }
            }
        });
    }

    fn focus(&self, view: Option<ViewId>) {
        let Some(view) = view else {
            return self.run(None, |_, _| keyboard::give_app());
        };
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            let entry = views.get(&view).filter(|entry| entry.visible);
            if let Some(native) = entry.and_then(|entry| entry.native.as_ref()) {
                keyboard::give_page(&native.web);
            }
        });
    }

    fn unfocus(&self, view: ViewId) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            if let Some(native) = views.get(&view).and_then(|entry| entry.native.as_ref()) {
                keyboard::give_app_from(&native.web);
            }
        });
    }

    fn close(&self, view: ViewId) {
        let closed = EngineEvent::Closed(view);
        self.run(Some(closed.clone()), move |shared, mtm| {
            shared.state.get(mtm).close(view);
            shared.reports.send(closed);
        });
    }

    fn forget(&self, view: ViewId) {
        self.run(None, move |shared, mtm| {
            shared.state.get(mtm).left.borrow_mut().take(view);
        });
    }

    fn leave(&self, view: ViewId, rested: Option<Rested>) {
        self.run_for(view, move |shared, mtm| {
            let state = shared.state.get(mtm);
            // Nothing stays borrowed, since WebKit may call back.
            let (web, scroll) = {
                let views = state.views.borrow();
                let native = views.get(&view).and_then(|entry| entry.native.as_ref());
                let own = native.and_then(|native| native.own.as_ref());
                let web = native.map(|native| native.web.clone());
                (web, own.map(|own| own.scroll.clone()))
            };
            if let Some(rested) = &rested {
                let rests = |web: &Retained<WKWebView>| keyboard::rests(web, rested.long);
                if !rested.is_due() || !web.as_ref().is_none_or(rests) {
                    return shared.say(view, ViewEvent::Gone(false));
                }
            }
            if let (Some(web), Some(scroll), None) = (&web, &scroll, &rested) {
                let after = Arc::clone(shared);
                let then = move || {
                    answer(view, &after.reports, (), || {
                        after.state.get(mtm).close(view);
                        after.say(view, ViewEvent::Gone(true));
                    });
                };
                return scroll.look(web, then, mtm);
            }
            state.close(view);
            shared.say(view, ViewEvent::Gone(true));
        });
    }

    fn answer(&self, view: ViewId, call: u64, answer: Answer) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            let native = views.get(&view).and_then(|entry| entry.native.as_ref());
            if let Some(own) = native.and_then(|native| native.own.as_ref()) {
                own.sdk.answer(call, &answer);
            }
        });
    }

    fn news(&self, view: ViewId, news: News) {
        self.run_for(view, move |shared, mtm| {
            let mut views = shared.state.get(mtm).views.borrow_mut();
            let Some(entry) = views.get_mut(&view) else {
                return;
            };
            match &entry.native {
                Some(native) => {
                    // An answer to the page may come back here.
                    let sdk = native.own.as_ref().map(|own| own.sdk.clone());
                    drop(views);
                    if let Some(sdk) = sdk {
                        sdk.news(news);
                    }
                }
                None => entry.news = Some(news),
            }
        });
    }

    fn selection(&self, view: ViewId, now: News) {
        self.run_for(view, move |shared, mtm| {
            let mut views = shared.state.get(mtm).views.borrow_mut();
            let Some(entry) = views.get_mut(&view) else {
                return;
            };
            match &entry.native {
                Some(native) => {
                    let sdk = native.own.as_ref().map(|own| own.sdk.clone());
                    drop(views);
                    if let Some(sdk) = sdk {
                        sdk.selection(now);
                    }
                }
                None => entry.selection = Some(now),
            }
        });
    }

    fn picture(&self, view: ViewId, taken: PictureTaken) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            match views.get(&view).and_then(|entry| entry.native.as_ref()) {
                Some(native) => picture::take(&native.web, taken, mtm),
                None => taken(None),
            }
        });
    }

    fn show_live(&self, view: ViewId, place: Place, turn: u64, in_sight: InSight) {
        self.run_for(view, move |shared, mtm| {
            let state = shared.state.get(mtm);
            let views = state.views.borrow();
            let native = views.get(&view).and_then(|entry| entry.native.as_ref());
            let holder = native.and_then(|one| one.holder.as_ref());
            // SAFETY: a plain getter of a live view.
            let parent = unsafe { state.app.superview() };
            let Some((holder, parent)) = holder.zip(parent) else {
                copy::hide(turn);
                return in_sight.say(false);
            };
            state.see_through();
            in_sight.say(holder.show(state.rect(&parent, place), &state.app, turn));
        });
    }

    fn hide_live(&self, turn: u64, in_sight: InSight) {
        self.run(None, move |_, _| {
            copy::hide(turn);
            in_sight.say(false);
        });
    }

    fn theme(&self, theme: Theme) {
        self.run(None, move |shared, mtm| {
            let state = shared.state.get(mtm);
            let rev = state.theme.borrow().0 + 1;
            let told = theme.told(rev);
            for entry in state.views.borrow().values() {
                // A test copy stays as it was checked.
                let native = entry.native.as_ref().filter(|one| one.holder.is_none());
                if let Some((web, own)) = native.and_then(|one| Some((&one.web, one.own.as_ref()?)))
                {
                    look(web, theme.light);
                    own.sdk.theme((rev, told.as_str().into()));
                }
            }
            state.theme.replace((rev, theme));
        });
    }

    fn hold(&self, view: ViewId, hold: Option<Arc<Hold>>, alone: Duration) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            if let Some(native) = views.get(&view).and_then(|entry| entry.native.as_ref()) {
                keyboard::hold(&native.web, hold, alone);
            }
        });
    }

    fn script(&self, view: ViewId, script: Script, hold: Option<Arc<Hold>>, answer: ScriptAnswer) {
        self.run_for(view, move |shared, mtm| {
            let held = hold.is_none_or(|hold| hold.ended().is_none());
            match shared.state.get(mtm).web(view).filter(|_| held) {
                Some((web, fence)) => fence.script(&web, &script, answer, mtm),
                None => answer(None),
            }
        });
    }

    fn input(&self, view: ViewId, input: Input, hold: Arc<Hold>, made: InputMade) {
        self.run_for(view, move |shared, mtm| {
            // The user's own events come on this thread too, so none can be between these two.
            let state = shared.state.get(mtm);
            let web = state.web(view).filter(|_| hold.ended().is_none());
            let copy = state.gestures_of_copy(view);
            match web {
                Some((web, fence)) => fence.input(&web, &input, copy.as_ref(), made),
                None => made(Err(NotMade::No)),
            }
        });
    }

    fn delete(&self, store: StoreId) {
        self.run(
            Some(EngineEvent::Deleted(store, false)),
            move |shared, mtm| {
                if system_version() < shared.needs.system {
                    shared.reports.send(EngineEvent::Deleted(store, false));
                    return;
                }
                let reports = shared.reports.clone();
                let done = RcBlock::new(move |error: *mut NSError| {
                    reports.send(EngineEvent::Deleted(store, error.is_null()));
                });
                // SAFETY: the block takes the one argument WebKit passes, and this is macOS 14 or
                // later, which has the call.
                unsafe {
                    WKWebsiteDataStore::removeDataStoreForIdentifier_completionHandler(
                        &NSUUID::from_bytes(store.0),
                        &done,
                        mtm,
                    );
                }
            },
        );
    }
}

impl State {
    /// A page's view, and what keeps a step in its document. Nothing stays borrowed while they are
    /// used, since WebKit may call back.
    fn web(&self, view: ViewId) -> Option<(Retained<WKWebView>, Fence)> {
        let views = self.views.borrow();
        let native = views.get(&view)?.native.as_ref()?;
        Some((native.web.clone(), native.fence.clone()))
    }

    /// What counts as input in an agent's copy. None for a view the user has open.
    fn gestures_of_copy(&self, view: ViewId) -> Option<Gestures> {
        let views = self.views.borrow();
        let native = views.get(&view)?.native.as_ref()?;
        native.holder.as_ref().map(|_| native.gestures.clone())
    }

    /// Ends a view, and keeps where it was scrolled to for the one that takes its place.
    fn close(&self, view: ViewId) {
        let entry = self.views.borrow_mut().remove(&view);
        if let Some(native) = entry.and_then(|entry| entry.native) {
            // Nothing goes on where a test copy was.
            if let (Some(own), None) = (&native.own, &native.holder) {
                self.left.borrow_mut().put(view, own.scroll.spots());
            }
            native.close();
        }
    }

    /// Puts a page's view at a place of Combine's page.
    fn put(&self, native: &Native, place: Place) {
        let web = &native.web;
        if let Some(holder) = &native.holder {
            return holder.put(web, place);
        }
        // SAFETY: plain getters of a live view.
        let Some(parent) = (unsafe { web.superview() }) else {
            return;
        };
        web.setFrame(self.rect(&parent, place));
        self.order(web, &parent, place.under);
    }

    /// Where a place of Combine's page is in the view that has it.
    fn rect(&self, parent: &NSView, place: Place) -> NSRect {
        // Combine's page starts below what of the window covers it, its title bar.
        let top = self.app.safeAreaInsets().top;
        let y = if self.app.isFlipped() {
            place.y + top
        } else {
            self.app.bounds().size.height - top - place.y - place.height
        };
        let rect = NSRect::new(
            NSPoint::new(place.x, y),
            NSSize::new(place.width, place.height),
        );
        parent.convertRect_fromView(rect, Some(&self.app))
    }

    /// Puts a page's view over Combine's own, or under it. It is moved only when it has to be.
    fn order(&self, web: &WKWebView, parent: &NSView, under: bool) {
        let views = parent.subviews();
        let at = |view: &NSView| views.iter().position(|one| std::ptr::eq(&*one, view));
        if at(web).is_some_and(|web| at(&self.app).is_some_and(|app| (web < app) != under)) {
            if under {
                let over = copy::lowest_of_combine(&views.to_vec(), &self.app);
                parent.addSubview_positioned_relativeTo(
                    web,
                    NSWindowOrderingMode::Below,
                    Some(&over),
                );
            } else {
                parent.addSubview_positioned_relativeTo(
                    web,
                    NSWindowOrderingMode::Above,
                    Some(&self.app),
                );
            }
        }
    }

    /// Lets a page under Combine's own be seen where that one paints nothing. Combine's page
    /// paints its whole canvas itself, so without a hole in it nothing looks different.
    fn see_through(&self) {
        // SAFETY: a private setter, called only where the view has it.
        unsafe {
            if self.app.respondsToSelector(sel!(_setDrawsBackground:)) {
                let _: () = msg_send![&*self.app, _setDrawsBackground: false];
            }
        }
    }
}

/// Has a page's `prefers-color-scheme` say what Combine looks like, whatever the Mac does.
fn look(web: &WKWebView, light: bool) {
    // SAFETY: a constant of AppKit.
    let name = unsafe {
        if light {
            NSAppearanceNameAqua
        } else {
            NSAppearanceNameDarkAqua
        }
    };
    web.setAppearance(NSAppearance::appearanceNamed(name).as_deref());
}

impl Native {
    /// Ends the page at once, with its scripts, connections and sound.
    fn close(self) {
        keyboard::remove(&self.web);
        drop(self.title);
        if let Some(own) = &self.own {
            own.sdk.end();
        }
        // SAFETY: calls on a live view on the main thread. `_close` ends the page's process
        // without waiting for the view's last reference; without it the drop below does.
        unsafe {
            self.web.setNavigationDelegate(None);
            self.web.setUIDelegate(None);
            self.web.stopLoading();
            let content = self.web.configuration().userContentController();
            content.removeAllScriptMessageHandlers();
            if self.web.respondsToSelector(sel!(_close)) {
                let _: () = msg_send![&*self.web, _close];
            }
        }
        drop(self.view);
        drop(self.holder);
    }
}

/// Whether what is dragged over the page now has files in it, also ones that would only be made
/// by the drop.
fn drags_files() -> bool {
    // SAFETY: a constant of AppKit.
    let board = NSPasteboard::pasteboardWithName(unsafe { NSPasteboardNameDrag });
    let types = board.types();
    types.is_some_and(|types| {
        types.iter().any(|kind| {
            let kind = text(&kind, 256);
            [
                "file-url",
                "file-promise",
                "promised-file",
                "Filenames",
                "Files",
            ]
            .iter()
            .any(|part| kind.contains(part))
        })
    })
}

/// Files are never dropped on a page. What it drags within itself is its own.
fn no_files(view: ViewId, reports: EngineReports) -> impl Fn(DragDropEvent) -> bool + 'static {
    let refusing = Cell::new(false);
    move |event| {
        answer(view, &reports, true, || match event {
            DragDropEvent::Enter { paths, .. } => {
                refusing.set(!paths.is_empty() || drags_files());
                refusing.get()
            }
            DragDropEvent::Drop { paths, .. } => {
                let refused = refusing.replace(false) || !paths.is_empty() || drags_files();
                if refused {
                    let what = "A file was dropped; a page gets no files.";
                    reports.line(view, || Some(ConsoleLine::refused(what)));
                }
                refused
            }
            DragDropEvent::Leave => refusing.replace(false),
            _ => refusing.get(),
        })
    }
}

impl Shared {
    fn say(&self, view: ViewId, event: ViewEvent) {
        self.reports.send(EngineEvent::View(view, event));
    }

    fn open(self: &Arc<Self>, view: ViewId, mut content: PageContent, mtm: MainThreadMarker) {
        if let Some(old) = content.resume {
            self.state.get(mtm).left.borrow_mut().pass(old, view);
        }
        let system = system_version();
        if system < self.needs.system {
            let text = format!("macOS {system} has no data store for a page of its own");
            self.say(view, ViewEvent::NotOpened(OpenError::NotEnforced(text)));
            return;
        }
        // SAFETY: made on the main thread; macOS 14 has a data store by identifier.
        let config = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let store = match content.store {
                Some(store) => {
                    let id = NSUUID::from_bytes(store.0);
                    WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm)
                }
                None => WKWebsiteDataStore::nonPersistentDataStore(mtm),
            };
            config.setWebsiteDataStore(&store);
            config
        };
        // SAFETY: as above.
        let preferences = unsafe { config.preferences() };
        if let Err(text) = enforce::switch_off(&preferences, &self.needs.features_off, &[]) {
            self.say(view, ViewEvent::NotOpened(OpenError::NotEnforced(text)));
            return;
        }
        // A test copy goes on from nothing, and changes nothing for the page the user sees.
        if !content.is_copy() {
            self.state.get(mtm).see_through();
        }
        let shared = Arc::clone(self);
        let rules = super::rules::rule_list(&content.key, &content.hosts);
        // The view is made only once its rules are there.
        let reports = self.reports.clone();
        enforce::compile(&self.needs.rules, view, &rules, reports, mtm, move |list| {
            // It may have been closed meanwhile.
            let state = shared.state.get(mtm);
            let came = |entry: &mut Entry| (entry.news.take(), entry.selection.take());
            let Some((news, selection)) = state.views.borrow_mut().get_mut(&view).map(came) else {
                return;
            };
            if let Some(news) = news {
                content.news = news;
            }
            if let Some(selection) = selection {
                content.selection = selection;
            }
            let built = match list {
                Ok(list) => {
                    // SAFETY: both are live, on the main thread.
                    unsafe { config.userContentController().addContentRuleList(&list) };
                    let before = state.left.borrow_mut().take(view);
                    shared
                        .build(view, &config, &content, before, mtm)
                        .map_err(OpenError::Engine)
                }
                Err(text) => Err(OpenError::NotEnforced(text)),
            };
            match built {
                Ok(native) => {
                    shared.shown(view, native, mtm);
                }
                Err(error) => {
                    state.views.borrow_mut().remove(&view);
                    shared.say(view, ViewEvent::NotOpened(error));
                }
            }
        });
    }

    /// Puts a view that was made at its place.
    fn shown(&self, view: ViewId, native: Native, mtm: MainThreadMarker) {
        let state = self.state.get(mtm);
        if let Some(entry) = state.views.borrow_mut().get_mut(&view) {
            state.put(&native, entry.place);
            native.web.setHidden(!entry.visible);
            let web = Retained::into_super(native.web.clone());
            keyboard::add(web, view, self.reports.clone(), native.gestures.clone());
            entry.native = Some(native);
        }
    }

    /// Passes on what the page logs.
    fn listen(&self, view: ViewId, config: &WKWebViewConfiguration, mtm: MainThreadMarker) {
        let messages = Messages::new(view, self.reports.clone(), mtm);
        // SAFETY: the name is valid, and the controller is this page's own.
        unsafe {
            config.userContentController().addScriptMessageHandler_name(
                ProtocolObject::from_ref(&*messages),
                &NSString::from_str(HANDLER),
            );
        }
    }

    fn build(
        &self,
        view: ViewId,
        config: &Retained<WKWebViewConfiguration>,
        content: &PageContent,
        before: Vec<Spot>,
        mtm: MainThreadMarker,
    ) -> Result<Native, String> {
        let state = self.state.get(mtm);
        // SAFETY: plain getters of a live view.
        let parent = unsafe { state.app.superview() }
            .filter(|parent| parent.window().is_some())
            .ok_or("Combine's window is gone")?;
        self.listen(view, config, mtm);
        // SAFETY: a getter of this page's own configuration.
        let controller = unsafe { config.userContentController() };
        let (theme, light) = {
            let now = state.theme.borrow();
            let told = if content.is_copy() {
                now.1
                    .in_mode(content.scheme == PageScheme::Light)
                    .told(now.0)
            } else {
                now.1.told(now.0)
            };
            ((now.0, told.into()), now.1.light)
        };
        let reports = self.reports.clone();
        let gestures = Gestures::of(view);
        if content.is_copy() {
            scripts::count(&controller, gestures.clone(), mtm);
        }
        let own = Own {
            sdk: Sdk::give(
                content.saves,
                theme,
                (
                    content.feed,
                    content.news.clone(),
                    content.selection.clone(),
                ),
                gestures.clone(),
                &controller,
                reports,
                mtm,
            ),
            scroll: Scroll::follow(view, before, &controller, self.reports.clone(), mtm),
        };
        let files = Files::new(
            view,
            content.files.clone(),
            content.key.clone(),
            policy(&content.key, &content.hosts),
            self.reports.clone(),
            mtm,
        );
        // SAFETY: the name is valid, and the configuration is this page's own. WebKit keeps the
        // object.
        unsafe {
            config.setURLSchemeHandler_forURLScheme(
                Some(ProtocolObject::from_ref(&*files)),
                &NSString::from_str(SCHEME),
            );
        }
        let holder = (content.is_copy()).then(|| Holder::new(parent.clone(), mtm));
        let into = holder.as_ref().map_or(parent, Holder::view);
        let id = format!("combine-page-{}", view.0);
        let native = WebViewBuilder::new()
            .with_id(&id)
            .with_webview_configuration(config.clone())
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .with_allow_link_preview(false)
            .with_initialization_script(CONSOLE_SCRIPT)
            .with_drag_drop_handler(no_files(view, self.reports.clone()))
            .build_as_child(&Parent(into))
            .map_err(|error| error.to_string())?;
        let web = native.webview().into_super();
        // While the window is resized it stays where it is from the top.
        web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        if content.is_copy() {
            copy::prepare(&web, content.scheme);
        } else {
            look(&web, light);
        }
        let navigation = Navigation::new(
            view,
            Home::Page(content.key.clone()),
            self.reports.clone(),
            mtm,
        );
        navigation.forgets(gestures.clone());
        let fence = Fence::of(gestures.clone());
        let permissions = Permissions::new(view, None, self.reports.clone(), mtm);
        let title = Title::of(view, web.clone(), self.reports.clone(), mtm);
        // SAFETY: calls on a live view on the main thread, with delegates `Native` keeps.
        unsafe {
            // wry's own delegates let a page have the camera, files and full screen.
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*permissions)));
            enforce::quiet(&web.configuration().preferences());
            let first = format!("{}/", content.key.origin());
            let url = NSURL::URLWithString(&NSString::from_str(&first))
                .ok_or("the page has no address")?;
            web.loadRequest(&NSURLRequest::requestWithURL(&url));
        }
        Ok(Native {
            view: native,
            web,
            navigation,
            _permissions: permissions,
            title: Some(title),
            holder,
            gestures,
            fence,
            own: Some(own),
        })
    }
}

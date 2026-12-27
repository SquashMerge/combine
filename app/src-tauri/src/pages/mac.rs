//! Draws pages in WebKit views (macOS 14 and later). Each page gets a view of its own beside
//! Combine's, made with wry and not with Tauri: it has no Tauri object, no handler and no scheme
//! of the app, but its own address scheme, its own data store, and rules on what it may reach
//! that are in place before the view is.
//!
//! WebKit's objects live on the main thread. The [`Engine`] calls come from any thread and are
//! carried out there, in order.

mod apps;
mod border;
mod delegates;
mod enforce;
mod files;
mod keyboard;
mod messages;
mod title;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::mem::ManuallyDrop;
use std::path::PathBuf;
use std::ptr::NonNull;
use std::sync::Arc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{NSObjectProtocol, ProtocolObject};
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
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
use self::delegates::{Home, Navigation, Permissions};
use self::files::Files;
#[cfg(test)]
pub use self::keyboard::shortcuts;
use self::messages::{Messages, CONSOLE_SCRIPT, HANDLER};
use self::title::Title;
use super::address::{StoreId, SCHEME};
use super::console::ConsoleLine;
use super::engine::{
    Engine, EngineEvent, NotSupported, OpenError, PageContent, Place, ViewEvent, ViewId,
};
use super::rules::policy;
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
            features_off: vec!["WebTransportEnabled", "PeerConnectionEnabled"],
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
}

struct Entry {
    place: Place,
    visible: bool,
    /// None while the engine still compiles the rules.
    native: Option<Native>,
}

struct Native {
    view: WebView,
    web: Retained<WKWebView>,
    /// WebKit doesn't keep its delegates alive.
    _navigation: Retained<Navigation>,
    _permissions: Retained<Permissions>,
    title: Option<Title>,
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
                    state.put(&native.web, place);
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

    fn close(&self, view: ViewId) {
        self.run_for(view, move |shared, mtm| {
            let entry = shared.state.get(mtm).views.borrow_mut().remove(&view);
            if let Some(native) = entry.and_then(|entry| entry.native) {
                native.close();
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
    /// Puts a page's view at a place of Combine's page.
    fn put(&self, web: &WKWebView, place: Place) {
        // SAFETY: plain getters of a live view.
        let Some(parent) = (unsafe { web.superview() }) else {
            return;
        };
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
        web.setFrame(parent.convertRect_fromView(rect, Some(&self.app)));
        self.order(web, &parent, place.under);
    }

    /// Puts a page's view over Combine's own, or under it. It is moved only when it has to be.
    fn order(&self, web: &WKWebView, parent: &NSView, under: bool) {
        let views = parent.subviews();
        let at = |view: &NSView| views.iter().position(|one| std::ptr::eq(&*one, view));
        if at(web).is_some_and(|web| at(&self.app).is_some_and(|app| (web < app) != under)) {
            let side = if under {
                NSWindowOrderingMode::Below
            } else {
                NSWindowOrderingMode::Above
            };
            parent.addSubview_positioned_relativeTo(web, side, Some(&self.app));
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

impl Native {
    /// Ends the page at once, with its scripts, connections and sound.
    fn close(self) {
        keyboard::remove(&self.web);
        drop(self.title);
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

    fn open(self: &Arc<Self>, view: ViewId, content: PageContent, mtm: MainThreadMarker) {
        let system = system_version();
        if system < self.needs.system {
            let text = format!("macOS {system} has no data store for a page of its own");
            self.say(view, ViewEvent::NotOpened(OpenError::NotEnforced(text)));
            return;
        }
        // SAFETY: made on the main thread; macOS 14 has a data store by identifier.
        let config = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let id = NSUUID::from_bytes(content.store.0);
            config.setWebsiteDataStore(&WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm));
            config
        };
        // SAFETY: as above.
        let preferences = unsafe { config.preferences() };
        if let Err(text) = enforce::switch_off(&preferences, &self.needs.features_off) {
            self.say(view, ViewEvent::NotOpened(OpenError::NotEnforced(text)));
            return;
        }
        self.state.get(mtm).see_through();
        let shared = Arc::clone(self);
        let rules = super::rules::rule_list(&content.key, &content.hosts);
        // The view is made only once its rules are there.
        let reports = self.reports.clone();
        enforce::compile(&self.needs.rules, view, &rules, reports, mtm, move |list| {
            // It may have been closed meanwhile.
            let state = shared.state.get(mtm);
            if !state.views.borrow().contains_key(&view) {
                return;
            }
            let built = match list {
                Ok(list) => {
                    // SAFETY: both are live, on the main thread.
                    unsafe { config.userContentController().addContentRuleList(&list) };
                    shared
                        .build(view, &config, &content, mtm)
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
            state.put(&native.web, entry.place);
            native.web.setHidden(!entry.visible);
            let web = Retained::into_super(native.web.clone());
            keyboard::add(web, view, self.reports.clone());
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
        mtm: MainThreadMarker,
    ) -> Result<Native, String> {
        let state = self.state.get(mtm);
        // SAFETY: plain getters of a live view.
        let parent = unsafe { state.app.superview() }
            .filter(|parent| parent.window().is_some())
            .ok_or("Combine's window is gone")?;
        self.listen(view, config, mtm);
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
            .build_as_child(&Parent(parent))
            .map_err(|error| error.to_string())?;
        let web = native.webview().into_super();
        // While the window is resized it stays where it is from the top.
        web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        let navigation = Navigation::new(
            view,
            Home::Page(content.key.clone()),
            self.reports.clone(),
            mtm,
        );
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
            _navigation: navigation,
            _permissions: permissions,
            title: Some(title),
        })
    }
}

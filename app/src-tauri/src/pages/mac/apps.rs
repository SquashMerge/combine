//! The view of an app URL (#520): an ordinary web page of the program at that address. It gets no
//! more of Combine than any other page here, and as little of the Mac; only what it may load isn't
//! limited, as in a browser.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_app_kit::NSAutoresizingMaskOptions;
use objc2_foundation::{NSString, NSURLRequest, NSURL, NSUUID};
use objc2_web_kit::{WKNavigation, WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use wry::{WebViewBuilder, WebViewBuilderExtDarwin, WebViewBuilderExtMacos, WebViewExtMacOS};

use super::super::console::CONSOLE_SCRIPT;
use super::super::engine::{AppContent, AppEngine, Go, OpenError, Place, ViewEvent, ViewId};
use super::super::gesture::Gestures;
use super::super::links::Home;
use super::copy::{self, Holder};
use super::delegates::{Navigation, Permissions};
use super::fence::Fence;
use super::title::Title;
use super::{enforce, no_files, system_version, Entry, MacEngine, Native, Parent, Shared};

/// None when that is no address.
fn load(web: &WKWebView, address: &str) -> Option<Retained<WKNavigation>> {
    let url = NSURL::URLWithString(&NSString::from_str(address))?;
    // SAFETY: a call on a live view, on the main thread.
    unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&url)) }
}

impl AppEngine for MacEngine {
    fn open_app(&self, view: ViewId, content: AppContent, place: Place, visible: bool) {
        self.run_for(view, move |shared, mtm| {
            let entry = Entry {
                place,
                visible,
                native: None,
                news: None,
                selection: None,
            };
            let state = shared.state.get(mtm);
            state.views.borrow_mut().insert(view, entry);
            if !content.is_copy() {
                state.see_through();
            }
            match shared.build_app(view, &content, mtm) {
                Ok(native) => shared.shown(view, native, mtm),
                Err(error) => {
                    state.views.borrow_mut().remove(&view);
                    shared.say(view, ViewEvent::NotOpened(error));
                }
            }
        });
    }

    fn go(&self, view: ViewId, to: Go) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            let Some(native) = views.get(&view).and_then(|entry| entry.native.as_ref()) else {
                return;
            };
            // SAFETY: calls on a live view, on the main thread.
            unsafe {
                match to {
                    Go::Back => drop(native.web.goBack()),
                    Go::Forward => drop(native.web.goForward()),
                    Go::Reload => drop(native.web.reload()),
                    Go::To(address) => drop(load(&native.web, &address)),
                }
            }
        });
    }

    fn lead(&self, view: ViewId, address: String, step: u64) {
        self.run_for(view, move |shared, mtm| {
            let views = shared.state.get(mtm).views.borrow();
            if let Some(native) = views.get(&view).and_then(|entry| entry.native.as_ref()) {
                let load = load(&native.web, &address);
                native.navigation.lead(&native.web, step, address, load);
            }
        });
    }
}

impl Shared {
    fn build_app(
        &self,
        view: ViewId,
        content: &AppContent,
        mtm: MainThreadMarker,
    ) -> Result<Native, OpenError> {
        let failed = |why: &str| OpenError::Engine(why.to_owned());
        let system = system_version();
        if system < self.needs.system {
            return Err(OpenError::Engine(format!(
                "macOS {system} has no data store for a page of its own"
            )));
        }
        let state = self.state.get(mtm);
        // SAFETY: plain getters of a live view.
        let parent = unsafe { state.app.superview() }
            .filter(|parent| parent.window().is_some())
            .ok_or_else(|| failed("Combine's window is gone"))?;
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
            // What shows something of the system is off as in any page. Where the engine can't be
            // told, its asking is still refused. The network is the app's, WebRTC included, but no
            // connection is made to another site as its link is pressed, where the engine has a
            // switch for that.
            enforce::switch_off(&config.preferences(), &[], &["LinkPreconnect"])
                .map_err(OpenError::NotEnforced)?;
            config
        };
        self.listen(view, &config, mtm);
        let holder = (content.is_copy()).then(|| Holder::new(parent.clone(), mtm));
        let into = holder.as_ref().map_or(parent, Holder::view);
        let id = format!("combine-app-url-{}", view.0);
        let native = WebViewBuilder::new()
            .with_id(&id)
            .with_webview_configuration(config)
            .with_visible(false)
            .with_focused(false)
            .with_devtools(false)
            .with_allow_link_preview(false)
            .with_initialization_script(CONSOLE_SCRIPT)
            .with_drag_drop_handler(no_files(view, self.reports.clone()))
            .build_as_child(&Parent(into))
            .map_err(|error| OpenError::Engine(error.to_string()))?;
        let web: Retained<WKWebView> = native.webview().into_super();
        // While the window is resized it stays where it is from the top.
        web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        if content.is_copy() {
            copy::prepare(&web, content.scheme);
        }
        let home = Home::App(content.app.clone());
        let navigation = Navigation::new(view, home, self.reports.clone(), mtm);
        let gestures = Gestures::of(view);
        navigation.forgets(gestures.clone());
        let app = Some(content.app.clone());
        let permissions = Permissions::new(view, app, self.reports.clone(), mtm);
        // SAFETY: calls on a live view on the main thread, with delegates `Native` keeps.
        unsafe {
            // wry's own delegates let a page have the camera, files and full screen.
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*permissions)));
            enforce::quiet(&web.configuration().preferences());
        }
        let title = content
            .is_copy()
            .then(|| Title::of(view, web.clone(), self.reports.clone(), mtm));
        if load(&web, &content.address).is_none() {
            return Err(failed("the page has no address"));
        }
        Ok(Native {
            view: native,
            web,
            navigation,
            _permissions: permissions,
            // The user's tab has the app's own name on it.
            title,
            holder,
            fence: Fence::of(gestures.clone()),
            gestures,
            own: None,
        })
    }
}

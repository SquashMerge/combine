//! The view of an app URL (#520): an ordinary web page of the program at that address. It gets no
//! more of Combine than any other page here, and as little of the Mac; only what it may load isn't
//! limited, as in a browser.

use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::MainThreadMarker;
use objc2_app_kit::NSAutoresizingMaskOptions;
use objc2_foundation::{NSString, NSURLRequest, NSURL, NSUUID};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration, WKWebsiteDataStore};
use wry::{WebViewBuilder, WebViewBuilderExtDarwin, WebViewBuilderExtMacos, WebViewExtMacOS};

use super::super::engine::{AppContent, AppEngine, Go, OpenError, Place, ViewEvent, ViewId};
use super::delegates::{Home, Navigation, Permissions};
use super::messages::CONSOLE_SCRIPT;
use super::{enforce, no_files, system_version, Entry, MacEngine, Native, Parent, Shared};

fn load(web: &WKWebView, address: &str) -> bool {
    let Some(url) = NSURL::URLWithString(&NSString::from_str(address)) else {
        return false;
    };
    // SAFETY: a call on a live view, on the main thread.
    unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&url)) };
    true
}

impl AppEngine for MacEngine {
    fn open_app(&self, view: ViewId, content: AppContent, place: Place, visible: bool) {
        self.run_for(view, move |shared, mtm| {
            let entry = Entry {
                place,
                visible,
                native: None,
            };
            let state = shared.state.get(mtm);
            state.views.borrow_mut().insert(view, entry);
            state.see_through();
            match shared.build_app(view, &content, mtm) {
                Ok(native) => shared.shown(view, native, mtm),
                Err(text) => {
                    state.views.borrow_mut().remove(&view);
                    shared.say(view, ViewEvent::NotOpened(OpenError::Engine(text)));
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
}

impl Shared {
    fn build_app(
        &self,
        view: ViewId,
        content: &AppContent,
        mtm: MainThreadMarker,
    ) -> Result<Native, String> {
        let system = system_version();
        if system < self.needs.system {
            return Err(format!(
                "macOS {system} has no data store for a page of its own"
            ));
        }
        let state = self.state.get(mtm);
        // SAFETY: plain getters of a live view.
        let parent = unsafe { state.app.superview() }
            .filter(|parent| parent.window().is_some())
            .ok_or("Combine's window is gone")?;
        // SAFETY: made on the main thread; macOS 14 has a data store by identifier.
        let config = unsafe {
            let config = WKWebViewConfiguration::new(mtm);
            let id = NSUUID::from_bytes(content.store.0);
            config.setWebsiteDataStore(&WKWebsiteDataStore::dataStoreForIdentifier(&id, mtm));
            // What shows something of the system is off as in any page. Where the engine can't be
            // told, its asking is still refused. The network is the app's, WebRTC included.
            let _ = enforce::switch_off(&config.preferences(), &[]);
            config
        };
        self.listen(view, &config, mtm);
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
            .build_as_child(&Parent(parent))
            .map_err(|error| error.to_string())?;
        let web: Retained<WKWebView> = native.webview().into_super();
        // While the window is resized it stays where it is from the top.
        web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        let home = Home::App(content.app.clone());
        let navigation = Navigation::new(view, home, self.reports.clone(), mtm);
        let app = Some(content.app.clone());
        let permissions = Permissions::new(view, app, self.reports.clone(), mtm);
        // SAFETY: calls on a live view on the main thread, with delegates `Native` keeps.
        unsafe {
            // wry's own delegates let a page have the camera, files and full screen.
            web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*navigation)));
            web.setUIDelegate(Some(ProtocolObject::from_ref(&*permissions)));
            enforce::quiet(&web.configuration().preferences());
        }
        if !load(&web, &content.address) {
            return Err("the page has no address".to_owned());
        }
        Ok(Native {
            view: native,
            web,
            _navigation: navigation,
            _permissions: permissions,
            // The app's own name is on its tab.
            title: None,
        })
    }
}

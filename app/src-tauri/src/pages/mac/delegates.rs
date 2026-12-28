//! What a page asks of the app around it, and the answer, which is no: other addresses, new
//! windows, downloads, devices, dialogs, files. Each refusal is a line in the page's console. A
//! link to a site is handed on for the user to open.
//!
//! WebKit asks some of these only through calls that aren't public (`_webView:…`). Where it
//! doesn't make such a call, it refuses by itself.

use std::cell::RefCell;

use block2::DynBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, Bool};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{
    ns_string, NSArray, NSError, NSHTTPURLResponse, NSObject, NSObjectProtocol, NSString,
    NSURLAuthenticationChallenge, NSURLAuthenticationMethodServerTrust, NSURLCredential,
    NSURLSessionAuthChallengeDisposition, NSURL,
};
use objc2_web_kit::{
    WKDownload, WKMediaCaptureType, WKNavigation, WKNavigationAction, WKNavigationActionPolicy,
    WKNavigationDelegate, WKNavigationResponse, WKNavigationResponsePolicy, WKNavigationType,
    WKPermissionDecision, WKUIDelegate, WKWebView,
};

use combine_protocol::AppAddress;

use super::super::address::PageKey;
use super::super::console::{cut, ConsoleLine};
use super::super::engine::{AppEvent, EngineEvent, Led, LoadError, ViewEvent, ViewId};
use super::super::queue::LINK_MAX_BYTES;
use super::super::service::EngineReports;
use super::border::{answer, error_text, text};

/// What a refusal shows of an address or a dialog's text.
const SHOWN_MAX_BYTES: usize = 300;

/// An argument these methods don't read. A page may bring WebKit to pass null for it.
type Unread = *const AnyObject;

/// Where a page's navigation wants to go, as far as it matters: past what a link may have, one
/// address is as good as another.
fn target(action: &WKNavigationAction) -> String {
    // SAFETY: getters of a live action.
    unsafe { action.request() }
        .URL()
        .and_then(|url| url.absoluteString())
        .map_or_else(String::new, |url| text(&url, LINK_MAX_BYTES + 1))
}

/// Hands on a pressed link to a site, or refuses what it was.
fn link_or_refusal(action: &WKNavigationAction, what: &str) -> ViewEvent {
    let to = target(action);
    // SAFETY: a getter of a live action.
    let pressed = unsafe { action.navigationType() } == WKNavigationType::LinkActivated;
    if pressed && to.starts_with("https://") {
        ViewEvent::LinkPressed(to)
    } else {
        refused(format!("{what} {}", cut(to, SHOWN_MAX_BYTES)))
    }
}

fn address_of(web: &WKWebView) -> Option<String> {
    // SAFETY: a getter of a live view.
    let address = unsafe { web.URL() }.and_then(|url| url.absoluteString());
    address.map(|address| text(&address, LINK_MAX_BYTES))
}

/// Whether a program sends this to be kept as a file, whatever is in it.
fn is_attachment(response: &WKNavigationResponse) -> bool {
    // SAFETY: a getter of a live response.
    let response = unsafe { response.response() };
    let head = response
        .downcast_ref::<NSHTTPURLResponse>()
        .and_then(|response| response.valueForHTTPHeaderField(ns_string!("Content-Disposition")));
    head.is_some_and(|head| {
        let kind = text(&head, 32).trim_start().to_ascii_lowercase();
        kind.starts_with("attachment")
    })
}

fn is_of(error: &NSError, domain: &str) -> bool {
    text(&error.domain(), 64) == domain
}

/// A load that was cancelled, and one that was refused here: neither is a failure.
fn is_no_failure(error: *mut NSError) -> bool {
    // SAFETY: WebKit passes null or an error that lives for the call.
    unsafe { error.as_ref() }.is_some_and(|error| {
        (error.code() == -999 && is_of(error, "NSURLErrorDomain"))
            || (error.code() == 102 && is_of(error, "WebKitErrorDomain"))
    })
}

/// `string`, as far as a refusal shows it.
fn shown(string: &NSString) -> String {
    cut(text(string, SHOWN_MAX_BYTES + 1), SHOWN_MAX_BYTES)
}

fn refused(what: impl Into<String>) -> ViewEvent {
    ViewEvent::Console(ConsoleLine::refused(what))
}

/// Whose page a view shows.
pub enum Home {
    /// A web panel's: its own files, and nothing else.
    Page(PageKey),
    /// A running app's: its origin, with any frame it likes in it.
    App(AppAddress),
}

pub struct NavigationIvars {
    view: ViewId,
    home: Home,
    reports: EngineReports,
    /// Where an agent's step leads, until it is told how that ended.
    lead: RefCell<Option<Lead>>,
}

/// One [`super::super::engine::AppEngine::lead`].
struct Lead {
    step: u64,
    address: String,
    load: Retained<WKNavigation>,
    /// Its document came. The next that is whole is where it led, though a page may have sent it
    /// on by a script.
    came: bool,
}

impl Lead {
    fn is(&self, load: Unread) -> bool {
        std::ptr::addr_eq(Retained::as_ptr(&self.load), load)
    }
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageNavigation"]
    #[ivars = NavigationIvars]
    pub struct Navigation;

    unsafe impl NSObjectProtocol for Navigation {}

    unsafe impl WKNavigationDelegate for Navigation {
        #[unsafe(method(webView:decidePolicyForNavigationAction:decisionHandler:))]
        fn decide(
            &self,
            _: Unread,
            action: Option<&WKNavigationAction>,
            decide: &DynBlock<dyn Fn(WKNavigationActionPolicy)>,
        ) {
            let nowhere = || Some(refused("A page can't go to an address that isn't told."));
            let event = self.answer(nowhere(), || action.map_or_else(nowhere, |a| self.judge(a)));
            let policy = if event.is_none() {
                WKNavigationActionPolicy::Allow
            } else {
                WKNavigationActionPolicy::Cancel
            };
            self.answer((), || decide.call((policy,)));
            if let Some(event) = event {
                self.say(event);
            }
        }

        #[unsafe(method(webView:decidePolicyForNavigationResponse:decisionHandler:))]
        fn decide_response(
            &self,
            _: Unread,
            response: Option<&WKNavigationResponse>,
            decide: &DynBlock<dyn Fn(WKNavigationResponsePolicy)>,
        ) {
            // SAFETY: a getter of a live response.
            let can = |response| unsafe { WKNavigationResponse::canShowMIMEType(response) }
                && !(matches!(self.ivars().home, Home::App(_)) && is_attachment(response));
            if self.answer(false, || response.is_some_and(can)) {
                self.answer((), || decide.call((WKNavigationResponsePolicy::Allow,)));
            } else {
                self.answer((), || decide.call((WKNavigationResponsePolicy::Cancel,)));
                self.say(refused("A page can't download files."));
            }
        }

        #[unsafe(method(webView:navigationAction:didBecomeDownload:))]
        fn action_download(&self, _: Unread, _: Unread, download: Option<&WKDownload>) {
            self.stop(download);
        }

        #[unsafe(method(webView:navigationResponse:didBecomeDownload:))]
        fn response_download(
            &self,
            _: Unread,
            _: Unread,
            download: Option<&WKDownload>,
        ) {
            self.stop(download);
        }

        #[unsafe(method(webView:didFinishNavigation:))]
        fn finished(&self, web: Option<&WKWebView>, _: Unread) {
            self.say(ViewEvent::Loaded);
            self.answer((), || self.at(web, false, self.led(true, |lead| lead.came)));
        }

        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, web: Option<&WKWebView>, load: Unread) {
            self.answer((), || {
                if let Some(lead) = &mut *self.ivars().lead.borrow_mut() {
                    lead.came |= lead.is(load);
                }
                self.at(web, true, None);
            });
        }

        #[unsafe(method(webView:didFailProvisionalNavigation:withError:))]
        fn failed_early(&self, web: Option<&WKWebView>, load: Unread, error: *mut NSError) {
            self.failed(error);
            self.answer((), || {
                self.not_loaded(error);
                // What was refused, was a file, or gave way to where the page itself went.
                let led = self.led(false, |lead| lead.is(load));
                if led.is_some() && is_no_failure(error) {
                    self.at(web, false, led);
                }
            });
        }

        #[unsafe(method(webView:didFailNavigation:withError:))]
        fn failed_late(&self, _: Unread, _: Unread, error: *mut NSError) {
            self.failed(error);
            self.answer((), || {
                if !is_no_failure(error) {
                    self.say_app(AppEvent::CutOff(error_text(error)));
                }
            });
        }

        #[unsafe(method(webViewWebContentProcessDidTerminate:))]
        fn crashed(&self, _: Unread) {
            self.say(ViewEvent::Crashed);
        }

        /// A site is known by its certificate, as anywhere. Nothing else is asked or given: no
        /// password, no certificate of the user's.
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(
            &self,
            _: Unread,
            challenge: Option<&NSURLAuthenticationChallenge>,
            given: &DynBlock<
                dyn Fn(NSURLSessionAuthChallengeDisposition, *mut NSURLCredential),
            >,
        ) {
            let is_certificate = self.answer(false, || {
                challenge.is_some_and(|challenge| {
                    let method = challenge.protectionSpace().authenticationMethod();
                    // SAFETY: a constant of Foundation.
                    *method == *unsafe { NSURLAuthenticationMethodServerTrust }
                })
            });
            if is_certificate {
                let usual = NSURLSessionAuthChallengeDisposition::PerformDefaultHandling;
                self.answer((), || given.call((usual, std::ptr::null_mut())));
            } else {
                let no = NSURLSessionAuthChallengeDisposition::RejectProtectionSpace;
                self.answer((), || given.call((no, std::ptr::null_mut())));
                self.say(refused("A site asked for a password or a certificate; a page has none."));
            }
        }
    }

    impl Navigation {
        /// A script changed the address without a load.
        #[unsafe(method(_webView:navigation:didSameDocumentNavigation:))]
        fn moved(&self, web: Option<&WKWebView>, load: Unread, _: isize) {
            self.answer((), || {
                let address = web.and_then(address_of);
                // Another part of the document that is there: nothing is loaded for it.
                let led = self.led(true, |lead| {
                    lead.is(load) || address.as_ref() == Some(&lead.address)
                });
                self.at(web, false, led);
            });
        }

        #[unsafe(method(_webViewWebProcessDidBecomeUnresponsive:))]
        fn hangs(&self, _: Unread) {
            self.say(ViewEvent::Hangs(true));
        }

        #[unsafe(method(_webViewWebProcessDidBecomeResponsive:))]
        fn answers(&self, _: Unread) {
            self.say(ViewEvent::Hangs(false));
        }

        #[unsafe(method(_webView:contextMenuDidCreateDownload:))]
        fn menu_download(&self, _: Unread, download: Option<&WKDownload>) {
            self.stop(download);
        }

        #[unsafe(method(_webView:contentRuleListWithIdentifier:performedAction:forURL:))]
        fn rule_applied(
            &self,
            _: Unread,
            _: Unread,
            action: Option<&AnyObject>,
            url: Option<&NSURL>,
        ) {
            self.answer((), || {
                // SAFETY: a getter of the action WebKit passes here.
                let blocked = |action: &AnyObject| unsafe { msg_send![action, blockedLoad] };
                if action.is_some_and(blocked) {
                    self.ivars().reports.line(self.ivars().view, || {
                        let url = shown(&*url?.absoluteString()?);
                        Some(ConsoleLine::refused(format!("The page may not reach {url}.")))
                    });
                }
            });
        }
    }
);

impl Navigation {
    pub fn new(
        view: ViewId,
        home: Home,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(NavigationIvars {
            view,
            home,
            reports,
            lead: RefCell::default(),
        });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    /// `load` leads to `address` for an agent's step. Nothing of it was told yet: that comes in a
    /// later turn of the main thread.
    pub fn lead(
        &self,
        web: &WKWebView,
        step: u64,
        address: String,
        load: Option<Retained<WKNavigation>>,
    ) {
        let lead = load.map(|load| Lead {
            step,
            address,
            load,
            came: false,
        });
        let nowhere = lead.is_none();
        self.ivars().lead.replace(lead);
        if nowhere {
            self.at(Some(web), false, Some(Led { step, there: false }));
        }
    }

    /// How the agent's step ended, if this is its end.
    fn led(&self, there: bool, ends: impl FnOnce(&Lead) -> bool) -> Option<Led> {
        let lead = self.ivars().lead.borrow_mut().take_if(|lead| ends(lead))?;
        let step = lead.step;
        Some(Led { step, there })
    }

    fn say(&self, event: ViewEvent) {
        let NavigationIvars { view, reports, .. } = self.ivars();
        reports.send(EngineEvent::View(*view, event));
    }

    fn say_app(&self, event: AppEvent) {
        let NavigationIvars {
            view,
            home,
            reports,
            ..
        } = self.ivars();
        if matches!(home, Home::App(_)) {
            reports.send(EngineEvent::App(*view, event));
        }
    }

    /// Tells where an app's page is.
    fn at(&self, web: Option<&WKWebView>, new: bool, led: Option<Led>) {
        let Some(web) = web else {
            return;
        };
        // SAFETY: getters of a live view.
        let (back, forward) = unsafe { (web.canGoBack(), web.canGoForward()) };
        if let Some(address) = address_of(web) {
            self.say_app(AppEvent::At {
                address,
                back,
                forward,
                new,
                led,
            });
        }
    }

    fn not_loaded(&self, error: *mut NSError) {
        let Home::App(app) = &self.ivars().home else {
            return;
        };
        if is_no_failure(error) {
            return;
        }
        // SAFETY: WebKit passes null or an error that lives for the call.
        let known = unsafe { error.as_ref() };
        let code = known.map(NSError::code);
        let why = match code.filter(|_| known.is_some_and(|e| is_of(e, "NSURLErrorDomain"))) {
            // Can't connect; and the certificate errors.
            Some(-1004) => LoadError::NobodyAnswers,
            Some(-1206..=-1200) => LoadError::Certificate,
            _ => LoadError::Other(error_text(error)),
        };
        // `NSURLErrorFailingURLErrorKey`.
        let key = ns_string!("NSErrorFailingURLKey");
        let address = known
            .and_then(|error| error.userInfo().objectForKey(key))
            .and_then(|url| url.downcast::<NSURL>().ok()?.absoluteString())
            .map(|address| text(&address, LINK_MAX_BYTES))
            .filter(|address| app.owns(address));
        self.say_app(AppEvent::NotLoaded {
            address: address.unwrap_or_default(),
            why,
        });
    }

    /// None when an app's page may go there. A frame of it may go anywhere, as in a browser.
    fn judge_app(&self, app: &AppAddress, action: &WKNavigationAction) -> Option<ViewEvent> {
        let to = target(action);
        // SAFETY: getters of a live action and frame.
        let main =
            unsafe { action.targetFrame() }.is_none_or(|frame| unsafe { frame.isMainFrame() });
        if !main || app.owns(&to) || to == "about:blank" {
            return None;
        }
        if to.starts_with("https://") || to.starts_with("http://") {
            return Some(ViewEvent::LinkPressed(to));
        }
        let to = cut(to, SHOWN_MAX_BYTES);
        Some(refused(format!("A page can't go to {to}")))
    }

    fn answer<T>(&self, otherwise: T, call: impl FnOnce() -> T) -> T {
        let NavigationIvars { view, reports, .. } = self.ivars();
        answer(*view, reports, otherwise, call)
    }

    /// None when the page may go there: to its own files, or a frame it writes itself.
    fn judge(&self, action: &WKNavigationAction) -> Option<ViewEvent> {
        // SAFETY: getters of a live action.
        let (download, frame) = unsafe { (action.shouldPerformDownload(), action.targetFrame()) };
        if download {
            return Some(refused("A page can't download files."));
        }
        let key = match &self.ivars().home {
            Home::Page(key) => key,
            Home::App(app) => return self.judge_app(app, action),
        };
        let Some(frame) = frame else {
            return Some(link_or_refusal(action, "A page can't open a window:"));
        };
        let to = target(action);
        // SAFETY: a getter of a live frame.
        let own = if unsafe { frame.isMainFrame() } {
            key.owns(&to)
        } else {
            to.starts_with("about:")
        };
        (!own).then(|| link_or_refusal(action, "A page can't go to"))
    }

    fn stop(&self, download: Option<&WKDownload>) {
        self.answer((), || {
            if let Some(download) = download {
                // SAFETY: a call on a live download, on the main thread.
                unsafe { download.cancel(None) };
            }
        });
        self.say(refused("A page can't download files."));
    }

    fn failed(&self, error: *mut NSError) {
        self.answer((), || {
            if !is_no_failure(error) {
                self.say(ViewEvent::Failed(error_text(error)));
            }
        });
    }
}

pub struct PermissionsIvars {
    view: ViewId,
    /// Set for an app's page, whose links to itself open in the same view.
    app: Option<AppAddress>,
    reports: EngineReports,
}

/// The items of the page's menu that would save a file, open a window or share something.
fn is_refused_item(identifier: &str) -> bool {
    [
        "Download",
        "NewWindow",
        "Share",
        "FullScreen",
        "PictureInPicture",
    ]
    .iter()
    .any(|part| identifier.contains(part))
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePagePermissions"]
    #[ivars = PermissionsIvars]
    pub struct Permissions;

    unsafe impl NSObjectProtocol for Permissions {}

    unsafe impl WKUIDelegate for Permissions {
        #[unsafe(method_id(webView:createWebViewWithConfiguration:forNavigationAction:windowFeatures:))]
        fn window(
            &self,
            web: Option<&WKWebView>,
            _: Unread,
            action: Option<&WKNavigationAction>,
            _: Unread,
        ) -> Option<Retained<WKWebView>> {
            self.answer((), || {
                let what = "A page can't open a window:";
                match (&self.ivars().app, web, action) {
                    (Some(app), Some(web), Some(action)) => self.window_of_app(app, web, action),
                    (_, _, Some(action)) => self.say(link_or_refusal(action, what)),
                    (_, _, None) => self.say(refused(what)),
                }
            });
            None
        }

        #[unsafe(method(webView:runJavaScriptAlertPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn alert(
            &self,
            _: Unread,
            message: Option<&NSString>,
            _: Unread,
            done: &DynBlock<dyn Fn()>,
        ) {
            self.answer((), || done.call(()));
            self.dialog("alert", message);
        }

        #[unsafe(method(webView:runJavaScriptConfirmPanelWithMessage:initiatedByFrame:completionHandler:))]
        fn confirm(
            &self,
            _: Unread,
            message: Option<&NSString>,
            _: Unread,
            done: &DynBlock<dyn Fn(Bool)>,
        ) {
            self.answer((), || done.call((Bool::NO,)));
            self.dialog("confirm", message);
        }

        #[unsafe(method(webView:runJavaScriptTextInputPanelWithPrompt:defaultText:initiatedByFrame:completionHandler:))]
        fn prompt(
            &self,
            _: Unread,
            message: Option<&NSString>,
            _: Unread,
            _: Unread,
            done: &DynBlock<dyn Fn(*mut NSString)>,
        ) {
            self.answer((), || done.call((std::ptr::null_mut(),)));
            self.dialog("prompt", message);
        }

        #[unsafe(method(webView:requestMediaCapturePermissionForOrigin:initiatedByFrame:type:decisionHandler:))]
        fn capture(
            &self,
            _: Unread,
            _: Unread,
            _: Unread,
            kind: WKMediaCaptureType,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            self.answer((), || decide.call((WKPermissionDecision::Deny,)));
            self.refuse(match kind {
                WKMediaCaptureType::Camera => "A page can't use the camera.",
                WKMediaCaptureType::Microphone => "A page can't use the microphone.",
                _ => "A page can't use the camera or the microphone.",
            });
        }

        #[unsafe(method(webView:runOpenPanelWithParameters:initiatedByFrame:completionHandler:))]
        fn files(
            &self,
            _: Unread,
            _: Unread,
            _: Unread,
            done: &DynBlock<dyn Fn(*mut NSArray<NSURL>)>,
        ) {
            self.answer((), || done.call((std::ptr::null_mut(),)));
            self.refuse("A page can't pick files.");
        }
    }

    impl Permissions {
        #[unsafe(method(_webView:requestGeolocationPermissionForFrame:decisionHandler:))]
        fn location(&self, _: Unread, _: Unread, decide: &DynBlock<dyn Fn(Bool)>) {
            self.answer((), || decide.call((Bool::NO,)));
            self.refuse("A page can't have the location.");
        }

        #[unsafe(method(_webView:requestGeolocationPermissionForOrigin:initiatedByFrame:decisionHandler:))]
        fn location_of_origin(
            &self,
            _: Unread,
            _: Unread,
            _: Unread,
            decide: &DynBlock<dyn Fn(WKPermissionDecision)>,
        ) {
            self.answer((), || decide.call((WKPermissionDecision::Deny,)));
            self.refuse("A page can't have the location.");
        }

        #[unsafe(method(_webView:requestNotificationPermissionForSecurityOrigin:decisionHandler:))]
        fn notifications(&self, _: Unread, _: Unread, decide: &DynBlock<dyn Fn(Bool)>) {
            self.answer((), || decide.call((Bool::NO,)));
            self.refuse("A page can't send notifications.");
        }

        #[unsafe(method(_webView:requestDisplayCapturePermissionForOrigin:initiatedByFrame:withSystemAudio:decisionHandler:))]
        fn screen(
            &self,
            _: Unread,
            _: Unread,
            _: Unread,
            _: Bool,
            decide: &DynBlock<dyn Fn(isize)>,
        ) {
            // `_WKDisplayCapturePermissionDecisionDeny`.
            self.answer((), || decide.call((0,)));
            self.refuse("A page can't record the screen.");
        }

        #[unsafe(method(_webView:requestSpeechRecognitionPermissionForOrigin:decisionHandler:))]
        fn speech(&self, _: Unread, _: Unread, decide: &DynBlock<dyn Fn(Bool)>) {
            self.answer((), || decide.call((Bool::NO,)));
            self.refuse("A page can't listen.");
        }

        #[unsafe(method(_webView:printFrame:))]
        fn print(&self, _: Unread, _: Unread) {
            self.refuse("A page can't print.");
        }

        #[unsafe(method(_webView:saveDataToFile:suggestedFilename:mimeType:originatingURL:))]
        fn save(
            &self,
            _: Unread,
            _: Unread,
            _: Unread,
            _: Unread,
            _: Unread,
        ) {
            self.refuse("A page can't download files.");
        }

        #[unsafe(method(_webView:getContextMenuFromProposedMenu:forElement:userInfo:completionHandler:))]
        fn menu(
            &self,
            _: Unread,
            menu: Option<&AnyObject>,
            _: Unread,
            _: Unread,
            done: &DynBlock<dyn Fn(*const AnyObject)>,
        ) {
            let strip = |menu: &AnyObject| {
                // SAFETY: calls on the live NSMenu WebKit passes here, with the types they take.
                unsafe {
                    let items: Retained<NSArray<AnyObject>> = msg_send![menu, itemArray];
                    for item in &items {
                        let name: Option<Retained<NSString>> = msg_send![&*item, identifier];
                        if name.is_some_and(|name| is_refused_item(&text(&name, 256))) {
                            let _: () = msg_send![menu, removeItem: &*item];
                        }
                    }
                }
                menu as Unread
            };
            // No menu rather than one that still has them.
            let none = std::ptr::null();
            let menu = self.answer(none, || menu.map_or(none, strip));
            self.answer((), || done.call((menu,)));
        }
    }
);

impl Permissions {
    pub fn new(
        view: ViewId,
        app: Option<AppAddress>,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(PermissionsIvars { view, app, reports });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn say(&self, event: ViewEvent) {
        let PermissionsIvars { view, reports, .. } = self.ivars();
        reports.send(EngineEvent::View(*view, event));
    }

    /// A tab has one page, so a new window of the app's takes its place, and any other is offered
    /// to the browser.
    fn window_of_app(&self, app: &AppAddress, web: &WKWebView, action: &WKNavigationAction) {
        let to = target(action);
        if app.owns(&to) {
            // SAFETY: calls on a live view and action, on the main thread.
            unsafe { web.loadRequest(&action.request()) };
        } else if to.starts_with("https://") || to.starts_with("http://") {
            self.say(ViewEvent::LinkPressed(to));
        } else {
            let to = cut(to, SHOWN_MAX_BYTES);
            self.say(refused(format!("A page can't open a window: {to}")));
        }
    }

    fn answer<T>(&self, otherwise: T, call: impl FnOnce() -> T) -> T {
        let PermissionsIvars { view, reports, .. } = self.ivars();
        answer(*view, reports, otherwise, call)
    }

    fn refuse(&self, what: &str) {
        self.say(refused(what));
    }

    fn dialog(&self, kind: &str, message: Option<&NSString>) {
        self.answer((), || {
            let message = message.map(shown).unwrap_or_default();
            self.refuse(&format!("A page can't show dialogs: {kind}({message:?})"));
        });
    }
}

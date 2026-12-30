//! The view of an app URL (#555): an ordinary web page of the program at that address. It gets no
//! more of Combine than any other page here, and as little of the computer; only what it may load
//! isn't limited, but for what may take its place.
//!
//! WebKitGTK doesn't say whether a load it asks about is the page's or a frame's. So a filter holds
//! the page to its origin, before anything is asked of another, and the question that comes with
//! the answer does so again. The filter is shown to be in force before the program is asked for
//! anything: the view is told to go where it blocks.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Instant;

use combine_protocol::AppAddress;
use gtk::glib;
use gtk::prelude::*;
use gtk::{gio, gio::IOErrorEnum};
use webkit2gtk::{
    LoadEvent, NavigationAction, NavigationPolicyDecision, NavigationPolicyDecisionExt,
    PolicyDecision, PolicyDecisionExt, PolicyDecisionType, ResponsePolicyDecision,
    ResponsePolicyDecisionExt, URIRequest, URIRequestExt, URIResponseExt, URISchemeRequestExt,
    UserContentManager, WebContext, WebContextExt, WebResource, WebView, WebViewExt,
};

use super::super::address::SCHEME;
use super::super::console::cut;
use super::super::engine::{
    AppContent, AppEngine, AppEvent, EngineEvent, Go, Led, LoadError, OpenError, Place, ViewEvent,
    ViewId,
};
use super::super::gesture::Gestures;
use super::super::links::{elsewhere, judge_window, refused};
use super::super::queue::LINK_MAX_BYTES;
use super::super::steps::AGENT_WORLD;
use super::border::answer;
use super::clipboard::Shield;
use super::delegates::{self, target, Voice, NO_DOWNLOAD};
use super::enforce::{self, Filter};
use super::going::{Fails, Going, HEADER};
use super::{
    messages, sandbox, scheme, text, title, Entry, LinuxEngine, Made, Native, Shared, Whose,
};

const NOT_THERE: &str = "A page can't go to";
/// The engine connects to a link's site as it is pressed, before the filter is asked.
const CONNECTS_FIRST: &str = "LinkPreconnect";
const NOT_IN_FORCE: &str = "they are not in force";
const WHERE: &str = "location.href";

/// Where the view is told to go first. The filter has to stop it before the handler hears of it.
fn blocked_address() -> String {
    format!("{SCHEME}://check/")
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Check {
    Runs,
    /// The handler was asked for what the filter has to block.
    Heard,
    Passed,
}

/// What is known of an app's page.
pub struct App {
    voice: Voice,
    address: AppAddress,
    /// Where it starts.
    first: String,
    check: Cell<Check>,
    /// The check has to be over before then.
    until: Instant,
    going: RefCell<Going>,
    /// The number of the last `go`. The first is any, so it says nothing of how many there were.
    number: Cell<u32>,
    /// How many documents came. None before the first is there.
    documents: Cell<u64>,
    /// The page's document is asked where it is, and once more after that.
    asks: Cell<Option<bool>>,
    /// Where a redirect that was asked about last leads, if that isn't the app's. The engine tells of
    /// one that the filter stopped by the address before it. It may be a frame's: then a line says
    /// it wrong, and nothing else.
    redirect: RefCell<Option<String>>,
    /// Told last: the address, and whether there is a way back and forward.
    at: RefCell<Option<(String, bool, bool)>>,
    /// The last load failed, so what is there still isn't where the page is.
    is_lost: Cell<bool>,
}

/// The `go` a request is for, if any.
fn number_in(request: Option<&URIRequest>) -> Option<String> {
    let one = request?.http_headers()?.one(HEADER)?;
    Some(one.chars().take(16).collect())
}

/// Whether a program sends this to be kept as a file, whatever is in it.
fn is_attachment(response: &ResponsePolicyDecision) -> bool {
    let head = response
        .response()
        .and_then(|response| response.http_headers()?.one("Content-Disposition"));
    head.is_some_and(|head| {
        let kind = head.trim_start().get(.."attachment".len());
        kind.is_some_and(|kind| kind.eq_ignore_ascii_case("attachment"))
    })
}

impl App {
    fn new(content: &AppContent, voice: Voice, until: Instant) -> App {
        App {
            voice,
            address: content.app.clone(),
            first: content.address.clone(),
            check: Cell::new(Check::Runs),
            until,
            going: RefCell::default(),
            number: Cell::new(glib::random_int()),
            documents: Cell::default(),
            asks: Cell::default(),
            redirect: RefCell::default(),
            at: RefCell::default(),
            is_lost: Cell::default(),
        }
    }

    pub fn is_open(&self) -> bool {
        self.check.get() == Check::Passed
    }

    fn say(&self, event: AppEvent) {
        let Voice { view, reports } = &self.voice;
        reports.send(EngineEvent::App(*view, event));
    }

    fn may_be_at(&self, address: &str) -> bool {
        self.address.owns(address) || address == "about:blank"
    }

    /// Tells where the page is, if that is new.
    fn tell(&self, web: &WebView, address: String, new: bool, led: Option<Led>) {
        let at = (address, web.can_go_back(), web.can_go_forward());
        if !new && led.is_none() && self.at.borrow().as_ref() == Some(&at) {
            return;
        }
        self.at.replace(Some(at.clone()));
        let (address, back, forward) = at;
        self.say(AppEvent::At {
            address,
            back,
            forward,
            new,
            led,
        });
    }

    /// How a `go` ended, with the page where it was before.
    fn ended(&self, web: &WebView, led: Option<Led>) {
        if led.is_some() {
            let at = self
                .at
                .borrow()
                .as_ref()
                .map(|(address, ..)| address.clone());
            self.tell(web, at.unwrap_or_default(), false, led);
        }
    }

    fn lead(&self, web: &WebView, address: &str, step: u64) {
        let number = self.number.get().wrapping_add(1);
        self.number.set(number);
        let number = number.to_string();
        let request = URIRequest::new(address);
        if let Some(headers) = request.http_headers() {
            headers.replace(HEADER, &number);
        }
        self.going.borrow_mut().lead(step, number);
        web.load_request(&request);
    }

    /// Asks the document where it is, in a world of ours. The view's own address says it too early:
    /// also of a load that then goes nowhere.
    fn look(self: &Rc<Self>, web: &WebView) {
        if self.documents.get() == 0 {
            return;
        }
        if self.asks.get().is_some() {
            return self.asks.set(Some(true));
        }
        self.asks.set(Some(false));
        let (own, asked) = (Rc::clone(self), web.downgrade());
        let document = self.documents.get();
        web.evaluate_javascript(
            WHERE,
            Some(AGENT_WORLD),
            None,
            gio::Cancellable::NONE,
            move |said| {
                own.voice.answer((), || {
                    // One of the documents before.
                    if own.documents.get() != document {
                        return;
                    }
                    let again = own.asks.take() == Some(true);
                    let Some(web) = asked.upgrade() else { return };
                    if let Some(address) = said.ok().and_then(|said| text(&said, LINK_MAX_BYTES)) {
                        own.looked(&web, address);
                    }
                    if again {
                        own.look(&web);
                    }
                });
            },
        );
    }

    fn looked(&self, web: &WebView, address: String) {
        if self.is_lost.get() || self.going.borrow().is_loading() || !self.may_be_at(&address) {
            return;
        }
        let led = self.going.borrow_mut().looked(&address);
        self.tell(web, address, false, led);
    }

    fn look_soon(self: &Rc<Self>, web: &WebView) {
        let (own, web) = (Rc::clone(self), web.downgrade());
        glib::idle_add_local_once(move || {
            if let Some(web) = web.upgrade() {
                own.voice.answer((), || own.look(&web));
            }
        });
    }

    /// None when it may go on.
    fn decide(
        self: &Rc<Self>,
        web: &WebView,
        decision: &PolicyDecision,
        kind: PolicyDecisionType,
    ) -> Option<ViewEvent> {
        if !self.is_open() {
            return None;
        }
        if let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() {
            let to = response.request().and_then(|request| request.uri());
            let to = cut(to.map(String::from).unwrap_or_default(), LINK_MAX_BYTES + 1);
            if response.is_main_frame_main_resource() && !self.may_be_at(&to) {
                return Some(elsewhere(to, NOT_THERE));
            }
            let is_file = !response.is_mime_type_supported() || is_attachment(response);
            return is_file.then(|| refused(NO_DOWNLOAD));
        }
        // What becomes of a new window is asked as it is made.
        if kind == PolicyDecisionType::NewWindowAction {
            return None;
        }
        let navigation = decision.downcast_ref::<NavigationPolicyDecision>();
        let mut action = navigation.and_then(NavigationPolicyDecisionExt::navigation_action);
        let to = target(action.as_ref());
        let is_redirect = action.as_mut().is_some_and(NavigationAction::is_redirect);
        if is_redirect && !self.may_be_at(&to) {
            self.redirect.replace(Some(to.clone()));
        }
        let request = action.and_then(|action| action.request());
        let number = number_in(request.as_ref());
        let is_lead = self.going.borrow_mut().decided(number.as_deref(), &to);
        if is_lead && !self.may_be_at(&to) {
            // The filter would stop it as well. Here it is known to be no frame's.
            return Some(elsewhere(to, NOT_THERE));
        }
        self.look_soon(web);
        None
    }

    fn committed(&self, web: &WebView) {
        self.redirect.take();
        self.going.borrow_mut().committed();
        self.documents.set(self.documents.get() + 1);
        self.asks.set(None);
        self.is_lost.set(false);
        let address = cut(
            web.uri().map(String::from).unwrap_or_default(),
            LINK_MAX_BYTES,
        );
        if self.may_be_at(&address) {
            self.tell(web, address, true, None);
        } else {
            self.voice.say(ViewEvent::Strayed);
        }
    }

    /// `to` is where it was going, and `early` when nothing of it was shown.
    fn failed(self: &Rc<Self>, web: &WebView, to: &str, early: bool, error: &glib::Error) {
        if delegates::is_blocked(error) {
            let redirect = self.redirect.take().filter(|_| self.address.owns(to));
            let to = redirect.unwrap_or_else(|| cut(to.to_owned(), LINK_MAX_BYTES + 1));
            self.voice.say(elsewhere(to, NOT_THERE));
        }
        let how = if delegates::is_refused(error) {
            Fails::Refused
        } else if delegates::is_cancelled(error) {
            Fails::Cancelled
        } else {
            Fails::Broke
        };
        let led = self.going.borrow_mut().failed(how, early);
        self.ended(web, led);
        if how != Fails::Broke {
            return self.look(web);
        }
        let text = error.message().to_owned();
        if early {
            self.not_loaded(
                to,
                if error.matches(IOErrorEnum::ConnectionRefused) {
                    LoadError::NobodyAnswers
                } else {
                    LoadError::Other(text)
                },
            );
        } else {
            self.say(AppEvent::CutOff(text));
        }
    }

    fn not_loaded(&self, to: &str, why: LoadError) {
        self.is_lost.set(true);
        let address = Some(to).filter(|to| self.address.owns(to));
        let address = cut(address.unwrap_or_default().to_owned(), LINK_MAX_BYTES);
        self.say(AppEvent::NotLoaded { address, why });
    }
}

impl AppEngine for LinuxEngine {
    fn open_app(&self, view: ViewId, content: AppContent, place: Place, visible: bool) {
        self.run_for(view, move |shared| {
            let entry = Entry {
                place,
                visible,
                native: None,
                news: None,
                selection: None,
            };
            shared.views.borrow_mut().insert(view, entry);
            if content.is_copy() {
                scheme::look(shared.stage.app());
            }
            shared.open_app(view, content);
        });
    }

    fn go(&self, view: ViewId, to: Go) {
        self.run_for(view, move |shared| {
            // One that isn't open yet goes to its address anyway.
            let Some((web, _)) = shared.app(view).filter(|(_, app)| app.is_open()) else {
                return;
            };
            match to {
                Go::Back => web.go_back(),
                Go::Forward => web.go_forward(),
                Go::Reload => web.reload(),
                Go::To(address) => web.load_uri(&address),
            }
        });
    }

    fn lead(&self, view: ViewId, address: String, step: u64) {
        self.run_for(view, move |shared| {
            if let Some((web, app)) = shared.app(view).filter(|(_, app)| app.is_open()) {
                app.lead(&web, &address, step);
            }
        });
    }
}

impl Shared {
    fn app(&self, view: ViewId) -> Option<(WebView, Rc<App>)> {
        let views = self.views.borrow();
        let native = views.get(&view)?.native.as_ref()?;
        match &native.whose {
            Whose::App(app) => Some((native.view.clone(), Rc::clone(app))),
            Whose::Panel(_) => None,
        }
    }

    fn open_app(self: &Rc<Self>, view: ViewId, content: AppContent) {
        let shared = Rc::clone(self);
        sandbox::when_known(move || {
            answer(view, &shared.reports, (), || {
                shared.compile_app(view, content)
            });
        });
    }

    fn compile_app(self: &Rc<Self>, view: ViewId, content: AppContent) {
        let Some(rules) = (self.needs.app_rule_list)(&content.app) else {
            return self.opened_app(view, &content, None);
        };
        let shared = Rc::clone(self);
        let name = format!("app-{}", view.0);
        enforce::compile(&self.needs.rules, name, &rules, move |filter| {
            answer(view, &shared.reports, (), || match filter {
                Ok(filter) => shared.opened_app(view, &content, Some(&filter)),
                Err(text) => shared.not_opened(view, OpenError::NotEnforced(text)),
            });
        });
    }

    /// Makes the view, and has its filter checked before the program is asked for anything.
    fn opened_app(self: &Rc<Self>, view: ViewId, content: &AppContent, filter: Option<&Filter>) {
        // It may have been closed meanwhile.
        let Some((place, visible)) = ({
            let views = self.views.borrow();
            views.get(&view).map(|entry| (entry.place, entry.visible))
        }) else {
            return;
        };
        let native = match self.build_app(view, content, filter, place, visible) {
            Ok(native) => native,
            Err(error) => return self.not_opened(view, error),
        };
        let web = native.view.clone();
        if let Some(entry) = self.views.borrow_mut().get_mut(&view) {
            entry.native = Some(native);
        }
        web.load_uri(&blocked_address());
        let shared = Rc::downgrade(self);
        // The filter is asked once the page's process has started, and answers at once.
        glib::timeout_add_local_once(self.needs.start_time, move || {
            if let Some(shared) = shared.upgrade() {
                shared.checked_app(view, Err(OpenError::Slow));
            }
        });
    }

    fn build_app(
        self: &Rc<Self>,
        view: ViewId,
        content: &AppContent,
        filter: Option<&Filter>,
        place: Place,
        visible: bool,
    ) -> Result<Native, OpenError> {
        let needed: &[&str] = if content.is_copy() {
            &self.needs.copy_off
        } else {
            &[]
        };
        let settings =
            enforce::settings(&[CONNECTS_FIRST], needed).map_err(OpenError::NotEnforced)?;
        let kept = self.keep(content.store)?;
        let voice = Voice {
            view,
            reports: self.reports.clone(),
        };
        let app = Rc::new(App::new(
            content,
            voice.clone(),
            Instant::now() + self.needs.start_time,
        ));
        answer_nothing(&kept.context, &app);
        let own = UserContentManager::new();
        if let Some(filter) = filter {
            filter.add_to(&own);
        }
        messages::listen(&own, view, self.reports.clone());
        let shield = Shield::give(view, content.is_copy(), &own, self.reports.clone());
        let web = kept.view(&own, &settings);
        stay(&web, &app);
        self.follow_app(&web, &app);
        if content.is_copy() {
            // The user's tab has the app's own name on it.
            title::follow(&web, &voice);
        }
        let opened = Rc::clone(&app);
        let made = Made {
            web,
            kept,
            whose: Whose::App(app),
            gestures: Gestures::of(view),
            shield,
            store: content.store,
        };
        Ok(self.made(made, &voice, place, visible, move || opened.is_open()))
    }

    /// Hears what becomes of the view's loads: first the check's, then the page's own.
    fn follow_app(self: &Rc<Self>, web: &WebView, app: &Rc<App>) {
        let view = app.voice.view;
        let (shared, own) = (Rc::downgrade(self), Rc::clone(app));
        web.connect_load_changed(move |web, event| {
            own.voice.answer((), || {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if !own.is_open() {
                    if event == LoadEvent::Committed {
                        shared.checked_app_later(view, Err(unchecked(NOT_IN_FORCE)));
                    }
                    return;
                }
                match event {
                    LoadEvent::Started => own.going.borrow_mut().started(),
                    LoadEvent::Committed => own.committed(web),
                    LoadEvent::Finished => {
                        let (is_whole, led) = own.going.borrow_mut().finished();
                        if is_whole {
                            (shared.needs.loaded)();
                            shared.look(view);
                            own.voice.say(ViewEvent::Loaded);
                        }
                        own.ended(web, led);
                        // Its address may have changed while it loaded.
                        own.look(web);
                    }
                    _ => {}
                }
            });
        });
        let own = Rc::clone(app);
        web.connect_resource_load_started(move |web, resource: &WebResource, request| {
            own.voice.answer((), || {
                if own.is_open() && web.main_resource().as_ref() == Some(resource) {
                    let number = number_in(Some(request));
                    let led = own.going.borrow_mut().requested(number.as_deref());
                    own.ended(web, led);
                }
            });
        });
        let own = Rc::clone(app);
        web.connect_uri_notify(move |web| {
            own.voice.answer((), || {
                if own.is_open() {
                    own.going.borrow_mut().moved();
                    own.look(web);
                }
            });
        });
        let (shared, own) = (Rc::downgrade(self), Rc::clone(app));
        web.connect_load_failed(move |web, event, to, error| {
            own.voice.answer((), || {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if own.is_open() {
                    return own.failed(web, to, event != LoadEvent::Committed, error);
                }
                let is_blocked = delegates::is_blocked(error) && own.check.get() == Check::Runs;
                let said = match own.check.get() {
                    Check::Heard => Err(NOT_IN_FORCE),
                    _ if is_blocked => Ok(()),
                    _ => Err("the check itself didn't get through"),
                };
                shared.checked_app_later(view, said.map_err(unchecked));
            });
            // Else the engine shows a page of its own about it.
            true
        });
        let own = Rc::clone(app);
        web.connect_load_failed_with_tls_errors(move |_, to, _, _| {
            own.voice.answer((), || {
                own.going.borrow_mut().failed(Fails::Broke, true);
                own.not_loaded(to, LoadError::Certificate);
            });
            true
        });
        let (shared, own) = (Rc::downgrade(self), Rc::clone(app));
        web.connect_web_process_terminated(move |_, _| {
            own.voice.answer((), || match shared.upgrade() {
                Some(shared) if !own.is_open() => {
                    shared.checked_app_later(view, Err(unchecked("its process ended")));
                }
                _ => own.voice.say(ViewEvent::Crashed),
            });
        });
    }

    /// The view goes on once it has done with what it says now.
    fn checked_app_later(self: &Rc<Self>, view: ViewId, said: Result<(), OpenError>) {
        let shared = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(shared) = shared.upgrade() {
                shared.checked_app(view, said);
            }
        });
    }

    /// What came of the check, for a view that is there. The first word counts.
    fn checked_app(self: &Rc<Self>, view: ViewId, said: Result<(), OpenError>) {
        answer(view, &self.reports, (), || {
            let Some((web, app)) = self.app(view).filter(|(_, app)| !app.is_open()) else {
                return;
            };
            if let Err(error) = said {
                return self.not_opened(view, error);
            }
            if Instant::now() >= app.until {
                return self.not_opened(view, OpenError::Slow);
            }
            app.check.set(Check::Passed);
            web.load_uri(&app.first);
        });
    }
}

fn unchecked(why: &str) -> OpenError {
    OpenError::NotEnforced(format!("the page's rules couldn't be checked: {why}"))
}

/// Our own scheme leads to nothing in an app. That it is asked for says that the filter is off.
fn answer_nothing(context: &WebContext, app: &Rc<App>) {
    let own = Rc::clone(app);
    context.register_uri_scheme(SCHEME, move |request| {
        own.voice.answer((), || {
            if own.check.get() == Check::Runs {
                own.check.set(Check::Heard);
            }
            let nothing = glib::Error::new(gio::IOErrorEnum::NotFound, "nothing is there");
            request.finish_error(&mut nothing.clone());
        });
    });
}

/// Keeps the page at its origin.
fn stay(web: &WebView, app: &Rc<App>) {
    let own = Rc::clone(app);
    web.connect_decide_policy(move |web, decision, kind| {
        let nowhere = || Some(refused("A page can't go to an address that isn't told."));
        let event = own
            .voice
            .answer(nowhere(), || own.decide(web, decision, kind));
        let Some(event) = event else {
            // The engine goes on by itself.
            return false;
        };
        own.voice.answer((), || decision.ignore());
        own.voice.say(event);
        true
    });
    let own = Rc::clone(app);
    web.connect_create(move |web, action| {
        own.voice.answer((), || {
            let to = target(Some(action));
            if let Some(event) = judge_window(&own.address, to.clone()) {
                return own.voice.say(event);
            }
            // It takes the page's place, once the engine has done with this.
            let web = web.downgrade();
            glib::idle_add_local_once(move || {
                if let Some(web) = web.upgrade() {
                    web.load_uri(&to);
                }
            });
        });
        None
    });
}

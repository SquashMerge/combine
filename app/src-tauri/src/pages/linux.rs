//! Draws pages in WebKitGTK views (#555). Each page gets a view of its own beside Combine's, made
//! with WebKitGTK and not with Tauri: it has no Tauri object, no handler and no scheme of the app,
//! but its own address scheme, its own folder for its data, and rules on what it may reach that are
//! shown to be in force before anything of the page is served.
//!
//! GTK's objects live on the main thread. The [`Engine`] calls come from any thread and are carried
//! out there, in order.

mod apps;
mod border;
mod calls;
pub mod check;
pub mod clipboard;
mod delegates;
pub mod ending;
pub mod enforce;
mod files;
mod going;
pub mod input;
mod keyboard;
mod messages;
mod overlay;
pub mod owner;
mod picture;
mod ping;
pub mod sandbox;
pub mod scheme;
mod scripts;
mod scroll;
mod title;

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{AppAddress, PageHosts, PageScheme};
use gtk::prelude::*;
use gtk::{gio, glib};
use javascriptcore::{Value, ValueExt};
use webkit2gtk::{
    CookieAcceptPolicy, CookieManagerExt, CookiePersistentStorage, LoadEvent, SecurityManagerExt,
    Settings, UserContentManager, WebContext, WebContextExt, WebView, WebViewExt,
    WebsiteDataManager, WebsiteDataManagerExt,
};

use self::apps::App;
use self::border::{answer, caught};
use self::calls::Answered;
use self::check::Check;
use self::clipboard::Shield;
use self::delegates::Voice;
use self::ending::Followed;
use self::enforce::Filter;
#[cfg(test)]
pub use self::keyboard::shortcuts;
use self::overlay::Stage;
use self::ping::Ping;
use self::scripts::Kept;
use self::scroll::Scroll;
use super::address::{PageKey, StoreId, SCHEME};
use super::calls::Calls;
use super::engine::{
    Engine, EngineEvent, Input, InputMade, NotMade, NotSupported, OpenError, PageContent,
    PictureTaken, Place, Rested, Script, ScriptAnswer, ViewEvent, ViewId,
};
use super::gesture::Gestures;
use super::hold::Hold;
use super::links::Home;
use super::results::News;
use super::rules::{app_rule_list, policy, rule_list};
use super::scroll::Left;
use super::sdk::{Answer, Theme};
use super::service::EngineReports;
use super::steps;

/// Runs a function on the main thread, after those given before it.
pub type OnMain = Box<dyn Fn(Box<dyn FnOnce() + Send>) + Send>;

/// How long a page's process may take to start. A busy computer has needed more than 15 seconds.
const START_TIME: Duration = Duration::from_secs(45);

/// How long the check that the rules are in force may take from then on.
const CHECK_TIME: Duration = Duration::from_secs(15);

/// Found in a program that was built with this module, which none that is given out may be.
/// `tools/verify` and `tools/release/build` look for it.
pub const MARK: &str = "combine-linux-pages-probe";

/// What a page can't do without. The defaults are the app's; a test asks for other ones.
#[derive(Debug, Clone)]
pub struct Needs {
    /// The engine's features that have to be there to be switched off.
    pub features_off: Vec<&'static str>,
    /// For an app URL's page: off where the engine has them.
    pub app_features_off: Vec<&'static str>,
    /// The engine's list of what a page may reach. Without one it has no filter.
    pub rule_list: fn(&PageKey, &PageHosts) -> Option<String>,
    /// The same for an app URL's page: what may take its place.
    pub app_rule_list: fn(&AppAddress) -> Option<String>,
    /// Where the engine compiles that list. Emptied when the engine is made.
    pub rules: PathBuf,
    /// Has a folder for each page's data, by its store, and one for each test copy.
    pub pages: PathBuf,
    /// The same for an agent's test copy alone: no guard of ours replaces what it does.
    pub copy_off: Vec<&'static str>,
    /// Called as the engine says that a page loaded. The tests have it fail there.
    pub loaded: fn(),
    /// How long the start of a page's process may take, and how long the check before a page then.
    pub start_time: Duration,
    pub check_time: Duration,
}

impl Needs {
    pub fn new(pages: PathBuf, rules: PathBuf) -> Needs {
        Needs {
            // One connects to where a link leads as soon as it is clicked, also by a script. The
            // other goes where a site sends it on to, and nothing is asked about that.
            features_off: vec!["LinkPreconnect", "WebSocket"],
            app_features_off: vec!["LinkPreconnect"],
            // The page may write there at a click without asking anybody.
            copy_off: vec!["AsyncClipboardAPI"],
            rule_list: |key, hosts| Some(rule_list(key, hosts)),
            app_rule_list: |app| Some(app_rule_list(app)),
            rules,
            pages,
            loaded: || {},
            start_time: START_TIME,
            check_time: CHECK_TIME,
        }
    }
}

struct Shared {
    needs: Needs,
    reports: EngineReports,
    stage: Rc<Stage>,
    views: RefCell<BTreeMap<ViewId, Entry>>,
    /// The views that are closed and not known to be gone, and whether [`Engine::close`] waits to
    /// hear of it.
    ending: RefCell<BTreeMap<ViewId, bool>>,
    /// How Combine looks, and the number of that look.
    theme: RefCell<(u64, Theme)>,
    left: RefCell<Left>,
    /// How many views that may still be there each store has. One that isn't in here nobody opened
    /// since this start, or all that did are gone.
    in_use: RefCell<BTreeMap<StoreId, usize>>,
}

struct Entry {
    place: Place,
    visible: bool,
    /// None while the sandbox is tried and the engine compiles the rules.
    native: Option<Native>,
    /// What came in that time of the panel's data. It is told once, so the view starts with it.
    news: Option<News>,
    /// The same of what is selected.
    selection: Option<News>,
}

struct Native {
    view: WebView,
    whose: Whose,
    /// The user's input in it, and in an agent's copy the agent's.
    gestures: Gestures,
    shield: Rc<Shield>,
    store: Option<StoreId>,
    /// None when it can't be told which processes there are. Then it is never known to be gone.
    followed: Option<Followed>,
    /// None for a test copy, which nobody looks at.
    _ping: Option<Ping>,
    /// An agent's test copy, which nobody sees.
    copy: Option<Copy>,
}

enum Whose {
    /// A web panel's page.
    Panel(OfPanel),
    /// An app URL's.
    App(Rc<App>),
}

struct OfPanel {
    check: Rc<Check>,
    key: PageKey,
    /// What the page asked and waits for.
    calls: Rc<Calls<Answered>>,
    scroll: Scroll,
}

impl Native {
    fn of_panel(&self) -> Option<&OfPanel> {
        match &self.whose {
            Whose::Panel(own) => Some(own),
            Whose::App(_) => None,
        }
    }
}

/// Where a page keeps its data, with what the engine has for it.
struct DataPlace {
    folder: PathBuf,
    followed: Option<Followed>,
    data: WebsiteDataManager,
    context: WebContext,
}

impl DataPlace {
    fn view(&self, content: &UserContentManager, settings: &Settings) -> WebView {
        WebView::builder()
            .web_context(&self.context)
            .user_content_manager(content)
            .settings(settings)
            .build()
    }
}

/// A view that isn't in its place yet.
struct Made {
    web: WebView,
    kept: DataPlace,
    whose: Whose,
    gestures: Gestures,
    shield: Rc<Shield>,
    /// None for a test copy.
    store: Option<StoreId>,
}

struct Copy {
    window: gtk::OffscreenWindow,
    folder: PathBuf,
}

thread_local! {
    /// The engines, by their numbers. What they hold is GTK's, so it stays on the main thread.
    static ENGINES: RefCell<BTreeMap<u64, Rc<Shared>>> = RefCell::default();
}

pub struct LinuxEngine {
    on_main: OnMain,
    number: u64,
}

impl LinuxEngine {
    /// `app` is the view Combine's own page is drawn in. To be called on the main thread.
    pub fn new(
        app: &WebView,
        needs: Needs,
        reports: EngineReports,
        on_main: OnMain,
    ) -> Result<LinuxEngine, String> {
        static LAST: AtomicU64 = AtomicU64::new(0);
        // Rules are compiled for each view. What an earlier run left is of no use.
        let _ = std::fs::remove_dir_all(&needs.rules);
        let number = LAST.fetch_add(1, Ordering::Relaxed);
        let shared = Shared {
            needs,
            reports,
            stage: Stage::of(app)?,
            views: RefCell::default(),
            ending: RefCell::default(),
            theme: RefCell::default(),
            left: RefCell::default(),
            in_use: RefCell::default(),
        };
        ENGINES.with_borrow_mut(|all| all.insert(number, Rc::new(shared)));
        eprintln!("web pages on Linux are being tried ({MARK})");
        Ok(LinuxEngine { on_main, number })
    }

    /// Runs `call` on the main thread. When it fails, `failed` is reported, if anything.
    fn run(&self, failed: Option<EngineEvent>, call: impl FnOnce(&Rc<Shared>) + Send + 'static) {
        let number = self.number;
        (self.on_main)(Box::new(move || {
            let shared = ENGINES.with_borrow(|all| all.get(&number).cloned());
            if let Some(shared) = shared {
                if let (None, Some(failed)) = (caught(|| call(&shared)), failed) {
                    shared.reports.send(failed);
                }
            }
        }));
    }

    fn run_for(&self, view: ViewId, call: impl FnOnce(&Rc<Shared>) + Send + 'static) {
        self.run(Some(EngineEvent::View(view, ViewEvent::Broke)), call);
    }
}

impl Engine for LinuxEngine {
    fn supported(&self) -> Result<(), NotSupported> {
        Ok(())
    }

    fn unsandboxed(&self) -> bool {
        !sandbox::is_on()
    }

    fn open(&self, view: ViewId, content: PageContent, place: Place, visible: bool) {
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
            if let Some(old) = content.resume {
                shared.left.borrow_mut().pass(old, view);
            }
            shared.open(view, content);
        });
    }

    fn place(&self, view: ViewId, place: Place) {
        self.run_for(view, move |shared| {
            let native = {
                let mut views = shared.views.borrow_mut();
                let Some(entry) = views.get_mut(&view) else {
                    return;
                };
                entry.place = place;
                entry
                    .native
                    .as_ref()
                    .map(|one| (one.view.clone(), one.copy.is_some()))
            };
            if let Some((native, false)) = native {
                shared.stage.put(&native, place);
            }
        });
    }

    fn show(&self, view: ViewId, visible: bool) {
        self.run_for(view, move |shared| {
            if let Some(entry) = shared.views.borrow_mut().get_mut(&view) {
                entry.visible = visible;
            }
            if let Some(native) = shared.native(view) {
                if !visible {
                    shared.stage.keyboard.take_from(&native);
                }
                native.set_visible(visible);
            }
        });
    }

    fn focus(&self, view: Option<ViewId>) {
        let Some(view) = view else {
            return self.run(None, |shared| shared.stage.keyboard.give_app());
        };
        self.run_for(view, move |shared| {
            if let Some(native) = shared.native(view).filter(WidgetExt::is_visible) {
                native.grab_focus();
            }
        });
    }

    fn unfocus(&self, view: ViewId) {
        self.run_for(view, move |shared| {
            if let Some(native) = shared.native(view) {
                shared.stage.keyboard.give_app_from(&native);
            }
        });
    }

    fn close(&self, view: ViewId) {
        // A failure says nothing: the page may still be there.
        self.run(None, move |shared| {
            shared.end(view);
            match shared.ending.borrow_mut().get_mut(&view) {
                Some(asked) => *asked = true,
                None => shared.reports.send(EngineEvent::Closed(view)),
            }
        });
    }

    fn forget(&self, view: ViewId) {
        self.run(None, move |shared| {
            shared.left.borrow_mut().take(view);
        });
    }

    fn leave(&self, view: ViewId, rested: Option<Rested>) {
        self.run_for(view, move |shared| {
            if let Some(rested) = &rested {
                if !rested.is_due() || shared.is_used(view, rested.long) {
                    return shared.say(view, ViewEvent::Gone(false));
                }
            } else if let Some((web, scroll)) = shared.scroll(view) {
                let after = Rc::clone(shared);
                return scroll.look(&web, move || {
                    after.end(view);
                    after.say(view, ViewEvent::Gone(true));
                });
            }
            shared.end(view);
            shared.say(view, ViewEvent::Gone(true));
        });
    }

    fn answer(&self, view: ViewId, call: u64, answer: Answer) {
        self.run_for(view, move |shared| {
            if let Some(calls) = shared.calls(view) {
                calls.answer(call, &answer);
            }
        });
    }

    fn news(&self, view: ViewId, news: News) {
        self.run_for(view, move |shared| {
            if let Some((calls, news)) = shared.told(view, news, |entry| &mut entry.news) {
                calls.news(news);
            }
        });
    }

    fn selection(&self, view: ViewId, now: News) {
        self.run_for(view, move |shared| {
            if let Some((calls, now)) = shared.told(view, now, |entry| &mut entry.selection) {
                calls.selection(now);
            }
        });
    }

    fn theme(&self, theme: Theme) {
        self.run(None, move |shared| {
            let rev = shared.theme.borrow().0 + 1;
            let told = theme.told(rev);
            shared.theme.replace((rev, theme));
            let views = shared.views.borrow();
            let natives = views.values().filter_map(|entry| entry.native.as_ref());
            // A test copy stays as it was checked.
            let shown = natives.filter(|native| native.copy.is_none());
            let own = shown.filter_map(Native::of_panel);
            let calls: Vec<_> = own.map(|own| Rc::clone(&own.calls)).collect();
            drop(views);
            for calls in calls {
                calls.theme((rev, told.as_str().into()));
            }
        });
    }

    fn hold(&self, view: ViewId, hold: Option<Arc<Hold>>, alone: Duration) {
        self.run_for(view, move |shared| {
            if let Some(native) = shared.native(view) {
                shared.stage.keyboard.hold(&native, hold, alone);
            }
        });
    }

    fn script(&self, view: ViewId, script: Script, hold: Option<Arc<Hold>>, answer: ScriptAnswer) {
        self.run_for(view, move |shared| {
            let may = move || hold.as_ref().is_none_or(|hold| hold.ended().is_none());
            let found = shared.native(view).zip(shared.shield(view));
            let Some((web, shield)) = found.filter(|_| may()) else {
                return answer(None);
            };
            match &script {
                Script::Find(_) => scripts::run(&web, &script, answer),
                Script::Change(_) => {
                    let page = web.clone();
                    let still = may.clone();
                    scripts::guarded(&web, &shield, still, move |kept| match kept {
                        _ if !may() => answer(None),
                        Kept::Guarded => scripts::run(&page, &script, answer),
                        Kept::Not => answer(Some(steps::unguarded())),
                        Kept::Replaced => answer(Some(steps::replaced())),
                    });
                }
                Script::Guard(call) if !steps::guards(call) => {
                    shield.release();
                    scripts::run(&web, &script, answer);
                }
                Script::Guard(_) => {
                    let own = Rc::clone(&shield);
                    shield.hold(move |safe| {
                        if !safe {
                            return answer(Some(steps::unguarded()));
                        }
                        if !may() {
                            return answer(None);
                        }
                        // The next document may be the one that answers. It counts as not guarded.
                        let documents = own.documents();
                        scripts::run(&web, &script, move |said| {
                            if said.is_some() && may() {
                                own.guards(documents);
                            }
                            answer(said);
                        });
                    });
                }
            }
        });
    }

    fn picture(&self, view: ViewId, taken: PictureTaken) {
        self.run_for(view, move |shared| match shared.native(view) {
            Some(native) => picture::take(&native, taken),
            None => taken(None),
        });
    }

    fn input(&self, view: ViewId, input: Input, hold: Arc<Hold>, made: InputMade) {
        self.run_for(view, move |shared| {
            let Some((web, shield)) = shared.native(view).zip(shared.shield(view)) else {
                return made(Err(NotMade::No));
            };
            // A key that is down in the page has to come up there, whatever came into it, and also
            // when the page is too busy to answer.
            if matches!(input, Input::KeyUp(_)) && hold.ended().is_none() {
                if !scripts::guard_ahead(&web, &shield) {
                    return made(Err(NotMade::Replaced));
                }
                return input::make(&web, &shared.stage.keyboard, &input, None, made);
            }
            let shared = Rc::clone(shared);
            let still = Arc::clone(&hold);
            let may = move || still.ended().is_none();
            scripts::guarded(&web, &shield, may, move |kept| {
                // The user's own events come on this thread too, so none can be between these two.
                let web = shared.native(view).filter(|_| hold.ended().is_none());
                let Some(web) = web else {
                    return made(Err(NotMade::No));
                };
                match kept {
                    Kept::Guarded => {
                        let copy = shared.gestures_of_copy(view);
                        input::make(&web, &shared.stage.keyboard, &input, copy.as_ref(), made);
                    }
                    Kept::Not => made(Err(NotMade::Unguarded)),
                    Kept::Replaced => made(Err(NotMade::Replaced)),
                }
            });
        });
    }

    fn delete(&self, store: StoreId) {
        self.run(Some(EngineEvent::Deleted(store, false)), move |shared| {
            // A view that isn't known to be gone may still write there.
            let free = !shared.in_use.borrow().contains_key(&store);
            let gone = free && owner::delete(&shared.needs.pages, store);
            shared.reports.send(EngineEvent::Deleted(store, gone));
        });
    }
}

/// Makes a folder for a test copy, which no other has or had since they were last cleared away.
fn copy_folder(copies: &Path) -> io::Result<PathBuf> {
    static LAST: AtomicU64 = AtomicU64::new(0);
    std::fs::create_dir_all(copies)?;
    loop {
        let folder = copies.join(LAST.fetch_add(1, Ordering::Relaxed).to_string());
        match std::fs::create_dir(&folder) {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            made => return made.map(|()| folder),
        }
    }
}

/// The context of one page, which keeps everything in `folder`.
fn context(folder: &Path) -> Result<(WebsiteDataManager, WebContext), String> {
    let path = |name: &str| {
        let path = folder.join(name).into_os_string().into_string();
        path.map_err(|_| "the page's folder has a name that can't be used".to_owned())
    };
    let data = WebsiteDataManager::builder()
        .base_data_directory(path("data")?)
        .base_cache_directory(path("cache")?)
        .build();
    let cookies = data
        .cookie_manager()
        .ok_or("the page can have no cookies")?;
    cookies.set_persistent_storage(&path("cookies")?, CookiePersistentStorage::Sqlite);
    cookies.set_accept_policy(CookieAcceptPolicy::NoThirdParty);
    let context = WebContext::with_website_data_manager(&data);
    // Before it starts a process. Asked for where it doesn't work, it would end the app.
    context.set_sandbox_enabled(sandbox::is_on());
    let security = context
        .security_manager()
        .ok_or("the page can have no address")?;
    security.register_uri_scheme_as_secure(SCHEME);
    // Else the engine itself refuses what the check asks for, and it says nothing of the filter.
    security.register_uri_scheme_as_cors_enabled(SCHEME);
    Ok((data, context))
}

/// A script's answer, if it is a text of no more than so many UTF-16 units.
fn text(said: &Value, most: usize) -> Option<String> {
    let bytes = said
        .is_string()
        .then(|| said.to_string_as_bytes())
        .flatten()?;
    let text = String::from_utf8(bytes.to_vec()).ok()?;
    (text.encode_utf16().count() <= most).then_some(text)
}

impl Shared {
    fn say(&self, view: ViewId, event: ViewEvent) {
        self.reports.send(EngineEvent::View(view, event));
    }

    /// A page's view. Nothing stays borrowed while it is used, since WebKit may call back.
    fn native(&self, view: ViewId) -> Option<WebView> {
        let views = self.views.borrow();
        Some(views.get(&view)?.native.as_ref()?.view.clone())
    }

    fn gestures(&self, view: ViewId) -> Option<Gestures> {
        let views = self.views.borrow();
        Some(views.get(&view)?.native.as_ref()?.gestures.clone())
    }

    /// What counts as input in an agent's copy. None for a view the user has open.
    fn gestures_of_copy(&self, view: ViewId) -> Option<Gestures> {
        let views = self.views.borrow();
        let native = views.get(&view)?.native.as_ref()?;
        native.copy.as_ref().map(|_| native.gestures.clone())
    }

    fn calls(&self, view: ViewId) -> Option<Rc<Calls<Answered>>> {
        let views = self.views.borrow();
        let own = views.get(&view)?.native.as_ref()?.of_panel()?;
        Some(Rc::clone(&own.calls))
    }

    fn shield(&self, view: ViewId) -> Option<Rc<Shield>> {
        let views = self.views.borrow();
        Some(Rc::clone(&views.get(&view)?.native.as_ref()?.shield))
    }

    fn scroll(&self, view: ViewId) -> Option<(WebView, Scroll)> {
        let views = self.views.borrow();
        let native = views.get(&view)?.native.as_ref()?;
        Some((native.view.clone(), native.of_panel()?.scroll.clone()))
    }

    fn is_used(&self, view: ViewId, long: Duration) -> bool {
        let views = self.views.borrow();
        let native = views.get(&view).and_then(|entry| entry.native.as_ref());
        native.is_some_and(|native| !self.stage.keyboard.rests(&native.view, long))
    }

    fn open(self: &Rc<Self>, view: ViewId, content: PageContent) {
        let shared = Rc::clone(self);
        sandbox::when_known(move || {
            answer(view, &shared.reports, (), || shared.compile(view, content));
        });
    }

    fn compile(self: &Rc<Self>, view: ViewId, content: PageContent) {
        let Some(rules) = (self.needs.rule_list)(&content.key, &content.hosts) else {
            return self.opened(view, &content, None);
        };
        // The view is made only once its rules are there.
        let shared = Rc::clone(self);
        let name = format!("page-{}", view.0);
        let rules = check::with_control(&rules);
        enforce::compile(&self.needs.rules, name, &rules, move |filter| {
            answer(view, &shared.reports, (), || match filter {
                Ok(filter) => shared.opened(view, &content, Some(&filter)),
                Err(text) => shared.not_opened(view, OpenError::NotEnforced(text)),
            });
        });
    }

    /// Who tells the page of `view` some news. While there is no view yet it is kept `in_entry`.
    fn told(
        &self,
        view: ViewId,
        news: News,
        in_entry: fn(&mut Entry) -> &mut Option<News>,
    ) -> Option<(Rc<Calls<Answered>>, News)> {
        let mut views = self.views.borrow_mut();
        let entry = views.get_mut(&view)?;
        if let Some(native) = &entry.native {
            return native.of_panel().map(|own| (Rc::clone(&own.calls), news));
        }
        *in_entry(entry) = Some(news);
        None
    }

    /// Makes the view, and has it checked before it gets the page.
    fn opened(self: &Rc<Self>, view: ViewId, content: &PageContent, filter: Option<&Filter>) {
        // It may have been closed meanwhile.
        let (place, visible, told) = {
            let mut views = self.views.borrow_mut();
            let Some(entry) = views.get_mut(&view) else {
                return;
            };
            let news = entry.news.take();
            let news = news.unwrap_or_else(|| content.news.clone());
            let selection = entry.selection.take();
            let selection = selection.unwrap_or_else(|| content.selection.clone());
            (entry.place, entry.visible, (news, selection))
        };
        let native = match self.build(view, content, told, filter, place, visible) {
            Ok(native) => native,
            Err(error) => return self.not_opened(view, error),
        };
        let web = native.view.clone();
        if let Some(entry) = self.views.borrow_mut().get_mut(&view) {
            entry.native = Some(native);
        }
        web.load_uri(&check::address(&content.key));
        self.limit(view, self.needs.start_time);
    }

    /// Ends the view after `time`, if its check is late then.
    fn limit(self: &Rc<Self>, view: ViewId, time: Duration) {
        let shared = Rc::downgrade(self);
        glib::timeout_add_local_once(time, move || {
            let Some(shared) = shared.upgrade() else {
                return;
            };
            let check = shared.check_of(view);
            if check.is_some_and(|check| check.is_late(Instant::now())) {
                shared.checked(view, Err("nothing answered".to_owned()));
            }
        });
    }

    /// The page wasn't shown, and nothing of it ran.
    fn not_opened(self: &Rc<Self>, view: ViewId, error: OpenError) {
        if self.end(view) {
            self.say(view, ViewEvent::NotOpened(error));
        }
    }

    fn build(
        self: &Rc<Self>,
        view: ViewId,
        content: &PageContent,
        (news, selection): (News, News),
        filter: Option<&Filter>,
        place: Place,
        visible: bool,
    ) -> Result<Native, OpenError> {
        let mut needed = self.needs.features_off.clone();
        if content.is_copy() {
            needed.extend(&self.needs.copy_off);
        }
        let settings = enforce::settings(&enforce::PAST_THE_RULES, &needed);
        let settings = settings.map_err(OpenError::NotEnforced)?;
        let kept = self.keep(content.store)?;
        let check = Rc::new(Check::new(
            &content.key,
            Instant::now() + self.needs.start_time,
        ));
        files::serve(
            &kept.context,
            view,
            content.files.clone(),
            content.key.clone(),
            policy(&content.key, &content.hosts),
            Rc::clone(&check),
            self.reports.clone(),
        );
        let own = UserContentManager::new();
        if let Some(filter) = filter {
            filter.add_to(&own);
        }
        messages::listen(&own, view, self.reports.clone());
        let theme = {
            let (rev, theme) = &*self.theme.borrow();
            let told = if content.is_copy() {
                theme
                    .in_mode(content.scheme == PageScheme::Light)
                    .told(*rev)
            } else {
                theme.told(*rev)
            };
            (*rev, told.into())
        };
        let gestures = Gestures::of(view);
        if content.is_copy() {
            scripts::count(&own, gestures.clone());
        }
        let calls = calls::give(
            gestures.clone(),
            content.saves,
            theme,
            (content.feed, news, selection),
            &own,
            self.reports.clone(),
        );
        let before = self.left.borrow_mut().take(view);
        let scroll = Scroll::follow(view, before, &own, self.reports.clone());
        let shield = Shield::give(view, content.is_copy(), &own, self.reports.clone());
        let web = kept.view(&own, &settings);
        let voice = Voice {
            view,
            reports: self.reports.clone(),
        };
        let home = Home::Page(content.key.clone());
        delegates::stay(&web, home, Rc::clone(&check), &voice);
        self.follow_loads(&web, &content.key, &voice);
        title::follow(&web, &voice);
        let passed = Rc::clone(&check);
        let whose = Whose::Panel(OfPanel {
            check,
            key: content.key.clone(),
            calls,
            scroll,
        });
        let made = Made {
            web,
            kept,
            whose,
            gestures,
            shield,
            store: content.store,
        };
        Ok(self.made(made, &voice, place, visible, move || passed.has_passed()))
    }

    /// Puts a view in its place, and gives it what every page has. `is_there` says when it opened.
    fn made(
        self: &Rc<Self>,
        made: Made,
        voice: &Voice,
        place: Place,
        visible: bool,
        is_there: impl Fn() -> bool + 'static,
    ) -> Native {
        let Made {
            web,
            kept,
            whose,
            gestures,
            shield,
            store,
        } = made;
        if let Some(followed) = &kept.followed {
            followed.holds(&web);
            followed.holds(&kept.context);
            followed.holds(&kept.data);
        }
        delegates::refuse(&web, &kept.context, voice);
        delegates::no_files(&web, voice);
        let (stage, is_copy) = (Rc::downgrade(&self.stage), store.is_none());
        delegates::no_lists(&web, voice, move |web| {
            is_copy
                || stage
                    .upgrade()
                    .is_some_and(|stage| stage.keyboard.is_held(web))
        });
        shield.follow(&web);
        let folder = kept.folder;
        let copy = is_copy.then(|| {
            let window = gtk::OffscreenWindow::new();
            #[allow(clippy::cast_possible_truncation)]
            window.set_default_size(place.width.round() as i32, place.height.round() as i32);
            window.add(&web);
            window.show_all();
            web.set_is_muted(true);
            Copy { window, folder }
        });
        if copy.is_none() {
            self.stage.see_through();
            let reports = self.reports.clone();
            let page = keyboard::Page::new(&web, gestures.clone(), Rc::clone(&shield), reports);
            self.stage.add(&web, place, page);
            web.set_visible(visible);
        }
        let ping = copy
            .is_none()
            .then(|| Ping::start(&web, is_there, voice.clone()));
        if let Some(store) = store {
            *self.in_use.borrow_mut().entry(store).or_default() += 1;
        }
        Native {
            view: web,
            whose,
            gestures,
            shield,
            store,
            followed: kept.followed,
            _ping: ping,
            copy,
        }
    }

    /// The folder of a store, or a new one for a copy, and what the engine has for it.
    fn keep(&self, store: Option<StoreId>) -> Result<DataPlace, OpenError> {
        let no_folder =
            |error: io::Error| OpenError::Engine(format!("the page's data can't be kept: {error}"));
        let folder = match store {
            Some(store) => {
                let folder = owner::folder_of(&self.needs.pages, store);
                std::fs::create_dir_all(&folder).map(|()| folder)
            }
            None => copy_folder(&owner::copies(&self.needs.pages)),
        };
        let folder = folder.map_err(no_folder)?;
        let followed = ending::follow(&folder)
            .map_err(|error| eprintln!("a page's end won't be noticed: {error}"))
            .ok();
        let (data, context) = context(&folder).map_err(OpenError::Engine)?;
        Ok(DataPlace {
            folder,
            followed,
            data,
            context,
        })
    }

    /// Hears what becomes of the view's loads: first the check's, then the page's own.
    fn follow_loads(self: &Rc<Self>, web: &WebView, key: &PageKey, voice: &Voice) {
        let view = voice.view;
        // A load that failed ends as any other.
        let failed = Rc::new(Cell::new(false));
        let (shared, own, home) = (Rc::downgrade(self), voice.clone(), key.clone());
        let fails = Rc::clone(&failed);
        web.connect_load_changed(move |web, event| {
            own.answer((), || {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                match event {
                    LoadEvent::Started => fails.set(false),
                    LoadEvent::Committed => {
                        let at = web.uri().map(String::from).unwrap_or_default();
                        if !home.owns(&at) {
                            own.say(ViewEvent::Strayed);
                        }
                        if let Some(check) =
                            shared.check_of(view).filter(|check| !check.has_passed())
                        {
                            let time = shared.needs.check_time;
                            if check.begin(Instant::now(), time) {
                                shared.limit(view, time);
                            }
                            return;
                        }
                        // What was pressed was in the document before.
                        if let Some(gestures) = shared.gestures(view) {
                            own.say(ViewEvent::Document(gestures.another()));
                        }
                        if let Some((_, scroll)) = shared.scroll(view) {
                            scroll.begin();
                        }
                    }
                    LoadEvent::Finished if fails.get() => {}
                    LoadEvent::Finished if shared.is_checking(view) => shared.ask(view, web),
                    LoadEvent::Finished => {
                        (shared.needs.loaded)();
                        shared.look(view);
                        own.say(ViewEvent::Loaded);
                    }
                    _ => {}
                }
            });
        });
        let (shared, own) = (Rc::downgrade(self), voice.clone());
        web.connect_load_failed(move |_, _, _, error| {
            own.answer((), || {
                failed.set(true);
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                if shared.is_checking(view) {
                    shared.checked_later(view, error.message().to_owned());
                } else if !delegates::is_refused(error) && !delegates::is_cancelled(error) {
                    own.say(ViewEvent::Failed(error.message().to_owned()));
                }
            });
            // Else the engine shows a page of its own about it.
            true
        });
        let (shared, own) = (Rc::downgrade(self), voice.clone());
        web.connect_web_process_terminated(move |_, _| {
            own.answer((), || match shared.upgrade() {
                Some(shared) if shared.is_checking(view) => {
                    shared.checked_later(view, "its process ended".to_owned());
                }
                _ => own.say(ViewEvent::Crashed),
            });
        });
    }

    fn check_of(&self, view: ViewId) -> Option<Rc<Check>> {
        let views = self.views.borrow();
        let own = views.get(&view)?.native.as_ref()?.of_panel()?;
        Some(Rc::clone(&own.check))
    }

    fn is_checking(&self, view: ViewId) -> bool {
        self.check_of(view).is_some_and(|check| !check.has_passed())
    }

    /// The document of the check is there: it asks for what the filter has to block.
    fn ask(self: &Rc<Self>, view: ViewId, web: &WebView) {
        let shared = Rc::downgrade(self);
        web.call_async_javascript_function(
            &check::script(),
            None,
            None,
            None,
            gio::Cancellable::NONE,
            move |said| {
                let Some(shared) = shared.upgrade() else {
                    return;
                };
                answer(view, &shared.reports, (), || {
                    let said = said.map(|value| value.to_string());
                    shared.checked(view, said.map_err(|error| error.message().to_owned()));
                });
            },
        );
    }

    /// The check failed, from now on. The view ends once it has done with what it says now.
    fn checked_later(self: &Rc<Self>, view: ViewId, why: String) {
        if let Some(check) = self.check_of(view) {
            check.fail(&why);
        }
        let shared = Rc::downgrade(self);
        glib::idle_add_local_once(move || {
            if let Some(shared) = shared.upgrade() {
                shared.checked(view, Err(why));
            }
        });
    }

    /// What came of the check, for a view that is there.
    fn checked(self: &Rc<Self>, view: ViewId, said: Result<String, String>) {
        answer(view, &self.reports, (), || {
            let Some(check) = self.check_of(view).filter(|check| !check.has_passed()) else {
                return;
            };
            if let Err(error) = check.end(said, Instant::now()) {
                return self.not_opened(view, error);
            }
            let first = {
                let views = self.views.borrow();
                let native = views.get(&view).and_then(|entry| entry.native.as_ref());
                native.and_then(|native| {
                    let first = format!("{}/", native.of_panel()?.key.origin());
                    Some((native.view.clone(), first))
                })
            };
            if let Some((web, first)) = first {
                web.load_uri(&first);
            }
        });
    }

    /// A view of this store is gone for good.
    fn closed_store(&self, store: StoreId) {
        let mut in_use = self.in_use.borrow_mut();
        if let Some(views) = in_use.get_mut(&store) {
            *views -= 1;
            if *views == 0 {
                in_use.remove(&store);
            }
        }
    }

    /// Finds out which processes are the page's, while it lives.
    fn look(&self, view: ViewId) {
        let views = self.views.borrow();
        let native = views.get(&view).and_then(|entry| entry.native.as_ref());
        if let Some(followed) = native.and_then(|native| native.followed.as_ref()) {
            followed.look();
        }
    }

    /// Ends a view at once, with its scripts, connections and sound. Says whether it was there.
    fn end(self: &Rc<Self>, view: ViewId) -> bool {
        let Some(entry) = self.views.borrow_mut().remove(&view) else {
            return false;
        };
        let Some(native) = entry.native else {
            return true;
        };
        self.ending.borrow_mut().insert(view, false);
        let Native {
            view: web,
            whose,
            store,
            followed,
            copy,
            ..
        } = native;
        if let Whose::Panel(own) = whose {
            own.calls.end();
            if copy.is_none() {
                self.left.borrow_mut().put(view, own.scroll.spots());
            }
        }
        if let Some(followed) = &followed {
            followed.look();
        }
        self.stage.remove(&web);
        // SAFETY: the views are this engine's, and nothing uses them after this.
        unsafe {
            web.destroy();
            if let Some(copy) = &copy {
                copy.window.destroy();
            }
        }
        drop(web);
        let folder = copy.map(|copy| copy.folder);
        let Some(followed) = followed else {
            return true;
        };
        let shared = Rc::clone(self);
        followed.closed(move || {
            if let Some(folder) = folder {
                let _ = std::fs::remove_dir_all(folder);
            }
            if let Some(store) = store {
                shared.closed_store(store);
            }
            if shared.ending.borrow_mut().remove(&view) == Some(true) {
                shared.reports.send(EngineEvent::Closed(view));
            }
        });
        true
    }
}

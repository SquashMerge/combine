//! The program the pages run in: a window on the test's own screen, and a main view standing in for
//! Combine's own.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use combine_app::pages::drive::Times;
use combine_app::pages::engine::AppEngine;
use combine_app::pages::linux::{LinuxEngine, Needs};
use combine_app::pages::service::{EngineReports, PageState, PagesQueue};
use gtk::glib::MainContext;
use gtk::prelude::*;
use serde_json::Value;
use webkit2gtk::{
    URISchemeRequestExt, UserContentManager, UserContentManagerExt, WebContext, WebContextExt,
    WebView, WebViewExt,
};

use super::pages::apps::Views;
use super::pages::host::key;
use super::pages::rig::Turns;
use super::pages::runs::Copies;

/// The longest any one thing may take. Nothing waits this long unless it is broken. On a busy computer
/// the start of a page's process alone has taken more than 15 seconds.
pub const PATIENCE: Duration = Duration::from_secs(90);

pub struct App {
    /// Stands in for the view of Combine's own page. It is in a box, as Tauri puts it.
    pub main: WebView,
    /// How often a page got through to one of the app's own schemes or its handler.
    pub main_asked: Rc<Cell<usize>>,
    /// The keys and buttons that the user holds: how each is let go.
    held: RefCell<Vec<[String; 2]>>,
}

impl App {
    pub fn new() -> App {
        gtk::init().expect("a screen");
        let window = gtk::Window::new(gtk::WindowType::Toplevel);
        window.set_default_size(640, 480);
        let main_asked = Rc::<Cell<usize>>::default();
        let context = WebContext::new_ephemeral();
        for scheme in ["tauri", "ipc", "asset"] {
            let asked = Rc::clone(&main_asked);
            context.register_uri_scheme(scheme, move |request| {
                asked.set(asked.get() + 1);
                let text = gtk::glib::Bytes::from_static(b"<title>app</title>");
                let stream = gtk::gio::MemoryInputStream::from_bytes(&text);
                request.finish(&stream, 18, Some("text/html"));
            });
        }
        let content = UserContentManager::new();
        let asked = Rc::clone(&main_asked);
        content.connect_script_message_received(None, move |_, _| asked.set(asked.get() + 1));
        content.register_script_message_handler("ipc");
        let main = WebView::builder()
            .web_context(&context)
            .user_content_manager(&content)
            .build();
        let within = gtk::Box::new(gtk::Orientation::Vertical, 0);
        within.pack_start(&main, true, true, 0);
        window.add(&within);
        window.show_all();
        main.load_html("<title>main</title>", None);
        let app = App {
            main,
            main_asked,
            held: RefCell::default(),
        };
        assert!(
            app.until(|| app.main.title().is_some_and(|title| title == "main")),
            "the main view's document"
        );
        app
    }

    /// The overlay that Combine's view and the pages' lie in, once there is an engine.
    pub fn ground(&self) -> gtk::Overlay {
        let parent = self.main.parent().expect("a parent");
        parent.downcast().unwrap_or_else(|parent| {
            // As the engine makes it, for a test without one.
            let parent: gtk::Box = parent.downcast().expect("the box");
            let ground = gtk::Overlay::new();
            parent.remove(&self.main);
            ground.add_overlay(&self.main);
            parent.pack_start(&ground, true, true, 0);
            ground.show();
            ground
        })
    }

    /// The pages' views in the window, the lowest first.
    pub fn views(&self) -> Vec<WebView> {
        let Some(ground) = self.main.parent().and_downcast::<gtk::Overlay>() else {
            return Vec::new();
        };
        let views = ground.children().into_iter();
        let views = views.filter_map(|child| child.downcast::<WebView>().ok());
        views.filter(|view| *view != self.main).collect()
    }

    /// The view of a test copy, which is in no window that can be seen.
    pub fn hidden(&self) -> Option<WebView> {
        self.all_hidden().into_iter().next()
    }

    /// The views of all the copies.
    pub fn all_hidden(&self) -> Vec<WebView> {
        let all = gtk::Window::list_toplevels().into_iter();
        let copies = all.filter_map(|one| one.downcast::<gtk::OffscreenWindow>().ok());
        copies
            .filter_map(|copy| copy.child()?.downcast().ok())
            .collect()
    }

    /// Ends what a case that failed left behind, so that the next ones don't fail by it.
    pub fn clear(&self) {
        for [up, what] in self.held.take() {
            self.user(&[&up, &what]);
        }
        let window: Option<gtk::Window> = self.main.toplevel().and_downcast();
        let native = window.as_ref().and_then(WidgetExt::window);
        if native.is_some_and(|native| native.state().contains(gtk::gdk::WindowState::ICONIFIED)) {
            window.expect("a window").deiconify();
        }
        for view in self.views() {
            // SAFETY: the case is over, and nothing uses the view after this.
            unsafe { view.destroy() };
        }
    }

    /// The windows of this program that can be seen. GTK says it of a copy's too, which is on no
    /// screen. After a drag there are also small ones of GTK's own beside the screen, for the next.
    pub fn windows(&self) -> Vec<String> {
        let all = gtk::Window::list_toplevels().into_iter();
        all.filter(|one| one.is_mapped() && !one.is::<gtk::OffscreenWindow>())
            .map(|one| {
                let child = one.downcast_ref::<gtk::Bin>().and_then(|bin| bin.child());
                format!("{} with {child:?}", one.type_())
            })
            .collect()
    }

    /// Where a point of a view is on the screen.
    pub fn on_screen(&self, view: &WebView, x: i32, y: i32) -> (i32, i32) {
        let top = view.toplevel().expect("a window");
        let (x, y) = view.translate_coordinates(&top, x, y).expect("a place");
        let (_, left, upper) = top.window().expect("a window").origin();
        (left + x, upper + y)
    }

    /// Has the user's mouse and keyboard do this, as `xdotool` puts it.
    pub fn user(&self, does: &[&str]) {
        let done = Command::new("xdotool").args(does).status();
        assert!(done.expect("xdotool runs").success(), "{does:?}");
        if let [does, what] = does {
            let mut held = self.held.borrow_mut();
            if let Some(of) = does.strip_suffix("down") {
                held.push([format!("{of}up"), (*what).to_owned()]);
            } else {
                held.retain(|[up, of]| (up.as_str(), of.as_str()) != (*does, *what));
            }
        }
        self.wait(Duration::from_millis(30));
    }

    /// The user presses a point of a view.
    pub fn press(&self, view: &WebView, x: i32, y: i32) {
        let (x, y) = self.on_screen(view, x, y);
        self.user(&["mousemove", &x.to_string(), &y.to_string()]);
        self.user(&["click", "1"]);
    }

    /// Lets the main loop work until `done`, or says false once `PATIENCE` is over.
    pub fn until(&self, done: impl FnMut() -> bool) -> bool {
        self.within(PATIENCE, done)
    }

    pub fn within(&self, time: Duration, mut done: impl FnMut() -> bool) -> bool {
        let end = Instant::now() + time;
        let turns = MainContext::default();
        while !done() {
            if Instant::now() > end {
                return false;
            }
            if !turns.iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        true
    }

    pub fn wait(&self, time: Duration) {
        self.within(time, || false);
    }

    /// Runs `body` in a page, as an async function, and gives what it returns.
    #[track_caller]
    pub fn js(&self, view: &WebView, body: &str) -> Value {
        let script = format!("return JSON.stringify((await (async () => {{ {body} }})()) ?? null)");
        let ended = Rc::<Cell<bool>>::default();
        let hears = Rc::clone(&ended);
        let hears = view.connect_web_process_terminated(move |_, _| hears.set(true));
        let answer = self.asks(view, &script, PATIENCE);
        view.disconnect(hears);
        let ended = ended.get();
        let text = match answer {
            Some(Ok(text)) => text,
            Some(Err(error)) => {
                // "Unsupported result type" is what WebKitGTK says where the page has no process any
                // more. The next script has no answer then either; after a new document it has.
                let next = self.asks(view, "return document.readyState", PATIENCE / 9);
                panic!(
                    "the script failed: {error}\n{body}\nthe next one: {next:?}, web process ended: \
                     {ended}, loading: {}, at {:?}",
                    view.is_loading(),
                    view.uri()
                );
            }
            None => panic!("the page didn't answer, web process ended: {ended}: {body}"),
        };
        serde_json::from_str(&text).expect("JSON")
    }

    /// What WebKit says to `script`, or nothing if it says nothing in this time.
    fn asks(&self, view: &WebView, script: &str, time: Duration) -> Option<Result<String, String>> {
        let answer: Rc<RefCell<Option<Result<String, String>>>> = Rc::default();
        let given = Rc::clone(&answer);
        view.call_async_javascript_function(
            script,
            None,
            None,
            None,
            gtk::gio::Cancellable::NONE,
            move |said| {
                let said = said.map(|value| value.to_string());
                *given.borrow_mut() = Some(said.map_err(|error| error.to_string()));
            },
        );
        self.within(time, || answer.borrow().is_some());
        let said = answer.borrow_mut().take();
        said
    }
}

impl Turns for App {
    fn until(&self, done: impl FnMut() -> bool) -> bool {
        App::until(self, done)
    }
}

/// These times, with more of it where a case sets none of its own.
fn patient(mut times: Times) -> Times {
    let usual = Times::default();
    for (time, usual, wide) in [
        (&mut times.load, usual.load, 60),
        (&mut times.all, usual.all, 88),
    ] {
        if *time == usual {
            *time = Duration::from_secs(wide);
        }
    }
    times
}

impl Views for App {
    type View = WebView;
    fn views(&self) -> Vec<WebView> {
        let mut views = self.all_hidden();
        views.extend(App::views(self));
        views
    }
    fn wait(&self, time: Duration) {
        App::wait(self, time);
    }
    #[track_caller]
    fn js(&self, view: &WebView, body: &str) -> Value {
        App::js(self, view, body)
    }
}

/// The pages of one run of the app, with its folders.
pub type Rig<'a> = super::pages::rig::Rig<'a, App>;

pub fn needs(dir: &Path) -> Needs {
    Needs {
        start_time: PATIENCE / 2,
        check_time: PATIENCE / 3,
        ..Needs::new(dir.join("pages"), dir.join("rules"))
    }
}

pub fn engine(app: &App, needs: Needs, reports: EngineReports) -> LinuxEngine {
    let on_main = Box::new(|call: Box<dyn FnOnce() + Send>| {
        gtk::glib::idle_add_once(call);
    });
    LinuxEngine::new(&app.main, needs, reports, on_main).expect("an engine")
}

/// Makes engines for the tabs and the hidden pages of apps.
pub fn draws(app: &App) -> impl Fn(&Path, EngineReports) -> Box<dyn AppEngine> + '_ {
    |dir, reports| Box::new(engine(app, needs(dir), reports))
}

impl<'a> Rig<'a> {
    pub fn new(app: &'a App, dir: &Path) -> Rig<'a> {
        Rig::with(app, dir, needs(dir))
    }

    pub fn with(app: &'a App, dir: &Path, needs: Needs) -> Rig<'a> {
        let queue = PagesQueue::default();
        let engine = engine(app, needs, queue.engine());
        Rig::start(app, dir, queue, Box::new(engine))
    }

    /// Lets agents have test copies of the host's pages. Gives what the app tells the host.
    pub fn copies(&self, dir: &Path, times: Times) -> Copies {
        self.copies_drawn(dir, patient(times), |dir, queue| {
            Box::new(engine(self.app, needs(dir), queue.engine()))
        })
    }

    /// Opens a page and gives its view once it loaded.
    #[track_caller]
    pub fn shown(&self, panel: &str) -> WebView {
        self.open(panel);
        self.loaded(panel)
    }

    /// The view of a page once it loaded.
    #[track_caller]
    pub fn loaded(&self, panel: &str) -> WebView {
        let state = self.event(panel, |state| {
            matches!(state, PageState::Loaded { .. } | PageState::Failed { .. })
        });
        assert!(matches!(state, PageState::Loaded { .. }), "{state:?}");
        self.view(panel).expect("the page's view")
    }

    pub fn view(&self, panel: &str) -> Option<WebView> {
        let origin = key(panel).origin();
        let mut views = self.app.views().into_iter().rev();
        views.find(|view| view.uri().is_some_and(|uri| uri.starts_with(&origin)))
    }
}

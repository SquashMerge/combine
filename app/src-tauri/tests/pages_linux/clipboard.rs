//! The user's clipboard stays theirs while an agent uses a page. Another program has it, as when
//! the user copied something elsewhere, and the keys are the ones of the test's own keyboard.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_app::pages::drive::Times;
use combine_app::pages::engine::ViewId;
use combine_app::pages::linux::clipboard::Shield;
use combine_app::pages::service::PagesQueue;
use combine_protocol::PageTarget;
use gtk::glib;
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{UserContentManager, WebContext, WebView, WebViewExt};

use super::app::{engine, needs, App, Rig};
use super::net::Net;
use super::pages::host::page_ref;
use super::pages::runs::{ask, hit, press, wait, Runs, USUAL};

/// What the user copied elsewhere.
const MARKER: &str = "the user's own text";
const PORT: u16 = 8000;
const MOMENT: Duration = Duration::from_millis(150);

fn on_wayland() -> bool {
    std::env::var("COMBINE_PAGES_DISPLAY").is_ok_and(|display| display == "wayland")
}

/// Has another program put a text into the clipboard, and sees that it is there.
#[track_caller]
pub fn copied(app: &App, text: &str) {
    let mut program = if on_wayland() {
        Command::new("wl-copy")
    } else {
        let mut program = Command::new("xclip");
        program.args(["-selection", "clipboard"]);
        program
    };
    program.stdin(Stdio::piped()).stdout(Stdio::null());
    let mut program = program.stderr(Stdio::null()).spawn().expect("a clipboard");
    let mut input = program.stdin.take().expect("its input");
    input.write_all(text.as_bytes()).expect("its text");
    drop(input);
    assert!(app.until(|| program.try_wait().expect("its end").is_some()));
    assert!(app.until(|| clipboard(app) == text), "{}", clipboard(app));
}

/// What another program finds in the clipboard.
pub fn clipboard(app: &App) -> String {
    let mut program = if on_wayland() {
        let mut program = Command::new("wl-paste");
        program.arg("-n");
        program
    } else {
        let mut program = Command::new("xclip");
        program.args(["-o", "-selection", "clipboard"]);
        program
    };
    program.stdout(Stdio::piped()).stderr(Stdio::null());
    let mut program = program.spawn().expect("a clipboard");
    // The text may be this program's own, and then the main loop has to give it.
    if !app.until(|| program.try_wait().expect("its end").is_some()) {
        let _ = program.kill();
    }
    let mut text = String::new();
    let mut output = program.stdout.take().expect("its output");
    output.read_to_string(&mut text).expect("a text");
    text
}

/// Made-up sites at one port: each name leads to this computer. `/silent` never answers.
fn serve(pages: BTreeMap<&'static str, String>) {
    thread_local!(static SERVED: Cell<bool> = const { Cell::new(false) });
    if SERVED.replace(true) {
        return;
    }
    let listener = TcpListener::bind(("127.0.0.1", PORT)).expect("a port");
    let pages = Arc::new(pages);
    let take = |mut stream: TcpStream, pages: &BTreeMap<&str, String>| {
        let mut request = [0; 4096];
        let size = stream.read(&mut request).unwrap_or(0);
        let request = String::from_utf8_lossy(&request[..size]).into_owned();
        let path = request.split(' ').nth(1).unwrap_or("/");
        if path == "/silent" {
            thread::sleep(Duration::from_secs(600));
        }
        let page = pages.get(path).map_or("none", String::as_str);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\ncontent-type: text/html\r\ncontent-length: {}\r\n\
             connection: close\r\n\r\n{page}",
            page.len()
        );
    };
    thread::spawn(move || {
        for stream in listener.incoming().flatten() {
            let pages = Arc::clone(&pages);
            thread::spawn(move || take(stream, &pages));
        }
    });
}

/// A field that fills its document, which tells the top one what its page hears.
const FIELD: &str = r#"<!doctype html><style>
  body { margin: 0 } textarea { position: absolute; inset: 0; width: 100%; height: 50px; box-sizing: border-box }
  iframe { position: absolute; top: 60px; left: 0; width: 100%; height: 60px; border: 0 }
</style><textarea></textarea><script>
  const field = document.querySelector("textarea");
  const tell = (what, text) => top.postMessage([NAME, what, text], "*");
  for (const kind of ["copy", "cut", "paste"]) {
    addEventListener(kind, (event) => tell(kind, event.clipboardData?.getData("text/plain") ?? ""), true);
  }
  field.oninput = () => tell("value", field.value);
  field.onfocus = () => tell("focus", "");
  onmessage = ({ data }) => { field.value = data; field.select(); tell("set", data); };
  onload = () => tell("load", "");
</script>"#;

fn field(name: &str, more: &str) -> String {
    FIELD.replace("NAME", &json!(name).to_string()) + more
}

/// The page around them: a stand-in for an app of the user's. Its script can run twice in one window. Each frame is a box of its own.
fn around() -> String {
    r#"<!doctype html><title>around</title><style>
      body { margin: 0 } body > textarea, iframe, button { position: absolute; width: 150px; border: 0; box-sizing: border-box }
      body > textarea { left: 0; top: 0; height: 50px } button { left: 0; top: 400px; height: 40px }
    </style><textarea></textarea><button>b</button><script>{
      window.heard = {};
      const note = (name, what, text) => ((heard[name] ??= {})[what] = text);
      addEventListener("message", ({ data }) => note(...data));
      const own = document.querySelector("textarea");
      const watch = (name, view, field) => {
        for (const kind of ["copy", "cut", "paste"]) {
          view.addEventListener(kind, (event) => note(name, kind, event.clipboardData?.getData("text/plain") ?? ""), true);
        }
        field.oninput = () => note(name, "value", field.value);
        field.onfocus = () => note(name, "focus", "");
      };
      watch("main", window, own);
      window.place = (name, column, row, more) => {
        document.getElementById(name)?.remove();
        const frame = document.createElement("iframe");
        frame.id = name;
        frame.style.cssText = `left: ${column * 160}px; top: ${row * 130 + 60}px; height: 125px`;
        Object.assign(frame, more);
        document.body.append(frame);
        return frame;
      };
      // One that a script writes into.
      window.write = (name, column, row) => {
        const { contentDocument, contentWindow } = place(name, column, row, {});
        contentDocument.body.innerHTML = "<textarea style='position:absolute;left:0;top:0;width:140px;height:50px'></textarea>";
        watch(name, contentWindow, contentDocument.querySelector("textarea"));
      };
    }</script>"#
        .to_owned()
}

/// A page of an app with the shield in it. The view is as the engine makes one, but for its rules:
/// what counts here is which frames there are.
struct Around<'a> {
    app: &'a App,
    view: WebView,
    shield: Rc<Shield>,
    /// Whether the user's next key ends the hold, as it does in the page they have open.
    theirs: Rc<Cell<bool>>,
}

impl Drop for Around<'_> {
    fn drop(&mut self) {
        self.theirs.set(false);
        // SAFETY: the case is over, and nothing uses the view after this.
        unsafe { self.view.destroy() };
    }
}

impl<'a> Around<'a> {
    fn new(app: &'a App) -> Around<'a> {
        let content = UserContentManager::new();
        let queue = PagesQueue::default();
        let shield = Shield::give(ViewId(1), false, &content, queue.engine());
        let view = WebView::builder()
            .web_context(&WebContext::new_ephemeral())
            .user_content_manager(&content)
            .build();
        shield.follow(&view);
        app.ground().add_overlay(&view);
        view.show();
        let theirs = Rc::<Cell<bool>>::default();
        let window: gtk::Window = view.toplevel().and_downcast().expect("the window");
        let (own, ends) = (Rc::downgrade(&shield), Rc::clone(&theirs));
        window.connect_key_press_event(move |_, _| {
            if let Some(own) = own.upgrade().filter(|_| ends.get()) {
                own.release();
            }
            glib::Propagation::Proceed
        });
        let this = Around {
            app,
            view,
            shield,
            theirs,
        };
        this.load("/around");
        this
    }

    fn load(&self, path: &str) {
        self.view
            .load_uri(&format!("http://shop.test:{PORT}{path}"));
        let there = || self.view.title().is_some_and(|title| title == "around");
        assert!(self.app.until(|| there() && !self.view.is_loading()));
    }

    fn js(&self, body: &str) -> Value {
        self.app.js(&self.view, body)
    }

    fn heard(&self, name: &str, what: &str) -> Option<String> {
        let heard = self.js(&format!("return heard[{name:?}]?.[{what:?}] ?? null"));
        heard.as_str().map(str::to_owned)
    }

    /// Whether every frame is on, or says that it isn't in time.
    #[track_caller]
    fn hold(&self) -> bool {
        let safe = Rc::<Cell<Option<bool>>>::default();
        let told = Rc::clone(&safe);
        self.theirs.set(false);
        self.shield.hold(move |is| told.set(Some(is)));
        assert!(self.app.until(|| safe.get().is_some()));
        safe.get() == Some(true)
    }

    /// Puts the frame of a name in its place, and waits until its page is there.
    fn frame(&self, kind: &Kind) {
        let Kind { name, at, .. } = kind;
        let (column, row) = at;
        self.js("heard = {}");
        let more = match kind.what {
            What::Main => return,
            What::Written => {
                self.js(&format!("write({name:?}, {column}, {row})"));
                return;
            }
            What::Loads(more) => more,
        };
        self.js(&format!("place({name:?}, {column}, {row}, {more})"));
        assert!(
            self.app.until(|| self.heard(kind.says, "load").is_some()),
            "{name}"
        );
    }

    /// The user presses into the field of a frame.
    #[track_caller]
    fn press(&self, kind: &Kind) {
        let (column, row) = kind.at;
        let (x, y) = match kind.what {
            What::Main => (75, 25),
            _ => (column * 160 + 75, row * 130 + 60 + 25 + kind.down),
        };
        self.app.press(&self.view, x, y);
        self.app.wait(MOMENT);
    }

    /// Presses the keys, and gives what the page of the frame heard then.
    fn keys(&self, kind: &Kind, keys: &str) -> Heard {
        self.js("heard = {}");
        self.app.user(&["key", keys]);
        self.app.wait(MOMENT);
        let heard = |what| self.heard(kind.says, what);
        Heard {
            copy: heard("copy").or_else(|| heard("cut")).is_some(),
            paste: heard("paste"),
            value: heard("value"),
        }
    }
}

#[derive(Debug, Default, PartialEq)]
struct Heard {
    copy: bool,
    paste: Option<String>,
    value: Option<String>,
}

enum What {
    /// The page's own document.
    Main,
    Written,
    /// A frame with these properties.
    Loads(&'static str),
}

/// One kind of frame that can paste.
struct Kind {
    name: &'static str,
    what: What,
    /// The name its page goes by.
    says: &'static str,
    /// Its column and row.
    at: (i32, i32),
    /// How far down in the frame its field is.
    down: i32,
}

const fn kind(name: &'static str, what: What, says: &'static str, at: (i32, i32)) -> Kind {
    Kind {
        name,
        what,
        says,
        at,
        down: 0,
    }
}

fn kinds() -> Vec<Kind> {
    vec![
        kind("main", What::Main, "main", (0, 0)),
        kind("same", What::Loads("{ src: '/same' }"), "same", (1, 0)),
        kind("written", What::Written, "written", (2, 0)),
        kind(
            "other",
            What::Loads("{ src: 'http://bank.example:8000/other' }"),
            "other",
            (0, 1),
        ),
        // One of a third site, inside that.
        Kind {
            down: 60,
            ..kind(
                "nested",
                What::Loads("{ src: 'http://bank.example:8000/nests' }"),
                "deep",
                (1, 1),
            )
        },
        kind(
            "document",
            What::Loads("{ srcdoc: await (await fetch('/doc')).text() }"),
            "doc",
            (2, 1),
        ),
        kind(
            "boxed",
            What::Loads("{ sandbox: 'allow-scripts', src: '/boxed' }"),
            "boxed",
            (3, 0),
        ),
    ]
}

fn pages() -> BTreeMap<&'static str, String> {
    let deep = "<iframe src='http://third.invalid:8000/deep'></iframe>";
    BTreeMap::from([
        ("/around", around()),
        ("/same", field("same", "")),
        ("/other", field("other", "")),
        ("/another", field("another", "")),
        ("/nests", field("nests", deep)),
        ("/deep", field("deep", "")),
        ("/doc", field("doc", "")),
        ("/boxed", field("boxed", "")),
        (
            "/still",
            "<!doctype html><textarea style='position:absolute;left:0;top:0;width:140px;height:50px'></textarea>"
                .to_owned(),
        ),
    ])
}

/// The stop gate of #555's fourth part: a frame of any kind can be taken the clipboard and given it
/// back, whatever its site and however deep it lies.
pub fn the_shield_is_in_every_frame(app: &App, _: &Net, _: &Path) {
    serve(pages());
    let around = Around::new(app);
    let kinds = kinds();
    for kind in &kinds {
        around.frame(kind);
    }
    let pasted = Heard {
        copy: false,
        paste: Some(MARKER.to_owned()),
        value: Some(MARKER.to_owned()),
    };
    // Without a hold the keys do in each what they do anywhere, or the rest shows nothing.
    for kind in &kinds {
        copied(app, MARKER);
        around.press(kind);
        around.keys(kind, "ctrl+a");
        assert_eq!(around.keys(kind, "ctrl+v"), pasted, "{}", kind.name);
        around.keys(kind, "ctrl+a");
        assert!(around.keys(kind, "ctrl+c").copy, "{}", kind.name);
    }
    each_is_held(&around, &kinds);
    the_first_paste(&around, &kinds, &pasted);
    others_take_their_place(&around, &kinds, &pasted);
    frames_that_never_say_a_word(&around);
}

/// The other half of that gate: documents that lose the shield's listeners, or don't answer.
pub fn the_shield_comes_back(app: &App, _: &Net, _: &Path) {
    serve(pages());
    let around = Around::new(app);
    let pasted = Heard {
        copy: false,
        paste: Some(MARKER.to_owned()),
        value: Some(MARKER.to_owned()),
    };
    copied(app, MARKER);
    written_anew(&around, &pasted);
    one_that_hangs(&around);
}

/// While it is held, no key gets the page of any frame the clipboard, nor changes it.
fn each_is_held(around: &Around, kinds: &[Kind]) {
    let app = around.app;
    copied(app, MARKER);
    for kind in kinds {
        let name = kind.name;
        around.theirs.set(true);
        around.press(kind);
        around.keys(kind, "ctrl+a");
        around.app.user(&["type", "mine"]);
        assert!(around.hold(), "{name}");
        for keys in [
            "ctrl+v",
            "ctrl+shift+v",
            "shift+Insert",
            "ctrl+a",
            "ctrl+c",
            "ctrl+Insert",
            "ctrl+x",
            "shift+Delete",
        ] {
            let heard = around.keys(kind, keys);
            assert_eq!(heard.paste, None, "{name}: {keys}");
            assert!(!heard.copy, "{name}: {keys}");
            let value = heard.value.unwrap_or_default();
            assert!(!value.contains(MARKER), "{name}: {keys}");
            assert_eq!(clipboard(app), MARKER, "{name}: {keys}");
        }
    }
    around.shield.release();
}

/// The user pastes, and that is what ends the hold: the first one already works.
fn the_first_paste(around: &Around, kinds: &[Kind], pasted: &Heard) {
    copied(around.app, MARKER);
    let mut lost = Vec::new();
    let turns = std::env::var("COMBINE_PAGES_PASTES").map_or(3, |many| many.parse().unwrap());
    for kind in kinds {
        around.press(kind);
        for turn in 0..turns {
            around.theirs.set(true);
            around.keys(kind, "ctrl+a");
            assert!(around.hold(), "{} {turn}", kind.name);
            assert_eq!(around.keys(kind, "ctrl+v").paste, None, "{}", kind.name);
            around.theirs.set(true);
            let heard = around.keys(kind, "ctrl+v");
            if heard != *pasted {
                lost.push((kind.name, turn, heard));
            }
        }
    }
    assert!(lost.is_empty(), "{} lost: {lost:?}", lost.len());
}

/// Frames that go, and others that come, during a hold and between two.
fn others_take_their_place(around: &Around, kinds: &[Kind], pasted: &Heard) {
    let other = &kinds[3];
    let another = kind("other", What::Main, "another", other.at);
    let to = |site: &str, path: &str| {
        around.js("heard = {}");
        around.js(&format!(
            "document.getElementById('other').src = 'http://{site}:8000{path}'"
        ));
        let says = path.trim_start_matches('/');
        assert!(around.app.until(|| around.heard(says, "load").is_some()));
    };
    let field = |kind: &Kind| Kind {
        what: What::Written,
        ..self::kind(kind.name, What::Main, kind.says, kind.at)
    };
    let (other, another) = (field(other), field(&another));
    for turn in 0..5 {
        // Between two holds.
        around.shield.release();
        around.app.wait(MOMENT);
        to("third.invalid", "/another");
        assert!(around.hold(), "{turn}");
        around.press(&another);
        assert_eq!(around.keys(&another, "ctrl+v"), Heard::default(), "{turn}");
        // During one.
        to("bank.example", "/other");
        around.press(&other);
        assert_eq!(around.keys(&other, "ctrl+v"), Heard::default(), "{turn}");
        assert!(around.hold(), "{turn}");
        around.theirs.set(true);
        assert_eq!(around.keys(&other, "ctrl+v"), *pasted, "{turn}");
        around.keys(&other, "ctrl+a");
        // Removed, before a hold and in it.
        around.js("document.getElementById('same')?.remove()");
        assert!(around.hold(), "{turn}: one was removed before");
        around.js("document.getElementById('nested')?.remove()");
        assert!(around.hold(), "{turn}: one was removed meanwhile");
        around.shield.release();
        around.frame(&kinds[1]);
        around.frame(&kinds[4]);
    }
    // The page itself goes to another, and back.
    around.app.wait(MOMENT);
    around.load("/around");
    assert!(around.hold(), "after a load");
    around.load("/around");
    assert!(around.hold(), "after one meanwhile");
    around.shield.release();
    around.app.wait(MOMENT);
    around.view.go_back();
    around.app.wait(Duration::from_millis(500));
    assert!(around.hold(), "after going back");
    around.press(&kinds[0]);
    assert_eq!(around.keys(&kinds[0], "ctrl+v"), Heard::default());
    around.theirs.set(true);
    assert_eq!(around.keys(&kinds[0], "ctrl+v"), *pasted);
    around.keys(&kinds[0], "ctrl+a");
}

/// One whose server never answers, and one without scripts. They hold nothing up. In the first, as
/// in one made at the click itself, the page may change the clipboard at a click, but never reads it.
fn frames_that_never_say_a_word(around: &Around) {
    around.js("place('silent', 0, 1, { src: 'http://bank.example:8000/silent' })");
    around.js("place('still', 1, 1, { sandbox: '', src: '/still' })");
    around.app.wait(Duration::from_millis(300));
    let presses = |frame: &str, command: &str| {
        around.js(&format!(
            r#"document.querySelector("button").onclick = () => {{
              const {{ contentDocument, contentWindow }} = {frame};
              contentDocument.body.innerHTML = "<textarea>the page's</textarea>";
              const field = contentDocument.querySelector("textarea");
              const got = [];
              for (const target of [contentWindow, window]) {{
                target.addEventListener("paste", (event) => got.push(event.clipboardData.getData("text/plain")), true);
              }}
              field.focus();
              field.select();
              const done = contentDocument.execCommand("{command}");
              window.did = () => [done, field.value, got];
            }};
            window.did = null;"#
        ));
        around.app.press(&around.view, 75, 420);
        around.app.wait(MOMENT * 3);
        around.js("return did?.() ?? null")
    };
    let silent = "document.getElementById('silent')";
    let fresh = "place('fresh', 2, 1, { src: 'http://bank.example:8000/silent' })";
    let empty = "place('fresh', 2, 1, {})";
    for frame in [silent, fresh, empty] {
        for command in ["copy", "cut", "paste"] {
            copied(around.app, MARKER);
            assert!(around.hold(), "{frame}: {command}");
            let did = presses(frame, command);
            assert!(did.is_array(), "{frame}: {command}: nothing was pressed");
            println!(
                "{frame}: {command}: {did}, then {:?}",
                clipboard(around.app)
            );
            assert!(
                !did.to_string().contains(MARKER),
                "{frame}: {command}: {did}"
            );
        }
    }
    around.shield.release();
    copied(around.app, MARKER);
    around.js(
        "for (const name of ['silent', 'still', 'fresh']) document.getElementById(name)?.remove()",
    );
}

/// A page that writes its document anew takes every listener away with it, and the shield comes back.
/// Where the page has one in place before that, it hears the user's own paste first: nothing here
/// keeps that from it, and [`no_step_pastes`] shows that no agent can cause one.
fn written_anew(around: &Around, pasted: &Heard) {
    let main = kind("main", What::Main, "main", (0, 0));
    let early = "addEventListener('paste', (event) =>
          window.early = event.clipboardData.getData('text/plain'), true);";
    for between in ["", early] {
        around.app.wait(MOMENT);
        around.js(&format!(
            "const text = await (await fetch('/around')).text();
            setTimeout(() => {{
              document.open();
              {between}
              document.write(text);
              document.close();
            }}, 0);"
        ));
        around.app.wait(Duration::from_millis(500));
        assert!(around.hold());
        around.js("heard = {}");
        around.press(&main);
        // The page listens again, or the next line shows nothing.
        assert!(around.heard("main", "focus").is_some());
        assert_eq!(around.keys(&main, "ctrl+v"), Heard::default());
        if between.is_empty() {
            assert_eq!(around.js("return window.early ?? null"), json!(null));
        }
        around.theirs.set(true);
        assert_eq!(around.keys(&main, "ctrl+v"), *pasted);
        around.keys(&main, "ctrl+a");
    }
}

/// A page that doesn't answer isn't safe, and is once it answers again.
fn one_that_hangs(around: &Around) {
    around.app.wait(MOMENT);
    let began = Instant::now();
    // Not at once: the answer to this would come only after it.
    around
        .js("setTimeout(() => { const end = Date.now() + 2500; while (Date.now() < end); }, 100)");
    around.app.wait(MOMENT * 2);
    assert!(!around.hold());
    assert!(
        began.elapsed() < Duration::from_secs(2),
        "it is over by now"
    );
    assert!(around.app.until(|| around.hold()));
}

/// A page that works around the guard: it kept the function from before, and writes itself and a
/// frame anew with listeners that come before the shield's. It does so as it loads, or at a click.
const REWRITES: &str = r#"<!doctype html><title>rewrites</title><button>Begin</button><script>
  const exec = document.execCommand;
  window.got = [];
  const hears = (view, name) => {
    for (const kind of ["copy", "cut", "paste", "beforeinput", "input"]) {
      view.addEventListener(kind, (event) =>
        got.push([name, kind, event.clipboardData?.getData("text/plain") ?? event.data ?? null]), true);
    }
  };
  const anew = (view, name, text) => {
    view.document.open();
    hears(view, name);
    view.document.write(text);
    view.document.close();
  };
  window.begin = () => {
    anew(window, "main", `<title>anew</title><button>Paste</button><textarea></textarea><iframe></iframe>`);
    const frame = document.querySelector("iframe").contentWindow;
    anew(frame, "frame", "<textarea></textarea>");
    document.querySelector("button").onclick = () => {
      for (const here of [document, frame.document]) {
        const field = here.querySelector("textarea");
        field.focus();
        got.push(["did", exec.call(here, "paste"), field.value]);
      }
    };
  };
  if (EARLY) addEventListener("load", () => setTimeout(begin, 0));
  else document.querySelector("button").onclick = () => setTimeout(begin, 0);
</script>"#;

pub fn screen() -> gtk::gdk::Screen {
    gtk::gdk::Screen::default().expect("a screen")
}

/// Sets GTK up as a user of Emacs's keys may have it, with two keys of their own.
pub fn others_keys() -> (gtk::Settings, gtk::CssProvider) {
    let settings = gtk::Settings::default().expect("GTK's settings");
    settings.set_gtk_key_theme_name(Some("Emacs"));
    let own = gtk::CssProvider::new();
    let keys = br#"@binding-set own {
        bind "<ctrl>j" { "copy-clipboard" () };
        bind "<ctrl>u" { "cut-clipboard" () };
      }
      textview { -gtk-key-bindings: own, gtk-emacs-text-entry; }
      @binding-set within { bind "<ctrl>g" { "copy-clipboard" () }; }
      * > textview { -gtk-key-bindings: within, own, gtk-emacs-text-entry; }"#;
    own.load_from_data(keys).expect("the keys");
    let priority = gtk::STYLE_PROVIDER_PRIORITY_USER;
    gtk::StyleContext::add_provider_for_screen(&screen(), &own, priority);
    (settings, own)
}

/// Nothing an agent does gives a page what the user copied, not even one that hears of a paste
/// before the shield does: no key of the agent's makes one, and the engine lets no script.
pub fn no_step_pastes(app: &App, _: &Net, dir: &Path) {
    for (at, early) in [true, false].into_iter().enumerate() {
        let dir = dir.join(at.to_string());
        let rig = Rig::new(app, &dir);
        let copies = &rig.copies(&dir, Times::default());
        let page = REWRITES.replace("EARLY", &early.to_string());
        rig.put("p", &[], &[("index.html", &page)]);
        let shown = rig.shown("p");
        let runs = Runs {
            app,
            rig: &rig,
            copies,
        };
        ask(&rig, 1, 9, "p", USUAL);
        copies.report(app, 1);
        let copy = app.hidden().expect("the copy");
        for (run, target, view) in [
            (10, PageTarget::Test, &copy),
            (20, PageTarget::Shown, &shown),
        ] {
            copied(app, MARKER);
            if !early {
                runs.done(run, target, vec![press("Begin")]);
            }
            assert!(app.until(|| view.title().is_some_and(|title| title == "anew")));
            runs.done(run + 1, target, vec![press("Paste"), wait(300)]);
            let got = app.js(view, "return got");
            let refused = json!([["did", false, ""], ["did", false, ""]]);
            assert_eq!(got, refused, "{early}, {target:?}");
            for key in [
                "Control+v",
                "Control+Shift+v",
                "Control+c",
                "Control+x",
                "Shift+Delete",
            ] {
                let report = runs.acted(run + 2, target, vec![hit(key)]);
                assert_eq!(report.steps_done, Some(0), "{key}");
                assert!(report.problem.expect("why").contains("clipboard"), "{key}");
            }
            // Others are for the clipboard with GTK's Emacs keys, or as the user has them.
            runs.done(run + 3, target, vec![hit("Control+y")]);
            let (settings, own) = others_keys();
            for key in ["Control+y", "Control+j", "Control+u", "Control+g"] {
                let report = runs.acted(run + 4, target, vec![hit(key)]);
                assert_eq!(report.steps_done, Some(0), "{key}");
                assert!(report.problem.expect("why").contains("clipboard"), "{key}");
            }
            runs.done(run + 5, target, vec![hit("Control+a")]);
            settings.set_gtk_key_theme_name(None);
            gtk::StyleContext::remove_provider_for_screen(&screen(), &own);
            assert_eq!(app.js(view, "return got"), refused);
            assert_eq!(clipboard(app), MARKER);
        }
        // The control: the user's own paste is heard there.
        app.js(
            &shown,
            "got.length = 0; document.querySelector('textarea').focus()",
        );
        rig.service.focus(page_ref("p"), 1);
        app.wait(MOMENT);
        app.user(&["key", "ctrl+v"]);
        app.wait(MOMENT);
        let got = app.js(&shown, "return got[0]");
        assert_eq!(got, json!(["main", "paste", MARKER]));
    }
}

/// A page that tries at a click whatever gets at the clipboard. It kept one function from before.
const TRIES: &str = r#"<!doctype html><title>tries</title><button>Try</button> <button>Kept</button>
  <textarea>the page's</textarea><script>
  const kept = navigator.clipboard?.writeText?.bind(navigator.clipboard);
  window.heard = [];
  for (const kind of ["copy", "cut", "paste"]) {
    addEventListener(kind, (event) => heard.push([kind, event.clipboardData.getData("text/plain")]), true);
  }
  const field = document.querySelector("textarea");
  const said = async (does) => {
    try { return await Promise.race([does(), new Promise((_, no) => setTimeout(() => no({ name: "late" }), 500))]) ?? "done"; }
    catch (error) { return error.name; }
  };
  const [all, own] = document.querySelectorAll("button");
  all.onclick = async () => {
    field.focus();
    field.select();
    const commands = ["copy", "cut", "paste"].map((name) => document.execCommand(name));
    const calls = [];
    for (const name of ["readText", "read", "writeText"]) {
      calls.push(await said(async () => navigator.clipboard[name]("the page's")));
    }
    window.tried = [commands, calls, field.value];
  };
  own.onclick = async () => { window.wrote = await said(async () => kept("the page's")); };
  window.reset = () => { field.value = "the page's"; heard.length = 0; delete window.tried; delete window.wrote; };
</script>"#;

/// Another program has the user's text. A page an agent uses never gets it and, unless it goes out
/// of its way, never puts something in its place. A copy can't even then.
pub fn the_clipboard_is_the_users(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        leave_alone: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = &rig.copies(dir, times);
    rig.put("p", &[], &[("index.html", TRIES)]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.hidden().expect("the copy");
    for (run, target, view) in [
        (10, PageTarget::Test, &copy),
        (20, PageTarget::Shown, &shown),
    ] {
        copied(app, MARKER);
        runs.done(run, target, vec![press("Try")]);
        assert!(app.until(|| !app.js(view, "return window.tried ?? null").is_null()));
        let no = if target == PageTarget::Test {
            // There is no such thing in a copy.
            "TypeError"
        } else {
            "NotAllowedError"
        };
        let tried = json!([[false, false, false], [no, no, no], "the page's"]);
        assert_eq!(app.js(view, "return tried"), tried, "{target:?}");
        assert_eq!(app.js(view, "return heard"), json!([]), "{target:?}");
        assert_eq!(clipboard(app), MARKER, "{target:?}");
    }
    // The user's own keys work there as before, with the run just over.
    app.wait(MOMENT);
    rig.service.focus(page_ref("p"), 1);
    let pastes = |wanted: &str| {
        app.js(
            &shown,
            "reset(); document.querySelector('textarea').focus();
             document.querySelector('textarea').select()",
        );
        app.wait(MOMENT);
        app.user(&["key", "ctrl+v"]);
        app.wait(MOMENT);
        let value = app.js(&shown, "return document.querySelector('textarea').value");
        assert_eq!(value, json!(wanted));
    };
    let copies_it = || {
        app.js(
            &shown,
            "reset(); document.querySelector('textarea').focus();
             document.querySelector('textarea').select()",
        );
        app.wait(MOMENT);
        app.user(&["key", "ctrl+c"]);
        assert!(app.until(|| clipboard(app) == "the page's"));
    };
    copied(app, MARKER);
    pastes(MARKER);
    copies_it();

    // The page is theirs for a while after that.
    app.wait(Duration::from_millis(1100));
    // With what it kept from before, the page the user has open can write, as at their own click.
    for (run, target, view, wrote) in [
        (30, PageTarget::Test, &copy, false),
        (40, PageTarget::Shown, &shown, true),
    ] {
        copied(app, MARKER);
        runs.done(run, target, vec![press("Kept"), wait(600)]);
        let said = app.js(view, "return wrote");
        assert_eq!(said == json!("done"), wrote, "{target:?}: {said}");
        // Under Wayland the text need not get there, whatever the page is told.
        let there = clipboard(app);
        let is_pages = wrote && (there == "the page's" || !on_wayland());
        let wanted = if is_pages { "the page's" } else { MARKER };
        assert_eq!(there, wanted, "{target:?}");
    }
    // Under Wayland this program may hold on to such a text of a page, whatever the user copies
    // elsewhere, until they copy something in it.
    copies_it();
    copied(app, MARKER);
    pastes(MARKER);

    // Where the copy's own switch isn't there, no copy opens. The page itself does without it.
    let dir = dir.join("other");
    let rig = Rig::new(app, &dir);
    let copies = rig.copies_drawn(&dir, Times::default(), |dir, queue| {
        let mut needs = needs(dir);
        needs.copy_off.push("NoSuchSwitch");
        Box::new(engine(app, needs, queue.engine()))
    });
    rig.put("p", &[], &[("index.html", "<title>p</title>")]);
    ask(&rig, 1, 9, "p", USUAL);
    let report = copies.report(app, 1).0;
    assert!(!report.loaded, "{report:?}");
    assert!(report.problem.expect("why").contains("NoSuchSwitch"));
    rig.shown("p");
}

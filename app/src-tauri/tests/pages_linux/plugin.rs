//! A plugin's own page (#554), which goes the same way as any page and may reach nothing at all.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime};

use combine_app::pages::address::PageRef;
use combine_app::pages::drive::Times;
use combine_app::pages::engine::{Place, ViewId, GESTURE};
use combine_app::pages::service::PageState;
use combine_protocol::{PageAt, PageStep, PageTarget, PageTask};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::WebView;

use super::app::{App, Rig};
use super::cases::js;
use super::clipboard::{others_keys, screen};
use super::drives::copy;
use super::net::Net;
use super::pages::host::{key, page_ref};
use super::pages::runs::{ask, ask_for, hit, press, read_all, write, USUAL};
use super::reach::{anew, held, held_to};
use super::steps::wheel;
use super::window::{has_keyboard, stand_in, terminal, PLACE};

const EMPTY: &str = "<!doctype html><title>page</title><body>page";

pub fn a_plugin_page_reaches_nothing(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    // The network, in all the ways that `only_named_sites` sees without rules.
    held_to(app, &rig, net, "net", &[], |files| {
        rig.put_plugins("net", "one", files);
    });

    // An agent's copy of it no more.
    let copies = rig.copies(dir, Times::default());
    let ports = held(app, net, "a copy", &[], |files| {
        rig.put_plugins("net", "two", files);
        ask(&rig, 1, 9, "net", USUAL);
        copies.report(app, 1);
        copy(app)
    });

    // Another plugin's page, and Combine itself.
    rig.put_plugins("other", "one", &[("index.html", EMPTY), ("own.js", "")]);
    let other = rig.shown("other");
    let files = [("index.html", EMPTY), ("own.js", "window.own = true")];
    rig.put_plugins("items", "one", &files);
    let page = rig.shown("items");
    let found = js(
        app,
        &page,
        &format!(
            r#"
            const load = (url) => tried(() => either(add("script", {{ src: url }}), "onload", "onerror"));
            const reached = [];
            for (const url of ["{other}/own.js", "tauri://localhost/", "ipc://localhost/hosts_snapshot",
              "file:///etc/hosts"]) {{
              if (!(await tried(() => fetch(url).then(() => "yes"))).startsWith("no")) reached.push("fetch " + url);
              if (!(await load(url)).startsWith("no")) reached.push("script " + url);
            }}
            localStorage.mine = "items";
            document.title = "still here";
            return {{ reached, own: await load("own.js") }};"#,
            other = key("other").origin()
        ),
    );
    assert_eq!(found, json!({"reached": [], "own": "yes"}));
    let theirs = js(app, &other, "return localStorage.mine ?? null;");
    assert_eq!(theirs, Value::Null);
    assert_eq!(app.main_asked.get(), 0);
    anew(app, net, Some(&ports), &[]);

    // Installed again with the same files, its view is another one, and the old one goes.
    let old = page.downgrade();
    drop(page);
    rig.put_plugins("items", "two", &files);
    rig.event("items", |state| matches!(state, PageState::Loading { .. }));
    let anew = rig.loaded("items");
    assert_eq!(js(app, &anew, "return document.title;"), json!("page"));
    assert!(
        app.until(|| old.upgrade().is_none()),
        "the old view is there"
    );
}

pub fn a_plugin_page_draws_its_data(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put_plugins("items", "one", &[("index.html", EMPTY)]);
    rig.give("items", 1, r#"{"items":["a"]}"#);
    let page = rig.shown("items");
    // There before its own scripts, or told right after.
    let first = r#"
        window.heard = window.heard ?? [];
        combine.addEventListener("data", () => heard.push(combine.data.value?.items?.length));
        while (combine.data.value === null) await new Promise((done) => setTimeout(done, 20));
        return combine.data;"#;
    let one = json!({"value": {"items": ["a"]}, "at": 1, "stale": false, "error": null});
    assert_eq!(js(app, &page, first), one);
    rig.give("items", 2, r#"{"items":["a","b"]}"#);
    let second = r#"
        while (combine.data.at !== 2) await new Promise((done) => setTimeout(done, 20));
        combine.refresh();
        combine.data.value = null;
        return [heard.at(-1), combine.data.value?.items ?? null, Object.isFrozen(combine.data)];"#;
    let told = js(app, &page, second);
    assert_eq!(told, json!([2, ["a", "b"], true]));
    assert!(app.until(|| rig.saved.refreshed.load(Ordering::Relaxed) == 1));

    // Just after a press it is the user's refresh, once, which the window does.
    app.press(&page, 200, 150);
    app.js(&page, "combine.refresh()");
    rig.event("items", |state| matches!(state, PageState::Refresh { .. }));
    assert_eq!(rig.saved.refreshed.load(Ordering::Relaxed), 1);
    app.js(&page, "combine.refresh()");
    assert!(app.until(|| rig.saved.refreshed.load(Ordering::Relaxed) == 2));

    // It hears what is selected, and not before anybody said so.
    let picked = "return String(combine.selection.get('picked'));";
    assert_eq!(app.js(&page, picked), json!("undefined"));
    says_selected(&rig, "4");
    assert!(app.until(|| app.js(&page, picked) == json!("4")));

    // A result that comes while the engine still makes the view, which can't happen before this
    // thread works on.
    rig.put_plugins("early", "one", &[("index.html", EMPTY)]);
    rig.open("early");
    let started = Instant::now();
    let opens = |state: &PageState| matches!(state, PageState::Loading { .. });
    while !rig.told("early").iter().any(opens) {
        assert!(started.elapsed() < Duration::from_secs(10), "it opens");
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.give("early", 3, r#"{"items":["c"]}"#);
    says_selected(&rig, "5");
    std::thread::sleep(Duration::from_millis(300));
    let early = rig.loaded("early");
    let three = json!({"value": {"items": ["c"]}, "at": 3, "stale": false, "error": null});
    assert_eq!(js(app, &early, first), three);
    let comes = |page: &WebView| app.until(|| app.js(page, picked) == json!("5"));
    assert!(comes(&early) && comes(&page));

    // What it stored is cleared as any page's, and it starts anew.
    let stored = "return localStorage.getItem('kept')";
    app.js(&page, "localStorage.setItem('kept', 'yes')");
    assert_eq!(app.js(&page, stored), json!("yes"));
    drop(page);
    rig.service.clear(page_ref("items")).expect("cleared");
    assert_eq!(app.js(&rig.loaded("items"), stored), json!(null));

    // A page of the project has none of it.
    rig.put("own", &[], &[("index.html", EMPTY)]);
    let own = rig.shown("own");
    let names = js(app, &own, "return Object.keys(combine);");
    assert_eq!(names, json!(["save", "load", "theme"]));
}

/// How long an event is on its way at most. Much less than a gesture lasts.
const SOON: Duration = Duration::from_millis(150);

/// The window has this value for the key the pages follow.
fn says_selected(rig: &Rig, value: &str) {
    static WORDS: AtomicU64 = AtomicU64::new(1);
    let number = WORDS.fetch_add(1, Ordering::Relaxed);
    let PageRef { host, space, .. } = page_ref("items");
    let values = BTreeMap::from([("picked".to_owned(), value.to_owned())]);
    rig.service.selection(host, space, values, number);
}

/// What becomes of a selection the page asks for now: "yes" when it has the value by then, or the
/// code it is refused with.
fn selects(app: &App, rig: &Rig, page: &WebView) -> String {
    static VALUES: AtomicU64 = AtomicU64::new(10);
    let number = VALUES.fetch_add(1, Ordering::Relaxed);
    let set = format!("combine.selection.set('picked', {number})");
    let has = format!("combine.selection.get('picked') === {number}");
    let noted = format!(
        "window.did = null;
         {set}.then(
           () => {{ did = {has} ? 'yes' : 'old'; }},
           (error) => {{ did = error.code ?? error.name; }});"
    );
    app.js(page, &noted);
    did(app, rig, page)
}

/// Has the page ask for something in the request box.
const ASKS: &str = "window.did = null;
    combine.ask({ label: 'save', text: 'calls' })
      .then(() => { did = 'yes'; }, (error) => { did = error.code ?? error.name; });";

fn asks(app: &App, rig: &Rig, page: &WebView) -> String {
    app.js(page, ASKS);
    did(app, rig, page)
}

/// What the page's `did` gets, with a window that does all it is asked as soon as it hears of it.
fn did(app: &App, rig: &Rig, page: &WebView) -> String {
    let mut did = json!(null);
    assert!(app.until(|| {
        for told in rig.told("items") {
            let (by, call) = match told {
                PageState::Ask { by, call, .. } => (by, call),
                PageState::Select {
                    by, call, value, ..
                } => {
                    says_selected(rig, &value.expect("a value"));
                    (by, call)
                }
                _ => continue,
            };
            rig.service
                .acted(page_ref("items"), 1, ViewId(by.view), call, Ok(()));
        }
        did = app.js(page, "return window.did ?? null");
        did != json!(null)
    }));
    did.as_str().expect("an outcome").to_owned()
}

const BUTTON: &str = "<!doctype html><button>Go on</button><input>";
/// A point of a page beside its controls.
const HERE: (i32, i32) = (100, 200);

/// Two plugins' pages beside each other.
fn beside(app: &App, rig: &Rig) -> (WebView, WebView) {
    rig.put_plugins("items", "one", &[("index.html", BUTTON)]);
    rig.put_plugins("other", "one", &[("index.html", BUTTON)]);
    let (page, other) = (rig.shown("items"), rig.shown("other"));
    let right = Place {
        x: 440.0,
        width: 180.0,
        ..PLACE
    };
    rig.service.place(page_ref("items"), 1, PLACE);
    rig.service.place(page_ref("other"), 1, right);
    let wide = |view: &WebView| view.allocated_width();
    assert!(app.until(|| (wide(&page), wide(&other)) == (400, 180)));
    app.wait(SOON);
    (page, other)
}

/// Moves the mouse to a point of a view.
fn points(app: &App, view: &WebView, (x, y): (i32, i32)) {
    let (x, y) = app.on_screen(view, x, y);
    app.user(&["mousemove", &x.to_string(), &y.to_string()]);
}

/// Each line of the table in SPEC.md, "The user's input in a page".
pub fn what_counts_as_the_users_input(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let (page, other) = beside(app, &rig);
    let main = &app.main;
    let says = |page: &WebView| selects(app, &rig, page);
    let old = || app.wait(GESTURE + SOON);
    let click = |view: &WebView| app.press(view, HERE.0, HERE.1);
    let user = |does: &[&str]| {
        app.user(does);
        app.wait(SOON);
    };
    let (yes, no) = ("yes", "no_gesture");
    stand_in(app);

    assert_eq!(says(&page), no, "by itself");
    points(app, &page, HERE);
    user(&["mousedown", "1"]);
    assert_eq!(says(&page), yes, "a press");
    assert_eq!(says(&page), yes, "a selection doesn't use it up");
    let two = (asks(app, &rig, &page), asks(app, &rig, &page));
    assert_eq!((&*two.0, &*two.1), (yes, no), "a request does");
    assert_eq!(says(&page), no, "also for a selection");
    user(&["mouseup", "1"]);
    assert_eq!(says(&page), no, "its release is the same one");
    old();
    user(&["mousedown", "1"]);
    assert_eq!(says(&page), yes, "another press");
    old();
    assert_eq!(says(&page), no, "a press a while ago");
    // The release starts the second again, also outside the page.
    points(app, &other, HERE);
    user(&["mouseup", "1"]);
    assert_eq!(says(&page), yes, "its release");
    old();
    user(&["mousedown", "1"]);
    points(app, &page, HERE);
    user(&["mouseup", "1"]);
    assert_eq!(says(&page), no, "a press in another page");
    click(&page);
    click(&other);
    assert_eq!(says(&page), no, "a press here, and then one elsewhere");
    click(&page);
    app.press(main, 300, 420);
    assert_eq!(says(&page), no, "a press here, and then one in Combine");
    click(&page);
    assert_eq!(says(&page), yes, "a press here again");
    old();
    wheel(app, &page);
    points(app, &page, (150, 220));
    app.wait(SOON);
    assert_eq!(says(&page), no, "a scroll and a move");

    // Keys, while it has the keyboard.
    click(&page);
    app.js(
        &page,
        "window.repeats = 0;
         addEventListener('keydown', (event) => {
           if (event.repeat) repeats += 1;
           const end = Date.now() + 1300;
           while (event.key === 'x' && Date.now() < end);
         });",
    );
    old();
    user(&["key", "a"]);
    assert_eq!(says(&page), yes, "a key");
    old();
    // The page does nothing with it, so WebKit sends it again, after more than a gesture lasts.
    user(&["key", "x"]);
    app.js(&page, "return 0");
    app.wait(SOON);
    assert_eq!(says(&page), no, "a key that comes again");
    user(&["keydown", "ctrl"]);
    user(&["keyup", "ctrl"]);
    assert_eq!(says(&page), no, "a key that only changes others");
    user(&["keydown", "a"]);
    assert!(app.until(|| app.js(&page, "return repeats > 0") == json!(true)));
    old();
    let before = app.js(&page, "return repeats").as_u64();
    assert_eq!(says(&page), no, "a key held down");
    app.wait(SOON);
    assert!(app.js(&page, "return repeats").as_u64() > before);
    user(&["keyup", "a"]);
    assert_eq!(says(&page), no, "a key let go");
    user(&["key", "ctrl+k"]);
    assert!(has_keyboard(main));
    assert_eq!(says(&page), no, "a shortcut of Combine's");
    user(&["key", "a"]);
    assert_eq!(says(&page), no, "a key typed elsewhere");
    click(&page);
    assert_eq!(says(&page), yes, "a click just before a shortcut");
    user(&["key", "ctrl+k"]);
    assert_eq!(says(&page), no, "that click, once Combine has the keyboard");
    click(&page);
    main.grab_focus();
    assert_eq!(says(&page), no, "a click, once the keyboard is taken");

    // The document that was clicked is gone.
    click(&page);
    app.js(&page, "window.old = true; location.reload();");
    let anew = "return window.old === undefined && document.readyState === 'complete' && 'combine' in window";
    assert!(app.until(|| app.js(&page, anew) == json!(true)));
    assert_eq!(says(&page), no, "a click in the document before");

    in_front(app, &rig, &page);
}

/// The user goes to another window of the program, and a press just before counts no more. The press
/// that brings this one to the front is one in the page all the same, which carries it out.
fn in_front(app: &App, rig: &Rig, page: &WebView) {
    let window: gtk::Window = app.main.toplevel().and_downcast().expect("the window");
    app.js(page, "window.clicks = 0; onclick = () => { clicks += 1; }");
    let other = gtk::Window::new(gtk::WindowType::Toplevel);
    other.set_default_size(60, 60);
    let mut slow = 0;
    loop {
        // It counts at least until `GESTURE` from here.
        let began = Instant::now();
        app.press(page, HERE.0, HERE.1);
        let before = selects(app, rig, page);
        other.show();
        assert!(app.until(|| !window.is_active() && other.is_active()));
        let heard = selects(app, rig, page);
        if began.elapsed() < GESTURE {
            assert_eq!(before, "yes", "a press");
            assert_eq!(heard, "no_gesture", "a press, and then another window");
            break;
        }
        // It would be too long ago by itself, which shows nothing.
        slow += 1;
        assert!(slow < 20, "the other window comes too late");
        other.hide();
        assert!(app.until(|| window.is_active()));
    }
    other.move_(0, 0);
    app.js(page, "clicks = 0");
    app.wait(SOON);
    app.press(page, 300, 200);
    assert_eq!(selects(app, rig, page), "yes", "a window behind another");
    assert_eq!(app.js(page, "return clicks"), json!(1));
    // SAFETY: nothing uses it after this.
    unsafe { other.destroy() };
    assert!(app.until(|| window.is_active()));
}

/// As a page's `Date.now()`.
fn now() -> f64 {
    let since = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH);
    since.expect("a time after 1970").as_secs_f64() * 1000.0
}

/// The page asks as soon as it hears of a press or a key, and the app has noted it by then. Each ask
/// uses up what it came after, so none passes for the one before.
pub fn input_is_noted_before_the_page_hears_it(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let (page, _other) = beside(app, &rig);
    stand_in(app);
    app.js(
        &page,
        &format!("onmousedown = onkeydown = () => {{ window.asked = Date.now(); {ASKS} }}; window.did = null;"),
    );
    let (x, y) = app.on_screen(&page, HERE.0, HERE.1);
    app.user(&["mousemove", &x.to_string(), &y.to_string()]);
    for does in [["click", "1"], ["key", "a"]] {
        let (mut told, mut slow) = (0, 0);
        while told < 20 {
            // A page may ask only so often in a second.
            app.wait(SOON);
            app.js(&page, "window.did = null");
            let began = now();
            app.user(&does);
            let heard = did(app, &rig, &page);
            let asked = app.js(&page, "return asked").as_f64().expect("a time");
            let took = Duration::from_secs_f64((asked - began).max(0.0) / 1000.0);
            if heard != "yes" && took > GESTURE {
                // The page heard of it so late that it was too long ago, which shows nothing.
                slow += 1;
                assert!(slow < 20, "{does:?}: the page is slow, last {took:?}");
                continue;
            }
            told += 1;
            assert_eq!(heard, "yes", "{does:?}, {told}, after {took:?}");
            assert_eq!(asks(app, &rig, &page), "no_gesture", "{does:?}, {told}");
        }
        println!("{does:?}: noted {told} times, the page was too slow {slow} times");
    }
}

/// The request box is filled for the page the user is in, and takes the keyboard from no other.
pub fn a_filled_box_gets_the_keyboard(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let (page, other) = beside(app, &rig);
    stand_in(app);
    app.press(&page, HERE.0, HERE.1);
    assert!(app.until(|| has_keyboard(&page)));
    app.js(&page, ASKS);
    let asked = rig.event("items", |state| matches!(state, PageState::Ask { .. }));
    let PageState::Ask {
        by,
        call,
        label,
        text,
    } = asked
    else {
        unreachable!()
    };
    assert_eq!((&*label, &*text), ("save", "calls"));
    let hand_over = || {
        rig.service.unfocus(page_ref("items"), 1, ViewId(by.view));
        app.wait(SOON);
    };
    // The user went on to another page meanwhile.
    app.press(&other, HERE.0, HERE.1);
    assert!(app.until(|| has_keyboard(&other)));
    hand_over();
    assert!(has_keyboard(&other), "it was taken from another page");
    app.press(&page, HERE.0, HERE.1);
    assert!(app.until(|| has_keyboard(&page)));
    hand_over();
    assert!(app.until(|| has_keyboard(&app.main)), "the box has no keys");
    // As after any page that gave it up, the user types there.
    app.js(&app.main, "document.querySelector('textarea').focus()");
    app.user(&["key", "a"]);
    assert!(app.until(|| terminal(app) == json!(["a"])));
    rig.service
        .acted(page_ref("items"), 1, ViewId(by.view), call, Ok(()));
    assert!(app.until(|| app.js(&page, "return did") == json!("yes")));
}

/// An agent reads and uses a plugin's page. What it does counts as the user's input only in a copy
/// of its own, where it changes nothing outside.
pub fn an_agents_input_counts_in_its_copy_alone(app: &App, _: &Net, dir: &Path) {
    const SHOWN: PageTarget = PageTarget::Shown;
    const TEST: PageTarget = PageTarget::Test;
    let rig = Rig::new(app, dir);
    let times = Times {
        leave_alone: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = &rig.copies(dir, times);
    let (page, _other) = beside(app, &rig);
    stand_in(app);
    let done = |run: u64, target: PageTarget, steps: Vec<PageStep>| {
        let all = u32::try_from(steps.len()).unwrap();
        ask_for(&rig, run, 9, "items", PageTask::Act { target, steps });
        let report = copies.report(app, run).0;
        assert_eq!((report.steps_done, &report.problem), (Some(all), &None));
        report
    };
    // Both ways a page asks, at any input.
    let tries = "window.got = [];
        window.tries = async () => {
          const code = (asked) => asked.then(() => 'yes', (error) => error.code);
          got.push([await code(combine.selection.set('picked', 'own')),
            await code(combine.ask({ label: 'save the calls', text: '' }))]);
        };
        document.querySelector('button').onclick = document.querySelector('input').onkeydown = tries;";
    let field = PageStep::Click {
        at: PageAt::Point { x: 110, y: 18 },
    };
    rig.give("items", 1, r#"{"items":["a"]}"#);
    says_selected(&rig, "7");
    let has = "return [combine.data.value?.items, combine.selection.get('picked')];";
    assert!(app.until(|| app.js(&page, has) == json!([["a"], 7])));
    app.js(&page, tries);

    // Right after the user, whose press counted until the agent took the page.
    ask_for(&rig, 1, 9, "items", read_all(SHOWN));
    let read = copies.report(app, 1).0;
    assert!(read.view.is_some_and(|view| view.text.contains("Go on")));
    app.press(&page, HERE.0, HERE.1);
    assert_eq!(selects(app, &rig, &page), "yes");
    says_selected(&rig, "7");
    app.wait(Duration::from_millis(1_100));
    done(2, SHOWN, vec![press("Go on"), field, hit("a"), write("b")]);
    let none = json!(["no_gesture", "no_gesture"]);
    let got = app.js(&page, "return got");
    let got = got.as_array().expect("tries");
    assert!(
        got.len() >= 2 && got.iter().all(|one| *one == none),
        "{got:?}"
    );

    ask(&rig, 3, 9, "items", USUAL);
    copies.report(app, 3);
    let own = copy(app);
    assert_eq!(app.js(&own, has), json!([["a"], 7]));
    app.js(&own, tries);
    app.js(&own, "return tries()");
    assert_eq!(app.js(&own, "return got.splice(0)"), json!([none]));
    let report = done(4, TEST, vec![press("Go on")]);
    let in_copy = json!(["yes", "copy"]);
    assert!(app.until(|| app.js(&own, "return got.length") == json!(1)));
    assert_eq!(app.js(&own, "return got.splice(0)"), json!([in_copy]));
    let said = |text: &str| report.console.iter().any(|line| line.text.contains(text));
    assert!(said("in this copy only"), "{:?}", report.console);
    assert!(said("save the calls"), "{:?}", report.console);
    assert_eq!(app.js(&own, has), json!([["a"], "own"]));
    // A while later a key counts anew.
    app.wait(GESTURE + SOON);
    app.js(&own, "return tries()");
    assert_eq!(app.js(&own, "return got.splice(0)"), json!([none]));
    app.js(&own, "document.querySelector('input').focus()");
    done(5, TEST, vec![hit("a")]);
    assert!(app.until(|| app.js(&own, "return got.length") == json!(1)));
    assert_eq!(app.js(&own, "return got.splice(0)"), json!([in_copy]));
    // One that is refused counts for nothing. The page asks all the time, so it would tell.
    app.js(
        &own,
        "window.heard = [];
         setInterval(() => combine.selection.set('picked', 'own')
           .then(() => heard.push('yes'), (error) => heard.push(error.code)), 200);",
    );
    let hears = |step: PageStep, run: u64, steps: u32| {
        app.wait(GESTURE + SOON);
        app.js(&own, "heard.length = 0");
        let (target, all) = (TEST, vec![step]);
        ask_for(&rig, run, 9, "items", PageTask::Act { target, steps: all });
        let report = copies.report(app, run).0;
        assert_eq!(report.steps_done, Some(steps), "{report:?}");
        app.wait(GESTURE);
        let heard = app.js(&own, "return heard");
        let heard = heard.as_array().expect("answers");
        assert!(heard.len() > 1, "{heard:?}");
        let yes = json!("yes");
        assert!(heard.iter().all(|one| *one == yes || one == "no_gesture"));
        (heard.contains(&yes), report.problem)
    };
    let (settings, keys) = others_keys();
    let (refused, _) = hears(hit("Control+y"), 6, 0);
    settings.set_gtk_key_theme_name(None);
    gtk::StyleContext::remove_provider_for_screen(&screen(), &keys);
    assert!(!refused);
    assert_eq!(hears(hit("b"), 7, 1), (true, None));
    // Nor does a text that the field doesn't take any more when it comes, and the agent is told.
    assert_eq!(hears(write("c"), 8, 1), (true, None));
    let written = "const field = document.querySelector('input'); return field.value;";
    let before = app.js(&own, written);
    app.js(
        &own,
        "const field = document.querySelector('input');
         field.onselect = () => { field.readOnly = true; };",
    );
    let at = None;
    let (text, clear) = ("d".to_owned(), true);
    let (counted, problem) = hears(PageStep::Type { at, text, clear }, 9, 0);
    assert!(!counted);
    let problem = problem.expect("a reason");
    assert!(problem.contains("didn't take the text"), "{problem}");
    assert_eq!(app.js(&own, written), before);
    // The user's page has heard of none of it.
    assert_eq!(app.js(&page, has), json!([["a"], 7]));
}

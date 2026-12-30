//! A plugin's own page (#554), which goes the same way as any page and may reach nothing at all.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use combine_app::pages::address::PageRef;
use combine_app::pages::drive::Times;
use combine_app::pages::engine::{Place, ViewId, GESTURE};
use combine_app::pages::service::PageState;
use combine_protocol::{PageAt, PageStep, PageTarget, PageTask};
use objc2_app_kit::{
    NSEventModifierFlags, NSEventType, NSWindow, NSWindowDidResignKeyNotification,
};
use objc2_foundation::NSNotificationCenter;
use objc2_web_kit::WKWebView;
use serde_json::json;

use super::app::{key, page_ref, App, Rig};
use super::cases::js;
use super::drives::copy;
use super::net::Https;
use super::own::wheel;
use super::pages::net::Net;
use super::pages::runs::{ask, ask_for, USUAL};
use super::reach::held_to;
use super::window::{click, mouse, press_key, stand_in};

const EMPTY: &str = "<!doctype html><title>page</title><body>page";

pub fn a_plugin_page_reaches_nothing(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    // The network, in all the ways that `only_named_sites` sees without rules.
    held_to(
        app,
        &rig,
        &Net::new(dir),
        &Https::new(),
        "net",
        &[],
        |files| {
            rig.put_plugins("net", "one", files);
        },
    );

    // Combine itself, a file, and another plugin's page.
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
            const names = Object.getOwnPropertyNames(window)
              .filter((name) => /tauri|^ipc$|^isTauri$/i.test(name));
            const handlers = ["ipc", "tauri", "external"]
              .filter((name) => window.webkit?.messageHandlers?.[name]);
            const reached = [];
            for (const url of ["{other}/own.js", "tauri://localhost/", "ipc://localhost/hosts_snapshot",
              "asset://localhost/etc/hosts", "file:///etc/hosts", "http://ipc.localhost/x"]) {{
              const got = await tried(() => fetch(url).then(() => "yes"));
              if (!got.startsWith("no")) reached.push("fetch " + url);
              if (!(await load(url)).startsWith("no")) reached.push("script " + url);
            }}
            return {{ names, handlers, reached, own: await load("own.js") }};"#,
            other = key("other").origin()
        ),
    );
    let nothing = json!({"names": [], "handlers": [], "reached": [], "own": "yes"});
    assert_eq!(found, nothing);
    js(app, &page, "location.href = 'file:///etc/hosts';");
    js(app, &page, "location.href = 'tauri://localhost/';");
    js(
        app,
        &page,
        "localStorage.mine = 'items'; document.title = 'still here';",
    );
    let title = "still here".to_owned();
    let still = PageState::Title { title };
    rig.event("items", |state| *state == still);
    let theirs = js(app, &other, "return localStorage.mine ?? null;");
    assert_eq!(theirs, json!(null));
    assert_eq!(app.main_asked.load(Ordering::Relaxed), 0);

    // Installed again with the same files, its view is another one.
    rig.put_plugins("items", "two", &files);
    rig.event("items", |state| matches!(state, PageState::Loading { .. }));
    let anew = rig.loaded("items");
    assert_eq!(js(app, &anew, "return document.title;"), json!("page"));
}

pub fn a_plugin_page_draws_its_data(app: &App, dir: &Path) {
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
    // Nobody said yet what is selected, so it doesn't hear that nothing is.
    let picked = "return String(combine.selection.get('picked'));";
    assert_eq!(js(app, &page, picked), json!("undefined"));
    rig.give("items", 2, r#"{"items":["a","b"]}"#);
    let second = r#"
        while (combine.data.at !== 2) await new Promise((done) => setTimeout(done, 20));
        combine.refresh();
        combine.data.value = null;
        return [heard.at(-1), combine.data.value?.items ?? null, Object.isFrozen(combine.data)];"#;
    let told = js(app, &page, second);
    assert_eq!(told, json!([2, ["a", "b"], true]));
    assert!(app.until(|| rig.saved.refreshed.load(Ordering::Relaxed) == 1));

    // A result and a selection that come while the engine still makes the view, which can't happen before this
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
    let comes = |page: &WKWebView| app.until(|| app.js(page, picked) == json!("5"));
    assert!(comes(&early) && comes(&page));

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
fn selects(app: &App, rig: &Rig, page: &WKWebView) -> String {
    static VALUES: AtomicU64 = AtomicU64::new(10);
    let number = VALUES.fetch_add(1, Ordering::Relaxed);
    let set = format!("combine.selection.set('picked', {number})");
    let has = format!("combine.selection.get('picked') === {number}");
    comes_of(app, rig, page, &set, &has)
}

/// The same of any call, which the window does as soon as it hears of it. `has` is what is true then.
fn comes_of(app: &App, rig: &Rig, page: &WKWebView, call: &str, has: &str) -> String {
    app.js(
        page,
        &format!(
            "window.did = null;
             {call}.then(
               () => {{ did = {has} ? 'yes' : 'old'; }},
               (error) => {{ did = error.code ?? error.name; }});"
        ),
    );
    let mut did = json!(null);
    assert!(app.until(|| {
        for told in rig.told("items") {
            if let PageState::Ask { by, call, .. } = &told {
                rig.service
                    .acted(page_ref("items"), 1, ViewId(by.view), *call, Ok(()));
            }
            if let PageState::Select {
                by, call, value, ..
            } = told
            {
                says_selected(rig, &value.expect("a value"));
                rig.service
                    .acted(page_ref("items"), 1, ViewId(by.view), call, Ok(()));
            }
        }
        did = app.js(page, "return window.did");
        did != json!(null)
    }));
    did.as_str().expect("an outcome").to_owned()
}

/// What a copy that nobody clicked in hears when it selects something.
fn selects_in_copy(app: &App, own: &WKWebView) -> serde_json::Value {
    let set = "return combine.selection.set('picked', 2).then(() => 'yes', (error) => error.code);";
    js(app, own, set)
}

/// AppKit's word that a window doesn't have the keyboard any more. No window here ever has it.
fn lost_keyboard(window: &NSWindow) {
    // SAFETY: the notification goes with the window it is of, as AppKit's own does.
    unsafe {
        NSNotificationCenter::defaultCenter()
            .postNotificationName_object(NSWindowDidResignKeyNotification, Some(window));
    }
}

/// Each line of the table in SPEC.md, "The user's input in a page".
pub fn what_counts_as_the_users_input(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        leave_alone: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = rig.copies(dir, times);
    let files = [("index.html", "<!doctype html><button>Go on</button><input>")];
    rig.put_plugins("items", "one", &files);
    rig.put_plugins("other", "one", &files);
    let page = rig.shown("items");
    let other = rig.shown("other");
    // Beside each other. The window's points are counted from its lower edge.
    let beside = Place {
        x: 440.0,
        y: 30.0,
        width: 180.0,
        height: 300.0,
        under: false,
    };
    rig.service.place(page_ref("other"), 1, beside);
    app.wait(SOON);
    let (here, there) = ((200.0, 250.0), (530.0, 250.0));
    let none = NSEventModifierFlags::empty();
    let says = |page: &WKWebView| selects(app, &rig, page);
    let old = || app.wait(GESTURE + SOON);
    let (yes, no) = ("yes", "no_gesture");

    // Without the user, and by a press that only brings the window to the front.
    assert_eq!(says(&page), no, "by itself");
    click(app, here.0, here.1);
    assert_eq!(says(&page), no, "a window behind another");
    app.as_key(|| {
        stand_in(app);
        mouse(app, NSEventType::LeftMouseDown, here.0, here.1);
        app.wait(SOON);
        assert_eq!(says(&page), yes, "a press");
        assert_eq!(says(&page), yes, "a selection doesn't use it up");
        let asks = || {
            let ask = "combine.ask({ label: 'save', text: 'calls' })";
            comes_of(app, &rig, &page, ask, "true")
        };
        assert_eq!((&*asks(), &*asks()), (yes, no), "a request does");
        assert_eq!(says(&page), no, "also for a selection");
        mouse(app, NSEventType::LeftMouseUp, here.0, here.1);
        old();
        mouse(app, NSEventType::LeftMouseDown, here.0, here.1);
        app.wait(SOON);
        assert_eq!(says(&page), yes, "another press");
        old();
        assert_eq!(says(&page), no, "a press a while ago");
        // The release starts the second again, also outside the page.
        mouse(app, NSEventType::LeftMouseUp, there.0, there.1);
        app.wait(SOON);
        assert_eq!(says(&page), yes, "its release");
        old();
        mouse(app, NSEventType::LeftMouseDown, there.0, there.1);
        mouse(app, NSEventType::LeftMouseUp, here.0, here.1);
        app.wait(SOON);
        assert_eq!(says(&page), no, "a press in another page");
        click(app, here.0, here.1);
        click(app, there.0, there.1);
        assert_eq!(says(&page), no, "a press here, and then one elsewhere");
        click(app, here.0, here.1);
        assert_eq!(says(&page), yes, "a press here again");
        old();
        wheel(app, here.0, here.1);
        mouse(app, NSEventType::MouseMoved, here.0, here.1);
        app.wait(SOON);
        assert_eq!(says(&page), no, "a scroll and a move");

        // Keys, while it has the keyboard.
        click(app, here.0, here.1);
        old();
        press_key(app, "a", 0, none, false);
        app.wait(SOON);
        assert_eq!(says(&page), yes, "a key");
        old();
        press_key(app, "a", 0, none, true);
        app.wait(SOON);
        assert_eq!(says(&page), no, "a key held down");
        press_key(app, "k", 40, NSEventModifierFlags::Command, false);
        app.wait(SOON);
        assert_eq!(says(&page), no, "a shortcut of Combine's");
        press_key(app, "a", 0, none, false);
        app.wait(SOON);
        assert_eq!(says(&page), no, "a key typed elsewhere");
        click(app, here.0, here.1);
        assert_eq!(says(&page), yes, "a click just before a shortcut");
        // Combine uses the key, so WebKit doesn't send it again.
        let main = app.main_view();
        app.js(
            &main,
            "window.used = 0;
             window.onkeydown = (event) => {
               if (event.metaKey && event.key === 'k') { used += 1; event.preventDefault(); }
             };",
        );
        press_key(app, "k", 40, NSEventModifierFlags::Command, false);
        assert!(app.until(|| app.js(&main, "return used") == json!(1)));
        assert_eq!(says(&page), no, "that click, once Combine has the keyboard");
        click(app, here.0, here.1);
        // SAFETY: a plain window, which is never shown or closed.
        let other = unsafe { NSWindow::new(app.mtm) };
        lost_keyboard(&other);
        assert_eq!(says(&page), yes, "a click, and another window loses it");
        click(app, here.0, here.1);
        lost_keyboard(&app.window);
        assert_eq!(says(&page), no, "a click, and then another window");

        // It has what it selected also when it asks for nothing just then, having asked too much.
        click(app, here.0, here.1);
        app.js(&page, "for (let n = 0; n < 40; n += 1) combine.load().catch(() => {});");
        says_selected(&rig, "0");
        let mut comes = String::new();
        assert!(app.until(|| {
            press_key(app, "a", 0, none, false);
            comes = selects(app, &rig, &page);
            comes != "too_many"
        }));
        assert_eq!(comes, yes, "between two questions");
        old();

        // The document that was clicked is gone.
        mouse(app, NSEventType::LeftMouseDown, here.0, here.1);
        mouse(app, NSEventType::LeftMouseUp, here.0, here.1);
        app.js(&page, "window.old = true; location.reload();");
        assert!(app.until(|| {
            let anew = "return window.old === undefined && document.readyState === 'complete' && 'combine' in window";
            app.js(&page, anew) == json!(true)
        }));
        assert_eq!(says(&page), no, "a click in the document before");
        old();
    });

    // An agent's input, in the page the user has open and in a copy of its own.
    let text = "Go on".to_owned();
    let at = PageAt::Text { text };
    let act = |target| PageTask::Act {
        target,
        steps: vec![PageStep::Click { at: at.clone() }],
    };
    app.js(
        &page,
        "document.querySelector('button').onclick = () => {
           window.did = null;
           combine.selection.set('picked', 1).then(() => { did = 'yes'; }, (error) => { did = error.code; });
         };",
    );
    ask_for(&rig, 1, 9, "items", act(PageTarget::Shown));
    assert_eq!(copies.report(app, 1).0.steps_done, Some(1));
    assert_eq!(
        app.js(&page, "return window.did"),
        json!(no),
        "an agent's click"
    );
    rig.give("items", 1, r#"{"items":["a"]}"#);
    ask(&rig, 2, 9, "items", USUAL);
    copies.report(app, 2);
    let own = copy(app);
    // It has the data that the user's page has, and selects for itself alone.
    let has = "return [combine.data.value?.items, combine.selection.get('picked')];";
    let users = app.js(&page, "return combine.selection.get('picked')");
    assert!(users.is_number(), "{users}");
    assert_eq!(app.js(&own, has), json!([["a"], users]));
    app.js(
        &own,
        "const own = (error) => { window.did = error?.code ?? combine.selection.get('picked'); };
         document.querySelector('button').onclick = () => combine.selection.set('picked', 'own').then(own, own);",
    );
    assert_eq!(selects_in_copy(app, &own), json!("no_gesture"));
    ask_for(&rig, 3, 9, "items", act(PageTarget::Test));
    let (report, _) = copies.report(app, 3);
    assert_eq!(app.js(&own, "return window.did"), json!("own"));
    let said = |text: &str| report.console.iter().any(|line| line.text.contains(text));
    assert!(said("in this copy only"), "{:?}", report.console);
    assert_eq!(
        app.js(&page, "return combine.selection.get('picked')"),
        users
    );
    assert_eq!(js(app, &other, "return window.did ?? null"), json!(null));

    // A text counts there as the field takes it, and one that it doesn't take any more when it comes
    // counts for nothing. The page asks all the time, so it would tell.
    app.js(
        &own,
        "window.heard = [];
         document.querySelector('input').focus();
         setInterval(() => combine.selection.set('picked', 'own')
           .then(() => heard.push('yes'), (error) => heard.push(error.code)), 200);",
    );
    let hears = |text: &str, run: u64, steps: u32| {
        old();
        app.js(&own, "heard.length = 0");
        let step = PageStep::Type {
            text: text.to_owned(),
            at: None,
            clear: true,
        };
        let (target, all) = (PageTarget::Test, vec![step]);
        ask_for(&rig, run, 9, "items", PageTask::Act { target, steps: all });
        let report = copies.report(app, run).0;
        assert_eq!(report.steps_done, Some(steps), "{report:?}");
        app.wait(GESTURE);
        let heard = app.js(&own, "return heard");
        let heard = heard.as_array().expect("answers");
        assert!(heard.len() > 1, "{heard:?}");
        assert!(heard.iter().all(|one| *one == yes || *one == no));
        (heard.contains(&json!(yes)), report.problem)
    };
    let written = "return document.querySelector('input').value";
    assert_eq!(hears("c", 4, 1), (true, None));
    assert_eq!(app.js(&own, written), json!("c"));
    app.js(
        &own,
        "const field = document.querySelector('input');
         field.onselect = () => { field.readOnly = true; };",
    );
    let (counted, problem) = hears("d", 5, 0);
    assert!(!counted);
    let problem = problem.expect("a reason");
    assert!(problem.contains("didn't take the text"), "{problem}");
    assert_eq!(app.js(&own, written), json!("c"));
}

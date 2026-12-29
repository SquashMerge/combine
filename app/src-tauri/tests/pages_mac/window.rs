//! A page in Combine's window: its place, who has the keyboard, and how it ends. The events are
//! made here and given to this program alone; its window only says that it has the keyboard.

use std::path::Path;
use std::time::Duration;

use combine_app::pages::engine::Place;
use combine_app::pages::service::PageState;
use objc2::rc::Retained;
use objc2::{msg_send, sel};
use objc2_app_kit::{NSEvent, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSProcessInfo, NSSize, NSString};
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{page_ref, App, Rig};

pub const MOMENT: Duration = Duration::from_millis(400);

/// Whether `view`, or a view in it, gets the keys.
pub fn has_keyboard(app: &App, view: &WKWebView) -> bool {
    app.window
        .firstResponder()
        .and_then(|first| first.downcast::<NSView>().ok())
        .is_some_and(|first| first.isDescendantOf(view))
}

fn now() -> f64 {
    NSProcessInfo::processInfo().systemUptime()
}

/// Presses a key and lets it go.
pub fn key(app: &App, typed: &str, code: u16, flags: NSEventModifierFlags) {
    press_key(app, typed, code, flags, false);
    app.wait(MOMENT);
}

/// The same, at once. `held`: it was down already.
pub fn press_key(app: &App, typed: &str, code: u16, flags: NSEventModifierFlags, held: bool) {
    let typed = NSString::from_str(typed);
    for kind in [NSEventType::KeyDown, NSEventType::KeyUp] {
        let event =
            NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
                kind,
                NSPoint::new(0.0, 0.0),
                flags,
                now(),
                app.window.windowNumber(),
                None,
                &typed,
                &typed,
                held && kind == NSEventType::KeyDown,
                code,
            );
        app.send(&event.expect("a key event"));
    }
}

/// Clicks a point of the window, counted from its lower edge as the window does.
pub fn click(app: &App, x: f64, y: f64) {
    for kind in [NSEventType::LeftMouseDown, NSEventType::LeftMouseUp] {
        mouse(app, kind, x, y);
    }
    app.wait(MOMENT);
}

/// One event of the mouse, without the wait.
pub fn mouse(app: &App, kind: NSEventType, x: f64, y: f64) {
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        NSPoint::new(x, y),
        NSEventModifierFlags::empty(),
        now(),
        app.window.windowNumber(),
        None,
        0,
        1,
        1.0,
    );
    app.send(&event.expect("a mouse event"));
}

/// Combine's own page as a tile with a terminal beside one with a page: a tab, and a terminal that
/// is typed in.
pub fn stand_in(app: &App) {
    let main = app.main_view();
    app.js(
        &main,
        r#"document.body.innerHTML = '<button role="tab">p</button><textarea></textarea>';
        window.got = [];
        document.querySelector("textarea").onkeydown = (event) => got.push(event.key);
        document.querySelector("textarea").focus();"#,
    );
    app.window.makeFirstResponder(Some(&main));
}

/// The page has ended while the user typed in it. Whatever they go on typing, and Enter, gets to no
/// terminal, whether the tile has moved the focus to the page's tab yet or not.
pub fn types_nowhere(app: &App, why: &str) {
    let main = app.main_view();
    assert!(app.until(|| has_keyboard(app, &main)), "{why}");
    let none = NSEventModifierFlags::empty();
    key(app, "x", 7, none);
    key(app, "\r", 36, none);
    assert_eq!(terminal(app), json!([]), "{why}: the terminal was typed in");
    assert_eq!(
        app.js(&main, "return document.querySelector('textarea').value"),
        json!(""),
        "{why}"
    );
}

/// What the terminal's stand-in in Combine's own page got.
pub fn terminal(app: &App) -> Value {
    app.js(&app.main_view(), "return window.got")
}

const PLACE: Place = Place {
    x: 20.0,
    y: 30.0,
    width: 400.0,
    height: 300.0,
    under: false,
};

pub fn in_its_place(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", "<title>p</title>")]);
    let page = rig.shown("p");
    let main = app.main_view();
    let above = || {
        let views = app.window.contentView().expect("a view").subviews();
        let at = |view: &WKWebView| {
            let view: &NSView = view;
            views.iter().position(|one| std::ptr::eq(&*one, view))
        };
        at(&page) > at(&main)
    };
    assert!(above());
    // Under Combine's page, which is seen through, and back.
    for under in [true, false, true] {
        rig.service
            .place(page_ref("p"), 1, Place { under, ..PLACE });
        assert!(app.until(|| above() != under), "under: {under}");
    }
    // SAFETY: a private getter, asked for only where it is.
    let paints = unsafe {
        main.respondsToSelector(sel!(_drawsBackground)) && msg_send![&*main, _drawsBackground]
    };
    assert!(!paints, "Combine's page paints its background");
    // The page keeps its distance from the window's top edge when the window's size changes.
    let from_top = || {
        let frame = page.frame();
        let height = app
            .window
            .contentView()
            .expect("a view")
            .frame()
            .size
            .height;
        height - frame.origin.y - frame.size.height
    };
    assert!((from_top() - 30.0).abs() < 1.0, "{}", from_top());
    app.window.setContentSize(NSSize::new(700.0, 600.0));
    app.wait(MOMENT);
    let (after, width) = (from_top(), page.frame().size.width);
    app.window.setContentSize(NSSize::new(640.0, 480.0));
    assert!((after - 30.0).abs() < 1.0, "{after}");
    assert!((width - 400.0).abs() < 1.0, "{width}");
    rig.service.show(page_ref("p"), 1, false);
    assert!(app.until(|| page.isHidden()));
}

const GREEDY: &str = r#"<!doctype html><input id="i" autofocus><script>
  window.got = [];
  addEventListener("keydown", (event) => {
    got.push(event.key);
    if (event.key === "Escape" && window.uses) event.preventDefault();
  });
  setInterval(() => { if (!window.calm) { window.focus(); document.getElementById("i").focus(); } }, 20);
</script>"#;

pub fn never_takes_the_keyboard(app: &App, dir: &Path) {
    app.as_key(|| keyboard(app, dir));
}

fn keyboard(app: &App, dir: &Path) {
    let main = app.main_view();
    let rig = Rig::new(app, dir);
    app.js(
        &main,
        r#"document.body.innerHTML = "<textarea></textarea>";
        window.got = [];
        document.querySelector("textarea").onkeydown = (event) => got.push(event.key);
        window.combine = [];
        document.addEventListener("keydown", (event) => { if (event.metaKey) combine.push(event.key); });
        document.querySelector("textarea").focus();"#,
    );
    app.window.makeFirstResponder(Some(&main));
    let none = NSEventModifierFlags::empty();
    let command = NSEventModifierFlags::Command;

    // It opens, reloads and calls focus() all the time, while a terminal is typed in.
    rig.put("p", &[], &[("index.html", GREEDY)]);
    rig.put("q", &[], &[("index.html", GREEDY)]);
    rig.shown("p");
    app.wait(MOMENT);
    assert!(has_keyboard(app, &main), "an opened page took the keyboard");
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    app.wait(MOMENT);
    assert!(
        has_keyboard(app, &main),
        "a reloaded page took the keyboard"
    );
    key(app, "a", 0, none);
    assert_eq!(terminal(app), json!(["a"]));
    assert_eq!(app.js(&page, "return got"), json!([]));

    // A press gives it the keyboard, and another page can't take it from there.
    click(app, 200.0, 250.0);
    rig.event("p", |state| *state == PageState::Pressed);
    assert!(has_keyboard(app, &page), "a pressed page has no keyboard");
    let other = rig.shown("q");
    app.wait(MOMENT);
    assert!(has_keyboard(app, &page), "another page took the keyboard");
    rig.service.drop_page(page_ref("q"), 1);
    assert!(app.until(|| app.views().len() == 1));
    drop(other);
    app.js(&page, "window.calm = true; got.length = 0");
    key(app, "b", 11, none);
    assert_eq!(app.js(&page, "return got"), json!(["b"]));
    assert_eq!(terminal(app), json!(["a"]));

    // Combine's shortcut comes to Combine, with the keyboard.
    key(app, "k", 40, command);
    assert_eq!(app.js(&main, "return combine"), json!(["k"]));
    assert_eq!(app.js(&page, "return got"), json!(["b"]));
    assert!(
        has_keyboard(app, &main),
        "a shortcut left the keyboard there"
    );

    // By key: into the page as Combine asks, and out with Escape, unless the page uses it.
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(app, &page)));
    app.js(&page, "window.uses = true");
    key(app, "\u{1b}", 53, none);
    assert!(has_keyboard(app, &page), "Escape was the page's");
    app.js(&page, "window.uses = false");
    key(app, "\u{1b}", 53, none);
    rig.event("p", |state| *state == PageState::Left);
    assert!(has_keyboard(app, &main), "Escape left the keyboard there");
    let escapes = app.js(&page, "return got.filter((key) => key === 'Escape').length");
    assert_eq!(escapes, json!(2));
    assert_eq!(terminal(app), json!(["a"]));

    // Hidden, or gone, it has the keyboard no more, and the terminal that had the focus before gets
    // nothing of what the user goes on typing.
    stand_in(app);
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(app, &page)));
    rig.service.show(page_ref("p"), 1, false);
    types_nowhere(app, "a hidden page");
    rig.service.show(page_ref("p"), 1, true);
    stand_in(app);
    // With the focus at the page's tab, as the tile puts it at the press, it stays there.
    app.js(&main, "document.querySelector('[role=tab]').focus()");
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(app, &page)));
    drop(page);
    rig.service.drop_page(page_ref("p"), 1);
    assert!(app.until(|| app.views().is_empty()));
    types_nowhere(app, "a page that is gone");
    let at = app.js(&main, "return document.activeElement.getAttribute('role')");
    assert_eq!(at, json!("tab"));
    // Pressed again, the terminal is typed in as ever.
    app.js(&main, "document.querySelector('textarea').focus()");
    key(app, "c", 8, none);
    assert_eq!(terminal(app), json!(["c"]));
}

pub fn revoked_means_gone(app: &App, dir: &Path) {
    app.as_key(|| {
        let main = app.main_view();
        let rig = Rig::new(app, dir);
        stand_in(app);
        for (panel, visible) in [("used", true), ("hidden", false)] {
            rig.put(panel, &["*"], &[("index.html", "<input autofocus>")]);
            drop(rig.shown(panel));
            rig.service.show(page_ref(panel), 1, visible);
        }
        // In use: it has the keyboard, and lies under a menu.
        rig.service.focus(page_ref("used"), 1);
        rig.service.place(
            page_ref("used"),
            1,
            Place {
                under: true,
                ..PLACE
            },
        );
        assert!(app.until(|| !has_keyboard(app, &main)));
        for (panel, left) in [("used", 1), ("hidden", 0)] {
            rig.revoke(panel);
            rig.event(panel, |state| *state == PageState::NotAllowed);
            assert!(app.until(|| app.views().len() == left), "{panel} is there");
        }
        types_nowhere(app, "a revoked page");
        // Reloading brings back nothing that isn't allowed.
        rig.service.reload(page_ref("used"), 1);
        app.wait(MOMENT);
        assert!(app.views().is_empty());
    });
}

/// Ends the process that draws a page, as a crash does. WebKit's own call for it isn't told to the
/// app as a crash.
pub fn kill(view: &Retained<WKWebView>) {
    // SAFETY: a private getter of a number, on a live view that has it.
    let process: i32 = unsafe {
        assert!(view.respondsToSelector(sel!(_webProcessIdentifier)));
        msg_send![&**view, _webProcessIdentifier]
    };
    assert!(process > 1, "the page has no process");
    let killed = std::process::Command::new("/bin/kill")
        .args(["-9", &process.to_string()])
        .status();
    assert!(killed.is_ok_and(|status| status.success()));
}

pub fn crash_and_hang(app: &App, dir: &Path) {
    app.as_key(|| {
        let rig = Rig::new(app, dir);
        rig.put("p", &[], &[("index.html", "<title>p</title><input>")]);
        let mut page = rig.shown("p");
        // A crash is told each time, and a reload brings a new view, which works.
        for _ in 0..2 {
            stand_in(app);
            click(app, 200.0, 250.0);
            rig.event("p", |state| *state == PageState::Pressed);
            assert!(has_keyboard(app, &page));
            kill(&page);
            rig.event("p", |state| *state == PageState::Crashed);
            drop(page);
            types_nowhere(app, "a page that crashed");
            rig.service.reload(page_ref("p"), 1);
            page = rig.loaded("p");
            types_nowhere(app, "a page that started again");
            assert_eq!(app.js(&page, "return document.title"), json!("p"));
        }
        stand_in(app);
        // A page in a loop doesn't answer a press. Combine goes on, and can end it.
        app.js(&page, "setTimeout(() => { for (;;) {} }, 50)");
        app.wait(MOMENT);
        click(app, 200.0, 250.0);
        rig.event("p", |state| *state == PageState::Hangs { hangs: true });
        drop(page);
        rig.service.drop_page(page_ref("p"), 1);
        assert!(app.until(|| app.views().is_empty()));
        let main = app.main_view();
        assert_eq!(app.js(&main, "return 1"), json!(1));
        types_nowhere(app, "a page that was stopped");
    });
}

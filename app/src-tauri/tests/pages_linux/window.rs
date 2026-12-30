//! A page in Combine's window: its place, who has the keyboard, and how it ends. The mouse and the
//! keyboard are the ones of the test's own screen.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::time::{Duration, Instant};

use combine_app::pages::engine::Place;
use combine_app::pages::service::PageState;
use gtk::glib::translate::{from_glib_none, ToGlibPtr};
use gtk::glib::{self, Propagation};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{WebView, WebViewExt};

use super::app::{App, Rig};
use super::ending::kill;
use super::net::Net;
use super::pages::host::page_ref;

pub const MOMENT: Duration = Duration::from_millis(400);

/// Whether `view` gets the keys.
fn has_keyboard(view: &WebView) -> bool {
    view.has_focus()
}

pub fn key(app: &App, name: &str) {
    app.user(&["key", name]);
    app.wait(MOMENT);
}

/// The user presses keys, and they are at the window, however long the system takes.
fn keys_there(app: &App, names: &[&str]) {
    let window = app.main.toplevel().expect("the window");
    let seen = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&seen);
    let looks = window.connect_key_press_event(move |_, _| {
        count.set(count.get() + 1);
        Propagation::Proceed
    });
    for name in names {
        app.user(&["key", name]);
    }
    assert!(app.until(|| seen.get() == names.len()), "{names:?}");
    window.disconnect(looks);
}

fn press(app: &App, view: &WebView) {
    app.press(view, 200, 150);
    app.wait(MOMENT);
}

/// Combine's own page as a tile with a terminal beside one with a page: a tab, and a terminal that
/// is typed in.
pub fn stand_in(app: &App) {
    app.js(
        &app.main,
        r#"document.body.innerHTML = '<button role="tab">p</button><textarea></textarea>';
        window.got = [];
        document.querySelector("textarea").onkeydown = (event) => got.push(event.key);
        document.querySelector("textarea").focus();"#,
    );
    app.main.grab_focus();
    assert!(app.until(|| has_keyboard(&app.main)));
}

/// What the terminal's stand-in in Combine's own page got.
pub fn terminal(app: &App) -> Value {
    app.js(&app.main, "return window.got")
}

/// The page has ended while the user typed in it. Whatever they go on typing, and Enter, gets to no
/// terminal, whether the tile has moved the focus to the page's tab yet or not.
pub fn types_nowhere(app: &App, why: &str) {
    assert!(app.until(|| has_keyboard(&app.main)), "{why}");
    key(app, "x");
    key(app, "Return");
    assert_eq!(terminal(app), json!([]), "{why}: the terminal was typed in");
    let typed = app.js(&app.main, "return document.querySelector('textarea').value");
    assert_eq!(typed, json!(""), "{why}");
}

const PLACE: Place = Place {
    x: 20.0,
    y: 30.0,
    width: 400.0,
    height: 300.0,
    under: false,
};

pub fn in_its_place(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", "<title>p</title>")]);
    let page = rig.shown("p");
    let above = || {
        let views = app.ground().children();
        let at = |view: &WebView| views.iter().position(|one| one == view);
        at(&page) > at(&app.main)
    };
    assert!(above());
    let window: gtk::Window = app.main.toplevel().and_downcast().expect("the window");
    // From the window's upper left corner, and how large.
    let place = || {
        let (x, y) = page
            .translate_coordinates(&app.main, 0, 0)
            .expect("a place");
        (x, y, page.allocated_width(), page.allocated_height())
    };
    let put = |place: Place| rig.service.place(page_ref("p"), 1, place);
    // GTK draws the views by the order of their windows, and gives a press by it as well. It brings
    // them into the views' order with the next frame, and never shows one before it has.
    let on_top = |page: &WebView, main: &WebView| {
        let holds = |view: &WebView| view.window().and_then(|window| window.parent());
        let (page, main) = (
            holds(page).expect("a window"),
            holds(main).expect("a window"),
        );
        let all = page.parent().expect("the window of both").children();
        let at = |window: &gtk::gdk::Window| all.iter().position(|one| one == window);
        at(&page) < at(&main)
    };
    let frames = Rc::new(RefCell::new(Vec::new()));
    let clock = page.frame_clock().expect("the window's clock");
    let follows = {
        let (frames, page, main) = (Rc::clone(&frames), page.clone(), app.main.clone());
        let ground = app.ground();
        clock.connect_after_paint(move |_| {
            let views = ground.children();
            let at = |view: &WebView| views.iter().position(|one| one == view);
            let wanted = at(&page) > at(&main);
            frames.borrow_mut().push((wanted, on_top(&page, &main)));
        })
    };
    // Under Combine's page, which is seen through, and back. A press goes to the one on top, also
    // one that comes at once.
    for turn in 0..8 {
        let under = turn % 2 == 0;
        put(Place { under, ..PLACE });
        assert!(app.until(|| above() != under), "under: {under}");
        if turn >= 4 {
            assert!(app.until(|| on_top(&page, &app.main) != under), "{under}");
        }
        rig.told("p");
        let before = on_top(&page, &app.main);
        press(app, &page);
        let after = on_top(&page, &app.main);
        let pressed = rig.told("p").contains(&PageState::Pressed);
        assert!(pressed == before || pressed == after, "under: {under}");
        assert!(turn < 4 || pressed != under, "under: {under}");
        assert!(app.until(|| place() == (20, 30, 400, 300)), "{:?}", place());
    }
    clock.disconnect(follows);
    let frames = frames.take();
    assert!(
        !frames.is_empty() && frames.iter().all(|(wanted, is)| wanted == is),
        "{frames:?}"
    );
    let background = app.main.background_color();
    assert!(background.alpha() < 0.01, "Combine's page paints it");

    // It is cut at the window's edges, and what is left stays where it was.
    for (asked, left) in [
        ((20.0, -40.0, 400.0, 300.0), (20, 0, 400, 260)),
        ((20.0, 300.0, 400.0, 300.0), (20, 300, 400, 180)),
        ((500.0, 30.0, 400.0, 300.0), (500, 30, 140, 300)),
        ((-60.0, 30.0, 400.0, 300.0), (0, 30, 340, 300)),
        ((20.0, 30.0, 400.0, 300.0), (20, 30, 400, 300)),
    ] {
        let (x, y, width, height) = asked;
        put(Place {
            x,
            y,
            width,
            height,
            under: false,
        });
        assert!(app.until(|| place() == left), "{asked:?}: {:?}", place());
    }
    // It stays where it is when the window's size changes, and doesn't keep it from doing so.
    for size in [(700, 600), (640, 480), (300, 200), (640, 480)] {
        window.resize(size.0, size.1);
        let there = || (app.main.allocated_width(), app.main.allocated_height());
        assert!(app.until(|| there() == size), "{size:?}: {:?}", there());
        let left = (20, 30, 400.min(size.0 - 20), 300.min(size.1 - 30));
        assert!(app.until(|| place() == left), "{size:?}: {:?}", place());
    }
    rig.service.show(page_ref("p"), 1, false);
    assert!(app.until(|| !page.is_visible()));
}

/// Notes each press and each end of one in `keys`. Combine's page has it once for all cases.
const NOTES: &str = "if (window.keys === undefined) {
  for (const kind of ['keydown', 'keyup']) {
    addEventListener(kind, (event) => keys.push(kind + ' ' + event.key), true);
  }
}
window.keys = [];";

const GREEDY: &str = r#"<!doctype html><input id="i" autofocus><script>
  window.got = [];
  addEventListener("keydown", (event) => {
    got.push(event.key);
    if (event.key === "Escape" && window.uses) event.preventDefault();
  });
  setInterval(() => { if (!window.calm) { window.focus(); document.getElementById("i").focus(); } }, 20);
</script>"#;

pub fn never_takes_the_keyboard(app: &App, _: &Net, dir: &Path) {
    let main = &app.main;
    let rig = Rig::new(app, dir);
    app.js(
        main,
        r#"document.body.innerHTML = "<textarea></textarea>";
        window.got = [];
        document.querySelector("textarea").onkeydown = (event) => got.push(event.key);
        window.combine = [];
        document.addEventListener("keydown", (event) => {
          if (event.ctrlKey && event.key !== "Control") combine.push(event.code);
        });
        document.querySelector("textarea").focus();"#,
    );
    main.grab_focus();

    // It opens, reloads and calls focus() all the time, while a terminal is typed in.
    rig.put("p", &[], &[("index.html", GREEDY)]);
    rig.put("q", &[], &[("index.html", GREEDY)]);
    rig.shown("p");
    app.wait(MOMENT);
    assert!(has_keyboard(main), "an opened page took the keyboard");
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    app.wait(MOMENT);
    assert!(has_keyboard(main), "a reloaded page took the keyboard");
    key(app, "a");
    // Tab goes round in Combine's page and never into another.
    for _ in 0..3 {
        key(app, "Tab");
    }
    assert!(has_keyboard(main), "Tab led into the page");
    app.js(main, "document.querySelector('textarea').focus()");
    assert_eq!(terminal(app)[0], json!("a"));
    app.js(main, "got.length = 0");
    assert_eq!(app.js(&page, "return got"), json!([]));

    // A press gives it the keyboard, and another page can't take it from there.
    press(app, &page);
    rig.event("p", |state| *state == PageState::Pressed);
    assert!(has_keyboard(&page), "a pressed page has no keyboard");
    let other = rig.shown("q");
    app.wait(MOMENT);
    assert!(has_keyboard(&page), "another page took the keyboard");
    rig.service.drop_page(page_ref("q"), 1);
    assert!(app.until(|| app.views().len() == 1));
    drop(other);
    app.js(&page, "window.calm = true; got.length = 0");
    key(app, "b");
    assert_eq!(app.js(&page, "return got"), json!(["b"]));
    assert_eq!(terminal(app), json!([]));
    for _ in 0..3 {
        key(app, "Tab");
    }
    assert!(has_keyboard(&page), "Tab led out of the page");

    // Combine's shortcuts come to Combine, with the keyboard, and once.
    let shortcuts = [
        ("ctrl+k", "KeyK"),
        ("ctrl+comma", "Comma"),
        ("ctrl+shift+bracketleft", "BracketLeft"),
        ("ctrl+shift+bracketright", "BracketRight"),
    ];
    for (keys, code) in shortcuts {
        // Combine has it first: where the page has it already, nothing shows that this was carried
        // out, and it would take the keyboard back after the shortcut.
        main.grab_focus();
        rig.service.focus(page_ref("p"), 1);
        assert!(app.until(|| has_keyboard(&page)));
        app.js(&page, "got.length = 0");
        app.js(main, "combine.length = 0");
        key(app, keys);
        assert_eq!(app.js(main, "return combine"), json!([code]), "{keys}");
        let got = app.js(
            &page,
            "return got.filter((key) => key !== 'Control' && key !== 'Shift')",
        );
        assert_eq!(got, json!([]), "{keys}");
        let there = (page.is_focus(), main.is_focus());
        assert!(
            has_keyboard(main),
            "{keys} left the keyboard there: {there:?}"
        );
    }

    // By key: into the page as Combine asks, and out with Escape, unless the page uses it.
    app.js(
        main,
        "document.querySelector('textarea').focus(); got.length = 0",
    );
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    app.js(&page, "window.uses = true; got.length = 0");
    key(app, "Escape");
    assert!(has_keyboard(&page), "Escape was the page's");
    app.js(&page, "window.uses = false");
    key(app, "Escape");
    rig.event("p", |state| *state == PageState::Left);
    assert!(has_keyboard(main), "Escape left the keyboard there");
    assert_eq!(app.js(&page, "return got"), json!(["Escape", "Escape"]));
    assert_eq!(terminal(app), json!([]));
    // The page gets the first key after that as any other.
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    app.js(&page, "got.length = 0");
    key(app, "d");
    assert_eq!(app.js(&page, "return got"), json!(["d"]));

    // A key that a slow page has no use for comes back late. By then the user is somewhere else, and
    // it is typed nowhere, neither in Combine nor, the other way round, in a page.
    let slow = r#"addEventListener("keydown", (event) => {
        const end = Date.now() + 800;
        window.slowed = event.key;
        while (event.key === "x" && Date.now() < end);
    });"#;
    app.js(&page, slow);
    app.js(&page, "document.getElementById('i').blur(); got.length = 0");
    app.user(&["key", "x"]);
    app.user(&["key", "ctrl+k"]);
    assert!(app.until(|| has_keyboard(main)));
    app.js(
        main,
        "document.querySelector('textarea').focus(); got.length = 0",
    );
    app.wait(Duration::from_millis(1500));
    assert_eq!(app.js(&page, "return got[0]"), json!("x"));
    assert_eq!(
        terminal(app),
        json!([]),
        "a page's key was typed in Combine"
    );
    app.js(main, slow);
    app.js(main, "document.activeElement.blur()");
    app.js(
        &page,
        "document.getElementById('i').focus(); got.length = 0",
    );
    // GDK gives a key to the window, and the window to the view that has the keyboard by then. So the
    // key has to be there first: one still on its way as the user goes to the page is the page's.
    keys_there(app, &["x"]);
    rig.service.focus(page_ref("p"), 1);
    app.wait(Duration::from_millis(1500));
    assert!(has_keyboard(&page));
    assert_eq!(app.js(&page, "return got"), json!([]), "Combine's key");
    assert_eq!(app.js(main, "return window.slowed"), json!("x"));
    // Each goes on with the next key.
    key(app, "d");
    assert_eq!(app.js(&page, "return got"), json!(["d"]));
    main.grab_focus();
    app.js(
        main,
        "document.querySelector('textarea').focus(); got.length = 0",
    );
    key(app, "e");
    assert_eq!(terminal(app), json!(["e"]));

    late_after_a_round_trip(app, &rig, &page);
    late_after_another_window(app, &rig, &page);
    late_after_many_keys(app, &rig, &page);
    held_while_the_keyboard_moves(app, &rig, &page);

    // Hidden, or gone, it has the keyboard no more, and the terminal that had the focus before gets
    // nothing of what the user goes on typing.
    stand_in(app);
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    rig.service.show(page_ref("p"), 1, false);
    types_nowhere(app, "a hidden page");
    rig.service.show(page_ref("p"), 1, true);
    stand_in(app);
    // With the focus at the page's tab, as the tile puts it at the press, it stays there.
    app.js(main, "document.querySelector('[role=tab]').focus()");
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    drop(page);
    rig.service.drop_page(page_ref("p"), 1);
    assert!(app.until(|| app.views().is_empty()));
    types_nowhere(app, "a page that is gone");
    let at = app.js(main, "return document.activeElement.getAttribute('role')");
    assert_eq!(at, json!("tab"));
    // Pressed again, the terminal is typed in as ever.
    app.js(main, "document.querySelector('textarea').focus()");
    key(app, "c");
    assert_eq!(terminal(app), json!(["c"]));
}

/// A key is held in the only page, and the page goes. Combine gets neither its repeats nor its end,
/// and a new page gets none of a key held in Combine.
pub fn a_held_key_ends_with_its_page(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let main = &app.main;
    stand_in(app);
    app.js(main, NOTES);
    let typed = || {
        app.js(
            main,
            "return [keys.splice(0), document.querySelector('textarea').value]",
        )
    };
    // Its host revokes it, it is closed, and it is loaded anew.
    for turn in 0..3 {
        let name = format!("p{turn}");
        rig.put(&name, &[], &[("index.html", GREEDY)]);
        let page = rig.shown(&name);
        rig.service.focus(page_ref(&name), 1);
        assert!(app.until(|| has_keyboard(&page)));
        app.user(&["keydown", "g"]);
        app.wait(Duration::from_millis(800));
        let got = app.js(&page, "return got.length").as_u64();
        assert!(got.is_some_and(|got| got > 1), "it doesn't repeat: {got:?}");
        drop(page);
        match turn {
            0 => rig.revoke(&name),
            1 => rig.service.drop_page(page_ref(&name), 1),
            _ => rig.service.reload(page_ref(&name), 1),
        }
        assert!(app.until(|| has_keyboard(main)));
        if turn == 2 {
            rig.loaded(&name);
        } else {
            assert!(app.until(|| app.views().is_empty()));
        }
        // The user is at the terminal again before they let go.
        app.js(main, "document.querySelector('textarea').focus()");
        app.wait(Duration::from_millis(500));
        app.user(&["keyup", "g"]);
        app.wait(MOMENT);
        let before = "g".repeat(turn);
        assert_eq!(typed(), json!([[], before]), "turn {turn}");
        key(app, "g");
        let now = json!([["keydown g", "keyup g"], format!("{before}g")]);
        assert_eq!(typed(), now, "turn {turn}");
    }

    // The other way round: held in Combine while the only page is loaded anew and gets the keyboard.
    // A letter repeats meanwhile, and Shift doesn't, so nothing tells of it again before its end.
    for (name, held) in [("h", "h"), ("shift", "Shift")] {
        main.grab_focus();
        app.user(&["keydown", name]);
        app.wait(Duration::from_millis(800));
        rig.told("p2");
        rig.service.reload(page_ref("p2"), 1);
        let page = rig.loaded("p2");
        app.js(&page, NOTES);
        rig.service.focus(page_ref("p2"), 1);
        assert!(app.until(|| has_keyboard(&page)));
        app.wait(Duration::from_millis(500));
        app.user(&["keyup", name]);
        app.wait(MOMENT);
        let of_page = || app.js(&page, "return keys.splice(0)");
        assert_eq!(of_page(), json!([]), "Combine's {held}");
        let keys = app.js(main, "return keys.splice(0)");
        let keys = keys.as_array().expect("keys");
        let of = |kind: &str| {
            let one = format!("{kind} {held}");
            keys.iter().filter(|key| **key == one).count()
        };
        assert_eq!((of("keydown") > 0, of("keyup")), (true, 1), "{keys:?}");
        assert_eq!(of("keydown") > 1, held == "h", "{keys:?}");
        key(app, "d");
        assert_eq!(of_page(), json!(["keydown d", "keyup d"]));
    }
}

/// GDK's source of keys has another name than the one it has today. No case comes before this one:
/// a name that was once known counts for as long as the program runs.
pub fn keys_count_by_any_name_of_their_source(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let window = app.main.toplevel().expect("the window");
    let before = Rc::<RefCell<Option<(glib::Source, glib::GString)>>>::default();
    let kept = Rc::clone(&before);
    let renames = window.connect_key_press_event(move |_, _| {
        let source = glib::main_current_source().expect("what it came from");
        kept.borrow_mut().get_or_insert_with(|| {
            // SAFETY: the source lives, and GLib copies the name.
            unsafe {
                let to = source.to_glib_none().0;
                let name = from_glib_none(glib::ffi::g_source_get_name(to));
                glib::ffi::g_source_set_name(to, c"another".as_ptr());
                (source.clone(), name)
            }
        });
        Propagation::Proceed
    });
    // With no page open yet, nothing looks at it.
    stand_in(app);
    key(app, "a");
    window.disconnect(renames);
    let (source, name) = before.take().expect("a key");
    assert!(name.starts_with("GDK "), "{name}");
    assert_eq!(terminal(app), json!(["a"]));

    rig.put("p", &[], &[("index.html", GREEDY)]);
    let page = rig.shown("p");
    app.js(&page, "window.calm = true");
    key(app, "b");
    key(app, "c");
    assert_eq!(terminal(app), json!(["a", "b", "c"]));
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    app.js(&page, "got.length = 0");
    key(app, "d");
    key(app, "ctrl+k");
    assert_eq!(app.js(&page, "return got"), json!(["d", "Control"]));
    assert!(has_keyboard(&app.main), "the shortcut");
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(&page)));
    // One that comes back is still known.
    rig.told("p");
    key(app, "Escape");
    rig.event("p", |state| *state == PageState::Left);
    assert!(has_keyboard(&app.main), "Escape left the keyboard there");
    held_while_the_keyboard_moves(app, &rig, &page);
    // SAFETY: as above.
    unsafe { glib::ffi::g_source_set_name(source.to_glib_none().0, name.as_ptr()) };
}

/// The user goes to another window while a page works at a key, and comes back or doesn't.
fn late_after_another_window(app: &App, rig: &Rig, page: &WebView) {
    let window: gtk::Window = app.main.toplevel().and_downcast().expect("the window");
    for comes_back in [false, true] {
        rig.service.focus(page_ref("p"), 1);
        assert!(app.until(|| has_keyboard(page)));
        app.js(page, "document.getElementById('i').blur(); got.length = 0");
        rig.told("p");
        keys_there(app, &["F9", "Escape"]);
        let other = gtk::Window::new(gtk::WindowType::Toplevel);
        other.show();
        assert!(app.until(|| !window.is_active() && other.is_active()));
        if comes_back {
            // SAFETY: nothing uses it after this.
            unsafe { other.destroy() };
            assert!(app.until(|| window.is_active()));
        }
        assert!(app.until(|| app.js(page, "return got") == json!(["F9", "Escape"])));
        app.wait(MOMENT);
        assert!(page.is_focus(), "it led out, back: {comes_back}");
        assert!(!rig.told("p").contains(&PageState::Left));
        if !comes_back {
            // SAFETY: nothing uses it after this.
            unsafe { other.destroy() };
            assert!(app.until(|| window.is_active()));
        }
        // The next key is the page's as any other.
        key(app, "d");
        assert_eq!(app.js(page, "return got.at(-1)"), json!("d"));
    }
}

/// A key comes back after more others in the same page than are remembered. The page did something
/// with those, so none of them comes back.
fn late_after_many_keys(app: &App, rig: &Rig, page: &WebView) {
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(page)));
    app.js(
        page,
        "document.getElementById('i').blur(); got.length = 0;
        addEventListener('keydown', (event) => { if (event.key === 'a') event.preventDefault(); });
        window.busy = (event) => {
            if (event.key !== 'F7') return;
            const end = Date.now() + 20000;
            while (Date.now() < end);
            window.answered = Date.now();
        };
        addEventListener('keydown', busy, true);",
    );
    let many = "a".repeat(1100);
    let window = app.main.toplevel().expect("the window");
    let seen = Rc::<Cell<usize>>::default();
    let count = Rc::clone(&seen);
    let looks = window.connect_key_press_event(move |_, _| {
        count.set(count.get() + 1);
        Propagation::Proceed
    });
    app.user(&["key", "F7"]);
    app.user(&["key", "q"]);
    let mut user = Command::new("xdotool");
    let user = user.args(["type", "--delay", "1", &many]).spawn();
    let long = Duration::from_secs(60);
    assert!(app.within(long, || seen.get() == 1102), "{}", seen.get());
    window.disconnect(looks);
    let last = app.js(&app.main, "return Date.now()").as_f64();
    assert!(user
        .expect("xdotool runs")
        .wait()
        .is_ok_and(|end| end.success()));
    assert!(app.within(long, || app.js(page, "return got.length") == json!(1102)));
    let answered = app.js(page, "return answered").as_f64();
    assert!(last < answered, "it answered too soon to show anything");
    app.wait(MOMENT);
    // No key is lost for it, and none comes twice, in the page and in Combine.
    app.js(page, "got.length = 0");
    key(app, "d");
    key(app, "e");
    assert_eq!(app.js(page, "return got"), json!(["d", "e"]));
    app.main.grab_focus();
    app.js(
        &app.main,
        "document.querySelector('textarea').focus(); got.length = 0",
    );
    key(app, "d");
    key(app, "e");
    assert_eq!(terminal(app), json!(["d", "e"]));
}

/// The user leaves a slow page and comes back, and types a lot, before it says what it did with a
/// key. That key is still none of theirs now.
fn late_after_a_round_trip(app: &App, rig: &Rig, page: &WebView) {
    let main = &app.main;
    let waits = "window.waits = (event) => {
        if (event.key !== 'F9') return;
        const end = Date.now() + 1500;
        while (Date.now() < end);
    };
    addEventListener('keydown', waits, true);";
    app.js(page, waits);
    let into_page = || {
        rig.service.focus(page_ref("p"), 1);
        assert!(app.until(|| has_keyboard(page)));
    };
    into_page();
    app.js(page, "document.getElementById('i').blur(); got.length = 0");
    // It has no use for Escape, which would lead out of it, and sends it back only when the user is
    // there for the second time.
    keys_there(app, &["F9", "Escape"]);
    main.grab_focus();
    app.wait(Duration::from_millis(100));
    into_page();
    app.wait(Duration::from_millis(2000));
    assert_eq!(app.js(page, "return got"), json!(["F9", "Escape"]));
    assert!(has_keyboard(page), "an Escape from before led out");
    rig.told("p");
    key(app, "Escape");
    rig.event("p", |state| *state == PageState::Left);

    // More keys than are remembered of a view, typed in the terminal meanwhile.
    into_page();
    app.js(page, "document.getElementById('i').blur(); got.length = 0");
    app.js(
        page,
        "window.long = (event) => {
            if (event.key !== 'F8') return;
            const end = Date.now() + 30000;
            while (Date.now() < end);
            window.answered = Date.now();
            document.title = 'answered';
        };
        addEventListener('keydown', long, true);",
    );
    keys_there(app, &["F8", "q"]);
    main.grab_focus();
    app.js(
        main,
        "document.querySelector('textarea').value = '';
        document.querySelector('textarea').focus(); got.length = 0",
    );
    let many = "a".repeat(1100);
    let began = Instant::now();
    let mut user = Command::new("xdotool");
    let user = user.args(["type", "--delay", "1", &many]).spawn();
    let typed = || {
        // Asking takes its time from the keys.
        app.wait(Duration::from_millis(200));
        app.js(main, "return got.length")
    };
    let long = Duration::from_secs(60);
    assert!(app.within(long, || typed() == json!(1100)), "{}", typed());
    assert!(user
        .expect("xdotool runs")
        .wait()
        .is_ok_and(|end| end.success()));
    println!("typed in {:?}", began.elapsed());
    let last = app.js(main, "return Date.now()").as_f64();
    assert!(app.within(long, || page
        .title()
        .is_some_and(|title| title == "answered")));
    let answered = app.js(page, "return answered").as_f64();
    assert!(last < answered, "it answered too soon to show anything");
    assert_eq!(
        app.js(page, "return got"),
        json!(["F8", "q"]),
        "it answers again"
    );
    app.wait(MOMENT);
    let other = app.js(main, "return got.filter((key) => key !== 'a')");
    assert_eq!(other, json!([]), "a page's key was typed in Combine");
    // The page misses no key for it.
    into_page();
    key(app, "d");
    assert_eq!(app.js(page, "return got.at(-1)"), json!("d"));
}

/// A key belongs to where it was pressed until it is let go.
fn held_while_the_keyboard_moves(app: &App, rig: &Rig, page: &WebView) {
    let main = &app.main;
    app.js(main, NOTES);
    app.js(page, NOTES);
    let (of_app, of_page) = (
        || app.js(main, "return keys.splice(0)"),
        || app.js(page, "return keys.splice(0)"),
    );
    let ups = |keys: &Value, key: &str| {
        let keys = keys.as_array().expect("keys").iter();
        keys.filter(|one| **one == format!("keyup {key}")).count()
    };
    let into_page = || {
        rig.service.focus(page_ref("p"), 1);
        assert!(app.until(|| has_keyboard(page)));
    };
    app.js(main, "document.querySelector('textarea').focus()");

    // Out of a page. It is held for long enough to repeat, before and after.
    into_page();
    app.user(&["keydown", "g"]);
    app.wait(Duration::from_millis(1000));
    main.grab_focus();
    app.wait(Duration::from_millis(500));
    app.user(&["keyup", "g"]);
    app.wait(MOMENT);
    assert_eq!(of_app(), json!([]), "a page's key");
    let keys = of_page();
    assert_eq!((&keys[0], ups(&keys, "g")), (&json!("keydown g"), 1));
    assert!(keys.as_array().is_some_and(|keys| keys.len() > 3), "{keys}");
    // The same key is Combine's when it is pressed anew.
    key(app, "g");
    assert_eq!(of_app(), json!(["keydown g", "keyup g"]));

    // Into one.
    app.user(&["keydown", "h"]);
    app.wait(Duration::from_millis(1000));
    into_page();
    app.wait(Duration::from_millis(500));
    app.user(&["keyup", "h"]);
    app.wait(MOMENT);
    assert_eq!(of_page(), json!([]), "Combine's key");
    let keys = of_app();
    assert_eq!((&keys[0], ups(&keys, "h")), (&json!("keydown h"), 1));

    // A shortcut moves the keyboard itself.
    app.user(&["keydown", "ctrl"]);
    app.user(&["keydown", "k"]);
    assert!(app.until(|| has_keyboard(main)));
    app.user(&["keyup", "k"]);
    app.user(&["keyup", "ctrl"]);
    app.wait(MOMENT);
    assert_eq!(of_page(), json!(["keydown Control", "keyup Control"]));
    assert_eq!(of_app(), json!(["keydown k", "keyup k"]));
    main.grab_focus();
}

/// The processes that draw pages and run their scripts.
fn drawing() -> BTreeSet<u32> {
    let all = std::fs::read_dir("/proc").expect("the processes").flatten();
    let ids = all.filter_map(|entry| entry.file_name().to_str()?.parse().ok());
    // The system cuts the name after 15 bytes.
    let draws = |id: &u32| {
        let name = std::fs::read_to_string(format!("/proc/{id}/comm"));
        name.is_ok_and(|name| name.trim_end() == "WebKitWebProces")
    };
    ids.filter(draws).collect()
}

pub fn crash_and_hang(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let others = drawing();
    rig.put("p", &[], &[("index.html", "<title>p</title><input>")]);
    let mut page = rig.shown("p");
    // A crash is told each time, and a reload brings a new view, which works.
    for _ in 0..2 {
        stand_in(app);
        press(app, &page);
        rig.event("p", |state| *state == PageState::Pressed);
        assert!(has_keyboard(&page));
        let own: Vec<u32> = drawing().difference(&others).copied().collect();
        assert_eq!(own.len(), 1, "the page's process");
        kill(own[0]);
        rig.event("p", |state| *state == PageState::Crashed);
        drop(page);
        types_nowhere(app, "a page that crashed");
        rig.service.reload(page_ref("p"), 1);
        page = rig.loaded("p");
        types_nowhere(app, "a page that started again");
        assert_eq!(app.js(&page, "return document.title"), json!("p"));
    }
    // A hidden page isn't asked, so it isn't said to hang.
    let hangs = |state: &PageState| matches!(state, PageState::Hangs { .. });
    app.js(
        &page,
        "setTimeout(() => { const end = Date.now() + 8000; while (Date.now() < end); }, 50)",
    );
    rig.service.show(page_ref("p"), 1, false);
    app.wait(Duration::from_secs(7));
    assert!(!rig.told("p").iter().any(hangs));
    assert_eq!(app.js(&page, "return 1"), json!(1), "it answers again");
    rig.service.show(page_ref("p"), 1, true);
    app.wait(MOMENT);

    // One that is slow for a while is told, and told again when it answers.
    app.js(
        &page,
        "setTimeout(() => { const end = Date.now() + 8000; while (Date.now() < end); }, 50)",
    );
    let start = Instant::now();
    rig.event("p", |state| *state == PageState::Hangs { hangs: true });
    let took = start.elapsed();
    assert!(
        (Duration::from_secs(4)..Duration::from_millis(6500)).contains(&took),
        "{took:?}"
    );
    rig.event("p", |state| *state == PageState::Hangs { hangs: false });

    // A page in a loop doesn't answer. Combine goes on, and can end it.
    stand_in(app);
    app.js(&page, "setTimeout(() => { for (;;) {} }, 50)");
    app.wait(MOMENT);
    press(app, &page);
    rig.event("p", |state| *state == PageState::Hangs { hangs: true });
    drop(page);
    rig.service.drop_page(page_ref("p"), 1);
    assert!(app.until(|| app.views().is_empty()));
    assert_eq!(app.js(&app.main, "return 1"), json!(1));
    types_nowhere(app, "a page that was stopped");
}

//! What Combine does for a page of a panel: a newer version that loads by itself where the old one
//! was scrolled to, and `window.combine`.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use combine_app::pages::drive::Times;
use combine_app::pages::sdk::Theme;
use combine_app::pages::service::{FromHost, PageState, USED_FOR};
use combine_protocol::PageScheme;
use objc2::rc::{autoreleasepool, Retained, Weak};
use objc2_app_kit::{NSApplication, NSEvent, NSEventModifierFlags, NSScreen};
use objc2_foundation::{NSPoint, NSProcessInfo};
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{page_ref, App, Rig};
use super::drives::copy;
use super::pages::runs::{ask, Size, USUAL};
use super::window::{has_keyboard, key, stand_in, terminal, MOMENT};

/// A page higher than its tile, with a list that scrolls in it, and one without an ID. It builds
/// itself a while after it loaded, as many do.
fn long(name: &str) -> String {
    format!(
        r#"<!doctype html><title>{name}</title><style>
          .list {{ height: 100px; overflow: auto }} .list div {{ height: 1000px }}
        </style><body><main></main><script>
          setTimeout(() => {{
            document.querySelector("main").innerHTML = `<h1>{name}</h1>
              <section class="list" id="named"><div></div></section>
              <section class="list"><div></div></section><p style="height: 3000px"></p>
              <section id="${{"x".repeat(150)}}" style="height: 50px; overflow: auto">
              <p style="height: 500px"></p></section>`;
          }}, 200);
        </script>"#
    )
}

const PLACES: &str = "return [document.scrollingElement, ...document.querySelectorAll('.list')]
    .map((element) => Math.round(element.scrollTop));";

#[track_caller]
fn at(app: &App, view: &WKWebView, wanted: &Value) {
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        let found = app.js(view, PLACES);
        if found == *wanted {
            return;
        }
        assert!(Instant::now() < end, "it is at {found}, not {wanted}");
        app.wait(Duration::from_millis(50));
    }
}

fn weak(view: Retained<WKWebView>) -> Weak<WKWebView> {
    Weak::from_retained(&view)
}

fn is_newer(state: &PageState) -> bool {
    matches!(state, PageState::Newer { .. })
}

fn is_loaded(state: &PageState) -> bool {
    matches!(state, PageState::Loaded { .. })
}

pub fn a_new_version_starts_where_the_old_one_was(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", &long("one"))]);
    let page = rig.shown("p");
    at(app, &page, &json!([0, 0, 0]));
    let places = json!([900, 300, 120]);
    app.js(
        &page,
        "document.querySelectorAll('.list')[0].scrollTop = 300;
         document.querySelectorAll('.list')[1].scrollTop = 120;
         // Its name is too long to be kept, which costs the others nothing.
         document.querySelector('[id^=xxx]').scrollTop = 40;
         scrollTo(0, 900);",
    );
    at(app, &page, &places);
    app.wait(MOMENT);
    let old = weak(page);
    rig.told("p");

    // Three saves in a row end in the last, without a word of a newer version.
    for name in ["two", "three", "four"] {
        rig.put("p", &[], &[("index.html", &long(name))]);
        app.wait(Duration::from_millis(50));
    }
    let page = loop {
        let page = rig.loaded("p");
        at(app, &page, &places);
        if app.js(&page, "return document.title") == json!("four") {
            break page;
        }
    };
    app.wait(Duration::from_secs(4));
    assert_eq!(app.js(&page, "return document.title"), json!("four"));
    at(app, &page, &places);
    let more = rig.told("p");
    let again = |state: &PageState| is_newer(state) || is_loaded(state);
    assert!(!more.iter().any(again), "{more:?}");
    assert!(old.load().is_none(), "the old view is still there");
    assert_eq!(app.views().len(), 1);

    // The user's own reload keeps the place as well, also one the page hasn't told yet, and a page
    // that got short ends where it can.
    let places = json!([950, 300, 120]);
    app.js(&page, "scrollTo(0, 950)");
    drop(page);
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    at(app, &page, &places);
    drop(page);
    // Also when it is asked for again before the page has built itself, and is still too short.
    for _ in 0..3 {
        rig.service.reload(page_ref("p"), 1);
        drop(rig.loaded("p"));
    }
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    at(app, &page, &places);
    drop(page);
    let short = "<!doctype html><title>short</title><body><p style='height: 500px'>";
    rig.put("p", &[], &[("index.html", short)]);
    let page = rig.loaded("p");
    app.wait(MOMENT);
    let end = app.js(
        &page,
        "const { scrollTop, scrollHeight, clientHeight } = document.scrollingElement;
         return [scrollTop > 0, Math.abs(scrollHeight - clientHeight - scrollTop) < 2];",
    );
    assert_eq!(end, json!([true, true]));
    // The page's own script reaches nothing of what puts it there.
    let seen = "return typeof webkit.messageHandlers.combinePageScroll";
    assert_eq!(app.js(&page, seen), json!("undefined"));
}

pub fn a_page_in_use_waits_with_a_new_version(app: &App, dir: &Path) {
    app.as_key(|| in_use(app, dir));
}

const TYPED: &str = r#"<!doctype html><input id="i"><script>
  document.getElementById("i").focus();
</script>"#;

fn in_use(app: &App, dir: &Path) {
    let main = app.main_view();
    let rig = Rig::new(app, dir);
    stand_in(app);
    rig.put("p", &[], &[("index.html", TYPED)]);
    let page = rig.shown("p");

    // Somebody writes in the page: what they wrote stays, for as long as it has the keyboard.
    rig.service.focus(page_ref("p"), 1);
    assert!(app.until(|| has_keyboard(app, &page)));
    app.js(&page, "document.getElementById('i').value = 'half a word'");
    rig.told("p");
    let next = format!("{TYPED}<title>two</title>");
    rig.put("p", &[], &[("index.html", &next)]);
    rig.event("p", is_newer);
    app.wait(USED_FOR + Duration::from_secs(1));
    assert!(rig.told("p").is_empty());
    assert!(has_keyboard(app, &page), "it lost the keyboard");
    let value = "return document.getElementById('i').value";
    assert_eq!(app.js(&page, value), json!("half a word"));

    // They leave it, and it comes a while later, without the keyboard.
    let none = NSEventModifierFlags::empty();
    key(app, "\u{1b}", 53, none);
    let left = Instant::now();
    rig.event("p", |state| *state == PageState::Left);
    assert!(has_keyboard(app, &main));
    drop(page);
    let page = rig.loaded("p");
    let after = left.elapsed();
    assert!(after + MOMENT * 2 > USED_FOR, "it came after {after:?}");
    app.wait(MOMENT);
    assert!(has_keyboard(app, &main), "the new page took the keyboard");
    stand_in(app);
    key(app, "a", 0, none);
    assert_eq!(terminal(app), json!(["a"]));
    assert_eq!(app.js(&page, value), json!(""));

    // A turn of the wheel over it is use too.
    rig.told("p");
    // One over Combine's own page just before takes nothing from it.
    wheel(app, 500.0, 50.0);
    wheel(app, 200.0, 250.0);
    let next = format!("{TYPED}<title>three</title>");
    rig.put("p", &[], &[("index.html", &next)]);
    rig.event("p", is_newer);
    drop(page);
    rig.service.reload(page_ref("p"), 1);
    rig.loaded("p");
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateScrollWheelEvent2(
        source: *const std::ffi::c_void,
        units: u32,
        wheels: u32,
        first: i32,
        second: i32,
        third: i32,
    ) -> *mut std::ffi::c_void;
    fn CGEventSetLocation(event: *mut std::ffi::c_void, at: NSPoint);
    fn CGEventSetTimestamp(event: *mut std::ffi::c_void, nanoseconds: u64);
    fn CFRelease(object: *mut std::ffi::c_void);
}

/// Turns the wheel over a point of the window, counted from its lower edge. The event is this
/// program's own: the system never sees it.
pub fn wheel(app: &App, x: f64, y: f64) {
    let screens = NSScreen::screens(app.mtm);
    let height = screens.firstObject().expect("a screen").frame().size.height;
    let on_screen = app.window.convertPointToScreen(NSPoint::new(x, y));
    let now = NSProcessInfo::processInfo().systemUptime();
    // SAFETY: CoreGraphics' calls with the types they take; the event is let go once. AppKit's
    // private one makes it an event of the window, as the system's own are.
    unsafe {
        let made = CGEventCreateScrollWheelEvent2(std::ptr::null(), 0, 1, -3, 0, 0);
        assert!(!made.is_null());
        CGEventSetLocation(made, NSPoint::new(on_screen.x, height - on_screen.y));
        #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
        CGEventSetTimestamp(made, (now * 1e9) as u64);
        let event: Option<Retained<NSEvent>> = objc2::msg_send![objc2::class!(NSEvent), eventWithCGEvent: made.cast::<objc2::runtime::AnyObject>()];
        CFRelease(made);
        let event = event.expect("an event");
        let event: Option<Retained<NSEvent>> =
            objc2::msg_send![&*event, _eventRelativeToWindow: &*app.window];
        let event = event.expect("an event of the window");
        // Without these the app would take it for nobody's, and the test would prove nothing.
        assert!(event.window(app.mtm).as_ref() == Some(&app.window));
        assert!((event.timestamp() - now).abs() < 0.001);
        let at = event.locationInWindow();
        assert!((at.x - x).abs() < 1.0 && (at.y - y).abs() < 1.0, "{at:?}");
        // As in the app's own loop: what looks for the view under it holds the view until then.
        autoreleasepool(|_| NSApplication::sharedApplication(app.mtm).sendEvent(&event));
    }
    app.wait(MOMENT);
}

pub fn a_hidden_page_loads_when_shown(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", &long("one"))]);
    let page = rig.shown("p");
    at(app, &page, &json!([0, 0, 0]));
    app.js(&page, "scrollTo(0, 700)");
    at(app, &page, &json!([700, 0, 0]));
    app.wait(MOMENT);
    rig.service.show(page_ref("p"), 1, false);
    assert!(app.until(|| page.isHidden()));
    rig.told("p");
    rig.put("p", &[], &[("index.html", &long("two"))]);
    app.wait(Duration::from_secs(4));
    assert_eq!(app.js(&page, "return document.title"), json!("one"));
    assert!(rig.told("p").is_empty());
    drop(page);
    rig.service.show(page_ref("p"), 1, true);
    let page = rig.loaded("p");
    at(app, &page, &json!([700, 0, 0]));
    assert_eq!(app.js(&page, "return document.title"), json!("two"));
}

/// What a call of `combine` in the page comes to: its value, or its error's code.
fn combine(app: &App, view: &WKWebView, body: &str) -> Value {
    let body = format!(
        "try {{ return await (async () => {{ {body} }})(); }}
         catch (error) {{ return 'no: ' + (error.code ?? error.name); }}"
    );
    app.js(view, &body)
}

pub fn a_page_saves_and_loads(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let files = [("index.html", "<!doctype html><title>p</title><body>")];
    rig.put("p", &[], &files);
    rig.put("q", &[], &files);
    let page = rig.shown("p");
    let run = |body: &str| combine(app, &page, body);
    let asked = || rig.saved.asked.load(Ordering::Relaxed);
    assert_eq!(
        run("return (await combine.load()) === undefined"),
        json!(true)
    );
    let value = json!({ "text": "ü \u{1f600} \u{0} \"", "list": [1.5, null, true] });
    run(&format!("await combine.save({value})"));
    assert_eq!(run("return await combine.load()"), value);
    // Another page has its own, and the page stays as it is.
    let other = rig.shown("q");
    assert_eq!(
        combine(app, &other, "return (await combine.load()) === undefined"),
        json!(true)
    );
    // A new version, and the app started again, find it.
    drop(page);
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    let run = |body: &str| combine(app, &page, body);
    assert_eq!(run("return await combine.load()"), value);

    // The most it may be, and more, also when that is only more in bytes.
    let most = run("const text = 'x'.repeat(999998); await combine.save(text);
         return (await combine.load()) === text;");
    assert_eq!(most, json!(true));
    let before = asked();
    for more in ["'x'.repeat(999999)", "'ü'.repeat(600000)"] {
        assert_eq!(
            run(&format!("await combine.save({more})")),
            json!("no: too_large")
        );
    }
    for odd in ["undefined", "() => 1"] {
        assert_eq!(
            run(&format!("await combine.save({odd})")),
            json!("no: TypeError")
        );
    }
    assert_eq!(asked(), before);

    // Saved again and again without waiting: the first and the last are sent.
    let burst = run(
        "const saves = []; for (let i = 0; i < 100; i += 1) saves.push(combine.save(i));
         await Promise.all(saves); return await combine.load();",
    );
    assert_eq!(burst, json!(99));
    assert_eq!(asked(), before + 3);

    // By hand it gets no further: other words, other types, and too often.
    app.wait(Duration::from_secs(1));
    let by_hand = run(
        "const ask = (what) => webkit.messageHandlers.combinePage.postMessage(what)
           .then((said) => String(said).split(' ')[0], () => 'refused');
         const said = [];
         for (const what of ['', 'x', 'lp', 7, null, { l: 1 }, ['l']]) said.push(await ask(what));
         return said;",
    );
    assert_eq!(by_hand, json!(vec!["!failed"; 7]));
    let often = run(
        "const all = await Promise.allSettled(Array.from({ length: 60 }, () => combine.load()));
         return all.some(({ reason }) => reason?.code === 'too_many');",
    );
    assert_eq!(often, json!(true));
    app.wait(Duration::from_millis(1100));

    // A frame in the page is not the page.
    let framed = run(
        "const frame = document.createElement('iframe'); document.body.append(frame);
         const inside = frame.contentWindow;
         const said = await inside.webkit?.messageHandlers?.combinePage?.postMessage('l')
           .then((said) => said.split(' ')[0], () => 'refused');
         return [typeof inside.combine, said ?? 'nothing'];",
    );
    assert_eq!(framed[0], json!("undefined"));
    assert!(
        ["!failed", "refused", "nothing"]
            .map(Value::from)
            .contains(&framed[1]),
        "{framed}"
    );

    // The host goes while it has a save, and is away.
    rig.saved.silent.store(true, Ordering::Relaxed);
    let before = asked();
    app.js(
        &page,
        "window.ended = null; combine.save(1).catch((error) => { window.ended = error.code; });",
    );
    assert!(app.until(|| asked() > before));
    rig.say(FromHost::Disconnected);
    app.wait(MOMENT);
    assert_eq!(app.js(&page, "return window.ended"), json!("offline"));
    assert_eq!(run("return await combine.load()"), json!("no: offline"));
    assert_eq!(asked(), before + 1);
}

pub fn a_copy_saves_nowhere(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let real = ("p".to_owned(), "\"real\"".to_owned());
    rig.saved.texts.lock().unwrap().extend([real]);
    let text = "<!doctype html><title>p</title>";
    rig.put("p", &[], &[("index.html", text)]);
    // Checked again, it is empty again.
    for run in [1, 2] {
        ask(&rig, run, 9, "p", USUAL);
        assert!(copies.report(app, run).0.loaded);
        let page = copy(app);
        let run = |body: &str| combine(app, &page, body);
        let empty = "return (await combine.load()) === undefined";
        assert_eq!(run(empty), json!(true));
        let saved = run("await combine.save([1]); return await combine.load()");
        assert_eq!(saved, json!([1]));
        let large = run("await combine.save('ü'.repeat(600000))");
        assert_eq!(large, json!("no: too_large"));
    }
    assert_eq!(rig.saved.asked.load(Ordering::Relaxed), 0);
    assert_eq!(rig.saved.texts.lock().unwrap()["p"], "\"real\"");
}

fn theme(light: bool, background: &str) -> Theme {
    let colors = [
        ("background", background),
        ("text", "#112233"),
        ("accent", "#44556680"),
    ];
    Theme {
        light,
        colors: colors
            .map(|(name, value)| (name.to_owned(), value.to_owned()))
            .into_iter()
            .collect::<BTreeMap<_, _>>(),
        other: BTreeMap::from([("background".to_owned(), "#0a141e".to_owned())]),
    }
}

/// A test copy looks as its agent asked, whatever Combine looks like, with the colours of a look
/// that is so.
pub fn a_copy_has_the_colours_of_its_scheme(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    rig.hosts.drives.theme(&theme(true, "#fafafa"));
    let text = "<!doctype html><style>body { background: var(--combine-background) }</style><body>
        <script>window.changes = 0;
        combine.theme.addEventListener('change', () => { window.changes += 1; });</script>";
    rig.put("p", &[], &[("index.html", text)]);
    let light = json!(["light", "#fafafa", "rgb(250, 250, 250)", false, 0]);
    let dark = json!(["dark", "#0a141e", "rgb(10, 20, 30)", true, 0]);
    for (run, scheme, wanted) in [(1, PageScheme::Light, light), (2, PageScheme::Dark, dark)] {
        ask(&rig, run, 9, "p", Size(500, 400, scheme));
        assert!(copies.report(app, run).0.loaded);
        assert_eq!(app.js(&copy(app), SEEN), wanted);
    }
}

const SEEN: &str = "return [combine.theme.mode, combine.theme.colors.background,
    getComputedStyle(document.body).backgroundColor,
    matchMedia('(prefers-color-scheme: dark)').matches, window.changes];";

pub fn a_page_follows_the_theme(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.service.theme(theme(true, "#fafafa"));
    let text = "<!doctype html><style>body { background: var(--combine-background) }</style><body>
        <script>window.changes = 0; window.first = combine.theme.mode;
        combine.theme.addEventListener('change', () => { window.changes += 1; });</script>";
    rig.put("p", &[], &[("index.html", text)]);
    let page = rig.shown("p");
    let light = json!(["light", "#fafafa", "rgb(250, 250, 250)", false, 0]);
    assert_eq!(app.js(&page, SEEN), light);
    assert_eq!(app.js(&page, "return window.first"), json!("light"));
    for (round, (is_light, background, rgb)) in [
        (false, "#101112", "rgb(16, 17, 18)"),
        (true, "#ffffff", "rgb(255, 255, 255)"),
    ]
    .into_iter()
    .enumerate()
    {
        rig.service.theme(theme(is_light, background));
        app.wait(MOMENT);
        let mode = if is_light { "light" } else { "dark" };
        let wanted = json!([mode, background, rgb, !is_light, round + 1]);
        assert_eq!(app.js(&page, SEEN), wanted);
    }
    // One that loads itself again is told how Combine looks now.
    app.js(&page, "location.reload()");
    app.wait(MOMENT);
    let now = "return window.first === undefined ? null : combine.theme.colors.background";
    assert!(app.until(|| app.js(&page, now) == json!("#ffffff")));
    // The page's own value of a colour wins.
    let wins = "const style = document.createElement('style');
        style.textContent = ':root { --combine-text: #010203 }';
        document.head.append(style);
        return getComputedStyle(document.documentElement).getPropertyValue('--combine-text').trim();";
    assert_eq!(app.js(&page, wins), json!("#010203"));
    // A page may have a `combine` of its own.
    let own = "window.combine = 5; return window.combine;";
    assert_eq!(app.js(&page, own), json!(5));
}

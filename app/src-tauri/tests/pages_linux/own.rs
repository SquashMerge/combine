//! What Combine does for a page of a panel: `window.combine`, and the way a page's asks take to it.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::process::Command;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_app::pages::address::StoreId;
use combine_app::pages::drive::Times;
use combine_app::pages::engine::{Engine, EngineEvent, PageContent, Place, ViewEvent, ViewId};
use combine_app::pages::linux::owner;
use combine_app::pages::sdk::{bridge, script, Feed, Saves, Theme, Way};
use combine_app::pages::serve::PageFolder;
use combine_app::pages::service::{FromHost, PageState, PagesQueue};
use combine_protocol::{PageHosts as Sites, PageScheme};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{
    LoadEvent, UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime, WebContext, WebView, WebViewExt,
};

use super::app::{engine, needs, App, Rig};
use super::cases::{js, MOMENT};
use super::ending::holders;
use super::net::Net;
use super::pages::host::{key, page_ref};
use super::pages::runs::{ask, Size};

const EMPTY: &str = "<!doctype html><title>page</title><body>page";
/// Longer than a page's asks are counted together.
const A_SECOND: Duration = Duration::from_millis(1100);

/// What a call of `combine` in the page comes to: its value, or its error's code.
#[track_caller]
fn combine(app: &App, view: &WebView, body: &str) -> Value {
    let body = format!(
        "try {{ return await (async () => {{ {body} }})(); }}
         catch (error) {{ return 'no: ' + (error.code ?? error.name); }}"
    );
    app.js(view, &body)
}

/// Asks by hand, with the events the page's own script uses, and gives what is told in a while.
const BY_HAND: &str = r#"
    const N = "0".repeat(20);
    // A worker has no document.
    const here = globalThis.document ?? globalThis;
    const byHand = async (details, time = 400) => {
      const told = [];
      const hear = ({ detail }) => told.push(detail);
      here.addEventListener("combine-told", hear);
      for (const detail of details) here.dispatchEvent(new CustomEvent("combine-ask", { detail }));
      await new Promise((resolve) => setTimeout(resolve, time));
      here.removeEventListener("combine-told", hear);
      return told.map((text) => text.split(" ")[0]);
    };"#;

/// Says which of the ways to Combine there are where it runs, and what an ask there comes to.
const FROM_HERE: &str = r#"
    let handler = "undefined";
    try { handler = typeof webkit.messageHandlers.combinePage; } catch {}
    return [handler, typeof globalThis.combine, await byHand([N + "l"])];"#;

pub fn a_frame_finds_no_handler(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", EMPTY)]);
    let page = rig.shown("p");
    let run = |body: &str| js(app, &page, &format!("{BY_HAND}\n{body}"));
    let asked = || rig.saved.asked.load(Ordering::Relaxed);
    let nothing = format!("{}-", "0".repeat(20));

    // The page's own document is answered. The handler itself it doesn't see.
    let own = run(FROM_HERE);
    assert_eq!(own, json!(["undefined", "object", [nothing]]));
    assert_eq!(asked(), 1);

    // A frame of the page's origin, one with a text of its own, one with no origin, and a worker.
    let from_here = json!(format!(
        "return (async () => {{ {BY_HAND}\n{FROM_HERE} }})()"
    ));
    let others = run(&format!(
        r#"const code = {from_here};
        const heard = (from) => new Promise((resolve) => {{
          from.addEventListener("message", ({{ data }}) => resolve(data), {{ once: true }});
        }});
        const empty = add("iframe", {{}}).contentWindow;
        const r = [await new empty.Function(code)()];
        const text = `<script>
          new Function(${{JSON.stringify(code)}})().then((said) => parent.postMessage(said, "*"));
        <\/script>`;
        for (const sandbox of [null, "allow-scripts"]) {{
          const said = heard(window);
          add("iframe", sandbox === null ? {{ srcdoc: text }} : {{ sandbox, srcdoc: text }});
          r.push(await Promise.race([said, wait(3000)]) ?? "it didn't run");
        }}
        const worker = blobWorker(`new Function(${{JSON.stringify(code)}})().then(postMessage)`);
        r.push(await heard(worker));
        return r;"#
    ));
    assert_eq!(
        others,
        json!(vec![json!(["undefined", "undefined", []]); 4])
    );
    assert_eq!(asked(), 1, "one of them got through");

    // A frame of the page's origin can ask as the page, through its window: they are one.
    let through = run("const inside = add('iframe', {}).contentWindow;
         return inside.Function('N', 'byHand', 'return byHand([N + \"l\"])')(N, byHand);");
    assert_eq!(through, json!([nothing]));
    assert_eq!(asked(), 2);
    app.wait(A_SECOND);

    // As long as it may be, and longer. That goes no further than the bridge: Combine would answer
    // most of them that they come too often.
    let long = run("return byHand([N + 's' + 'x'.repeat(999999)], 1500);");
    assert_eq!(long, json!([nothing]));
    assert_eq!(asked(), 3);
    for more in [1_000_001, 3_000_000] {
        let long = run(&format!(
            "const said = await byHand(Array(40).fill(N + 's' + 'x'.repeat({more})), 1500);
             return [said.length, [...new Set(said)]];"
        ));
        let too_large = format!("{}!too_large", "0".repeat(20));
        assert_eq!(long, json!([40, [too_large]]));
    }
    assert_eq!(asked(), 3);
    app.wait(A_SECOND);

    // What the page's script never sends. Without a number nobody could be told.
    let odd = run(
        r#"return byHand([undefined, null, 7, 10n, Symbol("s"), {}, [N + "l"], new String(N + "l"),
             "", "l", "x", "0".repeat(19) + "l", "x".repeat(20) + "l", " " + N + "l", "\ud800"]);"#,
    );
    assert_eq!(odd, json!([]));
    let numbered = run(
        r#"return byHand(["", "x", "lp", "\u0000l", "l\u0000", "\ud800", "t-1"]
             .map((text) => N + text));"#,
    );
    let failed = format!("{}!failed", "0".repeat(20));
    assert_eq!(numbered, json!(vec![failed; 7]));
    // By hand it can also tell itself anything, and stays as it is.
    run(
        r#"for (const detail of ["", N, N + "=1", "x", null, 7, "9".repeat(21), N.slice(1) + "1!"]) {
             document.dispatchEvent(new CustomEvent("combine-told", { detail }));
           }"#,
    );
    assert_eq!(asked(), 3);
    app.wait(A_SECOND);
    let value = "await combine.save({ a: 'ü\u{1f600}\\u0000' }); return await combine.load();";
    let saved = combine(app, &page, value);
    assert_eq!(saved, json!({ "a": "ü\u{1f600}\0" }));

    // The answer comes once the document that asked is gone, and once its view is.
    rig.saved.silent.store(true, Ordering::Relaxed);
    let ask = "combine.load().catch(() => {}); return null;";
    let before = asked();
    app.js(&page, ask);
    assert!(app.until(|| asked() == before + 1));
    // The page's own reload isn't told as a load.
    let again = Rc::new(Cell::new(false));
    let is = Rc::clone(&again);
    page.connect_load_changed(move |_, event| is.set(event == LoadEvent::Finished));
    app.js(&page, "setTimeout(() => location.reload(), 0);");
    assert!(app.until(|| again.get()), "the page loads again");
    rig.say(FromHost::Disconnected);
    app.wait(Duration::from_millis(300));
    rig.connect_again();
    rig.saved.silent.store(false, Ordering::Relaxed);
    assert_eq!(combine(app, &page, "return await combine.load()"), saved);
    rig.saved.silent.store(true, Ordering::Relaxed);
    app.js(&page, ask);
    assert!(app.until(|| asked() == before + 3));
    drop(page);
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    rig.say(FromHost::Disconnected);
    app.wait(Duration::from_millis(300));
    rig.connect_again();
    rig.saved.silent.store(false, Ordering::Relaxed);
    assert_eq!(combine(app, &page, "return await combine.load()"), saved);
}

/// WebKit runs the scripts of two worlds in no promised order, so the page may ask before the bridge
/// is there. Here both orders are made, with a handler that notes what it hears.
pub fn a_page_asks_before_its_bridge_is_there(app: &App, _: &Net, _: &Path) {
    const WORLD: &str = "combine.bridge";
    let handler = "window.webkit.messageHandlers.combinePage";
    let bridge = bridge();
    assert_eq!(bridge.matches(handler).count(), 1);
    // It answers a load, and lets the page wait for the next theme.
    let bridge = bridge.replace(
        handler,
        r#"{ postMessage: (text) => {
          document.documentElement.dataset.heard = (document.documentElement.dataset.heard ?? "") + text + " ";
          return text === "l" ? Promise.resolve("=[1]") : new Promise(() => {});
        } }"#,
    );
    let theme = r#"{"rev":0,"mode":"dark","colors":{}}"#;
    for page_first in [true, false] {
        let content = UserContentManager::new();
        content.add_script(&UserScript::new(
            &script(theme, Feed::None, Way::Bridge),
            UserContentInjectedFrames::TopFrame,
            // The one that is to be last runs once the document is there.
            if page_first {
                UserScriptInjectionTime::Start
            } else {
                UserScriptInjectionTime::End
            },
            &[],
            &[],
        ));
        if !page_first {
            content.add_script(&UserScript::for_world(
                &bridge,
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::Start,
                WORLD,
                &[],
                &[],
            ));
        }
        let view = WebView::builder()
            .web_context(&WebContext::new_ephemeral())
            .user_content_manager(&content)
            .build();
        let loaded = Rc::new(Cell::new(false));
        let is = Rc::clone(&loaded);
        view.connect_load_changed(move |_, event| is.set(event == LoadEvent::Finished));
        view.load_html(EMPTY, None);
        assert!(app.until(|| loaded.get()));
        app.js(
            &view,
            "window.got = null; combine.load().then((value) => { window.got = value; });",
        );
        if page_first {
            app.wait(Duration::from_millis(300));
            assert_eq!(app.js(&view, "return window.got;"), Value::Null);
            view.evaluate_javascript(
                &bridge,
                Some(WORLD),
                None,
                gtk::gio::Cancellable::NONE,
                |_| (),
            );
        }
        let got = || app.js(&view, "return window.got;") == json!([1]);
        assert!(app.until(got), "nobody answered, page first: {page_first}");
        // Each of its asks was heard once.
        let heard = app.js(&view, "return document.documentElement.dataset.heard;");
        assert_eq!(heard, json!("t0 l "));
        // SAFETY: nothing uses the view after this.
        unsafe { view.destroy() };
    }
}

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
fn at(app: &App, view: &WebView, wanted: &Value) {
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

fn is_newer(state: &PageState) -> bool {
    matches!(state, PageState::Newer { .. })
}

fn is_loaded(state: &PageState) -> bool {
    matches!(state, PageState::Loaded { .. })
}

pub fn a_new_version_starts_where_the_old_one_was(app: &App, _: &Net, dir: &Path) {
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
    let old = page.downgrade();
    drop(page);
    rig.told("p");

    // Three saves in a row end in the last, without a word of a newer version.
    for name in ["two", "three", "four"] {
        rig.put("p", &[], &[("index.html", &long(name))]);
        app.wait(Duration::from_millis(50));
    }
    let page = loop {
        // An earlier one may be replaced at any moment, so nothing is asked of it.
        let page = rig.loaded("p");
        let title = || page.title().filter(|title| !title.is_empty());
        if app.until(|| title().is_some()) && title().is_some_and(|title| title == "four") {
            break page;
        }
    };
    at(app, &page, &places);
    app.wait(Duration::from_secs(4));
    assert_eq!(app.js(&page, "return document.title"), json!("four"));
    at(app, &page, &places);
    let more = rig.told("p");
    let again = |state: &PageState| is_newer(state) || is_loaded(state);
    assert!(!more.iter().any(again), "{more:?}");
    assert!(old.upgrade().is_none(), "the old view is still there");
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
    // Also when it is asked for again while the new view is still checked.
    let is_checked = || {
        let at = app.views().last().and_then(WebViewExt::uri);
        at.is_some_and(|at| at.ends_with(".combine-check"))
    };
    for after in [0, 10, 20, 40] {
        rig.service.reload(page_ref("p"), 1);
        assert!(app.until(is_checked));
        app.wait(Duration::from_millis(after));
    }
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

pub fn a_page_saves_and_loads(app: &App, _: &Net, dir: &Path) {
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

    // Too often.
    app.wait(A_SECOND);
    let often = run(
        "const all = await Promise.allSettled(Array.from({ length: 60 }, () => combine.load()));
         return all.some(({ reason }) => reason?.code === 'too_many');",
    );
    assert_eq!(often, json!(true));
    app.wait(A_SECOND);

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

/// The engine's part: a copy that an agent asks for comes with the rest of agents' work.
pub fn a_copy_saves_nowhere(app: &App, _: &Net, dir: &Path) {
    let queue = PagesQueue::default();
    let engine = engine(app, needs(dir), queue.engine());
    let place = Place {
        width: 300.0,
        height: 200.0,
        ..Place::default()
    };
    // Opened again, it is empty again.
    for view in [ViewId(1), ViewId(2)] {
        queue.admit(view);
        let content = PageContent {
            key: key("p"),
            store: None,
            hosts: Sites::default(),
            files: PageFolder([("index.html".to_owned(), Arc::from(EMPTY.as_bytes()))].into()),
            saves: Saves::InView,
            feed: Feed::None,
            news: (0, "".into()),
            selection: (0, "".into()),
            resume: None,
            scheme: PageScheme::Light,
        };
        engine.open(view, content, place, false);
        let mut told = Vec::new();
        let hears = |told: &mut Vec<EngineEvent>, wanted: EngineEvent| {
            app.until(|| {
                told.extend(std::iter::from_fn(|| queue.reported()));
                told.contains(&wanted)
            })
        };
        assert!(
            hears(&mut told, EngineEvent::View(view, ViewEvent::Loaded)),
            "{told:?}"
        );
        let page = app.hidden().expect("the copy's view");
        let run = |body: &str| combine(app, &page, body);
        let empty = "return (await combine.load()) === undefined";
        assert_eq!(run(empty), json!(true));
        let saved = run("await combine.save([1]); return await combine.load()");
        assert_eq!(saved, json!([1]));
        let large = run("await combine.save('ü'.repeat(600000))");
        assert_eq!(large, json!("no: too_large"));
        drop(page);
        engine.close(view);
        assert!(hears(&mut told, EngineEvent::Closed(view)), "{told:?}");
        let asks =
            |event: &EngineEvent| matches!(event, EngineEvent::View(_, ViewEvent::Asked { .. }));
        assert!(!told.iter().any(asks), "{told:?}");
    }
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

const SEEN: &str = "return [combine.theme.mode, combine.theme.colors.background,
    getComputedStyle(document.body).backgroundColor, window.changes];";

/// The document of the check waits for the next theme too, by the same number. What it is told as the
/// page takes its place is not for the page.
pub fn a_page_follows_the_theme(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.service.theme(theme(true, "#fafafa"));
    let text = "<!doctype html><style>body { background: var(--combine-background) }</style><body>
        <script>window.changes = 0; window.first = combine.theme.mode;
        combine.theme.addEventListener('change', () => { window.changes += 1; });</script>";
    rig.put("p", &[], &[("index.html", text)]);
    let page = rig.shown("p");
    let light = json!(["light", "#fafafa", "rgb(250, 250, 250)", 0]);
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
        let wanted = json!([mode, background, rgb, round + 1]);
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

/// Combine's words and colours are the ones that were asked for. The desktop's are not in its hands,
/// so an agent that asked for the other ones is told.
pub fn a_copy_has_the_colours_of_its_scheme(app: &App, _: &Net, dir: &Path) {
    let desktop = gtk::Settings::default().expect("the desktop's settings");
    let before = desktop.is_gtk_application_prefer_dark_theme();
    let times = Times {
        load: Duration::from_secs(10),
        ..Times::default()
    };
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, times);
    rig.hosts.drives.theme(&theme(true, "#fafafa"));
    let text = "<!doctype html><style>body { background: var(--combine-background) }</style><body>
        <script>window.changes = 0;
        combine.theme.addEventListener('change', () => { window.changes += 1; });</script>";
    rig.put("p", &[], &[("index.html", text)]);
    let light = json!(["light", "#fafafa", "rgb(250, 250, 250)", 0]);
    let dark = json!(["dark", "#0a141e", "rgb(10, 20, 30)", 0]);
    let told =
        "On Linux the media query follows the desktop, which is light here. combine.theme is \
        dark, as you asked.";
    let asked = [
        (1, PageScheme::Light, false),
        (2, PageScheme::Dark, false),
        (3, PageScheme::Light, true),
        (4, PageScheme::Dark, true),
    ];
    for (run, scheme, desktops) in asked {
        desktop.set_gtk_application_prefer_dark_theme(desktops);
        let main = || app.js(&app.main, DARK);
        assert!(
            app.until(|| main() == json!(desktops)),
            "Combine's own page"
        );
        ask(&rig, run, 9, "p", Size(500, 400, scheme));
        let report = copies.report(app, run).0;
        assert!(report.loaded, "{run}: {report:?}");
        let copy = app.hidden().expect("a copy");
        let wanted = if scheme == PageScheme::Dark {
            &dark
        } else {
            &light
        };
        assert_eq!(app.js(&copy, SEEN), *wanted, "{run}");
        assert_eq!(app.js(&copy, DARK), json!(desktops), "{run}");
        let problem = (run == 2).then_some(told);
        assert_eq!(report.problem.as_deref(), problem, "{run}");
    }
    // After what went wrong, not in its place.
    desktop.set_gtk_application_prefer_dark_theme(false);
    app.wait(MOMENT);
    let slow = "<script>onload = () => { for (;;) {} }</script>";
    rig.put("slow", &[], &[("index.html", slow)]);
    ask(&rig, 5, 9, "slow", Size(500, 400, PageScheme::Dark));
    let problem = copies.report(app, 5).0.problem.expect("why");
    let (first, last) = problem.split_at(problem.len() - told.len());
    assert!(!first.is_empty() && last == told, "{problem}");
    desktop.set_gtk_application_prefer_dark_theme(before);
}

const DARK: &str = "return matchMedia('(prefers-color-scheme: dark)').matches";

/// The engine has one answer for every view of the program, and it is the desktop's.
pub fn the_media_query_is_the_apps(app: &App, _: &Net, dir: &Path) {
    let desktop = gtk::Settings::default().expect("the desktop's settings");
    let before = desktop.is_gtk_application_prefer_dark_theme();
    let rig = Rig::new(app, dir);
    // The page's own sheet says what the engine's parts of it look like.
    let text = "<!doctype html><style>
        :root.dark { color-scheme: dark } :root.light { color-scheme: light }
        body { color: light-dark(rgb(1, 1, 1), rgb(2, 2, 2)) }</style><body><script>
        document.documentElement.className = combine.theme.mode;</script>";
    for (panel, dark) in [("p", true), ("q", false)] {
        desktop.set_gtk_application_prefer_dark_theme(dark);
        let main = || app.js(&app.main, DARK);
        assert!(app.until(|| main() == json!(dark)), "Combine's own page");
        // Combine looks the other way than the desktop.
        rig.service.theme(theme(dark, "#fafafa"));
        rig.put(panel, &[], &[("index.html", text)]);
        let page = rig.shown(panel);
        let seen = || {
            let own = "return [combine.theme.mode, getComputedStyle(document.body).color]";
            (app.js(&page, DARK), app.js(&page, own))
        };
        let (mode, rgb) = if dark {
            ("light", "rgb(1, 1, 1)")
        } else {
            ("dark", "rgb(2, 2, 2)")
        };
        assert_eq!(seen(), (json!(dark), json!([mode, rgb])));
        assert_eq!(main(), json!(dark), "the page changed Combine's own");
        // The desktop turns round, and Combine doesn't.
        desktop.set_gtk_application_prefer_dark_theme(!dark);
        assert!(app.until(|| seen() == (json!(!dark), json!([mode, rgb]))));
    }
    desktop.set_gtk_application_prefer_dark_theme(before);
}

/// Set for a run of this program that only says what the page in that folder finds stored.
pub const STORED: &str = "PAGES_LINUX_STORED";

const WRITE: &str = r#"
    localStorage.v = "kept";
    await new Promise((yes, no) => {
      const open = indexedDB.open("d", 1);
      open.onupgradeneeded = () => open.result.createObjectStore("s");
      open.onerror = () => no(open.error);
      open.onsuccess = () => {
        const change = open.result.transaction("s", "readwrite");
        change.objectStore("s").put("kept", "v");
        change.oncomplete = () => { open.result.close(); yes(); };
      };
    });
    const cache = await caches.open("c");
    await cache.put("https://x.example/v", new Response("kept"));"#;

const READ: &str = r#"
    const r = [localStorage.v ?? null];
    r.push(await new Promise((yes) => {
      const open = indexedDB.open("d", 1);
      open.onupgradeneeded = () => open.result.createObjectStore("s");
      open.onerror = () => yes("no: " + open.error);
      open.onsuccess = () => {
        const get = open.result.transaction("s").objectStore("s").get("v");
        get.onsuccess = () => { open.result.close(); yes(get.result ?? null); };
      };
    }));
    const hit = await caches.match("https://x.example/v");
    r.push(hit ? await hit.text() : null);
    return r;"#;

/// What a page of this engine can't keep, and what it says then.
const REFUSED: &str = r#"
    const said = (does) => does().then(() => "yes", (error) => error.name);
    return [
      await said(async () => {
        const folder = await navigator.storage.getDirectory();
        const file = await folder.getFileHandle("v", { create: true });
        await (await file.createWritable()).close();
      }),
      await said(async () => (await caches.open("c")).put("/v", new Response("x"))),
      (document.cookie = "a=1", document.cookie),
      await said(async () => navigator.serviceWorker.register("/worker.js")),
    ];"#;

fn all(value: Option<&str>) -> Value {
    json!(vec![value; 3])
}

const DATA_PAGE: &str = "data";

pub fn print_stored(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &[("index.html", EMPTY)]);
    println!("stored: {}", js(app, &rig.shown(DATA_PAGE), READ));
}

/// What the page finds in another run of the program.
fn stored_after_restart(dir: &Path) -> Value {
    let program = std::env::current_exe().expect("this program");
    let run = Command::new(program).env(STORED, dir).output();
    let run = run.expect("the program runs");
    let said = String::from_utf8_lossy(&run.stdout).into_owned();
    let line = said.lines().find_map(|line| line.strip_prefix("stored: "));
    let line = line.unwrap_or_else(|| {
        panic!("{said}\n{}", String::from_utf8_lossy(&run.stderr));
    });
    serde_json::from_str(line).expect("JSON")
}

pub fn data_lifetime(app: &App, _: &Net, dir: &Path) {
    let files = [("index.html", EMPTY), ("worker.js", "")];
    let pages = dir.join("pages");
    let folder = |generation| owner::folder_of(&pages, StoreId::new(&key(DATA_PAGE), generation));
    let is_there = |generation| folder(generation).exists();
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &files);
    let page = rig.shown(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    assert_eq!(js(app, &page, READ), all(Some("kept")));
    let refused = json!(["TypeError", "TypeError", "", "TypeError"]);
    assert_eq!(js(app, &page, REFUSED), refused);
    drop(page);
    rig.service.reload(page_ref(DATA_PAGE), 1);
    assert_eq!(js(app, &rig.loaded(DATA_PAGE), READ), all(Some("kept")));

    // The app ends and starts again.
    drop(rig);
    assert!(app.until(|| app.views().is_empty()));
    assert!(app.until(|| holders(&folder(0)).is_empty()));
    assert_eq!(stored_after_restart(dir), all(Some("kept")));

    // Cleared while open, with the host away, and while the old data can't be deleted.
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &files);
    let page = rig.shown(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(Some("kept")));
    drop(page);
    rig.say(FromHost::Disconnected);
    let may = |mode| {
        fs::set_permissions(folder(0), fs::Permissions::from_mode(mode)).expect("the folder");
    };
    may(0o500);
    rig.service.clear(page_ref(DATA_PAGE)).expect("cleared");
    let page = rig.loaded(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    assert!(app.until(|| holders(&folder(0)).is_empty()));
    app.wait(Duration::from_secs(3));
    assert!(is_there(0), "the old data was free to go");
    may(0o700);
    assert!(app.until(|| !is_there(0)), "the old data stays");
    assert_eq!(js(app, &page, READ), all(Some("kept")));

    // Cleared again, and what is written in between is gone too.
    drop(page);
    rig.service.clear(page_ref(DATA_PAGE)).expect("cleared");
    let page = rig.loaded(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    assert!(app.until(|| !is_there(1)), "the second data stays");

    // Something still has the view that closed, so it isn't known to be gone, and its data stays.
    rig.connect_again();
    rig.remove(DATA_PAGE);
    assert!(app.until(|| app.views().is_empty()));
    app.wait(Duration::from_secs(4));
    assert!(is_there(2), "data of a page that may be there was deleted");
    let copy = owner::copies(&pages).join("7");
    fs::create_dir_all(&copy).expect("a copy's folder");
    drop(rig);

    // The next start deletes it, and what copies left, but not while another Combine has them. The
    // list is beside the pages' folder here.
    let next = || owner::own(&pages, Duration::ZERO);
    let running = next().expect("the first");
    assert!(next().is_err());
    assert!(is_there(2) && copy.exists());
    drop(running);
    next().expect("it is free").tidy(&["../stores.json"]);
    assert!(!is_there(2) && !copy.exists());
    drop(page);
}

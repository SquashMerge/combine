//! Somebody watches an agent's test copy itself (#563): it is moved to where they see it, and its page
//! notices none of that.

use std::cell::RefCell;
use std::path::Path;
use std::rc::Rc;
use std::sync::mpsc::{self, Receiver};
use std::thread;
use std::time::Duration;

use combine_app::pages::drive::watch::{Looked, Test, TestState};
use combine_app::pages::drive::{Drives, Times};
use combine_app::pages::engine::{InSight, Place};
use combine_app::pages::mac::hide_live_now;
use combine_protocol::{PageScheme, PageTarget};
use objc2::rc::Retained;
use objc2::{msg_send, AnyThread};
use objc2_app_kit::{
    NSBox, NSBoxType, NSTrackingArea, NSTrackingAreaOptions, NSView, NSWindowStyleMask,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{host, page_ref, App, Rig};
use super::drives::{near, Pixels, RED};
use super::pages::runs::{ask, press, Runs, Size, USUAL};
use super::window::{has_keyboard, kill, stand_in, MOMENT};

/// It notes what a page could notice, and who points at it.
const PAGE: &str = r#"<body style="margin:0;background:white"><button style="position:absolute;left:300px;top:250px;width:80px;height:40px"
  onclick="document.body.style.background = 'rgb(220,30,30)'">Paint</button><script>
  window.noticed = []; window.pointed = []; window.frames_ = 0;
  for (const kind of ["visibilitychange", "focusin", "scroll"]) document.addEventListener(kind, () => noticed.push(kind));
  for (const kind of ["focus", "blur", "resize", "pagehide"]) addEventListener(kind, () => noticed.push(kind));
  for (const kind of ["mousemove", "mouseover", "mousedown"]) addEventListener(kind, (event) => pointed.push([event.clientX, event.clientY]));
  matchMedia(`(resolution: ${devicePixelRatio}dppx)`).addEventListener("change", () => noticed.push("ratio"));
  (function frame() { frames_ += 1; requestAnimationFrame(frame); })();
</script>"#;
const IS: &str =
    "return [noticed, innerWidth, innerHeight, document.visibilityState, document.hasFocus()]";

/// Half as large as the page.
const SMALL: Place = Place {
    x: 100.0,
    y: 50.0,
    width: 250.0,
    height: 200.0,
    under: false,
};

fn content(app: &App) -> Retained<NSView> {
    app.window.contentView().expect("a view")
}

/// How far up a view lies among the window's.
fn up(app: &App, view: &NSView) -> usize {
    let views = content(app).subviews();
    let at = views.iter().position(|one| std::ptr::eq(&*one, view));
    at.expect("a view of the window")
}

fn holder(page: &WKWebView) -> Retained<NSView> {
    // SAFETY: a plain getter of a live view.
    unsafe { page.superview() }.expect("a copy is in a view")
}

fn test_of(drives: &Drives, agent: u64) -> Option<Test> {
    let mut tests = drives.tests().tests.into_iter();
    tests.find(|test| test.agent == agent.to_string())
}

/// Waits until the agent's test is there and is shown live, or isn't.
#[track_caller]
fn becomes(app: &App, drives: &Drives, agent: u64, live: bool) -> Test {
    let is = || test_of(drives, agent).is_some_and(|test| test.live == live);
    assert!(app.until(is), "live: {live}");
    test_of(drives, agent).expect("the test")
}

/// Watches a test, or none, and gives what the app says once that is done.
#[track_caller]
fn watch(app: &App, drives: &Drives, now: Option<(u32, Place)>) -> bool {
    let said = watching(drives, now);
    let mut heard = None;
    assert!(app.until(|| {
        heard = heard.or(said.try_recv().ok());
        heard.is_some()
    }));
    heard == Some(true)
}

fn watching(drives: &Drives, now: Option<(u32, Place)>) -> Receiver<bool> {
    let (say, said) = mpsc::channel();
    let hears = InSight::new(move |live| {
        let _ = say.send(live);
    });
    drives.watch(now, hears);
    said
}

/// The next picture of a test.
fn look(app: &App, drives: &Drives, id: u32) -> Option<Pixels> {
    // One may be too early.
    for _ in 0..3 {
        let looks = {
            let drives = drives.clone();
            thread::spawn(move || drives.look_at(id, 0))
        };
        assert!(app.until(|| looks.is_finished()));
        let look = looks.join().unwrap().ok()?;
        if let Looked::Picture((_, jpeg)) = look.what {
            return Some(Pixels::of(&jpeg));
        }
        app.wait(look.again);
    }
    None
}

/// A rectangle of the window by its distance from the window's top edge.
fn from_top(app: &App, (x, top, width, height): (f64, f64, f64, f64)) -> NSRect {
    let y = content(app).frame().size.height - top - height;
    NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
}

pub fn a_test_shown_live_notices_nothing(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    // A page of the user's in a tile that the window over it covers, so it is under Combine's page.
    rig.put("mine", &[], &[("index.html", "<title>mine</title>")]);
    let mine = rig.shown("mine");
    let tile = Place {
        under: true,
        ..SMALL
    };
    rig.service.place(page_ref("mine"), 1, tile);
    rig.put("p", &[], &[("index.html", PAGE)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let page = (app.views().into_iter())
        .find(|view| **view != *mine)
        .expect("the copy");
    let main = app.main_view();
    let holder = holder(&page);
    let whole = NSRect::new(NSPoint::ZERO, NSSize::new(500.0, 400.0));
    let quiet = json!([[], 500, 400, "visible", false]);
    let runs = || {
        let before = app.js(&page, "return frames_").as_u64();
        app.wait(MOMENT);
        app.js(&page, "return frames_").as_u64() > before
    };
    assert_eq!(app.js(&page, IS), quiet);
    follows_nothing(&page);

    let id = becomes(app, drives, 9, false).id;
    assert!(watch(app, drives, Some((id, SMALL))));
    // Scaled from outside, over the user's page and under all that is Combine's.
    let is_at = |place: (f64, f64, f64, f64)| {
        assert_eq!(holder.frame(), from_top(app, place));
        assert_eq!((holder.bounds(), page.frame()), (whole, whole));
    };
    is_at((100.0, 50.0, 250.0, 200.0));
    becomes(app, drives, 9, true);
    follows_nothing(&page);
    assert!(up(app, &mine) < up(app, &holder) && up(app, &holder) < up(app, &main));
    assert!(runs(), "it draws no frames");
    assert_eq!(app.js(&page, IS), quiet);

    // The user's page goes over Combine's and back, and never over this one.
    for under in [false, true] {
        rig.service
            .place(page_ref("mine"), 1, Place { under, ..tile });
        let is_under = || up(app, &mine) < up(app, &main);
        assert!(app.until(|| is_under() == under), "under: {under}");
    }
    assert!(up(app, &mine) < up(app, &holder) && up(app, &holder) < up(app, &main));

    // The window is moved and made larger, and then the app's is.
    let moved = Place {
        x: 20.0,
        y: 30.0,
        width: 500.0,
        height: 400.0,
        under: false,
    };
    assert!(watch(app, drives, Some((id, moved))));
    is_at((20.0, 30.0, 500.0, 400.0));
    app.window.setContentSize(NSSize::new(700.0, 600.0));
    app.wait(MOMENT);
    is_at((20.0, 30.0, 500.0, 400.0));
    app.window.setContentSize(NSSize::new(640.0, 480.0));
    assert!(watch(app, drives, Some((id, SMALL))));
    follows_nothing(&page);
    is_at((100.0, 50.0, 250.0, 200.0));
    assert!(becomes(app, drives, 9, true).live);

    // The agent's click lands where its page has the button, and its picture has the page's size.
    let acts = Runs {
        app,
        rig: &rig,
        copies,
    };
    let report = acts.acted(2, PageTarget::Test, vec![press("Paint")]);
    assert_eq!((report.steps_done, report.ended), (Some(1), None));
    let pointed: Vec<(f64, f64)> =
        serde_json::from_value(app.js(&page, "return pointed")).expect("points");
    assert!(!pointed.is_empty());
    for (x, y) in pointed {
        assert!(
            (300.0..380.0).contains(&x) && (250.0..290.0).contains(&y),
            "{x},{y}"
        );
    }
    let picture = look(app, drives, id).expect("a picture");
    assert_eq!(picture.size(), (500, 400));
    assert!(near(picture.at(498, 398), RED));

    assert!(!watch(app, drives, None));
    assert_eq!((holder.frame(), holder.bounds()), (whole, whole));
    becomes(app, drives, 9, false);
    follows_nothing(&page);
    assert!(up(app, &holder) < up(app, &mine));
    assert!(runs(), "it draws no frames");
    let now = app.js(&page, IS);
    assert_eq!(
        (&now[1], &now[2], &now[3]),
        (&json!(500), &json!(400), &json!("visible"))
    );
    for kind in ["visibilitychange", "resize", "ratio"] {
        let noticed = now[0].as_array().expect("a list");
        assert!(!noticed.contains(&json!(kind)), "{now}");
    }
}

/// The app's own window, whose title bar lies over its content. A borderless one again afterwards.
struct Titled<'a>(&'a App);

impl<'a> Titled<'a> {
    fn new(app: &'a App) -> Self {
        let frame = app.window.frame();
        app.window.setStyleMask(
            NSWindowStyleMask::Titled
                | NSWindowStyleMask::Closable
                | NSWindowStyleMask::Resizable
                | NSWindowStyleMask::FullSizeContentView,
        );
        app.window.setFrame_display(frame, false);
        Titled(app)
    }
}

impl Drop for Titled<'_> {
    fn drop(&mut self) {
        let frame = self.0.window.frame();
        self.0.window.setStyleMask(NSWindowStyleMask::Borderless);
        self.0.window.setFrame_display(frame, false);
    }
}

pub fn a_page_taller_than_the_window_is_laid_out_the_same(app: &App, dir: &Path) {
    let titled = Titled::new(app);
    let all = content(app).frame();
    assert_eq!(all.size, NSSize::new(640.0, 480.0));
    assert!(content(app).safeAreaInsets().top > 0.0, "no title bar");
    assert!(app.window.screen().is_none(), "it is on a screen");
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    rig.put("p", &[], &[("index.html", PAGE)]);
    ask(&rig, 1, 9, "p", Size(500, 700, PageScheme::Light));
    copies.report(app, 1);
    let page = app.views().remove(0);
    let id = becomes(app, drives, 9, false).id;
    let acts = Runs {
        app,
        rig: &rig,
        copies,
    };
    let is = "const at = document.querySelector('button').getBoundingClientRect(); \
              return [innerWidth, innerHeight, at.x, at.y, document.documentElement.clientHeight, noticed.filter((one) => one !== 'focus' && one !== 'focusin')]";
    let scaled = |x, y| Place {
        x,
        y,
        width: 250.0,
        height: 350.0,
        under: false,
    };
    let mut found = Vec::new();
    for (run, (what, place)) in [
        ("hidden", None),
        ("under the title bar", Some(scaled(20.0, 0.0))),
        ("lower", Some(scaled(200.0, 90.0))),
        ("hidden again", None),
    ]
    .into_iter()
    .enumerate()
    {
        let is_there = watch(app, drives, place.map(|place| (id, place)));
        assert_eq!(is_there, place.is_some());
        app.wait(MOMENT);
        app.js(
            &page,
            "pointed.length = 0; document.body.style.background = 'white'",
        );
        let laid = app.js(&page, is);
        let report = acts.acted(run as u64 + 2, PageTarget::Test, vec![press("Paint")]);
        let pointed = app.js(&page, "return pointed");
        let look = look(app, drives, id);
        let red = look
            .as_ref()
            .map(|all| [2, 350, 697].map(|y| near(all.at(498, y), RED)));
        // SAFETY: a getter of WebKit's own, for what is printed.
        let inset: f64 = unsafe { msg_send![&*page, _topContentInset] };
        let done = report.steps_done;
        println!("{what}: {laid}, inset {inset}, clicks {done:?} at {pointed}, red {red:?}");
        found.push((what, laid, pointed, red));
    }
    for (what, laid, pointed, red) in found {
        assert_eq!(laid, json!([500, 700, 300, 250, 700, []]), "{what}");
        let pointed: Vec<(f64, f64)> = serde_json::from_value(pointed).expect("points");
        let is_in = |(x, y)| (300.0..380.0).contains(&x) && (250.0..290.0).contains(&y);
        assert!(
            !pointed.is_empty() && pointed.into_iter().all(is_in),
            "{what}"
        );
        assert_eq!(red, Some([true; 3]), "{what}");
    }
    drop(titled);
}

pub fn one_of_two_tests_is_shown_until_it_ends(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    rig.put("p", &[], &[("index.html", PAGE)]);
    let mut pages: Vec<Retained<WKWebView>> = Vec::new();
    for (run, agent) in [(1, 9), (2, 10)] {
        ask(&rig, run, agent, "p", USUAL);
        copies.report(app, run);
        let new = app.views().into_iter().find(|view| !pages.contains(view));
        pages.push(new.expect("the copy"));
    }
    let main = app.main_view();
    let [first, second] = [9, 10].map(|agent| becomes(app, drives, agent, false).id);
    let is_shown = |page: &WKWebView| up(app, &holder(page)) + 1 == up(app, &main);

    assert!(watch(app, drives, Some((first, SMALL))));
    becomes(app, drives, 9, true);
    assert!(is_shown(&pages[0]) && !is_shown(&pages[1]));
    // Each has a thread of its own, and the last one wished is shown, whichever comes first.
    for _ in 0..10 {
        let others = [second, first].map(|test| watching(drives, Some((test, SMALL))));
        assert!(watch(app, drives, Some((second, SMALL))));
        drop(others);
        assert!(!is_shown(&pages[0]) && is_shown(&pages[1]));
        app.wait(Duration::from_millis(20));
        assert!(!is_shown(&pages[0]) && is_shown(&pages[1]));
    }
    becomes(app, drives, 10, true);
    becomes(app, drives, 9, false);
    assert!(!is_shown(&pages[0]) && is_shown(&pages[1]));
    // The first is as it was: at its own size in the corner, right under its cover.
    let hidden = holder(&pages[0]);
    assert_eq!(hidden.frame(), hidden.bounds());
    let cover = content(app).subviews().objectAtIndex(up(app, &hidden) + 1);
    assert!(is_plain(&cover), "{cover:?}");
    assert_eq!(cover.frame(), hidden.frame());
    for page in &pages {
        let noticed = app.js(page, "return noticed");
        assert_eq!(noticed, Value::Array(Vec::new()));
    }

    // It ends while it is shown. What it was seen through may still be open, so its cover stays there, and
    // goes once nobody watches.
    let place = holder(&pages[1]);
    let before = content(app).subviews().len();
    drives.agent_gone(&host(), 10);
    assert!(app.until(|| test_of(drives, 10).is_none() && app.views() == pages[..1]));
    is_covered(app, &place);
    assert!(!watch(app, drives, None));
    assert_eq!(content(app).subviews().len(), before - 2);
    let first = test_of(drives, 9).expect("the other");
    assert!(!first.live && first.doing.state == TestState::Waiting);
}

/// Whether nothing shows through a view.
fn is_plain(view: &NSView) -> bool {
    view.downcast_ref::<NSBox>().is_some_and(|cover| {
        cover.boxType() == NSBoxType::Custom
            && !cover.isTransparent()
            && cover.fillColor().alphaComponent() >= 1.0
    })
}

/// That a cover is all there is in the place of a page that ended, right under Combine's.
#[track_caller]
fn is_covered(app: &App, place: &NSView) {
    assert_eq!(up(app, place) + 1, up(app, &app.main_view()));
    assert_eq!(place.frame(), from_top(app, (100.0, 50.0, 250.0, 200.0)));
    let within = place.subviews();
    assert_eq!(within.len(), 1);
    let cover = within.objectAtIndex(0);
    assert!(is_plain(&cover) && cover.frame() == place.bounds());
}

/// That WebKit hears nothing of the user's pointer, also when it asks for that again, as it does when
/// the Mac's scroll bars change.
#[track_caller]
fn follows_nothing(page: &WKWebView) {
    follow_again(page);
    assert!(page.trackingAreas().is_empty(), "the pointer is followed");
}

/// What WebKit does to follow the pointer in a view.
fn follow_again(page: &WKWebView) {
    let options = NSTrackingAreaOptions::MouseMoved
        | NSTrackingAreaOptions::MouseEnteredAndExited
        | NSTrackingAreaOptions::InVisibleRect
        | NSTrackingAreaOptions::ActiveAlways;
    // SAFETY: a plain area, whose owner is the view that has it.
    let area = unsafe {
        NSTrackingArea::initWithRect_options_owner_userInfo(
            NSTrackingArea::alloc(),
            page.frame(),
            options,
            Some(page),
            None,
        )
    };
    page.addTrackingArea(&area);
}

pub fn a_live_copy_never_takes_the_keyboard(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    let grabs = r#"<input autofocus><script>
        const grab = () => { focus(); document.querySelector("input").focus(); };
        grab(); setInterval(grab, 10); addEventListener("load", grab); </script>"#;
    rig.put("p", &[], &[("index.html", grabs)]);
    app.as_key(|| {
        stand_in(app);
        ask(&rig, 1, 9, "p", USUAL);
        copies.report(app, 1);
        let page = app.views().remove(0);
        let id = becomes(app, drives, 9, false).id;
        for place in [Some((id, SMALL)), None] {
            watch(app, drives, place);
            app.wait(Duration::from_millis(200));
            assert!(has_keyboard(app, &app.main_view()), "the copy took it");
            assert!(!has_keyboard(app, &page));
        }
    });
    assert!(!app.is_in_front());
}

pub fn a_crash_while_live_leaves_a_cover(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    rig.put("p", &[], &[("index.html", PAGE)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let page = app.views().remove(0);
    let id = becomes(app, drives, 9, false).id;
    // A page of the user's has its area, so that none in a copy says something.
    rig.put("mine", &[], &[("index.html", "<title>mine</title>")]);
    let mine = rig.shown("mine");
    let before = mine.trackingAreas().len();
    follow_again(&mine);
    assert_eq!(mine.trackingAreas().len(), before + 1);

    assert!(watch(app, drives, Some((id, SMALL))));
    let place = holder(&page);
    kill(&page);
    drop(page);
    assert!(app.until(|| !test_of(drives, 9).is_some_and(|test| test.live)));
    assert!(app.until(|| app.views().len() == 1));
    is_covered(app, &place);
    // Asked for again, it isn't there, and nothing is left of it.
    assert!(!watch(app, drives, Some((id, SMALL))));
    // SAFETY: a plain getter of a live view.
    assert!(unsafe { place.superview() }.is_none());
}

pub fn a_reload_of_combine_hides_what_is_live(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    rig.put("p", &[], &[("index.html", PAGE)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let page = app.views().remove(0);
    let id = becomes(app, drives, 9, false).id;
    assert!(watch(app, drives, Some((id, SMALL))));
    becomes(app, drives, 9, true);

    // It is gone with the first step of the new document, which can have drawn nothing by then, and a wish
    // of the one before that is still on its way doesn't bring it back.
    let seen = Rc::new(RefCell::new(None));
    let (of, view, saw) = (drives.clone(), page.clone(), Rc::clone(&seen));
    *app.on_load.borrow_mut() = Some(Box::new(move || {
        let before = lies_at(&view);
        let late = watching(&of, Some((id, SMALL)));
        hide_live_now(of.app_loaded());
        *saw.borrow_mut() = Some((before, lies_at(&view), late));
    }));
    app.main.load_html("<title>main</title>").expect("it loads");
    assert!(app.until(|| seen.borrow().is_some()));
    *app.on_load.borrow_mut() = None;
    let (before, after, late) = seen.take().expect("seen");
    assert_eq!((before, after), ((100.0, 480.0 - 50.0 - 200.0), (0.0, 0.0)));
    assert!(app.until(|| late.try_recv() == Ok(false)));
    assert!(lies_at(&page) == (0.0, 0.0));
    becomes(app, drives, 9, false);
    // The new one can watch it.
    assert!(watch(app, drives, Some((id, SMALL))));
    assert!(lies_at(&page) != (0.0, 0.0));
    assert!(!watch(app, drives, None));
}

/// Where the holder of a page is. One that is hidden is in the corner.
fn lies_at(page: &WKWebView) -> (f64, f64) {
    let origin = holder(page).frame().origin;
    (origin.x, origin.y)
}

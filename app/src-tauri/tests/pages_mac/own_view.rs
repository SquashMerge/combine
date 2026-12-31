//! Keys with Command (#563). No page gets one from an agent, whoever opened it. Combine's own view,
//! which only a test program lets an agent into, takes Combine's shortcuts and no other.

use std::path::Path;
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::pages::drive::Times;
use combine_app::pages::hold::{Hold, HoldEnd};
use combine_app::pages::mac::own_view::use_this_view;
use combine_app::pages::steps::{CommandKeys, Trouble};
use combine_protocol::{PageAt, PageStep, PageTarget};
use objc2::rc::Retained;
use objc2::MainThreadOnly;
use objc2_foundation::{NSPoint, NSRect, NSSize, NSString};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
use serde_json::json;

use super::app::{App, Rig};
use super::pages::runs::{ask, hit, wait, write, Runs, USUAL};
use super::window::{stand_in, terminal};

/// Combine's shortcuts, by the names a step gives them.
const OURS: [&str; 4] = ["Meta+k", "Meta+,", "Shift+Meta+[", "Shift+Meta+]"];

/// Notes each key that reaches a page, and keeps it there, as Combine does with its shortcuts. It
/// listens once for each document: the cases share the main view, and one before may have asked too.
const NOTES: &str = "if (!window.keys) addEventListener('keydown', (event) => {
    keys.push([event.code, event.metaKey, event.shiftKey, event.isTrusted]);
    if (event.metaKey) event.preventDefault();
}, true);
window.keys = [];";

/// What came of each step in `view`, done on a thread of its own as an agent's run does.
type Done = Vec<Result<bool, Trouble>>;

fn does(
    app: &App,
    view: &Retained<WKWebView>,
    commands: CommandKeys,
    steps: Vec<PageStep>,
) -> Done {
    does_with(app, view, commands, steps, (0, &|| {}))
}

/// The same, with `meanwhile` done on the main thread just before the `at`th thing the steps ask of
/// it, counted from 1. For a key these are the guard, our script, and the key's going down and up.
fn does_with(
    app: &App,
    view: &Retained<WKWebView>,
    commands: CommandKeys,
    steps: Vec<PageStep>,
    (at, meanwhile): (usize, &dyn Fn()),
) -> Done {
    // SAFETY: a getter of a live view on the main thread.
    let delegate = || unsafe { view.navigationDelegate() }.map(|it| Retained::as_ptr(&it));
    let before = delegate();
    let (ask, asked) = mpsc::channel();
    let ask = Mutex::new(ask);
    let held = use_this_view(
        view,
        Box::new(move |call| {
            let _ = ask.lock().unwrap().send(call);
        }),
        commands,
        Arc::new(Hold::default()),
        Instant::now() + Duration::from_secs(15),
        app.mtm,
    );
    assert_ne!(delegate(), before);
    let (tell, told) = mpsc::channel();
    let run = thread::spawn(move || {
        let mut waited = Duration::ZERO;
        let done: Done = steps.iter().map(|one| held.act(one, &mut waited)).collect();
        held.release();
        let _ = tell.send(done);
    });
    let (mut done, mut count) = (None, 0);
    app.until(|| {
        while let Ok(call) = asked.try_recv() {
            count += 1;
            if count == at {
                meanwhile();
            }
            call();
        }
        // The last of the calls is there before this.
        done = done.take().or_else(|| told.try_recv().ok());
        done.is_some() && delegate() == before
    });
    assert!(count >= at, "only {count} calls");
    assert_eq!(delegate(), before, "the view has its own delegate again");
    run.join().expect("the run's thread");
    done.expect("the steps ended")
}

/// Puts another document in `view`, which notes its keys.
fn replace(app: &App, view: &WKWebView, title: &str) {
    let page = format!("<title>{title}</title><textarea autofocus></textarea>");
    // SAFETY: calls on a live view on the main thread.
    unsafe { view.loadHTMLString_baseURL(&NSString::from_str(&page), None) };
    let is_there = || unsafe { view.title() }.is_some_and(|now| now.to_string() == title);
    assert!(app.until(is_there), "the document {title}");
    app.js(view, NOTES);
}

/// A view in the app's window that is neither Combine's own nor a page's.
fn another_view(app: &App, title: &str) -> Retained<WKWebView> {
    let size = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(300.0, 200.0));
    // SAFETY: a plain view, made on the main thread.
    let view = unsafe {
        WKWebView::initWithFrame_configuration(
            WKWebView::alloc(app.mtm),
            size,
            &WKWebViewConfiguration::new(app.mtm),
        )
    };
    let content = app.window.contentView().expect("a content view");
    content.addSubview(&view);
    replace(app, &view, title);
    view
}

/// In an agent's test copy and in the page the user has open. An app's hidden page is in
/// `support/pages/through.rs`.
pub fn no_page_gets_a_command_key(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", "<title>p</title><input>")]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().into_iter().find(|view| *view != shown);
    let copy = copy.expect("the copy");
    app.as_key(|| {
        stand_in(app);
        let mut run = 2;
        for (target, view) in [(PageTarget::Test, &copy), (PageTarget::Shown, &shown)] {
            app.js(view, NOTES);
            for key in OURS.into_iter().chain(["Meta+c", "Meta+v"]) {
                let report = runs.acted(run, target, vec![hit(key), wait(1)]);
                run += 1;
                assert_eq!(report.steps_done, Some(0), "{target:?} {key}");
                let problem = report.problem.expect("a reason");
                assert!(problem.contains("Command"), "{target:?} {key}: {problem}");
            }
            assert_eq!(app.js(view, "return keys"), json!([]), "{target:?}");
            // Its keys do come, so the above says something.
            runs.done(run, target, vec![hit("k")]);
            run += 1;
            let k = json!([["KeyK", false, false, true]]);
            assert_eq!(app.js(view, "return keys"), k, "{target:?}");
        }
        // Nor by the way into Combine's own view.
        for refused in does(app, &shown, CommandKeys::OfCombine, OURS.map(hit).to_vec()) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("Command")),
                "{refused:?}"
            );
        }
        let k = json!([["KeyK", false, false, true]]);
        assert_eq!(app.js(&shown, "return keys"), k);
        assert_eq!(terminal(app), json!([]));
    });
    assert!(!app.is_in_front());
}

pub fn combines_own_view_takes_its_shortcuts(app: &App, dir: &Path) {
    // The engine sets up what drops the keys nobody took.
    let _rig = Rig::new(app, dir);
    let main = app.main_view();
    app.as_key(|| {
        stand_in(app);
        app.js(&main, NOTES);
        let steps: Vec<_> = OURS.into_iter().map(hit).collect();
        let done = does(app, &main, CommandKeys::OfCombine, steps);
        assert_eq!(done, vec![Ok(false); OURS.len()]);
        assert_eq!(
            app.js(&main, "return keys"),
            json!([
                ["KeyK", true, false, true],
                ["Comma", true, false, true],
                ["BracketLeft", true, true, true],
                ["BracketRight", true, true, true],
            ])
        );

        // No other key with Command, and what every page takes.
        app.js(&main, "keys.length = 0;");
        let steps = ["Meta+c", "Meta+v", "Meta+q", "Shift+Meta+k"].map(hit);
        for refused in does(app, &main, CommandKeys::OfCombine, steps.to_vec()) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("no shortcut")),
                "{refused:?}"
            );
        }
        assert_eq!(app.js(&main, "return keys"), json!([]));
        let steps = vec![hit("a"), write("bc")];
        let done = does(app, &main, CommandKeys::OfCombine, steps);
        assert_eq!(done, vec![Ok(false); 2]);
        let value = "return document.querySelector('textarea').value";
        assert_eq!(app.js(&main, value), json!("abc"));

        // The same way into a view that doesn't say so.
        app.js(&main, "keys.length = 0;");
        let steps = OURS.into_iter().map(hit).collect();
        for refused in does(app, &main, CommandKeys::default(), steps) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("Command")),
                "{refused:?}"
            );
        }
        assert_eq!(app.js(&main, "return keys"), json!([]));
    });
    assert!(!app.is_in_front());
}

/// Nor does a view beside Combine's own in its window, which is no page either, also when it is let
/// into as Combine's own.
pub fn no_other_view_gets_a_command_key(app: &App, dir: &Path) {
    let _rig = Rig::new(app, dir);
    let main = app.main_view();
    app.as_key(|| {
        app.js(&main, NOTES);
        let other = another_view(app, "other");
        let steps = OURS.into_iter().map(hit).collect();
        for refused in does(app, &other, CommandKeys::OfCombine, steps) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("Command")),
                "{refused:?}"
            );
        }
        assert_eq!(app.js(&other, "return keys"), json!([]));
        // Its keys do come, so the above says something.
        let done = does(app, &other, CommandKeys::OfCombine, vec![hit("k")]);
        assert_eq!(done, [Ok(false)]);
        let k = json!([["KeyK", false, false, true]]);
        assert_eq!(app.js(&other, "return keys"), k);
        assert_eq!(app.js(&main, "return keys"), json!([]));
        other.removeFromSuperview();
    });
    assert!(!app.is_in_front());
}

/// Another document in Combine's own view, or another view in its place, gets nothing of a step that
/// was for the one before.
pub fn a_step_stays_in_its_view_and_document(app: &App, dir: &Path) {
    let _rig = Rig::new(app, dir);
    let main = app.main_view();
    let shortcut = || vec![hit("Meta+k")];
    app.as_key(|| {
        // Before our script, before the key goes down, and before a click.
        let click = || {
            let at = PageAt::Point { x: 20, y: 20 };
            vec![PageStep::Click { at }]
        };
        for (steps, at) in [(shortcut(), 2), (shortcut(), 3), (click(), 2), (click(), 3)] {
            replace(app, &main, "first");
            let next = || {
                replace(app, &main, "next");
                app.js(
                    &main,
                    "addEventListener('pointerdown', () => keys.push('pressed'), true);",
                );
            };
            let done = does_with(app, &main, CommandKeys::OfCombine, steps, (at, &next));
            assert!(
                matches!(&done[..], [Err(Trouble::Step(why))] if why.contains("another document")),
                "{at}: {done:?}"
            );
            app.wait(Duration::from_millis(100));
            assert_eq!(app.js(&main, "return keys"), json!([]), "{at}");
        }

        for at in [1, 2, 3] {
            let own = another_view(app, "own");
            let other = another_view(app, "other");
            let guard = "return Object.hasOwn(window, Symbol.for('combine.guard'))";
            let gone = || {
                // Its place is another's now.
                own.removeFromSuperview();
            };
            let steps = vec![hit("k"), hit("k")];
            let done = does_with(app, &own, CommandKeys::default(), steps, (at, &gone));
            let ended = Err(Trouble::Ended(HoldEnd::PageGone));
            assert_eq!(done, [ended.clone(), ended], "{at}");
            assert_eq!(app.js(&other, "return keys"), json!([]), "{at}");
            assert_eq!(app.js(&own, "return keys"), json!([]), "{at}");
            assert_eq!(app.js(&own, guard), json!(false), "{at}");
            other.removeFromSuperview();
        }
        // As it was before the cases.
        replace(app, &main, "main");
    });
    assert!(!app.is_in_front());
}

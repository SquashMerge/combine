//! Keys with Command (#563). No page gets one from an agent, whoever opened it. Combine's own view,
//! which only a test program lets an agent into, takes Combine's shortcuts and no other.

use std::cell::RefCell;
use std::path::Path;
use std::sync::{mpsc, Arc};
use std::thread;
use std::time::{Duration, Instant};

use combine_app::pages::drive::Times;
use combine_app::pages::hold::Hold;
use combine_app::pages::mac::own_view::use_this_view;
use combine_app::pages::steps::{CommandKeys, Trouble};
use combine_protocol::{PageStep, PageTarget};
use objc2::rc::Retained;
use objc2_web_kit::WKWebView;
use serde_json::json;

use super::app::{App, Rig};
use super::pages::runs::{ask, hit, wait, write, Runs, USUAL};
use super::window::{stand_in, terminal};

/// Combine's shortcuts, by the names a step gives them.
const OURS: [&str; 4] = ["Meta+k", "Meta+,", "Shift+Meta+[", "Shift+Meta+]"];

/// Notes each key that reaches a page, and keeps it there, as Combine does with its shortcuts.
const NOTES: &str = "window.keys = []; addEventListener('keydown', (event) => {
    keys.push([event.code, event.metaKey, event.shiftKey, event.isTrusted]);
    if (event.metaKey) event.preventDefault();
}, true);";

thread_local! {
    /// The view the steps are for. Read on the main thread, where it is put.
    static VIEW: RefCell<Option<Retained<WKWebView>>> = const { RefCell::new(None) };
}

/// Does each step in `view`, on a thread of its own as an agent's run does.
fn does(
    app: &App,
    view: Retained<WKWebView>,
    commands: CommandKeys,
    steps: Vec<PageStep>,
) -> Vec<Result<bool, Trouble>> {
    VIEW.set(Some(view));
    let held = use_this_view(
        app.call(),
        |_| VIEW.with_borrow(Clone::clone),
        commands,
        Arc::new(Hold::default()),
        Instant::now() + Duration::from_secs(15),
    );
    let (tell, told) = mpsc::channel();
    let run = thread::spawn(move || {
        let mut waited = Duration::ZERO;
        let done: Vec<_> = steps.iter().map(|one| held.act(one, &mut waited)).collect();
        held.release();
        let _ = tell.send(done);
    });
    let mut done = None;
    app.until(|| {
        done = told.try_recv().ok();
        done.is_some()
    });
    let done = done.expect("the steps ended");
    run.join().expect("the run's thread");
    // The guard goes on the main thread.
    app.wait(Duration::from_millis(50));
    VIEW.set(None);
    done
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
        assert_eq!(terminal(app), json!([]));
    });
    assert!(!app.is_in_front());
}

pub fn combines_own_view_takes_its_shortcuts(app: &App, _: &Path) {
    let main = app.main_view();
    app.as_key(|| {
        stand_in(app);
        app.js(&main, NOTES);
        let steps: Vec<_> = OURS.into_iter().map(hit).collect();
        let done = does(app, main.clone(), CommandKeys::OfCombine, steps);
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
        for refused in does(app, main.clone(), CommandKeys::OfCombine, steps.to_vec()) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("no shortcut")),
                "{refused:?}"
            );
        }
        assert_eq!(app.js(&main, "return keys"), json!([]));
        let steps = vec![hit("a"), write("bc")];
        let done = does(app, main.clone(), CommandKeys::OfCombine, steps);
        assert_eq!(done, vec![Ok(false); 2]);
        let value = "return document.querySelector('textarea').value";
        assert_eq!(app.js(&main, value), json!("abc"));

        // The same way into a view that doesn't say so.
        app.js(&main, "keys.length = 0;");
        let steps = OURS.into_iter().map(hit).collect();
        for refused in does(app, main.clone(), CommandKeys::default(), steps) {
            assert!(
                matches!(&refused, Err(Trouble::Step(why)) if why.contains("Command")),
                "{refused:?}"
            );
        }
        assert_eq!(app.js(&main, "return keys"), json!([]));
    });
    assert!(!app.is_in_front());
}

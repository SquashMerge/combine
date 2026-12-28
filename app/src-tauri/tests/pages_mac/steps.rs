//! What an agent does in a page: in its own test copy, and in the page the user has open, which
//! stays the user's.

use std::path::Path;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use combine_app::pages::address::{PageKey, StoreId};
use combine_app::pages::drive::Times;
use combine_app::pages::engine::{Engine, PageContent, Place, Script, ViewId};
use combine_app::pages::hold::{Hold, HoldEnd};
use combine_app::pages::mac::{MacEngine, Needs};
use combine_app::pages::needs::Approved;
use combine_app::pages::sdk::Saves;
use combine_app::pages::serve::PageFolder;
use combine_app::pages::service::{PageState, PagesQueue};
use combine_protocol::{
    PageAt, PageControl, PageEnd, PageHosts, PageOutcome, PageRefusal, PageReport, PageScheme,
    PageStep, PageTarget, PageTask,
};
use objc2_app_kit::NSEventModifierFlags;
use serde_json::json;

use super::app::{host, page_ref, rules_dir, App, Copies, Rig};
use super::drives::{ask, ask_for, copy, USUAL};
use super::own::wheel;
use super::window::{click, has_keyboard, key, stand_in, terminal};

const TEST: PageTarget = PageTarget::Test;
const SHOWN: PageTarget = PageTarget::Shown;

fn press(on: &str) -> PageStep {
    let text = on.to_owned();
    PageStep::Click {
        at: PageAt::Text { text },
    }
}

fn write(text: &str) -> PageStep {
    PageStep::Type {
        text: text.to_owned(),
        at: None,
        clear: false,
    }
}

fn hit(key: &str) -> PageStep {
    PageStep::Key {
        key: key.to_owned(),
    }
}

fn wait(ms: u64) -> PageStep {
    PageStep::Wait {
        ms: Some(ms),
        text: None,
    }
}

struct Runs<'a> {
    app: &'a App,
    rig: &'a Rig<'a>,
    copies: &'a Copies,
}

impl Runs<'_> {
    fn act(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) {
        ask_for(self.rig, run, 9, "p", PageTask::Act { target, steps });
    }

    #[track_caller]
    fn acted(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) -> PageReport {
        self.act(run, target, steps);
        self.copies.report(self.app, run).0
    }

    #[track_caller]
    fn done(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) -> PageReport {
        let all = u32::try_from(steps.len()).unwrap();
        let report = self.acted(run, target, steps);
        assert_eq!(report.steps_done, Some(all), "{report:?}");
        assert_eq!((&report.problem, report.ended), (&None, None));
        report
    }

    #[track_caller]
    fn refused(&self, run: u64) -> PageRefusal {
        match self.copies.answer(self.app, run).0 {
            PageOutcome::Refused { why } => why,
            other @ PageOutcome::Done { .. } => panic!("{other:?}"),
        }
    }

    #[track_caller]
    fn says(&self, run: u64, target: PageTarget) -> PageReport {
        ask_for(self.rig, run, 9, "p", PageTask::Read { target });
        self.copies.report(self.app, run).0
    }
}

const FORM: &str = r#"<!doctype html><title>form</title>
  <style>body { margin: 0 } #far { margin-top: 2000px }</style>
  <button id="go">Go on</button> <input id="name" placeholder="Name" value="old">
  <textarea aria-label="Notes"></textarea> <div id="rich" contenteditable aria-label="Rich"></div>
  <label>Size <select id="size"><option value="s">Small</option><option value="l">Large</option></select></label>
  <input id="day" type="date" aria-label="Day"> <input type="password" aria-label="Secret" value="hunter2">
  <button disabled>Never</button> <p style="display:none">not in sight</p>
  <div id="host"></div> <iframe srcdoc="<button onclick='parent.said(1, event)'>Framed</button>"></iframe>
  <button id="far">Far away</button>
  <script>
    window.got = [];
    window.said = (what, event) => got.push([what, event.isTrusted]);
    document.getElementById("go").onclick = (event) => said("go", event);
    document.getElementById("far").onclick = (event) => said("far", event);
    document.getElementById("name").onkeydown = (event) => said(event.key, event);
    document.getElementById("size").onchange = (event) => said(event.target.value, { isTrusted: false });
    const root = document.getElementById("host").attachShadow({ mode: "open" });
    root.innerHTML = "<button>Shadowed</button>";
    root.querySelector("button").onclick = (event) => {
      said("shadow", event);
      setTimeout(() => document.body.append("It is ready"), 300);
    };
    // What the page would do with the user's own things.
    document.getElementById("rich").onclick = async (event) => {
      const own = /native code/.test(document.execCommand) || /native code/.test(navigator.clipboard?.writeText ?? "")
        || /native code/.test(HTMLInputElement.prototype.showPicker);
      if (own) return said("unguarded", event);
      const tried = [document.execCommand("copy")];
      try { await navigator.clipboard.writeText("x"); tried.push("wrote"); } catch (error) { tried.push(error.name); }
      try { document.getElementById("day").showPicker(); tried.push("shown"); } catch (error) { tried.push(error.name); }
      said(tried.join(), event);
    };
    window.values = () => [...document.querySelectorAll("input,textarea,select")].map((el) => el.value).join("|")
      + "|" + document.getElementById("rich").textContent;
  </script>"#;

fn control<'a>(report: &'a PageReport, name: &str) -> &'a PageControl {
    let controls = &report.view.as_ref().expect("a view").controls;
    let found = controls.iter().find(|control| control.name == name);
    found.unwrap_or_else(|| panic!("no {name}: {controls:?}"))
}

pub fn an_agent_uses_its_copy(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", FORM)]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    ask_for(&rig, 1, 9, "p", PageTask::Read { target: TEST });
    assert_eq!(runs.refused(1), PageRefusal::NoCopy);
    ask(&rig, 2, 9, "p", USUAL);
    copies.report(app, 2);
    let copy = app.views().into_iter().find(|view| *view != shown);
    let copy = copy.expect("the copy");

    let read = runs.says(3, TEST);
    let view = read.view.as_ref().expect("a view");
    assert!(view.text.contains("Go on") && !view.text.contains("not in sight"));
    assert_eq!((view.width, view.height), (500, 400));
    assert!(view.scroll_height > 2000);
    assert_eq!(control(&read, "Name").value.as_deref(), Some("old"));
    assert_eq!(control(&read, "Secret").value.as_deref(), Some("(hidden)"));
    assert!(control(&read, "Never").disabled);
    assert_eq!(control(&read, "Size").value.as_deref(), Some("Small"));
    let number = |name: &str| control(&read, name).control;
    let at = |name: &str| PageAt::Control {
        control: number(name),
    };

    let clear = |name: &str, text: &str| PageStep::Type {
        text: text.to_owned(),
        at: Some(at(name)),
        clear: true,
    };
    let choose = |name: &str, value: &str| PageStep::Choose {
        control: number(name),
        value: value.to_owned(),
    };
    runs.done(
        4,
        TEST,
        vec![
            press("go on"),
            clear("Name", "Ada é"),
            hit("Enter"),
            hit("Shift+a"),
            hit("Tab"),
            write("two\nlines"),
            clear("Rich", "bold"),
            choose("Size", "Large"),
            choose("Day", "2026-12-27"),
            PageStep::Click { at: at("Framed") },
            PageStep::Click { at: at("Shadowed") },
            PageStep::Wait {
                ms: Some(5_000),
                text: Some("it is ready".to_owned()),
            },
            press("Far away"),
        ],
    );
    let tried = "false,NotAllowedError,NotAllowedError";
    assert_eq!(
        app.js(&copy, "return got"),
        json!([
            ["go", true],
            ["Enter", true],
            ["A", true],
            ["Tab", true],
            [tried, true],
            ["l", false],
            [1, true],
            ["shadow", true],
            ["far", true]
        ])
    );
    assert_eq!(
        app.js(&copy, "return values()"),
        json!("Ada éA|two\nlines|l|2026-12-27|hunter2|bold")
    );

    // Down, and by a wheel's event, which a page can refuse.
    app.js(
        &copy,
        "scrollTo(0, 0); addEventListener('wheel', (event) => { window.wheel = [event.isTrusted, event.deltaY]; });",
    );
    let (dx, dy, at) = (0, 300, None);
    runs.done(5, TEST, vec![PageStep::Scroll { dx, dy, at }, wait(400)]);
    assert_eq!(app.js(&copy, "return wheel[0]"), json!(true));
    let down = app.js(&copy, "return scrollY").as_f64().unwrap();
    assert!((250.0..=350.0).contains(&down), "{down}");

    // What was written to the console since, and not what was before.
    app.js(&copy, "console.log('before')");
    app.js(
        &copy,
        "document.getElementById('go').addEventListener('click', () => { console.log('since'); nothing.here(); })",
    );
    let report = runs.done(6, TEST, vec![press("Go on")]);
    let lines: Vec<&str> = report.console.iter().map(|line| &*line.level).collect();
    assert_eq!(lines, ["log", "error"], "{report:?}");
    assert!(report.picture.is_some());

    // The one the user has open is as it was.
    assert_eq!(app.js(&shown, "return got"), json!([]));
    assert_eq!(app.js(&shown, "return values()"), json!("old||s||hunter2|"));
}

pub fn a_number_names_one_control_for_good(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<title>numbers</title><button>One</button><button>Two</button>
      <label><!--v-if-->Size <span style="display:none">secret hint</span><b style="opacity:0">unseen</b>
        <i style="display:contents">in cm</i> <select><option>a</option><option>b</option></select></label>
      <iframe srcdoc="<select aria-label='Framed'><option>a</option><option>b</option></select>"></iframe>"#;
    rig.put("p", &[], &[("index.html", page)]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let refused = |run: u64, step: PageStep| {
        let report = runs.acted(run, SHOWN, vec![step]);
        let problem = report.problem.expect("a reason");
        assert!(problem.contains("page_read again"), "{run}: {problem}");
    };
    let press = |control: u32| PageStep::Click {
        at: PageAt::Control { control },
    };
    let choose = |control: u32| PageStep::Choose {
        control,
        value: "b".to_owned(),
    };
    let read = runs.says(1, SHOWN);
    let [one, two, size, framed] =
        ["One", "Two", "Size in cm", "Framed"].map(|name| control(&read, name).control);
    runs.done(2, SHOWN, vec![press(one), choose(size), choose(framed)]);

    // One that left the page has no number until it is back, and then the one it had.
    app.js(
        &shown,
        "window.one = document.querySelector('button'); one.remove();",
    );
    refused(3, press(one));
    app.js(&shown, "document.body.prepend(one);");
    assert_eq!(control(&runs.says(4, SHOWN), "One").control, one);
    // One of a frame that is gone is still in the frame's document.
    app.js(
        &shown,
        "const frame = document.querySelector('iframe');
         window.framed = frame.contentDocument.querySelector('select');
         framed.value = 'a'; frame.remove();",
    );
    refused(5, choose(framed));
    assert_eq!(app.js(&shown, "return framed.value"), json!("a"));

    // Another agent reads the document that comes next; what this one knows is of no use there.
    app.js(&shown, "window.old = true;");
    unsafe { shown.reload() };
    let loaded = "return window.old === undefined && document.readyState === 'complete'";
    assert!(app.until(|| app.js(&shown, loaded) == json!(true)));
    refused(6, press(two));
    ask_for(&rig, 7, 8, "p", PageTask::Read { target: SHOWN });
    let read = copies.report(app, 7).0;
    let now = &read.view.as_ref().expect("a view").controls;
    assert_eq!(now.len(), 4, "{now:?}");
    let old = [one, two, size, framed];
    assert!(now.iter().all(|now| !old.contains(&now.control)), "{now:?}");
    refused(8, press(two));
    refused(9, choose(size));
}

pub fn steps_that_cant_be_done_say_so(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<select aria-label="List"><option>a</option></select><input type="file" aria-label="File">
      <input type="date" aria-label="Day"><button id="under" style="position:absolute;top:200px;left:0">Under</button>
      <div style="position:absolute;top:180px;left:0;width:200px;height:80px;background:red"></div>
      <input aria-label="Fixed" readonly><p style="visibility:hidden">Hidden words</p>
      <a href="https://example.com/">Away</a> <button disabled onclick="window.hit = 1">Off</button>
      <span role="button" aria-disabled="true">Not yet</span>"#;
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let typed = |on: &str| PageStep::Type {
        text: "x".to_owned(),
        at: Some(PageAt::Text {
            text: on.to_owned(),
        }),
        clear: false,
    };
    let far = PageStep::Click {
        at: PageAt::Point { x: 900, y: 10 },
    };
    let gone = PageStep::Click {
        at: PageAt::Control { control: 77 },
    };
    let late = PageStep::Wait {
        ms: Some(300),
        text: Some("never".to_owned()),
    };
    for (run, (bad, why)) in (2..).zip([
        (press("List"), "choose"),
        (press("File"), "choose"),
        (press("Day"), "choose"),
        (press("Under"), "over it"),
        (press("Off"), "disabled"),
        (press("Not yet"), "disabled"),
        (press("Hidden words"), "nothing in sight"),
        (press("no such words"), "nothing in sight"),
        (write("x"), "no field"),
        (typed("Fixed"), "written in"),
        (far, "shows 0 to 500"),
        (gone, "page_read"),
        (late, "didn't come"),
        (hit("Return"), "no key"),
        (hit("Meta+c"), "Command"),
    ]) {
        // The step before it is done, the one after it isn't.
        let report = runs.acted(run, TEST, vec![wait(1), bad.clone(), wait(1)]);
        assert_eq!(report.steps_done, Some(1), "{bad:?}");
        let problem = report.problem.expect("a reason");
        assert!(
            problem.starts_with("step 2: ") && problem.contains(why),
            "{bad:?}: {problem}"
        );
        assert!(report.picture.is_some());
    }
    // Every cut goes through an emoji, half of which is no text.
    let cut = |at: usize| format!("{}\u{1f600} more", "a".repeat(at));
    let long = format!(
        "<title>long</title><button>{}</button><input aria-label='Field' value='{}'><p>{}</p>",
        cut(119),
        cut(199),
        cut(40_000)
    );
    // The text starts with the button's, and the cut of it is tried at both halves.
    for (run, more) in [(40, ""), (42, "b")] {
        let long = long.replace("<p>", &format!("<p>{more}{}", "\u{1f600}".repeat(20_000)));
        rig.put("q", &[], &[("index.html", &long)]);
        ask(&rig, run, 8, "q", USUAL);
        copies.report(app, run);
        ask_for(&rig, run + 1, 8, "q", PageTask::Read { target: TEST });
        let report = copies.report(app, run + 1).0;
        assert_eq!(report.problem, None);
        let view = report.view.expect("what it shows");
        assert_eq!(view.controls.len(), 2);
        assert!(view.controls[0].name.starts_with("aaa"));
        assert!(view.text.len() > 30_000 && view.text_more > 0);
    }
    // A link stays unopened, and says so.
    let report = runs.done(30, TEST, vec![press("Away")]);
    let told = report.console.iter().any(|line| line.level == "refused");
    assert!(told, "{report:?}");
}

pub fn an_agents_keys_reach_that_page_alone(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", "<title>p</title><input>")]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    app.as_key(|| {
        stand_in(app);
        let main = app.main_view();
        ask(&rig, 1, 9, "p", USUAL);
        copies.report(app, 1);
        for (run, target) in [(2, TEST), (3, SHOWN)] {
            // Nothing in the page takes these, so WebKit gives them back to the app.
            let keys = ["a", "Enter", "Escape", "ArrowDown", "Control+c", "Tab"];
            runs.done(run, target, keys.map(hit).to_vec());
            let field = PageStep::Click {
                at: PageAt::Point { x: 20, y: 15 },
            };
            runs.done(
                run + 10,
                target,
                vec![field, write("in the page"), hit("b")],
            );
            assert_eq!(terminal(app), json!([]), "{target:?}");
            assert!(has_keyboard(app, &main), "{target:?}");
        }
        let value = "return document.querySelector('input').value";
        assert_eq!(app.js(&shown, value), json!("in the pageb"));
        // What the user types meanwhile, and after it, is theirs, and ends nothing.
        runs.act(20, SHOWN, vec![wait(1_500), hit("c")]);
        app.wait(Duration::from_millis(300));
        key(app, "x", 7, NSEventModifierFlags::empty());
        let report = copies.report(app, 20).0;
        assert_eq!((report.steps_done, report.ended), (Some(2), None));
        key(app, "y", 16, NSEventModifierFlags::empty());
        assert_eq!(terminal(app), json!(["x", "y"]));
        let value = "return document.querySelector('textarea').value";
        assert_eq!(app.js(&main, value), json!("xy"));
    });
    assert!(!app.is_in_front());
}

/// The agent was let in, and the user clicks before the view hears of it. The engine is alone here:
/// what it told the pages' thread of the click comes too late for the agent's next event.
pub fn a_click_as_an_agent_takes_the_page_counts(app: &App, dir: &Path) {
    const ALONE: Duration = Duration::from_secs(30);
    let key = PageKey::new(&page_ref("p"), "key");
    let store = StoreId::new(&key, 0);
    let queue = PagesQueue::default();
    let main = app.main_view().into_super();
    let needs = Needs::new(rules_dir(dir));
    let engine = MacEngine::new(main, needs, queue.engine(), app.call(), app.mtm);
    let view = ViewId(1);
    let text: Arc<[u8]> = Arc::from(&b"<h1>one</h1>"[..]);
    let content = PageContent {
        key,
        store: Some(store),
        hosts: PageHosts::default(),
        files: PageFolder([("index.html".to_owned(), text)].into()),
        saves: Saves::InView,
        resume: None,
        scheme: PageScheme::Light,
    };
    let place = Place {
        width: 640.0,
        height: 480.0,
        ..Place::default()
    };
    engine.open(view, content, place, true);
    assert!(app.until(|| app.views().len() == 1), "the page's view");
    let takes = |alone| {
        let hold = Arc::new(Hold::default());
        engine.hold(view, Some(Arc::clone(&hold)), alone);
        app.wait(Duration::from_millis(50));
        engine.hold(view, None, Duration::ZERO);
        hold.ended()
    };
    app.as_key(|| {
        // To scroll over it is only to look.
        wheel(app, 300.0, 200.0);
        assert_eq!(takes(ALONE), None);
        click(app, 300.0, 200.0);
        assert_eq!(takes(ALONE), Some(HoldEnd::UserTookOver));
        // One they left alone for that long, and a page of the agent's own.
        assert_eq!(takes(Duration::ZERO), None);
    });
    engine.close(view);
    assert!(app.until(|| app.views().is_empty()), "the view is gone");
    // WebKit deletes no store that what is left of a view still uses.
    let left = store.to_string();
    let gone = app.until(|| {
        engine.delete(store);
        app.wait(Duration::from_millis(100));
        !app.stores().contains(&left)
    });
    assert!(gone, "its store is still there");
}

pub fn user_takes_over(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        leave_alone: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = &rig.copies(dir, times);
    let page = "<title>its title</title><input>
        <button onclick='window.hit = (window.hit ?? 0) + 1'>Count</button>
        <script>onclick = onkeydown = () => console.log('what the user did')</script>";
    rig.put("p", &[], &[("index.html", page)]);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    runs.act(1, SHOWN, vec![press("Count")]);
    assert_eq!(runs.refused(1), PageRefusal::NotShown);
    let shown = rig.shown("p");
    let native = "return /native code/.test(document.execCommand)";
    let driven = |wanted: Option<&str>| {
        rig.event(
            "p",
            |state| matches!(state, PageState::Driven { agent } if agent.as_deref() == wanted),
        );
    };
    app.as_key(|| {
        stand_in(app);
        runs.done(2, SHOWN, vec![press("Count")]);
        driven(Some("agent 9"));
        driven(None);
        assert_eq!(app.js(&shown, "return window.hit"), json!(1));

        // To scroll over it is only to look: it takes the page from no agent.
        runs.act(20, SHOWN, vec![wait(700)]);
        app.wait(Duration::from_millis(200));
        wheel(app, 300.0, 200.0);
        let report = copies.report(app, 20).0;
        assert_eq!((report.steps_done, report.ended), (Some(1), None));
        driven(Some("agent 9"));
        driven(None);
        // Between two calls too the page is theirs once they click in it.
        click(app, 300.0, 200.0);
        runs.act(6, SHOWN, vec![press("Count")]);
        assert_eq!(runs.refused(6), PageRefusal::UserTookOver);
        app.wait(Duration::from_millis(1_100));

        // The user's click, a key of theirs in the page, and Stop each end it before the next step.
        // A page is guarded from the first step on that makes an event in it.
        let (dx, dy, at) = (0, 1, None);
        let first = PageStep::Scroll { dx, dy, at };
        let slow = || vec![first.clone(), wait(4_000), press("Count")];
        for (run, by) in [(3, "click"), (4, "key"), (5, "stop")] {
            runs.act(run, SHOWN, slow());
            assert!(app.until(|| app.js(&shown, native) == json!(false)), "{by}");
            // The first step is done by then.
            app.wait(Duration::from_millis(700));
            let began = Instant::now();
            match by {
                "click" => click(app, 300.0, 200.0),
                "key" => key(app, "z", 6, NSEventModifierFlags::empty()),
                _ => rig.hosts.drives.stop_shown(&page_ref("p")),
            }
            let report = copies.report(app, run).0;
            assert!(began.elapsed() < Duration::from_secs(2), "{by}");
            let end = if by == "stop" {
                PageEnd::Stopped
            } else {
                PageEnd::UserTookOver
            };
            assert_eq!((report.steps_done, report.ended), (Some(1), Some(end)));
            // It is theirs again: nothing of it is told, not even that they typed.
            assert!(report.picture.is_none(), "{by}");
            assert_eq!((&report.title, report.console.len()), (&None, 0), "{by}");
            driven(None);
            // It is left alone for a while, and works as before.
            runs.act(run + 10, SHOWN, vec![press("Count")]);
            assert_eq!(runs.refused(run + 10), PageRefusal::UserTookOver);
            assert!(app.until(|| app.js(&shown, native) == json!(true)));
            app.wait(Duration::from_millis(1_100));
            if by == "click" {
                app.js(&shown, "document.querySelector('input').focus()");
            }
        }
        assert_eq!(app.js(&shown, "return window.hit"), json!(1));
        assert_eq!(terminal(app), json!([]));
    });

    // Our own scripts do nothing for a hold that has ended either.
    let (pages, hold) = (rig.service.handle(), Arc::new(Hold::default()));
    let approved = Approved::Page {
        key: rig.host_page("p").key,
        hosts: PageHosts::default(),
    };
    let agent = Some(("agent 9".to_owned(), Duration::ZERO));
    let used = pages.use_page(page_ref("p"), approved, Arc::clone(&hold), agent);
    let used = used
        .recv_timeout(Duration::from_secs(5))
        .expect("an answer");
    let view = used.expect("the page").view;
    let guards = |held: Option<Arc<Hold>>| {
        let (tell, told) = mpsc::channel();
        let guard = Script::Guard(json!({ "on": true }).to_string());
        let answer = Box::new(move |answer: Option<String>| tell.send(answer).unwrap());
        pages.script(view, guard, held, answer);
        let mut answer = None;
        assert!(app.until(|| {
            answer = told.try_recv().ok();
            answer.is_some()
        }));
        answer.flatten().is_some()
    };
    hold.end(HoldEnd::Stopped);
    assert!(!guards(Some(Arc::clone(&hold))));
    assert_eq!(app.js(&shown, native), json!(true));
    assert!(guards(None));
    assert_eq!(app.js(&shown, native), json!(false));
    pages.unuse(page_ref("p"), hold);

    // Loaded anew, hidden or closed between two steps.
    for (run, end) in [
        (30, PageEnd::PageGone),
        (31, PageEnd::NotShown),
        (32, PageEnd::PageGone),
    ] {
        runs.act(run, SHOWN, vec![wait(4_000), press("Count")]);
        app.wait(Duration::from_millis(300));
        match run {
            30 => rig.service.reload(page_ref("p"), 1),
            31 => rig.service.show(page_ref("p"), 1, false),
            _ => rig.service.drop_page(page_ref("p"), 1),
        }
        let report = copies.report(app, run).0;
        assert_eq!((report.steps_done, report.ended), (Some(0), Some(end)));
        match run {
            30 => drop(rig.loaded("p")),
            31 => {
                runs.act(40, SHOWN, vec![wait(1)]);
                assert_eq!(runs.refused(40), PageRefusal::NotShown);
                rig.service.show(page_ref("p"), 1, true);
            }
            _ => {}
        }
    }
}

/// A newer version of the files loads neither under an agent's steps in the user's page, nor under
/// the test copy it checked.
pub fn a_page_an_agent_uses_waits(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let text = |name: &str| {
        format!("<title>{name}</title><button onclick='window.hit = true'>Count</button>")
    };
    rig.put("p", &[], &[("index.html", &text("one"))]);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    ask(&rig, 1, 9, "p", USUAL);
    let first = copies.report(app, 1).0.version;
    let shown = rig.shown("p");
    let title = "return document.title";

    runs.act(2, SHOWN, vec![wait(4_000), press("Count")]);
    app.wait(Duration::from_millis(500));
    rig.told("p");
    rig.put("p", &[], &[("index.html", &text("two"))]);
    let report = copies.report(app, 2).0;
    assert_eq!((report.steps_done, report.ended), (Some(2), None));
    assert_eq!(report.version, first);
    assert_eq!(
        app.js(&shown, "return [document.title, window.hit]"),
        json!(["one", true])
    );
    // Only now it is offered, and it loads when the agent hasn't come again for a while.
    let told = rig.told("p");
    let at = |wanted: fn(&PageState) -> bool| told.iter().position(wanted);
    let done = at(|state| matches!(state, PageState::Driven { agent: None }));
    let newer = at(|state| matches!(state, PageState::Newer { .. }));
    assert!(newer.is_none() || done < newer, "{told:?}");
    drop(shown);
    let shown = rig.loaded("p");
    assert_eq!(app.js(&shown, title), json!("two"));

    // The copy is the one that was checked, and says so.
    let report = runs.done(3, PageTarget::Test, vec![press("Count")]);
    assert_eq!(report.version, first);
    assert_eq!(app.js(&copy(app), title), json!("one"));
}

pub fn a_run_of_steps_ends(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = "<button onclick='for (;;) {}'>Hang</button>";
    rig.put("p", &[], &[("index.html", page)]);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    rig.shown("p");
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);

    // One agent uses a page at a time, and one call of an agent its copy.
    runs.act(2, SHOWN, vec![wait(800)]);
    // Each run has a thread of its own: this one has the page first.
    rig.event("p", |state| {
        matches!(state, PageState::Driven { agent: Some(_) })
    });
    let read = PageTask::Read { target: SHOWN };
    ask_for(&rig, 3, 8, "p", read);
    assert_eq!(runs.refused(3), PageRefusal::Busy);
    copies.report(app, 2);

    // Nobody waits: nothing is answered, and the page is free.
    runs.act(4, SHOWN, vec![wait(20_000)]);
    app.wait(Duration::from_millis(200));
    rig.hosts.drives.stop_run(&host(), 4);
    rig.hosts.drives.agent_gone(&host(), 9);
    app.wait(Duration::from_millis(300));
    ask_for(&rig, 5, 8, "p", PageTask::Read { target: SHOWN });
    copies.report(app, 5);
    ask_for(&rig, 6, 9, "p", PageTask::Read { target: TEST });
    assert_eq!(runs.refused(6), PageRefusal::NoCopy);

    // A page that hangs is told of, in time.
    ask(&rig, 7, 9, "p", USUAL);
    copies.report(app, 7);
    let began = Instant::now();
    let report = runs.acted(8, TEST, vec![press("Hang"), press("Hang")]);
    assert_eq!(report.steps_done, Some(1), "{report:?}");
    assert!(report.problem.expect("why").contains("doesn't answer"));
    assert!(began.elapsed() < Duration::from_secs(20));

    // A revoke ends both kinds at once.
    ask(&rig, 9, 9, "p", USUAL);
    copies.report(app, 9);
    for (run, target) in [(10, TEST), (11, SHOWN)] {
        let version = rig.host_page("p").version;
        runs.act(run, target, vec![wait(20_000)]);
        app.wait(Duration::from_millis(300));
        rig.revoke("p");
        assert_eq!(runs.refused(run), PageRefusal::NotApproved, "{target:?}");
        if target == TEST {
            rig.put("p", &[], &[("index.html", page)]);
            assert_eq!(rig.host_page("p").version, version);
            rig.service.reload(page_ref("p"), 1);
            rig.loaded("p");
        }
    }
    assert!(app.until(|| app.views().is_empty()));
}

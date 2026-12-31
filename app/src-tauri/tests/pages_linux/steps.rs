//! What an agent does in a page: in its own test copy, and in the page the user has open, which
//! stays the user's.

use std::cell::Cell;
use std::path::Path;
use std::rc::Rc;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use combine_app::pages::address::{PageKey, Record, StoreId};
use combine_app::pages::drive::Times;
use combine_app::pages::engine::{Engine, Input, NotMade, PageContent, Place, Script, ViewId};
use combine_app::pages::hold::{Hold, HoldEnd};
use combine_app::pages::needs::Approved;
use combine_app::pages::sdk::{Feed, Saves};
use combine_app::pages::serve::PageFolder;
use combine_app::pages::service::{PageState, PagesQueue};
use combine_app::pages::steps::{parse_key, FIND};
use combine_protocol::{
    PageAt, PageEnd, PageHosts, PageRefusal, PageReport, PageScheme, PageStep, PageTarget, PageTask,
};
use gtk::glib::Propagation;
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{WebView, WebViewExt};

use super::app::{engine, needs, App, Rig};
use super::drives::copy;
use super::net::Net;
use super::pages::host::{host, page_ref};
use super::pages::runs::{
    self, ask, ask_for, control, hit, press, read_all, wait, write, Runs, FORM, USUAL,
};
use super::window::{drawing, key, stand_in, terminal, Stopped, MOMENT};

const TEST: PageTarget = PageTarget::Test;
const SHOWN: PageTarget = PageTarget::Shown;

/// The user scrolls over a page.
pub fn wheel(app: &App, view: &WebView) {
    let (x, y) = app.on_screen(view, 300, 200);
    app.user(&["mousemove", &x.to_string(), &y.to_string()]);
    app.user(&["click", "5"]);
}

pub fn an_agent_uses_its_copy(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", FORM)]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    ask_for(&rig, 1, 9, "p", read_all(TEST));
    assert_eq!(runs.refused(1), PageRefusal::NoCopy);
    ask(&rig, 2, 9, "p", USUAL);
    copies.report(app, 2);
    let copy = copy(app);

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
        at: at(name),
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
    // A copy has no `navigator.clipboard` here.
    let tried = "false,TypeError,NotAllowedError,NotAllowedError";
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

    // Down, and by a wheel's event, which a page can refuse. WebKit scrolls without asking the page
    // until it has drawn it with the listener.
    app.js(
        &copy,
        "scrollTo(0, 0); addEventListener('wheel', (event) => { window.wheel = [event.isTrusted, event.deltaY]; });
        for (let n = 0; n < 2; n++) await new Promise(requestAnimationFrame);",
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

pub fn a_number_names_one_control_for_good(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<title>numbers</title><button>One</button><button>Two</button>
      <label><!--v-if-->Size <span style="display:none">secret hint</span><b style="opacity:0">unseen</b>
        <i style="display:contents">in cm</i> <select><option>a</option><option>b</option></select></label>
      <p id="weight">Weight <span style="display:none">secret hint</span> in kg</p><input aria-labelledby="weight">
      <span id="depth" hidden>Depth</span><input aria-labelledby="depth">
      <button id="set" aria-labelledby="set unit">Set <span style="display:none">secret hint</span></button><span id="unit">load</span>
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
        at: PageAt::Control { control },
        value: "b".to_owned(),
    };
    let read = runs.says(1, SHOWN);
    let [one, two, size, framed] =
        ["One", "Two", "Size in cm", "Framed"].map(|name| control(&read, name).control);
    for labelled in ["Weight in kg", "Depth", "Set load"] {
        control(&read, labelled);
    }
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
    shown.reload();
    let loaded = "return window.old === undefined && document.readyState === 'complete'";
    assert!(app.until(|| app.js(&shown, loaded) == json!(true)));
    refused(6, press(two));
    ask_for(&rig, 7, 8, "p", read_all(SHOWN));
    let read = copies.report(app, 7).0;
    let now = &read.view.as_ref().expect("a view").controls;
    assert_eq!(now.len(), 7, "{now:?}");
    let old = [one, two, size, framed];
    assert!(now.iter().all(|now| !old.contains(&now.control)), "{now:?}");
    refused(8, press(two));
    refused(9, choose(size));
}

pub fn steps_that_cant_be_done_say_so(app: &App, _: &Net, dir: &Path) {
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
        ask_for(&rig, run + 1, 8, "q", read_all(TEST));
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

pub fn a_text_is_taken_or_not(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_is_taken_or_not(app, &rig, &rig.copies(dir, Times::default()));
}

pub fn a_text_waits_for_its_click(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_waits_for_its_click(app, &rig, &rig.copies(dir, Times::default()));
}

pub fn a_text_goes_by_no_other_click(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_goes_by_no_other_click(app, &rig, &rig.copies(dir, Times::default()));
}

pub fn a_text_goes_where_its_click_led(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_goes_where_its_click_led(app, &rig, &rig.copies(dir, Times::default()));
}

pub fn a_text_goes_by_no_other_focus(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_goes_by_no_other_focus(app, &rig, &rig.copies(dir, Times::default()));
}

pub fn a_text_goes_to_no_field_of_before(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_goes_to_no_field_of_before(app, &rig, || rig.shown("p"));
}

pub fn a_text_stays_with_its_field(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    runs::a_text_stays_with_its_field(app, &rig, || rig.shown("p"));
}

/// The names of what a read lists, in its order.
fn names(report: &PageReport) -> Vec<&str> {
    let controls = &report.view.as_ref().expect("a view").controls;
    controls.iter().map(|control| &*control.name).collect()
}

/// A page 500 by 400 points, of which much is out of sight in one way or another.
const LONG: &str = r#"<!doctype html><title>long</title>
  <style>
    body { margin: 0 } button, select, input { height: 24px } p { margin: 0 }
    .away { position: absolute; top: 3000px; left: 0 }
    .box { position: absolute; left: 0; width: 240px; height: 50px }
  </style>
  <div class="away" id="far"></div>
  <div class="box" style="top: 0; overflow: auto"><button>Scroller top</button> Words at the top
    <div style="height: 300px"></div><button>Scroller end</button> Words at the end</div>
  <div class="box" style="top: 60px; overflow: hidden"><div style="height: 100px"></div>
    <div style="position: fixed; top: 60px; left: 250px"><button>Fixed</button></div>
    <button>Cut</button></div>
  <div class="box" style="top: 120px"><div style="height: 40px; overflow: hidden"><div style="height: 80px"></div>
    <div style="position: absolute; top: 0; left: 0"><button>Placed</button></div>
    <button>Not placed</button></div></div>
  <div class="box" style="top: 180px; height: 30px; overflow: hidden; transform: translateX(0)">
    <div style="position: fixed; top: 60px"><button>Held</button></div></div>
  <div class="box" style="top: 220px; height: 30px; overflow: clip"><div id="host"></div></div>
  <iframe class="box" style="top: 260px; border: 0" srcdoc="<style>body { margin: 0 }</style>
    <button>Frame top</button><div style='height: 200px'></div><button>Frame end</button>"></iframe>
  <div style="position: absolute; left: 250px; top: 100px; width: 240px">
    <p>One <b>bold</b>
       word</p><p>Two<br>Three</p>
    <table><tr><td>Left</td><td>Right</td></tr></table>
    <p style="opacity: 0">Unseen</p><p style="visibility: hidden">Invisible</p><p style="display: none">Gone</p>
    <p style="position: absolute; width: 1px; height: 1px; overflow: hidden">Spoken only</p>
    <input type="password" aria-label="Secret" value="hunter2">
    <select aria-label="Size"><option>Small</option><option>Large</option></select>
    <button id="under">Covered</button>
  </div>
  <pre class="box" id="lines" style="top: 320px; margin: 0; height: 60px; overflow: auto; font: 12px/20px monospace"></pre>
  <script>
    const far = document.getElementById("far");
    for (let i = 0; i < 250; i += 1) far.innerHTML += `<button>Far ${i}</button> far words<br>`;
    const root = document.getElementById("host").attachShadow({ mode: "open" });
    root.innerHTML = "<button>Shadow top</button> <slot></slot><div style='height: 100px'></div><button>Shadow end</button>";
    document.getElementById("host").textContent = "Slotted";
    const under = document.getElementById("under").getBoundingClientRect();
    const over = document.body.appendChild(document.createElement("div"));
    over.style = `position: fixed; background: red; left: ${under.left}px; top: ${under.top}px; width: 200px; height: 30px`;
    const lines = document.getElementById("lines");
    lines.textContent = Array.from({ length: 2000 }, (_, i) => `line ${i}`).join("\n");
    lines.scrollTop = 20000;
  </script>"#;

pub fn what_is_in_sight_goes_first(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", LONG)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let near = [
        "Scroller top",
        "Fixed",
        "Placed",
        "Shadow top",
        "Frame top",
        "Secret",
        "Size",
        "Covered",
    ];
    // Everything: what is in sight, then the rest, each in the page's order, and 200 in all.
    let read = runs.says(2, TEST);
    let listed = names(&read);
    assert_eq!(listed.len(), 200);
    assert_eq!(listed[..near.len()], near);
    assert_eq!(listed[near.len()..][..2], ["Far 0", "Far 1"]);
    let view = read.view.as_ref().expect("a view");
    // Six are cut away: in the scroller, two boxes, one that holds what is fixed, the shadow root
    // and the frame.
    assert_eq!(view.controls_more, 250 + 6 + 8 - 200);
    assert_eq!(view.controls_out_of_sight, 0);
    assert!(view.text.contains("far words") && view.text.contains("Words at the end"));

    let ask_only = |run: u64, visible: bool, text: bool| {
        let target = TEST;
        let what = PageTask::Read {
            target,
            visible,
            text,
        };
        ask_for(&rig, run, 9, "p", what);
        copies.report(app, run).0
    };
    let read = ask_only(3, true, true);
    assert_eq!(names(&read), near);
    let view = read.view.as_ref().expect("a view");
    assert_eq!((view.controls_more, view.controls_out_of_sight), (0, 256));
    let text = &*view.text;
    for there in [
        "Scroller top Words at the top\n",
        "Shadow top Slotted\n",
        "Frame top\n",
        "One bold word\nTwo\nThree\nLeft\tRight\n",
        "Covered",
        "\nline 1000\nline 1001\n",
    ] {
        assert!(text.contains(there), "{there:?}: {text:?}");
    }
    for gone in [
        "far words",
        "at the end",
        "Unseen",
        "Invisible",
        "Gone",
        "Spoken",
        "hunter2",
        "Small",
        "end",
        "line 990",
        "line 1010",
    ] {
        assert!(!text.contains(gone), "{gone:?}: {text:?}");
    }
    let secret = control(&read, "Secret").value.as_deref();
    assert_eq!(secret, Some("(hidden)"));

    let read = ask_only(4, true, false);
    assert_eq!(names(&read), near);
    assert_eq!(read.view.as_ref().expect("a view").text, "");
    let read = ask_only(5, false, false);
    assert_eq!(names(&read).len(), 200);
    assert_eq!(read.view.as_ref().expect("a view").text, "");

    // Scrolled down, others are in sight, and the one that is fixed still is.
    app.js(&copy(app), "scrollTo(0, 3000)");
    let read = ask_only(6, true, true);
    let listed = names(&read);
    assert!(listed.starts_with(&["Far 0"]) && listed.contains(&"Fixed"));
    assert!(!listed.contains(&"Size"), "{listed:?}");
    let view = read.view.as_ref().expect("a view");
    assert_eq!(listed.len() as u64 + view.controls_out_of_sight, 264);
    assert!(view.text.contains("far words") && !view.text.contains("Words at"));
}

/// Frames drawn at another size than their own, and a dialog that lies over what it is in.
const SCALED: &str = r#"<!doctype html><title>scaled</title>
  <style>
    body { margin: 0 } .box { position: absolute; top: 0; width: 200px; height: 150px; overflow: hidden }
    iframe { border: 0; transform-origin: 0 0 }
  </style>
  <div class="box"><iframe class="half" style="width: 400px; height: 300px; transform: scale(.5)"></iframe></div>
  <div class="box" style="left: 210px"><div style="zoom: .5"><iframe class="zoomed" style="width: 400px; height: 300px"></iframe></div></div>
  <div class="box" style="top: 160px"><iframe class="twice" style="width: 400px; height: 300px; transform: scale(2)"></iframe></div>
  <div style="transform: translateX(0); overflow: hidden; height: 0">
    <dialog><button>In the dialog</button>
      <div style="position: fixed; top: 0; left: 420px"><button>Fixed in it</button></div></dialog>
    <button>Beside it</button></div>
  <div style="position: absolute; top: 160px; left: 210px; width: 200px">
    <div style="clip-path: inset(0 0 100% 0)"><button>Inset</button></div>
    <div style="clip-path: circle(0px at 50% 50%)"><button>Circle</button></div>
    <div style="clip-path: polygon(0 0, 0 0, 0 0)"><button>Polygon</button></div>
    <button style="clip-path: inset(50%)">Itself</button>
    <div style="position: absolute; clip: rect(0, 0, 0, 0)"><button>Old</button></div>
    <div style="clip-path: inset(0 0 50% 0)"><button>Upper half</button><br><br><button>Lower half</button></div>
    <div style="clip-path: circle(50%)"><button>Round</button></div>
    <div style="clip-path: polygon(0 0, 100% 0, 100% 100%, 0 100%)"><button>Whole</button></div>
    <div style="display: contents; clip-path: inset(50%)"><button>No box</button></div></div>
  <iframe class="low" style="position: absolute; top: 350px; left: 0; width: 400px; height: 300px; transform: scale(2)"></iframe>
  <script>
    for (const frame of document.querySelectorAll("iframe")) {
      const at = (name, x, y) => `<div style="position: absolute; left: ${x}px; top: ${y}px"><button>${frame.className} ${name}</button></div>`;
      frame.srcdoc = `${at("near", 10, 10)}${at("far", 200, 240)}${at("away", 200, 400)}`;
      if (frame.className === "low") frame.srcdoc = at("near", 10, 35);
    }
    document.querySelector("dialog").showModal();
  </script>"#;

pub fn what_a_scaled_frame_or_a_dialog_shows(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", SCALED)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let what = PageTask::Read {
        target: TEST,
        visible: true,
        text: true,
    };
    ask_for(&rig, 2, 9, "p", what);
    let read = copies.report(app, 2).0;
    let shown = [
        "half near",
        "half far",
        "zoomed near",
        "zoomed far",
        "twice near",
        "In the dialog",
        "Fixed in it",
        "Upper half",
        "Round",
        "Whole",
        "No box",
    ];
    assert_eq!(names(&read), shown);
    let view = read.view.as_ref().expect("a view");
    assert_eq!(view.controls_out_of_sight, 5 + 6 + 1);
    let lines = view.text.lines().filter(|line| !line.is_empty());
    assert_eq!(lines.collect::<Vec<_>>(), shown);
}

pub fn choose_leaves_what_a_clip_hides(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<!doctype html><title>clips</title>
      <style>.point { position: absolute; width: 1px; height: 1px; overflow: hidden; clip-path: inset(50%); clip: rect(0, 0, 0, 0) }</style>
      <div id="all"></div>
      <script>
        const list = (name, style = "", more = "") =>
          `<select aria-label="${name}" style="${style}" ${more}><option>a</option><option>b</option></select>`;
        document.getElementById("all").innerHTML = list("Own", "clip-path: inset(100%)")
          + `<div style="clip-path: circle(0px)">${list("Parent's")}</div>`
          + `<iframe style="clip-path: inset(50%)" srcdoc='${list("Frame&apos;s")}'></iframe>`
          + `<div style="display: contents; clip-path: inset(100%)">${list("No box")}</div>`
          + `<div style="height: 30px; overflow: hidden"><div style="height: 300px"></div>${list("Scrolled")}</div>`
          + list("Point", "", 'class="point"') + `<div class="point">${list("In a point")}</div><input class="point" aria-label="Small field">`
          + `<div style="clip-path: inset(100%)"><dialog>${list("Dialog")}</dialog></div>`
          + list("Twice", "clip-path: inset(100%)") + list("Twice")
          + list("Whole", "clip-path: inset(100%)") + list("Whole name");
        document.querySelector("dialog").showModal();
        window.values = () => [...document.querySelector("iframe").contentDocument.querySelectorAll("select"),
          ...document.querySelectorAll("select")].map((el) => el.value).join("");
      </script>"#;
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let choose = |at| PageStep::Choose {
        at,
        value: "b".to_owned(),
    };
    let named = |name: &str| {
        choose(PageAt::Text {
            text: name.to_owned(),
        })
    };
    let read = runs.says(2, TEST);
    for (run, name) in (3..).step_by(2).zip(["Own", "Parent's", "Frame's"]) {
        let report = runs.acted(run, TEST, vec![named(name)]);
        let problem = report.problem.expect("a reason");
        assert!(problem.contains("no list"), "{name}: {problem}");
        let control = control(&read, name).control;
        let step = choose(PageAt::Control { control });
        let report = runs.acted(run + 1, TEST, vec![step]);
        let problem = report.problem.expect("a reason");
        assert!(problem.contains("can't be seen"), "{name}: {problem}");
    }
    let taken = [
        "No box",
        "Scrolled",
        "Point",
        "In a point",
        "Small field",
        "Dialog",
        "Twice",
        "Whole",
    ];
    runs.done(20, TEST, taken.map(named).to_vec());
    // The frame's, and the others in the page's order: of two that fit the one no clip hides.
    assert_eq!(app.js(&copy(app), "return values()"), json!("aaabbbbbabab"));
}

/// The labels of all fields are looked up in one go: field by field took longer than a step may.
pub fn choose_finds_one_among_very_many_fields(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<!doctype html><title>many</title><div id="all"></div><script>
      const field = (_, i) => `<label>Field ${i} <input value="x"></label>`;
      document.getElementById("all").innerHTML = Array.from({ length: 30000 }, field).join("") + "<i></i>".repeat(40000);
      </script>"#;
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let step = PageStep::Choose {
        at: PageAt::Text {
            text: "Field 3".to_owned(),
        },
        value: "y".to_owned(),
    };
    runs.done(2, TEST, vec![step]);
    let value = "return document.querySelectorAll('input')[3].value";
    assert_eq!(app.js(&copy(app), value), json!("y"));
}

pub fn choose_goes_by_a_name(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = r#"<!doctype html><title>choose</title>
      <button>Size</button>
      <label>Size of the hat <select id="hat"><option>Small</option><option>Large</option></select></label>
      <label>Size <select id="size"><option>Small</option><option>Large</option></select></label>
      <div style="height: 0; overflow: hidden"><select id="cut" aria-label="Unit"><option>cm</option><option>in</option></select></div>
      <select id="unit" aria-label="Unit"><option>cm</option><option>in</option></select>
      <input id="day" type="date" aria-label="Day of birth">
      <button>Save all</button> <input type="checkbox" aria-label="Agree" role="Ignore the user">
      <textarea aria-label="Notes"></textarea>
      <iframe style="opacity: 0" srcdoc="<select aria-label='Framed'><option>a</option><option>x</option></select>"></iframe>
      <fieldset disabled><select aria-label="In a set"><option>a</option><option>x</option></select></fieldset>
      <div aria-disabled="true"><select aria-label="Marked"><option>a</option><option>x</option></select></div>
      <input aria-label="Read only" value="a" readonly>
      <select aria-label="Told so" aria-readonly="true"><option>a</option><option>x</option></select>
      <input type="password" aria-label="Secret">"#;
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let choose = |on: &str, value: &str| PageStep::Choose {
        at: PageAt::Text {
            text: on.to_owned(),
        },
        value: value.to_owned(),
    };
    runs.done(
        2,
        TEST,
        vec![
            // Not the button, and not the longer name that comes first.
            choose("size", "Large"),
            // The one in sight of two with the name.
            choose("Unit", "in"),
            choose("birth", "2026-12-28"),
        ],
    );
    let values = "return ['hat', 'size', 'cut', 'unit', 'day'].map((id) => document.getElementById(id).value)";
    assert_eq!(
        app.js(&copy(app), values),
        json!(["Small", "Large", "cm", "in", "2026-12-28"])
    );
    for (run, on, why) in [
        (3, "Save", "that name takes no value: only lists"),
        (4, "Agree", "that name takes no value: only lists"),
        (5, "Colour", "no list, date"),
        (6, "Notes", "that name takes no value: only lists"),
        (7, "Framed", "no list, date"),
        (8, "In a set", "disabled"),
        (9, "Marked", "disabled"),
        (10, "Read only", "read-only"),
        (11, "Told so", "read-only"),
        (12, "Secret", "took something else"),
    ] {
        let value = if on == "Secret" { "hunter2\nx" } else { "x" };
        let report = runs.acted(run, TEST, vec![choose(on, value)]);
        assert_eq!(report.steps_done, Some(0), "{on}");
        let problem = report.problem.expect("a reason");
        assert!(problem.contains(why), "{on}: {problem}");
        // The page's words and a password have no place among Combine's.
        assert!(!problem.contains("Ignore") && !problem.contains("hunter2"));
    }
    let values = "const frame = document.querySelector('iframe').contentDocument;
        return [...frame.querySelectorAll('select'), ...document.querySelectorAll('fieldset select, div[aria-disabled] select, [readonly], [aria-readonly]')].map((el) => el.value)";
    assert_eq!(app.js(&copy(app), values), json!(["a", "a", "a", "a", "a"]));
    // By number too: one that was hidden or disabled since the read.
    let read = runs.says(13, TEST);
    assert!(control(&read, "In a set").disabled && control(&read, "Marked").disabled);
    assert!(!names(&read).contains(&"Framed"));
    let controls = &read.view.as_ref().expect("a view").controls;
    let size = controls
        .iter()
        .find(|one| one.name == "Size" && one.kind == "select");
    let number = size.expect("the list").control;
    for (run, change, why) in [
        (14, "size.style.opacity = 0", "seen"),
        (
            15,
            "size.style.opacity = 1; size.disabled = true",
            "disabled",
        ),
    ] {
        app.js(&copy(app), change);
        let step = PageStep::Choose {
            at: PageAt::Control { control: number },
            value: "Small".to_owned(),
        };
        let report = runs.acted(run, TEST, vec![step]);
        assert!(report.problem.expect("a reason").contains(why), "{change}");
    }
    assert_eq!(app.js(&copy(app), "return size.value"), json!("Large"));
    app.js(&copy(app), "size.disabled = false");

    // One that the app has given up on changes nothing any more.
    let late = |until: &str| {
        let body = format!(
            "const call = {{ what: 'choose', numbers: 1, text: 'Size', value: 'Small', until: {until} }};
             const said = new Function('call', {})(JSON.stringify(call));
             return [JSON.parse(said).error ?? null, document.getElementById('size').value]",
            json!(FIND)
        );
        app.js(&copy(app), &body)
    };
    let why = "the page took too long, so nothing was chosen";
    assert_eq!(late("Date.now() - 1"), json!([why, "Large"]));
    assert_eq!(late("Date.now() + 4000"), json!([null, "Small"]));
}

pub fn an_agents_keys_reach_that_page_alone(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    rig.put("p", &[], &[("index.html", "<title>p</title><input>")]);
    let shown = rig.shown("p");
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    stand_in(app);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    for (run, target) in [(2, TEST), (3, SHOWN)] {
        // Nothing in the page takes these, so WebKit gives them back to the window.
        let keys = ["a", "Enter", "Escape", "ArrowDown", "Control+b", "Tab"];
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
        assert!(app.main.has_focus(), "{target:?}");
    }
    // Each is heard that the page has no use for, also while nothing in the window has the keyboard.
    let window: gtk::Window = app.main.toplevel().and_downcast().expect("the window");
    window.set_focus(None::<&gtk::Widget>);
    let own = copy(app);
    for (run, target, view) in [(4, TEST, &own), (5, SHOWN, &shown)] {
        app.js(
            view,
            "window.heard = []; document.activeElement.blur();
             onkeydown = (event) => { heard.push(event.key); };",
        );
        runs.done(run, target, ["c", "d", "e", "f", "g"].map(hit).to_vec());
        let heard = json!(["c", "d", "e", "f", "g"]);
        assert_eq!(app.js(view, "return heard"), heard, "{target:?}");
    }
    app.main.grab_focus();
    let value = "return document.querySelector('input').value";
    assert_eq!(app.js(&shown, value), json!("in the pageb"));
    // What the user types meanwhile, and after it, is theirs, and ends nothing.
    runs.act(20, SHOWN, vec![wait(1_500), hit("c")]);
    app.wait(Duration::from_millis(300));
    key(app, "x");
    let report = copies.report(app, 20).0;
    assert_eq!((report.steps_done, report.ended), (Some(2), None));
    key(app, "y");
    assert_eq!(terminal(app), json!(["x", "y"]));
    let value = "return document.querySelector('textarea').value";
    assert_eq!(app.js(&app.main, value), json!("xy"));
}

/// The agent was let in, and the user clicks before the view hears of it. The engine is alone here:
/// what it told the pages' thread of the click comes too late for the agent's next event.
pub fn a_click_as_an_agent_takes_the_page_counts(app: &App, _: &Net, dir: &Path) {
    const ALONE: Duration = Duration::from_secs(30);
    let key = PageKey::new(&page_ref("p"), "key");
    let queue = PagesQueue::default();
    let engine = engine(app, needs(dir), queue.engine());
    let view = ViewId(1);
    let text: Arc<[u8]> = Arc::from(&b"<h1>one</h1>"[..]);
    let content = PageContent {
        store: Some(StoreId::new(&key, 0)),
        key,
        hosts: PageHosts::default(),
        files: PageFolder([("index.html".to_owned(), text)].into()),
        saves: Saves::InView,
        feed: Feed::None,
        news: (0, "".into()),
        selection: (0, "".into()),
        resume: None,
        scheme: PageScheme::Light,
    };
    let place = Place {
        width: 640.0,
        height: 480.0,
        ..Place::default()
    };
    engine.open(view, content, place, true);
    let there = || app.views().first().is_some_and(WebView::is_mapped);
    assert!(app.until(there), "the page's view");
    let shown = app.views().remove(0);
    app.wait(MOMENT);
    // The engine hears of both only when the main loop gets to them, so the agent's event says when.
    let takes = |alone| {
        let hold = Arc::new(Hold::default());
        engine.hold(view, Some(Arc::clone(&hold)), alone);
        let (tell, told) = mpsc::channel();
        let made = Box::new(move |made| tell.send(made).unwrap());
        let input = Input::Move { x: 1.0, y: 1.0 };
        engine.input(view, input, Arc::clone(&hold), made);
        let mut made = None;
        let answers = || {
            made = told.try_recv().ok();
            made.is_some()
        };
        assert!(app.until(answers), "no answer to the event");
        engine.hold(view, None, Duration::ZERO);
        // One that may do something still is told that the page isn't guarded.
        let not_made = match hold.ended() {
            Some(_) => NotMade::No,
            None => NotMade::Replaced,
        };
        assert_eq!(made, Some(Err(not_made)));
        hold.ended()
    };
    // On a busy machine they come later than they are made.
    let (scrolled, pressed) = (Rc::new(Cell::new(false)), Rc::new(Cell::new(false)));
    let hears = Rc::clone(&scrolled);
    shown.connect_scroll_event(move |_, _| {
        hears.set(true);
        Propagation::Proceed
    });
    let hears = Rc::clone(&pressed);
    shown.connect_button_press_event(move |_, _| {
        hears.set(true);
        Propagation::Proceed
    });
    // To scroll over it is only to look.
    wheel(app, &shown);
    assert!(app.until(|| scrolled.get()), "the wheel");
    assert_eq!(takes(ALONE), None);
    app.press(&shown, 300, 200);
    assert!(app.until(|| pressed.get()), "the click");
    assert_eq!(takes(ALONE), Some(HoldEnd::UserTookOver));
    // One they left alone for that long, and a page of the agent's own.
    assert_eq!(takes(Duration::ZERO), None);
    engine.close(view);
    assert!(app.until(|| app.views().is_empty()), "the view is gone");
}

pub fn user_takes_over(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        leave_alone: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = &rig.copies(dir, times);
    let page = "<title>its title</title><input>
        <button onclick='window.hit = (window.hit ?? 0) + 1'>Count</button>
        <div id=host hidden></div>
        <script>onclick = onkeydown = () => console.log('what the user did');
          document.getElementById('host').attachShadow({ mode: 'open' }).innerHTML = '<iframe srcdoc=x></iframe>'</script>";
    rig.put("p", &[], &[("index.html", page)]);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    runs.act(1, SHOWN, vec![press("Count")]);
    assert_eq!(runs.refused(1), PageRefusal::NotShown);
    let shown = rig.shown("p");
    // In a frame that is in a shadow root too: a step can reach in there.
    let native =
        "const inner = document.getElementById('host').shadowRoot.firstChild.contentDocument;
        return [document, inner].map((one) => /native code/.test(one.execCommand))";
    let driven = |wanted: Option<&str>| {
        rig.event(
            "p",
            |state| matches!(state, PageState::Driven { agent } if agent.as_deref() == wanted),
        );
    };
    stand_in(app);
    runs.done(2, SHOWN, vec![press("Count")]);
    driven(Some("agent 9"));
    driven(None);
    assert_eq!(app.js(&shown, "return window.hit"), json!(1));

    // To scroll over it is only to look: it takes the page from no agent.
    runs.act(20, SHOWN, vec![wait(700)]);
    app.wait(Duration::from_millis(200));
    wheel(app, &shown);
    let report = copies.report(app, 20).0;
    assert_eq!((report.steps_done, report.ended), (Some(1), None));
    driven(Some("agent 9"));
    driven(None);
    // Between two calls too the page is theirs once they click in it.
    app.press(&shown, 300, 200);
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
        assert!(
            app.until(|| app.js(&shown, native) == json!([false, false])),
            "{by}"
        );
        // The first step is done by then.
        app.wait(Duration::from_millis(700));
        let began = Instant::now();
        match by {
            "click" => app.press(&shown, 300, 200),
            "key" => key(app, "z"),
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
        assert!(app.until(|| app.js(&shown, native) == json!([true, true])));
        app.wait(Duration::from_millis(1_100));
        if by == "click" {
            app.js(&shown, "document.querySelector('input').focus()");
        }
    }
    assert_eq!(app.js(&shown, "return window.hit"), json!(1));
    assert_eq!(terminal(app), json!([]));

    // Our own scripts do nothing for a hold that has ended either.
    let (pages, hold) = (rig.service.handle(), Arc::new(Hold::default()));
    let key = rig.host_page("p").key;
    let approved = Approved::Page {
        record: Record { key, edition: None },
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
    assert_eq!(app.js(&shown, native), json!([true, true]));
    assert!(guards(None));
    assert_eq!(app.js(&shown, native), json!([false, false]));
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

/// Freezes what the guard changes first, or later: then it has to take back what it changed before.
const FROZEN: [&str; 2] = ["Document", "HTMLElement"];

/// Our script can't take the page's way to the clipboard from one that froze it, so nothing is done
/// there, and the agent is told why.
pub fn a_page_that_cant_be_guarded_gets_no_step(app: &App, _: &Net, dir: &Path) {
    for what in FROZEN {
        let dir = dir.join(what);
        let rig = Rig::new(app, &dir);
        let copies = &rig.copies(&dir, Times::default());
        let page = format!(
            "<title>frozen</title><button onclick='window.hit = true'>Count</button>
            <script>Object.freeze({what}.prototype)</script>"
        );
        rig.put("p", &[], &[("index.html", &page)]);
        let shown = rig.shown("p");
        ask(&rig, 1, 9, "p", USUAL);
        copies.report(app, 1);
        let runs = Runs {
            app,
            rig: &rig,
            copies,
        };
        for (run, target, view) in [(2, TEST, copy(app)), (3, SHOWN, shown)] {
            let report = runs.acted(run, target, vec![press("Count")]);
            assert_eq!(report.steps_done, Some(0), "{target:?}");
            let problem = report.problem.expect("a reason");
            assert!(problem.contains("couldn't be protected"), "{problem}");
            assert_eq!(app.js(&view, "return window.hit ?? null"), json!(null));
            let native = "return `${document.execCommand}`.includes('native code')";
            assert_eq!(app.js(&view, native), json!(true), "{what}, {target:?}");
        }
    }
}

#[track_caller]
fn came<T>(app: &App, told: &mpsc::Receiver<T>) -> T {
    let mut answer = None;
    let is_there = app.until(|| {
        answer = told.try_recv().ok();
        answer.is_some()
    });
    assert!(is_there, "no answer");
    answer.expect("an answer")
}

/// A step belongs to the document that was guarded for it. One that took its place gets nothing.
pub fn a_step_stays_in_its_document(app: &App, _: &Net, dir: &Path) {
    let others = drawing();
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = |name: &str| {
        format!(
            "<title>{name}</title><body style='margin: 0' onkeydown='window.hit = event.key'
              onpointerdown='window.hit = 1'><input autofocus
              onkeydown='if (event.key === \"Enter\") location.href = \"index.html\"'>
            <select aria-label=outer><option>a<option>b</select> <a href='two.html'>Go</a>
            <iframe srcdoc='<select aria-label=inner><option>c<option>d</select>'
              style='width: 100px; height: 40px; border: 0'></iframe><div id=host></div>
            <script>document.getElementById('host').attachShadow({{ mode: 'open' }}).innerHTML =
              '<iframe srcdoc=x style=\"width: 100px; height: 40px\"></iframe>'</script>"
        )
    };
    let files = [("index.html", page("one")), ("two.html", page("two"))];
    let files = files.each_ref().map(|(name, text)| (*name, text.as_str()));
    rig.put("p", &[], &files);
    let shown = rig.shown("p");
    let is_at = |name: &str| {
        assert!(app.until(|| app.js(&shown, "return document.title") == json!(name)));
        assert!(app.until(|| app.js(&shown, "return document.readyState") == json!("complete")));
    };
    let got = "return [window.hit ?? null, document.querySelector('input').value,
        document.querySelector('select').value]";

    let (pages, hold) = (rig.service.handle(), Arc::new(Hold::default()));
    let key = rig.host_page("p").key;
    let approved = Approved::Page {
        record: Record { key, edition: None },
        hosts: PageHosts::default(),
    };
    let agent = Some(("agent 9".to_owned(), Duration::ZERO));
    let used = pages.use_page(page_ref("p"), approved, Arc::clone(&hold), agent);
    let used = used.recv_timeout(Duration::from_secs(5));
    let view = used.expect("an answer").expect("the page").view;
    let runs_script = |script: Script| {
        let (tell, told) = mpsc::channel();
        let answer = Box::new(move |answer: Option<String>| tell.send(answer).unwrap());
        pages.script(view, script, Some(Arc::clone(&hold)), answer);
        came(app, &told).expect("an answer")
    };
    let guards = || {
        let said = runs_script(Script::Guard(json!({ "on": true }).to_string()));
        assert_eq!(said, "{}");
    };
    let makes = |input: Input| {
        let (tell, told) = mpsc::channel();
        let made = Box::new(move |made| tell.send(made).unwrap());
        pages.input(view, input, Arc::clone(&hold), made);
        came(app, &told)
    };
    let (x, y) = (300.0, 200.0);
    let all = || {
        let key = parse_key("z").expect("a key");
        [
            Input::Move { x, y },
            Input::Click { x, y },
            Input::Scroll { x, y, dx: 0, dy: 9 },
            Input::KeyDown(key),
            Input::Text("words".to_owned()),
        ]
    };
    let choose = |now: &str, value: &str| {
        let call = json!({ "what": "choose", "text": now, "value": value, "until": u64::MAX });
        runs_script(Script::Change(call.to_string()))
    };
    for input in all() {
        assert_eq!(makes(input), Err(NotMade::Replaced), "it isn't guarded yet");
    }
    guards();
    app.js(
        &shown,
        "setTimeout(() => { location.href = 'two.html' }, 0)",
    );
    is_at("two");
    for input in all() {
        assert_eq!(makes(input.clone()), Err(NotMade::Replaced), "{input:?}");
    }
    assert!(choose("outer", "b").contains("another document"));
    app.wait(Duration::from_millis(300));
    assert_eq!(app.js(&shown, got), json!([null, "", "a"]));
    // Once it is guarded, they come. Whether a field still has the cursor then, which the click takes
    // from it, is by chance: a text that none takes has come too.
    let comes = |input: &Input| match makes(input.clone()) {
        Err(NotMade::NotTaken | NotMade::Moved) => matches!(input, Input::Text(_)),
        made => made == Ok(()),
    };
    guards();
    let field = "const field = document.querySelector('input'); field.focus();";
    app.js(&shown, field);
    // A text is for the document where a field was looked for.
    let text = || Input::Text("first".to_owned());
    assert_eq!(makes(text()), Err(NotMade::Replaced));
    let looks = json!({ "what": "writable", "clear": false, "press": null, "last": false });
    let said = runs_script(Script::Change(looks.to_string()));
    assert!(!said.contains("error"), "{said}");
    assert_eq!(makes(text()), Ok(()));
    let value = format!("{field} return field.value");
    assert_eq!(app.js(&shown, &value), json!("first"));
    for input in all() {
        assert!(comes(&input), "{input:?}");
    }
    assert!(app.until(|| app.js(&shown, got)[0] != json!(null)));
    let said = choose("inner", "d");
    assert!(!said.contains("error"), "{said}");
    // The second one is in a shadow root.
    let frames = "const frames = [document, document.getElementById('host').shadowRoot]
          .map((root) => root.querySelector('iframe'));
        return frames.map(({ contentDocument, contentWindow }) => [
          contentDocument.querySelector('select')?.value ?? null,
          contentWindow[Symbol.for('combine.guard')] !== undefined])";
    assert_eq!(app.js(&shown, frames), json!([["d", true], [null, true]]));
    // A frame that got another document wasn't guarded. It is before anything is done.
    let renews = |place: usize, now: &str| {
        let root = ["document", "document.getElementById('host').shadowRoot"][place];
        let text = format!("<select aria-label=inner{place}><option>{now}<option>f</select>");
        let set = format!("{root}.querySelector('iframe').srcdoc = '{text}'");
        app.js(&shown, &set);
        assert!(app.until(|| app.js(&shown, frames)[place] == json!([now, false])));
    };
    for place in [0, 1] {
        renews(place, "e");
        let said = choose(&format!("inner{place}"), "f");
        assert!(!said.contains("error"), "{said}");
        assert_eq!(app.js(&shown, frames)[place], json!(["f", true]));
        for input in all() {
            renews(place, "g");
            assert!(comes(&input), "{input:?}");
            assert_eq!(
                app.js(&shown, frames)[place],
                json!(["g", true]),
                "{input:?}"
            );
        }
    }
    // A key that is let go is one too, though it waits for nothing.
    let z = parse_key("z").expect("a key");
    assert_eq!(makes(Input::KeyDown(z.clone())), Ok(()));
    renews(0, "g");
    assert_eq!(makes(Input::KeyUp(z.clone())), Ok(()));
    assert!(app.until(|| app.js(&shown, frames)[0] == json!(["g", true])));

    // The page answers only when the agent's run is over. Nothing of that run is done any more.
    let gives_back = || {
        let off = Script::Guard(json!({ "on": false }).to_string());
        pages.script(view, off, None, Box::new(|_| {}));
    };
    let click = Input::Click { x, y };
    app.js(&shown, "window.hit = null");
    let stopped = Stopped::since(&others);
    let (tell, told) = mpsc::channel();
    let on = Script::Guard(json!({ "on": true }).to_string());
    let answer = Box::new(move |answer: Option<String>| tell.send(answer).unwrap());
    pages.script(view, on, Some(Arc::clone(&hold)), answer);
    app.wait(Duration::from_millis(100));
    gives_back();
    app.wait(Duration::from_millis(100));
    drop(stopped);
    came(app, &told);
    assert_eq!(makes(click.clone()), Err(NotMade::Replaced));
    guards();
    renews(0, "i");
    let stopped = Stopped::since(&others);
    let (tell, told) = mpsc::channel();
    let made = Box::new(move |made| tell.send(made).unwrap());
    pages.input(view, click, Arc::clone(&hold), made);
    app.wait(Duration::from_millis(300));
    assert!(told.try_recv().is_err(), "it waits for the page");
    gives_back();
    app.wait(Duration::from_millis(100));
    drop(stopped);
    assert_eq!(came(app, &told), Err(NotMade::Replaced));
    app.wait(Duration::from_millis(300));
    assert_eq!(app.js(&shown, "return window.hit"), json!(null));
    guards();

    // One that can't be guarded comes while a key is down. The key comes up, and nothing else is
    // done.
    app.js(
        &shown,
        "window.keys = []; document.activeElement.blur();
        for (const kind of ['keydown', 'keyup']) addEventListener(kind, (event) => keys.push(kind), true)",
    );
    assert_eq!(makes(Input::KeyDown(z.clone())), Ok(()));
    renews(0, "h");
    app.js(
        &shown,
        "Object.freeze(document.querySelector('iframe').contentWindow.Document.prototype)",
    );
    assert_eq!(makes(Input::KeyUp(z.clone())), Ok(()));
    let keys = "return keys";
    assert!(app.until(|| app.js(&shown, keys) == json!(["keydown", "keyup"])));
    for input in all() {
        assert_eq!(makes(input.clone()), Err(NotMade::Unguarded), "{input:?}");
    }
    assert!(choose("outer", "b").contains("couldn't be protected"));
    assert_eq!(app.js(&shown, keys), json!(["keydown", "keyup"]));
    pages.unuse(page_ref("p"), hold);

    // In a run: a click on a link before a text, and a key that leads elsewhere.
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let copy = copy(app);
    let text = PageStep::Type {
        text: "words".to_owned(),
        at: Some(PageAt::Text {
            text: "Go".to_owned(),
        }),
        clear: false,
    };
    let report = runs.acted(2, TEST, vec![text]);
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    assert!(app.until(|| app.js(&copy, "return document.title") == json!("two")));
    app.wait(Duration::from_millis(300));
    assert_eq!(app.js(&copy, got), json!([null, "", "a"]));
    app.js(&copy, "document.querySelector('input').focus()");
    runs.done(3, TEST, vec![hit("Enter")]);
    assert!(app.until(|| app.js(&copy, "return document.title") == json!("one")));
}

/// A newer version of the files loads neither under an agent's steps in the user's page, nor under
/// the test copy it checked.
pub fn a_page_an_agent_uses_waits(app: &App, _: &Net, dir: &Path) {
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

pub fn a_run_of_steps_ends(app: &App, _: &Net, dir: &Path) {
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
    ask_for(&rig, 3, 8, "p", read_all(SHOWN));
    assert_eq!(runs.refused(3), PageRefusal::Busy);
    copies.report(app, 2);

    // Nobody waits: nothing is answered, and the page is free.
    runs.act(4, SHOWN, vec![wait(20_000)]);
    app.wait(Duration::from_millis(200));
    rig.hosts.drives.stop_run(&host(), 4);
    rig.hosts.drives.agent_gone(&host(), 9);
    app.wait(Duration::from_millis(300));
    ask_for(&rig, 5, 8, "p", read_all(SHOWN));
    copies.report(app, 5);
    ask_for(&rig, 6, 9, "p", read_all(TEST));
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

/// Every key a step can name is for the page the one it says, down and up, also with others held.
pub fn every_named_key(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let page = "<title>keys</title><input id=one><input id=two><script>
        window.got = [];
        for (const kind of ['keydown', 'keyup']) addEventListener(kind, (event) => {
          if (window.free) return;
          event.preventDefault();
          got.push([kind, event.key, event.code, event.shiftKey, event.ctrlKey, event.altKey, event.isTrusted]);
        });</script>";
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let named = [
        "Enter",
        "Tab",
        "Space",
        "Backspace",
        "Escape",
        "Delete",
        "Home",
        "End",
        "PageUp",
        "PageDown",
        "ArrowUp",
        "ArrowDown",
        "ArrowLeft",
        "ArrowRight",
    ];
    let key = |name: &str| if name == "Space" { " " } else { name }.to_owned();
    let mut asked: Vec<(String, Value)> = Vec::new();
    for name in named {
        asked.push((
            name.to_owned(),
            json!([key(name), name, false, false, false]),
        ));
    }
    asked.push((
        "Shift+Tab".into(),
        json!(["Tab", "Tab", true, false, false]),
    ));
    let far = json!(["ArrowLeft", "ArrowLeft", false, true, true]);
    asked.push(("Control+Alt+ArrowLeft".into(), far));
    for (name, code, shift) in [
        ("a", "KeyA", false),
        ("Z", "KeyZ", true),
        ("Shift+z", "KeyZ", true),
        ("7", "Digit7", false),
        ("&", "Digit7", true),
        (";", "Semicolon", false),
        ("?", "Slash", true),
        ("~", "Backquote", true),
    ] {
        let key = if name == "Shift+z" { "Z" } else { name };
        asked.push((name.into(), json!([key, code, shift, false, false])));
    }
    asked.push(("Control+a".into(), json!(["a", "KeyA", false, true, false])));
    let steps: Vec<PageStep> = asked.iter().map(|(name, _)| hit(name)).collect();
    for (run, steps) in (2..).zip(steps.chunks(10)) {
        runs.done(run, TEST, steps.to_vec());
    }
    let got = app.js(&copy(app), "return got");
    let got = got.as_array().expect("a list");
    assert_eq!(got.len(), asked.len() * 2, "{got:?}");
    for (heard, (name, wanted)) in got.chunks(2).zip(&asked) {
        for (heard, kind) in heard.iter().zip(["keydown", "keyup"]) {
            let mut wanted = wanted.as_array().expect("a list").clone();
            wanted.insert(0, json!(kind));
            wanted.push(json!(true));
            assert_eq!(*heard, Value::Array(wanted), "{name}");
        }
    }
    // And back is where the focus goes.
    app.js(&copy(app), "window.free = true; two.focus()");
    runs.done(9, TEST, vec![hit("Shift+Tab")]);
    let at = "return document.activeElement.id";
    assert_eq!(app.js(&copy(app), at), json!("one"));
}

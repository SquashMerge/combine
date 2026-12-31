//! What an agent asks for in the tests, and what it is told, whatever engine draws the pages.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_app::pages::address::Record;
use combine_app::pages::drive::{CopySlot, DriveLink, Drives, Times, COPIES_MAX};
use combine_app::pages::engine::{Engine, Input, NotMade, Script, ViewId};
use combine_app::pages::hold::Hold;
use combine_app::pages::needs::{Approved, PagesHandle};
use combine_app::pages::service::{PagesDirs, PagesQueue, PagesService};
use combine_protocol::{
    DrivePage, DrivenPage, HostId, PageAt, PageControl, PageDriven, PageHosts, PageOutcome,
    PagePart, PageRefusal, PageReport, PageScheme, PageStep, PageTarget, PageTask,
};
use serde_json::{json, Value};

use super::apps::Views;
use super::host::{host, page_ref, Host};
use super::rig::{Rig, Turns};

enum Told {
    Part(PagePart),
    Driven(PageDriven),
}

/// Whether apps of the host are reached at ports of this Mac, too.
struct Tells(Sender<Told>, bool, Drives);

impl DriveLink for Tells {
    fn part(&self, host: &HostId, session: u64, part: PagePart) -> bool {
        self.2.arrived(host, session, part.run);
        self.0.send(Told::Part(part)).is_ok()
    }
    fn driven(&self, _: &HostId, _: u64, driven: PageDriven) {
        let _ = self.0.send(Told::Driven(driven));
    }
    fn opens_ports(&self, _: &HostId) -> bool {
        self.1
    }
}

/// What the app told the host of the agents' runs.
pub struct Copies {
    told: Receiver<Told>,
    parts: RefCell<Vec<u8>>,
}

impl Copies {
    /// Lets agents have copies in `slots`, and pages of the user's that `shown` has.
    pub fn start(
        drives: &Drives,
        slots: Vec<CopySlot>,
        shown: PagesHandle,
        opens_ports: bool,
        times: Times,
    ) -> Copies {
        let (tell, told) = mpsc::channel();
        let link = Tells(tell, opens_ports, drives.clone());
        drives.start(slots, shown, Box::new(link), times);
        Copies {
            told,
            parts: RefCell::default(),
        }
    }

    /// The answer to a run, and its picture.
    #[track_caller]
    pub fn answer(&self, app: &impl Turns, run: u64) -> (PageOutcome, Vec<u8>) {
        let mut outcome = None;
        let came = app.until(|| {
            while let Ok(told) = self.told.try_recv() {
                match told {
                    Told::Part(part) => self.parts.borrow_mut().extend(part.bytes),
                    Told::Driven(driven) => {
                        assert_eq!(driven.run, run);
                        outcome = Some(driven.outcome);
                        return true;
                    }
                }
            }
            false
        });
        assert!(came, "run {run} has no answer");
        let (mut outcome, mut parts) = (outcome.expect("an answer"), self.parts.take());
        let mut jpeg = Vec::new();
        if let PageOutcome::Done { report } = &mut outcome {
            let words = usize::try_from(report.words).unwrap();
            jpeg = parts.split_off(words);
            assert!(words == 0 || report.put_words(&parts));
        }
        (outcome, jpeg)
    }

    #[track_caller]
    pub fn report(&self, app: &impl Turns, run: u64) -> (PageReport, Vec<u8>) {
        match self.answer(app, run) {
            (PageOutcome::Done { report }, jpeg) => (*report, jpeg),
            (other, _) => panic!("{other:?}"),
        }
    }
}

impl<A: Turns> Rig<'_, A> {
    /// Lets agents have test copies of the host's pages, drawn by engines that `engine` makes, each
    /// with a folder and a queue of its own. Gives what the app tells the host.
    pub fn copies_drawn(
        &self,
        dir: &Path,
        times: Times,
        engine: impl Fn(&Path, &PagesQueue) -> Box<dyn Engine>,
    ) -> Copies {
        let drives = &self.hosts.drives;
        let slots = (0..COPIES_MAX).map(|slot| {
            let dir = dir.join(format!("copy-{slot}"));
            let queue = PagesQueue::default();
            let hosts = queue.hosts();
            let drawn = engine(&dir, &queue);
            let link = Host {
                pages: Arc::clone(&self.pages),
                reports: hosts.clone(),
                session: Arc::clone(&self.session),
                next: AtomicU64::new(1),
                saved: Arc::clone(&self.saved),
            };
            let dirs = PagesDirs {
                cache: dir.join("files"),
                stores: None,
            };
            let sink = Box::new(drives.sink(slot));
            CopySlot {
                service: PagesService::start(queue, &dirs, Box::new(link), sink, drawn),
                hosts,
                apps: None,
            }
        });
        Copies::start(drives, slots.collect(), self.service.handle(), false, times)
    }
}

pub struct Size(pub u32, pub u32, pub PageScheme);

pub const USUAL: Size = Size(500, 400, PageScheme::Light);

pub fn ask(
    rig: &Rig<impl Turns>,
    run: u64,
    agent: u64,
    panel: &str,
    Size(width, height, scheme): Size,
) {
    let what = PageTask::Check {
        width,
        height,
        scheme,
    };
    ask_for(rig, run, agent, panel, what);
}

/// All a read can tell of.
pub fn read_all(target: PageTarget) -> PageTask {
    PageTask::Read {
        target,
        visible: false,
        text: true,
    }
}

pub fn ask_for(rig: &Rig<impl Turns>, run: u64, agent: u64, panel: &str, what: PageTask) {
    let page = rig.host_page(panel);
    let ask = DrivePage {
        run,
        agent,
        agent_name: format!("agent {agent}"),
        space: page_ref(panel).space,
        page: DrivenPage::Panel {
            panel: panel.to_owned(),
            version: page.version,
            key: page.key,
            edition: page.edition,
            hosts: page.hosts,
        },
        what,
    };
    rig.hosts.drives.ask(&host(), 1, ask);
}

pub fn press(on: &str) -> PageStep {
    let text = on.to_owned();
    PageStep::Click {
        at: PageAt::Text { text },
    }
}

pub fn write(text: &str) -> PageStep {
    PageStep::Type {
        text: text.to_owned(),
        at: None,
        clear: false,
    }
}

pub fn hit(key: &str) -> PageStep {
    PageStep::Key {
        key: key.to_owned(),
    }
}

pub fn wait(ms: u64) -> PageStep {
    PageStep::Wait {
        ms: Some(ms),
        text: None,
    }
}

pub struct Runs<'a, A: Turns> {
    pub app: &'a A,
    pub rig: &'a Rig<'a, A>,
    pub copies: &'a Copies,
}

impl<A: Turns> Runs<'_, A> {
    pub fn act(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) {
        ask_for(self.rig, run, 9, "p", PageTask::Act { target, steps });
    }

    #[track_caller]
    pub fn acted(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) -> PageReport {
        self.act(run, target, steps);
        self.copies.report(self.app, run).0
    }

    #[track_caller]
    pub fn done(&self, run: u64, target: PageTarget, steps: Vec<PageStep>) -> PageReport {
        let all = u32::try_from(steps.len()).unwrap();
        let report = self.acted(run, target, steps);
        assert_eq!(report.steps_done, Some(all), "{report:?}");
        assert_eq!((&report.problem, report.ended), (&None, None));
        report
    }

    #[track_caller]
    pub fn refused(&self, run: u64) -> PageRefusal {
        match self.copies.answer(self.app, run).0 {
            PageOutcome::Refused { why } => why,
            other @ PageOutcome::Done { .. } => panic!("{other:?}"),
        }
    }

    #[track_caller]
    pub fn says(&self, run: u64, target: PageTarget) -> PageReport {
        ask_for(self.rig, run, 9, "p", read_all(target));
        self.copies.report(self.app, run).0
    }
}

/// A page with one of each kind of control.
pub const FORM: &str = r#"<!doctype html><title>form</title>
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
      // A list has one in newer versions of WebKit only.
      const list = document.getElementById("size");
      try { list.showPicker?.(); tried.push(list.showPicker ? "shown" : "NotAllowedError"); } catch (error) { tried.push(error.name); }
      said(tried.join(), event);
    };
    window.values = () => [...document.querySelectorAll("input,textarea,select")].map((el) => el.value).join("|")
      + "|" + document.getElementById("rich").textContent;
  </script>"#;

pub fn control<'a>(report: &'a PageReport, name: &str) -> &'a PageControl {
    let controls = &report.view.as_ref().expect("a view").controls;
    let found = controls.iter().find(|control| control.name == name);
    found.unwrap_or_else(|| panic!("no {name}: {controls:?}"))
}

/// Fields that take a text in their own way.
const FIELDS: &str = r#"<!doctype html><title>fields</title>
  <input aria-label="Full" maxlength="2" value="ab"> <input aria-label="Nearly" maxlength="3" value="ab">
  <img name="execCommand"> <img name="queryCommandEnabled"> <input aria-label="Same" value="ab"> <input aria-label="Vetoed" value="ab"> <input aria-label="Own" value="ab">
  <input aria-label="Turned" value="ab"> <input aria-label="Quiet" value="ab">
  <div id="host"></div> <iframe style="height: 60px"></iframe>
  <script>
    const field = (name) => document.querySelector(`[aria-label=${name}]`);
    field("Vetoed").addEventListener("beforeinput", (event) => event.preventDefault());
    addEventListener("input", (event) => { if (event.target === field("Quiet")) event.stopImmediatePropagation(); }, true);
    field("Turned").addEventListener("beforeinput", (event) => {
      event.preventDefault();
      event.target.setSelectionRange(0, 0);
    });
    field("Own").addEventListener("beforeinput", (event) => {
      event.preventDefault();
      event.target.value += event.data.toUpperCase();
    });
    // A frame in a shadow root, and a shadow root in a frame.
    const root = document.getElementById("host").attachShadow({ mode: "open" });
    root.innerHTML = "<iframe style='height: 60px' srcdoc='<input aria-label=InShadow value=ab>'></iframe>";
    const frame = document.querySelector("iframe");
    frame.onload = () => {
      const inner = frame.contentDocument.getElementById("host").attachShadow({ mode: "open" });
      inner.innerHTML = "<input aria-label=InFrame value=ab>";
      window.ready = gone.length === 3;
    };
    // Frames that the page takes away: as the text has come, before it does, and in place of it.
    const gone = [];
    for (const [name, type, veto] of [["Goes", "input"], ["Leaves", "beforeinput"], ["Vanishes", "beforeinput", true]]) {
      const one = document.body.appendChild(document.createElement("iframe"));
      one.style.height = "60px";
      one.onload = () => {
        const text = one.contentDocument.querySelector("div");
        text.addEventListener(type, (event) => {
          if (veto) event.preventDefault();
          one.remove();
        });
        if (gone.push([name, text]) === 3) frame.srcdoc = "<div id=host></div>";
      };
      one.srcdoc = `<div contenteditable role=textbox aria-label=${name}>ab</div>`;
    }
    window.texts = () => Object.fromEntries(gone.map(([name, text]) => [name, text.textContent]));
    window.values = () => [...["Full", "Nearly", "Same", "Vetoed", "Own", "Turned"].map(field),
      root.querySelector("iframe").contentDocument.querySelector("input"),
      frame.contentDocument.getElementById("host").shadowRoot.querySelector("input")].map((one) => one.value);
  </script>"#;

/// Fields that get the cursor late: the pointer's events keep the page busy, so that the click
/// itself waits, and the last field is given the cursor by the click's own handler. Only Linux tells a hidden page
/// of the pointer's moves.
const LATE: &str = r#"<!doctype html><title>late</title>
  <input aria-label="First" value="a"> <input aria-label="Second" value="b">
  <button>Write here</button> <input id="own" value="c"> <button>No field</button>
  <script>
    const [first, second, own] = document.querySelectorAll("input");
    const busy = (ms) => () => { for (const until = Date.now() + ms; Date.now() < until;); };
    first.addEventListener("mousemove", busy(300));
    first.addEventListener("mousedown", busy(300));
    second.addEventListener("mousemove", busy(500));
    document.querySelector("button").onclick = () => own.focus();
    window.values = () => [first, second, own].map((one) => one.value);
  </script>"#;

/// A text waits until the click before it has put the cursor in its field.
pub fn a_text_waits_for_its_click<A: Views>(app: &A, rig: &Rig<'_, A>, copies: &Copies) {
    const TEST: PageTarget = PageTarget::Test;
    rig.put("p", &[], &[("index.html", LATE)]);
    ask(rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().remove(0);
    let runs = Runs { app, rig, copies };
    let typed = |on: &str| PageStep::Type {
        text: "x".to_owned(),
        at: Some(PageAt::Text {
            text: on.to_owned(),
        }),
        clear: true,
    };
    runs.done(
        2,
        TEST,
        vec![typed("First"), typed("Second"), typed("Write here")],
    );
    let values = "return values()";
    assert_eq!(app.js(&copy, values), json!(["x", "x", "x"]));
    // The click of a step before it is still on its way, and isn't the text's own.
    app.js(
        &copy,
        "for (const one of [first, second]) one.value = 'b'; document.activeElement.blur()",
    );
    let at = PageAt::Text {
        text: "First".to_owned(),
    };
    runs.done(4, TEST, vec![PageStep::Click { at }, typed("Second")]);
    assert_eq!(app.js(&copy, values), json!(["b", "x", "x"]));

    let report = runs.acted(3, TEST, vec![typed("No field")]);
    let problem = report.problem.expect("a reason");
    assert!(
        problem.starts_with("step 1: the click on it led to no field"),
        "{problem}"
    );
    assert_eq!(app.js(&copy, values), json!(["b", "x", "x"]));
}

/// Places whose click never comes through, or not so that it is heard of, while another field has
/// the cursor.
const MISSED: &str = r#"<!doctype html><title>missed</title><style>iframe { position: absolute; top: 100px; height: 60px } iframe + iframe { top: 200px }</style>
  <input aria-label="Old" value="old"> <input aria-label="Quiet" value="a"> <button>Mute</button> <button>Elsewhere</button>
  <iframe srcdoc="<input aria-label=Goes>"></iframe> <iframe srcdoc="<input aria-label=Leaves>"></iframe>
  <script>
    const named = (name) => document.querySelector(`[aria-label=${name}]`);
    const [mute, elsewhere] = document.querySelectorAll("button");
    // First of all, so that nobody else hears of these.
    for (const type of ["pointerup", "mouseup"]) {
      addEventListener(type, (event) => {
        if ([named("Quiet"), mute, elsewhere].includes(event.target)) event.stopImmediatePropagation();
      }, true);
    }
    // The cursor stays where it is.
    addEventListener("mousedown", (event) => { if (event.target !== named("Quiet") && event.target !== named("Old")) event.preventDefault(); }, true);
    elsewhere.onclick = () => { location.href = "two.html"; };
    onload = () => {
      // A frame goes while the button is down.
      for (const frame of document.querySelectorAll("iframe")) {
        frame.contentWindow.addEventListener("mousedown", (event) => {
          event.preventDefault();
          frame.remove();
        }, true);
      }
      window.ready = true;
    };
    window.values = () => [named("Old").value, named("Quiet").value];
  </script>"#;

/// A text that names its field never goes where the cursor happens to be instead.
pub fn a_text_goes_by_no_other_click<A: Views>(app: &A, rig: &Rig<'_, A>, copies: &Copies) {
    const TEST: PageTarget = PageTarget::Test;
    let two = "<!doctype html><title>two</title><input autofocus value=two>
      <script>onload = () => { document.querySelector('input').focus(); window.ready = true; }</script>";
    rig.put("p", &[], &[("index.html", MISSED), ("two.html", two)]);
    ask(rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().remove(0);
    let ready = || app.js(&copy, "return window.ready ?? false") == json!(true);
    assert!(app.until(ready));
    let runs = Runs { app, rig, copies };
    let at = |on: &str| PageAt::Text {
        text: on.to_owned(),
    };
    let typed = |on: &str| PageStep::Type {
        text: "x".to_owned(),
        at: Some(at(on)),
        clear: true,
    };
    // It has the cursor before each of these.
    let old = || PageStep::Click { at: at("Old") };
    let values = "return values()";
    let isnt_done = |run: u64, steps: Vec<PageStep>, why: &str| {
        let done = u32::try_from(steps.len()).unwrap() - 1;
        let report = runs.acted(run, TEST, steps);
        assert_eq!(report.steps_done, Some(done), "{report:?}");
        let problem = report.problem.expect("a reason");
        assert!(problem.contains(why), "{problem}");
    };
    let missed = "the click on it didn't come through";
    isnt_done(2, vec![old(), typed("Goes")], missed);
    assert_eq!(app.js(&copy, values), json!(["old", "a"]));
    // What waited for the click before it hears the next one, which isn't its own.
    let mute = PageStep::Click { at: at("Mute") };
    isnt_done(3, vec![old(), mute, typed("Leaves")], missed);
    assert_eq!(app.js(&copy, values), json!(["old", "a"]));
    // The click isn't heard of, but the cursor is in the very field.
    runs.done(4, TEST, vec![typed("Quiet")]);
    assert_eq!(app.js(&copy, values), json!(["old", "x"]));

    // Another document, whose field has the cursor.
    isnt_done(5, vec![old(), typed("Elsewhere")], "another document");
    assert!(app.until(ready));
    let value = "return [document.title, document.querySelector('input').value]";
    assert_eq!(app.js(&copy, value), json!(["two", "two"]));
}

/// Places that take their click in ways of their own.
const LED: &str = r#"<!doctype html><title>led</title>
  <input aria-label="Old" value="old">
  <button>Opens</button> <div role="button">Search here <input></div>
  <iframe style="padding: 9px; border: 3px solid; transform: scale(.6)"
    srcdoc="<body style='margin: 60px 0 0 90px'><input aria-label=Small style='width: 40px; height: 12px'>"></iframe>
  <div role="textbox" tabindex="0" aria-label="Editor" style="height: 40px">text</div> <textarea style="opacity: 0"></textarea>
  <button>Find</button> <button>Stays</button> <button>Add</button> <button>Toggle</button> <button>Again</button> <button>Draws</button> <button>Later</button>
  <script>
    const [old, search] = document.querySelectorAll("input"), text = document.querySelector("textarea");
    const [opens, find, stays, add, toggle, again, draws, later] = document.querySelectorAll("button"), [wrapper, editor] = document.querySelectorAll("div");
    // Then the mouse's own events don't come.
    for (const one of [opens, wrapper]) one.addEventListener("pointerdown", (event) => event.preventDefault());
    wrapper.addEventListener("pointerdown", () => search.focus());
    window.opened = 0;
    opens.onclick = () => { opened += 1; };
    for (const one of [editor, find, stays, add]) one.addEventListener("mousedown", (event) => event.preventDefault());
    editor.addEventListener("mousedown", () => text.focus());
    find.onclick = () => search.focus();
    again.onclick = () => { old.blur(); old.focus(); };
    // It is busy with the click, and gives the cursor right after.
    draws.onclick = () => {
      for (const until = Date.now() + 150; Date.now() < until;);
      setTimeout(() => search.focus());
    };
    later.onclick = () => requestAnimationFrame(() => requestAnimationFrame(() => search.focus()));
    // A field of its own, which comes by itself.
    const asks = (name) => setTimeout(() => {
      const dialog = document.body.appendChild(document.createElement("dialog"));
      dialog.innerHTML = `<textarea aria-label=${name} autofocus>draft</textarea>`;
      dialog.show();
    }, 1000);
    add.onclick = () => asks("Late");
    toggle.onpointerdown = () => asks("Draft");
    window.drafts = () => [...document.querySelectorAll("dialog textarea")].map((one) => one.value);
    onload = () => { window.ready = true; };
    window.values = () => [old.value, search.value, document.querySelector("iframe").contentDocument.querySelector("input").value, text.value];
  </script>"#;

/// A text goes where its click led, however the page takes that, and not to the field before.
pub fn a_text_goes_where_its_click_led<A: Views>(app: &A, rig: &Rig<'_, A>, copies: &Copies) {
    const TEST: PageTarget = PageTarget::Test;
    rig.put("p", &[], &[("index.html", LED)]);
    ask(rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().remove(0);
    assert!(app.until(|| app.js(&copy, "return window.ready ?? false") == json!(true)));
    let runs = Runs { app, rig, copies };
    let at = |on: &str| PageAt::Text {
        text: on.to_owned(),
    };
    let click = |on: &str| PageStep::Click { at: at(on) };
    let typed = |on: &str, text: &str| PageStep::Type {
        text: text.to_owned(),
        at: Some(at(on)),
        clear: true,
    };
    let values = "return values()";
    // The first click in a page that has put the cursor in a field already. It didn't lead there.
    app.js(&copy, "document.querySelector('input').focus()");
    let report = runs.acted(16, TEST, vec![typed("Stays", "no")]);
    let problem = report.problem.expect("a reason");
    assert!(problem.contains("led to no field"), "{problem}");
    let began = Instant::now();
    let opens = || click("Opens");
    runs.done(
        2,
        TEST,
        vec![opens(), opens(), opens(), typed("Small", "x")],
    );
    // Each would take 2 s if it weren't heard of.
    assert!(began.elapsed() < Duration::from_secs(6));
    assert_eq!(app.js(&copy, "return opened"), json!(3));
    // The second time each has the cursor already.
    for (run, text) in [(3, "a"), (4, "b")] {
        let to = |on: &str| vec![click("Old"), typed(on, "-"), typed(on, text)];
        runs.done(run, TEST, to("Search here"));
        runs.done(run + 2, TEST, to("Editor"));
        assert_eq!(app.js(&copy, values), json!(["old", text, "x", text]));
    }
    runs.done(7, TEST, vec![click("Old"), typed("Find", "found")]);
    assert_eq!(app.js(&copy, values), json!(["old", "found", "x", "b"]));
    let given = vec![click("Old"), typed("Again", "had"), typed("Draws", "drawn")];
    runs.done(8, TEST, given);
    assert_eq!(app.js(&copy, values), json!(["had", "drawn", "x", "b"]));
    runs.done(15, TEST, vec![click("Old"), typed("Later", "later")]);
    assert_eq!(app.js(&copy, values), json!(["had", "later", "x", "b"]));
    runs.done(14, TEST, vec![typed("Old", "old")]);
    // Nothing but clearing it.
    runs.done(9, TEST, vec![typed("Find", "")]);
    assert_eq!(app.js(&copy, values), json!(["old", "", "x", "b"]));

    // The cursor stays where it was, or gets into a field only later: by the click's own doing, or by
    // something else's. Neither is where the click led.
    for (n, (on, text)) in [
        ("Stays", "no"),
        ("Add", "no"),
        ("Toggle", "no"),
        ("Toggle", ""),
    ]
    .into_iter()
    .enumerate()
    {
        let run = 10 + u64::try_from(n).unwrap();
        let report = runs.acted(run, TEST, vec![click("Old"), typed(on, text)]);
        assert_eq!(report.steps_done, Some(1), "{on}: {report:?}");
        let problem = report.problem.expect("a reason");
        assert!(problem.contains("led to no field"), "{on}: {problem}");
        let there = json!(vec!["draft"; n]);
        assert!(app.until(|| app.js(&copy, "return drafts()") == there));
    }
    assert_eq!(app.js(&copy, values), json!(["old", "", "x", "b"]));
}

/// Each click makes the page draw slowly for a while, and it moves the cursor by a timer between two
/// frames, or as it draws one of them.
const SLOW: &str = r#"<!doctype html><title>slow</title>
  <input aria-label="Old" value="old"> <input aria-label="Taken" value="taken"> <input aria-label="Search" value="search">
  <button>Leads</button> <button>Nowhere</button> <button>Soon</button> <button>Third</button> <button>Second</button> <button>Busy</button>
  <script>
    const [old, taken, search] = document.querySelectorAll("input"), buttons = [...document.querySelectorAll("button")];
    for (const one of buttons) one.addEventListener("mousedown", (event) => event.preventDefault());
    const [leads, nowhere, soon, third, second, busy] = buttons;
    // What came when after the last click, in ms.
    let clicked = 0, times = [];
    const notes = (what) => times.push([what, Math.round(performance.now() - clicked)]);
    // The page's own handler has had the click by then, so it's no earlier than the helper's clock.
    addEventListener("click", () => { clicked = performance.now(); });
    addEventListener("focusin", (event) => notes(event.target.ariaLabel), true);
    // Has `then` run in that frame after the click. Each takes this long.
    const draws = (frames, then, takes = 150) => requestAnimationFrame(() => {
      notes("frame");
      for (const until = Date.now() + takes; Date.now() < until;);
      if (frames === 1) then(); else draws(frames - 1, then, takes);
    });
    // So long after the page is done with the click, also where its first frame comes before that.
    const moves = (field, ms) => { setTimeout(() => setTimeout(() => field.focus(), ms)); draws(4, () => {}); };
    taken.onclick = () => moves(old, 70);
    leads.onclick = () => { search.focus(); moves(old, 70); };
    nowhere.onclick = () => moves(search, 70);
    soon.onclick = () => moves(search, 200);
    third.onclick = () => draws(3, () => search.focus());
    // After the first 50 ms, and well before 400.
    second.onclick = () => draws(2, () => search.focus(), 60);
    // Something else keeps the page busy, so the helper's own timer comes late.
    busy.onclick = () => setTimeout(() => { for (const until = Date.now() + 90; Date.now() < until;); search.focus(); }, 10);
    onload = () => { window.ready = true; };
    window.values = () => [old, taken, search].map((one) => one.value);
  </script>"#;

/// While a page draws slowly, a text goes to no field that something else gives the cursor.
pub fn a_text_goes_by_no_other_focus<A: Views>(app: &A, rig: &Rig<'_, A>, copies: &Copies) {
    const TEST: PageTarget = PageTarget::Test;
    rig.put("p", &[], &[("index.html", SLOW)]);
    ask(rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().remove(0);
    assert!(app.until(|| app.js(&copy, "return window.ready ?? false") == json!(true)));
    let runs = Runs { app, rig, copies };
    let at = |on: &str| PageAt::Text {
        text: on.to_owned(),
    };
    let typed = |on: &str| PageStep::Type {
        text: "x".to_owned(),
        at: Some(at(on)),
        clear: true,
    };
    let acts = |run, on: &str| {
        app.js(&copy, "old.focus(); times = []");
        let report = runs.acted(run, TEST, vec![typed(on)]);
        // What the page still does after it doesn't get into the next one.
        app.wait(Duration::from_millis(800));
        let values = app.js(&copy, "const now = values(); [old.value, taken.value, search.value] = ['old', 'taken', 'search']; return now");
        (report, values)
    };
    // The right field had it, and may have the text. The one that has it now hasn't.
    for (run, on, right) in [
        (2, "Taken", json!(["old", "x", "search"])),
        (3, "Leads", json!(["old", "taken", "x"])),
    ] {
        let (report, values) = acts(run, on);
        let is_done = report.steps_done == Some(1);
        assert_eq!(values == right, is_done, "{on}: {values} {report:?}");
        assert!(is_done || values[0] == "old", "{on}: {values} {report:?}");
    }
    for (run, on) in [(4, "Nowhere"), (5, "Soon"), (6, "Third"), (7, "Busy")] {
        let (report, values) = acts(run, on);
        assert_eq!(values, json!(["old", "taken", "search"]), "{on}");
        let problem = report.problem.expect("a reason");
        assert!(problem.contains("led to no field"), "{on}: {problem}");
    }
    // The second frame counts, however late. A page that isn't drawn isn't waited for so long.
    if app.js(&copy, "return document.visibilityState") == "visible" {
        for run in 8..=10 {
            let (report, values) = acts(run, "Second");
            let times = app.js(&copy, "return times");
            let cursor = times.as_array().unwrap().iter();
            let cursor = cursor.rev().find(|time| time[0] == "Search");
            let is_slow = cursor.is_some_and(|time| time[1].as_u64() > Some(400));
            let is_refused = report.problem.as_deref();
            let is_refused = is_refused.is_some_and(|said| said.contains("led to no field"));
            let is_unchanged = values == json!(["old", "taken", "search"]);
            // Only a computer that was too slow for the test gets another try, and only after the
            // refusal that is right then. A text in any field ends the test.
            if is_slow && is_refused && is_unchanged && run < 10 {
                continue;
            }
            let said = format!("try {}, ms after the click: {times} {report:?}", run - 7);
            assert_eq!(values, json!(["old", "taken", "x"]), "{said}");
            break;
        }
    }
}

/// A field that has the cursor, and is no part of what is clicked any more.
const STALE: &str = r#"<!doctype html><title>stale</title>
  <style>.off, button:disabled { pointer-events: none }</style>
  <div role="button" aria-label="Wrapper" style="width: 200px; height: 30px"><input id="inner" value="in" style="width: 190px"></div>
  <div id="bar"><button>Once</button></div> <div><button>Passes</button></div> <p id="end"></p> <textarea style="opacity: 0">draft</textarea>
  <script>
    const inner = document.getElementById("inner"), text = document.querySelector("textarea");
    const [once, passes] = document.querySelectorAll("button");
    window.downs = 0;
    window.ups = 0;
    addEventListener("pointerup", () => { ups += 1; }, true);
    // The cursor stays where it is, but for what these do.
    addEventListener("mousedown", (event) => event.preventDefault(), true);
    once.onclick = () => { downs += 1; text.focus(); once.disabled = true; };
    passes.onclick = () => { downs += 1; text.focus(); };
  </script>"#;

/// Another field has the cursor, and keeps it when the click goes elsewhere.
const LEFT: &str = r#"<!doctype html><title>left</title>
  <input id="old" value="old"> <p style="height: 30px"><input aria-label="New" value="new"></p> <button>Slow</button>
  <iframe srcdoc="<input value=in>"></iframe>
  <script>
    const [old, one] = document.querySelectorAll("input"), slow = document.querySelector("button"), frame = document.querySelector("iframe");
    window.ups = 0;
    addEventListener("pointerup", () => { ups += 1; }, true);
    addEventListener("mousedown", (event) => { if (event.target !== one) event.preventDefault(); }, true);
    slow.addEventListener("pointerdown", () => { for (const until = Date.now() + 700; Date.now() < until;); });
    window.inner = () => frame.contentDocument.querySelector("input");
  </script>"#;

/// The parts of a step, one by one, so that the page can change between them. `shown` is the page "p".
struct Parts<'a, A: Views> {
    app: &'a A,
    pages: PagesHandle,
    hold: Arc<Hold>,
    view: ViewId,
    shown: A::View,
}

impl<'a, A: Views> Parts<'a, A> {
    fn new(app: &'a A, rig: &Rig<'_, A>, shown: A::View) -> Self {
        assert!(app.until(|| {
            app.js(&shown, "return document.readyState === 'complete'") == json!(true)
        }));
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
        let parts = Parts {
            app,
            pages,
            hold,
            view,
            shown,
        };
        parts.script(Script::Guard(json!({ "on": true }).to_string()));
        parts
    }

    #[track_caller]
    fn js(&self, body: &str) -> Value {
        self.app.js(&self.shown, body)
    }

    #[track_caller]
    fn came<T>(&self, told: &Receiver<T>) -> T {
        let mut answer = None;
        let is_there = self.app.until(|| {
            answer = told.try_recv().ok();
            answer.is_some()
        });
        assert!(is_there, "no answer");
        answer.expect("an answer")
    }

    #[track_caller]
    fn script(&self, script: Script) -> Value {
        let (tell, told) = mpsc::channel();
        let answer = Box::new(move |answer: Option<String>| tell.send(answer).unwrap());
        let hold = Some(Arc::clone(&self.hold));
        self.pages.script(self.view, script, hold, answer);
        serde_json::from_str(&self.came(&told).expect("an answer")).unwrap()
    }

    #[track_caller]
    fn makes(&self, input: Input) -> Result<(), NotMade> {
        let (tell, told) = mpsc::channel();
        let made = Box::new(move |made| tell.send(made).unwrap());
        self.pages
            .input(self.view, input, Arc::clone(&self.hold), made);
        self.came(&told)
    }

    /// Finds where to click.
    #[track_caller]
    fn press(&self, on: &str, number: u32) -> (f64, f64) {
        let call = json!({ "what": "press", "text": on, "press": number });
        let at = self.script(Script::Change(call.to_string()));
        let place = |of: &str| at["ok"][of].as_f64().unwrap_or_else(|| panic!("{at}"));
        (place("x"), place("y"))
    }

    /// Without a move before it the page gets the press at once, ahead of what is asked next.
    #[track_caller]
    fn click(&self, (x, y): (f64, f64)) {
        assert_eq!(self.makes(Input::Click { x, y }), Ok(()));
    }

    #[track_caller]
    fn is_let_go(&self, times: u32) {
        let is = || self.js("return ups") == json!(times);
        assert!(self.app.until(is), "{times}");
    }

    #[track_caller]
    fn writable(&self, press: Option<u32>, last: bool) -> Value {
        let call = json!({ "what": "writable", "clear": true, "press": press, "last": last });
        self.script(Script::Change(call.to_string()))
    }

    /// What the step says once the click is over.
    #[track_caller]
    fn found(&self, press: u32) -> String {
        let mut said = json!(null);
        assert!(self.app.until(|| {
            said = self.writable(Some(press), false);
            said["ok"]["waits"] != json!(true)
        }));
        said.to_string()
    }
}

/// A click that goes elsewhere than it seemed doesn't lead to the field that has the cursor.
pub fn a_text_goes_to_no_field_of_before<A: Views>(
    app: &A,
    rig: &Rig<'_, A>,
    shown: impl FnOnce() -> A::View,
) {
    rig.put("p", &[], &[("index.html", STALE)]);
    let parts = Parts::new(app, rig, shown());
    let values = "return [inner.value, text.value, downs]";
    let refused = "led to no field";

    // The field under the point leaves what the step names.
    parts.js("inner.focus()");
    let at = parts.press("Wrapper", 1);
    parts.js("document.getElementById('end').append(inner); inner.focus()");
    parts.click(at);
    parts.is_let_go(1);
    let said = parts.found(1);
    assert!(said.contains(refused), "{said}");

    // Each led to the hidden field once, and has it still. Then the click goes to what is around it.
    let at = parts.press("Passes", 2);
    parts.click(at);
    parts.is_let_go(2);
    assert_eq!(parts.found(2), json!({"ok": {"empty": false}}).to_string());
    let at = parts.press("Passes", 3);
    parts.js("passes.className = 'off'");
    parts.click(at);
    parts.is_let_go(3);
    let said = parts.found(3);
    assert!(said.contains(refused), "{said}");

    let at = parts.press("Once", 4);
    parts.js("inner.focus()");
    parts.click(at);
    parts.is_let_go(4);
    assert_eq!(parts.found(4), json!({"ok": {"empty": false}}).to_string());
    let call = json!({ "what": "press", "text": "Once", "press": 5 });
    let said = parts.script(Script::Change(call.to_string())).to_string();
    assert!(said.contains("disabled"), "{said}");
    assert_eq!(parts.js(values), json!(["in", "draft", 2]));
    parts.pages.unuse(page_ref("p"), parts.hold);
}

/// Whatever changes between the parts of a step, the text goes to no other field than the one that
/// the part before found.
pub fn a_text_stays_with_its_field<A: Views>(
    app: &A,
    rig: &Rig<'_, A>,
    shown: impl FnOnce() -> A::View,
) {
    rig.put("p", &[], &[("index.html", LEFT)]);
    let parts = Parts::new(app, rig, shown());
    let missed = |press: u32| {
        let said = parts.writable(Some(press), false);
        assert_eq!(said, json!({"ok": {"waits": true}}));
        let said = parts.writable(Some(press), true).to_string();
        assert!(said.contains("didn't come through"), "{said}");
    };
    let values = "return [old.value, one.value]";
    let was = json!(["old", "new"]);

    // The field moves before the click comes, which goes to the place it left.
    let at = parts.press("New", 1);
    parts.js("old.focus(); one.style = 'position: absolute; top: 300px'");
    parts.click(at);
    parts.is_let_go(1);
    missed(1);
    // An earlier click ends after the next one is expected at the same point.
    let at = parts.press("Slow", 2);
    parts.click(at);
    parts.press("Slow", 3);
    parts.is_let_go(2);
    missed(3);
    assert_eq!(parts.js(values), was);

    // The frame gets another document, or goes, once its field was found.
    let changes = [
        "frame.srcdoc = '<input value=other>';
          await new Promise((done) => { frame.onload = done; }); inner().focus()",
        "frame.remove(); old.focus()",
    ];
    for change in changes {
        parts.js("inner().focus()");
        assert_eq!(parts.writable(None, false), json!({"ok": {"empty": false}}));
        parts.js(change);
        let text = Input::Text("x".to_owned());
        assert_eq!(parts.makes(text), Err(NotMade::Moved), "{change}");
        assert_eq!(parts.js(values), was);
        if change.contains("srcdoc") {
            assert_eq!(parts.js("return inner().value"), json!("other"));
        }
    }
    // Nothing of it is in the way of the next one.
    assert_eq!(parts.writable(None, false), json!({"ok": {"empty": false}}));
    assert_eq!(parts.makes(Input::Text("x".to_owned())), Ok(()));
    assert_eq!(parts.js(values), json!(["x", "new"]));
    parts.pages.unuse(page_ref("p"), parts.hold);
}

/// A text goes into the field that was looked at, wherever that is, and the agent hears when none of
/// it did, or when only the page knows.
pub fn a_text_is_taken_or_not<A: Views>(app: &A, rig: &Rig<'_, A>, copies: &Copies) {
    const TEST: PageTarget = PageTarget::Test;
    rig.put("p", &[], &[("index.html", FIELDS)]);
    ask(rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let copy = app.views().remove(0);
    assert!(app.until(|| app.js(&copy, "return window.ready ?? false") == json!(true)));
    let runs = Runs { app, rig, copies };
    let typed = |on: &str, text: &str, clear| PageStep::Type {
        text: text.to_owned(),
        at: Some(PageAt::Text {
            text: on.to_owned(),
        }),
        clear,
    };
    runs.done(
        2,
        TEST,
        vec![
            typed("Nearly", "cd", false),
            typed("Own", "c", false),
            // It has the cursor when the next one gets it, and keeps what it has.
            typed("Same", "ab", true),
            typed("InShadow", "c", false),
            typed("InFrame", "c", false),
            typed("Goes", "cd", true),
        ],
    );
    let values = "return values()";
    let now = json!(["ab", "abc", "ab", "ab", "abC", "ab", "abc", "abc"]);
    assert_eq!(app.js(&copy, values), now);

    let full = typed("Full", "c", false);
    let vetoed = typed("Vetoed", "c", false);
    let itself = "step 1: the page handled the text itself";
    let report = runs.acted(3, TEST, vec![full.clone(), wait(1)]);
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    let problem = report.problem.expect("a reason");
    assert!(problem.starts_with("step 1: the page didn't take the text"));
    let report = runs.acted(4, TEST, vec![vetoed.clone(), wait(1)]);
    assert_eq!(report.steps_done, Some(2), "{report:?}");
    let problem = report.problem.expect("a note");
    assert!(problem.starts_with(itself), "{problem}");
    // The last one has the same text again, and nobody hears that it came.
    let (turned, quiet) = (typed("Turned", "c", false), typed("Quiet", "ab", true));
    for (run, one) in [(8, turned), (9, quiet)] {
        let report = runs.acted(run, TEST, vec![one, wait(1)]);
        assert_eq!(report.steps_done, Some(2), "{report:?}");
        let problem = report.problem.expect("a note");
        assert!(problem.starts_with(itself), "{problem}");
    }
    let report = runs.acted(5, TEST, vec![vetoed, full]);
    assert_eq!(report.steps_done, Some(1), "{report:?}");
    let problem = report.problem.expect("a reason");
    assert!(
        problem.starts_with("step 2: ") && problem.contains(&format!("Also, {itself}")),
        "{problem}"
    );
    assert_eq!(app.js(&copy, values), now);

    // That a frame left says nothing of the text.
    let report = runs.acted(6, TEST, vec![typed("Leaves", "cd", true), wait(1)]);
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    let problem = report.problem.expect("a reason");
    assert!(problem.starts_with("step 1: the page didn't take the text"));
    let report = runs.acted(7, TEST, vec![typed("Vanishes", "cd", true), wait(1)]);
    assert_eq!(report.steps_done, Some(2), "{report:?}");
    let problem = report.problem.expect("a note");
    assert!(problem.starts_with(itself), "{problem}");
    let texts = json!({"Goes": "cd", "Leaves": "ab", "Vanishes": "ab"});
    assert_eq!(app.js(&copy, "return texts()"), texts);
}

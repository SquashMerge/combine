//! What an agent asks for in the tests, and what it is told, whatever engine draws the pages.

use std::cell::RefCell;
use std::path::Path;
use std::sync::atomic::AtomicU64;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;

use combine_app::pages::drive::{CopySlot, DriveLink, Drives, Times, COPIES_MAX};
use combine_app::pages::engine::Engine;
use combine_app::pages::needs::PagesHandle;
use combine_app::pages::service::{PagesDirs, PagesQueue, PagesService};
use combine_protocol::{
    DrivePage, DrivenPage, HostId, PageAt, PageControl, PageDriven, PageOutcome, PagePart,
    PageRefusal, PageReport, PageScheme, PageStep, PageTarget, PageTask,
};
use serde_json::json;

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
  <div id="host"></div> <iframe style="height: 60px"></iframe>
  <script>
    const field = (name) => document.querySelector(`[aria-label=${name}]`);
    field("Vetoed").addEventListener("beforeinput", (event) => event.preventDefault());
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
    window.values = () => [...["Full", "Nearly", "Same", "Vetoed", "Own"].map(field),
      root.querySelector("iframe").contentDocument.querySelector("input"),
      frame.contentDocument.getElementById("host").shadowRoot.querySelector("input")].map((one) => one.value);
  </script>"#;

/// Fields that get the cursor late: the first of the pointer's events keeps the page busy, so that
/// the click itself waits, and the last field is given the cursor by the page.
const LATE: &str = r#"<!doctype html><title>late</title>
  <input aria-label="First" value="a"> <input aria-label="Second" value="b">
  <button>Write here</button> <input id="own" value="c"> <button>No field</button>
  <script>
    const [first, second, own] = document.querySelectorAll("input");
    second.addEventListener("mousemove", () => {
      for (const until = Date.now() + 500; Date.now() < until;);
    });
    document.querySelector("button").onclick = () => setTimeout(() => own.focus(), 500);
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

    let report = runs.acted(3, TEST, vec![typed("No field")]);
    let problem = report.problem.expect("a reason");
    assert!(
        problem.starts_with("step 1: no field has the cursor"),
        "{problem}"
    );
    assert_eq!(app.js(&copy, values), json!(["x", "x", "x"]));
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
    let now = json!(["ab", "abc", "ab", "ab", "abC", "abc", "abc"]);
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

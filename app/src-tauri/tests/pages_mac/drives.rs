//! An agent's test copies in real WebKit views: apart from the page the user has open, seen by
//! nobody, and drawn as they are for the picture.

use std::path::Path;
use std::time::Duration;

use combine_app::pages::drive::Times;
use combine_protocol::{
    DrivePage, DrivenPage, PageOutcome, PageRefusal, PageScheme, PageTarget, PageTask,
    PAGE_PICTURE_MAX,
};
use objc2::rc::Retained;
use objc2::AllocAnyThread;
use objc2_app_kit::{NSBitmapImageRep, NSView};
use objc2_foundation::NSData;
use objc2_web_kit::WKWebView;
use serde_json::json;

use super::app::{host, page_ref, App, Rig};
use super::window::{has_keyboard, stand_in};

pub struct Size(pub u32, pub u32, pub PageScheme);

pub const USUAL: Size = Size(500, 400, PageScheme::Light);

pub fn ask(rig: &Rig, run: u64, agent: u64, panel: &str, Size(width, height, scheme): Size) {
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

pub fn ask_for(rig: &Rig, run: u64, agent: u64, panel: &str, what: PageTask) {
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

/// A picture's colour at a point, in parts of 255.
pub struct Pixels(Retained<NSBitmapImageRep>);

impl Pixels {
    pub fn of(jpeg: &[u8]) -> Pixels {
        let data = NSData::with_bytes(jpeg);
        Pixels(NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data).expect("a JPEG"))
    }

    pub fn size(&self) -> (isize, isize) {
        (self.0.pixelsWide(), self.0.pixelsHigh())
    }

    pub fn at(&self, x: isize, y: isize) -> [f64; 3] {
        let color = self.0.colorAtX_y(x, y).expect("a pixel");
        [
            color.redComponent() * 255.0,
            color.greenComponent() * 255.0,
            color.blueComponent() * 255.0,
        ]
    }
}

pub fn near(color: [f64; 3], wanted: [f64; 3]) -> bool {
    // Two colour spaces and a JPEG lie between them.
    color.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 60.0)
}

pub const RED: [f64; 3] = [220.0, 30.0, 30.0];

pub fn a_test_copy_is_apart(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let page = r#"<title>tasks</title><script>
        console.log("had " + localStorage.getItem("tasks") + " " + document.cookie);
        addEventListener("load", () => {
          let frames = 0;
          const frame = () => {
            if (++frames < 10) return requestAnimationFrame(frame);
            console.log(JSON.stringify({ state: document.visibilityState, width: innerWidth,
              height: innerHeight, dark: matchMedia("(prefers-color-scheme: dark)").matches }));
          };
          requestAnimationFrame(frame);
          setTimeout(() => { localStorage.setItem("tasks", "deleted"); nothing.here(); }, 50);
        });
        </script>"#;
    rig.put("p", &[], &[("index.html", page)]);
    let shown = rig.shown("p");
    // It writes there as well, once.
    let kept = r#"return localStorage.getItem("tasks")"#;
    assert!(app.until(|| app.js(&shown, kept) == json!("deleted")));
    app.js(&shown, r#"localStorage.setItem("tasks", "mine")"#);
    let stores = app.stores();

    for (run, scheme) in [(1, PageScheme::Dark), (2, PageScheme::Light)] {
        ask(&rig, run, 9, "p", Size(420, 800, scheme));
        let (report, _) = copies.report(app, run);
        assert!(report.loaded, "{report:?}");
        assert_eq!(report.title.as_deref(), Some("tasks"));
        let lines: Vec<&str> = report.console.iter().map(|line| &*line.text).collect();
        // Empty each time, also after an earlier copy of the same agent wrote something.
        assert_eq!(lines[0], "had null ", "{lines:?}");
        let looks = json!({"state": "visible", "width": 420, "height": 800,
            "dark": scheme == PageScheme::Dark});
        assert!(
            lines
                .iter()
                .any(|line| serde_json::from_str::<serde_json::Value>(line)
                    .is_ok_and(|line| line == looks)),
            "{lines:?}"
        );
        let error = report.console.iter().find(|line| line.level == "error");
        assert!(error.expect("the error").text.contains("nothing"));
    }
    assert_eq!(app.js(&shown, kept), json!("mine"));
    assert_eq!(app.stores(), stores, "a copy left a store");
    assert_eq!(app.views().len(), 2);
}

pub fn a_copys_picture_is_its_page(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let red = "<body style='margin:0;background:rgb(220,30,30)'>";
    let blue = "<body style='margin:0;background:rgb(30,30,220)'>";
    // Every pixel another colour, which a JPEG can't make small.
    let noise = r#"<body style="margin:0"><canvas width="1500" height="1500"></canvas><script>
        const at = document.querySelector("canvas").getContext("2d");
        const image = at.createImageData(1500, 1500);
        for (let from = 0; from < image.data.length; from += 65536) {
          crypto.getRandomValues(image.data.subarray(from, from + 65536));
        }
        for (let alpha = 3; alpha < image.data.length; alpha += 4) image.data[alpha] = 255;
        at.putImageData(image, 0, 0);</script>"#;
    rig.put("red", &[], &[("index.html", red)]);
    rig.put("blue", &[], &[("index.html", blue)]);
    rig.put("noise", &[], &[("index.html", noise)]);
    // What the user has open lies over the copy.
    rig.shown("blue");

    ask(&rig, 1, 9, "red", USUAL);
    let (report, jpeg) = copies.report(app, 1);
    let picture = Pixels::of(&jpeg);
    assert_eq!(picture.size(), (500, 400));
    assert_eq!(
        report.picture.map(|of| (of.width, of.height)),
        Some((500, 400))
    );
    for (x, y) in [(1, 1), (250, 200), (498, 398)] {
        assert!(
            near(picture.at(x, y), RED),
            "{x},{y}: {:?}",
            picture.at(x, y)
        );
    }

    // Larger than the window, which has 640 by 480.
    ask(&rig, 2, 9, "red", Size(2000, 1000, PageScheme::Light));
    let picture = Pixels::of(&copies.report(app, 2).1);
    assert_eq!(picture.size(), (1568, 784));
    for (x, y) in [(1, 1), (1566, 1), (1566, 782), (1, 782)] {
        assert!(
            near(picture.at(x, y), RED),
            "{x},{y}: {:?}",
            picture.at(x, y)
        );
    }

    ask(&rig, 3, 9, "noise", Size(1500, 1500, PageScheme::Light));
    let (_, jpeg) = copies.report(app, 3);
    assert!(jpeg.len() <= PAGE_PICTURE_MAX, "{}", jpeg.len());
    assert!(Pixels::of(&jpeg).size().0 >= 300);
}

/// The copy's view: the lowest of the window.
pub fn copy(app: &App) -> Retained<WKWebView> {
    let content = app.window.contentView().expect("a view");
    let lowest = content.subviews().firstObject().expect("a view");
    lowest.downcast().expect("a copy at the bottom")
}

pub fn a_copy_never_takes_the_keyboard(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let grabs = r#"<input autofocus><script>
        const grab = () => { focus(); document.querySelector("input").focus(); };
        grab(); setInterval(grab, 10); addEventListener("load", grab);
        alert("look"); open("https://example.com"); </script>"#;
    rig.put("p", &[], &[("index.html", grabs)]);
    app.as_key(|| {
        stand_in(app);
        ask(&rig, 1, 9, "p", USUAL);
        let (report, _) = copies.report(app, 1);
        assert!(report.loaded, "{report:?}");
        app.wait(Duration::from_millis(200));
        assert!(has_keyboard(app, &app.main_view()), "the copy took it");
        assert!(!has_keyboard(app, &copy(app)));
    });
    // The cover lies right over it, and is as large.
    let views = app.window.contentView().expect("a view").subviews();
    let cover: Retained<NSView> = views.objectAtIndex(1);
    assert!(cover.downcast_ref::<WKWebView>().is_none());
    assert_eq!(cover.frame(), copy(app).frame());
    assert!(cover.isOpaque() || !cover.isHidden());
    assert!(!app.is_in_front());
}

pub fn a_copy_ends(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        load: Duration::from_secs(3),
        picture: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = rig.copies(dir, times);
    let quiet = |app: &App| {
        let content = app.window.contentView().expect("a view");
        // The main view alone, with no cover left.
        app.until(|| app.views().is_empty() && content.subviews().len() == 1)
    };
    let before = app.window.contentView().expect("a view").subviews().len();
    assert_eq!(before, 1);

    rig.put("p", &[], &[("index.html", "<title>p</title>")]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    assert_eq!(app.views().len(), 1);
    // With its agent.
    rig.hosts.drives.agent_gone(&host(), 9);
    assert!(quiet(app), "the agent's copy stays");

    // With its approval, in the middle of a run.
    ask(&rig, 2, 9, "p", USUAL);
    assert!(app.until(|| app.views().len() == 1));
    rig.revoke("p");
    assert_eq!(
        copies.answer(app, 2).0,
        PageOutcome::Refused {
            why: PageRefusal::NotApproved
        }
    );
    assert!(quiet(app), "a revoked copy stays");

    // One that never ends its work is told of, and goes.
    let busy = "<script>onload = () => { console.log('on'); for (;;) {} }</script>";
    rig.put("busy", &[], &[("index.html", busy)]);
    ask(&rig, 3, 9, "busy", USUAL);
    let (report, _) = copies.report(app, 3);
    assert!(!report.loaded && report.problem.is_some(), "{report:?}");
    assert!(quiet(app), "a busy copy stays");
}

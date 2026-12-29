//! An agent's test copies in real WebKitGTK views: apart from the page the user has open, seen by
//! nobody, and drawn as they are for the picture.

use std::path::Path;
use std::time::Duration;

use combine_app::pages::drive::Times;
use combine_protocol::{PageOutcome, PageRefusal, PageScheme, PAGE_PICTURE_MAX};
use gtk::gdk_pixbuf::{prelude::*, Pixbuf, PixbufLoader};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::WebView;

use super::app::{needs, App, Rig};
use super::net::Net;
use super::pages::host::host;
use super::pages::runs::{ask, Size, USUAL};
use super::window::{stand_in, terminal};

/// A picture's colour at a point, in parts of 255.
pub struct Pixels(Pixbuf);

impl Pixels {
    pub fn of(jpeg: &[u8]) -> Pixels {
        let loader = PixbufLoader::with_type("jpeg").expect("a reader of JPEG");
        loader.write(jpeg).expect("a JPEG");
        loader.close().expect("a whole one");
        Pixels(loader.pixbuf().expect("a picture"))
    }

    pub fn size(&self) -> (i32, i32) {
        (self.0.width(), self.0.height())
    }

    pub fn at(&self, x: i32, y: i32) -> [f64; 3] {
        let at = y * self.0.rowstride() + x * self.0.n_channels();
        let at = usize::try_from(at).expect("a place");
        let bytes = self.0.read_pixel_bytes();
        [0, 1, 2].map(|part| f64::from(bytes[at + part]))
    }
}

pub fn near(color: [f64; 3], wanted: [f64; 3]) -> bool {
    color.iter().zip(wanted).all(|(a, b)| (a - b).abs() < 60.0)
}

pub const RED: [f64; 3] = [220.0, 30.0, 30.0];

/// The copy's view, which no window on the screen has.
#[track_caller]
pub fn copy(app: &App) -> WebView {
    app.hidden().expect("a copy")
}

/// How many copies have a folder for their data on the disk.
fn folders(dir: &Path) -> usize {
    let copies = (0..4).map(|slot| {
        needs(&dir.join(format!("copy-{slot}")))
            .pages
            .join("copies")
    });
    let there = copies.filter_map(|copies| std::fs::read_dir(copies).ok());
    there.map(Iterator::count).sum()
}

pub fn a_test_copy_is_apart(app: &App, _: &Net, dir: &Path) {
    let before = app.windows();
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let page = r#"<title>tasks</title><script>
        console.log("had " + localStorage.getItem("tasks") + " " + document.cookie);
        addEventListener("load", () => {
          let frames = 0;
          const frame = () => {
            if (++frames < 10) return requestAnimationFrame(frame);
            console.log(JSON.stringify({ state: document.visibilityState, width: innerWidth,
              height: innerHeight, mode: combine.theme.mode }));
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

    for (run, scheme) in [(1, PageScheme::Dark), (2, PageScheme::Light)] {
        ask(&rig, run, 9, "p", Size(420, 800, scheme));
        let (report, _) = copies.report(app, run);
        assert!(report.loaded, "{report:?}");
        assert_eq!(report.title.as_deref(), Some("tasks"));
        let lines: Vec<&str> = report.console.iter().map(|line| &*line.text).collect();
        // Empty each time, also after an earlier copy of the same agent wrote something.
        assert_eq!(lines[0], "had null ", "{lines:?}");
        let looks = json!({"state": "visible", "width": 420, "height": 800,
            "mode": if scheme == PageScheme::Dark { "dark" } else { "light" }});
        assert!(
            lines
                .iter()
                .any(|line| serde_json::from_str::<Value>(line).is_ok_and(|line| line == looks)),
            "{lines:?}"
        );
        let error = report.console.iter().find(|line| line.level == "error");
        assert!(error.expect("the error").text.contains("nothing"));
    }
    assert_eq!(app.js(&shown, kept), json!("mine"));
    assert_eq!(app.views().len(), 1);
    assert_eq!(app.windows(), before, "a window opened");
    // What it kept goes with it.
    assert!(
        app.until(|| folders(dir) == 1),
        "the first copy left its data"
    );
    rig.hosts.drives.agent_gone(&host(), 9);
    assert!(app.until(|| folders(dir) == 0), "a copy left its data");
}

pub fn a_copys_picture_is_its_page(app: &App, _: &Net, dir: &Path) {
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
    rig.shown("blue");
    // It is drawn although nobody could see Combine's window either.
    let window: gtk::Window = app.main.toplevel().and_downcast().expect("the window");
    window.iconify();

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
    window.deiconify();
    app.wait(Duration::from_millis(300));
}

pub fn a_copy_never_takes_the_keyboard(app: &App, _: &Net, dir: &Path) {
    let before = app.windows();
    let rig = Rig::new(app, dir);
    let copies = rig.copies(dir, Times::default());
    let grabs = r#"<input autofocus><script>
        const grab = () => { focus(); document.querySelector("input").focus(); };
        grab(); setInterval(grab, 10); addEventListener("load", grab);
        alert("look"); open("https://example.com"); </script>"#;
    rig.put("p", &[], &[("index.html", grabs)]);
    stand_in(app);
    ask(&rig, 1, 9, "p", USUAL);
    let (report, _) = copies.report(app, 1);
    assert!(report.loaded, "{report:?}");
    app.wait(Duration::from_millis(200));
    assert!(app.main.has_focus(), "the copy took it");
    assert!(!copy(app).has_focus());
    app.user(&["key", "x"]);
    app.wait(Duration::from_millis(200));
    assert_eq!(terminal(app), json!(["x"]));
    // It is in no window that can be seen.
    assert_eq!(app.windows(), before, "a window opened");
}

pub fn a_copy_ends(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let times = Times {
        load: Duration::from_secs(3),
        picture: Duration::from_secs(1),
        ..Times::default()
    };
    let copies = rig.copies(dir, times);
    let quiet = |app: &App| app.until(|| app.hidden().is_none());
    assert!(quiet(app), "one of another case stays");

    rig.put("p", &[], &[("index.html", "<title>p</title>")]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    assert!(app.hidden().is_some());
    // With its agent.
    rig.hosts.drives.agent_gone(&host(), 9);
    assert!(quiet(app), "the agent's copy stays");

    // With its approval, in the middle of a run.
    ask(&rig, 2, 9, "p", USUAL);
    assert!(app.until(|| app.hidden().is_some()));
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

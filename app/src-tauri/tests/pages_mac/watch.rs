//! Somebody watches an agent's test copy (#563): what they see is the page, and what is done in it.

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::thread;

use combine_app::pages::drive::watch::{Look, Looked, Over, StepKind, Test, TestState};
use combine_app::pages::drive::Times;
use combine_protocol::{PageAt, PageStep, PageTarget};

use super::app::{host, App, Rig};
use super::drives::{near, Pixels, RED};
use super::pages::runs::{ask, press, Runs, USUAL};

pub fn a_watched_test_is_seen_as_it_is(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let copies = &rig.copies(dir, Times::default());
    let drives = &rig.hosts.drives;
    let heard: Arc<Mutex<Vec<Test>>> = Arc::default();
    let hears = Arc::clone(&heard);
    drives.watched_by(move |tests| hears.lock().unwrap().extend(tests.tests));
    let page = r#"<body style="margin:0;background:white"><button style="position:absolute;left:100px;top:50px;width:80px;height:40px"
      onclick="document.body.style.background = 'rgb(220,30,30)'">Paint</button>
      <input style="position:absolute;top:200px" aria-label="Name">
      <input style="position:absolute;top:250px" type="password" aria-label="Secret">
      <input style="position:absolute;top:280px" aria-label="Elsewhere" onbeforeinput="event.preventDefault(); document.querySelector('[type=password]').value = event.data">
      <input style="position:absolute;top:340px" aria-label="Blinks" oninput="this.type = 'password'; this.type = 'text'">
      <input style="position:absolute;top:370px;left:250px" type="date" aria-label="Day">
      <input style="position:absolute;top:340px;left:250px" type="password" aria-label="Opens" oninput="this.type = 'text'">"#;
    rig.put("p", &[], &[("index.html", page)]);
    ask(&rig, 1, 9, "p", USUAL);
    copies.report(app, 1);
    let is_idle =
        || matches!(&drives.tests().tests[..], [test] if test.doing.state == TestState::Waiting);
    assert!(app.until(is_idle));
    let test = drives.tests().tests.remove(0);
    assert_eq!((test.width, test.height), (500, 400));

    // With the wait that the window makes before it looks again.
    let look = |seen: u32| {
        let (drives, id) = (drives.clone(), test.id);
        let looks = thread::spawn(move || {
            let look = drives.look_at(id, seen);
            if let Ok(Look { again, .. }) = look {
                thread::sleep(again);
            }
            look
        });
        assert!(app.until(|| looks.is_finished()));
        looks.join().unwrap().map(|look| look.what)
    };
    let pictured = |look: Result<Looked, Over>| match look {
        Ok(Looked::Picture(seen)) => seen,
        other => panic!("no picture: {other:?}"),
    };
    let (white, jpeg) = pictured(look(0));
    assert!(near(Pixels::of(&jpeg).at(400, 300), [255.0; 3]));
    // The page stays as it is.
    assert_eq!(look(white), Ok(Looked::Same));

    let runs = Runs {
        app,
        rig: &rig,
        copies,
    };
    let into = |name: &str, text: &str| PageStep::Type {
        text: text.to_owned(),
        at: Some(PageAt::Text {
            text: name.to_owned(),
        }),
        clear: false,
    };
    let choose = |name: &str, value: &str| PageStep::Choose {
        at: PageAt::Text {
            text: name.to_owned(),
        },
        value: value.to_owned(),
    };
    let steps = vec![
        press("Paint"),
        into("Name", "hello"),
        into("Secret", "hunter2"),
        into("Blinks", "hunter2"),
        choose("Opens", "hunter2"),
        choose("Day", "2027-01-01"),
        into("Elsewhere", "hunter2"),
    ];
    // The page deals with the last one itself, and the agent hears so.
    let report = runs.acted(2, PageTarget::Test, steps);
    assert_eq!((report.steps_done, report.ended), (Some(7), None));
    let (red, jpeg) = pictured(look(white));
    assert_ne!(red, white);
    assert!(near(Pixels::of(&jpeg).at(400, 300), RED));

    assert!(app.until(is_idle));
    let heard = std::mem::take(&mut *heard.lock().unwrap());
    let doing = || heard.iter().map(|test| &test.doing);
    let steps = || doing().filter_map(|doing| Some((doing, doing.step.as_ref()?)));
    let pressed = steps().find_map(|(doing, step)| {
        doing
            .clicked
            .filter(|_| (step.number, step.kind) == (1, StepKind::Click))
    });
    let pressed = pressed.expect("the click is told of");
    assert!((100.0..180.0).contains(&pressed.x) && (50.0..90.0).contains(&pressed.y));
    let typed = |number: u32| {
        let of = move |step: &&combine_app::pages::drive::watch::TestStep| step.number == number;
        steps().map(|(_, step)| step).filter(of)
    };
    assert!(typed(2).any(|step| step.text.as_deref() == Some("hello")));
    // A field for a password, those that are that for a part of the time only, and one whose text goes elsewhere.
    for step in [3, 4, 5, 7] {
        assert!(typed(step).count() > 0, "{step}");
        assert!(typed(step).all(|step| step.text.is_none()), "{step}");
    }
    assert!(typed(3).all(|step| step.characters == Some(7)));
    assert!(typed(6).any(|step| step.text.as_deref() == Some("2027-01-01")));

    drives.agent_gone(&host(), 9);
    assert_eq!(look(red), Err(Over));
    assert!(app.until(|| drives.tests().tests.is_empty()));
}

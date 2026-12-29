//! An agent's hidden page of a running app (#520): on this Mac, and of another host through the
//! app's own ports and a daemon. The user's tab, its data and its ports stay the user's.

use std::net::TcpListener;
use std::path::Path;
use std::time::{Duration, Instant};

use combine_app::pages::address::PageRef;
use combine_app::pages::apps::{AppsQueue, Ways};
use combine_app::pages::drive::{Drives, Times, COPIES_MAX};
use combine_protocol::{
    DrivePage, DrivenPage, HostId, PageEnd, PageOutcome, PageRefusal, PageReport, PageScheme,
    PageStep, PageTarget, PageTask,
};
use combined::testing::free_port;
use serde_json::json;

use super::app::{hidden_apps, host, App, Copies};
use super::apps::{self, url, Dev, Here};
use super::drives::copy;
use super::pages::runs::read_all;
use super::support::app_urls::check_out;
use super::through;

const CHECK: PageTask = PageTask::Check {
    width: 500,
    height: 400,
    scheme: PageScheme::Light,
};

fn go(target: PageTarget, paths: &[&str]) -> PageTask {
    let steps = paths.iter().map(|path| PageStep::Go {
        path: (*path).to_owned(),
    });
    let steps = steps.collect();
    PageTask::Act { target, steps }
}

/// Asks for a run of agent 9 at the app at `url`.
fn ask(drives: &Drives, of: &PageRef, url: &str, path: Option<&str>, run: u64, what: PageTask) {
    let ask = DrivePage {
        run,
        agent: 9,
        agent_name: "an agent".to_owned(),
        space: of.space.clone(),
        page: DrivenPage::App {
            url: url.to_owned(),
            ports: Vec::new(),
            path: path.map(str::to_owned),
        },
        what,
    };
    drives.ask(&of.host, 1, ask);
}

fn says(report: &PageReport, what: &str) -> bool {
    report
        .problem
        .as_ref()
        .is_some_and(|why| why.contains(what))
}

pub fn a_hidden_page_of_an_app(app: &App, dir: &Path) {
    let rig = apps::Rig::new(app, dir);
    let dev = Dev::start(0);
    rig.open(dev.port);
    let tab = rig.loaded();
    let mine = "document.cookie = 'who=me'; localStorage.mine = 'yes'; return document.cookie";
    assert_eq!(app.js(&tab, mine), json!("who=me"));
    let stores = app.stores();

    let drives = Drives::default();
    let queues = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
    let way = |queue: &AppsQueue| -> Box<dyn Ways> { Box::new(Here(queue.ways(), 1.into())) };
    let times = Times::default();
    let copies: Copies = hidden_apps(app, dir, &drives, queues, way, false, times);
    let page = rig.page(dev.port);
    let address = url(dev.port).url;
    let origin = address.trim_end_matches('/');
    let run = |run, path, what| ask(&drives, &page, &address, path, run, what);

    run(1, Some("/tasks?a=1"), CHECK);
    let (report, jpeg) = copies.report(app, 1);
    assert!(report.loaded && !jpeg.is_empty(), "{report:?}");
    assert_eq!(report.title.as_deref(), Some("dev"));
    assert_eq!(report.address, Some(format!("{origin}/tasks?a=1")));
    // Nothing of the user's is in it.
    let has = "return [document.cookie, localStorage.mine ?? null, localStorage.visits]";
    assert_eq!(app.js(&copy(app), has), json!(["", null, "1"]));
    // An app has nothing of what Combine gives the pages of panels.
    let given = "return [typeof window.combine, typeof webkit.messageHandlers.combinePage,
        getComputedStyle(document.documentElement).getPropertyValue('--combine-text')]";
    let none = json!(["undefined", "undefined", ""]);
    assert_eq!(app.js(&copy(app), given), none);
    assert_eq!(app.js(&tab, given), none);
    assert_eq!(app.views().len(), 2);

    // The app's own redirect is followed, and leaves the agent a cookie of its own.
    run(2, None, go(PageTarget::Test, &["/other", "/in"]));
    let (report, _) = copies.report(app, 2);
    assert_eq!(report.steps_done, Some(2), "{report:?}");
    assert_eq!(report.address, Some(format!("{origin}/signed-in")));
    let me = "return await (await fetch('/me')).text()";
    assert_eq!(app.js(&copy(app), me), json!("sid=1"));
    assert_eq!(app.js(&tab, me), json!("who=me"));

    // One that leads elsewhere isn't, and the page stays where it was.
    let away = format!("/away?{}", free_port());
    run(3, None, go(PageTarget::Test, &[&away]));
    let (report, _) = copies.report(app, 3);
    assert_eq!(report.steps_done, Some(0));
    assert!(says(&report, "another site"), "{report:?}");
    assert_eq!(report.ended, None);
    // Nor is a file one of its pages, and nobody waits for it.
    let began = Instant::now();
    run(9, None, go(PageTarget::Test, &["/file"]));
    let (report, _) = copies.report(app, 9);
    assert_eq!((report.steps_done, report.ended), (Some(0), None));
    assert!(says(&report, "no page"), "{report:?}");
    assert!(began.elapsed() < Duration::from_secs(10));
    run(10, None, go(PageTarget::Test, &["/tasks"]));
    let (report, _) = copies.report(app, 10);
    assert_eq!(report.steps_done, Some(1), "{report:?}");
    assert_eq!(report.address, Some(format!("{origin}/tasks")));

    // The user's own tab is no agent's.
    run(4, None, go(PageTarget::Shown, &["/other"]));
    let why = PageRefusal::NotSupported;
    assert_eq!(copies.answer(app, 4).0, PageOutcome::Refused { why });

    // From the start it is no page of the app at all.
    run(5, Some(&away), CHECK);
    let (report, _) = copies.report(app, 5);
    assert!(
        !report.loaded && says(&report, "another site"),
        "{report:?}"
    );
    assert!(app.until(|| app.views().len() == 1), "the page stays");

    run(6, None, CHECK);
    assert!(copies.report(app, 6).0.loaded);
    assert_eq!(app.stores(), stores, "a hidden page left a store");
    let still = "return [document.cookie, localStorage.mine, location.pathname]";
    assert_eq!(app.js(&tab, still), json!(["who=me", "yes", "/"]));

    // The app stops.
    dev.stop();
    run(7, None, go(PageTarget::Test, &["/other"]));
    let (report, _) = copies.report(app, 7);
    assert!(says(&report, "nothing answers"), "{report:?}");
    assert_eq!(report.ended, Some(PageEnd::PageGone));
    run(8, None, CHECK);
    let (report, _) = copies.report(app, 8);
    assert!(
        !report.loaded && says(&report, "nothing answers"),
        "{report:?}"
    );
    assert_eq!(page.host, host());
    assert!(!app.is_in_front());
    drives.stop();
}

pub fn a_hidden_page_through_the_forward(app: &App, dir: &Path) {
    let mut rig = through::Rig::new(app, dir, &["/"]);
    let dev = Dev::start(rig.program);
    let (page, address) = (rig.page(0), rig.urls[0].url.clone());
    let drives = rig.drives.clone();
    let check = |run| ask(&drives, &page, &address, None, run, CHECK);
    let loads = |rig: &through::Rig, run| {
        check(run);
        let (report, _) = rig.copies.report(app, run);
        assert!(report.loaded, "{report:?}");
        assert!(rig.listens());
    };
    assert!(!rig.listens(), "a port is open before any page");

    // Its ports are open while it is.
    loads(&rig, 1);
    drives.agent_gone(&page.host, 9);
    rig.closed("its agent left");

    // A page that breaks off is no page to go on with, and leaves no port open.
    loads(&rig, 11);
    let half = go(PageTarget::Test, &["/half"]);
    ask(&drives, &page, &address, None, 12, half);
    let (report, _) = rig.copies.report(app, 12);
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    assert_eq!(report.ended, Some(PageEnd::PageGone));
    rig.closed("its page broke off");

    // They are shared with the user's tab, whichever ends first.
    rig.open(0);
    drop(rig.loaded(0));
    loads(&rig, 2);
    rig.pages.drop_page(rig.page(0), 1);
    assert!(app.until(|| app.views().len() == 1), "the tab stays");
    app.wait(Duration::from_millis(300));
    assert!(rig.listens(), "the hidden page lost its port");
    drives.agent_gone(&page.host, 9);
    rig.closed("both ended");

    // The user wants the port for another host.
    loads(&rig, 3);
    let another = HostId("another".to_owned());
    drives.tab_opened(u64::MAX, &another, &rig.urls[0]);
    rig.closed("the port was given up");
    // The agent asks at once, before the tab tries again, and doesn't get it.
    check(13);
    let why = PageRefusal::UserHasPort;
    assert_eq!(rig.copies.answer(app, 13).0, PageOutcome::Refused { why });
    drop(TcpListener::bind(("127.0.0.1", rig.port)).expect("the port is free"));
    drives.tab_closed(u64::MAX);

    // Another program has the port.
    let taken = TcpListener::bind(("127.0.0.1", rig.port)).expect("the port");
    check(4);
    let (report, _) = rig.copies.report(app, 4);
    let port = rig.port.to_string();
    assert!(!report.loaded && says(&report, &port), "{report:?}");
    drop(taken);

    // Taken out of the settings while it is there, and asked for after.
    loads(&rig, 5);
    check_out(&rig.daemon, &[], &rig.ports);
    rig.closed("removed");
    // The daemon refuses an agent before the app is asked. Here it is asked all the same, and says
    // what the host says to its forward.
    check(6);
    let (report, _) = rig.copies.report(app, 6);
    let removed = says(&report, "settings don't have that app URL");
    assert!(!report.loaded && removed, "{report:?}");
    assert!(!rig.listens());
    check_out(&rig.daemon, &rig.urls, &rig.ports);
    rig.client.listed(1, true);

    // The host goes.
    loads(&rig, 7);
    rig.daemon.stop();
    rig.closed("its host is gone");
    rig.daemon.start();

    // The program is gone.
    dev.stop();
    app.wait(Duration::from_millis(200));
    let answer = |run| {
        check(run);
        rig.copies.report(app, run).0
    };
    let report = answer(8);
    assert!(
        !report.loaded && says(&report, "nothing answers"),
        "{report:?}"
    );
    rig.closed("nobody answers");
    drives.stop();
}

/// Its ports are the user's again soon after the agent's last step.
pub fn an_idle_hidden_page_frees_its_ports(app: &App, dir: &Path) {
    let times = Times {
        idle_with_ports: Duration::from_secs(2),
        ..Times::default()
    };
    let rig = through::Rig::with(app, dir, &["/"], times);
    let dev = Dev::start(rig.program);
    let (page, address) = (rig.page(0), rig.urls[0].url.clone());
    let run = |run, what| ask(&rig.drives, &page, &address, None, run, what);
    let done = |run| {
        let (report, _) = rig.copies.report(app, run);
        assert!(report.loaded && report.ended.is_none(), "{report:?}");
    };

    run(1, CHECK);
    done(1);
    // Each use starts the time again.
    app.wait(Duration::from_millis(1200));
    run(2, go(PageTarget::Test, &["/other"]));
    done(2);
    app.wait(Duration::from_millis(1200));
    assert!(rig.listens(), "it went too soon");
    rig.closed("nobody uses it");
    drop(TcpListener::bind(("127.0.0.1", rig.port)).expect("the user's program gets the port"));
    let target = PageTarget::Test;
    run(3, read_all(target));
    let why = PageRefusal::NoCopy;
    assert_eq!(rig.copies.answer(app, 3).0, PageOutcome::Refused { why });

    // The user's tab keeps the port when it goes.
    rig.open(0);
    drop(rig.loaded(0));
    run(4, CHECK);
    done(4);
    assert!(app.until(|| app.views().len() == 1), "the idle page stays");
    app.wait(Duration::from_millis(300));
    assert!(rig.listens(), "the tab lost its port");
    rig.pages.drop_page(rig.page(0), 1);
    rig.closed("the tab ended");
    dev.stop();
    rig.drives.stop();
}

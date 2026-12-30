//! App URLs in real WebKitGTK views (#555): what the page of a running program may and may not do,
//! and whose load is whose.

use std::cell::{Cell, RefCell};
use std::fs;
use std::net::Ipv6Addr;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use combine_app::forward::service::{Blocked as NoWay, FromHost, Way};
use combine_app::pages::address::PageRef;
use combine_app::pages::apps::{app_page, AppState, AppsQueue, Ways};
use combine_app::pages::console::Level;
use combine_app::pages::drive::{Drives, Times, COPIES_MAX};
use combine_app::pages::engine::{Go, TOO_SLOW};
use combine_app::pages::linux::Needs;
use combine_app::pages::service::PageState;
use combine_protocol::{AppUrl, ClientMessage, HostId, PageReport, PageTarget};
use combined::testing::free_port;
use gtk::gio;
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{
    NavigationPolicyDecision, NavigationPolicyDecisionExt, URIRequestExt, WebView, WebViewExt,
};

use super::app::{draws, engine, needs, App};
use super::cases::{pressed_by_the_user, DEVICES};
use super::ending::hold;
use super::net::Net;
use super::pages::apps::{url, Dev, Here};
use super::pages::host::host;
use super::pages::runs::Copies;
use super::pages::through::{self, ask, go, hidden_apps, says, CHECK};
use super::support::app_urls::Strangers;
use super::window::{stand_in, types_nowhere, MOMENT};

pub type Rig<'a> = super::pages::apps::Rig<'a, App>;

impl<'a> Rig<'a> {
    pub fn new(app: &'a App, dir: &Path) -> Rig<'a> {
        Rig::with(app, dir, needs(dir))
    }

    pub fn with(app: &'a App, dir: &Path, needs: Needs) -> Rig<'a> {
        Rig::start(app, dir, |queue| {
            Box::new(engine(app, needs, queue.engine()))
        })
    }

    #[track_caller]
    fn refused(&self, what: &str) {
        self.until(what, |state| {
            matches!(state, PageState::Console { line }
                if line.level == Level::Refused && line.text.contains(what))
        });
    }

    #[track_caller]
    fn link(&self, to: &str) {
        self.until(
            to,
            |state| matches!(state, PageState::Link { address } if address == to),
        );
    }
}

/// Runs `script` in the page without waiting: it may go elsewhere.
fn later(app: &App, view: &WebView, script: &str) {
    app.js(view, &format!("setTimeout(() => {{ {script} }}, 0)"));
}

fn nobody(state: &PageState) -> bool {
    let nobody = AppState::NobodyAnswers;
    matches!(state, PageState::App { app } if *app == nobody)
}

/// Nobody answers, then somebody does; hot reload; moving about; and the server gone again.
pub fn a_running_app_with_hot_reload(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let port = free_port();
    rig.open(port);
    rig.until("word that nobody answers", nobody);
    let dev = Dev::start(port);
    let view = rig.loaded();
    rig.shows(&view, "first");
    dev.change("second");
    rig.shows(&view, "second");
    // The page sees its own address, and nothing of Combine's.
    let origin = format!("http://localhost:{port}");
    assert_eq!(app.js(&view, "return location.origin"), json!(origin));
    let names = "return Object.getOwnPropertyNames(window).filter((n) => /tauri|^ipc$/i.test(n))";
    assert_eq!(app.js(&view, names), json!([]));
    let own = "return [typeof window.combine, typeof window.webkit?.messageHandlers?.combinePage]";
    assert_eq!(app.js(&view, own), json!(["undefined", "undefined"]));
    // Nothing that would show something of the system over the page, also at a secure address.
    let offers = "return [isSecureContext, 'share' in navigator, 'wakeLock' in navigator, \
        'PublicKeyCredential' in window, 'webkitSpeechRecognition' in window]";
    assert_eq!(
        app.js(&view, offers),
        json!([true, false, false, false, false])
    );
    // A script's own way through the page is told as well, and there is a way back.
    app.js(&view, "history.pushState(null, '', '/cart')");
    rig.at(&format!("{origin}/cart"));
    rig.service.go(rig.page(port), 1, Go::Back);
    rig.at(&format!("{origin}/"));
    later(app, &view, "location.href = '#part'");
    rig.at(&format!("{origin}/#part"));
    later(app, &view, "location.href = '/next'");
    rig.at(&format!("{origin}/next"));
    // The server goes while the page is open. The next load finds nobody, and is tried again there.
    dev.stop();
    app.wait(Duration::from_millis(50));
    later(app, &view, "location.href = '/later'");
    rig.until("word that nobody answers", nobody);
    assert!(app.until(|| !view.is_visible()), "an old page is shown");
    let dev = Dev::start(port);
    let view = rig.loaded();
    rig.at(&format!("{origin}/later"));
    // Its data is still there, and gone once it is cleared.
    assert_eq!(app.js(&view, "return localStorage.visits > 1"), json!(true));
    rig.service.clear(rig.page(port)).unwrap();
    rig.until("word that it was cleared", |state| {
        matches!(state, PageState::Cleared)
    });
    let view = rig.loaded();
    assert_eq!(app.js(&view, "return localStorage.visits"), json!("1"));
    // The answer breaks off.
    later(app, &view, "location.href = '/half'");
    rig.at(&format!("{origin}/half"));
    app.wait(Duration::from_secs(1));
    assert_eq!(app.js(&view, "return location.pathname"), json!("/half"));
    dev.stop();
}

/// Each of the three names is an app of its own, whose data outlives a restart; and where a page
/// is said to be, when it moves often and when it goes to an empty page.
pub fn an_apps_address_is_its_own(app: &App, _: &Net, dir: &Path) {
    let dev = Dev::start(0);
    let six = Dev::start_at(Ipv6Addr::LOCALHOST.into(), dev.port);
    let names = ["localhost", "127.0.0.1", "[::1]"];
    let urls = names
        .map(|name| AppUrl::parse("dev", &format!("http://{name}:{}/", dev.port), &[]).unwrap());
    let page = |url: &AppUrl| app_page(host(), "/space".to_owned(), &url.url);
    let has = "const kept = (await navigator.serviceWorker.getRegistrations()).length;
        const by = await (await fetch('/by-worker')).text();
        return [document.cookie, localStorage.who ?? null, kept, by === 'worker'];";
    let rig = Rig::new(app, dir);
    for (name, url) in names.iter().zip(&urls) {
        rig.open_at(page(url), url.clone());
        let view = rig.loaded();
        assert_eq!(
            app.js(&view, "return location.origin"),
            json!(format!("http://{name}:{}", dev.port))
        );
        assert_eq!(app.js(&view, has), json!(["", null, 0, false]), "{name}");
        let keep = format!(
            "document.cookie = 'who={name}; max-age=9999'; localStorage.who = '{name}';
             await navigator.serviceWorker.register('/worker.js');
             await navigator.serviceWorker.ready;
             if (!navigator.serviceWorker.controller) {{
               await new Promise((done) => {{ navigator.serviceWorker.oncontrollerchange = done; }});
             }}"
        );
        app.js(&view, &keep);
        assert_eq!(
            app.js(&view, has),
            json!([format!("who={name}"), name, 1, true])
        );
    }
    // What was written last may still be on its way to the disk.
    app.wait(Duration::from_secs(2));
    drop(rig);
    app.clear();
    let rig = Rig::new(app, dir);
    for (name, url) in names.iter().zip(&urls) {
        rig.open_at(page(url), url.clone());
        let view = rig.loaded();
        let there = app.js(&view, has);
        assert_eq!(there[1], json!(name));
        // The engine forgets the cookies and the service workers of an IPv6 address as it ends.
        if *name != "[::1]" {
            assert_eq!(there, json!([format!("who={name}"), name, 1, true]));
        }
    }

    rig.open(dev.port);
    rig.loaded();
    let origin = format!("http://localhost:{}", dev.port);
    let mut views = app.views().into_iter();
    let view = views.find(|view| app.js(view, "return location.origin") == json!(origin));
    let view = view.expect("the first");
    let steps = "for (let i = 0; i < 30; i++) history.replaceState(null, '', '/step/' + i)";
    app.js(&view, steps);
    let last = format!("http://localhost:{}/step/29", dev.port);
    rig.at(&last);
    later(app, &view, "location.href = 'about:blank'");
    let is_at = |address: &str| {
        app.until(|| !view.is_loading() && view.uri().is_some_and(|uri| uri == address))
    };
    assert!(is_at("about:blank"), "the page went nowhere");
    rig.at(&last);
    rig.service.go(rig.page(dev.port), 1, Go::Reload);
    assert!(is_at(&last), "no way back");
    app.wait(Duration::from_millis(200));
    for event in rig.events.try_iter() {
        if let PageState::App { app } = event.event {
            let said = matches!(&app, AppState::At { address, .. } if *address == last);
            assert!(said, "{app:?}");
        }
    }
    dev.stop();
    six.stop();
}

/// Ways out of the origin are offered or refused, and never followed: the other program hears
/// nothing, no document of another place comes, and the app is still there with all it had. What it
/// loads in itself goes on.
pub fn an_app_stays_at_its_origin(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let (dev, second) = (Dev::start(0), Dev::start(0));
    rig.open(dev.port);
    let view = rig.loaded();
    rig.shows(&view, "first");
    let origin = format!("http://localhost:{}", dev.port);
    let other = format!("http://localhost:{}", second.port);
    let away = format!("/away?{}", second.port);
    let out = format!("http://127.0.0.1:{}/out", second.port);
    app.js(&view, "window.state = 'mine'");
    // `blob:` and `data:` would say that they ran.
    let evil = format!(
        "<title>evil</title><script>fetch('{other}/ran').catch(() => 0); document.title = 'ran'</script>"
    );
    app.js(
        &view,
        &format!(
            "window.evil = {evil:?};
             window.add = (tag, more) => Object.assign(document.body.appendChild(document.createElement(tag)), more);
             window.blob = URL.createObjectURL(new Blob([evil], {{ type: 'text/html' }}));"
        ),
    );
    let titles = Rc::<RefCell<Vec<String>>>::default();
    let noted = Rc::clone(&titles);
    view.connect_title_notify(move |view| {
        noted
            .borrow_mut()
            .push(view.title().unwrap_or_default().to_string());
    });
    second.take_heard();
    let before = second.connections();

    let click = |more: &str| format!("add('a', {{ {more}, textContent: 'x' }}).click()");
    let links = [
        (format!("location.href = '{other}/a'"), format!("{other}/a")),
        (
            format!("location.replace('{other}/b')"),
            format!("{other}/b"),
        ),
        (click(&format!("href: '{other}/c'")), format!("{other}/c")),
        (
            format!("add('form', {{ action: '{other}/d', method: 'post' }}).submit()"),
            format!("{other}/d"),
        ),
        (format!("location.href = '{away}'"), out.clone()),
        (format!("location.href = '/to?{away}'"), out.clone()),
        (
            format!("add('meta', {{ httpEquiv: 'refresh', content: '0;url={other}/e' }})"),
            format!("{other}/e"),
        ),
        (
            format!("add('iframe', {{ srcdoc: `<script>top.location = '{other}/f'<\\/script>` }})"),
            format!("{other}/f"),
        ),
        // The same computer by another name is another origin too, and so is another scheme.
        (
            format!("location.href = 'http://127.0.0.1:{}/'", dev.port),
            format!("http://127.0.0.1:{}/", dev.port),
        ),
        (
            format!("location.href = 'https://localhost:{}/'", dev.port),
            format!("https://localhost:{}/", dev.port),
        ),
        (format!("window.open('{other}/g')"), format!("{other}/g")),
        (
            click(&format!("href: '{other}/h', target: '_blank'")),
            format!("{other}/h"),
        ),
    ];
    for (script, to) in &links {
        // No more than ten a second are told.
        app.wait(Duration::from_millis(110));
        later(app, &view, script);
        rig.link(to);
        assert_eq!(app.js(&view, "return state"), json!("mine"), "{script}");
    }
    let refusals = [
        ("location.href = blob", "blob:"),
        (
            "location.href = 'data:text/html,' + encodeURIComponent(evil)",
            "data:",
        ),
        ("location.href = 'combine-page://check/'", "combine-page:"),
        ("window.open('about:blank')", "open a window"),
        ("window.open(blob)", "open a window"),
        ("location.href = '/file'", "download"),
        ("location.href = '/data.bin'", "download"),
        ("add('iframe', { src: '/file' })", "download"),
        ("alert('hello')", "alert"),
    ];
    for (script, line) in refusals {
        later(app, &view, script);
        rig.refused(line);
        assert_eq!(app.js(&view, "return state"), json!("mine"), "{script}");
    }
    // The engine itself refuses this one.
    later(app, &view, "location.href = 'file:///etc/hosts'");
    app.wait(MOMENT);
    let still = "return [state, location.href, document.querySelector('#text').textContent]";
    assert_eq!(
        app.js(&view, still),
        json!(["mine", format!("{origin}/"), "first"])
    );
    assert_eq!(second.take_heard(), Vec::<String>::new());
    assert_eq!(second.connections(), before, "something connected");
    assert_eq!(*titles.borrow(), Vec::<String>::new(), "another document");
    for event in rig.events.try_iter() {
        if let PageState::App { app } = event.event {
            panic!("it moved: {app:?}");
        }
    }

    // In itself it loads what it likes.
    let inside = format!(
        "const frame = (src) => new Promise((done) => add('iframe', {{ src, onload: () => done('there') }}));
         const image = new Promise((done) => add('img', {{ src: '{other}/i', onerror: () => done('asked') }}));
         const said = [await frame('{other}/frame'), await frame(blob), await image,
           await fetch('{other}/fetched', {{ mode: 'no-cors' }}).then(() => 'answered')];
         return said"
    );
    assert_eq!(
        app.js(&view, &inside),
        json!(["there", "there", "asked", "answered"])
    );
    let heard = || second.take_heard();
    let mut all = Vec::new();
    let came = app.until(|| {
        all.extend(heard());
        ["/frame", "/ran", "/i", "/fetched"]
            .iter()
            .all(|path| all.iter().any(|one| one == path))
    });
    assert!(came, "{all:?}");

    // A new window of its own takes the page's place.
    app.js(&view, "window.open('/own')");
    rig.at(&format!("{origin}/own"));
    rig.shows(&view, "first");
    // An empty page may come, and there is a way back.
    rig.events.try_iter().for_each(drop);
    later(app, &view, "location.href = 'about:blank'");
    assert!(app.until(|| view.uri().is_some_and(|uri| uri == "about:blank") && !view.is_loading()));
    // Combine has heard of it too.
    rig.at(&format!("{origin}/own"));
    rig.service.go(rig.page(dev.port), 1, Go::Reload);
    rig.shows(&view, "first");
    // Two apps on two ports share a host name, and no cookies: each has a store of its own.
    app.js(&view, "document.cookie = 'mine=1'");
    rig.open(second.port);
    let theirs = rig.loaded();
    assert_eq!(app.js(&theirs, "return document.cookie"), json!(""));
    assert_eq!(app.main_asked.get(), 0);
    dev.stop();
    second.stop();
}

/// What isn't about sites is refused to an app as to any page: dialogs, files, devices, windows.
pub fn an_app_is_refused_the_same(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let dev = Dev::start(0);
    rig.open(dev.port);
    let page = rig.loaded();
    rig.shows(&page, "first");
    let before = app.windows();
    let run = |body: &str| app.js(&page, body);
    run("window.wait = (ms) => new Promise((done) => setTimeout(done, ms));
         window.tried = async (ask) => { try { return await ask(); } catch (e) { return `no: ${e}`; } };
         window.add = (tag, more) => Object.assign(document.body.appendChild(document.createElement(tag)), more);");
    let said = run("return [alert('a'), confirm('b'), prompt('c', 'd')].map((x) => x ?? null);");
    assert_eq!(said, json!([null, false, null]));
    for dialog in ["alert", "confirm", "prompt"] {
        rig.refused(dialog);
    }
    run("add('a', { href: '/x', download: 'x' }).click();");
    rig.refused("download");
    run("add('a', { href: URL.createObjectURL(new Blob(['x'])), download: 'x' }).click();");
    rig.refused("");
    run("window.print();");
    rig.refused("print");
    let notified = run("return await Notification.requestPermission();");
    assert_eq!(notified, json!("denied"));
    rig.refused("notifications");
    let devices = run(DEVICES);
    for (device, said) in devices.as_object().expect("an object") {
        let said = said.as_str().unwrap_or_default();
        assert!(said.starts_with("no"), "{device}: {said}");
    }
    rig.refused("location");
    assert!(page.drag_dest_get_target_list().is_none(), "it takes files");
    let link = || rig.until("a link", |state| matches!(state, PageState::Link { .. }));
    pressed_by_the_user(app, &page, &|what| rig.refused(what), &link);
    assert_eq!(app.windows(), before, "a window opened");
    assert_eq!(run("return location.pathname"), json!("/"));
    assert_eq!(app.main_asked.get(), 0);
    dev.stop();
}

/// Without a filter that is in force no app opens, and its program isn't asked for anything.
pub fn no_filter_no_app(app: &App, _: &Net, dir: &Path) {
    let dev = Dev::start(0);
    let good = || needs(dir);
    let opens = |needs: Needs, why: &str| {
        let rig = Rig::with(app, dir, needs);
        rig.open(dev.port);
        rig.until(why, |state| {
            matches!(state, PageState::App { app: AppState::Failed { text } } if text.contains(why))
        });
        assert!(app.until(|| app.views().is_empty()), "a view is there");
        app.wait(MOMENT);
        assert_eq!((dev.connections(), dev.take_heard()), (0, vec![]), "{why}");
    };
    let odd = Needs {
        app_rule_list: |_| Some("[{}]".to_owned()),
        ..good()
    };
    opens(odd, "weren't taken");
    let without = Needs {
        app_rule_list: |_| None,
        ..good()
    };
    opens(without, "not in force");
    let empty = Needs {
        app_rule_list: |_| {
            let never =
                json!([{ "trigger": { "url-filter": "^never:" }, "action": { "type": "block" } }]);
            Some(never.to_string())
        },
        ..good()
    };
    opens(empty, "not in force");
    let blocked = dir.join("a file");
    fs::write(&blocked, "").expect("a file");
    opens(
        Needs {
            rules: blocked.join("rules"),
            ..good()
        },
        "can't be kept",
    );
    let held = hold("WebKitWebProcess", 18);
    let slow = Needs {
        start_time: Duration::from_secs(3),
        ..good()
    };
    opens(slow, TOO_SLOW);
    drop(held);

    // The same for an agent's hidden page.
    let drives = Drives::default();
    let without = |dir: &Path, reports| -> Box<dyn combine_app::pages::engine::AppEngine> {
        let needs = Needs {
            app_rule_list: |_| None,
            ..needs(dir)
        };
        Box::new(engine(app, needs, reports))
    };
    let copies = hidden(&without, dir, &drives);
    let page = app_page(host(), "/space".to_owned(), &url(dev.port).url);
    ask(&drives, &page, &url(dev.port).url, None, 1, CHECK);
    let (report, _) = copies.report(app, 1);
    assert!(
        !report.loaded && says(&report, "not in force"),
        "{report:?}"
    );
    assert_eq!((dev.connections(), dev.take_heard()), (0, vec![]));
    drives.stop();

    // An engine without the switch for what a pressed link connects to shows the app all the same.
    let other_engine = Needs {
        app_features_off: vec!["NoSuchFeature"],
        ..good()
    };
    let rig = Rig::with(app, dir, other_engine);
    rig.open(dev.port);
    rig.shows(&rig.loaded(), "first");
    drop(rig);
    let rig = Rig::new(app, dir);
    rig.open(dev.port);
    rig.loaded();
    dev.stop();
}

/// Hidden pages of the programs on this computer.
fn hidden(engine: &super::pages::through::Draws<'_>, dir: &Path, drives: &Drives) -> Copies {
    let queues = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
    let way = |queue: &AppsQueue| -> Box<dyn Ways> { Box::new(Here(queue.ways(), 1.into())) };
    hidden_apps(engine, dir, drives, queues, way, false, Times::default())
}

/// A certificate this computer doesn't trust is said to be one.
pub fn a_self_signed_app_says_so(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let port = super::pages::net::self_signed(dir);
    let app_url = AppUrl::parse("tls", &format!("https://localhost:{port}/"), &[]).unwrap();
    let page = app_page(host(), "/space".to_owned(), &app_url.url);
    rig.open_at(page, app_url);
    rig.until("word on the certificate", |state| {
        let certificate = AppState::Certificate;
        matches!(state, PageState::App { app } if *app == certificate)
    });
}

/// Does `script` in the page as the engine asks whether an agent's step may go on, once.
fn as_it_is_asked(view: &WebView, script: String) -> Rc<Cell<bool>> {
    let done = Rc::<Cell<bool>>::default();
    let told = Rc::clone(&done);
    view.connect_decide_policy(move |view, decision, _| {
        let action = decision
            .downcast_ref::<NavigationPolicyDecision>()
            .and_then(NavigationPolicyDecisionExt::navigation_action);
        let request = action.and_then(|action| action.request());
        let headers = request.and_then(|request| request.http_headers());
        let is_step = headers.is_some_and(|all| all.one("X-Combine-Step").is_some());
        if is_step && !told.replace(true) {
            view.evaluate_javascript(&script, None, None, gio::Cancellable::NONE, |_| {});
        }
        false
    });
    done
}

struct Steps<'a> {
    app: &'a App,
    copies: Copies,
    drives: Drives,
    page: PageRef,
    url: String,
    last: Cell<u64>,
}

impl Steps<'_> {
    fn origin(&self) -> &str {
        self.url.trim_end_matches('/')
    }

    /// An agent goes to `path`. Gives what it is told, and what was heard of it.
    #[track_caller]
    fn go(&self, path: &str, meanwhile: impl FnOnce()) -> PageReport {
        let run = self.last.get() + 1;
        self.last.set(run);
        ask(
            &self.drives,
            &self.page,
            &self.url,
            None,
            run,
            go(PageTarget::Test, &[path]),
        );
        meanwhile();
        self.copies.report(self.app, run).0
    }

    #[track_caller]
    fn is_there(&self, report: &PageReport, path: &str) {
        assert_eq!(report.steps_done, Some(1), "{report:?}");
        assert_eq!(report.address, Some(format!("{}{path}", self.origin())));
        let whole = "return [document.readyState, location.href]";
        let href = report.address.clone();
        assert_eq!(self.app.js(&self.view(), whole), json!(["complete", href]));
    }

    #[track_caller]
    fn isnt_there(&self, report: &PageReport, path: &str) {
        assert_eq!(report.steps_done, Some(0), "{report:?}");
        assert!(says(report, "it didn't go there"), "{report:?}");
        assert_eq!(report.ended, None);
        let at = format!("{}{path}", self.origin());
        let href = || self.app.js(&self.view(), "return location.href");
        assert!(self.app.until(|| href() == json!(at)), "{}", href());
    }

    fn view(&self) -> WebView {
        self.app.hidden().expect("a hidden page")
    }
}

/// The numbers of the agent's steps in what a program heard at `path`.
fn numbers(heard: &[String], path: &str) -> Vec<Option<u32>> {
    let of = heard.iter().filter_map(|line| {
        let mut parts = line.split(' ');
        (parts.next() == Some(path)).then(|| parts.next().map(|one| one.parse().expect("a number")))
    });
    of.collect()
}

/// An agent's step is done once its own load is, whatever the page loads at the same time.
pub fn go_answers_for_its_own_load(app: &App, _: &Net, dir: &Path) {
    let (dev, second) = (Dev::start(0), Dev::start(0));
    let drives = Drives::default();
    let copies = hidden(&draws(app), dir, &drives);
    let url = url(dev.port).url;
    let page = app_page(host(), "/space".to_owned(), &url);
    let steps = Steps {
        app,
        copies,
        drives,
        page,
        url,
        last: Cell::new(1),
    };
    ask(&steps.drives, &steps.page, &steps.url, None, 1, CHECK);
    let (report, _) = steps.copies.report(app, 1);
    assert!(report.loaded, "{report:?}");
    // The first page is no step's.
    assert_eq!(numbers(&dev.take_heard(), "/"), [None]);

    // A page that takes its time. It is done when all of it is there.
    let report = steps.go("/slow/first", || {});
    steps.is_there(&report, "/slow/first");
    let report = steps.go("/with-slow", || {});
    steps.is_there(&report, "/with-slow");
    let heard = dev.take_heard();
    let first = numbers(&heard, "/slow/first");
    let [Some(first)] = first[..] else {
        panic!("{heard:?}");
    };
    // The page's own requests have no number, and the next step has the next.
    assert_eq!(numbers(&heard, "/with-slow"), [Some(first.wrapping_add(1))]);
    assert_eq!(numbers(&heard, "/slow/image"), [None]);

    // The page was on its way to the same address, or another.
    for path in ["/slow/same", "/slow/ours"] {
        later(app, &steps.view(), "location.href = '/slow/same'");
        assert!(app.until(|| dev.heard("/slow/same")));
        dev.take_heard();
        let report = steps.go(path, || {});
        steps.is_there(&report, path);
        let heard = dev.take_heard();
        assert!(matches!(numbers(&heard, path)[..], [Some(_)]), "{heard:?}");
    }

    // The page goes there itself while the step is under way: that load is the page's.
    for (path, to) in [("/slow/a", "/slow/a"), ("/slow/b", "/c")] {
        let view = steps.view();
        let report = steps.go(path, || {
            assert!(app.until(|| dev.heard(path)));
            later(app, &view, &format!("location.href = '{to}'"));
        });
        steps.isnt_there(&report, to);
    }
    // And before it has begun. Which of the two loads is the later one is up to the engine, and that
    // one stays.
    let done = as_it_is_asked(&steps.view(), "location.href = '/d'".to_owned());
    let report = steps.go("/d", || {});
    assert!(done.get());
    let heard = dev.take_heard();
    match numbers(&heard, "/d").last() {
        Some(None) => steps.isnt_there(&report, "/d"),
        Some(Some(_)) => steps.is_there(&report, "/d"),
        None => panic!("{heard:?} {report:?}"),
    }
    // The page only goes to a part of itself, and the engine drops the step's load.
    let done = as_it_is_asked(&steps.view(), "location.href = '#own'".to_owned());
    let report = steps.go("/e", || {});
    assert!(done.get());
    if numbers(&dev.take_heard(), "/e").is_empty() {
        steps.isnt_there(&report, "/d#own");
    } else {
        steps.is_there(&report, "/e");
    }

    // Redirects, and a script that sends it on.
    for (path, to) in [("/to?/f", "/f"), ("/to?/to?/g", "/g"), ("/on?/h", "/h")] {
        let report = steps.go(path, || {});
        steps.is_there(&report, to);
    }
    // To another site the number never goes, since nothing goes there.
    second.take_heard();
    let before = second.connections();
    let away = format!("/away?{}", second.port);
    let sent_on = format!("/on?{away}");
    for path in [&away, &format!("/to?{away}")] {
        let report = steps.go(path, || {});
        steps.isnt_there(&report, "/h");
    }
    let report = steps.go(&sent_on, || {});
    steps.is_there(&report, &sent_on);
    assert_eq!(
        (second.connections(), second.take_heard()),
        (before, vec![])
    );

    // A part of the document that is there is reached without a load, and once more with one.
    let report = steps.go("/i", || {});
    steps.is_there(&report, "/i");
    dev.take_heard();
    let report = steps.go("/i#part", || {});
    steps.is_there(&report, "/i#part");
    assert_eq!(dev.take_heard(), Vec::<String>::new());
    let report = steps.go("/i#part", || {});
    steps.is_there(&report, "/i#part");

    // The page takes the address without going there.
    let view = steps.view();
    dev.take_heard();
    let report = steps.go("/slow/j", || {
        assert!(app.until(|| dev.heard("/slow/j")));
        later(
            app,
            &view,
            "window.old = 1; history.pushState(null, '', '/slow/j')",
        );
    });
    steps.is_there(&report, "/slow/j");
    assert_eq!(
        app.js(&steps.view(), "return window.old ?? null"),
        Value::Null
    );

    // Back and Reload ask with the number of a step before, which isn't this one's.
    let view = steps.view();
    view.reload();
    assert!(app.until(|| dev
        .take_heard()
        .iter()
        .any(|line| line.starts_with("/slow/j"))));
    let report = steps.go("/k", || {});
    steps.is_there(&report, "/k");

    // A file is no page, and an answer that breaks off is none to go on with.
    let report = steps.go("/file", || {});
    steps.isnt_there(&report, "/k");
    let report = steps.go("/half", || {});
    assert_eq!(report.steps_done, Some(0), "{report:?}");
    assert!(says(&report, "couldn't be loaded"), "{report:?}");
    steps.drives.stop();
    dev.stop();
    second.stop();
}

/// The numbers of the folders that pages keep their data in.
fn stores(dir: &Path) -> Vec<String> {
    let all = fs::read_dir(dir.join("pages").join("stores")).expect("the stores");
    let mut names: Vec<String> = all
        .flatten()
        .map(|one| one.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

pub fn a_hidden_page_of_an_app(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    through::a_hidden_page_of_an_app(&rig, &draws(app), dir, || stores(dir));
}

pub fn a_hidden_page_through_the_forward(app: &App, _: &Net, dir: &Path) {
    through::a_hidden_page_through_the_forward(app, &draws(app), dir);
}

pub fn an_idle_hidden_page_frees_its_ports(app: &App, _: &Net, dir: &Path) {
    through::an_idle_hidden_page_frees_its_ports(app, &draws(app), dir);
}

pub fn two_apps_on_one_port(app: &App, _: &Net, dir: &Path) {
    through::two_apps_on_one_port(app, &draws(app), dir);
}

pub fn an_app_of_another_host(app: &App, _: &Net, dir: &Path) {
    let typed_in = |rig: &through::Rig<'_, App>, view: &WebView| {
        stand_in(app);
        app.press(view, 200, 150);
        rig.until(0, "press", |state| *state == PageState::Pressed);
        assert!(view.has_focus(), "the page isn't typed in");
    };
    let nowhere = |why: &str| types_nowhere(app, why);
    let kill = |view: &WebView| view.terminate_web_process();
    through::another_host(app, &draws(app), dir, &typed_in, &kill, &nowhere);
}

/// A tab of another host at the port of `rig`'s app, which asks for it once. None when it gets it.
fn another_asks(rig: &through::Rig<'_, App>) -> Option<NoWay> {
    let another = HostId("another".to_owned());
    let way = rig
        .client
        .ways
        .open(another.clone(), "/s".to_owned(), rig.urls[0].clone());
    rig.client
        .reports
        .send(&another, 1, FromHost::Started(Strangers::ASKED));
    let mut told = None;
    let came = rig.app.until(|| {
        while let Ok((of, what)) = rig.said.try_recv() {
            if of == way && what != Way::Waiting {
                told = Some(what);
                return true;
            }
        }
        false
    });
    assert!(came, "nothing is said of the port");
    match told {
        Some(Way::Open) => {
            // It is that host's now: whatever is left of the others would reach it.
            rig.app.wait(Duration::from_secs(1));
            assert_eq!(connected(rig), 0, "something of the old page is there");
            rig.client.ways.close(way);
            rig.client.ways.left(way);
            None
        }
        Some(Way::Blocked(why)) => {
            rig.client.ways.close(way);
            rig.client.ways.left(way);
            Some(why)
        }
        other => panic!("{other:?}"),
    }
}

/// How many connections the other host was asked for.
fn connected(rig: &through::Rig<'_, App>) -> usize {
    let told = rig.client.strangers.told();
    let opens = |one: &&ClientMessage| matches!(one, ClientMessage::OpenStream(_));
    told.iter().filter(opens).count()
}

/// The port goes to another host once nothing is left of any page that used it, and then no request
/// of theirs gets there. When that is never known it stays, which is said, and is the same host's
/// to open again.
pub fn a_port_goes_to_another_host(app: &App, _: &Net, dir: &Path) {
    let rig = through::Rig::new(app, &draws(app), dir, &["/", "/admin"]);
    let dev = Dev::start(rig.program);
    let another = HostId("another".to_owned());
    rig.client.reports.send(&another, 1, FromHost::Connected);
    let (port, host) = (rig.port, rig.daemon.host_id.clone());
    let held = |stays| {
        let host = host.clone();
        Some(NoWay::OtherHost { port, host, stays })
    };
    // Each asks for something all the time, beside its WebSocket.
    let busy = "setInterval(() => fetch('/slow/more').catch(() => 0), 20)";
    let opened = |at: usize| {
        rig.open(at);
        let view = rig.loaded(at);
        app.js(&view, busy);
        view
    };
    let gone = |why: &str| {
        let end = Instant::now() + Duration::from_secs(20);
        while let Some(told) = another_asks(&rig) {
            assert_eq!(Some(told), held(false), "{why}");
            assert!(Instant::now() < end, "{why}: the port stays");
            app.wait(Duration::from_millis(50));
        }
        assert!(app.views().is_empty(), "{why}");
    };

    // Two tabs, and an agent's hidden page.
    drop(opened(0));
    drop(opened(1));
    let page = rig.page(0);
    ask(&rig.drives, &page, &rig.urls[0].url, None, 1, CHECK);
    assert!(rig.copies.report(app, 1).0.loaded);
    app.js(&app.hidden().expect("a hidden page"), busy);
    assert_eq!(another_asks(&rig), held(false));
    for at in [1, 0] {
        rig.pages.drop_page(rig.page(at), 1);
        app.wait(Duration::from_millis(1500));
        assert_eq!(another_asks(&rig), held(false), "a page is still there");
    }
    rig.drives.agent_gone(&page.host, 9);
    gone("all of them ended");

    // One whose process was started again.
    let view = opened(0);
    view.terminate_web_process();
    drop(view);
    rig.until(0, "crash", |state| *state == PageState::Crashed);
    rig.pages.go(rig.page(0), 1, Go::Reload);
    let view = rig.loaded(0);
    app.js(&view, busy);
    drop(view);
    rig.pages.drop_page(rig.page(0), 1);
    gone("it had crashed");

    // One that isn't known to be gone, since something still holds its view.
    let left = opened(0);
    rig.pages.drop_page(rig.page(0), 1);
    app.wait(Duration::from_secs(6));
    assert_eq!(another_asks(&rig), held(true));
    drop(opened(0));
    assert_eq!(another_asks(&rig), held(false), "it is open again");
    // More of them than the host has ways for one app: each way ended with its tab.
    let mut all = vec![left];
    for _ in 0..40 {
        rig.pages.drop_page(rig.page(0), 1);
        rig.open(0);
        all.push(rig.loaded(0));
    }
    rig.pages.drop_page(rig.page(0), 1);
    app.wait(Duration::from_secs(6));
    assert_eq!(another_asks(&rig), held(true));
    drop(all);
    rig.closed("nothing holds them");
    assert_eq!(another_asks(&rig), None);
    dev.stop();
}

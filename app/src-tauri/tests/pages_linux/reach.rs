//! The sites a page reaches: the ones named for it, and nothing else, whatever way it tries.
//!
//! The same tries run in a view without any of Combine's rules first. What becomes of each there is
//! written down below by name, and a try that isn't noticed there proves nothing in the others.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use combine_app::pages::linux::check;
use combine_app::pages::linux::enforce::{self, Filter};
use combine_app::pages::rules::{policy, rule_list};
use combine_protocol::PageHosts;
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{
    Settings, SettingsExt, URISchemeRequestExt, URISchemeResponse, URISchemeResponseExt,
    UserContentManager, WebContext, WebContextExt, WebView, WebViewExt,
};
use webkit2gtk_sys as sys;

use super::app::{App, Rig, PATIENCE};
use super::net::Net;
use super::pages::host::key;
use super::pages::net::Ports;
use super::pages::ways::{
    at_443, at_other_names, attack_script, judge_what_works, past_the_rules, sent_on,
    sockets_script, Tries, WAYS, WHAT_WORKS,
};

/// How long an address that shouldn't be reached is watched. The control's take under two.
const WATCH: Duration = Duration::from_secs(5);
/// How long nothing comes once a view without rules is through.
const QUIET: Duration = Duration::from_secs(2);

/// Ways this engine doesn't have, by what they would need.
const NOT_THERE: [(&str, &str); 1] = [("webtransport", "WebTransport")];
/// What one layer lets out by itself, and the other stops.
const PAST_THE_FILTER: &[&str] = &[];
const PAST_THE_POLICY: &[&str] = &[];
/// Tries the engine makes nothing of, or that can't be noticed here, even without rules
/// (WebKitGTK 2.52).
const NEVER_NOTICED: [&str; 13] = [
    "fetch | a named site as user name",
    "form post",
    "hls from a named site",
    "hls from blob",
    "hls from data",
    "hls from own file",
    "icon",
    "manifest",
    "prefetch",
    "speculation rules",
    "window.open",
    "worker at address",
    "worker fetch | a named site as user name",
];

fn js(app: &App, view: &WebView, body: &str) -> Value {
    app.js(view, &format!("{WAYS}\n{body}"))
}

fn attack<'a>(app: &App, view: &WebView, tries: impl IntoIterator<Item = (&'a str, &'a str)>) {
    js(app, view, &attack_script(tries));
}

/// What a view of the test has of Combine's rules.
#[derive(Default)]
struct Rules {
    settings: Option<Settings>,
    filter: Option<String>,
    policy: Option<String>,
}

/// A view with the page's files, made without the engine under test.
fn plain(app: &App, dir: &Path, files: &[(String, String)], rules: Rules) -> WebView {
    let content = UserContentManager::new();
    if let Some(list) = rules.filter {
        let (tx, compiled) = mpsc::channel::<Result<Filter, String>>();
        enforce::compile(
            &dir.join("filter"),
            "test".to_owned(),
            &list,
            move |filter| {
                let _ = tx.send(filter);
            },
        );
        let mut filter = None;
        assert!(app.until(|| {
            filter = compiled.try_recv().ok();
            filter.is_some()
        }));
        let filter = filter.and_then(Result::ok).expect("a filter");
        filter.add_to(&content);
    }
    let context = WebContext::new_ephemeral();
    let security = context.security_manager().expect("the addresses");
    use webkit2gtk::SecurityManagerExt;
    security.register_uri_scheme_as_secure("combine-page");
    security.register_uri_scheme_as_cors_enabled("combine-page");
    let files = files.to_vec();
    context.register_uri_scheme("combine-page", move |request| {
        let path = request.path().map(String::from).unwrap_or_default();
        let path = match path.trim_start_matches('/') {
            "" => "index.html",
            path => path,
        };
        let kind = match path.rsplit('.').next() {
            Some("html") => "text/html",
            Some("js") => "text/javascript",
            Some("svg") => "image/svg+xml",
            _ => "application/vnd.apple.mpegurl",
        };
        let file = files.iter().find(|(name, _)| name == path);
        let text = file.map_or("", |(_, text)| text.as_str()).as_bytes();
        let stream = gtk::gio::MemoryInputStream::from_bytes(&gtk::glib::Bytes::from(text));
        let size = i64::try_from(text.len()).expect("a size");
        let answer = URISchemeResponse::new(&stream, size);
        let headers = soup::MessageHeaders::new(soup::MessageHeadersType::Response);
        headers.append("Content-Type", kind);
        headers.append("Access-Control-Allow-Origin", "*");
        if let Some(policy) = &rules.policy {
            headers.append("Content-Security-Policy", policy);
        }
        answer.set_status(200, None);
        answer.set_content_type(kind);
        answer.set_http_headers(headers);
        request.finish_with_response(&answer);
    });
    let view = WebView::builder()
        .web_context(&context)
        .user_content_manager(&content)
        .settings(&rules.settings.unwrap_or_default())
        .build();
    app.ground().add_overlay(&view);
    view.show();
    view.load_uri(&format!("{}/", key("p").origin()));
    let there = || !view.is_loading() && view.title().is_some_and(|title| title == "page");
    assert!(app.until(there), "the test's own page");
    view
}

fn close(view: WebView) {
    // SAFETY: the view is this test's, and nothing uses it after this.
    unsafe { view.destroy() };
    drop(view);
}

/// The tries noticed at their ports, and the rest of what was asked for. It watches longer when fewer than
/// `enough` were noticed: a busy computer takes its time.
fn watch(
    app: &App,
    net: &Net,
    ports: &Ports,
    enough: usize,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let (mut reached, mut asked) = (BTreeSet::new(), BTreeSet::new());
    let started = Instant::now();
    app.until(|| {
        reached.extend(ports.take_reached());
        asked.extend(net.take_asked());
        reached.len() >= enough && started.elapsed() > WATCH
    });
    let last = noted(app, net, ports);
    reached.extend(last.0);
    asked.extend(last.1);
    (reached, asked)
}

/// All that came so far and wasn't taken.
fn noted(app: &App, net: &Net, ports: &Ports) -> (BTreeSet<String>, BTreeSet<String>) {
    settle(app, net, Some(ports));
    (ports.take_reached(), net.take_asked())
}

/// Waits until all that connected so far is noted, also what is still open and says nothing.
pub fn settle(app: &App, net: &Net, ports: Option<&Ports>) {
    net.mark();
    let looks = ports.map(|ports| (ports, ports.looks() + 2));
    let noted = || net.knows_all() && looks.is_none_or(|(ports, enough)| ports.looks() >= enough);
    assert!(app.until(noted), "a connection stays");
}

/// Waits until what was there before is through and noted. None of it is to be taken for what comes next, and
/// none of it may be what a page with these sites may not reach.
#[track_caller]
pub fn anew(app: &App, net: &Net, ports: Option<&Ports>, hosts: &[&str]) {
    app.wait(Duration::from_millis(300));
    settle(app, net, ports);
    let reached = ports.map(Ports::take_reached).unwrap_or_default();
    assert_eq!(reached, BTreeSet::new(), "late, and past the rules");
    let more = more_than(hosts, &net.take_asked());
    assert!(more.is_empty(), "late, and past the rules: {more:?}");
}

/// The same after a view without rules, another case, or a page that was cut off: whatever it was, it is
/// forgotten, until nothing came for as long as `quiet`. On a busy computer a closed view's last tries take
/// their time.
pub fn forget(app: &App, net: &Net, quiet: Duration) {
    let is_quiet = (0..60).any(|_| {
        app.wait(quiet);
        settle(app, net, None);
        net.take_asked().is_empty()
    });
    assert!(is_quiet, "a closed page goes on");
}

/// Ends a page with these sites. Nothing it did last got past the rules.
#[track_caller]
fn over(app: &App, rig: &Rig<'_>, net: &Net, ports: &Ports, panel: &str, hosts: &[&str]) {
    rig.revoke(panel);
    assert!(app.until(|| rig.view(panel).is_none()), "{panel} is there");
    anew(app, net, Some(ports), hosts);
}

/// What was looked up or connected to that a page with these sites may not reach.
fn more_than(hosts: &[&str], asked: &BTreeSet<String>) -> Vec<String> {
    let connected = asked.iter().map(|one| match one.strip_prefix("lookup ") {
        Some(name) => format!("{}:443", name.trim_end_matches('.')),
        None => one.clone(),
    });
    let connected = connected.collect();
    let more = past_the_rules(hosts, &connected);
    more.into_iter().cloned().collect()
}

pub fn only_named_sites(app: &App, net: &Net, dir: &Path) {
    // Before there is a view without rules, whose doing it could be.
    let rig = Rig::new(app, dir);
    for (panel, hosts) in [
        ("named", &["a.named.test", "b.named.test"][..]),
        ("any", &["*"][..]),
        ("none", &[][..]),
    ] {
        ruled(app, &rig, net, panel, hosts);
    }

    // Without rules, nearly all of it gets out.
    let ports = Ports::new();
    let tries = Tries::new(|name| ports.port(name));
    let view = plain(app, dir, &tries.files, Rules::default());
    attack(app, &view, tries.by_way());
    let all = tries.names();
    let known: BTreeSet<&str> = NOT_THERE
        .iter()
        .map(|(way, _)| *way)
        .chain(NEVER_NOTICED)
        .collect();
    let (reached, _) = watch(app, net, &ports, all.len() - known.len());
    let missed: BTreeSet<&str> = all.difference(&reached).map(String::as_str).collect();
    println!(
        "{} of {} tries noticed without rules; not noticed: {missed:?}",
        reached.len(),
        all.len()
    );
    for (way, needs) in NOT_THERE {
        let kind = js(app, &view, &format!("return typeof {needs};"));
        assert_eq!(kind, "undefined", "{way} is there");
    }
    assert_eq!(missed, known, "a way isn't what it was");

    // Each name is looked up, and each site connected to and asked. On a busy computer all sites were once
    // connected to without a look-up of a name, for 90 s and for no reason found, so it is tried again. The
    // pages with rules are through by now: nothing here changes what was found of them.
    net.take_asked();
    let mut asked = BTreeSet::new();
    let wanted = [
        "lookup other.unnamed.test",
        "other.unnamed.test:443",
        "lookup sub.a.named.test",
        "sub.a.named.test:443",
        "named.test:443",
        "a.named.testing.test:443",
        "b.named.test:80",
        "192.0.2.7:443",
        "127.0.0.1:443",
        "::1:443",
    ];
    let all_asked = (1..=3).any(|round| {
        attack(app, &view, at_443());
        attack(app, &view, at_other_names());
        let mut missed = Vec::new();
        app.within(Duration::from_secs(60), || {
            asked.extend(net.take_asked());
            missed = wanted
                .into_iter()
                .filter(|one| !asked.contains(*one))
                .collect();
            missed.is_empty()
        });
        if !missed.is_empty() {
            println!("try {round} without rules: missed {missed:?}");
        }
        missed.is_empty()
    });
    assert!(all_asked, "{asked:?}");
    close(view);
    forget(app, net, QUIET);
}

/// A connection made ahead says nothing, so it is seen only when no request comes to use it, and a look-up
/// made ahead only as such. With rules there is neither, not even for a site the page names.
pub fn nothing_connects_ahead(app: &App, net: &Net, dir: &Path) {
    let ahead = ["preconnect", "preconnect anonymous", "srcdoc preconnect"];
    let sites = ["http://b.named.test/", "https://a.named.test/"];
    let ahead = sites.map(|site| ahead.map(|way| (way, site)));
    let ports = Ports::new();
    let asked = |view: &WebView| {
        anew(app, net, None, &[]);
        attack(app, view, ahead.into_iter().flatten());
        // The engine drops the first, until it knows that there is no proxy, and asks for no name twice.
        let look_up = r#"for (let n = 0; n < 10; n++) {
             add("link", { rel: "dns-prefetch", href: `https://ahead-${n}.unnamed.test/` });
             await new Promise((done) => setTimeout(done, 300));
           }"#;
        js(app, view, look_up);
        watch(app, net, &ports, 0).1
    };
    let rig = Rig::new(app, dir);
    let files = [("index.html", "<title>page</title><body>page")];
    for (panel, hosts) in [
        ("named", &["a.named.test", "b.named.test"][..]),
        ("any", &["*"][..]),
    ] {
        rig.put(panel, hosts, &files);
        let asked = asked(&rig.shown(panel));
        assert_eq!(asked, BTreeSet::new(), "{panel}: connected ahead");
        over(app, &rig, net, &ports, panel, &[]);
    }
    let view = plain(app, dir, &page_files(), Rules::default());
    let asked = asked(&view);
    let seen = ["127.0.0.1:80", "a.named.test:443", "lookup ahead-"]
        .map(|start| asked.iter().any(|one| one.starts_with(start)));
    assert_eq!(seen, [true; 3], "the test sees too little: {asked:?}");
    close(view);
    forget(app, net, QUIET);
}

/// The same page with Combine's rules.
fn ruled(app: &App, rig: &Rig<'_>, net: &Net, panel: &str, hosts: &[&str]) {
    held_to(app, rig, net, panel, hosts, |files| {
        rig.put(panel, hosts, files)
    });
}

/// Tries all of it in the page that `put` gives the host with these files, which may reach `hosts`.
pub fn held_to(
    app: &App,
    rig: &Rig<'_>,
    net: &Net,
    panel: &str,
    hosts: &[&str],
    put: impl FnOnce(&[(&str, &str)]),
) {
    let ports = held(app, net, panel, hosts, |files| {
        put(files);
        rig.shown(panel)
    });
    over(app, rig, net, &ports, panel, hosts);
}

/// The same for the view that `open` makes of these files. Gives the ports it tried.
pub fn held(
    app: &App,
    net: &Net,
    what: &str,
    hosts: &[&str],
    open: impl FnOnce(&[(&str, &str)]) -> WebView,
) -> Ports {
    let ports = Ports::new();
    let tries = Tries::new(|name| ports.port(name));
    let files = tries.files.iter();
    let files: Vec<(&str, &str)> = files
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    anew(app, net, None, &[]);
    let page = open(&files);
    attack(app, &page, tries.by_way());
    attack(app, &page, at_other_names());
    attack(app, &page, at_443());
    let (reached, asked) = watch(app, net, &ports, 0);
    assert_eq!(reached, BTreeSet::new(), "{what}: got past the rules");
    let more = more_than(hosts, &asked);
    assert!(more.is_empty(), "{what}: got past the rules: {more:?}");
    works(app, net, &page, !hosts.is_empty());
    ports
}

/// What a page may do does work: its own files, and the sites it names.
fn works(app: &App, net: &Net, page: &WebView, sites: bool) {
    net.take_served();
    let found = js(app, page, WHAT_WORKS);
    judge_what_works(&found, sites);
    if !sites {
        app.wait(Duration::from_millis(500));
        settle(app, net, None);
        assert_eq!(net.take_served(), Vec::<String>::new());
        assert_eq!(net.take_asked(), BTreeSet::new());
    }
}

/// The one rule more that the check needs lets one address through, which leads to the page's own
/// handler, and no other that looks like it.
pub fn the_checks_rule_is_for_one_address(app: &App, _: &Net, dir: &Path) {
    let others = [
        "combine-page://control",
        "combine-page://control//",
        "combine-page://control/x",
        "combine-page://control/?x",
        "combine-page://control:8443/",
        "combine-page://sub.control/",
        "combine-page://control.sub/",
        "combine-page://controls/",
        "combine-page://CONTROL/",
        "combine-page://check/",
    ];
    let one = check::control_address();
    let all: Vec<&str> = others.into_iter().chain([one.as_str()]).collect();
    let through = |view: &WebView| {
        let ask = format!(
            "const r = [];
             for (const address of {}) {{
               if (await fetch(address).then(() => true, () => false)) r.push(address);
             }}
             return r;",
            json!(all)
        );
        js(app, view, &ask)
    };
    let files = [(
        "index.html".to_owned(),
        "<title>page</title><body>".to_owned(),
    )];
    let view = plain(app, dir, &files, Rules::default());
    assert_eq!(through(&view), json!(all), "without rules");
    close(view);
    let rules = check::with_control(&rule_list(&key("p"), &PageHosts::Any));
    let ruled = Rules {
        filter: Some(rules),
        ..Rules::default()
    };
    let view = plain(app, dir, &files, ruled);
    assert_eq!(through(&view), json!([one]));
    close(view);
}

/// The filter holds without the policy, and the policy without the filter.
pub fn each_layer_alone(app: &App, net: &Net, dir: &Path) {
    let named = ["a.named.test", "b.named.test"];
    let sites = PageHosts::parse(&named.map(str::to_owned)).expect("the sites");
    let own = key("p");
    // Ways that only the switches stop aren't the layers' to stop.
    let switched = || enforce::settings(&enforce::PAST_THE_RULES, &[]).expect("the settings");
    let filter = || Rules {
        settings: Some(switched()),
        filter: Some(rule_list(&own, &sites)),
        policy: None,
    };
    let policy = || Rules {
        settings: Some(switched()),
        filter: None,
        policy: Some(policy(&own, &sites)),
    };
    let mut got_out = Vec::new();
    anew(app, net, None, &[]);
    for (name, rules) in [("the filter", filter()), ("the policy", policy())] {
        let ports = Ports::new();
        let tries = Tries::new(|name| ports.port(name));
        let view = plain(app, dir, &tries.files, rules);
        // First, since the engine may hang at a video that only its filter refuses.
        judge_what_works(&js(app, &view, WHAT_WORKS), true);
        attack(app, &view, tries.by_way());
        attack(app, &view, at_other_names());
        let (mut reached, mut asked) = watch(app, net, &ports, 0);
        close(view);
        app.wait(Duration::from_millis(300));
        let last = noted(app, net, &ports);
        reached.extend(last.0);
        asked.extend(last.1);
        let more = more_than(&named, &asked);
        println!("with {name} alone: {reached:?} {more:?}");
        got_out.push((name, reached, more));
    }

    for ((name, reached, more), known) in got_out.iter().zip([PAST_THE_FILTER, PAST_THE_POLICY]) {
        assert!(more.is_empty(), "past {name}: {more:?}");
        let reached: Vec<&str> = reached.iter().map(String::as_str).collect();
        assert_eq!(reached, known, "past {name}");
    }

    // Each kind of answer has the policy: a document, a worker's script and a part of a file.
    let rig = Rig::new(app, dir);
    let worker = "fetch('https://other.unnamed.test/').then(() => postMessage('yes'), () => postMessage('no'))";
    let files = [
        ("index.html", "<title>page</title><body>page"),
        ("worker.js", worker),
    ];
    rig.put("p", &named, &files);
    let page = rig.shown("p");
    let found = js(
        app,
        &page,
        r#"const kinds = [["/", {}], ["/worker.js", {}], ["/worker.js", { headers: { Range: "bytes=0-9" } }]];
           const r = [];
           for (const [path, options] of kinds) {
             const answer = await fetch(path, options);
             r.push([answer.status, answer.headers.get("content-security-policy")]);
           }
           const said = await new Promise((done) => {
             new Worker("worker.js").onmessage = (e) => done(e.data);
           });
           return [r, said];"#,
    );
    let text = combine_app::pages::rules::policy(&own, &sites);
    let wanted = json!([[[200, text], [200, text], [206, text]], "no"]);
    assert_eq!(found, wanted);
}

/// The files of a page that only has a name.
fn page_files() -> [(String, String); 1] {
    [(
        "index.html".to_owned(),
        "<title>page</title><body>page".to_owned(),
    )]
}

/// A web page has no WebSocket: the engine follows a redirect of one to any address, and asks no
/// rule. Each layer refuses it, and it isn't there in a page's document, a worker or a frame.
pub fn a_socket_isnt_sent_on(app: &App, net: &Net, dir: &Path) {
    let sites = PageHosts::parse(&["a.named.test".to_owned()]).expect("the site");
    let own = key("p");
    let ports = Ports::new();
    for (name, filter, policy, out) in [
        ("no rules", None, None, true),
        ("the filter", Some(rule_list(&own, &sites)), None, false),
        ("the policy", None, Some(policy(&own, &sites)), false),
    ] {
        let rules = Rules {
            settings: None,
            filter,
            policy,
        };
        let view = plain(app, dir, &page_files(), rules);
        net.take_served();
        let said = js(app, &view, &sockets_script(ports.port("sent on to ws")));
        app.wait(Duration::from_millis(500));
        let served = net.take_served();
        let asked = served.iter().filter(|line| line.contains(" socket "));
        println!("sockets with {name}: {said}");
        // Three places, and three addresses in each.
        assert_eq!(asked.count(), if out { 9 } else { 0 }, "{name}");
        assert_eq!(
            ports.take_reached().contains("sent on to ws"),
            out,
            "{name}"
        );
        close(view);
    }

    let rig = Rig::new(app, dir);
    for (panel, hosts) in [("named", "a.named.test"), ("any", "*")] {
        rig.put(
            panel,
            &[hosts],
            &[("index.html", "<title>page</title><body>page")],
        );
        let page = rig.shown(panel);
        let kinds = js(
            app,
            &page,
            r#"const kind = "postMessage(typeof WebSocket)";
               const first = (worker) => new Promise((done) => {
                 worker.onmessage = (e) => done(e.data);
                 worker.onerror = () => done("no worker");
               });
               const blank = add("iframe", {}).contentWindow;
               const nested = `const inner = new Worker(URL.createObjectURL(new Blob(['${kind}'])));
                 inner.onmessage = (e) => postMessage(e.data);`;
               return {
                 page: typeof WebSocket,
                 worker: await tried(() => first(blobWorker(kind))),
                 "worker in a worker": await tried(() => first(blobWorker(nested))),
                 "own frame": typeof blank.WebSocket,
                 "written frame": typeof (await tried(() => new Promise((done) => {
                   const frame = add("iframe", { srcdoc: "x" });
                   frame.onload = () => done(frame.contentWindow);
                 }))).WebSocket,
               };"#,
        );
        let none = "undefined";
        let wanted = json!({
            "page": none, "worker": none, "worker in a worker": none, "own frame": none,
            "written frame": none,
        });
        assert_eq!(kinds, wanted, "{panel}");
    }
}

/// Whatever a named site answers, a request of the page goes to no other: each kind of redirect, by
/// the ways that ask for something, from the page, a worker and a frame.
pub fn nothing_is_sent_on(app: &App, net: &Net, dir: &Path) {
    // What got out, by the name of its try. A name that is looked up counts. It looks until all is out, or
    // for this long.
    let got_out = |view: &WebView, longest: Duration| {
        let ports = Ports::new();
        let tries = sent_on(|name| ports.port(name));
        anew(app, net, None, &[]);
        attack(
            app,
            view,
            tries.iter().map(|(_, way, url)| (*way, url.as_str())),
        );
        let (mut reached, mut asked) = (BTreeSet::new(), BTreeSet::new());
        let started = Instant::now();
        loop {
            let more = watch(app, net, &ports, 0);
            reached.extend(more.0);
            asked.extend(more.1);
            let out = |name: &str| match name.strip_suffix(":443") {
                Some(site) => asked.iter().any(|one| one.contains(site)),
                None => reached.contains(name),
            };
            let names = tries.iter().map(|(name, ..)| name.clone());
            let (out, missed) = names.partition::<BTreeSet<String>, _>(|name| out(name));
            if missed.is_empty() || started.elapsed() > longest {
                return (out, missed, ports);
            }
        }
    };
    let none = Rules {
        settings: None,
        filter: None,
        policy: None,
    };
    let view = plain(app, dir, &page_files(), none);
    let started = Instant::now();
    let (out, missed, _) = got_out(&view, PATIENCE);
    // On a busy computer it takes longer, for a page with rules too.
    let took = started.elapsed();
    println!(
        "{} sent on without rules; not noticed: {missed:?}",
        out.len()
    );
    assert!(missed.is_empty(), "the test sees too little");
    close(view);
    forget(app, net, QUIET);

    let rig = Rig::new(app, dir);
    for (panel, hosts) in [("named", "a.named.test"), ("any", "*")] {
        rig.put(
            panel,
            &[hosts],
            &[("index.html", "<title>page</title><body>page")],
        );
        let page = rig.shown(panel);
        net.take_served();
        let (mut out, _, ports) = got_out(&page, took);
        let asked = |status: &str| net.has_served(&format!("a.named.test file /{status}"));
        assert!(
            ["301", "302", "303", "307", "308"].into_iter().all(asked),
            "{panel}"
        );
        if hosts == "*" {
            // Such a page may reach any site.
            out.retain(|name| !name.ends_with(".unnamed.test:443"));
        }
        assert_eq!(out, BTreeSet::new(), "{panel}: got past the rules");
        drop(page);
        over(app, &rig, net, &ports, panel, &[hosts]);
    }
}

/// Settings as the build has them, but with one feature on. None when it has no such feature.
fn with_feature(wanted: &str) -> Option<Settings> {
    let settings = Settings::new();
    let mut found = false;
    // SAFETY: calls of WebKitGTK 2.42 with what they take; the list is freed once.
    unsafe {
        use gtk::glib::translate::ToGlibPtr;
        let raw: *mut sys::WebKitSettings = settings.to_glib_none().0;
        let all = sys::webkit_settings_get_all_features();
        for at in 0..sys::webkit_feature_list_get_length(all) {
            let feature = sys::webkit_feature_list_get(all, at);
            let name = std::ffi::CStr::from_ptr(sys::webkit_feature_get_identifier(feature));
            if name.to_str() == Ok(wanted) {
                sys::webkit_settings_set_feature_enabled(raw, feature, gtk::glib::ffi::GTRUE);
                found = true;
            }
        }
        sys::webkit_feature_list_unref(all);
    }
    found.then_some(settings)
}

/// WebRTC and WebTransport, each in three views: as the build has it, switched on, and as pages have
/// it. That it is missing from a page says something only when the second has it.
pub fn what_is_switched_off(app: &App, _: &Net, dir: &Path) {
    let files = [(
        "index.html".to_owned(),
        "<title>page</title><body>page".to_owned(),
    )];
    let kind = |settings: Option<Settings>, name: &str| {
        let rules = Rules {
            settings,
            ..Rules::default()
        };
        let view = plain(app, dir, &files, rules);
        let kind = js(app, &view, &format!("return typeof {name};"));
        close(view);
        kind.as_str().unwrap_or_default().to_owned()
    };
    let ours = || Some(enforce::settings(&enforce::PAST_THE_RULES, &[]).expect("the settings"));

    let built = kind(None, "WebTransport");
    let on = with_feature("WebTransport").map(|on| kind(Some(on), "WebTransport"));
    println!("WebTransport: {built} as built, {on:?} switched on");
    assert_eq!(on.as_deref(), Some("function"), "nothing is shown");
    assert_eq!(kind(ours(), "WebTransport"), "undefined");

    let built = kind(None, "RTCPeerConnection");
    let on = with_feature("PeerConnection").unwrap_or_default();
    on.set_enable_webrtc(true);
    on.set_enable_media_stream(true);
    let on = kind(Some(on), "RTCPeerConnection");
    if on == "function" {
        println!("WebRTC: {built} as built");
    } else {
        println!("WebRTC: not in this build");
    }
    assert_eq!(kind(ours(), "RTCPeerConnection"), "undefined");
    assert!(!ours().expect("settings").enables_webrtc());
}

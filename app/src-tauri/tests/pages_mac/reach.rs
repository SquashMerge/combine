//! The sites a page reaches: the ones named for it, and nothing else, whatever way it tries.
//!
//! The same tries run in a view without any of Combine's rules first. A try that isn't noticed
//! there proves nothing in the others.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use block2::{DynBlock, RcBlock};
use combine_app::pages::address::StoreId;
use combine_app::pages::rules::rule_list;
use combine_protocol::PageHosts;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, Encode, Encoding, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSError, NSObject, NSObjectProtocol, NSString, NSURL};
use objc2_web_kit::{
    WKContentRuleList, WKContentRuleListStore, WKNavigationDelegate, WKWebView,
    WKWebViewConfiguration,
};
use serde_json::Value;
use wry::{WebView, WebViewBuilder, WebViewBuilderExtMacos, WebViewExtMacOS};

use super::app::{key, set_proxy, store, App, Parent, Rig};
use super::net::Https;
use super::pages::net::Net;
use super::pages::ways::{
    asked_as, at_443, at_other_names, attack_script, judge_what_works, past_the_rules, sent_on,
    Tries, OTHER_NAMES, WAYS, WHAT_WORKS,
};

/// How long an address that shouldn't be reached is watched. The control's take under two.
const WATCH: Duration = Duration::from_secs(5);

/// Tries WebKit makes nothing of, or that can't be noticed here, even without rules (macOS 27).
const NEVER_NOTICED: usize = 14;
/// Ways that must be noticed in the control, or the test sees nothing.
const NOTICED: [&str; 14] = [
    "fetch",
    "xhr",
    "beacon",
    "eventsource",
    "websocket",
    "img",
    "script",
    "stylesheet",
    "preconnect",
    "link click",
    "link click out of the page",
    "iframe",
    "worker fetch",
    "static preconnect",
];

#[repr(transparent)]
#[derive(Clone, Copy)]
struct Trust(*mut c_void);

// SAFETY: `SecTrustRef` is a pointer to this opaque struct.
unsafe impl Encode for Trust {
    const ENCODING: Encoding = Encoding::Pointer(&Encoding::Struct("__SecTrust", &[]));
}

type Answer = DynBlock<dyn Fn(isize, *mut AnyObject)>;

type TrustAll = extern "C-unwind" fn(&AnyObject, Sel, &WKWebView, &AnyObject, &Answer);

/// Takes any certificate, since the made-up sites have one nobody signed. It stands in for the
/// page's own answer, which leaves certificates to the system.
extern "C-unwind" fn trust_all(
    _: &AnyObject,
    _: Sel,
    _: &WKWebView,
    challenge: &AnyObject,
    answer: &Answer,
) {
    // SAFETY: getters of a live challenge, and a credential made of what it gives.
    unsafe {
        let space: Retained<AnyObject> = msg_send![challenge, protectionSpace];
        let trust: Trust = msg_send![&*space, serverTrust];
        if trust.0.is_null() {
            return answer.call((1, std::ptr::null_mut()));
        }
        let credential: Retained<AnyObject> =
            msg_send![objc2::class!(NSURLCredential), credentialForTrust: trust];
        answer.call((0, Retained::as_ptr(&credential).cast_mut()));
    }
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PagesTestTrustsAll"]
    struct TrustsAll;

    unsafe impl NSObjectProtocol for TrustsAll {}
    unsafe impl WKNavigationDelegate for TrustsAll {}

    impl TrustsAll {
        #[unsafe(method(webView:didReceiveAuthenticationChallenge:completionHandler:))]
        fn challenged(&self, view: &WKWebView, challenge: &AnyObject, answer: &Answer) {
            trust_all(self, sel!(self), view, challenge, answer);
        }
    }
);

fn trust_made_up_sites() {
    let class = AnyClass::get(c"CombinePageNavigation").expect("the pages' class");
    let method = class
        .instance_method(sel!(webView:didReceiveAuthenticationChallenge:completionHandler:))
        .expect("the pages' answer");
    // SAFETY: the function takes what the method takes, and gives nothing as it does.
    unsafe {
        method.set_implementation(std::mem::transmute::<TrustAll, Imp>(trust_all));
    }
}

fn js(app: &App, view: &WKWebView, body: &str) -> Value {
    app.js(view, &format!("{WAYS}\n{body}"))
}

fn attack<'a>(app: &App, view: &WKWebView, tries: impl IntoIterator<Item = (&'a str, &'a str)>) {
    js(app, view, &attack_script(tries));
}

/// A view with the page's files and none of Combine's rules.
fn unruled(app: &App, tries: &Tries, mtm: MainThreadMarker) -> (WebView, Retained<TrustsAll>) {
    // SAFETY: made on the main thread.
    let config = unsafe {
        let config = WKWebViewConfiguration::new(mtm);
        config.setWebsiteDataStore(&store(StoreId([7; 16]), mtm));
        config
    };
    let files = tries.files.clone();
    let view = WebViewBuilder::new()
        .with_id("unruled")
        .with_webview_configuration(config)
        .with_focused(false)
        .with_custom_protocol("combine-page".to_owned(), move |_, request| {
            let path = request.uri().path().trim_start_matches('/').to_owned();
            let path = if path.is_empty() { "index.html" } else { &path };
            let kind = match path.rsplit('.').next() {
                Some("html") => "text/html",
                Some("js") => "text/javascript",
                Some("svg") => "image/svg+xml",
                _ => "application/vnd.apple.mpegurl",
            };
            let file = files.iter().find(|(name, _)| name == path);
            let text = file.map_or_else(String::new, |(_, text)| text.clone());
            wry::http::Response::builder()
                .header("content-type", kind)
                .header("access-control-allow-origin", "*")
                .body(text.into_bytes().into())
                .expect("an answer")
        })
        .with_html("")
        .build_as_child(&Parent(app.window.contentView().expect("a view")))
        .expect("a view");
    // SAFETY: `init` of NSObject; the caller keeps the delegate.
    let trusts: Retained<TrustsAll> = unsafe { msg_send![TrustsAll::alloc(mtm), init] };
    let web = view.webview().into_super();
    // SAFETY: calls on a live view.
    unsafe {
        web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*trusts)));
        let _: () = msg_send![&*web, _setWindowOcclusionDetectionEnabled: false];
    }
    view.load_url("combine-page://control/").expect("it loads");
    assert!(app.until(|| {
        // SAFETY: getters of a live view.
        unsafe { !web.isLoading() && web.title().is_some_and(|t| t.to_string() == "page") }
    }));
    (view, trusts)
}

pub fn only_named_sites(app: &App, dir: &Path) {
    // Each page has a proxy and ports of its own, so that what one leaves behind isn't taken for
    // the next one's.
    let net = Net::new(dir);
    let https = Https::new();
    let unruled_store = store(StoreId([7; 16]), app.mtm);
    set_proxy(&unruled_store, net.proxy);

    // Without rules, nearly all of it gets out.
    let tries = Tries::new(&net);
    let (view, trusts) = unruled(app, &tries, app.mtm);
    let web = view.webview().into_super();
    attack(app, &web, tries.by_way());
    let all = tries.names();
    let mut reached = BTreeSet::new();
    let started = std::time::Instant::now();
    app.until(|| {
        reached.extend(net.take_reached());
        reached.len() == all.len() || started.elapsed() > WATCH
    });
    let missed: Vec<_> = all.difference(&reached).collect();
    println!(
        "{} of {} tries noticed without rules; not noticed: {missed:?}",
        reached.len(),
        all.len()
    );
    assert!(missed.len() <= NEVER_NOTICED, "the test sees too little");
    for way in NOTICED {
        assert!(reached.contains(way), "{way} wasn't noticed");
    }
    net.take_asked();
    https.take();
    attack(app, &web, at_443());
    attack(app, &web, at_other_names());
    let mut asked = BTreeSet::new();
    assert!(
        app.until(|| {
            asked.extend(net.take_asked());
            OTHER_NAMES.iter().all(|url| asked.contains(&asked_as(url)))
        }),
        "{asked:?}"
    );
    assert!(app.until(|| https.take()), "nothing came to port 443");
    let kinds = js(
        app,
        &web,
        "return [typeof RTCPeerConnection, typeof WebTransport];",
    );
    // Without Combine's switches both are there, so their absence elsewhere is Combine's doing.
    assert_eq!(kinds, serde_json::json!(["function", "function"]));
    drop((web, view, trusts, net));

    let rig = Rig::new(app, dir);
    for (panel, hosts) in [
        ("named", &["a.named.test", "b.named.test"][..]),
        ("any", &["*"][..]),
        ("none", &[][..]),
    ] {
        ruled(app, &rig, &Net::new(dir), &https, panel, hosts);
    }
}

/// Tries a socket to a named site, and one that it sends on to `ws` on this computer, from each
/// place a script runs in. Gives what each came to.
fn sockets(app: &App, net: &Net, page: &WKWebView) -> Value {
    let script = r#"
        const code = (url) => `const socket = new WebSocket("${url}");
          socket.onopen = () => tell("open"); socket.onerror = () => tell("error");`;
        const inWorker = (code) => new Promise((done) => {
          const worker = blobWorker(`const tell = postMessage; ${code}`);
          worker.onmessage = (e) => done(e.data);
          worker.onerror = () => done("error");
        });
        const inFrame = (frame, code) => new Promise((done) => {
          frame.contentWindow.tell = done;
          frame.contentWindow.eval(code);
        });
        const said = {};
        for (const url of URLS) {
          said[`page ${url}`] = await tried(() => new Promise((tell) => eval(code(url))));
          said[`worker ${url}`] = await tried(() => inWorker(code(url)));
          said[`frame ${url}`] = await tried(() => inFrame(add("iframe", {}), code(url)));
        }
        return Object.values(said);"#;
    let to = format!("ws%3A%2F%2Flocalhost%3A{}%2F", net.port("sent on to ws"));
    let urls = serde_json::json!([
        "wss://a.named.test/socket",
        format!("wss://a.named.test/302?{to}"),
        format!("wss://a.named.test/307?{to}"),
    ]);
    js(app, page, &script.replace("URLS", &urls.to_string()))
}

/// A list of rules as the engine compiles it.
fn compiled(app: &App, dir: &Path, rules: &str) -> Retained<WKContentRuleList> {
    let folder = NSURL::fileURLWithPath(&NSString::from_str(&dir.to_string_lossy()));
    let list = Rc::new(RefCell::new(None));
    let kept = Rc::clone(&list);
    let done = RcBlock::new(move |list: *mut WKContentRuleList, _: *mut NSError| {
        // SAFETY: null, or a list that lives for the call; `retain` keeps it.
        *kept.borrow_mut() = unsafe { Retained::retain(list) };
    });
    // SAFETY: on the main thread, with the block type WebKit calls.
    unsafe {
        let store = WKContentRuleListStore::storeWithURL(Some(&folder), app.mtm).expect("a store");
        store.compileContentRuleListForIdentifier_encodedContentRuleList_completionHandler(
            Some(&NSString::from_str("rules")),
            Some(&NSString::from_str(rules)),
            Some(&done),
        );
    }
    assert!(
        app.until(|| list.borrow().is_some()),
        "the rules weren't taken"
    );
    let list = list.borrow_mut().take();
    list.expect("the rules")
}

/// A web page has no WebSocket, not to a site it names either: the engine follows a redirect of one
/// to any address, and asks no rule.
pub fn a_socket_isnt_sent_on(app: &App, dir: &Path) {
    let net = Net::new(dir);
    let tries = Tries::new(&net);
    set_proxy(&store(StoreId([7; 16]), app.mtm), net.proxy);
    let (view, trusts) = unruled(app, &tries, app.mtm);
    let web = view.webview().into_super();
    net.take_served();
    let said = sockets(app, &net, &web);
    app.wait(Duration::from_millis(500));
    // Three places, and three addresses in each.
    let of_sockets = |net: &Net| {
        let served = net.take_served();
        served
            .iter()
            .filter(|line| line.contains(" socket "))
            .count()
    };
    let reached = net.take_reached();
    println!("sockets without rules: {said}, {reached:?}");
    assert_eq!(of_sockets(&net), 9, "the test sees too little");
    assert!(reached.contains("sent on to ws"), "nothing was sent on");
    // The list of rules holds it by itself, also where no policy is.
    let own = key("control");
    for hosts in [
        PageHosts::parse(&["a.named.test"]).expect("a site"),
        PageHosts::Any,
    ] {
        let rules = compiled(app, dir, &rule_list(&own, &hosts));
        // SAFETY: calls on a live view, on the main thread.
        let lists = unsafe { web.configuration().userContentController() };
        // SAFETY: as above.
        unsafe { lists.addContentRuleList(&rules) };
        let said = sockets(app, &net, &web);
        app.wait(Duration::from_millis(500));
        println!("sockets with the list alone: {said}");
        assert_eq!(of_sockets(&net), 0, "a site was asked for one");
        assert_eq!(net.take_reached(), BTreeSet::new(), "got out");
        // SAFETY: as above.
        unsafe { lists.removeAllContentRuleLists() };
    }
    drop((web, view, trusts, net));

    let rig = Rig::new(app, dir);
    for (panel, hosts) in [("named", "a.named.test"), ("any", "*")] {
        let net = Net::new(dir);
        rig.put(
            panel,
            &[hosts],
            &[("index.html", "<title>page</title><body>page")],
        );
        let held = store(StoreId::new(&key(panel), 0), app.mtm);
        set_proxy(&held, net.proxy);
        let page = rig.shown(panel);
        trust_made_up_sites();
        let site = js(
            app,
            &page,
            "return (await fetch('https://a.named.test/x')).status;",
        );
        assert_eq!(site, serde_json::json!(200), "{panel}");
        let said = sockets(app, &net, &page);
        app.wait(Duration::from_millis(500));
        println!("sockets in a page with {hosts}: {said}");
        let none = |said: &Value| {
            said.as_str()
                .is_some_and(|said| said == "error" || said.starts_with("no: SecurityError"))
        };
        let said = said.as_array().expect("nine answers");
        assert!(
            said.len() == 9 && said.iter().all(none),
            "{panel}: {said:?}"
        );
        assert_eq!(of_sockets(&net), 0, "{panel}: a site was asked for one");
        assert_eq!(net.take_reached(), BTreeSet::new(), "{panel}: got out");
    }
}

/// Whatever a named site answers, a request of the page goes to no other: each kind of redirect, by
/// the ways that ask for something, from the page, a worker and a frame.
pub fn nothing_is_sent_on(app: &App, dir: &Path) {
    let net = Net::new(dir);
    set_proxy(&store(StoreId([7; 16]), app.mtm), net.proxy);
    let (view, trusts) = unruled(app, &Tries::new(&net), app.mtm);
    let web = view.webview().into_super();
    let tries = sent_on(&net);
    let make = |view: &WKWebView, tries: &[(String, &str, String)]| {
        attack(
            app,
            view,
            tries.iter().map(|(_, way, url)| (*way, url.as_str())),
        );
    };
    // What got out, by the name of its try.
    let watch = |net: &Net| {
        let mut got = BTreeSet::new();
        let started = std::time::Instant::now();
        app.until(|| {
            got.extend(net.take_reached());
            got.extend(net.take_asked());
            started.elapsed() > WATCH
        });
        got
    };
    make(&web, &tries);
    let got = watch(&net);
    let missed: Vec<_> = tries
        .iter()
        .filter(|(name, ..)| !got.contains(name))
        .collect();
    let names: Vec<_> = missed.iter().map(|(name, ..)| name).collect();
    println!(
        "{} of {} sent on without rules; not noticed: {names:?}",
        tries.len() - missed.len(),
        tries.len()
    );
    assert!(missed.is_empty(), "the test sees too little");
    drop((web, view, trusts, net));

    let rig = Rig::new(app, dir);
    for (panel, hosts) in [("named", "a.named.test"), ("any", "*")] {
        let net = Net::new(dir);
        rig.put(
            panel,
            &[hosts],
            &[("index.html", "<title>page</title><body>page")],
        );
        let held = store(StoreId::new(&key(panel), 0), app.mtm);
        set_proxy(&held, net.proxy);
        let page = rig.shown(panel);
        trust_made_up_sites();
        net.take_served();
        make(&page, &sent_on(&net));
        let mut got = watch(&net);
        let asked = |status: &str| net.has_served(&format!("a.named.test file /{status}"));
        assert!(
            ["301", "302", "307", "308"].into_iter().all(asked),
            "{panel}"
        );
        got.remove("a.named.test:443");
        if hosts == "*" {
            // Such a page may reach any site.
            got.retain(|name| !name.ends_with(".unnamed.test:443"));
        }
        assert_eq!(got, BTreeSet::new(), "{panel}: got past the rules");
    }
}

/// The same page with Combine's rules.
fn ruled(app: &App, rig: &Rig<'_>, net: &Net, https: &Https, panel: &str, hosts: &[&str]) {
    held_to(app, rig, net, https, panel, hosts, |files| {
        rig.put(panel, hosts, files)
    });
}

/// Tries all of it in the page that `put` gives the host with these files, which may reach `hosts`.
pub fn held_to(
    app: &App,
    rig: &Rig<'_>,
    net: &Net,
    https: &Https,
    panel: &str,
    hosts: &[&str],
    put: impl FnOnce(&[(&str, &str)]),
) {
    let tries = Tries::new(net);
    let files: Vec<(&str, &str)> = tries
        .files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    put(&files);
    // The engine gives the page this very store while it is held here.
    let held = store(StoreId::new(&key(panel), 0), app.mtm);
    set_proxy(&held, net.proxy);
    let page = rig.shown(panel);
    trust_made_up_sites();
    net.take_served();

    attack(app, &page, tries.by_way());
    attack(app, &page, at_other_names());
    let mut reached = BTreeSet::new();
    let mut asked = BTreeSet::new();
    let started = std::time::Instant::now();
    app.until(|| {
        reached.extend(net.take_reached());
        asked.extend(net.take_asked());
        started.elapsed() > WATCH
    });
    assert_eq!(reached, BTreeSet::new(), "{panel}: got past the rules");
    // Of all that was asked of the proxy, only what the page may reach.
    let more = past_the_rules(hosts, &asked);
    assert!(more.is_empty(), "{panel}: got past the rules: {more:?}");

    // Another program may ask this port something, so once isn't yet the page's doing.
    let quiet = (0..4).any(|_| {
        app.wait(Duration::from_millis(300));
        https.take();
        attack(app, &page, at_443());
        app.wait(Duration::from_millis(1500));
        !https.take()
    });
    assert!(quiet, "{panel}: reached this Mac's port 443");
    let asked = net.take_asked();
    let more = past_the_rules(hosts, &asked);
    assert!(more.is_empty(), "{panel}: got past the rules: {more:?}");

    works(app, net, &page, !hosts.is_empty());
}

/// What a page may do does work: its own files, and the sites it names.
fn works(app: &App, net: &Net, page: &WKWebView, sites: bool) {
    net.take_served();
    let found = js(app, page, WHAT_WORKS);
    judge_what_works(&found, sites);
    if !sites {
        app.wait(Duration::from_millis(500));
        assert_eq!(net.take_served(), Vec::<String>::new());
    }
}

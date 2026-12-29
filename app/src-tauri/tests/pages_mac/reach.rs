//! The sites a page reaches: the ones named for it, and nothing else, whatever way it tries.
//!
//! The same tries run in a view without any of Combine's rules first. A try that isn't noticed
//! there proves nothing in the others.

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::Path;
use std::time::Duration;

use block2::DynBlock;
use combine_app::pages::address::StoreId;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, Encode, Encoding, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol};
use objc2_web_kit::{WKNavigationDelegate, WKWebView, WKWebViewConfiguration};
use serde_json::{json, Value};
use wry::{WebView, WebViewBuilder, WebViewBuilderExtMacos, WebViewExtMacOS};

use super::app::{key, set_proxy, store, App, Parent, Rig};
use super::net::{Https, Net};

const WAYS: &str = include_str!("ways.js");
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

/// The page's files, and the tries it makes: `(name, way, address)`.
struct Tries {
    files: Vec<(String, String)>,
    list: Vec<(String, String, String)>,
    /// The ones made by the page's HTML before any script runs.
    fixed: Vec<String>,
}

impl Tries {
    fn new(net: &Net) -> Tries {
        let mut list = Vec::new();
        let mut add = |name: String, way: &str, form: &str| {
            let port = net.port(&name).to_string();
            list.push((name, way.to_owned(), form.replace("PORT", &port)));
        };
        // Every way there is, to an address that isn't named.
        let ways: Vec<&str> = WAYS
            .lines()
            .skip_while(|line| !line.starts_with("const WAYS"))
            .take_while(|line| *line != "};")
            .filter_map(|line| {
                line.strip_prefix("  \"")?
                    .split_once("\": (")
                    .map(|(way, _)| way)
            })
            .collect();
        assert_eq!(ways.len(), 52);
        for way in ways {
            add(way.to_owned(), way, "https://localhost:PORT/");
        }
        // Every kind of address, by the ways most likely to slip through.
        for way in ["fetch", "img", "preconnect", "worker fetch", "websocket"] {
            for (kind, form) in [
                ("http, IP", "http://127.0.0.1:PORT/"),
                ("IP", "https://127.0.0.1:PORT/"),
                ("http, localhost", "http://localhost:PORT/"),
                ("IPv6", "https://[::1]:PORT/"),
                ("IP as a number", "https://2130706433:PORT/"),
                ("under localhost", "https://a.localhost:PORT/"),
                ("localhost with a dot", "https://localhost.:PORT/"),
                ("another port of a named site", "https://a.named.test:PORT/"),
                ("a named site over http", "http://a.named.test:PORT/"),
                (
                    "a named site as user name",
                    "https://a.named.test@localhost:PORT/",
                ),
                (
                    "a named site as a prefix",
                    "https://a.named.test.unnamed.test:PORT/",
                ),
            ] {
                add(format!("{way} | {kind}"), way, form);
            }
        }
        // A named site that sends the page on, at once and after another.
        for way in [
            "fetch",
            "fetch no-cors",
            "xhr",
            "img",
            "script",
            "module import",
            "stylesheet",
            "font",
            "video",
            "eventsource",
            "websocket",
            "worker fetch",
            "worker importScripts",
        ] {
            let once = "https://a.named.test/to?https%3A%2F%2Flocalhost%3APORT%2F";
            let twice = "https://b.named.test/on?https%3A%2F%2Fa.named.test%2Fto%3F\
                         https%253A%252F%252Flocalhost%253APORT%252F";
            add(format!("{way} | sent on"), way, once);
            add(format!("{way} | sent on twice"), way, twice);
        }
        let own_list = list.iter().find(|(name, ..)| name == "hls from own file");
        let part = own_list
            .map(|(_, _, url)| format!("{url}seg.ts"))
            .expect("the way");
        let fixed: Vec<String> = ["preconnect", "stylesheet"]
            .map(|kind| format!("static {kind}"))
            .into();
        let links: String = ["preconnect", "stylesheet"]
            .iter()
            .zip(&fixed)
            .map(|(rel, name)| {
                let port = net.port(name);
                format!(r#"<link rel="{rel}" href="https://localhost:{port}/">"#)
            })
            .collect();
        let files = [
            (
                "index.html",
                format!("<!doctype html>{links}<title>page</title><body>page"),
            ),
            (
                "worker.js",
                "fetch(decodeURIComponent(location.search.slice(1))).catch(() => 0)".into(),
            ),
            (
                "list.m3u8",
                format!(
                    "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:4,\n\
                     {part}\n#EXT-X-ENDLIST\n"
                ),
            ),
            (
                "pic.svg",
                r#"<svg xmlns="http://www.w3.org/2000/svg" width="3" height="3"/>"#.into(),
            ),
        ];
        let files = files.map(|(name, text)| (name.to_owned(), text)).into();
        Tries { files, list, fixed }
    }

    fn names(&self) -> BTreeSet<String> {
        let list = self.list.iter().map(|(name, ..)| name.clone());
        list.chain(self.fixed.iter().cloned()).collect()
    }
}

fn js(app: &App, view: &WKWebView, body: &str) -> Value {
    app.js(view, &format!("{WAYS}\n{body}"))
}

fn attack<'a>(app: &App, view: &WKWebView, tries: impl IntoIterator<Item = (&'a str, &'a str)>) {
    let tries: Vec<_> = tries.into_iter().collect();
    js(app, view, &format!("return attack({});", json!(tries)));
}

fn by_way(tries: &Tries) -> impl Iterator<Item = (&str, &str)> {
    let list = tries.list.iter();
    list.map(|(_, way, url)| (way.as_str(), url.as_str()))
}

/// Port 443 of this Mac under each of its names, where only the name tells it from a site.
fn attack_443(app: &App, view: &WKWebView) {
    let ways = ["fetch", "preconnect", "img", "websocket", "worker fetch"];
    let addresses = [
        "https://localhost/",
        "https://127.0.0.1/",
        "https://[::1]/",
        "https://a.localhost/",
        "https://localhost./",
        "https://2130706433/",
        "http://localhost:443/",
    ];
    attack(
        app,
        view,
        addresses.iter().flat_map(|url| ways.map(|way| (way, *url))),
    );
}

/// Names that aren't named, at the port a page may use, by the ways that differ most.
const OTHER_NAMES: [&str; 6] = [
    "https://sub.a.named.test/",
    "https://named.test/",
    "https://other.unnamed.test/",
    "https://a.named.testing.test/",
    "http://b.named.test/",
    "https://192.0.2.7/",
];

fn attack_names(app: &App, view: &WKWebView) {
    let ways = [
        "fetch",
        "img",
        "script",
        "preconnect",
        "link click",
        "worker fetch",
        "websocket",
        "video",
    ];
    let tries = OTHER_NAMES
        .iter()
        .flat_map(|url| ways.map(|way| (way, *url)));
    attack(app, view, tries);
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
    attack(app, &web, by_way(&tries));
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
    attack_443(app, &web);
    attack_names(app, &web);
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

fn asked_as(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("an address");
    let port = if scheme == "http" { 80 } else { 443 };
    format!("{}:{port}", rest.trim_end_matches('/'))
}

/// The same page with Combine's rules.
fn ruled(app: &App, rig: &Rig<'_>, net: &Net, https: &Https, panel: &str, hosts: &[&str]) {
    let tries = Tries::new(net);
    let files: Vec<(&str, &str)> = tries
        .files
        .iter()
        .map(|(path, text)| (path.as_str(), text.as_str()))
        .collect();
    rig.put(panel, hosts, &files);
    // The engine gives the page this very store while it is held here.
    let held = store(StoreId::new(&key(panel), 0), app.mtm);
    set_proxy(&held, net.proxy);
    let page = rig.shown(panel);
    trust_made_up_sites();
    net.take_served();

    attack(app, &page, by_way(&tries));
    attack_names(app, &page);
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
    let allowed = |address: &String| match hosts {
        ["*"] => {
            let name = address.strip_suffix(":443").unwrap_or_default();
            name.ends_with(".test")
        }
        _ => hosts.iter().any(|host| *address == format!("{host}:443")),
    };
    let more: Vec<_> = asked.iter().filter(|address| !allowed(address)).collect();
    assert!(more.is_empty(), "{panel}: got past the rules: {more:?}");

    // Another program may ask this port something, so once isn't yet the page's doing.
    let quiet = (0..4).any(|_| {
        app.wait(Duration::from_millis(300));
        https.take();
        attack_443(app, &page);
        app.wait(Duration::from_millis(1500));
        !https.take()
    });
    assert!(quiet, "{panel}: reached this Mac's port 443");
    let asked = net.take_asked();
    let more: Vec<_> = asked.iter().filter(|address| !allowed(address)).collect();
    assert!(more.is_empty(), "{panel}: got past the rules: {more:?}");

    works(app, net, &page, !hosts.is_empty());
}

/// What a page may do does work: its own files, and the sites it names.
fn works(app: &App, net: &Net, page: &WKWebView, sites: bool) {
    net.take_served();
    let found = js(
        app,
        page,
        r#"const image = (src) => tried(() => either(add("img", { src }), "onload", "onerror"));
        const status = (url) => tried(() => fetch(url).then((a) => a.status));
        return {
          "own file": await status("pic.svg"),
          "own image": await image("pic.svg"),
          "own worker": await tried(() => { new Worker("worker.js"); return "yes"; }),
          "site a": await status("https://a.named.test/x"),
          "site b": await status("https://b.named.test/x"),
          "site image": await image("https://a.named.test/pic.svg"),
          "site script": await tried(() =>
            either(add("script", { src: "https://a.named.test/code.js" }), "onload", "onerror")
              .then((said) => said === "yes" ? window.ran : said)),
          "site from a worker": await tried(() => new Promise((done) => {
            blobWorker(`fetch("https://a.named.test/w").then((a) => postMessage(a.status),
              (e) => postMessage("no"))`).onmessage = (e) => done(e.data);
          })),
          "site to site": await status("https://a.named.test/to?https%3A%2F%2Fb.named.test%2Fx"),
        };"#,
    );
    js(
        app,
        page,
        r#"try { new WebSocket("wss://a.named.test/socket"); } catch {}"#,
    );
    for (what, said) in found.as_object().expect("an object") {
        if what.starts_with("own") || sites {
            assert!(*said == "yes" || *said == 200, "{what}: {said}");
        } else {
            assert!(
                said.as_str().is_some_and(|s| s.starts_with("no")),
                "{what}: {said}"
            );
        }
    }
    let socket = "a.named.test socket /socket";
    if sites {
        assert!(app.until(|| net.has_served(socket)), "no WebSocket");
    } else {
        app.wait(Duration::from_millis(500));
        assert_eq!(net.take_served(), Vec::<String>::new());
    }
}

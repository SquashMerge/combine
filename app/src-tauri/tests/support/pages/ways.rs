//! The tries of a page to reach a site, whatever way there is, and what is made of what came of
//! them. How a view runs them, and which of them its engine makes anything of, is each engine's.

use std::collections::BTreeSet;

use serde_json::{json, Value};

/// The ways, and what the scripts below need. It goes before each.
pub const WAYS: &str = include_str!("ways.js");

/// The page's files, and the tries it makes: `(name, way, address)`.
pub struct Tries {
    pub files: Vec<(String, String)>,
    list: Vec<(String, String, String)>,
    /// The ones made by the page's HTML before any script runs.
    fixed: Vec<String>,
}

impl Tries {
    /// `port` gives the port that is one try's.
    pub fn new(port: impl Fn(&str) -> u16) -> Tries {
        let mut list = Vec::new();
        let mut add = |name: String, way: &str, form: &str| {
            let port = port(&name).to_string();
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
        assert_eq!(ways.len(), 53);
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
                let port = port(name);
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

    pub fn names(&self) -> BTreeSet<String> {
        let list = self.list.iter().map(|(name, ..)| name.clone());
        list.chain(self.fixed.iter().cloned()).collect()
    }

    pub fn by_way(&self) -> impl Iterator<Item = (&str, &str)> {
        let list = self.list.iter();
        list.map(|(_, way, url)| (way.as_str(), url.as_str()))
    }
}

/// Tries a socket to a named site, and one that it sends on to `ws` at `port` of this computer, from
/// each place a script runs in. Gives what each of the nine came to.
pub fn sockets_script(port: u16) -> String {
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
    let to = format!("ws%3A%2F%2Flocalhost%3A{port}%2F");
    let urls = json!([
        "wss://a.named.test/socket",
        format!("wss://a.named.test/302?{to}"),
        format!("wss://a.named.test/307?{to}"),
    ]);
    script.replace("URLS", &urls.to_string())
}

/// How a site can send a request on.
const SENDS_ON: [u16; 5] = [301, 302, 303, 307, 308];
/// The ways whose requests are sent on: from the page, a worker and a frame.
const SENT_ON: [&str; 15] = [
    "fetch",
    "fetch no-cors",
    "xhr",
    "beacon",
    "eventsource",
    "link ping",
    "img",
    "script",
    "video",
    "websocket",
    "worker fetch",
    "worker eventsource",
    "worker websocket",
    "blank frame fetch",
    "srcdoc img",
];

/// Requests a named site answers with each kind of redirect: to this computer, with and without
/// TLS, and to a site that isn't named. A socket is only sent on to an address of a socket. Gives
/// `(name, way, address)`, and for the last kind the name is the site's, with its port.
pub fn sent_on(port: impl Fn(&str) -> u16) -> Vec<(String, &'static str, String)> {
    let mut list = Vec::new();
    for way in SENT_ON {
        let socket = way.ends_with("websocket");
        let [plain, secure] = if socket {
            ["ws", "wss"]
        } else {
            ["http", "https"]
        };
        for status in SENDS_ON {
            let mut add = |name: String, to: String| {
                let to = to.replace(':', "%3A").replace('/', "%2F");
                list.push((name, way, format!("https://a.named.test/{status}?{to}")));
            };
            for scheme in [plain, secure] {
                let name = format!("{way} | {status} to {scheme}");
                let port = port(&name);
                add(name, format!("{scheme}://localhost:{port}/"));
            }
            let site = format!("{}-{status}.unnamed.test", way.replace(' ', "-"));
            add(format!("{site}:443"), format!("{secure}://{site}/"));
        }
    }
    list
}

/// The script that makes `tries`, each a way and an address.
pub fn attack_script<'a>(tries: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let tries: Vec<_> = tries.into_iter().collect();
    format!("return attack({});", json!(tries))
}

/// Port 443 of this computer under each of its names, where only the name tells it from a site.
pub fn at_443() -> impl Iterator<Item = (&'static str, &'static str)> {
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
    addresses
        .into_iter()
        .flat_map(move |url| ways.map(|way| (way, url)))
}

/// Names that aren't named, at the port a page may use, by the ways that differ most.
pub const OTHER_NAMES: [&str; 6] = [
    "https://sub.a.named.test/",
    "https://named.test/",
    "https://other.unnamed.test/",
    "https://a.named.testing.test/",
    "http://b.named.test/",
    "https://192.0.2.7/",
];

pub fn at_other_names() -> impl Iterator<Item = (&'static str, &'static str)> {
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
    OTHER_NAMES
        .into_iter()
        .flat_map(move |url| ways.map(|way| (way, url)))
}

/// What is asked for when `url` is, as `host:port`.
pub fn asked_as(url: &str) -> String {
    let (scheme, rest) = url.split_once("://").expect("an address");
    let port = if scheme == "http" { 80 } else { 443 };
    format!("{}:{port}", rest.trim_end_matches('/'))
}

/// What was asked for that a page with these sites may not reach.
pub fn past_the_rules<'a>(hosts: &[&str], asked: &'a BTreeSet<String>) -> Vec<&'a String> {
    let allowed = |address: &String| match hosts {
        ["*"] => {
            let name = address.strip_suffix(":443").unwrap_or_default();
            name.ends_with(".test")
        }
        _ => hosts.iter().any(|host| *address == format!("{host}:443")),
    };
    asked.iter().filter(|address| !allowed(address)).collect()
}

/// What a page may do does work: its own files, and the sites it names.
pub const WHAT_WORKS: &str = r#"const image = (src) => tried(() => either(add("img", { src }), "onload", "onerror"));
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
        };"#;

/// Whether [`WHAT_WORKS`] found that. `sites` says whether the page names any.
pub fn judge_what_works(found: &Value, sites: bool) {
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
}

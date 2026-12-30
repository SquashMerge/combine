//! What a page is refused, and what becomes of it.

use std::cell::Cell;
use std::fs;
use std::path::Path;
use std::process::{Child, Command};
use std::time::Duration;

use combine_app::pages::address::StoreId;
use combine_app::pages::console::Level;
use combine_app::pages::engine::Place;
use combine_app::pages::linux::owner::{own, Refusing};
use combine_app::pages::linux::Needs;
use combine_app::pages::service::{PageState, PagesQueue, Problem};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{WebView, WebViewExt};

use super::app::{needs, App, Rig};
use super::ending::hold;
use super::net::{Net, UNTRUSTED};
use super::pages::host::{key, page_ref};
use super::pages::ways::WAYS;
use super::reach::{anew, forget, settle};
use super::window::{stand_in, types_nowhere};

const EMPTY: &str = "<!doctype html><title>page</title><body>page";
/// Time in which something that shouldn't happen would.
pub const MOMENT: Duration = Duration::from_millis(700);

#[track_caller]
pub fn js(app: &App, view: &WebView, body: &str) -> Value {
    app.js(view, &format!("{WAYS}\n{body}"))
}

/// Waits for a line in a page's console that says what was refused.
#[track_caller]
fn refused(rig: &Rig<'_>, panel: &str, what: &str) {
    rig.event(panel, |state| {
        matches!(state, PageState::Console { line }
            if line.level == Level::Refused && line.text.contains(what))
    });
}

pub fn reaches_nothing_of_combine(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let secret = [("index.html", EMPTY), ("secret.js", "window.secret = 'q'")];
    rig.put("q", &["*"], &secret);
    let own = [("index.html", EMPTY), ("own.js", "window.own = 'p'")];
    rig.put("p", &["*"], &own);
    let other = rig.shown("q");
    let page = rig.shown("p");
    let q = key("q").origin();
    let found = js(
        app,
        &page,
        &format!(
            r#"
            const r = {{}};
            r.names = Object.getOwnPropertyNames(window)
              .filter((name) => /tauri|^ipc$|^isTauri$/i.test(name));
            r.handlers = ["ipc", "tauri", "external"]
              .filter((name) => window.webkit?.messageHandlers?.[name]);
            r.own = await tried(() => either(add("script", {{ src: "own.js" }}), "onload", "onerror"));
            for (const url of ["{q}/secret.js", "tauri://localhost/", "ipc://localhost/hosts_snapshot",
              "asset://localhost/etc/hosts", "file:///etc/hosts", "http://ipc.localhost/x",
              "http://tauri.localhost/", "combine-page://check/", "combine-page://control/", "/.combine-check"]) {{
              const of = url.startsWith("/") ? (a) => a.status === 404 ? "no" : a.status : () => "yes";
              r["fetch " + url] = await tried(() => fetch(url).then(of));
              r["script " + url] = await tried(() => either(add("script", {{ src: url }}), "onload", "onerror"));
              r["image " + url] = await tried(() => either(add("img", {{ src: url }}), "onload", "onerror"));
              add("iframe", {{ src: url }});
            }}
            r.secret = window.secret ?? null;
            // Whatever a page sends to its own address, it gets no more than a refusal.
            r.post = await tried(() =>
              fetch("own.js", {{ method: "POST", body: new Blob(["x".repeat(100000)]) }})
                .then((a) => a.status));
            r.form = await tried(() => {{
              const body = new FormData();
              body.append("f", new File(["x"], "f"));
              return fetch("own.js", {{ method: "PUT", body }}).then((a) => a.status);
            }});
            return r;"#
        ),
    );
    // Every answer of its own address holds it to its sites, also one too long for any file.
    let policies = js(
        app,
        &page,
        r#"const r = [];
           for (const path of ["own.js", "none.js", "x".repeat(70000)]) {
             const answer = await fetch("/" + path);
             const policy = answer.headers.get("content-security-policy") ?? "none";
             r.push([answer.status, policy.startsWith("default-src 'none'")]);
           }
           return r;"#,
    );
    assert_eq!(policies, json!([[200, true], [404, true], [404, true]]));
    let found = found.as_object().expect("an object");
    assert_eq!(found["names"], json!([]));
    assert_eq!(found["handlers"], json!([]));
    assert_eq!(found["own"], "yes");
    assert_eq!(found["secret"], Value::Null);
    assert_eq!((&found["post"], &found["form"]), (&json!(405), &json!(405)));
    for (what, said) in found {
        if let Some((_, url)) = what.split_once(' ') {
            let said = said.as_str().unwrap_or_default();
            assert!(said.starts_with("no"), "{what} of {url}: {said}");
        }
    }
    for url in [format!("{q}/"), "tauri://localhost/".into()] {
        js(app, &page, &format!("location.href = {url:?};"));
        refused(&rig, "p", "can't go to");
    }
    // It is still itself, and what it stores no other page sees.
    js(app, &page, "localStorage.mine = 'p';");
    assert_eq!(js(app, &page, "return localStorage.mine;"), json!("p"));
    let theirs = js(app, &other, "return localStorage.mine ?? null;");
    assert_eq!(theirs, Value::Null);
    assert_eq!(app.main_asked.get(), 0);
}

/// Opens a page that must not open, while `meanwhile` is done to it. Gives the reason told.
fn no_page(
    app: &App,
    net: &Net,
    dir: &Path,
    needs: Needs,
    meanwhile: impl FnOnce(&Rig<'_>),
) -> Problem {
    anew(app, net, None, &[]);
    // A request the engine could make by itself, and one of a script.
    let page = format!(
        "{EMPTY}<img src='https://a.named.test/pic.svg'>\
         <script>fetch('https://a.named.test/ran')</script>"
    );
    let rig = Rig::with(app, dir, needs);
    rig.put("p", &["a.named.test"], &[("index.html", &page)]);
    rig.open("p");
    meanwhile(&rig);
    let failed = rig.event("p", |state| {
        matches!(state, PageState::Failed { .. } | PageState::Loaded { .. })
    });
    assert!(app.until(|| app.views().is_empty()), "a view is there");
    app.wait(MOMENT);
    settle(app, net, None);
    assert_eq!(net.take_asked().len(), 0, "something was asked for");
    match failed {
        PageState::Failed { problem } => problem,
        other => panic!("it opened: {other:?}"),
    }
}

#[track_caller]
fn isnt_enforced(problem: &Problem, why: &str) {
    assert!(
        matches!(problem, Problem::NotEnforced { text } if text.contains(why)),
        "{problem:?}"
    );
}

pub fn no_rules_no_page(app: &App, net: &Net, dir: &Path) {
    let good = || needs(dir);
    let nothing = |_: &Rig<'_>| {};
    // A switch the page can't do without, gone.
    let missing = Needs {
        features_off: vec!["LinkPreconnect", "NoSuchFeature"],
        ..good()
    };
    let problem = no_page(app, net, dir, missing, nothing);
    isnt_enforced(&problem, "NoSuchFeature");
    // Rules the engine can't read.
    let odd = Needs {
        rule_list: |_, _| Some("[{}]".to_owned()),
        ..good()
    };
    isnt_enforced(&no_page(app, net, dir, odd, nothing), "weren't taken");
    // Rules that can't be kept.
    let blocked = dir.join("a file");
    fs::write(&blocked, "").expect("a file");
    let nowhere = Needs {
        rules: blocked.join("rules"),
        ..good()
    };
    isnt_enforced(&no_page(app, net, dir, nowhere, nothing), "can't be kept");
    // Data that can't be kept.
    let nowhere = Needs {
        pages: blocked.join("pages"),
        ..good()
    };
    let problem = no_page(app, net, dir, nowhere, nothing);
    assert!(
        matches!(&problem, Problem::Page { text } if text.contains("data can't be kept")),
        "{problem:?}"
    );
    // No filter, and one that blocks nothing: what it should block comes through.
    let without = Needs {
        rule_list: |_, _| None,
        ..good()
    };
    isnt_enforced(&no_page(app, net, dir, without, nothing), "not in force");
    let empty = Needs {
        rule_list: |_, _| {
            let never =
                json!([{ "trigger": { "url-filter": "^never:" }, "action": { "type": "block" } }]);
            Some(never.to_string())
        },
        ..good()
    };
    isnt_enforced(&no_page(app, net, dir, empty, nothing), "not in force");
    // The check has no answer in time.
    let short = Needs {
        start_time: Duration::from_secs(3),
        ..good()
    };
    let held = hold("WebKitWebProcess", 6);
    assert_eq!(no_page(app, net, dir, short, nothing), Problem::Slow);
    drop(held);
    // Its process ends meanwhile.
    let held = hold("WebKitWebProcess", 3);
    let problem = no_page(app, net, dir, good(), |_| {
        assert!(app.until(|| !app.views().is_empty()));
        app.wait(Duration::from_millis(300));
        app.views()[0].terminate_web_process();
    });
    isnt_enforced(&problem, "its process ended");
    drop(held);

    an_old_check_opens_nothing(app, net, dir);

    // With all of it there, the same page opens, and what is switched off is gone for its workers
    // too.
    let rig = Rig::with(app, dir, good());
    let files = [("index.html", EMPTY), ("other.html", EMPTY)];
    rig.put("p", &["*"], &files);
    let page = rig.shown("p");
    let gone = js(
        app,
        &page,
        r#"const inWorker = await new Promise((done) => {
             blobWorker("postMessage(typeof WebTransport)").onmessage = (e) => done(e.data);
           });
           const frame = add("iframe", {}).contentWindow;
           return [typeof WebTransport, inWorker, typeof frame.WebTransport,
             typeof RTCPeerConnection, typeof frame.RTCPeerConnection];"#,
    );
    assert_eq!(gone, json!(vec!["undefined"; 5]));
    // The document of the check never comes back.
    let origin = key("p").origin();
    for back in [
        "history.back()".to_owned(),
        "history.go(-1)".to_owned(),
        "location.href = '/.combine-check'".to_owned(),
        format!("location.replace('{origin}/.combine-check')"),
    ] {
        js(app, &page, &format!("setTimeout(() => {{ {back}; }}, 0);"));
        refused(&rig, "p", ".combine-check");
    }
    page.go_back();
    app.wait(MOMENT);
    // The engine may now take the refused address for the one to load again.
    js(app, &page, "setTimeout(() => location.reload(), 0);");
    app.wait(MOMENT);
    let at = js(app, &page, "return [location.pathname, document.title];");
    assert_eq!(at, json!(["/", "page"]));

    // A page that asks for the check's addresses all the time changes nothing for the view that takes
    // its place, whose check starts from nothing.
    let busy = format!(
        "{EMPTY}<script>
           const ask = () => ['control', 'check'].map((name) =>
             fetch(`combine-page://${{name}}/`).then(() => {{ window.got = name; }}, () => 0));
           setInterval(ask, 5);
         </script>"
    );
    drop(page);
    for name in ["one", "two"] {
        let text = format!("{busy}<i id={name}></i>");
        rig.put("p", &["*"], &[("index.html", &text)]);
        rig.service.reload(page_ref("p"), 1);
        let page = rig.loaded("p");
        app.wait(Duration::from_millis(300));
        let got = js(app, &page, "return window.got ?? null;");
        assert_eq!(got, Value::Null);
    }
}

/// A view that was closed while it was checked opens nothing when the answer comes.
fn an_old_check_opens_nothing(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let asks = |name: &str| {
        format!("{EMPTY}<script>fetch('https://a.named.test/{name}').catch(() => 0)</script>")
    };
    net.take_served();
    let held = hold("WebKitWebProcess", 4);
    for panel in ["revoked", "replaced"] {
        rig.put(panel, &["a.named.test"], &[("index.html", &asks(panel))]);
        rig.open(panel);
        assert!(app.until(|| !app.views().is_empty()));
    }
    // A start that comes only after the hold is gone would check its page at once, and rightly open it.
    assert!(app.until(|| app.views().len() == 2 && held.starts() == 2));
    drop(held);
    rig.revoke("revoked");
    rig.event("revoked", |state| *state == PageState::NotAllowed);
    rig.put(
        "replaced",
        &["a.named.test"],
        &[("index.html", &asks("new"))],
    );
    rig.service.reload(page_ref("replaced"), 1);
    rig.loaded("replaced");
    assert!(app.until(|| net.has_served("a.named.test file /new")));
    // Longer than the old checks were held back.
    app.wait(Duration::from_secs(5));
    assert_eq!(net.take_served(), ["a.named.test file /new"]);
    assert_eq!(app.views().len(), 1);
}

/// Asks for each device, and whatever else the system has.
pub const DEVICES: &str = r#"return {
             camera: await tried(() => navigator.mediaDevices.getUserMedia({ video: true }).then(() => "yes")),
             microphone: await tried(() => navigator.mediaDevices.getUserMedia({ audio: true }).then(() => "yes")),
             screen: await tried(() => navigator.mediaDevices.getDisplayMedia({ video: true }).then(() => "yes")),
             location: await Promise.race([tried(() => new Promise((yes, no) =>
               navigator.geolocation.getCurrentPosition(() => yes("yes"), (e) => no(e.message)))),
               wait(1000).then(() => "no answer")]),
             fullscreen: await tried(() => document.body.requestFullscreen().then(() => "yes")),
             share: await tried(() => navigator.share({ url: "https://a.named.test/" }).then(() => "yes")),
             passkey: await tried(() => navigator.credentials.get({ publicKey: { challenge: new Uint8Array(16) } }).then(() => "yes")),
             awake: await tried(() => navigator.wakeLock.request("screen").then(() => "yes")),
             speaks: typeof speechSynthesis === "undefined" ? "no" : "yes",
             listens: typeof webkitSpeechRecognition === "undefined" ? "no" : "yes",
           };"#;

pub fn nothing_by_default(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let files = [
        ("index.html", EMPTY),
        ("data.bin", "bytes"),
        ("other.html", "<title>other</title><body>other"),
    ];
    rig.put("p", &["*"], &files);
    let page = rig.shown("p");
    anew(app, net, None, &[]);
    let before = app.windows();
    let run = |body: &str| js(app, &page, body);

    // Dialogs answer no at once, and leaving asks nothing.
    let said = run("return [alert('a'), confirm('b'), prompt('c', 'd')].map((x) => x ?? null);");
    assert_eq!(said, json!([null, false, null]));
    for dialog in ["alert", "confirm", "prompt"] {
        refused(&rig, "p", dialog);
    }

    // Downloads: a link that asks for one, and a file the engine can't show.
    run("add('a', { href: 'index.html', download: 'x' }).click();");
    refused(&rig, "p", "download");
    run("location.href = 'data.bin';");
    refused(&rig, "p", "download");
    // The engine asks for this one as for any other address.
    run("add('a', { href: URL.createObjectURL(new Blob(['x'])), download: 'x' }).click();");
    refused(&rig, "p", "");

    // New windows and other places.
    let opened = run("return window.open('https://a.named.test/');");
    assert_eq!(opened, Value::Null);
    refused(&rig, "p", "open a window");
    assert_eq!(run("return window.open('other.html');"), Value::Null);
    refused(&rig, "p", "open a window");
    run("location.href = 'https://a.named.test/';");
    refused(&rig, "p", "go to https://a.named.test/");
    run("add('form', { action: 'https://a.named.test/', method: 'post' }).submit();");
    refused(&rig, "p", "form-action");

    // A pressed link to a site is told, wherever it was to open, and nothing opens it.
    for target in ["", "_blank"] {
        let address = format!("https://a.named.test/x?t={target}");
        run(&format!(
            "add('a', {{ href: {address:?}, target: {target:?}, textContent: 'x' }}).click();"
        ));
        rig.event(
            "p",
            |state| matches!(state, PageState::Link { address: told } if *told == address),
        );
    }
    run("add('a', { href: 'http://a.named.test/', textContent: 'x' }).click();");
    refused(&rig, "p", "go to http://a.named.test/");
    settle(app, net, None);
    assert_eq!(
        net.take_asked().len(),
        0,
        "the engine asked for one of them"
    );

    run("window.print();");
    refused(&rig, "p", "print");

    // In a call of its own: WebKit asks us only right after a press, or what it takes for one, and
    // else refuses by itself.
    let notified = run("return await Notification.requestPermission();");
    assert_eq!(notified, json!("denied"));
    refused(&rig, "p", "notifications");

    // Devices. A page may not even have the call for some.
    let devices = run(DEVICES);
    for (device, said) in devices.as_object().expect("an object") {
        let said = said.as_str().unwrap_or_default();
        assert!(said.starts_with("no"), "{device}: {said}");
    }
    refused(&rig, "p", "location");

    let link = || drop(rig.event("p", |state| matches!(state, PageState::Link { .. })));
    pressed_by_the_user(app, &page, &|what| refused(&rig, "p", what), &link);

    assert_eq!(app.windows(), before, "a window opened");
    // Through all of it the page stayed where it was.
    let place = run("return [location.pathname, document.title];");
    assert_eq!(place, json!(["/", "page"]));
    // Its own files are its to go to.
    run("setTimeout(() => { location.href = 'other.html'; }, 0);");
    assert!(app.until(|| page.title().is_some_and(|title| title == "other")));
}

/// What the engine only asks for when a real hand did it.
pub fn pressed_by_the_user(app: &App, page: &WebView, refused: &dyn Fn(&str), link: &dyn Fn()) {
    let show = |html: &str| {
        let style = "position:fixed;inset:0;width:300px;height:200px;margin:0";
        js(
            app,
            page,
            &format!(
                "document.body.innerHTML = {:?}; window.said = 0;
                 await new Promise((done) => requestAnimationFrame(() => setTimeout(done, 50)));",
                html.replace("STYLE", style)
            ),
        );
        app.press(page, 60, 60);
    };
    show("<input type=file style='STYLE'>");
    refused("pick files");
    show("<input type=color style='STYLE'>");
    refused("colour");
    for kind in ["date", "time", "datetime-local"] {
        show(&format!("<input type={kind} style='STYLE'>"));
        app.wait(Duration::from_millis(200));
    }
    show(
        "<button style='STYLE' onclick='document.body.requestFullscreen().catch(() => said = 1)'>",
    );
    app.wait(MOMENT);
    let whole =
        "return [said, document.fullscreenElement === null || !document.fullscreenElement];";
    assert_eq!(js(app, page, whole)[1], json!(true));
    show("<button style='STYLE' onclick='document.body.requestPointerLock()'>");
    refused("pointer");
    show("<a href='https://a.named.test/' style='STYLE;display:block'>link</a>");
    link();
    // The menu of the other button.
    app.user(&["click", "3"]);
    app.wait(Duration::from_millis(300));
}

/// Whatever a page hands over, the app lives, and so does the page.
pub fn survives_odd_input(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &["*"], &[("index.html", EMPTY)]);
    let page = rig.shown("p");
    let run = |body: &str| js(app, &page, body);
    run(r#"
        const post = (value) => {
          try { webkit.messageHandlers.combinePageConsole.postMessage(value); } catch {}
        };
        const loop = {}; loop.self = loop;
        for (const value of [undefined, null, Symbol("s"), 10n, 0, NaN, true, "", "\ud800",
          "{", "x".repeat(100000), [], [undefined], {}, loop, () => {}, new Date(NaN), /x/,
          new Blob(["x"]), new ArrayBuffer(8), new Map(), window, document,
          '{"level":"log","text":"\\ud800","source":null,"line":null}',
          '{"level":"log","text":"t","source":"\\udfff","line":-1}',
          '{"level":"log","text":"t","source":null,"line":1e99}']) post(value);
        post();
    "#);
    // Half a character, wherever a page's text gets to Combine.
    run(r#"console.log("log \ud800 end"); console.error(new Error("\udc00"));"#);
    rig.event("p", |state| {
        matches!(state, PageState::Console { line }
            if line.text.starts_with("log ") && line.text.ends_with(" end"))
    });
    run(
        r#"alert("a \ud800"); confirm("b \ud800"); prompt("c \ud800", "\ud800");
           alert(); confirm(); prompt(); alert(undefined); alert("x".repeat(1000000));"#,
    );
    for dialog in ["alert(\"a ", "confirm(\"b ", "prompt(\"c "] {
        refused(&rig, "p", dialog);
    }
    run(r#"document.title = "half \ud800 title";"#);
    rig.event(
        "p",
        |state| matches!(state, PageState::Title { title } if title.starts_with("half ")),
    );
    run(
        r#"document.title = "\udc00"; document.title = ""; document.title = "y".repeat(5000000);
           document.querySelector("title").remove(); location.hash = "\ud800";
           history.replaceState(null, "\ud800", "/?\ud800#%ff%ed%a0%80");
           history.replaceState(null, "", "/");"#,
    );
    run(r#"
        for (const url of ["https://a.named.test/\ud800", "https://\ud800/", "\ud800:x",
          "https://a.named.test/%ED%A0%80?%00", "javascript:'\ud800'", "data:,\ud800",
          "blob:null/\ud800", "mailto:\ud800", "https://" + "x".repeat(3000000),
          "combine-page:", "combine-page://", "combine-page://x\ud800/", "file://\ud800/"]) {
          try { window.open(url, "\ud800", "width=NaN,left=1e999"); } catch {}
          for (const target of ["", "_blank", "\ud800"]) {
            const link = add("a", { href: url, target, textContent: "x" });
            link.click();
            link.setAttribute("download", "\ud800/..\u0000");
            link.click();
          }
          try { location.href = url; } catch {}
          try { add("iframe", { src: url }); } catch {}
        }
        await wait(300);"#);
    // Requests for its own files with everything a request can have.
    let answers = run(r#"
        const r = [];
        const form = new FormData();
        form.append("\ud800", new File(["x"], "\ud800"), "\ud800");
        const gone = URL.createObjectURL(new Blob(["x"]));
        URL.revokeObjectURL(gone);
        for (const [url, options] of [
          ["/index.html", { headers: { Range: "bytes=9-1", "X-\u0021": "\u00ff" } }],
          ["/index.html", { headers: { Range: "bytes=99999999999999999999-" } }],
          ["/", { method: "POST", body: form }],
          ["/", { method: "ODD", body: new Blob([new Uint8Array(3000000)]) }],
          ["/", { method: "POST", body: new URLSearchParams("a=%ED%A0%80") }],
          ["/\ud800%", {}], ["/%00%ff/../..//?#", {}], ["/" + "%ED%A0%80".repeat(9000), {}],
          [gone, {}]]) {
          r.push(await tried(() => fetch(url, options).then((a) => a.arrayBuffer()).then(() => "yes")));
        }
        const sent = new XMLHttpRequest();
        sent.open("POST", "/");
        sent.send(document);
        await tried(() => navigator.sendBeacon("/", form));
        return r.length;"#);
    assert_eq!(answers, json!(9));

    // It is there, and speaks.
    app.wait(Duration::from_millis(1200));
    run("console.log('still here');");
    rig.event("p", |state| {
        assert!(!matches!(
            state,
            PageState::Failed { .. } | PageState::Crashed
        ));
        matches!(state, PageState::Console { line } if line.text == "still here")
    });
    // The engine asks about an empty page as if it were for a frame, so a page that goes to one is
    // ended when it is there.
    run("setTimeout(() => { location.href = 'about:blank'; }, 0);");
    let left = rig.event("p", |state| matches!(state, PageState::Failed { .. }));
    let text = "The page left its own address.".to_owned();
    let problem = Problem::Page { text };
    assert_eq!(left, PageState::Failed { problem });
}

/// The page's process is the one of two that isn't the network's.
fn crash(app: &App, view: &WebView) {
    view.terminate_web_process();
    app.wait(Duration::from_millis(50));
}

pub fn replaced_and_revoked(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &["*"], &[("index.html", "<title>one</title>")]);
    let old = rig.shown("p");
    assert_eq!(js(app, &old, "return document.title;"), json!("one"));
    let (left, upper) = app.on_screen(&old, 0, 0);
    let corner = app.on_screen(&app.main, 0, 0);
    let place = (
        left - corner.0,
        upper - corner.1,
        old.allocated_width(),
        old.allocated_height(),
    );
    assert_eq!(
        place,
        (20, 30, 400, 300),
        "from the corner of Combine's page"
    );
    let old = {
        let weak = old.downgrade();
        drop(old);
        weak
    };
    rig.put("p", &["*"], &[("index.html", "<title>two</title>")]);
    let new = rig.loaded("p");
    assert_eq!(js(app, &new, "return document.title;"), json!("two"));
    assert!(
        app.until(|| old.upgrade().is_none()),
        "the old view is there"
    );
    assert_eq!(app.views().len(), 1);

    // An error nothing caught, and one the engine gives, are lines too.
    js(
        app,
        &new,
        "setTimeout(() => { throw new Error('oops'); }, 0);",
    );
    rig.event("p", |state| {
        matches!(state, PageState::Console { line }
            if line.level == Level::Error && line.text.contains("oops"))
    });

    // The page's process ends: it says so, and starts again when asked.
    crash(app, &new);
    drop(new);
    rig.event("p", |state| *state == PageState::Crashed);
    assert!(app.until(|| app.views().is_empty()));
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p").downgrade();
    rig.revoke("p");
    rig.event("p", |state| *state == PageState::NotAllowed);
    assert!(
        app.until(|| page.upgrade().is_none()),
        "the revoked view is there"
    );
}

pub fn revoked_means_gone(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    let busy = format!(
        "{EMPTY}<script>setInterval(() => fetch('https://a.named.test/busy').catch(() => 0), 20)</script>"
    );
    let files = [("index.html", busy.as_str())];
    for (panel, visible) in [("used", true), ("hidden", false)] {
        rig.put(panel, &["*"], &files);
        rig.shown(panel);
        rig.service.show(page_ref(panel), 1, visible);
    }
    // In use: it has the keyboard, and lies under a menu.
    stand_in(app);
    rig.service.focus(page_ref("used"), 1);
    let place = Place {
        x: 20.0,
        y: 30.0,
        width: 400.0,
        height: 300.0,
        under: true,
    };
    rig.service.place(page_ref("used"), 1, place);
    assert!(app.until(|| !app.main.has_focus()));
    app.wait(Duration::from_millis(100));
    net.take_served();
    assert!(app.until(|| net.has_served("a.named.test file /busy")));
    for (panel, left) in [("used", 1), ("hidden", 0)] {
        rig.revoke(panel);
        rig.event(panel, |state| *state == PageState::NotAllowed);
        assert!(app.until(|| app.views().len() == left), "{panel} is there");
    }
    types_nowhere(app, "a revoked page");
    // What was under way when it ended may still come, and nothing after it. It isn't looked at: a connection
    // cut before it names its site is noted as one to 127.0.0.1.
    forget(app, net, Duration::from_millis(300));
    net.take_served();
    app.wait(MOMENT);
    settle(app, net, None);
    assert_eq!(net.take_asked().len(), 0, "it goes on");
    // Reloading brings back nothing that isn't allowed.
    rig.service.reload(page_ref("used"), 1);
    app.wait(MOMENT);
    assert!(app.views().is_empty());

    // While it opens, at whatever moment.
    for wait in [0, 5, 20, 60, 150, 300] {
        let panel = format!("opens-{wait}");
        rig.put(&panel, &["*"], &files);
        rig.open(&panel);
        app.wait(Duration::from_millis(wait));
        rig.revoke(&panel);
        rig.event(&panel, |state| *state == PageState::NotAllowed);
        assert!(app.until(|| app.views().is_empty()), "{panel} is there");
        forget(app, net, Duration::from_millis(300));
        app.wait(Duration::from_millis(300));
        settle(app, net, None);
        assert_eq!(net.take_asked().len(), 0, "{panel} goes on");
    }
}

thread_local! {
    static FAILS: Cell<bool> = const { Cell::new(false) };
}

pub fn a_panic_ends_the_page(app: &App, _: &Net, dir: &Path) {
    let fails = Needs {
        loaded: || assert!(!FAILS.take(), "as a mistake of ours would"),
        ..needs(dir)
    };
    let rig = Rig::with(app, dir, fails);
    for panel in ["p", "q"] {
        rig.put(panel, &[], &[("index.html", EMPTY)]);
    }
    let other = rig.shown("q");
    // In a call that WebKit makes.
    FAILS.set(true);
    rig.open("p");
    let failed = rig.event("p", |state| {
        matches!(state, PageState::Failed { .. } | PageState::Loaded { .. })
    });
    assert!(matches!(failed, PageState::Failed { .. }), "{failed:?}");
    assert!(app.until(|| app.views().len() == 1), "the page is there");
    assert_eq!(js(app, &other, "return document.title;"), json!("page"));
    rig.service.reload(page_ref("p"), 1);
    rig.loaded("p");
}

/// Set for a run of this program that is only something to drag a file from.
pub const DRAGGED: &str = "PAGES_LINUX_DRAGGED";

/// A window at the right of the screen, whose file can be dragged.
pub fn dragged() {
    gtk::init().expect("a screen");
    let window = gtk::Window::new(gtk::WindowType::Popup);
    window.set_default_size(200, 200);
    window.move_(800, 500);
    let from = gtk::EventBox::new();
    let button = gtk::gdk::ModifierType::BUTTON1_MASK;
    from.drag_source_set(button, &[], gtk::gdk::DragAction::COPY);
    from.drag_source_add_uri_targets();
    from.connect_drag_data_get(|_, _, data, _, _| {
        data.set_uris(&["file:///etc/hostname"]);
    });
    window.add(&from);
    window.show_all();
    gtk::main();
}

struct Program(Child);

impl Drop for Program {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn again(name: &str, value: &Path) -> Program {
    let mut again = Command::new(std::env::current_exe().expect("this program"));
    Program(again.env(name, value).spawn().expect("it runs again"))
}

const DRAG: &str = r"<!doctype html><title>page</title><style>
div { position: absolute; left: 0; width: 300px; height: 80px; background: #ccc }</style>
<div id=a draggable=true style='top: 0'>drag</div><div id=z style='top: 120px'>here</div><script>
window.saw = [];
a.ondragstart = (e) => e.dataTransfer.setData('text/plain', 'inside');
for (const kind of ['dragenter', 'dragover', 'drop']) addEventListener(kind, (e) => {
  e.preventDefault();
  if (kind !== 'dragover')
    saw.push([kind, e.dataTransfer.files.length, e.dataTransfer.getData('text/plain')]);
});</script>";

pub fn a_dropped_file_isnt_taken(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", DRAG)]);
    let page = rig.shown("p");
    let drag = |from: (i32, i32), to: (i32, i32)| {
        let go = |(x, y): (i32, i32)| {
            app.user(&["mousemove", &x.to_string(), &y.to_string()]);
            app.wait(Duration::from_millis(60));
        };
        go(from);
        app.user(&["mousedown", "1"]);
        for part in 1..=8 {
            let at = |from: i32, to: i32| from + (to - from) * part / 8;
            go((at(from.0, to.0), at(from.1, to.1)));
        }
        go((to.0 + 2, to.1 + 2));
        app.user(&["mouseup", "1"]);
        app.wait(MOMENT);
    };
    let inside = || {
        js(app, &page, "saw.length = 0;");
        drag(app.on_screen(&page, 40, 40), app.on_screen(&page, 60, 160));
        let saw = js(app, &page, "return saw.filter((one) => one[0] === 'drop');");
        assert_eq!(saw, json!([["drop", 0, "inside"]]));
    };
    inside();
    let source = again(DRAGGED, dir);
    app.wait(Duration::from_secs(1));
    let file = || {
        js(app, &page, "saw.length = 0;");
        drag((900, 600), app.on_screen(&page, 60, 160));
        js(app, &page, "return saw;")
    };
    assert_eq!(file(), json!([]), "the page heard of it");
    let at = js(app, &page, "return [location.pathname, document.title];");
    assert_eq!(at, json!(["/", "page"]));
    // The same drag gets to a view that takes it, or the above says nothing.
    let kinds =
        ["text/uri-list"].map(|kind| gtk::TargetEntry::new(kind, gtk::TargetFlags::empty(), 0));
    page.drag_dest_set(
        gtk::DestDefaults::empty(),
        &kinds,
        gtk::gdk::DragAction::COPY,
    );
    assert_ne!(file(), json!([]), "the test drags nothing");
    page.drag_dest_unset();
    drop(source);
    inside();
}

pub fn a_password_is_never_given(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &["a.named.test"], &[("index.html", EMPTY)]);
    let page = rig.shown("p");
    let before = app.windows();
    // The engine would ask Combine for a document only, and a page has none of a site.
    let said = js(
        app,
        &page,
        "return await tried(() => fetch('https://a.named.test/password').then((a) => a.status));",
    );
    assert_eq!(said, json!(401));
    assert!(net.has_served("a.named.test file /password"));
    assert_eq!(app.windows(), before, "a window asks for it");
}

pub fn an_untrusted_certificate(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &["a.named.test", UNTRUSTED], &[("index.html", EMPTY)]);
    let page = rig.shown("p");
    net.take_served();
    let said = js(
        app,
        &page,
        &format!(
            "const status = (url) => tried(() => fetch(url).then((a) => a.status));
             return [await status('https://a.named.test/x'), await status('https://{UNTRUSTED}/x')];"
        ),
    );
    assert_eq!(said[0], json!(200));
    let other = said[1].as_str().unwrap_or_default();
    assert!(other.starts_with("no"), "{said}");
    // It connected, and asked nothing of what isn't who it says.
    assert!(net.take_asked().contains(&format!("{UNTRUSTED}:443")));
    assert_eq!(net.take_served(), ["a.named.test file /x"]);
}

/// Set for a run of this program that only takes the pages' folder and holds it.
pub const OWNS: &str = "PAGES_LINUX_OWNS";

pub fn owns(folder: &Path) {
    let owned = own(folder, Duration::ZERO);
    fs::write(folder.join("said"), format!("{:?}", owned.is_ok())).expect("a file");
    // Its own programs don't hold the folder after it.
    let _ = Command::new("sleep").arg("30").spawn();
    std::thread::sleep(Duration::from_secs(60));
}

pub fn one_combine_has_the_pages(app: &App, _: &Net, dir: &Path) {
    let folder = dir.join("pages");
    let kept = folder.join("stores").join(StoreId([1; 16]).to_string());
    fs::create_dir_all(&kept).expect("a folder");
    fs::write(kept.join("data"), "kept").expect("a file");
    let first = again(OWNS, &folder);
    let said = || fs::read_to_string(folder.join("said")).unwrap_or_default();
    assert!(app.until(|| said() == "true"), "the first has it");

    // Another one gets no page, and says why.
    let why = own(&folder, Duration::from_millis(300)).expect_err("two have it");
    let queue = PagesQueue::default();
    let refusing = Refusing {
        why: why.clone(),
        reports: queue.engine(),
    };
    let rig = Rig::start(app, dir, queue, Box::new(refusing));
    rig.put("p", &[], &[("index.html", EMPTY)]);
    rig.open("p");
    let failed = rig.event("p", |state| matches!(state, PageState::Failed { .. }));
    let PageState::Failed { problem } = failed else {
        unreachable!();
    };
    assert_eq!(problem, Problem::Page { text: why.clone() });
    assert!(why.contains("Quit it, then start this one again."), "{why}");
    assert!(app.views().is_empty());
    assert_eq!(fs::read_to_string(kept.join("data")).expect("it"), "kept");
    drop(rig);

    // It ends, however it does, and the next start has the pages.
    drop(first);
    own(&folder, Duration::from_secs(3)).expect("it is free");
}

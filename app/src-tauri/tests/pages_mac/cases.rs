//! What a page is refused, and what becomes of its data.

use std::path::Path;
use std::process::Command;

use block2::RcBlock;
use combine_app::pages::address::StoreId;
use combine_app::pages::console::Level;
use combine_app::pages::engine::NotSupported;
use combine_app::pages::mac::Needs;
use combine_app::pages::service::{FromHost, PageState, Problem};
use objc2::rc::{autoreleasepool, Retained, Weak};
use objc2::runtime::{AnyClass, AnyObject, Bool};
use objc2::{class, define_class, msg_send, sel, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSPoint, NSString, NSURL};
use objc2_web_kit::WKWebView;
use serde_json::{json, Value};

use super::app::{key, page_ref, rules_dir, store, App, Rig};

const EMPTY: &str = "<!doctype html><title>page</title><body>page";
const WAYS: &str = include_str!("ways.js");

fn js(app: &App, view: &WKWebView, body: &str) -> Value {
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

pub fn reaches_nothing_of_combine(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let secret = [("index.html", EMPTY), ("secret.js", "window.secret = 'q'")];
    rig.put("q", &["*"], &secret);
    rig.put(
        "p",
        &["*"],
        &[("index.html", EMPTY), ("own.js", "window.own = 'p'")],
    );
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
            let handlers = [];
            for (const name of ["ipc", "tauri", "external"]) {{
              if (window.webkit?.messageHandlers?.[name]) handlers.push(name);
            }}
            r.handlers = handlers;
            r.own = await tried(() => either(add("script", {{ src: "own.js" }}), "onload", "onerror"));
            for (const url of ["{q}/secret.js", "tauri://localhost/", "ipc://localhost/hosts_snapshot",
              "asset://localhost/etc/hosts", "file:///etc/hosts", "http://ipc.localhost/x",
              "http://tauri.localhost/"]) {{
              r["fetch " + url] = await tried(() => fetch(url).then(() => "yes"));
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
    // The engine itself refuses this one, without asking.
    js(app, &page, "location.href = 'file:///etc/hosts';");
    for url in [format!("{q}/"), "tauri://localhost/".into()] {
        js(app, &page, &format!("location.href = {url:?};"));
        refused(&rig, "p", "can't go to");
    }
    // It is still itself, and what it stores no other page sees.
    js(
        app,
        &page,
        "localStorage.mine = 'p'; document.title = 'still here';",
    );
    rig.event("p", |state| {
        *state
            == PageState::Title {
                title: "still here".into(),
            }
    });
    assert_eq!(
        js(app, &other, "return localStorage.mine ?? null;"),
        Value::Null
    );
    assert_eq!(app.main_asked.load(std::sync::atomic::Ordering::Relaxed), 0);
}

pub fn no_rules_no_page(app: &App, dir: &Path) {
    let files = [("index.html", EMPTY)];
    let failure = |needs: Needs| {
        let rig = Rig::with(app, dir, needs);
        rig.put("p", &["a.named.test"], &files);
        rig.open("p");
        let failed = rig.event("p", |state| matches!(state, PageState::Failed { .. }));
        assert!(app.views().is_empty(), "a view was made");
        match failed {
            PageState::Failed { problem } => problem,
            _ => unreachable!(),
        }
    };
    let good = || Needs::new(rules_dir(dir));
    // Each switch the page can't do without, gone.
    for feature in good().features_off {
        let missing = "NoSuchFeatureEnabled";
        let features_off =
            good()
                .features_off
                .into_iter()
                .map(|name| if name == feature { missing } else { name });
        let needs = Needs {
            features_off: features_off.collect(),
            ..good()
        };
        let problem = failure(needs);
        assert!(
            matches!(&problem, Problem::NotEnforced { text } if text.contains(missing)),
            "{problem:?}"
        );
    }
    // Rules that can't be kept.
    let blocked = dir.join("a file");
    std::fs::write(&blocked, "").expect("a file");
    let problem = failure(Needs {
        rules: blocked.join("rules"),
        ..good()
    });
    assert!(
        matches!(problem, Problem::NotEnforced { .. }),
        "{problem:?}"
    );
    // A macOS before the one needed.
    let problem = failure(Needs {
        system: 1000,
        ..good()
    });
    let Problem::NotSupported {
        why: NotSupported::System { needs: 1000, has },
    } = problem
    else {
        panic!("{problem:?}");
    };
    assert!(has >= 14);
    // With all of it there, the same page opens, and what is switched off is gone for its
    // workers too.
    let rig = Rig::with(app, dir, good());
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
}

struct DragIvars(Retained<AnyObject>);

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[ivars = DragIvars]
    struct Drag;

    unsafe impl NSObjectProtocol for Drag {}

    /// What a view asks of a drag, as far as it asks.
    impl Drag {
        #[unsafe(method_id(draggingPasteboard))]
        fn board(&self) -> Retained<AnyObject> {
            self.ivars().0.clone()
        }
        #[unsafe(method(draggingLocation))]
        fn location(&self) -> NSPoint {
            NSPoint::new(50.0, 50.0)
        }
        #[unsafe(method(draggingSourceOperationMask))]
        fn mask(&self) -> usize {
            1
        }
        #[unsafe(method(draggingSource))]
        fn source(&self) -> *const AnyObject {
            std::ptr::null()
        }
        #[unsafe(method(draggingDestinationWindow))]
        fn window(&self) -> *const AnyObject {
            std::ptr::null()
        }
        #[unsafe(method(draggingSequenceNumber))]
        fn number(&self) -> isize {
            1
        }
        #[unsafe(method(numberOfValidItemsForDrop))]
        fn items(&self) -> isize {
            1
        }
        #[unsafe(method(setNumberOfValidItemsForDrop:))]
        fn set_items(&self, _: isize) {}
        #[unsafe(method(setAnimatesToDestination:))]
        fn set_animates(&self, _: Bool) {}
        #[unsafe(method(draggingFormation))]
        fn formation(&self) -> isize {
            0
        }
        #[unsafe(method(animatesToDestination))]
        fn animates(&self) -> Bool {
            Bool::NO
        }
        #[unsafe(method(springLoadingHighlight))]
        fn highlight(&self) -> isize {
            0
        }
        #[unsafe(method(resetSpringLoading))]
        fn reset(&self) {}
        #[unsafe(method(draggedImage))]
        fn image(&self) -> *const AnyObject {
            std::ptr::null()
        }
        #[unsafe(method(draggedImageLocation))]
        fn image_location(&self) -> NSPoint {
            NSPoint::new(50.0, 50.0)
        }
        #[unsafe(method(setDraggingFormation:))]
        fn set_formation(&self, _: isize) {}
        #[unsafe(method(enumerateDraggingItemsWithOptions:forView:classes:searchOptions:usingBlock:))]
        fn each(
            &self,
            _: usize,
            _: *const AnyObject,
            _: *const AnyObject,
            _: *const AnyObject,
            _: *const AnyObject,
        ) {
        }
    }
);

/// Drops a file on a view, as AppKit does, from a pasteboard of the test's own. Gives whether
/// the view says it dealt with it.
fn drop_file(view: &WKWebView, mtm: MainThreadMarker) -> bool {
    drop_url(view, "file:///etc/hosts", mtm)
}

fn drop_url(view: &WKWebView, url: &str, mtm: MainThreadMarker) -> bool {
    // SAFETY: AppKit's calls with the types they take.
    unsafe {
        let board: Retained<AnyObject> = msg_send![class!(NSPasteboard), pasteboardWithUniqueName];
        let url = NSURL::URLWithString(&NSString::from_str(url)).expect("an address");
        let list = objc2_foundation::NSArray::from_retained_slice(&[url]);
        let written: bool = msg_send![&*board, writeObjects: &*list];
        assert!(written);
        let drag = Drag::alloc(mtm).set_ivars(DragIvars(board.clone()));
        let drag: Retained<Drag> = msg_send![super(drag), init];
        let _: usize = msg_send![view, draggingEntered: &*drag];
        let _: usize = msg_send![view, draggingUpdated: &*drag];
        let done: Bool = msg_send![view, performDragOperation: &*drag];
        let _: () = msg_send![&*board, releaseGlobally];
        done.as_bool()
    }
}

pub fn nothing_by_default(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    let files = [
        ("index.html", EMPTY),
        ("data.bin", "bytes"),
        ("other.html", "<title>other</title><body>other"),
    ];
    rig.put("p", &["*"], &files);
    let page = rig.shown("p");
    let windows = || {
        let app = objc2_app_kit::NSApplication::sharedApplication(app.mtm);
        app.windows().len()
    };
    let before = windows();
    let run = |body: &str| js(app, &page, body);

    // Dialogs answer no at once, and leaving asks nothing.
    let said = run("return [alert('a'), confirm('b'), prompt('c', 'd')].map((x) => x ?? null);");
    assert_eq!(said, json!([null, false, null]));
    for dialog in ["alert", "confirm", "prompt"] {
        refused(&rig, "p", dialog);
    }

    // Downloads: a link that asks for one, a file the engine can't show, and a blob.
    run("add('a', { href: 'index.html', download: 'x' }).click();");
    refused(&rig, "p", "download");
    run("location.href = 'data.bin';");
    refused(&rig, "p", "download");
    run("add('a', { href: URL.createObjectURL(new Blob(['x'])), download: 'x' }).click();");
    refused(&rig, "p", "download");

    // New windows and other places.
    assert_eq!(
        run("return window.open('https://a.named.test/');"),
        Value::Null
    );
    refused(&rig, "p", "open a window");
    assert_eq!(run("return window.open('other.html');"), Value::Null);
    refused(&rig, "p", "open a window");
    run("location.href = 'https://a.named.test/';");
    refused(&rig, "p", "go to https://a.named.test/");
    run("add('form', { action: 'https://a.named.test/', method: 'post' }).submit();");
    refused(&rig, "p", "form-action");

    // A pressed link to a site is told, wherever it was to open, and nothing opens it. The proxy
    // would have been asked; there is none here, so no name may be looked up either.
    for target in ["", "_blank"] {
        let address = format!("https://a.named.test/x?t={target}");
        run(&format!(
            "add('a', {{ href: {address:?}, target: {target:?}, textContent: 'x' }}).click();"
        ));
        rig.event("p", |state| {
            *state
                == PageState::Link {
                    address: address.clone(),
                }
        });
    }
    run("add('a', { href: 'http://a.named.test/', textContent: 'x' }).click();");
    refused(&rig, "p", "go to http://a.named.test/");

    // Files: a picker, and a drop.
    run("add('input', { type: 'file' }).click();");
    refused(&rig, "p", "pick files");
    run("window.dropped = 0;
         for (const kind of ['dragenter', 'dragover', 'drop']) {
           addEventListener(kind, (e) => { e.preventDefault(); window.dropped++; }, true);
         }");
    assert!(
        autoreleasepool(|_| drop_file(&page, app.mtm)),
        "the drop went on to the page"
    );
    refused(&rig, "p", "dropped");
    assert_eq!(run("await wait(100); return window.dropped;"), 0);

    run("window.print();");
    refused(&rig, "p", "print");

    // Devices. A page may not even have the call for some.
    let devices = run(r#"return {
             camera: await tried(() => navigator.mediaDevices.getUserMedia({ video: true }).then(() => "yes")),
             microphone: await tried(() => navigator.mediaDevices.getUserMedia({ audio: true }).then(() => "yes")),
             screen: await tried(() => navigator.mediaDevices.getDisplayMedia({ video: true }).then(() => "yes")),
             location: await Promise.race([tried(() => new Promise((yes, no) =>
               navigator.geolocation.getCurrentPosition(() => yes("yes"), (e) => no(e.message)))),
               wait(1000).then(() => "no answer")]),
             notifications: await tried(() => Notification.requestPermission().then((x) => x === "granted" ? "yes" : "no")),
             fullscreen: await tried(() => document.body.requestFullscreen().then(() => "yes")),
             share: await tried(() => navigator.share({ url: "https://a.named.test/" }).then(() => "yes")),
             passkey: await tried(() => navigator.credentials.get({ publicKey: { challenge: new Uint8Array(16) } }).then(() => "yes")),
             picture: await tried(() => add("video", {}).requestPictureInPicture().then(() => "yes")),
             awake: await tried(() => navigator.wakeLock.request("screen").then(() => "yes")),
           };"#);
    for (device, said) in devices.as_object().expect("an object") {
        let said = said.as_str().unwrap_or_default();
        assert!(said.starts_with("no"), "{device}: {said}");
    }
    autoreleasepool(|_| asked_directly(&rig, &page));

    assert_eq!(windows(), before, "a window opened");
    // Through all of it the page stayed where it was.
    let place = run("return [location.pathname, document.title];");
    assert_eq!(place, json!(["/", "page"]));
    // Its own files are its to go to.
    run("location.href = 'other.html';");
    rig.event("p", |state| {
        *state
            == PageState::Title {
                title: "other".into(),
            }
    });
}

/// Asks the page's delegate what WebKit asks it, for what a page in a test can't bring WebKit to
/// ask: that takes a camera, or a macOS that lets this program have the location.
fn asked_directly(rig: &Rig<'_>, page: &WKWebView) {
    use std::cell::Cell;
    use std::rc::Rc;
    let answers: Rc<Cell<Option<isize>>> = Rc::default();
    // SAFETY: the calls WebKit makes of a UI delegate, with its types; the delegate reads neither
    // the origin nor the frame.
    unsafe {
        let delegate: Retained<AnyObject> = msg_send![page, UIDelegate];
        let thing = NSObject::new();
        let given = Rc::clone(&answers);
        let decide = RcBlock::new(move |decision: isize| given.set(Some(decision)));
        let given = Rc::clone(&answers);
        let allow = RcBlock::new(move |yes: Bool| given.set(Some(isize::from(yes.as_bool()))));
        // `WKPermissionDecisionDeny` is 2; the private calls' no is 0.
        for (kind, what) in [(0isize, "camera"), (1, "microphone"), (2, "camera or the")] {
            let _: () = msg_send![&*delegate, webView: page, requestMediaCapturePermissionForOrigin: &*thing,
                initiatedByFrame: &*thing, type: kind, decisionHandler: &*decide];
            assert_eq!(answers.take(), Some(2));
            refused(rig, "p", what);
        }
        let _: () = msg_send![&*delegate, _webView: page, requestGeolocationPermissionForOrigin: &*thing,
            initiatedByFrame: &*thing, decisionHandler: &*decide];
        assert_eq!(answers.take(), Some(2));
        refused(rig, "p", "location");
        let _: () = msg_send![&*delegate, _webView: page, requestGeolocationPermissionForFrame: &*thing,
            decisionHandler: &*allow];
        assert_eq!(answers.take(), Some(0));
        refused(rig, "p", "location");
        let _: () = msg_send![&*delegate, _webView: page, requestNotificationPermissionForSecurityOrigin: &*thing,
            decisionHandler: &*allow];
        assert_eq!(answers.take(), Some(0));
        refused(rig, "p", "notifications");
        let _: () = msg_send![&*delegate, _webView: page, requestDisplayCapturePermissionForOrigin: &*thing,
            initiatedByFrame: &*thing, withSystemAudio: false, decisionHandler: &*decide];
        assert_eq!(answers.take(), Some(0));
        refused(rig, "p", "screen");

        // The page's own menu loses what would save a file or open a window.
        let menu: Retained<AnyObject> = msg_send![class!(NSMenu), new];
        for name in [
            "WKMenuItemIdentifierCopy",
            "WKMenuItemIdentifierDownloadLinkedFile",
            "WKMenuItemIdentifierOpenLinkInNewWindow",
            "WKMenuItemIdentifierShareMenu",
        ] {
            let item: Retained<AnyObject> = msg_send![class!(NSMenuItem), new];
            let _: () = msg_send![&*item, setIdentifier: &*NSString::from_str(name)];
            let _: () = msg_send![&*menu, addItem: &*item];
        }
        let shown = RcBlock::new(|_: *const AnyObject| {});
        let none: *const AnyObject = std::ptr::null();
        let _: () = msg_send![&*delegate, _webView: page, getContextMenuFromProposedMenu: &*menu,
            forElement: none, userInfo: none, completionHandler: &*shown];
        let left: isize = msg_send![&*menu, numberOfItems];
        assert_eq!(left, 1);
    }
    // WebKit has these calls under the names used here. One it renamed would go unanswered.
    for (protocol, selector) in [
        (c"WKUIDelegatePrivate", sel!(_webView:printFrame:)),
        (
            c"WKUIDelegatePrivate",
            sel!(_webView:getContextMenuFromProposedMenu:forElement:userInfo:completionHandler:),
        ),
        (
            c"WKUIDelegatePrivate",
            sel!(_webView:requestNotificationPermissionForSecurityOrigin:decisionHandler:),
        ),
        (
            c"WKNavigationDelegatePrivate",
            sel!(_webView:contextMenuDidCreateDownload:),
        ),
    ] {
        let protocol = objc2::runtime::AnyProtocol::get(protocol).expect("a protocol of WebKit");
        // SAFETY: a question about a live protocol.
        let known = unsafe {
            objc2::ffi::protocol_getMethodDescription(protocol, selector, Bool::NO, Bool::YES)
        };
        assert!(known.name.is_some(), "{selector:?}");
    }
    assert!(AnyClass::get(c"CombinePagePermissions").is_some());
}

/// Whatever a page hands over, the app lives, and so does the page. Each of these ended the app
/// or could have: values WebKit gives as null, texts that aren't Unicode, and bodies and names of
/// the strangest kinds.
pub fn survives_odd_input(app: &App, dir: &Path) {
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
          "blob:null/\ud800", "mailto:\ud800", "https://" + "x".repeat(3000000), "about:blank#\ud800",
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
    // A dragged link whose address names no file that could be.
    for url in [
        "file:///%ED%A0%80",
        "file://",
        "https://a.named.test/%ED%A0%80",
    ] {
        let dropped = objc2::exception::catch(std::panic::AssertUnwindSafe(|| {
            autoreleasepool(|_| drop_url(&page, url, app.mtm))
        }));
        assert!(dropped.is_ok(), "{url}: {dropped:?}");
    }
    autoreleasepool(|_| nothing_handed_over(&page));

    // It is there, and speaks.
    app.wait(std::time::Duration::from_millis(1200));
    run("console.log('still here');");
    rig.event("p", |state| {
        assert!(!matches!(
            state,
            PageState::Failed { .. } | PageState::Crashed
        ));
        matches!(state, PageState::Console { line } if line.text == "still here")
    });
}

/// Calls the page's delegates and handlers with null for every object they are given.
fn nothing_handed_over(page: &WKWebView) {
    let none: *const AnyObject = std::ptr::null();
    let policy = RcBlock::new(|_: isize| {});
    let yes = RcBlock::new(|_: Bool| {});
    let done = RcBlock::new(|| {});
    let object = RcBlock::new(|_: *const AnyObject| {});
    let credential = RcBlock::new(|_: isize, _: *const AnyObject| {});
    // SAFETY: the calls WebKit makes, with its types, but for the nulls it says it never passes.
    unsafe {
        let ui: Retained<AnyObject> = msg_send![page, UIDelegate];
        let to: *const AnyObject = &*ui;
        let _: *const AnyObject = msg_send![to, webView: none, createWebViewWithConfiguration: none,
            forNavigationAction: none, windowFeatures: none];
        let _: () = msg_send![to, webView: none, runJavaScriptAlertPanelWithMessage: none,
            initiatedByFrame: none, completionHandler: &*done];
        let _: () = msg_send![to, webView: none, runJavaScriptConfirmPanelWithMessage: none,
            initiatedByFrame: none, completionHandler: &*yes];
        let _: () = msg_send![to, webView: none, runJavaScriptTextInputPanelWithPrompt: none,
            defaultText: none, initiatedByFrame: none, completionHandler: &*object];
        let _: () = msg_send![to, webView: none, requestMediaCapturePermissionForOrigin: none,
            initiatedByFrame: none, type: 9isize, decisionHandler: &*policy];
        let _: () = msg_send![to, webView: none, runOpenPanelWithParameters: none,
            initiatedByFrame: none, completionHandler: &*object];
        let _: () = msg_send![to, _webView: none, getContextMenuFromProposedMenu: none,
            forElement: none, userInfo: none, completionHandler: &*object];
        let _: () = msg_send![to, _webView: none, printFrame: none];
        let _: () = msg_send![to, _webView: none, saveDataToFile: none, suggestedFilename: none,
            mimeType: none, originatingURL: none];

        let navigation: Retained<AnyObject> = msg_send![page, navigationDelegate];
        let to: *const AnyObject = &*navigation;
        let _: () = msg_send![to, webView: none, decidePolicyForNavigationAction: none,
            decisionHandler: &*policy];
        let _: () = msg_send![to, webView: none, decidePolicyForNavigationResponse: none,
            decisionHandler: &*policy];
        let _: () = msg_send![to, webView: none, navigationAction: none, didBecomeDownload: none];
        let _: () = msg_send![to, webView: none, didFailNavigation: none, withError: none];
        let _: () = msg_send![to, webView: none, didReceiveAuthenticationChallenge: none,
            completionHandler: &*credential];
        let _: () = msg_send![to, _webView: none, contentRuleListWithIdentifier: none,
            performedAction: none, forURL: none];
    }
}

pub fn replaced_and_revoked(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &["*"], &[("index.html", "<title>one</title>")]);
    let old = rig.shown("p");
    rig.event("p", |state| {
        *state
            == PageState::Title {
                title: "one".into(),
            }
    });
    // SAFETY: getters of a live view.
    let frame = old.frame();
    // The window counts from its lower edge.
    let y = 480.0 - 30.0 - 300.0;
    assert_eq!(
        (frame.origin.x, frame.size.width, frame.size.height),
        (20.0, 400.0, 300.0)
    );
    assert!((frame.origin.y - y).abs() < 1.0, "{frame:?}");
    let old = {
        let weak = Weak::from_retained(&old);
        drop(old);
        weak
    };
    rig.put("p", &["*"], &[("index.html", "<title>two</title>")]);
    rig.event("p", |state| matches!(state, PageState::Newer { .. }));
    rig.service.reload(page_ref("p"), 1);
    let new = rig.loaded("p");
    rig.event("p", |state| {
        *state
            == PageState::Title {
                title: "two".into(),
            }
    });
    assert!(
        app.until(|| old.load().is_none()),
        "the old view is still there"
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
    // SAFETY: a private call every WKWebView has.
    unsafe {
        let _: () = msg_send![&*new, _killWebContentProcessAndResetState];
    }
    drop(new);
    rig.event("p", |state| *state == PageState::Crashed);
    assert!(app.until(|| app.views().is_empty()));
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    let page = {
        let weak = Weak::from_retained(&page);
        drop(page);
        weak
    };
    rig.revoke("p");
    rig.event("p", |state| *state == PageState::NotAllowed);
    assert!(
        app.until(|| page.load().is_none()),
        "the revoked view is still there"
    );
}

/// Set for a run of this program that only says what the page in that folder finds stored.
pub const STORED: &str = "PAGES_MAC_STORED";

const WRITE: &str = r#"
    localStorage.v = "kept";
    await new Promise((yes, no) => {
      const open = indexedDB.open("d", 1);
      open.onupgradeneeded = () => open.result.createObjectStore("s");
      open.onerror = () => no(open.error);
      open.onsuccess = () => {
        const change = open.result.transaction("s", "readwrite");
        change.objectStore("s").put("kept", "v");
        change.oncomplete = () => { open.result.close(); yes(); };
      };
    });
    const cache = await caches.open("c");
    await cache.put("https://x.example/v", new Response("kept"));
    const folder = await navigator.storage.getDirectory();
    const file = await (await folder.getFileHandle("v", { create: true })).createWritable();
    await file.write("kept");
    await file.close();"#;

const READ: &str = r#"
    const r = [localStorage.v ?? null];
    r.push(await new Promise((yes) => {
      const open = indexedDB.open("d", 1);
      open.onupgradeneeded = () => open.result.createObjectStore("s");
      open.onerror = () => yes("no: " + open.error);
      open.onsuccess = () => {
        const get = open.result.transaction("s").objectStore("s").get("v");
        get.onsuccess = () => { open.result.close(); yes(get.result ?? null); };
      };
    }));
    const hit = await caches.match("https://x.example/v");
    r.push(hit ? await hit.text() : null);
    const folder = await navigator.storage.getDirectory();
    r.push(await folder.getFileHandle("v").then(
      async (handle) => (await handle.getFile()).text(), () => null));
    return r;"#;

fn all(value: Option<&str>) -> Value {
    json!(vec![value; 4])
}

/// A page no other test opens: the stores outlive each test.
const DATA_PAGE: &str = "data";

pub fn print_stored(app: &App, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &[("index.html", EMPTY)]);
    println!("stored: {}", js(app, &rig.shown(DATA_PAGE), READ));
}

/// What the page finds in another run of the program.
fn stored_after_restart(dir: &Path) -> Value {
    let program = std::env::current_exe().expect("this program");
    let run = Command::new(program)
        .env(STORED, dir)
        .output()
        .expect("the program runs");
    let said = String::from_utf8_lossy(&run.stdout).into_owned();
    let line = said.lines().find_map(|line| line.strip_prefix("stored: "));
    let line = line.unwrap_or_else(|| {
        panic!("{said}\n{}", String::from_utf8_lossy(&run.stderr));
    });
    serde_json::from_str(line).expect("JSON")
}

pub fn data_lifetime(app: &App, dir: &Path) {
    let files = [("index.html", EMPTY)];
    let first = StoreId::new(&key(DATA_PAGE), 0);
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &files);
    let page = rig.shown(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    assert_eq!(js(app, &page, READ), all(Some("kept")));
    drop(page);
    rig.service.reload(page_ref(DATA_PAGE), 1);
    assert_eq!(js(app, &rig.loaded(DATA_PAGE), READ), all(Some("kept")));

    // The app ends and starts again.
    drop(rig);
    app.until(|| app.views().is_empty());
    assert_eq!(stored_after_restart(dir), all(Some("kept")));

    // Cleared while open, with the host away, and while something keeps the store from going.
    let rig = Rig::new(app, dir);
    rig.put(DATA_PAGE, &[], &files);
    let page = rig.shown(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(Some("kept")));
    drop(page);
    rig.say(FromHost::Disconnected);
    let holder = store(first, app.mtm);
    rig.service.clear(page_ref(DATA_PAGE)).expect("cleared");
    let page = rig.loaded(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    let name = first.to_string();
    // The engine refuses for as long as anything holds the store.
    app.wait(std::time::Duration::from_millis(1500));
    assert!(app.stores().contains(&name), "the store was free to go");
    drop(holder);
    assert!(
        app.until(|| !app.stores().contains(&name)),
        "the old store stays"
    );

    // Cleared again, and what is written in between is gone too.
    drop(page);
    rig.service.clear(page_ref(DATA_PAGE)).expect("cleared");
    let page = rig.loaded(DATA_PAGE);
    assert_eq!(js(app, &page, READ), all(None));
    js(app, &page, WRITE);
    drop(page);

    // The page is removed: its view and its data go.
    rig.connect_again();
    rig.remove(DATA_PAGE);
    assert!(app.until(|| app.views().is_empty()));
    let stores = [0, 1, 2].map(|generation| StoreId::new(&key(DATA_PAGE), generation).to_string());
    let mut left = Vec::new();
    let gone = app.until(|| {
        left = app.stores();
        left.retain(|store| stores.contains(store));
        left.is_empty()
    });
    assert!(gone, "still there: {left:?}");
}

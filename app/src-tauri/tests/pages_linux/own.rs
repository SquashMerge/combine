//! What Combine does for a page of a panel: `window.combine`, and the way a page's asks take to it.

use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::Duration;

use combine_app::pages::sdk::{bridge, script, Feed, Way};
use combine_app::pages::service::{FromHost, PageState};
use gtk::prelude::*;
use serde_json::{json, Value};
use webkit2gtk::{
    LoadEvent, UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime, WebContext, WebView, WebViewExt,
};

use super::app::{App, Rig};
use super::cases::js;
use super::net::Net;
use super::pages::host::page_ref;

const EMPTY: &str = "<!doctype html><title>page</title><body>page";
/// Longer than a page's asks are counted together.
const A_SECOND: Duration = Duration::from_millis(1100);

/// What a call of `combine` in the page comes to: its value, or its error's code.
#[track_caller]
fn combine(app: &App, view: &WebView, body: &str) -> Value {
    let body = format!(
        "try {{ return await (async () => {{ {body} }})(); }}
         catch (error) {{ return 'no: ' + (error.code ?? error.name); }}"
    );
    app.js(view, &body)
}

/// Asks by hand, with the events the page's own script uses, and gives what is told in a while.
const BY_HAND: &str = r#"
    const N = "0".repeat(20);
    // A worker has no document.
    const here = globalThis.document ?? globalThis;
    const byHand = async (details, time = 400) => {
      const told = [];
      const hear = ({ detail }) => told.push(detail);
      here.addEventListener("combine-told", hear);
      for (const detail of details) here.dispatchEvent(new CustomEvent("combine-ask", { detail }));
      await new Promise((resolve) => setTimeout(resolve, time));
      here.removeEventListener("combine-told", hear);
      return told.map((text) => text.split(" ")[0]);
    };"#;

/// Says which of the ways to Combine there are where it runs, and what an ask there comes to.
const FROM_HERE: &str = r#"
    let handler = "undefined";
    try { handler = typeof webkit.messageHandlers.combinePage; } catch {}
    return [handler, typeof globalThis.combine, await byHand([N + "l"])];"#;

pub fn a_frame_finds_no_handler(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put("p", &[], &[("index.html", EMPTY)]);
    let page = rig.shown("p");
    let run = |body: &str| js(app, &page, &format!("{BY_HAND}\n{body}"));
    let asked = || rig.saved.asked.load(Ordering::Relaxed);
    let nothing = format!("{}-", "0".repeat(20));

    // The page's own document is answered. The handler itself it doesn't see.
    let own = run(FROM_HERE);
    assert_eq!(own, json!(["undefined", "object", [nothing]]));
    assert_eq!(asked(), 1);

    // A frame of the page's origin, one with a text of its own, one with no origin, and a worker.
    let from_here = json!(format!(
        "return (async () => {{ {BY_HAND}\n{FROM_HERE} }})()"
    ));
    let others = run(&format!(
        r#"const code = {from_here};
        const heard = (from) => new Promise((resolve) => {{
          from.addEventListener("message", ({{ data }}) => resolve(data), {{ once: true }});
        }});
        const empty = add("iframe", {{}}).contentWindow;
        const r = [await new empty.Function(code)()];
        const text = `<script>
          new Function(${{JSON.stringify(code)}})().then((said) => parent.postMessage(said, "*"));
        <\/script>`;
        for (const sandbox of [null, "allow-scripts"]) {{
          const said = heard(window);
          add("iframe", sandbox === null ? {{ srcdoc: text }} : {{ sandbox, srcdoc: text }});
          r.push(await Promise.race([said, wait(3000)]) ?? "it didn't run");
        }}
        const worker = blobWorker(`new Function(${{JSON.stringify(code)}})().then(postMessage)`);
        r.push(await heard(worker));
        return r;"#
    ));
    assert_eq!(
        others,
        json!(vec![json!(["undefined", "undefined", []]); 4])
    );
    assert_eq!(asked(), 1, "one of them got through");

    // A frame of the page's origin can ask as the page, through its window: they are one.
    let through = run("const inside = add('iframe', {}).contentWindow;
         return inside.Function('N', 'byHand', 'return byHand([N + \"l\"])')(N, byHand);");
    assert_eq!(through, json!([nothing]));
    assert_eq!(asked(), 2);
    app.wait(A_SECOND);

    // As long as it may be, and longer. That goes no further than the bridge: Combine would answer
    // most of them that they come too often.
    let long = run("return byHand([N + 's' + 'x'.repeat(999999)], 1500);");
    assert_eq!(long, json!([nothing]));
    assert_eq!(asked(), 3);
    for more in [1_000_001, 3_000_000] {
        let long = run(&format!(
            "const said = await byHand(Array(40).fill(N + 's' + 'x'.repeat({more})), 1500);
             return [said.length, [...new Set(said)]];"
        ));
        let too_large = format!("{}!too_large", "0".repeat(20));
        assert_eq!(long, json!([40, [too_large]]));
    }
    assert_eq!(asked(), 3);
    app.wait(A_SECOND);

    // What the page's script never sends. Without a number nobody could be told.
    let odd = run(
        r#"return byHand([undefined, null, 7, 10n, Symbol("s"), {}, [N + "l"], new String(N + "l"),
             "", "l", "x", "0".repeat(19) + "l", "x".repeat(20) + "l", " " + N + "l", "\ud800"]);"#,
    );
    assert_eq!(odd, json!([]));
    let numbered = run(
        r#"return byHand(["", "x", "lp", "\u0000l", "l\u0000", "\ud800", "t-1"]
             .map((text) => N + text));"#,
    );
    let failed = format!("{}!failed", "0".repeat(20));
    assert_eq!(numbered, json!(vec![failed; 7]));
    // By hand it can also tell itself anything, and stays as it is.
    run(
        r#"for (const detail of ["", N, N + "=1", "x", null, 7, "9".repeat(21), N.slice(1) + "1!"]) {
             document.dispatchEvent(new CustomEvent("combine-told", { detail }));
           }"#,
    );
    assert_eq!(asked(), 3);
    app.wait(A_SECOND);
    let value = "await combine.save({ a: 'ü\u{1f600}\\u0000' }); return await combine.load();";
    let saved = combine(app, &page, value);
    assert_eq!(saved, json!({ "a": "ü\u{1f600}\0" }));

    // The answer comes once the document that asked is gone, and once its view is.
    rig.saved.silent.store(true, Ordering::Relaxed);
    let ask = "combine.load().catch(() => {}); return null;";
    let before = asked();
    app.js(&page, ask);
    assert!(app.until(|| asked() == before + 1));
    // The page's own reload isn't told as a load.
    let again = std::rc::Rc::new(std::cell::Cell::new(false));
    let is = std::rc::Rc::clone(&again);
    page.connect_load_changed(move |_, event| is.set(event == LoadEvent::Finished));
    app.js(&page, "setTimeout(() => location.reload(), 0);");
    assert!(app.until(|| again.get()), "the page loads again");
    rig.say(FromHost::Disconnected);
    app.wait(Duration::from_millis(300));
    rig.connect_again();
    rig.saved.silent.store(false, Ordering::Relaxed);
    assert_eq!(combine(app, &page, "return await combine.load()"), saved);
    rig.saved.silent.store(true, Ordering::Relaxed);
    app.js(&page, ask);
    assert!(app.until(|| asked() == before + 3));
    drop(page);
    rig.service.reload(page_ref("p"), 1);
    let page = rig.loaded("p");
    rig.say(FromHost::Disconnected);
    app.wait(Duration::from_millis(300));
    rig.connect_again();
    rig.saved.silent.store(false, Ordering::Relaxed);
    assert_eq!(combine(app, &page, "return await combine.load()"), saved);
}

/// WebKit runs the scripts of two worlds in no promised order, so the page may ask before the bridge
/// is there. Here both orders are made, with a handler that notes what it hears.
pub fn a_page_asks_before_its_bridge_is_there(app: &App, _: &Net, _: &Path) {
    const WORLD: &str = "combine.bridge";
    let handler = "window.webkit.messageHandlers.combinePage";
    let bridge = bridge();
    assert_eq!(bridge.matches(handler).count(), 1);
    // It answers a load, and lets the page wait for the next theme.
    let bridge = bridge.replace(
        handler,
        r#"{ postMessage: (text) => {
          document.documentElement.dataset.heard = (document.documentElement.dataset.heard ?? "") + text + " ";
          return text === "l" ? Promise.resolve("=[1]") : new Promise(() => {});
        } }"#,
    );
    let theme = r#"{"rev":0,"mode":"dark","colors":{}}"#;
    for page_first in [true, false] {
        let content = UserContentManager::new();
        content.add_script(&UserScript::new(
            &script(theme, Feed::None, Way::Bridge),
            UserContentInjectedFrames::TopFrame,
            // The one that is to be last runs once the document is there.
            if page_first {
                UserScriptInjectionTime::Start
            } else {
                UserScriptInjectionTime::End
            },
            &[],
            &[],
        ));
        if !page_first {
            content.add_script(&UserScript::for_world(
                &bridge,
                UserContentInjectedFrames::TopFrame,
                UserScriptInjectionTime::Start,
                WORLD,
                &[],
                &[],
            ));
        }
        let view = WebView::builder()
            .web_context(&WebContext::new_ephemeral())
            .user_content_manager(&content)
            .build();
        let loaded = std::rc::Rc::new(std::cell::Cell::new(false));
        let is = std::rc::Rc::clone(&loaded);
        view.connect_load_changed(move |_, event| is.set(event == LoadEvent::Finished));
        view.load_html(EMPTY, None);
        assert!(app.until(|| loaded.get()));
        app.js(
            &view,
            "window.got = null; combine.load().then((value) => { window.got = value; });",
        );
        if page_first {
            app.wait(Duration::from_millis(300));
            assert_eq!(app.js(&view, "return window.got;"), Value::Null);
            view.evaluate_javascript(
                &bridge,
                Some(WORLD),
                None,
                gtk::gio::Cancellable::NONE,
                |_| (),
            );
        }
        let got = || app.js(&view, "return window.got;") == json!([1]);
        assert!(app.until(got), "nobody answered, page first: {page_first}");
        // Each of its asks was heard once.
        let heard = app.js(&view, "return document.documentElement.dataset.heard;");
        assert_eq!(heard, json!("t0 l "));
        // SAFETY: nothing uses the view after this.
        unsafe { view.destroy() };
    }
}

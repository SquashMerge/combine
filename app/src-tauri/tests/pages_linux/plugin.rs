//! A plugin's own page (#554), which goes the same way as any page and may reach nothing at all.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use combine_app::pages::service::PageState;
use gtk::prelude::*;
use serde_json::{json, Value};

use super::app::{App, Rig};
use super::cases::js;
use super::net::Net;
use super::pages::host::{key, page_ref};
use super::reach::held_to;

const EMPTY: &str = "<!doctype html><title>page</title><body>page";

pub fn a_plugin_page_reaches_nothing(app: &App, net: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    // The network, in all the ways that `only_named_sites` sees without rules.
    held_to(app, &rig, net, "net", &[], |files| {
        rig.put_plugins("net", "one", files);
    });

    // Another plugin's page, and Combine itself.
    rig.put_plugins("other", "one", &[("index.html", EMPTY), ("own.js", "")]);
    let other = rig.shown("other");
    let files = [("index.html", EMPTY), ("own.js", "window.own = true")];
    rig.put_plugins("items", "one", &files);
    let page = rig.shown("items");
    let found = js(
        app,
        &page,
        &format!(
            r#"
            const load = (url) => tried(() => either(add("script", {{ src: url }}), "onload", "onerror"));
            const reached = [];
            for (const url of ["{other}/own.js", "tauri://localhost/", "ipc://localhost/hosts_snapshot",
              "file:///etc/hosts"]) {{
              if (!(await tried(() => fetch(url).then(() => "yes"))).startsWith("no")) reached.push("fetch " + url);
              if (!(await load(url)).startsWith("no")) reached.push("script " + url);
            }}
            localStorage.mine = "items";
            document.title = "still here";
            return {{ reached, own: await load("own.js") }};"#,
            other = key("other").origin()
        ),
    );
    assert_eq!(found, json!({"reached": [], "own": "yes"}));
    let theirs = js(app, &other, "return localStorage.mine ?? null;");
    assert_eq!(theirs, Value::Null);
    assert_eq!(app.main_asked.get(), 0);

    // Installed again with the same files, its view is another one, and the old one goes.
    let old = page.downgrade();
    drop(page);
    rig.put_plugins("items", "two", &files);
    rig.event("items", |state| matches!(state, PageState::Loading { .. }));
    let anew = rig.loaded("items");
    assert_eq!(js(app, &anew, "return document.title;"), json!("page"));
    assert!(
        app.until(|| old.upgrade().is_none()),
        "the old view is there"
    );
}

pub fn a_plugin_page_draws_its_data(app: &App, _: &Net, dir: &Path) {
    let rig = Rig::new(app, dir);
    rig.put_plugins("items", "one", &[("index.html", EMPTY)]);
    rig.give("items", 1, r#"{"items":["a"]}"#);
    let page = rig.shown("items");
    // There before its own scripts, or told right after.
    let first = r#"
        window.heard = window.heard ?? [];
        combine.addEventListener("data", () => heard.push(combine.data.value?.items?.length));
        while (combine.data.value === null) await new Promise((done) => setTimeout(done, 20));
        return combine.data;"#;
    let one = json!({"value": {"items": ["a"]}, "at": 1, "stale": false, "error": null});
    assert_eq!(js(app, &page, first), one);
    rig.give("items", 2, r#"{"items":["a","b"]}"#);
    let second = r#"
        while (combine.data.at !== 2) await new Promise((done) => setTimeout(done, 20));
        combine.refresh();
        combine.data.value = null;
        return [heard.at(-1), combine.data.value?.items ?? null, Object.isFrozen(combine.data)];"#;
    let told = js(app, &page, second);
    assert_eq!(told, json!([2, ["a", "b"], true]));
    assert!(app.until(|| rig.saved.refreshed.load(Ordering::Relaxed) == 1));

    // It hears what is selected, and neither sets nor asks for anything: nobody notes the user's input here yet.
    let picked = |value: &str| {
        format!(
            r#"while (combine.selection.get("picked") !== {value})
                 await new Promise((done) => setTimeout(done, 20));
               return await combine.selection.set("picked", 1).then(() => "yes", (error) => error.code);"#
        )
    };
    select(&rig, "items", 1, "5");
    assert_eq!(js(app, &page, &picked("5")), json!("no_gesture"));
    let ask = r#"return await combine.ask({ label: "save", text: "" }).then(() => "yes", (error) => error.code);"#;
    assert_eq!(js(app, &page, ask), json!("no_gesture"));

    // A result that comes while the engine still makes the view, which can't happen before this
    // thread works on.
    rig.put_plugins("early", "one", &[("index.html", EMPTY)]);
    rig.open("early");
    let started = Instant::now();
    let opens = |state: &PageState| matches!(state, PageState::Loading { .. });
    while !rig.told("early").iter().any(opens) {
        assert!(started.elapsed() < Duration::from_secs(10), "it opens");
        std::thread::sleep(Duration::from_millis(5));
    }
    rig.give("early", 3, r#"{"items":["c"]}"#);
    select(&rig, "early", 2, "6");
    std::thread::sleep(Duration::from_millis(300));
    let early = rig.loaded("early");
    let three = json!({"value": {"items": ["c"]}, "at": 3, "stale": false, "error": null});
    assert_eq!(js(app, &early, first), three);
    assert_eq!(js(app, &early, &picked("6")), json!("no_gesture"));

    // A page of the project has none of it.
    rig.put("own", &[], &[("index.html", EMPTY)]);
    let own = rig.shown("own");
    let names = js(app, &own, "return Object.keys(combine);");
    assert_eq!(names, json!(["save", "load", "theme"]));
}

/// The window says that the key `picked` has this value now.
fn select(rig: &Rig, panel: &str, number: u64, value: &str) {
    let page = page_ref(panel);
    let values = BTreeMap::from([("picked".to_owned(), value.to_owned())]);
    rig.service.selection(page.host, page.space, values, number);
}

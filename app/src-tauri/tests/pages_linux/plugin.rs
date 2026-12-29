//! A plugin's own page (#554), which goes the same way as any page and may reach nothing at all.

use std::path::Path;

use combine_app::pages::service::PageState;
use gtk::prelude::*;
use serde_json::{json, Value};

use super::app::{App, Rig};
use super::cases::js;
use super::net::Net;
use super::pages::host::key;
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

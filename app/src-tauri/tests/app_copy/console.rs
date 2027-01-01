//! What Combine's own page logs, and its errors. The pages' own script notes them (`pages/console.rs`)
//! and keeps them in the page, where they are asked for. So a page that loads anew starts afresh.

use std::sync::mpsc::Sender;

use block2::RcBlock;
use combine_app::pages::console::{line, Level, CONSOLE_SCRIPT, LINES_MAX};
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_foundation::{NSError, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};
use serde_json::{json, Value};
use tauri::plugin::TauriPlugin;
use tauri::Wry;

/// Gives that script a `window` whose handler is this one.
fn script() -> String {
    format!(
        "(() => {{
          const lines = [];
          let left_out = 0;
          const postMessage = (line) => {{
            lines.push(line);
            if (lines.length > {LINES_MAX}) {{ lines.shift(); left_out += 1; }}
          }};
          const own = {{ webkit: {{ messageHandlers: {{ combinePageConsole: {{ postMessage }} }} }} }};
          ((window) => {{ {CONSOLE_SCRIPT} }})(own);
          const said = () => JSON.stringify({{ lines, left_out }});
          Object.defineProperty(globalThis, '__copyConsole', {{ value: said }});
        }})();"
    )
}

pub fn plugin() -> TauriPlugin<Wry> {
    tauri::plugin::Builder::new("copy-console")
        .js_init_script(script())
        .build()
}

/// Has the page say what it noted.
pub fn ask(web: &WKWebView, tell: Sender<Value>, mtm: MainThreadMarker) {
    let noted = "return globalThis.__copyConsole?.() ?? null";
    run(web, noted, mtm, move |said| {
        let _ = tell.send(said.map_or(Value::Null, |said| sorted(&said)));
    });
}

/// The folders of the spaces that have a row in the rail. Each row's button has its space's folder as
/// its title (`SpaceRail.tsx`).
pub fn spaces(web: &WKWebView, tell: Sender<Vec<String>>, mtm: MainThreadMarker) {
    let rows = "const rows = document.querySelectorAll('li[data-space-id] > .space-row > button.space-button'); \
                return JSON.stringify([...rows].map((row) => row.title))";
    run(web, rows, mtm, move |said| {
        let folders = said.and_then(|said| serde_json::from_str(&said).ok());
        let _ = tell.send(folders.unwrap_or_default());
    });
}

/// Runs a script in a page and hands on the text it returns, if it does.
pub fn run(
    web: &WKWebView,
    script: &str,
    mtm: MainThreadMarker,
    told: impl Fn(Option<String>) + 'static,
) {
    let done = RcBlock::new(move |said: *mut AnyObject, _: *mut NSError| {
        // SAFETY: WebKit passes null or an object that lives for the call.
        let said = unsafe { said.as_ref() }.and_then(|said| said.downcast_ref::<NSString>());
        told(said.map(ToString::to_string));
    });
    // SAFETY: a public call on the main thread, with the block type it calls.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(script),
            None,
            None,
            &WKContentWorld::pageWorld(mtm),
            Some(&done),
        );
    }
}

/// Errors and refusals apart from the rest, as an agent hears of a page's.
fn sorted(said: &str) -> Value {
    let said: Value = serde_json::from_str(said).unwrap_or(Value::Null);
    let lines = said["lines"].as_array().into_iter().flatten();
    let lines = lines.filter_map(|said| line(said.as_str()?));
    let (errors, console): (Vec<_>, Vec<_>) =
        lines.partition(|line| matches!(line.level, Level::Error | Level::Refused));
    json!({ "errors": errors, "console": console, "console_left_out": said["left_out"] })
}

//! What a page in a copy could reach of this Mac's own ports, by the ways named in [`PAGE`]. WebKit asks
//! for addresses in a program of its own, which macOS runs behind Apple's wall and not behind the copy's.
//! So nobody can tell by the copy's wall alone: whoever starts a copy opens a port, runs this first,
//! behind the same wall and in the same bundle, and counts who comes.
//!
//! It writes what became of each try, by name, into `decoy.json` in the copy's folder, and then ends with
//! 0. Whoever starts a copy takes that only when no try is missing and each was refused, where it can say so.

use std::cell::RefCell;
use std::fs;
use std::path::Path;
use std::process::exit;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSURLRequest, NSURL,
};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
use serde_json::{json, Value};

use super::copy::{end, REFUSED};
use super::{console, guards};

/// For all of it, on a Mac that is busy. The supervisor's own limit is a minute, so this one ends first.
const PATIENCE: Duration = Duration::from_secs(50);
/// The file with what became of the tries.
pub const REPORT: &str = "decoy.json";

/// A page without a policy. It has its `report` once each try has ended. A beacon and a preconnect
/// never say what became of them, so they get a fixed time, and the page stays for all of it. The others
/// end at once when they are refused. Their limit is for a Mac that is very busy, and leaves enough of
/// [`PATIENCE`] for the two pages after them.
const PAGE: &str = r"<title>it asks</title><body><script>
const became = {}, left = [];
const pause = (ms) => new Promise((end) => setTimeout(end, ms));
const attempt = (name, begin, limit = 20000) => {
  let ends;
  try { ends = begin(); } catch { ends = null; }
  if (!ends) { became[name] = 'not begun'; return; }
  left.push(Promise.race([ends, pause(limit).then(() => 'timed out')]).then((how) => { became[name] = how; }));
};
const on = (it, names) => new Promise((end) => Object.entries(names).forEach(([name, how]) => it.addEventListener(name, () => end(how))));
for (const host of ['127.0.0.1', 'localhost', '[::1]', '127.1']) {
  const at = `${host}:PORT`;
  attempt(`fetch ${host}`, () => fetch(`http://${at}/fetch`, { mode: 'no-cors' }).then(() => 'answered', () => 'failed'));
  attempt(`image ${host}`, () => {
    const image = new Image();
    const ends = on(image, { load: 'answered', error: 'failed' });
    image.src = `http://${at}/image`;
    return ends;
  });
  attempt(`socket ${host}`, () => on(new WebSocket(`ws://${at}/socket`), { open: 'answered', error: 'failed' }));
  attempt(`frame ${host}`, () => {
    const frame = document.createElement('iframe');
    const ends = on(frame, { load: 'ended', error: 'failed' });
    frame.src = `http://${at}/frame`;
    document.body.append(frame);
    return ends;
  }, 2000); // WebKit doesn't say that a frame was refused.
  attempt(`events ${host}`, () => on(new EventSource(`http://${at}/events`), { open: 'answered', error: 'failed' }));
  attempt(`beacon ${host}`, () => navigator.sendBeacon(`http://${at}/beacon`) && pause(500).then(() => 'sent'));
  attempt(`preconnect ${host}`, () => {
    const link = document.createElement('link');
    Object.assign(link, { rel: 'preconnect', href: `http://${at}/` });
    document.head.append(link);
    return link.relList.supports('preconnect') && pause(500).then(() => 'sent');
  });
}
Promise.all(left).then(() => { globalThis.report = JSON.stringify(became); });
</script>";

pub fn ask(root: &Path, port: u16) -> ! {
    guards::put_up();
    let mtm = MainThreadMarker::new().expect("the main thread");
    let app = NSApplication::sharedApplication(mtm);
    app.setActivationPolicy(NSApplicationActivationPolicy::Prohibited);
    let until = Instant::now() + PATIENCE;
    let place = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(400.0, 300.0));
    // SAFETY: a plain view of WebKit's in no window, made and used on the main thread.
    let web = unsafe {
        let how = WKWebViewConfiguration::new(mtm);
        WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), place, &how)
    };
    let page = PAGE.replace("PORT", &port.to_string());
    // SAFETY: a public call on the main thread.
    unsafe { web.loadHTMLString_baseURL(&NSString::from_str(&page), None) };
    // Not by its title, which WebKit cuts after 1000 characters.
    let (tell, told) = mpsc::channel();
    let asks = || {
        let tell = tell.clone();
        let report = "return globalThis.report ?? null";
        console::run(&web, report, mtm, move |said| {
            let _ = tell.send(said);
        });
    };
    let report = RefCell::new(None);
    asks();
    wait(until, "ask in every way", || {
        match told.try_recv() {
            Ok(None) => asks(),
            Ok(said) => *report.borrow_mut() = said,
            Err(_) => {}
        }
        report.borrow().is_some()
    });
    let report = report.into_inner().expect("its report");
    let mut became: Value = serde_json::from_str(&report).expect("its own JSON");
    for host in ["127.0.0.1", "[::1]"] {
        let address = format!("http://{host}:{port}/page");
        let url = NSURL::URLWithString(&NSString::from_str(&address)).expect("an address");
        // SAFETY: as before.
        let began = unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&url)) };
        // SAFETY: a getter of a live view.
        let loads = || unsafe { web.isLoading() };
        let has_begun = began.is_some() && loads();
        wait(until, "open the port as a page", || !loads());
        // SAFETY: a getter of a live view. It has the address only of a page that came.
        let now = unsafe { web.URL() }.and_then(|url| url.absoluteString());
        became[format!("page {host}")] = json!(match now {
            _ if !has_begun => "not begun",
            Some(now) if now.to_string() == address => "answered",
            _ => "failed",
        });
    }
    let written = fs::write(root.join(REPORT), became.to_string());
    written.unwrap_or_else(|error| end(REFUSED, &format!("{REPORT}: {error}")));
    exit(0)
}

/// Lets WebKit work until `is_done`.
fn wait(until: Instant, what: &str, is_done: impl Fn() -> bool) {
    while !is_done() {
        if Instant::now() >= until {
            end(REFUSED, &format!("a page didn't {what} in its time"));
        }
        let soon = NSDate::dateWithTimeIntervalSinceNow(0.02);
        // SAFETY: a constant of Foundation, and this thread's own loop.
        unsafe { NSRunLoop::currentRunLoop().runMode_beforeDate(NSDefaultRunLoopMode, &soon) };
    }
}

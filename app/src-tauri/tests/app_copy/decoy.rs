//! What a page in a copy could reach of this Mac's own ports. WebKit asks for addresses in a program of
//! its own, which macOS runs behind Apple's wall and not behind the copy's. So nobody can tell by the
//! copy's wall alone: whoever starts a copy opens a port, runs this first, behind the same wall and in
//! the same bundle, and counts who comes.
//!
//! It ends with 0 only when a page has asked in every way, and all of that has come to an end.

use std::process::exit;
use std::time::{Duration, Instant};

use objc2::rc::Retained;
use objc2::{MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{NSApplication, NSApplicationActivationPolicy};
use objc2_foundation::{
    NSDate, NSDefaultRunLoopMode, NSPoint, NSRect, NSRunLoop, NSSize, NSString, NSURLRequest, NSURL,
};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};

use super::copy::{end, REFUSED};
use super::guards;

/// For all of it. A Mac that is busy takes longer than the second it needs.
const PATIENCE: Duration = Duration::from_secs(30);
const ASKED: &str = "it has asked";

/// A page without a policy. What says when it is done is waited for. A frame that is refused may say
/// nothing, and a beacon and a link never do; the page that is opened next gives them time.
const PAGE: &str = r"<title>it asks</title><body><script>
const done = [];
const ends = (it, ...names) => done.push(new Promise((end) => names.forEach((name) => it.addEventListener(name, end))));
for (const host of ['127.0.0.1', 'localhost', '[::1]', '127.1', '0.0.0.0']) {
  const at = `${host}:PORT`;
  done.push(fetch(`http://${at}/fetch`, { mode: 'no-cors' }).catch(() => 0));
  const image = new Image();
  ends(image, 'load', 'error');
  image.src = `http://${at}/image`;
  try { ends(new WebSocket(`ws://${at}/socket`), 'open', 'error'); } catch { /* not even asked */ }
  try { navigator.sendBeacon(`http://${at}/beacon`); } catch { /* nor this */ }
  const frame = document.createElement('iframe');
  frame.src = `http://${at}/frame`;
  const link = document.createElement('link');
  Object.assign(link, { rel: 'preconnect', href: `http://${at}/` });
  document.body.append(frame, link);
}
Promise.all(done).then(() => { document.title = 'it has asked'; });
</script>";

pub fn ask(port: u16) -> ! {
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
    wait(until, "ask in every way", || title(&web) == ASKED);
    for host in ["127.0.0.1", "[::1]"] {
        let url = NSString::from_str(&format!("http://{host}:{port}/page"));
        let url = NSURL::URLWithString(&url).expect("an address");
        // SAFETY: as before.
        unsafe { web.loadRequest(&NSURLRequest::requestWithURL(&url)) };
        // SAFETY: a getter of a live view. It loads from the call on.
        wait(until, "open the port as a page", || unsafe {
            !web.isLoading()
        });
    }
    exit(0)
}

fn title(web: &Retained<WKWebView>) -> String {
    // SAFETY: a getter of a live view.
    unsafe { web.title() }.map_or_else(String::new, |title| title.to_string())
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

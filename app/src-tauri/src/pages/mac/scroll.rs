//! Where the user had scrolled to, kept over a reload. A script of Combine's in a world of its
//! own, which no script of the page can reach, says where the page and what scrolls in it are, and
//! puts the same places back in the view that follows. A page can still decide what those places
//! are called, so what the script says is read as plain numbers and short names.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_foundation::{ns_string, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView,
};
use serde::{Deserialize, Serialize};
use std::cell::RefCell;

use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::border::{answer, text};
use super::messages::{body, MESSAGE_MAX};

const HANDLER: &str = "combinePageScroll";
/// The places kept of a page: itself, and what scrolls in it.
const SPOTS_MAX: usize = 8;
/// In UTF-16 units, as the script counts.
const NAME_MAX: usize = 100;

/// How far something is scrolled. `at` is empty for the page, `#` and an ID, or the way there from
/// the top element: which child, and which child of that.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Spot {
    at: String,
    x: f64,
    y: f64,
}

/// The places a message holds, or none for one the script didn't make. One place that can't be kept
/// takes none of the others with it.
fn spots(message: &str) -> Option<Vec<Spot>> {
    let spots: Vec<serde_json::Value> = serde_json::from_str(message).ok()?;
    let sound = |spot: &Spot| {
        let short = spot.at.encode_utf16().count() <= NAME_MAX;
        short && spot.x.is_finite() && spot.y.is_finite()
    };
    let spots = spots
        .into_iter()
        .filter_map(|spot| serde_json::from_value(spot).ok());
    Some(spots.filter(sound).take(SPOTS_MAX).collect())
}

/// Asks the script where the page is now.
const NOW: &str = "combineScroll()";

const SCRIPT: &str = r##"(() => {
  const before = __SPOTS__;
  const { messageHandlers } = window.webkit;
  const nameOf = (element) => {
    if (element === document.scrollingElement) return "";
    if (element.id) return `#${element.id}`;
    const steps = [];
    for (let at = element; at.parentElement !== null; at = at.parentElement) {
      steps.unshift([...at.parentElement.children].indexOf(at));
    }
    return steps.join("/");
  };
  const find = (name) => {
    if (name === "") return document.scrollingElement;
    if (name[0] === "#") return document.getElementById(name.slice(1));
    let at = document.documentElement;
    for (const step of name.split("/")) at = at?.children[Number(step)];
    return at ?? null;
  };

  const moved = new Set();
  let waits = false;
  const now = () => {
    const spots = [...moved].filter((element) => element.isConnected)
      .map((element) => ({ at: nameOf(element), x: element.scrollLeft, y: element.scrollTop }))
      .filter(({ at }) => at.length <= __NAME__);
    return JSON.stringify(spots);
  };
  // For Combine, in this world, which the page has no part in.
  window.combineScroll = now;
  const tell = () => {
    waits = false;
    messageHandlers.combinePageScroll.postMessage(now());
  };
  const note = (element) => {
    if (!element) return;
    moved.delete(element);
    moved.add(element);
    if (moved.size > 8) moved.delete(moved.values().next().value);
    if (!waits) setTimeout(tell, 100);
    waits = true;
  };
  addEventListener("scroll", ({ target }) => {
    note(target === document ? document.scrollingElement : target);
  }, { capture: true, passive: true });

  if (before.length === 0) return;
  // A page that builds itself is as tall as it was only after a while. The user goes first.
  let until = Date.now() + 2000;
  const stop = () => { until = 0; };
  for (const kind of ["wheel", "pointerdown", "keydown"]) {
    addEventListener(kind, stop, { capture: true, passive: true, once: true });
  }
  const left = new Map(before.map((spot) => [spot.at, spot]));
  const restore = () => {
    if (until === 0) return;
    for (const [at, { x, y }] of left) {
      const element = find(at);
      if (element === null) continue;
      element.scrollTo({ left: x, top: y, behavior: "instant" });
      note(element);
      const there = Math.abs(element.scrollLeft - x) <= 1 && Math.abs(element.scrollTop - y) <= 1;
      if (there) left.delete(at);
    }
    if (left.size > 0 && Date.now() < until) setTimeout(restore, 50);
  };
  if (document.readyState === "loading") addEventListener("DOMContentLoaded", restore, { once: true });
  else restore();
})();"##;

pub struct Ivars {
    view: ViewId,
    reports: EngineReports,
    now: RefCell<Vec<Spot>>,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageScroll"]
    #[ivars = Ivars]
    pub struct Scroll;

    unsafe impl NSObjectProtocol for Scroll {}

    unsafe impl WKScriptMessageHandler for Scroll {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _: *const AnyObject, message: Option<&WKScriptMessage>) {
            let Ivars { view, reports, now } = self.ivars();
            answer(*view, reports, (), || {
                let told = message.and_then(|message| spots(&body(message)?));
                if let Some(told) = told {
                    now.replace(told);
                }
            });
        }
    }
);

impl Scroll {
    /// Follows how far the page of `view` is scrolled, and starts it at `before`.
    pub fn follow(
        view: ViewId,
        before: Vec<Spot>,
        content: &WKUserContentController,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let start = serde_json::to_string(&before).unwrap_or_else(|_| "[]".to_owned());
        let source = NSString::from_str(
            &SCRIPT
                .replace("__NAME__", &NAME_MAX.to_string())
                .replace("__SPOTS__", &start),
        );
        let now = RefCell::new(before);
        let this = Self::alloc(mtm).set_ivars(Ivars { view, reports, now });
        // SAFETY: `init` of NSObject.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // SAFETY: calls on the main thread, on this page's own controller, with a valid name.
        unsafe {
            let world = WKContentWorld::worldWithName(ns_string!("combine"), mtm);
            let handler = ProtocolObject::from_ref(&*this);
            let name = NSString::from_str(HANDLER);
            content.addScriptMessageHandler_contentWorld_name(handler, &world, &name);
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly_inContentWorld(
                WKUserScript::alloc(mtm),
                &source,
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
                &world,
            );
            content.addUserScript(&script);
        }
        this
    }

    /// Asks the page where it is now, which it may not have told yet, and calls `then` when it has
    /// said so or can't. One that hangs never does.
    pub fn look(&self, web: &WKWebView, then: impl Fn() + 'static, mtm: MainThreadMarker) {
        let this = self.retain();
        let done = RcBlock::new(move |said: *mut AnyObject, _: *mut NSError| {
            // SAFETY: WebKit passes null or a live object.
            let said = unsafe { said.as_ref() }.and_then(|said| said.downcast_ref::<NSString>());
            let told = said.filter(|said| said.length() <= MESSAGE_MAX);
            if let Some(told) = told.and_then(|said| spots(&text(said, MESSAGE_MAX))) {
                this.ivars().now.replace(told);
            }
            then();
        });
        // SAFETY: a public call on the main thread, in the world the script runs in.
        unsafe {
            let world = WKContentWorld::worldWithName(ns_string!("combine"), mtm);
            web.evaluateJavaScript_inFrame_inContentWorld_completionHandler(
                &NSString::from_str(NOW),
                None,
                &world,
                Some(&done),
            );
        }
    }

    /// Where it was when it last told.
    pub fn spots(&self) -> Vec<Spot> {
        self.ivars().now.borrow().clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_numbers_and_short_names_are_kept() {
        let one = r##"[{"at":"","x":0,"y":812.5},{"at":"#list","x":1,"y":2}]"##;
        assert_eq!(spots(one).unwrap().len(), 2);
        assert_eq!(spots("[]"), Some(Vec::new()));
        for bad in ["", "1", "{}"] {
            assert_eq!(spots(bad), None, "{bad}");
        }
        // What can't be kept goes alone.
        let long = format!(r#"{{"at":"{}","x":0,"y":0}}"#, "a".repeat(101));
        for bad in [&long, r#"{"at":"","x":null,"y":0}"#, "7"] {
            let kept = spots(&format!(r##"[{bad},{{"at":"#list","x":1,"y":2}}]"##)).unwrap();
            assert_eq!(kept.len(), 1, "{bad}");
            assert_eq!(kept[0].at, "#list");
        }
        // As long as the script lets through, though it is more in bytes.
        let wide = format!(r#"[{{"at":"{}","x":0,"y":0}}]"#, "\u{4e2d}".repeat(100));
        assert_eq!(spots(&wide).unwrap().len(), 1);
        let many = format!("[{}]", [r#"{"at":"","x":0,"y":0}"#; 9].join(","));
        assert_eq!(spots(&many).unwrap().len(), SPOTS_MAX);
        // A name goes back into a script as a JSON text.
        let odd = r##"[{"at":"#\"];alert(1)//","x":0,"y":0}]"##;
        let again = serde_json::to_string(&spots(odd).unwrap()).unwrap();
        assert!(again.contains(r##"#\"];alert(1)//"##), "{again}");
    }
}

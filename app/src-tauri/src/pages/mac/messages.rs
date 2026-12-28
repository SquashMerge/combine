//! A page's console. A script put in before the page's own passes on what the page logs; the
//! handler takes it as text and nothing else, since the page can call it too.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler};
use serde::Deserialize;

use super::super::console::{ConsoleLine, Level};
use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::border::{answer, text};

pub const HANDLER: &str = "combinePageConsole";
/// The most UTF-16 units of a message. The script's own are far shorter.
pub const MESSAGE_MAX: usize = 32 * 1024;

pub const CONSOLE_SCRIPT: &str = r#"(() => {
  const bridge = window.webkit.messageHandlers.combinePageConsole;
  const post = bridge.postMessage.bind(bridge);
  const { stringify } = JSON;
  // JSON writes half a character in a way that isn't read back.
  const whole = Function.prototype.call.bind(String.prototype.toWellFormed);
  const say = (level, text, source, line) => {
    try {
      post(stringify({
        level,
        text: whole(String(text).slice(0, 4096)),
        source: source ? whole(String(source).slice(0, 512)) : null,
        line: line > 0 ? line : null,
      }));
    } catch {}
  };
  const shown = (value) => {
    if (typeof value === "string") return value;
    if (value instanceof Error) {
      return value.stack ? `${value}\n${value.stack}` : String(value);
    }
    if (typeof value === "object" && value !== null) {
      try {
        const text = stringify(value);
        if (text !== undefined) return text;
      } catch {}
    }
    return String(value);
  };
  const levels = { debug: "debug", log: "log", info: "info", warn: "warn", error: "error" };
  for (const [name, level] of Object.entries(levels)) {
    const own = console[name].bind(console);
    console[name] = (...values) => {
      own(...values);
      let text = "";
      try {
        text = values.slice(0, 50).map(shown).join(" ");
      } catch {}
      say(level, text);
    };
  }
  addEventListener("error", (event) => {
    if (event.message) say("error", event.message, event.filename, event.lineno);
  });
  addEventListener("unhandledrejection", (event) => {
    let text = "";
    try {
      text = shown(event.reason);
    } catch {}
    say("error", `Unhandled rejection: ${text}`);
  });
  addEventListener("securitypolicyviolation", (event) => {
    const what = event.blockedURI || "something";
    say("refused", `The page may not reach ${what} (${event.effectiveDirective}).`,
      event.sourceFile, event.lineNumber);
  });
})();"#;

#[derive(Deserialize)]
struct Line {
    level: String,
    text: String,
    source: Option<String>,
    line: Option<u32>,
}

/// The line a message holds, or none for one the script didn't make.
fn line(message: &str) -> Option<ConsoleLine> {
    let line: Line = serde_json::from_str(message).ok()?;
    let level = match line.level.as_str() {
        "debug" => Level::Debug,
        "log" => Level::Log,
        "info" => Level::Info,
        "warn" => Level::Warn,
        "error" => Level::Error,
        "refused" => Level::Refused,
        _ => return None,
    };
    Some(ConsoleLine::new(level, line.text, line.source, line.line))
}

/// A message, if it is a text. A page can send any value, and for some, such as `undefined`, WebKit
/// gives null, though it declares that it never does.
pub fn body_text(message: &WKScriptMessage) -> Option<Retained<NSString>> {
    // SAFETY: a getter of a live message, which gives an object or null.
    let body: Option<Retained<AnyObject>> = unsafe { msg_send![message, body] };
    body?.downcast::<NSString>().ok()
}

/// A message's text, if it is one of a script's size.
pub fn body(message: &WKScriptMessage) -> Option<String> {
    let body = body_text(message)?;
    (body.length() <= MESSAGE_MAX).then(|| text(&body, MESSAGE_MAX))
}

pub struct Ivars {
    view: ViewId,
    reports: EngineReports,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageMessages"]
    #[ivars = Ivars]
    pub struct Messages;

    unsafe impl NSObjectProtocol for Messages {}

    unsafe impl WKScriptMessageHandler for Messages {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _: *const AnyObject, message: Option<&WKScriptMessage>) {
            let Ivars { view, reports } = self.ivars();
            answer(*view, reports, (), || {
                reports.line(*view, || body(message?).as_deref().and_then(line));
            });
        }
    }
);

impl Messages {
    pub fn new(view: ViewId, reports: EngineReports, mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(Ivars { view, reports });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }
}

//! The handler of a page's console (`pages/console.rs`). It takes text and nothing else, since the
//! page can call it too.

use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{WKScriptMessage, WKScriptMessageHandler};

use super::super::console::{line, MESSAGE_MAX};
use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::border::{answer, text};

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

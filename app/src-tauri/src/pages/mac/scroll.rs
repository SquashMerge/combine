//! Runs the script that says where a page is scrolled to (`pages/scroll.rs`) in a view, and keeps
//! what it last said.

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly, Message};
use objc2_foundation::{ns_string, NSError, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKUserScript,
    WKUserScriptInjectionTime, WKWebView,
};
use std::cell::RefCell;

use super::super::console::MESSAGE_MAX;
use super::super::engine::ViewId;
use super::super::scroll::{script, spots, Spot, HANDLER, NOW};
use super::super::service::EngineReports;
use super::border::{answer, text};
use super::messages::body;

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
        let source = NSString::from_str(&script(&before));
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

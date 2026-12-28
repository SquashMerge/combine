//! The way a page asks Combine for something (`pages/sdk.rs`): a message handler of its own view
//! that WebKit lets answer. It is on that view only, so who asks needs no name. Only the page's own
//! document may ask, not a frame in it.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::Instant;

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandlerWithReply, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime,
};

use super::super::console::Rate;
use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::sdk::{
    reply, said, script, Answer, Ask, Refusal, Said, Saves, ASKS_PER_SECOND, ASK_MAX, HANDLER,
    WAITING_MAX,
};
use super::super::service::EngineReports;
use super::border::{answer, text};
use super::messages::body_text;

type Reply = RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>;

pub struct Ivars {
    view: ViewId,
    reports: EngineReports,
    saves: Saves,
    /// What a page whose saves go nowhere saved.
    kept: RefCell<Option<String>>,
    started: Instant,
    rate: RefCell<Rate>,
    calls: Cell<u64>,
    waiting: RefCell<BTreeMap<u64, Reply>>,
    /// The theme's number and text, and who waits for the next one.
    theme: RefCell<(u64, String)>,
    follows: RefCell<Option<Reply>>,
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageSdk"]
    #[ivars = Ivars]
    pub struct Sdk;

    unsafe impl NSObjectProtocol for Sdk {}

    unsafe impl WKScriptMessageHandlerWithReply for Sdk {
        #[unsafe(method(userContentController:didReceiveScriptMessage:replyHandler:))]
        fn received(
            &self,
            _: *const AnyObject,
            message: Option<&WKScriptMessage>,
            answered: &Block<dyn Fn(*mut AnyObject, *mut NSString)>,
        ) {
            let Ivars { view, reports, .. } = self.ivars();
            answer(*view, reports, (), || self.asked(message, &answered.copy()));
        }
    }
);

fn give(to: &Reply, text: &str) {
    let text = NSString::from_str(text);
    to.call((
        Retained::as_ptr(&text).cast_mut().cast(),
        std::ptr::null_mut(),
    ));
}

fn end(to: &Reply, answer: Answer) {
    give(to, &reply(&answer));
}

impl Sdk {
    /// Gives the page of `view` its `window.combine`.
    pub fn give(
        view: ViewId,
        saves: Saves,
        theme: (u64, String),
        content: &WKUserContentController,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let source = NSString::from_str(&script(&theme.1));
        let this = Self::alloc(mtm).set_ivars(Ivars {
            view,
            reports,
            saves,
            kept: RefCell::default(),
            started: Instant::now(),
            rate: RefCell::default(),
            calls: Cell::new(0),
            waiting: RefCell::default(),
            theme: RefCell::new(theme),
            follows: RefCell::default(),
        });
        // SAFETY: `init` of NSObject.
        let this: Retained<Self> = unsafe { msg_send![super(this), init] };
        // SAFETY: calls on the main thread, on this page's own controller, with a valid name.
        unsafe {
            content.addScriptMessageHandlerWithReply_contentWorld_name(
                ProtocolObject::from_ref(&*this),
                &WKContentWorld::pageWorld(mtm),
                &NSString::from_str(HANDLER),
            );
            let script = WKUserScript::initWithSource_injectionTime_forMainFrameOnly(
                WKUserScript::alloc(mtm),
                &source,
                WKUserScriptInjectionTime::AtDocumentStart,
                true,
            );
            content.addUserScript(&script);
        }
        this
    }

    fn asked(&self, message: Option<&WKScriptMessage>, to: &Reply) {
        let ivars = self.ivars();
        let second = ivars.started.elapsed().as_secs();
        if ivars.rate.borrow_mut().count(second) > ASKS_PER_SECOND {
            return end(to, Err(Refusal::too_many()));
        }
        let odd = || Refusal::new("failed", "Combine doesn't know what the page asks for.");
        // SAFETY: getters of a live message.
        let own = message.filter(|message| unsafe { message.frameInfo().isMainFrame() });
        let Some(asked) = own.and_then(body_text) else {
            return end(to, Err(odd()));
        };
        if asked.length() > ASK_MAX {
            return end(to, Err(Refusal::too_large()));
        }
        match said(text(&asked, ASK_MAX)) {
            None => end(to, Err(odd())),
            Some(Said::Theme(known)) => {
                // A document that was replaced may still wait.
                if let Some(before) = ivars.follows.take() {
                    end(&before, Ok(None));
                }
                let theme = ivars.theme.borrow();
                if theme.0 == known {
                    ivars.follows.replace(Some(to.clone()));
                } else {
                    end(to, Ok(Some(theme.1.clone())));
                }
            }
            Some(Said::Data(ask)) => self.data(ask, to),
        }
    }

    fn data(&self, ask: Ask, to: &Reply) {
        let ivars = self.ivars();
        if matches!(&ask, Ask::Save(json) if json.len() >= ASK_MAX) {
            return end(to, Err(Refusal::too_large()));
        }
        if ivars.saves == Saves::InView {
            let found = match ask {
                Ask::Load => ivars.kept.borrow().clone(),
                Ask::Save(json) => {
                    ivars.kept.replace(Some(json));
                    None
                }
            };
            return end(to, Ok(found));
        }
        if ivars.waiting.borrow().len() >= WAITING_MAX {
            return end(to, Err(Refusal::too_many()));
        }
        let call = ivars.calls.get() + 1;
        ivars.calls.set(call);
        ivars.waiting.borrow_mut().insert(call, to.clone());
        let asked = ViewEvent::Asked { call, ask };
        ivars.reports.send(EngineEvent::View(ivars.view, asked));
    }

    /// Ends the page's call with this number.
    pub fn answer(&self, call: u64, answer: Answer) {
        let to = self.ivars().waiting.borrow_mut().remove(&call);
        if let Some(to) = to {
            end(&to, answer);
        }
    }

    /// Combine looks another way.
    pub fn theme(&self, theme: (u64, String)) {
        let follows = self.ivars().follows.take();
        if let Some(follows) = follows {
            end(&follows, Ok(Some(theme.1.clone())));
        }
        self.ivars().theme.replace(theme);
    }

    /// Ends every call, since the page goes.
    pub fn end(&self) {
        let waiting = self.ivars().waiting.take();
        for to in waiting.values() {
            end(to, Err(Refusal::ended()));
        }
        if let Some(follows) = self.ivars().follows.take() {
            end(&follows, Ok(None));
        }
    }
}

//! The way a page asks Combine for something (`pages/sdk.rs`, `pages/calls.rs`): a message handler
//! of its own view that WebKit lets answer. It is on that view only, so who asks needs no name. Only
//! the page's own document may ask, not a frame in it.

use block2::{Block, RcBlock};
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandlerWithReply, WKUserContentController,
    WKUserScript, WKUserScriptInjectionTime,
};

use super::super::calls::{Asked, Calls, Reply, Sent};
use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::gesture::Gestures;
use super::super::results::News;
use super::super::sdk::{script, Answer, Feed, Saves, Way, ASK_MAX, HANDLER};
use super::super::service::EngineReports;
use super::border::{answer, text};
use super::messages::body_text;

/// WebKit's way to answer one call.
type Answered = RcBlock<dyn Fn(*mut AnyObject, *mut NSString)>;

impl Reply for Answered {
    fn give(&self, text: &str) {
        let text = NSString::from_str(text);
        self.call((
            Retained::as_ptr(&text).cast_mut().cast(),
            std::ptr::null_mut(),
        ));
    }
}

pub struct Ivars {
    view: ViewId,
    reports: EngineReports,
    calls: Calls<Answered>,
    /// The user's input in the view.
    gestures: Gestures,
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

impl Sdk {
    /// Gives the page whose gestures these are its `window.combine`.
    pub fn give(
        saves: Saves,
        theme: News,
        (feed, news, selection): (Feed, News, News),
        gestures: Gestures,
        content: &WKUserContentController,
        reports: EngineReports,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let source = NSString::from_str(&script(&theme.1, feed, Way::Handler));
        let this = Self::alloc(mtm).set_ivars(Ivars {
            view: gestures.view(),
            reports,
            calls: Calls::new(saves, theme, news, selection),
            gestures,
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

    fn asked(&self, message: Option<&WKScriptMessage>, to: &Answered) {
        let Ivars {
            view,
            reports,
            calls,
            gestures,
        } = self.ivars();
        let sent = || {
            // SAFETY: getters of a live message.
            let own = message.filter(|message| unsafe { message.frameInfo().isMainFrame() });
            own.and_then(body_text).map(|asked| Sent {
                units: asked.length(),
                read: move || text(&asked, ASK_MAX),
            })
        };
        let event = match calls.asked(sent, to) {
            Some(Asked::Data(call, ask)) => ViewEvent::Asked { call, ask },
            // The user's input arrives on this thread too, and before what the page makes of it.
            Some(Asked::Act(act)) => ViewEvent::Acts {
                act,
                document: gestures.document(),
                watch: reports.watch(),
                gesture: gestures.now(),
            },
            None => return,
        };
        reports.send(EngineEvent::View(*view, event));
    }

    /// Ends the page's call with this number.
    pub fn answer(&self, call: u64, answer: &Answer) {
        self.ivars().calls.answer(call, answer);
    }

    /// Combine looks another way.
    pub fn theme(&self, theme: News) {
        self.ivars().calls.theme(theme);
    }

    /// There is something newer to say of what the page's panel loaded.
    pub fn news(&self, news: News) {
        self.ivars().calls.news(news);
    }

    /// Something else is selected.
    pub fn selection(&self, now: News) {
        self.ivars().calls.selection(now);
    }

    /// Ends every call, since the page goes.
    pub fn end(&self) {
        self.ivars().calls.end();
    }
}

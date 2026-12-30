//! Our own scripts in a page (`steps/`).

use std::cell::{Cell, OnceCell};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject};
use objc2::{define_class, msg_send, DefinedClass, MainThreadMarker, MainThreadOnly};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSObject, NSObjectProtocol, NSString};
use objc2_web_kit::{
    WKContentWorld, WKScriptMessage, WKScriptMessageHandler, WKUserContentController, WKWebView,
};

use super::super::engine::{InputMade, NotMade, Script, ScriptAnswer};
use super::super::gesture::Gestures;
use super::super::steps::{AGENT_WORLD, ANSWER_MAX, FIND, GUARD, WRITE, WRITES};
use super::border::caught;

thread_local! {
    /// The world of [`FIND`], where it keeps the numbers of a page's controls. WebKit makes a new one
    /// by the same name once nobody holds the last.
    static WORLD: OnceCell<Retained<WKContentWorld>> = const { OnceCell::new() };
}

fn world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    let name = NSString::from_str(AGENT_WORLD);
    // SAFETY: on the main thread; the name is ours.
    let made = || unsafe { WKContentWorld::worldWithName(&name, mtm) };
    WORLD.with(|world| world.get_or_init(made).clone())
}

/// Runs a script as the body of a function that gets what it is told as `call`.
pub fn run(web: &WKWebView, script: &Script, answer: ScriptAnswer, mtm: MainThreadMarker) {
    let (body, call, world) = match script {
        Script::Find(call) | Script::Change(call) => (FIND, call, world(mtm)),
        // SAFETY: on the main thread.
        Script::Guard(call) => (GUARD, call, unsafe { WKContentWorld::pageWorld(mtm) }),
    };
    let answer = Cell::new(Some(answer));
    let done = RcBlock::new(move |value: *mut AnyObject, _: *mut NSError| {
        caught(|| {
            let Some(answer) = answer.take() else { return };
            // SAFETY: WebKit passes null or an object that lives for the call.
            let text = unsafe { value.as_ref() }.and_then(|value| value.downcast_ref::<NSString>());
            let text = text.filter(|text| text.length() <= ANSWER_MAX);
            answer(text.map(NSString::to_string));
        });
    });
    start(web, body, ("call", call), &world, &done);
}

/// Calls a script as the body of a function with one argument.
fn start(
    web: &WKWebView,
    body: &str,
    (name, told): (&str, &str),
    world: &WKContentWorld,
    done: &RcBlock<dyn Fn(*mut AnyObject, *mut NSError)>,
) {
    let told = NSString::from_str(told);
    let told: &AnyObject = &told;
    let told = NSDictionary::from_slices(&[&*NSString::from_str(name)], &[told]);
    // SAFETY: a public call on the main thread, with an object WebKit can pass on, and the block
    // type it calls.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(body),
            Some(&told),
            None,
            world,
            Some(done),
        );
    }
}

/// Writes a text into the page. `made` hears when the page couldn't be asked, or took none.
pub fn write(web: &WKWebView, text: &str, made: InputMade, mtm: MainThreadMarker) {
    let made = Cell::new(Some(made));
    let done = RcBlock::new(move |took: *mut AnyObject, _: *mut NSError| {
        caught(|| {
            let Some(made) = made.take() else { return };
            // SAFETY: WebKit passes null or an object that lives for the call.
            let took = unsafe { took.as_ref() }.and_then(|took| took.downcast_ref::<NSNumber>());
            made(match took.map(NSNumber::as_bool) {
                Some(true) => Ok(()),
                Some(false) => Err(NotMade::NotTaken),
                None => Err(NotMade::No),
            });
        });
    });
    start(web, WRITE, ("text", text), &world(mtm), &done);
}

define_class!(
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombinePageWrites"]
    #[ivars = Gestures]
    struct Writes;

    unsafe impl NSObjectProtocol for Writes {}

    unsafe impl WKScriptMessageHandler for Writes {
        #[unsafe(method(userContentController:didReceiveScriptMessage:))]
        fn received(&self, _: *const AnyObject, _: Option<&WKScriptMessage>) {
            caught(|| self.ivars().made());
        }
    }
);

/// Has a text that goes into an agent's copy count there as the user's. What the page asks as it
/// gets the text comes after the word of it, so that counts already. To be called before the view
/// loads anything.
pub fn count(content: &WKUserContentController, gestures: Gestures, mtm: MainThreadMarker) {
    let this = Writes::alloc(mtm).set_ivars(gestures);
    // SAFETY: `init` of NSObject.
    let this: Retained<Writes> = unsafe { msg_send![super(this), init] };
    // SAFETY: a call on the main thread, on this page's own controller, with a valid name. It keeps
    // the handler.
    unsafe {
        content.addScriptMessageHandler_contentWorld_name(
            ProtocolObject::from_ref(&*this),
            &world(mtm),
            &NSString::from_str(WRITES),
        );
    }
}

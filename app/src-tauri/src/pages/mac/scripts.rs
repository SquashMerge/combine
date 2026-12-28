//! Our own scripts in a page (`steps/`).

use std::cell::{Cell, OnceCell};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::MainThreadMarker;
use objc2_foundation::{NSDictionary, NSError, NSString};
use objc2_web_kit::{WKContentWorld, WKWebView};

use super::super::engine::{Script, ScriptAnswer};
use super::super::steps::{FIND, GUARD};
use super::border::caught;

/// The longest answer that is taken.
const ANSWER_MAX: usize = 512 * 1024;

thread_local! {
    /// The world of [`FIND`], where it keeps the numbers of a page's controls. WebKit makes a new one
    /// by the same name once nobody holds the last.
    static WORLD: OnceCell<Retained<WKContentWorld>> = const { OnceCell::new() };
}

fn world(mtm: MainThreadMarker) -> Retained<WKContentWorld> {
    let name = NSString::from_str("combine.agent");
    // SAFETY: on the main thread; the name is ours.
    let made = || unsafe { WKContentWorld::worldWithName(&name, mtm) };
    WORLD.with(|world| world.get_or_init(made).clone())
}

/// Runs a script as the body of a function that gets what it is told as `call`.
pub fn run(web: &WKWebView, script: &Script, answer: ScriptAnswer, mtm: MainThreadMarker) {
    let (body, call, world) = match script {
        Script::Find(call) => (FIND, call, world(mtm)),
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
    let call = NSString::from_str(call);
    let call: &AnyObject = &call;
    let told = NSDictionary::from_slices(&[&*NSString::from_str("call")], &[call]);
    // SAFETY: a public call on the main thread, with an object WebKit can pass on, and the block
    // type it calls.
    unsafe {
        web.callAsyncJavaScript_arguments_inFrame_inContentWorld_completionHandler(
            &NSString::from_str(body),
            Some(&told),
            None,
            &world,
            Some(&done),
        );
    }
}

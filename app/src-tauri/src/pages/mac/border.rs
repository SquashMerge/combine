//! The border between WebKit and Rust. What a page does decides what WebKit hands over, so nothing
//! that comes in is taken for granted: an object may be null, and a text may not be Unicode. And
//! nothing gets out but an answer: a Rust panic or an Objective-C exception that went on into
//! WebKit would end the app.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::ptr::NonNull;

use objc2::exception;
use objc2_foundation::{NSError, NSRange, NSString};

use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::service::EngineReports;

/// What `call` gives, or none when it panicked or threw.
pub fn caught<T>(call: impl FnOnce() -> T) -> Option<T> {
    // In this order: `catch_unwind` ends the app at an exception, and `catch` lets a panic by.
    let call = AssertUnwindSafe(|| exception::catch(AssertUnwindSafe(call)));
    match catch_unwind(call) {
        Ok(Ok(value)) => Some(value),
        Ok(Err(thrown)) => {
            let what = thrown.map_or_else(|| "nothing".to_owned(), |thrown| format!("{thrown:?}"));
            eprintln!("web pages: the system threw {what}");
            None
        }
        // The panic hook has said it.
        Err(_) => None,
    }
}

/// Answers a call WebKit makes for `view`. When Combine fails at it the answer is `otherwise`, and
/// the page is ended, which its tile says.
pub fn answer<T>(
    view: ViewId,
    reports: &EngineReports,
    otherwise: T,
    call: impl FnOnce() -> T,
) -> T {
    caught(call).unwrap_or_else(|| {
        reports.send(EngineEvent::View(view, ViewEvent::Broke));
        otherwise
    })
}

/// The first `max` UTF-16 units of a text, with a mark for half a character. A page's text can
/// hold such halves, which `NSString`'s own conversions give null for.
pub fn text(string: &NSString, max: usize) -> String {
    let mut units = vec![0u16; string.length().min(max)];
    if let Some(start) = NonNull::new(units.as_mut_ptr()).filter(|_| !units.is_empty()) {
        // SAFETY: the range is within the string, and `units` has room for it.
        unsafe { string.getCharacters_range(start, NSRange::new(0, units.len())) };
    }
    if units.len() < string.length() && units.last().is_some_and(|unit| unit & 0xfc00 == 0xd800) {
        // The cut went through a character.
        units.pop();
    }
    String::from_utf16_lossy(&units)
}

const ERROR_MAX: usize = 1024;

/// What went wrong, as the system puts it. Null when it doesn't say.
pub fn error_text(error: *mut NSError) -> String {
    // SAFETY: the system passes null or an error that lives for the call.
    unsafe { error.as_ref() }.map_or_else(
        || "no reason was given".to_owned(),
        |error| text(&error.localizedDescription(), ERROR_MAX),
    )
}

#[cfg(test)]
mod tests {
    use objc2::rc::Retained;
    use objc2::{msg_send, AllocAnyThread};

    use super::super::super::service::PagesQueue;
    use super::*;

    fn string(units: &[u16]) -> Retained<NSString> {
        // SAFETY: the call copies as many units as it is told there are.
        unsafe {
            msg_send![NSString::alloc(), initWithCharacters: units.as_ptr(), length: units.len()]
        }
    }

    #[test]
    fn half_a_character_is_marked_and_a_text_is_cut_between_two() {
        assert_eq!(text(&string(&[0x61, 0xd83d, 0x62]), 9), "a\u{fffd}b");
        assert_eq!(text(&string(&[0xdc00]), 9), "\u{fffd}");
        assert_eq!(text(&string(&[]), 9), "");
        let smile: Vec<u16> = "a😀b".encode_utf16().collect();
        assert_eq!(text(&string(&smile), 9), "a😀b");
        assert_eq!(text(&string(&smile), 2), "a");
        assert_eq!(text(&string(&smile), 3), "a😀");
        assert_eq!(text(&string(&smile), 0), "");
    }

    #[test]
    fn a_panic_and_an_exception_end_the_page_and_not_the_app() {
        let queue = PagesQueue::default();
        let reports = queue.engine();
        let view = ViewId(3);
        assert!(answer(view, &reports, false, || true));
        assert!(queue.reported().is_none());
        assert!(!answer(view, &reports, false, || panic!("as if")));
        let broke = Some(EngineEvent::View(view, ViewEvent::Broke));
        assert_eq!(queue.reported(), broke);
        let thrown = answer(view, &reports, None, || {
            // Out of the string's range, which throws.
            let string = NSString::from_str("a");
            Some(string.characterAtIndex(9))
        });
        assert_eq!((thrown, queue.reported()), (None, broke));
    }
}

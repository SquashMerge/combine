//! Events made for one page's view and handed to that view alone: not to the window, whose views
//! would give each other the keyboard, and never to the system. The page takes them for the user's.
//!
//! WebKit hands a key that the page did nothing with back to the app, which would give it to
//! whatever has the keyboard, such as a terminal. So the keys made here are remembered, and the
//! keyboard's monitor keeps them.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::ffi::c_void;
use std::ptr::{null_mut, NonNull};

use objc2::rc::Retained;
use objc2::{class, msg_send, sel, MainThreadOnly};
use objc2_app_kit::{NSCursor, NSEvent, NSEventModifierFlags, NSEventType, NSScreen};
use objc2_foundation::{NSObjectProtocol, NSPoint, NSProcessInfo, NSString};
use objc2_web_kit::WKWebView;

use super::super::engine::{Input, InputMade, Key, NotMade};
use super::super::gesture::Gestures;
use super::copy::leaves_out_covered;
use super::scripts;

/// How many of the keys made last are remembered.
const REMEMBERED: usize = 64;

thread_local! {
    /// When the keys made here were pressed. No other event has the same time.
    static MADE: RefCell<VecDeque<f64>> = const { RefCell::new(VecDeque::new()) };
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    fn CGEventCreateScrollWheelEvent2(
        source: *mut c_void,
        units: u32,
        count: u32,
        vertical: i32,
        horizontal: i32,
        depth: i32,
    ) -> *mut CgEvent;
    fn CGEventSetLocation(event: *mut CgEvent, at: NSPoint);
    fn CFRelease(object: *mut c_void);
}

#[repr(C)]
struct CgEvent([u8; 0]);

// SAFETY: the name Objective-C has for the type behind a CGEventRef.
unsafe impl objc2::RefEncode for CgEvent {
    const ENCODING_REF: objc2::Encoding =
        objc2::Encoding::Pointer(&objc2::Encoding::Struct("__CGEvent", &[]));
}

/// Whether an event was made here, and came back.
pub fn is_made(event: &NSEvent) -> bool {
    let time = event.timestamp();
    MADE.with_borrow(|made| made.iter().any(|one| *one == time))
}

fn remember(time: f64) {
    MADE.with_borrow_mut(|made| {
        if made.len() == REMEMBERED {
            made.pop_front();
        }
        made.push_back(time);
    });
}

/// A time that no key of the user's has: between two of the clock's own steps, and never twice.
fn time() -> f64 {
    let now = NSProcessInfo::processInfo().systemUptime();
    MADE.with_borrow(|made| {
        let last = made.back().copied().unwrap_or(0.0);
        if now > last {
            now
        } else {
            last + 1e-6
        }
    })
}

/// The place in the window of a point of the page.
fn in_window(web: &WKWebView, x: f64, y: f64) -> NSPoint {
    // WebKit moves the page down by what of the window covers the view's top, but not in a copy.
    let covered = if leaves_out_covered(web) {
        web.safeAreaInsets().top
    } else {
        0.0
    };
    let y = y + covered;
    let y = if web.isFlipped() {
        y
    } else {
        web.bounds().size.height - y
    };
    web.convertPoint_toView(NSPoint::new(x, y), None)
}

/// Hands an event of the mouse to a page. A press counts in `gestures`, if there are any.
fn mouse(
    web: &WKWebView,
    kind: NSEventType,
    (x, y): (f64, f64),
    pressure: f32,
    gestures: Option<&Gestures>,
) -> bool {
    let Some(window) = web.window() else {
        return false;
    };
    let event = NSEvent::mouseEventWithType_location_modifierFlags_timestamp_windowNumber_context_eventNumber_clickCount_pressure(
        kind,
        in_window(web, x, y),
        NSEventModifierFlags::empty(),
        NSProcessInfo::processInfo().systemUptime(),
        window.windowNumber(),
        None,
        0,
        isize::from(kind != NSEventType::MouseMoved),
        pressure,
    );
    let Some(event) = event else { return false };
    if let Some(gestures) = gestures {
        gestures.made();
    }
    match kind {
        NSEventType::LeftMouseDown => web.mouseDown(&event),
        NSEventType::LeftMouseUp => web.mouseUp(&event),
        _ => web.mouseMoved(&event),
    }
    true
}

/// Hands a key to a page. It counts in `gestures`, if there are any.
fn key(web: &WKWebView, kind: NSEventType, key: &Key, gestures: Option<&Gestures>) -> bool {
    let Some(window) = web.window() else {
        return false;
    };
    let mut flags = NSEventModifierFlags::empty();
    for (on, flag) in [
        (key.shift, NSEventModifierFlags::Shift),
        (key.control, NSEventModifierFlags::Control),
        (key.option, NSEventModifierFlags::Option),
        (key.with_command, NSEventModifierFlags::Command),
        // As the keys have it that write nothing.
        (
            key.plain.as_str() >= "\u{f700}",
            NSEventModifierFlags::Function,
        ),
    ] {
        if on {
            flags |= flag;
        }
    }
    let time = time();
    remember(time);
    let event = NSEvent::keyEventWithType_location_modifierFlags_timestamp_windowNumber_context_characters_charactersIgnoringModifiers_isARepeat_keyCode(
        kind,
        NSPoint::new(0.0, 0.0),
        flags,
        time,
        window.windowNumber(),
        None,
        &NSString::from_str(&key.characters),
        &NSString::from_str(&key.plain),
        false,
        key.code,
    );
    let Some(event) = event else { return false };
    if let Some(gestures) = gestures {
        gestures.made();
    }
    if kind == NSEventType::KeyDown {
        web.keyDown(&event);
        // WebKit hides the pointer while someone types, which is the user's here.
        NSCursor::setHiddenUntilMouseMoves(false);
    } else {
        web.keyUp(&event);
    }
    true
}

fn scroll(web: &WKWebView, x: f64, y: f64, dx: i32, dy: i32) -> bool {
    let Some(window) = web.window() else {
        return false;
    };
    // SAFETY: the event is made here and let go below; each call has the types it takes, and the
    // private one, without which the place is the screen's, is made only where it is.
    unsafe {
        // In points. A page scrolls down for a wheel turned towards the user, which is less than 0.
        let made = CGEventCreateScrollWheelEvent2(null_mut(), 0, 2, -dy, -dx, 0);
        let Some(made) = NonNull::new(made) else {
            return false;
        };
        let on_screen = window.convertPointToScreen(in_window(web, x, y));
        let screens = NSScreen::screens(web.mtm());
        let height = screens
            .firstObject()
            .map_or(0.0, |screen| screen.frame().size.height);
        CGEventSetLocation(
            made.as_ptr(),
            NSPoint::new(on_screen.x, height - on_screen.y),
        );
        let event: Option<Retained<NSEvent>> =
            msg_send![class!(NSEvent), eventWithCGEvent: made.as_ptr()];
        CFRelease(made.as_ptr().cast());
        let Some(event) = event else { return false };
        if !event.respondsToSelector(sel!(_eventRelativeToWindow:)) {
            return false;
        }
        let event: Option<Retained<NSEvent>> = msg_send![&*event, _eventRelativeToWindow: &*window];
        let Some(event) = event else { return false };
        web.scrollWheel(&event);
    }
    true
}

/// Makes an event for a page. `made` hears why, when it couldn't be made. In an agent's copy, whose
/// `gestures` these are, a click and what is typed count as the user's do in theirs, from just before
/// the page gets them: one that it doesn't get counts for nothing. In the page the user has open they
/// never do.
pub fn make(web: &WKWebView, input: &Input, gestures: Option<&Gestures>, made: InputMade) {
    let done = match input {
        Input::Move { x, y } => mouse(web, NSEventType::MouseMoved, (*x, *y), 0.0, None),
        Input::Click { x, y } => {
            mouse(web, NSEventType::LeftMouseDown, (*x, *y), 1.0, gestures)
                && mouse(web, NSEventType::LeftMouseUp, (*x, *y), 0.0, None)
        }
        Input::KeyDown(pressed) => key(web, NSEventType::KeyDown, pressed, gestures),
        Input::KeyUp(pressed) => key(web, NSEventType::KeyUp, pressed, None),
        // It counts by `scripts::count`, since only the page's process knows if it takes a text.
        Input::Text(text) => return scripts::write(web, text, made, web.mtm()),
        Input::Scroll { x, y, dx, dy } => scroll(web, *x, *y, *dx, *dy),
    };
    made(done.then_some(()).ok_or(NotMade::No));
}

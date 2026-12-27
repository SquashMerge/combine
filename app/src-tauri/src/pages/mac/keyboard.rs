//! Who has the keyboard. WebKit gives it to any view whose page calls `focus()`, so a page could
//! take it from a terminal being typed in. Here a view gives the keyboard up only when the user
//! pressed another view, or when Combine itself moves it. Combine's own shortcuts work while a
//! page has it, and Escape gives it back when the page has no use for that key.
//!
//! It watches this app's own events only, and does nothing at all while no page is open.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel, ClassType, MainThreadMarker};
use objc2_app_kit::{NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView};
use objc2_foundation::NSString;
use objc2_web_kit::WKWebView;

use super::super::engine::{EngineEvent, ViewEvent, ViewId};
use super::super::service::EngineReports;
use super::border::caught;

const ESCAPE: u16 = 53;

/// A shortcut of Combine's (`app/web/src/shell/useGlobalShortcut.ts`), always with Command: the
/// character, the key's place on the keyboard, and whether Shift is part of it.
struct Shortcut {
    key: &'static str,
    code: u16,
    shift: bool,
    /// The key counts by its place alone.
    by_place: bool,
}

const SHORTCUTS: [Shortcut; 4] = [
    Shortcut {
        key: "k",
        code: 40,
        shift: false,
        by_place: false,
    },
    Shortcut {
        key: ",",
        code: 43,
        shift: false,
        by_place: false,
    },
    Shortcut {
        key: "BracketLeft",
        code: 33,
        shift: true,
        by_place: true,
    },
    Shortcut {
        key: "BracketRight",
        code: 30,
        shift: true,
        by_place: true,
    },
];

/// The shortcuts, as the webview's own test reads them.
#[cfg(test)]
pub fn shortcuts() -> Vec<(&'static str, bool)> {
    SHORTCUTS.iter().map(|one| (one.key, one.shift)).collect()
}

struct Page {
    view: Retained<NSView>,
    id: ViewId,
    reports: EngineReports,
}

#[derive(Default)]
struct Keyboard {
    /// The view of Combine's own page.
    app: Option<Retained<NSView>>,
    pages: Vec<Page>,
}

thread_local! {
    static KEYBOARD: RefCell<Keyboard> = RefCell::default();
    /// The view the user or Combine gave the keyboard to last. Compared, never read through.
    static HOLDER: Cell<*const NSView> = const { Cell::new(std::ptr::null()) };
    /// When the last Escape was pressed that a page got.
    static ESCAPED: Cell<f64> = const { Cell::new(0.0) };
    static WATCHED: Cell<bool> = const { Cell::new(false) };
}

/// Whether `view` keeps the keyboard, whoever asks for it.
fn keeps(view: *const NSView) -> bool {
    KEYBOARD.with_borrow(|keyboard| {
        let known = |one: &Retained<NSView>| Retained::as_ptr(one) == view;
        !keyboard.pages.is_empty()
            && HOLDER.get() == view
            && (keyboard.app.as_ref().is_some_and(known)
                || keyboard.pages.iter().any(|page| known(&page.view)))
    })
}

unsafe extern "C-unwind" fn resign(this: *mut AnyObject, _: Sel) -> Bool {
    if caught(|| keeps(this.cast_const().cast())).unwrap_or(false) {
        return Bool::NO;
    }
    // SAFETY: `this` is a view of the class this was added to, a subclass of WKWebView.
    unsafe { msg_send![super(this, WKWebView::class()), resignFirstResponder] }
}

/// The class of a view as it was made; one that is observed has another for a while.
fn class_of(view: &NSView) -> &'static AnyClass {
    // SAFETY: `class` of any object gives a class, which lives for good.
    unsafe { msg_send![view, class] }
}

fn add_rule(class: &'static AnyClass) {
    let class = std::ptr::from_ref(class).cast_mut();
    // SAFETY: the method has the signature its types name (`B@:`), and its class inherits
    // `resignFirstResponder` from WKWebView. If it has one of its own, nothing is changed.
    let added = unsafe {
        let resign: Imp = std::mem::transmute::<
            unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool,
            Imp,
        >(resign);
        objc2::ffi::class_addMethod(class, sel!(resignFirstResponder), resign, c"B@:".as_ptr())
    };
    if !added.as_bool() {
        eprintln!("a web page may take the keyboard by itself: the view has a rule of its own");
    }
}

/// Sets the rule up for the window Combine's page is in.
pub fn watch(app: &Retained<NSView>) {
    KEYBOARD.with_borrow_mut(|keyboard| keyboard.app = Some(app.clone()));
    HOLDER.set(Retained::as_ptr(app));
    if WATCHED.replace(true) {
        return;
    }
    // Combine's view and the pages' are of one class, wry's.
    add_rule(class_of(app));
    let seen = RcBlock::new(|event: NonNull<NSEvent>| -> *mut NSEvent {
        // SAFETY: AppKit passes a live event, on the main thread.
        let look = |mtm| caught(|| pass(unsafe { event.as_ref() }, mtm)).unwrap_or(true);
        let passes = MainThreadMarker::new().is_none_or(look);
        if passes {
            event.as_ptr()
        } else {
            std::ptr::null_mut()
        }
    });
    let mask = NSEventMask::LeftMouseDown
        | NSEventMask::RightMouseDown
        | NSEventMask::OtherMouseDown
        | NSEventMask::KeyDown;
    // SAFETY: the block gives back the event it got, or null.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &seen) };
    // It stays for as long as the app runs.
    std::mem::forget(monitor);
}

/// Looks at an event before the window gets it. False when it goes no further.
fn pass(event: &NSEvent, mtm: MainThreadMarker) -> bool {
    let Some(app) = KEYBOARD
        .with_borrow(|keyboard| keyboard.app.clone().filter(|_| !keyboard.pages.is_empty()))
    else {
        return true;
    };
    let same = event.window(mtm) == app.window();
    if !same {
        return true;
    }
    if event.r#type() == NSEventType::KeyDown {
        return key(event);
    }
    press(event, &app);
    true
}

fn press(event: &NSEvent, app: &Retained<NSView>) {
    let Some(window) = app.window() else { return };
    // SAFETY: plain getters of live views.
    let frame = window
        .contentView()
        .and_then(|view| unsafe { view.superview() });
    let mut hit = frame.and_then(|frame| frame.hitTest(event.locationInWindow()));
    while let Some(view) = hit {
        let page = KEYBOARD.with_borrow(|keyboard| {
            let page = keyboard.pages.iter().find(|page| page.view == view);
            page.map(|page| (page.id, page.reports.clone()))
        });
        if page.is_some() || view == *app {
            // A press that only brings the window to the front isn't given to the view.
            if window.isKeyWindow() || view.acceptsFirstMouse(Some(event)) {
                HOLDER.set(Retained::as_ptr(&view));
                if let Some((id, reports)) = page {
                    reports.send(EngineEvent::View(id, ViewEvent::Pressed));
                }
            }
            return;
        }
        // SAFETY: as above.
        hit = unsafe { view.superview() };
    }
}

fn is_shortcut(event: &NSEvent, flags: NSEventModifierFlags) -> bool {
    let shift = flags.contains(NSEventModifierFlags::Shift);
    if flags & !NSEventModifierFlags::Shift != NSEventModifierFlags::Command {
        return false;
    }
    let typed = event.charactersIgnoringModifiers();
    let typed = typed.map(|typed| typed.to_string().to_lowercase());
    SHORTCUTS.iter().any(|one| {
        let by_key = !one.by_place && typed.as_deref() == Some(one.key);
        one.shift == shift && (by_key || event.keyCode() == one.code)
    })
}

fn key(event: &NSEvent) -> bool {
    let page = KEYBOARD.with_borrow(|keyboard| {
        let holds = |page: &&Page| Retained::as_ptr(&page.view) == HOLDER.get();
        let page = keyboard.pages.iter().find(holds);
        page.map(|page| (page.id, page.reports.clone()))
    });
    let Some((id, reports)) = page else {
        return true;
    };
    let every = NSEventModifierFlags::Command
        | NSEventModifierFlags::Shift
        | NSEventModifierFlags::Control
        | NSEventModifierFlags::Option;
    let flags = event.modifierFlags() & every;
    if is_shortcut(event, flags) {
        take_back();
        return true;
    }
    if event.keyCode() == ESCAPE && flags.is_empty() {
        // WebKit sends a key again that the page did nothing with. It is the same event, and no
        // script can make one.
        if ESCAPED.replace(event.timestamp()) == event.timestamp() {
            take_back();
            reports.send(EngineEvent::View(id, ViewEvent::LeftByKey));
            return false;
        }
    }
    true
}

fn give(view: &NSView) {
    HOLDER.set(view);
    if let Some(window) = view.window() {
        window.makeFirstResponder(Some(view));
    }
}

/// Gives the keyboard to Combine's own page. It brings no window to the front.
pub fn give_app() {
    let app = KEYBOARD.with_borrow(|keyboard| keyboard.app.clone());
    if let Some(app) = app {
        give(&app);
    }
}

/// Leaves the focus of Combine's page where a key types nothing: at a tab, or nowhere.
const REST: &str = "{
  const at = document.activeElement;
  if (at !== null && at.getAttribute('role') !== 'tab') at.blur();
}";

/// Gives the keyboard back from a page. What the user goes on typing was meant for the page, so it
/// mustn't get to the terminal that had the focus before. The tile moves the focus to the page's
/// tab as soon as it hears of the press; this holds also before that. WebKit takes the script to the
/// page ahead of any key that comes after it.
fn take_back() {
    let app = KEYBOARD.with_borrow(|keyboard| keyboard.app.clone());
    if let Some(app) = app.and_then(|app| app.downcast::<WKWebView>().ok()) {
        // SAFETY: a public call on the main thread, without a handler.
        unsafe { app.evaluateJavaScript_completionHandler(&NSString::from_str(REST), None) };
    }
    give_app();
}

/// Gives the keyboard to a page, as the user asked.
pub fn give_page(view: &NSView) {
    give(view);
}

/// A page's view is in the window.
pub fn add(view: Retained<NSView>, id: ViewId, reports: EngineReports) {
    KEYBOARD.with_borrow_mut(|keyboard| keyboard.pages.push(Page { view, id, reports }));
}

/// A page can't be typed in any more, since it is hidden or about to go.
pub fn take_from(view: &NSView) {
    let has = HOLDER.get() == std::ptr::from_ref(view);
    let first = view
        .window()
        .and_then(|window| window.firstResponder())
        .is_some_and(|first| {
            first
                .downcast::<NSView>()
                .is_ok_and(|first| first.isDescendantOf(view))
        });
    if has || first {
        take_back();
    }
}

pub fn remove(view: &NSView) {
    take_from(view);
    KEYBOARD.with_borrow_mut(|keyboard| {
        keyboard
            .pages
            .retain(|page| !std::ptr::eq(&*page.view, view));
    });
}

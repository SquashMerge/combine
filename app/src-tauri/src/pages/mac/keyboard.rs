//! Who has the keyboard. WebKit gives it to any view whose page calls `focus()`, so a page could
//! take it from a terminal being typed in. Here a view gives the keyboard up only when the user
//! pressed another view, or when Combine itself moves it. Combine's own shortcuts work while a
//! page has it, and Escape gives it back when the page has no use for that key.
//!
//! It watches this app's own events only, and does nothing at all while no page is open.

use std::cell::{Cell, RefCell};
use std::ptr::NonNull;
use std::sync::Arc;
use std::time::{Duration, Instant};

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{msg_send, sel, ClassType, MainThreadMarker};
use objc2_app_kit::{
    NSEvent, NSEventMask, NSEventModifierFlags, NSEventType, NSView,
    NSWindowDidResignKeyNotification,
};
use objc2_foundation::{NSNotification, NSNotificationCenter, NSString};
use objc2_web_kit::WKWebView;

use super::super::engine::{EngineEvent, Key, ViewEvent, ViewId};
use super::super::gesture::Gestures;
use super::super::hold::{Hold, HoldEnd};
use super::super::service::EngineReports;
use super::super::steps::parse_key;
use super::border::caught;
use super::input;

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

/// The shortcut that a step names, such as `Meta+k` or `Shift+Meta+[`. None for any other key.
pub fn shortcut(name: &str) -> Option<Key> {
    let (before, after) = name.split_once("Meta+")?;
    if !before.is_empty() && !before.ends_with('+') {
        return None;
    }
    let mut key = parse_key(&format!("{before}{after}")).ok()?;
    let is = |one: &Shortcut| one.code == key.code && one.shift == key.shift;
    if key.control || key.option || !SHORTCUTS.iter().any(is) {
        return None;
    }
    key.with_command = true;
    Some(key)
}

struct Page {
    view: Retained<NSView>,
    id: ViewId,
    reports: EngineReports,
    /// What the page may take for the user's input.
    gestures: Gestures,
    /// The agent that uses it.
    hold: Option<Arc<Hold>>,
    /// When the user last used it.
    used: Cell<Option<Instant>>,
    /// When they last clicked or typed in it.
    user_in: Cell<Option<Instant>>,
    /// When it was last told that they scroll over it, in the events' own time.
    scrolled: Cell<Option<f64>>,
}

impl Page {
    /// The user is in the page now.
    fn taken_over(&self) {
        self.user_in.set(Some(Instant::now()));
        if let Some(hold) = &self.hold {
            hold.end(HoldEnd::UserTookOver);
        }
        // Also between an agent's calls.
        self.reports
            .send(EngineEvent::View(self.id, ViewEvent::UserIn));
    }

    fn heard(&self) -> (ViewId, EngineReports) {
        (self.id, self.reports.clone())
    }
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

/// The view that has the keyboard from now on. A page that got or lost it is told of, and what was
/// done in one that lost it counts no more.
fn moved_to(view: *const NSView) {
    let before = HOLDER.replace(view);
    if before == view {
        return;
    }
    let told: Vec<_> = KEYBOARD.with_borrow(|keyboard| {
        let pages = keyboard.pages.iter().filter_map(|page| {
            let at = Retained::as_ptr(&page.view);
            let has = at == view;
            (has || at == before).then(|| {
                page.used.set(Some(Instant::now()));
                if !has {
                    page.gestures.elsewhere();
                }
                (page.id, page.reports.clone(), has)
            })
        });
        pages.collect()
    });
    for (id, reports, has) in told {
        reports.send(EngineEvent::View(id, ViewEvent::Keyboard(has)));
    }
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
pub fn class_of(view: &NSView) -> &'static AnyClass {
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
        | NSEventMask::LeftMouseUp
        | NSEventMask::RightMouseUp
        | NSEventMask::OtherMouseUp
        | NSEventMask::ScrollWheel
        | NSEventMask::KeyDown;
    // SAFETY: the block gives back the event it got, or null.
    let monitor = unsafe { NSEvent::addLocalMonitorForEventsMatchingMask_handler(mask, &seen) };
    let left = RcBlock::new(|told: NonNull<NSNotification>| {
        // SAFETY: a live notification, on the main thread, where AppKit posts it.
        caught(|| went_away(unsafe { told.as_ref() }));
    });
    // SAFETY: the name is AppKit's, and the block takes what it is called with.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSWindowDidResignKeyNotification),
            None,
            None,
            &left,
        )
    };
    // They stay for as long as the app runs.
    std::mem::forget((monitor, observer));
}

/// Another window has the keyboard now. If it was Combine's that had it, what the user did in a page
/// before counts no more: they are at something else.
fn went_away(told: &NSNotification) {
    KEYBOARD.with_borrow(|keyboard| {
        let window = keyboard.app.as_ref().and_then(|app| app.window());
        let (Some(window), Some(left)) = (window, told.object()) else {
            return;
        };
        if std::ptr::addr_eq(Retained::as_ptr(&window), Retained::as_ptr(&left)) {
            for page in &keyboard.pages {
                page.gestures.elsewhere();
            }
        }
    });
}

/// Looks at an event before the window gets it. False when it goes no further.
fn pass(event: &NSEvent, mtm: MainThreadMarker) -> bool {
    if event.r#type() == NSEventType::KeyDown && input::is_made(event) {
        // An agent's key that its page did nothing with. It was for that page alone.
        return false;
    }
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
    if event.r#type() == NSEventType::ScrollWheel {
        scroll(event, &app);
        return true;
    }
    if matches!(
        event.r#type(),
        NSEventType::LeftMouseUp | NSEventType::RightMouseUp | NSEventType::OtherMouseUp
    ) {
        release(event);
        return true;
    }
    press(event, &app);
    true
}

/// A button was let go, maybe outside the page it was pressed in, which gets that too.
fn release(event: &NSEvent) {
    KEYBOARD.with_borrow(|keyboard| {
        for page in &keyboard.pages {
            page.gestures.release(event.buttonNumber());
        }
    });
}

/// How often it is told that the user scrolls over a page, in seconds: every turn of a wheel is
/// many events.
const SCROLL_EVERY: f64 = 0.5;

fn scroll(event: &NSEvent, app: &Retained<NSView>) {
    let at = event.timestamp();
    let Some((view, Some((id, reports)))) = under(event, app) else {
        return;
    };
    let tell = with_page(&view, |page| {
        page.used.set(Some(Instant::now()));
        let last = page.scrolled.get();
        let tell = last.is_none_or(|last| (at - last).abs() >= SCROLL_EVERY);
        if tell {
            page.scrolled.set(Some(at));
        }
        tell
    });
    if tell == Some(true) {
        reports.send(EngineEvent::View(id, ViewEvent::Used));
    }
}

fn with_page<T>(view: &NSView, look: impl FnOnce(&Page) -> T) -> Option<T> {
    KEYBOARD.with_borrow(|keyboard| {
        let is = |page: &&Page| std::ptr::eq(&*page.view, view);
        keyboard.pages.iter().find(is).map(look)
    })
}

/// Whether the user is done with a page: it doesn't have the keyboard, and they haven't used it for
/// this long.
pub fn rests(view: &NSView, long: Duration) -> bool {
    let used = with_page(view, |page| page.used.get()).flatten();
    HOLDER.get() != std::ptr::from_ref(view) && used.is_none_or(|used| used.elapsed() >= long)
}

/// The page a view shows, and who hears of it. None for Combine's own view.
type OfPage = Option<(ViewId, EngineReports)>;

/// The view an event is over, when it is Combine's own or a page's, and which page it is.
fn under(event: &NSEvent, app: &Retained<NSView>) -> Option<(Retained<NSView>, OfPage)> {
    let window = app.window()?;
    // SAFETY: plain getters of live views.
    let frame = window
        .contentView()
        .and_then(|view| unsafe { view.superview() });
    let mut hit = frame.and_then(|frame| frame.hitTest(event.locationInWindow()));
    while let Some(view) = hit {
        let page = KEYBOARD.with_borrow(|keyboard| {
            let page = keyboard.pages.iter().find(|page| page.view == view);
            page.map(Page::heard)
        });
        if page.is_some() || view == *app {
            return Some((view, page));
        }
        // SAFETY: as above.
        hit = unsafe { view.superview() };
    }
    None
}

fn press(event: &NSEvent, app: &Retained<NSView>) {
    let button = event.buttonNumber();
    KEYBOARD.with_borrow(|keyboard| {
        for page in &keyboard.pages {
            page.gestures.elsewhere();
        }
    });
    let Some((view, page)) = under(event, app) else {
        return;
    };
    KEYBOARD.with_borrow(|keyboard| {
        if let Some(page) = keyboard.pages.iter().find(|page| page.view == view) {
            page.taken_over();
        }
    });
    // A press that only brings the window to the front isn't given to the view.
    let front = app.window().is_some_and(|window| window.isKeyWindow());
    if front || view.acceptsFirstMouse(Some(event)) {
        moved_to(Retained::as_ptr(&view));
        if let Some((id, reports)) = page {
            with_page(&view, |page| {
                page.used.set(Some(Instant::now()));
                page.gestures.press(button);
            });
            reports.send(EngineEvent::View(id, ViewEvent::Pressed));
        }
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
        for page in keyboard.pages.iter().filter(|page| !holds(page)) {
            page.gestures.elsewhere();
        }
        let page = keyboard.pages.iter().find(holds);
        page.map(|page| {
            page.taken_over();
            (page.heard(), page.gestures.clone())
        })
    });
    let Some(((id, reports), gestures)) = page else {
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
    gestures.key(event.timestamp(), event.isARepeat());
    true
}

fn give(view: &NSView) {
    moved_to(view);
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

/// The same, but only from this view, and so not from what the user went on to.
pub fn give_app_from(view: &NSView) {
    if HOLDER.get() == std::ptr::from_ref(view) {
        give_app();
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

/// Whether [`watch`] was called.
pub fn is_watched() -> bool {
    WATCHED.get()
}

/// Whether `view` is the one of Combine's own page, as [`watch`] was told.
pub fn is_combines(view: &NSView) -> bool {
    KEYBOARD.with_borrow(|keyboard| {
        let app = keyboard.app.as_ref();
        app.is_some_and(|app| std::ptr::eq(&**app, view))
    })
}

/// A page's view is in the window.
pub fn add(view: Retained<NSView>, id: ViewId, reports: EngineReports, gestures: Gestures) {
    let page = Page {
        view,
        id,
        reports,
        gestures,
        hold: None,
        used: Cell::default(),
        user_in: Cell::default(),
        scrolled: Cell::default(),
    };
    KEYBOARD.with_borrow_mut(|keyboard| keyboard.pages.push(page));
}

/// An agent uses a page, or none does any more. A page the user was in for the last `alone` stays
/// theirs: a click that comes while the agent takes it is one of a page nobody held yet.
pub fn hold(view: &NSView, hold: Option<Arc<Hold>>, alone: Duration) {
    KEYBOARD.with_borrow_mut(|keyboard| {
        let its = |page: &&mut Page| std::ptr::eq(&*page.view, view);
        if let Some(page) = keyboard.pages.iter_mut().find(its) {
            let theirs = page.user_in.get().is_some_and(|at| at.elapsed() < alone);
            if let Some(hold) = hold.as_ref().filter(|_| theirs) {
                hold.end(HoldEnd::UserTookOver);
            } else if hold.is_some() {
                // From here on what the page does may come of the agent's input.
                page.gestures.forget();
            }
            page.hold = hold;
        }
    });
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

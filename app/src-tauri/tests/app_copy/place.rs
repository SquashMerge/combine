//! Where the copy's window is, and the views in it. All of this is the main thread's.

use std::cell::{OnceCell, RefCell};
use std::ptr::NonNull;
use std::sync::mpsc;

use block2::RcBlock;
use objc2::rc::Retained;
use objc2::{msg_send, sel, MainThreadMarker, MainThreadOnly, Message};
use objc2_app_kit::{
    NSApplication, NSApplicationDidChangeScreenParametersNotification, NSBox, NSBoxType, NSColor,
    NSScreen, NSView, NSWindow, NSWindowOrderingMode,
};
use objc2_foundation::{
    NSNotification, NSNotificationCenter, NSObjectProtocol, NSPoint, NSRect, NSSize, NSString,
};
use objc2_web_kit::{WKWebView, WKWebViewConfiguration};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager};

use super::copy::{end, ON_SCREEN, REFUSED};
use super::guards;

/// Far to the left of and below every screen.
const PLACE: NSPoint = NSPoint::new(-20_000.0, -20_000.0);

struct Shown {
    window: Retained<NSWindow>,
    /// The view of Combine's own page.
    main: Retained<WKWebView>,
    /// Whether it could be seen before it had its place.
    was_shown: bool,
}

thread_local! {
    static SHOWN: OnceCell<Shown> = const { OnceCell::new() };
    /// The screens a test makes up, beside the real ones.
    static SCREENS: RefCell<Vec<NSRect>> = const { RefCell::new(Vec::new()) };
    /// The views that were told to go on while they are covered. Compared, never read through.
    static WORKING: RefCell<Vec<*const WKWebView>> = const { RefCell::new(Vec::new()) };
}

fn shown<T>(call: impl FnOnce(&Shown) -> T) -> Option<T> {
    SHOWN.with(|shown| shown.get().map(call))
}

/// Gives the window its place, and from then on lets it be shown there.
pub fn put(app: &AppHandle, mtm: MainThreadMarker) {
    let main = app.get_webview_window("main").expect("the window");
    let window = main.ns_window().expect("its NSWindow").cast::<NSWindow>();
    // SAFETY: Tauri gives the window that it keeps.
    let window = unsafe { Retained::retain(window) }.expect("a window");
    let was_shown = window.isVisible();
    let (tell, told) = mpsc::channel();
    main.with_webview(move |view| {
        let _ = tell.send(view.inner() as usize);
    })
    .expect("the view");
    // On the main thread it is given at once.
    let view = told.try_recv().expect("the view") as *mut WKWebView;
    // SAFETY: wry's view, which Tauri keeps, is a WKWebView, and this is the main thread.
    let main = unsafe { Retained::retain(view) }.expect("the page's view");
    window.setFrameOrigin(PLACE);
    window.makeFirstResponder(Some(&main));
    let known = Shown {
        window,
        main,
        was_shown,
    };
    assert!(
        SHOWN.with(|shown| shown.set(known)).is_ok(),
        "it is put once"
    );
    watch_screens();
    check(mtm);
    guards::placed();
    keep(mtm);
}

/// Looks again whenever a screen comes, goes or moves.
fn watch_screens() {
    let changed = RcBlock::new(|_: NonNull<NSNotification>| {
        if let Some(mtm) = MainThreadMarker::new() {
            check(mtm);
        }
    });
    // SAFETY: a constant of AppKit, and a block of the type it calls, on this thread.
    let watching = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(NSApplicationDidChangeScreenParametersNotification),
            None,
            None,
            &changed,
        )
    };
    // For as long as the copy runs.
    std::mem::forget(watching);
}

fn touch(one: NSRect, other: NSRect) -> bool {
    let over = |a: f64, a_long: f64, b: f64, b_long: f64| a < b + b_long && b < a + a_long;
    let (a, b) = (one.origin, other.origin);
    over(a.x, one.size.width, b.x, other.size.width)
        && over(a.y, one.size.height, b.y, other.size.height)
}

fn screens(mtm: MainThreadMarker) -> Vec<NSRect> {
    let mut all: Vec<_> = NSScreen::screens(mtm).iter().map(|it| it.frame()).collect();
    SCREENS.with_borrow(|made_up| all.extend(made_up));
    all
}

/// The windows that can be seen where they are, and Combine's in any case.
fn windows(mtm: MainThreadMarker) -> Vec<NSRect> {
    let all = NSApplication::sharedApplication(mtm).windows();
    let seen = all.iter().filter(|window| window.isVisible());
    let main = shown(|shown| shown.window.frame());
    seen.map(|window| window.frame()).chain(main).collect()
}

/// Ends the copy if any window of it is on a screen, even in part.
pub fn check(mtm: MainThreadMarker) {
    if SHOWN.with(|shown| shown.get().is_none()) {
        // It has no place yet, and nothing shows it before that.
        return;
    }
    let screens = screens(mtm);
    for window in windows(mtm) {
        if screens.iter().any(|screen| touch(window, *screen)) {
            end(ON_SCREEN, &format!("{window:?} is on a screen"));
        }
    }
}

/// Keeps the window shown at its place, and every page in it at work. Tauri takes a window that
/// starts hidden out once more after it is ready, and pages and windows open later, so this runs on
/// each turn.
pub fn keep(mtm: MainThreadMarker) {
    check(mtm);
    let is_out = shown(|shown| (!shown.window.isVisible()).then(|| shown.window.clone()));
    let Some(is_out) = is_out else { return };
    if let Some(window) = is_out {
        window.orderBack(None);
    }
    let views = views();
    let now: Vec<_> = views.iter().map(Retained::as_ptr).collect();
    if WORKING.with_borrow(|working| *working == now) {
        return;
    }
    for web in &views {
        // SAFETY: a private setter of WebKit's, called only where the view has it.
        unsafe {
            if !web.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
                end(REFUSED, "this macOS slows a page that nobody sees");
            }
            let _: () = msg_send![&**web, _setWindowOcclusionDetectionEnabled: false];
        }
    }
    WORKING.set(now);
}

/// Every web view in the window, from the lowest to the topmost.
fn views() -> Vec<Retained<WKWebView>> {
    let content = shown(|shown| shown.window.contentView()).flatten();
    let mut found = Vec::new();
    let mut left: Vec<Retained<NSView>> = content.into_iter().collect();
    while let Some(view) = left.pop() {
        match view.downcast::<WKWebView>() {
            Ok(web) => found.push(web),
            Err(view) => left.extend(view.subviews().to_vec().into_iter().rev()),
        }
    }
    found
}

/// Whether a page is one that a user could see. An agent's test copy of a page is not, unless it is
/// watched: it lies in a view of its own at the bottom of the window, with a plain cover of that one's
/// size right over it.
fn is_in_sight(web: &WKWebView) -> bool {
    if web.isHiddenOrHasHiddenAncestor() {
        return false;
    }
    let mut view: Retained<NSView> = Retained::into_super(web.retain());
    // SAFETY: a getter of a live view, on the main thread.
    while let Some(parent) = unsafe { view.superview() } {
        let beside = parent.subviews().to_vec();
        let at = beside.iter().position(|one| *one == view);
        let over = at.and_then(|at| beside.get(at + 1));
        if over.is_some_and(|over| over.frame() == view.frame() && is_cover(over)) {
            return false;
        }
        view = parent;
    }
    web.window().is_some()
}

/// Whether a view is a cover as the app makes them, which nothing under it shows through.
fn is_cover(view: &NSView) -> bool {
    view.downcast_ref::<NSBox>().is_some_and(|cover| {
        !cover.isHidden()
            && cover.alphaValue() >= 1.0
            && cover.boxType() == NSBoxType::Custom
            && !cover.isTransparent()
            && cover.fillColor().alphaComponent() >= 1.0
    })
}

/// How much of the top of a page's view WebKit leaves out, since the title bar covers it: nothing in an
/// agent's test copy, which the app tells it not to.
fn covered(web: &WKWebView) -> f64 {
    // SAFETY: a private getter without arguments, called only where the view has it.
    let leaves_out = unsafe {
        !web.respondsToSelector(sel!(_automaticallyAdjustsContentInsets))
            || msg_send![web, _automaticallyAdjustsContentInsets]
    };
    if leaves_out {
        web.safeAreaInsets().top
    } else {
        0.0
    }
}

/// A page and its place in a picture of the window, from that one's lower left corner.
type Placed = (Retained<WKWebView>, NSRect);

/// The pages in sight from the lowest to the topmost, each with its place in a picture of the window,
/// and the size of that. The picture has no title bar: WebKit draws a page from the top of its view,
/// while in the window it begins below the bar, and so a view that the bar covers is drawn that much
/// lower.
pub fn in_sight() -> Option<(Vec<Placed>, NSSize)> {
    let content = shown(|shown| shown.window.contentView()).flatten()?;
    let whole = content.bounds().size;
    let bar = content.safeAreaInsets().top;
    let placed = |web: Retained<WKWebView>| {
        let mut at = web.convertRect_toView(web.bounds(), Some(&content));
        if content.isFlipped() {
            at.origin.y = whole.height - at.origin.y - at.size.height;
        }
        at.origin.y -= covered(&web);
        (web, at)
    };
    let mut pages = views();
    pages.retain(|web| is_in_sight(web));
    let size = NSSize::new(whole.width, whole.height - bar);
    Some((pages.into_iter().map(placed).collect(), size))
}

pub fn title(web: &WKWebView) -> String {
    // SAFETY: a getter of a live view.
    let title = unsafe { web.title() };
    title.map(|title| title.to_string()).unwrap_or_default()
}

/// The view a call is for: Combine's own, or the page with this title.
pub fn view_of(page: Option<&str>) -> Result<Retained<WKWebView>, String> {
    let main = shown(|shown| shown.main.retain()).ok_or("the window isn't there yet")?;
    let Some(page) = page else {
        return Ok(main);
    };
    let mut pages = views();
    pages.retain(|web| *web != main && is_in_sight(web));
    let titles: Vec<_> = pages.iter().map(|web| title(web)).collect();
    let at = the_one(&titles, page)?;
    Ok(pages.swap_remove(at))
}

/// A view that a call took before, if it is still in sight.
pub fn still(view: usize) -> Option<Retained<WKWebView>> {
    let is = |web: &Retained<WKWebView>| Retained::as_ptr(web) as usize == view;
    let web = views().into_iter().find(is)?;
    (!web.isHiddenOrHasHiddenAncestor()).then_some(web)
}

/// Which view gets a click at a point of `from`, and where that is in it: the topmost one there.
/// None where no view is.
pub fn at_point(from: &WKWebView, (x, y): (u32, u32)) -> Option<(Retained<WKWebView>, (u32, u32))> {
    // As the page driver has it: a page begins below what of the window covers its view's top.
    let turned = |web: &WKWebView, y: f64| {
        if web.isFlipped() {
            y
        } else {
            web.bounds().size.height - y
        }
    };
    let y = turned(from, f64::from(y) + covered(from));
    let in_window = from.convertPoint_toView(NSPoint::new(f64::from(x), y), None);
    let mut views = views();
    while let Some(web) = views.pop() {
        let at = web.convertPoint_fromView(in_window, None);
        let y = turned(&web, at.y) - covered(&web);
        let point = NSRect::new(at, NSSize::new(0.5, 0.5));
        let is_there = touch(point, web.visibleRect()) && at.x >= 0.0 && y >= 0.0;
        if is_there && !web.isHiddenOrHasHiddenAncestor() {
            return Some((web, (at.x.round() as u32, y.round() as u32)));
        }
    }
    None
}

/// Whether this is the view of Combine's own page.
pub fn is_own(web: &WKWebView) -> bool {
    shown(|shown| std::ptr::eq(&*shown.main, web)).unwrap_or(false)
}

/// The pages that the test lays over Combine's.
pub const COVERS: [&str; 2] = ["Lower", "Upper"];
/// What each of them is drawn in, in parts of 255.
pub const COLORS: [[f64; 3]; 2] = [[220.0, 30.0, 30.0], [30.0, 30.0, 220.0]];

/// Lays one of [`COVERS`] over what is there, in place of the one it laid before. It has a button and
/// a field. Its place is in points of the window's content, and the button says at which of its own
/// points it was pressed. Another has the page hang.
pub fn cover(which: usize, [x, y, width, height]: [f64; 4], mtm: MainThreadMarker) {
    let title = COVERS[which];
    let [red, green, blue] = COLORS[which];
    if let Ok(before) = view_of(Some(title)) {
        before.removeFromSuperview();
    }
    let content = shown(|shown| shown.window.contentView()).flatten();
    let content = content.expect("the window's content");
    let y = if content.isFlipped() {
        y
    } else {
        content.bounds().size.height - y - height
    };
    let place = NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
    let text = format!(
        "<title>{title}</title><style>body {{ margin: 0; background: rgb({red} {green} {blue}) }} button {{ width: 100px; height: 40px; \
         display: block }}</style><button onclick=\"said.textContent += ` pressed at ${{event.clientX}},${{event.clientY}}`\">Press</button>\
         <button style=\"position: absolute; top: 0; right: 0\" onclick=\"setTimeout(() => {{ while (true); }}, 300)\">Hang</button><input aria-label=Field><p id=said>{title}</p>"
    );
    // SAFETY: a plain view of WebKit's, made and used on the main thread. The window keeps it.
    unsafe {
        let how = WKWebViewConfiguration::new(mtm);
        let web = WKWebView::initWithFrame_configuration(WKWebView::alloc(mtm), place, &how);
        content.addSubview(&web);
        web.loadHTMLString_baseURL(&NSString::from_str(&text), None);
    }
}

/// Puts a cover right over one of [`COVERS`], as the app does over an agent's test copy, or one that
/// it shows through.
pub fn hide(which: usize, is_clear: bool, mtm: MainThreadMarker) -> Result<(), String> {
    let web = view_of(Some(COVERS[which]))?;
    let over = NSBox::new(mtm);
    over.setBoxType(NSBoxType::Custom);
    over.setBorderWidth(0.0);
    over.setTransparent(is_clear);
    over.setFillColor(&NSColor::windowBackgroundColor());
    // SAFETY: a getter of a live view, on the main thread.
    let parent = unsafe { web.superview() }.ok_or("it isn't in the window")?;
    let content = shown(|shown| shown.window.contentView()).flatten();
    // In a view of its own, as the app's are, from the first cover on.
    let (holder, parent) = if Some(&parent) == content.as_ref() {
        let holder = NSView::initWithFrame(NSView::alloc(mtm), web.frame());
        parent.replaceSubview_with(&web, &holder);
        web.setFrameOrigin(NSPoint::ZERO);
        holder.addSubview(&web);
        (holder, parent)
    } else {
        // SAFETY: as above.
        let window = unsafe { parent.superview() }.ok_or("it isn't in the window")?;
        (parent, window)
    };
    over.setFrame(holder.frame());
    parent.addSubview_positioned_relativeTo(&over, NSWindowOrderingMode::Above, Some(&holder));
    Ok(())
}

/// Which of `titles` is `wanted`.
fn the_one(titles: &[String], wanted: &str) -> Result<usize, String> {
    let is = |(_, title): &(usize, &String)| *title == wanted;
    let found: Vec<_> = titles.iter().enumerate().filter(is).collect();
    match found[..] {
        [(at, _)] => Ok(at),
        [] => Err(format!("no page {wanted:?} is in sight, only {titles:?}")),
        _ => Err(format!(
            "{} pages in sight are called {wanted:?}",
            found.len()
        )),
    }
}

/// What the test asks, and whoever waits for a copy to be ready.
pub fn facts(mtm: MainThreadMarker) -> Value {
    let app = NSApplication::sharedApplication(mtm);
    let rect = |rect: NSRect| {
        let (at, size) = (rect.origin, rect.size);
        json!([at.x, at.y, size.width, size.height])
    };
    let of_window = |shown: &Shown| {
        // SAFETY: a getter of a live view.
        let address = unsafe { shown.main.URL() }.and_then(|url| url.absoluteString());
        json!({
            "address": address.map(|address| address.to_string()),
            "place": rect(shown.window.frame()),
            "visible": shown.window.isVisible(),
            "was_shown_before_its_place": shown.was_shown,
        })
    };
    let mut facts = shown(of_window).unwrap_or(Value::Null);
    facts["pid"] = json!(std::process::id());
    facts["policy"] = json!(app.activationPolicy().0);
    facts["active"] = json!(app.isActive());
    facts["asked_for_the_front"] = json!(guards::asked());
    facts["screens"] = screens(mtm).into_iter().map(rect).collect();
    facts
}

/// Has the copy believe in these screens too, and tells it as AppKit does.
pub fn make_up_screens(rects: Vec<[f64; 4]>) {
    let rect = |[x, y, width, height]: [f64; 4]| {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    };
    SCREENS.set(rects.into_iter().map(rect).collect());
    // SAFETY: a constant of AppKit, sent on the main thread as AppKit sends it.
    unsafe {
        NSNotificationCenter::defaultCenter()
            .postNotificationName_object(NSApplicationDidChangeScreenParametersNotification, None);
    }
}

pub fn picks_one_page_and_knows_a_screen() {
    let titles = ["a", "b", "b", ""].map(str::to_owned);
    assert_eq!(the_one(&titles, "a"), Ok(0));
    assert!(the_one(&titles, "b").is_err_and(|why| why.contains("2 pages")));
    assert!(the_one(&titles, "c").is_err_and(|why| why.contains("no page")));

    let rect = |x, y, width, height| NSRect::new(NSPoint::new(x, y), NSSize::new(width, height));
    let screen = rect(0.0, 0.0, 100.0, 100.0);
    assert!(touch(rect(99.0, 99.0, 10.0, 10.0), screen));
    assert!(touch(rect(-10.0, -10.0, 500.0, 500.0), screen));
    assert!(touch(rect(10.0, 10.0, 1.0, 1.0), screen));
    assert!(!touch(rect(100.0, 0.0, 10.0, 10.0), screen));
    assert!(!touch(rect(0.0, -10.0, 10.0, 10.0), screen));
    assert!(!touch(rect(-20_000.0, -20_000.0, 1200.0, 800.0), screen));
}

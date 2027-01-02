//! An agent's test copy of a page: a view at the very bottom of the window under a plain cover, so
//! that it runs and draws like any page and shows through no gap of Combine's own page. The user sees
//! it only in the window that watches it. It keeps nothing, makes no sound, and has the size the agent
//! asked for, whatever the window's is.

use std::cell::{Cell, RefCell};
use std::ffi::c_void;
use std::mem;
use std::ptr::NonNull;
use std::rc::Rc;

use combine_protocol::PageScheme;
use objc2::rc::Retained;
use objc2::runtime::{AnyClass, AnyObject, Imp, NSObjectProtocol, Sel};
use objc2::{define_class, msg_send, sel, ClassType, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBox,
    NSBoxType, NSColor, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{NSComparisonResult, NSPoint, NSRect, NSSize};
use objc2_web_kit::WKWebView;

use super::super::engine::Place;
use super::keyboard::class_of;

define_class!(
    // SAFETY: NSView has no rules this breaks, and this one has no `Drop`.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombineCopyHolder"]
    struct Holding;
);

/// Where a copy is: in a view that holds nothing else, at the bottom of the window under a plain
/// cover, or for who watches it at a place of Combine's page, right under that page. Only the holder
/// is moved and scaled, and no view is taken out of the window for it, so the page notices nothing.
pub struct Holder(Rc<Held>);

struct Held {
    parent: Retained<NSView>,
    view: Retained<NSView>,
    cover: Retained<NSBox>,
    /// The page's own size, and where it is shown.
    size: Cell<NSSize>,
    at: Cell<Option<NSRect>>,
    /// Its page is gone.
    is_over: Cell<bool>,
}

/// The one copy that is shown, of all engines: they share the main thread, and so the wishes of all meet
/// here in one order.
#[derive(Default)]
struct Stage {
    /// The newest wish there was. An older one comes too late.
    turn: u64,
    on: Option<Rc<Held>>,
}

thread_local! {
    static STAGE: RefCell<Stage> = RefCell::default();
}

/// Has `next` on the stage for the wish `turn`, and puts away what was there. False when it comes too
/// late.
fn take_stage(turn: u64, next: Option<&Rc<Held>>) -> bool {
    let before = STAGE.with_borrow_mut(|stage| {
        if turn < stage.turn {
            return None;
        }
        stage.turn = turn;
        Some(mem::replace(&mut stage.on, next.cloned()))
    });
    let Some(before) = before else { return false };
    if let Some(before) = before.filter(|before| !next.is_some_and(|next| Rc::ptr_eq(before, next)))
    {
        before.put_away();
    }
    true
}

/// Leaves no copy shown, nor anything in the place of one that ended.
pub fn hide(turn: u64) {
    take_stage(turn, None);
}

impl Holder {
    /// An empty one, hidden under its cover.
    pub fn new(parent: Retained<NSView>, mtm: MainThreadMarker) -> Holder {
        // SAFETY: the plain initializer of a view, which Combine's own class leaves as it is.
        let view: Retained<Holding> =
            unsafe { msg_send![Holding::alloc(mtm), initWithFrame: NSRect::ZERO] };
        let view = Retained::into_super(view);
        view.setAutoresizesSubviews(false);
        view.setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
        view.setClipsToBounds(true);
        let cover = NSBox::new(mtm);
        cover.setBoxType(NSBoxType::Custom);
        cover.setBorderWidth(0.0);
        cover.setTransparent(false);
        cover.setFillColor(&NSColor::windowBackgroundColor());
        cover.setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
        parent.addSubview_positioned_relativeTo(&view, NSWindowOrderingMode::Below, None);
        parent.addSubview_positioned_relativeTo(&cover, NSWindowOrderingMode::Above, Some(&view));
        Holder(Rc::new(Held {
            parent,
            view,
            cover,
            size: Cell::new(NSSize::ZERO),
            at: Cell::new(None),
            is_over: Cell::new(false),
        }))
    }

    /// What the page's view goes into.
    pub fn view(&self) -> Retained<NSView> {
        self.0.view.clone()
    }

    /// Gives the page its size. Nothing else of the place counts.
    pub fn put(&self, web: &WKWebView, place: Place) {
        let size = NSSize::new(place.width, place.height);
        self.0.size.set(size);
        web.setFrame(NSRect::new(NSPoint::ZERO, size));
        self.0.cover.setFrame(NSRect::new(NSPoint::ZERO, size));
        self.0.lay();
    }

    /// Shows the page at `rect` of the window's view, scaled to it, over every other page that lies
    /// under `app`, Combine's own, and hides the copy that was shown. False when a newer wish than
    /// `turn` was there before.
    pub fn show(&self, rect: NSRect, app: &NSView, turn: u64) -> bool {
        if !take_stage(turn, Some(&self.0)) {
            return false;
        }
        let held = &self.0;
        held.at.set(Some(rect));
        held.lay();
        // It keeps its distance from the window's top edge, as what it is seen through does.
        held.view
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        put_below(&held.parent, &held.view, app);
        true
    }
}

impl Held {
    /// Back under its cover, or out of the window once its page is gone.
    fn put_away(&self) {
        if self.is_over.get() {
            return self.leave();
        }
        put_below(&self.parent, &self.view, &self.cover);
        self.at.set(None);
        self.view
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
        self.lay();
    }

    fn leave(&self) {
        self.view.removeFromSuperview();
        self.cover.removeFromSuperview();
    }

    fn lay(&self) {
        let size = self.size.get();
        let hidden = NSRect::new(NSPoint::ZERO, size);
        self.view.setFrame(self.at.get().unwrap_or(hidden));
        // What scales the page, whose own frame stays. A new frame changes this, so it comes last.
        self.view.setBoundsSize(size);
    }
}

impl Drop for Holder {
    /// The page is gone. While it is shown its cover stays in its place, until a wish after this takes
    /// it away: Combine's page may still have its hole there, and what is under that is the user's.
    fn drop(&mut self) {
        let held = &self.0;
        held.is_over.set(true);
        let is_shown = STAGE.try_with(|stage| {
            (stage.borrow().on.as_ref()).is_some_and(|shown| Rc::ptr_eq(shown, held))
        });
        if is_shown == Ok(true) {
            held.view.addSubview(&held.cover);
        } else {
            held.leave();
        }
    }
}

/// What a page that goes right under Combine's own must stay under: a copy that is shown there, or
/// that page itself. Above a hidden copy is always its cover.
pub fn lowest_of_combine(views: &[Retained<NSView>], app: &Retained<NSView>) -> Retained<NSView> {
    let below = views.iter().take_while(|view| *view != app).last();
    let shown = below.filter(|view| view.downcast_ref::<Holding>().is_some());
    shown.unwrap_or(app).clone()
}

/// The user's pointer does nothing in a copy, in which the agent's own does: that is handed to the view
/// and needs no tracking. WebKit follows the user's by an area of AppKit's, which it makes anew at times,
/// such as when the Mac's scroll bars change. So a view in a holder takes none.
fn leave_to_the_agent(web: &WKWebView) {
    thread_local! {
        static IS_RULED: Cell<bool> = const { Cell::new(false) };
    }
    if !IS_RULED.replace(true) {
        add_rule(class_of(web));
    }
    for area in web.trackingAreas().iter() {
        web.removeTrackingArea(&area);
    }
}

unsafe extern "C-unwind" fn follow(this: NonNull<AnyObject>, _: Sel, area: *mut AnyObject) {
    // SAFETY: `this` is a view of the class this was added to, a subclass of WKWebView.
    unsafe {
        let above: Option<Retained<NSView>> = msg_send![this.as_ptr(), superview];
        if above.is_some_and(|above| above.isKindOfClass(Holding::class())) {
            return;
        }
        msg_send![super(this.as_ptr(), WKWebView::class()), addTrackingArea: area]
    }
}

/// Every page's view and Combine's own are of this class, wry's: outside a holder nothing changes.
fn add_rule(class: &'static AnyClass) {
    let class = std::ptr::from_ref(class).cast_mut();
    // SAFETY: the method has the signature its types name (`v@:@`), and its class inherits
    // `addTrackingArea:` from WKWebView. If it has one of its own, nothing is changed.
    let added = unsafe {
        let follow: Imp = mem::transmute::<
            unsafe extern "C-unwind" fn(NonNull<AnyObject>, Sel, *mut AnyObject),
            Imp,
        >(follow);
        objc2::ffi::class_addMethod(class, sel!(addTrackingArea:), follow, c"v@:@".as_ptr())
    };
    if !added.as_bool() {
        eprintln!("the user's pointer may reach a test: the view has a rule of its own");
    }
}

/// Puts one view of `parent` right below another. Taken out and added again, as AppKit's other ways
/// do it, a page would hear that it was hidden.
fn put_below(parent: &NSView, view: &NSView, above: &NSView) {
    let before: Vec<*const NSView> = parent
        .subviews()
        .iter()
        .map(|one| &raw const *one)
        .collect();
    let mut order: Vec<*const NSView> = before.clone();
    order.retain(|one| !std::ptr::eq(*one, view));
    let Some(at) = order.iter().position(|one| std::ptr::eq(*one, above)) else {
        return;
    };
    order.insert(at, view);
    if order == before {
        return;
    }
    // SAFETY: `by_order` takes what it is given here, which outlives the call.
    unsafe {
        parent.sortSubviewsUsingFunction_context(by_order, (&raw const order).cast_mut().cast());
    }
}

/// # Safety
/// `order` must be a `Vec<*const NSView>`.
unsafe extern "C-unwind" fn by_order(
    one: NonNull<NSView>,
    other: NonNull<NSView>,
    order: *mut c_void,
) -> NSComparisonResult {
    // SAFETY: as the caller promises. The views are only compared.
    let order = unsafe { &*order.cast::<Vec<*const NSView>>() };
    let at = |view: NonNull<NSView>| {
        order
            .iter()
            .position(|one| *one == view.as_ptr().cast_const())
    };
    at(one).cmp(&at(other)).into()
}

/// Whether WebKit leaves out of a page what the window covers of its view, as it does unless [`prepare`]
/// told it not to.
pub fn leaves_out_covered(web: &WKWebView) -> bool {
    // SAFETY: a private getter without arguments, called only where the view has it.
    unsafe {
        !web.respondsToSelector(sel!(_automaticallyAdjustsContentInsets))
            || msg_send![web, _automaticallyAdjustsContentInsets]
    }
}

/// Has a copy run as if it were in sight, silently and in the appearance asked for.
pub fn prepare(web: &WKWebView, scheme: PageScheme) {
    web.setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
    leave_to_the_agent(web);
    // SAFETY: constants of AppKit.
    let name = unsafe {
        match scheme {
            PageScheme::Light => NSAppearanceNameAqua,
            PageScheme::Dark => NSAppearanceNameDarkAqua,
        }
    };
    let appearance = NSAppearance::appearanceNamed(name);
    // SAFETY: a public setter of every view, and private ones that are called only where the
    // view has them, with the types they take. Without the first a covered page's timers run once
    // a second and it draws no frames.
    unsafe {
        let _: () = msg_send![web, setAppearance: appearance.as_deref()];
        if web.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
            let _: () = msg_send![web, _setWindowOcclusionDetectionEnabled: false];
        }
        // Of a view that reaches under the title bar WebKit leaves out what the bar covers, and a page
        // would be laid out anew when it is moved there or away.
        if web.respondsToSelector(sel!(_setAutomaticallyAdjustsContentInsets:))
            && web.respondsToSelector(sel!(_setTopContentInset:))
        {
            let _: () = msg_send![web, _setAutomaticallyAdjustsContentInsets: false];
            let _: () = msg_send![web, _setTopContentInset: 0.0f64];
        }
        if web.respondsToSelector(sel!(_setPageMuted:)) {
            // Audio, and nothing else.
            let _: () = msg_send![web, _setPageMuted: 1usize];
        }
    }
}

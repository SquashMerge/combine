//! An agent's test copy of a page: a view at the very bottom of the window under a plain cover, so
//! that it runs and draws like any page and shows through no gap of Combine's own page. The user sees
//! it only in the window that watches it. It keeps nothing, makes no sound, and has the size the agent
//! asked for, whatever the window's is.

use std::cell::Cell;
use std::ffi::c_void;
use std::ptr::NonNull;

use combine_protocol::PageScheme;
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBox,
    NSBoxType, NSColor, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{NSComparisonResult, NSPoint, NSRect, NSSize};
use objc2_web_kit::WKWebView;

use super::super::engine::Place;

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
pub struct Holder {
    parent: Retained<NSView>,
    view: Retained<NSView>,
    cover: Retained<NSBox>,
    /// The page's own size, and where it is shown.
    size: Cell<NSSize>,
    at: Cell<Option<NSRect>>,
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
        Holder {
            parent,
            view,
            cover,
            size: Cell::new(NSSize::ZERO),
            at: Cell::new(None),
        }
    }

    /// What the page's view goes into.
    pub fn view(&self) -> Retained<NSView> {
        self.view.clone()
    }

    /// Gives the page its size. Nothing else of the place counts.
    pub fn put(&self, web: &WKWebView, place: Place) {
        let size = NSSize::new(place.width, place.height);
        self.size.set(size);
        web.setFrame(NSRect::new(NSPoint::ZERO, size));
        self.cover.setFrame(NSRect::new(NSPoint::ZERO, size));
        self.lay();
        leave_to_the_agent(web);
    }

    /// Shows the page at `rect` of the window's view, scaled to it, over every other page that lies
    /// under `app`, Combine's own.
    pub fn show(&self, web: &WKWebView, rect: NSRect, app: &NSView) {
        self.at.set(Some(rect));
        self.lay();
        // It keeps its distance from the window's top edge, as what it is seen through does.
        self.view
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewMinYMargin);
        put_below(&self.parent, &self.view, app);
        leave_to_the_agent(web);
    }

    pub fn hide(&self, web: &WKWebView) {
        put_below(&self.parent, &self.view, &self.cover);
        self.at.set(None);
        self.view
            .setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
        self.lay();
        leave_to_the_agent(web);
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
    fn drop(&mut self) {
        self.view.removeFromSuperview();
        self.cover.removeFromSuperview();
    }
}

/// What a page that goes right under Combine's own must stay under: a copy that is shown there, or
/// that page itself. Above a hidden copy is always its cover.
pub fn lowest_of_combine(views: &[Retained<NSView>], app: &Retained<NSView>) -> Retained<NSView> {
    let below = views.iter().take_while(|view| *view != app).last();
    let shown = below.filter(|view| view.downcast_ref::<Holding>().is_some());
    shown.unwrap_or(app).clone()
}

/// The user's pointer does nothing in a copy, in which the agent's own does: that is handed to the
/// view and needs no tracking. WebKit sets its areas up once.
fn leave_to_the_agent(web: &WKWebView) {
    for area in web.trackingAreas().iter() {
        web.removeTrackingArea(&area);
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

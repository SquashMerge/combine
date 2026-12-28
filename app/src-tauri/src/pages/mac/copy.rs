//! An agent's test copy of a page: a view the user never sees, at the very bottom of the window
//! under a plain cover, so that it runs and draws like any page and shows through no gap of
//! Combine's own page. It keeps nothing, makes no sound, and has the size the agent asked for,
//! whatever the window's is.

use combine_protocol::PageScheme;
use objc2::rc::Retained;
use objc2::runtime::NSObjectProtocol;
use objc2::{msg_send, sel, MainThreadMarker};
use objc2_app_kit::{
    NSAppearance, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSAutoresizingMaskOptions, NSBox,
    NSBoxType, NSColor, NSView, NSWindowOrderingMode,
};
use objc2_foundation::{NSPoint, NSRect, NSSize};
use objc2_web_kit::WKWebView;

use super::super::engine::Place;

/// What lies over a copy and hides it.
pub struct Cover(Retained<NSBox>);

impl Cover {
    pub fn new(mtm: MainThreadMarker) -> Cover {
        let cover = NSBox::new(mtm);
        cover.setBoxType(NSBoxType::Custom);
        cover.setBorderWidth(0.0);
        cover.setTransparent(false);
        cover.setFillColor(&NSColor::windowBackgroundColor());
        cover.setAutoresizingMask(NSAutoresizingMaskOptions::ViewNotSizable);
        Cover(cover)
    }

    /// Puts a copy at the bottom of the window with this over it. Only the size of a place counts.
    pub fn put(&self, web: &WKWebView, parent: &NSView, place: Place) {
        let size = NSSize::new(place.width, place.height);
        let rect = NSRect::new(NSPoint::new(0.0, 0.0), size);
        web.setFrame(rect);
        self.0.setFrame(rect);
        parent.addSubview_positioned_relativeTo(web, NSWindowOrderingMode::Below, None);
        parent.addSubview_positioned_relativeTo(&self.0, NSWindowOrderingMode::Above, Some(web));
    }
}

impl Drop for Cover {
    fn drop(&mut self) {
        self.0.removeFromSuperview();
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
    // SAFETY: a public setter of every view, and two private ones that are called only where the
    // view has them, with the types they take. Without the first a covered page's timers run once
    // a second and it draws no frames.
    unsafe {
        let _: () = msg_send![web, setAppearance: appearance.as_deref()];
        if web.respondsToSelector(sel!(_setWindowOcclusionDetectionEnabled:)) {
            let _: () = msg_send![web, _setWindowOcclusionDetectionEnabled: false];
        }
        if web.respondsToSelector(sel!(_setPageMuted:)) {
            // Audio, and nothing else.
            let _: () = msg_send![web, _setPageMuted: 1usize];
        }
    }
}

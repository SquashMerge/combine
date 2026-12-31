//! Nothing in the copy comes to the front or takes the keyboard. AppKit's own calls for that are
//! replaced for the whole program, before it has an app or a window.

use std::ffi::CStr;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::OnceLock;

use objc2::runtime::{AnyClass, AnyObject, Bool, Imp, Sel};
use objc2::{class, msg_send, sel};
use objc2_foundation::NSRect;

/// Whether the window stands off every screen. Until then no request shows it at all.
static PLACED: AtomicBool = AtomicBool::new(false);
/// How often something asked for the front: before the window had its place, and after.
static ASKED: [AtomicU32; 2] = [AtomicU32::new(0), AtomicU32::new(0)];
static ORDER: OnceLock<Order> = OnceLock::new();

type Plain = unsafe extern "C-unwind" fn(*mut AnyObject, Sel);
type Says = unsafe extern "C-unwind" fn(*mut AnyObject, Sel) -> Bool;
type Takes = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, *mut AnyObject);
type TakesBool = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, Bool);
type Order = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, isize, isize);
type Keeps = unsafe extern "C-unwind" fn(*mut AnyObject, Sel, NSRect, *mut AnyObject) -> NSRect;

/// From now on a request for the front puts a window at the back.
pub fn placed() {
    PLACED.store(true, Ordering::SeqCst);
}

pub fn asked() -> [u32; 2] {
    [&ASKED[0], &ASKED[1]].map(|count| count.load(Ordering::SeqCst))
}

/// Counts a request, and says whether the window may be shown for it.
fn may_show() -> bool {
    let placed = PLACED.load(Ordering::SeqCst);
    ASKED[usize::from(placed)].fetch_add(1, Ordering::SeqCst);
    placed
}

unsafe extern "C-unwind" fn yes(_: *mut AnyObject, _: Sel) -> Bool {
    Bool::YES
}

unsafe extern "C-unwind" fn nothing(_: *mut AnyObject, _: Sel) {}

unsafe extern "C-unwind" fn nothing_either_way(_: *mut AnyObject, _: Sel, _: Bool) {}

unsafe extern "C-unwind" fn to_back(this: *mut AnyObject, _: Sel, _: *mut AnyObject) {
    if may_show() {
        let nobody: *const AnyObject = ptr::null();
        // SAFETY: `this` is a window, on the main thread as AppKit asks.
        let () = unsafe { msg_send![this, orderBack: nobody] };
    }
}

unsafe extern "C-unwind" fn to_back_anyway(this: *mut AnyObject, name: Sel) {
    // SAFETY: as there.
    unsafe { to_back(this, name, ptr::null_mut()) }
}

/// Above another window is at the back here. Below one, and out, stay what they are.
unsafe extern "C-unwind" fn order(this: *mut AnyObject, name: Sel, place: isize, other: isize) {
    let Some(original) = ORDER.get() else { return };
    // SAFETY: AppKit's own method, with its own arguments or ones as good.
    unsafe {
        if place <= 0 {
            original(this, name, place, other);
        } else if may_show() {
            original(this, name, -1, 0);
        }
    }
}

/// macOS moves a window with a title back to a screen. This one stays where it is put.
unsafe extern "C-unwind" fn as_it_is(
    _: *mut AnyObject,
    _: Sel,
    rect: NSRect,
    _: *mut AnyObject,
) -> NSRect {
    rect
}

/// # Safety
///
/// `method` has the signature that `types` names, which is that of the class's own.
unsafe fn replace(class: &AnyClass, name: Sel, method: Imp, types: &CStr) {
    let class = ptr::from_ref(class).cast_mut();
    // SAFETY: by the caller's word.
    unsafe { objc2::ffi::class_replaceMethod(class, name, method, types.as_ptr()) };
}

macro_rules! imp {
    ($method:expr, $kind:ty) => {
        std::mem::transmute::<$kind, Imp>($method)
    };
}

/// To be called before there is an app.
pub fn put_up() {
    let (app, window) = (class!(NSApplication), class!(NSWindow));
    let was = window.instance_method(sel!(orderWindow:relativeTo:));
    let was = was.expect("windows can be ordered").implementation();
    // SAFETY: each method has the signature its types name, as AppKit's headers have it.
    unsafe {
        let _ = ORDER.set(std::mem::transmute::<Imp, Order>(was));
        let front = sel!(activateIgnoringOtherApps:);
        replace(app, front, imp!(nothing_either_way, TakesBool), c"v@:B");
        replace(app, sel!(activate), imp!(nothing, Plain), c"v@:");
        let by_place = sel!(orderWindow:relativeTo:);
        replace(window, by_place, imp!(order, Order), c"v@:qq");
        for name in [sel!(makeKeyAndOrderFront:), sel!(orderFront:)] {
            replace(window, name, imp!(to_back, Takes), c"v@:@");
        }
        let anyway = sel!(orderFrontRegardless);
        replace(window, anyway, imp!(to_back_anyway, Plain), c"v@:");
        replace(window, sel!(makeKeyWindow), imp!(nothing, Plain), c"v@:");
        // The page behaves as in a window that is being used. What the system thinks stays as it is.
        for name in [sel!(isKeyWindow), sel!(isMainWindow)] {
            replace(window, name, imp!(yes, Says), c"B@:");
        }
        replace(
            window,
            sel!(constrainFrameRect:toScreen:),
            imp!(as_it_is, Keeps),
            c"{CGRect={CGPoint=dd}{CGSize=dd}}@:{CGRect={CGPoint=dd}{CGSize=dd}}@",
        );
    }
}

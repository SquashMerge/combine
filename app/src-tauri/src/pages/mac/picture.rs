//! A picture of one view's page, and of nothing else on the screen: WebKit draws the page anew for
//! it, wherever the view is.

use std::cell::Cell;
use std::ptr::null_mut;
use std::thread;

use block2::RcBlock;
use objc2::rc::{autoreleasepool, Retained};
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageCompressionFactor,
};
use objc2_foundation::{NSDictionary, NSError, NSNumber, NSPoint, NSRect, NSSize};
use objc2_web_kit::{WKSnapshotConfiguration, WKWebView};

use super::super::engine::{Picture, PictureTaken};
use super::super::shrink::{fitting, starts_at};
use super::border::caught;

/// An image on its way to the thread that packs it.
struct Passed(Retained<NSImage>);

// SAFETY: AppKit lets an image be drawn on any thread, one at a time, and this is its only
// reference.
unsafe impl Send for Passed {}

/// Takes a picture of what `web` draws, and packs it on a thread of its own.
pub fn take(web: &WKWebView, taken: PictureTaken, mtm: MainThreadMarker) {
    let size = web.bounds().size;
    let Some((width, height)) = starts_at(size.width, size.height) else {
        return taken(None);
    };
    let taken = Cell::new(Some(taken));
    let done = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
        caught(|| {
            let Some(taken) = taken.take() else { return };
            // SAFETY: WebKit passes null or an image that lives for the call.
            let Some(image) = (unsafe { Retained::retain(image) }).map(Passed) else {
                return taken(None);
            };
            let pack = move || {
                let image = image;
                taken(caught(|| autoreleasepool(|_| packed(&image.0, width, height))).flatten());
            };
            // Without a thread the picture never comes, and whoever waits gives it up.
            let _ = thread::Builder::new()
                .name("page picture".to_owned())
                .spawn(pack);
        });
    });
    // SAFETY: calls on live objects on the main thread, with the block type WebKit calls.
    unsafe {
        let config = WKSnapshotConfiguration::new(mtm);
        config.setSnapshotWidth(Some(&NSNumber::new_f64(width)));
        web.takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
    }
}

fn packed(image: &NSImage, width: f64, height: f64) -> Option<Picture> {
    let draw = |width, height| drawn(image, width, height);
    let (drawn, jpeg) = fitting(width, height, draw, |drawn, quality| jpeg(drawn, quality))?;
    Some(Picture {
        width: u32::try_from(drawn.pixelsWide()).ok()?,
        height: u32::try_from(drawn.pixelsHigh()).ok()?,
        jpeg,
    })
}

/// The image as a bitmap with a pixel for each point.
fn drawn(image: &NSImage, width: f64, height: f64) -> Option<Retained<NSBitmapImageRep>> {
    #[allow(clippy::cast_possible_truncation)]
    let (wide, high) = (width as isize, height as isize);
    // SAFETY: without planes AppKit makes the memory for the format named, which is a plain one.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(),
            null_mut(),
            wide,
            high,
            8,
            4,
            true,
            false,
            NSDeviceRGBColorSpace,
            0,
            0,
        )
    }?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    image.drawInRect(NSRect::new(
        NSPoint::new(0.0, 0.0),
        NSSize::new(width.floor(), height.floor()),
    ));
    context.flushGraphics();
    NSGraphicsContext::restoreGraphicsState_class();
    Some(bitmap)
}

fn jpeg(bitmap: &NSBitmapImageRep, quality: f64) -> Option<Vec<u8>> {
    let quality = NSNumber::new_f64(quality);
    let quality: &AnyObject = &quality;
    // SAFETY: a constant of AppKit, and the property it names is a number.
    let data = unsafe {
        let properties = NSDictionary::from_slices(&[NSImageCompressionFactor], &[quality]);
        bitmap.representationUsingType_properties(NSBitmapImageFileType::JPEG, &properties)
    };
    data.map(|data| data.to_vec())
}

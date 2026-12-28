//! A picture of one view's page, and of nothing else on the screen: WebKit draws the page anew for
//! it, wherever the view is.

use std::cell::Cell;
use std::ptr::null_mut;
use std::thread;

use block2::RcBlock;
use combine_protocol::PAGE_PICTURE_MAX;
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
use super::border::caught;

/// The most pixels of a picture's longer side: a model sees no more of a larger one.
const LONG_SIDE_MAX: f64 = 1_568.0;
const QUALITIES: [f64; 4] = [0.8, 0.6, 0.4, 0.2];
/// How often a picture is halved that doesn't fit at the least quality.
const HALVINGS: u32 = 4;

/// An image on its way to the thread that packs it.
struct Passed(Retained<NSImage>);

// SAFETY: AppKit lets an image be drawn on any thread, one at a time, and this is its only
// reference.
unsafe impl Send for Passed {}

/// Takes a picture of what `web` draws, and packs it on a thread of its own.
pub fn take(web: &WKWebView, taken: PictureTaken, mtm: MainThreadMarker) {
    let size = web.bounds().size;
    let long = size.width.max(size.height);
    if long < 1.0 {
        return taken(None);
    }
    let scale = (LONG_SIDE_MAX / long).min(1.0);
    let side = |points: f64| (points * scale).round().max(1.0);
    let (width, height) = (side(size.width), side(size.height));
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
    for halving in 0..=HALVINGS {
        let less = f64::from(1u32 << halving);
        let (width, height) = ((width / less).max(1.0), (height / less).max(1.0));
        let drawn = drawn(image, width, height)?;
        for quality in QUALITIES {
            let jpeg = jpeg(&drawn, quality)?;
            if jpeg.len() <= PAGE_PICTURE_MAX {
                return Some(Picture {
                    width: u32::try_from(drawn.pixelsWide()).ok()?,
                    height: u32::try_from(drawn.pixelsHigh()).ok()?,
                    jpeg,
                });
            }
        }
    }
    None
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

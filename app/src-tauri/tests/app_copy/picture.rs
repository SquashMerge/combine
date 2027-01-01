//! A picture of the whole window: what each page in sight draws, one over the other. WebKit draws a
//! page of its own accord for this, so it doesn't matter that no screen shows it. What isn't a page,
//! such as the title bar, isn't in it.

use std::cell::{Cell, RefCell};
use std::fs;
use std::path::{Path, PathBuf};
use std::ptr::null_mut;
use std::rc::Rc;
use std::sync::mpsc::Sender;

use block2::RcBlock;
use combine_app::pages::shrink::{fitting, starts_at};
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{AllocAnyThread, MainThreadMarker};
use objc2_app_kit::{
    NSBitmapImageFileType, NSBitmapImageRep, NSDeviceRGBColorSpace, NSGraphicsContext, NSImage,
    NSImageCompressionFactor,
};
use objc2_foundation::{NSData, NSDictionary, NSError, NSNumber, NSPoint, NSRect, NSSize};
use objc2_web_kit::WKSnapshotConfiguration;
use serde_json::{json, Value};

use super::place;

/// What one page draws and where that is in the picture, from its lower left corner.
type Layer = (Retained<NSImage>, NSRect);

thread_local! {
    /// The picture that is being taken: a copy takes one at a time.
    static TAKING: RefCell<Option<Rc<Taking>>> = const { RefCell::new(None) };
}

struct Taking {
    /// From the lowest to the topmost, as they come. None is one that isn't there or couldn't be drawn.
    layers: RefCell<Vec<Option<Layer>>>,
    titles: Vec<String>,
    left: Cell<usize>,
    size: NSSize,
    to: PathBuf,
    tell: Sender<Result<Value, String>>,
}

/// Writes a JPEG to `to` and then tells how large it is, and the titles of pages that aren't in it.
/// A point of the picture is one of the window's page, unless it is made smaller.
pub fn take(to: PathBuf, tell: Sender<Result<Value, String>>, mtm: MainThreadMarker) {
    let Some((views, size)) = place::in_sight() else {
        let _ = tell.send(Err("the window isn't there yet".to_owned()));
        return;
    };
    let taking = Rc::new(Taking {
        layers: RefCell::new(views.iter().map(|_| None).collect()),
        titles: views.iter().map(|(web, _)| place::title(web)).collect(),
        left: Cell::new(views.len()),
        size,
        to,
        tell,
    });
    TAKING.set(Some(Rc::clone(&taking)));
    for (number, (web, at)) in views.into_iter().enumerate() {
        let taking = Rc::clone(&taking);
        let done = RcBlock::new(move |image: *mut NSImage, _: *mut NSError| {
            // SAFETY: WebKit passes null or an image that lives for the call.
            let image = unsafe { Retained::retain(image) };
            // A finished picture has no layers any more, and this one comes too late.
            if let Some(layer) = taking.layers.borrow_mut().get_mut(number) {
                *layer = image.map(|image| (image, at));
            }
            taking.left.set(taking.left.get() - 1);
            if taking.left.get() == 0 && is_taken(&taking) {
                let _ = taking.tell.send(taking.finish());
            }
        });
        // SAFETY: calls on live objects on the main thread, with the block type WebKit calls.
        unsafe {
            let config = WKSnapshotConfiguration::new(mtm);
            web.takeSnapshotWithConfiguration_completionHandler(Some(&config), &done);
        }
    }
}

/// Whether this is the picture being taken still. It isn't from then on.
fn is_taken(taking: &Rc<Taking>) -> bool {
    TAKING.with_borrow_mut(|now| {
        let is = now.as_ref().is_some_and(|now| Rc::ptr_eq(now, taking));
        if is {
            *now = None;
        }
        is
    })
}

/// Finishes the picture being taken with the pages that are drawn. One that hangs never is.
pub fn without_the_rest() {
    if let Some(taking) = TAKING.take() {
        let _ = taking.tell.send(taking.finish());
    }
}

impl Taking {
    fn finish(&self) -> Result<Value, String> {
        // Taken out, since a page that never answers keeps the rest of this for good.
        let layers = self.layers.take();
        let (width, height) =
            starts_at(self.size.width, self.size.height).ok_or("the window has no size")?;
        let draw = |width: f64, height: f64| stacked(&layers, self.size, width, height);
        let (drawn, jpeg) = fitting(width, height, draw, |drawn, quality| jpeg(drawn, quality))
            .ok_or("no picture")?;
        fs::write(&self.to, jpeg).map_err(|error| error.to_string())?;
        let is_missing = |(layer, _): &(&Option<Layer>, &String)| layer.is_none();
        let missing: Vec<_> = layers.iter().zip(&self.titles).filter(is_missing).collect();
        let missing: Vec<_> = missing.into_iter().map(|(_, title)| title).collect();
        Ok(json!({
            "width": drawn.pixelsWide(), "height": drawn.pixelsHigh(), "missing": missing,
        }))
    }
}

/// The layers of a window of `size` points, in a bitmap of so many pixels.
fn stacked(
    layers: &[Option<Layer>],
    size: NSSize,
    width: f64,
    height: f64,
) -> Option<Retained<NSBitmapImageRep>> {
    #[allow(clippy::cast_possible_truncation)]
    let (wide, high) = (width as isize, height as isize);
    // SAFETY: without planes AppKit makes the memory for the format named, which is a plain one.
    let bitmap = unsafe {
        NSBitmapImageRep::initWithBitmapDataPlanes_pixelsWide_pixelsHigh_bitsPerSample_samplesPerPixel_hasAlpha_isPlanar_colorSpaceName_bytesPerRow_bitsPerPixel(
            NSBitmapImageRep::alloc(), null_mut(), wide, high, 8, 4, true, false, NSDeviceRGBColorSpace, 0, 0,
        )
    }?;
    let context = NSGraphicsContext::graphicsContextWithBitmapImageRep(&bitmap)?;
    NSGraphicsContext::saveGraphicsState_class();
    NSGraphicsContext::setCurrentContext(Some(&context));
    let (x, y) = (width.floor() / size.width, height.floor() / size.height);
    for (image, at) in layers.iter().flatten() {
        image.drawInRect(NSRect::new(
            NSPoint::new(at.origin.x * x, at.origin.y * y),
            NSSize::new(at.size.width * x, at.size.height * y),
        ));
    }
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

/// For the test: the size of a picture in a file, and the colour at each of `points`, in parts of 255.
pub fn looked_at(file: &Path, points: &[(isize, isize)]) -> ((isize, isize), Vec<[f64; 3]>) {
    let data = NSData::with_bytes(&fs::read(file).expect("a picture"));
    let picture = NSBitmapImageRep::initWithData(NSBitmapImageRep::alloc(), &data).expect("a JPEG");
    let at = |&(x, y): &(isize, isize)| {
        let color = picture.colorAtX_y(x, y).expect("a pixel");
        [
            color.redComponent(),
            color.greenComponent(),
            color.blueComponent(),
        ]
        .map(|part| part * 255.0)
    };
    (
        (picture.pixelsWide(), picture.pixelsHigh()),
        points.iter().map(at).collect(),
    )
}

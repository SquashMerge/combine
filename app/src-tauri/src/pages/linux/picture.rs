//! A picture of one view's page, and of nothing else on the screen: WebKit draws the page anew for
//! it, wherever the view is.

use std::thread;

use gtk::cairo::{Context, Filter, Format, ImageSurface, Surface};
use gtk::gdk_pixbuf::{Colorspace, Pixbuf};
use gtk::gio::Cancellable;
use gtk::glib::Bytes;
use gtk::prelude::*;
use webkit2gtk::{SnapshotOptions, SnapshotRegion, WebView, WebViewExt};

use super::super::engine::{Picture, PictureTaken};
use super::super::shrink::{fitting, starts_at};
use super::border::caught;

/// What was drawn, on its way to the thread that packs it.
struct Pixels {
    data: Vec<u8>,
    format: Format,
    width: i32,
    height: i32,
    stride: i32,
}

/// A picture of three bytes a pixel, line by line.
struct Drawn {
    data: Bytes,
    width: i32,
    height: i32,
}

/// Takes a picture of what `web` draws, and packs it on a thread of its own.
pub fn take(web: &WebView, taken: PictureTaken) {
    let size = (
        f64::from(web.allocated_width()),
        f64::from(web.allocated_height()),
    );
    let Some((width, height)) = starts_at(size.0, size.1) else {
        return taken(None);
    };
    let drawn = move |surface: Result<Surface, _>| {
        caught(|| {
            let Some(pixels) = surface.ok().and_then(pixels) else {
                return taken(None);
            };
            // Without a thread the picture never comes, and whoever waits gives it up.
            let _ = thread::Builder::new()
                .name("page picture".to_owned())
                .spawn(move || taken(caught(|| packed(pixels, width, height)).flatten()));
        });
    };
    let (region, options) = (SnapshotRegion::Visible, SnapshotOptions::NONE);
    web.snapshot(region, options, Cancellable::NONE, drawn);
}

fn pixels(surface: Surface) -> Option<Pixels> {
    let image = ImageSurface::try_from(surface).ok()?;
    image.flush();
    let mut data = Vec::new();
    image.with_data(|all| data.extend_from_slice(all)).ok()?;
    Some(Pixels {
        data,
        format: image.format(),
        width: image.width(),
        height: image.height(),
        stride: image.stride(),
    })
}

fn packed(pixels: Pixels, width: f64, height: f64) -> Option<Picture> {
    let from = (f64::from(pixels.width), f64::from(pixels.height));
    let (wide, high) = (pixels.width, pixels.height);
    let image =
        ImageSurface::create_for_data(pixels.data, pixels.format, wide, high, pixels.stride);
    let image = image.ok()?;
    let draw = |width, height| drawn(&image, from, width, height);
    let (drawn, jpeg) = fitting(width, height, draw, jpeg)?;
    Some(Picture {
        width: u32::try_from(drawn.width).ok()?,
        height: u32::try_from(drawn.height).ok()?,
        jpeg,
    })
}

/// The image at this size, with a pixel for each point.
fn drawn(image: &ImageSurface, from: (f64, f64), width: f64, height: f64) -> Option<Drawn> {
    #[allow(clippy::cast_possible_truncation)]
    let (wide, high) = (width as i32, height as i32);
    let mut bitmap = ImageSurface::create(Format::Rgb24, wide, high).ok()?;
    let context = Context::new(&bitmap).ok()?;
    // What a page leaves open is white.
    context.set_source_rgb(1.0, 1.0, 1.0);
    context.paint().ok()?;
    context.scale(f64::from(wide) / from.0, f64::from(high) / from.1);
    context.set_source_surface(image, 0.0, 0.0).ok()?;
    context.source().set_filter(Filter::Good);
    context.paint().ok()?;
    drop(context);
    let (line, across) = (
        usize::try_from(bitmap.stride()).ok()?,
        usize::try_from(wide).ok()?,
    );
    let data = bitmap.data().ok()?;
    let mut colors = Vec::with_capacity(across * 3 * data.len() / line.max(1));
    for line in data.chunks_exact(line) {
        for pixel in line.as_chunks::<4>().0.iter().take(across) {
            let [_, red, green, blue] = u32::from_ne_bytes(*pixel).to_be_bytes();
            colors.extend([red, green, blue]);
        }
    }
    Some(Drawn {
        data: Bytes::from_owned(colors),
        width: wide,
        height: high,
    })
}

fn jpeg(drawn: &Drawn, quality: f64) -> Option<Vec<u8>> {
    let (wide, high) = (drawn.width, drawn.height);
    let image = Pixbuf::from_bytes(&drawn.data, Colorspace::Rgb, false, 8, wide, high, wide * 3);
    let quality = format!("{:.0}", quality * 100.0);
    image
        .save_to_bufferv("jpeg", &[("quality", &quality)])
        .ok()
        .map(|data| data.to_vec())
}

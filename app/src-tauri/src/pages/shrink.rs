//! How large a picture of a page is: the sizes and qualities that are tried until it fits.

use combine_protocol::PAGE_PICTURE_MAX;

/// The most pixels of a picture's longer side: a model sees no more of a larger one.
const LONG_SIDE_MAX: f64 = 1_568.0;
const QUALITIES: [f64; 4] = [0.8, 0.6, 0.4, 0.2];
/// How often a picture is halved that doesn't fit at the least quality.
const HALVINGS: u32 = 4;

/// The size that is tried first for a view this large, in pixels. None for a view of no size.
pub fn starts_at(width: f64, height: f64) -> Option<(f64, f64)> {
    let long = width.max(height);
    if long < 1.0 {
        return None;
    }
    let scale = (LONG_SIDE_MAX / long).min(1.0);
    let side = |points: f64| (points * scale).round().max(1.0);
    Some((side(width), side(height)))
}

/// The first picture that fits, as it was drawn and as a JPEG. `draw` gets a size, `pack` a quality
/// from 0 to 1. None when none fits, or one of them can't be made.
pub fn fitting<D>(
    width: f64,
    height: f64,
    draw: impl Fn(f64, f64) -> Option<D>,
    pack: impl Fn(&D, f64) -> Option<Vec<u8>>,
) -> Option<(D, Vec<u8>)> {
    for halving in 0..=HALVINGS {
        let less = f64::from(1u32 << halving);
        let (width, height) = ((width / less).max(1.0), (height / less).max(1.0));
        let drawn = draw(width, height)?;
        for quality in QUALITIES {
            let jpeg = pack(&drawn, quality)?;
            if jpeg.len() <= PAGE_PICTURE_MAX {
                return Some((drawn, jpeg));
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;

    #[test]
    fn a_picture_starts_no_larger_than_a_model_sees() {
        assert_eq!(starts_at(500.0, 400.0), Some((500.0, 400.0)));
        assert_eq!(starts_at(3_136.0, 1_000.0), Some((1_568.0, 500.0)));
        assert_eq!(starts_at(10.0, 15_680.0), Some((1.0, 1_568.0)));
        assert_eq!(starts_at(0.0, 0.5), None);
    }

    #[test]
    fn it_gets_worse_and_then_smaller_until_it_fits() {
        let tried = RefCell::new(Vec::new());
        let of_size = |fits: fn(f64, f64) -> bool| {
            tried.take();
            let draw = |width, height| Some((width, height));
            fitting(800.0, 8.0, draw, |(width, _), quality| {
                tried.borrow_mut().push((*width, quality));
                let more = usize::from(!fits(*width, quality));
                Some(vec![0; PAGE_PICTURE_MAX + more])
            })
            .map(|(size, _)| size)
        };
        assert_eq!(of_size(|_, _| true), Some((800.0, 8.0)));
        assert_eq!(tried.borrow().len(), 1);
        assert_eq!(of_size(|_, quality| quality < 0.5), Some((800.0, 8.0)));
        assert_eq!(*tried.borrow(), [(800.0, 0.8), (800.0, 0.6), (800.0, 0.4)]);
        assert_eq!(of_size(|width, _| width < 300.0), Some((200.0, 2.0)));
        assert_eq!(tried.borrow().len(), 9);
        // No side is less than a pixel, and it isn't tried for ever.
        assert_eq!(of_size(|width, _| width < 60.0), Some((50.0, 1.0)));
        assert_eq!(of_size(|_, _| false), None);
        assert_eq!(tried.borrow().len(), 20);
        assert!(fitting(9.0, 9.0, |_, _| None::<()>, |(), _| None).is_none());
    }
}

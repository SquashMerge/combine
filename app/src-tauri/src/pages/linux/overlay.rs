//! Where a page lies: over Combine's own page, or under it. Tauri puts its view into a box, where
//! nothing can lie over anything, so the view moves into an overlay with an empty ground.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;
use std::time::Duration;

use gtk::glib::object::ObjectType;
use gtk::prelude::*;
use gtk::{gdk, glib};
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::Place;
use super::border::caught;
use super::keyboard::{Keyboard, Page};

type Places = Rc<RefCell<BTreeMap<usize, gdk::Rectangle>>>;

pub struct Stage {
    /// The view Combine's own page is drawn in. Places are given in its terms.
    app: WebView,
    overlay: gtk::Overlay,
    /// By the views' addresses in memory. Each is taken out before its view ends.
    places: Places,
    pub keyboard: Rc<Keyboard>,
}

thread_local! {
    /// Several engines draw over one window.
    static STAGES: RefCell<Vec<Rc<Stage>>> = RefCell::default();
}

fn key(widget: &impl IsA<gtk::Widget>) -> usize {
    widget.upcast_ref::<gtk::Widget>().as_ptr() as usize
}

impl Stage {
    pub fn of(app: &WebView) -> Result<Rc<Stage>, String> {
        let known = STAGES.with_borrow(|all| all.iter().find(|one| one.app == *app).cloned());
        if let Some(stage) = known {
            return Ok(stage);
        }
        let parent = app
            .parent()
            .and_then(|parent| parent.downcast::<gtk::Container>().ok());
        let parent = parent.ok_or("Combine's view is in no window")?;
        let overlay = gtk::Overlay::new();
        overlay.add(&gtk::DrawingArea::new());
        parent.remove(app);
        overlay.add_overlay(app);
        parent.add(&overlay);
        if let Some(parent) = parent.downcast_ref::<gtk::Box>() {
            parent.set_child_packing(&overlay, true, true, 0, gtk::PackType::Start);
        }
        let places = Places::default();
        let asked = Rc::clone(&places);
        overlay.connect_get_child_position(move |overlay, child| {
            let within = (overlay.allocated_width(), overlay.allocated_height());
            let find = || Some(cut(asked.borrow().get(&key(child))?, within));
            caught(find).flatten()
        });
        overlay.show_all();
        let keyboard = Keyboard::of(app, &overlay)?;
        let stage = Rc::new(Stage {
            app: app.clone(),
            overlay,
            places,
            keyboard,
        });
        STAGES.with_borrow_mut(|all| all.push(Rc::clone(&stage)));
        Ok(stage)
    }

    /// The view of Combine's own page.
    pub fn app(&self) -> &WebView {
        &self.app
    }

    /// Lets a page under Combine's own be seen where that one paints nothing. Combine's page paints
    /// its whole canvas itself, so without a hole in it nothing looks different.
    pub fn see_through(&self) {
        self.app
            .set_background_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
    }

    pub fn add(&self, view: &WebView, place: Place, page: Page) {
        self.keyboard.add(view, page);
        self.draw_after_menus(view);
        self.places.borrow_mut().insert(key(view), rectangle(place));
        self.overlay.add_overlay(view);
        self.order(view, place);
    }

    /// The calendar of a page's date field leaves a white box in the window's corner on Wayland, which
    /// stays until something is drawn there. Such a menu holds a grab of GTK's while it is open.
    fn draw_after_menus(&self, view: &WebView) {
        let overlay = self.overlay.downgrade();
        view.connect_grab_notify(move |_, ended| {
            if ended {
                let overlay = overlay.clone();
                // Once it has closed.
                glib::timeout_add_local_once(Duration::ZERO, move || {
                    if let Some(overlay) = overlay.upgrade() {
                        overlay.queue_draw();
                    }
                });
            }
        });
    }

    pub fn put(&self, view: &WebView, place: Place) {
        self.places.borrow_mut().insert(key(view), rectangle(place));
        self.order(view, place);
        self.overlay.queue_resize();
    }

    /// The first child is drawn first.
    fn order(&self, view: &WebView, place: Place) {
        self.overlay
            .reorder_overlay(view, if place.under { 0 } else { -1 });
    }

    /// To be called before the view ends.
    pub fn remove(&self, view: &WebView) {
        self.keyboard.remove(view);
        self.places.borrow_mut().remove(&key(view));
    }
}

/// A place in whole pixels: its edges are rounded, so that what lies beside it meets it.
#[allow(clippy::cast_possible_truncation)]
fn rectangle(place: Place) -> gdk::Rectangle {
    let edge = |at: f64| at.round() as i32;
    let (x, y) = (edge(place.x), edge(place.y));
    let width = edge(place.x + place.width) - x;
    let height = edge(place.y + place.height) - y;
    gdk::Rectangle::new(x, y, width.max(1), height.max(1))
}

/// The part of a place that is within the window, of this width and height. GTK draws nothing at all
/// of a view that reaches above or below it.
fn cut(place: &gdk::Rectangle, (width, height): (i32, i32)) -> gdk::Rectangle {
    let window = gdk::Rectangle::new(0, 0, width, height);
    place.intersect(&window).unwrap_or_else(|| {
        // Nothing of it can be seen, so it lies beside the window, as large as it is.
        gdk::Rectangle::new(-place.width(), 0, place.width(), place.height())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_place_is_cut_at_the_window_and_what_is_left_stays_where_it_is() {
        let within = |x, y, width, height| {
            let cut = cut(&gdk::Rectangle::new(x, y, width, height), (640, 480));
            (cut.x(), cut.y(), cut.width(), cut.height())
        };
        assert_eq!(within(20, 30, 400, 300), (20, 30, 400, 300));
        assert_eq!(within(20, -10, 400, 300), (20, 0, 400, 290));
        assert_eq!(within(500, 400, 400, 300), (500, 400, 140, 80));
        assert_eq!(within(-50, -50, 900, 900), (0, 0, 640, 480));
        // Out of the window as a whole.
        assert_eq!(within(20, 480, 400, 300), (-400, 0, 400, 300));
    }
}

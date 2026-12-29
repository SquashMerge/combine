//! Where a page lies: over Combine's own page, or under it. Tauri puts its view into a box, where
//! nothing can lie over anything, so the view moves into an overlay with an empty ground.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use gtk::gdk;
use gtk::glib::object::ObjectType;
use gtk::prelude::*;
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::Place;
use super::border::caught;

type Places = Rc<RefCell<BTreeMap<usize, gdk::Rectangle>>>;

pub struct Stage {
    /// The view Combine's own page is drawn in. Places are given in its terms.
    app: WebView,
    overlay: gtk::Overlay,
    /// By the views' addresses in memory. Each is taken out before its view ends.
    places: Places,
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
        overlay.connect_get_child_position(move |_, child| {
            caught(|| asked.borrow().get(&key(child)).cloned()).flatten()
        });
        overlay.show_all();
        let stage = Rc::new(Stage {
            app: app.clone(),
            overlay,
            places,
        });
        STAGES.with_borrow_mut(|all| all.push(Rc::clone(&stage)));
        Ok(stage)
    }

    /// Lets a page under Combine's own be seen where that one paints nothing. Combine's page paints
    /// its whole canvas itself, so without a hole in it nothing looks different.
    pub fn see_through(&self) {
        self.app
            .set_background_color(&gdk::RGBA::new(0.0, 0.0, 0.0, 0.0));
    }

    pub fn add(&self, view: &WebView, place: Place) {
        self.places.borrow_mut().insert(key(view), rectangle(place));
        self.overlay.add_overlay(view);
        self.order(view, place);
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

    pub fn remove(&self, view: &WebView) {
        self.places.borrow_mut().remove(&key(view));
    }

    pub fn focus_app(&self) {
        self.app.grab_focus();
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

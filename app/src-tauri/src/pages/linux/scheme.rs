//! Whether the desktop is light, which decides what `prefers-color-scheme` says in every page here.
//! No page can be given another answer than the rest of the program.

use std::sync::atomic::{AtomicBool, Ordering};

use gtk::gio;
use javascriptcore::ValueExt;
use webkit2gtk::{WebView, WebViewExt};

use super::super::steps::AGENT_WORLD;
use super::border::caught;

const ASKS: &str = "return matchMedia('(prefers-color-scheme: light)').matches";

static LIGHT: AtomicBool = AtomicBool::new(false);

/// As it was when a page was last opened. False before that.
pub fn desktop_is_light() -> bool {
    LIGHT.load(Ordering::Relaxed)
}

/// Asks the view of Combine's own page, which answers also when the new one hangs.
pub fn look(app: &WebView) {
    app.call_async_javascript_function(
        ASKS,
        None,
        Some(AGENT_WORLD),
        None,
        gio::Cancellable::NONE,
        |said| {
            caught(|| {
                if let Ok(is_light) = said {
                    LIGHT.store(is_light.to_boolean(), Ordering::Relaxed);
                }
            });
        },
    );
}

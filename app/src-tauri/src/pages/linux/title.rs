//! A page's title.

use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::ViewEvent;
use super::delegates::Voice;

/// More than is kept of a title.
const TITLE_MAX: usize = 1024;

/// Reports a view's title each time it changes.
pub fn follow(web: &WebView, voice: &Voice) {
    let own = voice.clone();
    web.connect_title_notify(move |web| {
        own.answer((), || {
            own.reports.said(own.view, || {
                let title = web.title().unwrap_or_default();
                ViewEvent::Title(title.chars().take(TITLE_MAX).collect())
            });
        });
    });
}

//! A running app of another host, all the way (#520), in a real WebKit view.

use std::path::Path;

use combine_app::pages::service::PageState;
use objc2::rc::Retained;
use objc2_web_kit::WKWebView;

use super::app::{draws, App};
use super::pages::through;
use super::window::{click, has_keyboard, kill, stand_in, types_nowhere};

type Rig<'a> = through::Rig<'a, App>;

/// The user types in the page, with a terminal beside it.
#[track_caller]
fn typed_in(rig: &Rig<'_>, view: &Retained<WKWebView>) {
    stand_in(rig.app);
    click(rig.app, 200.0, 250.0);
    rig.until(0, "press", |state| *state == PageState::Pressed);
    assert!(has_keyboard(rig.app, view), "the page isn't typed in");
}

/// From the first click to the end: hot reload, a sign-in, a large file, a crash, a stop, the host
/// gone and back, and the URL removed. The terminal beside it is never typed in.
pub fn an_app_of_another_host(app: &App, dir: &Path) {
    let nowhere = |why: &str| types_nowhere(app, why);
    app.as_key(|| {
        through::another_host(
            app,
            &draws(app),
            dir,
            &typed_in,
            &|view| kill(view),
            &nowhere,
        )
    });
}

pub fn two_apps_on_one_port(app: &App, dir: &Path) {
    through::two_apps_on_one_port(app, &draws(app), dir);
}

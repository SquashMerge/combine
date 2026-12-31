//! An agent's steps and pictures in a view that is no page of the service's, such as Combine's own
//! (#563). Only for a test program that shows a whole Combine of its own, away from the user's:
//! nothing in the app may call it, and arch-guard sees to that (`steps-in-any-view-only-in-tests`).

use std::cell::Cell;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use combine_protocol::HostId;
use objc2::rc::Retained;
use objc2::MainThreadMarker;
use objc2_web_kit::WKWebView;

use super::super::address::PageRef;
use super::super::engine::{NotMade, ViewId};
use super::super::hold::Hold;
use super::super::needs::{Need, PagesHandle};
use super::super::steps::{CommandKeys, Held};
use super::{caught, input, picture, scripts, OnMain};

/// The view that `find` gives, for steps until `until` or the end of `hold`. `find` is asked on the
/// main thread before each thing that is done there. The view is guarded as a page is, so whoever is
/// done with it calls [`Held::release`].
#[doc(hidden)]
pub fn use_this_view(
    on_main: OnMain,
    find: impl Fn(MainThreadMarker) -> Option<Retained<WKWebView>> + Send + Sync + 'static,
    commands: CommandKeys,
    hold: Arc<Hold>,
    until: Instant,
) -> Held {
    let (on_main, find) = (Mutex::new(on_main), Arc::new(find));
    let pages = PagesHandle::new(move |need| {
        let find = Arc::clone(&find);
        let call = move || {
            caught(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    does(need, || find(mtm), mtm);
                }
            });
        };
        if let Ok(on_main) = on_main.lock() {
            on_main(Box::new(call));
        }
    });
    Held {
        pages,
        // Of no panel. Only `go` and what a page's service is asked for need one.
        page: PageRef {
            host: HostId(String::new()),
            space: String::new(),
            panel: String::new(),
        },
        view: ViewId(0),
        hold,
        until,
        in_vain: Cell::default(),
        commands,
    }
}

fn does(need: Need, find: impl Fn() -> Option<Retained<WKWebView>>, mtm: MainThreadMarker) {
    match need {
        Need::Script(_, script, hold, answer) => {
            let may = hold.is_none_or(|hold| hold.ended().is_none());
            match find().filter(|_| may) {
                Some(web) => scripts::run(&web, &script, answer, mtm),
                None => answer(None),
            }
        }
        Need::Input(_, event, hold, made) => match find().filter(|_| hold.ended().is_none()) {
            Some(web) => input::make(&web, &event, None, made),
            None => made(Err(NotMade::No)),
        },
        Need::Picture(_, taken) => match find() {
            Some(web) => picture::take(&web, taken, mtm),
            None => taken(None),
        },
        Need::Go(_, _, _, answer) => {
            let _ = answer.send(Err("only the page of an app goes to a path".to_owned()));
        }
        // The service's own, and there is none: whoever asks hears that.
        Need::Use(_) | Need::Lend(..) | Need::Unuse(..) | Need::Lines(..) => {}
    }
}

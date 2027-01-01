//! An agent's steps and pictures in a view that is no page of the service's, such as Combine's own
//! (#563). Only for a test program that shows a whole Combine of its own, away from the user's:
//! nothing in the app may call it, and arch-guard sees to that (`steps-in-any-view-only-in-tests`).

use std::cell::{Cell, RefCell};
use std::ptr;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use combine_protocol::HostId;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject, Sel};
use objc2::{
    define_class, msg_send, sel, ClassType, DefinedClass, MainThreadMarker, MainThreadOnly,
};
use objc2_app_kit::NSWindow;
use objc2_foundation::NSObject;
use objc2_web_kit::{WKNavigationDelegate, WKWebView};

use super::super::address::PageRef;
use super::super::engine::{NotMade, ViewId};
use super::super::gesture::Gestures;
use super::super::hold::{Hold, HoldEnd};
use super::super::needs::{Need, PagesHandle};
use super::super::steps::{CommandKeys, Held};
use super::fence::Fence;
use super::{caught, keyboard, picture, MainOnly, OnMain};

/// `web` for steps until `until` or the end of `hold`. The steps are for this view alone: if it
/// isn't in its window at the next step, `hold` ends. As in a page, each is for the document it began
/// in. Keys with Command are made as `commands` says in the view that [`keyboard::watch`] was told is
/// Combine's own, and in any other never.
///
/// The view is guarded as a page is, so whoever is done with it calls [`Held::release`]. Nothing is
/// done after that. One run at a time for a view: the next begins once that is through.
///
/// # Panics
///
/// While another run has the view, and where [`keyboard::watch`] wasn't called. What that sets up
/// drops a made key that the view did nothing with. Without it WebKit hands one with Command on to
/// the app's menu.
#[doc(hidden)]
pub fn use_this_view(
    web: &Retained<WKWebView>,
    on_main: OnMain,
    commands: CommandKeys,
    hold: Arc<Hold>,
    until: Instant,
    mtm: MainThreadMarker,
) -> Held {
    assert!(keyboard::is_watched(), "nothing would drop an unused key");
    let commands = if keyboard::is_combines(web) {
        commands
    } else {
        CommandKeys::Refused
    };
    let target = RefCell::new(Some(Target::of(web.clone(), Arc::clone(&hold), mtm)));
    let (on_main, target) = (Mutex::new(on_main), Arc::new(MainOnly::new(target, mtm)));
    let pages = PagesHandle::new(move |need| {
        let target = Arc::clone(&target);
        let call = move || {
            caught(|| {
                if let Some(mtm) = MainThreadMarker::new() {
                    does(need, target.get(mtm), mtm);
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
        signs: None,
    }
}

fn does(need: Need, target: &RefCell<Option<Target>>, mtm: MainThreadMarker) {
    // Nothing stays borrowed, since WebKit may call back.
    let there = || {
        let target = target.borrow();
        let target = target.as_ref().filter(|target| target.is_there())?;
        Some((target.web.clone(), target.fence.clone()))
    };
    match need {
        // The agent is done, wherever the view is by now.
        Need::Script(_, script, None, answer) => match target.take() {
            Some(target) => target.fence.script(&target.web, &script, answer, mtm),
            None => answer(None),
        },
        Need::Script(_, script, Some(hold), answer) => {
            match there().filter(|_| hold.ended().is_none()) {
                Some((web, fence)) => fence.script(&web, &script, answer, mtm),
                None => answer(None),
            }
        }
        Need::Input(_, event, hold, made) => match there().filter(|_| hold.ended().is_none()) {
            Some((web, fence)) => fence.input(&web, &event, None, made),
            None => made(Err(NotMade::No)),
        },
        Need::Picture(_, taken) => match there() {
            Some((web, _)) => picture::take(&web, taken, mtm),
            None => taken(None),
        },
        Need::Go(_, _, _, answer) => {
            let _ = answer.send(Err("only the page of an app goes to a path".to_owned()));
        }
        // The service's own, and there is none: whoever asks hears that.
        Need::Use(_) | Need::Lend(..) | Need::Unuse(..) | Need::Lines(..) => {}
    }
}

/// The view the steps are for.
struct Target {
    web: Retained<WKWebView>,
    window: Option<Retained<NSWindow>>,
    hold: Arc<Hold>,
    fence: Fence,
    commits: Retained<Commits>,
}

impl Target {
    fn of(web: Retained<WKWebView>, hold: Arc<Hold>, mtm: MainThreadMarker) -> Target {
        let gestures = Gestures::of(ViewId(0));
        // SAFETY: a getter of a live view on the main thread.
        let was = unsafe { web.navigationDelegate() };
        let has_run = was
            .as_ref()
            .is_some_and(|was| was.isKindOfClass(Commits::class()));
        assert!(!has_run, "another run has the view");
        let commits = Commits::new(was, gestures.clone(), mtm);
        // SAFETY: a call on a live view on the main thread, with a delegate this keeps.
        unsafe { web.setNavigationDelegate(Some(ProtocolObject::from_ref(&*commits))) };
        Target {
            window: web.window(),
            fence: Fence::of(gestures),
            web,
            hold,
            commits,
        }
    }

    /// Whether the view is in the window it was in. The hold ends if not. Asked before each thing
    /// that is done in it, so nobody notices one that was taken out and put back in between.
    fn is_there(&self) -> bool {
        let is_there = self.window.is_some() && self.web.window() == self.window;
        if !is_there {
            self.hold.end(HoldEnd::PageGone);
        }
        is_there
    }
}

impl Drop for Target {
    /// Gives the view its own delegate back, unless it has another by now.
    fn drop(&mut self) {
        // SAFETY: calls on a live view on the main thread, where `MainOnly` drops this. Whoever made
        // the delegate keeps it.
        unsafe {
            let now = self.web.navigationDelegate();
            if now.is_some_and(|now| ptr::addr_eq(&raw const *now, &raw const *self.commits)) {
                let was = self.commits.ivars().was.as_deref();
                self.web.setNavigationDelegate(was);
            }
        }
    }
}

struct CommitsIvars {
    was: Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>,
    gestures: Gestures,
}

define_class!(
    /// Counts the documents that come into a view, and leaves all else to the delegate it had.
    // SAFETY: NSObject has no rules for its subclasses, and this one has no `Drop`.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "CombineOwnViewCommits"]
    #[ivars = CommitsIvars]
    struct Commits;

    unsafe impl NSObjectProtocol for Commits {
        #[unsafe(method(respondsToSelector:))]
        fn responds(&self, name: Sel) -> bool {
            // SAFETY: NSObject has the method.
            let own: bool = unsafe { msg_send![super(self), respondsToSelector: name] };
            own || self.is_for_was(name)
        }
    }

    unsafe impl WKNavigationDelegate for Commits {
        #[unsafe(method(webView:didCommitNavigation:))]
        fn committed(&self, web: Option<&WKWebView>, load: *const AnyObject) {
            caught(|| self.ivars().gestures.another());
            if let Some(was) = &self.ivars().was {
                if self.is_for_was(sel!(webView:didCommitNavigation:)) {
                    // SAFETY: it has the method, and gets what WebKit passed.
                    unsafe { msg_send![&**was, webView: web, didCommitNavigation: load] }
                }
            }
        }
    }

    impl Commits {
        #[unsafe(method(forwardingTargetForSelector:))]
        fn target(&self, _: Sel) -> *mut AnyObject {
            let was = self.ivars().was.as_ref();
            was.map_or(ptr::null_mut(), |was| Retained::as_ptr(was).cast_mut().cast())
        }
    }
);

impl Commits {
    fn new(
        was: Option<Retained<ProtocolObject<dyn WKNavigationDelegate>>>,
        gestures: Gestures,
        mtm: MainThreadMarker,
    ) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(CommitsIvars { was, gestures });
        // SAFETY: `init` of NSObject.
        unsafe { msg_send![super(this), init] }
    }

    fn is_for_was(&self, name: Sel) -> bool {
        let was = self.ivars().was.as_ref();
        was.is_some_and(|was| was.respondsToSelector(name))
    }
}

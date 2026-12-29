//! Runs the script that says where a page is scrolled to (`pages/scroll.rs`) in a view, and keeps
//! what it last said.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk::gio;
use javascriptcore::{Value, ValueExt};
use webkit2gtk::{
    UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime, WebView, WebViewExt,
};

use super::super::console::MESSAGE_MAX;
use super::super::engine::ViewId;
use super::super::scroll::{script, spots, Spot, HANDLER, NOW};
use super::super::service::EngineReports;
use super::border::answer;

const WORLD: &str = "combine";

fn told(said: &Value) -> Option<Vec<Spot>> {
    let text = said.is_string().then(|| said.to_str())?;
    (text.encode_utf16().count() <= MESSAGE_MAX)
        .then(|| spots(&text))
        .flatten()
}

/// Where a page is scrolled to.
#[derive(Clone)]
pub struct Scroll {
    view: ViewId,
    reports: EngineReports,
    now: Rc<RefCell<Vec<Spot>>>,
    /// Whether the page is there. The document of the check, which comes before it, has the script
    /// too and can't be scrolled.
    begun: Rc<Cell<bool>>,
}

impl Scroll {
    /// Follows how far the page of `view` is scrolled, and starts it at `before`.
    pub fn follow(
        view: ViewId,
        before: Vec<Spot>,
        content: &UserContentManager,
        reports: EngineReports,
    ) -> Scroll {
        content.add_script(&UserScript::for_world(
            &script(&before),
            UserContentInjectedFrames::TopFrame,
            UserScriptInjectionTime::Start,
            WORLD,
            &[],
            &[],
        ));
        let this = Scroll {
            view,
            reports,
            now: Rc::new(RefCell::new(before)),
            begun: Rc::default(),
        };
        let own = this.clone();
        content.connect_script_message_received(Some(HANDLER), move |_, message| {
            answer(view, &own.reports, (), || {
                own.take(message.js_value().as_ref());
            });
        });
        content.register_script_message_handler_in_world(HANDLER, WORLD);
        this
    }

    /// From now on it is the page that says where it is.
    pub fn begin(&self) {
        self.begun.set(true);
    }

    fn take(&self, said: Option<&Value>) {
        if let Some(told) = said.filter(|_| self.begun.get()).and_then(told) {
            self.now.replace(told);
        }
    }

    /// Asks the page where it is now, which it may not have told yet, and calls `then` when it has
    /// said so or can't. One that hangs never does.
    pub fn look(&self, web: &WebView, then: impl FnOnce() + 'static) {
        let this = self.clone();
        web.evaluate_javascript(
            NOW,
            Some(WORLD),
            None,
            gio::Cancellable::NONE,
            move |said| {
                answer(this.view, &this.reports, (), || {
                    this.take(said.ok().as_ref());
                    then();
                });
            },
        );
    }

    /// Where it was when it last told.
    pub fn spots(&self) -> Vec<Spot> {
        self.now.borrow().clone()
    }
}

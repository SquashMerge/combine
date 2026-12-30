//! Has `pages/shield.rs` in a view: brings what its script asks to it, and the answers back.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::glib;
use gtk::prelude::*;
use webkit2gtk::{
    LoadEvent, UserContentInjectedFrames, UserContentManager, UserContentManagerExt, UserScript,
    UserScriptInjectionTime, WebView, WebViewExt,
};

use super::super::calls::Reply;
use super::super::engine::ViewId;
use super::super::service::EngineReports;
use super::super::shield::{said, Answers, Frames, HANDLER, MESSAGE_MAX, SCRIPT};
use super::super::steps::AGENT_WORLD;
use super::border::answer;
use super::calls::{asked, Answered};

/// How long the frames may take to say that they are on.
const CONFIRMS_WITHIN: Duration = Duration::from_secs(1);

/// Gets whether the clipboard is safe from the page.
type Safe = Box<dyn FnOnce(bool)>;

/// The documents that a view had: the page's own, and the frames' that a step can reach into. Also
/// how often it was given back to the user, so what an agent asked before that counts no more.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Documents {
    page: u64,
    frames: u64,
    given_back: u64,
}

/// What keeps the clipboard from the page of one view.
pub struct Shield {
    view: ViewId,
    reports: EngineReports,
    frames: RefCell<Frames<Answered>>,
    /// Who waits for the frames, by a number.
    waits: RefCell<Vec<(u64, Safe)>>,
    last: Cell<u64>,
    /// How many there were so far, and how many when our script guarded what was there.
    documents: Cell<Documents>,
    guarded: Cell<Option<Documents>>,
}

impl Shield {
    /// To be called before the view loads anything. `copy` for a page that is an agent's alone.
    pub fn give(
        view: ViewId,
        copy: bool,
        content: &UserContentManager,
        reports: EngineReports,
    ) -> Rc<Shield> {
        content.add_script(&UserScript::for_world(
            SCRIPT,
            UserContentInjectedFrames::AllFrames,
            UserScriptInjectionTime::Start,
            AGENT_WORLD,
            &[],
            &[],
        ));
        let this = Rc::new(Shield {
            view,
            reports,
            frames: RefCell::new(Frames::new(copy)),
            waits: RefCell::default(),
            last: Cell::default(),
            documents: Cell::default(),
            guarded: Cell::default(),
        });
        let own = Rc::downgrade(&this);
        let signal = format!("script-message-with-reply-received::{HANDLER}");
        content.connect_local(&signal, false, move |values| {
            if let Some(own) = own.upgrade() {
                answer(own.view, &own.reports, (), || own.hear(values));
            }
            Some(true.to_value())
        });
        content.register_script_message_handler_with_reply(HANDLER, Some(AGENT_WORLD));
        this
    }

    /// Hears of the view's documents.
    pub fn follow(self: &Rc<Self>, web: &WebView) {
        let own = Rc::downgrade(self);
        web.connect_load_changed(move |_, event| {
            if let Some(own) = own.upgrade().filter(|_| event == LoadEvent::Committed) {
                answer(own.view, &own.reports, (), || {
                    let mut documents = own.documents.get();
                    documents.page += 1;
                    own.documents.set(documents);
                    own.frames.borrow_mut().renewed();
                });
            }
        });
    }

    fn hear(&self, values: &[glib::Value]) {
        let Some((value, to)) = asked(values) else {
            return;
        };
        let Some(said) = super::text(&value, MESSAGE_MAX).and_then(|text| said(&text)) else {
            return;
        };
        if self.frames.borrow().is_new(&said) {
            let mut documents = self.documents.get();
            documents.frames += 1;
            self.documents.set(documents);
        }
        let answers = self.frames.borrow_mut().hear(said, to);
        give(answers);
        if self.is_safe() {
            let waits = self.waits.take();
            waits.into_iter().for_each(|(_, then)| then(true));
        }
    }

    pub fn is_safe(&self) -> bool {
        self.frames.borrow().is_safe()
    }

    pub fn documents(&self) -> Documents {
        self.documents.get()
    }

    /// Our script says that it guards the page. `documents` were there when it was sent.
    pub fn guards(&self, documents: Documents) {
        self.guarded.set(Some(documents));
    }

    /// Whether no document has come since the page was guarded.
    pub fn is_guarded(&self) -> bool {
        self.guarded.get() == Some(self.documents.get())
    }

    /// Whether the page is still the one that was guarded for this agent, whatever its frames are.
    pub fn is_same_page(&self) -> bool {
        let guarded = self.guarded.get();
        let now = self.documents.get();
        guarded.is_some_and(|was| (was.page, was.given_back) == (now.page, now.given_back))
    }

    /// An agent uses the page. `then` hears once every frame is on, or that one isn't in time.
    pub fn hold(self: &Rc<Self>, then: impl FnOnce(bool) + 'static) {
        let answers = self.frames.borrow_mut().hold(true);
        give(answers);
        if self.is_safe() {
            return then(true);
        }
        let number = self.last.get() + 1;
        self.last.set(number);
        self.waits.borrow_mut().push((number, Box::new(then)));
        let own = Rc::downgrade(self);
        glib::timeout_add_local_once(CONFIRMS_WITHIN, move || {
            let Some(own) = own.upgrade() else { return };
            answer(own.view, &own.reports, (), || {
                let mut waits = own.waits.borrow_mut();
                let at = waits.iter().position(|(one, _)| *one == number);
                let late = at.map(|at| waits.remove(at));
                drop(waits);
                if let Some((_, then)) = late {
                    then(false);
                }
            });
        });
    }

    /// The page is the user's again.
    pub fn release(&self) {
        let mut documents = self.documents.get();
        documents.given_back += 1;
        self.documents.set(documents);
        let answers = self.frames.borrow_mut().hold(false);
        give(answers);
        for (_, then) in self.waits.take() {
            then(false);
        }
    }
}

fn give(answers: Answers<Answered>) {
    for (asks, be) in answers {
        asks.give(be.text());
    }
}

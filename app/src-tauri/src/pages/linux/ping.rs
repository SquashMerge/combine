//! Whether a page still answers. The engine says so only much later or not at all, so a script of
//! ours is run in the page again and again. A page in a loop runs none.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::Duration;

use gtk::gio::Cancellable;
use gtk::glib::{self, ControlFlow, SourceId};
use gtk::prelude::*;
use webkit2gtk::{WebView, WebViewExt};

use super::super::engine::ViewEvent;
use super::delegates::Voice;

const EVERY: Duration = Duration::from_millis(500);
/// How many times in a row without an answer: 5 s. Counted, and not measured, so that a while in
/// which Combine itself did nothing isn't held against the page.
const PATIENCE: u32 = 10;
const WORLD: &str = "combine";

#[derive(Debug, PartialEq)]
enum Turn {
    Ask,
    Wait,
    /// It is told once.
    Hangs,
}

/// What is known of a page.
#[derive(Default)]
struct Answers {
    /// How many turns ago it was asked. None when it owes no answer.
    asked: Cell<Option<u32>>,
    hangs: Cell<bool>,
}

impl Answers {
    fn turn(&self, can_be_seen: bool) -> Turn {
        if !can_be_seen {
            // It may be slow for that reason. It is asked anew once it is shown.
            self.asked.set(None);
            return Turn::Wait;
        }
        let Some(turns) = self.asked.get() else {
            self.asked.set(Some(0));
            return Turn::Ask;
        };
        self.asked.set(Some(turns + 1));
        if turns + 1 >= PATIENCE && !self.hangs.replace(true) {
            return Turn::Hangs;
        }
        Turn::Wait
    }

    /// Says whether it was told to hang until now.
    fn answered(&self) -> bool {
        self.asked.set(None);
        self.hangs.replace(false)
    }
}

/// Asks a page for as long as this is kept.
pub struct Ping(RefCell<Option<SourceId>>);

impl Ping {
    /// The page is asked once `is_there` says that it opened, and while it is shown.
    pub fn start(web: &WebView, is_there: impl Fn() -> bool + 'static, voice: Voice) -> Ping {
        let answers = Rc::<Answers>::default();
        let web = web.downgrade();
        Ping(RefCell::new(Some(glib::timeout_add_local(
            EVERY,
            move || {
                if let Some(web) = web.upgrade() {
                    voice.answer((), || turn(&web, is_there(), &answers, &voice));
                }
                ControlFlow::Continue
            },
        ))))
    }
}

fn turn(web: &WebView, is_there: bool, answers: &Rc<Answers>, voice: &Voice) {
    match answers.turn(is_there && web.is_visible()) {
        Turn::Wait => {}
        Turn::Hangs => voice.say(ViewEvent::Hangs(true)),
        Turn::Ask => {
            let (answers, voice) = (Rc::clone(answers), voice.clone());
            // Also when it fails: then there is no page that hangs.
            web.evaluate_javascript("0", Some(WORLD), None, Cancellable::NONE, move |_| {
                voice.answer((), || {
                    if answers.answered() {
                        voice.say(ViewEvent::Hangs(false));
                    }
                });
            });
        }
    }
}

impl Drop for Ping {
    fn drop(&mut self) {
        if let Some(timer) = self.0.take() {
            timer.remove();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_hangs_after_five_seconds_and_is_told_so_once() {
        let answers = Answers::default();
        for _ in 0..3 {
            assert_eq!(answers.turn(true), Turn::Ask);
            assert_eq!(answers.turn(true), Turn::Wait);
            assert!(!answers.answered());
        }
        assert_eq!(answers.turn(true), Turn::Ask);
        for _ in 1..PATIENCE {
            assert_eq!(answers.turn(true), Turn::Wait);
        }
        assert_eq!(answers.turn(true), Turn::Hangs);
        assert_eq!(answers.turn(true), Turn::Wait);
        assert!(answers.answered());
        assert_eq!(answers.turn(true), Turn::Ask);
    }

    #[test]
    fn a_hidden_page_isnt_asked_and_isnt_said_to_hang() {
        let answers = Answers::default();
        assert_eq!(answers.turn(true), Turn::Ask);
        for _ in 0..PATIENCE * 2 {
            assert_eq!(answers.turn(false), Turn::Wait);
        }
        // Its time starts anew.
        assert_eq!(answers.turn(true), Turn::Ask);
        assert_eq!(answers.turn(true), Turn::Wait);
        assert!(!answers.answered());
    }
}

//! What a page asks through `window.combine` (`sdk.rs`), and what becomes of each call: how often
//! and how much it may ask, which calls wait for the host, and who waits for the next theme. The
//! engine brings the calls and the way to answer each.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::time::Instant;

use super::console::Rate;
use super::sdk::{
    reply, said, Answer, Ask, Refusal, Said, Saves, ASKS_PER_SECOND, ASK_MAX, WAITING_MAX,
};

/// The engine's way to answer one call of a page.
pub trait Reply: Clone {
    fn give(&self, text: &str);
}

/// A text a page sent, which is read only when its size is right.
pub struct Sent<F> {
    /// Its UTF-16 units.
    pub units: usize,
    pub read: F,
}

/// The calls of one view. Nothing stays borrowed while one is answered, since the engine may call
/// back.
pub struct Calls<R> {
    saves: Saves,
    /// What a page whose saves go nowhere saved.
    kept: RefCell<Option<String>>,
    started: Instant,
    rate: RefCell<Rate>,
    calls: Cell<u64>,
    waiting: RefCell<BTreeMap<u64, R>>,
    /// The theme's number and text, and who waits for the next one.
    theme: RefCell<(u64, String)>,
    follows: RefCell<Option<R>>,
}

fn end(to: &impl Reply, answer: &Answer) {
    to.give(&reply(answer));
}

impl<R: Reply> Calls<R> {
    pub fn new(saves: Saves, theme: (u64, String)) -> Calls<R> {
        Calls {
            saves,
            kept: RefCell::default(),
            started: Instant::now(),
            rate: RefCell::default(),
            calls: Cell::new(0),
            waiting: RefCell::default(),
            theme: RefCell::new(theme),
            follows: RefCell::default(),
        }
    }

    /// Takes a call. `sent` gives its text, or None when it is none or doesn't come from the page's
    /// own document. Gives the call's number and what is asked when that is for the host: it waits
    /// for [`Calls::answer`]. Every other call is answered here.
    pub fn asked<F: FnOnce() -> String>(
        &self,
        sent: impl FnOnce() -> Option<Sent<F>>,
        to: &R,
    ) -> Option<(u64, Ask)> {
        self.asked_in(self.started.elapsed().as_secs(), sent, to)
    }

    fn asked_in<F: FnOnce() -> String>(
        &self,
        second: u64,
        sent: impl FnOnce() -> Option<Sent<F>>,
        to: &R,
    ) -> Option<(u64, Ask)> {
        let refuse = |why| {
            end(to, &Err(why));
            None
        };
        if self.rate.borrow_mut().count(second) > ASKS_PER_SECOND {
            return refuse(Refusal::too_many());
        }
        let odd = || Refusal::new("failed", "Combine doesn't know what the page asks for.");
        let Some(sent) = sent() else {
            return refuse(odd());
        };
        if sent.units > ASK_MAX {
            return refuse(Refusal::too_large());
        }
        match said((sent.read)()) {
            None => refuse(odd()),
            Some(Said::Theme(known)) => {
                self.follow(known, to);
                None
            }
            Some(Said::Data(ask)) => self.data(ask, to),
        }
    }

    fn follow(&self, known: u64, to: &R) {
        // A document that was replaced may still wait.
        if let Some(before) = self.follows.take() {
            end(&before, &Ok(None));
        }
        let (rev, theme) = self.theme.borrow().clone();
        if rev == known {
            self.follows.replace(Some(to.clone()));
        } else {
            end(to, &Ok(Some(theme)));
        }
    }

    fn data(&self, ask: Ask, to: &R) -> Option<(u64, Ask)> {
        if matches!(&ask, Ask::Save(json) if json.len() >= ASK_MAX) {
            end(to, &Err(Refusal::too_large()));
            return None;
        }
        if self.saves == Saves::InView {
            let found = match ask {
                Ask::Load => self.kept.borrow().clone(),
                Ask::Save(json) => {
                    self.kept.replace(Some(json));
                    None
                }
            };
            end(to, &Ok(found));
            return None;
        }
        if self.waiting.borrow().len() >= WAITING_MAX {
            end(to, &Err(Refusal::too_many()));
            return None;
        }
        let call = self.calls.get() + 1;
        self.calls.set(call);
        self.waiting.borrow_mut().insert(call, to.clone());
        Some((call, ask))
    }

    /// Ends the page's call with this number.
    pub fn answer(&self, call: u64, answer: &Answer) {
        let to = self.waiting.borrow_mut().remove(&call);
        if let Some(to) = to {
            end(&to, answer);
        }
    }

    /// Combine looks another way.
    pub fn theme(&self, theme: (u64, String)) {
        if let Some(follows) = self.follows.take() {
            end(&follows, &Ok(Some(theme.1.clone())));
        }
        self.theme.replace(theme);
    }

    /// Ends every call, since the page goes.
    pub fn end(&self) {
        let waiting = self.waiting.take();
        for to in waiting.values() {
            end(to, &Err(Refusal::ended()));
        }
        if let Some(follows) = self.follows.take() {
            end(&follows, &Ok(None));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use super::*;

    /// Keeps the texts it was given.
    #[derive(Clone, Default)]
    struct Heard(Rc<RefCell<Vec<String>>>);
    impl Reply for Heard {
        fn give(&self, text: &str) {
            self.0.borrow_mut().push(text.to_owned());
        }
    }
    impl Heard {
        /// What it was given since it was last asked: at most one text, as a call has one answer.
        fn text(&self) -> Option<String> {
            let mut texts = self.0.take();
            assert!(texts.len() <= 1, "{texts:?}");
            texts.pop()
        }
    }

    fn calls(saves: Saves) -> Calls<Heard> {
        Calls::new(saves, (1, "one".to_owned()))
    }

    /// Asks in a second of its own, so that no call is one too many.
    fn ask(calls: &Calls<Heard>, text: &str) -> (Option<(u64, Ask)>, Heard) {
        thread_local! {
            static SECOND: Cell<u64> = const { Cell::new(0) };
        }
        SECOND.set(SECOND.get() + 1);
        ask_in(calls, SECOND.get(), text)
    }

    fn ask_in(calls: &Calls<Heard>, second: u64, text: &str) -> (Option<(u64, Ask)>, Heard) {
        let heard = Heard::default();
        let sent = || {
            Some(Sent {
                units: text.encode_utf16().count(),
                read: || text.to_owned(),
            })
        };
        (calls.asked_in(second, sent, &heard), heard)
    }

    fn refused(heard: &Heard, code: &str) -> bool {
        let start = format!("!{code} ");
        heard.text().is_some_and(|text| text.starts_with(&start))
    }

    #[test]
    fn a_call_for_the_host_waits_for_its_own_answer() {
        let calls = calls(Saves::Host);
        let (load, loaded) = ask(&calls, "l");
        let (save, saved) = ask(&calls, "s[1]");
        let (Some((load, Ask::Load)), Some((save, Ask::Save(json)))) = (load, save) else {
            panic!("not for the host");
        };
        assert_eq!(json, "[1]");
        assert_eq!((loaded.text(), saved.text()), (None, None));
        calls.answer(save, &Ok(None));
        assert_eq!((loaded.text(), saved.text()), (None, Some("-".to_owned())));
        calls.answer(load, &Ok(Some("[0]".to_owned())));
        assert_eq!(loaded.text().as_deref(), Some("=[0]"));
        // Each has one answer, and an unknown number is nobody's.
        for call in [load, save, 99] {
            calls.answer(call, &Err(Refusal::offline()));
        }
        assert_eq!((loaded.text(), saved.text()), (None, None));
    }

    #[test]
    fn only_so_many_calls_wait_and_the_end_answers_them_all() {
        let calls = calls(Saves::Host);
        let waiting: Vec<_> = (0..WAITING_MAX).map(|_| ask(&calls, "l")).collect();
        assert!(waiting.iter().all(|(call, _)| call.is_some()));
        let (more, heard) = ask(&calls, "l");
        assert!(more.is_none() && refused(&heard, "too_many"));
        let first = waiting[0].0.as_ref().unwrap().0;
        calls.answer(first, &Ok(None));
        assert!(waiting[0].1.text().is_some());
        let (_, next) = ask(&calls, "l");
        let (_, follows) = ask(&calls, "t1");
        calls.end();
        assert!(refused(&next, "ended"));
        assert!(waiting[1..]
            .iter()
            .all(|(_, heard)| refused(heard, "ended")));
        assert_eq!(waiting[0].1.text(), None);
        assert_eq!(follows.text().as_deref(), Some("-"));
        calls.end();
        assert_eq!((next.text(), follows.text()), (None, None));
    }

    #[test]
    fn a_page_asks_only_so_often_in_a_second() {
        let calls = calls(Saves::InView);
        for _ in 0..ASKS_PER_SECOND {
            let (_, heard) = ask_in(&calls, 5, "l");
            assert_eq!(heard.text().as_deref(), Some("-"));
        }
        // What comes past that isn't even looked at.
        let heard = Heard::default();
        let unseen = || -> Option<Sent<fn() -> String>> { panic!("it was looked at") };
        assert_eq!(calls.asked_in(5, unseen, &heard), None);
        assert!(refused(&heard, "too_many"));
        let (_, heard) = ask_in(&calls, 6, "l");
        assert_eq!(heard.text().as_deref(), Some("-"));
    }

    #[test]
    fn a_text_that_is_too_long_isnt_read_and_an_odd_one_is_refused() {
        let calls = calls(Saves::Host);
        let heard = Heard::default();
        let long = || {
            Some(Sent {
                units: ASK_MAX + 1,
                read: || -> String { panic!("it was read") },
            })
        };
        assert_eq!(calls.asked(long, &heard), None);
        assert!(refused(&heard, "too_large"));
        // Few enough units, but too many bytes; and the longest there is.
        let wide = format!("s{}", "\u{fc}".repeat(ASK_MAX / 2 + 1));
        let (call, heard) = ask(&calls, &wide);
        assert!(call.is_none() && refused(&heard, "too_large"));
        let (call, heard) = ask(&calls, &format!("s{}", "1".repeat(ASK_MAX - 1)));
        assert!(call.is_some() && heard.text().is_none());
        for odd in ["", "x", "l1", "t"] {
            let (call, heard) = ask(&calls, odd);
            assert!(call.is_none() && refused(&heard, "failed"), "{odd}");
        }
        // A frame's, or no text at all.
        let none = || None::<Sent<fn() -> String>>;
        assert_eq!(calls.asked(none, &heard), None);
        assert!(refused(&heard, "failed"));
    }

    #[test]
    fn saves_in_the_view_never_leave_it() {
        let calls = calls(Saves::InView);
        for (text, answer) in [("l", "-"), ("s[1]", "-"), ("s[2]", "-"), ("l", "=[2]")] {
            let (call, heard) = ask(&calls, text);
            assert_eq!(call, None);
            assert_eq!(heard.text().as_deref(), Some(answer), "{text}");
        }
    }

    #[test]
    fn a_page_hears_of_the_next_theme_once() {
        let calls = calls(Saves::Host);
        let (_, late) = ask(&calls, "t0");
        assert_eq!(late.text().as_deref(), Some("=one"));
        let (_, first) = ask(&calls, "t1");
        assert_eq!(first.text(), None);
        // Another document of the view takes its place.
        let (_, second) = ask(&calls, "t1");
        assert_eq!(first.text().as_deref(), Some("-"));
        calls.theme((2, "two".to_owned()));
        assert_eq!(second.text().as_deref(), Some("=two"));
        calls.theme((3, "three".to_owned()));
        assert_eq!((first.text(), second.text()), (None, None));
        let (_, third) = ask(&calls, "t2");
        assert_eq!(third.text().as_deref(), Some("=three"));
    }
}

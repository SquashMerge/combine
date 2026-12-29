//! What a page asks through `window.combine` (`sdk.rs`), and what becomes of each call: how often
//! and how much it may ask, which calls wait for the host, and who waits for the next theme or for
//! newer data. The engine brings the calls and the way to answer each.

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::Instant;

use super::console::Rate;
use super::results::News;
use super::sdk::{
    reply, said, Act, Answer, Ask, Refusal, Said, Saves, ASKS_PER_SECOND, ASK_MAX, WAITING_MAX,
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

/// What a page asks for that isn't answered here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Asked {
    /// Something about what it saves. The call with this number waits for [`Calls::answer`].
    Data(u64, Ask),
    /// Something that depends on the user's input. All but a refresh waits in the same way.
    Act(Act),
}

/// Something of which a page always waits for the next: its number and text, and who waits. There
/// is one place to wait, so none of these counts among the calls that wait for the host.
struct Next<R> {
    now: RefCell<News>,
    waits: RefCell<Option<R>>,
}

impl<R: Reply> Next<R> {
    fn new(now: News) -> Next<R> {
        Next {
            now: RefCell::new(now),
            waits: RefCell::default(),
        }
    }

    /// `to` is told once it isn't the one with the number `known`.
    fn follow(&self, known: u64, to: &R) {
        // A document that was replaced may still wait.
        self.end();
        let (number, text) = self.now.borrow().clone();
        if number == known {
            self.waits.replace(Some(to.clone()));
        } else {
            to.give(&format!("={text}"));
        }
    }

    fn is(&self, now: News) {
        let text = Arc::clone(&now.1);
        self.now.replace(now);
        if let Some(waits) = self.waits.take() {
            waits.give(&format!("={text}"));
        }
    }

    fn end(&self) {
        if let Some(waits) = self.waits.take() {
            end(&waits, &Ok(None));
        }
    }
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
    theme: Next<R>,
    news: Next<R>,
    selection: Next<R>,
}

fn end(to: &impl Reply, answer: &Answer) {
    to.give(&reply(answer));
}

impl<R: Reply> Calls<R> {
    /// `news` is what the page's panel loaded, and `selection` what is selected, with 0 for nothing.
    pub fn new(saves: Saves, theme: News, news: News, selection: News) -> Calls<R> {
        Calls {
            saves,
            kept: RefCell::default(),
            started: Instant::now(),
            rate: RefCell::default(),
            calls: Cell::new(0),
            waiting: RefCell::default(),
            theme: Next::new(theme),
            news: Next::new(news),
            selection: Next::new(selection),
        }
    }

    /// Takes a call. `sent` gives its text, or None when it is none or doesn't come from the page's
    /// own document. Gives what is asked when that is for the host. Every other call is answered
    /// here.
    pub fn asked<F: FnOnce() -> String>(
        &self,
        sent: impl FnOnce() -> Option<Sent<F>>,
        to: &R,
    ) -> Option<Asked> {
        self.asked_in(self.started.elapsed().as_secs(), sent, to)
    }

    fn asked_in<F: FnOnce() -> String>(
        &self,
        second: u64,
        sent: impl FnOnce() -> Option<Sent<F>>,
        to: &R,
    ) -> Option<Asked> {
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
                self.theme.follow(known, to);
                None
            }
            Some(Said::News(known)) => {
                self.news.follow(known, to);
                None
            }
            Some(Said::Selection(known)) => {
                self.selection.follow(known, to);
                None
            }
            Some(Said::Select(pick)) => {
                let call = self.wait(to)?;
                Some(Asked::Act(Act::Select { call, pick }))
            }
            Some(Said::Ask(about)) => {
                let call = self.wait(to)?;
                Some(Asked::Act(Act::Ask { call, about }))
            }
            Some(Said::Refresh) => {
                end(to, &Ok(None));
                Some(Asked::Act(Act::Refresh))
            }
            Some(Said::Data(ask)) => self.data(ask, to),
        }
    }

    fn data(&self, ask: Ask, to: &R) -> Option<Asked> {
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
        Some(Asked::Data(self.wait(to)?, ask))
    }

    /// Has a call wait for its answer, unless too many do.
    fn wait(&self, to: &R) -> Option<u64> {
        if self.waiting.borrow().len() >= WAITING_MAX {
            end(to, &Err(Refusal::too_many()));
            return None;
        }
        let call = self.calls.get() + 1;
        self.calls.set(call);
        self.waiting.borrow_mut().insert(call, to.clone());
        Some(call)
    }

    /// Ends the page's call with this number.
    pub fn answer(&self, call: u64, answer: &Answer) {
        let to = self.waiting.borrow_mut().remove(&call);
        if let Some(to) = to {
            end(&to, answer);
        }
    }

    /// Combine looks another way.
    pub fn theme(&self, theme: News) {
        self.theme.is(theme);
    }

    /// The page's panel loaded something, or there is something else to say of what it loaded.
    pub fn news(&self, news: News) {
        self.news.is(news);
    }

    /// Something else is selected.
    pub fn selection(&self, now: News) {
        self.selection.is(now);
    }

    /// Ends every call, since the page goes.
    pub fn end(&self) {
        let waiting = self.waiting.take();
        for to in waiting.values() {
            end(to, &Err(Refusal::ended()));
        }
        self.theme.end();
        self.news.end();
        self.selection.end();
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
        let none = || (0, "".into());
        Calls::new(saves, (1, "one".into()), none(), none())
    }

    /// Asks in a second of its own, so that no call is one too many.
    fn ask(calls: &Calls<Heard>, text: &str) -> (Option<Asked>, Heard) {
        thread_local! {
            static SECOND: Cell<u64> = const { Cell::new(0) };
        }
        SECOND.set(SECOND.get() + 1);
        ask_in(calls, SECOND.get(), text)
    }

    fn ask_in(calls: &Calls<Heard>, second: u64, text: &str) -> (Option<Asked>, Heard) {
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
        let (Some(Asked::Data(load, Ask::Load)), Some(Asked::Data(save, Ask::Save(json)))) =
            (load, save)
        else {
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
        let Some(Asked::Data(first, _)) = waiting[0].0 else {
            panic!("not for the host");
        };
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
        calls.theme((2, "two".into()));
        assert_eq!(second.text().as_deref(), Some("=two"));
        calls.theme((3, "three".into()));
        assert_eq!((first.text(), second.text()), (None, None));
        let (_, third) = ask(&calls, "t2");
        assert_eq!(third.text().as_deref(), Some("=three"));
    }

    #[test]
    fn newer_data_has_a_waiting_place_of_its_own() {
        let calls = calls(Saves::Host);
        let (_, theme) = ask(&calls, "t1");
        let (_, news) = ask(&calls, "d0");
        // Neither counts among the calls that wait for the host.
        let loads: Vec<_> = (0..WAITING_MAX).map(|_| ask(&calls, "l")).collect();
        assert!(loads.iter().all(|(call, _)| call.is_some()));
        assert_eq!((theme.text(), news.text()), (None, None));
        calls.news((4, "four".into()));
        assert_eq!(news.text().as_deref(), Some("=four"));
        // What came while it drew that is given at once, and only the newest of it.
        calls.news((5, "five".into()));
        calls.news((6, "six".into()));
        let (_, news) = ask(&calls, "d4");
        assert_eq!(news.text().as_deref(), Some("=six"));
        // A document that starts in the same view has none yet.
        let (_, before) = ask(&calls, "d6");
        let (_, news) = ask(&calls, "d0");
        assert_eq!(before.text().as_deref(), Some("-"));
        assert_eq!(news.text().as_deref(), Some("=six"));
        assert_eq!(theme.text(), None);
        let (asked, refresh) = ask(&calls, "r");
        assert_eq!(asked, Some(Asked::Act(Act::Refresh)));
        assert_eq!(refresh.text().as_deref(), Some("-"));
    }

    #[test]
    fn a_selection_waits_among_the_calls_and_the_news_of_it_apart() {
        let calls = calls(Saves::Host);
        let (_, news) = ask(&calls, "d0");
        let (_, selection) = ask(&calls, "k0");
        let pick = r#"p{"key":"file","value":"a"}"#;
        let picks: Vec<_> = (0..WAITING_MAX).map(|_| ask(&calls, pick)).collect();
        let Some(Asked::Act(Act::Select { call, .. })) = &picks[0].0 else {
            panic!("no selection: {:?}", picks[0].0);
        };
        let (more, heard) = ask(&calls, pick);
        assert!(more.is_none() && refused(&heard, "too_many"));
        calls.selection((1, "one".into()));
        assert_eq!(selection.text().as_deref(), Some("=one"));
        assert_eq!(news.text(), None);
        calls.answer(*call, &Ok(None));
        assert_eq!(picks[0].1.text().as_deref(), Some("-"));
        let (_, selection) = ask(&calls, "k1");
        calls.end();
        assert_eq!(selection.text().as_deref(), Some("-"));
        assert!(refused(&picks[1].1, "ended"));
    }
}

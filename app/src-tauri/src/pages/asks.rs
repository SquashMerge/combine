//! What pages load and save on one host, in the order it is sent. The host takes a few of these
//! from a connection at a time, so a page waits for its turn here instead of being refused there.
//!
//! A text to save goes in parts, each once the last one arrived: a key typed in a terminal goes the
//! same way, and waits behind one part and not behind a whole text. One text goes at a time. Of
//! what a page wants saved while its turn hasn't come only the last is sent.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

use combine_protocol::{RequestId, PAGE_ASKS_MAX, PAGE_SAVE_PART};

use super::address::{PageRef, Record};
use super::engine::ViewId;
use super::sdk::Ask;

/// The bytes a page saves in a second, on average. A script that saves in a loop would keep the
/// host's disk busy otherwise.
const SAVED_PER_SECOND: u64 = 1_000_000;

/// The call of a page's script that waits for an answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caller {
    pub view: ViewId,
    pub call: u64,
}

/// Something a page wants of its host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Want {
    pub page: PageRef,
    pub record: Record,
    pub ask: Ask,
    /// Who gets the answer: more than one when a later save took the place of an earlier one.
    pub callers: Vec<Caller>,
}

impl Want {
    fn is_save(&self) -> bool {
        matches!(self.ask, Ask::Save(_))
    }
}

/// What the host has and hasn't answered.
struct Asked {
    callers: Vec<Caller>,
    saving: bool,
}

/// The text that is on its way.
struct Going {
    request: RequestId,
    page: PageRef,
    record: Record,
    text: Vec<u8>,
    sent: usize,
    /// A part was sent and hasn't arrived.
    under_way: bool,
}

#[derive(Default)]
pub struct HostAsks {
    waiting: VecDeque<Want>,
    asked: BTreeMap<u64, Asked>,
    going: Option<Going>,
    /// When a page that saved much may save again.
    rests: BTreeMap<PageRef, Instant>,
}

impl HostAsks {
    pub fn want(&mut self, want: Want) {
        let last = self
            .waiting
            .iter_mut()
            .rfind(|other| other.page == want.page);
        // Not past a load, which would find what was saved after it.
        if let Some(last) =
            last.filter(|last| last.is_save() && want.is_save() && last.record == want.record)
        {
            last.ask = want.ask;
            last.callers.extend(want.callers);
        } else {
            self.waiting.push_back(want);
        }
    }

    /// The next thing to send, which is then to be told of with [`HostAsks::sent`].
    pub fn next(&mut self, now: Instant) -> Option<Want> {
        self.rests.retain(|_, until| *until > now);
        if self.asked.len() >= PAGE_ASKS_MAX {
            return None;
        }
        let saves = self.asked.values().any(|asked| asked.saving);
        let mut before: Vec<&PageRef> = Vec::new();
        // The host does what a page asked in order, but knows of a save only once it is whole.
        before.extend(self.going.as_ref().map(|going| &going.page));
        let mut found = None;
        for (at, want) in self.waiting.iter().enumerate() {
            let waits = want.is_save() && (saves || self.rests.contains_key(&want.page));
            if !waits && !before.contains(&&want.page) {
                found = Some(at);
                break;
            }
            before.push(&want.page);
        }
        self.waiting.remove(found?)
    }

    /// The host was asked `want` as `request`. A save's parts follow.
    pub fn sent(&mut self, want: Want, request: RequestId, now: Instant) {
        let saving = want.is_save();
        if let Ask::Save(text) = want.ask {
            let text = text.into_bytes();
            let took = Duration::from_micros(text.len() as u64 * 1_000_000 / SAVED_PER_SECOND);
            self.rests.insert(want.page.clone(), now + took);
            self.going = Some(Going {
                request,
                page: want.page,
                record: want.record,
                text,
                sent: 0,
                under_way: false,
            });
        }
        let callers = want.callers;
        self.asked.insert(request.0, Asked { callers, saving });
    }

    /// The part to send now.
    pub fn part(&mut self) -> Option<(RequestId, Vec<u8>)> {
        let going = self.going.as_mut().filter(|going| !going.under_way)?;
        let end = going.text.len().min(going.sent + PAGE_SAVE_PART);
        let part = going.text[going.sent..end].to_vec();
        let request = going.request;
        (going.sent, going.under_way) = (end, true);
        if end == going.text.len() {
            // All of it is ahead of what comes next.
            self.going = None;
        }
        (!part.is_empty()).then_some((request, part))
    }

    /// The last part of `request` arrived.
    pub fn arrived(&mut self, request: RequestId) {
        if let Some(going) = self.going.as_mut().filter(|one| one.request == request) {
            going.under_way = false;
        }
    }

    /// The host answered `request`: who asked, if it was one of these.
    pub fn answered(&mut self, request: RequestId) -> Option<Vec<Caller>> {
        let asked = self.asked.remove(&request.0)?;
        // It may refuse a text before all of it came.
        if self
            .going
            .as_ref()
            .is_some_and(|one| one.request == request)
        {
            self.going = None;
        }
        Some(asked.callers)
    }

    /// Drops what pages that `ended` names still want, and the rest of a text of theirs: their views
    /// are gone, so nobody is told. What was sent counts until the host answers it, which it does
    /// for a text that isn't whole too, since the page may not save it. Says whether there was any.
    pub fn retire(&mut self, ended: impl Fn(&PageRef, &Record) -> bool) -> bool {
        let waited = self.waiting.len();
        self.waiting.retain(|want| !ended(&want.page, &want.record));
        let cut = self.going.take_if(|one| ended(&one.page, &one.record));
        cut.is_some() || self.waiting.len() < waited
    }

    /// When something that waits only for the time may go.
    pub fn due(&self) -> Option<Instant> {
        let rest = |want: &Want| self.rests.get(&want.page).filter(|_| want.is_save());
        self.waiting.iter().filter_map(rest).min().copied()
    }

    /// The connection ended: who still waits, and, if the host had a save of theirs, that it did.
    pub fn lost(&mut self) -> Vec<(Caller, Option<bool>)> {
        let HostAsks { waiting, asked, .. } = std::mem::take(self);
        let had = asked.into_values().flat_map(|asked| {
            let saving = asked.saving;
            let of = move |caller| (caller, Some(saving));
            asked.callers.into_iter().map(of)
        });
        let not = waiting.into_iter().flat_map(|want| want.callers);
        had.chain(not.map(|caller| (caller, None))).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::super::testing::page;
    use super::*;

    fn want(panel: &str, call: u64, ask: Ask) -> Want {
        Want {
            page: page(panel),
            record: Record {
                key: "key".to_owned(),
                edition: None,
            },
            ask,
            callers: vec![caller(call)],
        }
    }

    fn caller(call: u64) -> Caller {
        let view = ViewId(1);
        Caller { view, call }
    }

    fn save(text: &str) -> Ask {
        Ask::Save(text.to_owned())
    }

    /// Sends what can go now, and names it.
    fn go(asks: &mut HostAsks, now: Instant, request: u64) -> Option<Want> {
        let next = asks.next(now)?;
        asks.sent(next.clone(), RequestId(request), now);
        Some(next)
    }

    #[test]
    fn a_text_goes_in_parts_and_each_waits_for_the_last() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        let text = "x".repeat(2 * PAGE_SAVE_PART + 5);
        asks.want(want("p", 1, save(&text)));
        go(&mut asks, now, 7).unwrap();
        let mut sent = 0;
        for size in [PAGE_SAVE_PART, PAGE_SAVE_PART, 5] {
            let (request, part) = asks.part().unwrap();
            assert_eq!((request, part.len()), (RequestId(7), size));
            assert_eq!(asks.part(), None, "the last one hasn't arrived");
            asks.arrived(RequestId(6));
            assert_eq!(asks.part(), None);
            asks.arrived(RequestId(7));
            sent += size;
        }
        assert_eq!(sent, text.len());
        assert_eq!(asks.part(), None);
        assert_eq!(asks.answered(RequestId(7)), Some(vec![caller(1)]));
        assert_eq!(asks.answered(RequestId(7)), None);
        // One refused part way sends no more.
        asks.want(want("q", 2, save(&text)));
        go(&mut asks, now, 8).unwrap();
        asks.part().unwrap();
        asks.answered(RequestId(8)).unwrap();
        asks.arrived(RequestId(8));
        assert_eq!(asks.part(), None);
    }

    #[test]
    fn one_text_goes_at_a_time_and_the_last_of_a_pages_waiting_ones() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        asks.want(want("p", 1, save("1")));
        go(&mut asks, now, 1).unwrap();
        asks.want(want("q", 2, save("2")));
        asks.want(want("r", 3, save("3")));
        asks.want(want("q", 4, save("4")));
        assert_eq!(asks.next(now), None);
        asks.part().unwrap();
        asks.answered(RequestId(1)).unwrap();
        let next = go(&mut asks, now, 2).unwrap();
        assert_eq!((next.page, next.ask), (page("q"), save("4")));
        assert_eq!(next.callers, [caller(2), caller(4)], "each is answered");
        asks.part().unwrap();
        assert_eq!(asks.next(now), None);
        asks.answered(RequestId(2)).unwrap();
        assert_eq!(go(&mut asks, now, 3).unwrap().page, page("r"));
    }

    #[test]
    fn a_page_is_served_in_order_and_another_overtakes_it() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        let long = "x".repeat(PAGE_SAVE_PART + 1);
        asks.want(want("p", 1, save(&long)));
        asks.want(want("p", 2, Ask::Load));
        // This one doesn't take the first one's place: the load is to find that.
        asks.want(want("p", 3, save("3")));
        go(&mut asks, now, 1).unwrap();
        assert_eq!(asks.next(now), None, "the host doesn't have it all yet");
        asks.want(want("q", 4, Ask::Load));
        assert_eq!(go(&mut asks, now, 2).unwrap().page, page("q"));
        asks.part().unwrap();
        asks.arrived(RequestId(1));
        asks.part().unwrap();
        assert_eq!(go(&mut asks, now, 3).unwrap().ask, Ask::Load);
        assert_eq!(asks.next(now), None);
    }

    #[test]
    fn no_more_are_asked_than_the_host_takes() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        for n in 0..20 {
            asks.want(want(&format!("p{n}"), n, Ask::Load));
        }
        let sent = (0..20).filter(|n| go(&mut asks, now, *n).is_some()).count();
        assert_eq!(sent, PAGE_ASKS_MAX);
        for n in 0..12 {
            asks.answered(RequestId(n)).unwrap();
            go(&mut asks, now, 100 + n);
            if n + 1 == PAGE_ASKS_MAX as u64 {
                break;
            }
        }
        assert_eq!(asks.lost().len(), 12);
    }

    #[test]
    fn a_page_that_saves_much_waits_and_one_that_saves_little_hardly() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        for (page, size, wait) in [("big", 500_000, 500), ("small", 1_000, 1)] {
            asks.want(want(page, 1, save(&"x".repeat(size))));
            go(&mut asks, now, 1).unwrap();
            while asks.part().is_some() {
                asks.arrived(RequestId(1));
            }
            asks.answered(RequestId(1)).unwrap();
            assert_eq!(asks.due(), None);
            asks.want(want(page, 2, save("2")));
            assert_eq!(asks.next(now), None);
            let due = now + Duration::from_millis(wait);
            assert_eq!(asks.due(), Some(due));
            assert_eq!(go(&mut asks, due, 2).unwrap().page.panel, page);
            asks.part().unwrap();
            asks.answered(RequestId(2)).unwrap();
        }
    }

    #[test]
    fn what_a_page_that_ended_wants_goes_nowhere() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        let long = "x".repeat(PAGE_SAVE_PART + 1);
        asks.want(want("p", 1, save(&long)));
        go(&mut asks, now, 1).unwrap();
        asks.part().unwrap();
        asks.want(want("p", 2, Ask::Load));
        asks.want(want("q", 3, save("3")));
        let ended = |of: &PageRef, record: &Record| *of == page("p") && record.key == "key";
        assert!(asks.retire(ended));
        assert!(!asks.retire(ended), "nothing is left");
        asks.arrived(RequestId(1));
        assert_eq!(asks.part(), None, "the rest stays here");
        assert_eq!(
            asks.next(now),
            None,
            "the host still has the one that was cut"
        );
        assert_eq!(asks.answered(RequestId(1)), Some(vec![caller(1)]));
        assert_eq!(go(&mut asks, now, 2).unwrap().page, page("q"));
    }

    #[test]
    fn a_lost_connection_leaves_nobody_waiting() {
        let now = Instant::now();
        let mut asks = HostAsks::default();
        asks.want(want("p", 1, save("1")));
        go(&mut asks, now, 1).unwrap();
        asks.want(want("q", 2, Ask::Load));
        go(&mut asks, now, 2).unwrap();
        asks.want(want("q", 3, save("3")));
        let lost = asks.lost();
        let wanted = [
            (caller(1), Some(true)),
            (caller(2), Some(false)),
            (caller(3), None),
        ];
        assert_eq!(lost, wanted);
        assert!(asks.next(now).is_none() && asks.part().is_none());
    }
}

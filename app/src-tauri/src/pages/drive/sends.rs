//! The answers to agents' runs on their way to the hosts. What a page says and its picture are
//! long, and go the way of the keys typed in a terminal: so they go in parts, one at a time to a
//! host, each once the last one arrived. Nothing here waits: the drives' thread serves all hosts.

use std::collections::{BTreeMap, VecDeque};
use std::time::Instant;

use combine_protocol::{HostId, PageDriven, PageOutcome, PagePart, PageReport, PAGE_PART_MAX};

use super::DriveLink;

/// An answer to a run.
pub(super) struct Answer {
    pub run: u64,
    /// When the host has to have it, however much of it went.
    pub by: Instant,
    pub report: Box<PageReport>,
    pub jpeg: Vec<u8>,
}

struct Sending {
    run: u64,
    by: Instant,
    /// Without what is from the page, which is in the parts.
    report: Box<PageReport>,
    parts: Vec<u8>,
    sent: usize,
}

impl Sending {
    fn new(answer: Answer) -> Sending {
        let Answer {
            run,
            by,
            mut report,
            jpeg,
        } = answer;
        let mut parts = report.take_words();
        parts.extend(jpeg);
        Sending {
            run,
            by,
            report,
            parts,
            sent: 0,
        }
    }

    fn part(&mut self) -> Vec<u8> {
        let end = self.parts.len().min(self.sent + PAGE_PART_MAX);
        let part = self.parts[self.sent..end].to_vec();
        self.sent = end;
        part
    }

    /// The report that goes last. It says so when not all before it went.
    fn last(mut self) -> PageDriven {
        if self.sent < self.parts.len() {
            let words = usize::try_from(self.report.words).unwrap_or(usize::MAX);
            let missing = if self.sent < words {
                self.report.words = 0;
                "what the page says and its picture"
            } else {
                "its picture"
            };
            self.report.picture = None;
            let late =
                format!("the connection to the host is too slow: {missing} didn't get through");
            self.report.problem = Some(match self.report.problem.take() {
                Some(problem) => format!("{problem}. Also, {late}"),
                None => late,
            });
        }
        PageDriven {
            run: self.run,
            outcome: PageOutcome::Done {
                report: self.report,
            },
        }
    }
}

/// What goes to one host in one session.
struct Lane {
    session: u64,
    waiting: VecDeque<Sending>,
    /// The run a part of which was sent and hasn't arrived.
    under_way: Option<u64>,
}

#[derive(Default)]
pub(super) struct Sends {
    lanes: BTreeMap<HostId, Lane>,
    /// The last session of each host that ended.
    over: BTreeMap<HostId, u64>,
}

impl Sends {
    pub fn add(&mut self, host: HostId, session: u64, answer: Answer) {
        if self.over.get(&host).is_some_and(|over| *over >= session) {
            return;
        }
        let new = || Lane {
            session,
            waiting: VecDeque::new(),
            under_way: None,
        };
        let lane = self.lanes.entry(host).or_insert_with(new);
        if lane.session != session {
            *lane = new();
        }
        lane.waiting.push_back(Sending::new(answer));
    }

    /// The part of `run` that was under way arrived.
    pub fn arrived(&mut self, host: &HostId, session: u64, run: u64) {
        let lane = self.lanes.get_mut(host);
        if let Some(lane) = lane.filter(|lane| lane.session == session) {
            lane.under_way.take_if(|of| *of == run);
        }
    }

    /// Nobody waits for the run. A part of it that is under way still counts.
    pub fn drop_run(&mut self, host: &HostId, run: u64) {
        if let Some(lane) = self.lanes.get_mut(host) {
            lane.waiting.retain(|sending| sending.run != run);
        }
    }

    /// The connection ended, and what was to go through it.
    pub fn lost(&mut self, host: &HostId, session: u64) {
        let over = self.over.entry(host.clone()).or_default();
        *over = session.max(*over);
        if self
            .lanes
            .get(host)
            .is_some_and(|lane| lane.session <= session)
        {
            self.lanes.remove(host);
        }
    }

    /// When an answer goes with what has got through.
    pub fn due(&self) -> Option<Instant> {
        let waiting = self.lanes.values().flat_map(|lane| &lane.waiting);
        waiting.map(|sending| sending.by).min()
    }

    /// Sends what can go now.
    pub fn go(&mut self, now: Instant, link: &dyn DriveLink) {
        self.lanes.retain(|host, lane| {
            lane.go(now, host, link);
            lane.under_way.is_some() || !lane.waiting.is_empty()
        });
    }
}

impl Lane {
    fn go(&mut self, now: Instant, host: &HostId, link: &dyn DriveLink) {
        let mut at = 0;
        while let Some(sending) = self.waiting.get_mut(at) {
            if self.under_way.is_none() && sending.by > now && sending.sent < sending.parts.len() {
                let (run, bytes) = (sending.run, sending.part());
                if !link.part(host, self.session, PagePart { run, bytes }) {
                    // The connection is gone, and its end is told soon.
                    self.waiting.clear();
                    return;
                }
                self.under_way = Some(run);
            }
            // Behind its last part the report can go at once.
            if sending.by <= now || sending.sent == sending.parts.len() {
                if let Some(sending) = self.waiting.remove(at) {
                    link.driven(host, self.session, sending.last());
                }
            } else {
                at += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::time::Duration;

    use combine_protocol::{PageLine, PagePicture, PAGE_WORDS_MAX};

    use super::*;

    #[derive(Default)]
    struct Link {
        parts: RefCell<Vec<PagePart>>,
        driven: RefCell<Vec<(u64, PageReport)>>,
        gone: bool,
    }

    impl DriveLink for Link {
        fn part(&self, _: &HostId, _: u64, part: PagePart) -> bool {
            self.parts.borrow_mut().push(part);
            !self.gone
        }

        fn driven(&self, _: &HostId, _: u64, driven: PageDriven) {
            let PageOutcome::Done { report } = driven.outcome else {
                panic!("refused");
            };
            self.driven.borrow_mut().push((driven.run, *report));
        }

        fn opens_ports(&self, _: &HostId) -> bool {
            false
        }
    }

    impl Link {
        /// The one part sent since the last call, or none.
        fn part_of(&self) -> Option<(u64, Vec<u8>)> {
            let mut parts = self.parts.take();
            assert!(parts.len() <= 1, "one at a time");
            parts.pop().map(|part| (part.run, part.bytes))
        }
    }

    fn host(name: &str) -> HostId {
        HostId(name.to_owned())
    }

    fn answer(run: u64, by: Instant, lines: usize, jpeg: usize) -> Answer {
        let line = PageLine {
            level: "log".to_owned(),
            text: "x".repeat(1_000),
            source: None,
            line: None,
        };
        let report = PageReport {
            loaded: true,
            steps_done: Some(2),
            title: Some("t".to_owned()),
            console: vec![line; lines],
            picture: (jpeg > 0).then_some(PagePicture {
                width: 1,
                height: 1,
                bytes: jpeg as u64,
            }),
            ..PageReport::default()
        };
        Answer {
            run,
            by,
            report: Box::new(report),
            jpeg: vec![7; jpeg],
        }
    }

    #[test]
    fn a_part_goes_once_the_last_arrived_whatever_run_and_whatever_time_it_takes() {
        let now = Instant::now();
        let later = now + Duration::from_secs(60);
        let (link, mut sends) = (Link::default(), Sends::default());
        let before = [
            answer(1, later, 30, 20_000).report,
            answer(2, later, 0, 5).report,
        ];
        sends.add(host("a"), 1, answer(1, later, 30, 20_000));
        sends.add(host("a"), 1, answer(2, later, 0, 5));
        // Another host's goes at the same time.
        sends.add(host("b"), 1, answer(3, later, 0, 0));
        let mut came: BTreeMap<u64, Vec<u8>> = BTreeMap::new();
        sends.go(now, &link);
        let mut parts = link.parts.take();
        assert_eq!(parts.len(), 2, "one to each host");
        let other = parts.pop().unwrap();
        assert_eq!(other.run, 3);
        link.parts.borrow_mut().extend(parts);
        assert_eq!(link.driven.take().len(), 1);
        while let Some((run, bytes)) = link.part_of() {
            assert!(bytes.len() <= PAGE_PART_MAX);
            came.entry(run).or_default().extend(bytes);
            sends.go(later - Duration::from_secs(1), &link);
            // Neither another run's, nor another session's, nor another host's word counts.
            sends.arrived(&host("a"), 1, run + 7);
            sends.arrived(&host("a"), 2, run);
            sends.arrived(&host("b"), 1, run);
            sends.go(now, &link);
            assert_eq!(link.part_of(), None);
            sends.arrived(&host("a"), 1, run);
            sends.go(now, &link);
        }
        sends.arrived(&host("b"), 1, 3);
        sends.go(now, &link);
        let driven = link.driven.take();
        assert_eq!(
            driven.iter().map(|(run, _)| *run).collect::<Vec<_>>(),
            [1, 2]
        );
        for ((run, mut report), before) in driven.into_iter().zip(before) {
            let came = &came[&run];
            assert!(report.console.is_empty() && report.title.is_none());
            let words = usize::try_from(report.words).unwrap();
            assert_eq!(came[words..].len() as u64, report.picture.unwrap().bytes);
            assert!(report.put_words(&came[..words]));
            assert_eq!(report, *before);
        }
        assert!(sends.lanes.is_empty() && sends.due().is_none());
    }

    #[test]
    fn what_is_late_goes_with_what_got_through() {
        let now = Instant::now();
        let by = now + Duration::from_secs(5);
        // The words are two parts, or part of one.
        for (lines, missing) in [
            (20, "what the page says and its picture"),
            (1, "its picture"),
        ] {
            let (link, mut sends) = (Link::default(), Sends::default());
            sends.add(host("a"), 1, answer(1, by, lines, 40_000));
            sends.add(host("a"), 1, answer(2, by + Duration::from_secs(9), 1, 0));
            sends.go(now, &link);
            assert!(link.part_of().is_some());
            assert_eq!(sends.due(), Some(by));
            sends.go(by, &link);
            let (run, report) = link.driven.borrow()[0].clone();
            assert_eq!((run, report.steps_done, report.picture), (1, Some(2), None));
            assert_eq!(report.words > 0, lines == 1);
            let problem = report.problem.unwrap();
            assert!(
                problem.contains(&format!(": {missing} didn't")),
                "{problem}"
            );
            // The part that is under way is still ahead of what is typed.
            assert_eq!(link.part_of(), None);
            sends.arrived(&host("a"), 1, 1);
            sends.go(by, &link);
            assert_eq!(link.part_of().unwrap().0, 2);
        }
    }

    #[test]
    fn a_run_nobody_waits_for_and_a_lost_connection_send_no_more() {
        let now = Instant::now();
        let by = now + Duration::from_secs(5);
        let (link, mut sends) = (Link::default(), Sends::default());
        sends.add(host("a"), 1, answer(1, by, 1, 40_000));
        sends.add(host("a"), 1, answer(2, by, 1, 0));
        sends.go(now, &link);
        assert_eq!(link.part_of().unwrap().0, 1);
        sends.drop_run(&host("a"), 1);
        sends.go(now, &link);
        assert_eq!(link.part_of(), None);
        sends.arrived(&host("a"), 1, 1);
        sends.go(now, &link);
        assert_eq!(link.part_of().unwrap().0, 2);

        sends.add(host("a"), 1, answer(3, by, 1, 0));
        sends.lost(&host("a"), 1);
        // One that was done just then.
        sends.add(host("a"), 1, answer(4, by, 1, 0));
        sends.go(by, &link);
        assert_eq!(link.part_of(), None);
        sends.add(host("a"), 2, answer(1, by, 1, 0));
        // The end of the session before is told late.
        sends.lost(&host("a"), 1);
        sends.go(now, &link);
        assert_eq!(link.part_of().unwrap().0, 1);
        assert_eq!(link.driven.take().len(), 2);

        let gone = Link {
            gone: true,
            ..Link::default()
        };
        let mut sends = Sends::default();
        sends.add(host("a"), 1, answer(1, by, 1, 40_000));
        sends.go(now, &gone);
        assert!(sends.lanes.is_empty() && gone.driven.take().is_empty());
    }

    #[test]
    fn a_page_that_says_too_much_is_cut_to_the_limit() {
        let now = Instant::now();
        let mut long = answer(1, now, 0, 0);
        let line = PageLine {
            level: "log".to_owned(),
            text: "\u{1}".repeat(1_000),
            source: None,
            line: None,
        };
        long.report.console = vec![line; 100];
        let sending = Sending::new(long);
        assert!(sending.parts.len() <= PAGE_WORDS_MAX && sending.parts.len() > PAGE_WORDS_MAX / 4);
        assert_eq!(sending.report.words, sending.parts.len() as u64);
    }
}

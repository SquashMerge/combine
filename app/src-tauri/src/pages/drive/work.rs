//! One run of an agent's steps, in its test copy or in the page the user has open: takes the page,
//! does the steps, and says what came of them. On a thread of its own, since it waits.

use std::cell::Cell;
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    HostId, PageControl, PageEnd, PageOutcome, PageRefusal, PageReport, PageStep, PageView,
    PAGE_ADDRESS_MAX_BYTES, PAGE_CONTROLS_MAX, PAGE_TEXT_MAX_BYTES,
};
use serde_json::json;

use super::super::address::PageRef;
use super::super::console::cut;
use super::super::engine::Picture;
use super::super::hold::{Hold, HoldEnd};
use super::super::needs::{Approved, NoUse, PagesHandle, Used};
use super::super::steps::{CommandKeys, Held, Signs, Trouble, BY_PAGE};
use super::watch::Glance;
use super::{wire_console, wire_picture, Drives, Later, Times};

const LOOK: Duration = Duration::from_millis(20);
/// Between two tries to use a page that is loading.
const LOAD_LOOK: Duration = Duration::from_millis(100);
/// The most bytes of a control's name, value or kind.
const CONTROL_MAX_BYTES: usize = 512;

pub(super) enum Does {
    /// Only what is in sight, and with the text.
    Read {
        visible: bool,
        text: bool,
    },
    Act(Vec<PageStep>),
}

/// What a run needs, and nothing of what the drives decide.
pub(super) struct Work {
    pub session: u64,
    pub run: u64,
    /// When it was asked for.
    pub began: Instant,
    pub page: PageRef,
    pub approved: Approved,
    pub pages: PagesHandle,
    pub hold: Arc<Hold>,
    pub does: Does,
    /// The agent's name, when it uses the page the user has open, whose tile then says so.
    pub shown_for: Option<(String, Duration)>,
    pub times: Times,
    /// Who may look on at a test copy, and the word that it changed.
    pub glance: Option<(Arc<Glance>, Drives)>,
}

/// How a run went.
pub(super) struct Worked {
    pub host: HostId,
    pub session: u64,
    pub run: u64,
    pub by: Instant,
    /// None when nobody waits for it.
    pub outcome: Option<PageOutcome>,
    pub jpeg: Vec<u8>,
    pub ended: Option<HoldEnd>,
}

fn refusal(why: HoldEnd) -> Option<PageRefusal> {
    match why {
        HoldEnd::GivenUp => None,
        HoldEnd::NotApproved => Some(PageRefusal::NotApproved),
        HoldEnd::UserTookOver | HoldEnd::Stopped => Some(PageRefusal::UserTookOver),
        HoldEnd::NotShown => Some(PageRefusal::NotShown),
        HoldEnd::PageGone => Some(PageRefusal::Ended),
    }
}

impl Work {
    pub fn start(self, drives: Drives) {
        let (host, session, run) = (self.page.host.clone(), self.session, self.run);
        let by = self.began + self.times.all;
        let failed = drives.clone();
        let work = move || {
            let (outcome, jpeg) = self.work();
            self.pages.unuse(self.page.clone(), Arc::clone(&self.hold));
            drives.later(Later::Worked(Worked {
                host: self.page.host.clone(),
                session,
                run,
                by,
                outcome,
                jpeg,
                ended: self.hold.ended(),
            }));
        };
        let started = thread::Builder::new()
            .name("an agent's steps".to_owned())
            .spawn(work);
        if let Err(error) = started {
            eprintln!("an agent's steps can't be done: {error}");
            failed.later(Later::Worked(Worked {
                host,
                session,
                run,
                by,
                outcome: Some(PageOutcome::Refused {
                    why: PageRefusal::Busy,
                }),
                jpeg: Vec::new(),
                ended: None,
            }));
        }
    }

    fn work(&self) -> (Option<PageOutcome>, Vec<u8>) {
        let refused = |why| (Some(PageOutcome::Refused { why }), Vec::new());
        let used = match self.used() {
            Ok(used) => used,
            Err(Ok(why)) => return refused(why),
            Err(Err(ended)) => {
                let why = refusal(ended);
                return (why.map(|why| PageOutcome::Refused { why }), Vec::new());
            }
        };
        let held = Held {
            pages: self.pages.clone(),
            page: self.page.clone(),
            view: used.view,
            hold: Arc::clone(&self.hold),
            until: self.began + self.times.steps,
            in_vain: Cell::default(),
            commands: CommandKeys::default(),
            signs: self.glance.clone().map(|(glance, drives)| {
                let signs: Signs = Box::new(move |sign| {
                    glance.hears(sign);
                    drives.later(Later::Look);
                });
                signs
            }),
        };
        let mut report = PageReport {
            version: used.version.clone(),
            loaded: used.loaded,
            ..PageReport::default()
        };
        let mut noted = Vec::new();
        let trouble = self.does(&held, &mut report, &mut noted);
        match trouble {
            Err(Trouble::Step(why)) => report.problem = Some(cut(why, 500)),
            Err(Trouble::Ended(_)) | Ok(()) => {}
        }
        let mut jpeg = Vec::new();
        if self.hold.wait(self.times.settle).is_ok() {
            match self.picture(&used) {
                Some(picture) => {
                    report.picture = Some(wire_picture(&picture));
                    jpeg = picture.jpeg;
                }
                None if self.hold.ended().is_none() => {
                    let why = "no picture could be taken of it".to_owned();
                    report.problem.get_or_insert(why);
                }
                None => {}
            }
        }
        if let Some(notes) = notes(&noted) {
            report.problem = Some(match report.problem.take() {
                Some(problem) => format!("{problem}. Also, {notes}"),
                None => notes,
            });
        }
        if self.shown_for.is_some() {
            // Whatever ended it, the page is the user's again.
            held.release();
        }
        let lines = self.pages.lines(self.page.clone(), used.view, used.said);
        if let Some(said) = lines {
            report.title = said.title;
            report.address = said
                .address
                .map(|address| cut(address, PAGE_ADDRESS_MAX_BYTES));
            (report.console, report.console_more) = wire_console(&said.lines, said.left_out);
        }
        let Some(ended) = self.hold.ended() else {
            let report = Box::new(report);
            return (Some(PageOutcome::Done { report }), jpeg);
        };
        report.ended = match ended {
            HoldEnd::UserTookOver => Some(PageEnd::UserTookOver),
            HoldEnd::Stopped => Some(PageEnd::Stopped),
            HoldEnd::NotShown => Some(PageEnd::NotShown),
            HoldEnd::PageGone => Some(PageEnd::PageGone),
            HoldEnd::NotApproved | HoldEnd::GivenUp => None,
        };
        // The page is the user's now: what it looks like and says is no answer to steps that ended
        // before. A copy may still say why it went.
        (report.picture, jpeg) = (None, Vec::new());
        if self.shown_for.is_some() {
            (report.title, report.address) = (None, None);
            (report.console, report.console_more) = (Vec::new(), 0);
        }
        if report.ended.is_none() || matches!(self.does, Does::Read { .. }) {
            let why = refusal(ended);
            return (why.map(|why| PageOutcome::Refused { why }), Vec::new());
        }
        let report = Box::new(report);
        (Some(PageOutcome::Done { report }), jpeg)
    }

    /// Takes the page, once it is loaded. The inner error is the hold's end.
    fn used(&self) -> Result<Used, Result<PageRefusal, HoldEnd>> {
        let until = self.began + self.times.shown;
        loop {
            match self.use_page()? {
                Some(used) => return Ok(used),
                None if Instant::now() >= until => return Err(Ok(PageRefusal::NotShown)),
                None => self.hold.wait(LOAD_LOOK).map_err(Err)?,
            }
        }
    }

    /// Takes the page. None while it is loading.
    fn use_page(&self) -> Result<Option<Used>, Result<PageRefusal, HoldEnd>> {
        let answered = self.pages.use_page(
            self.page.clone(),
            self.approved.clone(),
            Arc::clone(&self.hold),
            self.shown_for.clone(),
        );
        loop {
            match answered.recv_timeout(LOOK) {
                Ok(Ok(used)) => return Ok(Some(used)),
                Ok(Err(NoUse::Loading)) => return Ok(None),
                Ok(Err(NoUse::NotShown)) => return Err(Ok(PageRefusal::NotShown)),
                Ok(Err(NoUse::Busy)) => return Err(Ok(PageRefusal::Busy)),
                Ok(Err(NoUse::UserTookOver)) => return Err(Ok(PageRefusal::UserTookOver)),
                Ok(Err(NoUse::NotApproved)) => return Err(Ok(PageRefusal::NotApproved)),
                Err(RecvTimeoutError::Disconnected) => return Err(Ok(PageRefusal::Ended)),
                Err(RecvTimeoutError::Timeout) => {}
            }
            if let Some(why) = self.hold.ended() {
                return Err(Err(why));
            }
        }
    }

    /// `noted` gets the steps that are done but by the page's own doing.
    fn does(
        &self,
        held: &Held,
        report: &mut PageReport,
        noted: &mut Vec<u32>,
    ) -> Result<(), Trouble> {
        let steps = match &self.does {
            Does::Read { visible, text } => {
                let view = held.ask("read", json!({ "visible": visible, "text": text }))?;
                let view = serde_json::from_value::<PageView>(view)
                    .map_err(|_| Trouble::Step("the page couldn't be read".to_owned()))?;
                report.view = Some(fit(view));
                return Ok(());
            }
            Does::Act(steps) => steps,
        };
        let mut waited = Duration::ZERO;
        report.steps_done = Some(0);
        let of = u32::try_from(steps.len()).unwrap_or(u32::MAX);
        for (step, done) in steps.iter().zip(1..) {
            if let Some((glance, drives)) = &self.glance {
                glance.begins(step, done, of);
                drives.later(Later::Look);
            }
            let by_page = held
                .act(step, &mut waited)
                .map_err(|trouble| match trouble {
                    Trouble::Step(why) => Trouble::Step(format!("step {done}: {why}")),
                    ended @ Trouble::Ended(_) => ended,
                })?;
            if by_page {
                noted.push(done);
            }
            report.steps_done = Some(done);
        }
        Ok(())
    }

    fn picture(&self, used: &Used) -> Option<Picture> {
        let (tell, taken) = mpsc::channel();
        let told = Box::new(move |picture| {
            let _ = tell.send(picture);
        });
        self.pages.picture_of(used.view, told);
        let until = Instant::now() + self.times.picture;
        while Instant::now() < until && self.hold.ended().is_none() {
            match taken.recv_timeout(LOOK) {
                Ok(picture) => return picture,
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
        None
    }
}

/// What the agent hears of texts that the page dealt with itself, by the numbers of their steps.
fn notes(steps: &[u32]) -> Option<String> {
    let which = match steps {
        [] => return None,
        [one] => format!("step {one}"),
        all => {
            let all: Vec<_> = all.iter().map(u32::to_string).collect();
            format!("steps {}", all.join(", "))
        }
    };
    Some(format!("{which}: {BY_PAGE}"))
}

/// Holds what our script in the page said to its limits, which the page may have got round.
fn fit(mut view: PageView) -> PageView {
    let whole = view.text.len();
    view.text = cut(view.text, PAGE_TEXT_MAX_BYTES);
    if view.text.len() < whole {
        view.text_more = view.text_more.max((whole - view.text.len()) as u64);
    }
    let over = view.controls.len().saturating_sub(PAGE_CONTROLS_MAX);
    view.controls.truncate(PAGE_CONTROLS_MAX);
    view.controls_more = view.controls_more.saturating_add(over as u64);
    for PageControl {
        kind, name, value, ..
    } in &mut view.controls
    {
        for text in [Some(kind), Some(name), value.as_mut()]
            .into_iter()
            .flatten()
        {
            *text = cut(std::mem::take(text), CONTROL_MAX_BYTES);
        }
    }
    view
}

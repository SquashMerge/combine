//! What an agent's steps ask of the pages, whichever service has them: to hold one, to run a script
//! of ours or make an event in it, and what it said meanwhile.

use std::collections::BTreeMap;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{AppUrl, PageHosts};

use super::address::{PageRef, Record};
use super::console::{Console, ConsoleLine};
use super::engine::{Engine, Input, PictureTaken, Script, ScriptAnswer, ViewId};
use super::hold::Hold;
use super::results::Loaned;

/// The longest a run waits to hear what its page said.
pub(super) const LINES_WAIT: Duration = Duration::from_secs(5);

/// How long a copy waits for what its page has: for a panel just made, its loader's first run too.
pub(super) const LEND_WITHIN: Duration =
    Duration::from_millis(if cfg!(test) { 400 } else { 12_000 });

/// What the host said that an agent may use, when it asked for the run. The page's view must be
/// that by then: what the host says of a page and what an agent asks come on ways of their own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Approved {
    /// A panel's page, by its record and the sites it may reach.
    Page {
        record: Record,
        hosts: PageHosts,
    },
    App(AppUrl),
}

/// An agent's wish to use a page.
pub(super) struct Use {
    pub page: PageRef,
    pub approved: Approved,
    pub hold: Arc<Hold>,
    /// For a page the user has open: the agent's name, since its tile must be in sight and says so,
    /// and how long the page is left alone after the user was in it.
    pub shown_for: Option<(String, Duration)>,
    pub answer: Sender<Result<Used, NoUse>>,
}

/// A page an agent may use now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Used {
    pub view: ViewId,
    pub version: String,
    /// Whether it has finished loading.
    pub loaded: bool,
    /// How many lines it had written to its console.
    pub said: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NoUse {
    /// It isn't open, or not in sight.
    NotShown,
    /// It is loading, or about to: it can be asked for again in a moment.
    Loading,
    /// Another agent uses it.
    Busy,
    /// The user clicked or typed in it a moment ago.
    UserTookOver,
    /// What is there now may do more than the host allows, or is another page.
    NotApproved,
}

/// What a page said since an agent began to use it.
#[derive(Debug, Default)]
pub struct Lines {
    pub title: Option<String>,
    /// Where in its app it is.
    pub address: Option<String>,
    pub lines: Vec<ConsoleLine>,
    /// How many went before these.
    pub left_out: u64,
}

impl Lines {
    /// What came after the first `said` lines of a console.
    pub(super) fn since(said: u64, console: &Console, title: Option<String>) -> Lines {
        let before = console.left_out();
        let skip = usize::try_from(said.saturating_sub(before)).unwrap_or(usize::MAX);
        Lines {
            address: None,
            title,
            lines: console.lines().skip(skip).cloned().collect(),
            left_out: before.saturating_sub(said),
        }
    }
}

/// What a plugin's page has where the user has it, for an agent's copy of it.
#[derive(Debug, Default)]
pub struct Loan {
    pub selects: Vec<String>,
    pub follows: Vec<String>,
    pub data: Loaned,
    /// What is selected for the keys it follows, as JSON.
    pub selected: Option<BTreeMap<String, String>>,
}

/// Takes a loan, once it is there.
pub(super) type LoanTaken = Box<dyn FnOnce(Loan) + Send>;

/// What an agent's steps ask of a service of pages.
pub(super) enum Need {
    Use(Use),
    /// What the page of this record has, open or not. Answered within [`LEND_WITHIN`].
    Lend(PageRef, Record, LoanTaken),
    /// The agent is done with the page.
    Unuse(PageRef, Arc<Hold>),
    /// What the view said since it had said so many lines.
    Lines(PageRef, ViewId, u64, Sender<Lines>),
    /// To another path of an app. Dropped unanswered when the page is gone.
    Go(PageRef, ViewId, String, Sender<Result<(), String>>),
    Script(ViewId, Script, Option<Arc<Hold>>, ScriptAnswer),
    Input(ViewId, Input, Arc<Hold>, Box<dyn FnOnce(bool) + Send>),
    Picture(ViewId, PictureTaken),
}

/// Asks the engine what only it can do. The rest is the service's own, and is given back.
pub(super) fn ask_engine<E: Engine + ?Sized>(engine: &E, need: Need) -> Option<Need> {
    match need {
        Need::Script(view, script, hold, answer) => engine.script(view, script, hold, answer),
        Need::Input(view, input, hold, made) => engine.input(view, input, hold, made),
        Need::Picture(view, taken) => engine.picture(view, taken),
        need => return Some(need),
    }
    None
}

/// The way for an agent's steps to the pages of a service. Its calls wait for nothing.
#[derive(Clone)]
pub struct PagesHandle(Arc<dyn Fn(Need) + Send + Sync>);

impl PagesHandle {
    /// Of no pages: nobody answers.
    #[doc(hidden)]
    pub fn nowhere() -> PagesHandle {
        PagesHandle::new(|_| {})
    }

    pub(super) fn new(ask: impl Fn(Need) + Send + Sync + 'static) -> PagesHandle {
        PagesHandle(Arc::new(ask))
    }

    /// Holds the page for an agent, until the hold ends or [`PagesHandle::unuse`].
    pub fn use_page(
        &self,
        page: PageRef,
        approved: Approved,
        hold: Arc<Hold>,
        shown_for: Option<(String, Duration)>,
    ) -> Receiver<Result<Used, NoUse>> {
        let (answer, answered) = mpsc::channel();
        (self.0)(Need::Use(Use {
            page,
            approved,
            hold,
            shown_for,
            answer,
        }));
        answered
    }

    /// Asks for what a plugin's page has, for a copy of it.
    pub(super) fn lend(&self, page: PageRef, record: Record, taken: LoanTaken) {
        (self.0)(Need::Lend(page, record, taken));
    }

    pub fn unuse(&self, page: PageRef, hold: Arc<Hold>) {
        (self.0)(Need::Unuse(page, hold));
    }

    /// Goes to another path of an app. Answered when the page is there, or can't be.
    pub fn go(&self, page: PageRef, view: ViewId, path: String) -> Receiver<Result<(), String>> {
        let (answer, answered) = mpsc::channel();
        (self.0)(Need::Go(page, view, path, answer));
        answered
    }

    /// Runs a script of ours in the page, unless `hold` has ended by then.
    pub fn script(
        &self,
        view: ViewId,
        script: Script,
        hold: Option<Arc<Hold>>,
        answer: ScriptAnswer,
    ) {
        (self.0)(Need::Script(view, script, hold, answer));
    }

    pub fn input(
        &self,
        view: ViewId,
        input: Input,
        hold: Arc<Hold>,
        made: Box<dyn FnOnce(bool) + Send>,
    ) {
        (self.0)(Need::Input(view, input, hold, made));
    }

    pub fn picture_of(&self, view: ViewId, taken: PictureTaken) {
        (self.0)(Need::Picture(view, taken));
    }

    /// What the view said after its first `said` lines. None when it is gone.
    pub fn lines(&self, page: PageRef, view: ViewId, said: u64) -> Option<Lines> {
        let (answer, answered) = mpsc::channel();
        (self.0)(Need::Lines(page, view, said, answer));
        answered.recv_timeout(LINES_WAIT).ok()
    }
}

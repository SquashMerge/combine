//! The runs of agents in web pages (SPEC.md, Web pages): which app is asked, which run an answer
//! belongs to, and what ends a run. Pure: the caller sends what is asked for, and tells of apps
//! and agents that leave.

use std::collections::BTreeMap;
use std::fmt;

use combine_protocol::{
    AppUrl, PageControl, PageHosts, PageLine, PageOutcome, PagePicture, PageRefusal, PageReport,
    PAGE_ADDRESS_MAX_BYTES, PAGE_CONTROLS_MAX, PAGE_CONTROL_MAX_BYTES, PAGE_LINES_MAX,
    PAGE_LINE_MAX_BYTES, PAGE_PICTURE_MAX, PAGE_TEXT_MAX_BYTES, PAGE_TITLE_MAX_BYTES,
    PAGE_WORDS_MAX,
};

use super::ConnectionId;
use crate::model::SpaceId;

/// The most runs one app has at a time.
pub const PAGE_RUNS_PER_APP: usize = 4;
/// The most bytes of the app's own words in a report.
const PROBLEM_MAX_BYTES: usize = 512;
/// The longest side a picture may say it has.
const PICTURE_SIDE_MAX: u32 = 8_192;

/// What a page did for an agent, within the limits of a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PageDone {
    pub report: PageReport,
    /// The version that may load now, when the page shows an earlier one.
    pub newer: Option<String>,
    /// A JPEG.
    pub picture: Option<Vec<u8>>,
}

/// The page a tool names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskedPage {
    Panel(String),
    /// An app URL of the space, by its name or its address.
    App {
        named: String,
        path: Option<String>,
    },
}

/// Why a page did nothing for an agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PageDriveError {
    UnknownPanel,
    /// The panel is no web page.
    NotAPage,
    /// The space has no such app URL, and the ones an agent may use.
    UnknownApp(String),
    /// The app URL waits for the user, or was removed or changed while it was used.
    AppNotApproved,
    /// Its newest version waits for the user, or was revoked. Also a run that a revoke, another
    /// page in its place or fewer sites ended, and any at a plugin's page whose panel isn't
    /// approved, or was updated meanwhile.
    NotApproved,
    /// The files aren't a page that can be shown, and why.
    Files(String),
    NoApp,
    /// No app shows the space of a plugin's page, which has its data only there.
    SpaceNotOpen,
    AppGone,
    /// The app shows no web pages.
    NotSupported,
    /// Other agents have the app's test copies, or its runs.
    Busy,
    /// The app ended it.
    Ended,
    /// The agent has no test copy of the page.
    NoCopy,
    /// The user doesn't have the page in sight.
    NotShown,
    /// The user took the page back a moment ago.
    UserTookOver,
    /// The user's own tab has one of the app's ports, for another host.
    UserHasPort,
    /// The app gave no answer in time.
    TimedOut,
    /// The app's answer made no sense.
    BadAnswer,
}

impl PageDriveError {
    pub fn code(&self) -> &'static str {
        match self {
            PageDriveError::UnknownPanel => "unknown_panel",
            PageDriveError::NotAPage => "invalid_arguments",
            PageDriveError::UnknownApp(_) => "unknown_app",
            PageDriveError::NotApproved | PageDriveError::AppNotApproved => "not_approved",
            PageDriveError::Files(_) => "page_problem",
            PageDriveError::NoApp => "no_app",
            PageDriveError::SpaceNotOpen => "space_not_open",
            PageDriveError::AppGone => "app_gone",
            PageDriveError::NotSupported => "not_supported",
            PageDriveError::Busy => "busy",
            PageDriveError::Ended => "ended",
            PageDriveError::NoCopy => "no_copy",
            PageDriveError::NotShown => "not_shown",
            PageDriveError::UserTookOver => "user_took_over",
            PageDriveError::UserHasPort => "user_has_port",
            PageDriveError::TimedOut => "timeout",
            PageDriveError::BadAnswer => "internal",
        }
    }
}

impl fmt::Display for PageDriveError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            PageDriveError::UnknownPanel => "this space has no such panel",
            PageDriveError::NotAPage => {
                "that panel isn't a web page of this space. Only panels with renderer web and plugins' panels with a page of their own can be used this way"
            }
            PageDriveError::NotApproved => {
                "the page isn't approved as it is now: it waits for the user, was revoked, or may reach fewer sites. Ask the user to look at it in Combine; no tool approves it"
            }
            PageDriveError::UnknownApp(known) => {
                return write!(f, "this space has no app URL with that name or address. {known}")
            }
            PageDriveError::AppNotApproved => {
                "the user hasn't approved that app URL as it is now, or removed it. Ask them to look at it in Combine; no tool approves it"
            }
            PageDriveError::Files(why) => {
                return write!(f, "the page's files can't be shown as they are now: {why}")
            }
            PageDriveError::NoApp => {
                "no Combine app is connected to this host, and a page needs one. Tell the user that the page wasn't tried"
            }
            PageDriveError::SpaceNotOpen => {
                "no Combine window shows this space, so the page would have no data. Ask the user to open the space, then try again"
            }
            PageDriveError::AppGone => "the Combine app disconnected before it answered",
            PageDriveError::NotSupported => {
                "the Combine app in use doesn't show web pages: that needs a Mac with macOS 14 or later"
            }
            PageDriveError::Busy => {
                "other agents are using this page or the app's test copies, or your last call isn't over. Try again in a few minutes"
            }
            PageDriveError::Ended => "the app ended this before it was done. Call page_check again",
            PageDriveError::NoCopy => {
                "you have no test copy of this page now: call page_check first, which makes one. It ends after 10 minutes without use, that of an app on another machine after 2"
            }
            PageDriveError::NotShown => {
                "the user doesn't have this page open and in sight in the app they used last. Use target test, or ask them to open it"
            }
            PageDriveError::UserTookOver => {
                "the user took their page back. Leave it to them, and ask before you use it again; target test is yours"
            }
            PageDriveError::UserHasPort => {
                "the user has an app of another machine open, or waiting to open, at one of this app's ports, and theirs goes first. Tell them; it can be tried once they closed that one"
            }
            PageDriveError::TimedOut => "the app didn't answer in time",
            PageDriveError::BadAnswer => "the app's answer made no sense",
        })
    }
}

/// A run that ended, for the agent that waits.
pub type PageDriveEnd = Result<PageDone, PageDriveError>;

#[derive(Debug)]
struct Running {
    agent: ConnectionId,
    app: ConnectionId,
    page: RunPage,
    /// What came of its answer: the page's words, and then its picture.
    parts: Vec<u8>,
}

/// The page a run is in, as it was approved when the run began.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunPage {
    pub space: SpaceId,
    pub of: RunOf,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunOf {
    Panel {
        panel: String,
        key: String,
        /// Which approved install a plugin's page was of.
        edition: Option<String>,
        hosts: PageHosts,
    },
    App(AppUrl),
}

/// What a change ended: the runs, and the test copies nobody has to be at, by agent and app.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Withdrawn {
    pub runs: Vec<EndedRun>,
    pub copies: Vec<(ConnectionId, ConnectionId)>,
}

/// A run the caller has an end for: its number, its app and its agent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndedRun {
    pub run: u64,
    pub app: ConnectionId,
    pub agent: ConnectionId,
}

#[derive(Debug, Default)]
pub struct PageDrives {
    last: u64,
    running: BTreeMap<u64, Running>,
    /// When each app was used last, by a count.
    used: BTreeMap<ConnectionId, u64>,
    uses: u64,
    /// The app that may have a test copy of an agent, and what it is a copy of.
    copies: BTreeMap<ConnectionId, (ConnectionId, RunPage)>,
}

impl PageDrives {
    /// The user clicked or typed in the app.
    pub fn app_used(&mut self, app: ConnectionId) {
        self.uses += 1;
        self.used.insert(app, self.uses);
    }

    /// The app to ask: of `apps`, the one used last, or the newest when none was.
    pub fn app(&self, apps: impl Iterator<Item = ConnectionId>) -> Option<ConnectionId> {
        apps.max_by_key(|app| (self.used.get(app).copied().unwrap_or(0), *app))
    }

    /// Starts a run of `agent` in `app`, and answers with its number.
    pub fn start(
        &mut self,
        agent: ConnectionId,
        app: ConnectionId,
        page: RunPage,
    ) -> Result<u64, PageDriveError> {
        let of_app = self.running.values().filter(|run| run.app == app).count();
        if of_app >= PAGE_RUNS_PER_APP {
            return Err(PageDriveError::Busy);
        }
        self.last += 1;
        let run = Running {
            agent,
            app,
            page,
            parts: Vec::new(),
        };
        self.running.insert(self.last, run);
        Ok(self.last)
    }

    /// The agent's test copy of `page` is made in `app`. Answers the app that has one of it before.
    pub fn copy_in(
        &mut self,
        agent: ConnectionId,
        app: ConnectionId,
        page: RunPage,
    ) -> Option<ConnectionId> {
        let before = self.copies.insert(agent, (app, page));
        before.map(|(old, _)| old).filter(|old| *old != app)
    }

    /// The app that may have the agent's test copy.
    pub fn copy_of(&self, agent: ConnectionId) -> Option<ConnectionId> {
        self.copies.get(&agent).map(|(app, _)| *app)
    }

    fn end(&mut self, run: u64) -> Option<EndedRun> {
        let Running { app, agent, .. } = self.running.remove(&run)?;
        Some(EndedRun { run, app, agent })
    }

    fn end_all(&mut self, of: impl Fn(&Running) -> bool) -> Vec<EndedRun> {
        let runs = self.running.iter().filter(|(_, run)| of(run));
        let runs: Vec<u64> = runs.map(|(run, _)| *run).collect();
        runs.into_iter().filter_map(|run| self.end(run)).collect()
    }

    /// The page a run is at.
    pub fn page_of(&self, run: u64) -> Option<&RunPage> {
        self.running.get(&run).map(|run| &run.page)
    }

    /// Nobody waits for the agent's run any more.
    pub fn agent_stopped(&mut self, agent: ConnectionId) -> Vec<EndedRun> {
        self.end_all(|run| run.agent == agent)
    }

    /// The agent's connection ended. Answers its runs, and the app that may have its test copy.
    pub fn agent_gone(&mut self, agent: ConnectionId) -> (Vec<EndedRun>, Option<ConnectionId>) {
        let copy = self.copies.remove(&agent).map(|(app, _)| app);
        (self.agent_stopped(agent), copy)
    }

    /// The app's connection ended.
    pub fn app_gone(&mut self, app: ConnectionId) -> Vec<EndedRun> {
        self.used.remove(&app);
        self.copies.retain(|_, (of, _)| *of != app);
        self.end_all(|run| run.app == app)
    }

    /// Ends the runs and the copies at pages that `gone` holds of.
    fn withdraw(&mut self, gone: impl Fn(&RunPage) -> bool) -> Withdrawn {
        let copies = self.copies.iter().filter(|(_, (_, page))| gone(page));
        let copies: Vec<_> = copies.map(|(agent, (app, _))| (*agent, *app)).collect();
        for (agent, _) in &copies {
            self.copies.remove(agent);
        }
        Withdrawn {
            runs: self.end_all(|run| gone(&run.page)),
            copies,
        }
    }

    /// The page may have changed: ends what is at it, for the key, edition and sites that `ended`
    /// holds of.
    pub fn page_changed(
        &mut self,
        space: &SpaceId,
        panel: &str,
        ended: impl Fn(&str, Option<&str>, &PageHosts) -> bool,
    ) -> Withdrawn {
        self.withdraw(|page| match &page.of {
            RunOf::Panel {
                panel: of,
                key,
                edition,
                hosts,
            } if page.space == *space && of == panel => ended(key, edition.as_deref(), hosts),
            _ => false,
        })
    }

    /// The app URLs or their approvals may have changed. Ends what is at those that don't stand.
    pub fn apps_changed(&mut self, stands: impl Fn(&SpaceId, &AppUrl) -> bool) -> Withdrawn {
        self.withdraw(|page| match &page.of {
            RunOf::App(app) => !stands(&page.space, app),
            RunOf::Panel { .. } => false,
        })
    }

    /// Part of a run's answer. `None` for one that isn't wanted; an end when it is too much.
    pub fn part(
        &mut self,
        app: ConnectionId,
        run: u64,
        bytes: &[u8],
    ) -> Option<(EndedRun, PageDriveEnd)> {
        let running = self.running.get_mut(&run).filter(|of| of.app == app)?;
        if running.parts.len() + bytes.len() <= PAGE_WORDS_MAX + PAGE_PICTURE_MAX {
            running.parts.extend_from_slice(bytes);
            return None;
        }
        Some((self.end(run)?, Err(PageDriveError::BadAnswer)))
    }

    /// The app's answer to a run. `None` for a run that ended before.
    pub fn answered(
        &mut self,
        app: ConnectionId,
        run: u64,
        outcome: PageOutcome,
    ) -> Option<(EndedRun, PageDriveEnd)> {
        let running = self.running.get_mut(&run).filter(|of| of.app == app)?;
        let bytes = std::mem::take(&mut running.parts);
        let of_app = matches!(running.page.of, RunOf::App(_));
        let end = match outcome {
            PageOutcome::Done { report } => done(*report, bytes),
            PageOutcome::Refused { why } => Err(match why {
                PageRefusal::NotSupported => PageDriveError::NotSupported,
                PageRefusal::NotApproved if of_app => PageDriveError::AppNotApproved,
                PageRefusal::NotApproved => PageDriveError::NotApproved,
                PageRefusal::Busy => PageDriveError::Busy,
                PageRefusal::Ended => PageDriveError::Ended,
                PageRefusal::NoCopy => PageDriveError::NoCopy,
                PageRefusal::NotShown => PageDriveError::NotShown,
                PageRefusal::UserTookOver => PageDriveError::UserTookOver,
                PageRefusal::UserHasPort => PageDriveError::UserHasPort,
            }),
        };
        Some((self.end(run)?, end))
    }
}

/// `parts` has the page's words and its picture, as the report says. An app that ran out of time
/// left one out, and what had come of it is of no use.
fn done(mut report: PageReport, mut parts: Vec<u8>) -> PageDriveEnd {
    let words = usize::try_from(report.words).unwrap_or(usize::MAX);
    if words > parts.len().min(PAGE_WORDS_MAX) {
        return Err(PageDriveError::BadAnswer);
    }
    let bytes = parts.split_off(words);
    if words > 0 && !report.put_words(&parts) {
        return Err(PageDriveError::BadAnswer);
    }
    let whole = match report.picture {
        None => true,
        Some(PagePicture {
            width,
            height,
            bytes: size,
        }) => {
            let sides = 1..=PICTURE_SIDE_MAX;
            size == bytes.len() as u64
                && bytes.len() <= PAGE_PICTURE_MAX
                && bytes.starts_with(&[0xff, 0xd8, 0xff])
                && sides.contains(&width)
                && sides.contains(&height)
        }
    };
    if !whole {
        return Err(PageDriveError::BadAnswer);
    }
    Ok(PageDone {
        picture: report.picture.map(|_| bytes),
        report: fit(report),
        newer: None,
    })
}

/// Cuts a report to the limits an app keeps too.
fn fit(mut report: PageReport) -> PageReport {
    let cut = |text: &mut String, max: usize| {
        let mut end = text.len().min(max);
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        text.truncate(end);
    };
    cut(&mut report.version, 64);
    if let Some(problem) = &mut report.problem {
        cut(problem, PROBLEM_MAX_BYTES);
    }
    if let Some(title) = &mut report.title {
        cut(title, PAGE_TITLE_MAX_BYTES);
    }
    if let Some(address) = &mut report.address {
        cut(address, PAGE_ADDRESS_MAX_BYTES);
    }
    let over = report.console.len().saturating_sub(PAGE_LINES_MAX);
    report.console.drain(..over);
    report.console_more = report.console_more.saturating_add(over as u64);
    for PageLine {
        level,
        text,
        source,
        ..
    } in &mut report.console
    {
        cut(level, 16);
        if let Some(source) = source {
            cut(source, PAGE_LINE_MAX_BYTES / 4);
        }
        let taken = source.as_ref().map_or(0, String::len);
        cut(text, PAGE_LINE_MAX_BYTES - taken);
    }
    if let Some(view) = &mut report.view {
        cut(&mut view.text, PAGE_TEXT_MAX_BYTES);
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
                cut(text, PAGE_CONTROL_MAX_BYTES);
            }
        }
    }
    report
}

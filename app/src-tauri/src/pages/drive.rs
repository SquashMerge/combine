//! What agents do with web pages: each gets a test copy of a page, hidden and with nothing stored,
//! and an answer that says what became of it. A copy is a page of a [`PagesService`] of its own,
//! so that it loads, is held to its sites and ends with its approval as the page of a tile does.
//!
//! The hosts' connections call in here on their own threads, and mustn't be held up: what is asked
//! only changes what is noted, and everything that is sent to a host goes out on a thread of this.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{
    AppUrl, DrivePage, DrivenPage, HostId, PageChanged, PageDriven, PageHosts as Sites, PageLine,
    PageOutcome, PagePart, PagePicture, PageRefusal, PageReport, PageScheme, PageTarget, PageTask,
    TermId, PAGE_ADDRESS_MAX_BYTES, PAGE_LINES_MAX, PAGE_LINE_MAX_BYTES, PAGE_TITLE_MAX_BYTES,
};

use super::address::{PageRef, Record};
use super::apps::{app_page, AppState, AppsService, HiddenPage, Ways};
use super::console::{cut, Console, ConsoleLine, Level};
use super::engine::{InSight, Picture, Place, TOO_SLOW};
use super::hold::{Hold, HoldEnd};
#[cfg(target_os = "linux")]
use super::linux::scheme::desktop_is_light;
use super::needs::{Approved, Loan, PagesHandle};
use super::sdk::Theme;
use super::service::{
    FromHost, HostReports, PageEvent, PageSink, PageState, PagesService, Problem,
};

mod sends;
pub mod watch;
mod work;

use sends::{Answer, Sends};
use watch::{short, Glance, Look, Over, Test, TestPage, TestState, Tests};
use work::{Does, Work, Worked};

/// The most test copies there are at a time.
pub const COPIES_MAX: usize = 2;

/// How long each part of a run may take.
#[derive(Debug, Clone, Copy)]
pub struct Times {
    /// From the ask until the page is loaded, its files included. Then its picture is taken as it is.
    pub load: Duration,
    /// How long an agent's steps wait for the page the user has open while that loads.
    pub shown: Duration,
    /// What a page gets after its load, for what its scripts do then.
    pub settle: Duration,
    pub picture: Duration,
    /// How long a copy stays that nobody uses.
    pub idle: Duration,
    /// The same for one that holds ports of this computer, which the user may want for others.
    pub idle_with_ports: Duration,
    /// How long an agent's steps may take together, with that wait.
    pub steps: Duration,
    /// How long no agent uses a page again whose user took it back.
    pub leave_alone: Duration,
    /// From the ask until its answer goes, with what has got through to the host by then.
    pub all: Duration,
}

impl Default for Times {
    fn default() -> Self {
        // The daemon waits 60 seconds. All of a run is over before: what was done is always told.
        Times {
            load: Duration::from_secs(35),
            shown: Duration::from_secs(8),
            settle: Duration::from_millis(800),
            picture: Duration::from_secs(8),
            idle: Duration::from_secs(10 * 60),
            idle_with_ports: Duration::from_secs(2 * 60),
            steps: Duration::from_secs(36),
            leave_alone: Duration::from_secs(30),
            all: Duration::from_secs(58),
        }
    }
}

/// The way back to the hosts. Called on a thread of the drives.
pub trait DriveLink: Send {
    /// Sends a part of an answer through the connection the run was asked in, `session`. The host's
    /// word that it arrived comes to [`Drives::arrived`]. False when that connection is over.
    fn part(&self, host: &HostId, session: u64, part: PagePart) -> bool;
    fn driven(&self, host: &HostId, session: u64, driven: PageDriven);
    /// Whether an app of `host` is reached at ports that this app opens on this computer for it.
    fn opens_ports(&self, host: &HostId) -> bool;
}

/// The services one copy is a page of: a panel's page of one, with its ear to the hosts, or a
/// hidden page of an app of the other. Without that no app is used.
pub struct CopySlot {
    pub service: PagesService,
    pub hosts: HostReports,
    pub apps: Option<AppsService>,
}

impl CopySlot {
    fn end(&self, copy: &Copy) {
        let (page, opened) = (copy.page.clone(), copy.opened);
        match (&copy.app, &self.apps) {
            (Some(_), Some(apps)) => apps.drop_page(page, opened),
            _ => self.service.drop_page(page, opened),
        }
    }

    fn watch(&self, copy: &Copy, place: Place, turn: u64, in_sight: InSight) {
        let (page, opened) = (copy.page.clone(), copy.opened);
        match (&copy.app, &self.apps) {
            (Some(_), Some(apps)) => apps.show_live(page, opened, place, turn, in_sight),
            _ => (self.service).show_live(page, opened, place, turn, in_sight),
        }
    }
}

/// Something for the drives' own thread.
enum Later {
    Page(usize, PageEvent),
    Picture(usize, u32, Option<Picture>),
    /// What the page has that the copy in a slot is of. The copy opens with it.
    Lent(usize, u32, Loan),
    /// Answers a session's run that got no copy.
    Refuse(HostId, u64, u64, PageRefusal),
    Worked(Worked),
    /// A run's part got through, in a session of the host.
    Arrived(HostId, u64, u64),
    /// The host doesn't wait for a run's answer.
    Dropped(HostId, u64),
    /// A session of the host is over.
    Lost(HostId, u64),
    /// What is waited for may be another time now.
    Look,
    /// Whether the copy of this wish is shown live now.
    InSight(u64, bool),
    Stop,
}

/// Tells the drives what becomes of the copy in a slot.
pub struct CopySink {
    slot: usize,
    later: Sender<Later>,
}

impl PageSink for CopySink {
    fn page(&self, event: PageEvent) {
        let _ = self.later.send(Later::Page(self.slot, event));
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    /// Until then it may load.
    Loading(Instant),
    /// Loaded, or late. Its picture is taken then.
    Settles(Instant),
    /// Until then its picture may come.
    Pictured(Instant),
    /// An agent's steps are done in it. By then they are over.
    Used(Instant),
    /// Nobody waits for it. It goes then.
    Idle(Instant),
}

impl Stage {
    fn until(self) -> Instant {
        let (Stage::Loading(at)
        | Stage::Settles(at)
        | Stage::Pictured(at)
        | Stage::Used(at)
        | Stage::Idle(at)) = self;
        at
    }
}

struct Copy {
    session: u64,
    agent: u64,
    page: PageRef,
    /// Whether it was asked for in dark colours.
    dark: bool,
    /// The app it is a hidden page of, if it isn't a panel's.
    app: Option<AppUrl>,
    /// Where in the app it is.
    address: Option<String>,
    opened: u32,
    /// The check that waits for it.
    run: Option<u64>,
    /// When that has to be answered.
    by: Instant,
    place: Place,
    /// The steps done in it.
    work: Option<(u64, Arc<Hold>)>,
    stage: Stage,
    loaded: bool,
    version: String,
    hangs: bool,
    title: Option<String>,
    console: Console,
    /// Its agent's terminal and name, for who watches.
    terminal: Option<TermId>,
    agent_name: String,
    glance: Arc<Glance>,
}

/// An agent's use of the page the user has open.
struct Shown {
    session: u64,
    run: u64,
    page: PageRef,
    hold: Arc<Hold>,
}

/// Numbers the wishes to show a copy live. All of the program's share one place, its main thread's stage.
static TURNS: AtomicU64 = AtomicU64::new(0);

/// The copy that is to be shown live, and where.
#[derive(Clone, Copy)]
struct Watched {
    turn: u64,
    test: u32,
    place: Place,
    live: bool,
}

#[derive(Default)]
struct State {
    copies: [Option<Copy>; COPIES_MAX],
    watched: Option<Watched>,
    /// The number of the newest wish to show a copy live, or none.
    turn: u64,
    shown: Vec<Shown>,
    /// The pages whose user took them back from an agent, and when.
    taken_back: BTreeMap<PageRef, Instant>,
    /// The ways of the user's own tabs of apps, open or waiting: each a host's, with its ports.
    tabs: BTreeMap<u64, (HostId, Vec<u16>)>,
    opened: u32,
}

impl State {
    /// Whether the user's own tab of another host has one of these ports, or waits for it.
    fn is_wanted(&self, host: &HostId, ports: &[u16]) -> bool {
        let mut others = self.tabs.values().filter(|(of, _)| of != host);
        others.any(|(_, theirs)| theirs.iter().any(|port| ports.contains(port)))
    }
}

struct Inner {
    later: Sender<Later>,
    /// Taken by the thread.
    asked: Mutex<Option<Receiver<Later>>>,
    slots: OnceLock<Vec<CopySlot>>,
    /// The pages the user has open.
    shown: OnceLock<PagesHandle>,
    times: OnceLock<Times>,
    state: Mutex<State>,
    /// Hears of the copies whenever one changes.
    watched: OnceLock<Box<dyn Fn(Tests) + Send + Sync>>,
    /// What it heard last.
    told: Mutex<Tests>,
}

/// The agents' runs in this app. Made before the hosts' connections, which report to it.
#[derive(Clone)]
pub struct Drives(Arc<Inner>);

impl Default for Drives {
    fn default() -> Self {
        let (later, asked) = mpsc::channel();
        Drives(Arc::new(Inner {
            later,
            asked: Mutex::new(Some(asked)),
            slots: OnceLock::new(),
            shown: OnceLock::new(),
            times: OnceLock::new(),
            state: Mutex::default(),
            watched: OnceLock::new(),
            told: Mutex::default(),
        }))
    }
}

/// The ways of the user's own tabs, which go before the agents'.
pub struct TabWays<W> {
    pub ways: W,
    pub drives: Drives,
}

impl<W: Ways> Ways for TabWays<W> {
    fn open(&self, page: &PageRef, app: &AppUrl) -> u64 {
        let way = self.ways.open(page, app);
        self.drives.tab_opened(way, &page.host, app);
        way
    }

    fn close(&self, way: u64) {
        self.drives.tab_closed(way);
        self.ways.close(way);
    }

    fn left(&self, way: u64) {
        self.ways.left(way);
    }
}

/// What goes out to a host.
struct Out {
    host: HostId,
    session: u64,
    run: u64,
    by: Instant,
    outcome: PageOutcome,
    jpeg: Vec<u8>,
}

impl Drives {
    /// The sink of the service in slot `slot`.
    pub fn sink(&self, slot: usize) -> CopySink {
        CopySink {
            slot,
            later: self.0.later.clone(),
        }
    }

    /// Starts with a slot for each copy, and the pages the user has open; without a slot, every
    /// run is refused.
    pub fn start(
        &self,
        slots: Vec<CopySlot>,
        shown: PagesHandle,
        link: Box<dyn DriveLink>,
        times: Times,
    ) {
        let asked = self
            .0
            .asked
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        let Some(asked) = asked else { return };
        let _ = self.0.times.set(times);
        let _ = self.0.shown.set(shown);
        let _ = self.0.slots.set(slots);
        let drives = self.clone();
        let started = thread::Builder::new()
            .name("agents' pages".to_owned())
            .spawn(move || drives.run(&asked, &*link));
        if let Err(error) = started {
            eprintln!("agents can't use web pages: {error}");
        }
    }

    /// Has `hears` told of the copies there are, on the drives' thread, whenever one changes.
    pub fn watched_by(&self, hears: impl Fn(Tests) + Send + Sync + 'static) {
        let _ = self.0.watched.set(Box::new(hears));
    }

    /// The copies there are, as they were told last.
    pub fn tests(&self) -> Tests {
        let told = self.0.told.lock();
        told.unwrap_or_else(PoisonError::into_inner).clone()
    }

    fn tell_tests(&self) {
        let state = self.state();
        let is_live = |test: u32| (state.watched).is_some_and(|one| one.live && one.test == test);
        let of = |copy: &Copy| Test {
            id: copy.opened,
            host_id: copy.page.host.clone(),
            space: copy.page.space.clone(),
            connection: copy.session.to_string(),
            agent: copy.agent.to_string(),
            terminal: copy.terminal.clone(),
            agent_name: short(&copy.agent_name),
            page: match &copy.app {
                Some(app) => TestPage::App {
                    url: short(&app.url),
                },
                None => TestPage::Panel {
                    panel: short(&copy.page.panel),
                },
            },
            title: copy
                .title
                .clone()
                .map(|title| cut(title, PAGE_TITLE_MAX_BYTES)),
            width: side(copy.place.width),
            height: side(copy.place.height),
            live: is_live(copy.opened),
            doing: copy.glance.doing(),
        };
        let tests: Vec<Test> = state.copies.iter().flatten().map(of).collect();
        drop(state);
        let mut told = self.0.told.lock().unwrap_or_else(PoisonError::into_inner);
        if told.tests == tests {
            return;
        }
        *told = Tests {
            number: told.number.wrapping_add(1),
            tests,
        };
        let now = told.clone();
        drop(told);
        if let Some(hears) = self.0.watched.get() {
            hears(now);
        }
    }

    /// Has a picture of the test copy `test` taken for who watches it, which nothing else does, and waits
    /// for it: some seconds at most. Too early for another, it says at once how long it still is.
    pub fn look_at(&self, test: u32, seen: u32) -> Result<Look, Over> {
        let (at, page, of_app, glance) = {
            let state = self.state();
            let mut copies = state.copies.iter().enumerate();
            let found = copies.find_map(|(at, copy)| {
                let copy = copy.as_ref().filter(|copy| copy.opened == test)?;
                let glance = Arc::clone(&copy.glance);
                Some((at, copy.page.clone(), copy.app.is_some(), glance))
            });
            found.ok_or(Over)?
        };
        let slot = self.slots().get(at).ok_or(Over)?;
        glance.look(seen, |taken| match &slot.apps {
            Some(apps) if of_app => apps.picture(page, test, taken),
            _ => slot.service.picture(page, test, taken),
        })
    }

    /// Shows one copy itself at a place of Combine's page from now on, or none, and hides the one before.
    /// `in_sight` hears when that is done. Where the engine can't, its [`Test::live`] stays false, and there
    /// are its pictures.
    pub fn watch(&self, now: Option<(u32, Place)>, in_sight: InSight) {
        let mut state = self.state();
        let turn = TURNS.fetch_add(1, Ordering::Relaxed) + 1;
        state.turn = turn;
        let before = state.watched.take();
        let Some((test, place)) = now else {
            self.hide(turn, in_sight);
            drop(state);
            return self.later(Later::Look);
        };
        // While it is moved it is there.
        let live = before.is_some_and(|before| before.test == test && before.live);
        let watched = Watched {
            turn,
            test,
            place,
            live,
        };
        state.watched = Some(watched);
        self.show(&state, watched, in_sight);
        drop(state);
        self.later(Later::Look);
    }

    /// Combine's own page loads anew, and nobody watches a copy now. Gives the number of that, for who hides
    /// what is shown at once.
    pub fn app_loaded(&self) -> u64 {
        let mut state = self.state();
        let turn = TURNS.fetch_add(1, Ordering::Relaxed) + 1;
        state.turn = turn;
        state.watched = None;
        drop(state);
        self.later(Later::Look);
        turn
    }

    fn hide(&self, turn: u64, in_sight: InSight) {
        // Any of them can, whoever has the copy.
        if let Some(slot) = self.slots().first() {
            slot.service.hide_live(turn, in_sight);
        }
    }

    fn show(&self, state: &State, watched: Watched, in_sight: InSight) {
        let Watched {
            turn, test, place, ..
        } = watched;
        let later = self.0.later.clone();
        let in_sight = InSight::new(move |live| {
            let _ = later.send(Later::InSight(turn, live));
            in_sight.say(live);
        });
        let mut copies = state.copies.iter().zip(self.slots());
        let copy = copies.find_map(|(copy, slot)| {
            Some((copy.as_ref()?, slot)).filter(|(copy, _)| copy.opened == test)
        });
        match copy {
            Some((copy, slot)) => slot.watch(copy, place, turn, in_sight),
            None => self.hide(turn, in_sight),
        }
    }

    /// The copy in a slot may have its view only now, or another one. It is the same wish still.
    fn show_again(&self, at: usize, is_another: bool) {
        let state = self.state();
        let Some(watched) = state.watched.filter(|one| is_another || !one.live) else {
            return;
        };
        let copy = state.copies.get(at).and_then(Option::as_ref);
        if copy.is_some_and(|copy| copy.opened == watched.test) {
            self.show(&state, watched, InSight::new(|_| ()));
        }
    }

    /// How Combine looks, for the copies made from now on.
    pub fn theme(&self, theme: &Theme) {
        for slot in self.slots() {
            slot.service.theme(theme.clone());
        }
    }

    /// Ends every copy.
    pub fn stop(&self) {
        let _ = self.0.later.send(Later::Stop);
        for slot in self.slots() {
            slot.service.stop();
            if let Some(apps) = &slot.apps {
                apps.stop();
            }
        }
    }

    fn slots(&self) -> &[CopySlot] {
        self.0.slots.get().map_or(&[], Vec::as_slice)
    }

    fn times(&self) -> Times {
        self.0.times.get().copied().unwrap_or_default()
    }

    fn state(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn later(&self, later: Later) {
        let _ = self.0.later.send(later);
    }

    /// Passes on what a host said to the copies of its pages, in its order.
    fn host_said(&self, host: &HostId, session: u64, said: &FromHost) {
        if matches!(said, FromHost::Result(_)) {
            // It is for the page the user has open.
            return;
        }
        let mut state = self.state();
        if matches!(said, FromHost::Disconnected) {
            self.later(Later::Lost(host.clone(), session));
            for shown in &state.shown {
                if shown.page.host == *host && shown.session == session {
                    shown.hold.end(HoldEnd::GivenUp);
                }
            }
        }
        for (at, slot) in self.slots().iter().enumerate() {
            let copy = state.copies.get(at).and_then(Option::as_ref);
            let copy = copy.filter(|copy| copy.page.host == *host);
            // What a hidden page of an app has to hear, its way tells.
            let hears = copy.is_some_and(|copy| copy.app.is_none());
            // Without the host nobody says whether the agent is still there, nor the approval.
            let lost = matches!(said, FromHost::Disconnected);
            if lost && copy.is_some_and(|copy| copy.session == session) {
                self.end(&mut state, at);
            }
            // An answer may be to a copy that is gone: the slot counts what it still waits for.
            let answers = matches!(
                said,
                FromHost::Files(_)
                    | FromHost::Problem(_)
                    | FromHost::Data(_)
                    | FromHost::Error { .. }
            );
            if hears || lost || answers {
                slot.hosts.send(host, session, said.clone());
            }
        }
    }

    /// A host asks for a run. `session` is the connection that said it.
    pub fn ask(&self, host: &HostId, session: u64, ask: DrivePage) {
        let DrivePage {
            run,
            agent,
            agent_name,
            terminal,
            space,
            page: driven,
            what,
        } = ask;
        let of_app = matches!(driven, DrivenPage::App { .. });
        let page = match &driven {
            DrivenPage::Panel { panel, .. } => PageRef {
                host: host.clone(),
                space,
                panel: panel.clone(),
            },
            DrivenPage::App { url, .. } => app_page(host.clone(), space, url),
        };
        let approved = match &driven {
            DrivenPage::Panel {
                key,
                edition,
                hosts,
                ..
            } => Sites::parse(hosts).ok().map(|hosts| Approved::Page {
                record: Record {
                    key: key.clone(),
                    edition: edition.clone(),
                },
                hosts,
            }),
            DrivenPage::App { url, ports, .. } => {
                AppUrl::parse("app", url, ports).ok().map(Approved::App)
            }
        };
        let does = |target, does| {
            // The user's own tab of an app is never an agent's.
            if of_app && target == PageTarget::Shown {
                self.later(Later::Refuse(
                    host.clone(),
                    session,
                    run,
                    PageRefusal::NotSupported,
                ));
                return;
            }
            let Some(approved) = approved.clone() else {
                self.later(Later::Refuse(
                    host.clone(),
                    session,
                    run,
                    PageRefusal::NotApproved,
                ));
                return;
            };
            let of = Asks {
                approved,
                session,
                run,
                agent,
                agent_name: agent_name.clone(),
            };
            if let Err(why) = self.work(of, page.clone(), target, does) {
                self.later(Later::Refuse(host.clone(), session, run, why));
            }
        };
        let (width, height, scheme) = match what {
            PageTask::Check {
                width,
                height,
                scheme,
            } => (width, height, scheme),
            PageTask::Read {
                target,
                visible,
                text,
            } => return does(target, Does::Read { visible, text }),
            PageTask::Act { target, steps } => return does(target, Does::Act(steps)),
        };
        let mut state = self.state();
        // Whatever comes of the new one, the host knows the agent's copy by that alone from now on.
        let of_agent = |copy: &Copy| copy.page.host == *host && copy.agent == agent;
        let its = |copy: &Option<Copy>| copy.as_ref().is_some_and(of_agent);
        if let Some(at) = state.copies.iter().position(its) {
            self.end(&mut state, at);
        }
        if let DrivenPage::App { url, ports, .. } = &driven {
            let app = AppUrl::parse("app", url, ports);
            if app.is_ok_and(|app| state.is_wanted(host, &app.all_ports())) {
                self.later(Later::Refuse(
                    host.clone(),
                    session,
                    run,
                    PageRefusal::UserHasPort,
                ));
                return;
            }
        }
        let at = state.copies.iter().position(Option::is_none);
        let slots = self.slots();
        let Some((at, slot)) = at.and_then(|at| Some((at, slots.get(at)?))) else {
            let why = if slots.is_empty() {
                PageRefusal::NotSupported
            } else {
                PageRefusal::Busy
            };
            self.later(Later::Refuse(host.clone(), session, run, why));
            return;
        };
        state.opened = state.opened.wrapping_add(1);
        let opened = state.opened;
        let place = Place {
            width: f64::from(width),
            height: f64::from(height),
            ..Place::default()
        };
        let copy = match driven {
            DrivenPage::Panel {
                version,
                key,
                edition,
                ..
            } => {
                let changed = PageChanged {
                    space: page.space.clone(),
                    panel: page.panel.clone(),
                    version: Some(version.clone()),
                    allowed: true,
                    key: Some(key.clone()),
                    edition: edition.clone(),
                    problem: false,
                };
                // The host's own word, before whatever it says next.
                slot.hosts.send(host, session, FromHost::Connected);
                slot.hosts.send(host, session, FromHost::Changed(changed));
                slot.service.set_scheme(scheme);
                let shown = self.0.shown.get().filter(|_| edition.is_some());
                if let Some(shown) = shown {
                    let later = self.0.later.clone();
                    let taken = Box::new(move |loan| {
                        let _ = later.send(Later::Lent(at, opened, loan));
                    });
                    shown.lend(page.clone(), Record { key, edition }, taken);
                } else {
                    slot.service.open(page.clone(), opened, place, true);
                }
                Ok((version, None))
            }
            DrivenPage::App { url, ports, path } => {
                let hidden = HiddenPage { path, scheme };
                hidden_page(slot, &page, (&url, &ports), opened, place, hidden)
                    .map(|app| (String::new(), Some(app)))
            }
        };
        let (version, app) = match copy {
            Ok(copy) => copy,
            Err(why) => return self.later(Later::Refuse(host.clone(), session, run, why)),
        };
        let (now, times) = (Instant::now(), self.times());
        state.copies[at] = Some(Copy {
            session,
            agent,
            page,
            dark: scheme == PageScheme::Dark,
            app,
            address: None,
            opened,
            run: Some(run),
            by: now + times.all,
            place,
            work: None,
            stage: Stage::Loading(now + times.load),
            loaded: false,
            version,
            hangs: false,
            title: None,
            console: Console::default(),
            terminal,
            agent_name,
            glance: Glance::new(),
        });
        self.later(Later::Look);
    }

    /// Has an agent's steps done, or says why not.
    fn work(
        &self,
        of: Asks,
        page: PageRef,
        target: PageTarget,
        does: Does,
    ) -> Result<(), PageRefusal> {
        let Asks {
            approved,
            session,
            run,
            agent,
            agent_name,
        } = of;
        let times = self.times();
        let now = Instant::now();
        let hold = Arc::new(Hold::default());
        let mut state = self.state();
        let State {
            copies,
            shown,
            taken_back,
            ..
        } = &mut *state;
        let mut glance = None;
        let pages = match target {
            PageTarget::Test => {
                let its = |copy: &Copy| copy.page == page && copy.agent == agent;
                let mut slots = copies.iter_mut().zip(self.slots());
                let found = slots
                    .find_map(|(copy, slot)| Some((copy.as_mut().filter(|copy| its(copy))?, slot)));
                let (copy, slot) = found.ok_or(PageRefusal::NoCopy)?;
                if !matches!(copy.stage, Stage::Idle(_)) {
                    return Err(PageRefusal::Busy);
                }
                copy.work = Some((run, Arc::clone(&hold)));
                // A run ends well before that by itself.
                copy.stage = Stage::Used(now + times.steps + times.steps);
                copy.glance.goes_on(match &does {
                    Does::Read { .. } => TestState::Reading,
                    Does::Act(_) => TestState::Working,
                });
                glance = Some((Arc::clone(&copy.glance), self.clone()));
                match (&copy.app, &slot.apps) {
                    (Some(_), Some(apps)) => apps.handle(),
                    _ => slot.service.handle(),
                }
            }
            PageTarget::Shown => {
                let pages = self.0.shown.get().ok_or(PageRefusal::NotSupported)?;
                taken_back.retain(|_, at| now.duration_since(*at) < times.leave_alone);
                if taken_back.contains_key(&page) {
                    return Err(PageRefusal::UserTookOver);
                }
                shown.push(Shown {
                    session,
                    run,
                    page: page.clone(),
                    hold: Arc::clone(&hold),
                });
                pages.clone()
            }
        };
        let work = Work {
            session,
            run,
            began: now,
            page,
            approved,
            pages,
            hold,
            does,
            shown_for: (target == PageTarget::Shown).then_some((agent_name, times.leave_alone)),
            times,
            glance,
        };
        self.later(Later::Look);
        work.start(self.clone());
        Ok(())
    }

    /// Until when a copy stays that nobody uses from now on.
    fn idle(&self, copy: &Copy, link: &dyn DriveLink) -> Stage {
        let times = self.times();
        let ports = copy.app.is_some() && link.opens_ports(&copy.page.host);
        let idle = if ports {
            times.idle_with_ports
        } else {
            times.idle
        };
        Stage::Idle(Instant::now() + idle)
    }

    /// An agent's steps are over.
    fn worked(&self, worked: Worked, link: &dyn DriveLink) -> Option<Out> {
        let Worked {
            host,
            session,
            run,
            by,
            outcome,
            jpeg,
            ended,
        } = worked;
        let now = Instant::now();
        let mut state = self.state();
        let State {
            copies,
            shown,
            taken_back,
            ..
        } = &mut *state;
        shown.retain(|shown| {
            let its = shown.run == run && shown.page.host == host;
            if its && matches!(ended, Some(HoldEnd::UserTookOver | HoldEnd::Stopped)) {
                taken_back.insert(shown.page.clone(), now);
            }
            !its
        });
        let its = |copy: &Copy| {
            let work = copy.work.as_ref();
            copy.page.host == host && work.is_some_and(|(of, _)| *of == run)
        };
        let at = copies
            .iter()
            .position(|copy| copy.as_ref().is_some_and(its));
        if let Some(at) = at {
            if ended == Some(HoldEnd::PageGone) {
                // It was given up on, wherever it is by now.
                self.end(&mut state, at);
            } else if let Some(copy) = &mut copies[at] {
                copy.work = None;
                copy.stage = self.idle(copy, link);
                copy.glance.waits();
            }
        }
        // It may have been over just before the host gave it up.
        let outcome = outcome.filter(|_| ended != Some(HoldEnd::GivenUp));
        Some(Out {
            host,
            session,
            run,
            by,
            outcome: outcome?,
            jpeg,
        })
    }

    /// The user pressed Stop at the page they have open. No agent uses it again for a while.
    pub fn stop_shown(&self, page: &PageRef) {
        let mut state = self.state();
        for shown in state.shown.iter().filter(|shown| shown.page == *page) {
            shown.hold.end(HoldEnd::Stopped);
        }
        state.taken_back.insert(page.clone(), Instant::now());
    }

    fn give_up_shown(&self, of: impl Fn(&Shown) -> bool) {
        for shown in self.state().shown.iter().filter(|shown| of(shown)) {
            shown.hold.end(HoldEnd::GivenUp);
        }
    }

    /// The part of the run's answer that was under way arrived at the host.
    pub fn arrived(&self, host: &HostId, session: u64, run: u64) {
        self.later(Later::Arrived(host.clone(), session, run));
    }

    /// The host waits for a run no more.
    pub fn stop_run(&self, host: &HostId, run: u64) {
        self.later(Later::Dropped(host.clone(), run));
        self.give_up_shown(|shown| shown.page.host == *host && shown.run == run);
        self.end_where(|copy| {
            let work = copy.work.as_ref().map(|(run, _)| *run);
            copy.page.host == *host && (copy.run == Some(run) || work == Some(run))
        });
    }

    /// An agent's copy goes: with its connection, or since its page may not run any more. What it
    /// does in the page the user has open is a run, which the host ends by itself.
    pub fn agent_gone(&self, host: &HostId, agent: u64) {
        self.end_where(|copy| copy.page.host == *host && copy.agent == agent);
    }

    fn end_where(&self, of: impl Fn(&Copy) -> bool) {
        let mut state = self.state();
        for at in 0..COPIES_MAX {
            if let Some(copy) = state.copies[at].as_ref().filter(|copy| of(copy)) {
                if let Some((_, hold)) = &copy.work {
                    hold.end(HoldEnd::GivenUp);
                }
                self.end(&mut state, at);
            }
        }
    }

    /// Ends a copy, and gives the run that was at it.
    fn end(&self, state: &mut State, at: usize) -> Option<Copy> {
        let copy = state.copies[at].take()?;
        if let Some((_, hold)) = &copy.work {
            hold.end(HoldEnd::PageGone);
        }
        if let Some(slot) = self.slots().get(at) {
            slot.end(&copy);
        }
        copy.glance.ends();
        self.later(Later::Look);
        Some(copy)
    }

    /// The user has a tab of `host`'s app open, or waiting, until [`Drives::tab_closed`]. A hidden
    /// page of another host gives up the ports it wants, and gets none of them back meanwhile.
    pub fn tab_opened(&self, way: u64, host: &HostId, app: &AppUrl) {
        let mut state = self.state();
        state.tabs.insert(way, (host.clone(), app.all_ports()));
        for at in 0..COPIES_MAX {
            let copy = state.copies[at].as_ref();
            let is_in_the_way = copy.is_some_and(|copy| {
                let ports = copy.app.as_ref().map(AppUrl::all_ports);
                ports.is_some_and(|ports| state.is_wanted(&copy.page.host, &ports))
            });
            if is_in_the_way {
                let copy = self.end(&mut state, at);
                if let Some((copy, run)) = copy.and_then(|copy| copy.run.map(|run| (copy, run))) {
                    let (host, why) = (copy.page.host, PageRefusal::UserHasPort);
                    self.later(Later::Refuse(host, copy.session, run, why));
                }
            }
        }
    }

    pub fn tab_closed(&self, way: u64) {
        self.state().tabs.remove(&way);
    }

    fn run(&self, asked: &Receiver<Later>, link: &dyn DriveLink) {
        let mut sends = Sends::default();
        loop {
            let copies = |state: &State| {
                let copies = state.copies.iter().flatten();
                copies.map(|copy| copy.stage.until()).min()
            };
            let until = copies(&self.state()).into_iter().chain(sends.due()).min();
            let next = match until {
                None => asked.recv().map_err(|_| RecvTimeoutError::Disconnected),
                Some(until) => asked.recv_timeout(until.saturating_duration_since(Instant::now())),
            };
            let out = match next {
                Ok(Later::Stop) | Err(RecvTimeoutError::Disconnected) => return,
                Ok(Later::Look) => None,
                Ok(Later::Refuse(host, session, run, why)) => {
                    let outcome = PageOutcome::Refused { why };
                    link.driven(&host, session, PageDriven { run, outcome });
                    None
                }
                Ok(Later::Arrived(host, session, run)) => {
                    sends.arrived(&host, session, run);
                    None
                }
                Ok(Later::Dropped(host, run)) => {
                    sends.drop_run(&host, run);
                    None
                }
                Ok(Later::Lost(host, session)) => {
                    sends.lost(&host, session);
                    None
                }
                Ok(Later::Page(at, event)) => {
                    let is_another = matches!(event.event, PageState::Loading { .. });
                    let out = self.page_said(at, event);
                    self.show_again(at, is_another);
                    out
                }
                Ok(Later::InSight(turn, live)) => {
                    let mut state = self.state();
                    let watched = state.watched.as_mut().filter(|one| one.turn == turn);
                    if let Some(watched) = watched {
                        watched.live = live;
                    }
                    None
                }
                Ok(Later::Lent(at, opened, loan)) => {
                    self.lent(at, opened, loan);
                    None
                }
                Ok(Later::Worked(worked)) => self.worked(worked, link),
                Ok(Later::Picture(at, opened, picture)) => self.pictured(at, opened, picture, link),
                Err(RecvTimeoutError::Timeout) => None,
            };
            let late = (0..COPIES_MAX).filter_map(|at| self.late(at));
            for out in out.into_iter().chain(late) {
                send(&mut sends, link, out);
            }
            sends.go(Instant::now(), link);
            self.tell_tests();
        }
    }

    /// Opens the copy of a plugin's page with what that has, and says to its agent what it got.
    fn lent(&self, at: usize, opened: u32, loan: Loan) {
        let mut state = self.state();
        let copy = state.copies[at].as_mut();
        let copy = copy.filter(|copy| copy.opened == opened);
        let (Some(copy), Some(slot)) = (copy, self.slots().get(at)) else {
            return;
        };
        let text = match (loan.data.has, &loan.data.trouble) {
            (true, None) if loan.data.stale => "Combine: combine.data is an older result, perhaps of an earlier selection, and no newer one is here yet. It stays as it is in this copy: call page_check again once panel_status says that the loader ran.".to_owned(),
            (true, None) => "Combine: combine.data is what the user's Combine has for this panel now, loaded for what the user has selected there. It stays as it is in this copy: call page_check again for newer data.".to_owned(),
            (true, Some(why)) => format!("Combine: combine.data is an older result, since there is no newer one: {}", why.message),
            (false, Some(why)) => format!("Combine: the panel has no result, so combine.data.value is null: {}", why.message),
            (false, None) => "Combine: the panel has no result yet, so combine.data.value is null. Follow its loader with panel_status, then call page_check again.".to_owned(),
        };
        let line = ConsoleLine::new(Level::Info, text, None, None);
        copy.console.keep(line);
        slot.service.borrow(copy.page.clone(), loan);
        slot.service
            .open(copy.page.clone(), opened, copy.place, true);
    }

    /// What the page in slot `at` says.
    fn page_said(&self, at: usize, event: PageEvent) -> Option<Out> {
        let times = self.times();
        let mut state = self.state();
        let copy = state.copies[at].as_mut()?;
        if copy.opened != event.opened {
            return None;
        }
        match event.event {
            PageState::Loading { version, .. } if !copy.loaded => {
                copy.version = version;
                None
            }
            PageState::Waiting if !copy.loaded => None,
            // Its way is gone, with the host or for a while.
            PageState::Waiting if copy.app.is_some() => {
                self.refuse(&mut state, at, PageRefusal::Ended)
            }
            PageState::App { app } => match app {
                AppState::At { address, .. } => {
                    copy.address = Some(cut(address, PAGE_ADDRESS_MAX_BYTES));
                    None
                }
                AppState::Removed | AppState::NotApproved => {
                    self.refuse(&mut state, at, PageRefusal::NotApproved)
                }
                trouble => {
                    let why = trouble.trouble().unwrap_or_default();
                    self.fail(&mut state, at, &why)
                }
            },
            PageState::Loaded { version, .. } => {
                copy.version = version;
                copy.loaded = true;
                if matches!(copy.stage, Stage::Loading(_)) {
                    copy.stage = Stage::Settles(Instant::now() + times.settle);
                }
                None
            }
            PageState::Failed {
                problem: Problem::NotSupported { .. },
            } => self.refuse(&mut state, at, PageRefusal::NotSupported),
            PageState::Failed {
                problem: Problem::NotEnforced { text } | Problem::Page { text },
            } => self.fail(&mut state, at, &text),
            PageState::Failed {
                problem: Problem::Slow,
            } => self.fail(&mut state, at, TOO_SLOW),
            PageState::Crashed => self.fail(&mut state, at, "the page crashed"),
            // The page shown isn't one that may run any more: it was revoked, or replaced, or may
            // reach fewer sites.
            PageState::NotAllowed | PageState::Waiting | PageState::Loading { .. } => {
                self.refuse(&mut state, at, PageRefusal::NotApproved)
            }
            PageState::Title { title } => {
                copy.title = Some(title);
                None
            }
            PageState::Console { line } => {
                copy.console.keep(line);
                None
            }
            PageState::Link { address } => {
                copy.console.keep(ConsoleLine::unopened(&address));
                if copy.app.is_some() && copy.address.is_none() {
                    // It never was at its own address: it sends whoever comes elsewhere.
                    let why = "it leads to another site, which isn't followed; the console has the address";
                    return self.fail(&mut state, at, why);
                }
                None
            }
            PageState::Hangs { hangs } => {
                copy.hangs = hangs;
                None
            }
            PageState::Newer { .. }
            | PageState::NotNewer
            | PageState::Cleared
            | PageState::Pressed
            | PageState::Left
            | PageState::Decided { .. }
            | PageState::Driven { .. }
            | PageState::Unsettled { .. }
            // None comes from a copy, whose page changes nothing outside.
            | PageState::Select { .. }
            | PageState::Ask { .. }
            | PageState::Document { .. }
            | PageState::Refresh { .. } => None,
        }
    }

    /// Ends the copy, which doesn't run any more, and says why to the agent that waits.
    fn fail(&self, state: &mut State, at: usize, why: &str) -> Option<Out> {
        let mut copy = self.end(state, at)?;
        copy.loaded = false;
        answer(&mut copy, Some(cut(why.to_owned(), 400)), None)
    }

    fn refuse(&self, state: &mut State, at: usize, why: PageRefusal) -> Option<Out> {
        let work = state.copies[at]
            .as_ref()
            .and_then(|copy| copy.work.as_ref());
        if let (Some((_, hold)), PageRefusal::NotApproved) = (work, why) {
            hold.end(HoldEnd::NotApproved);
        }
        let copy = self.end(state, at)?;
        Some(Out {
            host: copy.page.host,
            session: copy.session,
            run: copy.run?,
            by: copy.by,
            outcome: PageOutcome::Refused { why },
            jpeg: Vec::new(),
        })
    }

    fn pictured(
        &self,
        at: usize,
        opened: u32,
        picture: Option<Picture>,
        link: &dyn DriveLink,
    ) -> Option<Out> {
        let mut state = self.state();
        let copy = state.copies[at].as_mut()?;
        if copy.opened != opened || !matches!(copy.stage, Stage::Pictured(_)) {
            return None;
        }
        copy.stage = self.idle(copy, link);
        copy.glance.waits();
        let mut problem = (!copy.loaded).then(|| "it hadn't finished loading in time".to_owned());
        if picture.is_none() {
            problem.get_or_insert_with(|| "no picture could be taken of it".to_owned());
        }
        answer(copy, problem, picture)
    }

    /// Goes on with the copy in slot `at` when its time has come.
    fn late(&self, at: usize) -> Option<Out> {
        let times = self.times();
        let mut state = self.state();
        let copy = state.copies[at].as_mut()?;
        let now = Instant::now();
        if copy.stage.until() > now {
            return None;
        }
        match copy.stage {
            Stage::Loading(_) | Stage::Settles(_) => {
                copy.stage = Stage::Pictured(now + times.picture);
                let (opened, later) = (copy.opened, self.0.later.clone());
                let taken = Box::new(move |picture| {
                    let _ = later.send(Later::Picture(at, opened, picture));
                });
                let slot = self.slots().get(at)?;
                let page = copy.page.clone();
                match (&copy.app, &slot.apps) {
                    (Some(_), Some(apps)) => apps.picture(page, opened, taken),
                    _ => slot.service.picture(page, opened, taken),
                }
                None
            }
            Stage::Pictured(_) => {
                let why = if copy.hangs {
                    "the page doesn't answer: a script of it may never end"
                } else {
                    "the page took too long to be drawn"
                };
                self.fail(&mut state, at, why)
            }
            Stage::Used(_) | Stage::Idle(_) => {
                self.end(&mut state, at);
                None
            }
        }
    }
}

/// A side of a copy, in whole points.
fn side(points: f64) -> u32 {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)]
    let side = points.max(0.0) as u32;
    side
}

/// Has an answer sent. One without anything of the page goes at once.
fn send(sends: &mut Sends, link: &dyn DriveLink, out: Out) {
    let Out {
        host,
        session,
        run,
        by,
        outcome,
        jpeg,
    } = out;
    match outcome {
        PageOutcome::Done { report } => {
            let answer = Answer {
                run,
                by,
                report,
                jpeg,
            };
            sends.add(host, session, answer);
        }
        refused @ PageOutcome::Refused { .. } => {
            let outcome = refused;
            link.driven(&host, session, PageDriven { run, outcome });
        }
    }
}

/// Opens an app in a slot, hidden, by the address and the ports the host says are approved.
fn hidden_page(
    slot: &CopySlot,
    page: &PageRef,
    (url, ports): (&str, &[u16]),
    opened: u32,
    place: Place,
    hidden: HiddenPage,
) -> Result<AppUrl, PageRefusal> {
    let apps = slot.apps.as_ref().ok_or(PageRefusal::NotSupported)?;
    let app = AppUrl::parse("app", url, ports).map_err(|_| PageRefusal::Ended)?;
    apps.open_hidden(page.clone(), app.clone(), opened, place, hidden);
    Ok(app)
}

/// On macOS a page's media query has the scheme it was asked for in.
#[cfg(not(target_os = "linux"))]
fn desktop_is_light() -> bool {
    false
}

/// Adds to what went wrong with a page asked for in dark colours that the desktop, which its media
/// query follows, is light.
fn but_light(problem: Option<String>, is_app: bool) -> String {
    let mut said = problem.map_or_else(String::new, |problem| format!("{problem}. "));
    said.push_str("On Linux the media query follows the desktop, which is light here.");
    if !is_app {
        said.push_str(" combine.theme is dark, as you asked.");
    }
    said
}

/// The answer to the run at `copy`, if there is one.
fn answer(copy: &mut Copy, problem: Option<String>, picture: Option<Picture>) -> Option<Out> {
    let run = copy.run.take()?;
    let problem = if copy.dark && desktop_is_light() {
        Some(but_light(problem, copy.app.is_some()))
    } else {
        problem
    };
    let kept: Vec<ConsoleLine> = copy.console.lines().cloned().collect();
    let (console, console_more) = wire_console(&kept, copy.console.left_out());
    let report = PageReport {
        version: copy.version.clone(),
        loaded: copy.loaded,
        problem,
        title: copy
            .title
            .clone()
            .map(|title| cut(title, PAGE_TITLE_MAX_BYTES)),
        address: copy.address.clone(),
        console,
        console_more,
        picture: picture.as_ref().map(wire_picture),
        ..PageReport::default()
    };
    Some(Out {
        host: copy.page.host.clone(),
        session: copy.session,
        run,
        by: copy.by,
        outcome: PageOutcome::Done {
            report: Box::new(report),
        },
        jpeg: picture.map(|picture| picture.jpeg).unwrap_or_default(),
    })
}

fn wire_picture(picture: &Picture) -> PagePicture {
    PagePicture {
        width: picture.width,
        height: picture.height,
        bytes: picture.jpeg.len() as u64,
    }
}

/// The newest lines, and how many there were before them.
fn wire_console(lines: &[ConsoleLine], left_out: u64) -> (Vec<PageLine>, u64) {
    let over = lines.len().saturating_sub(PAGE_LINES_MAX);
    let kept = lines[over..].iter().map(wire_line).collect();
    (kept, left_out + over as u64)
}

fn wire_line(line: &ConsoleLine) -> PageLine {
    let level = match line.level {
        Level::Debug => "debug",
        Level::Log => "log",
        Level::Info => "info",
        Level::Warn => "warn",
        Level::Error => "error",
        Level::Refused => "refused",
    };
    let source = line
        .source
        .clone()
        .map(|source| cut(source, PAGE_LINE_MAX_BYTES / 4));
    let taken = source.as_ref().map_or(0, String::len);
    PageLine {
        level: level.to_owned(),
        text: cut(line.text.clone(), PAGE_LINE_MAX_BYTES - taken),
        source,
        line: line.line,
    }
}

/// Who asks for a run.
struct Asks {
    approved: Approved,
    session: u64,
    run: u64,
    agent: u64,
    agent_name: String,
}

/// The hosts' way to the pages the user has open and to the agents' copies of them.
#[derive(Clone)]
pub struct PageHosts {
    pub pages: HostReports,
    pub drives: Drives,
}

impl PageHosts {
    pub fn send(&self, host: &HostId, session: u64, said: FromHost) {
        self.drives.host_said(host, session, &said);
        self.pages.send(host, session, said);
    }
}

#[cfg(test)]
mod tests {
    use combine_protocol::PageRefusal::{Busy, NotApproved, NotSupported as Unsupported};
    use combine_protocol::{PanelState, ResultAnnouncement, ResultMark};

    use super::super::console::ConsoleLine;
    use super::super::engine::{Gesture, NotSupported, ViewEvent, ViewId};
    use super::super::needs::{Lines, Need, NoUse, Used};
    use super::super::results::tests::{answer, failed, list, offer};
    use super::super::sdk::{About, Act, Feed, Pick, Saves, SELECTION_MAX};
    use super::super::testing::{page, version, version_of, Call, DriveRig, Rig, LONG_TIMES};
    use super::watch::Looked;
    use super::*;

    const TEXT: &str = "<h1>one</h1>";

    fn read(target: PageTarget) -> PageTask {
        PageTask::Read {
            target,
            visible: false,
            text: true,
        }
    }

    fn picture(bytes: usize) -> Option<Picture> {
        Some(Picture {
            width: 400,
            height: 300,
            jpeg: vec![7; bytes],
        })
    }

    fn line(level: Level, text: &str) -> ConsoleLine {
        ConsoleLine {
            level,
            text: text.to_owned(),
            source: Some("app.js".to_owned()),
            line: Some(3),
        }
    }

    #[test]
    fn a_copy_is_loaded_and_its_words_and_picture_come_back() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 9, TEXT, &["api.example.com"]);
        let (view, content) = rig.fetched(0, TEXT, &["api.example.com"]);
        assert!(content.is_copy());
        assert_eq!(content.scheme, PageScheme::Dark);
        assert_eq!(content.hosts.to_list(), ["api.example.com"]);
        rig.view(0, view, ViewEvent::Title("One".to_owned()));
        let line = line(Level::Error, "x is not defined");
        rig.view(0, view, ViewEvent::Console(line));
        rig.view(
            0,
            view,
            ViewEvent::LinkPressed("https://example.com/".to_owned()),
        );
        // That it loaded goes before the texts that wait, and here nothing settles after it.
        let written = || {
            let state = rig.hosts.drives.state();
            let copy = state.copies[0].as_ref().unwrap();
            copy.console.lines().count() == 2
        };
        let until = Instant::now() + LONG_TIMES.load;
        while !written() {
            assert!(Instant::now() < until, "the lines never came");
            std::thread::sleep(Duration::from_millis(5));
        }
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(40_000));
        let (outcome, jpeg) = rig.answer(1);
        let PageOutcome::Done { report } = outcome else {
            panic!("{outcome:?}");
        };
        assert_eq!(jpeg.len(), 40_000);
        assert_eq!(report.picture.unwrap().bytes, 40_000);
        assert_eq!(report.version, version(TEXT, &["api.example.com"]));
        assert!(report.loaded);
        assert_eq!(report.problem, None);
        assert_eq!(report.title.as_deref(), Some("One"));
        let levels: Vec<&str> = report.console.iter().map(|line| &*line.level).collect();
        assert_eq!(levels, ["error", "refused"]);
        assert_eq!(report.console[0].source.as_deref(), Some("app.js"));
        assert!(report.console[1].text.contains("https://example.com/"));
    }

    /// Makes the user's Combine list the plugin's page `p`, which no tile shows, with this state and
    /// result. It selects and follows `file`.
    fn has(shown: &Rig, state: PanelState, result: Option<u64>) {
        list(shown, result.map(offer), |panel| {
            panel.state = state;
            let page = panel.page.as_mut().unwrap().plugin.as_mut().unwrap();
            page.selects = vec!["file".to_owned()];
            page.follows = vec!["file".to_owned()];
        });
    }

    fn select(shown: &Rig, value: &str, number: u64) {
        let PageRef { host, space, .. } = page("p");
        let values = BTreeMap::from([("file".to_owned(), value.to_owned())]);
        shown.service.selection(host, space, values, number);
    }

    /// The user's Combine with that page, and agents.
    fn with_plugins(state: PanelState, result: Option<u64>) -> (Rig, DriveRig) {
        let mut shown = Rig::new();
        shown.edition = Some("e1".to_owned());
        shown.connect(1);
        has(&shown, state, result);
        let mut rig = DriveRig::at(LONG_TIMES, shown.service.handle());
        rig.edition.clone_from(&shown.edition);
        (shown, rig)
    }

    fn json(text: &str) -> serde_json::Value {
        serde_json::from_str(text).unwrap()
    }

    /// The line of Combine's own that a check begins with.
    fn first_line(rig: &DriveRig, run: u64, view: ViewId) -> String {
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(1));
        let report = rig.report(run);
        assert!(report.loaded);
        assert_eq!(report.console[0].level, "info");
        report.console[0].text.clone()
    }

    /// A copy of agent 9's, checked, and what was told of the tests while that went on.
    fn watched_copy() -> (DriveRig, ViewId, mpsc::Receiver<Tests>) {
        let rig = DriveRig::new(LONG_TIMES, None);
        let (tell, told) = mpsc::channel();
        rig.hosts.drives.watched_by(move |tests| {
            let _ = tell.send(tests);
        });
        rig.ask(1, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(100));
        rig.report(1);
        (rig, view, told)
    }

    /// What was told last, once it is as `right` has it.
    fn told_of(told: &mpsc::Receiver<Tests>, right: impl Fn(&[Test]) -> bool) -> Tests {
        loop {
            let tests = told.recv_timeout(Duration::from_secs(10)).expect("told");
            if right(&tests.tests) {
                return tests;
            }
        }
    }

    #[test]
    fn no_picture_is_taken_that_nobody_asks_to_see() {
        let (rig, _, told) = watched_copy();
        let tests = told_of(&told, |tests| {
            tests
                .iter()
                .any(|test| test.doing.state == TestState::Waiting)
        });
        assert_eq!(rig.hosts.drives.tests(), tests);
        let [test] = &tests.tests[..] else {
            panic!("{tests:?}");
        };
        assert_eq!(
            (test.agent.as_str(), test.width, test.height),
            ("9", 400, 300)
        );
        assert_eq!(test.agent_name, "agent 9");
        // The agent had its own, and there is no other, however long that lasts.
        let long = Duration::from_millis(1_500);
        assert!(rig.slots[0].no_picture(long));

        // One for each time somebody asks, and none after it.
        let look = |seen: u32| {
            let (drives, id) = (rig.hosts.drives.clone(), test.id);
            std::thread::spawn(move || drives.look_at(id, seen))
        };
        let looks = look(0);
        rig.wants_picture(0)(picture(50));
        let first = looks.join().unwrap().unwrap();
        let Looked::Picture((number, jpeg)) = first.what else {
            panic!("{first:?}");
        };
        assert_eq!((number, jpeg.len()), (1, 50));
        // Who asks too early hears so at once, and nothing is taken later for it: they may be gone by then.
        let early = look(number).join().unwrap().unwrap();
        assert_eq!(early.what, Looked::Same);
        assert!(!early.again.is_zero() && early.again <= Duration::from_secs(2));
        assert!(rig.slots[0].no_picture(early.again + long));
        let looks = look(number);
        rig.wants_picture(0)(picture(50));
        assert_eq!(looks.join().unwrap().unwrap().what, Looked::Same);
    }

    #[test]
    fn who_looks_at_a_copy_that_ends_is_told_so() {
        let (rig, _, told) = watched_copy();
        let id = told_of(&told, |tests| !tests.is_empty()).tests[0].id;
        let drives = rig.hosts.drives.clone();
        let looks = std::thread::spawn(move || drives.look_at(id, 0));
        let taken = rig.wants_picture(0);
        rig.hosts.drives.agent_gone(&page("p").host, 9);
        assert_eq!(looks.join().unwrap(), Err(Over));
        drop(taken);
        told_of(&told, <[Test]>::is_empty);
        assert_eq!(rig.hosts.drives.look_at(id, 0), Err(Over));
    }

    /// Watches a copy, or none, and gives what is heard of that.
    fn watch(rig: &DriveRig, now: Option<(u32, Place)>) -> mpsc::Receiver<bool> {
        let (say, said) = mpsc::channel();
        let hears = InSight::new(move |live| {
            let _ = say.send(live);
        });
        rig.hosts.drives.watch(now, hears);
        said
    }

    /// The number of the newest wish.
    fn turn(rig: &DriveRig) -> u64 {
        rig.hosts.drives.state().turn
    }

    fn heard(said: &mpsc::Receiver<bool>) -> bool {
        said.recv_timeout(Duration::from_secs(10)).expect("heard")
    }

    #[test]
    fn a_watched_copy_is_shown_itself_until_nobody_watches() {
        let (rig, view, told) = watched_copy();
        let id = told_of(&told, |tests| !tests.is_empty()).tests[0].id;
        let place = |x: f64| Place {
            x,
            width: 200.0,
            height: 150.0,
            ..Place::default()
        };
        let is = |live: bool| move |tests: &[Test]| matches!(tests, [test] if test.live == live);
        assert!(heard(&watch(&rig, Some((id, place(1.0))))));
        assert_eq!(rig.call(0), Call::ShowLive(view, place(1.0), turn(&rig)));
        let first = turn(&rig);
        told_of(&told, is(true));
        // It is moved, and is there all the while.
        assert!(heard(&watch(&rig, Some((id, place(2.0))))));
        assert_eq!(rig.call(0), Call::ShowLive(view, place(2.0), turn(&rig)));
        assert!(turn(&rig) > first);
        let moved = told.recv_timeout(Duration::from_millis(100));
        assert!(moved.is_err(), "{moved:?}");
        // What its page says meanwhile changes nothing.
        rig.view(0, view, ViewEvent::Title("Bread".to_owned()));
        told_of(
            &told,
            |tests| matches!(tests, [test] if test.live && test.title.as_deref() == Some("Bread")),
        );
        assert_eq!(rig.slots[0].next_call(Duration::from_millis(100)), None);
        assert!(!heard(&watch(&rig, None)));
        assert_eq!(rig.call(0), Call::HideLive(turn(&rig)));
        let tests = told_of(&told, |tests| !matches!(tests, [test] if test.live));
        assert_eq!(tests.tests.len(), 1);

        // One that isn't there is watched: then this one is hidden too, and who asked hears so.
        assert!(heard(&watch(&rig, Some((id, place(1.0))))));
        assert_eq!(rig.call(0), Call::ShowLive(view, place(1.0), turn(&rig)));
        told_of(&told, is(true));
        assert!(!heard(&watch(&rig, Some((id + 1, place(1.0))))));
        assert_eq!(rig.call(0), Call::HideLive(turn(&rig)));
        told_of(&told, is(false));
    }

    #[test]
    fn what_is_left_of_a_copy_that_ended_goes_when_nobody_watches() {
        let (rig, view, told) = watched_copy();
        let id = told_of(&told, |tests| !tests.is_empty()).tests[0].id;
        assert!(heard(&watch(&rig, Some((id, Place::default())))));
        assert_eq!(
            rig.call(0),
            Call::ShowLive(view, Place::default(), turn(&rig))
        );
        rig.hosts.drives.agent_gone(&page("p").host, 9);
        told_of(&told, <[Test]>::is_empty);
        assert_eq!(rig.call(0), Call::Close(view));
        assert!(!heard(&watch(&rig, None)));
        assert_eq!(rig.call(0), Call::HideLive(turn(&rig)));
    }

    #[test]
    fn a_copy_that_is_watched_before_it_has_a_view_is_shown_once_it_has() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 9, TEXT, &[]);
        let id = rig.hosts.drives.state().copies[0].as_ref().unwrap().opened;
        let place = Place::default();
        assert!(!heard(&watch(&rig, Some((id, place)))));
        assert_eq!(rig.call(0), Call::HideLive(turn(&rig)));
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Loaded);
        // It is the same wish.
        assert_eq!(rig.call(0), Call::ShowLive(view, place, turn(&rig)));
    }

    #[test]
    fn a_page_of_combines_that_loads_anew_watches_nothing() {
        let (rig, view, told) = watched_copy();
        let drives = &rig.hosts.drives;
        let id = told_of(&told, |tests| !tests.is_empty()).tests[0].id;
        assert!(heard(&watch(&rig, Some((id, Place::default())))));
        assert!(matches!(rig.call(0), Call::ShowLive(..)));
        told_of(&told, |tests| tests[0].live);
        let before = turn(&rig);
        assert!(drives.app_loaded() > before);
        told_of(&told, |tests| !tests[0].live);
        // Nor is it shown at its next event.
        rig.view(0, view, ViewEvent::Loaded);
        assert_eq!(rig.slots[0].next_call(Duration::from_millis(200)), None);
    }

    #[test]
    fn a_copy_has_what_the_users_page_would_have() {
        let (shown, rig) = with_plugins(PanelState::Validated, Some(1));
        select(&shown, r#""a.rs""#, 1);
        rig.ask(1, 9, "one", &[]);
        // Fetched for it alone, since no tile shows the page.
        answer(&shown, 1, "[1]");
        let (view, content) = rig.fetched(0, "one", &[]);
        assert_eq!((content.saves, content.feed), (Saves::InView, Feed::Copy));
        assert_eq!(json(&content.news.1)["value"], serde_json::json!([1]));
        let selected = json(&content.selection.1);
        assert_eq!(selected["values"], serde_json::json!({"file": "a.rs"}));
        let line = first_line(&rig, 1, view);
        assert!(line.contains("call page_check again"), "{line}");
        // Newer data and another selection leave it as it was checked, and nothing more is fetched.
        has(&shown, PanelState::Validated, Some(2));
        select(&shown, r#""b.rs""#, 2);
        assert_eq!(rig.slots[0].next_call(Duration::from_millis(100)), None);
        assert!(shown.pulls.try_recv().is_err() && rig.slots[0].hears_nothing());
    }

    #[test]
    fn a_copy_waits_for_the_first_result_and_not_for_ever() {
        let (shown, rig) = with_plugins(PanelState::Fetching, None);
        rig.ask(1, 9, "one", &[]);
        assert_eq!(rig.slots[0].next_call(Duration::from_millis(100)), None);
        has(&shown, PanelState::Validated, Some(1));
        answer(&shown, 1, "[1]");
        let (view, content) = rig.fetched(0, "one", &[]);
        assert_eq!(json(&content.news.1)["value"], serde_json::json!([1]));
        first_line(&rig, 1, view);

        // One that has a result while a newer one is still made.
        let (shown, rig) = with_plugins(PanelState::Validated, None);
        let old = ResultAnnouncement {
            mark: ResultMark::Stale,
            ..offer(1)
        };
        list(&shown, Some(old), |panel| {
            panel.state = PanelState::Validated
        });
        rig.ask(1, 9, "one", &[]);
        answer(&shown, 1, "[1]");
        let (view, content) = rig.fetched(0, "one", &[]);
        assert_eq!(json(&content.news.1)["stale"], serde_json::json!(true));
        let line = first_line(&rig, 1, view);
        assert!(line.contains("is an older result"), "{line}");

        // One whose loader takes too long, and one that failed at once.
        let (_shown, rig) = with_plugins(PanelState::Fetching, None);
        rig.ask(1, 9, "one", &[]);
        let (view, content) = rig.fetched(0, "one", &[]);
        assert_eq!(json(&content.news.1)["value"], serde_json::json!(null));
        let line = first_line(&rig, 1, view);
        assert!(line.contains("no result yet"), "{line}");
        let (shown, rig) = with_plugins(PanelState::Validated, None);
        list(&shown, None, failed);
        rig.ask(1, 9, "one", &[]);
        let (view, _) = rig.fetched(0, "one", &[]);
        let line = first_line(&rig, 1, view);
        assert!(line.contains("not logged in"), "{line}");
    }

    #[test]
    fn a_copy_changes_nothing_outside() {
        let (shown, rig) = with_plugins(PanelState::Validated, Some(1));
        select(&shown, r#""a.rs""#, 1);
        rig.ask(1, 9, "one", &[]);
        answer(&shown, 1, "[1]");
        let (view, _) = rig.fetched(0, "one", &[]);
        rig.view(0, view, ViewEvent::Document(1));
        let act = |act, number: Option<u64>| {
            let gesture = number.map(|number| Gesture { number, view });
            let document = 1;
            rig.view(
                0,
                view,
                ViewEvent::Acts {
                    act,
                    document,
                    watch: 0,
                    gesture,
                },
            );
        };
        let pick = |call, key: &str, value: Option<&str>| {
            let (key, value) = (key.to_owned(), value.map(str::to_owned));
            let pick = Pick { key, value };
            Act::Select { call, pick }
        };
        let refused = |call: u64, code: &str| match rig.call(0) {
            Call::Answer(to, of, Err(why)) => assert_eq!((to, of, why.code), (view, call, code)),
            other => panic!("{code}: {other:?}"),
        };
        let selected = |call: u64| match rig.call(0) {
            Call::Answer(_, of, Ok(Some(now))) if of == call => json(&now)["values"].take(),
            other => panic!("{other:?}"),
        };
        act(pick(1, "file", Some("1")), None);
        refused(1, "no_gesture");
        act(pick(2, "team", Some("1")), Some(1));
        refused(2, "not_declared");
        let long = format!("\"{}\"", "x".repeat(SELECTION_MAX - 1));
        act(pick(3, "file", Some(&long)), Some(1));
        refused(3, "too_large");
        act(pick(4, "file", Some(r#""b.rs""#)), Some(1));
        assert_eq!(selected(4), serde_json::json!({"file": "b.rs"}));
        act(pick(5, "file", None), Some(1));
        assert_eq!(selected(5), serde_json::json!({"file": null}));
        act(Act::Refresh, Some(1));
        let (label, text) = ("save".to_owned(), "calls".to_owned());
        let about = About { label, text };
        act(Act::Ask { call: 6, about }, Some(1));
        refused(6, "copy");

        first_line(&rig, 1, view);
        assert!(shown.calls_nothing() && shown.no_data());
        assert!(shown.events.try_recv().is_err() && shown.refreshes.try_recv().is_err());

        // The next copy in its place starts with what the user has selected.
        rig.ask(2, 9, "one", &[]);
        assert_eq!(rig.call(0), Call::Close(view));
        answer(&shown, 1, "[1]");
        let (_, content) = rig.listed(0, "one", &[]);
        let now = json(&content.selection.1);
        assert_eq!(now["values"], serde_json::json!({"file": "a.rs"}));
    }

    /// The same files, but another install than the one the host lets the agent use.
    #[test]
    fn a_page_of_another_edition_is_not_used() {
        let mut rig = Rig::new();
        rig.shown_plugins("one", "e1");
        let pages = rig.service.handle();
        let uses = |edition: &str| {
            let record = Record {
                key: "key".to_owned(),
                edition: Some(edition.to_owned()),
            };
            let hosts = Sites::default();
            let approved = Approved::Page { record, hosts };
            let hold = Arc::new(Hold::default());
            let agent = Some(("an agent".to_owned(), Duration::ZERO));
            let used = pages.use_page(page("p"), approved, Arc::clone(&hold), agent);
            let used = used.recv_timeout(Duration::from_secs(10)).unwrap();
            pages.unuse(page("p"), hold);
            used.map(|_| ())
        };
        assert_eq!(uses("e2"), Err(NoUse::NotApproved));
        assert_eq!(uses("e1"), Ok(()));
    }

    #[test]
    fn what_a_copy_would_ask_about_is_told() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        let (label, text) = ("save".to_owned(), "calls".to_owned());
        let about = About { label, text };
        let act = Act::Ask { call: 1, about };
        let gesture = Some(Gesture { number: 1, view });
        let document = 1;
        let acts = ViewEvent::Acts {
            act,
            document,
            watch: 0,
            gesture,
        };
        rig.view(0, view, ViewEvent::Document(1));
        rig.view(0, view, acts);
        let Call::Answer(to, 1, Err(why)) = rig.call(0) else {
            panic!("no refusal");
        };
        assert_eq!((to, why.code), (view, "copy"));
        assert!(why.text.contains(r#""save""#), "{}", why.text);
    }

    #[test]
    fn the_desktops_colours_are_told_after_what_went_wrong() {
        let light = "On Linux the media query follows the desktop, which is light here.";
        let theme = "combine.theme is dark, as you asked.";
        assert_eq!(but_light(None, false), format!("{light} {theme}"));
        assert_eq!(but_light(None, true), light);
        let crashed = but_light(Some("the page crashed".to_owned()), false);
        assert_eq!(crashed, format!("the page crashed. {light} {theme}"));
    }

    #[test]
    fn steps_need_a_page_to_do_them_in() {
        let rig = DriveRig::new(LONG_TIMES, None);
        let ask = |run, agent, target| {
            let what = read(target);
            rig.ask_for(what, run, agent, TEXT, &[]);
            match rig.answer(run).0 {
                PageOutcome::Refused { why } => why,
                other @ PageOutcome::Done { .. } => panic!("{other:?}"),
            }
        };
        assert_eq!(ask(1, 9, PageTarget::Test), PageRefusal::NoCopy);
        assert_eq!(ask(2, 9, PageTarget::Shown), PageRefusal::NotShown);
        // While the copy is loaded for a check it does nothing else, and it is that agent's only.
        rig.ask(3, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        assert_eq!(ask(4, 9, PageTarget::Test), Busy);
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(1));
        rig.report(3);
        assert_eq!(ask(5, 8, PageTarget::Test), PageRefusal::NoCopy);
        // The user stopped an agent: none comes back at once.
        rig.hosts.drives.stop_shown(&page("p"));
        assert_eq!(ask(6, 9, PageTarget::Shown), PageRefusal::UserTookOver);
    }

    /// The agent's run and what the app is told of a page come on ways of their own.
    #[test]
    fn a_page_that_may_do_more_than_the_run_is_not_used() {
        let mut rig = Rig::new();
        let hosts = ["a.example.com", "b.example.com"];
        rig.shown(TEXT, &hosts);
        let pages = rig.service.handle();
        let uses = |key: &str, hosts: &[&str]| {
            let hosts: Vec<String> = hosts.iter().map(|host| (*host).to_owned()).collect();
            let key = key.to_owned();
            let approved = Approved::Page {
                record: Record { key, edition: None },
                hosts: Sites::parse(&hosts).unwrap(),
            };
            let hold = Arc::new(Hold::default());
            let agent = Some(("an agent".to_owned(), Duration::ZERO));
            let used = pages.use_page(page("p"), approved, Arc::clone(&hold), agent);
            let used = used.recv_timeout(Duration::from_secs(10)).unwrap();
            pages.unuse(page("p"), hold);
            used.map(|_| ())
        };
        // The host took one of its sites back, or has another page there, and the app still shows
        // what was approved before.
        let no = Err(NoUse::NotApproved);
        assert_eq!(uses("key", &["a.example.com"]), no);
        assert_eq!(uses("another", &hosts), no);
        assert_eq!(uses("key", &hosts), Ok(()));
        assert_eq!(
            uses("key", &["a.example.com", "b.example.com", "c.example.com"]),
            Ok(())
        );
    }

    #[test]
    fn a_page_the_user_is_in_is_left_alone_for_a_while() {
        let mut rig = Rig::new();
        let view = rig.shown(TEXT, &[]);
        let pages = rig.service.handle();
        let uses = |leave_alone, hold: &Arc<Hold>, shown: bool| {
            let key = "key".to_owned();
            let approved = Approved::Page {
                record: Record { key, edition: None },
                hosts: Sites::default(),
            };
            let agent = shown.then(|| ("an agent".to_owned(), leave_alone));
            let used = pages.use_page(page("p"), approved, Arc::clone(hold), agent);
            let used = used.recv_timeout(Duration::from_secs(10)).unwrap();
            used.map(|_| ())
        };
        let (long, hold) = (Duration::from_secs(60), Arc::new(Hold::default()));
        assert_eq!(uses(long, &hold, true), Ok(()));
        pages.unuse(page("p"), hold);
        // Between two calls, when nobody holds it.
        rig.view(view, ViewEvent::UserIn);
        let hold = Arc::new(Hold::default());
        assert_eq!(uses(long, &hold, true), Err(NoUse::UserTookOver));
        // It is over again; and a click that comes in as the agent takes the page ends it.
        assert_eq!(uses(Duration::ZERO, &hold, true), Ok(()));
        rig.view(view, ViewEvent::UserIn);
        assert_eq!(
            hold.wait(Duration::from_secs(10)),
            Err(HoldEnd::UserTookOver)
        );
    }

    #[test]
    fn an_app_without_a_service_for_it_is_refused_and_the_users_tab_always() {
        let rig = DriveRig::new(LONG_TIMES, None);
        let check = PageTask::Check {
            width: 400,
            height: 300,
            scheme: PageScheme::Dark,
        };
        let (target, steps) = (PageTarget::Shown, Vec::new());
        let shown = PageTask::Act { target, steps };
        for (run, what) in [(1, check), (2, shown)] {
            let driven = DrivenPage::App {
                url: "http://localhost:3000/".to_owned(),
                ports: Vec::new(),
                path: None,
            };
            rig.ask_of(driven, what, run, 9);
            assert_eq!(rig.refused(run), PageRefusal::NotSupported);
        }
        // Its place is free for the next.
        rig.ask(3, 8, TEXT, &[]);
        rig.fetched(0, TEXT, &[]);
    }

    #[test]
    fn each_agent_has_one_copy_and_an_app_has_two() {
        let rig = DriveRig::new(LONG_TIMES, None);
        let (first, second, third) = (11, 12, 13);
        rig.ask(1, first, TEXT, &[]);
        let (old, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, old, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(1));
        rig.report(1);
        // Its next check is a new page in the place of the old one, with nothing of it.
        rig.ask(2, first, TEXT, &[]);
        rig.closes(0, old);
        let (new, _) = rig.listed(0, TEXT, &[]);
        assert_ne!(old, new);

        rig.ask(3, second, TEXT, &[]);
        let (other, _) = rig.fetched(1, TEXT, &[]);
        rig.ask(4, third, TEXT, &[]);
        assert_eq!(rig.refused(4), Busy);
        // An agent that leaves makes room.
        rig.hosts.drives.agent_gone(&page("p").host, second);
        rig.closes(1, other);
        rig.ask(5, third, TEXT, &[]);
        let (view, _) = rig.listed(1, TEXT, &[]);
        rig.view(1, view, ViewEvent::Loaded);
        rig.wants_picture(1)(picture(1));
        assert!(rig.report(5).loaded);
        assert!(rig.told_nothing());
    }

    /// What takes the page back, whatever its copy is at.
    #[test]
    fn a_page_that_may_not_run_any_more_ends_its_copy_at_once() {
        let took_back: [fn(&DriveRig); 3] = [
            |rig| rig.changed(&version(TEXT, &["a.example.com"]), false, "key"),
            // Another page in its place.
            |rig| rig.changed(&version(TEXT, &["a.example.com"]), true, "another"),
            |rig| rig.changed(&version("two", &["a.example.com"]), false, "key"),
        ];
        for (at, take_back) in took_back.iter().enumerate() {
            for loaded in [false, true] {
                let rig = DriveRig::new(LONG_TIMES, None);
                rig.ask(1, 9, TEXT, &["a.example.com"]);
                let (view, _) = rig.fetched(0, TEXT, &["a.example.com"]);
                if loaded {
                    rig.view(0, view, ViewEvent::Loaded);
                    drop(rig.wants_picture(0));
                }
                take_back(&rig);
                assert_eq!(rig.refused(1), NotApproved, "{at} {loaded}");
                rig.closes(0, view);
            }
        }
        // Before anything of it came.
        for (allowed, key) in [(false, "key"), (true, "another")] {
            let rig = DriveRig::new(LONG_TIMES, None);
            rig.ask(1, 9, TEXT, &[]);
            rig.changed(&version(TEXT, &[]), allowed, key);
            assert_eq!(rig.refused(1), NotApproved, "{key}");
        }
    }

    /// Its agent checked one version and takes its steps in that one. The daemon's answers say that
    /// there is a newer one.
    #[test]
    fn a_copy_stays_the_version_that_was_checked() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 7, "one", &[]);
        let (view, content) = rig.fetched(0, "one", &[]);
        assert_eq!(content.saves, super::super::sdk::Saves::InView);
        assert!(content.store.is_none());
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(None);
        assert_eq!(rig.report(1).version, version("one", &[]));
        rig.changed(&version("two", &[]), true, "key");
        rig.files(0, "two", &[]);
        let nothing = rig.slots[0].next_call(Duration::from_secs(2));
        assert_eq!(nothing, None, "the copy was loaded anew");
        assert!(rig.told_nothing());
    }

    #[test]
    fn an_idle_copy_ends_with_its_approval_its_host_and_its_time() {
        let idle = |times: Times| {
            let rig = DriveRig::new(times, None);
            rig.ask(1, 9, TEXT, &[]);
            let (view, _) = rig.fetched(0, TEXT, &[]);
            rig.view(0, view, ViewEvent::Loaded);
            rig.wants_picture(0)(picture(1));
            rig.report(1);
            (rig, view)
        };
        let (rig, view) = idle(LONG_TIMES);
        rig.changed(&version(TEXT, &[]), false, "key");
        rig.closes(0, view);
        let (rig, view) = idle(LONG_TIMES);
        // An earlier connection's end is not this one's.
        let host = page("p").host;
        rig.hosts.send(&host, 0, FromHost::Disconnected);
        rig.hosts.send(&host, 1, FromHost::Disconnected);
        rig.closes(0, view);
        assert!(rig.told_nothing());
        let (rig, view) = idle(Times {
            idle: Duration::from_millis(30),
            ..LONG_TIMES
        });
        rig.closes(0, view);
        assert!(rig.told_nothing());
    }

    #[test]
    fn a_hidden_page_that_holds_ports_goes_sooner() {
        struct Ports(bool);
        impl DriveLink for Ports {
            fn part(&self, _: &HostId, _: u64, _: PagePart) -> bool {
                true
            }

            fn driven(&self, _: &HostId, _: u64, _: PageDriven) {}
            fn opens_ports(&self, host: &HostId) -> bool {
                assert_eq!(*host, page("p").host);
                self.0
            }
        }
        let rig = DriveRig::new(Times::default(), None);
        let app = AppUrl::parse("Shop", "http://localhost:3000/", &[]).unwrap();
        let stays = |app: Option<AppUrl>, ports| {
            let now = Instant::now();
            let copy = Copy {
                session: 1,
                agent: 9,
                page: page("p"),
                dark: false,
                app,
                address: None,
                opened: 1,
                run: None,
                by: now,
                place: Place::default(),
                work: None,
                stage: Stage::Loading(now),
                loaded: true,
                version: String::new(),
                hangs: false,
                title: None,
                console: Console::default(),
                terminal: None,
                agent_name: String::new(),
                glance: Glance::new(),
            };
            let until = rig.hosts.drives.idle(&copy, &Ports(ports)).until();
            // To the minute: the rest is what this took.
            until.duration_since(now).as_secs() / 60
        };
        assert_eq!(stays(Some(app.clone()), true), 2);
        // On this computer nothing listens for an app, and for a panel's page nowhere.
        assert_eq!(stays(Some(app), false), 10);
        assert_eq!(stays(None, true), 10);
        assert_eq!(stays(None, false), 10);
    }

    #[test]
    fn a_run_nobody_waits_for_ends_without_an_answer() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.hosts.drives.stop_run(&page("p").host, 2);
        rig.hosts.drives.stop_run(&page("p").host, 1);
        rig.closes(0, view);
        assert!(rig.told_nothing());
    }

    #[test]
    fn a_page_that_fails_is_told_with_what_it_said_before() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.ask(1, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Console(line(Level::Log, "last words")));
        rig.view(0, view, ViewEvent::Crashed);
        let report = rig.report(1);
        assert!(!report.loaded);
        assert_eq!(report.problem.as_deref(), Some("the page crashed"));
        assert_eq!(report.console[0].text, "last words");
        assert_eq!(report.picture, None);

        let rig = DriveRig::new(LONG_TIMES, Some(NotSupported::Platform));
        rig.ask(1, 9, TEXT, &[]);
        assert_eq!(rig.refused(1), Unsupported);
    }

    #[test]
    fn a_page_that_takes_too_long_is_shown_as_it_is() {
        let short = Duration::from_millis(30);
        let rig = DriveRig::new(
            Times {
                load: Duration::from_millis(500),
                ..LONG_TIMES
            },
            None,
        );
        rig.ask(1, 9, TEXT, &[]);
        rig.fetched(0, TEXT, &[]);
        rig.wants_picture(0)(picture(1));
        let report = rig.report(1);
        assert!(!report.loaded);
        assert!(report.problem.unwrap().contains("hadn't finished loading"));
        assert!(report.picture.is_some());

        // One that never draws, as a script that never ends has it.
        let rig = DriveRig::new(
            Times {
                picture: short,
                ..LONG_TIMES
            },
            None,
        );
        rig.ask(1, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Loaded);
        rig.view(0, view, ViewEvent::Hangs(true));
        let late = rig.wants_picture(0);
        let report = rig.report(1);
        assert!(!report.loaded);
        assert!(report.problem.is_some());
        rig.closes(0, view);
        late(picture(1));
        assert!(rig.told_nothing());
    }

    #[test]
    fn after_the_end_nothing_answers_and_nothing_breaks() {
        let rig = DriveRig::new(LONG_TIMES, None);
        rig.hosts.drives.stop();
        rig.ask(1, 9, TEXT, &[]);
        assert!(rig.told_nothing());
    }

    #[test]
    fn without_slots_every_run_is_refused() {
        let rig = DriveRig::without_slots();
        rig.ask(1, 9, TEXT, &[]);
        assert_eq!(rig.refused(1), Unsupported);
        let target = PageTarget::Test;
        rig.ask_for(read(target), 2, 9, TEXT, &[]);
        assert_eq!(rig.refused(2), PageRefusal::NoCopy);
    }

    #[test]
    fn a_run_is_over_before_the_daemon_gives_it_up() {
        let times = Times::default();
        let steps = times.steps + super::super::steps::ANSWERS_WITHIN;
        let said = super::super::needs::LINES_WAIT;
        // The steps, the last of which may wait for an answer that never comes; then the picture.
        let most = steps + times.settle + times.picture + said;
        let check = times.load + times.settle + times.picture;
        // What is left is for the way of the answer to the host, which ends in time by itself.
        let sent = Duration::from_secs(3);
        assert!(most.max(check) + sent < times.all, "{most:?} {check:?}");
        assert!(times.all < combined::mcp_server::PAGE_WAIT);
        assert!(times.shown < times.steps);
    }

    /// The host reads eight files at a time, and answers also for a copy that is gone.
    #[test]
    fn a_copy_that_ends_in_the_middle_of_its_files_blocks_no_other() {
        let rig = DriveRig::new(LONG_TIMES, None);
        let texts: Vec<String> = (0..10).map(|at| format!("file {at}")).collect();
        let host = page("p").host;
        let more = texts.iter().enumerate();
        let more = more.map(|(at, text)| (format!("{at}.txt"), &**text));
        let index = ("index.html".to_owned(), "ten files");
        let files: Vec<(String, &str)> = std::iter::once(index).chain(more).collect();
        rig.ask_with(1, 9, version_of(&[], &files));
        let asked = rig.lists(0, &files);
        assert_eq!(asked.len(), super::super::fetch::READS_MAX);
        rig.hosts.drives.agent_gone(&host, 9);
        // Each answer comes when nobody has the slot, or a hidden page does.
        for request in asked {
            rig.data(request, "whatever");
        }
        rig.ask(2, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(1));
        assert!(rig.report(2).loaded);
    }

    #[test]
    fn no_hidden_page_gets_a_port_that_the_users_tab_wants() {
        let rig = DriveRig::new(LONG_TIMES, None);
        let app = |ports: &[u16]| AppUrl::parse("Shop", "http://localhost:3000/", ports).unwrap();
        let ask = |run, ports: &[u16]| {
            let driven = DrivenPage::App {
                url: app(&[]).url,
                ports: ports.to_vec(),
                path: None,
            };
            let what = PageTask::Check {
                width: 400,
                height: 300,
                scheme: PageScheme::Light,
            };
            rig.ask_of(driven, what, run, 9);
            rig.refused(run)
        };
        let drives = &rig.hosts.drives;
        let (own, other) = (page("p").host, HostId("another".to_owned()));
        // This rig has no service for apps, which is what every ask hears that may go on.
        assert_eq!(ask(1, &[]), Unsupported);
        let api = AppUrl::parse("Api", "http://localhost:4000/", &[]).unwrap();
        drives.tab_opened(1, &other, &api);
        assert_eq!(ask(2, &[]), Unsupported);
        assert_eq!(ask(3, &[4000]), PageRefusal::UserHasPort);
        // It asks again and again; the tab still waits for the port, and so on.
        drives.tab_opened(2, &other, &app(&[]));
        for run in 4..7 {
            assert_eq!(ask(run, &[]), PageRefusal::UserHasPort);
        }
        drives.tab_closed(2);
        assert_eq!(ask(7, &[]), Unsupported);
        // A tab of the same host shares its ports.
        drives.tab_opened(3, &own, &app(&[]));
        assert_eq!(ask(8, &[]), Unsupported);
        drives.tab_opened(4, &other, &app(&[]));
        // The host knows the agent's copy by its last check alone, so none before it stays.
        rig.ask(9, 9, TEXT, &[]);
        let (view, _) = rig.fetched(0, TEXT, &[]);
        rig.view(0, view, ViewEvent::Loaded);
        rig.wants_picture(0)(picture(1));
        rig.report(9);
        assert_eq!(ask(10, &[]), PageRefusal::UserHasPort);
        rig.closes(0, view);
        let target = PageTarget::Test;
        rig.ask_for(read(target), 11, 9, TEXT, &[]);
        assert_eq!(rig.refused(11), PageRefusal::NoCopy);
    }

    /// A page the user has open that says this of each use, and does nothing.
    fn shown(uses: impl Fn(usize) -> Result<Used, NoUse> + Send + Sync + 'static) -> PagesHandle {
        let asked = std::sync::atomic::AtomicUsize::new(0);
        PagesHandle::new(move |need| match need {
            Need::Use(wish) => {
                let before = asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = wish.answer.send(uses(before));
            }
            Need::Lines(_, _, _, answer) => {
                let _ = answer.send(Lines::default());
            }
            Need::Picture(_, taken) => taken(picture(1)),
            _ => {}
        })
    }

    #[test]
    fn steps_wait_for_a_page_that_loads_and_say_whether_it_had() {
        let used = |loaded| Used {
            view: super::super::engine::ViewId(1),
            version: "v".to_owned(),
            loaded,
            said: 0,
        };
        let act = || PageTask::Act {
            target: PageTarget::Shown,
            steps: Vec::new(),
        };
        for loaded in [true, false] {
            let pages = shown(move |before| match before {
                0..3 => Err(NoUse::Loading),
                _ => Ok(used(loaded)),
            });
            let rig = DriveRig::at(LONG_TIMES, pages);
            rig.ask_for(act(), 1, 9, TEXT, &[]);
            let report = rig.report(1);
            assert_eq!((report.loaded, report.steps_done), (loaded, Some(0)));
        }
        // One that never is, and one whose run ends meanwhile.
        let never = || shown(|_| Err(NoUse::Loading));
        let times = Times {
            shown: Duration::from_millis(300),
            ..LONG_TIMES
        };
        let rig = DriveRig::at(times, never());
        let began = Instant::now();
        rig.ask_for(act(), 1, 9, TEXT, &[]);
        assert_eq!(rig.refused(1), PageRefusal::NotShown);
        assert!(began.elapsed() >= times.shown);
        let rig = DriveRig::at(LONG_TIMES, never());
        rig.ask_for(act(), 1, 9, TEXT, &[]);
        rig.hosts.drives.stop_run(&page("p").host, 1);
        assert!(rig.told_nothing());
    }
}

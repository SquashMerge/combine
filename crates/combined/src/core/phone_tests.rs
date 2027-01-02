//! The one simulated iPhone that this host's agents may have at a time (SPEC.md, The helper for test
//! apps): whose it is, what it does, and when there is room for the next. Pure: the caller does what
//! [`PhoneDo`] says and tells what came of it.

use combine_protocol::{TryAnswer, TryAsk, TryFailure, TryMissing, TrySaid, TryStep};

use super::ConnectionId;
use crate::model::{Millis, SpaceId};
use crate::ports::{FromHelper, Swept};

/// How long a tool waits. Some agents give up on one after a minute.
const WAIT: u64 = 50_000;
/// How long a helper has for its first word.
const HELLO: u64 = 20_000;
/// The longest a helper takes for one request: the first start of a phone has ten minutes of its own.
const ANSWER: u64 = 15 * 60_000;
/// The longest a helper takes to clean up.
const ENDING: u64 = 20 * 60_000;
/// How long a result waits for an agent that was told to ask again.
const KEPT: u64 = 2 * 60_000;
/// The next sweep while something is left, and the soonest one when somebody asks for a phone.
const SWEEP_AGAIN: u64 = 10 * 60_000;
const SWEEP_SOONEST: u64 = 10_000;
/// How `combine-try` ends when it can't be used as it was called: a path that Apple's programs can't take.
const UNFIT: i32 = 2;

/// An app that may be tested, as the space's settings have it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestApp {
    pub name: String,
    /// The `.app` on this host, as an absolute path.
    pub path: String,
    pub model: Option<String>,
}

/// What a tool gets.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneDone {
    Checked(PhoneLook),
    Read(PhoneLook),
    /// It isn't done yet: the same call again goes on with it.
    Working(PhoneWork),
    Stopped,
    Ending,
}

/// What takes long.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PhoneWork {
    Making,
    Starting,
    Opening,
    Reading,
}

/// The app in its phone.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PhoneLook {
    pub model: String,
    pub system: String,
    pub bundle: String,
    pub built_at: u64,
    pub sha256: String,
    pub app_running: bool,
    /// None when it couldn't be taken.
    pub picture: Option<PhonePicture>,
    /// What the app printed since the last look, and whether there is more.
    pub printed: String,
    pub more: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PhonePicture {
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// Why a tool did nothing, or didn't finish.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneError {
    /// Somebody else has the phone. Never of whom.
    Busy,
    /// An earlier phone isn't deleted yet.
    StillDeleting,
    /// The agent has no test, and why its last one ended.
    UnknownTest(Option<String>),
    /// The test has no app open.
    NoAppOpen,
    /// The test's phone is another model, this one.
    OtherModel(String),
    Missing {
        what: TryMissing,
        say: String,
    },
    Failed {
        code: TryFailure,
        say: String,
        printed: Option<String>,
    },
    NotApproved,
    /// The test ended meanwhile.
    Ended(String),
    NoHelper,
    OtherVersion,
    /// The path of the user's home folder has a letter that Apple's programs can't take.
    UnfitPath,
}

pub type PhoneEnd = Result<PhoneDone, PhoneError>;

/// What the caller has to do, in this order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PhoneDo {
    /// Start a helper. What it says comes back with this number.
    Start(u64),
    Ask(u64, u64, TryAsk),
    /// Close its socket.
    Leave(u64),
    Kill(u64),
    Sweep,
    Answer(ConnectionId, PhoneEnd),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Wanted {
    Check(TestApp),
    Read,
    Stop,
}

/// A tool that waits.
#[derive(Debug)]
struct Call {
    wanted: Wanted,
    until: Millis,
}

/// A `check` that waits for room.
#[derive(Debug)]
struct Early {
    agent: ConnectionId,
    space: SpaceId,
    app: TestApp,
    until: Millis,
}

#[derive(Debug)]
enum Place {
    Free,
    /// Something is or may be there that no helper of this daemon looks after.
    Left {
        sweeping: bool,
        swept_at: Option<Millis>,
    },
    Taken(Box<Test>),
}

#[derive(Debug)]
struct Test {
    helper: u64,
    agent: ConnectionId,
    space: SpaceId,
    /// The app that is open, or is to be.
    app: TestApp,
    phase: Phase,
    /// What the helper is at.
    asked: Option<Asked>,
    call: Option<Call>,
    /// A result whose tool had stopped waiting.
    kept: Option<Kept>,
    phone: Option<(String, String)>,
    look: Option<PhoneLook>,
    /// Where the next look at what the app printed begins.
    printed_to: u64,
    /// Why it ends.
    why: Option<PhoneError>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Phase {
    Hello { until: Millis },
    Live,
    Ending { until: Millis },
}

#[derive(Debug)]
struct Asked {
    id: u64,
    part: Part,
    /// What a tool is told that can't wait for it.
    work: PhoneWork,
    until: Millis,
    /// Whether it is part of a `check`.
    checks: bool,
}

/// A `check` is Start where there is no phone yet, Open, Picture, Jpeg, Log; a `read` begins at Picture.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Part {
    Start,
    Open,
    Picture,
    /// The picture's answer came, and its bytes come next.
    Jpeg(u32, u32),
    Log,
}

#[derive(Debug)]
struct Kept {
    checks: bool,
    path: String,
    end: PhoneEnd,
    until: Millis,
}

/// The host's place for a phone.
#[derive(Debug)]
pub struct PhoneTests {
    /// The daemon's, which its helper must have too.
    version: String,
    place: Place,
    early: Vec<Early>,
    /// The agent whose test ended by itself last, and why.
    ended: Option<(ConnectionId, String)>,
    next: u64,
    out: Vec<PhoneDo>,
}

fn later(now: Millis, by: u64) -> Millis {
    Millis(now.0.saturating_add(by))
}

fn words(why: &PhoneError) -> String {
    match why {
        PhoneError::Ended(why) => why.clone(),
        PhoneError::NotApproved => "the user's approval of the app was withdrawn".to_owned(),
        _ => "its helper couldn't be used".to_owned(),
    }
}

impl PhoneTests {
    /// Nobody knows yet what an earlier daemon left: [`PhoneTests::begin`] asks.
    pub fn new(version: &str) -> PhoneTests {
        PhoneTests {
            version: version.to_owned(),
            place: Place::Left {
                sweeping: false,
                swept_at: None,
            },
            early: Vec::new(),
            ended: None,
            next: 0,
            out: Vec::new(),
        }
    }

    /// What is to be done since the last time.
    pub fn take(&mut self) -> Vec<PhoneDo> {
        std::mem::take(&mut self.out)
    }

    /// The daemon has started.
    pub fn begin(&mut self) {
        self.sweep();
    }

    fn number(&mut self) -> u64 {
        self.next += 1;
        self.next
    }

    fn answer(&mut self, agent: ConnectionId, end: PhoneEnd) {
        self.out.push(PhoneDo::Answer(agent, end));
    }

    fn sweep(&mut self) {
        if let Place::Left { sweeping, .. } = &mut self.place {
            if !std::mem::replace(sweeping, true) {
                self.out.push(PhoneDo::Sweep);
            }
        }
    }

    /// The newest build of `app`, in the agent's phone or a new one.
    pub fn check(&mut self, agent: ConnectionId, space: &SpaceId, app: TestApp, now: Millis) {
        let early = Early {
            agent,
            space: space.clone(),
            app,
            until: later(now, WAIT),
        };
        match &mut self.place {
            Place::Free => self.start(early, now),
            Place::Left { swept_at, .. } => {
                // A call that outlived its helper may be over by now.
                let is_due = swept_at.is_none_or(|at| now >= later(at, SWEEP_SOONEST));
                if is_due {
                    self.sweep();
                }
                if matches!(self.place, Place::Left { sweeping: true, .. }) {
                    self.early.push(early);
                } else {
                    self.answer(agent, Err(PhoneError::StillDeleting));
                }
            }
            Place::Taken(test) if test.agent != agent => {
                self.answer(agent, Err(PhoneError::Busy));
            }
            Place::Taken(test) if matches!(test.phase, Phase::Ending { .. }) => {
                self.early.push(early);
            }
            Place::Taken(test) => {
                test.call = Some(Call {
                    wanted: Wanted::Check(early.app),
                    until: early.until,
                });
                self.serve(now);
            }
        }
    }

    /// The agent's own test that isn't ending, or the answer that it has none.
    fn own(&mut self, agent: ConnectionId) -> Option<&mut Test> {
        let is_own = matches!(&self.place, Place::Taken(test) if test.agent == agent);
        if !is_own {
            let ended = self.ended.as_ref().filter(|(of, _)| *of == agent);
            let why = ended.map(|(_, why)| why.clone());
            self.answer(agent, Err(PhoneError::UnknownTest(why)));
            return None;
        }
        match &mut self.place {
            Place::Taken(test) => Some(test),
            _ => None,
        }
    }

    /// A new picture, and what the app printed.
    pub fn read(&mut self, agent: ConnectionId, now: Millis) {
        let Some(test) = self.own(agent) else { return };
        if matches!(test.phase, Phase::Ending { .. }) {
            let why = test.why.as_ref().map(words);
            return self.answer(agent, Err(PhoneError::UnknownTest(why)));
        }
        test.call = Some(Call {
            wanted: Wanted::Read,
            until: later(now, WAIT),
        });
        self.serve(now);
    }

    pub fn stop(&mut self, agent: ConnectionId, now: Millis) {
        let Some(test) = self.own(agent) else { return };
        test.call = Some(Call {
            wanted: Wanted::Stop,
            until: later(now, WAIT),
        });
        self.end(now);
    }

    /// The agent waits no more for its call. What it asked for goes on.
    pub fn forget_call(&mut self, agent: ConnectionId) {
        self.early.retain(|early| early.agent != agent);
        if let Place::Taken(test) = &mut self.place {
            if test.agent == agent {
                test.call = None;
            }
        }
    }

    pub fn agent_gone(&mut self, agent: ConnectionId, now: Millis) {
        self.forget_call(agent);
        self.ended.take_if(|(of, _)| *of == agent);
        if matches!(&self.place, Place::Taken(test) if test.agent == agent) {
            self.end(now);
        }
    }

    /// Ends what may not go on: `is_allowed` says whether the user lets an app be tested in a space.
    pub fn apps_changed(&mut self, is_allowed: impl Fn(&SpaceId, &TestApp) -> bool, now: Millis) {
        let (stay, go): (Vec<_>, Vec<_>) = std::mem::take(&mut self.early)
            .into_iter()
            .partition(|early| is_allowed(&early.space, &early.app));
        self.early = stay;
        for early in go {
            self.answer(early.agent, Err(PhoneError::NotApproved));
        }
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let asked = test.call.as_ref().and_then(|call| match &call.wanted {
            Wanted::Check(app) => Some(app),
            _ => None,
        });
        let is_over = !is_allowed(&test.space, &test.app);
        if is_over || asked.is_some_and(|app| !is_allowed(&test.space, app)) {
            self.fail(PhoneError::NotApproved, now);
        }
    }

    /// A helper of this number couldn't be started.
    pub fn not_started(&mut self, helper: u64) {
        let Some(test) = self.test(helper) else {
            return;
        };
        let (agent, call) = (test.agent, test.call.take());
        self.place = Place::Free;
        if call.is_some() {
            self.answer(agent, Err(PhoneError::NoHelper));
        }
        for early in std::mem::take(&mut self.early) {
            self.answer(early.agent, Err(PhoneError::NoHelper));
        }
    }

    fn test(&mut self, helper: u64) -> Option<&mut Test> {
        match &mut self.place {
            Place::Taken(test) if test.helper == helper => Some(test),
            _ => None,
        }
    }

    fn start(&mut self, early: Early, now: Millis) {
        let helper = self.number();
        self.ended.take_if(|(of, _)| *of == early.agent);
        self.place = Place::Taken(Box::new(Test {
            helper,
            agent: early.agent,
            space: early.space,
            app: early.app.clone(),
            phase: Phase::Hello {
                until: later(now, HELLO),
            },
            asked: None,
            call: Some(Call {
                wanted: Wanted::Check(early.app),
                until: early.until,
            }),
            kept: None,
            phone: None,
            look: None,
            printed_to: 0,
            why: None,
        }));
        self.out.push(PhoneDo::Start(helper));
    }

    /// Gives the free place to who waited first.
    fn next_early(&mut self, now: Millis) {
        let mut early = std::mem::take(&mut self.early).into_iter();
        if let Some(first) = early.next() {
            self.start(first, now);
        }
        for other in early {
            self.answer(other.agent, Err(PhoneError::Busy));
        }
    }

    fn ask(&mut self, part: Part, work: PhoneWork, checks: bool, ask: TryAsk, now: Millis) {
        let id = self.number();
        if let Place::Taken(test) = &mut self.place {
            test.asked = Some(Asked {
                id,
                part,
                work,
                until: later(now, ANSWER),
                checks,
            });
            self.out.push(PhoneDo::Ask(test.helper, id, ask));
        }
    }

    /// Goes on with what the agent waits for, when the helper has nothing to do.
    fn serve(&mut self, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        if test.phase != Phase::Live || test.asked.is_some() {
            return;
        }
        let Some(call) = &test.call else { return };
        let agent = test.agent;
        let kept = test.kept.take().filter(|kept| now < kept.until);
        match call.wanted.clone() {
            Wanted::Stop => {}
            Wanted::Check(app) => {
                if let Some(kept) = kept.filter(|kept| kept.checks && kept.path == app.path) {
                    test.call = None;
                    return self.answer(agent, kept.end);
                }
                let has = test.phone.as_ref().map(|(model, _)| model.clone());
                if has.is_some() && app.model.is_some() && app.model != has {
                    test.call = None;
                    let has = has.unwrap_or_default();
                    return self.answer(agent, Err(PhoneError::OtherModel(has)));
                }
                let path = app.path.clone();
                test.app = app;
                test.look = None;
                let ask = TryAsk::Open {
                    app: path,
                    args: Vec::new(),
                };
                self.ask(Part::Open, PhoneWork::Opening, true, ask, now);
            }
            Wanted::Read => {
                if let Some(kept) = kept.filter(|kept| !kept.checks) {
                    test.call = None;
                    return self.answer(agent, kept.end);
                }
                if test.look.is_none() {
                    test.call = None;
                    return self.answer(agent, Err(PhoneError::NoAppOpen));
                }
                self.ask_picture(PhoneWork::Reading, false, now);
            }
        }
    }

    /// The helper is done with it: its tool has the result, or the next call.
    fn done(&mut self, checks: bool, end: PhoneEnd, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        test.asked = None;
        let is_waiting = match test.call.as_ref().map(|call| &call.wanted) {
            Some(Wanted::Check(app)) => checks && app.path == test.app.path,
            Some(Wanted::Read) => !checks,
            _ => false,
        };
        if is_waiting {
            test.call = None;
            let agent = test.agent;
            self.answer(agent, end);
        } else {
            test.kept = Some(Kept {
                checks,
                path: test.app.path.clone(),
                end,
                until: later(now, KEPT),
            });
        }
        self.serve(now);
    }

    /// Ends the test: who waits for something else than its end hears `why`.
    fn fail(&mut self, why: PhoneError, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let agent = test.agent;
        let waits = test.call.take_if(|call| call.wanted != Wanted::Stop);
        test.why.get_or_insert(why.clone());
        if waits.is_some() {
            self.answer(agent, Err(why));
        }
        self.end(now);
    }

    fn end(&mut self, now: Millis) {
        let id = self.number();
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let out = match test.phase {
            Phase::Ending { .. } => return,
            Phase::Hello { .. } => PhoneDo::Leave(test.helper),
            Phase::Live => PhoneDo::Ask(test.helper, id, TryAsk::Stop {}),
        };
        test.phase = Phase::Ending {
            until: later(now, ENDING),
        };
        test.asked = None;
        self.out.push(out);
    }

    /// What came from the helper of this number.
    pub fn from_helper(&mut self, helper: u64, what: FromHelper, now: Millis) {
        let version = self.version.clone();
        let Some(test) = self.test(helper) else {
            return;
        };
        match what {
            FromHelper::Gone { code } => self.gone(code, now),
            FromHelper::Said(TrySaid::Ending { why }) => {
                // It ends by itself, so it isn't asked to.
                test.phase = Phase::Ending {
                    until: later(now, ENDING),
                };
                test.asked = None;
                self.fail(PhoneError::Ended(why), now);
            }
            _ if matches!(test.phase, Phase::Ending { .. }) => {}
            FromHelper::Said(TrySaid::Hello { version: its }) => {
                if !matches!(test.phase, Phase::Hello { .. }) {
                    return self.senseless(now);
                }
                if its != version {
                    return self.fail(PhoneError::OtherVersion, now);
                }
                test.phase = Phase::Live;
                let model = test.app.model.clone();
                let ask = TryAsk::Start {
                    model,
                    scheme: None,
                };
                self.ask(Part::Start, PhoneWork::Making, true, ask, now);
            }
            _ if matches!(test.phase, Phase::Hello { .. }) => self.senseless(now),
            FromHelper::Said(TrySaid::AppEnded {}) => {
                if let Some(look) = &mut test.look {
                    look.app_running = false;
                }
            }
            FromHelper::Said(TrySaid::Step { id, what }) => {
                if let Some(asked) = test.asked.as_mut().filter(|asked| asked.id == id) {
                    asked.work = match what {
                        TryStep::Making => PhoneWork::Making,
                        TryStep::Starting => PhoneWork::Starting,
                    };
                }
            }
            FromHelper::Said(TrySaid::Answer { id, answer }) => {
                match test.asked.as_ref().filter(|asked| asked.id == id) {
                    Some(asked) => {
                        let (part, work, checks) = (asked.part, asked.work, asked.checks);
                        self.answered(part, work, checks, answer, now);
                    }
                    None => self.senseless(now),
                }
            }
            FromHelper::Picture { number, jpeg } => {
                let asked = test.asked.as_ref().filter(|asked| asked.id == number);
                let Some((Part::Jpeg(width, height), work, checks)) =
                    asked.map(|asked| (asked.part, asked.work, asked.checks))
                else {
                    return self.senseless(now);
                };
                if let Some(look) = &mut test.look {
                    look.picture = Some(PhonePicture {
                        width,
                        height,
                        jpeg,
                    });
                }
                self.ask_log(work, checks, now);
            }
        }
    }

    fn senseless(&mut self, now: Millis) {
        self.fail(
            PhoneError::Ended("its helper said what makes no sense".to_owned()),
            now,
        );
    }

    fn ask_picture(&mut self, work: PhoneWork, checks: bool, now: Millis) {
        self.ask(Part::Picture, work, checks, TryAsk::Picture {}, now);
    }

    fn ask_log(&mut self, work: PhoneWork, checks: bool, now: Millis) {
        if let Place::Taken(test) = &self.place {
            let from = test.printed_to;
            self.ask(Part::Log, work, checks, TryAsk::Log { from }, now);
        }
    }

    fn answered(
        &mut self,
        part: Part,
        work: PhoneWork,
        checks: bool,
        answer: TryAnswer,
        now: Millis,
    ) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        match (part, answer) {
            (Part::Start, TryAnswer::Started { model, system, .. }) => {
                test.phone = Some((model, system));
                test.asked = None;
                self.serve(now);
            }
            // Without a phone the helper is of no use.
            (Part::Start, TryAnswer::Missing { what, say }) => {
                self.fail(PhoneError::Missing { what, say }, now);
            }
            (Part::Start, TryAnswer::Failed { code, say, printed }) => {
                self.fail(PhoneError::Failed { code, say, printed }, now);
            }
            (
                Part::Open,
                TryAnswer::Opened {
                    bundle,
                    built_at,
                    sha256,
                },
            ) => {
                let (model, system) = test.phone.clone().unwrap_or_default();
                test.look = Some(PhoneLook {
                    model,
                    system,
                    bundle,
                    built_at,
                    sha256,
                    app_running: true,
                    ..PhoneLook::default()
                });
                test.printed_to = 0;
                self.ask_picture(work, checks, now);
            }
            (Part::Open, TryAnswer::Failed { code, say, printed }) => {
                let end = Err(PhoneError::Failed { code, say, printed });
                self.done(checks, end, now);
            }
            (
                Part::Picture,
                TryAnswer::Picture {
                    width,
                    height,
                    app_running,
                },
            ) => {
                if let Some(look) = &mut test.look {
                    look.app_running = app_running;
                }
                if let Some(asked) = &mut test.asked {
                    asked.part = Part::Jpeg(width, height);
                }
            }
            // The app is open all the same.
            (Part::Picture, TryAnswer::Failed { .. }) => self.ask_log(work, checks, now),
            (Part::Log, TryAnswer::Log { text, next, more }) => {
                test.printed_to = next;
                self.looked(checks, text, more, now);
            }
            (Part::Log, TryAnswer::Failed { .. }) => {
                self.looked(checks, String::new(), false, now);
            }
            _ => self.senseless(now),
        }
    }

    fn looked(&mut self, checks: bool, printed: String, more: bool, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let Some(look) = &mut test.look else {
            return self.senseless(now);
        };
        let look = PhoneLook {
            picture: look.picture.take(),
            printed,
            more,
            ..look.clone()
        };
        let end = if checks {
            PhoneDone::Checked(look)
        } else {
            PhoneDone::Read(look)
        };
        self.done(checks, Ok(end), now);
    }

    fn gone(&mut self, code: Option<i32>, now: Millis) {
        let place = std::mem::replace(&mut self.place, Place::Free);
        let Place::Taken(test) = place else { return };
        let was_silent = matches!(test.phase, Phase::Hello { .. });
        let is_clean = code == Some(0) && !was_silent;
        let why = test.why.clone().unwrap_or_else(|| {
            if was_silent && code == Some(UNFIT) {
                PhoneError::UnfitPath
            } else if was_silent {
                PhoneError::NoHelper
            } else {
                PhoneError::Ended("its helper ended".to_owned())
            }
        });
        match test.call.map(|call| call.wanted) {
            Some(Wanted::Stop) if is_clean => self.answer(test.agent, Ok(PhoneDone::Stopped)),
            Some(Wanted::Stop) => self.answer(test.agent, Ok(PhoneDone::Ending)),
            Some(_) => self.answer(test.agent, Err(why)),
            None if test.why.is_some() || !matches!(test.phase, Phase::Ending { .. }) => {
                self.ended = Some((test.agent, words(&why)));
            }
            None => {}
        }
        if is_clean {
            self.next_early(now);
        } else {
            self.place = Place::Left {
                sweeping: false,
                swept_at: None,
            };
            self.sweep();
        }
    }

    pub fn swept(&mut self, swept: Swept, now: Millis) {
        let Place::Left { sweeping, swept_at } = &mut self.place else {
            return;
        };
        if swept == Swept::Clean {
            self.place = Place::Free;
            return self.next_early(now);
        }
        (*sweeping, *swept_at) = (false, Some(now));
        for early in std::mem::take(&mut self.early) {
            self.answer(early.agent, Err(PhoneError::StillDeleting));
        }
    }

    /// What the time brings. Called about once a second.
    pub fn tick(&mut self, now: Millis) {
        let (stay, over): (Vec<_>, Vec<_>) = std::mem::take(&mut self.early)
            .into_iter()
            .partition(|early| now < early.until);
        self.early = stay;
        for early in over {
            self.answer(early.agent, Err(PhoneError::StillDeleting));
        }
        let test = match &mut self.place {
            Place::Free => return,
            Place::Left { swept_at, .. } => {
                if swept_at.is_some_and(|at| now >= later(at, SWEEP_AGAIN)) {
                    self.sweep();
                }
                return;
            }
            Place::Taken(test) => test,
        };
        if let Some(call) = test.call.take_if(|call| now >= call.until) {
            let agent = test.agent;
            let end = match (call.wanted, &test.asked) {
                (Wanted::Stop, _) => PhoneDone::Ending,
                (_, Some(asked)) => PhoneDone::Working(asked.work),
                (_, None) => PhoneDone::Working(PhoneWork::Making),
            };
            self.out.push(PhoneDo::Answer(agent, Ok(end)));
        }
        match test.phase {
            Phase::Hello { until } if now >= until => {
                self.fail(PhoneError::NoHelper, now);
                self.kill();
            }
            Phase::Live if test.asked.as_ref().is_some_and(|it| now >= it.until) => {
                self.fail(PhoneError::Ended("its helper gave no answer".into()), now);
            }
            Phase::Ending { until } if now >= until => self.kill(),
            _ => {}
        }
    }

    /// Its end is told like any other, and the next time it isn't killed again at once.
    fn kill(&mut self) {
        if let Place::Taken(test) = &mut self.place {
            if let Phase::Ending { until } = &mut test.phase {
                *until = later(*until, ENDING);
            }
            self.out.push(PhoneDo::Kill(test.helper));
        }
    }
}

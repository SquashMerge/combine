//! The one simulated iPhone that this host's agents may have at a time (SPEC.md, The helper for test
//! apps): whose it is, what it does, and when there is room for the next. Pure: the caller does what
//! [`PhoneDo`] says and tells what came of it.

use std::collections::BTreeMap;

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
/// The longest a helper lives: it ends after an hour by itself, and breaks off what is under way.
const LIFE: u64 = 65 * 60_000;
/// The longest a helper takes to clean up.
const ENDING: u64 = 20 * 60_000;
/// How long a result waits for an agent that was told to ask again.
const KEPT: u64 = 2 * 60_000;
/// The next sweep while something is left, and the soonest one when somebody asks for a phone.
const SWEEP_AGAIN: u64 = 10 * 60_000;
const SWEEP_SOONEST: u64 = 10_000;
/// How `combine-try` ends when it can't be used as it was called: a path that Apple's programs can't take.
const UNFIT: i32 = 2;
/// What a call hears that its agent's `stop` interrupted.
const STOPPED: &str = "its agent stopped it";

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
    /// For an earlier phone to be deleted.
    Waiting,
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
    /// The agent's own test is at something else, this. One call at a time.
    AtWork(PhoneWork),
    /// The agent's test is of another space. It has to stop that first.
    OtherSpace,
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
    Close(u64),
    Kill(u64),
    Sweep,
    /// To the call of this number. Each gets one answer, unless it is forgotten.
    Answer(u64, PhoneEnd),
}

/// What an agent asks of its test. The helper goes on with it whether or not a tool still waits.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Job {
    Check(SpaceId, TestApp),
    Read,
}

/// A `check` that waits for room.
#[derive(Debug)]
struct Early {
    agent: ConnectionId,
    call: u64,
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
    /// Where it began, and stays.
    space: SpaceId,
    phase: Phase,
    /// Its helper has said the right version.
    is_known: bool,
    /// The helper ends, or hears nothing any more, so it isn't asked to stop.
    is_leaving: bool,
    /// The agent has asked for the end.
    is_stopped: bool,
    /// The agent isn't there any more, so nothing is remembered for it.
    is_orphan: bool,
    until: Millis,
    /// What it is at, and the helper's part of it.
    job: Option<Job>,
    asked: Option<Asked>,
    /// The call that waits for the job, or for the end once that has begun, and how long.
    waits: Option<(u64, Millis)>,
    phone: Option<(String, String)>,
    /// The app that runs or may: until the next one is open, the one before.
    runs: Option<TestApp>,
    /// The app that can be read.
    look: Option<PhoneLook>,
    /// Up to where the agent has what the app printed.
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

/// A result that no tool waited for.
#[derive(Debug)]
struct Kept {
    job: Job,
    end: PhoneEnd,
    /// Where what the app printed goes on after it.
    printed_to: Option<u64>,
    until: Millis,
}

/// An agent's test that ended last.
#[derive(Debug)]
struct Past {
    /// Why, if its agent didn't end it.
    why: Option<String>,
    /// Until when its agent still hears that its `stop` is done.
    stopped: Option<Millis>,
    /// Nothing of it is left.
    is_deleted: bool,
}

/// The host's place for a phone.
#[derive(Debug)]
pub struct PhoneTests {
    /// The daemon's, which its helper must have too.
    version: String,
    place: Place,
    early: Vec<Early>,
    /// Each agent's own, which another's test doesn't touch.
    kept: BTreeMap<ConnectionId, Kept>,
    past: BTreeMap<ConnectionId, Past>,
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
        PhoneError::Failed { say, .. } => say.trim_end_matches('.').to_owned(),
        _ => "its helper couldn't be used".to_owned(),
    }
}

impl Test {
    fn work(&self) -> PhoneWork {
        self.asked.as_ref().map_or(PhoneWork::Making, |it| it.work)
    }

    fn is_ending(&self) -> bool {
        matches!(self.phase, Phase::Ending { .. })
    }
}

/// `check`, `read` and `stop` give the number of the call, which its answer has.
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
            kept: BTreeMap::new(),
            past: BTreeMap::new(),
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

    fn answer(&mut self, call: u64, end: PhoneEnd) {
        self.out.push(PhoneDo::Answer(call, end));
    }

    fn sweep(&mut self) {
        if let Place::Left { sweeping, .. } = &mut self.place {
            if !std::mem::replace(sweeping, true) {
                self.out.push(PhoneDo::Sweep);
            }
        }
    }

    /// The newest build of `app`, in the agent's phone or a new one.
    pub fn check(
        &mut self,
        agent: ConnectionId,
        space: &SpaceId,
        app: TestApp,
        now: Millis,
    ) -> u64 {
        let call = self.number();
        let job = Job::Check(space.clone(), app.clone());
        if self.has_kept(agent, &job, call, now) {
            return call;
        }
        let early = Early {
            agent,
            call,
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
                    self.wait(early);
                } else {
                    self.answer(call, Err(PhoneError::StillDeleting));
                }
            }
            Place::Taken(test) if test.agent != agent => self.answer(call, Err(PhoneError::Busy)),
            Place::Taken(test) if test.is_ending() => self.wait(early),
            Place::Taken(test) if test.space != *space => {
                self.answer(call, Err(PhoneError::OtherSpace));
            }
            Place::Taken(test) if test.job.is_some() => self.join(&job, call, now),
            Place::Taken(test) => {
                let has = test.phone.as_ref().map(|(model, _)| model.clone());
                if early.app.model.is_some() && early.app.model != has {
                    let has = has.unwrap_or_default();
                    self.answer(call, Err(PhoneError::OtherModel(has)));
                } else {
                    test.job = Some(job);
                    test.waits = Some((call, early.until));
                    self.open(now);
                }
            }
        }
        call
    }

    /// Waits for room. One call at a time here too.
    fn wait(&mut self, early: Early) {
        let same = self.early.iter_mut().find(|it| it.agent == early.agent);
        let (call, end) = match same {
            None => return self.early.push(early),
            Some(old) if (&old.space, &old.app) == (&early.space, &early.app) => {
                let old = std::mem::replace(old, early);
                (old.call, PhoneError::StillDeleting)
            }
            Some(_) => (early.call, PhoneError::AtWork(PhoneWork::Waiting)),
        };
        self.answer(call, Err(end));
    }

    /// The same job again goes on with it; whoever waited for it until now is told to ask again.
    fn join(&mut self, job: &Job, call: u64, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let work = test.work();
        if test.job.as_ref() != Some(job) {
            return self.answer(call, Err(PhoneError::AtWork(work)));
        }
        if let Some((old, _)) = test.waits.replace((call, later(now, WAIT))) {
            self.answer(old, Ok(PhoneDone::Working(work)));
        }
    }

    /// Answers with the result of the same job, if nobody had it yet.
    fn has_kept(&mut self, agent: ConnectionId, job: &Job, call: u64, now: Millis) -> bool {
        self.kept.retain(|_, kept| now < kept.until);
        if self.kept.get(&agent).is_none_or(|kept| kept.job != *job) {
            return false;
        }
        let Some(kept) = self.kept.remove(&agent) else {
            return false;
        };
        if let (Some(test), Some(printed_to)) = (self.own(agent), kept.printed_to) {
            test.printed_to = printed_to;
        }
        self.answer(call, kept.end);
        true
    }

    fn own(&mut self, agent: ConnectionId) -> Option<&mut Test> {
        match &mut self.place {
            Place::Taken(test) if test.agent == agent => Some(test),
            _ => None,
        }
    }

    /// Why the agent's last test ended; none where the agent ended it.
    fn past_why(&self, agent: ConnectionId) -> Option<String> {
        self.past.get(&agent).and_then(|past| past.why.clone())
    }

    /// A new picture, and what the app printed.
    pub fn read(&mut self, agent: ConnectionId, now: Millis) -> u64 {
        let call = self.number();
        if self.has_kept(agent, &Job::Read, call, now) {
            return call;
        }
        let past = self.past_why(agent);
        let no = match self.own(agent) {
            None => PhoneError::UnknownTest(past),
            Some(test) if test.is_ending() => PhoneError::UnknownTest(test.why.as_ref().map(words)),
            Some(test) if test.job.is_some() => {
                self.join(&Job::Read, call, now);
                return call;
            }
            Some(test) if test.look.is_none() => PhoneError::NoAppOpen,
            Some(test) => {
                test.job = Some(Job::Read);
                test.waits = Some((call, later(now, WAIT)));
                self.kept.remove(&agent);
                self.ask_picture(PhoneWork::Reading, now);
                return call;
            }
        };
        self.answer(call, Err(no));
        call
    }

    /// Ends the agent's test, or its wait for one. A call under way hears that.
    pub fn stop(&mut self, agent: ConnectionId, now: Millis) -> u64 {
        let call = self.number();
        let stopped = || Err(PhoneError::Ended(STOPPED.to_owned()));
        self.kept.remove(&agent);
        let at = self.early.iter().position(|early| early.agent == agent);
        let early = at.map(|at| self.early.remove(at));
        if let Some(early) = &early {
            self.answer(early.call, stopped());
        }
        if let Some(test) = self.own(agent) {
            test.is_stopped = true;
            let before = test.waits.replace((call, later(now, WAIT)));
            let end = match test.is_ending() {
                true => Ok(PhoneDone::Ending),
                false => stopped(),
            };
            if let Some((before, _)) = before {
                self.answer(before, end);
            }
            self.end(now);
            return call;
        }
        let past = self.past.get(&agent);
        let past = past.filter(|past| past.stopped.is_some_and(|until| now < until));
        let end = if past.is_some_and(|past| !past.is_deleted) {
            Ok(PhoneDone::Ending)
        } else if past.is_some() || early.is_some() {
            Ok(PhoneDone::Stopped)
        } else {
            Err(PhoneError::UnknownTest(self.past_why(agent)))
        };
        self.answer(call, end);
        call
    }

    /// Nobody waits any more for the answer to `call`. What it asked for goes on.
    pub fn forget_call(&mut self, call: u64) {
        self.early.retain(|early| early.call != call);
        if let Place::Taken(test) = &mut self.place {
            test.waits.take_if(|(it, _)| *it == call);
        }
    }

    pub fn agent_gone(&mut self, agent: ConnectionId, now: Millis) {
        self.early.retain(|early| early.agent != agent);
        self.kept.remove(&agent);
        self.past.remove(&agent);
        if let Some(test) = self.own(agent) {
            test.waits = None;
            test.is_orphan = true;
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
            self.answer(early.call, Err(PhoneError::NotApproved));
        }
        let Place::Taken(test) = &self.place else {
            return;
        };
        let next = match &test.job {
            Some(Job::Check(_, app)) => Some(app),
            _ => None,
        };
        let mut apps = test.runs.iter().chain(next);
        if !test.is_ending() && apps.any(|app| !is_allowed(&test.space, app)) {
            self.fail(PhoneError::NotApproved, now);
        }
    }

    /// A helper of this number couldn't be started.
    pub fn not_started(&mut self, helper: u64) {
        let Some(test) = self.test(helper) else {
            return;
        };
        let waits = test.waits.take().map(|(call, _)| call);
        self.place = Place::Free;
        let early = std::mem::take(&mut self.early);
        for call in waits.into_iter().chain(early.iter().map(|it| it.call)) {
            self.answer(call, Err(PhoneError::NoHelper));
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
        self.past.remove(&early.agent);
        self.kept.remove(&early.agent);
        self.place = Place::Taken(Box::new(Test {
            helper,
            agent: early.agent,
            space: early.space.clone(),
            phase: Phase::Hello {
                until: later(now, HELLO),
            },
            is_known: false,
            is_leaving: false,
            is_stopped: false,
            is_orphan: false,
            until: later(now, LIFE),
            job: Some(Job::Check(early.space, early.app)),
            asked: None,
            waits: Some((early.call, early.until)),
            phone: None,
            runs: None,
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
            self.answer(other.call, Err(PhoneError::Busy));
        }
    }

    fn ask(&mut self, part: Part, work: PhoneWork, ask: TryAsk, now: Millis) {
        let id = self.number();
        if let Place::Taken(test) = &mut self.place {
            test.asked = Some(Asked {
                id,
                part,
                work,
                until: later(now, ANSWER),
            });
            self.out.push(PhoneDo::Ask(test.helper, id, ask));
        }
    }

    /// Opens the app of the job.
    fn open(&mut self, now: Millis) {
        let Place::Taken(test) = &self.place else {
            return;
        };
        self.kept.remove(&test.agent);
        if let Some(Job::Check(_, app)) = &test.job {
            let ask = TryAsk::Open {
                app: app.path.clone(),
                args: Vec::new(),
            };
            self.ask(Part::Open, PhoneWork::Opening, ask, now);
        }
    }

    /// The job is done: whoever waits for it has the result, or the same job asked for again.
    fn done(&mut self, end: PhoneEnd, printed_to: Option<u64>, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        test.asked = None;
        let (agent, job) = (test.agent, test.job.take());
        if let Some((call, _)) = test.waits.take() {
            test.printed_to = printed_to.unwrap_or(test.printed_to);
            self.answer(call, end);
        } else {
            self.keep(agent, job, end, printed_to, now);
        }
    }

    fn keep(
        &mut self,
        agent: ConnectionId,
        job: Option<Job>,
        end: PhoneEnd,
        printed_to: Option<u64>,
        now: Millis,
    ) {
        if let Some(job) = job {
            let until = later(now, KEPT);
            let kept = Kept {
                job,
                end,
                printed_to,
                until,
            };
            self.kept.insert(agent, kept);
        } else {
            self.kept.remove(&agent);
        }
    }

    /// Ends a test that isn't ending yet: its job's result is `why`.
    fn fail(&mut self, why: PhoneError, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        let (agent, job) = (test.agent, test.job.take());
        test.why = Some(why.clone());
        if let Some((call, _)) = test.waits.take() {
            self.answer(call, Err(why));
        } else if why == PhoneError::NotApproved {
            // By the time the agent asks again, the user may have approved it.
            self.kept.remove(&agent);
        } else {
            self.keep(agent, job, Err(why), None, now);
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
            Phase::Hello { .. } => Some(PhoneDo::Close(test.helper)),
            Phase::Live if test.is_leaving => None,
            Phase::Live => Some(PhoneDo::Ask(test.helper, id, TryAsk::Stop {})),
        };
        test.phase = Phase::Ending {
            until: later(now, ENDING),
        };
        (test.job, test.asked) = (None, None);
        self.out.extend(out);
    }

    /// What came from the helper of this number.
    pub fn from_helper(&mut self, helper: u64, what: FromHelper, now: Millis) {
        let version = self.version.clone();
        let Some(test) = self.test(helper) else {
            return;
        };
        match what {
            FromHelper::Gone { code } => self.gone(code, now),
            // Only its end counts now, and nothing it says gives it more time.
            _ if test.is_ending() => {}
            // What it ends with says more, and it has little time for that.
            FromHelper::Closed if !test.is_known => {}
            FromHelper::Closed => {
                test.is_leaving = true;
                self.fail(PhoneError::Ended("its helper ended".to_owned()), now);
            }
            FromHelper::Said(TrySaid::Hello { version: its }) => {
                if !matches!(test.phase, Phase::Hello { .. }) {
                    return self.senseless(now);
                }
                if its != version {
                    return self.fail(PhoneError::OtherVersion, now);
                }
                (test.phase, test.is_known) = (Phase::Live, true);
                let model = match &test.job {
                    Some(Job::Check(_, app)) => app.model.clone(),
                    _ => None,
                };
                let ask = TryAsk::Start {
                    model,
                    scheme: None,
                };
                self.ask(Part::Start, PhoneWork::Making, ask, now);
            }
            _ if matches!(test.phase, Phase::Hello { .. }) => self.senseless(now),
            FromHelper::Said(TrySaid::Ending { why }) => {
                test.is_leaving = true;
                self.fail(PhoneError::Ended(why), now);
            }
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
                        let (part, work) = (asked.part, asked.work);
                        self.answered(part, work, answer, now);
                    }
                    None => self.senseless(now),
                }
            }
            FromHelper::Picture { number, jpeg } => {
                let asked = test.asked.as_ref().filter(|asked| asked.id == number);
                let Some((Part::Jpeg(width, height), work)) =
                    asked.map(|asked| (asked.part, asked.work))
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
                self.ask_log(work, now);
            }
        }
    }

    fn senseless(&mut self, now: Millis) {
        self.fail(
            PhoneError::Ended("its helper said what makes no sense".to_owned()),
            now,
        );
    }

    fn ask_picture(&mut self, work: PhoneWork, now: Millis) {
        self.ask(Part::Picture, work, TryAsk::Picture {}, now);
    }

    fn ask_log(&mut self, work: PhoneWork, now: Millis) {
        if let Place::Taken(test) = &self.place {
            let from = test.printed_to;
            self.ask(Part::Log, work, TryAsk::Log { from }, now);
        }
    }

    fn answered(&mut self, part: Part, work: PhoneWork, answer: TryAnswer, now: Millis) {
        let Place::Taken(test) = &mut self.place else {
            return;
        };
        match (part, answer) {
            (Part::Start, TryAnswer::Started { model, system, .. }) => {
                test.phone = Some((model, system));
                self.open(now);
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
                if let Some(Job::Check(_, app)) = &test.job {
                    test.runs = Some(app.clone());
                }
                self.ask_picture(work, now);
            }
            (Part::Open, TryAnswer::Failed { code, say, printed }) => {
                let why = PhoneError::Failed { code, say, printed };
                match code {
                    // One that is no app is refused before the one that is open ends.
                    TryFailure::NoApp | TryFailure::NotForSimulator => {}
                    // Nothing runs, and nothing can be read.
                    TryFailure::AppEnded => (test.look, test.runs) = (None, None),
                    // It may run all the same, and no app runs that nobody knows of.
                    _ => return self.fail(why, now),
                }
                self.done(Err(why), None, now);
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
            (Part::Picture, TryAnswer::Failed { .. }) => self.ask_log(work, now),
            (Part::Log, TryAnswer::Log { text, next, more }) => {
                self.looked(text, more, Some(next), now);
            }
            (Part::Log, TryAnswer::Failed { .. }) => {
                self.looked(String::new(), false, None, now);
            }
            _ => self.senseless(now),
        }
    }

    fn looked(&mut self, printed: String, more: bool, printed_to: Option<u64>, now: Millis) {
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
        let end = match test.job {
            Some(Job::Read) => PhoneDone::Read(look),
            _ => PhoneDone::Checked(look),
        };
        self.done(Ok(end), printed_to, now);
    }

    fn gone(&mut self, code: Option<i32>, now: Millis) {
        let place = std::mem::replace(&mut self.place, Place::Free);
        let Place::Taken(test) = place else { return };
        // Another program's 0 says nothing.
        let is_clean = code == Some(0) && test.is_known;
        let (is_ending, is_stopped) = (test.is_ending(), test.is_stopped);
        let by_agent = is_stopped && test.why.is_none();
        let why = test.why.unwrap_or_else(|| {
            if test.is_known {
                PhoneError::Ended("its helper ended".to_owned())
            } else if code == Some(UNFIT) {
                PhoneError::UnfitPath
            } else {
                PhoneError::NoHelper
            }
        });
        let past = Past {
            why: (!by_agent).then(|| words(&why)),
            stopped: is_stopped.then(|| later(now, KEPT)),
            is_deleted: is_clean,
        };
        if !test.is_orphan {
            self.past.insert(test.agent, past);
        }
        if let Some((call, _)) = test.waits {
            let end = match (is_ending, is_clean) {
                (false, _) => Err(why),
                (true, true) => Ok(PhoneDone::Stopped),
                (true, false) => Ok(PhoneDone::Ending),
            };
            self.answer(call, end);
        } else if !is_ending {
            self.keep(test.agent, test.job, Err(why), None, now);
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
            self.past
                .values_mut()
                .for_each(|past| past.is_deleted = true);
            self.place = Place::Free;
            return self.next_early(now);
        }
        (*sweeping, *swept_at) = (false, Some(now));
        for early in std::mem::take(&mut self.early) {
            self.answer(early.call, Err(PhoneError::StillDeleting));
        }
    }

    /// What the time brings. Called about once a second.
    pub fn tick(&mut self, now: Millis) {
        self.kept.retain(|_, kept| now < kept.until);
        let (stay, over): (Vec<_>, Vec<_>) = std::mem::take(&mut self.early)
            .into_iter()
            .partition(|early| now < early.until);
        self.early = stay;
        for early in over {
            self.answer(early.call, Err(PhoneError::StillDeleting));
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
        if let Some((call, _)) = test.waits.take_if(|(_, until)| now >= *until) {
            let end = match test.is_ending() {
                true => PhoneDone::Ending,
                false => PhoneDone::Working(test.work()),
            };
            self.out.push(PhoneDo::Answer(call, Ok(end)));
        }
        match test.phase {
            Phase::Hello { until } if now >= until => {
                self.fail(PhoneError::NoHelper, now);
                self.kill();
            }
            Phase::Live if test.asked.as_ref().is_some_and(|it| now >= it.until) => {
                self.fail(PhoneError::Ended("its helper gave no answer".into()), now);
            }
            // One that hangs while nobody asks it anything.
            Phase::Live if now >= test.until => {
                self.fail(PhoneError::Ended("its time is over".into()), now);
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

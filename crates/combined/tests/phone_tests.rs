//! Whose the host's one phone is, in each of its states (SPEC.md, The helper for test apps). The test
//! says what the helper and the sweep say; no program runs.

use combine_protocol::{TryAnswer, TryAsk, TryFailure, TryMissing, TrySaid, TryStep};
use combined::core::{
    ConnectionId, PhoneDo, PhoneDone, PhoneEnd, PhoneError, PhoneLook, PhonePicture, PhoneTests,
    PhoneWork, TestApp,
};
use combined::model::{Millis, SpaceId};
use combined::ports::{FromHelper, Swept};

const A: ConnectionId = ConnectionId(1);
const B: ConnectionId = ConnectionId(2);
const MINUTE: u64 = 60_000;

fn app(name: &str) -> TestApp {
    TestApp {
        name: name.to_owned(),
        path: format!("/p/build/{name}.app"),
        model: None,
    }
}

struct Rig {
    tests: PhoneTests,
    now: u64,
    /// What was to be done and no test looked at yet, without the answers.
    todo: Vec<PhoneDo>,
    answers: Vec<(ConnectionId, PhoneEnd)>,
    /// The calls without an answer yet.
    calls: Vec<(u64, ConnectionId)>,
}

impl Rig {
    /// Before anybody knows what is there.
    fn unknown() -> Rig {
        let mut rig = Rig {
            tests: PhoneTests::new("1.0"),
            now: 1_000,
            todo: Vec::new(),
            answers: Vec::new(),
            calls: Vec::new(),
        };
        rig.tests.begin();
        rig.take();
        assert_eq!(rig.did(), [PhoneDo::Sweep]);
        rig
    }

    fn free() -> Rig {
        let mut rig = Rig::unknown();
        rig.swept(Swept::Clean);
        rig
    }

    fn take(&mut self) {
        for it in self.tests.take() {
            match it {
                PhoneDo::Answer(call, end) => {
                    let at = self.calls.iter().position(|(it, _)| *it == call);
                    let (_, agent) = self.calls.remove(at.expect("one answer for each call"));
                    self.answers.push((agent, end));
                }
                other => self.todo.push(other),
            }
        }
    }

    fn did(&mut self) -> Vec<PhoneDo> {
        std::mem::take(&mut self.todo)
    }

    /// The answers since the last time.
    fn said(&mut self) -> Vec<(ConnectionId, PhoneEnd)> {
        std::mem::take(&mut self.answers)
    }

    fn check(&mut self, agent: ConnectionId, app: TestApp) {
        self.check_in(agent, "s1", app);
    }

    fn check_in(&mut self, agent: ConnectionId, space: &str, app: TestApp) {
        let space = SpaceId(space.to_owned());
        let call = self.tests.check(agent, &space, app, Millis(self.now));
        self.calls.push((call, agent));
        self.take();
    }

    fn read(&mut self, agent: ConnectionId) {
        let call = self.tests.read(agent, Millis(self.now));
        self.calls.push((call, agent));
        self.take();
    }

    fn stop(&mut self, agent: ConnectionId) {
        let call = self.tests.stop(agent, Millis(self.now));
        self.calls.push((call, agent));
        self.take();
    }

    /// The agent's connection closes.
    fn leaves(&mut self, agent: ConnectionId) {
        self.tests.agent_gone(agent, Millis(self.now));
        self.calls.retain(|(_, of)| *of != agent);
        self.take();
    }

    /// The user's approvals are now as `is_allowed` says, by the name of the app.
    fn allows(&mut self, is_allowed: impl Fn(&str) -> bool) {
        let now = Millis(self.now);
        self.tests.apps_changed(|_, app| is_allowed(&app.name), now);
        self.take();
    }

    fn swept(&mut self, swept: Swept) {
        self.tests.swept(swept, Millis(self.now));
        self.take();
    }

    fn pass(&mut self, time: u64) {
        self.now += time;
        self.tests.tick(Millis(self.now));
        self.take();
    }

    fn from(&mut self, helper: u64, what: FromHelper) {
        self.tests.from_helper(helper, what, Millis(self.now));
        self.take();
    }

    fn says(&mut self, helper: u64, said: TrySaid) {
        self.from(helper, FromHelper::Said(said));
    }

    fn hello(&mut self, helper: u64) {
        let version = "1.0".to_owned();
        self.says(helper, TrySaid::Hello { version });
    }

    /// The one helper that was to be started.
    fn started(&mut self) -> u64 {
        match self.did()[..] {
            [PhoneDo::Start(helper)] => helper,
            ref other => panic!("{other:?}"),
        }
    }

    /// The one thing the helper was asked.
    fn asked(&mut self, helper: u64) -> (u64, TryAsk) {
        match &self.did()[..] {
            [PhoneDo::Ask(of, id, ask)] if *of == helper => (*id, ask.clone()),
            other => panic!("{other:?}"),
        }
    }

    fn answer(&mut self, helper: u64, id: u64, answer: TryAnswer) {
        self.says(helper, TrySaid::Answer { id, answer });
    }

    /// Takes `check` of `A` to where its phone has started.
    fn with_phone(&mut self) -> u64 {
        self.check(A, app("One"));
        let helper = self.started();
        self.hello(helper);
        self.phone_starts(helper);
        helper
    }

    fn phone_starts(&mut self, helper: u64) {
        let (id, ask) = self.asked(helper);
        assert!(matches!(ask, TryAsk::Start { .. }), "{ask:?}");
        self.answer(helper, id, started());
    }

    fn opens(&mut self, helper: u64, path: &str) {
        let (id, ask) = self.asked(helper);
        assert!(
            matches!(&ask, TryAsk::Open { app, .. } if app == path),
            "{ask:?}"
        );
        self.answer(helper, id, opened());
    }

    fn pictured(&mut self, helper: u64) {
        let (id, ask) = self.asked(helper);
        assert_eq!(ask, TryAsk::Picture {});
        self.answer(helper, id, picture(true));
        assert!(self.did().is_empty(), "the bytes come first");
        let jpeg = vec![7; 3];
        self.from(helper, FromHelper::Picture { number: id, jpeg });
    }

    fn logged(&mut self, helper: u64, from: u64, text: &str) {
        let (id, ask) = self.asked(helper);
        assert_eq!(ask, TryAsk::Log { from });
        let next = from + text.len() as u64;
        let (text, more) = (text.to_owned(), false);
        self.answer(helper, id, TryAnswer::Log { text, next, more });
    }

    /// A test of `A` with its app open.
    fn ready() -> (Rig, u64) {
        let mut rig = Rig::free();
        let helper = rig.with_phone();
        rig.opens(helper, "/p/build/One.app");
        rig.pictured(helper);
        rig.logged(helper, 0, "hi\n");
        assert_eq!(rig.said(), [(A, Ok(PhoneDone::Checked(look("hi\n"))))]);
        (rig, helper)
    }

    fn gone(&mut self, helper: u64, code: i32) {
        self.from(helper, FromHelper::Gone { code: Some(code) });
    }

    /// The place is free: another agent's check starts a helper at once.
    fn assert_free(&mut self) {
        self.check(B, app("Other"));
        self.started();
        assert!(self.said().is_empty());
    }
}

impl Drop for Rig {
    /// No call is left without an answer, whatever the test ended with.
    fn drop(&mut self) {
        if !std::thread::panicking() {
            self.pass(50_000);
            assert_eq!(self.calls, [], "calls without an answer");
        }
    }
}

fn started() -> TryAnswer {
    TryAnswer::Started {
        phone: "ID".into(),
        model: "iPhone 17".into(),
        system: "iOS 27.3".into(),
    }
}

fn opened() -> TryAnswer {
    TryAnswer::Opened {
        bundle: "test.one".into(),
        built_at: 5,
        sha256: "ab".into(),
    }
}

fn picture(app_running: bool) -> TryAnswer {
    TryAnswer::Picture {
        width: 402,
        height: 874,
        app_running,
    }
}

fn look(printed: &str) -> PhoneLook {
    PhoneLook {
        model: "iPhone 17".into(),
        system: "iOS 27.3".into(),
        bundle: "test.one".into(),
        built_at: 5,
        sha256: "ab".into(),
        app_running: true,
        picture: Some(PhonePicture {
            width: 402,
            height: 874,
            jpeg: vec![7; 3],
        }),
        printed: printed.into(),
        more: false,
    }
}

fn failed(code: TryFailure) -> TryAnswer {
    TryAnswer::Failed {
        code,
        say: "No.".into(),
        printed: Some("last words".into()),
    }
}

fn lacking(what: TryMissing) -> (TryAnswer, PhoneError) {
    let say = "There is none.".to_owned();
    let answer = TryAnswer::Missing {
        what,
        say: say.clone(),
    };
    (answer, PhoneError::Missing { what, say })
}

fn ended(why: &str) -> PhoneError {
    PhoneError::Ended(why.to_owned())
}

fn is_ask(did: &[PhoneDo], helper: u64, what: &TryAsk) -> bool {
    matches!(did, [PhoneDo::Ask(of, _, ask)] if *of == helper && ask == what)
}

const STOP: TryAsk = TryAsk::Stop {};

// Free.

#[test]
fn a_check_has_the_picture_and_what_the_app_printed() {
    let (mut rig, helper) = Rig::ready();
    rig.read(A);
    rig.pictured(helper);
    rig.logged(helper, 3, "more\n");
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Read(look("more\n"))))]);
}

#[test]
fn nobody_has_a_test_before_a_check() {
    let mut rig = Rig::free();
    rig.read(A);
    rig.stop(A);
    let none = || (A, Err(PhoneError::UnknownTest(None)));
    assert_eq!(rig.said(), [none(), none()]);
}

// Unknown and left.

#[test]
fn a_check_waits_until_it_is_known_what_is_there() {
    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.check(B, app("Two"));
    assert_eq!((rig.did(), rig.said()), (vec![], vec![]));
    rig.swept(Swept::Clean);
    rig.started();
    assert_eq!(rig.said(), [(B, Err(PhoneError::Busy))]);

    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.pass(50_000);
    assert_eq!(rig.said(), [(A, Err(PhoneError::StillDeleting))]);
    // It waits no more, so nothing is started for it.
    rig.swept(Swept::Clean);
    assert!(rig.did().is_empty());

    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.leaves(A);
    rig.swept(Swept::Clean);
    assert!(rig.did().is_empty());
}

#[test]
fn what_is_left_keeps_the_place_and_is_swept_again() {
    let mut rig = Rig::unknown();
    rig.swept(Swept::Left);
    rig.check(A, app("One"));
    assert_eq!(rig.said(), [(A, Err(PhoneError::StillDeleting))]);
    assert!(rig.did().is_empty(), "it was swept a moment ago");
    rig.pass(9 * MINUTE);
    assert!(rig.did().is_empty());
    rig.pass(MINUTE);
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
    rig.pass(20 * MINUTE);
    assert!(rig.did().is_empty(), "one at a time");
    rig.swept(Swept::Left);

    // Who asks for a phone needn't wait for the ten minutes.
    rig.pass(11_000);
    rig.check(A, app("One"));
    assert_eq!((rig.did(), rig.said()), (vec![PhoneDo::Sweep], vec![]));
    rig.swept(Swept::Clean);
    rig.started();
}

// Starting.

#[test]
fn a_start_that_takes_long_is_gone_on_with() {
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.check(B, app("Two"));
    assert_eq!(rig.said(), [(B, Err(PhoneError::Busy))]);
    rig.hello(helper);
    let (id, _) = rig.asked(helper);
    for (what, work) in [
        (TryStep::Making, PhoneWork::Making),
        (TryStep::Starting, PhoneWork::Starting),
    ] {
        rig.says(helper, TrySaid::Step { id, what });
        rig.pass(50_000);
        assert_eq!(rig.said(), [(A, Ok(PhoneDone::Working(work)))]);
        rig.check(A, app("One"));
        assert!(rig.did().is_empty(), "the same start goes on");
    }
    // And it opens the app although nobody waits just then.
    rig.pass(50_000);
    rig.said();
    rig.answer(helper, id, started());
    rig.opens(helper, "/p/build/One.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "hi\n");
    rig.check(A, app("One"));
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Checked(look("hi\n"))))]);
}

#[test]
fn a_result_that_nobody_waited_for_is_kept_for_the_next_call() {
    let mut rig = Rig::free();
    let helper = rig.with_phone();
    rig.pass(50_000);
    assert_eq!(
        rig.said(),
        [(A, Ok(PhoneDone::Working(PhoneWork::Opening)))]
    );
    rig.opens(helper, "/p/build/One.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "hi\n");
    assert!(rig.said().is_empty());
    rig.check(A, app("One"));
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Checked(look("hi\n"))))]);
    assert!(rig.did().is_empty());

    // Once only, and not when it is old: there may be a newer build.
    rig.check(A, app("One"));
    rig.pass(50_000);
    rig.said();
    rig.opens(helper, "/p/build/One.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "hi\n");
    rig.pass(2 * MINUTE);
    rig.check(A, app("One"));
    rig.opens(helper, "/p/build/One.app");
}

#[test]
fn what_the_host_lacks_ends_the_test() {
    let lacks = [
        TryMissing::Mac,
        TryMissing::Xcode,
        TryMissing::XcodeFirstStart,
        TryMissing::System,
        TryMissing::Model,
        TryMissing::Space,
    ];
    let mut ends = lacks.map(lacking).to_vec();
    let no = PhoneError::Failed {
        code: TryFailure::XcodeFailed,
        say: "No.".into(),
        printed: Some("last words".into()),
    };
    ends.push((failed(TryFailure::XcodeFailed), no));
    for (answer, error) in ends {
        let mut rig = Rig::free();
        rig.check(A, app("One"));
        let helper = rig.started();
        rig.hello(helper);
        let (id, _) = rig.asked(helper);
        rig.answer(helper, id, answer);
        assert_eq!(rig.said(), [(A, Err(error))]);
        assert!(is_ask(&rig.did(), helper, &STOP));
        rig.gone(helper, 0);
        rig.assert_free();
    }
}

#[test]
fn a_helper_that_is_none_is_told() {
    // There is no program.
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.tests.not_started(helper);
    rig.take();
    assert_eq!(rig.said(), [(A, Err(PhoneError::NoHelper))]);
    rig.assert_free();

    // It ends before it says anything.
    for (code, error) in [(2, PhoneError::UnfitPath), (1, PhoneError::NoHelper)] {
        let mut rig = Rig::free();
        rig.check(A, app("One"));
        let helper = rig.started();
        rig.gone(helper, code);
        assert_eq!(rig.said(), [(A, Err(error))]);
        assert_eq!(rig.did(), [PhoneDo::Sweep]);
    }

    // It is of another release.
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    let version = "1.1".to_owned();
    rig.says(helper, TrySaid::Hello { version });
    assert_eq!(rig.said(), [(A, Err(PhoneError::OtherVersion))]);
    assert_eq!(rig.did(), [PhoneDo::Close(helper)]);

    // It says nothing.
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.pass(20_000);
    assert_eq!(rig.said(), [(A, Err(PhoneError::NoHelper))]);
    assert_eq!(rig.did(), [PhoneDo::Close(helper), PhoneDo::Kill(helper)]);
    rig.from(helper, FromHelper::Gone { code: None });
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
}

// Ready and busy.

#[test]
fn another_agent_never_gets_in() {
    let (mut rig, _) = Rig::ready();
    rig.check(B, app("One"));
    rig.read(B);
    rig.stop(B);
    let none = || (B, Err(PhoneError::UnknownTest(None)));
    assert_eq!(rig.said(), [(B, Err(PhoneError::Busy)), none(), none()]);
    rig.leaves(B);
    assert!(rig.did().is_empty());
}

#[test]
fn another_app_opens_in_the_same_phone_but_another_model_does_not() {
    let (mut rig, helper) = Rig::ready();
    let mut two = app("Two");
    two.model = Some("iPhone 17".into());
    rig.check(A, two);
    rig.opens(helper, "/p/build/Two.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "");
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Checked(look(""))))]);
    let mut three = app("Two");
    three.model = Some("iPhone 12".into());
    rig.check(A, three);
    let has = PhoneError::OtherModel("iPhone 17".into());
    assert_eq!(rig.said(), [(A, Err(has))]);
    assert!(rig.did().is_empty());
}

#[test]
fn an_app_that_does_not_open_keeps_the_phone() {
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("One"));
    let (id, _) = rig.asked(helper);
    rig.answer(helper, id, failed(TryFailure::AppEnded));
    let said = rig.said();
    assert!(
        matches!(&said[..], [(A, Err(PhoneError::Failed { code: TryFailure::AppEnded, printed: Some(words), .. }))] if words == "last words"),
        "{said:?}"
    );
    rig.read(A);
    assert_eq!(rig.said(), [(A, Err(PhoneError::NoAppOpen))]);
    rig.check(A, app("One"));
    rig.opens(helper, "/p/build/One.app");
}

#[test]
fn without_a_picture_the_rest_is_told() {
    let (mut rig, helper) = Rig::ready();
    rig.says(helper, TrySaid::AppEnded {});
    rig.read(A);
    let (id, _) = rig.asked(helper);
    rig.answer(helper, id, failed(TryFailure::XcodeFailed));
    rig.logged(helper, 3, "x");
    let rest = PhoneLook {
        picture: None,
        app_running: false,
        ..look("x")
    };
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Read(rest)))]);
}

#[test]
fn an_open_without_a_sure_end_ends_the_test() {
    for code in [TryFailure::NoAnswer, TryFailure::XcodeFailed] {
        // The first app, and one after another that is open.
        for is_first in [true, false] {
            let (mut rig, helper) = if is_first {
                let mut rig = Rig::free();
                let helper = rig.with_phone();
                (rig, helper)
            } else {
                let (mut rig, helper) = Rig::ready();
                rig.check(A, app("Two"));
                (rig, helper)
            };
            let (id, _) = rig.asked(helper);
            rig.answer(helper, id, failed(code));
            let said = rig.said();
            assert!(
                matches!(&said[..], [(A, Err(PhoneError::Failed { code: of, .. }))] if *of == code),
                "{said:?}"
            );
            assert!(is_ask(&rig.did(), helper, &STOP));
            rig.read(A);
            let why = PhoneError::UnknownTest(Some("No".into()));
            assert_eq!(rig.said(), [(A, Err(why))]);
            rig.gone(helper, 0);
            rig.assert_free();
        }
    }
}

#[test]
fn an_app_that_ended_as_it_opened_ties_the_phone_to_no_approval() {
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("Two"));
    let (id, _) = rig.asked(helper);
    rig.answer(helper, id, failed(TryFailure::AppEnded));
    rig.said();
    rig.allows(|_| false);
    assert!(rig.did().is_empty());
    rig.allows(|app| app == "Two");
    rig.check(A, app("Two"));
    rig.opens(helper, "/p/build/Two.app");
    rig.did();
    rig.allows(|_| false);
    assert!(is_ask(&rig.did(), helper, &STOP));
}

#[test]
fn nothing_is_remembered_of_an_agent_that_has_left() {
    for code in [0, 1] {
        for stops_first in [true, false] {
            let (mut rig, helper) = Rig::ready();
            if stops_first {
                rig.stop(A);
            }
            rig.leaves(A);
            rig.did();
            rig.gone(helper, code);
            rig.did();
            rig.stop(A);
            rig.read(A);
            let none = || (A, Err(PhoneError::UnknownTest(None)));
            assert_eq!(rig.said(), [none(), none()], "{code}, {stops_first}");
        }
    }
}

#[test]
fn another_agents_test_leaves_a_result_alone() {
    for is_stopped in [true, false] {
        let (mut rig, helper) = Rig::ready();
        if is_stopped {
            rig.stop(A);
        } else {
            rig.check(A, app("One"));
        }
        rig.did();
        rig.pass(50_000);
        rig.said();
        rig.gone(helper, if is_stopped { 0 } else { 1 });
        rig.did();
        rig.swept(Swept::Clean);

        // The other's has a result that nobody waits for, and ends with something left.
        rig.check(B, app("Two"));
        let helper = rig.started();
        rig.hello(helper);
        rig.phone_starts(helper);
        rig.opens(helper, "/p/build/Two.app");
        rig.pass(50_000);
        rig.pictured(helper);
        rig.logged(helper, 0, "two");
        rig.stop(B);
        rig.did();
        rig.gone(helper, 1);
        rig.said();

        if is_stopped {
            rig.stop(A);
            assert_eq!(rig.said(), [(A, Ok(PhoneDone::Stopped))]);
        } else {
            rig.check(A, app("One"));
            assert_eq!(rig.said(), [(A, Err(ended("its helper ended")))]);
        }
        rig.stop(B);
        assert_eq!(rig.said(), [(B, Ok(PhoneDone::Ending))]);
    }
}

#[test]
fn a_call_that_is_given_up_goes_on_without_its_agent() {
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("One"));
    let (call, _) = rig.calls.pop().unwrap();
    rig.tests.forget_call(call);
    rig.opens(helper, "/p/build/One.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "");
    assert!(rig.said().is_empty());
    rig.stop(A);
    assert!(is_ask(&rig.did(), helper, &STOP));
}

// The end.

#[test]
fn a_stop_frees_the_place_only_when_nothing_is_left() {
    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    assert!(is_ask(&rig.did(), helper, &STOP));
    rig.check(B, app("Two"));
    assert_eq!(rig.said(), [(B, Err(PhoneError::Busy))]);
    rig.pass(50_000);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))]);
    rig.stop(A);
    assert!(rig.did().is_empty(), "it is asked once");
    rig.gone(helper, 0);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Stopped))]);
    rig.read(A);
    assert_eq!(rig.said(), [(A, Err(PhoneError::UnknownTest(None)))]);
    rig.assert_free();

    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    rig.did();
    rig.gone(helper, 1);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))]);
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
    rig.swept(Swept::Left);
    rig.check(B, app("Two"));
    assert_eq!(rig.said(), [(B, Err(PhoneError::StillDeleting))]);
}

/// The agent doesn't know that its phone takes a while to go.
#[test]
fn a_check_after_the_agents_own_stop_waits_for_the_place() {
    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    rig.pass(50_000);
    rig.said();
    rig.did();
    rig.check(A, app("One"));
    rig.gone(helper, 0);
    assert!(rig.said().is_empty());
    rig.started();
}

#[test]
fn the_agents_end_ends_the_test_in_every_state() {
    for state in ["hello", "starting", "ready", "opening", "reading", "ending"] {
        let (mut rig, helper) = match state {
            "hello" | "starting" => {
                let mut rig = Rig::free();
                rig.check(A, app("One"));
                let helper = rig.started();
                if state == "starting" {
                    rig.hello(helper);
                    rig.asked(helper);
                }
                (rig, helper)
            }
            _ => Rig::ready(),
        };
        if state == "opening" {
            rig.check(A, app("One"));
            rig.asked(helper);
        }
        if state == "reading" {
            rig.read(A);
            rig.asked(helper);
        }
        if state == "ending" {
            rig.stop(A);
            rig.did();
        }
        rig.leaves(A);
        let did = rig.did();
        match state {
            "hello" => assert_eq!(did, [PhoneDo::Close(helper)]),
            "ending" => assert!(did.is_empty()),
            _ => assert!(is_ask(&did, helper, &STOP), "{state}: {did:?}"),
        }
        assert!(rig.said().is_empty(), "nobody is there to hear it");
        // What the helper still says of what was under way is no news.
        rig.answer(helper, 3, failed(TryFailure::NoAnswer));
        assert!(rig.did().is_empty(), "{state}");
        rig.gone(helper, if state == "hello" { 1 } else { 0 });
        if state == "hello" {
            assert_eq!(rig.did(), [PhoneDo::Sweep]);
            rig.swept(Swept::Clean);
        }
        rig.assert_free();
    }
}

#[test]
fn an_approval_that_goes_ends_the_test() {
    for waits in [true, false] {
        let (mut rig, helper) = Rig::ready();
        if waits {
            rig.check(A, app("One"));
            rig.asked(helper);
        }
        rig.allows(|_| true);
        assert_eq!((rig.did(), rig.said()), (vec![], vec![]));
        rig.allows(|app| app != "One");
        assert!(is_ask(&rig.did(), helper, &STOP));
        let told = rig.said();
        let expected = if waits {
            vec![(A, Err(PhoneError::NotApproved))]
        } else {
            vec![]
        };
        assert_eq!(told, expected);
        rig.gone(helper, 0);
        rig.read(A);
        let said = rig.said();
        assert!(
            matches!(&said[..], [(A, Err(PhoneError::UnknownTest(Some(why))))] if why.contains("approval")),
            "{said:?}"
        );
        rig.assert_free();
    }
    // One that waits for room.
    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.allows(|_| false);
    assert_eq!(rig.said(), [(A, Err(PhoneError::NotApproved))]);
    rig.swept(Swept::Clean);
    assert!(rig.did().is_empty());
}

#[test]
fn a_test_that_ends_by_itself_says_why() {
    let why = || "its time is over".to_owned();
    // While the agent waits.
    let (mut rig, helper) = Rig::ready();
    rig.read(A);
    rig.did();
    rig.says(helper, TrySaid::Ending { why: why() });
    assert_eq!(rig.said(), [(A, Err(PhoneError::Ended(why())))]);
    assert!(rig.did().is_empty(), "it isn't asked to stop");
    rig.gone(helper, 0);

    // While it does something else.
    let (mut rig, helper) = Rig::ready();
    rig.says(helper, TrySaid::Ending { why: why() });
    for is_gone in [false, true] {
        if is_gone {
            rig.gone(helper, 0);
        }
        rig.read(A);
        let none = PhoneError::UnknownTest(Some(why()));
        assert_eq!(rig.said(), [(A, Err(none))]);
    }
    // A new check is a new test.
    rig.check(A, app("One"));
    rig.started();
}

#[test]
fn a_helper_that_is_killed_is_swept_after() {
    let (mut rig, helper) = Rig::ready();
    rig.read(A);
    rig.did();
    rig.from(helper, FromHelper::Gone { code: None });
    let said = rig.said();
    assert!(
        matches!(&said[..], [(A, Err(PhoneError::Ended(_)))]),
        "{said:?}"
    );
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
    // What comes late is of no helper any more.
    rig.hello(helper);
    assert!(rig.did().is_empty());
}

#[test]
fn a_helper_that_gives_no_sign_is_ended() {
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("One"));
    rig.did();
    rig.pass(50_000);
    rig.said();
    rig.pass(15 * MINUTE);
    assert!(is_ask(&rig.did(), helper, &STOP));
    rig.pass(19 * MINUTE);
    assert!(rig.did().is_empty());
    rig.pass(MINUTE);
    assert_eq!(rig.did(), [PhoneDo::Kill(helper)]);
    rig.pass(1_000);
    assert!(rig.did().is_empty(), "once");
}

#[test]
fn what_makes_no_sense_ends_the_test() {
    type Wrong = fn(&mut Rig, u64);
    let wrongs: [Wrong; 4] = [
        |rig, helper| rig.hello(helper),
        |rig, helper| rig.answer(helper, 99, opened()),
        |rig, helper| {
            let (number, jpeg) = (99, vec![1]);
            rig.from(helper, FromHelper::Picture { number, jpeg });
        },
        |rig, helper| {
            let (id, _) = rig.asked(helper);
            rig.answer(helper, id, TryAnswer::Ended {});
        },
    ];
    for (at, wrong) in wrongs.into_iter().enumerate() {
        let (mut rig, helper) = Rig::ready();
        rig.read(A);
        if at != 3 {
            rig.did();
        }
        wrong(&mut rig, helper);
        let said = rig.said();
        assert!(
            matches!(&said[..], [(A, Err(PhoneError::Ended(_)))]),
            "{at}: {said:?}"
        );
        assert!(is_ask(&rig.did(), helper, &STOP), "{at}");
    }
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.says(helper, TrySaid::AppEnded {});
    assert_eq!(rig.did(), [PhoneDo::Close(helper)]);
}

// One call at a time.

#[test]
fn the_same_call_again_joins_and_another_is_refused() {
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("One"));
    let (id, _) = rig.asked(helper);
    rig.check(A, app("Two"));
    rig.read(A);
    let mut other = app("One");
    other.model = Some("iPhone 17".into());
    rig.check(A, other);
    rig.check(B, app("One"));
    let at_work = || (A, Err(PhoneError::AtWork(PhoneWork::Opening)));
    let busy = (B, Err(PhoneError::Busy));
    assert_eq!(rig.said(), [at_work(), at_work(), at_work(), busy]);
    // The one before is told to ask again, and the new one has the result.
    rig.check(A, app("One"));
    let again = PhoneDone::Working(PhoneWork::Opening);
    assert_eq!(rig.said(), [(A, Ok(again))]);
    assert!(rig.did().is_empty());
    rig.answer(helper, id, opened());
    rig.pictured(helper);
    rig.logged(helper, 0, "");
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Checked(look(""))))]);

    rig.read(A);
    rig.asked(helper);
    rig.check(A, app("One"));
    rig.read(A);
    let refused = Err(PhoneError::AtWork(PhoneWork::Reading));
    let again = Ok(PhoneDone::Working(PhoneWork::Reading));
    assert_eq!(rig.said(), [(A, refused), (A, again)]);
    assert!(rig.did().is_empty());

    // While they wait for room too.
    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.check(A, app("Two"));
    rig.check(A, app("One"));
    let refused = Err(PhoneError::AtWork(PhoneWork::Waiting));
    let again = Err(PhoneError::StillDeleting);
    assert_eq!(rig.said(), [(A, refused), (A, again)]);
    rig.swept(Swept::Clean);
    rig.started();
    assert!(rig.said().is_empty());
}

#[test]
fn a_stop_breaks_in_and_both_calls_hear_it() {
    let broken_off = || (A, Err(ended("its agent stopped it")));
    for state in ["hello", "starting", "opening", "reading"] {
        let (mut rig, helper) = match state {
            "hello" | "starting" => {
                let mut rig = Rig::free();
                rig.check(A, app("One"));
                let helper = rig.started();
                if state == "starting" {
                    rig.hello(helper);
                    rig.asked(helper);
                }
                (rig, helper)
            }
            _ => Rig::ready(),
        };
        match state {
            "opening" => rig.check(A, app("One")),
            "reading" => rig.read(A),
            _ => {}
        }
        rig.did();
        rig.stop(A);
        assert_eq!(rig.said(), [broken_off()], "{state}");
        let did = rig.did();
        if state == "hello" {
            assert_eq!(did, [PhoneDo::Close(helper)]);
        } else {
            assert!(is_ask(&did, helper, &STOP), "{state}: {did:?}");
            rig.answer(helper, 99, TryAnswer::Ended {});
        }
        rig.stop(A);
        assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))], "{state}");
        rig.gone(helper, 0);
        // Of one that never said its version nobody knows what it left.
        let (end, next) = match state {
            "hello" => (PhoneDone::Ending, vec![PhoneDo::Sweep]),
            _ => (PhoneDone::Stopped, vec![]),
        };
        assert_eq!(rig.said(), [(A, Ok(end))], "{state}");
        assert_eq!(rig.did(), next, "{state}");
    }
    // One that waits for room.
    let mut rig = Rig::unknown();
    rig.check(A, app("One"));
    rig.stop(A);
    assert_eq!(rig.said(), [broken_off(), (A, Ok(PhoneDone::Stopped))]);
    rig.swept(Swept::Clean);
    assert!(rig.did().is_empty());
}

#[test]
fn a_stop_that_nobody_waited_for_is_told_to_the_next() {
    for code in [0, 1] {
        let (mut rig, helper) = Rig::ready();
        rig.stop(A);
        rig.pass(50_000);
        assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))]);
        rig.did();
        rig.gone(helper, code);
        if code == 1 {
            rig.stop(A);
            assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))]);
            rig.swept(Swept::Clean);
        }
        rig.stop(B);
        rig.stop(A);
        let none = || Err(PhoneError::UnknownTest(None));
        assert_eq!(rig.said(), [(B, none()), (A, Ok(PhoneDone::Stopped))]);
        rig.pass(2 * MINUTE);
        rig.stop(A);
        assert_eq!(rig.said(), [(A, none())]);
    }
}

#[test]
fn a_failure_that_nobody_waited_for_is_told_to_the_next() {
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.hello(helper);
    let (id, _) = rig.asked(helper);
    rig.pass(50_000);
    rig.said();
    let (answer, error) = lacking(TryMissing::Space);
    rig.answer(helper, id, answer);
    rig.gone(helper, 0);
    rig.did();
    rig.check(A, app("One"));
    assert_eq!(rig.said(), [(A, Err(error))]);
    // Once only.
    rig.check(A, app("One"));
    rig.started();

    // But not that the approval is gone: the user may have given it again.
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("One"));
    rig.did();
    rig.pass(50_000);
    rig.said();
    rig.allows(|_| false);
    rig.gone(helper, 0);
    rig.did();
    rig.check(A, app("One"));
    rig.started();
    assert!(rig.said().is_empty());
}

#[test]
fn what_the_app_printed_is_not_lost_with_a_result() {
    // The check's result is never fetched.
    let mut rig = Rig::free();
    let helper = rig.with_phone();
    rig.pass(50_000);
    rig.said();
    rig.opens(helper, "/p/build/One.app");
    rig.pictured(helper);
    rig.logged(helper, 0, "first words\n");
    rig.read(A);
    rig.pictured(helper);
    rig.logged(helper, 0, "first words\n");
    let all = || Ok(PhoneDone::Read(look("first words\n")));
    assert_eq!(rig.said(), [(A, all())]);
    // Nor is a read's, in time.
    rig.read(A);
    rig.pass(50_000);
    rig.said();
    rig.pictured(helper);
    rig.logged(helper, 12, "more\n");
    rig.pass(2 * MINUTE);
    rig.read(A);
    rig.pictured(helper);
    rig.logged(helper, 12, "more\n");
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Read(look("more\n"))))]);
    // One that is fetched late counts.
    rig.read(A);
    rig.pass(50_000);
    rig.said();
    rig.pictured(helper);
    rig.logged(helper, 17, "x");
    rig.read(A);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Read(look("x"))))]);
    rig.read(A);
    rig.pictured(helper);
    rig.logged(helper, 18, "");
}

// Spaces, and two apps.

#[test]
fn a_test_stays_in_the_space_it_began_in() {
    let (mut rig, helper) = Rig::ready();
    for _ in 0..2 {
        rig.check_in(A, "s2", app("One"));
        assert_eq!(rig.said(), [(A, Err(PhoneError::OtherSpace))]);
        assert!(rig.did().is_empty());
        // The same while it is at work.
        rig.check(A, app("One"));
        rig.did();
        rig.said();
    }
    let now = Millis(rig.now);
    rig.tests.apps_changed(|space, _| space.0 == "s1", now);
    rig.take();
    assert!(rig.did().is_empty());
    rig.stop(A);
    rig.did();
    rig.said();
    rig.check_in(A, "s2", app("One"));
    rig.gone(helper, 0);
    rig.started();
}

#[test]
fn the_app_before_counts_until_the_next_is_open() {
    let (mut rig, _) = Rig::ready();
    rig.check(A, app("Two"));
    rig.allows(|app| app != "One");
    assert_eq!(rig.said(), [(A, Err(PhoneError::NotApproved))]);

    // One that is no app leaves the one before open.
    let (mut other, other_helper) = Rig::ready();
    other.check(A, app("Two"));
    let (id, _) = other.asked(other_helper);
    other.answer(other_helper, id, failed(TryFailure::NoApp));
    other.said();
    other.read(A);
    other.pictured(other_helper);
    other.logged(other_helper, 3, "");
    assert_eq!(other.said(), [(A, Ok(PhoneDone::Read(look(""))))]);
    other.allows(|app| app != "Two");
    assert!(other.did().is_empty());
    other.allows(|app| app != "One");
    assert!(is_ask(&other.did(), other_helper, &STOP));

    // Once the next is open, the one before doesn't count.
    let (mut rig, helper) = Rig::ready();
    rig.check(A, app("Two"));
    rig.opens(helper, "/p/build/Two.app");
    rig.allows(|app| app != "One");
    assert!(rig.said().is_empty());
    rig.pictured(helper);
}

#[test]
fn an_approval_that_goes_ends_a_start_and_changes_no_end() {
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.hello(helper);
    rig.asked(helper);
    rig.allows(|_| false);
    assert_eq!(rig.said(), [(A, Err(PhoneError::NotApproved))]);
    assert!(is_ask(&rig.did(), helper, &STOP));

    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    rig.did();
    rig.allows(|_| false);
    assert!(rig.did().is_empty());
    rig.gone(helper, 0);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Stopped))]);
}

// The helper's line and its process.

#[test]
fn a_closed_line_begins_the_end_but_only_the_process_frees_the_place() {
    let (mut rig, helper) = Rig::ready();
    rig.read(A);
    rig.did();
    rig.from(helper, FromHelper::Closed);
    assert_eq!(rig.said(), [(A, Err(ended("its helper ended")))]);
    assert!(rig.did().is_empty(), "it hears nothing any more");
    rig.check(B, app("Two"));
    assert_eq!(rig.said(), [(B, Err(PhoneError::Busy))]);
    rig.pass(19 * MINUTE);
    assert!(rig.did().is_empty());
    rig.pass(MINUTE);
    assert_eq!(rig.did(), [PhoneDo::Kill(helper)]);
    rig.from(helper, FromHelper::Gone { code: None });
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
}

#[test]
fn nothing_it_says_gives_it_more_time_to_end() {
    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    rig.did();
    for _ in 0..19 {
        rig.pass(MINUTE);
        rig.says(helper, TrySaid::Ending { why: "x".into() });
        rig.from(helper, FromHelper::Closed);
        assert!(rig.did().is_empty());
    }
    rig.pass(MINUTE);
    assert_eq!(rig.did(), [PhoneDo::Kill(helper)]);
}

#[test]
fn only_a_helper_of_the_right_version_is_believed_that_nothing_is_left() {
    type Says = fn() -> TrySaid;
    let firsts: [Says; 2] = [
        || TrySaid::Ending { why: "x".into() },
        || TrySaid::Hello {
            version: "1.1".into(),
        },
    ];
    for first in firsts {
        let mut rig = Rig::free();
        rig.check(A, app("One"));
        let helper = rig.started();
        rig.says(helper, first());
        assert_eq!(rig.did(), [PhoneDo::Close(helper)]);
        assert_eq!(rig.said().len(), 1);
        rig.gone(helper, 0);
        assert_eq!(rig.did(), [PhoneDo::Sweep]);
    }
    // Its line ends before it does, and its code says why it couldn't begin.
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.from(helper, FromHelper::Closed);
    assert!(rig.said().is_empty());
    rig.gone(helper, 2);
    assert_eq!(rig.said(), [(A, Err(PhoneError::UnfitPath))]);
}

#[test]
fn one_that_hangs_while_nobody_asks_it_anything_is_ended() {
    let (mut rig, helper) = Rig::ready();
    rig.pass(64 * MINUTE);
    assert!(rig.did().is_empty());
    rig.pass(MINUTE);
    assert!(is_ask(&rig.did(), helper, &STOP));
    rig.pass(20 * MINUTE);
    assert_eq!(rig.did(), [PhoneDo::Kill(helper)]);
}

#[test]
fn a_picture_that_never_comes_ends_the_test() {
    let (mut rig, helper) = Rig::ready();
    rig.read(A);
    let (id, _) = rig.asked(helper);
    rig.answer(helper, id, picture(true));
    rig.pass(50_000);
    let working = PhoneDone::Working(PhoneWork::Reading);
    assert_eq!(rig.said(), [(A, Ok(working))]);
    rig.pass(15 * MINUTE);
    assert!(is_ask(&rig.did(), helper, &STOP));
}

#[test]
fn a_helper_that_ends_before_its_phone_is_told_and_swept_after() {
    let mut rig = Rig::free();
    rig.check(A, app("One"));
    let helper = rig.started();
    rig.hello(helper);
    rig.asked(helper);
    rig.from(helper, FromHelper::Gone { code: Some(1) });
    assert_eq!(rig.said(), [(A, Err(ended("its helper ended")))]);
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
}

#[test]
fn a_check_that_waits_for_the_end_also_waits_for_the_sweep() {
    let (mut rig, helper) = Rig::ready();
    rig.stop(A);
    rig.did();
    rig.check(A, app("One"));
    rig.gone(helper, 1);
    assert_eq!(rig.said(), [(A, Ok(PhoneDone::Ending))]);
    assert_eq!(rig.did(), [PhoneDo::Sweep]);
    rig.swept(Swept::Clean);
    rig.started();
    assert!(rig.said().is_empty());
}

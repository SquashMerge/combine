//! When a newer version of an open page loads by itself, and what a page's script gets from its
//! host: the page service with a host and an engine the test plays.

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use combine_protocol::{ErrorCode, PageData, PageHosts, RequestId, PAGE_ASKS_MAX, PAGE_SAVE_PART};

use super::address::Record;
use super::engine::{ViewEvent, ViewId};
use super::hold::{Hold, HoldEnd};
use super::needs::{Approved, NoUse};
use super::sdk::{Answer, Ask, Refusal, Saves};
use super::service::{FromHost, PageState, USED_FOR};
use super::testing::{page, version, Call, Rig};

const WAIT: Duration = Duration::from_secs(10);
/// Longer than any wait for a page the user doesn't use.
const SOON: Duration = Duration::from_millis(600);

fn newer(version: &str) -> PageState {
    PageState::Newer {
        version: version.to_owned(),
    }
}

/// The host has another version of the page, which it lets load, and hands it out.
fn save(rig: &Rig, text: &str) -> String {
    let version = version(text, &[]);
    rig.changed("p", Some(&version), true);
    rig.answer_list(&version, &[], &[("index.html", text)]);
    rig.answer_file(text);
    version
}

/// The page starts again with this text, as the view `old` was.
fn renewed(rig: &mut Rig, old: ViewId, text: &str) -> ViewId {
    assert_eq!(rig.call(), Call::Close(old));
    let (view, content) = rig.opened();
    assert_eq!(&*content.files.0["index.html"], text.as_bytes());
    assert_eq!(content.resume, Some(old));
    assert!(
        rig.forgets.try_recv().is_err(),
        "it is needed for the new one"
    );
    assert_eq!(content.saves, Saves::Host);
    assert!(matches!(rig.state(), PageState::Loading { .. }));
    rig.view(view, ViewEvent::Loaded);
    assert!(matches!(rig.state(), PageState::Loaded { .. }));
    view
}

#[test]
fn an_idle_page_loads_what_was_saved_by_itself() {
    let mut rig = Rig::new();
    let mut view = rig.shown("one", &[]);
    for text in ["two", "three"] {
        save(&rig, text);
        // Its tile hears of no newer version in between.
        view = renewed(&mut rig, view, text);
    }
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
}

#[test]
fn a_page_in_use_is_offered_the_version_and_gets_it_once_it_rests() {
    let used: [(&str, &[ViewEvent]); 3] = [
        ("pressed", &[ViewEvent::Pressed]),
        ("scrolled", &[ViewEvent::Used]),
        (
            "left",
            &[ViewEvent::Keyboard(true), ViewEvent::Keyboard(false)],
        ),
    ];
    for (how, events) in used {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        for event in events {
            rig.view(view, event.clone());
        }
        let since = Instant::now();
        if how == "pressed" {
            assert_eq!(rig.state(), PageState::Pressed);
        }
        let v2 = save(&rig, "two");
        assert_eq!(rig.state(), newer(&v2), "{how}");
        renewed(&mut rig, view, "two");
        let after = since.elapsed();
        assert!(
            after >= USED_FOR - Duration::from_millis(100),
            "{how}: {after:?}"
        );
    }
}

#[test]
fn a_page_with_the_keyboard_is_left_alone_for_as_long_as_it_has_it() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    thread::sleep(USED_FOR + SOON);
    assert!(rig.calls_nothing());
    // The next version is told as well, and only the last one loads.
    let v3 = save(&rig, "three");
    assert_eq!(rig.state(), newer(&v3));
    rig.view(view, ViewEvent::Keyboard(false));
    renewed(&mut rig, view, "three");
}

#[test]
fn a_press_on_reload_does_not_wait() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    rig.service.reload(page("p"), 1);
    renewed(&mut rig, view, "two");
}

/// What the host says an agent may use.
fn approved() -> Approved {
    let key = "key".to_owned();
    Approved::Page {
        record: Record { key, edition: None },
        hosts: PageHosts::default(),
    }
}

/// An agent's steps are of the version it began with, and the line that offers another would move the
/// page under them.
#[test]
fn a_page_an_agent_uses_hears_of_no_newer_version_until_it_is_done() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let pages = rig.service.handle();
    let hold = Arc::new(Hold::default());
    let named = Some(("an agent".to_owned(), WAIT));
    let used = pages.use_page(page("p"), approved(), Arc::clone(&hold), named);
    let used = used.recv_timeout(WAIT).unwrap().expect("it may use it");
    assert_eq!((used.view, used.version), (view, version("one", &[])));
    let driven = |agent: Option<&str>| PageState::Driven {
        agent: agent.map(str::to_owned),
    };
    assert_eq!(rig.state(), driven(Some("an agent")));
    let v2 = save(&rig, "two");
    thread::sleep(USED_FOR + SOON);
    assert!(rig.calls_nothing());
    assert_eq!(hold.ended(), None);
    pages.unuse(page("p"), hold);
    let since = Instant::now();
    assert_eq!(rig.state(), driven(None));
    assert_eq!(rig.state(), newer(&v2), "and not before");
    // The agent may only be between two calls.
    renewed(&mut rig, view, "two");
    assert!(since.elapsed() >= USED_FOR - Duration::from_millis(100));
}

/// The view may be gone any moment: steps begun in it would end in nothing.
#[test]
fn a_page_about_to_be_replaced_takes_no_agent() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let used = |rig: &Rig| {
        let hold = Arc::new(Hold::default());
        let used = rig
            .service
            .handle()
            .use_page(page("p"), approved(), hold, None);
        used.recv_timeout(WAIT).unwrap().map(|used| used.view)
    };
    *rig.answers.lock().unwrap() = None;
    let v2 = save(&rig, "two");
    assert_eq!(rig.left(), (view, Some(USED_FOR)));
    assert_eq!(used(&rig), Err(NoUse::NotShown));
    assert_eq!(uses_shown(&rig), Err(NoUse::Loading));
    // The user kept it, so an agent may use it again.
    rig.view(view, ViewEvent::Gone(false));
    assert_eq!(rig.state(), newer(&v2));
    assert_eq!(used(&rig), Ok(view));
}

/// An agent asks for the page the user has open.
fn uses_shown(rig: &Rig) -> Result<(ViewId, bool), NoUse> {
    let named = Some(("an agent".to_owned(), WAIT));
    let hold = Arc::new(Hold::default());
    let used = rig
        .service
        .handle()
        .use_page(page("p"), approved(), hold, named);
    let used = used.recv_timeout(WAIT).unwrap();
    used.map(|used| (used.view, used.loaded))
}

/// The agent saved the page a moment ago, and its steps are for what comes of that.
#[test]
fn a_page_that_loads_is_used_once_it_is_there() {
    let mut rig = Rig::new();
    let old = rig.shown("one", &[]);
    save(&rig, "two");
    assert_eq!(rig.call(), Call::Close(old));
    let (view, _) = rig.opened();
    assert!(matches!(rig.state(), PageState::Loading { .. }));
    assert_eq!(uses_shown(&rig), Err(NoUse::Loading));
    rig.view(view, ViewEvent::Loaded);
    assert!(matches!(rig.state(), PageState::Loaded { .. }));
    assert_eq!(uses_shown(&rig), Ok((view, true)));
}

/// What the host says between the request that the view ends and the engine's answer.
#[test]
fn a_version_that_may_load_no_more_takes_no_pages_place() {
    type TakeBack = fn(&Rig, &str);
    let took_back: [(&str, TakeBack); 3] = [
        ("broken", |rig, v2| rig.changed_to("p", v2, true)),
        ("offline", |rig, _| rig.disconnect()),
        ("asks", |rig, _| rig.changed("p", None, false)),
    ];
    for (how, take_back) in took_back {
        for gone in [false, true] {
            let mut rig = Rig::new();
            let view = rig.shown("one", &[]);
            *rig.answers.lock().unwrap() = None;
            let v2 = save(&rig, "two");
            assert_eq!(rig.left(), (view, Some(USED_FOR)));
            let rested = rig.due.lock().unwrap().clone().unwrap();
            assert!(rested.is_due(), "{how}");
            take_back(&rig, &v2);
            let end = Instant::now() + WAIT;
            while rested.is_due() {
                assert!(Instant::now() < end, "{how}: the view would still end");
                thread::sleep(Duration::from_millis(1));
            }
            rig.view(view, ViewEvent::Gone(gone));
            let mut view = view;
            if gone {
                // The engine had ended it just before.
                assert_eq!(rig.call(), Call::Close(view));
                let (again, content) = rig.opened();
                assert_eq!(&*content.files.0["index.html"], b"one");
                rig.view(again, ViewEvent::Loaded);
                view = again;
            }
            thread::sleep(Duration::from_millis(100));
            assert!(rig.calls_nothing(), "{how} {gone}");
            // The user's own Reload still shows the newer one, of which all is here.
            rig.service.reload(page("p"), 1);
            assert_eq!(rig.left(), (view, None));
            rig.view(view, ViewEvent::Gone(true));
            assert_eq!(rig.call(), Call::Close(view));
            let (_, content) = rig.opened();
            let text = &content.files.0["index.html"];
            assert_eq!(&**text, b"two", "{how} {gone}");
        }
    }
}

/// The user's own Reload ends the agent's use, which is told why.
#[test]
fn the_users_reload_ends_an_agents_use() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let hold = Arc::new(Hold::default());
    let used = rig
        .service
        .handle()
        .use_page(page("p"), approved(), Arc::clone(&hold), None);
    used.recv_timeout(WAIT).unwrap().expect("it may use it");
    save(&rig, "two");
    rig.service.reload(page("p"), 1);
    renewed(&mut rig, view, "two");
    assert_eq!(hold.ended(), Some(HoldEnd::PageGone));
}

/// The version is due, and the user's input comes just then: the engine sees it first.
#[test]
fn input_at_the_last_moment_keeps_the_page() {
    // The page's thread hears of the input before the engine's answer, after it, or never.
    for told in ["before", "after", "never"] {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        *rig.answers.lock().unwrap() = None;
        let v2 = save(&rig, "two");
        assert_eq!(rig.left(), (view, Some(USED_FOR)));
        let since = Instant::now();
        if told == "before" {
            rig.view(view, ViewEvent::Used);
        }
        rig.view(view, ViewEvent::Gone(false));
        if told == "after" {
            rig.view(view, ViewEvent::Used);
        }
        assert_eq!(rig.state(), newer(&v2), "{told}");
        assert!(rig.calls_nothing(), "{told}");
        *rig.answers.lock().unwrap() = Some(true);
        renewed(&mut rig, view, "two");
        assert!(since.elapsed() >= USED_FOR - Duration::from_millis(100));
    }
}

/// A key pressed while the page is about to go gives it the keyboard, for as long as it likes.
#[test]
fn a_page_typed_in_at_the_last_moment_stays_until_it_is_left() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    *rig.answers.lock().unwrap() = Some(false);
    rig.view(view, ViewEvent::Keyboard(true));
    rig.view(view, ViewEvent::Keyboard(false));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    // It is asked again each time the page seems to rest.
    for _ in 0..2 {
        assert_eq!(rig.left().0, view);
    }
    rig.view(view, ViewEvent::Keyboard(true));
    *rig.answers.lock().unwrap() = Some(true);
    thread::sleep(USED_FOR + SOON);
    assert!(rig.calls_nothing());
    rig.view(view, ViewEvent::Keyboard(false));
    renewed(&mut rig, view, "two");
}

#[test]
fn a_version_that_waits_does_not_load_while_the_files_are_no_page() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    rig.changed_to("p", &v2, true);
    rig.view(view, ViewEvent::Keyboard(false));
    thread::sleep(USED_FOR + SOON);
    // The list says it too, and a notice of something else doesn't take it back.
    rig.list_with(&[("p", &v2, &[], "key")], |panel| {
        if let Some(page) = &mut panel.page {
            page.problem = Some("page/index.html is missing".to_owned());
        }
    });
    rig.changed_to("p", &v2, true);
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
    rig.changed_to("p", &v2, false);
    renewed(&mut rig, view, "two");
}

#[test]
fn the_user_reloads_also_what_is_broken_or_in_use() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    *rig.answers.lock().unwrap() = Some(false);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    rig.changed_to("p", &v2, true);
    rig.service.reload(page("p"), 1);
    assert_eq!(rig.left(), (view, None), "it is asked where it is");
    renewed(&mut rig, view, "two");
}

/// The engine has the page say where it is scrolled to. One that hangs says nothing.
#[test]
fn a_page_that_hangs_is_reloaded_all_the_same() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    *rig.answers.lock().unwrap() = None;
    let since = Instant::now();
    rig.service.reload(page("p"), 1);
    // Once more changes nothing.
    rig.service.reload(page("p"), 1);
    let new = renewed(&mut rig, view, "one");
    assert!(since.elapsed() >= Duration::from_millis(450));
    // The late answer is of a view that is no more.
    rig.view(view, ViewEvent::Gone(true));
    assert_eq!(rig.left(), (view, None));
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
    // One that is dropped meanwhile isn't opened again.
    rig.service.reload(page("p"), 1);
    assert_eq!(rig.left(), (new, None));
    rig.service.drop_page(page("p"), 1);
    assert_eq!(rig.call(), Call::Close(new));
    rig.view(new, ViewEvent::Gone(true));
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
}

#[test]
fn a_hidden_page_loads_when_it_is_shown() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.service.show(page("p"), 1, false);
    assert_eq!(rig.call(), Call::Show(view, false));
    save(&rig, "two");
    save(&rig, "three");
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
    rig.service.show(page("p"), 1, true);
    assert_eq!(rig.call(), Call::Show(view, true));
    renewed(&mut rig, view, "three");
    // Another tile shows it: the same.
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.service.show(page("p"), 1, false);
    assert_eq!(rig.call(), Call::Show(view, false));
    save(&rig, "two");
    rig.open("p", 2);
    assert_eq!(rig.call(), Call::Place(view));
    assert_eq!(rig.call(), Call::Show(view, true));
    assert!(matches!(rig.state(), PageState::Loaded { .. }));
    renewed(&mut rig, view, "two");
}

#[test]
fn a_page_that_never_loads_is_replaced_though_it_is_not_to_be_seen() {
    let mut rig = Rig::new();
    let v1 = version("one", &[]);
    rig.connect(1);
    rig.list(&[("p", &v1, &[], "key")]);
    rig.service.open(page("p"), 1, Default::default(), false);
    assert!(matches!(rig.state(), PageState::Loading { .. }));
    rig.answer_list(&v1, &[], &[("index.html", "one")]);
    rig.answer_file("one");
    let (view, _) = rig.opened();
    save(&rig, "two");
    renewed(&mut rig, view, "two");
}

#[test]
fn saves_that_follow_each_other_give_one_reload_of_the_last() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let view = {
        save(&rig, "two");
        renewed(&mut rig, view, "two")
    };
    for text in ["three", "four", "five"] {
        save(&rig, text);
    }
    renewed(&mut rig, view, "five");
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
}

#[test]
fn a_version_that_needs_a_click_never_loads_by_itself() {
    // It comes as one that waits for the user, or is taken back while the page is in use.
    for waits_already in [false, true] {
        let mut rig = Rig::new();
        let view = rig.shown("one", &[]);
        let v2 = version("two", &[]);
        if waits_already {
            rig.view(view, ViewEvent::Keyboard(true));
            save(&rig, "two");
            assert_eq!(rig.state(), newer(&v2));
        }
        rig.changed("p", Some(&v2), false);
        assert_eq!(rig.call(), Call::Close(view));
        assert_eq!(rig.state(), PageState::NotAllowed);
        rig.view(view, ViewEvent::Keyboard(false));
        thread::sleep(USED_FOR + SOON);
        assert!(rig.calls_nothing());
        assert!(rig.asked_nothing());
    }
}

#[test]
fn a_version_that_waits_when_its_host_goes_loads_once_the_host_confirms_it() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    rig.disconnect();
    rig.view(view, ViewEvent::Keyboard(false));
    thread::sleep(USED_FOR + SOON);
    assert!(rig.calls_nothing(), "the page runs on as it is");
    rig.connect(2);
    rig.answer_list(&v2, &[], &[("index.html", "two")]);
    renewed(&mut rig, view, "two");
}

#[test]
fn a_version_that_came_while_the_page_was_hidden_is_offered_when_its_host_is_away() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.service.show(page("p"), 1, false);
    assert_eq!(rig.call(), Call::Show(view, false));
    let v2 = save(&rig, "two");
    rig.disconnect();
    rig.service.show(page("p"), 1, true);
    assert_eq!(rig.call(), Call::Show(view, true));
    assert_eq!(rig.state(), newer(&v2));
    // The user may have it without the host, as before.
    rig.service.reload(page("p"), 1);
    renewed(&mut rig, view, "two");
}

#[test]
fn a_change_that_is_undone_takes_the_offer_back() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    rig.view(view, ViewEvent::Keyboard(true));
    let v2 = save(&rig, "two");
    assert_eq!(rig.state(), newer(&v2));
    rig.changed("p", Some(&version("one", &[])), true);
    assert_eq!(rig.state(), PageState::NotNewer);
    rig.view(view, ViewEvent::Keyboard(false));
    thread::sleep(USED_FOR + SOON);
    assert!(rig.calls_nothing());
}

#[test]
fn a_page_whose_files_are_no_page_stays() {
    let mut rig = Rig::new();
    rig.shown("one", &[]);
    let v1 = version("one", &[]);
    rig.list_with(&[("p", &v1, &[], "key")], |panel| {
        if let Some(page) = &mut panel.page {
            page.problem = Some("page/index.html is missing".to_owned());
        }
    });
    thread::sleep(SOON);
    assert!(rig.calls_nothing());
    assert!(rig.asked_nothing());
}

#[test]
fn cleared_data_starts_the_page_from_the_top() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let before = rig.store;
    rig.service.clear(page("p")).unwrap();
    assert_eq!(rig.call(), Call::Close(view));
    let (new, content) = rig.opened();
    assert_eq!(content.resume, None);
    assert_eq!(rig.forgets.try_recv(), Ok(view));
    assert_eq!(rig.call(), Call::Delete(before));
    rig.delete_done(before, true);
    // Nor does any view follow that of a panel that is gone.
    rig.list(&[]);
    assert_eq!(rig.call(), Call::Close(new));
    let end = Duration::from_secs(5);
    assert_eq!(rig.forgets.recv_timeout(end), Ok(new));
}

fn asks(rig: &Rig, view: ViewId, call: u64, ask: Ask) {
    rig.view(view, ViewEvent::Asked { call, ask });
}

fn loaded(rig: &Rig, request: RequestId, bytes: &[u8]) {
    rig.say(FromHost::Data(PageData {
        request,
        offset: 0,
        size: bytes.len() as u64,
        bytes: bytes.to_vec(),
    }));
}

fn code(call: Call) -> (u64, &'static str) {
    match call {
        Call::Answer(_, call, Err(refusal)) => (call, refusal.code),
        other => panic!("no refusal: {other:?}"),
    }
}

#[test]
fn a_page_gets_and_keeps_only_its_own_data() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let answer = |call, answer: Answer| Call::Answer(view, call, answer);
    asks(&rig, view, 1, Ask::Load);
    let (request, of, ask) = rig.data();
    assert_eq!((&*of, ask), ("p key", Ask::Load));
    loaded(&rig, request, b"");
    assert_eq!(rig.call(), answer(1, Ok(None)));

    asks(&rig, view, 2, Ask::Save("[1]".to_owned()));
    asks(&rig, view, 3, Ask::Load);
    let (saving, of, ask) = rig.data();
    assert_eq!((&*of, ask), ("p key", Ask::Save("[1]".to_owned())));
    let (loading, ..) = rig.data();
    loaded(&rig, loading, "\"ü\"".as_bytes());
    assert_eq!(rig.call(), answer(3, Ok(Some("\"ü\"".to_owned()))));
    rig.say(FromHost::Decided(saving));
    assert_eq!(rig.call(), answer(2, Ok(None)));

    asks(&rig, view, 4, Ask::Load);
    loaded(&rig, rig.data().0, b"\xff");
    assert_eq!(code(rig.call()), (4, "failed"));
    // A view that is no more is answered, and asks no host.
    asks(&rig, ViewId(view.0 + 7), 1, Ask::Load);
    // A save shows no version and asks for none.
    thread::sleep(SOON);
    assert!(rig.no_data() && rig.calls_nothing() && rig.asked_nothing());
}

#[test]
fn a_refusal_and_a_lost_connection_are_told_to_the_page() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    for (host, page) in [
        (ErrorCode::NotApproved, "not_allowed"),
        (ErrorCode::UnknownPanel, "not_allowed"),
        (ErrorCode::InvalidRequest, "failed"),
        (ErrorCode::Internal, "failed"),
    ] {
        asks(&rig, view, 5, Ask::Save("1".to_owned()));
        rig.say(FromHost::Error {
            request: rig.data().0,
            code: host,
            message: "why".to_owned(),
        });
        assert_eq!(code(rig.call()), (5, page));
    }
    asks(&rig, view, 6, Ask::Save("1".to_owned()));
    rig.data();
    rig.disconnect();
    assert_eq!(rig.call(), Call::Answer(view, 6, Err(Refusal::lost(true))));
    asks(&rig, view, 7, Ask::Save("1".to_owned()));
    assert_eq!(rig.call(), Call::Answer(view, 7, Err(Refusal::offline())));
    assert!(rig.no_data());
}

#[test]
fn a_page_made_anew_is_asked_for_by_its_own_key() {
    let mut rig = Rig::new();
    let old = rig.shown("one", &[]);
    rig.key = "another".to_owned();
    rig.changed("p", Some(&version("one", &[])), true);
    assert_eq!(rig.call(), Call::Close(old));
    rig.answer_list(&version("one", &[]), &[], &[("index.html", "one")]);
    let (view, _) = rig.opened();
    asks(&rig, view, 1, Ask::Load);
    assert_eq!(rig.data().1, "p another");
}

#[test]
fn a_text_goes_to_the_host_in_parts_as_they_arrive() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let text = "1".repeat(PAGE_SAVE_PART + 9);
    asks(&rig, view, 1, Ask::Save(text));
    let (request, ..) = rig.data();
    let part = || rig.parts.recv_timeout(SOON).ok();
    assert_eq!(part(), Some((request, PAGE_SAVE_PART)));
    assert_eq!(part(), None, "a key typed now would wait behind it");
    rig.say(FromHost::Arrived(request));
    assert_eq!(part(), Some((request, 9)));
    rig.say(FromHost::Decided(request));
    assert_eq!(rig.call(), Call::Answer(view, 1, Ok(None)));
}

/// A denial, taken back at once, and an update: what the view before wanted saved goes nowhere.
#[test]
fn a_page_that_ended_saves_nothing_more() {
    let v1 = version("one", &[]);
    let long = "1".repeat(PAGE_SAVE_PART + 9);
    for (update, by_list) in [(false, false), (false, true), (true, false), (true, true)] {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        // One save is between two parts, and another waits behind it.
        asks(&rig, view, 1, Ask::Save(long.clone()));
        asks(&rig, view, 2, Ask::Save("2".to_owned()));
        let (request, ..) = rig.data();
        let part = |rig: &Rig| rig.parts.recv_timeout(SOON).ok();
        assert_eq!(part(&rig), Some((request, PAGE_SAVE_PART)));
        if update {
            rig.edition = Some("e2".to_owned());
        } else if by_list {
            rig.list_with(&[("p", &v1, &[], "key")], |panel| {
                if let Some(page) = &mut panel.page {
                    page.ask = Some(combine_protocol::PageAskReason::Panel);
                }
            });
        } else {
            rig.changed("p", Some(&v1), false);
        }
        if by_list {
            rig.list(&[("p", &v1, &[], "key")]);
        } else {
            rig.changed("p", Some(&v1), true);
        }
        assert_eq!(rig.call(), Call::Close(view));
        rig.say(FromHost::Arrived(request));
        assert_eq!(part(&rig), None, "update: {update}, list: {by_list}");
        // The host refuses the save that was cut, and has room for the next page's.
        rig.say(FromHost::Error {
            request,
            code: ErrorCode::NotApproved,
            message: "why".to_owned(),
        });
        assert_eq!(code(rig.call()), (1, "not_allowed"));
        thread::sleep(SOON);
        assert!(rig.no_data() && rig.calls_nothing());
        rig.answer_list(&v1, &[], &[("index.html", "one")]);
        let (view, _) = rig.opened();
        asks(&rig, view, 1, Ask::Save("3".to_owned()));
        assert_eq!(rig.data().2, Ask::Save("3".to_owned()));
    }
}

/// Its tile is gone when the denial comes, so there is no view to close.
#[test]
fn a_denial_ends_what_a_closed_page_left_behind() {
    let v1 = version("one", &[]);
    for by_list in [false, true] {
        let mut rig = Rig::new();
        let view = rig.shown_plugins("one", "e1");
        asks(&rig, view, 1, Ask::Save("1".to_owned()));
        asks(&rig, view, 2, Ask::Save("2".to_owned()));
        let (request, ..) = rig.data();
        rig.service.drop_page(page("p"), 1);
        assert_eq!(rig.call(), Call::Close(view));
        if by_list {
            rig.list(&[]);
            assert_eq!(rig.call(), Call::Delete(rig.store));
        } else {
            rig.changed("p", Some(&v1), false);
        }
        rig.changed("p", Some(&v1), true);
        rig.say(FromHost::Decided(request));
        assert_eq!(rig.call(), Call::Answer(view, 1, Ok(None)));
        thread::sleep(SOON);
        assert!(rig.no_data(), "list: {by_list}");
    }
}

#[test]
fn a_page_waits_for_its_turn_and_every_call_is_answered() {
    let mut rig = Rig::new();
    let view = rig.shown("one", &[]);
    let max = PAGE_ASKS_MAX as u64;
    for call in 0..max + 3 {
        asks(&rig, view, call, Ask::Load);
    }
    let sent: Vec<_> = (0..max).map(|_| rig.data().0).collect();
    thread::sleep(SOON);
    assert!(rig.no_data() && rig.calls_nothing(), "more than it takes");
    for request in sent {
        loaded(&rig, request, b"1");
    }
    for _ in 0..3 {
        loaded(&rig, rig.data().0, b"1");
    }
    for call in 0..max + 3 {
        let one = Ok(Some("1".to_owned()));
        assert_eq!(rig.call(), Call::Answer(view, call, one));
    }
    // Of the saves that wait only the last is sent, and each is told how it went.
    for (call, text) in [(20, "20"), (21, "21"), (22, "22")] {
        asks(&rig, view, call, Ask::Save(text.to_owned()));
    }
    let (first, _, ask) = rig.data();
    assert_eq!(ask, Ask::Save("20".to_owned()));
    thread::sleep(SOON);
    assert!(rig.no_data(), "one text at a time");
    rig.say(FromHost::Decided(first));
    assert_eq!(rig.call(), Call::Answer(view, 20, Ok(None)));
    let (second, _, ask) = rig.data();
    assert_eq!(ask, Ask::Save("22".to_owned()));
    rig.say(FromHost::Decided(second));
    for call in [21, 22] {
        assert_eq!(rig.call(), Call::Answer(view, call, Ok(None)));
    }
    // The connection ends: what the host never got is known not to be saved.
    for call in [30, 31] {
        asks(&rig, view, call, Ask::Save("3".to_owned()));
    }
    rig.data();
    rig.disconnect();
    assert_eq!(rig.call(), Call::Answer(view, 30, Err(Refusal::lost(true))));
    assert_eq!(rig.call(), Call::Answer(view, 31, Err(Refusal::offline())));
}

#![cfg(feature = "test-support")]
//! View refreshes against a running daemon with a fake backend and held loaders.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use combine_protocol::{
    ClientMessage, DaemonMessage, ErrorCode, ErrorMessage, PanelRefreshProvenance,
    PanelRefreshRequested, PanelRefreshRequestedOutcome, PanelState, RequestId,
    RequestPanelRefresh, ResultAnnouncement, SelectionJson, SelectionReason, SetSelection,
    UnwatchLayout,
};
use combined::testing::WireClient;
use panel_support::{watch_panels, ANSWER_WAIT};
use plugin_support::{World, QUIET};
use serde_json::json;

use PanelRefreshProvenance::{Automatic, Gesture};
use PanelRefreshRequestedOutcome::{Admitted, Ignored};

fn drawn(world: &World, panel: &str, after: Option<u64>) -> ResultAnnouncement {
    world
        .entry_until(panel, |entry| {
            entry
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|result| Some(result.result_id) != after)
        })
        .plugin
        .unwrap()
        .announcement
        .unwrap()
}

fn refresh(
    world: &World,
    number: u64,
    panel: &str,
    draw: &ResultAnnouncement,
    provenance: PanelRefreshProvenance,
) -> RequestPanelRefresh {
    RequestPanelRefresh {
        request: RequestId(number),
        space: world.space.0.clone(),
        panel: panel.to_owned(),
        result_id: Some(draw.result_id),
        revision: None,
        target_generation: draw.target_generation,
        provenance,
    }
}

fn response(
    message: &DaemonMessage,
    request: RequestId,
) -> Option<Result<PanelRefreshRequested, ErrorMessage>> {
    match message {
        DaemonMessage::PanelRefreshRequested(answer) if answer.request == request => {
            Some(Ok(answer.clone()))
        }
        DaemonMessage::Error(error) if error.request == Some(request) => Some(Err(error.clone())),
        _ => None,
    }
}

fn ask(
    world: &World,
    client: &mut WireClient,
    refresh: RequestPanelRefresh,
) -> Result<PanelRefreshRequestedOutcome, ErrorCode> {
    client.send(&ClientMessage::RequestPanelRefresh(refresh.clone()));
    answer(world, client, &refresh)
}

fn answer(
    world: &World,
    client: &WireClient,
    refresh: &RequestPanelRefresh,
) -> Result<PanelRefreshRequestedOutcome, ErrorCode> {
    match world
        .next(client, ANSWER_WAIT, |message| {
            response(message, refresh.request)
        })
        .expect("correlated reply")
    {
        Ok(answer) => {
            assert_eq!(answer.space, refresh.space);
            assert_eq!(answer.panel, refresh.panel);
            Ok(answer.outcome)
        }
        Err(error) => {
            assert_eq!(error.attachment, None);
            Err(error.code)
        }
    }
}

fn rewatch_offer(world: &mut World, panel: &str) -> Option<ResultAnnouncement> {
    plugin_support::entry(&world.rewatch().1, panel)
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .clone()
}

#[test]
fn manual_automatic_is_ignored_but_a_gesture_answers_while_the_loader_is_held() {
    let mut world = World::selection();
    let draw = rewatch_offer(&mut world, "issues").unwrap_or_else(|| drawn(&world, "issues", None));
    let mut observer = world.rig.client();
    watch_panels(&mut observer, &world.space, 801);
    let automatic = RequestPanelRefresh {
        target_generation: None,
        ..refresh(&world, 802, "issues", &draw, Automatic)
    };
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(automatic.clone()));
    assert_eq!(
        world.next(&world.client, ANSWER_WAIT, |message| response(
            message,
            automatic.request
        )),
        Some(Ok(PanelRefreshRequested {
            request: automatic.request,
            space: world.space.0.clone(),
            panel: "issues".to_owned(),
            outcome: Ignored,
        }))
    );
    assert_eq!(world.engine.runs(), 2, "Manual must not start another run");

    let gesture = RequestPanelRefresh {
        request: RequestId(803),
        provenance: Gesture,
        ..automatic
    };
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(gesture.clone()));
    assert_eq!(
        world.next(&world.client, ANSWER_WAIT, |message| response(
            message,
            gesture.request
        )),
        Some(Ok(PanelRefreshRequested {
            request: gesture.request,
            space: world.space.0.clone(),
            panel: "issues".to_owned(),
            outcome: Admitted,
        }))
    );
    assert!(
        world.engine.wait_for_runs(3),
        "the gesture starts the held run"
    );
    assert!(world.engine.run(2).scheduled);
    assert!(world
        .next(&observer, QUIET, |message| response(
            message,
            gesture.request
        ))
        .is_none());
    world.finish(2, "[]");
    assert!(
        world
            .next(&world.client, QUIET, |message| response(
                message,
                gesture.request
            ))
            .is_none(),
        "loader completion must not answer the invoke again"
    );
}

#[test]
fn a_shared_gesture_checks_the_announced_generation_before_admission() {
    let mut world = World::selection();
    let draw = rewatch_offer(&mut world, "issues").unwrap_or_else(|| drawn(&world, "issues", None));
    let generation = draw
        .target_generation
        .expect("shared announcement generation");
    let exact = refresh(&world, 809, "issues", &draw, Gesture);
    let stale = RequestPanelRefresh {
        request: RequestId(808),
        target_generation: Some(generation - 1),
        ..exact.clone()
    };
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(stale.clone()));
    assert_eq!(
        answer(&world, &world.client, &stale),
        Ok(Ignored),
        "a stale generation cannot refresh even the current shared base"
    );
    assert_eq!(world.engine.runs(), 2);
    assert_eq!(rewatch_offer(&mut world, "issues"), Some(draw));

    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(exact.clone()));
    assert_eq!(answer(&world, &world.client, &exact), Ok(Admitted));
    assert!(world.engine.wait_for_runs(3));
    assert_eq!(world.engine.runs(), 3);
    world.finish(2, "[]");
    assert!(
        world
            .next(&world.client, QUIET, |message| response(
                message,
                exact.request
            ))
            .is_none(),
        "loader completion must not send a second reply"
    );
}

#[test]
fn a_followed_refresh_uses_only_the_requesters_offered_base_and_generation() {
    let mut world = World::selection();
    world
        .client
        .send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(810),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(
                json!({
                    "backend":"github","site":"github.com","scope":"demo/project","id":"7"
                })
                .to_string(),
            )
            .unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        }));
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, "[]");
    let draw = drawn(&world, "detail", None);
    let generation = draw.target_generation.expect("a dependent draw");
    let mut other = world.rig.client();
    watch_panels(&mut other, &world.space, 811);
    let mut ask_other = refresh(&world, 812, "detail", &draw, Gesture);
    assert_eq!(
        ask(&world, &mut other, ask_other.clone()),
        Ok(Ignored),
        "another watch has no such offer"
    );
    ask_other.request = RequestId(813);
    ask_other.panel = "issues".to_owned();
    assert_eq!(
        ask(&world, &mut other, ask_other),
        Ok(Ignored),
        "an unrelated base cannot refresh a shared panel"
    );

    let gesture = refresh(&world, 816, "detail", &draw, Gesture);
    for (request, target_generation) in [(814, None), (815, Some(generation - 1))] {
        let stale = RequestPanelRefresh {
            request: RequestId(request),
            target_generation,
            ..gesture.clone()
        };
        world
            .client
            .send(&ClientMessage::RequestPanelRefresh(stale.clone()));
        assert_eq!(
            answer(&world, &world.client, &stale),
            Ok(Ignored),
            "a client draw requires its exact generation, got {target_generation:?}"
        );
        assert_eq!(world.engine.runs(), 3);
        assert_eq!(rewatch_offer(&mut world, "detail").as_ref(), Some(&draw));
    }
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(gesture.clone()));
    assert_eq!(answer(&world, &world.client, &gesture), Ok(Admitted));
    assert!(world.engine.wait_for_runs(4));
    assert_eq!(world.engine.runs(), 4);
    assert_eq!(
        world.engine.run(3).request.selection,
        world.engine.run(2).request.selection
    );
    world.finish(3, "[]");
    let next = drawn(&world, "detail", Some(draw.result_id));
    assert_ne!(next.result_id, draw.result_id);
    assert!(
        world
            .next(&world.client, QUIET, |message| response(
                message,
                gesture.request
            ))
            .is_none(),
        "loader completion must not send a second reply"
    );
}

#[test]
fn invalid_targets_are_correlated_operational_errors_and_start_no_work() {
    let mut world = World::start();
    world.panel("unapproved", "jira@1/log");
    world.write(
        "panels/readme/panel.json",
        r#"{"version":1,"renderer":"markdown"}"#,
    );
    world.write("panels/readme/content.md", "# Notes");
    world.watch_entry("unapproved", |panel| panel.state == PanelState::Untrusted);
    world.rig.wait_state("readme", PanelState::Validated);
    let mut client = world.rig.client();
    let mut refresh = RequestPanelRefresh {
        request: RequestId(820),
        space: world.space.0.clone(),
        panel: "unapproved".to_owned(),
        result_id: Some(1),
        revision: None,
        target_generation: None,
        provenance: Gesture,
    };
    assert_eq!(
        ask(&world, &mut client, refresh.clone()),
        Err(ErrorCode::InvalidRequest)
    );
    watch_panels(&mut client, &world.space, 821);
    for (number, space, panel, code) in [
        (
            822,
            world.space.0.as_str(),
            "unapproved",
            ErrorCode::InvalidRequest,
        ),
        (
            823,
            world.space.0.as_str(),
            "missing",
            ErrorCode::UnknownPanel,
        ),
        (
            824,
            world.space.0.as_str(),
            "../unapproved",
            ErrorCode::InvalidRequest,
        ),
        (825, "/missing", "unapproved", ErrorCode::UnknownSpace),
        (
            826,
            world.space.0.as_str(),
            "readme",
            ErrorCode::InvalidRequest,
        ),
    ] {
        refresh.request = RequestId(number);
        refresh.space = space.to_owned();
        refresh.panel = panel.to_owned();
        assert_eq!(ask(&world, &mut client, refresh.clone()), Err(code));
    }
    client.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    refresh.request = RequestId(827);
    refresh.space = world.space.0.clone();
    refresh.panel = "unapproved".to_owned();
    assert_eq!(
        ask(&world, &mut client, refresh),
        Err(ErrorCode::InvalidRequest)
    );
    assert_eq!(world.engine.runs(), 0);
}

/// A Retry (#425): a gesture that names no drawn result, only the failure shown: the panel's
/// revision and the failed run's target generation.
fn retry(world: &World, number: u64, panel: &str, shown: (u64, u64)) -> RequestPanelRefresh {
    RequestPanelRefresh {
        request: RequestId(number),
        space: world.space.0.clone(),
        panel: panel.to_owned(),
        result_id: None,
        revision: Some(shown.0),
        target_generation: Some(shown.1),
        provenance: Gesture,
    }
}

fn send(
    world: &mut World,
    refresh: RequestPanelRefresh,
) -> Result<PanelRefreshRequestedOutcome, ErrorCode> {
    world
        .client
        .send(&ClientMessage::RequestPanelRefresh(refresh.clone()));
    answer(world, &world.client, &refresh)
}

/// The failure shown once the panel's entry is Failed with `message` and no result: its revision
/// and the failed run's target generation.
fn failed_with(world: &World, panel: &str, message: &str) -> (u64, u64) {
    let failed = world.entry_until(panel, |entry| {
        entry.state == PanelState::Failed
            && entry
                .error
                .as_ref()
                .is_some_and(|error| error.message.contains(message))
    });
    let plugin = failed.plugin.unwrap();
    assert!(plugin.announcement.is_none());
    (
        failed.revision,
        plugin
            .failed_generation
            .expect("a failed panel with no result names its failed run"),
    )
}

fn fail_run_with(world: &World, i: usize, summary: &str) {
    world.engine.finish(
        i,
        Ok(combined::ports::LoaderRun {
            output: combined::ports::LoaderOutput::Failed(combined::ports::LoaderFailure {
                code: combined::ports::RunErrorCode::LoaderError,
                summary: summary.to_owned(),
                loader_message: None,
            }),
            trace: combined::ports::Trace::new(),
            finished_ms: plugin_support::finished_ms(),
            stream: None,
        }),
    );
}

#[test]
fn a_retry_reruns_only_the_failure_shown_once_and_is_ignored_once_offered() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.approve_directly("p");
    assert!(world.engine.wait_for_runs(1));
    fail_run_with(&world, 0, "the source timed out");
    let shown = failed_with(&world, "p", "the source timed out");

    let mut stranger = world.rig.client();
    assert_eq!(
        ask(&world, &mut stranger, retry(&world, 830, "p", shown)),
        Err(ErrorCode::InvalidRequest),
        "a connection that doesn't watch the space can't retry"
    );
    for (number, revision, generation) in [
        (831, Some(shown.0 + 1), shown.1),
        (832, Some(shown.0 - 1), shown.1),
        (833, None, shown.1),
        (838, Some(shown.0), shown.1 + 1),
        (839, Some(shown.0), shown.1 - 1),
    ] {
        let stale = RequestPanelRefresh {
            revision,
            target_generation: Some(generation),
            ..retry(&world, number, "p", shown)
        };
        assert_eq!(
            send(&mut world, stale),
            Ok(Ignored),
            "a retry names the failure shown, not {revision:?} at {generation}"
        );
    }
    assert_eq!(world.engine.runs(), 1);

    let first = retry(&world, 834, "p", shown);
    assert_eq!(send(&mut world, first.clone()), Ok(Admitted));
    assert!(world.engine.wait_for_runs(2), "the retry runs the loader");
    assert!(world.engine.run(1).scheduled);
    let duplicate = retry(&world, 835, "p", shown);
    assert_eq!(
        send(&mut world, duplicate),
        Ok(Ignored),
        "a duplicate behind the held retry neither admits nor supersedes it"
    );
    assert_eq!(world.engine.runs(), 2);

    fail_run_with(&world, 1, "the source timed out again");
    let again = failed_with(&world, "p", "the source timed out again");
    assert_eq!(again.0, shown.0);
    assert_ne!(again.1, shown.1, "each failed run has its own generation");
    let late = retry(&world, 836, "p", shown);
    assert_eq!(
        send(&mut world, late),
        Ok(Ignored),
        "a retry of the first failure can't rerun the second"
    );
    assert_eq!(world.engine.runs(), 2);
    let fresh = retry(&world, 840, "p", again);
    assert_eq!(
        send(&mut world, fresh),
        Ok(Admitted),
        "the failure now shown can be retried"
    );
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &plugin_support::log_result(1));
    let draw = drawn(&world, "p", None);
    assert!(
        world
            .next(&world.client, QUIET, |message| response(
                message,
                first.request
            ))
            .is_none(),
        "loader completion must not answer the retry again"
    );

    let offered = retry(&world, 837, "p", again);
    assert_eq!(
        send(&mut world, offered),
        Ok(Ignored),
        "with a result offered, a retry that names none is behind its offer"
    );
    assert_eq!(world.engine.runs(), 3);
    assert_eq!(rewatch_offer(&mut world, "p").as_ref(), Some(&draw));
}

fn select(world: &mut World, request: u64, id: &str) {
    world
        .client
        .send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(request),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(
                json!({
                    "backend":"github","site":"github.com","scope":"demo/project","id":id
                })
                .to_string(),
            )
            .unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        }));
}

#[test]
fn a_retry_reruns_a_followed_panel_for_the_requesters_current_failure_only() {
    let mut world = World::selection();
    select(&mut world, 840, "7");
    assert!(world.engine.wait_for_runs(3));
    fail_run_with(&world, 2, "issue 7 timed out");
    let seven = failed_with(&world, "detail", "issue 7 timed out");

    let mut other = world.rig.client();
    watch_panels(&mut other, &world.space, 841);
    assert_eq!(
        ask(&world, &mut other, retry(&world, 842, "detail", seven)),
        Err(ErrorCode::InvalidRequest),
        "a watch with no followed value has nothing to retry"
    );
    assert_eq!(world.engine.runs(), 3);

    let first = retry(&world, 843, "detail", seven);
    assert_eq!(send(&mut world, first), Ok(Admitted));
    assert!(world.engine.wait_for_runs(4));
    assert_eq!(
        world.engine.run(3).request.selection,
        world.engine.run(2).request.selection
    );
    let duplicate = retry(&world, 844, "detail", seven);
    assert_eq!(
        send(&mut world, duplicate),
        Ok(Ignored),
        "a duplicate behind the held retry is ignored"
    );
    fail_run_with(&world, 3, "issue 7 timed out again");
    let seven = failed_with(&world, "detail", "issue 7 timed out again");

    // A newer selection replaces the failure shown. Issue 7's retry, still on its way, can't
    // run issue 8's target in its place: not while issue 8's run is held, nor once it failed.
    select(&mut world, 845, "8");
    assert!(world.engine.wait_for_runs(5));
    let held = retry(&world, 846, "detail", seven);
    assert_eq!(
        send(&mut world, held),
        Ok(Ignored),
        "a retry behind a newer selection's admission is ignored"
    );
    fail_run_with(&world, 4, "issue 8 timed out");
    let eight = failed_with(&world, "detail", "issue 8 timed out");
    let late = retry(&world, 847, "detail", seven);
    assert_eq!(
        send(&mut world, late),
        Ok(Ignored),
        "issue 7's retry can't rerun issue 8's failure"
    );
    assert_eq!(world.engine.runs(), 5);
    let fresh = retry(&world, 848, "detail", eight);
    assert_eq!(send(&mut world, fresh), Ok(Admitted));
    assert!(world.engine.wait_for_runs(6));
    assert_eq!(
        world.engine.run(5).request.selection,
        world.engine.run(4).request.selection
    );
    world.finish(5, "[]");
    drawn(&world, "detail", None);
}

#[test]
fn a_retry_of_an_unapproved_panel_is_refused_and_starts_no_work() {
    let mut world = World::start();
    world.panel("unapproved", "jira@1/log");
    let entry = world.watch_entry("unapproved", |panel| panel.state == PanelState::Untrusted);
    assert_eq!(entry.plugin.unwrap().failed_generation, None);
    let mut client = world.rig.client();
    watch_panels(&mut client, &world.space, 850);
    assert_eq!(
        ask(
            &world,
            &mut client,
            retry(&world, 851, "unapproved", (entry.revision, 1))
        ),
        Err(ErrorCode::InvalidRequest)
    );
    assert_eq!(world.engine.runs(), 0);
}

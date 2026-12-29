#![cfg(feature = "test-support")]
//! Paging on the client wire: `request_page`, the correlated `page_requested`, the kept pages an
//! announcement lists, and a later page pulled with `get_panel_result`. Over the running server
//! with a held loader engine and an inline plugin, `pager`.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use combine_protocol::{
    write_message, ChosenIn, ClientMessage, DaemonMessage, ErrorCode, ErrorMessage, GetPanelResult,
    PageRefusalCode, PageRequested, PageRequestedOutcome, PanelResult, PanelState, Panels,
    RequestId, RequestPage, ResultAnnouncement, ResultMark, SelectionJson, SelectionReason,
    SelectionSetOutcome, SetSelection, UnwatchLayout, WatchLayout,
};
use combined::model::{Scope, SpaceId};
use combined::ports::PageContext;
use combined::testing::WireClient;
use panel_support::ANSWER_WAIT;
use plugin_support::{entry, World, LOADER, QUIET};
use serde_json::{json, Value};
use std::time::Duration;

/// The least time between two flushes in a world that must queue several messages before one.
const FLUSH_GAP: Duration = Duration::from_millis(500);

const PAGER: &str = r#"{"version":1,"name":"pager","release":"1.0.0",
"kinds":["list","snap","detail","bare"],
"panels":{
 "pages":{"title":"Pages","kind":"pager@1/list","loader":"l.js"},
 "pages-2":{"title":"Pages 2","kind":"pager@1/bare","loader":"l.js"},
 "pages-3":{"title":"Pages 3","kind":"pager@1/bare","loader":"l.js"},
 "pages-4":{"title":"Pages 4","kind":"pager@1/bare","loader":"l.js"},
 "pages-5":{"title":"Pages 5","kind":"pager@1/bare","loader":"l.js"},
 "snaps":{"title":"Snaps","kind":"pager@1/snap","loader":"l.js"},
 "followed":{"title":"Followed","kind":"pager@1/detail","reads":["pager@1/list"],"loader":"l.js"},
 "heard":{"title":"Heard","kind":"pager@1/list","loader":"l.js",
  "refresh":{"on_event":[{"topic":"agent/update","schema":{"type":"object"}}]}},
 "plain":{"title":"Plain","produces":"combine/issue@1","loader":"l.js"}}}"#;
const LIST: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","paging":{"mode":"append","key":"/ref"},"selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"object"}},"view":{}}"#;
const SNAP: &str = r#"{"version":1,"title":"Snap","record":"combine/issue@1","paging":{"mode":"snapshot","key":"/ref"},"view":{}}"#;
const DETAIL: &str = r#"{"version":1,"title":"Detail","record":"combine/issue@1","selection":{"reads":"selected_issue"},"paging":{"mode":"append","key":"/ref"},"view":{}}"#;
const BARE: &str = r#"{"version":1,"title":"Bare","record":"combine/issue@1","paging":{"mode":"append","key":"/ref"},"view":{}}"#;

fn issue(id: &str) -> Value {
    json!({
        "ref": {"backend":"github","site":"github.com","scope":"demo/project","id":id},
        "title":"Issue", "state":"Open", "native_state":"open",
        "url":"https://example.test/issue", "assignees":[], "labels":[],
        "updated_at":"1970-01-01T00:00:00Z"
    })
}

fn page_text(ids: &[&str], next: Option<&str>) -> String {
    json!({
        "type": "combine/issue@1",
        "records": ids.iter().map(|id| issue(id)).collect::<Vec<_>>(),
        "page": {"next_cursor": next, "truncated": false}
    })
    .to_string()
}

fn selection_ref(id: &str) -> Value {
    json!({"backend":"github","site":"github.com","scope":"demo/project","id":id})
}

fn is_placed(panel: &combine_protocol::PanelSummary) -> bool {
    panel.state == combine_protocol::PanelState::Untrusted
}

/// A world with the pager plugin installed and each of `panels` placed, approved and run to its
/// first page, which offers the cursor `c2`. The first run of the world is the first panel's.
fn pager(panels: &[&str]) -> World {
    pager_in(World::start(), panels)
}

/// [`pager`] in `world`.
fn pager_in(world: World, panels: &[&str]) -> World {
    pager_as(world, PAGER, panels)
}

/// [`pager_in`] with `manifest` as the plugin's.
fn pager_as(mut world: World, manifest: &str, panels: &[&str]) -> World {
    // Only a kind that sets the issue ref's own schema makes `issue.selected`.
    let registry = combined::core::RecordTypeRegistry::shipped().unwrap();
    let issue = registry.schema(combined::core::RecordType::Issue).json();
    let reference = issue["properties"]["ref"].to_string();
    let list = LIST.replace(r#"{"type":"object"}"#, &reference);
    world.trust.install(
        Scope::Host,
        &[
            ("plugin.json", manifest),
            ("l.js", LOADER),
            ("kinds/list.json", &list),
            ("kinds/snap.json", SNAP),
            ("kinds/detail.json", DETAIL),
            ("kinds/bare.json", BARE),
        ],
    );
    for id in panels {
        world.panel(id, &format!("pager@1/{id}"));
    }
    let last = panels.last().expect("a panel");
    world.watch_entry(last, is_placed);
    for (run, id) in panels.iter().enumerate() {
        world.approve_directly(id);
        assert!(world.engine.wait_for_runs(run + 1));
        let first = if *id == "plain" {
            "[]".to_owned()
        } else {
            page_text(&["a", "b"], Some("c2"))
        };
        world.finish(run, &first);
    }
    for id in panels {
        announcement(&mut world, id);
    }
    world
}

/// The announcement of `id` as a fresh watch reads it, once there is one.
fn announcement(world: &mut World, id: &str) -> ResultAnnouncement {
    let deadline = std::time::Instant::now() + ANSWER_WAIT;
    loop {
        let (_, panels) = world.rewatch();
        let found = panels
            .panels
            .iter()
            .find(|panel| panel.id == id)
            .and_then(|panel| panel.plugin.as_ref()?.announcement.clone());
        if let Some(found) = found {
            return found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{id} announced nothing"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn announced_in(panels: &Panels, id: &str) -> ResultAnnouncement {
    entry(panels, id)
        .plugin
        .as_ref()
        .and_then(|plugin| plugin.announcement.clone())
        .unwrap_or_else(|| panic!("{id} announces no result in {panels:?}"))
}

/// The announcement of `id` as a fresh watch reads it once `until` holds of it.
fn announcement_until(
    world: &World,
    client: &mut WireClient,
    id: &str,
    until: impl Fn(&ResultAnnouncement) -> bool,
) -> ResultAnnouncement {
    let deadline = std::time::Instant::now() + ANSWER_WAIT;
    let mut request = 1_000;
    loop {
        request += 1;
        let panels = watch(world, client, request);
        let found = entry(&panels, id)
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.announcement.clone())
            .filter(&until);
        if let Some(found) = found {
            return found;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "{id}'s announcement never matched"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn send_page(client: &mut WireClient, space: &SpaceId, request: u64, panel: &str, cursor: &str) {
    client.send(&ClientMessage::RequestPage(RequestPage {
        request: RequestId(request),
        space: space.0.clone(),
        panel: panel.to_owned(),
        cursor: cursor.to_owned(),
    }));
}

/// The answer to `request`: a `page_requested`, or the `error` that stood for it.
fn page_answer(
    world: &World,
    client: &WireClient,
    request: u64,
) -> Result<PageRequested, ErrorMessage> {
    world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::PageRequested(answer) if answer.request == RequestId(request) => {
                Some(Ok(answer.clone()))
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                Some(Err(error.clone()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("request {request} was never answered"))
}

fn ask(
    world: &World,
    client: &mut WireClient,
    request: u64,
    panel: &str,
    cursor: &str,
) -> Result<PageRequested, ErrorMessage> {
    send_page(client, &world.space, request, panel, cursor);
    page_answer(world, client, request)
}

/// The answers to `requests`, in whatever order they arrive: runs that finish together may
/// publish in any order, and `next` drops every message it doesn't pick.
fn page_answers(
    world: &World,
    client: &WireClient,
    requests: std::ops::Range<u64>,
) -> std::collections::BTreeMap<u64, Result<PageRequested, ErrorMessage>> {
    let mut answers = std::collections::BTreeMap::new();
    while answers.len() < requests.end.saturating_sub(requests.start) as usize {
        let (request, answer) = world
            .next(client, ANSWER_WAIT, |message| match message {
                DaemonMessage::PageRequested(answer)
                    if requests.contains(&answer.request.0)
                        && !answers.contains_key(&answer.request.0) =>
                {
                    Some((answer.request.0, Ok(answer.clone())))
                }
                DaemonMessage::Error(error) => error
                    .request
                    .filter(|r| requests.contains(&r.0) && !answers.contains_key(&r.0))
                    .map(|r| (r.0, Err(error.clone()))),
                _ => None,
            })
            .unwrap_or_else(|| {
                let missing: Vec<u64> = requests
                    .clone()
                    .filter(|r| !answers.contains_key(r))
                    .collect();
                panic!("requests {missing:?} were never answered")
            });
        answers.insert(request, answer);
    }
    answers
}

fn outcome(answer: Result<PageRequested, ErrorMessage>) -> PageRequestedOutcome {
    answer.expect("a page_requested").outcome
}

fn published(answer: Result<PageRequested, ErrorMessage>) -> u64 {
    match outcome(answer) {
        PageRequestedOutcome::Published { result_id } => result_id,
        other => panic!("expected published, got {other:?}"),
    }
}

fn refusal(answer: Result<PageRequested, ErrorMessage>) -> PageRefusalCode {
    match outcome(answer) {
        PageRequestedOutcome::Refused { code, .. } => code,
        other => panic!("expected refused, got {other:?}"),
    }
}

fn no_page_answer(world: &World, client: &WireClient) {
    assert!(
        world
            .next(client, QUIET, |message| matches!(
                message,
                DaemonMessage::PageRequested(_)
            )
            .then_some(()))
            .is_none(),
        "the page run hasn't ended, so nothing answers yet"
    );
}

fn pull(
    world: &World,
    client: &mut WireClient,
    request: u64,
    panel: &str,
    result_id: u64,
) -> Result<PanelResult, ErrorMessage> {
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(request),
        space: world.space.0.clone(),
        panel: panel.to_owned(),
        result_id,
    }));
    world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelResult(result) if result.request == RequestId(request) => {
                Some(Ok(result.clone()))
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                Some(Err(error.clone()))
            }
            _ => None,
        })
        .unwrap_or_else(|| panic!("pull {request} was never answered"))
}

fn page_of(world: &World, run: usize) -> Option<PageContext> {
    world.engine.run(run).request.page
}

fn error_code<T: std::fmt::Debug>(result: Result<T, ErrorMessage>) -> ErrorCode {
    match result {
        Err(error) => error.code,
        Ok(answer) => panic!("expected an error, got {answer:?}"),
    }
}

fn watch(world: &World, client: &mut WireClient, request: u64) -> Panels {
    let request = RequestId(request);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request,
        space: world.space.0.clone(),
    }));
    let DaemonMessage::Panels(panels) = world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if panels.request == Some(request) => {
                Some(DaemonMessage::Panels(panels.clone()))
            }
            _ => None,
        })
        .expect("the watch is answered")
    else {
        unreachable!()
    };
    if panels.error.is_none() {
        return panels;
    }
    let DaemonMessage::Panels(loaded) = world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if panels.error.is_none() => {
                Some(DaemonMessage::Panels(panels.clone()))
            }
            _ => None,
        })
        .expect("the panels load")
    else {
        unreachable!()
    };
    loaded
}

fn set_selection(
    world: &World,
    client: &mut WireClient,
    request: u64,
    value: Value,
    reason: SelectionReason,
    expected: Option<Value>,
) -> SelectionSetOutcome {
    client.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(request),
        space: world.space.0.clone(),
        key: "selected_issue".to_owned(),
        value: SelectionJson::new(value.to_string()).unwrap(),
        reason,
        expected: expected.map(|value| SelectionJson::new(value.to_string()).unwrap()),
        chosen_in: None,
    }));
    let DaemonMessage::SelectionSet(reply) = world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::SelectionSet(reply) if reply.request == RequestId(request) => {
                Some(DaemonMessage::SelectionSet(reply.clone()))
            }
            _ => None,
        })
        .expect("the selection is answered")
    else {
        unreachable!()
    };
    reply.outcome
}

#[test]
fn load_more_answers_published_and_lists_the_page() {
    let mut world = pager(&["pages"]);
    let first = announcement(&mut world, "pages");
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);

    send_page(&mut client, &world.space, 31, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    assert_eq!(
        page_of(&world, 1),
        Some(PageContext {
            cursor: Some("c2".to_owned())
        })
    );
    no_page_answer(&world, &client);

    let text = page_text(&["c", "d"], Some("c3"));
    world.finish(1, &text);
    let page = published(page_answer(&world, &client, 31));
    let listed = announcement_until(&world, &mut client, "pages", |a| !a.later_pages.is_empty());
    assert_eq!(listed.later_pages, [page]);
    assert_eq!(
        (
            listed.result_id,
            listed.generation,
            listed.target_generation
        ),
        (first.result_id, first.generation, first.target_generation)
    );

    let pulled = pull(&world, &mut client, 32, "pages", page).unwrap();
    assert_eq!(pulled.result.as_str(), text);
    let head = pull(&world, &mut client, 33, "pages", first.result_id).unwrap();
    assert_eq!(head.result.as_str(), page_text(&["a", "b"], Some("c2")));
    let own = world.result("pages", first.result_id).unwrap();
    assert_eq!(own.result.as_str(), head.result.as_str());
}

#[test]
fn a_cursor_the_panel_did_not_offer_is_refused_not_offered_without_a_run() {
    let world = pager(&["pages"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    assert_eq!(
        refusal(ask(&world, &mut client, 40, "pages", "nope")),
        PageRefusalCode::NotOffered
    );
    assert_eq!(world.engine.runs(), 1, "a refusal starts no run");
}

#[test]
fn a_panel_that_does_not_page_is_refused_not_paged() {
    let world = pager(&["pages", "plain"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    assert_eq!(
        refusal(ask(&world, &mut client, 41, "plain", "c2")),
        PageRefusalCode::NotPaged
    );
    assert_eq!(world.engine.runs(), 2, "a refusal starts no run");
}

#[test]
fn a_panel_with_a_run_in_flight_is_refused_busy() {
    let mut world = pager(&["pages"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    world.refresh("pages");
    assert!(world.engine.wait_for_runs(2));
    assert_eq!(
        refusal(ask(&world, &mut client, 42, "pages", "c2")),
        PageRefusalCode::Busy
    );
    world.finish(1, &page_text(&["a", "b"], Some("c2")));
}

#[test]
fn a_request_that_names_no_usable_panel_is_an_error() {
    let world = pager(&["pages"]);
    let mut unwatching = world.rig.client();
    let error = ask(&world, &mut unwatching, 50, "pages", "c2").unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the connection isn't watching that space");

    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    assert_eq!(
        error_code(ask(&world, &mut client, 51, "missing", "c2")),
        ErrorCode::UnknownPanel
    );
    assert_eq!(
        error_code(ask(&world, &mut client, 52, "../pages", "c2")),
        ErrorCode::InvalidRequest
    );
    send_page(
        &mut client,
        &SpaceId("/not/a/listed/space".to_owned()),
        53,
        "pages",
        "c2",
    );
    assert_eq!(
        error_code(page_answer(&world, &client, 53)),
        ErrorCode::UnknownSpace
    );
}

#[test]
fn a_connection_may_have_four_page_requests_outstanding() {
    let world = pager(&["pages", "pages-2", "pages-3", "pages-4", "pages-5"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    for (i, panel) in ["pages", "pages-2", "pages-3", "pages-4"]
        .iter()
        .enumerate()
    {
        send_page(&mut client, &world.space, 60 + i as u64, panel, "c2");
    }
    assert!(world.engine.wait_for_runs(8), "the space runs 3 at a time");
    let fifth = ask(&world, &mut client, 64, "pages-5", "c2").unwrap_err();
    assert_eq!(fifth.code, ErrorCode::InvalidRequest);
    assert_eq!(
        fifth.message,
        "too many page requests in flight; the limit is 4"
    );
    for run in 5..8 {
        world.finish(run, &page_text(&["z"], None));
    }
    assert!(world.engine.wait_for_runs(9));
    world.finish(8, &page_text(&["z"], None));
    for answer in page_answers(&world, &client, 60..64).into_values() {
        published(answer);
    }
    send_page(&mut client, &world.space, 65, "pages-5", "c2");
    assert!(world.engine.wait_for_runs(10));
    world.finish(9, &page_text(&["z"], None));
    published(page_answer(&world, &client, 65));
}

#[test]
fn a_failed_page_run_answers_failed_and_the_cursor_is_asked_again() {
    let world = pager(&["pages"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    while world.next(&client, QUIET, |_| Some(())).is_some() {}
    let mut client = client;
    send_page(&mut client, &world.space, 70, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    world.finish(1, &page_text(&["a", "a"], Some("c3")));
    match outcome(page_answer(&world, &client, 70)) {
        PageRequestedOutcome::Failed { code, message } => {
            assert_eq!(code, "invalid_output");
            assert!(!message.is_empty());
        }
        other => panic!("expected failed, got {other:?}"),
    }
    assert!(
        world
            .next(&client, QUIET, |message| matches!(
                message,
                DaemonMessage::Panels(_)
            )
            .then_some(()))
            .is_none(),
        "a failed page changes nothing a client is shown"
    );

    send_page(&mut client, &world.space, 71, "pages", "c2");
    assert!(world.engine.wait_for_runs(3));
    assert_eq!(
        page_of(&world, 2),
        Some(PageContext {
            cursor: Some("c2".to_owned())
        })
    );
    world.finish(2, &page_text(&["c"], None));
    published(page_answer(&world, &client, 71));
}

#[test]
fn an_error_only_snapshot_keeps_the_draw_and_offer() {
    let world = pager(&["snaps"]);
    let mut client = world.rig.client();
    let first = announced_in(&watch(&world, &mut client, 1), "snaps");
    assert_eq!(first.mark, ResultMark::Current);

    send_page(&mut client, &world.space, 72, "snaps", "c2");
    assert!(world.engine.wait_for_runs(2));
    let snapshot = page_text(&["a", "b", "c"], Some("c3"));
    world.finish(1, &snapshot);
    let kept = published(page_answer(&world, &client, 72));
    let listed = announcement_until(&world, &mut client, "snaps", |a| a.later_pages == [kept]);
    assert_eq!(
        listed,
        ResultAnnouncement {
            later_pages: vec![kept],
            ..first
        }
    );

    let offered = Some(PageContext {
        cursor: Some("c3".to_owned()),
    });
    send_page(&mut client, &world.space, 73, "snaps", "c3");
    assert!(world.engine.wait_for_runs(3));
    assert_eq!(page_of(&world, 2), offered);
    world.finish(
        2,
        r#"{"type":"combine/issue@1","records":[],"page":{"next_cursor":null,"truncated":false},"errors":[{"source":"github-issues","code":"source_failed","message":"fixture gh failure"}]}"#,
    );
    assert_eq!(
        page_answer(&world, &client, 73).unwrap(),
        PageRequested {
            request: RequestId(73),
            space: world.space.0.clone(),
            panel: "snaps".to_owned(),
            outcome: PageRequestedOutcome::Failed {
                code: "empty_with_errors".to_owned(),
                message: "the loader returned no records and 1 error; the first is source_failed: fixture gh failure".to_owned(),
            },
        }
    );
    assert_eq!(
        announced_in(&watch(&world, &mut client, 2), "snaps"),
        listed
    );
    assert_eq!(
        pull(&world, &mut client, 74, "snaps", kept)
            .unwrap()
            .result
            .as_str(),
        snapshot
    );

    send_page(&mut client, &world.space, 75, "snaps", "c3");
    assert!(world.engine.wait_for_runs(4), "c3 is still on offer");
    assert_eq!(page_of(&world, 3), offered);
    let terminal = page_text(&["a", "b", "c", "d"], None);
    world.finish(3, &terminal);
    let replacement = published(page_answer(&world, &client, 75));
    assert_ne!(replacement, kept);
    let replaced = announcement_until(&world, &mut client, "snaps", |a| {
        a.later_pages.contains(&replacement)
    });
    assert_eq!(replaced.later_pages, [replacement]);
    assert_eq!(
        pull(&world, &mut client, 76, "snaps", replacement)
            .unwrap()
            .result
            .as_str(),
        terminal
    );
}

#[test]
fn a_refresh_supersedes_a_queued_page_run_and_drops_the_pages() {
    let mut world = pager(&["pages"]);
    let first = announcement(&mut world, "pages");
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);

    send_page(&mut client, &world.space, 80, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    world.finish(1, &page_text(&["c"], Some("c3")));
    let old = published(page_answer(&world, &client, 80));
    announcement_until(&world, &mut client, "pages", |a| a.later_pages == [old]);

    send_page(&mut client, &world.space, 81, "pages", "c3");
    assert!(world.engine.wait_for_runs(3));
    world.refresh("pages");
    assert_eq!(
        outcome(page_answer(&world, &client, 81)),
        PageRequestedOutcome::Superseded
    );
    assert!(world.engine.wait_for_runs(4));
    world.finish(3, &page_text(&["a", "b"], Some("d2")));
    world.finish(2, &page_text(&["x"], None));
    let fresh = announcement_until(&world, &mut client, "pages", |a| {
        a.result_id != first.result_id
    });
    assert!(fresh.later_pages.is_empty());
    assert_eq!(
        error_code(pull(&world, &mut client, 82, "pages", old)),
        ErrorCode::ResultGone
    );
}

#[test]
fn a_second_connection_sees_the_pages_pulls_them_and_asks_for_the_next() {
    let world = pager(&["pages"]);
    let mut first = world.rig.client();
    watch(&world, &mut first, 1);
    send_page(&mut first, &world.space, 90, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    let text = page_text(&["c"], Some("c3"));
    world.finish(1, &text);
    let page = published(page_answer(&world, &first, 90));

    let mut second = world.rig.client();
    let panels = watch(&world, &mut second, 2);
    let listed = announced_in(&panels, "pages");
    assert_eq!(listed.later_pages, [page]);
    assert_eq!(
        pull(&world, &mut second, 91, "pages", page)
            .unwrap()
            .result
            .as_str(),
        text
    );
    send_page(&mut second, &world.space, 92, "pages", "c3");
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &page_text(&["d"], None));
    let next = published(page_answer(&world, &second, 92));
    let both = announcement_until(&world, &mut second, "pages", |a| a.later_pages.len() == 2);
    assert_eq!(both.later_pages, [page, next], "oldest first");
}

#[test]
fn the_mark_stays_current_while_a_page_runs() {
    let world = pager(&["pages"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    send_page(&mut client, &world.space, 100, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    let during = watch(&world, &mut client, 2);
    assert_eq!(announced_in(&during, "pages").mark, ResultMark::Current);
    world.finish(1, &page_text(&["c"], None));
    published(page_answer(&world, &client, 100));
}

#[test]
fn a_followed_panel_pages_the_connections_own_target() {
    // Flushes at most every FLUSH_GAP, so the pulls written with a watch renewal below are all
    // queued before the flush that answers them.
    let mut world = pager_in(World::flushing(FLUSH_GAP), &["pages"]);
    world.panel("followed", "pager@1/followed");
    let mut a = world.rig.client();
    let mut b = world.rig.client();
    watch(&world, &mut a, 1);
    watch(&world, &mut b, 2);
    world.entry_until("followed", is_placed);
    world.approve_directly("followed");
    for (client, request, run) in [(&mut a, 3, 1), (&mut b, 4, 2)] {
        assert!(matches!(
            set_selection(
                &world,
                client,
                request,
                selection_ref("a"),
                SelectionReason::Gesture,
                None
            ),
            SelectionSetOutcome::Applied { .. }
        ));
        assert!(world.engine.wait_for_runs(run + 1));
        world.finish(run, &page_text(&["f1", "f2"], Some("f-c2")));
    }
    let first_a = announced_in(&watch(&world, &mut a, 5), "followed");
    let first_b = announced_in(&watch(&world, &mut b, 6), "followed");

    send_page(&mut a, &world.space, 110, "followed", "f-c2");
    assert!(world.engine.wait_for_runs(4));
    assert_eq!(
        page_of(&world, 3),
        Some(PageContext {
            cursor: Some("f-c2".to_owned())
        })
    );
    let during = watch(&world, &mut a, 7);
    assert_eq!(announced_in(&during, "followed").mark, ResultMark::Current);
    let text = page_text(&["f3"], None);
    world.finish(3, &text);
    let page = published(page_answer(&world, &a, 110));

    let listed_a = announced_in(&watch(&world, &mut a, 8), "followed");
    let listed_b = announced_in(&watch(&world, &mut b, 9), "followed");
    assert_eq!(listed_a.later_pages, [page]);
    assert!(listed_b.later_pages.is_empty());
    assert_eq!(listed_a.result_id, first_a.result_id);
    assert_eq!(listed_b.result_id, first_b.result_id);
    assert_eq!(
        pull(&world, &mut a, 111, "followed", page)
            .unwrap()
            .result
            .as_str(),
        text
    );
    assert_eq!(
        error_code(pull(&world, &mut b, 112, "followed", page)),
        ErrorCode::ResultGone
    );

    // Renewing a same-space watch retires the selected pulls queued before it, the later page's
    // as well as the first page's. The watch's answer comes from a flush, so the next one is at
    // least FLUSH_GAP away: the three messages written straight after it are all read and queued
    // before any flush answers the pulls.
    watch(&world, &mut a, 113);
    let pull_message = |request: u64, result_id: u64| {
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(request),
            space: world.space.0.clone(),
            panel: "followed".to_owned(),
            result_id,
        })
    };
    let mut bytes = Vec::new();
    for message in [
        pull_message(114, first_a.result_id),
        pull_message(115, page),
        ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(116),
            space: world.space.0.clone(),
        }),
    ] {
        write_message(&mut bytes, &message).unwrap();
    }
    a.send_bytes(&bytes);
    for request in [114, 115] {
        let answer = world
            .next(&a, ANSWER_WAIT, |message| match message {
                DaemonMessage::PanelResult(result) if result.request == RequestId(request) => {
                    Some(Ok(result.clone()))
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                    Some(Err(error.clone()))
                }
                _ => None,
            })
            .unwrap_or_else(|| panic!("pull {request} was never answered"));
        assert_eq!(error_code(answer), ErrorCode::ResultGone, "pull {request}");
    }
    let renewed = announced_in(&watch(&world, &mut a, 117), "followed");
    assert_eq!(renewed.later_pages, [page]);
    assert_eq!(
        pull(&world, &mut a, 118, "followed", page)
            .unwrap()
            .result
            .as_str(),
        text,
        "a pull under the renewed watch reads the page"
    );
}

#[test]
fn the_selection_survives_load_more_and_a_refresh() {
    let mut world = pager(&["pages"]);
    let first = announcement(&mut world, "pages");
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    let chosen = selection_ref("c");
    assert!(matches!(
        set_selection(
            &world,
            &mut client,
            2,
            chosen.clone(),
            SelectionReason::Gesture,
            None
        ),
        SelectionSetOutcome::Applied { .. }
    ));
    send_page(&mut client, &world.space, 120, "pages", "c2");
    assert!(world.engine.wait_for_runs(2));
    world.finish(1, &page_text(&["c", "d"], Some("c3")));
    published(page_answer(&world, &client, 120));
    assert!(
        world
            .next(&client, QUIET, |message| matches!(
                message,
                DaemonMessage::SelectionCleared(_)
            )
            .then_some(()))
            .is_none(),
        "Load more touches no selection"
    );

    world.refresh("pages");
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &page_text(&["a", "b"], Some("d2")));
    announcement_until(&world, &mut client, "pages", |a| {
        a.result_id != first.result_id
    });

    assert_eq!(
        set_selection(
            &world,
            &mut client,
            3,
            Value::Null,
            SelectionReason::Cleared,
            Some(chosen)
        ),
        SelectionSetOutcome::Applied {
            value: SelectionJson::new("null".to_owned()).unwrap()
        }
    );
}

#[test]
fn an_evicted_page_stays_listed_and_answers_result_gone() {
    let world = pager(&["pages"]);
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    let title = "x".repeat(512);
    let records = |tag: usize| -> String {
        let records: Vec<Value> = (0..190)
            .map(|i| {
                let mut record = issue(&format!("{tag}-{i}"));
                record["native_state"] = Value::String("n".repeat(4096));
                record["title"] = Value::String(title.clone());
                record
            })
            .collect();
        json!({
            "type": "combine/issue@1",
            "records": records,
            "page": {"next_cursor": format!("c{}", tag + 3), "truncated": false}
        })
        .to_string()
    };
    let mut cursor = "c2".to_owned();
    let mut pages = Vec::new();
    for tag in 0..45 {
        send_page(
            &mut client,
            &world.space,
            200 + tag as u64,
            "pages",
            &cursor,
        );
        assert!(world.engine.wait_for_runs(2 + tag));
        world.finish(1 + tag, &records(tag));
        pages.push(published(page_answer(&world, &client, 200 + tag as u64)));
        cursor = format!("c{}", tag + 3);
    }
    let listed = watch(&world, &mut client, 2);
    assert_eq!(announced_in(&listed, "pages").later_pages, pages);
    assert_eq!(
        error_code(pull(&world, &mut client, 300, "pages", pages[0])),
        ErrorCode::ResultGone
    );
    assert!(pull(&world, &mut client, 301, "pages", pages[44]).is_ok());
}

/// The pages [`load_two_pages`] loads under `heard`'s first page, at `c2` and `c3`.
const LOADED: [&[&str]; 2] = [&["c", "d"], &["e"]];

/// Loads two later pages of `heard`, which leaves `c4` on offer, and returns their IDs.
fn load_two_pages(world: &World, client: &mut WireClient) -> Vec<u64> {
    let mut pages = Vec::new();
    for (run, ids) in LOADED.iter().enumerate() {
        let (cursor, next) = (format!("c{}", run + 2), format!("c{}", run + 3));
        let request = 200 + run as u64;
        send_page(client, &world.space, request, "heard", &cursor);
        assert!(world.engine.wait_for_runs(run + 2));
        world.finish(run + 1, &page_text(ids, Some(&next)));
        pages.push(published(page_answer(world, client, request)));
    }
    pages
}

/// Emits the event `heard` refreshes on and waits for the first page's run, run 3.
fn start_refresh(world: &World) {
    world
        .rig
        .panels
        .emit(&world.space, "agent/update", "{}", None)
        .unwrap()
        .unwrap();
    assert!(world.engine.wait_for_runs(4));
}

/// The text the refresh's run `run` returns: the first page, then the pages at `d2` and `d3`.
fn fresh_text(run: usize) -> String {
    match run {
        3 => page_text(&["a", "b"], Some("d2")),
        4 => page_text(&["c", "d"], Some("d3")),
        _ => page_text(&["e", "f"], Some("d4")),
    }
}

/// Answers the refresh's run `run` and waits for the catch-up run it leads to, at `cursor`.
fn answer_and_follow(world: &World, run: usize, cursor: &str) {
    world.finish(run, &fresh_text(run));
    assert!(world.engine.wait_for_runs(run + 2));
    assert_eq!(
        page_of(world, run + 1),
        Some(PageContext {
            cursor: Some(cursor.to_owned())
        })
    );
}

/// The next pushed announcement of `heard` that names another first page than `old`.
fn pushed_replacement(world: &World, client: &WireClient, old: u64) -> ResultAnnouncement {
    world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if panels.request.is_none() => {
                Some(announced_in(panels, "heard")).filter(|a| a.result_id != old)
            }
            _ => None,
        })
        .expect("the replacement is pushed")
}

fn assert_pulls(
    world: &World,
    client: &mut WireClient,
    request: u64,
    result_ids: &[u64],
    texts: &[String],
) {
    assert_eq!(result_ids.len(), texts.len());
    for (i, (result_id, text)) in result_ids.iter().zip(texts).enumerate() {
        let pulled = pull(world, client, request + i as u64, "heard", *result_id).unwrap();
        assert_eq!(pulled.result.as_str(), text);
    }
}

fn old_texts() -> Vec<String> {
    vec![
        page_text(&["a", "b"], Some("c2")),
        page_text(LOADED[0], Some("c3")),
        page_text(LOADED[1], Some("c4")),
    ]
}

/// The first page's ID followed by the later pages'.
fn assembly(announcement: &ResultAnnouncement) -> Vec<u64> {
    let mut ids = vec![announcement.result_id];
    ids.extend(&announcement.later_pages);
    ids
}

#[test]
fn an_event_refresh_replaces_every_page_in_one_announcement() {
    let world = pager(&["heard"]);
    let mut client = world.rig.client();
    let first = announced_in(&watch(&world, &mut client, 1), "heard");
    let pages = load_two_pages(&world, &mut client);
    let old = vec![first.result_id, pages[0], pages[1]];

    start_refresh(&world);
    answer_and_follow(&world, 3, "d2");
    answer_and_follow(&world, 4, "d3");
    let during = announced_in(&watch(&world, &mut client, 2), "heard");
    assert_eq!(assembly(&during), old);
    assert_pulls(&world, &mut client, 300, &old, &old_texts());

    world.finish(5, &fresh_text(5));
    let replaced = pushed_replacement(&world, &client, first.result_id);
    assert_eq!(
        replaced.later_pages.len(),
        2,
        "no partial list is announced"
    );
    assert!(replaced
        .later_pages
        .iter()
        .all(|id| *id > replaced.result_id));
    assert_eq!(replaced.mark, ResultMark::Current);
    assert!(
        world
            .next(&client, QUIET, |message| match message {
                DaemonMessage::Panels(panels) =>
                    (assembly(&announced_in(panels, "heard")) != assembly(&replaced)).then_some(()),
                _ => None,
            })
            .is_none(),
        "one announcement replaces the list"
    );
    let texts = [fresh_text(3), fresh_text(4), fresh_text(5)];
    assert_pulls(&world, &mut client, 310, &assembly(&replaced), &texts);
    assert_eq!(
        error_code(pull(&world, &mut client, 320, "heard", pages[0])),
        ErrorCode::ResultGone
    );
}

#[test]
fn a_failed_catch_up_keeps_the_offer_current() {
    let world = pager(&["heard"]);
    let mut client = world.rig.client();
    let first = announced_in(&watch(&world, &mut client, 1), "heard");
    let pages = load_two_pages(&world, &mut client);
    let old = vec![first.result_id, pages[0], pages[1]];

    start_refresh(&world);
    answer_and_follow(&world, 3, "d2");
    answer_and_follow(&world, 4, "d3");
    world.finish(5, &page_text(&["e", "e"], None));

    let failed = world
        .next(&client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if entry(panels, "heard").state == PanelState::Failed => {
                Some(entry(panels, "heard").clone())
            }
            _ => None,
        })
        .expect("the failure is pushed");
    let error = failed.error.expect("a failed panel has an error");
    assert_eq!(error.code, "later_page_failed");
    assert!(!error.message.is_empty());
    let kept = failed
        .plugin
        .and_then(|plugin| plugin.announcement)
        .unwrap();
    assert_eq!(kept.mark, ResultMark::Current);
    assert_eq!(assembly(&kept), old);
    assert_pulls(&world, &mut client, 300, &old, &old_texts());

    send_page(&mut client, &world.space, 320, "heard", "c4");
    assert!(world.engine.wait_for_runs(7), "c4 is still on offer");
    world.finish(6, &page_text(&["g"], None));
    published(page_answer(&world, &client, 320));
}

/// A list a catch-up left drawn still names its plugin while a declared source isn't approved:
/// the panel is `failed`, though its draw isn't. The app shows no link for it (SPEC.md).
#[test]
fn a_failed_catch_up_still_names_a_plugin_with_an_unapproved_source() {
    let manifest = PAGER.replacen(
        r#""release":"1.0.0","#,
        r#""release":"1.0.0","capabilities":{"cli":["list"]},"#,
        1,
    );
    // This world's settings hold no source, so the declared one is never approved.
    let world = pager_as(World::start(), &manifest, &["heard"]);
    let mut client = world.rig.client();
    let first = watch(&world, &mut client, 1);
    let link = |panel: &combine_protocol::PanelSummary| {
        panel
            .plugin
            .as_ref()
            .unwrap()
            .source_approval
            .as_deref()
            .cloned()
    };
    assert_eq!(link(entry(&first, "heard")), None, "only a failed panel");
    load_two_pages(&world, &mut client);

    start_refresh(&world);
    answer_and_follow(&world, 3, "d2");
    answer_and_follow(&world, 4, "d3");
    world.finish(5, &page_text(&["e", "e"], None));

    let failed = world
        .next(&client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels) if entry(panels, "heard").state == PanelState::Failed => {
                Some(entry(panels, "heard").clone())
            }
            _ => None,
        })
        .expect("the failure is pushed");
    assert_eq!(failed.error.as_ref().unwrap().code, "later_page_failed");
    assert_eq!(
        link(&failed),
        Some(combine_protocol::PluginTarget {
            name: "pager".into(),
            scope: combine_protocol::PluginHome::Host {},
        })
    );
}

#[test]
fn both_watchers_get_the_same_replacement() {
    let world = pager(&["heard"]);
    let mut a = world.rig.client();
    let mut b = world.rig.client();
    let first = announced_in(&watch(&world, &mut a, 1), "heard");
    watch(&world, &mut b, 2);
    for (client, request, id) in [(&mut a, 3, "c"), (&mut b, 4, "e")] {
        assert!(matches!(
            set_selection(
                &world,
                client,
                request,
                selection_ref(id),
                SelectionReason::Gesture,
                None
            ),
            SelectionSetOutcome::Applied { .. }
        ));
    }
    load_two_pages(&world, &mut a);

    start_refresh(&world);
    answer_and_follow(&world, 3, "d2");
    answer_and_follow(&world, 4, "d3");
    world.finish(5, &fresh_text(5));

    let replaced_a = pushed_replacement(&world, &a, first.result_id);
    let replaced_b = pushed_replacement(&world, &b, first.result_id);
    assert_eq!(replaced_a, replaced_b);
    assert_eq!(replaced_a.later_pages.len(), 2);
    let texts = [fresh_text(3), fresh_text(4), fresh_text(5)];
    let ids = assembly(&replaced_a);
    assert_pulls(&world, &mut a, 300, &ids, &texts);
    assert_pulls(&world, &mut b, 310, &ids, &texts);

    // A clear that expects a value applies only while the connection still holds it.
    for (client, request, id) in [(&mut a, 5, "c"), (&mut b, 6, "e")] {
        assert_eq!(
            set_selection(
                &world,
                client,
                request,
                Value::Null,
                SelectionReason::Cleared,
                Some(selection_ref(id))
            ),
            SelectionSetOutcome::Applied {
                value: SelectionJson::new("null".to_owned()).unwrap()
            }
        );
    }
}

#[test]
fn leaving_and_returning_to_a_space_keeps_every_page() {
    let mut world = pager(&["heard"]);
    let mut client = world.rig.client();
    let first = announced_in(&watch(&world, &mut client, 1), "heard");
    load_two_pages(&world, &mut client);

    let leave = ClientMessage::UnwatchLayout(UnwatchLayout {});
    client.send(&leave);
    world.client.send(&leave);
    // `unwatch_layout` has no reply; a refused request behind it shows it was taken.
    assert_eq!(
        error_code(ask(&world, &mut client, 2, "heard", "c4")),
        ErrorCode::InvalidRequest
    );
    assert_eq!(
        error_code(world.result("heard", first.result_id)),
        ErrorCode::InvalidRequest
    );

    start_refresh(&world);
    answer_and_follow(&world, 3, "d2");
    answer_and_follow(&world, 4, "d3");
    world.finish(5, &fresh_text(5));

    let returned = announcement_until(&world, &mut client, "heard", |a| {
        a.result_id != first.result_id
    });
    assert_eq!(returned.later_pages.len(), 2);
    let texts = [fresh_text(3), fresh_text(4), fresh_text(5)];
    assert_pulls(&world, &mut client, 300, &assembly(&returned), &texts);
}

/// The text of the last `issue.selected` line of the Events panel, once there are `count`.
fn selected_line(world: &mut World, count: usize) -> String {
    let deadline = std::time::Instant::now() + ANSWER_WAIT;
    loop {
        let draw = announcement(world, "events");
        if let Ok(result) = world.result("events", draw.result_id) {
            let body: Value = serde_json::from_str(result.result.as_str()).unwrap();
            let lines = body["records"].as_array().unwrap();
            if lines.len() == count {
                return lines[count - 1]["text"].as_str().unwrap().to_owned();
            }
        }
        assert!(
            std::time::Instant::now() < deadline,
            "line {count} never came"
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

/// #524: two lists hold the same issue under different titles, both on their second page.
#[test]
fn a_selected_line_has_the_title_of_the_row_it_was_chosen_in() {
    let mut world = pager(&["pages", "heard"]);
    let events = json!({"version": 1, "plugin": "combine@1/events", "title": "Events",
        "params": {"topics": "issue.selected"}});
    world.write(&plugin_support::panel_path("events"), &events.to_string());
    let mut client = world.rig.client();
    watch(&world, &mut client, 1);
    let mut later = Vec::new();
    for (request, (panel, title)) in (10..).zip([("pages", "As chosen"), ("heard", "Elsewhere")]) {
        let run = world.engine.runs();
        send_page(&mut client, &world.space, request, panel, "c2");
        assert!(world.engine.wait_for_runs(run + 1));
        let mut page: Value = serde_json::from_str(&page_text(&["x", "c"], None)).unwrap();
        page["records"][1]["title"] = json!(title);
        world.finish(run, &page.to_string());
        later.push(published(page_answer(&world, &client, request)));
    }
    let mut choose = |request: u64, value: Value, chosen_in: Option<ChosenIn>| {
        client.send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(request),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(value.to_string()).unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
            chosen_in,
        }));
        selected_line(&mut world, request as usize - 20)
    };
    let row = |panel: &str, result_id: u64, row: u16| {
        Some(ChosenIn {
            panel: panel.to_owned(),
            result_id,
            row,
        })
    };
    let (chosen, other) = (selection_ref("c"), selection_ref("a"));
    let line = |title: &str| format!("issue selected \u{2014} c {title}");
    let plain = "issue selected \u{2014} a Issue";
    assert_eq!(
        choose(21, chosen.clone(), row("pages", later[0], 1)),
        line("As chosen")
    );
    assert_eq!(choose(22, other.clone(), None), plain);
    assert_eq!(
        choose(23, chosen.clone(), row("heard", later[1], 1)),
        line("Elsewhere")
    );
    assert_eq!(choose(24, other, None), plain);
    // What names another record, or no place, is no place: the newest title there is stands.
    let places = [
        ("another record", row("pages", later[0], 0)),
        ("a result that is gone", row("pages", later[1] + 1_000, 1)),
        ("another panel's result", row("heard", later[0], 1)),
        ("a row past the end", row("pages", later[0], 2)),
        ("an unknown panel", row("nobody", later[0], 1)),
    ];
    for (request, (what, place)) in (25..).step_by(2).zip(places) {
        let named = choose(request, chosen.clone(), place);
        assert_eq!(named, line("Elsewhere"), "{what}");
        assert_eq!(choose(request + 1, selection_ref("a"), None), plain);
    }
}

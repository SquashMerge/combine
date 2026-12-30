#![cfg(feature = "test-support")]
//! The contract suite against the herdr-core adapter and an isolated core, plus a real-core
//! watch test and the event capture. Every test here is a recorded skip unless
//! `COMBINE_HC_LANE=1`, which only `sh tools/verify-herdr-core` sets, so `./tools/verify`
//! never needs `hc`.

mod common;
mod daemon_support;
#[macro_use]
mod contract;
#[path = "contract/cases/basics.rs"]
mod basics;
#[path = "contract/daemon_lane.rs"]
mod daemon_lane;
#[path = "contract/herdr_core_target.rs"]
mod herdr_core_target;
#[path = "contract/lane_safety.rs"]
mod lane_safety;
#[path = "contract/cases/ownership.rs"]
mod ownership;
#[path = "contract/cases/pair.rs"]
mod pair;
#[path = "contract/cases/payload.rs"]
mod payload;
#[path = "contract/cases/queries.rs"]
mod queries;
#[path = "contract/cases/remote.rs"]
mod remote;
#[path = "contract/cases/resize.rs"]
mod resize;
#[path = "contract/cases/restart.rs"]
mod restart;
#[path = "contract/cases/slow_client.rs"]
mod slow_client;
#[path = "contract/cases/two_attachments.rs"]
mod two_attachments;

use std::time::Duration;

use combine_protocol::{OwnershipGeneration, TermId};
use combined::model::{AgentKind, AgentState, TermEvent, TermGroup, TermState};
use combined::ports::{AttachOptions, BackendError, CursorRow, PromptOutcome, TerminalBackend};
use contract::report::{record, Verdict};
use contract::target::Target;
use futures::stream::{BoxStream, StreamExt};
use herdr_core_target::HerdrCoreTarget;
use serde_json::json;

contract!(
    target: herdr_core_target::HerdrCoreTarget,
    make: herdr_core_target::HerdrCoreTarget::from_lane,
    lane: herdr_core_target::lane,
    lane_target: "herdr-core",
    areas: [
        basics, payload, remote, restart, resize, two_attachments, slow_client, pair, ownership,
        queries
    ],
    cases: [
        spawn_attach_write_read_back_resize_kill,
        term_ids_are_prefixed_and_opaque,
        display_facts_follow_capabilities,
        detach_ends_with_a_final_closed,
        program_exit_is_final,
        adapter_reports_lost_only_after_giving_up,
        reconnect_during_output_is_byte_exact,
        hide_and_show_during_output_is_byte_exact,
        burst_of_50_mb_is_byte_exact,
        resynced_begins_a_fresh_paint_in_order,
        remote_terminals_never_appear_and_are_rejected,
        daemon_restart_answers_resume_with_gap_then_attaches_fresh,
        backend_restart_starts_one_new_exact_epoch,
        backend_crash_starts_one_new_inexact_epoch,
        inexact_terminal_stays_inexact,
        replay_from_before_a_resize_boundary,
        replay_from_after_a_resize_boundary,
        old_size_output_in_flight_lands_before_resized,
        same_size_and_non_owner_resizes_change_nothing,
        two_attachments_route_operations_and_show_the_pty_size,
        rebuilt_attachment_reapplies_its_latest_requested_size,
        slow_client_output_stays_bounded,
        many_small_frames_to_a_paused_client_never_gap,
        client_reading_without_acks_is_held_back_not_gapped,
        credit_is_granted_only_while_the_log_has_room,
        event_flood_ends_with_a_final_gap_once_drained,
        blocked_client_is_disconnected_and_resume_gets_gap,
        backend_without_byte_credit_is_still_bounded,
        exit_with_output_waiting_for_credit_still_finishes,
        input_half_failure_starts_one_new_epoch,
        display_half_failure_starts_one_new_epoch,
        reopen_failing_halfway_starts_one_new_epoch,
        first_attach_failing_halfway_is_attach_failed,
        requests_while_reopening_apply_in_order,
        opening_a_second_panel_keeps_the_pty_size,
        watch_only_never_takes_size_or_ownership,
        stale_resize_is_rejected,
        non_owner_input_takes_ownership_before_it_is_forwarded,
        owner_leaving_hands_off_to_most_recently_focused,
        ownership_changes_while_a_pair_is_reopening,
        queued_requests_of_a_superseded_owner_do_not_take_over_on_reopen,
        two_pairs_reopening_keep_the_new_owners_latest_size_and_display,
        only_the_owners_reply_is_forwarded_once,
        replayed_then_live_query_gets_one_reply_for_the_live_one,
        stale_replies_are_dropped_silently,
    ]
);

const FIXTURES: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/src/adapters/herdr_core/fixtures"
);

/// What the test program writes to report its status: OSC 7501 with `key=value` pairs
/// separated by `:`, ended by BEL. `msg` and `title` are base64 (`building Z`, `reading`,
/// `Allow Bash?` and `finished`); the core drops a report that is not in this shape.
const REPORT_Z: &[u8] = b"\x1b]7501;state=working:progress=40:msg=YnVpbGRpbmcgWg==:app=claude\x07";
const REPORT_WORKING: &[u8] = b"\x1b]7501;state=working:progress=10:msg=cmVhZGluZw==\x07";
const REPORT_BLOCKED: &[u8] = b"\x1b]7501;state=blocked:kind=permission:msg=QWxsb3cgQmFzaD8=\x07";
const REPORT_DONE: &[u8] = b"\x1b]7501;state=done:msg=ZmluaXNoZWQ=\x07";
/// A state word outside the five: the core refuses it, so no event follows.
const REPORT_UNKNOWN: &[u8] = b"\x1b]7501;state=thinking\x07";
/// Window titles, OSC 2 and BEL.
const TITLE_Z: &[u8] = b"\x1b]2;capture-z\x07";
const TITLE_A: &[u8] = b"\x1b]2;capture-a\x07";

async fn next_event(events: &mut BoxStream<'static, TermEvent>, seconds: u64) -> Option<TermEvent> {
    tokio::time::timeout(Duration::from_secs(seconds), events.next())
        .await
        .ok()
        .flatten()
}

/// Waits for an event the predicate picks, skipping others.
async fn wait_for(
    events: &mut BoxStream<'static, TermEvent>,
    seconds: u64,
    what: &str,
    pick: impl Fn(&TermEvent) -> bool,
) -> Result<TermEvent, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    loop {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.next()).await {
            Ok(Some(event)) if pick(&event) => return Ok(event),
            Ok(Some(_)) => {}
            Ok(None) => return Err(format!("the watch ended before {what}")),
            Err(_) => return Err(format!("no {what} within {seconds} s")),
        }
    }
}

fn attach_options() -> AttachOptions {
    AttachOptions {
        cols: 80,
        rows: 24,
        display: common::display(),
        observe: false,
        resumed: false,
        history: 0,
    }
}

async fn spawn_one(
    target: &mut HerdrCoreTarget,
    backend: &dyn TerminalBackend,
    dir: &str,
) -> TermId {
    let cwd = target.scratch_dir(dir);
    let spec = target.spawn_spec(&cwd, 80, 24);
    backend.spawn(spec).await.expect("spawn")
}

async fn watch_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    let mut events = backend.watch().await.map_err(|e| e.to_string())?;
    let quiet = tokio::time::timeout(Duration::from_millis(300), events.next()).await;
    if let Ok(event) = quiet {
        return Err(format!("an idle watch produced {event:?}"));
    }

    let a = spawn_one(target, backend.as_ref(), "a").await;
    let created = wait_for(
        &mut events,
        10,
        "Created(A)",
        |e| matches!(e, TermEvent::Created(i) if i.id == a),
    )
    .await?;
    let TermEvent::Created(info) = created else {
        unreachable!()
    };
    if info.state != TermState::Running {
        return Err(format!("A was created as {:?}", info.state));
    }

    let mut attachment = backend
        .attach(&a, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    attachment
        .focus(OwnershipGeneration(0))
        .await
        .map_err(|e| e.to_string())?;
    attachment
        .resize(OwnershipGeneration(0), 100, 30)
        .await
        .map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "Changed(A) at 100x30",
        |e| matches!(e, TermEvent::Changed(i) if i.id == a && (i.cols, i.rows) == (100, 30)),
    )
    .await?;

    target
        .emit(&a, REPORT_BLOCKED)
        .await
        .map_err(|e| e.0.to_string())?;
    wait_for(&mut events, 10, "Changed(A) blocked (permission)", |e| {
        matches!(e, TermEvent::Changed(i) if i.id == a
        && i.agent.as_ref().is_some_and(|s| {
            s.state == AgentState::Blocked && s.kind == Some(AgentKind::Permission)
        }))
    })
    .await?;

    // A running terminal is refused, and stays on the core's list.
    target.checked_status()?;
    match backend.remove(&a).await {
        Err(BackendError::StillRunning(id)) if id == a => {}
        other => return Err(format!("remove of the running A answered {other:?}")),
    }
    let listed = backend.list().await.map_err(|e| e.to_string())?;
    if !listed.iter().any(|info| info.id == a) {
        return Err("A left the list after a refused remove".to_string());
    }

    backend.kill(&a).await.map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "Exited(A)",
        |e| matches!(e, TermEvent::Exited { id, .. } if *id == a),
    )
    .await?;
    attachment.detach().await.map_err(|e| e.to_string())?;

    // An exited terminal the core removes leaves the list: the watch reports it `Lost`.
    target.checked_status()?;
    backend.remove(&a).await.map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "Lost(A) after it was removed",
        |e| matches!(e, TermEvent::Lost { id } if *id == a),
    )
    .await?;

    // The core no longer has A: a repeat remove is already done.
    target.checked_status()?;
    backend.remove(&a).await.map_err(|e| e.to_string())?;

    let b = spawn_one(target, backend.as_ref(), "b").await;
    wait_for(
        &mut events,
        10,
        "Created(B)",
        |e| matches!(e, TermEvent::Created(i) if i.id == b),
    )
    .await?;
    let instance = backend.instance();
    if instance.is_none() {
        return Err("the core named no backend instance".to_string());
    }
    target
        .restart_backend()
        .await
        .map_err(|e| e.0.to_string())?;
    wait_for(
        &mut events,
        30,
        "Restarted(B)",
        |e| matches!(e, TermEvent::Restarted { id } if *id == b),
    )
    .await?;
    backend
        .list()
        .await
        .map_err(|e| format!("the same core refused a call after the restart: {e}"))?;
    if backend.instance() != instance {
        return Err("the backend instance changed across the restart".to_string());
    }

    let meta = std::fs::read_to_string(format!("{FIXTURES}/meta.json"))
        .map_err(|_| "no meta.json: run `sh tools/verify-herdr-core --capture`".to_string())?;
    let meta: serde_json::Value = serde_json::from_str(&meta).map_err(|e| e.to_string())?;
    let captured = meta
        .get("herdr_core_version")
        .and_then(|v| v.as_str())
        .unwrap_or("");
    if captured != target.version() {
        return Err(format!(
            "the fixtures are from herdr-core {captured}, the lane runs {}: run `sh tools/verify-herdr-core --capture`",
            target.version()
        ));
    }
    Ok(())
}

#[test]
fn combined_connect_attach_replay_resume_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "combined_connect_attach_replay_resume_on_herdr_core",
        daemon_lane::connect_attach_replay_resume,
    );
}

#[test]
fn image_paste_through_the_daemon_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "image_paste_through_the_daemon_on_herdr_core",
        daemon_lane::paste_image,
    );
}

#[test]
fn spawn_terminal_names_adopted_tabs_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "spawn_terminal_names_adopted_tabs_on_herdr_core",
        daemon_lane::name_adopted_tabs,
    );
}

#[test]
fn space_management_roundtrip() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run("space_management_roundtrip", daemon_lane::space_management);
}

#[test]
fn first_space_on_an_unwritten_document() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "first_space_on_an_unwritten_document",
        daemon_lane::first_space,
    );
}

#[test]
fn two_panels_recover_across_a_herdr_core_restart() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "two_panels_recover_across_a_herdr_core_restart",
        daemon_lane::two_panels_across_a_restart,
    );
}

#[test]
fn event_delivery_skips_blocked_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "event_delivery_skips_blocked_on_herdr_core",
        daemon_lane::delivery_skips_blocked,
    );
}

#[test]
fn foreground_names_the_running_program_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "foreground_names_the_running_program_on_herdr_core",
        daemon_lane::foreground_names_the_program,
    );
}

#[test]
fn events_reach_a_stand_in_inbox_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    daemon_lane::run(
        "events_reach_a_stand_in_inbox_on_herdr_core",
        daemon_lane::events_reach_an_inbox,
    );
}

/// The edge `hc send` shares: a program that turns blocked between the paste check and the
/// submit key can still receive the key. Only a core with `submit_guard` can close it, and none
/// does yet, so the case is a recorded skip, and a tripwire on a core that has the feature.
#[test]
fn event_delivery_never_submits_into_blocked_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let target = HerdrCoreTarget::from_lane();
    let verdict = if target.backend().capabilities().submit_guard {
        Verdict::Fail(contract::Failure::new(
            "mid_paste",
            "this core has submit_guard: write the mid-paste scenario (SPEC, The herdr-core run, The mid-paste edge) before adopting it",
        ))
    } else {
        Verdict::Skip(
            "the core lacks submit_guard: it can't withhold the submit key from a program that turns blocked after the paste check"
                .to_string(),
        )
    };
    let line = record(
        "event_delivery_never_submits_into_blocked_on_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Verdict::Fail(failure) = verdict {
        panic!("{line}\n{}", failure.message);
    }
}

/// Bytes of a deterministic pattern, so a file read back can be compared with what was put.
fn pattern(len: usize, seed: u8) -> Vec<u8> {
    let mut next = seed;
    (0..len)
        .map(|_| {
            next = next.wrapping_mul(31).wrapping_add(17);
            next
        })
        .collect()
}

/// `terminal.put` through the adapter: each file lands under the lane's root, beside its own
/// terminal, with the bytes put; a taken name gets a suffix; another terminal gets another folder.
async fn image_put_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    if !backend.capabilities().file_put {
        return Err("the core has no terminal.put".to_string());
    }
    let a = spawn_one(target, backend.as_ref(), "put-a").await;
    let b = spawn_one(target, backend.as_ref(), "put-b").await;
    let root = target
        .lane_root()
        .canonicalize()
        .map_err(|error| format!("the lane root: {error}"))?;
    let name = "combine-paste-1.png";
    let big = pattern(8_000_000, 3);
    let small = pattern(1_024, 9);
    let other = pattern(1_024, 21);
    let puts = [
        (&a, &big, backend.put_file(&a, name, &big).await),
        (&a, &small, backend.put_file(&a, name, &small).await),
        (&b, &other, backend.put_file(&b, name, &other).await),
    ];
    let mut landed = Vec::new();
    for (term, bytes, result) in puts {
        let put = result.map_err(|error| format!("put on {}: {error}", term.0))?;
        if put.bytes != bytes.len() as u64 {
            return Err(format!(
                "the core counted {} bytes of {}",
                put.bytes,
                bytes.len()
            ));
        }
        let path = std::path::Path::new(&put.path)
            .canonicalize()
            .map_err(|error| format!("the file {}: {error}", put.path))?;
        if !path.starts_with(&root) {
            return Err(format!("{} is not under the lane root", path.display()));
        }
        if std::fs::read(&path).map_err(|error| error.to_string())? != *bytes {
            return Err(format!("{} differs from what was put", path.display()));
        }
        landed.push(path);
    }
    if landed[0].parent() != landed[1].parent() {
        return Err("one terminal's files are in different folders".to_string());
    }
    if landed[0].parent() == landed[2].parent() {
        return Err("two terminals share a folder".to_string());
    }
    let taken = landed[1]
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("");
    if taken == name || !taken.starts_with("combine-paste-1") || !taken.ends_with(".png") {
        return Err(format!("the taken name came back as {taken:?}"));
    }
    backend.kill(&a).await.map_err(|error| error.to_string())?;
    backend.kill(&b).await.map_err(|error| error.to_string())?;
    Ok(())
}

#[test]
fn image_put_lands_beside_the_terminal_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(image_put_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("image_put", reason.clone())),
    };
    let line = record(
        "image_put_lands_beside_the_terminal_on_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

#[test]
fn watch_reports_real_core_changes() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(watch_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("watch", reason.clone())),
    };
    let line = record(
        "watch_reports_real_core_changes",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

/// Collects an attachment's `Data` bytes, crediting each, until `done` holds for what arrived.
async fn data_until(
    events: &mut combined::ports::AttachEvents,
    attachment: &mut Box<dyn combined::ports::Attachment>,
    seconds: u64,
    what: &str,
    done: impl Fn(&[u8]) -> bool,
) -> Result<Vec<u8>, String> {
    use combined::ports::AttachEvent;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(seconds);
    let mut seen = Vec::new();
    loop {
        if done(&seen) {
            return Ok(seen);
        }
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, events.next()).await {
            Ok(Some((_, AttachEvent::Data(bytes)))) => {
                attachment
                    .credit(bytes.len() as u32)
                    .await
                    .map_err(|e| e.to_string())?;
                seen.extend_from_slice(&bytes);
            }
            Ok(Some(_)) => {}
            Ok(None) => return Err(format!("the attachment ended before {what}")),
            Err(_) => {
                return Err(format!(
                    "no {what} within {seconds} s; got {:?}",
                    String::from_utf8_lossy(&seen)
                ))
            }
        }
    }
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// Waits until the program has been typed `bytes`, after the first `from` bytes it was typed.
async fn typed_after(
    target: &HerdrCoreTarget,
    term: &TermId,
    from: usize,
    bytes: &[u8],
) -> Result<Vec<u8>, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let typed = target.typed_input(term).map_err(|e| e.0.to_string())?;
        if typed.len() >= from && find(&typed[from..], bytes).is_some() {
            return Ok(typed);
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the program was never typed {:?}; it was typed {:?}",
                String::from_utf8_lossy(bytes),
                String::from_utf8_lossy(&typed)
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Asks the core for the program's kitty keyboard flags (`CSI ? u`, which the core answers
/// itself) and returns the flags it answered.
async fn kitty_flags(target: &mut HerdrCoreTarget, term: &TermId) -> Result<String, String> {
    let from = target.typed_input(term).map_err(|e| e.0.to_string())?.len();
    target
        .emit(term, b"\x1b[?u")
        .await
        .map_err(|e| e.0.to_string())?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let typed = target.typed_input(term).map_err(|e| e.0.to_string())?;
        let fresh = &typed[from.min(typed.len())..];
        if let Some(start) = find(fresh, b"\x1b[?") {
            if let Some(end) = fresh[start..].iter().position(|&b| b == b'u') {
                return Ok(String::from_utf8_lossy(&fresh[start + 3..start + end]).into_owned());
            }
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(format!(
                "the core never answered CSI ? u; the program was typed {:?}",
                String::from_utf8_lossy(fresh)
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// A fresh attachment's first paint: its bytes once `marker` has arrived and the stream has
/// been quiet for 300 ms.
async fn first_paint(
    target: &HerdrCoreTarget,
    term: &TermId,
    marker: &[u8],
) -> Result<Vec<u8>, String> {
    use combined::ports::AttachEvent;
    let backend = target.backend();
    let mut viewer = backend
        .attach(term, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    let mut events = viewer.events();
    let mut paint = data_until(&mut events, &mut viewer, 10, "the first paint", |seen| {
        find(seen, marker).is_some()
    })
    .await?;
    while let Ok(Some((_, event))) =
        tokio::time::timeout(Duration::from_millis(300), events.next()).await
    {
        if let AttachEvent::Data(bytes) = event {
            paint.extend_from_slice(&bytes);
        }
    }
    viewer.detach().await.map_err(|e| e.to_string())?;
    if !paint.starts_with(herdr_core_target::PAINT_START) {
        return Err(format!(
            "the first paint doesn't begin with CAN and DECSTR: {:?}",
            String::from_utf8_lossy(&paint)
        ));
    }
    Ok(paint)
}

/// Where `needle` is in `paint`, or an error naming `what`.
fn at(paint: &[u8], needle: &[u8], what: &str) -> Result<usize, String> {
    find(paint, needle).ok_or_else(|| {
        format!(
            "the paint has no {what} ({:?}): {:?}",
            String::from_utf8_lossy(needle),
            String::from_utf8_lossy(paint)
        )
    })
}

/// Checks that `paint` holds each of `steps`, each after the one before it.
fn in_order(paint: &[u8], steps: &[(&[u8], &str)]) -> Result<(), String> {
    let mut from = 0;
    for (needle, what) in steps {
        let found = at(&paint[from..], needle, what).map_err(|_| {
            format!(
                "the paint has no {what} ({:?}) after byte {from}: {:?}",
                String::from_utf8_lossy(needle),
                String::from_utf8_lossy(paint)
            )
        })?;
        from += found + needle.len();
    }
    Ok(())
}

/// The kitty keyboard flags `CSI = f ; 1 u` sets in `paint`, in order.
fn flags_set(paint: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    let mut rest = paint;
    while let Some(start) = find(rest, b"\x1b[=") {
        rest = &rest[start + 3..];
        if let Some(end) = find(rest, b";1u") {
            found.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        }
    }
    found
}

/// #393. What the terminal panel's kitty keyboard support relies on: herdr-core relays the
/// program's mode sequences to a viewer unchanged, takes the keys the panel encodes as typed
/// bytes to the program unchanged, and restores the flags in every paint, the main screen's
/// before the switch to the alternate screen and its second DECSTR, the alternate screen's after.
async fn kitty_keyboard_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    let term = spawn_one(target, backend.as_ref(), "kitty").await;
    let mut owner = backend
        .attach(&term, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    let mut events = owner.events();
    owner
        .focus(OwnershipGeneration(0))
        .await
        .map_err(|e| e.to_string())?;

    // The push reaches the viewer as the program wrote it; the core keeps the flags too.
    target
        .emit(&term, b"\x1b[>1uMARK1")
        .await
        .map_err(|e| e.0.to_string())?;
    data_until(&mut events, &mut owner, 10, "the relayed push", |seen| {
        find(seen, b"\x1b[>1uMARK1").is_some()
    })
    .await?;
    let flags = kitty_flags(target, &term).await?;
    if flags != "1" {
        return Err(format!(
            "the core answered flags {flags:?} after the push, not 1"
        ));
    }

    // What the panel sends under flag 1 (Ctrl+Enter, Shift+Enter, Alt+Enter, Shift+Tab,
    // Ctrl+Backspace, Escape) reaches the program byte for byte.
    let keys: &[u8] = b"\x1b[13;5u\x1b[13;2u\x1b[13;3u\x1b[9;2u\x1b[127;5u\x1b[27u";
    let from = target
        .typed_input(&term)
        .map_err(|e| e.0.to_string())?
        .len();
    owner
        .write(OwnershipGeneration(0), keys)
        .await
        .map_err(|e| e.to_string())?;
    let typed = typed_after(target, &term, from, keys).await?;
    if &typed[from..] != keys {
        return Err(format!(
            "the program was typed {:?}, not the keys alone",
            String::from_utf8_lossy(&typed[from..])
        ));
    }

    // A paint of the main screen, strictly in this order: the reset's `= 0`, the switch to the
    // main screen, then the flags set again.
    let paint = first_paint(target, &term, b"MARK1").await?;
    in_order(
        &paint,
        &[
            (b"\x1b[=0;1u", "the flags reset"),
            (b"\x1b[?1049l", "then the switch to the main screen"),
            (b"\x1b[=1;1u", "then the main screen's flags"),
        ],
    )?;
    if flags_set(&paint) != ["0", "1"] {
        return Err(format!(
            "the main screen's paint sets flags {:?}, expected 0, then 1: {:?}",
            flags_set(&paint),
            String::from_utf8_lossy(&paint)
        ));
    }

    // The alternate screen keeps flags of its own. A paint of it restores the main screen's
    // flags on the main screen, then switches, sends DECSTR again and restores the alternate
    // screen's.
    target
        .emit(&term, b"\x1b[?1049h\x1b[>3uALT")
        .await
        .map_err(|e| e.0.to_string())?;
    let flags = kitty_flags(target, &term).await?;
    if flags != "3" {
        return Err(format!(
            "the core answered flags {flags:?} on the alternate screen, not 3"
        ));
    }
    let paint = first_paint(target, &term, b"ALT").await?;
    in_order(
        &paint,
        &[
            (b"\x1b[=0;1u", "the flags reset"),
            (b"\x1b[?1049l", "then the switch to the main screen"),
            (b"\x1b[=1;1u", "then the main screen's flags"),
            (
                b"\x1b[?1049h\x1b[!p",
                "then the switch to the alternate screen and DECSTR",
            ),
            (b"\x1b[=3;1u", "then the alternate screen's flags"),
        ],
    )?;
    if flags_set(&paint) != ["0", "1", "3"] {
        return Err(format!(
            "the alternate screen's paint sets flags {:?}, expected 0, 1, then 3: {:?}",
            flags_set(&paint),
            String::from_utf8_lossy(&paint)
        ));
    }

    // Flags of 0 are never set again: only the reset's `= 0`, on whichever screen the viewer
    // shows, clears them. Why the panel clears both screens' flags at a paint's start.
    target
        .emit(&term, b"\x1b[?1049l\x1b[<uMARK2")
        .await
        .map_err(|e| e.0.to_string())?;
    let flags = kitty_flags(target, &term).await?;
    if flags != "0" {
        return Err(format!(
            "the core answered flags {flags:?} after the pop, not 0"
        ));
    }
    let paint = first_paint(target, &term, b"MARK2").await?;
    if flags_set(&paint) != ["0"] {
        return Err(format!(
            "a paint with no flags sets {:?}, expected only the reset's 0: {:?}",
            flags_set(&paint),
            String::from_utf8_lossy(&paint)
        ));
    }

    owner.detach().await.map_err(|e| e.to_string())?;
    backend.kill(&term).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// #393: the kitty keyboard protocol between a program and Combine's terminal panel.
#[test]
fn kitty_keyboard_flags_and_keys_pass_through_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(kitty_keyboard_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("kitty_keyboard", reason.clone())),
    };
    let line = record(
        "kitty_keyboard_flags_and_keys_pass_through_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

/// A 4 by 4 pixel PNG in base64, sent as two chunks, as a program splits a larger one.
const IMAGE_DATA: [&str; 2] = [
    "iVBORw0KGgoAAAANSUhEUgAAAAQAAAAECAIAAAAmkwkpAAAAEElEQVR4nGM4IWcD",
    "RwzEcQDgQxIh0JD36gAAAABJRU5ErkJggg==",
];

/// The two rows of cells that show image 33620483 (0x02010203: the foreground colour 1, 2, 3
/// and the third mark, 2, as its high byte), placement 7 (the underline colour). Each row names
/// itself in its first cell and leaves the marks of the rest out.
const IMAGE_ROWS: [&str; 2] = [
    "\x1b[38;2;1;2;3m\x1b[58;5;7m\u{10eeee}\u{305}\u{305}\u{30e}\u{10eeee}\u{10eeee}\x1b[0m",
    "\x1b[38;2;1;2;3m\x1b[58;5;7m\u{10eeee}\u{30d}\u{305}\u{30e}\u{10eeee}\u{10eeee}\x1b[0m",
];

/// What a program such as Claude Code writes to show an image: the data with a virtual
/// placement of 3 by 2 cells, then the cells, then `marker`.
fn image_output(marker: &str) -> String {
    let [first, last] = IMAGE_DATA;
    let [top, bottom] = IMAGE_ROWS;
    format!(
        "\x1b_Ga=T,U=1,q=2,f=100,i=33620483,p=7,c=3,r=2,m=1;{first}\x1b\\\x1b_Gm=0;{last}\x1b\\\
         {top}\r\n{bottom}\r\n{marker}"
    )
}

/// Checks that a paint repeats the image's cells and holds no kitty graphics command. herdr-core
/// 0.1.23 sends none; a core that does has gained what the app works around, and the message
/// says what to change.
fn cells_without_image(paint: &[u8]) -> Result<(), String> {
    if let Some(start) = find(paint, b"\x1b_G") {
        let end = paint.len().min(start + 200);
        return Err(format!(
            "herdr-core now sends image commands in a first paint (herdrdev/herdr-core#234, PR \
             #237), which Combine doesn't rely on yet. Nothing is broken by that alone. To do:\n\
             1. Check in the app, with this core, that an image sent while no panel showed the \
             terminal is drawn when a panel opens, and that images already drawn stay. If not, \
             fix app/web/src/renderers/terminal/kittyGraphics.ts for the commands below.\n\
             2. Change this test to require the image data in the paint, for a core that sends it.\n\
             3. Update SPEC.md (\"Inline images\": Paints, What a hidden panel misses; \"The \
             herdr-core run\": the image test) and docs/herdr-core-requests.md, request 4.\n\
             The first command, at byte {start} of the paint: {:?}",
            String::from_utf8_lossy(&paint[start..end])
        ));
    }
    in_order(
        paint,
        &[
            (b"38;2;1;2;3", "the image ID's colour"),
            (
                "\u{10eeee}\u{305}\u{305}\u{30e}".as_bytes(),
                "then the top row's first cell and its marks",
            ),
            (
                "\u{10eeee}\u{30d}\u{305}\u{30e}".as_bytes(),
                "then the bottom row's first cell and its marks",
            ),
        ],
    )?;
    for (what, colour) in [("ID", "38;2;1;2;3"), ("placement", "58;5;7")] {
        at(paint, colour.as_bytes(), &format!("image {what} colour"))?;
    }
    let cells = paint
        .windows("\u{10eeee}".len())
        .filter(|w| *w == "\u{10eeee}".as_bytes())
        .count();
    if cells != 6 {
        return Err(format!("the paint has {cells} image cells, not 6"));
    }
    Ok(())
}

/// #441. What the terminal panel's images rely on: herdr-core relays image data and placement
/// to an attached viewer unchanged, and a later attach's paint repeats the cells, with the marks
/// and colours that name the image, but not the image. So the app remembers images itself, and
/// one sent while no panel shows the terminal stays blank.
async fn images_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    let term = spawn_one(target, backend.as_ref(), "images").await;
    let mut viewer = backend
        .attach(&term, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    let mut events = viewer.events();

    let output = image_output("SEEN");
    target
        .emit(&term, output.as_bytes())
        .await
        .map_err(|e| e.0.to_string())?;
    let live = data_until(&mut events, &mut viewer, 10, "the live image", |seen| {
        find(seen, b"SEEN").is_some()
    })
    .await?;
    at(&live, output.as_bytes(), "live image, byte for byte")?;
    let paint = first_paint(target, &term, b"SEEN").await?;
    cells_without_image(&paint).map_err(|e| format!("a second viewer: {e}"))?;
    viewer.detach().await.map_err(|e| e.to_string())?;
    backend.kill(&term).await.map_err(|e| e.to_string())?;

    // A terminal nobody is attached to as the program sends it: nothing brings the data later.
    let term = spawn_one(target, backend.as_ref(), "images-unseen").await;
    let output = image_output("UNSEEN");
    target
        .emit(&term, output.as_bytes())
        .await
        .map_err(|e| e.0.to_string())?;
    let paint = first_paint(target, &term, b"UNSEEN").await?;
    cells_without_image(&paint).map_err(|e| format!("sent while nobody was attached: {e}"))?;

    backend.kill(&term).await.map_err(|e| e.to_string())?;
    Ok(())
}

/// #441: images in a terminal, live and on a later attach.
#[test]
fn images_are_relayed_live_and_not_repainted_by_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(images_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("images", reason.clone())),
    };
    let line = record(
        "images_are_relayed_live_and_not_repainted_by_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

/// #377. What a prompt to Codex relies on: a paint gives the cursor's row, and a send says when
/// the program didn't start on it. herdr-core documents neither the end of a paint nor its order.
async fn prompt_look_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    let term = spawn_one(target, backend.as_ref(), "prompt-look").await;
    let row = |column, text: &str, dim: &str, above: &str| {
        Some(CursorRow {
            column,
            text: text.to_string(),
            dim: dim.to_string(),
            above: above.to_string(),
        })
    };
    // The text above the box starts in the last column and wraps: each screen row counts.
    let steps: [(&str, Option<CursorRow>); 5] = [
        ("before\r\n\x1b[?1049h\x1b[2J\x1b[1;80Htop\x1b[3;1H\x1b[1m› \x1b[0;2mempty box\x1b[0m   \r\n\r\n foot\x1b[3;3H", row(2, "› empty box", "empty box", "op")),
        ("\x1b[3;3H\x1b[0mempty box\x1b[3;3H", row(2, "› empty box", "", "op")),
        ("\x1b[?25l", None),
        ("\x1b[?25h\x1b[6;4H", row(3, "", "", "foot")),
        ("\x1b[?1049l", row(0, "", "", "before")),
    ];
    for (n, (output, expected)) in steps.into_iter().enumerate() {
        target
            .emit(&term, output.as_bytes())
            .await
            .map_err(|e| e.0.to_string())?;
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        loop {
            let seen = backend.cursor_row(&term).await.map_err(|e| e.to_string())?;
            if seen == expected {
                break;
            }
            if tokio::time::Instant::now() >= deadline {
                return Err(format!("step {n}: saw {seen:?}, expected {expected:?}"));
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }

    for (state, expected) in [
        ("idle", PromptOutcome::Unsubmitted),
        ("working", PromptOutcome::Sent { turn: 0 }),
    ] {
        let status = format!("\x1b]7501;state={state}:app=combinetest\x1b\\");
        target
            .emit(&term, status.as_bytes())
            .await
            .map_err(|e| e.0.to_string())?;
        tokio::time::sleep(Duration::from_millis(500)).await;
        let outcome = backend
            .send_prompt(&term, "a prompt")
            .await
            .map_err(|e| e.to_string())?;
        if outcome != expected {
            return Err(format!("{state}: {outcome:?}, expected {expected:?}"));
        }
    }
    backend.kill(&term).await.map_err(|e| e.to_string())?;
    Ok(())
}

#[test]
fn a_prompt_is_looked_at_before_and_after_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(prompt_look_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("prompt_look", reason.clone())),
    };
    let line = record(
        "a_prompt_is_looked_at_before_and_after_on_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

/// The check above, without a core: a paint of the cells passes, and one that also brings the
/// image, in the form herdr-core PR #237 proposes, fails with what to do.
#[test]
fn a_paint_that_brings_images_says_what_to_change() {
    let [top, bottom] = IMAGE_ROWS;
    let cells = format!("\x18\x1b[!p{top}\r\n{bottom}\r\nSEEN");
    assert_eq!(cells_without_image(cells.as_bytes()), Ok(()));

    let [first, last] = IMAGE_DATA;
    let resent = format!(
        "{cells}\x1b_Ga=t,f=100,i=33620483,q=2,m=1;{first}\x1b\\\x1b_Gm=0;{last}\x1b\\\
         \x1b_Ga=p,U=1,i=33620483,p=7,c=3,r=2,q=2\x1b\\"
    );
    let reason = cells_without_image(resent.as_bytes()).expect_err("a resend is reported");
    for part in [
        "#234",
        "To do:",
        "kittyGraphics.ts",
        "SPEC.md",
        "a=t,f=100,i=33620483",
    ] {
        assert!(reason.contains(part), "no {part:?} in: {reason}");
    }
}

/// The shell the lane pins for the core (`SHELL` in `tools/herdr-core-lane.sh`), with startup
/// files only in the lane's own `ZDOTDIR`, whose `.zshrc` prints [`SHELL_READY`].
const LANE_SHELL: &str = "/bin/zsh";
const SHELL_READY: &str = "combine-shell-ready";

/// The plain shell on the real core: the adapter sends `argv: []` and an empty `env`, what the
/// daemon sends for `spawn_terminal` with `{ "type": "shell" }`. The contract this covers is
/// herdr-core's own choice for that request: the shell named by the core's `SHELL`, started as
/// a login shell. The lane pins that to `/bin/zsh` with a `ZDOTDIR` of its own, so the test
/// never depends on the user's shell or startup files; a user's real shell is the same
/// choice with their own `SHELL`. Only the fake covered the plain shell before.
/// The group the plain shell is started in: no herdr app runs on the lane core to adopt it.
const LANE_GROUP: &str = "combine-lane-group";

async fn plain_shell_scenario(target: &mut HerdrCoreTarget) -> Result<(), String> {
    let backend = target.backend();
    let mut events = backend.watch().await.map_err(|e| e.to_string())?;
    let cwd = target.scratch_dir("shell");
    let mut spec = target.spawn_spec(&cwd, 80, 24);
    spec.argv = Vec::new();
    spec.env.clear();
    // As the daemon spawns into a herdr-managed space: the group goes to the core as the
    // `herdr.space` label, with the space's name in `where`, and reads back as the same group.
    spec.group = Some(TermGroup {
        key: LANE_GROUP.to_string(),
        space_name: Some("Lane space".to_string()),
        tab_name: None,
    });
    let term = backend
        .spawn(spec)
        .await
        .map_err(|e| format!("spawning the plain shell: {e}"))?;
    let created = wait_for(
        &mut events,
        10,
        "Created(shell)",
        |e| matches!(e, TermEvent::Created(i) if i.id == term),
    )
    .await?;
    let TermEvent::Created(info) = created else {
        unreachable!()
    };
    if info.state != TermState::Running || info.cwd != cwd {
        return Err(format!(
            "the shell was created {:?} in {:?}, expected Running in {cwd:?}",
            info.state, info.cwd
        ));
    }
    let listed = backend.list().await.map_err(|e| e.to_string())?;
    let Some(listed) = listed.iter().find(|i| i.id == term) else {
        return Err(format!("list() is missing the shell {}", term.0));
    };
    if listed.state != TermState::Running {
        return Err(format!("list() shows the shell {:?}", listed.state));
    }
    for (what, group) in [("created", &info.group), ("listed", &listed.group)] {
        let read = group
            .as_ref()
            .map(|g| (g.key.as_str(), g.space_name.as_deref()));
        if read != Some((LANE_GROUP, Some("Lane space"))) {
            return Err(format!(
                "the shell was {what} in the group {group:?}, expected {LANE_GROUP:?} of \"Lane space\""
            ));
        }
    }
    if listed.labels.get("herdr.space").map(String::as_str) != Some(LANE_GROUP)
        || listed.labels.contains_key("herdr.tab")
    {
        return Err(format!(
            "the shell's labels are {:?}, expected herdr.space={LANE_GROUP} and no herdr.tab",
            listed.labels
        ));
    }
    // The backend chose the program for the empty argv: the lane's pinned shell.
    if listed.argv.first().map(String::as_str) != Some(LANE_SHELL) {
        return Err(format!(
            "the shell runs {:?}, expected the lane's {LANE_SHELL}",
            listed.argv
        ));
    }

    let address = term.0.trim_start_matches("hc:").to_string();
    let probe = target.probe().clone();
    let screen = |probe: &herdr_core_target::CoreProbe| -> Result<String, String> {
        let read = probe.call("terminal.read", json!({"terminal": address, "lines": 200}))?;
        Ok(read
            .get("text")
            .and_then(|t| t.as_str())
            .unwrap_or("")
            .to_string())
    };
    // Ready only once the lane's `.zshrc` has run: startup is over and the next read is the
    // prompt's. A slow startup only delays the marker.
    let started = tokio::time::Instant::now();
    while !screen(&probe)?.contains(SHELL_READY) {
        if started.elapsed() > Duration::from_secs(30) {
            return Err(format!(
                "the shell never printed {SHELL_READY} within 30 s; its screen:\n{}",
                screen(&probe)?
            ));
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    // `terminal.send` types after about 3 s of quiet. Wait for that quiet here, so the call
    // returns inside the probe's 5 s reply wait.
    let mut last = screen(&probe)?;
    let mut quiet_since = tokio::time::Instant::now();
    while quiet_since.elapsed() < Duration::from_millis(3_500) {
        if started.elapsed() > Duration::from_secs(45) {
            return Err("the shell never went quiet after its ready marker".to_string());
        }
        tokio::time::sleep(Duration::from_millis(250)).await;
        let now = screen(&probe)?;
        if now != last {
            last = now;
            quiet_since = tokio::time::Instant::now();
        }
    }

    // A shell answers: arithmetic only a shell expands, the name it runs as, and whether
    // zsh's `login` option is set. Each try asks for a fresh number, so an answer always
    // belongs to the try that sent it.
    let mut answer = None;
    let mut tried = Vec::new();
    for attempt in 0..3u32 {
        let expected = format!("combine-{}-ok", 42 + attempt);
        let text = format!(
            "echo combine-$((40+{}))-ok shell=$0 login=$([[ -o login ]] && echo yes || echo no)",
            2 + attempt
        );
        if let Err(error) = probe.call("terminal.send", json!({"terminal": address, "text": text}))
        {
            tried.push(format!("try {attempt}: send: {error}"));
        }
        let sent = tokio::time::Instant::now();
        while sent.elapsed() < Duration::from_secs(10) {
            if let Some(line) = screen(&probe)?.lines().find(|l| l.contains(&expected)) {
                answer = Some(line.to_string());
                break;
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        if answer.is_some() {
            break;
        }
        tried.push(format!("try {attempt}: no {expected} within 10 s"));
    }
    let Some(answer) = answer else {
        return Err(format!(
            "the shell never answered: {}; its screen:\n{}",
            tried.join("; "),
            screen(&probe)?
        ));
    };
    let shell = answer
        .split_once("shell=")
        .map(|(_, name)| name.split_whitespace().next().unwrap_or(""))
        .unwrap_or("");
    let shell = shell.trim_start_matches('-');
    let shell = shell.rsplit('/').next().unwrap_or(shell);
    let program = LANE_SHELL.rsplit('/').next().unwrap_or(LANE_SHELL);
    if shell != program {
        return Err(format!("the shell runs as {shell:?}, expected {program:?}"));
    }
    if !answer.split_whitespace().any(|word| word == "login=yes") {
        return Err(format!("the shell is not a login shell: {answer:?}"));
    }

    // A plain `cd` changes the foreground folder: the core sends `foreground`, which the watch
    // reports as `Changed`, and `list()` reads the same folder (SPEC, herdr's spaces). The
    // shell's own folder is the scratch directory, canonical, as the OS resolves it.
    if info.foreground_cwd.is_some() && info.foreground_cwd.as_deref() != Some(cwd.as_str()) {
        return Err(format!(
            "the shell was created with the foreground folder {:?}, expected {cwd:?} or none",
            info.foreground_cwd
        ));
    }
    let moved = target.scratch_dir("shell-cd");
    let text = format!("cd {moved}");
    probe
        .call("terminal.send", json!({"terminal": address, "text": text}))
        .map_err(|e| format!("sending the cd: {e}"))?;
    wait_for(&mut events, 15, "Changed(shell) in its new folder", |e| {
        matches!(e, TermEvent::Changed(i)
            if i.id == term && i.foreground_cwd.as_deref() == Some(moved.as_str()))
    })
    .await?;
    let listed = backend.list().await.map_err(|e| e.to_string())?;
    let folder = listed
        .iter()
        .find(|i| i.id == term)
        .and_then(|i| i.foreground_cwd.clone());
    if folder.as_deref() != Some(moved.as_str()) {
        return Err(format!(
            "list() shows the shell's foreground folder {folder:?}, expected {moved:?}"
        ));
    }

    backend.kill(&term).await.map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "Exited(shell)",
        |e| matches!(e, TermEvent::Exited { id, .. } if *id == term),
    )
    .await?;
    Ok(())
}

#[test]
fn plain_shell_spawns_on_herdr_core() {
    if herdr_core_target::lane().is_err() {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let outcome = HerdrCoreTarget::block_on(plain_shell_scenario(&mut target));
    let verdict = match &outcome {
        Ok(()) => Verdict::Pass,
        Err(reason) => Verdict::Fail(contract::Failure::new("shell", reason.clone())),
    };
    let line = record(
        "plain_shell_spawns_on_herdr_core",
        &target.describe(),
        &verdict,
    );
    if let Err(reason) = outcome {
        panic!("{line}\n{reason}");
    }
}

/// How many lines of `events.jsonl` are `kind` events of `address`.
fn recorded(path: &std::path::Path, address: &str, kind: &str) -> usize {
    let terminal = format!("\"terminal\":\"{address}\"");
    let kind = format!("\"type\":\"{kind}\"");
    std::fs::read_to_string(path)
        .map(|text| {
            text.lines()
                .filter(|line| line.contains(&terminal) && line.contains(&kind))
                .count()
        })
        .unwrap_or(0)
}

/// Waits until `events.jsonl` holds more than `before` `kind` events of `address`.
async fn recorded_after(
    path: &std::path::Path,
    address: &str,
    kind: &str,
    before: usize,
) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while recorded(path, address, kind) <= before {
        if std::time::Instant::now() >= deadline {
            return Err(format!(
                "no {kind} event of {address} within 5 s: stop and report"
            ));
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    Ok(())
}

/// The `status`, `status_ms`, `turn` and `title` of `address` in a subscribe fixture.
fn reported_fields(file: &str, address: &str) -> Result<Vec<serde_json::Value>, String> {
    let text = std::fs::read_to_string(format!("{FIXTURES}/{file}")).map_err(|e| e.to_string())?;
    let snapshot: serde_json::Value = serde_json::from_str(&text).map_err(|e| e.to_string())?;
    let terminal = snapshot["terminals"]
        .as_array()
        .and_then(|all| all.iter().find(|t| t["address"] == address))
        .ok_or_else(|| format!("{file} lists no {address}"))?;
    Ok(["status", "status_ms", "turn", "title"]
        .iter()
        .map(|key| terminal[*key].clone())
        .collect())
}

async fn capture_scenario(target: &mut HerdrCoreTarget) -> Result<serde_json::Value, String> {
    let dir = std::path::Path::new(FIXTURES);
    let backend = target.backend();
    let control = target.control().clone();
    control.record_raw_events(dir).map_err(|e| e.to_string())?;
    let probe = target.probe().clone();
    let mut steps = Vec::new();

    let z = spawn_one(target, backend.as_ref(), "z").await;
    steps.push("spawned Z, which runs through the capture");
    let z_address = z.0.trim_start_matches("hc:").to_string();
    target
        .emit(&z, REPORT_Z)
        .await
        .map_err(|e| e.0.to_string())?;
    target
        .emit(&z, TITLE_Z)
        .await
        .map_err(|e| e.0.to_string())?;
    let reported = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        let got = probe
            .call("terminal.get", json!({"terminal": z_address}))
            .map_err(|e| e.to_string())?;
        if got["status"]["state"] == "working" && got["title"] == "capture-z" {
            break;
        }
        if std::time::Instant::now() >= reported {
            return Err("Z's report never reached the core: stop and report".to_string());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    tokio::time::sleep(Duration::from_millis(200)).await;
    steps.push("Z reported working with progress, msg and app, and set its window title");
    let mut events = backend.watch().await.map_err(|e| e.to_string())?;
    steps.push("subscribed: subscribe-1.json");

    let a = spawn_one(target, backend.as_ref(), "a").await;
    wait_for(
        &mut events,
        10,
        "Created(A)",
        |e| matches!(e, TermEvent::Created(i) if i.id == a),
    )
    .await?;
    let address = a.0.trim_start_matches("hc:").to_string();
    probe
        .call(
            "terminal.label",
            json!({"terminal": address, "labels": {"captured": "yes"}}),
        )
        .map_err(|e| e.to_string())?;
    steps.push("labelled A");
    let events_path = dir.join("events.jsonl");
    for report in [REPORT_WORKING, REPORT_BLOCKED, REPORT_DONE] {
        let before = recorded(&events_path, &address, "status");
        target.emit(&a, report).await.map_err(|e| e.0.to_string())?;
        recorded_after(&events_path, &address, "status", before).await?;
    }
    let before = recorded(&events_path, &address, "title");
    target
        .emit(&a, TITLE_A)
        .await
        .map_err(|e| e.0.to_string())?;
    recorded_after(&events_path, &address, "title", before).await?;
    steps.push("A reported working (progress 10), blocked (permission), then done, and set its window title");
    target
        .emit(&a, REPORT_UNKNOWN)
        .await
        .map_err(|e| e.0.to_string())?;
    tokio::time::sleep(Duration::from_secs(3)).await;
    let thinking = std::fs::read_to_string(&events_path)
        .map(|text| text.lines().any(|line| line.contains("thinking")))
        .unwrap_or(false);
    steps.push(if thinking {
        "A reported the unknown word thinking: the core passed it on"
    } else {
        "A reported the unknown word thinking: the core refused it"
    });
    let mut attachment = backend
        .attach(&a, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    attachment
        .focus(OwnershipGeneration(0))
        .await
        .map_err(|e| e.to_string())?;
    attachment
        .resize(OwnershipGeneration(0), 100, 30)
        .await
        .map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "a size event",
        |e| matches!(e, TermEvent::Changed(i) if i.id == a && i.cols == 100),
    )
    .await?;
    steps.push("attached A, focused it and resized it to 100x30");
    attachment.detach().await.map_err(|e| e.to_string())?;
    backend.kill(&a).await.map_err(|e| e.to_string())?;
    wait_for(
        &mut events,
        10,
        "Exited(A)",
        |e| matches!(e, TermEvent::Exited { id, .. } if *id == a),
    )
    .await?;
    // A destructive call follows a fresh status whose core id passed the pin, as the crash
    // path does.
    target.checked_status()?;
    probe
        .call("terminal.rm", json!({"terminal": address}))
        .map_err(|e| e.to_string())?;
    steps.push("killed and removed A");

    let b = spawn_one(target, backend.as_ref(), "b").await;
    wait_for(
        &mut events,
        10,
        "Created(B)",
        |e| matches!(e, TermEvent::Created(i) if i.id == b),
    )
    .await?;
    target
        .restart_backend()
        .await
        .map_err(|e| e.0.to_string())?;
    wait_for(
        &mut events,
        30,
        "Restarted(B)",
        |e| matches!(e, TermEvent::Restarted { id } if *id == b),
    )
    .await?;
    steps.push("spawned B and restarted the core: subscribe-2.json");

    tokio::time::sleep(Duration::from_secs(16)).await;
    steps.push("waited 16 s for a heartbeat");

    control.stall_watch_credit(true);
    let mut attachment = backend
        .attach(&b, attach_options())
        .await
        .map_err(|e| e.to_string())?;
    attachment
        .focus(OwnershipGeneration(0))
        .await
        .map_err(|e| e.to_string())?;
    let started = std::time::Instant::now();
    let missed_seen = || {
        std::fs::read_to_string(&events_path)
            .map(|text| text.lines().any(|line| line.contains("\"missed\"")))
            .unwrap_or(false)
    };
    let mut sent = 0u32;
    while sent < 100_000 && started.elapsed() < Duration::from_secs(120) {
        let (cols, rows) = if sent.is_multiple_of(2) {
            (81, 24)
        } else {
            (80, 24)
        };
        if attachment
            .resize(OwnershipGeneration(0), cols, rows)
            .await
            .is_err()
        {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        sent += 1;
        if sent.is_multiple_of(512) {
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
    control.stall_watch_credit(false);
    let wait_until = std::time::Instant::now() + Duration::from_secs(10);
    while !missed_seen() && std::time::Instant::now() < wait_until {
        let _ = next_event(&mut events, 1).await;
    }
    steps.push("stalled the watcher's credit, flooded size events, released");
    attachment.detach().await.map_err(|e| e.to_string())?;

    let first = reported_fields("subscribe-1.json", &z_address)?;
    let second = reported_fields("subscribe-2.json", &z_address)?;
    let differing: Vec<&str> = ["status", "status_ms", "turn", "title"]
        .into_iter()
        .zip(first.iter().zip(&second))
        .filter(|(_, (before, after))| before != after)
        .map(|(key, _)| key)
        .collect();
    let restart_step = if differing.is_empty() {
        "the restart kept Z's status, status_ms, turn and title".to_string()
    } else {
        format!("the restart changed Z's {}", differing.join(", "))
    };

    let lines = std::fs::read_to_string(&events_path).map_err(|e| e.to_string())?;
    let has = |needle: &str| lines.lines().any(|line| line.contains(needle));
    let a_created = lines.lines().next().is_some_and(|line| {
        line.contains(&format!("\"terminal\":\"{address}\""))
            && line.contains("\"type\":\"created\"")
    });
    if !a_created {
        return Err("events.jsonl does not start with A's created: stop and report".to_string());
    }
    for kind in ["status", "turn", "title"] {
        if !has(&format!("\"type\":\"{kind}\"")) {
            return Err(format!("the capture saw no {kind} event: stop and report"));
        }
    }
    if !has("\"type\":\"size\"") {
        return Err("the capture saw no size event: stop and report".to_string());
    }
    if !has("heartbeat") {
        return Err("the capture saw no heartbeat: stop and report".to_string());
    }
    Ok(json!({
        "herdr_core_version": target.version(),
        "steps": steps.iter().map(|s| s.to_string()).chain([restart_step]).collect::<Vec<_>>(),
        "heartbeat_observed": true,
        "missed_observed": missed_seen(),
    }))
}

/// Rewrites the committed event fixtures from the lane's core. Run with
/// `sh tools/verify-herdr-core --capture`.
#[test]
fn capture_event_fixtures() {
    if herdr_core_target::lane().is_err()
        || std::env::var("COMBINE_HC_CAPTURE").as_deref() != Ok("1")
    {
        return;
    }
    let mut target = HerdrCoreTarget::from_lane();
    let meta = HerdrCoreTarget::block_on(capture_scenario(&mut target))
        .unwrap_or_else(|reason| panic!("capture failed: {reason}"));
    std::fs::write(
        format!("{FIXTURES}/meta.json"),
        serde_json::to_string_pretty(&meta).expect("meta") + "\n",
    )
    .expect("meta.json");
}

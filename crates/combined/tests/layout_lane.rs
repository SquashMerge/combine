#![cfg(feature = "test-support")]
//! The layout lane: the layouts' reads and writes and the template reads run on a blocking
//! thread, so a stalled layout or template file doesn't hold terminal output. The store is
//! stalled by blocking its thread inside a read, a write or a listing, and the tests assert on
//! the store's state, its record of calls and counts, never on how long an answer took.

mod common;
mod daemon_support;
mod panel_support;
mod spawn_support;

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, DaemonMessage, Layout, LayoutNode, LayoutOp, ListTemplates, Ratio, RequestId,
    SpawnSource, SpawnTerminal, SplitDirection, TermId,
};
use combined::core::{LayoutTiming, LAYOUT_FILE};
use combined::ports::StoreError;
use combined::rpc::ServeOptions;
use daemon_support::{wait_until, WireClient};
use panel_support::{
    attach, read_until_tail, settled_read_count, watch_panels, PanelRig, PanelServerConfig,
    StallingStore, StoreOp, ANSWER_WAIT,
};
use spawn_support::{expect_spawned, expect_templates, terminal_panel_json};

/// How long a test waits to be sure something doesn't happen.
const QUIET: Duration = Duration::from_millis(300);

/// Writes soon after a mutation.
const PROMPT: LayoutTiming = LayoutTiming {
    debounce_ms: 20,
    max_wait_ms: 100,
    retry_ms: 3_600_000,
};
/// Writes only at shutdown.
const HELD: LayoutTiming = LayoutTiming {
    debounce_ms: 60_000,
    max_wait_ms: 60_000,
    retry_ms: 3_600_000,
};

/// What someone else writes: the split `main` | `side` at ratio 0.3.
const OUTSIDE: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.3,
    "a":{"type":"tile","id":"main","panels":[],"active":null},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;
/// Another outside edit: the same split at ratio 0.5, with a panel in `side`.
const EDIT: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.5,
    "a":{"type":"tile","id":"main","panels":[],"active":null},
    "b":{"type":"tile","id":"side","panels":["notes"],"active":"notes"}},"groups":[]}"#;

fn template() -> Vec<u8> {
    terminal_panel_json(&["sh"], None)
}

const TEMPLATE_FILE: &str = "panels/t/panel.json";

/// A rig on a stalling store with a terminal in the project and its panels read and watched.
fn rig_with(layout_timing: LayoutTiming) -> (PanelRig, Arc<StallingStore>, TermId) {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing,
        options: ServeOptions {
            watch_retry: Duration::from_millis(100),
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    let term = rig.spawn_terminal();
    wait_for_setup(&rig);
    (rig, store, term)
}

/// Waits until the space's panels were read and the panel lane watched it.
fn wait_for_setup(rig: &PanelRig) {
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()
            && rig.store.watch_count(&rig.space) >= 1),
        "the space's panels were never read"
    );
}

/// Has `client` watch the layout and waits until its first read and the read after the watch
/// are done.
fn watched_layout(rig: &PanelRig, client: &mut WireClient) -> Layout {
    let (layout, _) = watch_panels(client, &rig.space, 1);
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.space) >= 2),
        "the layout was never watched"
    );
    settled_read_count(&rig.store, &rig.space, LAYOUT_FILE, 2);
    layout
}

fn split_main() -> Vec<LayoutOp> {
    vec![LayoutOp::SplitTile {
        tile: "main".to_string(),
        dir: SplitDirection::H,
        new_tile: "side".to_string(),
        ratio: Ratio::new(0.5).unwrap(),
        panel: None,
        new_first: false,
    }]
}

fn set_ratio(ratio: f64) -> Vec<LayoutOp> {
    vec![LayoutOp::SetRatio {
        leaves: vec!["main".to_string(), "side".to_string()],
        ratio: Ratio::new(ratio).unwrap(),
    }]
}

/// Sends a mutation and returns the layout that answers it.
fn mutate(
    rig: &PanelRig,
    client: &mut WireClient,
    request: u64,
    base: u64,
    ops: Vec<LayoutOp>,
) -> Layout {
    client.send(&ClientMessage::MutateLayout(
        combine_protocol::MutateLayout {
            request: RequestId(request),
            space: rig.space.0.clone(),
            base_layout_revision: base,
            ops,
        },
    ));
    loop {
        match client.recv() {
            DaemonMessage::Layout(layout) if layout.request == Some(RequestId(request)) => {
                return layout
            }
            DaemonMessage::Layout(_) | DaemonMessage::Panels(_) => {}
            other => panic!("expected the layout, got {other:?}"),
        }
    }
}

/// Splits `main` and waits until the daemon wrote it, with its comparing read and the echo read
/// after the two reads of `watched_layout`.
fn split_written(rig: &PanelRig, client: &mut WireClient) {
    assert_eq!(
        mutate(rig, client, 2, 0, split_main())
            .layout
            .layout_revision,
        1
    );
    assert!(
        wait_until(ANSWER_WAIT, || rig.write_count(LAYOUT_FILE) == 1),
        "the split was never written"
    );
    settled_read_count(&rig.store, &rig.space, LAYOUT_FILE, 4);
}

fn ratio_of(root: &LayoutNode) -> f64 {
    match root {
        LayoutNode::Split { ratio, .. } => ratio.get(),
        LayoutNode::Tile { .. } => panic!("the root is a tile"),
    }
}

/// Waits for the push of an outside edit to ratio `ratio`.
fn expect_push_with_ratio(client: &WireClient, ratio: f64) {
    loop {
        match client.recv_within(ANSWER_WAIT) {
            Some(DaemonMessage::Layout(push))
                if push.request.is_none() && ratio_of(&push.layout.tabs[0].root) == ratio =>
            {
                return
            }
            Some(_) => {}
            None => panic!("the push with ratio {ratio} never arrived"),
        }
    }
}

/// `true` when a layout push arrives within `QUIET`.
fn pushed_within_quiet(client: &WireClient) -> bool {
    let deadline = std::time::Instant::now() + QUIET;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match client.recv_within(left) {
            Some(DaemonMessage::Layout(_)) => return true,
            Some(_) => {}
            None => return false,
        }
    }
}

fn stored(rig: &PanelRig) -> serde_json::Value {
    serde_json::from_slice(&rig.store.bytes(&rig.space, LAYOUT_FILE).unwrap()).unwrap()
}

fn side_panels(layout: &serde_json::Value) -> Vec<String> {
    layout["root"]["b"]["panels"]
        .as_array()
        .unwrap()
        .iter()
        .map(|panel| panel.as_str().unwrap().to_string())
        .collect()
}

/// Terminal output must flow to `client` while the store holds `what`: two rounds of a marker
/// and a second's pause.
fn assert_output_flows(
    rig: &PanelRig,
    client: &mut WireClient,
    attachment: combine_protocol::AttachmentId,
    term: &TermId,
    what: &str,
) {
    for round in 1..=2 {
        let marker = format!("marker-{round}");
        rig.control.emit(term, marker.as_bytes());
        assert!(
            read_until_tail(
                client,
                attachment,
                marker.as_bytes(),
                Duration::from_secs(2)
            )
            .is_some(),
            "terminal output stopped flowing while {what} ({round})"
        );
        thread::sleep(Duration::from_secs(1));
    }
}

fn list_templates(rig: &PanelRig, client: &mut WireClient, request: u64) {
    client.send(&ClientMessage::ListTemplates(ListTemplates {
        request: RequestId(request),
        space: rig.space.0.clone(),
    }));
}

/// Releases `stall` after the held call started and `QUIET` passed, setting `released` first.
fn release_later(
    store: &Arc<StallingStore>,
    stall: panel_support::Stall,
    released: &Arc<AtomicBool>,
) -> thread::JoinHandle<()> {
    let store = Arc::clone(store);
    let released = Arc::clone(released);
    thread::spawn(move || {
        assert!(
            wait_until(ANSWER_WAIT, || store.entered()),
            "the stalled call never started"
        );
        thread::sleep(QUIET);
        released.store(true, Ordering::SeqCst);
        stall.release();
    })
}

#[test]
fn a_stalled_layout_read_leaves_terminal_frames_flowing() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);

    let stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, OUTSIDE.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled read never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a layout read was stalled",
    );

    stall.release();
    expect_push_with_ratio(&client, 0.3);
}

#[test]
fn a_stalled_comparing_read_leaves_terminal_frames_flowing() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);
    split_written(&rig, &mut client);

    let stall = store.stall(&rig.space, LAYOUT_FILE);
    assert_eq!(
        mutate(&rig, &mut client, 3, 1, set_ratio(0.7))
            .layout
            .layout_revision,
        2
    );
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled comparing read never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a comparing read was stalled",
    );
    assert_eq!(rig.write_count(LAYOUT_FILE), 1);

    stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.write_count(LAYOUT_FILE) == 2),
        "the second write never happened"
    );
    assert_eq!(stored(&rig)["root"]["ratio"], 0.7);
}

#[test]
fn a_stalled_template_listing_leaves_terminal_frames_flowing() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();

    let stall = store.stall_list(&rig.space, "panels");
    list_templates(&rig, &mut client, 7);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled listing never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a template listing was stalled",
    );

    stall.release();
    let templates = expect_templates(&client, 7);
    assert_eq!(templates.error, None);
}

#[test]
fn a_stalled_template_read_in_a_listing_leaves_terminal_frames_flowing() {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing: PROMPT,
        ..PanelServerConfig::default()
    });
    rig.store.write_quiet(&rig.space, TEMPLATE_FILE, template());
    let term = rig.spawn_terminal();
    wait_for_setup(&rig);
    settled_read_count(&rig.store, &rig.space, TEMPLATE_FILE, 1);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();

    let stall = store.stall(&rig.space, TEMPLATE_FILE);
    list_templates(&rig, &mut client, 7);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled template read never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a template read in a listing was stalled",
    );

    stall.release();
    let templates = expect_templates(&client, 7);
    assert_eq!(templates.error, None);
    let panels: Vec<&str> = templates
        .templates
        .iter()
        .map(|info| info.panel.as_str())
        .collect();
    assert_eq!(panels, ["t"]);
}

#[test]
fn a_stalled_template_read_in_a_spawn_leaves_terminal_frames_flowing() {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing: PROMPT,
        ..PanelServerConfig::default()
    });
    rig.store.write_quiet(&rig.space, TEMPLATE_FILE, template());
    let term = rig.spawn_terminal();
    wait_for_setup(&rig);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();
    list_templates(&rig, &mut client, 7);
    let hash = expect_templates(&client, 7).templates[0].hash.clone();
    settled_read_count(&rig.store, &rig.space, TEMPLATE_FILE, 2);

    let stall = store.stall(&rig.space, TEMPLATE_FILE);
    client.send(&ClientMessage::SpawnTerminal(SpawnTerminal {
        request: RequestId(8),
        space: rig.space.0.clone(),
        source: SpawnSource::Template {
            panel: "t".to_string(),
            hash,
        },
    }));
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled template read never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a template read in a spawn was stalled",
    );

    stall.release();
    let spawned = expect_spawned(&client, 8);
    assert_eq!(spawned.space, rig.space.0);
}

#[test]
fn template_work_of_a_closed_connection_is_dropped_before_it_starts() {
    let (rig, store, _term) = rig_with(PROMPT);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);

    let stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, OUTSIDE.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled read never started"
    );

    let mut other = rig.client();
    let open = rig.connections();
    list_templates(&rig, &mut other, 7);
    drop(other);
    assert!(
        wait_until(ANSWER_WAIT, || rig.connections() < open),
        "the connection never closed"
    );
    let listings = rig.store.list_count(&rig.space, "panels");

    stall.release();
    expect_push_with_ratio(&client, 0.3);
    thread::sleep(QUIET);
    assert_eq!(rig.store.list_count(&rig.space, "panels"), listings);
}

#[test]
fn overlapping_layout_work_keeps_an_outside_edit() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);
    split_written(&rig, &mut client);

    let armed = store.log().len();
    let stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, EDIT.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled read never started"
    );
    mutate(&rig, &mut client, 3, 1, set_ratio(0.7));
    thread::sleep(QUIET);
    assert!(
        !store.log()[armed..]
            .iter()
            .any(|op| matches!(op, StoreOp::Write(path, _) if path == LAYOUT_FILE)),
        "a write started while the lane was held"
    );
    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "layout work overlapped",
    );

    stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.write_count(LAYOUT_FILE) == 2),
        "the second write never happened"
    );
    let layout = stored(&rig);
    assert_eq!(layout["root"]["ratio"], 0.7);
    assert_eq!(side_panels(&layout), ["notes"]);
}

#[test]
fn the_echo_of_a_stalled_write_is_not_an_outside_edit() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);
    split_written(&rig, &mut client);

    let stall = store.stall_write(&rig.space, LAYOUT_FILE);
    let revision = mutate(&rig, &mut client, 3, 1, set_ratio(0.7))
        .layout
        .layout_revision;
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled write never started"
    );
    assert_output_flows(&rig, &mut marker, attachment, &term, "a write was stalled");

    stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.write_count(LAYOUT_FILE) == 2),
        "the second write never happened"
    );
    assert!(
        !pushed_within_quiet(&client),
        "the echo of the daemon's own write was taken for an outside edit"
    );
    let mut second = rig.client();
    let (layout, _) = watch_panels(&mut second, &rig.space, 9);
    assert_eq!(layout.layout.layout_revision, revision);
}

#[test]
fn shutdown_waits_for_a_held_flush_read_and_writes_the_pending_ops() {
    let (mut rig, store, _term) = rig_with(HELD);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);
    assert_eq!(
        mutate(&rig, &mut client, 2, 0, split_main())
            .layout
            .layout_revision,
        1
    );
    assert_eq!(rig.write_count(LAYOUT_FILE), 0);

    let stall = store.stall(&rig.space, LAYOUT_FILE);
    let released = Arc::new(AtomicBool::new(false));
    let releaser = release_later(&store, stall, &released);
    assert!(rig.server.shutdown().is_none());
    assert!(
        released.load(Ordering::SeqCst),
        "shutdown finished before the held read was released"
    );
    releaser.join().unwrap();

    assert_eq!(rig.write_count(LAYOUT_FILE), 1);
    assert_eq!(stored(&rig)["root"]["ratio"], 0.5);
}

#[test]
fn shutdown_finishes_held_lane_work_and_the_write_queued_behind_it() {
    let (mut rig, store, _term) = rig_with(PROMPT);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);
    split_written(&rig, &mut client);

    let stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, EDIT.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled read never started"
    );
    mutate(&rig, &mut client, 3, 1, set_ratio(0.7));
    thread::sleep(QUIET);

    let released = Arc::new(AtomicBool::new(false));
    let releaser = release_later(&store, stall, &released);
    assert!(rig.server.shutdown().is_none());
    assert!(
        released.load(Ordering::SeqCst),
        "shutdown finished before the held read was released"
    );
    releaser.join().unwrap();

    assert_eq!(rig.write_count(LAYOUT_FILE), 2);
    let layout = stored(&rig);
    assert_eq!(layout["root"]["ratio"], 0.7);
    assert_eq!(side_panels(&layout), ["notes"]);
}

/// A write still running at shutdown doesn't use up the final flush's retry. The split's bytes
/// land and its outcome is held; a ratio change is accepted meanwhile, and an outside edit to
/// the side tile's panels replaces the file before any echo is delivered. The final flush's
/// comparing read finds that edit, the conflict rebases the ratio onto it, and the retry
/// writes both.
#[test]
fn shutdown_after_a_running_write_writes_ops_rebased_by_a_conflict() {
    let (mut rig, store, _term) = rig_with(PROMPT);
    let mut client = rig.client();
    watched_layout(&rig, &mut client);

    store.mute_changes();
    let stall = store.stall_after_write(&rig.space, LAYOUT_FILE);
    assert_eq!(
        mutate(&rig, &mut client, 2, 0, split_main())
            .layout
            .layout_revision,
        1
    );
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the split's write never started"
    );
    assert_eq!(
        stored(&rig)["root"]["ratio"],
        0.5,
        "the split's bytes landed"
    );
    mutate(&rig, &mut client, 3, 1, set_ratio(0.7));
    rig.store
        .write_quiet(&rig.space, LAYOUT_FILE, EDIT.as_bytes().to_vec());
    thread::sleep(QUIET);
    assert_eq!(
        rig.write_count(LAYOUT_FILE),
        1,
        "a write started while one ran"
    );

    let released = Arc::new(AtomicBool::new(false));
    let releaser = release_later(&store, stall, &released);
    assert!(rig.server.shutdown().is_none());
    assert!(
        released.load(Ordering::SeqCst),
        "shutdown finished before the held write was released"
    );
    releaser.join().unwrap();

    let layout = stored(&rig);
    assert_eq!(
        layout["root"]["ratio"], 0.7,
        "the rebased ratio was never written"
    );
    assert_eq!(side_panels(&layout), ["notes"], "the outside edit was lost");
}

/// While a space's first read is held, each `watch_layout` of it waits for that read. Those
/// answers count toward the connection's 16 layout replies: the 17th disconnects it before
/// the read lands, and another connection is answered once it does.
#[test]
fn watches_waiting_for_a_held_first_read_count_toward_the_reply_limit() {
    let (rig, store, _term) = rig_with(PROMPT);
    let mut other = rig.client();
    let mut greedy = rig.client();
    assert!(wait_until(ANSWER_WAIT, || rig.connections() == 2));
    let stall = store.stall(&rig.space, LAYOUT_FILE);
    let watch = |client: &mut WireClient, request: u64| {
        client.send(&ClientMessage::WatchLayout(combine_protocol::WatchLayout {
            request: RequestId(request),
            space: rig.space.0.clone(),
        }));
    };
    watch(&mut other, 100);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the first read never started"
    );
    for request in 1..=16 {
        watch(&mut greedy, request);
    }
    thread::sleep(QUIET);
    assert_eq!(
        rig.connections(),
        2,
        "16 waiting answers are within the bound"
    );
    watch(&mut greedy, 17);
    assert!(
        wait_until(ANSWER_WAIT, || rig.connections() == 1),
        "the connection was not disconnected while the first read was held"
    );

    stall.release();
    loop {
        match other.recv() {
            DaemonMessage::Layout(layout) if layout.request == Some(RequestId(100)) => break,
            DaemonMessage::Layout(_) | DaemonMessage::Panels(_) => {}
            message => panic!("expected the layout, got {message:?}"),
        }
    }
}

#[test]
fn a_stalled_watch_setup_leaves_terminal_frames_flowing() {
    let (rig, store, term) = rig_with(PROMPT);
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();

    let stall = store.stall_watch(&rig.space);
    watch_panels(&mut client, &rig.space, 1);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled watch setup never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a watch setup was stalled",
    );

    stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.space) >= 2),
        "the layout was never watched"
    );
}

#[test]
fn an_edit_made_during_the_watch_setup_reaches_the_client() {
    let (rig, store, _term) = rig_with(PROMPT);
    let mut client = rig.client();

    let stall = store.stall_watch(&rig.space);
    watch_panels(&mut client, &rig.space, 1);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled watch setup never started"
    );

    rig.store
        .write_quiet(&rig.space, LAYOUT_FILE, OUTSIDE.as_bytes().to_vec());
    assert!(
        !pushed_within_quiet(&client),
        "the edit was seen before the watch was set up"
    );

    stall.release();
    expect_push_with_ratio(&client, 0.3);
}

#[test]
fn a_stalled_watch_retry_leaves_terminal_frames_flowing() {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing: PROMPT,
        options: ServeOptions {
            watch_retry: Duration::from_millis(100),
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    rig.store.fail_watch(
        &rig.space,
        Some(StoreError::Unavailable("refused".to_string())),
    );
    let term = rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()),
        "the space's panels were never read"
    );
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);

    let stall = store.stall_watch(&rig.space);
    rig.store.fail_watch(&rig.space, None);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled watch retry never started"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a watch retry was stalled",
    );
    let listings = rig.store.list_count(&rig.space, "panels");

    stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.list_count(&rig.space, "panels")
            > listings),
        "the panels were never read again after the watch recovered"
    );
}

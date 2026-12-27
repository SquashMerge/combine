#![cfg(feature = "test-support")]
//! Panel lane and layout lane together: a file call held on one lane neither holds terminal
//! output nor the other lane, and each lane finishes its own work when its own call is released.
//! Asserts on the store's record of calls and on state, never on how long an answer took.

mod common;
mod daemon_support;
mod panel_support;
mod spawn_support;

use std::thread;
use std::time::Duration;

use combine_protocol::{DaemonMessage, LayoutNode, PanelState, TermId};
use combined::core::{LayoutTiming, LAYOUT_FILE};
use combined::rpc::ServeOptions;
use daemon_support::{wait_until, WireClient};
use panel_support::{
    attach, markdown, read_until_tail, settled_read_count, watch_panels, PanelRig,
    PanelServerConfig, StallingStore, StoreOp, ANSWER_WAIT,
};
use std::sync::Arc;

const CONTENT: &str = "panels/p/content.md";

const PROMPT: LayoutTiming = LayoutTiming {
    debounce_ms: 20,
    max_wait_ms: 100,
    retry_ms: 3_600_000,
};

/// What someone else writes: the split `main` | `side` at ratio 0.3.
const OUTSIDE: &str = r#"{"version":1,"root":{"type":"split","dir":"h","ratio":0.3,
    "a":{"type":"tile","id":"main","panels":[],"active":null},
    "b":{"type":"tile","id":"side","panels":[],"active":null}},"groups":[]}"#;

/// A rig on a stalling store with a terminal, a validated panel `p`, and the layout watched by
/// the returned client.
fn rig() -> (PanelRig, Arc<StallingStore>, TermId, WireClient) {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing: PROMPT,
        options: ServeOptions {
            watch_retry: Duration::from_millis(100),
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    let term = rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()
            && rig.store.watch_count(&rig.space) >= 1),
        "the space's panels were never read"
    );
    rig.create(panel_support::named("p", markdown("base")))
        .unwrap();
    rig.wait_state("p", PanelState::Validated);
    settled_read_count(&rig.store, &rig.space, CONTENT, 1);
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.space) >= 2),
        "the layout was never watched"
    );
    settled_read_count(&rig.store, &rig.space, LAYOUT_FILE, 2);
    (rig, store, term, client)
}

fn reads_of(store: &StallingStore, path: &str) -> usize {
    store
        .log()
        .iter()
        .filter(|op| matches!(op, StoreOp::Read(p) if p == path))
        .count()
}

fn assert_output_flows(
    rig: &PanelRig,
    marker: &mut WireClient,
    attachment: combine_protocol::AttachmentId,
    term: &TermId,
    what: &str,
) {
    for round in 1..=2 {
        let text = format!("marker-{round}");
        rig.control.emit(term, text.as_bytes());
        assert!(
            read_until_tail(marker, attachment, text.as_bytes(), Duration::from_secs(2)).is_some(),
            "terminal output stopped flowing while {what} ({round})"
        );
        thread::sleep(Duration::from_secs(1));
    }
}

fn expect_push_with_ratio(client: &WireClient, ratio: f64) {
    loop {
        match client.recv_within(ANSWER_WAIT) {
            Some(DaemonMessage::Layout(push))
                if push.request.is_none()
                    && matches!(&push.layout.tabs[0].root,
                        LayoutNode::Split { ratio: r, .. } if r.get() == ratio) =>
            {
                return
            }
            Some(_) => {}
            None => panic!("the push with ratio {ratio} never arrived"),
        }
    }
}

fn panel_source(rig: &PanelRig) -> String {
    rig.get("p").unwrap().1
}

/// A held panel read and a held layout read at once: terminal output flows, releasing the
/// layout read completes the layout work while the panel read is still held, and releasing the
/// panel read then completes the panel work.
#[test]
fn a_held_panel_read_and_a_held_layout_read_each_finish_on_their_own() {
    let (rig, store, term, client) = rig();
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);

    let panel_before = reads_of(&store, CONTENT);
    let layout_before = reads_of(&store, LAYOUT_FILE);
    let served = rig.store.read_count(&rig.space, CONTENT);
    let panel_stall = store.stall(&rig.space, CONTENT);
    let layout_stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, CONTENT, b"outside".to_vec());
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, OUTSIDE.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || reads_of(&store, CONTENT) > panel_before
            && reads_of(&store, LAYOUT_FILE) > layout_before),
        "both reads were never held at once"
    );

    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a panel read and a layout read were both held",
    );
    // The panel read is held: the store under the stall has not served it.
    assert_eq!(rig.store.read_count(&rig.space, CONTENT), served);

    layout_stall.release();
    expect_push_with_ratio(&client, 0.3);
    assert_eq!(
        rig.store.read_count(&rig.space, CONTENT),
        served,
        "the layout lane's release finished the panel lane's read"
    );

    panel_stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || panel_source(&rig) == "outside"),
        "the outside panel edit was never applied after its read was released"
    );
}

/// The same with the panel read released first: the layout read is still held and its edit is
/// not applied until its own release.
#[test]
fn releasing_the_panel_read_first_leaves_the_layout_read_held() {
    let (rig, store, term, client) = rig();
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);

    let panel_before = reads_of(&store, CONTENT);
    let layout_before = reads_of(&store, LAYOUT_FILE);
    let panel_stall = store.stall(&rig.space, CONTENT);
    let layout_stall = store.stall(&rig.space, LAYOUT_FILE);
    rig.store
        .write_outside(&rig.space, CONTENT, b"outside".to_vec());
    rig.store
        .write_outside(&rig.space, LAYOUT_FILE, OUTSIDE.as_bytes().to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || reads_of(&store, CONTENT) > panel_before
            && reads_of(&store, LAYOUT_FILE) > layout_before),
        "both reads were never held at once"
    );

    panel_stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || panel_source(&rig) == "outside"),
        "the panel lane never finished while the layout read was held"
    );
    // The layout read is still held: no layout push has arrived.
    let deadline = std::time::Instant::now() + Duration::from_millis(300);
    while let Some(message) =
        client.recv_within(deadline.saturating_duration_since(std::time::Instant::now()))
    {
        assert!(
            !matches!(&message, DaemonMessage::Layout(push) if push.request.is_none()),
            "the held layout read was applied"
        );
    }
    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a layout read was held after the panel lane finished",
    );

    layout_stall.release();
    expect_push_with_ratio(&client, 0.3);
}

/// A held layout watch setup, with the space's panel watch already in place: terminal output
/// flows, and the panel lane still creates, reads and applies a panel while the setup is held.
/// No panel read is held. A panel watch queued behind a slow setup would wait for it on the
/// watcher's lock (SPEC.md, `FileStore` port); this test doesn't queue one.
#[test]
fn a_held_watch_setup_does_not_hold_the_panel_lane() {
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        layout_timing: PROMPT,
        ..PanelServerConfig::default()
    });
    let term = rig.spawn_terminal();
    assert!(
        wait_until(ANSWER_WAIT, || rig.panels.list(&rig.space).is_ok()
            && rig.store.watch_count(&rig.space) >= 1),
        "the space's panels were never read"
    );
    let mut marker = rig.client();
    let attachment = attach(&mut marker, &term);
    let mut client = rig.client();

    let watch_stall = store.stall_watch(&rig.space);
    watch_panels(&mut client, &rig.space, 1);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the stalled watch setup never started"
    );
    let watches = rig.store.watch_count(&rig.space);

    // With the layout watch held, the panel lane still creates, reads and applies a panel.
    rig.create(panel_support::named("p", markdown("base")))
        .unwrap();
    rig.wait_state("p", PanelState::Validated);
    settled_read_count(&rig.store, &rig.space, CONTENT, 1);
    rig.store
        .write_outside(&rig.space, CONTENT, b"outside".to_vec());
    assert!(
        wait_until(ANSWER_WAIT, || panel_source(&rig) == "outside"),
        "the panel lane was held by a stalled layout watch setup"
    );
    assert_eq!(
        rig.store.watch_count(&rig.space),
        watches,
        "the held watch setup finished early"
    );
    assert_output_flows(
        &rig,
        &mut marker,
        attachment,
        &term,
        "a watch setup was held and a panel edit applied",
    );

    watch_stall.release();
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.space) > watches),
        "the layout was never watched after the release"
    );
}

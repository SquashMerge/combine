#![cfg(feature = "test-support")]
//! Only explicit `spawn_terminal`, space Create and Start shell gestures can launch a terminal.
//! Management's pinned lifecycle is exercised in `space_management`; all restore, watch,
//! file-update and restart paths still launch nothing.

mod daemon_support;
mod layout_support;
mod spawn_support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, DaemonMessage, RequestId, SpaceManagement, SpaceManagementOp as Op,
    SpaceManagementOutcome, SpaceManagementRefusalCode, WatchLayout,
};
use combined::core::LAYOUT_FILE;
use combined::ports::FileStore;
use combined::testing::{MemoryFileStore, ANSWER_WAIT};
use daemon_support::{server_on, DaemonPaths, WireClient};
use layout_support::{bytes_of, layout, split, tile};
use spawn_support::*;

const QUIET: Duration = Duration::from_millis(300);

/// The next message, skipping the `panels` frames a client that watches a space is sent. Use it
/// only on a client that has sent `watch_layout`.
fn recv_skipping_panels(client: &WireClient) -> DaemonMessage {
    loop {
        match client.recv() {
            DaemonMessage::Panels(_) => {}
            other => return other,
        }
    }
}

/// [`WireClient::recv_within`], skipping `panels` frames. `None` when nothing else arrives
/// within `wait`.
fn recv_within_skipping_panels(
    client: &WireClient,
    wait: std::time::Duration,
) -> Option<DaemonMessage> {
    let deadline = std::time::Instant::now() + wait;
    loop {
        let left = deadline.saturating_duration_since(std::time::Instant::now());
        match client.recv_within(left)? {
            DaemonMessage::Panels(_) => {}
            other => return Some(other),
        }
    }
}

/// A rig whose project has valid templates and a layout naming them.
fn rig_with_templates() -> (Rig, Arc<MemoryFileStore>) {
    let (rig, store) = Rig::in_memory();
    for panel in ["agent", "build"] {
        write_panel_memory(
            &store,
            &rig.space,
            panel,
            &terminal_panel_json(&["sh"], None),
        );
    }
    let tiles = split(
        0.5,
        tile("left", &["agent"], Some("agent")),
        tile("right", &["build"], Some("build")),
    );
    store.write_outside(&rig.space, LAYOUT_FILE, bytes_of(&layout(tiles)));
    assert_eq!(spawn_attempts(&rig.control), 1);
    (rig, store)
}

/// The template listing count and the two templates' read counts. Nothing in this file mutates
/// a template's files after the panel store has read them, so the triple must not move.
fn counts(store: &MemoryFileStore, rig: &Rig) -> (u64, u64, u64) {
    (
        store.list_count(&rig.space, "panels"),
        store.read_count(&rig.space, "panels/agent/panel.json"),
        store.read_count(&rig.space, "panels/build/panel.json"),
    )
}

/// The counts once both templates have been read and nothing has changed for a second, twice
/// the panel store's debounce: its own listing and reads (it reads each template to tell it
/// from a view panel) are done by then. Polls every 50 ms and panics after [`ANSWER_WAIT`].
fn settled_counts(store: &MemoryFileStore, rig: &Rig) -> (u64, u64, u64) {
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut last = counts(store, rig);
    let mut since = Instant::now();
    loop {
        std::thread::sleep(Duration::from_millis(50));
        let now = counts(store, rig);
        if now != last {
            last = now;
            since = Instant::now();
        } else if since.elapsed() >= Duration::from_secs(1) && now.1 >= 1 && now.2 >= 1 {
            return now;
        }
        assert!(
            Instant::now() < deadline,
            "the template counts never settled: {now:?}"
        );
    }
}

fn watch_layout(client: &mut WireClient, rig: &Rig, request: u64) {
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(request),
        space: rig.name(),
    }));
    loop {
        if let DaemonMessage::Layout(layout) = client.recv() {
            if layout.request == Some(RequestId(request)) {
                return;
            }
        }
    }
}

#[test]
fn no_spawn_on_connect_watch_list_and_mutate() {
    let (rig, store) = rig_with_templates();
    let before = settled_counts(&store, &rig);
    let mut client = rig.client();
    watch_terminals(&mut client, 1);
    watch_layout(&mut client, &rig, 2);
    client.send(&ClientMessage::MutateLayout(
        combine_protocol::MutateLayout {
            request: RequestId(3),
            space: rig.name(),
            base_layout_revision: 0,
            ops: vec![combine_protocol::LayoutOp::SetActive {
                tile: "left".to_string(),
                panel: "agent".to_string(),
            }],
        },
    ));
    assert!(recv_within_skipping_panels(&client, QUIET).is_some());
    std::thread::sleep(QUIET);

    assert_eq!(spawn_attempts(&rig.control), 1);
    assert_eq!(counts(&store, &rig), before);

    let templates = rig.list(&mut client, 4);
    assert_eq!(templates.templates.len(), 2);
    assert_eq!(store.list_count(&rig.space, "panels"), before.0 + 1);
    assert_eq!(spawn_attempts(&rig.control), 1);
}

#[test]
fn no_spawn_on_layout_or_panel_file_change() {
    let (rig, store) = rig_with_templates();
    let mut client = rig.client();
    watch_layout(&mut client, &rig, 1);

    for panel in ["agent", "build"] {
        write_panel_memory(
            &store,
            &rig.space,
            panel,
            &terminal_panel_json(&["zsh"], None),
        );
    }
    let before = settled_counts(&store, &rig);
    store.write_outside(
        &rig.space,
        LAYOUT_FILE,
        bytes_of(&layout(tile("only", &["agent"], Some("agent")))),
    );
    match recv_skipping_panels(&client) {
        DaemonMessage::Layout(push) => assert_eq!(push.request, None),
        other => panic!("expected the layout push, got {other:?}"),
    }
    std::thread::sleep(QUIET);

    assert_eq!(spawn_attempts(&rig.control), 1);
    assert_eq!(counts(&store, &rig), before);
}

#[test]
fn terminal_tabs_spawn_nothing() {
    let (rig, store) = rig_with_templates();
    let before = settled_counts(&store, &rig);
    let mut client = rig.client();
    watch_terminals(&mut client, 1);

    // The follow-active tab and a pinned terminal tab naming a terminal that doesn't exist.
    let tiles = split(
        0.5,
        tile("left", &["agent", ".active-terminal"], Some("agent")),
        tile("right", &["build", ".terminal/instance/9"], Some("build")),
    );
    store.write_outside(&rig.space, LAYOUT_FILE, bytes_of(&layout(tiles)));
    watch_layout(&mut client, &rig, 2);
    std::thread::sleep(QUIET);

    assert_eq!(spawn_attempts(&rig.control), 1);
    assert_eq!(counts(&store, &rig), before);
}

#[test]
fn no_spawn_on_backend_restart() {
    let (rig, _store) = rig_with_templates();
    let mut client = rig.client();
    watch_terminals(&mut client, 1);

    rig.control.restart_backend();
    std::thread::sleep(QUIET);
    let _ = client.recv_within(QUIET);

    assert_eq!(spawn_attempts(&rig.control), 1);
}

#[test]
fn no_spawn_on_daemon_restart() {
    let (mut rig, store) = rig_with_templates();
    assert!(rig.server.shutdown().is_none());

    let store: Arc<dyn FileStore> = store;
    let _again = server_on(&rig.scratch, "d2", Arc::clone(&rig.backend), store);
    let socket = DaemonPaths::in_scratch(&rig.scratch, "d2").socket;
    let mut client = WireClient::open(&socket).0;
    watch_terminals(&mut client, 1);
    std::thread::sleep(QUIET);

    assert_eq!(spawn_attempts(&rig.control), 1);
}

#[test]
fn exactly_one_spawn_per_spawn_terminal() {
    let (rig, _store) = rig_with_templates();
    let mut client = rig.client();

    for request in 1..=2 {
        rig.spawn(&mut client, request, combine_protocol::SpawnSource::Shell);
        expect_spawned(&client, request);
        assert_eq!(spawn_attempts(&rig.control), 1 + request as usize);
    }
    std::thread::sleep(QUIET);
    assert_eq!(spawn_attempts(&rig.control), 3);
}

#[test]
fn unsupported_space_management_never_falls_back_to_spawn() {
    let (rig, _) = Rig::in_memory();
    let socket = DaemonPaths::in_scratch(&rig.scratch, "d").socket;
    let (mut client, welcome) = WireClient::open(&socket);
    for (index, op) in [
        Op::Inventory {},
        Op::Browse { path: rig.name() },
        Op::PreviewClose {
            space: "test".into(),
        },
        Op::InspectSpace {
            space: "test".into(),
        },
        Op::Create {
            folder: rig.name(),
            name: "test".into(),
        },
        Op::StartShell {
            space: "test".into(),
            offer: 1,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let request = RequestId(index as u64);
        client.send(&ClientMessage::SpaceManagement(SpaceManagement {
            request,
            host_id: welcome.host_id.clone(),
            instance: "fake-core".into(),
            op,
        }));
        assert!(matches!(
            client.recv(),
            DaemonMessage::SpaceManagementResult(receipt) if receipt.request == request &&
                matches!(receipt.result, SpaceManagementOutcome::Refused {
                    code: SpaceManagementRefusalCode::UnsupportedHost, ..
                }),
        ));
    }
    assert_eq!(spawn_attempts(&rig.control), 1);
}

#![cfg(feature = "test-support")]
//! The daemon stops watching a space nothing has used for ten minutes and watches it again at
//! its next use, over the in-memory store. The ten minutes are a clock the test moves; a wait is
//! a poll with a deadline.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use combine_protocol::{
    ClientMessage, LayoutOp, McpCaller, MutateLayout, PanelState, RequestId, TermId, UnwatchLayout,
};
use combined::adapters::fs::file_store::FsFileStore;
use combined::core::{
    LayoutTiming, PanelCreate, PanelTiming, PanelUpdate, LAYOUT_FILE, SCRATCH_TTL_MS, WATCH_GRACE,
};
use combined::model::{
    AgentState, AgentStatus, BusEvent, FollowedPath, PanelBody, Scope, SpaceId, TermGroup,
};
use combined::ports::StoreError;
use combined::rpc::ServeOptions;
use combined::testing::{
    FakeConfig, FakeMonotonic, FixedHostTrust, HeldLoaderEngine, MemoryFileStore, ANSWER_WAIT,
};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, tool_result, wire_options, McpWire};
use panel_support::{
    markdown, named, scratch, watch_panels, PanelServer, PanelServerConfig, Stall, StallingStore,
    START_WALL_MS, TEST_TIMING,
};
use serde_json::{json, Value};

const GRACE: u64 = WATCH_GRACE.0;
/// How long a test looks for what must not come, once what must has: three panel debounces.
const QUIET: Duration = Duration::from_millis(3 * TEST_TIMING.max_wait_ms);
const NOTE: &str = "panels/note/content.md";
const LAYOUT: &str =
    r#"{"version":1,"root":{"type":"tile","id":"main","panels":["note","two"],"active":"note"}}"#;
/// Far longer than a test: what waits for it waits for something else.
const HOUR_MS: u64 = 3_600_000;

struct Rig {
    server: PanelServer,
    store: Arc<MemoryFileStore>,
    stall: Arc<StallingStore>,
    clock: Arc<FakeMonotonic>,
    /// The terminal that comes and goes: the only thing that lists `home`.
    term: TermId,
    home: SpaceId,
    away: PathBuf,
    others: Cell<u32>,
}

fn options() -> ServeOptions {
    ServeOptions {
        housekeeping: Duration::from_millis(10),
        watch_retry: Duration::from_millis(50),
        ..wire_options()
    }
}

fn config() -> PanelServerConfig {
    PanelServerConfig {
        options: options(),
        ..PanelServerConfig::default()
    }
}

fn rig() -> Rig {
    rig_with(config(), FakeConfig::default())
}

/// A daemon whose terminal is in the project folder, which holds the panels `note` and `two` in
/// a layout. The folder is watched, its panels are served and nothing else uses it.
fn rig_with(config: PanelServerConfig, backend: FakeConfig) -> Rig {
    let rig = unwatched_rig(config, backend, |_, _| {});
    let mut client = rig.client();
    let served = wait_until(ANSWER_WAIT, || {
        let (_, panels) = watch_panels(&mut client, &rig.home, 1);
        panels.error.is_none() && panels.panels.len() >= 2
    });
    assert!(served, "the panels were never served");
    wait_watched(&rig, true);
    rig
}

/// The same with nothing waited for. `before` runs before the folder is a space.
fn unwatched_rig(
    config: PanelServerConfig,
    backend: FakeConfig,
    before: impl FnOnce(&StallingStore, &SpaceId),
) -> Rig {
    let store = Arc::new(MemoryFileStore::new());
    let stall = Arc::new(StallingStore::new(Arc::clone(&store)));
    let clock = Arc::new(FakeMonotonic::new(1_000));
    let mut server = PanelServer::start_with_backend(
        PanelServerConfig {
            served: Some(stall.clone()),
            unused_clock: Some(clock.clone()),
            ..config
        },
        backend,
    );
    server.store = Arc::clone(&store);
    let home = server.space.clone();
    for (path, text) in [
        (
            "panels/note/panel.json",
            r#"{"version":1,"renderer":"markdown"}"#,
        ),
        (NOTE, "one"),
        (
            "panels/two/panel.json",
            r#"{"version":1,"renderer":"markdown"}"#,
        ),
        ("panels/two/content.md", "two"),
        (LAYOUT_FILE, LAYOUT),
    ] {
        store.write_quiet(&home, path, text.as_bytes().to_vec());
    }
    before(&stall, &home);
    let away = folder(&server, "away");
    let term = terminal_at_home(&server);
    Rig {
        server,
        store,
        stall,
        clock,
        term,
        home,
        away,
        others: Cell::new(0),
    }
}

/// A terminal in the daemon's project folder, once it is listed there.
fn terminal_at_home(server: &PanelServer) -> TermId {
    let term = server.spawn_terminal();
    server.control.set_group(
        &term,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("shell".to_owned()),
        }),
    );
    server.wait_terminal_in_space(&term, &server.space);
    term
}

/// Another project folder.
fn folder(server: &PanelServer, name: &str) -> PathBuf {
    let dir = server.dir.path().join(name);
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    dir
}

fn wait_watched(rig: &Rig, watched: bool) {
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.is_watched(&rig.home) == watched),
        "the space is {}watched",
        if watched { "not " } else { "still " }
    );
}

impl Rig {
    fn client(&self) -> combined::testing::WireClient {
        combined::testing::WireClient::open(&self.server.socket).0
    }

    fn go(&self, to: &str) {
        self.server.control.set_foreground_cwd(&self.term, Some(to));
        self.server
            .wait_terminal_in_space(&self.term, &SpaceId(to.to_owned()));
    }

    fn leave(&self) {
        self.go(self.away.to_str().unwrap());
    }

    fn come_back(&self) {
        self.go(&self.home.0);
    }

    fn wait_unused(&self, space: &SpaceId) {
        assert!(
            wait_until(ANSWER_WAIT, || self
                .server
                .panels
                .inactive_spaces()
                .unwrap()
                .contains(space)),
            "{} stayed in use",
            space.0
        );
    }

    /// Lets the grace pass, and returns once the daemon has acted on it: a space that fell out
    /// of use just before is unwatched. Whatever was unused before that has had its grace too.
    fn pass_grace(&self) {
        let number = self.others.replace(self.others.get() + 1);
        let dir = self.server.dir.path().join(format!("other-{number}"));
        std::fs::create_dir_all(dir.join(".git")).unwrap();
        let other = SpaceId(dir.to_str().unwrap().to_owned());
        let term = self.server.spawn_terminal_in(&dir);
        self.server.wait_terminal_in_space(&term, &other);
        assert!(wait_until(ANSWER_WAIT, || self.store.is_watched(&other)));
        self.server.control.lose(&term);
        self.wait_unused(&other);
        self.clock.advance(GRACE);
        assert!(
            wait_until(ANSWER_WAIT, || !self.store.is_watched(&other)),
            "the grace never ended"
        );
        // One more pass, whose reads of the clock are all after the advance.
        self.server.panels.inactive_spaces().unwrap();
    }

    /// The terminal leaves and the space is unwatched.
    fn rest(&self) {
        self.leave();
        self.wait_unused(&self.home);
        self.clock.advance(GRACE);
        wait_watched(self, false);
    }

    fn edit(&self, path: &str, text: &str) {
        self.store
            .write_outside(&self.home, path, text.as_bytes().to_vec());
    }

    fn source(&self, panel: &str) -> String {
        self.server.panels.get(&self.home, panel).unwrap().1
    }

    fn wait_source(&self, panel: &str, text: &str) {
        assert!(
            wait_until(ANSWER_WAIT, || self.source(panel) == text),
            "{panel} holds {:?}",
            self.source(panel)
        );
    }

    /// The space's panel and layout events, as topics.
    fn events(&self) -> Vec<BusEvent> {
        self.server
            .events(&self.home, None)
            .events
            .into_iter()
            .filter(|event| event.topic.starts_with("panel.") || event.topic == "layout.changed")
            .collect()
    }

    /// The panel and layout events after the first `seen`, as text.
    fn events_since(&self, seen: usize) -> Vec<String> {
        self.events()
            .split_off(seen)
            .into_iter()
            .map(|event| {
                let payload: Value = serde_json::from_str(&event.payload).unwrap();
                let mut text = event.topic;
                for field in ["panel", "state"] {
                    if let Some(value) = payload[field].as_str() {
                        text = format!("{text} {value}");
                    }
                }
                text
            })
            .collect()
    }

    /// Waits until the space is watched and each of `expected` has come since the first `seen`
    /// events, then a quiet window for any more, and returns what came.
    fn events_after(&self, seen: usize, expected: &[&str]) -> Vec<String> {
        wait_watched(self, true);
        let came = wait_until(ANSWER_WAIT, || {
            let events = self.events_since(seen);
            expected
                .iter()
                .all(|want| events.iter().any(|event| event == want))
        });
        let events = self.events_since(seen);
        assert!(came, "only {events:?} of {expected:?}");
        std::thread::sleep(QUIET);
        self.events_since(seen)
    }

    fn layout_file(&self) -> Value {
        serde_json::from_slice(&self.store.bytes(&self.home, LAYOUT_FILE).unwrap()).unwrap()
    }

    fn layout_revision(&self) -> u64 {
        let mut client = self.client();
        let (layout, _) = watch_panels(&mut client, &self.home, 1);
        layout.layout.layout_revision
    }
}

// ---- when a space rests

#[test]
fn a_resting_space_follows_no_file_and_shows_it_as_it_is_when_used_again() {
    let rig = rig();
    let plan = Path::new(&rig.home.0).join("plan.md");
    std::fs::write(&plan, "one").unwrap();
    let file = FollowedPath::parse("plan.md").unwrap();
    rig.server
        .panels
        .create(
            &rig.home,
            PanelCreate {
                body: PanelBody::File(file),
                ..named("plan", markdown(""))
            },
        )
        .unwrap();
    rig.wait_source("plan", "one");
    rig.rest();
    std::fs::write(&plan, "while it rests").unwrap();
    // Longer than two checks of the followed files.
    std::thread::sleep(Duration::from_millis(1_300));
    assert_eq!(rig.source("plan"), "one");
    rig.come_back();
    rig.wait_source("plan", "while it rests");
    std::fs::write(&plan, "used again").unwrap();
    rig.wait_source("plan", "used again");
}

#[test]
fn a_resting_space_does_not_try_an_unreadable_file_again() {
    let rig = rig();
    let plan = Path::new(&rig.home.0).join("plan.md");
    let elsewhere = rig.away.join("plan.md");
    std::fs::write(&elsewhere, "outside").unwrap();
    std::os::unix::fs::symlink(&elsewhere, &plan).unwrap();
    rig.server
        .panels
        .create(
            &rig.home,
            PanelCreate {
                body: PanelBody::File(FollowedPath::parse("plan.md").unwrap()),
                ..named("plan", markdown(""))
            },
        )
        .unwrap();
    let state = || rig.server.panels.get(&rig.home, "plan").unwrap().0.state;
    assert!(wait_until(ANSWER_WAIT, || state() == PanelState::Failed));
    rig.rest();
    // A read asked for just before the rest may still be out.
    std::thread::sleep(QUIET);
    std::fs::remove_file(&plan).unwrap();
    std::fs::write(&plan, "in the project").unwrap();
    std::thread::sleep(Duration::from_millis(10 * TEST_TIMING.retry_ms));
    assert_eq!(state(), PanelState::Failed);
    rig.come_back();
    rig.wait_source("plan", "in the project");
}

#[test]
fn a_space_left_behind_is_unwatched_once_after_ten_minutes() {
    let rig = rig();
    rig.leave();
    rig.wait_unused(&rig.home);
    rig.clock.advance(GRACE - 1);
    for _ in 0..3 {
        std::thread::sleep(Duration::from_millis(20));
        rig.server.panels.inactive_spaces().unwrap();
    }
    assert_eq!(rig.store.unwatch_count(&rig.home), 0, "it rested too soon");
    rig.clock.advance(1);
    wait_watched(&rig, false);
    rig.pass_grace();
    assert_eq!(rig.store.unwatch_count(&rig.home), 1);
}

#[test]
fn a_cd_away_and_back_changes_nothing() {
    let rig = rig();
    let watches = rig.store.watch_count(&rig.home);
    for _ in 0..3 {
        rig.leave();
        rig.wait_unused(&rig.home);
        rig.clock.advance(GRACE - 1);
        rig.come_back();
    }
    rig.pass_grace();
    assert_eq!(rig.store.unwatch_count(&rig.home), 0);
    assert_eq!(rig.store.watch_count(&rig.home), watches);
}

#[test]
fn a_listed_or_shown_space_is_never_unwatched() {
    let rig = rig();
    rig.pass_grace();
    assert!(rig.store.is_watched(&rig.home), "a terminal is listed");

    let mut client = rig.client();
    watch_panels(&mut client, &rig.home, 1);
    rig.leave();
    rig.pass_grace();
    assert!(rig.store.is_watched(&rig.home), "a client shows it");
    assert_eq!(rig.store.unwatch_count(&rig.home), 0);

    client.send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    rig.wait_unused(&rig.home);
    rig.pass_grace();
    wait_watched(&rig, false);
}

#[test]
fn an_open_channel_keeps_its_space_and_its_callers_folder() {
    // The channel's own space, and the folder a stamped call of it would act in, which the
    // scheduler counts as unused.
    for own in [true, false] {
        let rig = rig();
        let elsewhere = rig.server.spawn_terminal_in(&rig.away);
        rig.server
            .wait_terminal_in_space(&elsewhere, &SpaceId(rig.away.to_str().unwrap().to_owned()));
        let caller = if own {
            cwd_caller(&rig.server)
        } else {
            McpCaller {
                agent_program: Some("opencode".to_owned()),
                ..terminal_caller(&rig.server, &elsewhere)
            }
        };
        let wire = McpWire::open(&rig.server, caller, Era::Legacy);
        assert_eq!(wire.space == rig.home.0, own);
        rig.leave();
        if !own {
            rig.wait_unused(&rig.home);
        }
        rig.pass_grace();
        assert_eq!(rig.store.unwatch_count(&rig.home), 0, "own: {own}");

        drop(wire);
        rig.wait_unused(&rig.home);
        // The channel's end is one pass of its own.
        assert!(wait_until(ANSWER_WAIT, || rig
            .server
            .server
            .stats()
            .mcp_channels()
            == 0));
        rig.pass_grace();
        wait_watched(&rig, false);
    }
}

/// A terminal's subscription stays with the space it was made in when the terminal, and the
/// channel with it, goes elsewhere.
#[test]
fn a_subscription_keeps_the_space_it_was_made_in() {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    let rig = rig_with(config(), backend);
    rig.server.control.set_agent(
        &rig.term,
        Some(AgentStatus {
            app: Some("claude-code".to_owned()),
            ..AgentStatus::new(AgentState::Working)
        }),
    );
    rig.server.wait_events(&rig.home, |events| {
        events.iter().any(|event| event.topic == "agent.status")
    });
    let caller = McpCaller {
        cwd: None,
        ..terminal_caller(&rig.server, &rig.term)
    };
    let mut wire = McpWire::open(&rig.server, caller, Era::Legacy);
    assert_eq!(wire.space, rig.home.0);
    let answered = wire.tool("subscribe_events", json!({"topics": ["agent/*"]}));
    assert!(!answered.is_error, "{answered:?}");
    rig.leave();
    rig.pass_grace();
    assert_eq!(rig.server.delivery().subscriptions.len(), 1);
    assert_eq!(rig.store.unwatch_count(&rig.home), 0);

    let ended = wire.tool("unsubscribe_events", json!({}));
    assert_eq!(ended.body, json!({"ended": true}));
    rig.wait_unused(&rig.home);
    rig.pass_grace();
    wait_watched(&rig, false);
}

/// An event stream stays with the space it was opened in when its channel follows its terminal.
#[test]
fn an_event_stream_keeps_the_space_it_was_opened_in() {
    let rig = rig();
    let caller = McpCaller {
        cwd: None,
        ..terminal_caller(&rig.server, &rig.term)
    };
    let mut wire = McpWire::open(&rig.server, caller, Era::Modern);
    assert_eq!(wire.space, rig.home.0);
    wire.send_with_id(
        json!("s"),
        "events/stream",
        json!({"name":"space.agent_events","input":{"topics":["agent/*"]}}),
    );
    wire.read_until(ANSWER_WAIT, |frame| {
        frame["method"] == "notifications/events/active"
    });
    rig.leave();
    rig.pass_grace();
    assert_eq!(rig.store.unwatch_count(&rig.home), 0);
    drop(wire);
    rig.wait_unused(&rig.home);
    rig.pass_grace();
    wait_watched(&rig, false);
}

/// A space left while its first watch hangs isn't stopped before that watch, which would leave it
/// watched for good.
#[test]
fn a_space_whose_first_watch_hangs_rests_after_it() {
    let hold = Cell::new(None);
    let rig = unwatched_rig(config(), FakeConfig::default(), |stall, home| {
        hold.set(Some(stall.stall_watch(home)));
    });
    // Declared after the rig, so a failure lets the watch go before the server is stopped.
    let hold = hold.take().unwrap();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    rig.leave();
    // No panel call is answered while the first watch hangs, so the passes are given time.
    for _ in 0..3 {
        std::thread::sleep(QUIET);
        rig.clock.advance(GRACE);
    }
    assert_eq!(rig.store.unwatch_count(&rig.home), 0);
    hold.release();
    wait_watched(&rig, true);
    rig.wait_unused(&rig.home);
    assert!(wait_until(ANSWER_WAIT, || {
        rig.clock.advance(GRACE);
        !rig.store.is_watched(&rig.home)
    }));
    std::thread::sleep(QUIET);
    assert!(!rig.store.is_watched(&rig.home), "a late watch stayed");
}

/// The first listing of a space's panels waits for its first watch, so it needs no second read.
#[test]
fn the_first_listing_waits_for_the_first_watch() {
    let rig = rig();
    let dir = folder(&rig.server, "late");
    let late = SpaceId(dir.to_str().unwrap().to_owned());
    let hold = rig.stall.stall_watch(&late);
    rig.server.spawn_terminal_in(&dir);
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    std::thread::sleep(QUIET);
    assert_eq!(
        rig.store.list_count(&late, "panels"),
        0,
        "the panels were listed before the watch was in place"
    );
    hold.release();
    assert!(wait_until(ANSWER_WAIT, || {
        rig.store.list_count(&late, "panels") > 0
    }));
    std::thread::sleep(QUIET);
    assert_eq!(rig.store.list_count(&late, "panels"), 1);
}

/// A folder that is watched though its panels were never asked for, just as its stop is held: a
/// channel opened there while the panel lane was held, and its terminal was gone before the lane
/// was free.
fn stopping_without_panels(rig: &Rig) -> (SpaceId, Stall) {
    let dir = folder(&rig.server, "late");
    let late = SpaceId(dir.to_str().unwrap().to_owned());
    let blocker = folder(&rig.server, "blocker");
    let lane = rig
        .stall
        .stall_list(&SpaceId(blocker.to_str().unwrap().to_owned()), "panels");
    rig.server.spawn_terminal_in(&blocker);
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    let term = rig.server.spawn_terminal_in(&dir);
    rig.server.wait_terminal_in_space(&term, &late);
    let caller = McpCaller {
        cwd: Some(late.0.clone()),
        ..cwd_caller(&rig.server)
    };
    let wire = McpWire::open(&rig.server, caller, Era::Legacy);
    assert_eq!(wire.space, late.0);
    assert!(wait_until(ANSWER_WAIT, || rig.store.is_watched(&late)));
    // A window looked at it too, so its layout is held and asks for no watch of its own later.
    let mut client = rig.client();
    client.send(&ClientMessage::WatchLayout(combine_protocol::WatchLayout {
        request: RequestId(1),
        space: late.0.clone(),
    }));
    assert!(wait_until(ANSWER_WAIT, || rig
        .store
        .read_count(&late, LAYOUT_FILE)
        > 0));
    drop(client);
    rig.server.control.lose(&term);
    std::thread::sleep(QUIET);
    lane.release();
    rig.server.panels.inactive_spaces().unwrap();
    assert_eq!(rig.store.list_count(&late, "panels"), 0);
    let stop = rig.stall.stall_unwatch(&late);
    drop(wire);
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .server
        .stats()
        .mcp_channels()
        == 0));
    // The channel's end is one pass of its own.
    assert!(wait_until(ANSWER_WAIT, || {
        rig.clock.advance(GRACE);
        rig.stall.entered()
    }));
    (late, stop)
}

/// The panels' first watch waits for a stop under way, so the space is still first watched after
/// it, and its settings and lock are read again then.
#[test]
fn a_first_use_of_the_panels_during_a_stop_misses_no_settings_edit() {
    for file in ["settings.json", "plugins.lock.json"] {
        let rig = rig();
        let (late, stop) = stopping_without_panels(&rig);
        let term = rig.server.spawn_terminal_in(Path::new(&late.0));
        rig.server.wait_terminal_in_space(&term, &late);
        // Time for a watch that doesn't wait for the stop.
        std::thread::sleep(QUIET);
        let watch = rig.stall.stall_watch(&late);
        stop.release();
        assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
        std::thread::sleep(QUIET);
        let reads = rig.store.read_count(&late, file);
        rig.store.write_outside(&late, file, b"{}".to_vec());
        watch.release();
        assert!(
            wait_until(ANSWER_WAIT, || rig.store.read_count(&late, file) > reads),
            "the edit of {file} was never read"
        );
    }
}

/// A panel made by the API in a space nothing uses, while its stop is under way, leaves the space
/// watched, as the daemon thinks it is.
#[test]
fn a_panel_made_during_a_stop_leaves_its_space_watched() {
    let rig = rig();
    let (late, stop) = stopping_without_panels(&rig);
    std::thread::scope(|scope| {
        let made = scope.spawn(|| {
            rig.server
                .panels
                .create(&late, named("made", markdown("one")))
        });
        std::thread::sleep(QUIET);
        stop.release();
        made.join().unwrap().unwrap();
    });
    assert!(wait_until(ANSWER_WAIT, || rig.store.unwatch_count(&late) == 1));
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.is_watched(&late)),
        "the stop came after the watch"
    );
    rig.store
        .write_outside(&late, "panels/made/content.md", b"two".to_vec());
    assert!(wait_until(ANSWER_WAIT, || rig
        .server
        .panels
        .get(&late, "made")
        .unwrap()
        .1
        == "two"));
}

#[test]
fn a_refused_watch_of_an_unused_space_stops_retrying() {
    let refusal = StoreError::Unavailable("too many watched paths".to_owned());
    let rig = unwatched_rig(config(), FakeConfig::default(), |_, _| {});
    rig.store.fail_watch(&rig.home, Some(refusal));
    // A client's watch asks for one that is refused, whatever came of the first.
    let mut client = rig.client();
    client.send(&ClientMessage::WatchLayout(combine_protocol::WatchLayout {
        request: RequestId(1),
        space: rig.home.0.clone(),
    }));
    let tried = rig.store.watch_count(&rig.home);
    assert!(
        wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.home) > tried + 2),
        "the refused watch was never retried"
    );
    drop(client);
    rig.leave();
    rig.wait_unused(&rig.home);
    rig.clock.advance(GRACE);
    assert!(wait_until(ANSWER_WAIT, || rig
        .store
        .unwatch_count(&rig.home)
        == 1));
    let tried = rig.store.watch_count(&rig.home);
    std::thread::sleep(options().watch_retry * 6);
    assert_eq!(rig.store.watch_count(&rig.home), tried);
}

// ---- coming back

#[test]
fn an_unchanged_return_is_silent() {
    let rig = rig();
    let panel = rig.server.panels.status(&rig.home, "note").unwrap();
    let layout = rig.layout_revision();
    let seen = rig.events().len();
    rig.rest();
    let reads = || {
        [NOTE, "panels/two/content.md", LAYOUT_FILE]
            .map(|file| rig.store.read_count(&rig.home, file))
    };
    let before = reads();
    rig.come_back();
    // Read on the return and again once it is watched.
    assert!(wait_until(ANSWER_WAIT, || reads()
        .iter()
        .zip(before)
        .all(|(now, before)| *now >= before + 2)));
    assert_eq!(rig.events_after(seen, &[]), Vec::<String>::new());
    assert_eq!(
        rig.server.panels.status(&rig.home, "note").unwrap(),
        panel,
        "the panel changed"
    );
    assert_eq!(rig.layout_revision(), layout);
}

#[test]
fn a_return_reports_each_change_once() {
    let rig = rig();
    let layout = rig.layout_revision();
    let seen = rig.events().len();
    rig.rest();
    rig.edit(NOTE, "two edits, the first");
    rig.edit(NOTE, "two edits, the second");
    rig.edit(
        "panels/new/panel.json",
        r#"{"version":1,"renderer":"markdown"}"#,
    );
    rig.edit("panels/new/content.md", "new");
    rig.store.remove_outside(&rig.home, "panels/two/panel.json");
    rig.store.remove_outside(&rig.home, "panels/two/content.md");
    rig.edit(
        LAYOUT_FILE,
        &LAYOUT.replace(r#""version":1"#, r#""version":1,"x-note":1"#),
    );
    assert_eq!(rig.events().len(), seen, "reported while it rested");
    assert_eq!(rig.source("note"), "one");

    rig.come_back();
    rig.wait_source("note", "two edits, the second");
    let expected = [
        "layout.changed",
        "panel.created new",
        "panel.removed two",
        "panel.state new validated",
        "panel.state new validating",
        "panel.state note validated",
        "panel.state note validating",
    ];
    let mut events = rig.events_after(seen, &expected);
    events.sort();
    // The removed panel can change the layout a second time.
    events.dedup_by(|a, b| a == b && a == "layout.changed");
    assert_eq!(events, expected);
    assert!(rig.layout_revision() > layout);
    assert_eq!(rig.layout_file()["x-note"], 1, "the edit was overwritten");
}

#[test]
fn an_edited_layout_is_one_new_revision() {
    let rig = rig();
    let layout = rig.layout_revision();
    let seen = rig.events().len();
    rig.rest();
    let edited = LAYOUT.replace(r#""active":"note""#, r#""active":"two""#);
    rig.edit(LAYOUT_FILE, &edited);
    rig.come_back();
    assert_eq!(
        rig.events_after(seen, &["layout.changed"]),
        ["layout.changed"]
    );
    assert_eq!(rig.layout_revision(), layout + 1);
}

/// A tool call waits for the return's reads, so it never gets the listing from before the rest:
/// a call in the channel's own space, and a stamped one in its caller's folder.
#[test]
fn the_first_call_after_a_rest_sees_the_disk() {
    for own in [true, false] {
        let rig = rig();
        let elsewhere = rig.server.spawn_terminal_in(&rig.away);
        rig.rest();
        rig.store.write_quiet(
            &rig.home,
            "panels/new/panel.json",
            br#"{"version":1,"renderer":"markdown"}"#.to_vec(),
        );
        rig.store
            .write_quiet(&rig.home, "panels/new/content.md", b"new".to_vec());
        // Nothing but the return's own reads can find the panel.
        rig.stall.mute_changes();
        let hold = rig.stall.stall_list(&rig.home, "panels");
        rig.come_back();
        assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
        let caller = if own {
            cwd_caller(&rig.server)
        } else {
            McpCaller {
                agent_program: Some("opencode".to_owned()),
                ..terminal_caller(&rig.server, &elsewhere)
            }
        };
        let mut wire = McpWire::open(&rig.server, caller, Era::Legacy);
        assert_eq!(wire.space == rig.home.0, own);
        let meta = if own {
            json!({})
        } else {
            json!({"ai.opencode/sessionID": "ses_1"})
        };
        wire.send(
            &json!({"jsonrpc":"2.0","id":"l","method":"tools/call","params":{
            "name":"list_panels","arguments":{},"_meta":meta}}),
        );
        assert_eq!(wire.recv_within(Duration::from_millis(100)), None);
        hold.release();
        let listed = tool_result(&wire.recv());
        assert!(!listed.is_error, "{listed:?}");
        let ids: Vec<&str> = listed.body["panels"]
            .as_array()
            .unwrap()
            .iter()
            .map(|panel| panel["id"].as_str().or(panel["panel"].as_str()).unwrap())
            .collect();
        assert!(ids.contains(&"new"), "own: {own}: {}", listed.body);
    }
}

/// Nothing reports an edit made before the watch is in place: the reads after it find it.
#[test]
fn an_edit_between_the_reads_and_the_watch_is_seen() {
    let rig = rig();
    let layout = rig.layout_revision();
    let seen = rig.events().len();
    rig.rest();
    let files = [NOTE, LAYOUT_FILE, "settings.json", "plugins.lock.json"];
    let reads = || files.map(|file| rig.store.read_count(&rig.home, file));
    let before = reads();
    let hold = rig.stall.stall_watch(&rig.home);
    rig.come_back();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    let read_again = |before: [u64; 4]| {
        wait_until(ANSWER_WAIT, || {
            reads()
                .iter()
                .zip(before)
                .all(|(now, before)| *now > before)
        })
    };
    assert!(
        read_again(before),
        "not every file was read while the watch was being set up"
    );
    std::thread::sleep(QUIET);
    let before = reads();
    rig.edit(NOTE, "late");
    rig.edit(
        LAYOUT_FILE,
        &LAYOUT.replace(r#""active":"note""#, r#""active":"two""#),
    );
    rig.edit("settings.json", "{}");
    rig.edit("plugins.lock.json", r#"{"version":1,"plugins":{}}"#);
    std::thread::sleep(QUIET);
    assert_eq!(reads(), before, "an edit was reported before the watch");
    assert_eq!(rig.source("note"), "one");
    hold.release();
    rig.wait_source("note", "late");
    assert!(
        read_again(before),
        "{:?} of {files:?}, before {before:?}",
        reads()
    );
    rig.events_after(seen, &["layout.changed"]);
    assert_eq!(rig.layout_revision(), layout + 1);
}

/// The real store: a panel made during the rest, and gone again between the return's read and its
/// watch, leaves the disk as it was at the last check before the rest. It must not stay served.
#[test]
fn a_panel_gone_before_the_return_is_watched_is_not_served() {
    for (before, gone) in [
        (None, ""),
        (Some(""), "panels"),
        (Some("panels"), "panels/new"),
    ] {
        let stall = Arc::new(StallingStore::new(Arc::new(FsFileStore::without_events())));
        let clock = Arc::new(FakeMonotonic::new(1_000));
        let server = PanelServer::start_with_backend(
            PanelServerConfig {
                served: Some(stall.clone()),
                unused_clock: Some(clock.clone()),
                ..config()
            },
            FakeConfig::default(),
        );
        let home = server.space.clone();
        let workspace = Path::new(&home.0).join(".workspace");
        assert!(!workspace.exists());
        if let Some(before) = before {
            std::fs::create_dir_all(workspace.join(before)).unwrap();
        }
        let away = folder(&server, "away");
        let term = terminal_at_home(&server);
        let served = || match server.panels.list(&home) {
            Ok(list) => list.panels.iter().any(|panel| panel.id == "new"),
            Err(_) => false,
        };
        assert!(wait_until(ANSWER_WAIT, || server
            .panels
            .list(&home)
            .is_ok()));
        // Two checks of the files, so the last has the disk as it is before the rest.
        std::thread::sleep(Duration::from_millis(2_500));

        let stop = stall.stall_unwatch(&home);
        let away = SpaceId(away.to_str().unwrap().to_owned());
        server.control.set_foreground_cwd(&term, Some(&away.0));
        server.wait_terminal_in_space(&term, &away);
        assert!(wait_until(ANSWER_WAIT, || server
            .panels
            .inactive_spaces()
            .unwrap()
            .contains(&home)));
        clock.advance(GRACE);
        assert!(wait_until(ANSWER_WAIT, || stall.entered()));
        stop.release();
        let panel = workspace.join("panels/new");
        std::fs::create_dir_all(&panel).unwrap();
        std::fs::write(
            panel.join("panel.json"),
            r#"{"version":1,"renderer":"markdown"}"#,
        )
        .unwrap();
        std::fs::write(panel.join("content.md"), "new").unwrap();

        let watch = stall.stall_watch(&home);
        server.control.set_foreground_cwd(&term, Some(&home.0));
        assert!(wait_until(ANSWER_WAIT, || stall.entered() && served()));
        std::fs::remove_dir_all(workspace.join(gone)).unwrap();
        watch.release();
        assert!(
            wait_until(ANSWER_WAIT, || !served()),
            "the panel stayed served, with {gone:?} gone"
        );
    }
}

/// The layout too is read when the space is used, not only once it is watched.
#[test]
fn a_return_reads_the_layout_before_its_watch() {
    let rig = rig();
    let layout = rig.layout_revision();
    let seen = rig.events().len();
    rig.rest();
    rig.edit(
        LAYOUT_FILE,
        &LAYOUT.replace(r#""active":"note""#, r#""active":"two""#),
    );
    let hold = rig.stall.stall_watch(&rig.home);
    rig.come_back();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    assert!(
        wait_until(ANSWER_WAIT, || rig.events().len() > seen),
        "the layout waited for the watch"
    );
    hold.release();
    assert_eq!(
        rig.events_after(seen, &["layout.changed"]),
        ["layout.changed"]
    );
    assert_eq!(rig.layout_revision(), layout + 1);
}

/// The stop and the start run in the order asked, so a use while the stop runs ends watched.
#[test]
fn a_use_during_an_unwatch_ends_watched() {
    let rig = rig();
    let hold = rig.stall.stall_unwatch(&rig.home);
    rig.leave();
    rig.wait_unused(&rig.home);
    rig.clock.advance(GRACE);
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    let watches = rig.store.watch_count(&rig.home);
    rig.come_back();
    std::thread::sleep(Duration::from_millis(30));
    assert_eq!(rig.store.watch_count(&rig.home), watches, "they overlapped");
    hold.release();
    assert!(wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.home)
        == watches + 1));
    assert_eq!(rig.store.unwatch_count(&rig.home), 1);
    assert!(rig.store.is_watched(&rig.home));
    rig.edit(NOTE, "seen");
    rig.wait_source("note", "seen");
}

#[test]
fn a_refused_return_is_read_at_once_and_retried() {
    let rig = rig();
    rig.rest();
    rig.edit(NOTE, "while it rested");
    rig.store.fail_watch(
        &rig.home,
        Some(StoreError::Unavailable("too many watched paths".to_owned())),
    );
    let tried = rig.store.watch_count(&rig.home);
    rig.come_back();
    rig.wait_source("note", "while it rested");
    assert!(wait_until(ANSWER_WAIT, || rig.store.watch_count(&rig.home)
        >= tried + 3));
    rig.edit(NOTE, "while it was refused");
    rig.store.fail_watch(&rig.home, None);
    wait_watched(&rig, true);
    rig.wait_source("note", "while it was refused");
}

// ---- what is under way when a space rests

#[test]
fn held_layout_changes_survive_a_rest() {
    let rig = rig_with(
        PanelServerConfig {
            layout_timing: LayoutTiming {
                debounce_ms: HOUR_MS,
                max_wait_ms: HOUR_MS,
                retry_ms: HOUR_MS,
            },
            ..config()
        },
        FakeConfig::default(),
    );
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.home, 1);
    rig.store.fail_writes(
        &rig.home,
        Some(StoreError::Unavailable("disk full".to_owned())),
    );
    client.send(&ClientMessage::MutateLayout(MutateLayout {
        request: RequestId(2),
        space: rig.home.0.clone(),
        base_layout_revision: layout.layout.layout_revision,
        ops: vec![LayoutOp::SetActive {
            tile: "main".to_owned(),
            panel: "two".to_owned(),
        }],
    }));
    rig.server.wait_events(&rig.home, |events| {
        events.iter().any(|event| event.topic == "layout.changed")
    });
    drop(client);
    rig.rest();
    assert_eq!(
        rig.store.bytes(&rig.home, LAYOUT_FILE).unwrap(),
        LAYOUT.as_bytes()
    );
    rig.store.fail_writes(&rig.home, None);
    rig.come_back();
    wait_watched(&rig, true);
    // The change is still held, and the last client to leave has it written.
    let mut client = rig.client();
    let (layout, _) = watch_panels(&mut client, &rig.home, 1);
    assert!(layout.layout.dropped.is_none(), "{layout:?}");
    drop(client);
    let active = || {
        let file = rig.layout_file();
        let root = file["tabs"][0]["root"]["active"].clone();
        root.as_str()
            .or(file["root"]["active"].as_str())
            .map(str::to_owned)
    };
    assert!(
        wait_until(ANSWER_WAIT, || active().as_deref() == Some("two")),
        "{}",
        rig.layout_file()
    );
}

/// A write of a resting space's layout compares with the file, so an edit nobody reported stays.
#[test]
fn a_write_from_a_resting_space_keeps_an_outside_edit() {
    let rig = rig_with(
        PanelServerConfig {
            layout_timing: LayoutTiming {
                debounce_ms: 20,
                max_wait_ms: 100,
                retry_ms: 50,
            },
            ..config()
        },
        FakeConfig::default(),
    );
    rig.server
        .panels
        .create_for_agent(
            &rig.home,
            PanelCreate {
                placement: Some("main".to_owned()),
                ..named("brief", scratch(markdown("x")))
            },
            None,
        )
        .unwrap();
    let placed = || rig.layout_file().to_string().contains("\"brief\"");
    assert!(wait_until(ANSWER_WAIT, placed));
    rig.rest();
    let mut edited = rig.layout_file();
    edited["x-note"] = json!(1);
    rig.edit(LAYOUT_FILE, &edited.to_string());

    rig.server.wall.advance(SCRATCH_TTL_MS + 1);
    assert!(
        wait_until(ANSWER_WAIT, || !placed()),
        "the expired panel stayed in the layout"
    );
    assert_eq!(rig.layout_file()["x-note"], 1, "the edit was overwritten");
    assert!(!rig.store.is_watched(&rig.home));
}

#[test]
fn a_held_panel_save_survives_a_rest() {
    let rig = rig_with(
        PanelServerConfig {
            timing: PanelTiming {
                retry_ms: 20,
                ..TEST_TIMING
            },
            ..config()
        },
        FakeConfig::default(),
    );
    rig.store.fail_writes(
        &rig.home,
        Some(StoreError::Unavailable("disk full".to_owned())),
    );
    rig.server
        .panels
        .update(
            &rig.home,
            "note",
            PanelUpdate {
                content: Some("updated".to_owned()),
                title: None,
            },
        )
        .unwrap();
    rig.rest();
    assert_eq!(rig.store.bytes(&rig.home, NOTE).unwrap(), b"one");
    rig.store.fail_writes(&rig.home, None);
    assert!(wait_until(ANSWER_WAIT, || rig
        .store
        .bytes(&rig.home, NOTE)
        .unwrap()
        == b"updated"));
    assert!(!rig.store.is_watched(&rig.home));
    let view = rig.server.panels.status(&rig.home, "note").unwrap();
    assert_eq!(view.state, PanelState::Validated);
}

// ---- loader runs

/// A rig with the approved plugin panel `build`, which runs on each `agent/build` event, and its
/// first run held.
fn loader_rig() -> (Rig, HeldLoaderEngine) {
    let trust = Arc::new(FixedHostTrust::new());
    let engine = HeldLoaderEngine::new();
    trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                &json!({"version":1,"name":"ci","release":"1.0.0","panels":{"build":{
                    "title":"Build","produces":"combine/log@1","loader":"l.js",
                    "refresh":{"on_event":[{"topic":"agent/build"}]}}}})
                .to_string(),
            ),
            ("l.js", "export default () => []"),
        ],
    );
    let rig = rig_with(
        PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            ..config()
        },
        FakeConfig::default(),
    );
    rig.edit(
        "panels/build/panel.json",
        r#"{"version":1,"title":"Build","plugin":"ci@1/build"}"#,
    );
    let mut approval = None;
    assert!(wait_until(ANSWER_WAIT, || {
        approval = build(&rig).and_then(|panel| panel.trust);
        approval.is_some()
    }));
    trust.approve(
        &approval.unwrap().manifest_hash,
        &rig.home.0,
        "build",
        Default::default(),
    );
    assert!(engine.wait_for_runs(1));
    (rig, engine)
}

fn build(rig: &Rig) -> Option<combined::core::PluginPanelStatus> {
    rig.server
        .panels
        .plugin_panels(&rig.home)
        .unwrap()
        .into_iter()
        .find(|panel| panel.panel == "build")
}

fn has_result(rig: &Rig) -> bool {
    build(rig).is_some_and(|panel| panel.run.is_some_and(|run| run.last_good.is_some()))
}

#[test]
fn a_run_in_flight_lands_while_its_space_rests() {
    let (rig, engine) = loader_rig();
    rig.rest();
    assert!(!has_result(&rig));
    engine.finish(0, Ok(HeldLoaderEngine::returned("[]", START_WALL_MS)));
    assert!(wait_until(ANSWER_WAIT, || has_result(&rig)));
    assert!(!rig.store.is_watched(&rig.home));
}

/// The run an event asked for while the space rested starts only after its settings and lock
/// were read again.
#[test]
fn a_return_reads_the_settings_before_a_waiting_run() {
    let (rig, engine) = loader_rig();
    engine.finish(0, Ok(HeldLoaderEngine::returned("[]", START_WALL_MS)));
    assert!(wait_until(ANSWER_WAIT, || has_result(&rig)));
    rig.rest();
    let runs = engine.runs();
    rig.server
        .panels
        .emit(&rig.home, "agent/build", "{}", None)
        .unwrap()
        .unwrap();
    // The watch would have them read too, so it is held off: these are the return's own.
    let watch = rig.stall.stall_watch(&rig.home);
    let settings = rig.stall.stall(&rig.home, "settings.json");
    rig.come_back();
    assert!(wait_until(ANSWER_WAIT, || rig.stall.entered()));
    std::thread::sleep(Duration::from_millis(100));
    assert_eq!(engine.runs(), runs, "it ran on the settings from before");
    settings.release();
    assert!(engine.wait_for_runs(runs + 1));
    watch.release();
}

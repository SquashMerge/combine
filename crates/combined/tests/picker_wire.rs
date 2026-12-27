#![cfg(feature = "test-support")]
//! `create_and_place` on the client wire: the daemon creates a persistent plugin panel for the
//! user, places it, checks the plugin and its parameters as the evaluation does, and answers with
//! one of three error codes. And the `space_plugins` listing a watch is sent and kept current.
//! Over the running server with in-memory stores.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod picker_support;
mod plugin_support;

use std::time::{Duration, Instant};

use combine_protocol::{
    ApprovePanel, ClientMessage, CreateAndPlace, CreatedBy, DaemonMessage, ErrorCode,
    PanelLifetime, ParamSource, PluginAvailability, RequestId, SettingsState, SpacePlugins,
};
use combined::model::{Origin, Scope, SpaceId};
use combined::ports::{FileStore, StoreError};
use combined::rpc::ServeOptions;
use combined::testing::MemoryFileStore;
use daemon_support::wait_until;
use panel_support::{
    watch_panels, PanelRig, PanelServerConfig, Race, RacingStore, StallingStore, StoreOp,
    ANSWER_WAIT,
};
use picker_support::{Outside, Picker, LOADER, QUIET, SETTINGS, TWO_TILES};
use serde_json::json;
use std::sync::Arc;

use combined::core::LAYOUT_FILE;

/// A picker whose first reads have landed.
fn ready() -> Picker {
    let mut picker = Picker::start();
    picker.watch();
    picker.settled_listing();
    picker
}

#[test]
fn picker_prospective_guard_checks_fill_and_explicit_reads_before_any_create() {
    let mut world = plugin_support::World::selection();
    let before = world.rig.list_ids();
    let approvals = world.trust.recorded().len();
    for (i, plugin) in [
        "choices@1/wrong-fill",
        "reader@1/wrong-read",
        "choices@1/wrong-event",
    ]
    .into_iter()
    .enumerate()
    {
        let request = RequestId(800 + i as u64);
        world
            .client
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: world.space.0.clone(),
                plugin: plugin.to_owned(),
                params: Default::default(),
                title: None,
                tile: Some("main".to_owned()),
            }));
        let error = world
            .next(&world.client, ANSWER_WAIT, |message| match message {
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    Some(error.clone())
                }
                _ => None,
            })
            .expect("a conflicting picker create must be refused");
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.message,
            "the space already has a kind that sets selected_issue with another schema"
        );
        assert_eq!(world.rig.list_ids(), before);
        assert_eq!(world.trust.recorded().len(), approvals);
        assert!(world.placed(0).is_empty());
    }
}

#[test]
fn picker_prospective_guard_waits_for_the_winning_lock_read() {
    let (base, store) = plugin_support::World::stalling();
    let mut world = plugin_support::World::selection_in(base);
    let stall = store.stall(&world.space, "plugins.lock.json");
    world.write("plugins.lock.json", r#"{"version":1,"plugins":{}}"#);
    assert!(wait_until(ANSWER_WAIT, || store.entered()));
    let request = RequestId(810);
    world
        .client
        .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
            request,
            space: world.space.0.clone(),
            plugin: "choices@1/issues".to_owned(),
            params: Default::default(),
            title: None,
            tile: None,
        }));
    let error = world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(request) => Some(error.clone()),
            _ => None,
        })
        .expect("a candidate cannot use the old lock pins while their replacement is pending");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "the space's selection bindings are still loading; try again"
    );
    stall.release();
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let request = world.request();
        world
            .client
            .send(&ClientMessage::CreateAndPlace(CreateAndPlace {
                request,
                space: world.space.0.clone(),
                plugin: "choices@1/issues".to_owned(),
                params: Default::default(),
                title: None,
                tile: None,
            }));
        let answer = world
            .next(&world.client, ANSWER_WAIT, |message| match message {
                DaemonMessage::PanelCreated(created) if created.request == request => {
                    Some(Ok(created.panel.clone()))
                }
                DaemonMessage::Error(error) if error.request == Some(request) => {
                    Some(Err(error.clone()))
                }
                _ => None,
            })
            .expect("the retry must be correlated");
        match answer {
            Ok(panel) => {
                assert!(world.rig.list_ids().contains(&panel));
                break;
            }
            Err(error) => {
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                assert_eq!(
                    error.message,
                    "the space's selection bindings are still loading; try again"
                );
                assert!(
                    Instant::now() < deadline,
                    "the winning lock never admitted a retry"
                );
            }
        }
    }
}

/// A picker whose first reads have landed and found what `setup` wrote.
fn ready_with(setup: impl FnOnce(&Outside)) -> Picker {
    let mut picker = Picker::start_after(PanelServerConfig::default(), setup);
    picker.watch();
    picker.settled_listing();
    picker
}

/// Reads listings until one satisfies `until`.
fn listing_until(picker: &Picker, until: impl Fn(&SpacePlugins) -> bool) -> SpacePlugins {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let listing = picker
            .client
            .space_plugins(left)
            .expect("the listing never matched");
        if until(&listing) {
            return listing;
        }
    }
}

#[test]
fn creates_a_persistent_user_panel_and_places_it_in_the_tile_hint() {
    let mut picker = Picker::start();
    picker.write(LAYOUT_FILE, TWO_TILES);
    picker.watch();
    picker.settled_listing();

    let id = picker
        .create("jira@1/log", json!({}), Some("side"))
        .unwrap();
    assert!(id.starts_with("panel-"), "{id}");
    picker.wait_placed(&id, "side");

    let (_, panels) = watch_panels(&mut picker.client, &picker.space, 2);
    let entry = panels.panels.iter().find(|panel| panel.id == id).unwrap();
    assert_eq!(entry.created_by, Some(CreatedBy::User));
    assert_eq!(entry.lifetime, PanelLifetime::Persistent);
    assert_eq!(picker.rig.list_ids(), [id]);
}

#[test]
fn a_vanished_tile_falls_back_to_the_first_tile() {
    let mut picker = Picker::start();
    picker.write(LAYOUT_FILE, TWO_TILES);
    picker.watch();
    picker.settled_listing();

    let id = picker
        .create("jira@1/log", json!({}), Some("nowhere"))
        .unwrap();
    picker.wait_placed(&id, "main");
}

#[test]
fn refuses_an_unresolved_required_param_naming_it() {
    let mut picker = ready();
    let error = picker.create("jira@1/proj", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "params.project is required and neither the panel, a space setting nor a default gives it"
    );
    assert!(picker.rig.list_ids().is_empty());
}

#[test]
fn refuses_a_value_failing_the_schema() {
    let mut picker = ready();
    let error = picker
        .create("jira@1/proj", json!({"project": "lower"}), None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(
        error.message.starts_with("params.project ") && error.message.ends_with("(from the panel)"),
        "{}",
        error.message
    );
    let error = picker
        .create("jira@1/log", json!({"extra": 1}), None)
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(picker.rig.list_ids().is_empty());
}

#[test]
fn refuses_malformed_requests_on_arrival() {
    let mut picker = ready();
    let error = picker.create("jira/log", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "plugin must be <plugin>@<major>/<panel type>"
    );
    let error = picker
        .create("jira@1/log", json!({"Bad Name": 1}), None)
        .unwrap_err();
    assert_eq!(
        error.message,
        "params has a name that isn't a parameter name"
    );
    let error = picker
        .create("jira@1/log", json!({}), Some(""))
        .unwrap_err();
    assert!(
        error.message.starts_with("the tile ID isn't valid: "),
        "{}",
        error.message
    );
    assert!(picker.rig.list_ids().is_empty());
}

#[test]
fn refuses_a_lockfile_mismatch_and_an_unavailable_plugin() {
    let mut picker = ready_with(|picker| {
        let lock = json!({"version": 1, "plugins": {"jira": {"release": "1.2.0", "hash": "a".repeat(64)}}});
        picker.write("plugins.lock.json", &lock.to_string());
    });
    let mismatch = picker.create("jira@1/log", json!({}), None).unwrap_err();
    assert_eq!(mismatch.code, ErrorCode::InvalidRequest);
    assert!(
        mismatch.message.contains("plugins.lock.json pins jira"),
        "{}",
        mismatch.message
    );

    let error = picker.create("nope@1/log", json!({}), None).unwrap_err();
    assert!(
        error.message.contains("isn't installed"),
        "{}",
        error.message
    );

    picker
        .trust
        .break_plugin(&picker.plugin_hash, "its files changed");
    listing_until(&picker, |listing| {
        listing.plugins[0].availability == PluginAvailability::PluginUnavailable
    });
    let error = picker.create("jira@1/log", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.contains("can't be used"), "{}", error.message);
    assert!(picker.rig.list_ids().is_empty());
}

/// `create_and_place` sent by `client`, which may not watch, and the answer it gets.
fn send_from(
    client: &mut combined::testing::WireClient,
    space: &str,
    request: u64,
) -> combine_protocol::ErrorMessage {
    client.send(&ClientMessage::CreateAndPlace(CreateAndPlace {
        request: RequestId(request),
        space: space.to_owned(),
        plugin: "jira@1/log".to_owned(),
        params: Default::default(),
        title: None,
        tile: None,
    }));
    loop {
        match client.recv() {
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                return error
            }
            DaemonMessage::PanelCreated(created) => panic!("created {created:?}"),
            _ => {}
        }
    }
}

#[test]
fn refuses_a_space_not_watched() {
    let picker = ready();
    let mut other = picker.rig.client();
    let error = send_from(&mut other, &picker.space.0, 7);
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the connection isn't watching that space");

    let mut watching = picker.rig.client();
    let error = send_from(&mut watching, "/no/such/space", 8);
    assert_eq!(error.code, ErrorCode::UnknownSpace);
    assert_eq!(error.message, "the host lists no such space");
    assert!(picker.rig.list_ids().is_empty());
}

#[test]
fn answers_panel_limit_for_the_101st() {
    let mut picker = ready();
    for _ in 0..100 {
        picker.create("jira@1/log", json!({}), None).unwrap();
    }
    let error = picker.create("jira@1/log", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::PanelLimit);
    assert_eq!(
        error.message,
        "the space already has 100 panels; the limit is 100"
    );
    assert_eq!(picker.rig.list_ids().len(), 100);
}

#[test]
fn resolves_from_settings_then_defaults_as_the_evaluation_does() {
    let mut picker = ready_with(|picker| {
        picker.write(
            SETTINGS,
            &picker_support::settings_text(json!({"jira.project": "SET"})),
        );
    });
    let from_setting = picker.create("jira@1/proj", json!({}), None).unwrap();
    let from_default = picker.create("jira@1/limited", json!({}), None).unwrap();
    let from_panel = picker
        .create("jira@1/proj", json!({"project": "OWN"}), None)
        .unwrap();

    let source = |manifest: &combine_protocol::ExecutionManifest| {
        let param = &manifest.params[0];
        (param.from, param.value.clone())
    };
    assert_eq!(
        source(&picker.wait_manifest(&from_setting)),
        (ParamSource::Setting, json!("SET"))
    );
    assert_eq!(
        source(&picker.wait_manifest(&from_default)),
        (ParamSource::Default, json!(5))
    );
    assert_eq!(
        source(&picker.wait_manifest(&from_panel)),
        (ParamSource::Panel, json!("OWN"))
    );
}

#[test]
fn space_plugins_follows_panels_and_is_pushed_on_install_and_settings_change_only_when_it_differs()
{
    let picker = Picker::start();
    let mut client = picker.rig.client();
    client.keep_space_plugins_inline();
    let (_, panels) = watch_panels(&mut client, &picker.space, 5);
    assert_eq!(panels.request, Some(RequestId(5)));
    let answer = match client.recv() {
        DaemonMessage::SpacePlugins(listing) => listing,
        other => panic!("expected space_plugins right after the panels, got {other:?}"),
    };
    assert_eq!(answer.request, Some(RequestId(5)));
    assert_eq!(answer.space, picker.space.0);

    // The first reads land: a push, never an answer.
    let mut latest = answer;
    let deadline = Instant::now() + ANSWER_WAIT;
    while latest.settings.state == SettingsState::Loading {
        assert!(Instant::now() < deadline, "the settings were never read");
        if let Some(DaemonMessage::SpacePlugins(push)) = client.recv_within(ANSWER_WAIT) {
            assert_eq!(push.request, None);
            latest = push;
        }
    }
    assert_eq!(latest.plugins.len(), 1);
    assert_eq!(latest.plugins[0].name, "jira");
    assert_eq!(
        latest.plugins[0].availability,
        PluginAvailability::Available
    );

    let other = r#"{"version":1,"name":"other","release":"1.0.0",
        "panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#;
    picker
        .trust
        .install(Scope::Host, &[("plugin.json", other), ("l.js", LOADER)]);
    let push = next_listing(&client, ANSWER_WAIT).expect("no push for the install");
    assert_eq!(push.request, None);
    assert_eq!(
        push.plugins
            .iter()
            .map(|p| p.name.as_str())
            .collect::<Vec<_>>(),
        ["jira", "other"]
    );

    picker.write(
        SETTINGS,
        &picker_support::settings_text(json!({"jira.project": "A"})),
    );
    let push = next_listing(&client, ANSWER_WAIT).expect("no push for the settings");
    assert_eq!(push.settings.state, SettingsState::Loaded);

    // The same settings written again change nothing the client is shown.
    picker.write(
        SETTINGS,
        &picker_support::settings_text(json!({"jira.project": "A"})),
    );
    assert!(next_listing(&client, QUIET).is_none());
}

/// How many reads of `path` the store has seen.
fn reads_of(store: &StallingStore, path: &str) -> usize {
    store
        .log()
        .iter()
        .filter(|op| **op == StoreOp::Read(path.to_owned()))
        .count()
}

const LOCK: &str = "plugins.lock.json";

/// Edits the space's settings and pins jira to another hash, raising no change event.
fn edit_settings_and_lock(store: &MemoryFileStore, space: &SpaceId) {
    store.write_quiet(
        space,
        SETTINGS,
        picker_support::settings_text(json!({"jira.project": "A"})).into_bytes(),
    );
    let lock =
        json!({"version": 1, "plugins": {"jira": {"release": "1.2.0", "hash": "a".repeat(64)}}});
    store.write_quiet(space, LOCK, lock.to_string().into_bytes());
}

fn shows_the_edits(listing: &SpacePlugins) -> bool {
    listing.settings.state == SettingsState::Loaded
        && listing.plugins[0].availability == PluginAvailability::LockfileMismatch
}

/// A picker over a [`StallingStore`], built from `options`, with `setup` run on it before the
/// project becomes a space, and the memory store under it.
fn stalling_picker(
    options: ServeOptions,
    setup: impl FnOnce(&StallingStore, &MemoryFileStore, &SpaceId),
) -> (Picker, Arc<StallingStore>, Arc<MemoryFileStore>) {
    let memory = Arc::new(MemoryFileStore::new());
    let stalling = Arc::new(StallingStore::new(Arc::clone(&memory)));
    let served: Arc<dyn FileStore> = stalling.clone();
    let mut picker = Picker::start_after(
        PanelServerConfig {
            served: Some(served),
            options,
            ..PanelServerConfig::default()
        },
        |outside| setup(&stalling, &memory, outside.space()),
    );
    picker.rig.store = Arc::clone(&memory);
    (picker, stalling, memory)
}

#[test]
fn settings_and_lock_edited_before_the_space_is_first_watched_are_read_once_it_is() {
    let mut held = None;
    let (mut picker, stalling, memory) =
        stalling_picker(ServeOptions::default(), |stalling, _, space| {
            held = Some(stalling.stall_watch(space));
        });
    assert!(
        wait_until(ANSWER_WAIT, || stalling.entered()),
        "the space's first watch never started"
    );
    assert!(
        wait_until(ANSWER_WAIT, || reads_of(&stalling, SETTINGS) >= 1
            && reads_of(&stalling, LOCK) >= 1),
        "the space's first reads never ran"
    );

    // Edits made before the watch is in place raise no event.
    edit_settings_and_lock(&memory, &picker.space);
    held.expect("a held watch").release();

    picker.watch();
    let listing = listing_until(&picker, shows_the_edits);
    assert_eq!(listing.settings.values.len(), 1);
}

/// A picker whose space's watches are refused until the memory store's refusal is cleared,
/// retried every 100 ms.
fn refused_picker() -> (Picker, Arc<StallingStore>, Arc<MemoryFileStore>) {
    stalling_picker(
        ServeOptions {
            watch_retry: Duration::from_millis(100),
            ..ServeOptions::default()
        },
        |_, memory, space| {
            memory.fail_watch(space, Some(StoreError::Unavailable("refused".to_owned())));
        },
    )
}

#[test]
fn settings_and_lock_edited_while_the_space_is_unwatched_are_read_when_its_watch_recovers() {
    let (mut picker, _stalling, memory) = refused_picker();
    picker.watch();
    let first = picker.settled_listing();
    assert_eq!(first.settings.state, SettingsState::Missing);

    edit_settings_and_lock(&memory, &picker.space);
    assert!(
        picker.client.space_plugins(QUIET).is_none(),
        "the edits were seen while the space was unwatched"
    );

    memory.fail_watch(&picker.space, None);
    let listing = listing_until(&picker, shows_the_edits);
    assert_eq!(listing.request, None);
}

#[test]
fn a_watch_that_recovers_and_finds_the_settings_and_lock_unchanged_pushes_nothing() {
    let (mut picker, stalling, memory) = refused_picker();
    picker.watch();
    picker.settled_listing();
    assert!(picker.client.space_plugins(QUIET).is_none());
    let settings = reads_of(&stalling, SETTINGS);
    let lock = reads_of(&stalling, LOCK);

    memory.fail_watch(&picker.space, None);
    assert!(
        wait_until(ANSWER_WAIT, || reads_of(&stalling, SETTINGS) > settings
            && reads_of(&stalling, LOCK) > lock),
        "the settings and the lock were never read again once the watch recovered"
    );
    assert!(
        picker.client.space_plugins(QUIET).is_none(),
        "a read that found nothing new was pushed"
    );
}

fn next_listing(client: &combined::testing::WireClient, within: Duration) -> Option<SpacePlugins> {
    let deadline = Instant::now() + within;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        if let DaemonMessage::SpacePlugins(listing) = client.recv_within(left)? {
            return Some(listing);
        }
    }
}

/// The file of the panel the daemon creates next. Its number isn't known: a panel's ID comes from
/// a counter the space's event log takes one from at its first event, and the terminal is that
/// event, `terminal.created`, only when it started after the daemon's first listing.
const ANY_PANEL_FILE: &str = "panels/*/panel.json";

/// Whether the project holds the `panel.json` of a panel the daemon named.
fn holds_a_panel_file(rig: &PanelRig) -> bool {
    (1..100).any(|id| {
        rig.bytes(&format!("panels/panel-{id}/panel.json"))
            .is_some()
    })
}

#[test]
fn a_create_whose_write_fails_is_refused_and_approves_nothing() {
    let mut picker = ready();
    picker.rig.store.fail_next_write(
        &picker.space,
        StoreError::Unavailable("disk full".to_owned()),
    );
    let error = picker.create("jira@1/log", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.starts_with("the panel wasn't created"));
    let deadline = Instant::now() + ANSWER_WAIT;
    while !picker.rig.list_ids().is_empty() {
        assert!(Instant::now() < deadline, "the refused panel stayed");
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(!holds_a_panel_file(&picker.rig));
    assert!(picker.trust.recorded().is_empty());
}

#[test]
fn a_create_whose_write_fails_after_its_client_left_is_still_withdrawn() {
    let memory = Arc::new(MemoryFileStore::new());
    let stalling = Arc::new(StallingStore::new(Arc::clone(&memory)));
    let served: Arc<dyn FileStore> = stalling.clone();
    let mut picker = Picker::start_with(PanelServerConfig {
        served: Some(served),
        ..PanelServerConfig::default()
    });
    picker.rig.store = Arc::clone(&memory);
    picker.watch();
    picker.settled_listing();
    let hold = stalling.stall(&picker.space, ANY_PANEL_FILE);
    picker.send_create("jira@1/log", json!({}), None, None);
    let deadline = Instant::now() + ANSWER_WAIT;
    while !stalling.entered() {
        assert!(Instant::now() < deadline, "the create never read");
        std::thread::sleep(Duration::from_millis(10));
    }
    let Picker {
        client,
        rig,
        trust,
        space,
        ..
    } = picker;
    drop(client);
    std::thread::sleep(Duration::from_millis(300));
    memory.fail_next_write(&space, StoreError::Unavailable("disk full".to_owned()));
    hold.release();
    let deadline = Instant::now() + ANSWER_WAIT;
    while !rig.list_ids().is_empty() {
        assert!(Instant::now() < deadline, "the refused panel stayed");
        std::thread::sleep(Duration::from_millis(10));
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(rig.list_ids().is_empty());
    assert!(!holds_a_panel_file(&rig));
    assert!(trust.recorded().is_empty());
}

#[test]
fn a_create_that_gives_way_to_an_outside_panel_is_refused_and_approves_nothing() {
    let memory = Arc::new(MemoryFileStore::new());
    let racing = Arc::new(RacingStore::new(Arc::clone(&memory)));
    let served: Arc<dyn FileStore> = racing.clone();
    let mut picker = Picker::start_with(PanelServerConfig {
        served: Some(served),
        ..PanelServerConfig::default()
    });
    picker.rig.store = memory;
    picker.watch();
    picker.settled_listing();
    racing.arm(
        &picker.space,
        ANY_PANEL_FILE,
        Race::BeforeCompare,
        br#"{"version":1,"renderer":"markdown"}"#.to_vec(),
    );
    let error = picker.create("jira@1/log", json!({}), None).unwrap_err();
    assert!(!racing.armed(), "the create never compared the file");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.starts_with("the panel wasn't created"));
    assert!(picker.trust.recorded().is_empty());
}

#[test]
fn a_failed_create_leaves_the_saved_setting() {
    let mut picker = ready();
    assert!(picker.save("jira.project", json!("PROJ"), None).unwrap());
    let error = picker.create("jira@1/pair", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert!(error.message.starts_with("params.board is required"));
    let listing = listing_until(&picker, |listing| {
        listing.settings.values.contains_key("jira.project")
    });
    assert_eq!(
        listing.settings.values["jira.project"],
        picker_support::scalar(json!("PROJ"))
    );
    assert!(picker.settings_bytes().is_some());
    assert!(picker.rig.list_ids().is_empty());
}

#[test]
fn a_created_panel_is_approved_by_its_creation_only_when_its_setting_values_are_user_approved() {
    let mut picker = ready();
    assert!(picker.save("jira.project", json!("PROJ"), None).unwrap());
    let id = picker.create("jira@1/proj", json!({}), None).unwrap();

    assert!(picker.engine.wait_for_runs(1));
    let manifest = picker.manifest_until(&id, |manifest| manifest.approved);
    assert!(manifest.unapproved_settings.is_empty());
    let recorded = picker.trust.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].origin, Origin::User);
    assert_eq!(recorded[0].panel, id);
    assert_eq!(recorded[0].hash, manifest.manifest_hash);
}

#[test]
fn otherwise_it_is_untrusted_and_approve_panel_approves_it() {
    let mut picker = ready_with(|picker| {
        picker.write(
            SETTINGS,
            &picker_support::settings_text(json!({"jira.project": "OUT"})),
        );
    });
    let id = picker.create("jira@1/proj", json!({}), None).unwrap();
    let manifest = picker.wait_manifest(&id);
    assert!(!manifest.approved);
    assert_eq!(manifest.unapproved_settings, ["jira.project"]);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 0);
    assert!(picker.trust.recorded().is_empty());

    let request = picker.request();
    picker
        .client
        .send(&ClientMessage::ApprovePanel(ApprovePanel {
            request,
            space: picker.space.0.clone(),
            panel: id.clone(),
            manifest_hash: manifest.manifest_hash.clone(),
        }));
    assert!(matches!(
        picker.answer(request),
        DaemonMessage::PanelApproved(_)
    ));
    assert_eq!(picker.trust.recorded()[0].origin, Origin::User);
    assert!(picker.engine.wait_for_runs(1));
}

#[test]
fn save_setting_approves_no_plugin_or_manifest() {
    let mut picker = Picker::start();
    picker.panel("x", "jira@1/log");
    picker.watch();
    picker.settled_listing();
    let before = picker.wait_manifest("x");
    assert!(!before.approved);

    assert!(picker.save("jira.project", json!("PROJ"), None).unwrap());
    assert!(picker.trust.recorded().is_empty());
    assert_eq!(picker.trust.recorded_values().len(), 1);
    let after = picker.wait_manifest("x");
    assert!(!after.approved);
    std::thread::sleep(QUIET);
    assert_eq!(picker.engine.runs(), 0);
}

const ACME: &str = r#"{"version":1,"name":"acme","release":"1.0.0","kinds":["list"],
"panels":{"issues":{"title":"Issues","kind":"acme@1/list","loader":"l.js"}}}"#;
const ACME_LIST: &str = r#"{"version":1,"title":"List","record":"combine/issue@1","selection":{"sets":"selected_issue","value":"/ref","schema":{"type":"object"}},"view":{}}"#;
const ZED: &str = r#"{"version":1,"name":"zed","release":"1.0.0",
"panels":{"fills":{"title":"Fills","kind":"acme@1/list","loader":"l.js"},
"lost":{"title":"Lost","kind":"nope@1/list","loader":"l.js"}}}"#;

#[test]
fn a_kind_panel_type_lists_its_kinds_record_type() {
    let mut picker = ready();
    picker.trust.install(
        Scope::Host,
        &[
            ("plugin.json", ACME),
            ("l.js", LOADER),
            ("kinds/list.json", ACME_LIST),
        ],
    );
    picker
        .trust
        .install(Scope::Host, &[("plugin.json", ZED), ("l.js", LOADER)]);
    let listing = listing_until(&picker, |listing| listing.plugins.len() == 3);
    let produces = |plugin: &str, panel_type: &str| {
        listing
            .plugins
            .iter()
            .find(|listed| listed.name == plugin)
            .and_then(|listed| listed.types.iter().find(|t| t.panel_type == panel_type))
            .map(|listed| listed.produces.clone())
    };
    assert_eq!(
        produces("acme", "issues").as_deref(),
        Some("combine/issue@1")
    );
    assert_eq!(produces("zed", "fills").as_deref(), Some("combine/issue@1"));
    assert_eq!(produces("zed", "lost").as_deref(), Some("nope@1/list"));

    let error = picker.create("zed@1/lost", json!({}), None).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "This panel fills nope@1/list, which isn't installed on this host: the plugin nope isn't installed"
    );
    assert!(picker.rig.list_ids().is_empty());
    picker.create("zed@1/fills", json!({}), None).unwrap();
}

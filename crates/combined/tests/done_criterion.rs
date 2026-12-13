#![cfg(feature = "test-support")]
//! M3's done criterion: a plugin that joins two approved CLI sources shows live on the client
//! wire and shows again after a daemon restart. The plugin is the `pr-issues` fixture, run by the
//! real loader engine over the real source broker and runner, with two scripts written at test
//! time. Nothing here calls `gh` or `acli`. Also the panel lane's hold on a `create_and_place`:
//! one still waiting when its connection closes is dropped, one that already ran keeps its panel.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{
    ClientMessage, CreateAndPlace, CreateParams, DaemonMessage, GetPanelResult, PanelState,
    PanelSummary, Panels, PluginAvailability, RequestId, SaveSetting, ScalarValue, SettingsState,
};
use combined::adapters::fs::project_dirs::FsProjectDirs;
use combined::adapters::sources::CliRunner;
use combined::core::{SourceBroker, SourceParts};
use combined::model::Scope;
use combined::ports::{CliSources, SettingsWatch};
use combined::rpc::ServeOptions;
use combined::testing::{
    approve_all, FakeWallClock, FixedHostTrust, FixedSettings, HeldLoaderEngine, ShortTempDir,
    WireClient,
};
use combined::wiring::clock::MonotonicClock;
use mcp_support::wire_options;
use panel_support::{markdown, named, watch_panels, PanelRig, PanelServerConfig, WAIT};
use serde_json::{json, Value};

const PLUGIN: &str = include_str!("fixtures/plugins/pr-issues/plugin.json");
const LOADER: &str = include_str!("fixtures/plugins/pr-issues/loader.js");

fn write_script(dir: &ShortTempDir, name: &str, body: &str) -> String {
    let path = dir.path().join(name);
    fs::write(&path, format!("#!/bin/sh\n{body}\n")).expect("a script");
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755)).expect("executable");
    path.to_str().expect("a UTF-8 path").to_owned()
}

/// The real broker and runner over a host's settings that approve the fixture's two sources.
fn sources(scripts: &ShortTempDir) -> Arc<dyn CliSources> {
    let prs = write_script(
        scripts,
        "gh-prs.sh",
        r#"printf '[{"number":7,"title":"PROJ-1 Fix login"},{"number":8,"title":"Docs only"}]'"#,
    );
    let issues = write_script(
        scripts,
        "jira-issues.sh",
        r#"printf '[{"key":"%s-1","state":"In Progress"},{"key":"%s-2","state":"Done"}]' "$1" "$1""#,
    );
    let settings = approve_all(
        &json!({"version": 1, "cli": [
            {"label": "gh-prs", "program": prs, "output": "json"},
            {"label": "jira-issues", "program": issues, "args": ["{project}"], "output": "json",
             "slots": {"project": {"type": "string", "pattern": "[A-Z][A-Z0-9_]{0,31}"}}},
        ]})
        .to_string(),
    );
    let settings: Arc<dyn SettingsWatch> = Arc::new(FixedSettings::loaded(&settings));
    Arc::new(SourceBroker::new(SourceParts {
        settings,
        runner: Arc::new(CliRunner::new(None)),
        mcp_runner: Arc::new(combined::testing::NoMcpRunner),
        dirs: Arc::new(FsProjectDirs),
        clock: Arc::new(MonotonicClock::new()),
        wall: Arc::new(FakeWallClock::new(panel_support::START_WALL_MS - 5_000)),
    }))
}

fn params(values: Value) -> CreateParams {
    CreateParams(
        values
            .as_object()
            .unwrap()
            .iter()
            .map(|(name, value)| {
                (
                    name.clone(),
                    ScalarValue::try_from(value.clone()).expect("a scalar"),
                )
            })
            .collect(),
    )
}

fn create_request(rig: &PanelRig, request: u64, plugin: &str, values: Value) -> ClientMessage {
    ClientMessage::CreateAndPlace(CreateAndPlace {
        request: RequestId(request),
        space: rig.space.0.clone(),
        plugin: plugin.to_owned(),
        params: params(values),
        title: Some("Linked pull requests".to_owned()),
        tile: None,
    })
}

/// The first message `pick` takes within `WAIT`; the others are dropped.
#[track_caller]
fn next<T>(client: &WireClient, mut pick: impl FnMut(&DaemonMessage) -> Option<T>) -> T {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let message = client.recv_within(left).expect("the message never came");
        if let Some(found) = pick(&message) {
            return found;
        }
    }
}

/// The summary of `id` in `panels` when it has validated and announced its result.
fn announced_in(panels: &Panels, id: &str) -> Option<PanelSummary> {
    panels
        .panels
        .iter()
        .find(|panel| {
            panel.id == id
                && panel.state == PanelState::Validated
                && panel
                    .plugin
                    .as_ref()
                    .is_some_and(|plugin| plugin.announcement.is_some())
        })
        .cloned()
}

/// The summary of `id` once it has validated and announced its result.
#[track_caller]
fn announced(client: &WireClient, id: &str) -> PanelSummary {
    next(client, |message| match message {
        DaemonMessage::Panels(panels) => announced_in(panels, id),
        _ => None,
    })
}

/// Sends `create_and_place` (request 3) for the fixture's panel and returns the panel's ID and
/// its summary once it has validated and announced its result.
///
/// The `panels` push that shows the announcement may come before `panel_created`: the run starts
/// once the create's write has landed and can end before the flush that carries the reply, and a
/// flush writes a connection's `panels` push, built from the state at that moment, ahead of its
/// replies (SPEC.md, `create_and_place`: the pushes go out no later than the reply). So the last
/// `panels` seen is kept while the reply is awaited, and checked once the ID is known.
#[track_caller]
fn create_announced(client: &mut WireClient, rig: &PanelRig) -> (String, PanelSummary) {
    client.send(&create_request(rig, 3, "pr-issues@1/linked", json!({})));
    let deadline = Instant::now() + WAIT;
    let mut id: Option<String> = None;
    let mut last: Option<Panels> = None;
    loop {
        if let (Some(id), Some(panels)) = (&id, &last) {
            if let Some(summary) = announced_in(panels, id) {
                return (id.clone(), summary);
            }
        }
        let left = deadline.saturating_duration_since(Instant::now());
        let Some(message) = client.recv_within(left) else {
            panic!("the panel never announced its result: created {id:?}, last panels {last:?}");
        };
        match message {
            DaemonMessage::PanelCreated(created) if created.request == RequestId(3) => {
                id = Some(created.panel);
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(3)) => {
                panic!("the create was refused: {error:?}")
            }
            DaemonMessage::Panels(panels) => last = Some(panels),
            _ => {}
        }
    }
}

/// The records `get_panel_result` returns for the announced result.
#[track_caller]
fn pulled_records(client: &mut WireClient, rig: &PanelRig, id: &str, result_id: u64) -> Value {
    let request = RequestId(900 + result_id);
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request,
        space: rig.space.0.clone(),
        panel: id.to_owned(),
        result_id,
    }));
    let result = next(client, |message| match message {
        DaemonMessage::PanelResult(result) => Some(result.clone()),
        DaemonMessage::Error(error) if error.request == Some(request) => {
            panic!("the pull was refused: {error:?}")
        }
        _ => None,
    });
    assert_eq!(result.result_id, result_id);
    let body: Value = serde_json::from_str(result.result.as_str()).unwrap();
    body.get("records").cloned().unwrap_or(body)
}

fn joined_rows() -> Value {
    json!([
        {"key": "pr-7", "cells": {"pr": "#7", "title": "PROJ-1 Fix login",
            "issue": "PROJ-1", "issue_state": "In Progress"}},
        {"key": "pr-8", "cells": {"pr": "#8", "title": "Docs only",
            "issue": "", "issue_state": ""}},
    ])
}

#[test]
fn a_plugin_joining_two_approved_cli_sources_shows_live_and_again_after_a_restart() {
    joins_two_sources_live_and_after_a_restart(wire_options());
}

/// The same, in a daemon that flushes at most every 500 ms, as a loaded host's late flush: the
/// run ends before the flush that carries `panel_created`, so that flush's `panels` push, ahead
/// of the reply, already shows the announcement.
#[test]
fn the_done_criterion_holds_when_the_announcement_comes_before_the_create_is_answered() {
    joins_two_sources_live_and_after_a_restart(ServeOptions {
        flush_interval: Duration::from_millis(500),
        ..wire_options()
    });
}

fn joins_two_sources_live_and_after_a_restart(options: ServeOptions) {
    let scripts = ShortTempDir::new();
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(
        Scope::Host,
        &[("plugin.json", PLUGIN), ("loader.js", LOADER)],
    );
    let mut rig = PanelRig::with_config(PanelServerConfig {
        options,
        host_trust: Some(trust),
        sources: Some(sources(&scripts)),
        loader_engine: None,
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut client = rig.client();
    watch_panels(&mut client, &rig.space, 1);

    let listing = next_listing(&client, |_| true);
    let plugin = listing
        .plugins
        .iter()
        .find(|plugin| plugin.name == "pr-issues")
        .expect("the fixture plugin is listed");
    assert_eq!(plugin.major, 1);
    assert_eq!(plugin.availability, PluginAvailability::Available);
    assert_eq!(plugin.types[0].reference, "pr-issues@1/linked");
    assert_eq!(listing.settings.state, SettingsState::Missing);

    client.send(&ClientMessage::SaveSetting(SaveSetting {
        request: RequestId(2),
        space: rig.space.0.clone(),
        key: "jira.project".to_owned(),
        value: ScalarValue::try_from(json!("PROJ")).unwrap(),
        expected: None,
    }));
    let saved = next(&client, |message| match message {
        DaemonMessage::SettingSaved(saved) if saved.request == RequestId(2) => Some(saved.clone()),
        DaemonMessage::Error(error) if error.request == Some(RequestId(2)) => {
            panic!("the save was refused: {error:?}")
        }
        _ => None,
    });
    assert!(saved.approved, "{saved:?}");

    let (id, live) = create_announced(&mut client, &rig);
    let announcement = live.plugin.unwrap().announcement.unwrap();
    assert_eq!(announcement.record_type, "combine/row@1");
    assert_eq!(announcement.records, 2);
    assert_eq!(
        pulled_records(&mut client, &rig, &id, announcement.result_id),
        joined_rows()
    );

    drop(client);
    rig.restart();
    let mut client = rig.client();
    // The first reply may already hold the announcement, when the result landed before the
    // client connected, or be the documented "the space's panels are loading" one; only then is a
    // push waited for.
    let (_, first) = watch_panels(&mut client, &rig.space, 1);
    let again = announced_in(&first, &id).unwrap_or_else(|| announced(&client, &id));
    let announcement = again.plugin.unwrap().announcement.unwrap();
    assert_eq!(
        pulled_records(&mut client, &rig, &id, announcement.result_id),
        joined_rows()
    );
}

/// The first `space_plugins` listing set aside that `until` holds of.
fn next_listing(
    client: &WireClient,
    until: impl Fn(&combine_protocol::SpacePlugins) -> bool,
) -> combine_protocol::SpacePlugins {
    let deadline = Instant::now() + WAIT;
    loop {
        let left = deadline.saturating_duration_since(Instant::now());
        let listing = client.space_plugins(left).expect("no listing came");
        if listing.settings.state != SettingsState::Loading && until(&listing) {
            return listing;
        }
    }
}

const TINY: &str = r#"{"version":1,"name":"tiny","release":"1.0.0",
"panels":{"log":{"title":"Log","produces":"combine/log@1","loader":"l.js"}}}"#;

fn wait_until(mut ready: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + WAIT;
    while Instant::now() < deadline {
        if ready() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    false
}

#[test]
fn a_create_waiting_for_the_panel_lane_is_dropped_with_its_connection_and_one_that_ran_stays() {
    let trust = Arc::new(FixedHostTrust::new());
    trust.install(
        Scope::Host,
        &[
            ("plugin.json", TINY),
            ("l.js", "export default function load(ctx) { return []; }"),
        ],
    );
    let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
        host_trust: Some(trust),
        loader_engine: Some(Arc::new(HeldLoaderEngine::new())),
        ..PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut leaver = rig.client();
    let mut stayer = rig.client();
    watch_panels(&mut leaver, &rig.space, 1);
    watch_panels(&mut stayer, &rig.space, 1);

    // A read that blocks holds the panel lane, so the creates that follow wait for it.
    let stall = store.stall(&rig.space, "panels/held/panel.json");
    let handle = rig.panels.clone();
    let space = rig.space.clone();
    let holder = std::thread::spawn(move || handle.create(&space, named("held", markdown("x"))));
    assert!(
        wait_until(|| store.entered()),
        "the lane was never held: {:?}",
        store.log()
    );

    leaver.send(&create_request(&rig, 10, "tiny@1/log", json!({})));
    stayer.send(&create_request(&rig, 11, "tiny@1/log", json!({})));
    let before = rig.connections();
    drop(leaver);
    assert!(
        wait_until(|| rig.connections() < before),
        "the daemon never saw the connection close"
    );
    stall.release();
    holder.join().unwrap().unwrap();

    let kept = next(&stayer, |message| match message {
        DaemonMessage::PanelCreated(created) if created.request == RequestId(11) => {
            Some(created.panel.clone())
        }
        _ => None,
    });
    let mut expected = vec!["held".to_owned(), kept];
    expected.sort();
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(rig.list_ids(), expected);

    // A create that ran before its connection closed keeps its panel.
    let mut runner = rig.client();
    watch_panels(&mut runner, &rig.space, 1);
    runner.send(&create_request(&rig, 12, "tiny@1/log", json!({})));
    drop(runner);
    assert!(
        wait_until(|| rig.list_ids().len() == 3),
        "the create that ran lost its panel: {:?}",
        rig.list_ids()
    );
}

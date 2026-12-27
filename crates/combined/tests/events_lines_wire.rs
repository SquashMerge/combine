#![cfg(feature = "test-support")]
//! What an Events panel's lines name over the running server (#524): the agent as the rail shows
//! it, the issue the user chose, and the topics the app is told.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::time::Instant;

use combine_protocol::{ClientMessage, RequestId, SelectionJson, SelectionReason, SetSelection};
use combined::model::{AgentState, AgentStatus};
use panel_support::ANSWER_WAIT;
use plugin_support::{panel_path, World};
use serde_json::{json, Value};

const TOPICS: &str = "agent.* issue.*";

/// The Events panel's records, once `until` holds of them.
fn records(world: &mut World, until: impl Fn(&[Value]) -> bool) -> Vec<Value> {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let panels = world.rewatch().1;
        let plugin = plugin_support::entry(&panels, "events").plugin.clone();
        if let Some(result) = plugin.and_then(|plugin| plugin.announcement) {
            if let Ok(result) = world.result("events", result.result_id) {
                let body: Value = serde_json::from_str(result.result.as_str()).unwrap();
                let records = body["records"].as_array().unwrap().clone();
                if until(&records) {
                    return records;
                }
            }
        }
        assert!(Instant::now() < deadline, "the lines never came");
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

fn agent(world: &World, turn: u64, state: AgentState) {
    let status = AgentStatus {
        turn,
        ..AgentStatus::new(state)
    };
    world.rig.control.set_agent(&world.term, Some(status));
}

#[test]
fn a_running_daemons_lines_name_the_agent_and_the_chosen_issue() {
    let mut world = World::selection_in(World::with_agents());
    let events = json!({"version": 1, "plugin": "combine@1/events", "title": "Events",
        "params": {"topics": TOPICS}});
    world.write(&panel_path("events"), &events.to_string());
    let entry = world.watch_entry("events", |panel| panel.plugin.is_some());
    let plugin = entry.plugin.unwrap();
    assert_eq!(plugin.topics.as_deref().map(String::as_str), Some(TOPICS));
    let issues = world.watch_entry("issues", |panel| panel.plugin.is_some());
    assert_eq!(issues.plugin.unwrap().topics, None);

    // The issue list is loaded again, now with an issue in it.
    let reference = json!({"backend":"github","site":"github.com","scope":"demo/project","id":"7"});
    let draw = world
        .watch_entry("issues", |panel| {
            let plugin = panel.plugin.as_ref();
            plugin.is_some_and(|plugin| plugin.announcement.is_some())
        })
        .plugin
        .and_then(|plugin| plugin.announcement)
        .unwrap();
    let runs = world.engine.runs();
    let request = world.request();
    world.client.send(&ClientMessage::RequestPanelRefresh(
        combine_protocol::RequestPanelRefresh {
            request,
            space: world.space.0.clone(),
            panel: "issues".to_owned(),
            result_id: Some(draw.result_id),
            revision: None,
            target_generation: draw.target_generation,
            provenance: combine_protocol::PanelRefreshProvenance::Gesture,
        },
    ));
    assert!(world.engine.wait_for_runs(runs + 1));
    let issue = json!([{"ref": reference, "title": "Say which agent", "state": "Open",
        "native_state": "open", "url": "https://github.com/demo/project/issues/7",
        "assignees": [], "labels": [], "updated_at": "2023-11-14T22:13:20Z"}]);
    world.finish(runs, &issue.to_string());
    let last = |records: &[Value], source: &str| {
        let mut found = records.iter().rev();
        found.find(|record| record["source"] == source).cloned()
    };
    let loaded = records(&mut world, |records| {
        last(records, "issue.refreshed").is_some_and(|record| {
            record["text"] == "issues loaded 1 issue \u{2014} #7 Say which agent"
        })
    });
    assert!(last(&loaded, "issue.refreshed").unwrap()["ext"]["combine"]["theirs"].is_array());

    world
        .client
        .send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(900),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(reference.to_string()).unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        }));
    let chosen = records(&mut world, |records| {
        last(records, "issue.selected").is_some()
    });
    assert_eq!(
        last(&chosen, "issue.selected").unwrap()["text"],
        "issue selected \u{2014} #7 Say which agent"
    );

    // The name is the rail's, and an earlier line keeps the one it had.
    agent(&world, 0, AgentState::Working);
    let lines = records(&mut world, |records| {
        last(records, "agent.status").is_some()
    });
    let before = last(&lines, "agent.status").unwrap();
    assert_ne!(before["ext"]["combine"]["name"], "builder");
    let group = combined::model::TermGroup {
        key: "g1".to_owned(),
        space_name: None,
        tab_name: Some("builder".to_owned()),
    };
    world.rig.control.set_group(&world.term, Some(group));
    agent(&world, 1, AgentState::Blocked);
    let lines = records(&mut world, |records| {
        last(records, "agent.status").is_some_and(|record| record["text"] == "builder: blocked")
    });
    assert!(lines.contains(&before));
    assert_eq!(
        last(&lines, "agent.status").unwrap()["ext"],
        json!({"combine": {"terminal": world.term.0, "instance": "fake-core", "name": "builder", "state": "blocked"}})
    );
    assert_eq!(
        last(&lines, "agent.turn").unwrap()["text"],
        "builder: turn 1 ended (blocked)"
    );
}

/// A world with an Events panel on `agent.status` alone, drawn once without a line.
fn status_panel() -> World {
    let mut world = World::with_agents();
    let events = json!({"version": 1, "plugin": "combine@1/events", "title": "Events",
        "params": {"topics": "agent.status"}});
    world.write(&panel_path("events"), &events.to_string());
    world.watch_entry("events", |panel| panel.plugin.is_some());
    assert_eq!(records(&mut world, |_| true), Vec::<Value>::new());
    world
}

/// The second comes while the first one's projection is on its way, and no event follows it.
#[test]
fn two_statuses_back_to_back_are_both_shown() {
    let mut world = status_panel();
    let other = world.rig.spawn_terminal();
    let status = |state| Some(AgentStatus::new(state));
    let control = &world.rig.control;
    control.set_agent(&world.term, status(AgentState::Working));
    control.set_agent(&other, status(AgentState::Blocked));
    let lines = records(&mut world, |records| records.len() == 2);
    assert_eq!(lines[1]["level"], "warn");
}

#[test]
fn a_restarted_daemon_knows_the_names_of_the_terminals_it_finds() {
    let mut world = status_panel();
    world.rig.restart();
    world.rig.wait_panels_served();
    world.client = world.rig.client();
    agent(&world, 0, AgentState::Blocked);
    let line = records(&mut world, |records| records.len() == 1).remove(0);
    let name = line["ext"]["combine"]["name"].as_str().unwrap();
    assert_ne!(name, world.term.0);
    assert_eq!(line["text"], format!("{name}: blocked"));
}

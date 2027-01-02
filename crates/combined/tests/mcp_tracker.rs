#![cfg(feature = "test-support")]
//! The four tracker tools on the running server (fake backend): agents on their own MCP channels,
//! and a client that is sent the list and presses Start. Waits are polls with a deadline.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::fs;
use std::path::Path;

use combine_protocol::{
    ActOnItem, ClientMessage, DaemonMessage, ItemAction, McpCaller, RequestId, TermId, TrackerItem,
    WatchTerminals,
};
use combined::core::{DeliveryLimits, ItemFields, ResolvedCaller, Schema, TrackerCall};
use combined::model::{AgentState, AgentStatus, ItemLink, ItemStatus, SpaceId, TermGroup};
use combined::testing::{FakeConfig, WireClient, ANSWER_WAIT};
use daemon_support::wait_until;
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
use panel_support::{PanelServer, PanelServerConfig};
use serde_json::{json, Value};

const APP: &str = "combinetest";

struct Rig {
    server: PanelServer,
    /// The first agent of the project, idle.
    term: TermId,
}

fn rig() -> Rig {
    let mut backend = FakeConfig::default();
    backend.capabilities.agent_state = true;
    backend.capabilities.prompt_delivery = true;
    backend.capabilities.submit_guard = true;
    let mut options = wire_options();
    options.delivery = DeliveryLimits {
        spacing_ms: 0,
        ..DeliveryLimits::default()
    };
    options.extra_verified_apps = vec![APP.to_owned()];
    let config = PanelServerConfig {
        options,
        ..PanelServerConfig::default()
    };
    let mut rig = Rig {
        server: PanelServer::start_with_backend(config, backend),
        term: TermId(String::new()),
    };
    rig.term = rig.agent();
    rig
}

impl Rig {
    fn agent(&self) -> TermId {
        let term = self.server.spawn_terminal();
        // A grouped terminal's space is where it works now.
        let group = TermGroup {
            key: term.0.clone(),
            space_name: None,
            tab_name: None,
        };
        self.server.control.set_group(&term, Some(group));
        self.server
            .wait_terminal_in_space(&term, &self.server.space);
        let status = AgentStatus {
            app: Some(APP.to_owned()),
            ..AgentStatus::new(AgentState::Idle)
        };
        self.server.control.set_agent(&term, Some(status));
        self.server.wait_events(&self.server.space, |events| {
            events.iter().any(|event| {
                event.topic == "agent.status"
                    && event.payload.contains(&term.0)
                    && event.payload.contains("\"idle\"")
            })
        });
        term
    }

    fn open(&self, caller: McpCaller) -> McpWire {
        McpWire::open(&self.server, caller, Era::Legacy)
    }

    fn channel(&self, term: &TermId) -> McpWire {
        self.open(terminal_caller(&self.server, term))
    }

    fn opencode(&self, term: &TermId, program: &str) -> McpWire {
        let mut caller = terminal_caller(&self.server, term);
        caller.agent_program = Some(program.to_owned());
        self.open(caller)
    }

    fn move_to(&self, term: &TermId, folder: &str) {
        fs::create_dir_all(Path::new(folder).join(".git")).unwrap();
        self.server.control.set_foreground_cwd(term, Some(folder));
        self.server
            .wait_terminal_in_space(term, &SpaceId(folder.to_owned()));
    }

    fn window(&self) -> Window {
        let mut client = WireClient::open(&self.server.socket).0;
        client.send(&ClientMessage::WatchTerminals(WatchTerminals {
            request: RequestId(1),
        }));
        Window {
            client,
            items: Vec::new(),
        }
    }
}

struct Window {
    client: WireClient,
    items: Vec<TrackerItem>,
}

impl Window {
    fn wait(&mut self, id: u64, until: impl Fn(&TrackerItem) -> bool) -> TrackerItem {
        loop {
            if let Some(item) = self.items.iter().find(|item| item.id == id && until(item)) {
                return item.clone();
            }
            match self.client.recv_within(ANSWER_WAIT) {
                Some(DaemonMessage::Tracker(tracker)) => self.items = tracker.items.unwrap(),
                Some(_) => {}
                None => panic!("item {id} never got there: {:?}", self.items),
            }
        }
    }
}

fn ok(wire: &mut McpWire, tool: &str, arguments: Value) -> Value {
    let answered = wire.tool(tool, arguments);
    assert!(!answered.is_error, "{tool}: {}", answered.body);
    assert_eq!(answered.body["space"], wire.space);
    answered.body
}

/// A call of a panel tool, whose answers name no space.
fn panel(wire: &mut McpWire, tool: &str, arguments: Value) {
    let answered = wire.tool(tool, arguments);
    assert!(!answered.is_error, "{tool}: {}", answered.body);
}

/// The item a call answers with.
fn item(wire: &mut McpWire, tool: &str, arguments: Value) -> Value {
    ok(wire, tool, arguments)["item"].clone()
}

fn add(wire: &mut McpWire, title: &str, status: &str) -> u64 {
    let added = item(
        wire,
        "tracker_add",
        json!({"title": title, "status": status}),
    );
    added["id"].as_u64().unwrap()
}

fn listed(wire: &mut McpWire) -> Vec<Value> {
    let body = ok(wire, "tracker_list", json!({}));
    let items = body["items"].as_array().unwrap().clone();
    assert_eq!(body["count"], items.len());
    assert_eq!(body["truncated"], false);
    items
}

fn code(wire: &mut McpWire, tool: &str, arguments: Value) -> String {
    wire.tool(tool, arguments).code().to_owned()
}

#[test]
fn an_agent_registers_an_item() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let mut asked = json!({
        "title": "Review\nthe retry change",
        "status": "waiting_on_operator",
        "detail": "It changes **two** files.",
        "links": [{"url": "https://example.com/pull/7"}],
        "key": "retry",
    });
    let added = item(&mut wire, "tracker_add", asked.clone());
    let id = added["id"].as_u64().unwrap();
    let title = "Review the retry change";
    let answer = |title: &str, status: &str, done_by: Value| {
        json!({"id": id, "title": title, "status": status, "done_by": done_by, "key": "retry",
               "mine": true})
    };
    assert_eq!(added, answer(title, "waiting_on_operator", Value::Null));
    let shown = rig.window().wait(id, |_| true);
    assert_eq!(shown.owner.unwrap().terminal, rig.term);
    assert_eq!(shown.space, rig.server.space.0);

    // The key again updates it.
    asked["title"] = json!("Review it");
    let again = item(&mut wire, "tracker_add", asked.clone());
    assert_eq!(
        again,
        answer("Review it", "waiting_on_operator", Value::Null)
    );
    let row = listed(&mut wire).remove(0);
    assert_eq!(row["detail"], "It changes **two** files.");
    assert_eq!(row["links"], json!([{"url": "https://example.com/pull/7"}]));

    // Only what is given changes.
    let updated = item(
        &mut wire,
        "tracker_update",
        json!({"item": id, "detail": null, "links": []}),
    );
    assert_eq!(updated, again);
    let row = listed(&mut wire).remove(0);
    assert_eq!((&row["detail"], &row["links"]), (&Value::Null, &json!([])));

    // Still right.
    rig.server.wall.advance(5_000);
    assert_eq!(
        item(&mut wire, "tracker_update", json!({"item": id})),
        again
    );
    let checked = listed(&mut wire).remove(0);
    assert_eq!(checked["written_ms"], row["written_ms"]);
    let at = |row: &Value| row["checked_ms"].as_u64().unwrap();
    assert_eq!(at(&checked), at(&row) + 5_000);

    // Finished, it stays so.
    let done = item(
        &mut wire,
        "tracker_update",
        json!({"item": id, "status": "done"}),
    );
    assert_eq!(done, answer("Review it", "done", json!("agent")));
    assert_eq!(item(&mut wire, "tracker_add", asked), done);
    let finished = json!({"item": id, "status": "done"});
    assert_eq!(item(&mut wire, "tracker_update", finished), done);
    for (tool, arguments) in [
        ("tracker_update", json!({"item": id})),
        ("tracker_update", json!({"item": id, "status": "todo"})),
        ("tracker_remove", json!({"item": id})),
    ] {
        assert_eq!(code(&mut wire, tool, arguments), "item_done");
    }

    let second = add(&mut wire, "Second", "blocked");
    let removed = item(&mut wire, "tracker_remove", json!({"item": second}));
    assert_eq!(
        (&removed["id"], &removed["status"]),
        (&json!(second), &json!("blocked"))
    );
    let gone = json!({"item": second});
    assert_eq!(code(&mut wire, "tracker_remove", gone), "unknown_item");
    assert_eq!(listed(&mut wire).len(), 1);

    for at in 0..50 {
        add(&mut wire, &format!("Number {at}"), "todo");
    }
    let one_more = json!({"title": "One more", "status": "todo"});
    let full = wire.tool("tracker_add", one_more);
    assert_eq!(full.code(), "tracker_full");
    let why = full.body["error"]["message"].as_str().unwrap();
    assert!(why.contains("items of yours that are dealt with; if there are none, tell the user"));
}

#[test]
fn an_unproven_caller_owns_nothing() {
    let rig = rig();
    let shared = rig.agent();
    let standalone = rig.agent();
    let mut window = rig.window();
    let mut channels = [
        rig.open(cwd_caller(&rig.server)),
        rig.opencode(&shared, "opencode"),
    ];
    for wire in &mut channels {
        let id = add(wire, "Whose is it", "todo");
        assert_eq!(window.wait(id, |_| true).owner, None);
        let row = listed(wire).pop().unwrap();
        assert_eq!((&row["id"], &row["mine"]), (&json!(id), &json!(false)));
        // It may still keep an item right, without becoming its owner.
        let kept = item(wire, "tracker_update", json!({"item": id, "title": "Kept"}));
        assert_eq!(
            (&kept["title"], &kept["mine"]),
            (&json!("Kept"), &json!(false))
        );
        assert_eq!(window.wait(id, |item| item.title == "Kept").owner, None);
    }
    // It is told that no answer comes, with every call that leaves the item open.
    let told = |reply: &Value| reply["note"].as_str().map(str::to_owned);
    let again = json!({"title": "Whose", "status": "waiting_on_operator", "key": "whose"});
    let added = channels[0].tool("tracker_add", again).body;
    let why = told(&added).unwrap();
    assert!(
        why.contains("no agent is told when the user answers"),
        "{why}"
    );
    assert!(why.contains("with the same key"), "{why}");
    let keyed = added["item"]["id"].as_u64().unwrap();
    let open = channels[0]
        .tool("tracker_update", json!({"item": keyed}))
        .body;
    assert_eq!(told(&open), Some(why));
    let done = json!({"item": keyed, "status": "done"});
    assert_eq!(told(&channels[0].tool("tracker_update", done).body), None);
    let mut own = rig.opencode(&standalone, ResolvedCaller::STANDALONE);
    let id = add(&mut own, "Mine", "todo");
    let owner = window.wait(id, |_| true).owner.unwrap();
    assert_eq!(owner.terminal, standalone);

    // A proven agent that updates an item nobody owns becomes its owner; one with an owner that
    // is there stays that one's.
    let mut wire = rig.channel(&rig.term);
    let nobodys = listed(&mut channels[0])[0]["id"].as_u64().unwrap();
    let taken = wire.tool("tracker_update", json!({"item": nobodys})).body;
    assert_eq!(taken["item"]["mine"], true);
    assert_eq!(taken.get("note"), None);
    let others = item(&mut wire, "tracker_update", json!({"item": id}));
    assert_eq!(others["mine"], false);
}

#[test]
fn items_are_per_space() {
    let rig = rig();
    let home = rig.server.space.0.clone();
    let away = rig.server.dir.path().join("away");
    let away = away.to_str().unwrap().to_owned();
    let mut wire = rig.channel(&rig.term);
    let first = add(&mut wire, "At home", "todo");
    let keyed = |title: &str| json!({"title": title, "status": "todo", "key": "same"});
    item(&mut wire, "tracker_add", keyed("Keyed at home"));

    rig.move_to(&rig.term, &away);
    let moved = || wire.tool("tracker_list", json!({})).body["space"] == *away;
    assert!(wait_until(ANSWER_WAIT, moved));
    wire.space = away.clone();
    assert_eq!(listed(&mut wire), [] as [Value; 0]);
    for (tool, arguments) in [
        ("tracker_update", json!({"item": first})),
        ("tracker_update", json!({"item": first, "status": "done"})),
        ("tracker_remove", json!({"item": first})),
    ] {
        assert_eq!(code(&mut wire, tool, arguments), "unknown_item");
    }
    let there = item(&mut wire, "tracker_add", keyed("Keyed away"));
    assert_eq!(listed(&mut wire).len(), 1);
    let shown = rig.window().wait(there["id"].as_u64().unwrap(), |_| true);
    assert_eq!(shown.space, away);

    rig.move_to(&rig.term, &home);
    let moved = || wire.tool("tracker_list", json!({})).body["space"] == *home;
    assert!(wait_until(ANSWER_WAIT, moved));
    wire.space = home;
    let titles: Vec<Value> = listed(&mut wire)
        .iter()
        .map(|row| row["title"].clone())
        .collect();
    assert_eq!(titles, ["At home", "Keyed at home"]);
}

#[test]
fn arguments_are_checked() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let id = add(&mut wire, "Fine", "todo");
    let keyed = json!({"title": "Keyed", "status": "todo", "key": "k", "detail": "Kept",
                       "links": [{"url": "https://example.com"}]});
    item(&mut wire, "tracker_add", keyed);
    let before = listed(&mut wire);
    let link = json!({"url": "https://example.com"});
    let new = |field: &str, value: Value| {
        let mut arguments = json!({"title": "New", "status": "todo"});
        arguments[field] = value;
        ("tracker_add", arguments)
    };
    let change = |field: &str, value: Value| {
        let mut arguments = json!({"item": id});
        arguments[field] = value;
        ("tracker_update", arguments)
    };
    let mut refused = vec![
        ("tracker_add", json!({})),
        ("tracker_add", json!({"title": "No status"})),
        ("tracker_add", json!({"status": "todo"})),
        ("tracker_update", json!({})),
        ("tracker_update", json!({"title": "Which?"})),
        ("tracker_remove", json!({})),
        ("tracker_remove", json!({"item": id, "status": "done"})),
        ("tracker_list", json!({"item": id})),
        // Fields of the other tool.
        new("item", json!(id)),
        change("key", json!("a")),
        new("status", json!("done")),
        (
            "tracker_add",
            json!({"title": "By its key", "status": "done", "key": "k"}),
        ),
        (
            "tracker_add",
            json!({"title": "t", "status": "todo", "key": "k", "detail": null}),
        ),
        (
            "tracker_add",
            json!({"title": "t", "status": "todo", "key": "k", "links": null}),
        ),
        ("tracker_update", json!({"item": 0})),
        ("tracker_remove", json!({"item": 0})),
        new("key", json!("")),
        new("key", json!("k".repeat(257))),
        // Nothing is cleared that can't be.
        change("title", Value::Null),
        change("status", Value::Null),
        change("links", Value::Null),
        change("item", json!(id.to_string())),
    ];
    for with in [&new as &dyn Fn(&str, Value) -> _, &change] {
        refused.extend([
            with("note", json!("x")),
            with("title", json!("")),
            with("title", json!("t".repeat(201))),
            with("status", json!("waiting")),
            with("detail", json!("d".repeat(2_001))),
            with("links", json!(vec![link.clone(); 6])),
            with("links", json!(["https://example.com"])),
            with("links", json!([{"url": "file:///etc/hosts"}])),
            with(
                "links",
                json!([{"url": "https://example.com", "title": "x"}]),
            ),
            with("links", json!([{}])),
        ]);
    }
    for (tool, arguments) in refused {
        let answered = wire.tool(tool, arguments.clone());
        assert!(answered.is_error, "{tool} {arguments}");
        assert_eq!(answered.code(), "invalid_arguments", "{tool} {arguments}");
    }
    assert_eq!(listed(&mut wire), before);
}

/// What a client's schema check lets through and what the daemon takes are the same, field by field.
/// Lengths in bytes and the rules of an address are only in the texts.
#[test]
fn the_schemas_say_what_is_taken() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let tools = wire.call("tools/list", json!({}))["result"]["tools"].clone();
    // A link has one of three forms, which `Schema` can't say: one schema for each. No value mixes them.
    let schemas = |name: &str| -> Vec<Schema> {
        let mut tools = tools.as_array().unwrap().iter();
        let tool = tools.find(|tool| tool["name"] == name).unwrap();
        let whole = tool["inputSchema"].clone();
        let forms = whole["properties"]["links"]["items"]["anyOf"].clone();
        let of_form = |form: &Value| {
            let mut one = whole.clone();
            one["properties"]["links"]["items"] = form.clone();
            Schema::from_value(one).unwrap()
        };
        match forms.as_array() {
            Some(forms) => forms.iter().map(of_form).collect(),
            None => vec![Schema::from_value(whole).unwrap()],
        }
    };
    let id = add(&mut wire, "To change", "todo");
    let link = json!({"url": "https://example.com"});
    let values = [
        Value::Null,
        json!(true),
        json!(1),
        json!(1.5),
        json!(-1),
        json!(0),
        json!("words"),
        json!("todo"),
        json!("in_progress"),
        json!("waiting_on_operator"),
        json!("blocked"),
        json!({}),
        link.clone(),
        json!([]),
        json!([link]),
        json!(vec![link.clone(); 5]),
        json!(vec![link.clone(); 6]),
        json!([null]),
        json!(["https://example.com"]),
        json!([{}]),
        json!([{"url": null}]),
        json!([{"url": "https://example.com", "title": "x"}]),
        json!([{"file": "docs/plan.md"}]),
        json!([{"file": null}]),
        json!([{"file": "docs/plan.md", "url": "https://example.com"}]),
        // Of a panel that isn't there, which is no fault of the form.
        json!([{"panel": "plan"}]),
        json!([{"panel": 1}]),
        json!([{"panel": {"id": "plan", "title": "x"}}]),
        json!([{"folder": "docs"}]),
        // Last, as it finishes the item.
        json!("done"),
    ];
    let new = json!({"title": "New", "status": "todo"});
    let keyed = json!({"title": "Keyed", "status": "todo", "key": "k"});
    let update = json!({"item": id});
    let cases = [
        ("tracker_add", &new),
        ("tracker_add", &keyed),
        ("tracker_update", &update),
        ("tracker_remove", &json!({"item": 999_999})),
        ("tracker_list", &json!({})),
    ];
    for (tool, whole) in cases {
        let schemas = schemas(tool);
        let mut same = |arguments: &Value| {
            let answered = wire.tool(tool, arguments.clone());
            let taken = !answered.is_error || answered.code() != "invalid_arguments";
            let allowed = schemas
                .iter()
                .any(|schema| schema.validate(arguments).is_ok());
            assert_eq!(allowed, taken, "{tool} {arguments}: {}", answered.body);
            if tool == "tracker_add" && taken && answered.body["item"]["key"].is_null() {
                wire.tool(
                    "tracker_remove",
                    json!({"item": answered.body["item"]["id"]}),
                );
            }
        };
        same(whole);
        for field in ["title", "status", "detail", "links", "key", "item", "other"] {
            for value in &values {
                let mut arguments = whole.clone();
                arguments[field] = value.clone();
                same(&arguments);
            }
            let mut without = whole.clone();
            if without.as_object_mut().unwrap().remove(field).is_some() {
                same(&without);
            }
        }
    }
}

#[test]
fn list_shows_the_spaces_items() {
    let rig = rig();
    let other = rig.agent();
    let (mut wire, mut second) = (rig.channel(&rig.term), rig.channel(&other));
    // Two of each, in an order that isn't the list's.
    let mut set = |title: &str, status: &str| {
        rig.server.wall.advance(1_000);
        let by = if title.starts_with("Mine") {
            &mut wire
        } else {
            &mut second
        };
        let id = add(by, title, "todo");
        item(by, "tracker_update", json!({"item": id, "status": status}));
        id
    };
    let late = set("Mine, late", "todo");
    for status in [
        "done",
        "blocked",
        "in_progress",
        "todo",
        "waiting_on_operator",
    ] {
        set(&format!("Mine, {status}"), status);
        set(&format!("Theirs, {status}"), status);
    }
    // Longest in its status first, not longest known.
    rig.server.wall.advance(1_000);
    for status in ["blocked", "todo"] {
        let arguments = json!({"item": late, "status": status});
        item(&mut wire, "tracker_update", arguments);
    }

    let expected = [
        ("Mine, waiting_on_operator", "waiting_on_operator"),
        ("Theirs, waiting_on_operator", "waiting_on_operator"),
        ("Mine, todo", "todo"),
        ("Theirs, todo", "todo"),
        ("Mine, late", "todo"),
        ("Mine, in_progress", "in_progress"),
        ("Theirs, in_progress", "in_progress"),
        ("Mine, blocked", "blocked"),
        ("Theirs, blocked", "blocked"),
        ("Mine, done", "done"),
        ("Theirs, done", "done"),
    ];
    let rows = listed(&mut wire);
    let shown: Vec<(&str, &str)> = rows
        .iter()
        .map(|row| {
            (
                row["title"].as_str().unwrap(),
                row["status"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(shown, expected);
    for (row, seen) in rows.iter().zip(listed(&mut second)) {
        let mine = row["title"].as_str().unwrap().starts_with("Mine");
        assert_eq!((&row["mine"], &seen["mine"]), (&json!(mine), &json!(!mine)));
        assert_eq!(row["done_by"].is_null(), row["status"] != "done");
        let mut keys: Vec<&String> = row.as_object().unwrap().keys().collect();
        keys.sort();
        let fields = [
            "checked_ms",
            "detail",
            "done_by",
            "id",
            "key",
            "links",
            "mine",
            "status",
            "title",
            "written_ms",
        ];
        assert_eq!(keys, fields);
    }
}

#[test]
fn a_long_list_says_what_is_left_out() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let url = format!("https://example.com/{}", "a".repeat(1_800));
    let mut first = None;
    for at in 0..100 {
        let call = TrackerCall::Add {
            key: None,
            fields: ItemFields {
                title: Some(format!("Number {at}")),
                status: Some(ItemStatus::Todo),
                // A quote takes four bytes in the reply.
                detail: Some(Some("\"".repeat(2_000))),
                links: Some(vec![ItemLink::Url(url.clone()); 2]),
            },
        };
        let panels = &rig.server.panels;
        let added = panels.tracker(&rig.server.space, None, call).unwrap();
        let id = added.unwrap().item.id;
        if at < 50 {
            let call = TrackerCall::Update {
                id,
                fields: ItemFields {
                    status: Some(ItemStatus::Done),
                    ..ItemFields::default()
                },
            };
            panels
                .tracker(&rig.server.space, None, call)
                .unwrap()
                .unwrap();
        } else {
            first.get_or_insert(id);
        }
    }
    let body = ok(&mut wire, "tracker_list", json!({}));
    let items = body["items"].as_array().unwrap();
    assert_eq!(
        (&body["count"], &body["truncated"]),
        (&json!(100), &json!(true))
    );
    // Every open one is there.
    assert!(items.len() > 50 && items.len() < 100, "{}", items.len());
    assert_eq!(items[0]["id"], json!(first));
    assert_eq!(items[49]["status"], "todo");
    assert_eq!(items[50]["status"], "done");
}

#[test]
fn a_started_item_is_worked_off() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let mut window = rig.window();
    let id = add(&mut wire, "Split the loader tests", "todo");
    window.wait(id, |_| true);
    let start = ActOnItem {
        request: RequestId(2),
        item: id,
        seen: None,
        name: None,
        action: ItemAction::Start {
            terminal: rig.term.clone(),
            app: None,
            postponed_until_ms: None,
        },
    };
    window.client.send(&ClientMessage::ActOnItem(start));
    window.wait(id, |item| item.start.is_some());
    rig.server.wait_prompts(1);

    // What the agent does with the line it gets.
    let prompt = rig.server.control.prompts().remove(0);
    assert_eq!(prompt.term, rig.term);
    let named = prompt.text.strip_prefix("start item ").unwrap();
    let number: u64 = named.split(' ').next().unwrap().parse().unwrap();
    let row = listed(&mut wire)
        .into_iter()
        .find(|row| row["id"] == number)
        .unwrap();
    assert_eq!(row["title"], "Split the loader tests");
    assert_eq!(
        (&row["status"], &row["mine"]),
        (&json!("todo"), &json!(true))
    );
    assert!(window.wait(id, |_| true).start.is_some());
    let mut set = |status: &str| {
        let arguments = json!({"item": number, "status": status});
        item(&mut wire, "tracker_update", arguments)
    };
    assert_eq!(set("in_progress")["status"], "in_progress");
    let shown = window.wait(id, |item| item.start.is_none());
    assert_eq!(shown.status, combine_protocol::ItemStatus::InProgress);
    assert_eq!(set("done")["done_by"], "agent");
    window.wait(id, |item| item.done_by.is_some());
    assert_eq!(rig.server.control.prompts().len(), 1);
}

#[test]
fn no_text_in_the_logs() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let words = json!({
        "title": "secret title",
        "status": "todo",
        "detail": "secret detail",
        "links": [{"url": "https://example.com/secret-link"}, {"file": "docs/secret.md"}],
        "key": "secret key",
    });
    let id = item(&mut wire, "tracker_add", words.clone())["id"].clone();
    let mut changed = words.clone();
    changed.as_object_mut().unwrap().remove("key");
    changed["item"] = id.clone();
    changed["status"] = json!("blocked");
    item(&mut wire, "tracker_update", changed.clone());
    listed(&mut wire);
    item(&mut wire, "tracker_update", json!({"item": id}));
    let mut unknown = changed.clone();
    unknown["item"] = json!(999_999);
    code(&mut wire, "tracker_update", unknown);
    code(&mut wire, "tracker_update", words.clone());
    let mut bad = words.clone();
    bad["status"] = json!("secret status");
    code(&mut wire, "tracker_add", bad);
    let mut long = words;
    long["title"] = json!("secret ".repeat(40));
    code(&mut wire, "tracker_add", long);
    item(&mut wire, "tracker_remove", json!({"item": id}));

    let lines = rig.server.audit.lines();
    assert!(
        lines.iter().all(|line| !line.contains("secret")),
        "{lines:?}"
    );
    let space = &rig.server.space.0;
    let lines: Vec<String> = lines
        .into_iter()
        .filter(|line| line.contains("tracker_"))
        .collect();
    let line = |tool: &str, end: &str| format!("mcp {tool} space={space:?} slot=null {end}");
    assert_eq!(
        lines,
        [
            line("tracker_add", &format!("item={id} status=todo")),
            line("tracker_update", &format!("item={id} status=blocked")),
            line("tracker_update", &format!("item={id} status=blocked")),
            line(
                "tracker_update",
                "item=999999 status=blocked error=unknown_item"
            ),
            line(
                "tracker_update",
                "item=null status=null error=invalid_arguments"
            ),
            line(
                "tracker_add",
                "item=null status=null error=invalid_arguments"
            ),
            line(
                "tracker_add",
                "item=null status=todo error=invalid_arguments"
            ),
            line("tracker_remove", &format!("item={id} status=blocked")),
        ]
    );
}

#[test]
fn a_postponed_item_says_until_when() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let mut window = rig.window();
    let id = add(&mut wire, "Renew the certificate", "waiting_on_operator");
    window.wait(id, |_| true);
    let postpone = ActOnItem {
        request: RequestId(2),
        item: id,
        seen: None,
        name: None,
        action: ItemAction::Postpone {
            until_ms: 4_000_000_000_000,
        },
    };
    window.client.send(&ClientMessage::ActOnItem(postpone));
    window.wait(id, |item| item.postponed_until_ms.is_some());
    let rows = listed(&mut wire);
    assert_eq!(rows[0]["postponed_until_ms"], json!(4_000_000_000_000_u64));
    // The answer of a change doesn't carry it, as it doesn't the other times.
    let changed = item(&mut wire, "tracker_update", json!({"item": id}));
    assert!(changed.get("postponed_until_ms").is_none());
}

#[test]
fn links_into_the_space_are_checked() {
    let rig = rig();
    let mut wire = rig.channel(&rig.term);
    let mut window = rig.window();
    let made = json!({"renderer": "markdown", "content": "# Plan", "id": "plan",
                      "title": "The plan", "placement": "main"});
    panel(&mut wire, "create_panel", made);
    let links =
        json!([{"panel": "plan"}, {"file": "./docs/plan.md"}, {"url": "https://example.com"}]);
    let new = json!({"title": "Read the plan", "status": "todo", "links": links});
    let id = item(&mut wire, "tracker_add", new)["id"].as_u64().unwrap();

    // Agents read what they may write, and the user sees the panel's title.
    let agents =
        json!([{"panel": "plan"}, {"file": "docs/plan.md"}, {"url": "https://example.com"}]);
    assert_eq!(listed(&mut wire)[0]["links"], agents);
    let shown = window.wait(id, |_| true).links;
    let plan = combine_protocol::ItemLink::Panel {
        id: "plan".to_owned(),
        title: Some("The plan".to_owned()),
    };
    let file = combine_protocol::ItemLink::File("docs/plan.md".to_owned());
    assert_eq!(shown[..2], [plan, file]);

    let mut refused = |link: Value| {
        let change = json!({"item": id, "links": [link]});
        let answered = wire.tool("tracker_update", change);
        let error = &answered.body["error"];
        (
            answered.code().to_owned(),
            error["message"].as_str().unwrap().to_owned(),
        )
    };
    let (code, message) = refused(json!({"panel": "other"}));
    assert_eq!(code, "unknown_panel", "{message}");
    // The longest ID there can be fits the answer, and a longer one isn't in it.
    let longest = "\"".repeat(255);
    let (code, message) = refused(json!({ "panel": longest }));
    assert_eq!(code, "unknown_panel");
    assert!(message.contains(&longest));
    for longer in [256, 60_000] {
        let (code, message) = refused(json!({"panel": "\"".repeat(longer)}));
        assert_eq!(code, "invalid_arguments");
        assert_eq!(message, "link 1: a panel ID can be at most 255 bytes");
    }
    let (code, message) = refused(json!({"file": "src/main.rs"}));
    assert_eq!(code, "invalid_arguments");
    assert_eq!(
        message,
        "link 1: only .md and .markdown files can be linked; name another file in the detail"
    );
    for outside in ["../plan.md", "/etc/plan.md"] {
        let (code, message) = refused(json!({ "file": outside }));
        assert_eq!(code, "invalid_arguments");
        assert_eq!(message, "link 1: the path leads outside the project");
    }

    // One that goes later stays in the item, and can't be linked anew.
    panel(&mut wire, "remove_panel", json!({"panel": "plan"}));
    assert_eq!(listed(&mut wire)[0]["links"], agents);
    let answered = wire.tool("tracker_update", json!({"item": id, "links": agents}));
    assert_eq!(answered.code(), "removed", "{}", answered.body);
    item(
        &mut wire,
        "tracker_update",
        json!({"item": id, "status": "in_progress"}),
    );

    // Another project's panels aren't this one's.
    let elsewhere = rig.agent();
    rig.move_to(&elsewhere, &format!("{}-other", rig.server.space.0));
    let mut other = rig.channel(&elsewhere);
    let kept =
        json!({"renderer": "markdown", "content": "# Kept", "id": "kept", "placement": "main"});
    panel(&mut wire, "create_panel", kept);
    let new = json!({"title": "Of the other", "status": "todo", "links": [{"panel": "kept"}]});
    assert!(["unknown_panel", "space_loading"].contains(&code_of(&mut other, new.clone()).as_str()));
    assert!(wait_until(ANSWER_WAIT, || code_of(&mut other, new.clone())
        == "unknown_panel"));
}

fn code_of(wire: &mut McpWire, new: Value) -> String {
    code(wire, "tracker_add", new)
}

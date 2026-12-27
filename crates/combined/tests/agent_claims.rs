#![cfg(feature = "test-support")]
//! Whose call it is: the session stamped on a `tools/call`, and whether a stamped call keeps the
//! terminal its channel claims. Every check follows a tool reply, so the loop has applied the
//! call, except the folder watch, which polls with a deadline.

#[macro_use]
mod mcp_era;
mod common;
mod daemon_support;
mod mcp_support;
mod panel_support;

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use combine_protocol::{McpCaller, TermId};
use combined::model::{AgentSession, BusEvent, EventSource, Scope, SpaceId, TermGroup};
use combined::testing::{FixedHostTrust, ANSWER_WAIT};
use daemon_support::wait_until;
use mcp_era::{modern_meta, Era};
use mcp_support::{terminal_caller, tool_result, wire_options, McpWire, ToolResult};
use panel_support::{PanelRig, PanelServer, PanelServerConfig};
use serde_json::{json, Value};

/// The session OpenCode stamps. It must reach no audit line.
const SESSION: &str = "ses_STAMP-377";
const STANDALONE: &str = "opencode --standalone";
/// What the shim can report of a caller whose claim a stamped call may not use.
const BORROWING: [Option<&str>; 3] = [Some("opencode"), None, Some("opencode --elsewhere")];

/// A server with a terminal in the project folder, which the callers work in, and another in
/// its own folder, whose terminal they claim.
struct Rig {
    server: PanelServer,
    term: TermId,
    claimed: SpaceId,
}

fn rig() -> Rig {
    rig_with(PanelServerConfig {
        options: wire_options(),
        ..PanelServerConfig::default()
    })
}

fn rig_with(config: PanelServerConfig) -> Rig {
    let server = PanelServer::start(config);
    let project = server.spawn_terminal();
    let other = server.dir.path().join("other");
    let claimed = repository(&other);
    let term = server.spawn_terminal_in(&other);
    server.wait_terminal_in_space(&project, &server.space);
    server.wait_terminal_in_space(&term, &claimed);
    Rig {
        server,
        term,
        claimed,
    }
}

fn repository(dir: &Path) -> SpaceId {
    std::fs::create_dir_all(dir.join(".git")).unwrap();
    SpaceId(dir.to_str().unwrap().to_owned())
}

impl Rig {
    /// A caller in the project folder that claims the other folder's terminal.
    fn caller(&self, program: Option<&str>) -> McpCaller {
        McpCaller {
            agent_program: program.map(str::to_owned),
            ..terminal_caller(&self.server, &self.term)
        }
    }

    fn open(&self, program: Option<&str>, era: Era) -> McpWire {
        let wire = McpWire::open(&self.server, self.caller(program), era);
        assert_eq!(wire.space, self.claimed.0);
        wire
    }

    /// The space's events an agent emitted on `topic`.
    fn emitted(&self, space: &SpaceId, topic: &str) -> Vec<BusEvent> {
        self.server
            .events(space, None)
            .events
            .into_iter()
            .filter(|event| event.topic == topic)
            .collect()
    }

    fn panel_file(&self, space: &SpaceId, panel: &str) -> Option<Vec<u8>> {
        self.server
            .store
            .bytes(space, &format!("panels/{panel}/panel.json"))
    }

    fn audit_lines(&self, tool: &str) -> Vec<String> {
        let prefix = format!("mcp {tool} ");
        self.server
            .audit
            .lines()
            .into_iter()
            .filter(|line| line.starts_with(&prefix))
            .collect()
    }

    fn assert_no_line_names_the_session(&self) {
        for line in self.server.audit.lines() {
            assert!(!line.contains(SESSION), "{line}");
        }
    }
}

fn source(terminal: Option<&TermId>) -> EventSource {
    EventSource::Agent {
        terminal: terminal.cloned(),
    }
}

fn session(id: &str) -> Option<AgentSession> {
    Some(AgentSession::OpenCode {
        session: id.to_owned(),
    })
}

/// A `tools/call` whose `_meta` carries `stamp` where OpenCode writes its session.
fn stamped(wire: &mut McpWire, era: Era, stamp: Value, tool: &str, arguments: Value) -> ToolResult {
    let mut meta = match era {
        Era::Legacy => json!({}),
        Era::Modern => modern_meta(),
    };
    meta["ai.opencode/sessionID"] = stamp;
    let params = json!({"name": tool, "arguments": arguments, "_meta": meta});
    wire.send(&json!({"jsonrpc": "2.0", "id": "s-1", "method": "tools/call", "params": params}));
    let reply = wire.recv();
    assert_eq!(reply["id"], "s-1", "{reply}");
    mcp_era::assert_era(era, &reply);
    tool_result(&reply)
}

fn ok(result: ToolResult) -> Value {
    assert!(!result.is_error, "{result:?}");
    result.body
}

fn note(id: &str) -> Value {
    json!({"id": id, "renderer": "markdown", "content": "x", "placement": "main"})
}

fn event(topic: &str) -> Value {
    json!({"topic": topic, "payload": {"n": 1}})
}

#[test]
fn standalone_keeps_its_terminal() {
    let rig = rig();
    let era = Era::Legacy;
    let mut wire = rig.open(Some(STANDALONE), era);
    let call = |wire: &mut McpWire, tool, arguments| {
        ok(stamped(wire, era, json!(SESSION), tool, arguments))
    };

    call(&mut wire, "create_panel", note("own"));
    call(&mut wire, "emit_event", event("agent/own"));

    assert!(rig.panel_file(&rig.claimed, "own").is_some());
    assert!(rig.panel_file(&rig.server.space, "own").is_none());
    let events = rig.emitted(&rig.claimed, "agent/own");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, source(Some(&rig.term)));
    assert_eq!(events[0].emitter, session(SESSION));
    for line in rig.server.audit.lines() {
        assert!(!line.contains("claim="), "{line}");
    }
    rig.assert_no_line_names_the_session();
}

#[test]
fn a_borrowed_terminal_gets_no_credit() {
    let rig = rig();
    let era = Era::Legacy;
    for (turn, program) in BORROWING.into_iter().enumerate() {
        let mut wire = rig.open(program, era);
        let panel = format!("p{turn}");
        let topic = format!("agent/borrowed{turn}");

        ok(stamped(
            &mut wire,
            era,
            json!(SESSION),
            "create_panel",
            note(&panel),
        ));
        let emitted = ok(stamped(
            &mut wire,
            era,
            json!(SESSION),
            "emit_event",
            event(&topic),
        ));
        assert_eq!(emitted["space"], rig.server.space.0, "{program:?}");

        assert!(rig.panel_file(&rig.server.space, &panel).is_some());
        assert!(rig.panel_file(&rig.claimed, &panel).is_none());
        let events = rig.emitted(&rig.server.space, &topic);
        assert_eq!(events.len(), 1, "{program:?}");
        assert_eq!(events[0].source, source(None), "{program:?}");
        assert_eq!(events[0].emitter, session(SESSION));
        assert!(rig.emitted(&rig.claimed, &topic).is_empty());
        for tool in ["create_panel", "emit_event"] {
            let line = rig.audit_lines(tool).pop().unwrap();
            assert!(line.ends_with(" claim=ignored"), "{line}");
        }

        // The channel keeps its terminal for the calls that carry no stamp.
        let topic = format!("agent/unstamped{turn}");
        ok(wire.tool("emit_event", event(&topic)));
        let events = rig.emitted(&rig.claimed, &topic);
        assert_eq!(events.len(), 1, "{program:?}");
        assert_eq!(events[0].source, source(Some(&rig.term)));
        assert_eq!(events[0].emitter, None);
        let line = rig.audit_lines("emit_event").pop().unwrap();
        assert!(!line.contains("claim="), "{line}");
    }
    rig.assert_no_line_names_the_session();
}

#[test]
fn the_folder_space_is_watched() {
    let rig = rig();
    let _wire = rig.open(Some("opencode"), Era::Legacy);
    let space = &rig.server.space;

    // No client opened the folder's space and no call was made. An edit that lands before the
    // first listing is part of it and publishes nothing, so the edits go on until one is
    // published.
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut edit = 0;
    loop {
        edit += 1;
        let file = format!(r#"{{"version":1,"renderer":"markdown","title":"{edit}"}}"#);
        rig.server
            .store
            .write_outside(space, "panels/seen/panel.json", file.into_bytes());
        rig.server
            .store
            .write_outside(space, "panels/seen/content.md", b"x".to_vec());
        std::thread::sleep(Duration::from_millis(20));
        let events = rig.server.events(space, None).events;
        if events.iter().any(|event| event.topic.starts_with("panel.")) {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the folder's space never saw an outside edit: {events:?}"
        );
    }
}

#[test]
fn no_folder_space_is_an_error() {
    let rig = rig();
    let era = Era::Legacy;
    let caller = McpCaller {
        cwd: Some("/nowhere-377".to_owned()),
        ..rig.caller(Some("opencode"))
    };
    let mut wire = McpWire::open(&rig.server, caller, era);
    wire.wait_loaded();
    let before = rig.server.events(&rig.claimed, None).events.len();

    for (tool, arguments) in [
        ("create_panel", note("lost")),
        ("emit_event", event("agent/lost")),
        ("list_panels", json!({})),
    ] {
        let refused = stamped(&mut wire, era, json!(SESSION), tool, arguments);
        assert_eq!(refused.code(), "unknown_space", "{tool}");
    }

    assert!(rig.panel_file(&rig.claimed, "lost").is_none());
    assert_eq!(rig.server.events(&rig.claimed, None).events.len(), before);
    for tool in ["create_panel", "emit_event"] {
        assert_eq!(
            rig.audit_lines(tool),
            [format!(
                "mcp {tool} space=null error=unknown_space claim=ignored"
            )]
        );
    }
    assert!(rig.audit_lines("list_panels").is_empty());
    rig.assert_no_line_names_the_session();
}

#[test]
fn an_ignored_claim_is_not_followed() {
    let rig = rig();
    let era = Era::Legacy;
    let moved = repository(&rig.server.dir.path().join("moved"));
    rig.server.control.set_group(
        &rig.term,
        Some(TermGroup {
            key: "sp1".to_owned(),
            space_name: Some("app".to_owned()),
            tab_name: Some("agent".to_owned()),
        }),
    );
    let mut wire = rig.open(Some("opencode"), era);

    rig.server
        .control
        .set_foreground_cwd(&rig.term, Some(&moved.0));
    rig.server.wait_terminal_in_space(&rig.term, &moved);

    // The channel follows its terminal, as an unstamped call shows.
    ok(wire.tool("emit_event", event("agent/follows")));
    assert_eq!(rig.emitted(&moved, "agent/follows").len(), 1);

    let emitted = ok(stamped(
        &mut wire,
        era,
        json!(SESSION),
        "emit_event",
        event("agent/stays"),
    ));
    assert_eq!(emitted["space"], rig.server.space.0);
    assert_eq!(rig.emitted(&rig.server.space, "agent/stays").len(), 1);
    assert!(rig.emitted(&moved, "agent/stays").is_empty());

    // The stamped call pinned the folder for itself alone.
    ok(wire.tool("emit_event", event("agent/after")));
    assert_eq!(rig.emitted(&moved, "agent/after").len(), 1);
}

/// While the panel lane is held, a newly listed terminal's space isn't enrolled, so only the
/// channel that opens for a caller in it starts the folder's reads and watch.
#[test]
fn the_folder_space_is_enrolled_while_the_panel_lane_is_held() {
    const LOCK: &str = "plugins.lock.json";
    let (server, store) = PanelRig::stalling_with(PanelServerConfig {
        host_trust: Some(Arc::new(FixedHostTrust::new())),
        options: wire_options(),
        ..PanelServerConfig::default()
    });
    let home = server.spawn_terminal();
    server.wait_terminal_in_space(&home, &server.space);

    let blocker = repository(&server.dir.path().join("blocker"));
    let hold = store.stall_list(&blocker, "panels");
    server.spawn_terminal_in(Path::new(&blocker.0));
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "the panel lane never reached the held listing"
    );

    let folder = repository(&server.dir.path().join("folder"));
    let listed = server.spawn_terminal_in(Path::new(&folder.0));
    server.wait_terminal_in_space(&listed, &folder);
    assert_eq!(server.store.read_count(&folder, LOCK), 0);
    assert_eq!(server.store.watch_count(&folder), 0);

    let caller = McpCaller {
        agent_program: Some("opencode".to_owned()),
        cwd: Some(folder.0.clone()),
        ..terminal_caller(&server, &home)
    };
    let wire = McpWire::open(&server, caller, Era::Legacy);
    assert_eq!(wire.space, server.space.0);
    assert!(
        wait_until(ANSWER_WAIT, || server.store.read_count(&folder, LOCK) > 0
            && server.store.watch_count(&folder) > 0),
        "the folder's space wasn't enrolled while the panel lane was held"
    );
    hold.release();
}

/// Once the folder's last terminal is gone and no client watches it, only the channel's stamped
/// calls use it: from the first one, until the channel closes. An agent that stamps nothing never
/// acts there, so its channel uses its terminal's space alone.
#[test]
fn the_folder_space_is_in_use_once_a_stamped_call_acted_there() {
    let era = Era::Legacy;
    let server = PanelServer::start(PanelServerConfig {
        options: wire_options(),
        ..PanelServerConfig::default()
    });
    let project = server.spawn_terminal();
    let other = server.dir.path().join("other");
    let claimed = repository(&other);
    let home = server.spawn_terminal_in(&other);
    server.wait_terminal_in_space(&project, &server.space);
    server.wait_terminal_in_space(&home, &claimed);
    let folder = server.space.clone();
    let inactive = || server.panels.inactive_spaces().unwrap().contains(&folder);

    let caller = McpCaller {
        agent_program: Some("opencode".to_owned()),
        ..terminal_caller(&server, &home)
    };
    let mut wire = McpWire::open(&server, caller, era);
    server.control.lose(&project);
    // Listed after the loss, so the daemon has heard of both.
    let next = server.spawn_terminal_in(&other);
    server.wait_terminal_in_space(&next, &claimed);
    ok(wire.tool("list_panels", json!({})));
    assert!(inactive(), "a channel that never acted there uses it");
    let listed = stamped(&mut wire, era, json!(SESSION), "list_panels", json!({}));
    ok(listed);
    assert!(!inactive(), "a stamped call didn't use the folder's space");
    // An unstamped call acts in the terminal's space, and the folder's stays in use.
    ok(wire.tool("list_panels", json!({})));
    assert!(!inactive(), "the folder's space went out of use");
    drop(wire);
    assert!(
        wait_until(ANSWER_WAIT, inactive),
        "the folder's space stayed in use"
    );
}

#[test]
fn a_stamped_call_acts_on_the_folders_panel_of_a_shared_id() {
    let rig = rig();
    let era = Era::Legacy;
    let mut wire = rig.open(Some("opencode"), era);
    ok(wire.tool("create_panel", note("same")));
    ok(stamped(
        &mut wire,
        era,
        json!(SESSION),
        "create_panel",
        note("same"),
    ));
    let content = |space: &SpaceId| rig.server.store.bytes(space, "panels/same/content.md");
    let claimed = content(&rig.claimed).unwrap();
    let mut call =
        |tool: &str, arguments: Value| stamped(&mut wire, era, json!(SESSION), tool, arguments);

    ok(call(
        "update_panel",
        json!({"panel": "same", "content": "mine"}),
    ));
    assert_eq!(content(&rig.server.space).unwrap(), b"mine");
    assert_eq!(content(&rig.claimed).unwrap(), claimed);

    let status = ok(call("panel_status", json!({"panel": "same"})));
    let listed = ok(call("list_panels", json!({})));
    assert_eq!(listed["space"], rig.server.space.0, "{listed}");
    assert_eq!(listed["panels"].as_array().unwrap().len(), 1, "{listed}");
    assert_eq!(listed["panels"][0]["revision"], status["revision"]);
    assert_eq!(
        call("refresh_panel", json!({"panel": "same"})).code(),
        "not_a_plugin_panel"
    );

    ok(call("remove_panel", json!({"panel": "same"})));
    assert!(rig.panel_file(&rig.server.space, "same").is_none());
    assert!(rig.panel_file(&rig.claimed, "same").is_some());
    // The claimed space still has its panel; the folder, where this refresh acts, doesn't.
    assert_eq!(
        call("refresh_panel", json!({"panel": "same"})).code(),
        "removed"
    );
}

both_eras!(a_stamp_decides_whose_call_it_is);
fn a_stamp_decides_whose_call_it_is(era: Era) {
    let rig = rig();
    for (topic, program, space, terminal) in [
        ("agent/borrowed", "opencode", rig.server.space.clone(), None),
        (
            "agent/own",
            STANDALONE,
            rig.claimed.clone(),
            Some(&rig.term),
        ),
    ] {
        let mut wire = rig.open(Some(program), era);
        ok(stamped(
            &mut wire,
            era,
            json!(SESSION),
            "emit_event",
            event(topic),
        ));
        let events = rig.emitted(&space, topic);
        assert_eq!(events.len(), 1, "{topic}");
        assert_eq!(events[0].source, source(terminal));
        assert_eq!(events[0].emitter, session(SESSION));
        assert!(!events[0].source_json().contains(SESSION));
    }

    // A caller matched by its folder claims nothing: its stamped call is marked, not ignored.
    let caller = McpCaller {
        terminal_id: None,
        ..rig.caller(Some("opencode"))
    };
    let mut wire = McpWire::open(&rig.server, caller, era);
    ok(stamped(
        &mut wire,
        era,
        json!(SESSION),
        "emit_event",
        event("agent/folder"),
    ));
    let events = rig.emitted(&rig.server.space, "agent/folder");
    assert_eq!(events[0].emitter, session(SESSION));
    let line = rig.audit_lines("emit_event").pop().unwrap();
    assert!(!line.contains("claim="), "{line}");
    rig.assert_no_line_names_the_session();
}

both_eras!(a_bad_stamp_counts_as_none);
fn a_bad_stamp_counts_as_none(era: Era) {
    let rig = rig();
    let mut wire = rig.open(Some("opencode"), era);
    let bad = [
        json!(null),
        json!(""),
        json!("a".repeat(129)),
        json!("ses 1"),
        json!("ses/1"),
        json!("s\u{e9}s"),
        json!("ses\n1"),
        json!(7),
        json!([SESSION]),
        json!({"id": SESSION}),
    ];
    for (turn, stamp) in bad.into_iter().enumerate() {
        let topic = format!("agent/bad{turn}");
        ok(stamped(
            &mut wire,
            era,
            stamp.clone(),
            "emit_event",
            event(&topic),
        ));
        let events = rig.emitted(&rig.claimed, &topic);
        assert_eq!(events.len(), 1, "{stamp}");
        assert_eq!(events[0].source, source(Some(&rig.term)), "{stamp}");
        assert_eq!(events[0].emitter, None, "{stamp}");
    }

    let longest = "Z9_-".repeat(32);
    ok(stamped(
        &mut wire,
        era,
        json!(longest),
        "emit_event",
        event("agent/longest"),
    ));
    let events = rig.emitted(&rig.server.space, "agent/longest");
    assert_eq!(events[0].emitter, session(&longest));
}

/// The spellings a JSON value can't hold: a repeated key, and a `_meta` that isn't an object.
/// Each is sent as a legacy request, which may have either.
#[test]
fn a_repeated_or_shapeless_stamp_counts_as_none() {
    let rig = rig();
    let mut wire = rig.open(Some("opencode"), Era::Legacy);
    let key = r#""ai.opencode/sessionID":"ses_1""#;
    for (turn, meta) in [
        format!(r#""_meta":{{{key},{key}}}"#),
        format!(r#""_meta":{{{key}}},"_meta":{{{key}}}"#),
        r#""_meta":["ses_1"]"#.to_owned(),
        r#""_meta":"ses_1""#.to_owned(),
    ]
    .into_iter()
    .enumerate()
    {
        let topic = format!("agent/shape{turn}");
        wire.send_raw(&format!(
            r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":"{topic}","payload":{{}}}},{meta}}}}}"#
        ));
        ok(tool_result(&wire.recv()));
        let events = rig.emitted(&rig.claimed, &topic);
        assert_eq!(events.len(), 1, "{meta}");
        assert_eq!(events[0].emitter, None, "{meta}");
    }
}

/// A modern request reads its `_meta` for the era too, and a stamp written twice there is none.
#[test]
fn a_modern_request_with_a_repeated_stamp_counts_as_none() {
    let rig = rig();
    let mut wire = rig.open(Some("opencode"), Era::Modern);
    let key = r#""ai.opencode/sessionID":"ses_1""#;
    let mut meta = modern_meta().to_string();
    meta.pop();
    wire.send_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":"agent/twice","payload":{{}}}},"_meta":{meta},{key},{key}}}}}}}"#
    ));
    ok(tool_result(&wire.recv()));
    let events = rig.emitted(&rig.claimed, "agent/twice");
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].emitter, None);
}

#[test]
fn a_plugin_topic_remembers_the_stamp_too() {
    let trust = Arc::new(FixedHostTrust::new());
    let manifest = json!({
        "version": 1, "name": "build", "release": "1.0.0",
        "panels": {"card": {"title": "Card", "produces": "combine/log@1", "loader": "card.js"}},
        "events": {"ready": {
            "description": "Ready", "schema": {"type": "object"}, "emitters": ["agent"]
        }}
    });
    trust.install(Scope::Host, &[("plugin.json", &manifest.to_string())]);
    let rig = rig_with(PanelServerConfig {
        host_trust: Some(trust),
        options: wire_options(),
        ..PanelServerConfig::default()
    });
    let era = Era::Legacy;
    let mut wire = rig.open(Some("opencode"), era);
    let topic = "plugin/build/ready";

    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let emitted = stamped(&mut wire, era, json!(SESSION), "emit_event", event(topic));
        if !emitted.is_error {
            break;
        }
        assert!(Instant::now() < deadline, "{emitted:?}");
        std::thread::sleep(Duration::from_millis(10));
    }

    let events = rig.emitted(&rig.server.space, topic);
    assert_eq!(events.len(), 1);
    assert_eq!(events[0].source, source(None));
    assert_eq!(events[0].emitter, session(SESSION));
}

#![cfg(feature = "test-support")]
//! Verified plugin event declarations and agent appends on the daemon's MCP channel.

mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;

use std::sync::Arc;
use std::time::Duration;

use combined::core::EventLimits;
use combined::model::{EventSource, Provenance, Scope, SpaceId, TermGroup};
use combined::ports::StoreError;
use combined::rpc::ServeOptions;
use combined::testing::{wait_until, FixedHostTrust, ANSWER_WAIT};
use mcp_era::Era;
use mcp_support::{cwd_caller, terminal_caller, tool_result, McpWire, ToolResult};
use panel_support::{settled_read_count, PanelRig, PanelServer, PanelServerConfig};
use serde_json::{json, Value};

const TOPIC: &str = "plugin/build/ready";
const LOCK: &str = "plugins.lock.json";

fn ready_schema() -> Value {
    json!({"type":"object", "required":["ok"], "properties":{"ok":{"type":"boolean"}}})
}

fn install(trust: &FixedHostTrust, scope: Scope, release: &str, events: Value) -> String {
    let mut manifest = json!({
        "version": 1,
        "name": "build",
        "release": release,
        "panels": {"card": {"title":"Card", "loader":"loaders/card.js", "produces":"combine/log@1"}}
    });
    if !events.is_null() {
        manifest["events"] = events;
    }
    trust.install(scope, &[("plugin.json", &manifest.to_string())])
}

fn declaration(schema: Value, emitters: &[&str]) -> Value {
    json!({"description":"Build is ready", "schema": schema, "emitters":emitters})
}

fn cwd_wire(server: &PanelServer) -> McpWire {
    McpWire::open(server, cwd_caller(server), Era::Legacy)
}

fn send_emit(wire: &mut McpWire, id: &str, topic: &str, payload: &str) {
    wire.send_raw(&format!(
        r#"{{"jsonrpc":"2.0","id":{},"method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":{},"payload":{payload}}}}}}}"#,
        json!(id), json!(topic)
    ));
}

fn emit(wire: &mut McpWire, topic: &str, payload: &str) -> ToolResult {
    let id = "s-emit";
    send_emit(wire, id, topic, payload);
    let reply = wire.read_until(ANSWER_WAIT, |frame| frame["id"] == id);
    assert_eq!(reply.len(), 1, "{reply:?}");
    tool_result(&reply[0])
}

fn bootstrap_with_panel_watch_held(rebind: bool) {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        Scope::Host,
        "1.0.0",
        json!({"ready": declaration(ready_schema(), &["agent"])}),
    );
    let (server, store) = PanelRig::stalling_with(PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..PanelServerConfig::default()
    });
    let home = rebind.then(|| {
        let terminal = server.spawn_terminal();
        server.control.set_group(
            &terminal,
            Some(TermGroup {
                key: "build-agent".into(),
                space_name: None,
                tab_name: None,
            }),
        );
        let mut wire = McpWire::open(&server, terminal_caller(&server, &terminal), Era::Legacy);
        await_emit_in(&mut wire, &server.space, r#"{"ok":true}"#);
        (wire, terminal)
    });

    let blocker = server.dir.path().join("blocker");
    std::fs::create_dir_all(blocker.join(".git")).unwrap();
    let blocker_id = SpaceId(blocker.to_str().unwrap().into());
    let hold = store.stall_list(&blocker_id, "panels");
    server.spawn_terminal_in(&blocker);
    assert!(
        wait_until(ANSWER_WAIT, || store.entered()),
        "panel lane never reached the held listing"
    );

    // While the panel lane is held, terminal-list changes defer ordinary scheduler
    // enrollment and panel watch setup. Only MCP can start the destination's file work.
    let destination = server.dir.path().join("destination");
    std::fs::create_dir_all(destination.join(".git")).unwrap();
    let space = SpaceId(destination.to_str().unwrap().into());
    let schema = json!({"type":"object","required":["destination"],"properties":{"destination":{"const":true}}});
    let hash = install(
        &trust,
        Scope::Project(space.0.clone()),
        "2.0.0",
        json!({
            "ready": declaration(schema, &["agent"])
        }),
    );
    server.store.write_quiet(
        &space,
        LOCK,
        json!({"version":1,"plugins":{"build":{"release":"2.0.0","hash":hash}}})
            .to_string()
            .into_bytes(),
    );

    assert_eq!(server.store.read_count(&space, LOCK), 0);
    assert_eq!(server.store.watch_count(&space), 0);
    let (mut wire, terminal) = if let Some((wire, terminal)) = home {
        server
            .control
            .set_foreground_cwd(&terminal, destination.to_str());
        server.wait_terminal_in_space(&terminal, &space);
        (wire, terminal)
    } else {
        let terminal = server.spawn_terminal_in(&destination);
        server.wait_terminal_in_space(&terminal, &space);
        assert_eq!(server.store.read_count(&space, LOCK), 0);
        assert_eq!(server.store.watch_count(&space), 0);
        let wire = McpWire::open(&server, terminal_caller(&server, &terminal), Era::Legacy);
        assert_eq!(wire.space, space.0);
        (wire, terminal)
    };
    assert!(
        wait_until(ANSWER_WAIT, || server.store.read_count(&space, LOCK) > 0),
        "MCP did not start the destination's first lock read while the panel lane was held"
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.store.watch_count(&space) > 0),
        "MCP did not start the destination's watch while the panel lane was held"
    );
    assert!(
        wait_until(ANSWER_WAIT, || server.store.read_count(&space, LOCK) >= 2),
        "the first watch did not cause a lock reread"
    );
    assert_eq!(server.store.list_count(&space, "panels"), 0);
    hold.release();

    let raw = r#"{ "destination" : true }"#;
    await_emit_in(&mut wire, &space, raw);
    let events = server.events(&space, None).events;
    let event = events.iter().find(|event| event.topic == TOPIC).unwrap();
    assert_eq!(event.payload, raw);
    assert_eq!(
        event.source,
        EventSource::Agent {
            terminal: Some(terminal)
        }
    );
}

fn await_emit_in(wire: &mut McpWire, space: &SpaceId, raw: &str) {
    assert!(
        wait_until(ANSWER_WAIT, || {
            let result = emit(wire, TOPIC, raw);
            if result.is_error {
                assert!(
                    matches!(result.code(), "unknown_topic" | "space_loading"),
                    "{result:?}"
                );
                return false;
            }
            assert_eq!(result.body["space"], space.0);
            true
        }),
        "the channel never emitted under the accepted lock in {}",
        space.0
    );
}

#[test]
fn mcp_open_starts_lock_and_watch_before_terminal_space_enrollment() {
    bootstrap_with_panel_watch_held(false);
}

#[test]
fn mcp_rebind_starts_lock_and_watch_without_another_channel() {
    bootstrap_with_panel_watch_held(true);
}

#[test]
fn mcp_only_appends_checked_plugin_payload_with_its_exact_bytes() {
    let trust = Arc::new(FixedHostTrust::new());
    let schema = ready_schema();
    install(
        &trust,
        Scope::Host,
        "1.0.0",
        json!({"ready": declaration(schema.clone(), &["agent"])}),
    );
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    settled_read_count(&server.store, &server.space, LOCK, 2);
    let before = server.events(&server.space, None).events;
    let raw = r#"{ "ok" : true, "detail":"\u0061" }"#;
    let reply = emit(&mut wire, TOPIC, raw);
    assert!(!reply.is_error, "{}", reply.body);
    let events = server.events(&server.space, None).events;
    let event = events.last().unwrap();
    assert_eq!(events.len(), before.len() + 1);
    assert_eq!(reply.body["space"], server.space.0);
    assert_eq!(reply.body["cursor"]["seq"], event.seq);
    assert_eq!(event.topic, TOPIC);
    assert_eq!(event.payload, raw);
    assert_eq!(event.source, EventSource::Agent { terminal: None });
    assert_eq!(event.provenance, Provenance::Agent);
    assert_eq!(event.cause, None);
    let digest = combined::core::sha256_hex(&combined::core::canonical_json(&schema));
    assert_eq!(event.schema_digest.unwrap().to_hex(), digest);
    assert!(event.to_json().ends_with(&format!(r#""payload":{raw}}}"#)));
    assert!(!event.to_json().contains(&digest));
    assert_eq!(
        emit(&mut wire, TOPIC, r#"{"ok":"secret"}"#).code(),
        "invalid_payload"
    );
    assert_eq!(server.events(&server.space, None).events, events);
    assert!(!server.audit.lines().join("\n").contains("secret"));
}

#[test]
fn cold_and_overtaken_lock_reads_keep_the_admission_order() {
    let trust = Arc::new(FixedHostTrust::new());
    let declarations = json!({
        "ready": declaration(ready_schema(), &["agent"]),
        "private": declaration(ready_schema(), &["view"]),
    });
    install(&trust, Scope::Host, "1.0.0", declarations);
    let (server, store) = PanelRig::stalling_with(PanelServerConfig {
        host_trust: Some(trust.clone()),
        options: ServeOptions {
            events: EventLimits {
                emit_per_sec: 0,
                emit_burst: 2,
                ..EventLimits::default()
            },
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    let first = store.stall(&server.space, LOCK);
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    assert!(wait_until(ANSWER_WAIT, || store.entered()));
    let raw = r#"{"ok":true}"#;
    let ready = |wire: &mut McpWire| emit(wire, TOPIC, raw);
    let private = |wire: &mut McpWire| emit(wire, "plugin/build/private", raw);
    assert_eq!(ready(&mut wire).code(), "unknown_topic");
    assert_eq!(private(&mut wire).code(), "unknown_topic");
    first.release();
    settled_read_count(&server.store, &server.space, LOCK, 2);
    assert!(!ready(&mut wire).is_error);

    let reread = store.stall(&server.space, LOCK);
    server
        .store
        .write_outside(&server.space, LOCK, b"invalid".to_vec());
    assert!(wait_until(ANSWER_WAIT, || store.entered()));
    assert_eq!(ready(&mut wire).code(), "space_loading");
    assert_eq!(private(&mut wire).code(), "forbidden_topic");
    assert_eq!(
        emit(&mut wire, "plugin/build/absent", raw).code(),
        "unknown_topic"
    );

    let newest = store.stall(&server.space, LOCK);
    let delivered = store.changes_taken(LOCK);
    server.store.notify_outside(&server.space, LOCK);
    assert!(wait_until(ANSWER_WAIT, || store.changes_taken(LOCK) > delivered));
    reread.release();
    assert!(wait_until(ANSWER_WAIT, || store.entered()));
    // The first invalid reply was overtaken. It cannot publish "unusable" or lift the fence.
    assert_eq!(ready(&mut wire).code(), "space_loading");
    assert_eq!(private(&mut wire).code(), "forbidden_topic");
    newest.release();
    assert!(wait_until(ANSWER_WAIT, || {
        let code = ready(&mut wire);
        assert!(code.is_error, "{code:?}");
        code.code() == "unknown_topic"
    }));
    assert_eq!(private(&mut wire).code(), "unknown_topic");

    // The accepted store's fallback copy, not the disagreeing project file, is authoritative.
    let replacement = json!({"replacement":declaration(ready_schema(), &["agent"])});
    let hash = install(&trust, Scope::Host, "2.0.0", replacement);
    server.store.put_fallback(
        &server.space,
        LOCK,
        json!({"version":1,"plugins":{"build":{"release":"2.0.0","hash":hash}}})
            .to_string()
            .into_bytes(),
    );
    server.store.notify_outside(&server.space, LOCK);
    assert!(wait_until(ANSWER_WAIT, || {
        let reply = emit(&mut wire, "plugin/build/replacement", raw);
        if reply.is_error {
            assert!(
                matches!(reply.code(), "unknown_topic" | "space_loading"),
                "{reply:?}"
            );
        }
        !reply.is_error
    }));
    assert_eq!(ready(&mut wire).code(), "unknown_topic");
    assert_eq!(
        emit(&mut wire, "plugin/build/replacement", raw).code(),
        "rate_limited"
    );
    let emitted: Vec<_> = server
        .events(&server.space, None)
        .events
        .into_iter()
        .filter(|event| event.provenance == Provenance::Agent)
        .collect();
    assert_eq!(
        emitted
            .iter()
            .map(|event| event.topic.as_str())
            .collect::<Vec<_>>(),
        [TOPIC, "plugin/build/replacement"]
    );
    assert_eq!(emitted[1].seq, emitted[0].seq + 1);
}

#[test]
fn strict_plugin_refusals_debit_the_channel_without_changing_legacy_json() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        Scope::Host,
        "1.0.0",
        json!({"ready":declaration(ready_schema(), &["agent"])}),
    );
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        options: ServeOptions {
            events: EventLimits {
                emit_per_sec: 0,
                emit_burst: 5,
                ..EventLimits::default()
            },
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    settled_read_count(&server.store, &server.space, LOCK, 2);
    let deep = |arrays: usize| {
        format!(
            r#"{{"ok":true,"nested":{}0{}}}"#,
            "[".repeat(arrays),
            "]".repeat(arrays)
        )
    };
    let duplicate = r#"{"ok":true,"ok":true,"n":1e400}"#;
    for raw in [
        r#"{"ok":true,"ok":true}"#,
        r#"{"ok":true,"secret":1e400}"#,
        &deep(32),
    ] {
        let refused = emit(&mut wire, TOPIC, raw);
        assert_eq!(refused.code(), "invalid_payload");
        assert!(!refused.body.to_string().contains("secret"));
    }
    let depth = deep(31);
    let at_limits = format!(
        "{},\"pad\":\"{}\"}}",
        &depth[..depth.len() - 1],
        "x".repeat(16_384 - depth.len() - 9)
    );
    assert_eq!(at_limits.len(), 16_384);
    assert!(!emit(&mut wire, TOPIC, &at_limits).is_error);
    assert!(!emit(&mut wire, "agent/raw", duplicate).is_error);
    assert_eq!(
        emit(&mut wire, TOPIC, r#"{"ok":false}"#).code(),
        "rate_limited"
    );
    let mut oversize = at_limits.clone();
    oversize.insert(oversize.len() - 2, 'é');
    assert_eq!(
        emit(&mut wire, TOPIC, &oversize).code(),
        "payload_too_large"
    );
    let emitted: Vec<_> = server
        .events(&server.space, None)
        .events
        .into_iter()
        .filter(|event| event.provenance == Provenance::Agent)
        .collect();
    assert_eq!(
        emitted
            .iter()
            .map(|event| event.payload.as_str())
            .collect::<Vec<_>>(),
        [at_limits.as_str(), duplicate]
    );
    assert_eq!(emitted[1].seq, emitted[0].seq + 1);
    assert_eq!(emitted[1].schema_digest, None);
}

#[test]
fn a_recovered_watch_rereads_the_lock_and_typed_appends_obey_the_space_budget() {
    let trust = Arc::new(FixedHostTrust::new());
    install(
        &trust,
        Scope::Host,
        "1.0.0",
        json!({"ready":declaration(ready_schema(), &["agent"])}),
    );
    let server = PanelServer::start(PanelServerConfig {
        host_trust: Some(trust),
        options: ServeOptions {
            watch_retry: Duration::from_millis(25),
            events: EventLimits {
                appends_per_sec: 0,
                append_burst: 0,
                ..EventLimits::default()
            },
            ..ServeOptions::default()
        },
        ..PanelServerConfig::default()
    });
    server.store.fail_watch(
        &server.space,
        Some(StoreError::Unavailable("watch offline".to_owned())),
    );
    server.spawn_terminal();
    let mut wire = cwd_wire(&server);
    settled_read_count(&server.store, &server.space, LOCK, 1);
    let before = server.events(&server.space, None).events;
    for topic in [TOPIC, "agent/x"] {
        let reply = emit(&mut wire, topic, r#"{"ok":true}"#);
        assert_eq!(reply.code(), "rate_limited");
        assert!(reply.body["error"]["message"]
            .as_str()
            .unwrap()
            .starts_with("the space's events"));
    }
    assert_eq!(server.events(&server.space, None).events, before);

    server
        .store
        .write_quiet(&server.space, LOCK, b"invalid".to_vec());
    server.store.fail_watch(&server.space, None);
    settled_read_count(&server.store, &server.space, LOCK, 2);
    assert_eq!(
        emit(&mut wire, TOPIC, r#"{"ok":true}"#).code(),
        "unknown_topic"
    );
    assert_eq!(server.events(&server.space, None).events, before);
}

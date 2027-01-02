//! `emit_event`, `list_event_topics`, `subscribe_events` and `unsubscribe_events` over a scripted
//! panel API and a recording audit: the arguments, the refusals and their fixed messages, the
//! audit lines, the stamps and the 768 KiB cap on the topic list.

use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[macro_use]
mod mcp_era;
#[cfg(feature = "test-support")]
mod daemon_support;
#[cfg(feature = "test-support")]
mod mcp_support;
#[cfg(feature = "test-support")]
mod panel_support;

use combine_protocol::{HostId, SubscriptionDelivery, TermId};
use combined::core::{
    events_refusal, format_rfc3339_ms, topic_list, unknown_session_refusal, AppendTime, BuiltIn,
    BuiltInNote, CallSource, CallerMatch, EmitRefusal, EventBus, EventLimits, EventPoll, EventType,
    IdSource, ListenedTopic, Listeners, PanelApiError, PatternRefusal, ResolvedCaller,
    SubscribeNote, SubscribeRefusal, Subscribed, TopicList, TriggerRejection, BUILT_IN_TOPICS,
    BUILT_IN_TYPES, CTX_TYPES,
};
use combined::mcp_server::{McpAudit, McpOptions, McpServer, PanelApi};
use combined::model::{EventCursor, Millis, SpaceId};
use mcp_era::{assert_era, params_in, Era};
use serde_json::{json, Value};

#[cfg(feature = "test-support")]
mod framed {
    use super::*;
    use combined::model::{AgentState, AgentStatus, EventSource, Provenance, Scope, TermGroup};
    use combined::rpc::ServeOptions;
    use combined::testing::{
        wait_until, FakeConfig, FixedHostTrust, HeldLoaderEngine, PanelServer, PanelServerConfig,
        ANSWER_WAIT,
    };
    use mcp_support::{cwd_caller, terminal_caller, wire_options, McpWire};
    use panel_support::{settled_read_count, PanelRig};

    const PLUGIN: &str = "plugin/build/ready";
    const AGENT: &str = "agent/ready";
    const PAYLOAD: &str = r#"{ "k" : "\u0061-CANCEL-SECRET" }"#;
    const LOCK: &str = "plugins.lock.json";
    const CHANGED: &str = "notifications/events/list_changed";

    fn install(
        trust: &FixedHostTrust,
        scope: Scope,
        name: &str,
        release: &str,
        events: Value,
    ) -> String {
        trust.install(scope, &[("plugin.json", &json!({
            "version": 1,
            "name": name,
            "release": release,
            "panels": {"card": {"title": "Build", "produces": "combine/log@1", "loader": "card.js"}},
            "events": events
        }).to_string())])
    }

    fn install_ready(trust: &FixedHostTrust, scope: Scope, release: &str, schema: Value) -> String {
        install(
            trust,
            scope,
            "build",
            release,
            json!({
                "ready": {"description": "Build is ready", "schema": schema, "emitters": ["agent"]}
            }),
        )
    }

    fn expect_idle_change(wire: &McpWire) {
        assert_eq!(
            wire.recv_within(ANSWER_WAIT),
            Some(json!({"jsonrpc": "2.0", "method": CHANGED})),
            "the idle channel must receive one bare catalogue change"
        );
    }

    #[test]
    fn first_modern_request_before_first_lock_read_enrolls_an_idle_channel() {
        let trust = Arc::new(FixedHostTrust::new());
        install_ready(&trust, Scope::Host, "1.0.0", json!({"type": "object"}));
        let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        let first = store.stall(&rig.space, LOCK);
        rig.spawn_terminal();
        let mut wire = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        assert!(wait_until(ANSWER_WAIT, || store.entered()));
        let cold = wire.call("events/list", json!({}));
        let names = cold["result"]["events"].as_array().unwrap();
        assert!(names.iter().all(|event| event["name"] != PLUGIN));

        // No more requests are needed to flush either accepted change.
        first.release();
        expect_idle_change(&wire);
        trust.uninstall(&Scope::Host, "build");
        expect_idle_change(&wire);
    }

    #[test]
    fn first_modern_request_after_held_lock_read_uses_accepted_baseline() {
        let trust = Arc::new(FixedHostTrust::new());
        let schema = json!({"type": "object", "properties": {"n": {"type": "integer"}}});
        install_ready(&trust, Scope::Host, "1.0.0", schema.clone());
        let (rig, store) = PanelRig::stalling_with(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        let first = store.stall(&rig.space, LOCK);
        rig.spawn_terminal();
        let mut modern = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        let mut legacy = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
        assert!(wait_until(ANSWER_WAIT, || store.entered()));
        first.release();
        let reads = settled_read_count(&rig.store, &rig.space, LOCK, 2);
        let visible = legacy.tool("list_event_topics", json!({}));
        assert!(names(&visible.body).contains(&PLUGIN));

        let first = modern.call("events/list", json!({}));
        assert_eq!(
            first["result"]["events"][BUILT_IN_TOPICS.len()]["name"],
            PLUGIN
        );
        assert!(modern.barrier().is_empty(), "no initial notice");

        // Pin the replacement, then emit through it to confirm the verified snapshot and
        // lock result are both accepted. A new release/hash alone isn't a catalogue change.
        let hash = install_ready(&trust, Scope::Host, "1.1.0", schema);
        rig.store.write_outside(
            &rig.space,
            LOCK,
            json!({"version":1,"plugins":{"build":{"release":"1.1.0","hash":hash}}})
                .to_string()
                .into_bytes(),
        );
        settled_read_count(&rig.store, &rig.space, LOCK, reads + 1);
        assert!(
            !legacy
                .tool("emit_event", json!({"topic":PLUGIN,"payload":{"n":1}}))
                .is_error
        );
        assert!(
            modern.barrier().is_empty(),
            "equivalent accepted declaration"
        );
        trust.uninstall(&Scope::Host, "build");
        expect_idle_change(&modern);
        assert!(legacy.barrier().is_empty(), "legacy calls never enrolled");
    }

    #[test]
    fn invalid_modern_messages_and_legacy_requests_do_not_enroll() {
        let trust = Arc::new(FixedHostTrust::new());
        let rig = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        rig.spawn_terminal();
        let mut unqualified = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
        let mut witness = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        settled_read_count(&rig.store, &rig.space, LOCK, 2);
        assert_eq!(
            witness.call("unknown/method", json!({}))["error"]["code"],
            -32601
        );

        let metadata = mcp_era::modern_meta();
        unqualified
            .send(&json!({"jsonrpc":"2.0","method":"events/list","params":{"_meta":metadata}}));
        unqualified.send(
            &json!({"jsonrpc":"2.0","id":"s-client","result":{},"params":{"_meta":metadata}}),
        );
        for (id, version, meta, expected) in [
            (json!(false), "2.0", metadata.clone(), -32600),
            (json!("s-protocol"), "1.0", metadata.clone(), -32600),
            (
                json!("s-meta"),
                "2.0",
                json!({"io.modelcontextprotocol/protocolVersion":"2026-07-28"}),
                -32602,
            ),
        ] {
            unqualified.send(
                &json!({"jsonrpc":version,"method":"events/list","id":id,"params":{"_meta":meta}}),
            );
            assert_eq!(unqualified.recv()["error"]["code"], expected);
        }
        for member in ["result", "error"] {
            unqualified.send(&json!({
                "jsonrpc":"2.0", "id":"s-mixed", "method":"events/list",
                "params":{"_meta":metadata}, (member):null
            }));
            let refusal = unqualified.recv();
            assert_eq!(refusal["id"], "s-mixed");
            assert_eq!(refusal["error"]["code"], -32600, "modern {member}:null");

            unqualified.send(&json!({"jsonrpc":"2.0","id":"s-methodless",(member):null}));
            let refusal = unqualified.recv();
            assert_eq!(refusal["id"], "s-methodless");
            assert_eq!(refusal["error"]["code"], -32600);

            unqualified
                .send(&json!({"jsonrpc":"2.0","id":"s-legacy","method":"ping",(member):null}));
            let legacy = unqualified.recv();
            assert_eq!(legacy["id"], "s-legacy");
            assert_eq!(legacy["result"], json!({}));
        }
        assert!(unqualified.barrier().is_empty());
        install_ready(&trust, Scope::Host, "1.0.0", json!({"type":"object"}));
        expect_idle_change(&witness);
        assert!(
            unqualified.barrier().is_empty(),
            "no invalid message qualified the channel"
        );
        assert!(unqualified.call("tools/list", json!({}))["result"]
            .get("resultType")
            .is_none());
    }

    #[test]
    fn live_terminal_move_notifies_but_a_started_list_and_cwd_stay_pinned() {
        let trust = Arc::new(FixedHostTrust::new());
        let home = json!({"type":"object","properties":{"home":{"const":true}}});
        install_ready(&trust, Scope::Host, "1.0.0", home.clone());
        let rig = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        let away = rig.dir.path().join("away");
        std::fs::create_dir_all(away.join(".git")).unwrap();
        let destination = json!({"type":"object","properties":{"away":{"const":true}}});
        install_ready(
            &trust,
            Scope::Project(away.to_str().unwrap().into()),
            "2.0.0",
            destination.clone(),
        );
        rig.spawn_terminal_in(&away);
        let terminal = rig.spawn_terminal();
        rig.control.set_group(
            &terminal,
            Some(TermGroup {
                key: "moving-catalogue".to_owned(),
                space_name: None,
                tab_name: None,
            }),
        );
        let mut moving = McpWire::open(&rig, terminal_caller(&rig, &terminal), Era::Modern);
        let mut cwd = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        settled_read_count(&rig.store, &SpaceId(away.to_str().unwrap().into()), LOCK, 2);
        settled_read_count(&rig.store, &rig.space, LOCK, 2);
        let schema = |reply: Value| {
            reply["result"]["events"][BUILT_IN_TOPICS.len()]["payloadSchema"].clone()
        };
        assert_eq!(schema(cwd.call("events/list", json!({}))), home);
        assert_eq!(schema(moving.call("events/list", json!({}))), home);

        let (entered, release) = rig.panels.hold_mcp_handoff().unwrap();
        moving.send_with_id(json!("s-pinned"), "events/list", json!({}));
        entered.recv_timeout(ANSWER_WAIT).unwrap();
        rig.control.set_foreground_cwd(&terminal, away.to_str());
        expect_idle_change(&moving);
        drop(release);
        let reply = moving.recv();
        assert_eq!(reply["id"], "s-pinned");
        assert_eq!(schema(reply), home);
        assert_eq!(schema(moving.call("events/list", json!({}))), destination);
        assert!(cwd.barrier().is_empty(), "cwd must not follow the terminal");
        assert_eq!(schema(cwd.call("events/list", json!({}))), home);

        // Move during the first modern request, before its enrollment gets to the loop.
        // Its reply still describes away, but its notification baseline is already home.
        let mut first = McpWire::open(&rig, terminal_caller(&rig, &terminal), Era::Modern);
        let (entered, release) = rig.panels.hold_mcp_handoff().unwrap();
        first.send_with_id(json!("s-first-pinned"), "events/list", json!({}));
        entered.recv_timeout(ANSWER_WAIT).unwrap();
        rig.control
            .set_foreground_cwd(&terminal, Some(&rig.space.0));
        expect_idle_change(&moving);
        drop(release);
        let reply = first.recv();
        assert_eq!(reply["id"], "s-first-pinned");
        assert_eq!(schema(reply), destination);
        assert!(
            first.barrier().is_empty(),
            "the enrollment uses the live binding"
        );
        assert_eq!(schema(first.call("events/list", json!({}))), home);
    }

    fn emit_raw(wire: &mut McpWire, topic: &str, payload: &str) -> Value {
        wire.send_raw(&format!(r#"{{"jsonrpc":"2.0","id":"s-produce","method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":{},"payload":{payload}}}}}}}"#, json!(topic)));
        let reply = wire.recv();
        assert_eq!(reply["id"], "s-produce");
        let produced = mcp_support::tool_result(&reply);
        assert!(!produced.is_error, "{produced:?}");
        produced.body
    }

    #[test]
    fn plugin_poll_skips_replaced_schemas_and_can_explicitly_read_restored_history() {
        let trust = Arc::new(FixedHostTrust::new());
        let a = json!({"type":"object","required":["n"],"properties":{"n":{"type":"integer"}}});
        let b = json!({"type":"object","required":["s"],"properties":{"s":{"type":"string"}}});
        install_ready(&trust, Scope::Host, "1.0.0", a.clone());
        let rig = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        rig.spawn_terminal();
        let mut producer = McpWire::open(&rig, cwd_caller(&rig), Era::Legacy);
        let mut reader = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        settled_read_count(&rig.store, &rig.space, LOCK, 2);
        assert_eq!(
            producer.call("events/poll", json!({"name":PLUGIN}))["error"]["code"],
            -32601
        );
        let initial = reader.call("events/poll", json!({"name":PLUGIN,"input":null}));
        let cursor = initial["result"]["cursor"].as_str().unwrap();
        let old_raw = "{\n  \"n\" : 7,\r\n  \"text\" : \"\\u0061\"\n}";
        let old = emit_raw(&mut producer, PLUGIN, old_raw);
        install_ready(&trust, Scope::Host, "1.1.0", b);
        expect_idle_change(&reader);
        let newer = emit_raw(&mut producer, PLUGIN, r#"{"s":"new"}"#);
        let poll = reader.call(
            "events/poll",
            json!({"name":PLUGIN,"input":{"ignored":true},"cursor":cursor,"maxEvents":1}),
        );
        let result = &poll["result"];
        assert_eq!(result["events"].as_array().unwrap().len(), 1);
        assert_eq!(result["events"][0]["data"], json!({"s":"new"}));
        assert_eq!(result["hasMore"], false);
        assert_eq!(result["truncated"], false);

        trust.uninstall(&Scope::Host, "build");
        expect_idle_change(&reader);
        for method in ["events/poll", "events/stream"] {
            for params in [
                json!({"name":PLUGIN,"cursor":cursor}),
                json!({"name":PLUGIN,"input":[],"cursor":"no"}),
            ] {
                let refused = reader.call(method, params);
                assert_eq!(refused["error"]["code"], -32023);
                assert_eq!(refused["error"]["data"], json!({"kind":"event"}));
            }
        }
        install_ready(&trust, Scope::Host, "1.2.0", a);
        expect_idle_change(&reader);
        reader.send_with_id(
            json!("s-restored"),
            "events/poll",
            json!({"name":PLUGIN,"cursor":cursor,"maxEvents":1}),
        );
        let text = reader.recv_raw();
        assert!(text.contains(&format!(r#""data":{old_raw}"#)));
        let restored: Value = serde_json::from_str(&text).unwrap();
        let result = &restored["result"];
        let first = &result["events"][0];
        assert_eq!(first["name"], PLUGIN);
        assert_eq!(
            first["eventId"],
            format!("{}:{}", old["cursor"]["epoch"], old["cursor"]["seq"])
        );
        assert_eq!(
            first["_meta"]["com.squashmerge.combine/event"],
            json!({"source":{"type":"agent","terminal":null},"provenance":"agent"})
        );
        assert_eq!(result["events"].as_array().unwrap().len(), 1);
        assert_eq!(
            result["cursor"],
            format!("{}.{}", newer["cursor"]["epoch"], newer["cursor"]["seq"])
        );
        assert_eq!(
            result["hasMore"], false,
            "the incompatible tail is consumed, not more output"
        );
        assert_eq!(result["truncated"], false);
        let continued = reader.call(
            "events/poll",
            json!({"name":PLUGIN,"cursor":result["cursor"]}),
        );
        assert_eq!(continued["result"]["events"], json!([]));
    }

    fn large_events() -> Value {
        let schema = json!({
            "type":"object",
            "properties":{"escaped":{"const":"\\\"".repeat(3_900)}},
        });
        Value::Object((0..4).map(|index| (format!("event{index}"), json!({
            "description":"Large declared event", "schema":schema, "emitters":["loader","agent"],
        }))).collect())
    }

    fn install_large_catalogue(trust: &FixedHostTrust) -> Vec<String> {
        (0..13)
            .flat_map(|index| {
                let plugin = format!("catalogue{index:02}");
                install(trust, Scope::Host, &plugin, "1.0.0", large_events());
                (0..4).map(move |event| format!("plugin/{plugin}/event{event}"))
            })
            .collect()
    }

    fn raw_page(wire: &mut McpWire, cursor: Value) -> (usize, Value) {
        wire.send_with_id(
            json!(1),
            "events/list",
            json!({"cursor": cursor, "ignored": "anything"}),
        );
        let text = wire.recv_raw();
        let result = result_text(&text);
        let page = serde_json::from_str(result).unwrap();
        (result.len(), page)
    }

    #[test]
    fn framed_event_catalogue_pages_at_encoded_cap_and_binds_canonical_cursor() {
        let trust = Arc::new(FixedHostTrust::new());
        let expected = install_large_catalogue(&trust);
        let rig = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            options: wire_options(),
            ..PanelServerConfig::default()
        });
        rig.spawn_terminal();
        let mut home = McpWire::open(&rig, cwd_caller(&rig), Era::Modern);
        let away_path = rig.dir.path().join("other");
        std::fs::create_dir_all(away_path.join(".git")).unwrap();
        rig.spawn_terminal_in(&away_path);
        let away = SpaceId(away_path.to_str().unwrap().into());
        let mut another = McpWire::open(
            &rig,
            combine_protocol::McpCaller {
                cwd: Some(away.0.clone()),
                ..cwd_caller(&rig)
            },
            Era::Modern,
        );
        settled_read_count(&rig.store, &rig.space, LOCK, 2);
        settled_read_count(&rig.store, &away, LOCK, 2);

        let (first_bytes, first) = raw_page(&mut home, Value::Null);
        assert!(first_bytes < CAP);
        assert_eq!(first["resultType"], "complete");
        assert_eq!(
            first["_meta"]["io.modelcontextprotocol/serverInfo"]["name"],
            "combine"
        );
        assert!(first.get("ttlMs").is_none() && first.get("cacheScope").is_none());
        let rows = first["events"].as_array().unwrap();
        let next = first["nextCursor"].as_str().unwrap();
        let parts: Vec<_> = next.split('.').collect();
        assert_eq!(parts[0], "e4");
        assert_eq!(parts[1], combined::core::sha256_hex(&rig.space.0));
        assert_eq!(parts[2].len(), 64);
        assert!(parts[2]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
        assert_eq!(parts[3], rows.len().to_string());
        assert!(next.len() <= 160);
        let (last_bytes, last) = raw_page(&mut home, json!(next));
        assert!(last_bytes < CAP);
        assert!(last.get("nextCursor").is_none());
        let rest = last["events"].as_array().unwrap();
        assert!(rest.len() > 1);
        assert!(first_bytes + 1 + serde_json::to_string(&rest[0]).unwrap().len() >= CAP);
        let actual: Vec<_> = rows
            .iter()
            .chain(rest)
            .map(|row| row["name"].as_str().unwrap())
            .collect();
        assert!(actual[..BUILT_IN_TOPICS.len()]
            .iter()
            .copied()
            .eq(BUILT_IN_TOPICS.iter().map(|row| row.topic)));
        assert_eq!(&actual[BUILT_IN_TOPICS.len()..actual.len() - 1], expected);
        assert_eq!(actual.last(), Some(&"space.agent_events"));
        let plugin = &rows[BUILT_IN_TOPICS.len()];
        assert_eq!(plugin["delivery"], json!(["poll", "push"]));
        assert_eq!(
            plugin["inputSchema"],
            json!({"type":"object","properties":{}})
        );
        assert_eq!(plugin["payloadSchema"], large_events()["event0"]["schema"]);
        assert_eq!(
            another.call("events/list", json!({"cursor":next}))["error"]["code"],
            -32602
        );

        let prefix = next.rsplit_once('.').unwrap().0;
        for cursor in [
            json!(true),
            json!("1.2"),
            json!("x".repeat(161)),
            json!(format!("{prefix}.0")),
            json!(format!("{prefix}.0{}", rows.len())),
            json!(format!("{prefix}.{}", actual.len())),
            json!(next.to_uppercase()),
        ] {
            let reply = home.call("events/list", json!({"cursor":cursor}));
            assert_eq!(reply["error"]["code"], -32602);
        }
        home.send_raw(&request_in(
            Era::Modern,
            800,
            "events/list",
            &format!(r#"{{"cursor":null,"cursor":{}}}"#, json!(next)),
        ));
        assert_eq!(home.recv()["error"]["code"], -32602);

        // A freshly verified release with the same canonical catalogue preserves the cursor.
        install(&trust, Scope::Host, "catalogue00", "1.1.0", large_events());
        assert_eq!(raw_page(&mut home, json!(next)).1, last);
        trust.uninstall(&Scope::Host, "catalogue00");
        expect_idle_change(&home);
        assert_eq!(
            home.call("events/list", json!({"cursor":next}))["error"]["code"],
            -32602
        );
        assert_eq!(
            home.call("events/list", json!({}))["result"]["events"][BUILT_IN_TOPICS.len()]["name"],
            "plugin/catalogue01/event0"
        );
    }

    #[test]
    fn framed_topic_tool_drops_exact_agent_rows_before_plugin_rows_in_each_era() {
        let trust = Arc::new(FixedHostTrust::new());
        install_ready(&trust, Scope::Host, "1.0.0", json!({"type":"object"}));
        let mut backend = FakeConfig::default();
        backend.capabilities.agent_state = true;
        backend.capabilities.prompt_delivery = true;
        let rig = PanelServer::start_with_backend(
            PanelServerConfig {
                host_trust: Some(trust.clone()),
                options: ServeOptions {
                    extra_verified_apps: vec!["combinetest".into()],
                    write_timeout: std::time::Duration::from_secs(30),
                    ..wire_options()
                },
                ..PanelServerConfig::default()
            },
            backend,
        );
        let terminal = rig.spawn_terminal();
        let mut subscriber = McpWire::open(&rig, terminal_caller(&rig, &terminal), Era::Legacy);
        rig.control.set_agent(
            &terminal,
            Some(AgentStatus {
                app: Some("combinetest".into()),
                ..AgentStatus::new(AgentState::Idle)
            }),
        );
        rig.wait_events(&rig.space, |events| {
            events.iter().any(|event| event.topic == "agent.status")
        });
        settled_read_count(&rig.store, &rig.space, LOCK, 2);
        let agent_topics = ["agent/overflow-a", "agent/overflow-z"];
        let subscribed = subscriber.tool("subscribe_events", json!({"topics":agent_topics}));
        assert!(!subscribed.is_error, "{subscribed:?}");

        // Prove these exact subscriptions actually contribute rows to this space's listing
        // in both eras, before increasing the size of the same catalogue.
        for era in [Era::Legacy, Era::Modern] {
            let mut wire = McpWire::open(&rig, cwd_caller(&rig), era);
            let listed = wire
                .tool("list_event_topics", json!({"typescript":true}))
                .body;
            assert_eq!(listed["truncated"], false);
            let tail = &listed["topics"].as_array().unwrap()[BUILT_IN_TOPICS.len()..];
            assert_eq!(
                names(&listed)[BUILT_IN_TOPICS.len()..],
                [PLUGIN, agent_topics[0], agent_topics[1]]
            );
            for row in &tail[1..] {
                assert_eq!(
                    row["listeners"]["agents"],
                    json!([subscribed.body["terminal"]])
                );
            }
            let types = listed["types"].as_str().unwrap();
            for name in agent_topics {
                assert!(types.contains(&format!(r#""{name}": unknown;"#)));
            }
        }

        let mut expected = vec![PLUGIN.to_owned()];
        expected.extend(install_large_catalogue(&trust));
        let late = expected.last().unwrap();
        assert!(
            wait_until(ANSWER_WAIT, || {
                let result = subscriber.tool("emit_event", json!({"topic":late,"payload":{}}));
                if result.is_error {
                    assert!(
                        matches!(result.code(), "unknown_topic" | "space_loading"),
                        "{result:?}"
                    );
                }
                !result.is_error
            }),
            "the last install never became writable"
        );

        for era in [Era::Legacy, Era::Modern] {
            use combine_protocol::{ClientMessage, DaemonMessage, JsonRpcMessage, Mcp};
            use combined::core::TYPES_END;

            let mut client = McpWire::open(&rig, cwd_caller(&rig), era).into_client();
            let mut without_types = 0;
            for typescript in [false, true] {
                let params =
                    json!({"name":"list_event_topics","arguments":{"typescript":typescript}});
                let message =
                    JsonRpcMessage::new(request_in(era, 1, "tools/call", &params.to_string()))
                        .unwrap();
                client.send(&ClientMessage::Mcp(Mcp { message }));
                let DaemonMessage::Mcp(reply) = client.recv_waiting(ANSWER_WAIT) else {
                    panic!("expected the encoded tool result");
                };
                let text = reply.message.as_str();
                let bytes = result_text(text).len();
                assert!((CAP - 80_000..CAP).contains(&bytes), "{era:?}: {bytes}");
                let reply = serde_json::from_str(text).unwrap();
                assert_era(era, &reply);
                let list = mcp_support::tool_result(&reply);
                assert_eq!(list.body["truncated"], true);
                let names = names(&list.body);
                assert!(names[..BUILT_IN_TOPICS.len()]
                    .iter()
                    .copied()
                    .eq(BUILT_IN_TOPICS.iter().map(|topic| topic.topic)));
                assert!(
                    !names.iter().any(|name| agent_topics.contains(name)),
                    "{era:?}, typescript={typescript}: agent rows must go before plugin rows"
                );
                let plugin_names = &names[BUILT_IN_TOPICS.len()..];
                assert_eq!(plugin_names, &expected[..plugin_names.len()]);
                assert!(plugin_names.len() < expected.len());
                if !typescript {
                    without_types = plugin_names.len();
                    assert!(list.body.get("types").is_none());
                } else {
                    assert!(plugin_names.len() < without_types);
                    let types = list.body["types"].as_str().unwrap();
                    let (topics, context) = types
                        .strip_prefix(BUILT_IN_TYPES)
                        .unwrap()
                        .split_once(TYPES_END)
                        .unwrap();
                    let declared_names: Vec<_> = topics
                        .lines()
                        .map(|line| {
                            line.trim_start()
                                .split_once(": ")
                                .unwrap()
                                .0
                                .trim_matches('"')
                        })
                        .collect();
                    assert_eq!(
                        declared_names, plugin_names,
                        "payload types match the retained rows only"
                    );
                    let loader_topics = context
                        .strip_prefix("export interface LoaderTopics {\n")
                        .unwrap()
                        .split_once("}\n")
                        .unwrap()
                        .0;
                    assert_eq!(
                        loader_topics,
                        plugin_names[1..]
                            .iter()
                            .map(|name| { format!("  \"{name}\": Topics[\"{name}\"];\n") })
                            .collect::<String>()
                    );
                    assert!(context.ends_with(CTX_TYPES));
                }
            }
        }
    }

    fn server() -> PanelServer {
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(
            Scope::Host,
            &[("plugin.json", r#"{
                "version":1, "name":"build", "release":"1.0.0",
                "panels":{"card":{"title":"Build","produces":"combine/log@1","loader":"card.js"}},
                "events":{
                    "ready":{"description":"Build is ready","schema":{"type":"object"},"emitters":["agent"]},
                    "private":{"description":"Internal","schema":{"type":"object"},"emitters":["view"]}
                }
            }"#)],
        );
        PanelServer::start(PanelServerConfig {
            host_trust: Some(trust),
            options: ServeOptions {
                events: EventLimits {
                    emit_per_sec: 0,
                    ..EventLimits::default()
                },
                ..wire_options()
            },
            ..PanelServerConfig::default()
        })
    }

    fn emit_audits(server: &PanelServer) -> Vec<String> {
        server
            .audit
            .lines()
            .into_iter()
            .filter(|line| line.starts_with("mcp emit_event "))
            .collect()
    }

    fn cancellation(topic: &str, running: bool) {
        let server = server();
        let terminal = server.spawn_terminal();
        let mut wire = McpWire::open(&server, terminal_caller(&server, &terminal), Era::Legacy);
        settled_read_count(&server.store, &server.space, "plugins.lock.json", 2);

        let id = json!("s-cancel");
        let preceding = json!("s-preceding");
        let (entered, release) = server.panels.hold_mcp_handoff().unwrap();
        if !running {
            wire.send_call_with_id(preceding.clone(), "list_event_topics", json!({}));
            entered
                .recv_timeout(ANSWER_WAIT)
                .expect("preceding tool reached its handoff");
        }
        wire.send_raw(&format!(
            r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"emit_event","arguments":{{"topic":{},"payload":{PAYLOAD}}}}}}}"#,
            json!(topic)
        ));
        if running {
            entered
                .recv_timeout(ANSWER_WAIT)
                .expect("emit reached its handoff");
        }
        wire.sync(); // The emit was offered while the thread was held.
        wire.cancel(id);
        wire.sync(); // The cancellation mark/removal is in force before the handoff proceeds.
        drop(release);
        let drained = wire.barrier();
        if running {
            assert!(drained.is_empty(), "{drained:?}");
        } else {
            assert_eq!(drained.len(), 1, "{drained:?}");
            assert_eq!(drained[0]["id"], preceding);
        }

        // Read independently of the emitter's MCP session and its self-filter.
        let events: Vec<_> = server
            .events(&server.space, None)
            .events
            .into_iter()
            .filter(|event| event.topic == topic)
            .collect();
        let audits = emit_audits(&server);
        assert_eq!(events.len(), usize::from(running), "{events:?}");
        assert_eq!(audits.len(), usize::from(running), "{audits:?}");
        if running {
            let event = &events[0];
            assert_eq!(event.payload, PAYLOAD);
            assert_eq!(
                event.source,
                EventSource::Agent {
                    terminal: Some(terminal)
                }
            );
            assert_eq!(event.provenance, Provenance::Agent);
            assert_eq!(event.cause, None);
            assert!(audits[0].ends_with(&format!("topic={} seq={}", json!(topic), event.seq)));
            assert!(!audits[0].contains("CANCEL-SECRET"));
        }
        for n in 0..20 - usize::from(running) {
            let topic = if n.is_multiple_of(2) { AGENT } else { PLUGIN };
            let probe = wire.tool("emit_event", json!({"topic":topic,"payload":{}}));
            assert!(!probe.is_error, "probe {n}: {probe:?}");
        }
        assert_eq!(
            wire.tool("emit_event", json!({"topic":topic,"payload":{}}))
                .code(),
            "rate_limited"
        );
    }

    #[test]
    fn queued_agent_emit_is_cancelled_without_effects() {
        cancellation(AGENT, false);
    }

    #[test]
    fn queued_plugin_emit_is_cancelled_without_effects() {
        cancellation(PLUGIN, false);
    }

    #[test]
    fn started_agent_emit_is_cancelled_only_at_reply() {
        cancellation(AGENT, true);
    }

    #[test]
    fn started_plugin_emit_is_cancelled_only_at_reply() {
        cancellation(PLUGIN, true);
    }

    #[test]
    fn both_topic_classes_share_one_budget_after_a_terminal_move() {
        let server = server();
        let terminal = server.spawn_terminal();
        server.control.set_group(
            &terminal,
            Some(TermGroup {
                key: "build".to_owned(),
                space_name: None,
                tab_name: None,
            }),
        );
        let mut wire = McpWire::open(&server, terminal_caller(&server, &terminal), Era::Legacy);
        let mut cwd = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
        settled_read_count(&server.store, &server.space, "plugins.lock.json", 2);
        let call = |wire: &mut McpWire, topic, data| {
            wire.tool("emit_event", json!({"topic":topic, "payload":data}))
        };
        for n in 0_usize..17 {
            let topic = if n.is_multiple_of(2) { AGENT } else { PLUGIN };
            let result = call(&mut wire, topic, json!({"n":n}));
            assert!(!result.is_error, "{result:?}");
        }
        let (entered, release) = server.panels.hold_mcp_handoff().unwrap();
        let held = wire.send_call(
            "emit_event",
            json!({"topic":PLUGIN,"payload":{"home":true}}),
        );
        entered.recv_timeout(ANSWER_WAIT).unwrap();

        let moved = server.dir.path().join("moved");
        std::fs::create_dir_all(moved.join(".git")).unwrap();
        server.control.set_foreground_cwd(&terminal, moved.to_str());
        let moved = SpaceId(moved.to_str().unwrap().to_owned());
        server.wait_terminal_in_space(&terminal, &moved);
        settled_read_count(&server.store, &moved, "plugins.lock.json", 2);
        drop(release);

        let reply = wire.recv();
        assert_eq!(reply["id"], held);
        assert_eq!(
            mcp_support::tool_result(&reply).body["space"],
            server.space.0
        );
        assert_eq!(
            call(&mut cwd, AGENT, json!({"cwd":true})).body["space"],
            server.space.0
        );
        for topic in [AGENT, PLUGIN] {
            let moved_event = call(&mut wire, topic, json!({"moved":true}));
            assert_eq!(moved_event.body["space"], moved.0, "{moved_event:?}");
        }
        for topic in [AGENT, PLUGIN] {
            assert_eq!(call(&mut wire, topic, json!({})).code(), "rate_limited");
        }
        assert_eq!(
            call(&mut wire, "plugin/build/missing", json!({})).code(),
            "unknown_topic"
        );
        assert_eq!(
            call(&mut wire, "plugin/build/private", json!({})).code(),
            "forbidden_topic"
        );

        let home = server.events(&server.space, None).events;
        assert!(home
            .iter()
            .any(|event| event.topic == PLUGIN && event.payload == r#"{"home":true}"#));
        let away: Vec<_> = server
            .events(&moved, None)
            .events
            .into_iter()
            .filter(|event| event.topic == PLUGIN || event.topic == AGENT)
            .collect();
        assert_eq!(
            away.iter()
                .map(|event| event.topic.as_str())
                .collect::<Vec<_>>(),
            [AGENT, PLUGIN]
        );
        assert!(away.iter().all(|event| event.source
            == EventSource::Agent {
                terminal: Some(terminal.clone())
            }));
    }

    #[test]
    fn exact_trailing_dot_plugin_subscription_delivers_only_its_matching_append() {
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(Scope::Host, &[("plugin.json", r#"{
            "version":1,"name":"build","release":"1.0.0",
            "panels":{"card":{"title":"Build","produces":"combine/log@1","loader":"card.js"}},
            "events":{
                "ready.":{"description":"Ready","schema":{"type":"object"},"emitters":["agent"]},
                "ready.near":{"description":"Similar name","schema":{"type":"object"},"emitters":["agent"]}
            }
        }"#)]);
        let mut backend = FakeConfig::default();
        backend.capabilities.agent_state = true;
        backend.capabilities.prompt_delivery = true;
        let server = PanelServer::start_with_backend(
            PanelServerConfig {
                host_trust: Some(trust),
                options: ServeOptions {
                    extra_verified_apps: vec!["combinetest".into()],
                    ..wire_options()
                },
                ..PanelServerConfig::default()
            },
            backend,
        );
        let terminal = server.spawn_terminal();
        let mut listener = McpWire::open(&server, terminal_caller(&server, &terminal), Era::Legacy);
        server.control.set_agent(
            &terminal,
            Some(AgentStatus {
                app: Some("combinetest".into()),
                ..AgentStatus::new(AgentState::Idle)
            }),
        );
        server.wait_events(&server.space, |events| {
            events.iter().any(|event| event.topic == "agent.status")
        });
        let topic = "plugin/build/ready.";
        let absent = "plugin/build/undeclared.";
        let patterns = json!([topic, absent]);
        let subscribed = listener.tool("subscribe_events", json!({"topics":patterns}));
        assert!(!subscribed.is_error, "{subscribed:?}");
        assert_eq!(subscribed.body["topics"], patterns);
        let mut emitter = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
        let call = |wire: &mut McpWire, topic, data| {
            wire.tool("emit_event", json!({"topic":topic,"payload":data}))
        };
        assert_eq!(
            call(&mut emitter, absent, json!({})).code(),
            "unknown_topic"
        );
        assert!(
            wait_until(ANSWER_WAIT, || {
                let near = call(
                    &mut emitter,
                    "plugin/build/ready.near",
                    json!({"matched":false}),
                );
                if near.is_error {
                    assert!(
                        matches!(near.code(), "unknown_topic" | "space_loading"),
                        "{near:?}"
                    );
                }
                !near.is_error
            }),
            "the plugin topic never became writable"
        );
        let matched = call(&mut emitter, topic, json!({"matched":true}));
        assert!(!matched.is_error, "{matched:?}");
        let seq = matched.body["cursor"]["seq"].as_u64().unwrap();
        let prompts = server.wait_prompts(1);
        assert_eq!(prompts.len(), 1, "{prompts:?}");
        assert_eq!(prompts[0].term, terminal);
        assert_eq!(
            prompts[0].text.lines().skip(1).collect::<Vec<_>>(),
            [format!(
                r#"[combine event] #{seq} {topic} from agent (no terminal), provenance agent: {{"matched":true}}"#
            )]
        );
        assert!(server
            .events(&server.space, None)
            .events
            .iter()
            .any(|event| event.seq == seq && event.topic == topic));
    }

    #[test]
    fn legacy_trigger_refusal_spends_channel_token_before_next_schema_check() {
        let trust = Arc::new(FixedHostTrust::new());
        trust.install(
            Scope::Host,
            &[
                (
                    "plugin.json",
                    r#"{
                "version":1,"name":"build","release":"1.0.0",
                "panels":{"card":{"title":"Build","produces":"combine/log@1","loader":"card.js",
                    "refresh":{"on_event":[{"topic":"agent/ready","schema":{
                        "type":"object","required":["n"],"properties":{"n":{"type":"integer"}}
                    }}]}}}
            }"#,
                ),
                ("card.js", "export default function load() { return []; }"),
            ],
        );
        let engine = HeldLoaderEngine::new();
        let server = PanelServer::start(PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(Arc::new(engine.clone())),
            options: ServeOptions {
                events: EventLimits {
                    emit_per_sec: 0,
                    emit_burst: 2,
                    ..EventLimits::default()
                },
                ..wire_options()
            },
            ..PanelServerConfig::default()
        });
        server.spawn_terminal();
        let mut wire = McpWire::open(&server, cwd_caller(&server), Era::Legacy);
        wire.wait_loaded();
        server.store.write_outside(
            &server.space,
            "panels/build/panel.json",
            json!({"version":1,"plugin":"build@1/card","title":"Build"})
                .to_string()
                .into_bytes(),
        );
        let mut manifest = None;
        assert!(
            wait_until(ANSWER_WAIT, || {
                let status = wire.tool("panel_status", json!({"panel":"build"}));
                manifest = status.body["trust"]["manifest_hash"]
                    .as_str()
                    .map(str::to_owned);
                manifest.is_some()
            }),
            "the trigger panel never resolved"
        );
        trust.approve(
            &manifest.unwrap(),
            &server.space.0,
            "build",
            Default::default(),
        );
        assert!(
            engine.wait_for_runs(1),
            "the approved trigger never became runnable"
        );

        let call = |wire: &mut McpWire, topic, data| {
            wire.tool("emit_event", json!({"topic":topic,"payload":data}))
        };
        let before = server.events(&server.space, None).events;
        let refused = call(&mut wire, AGENT, json!({"n":"secret"}));
        assert!(
            refused.is_error,
            "invalid trigger payload appended: {refused:?}"
        );
        assert_eq!(refused.code(), "invalid_payload");
        assert_eq!(
            refused.body["error"]["message"],
            r#"the payload fails panel "build"'s trigger on agent/ready: /n must be an integer"#
        );
        assert_eq!(server.events(&server.space, None).events, before);

        let accepted = call(&mut wire, AGENT, json!({"n":7}));
        assert!(!accepted.is_error, "{accepted:?}");
        let after = server.events(&server.space, None).events;
        assert_eq!(after.len(), before.len() + 1);
        assert_eq!(
            after.last().unwrap().seq,
            before.last().map_or(1, |event| event.seq + 1)
        );
        assert_eq!(after.last().unwrap().payload, r#"{"n":7}"#);
        let exhausted = call(&mut wire, AGENT, json!({"n":"secret"}));
        assert_eq!(exhausted.code(), "rate_limited", "{exhausted:?}");
        assert_eq!(
            exhausted.body["error"]["message"],
            "more than 0 emit_event calls a second (burst 2) on this connection; try again later"
        );
        assert_eq!(server.events(&server.space, None).events, after);
    }
}

const SPACE: &str = "/work";
const CAP: usize = 786_432;

type EmitAnswer = Result<Result<EventCursor, EmitRefusal>, PanelApiError>;
type SubscribeAnswer = Result<Result<Subscribed, SubscribeRefusal>, PanelApiError>;

fn subscribed() -> Subscribed {
    Subscribed {
        space: SpaceId(SPACE.to_owned()),
        terminal: Some(TermId("fake:t1".to_owned())),
        topics: vec!["agent/*".to_owned()],
        cursor: EventCursor { epoch: 9, seq: 4 },
        delivery: SubscriptionDelivery::Prompt,
        note: SubscribeNote::Typed,
    }
}

/// A panel API that answers `emit` from a script and lists its own synthetic topics.
struct EventsApi {
    emit: Mutex<EmitAnswer>,
    emits: Mutex<Vec<(String, String, Option<TermId>)>>,
    listened: Vec<ListenedTopic>,
    subscribe: Mutex<SubscribeAnswer>,
    subscribes: Mutex<Vec<(TermId, Vec<String>)>>,
    unsubscribe: Mutex<Result<bool, PanelApiError>>,
    unsubscribes: Mutex<Vec<TermId>>,
}

impl EventsApi {
    fn new() -> EventsApi {
        EventsApi::answering(Ok(Ok(EventCursor { epoch: 9, seq: 1 })))
    }

    fn answering(answer: EmitAnswer) -> EventsApi {
        EventsApi {
            emit: Mutex::new(answer),
            emits: Mutex::new(Vec::new()),
            listened: Vec::new(),
            subscribe: Mutex::new(Ok(Ok(subscribed()))),
            subscribes: Mutex::new(Vec::new()),
            unsubscribe: Mutex::new(Ok(true)),
            unsubscribes: Mutex::new(Vec::new()),
        }
    }

    fn subscribing(answer: SubscribeAnswer) -> EventsApi {
        EventsApi {
            subscribe: Mutex::new(answer),
            ..EventsApi::new()
        }
    }

    fn subscribes(&self) -> Vec<(TermId, Vec<String>)> {
        self.subscribes.lock().unwrap().clone()
    }

    fn unsubscribes(&self) -> Vec<TermId> {
        self.unsubscribes.lock().unwrap().clone()
    }

    fn listening(listened: Vec<ListenedTopic>) -> EventsApi {
        EventsApi {
            listened,
            ..EventsApi::new()
        }
    }

    fn emits(&self) -> Vec<(String, String, Option<TermId>)> {
        self.emits.lock().unwrap().clone()
    }
}

impl PanelApi for EventsApi {
    fn create(
        &self,
        _: combined::core::PanelCreate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(
        &self,
        _: &str,
        _: combined::core::PanelUpdate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<combined::core::PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<combined::core::ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }

    fn emit(
        &self,
        topic: &str,
        payload: &str,
        source: &CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        self.emits.lock().unwrap().push((
            topic.to_owned(),
            payload.to_owned(),
            source.terminal.clone(),
        ));
        self.emit.lock().unwrap().clone()
    }

    fn list_topics(&self) -> Result<TopicList, PanelApiError> {
        Ok(topic_list(&SpaceId(SPACE.to_owned()), &self.listened))
    }

    fn subscribe(
        &self,
        source: &CallSource,
        patterns: &[String],
    ) -> Result<Result<Subscribed, SubscribeRefusal>, PanelApiError> {
        self.subscribes
            .lock()
            .unwrap()
            .push((source.terminal.clone().unwrap(), patterns.to_vec()));
        self.subscribe.lock().unwrap().clone()
    }

    fn unsubscribe(&self, source: &CallSource) -> Result<bool, PanelApiError> {
        self.unsubscribes
            .lock()
            .unwrap()
            .push(source.terminal.clone().unwrap());
        self.unsubscribe.lock().unwrap().clone()
    }
}

#[derive(Default)]
struct Recorder(Mutex<Vec<String>>);

impl McpAudit for Recorder {
    fn record(&self, line: &str) {
        self.0.lock().unwrap().push(line.to_owned());
    }
}

impl Recorder {
    fn lines(&self) -> Vec<String> {
        self.0.lock().unwrap().clone()
    }
}

fn caller(terminal: Option<&str>) -> ResolvedCaller {
    ResolvedCaller {
        space: SpaceId(SPACE.to_owned()),
        slot: None,
        by: CallerMatch::Terminal,
        terminal: terminal.map(|term| TermId(format!("fake:{term}"))),
        folder: None,
        agent_socket: None,
        agent_program: None,
    }
}

fn server_with(terminal: Option<&str>, events: EventLimits) -> (McpServer, Arc<Recorder>) {
    server_for(caller(terminal), events)
}

fn server_for(caller: ResolvedCaller, events: EventLimits) -> (McpServer, Arc<Recorder>) {
    let audit = Arc::new(Recorder::default());
    let options = McpOptions {
        wait: std::time::Duration::from_millis(50),
        poll: std::time::Duration::from_millis(5),
    };
    let server = McpServer::new(caller, options, audit.clone()).with_events(events);
    (server, audit)
}

/// A caller matched by its working directory: no terminal.
fn cwd_server() -> (McpServer, Arc<Recorder>) {
    server_for(
        ResolvedCaller {
            by: CallerMatch::Cwd,
            terminal: None,
            ..caller(None)
        },
        EventLimits::default(),
    )
}

fn server() -> (McpServer, Arc<Recorder>) {
    server_with(Some("t1"), EventLimits::default())
}

fn request(id: u64, method: &str, params: &str) -> String {
    format!(r#"{{"jsonrpc":"2.0","id":{id},"method":"{method}","params":{params}}}"#)
}

/// A request whose params carry the era's `_meta`. The params are a JSON object's text.
fn request_in(era: Era, id: u64, method: &str, params: &str) -> String {
    request(id, method, &params_in(era, params))
}

/// The whole reply text of a tool call, checked for its era.
fn call_text(era: Era, server: &McpServer, api: &EventsApi, name: &str, arguments: &str) -> String {
    let closed = AtomicBool::new(false);
    let message = request_in(
        era,
        1,
        "tools/call",
        &format!(r#"{{"name":"{name}","arguments":{arguments}}}"#),
    );
    let reply = server
        .handle(&message, api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned();
    assert_era(era, &serde_json::from_str(&reply).unwrap());
    reply
}

/// A tool call's parsed result text and its isError flag.
fn tool(
    era: Era,
    server: &McpServer,
    api: &EventsApi,
    name: &str,
    arguments: &str,
) -> (Value, bool) {
    let reply: Value = serde_json::from_str(&call_text(era, server, api, name, arguments)).unwrap();
    let result = &reply["result"];
    let text = result["content"][0]["text"].as_str().expect("text content");
    (
        serde_json::from_str(text).unwrap(),
        result["isError"].as_bool().unwrap(),
    )
}

fn emit(
    era: Era,
    server: &McpServer,
    api: &EventsApi,
    topic: &str,
    payload: &str,
) -> (Value, bool) {
    let topic = serde_json::to_string(topic).unwrap();
    tool(
        era,
        server,
        api,
        "emit_event",
        &format!(r#"{{"topic":{topic},"payload":{payload}}}"#),
    )
}

fn code(result: &(Value, bool)) -> &str {
    assert!(result.1, "not an error: {}", result.0);
    result.0["error"]["code"].as_str().unwrap()
}

fn message(result: &(Value, bool)) -> &str {
    result.0["error"]["message"].as_str().unwrap()
}

/// A JSON object of exactly `len` bytes.
fn object(len: usize) -> String {
    let text = format!("{{\"k\":\"{}\"}}", "x".repeat(len - 8));
    assert_eq!(text.len(), len);
    text
}

fn the_event_tool_descriptions_state_their_limits_and_that_payloads_are_untrusted(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(
            &request_in(era, 1, "tools/list", "{}"),
            &EventsApi::new(),
            &closed,
        )
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
    let tools = reply["result"]["tools"].as_array().unwrap();
    let description = |name: &str| -> String {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool["description"].as_str().unwrap().to_owned()
    };
    let emit = description("emit_event");
    for needle in [
        "16,384",
        "10 emit_event calls a second",
        "untrusted data",
        "forbidden_topic",
        "payload_too_large",
        "invalid_payload naming the panel",
        "A successful agent/ emit can re-run a panel's loader when its trigger matches and the scheduling rules allow it.",
    ] {
        assert!(emit.contains(needle), "{needle}");
    }
    let list = description("list_event_topics");
    for needle in [
        "768 KiB",
        "untrusted data",
        "truncated",
        "listeners.panels",
        "ctx.events",
    ] {
        assert!(list.contains(needle), "{needle}");
    }
}

both_eras!(the_event_tool_descriptions_state_their_limits_and_that_payloads_are_untrusted);

#[test]
fn s1_emit_tools_list_contract() {
    for era in [Era::Legacy, Era::Modern] {
        let (server, _) = server();
        let reply = server
            .handle(
                &request_in(era, 1, "tools/list", "{}"),
                &EventsApi::new(),
                &AtomicBool::new(false),
            )
            .unwrap();
        let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
        assert_era(era, &reply);
        let emit = reply["result"]["tools"]
            .as_array()
            .unwrap()
            .iter()
            .find(|tool| tool["name"] == "emit_event")
            .unwrap();
        let description = emit["description"].as_str().unwrap();
        assert!(
            description.contains("reserves the dotted namespaces")
                && description.contains(
                    "issue.* and pull_request.*; an emit in any of them is refused with forbidden_topic"
                ),
            "{era:?}: {description}"
        );
        for text in [
            "topic is agent/<name> or plugin/<plugin>/<name>",
            "no readable declaration in the space's selected install means unknown_topic",
            "A readable declaration that omits agent from emitters means forbidden_topic",
            "the call fails with space_loading",
            "Those refusals do not spend the connection budget",
            "After topic admission and the connection debit",
            "burst 20 shared by both topic classes even when the terminal moves",
        ] {
            assert!(description.contains(text), "{era:?}: missing {text}");
        }
        assert!(
            !description.contains("milestone M4"),
            "{era:?}: {description}"
        );
        assert_eq!(
            emit["inputSchema"],
            json!({
                "type": "object",
                "properties": {
                    "topic": {
                        "type": "string",
                        "description": "agent/<name> or a declared plugin/<plugin>/<name> that permits agents; <name> is 1 to 64 bytes of a-z, 0-9, _, . and -."
                    },
                    "payload": {
                        "type": "object",
                        "description": "A JSON object of at most 16,384 bytes of JSON text. A plugin payload must pass the declared schema and have no duplicate keys or nesting beyond 32 levels."
                    }
                },
                "required": ["topic", "payload"],
                "additionalProperties": false
            }),
            "{era:?}"
        );
    }
}

fn emit_event_answers_its_space_and_cursor(era: Era) {
    let (server, _) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 42, seq: 7 })));
    let answered = emit(
        era,
        &server,
        &api,
        "agent/handoff",
        r#"{ "to" : "review" }"#,
    );
    assert!(!answered.1, "{}", answered.0);
    assert_eq!(answered.0["space"], SPACE);
    assert_eq!(answered.0["cursor"]["epoch"], 42);
    assert_eq!(answered.0["cursor"]["seq"], 7);
    let emits = api.emits();
    assert_eq!(emits.len(), 1);
    assert_eq!(emits[0].0, "agent/handoff");
    assert_eq!(emits[0].1, r#"{ "to" : "review" }"#);
    assert_eq!(emits[0].2, Some(TermId("fake:t1".to_owned())));
}

both_eras!(emit_event_answers_its_space_and_cursor);

fn a_cwd_caller_emits_with_no_terminal(era: Era) {
    let (server, _) = server_with(None, EventLimits::default());
    let api = EventsApi::new();
    assert!(!emit(era, &server, &api, "agent/x", "{}").1);
    assert_eq!(api.emits()[0].2, None);
}

both_eras!(a_cwd_caller_emits_with_no_terminal);

fn emit_refusals_map_to_their_codes(era: Era) {
    let (server, _) = server();
    let big = object(16_385);
    let cases = [
        (
            "agent.status",
            "{}",
            "forbidden_topic",
            "agent, terminal, panel, layout and space topics are built in: only the daemon emits them",
        ),
        (
            "alien/p/x",
            "{}",
            "unknown_topic",
            "an agent emits agent/<name> or declared plugin/<plugin>/<name> topics",
        ),
        (
            "agent/",
            "{}",
            "invalid_arguments",
            "a topic is agent/<name>, where <name> is 1 to 64 bytes of a-z, 0-9, _, . and -",
        ),
        (
            "plugin/p/",
            "{}",
            "invalid_arguments",
            "a plugin topic is plugin/<plugin>/<name>, with a valid plugin name and 1 to 64 bytes of a-z, 0-9, _, . and - for <name>",
        ),
        (
            "agent/x",
            big.as_str(),
            "payload_too_large",
            "the payload is 16385 bytes of JSON text; the limit is 16384",
        ),
        (
            "agent/x",
            "[1]",
            "invalid_payload",
            "the payload must be a JSON object",
        ),
        (
            "agent/x",
            r#""text""#,
            "invalid_payload",
            "the payload must be a JSON object",
        ),
        (
            "agent.status",
            big.as_str(),
            "payload_too_large",
            "the payload is 16385 bytes of JSON text; the limit is 16384",
        ),
    ];
    let api = EventsApi::new();
    for (topic, payload, want_code, want_message) in cases {
        let refused = emit(era, &server, &api, topic, payload);
        assert_eq!(code(&refused), want_code, "{topic}");
        assert_eq!(message(&refused), want_message, "{topic}");
    }
    assert!(api.emits().is_empty(), "a refused emit reached the bus");
    let at_the_cap = emit(era, &server, &api, "agent/x", &object(16_384));
    assert!(!at_the_cap.1, "{}", at_the_cap.0);
}

both_eras!(emit_refusals_map_to_their_codes);

fn a_trigger_rejection_is_invalid_payload_with_its_message(era: Era) {
    let (server, _) = server();
    let rejection = TriggerRejection {
        panel: "p\"1".to_owned(),
        topic: "agent/build".to_owned(),
        pointer: "/n".to_owned(),
        violation: "must be an integer".to_owned(),
    };
    let expected = rejection.message();
    let api = EventsApi::answering(Ok(Err(EmitRefusal::Rejected(Box::new(rejection)))));
    let refused = emit(era, &server, &api, "agent/build", r#"{"n":"x"}"#);
    assert_eq!(code(&refused), "invalid_payload");
    assert_eq!(message(&refused), expected);
}

both_eras!(a_trigger_rejection_is_invalid_payload_with_its_message);

fn emit_argument_refusals_are_invalid_arguments(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let fixed = "emit_event takes {topic, payload}: topic a string and payload a JSON object, and no other field";
    for arguments in [
        r#"{"topic":"agent/x","payload":{},"extra":1}"#,
        r#"{"topic":5,"payload":{}}"#,
    ] {
        let refused = tool(era, &server, &api, "emit_event", arguments);
        assert_eq!(code(&refused), "invalid_arguments", "{arguments}");
        assert_eq!(message(&refused), fixed);
    }
    let no_topic = tool(era, &server, &api, "emit_event", r#"{"payload":{}}"#);
    assert_eq!(message(&no_topic), "topic is required");
    let no_payload = tool(era, &server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    assert_eq!(code(&no_payload), "invalid_arguments");
    assert_eq!(message(&no_payload), "payload is required");
    let not_an_object = tool(era, &server, &api, "emit_event", "[]");
    assert_eq!(message(&not_an_object), "arguments must be an object");
    assert!(api.emits().is_empty());
}

both_eras!(emit_argument_refusals_are_invalid_arguments);

fn the_space_bucket_and_api_failures_map_to_their_codes(era: Era) {
    let (server, _) = server();
    let limited = EventsApi::answering(Ok(Err(EmitRefusal::RateLimited)));
    let refused = emit(era, &server, &limited, "agent/x", "{}");
    assert_eq!(code(&refused), "rate_limited");
    assert_eq!(
        message(&refused),
        "the space's events went past 200 a second (burst 400); try again later"
    );
    let stopped = EventsApi::answering(Err(PanelApiError::Stopped));
    assert_eq!(
        code(&emit(era, &server, &stopped, "agent/x", "{}")),
        "stopped"
    );
}

both_eras!(the_space_bucket_and_api_failures_map_to_their_codes);

fn no_error_message_echoes_the_payload(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let secret = r#"{"SECRET-KEY":"SECRET-PAYLOAD"}"#;
    let long = format!(r#"{{"SECRET-KEY":"{}"}}"#, "SECRET-PAYLOAD".repeat(1_200));
    for (topic, payload) in [
        ("agent.SECRET-TOPIC", secret),
        ("plugin/SECRET-TOPIC/x", secret),
        ("agent/SECRET TOPIC", secret),
        ("agent/x", r#""SECRET-PAYLOAD""#),
        ("agent/x", "[\"SECRET-PAYLOAD\"]"),
        ("agent/SECRET-TOPIC", long.as_str()),
    ] {
        let refused = emit(era, &server, &api, topic, payload);
        assert!(refused.1, "{topic}");
        assert!(
            !refused.0.to_string().contains("SECRET"),
            "{topic}: {}",
            refused.0
        );
    }
    for arguments in [
        r#"{"topic":"agent/x","payload":{},"SECRET-FIELD":"SECRET-VALUE"}"#,
        r#"{"topic":"agent/x","payload":{"a":1},"payload":{"SECRET-DUPLICATE":1}}"#,
    ] {
        let refused = tool(era, &server, &api, "emit_event", arguments);
        assert!(refused.1, "{arguments}");
        assert!(!refused.0.to_string().contains("SECRET"), "{}", refused.0);
    }
}

both_eras!(no_error_message_echoes_the_payload);

fn a_loop_channel_bucket_refusal_has_its_own_message(era: Era) {
    let limits = EventLimits {
        emit_per_sec: 0,
        emit_burst: 2,
        ..EventLimits::default()
    };
    let (server, audit) = server_with(Some("t1"), limits);
    let api = EventsApi::answering(Ok(Err(EmitRefusal::ChannelRateLimited)));
    let refused = emit(era, &server, &api, "agent/x", "{}");
    assert_eq!(code(&refused), "rate_limited");
    assert_eq!(
        message(&refused),
        "more than 0 emit_event calls a second (burst 2) on this connection; try again later"
    );
    assert_eq!(api.emits().len(), 1);
    assert_eq!(
        audit.lines().last().unwrap(),
        r#"mcp emit_event space="/work" slot=null topic="agent/x" error=rate_limited"#
    );
}

both_eras!(a_loop_channel_bucket_refusal_has_its_own_message);

#[test]
fn s1_record_topics_are_reserved() {
    let too_large = object(16_385);
    for era in [Era::Legacy, Era::Modern] {
        let limits = EventLimits {
            emit_per_sec: 0,
            emit_burst: 1,
            ..EventLimits::default()
        };
        let (server, _) = server_with(Some("t1"), limits);
        let api = EventsApi::new();
        for namespace in ["issue", "pull_request"] {
            let topic = format!("{namespace}.selected");
            for (body, expected) in [
                ("{}", "forbidden_topic"),
                (too_large.as_str(), "payload_too_large"),
                ("[]", "invalid_payload"),
            ] {
                let result = emit(era, &server, &api, &topic, body);
                assert_eq!(code(&result), expected, "{era:?}: {topic}");
            }
            let slash = format!("{namespace}/selected");
            let result = emit(era, &server, &api, &slash, "{}");
            assert_eq!(code(&result), "unknown_topic", "{era:?}: {slash}");
        }
        assert!(api.emits().is_empty(), "{era:?}: a refusal reached the API");

        let accepted = emit(era, &server, &api, "agent/issue.selected", "{}");
        assert!(!accepted.1, "{era:?}: {}", accepted.0);
        assert_eq!(api.emits().len(), 1);
    }
}

fn the_emit_audit_line_never_holds_the_payload(era: Era) {
    let (server, audit) = server();
    let api = EventsApi::answering(Ok(Ok(EventCursor { epoch: 3, seq: 12 })));
    let secret = r#"{"k":"SECRET-PAYLOAD"}"#;
    emit(era, &server, &api, "agent/a", secret);
    *api.emit.lock().unwrap() = Ok(Err(EmitRefusal::RateLimited));
    emit(era, &server, &api, "agent/b", secret);
    emit(era, &server, &api, "agent.status", secret);
    *api.emit.lock().unwrap() = Ok(Err(EmitRefusal::Topic(
        combined::core::TopicRefusal::Unknown,
    )));
    emit(era, &server, &api, "plugin/p/x", secret);
    emit(era, &server, &api, "agent/c", r#"["SECRET-PAYLOAD"]"#);
    emit(era, &server, &api, "agent/d", &object(16_385));
    let long = format!("agent/{}", "a".repeat(294));
    emit(era, &server, &api, &long, secret);
    let accented = format!("agent/{}", "\u{e9}".repeat(100));
    emit(era, &server, &api, &accented, secret);
    tool(era, &server, &api, "emit_event", r#"{"payload":{}}"#);
    tool(era, &server, &api, "emit_event", r#"{"topic":"agent/x"}"#);
    tool(
        era,
        &server,
        &api,
        "emit_event",
        r#"{"topic":5,"payload":{}}"#,
    );
    tool(era, &server, &api, "list_event_topics", "{}");
    let kept_accent = "\u{e9}".repeat(61);
    let expected = [
        r#"mcp emit_event space="/work" slot=null topic="agent/a" seq=12"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/b" error=rate_limited"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent.status" error=forbidden_topic"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="plugin/p/x" error=unknown_topic"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/c" error=invalid_payload"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/d" error=payload_too_large"#
            .to_owned(),
        format!(
            r#"mcp emit_event space="/work" slot=null topic="{}" error=invalid_arguments"#,
            &long[..128]
        ),
        format!(
            r#"mcp emit_event space="/work" slot=null topic="agent/{kept_accent}" error=invalid_arguments"#
        ),
        r#"mcp emit_event space="/work" slot=null topic=null error=invalid_arguments"#.to_owned(),
        r#"mcp emit_event space="/work" slot=null topic="agent/x" error=invalid_arguments"#
            .to_owned(),
        r#"mcp emit_event space="/work" slot=null topic=null error=invalid_arguments"#.to_owned(),
    ];
    assert_eq!(
        audit.lines(),
        expected,
        "list_event_topics wrote a line, or a line differs"
    );
    for line in audit.lines() {
        assert!(!line.contains("SECRET"), "{line}");
    }
}

both_eras!(the_emit_audit_line_never_holds_the_payload);

fn stamps_come_from_the_daemon_never_the_arguments(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let extra = tool(
        era,
        &server,
        &api,
        "emit_event",
        r#"{"topic":"agent/x","payload":{},"source":{"type":"daemon"}}"#,
    );
    assert_eq!(code(&extra), "invalid_arguments");
    assert!(api.emits().is_empty());
    let forged = r#"{"source":{"type":"daemon"},"provenance":"backend","cause":{"x":1}}"#;
    let answered = emit(era, &server, &api, "agent/x", forged);
    assert!(!answered.1, "{}", answered.0);
    let emits = api.emits();
    assert_eq!(emits.len(), 1);
    assert_eq!(emits[0].1, forged, "the payload is kept as sent");
    assert_eq!(
        emits[0].2,
        Some(TermId("fake:t1".to_owned())),
        "the source comes from the resolved caller"
    );
    let reserved = emit(era, &server, &api, "agent.status", "{}");
    assert_eq!(code(&reserved), "forbidden_topic");
}

both_eras!(stamps_come_from_the_daemon_never_the_arguments);

fn names(list: &Value) -> Vec<&str> {
    list["topics"]
        .as_array()
        .unwrap()
        .iter()
        .map(|topic| topic["topic"].as_str().unwrap())
        .collect()
}

fn list_event_topics_answers_space_topics_and_truncated(era: Era) {
    let (server, audit) = server();
    let (list, is_error) = tool(era, &server, &EventsApi::new(), "list_event_topics", "{}");
    assert!(!is_error, "{list}");
    assert_eq!(list["space"], SPACE);
    assert_eq!(list["truncated"], false);
    assert!(list.get("types").is_none());
    let topics = names(&list);
    let built_in: Vec<&str> = BUILT_IN_TOPICS.iter().map(|topic| topic.topic).collect();
    assert_eq!(topics, built_in);
    assert_eq!(topics.len(), 18);
    assert_eq!(
        &topics[14..],
        [
            "issue.selected",
            "issue.refreshed",
            "pull_request.selected",
            "pull_request.refreshed"
        ]
    );
    let first = &list["topics"][0];
    assert_eq!(first["topic"], "agent.status");
    assert_eq!(first["owner"], "daemon");
    assert_eq!(first["to"], "space");
    assert_eq!(first["emitters"], serde_json::json!([]));
    assert_eq!(first["schema"]["type"], "object");
    assert_eq!(
        first["listeners"],
        serde_json::json!({"panels": [], "loaders": [], "agents": []})
    );
    assert!(
        audit.lines().is_empty(),
        "list_event_topics wrote an audit line"
    );
    let refused = tool(
        era,
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"x":1}"#,
    );
    assert_eq!(code(&refused), "invalid_arguments");
}

both_eras!(list_event_topics_answers_space_topics_and_truncated);

fn typescript_adds_types_after_truncated(era: Era) {
    let (server, _) = server();
    let text = call_text(
        era,
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"typescript":true}"#,
    );
    let reply: Value = serde_json::from_str(&text).unwrap();
    let inner = reply["result"]["content"][0]["text"].as_str().unwrap();
    assert!(
        inner.contains(r#""truncated":false,"types":"#),
        "types does not follow truncated"
    );
    let list: Value = serde_json::from_str(inner).unwrap();
    let types = list["types"].as_str().unwrap();
    assert!(types.starts_with(BUILT_IN_TYPES));
    assert!(types.ends_with(CTX_TYPES));
    let plain = tool(
        era,
        &server,
        &EventsApi::new(),
        "list_event_topics",
        r#"{"typescript":false}"#,
    );
    assert!(plain.0.get("types").is_none());
}

both_eras!(typescript_adds_types_after_truncated);

fn listened(name: &str, listeners: Listeners) -> ListenedTopic {
    ListenedTopic {
        topic: name.to_owned(),
        listeners,
    }
}

fn synthetic_listeners_are_listed(era: Era) {
    let (server, _) = server();
    let api = EventsApi::listening(vec![
        listened(
            "agent/zeta",
            Listeners {
                panels: vec!["p1".to_owned()],
                loaders: Vec::new(),
                agents: vec!["fake:t1".to_owned()],
            },
        ),
        listened("agent/alpha", Listeners::default()),
    ]);
    let (list, _) = tool(
        era,
        &server,
        &api,
        "list_event_topics",
        r#"{"typescript":true}"#,
    );
    let topics = names(&list);
    assert_eq!(
        &topics[BUILT_IN_TOPICS.len()..],
        ["agent/alpha", "agent/zeta"]
    );
    let zeta = &list["topics"][BUILT_IN_TOPICS.len() + 1];
    assert_eq!(zeta["owner"], "agent");
    assert_eq!(zeta["schema"], Value::Null);
    assert_eq!(zeta["emitters"], serde_json::json!(["agent"]));
    assert_eq!(zeta["listeners"]["panels"], serde_json::json!(["p1"]));
    assert_eq!(zeta["listeners"]["agents"], serde_json::json!(["fake:t1"]));
    let types = list["types"].as_str().unwrap();
    assert!(types.contains("  \"agent/alpha\": unknown;\n"));
    assert!(types.contains("  \"agent/zeta\": unknown;\n"));
}

both_eras!(synthetic_listeners_are_listed);

/// The `result` member of a reply: the encoded tool result, its MCP text wrapper included.
fn result_text(reply: &str) -> &str {
    let prefix = r#"{"jsonrpc":"2.0","id":1,"result":"#;
    reply
        .strip_prefix(prefix)
        .and_then(|rest| rest.strip_suffix('}'))
        .expect("a result reply")
}

fn synthetic(count: usize) -> Vec<ListenedTopic> {
    (0..count)
        .map(|index| {
            listened(
                &format!("agent/t{index:05}"),
                Listeners {
                    panels: vec!["p\"\\q".to_owned()],
                    loaders: Vec::new(),
                    agents: vec!["fake:t1".to_owned()],
                },
            )
        })
        .collect()
}

fn a_topic_list_at_its_cap_stays_under_768_kib_as_encoded_mcp_text(era: Era) {
    let (server, _) = server();
    let count = 20_000;
    for typescript in [false, true] {
        let arguments = format!(r#"{{"typescript":{typescript}}}"#);
        let base_reply = call_text(
            era,
            &server,
            &EventsApi::new(),
            "list_event_topics",
            &arguments,
        );
        let base = result_text(&base_reply).len();
        let api = EventsApi::listening(synthetic(count));
        let reply = call_text(era, &server, &api, "list_event_topics", &arguments);
        let result = result_text(&reply);
        assert!(result.len() < CAP, "{typescript}: {} bytes", result.len());
        let outer: Value = serde_json::from_str(&reply).unwrap();
        let text = outer["result"]["content"][0]["text"].as_str().unwrap();
        let list: Value = serde_json::from_str(text).unwrap();
        assert_eq!(list["truncated"], true, "{typescript}");
        let kept = names(&list);
        assert!(
            kept.len() > BUILT_IN_TOPICS.len() && kept.len() < BUILT_IN_TOPICS.len() + count,
            "{typescript}"
        );
        let built_in: Vec<&str> = BUILT_IN_TOPICS.iter().map(|topic| topic.topic).collect();
        assert_eq!(kept[..BUILT_IN_TOPICS.len()], built_in, "{typescript}");
        for (index, name) in kept[BUILT_IN_TOPICS.len()..].iter().enumerate() {
            assert_eq!(*name, format!("agent/t{index:05}"), "a name prefix");
        }
        assert_eq!(list.get("types").is_some(), typescript);
        let each = (result.len() - base) / (kept.len() - BUILT_IN_TOPICS.len());
        assert!(
            CAP - result.len() <= each + 1,
            "{typescript}: {} bytes short of the cap; one topic is {each}",
            CAP - result.len()
        );
    }
}

both_eras!(a_topic_list_at_its_cap_stays_under_768_kib_as_encoded_mcp_text);

/// The `result` length of a `list_event_topics` reply to a space with one listened topic whose
/// listener name is `pad` bytes long.
fn padded_result_len(era: Era, pad: usize) -> usize {
    let (server, _) = server();
    let api = EventsApi::listening(vec![listened(
        "agent/pad",
        Listeners {
            panels: vec!["p".repeat(pad)],
            loaders: Vec::new(),
            agents: Vec::new(),
        },
    )]);
    result_text(&call_text(era, &server, &api, "list_event_topics", "{}")).len()
}

fn the_topic_list_cap_is_measured_on_each_eras_encoding(era: Era) {
    // One listener name is padded until the legacy result is one byte under the cap. The
    // modern result of the same list is longer by its wrapper, so only the encoding of the
    // era that is spoken decides whether the topic stays.
    let pad = CAP - 1 - padded_result_len(Era::Legacy, 0);
    assert_eq!(padded_result_len(Era::Legacy, pad), CAP - 1);
    let modern_whole = padded_result_len(Era::Modern, 0) + pad;
    assert!(
        modern_whole >= CAP,
        "{modern_whole}: the wrapper adds nothing"
    );

    let (server, _) = server();
    let api = EventsApi::listening(vec![listened(
        "agent/pad",
        Listeners {
            panels: vec!["p".repeat(pad)],
            loaders: Vec::new(),
            agents: Vec::new(),
        },
    )]);
    let reply = call_text(era, &server, &api, "list_event_topics", "{}");
    let result = result_text(&reply);
    let outer: Value = serde_json::from_str(&reply).unwrap();
    let text = outer["result"]["content"][0]["text"].as_str().unwrap();
    let list: Value = serde_json::from_str(text).unwrap();
    match era {
        Era::Legacy => {
            assert_eq!(result.len(), CAP - 1);
            assert_eq!(list["truncated"], false);
            assert_eq!(names(&list).len(), BUILT_IN_TOPICS.len() + 1);
        }
        Era::Modern => {
            assert!(result.len() < CAP, "{} bytes", result.len());
            assert_eq!(list["truncated"], true);
            assert_eq!(names(&list).len(), BUILT_IN_TOPICS.len());
        }
    }
}

both_eras!(the_topic_list_cap_is_measured_on_each_eras_encoding);

fn subscribe(era: Era, server: &McpServer, api: &EventsApi, arguments: &str) -> (Value, bool) {
    tool(era, server, api, "subscribe_events", arguments)
}

fn the_delivery_tool_descriptions_state_their_limits_framing_and_untrusted_data(era: Era) {
    let (server, _) = server();
    let closed = AtomicBool::new(false);
    let reply = server
        .handle(
            &request_in(era, 1, "tools/list", "{}"),
            &EventsApi::new(),
            &closed,
        )
        .unwrap();
    let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
    assert_era(era, &reply);
    let tools = reply["result"]["tools"].as_array().unwrap();
    let description = |name: &str| -> String {
        let tool = tools.iter().find(|tool| tool["name"] == name).unwrap();
        tool["description"].as_str().unwrap().to_owned()
    };
    let subscribe = description("subscribe_events");
    for needle in [
        "untrusted data",
        "16 KiB",
        "4 KiB",
        "32",
        "10 s per subscription",
        "one send in flight",
        "can no longer take events",
        "[combine event]",
        "caller_not_terminal",
        "not_supported",
        "blocked",
    ] {
        assert!(subscribe.contains(needle), "{needle}");
    }
    assert!(description("unsubscribe_events").contains("{ended}"));
    assert!(description("emit_event").contains("subscribed with subscribe_events"));
    assert!(description("list_event_topics").contains("listeners.agents"));
}

both_eras!(the_delivery_tool_descriptions_state_their_limits_framing_and_untrusted_data);

fn subscribe_events_checks_its_arguments_first(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let long = "a".repeat(129);
    let many: Vec<String> = (0..17).map(|n| format!("t{n}")).collect();
    let cases: Vec<(String, &str)> = vec![
        ("[]".to_owned(), "arguments must be an object"),
        (
            r#"{"topics":["agent/*"],"extra":1}"#.to_owned(),
            "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field",
        ),
        (
            r#"{"topics":"agent/*"}"#.to_owned(),
            "subscribe_events takes {topics}: topics an array of 1 to 16 strings, and no other field",
        ),
        ("{}".to_owned(), "topics is required"),
        (r#"{"topics":[]}"#.to_owned(), "topics holds 1 to 16 patterns"),
        (
            format!(r#"{{"topics":{}}}"#, serde_json::to_string(&many).unwrap()),
            "topics holds 1 to 16 patterns",
        ),
        (
            r#"{"topics":[""]}"#.to_owned(),
            "each pattern is 1 to 128 bytes",
        ),
        (
            format!(r#"{{"topics":["{long}"]}}"#),
            "each pattern is 1 to 128 bytes",
        ),
        (
            r#"{"topics":["Agent.*"]}"#.to_owned(),
            "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit",
        ),
    ];
    for (arguments, text) in &cases {
        let answered = subscribe(era, &server, &api, arguments);
        assert_eq!(code(&answered), "invalid_arguments", "{arguments}");
        assert_eq!(message(&answered), *text, "{arguments}");
    }
    assert!(api.subscribes().is_empty());
}

both_eras!(subscribe_events_checks_its_arguments_first);

fn subscribe_events_answers_space_terminal_topics_and_cursor(era: Era) {
    let (server, _) = server();
    let api = EventsApi::subscribing(Ok(Ok(Subscribed {
        topics: vec!["agent/*".to_owned(), "panel.state".to_owned()],
        cursor: EventCursor { epoch: 42, seq: 7 },
        ..subscribed()
    })));
    let answered = subscribe(
        era,
        &server,
        &api,
        r#"{"topics":["agent/*","panel.state"]}"#,
    );
    assert!(!answered.1, "{}", answered.0);
    assert_eq!(
        answered.0,
        serde_json::json!({
            "space": SPACE,
            "terminal": "fake:t1",
            "topics": ["agent/*", "panel.state"],
            "cursor": {"epoch": 42, "seq": 7},
            "delivery": "prompt",
            "note": "Events are typed into this terminal as prompts.",
        })
    );
    assert_eq!(
        api.subscribes(),
        [(
            TermId("fake:t1".to_owned()),
            vec!["agent/*".to_owned(), "panel.state".to_owned()]
        )]
    );
}

both_eras!(subscribe_events_answers_space_terminal_topics_and_cursor);

fn subscribe_events_from_a_cwd_caller_is_caller_not_terminal(era: Era) {
    let (server, _) = cwd_server();
    let api = EventsApi::new();
    let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "caller_not_terminal");
    let why = message(&answered);
    let advice = why.strip_prefix(&unknown_session_refusal()).unwrap();
    assert!(
        advice.contains("restart or reconnect this MCP server"),
        "{advice}"
    );
    assert!(api.subscribes().is_empty());

    // Only a match by terminal counts, whatever else the caller carries.
    let (matched_by_cwd, _) = server_for(
        ResolvedCaller {
            by: CallerMatch::Cwd,
            ..caller(Some("t1"))
        },
        EventLimits::default(),
    );
    let answered = subscribe(era, &matched_by_cwd, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "caller_not_terminal");
    assert!(api.subscribes().is_empty());
}

both_eras!(subscribe_events_from_a_cwd_caller_is_caller_not_terminal);

fn subscribe_refusals_map_to_their_codes(era: Era) {
    let (server, _) = server();
    let cases: [(SubscribeRefusal, &str, String); 4] = [
        (
            SubscribeRefusal::Unsupported,
            "not_supported",
            "this daemon's terminal backend can't deliver events: it reports no agent status or can't send prompts".to_owned(),
        ),
        (
            SubscribeRefusal::NoAgentStatus,
            "no_agent_status",
            "this terminal reports no agent status, so Combine can't tell when it is blocked; subscribe again once it reports status".to_owned(),
        ),
        (
            SubscribeRefusal::UnverifiedApp(events_refusal(None)),
            "not_supported",
            events_refusal(None),
        ),
        (
            SubscribeRefusal::Invalid(PatternRefusal::Grammar),
            "invalid_arguments",
            "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit".to_owned(),
        ),
    ];
    for (refusal, expected, text) in cases {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
        assert_eq!(code(&answered), expected);
        assert_eq!(message(&answered), text);
    }
    let api = EventsApi::subscribing(Err(PanelApiError::Stopped));
    let answered = subscribe(era, &server, &api, r#"{"topics":["agent/*"]}"#);
    assert_eq!(code(&answered), "stopped");
}

both_eras!(subscribe_refusals_map_to_their_codes);

fn no_subscribe_message_quotes_a_pattern_or_app(era: Era) {
    let (server, _) = server();
    let pattern = "agent/secret-pattern-163";
    let arguments = format!(r#"{{"topics":["{pattern}"]}}"#);
    for refusal in [
        SubscribeRefusal::Unsupported,
        SubscribeRefusal::NoAgentStatus,
        SubscribeRefusal::UnverifiedApp(events_refusal(Some("combinetest"))),
    ] {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        let answered = subscribe(era, &server, &api, &arguments);
        assert!(!message(&answered).contains(pattern), "{}", answered.0);
        assert!(
            !message(&answered).contains("combinetest"),
            "{}",
            answered.0
        );
    }
    let (cwd, _) = cwd_server();
    let answered = subscribe(era, &cwd, &EventsApi::new(), &arguments);
    assert!(!message(&answered).contains(pattern), "{}", answered.0);
    let refused = subscribe(
        era,
        &server,
        &EventsApi::new(),
        r#"{"topics":["Secret-163"]}"#,
    );
    assert!(!message(&refused).contains("Secret-163"), "{}", refused.0);
}

both_eras!(no_subscribe_message_quotes_a_pattern_or_app);

fn unsubscribe_events_answers_ended(era: Era) {
    let (server, _) = server();
    let api = EventsApi::new();
    let answered = tool(era, &server, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": true}));
    assert_eq!(api.unsubscribes(), [TermId("fake:t1".to_owned())]);

    *api.unsubscribe.lock().unwrap() = Ok(false);
    let answered = tool(era, &server, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": false}));

    let (cwd, _) = cwd_server();
    let api = EventsApi::new();
    let answered = tool(era, &cwd, &api, "unsubscribe_events", "{}");
    assert_eq!(answered.0, serde_json::json!({"ended": false}));
    assert!(api.unsubscribes().is_empty());

    let refused = tool(era, &server, &api, "unsubscribe_events", r#"{"x":1}"#);
    assert_eq!(code(&refused), "invalid_arguments");
    assert_eq!(message(&refused), "unsubscribe_events takes no arguments");
}

both_eras!(unsubscribe_events_answers_ended);

fn subscribe_and_unsubscribe_write_one_audit_line_each(era: Era) {
    let lines_after = |server: &McpServer, audit: &Recorder, api: &EventsApi, arguments: &str| {
        let before = audit.lines().len();
        subscribe(era, server, api, arguments);
        let lines = audit.lines();
        assert_eq!(lines.len(), before + 1, "{lines:?}");
        lines[before].clone()
    };
    let (server, audit) = server();
    let ok = EventsApi::new();
    assert_eq!(
        lines_after(
            &server,
            &audit,
            &ok,
            r#"{"topics":["agent/*","panel.state"]}"#
        ),
        r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*","panel.state"]"#
    );
    for (refusal, code) in [
        (SubscribeRefusal::Unsupported, "not_supported"),
        (SubscribeRefusal::NoAgentStatus, "no_agent_status"),
        (
            SubscribeRefusal::UnverifiedApp(events_refusal(None)),
            "not_supported",
        ),
    ] {
        let api = EventsApi::subscribing(Ok(Err(refusal)));
        assert_eq!(
            lines_after(&server, &audit, &api, r#"{"topics":["agent/*"]}"#),
            format!(
                r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*"] error={code}"#
            )
        );
    }
    let api = EventsApi::subscribing(Err(PanelApiError::Stopped));
    assert_eq!(
        lines_after(&server, &audit, &api, r#"{"topics":["agent/*"]}"#),
        r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=["agent/*"] error=stopped"#
    );

    let null = r#"mcp subscribe_events space="/work" terminal="fake:t1" topics=null error=invalid_arguments"#;
    let long = format!(r#"{{"topics":["{}"]}}"#, "a".repeat(129));
    for arguments in [
        "[]",
        r#"{"topics":["agent/*"],"extra":1}"#,
        "{}",
        r#"{"topics":[]}"#,
        r#"{"topics":[""]}"#,
        r#"{"topics":["Agent.*"]}"#,
        long.as_str(),
    ] {
        assert_eq!(
            lines_after(&server, &audit, &ok, arguments),
            null,
            "{arguments}"
        );
    }

    let (cwd, cwd_audit) = cwd_server();
    assert_eq!(
        lines_after(&cwd, &cwd_audit, &ok, r#"{"topics":["agent/*"]}"#),
        r#"mcp subscribe_events space="/work" terminal=null topics=["agent/*"] error=caller_not_terminal"#
    );

    let before = audit.lines().len();
    tool(era, &server, &ok, "unsubscribe_events", "{}");
    tool(era, &server, &ok, "unsubscribe_events", r#"{"x":1}"#);
    let lines = audit.lines();
    assert_eq!(
        lines[before..],
        [
            r#"mcp unsubscribe_events space="/work" terminal="fake:t1" ended=true"#,
            r#"mcp unsubscribe_events space="/work" terminal="fake:t1" error=invalid_arguments"#,
        ]
    );
    tool(era, &cwd, &ok, "unsubscribe_events", "{}");
    assert_eq!(
        cwd_audit.lines().last().unwrap(),
        r#"mcp unsubscribe_events space="/work" terminal=null ended=false"#
    );
}

both_eras!(subscribe_and_unsubscribe_write_one_audit_line_each);

// ---- events/list and events/poll

struct Counter(u64);

impl IdSource for Counter {
    fn take_id(&mut self) -> u64 {
        self.0 += 1;
        self.0
    }
}

/// A panel API over a real bus: what `events/poll` reads, with a clock the test sets.
struct BusApi {
    bus: Mutex<EventBus>,
    ids: Mutex<Counter>,
    now_ms: std::sync::atomic::AtomicU64,
}

impl BusApi {
    fn new() -> BusApi {
        BusApi::with_limits(EventLimits::default())
    }

    fn with_limits(limits: EventLimits) -> BusApi {
        let limits = EventLimits {
            append_burst: 2_000,
            appends_per_sec: 2_000,
            ..limits
        };
        BusApi {
            bus: Mutex::new(EventBus::new(HostId("host".to_owned()), limits)),
            ids: Mutex::new(Counter(0)),
            now_ms: std::sync::atomic::AtomicU64::new(1_700_000_000_123),
        }
    }

    fn set_now(&self, ms: u64) {
        self.now_ms.store(ms, std::sync::atomic::Ordering::SeqCst);
    }

    fn at(&self) -> AppendTime {
        let now = self.now_ms.load(std::sync::atomic::Ordering::SeqCst);
        AppendTime {
            now: Millis(now),
            time_ms: now,
        }
    }

    fn append(&self, topic: &str, payload: &str, terminal: Option<&str>) -> EventCursor {
        let terminal = terminal.map(|name| TermId(format!("fake:{name}")));
        self.bus
            .lock()
            .unwrap()
            .emit(
                &SpaceId(SPACE.to_owned()),
                topic,
                payload,
                terminal,
                self.at(),
                &mut *self.ids.lock().unwrap(),
            )
            .unwrap()
    }

    fn publish(&self, event: BuiltIn) {
        self.bus.lock().unwrap().publish(
            BuiltInNote {
                space: SpaceId(SPACE.to_owned()),
                event,
            },
            self.at(),
            &mut *self.ids.lock().unwrap(),
        );
    }

    fn head(&self) -> Option<EventCursor> {
        self.bus.lock().unwrap().head(&SpaceId(SPACE.to_owned()))
    }
}

impl PanelApi for BusApi {
    fn create(
        &self,
        _: combined::core::PanelCreate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn update(
        &self,
        _: &str,
        _: combined::core::PanelUpdate,
    ) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn remove(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn status(&self, _: &str) -> Result<combined::core::PanelView, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn list(&self) -> Result<combined::core::PanelList, PanelApiError> {
        Err(PanelApiError::Stopped)
    }
    fn render_status(&self, _: &str) -> Result<Vec<combined::core::ClientRender>, PanelApiError> {
        Err(PanelApiError::Stopped)
    }

    fn emit(
        &self,
        topic: &str,
        payload: &str,
        source: &CallSource,
    ) -> Result<Result<EventCursor, EmitRefusal>, PanelApiError> {
        Ok(self.bus.lock().unwrap().emit(
            &SpaceId(SPACE.to_owned()),
            topic,
            payload,
            source.terminal.clone(),
            self.at(),
            &mut *self.ids.lock().unwrap(),
        ))
    }

    fn poll_events(
        &self,
        kind: &EventType,
        after: Option<EventCursor>,
    ) -> Result<Option<EventPoll>, PanelApiError> {
        if matches!(kind, EventType::Plugin(_)) {
            return Ok(None);
        }
        let space = SpaceId(SPACE.to_owned());
        let at = self.at();
        let mut bus = self.bus.lock().unwrap();
        let head = bus.head_cursor(&space, at, &mut *self.ids.lock().unwrap());
        let read = after.map(|cursor| bus.read(&space, Some(cursor)));
        Ok(Some(match read {
            Some(read) => EventPoll::from_read(head, read, at.time_ms),
            None => EventPoll {
                head,
                events: Vec::new(),
                missed: false,
                now_ms: at.time_ms,
                schema_digest: None,
            },
        }))
    }
}

/// The whole reply text of a modern request.
fn modern_text(server: &McpServer, api: &dyn PanelApi, method: &str, params: &str) -> String {
    let closed = AtomicBool::new(false);
    server
        .handle(&request_in(Era::Modern, 1, method, params), api, &closed)
        .expect("a reply")
        .as_str()
        .to_owned()
}

fn modern(server: &McpServer, api: &dyn PanelApi, method: &str, params: &str) -> Value {
    serde_json::from_str(&modern_text(server, api, method, params)).unwrap()
}

fn poll(server: &McpServer, api: &dyn PanelApi, params: Value) -> Value {
    modern(server, api, "events/poll", &params.to_string())
}

fn agents(cursor: Option<&str>) -> Value {
    json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}, "cursor": cursor})
}

/// The result of a poll that succeeded.
fn ok(reply: &Value) -> &Value {
    assert!(reply.get("error").is_none(), "{reply}");
    assert_eq!(reply["result"]["resultType"], "complete");
    &reply["result"]
}

fn cursor(reply: &Value) -> String {
    ok(reply)["cursor"].as_str().unwrap().to_owned()
}

fn seqs_of(reply: &Value) -> Vec<String> {
    ok(reply)["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|event| event["eventId"].as_str().unwrap().to_owned())
        .collect()
}

fn failure(reply: &Value) -> (i64, &str) {
    (
        reply["error"]["code"].as_i64().expect("an error"),
        reply["error"]["message"].as_str().unwrap(),
    )
}

fn assert_invalid(reply: &Value, message: &str) {
    assert_eq!(
        failure(reply),
        (-32602, format!("Invalid params: {message}").as_str())
    );
    assert!(reply["error"].get("data").is_none());
}

#[test]
fn the_events_methods_are_modern_only() {
    let (server, _) = server();
    let api = BusApi::new();
    let closed = AtomicBool::new(false);
    for method in [
        "events/list",
        "events/poll",
        "events/stream",
        "events/subscribe",
        "events/unsubscribe",
    ] {
        let reply = server
            .handle(
                &request(1, method, r#"{"name":"layout.changed"}"#),
                &api,
                &closed,
            )
            .unwrap();
        let reply: Value = serde_json::from_str(reply.as_str()).unwrap();
        assert_eq!(reply["error"]["code"], -32601, "{method}");
    }
    let discover = modern_text(&server, &api, "server/discover", "{}");
    assert!(discover.contains(
        r#""extensions":{"io.modelcontextprotocol/skills":{},"io.modelcontextprotocol/events":{"listChanged":true}}"#
    ));
    let initialize = server
        .handle(&request(2, "initialize", "{}"), &api, &closed)
        .unwrap();
    assert!(!initialize.as_str().contains("events"));
    assert_eq!(
        ok(&modern(&server, &api, "events/list", "{}"))["events"]
            .as_array()
            .unwrap()
            .len(),
        BUILT_IN_TOPICS.len() + 1
    );
}

#[test]
fn an_unknown_modern_events_method_is_32601() {
    let (server, _) = server();
    let reply = modern(&server, &BusApi::new(), "events/watch", "{}");
    assert_eq!(failure(&reply), (-32601, "Method not found: events/watch"));
}

#[test]
fn events_list_is_each_built_in_topic_then_space_agent_events() {
    let (server, _) = server();
    let reply = modern(&server, &BusApi::new(), "events/list", "{}");
    let types = ok(&reply)["events"].as_array().unwrap();
    assert_eq!(types.len(), BUILT_IN_TOPICS.len() + 1);
    for (entry, topic) in types.iter().zip(BUILT_IN_TOPICS.iter()) {
        assert_eq!(entry["name"], topic.topic);
        assert_eq!(entry["description"], topic.description);
        assert_eq!(entry["delivery"], json!(["poll", "push"]));
        assert_eq!(
            entry["inputSchema"],
            json!({"type": "object", "properties": {}})
        );
        let schema: Value = serde_json::from_str(topic.schema).unwrap();
        assert_eq!(entry["payloadSchema"], schema);
    }
    let agent = types.last().unwrap();
    assert_eq!(agent["name"], "space.agent_events");
    assert_eq!(agent["delivery"], json!(["poll", "push"]));
    assert_eq!(agent["inputSchema"]["required"], json!(["topics"]));
    assert_eq!(agent["inputSchema"]["additionalProperties"], false);
    assert_eq!(agent["inputSchema"]["properties"]["topics"]["maxItems"], 16);
    assert_eq!(
        agent["payloadSchema"]["required"],
        json!(["topic", "source", "payload"])
    );
    assert!(agent["description"]
        .as_str()
        .unwrap()
        .contains("untrusted data"));
}

#[test]
fn one_page_of_events_list_has_no_cache_hints_or_next_cursor() {
    let (server, _) = server();
    let reply = modern(&server, &BusApi::new(), "events/list", "{}");
    let result = ok(&reply);
    assert!(result.get("ttlMs").is_none());
    assert!(result.get("cacheScope").is_none());
    assert!(result.get("nextCursor").is_none());
    let text = modern_text(&server, &BusApi::new(), "events/list", "{}");
    assert!(!text.contains("list_changed"));
}

#[test]
fn poll_from_null_starts_at_the_head_and_creates_the_bus() {
    let (server, _) = server();
    for params in [
        json!({"name": "layout.changed"}),
        json!({"name": "layout.changed", "cursor": null}),
    ] {
        let api = BusApi::new();
        assert_eq!(api.head(), None);
        let reply = poll(&server, &api, params);
        let result = ok(&reply);
        assert_eq!(result["events"], json!([]));
        assert_eq!(result["cursor"], "1.0");
        assert_eq!(result["truncated"], false);
        assert_eq!(result["hasMore"], false);
        assert_eq!(api.head(), Some(EventCursor { epoch: 1, seq: 0 }));
    }
}

#[test]
fn poll_after_emit_returns_the_events_after_the_cursor() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    let start = cursor(&poll(&server, &api, agents(None)));
    for topic in ["agent/one", "agent/two"] {
        let reply = modern(
            &server,
            &api,
            "tools/call",
            &json!({"name": "emit_event", "arguments": {"topic": topic, "payload": {"n": 1}}})
                .to_string(),
        );
        assert_eq!(ok(&reply)["isError"], false, "{reply}");
    }
    let reply = poll(&server, &api, agents(Some(&start)));
    assert_eq!(seqs_of(&reply), ["1:1", "1:2"]);
    assert_eq!(cursor(&reply), "1.2");
    let again = poll(&server, &api, agents(Some("1.2")));
    assert!(seqs_of(&again).is_empty());
    assert_eq!(cursor(&again), "1.2");
    assert_eq!(ok(&again)["truncated"], false);
}

#[test]
fn poll_occurrences_carry_event_id_timestamp_exact_data_and_combine_meta() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    let start = cursor(&poll(&server, &api, json!({"name": "layout.changed"})));
    api.publish(BuiltIn::LayoutChanged { layout_revision: 3 });
    let reply = poll(
        &server,
        &api,
        json!({"name": "layout.changed", "cursor": start}),
    );
    let event = &ok(&reply)["events"][0];
    assert_eq!(event["eventId"], "1:1");
    assert_eq!(event["name"], "layout.changed");
    assert_eq!(event["timestamp"], "2023-11-14T22:13:20.123Z");
    assert_eq!(event["timestamp"], format_rfc3339_ms(1_700_000_000_123));
    assert_eq!(event["data"], json!({"layout_revision": 3}));
    let meta = &event["_meta"]["com.squashmerge.combine/event"];
    assert_eq!(meta["source"], json!({"type": "daemon"}));
    assert_eq!(meta["provenance"], "daemon");
    assert_eq!(event.as_object().unwrap().len(), 5);

    let payload = r#"{"n":1e400,"k":1,"k":2}"#;
    api.append("agent/raw", payload, Some("t2"));
    let text = modern_text(
        &server,
        &api,
        "events/poll",
        &json!({"name": "space.agent_events", "input": {"topics": ["agent/raw"]}, "cursor": "1.1"})
            .to_string(),
    );
    assert!(
        text.contains(&format!(r#""payload":{payload}}}"#)),
        "{text}"
    );
}

#[test]
fn agent_events_occurrences_carry_topic_source_and_payload_in_data() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    api.append("agent/build.done", r#"{"ok":true}"#, Some("t2"));
    api.append("agent/loose", "{}", None);
    let reply = poll(&server, &api, agents(Some("1.0")));
    let events = ok(&reply)["events"].as_array().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(
        events[0],
        json!({
            "eventId": "1:1",
            "name": "space.agent_events",
            "timestamp": "2023-11-14T22:13:20.123Z",
            "data": {
                "topic": "agent/build.done",
                "source": {"type": "agent", "terminal": "fake:t2"},
                "payload": {"ok": true}
            }
        })
    );
    assert_eq!(
        events[1]["data"]["source"],
        json!({"type": "agent", "terminal": null})
    );
    assert!(events[1].get("_meta").is_none());
}

fn append_many(api: &BusApi, count: usize) {
    for _ in 0..count {
        api.append("agent/x", "{}", None);
    }
}

#[test]
fn poll_truncates_when_the_ring_evicted_the_cursor() {
    let (server, _) = cwd_server();
    let api = BusApi::with_limits(EventLimits {
        ring_events: 4,
        ..EventLimits::default()
    });
    append_many(&api, 6);
    let reply = poll(&server, &api, agents(Some("1.1")));
    assert_eq!(seqs_of(&reply), ["1:3", "1:4", "1:5", "1:6"]);
    assert_eq!(ok(&reply)["truncated"], true);
    assert_eq!(cursor(&reply), "1.6");
    let edge = poll(&server, &api, agents(Some("1.2")));
    assert_eq!(seqs_of(&edge), ["1:3", "1:4", "1:5", "1:6"]);
    assert_eq!(ok(&edge)["truncated"], false);
}

#[test]
fn poll_truncates_a_cursor_from_another_epoch() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    append_many(&api, 3);
    let reply = poll(&server, &api, agents(Some("2.1")));
    assert_eq!(seqs_of(&reply), ["1:1", "1:2", "1:3"]);
    assert_eq!(ok(&reply)["truncated"], true);
    assert_eq!(cursor(&reply), "1.3");
}

#[test]
fn poll_truncates_a_cursor_past_the_head() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    append_many(&api, 3);
    let reply = poll(&server, &api, agents(Some("1.99")));
    assert_eq!(seqs_of(&reply), ["1:1", "1:2", "1:3"]);
    assert_eq!(ok(&reply)["truncated"], true);
    assert_eq!(cursor(&reply), "1.3");
}

#[test]
fn poll_has_more_when_max_events_cuts_it() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    append_many(&api, 5);
    let mut params = agents(Some("1.0"));
    params["maxEvents"] = json!(2);
    let first = poll(&server, &api, params);
    assert_eq!(seqs_of(&first), ["1:1", "1:2"]);
    assert_eq!(ok(&first)["hasMore"], true);
    assert_eq!(cursor(&first), "1.2");
    let mut params = agents(Some(&cursor(&first)));
    params["maxEvents"] = json!(3);
    let rest = poll(&server, &api, params);
    assert_eq!(seqs_of(&rest), ["1:3", "1:4", "1:5"]);
    assert_eq!(ok(&rest)["hasMore"], false);
    assert_eq!(cursor(&rest), "1.5");
}

#[test]
fn poll_max_events_defaults_to_50_and_allows_256() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    append_many(&api, 300);
    let default = poll(&server, &api, agents(Some("1.0")));
    assert_eq!(seqs_of(&default).len(), 50);
    assert_eq!(ok(&default)["hasMore"], true);
    let mut params = agents(Some("1.0"));
    params["maxEvents"] = json!(256);
    let most = poll(&server, &api, params);
    assert_eq!(seqs_of(&most).len(), 256);
    assert_eq!(ok(&most)["hasMore"], true);

    let exact = BusApi::new();
    append_many(&exact, 50);
    let all = poll(&server, &exact, agents(Some("1.0")));
    assert_eq!(seqs_of(&all).len(), 50);
    assert_eq!(ok(&all)["hasMore"], false);

    for bad in [0, 257] {
        let mut params = agents(Some("1.0"));
        params["maxEvents"] = json!(bad);
        assert_invalid(
            &poll(&server, &api, params),
            "maxEvents must be an integer from 1 to 256",
        );
    }
}

#[test]
fn poll_has_more_when_the_768_kib_cap_cuts_it() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    append_many(&api, 9);
    let pad = format!(r#"{{"pad":"{}"}}"#, "x".repeat(16_000 - 10));
    assert_eq!(pad.len(), 16_000);
    for _ in 0..64 {
        api.append("agent/big", &pad, None);
    }
    let mut params = agents(Some("1.9"));
    params["maxEvents"] = json!(256);
    let reply = poll(&server, &api, params);
    let result = ok(&reply);
    let events = result["events"].as_array().unwrap();
    let length = serde_json::to_string(&events[0]).unwrap().len();
    assert_eq!(result["hasMore"], true);
    assert!(events.len() < 64, "{}", events.len());
    let actual = serde_json::to_string(result).unwrap().len();
    assert!(actual < CAP, "{actual}");
    let slack = (41 - result["cursor"].as_str().unwrap().len()) + 3;
    assert!(actual + 1 + length + slack >= CAP, "{actual} {length}");
}

#[test]
fn poll_answers_next_poll_ms_2000_and_no_caching_hints() {
    let (server, _) = server();
    let reply = poll(&server, &BusApi::new(), json!({"name": "layout.changed"}));
    let result = ok(&reply);
    assert_eq!(result["nextPollMs"], 2000);
    assert!(result.get("ttlMs").is_none());
    assert!(result.get("cacheScope").is_none());
}

#[test]
fn poll_floors_events_by_max_age_ms() {
    let (server, _) = cwd_server();
    let api = BusApi::new();
    api.set_now(1_000);
    api.append("agent/x", "{}", None);
    api.set_now(5_000);
    api.append("agent/x", "{}", None);
    api.set_now(6_000);
    let with = |age: Value| {
        let mut params = agents(Some("1.0"));
        params["maxAgeMs"] = age;
        poll(&server, &api, params)
    };
    let young = with(json!(1_500));
    assert_eq!(seqs_of(&young), ["1:2"]);
    assert_eq!(cursor(&young), "1.2");
    assert_eq!(seqs_of(&with(json!(5_000))), ["1:1", "1:2"]);
    let none = with(json!(0));
    assert!(seqs_of(&none).is_empty());
    assert_eq!(cursor(&none), "1.2");
    assert_eq!(seqs_of(&with(json!(9_007_199_254_740_991_u64))).len(), 2);
    assert_eq!(seqs_of(&with(Value::Null)).len(), 2);
}

/// Appends, in one order, an event of each kind a terminal caller treats differently, then
/// polls each type from `start`. It returns the event ids each poll got.
fn polls_of_each_type(server: &McpServer) -> [Vec<String>; 4] {
    let api = BusApi::new();
    let start = cursor(&poll(server, &api, json!({"name": "layout.changed"})));
    let t1 = || TermId("fake:t1".to_owned());
    let t2 = || TermId("fake:t2".to_owned());
    api.append("agent/x", "{}", Some("t1"));
    api.append("agent/x", "{}", None);
    api.append("agent/x", "{}", Some("t2"));
    api.publish(BuiltIn::AgentTurn {
        terminal: t1(),
        turn: 1,
        state: combined::model::AgentState::Done,
    });
    api.publish(BuiltIn::AgentTurn {
        terminal: t2(),
        turn: 1,
        state: combined::model::AgentState::Done,
    });
    api.publish(BuiltIn::TerminalRestarted { terminal: t1() });
    api.publish(BuiltIn::LayoutChanged { layout_revision: 9 });
    let head = api.head().unwrap().seq;
    let polled = |params: Value| {
        let mut params = params;
        params["cursor"] = json!(start);
        let reply = poll(server, &api, params);
        assert_eq!(cursor(&reply), format!("1.{head}"));
        seqs_of(&reply)
    };
    [
        polled(json!({"name": "space.agent_events", "input": {"topics": ["agent/*"]}})),
        polled(json!({"name": "agent.turn"})),
        polled(json!({"name": "terminal.restarted"})),
        polled(json!({"name": "layout.changed"})),
    ]
}

#[test]
fn poll_never_returns_a_terminal_callers_own_events() {
    let (server, _) = server();
    let [agent_events, turns, restarted, layout] = polls_of_each_type(&server);
    assert_eq!(agent_events, ["1:2", "1:3"]);
    assert_eq!(turns, ["1:5"]);
    assert!(restarted.is_empty());
    assert_eq!(layout, ["1:7"]);
}

#[test]
fn a_cwd_caller_polls_with_no_self_filter() {
    let (server, _) = cwd_server();
    let [agent_events, turns, restarted, layout] = polls_of_each_type(&server);
    assert_eq!(agent_events, ["1:1", "1:2", "1:3"]);
    assert_eq!(turns, ["1:4", "1:5"]);
    assert_eq!(restarted, ["1:6"]);
    assert_eq!(layout, ["1:7"]);
}

#[test]
fn poll_refuses_bad_cursors_with_invalid_params() {
    let (server, _) = server();
    let api = BusApi::new();
    let bad = [
        json!(5),
        json!(true),
        json!([]),
        json!({}),
        json!(""),
        json!("1"),
        json!("1."),
        json!(".1"),
        json!("a.b"),
        json!("01.2"),
        json!("1.02"),
        json!("1.2.3"),
        json!("-1.2"),
        json!("1.-2"),
        json!(" 1.2"),
        json!("1.2 "),
        json!("+1.2"),
        json!("1e3.2"),
        json!("18446744073709551616.1"),
        json!(format!("1.{}", "1".repeat(63))),
    ];
    for cursor in bad {
        let reply = poll(
            &server,
            &api,
            json!({"name": "layout.changed", "cursor": cursor}),
        );
        assert_invalid(
            &reply,
            "cursor must be null or a cursor this server returned",
        );
    }
    for good in ["0.0", "18446744073709551615.0", "1.18446744073709551615"] {
        let reply = poll(
            &server,
            &api,
            json!({"name": "layout.changed", "cursor": good}),
        );
        assert_eq!(ok(&reply)["truncated"], true, "{good}");
    }
}

#[test]
fn poll_refuses_bad_arguments_with_invalid_params() {
    let (server, _) = server();
    let api = BusApi::new();
    let raw = |params: &str| modern(&server, &api, "events/poll", params);
    assert_invalid(&raw("{}"), "name is required");
    assert_invalid(&raw(r#"{"name":null}"#), "name is required");
    let reply = raw(r#"{"name":5}"#);
    assert_eq!(failure(&reply).0, -32602);
    assert!(failure(&reply)
        .1
        .starts_with("Invalid params: invalid type"));
    let reply = raw(r#"{"name":"layout.changed","name":"layout.changed"}"#);
    assert_eq!(failure(&reply).0, -32602);
    assert!(failure(&reply).1.contains("duplicate field"));
    // A repeated member is refused whether the method names it or not.
    for repeated in [
        r#"{"name":"layout.changed","extra":1,"extra":1}"#,
        r#"{"extra":1,"name":"layout.changed","extra":{"a":[1]}}"#,
        r#"{"name":"layout.changed","maxEvents":5,"maxEvents":5}"#,
    ] {
        let reply = raw(repeated);
        assert_eq!(failure(&reply).0, -32602, "{repeated}");
        assert!(
            failure(&reply)
                .1
                .starts_with("Invalid params: duplicate field `"),
            "{repeated}: {reply}"
        );
    }
    // Distinct unknown members, and the same name inside two different members, are fine.
    ok(&raw(
        r#"{"name":"layout.changed","extra":{"k":1},"other":{"k":2}}"#,
    ));

    let layout = |extra: Value| {
        let mut params = json!({"name": "layout.changed"});
        for (key, value) in extra.as_object().unwrap() {
            params[key] = value.clone();
        }
        poll(&server, &api, params)
    };
    for input in [json!("x"), json!(5), json!([]), json!(true)] {
        assert_invalid(
            &layout(json!({ "input": input })),
            "input must be an object or null",
        );
    }
    for input in [Value::Null, json!({}), json!({"anything": [1, 2]})] {
        ok(&layout(json!({ "input": input })));
    }
    ok(&layout(json!({"extra": 1, "_note": [1]})));

    let agent = |input: Value| {
        let mut params = json!({"name": "space.agent_events"});
        if !input.is_null() {
            params["input"] = input;
        }
        poll(&server, &api, params)
    };
    let takes = "space.agent_events takes input {topics}: 1 to 16 agent/ patterns";
    for input in [
        Value::Null,
        json!([]),
        json!("x"),
        json!({}),
        json!({"topics": null}),
        json!({"topics": "agent/*"}),
        json!({"topics": [1]}),
        json!({"topics": ["agent/*"], "extra": 1}),
        // serde's positional form of the input struct is not an object.
        json!([["agent/*"]]),
        json!([["agent/*"], 1]),
    ] {
        assert_invalid(&agent(input), takes);
    }
    let repeated =
        raw(r#"{"name":"space.agent_events","input":{"topics":["agent/*"],"topics":["agent/*"]}}"#);
    assert_invalid(&repeated, takes);
    assert_invalid(
        &agent(json!({"topics": []})),
        "input.topics holds 1 to 16 patterns",
    );
    let seventeen: Vec<String> = (0..17).map(|n| format!("agent/{n}")).collect();
    assert_invalid(
        &agent(json!({ "topics": seventeen })),
        "input.topics holds 1 to 16 patterns",
    );
    assert_invalid(
        &agent(json!({"topics": ["agent/*", ""]})),
        "each pattern is 1 to 128 bytes",
    );
    assert_invalid(
        &agent(json!({"topics": [format!("agent/{}", "a".repeat(123))]})),
        "each pattern is 1 to 128 bytes",
    );
    assert_invalid(
        &agent(json!({"topics": ["Agent/X"]})),
        "a pattern is an exact topic, or a prefix ending in .* or /*, of a-z, 0-9, _, ., - and /, starting with a letter or digit",
    );
    for topic in ["layout.changed", "agent.*", "*", "panel/x"] {
        let reply = agent(json!({ "topics": [topic] }));
        assert_eq!(failure(&reply).0, -32602, "{topic}");
    }
    assert_invalid(
        &agent(json!({"topics": ["layout.changed"]})),
        "space.agent_events patterns start with agent/",
    );

    let with = |key: &str, value: Value| {
        let mut params = json!({"name": "layout.changed"});
        params[key] = value;
        poll(&server, &api, params)
    };
    for bad in [
        json!(0),
        json!(257),
        json!(-1),
        json!(1.5),
        json!("5"),
        json!(true),
        json!([]),
    ] {
        assert_invalid(
            &with("maxEvents", bad),
            "maxEvents must be an integer from 1 to 256",
        );
    }
    // `null` is absent, as for every optional member: the default of 50 applies.
    ok(&with("maxEvents", Value::Null));
    for bad in [
        json!(-1),
        json!(1.5),
        json!("5"),
        json!(true),
        json!(9_007_199_254_740_992_u64),
    ] {
        assert_invalid(
            &with("maxAgeMs", bad),
            "maxAgeMs must be an integer from 0 to 9007199254740991",
        );
    }
    ok(&with("maxAgeMs", Value::Null));
    ok(&with("maxAgeMs", json!(0)));

    let order = |params: Value| poll(&server, &api, params);
    let unknown = order(json!({"name": "nope", "input": 5, "cursor": 5, "maxEvents": 0}));
    assert_eq!(failure(&unknown).0, -32023);
    let input_first =
        order(json!({"name": "layout.changed", "input": 5, "cursor": 5, "maxEvents": 0}));
    assert_invalid(&input_first, "input must be an object or null");
    let cursor_first =
        order(json!({"name": "layout.changed", "cursor": 5, "maxEvents": 0, "maxAgeMs": -1}));
    assert_invalid(
        &cursor_first,
        "cursor must be null or a cursor this server returned",
    );
    let events_first = order(json!({"name": "layout.changed", "maxEvents": 0, "maxAgeMs": -1}));
    assert_invalid(&events_first, "maxEvents must be an integer from 1 to 256");
}

#[test]
fn a_stopped_api_is_32603() {
    let (server, _) = server();
    let reply = poll(
        &server,
        &EventsApi::new(),
        json!({"name": "layout.changed"}),
    );
    assert_eq!(failure(&reply), (-32603, "Internal error: stopped"));
}

#[test]
fn an_unknown_event_name_is_32023() {
    let (server, _) = server();
    let api = BusApi::new();
    for name in [
        "nope",
        "agent/x",
        "space.agent_events ",
        "Layout.Changed",
        "",
    ] {
        let reply = poll(&server, &api, json!({ "name": name }));
        assert_eq!(
            failure(&reply),
            (-32023, format!("Unknown event: {name}").as_str()),
            "{name:?}"
        );
        assert_eq!(reply["error"]["data"], json!({"kind": "event"}));
    }
    let long = "n".repeat(500);
    let reply = poll(&server, &api, json!({ "name": long }));
    assert_eq!(
        failure(&reply).1,
        format!("Unknown event: {}", "n".repeat(128))
    );
    assert_eq!(api.head(), None);
}

#[test]
fn events_subscribe_and_unsubscribe_are_32026_webhook() {
    let (server, _) = server();
    let api = BusApi::new();
    for method in ["events/subscribe", "events/unsubscribe"] {
        for params in [
            "{}",
            r#"{"name":"layout.changed","delivery":{"mode":"webhook"}}"#,
        ] {
            let reply = modern(&server, &api, method, params);
            assert_eq!(
                failure(&reply),
                (
                    -32026,
                    "Unsupported: Combine delivers events by poll and push, not by webhook"
                ),
                "{method}"
            );
            assert_eq!(
                reply["error"]["data"],
                json!({"feature": "deliveryMode", "value": "webhook"})
            );
            assert!(reply["result"].is_null());
        }
    }
}

#[test]
fn polls_and_lists_write_no_audit_line() {
    let (server, audit) = server();
    let api = BusApi::new();
    modern(&server, &api, "events/list", "{}");
    poll(&server, &api, agents(None));
    poll(
        &server,
        &api,
        json!({"name": "layout.changed", "cursor": "1.0"}),
    );
    poll(&server, &api, json!({"name": "nope"}));
    modern(&server, &api, "events/subscribe", "{}");
    assert_eq!(audit.lines(), Vec::<String>::new());
}

#[test]
fn events_stream_refuses_repeated_members_and_a_positional_input() {
    let (server, _) = server();
    let api = BusApi::new();
    let stream = |params: &str| modern(&server, &api, "events/stream", params);
    for repeated in [
        r#"{"name":"layout.changed","name":"layout.changed"}"#,
        r#"{"name":"layout.changed","heartbeatMs":5000,"heartbeatMs":5000}"#,
        r#"{"name":"layout.changed","extra":1,"extra":2}"#,
    ] {
        let reply = stream(repeated);
        assert_eq!(failure(&reply).0, -32602, "{repeated}");
        assert!(
            failure(&reply)
                .1
                .starts_with("Invalid params: duplicate field `"),
            "{repeated}: {reply}"
        );
    }
    let takes = "space.agent_events takes input {topics}: 1 to 16 agent/ patterns";
    for input in [
        r#"[["agent/*"]]"#,
        r#"{"topics":["agent/*"],"topics":["agent/x"]}"#,
    ] {
        let reply = stream(&format!(
            r#"{{"name":"space.agent_events","input":{input}}}"#
        ));
        assert_invalid(&reply, takes);
    }
}

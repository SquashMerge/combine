#![cfg(feature = "test-support")]
//! Data panels on the client wire: a plugin panel's result announced in `panels`, pulled in one
//! frame with `get_panel_result`, its execution manifest and the user's approval, and the scratch
//! records panel the daemon never places. Over the running server with a held loader engine.

mod common;
mod daemon_support;
mod mcp_era;
mod mcp_support;
mod panel_support;
mod plugin_support;

use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant};

use combine_protocol::{
    read_message, write_message, ApprovePanel, Attach, AttachRequestOptions, AttachmentId,
    ClientMessage, ClosePanel, DaemonMessage, Display, ErrorCode, ErrorMessage,
    GetExecutionManifest, GetKind, GetPanelResult, Input, PageRequestedOutcome, PanelLifetime,
    PanelState, ParamSource, PluginAvailability, RefreshKind, Renderer, ReopenPanel, RequestId,
    RequestPage, ResultMark, SaveSetting, TermId, UnwatchLayout, WatchLayout, WireMessage,
};
use combined::adapters::fs::host_trust::FsHostTrust;
use combined::core::{
    descriptor_hash, panel_result, records_file, ColumnSpec, Descriptor, DescriptorSpec, LastGood,
    PanelCreate, PluginPanelStatus, RecordTypeRegistry, ResultKind, RunDescriptor, TrustView,
    RESULT_MAX_BYTES, TRIMMED_REASON,
};
use combined::model::{
    parse_space_settings, plugin_hash, Lifetime, ManifestApproval, Millis, Origin, PanelBody,
    PluginInstall, Release, Scope, SpaceId, TrustFile,
};
use combined::ports::{
    CliAnswer, CliCall, CliSources, CliValue, DiagramFailure, DiagramVerdict, FailureCode,
    HostTrust, LoaderEngine, LoaderEngineError, LoaderRequest, LoaderRun, RecordSchema, RunFence,
    ScheduledLoaderRequest, ScheduledLoaderRun, SourceCatalog, StreamRefusal, StreamSpec,
    TraceOutcome, TrustState, ViewCheck, ViewCheckError, ViewDiagnostic,
};
use combined::testing::{attach, wait_until, HeldLoaderEngine, ShortTempDir, WireClient};
use combined::wiring::loader::build_view_check;
use panel_support::{markdown, named, StallingStore, StoreOp, ANSWER_WAIT};
use plugin_support::{
    as_of_ms, entry, finished_ms, layout_names, log_result, row_result, settings_text, World,
    QUIET, SETTINGS,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const KIND_PLUGIN: &str = r#"{"version":1,"name":"shapes","release":"1.0.0","kinds":["dot"]}"#;
const FILL_PLUGIN: &str = r#"{"version":1,"name":"drawing","release":"1.0.0","panels":{
"dots":{"title":"Dots","kind":"shapes@1/dot","loader":"l.js"},
"alternate":{"title":"Other dots","kind":"shapes@1/dot","loader":"l.js"}}}"#;
const DOTS: &str = r#"{"version":1,"title":"Dots","record":{"type":"object","required":["x"],"properties":{"x":{"type":"integer"}}},"view":{}}"#;

fn install_dot_kind(world: &World, definition: &str) {
    world.trust.install(
        Scope::Host,
        &[("plugin.json", KIND_PLUGIN), ("kinds/dot.json", definition)],
    );
}

fn install_dot_panel(world: &World, definition: &str) {
    install_dot_kind(world, definition);
    world.trust.install(
        Scope::Host,
        &[
            ("plugin.json", FILL_PLUGIN),
            ("l.js", plugin_support::LOADER),
        ],
    );
    world.panel("dots", "drawing@1/dots");
}

fn dot_hash(definition: &str) -> String {
    combined::core::parse_kind(
        combined::model::KindId::parse("shapes/dot").unwrap(),
        1,
        definition.as_bytes(),
    )
    .unwrap()
    .kind_hash()
    .to_owned()
}

fn kind_on(
    world: &World,
    client: &mut WireClient,
    request: u64,
    hash: &str,
) -> Result<combine_protocol::Kind, ErrorMessage> {
    client.send(&ClientMessage::GetKind(GetKind {
        request: RequestId(request),
        hash: hash.to_owned(),
    }));
    world
        .next(client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Kind(reply) if reply.request == RequestId(request) => {
                Some(Ok(reply.clone()))
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(request)) => {
                Some(Err(error.clone()))
            }
            _ => None,
        })
        .expect("the kind lookup must settle")
}

#[test]
fn a_listed_fill_and_a_retained_result_can_name_different_definitions() {
    let mut world = World::start();
    let wide = format!(
        "{}{} }}",
        &DOTS[..DOTS.len() - 1],
        " ".repeat(65_536 - DOTS.len() - 1)
    );
    assert_eq!(wide.len(), 65_536);
    let first_hash = dot_hash(&wide);
    install_dot_panel(&world, &wide);
    let ready = world.watch_entry("dots", |panel| panel.state == PanelState::Untrusted);
    let fill = ready.plugin.unwrap().kind.unwrap();
    assert_eq!(fill.id, "shapes/dot");
    assert_eq!(fill.hash, first_hash);
    assert_eq!(world.kind(&first_hash).unwrap().definition.as_str(), wide);

    world.run_to_result("dots", 0, r#"[{"x":1}]"#);
    let first = announced(&world, "dots").result_id;
    assert_eq!(
        world.result("dots", first).unwrap().kind_hash.as_deref(),
        Some(first_hash.as_str())
    );

    let changed = DOTS.replace(r#""view":{}"#, r#""view":{"node":"diff","patch":"/patch"}"#);
    let new_hash = dot_hash(&changed);
    install_dot_kind(&world, &changed);
    let new = world
        .entry_until("dots", |panel| {
            panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.kind.as_ref())
                .is_some_and(|kind| kind.hash == new_hash)
        })
        .plugin
        .unwrap();
    assert_eq!(new.announcement.unwrap().result_id, first);
    assert_eq!(world.kind(&new_hash).unwrap().definition.as_str(), changed);
    let old = world.result("dots", first).unwrap();
    assert_eq!(old.kind_hash.as_deref(), Some(first_hash.as_str()));
    assert_eq!(old.descriptor.record_type, "shapes/dot@1");
    assert_eq!(
        (old.descriptor.columns, old.descriptor.x_axis),
        (None, None)
    );
    assert_eq!(world.kind(&first_hash).unwrap().definition.as_str(), wide);

    assert!(world.engine.wait_for_runs(2));
    world.finish(1, r#"[{"x":2,"patch":17}]"#);
    let failed = world.entry_until("dots", |p| p.error.is_some());
    assert_eq!(
        failed.error.unwrap().message,
        "step 2: the result at /0/patch must be a string or null"
    );
    let kept = failed.plugin.unwrap().announcement.unwrap();
    assert_eq!((kept.result_id, kept.mark), (first, ResultMark::Failed));
    assert_eq!(
        world.result("dots", first).unwrap().result.as_str(),
        old.result.as_str()
    );
    assert_eq!(world.kind(&first_hash).unwrap().definition.as_str(), wide);

    world.refresh("dots");
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, r#"[{"x":2,"patch":"+changed"}]"#);
    let next = world
        .entry_until("dots", |panel| {
            panel
                .plugin
                .as_ref()
                .and_then(|p| p.announcement.as_ref())
                .is_some_and(|draw| draw.result_id != first)
        })
        .plugin
        .unwrap()
        .announcement
        .unwrap()
        .result_id;
    assert_eq!(
        world.result("dots", next).unwrap().kind_hash.as_deref(),
        Some(new_hash.as_str())
    );
    expect_error(world.result("dots", first), ErrorCode::ResultGone);
    assert_eq!(
        expect_error(world.kind(&first_hash), ErrorCode::InvalidRequest),
        "the kind definition is not available"
    );

    world.trust.uninstall(&Scope::Host, "shapes");
    let grey = world
        .entry_until("dots", |panel| {
            panel
                .error
                .as_ref()
                .is_some_and(|error| error.code == "kind_missing")
        })
        .plugin
        .unwrap();
    assert_eq!(grey.kind, None);
    assert_eq!(grey.announcement.unwrap().mark, ResultMark::Failed);
    assert_eq!(
        world.result("dots", next).unwrap().kind_hash.as_deref(),
        Some(new_hash.as_str())
    );
    assert_eq!(world.kind(&new_hash).unwrap().definition.as_str(), changed);
    let after_restart = DOTS.replace("Dots", "Other dots");
    let after_restart_hash = dot_hash(&after_restart);
    install_dot_kind(&world, &after_restart);
    world.entry_until("dots", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|p| p.kind.as_ref())
            .is_some_and(|kind| kind.hash == after_restart_hash)
    });
    assert!(
        world.kind(&new_hash).is_ok(),
        "the live daemon still owns the old result"
    );
    world.rig.restart();
    world.client = world.rig.client();
    world.watch_entry("dots", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|p| p.kind.as_ref())
            .is_some_and(|kind| kind.hash == after_restart_hash)
    });
    assert_eq!(
        expect_error(world.kind(&new_hash), ErrorCode::InvalidRequest),
        "the kind definition is not available"
    );
    assert_eq!(
        world.kind(&after_restart_hash).unwrap().definition.as_str(),
        after_restart
    );
}

#[test]
fn own_scheduled_load_uses_the_resolved_schema_before_post_run_faults() {
    let mut world = World::start();
    install_dot_panel(&world, DOTS);
    world.watch();
    world.approve_directly("dots");
    assert!(world.engine.wait_for_runs(1));
    let request = world.engine.run(0).request;
    let Some(RecordSchema::Kind {
        record_type,
        schema,
    }) = request.record_schema
    else {
        panic!("expected a kind schema");
    };
    assert_eq!(record_type, "shapes/dot@1");
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&schema).unwrap(),
        serde_json::from_str::<serde_json::Value>(DOTS).unwrap()["record"]
    );
    assert!(!request.may_stream);
    world.finish(
        0,
        r#"{"type":"shapes/dot@1","records":[{"x":1},{"x":"bad"},{}],"unexpected":true}"#,
    );
    let failed = world.entry_until("dots", |panel| panel.state == PanelState::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.code, "invalid_output");
    assert!(
        error.message.contains("record 1") && error.message.contains("integer"),
        "{}",
        error.message
    );
    world.refresh("dots");
    assert!(world.engine.wait_for_runs(2));
    let capped = serde_json::Value::Array(vec![json!({"x": 1}); 1_000]).to_string();
    world.finish(1, &capped);
    let kept = announced(&world, "dots");
    assert!(kept.records_capped);
    assert_eq!((kept.records, kept.bytes), (1_000, capped.len() as u64));
}

#[test]
fn kind_hash_errors_are_correlated_but_bad_request_shapes_close() {
    let mut world = World::start();
    let error = world.kind(&"A".repeat(64)).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.attachment, None);
    assert_eq!(
        error.message,
        "the kind hash must be 64 lowercase hexadecimal digits"
    );
    assert_eq!(
        expect_error(world.kind(&"a".repeat(64)), ErrorCode::InvalidRequest),
        "the connection isn't watching that space"
    );
    world.watch();
    assert_eq!(
        expect_error(world.kind(&"a".repeat(64)), ErrorCode::InvalidRequest),
        "the kind definition is not available"
    );

    let mut raw = UnixStream::connect(&world.rig.socket).unwrap();
    raw.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
    combine_protocol::client_handshake(&mut raw.try_clone().unwrap(), &mut raw).unwrap();
    let json = br#"{"type":"get_kind","request":91,"hash":null}"#;
    raw.write_all(&((json.len() + 1) as u32).to_be_bytes())
        .unwrap();
    raw.write_all(&[1]).unwrap();
    raw.write_all(json).unwrap();
    let Some(DaemonMessage::Error(error)) = read_message(&mut raw).unwrap() else {
        panic!("expected malformed error");
    };
    assert_eq!(
        (error.code, error.request, error.attachment),
        (ErrorCode::Malformed, None, None)
    );
    assert!(read_message::<DaemonMessage, _>(&mut raw)
        .unwrap()
        .is_none());
}

#[test]
fn a_pending_kind_request_is_fenced_by_watch_identity() {
    let mut world = World::flushing(Duration::from_millis(500));
    install_dot_panel(&world, DOTS);
    world.watch_entry("dots", |panel| panel.state == PanelState::Untrusted);
    let hash = dot_hash(DOTS);
    let ask = |request| {
        ClientMessage::GetKind(GetKind {
            request: RequestId(request),
            hash: hash.clone(),
        })
    };
    let watch = |request| {
        ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(request),
            space: world.space.0.clone(),
        })
    };
    let mut raw = PausedClient::watching(&world);
    // Finish the initial batch, then supply consecutive commands before the next flush.
    raw.send(&[
        ask(20),
        watch(21),
        ask(22),
        ClientMessage::UnwatchLayout(UnwatchLayout {}),
        ask(23),
        watch(24),
        ask(25),
    ]);
    let mut replies = Vec::new();
    while replies.len() < 4 {
        match raw.recv() {
            DaemonMessage::Kind(reply) => {
                assert_eq!(reply.definition.as_str(), DOTS);
                replies.push((reply.request, true));
            }
            DaemonMessage::Error(error) => {
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                assert_eq!(error.message, "the connection isn't watching that space");
                replies.push((error.request.unwrap(), false));
            }
            _ => {}
        }
    }
    assert_eq!(
        replies,
        [
            (RequestId(20), false),
            (RequestId(22), false),
            (RequestId(23), false),
            (RequestId(25), true)
        ]
    );

    raw.send(&[ask(26), watch(27)]);
    loop {
        match raw.recv() {
            DaemonMessage::Error(error) if error.request == Some(RequestId(26)) => {
                panic!("a same-space renewal preserves the captured read: {error:?}");
            }
            DaemonMessage::Kind(reply) if reply.request == RequestId(26) => {
                assert_eq!(reply.hash, hash);
                assert_eq!(reply.definition.as_str(), DOTS);
                break;
            }
            _ => {}
        }
    }
}

#[test]
fn switching_directly_to_another_listed_space_and_back_retires_the_first_watch() {
    let mut world = World::flushing(Duration::from_millis(500));
    let other = ShortTempDir::new();
    world.rig.spawn_terminal_in(other.path());
    world.rig.wait_listed(other.path());
    let other = SpaceId(other.path().to_str().unwrap().to_owned());
    install_dot_panel(&world, DOTS);
    world.watch_entry("dots", |panel| panel.state == PanelState::Untrusted);
    let mut other_watcher = world.rig.client();
    panel_support::watch_panels(&mut other_watcher, &other, 1);
    let mut raw = PausedClient::watching(&world);
    let hash = dot_hash(DOTS);
    let watch = |request, space: &SpaceId| {
        ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(request),
            space: space.0.clone(),
        })
    };
    let ask = |request| {
        ClientMessage::GetKind(GetKind {
            request: RequestId(request),
            hash: hash.clone(),
        })
    };
    raw.send(&[ask(20), watch(21, &other)]);
    let mut listed_other = false;
    loop {
        match raw.recv() {
            DaemonMessage::Layout(reply) if reply.request == Some(RequestId(21)) => {
                assert_eq!(reply.layout.space, other.0);
                listed_other = true;
            }
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(RequestId(20)));
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                assert_eq!(error.message, "the connection isn't watching that space");
                break;
            }
            DaemonMessage::Kind(reply) => panic!("a retired watch answered: {reply:?}"),
            _ => {}
        }
    }
    assert!(listed_other, "the switch must be to a listed space");
    raw.send(&[ask(22)]);
    loop {
        match raw.recv() {
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(RequestId(22)));
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                assert_eq!(error.message, "the kind definition is not available");
                break;
            }
            DaemonMessage::Kind(reply) => panic!("another space answered: {reply:?}"),
            _ => {}
        }
    }

    raw.send(&[
        watch(23, &world.space),
        ask(24),
        watch(25, &other),
        watch(26, &world.space),
        ask(27),
    ]);
    let mut refused = false;
    loop {
        match raw.recv() {
            DaemonMessage::Error(error) => {
                assert_eq!(error.request, Some(RequestId(24)));
                assert_eq!(error.code, ErrorCode::InvalidRequest);
                assert_eq!(error.message, "the connection isn't watching that space");
                refused = true;
            }
            DaemonMessage::Kind(reply) => {
                assert_eq!(reply.request, RequestId(27));
                assert_eq!(reply.definition.as_str(), DOTS);
                break;
            }
            _ => {}
        }
    }
    assert!(refused);
}

#[test]
fn kind_batches_release_their_slots_and_keep_materialized_replies_behind_a_blocked_writer() {
    for overflow in [false, true] {
        let mut world = World::flushing(Duration::from_millis(250));
        world.panel("p", "jira@1/log");
        install_dot_panel(&world, DOTS);
        world.watch_entry("dots", |panel| panel.state == PanelState::Untrusted);
        world.run_to_result("p", 0, &big_log_result());
        let id = announced(&world, "p").result_id;
        let hash = dot_hash(DOTS);
        let ask = |request| {
            ClientMessage::GetKind(GetKind {
                request: RequestId(request),
                hash: hash.clone(),
            })
        };
        let mut paused = PausedClient::watching(&world);
        // Everything the watch brings, so that the next bytes are the pull's.
        let (mut plugins, mut app_urls) = (false, false);
        while !(plugins && app_urls) {
            match paused.recv() {
                DaemonMessage::SpacePlugins(_) => plugins = true,
                DaemonMessage::AppUrls(_) => app_urls = true,
                _ => {}
            }
        }
        let stats = world.rig.server.stats();
        let connections = stats.connections();
        paused.send(&[paused.pull(10, id)]);
        paused.wait_for_bytes();
        // The large pull has started but does not fit in the socket's buffers. Leave its
        // writer blocked and let one whole Kind batch transfer into the writer channel.
        let at = stats.flushes();
        paused.send(&(20..36).map(ask).collect::<Vec<_>>());
        assert!(combined::testing::wait_until(ANSWER_WAIT, || stats
            .flushes()
            > at));
        paused.send(&(40..56).map(ask).collect::<Vec<_>>());
        assert_eq!(world.kind(&hash).unwrap().definition.as_str(), DOTS);
        assert_eq!(
            stats.connections(),
            connections,
            "a transferred batch no longer occupies panel-control slots"
        );

        if overflow {
            paused.send(&[ask(56)]);
            assert!(
                combined::testing::wait_until(daemon_support::BEFORE_WRITE_TIMEOUT, || {
                    stats.connections() < connections
                }),
                "the full writer channel did not let an extra request escape the control backlog"
            );
            continue;
        }

        world.trust.uninstall(&Scope::Host, "shapes");
        world.entry_until("dots", |panel| {
            panel
                .error
                .as_ref()
                .is_some_and(|e| e.code == "kind_missing")
        });
        assert!(world.kind(&hash).is_err());
        assert_eq!(stats.connections(), connections);
        let mut kinds = Vec::new();
        let mut refused = Vec::new();
        let mut pulled = false;
        while kinds.len() + refused.len() < 32 {
            match paused.recv() {
                DaemonMessage::PanelResult(reply) => {
                    assert_eq!(reply.request, RequestId(10));
                    pulled = true;
                }
                DaemonMessage::Kind(reply) => {
                    assert!(pulled);
                    assert_eq!(reply.hash, hash);
                    assert_eq!(reply.definition.as_str(), DOTS);
                    kinds.push(reply.request.0);
                }
                DaemonMessage::Error(error) => {
                    assert_eq!(error.code, ErrorCode::InvalidRequest);
                    assert_eq!(error.message, "the kind definition is not available");
                    refused.push(error.request.unwrap().0);
                }
                _ => {}
            }
        }
        assert_eq!(kinds, (20..36).collect::<Vec<_>>());
        assert_eq!(refused, (40..56).collect::<Vec<_>>());
    }
}

#[test]
fn kind_replies_share_the_unflushed_panel_control_limit() {
    let world = World::flushing(Duration::from_millis(500));
    let mut raw = PausedClient::watching(&world);
    let messages: Vec<_> = (20..37)
        .map(|n| {
            let request = RequestId(n);
            if n % 2 == 0 {
                ClientMessage::GetKind(GetKind {
                    request,
                    hash: "bad".to_owned(),
                })
            } else {
                ClientMessage::GetExecutionManifest(GetExecutionManifest {
                    request,
                    space: world.space.0.clone(),
                    panel: "absent".to_owned(),
                })
            }
        })
        .collect();
    raw.send(&messages);
    while let Some(reply) = read_message::<DaemonMessage, _>(&mut raw.stream).unwrap() {
        assert!(
            !matches!(reply, DaemonMessage::Kind(_) | DaemonMessage::Error(_)),
            "{reply:?}"
        );
    }
}

#[test]
fn kind_controls_follow_terminal_commands_and_precede_data_and_the_exact_pull() {
    let mut world = World::flushing(Duration::from_millis(500));
    install_dot_panel(&world, DOTS);
    world.watch();
    world.run_to_result("dots", 0, r#"[{"x":1}]"#);
    let id = announced(&world, "dots").result_id;
    let mut raw = PausedClient::watching(&world);
    raw.attach(&world.term);
    let hash = dot_hash(DOTS);
    world.rig.control.emit(&world.term, b"before the result");
    raw.send(&[
        ClientMessage::GetKind(GetKind {
            request: RequestId(21),
            hash,
        }),
        ClientMessage::EndSubscription(combine_protocol::EndSubscription {
            request: RequestId(22),
            space: world.space.0.clone(),
            terminal: Some(world.term.clone()),
            session: None,
        }),
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(23),
            space: world.space.0.clone(),
            panel: "dots".to_owned(),
            result_id: id,
        }),
    ]);
    let mut seen = Vec::new();
    loop {
        match raw.recv() {
            DaemonMessage::SubscriptionEnded(reply) if reply.request == RequestId(22) => {
                seen.push("terminal")
            }
            DaemonMessage::Kind(reply) if reply.request == RequestId(21) => seen.push("kind"),
            DaemonMessage::Data(data) if data.bytes.as_slice() == b"before the result" => {
                seen.push("data");
            }
            DaemonMessage::PanelResult(reply) if reply.request == RequestId(23) => {
                seen.push("result");
                break;
            }
            DaemonMessage::Error(error) => panic!("{error:?}"),
            _ => {}
        }
    }
    assert_eq!(seen, ["terminal", "kind", "data", "result"]);
}

#[test]
fn a_same_space_definition_stays_available_until_the_last_result_is_evicted() {
    let charge = DOTS.len() + 64 + 2 + shared_base_input_bound(true);
    let mut world = World::holding(2 * charge);
    install_dot_panel(&world, DOTS);
    world.panel("other-dots", "drawing@1/alternate");
    world.panel("pressure-one", "jira@1/log");
    world.panel("pressure-two", "jira@1/rows");
    world.watch();
    for (index, panel) in ["dots", "other-dots"].into_iter().enumerate() {
        world.run_to_result(panel, index, "[]");
        announced(&world, panel);
    }

    let old_hash = dot_hash(DOTS);
    let changed = DOTS.replace("Dots", "Pips");
    let new_hash = dot_hash(&changed);
    install_dot_kind(&world, &changed);
    world.entry_until("dots", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|p| p.kind.as_ref())
            .is_some_and(|kind| kind.hash == new_hash)
    });
    assert!(world.engine.wait_for_runs(4));
    let pressure = format!(
        "[{}]",
        " ".repeat(charge - shared_base_input_bound(false) - 2)
    );
    world.run_to_result("pressure-one", 4, &pressure);
    announced(&world, "pressure-one");
    assert_eq!(world.kind(&old_hash).unwrap().definition.as_str(), DOTS);
    world.run_to_result("pressure-two", 5, &pressure);
    announced(&world, "pressure-two");
    assert_eq!(
        expect_error(world.kind(&old_hash), ErrorCode::InvalidRequest),
        "the kind definition is not available"
    );
    assert_eq!(world.kind(&new_hash).unwrap().definition.as_str(), changed);
}

#[test]
fn closing_a_fill_leaves_no_lookup_source_in_a_skipped_folder_and_reopen_restores_it() {
    let mut world = World::start();
    install_dot_panel(&world, DOTS);
    world.write(
        "panels/skipped/panel.json",
        r#"{"version":2,"plugin":"drawing@1/dots"}"#,
    );
    let listed = |panels: &combine_protocol::Panels| {
        panels
            .panels
            .iter()
            .any(|p| p.id == "dots" && p.state == PanelState::Untrusted)
            && panels.skipped.iter().any(|p| p.panel == "skipped")
    };
    let mut ready = world.watch();
    if !listed(&ready) {
        ready = world.panels_until(listed);
    }
    let dot = entry(&ready, "dots");
    let hash = &dot.plugin.as_ref().unwrap().kind.as_ref().unwrap().hash;
    assert_eq!(world.kind(hash).unwrap().definition.as_str(), DOTS);

    let request = world.request();
    world.client.send(&ClientMessage::ClosePanel(ClosePanel {
        request,
        space: world.space.0.clone(),
        panel: "dots".to_owned(),
        revision: dot.revision,
    }));
    let closed = world.panels_until(|panels| panels.closed.iter().any(|p| p.id == "dots"));
    assert!(closed.panels.is_empty());
    assert!(closed.skipped.iter().any(|p| p.panel == "skipped"));
    assert_eq!(
        expect_error(world.kind(hash), ErrorCode::InvalidRequest),
        "the kind definition is not available"
    );

    let request = world.request();
    world.client.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request,
        space: world.space.0.clone(),
        panel: "dots".to_owned(),
        tile: None,
    }));
    let reopened = world.entry_until("dots", |panel| {
        panel.plugin.as_ref().is_some_and(|p| p.kind.is_some())
    });
    assert_eq!(reopened.plugin.unwrap().kind.unwrap().hash, *hash);
    assert_eq!(world.kind(hash).unwrap().definition.as_str(), DOTS);
}

#[test]
fn a_fill_omitted_to_fit_the_listing_frame_still_answers_kind_lookup() {
    let mut world = World::start();
    install_dot_panel(&world, DOTS);
    // Put the fill after enough failed diagrams to exhaust the real list frame.
    world
        .rig
        .check
        .answer_all(Ok(DiagramVerdict::Failed(DiagramFailure {
            code: FailureCode::Syntax,
            message: "\u{1}".repeat(1_024),
            line: Some(u32::MAX),
            column: Some(u32::MAX),
            snippet: Some("\u{1}".repeat(1_024)),
        })));
    let title = "\\\"".repeat(1_024);
    for index in 0..99 {
        let id = format!("{index:a>255}");
        world.write(
            &format!("panels/{id}/panel.json"),
            &format!(r#"{{"version":1,"renderer":"mermaid","title":"{title}"}}"#),
        );
        world.write(&format!("panels/{id}/content.md"), "x");
    }
    let is_trimmed = |panels: &combine_protocol::Panels| {
        panels
            .skipped
            .iter()
            .any(|p| p.panel == "dots" && p.reason == TRIMMED_REASON)
    };
    let mut trimmed = world.watch();
    if !is_trimmed(&trimmed) {
        trimmed = world.panels_until(is_trimmed);
    }
    assert!(!trimmed.panels.iter().any(|p| p.id == "dots"));
    let hash = dot_hash(DOTS);
    assert_eq!(world.kind(&hash).unwrap().definition.as_str(), DOTS);
}

fn install_fixture(
    config: &std::path::Path,
    file: &TrustFile,
    name: &str,
    files: &[(&str, &str)],
) -> TrustFile {
    let file = file
        .with_install(store_fixture(config, name, Scope::Host, files))
        .unwrap();
    std::fs::write(config.join("trust.json"), file.encode()).unwrap();
    file
}

fn store_fixture(
    config: &std::path::Path,
    name: &str,
    scope: Scope,
    files: &[(&str, &str)],
) -> PluginInstall {
    let refs: Vec<_> = files
        .iter()
        .map(|(path, text)| (*path, text.as_bytes()))
        .collect();
    let hash = plugin_hash(&refs);
    for (path, text) in files {
        let dest = config.join("plugins").join(&hash).join(path);
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        std::fs::write(dest, text).unwrap();
    }
    PluginInstall {
        scope,
        name: name.to_owned(),
        release: Release::parse("1.0.0").unwrap(),
        hash,
        at_ms: 1,
    }
}

fn message_until(
    client: &WireClient,
    mut select: impl FnMut(&DaemonMessage) -> bool,
) -> DaemonMessage {
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let message = client.recv_waiting(deadline.saturating_duration_since(Instant::now()));
        if select(&message) {
            return message;
        }
    }
}

fn panels_when(
    client: &WireClient,
    predicate: impl Fn(&combine_protocol::Panels) -> bool,
) -> combine_protocol::Panels {
    let DaemonMessage::Panels(panels) = message_until(
        client,
        |m| matches!(m, DaemonMessage::Panels(panels) if predicate(panels)),
    ) else {
        unreachable!()
    };
    panels
}

fn ask_manifest(
    client: &mut WireClient,
    space: &SpaceId,
    panel: &str,
    request: u64,
) -> combine_protocol::ExecutionManifest {
    client.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
        request: RequestId(request),
        space: space.0.clone(),
        panel: panel.to_owned(),
    }));
    let DaemonMessage::ExecutionManifest(manifest) = message_until(client, |m| match m {
        DaemonMessage::ExecutionManifest(m) => m.request == RequestId(request),
        DaemonMessage::Error(e) if e.request == Some(RequestId(request)) => panic!("{e:?}"),
        _ => false,
    }) else {
        unreachable!()
    };
    manifest
}

fn scheduled_status(
    rig: &panel_support::PanelRig,
    id: &str,
    ready: impl Fn(&PluginPanelStatus) -> bool,
) -> PluginPanelStatus {
    let mut last = None;
    assert!(
        wait_until(ANSWER_WAIT, || {
            last = rig
                .panels
                .plugin_panels(&rig.space)
                .unwrap()
                .into_iter()
                .find(|p| p.panel == id);
            last.as_ref().is_some_and(&ready)
        }),
        "{id} never reached the expected scheduled status: {last:?}"
    );
    last.unwrap()
}

fn approve_before_watch(
    rig: &panel_support::PanelRig,
    trust: &FsHostTrust,
    id: &str,
    panel_type: &str,
) {
    rig.store.write_outside(
        &rig.space,
        &plugin_support::panel_path(id),
        plugin_support::panel_json(panel_type).into_bytes(),
    );
    let status = scheduled_status(rig, id, |p| p.trust.is_some());
    trust
        .record(ManifestApproval {
            hash: status.trust.unwrap().manifest_hash,
            space: rig.space.0.clone(),
            panel: id.into(),
            origin: Origin::User,
            at_ms: 1,
            settings: BTreeMap::new(),
        })
        .unwrap();
}

const STEP_3_ROOT: &str =
    "step 3: the bound view at /text: Markdown: The source is larger than 204,800 bytes.";

#[test]
fn v2_first_dispatch_checks_the_markdown_byte_boundary_and_error_order_headlessly() {
    let markdown = |copies| json!({"node":"markdown","value":"{/body}".repeat(copies)});
    let body = r#"{extra:{},body:"a".repeat(4096)}"#;
    let unicode = r#"[{body:"😀".repeat(1024)}]"#;
    let over = json!({"node":"markdown","value":format!("{}x", "{/body}".repeat(50))});
    let cases = [
        ("inclusive", markdown(50), format!("[{body}]")),
        ("too-wide", markdown(51), format!("[{body}]")),
        ("one-over", over.clone(), format!("[{body}]")),
        ("unicode", markdown(50), unicode.into()),
        ("unicode-over", over, unicode.into()),
        (
            "offscreen",
            json!({"node":"stack","children":[{"node":"list","item":markdown(51)}]}),
            r#"Array.from({length:42}, (_, i) => ({body:i < 40 ? "small" : "界".repeat(1364)}))"#
                .into(),
        ),
        (
            "binding",
            json!({"node":"stack","children":[
                markdown(51), {"node":"text","value":"{/extra}"}
            ]}),
            format!("[{body}]"),
        ),
        ("schema", markdown(51), r#"[{body:17}]"#.into()),
        (
            "preflight",
            markdown(51),
            format!(
                r#"({{type:"shapes/preflight@1",records:[{body}],as_of:"2099-01-01T00:00:00Z"}})"#
            ),
        ),
    ];
    let mut manifest = json!({
        "version":1,"name":"shapes","release":"1.0.0","panels":{},
        "kinds":cases.iter().map(|(id, _, _)| id).collect::<Vec<_>>(),
    });
    let mut files = Vec::new();
    for (id, view, output) in &cases {
        let loader = format!("{id}.js");
        manifest["panels"][id] =
            json!({"title":id,"kind":format!("shapes@1/{id}"),"loader":loader});
        files.push((loader, format!("export default () => {output};")));
        files.push((
            format!("kinds/{id}.json"),
            json!({
                "version":1, "title":id, "view":view,
                "record":{"type":"object","required":["body"],"properties":{
                    "body":{"type":"string","maxLength":4096},"extra":{"type":"object"}
                }},
            })
            .to_string(),
        ));
    }
    files.push(("plugin.json".into(), manifest.to_string()));
    let refs: Vec<_> = files
        .iter()
        .map(|(p, text)| (p.as_str(), text.as_str()))
        .collect();
    let config = ShortTempDir::new();
    install_fixture(config.path(), &TrustFile::empty(), "shapes", &refs);
    let trust = FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), build_view_check());
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..Default::default()
    });
    rig.spawn_terminal();
    for (id, _, _) in &cases {
        approve_before_watch(&rig, &trust, id, &format!("shapes@1/{id}"));
    }
    let run = |id| {
        scheduled_status(&rig, id, |p| {
            p.run.as_ref().is_some_and(|run| run.last.is_some())
        })
        .run
        .unwrap()
    };
    let passed = run("inclusive");
    assert_eq!(
        passed.last.as_ref().unwrap().outcome,
        combined::core::RunOutcome::Ok
    );
    let good = passed.last_good.unwrap();
    assert_eq!(good.records, Some(1));
    assert_eq!(run("unicode").last_good.unwrap().records, Some(1));
    for (id, detail) in [
        ("too-wide", STEP_3_ROOT),
        ("one-over", STEP_3_ROOT),
        ("unicode-over", STEP_3_ROOT),
        ("offscreen", "step 3: the bound view at /children/0/items/40/item/text: Markdown: The source is larger than 204,800 bytes."),
        (
            "binding",
            "step 2: the result at /0/extra must be a string, number, boolean or null",
        ),
        (
            "schema",
            "record 0: the value at the pointer must be a string",
        ),
        (
            "preflight",
            "the value at the pointer is later than the run finished",
        ),
    ] {
        let refused = run(id);
        assert!(
            refused.last_good.is_none(),
            "{id} must fail without a client"
        );
        let last = refused.last.unwrap();
        assert_eq!(last.code.as_deref(), Some("invalid_output"));
        let message = last.message.unwrap();
        assert_eq!(message, detail);
    }
    let mut client = rig.client();
    let panels = selection_snapshot(&rig.space, &mut client, 1);
    assert_eq!(
        entry(&panels, "too-wide").error.as_ref().unwrap().message,
        STEP_3_ROOT
    );
    let result = panel_result_on(&rig.space, &mut client, 2, "inclusive", good.result_id).unwrap();
    assert_eq!(
        result.result.as_str(),
        format!(r#"[{{"extra":{{}},"body":"{}"}}]"#, "a".repeat(4096))
    );
    let draw = entry(&panels, "inclusive")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap();
    assert_eq!(
        (draw.as_of_ms, draw.finished_ms),
        (panel_support::START_WALL_MS, panel_support::START_WALL_MS)
    );
}

#[test]
fn v2_headless_binding_uses_dispatch_time_and_utc() {
    struct ClockGate {
        entered: mpsc::Sender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }
    impl CliSources for ClockGate {
        fn run(&self, call: CliCall) -> CliAnswer {
            assert_eq!(call.label, "clock");
            self.entered.send(()).unwrap();
            self.release
                .lock()
                .unwrap()
                .recv_timeout(ANSWER_WAIT)
                .unwrap();
            CliAnswer::value(
                "clock",
                CliValue::Json("null".into()),
                panel_support::START_WALL_MS,
                TraceOutcome::Ok,
            )
        }

        fn list_sources(&self) -> SourceCatalog {
            SourceCatalog::default()
        }
    }

    // 204,750 from the body, 22 padding, two 10-byte UTC dates and 8 for "just now".
    // Any nonzero offset pushes one year outside the four-digit unsigned range.
    // Using the terminal clock would instead append the 9 bytes of "1 min ago".
    let view = format!(
        "{}{}{{/first:time(date)}}{{/last:time(date)}}{{/at:relative}}",
        "{/body}".repeat(50),
        "x".repeat(22),
    );
    let definition = json!({
        "version":1,"title":"Clock","record":{"type":"object"},
        "view":{"node":"markdown","value":view}
    })
    .to_string();
    let config = ShortTempDir::new();
    install_fixture(
        config.path(),
        &TrustFile::empty(),
        "clock",
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"clock","release":"1.0.0","capabilities":{"cli":["clock"]},
                "kinds":["stamp"],"panels":{"stamp":{"title":"Clock","kind":"clock@1/stamp","loader":"l.js"}}}"#,
            ),
            ("kinds/stamp.json", &definition),
            (
                "l.js",
                r#"export default async ctx => {
                await ctx.cli.run("clock");
                return [{body:"a".repeat(4095),first:"0000-01-01T00:00:00Z",last:"9999-12-31T23:59:59Z",at:1700000000000}];
            }"#,
            ),
        ],
    );
    let trust = FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), build_view_check());
    let (entered, running) = mpsc::channel();
    let (release, waiting) = mpsc::channel();
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        sources: Some(Arc::new(ClockGate {
            entered,
            release: Mutex::new(waiting),
        })),
        ..Default::default()
    });
    rig.spawn_terminal();
    approve_before_watch(&rig, &trust, "clock", "clock@1/stamp");
    running.recv_timeout(ANSWER_WAIT).unwrap();
    let finished = panel_support::START_WALL_MS + 60_000;
    rig.wall.set(finished);
    release.send(()).unwrap();
    let run = scheduled_status(&rig, "clock", |p| p.run.as_ref().unwrap().last.is_some())
        .run
        .unwrap();
    let last = run.last.unwrap();
    assert_eq!(last.finished_unix_ms, finished);
    assert_eq!(last.outcome, combined::core::RunOutcome::Ok, "{last:?}");
    let good = run.last_good.unwrap();
    assert_eq!(good.records, Some(1));

    let refresh = rig.panels.refresh(&rig.space, "clock").unwrap();
    running.recv_timeout(ANSWER_WAIT).unwrap();
    release.send(()).unwrap();
    let run = scheduled_status(&rig, "clock", |p| {
        p.run
            .as_ref()
            .and_then(|run| run.last.as_ref())
            .is_some_and(|last| last.generation == refresh.generation)
    })
    .run
    .unwrap();
    assert_eq!(run.last.unwrap().message.as_deref(), Some(STEP_3_ROOT));
    assert_eq!(run.last_good.unwrap().result_id, good.result_id);
}

struct LoadPhase {
    phase: AtomicU64,
    stream: Option<StreamSpec>,
}

impl LoadPhase {
    fn set(&self, phase: u64) {
        self.phase.store(phase, Ordering::SeqCst);
    }
}

impl CliSources for LoadPhase {
    fn run(&self, call: CliCall) -> CliAnswer {
        assert_eq!(call.label, "phase");
        CliAnswer::value(
            &call.label,
            CliValue::Json(self.phase.load(Ordering::SeqCst).to_string().into()),
            panel_support::START_WALL_MS,
            TraceOutcome::Ok,
        )
    }

    fn list_sources(&self) -> SourceCatalog {
        SourceCatalog::default()
    }

    fn check_stream(&self, label: &str, _: &str) -> Result<StreamSpec, StreamRefusal> {
        self.stream
            .clone()
            .filter(|spec| spec.label == label)
            .ok_or(StreamRefusal::NotApproved)
    }
}

struct LoaderCalls {
    engine: Arc<dyn LoaderEngine>,
    scheduled: AtomicU64,
    lines: AtomicU64,
}

impl LoaderCalls {
    fn over(engine: Arc<dyn LoaderEngine>) -> Arc<Self> {
        Arc::new(Self {
            engine,
            scheduled: AtomicU64::new(0),
            lines: AtomicU64::new(0),
        })
    }

    fn scheduled(&self) -> u64 {
        self.scheduled.load(Ordering::SeqCst)
    }

    fn lines(&self) -> u64 {
        self.lines.load(Ordering::SeqCst)
    }
}

#[async_trait::async_trait]
impl LoaderEngine for LoaderCalls {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run(request).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        assert!(
            request.view.is_some(),
            "this fixture schedules only kind-bearing loads"
        );
        self.scheduled.fetch_add(1, Ordering::SeqCst);
        self.engine.run_scheduled(space, request, fence).await
    }

    async fn run_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.lines.fetch_add(1, Ordering::SeqCst);
        self.engine.run_lines(request, lines).await
    }
}

struct DefinitionChecks {
    checker: Arc<dyn ViewCheck>,
    count: AtomicU64,
}

impl ViewCheck for DefinitionChecks {
    fn check(
        &self,
        view: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
        self.count.fetch_add(1, Ordering::SeqCst);
        self.checker.check(view, expired, stop)
    }
}

fn ask_page(
    client: &mut WireClient,
    space: &SpaceId,
    request: u64,
    panel: &str,
    cursor: &str,
) -> PageRequestedOutcome {
    let request = RequestId(request);
    client.send(&ClientMessage::RequestPage(RequestPage {
        request,
        space: space.0.clone(),
        panel: panel.into(),
        cursor: cursor.into(),
    }));
    let DaemonMessage::PageRequested(reply) = message_until(client, |m| match m {
        DaemonMessage::PageRequested(m) => m.request == request,
        DaemonMessage::Error(e) if e.request == Some(request) => panic!("{e:?}"),
        _ => false,
    }) else {
        unreachable!()
    };
    reply.outcome
}

#[test]
fn v2_page_gate_checks_each_page_and_only_a_passing_refresh_replaces_it() {
    use combined::testing::FakeWallClock;
    use combined::wiring::loader::build_with_sources;

    for mode in ["append", "snapshot"] {
        let config = ShortTempDir::new();
        let definition = json!({
            "version":1,"title":"Paged issues","record":"combine/issue@1",
            "paging":{"mode":mode,"key":"/ref"},"view":{"node":"diff","patch":"/ext/pager/patch"}
        })
        .to_string();
        install_fixture(
            config.path(),
            &TrustFile::empty(),
            "pager",
            &[
                (
                    "plugin.json",
                    r#"{"version":1,"name":"pager","release":"1.0.0",
                "capabilities":{"cli":["phase"]},"kinds":["issues"],
                "panels":{"issues":{"title":"Paged issues","kind":"pager@1/issues","loader":"l.js"}}}"#,
                ),
                ("kinds/issues.json", &definition),
                (
                    "l.js",
                    r#"export default async ctx => {
                const phase = await ctx.cli.run("phase");
                const id = ctx.page.cursor ?? "first";
                const patch = (id === "third" && phase === 0) || (id === "first" && phase === 2)
                    ? { malformed: true } : "+hello";
                const next_cursor = {first:"second",second:"third",third:null}[id];
                return {type:"combine/issue@1", records:[{
                    ref:{backend:"pager",site:"example.test",scope:"demo/project",id},
                    title:"Issue",state:"Open",native_state:"open",url:"https://example.test/issue",
                    assignees:[],labels:[],updated_at:"1970-01-01T00:00:00Z",ext:{pager:{patch}}
                }], page:{next_cursor,truncated:false}};
            }"#,
                ),
            ],
        );
        let phase = Arc::new(LoadPhase {
            phase: AtomicU64::new(0),
            stream: None,
        });
        let definitions = Arc::new(DefinitionChecks {
            checker: build_view_check(),
            count: AtomicU64::new(0),
        });
        let trust =
            FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), definitions.clone());
        let loader = LoaderCalls::over(build_with_sources(
            Default::default(),
            Arc::new(FakeWallClock::new(panel_support::START_WALL_MS)),
            phase.clone(),
        ));
        let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
            host_trust: Some(trust.clone()),
            loader_engine: Some(loader.clone()),
            ..Default::default()
        });
        rig.spawn_terminal();
        approve_before_watch(&rig, &trust, "pages", "pager@1/issues");
        let first = scheduled_status(&rig, "pages", |p| {
            p.run.as_ref().unwrap().last_good.is_some()
        })
        .run
        .unwrap()
        .last_good
        .unwrap();
        let mut client = rig.client();
        selection_snapshot(&rig.space, &mut client, 1);
        let base = panel_result_on(&rig.space, &mut client, 2, "pages", first.result_id).unwrap();
        let PageRequestedOutcome::Published { result_id: second } =
            ask_page(&mut client, &rig.space, 3, "pages", "second")
        else {
            panic!("a valid second page must publish")
        };
        let kept = panel_result_on(&rig.space, &mut client, 4, "pages", second).unwrap();
        let why = "step 2: the result at /0/ext/pager/patch must be a string or null";
        assert_eq!(
            ask_page(&mut client, &rig.space, 5, "pages", "third"),
            PageRequestedOutcome::Failed {
                code: "invalid_output".into(),
                message: why.into()
            }
        );
        phase.set(1);
        let PageRequestedOutcome::Published { result_id: third } =
            ask_page(&mut client, &rig.space, 6, "pages", "third")
        else {
            panic!("a refused page must leave its offer intact")
        };
        let page = panel_result_on(&rig.space, &mut client, 7, "pages", third).unwrap();
        assert_eq!(page.kind_hash, base.kind_hash);
        assert_eq!(kept.kind_hash, base.kind_hash);
        assert_eq!(
            rig.events(&rig.space, None)
                .events
                .iter()
                .filter(|e| e.topic == "issue.refreshed")
                .count(),
            1
        );

        phase.set(2);
        rig.panels.refresh(&rig.space, "pages").unwrap();
        let failed = panels_when(&client, |p| entry(p, "pages").error.is_some());
        let panel = entry(&failed, "pages");
        assert_eq!(panel.error.as_ref().unwrap().message, why);
        let draw = panel
            .plugin
            .as_ref()
            .unwrap()
            .announcement
            .as_ref()
            .unwrap();
        assert_eq!(
            (draw.result_id, draw.mark),
            (first.result_id, ResultMark::Failed)
        );
        let counts = (loader.scheduled(), definitions.count.load(Ordering::SeqCst));
        assert_eq!(counts, (5, 1));
        let retained =
            panel_result_on(&rig.space, &mut client, 8, "pages", first.result_id).unwrap();
        assert_eq!(retained.result, base.result);
        assert_eq!(
            panel_result_on(&rig.space, &mut client, 9, "pages", third)
                .unwrap()
                .result,
            page.result
        );
        client.send(&ClientMessage::GetKind(GetKind {
            request: RequestId(11),
            hash: base.kind_hash.as_deref().unwrap().to_owned(),
        }));
        let DaemonMessage::Kind(kind) = message_until(
            &client,
            |m| matches!(m, DaemonMessage::Kind(k) if k.request == RequestId(11)),
        ) else {
            unreachable!()
        };
        assert_eq!(kind.definition.as_str(), definition);
        assert_eq!(
            (loader.scheduled(), definitions.count.load(Ordering::SeqCst)),
            counts
        );
        assert_eq!(
            rig.events(&rig.space, None)
                .events
                .iter()
                .filter(|e| e.topic == "issue.refreshed")
                .count(),
            1
        );

        phase.set(3);
        rig.panels.refresh(&rig.space, "pages").unwrap();
        scheduled_status(&rig, "pages", |p| {
            p.run
                .as_ref()
                .and_then(|r| r.last_good.as_ref())
                .is_some_and(|draw| draw.result_id > third)
        });
        expect_error(
            panel_result_on(&rig.space, &mut client, 10, "pages", third),
            ErrorCode::ResultGone,
        );
        assert_eq!(
            rig.events(&rig.space, None)
                .events
                .iter()
                .filter(|e| e.topic == "issue.refreshed")
                .count(),
            2
        );
    }
}

#[test]
fn v2_last_good_gate_leaves_the_live_stream_on_its_checked_base() {
    for mapped in [false, true] {
        checked_stream_keeps_base_and_appends(mapped);
    }
}

fn checked_stream_keeps_base_and_appends(mapped: bool) {
    use combined::ports::{SettingsWatch, StreamLine};
    use combined::testing::{approve_all, FakeStreamRunner, FakeWallClock, FixedSettings};
    use combined::wiring::loader::{build_lane, build_with_sources};

    let config = ShortTempDir::new();
    let mut source = r#"export default async ctx => {
        const phase = await ctx.cli.run("phase");
        ctx.cli.stream("tail", {});
        return [{at:"2023-11-14T22:13:20.000Z",text:phase === 1 ? "seed" : "a".repeat(4096),
            ext:{logs:{hint:phase === 3 ? {} : "ready"}}}];
    }"#
    .to_owned();
    if mapped {
        source.push_str(
            r#"
            export function onLines(ctx, lines) {
                if (lines[0].text === "too many") return Array(101).fill(lines[0]);
                if (lines[0].text === "bad record") return [{at:lines[0].at, text:17}];
                return lines.map(line => ({...line, level:"warn"}));
            }
        "#,
        );
    }
    let step_3 = "step 3: the bound view at /items/0/item/text: Markdown: The source is larger than 204,800 bytes.";
    let definition = json!({
        "version":1,"title":"Messages","record":"combine/log@1",
        "view":{"node":"list","item":{"node":"markdown","value":"{/text}".repeat(51),"tooltip":"{/ext/logs/hint}"}}
    })
    .to_string();
    install_fixture(
        config.path(),
        &TrustFile::empty(),
        "logs",
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"logs","release":"1.0.0","kinds":["messages"],
            "capabilities":{"cli":["phase","tail"]},
            "panels":{"log":{"title":"Messages","kind":"logs@1/messages","loader":"l.js"}}}"#,
            ),
            ("kinds/messages.json", &definition),
            ("l.js", &source),
        ],
    );
    let settings = Arc::new(FixedSettings::loaded(&approve_all(
        r#"{"version":1,"cli":[{"label":"tail","program":"/usr/bin/tail","mode":"stream"}]}"#,
    )));
    let snapshot = settings.current();
    let entry_spec = snapshot.settings.entry("tail").unwrap();
    let phase = Arc::new(LoadPhase {
        phase: AtomicU64::new(0),
        stream: Some(StreamSpec {
            label: "tail".into(),
            definition_hash: entry_spec.definition_hash.clone(),
            program: entry_spec.program.clone(),
            args: Vec::new(),
            env: BTreeMap::new(),
        }),
    });
    let runner = Arc::new(FakeStreamRunner::new());
    let clock = Arc::new(FakeWallClock::new(panel_support::START_WALL_MS));
    let loader = LoaderCalls::over(build_with_sources(
        Default::default(),
        clock.clone(),
        phase.clone(),
    ));
    let lines = LoaderCalls::over(build_lane(clock));
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        options: mcp_support::wire_options(),
        host_trust: Some(FsHostTrust::unwatched_checked(
            config.path(),
            Arc::new(|_| {}),
            build_view_check(),
        )),
        loader_engine: Some(loader.clone()),
        settings: Some(settings),
        stream_runner: Some(runner.clone()),
        stream_lane: Some(lines.clone()),
        ..Default::default()
    });
    rig.spawn_terminal();
    let mut mcp =
        mcp_support::McpWire::open(&rig, mcp_support::cwd_caller(&rig), mcp_era::Era::Legacy);
    mcp.wait_loaded();
    let made = mcp.tool(
        "create_panel",
        json!({"plugin":"logs@1/log","title":"Messages"}),
    );
    assert!(!made.is_error, "{made:?}");
    let panel = made.body["panel"].as_str().unwrap();
    let mut client = rig.client();
    let (_, initial) = panel_support::watch_panels(&mut client, &rig.space, 1);
    let failed = |p: &combine_protocol::Panels| entry(p, panel).error.is_some();
    let first = if initial
        .panels
        .iter()
        .any(|p| p.id == panel && p.error.is_some())
    {
        initial
    } else {
        panels_when(&client, |p| {
            p.panels.iter().any(|p| p.id == panel && p.error.is_some())
        })
    };
    assert_eq!(entry(&first, panel).error.as_ref().unwrap().message, step_3);
    assert!(entry(&first, panel)
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .is_none());
    assert!(
        runner.starts().is_empty(),
        "a refused load's stream is still provisional"
    );

    phase.set(1);
    rig.panels.refresh(&rig.space, panel).unwrap();
    let current = scheduled_status(&rig, panel, |p| p.run.as_ref().unwrap().last_good.is_some());
    let id = current.run.unwrap().last_good.unwrap().result_id;
    assert!(runner.wait_for_starts(1));
    assert!(runner.admits(0));
    runner.spawned(0);
    let base = panel_result_on(&rig.space, &mut client, 2, panel, id).unwrap();
    for (phase_value, why) in [
        (2, step_3),
        (
            3,
            "step 2: the result at /0/ext/logs/hint must be a string, number, boolean or null",
        ),
    ] {
        phase.set(phase_value);
        let refresh = rig.panels.refresh(&rig.space, panel).unwrap();
        let refused = scheduled_status(&rig, panel, |p| {
            p.run
                .as_ref()
                .and_then(|r| r.last.as_ref())
                .is_some_and(|last| last.generation == refresh.generation)
        });
        assert_eq!(
            refused.run.unwrap().last.unwrap().message.as_deref(),
            Some(why)
        );
        let status = mcp.tool("panel_status", json!({"panel":panel}));
        assert!(!status.is_error, "{status:?}");
        assert_eq!(status.body["run"]["last"]["message"], why);
        let good = &status.body["run"]["last_good"];
        assert_eq!(good["result_id"], id.to_string());
        assert_eq!(good["records"], 1);
        assert_eq!(good["mark"], "failed");
        let listed = mcp.tool("list_panels", json!({}));
        assert!(!listed.is_error, "{listed:?}");
        assert_eq!(listed.body["panels"][0]["run"]["last_good"], *good);
        let retained =
            panel_result_on(&rig.space, &mut client, phase_value + 1, panel, id).unwrap();
        assert_eq!(retained.result, base.result);
        assert_eq!(retained.kind_hash, base.kind_hash);
    }
    let snapshot = selection_snapshot(&rig.space, &mut client, 5);
    assert!(failed(&snapshot));
    let draw = entry(&snapshot, panel)
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap();
    assert_eq!((draw.result_id, draw.mark), (id, ResultMark::Failed));
    assert_eq!(
        runner.starts().len(),
        1,
        "refused loads must not install or rebase a stream"
    );
    assert_eq!(runner.cancels(), 0);
    let mut unwatched = rig.client();
    // This actual append would exceed the View's Markdown cap if it were checked either
    // as a fresh load or as a later item in the assembled ring.
    let text = "a".repeat(4090);
    runner.feed(
        0,
        StreamLine {
            bytes: text.as_bytes().to_vec(),
            cut: false,
        },
    );
    let DaemonMessage::PanelResultAppend(append) = message_until(&client, |m| {
        matches!(m, DaemonMessage::PanelResultAppend(_))
    }) else {
        unreachable!()
    };
    assert_eq!((append.result_id, append.from_seq), (id, 0));
    let mut row = json!({"at":"2023-11-14T22:13:20.000Z","text":text});
    if mapped {
        row["level"] = json!("warn");
    }
    assert_eq!(append.records.as_str(), format!("[{row}]"));
    assert_eq!(append.lines_dropped, 0);
    assert_eq!(lines.lines(), u64::from(mapped));
    if mapped {
        for (n, bad) in ["too many", "bad record"].into_iter().enumerate() {
            runner.feed(
                0,
                StreamLine {
                    bytes: bad.as_bytes().to_vec(),
                    cut: false,
                },
            );
            let DaemonMessage::PanelResultAppend(drop) = message_until(&client, |m| {
                matches!(m, DaemonMessage::PanelResultAppend(_))
            }) else {
                unreachable!()
            };
            assert_eq!(drop.result_id, id);
            assert_eq!(drop.from_seq, 1);
            assert_eq!(drop.records.as_str(), "[]");
            assert_eq!(drop.lines_dropped, n as u64 + 1);
        }
        assert_eq!(lines.lines(), 3);
    }
    let retained = panel_result_on(&rig.space, &mut client, 6, panel, id).unwrap();
    assert_eq!(
        (retained.appended, retained.lines_dropped),
        (1, 2 * u64::from(mapped))
    );
    let seed =
        json!({"at":"2023-11-14T22:13:20.000Z","ext":{"logs":{"hint":"ready"}},"text":"seed"});
    assert_eq!(
        retained.result.as_str(),
        format!(r#"{{"type":"combine/log@1","records":[{seed},{row}]}}"#)
    );
    assert_eq!(retained.kind_hash, base.kind_hash);
    expect_error(
        panel_result_on(&rig.space, &mut client, 7, panel, id + 1),
        ErrorCode::ResultGone,
    );
    expect_error(
        panel_result_on(&rig.space, &mut unwatched, 8, panel, id),
        ErrorCode::InvalidRequest,
    );
    let deadline = Instant::now() + QUIET;
    while let Some(msg) = unwatched.recv_within(deadline.saturating_duration_since(Instant::now()))
    {
        assert!(!matches!(msg, DaemonMessage::PanelResultAppend(_)));
    }
    assert_eq!(loader.scheduled(), 4);
    assert_eq!(lines.scheduled(), 0);
}

#[test]
fn v2_events_and_single_source_panels_keep_their_own_checks() {
    let engine = HeldLoaderEngine::new();
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        diagram: panel_support::TestDiagramCheck::Built(|| {
            combined::wiring::diagram::build(Default::default())
        }),
        loader_engine: Some(Arc::new(engine.clone())),
        ..Default::default()
    });
    rig.spawn_terminal();
    let diagram = "classDiagram\n  class Animal\n  class Dog\n  Animal <|-- Dog\n";
    rig.create_when_loaded(named("diagram", panel_support::mermaid(diagram)))
        .unwrap();
    let (mermaid, source) = rig.wait_state("diagram", PanelState::Validated);
    assert!(mermaid.error.is_none());
    assert_eq!(source, diagram);
    rig.store.write_outside(
        &rig.space,
        "panels/markdown/panel.json",
        br#"{"version":1,"renderer":"markdown"}"#.to_vec(),
    );
    rig.store.write_outside(
        &rig.space,
        "panels/markdown/content.md",
        vec![b'a'; combined::core::SOURCE_MAX_BYTES + 1],
    );
    let (failed, _) = rig.wait_state("markdown", PanelState::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.code, "too_large");
    assert_eq!(
        error.message,
        "the source is 204801 bytes; the limit is 204800"
    );

    let topic = "agent/v2-proof";
    rig.panels
        .emit(&rig.space, topic, "{}", None)
        .unwrap()
        .unwrap();
    rig.store.write_outside(
        &rig.space,
        &plugin_support::panel_path("events"),
        json!({"version":1,"plugin":"combine@1/events","params":{"topics":topic}})
            .to_string()
            .into_bytes(),
    );
    let event_run = scheduled_status(&rig, "events", |p| {
        p.run
            .as_ref()
            .and_then(|r| r.last_good.as_ref())
            .is_some_and(|good| good.records == Some(1))
    });
    let mut client = rig.client();
    selection_snapshot(&rig.space, &mut client, 1);
    let good = event_run.run.unwrap().last_good.unwrap();
    let result = panel_result_on(&rig.space, &mut client, 2, "events", good.result_id).unwrap();
    assert!(result.kind_hash.is_none());
    assert_eq!(result.descriptor.record_type, "combine/log@1");
    assert_eq!(
        result.result.as_str(),
        r#"{"type":"combine/log@1","records":[{"at":"2023-11-14T22:13:20.000Z","level":"info","source":"agent/v2-proof","text":"an agent with no terminal sent agent/v2-proof","ext":{"combine":{}}}]}"#
    );
    assert_eq!(engine.runs(), 0);
}

#[test]
fn v2_terminal_fences_reject_an_unchecked_return_for_an_empty_view() {
    let mut world = World::selection();
    let first = scheduled_status(&world.rig, "issues", |p| {
        p.run.as_ref().unwrap().last_good.is_some()
    })
    .run
    .unwrap()
    .last_good
    .unwrap();
    let events = world.rig.events(&world.space, None).events;
    let refreshed = || {
        world
            .rig
            .events(&world.space, None)
            .events
            .into_iter()
            .filter(|event| event.topic == "issue.refreshed")
            .count()
    };
    assert_eq!(refreshed(), 1);
    world.refresh("issues");
    assert!(world.engine.wait_for_runs(3));
    world
        .engine
        .finish_unchecked(2, HeldLoaderEngine::returned("[]", finished_ms()));
    let failed = world.entry_until("issues", |panel| {
        panel
            .error
            .as_ref()
            .is_some_and(|error| error.code == "loader_unavailable")
    });
    let retained = failed.plugin.unwrap().announcement.unwrap();
    assert_eq!(
        (retained.result_id, retained.mark),
        (first.result_id, ResultMark::Failed)
    );
    assert_eq!(
        world
            .result("issues", first.result_id)
            .unwrap()
            .result
            .as_str(),
        "[]"
    );
    assert_eq!(world.rig.events(&world.space, None).events, events);

    // The same unwitnessed reply is valid for a scheduled load without a kind.
    world.panel("plain", "jira@1/log");
    world.entry_until("plain", |p| p.state == PanelState::Untrusted);
    world.approve_directly("plain");
    assert!(world.engine.wait_for_runs(4));
    let text = log_result(1);
    world
        .engine
        .finish_unchecked(3, HeldLoaderEngine::returned(&text, finished_ms()));
    let plain = announced(&world, "plain");
    let result = world.result("plain", plain.result_id).unwrap();
    assert!(result.kind_hash.is_none());
    assert_eq!(result.result.as_str(), text);
}

#[test]
fn v2_terminal_matrix_cannot_publish_over_a_checked_selected_draw() {
    use combine_protocol::{SelectionReason, SelectionSetOutcome};
    use combined::ports::LoaderEngineError;

    let mut world = World::selection();
    let definition = r#"{"version":1,"title":"Paged detail","record":"combine/issue@1",
        "paging":{"mode":"append","key":"/ref"},"view":{"node":"diff","patch":"/ext/pager/patch"}}"#;
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"pager","release":"1.0.0","kinds":["detail"],
            "panels":{"detail":{"title":"Detail","kind":"pager@1/detail",
                "reads":["choices@1/issue"],"loader":"l.js"}}}"#,
            ),
            ("l.js", plugin_support::LOADER),
            ("kinds/detail.json", definition),
        ],
    );
    world.panel("detail", "pager@1/detail");
    world.entry_until("detail", |p| p.state == PanelState::Untrusted);
    world.approve_directly("detail");
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            200,
            "selected_issue",
            selection_ref("7"),
            SelectionReason::Gesture,
            None
        ),
        SelectionSetOutcome::Applied { .. }
    ));
    let input_args = json!({"panel":"detail","input":{"state":{"selected_issue":selection_ref("7")},"last":"selected_issue"}});
    let mut next_run = 2;
    let mut take_run = |world: &World| {
        let n = next_run;
        next_run += 1;
        assert!(world.engine.wait_for_runs(next_run));
        assert_eq!(
            world.engine.run(n).request.selection.unwrap().state["selected_issue"],
            selection_ref("7")
        );
        n
    };
    let result = |id, next_cursor, patch| {
        json!({
            "type":"combine/issue@1","records":[{
                "ref":selection_ref(id),"title":"Issue","state":"Open","native_state":"open",
                "url":"https://example.test/issue","assignees":[],"labels":[],
                "updated_at":"2023-11-14T22:00:00Z",
                "ext":{"pager":{"patch":patch,"receipt":{"verdict":"passed","key":"current"}}}
            }],"page":{"next_cursor":next_cursor,"truncated":false}
        })
        .to_string()
    };
    let base_text = result("base", Some("two"), json!("+base"));
    world.finish(take_run(&world), &base_text);
    let base = selection_offer(&world.space, &mut world.client, 201);
    let before = world.rig.events(&world.space, None).events;
    assert!(before.iter().any(|event| event.topic == "issue.refreshed"));

    let send_page = |world: &mut World, request, cursor: &str| {
        world.client.send(&ClientMessage::RequestPage(RequestPage {
            request: RequestId(request),
            space: world.space.0.clone(),
            panel: "detail".into(),
            cursor: cursor.into(),
        }));
    };
    let page_reply = |world: &World, request| match message_until(
        &world.client,
        |m| matches!(m, DaemonMessage::PageRequested(page) if page.request == RequestId(request)),
    ) {
        DaemonMessage::PageRequested(reply) => reply.outcome,
        _ => unreachable!(),
    };
    let second_text = result("next", Some("three"), json!("+next"));
    send_page(&mut world, 202, "two");
    world.finish(take_run(&world), &second_text);
    let PageRequestedOutcome::Published { result_id: page } = page_reply(&world, 202) else {
        panic!("the checked second page must publish");
    };
    let check_kept = |world: &mut World, request, settled| {
        let runs = world.engine.runs();
        if settled {
            let snapshot = selection_snapshot(&world.space, &mut world.client, request);
            let draw = entry(&snapshot, "detail")
                .plugin
                .as_ref()
                .unwrap()
                .announcement
                .as_ref()
                .unwrap();
            assert_eq!(
                (draw.result_id, draw.later_pages.as_slice()),
                (base.result_id, &[page][..])
            );
        }
        let cache = world.mcp.tool("panel_status", input_args.clone());
        assert!(!cache.is_error, "{cache:?}");
        assert_eq!(
            cache.body["run"]["last_good"]["result_id"],
            base.result_id.to_string()
        );
        let first =
            selected_pull(&world.space, &mut world.client, request + 1, base.result_id).unwrap();
        let kept = selected_pull(&world.space, &mut world.client, request + 2, page).unwrap();
        assert_eq!(first.result.as_str(), base_text);
        assert_eq!(kept.result.as_str(), second_text);
        assert_eq!(first.kind_hash, kept.kind_hash);
        assert_eq!(
            world
                .kind(first.kind_hash.as_deref().unwrap())
                .unwrap()
                .definition
                .as_str(),
            definition
        );
        assert_eq!(world.rig.events(&world.space, None).events, before);
        assert_eq!(
            world.engine.runs(),
            runs,
            "reading the retained draw must not run its View"
        );
    };
    // Both retryable terminal replies must produce a new dispatch, not a publication.
    send_page(&mut world, 203, "three");
    let mut pending = take_run(&world);
    for (i, refusal) in [
        LoaderEngineError::Busy { queued: 0 },
        LoaderEngineError::Cancelled,
    ]
    .into_iter()
    .enumerate()
    {
        world.engine.finish(pending, Err(refusal));
        pending = take_run(&world);
        assert_eq!(
            world
                .engine
                .run(pending)
                .request
                .page
                .unwrap()
                .cursor
                .as_deref(),
            Some("three")
        );
        check_kept(&mut world, 210 + 10 * i as u64, false);
    }
    world.engine.finish(
        pending,
        Err(LoaderEngineError::Unavailable("test outage".into())),
    );
    for (i, fault) in ["loader_unavailable", "invalid_output", "loader_unavailable"]
        .into_iter()
        .enumerate()
    {
        let request = 240 + 10 * i as u64;
        if i != 0 {
            send_page(&mut world, request, "three");
            let run = take_run(&world);
            if i == 1 {
                world.finish(run, &result("refused", Some("bogus"), json!(17)));
            } else {
                let text = result("unchecked", Some("four"), json!("+unchecked"));
                world
                    .engine
                    .finish_unchecked(run, HeldLoaderEngine::returned(&text, finished_ms()));
            }
        }
        assert!(
            matches!(page_reply(&world, if i == 0 { 203 } else { request }), PageRequestedOutcome::Failed { code, .. } if code == fault)
        );
        check_kept(&mut world, request + 3, true);
    }
    // The next cursor and old pages survived every refusal. The receipt-shaped authored data is
    // otherwise valid and can only land when the real worker issues a receipt.
    send_page(&mut world, 280, "three");
    world.finish(
        take_run(&world),
        &result("unchecked", Some("four"), json!("+unchecked")),
    );
    assert_eq!(
        page_reply(&world, 280),
        PageRequestedOutcome::Published {
            result_id: page + 1
        }
    );
    assert_eq!(world.rig.events(&world.space, None).events, before);

    // A late checked completion loses its audience and cannot advance the offered draw.
    send_page(&mut world, 281, "four");
    let overtaken = take_run(&world);
    // The third log can't start until the server consumes the late reply and frees its permit.
    // The logs share a manifest, so one approval makes all three runnable.
    for id in ["fence-a", "fence-b", "fence-c"] {
        world.panel(id, "jira@1/log");
        world.entry_until(id, |p| p.state == PanelState::Untrusted);
    }
    world.approve_directly("fence-a");
    assert!(world.engine.wait_for_runs(overtaken + 3));
    assert_eq!(world.engine.runs(), overtaken + 3);
    world.client.send(&ClientMessage::SetSelection(
        combine_protocol::SetSelection {
            request: RequestId(282),
            space: world.space.0.clone(),
            key: "selected_issue".into(),
            reason: SelectionReason::Cleared,
            value: combine_protocol::SelectionJson::new("null".into()).unwrap(),
            expected: Some(
                combine_protocol::SelectionJson::new(selection_ref("7").to_string()).unwrap(),
            ),
            chosen_in: None,
        },
    ));
    assert_eq!(page_reply(&world, 281), PageRequestedOutcome::Superseded);
    assert!(wait_until(ANSWER_WAIT, || world
        .engine
        .cancelled(overtaken)));
    world.finish(
        overtaken,
        &result("overtaken", None::<&str>, json!("+late")),
    );
    assert!(
        world.engine.wait_for_runs(overtaken + 4),
        "the late reply did not release its permit"
    );
    let empty = selection_snapshot(&world.space, &mut world.client, 283);
    assert!(entry(&empty, "detail")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .is_none());
    for (n, id) in [base.result_id, page, page + 1, page + 2]
        .into_iter()
        .enumerate()
    {
        expect_error(
            selected_pull(&world.space, &mut world.client, 284 + n as u64, id),
            ErrorCode::ResultGone,
        );
    }
    let cache = world.mcp.tool("panel_status", input_args);
    assert!(!cache.is_error, "{cache:?}");
    assert_eq!(
        cache.body["run"]["last_good"]["result_id"],
        base.result_id.to_string()
    );
    let publication_count = |events: &[combined::model::BusEvent]| {
        events
            .iter()
            .filter(|e| e.topic == "issue.refreshed")
            .count()
    };
    assert_eq!(
        publication_count(&world.rig.events(&world.space, None).events),
        publication_count(&before)
    );
    world.finish(overtaken + 3, &log_result(1));
    let accepted = panels_when(&world.client, |p| {
        p.panels.iter().any(|p| {
            p.id.starts_with("fence-")
                && p.plugin.as_ref().is_some_and(|p| p.announcement.is_some())
        })
    });
    let id = accepted
        .panels
        .iter()
        .filter(|p| p.id.starts_with("fence-"))
        .find_map(|p| {
            p.plugin
                .as_ref()?
                .announcement
                .as_ref()
                .map(|draw| draw.result_id)
        })
        .unwrap();
    assert_eq!(
        id,
        page + 2,
        "the superseded reply must not allocate a result ID"
    );
}

#[test]
fn v2_event_interval_and_selected_dispatches_use_the_same_view_gate() {
    use combine_protocol::SelectionReason;
    use combined::core::StatusSelector;
    use combined::model::SelectionContext;

    const WHY: &str = "step 2: the result at /0/x must be a string, number, boolean or null";
    let config = ShortTempDir::new();
    let choice = DOTS.replace(
        r#""view":{}"#,
        r#""selection":{"sets":"dot","value":"/x","schema":{"type":"integer"}},"view":{}"#,
    );
    install_fixture(
        config.path(),
        &TrustFile::empty(),
        "shapes",
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"shapes","release":"1.0.0","kinds":["dot","text"],
            "capabilities":{"cli":["phase"]},"panels":{
                "choice":{"title":"Choice","kind":"shapes@1/dot","loader":"choice.js"},
                "follow":{"title":"Follow","kind":"shapes@1/text","loader":"follow.js","reads":["shapes@1/dot"]},
                "event":{"title":"Event","kind":"shapes@1/text","loader":"event.js",
                    "refresh":{"on_event":[{"topic":"agent/update","schema":{"type":"object"}}]}},
                "interval":{"title":"Interval","kind":"shapes@1/text","loader":"interval.js","refresh":{"interval_secs":10}}
            }}"#,
            ),
            ("kinds/dot.json", &choice),
            (
                "kinds/text.json",
                r#"{"version":1,"title":"Text","record":{"type":"object"},"view":{"node":"text","value":"{/x}"}}"#,
            ),
            ("choice.js", "export default () => [{x:42}];"),
            (
                "follow.js",
                r#"export default async ctx => [{x:ctx.state.dot === 42
                    ? (await ctx.cli.run("phase") === 2 ? "selected" : {}) : "other selection"}];"#,
            ),
            (
                "event.js",
                r#"export default ctx => [{x:ctx.event?.topic === "agent/update" ? {} : "initial"}];"#,
            ),
            (
                "interval.js",
                r#"export default async ctx => [{x:await ctx.cli.run("phase") === 0 ? "initial" : {}}];"#,
            ),
        ],
    );
    let phase = Arc::new(LoadPhase {
        phase: AtomicU64::new(0),
        stream: None,
    });
    let trust = FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), build_view_check());
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        sources: Some(phase.clone()),
        ..Default::default()
    });
    rig.spawn_terminal();
    for id in ["choice", "follow", "event", "interval"] {
        approve_before_watch(&rig, &trust, id, &format!("shapes@1/{id}"));
    }
    let initial = |id| {
        scheduled_status(&rig, id, |p| p.run.as_ref().unwrap().last_good.is_some())
            .run
            .unwrap()
            .last_good
            .unwrap()
    };
    let timed = initial("interval").result_id;
    let before = initial("event").result_id;
    phase.set(1);
    let event = rig
        .panels
        .emit(&rig.space, "agent/update", "{}", None)
        .unwrap()
        .unwrap();
    let event_run = scheduled_status(&rig, "event", |p| {
        p.run
            .as_ref()
            .and_then(|r| r.last.as_ref())
            .is_some_and(|last| last.event == Some(event))
    })
    .run
    .unwrap();
    assert_eq!(event_run.last.unwrap().message.as_deref(), Some(WHY));
    assert_eq!(event_run.last_good.unwrap().result_id, before);

    let input = SelectionContext {
        state: BTreeMap::from([("dot".into(), json!(42))]),
        last: Some("dot".into()),
    };
    let mut dispatched = None;
    assert!(wait_until(ANSWER_WAIT, || {
        dispatched = rig
            .panels
            .refresh_selected(&rig.space, "follow", Some(input.clone()))
            .ok();
        dispatched.is_some()
    }));
    let generation = dispatched.unwrap().generation;
    assert!(
        wait_until(ANSWER_WAIT, || {
            let reply = rig
                .panels
                .selected_status(
                    &rig.space,
                    "follow",
                    None,
                    StatusSelector::Input(input.clone()),
                )
                .unwrap();
            let run = reply.scheduled.unwrap().run.unwrap();
            if let Some(last) = run.last.filter(|last| last.generation == generation) {
                assert_eq!(last.message.as_deref(), Some(WHY));
                assert!(run.last_good.is_none());
                true
            } else {
                false
            }
        }),
        "the explicit no-client load never finished"
    );

    let mut client = rig.client();
    selection_snapshot(&rig.space, &mut client, 1);
    phase.set(2);
    let offered = select_dot_and_wait_for_panels(&rig.space, &mut client, 2, |p| {
        entry(p, "follow")
            .plugin
            .as_ref()
            .is_some_and(|plug| plug.announcement.is_some())
    });
    let good = entry(&offered, "follow")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap();
    let prior = panel_result_on(&rig.space, &mut client, 3, "follow", good.result_id).unwrap();
    assert_eq!(prior.result.as_str(), r#"[{"x":"selected"}]"#);

    // Leave the draw's live audience, then restore the same input. The checked cache
    // entry can be drawn again, but the real rerun now refuses the selected data.
    set_selection(
        &rig.space,
        &mut client,
        4,
        "dot",
        json!(null),
        SelectionReason::Cleared,
        Some(json!(42)),
    );
    let empty = selection_snapshot(&rig.space, &mut client, 5);
    assert!(entry(&empty, "follow")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .is_none());
    expect_error(
        panel_result_on(&rig.space, &mut client, 6, "follow", good.result_id),
        ErrorCode::ResultGone,
    );
    phase.set(3);
    let declared = select_dot_and_wait_for_panels(&rig.space, &mut client, 7, |p| {
        entry(p, "follow").error.is_some()
    });
    let followed = entry(&declared, "follow");
    assert_eq!(followed.error.as_ref().unwrap().message, WHY);
    let kept = followed
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap();
    assert_eq!(
        (kept.result_id, kept.mark),
        (good.result_id, ResultMark::Failed)
    );
    let retained = panel_result_on(&rig.space, &mut client, 8, "follow", good.result_id).unwrap();
    assert_eq!(retained.result, prior.result);
    assert_eq!(retained.kind_hash, prior.kind_hash);

    assert!(
        wait_until(Duration::from_secs(15), || {
            let run = rig
                .panels
                .plugin_panels(&rig.space)
                .unwrap()
                .into_iter()
                .find(|p| p.panel == "interval")
                .unwrap()
                .run
                .unwrap();
            let last = run.last.unwrap();
            if last.outcome != combined::core::RunOutcome::Failed {
                return false;
            }
            assert_eq!(last.message.as_deref(), Some(WHY));
            assert_eq!(run.last_good.unwrap().result_id, timed);
            true
        }),
        "the interval never ran the admitted View again"
    );
}

#[test]
fn v2_installed_kind_reasons_follow_the_chosen_project_install_and_prior_approvals() {
    v2_shared_kind_fallback(false);
}

#[test]
fn v2_shared_kind_fallback_requires_the_prior_value_approval() {
    v2_shared_kind_fallback(true);
}

fn v2_shared_kind_fallback(value_derived: bool) {
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};
    use combined::core::RefreshRefusal;
    use combined::model::ValueApproval;

    const OWNER: &str = r#"{"version":1,"name":"shapes","release":"1.0.0","kinds":["dot"],
        "panels":{"own":{"title":"Own","kind":"shapes@1/dot","loader":"l.js"}}}"#;
    const CONSUMER: &str = r#"{"version":1,"name":"drawing","release":"1.0.0","kinds":["retained-note"],"panels":{
        "fill":{"title":"Fill","kind":"shapes@1/dot","loader":"l.js","params":{
            "type":"object","additionalProperties":false,"required":["project"],"properties":{
                "project":{"type":"string","x-combine-setting":"jira.project"}}}},
        "follow":{"title":"Follow","kind":"drawing@1/retained-note","reads":["shapes@1/dot"],"loader":"follow.js"}}}"#;
    const RETAINED_NOTE: &str = r#"{
        "version": 1, "title": "Retained note",
        "record": {
            "type": "object",
            "properties": {
                "key": { "type": "string", "minLength": 1, "maxLength": 128 },
                "text": { "type": "string", "maxLength": 4096 }
            },
            "required": ["key", "text"],
            "additionalProperties": false
        },
        "selection": { "reads": "selected_issue" },
        "paging": { "mode": "append", "key": "/key" },
        "view": {}
    }"#;
    const WHY: &str = "the kind shapes/dot: the view at /node names no node the view language has";
    let config = ShortTempDir::new();
    let good = DOTS.replace(
        r#""view":{}"#,
        r#""selection":{"sets":"dot","value":"/x","schema":{"type":"integer"}},"view":{}"#,
    );
    let bad = good.replace(r#""view":{}"#, r#""view":{"node":"unknown"}"#);
    let owner = |scope, definition: &str| {
        store_fixture(
            config.path(),
            "shapes",
            scope,
            &[
                ("plugin.json", OWNER),
                ("kinds/dot.json", definition),
                ("l.js", "export default () => [{x:42}];"),
            ],
        )
    };
    let host = owner(Scope::Host, &good);
    let base = install_fixture(
        config.path(),
        &TrustFile::empty().with_install(host).unwrap(),
        "drawing",
        &[
            ("plugin.json", CONSUMER),
            ("kinds/retained-note.json", RETAINED_NOTE),
            ("l.js", plugin_support::LOADER),
            (
                "follow.js",
                r#"export default (ctx) => ({
                    type: "drawing/retained-note@1",
                    records: [{key:"selection",text:String(ctx.state.dot)}],
                    page: {next_cursor:null,truncated:false},
                });"#,
            ),
        ],
    );
    let trust = FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), build_view_check());
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..panel_support::PanelServerConfig::default()
    });
    let project = Scope::Project(rig.space.0.clone());
    let broken = owner(project.clone(), &bad);
    let working = owner(project, &good);
    let set_project = |install: &PluginInstall| {
        let file = trust.current().file.with_install(install.clone()).unwrap();
        std::fs::write(config.path().join("trust.json"), file.encode()).unwrap();
        trust.reread();
    };
    assert_eq!(trust.current().file.plugins(), base.plugins());
    set_project(&broken);
    rig.spawn_terminal();
    rig.wait_listed(std::path::Path::new(&rig.space.0));
    rig.store
        .write_outside(&rig.space, SETTINGS, settings_text("ORIGINAL").into_bytes());
    for (id, panel) in [
        ("own", "shapes@1/own"),
        ("fill", "drawing@1/fill"),
        ("follow", "drawing@1/follow"),
    ] {
        rig.store.write_outside(
            &rig.space,
            &plugin_support::panel_path(id),
            plugin_support::panel_json(panel).into_bytes(),
        );
    }
    let mut client = rig.client();
    let codes = |panels: &combine_protocol::Panels, want_owner, want_other| {
        [
            ("own", want_owner),
            ("fill", want_other),
            ("follow", want_other),
        ]
        .into_iter()
        .all(|(id, code)| {
            panels
                .panels
                .iter()
                .any(|p| p.id == id && p.error.as_ref().is_some_and(|e| e.code == code))
        })
    };
    let refused = |p: &combine_protocol::Panels| codes(p, "plugin_unavailable", "kind_missing");
    let (_, initial) = panel_support::watch_panels(&mut client, &rig.space, 1);
    let bad_panels = if refused(&initial) {
        initial
    } else {
        panels_when(&client, refused)
    };
    for (id, verb) in [
        ("own", "can't be used"),
        ("fill", "fills"),
        ("follow", "follows"),
    ] {
        let error = entry(&bad_panels, id).error.as_ref().unwrap();
        assert!(
            error.message.contains(verb) && error.message.contains(WHY),
            "{error:?}"
        );
    }

    // A lock pin does not make an unavailable install usable or permit a host fallback.
    let pin = |hash: &str| {
        json!({"version": 1, "plugins": {
            "shapes": {"release": "1.0.0", "hash": hash}
        }})
        .to_string()
        .into_bytes()
    };
    rig.store
        .write_outside(&rig.space, "plugins.lock.json", pin(&broken.hash));
    set_project(&working);
    let locked = panels_when(&client, |p| codes(p, "lockfile_mismatch", "kind_missing"));
    for id in ["own", "fill", "follow"] {
        assert!(entry(&locked, id)
            .error
            .as_ref()
            .unwrap()
            .message
            .contains("plugins.lock.json pins shapes"));
    }
    rig.store.write_outside(
        &rig.space,
        "plugins.lock.json",
        br#"{"version":1,"plugins":{}}"#.to_vec(),
    );
    panels_when(&client, |p| {
        ["own", "fill", "follow"].iter().all(|id| {
            p.panels
                .iter()
                .any(|panel| panel.id == *id && panel.state == PanelState::Untrusted)
        })
    });
    let mut approvals = BTreeMap::new();
    for (n, id) in [(10, "own"), (20, "fill"), (22, "follow")] {
        let manifest = ask_manifest(&mut client, &rig.space, id, n);
        assert!(!manifest.approved);
        approvals.insert(id, manifest.manifest_hash.clone());
        client.send(&ClientMessage::ApprovePanel(ApprovePanel {
            request: RequestId(n + 1),
            space: rig.space.0.clone(),
            panel: id.to_owned(),
            manifest_hash: manifest.manifest_hash,
        }));
        message_until(
            &client,
            |m| matches!(m, DaemonMessage::PanelApproved(reply) if reply.request == RequestId(n + 1)),
        );
    }
    let announcement = |p: &combine_protocol::PanelSummary| {
        p.plugin
            .as_ref()
            .and_then(|plugin| plugin.announcement.clone())
    };
    let mut completed = select_dot_and_wait_for_panels(&rig.space, &mut client, 24, |p| {
        ["own", "fill", "follow"].iter().all(|id| {
            p.panels
                .iter()
                .any(|panel| panel.id == *id && announcement(panel).is_some())
        })
    });
    if value_derived {
        trust
            .record_value(ValueApproval {
                space: rig.space.0.clone(),
                key: "jira.project".into(),
                value: json!("NEXT"),
                at_ms: 1,
            })
            .unwrap();
        let earlier = announcement(entry(&completed, "fill")).unwrap().result_id;
        rig.store
            .write_outside(&rig.space, SETTINGS, settings_text("NEXT").into_bytes());
        completed = panels_when(&client, |p| {
            announcement(entry(p, "fill")).is_some_and(|draw| draw.result_id != earlier)
        });
        let manifest = ask_manifest(&mut client, &rig.space, "fill", 29);
        assert!(manifest.approved);
        assert_ne!(manifest.manifest_hash, approvals["fill"]);
        assert!(trust
            .current()
            .file
            .approval(&manifest.manifest_hash)
            .is_none());
        approvals.insert("fill", manifest.manifest_hash);
    }
    let last = announcement(entry(&completed, "fill")).unwrap().result_id;
    let prior_fill = panel_result_on(&rig.space, &mut client, 23, "fill", last).unwrap();
    let last_follow = announcement(entry(&completed, "follow")).unwrap().result_id;
    let previous = panel_result_on(&rig.space, &mut client, 25, "follow", last_follow).unwrap();
    let note = combined::core::parse_kind(
        combined::model::KindId::parse("drawing/retained-note").unwrap(),
        1,
        RETAINED_NOTE.as_bytes(),
    )
    .unwrap();
    assert_eq!(previous.kind_hash.as_deref(), Some(note.kind_hash()));
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(previous.result.as_str()).unwrap(),
        json!({
            "type": "drawing/retained-note@1",
            "records": [{"key": "selection", "text": "42"}],
            "page": {"next_cursor": null, "truncated": false},
        })
    );

    set_project(&broken);
    let failed = panels_when(&client, refused);
    assert!(announcement(entry(&failed, "own")).is_none());
    let follow = entry(&failed, "follow");
    assert!(follow.error.as_ref().unwrap().message.contains(WHY));
    let fallback = announcement(follow).unwrap();
    assert_eq!(
        (fallback.result_id, fallback.mark),
        (last_follow, ResultMark::Failed)
    );
    let still_drawn = panel_result_on(&rig.space, &mut client, 26, "follow", last_follow).unwrap();
    assert_eq!(still_drawn.result, previous.result);
    assert_eq!(still_drawn.kind_hash, previous.kind_hash);
    let Outcome::Ignored { value } = set_selection(
        &rig.space,
        &mut client,
        27,
        "dot",
        json!(null),
        Reason::Cleared,
        Some(json!(99)),
    ) else {
        panic!("a stale expectation must not clear the held selection during kind_missing");
    };
    assert_eq!(value.as_str(), "42");
    let retained = announcement(entry(&failed, "fill")).unwrap();
    assert_eq!(
        (retained.result_id, retained.mark),
        (last, ResultMark::Failed)
    );
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(30),
        space: rig.space.0.clone(),
        panel: "fill".into(),
        result_id: last,
    }));
    let DaemonMessage::PanelResult(retained) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::PanelResult(result) if result.request == RequestId(30)),
    ) else {
        unreachable!()
    };
    assert_eq!(
        retained.kind_hash.as_deref(),
        Some(dot_hash(&good).as_str())
    );
    assert_eq!(retained.result, prior_fill.result);
    let hash = retained.kind_hash.unwrap();
    client.send(&ClientMessage::GetKind(GetKind {
        request: RequestId(28),
        hash: hash.into(),
    }));
    let DaemonMessage::Kind(kind) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::Kind(k) if k.request == RequestId(28)),
    ) else {
        unreachable!()
    };
    assert_eq!(kind.definition.as_str(), good);

    // Returning to the exact install restores the approvals and runs the follower with
    // the selection it was already showing, without a new gesture or approval.
    set_project(&working);
    let recovered = panels_when(&client, |p| {
        p.panels
            .iter()
            .any(|panel| panel.id == "own" && announcement(panel).is_some())
            && p.panels.iter().any(|panel| {
                panel.id == "follow"
                    && panel.error.is_none()
                    && announcement(panel).is_some_and(|draw| draw.result_id != last_follow)
            })
            && p.panels.iter().any(|panel| {
                panel.id == "fill"
                    && panel.error.is_none()
                    && announcement(panel).is_some_and(|draw| draw.result_id != last)
            })
    });
    for (n, id) in [(31, "own"), (32, "fill"), (33, "follow")] {
        let manifest = ask_manifest(&mut client, &rig.space, id, n);
        assert!(manifest.approved);
        assert_eq!(manifest.manifest_hash, approvals[id]);
    }
    let draw = announcement(entry(&recovered, "follow")).unwrap();
    assert_eq!(draw.mark, ResultMark::Current);
    let current = panel_result_on(&rig.space, &mut client, 34, "follow", draw.result_id).unwrap();
    assert_eq!(current.result, previous.result);
    assert_eq!(current.kind_hash, previous.kind_hash);

    // handoff-1: same View refusal, but this time the prior authority for the shared fill
    // is absent. The follower's independent approval and the held selection still apply.
    let fill_id = announcement(entry(&recovered, "fill")).unwrap().result_id;
    let changed = trust.current().file.with_install(broken).unwrap();
    let mut withdrawn = TrustFile::empty();
    for install in changed.plugins() {
        withdrawn = withdrawn.with_install(install.clone()).unwrap();
    }
    for approval in changed
        .manifests()
        .iter()
        .filter(|a| value_derived || a.panel != "fill")
    {
        withdrawn = withdrawn.with_approval(approval.clone());
    }
    for approval in changed
        .values()
        .iter()
        .filter(|a| !value_derived || a.value != json!("NEXT"))
    {
        withdrawn = withdrawn.with_value(approval.clone());
    }
    std::fs::write(config.path().join("trust.json"), withdrawn.encode()).unwrap();
    trust.reread();
    let refused_again = panels_when(&client, refused);
    let fill = entry(&refused_again, "fill");
    assert_eq!(
        fill.error.as_ref().unwrap().message,
        entry(&failed, "fill").error.as_ref().unwrap().message
    );
    assert!(
        announcement(fill).is_none(),
        "withdrawn approval must clear the shared announcement"
    );
    expect_error(
        panel_result_on(&rig.space, &mut client, 35, "fill", fill_id),
        ErrorCode::ResultGone,
    );
    assert!(matches!(
        rig.panels.refresh(&rig.space, "fill"),
        Err(RefreshRefusal::PluginUnavailable(reason)) if reason.contains(WHY)
    ));
    let stopped = scheduled_status(&rig, "fill", |p| p.problem.is_some())
        .run
        .unwrap();
    assert!(!stopped.running && !stopped.queued && !stopped.deferred);
    assert_eq!(
        announcement(entry(&refused_again, "follow"))
            .unwrap()
            .result_id,
        draw.result_id
    );
    let Outcome::Ignored { value } = set_selection(
        &rig.space,
        &mut client,
        36,
        "dot",
        json!(null),
        Reason::Cleared,
        Some(json!(99)),
    ) else {
        panic!("withdrawal must not change the existing selection rules");
    };
    assert_eq!(value.as_str(), "42");
}

struct ScheduledLoaderCalls {
    engine: Arc<dyn LoaderEngine>,
    calls: Mutex<Vec<(SpaceId, String)>>,
}

#[async_trait::async_trait]
impl LoaderEngine for ScheduledLoaderCalls {
    async fn run(&self, request: LoaderRequest) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run(request).await
    }

    async fn run_scheduled(
        &self,
        space: SpaceId,
        request: ScheduledLoaderRequest,
        fence: RunFence,
    ) -> Result<ScheduledLoaderRun, LoaderEngineError> {
        self.calls
            .lock()
            .unwrap()
            .push((space.clone(), request.loader.source.clone()));
        self.engine.run_scheduled(space, request, fence).await
    }

    async fn run_lines(
        &self,
        request: LoaderRequest,
        lines: String,
    ) -> Result<LoaderRun, LoaderEngineError> {
        self.engine.run_lines(request, lines).await
    }
}

#[test]
fn k4_stored_panels_keep_missing_fill_and_follow() {
    use combine_protocol::{SelectionReason, SelectionSetOutcome};
    use combined::core::{KindRegistry, ProblemCode};
    use combined::model::KindId;
    use combined::testing::FakeWallClock;
    use combined::wiring::loader::build;
    use serde_json::Value;

    const PLUGIN: &str = r#"{"version":1,"name":"tickets","release":"1.0.0","panels":{
        "old-issues":{"title":"Old issues","kind":"combine@1/placeholder-issues","loader":"old-issues.js"},
        "old-notes":{"title":"Old notes","kind":"combine@1/placeholder-notes","loader":"old-notes.js"},
        "old-follow":{"title":"Old follow","kind":"combine@1/issue-detail","reads":["combine@1/placeholder-issues"],"loader":"old-follow.js"},
        "live-issues":{"title":"Live issues","kind":"combine@1/issue-list","loader":"live-issues.js"}
    }}"#;
    const RETIRED: [(&str, &str, &str); 3] = [
        ("old-issues", "fills", "placeholder-issues"),
        ("old-notes", "fills", "placeholder-notes"),
        ("old-follow", "follows", "placeholder-issues"),
    ];
    let fixtures: Value = serde_json::from_str(include_str!(
        "../../../app/web/test/fixtures/starter-kinds.json"
    ))
    .unwrap();
    let issue_list = fixtures["cases"]
        .as_array()
        .unwrap()
        .iter()
        .find(|case| case["name"] == "issue-list-admitted")
        .unwrap();
    assert_eq!(issue_list["kind"], "combine/issue-list");
    let envelope = json!({
        "type": "combine/issue@1",
        "records": issue_list["records"],
        "page": issue_list["page"],
    });
    let live_source = format!("export default () => ({envelope});");
    let old_follow_source = format!(
        r#"export default ctx => {{
            const issue = {};
            issue.ref = ctx.state.selected_issue;
            return {{type:"combine/issue_detail@1",records:[{{issue,body_markdown:"",comments:[]}}]}};
        }};"#,
        issue_list["records"][0]
    );
    let config = ShortTempDir::new();
    install_fixture(
        config.path(),
        &TrustFile::empty(),
        "tickets",
        &[
            ("plugin.json", PLUGIN),
            ("old-issues.js", "export default () => [];"),
            (
                "old-notes.js",
                r#"export default () => [{key:"note",text:"Old note"}];"#,
            ),
            ("old-follow.js", &old_follow_source),
            ("live-issues.js", &live_source),
        ],
    );
    let trust = FsHostTrust::unwatched_checked(config.path(), Arc::new(|_| {}), build_view_check());
    let now = fixtures["inputs"]["now_ms"].as_u64().unwrap();
    let loader = Arc::new(ScheduledLoaderCalls {
        engine: build(Default::default(), Arc::new(FakeWallClock::new(now))),
        calls: Mutex::new(Vec::new()),
    });
    let mut rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust),
        loader_engine: Some(loader.clone()),
        ..Default::default()
    });
    rig.wall.set(now);
    let saved = ["old-issues", "old-notes", "old-follow", "live-issues"].map(|id| {
        let path = plugin_support::panel_path(id);
        let bytes = plugin_support::panel_json(&format!("tickets@1/{id}")).into_bytes();
        rig.store.write_quiet(&rig.space, &path, bytes);
        let bytes = rig.store.bytes(&rig.space, &path).unwrap();
        let writes = rig.store.write_count(&rig.space, &path);
        (path, bytes, writes)
    });
    rig.restart();
    rig.spawn_terminal();
    rig.wait_listed(std::path::Path::new(&rig.space.0));
    let mut client = rig.client();

    let kinds = KindRegistry::with_built_ins().unwrap();
    let kind = kinds
        .resolve(&KindId::parse("combine/issue-list").unwrap())
        .unwrap();
    let detail = kinds
        .resolve(&KindId::parse("combine/issue-detail").unwrap())
        .unwrap();
    assert_eq!(detail.selection().unwrap().reads(), Some("selected_issue"));
    let detail_fill = combine_protocol::PanelKind {
        id: detail.id().to_string(),
        hash: detail.kind_hash().to_owned(),
    };
    let settled = |panels: &combine_protocol::Panels| {
        panels.space == rig.space.0
            && panels.error.is_none()
            && panels.panels.len() == saved.len()
            && panels
                .panels
                .iter()
                .all(|p| p.state != PanelState::Validating)
    };
    let assert_retired = |panels: &combine_protocol::Panels| {
        assert!(settled(panels), "{panels:?}");
        for (id, verb, old_kind) in RETIRED {
            let panel = entry(panels, id);
            assert_eq!(panel.state, PanelState::Failed, "{id}");
            let error = panel.error.as_ref().unwrap();
            assert_eq!(error.code, "kind_missing", "{id}");
            assert_eq!(
                error.message,
                format!("This panel {verb} combine@1/{old_kind}, which isn't installed on this host: Combine has no built-in kind combine/{old_kind}"),
                "{id}"
            );
            let plugin = panel.plugin.as_ref().unwrap();
            assert_eq!(plugin.reference, format!("tickets@1/{id}"));
            assert_eq!(
                plugin.kind.as_ref(),
                (id == "old-follow").then_some(&detail_fill),
                "{id}"
            );
            assert!(
                plugin.manifest_hash.is_none(),
                "{id} has an execution manifest"
            );
            assert!(plugin.announcement.is_none(), "{id} has a result");
            assert!(
                !plugin.selection_empty,
                "{id} fell back to a selection reader"
            );
        }
    };
    let (_, first) = panel_support::watch_panels(&mut client, &rig.space, 1);
    let first = if settled(&first) {
        first
    } else {
        panels_when(&client, settled)
    };
    assert_retired(&first);
    assert_eq!(entry(&first, "live-issues").state, PanelState::Untrusted);

    let manifest = ask_manifest(&mut client, &rig.space, "live-issues", 2);
    assert!(!manifest.approved);
    client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(3),
        space: rig.space.0.clone(),
        panel: "live-issues".into(),
        manifest_hash: manifest.manifest_hash.clone(),
    }));
    let mut approved = false;
    let mut draw = None;
    message_until(&client, |message| {
        match message {
            DaemonMessage::PanelApproved(reply) if reply.request == RequestId(3) => {
                assert_eq!(reply.space, rig.space.0);
                assert_eq!(reply.panel, "live-issues");
                assert_eq!(reply.manifest_hash, manifest.manifest_hash);
                approved = true;
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(3)) => {
                panic!("{error:?}")
            }
            DaemonMessage::Panels(panels) if settled(panels) => {
                assert_retired(panels);
                let live = entry(panels, "live-issues");
                assert_ne!(live.state, PanelState::Failed, "{:?}", live.error);
                draw = live.plugin.as_ref().unwrap().announcement.clone();
            }
            _ => {}
        }
        approved && draw.is_some()
    });
    let draw = draw.unwrap();
    assert_eq!(draw.mark, ResultMark::Current);
    let result =
        panel_result_on(&rig.space, &mut client, 4, "live-issues", draw.result_id).unwrap();
    assert_eq!(result.kind_hash.as_deref(), Some(kind.kind_hash()));
    let published: Value = serde_json::from_str(result.result.as_str()).unwrap();
    assert_eq!(published, envelope);
    client.send(&ClientMessage::GetKind(GetKind {
        request: RequestId(5),
        hash: result.kind_hash.unwrap().into(),
    }));
    let DaemonMessage::Kind(reply) = message_until(&client, |message| match message {
        DaemonMessage::Kind(reply) => reply.request == RequestId(5),
        DaemonMessage::Error(error) if error.request == Some(RequestId(5)) => panic!("{error:?}"),
        _ => false,
    }) else {
        unreachable!()
    };
    assert_eq!(reply.hash, kind.kind_hash());
    assert_eq!(reply.definition.as_str(), kind.raw_definition().as_str());
    let only_live_dispatch = [(rig.space.clone(), live_source)];
    assert_eq!(*loader.calls.lock().unwrap(), only_live_dispatch);

    // The live setter supplies a value the detail kind would read by default, but the
    // explicit missing read must still win.
    let selected = published.pointer("/records/0/ref").unwrap();
    let outcome = set_selection(
        &rig.space,
        &mut client,
        6,
        "selected_issue",
        selected.clone(),
        SelectionReason::Gesture,
        None,
    );
    let SelectionSetOutcome::Applied { value } = outcome else {
        panic!("the published issue Ref must be selectable: {outcome:?}");
    };
    assert_eq!(
        &serde_json::from_str::<Value>(value.as_str()).unwrap(),
        selected
    );
    let (_, after_gesture) = panel_support::rewatch_panels(&mut client, &rig.space, 7);
    assert_retired(&after_gesture);

    let statuses = rig.panels.plugin_panels(&rig.space).unwrap();
    for (id, _, _) in RETIRED {
        let status = statuses.iter().find(|p| p.panel == id).unwrap();
        assert_eq!(
            status.problem.as_ref().unwrap().code,
            ProblemCode::KindMissing,
            "{id}"
        );
        let run = status.run.as_ref().unwrap();
        assert!(!run.running && !run.queued && !run.deferred, "{status:?}");
        assert!(run.last.is_none() && run.last_good.is_none(), "{status:?}");
    }
    assert_eq!(*loader.calls.lock().unwrap(), only_live_dispatch);
    for (path, bytes, writes) in saved {
        assert_eq!(rig.store.bytes(&rig.space, &path), Some(bytes), "{path}");
        assert_eq!(rig.store.write_count(&rig.space, &path), writes, "{path}");
    }
}

type ApprovalHold = (mpsc::Sender<()>, mpsc::Receiver<()>);

struct ApprovalCheck {
    real: Arc<dyn ViewCheck>,
    gate: Mutex<Option<ApprovalHold>>,
}

impl ApprovalCheck {
    fn hold(&self) -> (mpsc::Receiver<()>, mpsc::Sender<()>) {
        let (entered, entering) = mpsc::channel();
        let (release, waiting) = mpsc::channel();
        assert!(self
            .gate
            .lock()
            .unwrap()
            .replace((entered, waiting))
            .is_none());
        (entering, release)
    }
}

impl ViewCheck for ApprovalCheck {
    fn check(
        &self,
        view: &str,
        expired: Arc<dyn Fn() -> bool + Send + Sync>,
        stop: Arc<AtomicBool>,
    ) -> Result<Vec<ViewDiagnostic>, ViewCheckError> {
        let gate = self.gate.lock().unwrap().take();
        if let Some((entered, waiting)) = gate {
            entered.send(()).unwrap();
            waiting
                .recv_timeout(ANSWER_WAIT)
                .map_err(|_| ViewCheckError::Unavailable)?;
        }
        self.real.check(view, expired, stop)
    }
}

#[test]
fn v2_approval_rereads_run_off_the_rpc_loop_and_keep_their_write_results() {
    let config = ShortTempDir::new();
    let file = install_fixture(
        config.path(),
        &TrustFile::empty(),
        "drawing",
        &[
            ("plugin.json", FILL_PLUGIN),
            ("l.js", plugin_support::LOADER),
        ],
    );
    let file = install_fixture(
        config.path(),
        &file,
        "shapes",
        &[("plugin.json", KIND_PLUGIN), ("kinds/dot.json", DOTS)],
    );
    let kind_path = config
        .path()
        .join("plugins")
        .join(
            &file
                .plugins()
                .iter()
                .find(|p| p.name == "shapes")
                .unwrap()
                .hash,
        )
        .join("kinds/dot.json");
    let trust_path = config.path().join("trust.json");
    let check = Arc::new(ApprovalCheck {
        real: build_view_check(),
        gate: Mutex::default(),
    });
    // The barrier proves RPC ordering, not how much of a wall-clock second the machine uses.
    let view_time = Instant::now();
    let trust = FsHostTrust::unwatched_with_view_clock(
        config.path(),
        Arc::new(|_| {}),
        check.clone(),
        Arc::new(move || view_time),
    );
    let stall_reread = || {
        let replacement = kind_path.with_extension("new");
        std::fs::copy(&kind_path, &replacement).unwrap();
        std::fs::rename(replacement, &kind_path).unwrap();
        check.hold()
    };
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        ..panel_support::PanelServerConfig::default()
    });
    let terminal = rig.spawn_terminal();
    rig.wait_listed(std::path::Path::new(&rig.space.0));
    rig.store.write_outside(
        &rig.space,
        &plugin_support::panel_path("dots"),
        plugin_support::panel_json("drawing@1/dots").into_bytes(),
    );
    rig.store.write_outside(
        &rig.space,
        &plugin_support::panel_path("alternate"),
        plugin_support::panel_json("drawing@1/alternate").into_bytes(),
    );
    let mut client = rig.client();
    let (_, initial) = panel_support::watch_panels(&mut client, &rig.space, 1);
    let ready = |p: &combine_protocol::Panels| {
        ["dots", "alternate"].iter().all(|id| {
            p.panels
                .iter()
                .any(|p| p.id == *id && p.state == PanelState::Untrusted)
        })
    };
    if !ready(&initial) {
        panels_when(&client, ready);
    }
    let manifest = ask_manifest(&mut client, &rig.space, "dots", 2);
    let other = ask_manifest(&mut client, &rig.space, "alternate", 7);
    assert!(!other.approved);
    assert_ne!(other.manifest_hash, manifest.manifest_hash);
    let before = trust.current();
    let (entering, release) = stall_reread();
    client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(3),
        space: rig.space.0.clone(),
        panel: "dots".into(),
        manifest_hash: manifest.manifest_hash.clone(),
    }));
    entering.recv_timeout(ANSWER_WAIT).unwrap();
    let written = combined::model::parse_trust_file(&std::fs::read(&trust_path).unwrap()).unwrap();
    assert!(written.approval(&manifest.manifest_hash).is_some());
    assert_eq!(trust.current().generation, before.generation);
    assert!(trust
        .current()
        .file
        .approval(&manifest.manifest_hash)
        .is_none());

    // Terminal attach doesn't depend on the settings read or the trust snapshot.
    let unrelated = |client: &mut WireClient, approval_request: u64, request: u64| {
        client.send(&ClientMessage::Attach(Attach {
            request: RequestId(request),
            terminal: terminal.clone(),
            options: AttachRequestOptions {
                cols: 80,
                rows: 24,
                display: Display {
                    foreground: "#d4d4d4".into(),
                    background: "#1e1e1e".into(),
                    cursor_color: "#ffffff".into(),
                    cell_width: 8,
                    cell_height: 16,
                },
                observe: true,
                history: 0,
            },
            instance: None,
        }));
        message_until(client, |m| match m {
            DaemonMessage::Attached(m) => m.request == RequestId(request),
            DaemonMessage::PanelApproved(m) if m.request == RequestId(approval_request) => {
                panic!("approval answered before reread")
            }
            DaemonMessage::SettingSaved(m) if m.request == RequestId(approval_request) => {
                panic!("setting answered before reread")
            }
            DaemonMessage::Error(m)
                if [Some(RequestId(request)), Some(RequestId(approval_request))]
                    .contains(&m.request) =>
            {
                panic!("{m:?}")
            }
            _ => false,
        });
    };
    unrelated(&mut client, 3, 4);
    release.send(()).unwrap();
    let DaemonMessage::PanelApproved(approved) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::PanelApproved(approved) if approved.request == RequestId(3)),
    ) else {
        unreachable!()
    };
    assert_eq!(approved.manifest_hash, manifest.manifest_hash);
    assert_eq!(*trust.current().file, written);
    assert!(trust.current().plugins.iter().all(|p| p.approved.is_ok()));

    let save = |client: &mut WireClient, request, color, expected: Option<&str>| {
        client.send(&ClientMessage::SaveSetting(SaveSetting {
            request: RequestId(request),
            space: rig.space.0.clone(),
            key: "drawing.color".into(),
            value: serde_json::from_value(json!(color)).unwrap(),
            expected: expected.map(|value| serde_json::from_value(json!(value)).unwrap()),
        }));
    };
    let value_saved = |client: &WireClient, request| {
        let DaemonMessage::SettingSaved(saved) = message_until(
            client,
            |m| matches!(m, DaemonMessage::SettingSaved(saved) if saved.request == RequestId(request)),
        ) else {
            unreachable!()
        };
        saved
    };
    let before = trust.current();
    let (entering, release) = stall_reread();
    save(&mut client, 5, "blue", None);
    entering.recv_timeout(ANSWER_WAIT).unwrap();
    let persisted =
        combined::model::parse_trust_file(&std::fs::read(&trust_path).unwrap()).unwrap();
    assert_eq!(persisted.values().len(), 1);
    let value = &persisted.values()[0];
    assert_eq!(
        (&*value.space, &*value.key, &value.value),
        (&*rig.space.0, "drawing.color", &json!("blue"))
    );
    assert_eq!(trust.current().generation, before.generation);
    assert!(trust.current().file.values().is_empty());
    unrelated(&mut client, 5, 6);
    release.send(()).unwrap();
    assert!(value_saved(&client, 5).approved);
    let after = trust.current();
    assert_eq!(after.generation, before.generation + 1);
    assert_eq!(*after.file, persisted);

    // A new manifest write fails before it can edit trust.json. Its reread must nevertheless
    // notice the invalid file and the changed kind fingerprint, even while the old approvals hold.
    std::fs::write(&trust_path, "{ invalid").unwrap();
    let before = trust.current();
    let (entering, release) = stall_reread();
    client.send(&ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(8),
        space: rig.space.0.clone(),
        panel: "alternate".into(),
        manifest_hash: other.manifest_hash.clone(),
    }));
    entering.recv_timeout(ANSWER_WAIT).unwrap();
    assert_eq!(trust.current().generation, before.generation);
    assert_eq!(trust.current().state, TrustState::Loaded);
    unrelated(&mut client, 8, 9);
    release.send(()).unwrap();
    let DaemonMessage::Error(error) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::Error(error) if error.request == Some(RequestId(8))),
    ) else {
        unreachable!()
    };
    assert_eq!(error.code, ErrorCode::Internal);
    assert!(
        error.message.ends_with("; nothing was approved"),
        "{error:?}"
    );
    let after = trust.current();
    assert!(matches!(after.state, TrustState::Invalid(_)));
    assert_eq!(after.generation, before.generation + 1);
    assert_eq!(*after.file, persisted);
    assert!(after.file.approval(&other.manifest_hash).is_none());
    assert!(after.plugins.iter().all(|p| p.approved.is_ok()));

    // The failing value write also rereads; the settings write itself still lands.
    std::fs::write(&trust_path, persisted.encode()).unwrap();
    trust.reread();
    std::fs::write(&trust_path, "{ invalid").unwrap();
    let before = trust.current();
    let (entering, release) = stall_reread();
    save(&mut client, 10, "red", Some("blue"));
    entering.recv_timeout(ANSWER_WAIT).unwrap();
    assert_eq!(trust.current().generation, before.generation);
    unrelated(&mut client, 10, 11);
    release.send(()).unwrap();
    assert!(!value_saved(&client, 10).approved);
    assert_eq!(std::fs::read_to_string(trust_path).unwrap(), "{ invalid");
    let after = trust.current();
    assert!(matches!(after.state, TrustState::Invalid(_)));
    assert_eq!(after.generation, before.generation + 1);
    assert_eq!(*after.file, persisted);
    let bytes = rig.store.bytes(&rig.space, SETTINGS).unwrap();
    assert_eq!(
        parse_space_settings(&bytes).unwrap().values["drawing.color"],
        json!("red")
    );
}

#[test]
fn a_structurally_invalid_kind_on_daemon_load_keeps_the_dependents_exact_grey_result() {
    let config = ShortTempDir::new();
    let file = install_fixture(
        config.path(),
        &TrustFile::empty(),
        "drawing",
        &[
            ("plugin.json", FILL_PLUGIN),
            ("l.js", plugin_support::LOADER),
        ],
    );
    install_fixture(
        config.path(),
        &file,
        "shapes",
        &[("plugin.json", KIND_PLUGIN), ("kinds/dot.json", DOTS)],
    );
    let trust = FsHostTrust::unwatched_checked(
        config.path(),
        Arc::new(|_| {}),
        combined::wiring::loader::build_view_check(),
    );
    let engine = HeldLoaderEngine::new();
    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        host_trust: Some(trust.clone()),
        loader_engine: Some(Arc::new(engine.clone())),
        ..panel_support::PanelServerConfig::default()
    });
    rig.spawn_terminal();
    rig.wait_listed(std::path::Path::new(&rig.space.0));
    rig.store.write_outside(
        &rig.space,
        "panels/dots/panel.json",
        plugin_support::panel_json("drawing@1/dots").into_bytes(),
    );
    let mut client = rig.client();
    let (_, initial) = panel_support::watch_panels(&mut client, &rig.space, 1);
    if !initial
        .panels
        .iter()
        .any(|p| p.id == "dots" && p.state == PanelState::Untrusted)
    {
        message_until(&client, |m| {
            matches!(m, DaemonMessage::Panels(p) if
            p.panels.iter().any(|p| p.id == "dots" && p.state == PanelState::Untrusted))
        });
    }
    client.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
        request: RequestId(2),
        space: rig.space.0.clone(),
        panel: "dots".to_owned(),
    }));
    let DaemonMessage::ExecutionManifest(manifest) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::ExecutionManifest(m) if m.request == RequestId(2)),
    ) else {
        unreachable!()
    };
    trust
        .record(combined::model::ManifestApproval {
            hash: manifest.manifest_hash,
            space: rig.space.0.clone(),
            panel: "dots".to_owned(),
            origin: Origin::User,
            at_ms: as_of_ms(),
            settings: BTreeMap::new(),
        })
        .unwrap();
    assert!(engine.wait_for_runs(1));
    let text = r#"[{"x":42}]"#;
    engine.finish(0, Ok(HeldLoaderEngine::returned(text, finished_ms())));
    let DaemonMessage::Panels(good) = message_until(&client, |m| {
        matches!(m, DaemonMessage::Panels(p) if
        p.panels.iter().any(|p| p.plugin.as_ref().is_some_and(|plugin| plugin.announcement.is_some())))
    }) else {
        unreachable!()
    };
    let id = entry(&good, "dots")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .as_ref()
        .unwrap()
        .result_id;
    let hash = dot_hash(DOTS);

    install_fixture(
        config.path(),
        &trust.current().file,
        "shapes",
        &[
            ("plugin.json", KIND_PLUGIN),
            ("kinds/dot.json", r#"{"version":2}"#),
        ],
    );
    trust.reread();
    let reason = "the kind shapes/dot: /version must be 1";
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let listing = client
            .space_plugins(deadline.saturating_duration_since(Instant::now()))
            .expect("plugin listing");
        let declaring = listing.plugins.iter().find(|p| p.name == "shapes").unwrap();
        if declaring.availability == PluginAvailability::PluginUnavailable {
            assert!(declaring.message.as_deref().unwrap().contains(reason));
            break;
        }
    }
    let DaemonMessage::Panels(grey) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::Panels(p) if p.panels.iter().any(|p| p.error.as_ref().is_some_and(|e| e.code == "kind_missing"))),
    ) else {
        unreachable!()
    };
    let dependent = entry(&grey, "dots");
    let error = dependent.error.as_ref().unwrap();
    assert_eq!(error.code, "kind_missing");
    assert!(error.message.contains(reason), "{error:?}");
    let plug = dependent.plugin.as_ref().unwrap();
    assert!(plug.kind.is_none());
    let kept = plug.announcement.as_ref().unwrap();
    assert_eq!((kept.result_id, kept.mark), (id, ResultMark::Failed));
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request: RequestId(3),
        space: rig.space.0.clone(),
        panel: "dots".to_owned(),
        result_id: id,
    }));
    let DaemonMessage::PanelResult(result) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::PanelResult(r) if r.request == RequestId(3)),
    ) else {
        unreachable!()
    };
    assert_eq!(result.kind_hash.as_deref(), Some(hash.as_str()));
    assert_eq!(result.result.as_str(), text);
    client.send(&ClientMessage::GetKind(GetKind {
        request: RequestId(4),
        hash,
    }));
    let DaemonMessage::Kind(reply) = message_until(
        &client,
        |m| matches!(m, DaemonMessage::Kind(k) if k.request == RequestId(4)),
    ) else {
        unreachable!()
    };
    assert_eq!(reply.definition.as_str(), DOTS);
}

fn selection_ref(id: &str) -> serde_json::Value {
    json!({"backend":"github","site":"github.com","scope":"demo/project","id":id})
}

fn select_dot_and_wait_for_panels(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
    predicate: impl Fn(&combine_protocol::Panels) -> bool,
) -> combine_protocol::Panels {
    use combine_protocol::{SelectionJson, SelectionReason, SelectionSetOutcome, SetSelection};

    let request = RequestId(request);
    client.send(&ClientMessage::SetSelection(SetSelection {
        request,
        space: space.0.clone(),
        key: "dot".into(),
        value: SelectionJson::new("42".into()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));

    // A changed panels push can precede the reply in the same flush. Wait for both
    // on this connection; the daemon will not repeat an unchanged announcement.
    let mut applied = false;
    let mut offered = None;
    message_until(client, |message| {
        match message {
            DaemonMessage::SelectionSet(reply) if reply.request == request => {
                assert!(matches!(reply.outcome, SelectionSetOutcome::Applied { .. }));
                applied = true;
            }
            DaemonMessage::Panels(panels)
                if panels.space == space.0 && panels.request.is_none() && predicate(panels) =>
            {
                offered = Some(panels.clone());
            }
            _ => {}
        }
        applied && offered.is_some()
    });
    offered.unwrap()
}

fn set_selection(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
    key: &str,
    value: serde_json::Value,
    reason: combine_protocol::SelectionReason,
    expected: Option<serde_json::Value>,
) -> combine_protocol::SelectionSetOutcome {
    let request = RequestId(request);
    client.send(&ClientMessage::SetSelection(
        combine_protocol::SetSelection {
            request,
            space: space.0.clone(),
            key: key.to_owned(),
            value: combine_protocol::SelectionJson::new(value.to_string()).unwrap(),
            reason,
            expected: expected
                .map(|value| combine_protocol::SelectionJson::new(value.to_string()).unwrap()),
            chosen_in: None,
        },
    ));
    let DaemonMessage::SelectionSet(reply) = message_until(
        client,
        |message| matches!(message, DaemonMessage::SelectionSet(reply) if reply.request == request),
    ) else {
        unreachable!()
    };
    reply.outcome
}

fn selection_snapshot(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
) -> combine_protocol::Panels {
    let request = RequestId(request);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request,
        space: space.0.clone(),
    }));
    let DaemonMessage::Panels(first) = message_until(
        client,
        |message| matches!(message, DaemonMessage::Panels(panels) if panels.request == Some(request)),
    ) else {
        unreachable!()
    };
    if first.error.is_none() {
        first
    } else {
        let DaemonMessage::Panels(panels) = message_until(
            client,
            |message| matches!(message, DaemonMessage::Panels(panels) if panels.error.is_none()),
        ) else {
            unreachable!()
        };
        panels
    }
}

fn selection_offer(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
) -> combine_protocol::ResultAnnouncement {
    let panels = selection_snapshot(space, client, request);
    let offered = |panels: &combine_protocol::Panels| {
        entry(panels, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .announcement
            .clone()
    };
    offered(&panels).unwrap_or_else(|| {
        let DaemonMessage::Panels(panels) = message_until(client, |message| match message {
            DaemonMessage::Panels(panels) => offered(panels).is_some(),
            _ => false,
        }) else {
            unreachable!()
        };
        offered(&panels).unwrap()
    })
}

fn selected_pull(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
    result_id: u64,
) -> Result<combine_protocol::PanelResult, ErrorMessage> {
    panel_result_on(space, client, request, "detail", result_id)
}

fn panel_result_on(
    space: &SpaceId,
    client: &mut WireClient,
    request: u64,
    panel: &str,
    result_id: u64,
) -> Result<combine_protocol::PanelResult, ErrorMessage> {
    let request = RequestId(request);
    client.send(&ClientMessage::GetPanelResult(GetPanelResult {
        request,
        space: space.0.clone(),
        panel: panel.to_owned(),
        result_id,
    }));
    match message_until(client, |message| match message {
        DaemonMessage::PanelResult(result) => result.request == request,
        DaemonMessage::Error(error) => error.request == Some(request),
        _ => false,
    }) {
        DaemonMessage::PanelResult(result) => Ok(result),
        DaemonMessage::Error(error) => Err(error),
        _ => unreachable!(),
    }
}

fn install_detail_fill(world: &World, output: &str, declaration: &str) {
    let manifest = json!({
        "version": 1, "name": "details", "release": "1.0.0",
        "panels": {"detail": {"title": "Detail", "loader": "l.js", (output): declaration}}
    })
    .to_string();
    world.trust.install(
        Scope::Host,
        &[("plugin.json", &manifest), ("l.js", plugin_support::LOADER)],
    );
    world.panel("detail", "details@1/detail");
}

fn detail_run_status(world: &mut World, args: &Value) -> Value {
    let status = world.mcp.tool("panel_status", args.clone());
    assert!(!status.is_error, "{status:?}");
    status.body["run"].clone()
}

fn completed_detail_run(world: &mut World, args: &Value, generation: u64) -> Value {
    let mut run = Value::Null;
    assert!(
        wait_until(ANSWER_WAIT, || {
            run = detail_run_status(world, args);
            run["last"]["generation"] == generation
        }),
        "detail generation {generation} did not finish: {run}"
    );
    run
}

fn detail_failures(ty: &str, items: &[Value; 2]) -> [(&'static str, &'static str, Value); 2] {
    [
        (
            "invalid_output",
            "at most one record",
            json!({"type": ty, "records": items}),
        ),
        (
            "empty_with_errors",
            "the first is not_found: Missing",
            json!({"type": ty, "records": [], "errors": [
                {"source": "detail", "code": "not_found", "message": "Missing"}
            ]}),
        ),
    ]
}

fn assert_detail_failure(run: &Value, code: &str, summary: &str) {
    let last = &run["last"];
    assert_eq!(last["outcome"], "failed", "{run}");
    assert_eq!(last["code"], code, "{run}");
    assert!(last["message"].as_str().unwrap().contains(summary), "{run}");
}

#[test]
fn checked_detail_replaces_a_populated_draw_only_on_success() {
    use combine_protocol::{SelectionReason, SelectionSetOutcome};

    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (kind, key, ty, field) in [
        (
            "combine@1/issue-detail",
            "selected_issue",
            "combine/issue_detail@1",
            "issue",
        ),
        (
            "combine@1/pr-detail",
            "selected_pr",
            "combine/pull_request_detail@1",
            "pull_request",
        ),
    ] {
        let mut world = World::selection();
        let old_manifest = world.wait_manifest("detail").manifest_hash;
        install_detail_fill(&world, "kind", kind);
        let new_fill = world.watch_entry("detail", |panel| {
            panel.state == PanelState::Untrusted
                && panel.plugin.as_ref().is_some_and(|plugin| {
                    plugin.reference == "details@1/detail" && plugin.kind.is_some()
                })
        });
        let kind_hash = new_fill.plugin.unwrap().kind.unwrap().hash;
        assert_ne!(world.approve_directly("detail"), old_manifest);
        world.watch_entry("detail", |panel| {
            panel
                .plugin
                .as_ref()
                .is_some_and(|plugin| plugin.selection_empty)
        });

        let first_run = world.engine.runs();
        let select = |world: &mut World, index, value: &Value| {
            let request = world.request().0;
            assert!(
                matches!(
                    set_selection(
                        &world.space,
                        &mut world.client,
                        request,
                        key,
                        value.clone(),
                        SelectionReason::Gesture,
                        None
                    ),
                    SelectionSetOutcome::Applied { .. }
                ),
                "{key}: {value}"
            );
            assert!(world.engine.wait_for_runs(index + 1));
            let held = world.engine.run(index);
            assert!(held.scheduled);
            assert_eq!(
                held.request.record_schema,
                Some(RecordSchema::Registry(ty.to_owned()))
            );
            let selection = held.request.selection.unwrap();
            assert_eq!(
                selection.state,
                BTreeMap::from([(key.to_owned(), value.clone())])
            );
            assert_eq!(selection.last.as_deref(), Some(key));
        };
        let items = &fixture[ty];
        let first_ref = &items[0][field]["ref"];
        let second_ref = &items[1][field]["ref"];
        select(&mut world, first_run, first_ref);
        let populated = json!({"type": ty, "records": items[..1], "errors": []}).to_string();
        world.finish(first_run, &populated);
        let request = world.request().0;
        let base = selection_offer(&world.space, &mut world.client, request);
        assert_eq!(base.mark, ResultMark::Current);
        assert!(base.fresh_publication);
        assert_eq!(base.target_generation, Some(base.generation));
        assert_eq!((base.records, base.errors), (1, 0));
        let request = world.request().0;
        let original =
            selected_pull(&world.space, &mut world.client, request, base.result_id).unwrap();
        assert_eq!(original.kind_hash.as_deref(), Some(kind_hash.as_str()));
        assert_eq!(original.descriptor.record_type, ty);
        assert_eq!(original.result.as_str(), populated);

        let pending_target = |world: &mut World| {
            let request = world.request().0;
            let snapshot = selection_snapshot(&world.space, &mut world.client, request);
            let detail = entry(&snapshot, "detail").plugin.as_ref().unwrap();
            assert!(!detail.selection_empty);
            let draw = detail.announcement.as_ref().unwrap();
            assert_eq!(
                (draw.result_id, draw.generation),
                (base.result_id, base.generation)
            );
            assert!(!draw.fresh_publication);
            draw.target_generation.unwrap()
        };
        let mut third_ref = first_ref.clone();
        third_ref["id"] = json!("99");
        let mut generation = base.generation;
        for (offset, ((code, summary, result), reference)) in detail_failures(ty, items)
            .into_iter()
            .zip([second_ref, &third_ref])
            .enumerate()
        {
            let index = first_run + offset + 1;
            select(&mut world, index, reference);
            let target = pending_target(&mut world);
            assert!(target > generation);
            generation = target;
            world.finish(index, &result.to_string());
            let args = json!({"panel":"detail","input":{"state":{(key): reference},"last":key}});
            assert_detail_failure(
                &completed_detail_run(&mut world, &args, target),
                code,
                summary,
            );
            message_until(&world.client, |message| {
                let DaemonMessage::Panels(panels) = message else {
                    return false;
                };
                if panels.space != world.space.0 {
                    return false;
                }
                let panel = entry(panels, "detail");
                let draw = panel
                    .plugin
                    .as_ref()
                    .unwrap()
                    .announcement
                    .as_ref()
                    .unwrap();
                assert!(
                    draw.target_generation != Some(target) || !draw.fresh_publication,
                    "failure published a draw: {draw:?}"
                );
                if draw.target_generation != Some(target) || panel.state != PanelState::Failed {
                    return false;
                }
                assert_eq!(
                    (draw.result_id, draw.generation),
                    (base.result_id, base.generation)
                );
                true
            });
            let request = world.request().0;
            let kept =
                selected_pull(&world.space, &mut world.client, request, base.result_id).unwrap();
            assert_eq!(kept.result_id, original.result_id);
            assert_eq!(kept.kind_hash, original.kind_hash);
            assert_eq!(kept.result, original.result);
        }

        let mut incompatible = first_ref.clone();
        incompatible["site"] = json!("github.example");
        select(&mut world, first_run + 3, &incompatible);
        let target = pending_target(&mut world);
        assert!(target > generation);
        let empty = json!({"type": ty, "records": [], "errors": []}).to_string();
        world.finish(first_run + 3, &empty);
        let DaemonMessage::Panels(panels) = message_until(&world.client, |message| {
            matches!(message, DaemonMessage::Panels(panels)
                if panels.space == world.space.0 && panels.panels.iter().any(|panel|
                    panel.id == "detail" && panel.plugin.as_ref()
                        .and_then(|plugin| plugin.announcement.as_ref())
                        .is_some_and(|draw| draw.fresh_publication
                            && draw.mark == ResultMark::Current
                            && draw.generation == target
                            && draw.target_generation == Some(target)
                            && draw.result_id != base.result_id)))
        }) else {
            unreachable!()
        };
        let detail = entry(&panels, "detail").plugin.as_ref().unwrap();
        assert!(!detail.selection_empty);
        let replacement = detail.announcement.as_ref().unwrap();
        assert_eq!((replacement.records, replacement.errors), (0, 0));
        let request = world.request().0;
        let result = selected_pull(
            &world.space,
            &mut world.client,
            request,
            replacement.result_id,
        )
        .unwrap();
        assert_eq!(result.result_id, replacement.result_id);
        assert_eq!(result.kind_hash, original.kind_hash);
        assert_eq!(result.descriptor.record_type, ty);
        assert_eq!(result.result.as_str(), empty);
    }
}

#[test]
fn kindless_registry_details_use_the_same_count_and_outcomes() {
    let fixture: BTreeMap<String, [Value; 2]> =
        serde_json::from_str(include_str!("fixtures/detail-admission.json")).unwrap();
    for (ty, items) in fixture {
        let mut world = World::start();
        install_detail_fill(&world, "produces", &ty);
        world.watch_entry("detail", |panel| panel.state == PanelState::Untrusted);
        world.approve_directly("detail");
        let args = json!({"panel": "detail"});
        let running_generation = |world: &mut World, index| {
            assert!(world.engine.wait_for_runs(index + 1));
            let held = world.engine.run(index);
            assert!(held.scheduled);
            assert_eq!(
                held.request.record_schema,
                Some(RecordSchema::Registry(ty.clone()))
            );
            let run = detail_run_status(world, &args);
            assert_eq!(run["running"], true, "{run}");
            run["generation"].as_u64().unwrap()
        };
        let mut generation = running_generation(&mut world, 0);
        let populated = json!({"type": ty, "records": items[..1], "errors": []}).to_string();
        world.finish(0, &populated);
        let run = completed_detail_run(&mut world, &args, generation);
        assert_eq!(run["last"]["outcome"], "ok");
        assert_eq!(run["last"]["records"], 1);
        let base = announced(&world, "detail");
        assert_eq!(base.generation, generation);
        let original = world.result("detail", base.result_id).unwrap();
        assert!(original.kind_hash.is_none());
        assert_eq!(original.descriptor.record_type, ty);
        assert_eq!(original.result.as_str(), populated);

        for (offset, (code, summary, result)) in
            detail_failures(&ty, &items).into_iter().enumerate()
        {
            let index = offset + 1;
            world.refresh("detail");
            let running = running_generation(&mut world, index);
            assert!(running > generation);
            generation = running;
            world.finish(index, &result.to_string());
            let run = completed_detail_run(&mut world, &args, generation);
            assert_detail_failure(&run, code, summary);
            assert_eq!(run["last_good"]["result_id"], base.result_id.to_string());
            assert_eq!(run["last_good"]["generation"], base.generation);
            let kept = world.result("detail", base.result_id).unwrap();
            assert_eq!(kept.result_id, original.result_id);
            assert!(kept.kind_hash.is_none());
            assert_eq!(kept.result, original.result);
        }

        world.refresh("detail");
        let running = running_generation(&mut world, 3);
        assert!(running > generation);
        let empty = json!({"type": ty, "records": [], "errors": []}).to_string();
        world.finish(3, &empty);
        let run = completed_detail_run(&mut world, &args, running);
        assert_eq!(run["last"]["outcome"], "ok");
        assert_eq!(run["last"]["records"], 0);
        assert_eq!(run["last"]["errors"], 0);
        assert_eq!(run["last_good"]["generation"], running);
        let id = run["last_good"]["result_id"]
            .as_str()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        assert_ne!(id, base.result_id);
        let replacement = world.result("detail", id).unwrap();
        assert_eq!(replacement.result_id, id);
        assert!(replacement.kind_hash.is_none());
        assert_eq!(replacement.descriptor.record_type, ty);
        assert_eq!(replacement.result.as_str(), empty);
    }
}

#[test]
fn distinct_clients_get_only_their_own_checked_detail_and_offers() {
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};
    let mut world = World::selection();
    let mut b = world.rig.client();
    selection_snapshot(&world.space, &mut b, 700);
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            701,
            "selected_issue",
            selection_ref("7"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(matches!(
        set_selection(
            &world.space,
            &mut b,
            702,
            "selected_issue",
            selection_ref("8"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(4));
    for (run, id) in [(2, "7"), (3, "8")] {
        let context = world.engine.run(run).request.selection.unwrap();
        assert_eq!(
            context.state,
            BTreeMap::from([("selected_issue".to_owned(), selection_ref(id))])
        );
        assert_eq!(context.last.as_deref(), Some("selected_issue"));
    }
    let a_text = log_result(1);
    let b_text = log_result(2);
    world.finish(2, &a_text);
    world.finish(3, &b_text);
    let a = selection_offer(&world.space, &mut world.client, 703);
    let b_offer = selection_offer(&world.space, &mut b, 704);
    assert_ne!(a.result_id, b_offer.result_id);
    assert!(a.fresh_publication && b_offer.fresh_publication);
    assert_eq!(a.target_generation, Some(a.generation));
    assert_eq!(b_offer.target_generation, Some(b_offer.generation));
    assert_eq!(
        selected_pull(&world.space, &mut world.client, 705, a.result_id)
            .unwrap()
            .result
            .as_str(),
        a_text
    );
    assert_eq!(
        selected_pull(&world.space, &mut b, 706, b_offer.result_id)
            .unwrap()
            .result
            .as_str(),
        b_text
    );
    expect_error(
        selected_pull(&world.space, &mut b, 707, a.result_id),
        ErrorCode::ResultGone,
    );

    let ignored = set_selection(
        &world.space,
        &mut world.client,
        708,
        "selected_issue",
        json!(null),
        Reason::Cleared,
        Some(selection_ref("old")),
    );
    let Outcome::Ignored { value } = ignored else {
        panic!("a stale expectation must be ignored")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(value.as_str()).unwrap(),
        selection_ref("7")
    );
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            709,
            "selected_issue",
            json!(null),
            Reason::Cleared,
            Some(selection_ref("7"))
        ),
        Outcome::Applied { .. }
    ));
    let empty = selection_snapshot(&world.space, &mut world.client, 710);
    let detail = entry(&empty, "detail").plugin.as_ref().unwrap();
    assert!(detail.selection_empty);
    assert!(detail.announcement.is_none());
    expect_error(
        selected_pull(&world.space, &mut world.client, 711, a.result_id),
        ErrorCode::ResultGone,
    );
    assert_eq!(
        selection_offer(&world.space, &mut b, 712).result_id,
        b_offer.result_id
    );

    set_selection(
        &world.space,
        &mut world.client,
        713,
        "selected_issue",
        selection_ref("7"),
        Reason::Gesture,
        None,
    );
    let reused = selection_offer(&world.space, &mut world.client, 714);
    assert_eq!(reused.result_id, a.result_id);
    assert!(
        !reused.fresh_publication,
        "reattaching a retained ID is not fresh evidence"
    );
    assert_eq!(reused.mark, ResultMark::Stale);
}

#[test]
fn a_kept_result_keeps_its_subject() {
    use combine_protocol::SelectionReason as Reason;
    let mut world = World::selection();
    let mut request = 900;
    let mut pick = |world: &mut World, id: &str| {
        request += 1;
        set_selection(
            &world.space,
            &mut world.client,
            request,
            "selected_issue",
            selection_ref(id),
            Reason::Gesture,
            None,
        );
    };
    let label = |announced: &combine_protocol::ResultAnnouncement| {
        announced.subject.clone().map(|subject| subject.label)
    };
    pick(&mut world, "7");
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &log_result(1));
    let first = selection_offer(&world.space, &mut world.client, 920);
    assert_eq!(label(&first).as_deref(), Some("demo/project#7"));

    pick(&mut world, "8");
    assert!(world.engine.wait_for_runs(4));
    let kept = selection_offer(&world.space, &mut world.client, 921);
    assert_eq!(kept.result_id, first.result_id);
    assert_eq!(kept.subject, first.subject);

    world.finish(3, &log_result(2));
    let DaemonMessage::Panels(panels) = message_until(&world.client, |message| {
        matches!(message, DaemonMessage::Panels(panels)
            if entry(panels, "detail")
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|announced| announced.result_id != first.result_id))
    }) else {
        unreachable!()
    };
    let next = entry(&panels, "detail")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .clone()
        .unwrap();
    assert_eq!(label(&next).as_deref(), Some("demo/project#8"));
}

/// The `panels` pushes (no `request`) `client` gets until a message `until` picks arrives.
fn pushes_until(client: &WireClient, until: impl Fn(&DaemonMessage) -> bool) -> usize {
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut pushes = 0;
    loop {
        let message = client.recv_waiting(deadline.saturating_duration_since(Instant::now()));
        if until(&message) {
            return pushes;
        }
        if matches!(&message, DaemonMessage::Panels(panels) if panels.request.is_none()) {
            pushes += 1;
        }
    }
}

#[test]
fn a_settled_dependent_panel_pushes_panels_only_when_what_it_shows_changes() {
    // #332: every selection turn pushed a space with a dependent panel its panels, changed or
    // not, so a daemon whose passes kept re-dirtying the selection pushed them forever.
    use combine_protocol::{PinPanel, SelectionReason as Reason, SelectionSetOutcome as Outcome};
    let mut world = World::selection();
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            801,
            "selected_issue",
            selection_ref("7"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &log_result(1));
    let first = selection_offer(&world.space, &mut world.client, 802);
    let settled = Instant::now() + ANSWER_WAIT;
    while world.quiet_panels().is_some() {
        assert!(
            Instant::now() < settled,
            "the settled panels kept being pushed"
        );
    }

    // A refused pin runs a selection turn that changes nothing the client is shown.
    for request in 803..806 {
        let request = RequestId(request);
        world.client.send(&ClientMessage::PinPanel(PinPanel {
            request,
            space: world.space.0.clone(),
            panel: "detail".to_owned(),
        }));
        let pushes = pushes_until(&world.client, |message| match message {
            DaemonMessage::Error(error) => error.request == Some(request),
            DaemonMessage::PanelPinned(pinned) => pinned.request == request,
            _ => false,
        });
        assert_eq!(pushes, 0, "an unchanged dependent panel was pushed again");
    }
    assert_eq!(world.quiet_panels(), None);

    // A real change is still pushed: the result of a new pick.
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            806,
            "selected_issue",
            selection_ref("8"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(4));
    world.finish(3, &log_result(2));
    let DaemonMessage::Panels(pushed) = message_until(&world.client, |message| match message {
        DaemonMessage::Panels(panels) => {
            panels.request.is_none()
                && entry(panels, "detail")
                    .plugin
                    .as_ref()
                    .and_then(|plugin| plugin.announcement.as_ref())
                    .is_some_and(|announced| announced.result_id != first.result_id)
        }
        _ => false,
    }) else {
        unreachable!()
    };
    let announced = entry(&pushed, "detail")
        .plugin
        .as_ref()
        .unwrap()
        .announcement
        .clone()
        .unwrap();
    assert_eq!(announced.records, 2);
}

#[test]
fn a_change_to_a_panel_trimmed_from_the_frame_pushes_nothing() {
    // #345: a dependent panel left out of an oversized `panels` still took part in the
    // comparison, so a change nobody could see pushed the same list again.
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};
    let mut world = World::selection();
    world
        .rig
        .check
        .answer_all(Ok(DiagramVerdict::Failed(DiagramFailure {
            code: FailureCode::Syntax,
            message: "\u{1}".repeat(1_024),
            line: Some(u32::MAX),
            column: Some(u32::MAX),
            snippet: Some("\u{1}".repeat(1_024)),
        })));
    // Unwatched while the diagrams are checked, so no frame of them is built for each verdict.
    world
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    let title = "\\\"".repeat(1_024);
    for index in 0..90 {
        let id = format!("{index:a>255}");
        world.write(
            &format!("panels/{id}/panel.json"),
            &format!(r#"{{"version":1,"renderer":"mermaid","title":"{title}"}}"#),
        );
        world.write(&format!("panels/{id}/content.md"), "x");
    }
    // Every verdict is a push of its own, so a quiet spell can end with some still to come.
    assert!(
        wait_until(ANSWER_WAIT, || {
            world.rig.panels.list(&world.space).is_ok_and(|list| {
                let failed = list.panels.iter().filter(|p| p.state == PanelState::Failed);
                failed.count() == 90
            })
        }),
        "the 90 diagrams never all failed"
    );
    let (_, panels) = world.rewatch();
    assert!(panels
        .skipped
        .iter()
        .any(|p| p.panel == "detail" && p.reason == TRIMMED_REASON));

    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            820,
            "selected_issue",
            selection_ref("7"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &log_result(1));
    assert!(
        world.quiet_panels().is_none(),
        "a change nobody could see was pushed"
    );
}

/// Asks `client` to watch a space the host doesn't list, and waits for the refusal.
fn refused_watch(client: &mut WireClient, request: u64) {
    let request = RequestId(request);
    client.send(&ClientMessage::WatchLayout(WatchLayout {
        request,
        space: "/not/a/listed/space".to_owned(),
    }));
    let DaemonMessage::Error(error) = message_until(
        client,
        |message| matches!(message, DaemonMessage::Error(error) if error.request == Some(request)),
    ) else {
        unreachable!();
    };
    assert_eq!(error.code, ErrorCode::UnknownSpace);
}

#[test]
fn a_refused_watch_keeps_the_existing_watch_offered_its_dependent_results() {
    // #332 review: a refused watch forgot what the connection's current watch was offered, so a
    // dependent result landing afterwards was never pushed to it.
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};
    let mut world = World::selection();
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            850,
            "selected_issue",
            selection_ref("7"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(3));
    // The watcher can report the setup's own writes late, which pushes the panels once more.
    let settled = Instant::now() + ANSWER_WAIT;
    while world.quiet_panels().is_some() {
        assert!(
            Instant::now() < settled,
            "the settled panels kept being pushed"
        );
    }
    refused_watch(&mut world.client, 851);
    world.finish(2, &log_result(1));
    // A positive wait: validation, completion and the push all follow the loader's reply, so
    // the quiet window is too short for it on a loaded machine.
    let offered = world.next(&world.client, ANSWER_WAIT, |message| match message {
        DaemonMessage::Panels(panels)
            if panels.request.is_none()
                && entry(panels, "detail")
                    .plugin
                    .as_ref()
                    .is_some_and(|plugin| plugin.announcement.is_some()) =>
        {
            Some(())
        }
        _ => None,
    });
    assert!(
        offered.is_some(),
        "the old watch never got its selected result"
    );
}

#[test]
fn a_refused_watch_does_not_release_panels_ahead_of_the_first_layout() {
    // A refused watch cleared the gate an earlier watch still waiting for its first layout
    // holds, so a `panels` push could precede the layout that answers that watch.
    let (mut world, store) = World::stalling();
    let stalled = store.stall(&world.space, combined::core::LAYOUT_FILE);
    world.client.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(853),
        space: world.space.0.clone(),
    }));
    assert!(daemon_support::wait_until(ANSWER_WAIT, || store.entered()));
    refused_watch(&mut world.client, 854);
    // A records panel takes no tile, so creating it doesn't wait for the stalled layout.
    let created = world.mcp.tool(
        "create_panel",
        json!({"id":"gated","renderer":"records","records":{"type":"combine/log@1","records":[]}}),
    );
    assert!(!created.is_error, "{created:?}");
    let premature = world.next(&world.client, QUIET, |message| match message {
        DaemonMessage::Panels(panels) if panels.panels.iter().any(|panel| panel.id == "gated") => {
            Some(())
        }
        _ => None,
    });
    assert!(
        premature.is_none(),
        "panels preceded the first layout answer"
    );
    stalled.release();
}

#[test]
fn a_panels_push_during_a_settings_read_is_replaced_once_the_read_lands() {
    // #332 review: a push the daemon sends for an unrelated change while a settings read is in
    // flight shows the selected result as not ready. Once the read lands the result is current
    // again, and the watcher must be pushed it, not left with the interim view.
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};

    let (base, store) = World::stalling();
    let mut world = World::selection_in(base);
    let mut observer = world.rig.client();
    selection_snapshot(&world.space, &mut observer, 860);

    // These plugins read no settings, so they still run with an unusable settings file, and
    // reading it again changes nothing the space itself announces.
    world.write(SETTINGS, "{");
    world.entry_until("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.kind.is_none())
    });
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            861,
            "selected_issue",
            selection_ref("7"),
            Reason::Gesture,
            None
        ),
        Outcome::Applied { .. }
    ));
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &log_result(1));
    let result_id = |panels: &combine_protocol::Panels| {
        entry(panels, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .announcement
            .as_ref()
            .map(|result| result.result_id)
    };
    let stable = world.panels_until(|panels| result_id(panels).is_some());
    let expected = result_id(&stable);

    let pending = store.stall(&world.space, SETTINGS);
    world.write(SETTINGS, "{ ");
    assert!(daemon_support::wait_until(ANSWER_WAIT, || store.entered()));
    let created = world.mcp.tool(
        "create_panel",
        json!({"id":"side","renderer":"markdown","content":"unrelated change"}),
    );
    assert!(!created.is_error, "{created:?}");
    let passing = world.panels_until(|panels| {
        panels.request.is_none() && panels.panels.iter().any(|panel| panel.id == "side")
    });
    assert_eq!(
        result_id(&passing),
        None,
        "the read hides the result meanwhile"
    );
    pending.release();

    // An execution manifest is answered only once the read has landed.
    let mut request = 862;
    assert!(daemon_support::wait_until(ANSWER_WAIT, || {
        request += 1;
        let request = RequestId(request);
        observer.send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request,
            space: world.space.0.clone(),
            panel: "detail".to_owned(),
        }));
        matches!(
            message_until(&observer, |message| match message {
                DaemonMessage::ExecutionManifest(manifest) => manifest.request == request,
                DaemonMessage::Error(error) => error.request == Some(request),
                _ => false,
            }),
            DaemonMessage::ExecutionManifest(_)
        )
    }));
    let restored = world.next(&world.client, QUIET, |message| match message {
        DaemonMessage::Panels(panels) if result_id(panels) == expected => Some(()),
        _ => None,
    });
    assert!(restored.is_some(), "the watcher never got its result back");
}

#[test]
fn successful_layout_watches_activate_observed_transports_in_either_order() {
    use combine_protocol::{
        SelectionJson, SelectionReason, SelectionSetOutcome, SetSelection, WatchLayout,
    };
    let world = World::selection();
    let mut earlier = world.rig.client();
    let mut later = world.rig.client();
    selection_snapshot(&world.space, &mut later, 810);
    earlier.send(&ClientMessage::WatchLayout(WatchLayout {
        request: RequestId(811),
        space: "/not/a/listed/space".to_owned(),
    }));
    world
        .next(&earlier, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(811)) => {
                assert_eq!(error.code, ErrorCode::UnknownSpace);
                Some(())
            }
            _ => None,
        })
        .expect("a refused watch must answer without activating the transport");
    earlier.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(812),
        space: world.space.0.clone(),
        key: "selected_issue".to_owned(),
        value: SelectionJson::new(selection_ref("7").to_string()).unwrap(),
        reason: SelectionReason::Gesture,
        expected: None,
        chosen_in: None,
    }));
    world
        .next(&earlier, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(812)) => {
                assert_eq!(error.message, "the connection isn't watching that space");
                Some(())
            }
            _ => None,
        })
        .expect("a hello and refused watch confer no selection authority");
    selection_snapshot(&world.space, &mut earlier, 813);
    for (client, request, id) in [(&mut earlier, 814, "7"), (&mut later, 815, "8")] {
        assert!(matches!(
            set_selection(
                &world.space,
                client,
                request,
                "selected_issue",
                selection_ref(id),
                SelectionReason::Gesture,
                None
            ),
            SelectionSetOutcome::Applied { .. }
        ));
    }
    assert!(world.engine.wait_for_runs(4));
    assert_eq!(
        world.engine.run(2).request.selection.unwrap().state["selected_issue"],
        selection_ref("7")
    );
    assert_eq!(
        world.engine.run(3).request.selection.unwrap().state["selected_issue"],
        selection_ref("8")
    );
}

#[test]
fn clearing_a_selection_retires_a_real_late_reply_before_same_value_restore() {
    use combine_protocol::{SelectionReason as Reason, SelectionSetOutcome as Outcome};
    let mut world = World::selection();
    set_selection(
        &world.space,
        &mut world.client,
        720,
        "selected_issue",
        selection_ref("7"),
        Reason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(3));
    set_selection(
        &world.space,
        &mut world.client,
        721,
        "selected_issue",
        json!(null),
        Reason::Gesture,
        None,
    );
    let cleared = selection_snapshot(&world.space, &mut world.client, 722);
    assert!(
        entry(&cleared, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .selection_empty
    );
    let outcome = set_selection(
        &world.space,
        &mut world.client,
        723,
        "selected_issue",
        selection_ref("7"),
        Reason::Restore,
        None,
    );
    assert!(matches!(outcome, Outcome::Applied { .. }));
    world.finish(2, &log_result(1));
    assert!(world.engine.wait_for_runs(4));
    let pending = selection_snapshot(&world.space, &mut world.client, 724);
    let detail = entry(&pending, "detail").plugin.as_ref().unwrap();
    assert!(!detail.selection_empty);
    assert!(
        detail.announcement.is_none(),
        "the retired loader cannot republish its draw after recovery"
    );
    let context = world.engine.run(3).request.selection.unwrap();
    assert_eq!(context.last, None, "a restore never ranks a key");
    world.finish(3, &log_result(2));
    let current = selection_offer(&world.space, &mut world.client, 725);
    assert!(current.fresh_publication);
    assert_eq!(
        selected_pull(&world.space, &mut world.client, 726, current.result_id)
            .unwrap()
            .result
            .as_str(),
        log_result(2)
    );
}

#[test]
fn last_pr_setter_clears_each_holder_including_an_unwatched_client() {
    use combine_protocol::{
        SelectionReason as Reason, SelectionRefusalCode, SelectionSetOutcome as Outcome,
    };
    let mut world = World::selection();
    let mut b = world.rig.client();
    let mut empty = world.rig.client();
    selection_snapshot(&world.space, &mut b, 730);
    selection_snapshot(&world.space, &mut empty, 731);
    for (client, request, id) in [(&mut world.client, 732, "7"), (&mut b, 733, "8")] {
        set_selection(
            &world.space,
            client,
            request,
            "selected_pr",
            selection_ref(id),
            Reason::Gesture,
            None,
        );
    }
    world
        .client
        .send(&ClientMessage::UnwatchLayout(UnwatchLayout {}));
    world.client.send(&ClientMessage::SetSelection(
        combine_protocol::SetSelection {
            request: RequestId(739),
            space: world.space.0.clone(),
            key: "selected_pr".to_owned(),
            value: combine_protocol::SelectionJson::new("null".to_owned()).unwrap(),
            reason: Reason::Gesture,
            expected: None,
            chosen_in: None,
        },
    ));
    let unwatched = world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(739)) => {
                Some(error.clone())
            }
            _ => None,
        })
        .expect("an unwatched selection must be refused before application");
    assert_eq!(unwatched.code, ErrorCode::InvalidRequest);
    assert_eq!(
        unwatched.message,
        "the connection isn't watching that space"
    );
    world.rig.panels.close(&world.space, "prs").unwrap();
    let null_selected = |event: &combined::model::BusEvent| {
        event.topic == "pull_request.selected"
            && serde_json::from_str::<serde_json::Value>(&event.payload).unwrap()["value"].is_null()
    };
    let events = world.rig.wait_events(&world.space, |events| {
        events.iter().filter(|event| null_selected(event)).count() == 2
    });
    let clears: Vec<_> = events.iter().filter(|event| null_selected(event)).collect();
    assert_ne!(clears[0].source, clears[1].source);
    for event in &clears {
        assert!(matches!(
            event.source,
            combined::model::EventSource::Client { .. }
        ));
        assert_eq!(event.provenance, combined::model::Provenance::Automatic);
        assert!(event.cause.is_none());
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(&event.payload).unwrap(),
            json!({"key":"selected_pr","value":null})
        );
    }
    for client in [&world.client, &b] {
        let clear = world
            .next(client, ANSWER_WAIT, |message| match message {
                DaemonMessage::SelectionCleared(clear) if clear.key == "selected_pr" => {
                    Some(clear.clone())
                }
                _ => None,
            })
            .expect("each live holder gets its own clear, even without a watch");
        assert_eq!(
            clear.reason,
            combine_protocol::SelectionClearReason::NoSetter
        );
    }
    assert!(world
        .next(&empty, QUIET, |message| match message {
            DaemonMessage::SelectionCleared(clear) => Some(clear.clone()),
            _ => None,
        })
        .is_none());
    let mut replacement = world.rig.client();
    selection_snapshot(&world.space, &mut replacement, 734);
    assert!(matches!(
        set_selection(
            &world.space,
            &mut replacement,
            735,
            "selected_pr",
            selection_ref("7"),
            Reason::Restore,
            None
        ),
        Outcome::Refused {
            code: SelectionRefusalCode::UnknownKey,
            ..
        }
    ));
    b.send(&ClientMessage::ReopenPanel(ReopenPanel {
        request: RequestId(736),
        space: world.space.0.clone(),
        panel: "prs".to_owned(),
        tile: None,
    }));
    world
        .next(&b, ANSWER_WAIT, |message| match message {
            DaemonMessage::PanelReopened(reply) if reply.request == RequestId(736) => {
                Some(reply.clone())
            }
            _ => None,
        })
        .expect("reopen was not answered");
    selection_snapshot(&world.space, &mut replacement, 737);
    assert!(matches!(
        set_selection(
            &world.space,
            &mut replacement,
            738,
            "selected_pr",
            selection_ref("7"),
            Reason::Restore,
            None
        ),
        Outcome::Applied { .. }
    ));
    let after = world.rig.events(&world.space, None);
    assert_eq!(
        after
            .events
            .iter()
            .filter(|event| event.topic == "pull_request.selected")
            .count(),
        4,
        "two gestures and two automatic clears; neither restore appends an event"
    );
}

#[test]
fn a_checked_dependent_reply_waits_through_a_superseded_lock_read() {
    use combine_protocol::{SelectionJson, SelectionReason, SetSelection};
    let (base, store) = World::stalling();
    let mut world = World::selection_in(base);
    set_selection(
        &world.space,
        &mut world.client,
        750,
        "selected_issue",
        selection_ref("7"),
        SelectionReason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(3));
    let first = store.stall(&world.space, "plugins.lock.json");
    world.write("plugins.lock.json", r#"{"version":1,"plugins":{}}"#);
    assert!(daemon_support::wait_until(ANSWER_WAIT, || store.entered()));
    world
        .client
        .send(&ClientMessage::SetSelection(SetSelection {
            request: RequestId(751),
            space: world.space.0.clone(),
            key: "selected_issue".to_owned(),
            value: SelectionJson::new(selection_ref("8").to_string()).unwrap(),
            reason: SelectionReason::Gesture,
            expected: None,
            chosen_in: None,
        }));
    let error = world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(751)) => {
                Some(error.clone())
            }
            _ => None,
        })
        .expect("a pending input must prove non-application");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "the space's selection bindings are still loading; try again"
    );
    let text = log_result(1);
    world.finish(2, &text);
    let pending = selection_snapshot(&world.space, &mut world.client, 752);
    let detail = entry(&pending, "detail").plugin.as_ref().unwrap();
    assert!(!detail.selection_empty);
    assert!(detail.announcement.is_none());
    // The rewrite changes nothing a client is shown, so no `panels` push says the daemon saw
    // it (#332): it has once it has taken the change.
    let taken = store.changes_taken("plugins.lock.json");
    world.write("plugins.lock.json", "{ \"version\":1,\"plugins\":{} }\n");
    assert!(daemon_support::wait_until(ANSWER_WAIT, || {
        store.changes_taken("plugins.lock.json") > taken
    }));
    let winning = store.stall(&world.space, "plugins.lock.json");
    first.release();
    assert!(daemon_support::wait_until(ANSWER_WAIT, || store.entered()));
    let still_pending = selection_snapshot(&world.space, &mut world.client, 753);
    assert!(
        entry(&still_pending, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .announcement
            .is_none(),
        "the superseded answer cannot release the held terminal reply"
    );
    winning.release();
    let published = selection_offer(&world.space, &mut world.client, 754);
    assert!(published.fresh_publication);
    assert_eq!(published.finished_ms, finished_ms());
    assert_eq!(
        selected_pull(&world.space, &mut world.client, 755, published.result_id)
            .unwrap()
            .result
            .as_str(),
        text
    );
    let before = world.engine.runs();
    assert!(matches!(
        set_selection(
            &world.space,
            &mut world.client,
            756,
            "selected_issue",
            selection_ref("7"),
            SelectionReason::Restore,
            None
        ),
        combine_protocol::SelectionSetOutcome::Ignored { .. }
    ));
    assert_eq!(
        world.engine.runs(),
        before,
        "the rejected gesture did not change the held input or its rank"
    );
}

#[test]
fn semantic_selection_refusals_preserve_the_held_value_and_same_value_rank_is_not_an_event() {
    use combine_protocol::{
        SelectionReason as Reason, SelectionRefusalCode as Code, SelectionSetOutcome as Outcome,
    };
    let mut world = World::selection();
    set_selection(
        &world.space,
        &mut world.client,
        760,
        "selected_issue",
        selection_ref("7"),
        Reason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(3));
    for (request, key, value, code) in [
        (761, "unknown", selection_ref("8"), Code::UnknownKey),
        (
            762,
            "selected_issue",
            json!("not a reference"),
            Code::SchemaMismatch,
        ),
        (
            763,
            "selected_issue",
            json!({"oversize":"x".repeat(4_096)}),
            Code::SchemaMismatch,
        ),
    ] {
        let outcome = set_selection(
            &world.space,
            &mut world.client,
            request,
            key,
            value,
            Reason::Gesture,
            None,
        );
        let Outcome::Refused {
            code: actual,
            message,
        } = outcome
        else {
            panic!("the invalid selection was accepted")
        };
        assert_eq!(actual, code);
        assert!(message.len() < 512);
    }
    let Outcome::Ignored { value } = set_selection(
        &world.space,
        &mut world.client,
        764,
        "selected_issue",
        json!(null),
        Reason::Cleared,
        Some(selection_ref("8")),
    ) else {
        panic!("a refused proposal changed the held value")
    };
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(value.as_str()).unwrap(),
        selection_ref("7")
    );
    set_selection(
        &world.space,
        &mut world.client,
        765,
        "selected_issue",
        selection_ref("7"),
        Reason::Gesture,
        None,
    );
    assert_eq!(
        world.engine.runs(),
        3,
        "refusals and an unchanged sole-key rank cannot admit another detail run"
    );
    let before = world.rig.events(&world.space, None);
    assert_eq!(
        before
            .events
            .iter()
            .filter(|event| event.topic == "issue.selected")
            .count(),
        1
    );
    world.panel("conflicting", "choices@1/wrong-fill");
    let clear = world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::SelectionCleared(clear) if clear.key == "selected_issue" => {
                Some(clear.clone())
            }
            _ => None,
        })
        .expect("an external incompatible member must clear the prior agreement");
    assert_eq!(
        clear.reason,
        combine_protocol::SelectionClearReason::SchemaDisagreement
    );
    let refused = set_selection(
        &world.space,
        &mut world.client,
        766,
        "selected_issue",
        selection_ref("7"),
        Reason::Gesture,
        None,
    );
    let Outcome::Refused { code, message } = refused else {
        panic!("the disagreement was ignored")
    };
    assert_eq!(code, Code::SchemaDisagreement);
    assert_eq!(
        message,
        "the space already has a kind that sets selected_issue with another schema"
    );
    assert!(
        matches!(
            set_selection(
                &world.space,
                &mut world.client,
                767,
                "selected_issue",
                json!(null),
                Reason::Gesture,
                None
            ),
            Outcome::Applied { .. }
        ),
        "a null gesture needs a setter, not an agreement"
    );
    world.finish(2, &log_result(1));
    let empty = selection_snapshot(&world.space, &mut world.client, 768);
    assert!(
        entry(&empty, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .selection_empty
    );
    let after = world.rig.events(&world.space, None);
    let selected: Vec<_> = after
        .events
        .iter()
        .filter(|event| event.topic == "issue.selected")
        .collect();
    assert_eq!(selected.len(), 2);
    assert_eq!(
        selected[1].provenance,
        combined::model::Provenance::Automatic
    );
    assert!(
        serde_json::from_str::<serde_json::Value>(&selected[1].payload).unwrap()["value"].is_null()
    );
}

#[test]
fn layout_loading_is_not_selection_authority_and_the_first_ready_list_accepts_restore() {
    use combine_protocol::{SelectionJson, SelectionReason, SetSelection};
    let (base, store) = World::stalling();
    let world = World::selection_in(base);
    let project = world.rig.dir.path().join("second-project");
    std::fs::create_dir_all(project.join(".git")).unwrap();
    let space = SpaceId(project.to_str().unwrap().to_owned());
    world.rig.store.write_quiet(
        &space,
        "panels/issues/panel.json",
        br#"{"version":1,"plugin":"choices@1/issues"}"#.to_vec(),
    );
    let loading = store.stall_list(&space, "panels");
    world.rig.spawn_terminal_in(&project);
    assert!(daemon_support::wait_until(ANSWER_WAIT, || store.entered()));
    let mut client = world.rig.client();
    let (_, panels) = panel_support::watch_panels(&mut client, &space, 780);
    assert!(panels.error.is_some());
    client.send(&ClientMessage::SetSelection(SetSelection {
        request: RequestId(781),
        space: space.0.clone(),
        key: "selected_issue".to_owned(),
        value: SelectionJson::new(selection_ref("7").to_string()).unwrap(),
        reason: SelectionReason::Restore,
        expected: None,
        chosen_in: None,
    }));
    let error = world
        .next(&client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Error(error) if error.request == Some(RequestId(781)) => {
                Some(error.clone())
            }
            _ => None,
        })
        .expect("a loading space must refuse before applying the restore");
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(
        error.message,
        "the space's selection bindings are still loading; try again"
    );
    loading.release();
    world
        .next(&client, ANSWER_WAIT, |message| match message {
            DaemonMessage::Panels(panels)
                if panels.space == space.0
                    && panels.error.is_none()
                    && panels.panels.iter().any(|panel| panel.id == "issues") =>
            {
                Some(panels.clone())
            }
            _ => None,
        })
        .expect("the first accepted bindings must re-arm the watcher without a layout edit");
    assert!(matches!(
        set_selection(
            &space,
            &mut client,
            782,
            "selected_issue",
            selection_ref("7"),
            SelectionReason::Restore,
            None
        ),
        combine_protocol::SelectionSetOutcome::Applied { .. }
    ));
    assert!(world
        .rig
        .events(&space, None)
        .events
        .iter()
        .all(|event| event.topic != "issue.selected"));
}

#[test]
fn closing_transports_retire_real_dependent_work_without_emitting_a_clear() {
    use combine_protocol::SelectionReason;
    for malformed in [false, true] {
        let world = World::selection();
        let mut departing = world.rig.client();
        selection_snapshot(&world.space, &mut departing, 790);
        set_selection(
            &world.space,
            &mut departing,
            791,
            "selected_issue",
            selection_ref("8"),
            SelectionReason::Gesture,
            None,
        );
        assert!(world.engine.wait_for_runs(3));
        if malformed {
            let json = br#"{"type":"set_selection","request":792,"space":"missing","key":"selected_issue","reason":"gesture"}"#;
            let mut frame = ((json.len() + 1) as u32).to_be_bytes().to_vec();
            frame.push(1);
            frame.extend_from_slice(json);
            departing.send_bytes(&frame);
        } else {
            departing.shutdown_write();
        }
        assert!(
            daemon_support::wait_until(ANSWER_WAIT, || world.engine.cancelled(2)),
            "retirement must fence work before a closing writer is drained"
        );
        world.finish(2, &log_result(1));
        let mut replacement = world.rig.client();
        let empty = selection_snapshot(&world.space, &mut replacement, 793);
        assert!(
            entry(&empty, "detail")
                .plugin
                .as_ref()
                .unwrap()
                .selection_empty
        );
        set_selection(
            &world.space,
            &mut replacement,
            794,
            "selected_issue",
            selection_ref("8"),
            SelectionReason::Restore,
            None,
        );
        assert!(world.engine.wait_for_runs(4));
        assert_eq!(world.engine.run(3).request.selection.unwrap().last, None);
        let pending = selection_snapshot(&world.space, &mut replacement, 795);
        assert!(entry(&pending, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .announcement
            .is_none());
        world.finish(3, &log_result(2));
        let result = selection_offer(&world.space, &mut replacement, 796);
        assert!(result.fresh_publication);
        assert_eq!(
            selected_pull(&world.space, &mut replacement, 797, result.result_id)
                .unwrap()
                .result
                .as_str(),
            log_result(2)
        );
        let events = world.rig.events(&world.space, None);
        assert_eq!(
            events
                .events
                .iter()
                .filter(|event| event.topic == "issue.selected")
                .count(),
            1,
            "disconnect and restore are not selected events"
        );
    }
}

#[test]
fn a_queued_pull_cannot_gain_a_new_offer_when_clear_and_reselection_reuse_its_id() {
    use combine_protocol::{SelectionJson, SelectionReason, SelectionSetOutcome, SetSelection};
    let mut world = World::selection_in(World::flushing(Duration::from_millis(500)));
    set_selection(
        &world.space,
        &mut world.client,
        800,
        "selected_issue",
        selection_ref("7"),
        SelectionReason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, &log_result(1));
    let offered = selection_offer(&world.space, &mut world.client, 801);
    world
        .client
        .send(&ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(802),
            space: world.space.0.clone(),
            panel: "detail".to_owned(),
            result_id: offered.result_id,
        }));
    for (request, value) in [(803, json!(null)), (804, selection_ref("7"))] {
        world
            .client
            .send(&ClientMessage::SetSelection(SetSelection {
                request: RequestId(request),
                space: world.space.0.clone(),
                key: "selected_issue".to_owned(),
                value: SelectionJson::new(value.to_string()).unwrap(),
                reason: SelectionReason::Gesture,
                expected: None,
                chosen_in: None,
            }));
    }
    let mut order = Vec::new();
    loop {
        match world.client.recv() {
            DaemonMessage::Panels(panels) if panels.space == world.space.0 => {
                let result = entry(&panels, "detail")
                    .plugin
                    .as_ref()
                    .unwrap()
                    .announcement
                    .as_ref()
                    .unwrap();
                assert_eq!(result.result_id, offered.result_id);
                assert_ne!(result.target_generation, offered.target_generation);
                assert!(!result.fresh_publication);
                order.push("panels");
            }
            DaemonMessage::SelectionSet(reply) if reply.request == RequestId(803) => {
                let SelectionSetOutcome::Applied { value } = reply.outcome else {
                    panic!("clear was not accepted")
                };
                assert!(value.is_null());
                order.push("clear");
            }
            DaemonMessage::SelectionSet(reply) if reply.request == RequestId(804) => {
                assert!(matches!(reply.outcome, SelectionSetOutcome::Applied { .. }));
                order.push("gesture");
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(802)) => {
                assert_eq!(error.code, ErrorCode::ResultGone);
                order.push("gone");
                break;
            }
            DaemonMessage::PanelResult(result) if result.request == RequestId(802) => {
                panic!("a pull captured before withdrawal gained a later offer")
            }
            _ => {}
        }
    }
    assert_eq!(order, ["panels", "clear", "gesture", "gone"]);
}

#[test]
fn queued_selected_pull_is_fenced_by_a_replacement_watch_even_with_the_same_offer() {
    use combine_protocol::{SelectionReason, WatchLayout};
    for change in ["replacement", "unwatch", "away-back"] {
        let mut world = World::selection_in(World::flushing(Duration::from_millis(500)));
        let other = ShortTempDir::new();
        world.rig.spawn_terminal_in(other.path());
        world.rig.wait_listed(other.path());
        set_selection(
            &world.space,
            &mut world.client,
            820,
            "selected_issue",
            selection_ref("7"),
            SelectionReason::Gesture,
            None,
        );
        assert!(world.engine.wait_for_runs(3));
        world.finish(2, &log_result(1));
        let offered = selection_offer(&world.space, &mut world.client, 821);
        assert!(selected_pull(&world.space, &mut world.client, 822, offered.result_id).is_ok());
        let mut messages = vec![ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(823),
            space: world.space.0.clone(),
            panel: "detail".to_owned(),
            result_id: offered.result_id,
        })];
        match change {
            "unwatch" => messages.push(ClientMessage::UnwatchLayout(UnwatchLayout {})),
            "away-back" => messages.push(ClientMessage::WatchLayout(WatchLayout {
                request: RequestId(826),
                space: other.path().to_str().unwrap().to_owned(),
            })),
            _ => {}
        }
        messages.push(ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(824),
            space: world.space.0.clone(),
        }));
        let mut bytes = Vec::new();
        for message in messages {
            write_message(&mut bytes, &message).unwrap();
        }
        world.client.send_bytes(&bytes);
        let deadline = Instant::now() + ANSWER_WAIT;
        let mut reoffered = false;
        loop {
            let message = world
                .client
                .recv_within(deadline.saturating_duration_since(Instant::now()))
                .expect("the replacement watch and queued pull must settle");
            match message {
                DaemonMessage::Panels(panels) if panels.request == Some(RequestId(824)) => {
                    let result = entry(&panels, "detail")
                        .plugin
                        .as_ref()
                        .unwrap()
                        .announcement
                        .as_ref()
                        .unwrap();
                    assert_eq!(result.result_id, offered.result_id);
                    assert_eq!(result.target_generation, offered.target_generation);
                    reoffered = true;
                }
                DaemonMessage::Error(error) if error.request == Some(RequestId(823)) => {
                    assert_eq!(error.code, ErrorCode::ResultGone);
                    assert!(reoffered, "the new offer precedes the refused old pull");
                    break;
                }
                DaemonMessage::PanelResult(result) if result.request == RequestId(823) => {
                    panic!("the old queued pull borrowed the replacement watch's offer");
                }
                _ => {}
            }
        }
        assert!(selected_pull(&world.space, &mut world.client, 825, offered.result_id).is_ok());
    }
}

#[test]
fn kind_lookup_only_reaches_the_requesters_live_dependent_draw() {
    use combine_protocol::SelectionReason;
    let mut world = World::selection();
    // Change the filled kind's install, not the approved execution plugin. Changing the
    // loader's own manifest would correctly purge its old cache on approval revocation.
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                &FILL_PLUGIN.replace(
                    r#""kind":"shapes@1/dot","loader":"l.js""#,
                    r#""kind":"shapes@1/dot","reads":["choices@1/issue"],"loader":"l.js""#,
                ),
            ),
            ("l.js", plugin_support::LOADER),
        ],
    );
    install_dot_kind(&world, DOTS);
    world.panel("detail", "drawing@1/dots");
    world.entry_until("detail", |panel| panel.state == PanelState::Untrusted);
    world.approve_directly("detail");
    set_selection(
        &world.space,
        &mut world.client,
        830,
        "selected_issue",
        selection_ref("7"),
        SelectionReason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, r#"[{"x":1}]"#);
    let offer = selection_offer(&world.space, &mut world.client, 831);
    let result = selected_pull(&world.space, &mut world.client, 832, offer.result_id).unwrap();
    let hash = result.kind_hash.unwrap();
    let original = world.kind(&hash).unwrap().definition;
    let mut other = world.rig.client();
    selection_snapshot(&world.space, &mut other, 840);
    assert_eq!(
        kind_on(&world, &mut other, 841, &hash).unwrap().definition,
        original,
        "a current fill remains available without a dependent draw"
    );
    install_dot_kind(&world, &DOTS.replace("Dots", "Replacement dots"));
    world.entry_until("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.kind.as_ref())
            .is_some_and(|kind| kind.hash.as_str() != hash.as_ref())
    });
    world.approve_directly("detail");
    assert!(world.engine.wait_for_runs(4));
    assert_eq!(
        world.kind(&hash).unwrap().definition,
        original,
        "the requester can resolve its retained draw after the active fill changes"
    );
    let error = kind_on(&world, &mut other, 842, &hash).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the kind definition is not available");
    assert_eq!(
        kind_on(
            &world,
            &mut other,
            843,
            &dot_hash(&DOTS.replace("Dots", "Replacement dots"))
        )
        .unwrap()
        .definition
        .as_str(),
        DOTS.replace("Dots", "Replacement dots"),
        "another watcher still has the active-fill fallback"
    );
    set_selection(
        &world.space,
        &mut world.client,
        833,
        "selected_issue",
        json!(null),
        SelectionReason::Gesture,
        None,
    );
    let empty = selection_snapshot(&world.space, &mut world.client, 834);
    let detail = entry(&empty, "detail").plugin.as_ref().unwrap();
    assert!(detail.selection_empty && detail.announcement.is_none());
    let error = world.kind(&hash).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the kind definition is not available");
    assert_eq!(
        selected_pull(&world.space, &mut world.client, 835, offer.result_id)
            .unwrap_err()
            .code,
        ErrorCode::ResultGone,
        "cache ownership outlives the view, but does not authorize a pull or kind lookup"
    );
    install_dot_kind(&world, DOTS);
    world.entry_until("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.kind.as_ref())
            .is_some_and(|kind| kind.hash.as_str() == hash.as_ref())
    });
    set_selection(
        &world.space,
        &mut world.client,
        836,
        "selected_issue",
        selection_ref("7"),
        SelectionReason::Gesture,
        None,
    );
    let restored = selection_offer(&world.space, &mut world.client, 837);
    assert_eq!(
        restored.result_id, offer.result_id,
        "withdrawing the view did not evict its bytes"
    );
    assert_eq!(world.kind(&hash).unwrap().definition, original);
    world.rig.panels.close(&world.space, "detail").unwrap();
    world.panels_until(|panels| panels.closed.iter().any(|panel| panel.id == "detail"));
    let error = world.kind(&hash).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the kind definition is not available");
}

#[test]
fn shared_result_pulls_do_not_acquire_the_selected_offer_watch_fence() {
    let mut world = World::flushing(Duration::from_millis(500));
    install_dot_panel(&world, DOTS);
    world.watch_entry("dots", |panel| panel.state == PanelState::Untrusted);
    world.run_to_result("dots", 0, r#"[{"x":1}]"#);
    let id = announced(&world, "dots").result_id;
    let mut raw = PausedClient::watching(&world);
    let pull = |request| {
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(request),
            space: world.space.0.clone(),
            panel: "dots".to_owned(),
            result_id: id,
        })
    };
    let watch = |request| {
        ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(request),
            space: world.space.0.clone(),
        })
    };
    raw.send(&[pull(20), watch(21)]);
    loop {
        match raw.recv() {
            DaemonMessage::PanelResult(reply) if reply.request == RequestId(20) => {
                assert_eq!(reply.result_id, id);
                break;
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(20)) => {
                panic!("a shared pull was fenced by watch renewal: {error:?}");
            }
            _ => {}
        }
    }
    raw.send(&[
        ClientMessage::UnwatchLayout(UnwatchLayout {}),
        pull(22),
        watch(23),
    ]);
    loop {
        match raw.recv() {
            DaemonMessage::PanelResult(reply) if reply.request == RequestId(22) => {
                assert_eq!(reply.result_id, id);
                break;
            }
            DaemonMessage::Error(error) if error.request == Some(RequestId(22)) => {
                panic!("a shared pull must use the watch at flush: {error:?}");
            }
            _ => {}
        }
    }
}

#[test]
fn an_explicit_targets_old_kind_is_not_a_watchers_retained_draw() {
    let mut world = World::selection();
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                &FILL_PLUGIN.replace(
                    r#""kind":"shapes@1/dot","loader":"l.js""#,
                    r#""kind":"shapes@1/dot","reads":["choices@1/issue"],"loader":"l.js""#,
                ),
            ),
            ("l.js", plugin_support::LOADER),
        ],
    );
    install_dot_kind(&world, DOTS);
    world.panel("detail", "drawing@1/dots");
    world.entry_until("detail", |panel| panel.state == PanelState::Untrusted);
    world.approve_directly("detail");
    let mut mcp = mcp_support::McpWire::open(
        &world.rig,
        mcp_support::cwd_caller(&world.rig),
        mcp_era::Era::Legacy,
    );
    mcp.wait_loaded();
    let args = json!({"panel":"detail","input":{"state":{"selected_issue":selection_ref("9")}}});
    let refresh = mcp.tool("refresh_panel", args.clone());
    assert!(!refresh.is_error, "{refresh:?}");
    assert!(world.engine.wait_for_runs(3));
    world.finish(2, r#"[{"x":9}]"#);
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        let status = mcp.tool("panel_status", args.clone());
        if status.body["run"]["last_good"].is_object() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the explicit result must publish: {status:?}"
        );
    }
    let hash = dot_hash(DOTS);
    assert_eq!(world.kind(&hash).unwrap().definition.as_str(), DOTS);
    install_dot_kind(&world, &DOTS.replace("Dots", "Replacement dots"));
    world.entry_until("detail", |panel| {
        panel
            .plugin
            .as_ref()
            .and_then(|plugin| plugin.kind.as_ref())
            .is_some_and(|kind| kind.hash.as_str() != hash)
    });
    let error = world.kind(&hash).unwrap_err();
    assert_eq!(error.code, ErrorCode::InvalidRequest);
    assert_eq!(error.message, "the kind definition is not available");
    let empty = selection_snapshot(&world.space, &mut world.client, 850);
    assert!(
        entry(&empty, "detail")
            .plugin
            .as_ref()
            .unwrap()
            .selection_empty
    );
}

#[test]
fn shared_retained_kind_bytes_precede_a_newer_dependent_draw_then_the_active_fill() {
    use combine_protocol::SelectionReason;
    let mut world = World::selection();
    // Only dots follows selection; alternate remains a shared fill of the same kind.
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                &FILL_PLUGIN.replacen(
                    r#""kind":"shapes@1/dot","loader":"l.js""#,
                    r#""kind":"shapes@1/dot","reads":["choices@1/issue"],"loader":"l.js""#,
                    1,
                ),
            ),
            ("l.js", plugin_support::LOADER),
        ],
    );
    install_dot_kind(&world, DOTS);
    world.panel("shared", "drawing@1/alternate");
    world.entry_until("shared", |panel| panel.state == PanelState::Untrusted);
    world.run_to_result("shared", 2, r#"[{"x":1}]"#);
    let hash = dot_hash(DOTS);
    let dependent_bytes = DOTS.replace(r#""title":"Dots""#, r#""title" : "Dots""#);
    assert_eq!(hash, dot_hash(&dependent_bytes));
    install_dot_kind(&world, &dependent_bytes);
    world.panel("detail", "drawing@1/dots");
    world.entry_until("detail", |panel| panel.state == PanelState::Untrusted);
    world.approve_directly("detail");
    set_selection(
        &world.space,
        &mut world.client,
        860,
        "selected_issue",
        selection_ref("7"),
        SelectionReason::Gesture,
        None,
    );
    assert!(world.engine.wait_for_runs(4));
    world.finish(3, r#"[{"x":2}]"#);
    selection_offer(&world.space, &mut world.client, 861);
    assert_eq!(
        world.kind(&hash).unwrap().definition.as_str(),
        DOTS,
        "a newer dependent result cannot override the shared retained category"
    );
    world.rig.panels.close(&world.space, "shared").unwrap();
    world.panels_until(|panels| panels.closed.iter().any(|panel| panel.id == "shared"));
    let active_bytes = DOTS.replace(r#""view":{}"#, r#""view" : {}"#);
    install_dot_kind(&world, &active_bytes);
    // The unchanged hash does not cause a new load, so the draw still owns the second spelling.
    let mut other = world.rig.client();
    selection_snapshot(&world.space, &mut other, 864);
    let deadline = Instant::now() + ANSWER_WAIT;
    loop {
        if kind_on(&world, &mut other, 865, &hash)
            .unwrap()
            .definition
            .as_str()
            == active_bytes
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the replacement fill must be accepted"
        );
    }
    assert_eq!(
        world.kind(&hash).unwrap().definition.as_str(),
        dependent_bytes,
        "the requester's retained draw precedes the current fill"
    );
    set_selection(
        &world.space,
        &mut world.client,
        862,
        "selected_issue",
        json!(null),
        SelectionReason::Gesture,
        None,
    );
    selection_snapshot(&world.space, &mut world.client, 863);
    assert_eq!(world.kind(&hash).unwrap().definition.as_str(), active_bytes);
}

#[test]
fn checked_registry_publications_reserve_the_first_ring_and_restart_above_its_ceiling() {
    let mut world = World::selection();
    // The tested incarnation starts with the existing inventory, approvals and terminal
    // list. No live terminal-created event, MCP poll or subscription primes its ring.
    world.rig.restart();
    assert!(world.engine.wait_for_runs(4));
    let before = world.rig.events(&world.space, None);
    assert_eq!(before.epoch, None);
    assert!(before.events.is_empty());
    for run in 2..4 {
        let Some(RecordSchema::Registry(record_type)) = world.engine.run(run).request.record_schema
        else {
            panic!("the real admitted list must carry its registry schema");
        };
        let record = match record_type.as_str() {
            "combine/issue@1" => json!({
                "ref":selection_ref("7"),"title":"Issue","state":"Open","native_state":"open",
                "url":"https://example.test/issue","assignees":[],"labels":[],
                "updated_at":"2023-11-14T22:13:20.000Z"
            }),
            "combine/pull_request@1" => json!({
                "ref":selection_ref("8"),"title":"PR","state":"Open","author":"user",
                "url":"https://example.test/pr","head":"topic","base":"main",
                "updated_at":"2023-11-14T22:13:20.000Z"
            }),
            other => panic!("unexpected scheduled type {other}"),
        };
        world.finish(
            run,
            &json!({"type":record_type,"records":[record],"as_of":"2023-11-14T22:13:20.500Z"})
                .to_string(),
        );
    }
    let events = world
        .rig
        .wait_events(&world.space, |events| events.len() == 2);
    assert_eq!(
        events.iter().map(|event| event.seq).collect::<Vec<_>>(),
        [1, 2]
    );
    let mut topics: Vec<_> = events.iter().map(|event| event.topic.as_str()).collect();
    topics.sort_unstable();
    assert_eq!(topics, ["issue.refreshed", "pull_request.refreshed"]);
    for event in &events {
        assert_eq!(event.source, combined::model::EventSource::Daemon);
        assert_eq!(event.provenance, combined::model::Provenance::Automatic);
        assert!(event.cause.is_none());
        let payload: serde_json::Value = serde_json::from_str(&event.payload).unwrap();
        assert_eq!(payload["count"], 1);
        assert_eq!(payload["truncated"], false);
        assert_eq!(
            payload["refs"],
            json!([selection_ref(if event.topic == "issue.refreshed" {
                "7"
            } else {
                "8"
            })])
        );
    }
    let read = world.rig.events(&world.space, None);
    let epoch = read.epoch.unwrap();
    let ids_path = world.rig.dir.path().join("p/data/ids.json");
    let ids: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ids_path).unwrap()).unwrap();
    let ceiling = ids["ids_reserved_through"].as_u64().unwrap();
    assert!(
        epoch <= ceiling,
        "the epoch was covered by an actual durable reservation"
    );
    assert_eq!(
        read.epoch,
        world.rig.events(&world.space, None).epoch,
        "both publications share one ring"
    );

    world.rig.restart();
    assert!(world.engine.wait_for_runs(6));
    assert_eq!(world.rig.events(&world.space, None).epoch, None);
    world.finish(4, "[]");
    let events = world
        .rig
        .wait_events(&world.space, |events| events.len() == 1);
    assert_eq!(events[0].seq, 1);
    let restarted = world.rig.events(&world.space, None).epoch.unwrap();
    assert!(restarted > ceiling);
    let ids: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&ids_path).unwrap()).unwrap();
    assert!(restarted <= ids["ids_reserved_through"].as_u64().unwrap());
    world.finish(5, "[]");
    world
        .rig
        .wait_events(&world.space, |events| events.len() == 2);
    assert_eq!(world.rig.events(&world.space, None).epoch, Some(restarted));
}

fn announced(world: &World, id: &str) -> combine_protocol::ResultAnnouncement {
    world
        .entry_until(id, |panel| {
            panel
                .plugin
                .as_ref()
                .is_some_and(|plugin| plugin.announcement.is_some())
        })
        .plugin
        .unwrap()
        .announcement
        .unwrap()
}

fn is_hex(hash: &str) -> bool {
    hash.len() == 64
        && hash
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
}

fn expect_error(result: Result<impl std::fmt::Debug, ErrorMessage>, code: ErrorCode) -> String {
    match result {
        Err(error) => {
            assert_eq!(error.code, code, "{error:?}");
            error.message
        }
        Ok(answer) => panic!("expected {code:?}, got {answer:?}"),
    }
}

#[test]
fn a_finished_run_is_announced_in_the_panels_push() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    let untrusted = world.watch_entry("p", |panel| panel.state == PanelState::Untrusted);
    assert_eq!(untrusted.renderer, Renderer::Records);
    assert_eq!(untrusted.lifetime, PanelLifetime::Persistent);
    let plugin = untrusted.plugin.unwrap();
    assert_eq!(plugin.reference, "jira@1/log");
    assert!(plugin.announcement.is_none());

    world.approve_directly("p");
    assert!(world.engine.wait_for_runs(1));
    let text = log_result(3);
    world.finish(0, &text);

    let done = world.entry_until("p", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_some())
    });
    assert_eq!(done.state, PanelState::Validated);
    assert_eq!(done.error, None);
    let plugin = done.plugin.unwrap();
    assert_eq!(plugin.refresh.unwrap().policy, RefreshKind::Manual);
    assert!(is_hex(&plugin.manifest_hash.unwrap()));
    let announcement = plugin.announcement.unwrap();
    assert_eq!(announcement.result_id, 1);
    assert!(announcement.generation >= 1);
    assert!(is_hex(&announcement.descriptor_hash));
    assert_eq!(announcement.record_type, "combine/log@1");
    assert_eq!(announcement.bytes, text.len() as u64);
    assert_eq!(
        (
            announcement.records,
            announcement.errors,
            announcement.records_capped
        ),
        (3, 0, false)
    );
    assert_eq!(announcement.as_of_ms, as_of_ms());
    assert_eq!(announcement.finished_ms, finished_ms());
    assert_eq!(announcement.mark, ResultMark::Current);
}

#[test]
fn a_scheduled_run_carries_its_record_types_schema() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch_entry("p", |panel| panel.state == PanelState::Untrusted);
    world.approve_directly("p");
    assert!(world.engine.wait_for_runs(1));
    assert_eq!(
        world.engine.run(0).request.record_schema,
        Some(RecordSchema::Registry("combine/log@1".into()))
    );
}

#[test]
fn a_run_pushes_panels_without_a_timer() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch_entry("p", |panel| panel.state == PanelState::Untrusted);
    world.approve_directly("p");
    let running = world.entry_until("p", |panel| panel.state == PanelState::Validating);
    assert!(running.plugin.unwrap().announcement.is_none());
    assert!(world.engine.wait_for_runs(1));

    // The run is queued, then running: neither is shown, so nothing is pushed.
    assert_eq!(world.quiet_panels(), None);
    world.finish(0, &log_result(1));
    announced(&world, "p");
    assert_eq!(world.quiet_panels(), None);
}

#[test]
fn revocation_clears_the_announcement_at_once() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    announced(&world, "p");

    world
        .trust
        .break_plugin(&world.plugin_hash.clone(), "files changed");
    let revoked = world.entry_until("p", |panel| {
        panel
            .plugin
            .as_ref()
            .is_some_and(|plugin| plugin.announcement.is_none())
    });
    assert_eq!(revoked.state, PanelState::Failed);
    assert_eq!(revoked.error.unwrap().code, "plugin_unavailable");
}

#[test]
fn a_manifest_change_clears_the_announcement() {
    let mut world = World::start();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("p", "jira@1/proj");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    announced(&world, "p");

    world.write(SETTINGS, &settings_text("OTHER"));
    let changed = world.entry_until("p", |panel| panel.state == PanelState::Untrusted);
    assert!(changed.plugin.unwrap().announcement.is_none());
}

#[test]
fn an_evicted_result_clears_its_announcement() {
    let one = log_result(2).len() + shared_base_input_bound(false);
    let mut world = World::holding(one);
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(2));
    announced(&world, "p");
    // q shares p's manifest, so p's approval would make both runnable at once and their runs
    // reach the engine in either order. Writing q only now makes its run the engine's second.
    world.panel("q", "jira@1/log");
    world.run_to_result("q", 1, &log_result(2));

    // A push from before q was written has no entry for it, so look q up without `entry`.
    let panels = world.panels_until(|panels| {
        panels.panels.iter().any(|panel| {
            panel.id == "q"
                && panel
                    .plugin
                    .as_ref()
                    .is_some_and(|plugin| plugin.announcement.is_some())
        })
    });
    let evicted = entry(&panels, "p");
    assert_eq!(evicted.state, PanelState::Validated);
    assert!(evicted.plugin.as_ref().unwrap().announcement.is_none());
}

/// Room for the sealed input of a fixture's independent first page with no params.
fn shared_base_input_bound(has_kind: bool) -> usize {
    json!({
        "kind": has_kind.then(|| "0".repeat(64)),
        "last": null,
        "manifest": "0".repeat(64),
        "page": null,
        "params": {},
        "revision": u64::MAX,
        "state": null,
    })
    .to_string()
    .len()
}

#[test]
fn the_result_is_pulled_in_one_frame_byte_for_byte() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    // Spaces, escapes and a solidus the loader wrote that a re-encoding would change.
    let first = r#"{"at":"2023-11-14T22:13:20.000Z","text":"caf\u00e9 \"q\" \/ end"}"#;
    let line = format!(
        r#"{{"at":"2023-11-14T22:13:20.000Z","text":"{}"}}"#,
        "z".repeat(3_000)
    );
    let rest = vec![line; 100].join(" , ");
    let text = format!(
        r#"{{"type":"combine/log@1", "records":[ {first} , {rest} ],"as_of":"2023-11-14T22:13:20.500Z"}}"#
    );
    assert!(text.len() > 300_000);
    world.run_to_result("p", 0, &text);
    let announcement = announced(&world, "p");

    let result = world.result("p", announcement.result_id).unwrap();
    assert_eq!(result.result.as_str(), text);
    assert_eq!(result.result_id, announcement.result_id);
    assert_eq!(result.descriptor_hash, announcement.descriptor_hash);
    assert_eq!(result.descriptor.record_type, "combine/log@1");
    assert_eq!(result.descriptor.columns, None);
    assert_eq!(result.descriptor.x_axis, None);
    let frame = DaemonMessage::PanelResult(result).encode().unwrap();
    assert!(
        frame
            .windows(text.len())
            .any(|window| window == text.as_bytes()),
        "the frame doesn't carry the result's text as it was"
    );
}

#[test]
fn a_superseded_result_is_result_gone() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    let first = announced(&world, "p");
    world.refresh("p");
    assert!(world.engine.wait_for_runs(2));
    world.finish(1, &log_result(2));
    let second = world
        .entry_until("p", |panel| {
            panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|announcement| announcement.result_id > first.result_id)
        })
        .plugin
        .unwrap()
        .announcement
        .unwrap();
    assert_eq!(second.result_id, first.result_id + 1);

    let message = expect_error(world.result("p", first.result_id), ErrorCode::ResultGone);
    assert_eq!(
        message,
        format!(
            "the result {} is no longer the panel's current result",
            first.result_id
        )
    );
    assert!(world.result("p", second.result_id).is_ok());
    expect_error(world.result("p", 999), ErrorCode::ResultGone);
}

#[test]
fn a_fifth_result_request_in_flight_is_refused() {
    let mut world = World::flushing(Duration::from_millis(300));
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    let id = announced(&world, "p").result_id;

    // The push that carried the announcement was the last flush: these five arrive inside the
    // next flush's wait, so four are unanswered when the fifth comes.
    let asked: Vec<RequestId> = (0..5).map(|_| world.send_result_request("p", id)).collect();
    let mut results = Vec::new();
    let mut refused = Vec::new();
    let deadline = Instant::now() + ANSWER_WAIT;
    while results.len() + refused.len() < 5 && Instant::now() < deadline {
        match world.client.recv_within(Duration::from_millis(100)) {
            Some(DaemonMessage::PanelResult(result)) => results.push(result.request),
            Some(DaemonMessage::Error(error)) => refused.push(error),
            _ => {}
        }
    }
    assert_eq!(refused.len(), 1, "{refused:?}");
    assert_eq!(refused[0].code, ErrorCode::InvalidRequest);
    assert_eq!(refused[0].request, Some(asked[4]));
    assert_eq!(
        refused[0].message,
        "too many result requests in flight; the limit is 4"
    );
    assert_eq!(results, asked[..4]);
}

/// A log result of about 840 KB, far more than a socket buffers.
fn big_log_result() -> String {
    let line = format!(
        r#"{{"at":"2023-11-14T22:13:20.000Z","text":"{}"}}"#,
        "w".repeat(3_000)
    );
    let text = format!(
        r#"{{"type":"combine/log@1","records":[{}],"as_of":"2023-11-14T22:13:20.500Z"}}"#,
        vec![line; 280].join(",")
    );
    assert!(text.len() > 800_000 && text.len() <= RESULT_MAX_BYTES);
    text
}

/// A client that reads only when asked: until then the daemon's writes to it pile up, and a
/// frame larger than the socket buffers stays partly written.
struct PausedClient {
    stream: UnixStream,
    space: String,
    /// The byte read to see that the daemon had started writing.
    ahead: Vec<u8>,
}

impl PausedClient {
    /// Connected, watching the world's space, with the watch's answer read.
    fn watching(world: &World) -> PausedClient {
        let stream = daemon_support::connect_and_never_read(&world.rig.socket);
        stream.set_read_timeout(Some(ANSWER_WAIT)).unwrap();
        let mut client = PausedClient {
            stream,
            space: world.space.0.clone(),
            ahead: Vec::new(),
        };
        client.send(&[ClientMessage::WatchLayout(WatchLayout {
            request: RequestId(1),
            space: client.space.clone(),
        })]);
        loop {
            if let DaemonMessage::Panels(panels) = client.recv() {
                if panels.request == Some(RequestId(1)) {
                    break;
                }
            }
        }
        client
    }

    /// Attached to `term`, with everything up to `started` and the screen that follows it read.
    fn attach(&mut self, term: &TermId) -> AttachmentId {
        self.send(&[ClientMessage::Attach(Attach {
            request: RequestId(2),
            terminal: term.clone(),
            options: AttachRequestOptions {
                cols: 80,
                rows: 24,
                display: Display {
                    foreground: "#d4d4d4".to_string(),
                    background: "#1e1e1e".to_string(),
                    cursor_color: "#ffffff".to_string(),
                    cell_width: 8,
                    cell_height: 16,
                },
                observe: false,
                history: 0,
            },
            instance: None,
        })]);
        let attachment = loop {
            if let DaemonMessage::Attached(attached) = self.recv() {
                break attached.attachment;
            }
        };
        while !matches!(self.recv(), DaemonMessage::Started(_)) {}
        while !matches!(self.recv(), DaemonMessage::Data(_)) {}
        attachment
    }

    /// Sends `messages` and waits, still not reading, until the daemon has taken every one of
    /// them: the key typed after them has reached `world`'s terminal.
    fn send_and_see_taken(
        &mut self,
        world: &World,
        attachment: AttachmentId,
        messages: &[ClientMessage],
    ) {
        let typed = world.rig.control.typed_input(&world.term).len();
        self.send(messages);
        self.send(&[ClientMessage::Input(Input {
            attachment,
            bytes: b"k".to_vec(),
        })]);
        assert!(wait_until(ANSWER_WAIT, || world
            .rig
            .control
            .typed_input(&world.term)
            .len()
            > typed));
    }

    fn pull(&self, request: u64, result_id: u64) -> ClientMessage {
        ClientMessage::GetPanelResult(GetPanelResult {
            request: RequestId(request),
            space: self.space.clone(),
            panel: "p".to_owned(),
            result_id,
        })
    }

    /// Sends `messages` in one write.
    fn send(&mut self, messages: &[ClientMessage]) {
        let mut bytes = Vec::new();
        for message in messages {
            write_message(&mut bytes, message).unwrap();
        }
        self.stream.write_all(&bytes).unwrap();
        self.stream.flush().unwrap();
    }

    /// Waits, still not reading what follows, until the daemon has written something.
    fn wait_for_bytes(&mut self) {
        assert!(self.ahead.is_empty());
        self.stream.set_nonblocking(true).unwrap();
        let deadline = Instant::now() + ANSWER_WAIT;
        let mut byte = [0u8; 1];
        loop {
            match self.stream.read(&mut byte) {
                Ok(1) => break,
                Ok(_) => panic!("the daemon closed the connection"),
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    assert!(Instant::now() < deadline, "the daemon never wrote");
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("{error}"),
            }
        }
        self.stream.set_nonblocking(false).unwrap();
        self.ahead.push(byte[0]);
    }

    fn recv(&mut self) -> DaemonMessage {
        let ahead = std::mem::take(&mut self.ahead);
        let mut reader = ahead.as_slice().chain(&self.stream);
        read_message::<DaemonMessage, _>(&mut reader)
            .unwrap()
            .expect("a message")
    }
}

/// An answer the writer is still writing is unanswered: with one result partly written to a
/// client that has stopped reading, only three more pulls are taken, so at most four results
/// are outstanding end to end.
#[test]
fn a_result_still_being_written_counts_toward_the_limit() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &big_log_result());
    let id = announced(&world, "p").result_id;
    let mut paused = PausedClient::watching(&world);
    let attachment = paused.attach(&world.term);

    paused.send(&[paused.pull(10, id)]);
    paused.wait_for_bytes();
    // All read while the first is still being written: none may find a place it has freed.
    let more: Vec<ClientMessage> = (11..16).map(|request| paused.pull(request, id)).collect();
    paused.send_and_see_taken(&world, attachment, &more);

    let mut results = Vec::new();
    let mut refused = Vec::new();
    while results.len() + refused.len() < 6 {
        match paused.recv() {
            DaemonMessage::PanelResult(result) => results.push(result.request.0),
            DaemonMessage::Error(error) => refused.push(error),
            _ => {}
        }
    }
    assert_eq!(results, [10, 11, 12, 13]);
    let refused: Vec<(Option<RequestId>, ErrorCode, &str)> = refused
        .iter()
        .map(|error| (error.request, error.code, error.message.as_str()))
        .collect();
    let message = "too many result requests in flight; the limit is 4";
    assert_eq!(
        refused,
        [
            (Some(RequestId(14)), ErrorCode::InvalidRequest, message),
            (Some(RequestId(15)), ErrorCode::InvalidRequest, message),
        ]
    );
}

/// The writer may still be writing a batch it has taken: a second result isn't handed to it
/// behind the first, so terminal output that arises meanwhile waits behind one result frame,
/// not two.
#[test]
fn output_waits_behind_one_result_while_the_writer_is_busy() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &big_log_result());
    let id = announced(&world, "p").result_id;
    let term = world.term.clone();
    let mut paused = PausedClient::watching(&world);
    let attachment = paused.attach(&term);
    let stats = world.rig.server.stats();

    paused.send(&[paused.pull(10, id)]);
    paused.wait_for_bytes();
    // A second pull while the first frame is going out, then a flush for it.
    let flushed = stats.flushes();
    let second = paused.pull(11, id);
    paused.send_and_see_taken(&world, attachment, &[second]);
    assert!(wait_until(ANSWER_WAIT, || stats.flushes() > flushed));
    world.rig.control.emit(&term, b"output behind one frame");
    assert!(wait_until(ANSWER_WAIT, || world
        .rig
        .control
        .pending_output(&term)
        == 0));
    // The key after it shows the daemon is done with that output, before the client reads on.
    let third = paused.pull(12, id);
    paused.send_and_see_taken(&world, attachment, &[third]);

    let mut seen = Vec::new();
    let mut output = Vec::new();
    while !seen.contains(&"result 12") {
        match paused.recv() {
            DaemonMessage::PanelResult(result) => seen.push(match result.request.0 {
                10 => "result 10",
                11 => "result 11",
                12 => "result 12",
                other => panic!("an answer to {other}"),
            }),
            DaemonMessage::Data(data) => {
                output.extend_from_slice(&data.bytes);
                // The fake echoes the keys typed, which aren't the output looked for.
                let emitted = b"output behind one frame";
                if !seen.contains(&"data") && output.windows(emitted.len()).any(|at| at == emitted)
                {
                    seen.push("data");
                }
            }
            _ => {}
        }
    }
    assert_eq!(
        seen,
        ["result 10", "data", "result 11", "result 12"],
        "{:?}",
        String::from_utf8_lossy(&output)
    );
}

#[test]
fn a_result_is_written_after_the_output_queued_with_it() {
    let mut world = World::flushing(Duration::from_millis(500));
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    let id = announced(&world, "p").result_id;
    let term = world.term.clone();
    attach(&mut world.client, &term);
    // A flush of its own, so what follows waits for the next one.
    world.wait_manifest("p");

    world
        .rig
        .control
        .emit(&term, b"output queued with the result");
    world.send_result_request("p", id);
    world.send_result_request("p", id);

    let mut seen = Vec::new();
    let deadline = Instant::now() + ANSWER_WAIT;
    while seen.iter().filter(|(kind, _)| *kind == "result").count() < 2 && Instant::now() < deadline
    {
        if let Some((at, message)) = world.client.recv_timed(Duration::from_millis(100)) {
            match message {
                DaemonMessage::Data(_) => seen.push(("data", at)),
                DaemonMessage::PanelResult(_) => seen.push(("result", at)),
                _ => {}
            }
        }
    }
    let kinds: Vec<&str> = seen.iter().map(|(kind, _)| *kind).collect();
    assert_eq!(kinds, ["data", "result", "result"], "{kinds:?}");
    // At most one per flush: the second waits for the next one.
    let gap = seen[2].1.duration_since(seen[1].1);
    assert!(gap >= Duration::from_millis(300), "gap {gap:?}");
}

#[test]
fn only_a_watching_connection_gets_a_result() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    let id = announced(&world, "p").result_id;

    let mut stranger = world.rig.client();
    stranger.send(&combine_protocol::ClientMessage::GetPanelResult(
        combine_protocol::GetPanelResult {
            request: RequestId(1),
            space: world.space.0.clone(),
            panel: "p".to_owned(),
            result_id: id,
        },
    ));
    match stranger.recv() {
        DaemonMessage::Error(error) => {
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            assert_eq!(error.message, "the connection isn't watching that space");
            assert_eq!(error.request, Some(RequestId(1)));
        }
        other => panic!("expected an error, got {other:?}"),
    }

    stranger.send(&combine_protocol::ClientMessage::GetPanelResult(
        combine_protocol::GetPanelResult {
            request: RequestId(2),
            space: "/nowhere".to_owned(),
            panel: "p".to_owned(),
            result_id: id,
        },
    ));
    match stranger.recv() {
        DaemonMessage::Error(error) => assert_eq!(error.code, ErrorCode::UnknownSpace),
        other => panic!("expected an error, got {other:?}"),
    }
    assert!(world.result("p", id).is_ok());
}

#[test]
fn the_largest_result_reply_fits_one_frame() {
    // The worst case of Sizes: a result at the cap, 32 columns of 612 bytes, a space of control
    // characters and a panel ID of escaped characters.
    let columns: Vec<(String, String)> = (0..32)
        .map(|n| (format!("c{n:02}{}", "a".repeat(61)), "\u{1}".repeat(85)))
        .collect();
    let specs: Vec<ColumnSpec<'_>> = columns
        .iter()
        .map(|(id, label)| ColumnSpec {
            id,
            label,
            column_type: "text",
        })
        .collect();
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/row@1",
        paging: None,
        columns: Some(specs),
        x_axis: None,
        plugin: None,
    })
    .unwrap();
    let text = format!(r#"{{"x":"{}"}}"#, "a".repeat(RESULT_MAX_BYTES - 8));
    assert_eq!(text.len(), RESULT_MAX_BYTES);
    let good = LastGood {
        result_id: u64::MAX,
        generation: u64::MAX,
        manifest_hash: "0".repeat(64),
        effective_input: None,
        subject: None,
        finished_unix_ms: u64::MAX,
        finished_at: Millis(0),
        changes: None,
        as_of_unix_ms: u64::MAX,
        records: Some(0),
        errors: Some(0),
        bytes: text.len(),
        row_refs: None,
        row_titles: None,
        text: Arc::from(text.as_str()),
        descriptor_hash: descriptor_hash(&descriptor),
        descriptor: Arc::new(RunDescriptor::Registry(descriptor)),
        kind: Some(ResultKind {
            hash: "0".repeat(64),
            definition: combine_protocol::KindDefinition::new("{}".to_owned()).unwrap(),
            provider: None,
        }),
        event: None,
        recent_through: None,
    };
    let space = SpaceId("\u{1}".repeat(4_096));
    let panel = "\"".repeat(255);
    let message = panel_result(RequestId(u64::MAX), &space, &panel, &good, None).unwrap();
    let frame = DaemonMessage::PanelResult(message).encode().unwrap();
    assert!(frame.len() > 1_000_000, "{}", frame.len());
}

#[test]
fn a_failed_run_marks_the_kept_result_failed() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.run_to_result("p", 0, &log_result(1));
    let first = announced(&world, "p");
    assert_eq!(first.mark, ResultMark::Current);

    world.refresh("p");
    assert!(world.engine.wait_for_runs(2));
    world.engine.finish(
        1,
        Ok(combined::ports::LoaderRun {
            output: combined::ports::LoaderOutput::Failed(combined::ports::LoaderFailure {
                code: combined::ports::RunErrorCode::LoaderError,
                summary: "the loader threw".to_owned(),
                loader_message: Some("secret".to_owned()),
            }),
            trace: combined::ports::Trace::new(),
            finished_ms: finished_ms(),
            stream: None,
        }),
    );
    let failed = world.entry_until("p", |panel| panel.state == PanelState::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.code, "loader_error");
    assert!(!error.message.contains("secret"));
    assert_eq!(
        (error.line, error.column, error.snippet),
        (None, None, None)
    );
    let kept = failed.plugin.unwrap().announcement.unwrap();
    assert_eq!(kept.result_id, first.result_id);
    assert_eq!(kept.mark, ResultMark::Failed);
    assert!(world.result("p", first.result_id).is_ok());
}

/// A run with no records and errors is shown by the first error's code and message, with the
/// count, in the `panels` entry and in MCP `panel_status` alike; a refused call reported as an
/// error shows the daemon's not-approved text, never the loader's label (#206).
#[test]
fn an_empty_run_with_errors_shows_the_first_error() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    let said = "gh isn't signed in to GitHub on this host: run gh auth login (the command exited with status 4)";
    let text = json!({
        "type": "combine/log@1",
        "records": [],
        "errors": [
            {"source": "github-issues", "code": "auth_required", "message": format!("{said}\n")},
            {"source": "github-prs", "code": "source_failed", "message": "second"},
        ],
    })
    .to_string();
    world.run_to_result("p", 0, &text);
    let failed = world.entry_until("p", |panel| panel.state == PanelState::Failed);
    let error = failed.error.unwrap();
    assert_eq!(error.code, "empty_with_errors");
    assert_eq!(
        error.message,
        format!("the loader returned no records and 2 errors; the first is auth_required: {said}")
    );
    let status = world.mcp.tool("panel_status", json!({"panel": "p"}));
    assert!(!status.is_error, "{:?}", status.body);
    assert_eq!(status.body["run"]["last"]["code"], "empty_with_errors");
    assert_eq!(
        status.body["run"]["last"]["message"],
        error.message.as_str()
    );

    let label = "secret-label";
    let refused = json!({
        "type": "combine/log@1",
        "records": [],
        "errors": [{"source": label, "code": "source_failed", "message": format!("{label} isn't approved")}],
    })
    .to_string();
    let mut trace = combined::ports::Trace::new();
    trace.record(combined::ports::TraceEntry::denied(
        combined::ports::TraceKind::Cli,
    ));
    world.refresh("p");
    assert!(world.engine.wait_for_runs(2));
    world.engine.finish(
        1,
        Ok(combined::ports::LoaderRun {
            output: combined::ports::LoaderOutput::Returned(refused),
            trace,
            finished_ms: finished_ms(),
            stream: None,
        }),
    );
    let failed = world.entry_until("p", |panel| {
        panel
            .error
            .as_ref()
            .is_some_and(|error| error.message.contains("1 error"))
    });
    let message = failed.error.unwrap().message;
    assert_eq!(
        message,
        format!(
            "the loader returned no records and 1 error; the first is source_failed: {}",
            combined::ports::NOT_APPROVED
        )
    );
    assert!(!message.contains(label), "{message}");
}

/// A caught refusal recorded after the trace filled still keeps the loader's label out of the
/// `panels` entry, `panel_status` and `list_panels` (#206).
#[test]
fn a_caught_refusal_past_the_trace_caps_shows_no_label_anywhere() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    world.approve_directly("p");
    assert!(world.engine.wait_for_runs(1));
    let label = "private-fixture-label";
    let mut trace = combined::ports::Trace::new();
    for _ in 0..combined::ports::TRACE_MAX_ENTRIES {
        trace.record(combined::ports::TraceEntry::cli(
            "a",
            combined::ports::TraceOutcome::Cached,
        ));
    }
    trace.record(combined::ports::TraceEntry::denied(
        combined::ports::TraceKind::Cli,
    ));
    assert_eq!(trace.dropped(), 1);
    let text = json!({
        "type": "combine/log@1",
        "records": [],
        "errors": [{"source": label, "code": "source_failed", "message": format!("{label} isn't approved")}],
    })
    .to_string();
    world.engine.finish(
        0,
        Ok(combined::ports::LoaderRun {
            output: combined::ports::LoaderOutput::Returned(text),
            trace,
            finished_ms: finished_ms(),
            stream: None,
        }),
    );
    let failed = world.entry_until("p", |panel| panel.state == PanelState::Failed);
    assert_eq!(
        failed.error.as_ref().unwrap().message,
        format!(
            "the loader returned no records and 1 error; the first is source_failed: {}",
            combined::ports::NOT_APPROVED
        )
    );
    assert!(!format!("{failed:?}").contains(label), "{failed:?}");
    let status = world.mcp.tool("panel_status", json!({"panel": "p"}));
    assert!(!status.is_error, "{:?}", status.body);
    assert!(!status.body.to_string().contains(label), "{}", status.body);
    let listed = world.mcp.tool("list_panels", json!({}));
    assert!(!listed.is_error, "{:?}", listed.body);
    assert!(listed
        .body
        .to_string()
        .contains(combined::ports::NOT_APPROVED));
    assert!(!listed.body.to_string().contains(label), "{}", listed.body);
}

#[test]
fn records_capped_at_the_table_cap() {
    let mut world = World::start();
    world.panel("r", "jira@1/rows");
    world.watch();
    world.run_to_result("r", 0, &row_result(1_000));
    let full = announced(&world, "r");
    assert_eq!(full.records, 1_000);
    assert!(full.records_capped);

    world.refresh("r");
    assert!(world.engine.wait_for_runs(2));
    world.finish(1, &row_result(999));
    let short = world
        .entry_until("r", |panel| {
            panel
                .plugin
                .as_ref()
                .and_then(|plugin| plugin.announcement.as_ref())
                .is_some_and(|announcement| announcement.result_id > full.result_id)
        })
        .plugin
        .unwrap()
        .announcement
        .unwrap();
    assert_eq!(short.records, 999);
    assert!(!short.records_capped);
}

#[test]
fn a_diff_at_its_kind_result_cap_is_not_a_capped_table() {
    let mut world = World::start();
    install_dot_panel(
        &world,
        r#"{"version":1,"title":"File diffs","record":"combine/diff@1","paging":{"mode":"append","key":"/path"},"view":{}}"#,
    );
    world.watch();
    let records = (0..1_000)
        .map(|n| {
            json!({
                "path": format!("src/file-{n}"), "status": "Modified", "binary": false,
                "additions": 0, "deletions": 0, "patch": "", "truncated": false
            })
        })
        .collect::<Vec<_>>();
    let result = json!({
        "type": "combine/diff@1", "records": records,
        "page": {"next_cursor": "next", "truncated": false},
    });
    world.run_to_result("dots", 0, &result.to_string());
    let notice = announced(&world, "dots");
    assert_eq!(notice.record_type, "combine/diff@1");
    assert_eq!(notice.records, 1_000);
    assert!(!notice.records_capped);
}

#[test]
fn an_unapproved_panel_is_untrusted_with_its_hash() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    let untrusted = world.watch_entry("p", |panel| panel.state == PanelState::Untrusted);
    assert_eq!(untrusted.error.unwrap().code, "untrusted");
    let plugin = untrusted.plugin.unwrap();
    let hash = plugin.manifest_hash.unwrap();
    assert!(is_hex(&hash));
    assert_eq!(world.wait_manifest("p").manifest_hash, hash);
    assert!(plugin.announcement.is_none());
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn a_missing_plugin_is_failed_with_plugin_missing() {
    let mut world = World::start();
    world.panel("ghost", "nope@1/log");
    let failed = world.watch_entry("ghost", |panel| panel.state == PanelState::Failed);
    assert_eq!(failed.error.unwrap().code, "plugin_missing");
    assert_eq!(failed.renderer, Renderer::Records);
    let plugin = failed.plugin.unwrap();
    assert_eq!(plugin.reference, "nope@1/log");
    assert_eq!(plugin.refresh, None);
    assert_eq!(plugin.manifest_hash, None);
    assert_eq!(plugin.announcement, None);
}

#[test]
fn a_scratch_records_panel_is_never_placed() {
    let mut world = World::start();
    let registry = RecordTypeRegistry::shipped().unwrap();
    let descriptor = Descriptor::check(&DescriptorSpec {
        record_type: "combine/log@1",
        paging: None,
        columns: None,
        x_axis: None,
        plugin: None,
    })
    .unwrap();
    let file = records_file(registry, &descriptor, &log_result(2)).unwrap();
    world
        .rig
        .create(PanelCreate {
            id: Some("rec".to_owned()),
            lifetime: Lifetime::Scratch,
            body: PanelBody::Static(Renderer::Records),
            title: None,
            idempotency_key: None,
            created_by: None,
            placement: None,
            content: file,
        })
        .unwrap();
    world.rig.wait_state("rec", PanelState::Validated);
    let doc = world.rig.create(named("doc", markdown("# one"))).unwrap();
    world.rig.wait_state(&doc.id, PanelState::Validated);

    assert_eq!(world.placed(1), ["doc"]);
    std::thread::sleep(QUIET);
    let panels = world.watch();
    let listed = entry(&panels, "rec");
    assert_eq!(listed.renderer, Renderer::Records);
    assert_eq!(listed.lifetime, PanelLifetime::Scratch);
    assert_eq!(listed.state, PanelState::Validated);
    assert!(listed.plugin.is_none());
    let (layout, _) = panel_support::watch_panels(&mut world.client, &world.space, 3);
    assert_eq!(layout_names(&layout), ["doc"]);
}

#[test]
fn get_execution_manifest_shows_what_the_cli_shows() {
    let mut world = World::start();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("a", "jira@1/proj");
    world.panel("b", "jira@1/proj");
    world.panel("c", "jira@1/log");
    world.watch();

    // `also` lists only the panels that already have a manifest, so wait for `b` first.
    world.wait_manifest("b");
    let manifest = world.wait_manifest("a");
    let status = world.mcp.tool("panel_status", json!({"panel": "a"}));
    assert!(!status.is_error, "{:?}", status.body);
    let trust = &status.body["trust"];
    assert_eq!(manifest.manifest, trust["manifest"].as_str().unwrap());
    assert_eq!(
        manifest.manifest_hash,
        trust["manifest_hash"].as_str().unwrap()
    );
    assert_eq!(
        manifest.manifest_hash,
        combined::model::ContentHash(Sha256::digest(manifest.manifest.as_bytes()).into()).to_hex()
    );
    assert!(!manifest.approved);
    assert_eq!(manifest.also, ["b"]);
    assert_eq!(
        json!(manifest.unapproved_settings),
        trust["unapproved_settings"]
    );
    assert_eq!(manifest.unapproved_settings, ["jira.project"]);
    assert_eq!(manifest.params.len(), 1);
    let param = &manifest.params[0];
    assert_eq!(
        (param.name.as_str(), param.from),
        ("project", ParamSource::Setting)
    );
    assert_eq!(param.value, json!("PROJ"));
    assert_eq!(param.setting.as_deref(), Some("jira.project"));
    let shown = &status.body["params"][0];
    assert_eq!(shown["name"], "project");
    assert_eq!(shown["value"], param.value);
    assert_eq!(shown["from"], "setting");
    assert_eq!(shown["setting"], "jira.project");

    let other = world.wait_manifest("c");
    assert_ne!(other.manifest_hash, manifest.manifest_hash);
    assert!(other.also.is_empty());
}

#[test]
fn approve_records_a_user_approval_and_the_panel_runs() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    let hash = world.wait_manifest("p").manifest_hash;
    assert_eq!(world.engine.runs(), 0);

    assert_eq!(world.approve_with("p", &hash).unwrap(), hash);
    let recorded = world.trust.recorded();
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].origin, Origin::User);
    assert_eq!(recorded[0].hash, hash);
    assert_eq!(recorded[0].panel, "p");
    assert_eq!(recorded[0].space, world.space.0);
    assert!(world.engine.wait_for_runs(1));
    world.finish(0, &log_result(1));
    announced(&world, "p");
}

#[test]
fn approve_also_approves_the_settings_values_read() {
    let mut world = World::start();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("a", "jira@1/proj");
    world.watch();
    let manifest = world.wait_manifest("a");
    assert_eq!(manifest.unapproved_settings, ["jira.project"]);

    world.approve_with("a", &manifest.manifest_hash).unwrap();
    let recorded = world.trust.recorded();
    assert_eq!(
        recorded[0].settings,
        BTreeMap::from([("jira.project".to_owned(), json!("PROJ"))])
    );
    let after = world.wait_manifest("a");
    assert!(after.approved);
    assert!(after.unapproved_settings.is_empty());
}

fn send_manifest(world: &mut World, panel: &str) -> RequestId {
    let request = world.request();
    world
        .client
        .send(&ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request,
            space: world.space.0.clone(),
            panel: panel.to_owned(),
        }));
    request
}

fn manifest_answered(message: &DaemonMessage, request: RequestId) -> bool {
    match message {
        DaemonMessage::ExecutionManifest(reply) => reply.request == request,
        DaemonMessage::Error(error) => error.request == Some(request),
        _ => false,
    }
}

/// This control reply shares the manifest's output lane, but needs no file read.
fn send_manifest_barrier(world: &mut World) -> RequestId {
    let request = world.request();
    world.client.send(&ClientMessage::GetKind(GetKind {
        request,
        hash: "not a hash".to_owned(),
    }));
    request
}

fn manifest_barrier(world: &mut World, pending: &[RequestId]) {
    let request = send_manifest_barrier(world);
    world
        .next(&world.client, ANSWER_WAIT, |message| {
            assert!(
                !pending.iter().any(|id| manifest_answered(message, *id)),
                "unexpected manifest answer before the barrier: {message:?}"
            );
            matches!(message, DaemonMessage::Error(error) if error.request == Some(request))
                .then_some(())
        })
        .expect("the control reply passes the manifest wait");
}

fn store_reads(store: &StallingStore, path: &str) -> usize {
    store
        .log()
        .iter()
        .filter(|op| matches!(op, StoreOp::Read(read) if read == path))
        .count()
}

fn wait_for_store_read(store: &StallingStore, path: &str, before: usize) {
    assert!(
        daemon_support::wait_until(ANSWER_WAIT, || store_reads(store, path) > before),
        "the read of {path} didn't start"
    );
}

fn manifest_hash(summary: &combine_protocol::PanelSummary) -> Option<&str> {
    summary.plugin.as_ref()?.manifest_hash.as_deref()
}

const PLUGIN_LOCK: &str = "plugins.lock.json";
const MANIFEST_REREAD: &str =
    "a change to the space's settings or plugin lockfile is still being read";

fn inject_workspace_notifications(world: &World, store: &StallingStore) {
    // FSEvents rescan and first arm both report these as independent path notifications.
    for path in ["layout.json", "panels", SETTINGS, PLUGIN_LOCK] {
        let before = store.changes_taken(path);
        world.rig.store.notify_outside(&world.space, path);
        assert!(
            daemon_support::wait_until(ANSWER_WAIT, || store.changes_taken(path) > before),
            "the watcher notification for {path} wasn't taken"
        );
    }
}

fn open_timeout_detail(world: &mut World) -> combine_protocol::DetailModalView {
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"reread","release":"1.0.0",
            "detail_panels":[{"source":"list","targets":["detail"]}],"panels":{
                "list":{"title":"Issues","kind":"combine@1/issue-list","loader":"l.js"},
                "detail":{"title":"Detail","kind":"combine@1/issue-detail","loader":"l.js"}}}"#,
            ),
            ("l.js", plugin_support::LOADER),
        ],
    );
    world.write(
        "layout.json",
        r#"{"version":1,"root":{"type":"tile","id":"main","panels":["issues"],"active":"issues"}}"#,
    );
    world.panel("issues", "reread@1/list");
    let ready = world.watch_entry("issues", |panel| manifest_hash(panel).is_some());
    world.trust.approve(
        manifest_hash(&ready).unwrap(),
        &world.space.0,
        "issues",
        BTreeMap::new(),
    );
    assert!(world.engine.wait_for_runs(1));
    let value = selection_ref("7");
    let result = json!({"type":"combine/issue@1","records":[{
        "ref":value, "title":"Issue", "state":"Open", "native_state":"open",
        "url":"https://github.com/demo/project/issues/7", "assignees":[], "labels":[]
    }],"page":{"next_cursor":null,"truncated":false}});
    world.finish(0, &result.to_string());
    let offer = announced(world, "issues");
    let activation = world.request();
    world.client.send(&ClientMessage::SelectDetailRow(
        combine_protocol::SelectDetailRow::new(
            activation,
            world.space.0.clone(),
            "selected_issue".to_owned(),
            combine_protocol::SelectionJson::new(value.to_string()).unwrap(),
            "issues".to_owned(),
            offer.result_id,
            offer.result_id,
            0,
            None,
        ),
    ));
    world
        .next(&world.client, ANSWER_WAIT, |message| match message {
            DaemonMessage::DetailModalState(state) if state.activation == activation => {
                Some(state.views[0].clone())
            }
            DaemonMessage::DetailRowSelected(reply) if reply.request == activation => {
                assert!(
                    matches!(
                        reply.outcome,
                        combine_protocol::DetailRowSelectedOutcome::Applied {
                            detail_outcome: combine_protocol::DetailOutcome::Opened,
                            ..
                        }
                    ),
                    "{reply:?}"
                );
                None
            }
            _ => None,
        })
        .expect("the detail activation publishes a committed handle")
}

#[test]
fn manifest_reread_stalled_inputs_expire_without_io() {
    // Only the requests' own deadline can wake this server before the watchdog ends.
    let (mut world, store) = World::stalling_quiet();
    let view = open_timeout_detail(&mut world);
    let source_hash = world.manifest("issues").unwrap().manifest_hash;
    let view_hash = view.plugin.manifest_hash.unwrap();
    let approval_count = world.trust.recorded().len();

    let stalled = store.stall(&world.space, SETTINGS);
    let before = store_reads(&store, SETTINGS);
    world.rig.store.notify_outside(&world.space, SETTINGS);
    wait_for_store_read(&store, SETTINGS, before);
    let started = Instant::now();
    let mut requests = vec![
        (send_manifest(&mut world, "issues"), "issues"),
        (send_manifest(&mut world, &view.panel), view.panel.as_str()),
    ];
    let ids: Vec<_> = requests.iter().map(|(id, _)| *id).collect();
    manifest_barrier(&mut world, &ids);

    // Nothing else goes to the daemon until both timeouts have arrived. The blocked read
    // stays blocked, so the deadline, not an I/O completion, must make progress.
    let watchdog = started + Duration::from_secs(15);
    while !requests.is_empty() {
        let (at, message) = world
            .client
            .recv_timed(watchdog.saturating_duration_since(Instant::now()))
            .expect("the deadline must answer a stalled manifest request");
        if let Some(index) = requests
            .iter()
            .position(|(id, _)| manifest_answered(&message, *id))
        {
            let (_, panel) = requests.remove(index);
            // The daemon clock measures whole milliseconds.
            assert!(at.duration_since(started) >= Duration::from_millis(4_999));
            let DaemonMessage::Error(error) = message else {
                panic!("answered with a stale manifest")
            };
            assert_eq!(error.code, ErrorCode::InvalidRequest);
            assert_eq!(
                error.message,
                format!("the panel {panel} has no execution manifest yet: {MANIFEST_REREAD}")
            );
        } else {
            assert!(
                !ids.iter().any(|id| manifest_answered(&message, *id)),
                "duplicate: {message:?}"
            );
        }
    }
    assert_eq!(store_reads(&store, SETTINGS), before + 1);

    let barrier = world.request();
    world.client.send(&ClientMessage::ListTemplates(
        combine_protocol::ListTemplates {
            request: barrier,
            space: world.space.0.clone(),
        },
    ));
    stalled.release();
    world
        .next(&world.client, ANSWER_WAIT, |message| {
            assert!(
                !ids.iter().any(|id| manifest_answered(message, *id)),
                "late reply: {message:?}"
            );
            matches!(message, DaemonMessage::Templates(reply) if reply.request == barrier)
                .then_some(())
        })
        .expect("the layout lane has passed the stalled read");
    manifest_barrier(&mut world, &ids);
    assert_eq!(world.manifest("issues").unwrap().manifest_hash, source_hash);
    assert_eq!(
        world.manifest(&view.panel).unwrap().manifest_hash,
        view_hash
    );
    assert_eq!(world.trust.recorded().len(), approval_count);
}

#[test]
fn manifest_reread_watcher_sequences_one_request() {
    let (mut world, store) = World::stalling();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("a", "jira@1/proj");
    let ready = world.watch_entry("a", |panel| manifest_hash(panel).is_some());
    let hash = manifest_hash(&ready).unwrap();

    let assert_unchanged = |world: &mut World, request| {
        let answer = world.answer(request);
        let DaemonMessage::ExecutionManifest(reply) = answer else {
            panic!("the original request must answer unchanged: {answer:?}");
        };
        assert_eq!(reply.manifest_hash, hash);
        manifest_barrier(world, &[request]);
        assert_eq!(world.manifest("a").unwrap().manifest_hash, hash);
    };

    for path in [SETTINGS, PLUGIN_LOCK] {
        assert_eq!(world.manifest("a").unwrap().manifest_hash, hash);
        let stall = store.stall(&world.space, path);
        let before = store_reads(&store, path);
        world.rig.store.notify_outside(&world.space, path);
        wait_for_store_read(&store, path, before);
        let request = send_manifest(&mut world, "a");
        manifest_barrier(&mut world, &[request]);
        stall.release();
        assert_unchanged(&mut world, request);
    }

    for (lock_first, first_arm) in [(false, false), (true, false), (false, true)] {
        if first_arm {
            // The panel has already been evaluated before the newly watched files appear.
            world.rig.store.write_quiet(
                &world.space,
                PLUGIN_LOCK,
                br#"{"version":1,"plugins":{}}"#.to_vec(),
            );
        }
        let earlier_settings = lock_first.then(|| {
            let stall = store.stall(&world.space, SETTINGS);
            let before = store_reads(&store, SETTINGS);
            world.rig.store.notify_outside(&world.space, SETTINGS);
            wait_for_store_read(&store, SETTINGS, before);
            stall
        });
        let settings = store.stall(&world.space, SETTINGS);
        let lock = store.stall(&world.space, PLUGIN_LOCK);
        let settings_before = store_reads(&store, SETTINGS);
        let lock_before = store_reads(&store, PLUGIN_LOCK);
        world.rig.store.write_quiet(
            &world.space,
            SETTINGS,
            br#"{ "version": 1, "settings": { "jira.project": "PROJ", "unused.value": true } }"#
                .to_vec(),
        );
        inject_workspace_notifications(&world, &store);
        if first_arm {
            // The panel lane can publish membership while inputs are fenced, but this
            // revision has no settled manifest to bind.
            world.panel("late", "jira@1/proj");
            world.entry_until("late", |_| true);
            let request = send_manifest(&mut world, "late");
            let barrier = send_manifest_barrier(&mut world);
            world
                .next(&world.client, ANSWER_WAIT, |message| match message {
                    DaemonMessage::Error(error) if error.request == Some(barrier) => {
                        panic!("the request without a baseline was parked")
                    }
                    DaemonMessage::Error(error) if error.request == Some(request) => {
                        assert_eq!(error.code, ErrorCode::InvalidRequest);
                        assert!(error.message.ends_with(MANIFEST_REREAD), "{error:?}");
                        Some(())
                    }
                    message if manifest_answered(message, request) => {
                        panic!("stale reply: {message:?}")
                    }
                    _ => None,
                })
                .expect("the request without a baseline is refused immediately");
        }
        let request = send_manifest(&mut world, "a");
        manifest_barrier(&mut world, &[request]);
        if let Some(earlier) = earlier_settings {
            // The rescan supersedes the read already in flight. Its replacement queues
            // behind the lock read, so lock is the first accepted outcome in this case.
            earlier.release();
            wait_for_store_read(&store, PLUGIN_LOCK, lock_before);
            lock.release();
            wait_for_store_read(&store, SETTINGS, settings_before);
            manifest_barrier(&mut world, &[request]);
            settings.release();
        } else {
            wait_for_store_read(&store, SETTINGS, settings_before);
            settings.release();
            wait_for_store_read(&store, PLUGIN_LOCK, lock_before);
            manifest_barrier(&mut world, &[request]);
            lock.release();
        }
        assert_unchanged(&mut world, request);
    }

    for (path, contents) in [
        (SETTINGS, settings_text("OTHER")),
        (PLUGIN_LOCK, "[".to_owned()),
    ] {
        let stall = store.stall(&world.space, path);
        let before = store_reads(&store, path);
        world
            .rig
            .store
            .write_quiet(&world.space, path, contents.into_bytes());
        world.rig.store.notify_outside(&world.space, path);
        wait_for_store_read(&store, path, before);
        let request = send_manifest(&mut world, "a");
        manifest_barrier(&mut world, &[request]);
        stall.release();
        let answer = world.answer(request);
        let DaemonMessage::Error(error) = answer else {
            panic!("a changed publication must refuse the original request: {answer:?}");
        };
        assert_eq!(error.code, ErrorCode::InvalidRequest);
        assert_eq!(
            error.message,
            "the execution manifest of panel a changed before it could be read; request it again"
        );
        manifest_barrier(&mut world, &[request]);
        if path == SETTINGS {
            let changed = world.manifest("a").unwrap();
            assert_ne!(changed.manifest_hash, hash);
            assert_eq!(changed.params[0].value, json!("OTHER"));
        } else {
            let message = expect_error(world.manifest("a"), ErrorCode::InvalidRequest);
            assert!(
                message.contains(PLUGIN_LOCK) && !message.ends_with(MANIFEST_REREAD),
                "{message}"
            );
        }
    }
    assert!(world.trust.recorded().is_empty());
}

/// A held settings read can't expose or approve the previous manifest. Only the manifest
/// request can wait, and only an unchanged reread answers it.
#[test]
fn a_held_settings_read_shows_and_approves_no_manifest() {
    let (mut world, store) = World::stalling();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("a", "jira@1/proj");
    let ready = world.watch_entry("a", |panel| manifest_hash(panel).is_some());
    let shown = manifest_hash(&ready).unwrap().to_owned();

    let stall = store.stall(&world.space, SETTINGS);
    let before = store_reads(&store, SETTINGS);
    world.rig.store.notify_outside(&world.space, SETTINGS);
    wait_for_store_read(&store, SETTINGS, before);
    let request = send_manifest(&mut world, "a");
    manifest_barrier(&mut world, &[request]);
    assert_eq!(
        expect_error(world.approve_with("a", &shown), ErrorCode::ManifestChanged),
        "the execution manifest of panel a changed since it was shown; review it again"
    );
    assert!(world.trust.recorded().is_empty());

    stall.release();
    let DaemonMessage::ExecutionManifest(unchanged) = world.answer(request) else {
        panic!("the unchanged reread must answer the original request");
    };
    assert_eq!(unchanged.manifest_hash, shown);
    manifest_barrier(&mut world, &[request]);

    world.write(SETTINGS, &settings_text("OTHER"));
    let changed = world.entry_until("a", |panel| {
        manifest_hash(panel).is_some_and(|hash| hash != shown)
    });
    let fresh = world.manifest("a").unwrap();
    assert_eq!(manifest_hash(&changed), Some(fresh.manifest_hash.as_str()));
    expect_error(world.approve_with("a", &shown), ErrorCode::ManifestChanged);
    assert!(world.trust.recorded().is_empty());
    assert_eq!(world.engine.runs(), 0);
    assert_eq!(
        world.approve_with("a", &fresh.manifest_hash).unwrap(),
        fresh.manifest_hash
    );
    let recorded = world.trust.recorded();
    assert_eq!(
        recorded[0].settings,
        BTreeMap::from([("jira.project".to_owned(), json!("OTHER"))])
    );
}

#[test]
fn a_changed_manifest_is_manifest_changed() {
    let mut world = World::start();
    world.write(SETTINGS, &settings_text("PROJ"));
    world.panel("a", "jira@1/proj");
    world.watch();
    let shown = world.wait_manifest("a").manifest_hash;

    world.write(SETTINGS, &settings_text("OTHER"));
    let deadline = Instant::now() + ANSWER_WAIT;
    while world.wait_manifest("a").manifest_hash == shown {
        assert!(Instant::now() < deadline, "the manifest never changed");
        std::thread::sleep(Duration::from_millis(10));
    }
    let message = expect_error(world.approve_with("a", &shown), ErrorCode::ManifestChanged);
    assert_eq!(
        message,
        "the execution manifest of panel a changed since it was shown; review it again"
    );
    assert!(world.trust.recorded().is_empty());
    assert_eq!(world.engine.runs(), 0);
}

#[test]
fn a_failed_trust_write_is_internal_and_approves_nothing() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    let hash = world.wait_manifest("p").manifest_hash;

    world.trust.fail_records(true);
    let message = expect_error(world.approve_with("p", &hash), ErrorCode::Internal);
    assert!(
        message.starts_with("couldn't record the approval in trust.json: ")
            && message.ends_with("; nothing was approved"),
        "{message}"
    );
    assert!(world.trust.recorded().is_empty());
    assert!(!world.wait_manifest("p").approved);
    std::thread::sleep(QUIET);
    assert_eq!(world.engine.runs(), 0);

    world.trust.fail_records(false);
    assert_eq!(world.approve_with("p", &hash).unwrap(), hash);
    assert!(world.engine.wait_for_runs(1));
}

#[test]
fn an_approved_panel_is_answered_without_a_write() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.watch();
    let hash = world.approve_directly("p");
    assert!(world.engine.wait_for_runs(1));

    assert_eq!(world.approve_with("p", &hash).unwrap(), hash);
    assert!(world.trust.recorded().is_empty());
}

#[test]
fn approve_is_refused_for_what_cant_be_approved() {
    let mut world = World::start();
    world.panel("p", "jira@1/log");
    world.panel("ghost", "nope@1/log");
    let doc = world.rig.create(named("doc", markdown("# one"))).unwrap();
    world.rig.wait_state(&doc.id, PanelState::Validated);
    world.watch();
    let hash = world.wait_manifest("p").manifest_hash;

    for bad in ["", "abc", &hash.to_uppercase(), &format!("{hash}0")] {
        expect_error(world.approve_with("p", bad), ErrorCode::InvalidRequest);
    }
    assert_eq!(
        expect_error(world.approve_with("doc", &hash), ErrorCode::InvalidRequest),
        "the panel doc runs no code; there is nothing to approve"
    );
    assert_eq!(
        expect_error(world.manifest("doc"), ErrorCode::InvalidRequest),
        "the panel doc runs no code; it has no execution manifest"
    );
    assert_eq!(
        expect_error(world.result("doc", 1), ErrorCode::InvalidRequest),
        "the panel doc has no loader result; get_panel fetches it"
    );
    let message = expect_error(world.manifest("ghost"), ErrorCode::InvalidRequest);
    assert!(
        message.starts_with("the panel ghost has no execution manifest yet: "),
        "{message}"
    );
    expect_error(
        world.approve_with("ghost", &hash),
        ErrorCode::InvalidRequest,
    );
    expect_error(world.approve_with("nobody", &hash), ErrorCode::UnknownPanel);
    assert!(world.trust.recorded().is_empty());
}

/// A plugin whose one panel reads a number from the space's settings.
const RATIO_PLUGIN: &str = r#"{"version":1,"name":"jira","release":"1.2.0",
"panels":{"ratio":{"title":"Ratio","produces":"combine/log@1","loader":"l.js",
  "params":{"type":"object","additionalProperties":false,"required":["ratio"],"properties":{
    "ratio":{"type":"number","x-combine-setting":"jira.ratio"}}}}}}"#;

/// The settings.json of a space whose `jira.ratio` is the JSON number `token`, as written.
fn ratio_settings(token: &str) -> String {
    format!(r#"{{"version":1,"settings":{{"jira.ratio":{token}}}}}"#)
}

/// The value `jira.ratio` has when settings.json holds `token`, read as the daemon reads it.
fn ratio_read(token: &str) -> serde_json::Value {
    parse_space_settings(ratio_settings(token).as_bytes())
        .expect("the settings are valid")
        .values["jira.ratio"]
        .clone()
}

/// Whether `trust`, as it last read trust.json, approves `value` as the space's `jira.ratio`.
fn ratio_approved(trust: &FsHostTrust, space: &str, value: &serde_json::Value) -> bool {
    let snapshot = trust.current();
    let overlay = BTreeMap::new();
    TrustView {
        file: &snapshot.file,
        overlay: &overlay,
    }
    .value_approved(space, "jira.ratio", value)
}

/// A decimal setting approved on the wire survives trust.json: the filesystem trust writes the
/// value and reads it back as the same number, so the value the user approved is the one known
/// as approved, and its neighbouring double isn't.
#[test]
fn an_approved_decimal_setting_survives_trust_json() {
    const READ: &str = "1.36634053942529654080e0";
    const NEIGHBOUR: &str = "1.3663405394252963";
    let config = ShortTempDir::new();
    let files = [
        ("plugin.json", RATIO_PLUGIN),
        ("l.js", plugin_support::LOADER),
    ];
    let refs: Vec<(&str, &[u8])> = files.iter().map(|(p, t)| (*p, t.as_bytes())).collect();
    let hash = plugin_hash(&refs);
    for (path, text) in files {
        let target = config.path().join("plugins").join(&hash).join(path);
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(target, text).unwrap();
    }
    let installed = TrustFile::empty()
        .with_install(PluginInstall {
            scope: Scope::Host,
            name: "jira".to_owned(),
            release: Release::parse("1.2.0").unwrap(),
            hash,
            at_ms: 1,
        })
        .unwrap();
    std::fs::write(config.path().join("trust.json"), installed.encode()).unwrap();
    let quiet: Arc<dyn Fn(&str) + Send + Sync> = Arc::new(|_: &str| {});
    let trust = FsHostTrust::unwatched_checked(
        config.path(),
        quiet.clone(),
        combined::wiring::loader::build_view_check(),
    );

    let rig = panel_support::PanelRig::with_config(panel_support::PanelServerConfig {
        options: mcp_support::wire_options(),
        host_trust: Some(trust.clone()),
        loader_engine: Some(Arc::new(HeldLoaderEngine::new())),
        ..panel_support::PanelServerConfig::default()
    });
    rig.spawn_terminal();
    let mut mcp =
        mcp_support::McpWire::open(&rig, mcp_support::cwd_caller(&rig), mcp_era::Era::Legacy);
    mcp.wait_loaded();
    let space = rig.space.0.clone();
    rig.store
        .write_outside(&rig.space, SETTINGS, ratio_settings(READ).into_bytes());
    rig.store.write_outside(
        &rig.space,
        &plugin_support::panel_path("r"),
        plugin_support::panel_json("jira@1/ratio").into_bytes(),
    );
    let mut client = rig.client();
    panel_support::watch_panels(&mut client, &rig.space, 1);

    let answer = |client: &mut WireClient, message: ClientMessage, request: RequestId| {
        client.send(&message);
        let deadline = Instant::now() + ANSWER_WAIT;
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let found = client.recv_within(left).expect("an answer");
            let answers = match &found {
                DaemonMessage::ExecutionManifest(manifest) => manifest.request == request,
                DaemonMessage::PanelApproved(approved) => approved.request == request,
                DaemonMessage::Error(error) => error.request == Some(request),
                _ => false,
            };
            if answers {
                return found;
            }
        }
    };
    let deadline = Instant::now() + ANSWER_WAIT;
    let mut request = 100;
    let manifest = loop {
        request += 1;
        let ask = ClientMessage::GetExecutionManifest(GetExecutionManifest {
            request: RequestId(request),
            space: space.clone(),
            panel: "r".to_owned(),
        });
        match answer(&mut client, ask, RequestId(request)) {
            DaemonMessage::ExecutionManifest(manifest) => break manifest,
            other => assert!(Instant::now() < deadline, "no manifest: {other:?}"),
        }
        std::thread::sleep(Duration::from_millis(10));
    };
    assert!(
        manifest
            .manifest
            .contains(r#""jira.ratio":1.3663405394252965"#),
        "{}",
        manifest.manifest
    );
    assert_eq!(manifest.unapproved_settings, ["jira.ratio"]);
    let read = ratio_read(READ);
    let neighbour = ratio_read(NEIGHBOUR);
    assert_ne!(read, neighbour);
    assert!(!ratio_approved(&trust, &space, &read));

    request += 1;
    let approve = ClientMessage::ApprovePanel(ApprovePanel {
        request: RequestId(request),
        space: space.clone(),
        panel: "r".to_owned(),
        manifest_hash: manifest.manifest_hash.clone(),
    });
    match answer(&mut client, approve, RequestId(request)) {
        DaemonMessage::PanelApproved(approved) => {
            assert_eq!(approved.manifest_hash, manifest.manifest_hash)
        }
        other => panic!("expected panel_approved, got {other:?}"),
    }
    let written = std::fs::read_to_string(config.path().join("trust.json")).unwrap();
    assert!(written.contains("1.3663405394252965"), "{written}");

    assert!(ratio_approved(&trust, &space, &read));
    assert!(!ratio_approved(&trust, &space, &neighbour));
    let reopened = FsHostTrust::unwatched_checked(
        config.path(),
        quiet,
        combined::wiring::loader::build_view_check(),
    );
    assert!(ratio_approved(&reopened, &space, &read));
    assert!(!ratio_approved(&reopened, &space, &neighbour));
}

#[test]
fn a_page_that_cant_be_used_yet_sets_no_key() {
    use combine_protocol::{SelectionReason, SelectionRefusalCode, SelectionSetOutcome};

    let mut world = World::start();
    world.trust.install(
        Scope::Host,
        &[
            (
                "plugin.json",
                r#"{"version":1,"name":"maps","release":"1.0.0","kinds":["list","detail"],"panels":{
                "map":{"title":"Map","page":"pages/map","loader":"l.js","selects":["picked"]},
                "list":{"title":"List","kind":"maps@1/list","loader":"l.js"},
                "lens":{"title":"Lens","kind":"maps@1/detail","reads":["maps@1/list"],"loader":"l.js"}}}"#,
            ),
            ("l.js", plugin_support::LOADER),
            ("pages/map/index.html", "<h1>map</h1>"),
            (
                "kinds/list.json",
                r#"{"version":1,"title":"List","record":"combine/log@1","selection":{"sets":"picked",
                "value":"/text","schema":{"type":"string"}},"view":{}}"#,
            ),
            (
                "kinds/detail.json",
                r#"{"version":1,"title":"Detail","record":"combine/log@1","view":{}}"#,
            ),
        ],
    );
    world.panel("lens", "maps@1/lens");
    world.panel("map", "maps@1/map");
    world.watch_entry("lens", |p| p.state == PanelState::Untrusted);
    world.approve_directly("lens");
    world.panels_until(|panels| {
        let entry = |id: &str| panels.panels.iter().find(|panel| panel.id == id);
        let reads = entry("lens").and_then(|panel| panel.plugin.as_ref());
        let error = entry("map").and_then(|panel| panel.error.as_ref());
        reads.is_some_and(|plugin| plugin.selection_empty)
            && error.is_some_and(|error| error.code == "plugin_unavailable")
    });
    for (request, reason) in [
        (1_900, SelectionReason::Restore),
        (1_901, SelectionReason::Gesture),
    ] {
        let outcome = set_selection(
            &world.space,
            &mut world.client,
            request,
            "picked",
            json!("x"),
            reason,
            None,
        );
        assert!(
            matches!(
                outcome,
                SelectionSetOutcome::Refused {
                    code: SelectionRefusalCode::UnknownKey,
                    ..
                }
            ),
            "{outcome:?}"
        );
    }
    assert_eq!(world.engine.runs(), 0);
    // The kind's own list sets it.
    world.panel("list", "maps@1/list");
    world.entry_until("list", |p| p.state == PanelState::Untrusted);
    let outcome = set_selection(
        &world.space,
        &mut world.client,
        1_902,
        "picked",
        json!("x"),
        SelectionReason::Gesture,
        None,
    );
    assert!(
        matches!(outcome, SelectionSetOutcome::Applied { .. }),
        "{outcome:?}"
    );
    assert!(world.engine.wait_for_runs(1));
}

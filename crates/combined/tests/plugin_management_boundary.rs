#![cfg(feature = "test-support")]
//! Only the app's client requests reach plugin management: not an MCP connection, and not a
//! loader.

use std::sync::{Arc, Mutex};

use combine_protocol::{
    ClientMessage, DaemonMessage, HostId, McpCaller, McpOpen, PluginHelperReply,
    PluginHelperRequest, PluginHome, PluginManagement, PluginOp, PluginOutcome, PluginPreview,
    PluginRefusalCode, PluginTarget, RequestId,
};
use combined::adapters::loader::{LoaderLimits, QuickJsLoaderEngine};
use combined::model::SelectionContext;
use combined::ports::{
    LoaderEngine, LoaderOutput, LoaderRequest, PageContext, PluginHost, PluginHostError, WallClock,
};
use combined::testing::{PanelServer, PanelServerConfig, WireClient};
use serde_json::{json, Value};

#[derive(Default)]
struct Recording(Mutex<Vec<PluginHelperRequest>>);

impl PluginHost for Recording {
    fn call(&self, request: PluginHelperRequest) -> Result<PluginHelperReply, PluginHostError> {
        self.0.lock().unwrap().push(request);
        // Unlike the daemon's own refusal, so an admitted request can't pass for a refused one.
        Err(PluginHostError::Mismatch)
    }

    fn shutdown(&self) {}
}

#[test]
fn an_mcp_connection_cannot_manage_plugins() {
    let host = Arc::new(Recording::default());
    let server = PanelServer::start(PanelServerConfig {
        plugin_host: Some(host.clone()),
        ..PanelServerConfig::default()
    });
    server.spawn_terminal();
    server.wait_listed(std::path::Path::new(&server.space.0));
    let (mut channel, _) = WireClient::open(&server.socket);
    channel.send(&ClientMessage::McpOpen(McpOpen {
        request: RequestId(1),
        caller: McpCaller {
            terminal_id: None,
            terminal_socket: None,
            cwd: Some(server.space.0.clone()),
            agent_socket: None,
            agent_program: None,
        },
    }));
    assert!(matches!(channel.recv(), DaemonMessage::McpOpened(_)));

    let of = PluginPreview::Uninstall {
        target: PluginTarget {
            name: "github".into(),
            scope: PluginHome::Host {},
        },
    };
    for (request, op) in [
        (2, PluginOp::List {}),
        (3, PluginOp::Preview { of }),
        (4, PluginOp::Confirm { offer: 1 }),
        (5, PluginOp::ApprovePanels { panels: Vec::new() }),
    ] {
        channel.send(&ClientMessage::PluginManagement(PluginManagement {
            request: RequestId(request),
            host_id: HostId("host-a".into()),
            op,
        }));
        match channel.recv() {
            DaemonMessage::PluginManagementResult(result) => {
                assert_eq!(result.request, RequestId(request));
                assert_eq!(
                    result.result,
                    PluginOutcome::Refused {
                        code: PluginRefusalCode::Unavailable,
                        message: None,
                    }
                );
            }
            other => panic!("expected a plugin result, got {other:?}"),
        }
    }
    assert!(host.0.lock().unwrap().is_empty());
    assert!(server.audit.lines().is_empty());
}

struct FixedClock;

impl WallClock for FixedClock {
    fn now_unix_ms(&self) -> u64 {
        1_700_000_000_000
    }
}

async fn returned(request: LoaderRequest) -> Value {
    let engine = QuickJsLoaderEngine::start(LoaderLimits::default(), Arc::new(FixedClock));
    match engine
        .run(request)
        .await
        .expect("the engine answers")
        .output
    {
        LoaderOutput::Returned(json) => serde_json::from_str(&json).unwrap(),
        other => panic!("the loader did not return: {other:?}"),
    }
}

/// What a loader can import and what its `ctx` holds are its whole reach into the daemon, so
/// a new name in either is reviewed against plugin management here.
#[tokio::test]
async fn a_loaders_exports_and_ctx_keys_hold_no_plugin_route() {
    let source = r#"import * as helpers from "@combine/loader";
export default async function load(ctx) {
  const keys = (value) => Object.keys(value ?? {}).sort();
  return {
    exports: keys(helpers),
    ctx: keys(ctx),
    cli: keys(ctx.cli),
    mcp: keys(ctx.mcp),
    events: keys(ctx.events),
  };
}"#;
    let request = LoaderRequest {
        checkout: None,
        page: Some(PageContext { cursor: None }),
        source: source.to_owned(),
        params: "{}".to_owned(),
        selection: Some(SelectionContext::default()),
        allowed_cli: None,
        mcp_access: combined::ports::McpAccess::Denied,
        events: combined::ports::LoaderEvents::default(),
        stream_mode: combined::ports::StreamMode::Off,
        time_limit_secs: combined::model::TIME_LIMIT_DEFAULT_SECS,
        record_schema: None,
    };
    assert_eq!(
        returned(request).await,
        json!({
            "exports": ["issueKeys", "link", "ok", "ref"],
            "ctx": ["check", "cli", "event", "events", "mcp", "page", "params", "selection", "state"],
            "cli": ["run", "stream"],
            "mcp": ["call"],
            "events": ["emit", "on", "recent"],
        })
    );
}

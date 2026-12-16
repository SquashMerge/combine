//! App entry: builds and runs the Tauri application.

use std::sync::Arc;

use tauri::webview::PageLoadEvent;
use tauri::{generate_handler, AppHandle, Manager, RunEvent, WindowEvent};

use super::terminals::{self, TauriTerminalSink};
use super::{clipboard, hosts, layout, look, open_url, panels, spawn, state, terminal_actions};
use crate::hosts::service::{HostsService, ServiceDeps};
use crate::look::service::LookService;
use crate::state::service::ClientStates;

/// Calls `$then!` with every command the webview may invoke, as `module::function` paths, then
/// `$extra`. Tauri names a command after its function, so the IPC test reads the names from here.
macro_rules! with_commands {
    ($then:ident! $($extra:tt)*) => {
        $then!(
            hosts::hosts_snapshot,
            hosts::retry_host,
            layout::watch_layout,
            layout::unwatch_layout,
            layout::mutate_layout,
            spawn::list_templates,
            spawn::spawn_terminal,
            state::client_state,
            state::set_client_space_state,
            state::set_last_space,
            state::set_space_order,
            state::set_host_collapsed,
            look::app_settings,
            look::set_app_settings,
            look::herdr_look,
            terminals::terminal_register_page,
            terminals::terminal_open_stream,
            terminals::terminal_close_stream,
            terminals::terminal_attach,
            terminals::terminal_resume,
            terminals::terminal_detach,
            terminals::terminal_ack,
            terminals::terminal_resize,
            terminals::terminal_focus,
            terminals::terminal_set_display,
            terminals::terminal_request_ownership,
            terminals::terminal_input,
            terminals::terminal_automatic_reply,
            terminals::terminal_paste_image,
            clipboard::read_clipboard_image,
            open_url::open_url,
            panels::get_panel,
            panels::get_panel_result,
            panels::get_kind,
            panels::get_execution_manifest,
            panels::approve_panel,
            panels::close_panel,
            panels::pin_panel,
            panels::reopen_panel,
            panels::create_and_place,
            panels::save_setting,
            panels::set_selection,
            panels::request_page,
            panels::request_panel_refresh,
            panels::emit_panel_event,
            panels::report_render,
            terminal_actions::end_terminal,
            terminal_actions::remove_terminal,
            terminal_actions::send_prompt,
            terminal_actions::end_subscription
            $($extra)*
        )
    };
}

/// The webview that owned the panel streams is gone or reloading: finish what they held, and
/// release their channels.
fn close_streams(app: &AppHandle) {
    let closed = match app.try_state::<HostsService>() {
        Some(service) => service.attachments().close_all_streams(&service.outbound()),
        None => Vec::new(),
    };
    if let Some(sink) = app.try_state::<Arc<TauriTerminalSink>>() {
        sink.release(&closed);
    }
}

/// Runs the Combine window until it is closed.
pub fn run() {
    // Built apart from the builder, so the runtime is named here rather than inferred.
    type Handler = fn(tauri::ipc::Invoke) -> bool;
    let builder = tauri::Builder::default();
    #[cfg(feature = "csp-probe")]
    let builder = builder.plugin(super::csp_probe::plugin());
    #[cfg(not(feature = "csp-probe"))]
    let handler: Handler = with_commands!(generate_handler!);
    #[cfg(feature = "csp-probe")]
    let handler: Handler = with_commands!(generate_handler!, super::csp_probe::csp_probe_report);
    builder
        .setup(|app| {
            #[cfg(not(feature = "csp-probe"))]
            let data_dir = app
                .path()
                .app_data_dir()
                .map_err(|e| format!("Combine could not find its data directory: {e}"))?;
            #[cfg(feature = "csp-probe")]
            let data_dir = super::csp_probe::data_dir()?;
            let terminal_sink = Arc::new(TauriTerminalSink::default());
            let service = HostsService::start(
                &data_dir,
                ServiceDeps::system(
                    layout::layout_sink(app.handle().clone()),
                    spawn::spawn_sink(app.handle().clone()),
                    terminal_sink.clone(),
                ),
                hosts::sink(app.handle().clone()),
            );
            app.manage(service);
            app.manage(terminal_sink);
            #[cfg(not(feature = "csp-probe"))]
            let herdr_home = crate::look::herdr::home_from_process_env();
            #[cfg(feature = "csp-probe")]
            let herdr_home = None;
            app.manage(LookService::start(
                &data_dir,
                herdr_home,
                look::sink(app.handle().clone()),
            ));
            app.manage(ClientStates::new(data_dir));
            Ok(())
        })
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                close_streams(webview.app_handle());
            }
        })
        .on_window_event(|window, event| {
            if window.label() == "main" && matches!(event, WindowEvent::Destroyed) {
                close_streams(window.app_handle());
            }
        })
        .invoke_handler(handler)
        .build(tauri::generate_context!())
        .expect("Combine failed to start")
        .run(|app, event| {
            if let RunEvent::Exit = event {
                if let Some(service) = app.try_state::<HostsService>() {
                    service.stop();
                }
                if let Some(service) = app.try_state::<LookService>() {
                    service.stop();
                }
            }
        });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::sync::mpsc;
    use std::time::Duration;

    use combine_protocol::{
        ClientMessage, ErrorCode, GetKind, HostId, LayoutSnapshot, RequestId, RequestPage,
    };
    use combined::testing::ShortTempDir;
    use serde_json::{json, Value};
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::WebviewWindowBuilder;

    use super::*;
    use crate::hosts::model::HostsSnapshot;
    use crate::hosts::outbound::{Outgoing, RequestKind};
    use crate::hosts::service::SnapshotSink;
    use crate::hosts::session::LayoutSink;
    use crate::hosts::spawn::{SpawnReply, SpawnSink};

    macro_rules! command_paths {
        ($($($segment:ident)::+),+) => {
            [$(stringify!($($segment)::+)),+]
        };
    }

    // The paths `run` hands Tauri.
    #[cfg(not(feature = "csp-probe"))]
    const PATHS: &[&str] = &with_commands!(command_paths!);
    #[cfg(feature = "csp-probe")]
    const PATHS: &[&str] = &with_commands!(command_paths!, super::csp_probe::csp_probe_report);

    fn ipc_contract() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../web/test/fixtures/ipc-contract.json"
        );
        let text = std::fs::read_to_string(path).expect("fixture is readable");
        serde_json::from_str(&text).expect("fixture is JSON")
    }

    #[test]
    fn registered_commands_are_the_ipc_contract_commands() {
        let fixture = ipc_contract();
        let named: Vec<&str> = fixture["commands"]
            .as_object()
            .expect("commands")
            .values()
            .map(|name| name.as_str().expect("command name"))
            .collect();
        // Tauri names a command after the last segment of its path.
        let registered: Vec<&str> = PATHS
            .iter()
            .map(|path| path.rsplit("::").next().expect("a segment").trim())
            .collect();
        let named_set: BTreeSet<&str> = named.iter().copied().collect();
        let registered_set: BTreeSet<&str> = registered.iter().copied().collect();
        assert_eq!(
            named_set.len(),
            named.len(),
            "the fixture repeats a command"
        );
        assert_eq!(
            registered_set.len(),
            registered.len(),
            "a command is registered twice"
        );
        let unnamed: Vec<_> = registered_set.difference(&named_set).collect();
        assert!(unnamed.is_empty(), "not in the fixture: {unnamed:?}");
        // Only the probe's command, which the csp-probe build alone registers, may be missing.
        // It is looked up by its fixture key; the csp-probe build checks its name.
        let unregistered: Vec<&str> = named_set.difference(&registered_set).copied().collect();
        let probe = fixture["commands"]["cspProbeReport"]
            .as_str()
            .expect("the fixture names the probe's command");
        let expected: Vec<&str> = if cfg!(feature = "csp-probe") {
            Vec::new()
        } else {
            vec![probe]
        };
        assert_eq!(unregistered, expected, "not registered");
    }

    struct Ignore;

    impl LayoutSink for Ignore {
        fn layout(&self, _: &HostId, _: Option<RequestId>, _: LayoutSnapshot) {}
        fn layout_error(&self, _: &HostId, _: RequestId, _: ErrorCode, _: String) {}
        fn layout_disconnected(&self, _: &HostId) {}
    }

    impl SpawnSink for Ignore {
        fn spawn_reply(&self, _: &HostId, _: SpawnReply) {}
    }

    impl SnapshotSink for Ignore {
        fn publish(&self, _: &HostsSnapshot) {}
    }

    #[test]
    fn panel_invokes_queue_before_ack_and_refuse_a_retired_selection_registration() {
        let contract = ipc_contract();
        let args = &contract["getKindInvoke"]["args"];
        let host = HostId(args["hostId"].as_str().expect("host ID").to_string());
        let hash = args["hash"].as_str().expect("hash").to_string();
        let data = ShortTempDir::new();
        let deps = ServiceDeps::system(
            Arc::new(Ignore),
            Arc::new(Ignore),
            Arc::new(TauriTerminalSink::default()),
        );
        let service = HostsService::start(data.path(), deps, Arc::new(Ignore));
        let outbound = service.outbound();
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .expect("a mock app");
        app.manage(service);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("a mock window");
        let response = get_ipc_response(
            &window,
            InvokeRequest {
                cmd: contract["commands"]["getKind"]
                    .as_str()
                    .expect("command name")
                    .to_string(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: "tauri://localhost".parse().expect("a URL"),
                body: InvokeBody::Json(args.clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("get_kind is queued")
        .deserialize::<Value>()
        .expect("JSON ack");

        assert_eq!(response, contract["getKindInvoke"]["ack"]);
        assert_eq!(response, json!("1"));
        let request = RequestId(1);
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30))
                .expect("a queued message"),
            Outgoing::Message(ClientMessage::GetKind(GetKind { request, hash }))
        );
        assert_eq!(outbound.kind_of(&host, request), Some(RequestKind::Panel));
        let selection_args = &contract["setSelectionInvoke"]["args"];
        assert_eq!(
            selection_args["nativeSession"],
            registration.generation().to_string()
        );
        let queued = get_ipc_response(
            &window,
            InvokeRequest {
                cmd: "set_selection".to_string(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: "tauri://localhost".parse().unwrap(),
                body: InvokeBody::Json(selection_args.clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("selection queued")
        .deserialize::<Value>()
        .unwrap();
        assert_eq!(queued, contract["setSelectionInvoke"]["ack"]);
        let selection = rx.recv_timeout(Duration::from_secs(30)).unwrap();
        match selection {
            Outgoing::Message(ClientMessage::SetSelection(selection)) => {
                assert_eq!(selection.request, RequestId(2));
                assert_eq!(selection.space, "/work");
                assert_eq!(selection.key, "selected_issue");
                assert_eq!(selection.value.as_str(), r#"{"id":18446744073709551615}"#);
                assert_eq!(selection.reason, combine_protocol::SelectionReason::Gesture);
                assert_eq!(selection.expected, None);
            }
            other => panic!("expected selection, got {other:?}"),
        }
        assert_eq!(
            outbound.kind_of(&host, RequestId(2)),
            Some(RequestKind::Selection)
        );
        drop(registration);
        let refused = get_ipc_response(
            &window,
            InvokeRequest {
                cmd: "set_selection".to_string(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: "tauri://localhost".parse().unwrap(),
                body: InvokeBody::Json(selection_args.clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        );
        assert!(
            refused.is_err(),
            "a retired native registration cannot enqueue"
        );
        assert!(rx.try_recv().is_err());
        app.state::<HostsService>().stop();
    }

    #[test]
    fn request_page_invoke_queues_a_panel_request() {
        let contract = ipc_contract();
        let invoke = &contract["requestPageInvoke"];
        let args = &invoke["args"];
        let host = HostId(args["hostId"].as_str().expect("host ID").to_string());
        let data = ShortTempDir::new();
        let deps = ServiceDeps::system(
            Arc::new(Ignore),
            Arc::new(Ignore),
            Arc::new(TauriTerminalSink::default()),
        );
        let service = HostsService::start(data.path(), deps, Arc::new(Ignore));
        let outbound = service.outbound();
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .expect("a mock app");
        app.manage(service);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("a mock window");
        let response = get_ipc_response(
            &window,
            InvokeRequest {
                cmd: contract["commands"]["requestPage"]
                    .as_str()
                    .expect("command name")
                    .to_string(),
                callback: CallbackFn(0),
                error: CallbackFn(1),
                url: "tauri://localhost".parse().expect("a URL"),
                body: InvokeBody::Json(args.clone()),
                headers: Default::default(),
                invoke_key: INVOKE_KEY.to_string(),
            },
        )
        .expect("request_page is queued")
        .deserialize::<Value>()
        .expect("JSON ack");

        assert_eq!(response, invoke["ack"]);
        assert_eq!(response, json!("1"));
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(30))
                .expect("a queued message"),
            Outgoing::Message(ClientMessage::RequestPage(RequestPage {
                request: RequestId(1),
                space: "/work".to_string(),
                panel: "issues".to_string(),
                cursor: "c2".to_string(),
            }))
        );
        assert_eq!(
            outbound.kind_of(&host, RequestId(1)),
            Some(RequestKind::Panel)
        );
        app.state::<HostsService>().stop();
    }

    #[test]
    fn v5_refresh_invoke_validates_token_registration_and_returns_unit() {
        use combine_protocol::{PanelRefreshProvenance, RequestPanelRefresh, WireMessage};

        let contract = ipc_contract();
        let fixture = &contract["requestPanelRefreshInvoke"];
        let args = &fixture["args"];
        let host = HostId(args["hostId"].as_str().unwrap().to_owned());
        let data = ShortTempDir::new();
        let deps = ServiceDeps::system(
            Arc::new(Ignore),
            Arc::new(Ignore),
            Arc::new(TauriTerminalSink::default()),
        );
        let service = HostsService::start(data.path(), deps, Arc::new(Ignore));
        let outbound = service.outbound();
        let (tx, rx) = mpsc::channel();
        let registration = outbound.register(&host, tx);
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .unwrap();
        app.manage(service);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |args| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: contract["commands"]["requestPanelRefresh"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_owned(),
                },
            )
        };
        for (key, invalid) in [
            ("token", json!("a".repeat(31))),
            ("token", json!("A".repeat(32))),
            ("token", json!("g".repeat(32))),
            ("nativeSession", json!("01")),
            ("resultId", json!(9_007_199_254_740_993u64)),
            ("targetGeneration", json!("18446744073709551616")),
            ("provenance", json!("agent")),
        ] {
            let mut bad = args.clone();
            bad[key] = invalid;
            assert!(invoke(bad).is_err(), "{key}");
            assert!(rx.try_recv().is_err(), "{key} enqueued a frame");
        }
        let queued = invoke(args.clone())
            .unwrap()
            .deserialize::<Value>()
            .unwrap();
        assert_eq!(queued, Value::Null);
        assert_eq!(queued, fixture["ack"]);
        let Outgoing::Message(message) = rx.recv_timeout(Duration::from_secs(30)).unwrap() else {
            panic!("expected a refresh frame");
        };
        assert_eq!(
            message,
            ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(1),
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: 9_007_199_254_740_993,
                target_generation: Some(9_007_199_254_740_995),
                provenance: PanelRefreshProvenance::Automatic,
            })
        );
        assert_eq!(
            &message.encode().unwrap()[5..],
            br#"{"type":"request_panel_refresh","request":1,"space":"/work","panel":"issues","result_id":9007199254740993,"target_generation":9007199254740995,"provenance":"automatic"}"#
        );
        assert!(invoke(args.clone()).is_err(), "duplicate live token");
        assert!(rx.try_recv().is_err());

        let (new_tx, new_rx) = mpsc::channel();
        let current = outbound.register(&host, new_tx);
        assert!(invoke(args.clone()).is_err(), "retired registration");
        assert!(new_rx.try_recv().is_err());
        drop(registration);
        let mut shared = args.clone();
        shared["nativeSession"] = json!(current.generation().to_string());
        shared["provenance"] = json!("gesture");
        shared.as_object_mut().unwrap().remove("targetGeneration");
        assert!(invoke(shared).is_ok());
        assert!(matches!(
            new_rx.try_recv().unwrap(),
            Outgoing::Message(ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(2),
                target_generation: None,
                provenance: PanelRefreshProvenance::Gesture,
                ..
            }))
        ));
        app.state::<HostsService>().stop();
    }

    #[test]
    fn e4_emit_invoke_queues_the_exact_draw_and_raw_object() {
        use combine_protocol::WireMessage;

        let contract = ipc_contract();
        let fixture = &contract["emitPanelEventInvoke"];
        let args = &fixture["args"];
        let host = HostId(args["hostId"].as_str().unwrap().to_owned());
        let data = ShortTempDir::new();
        let deps = ServiceDeps::system(
            Arc::new(Ignore),
            Arc::new(Ignore),
            Arc::new(TauriTerminalSink::default()),
        );
        let service = HostsService::start(data.path(), deps, Arc::new(Ignore));
        let outbound = service.outbound();
        let (tx, rx) = mpsc::channel();
        let _registration = outbound.register(&host, tx);
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .unwrap();
        app.manage(service);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let invoke = |args| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: contract["commands"]["emitPanelEvent"]
                        .as_str()
                        .unwrap()
                        .to_owned(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_owned(),
                },
            )
        };
        for (key, value) in [
            ("token", json!("X".repeat(32))),
            ("nativeSession", json!("2")),
            ("targetGeneration", json!("18446744073709551616")),
            ("resultId", json!(9_007_199_254_740_993u64)),
            ("payloadJson", json!({"id":7})),
            ("payloadJson", json!("[7]")),
            (
                "payloadJson",
                json!(format!(r#"{{"id":"{}"}}"#, "x".repeat(16_384))),
            ),
        ] {
            let mut invalid = args.clone();
            invalid[key] = value;
            assert!(invoke(invalid).is_err(), "{key}");
            assert!(rx.try_recv().is_err(), "{key} enqueued a frame");
        }
        assert_eq!(
            invoke(args.clone())
                .unwrap()
                .deserialize::<Value>()
                .unwrap(),
            fixture["ack"]
        );
        let Outgoing::Message(message @ ClientMessage::EmitEvent(_)) = rx.try_recv().unwrap()
        else {
            panic!("expected the enqueued View emit");
        };
        assert_eq!(
            &message.encode().unwrap()[5..],
            br#"{"type":"emit_event","request":1,"space":"/work","panel":"issues","result_id":9007199254740993,"target_generation":9007199254740995,"topic":"plugin/choices/chosen","payload":{"id":9007199254740997, "label":"\u0041"}}"#
        );
        assert!(invoke(args.clone()).is_err(), "duplicate live token");
        assert!(rx.try_recv().is_err());
        app.state::<HostsService>().stop();
    }
}

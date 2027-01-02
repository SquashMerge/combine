//! App entry: builds and runs the Tauri application.

use std::sync::Arc;

use tauri::webview::PageLoadEvent;
use tauri::{generate_handler, AppHandle, Manager, RunEvent, WindowEvent, Wry};

use super::terminals::{self, TauriTerminalSink};
use super::{
    about, app_urls, clipboard, hosts, layout, look, open_url, pages, panels, plugin_management,
    quit, setup, space_management, spawn, state, terminal_actions, threads,
};
use crate::forward::service::ForwardQueue;
use crate::hosts::service::{HostsService, ServiceDeps};
use crate::look::service::LookService;
use crate::pages::apps::{AppsQueue, AppsService};
use crate::pages::drive::{Drives, PageHosts, COPIES_MAX};
use crate::pages::service::{PagesQueue, PagesService};
use crate::state::license_notice::LicenseNotice;
use crate::state::popups::PopupBoxes;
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
            space_management::manage_herdr_spaces,
            plugin_management::manage_plugins,
            state::client_state,
            state::set_client_space_state,
            state::set_last_space,
            state::set_space_order,
            state::set_host_collapsed,
            state::popup_boxes,
            state::set_popup_box,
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
            panels::open_file,
            panels::list_files,
            panels::get_file_base,
            panels::get_snippet,
            panels::list_worktrees,
            panels::count_worktree,
            panels::choose_worktree,
            panels::save_setting,
            panels::set_selection,
            panels::detail_modal_call,
            panels::request_page,
            panels::request_panel_refresh,
            panels::emit_panel_event,
            panels::report_render,
            threads::send_panel_request,
            threads::save_panel_draft,
            threads::act_on_panel_thread,
            pages::open_page,
            pages::place_page,
            pages::show_page,
            pages::reload_page,
            pages::page_selection,
            pages::page_watch,
            pages::page_acted,
            pages::page_theme,
            pages::drop_page,
            pages::clear_page_data,
            pages::focus_page,
            pages::focus_app,
            pages::unfocus_page,
            pages::app_used,
            pages::stop_page_drive,
            pages::agent_tests,
            pages::look_at_test,
            pages::watch_test,
            pages::decide_page,
            app_urls::save_app_urls,
            app_urls::approve_app_url,
            app_urls::open_app_url,
            app_urls::step_app_url,
            app_urls::forget_app_url,
            terminal_actions::end_terminal,
            terminal_actions::remove_terminal,
            terminal_actions::rename_terminal,
            terminal_actions::send_prompt,
            terminal_actions::end_subscription,
            terminal_actions::act_on_item,
            terminal_actions::answer_question,
            about::about,
            about::third_party_notices,
            about::close_license_notice,
            setup::setup_state,
            setup::plan_setup,
            setup::run_setup,
            quit::set_unsent_comments,
            quit::answer_quit,
            quit::quit_app
            $($extra)*
        )
    };
}

/// The webview that owned the panel streams is gone or reloading: finish what they held, and
/// release their channels.
fn close_streams(app: &AppHandle) {
    let closed = match app.try_state::<HostsService>() {
        Some(service) => {
            let outbound = service.outbound();
            outbound.retire_details();
            service.attachments().close_all_streams(&outbound)
        }
        None => Vec::new(),
    };
    if let Some(sink) = app.try_state::<Arc<TauriTerminalSink>>() {
        sink.release(&closed);
    }
}

/// Runs the Combine window until it is closed.
pub fn run() {
    build(tauri::Builder::default(), tauri::generate_context!())
        .expect("Combine failed to start")
        .run(on_event);
}

/// The whole app, not yet running. The test that starts it gives another builder and context, which
/// keep it out of sight and away from the user's data.
pub fn build(builder: tauri::Builder<Wry>, context: tauri::Context) -> tauri::Result<tauri::App> {
    // Built apart from the builder, so the runtime is named here rather than inferred.
    type Handler = fn(tauri::ipc::Invoke) -> bool;
    let builder = builder
        .manage(quit::QuitGuard::default())
        .plugin(quit::plugin());
    #[cfg(target_os = "macos")]
    let builder = builder
        .menu(quit::menu::build)
        .on_menu_event(quit::menu::on_event)
        .on_web_content_process_terminate(|webview| {
            quit::page_crashed(&webview.state::<quit::QuitGuard>(), || webview.reload());
        });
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
            #[cfg(not(feature = "csp-probe"))]
            let cache_dir = app
                .path()
                .app_cache_dir()
                .map_err(|e| format!("Combine could not find its cache directory: {e}"))?;
            #[cfg(feature = "csp-probe")]
            let cache_dir = data_dir.join("cache");
            let terminal_sink = Arc::new(TauriTerminalSink::default());
            let page_queue = PagesQueue::default();
            let drives = Drives::default();
            let forward_queue = ForwardQueue::default();
            let (connected, connections) = std::sync::mpsc::channel();
            let mut deps = ServiceDeps::system(
                layout::layout_sink(
                    app.handle().clone(),
                    PageHosts {
                        pages: page_queue.hosts(),
                        drives: drives.clone(),
                    },
                    forward_queue.hosts(),
                ),
                spawn::spawn_sink(app.handle().clone()),
                terminal_sink.clone(),
            );
            // Only a Mac can be updated by its app.
            deps.home =
                (std::env::var_os("HOME").filter(|_| cfg!(target_os = "macos"))).map(Into::into);
            let service = HostsService::start_with_management(
                &data_dir,
                deps,
                hosts::sink(app.handle().clone(), connected),
                Some(space_management::sink(app.handle().clone())),
                Some(plugin_management::sink(app.handle().clone())),
            );
            let folder = pages::PagesFolder::take(&data_dir);
            let shown = pages::start(
                app.handle(),
                page_queue,
                service.outbound(),
                &folder,
                &cache_dir,
            );
            let tabs = AppsQueue::default();
            let hidden: Vec<AppsQueue> = (0..COPIES_MAX).map(|_| AppsQueue::default()).collect();
            let asks = std::iter::once(&tabs).chain(&hidden).map(AppsQueue::ways);
            let ways = app_urls::Forwards::start(forward_queue, &service, asks.collect());
            pages::tell_of_tests(app.handle().clone(), &drives);
            pages::start_drives(
                &|reports, rules| pages::engine(app.handle(), reports, rules, &folder),
                &drives,
                shown.handle(),
                &service,
                hidden,
                &ways,
                &cache_dir,
            );
            app.manage(shown);
            app.manage(drives.clone());
            app.manage(app_urls::start(
                app.handle(),
                tabs,
                ways,
                drives,
                &folder,
                &cache_dir,
            ));
            app.manage(folder);
            app.manage(service);
            app.manage(setup::start(
                app.handle(),
                &data_dir,
                &cache_dir,
                connections,
            ));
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
            app.manage(PopupBoxes::new(data_dir.clone()));
            app.manage(LicenseNotice::new(data_dir.clone(), about::LICENSE));
            app.manage(ClientStates::new(data_dir));
            Ok(())
        })
        .on_page_load(|webview, payload| {
            if payload.event() == PageLoadEvent::Started {
                webview.state::<quit::QuitGuard>().page_gone();
                close_streams(webview.app_handle());
                if let Some(pages) = webview.app_handle().try_state::<PagesService>() {
                    pages.app_loaded();
                }
                if let Some(apps) = webview.app_handle().try_state::<AppsService>() {
                    apps.app_loaded();
                }
                if let Some(drives) = webview.app_handle().try_state::<Drives>() {
                    pages::app_loaded(&drives);
                }
            }
        })
        .on_window_event(|window, event| match event {
            _ if window.label() != "main" => {}
            WindowEvent::CloseRequested { api, .. } => {
                if quit::holds(window.app_handle(), quit::Leave::Quit) {
                    api.prevent_close();
                }
            }
            WindowEvent::Destroyed => close_streams(window.app_handle()),
            _ => {}
        })
        .invoke_handler(handler)
        .build(context)
}

/// What the running app does at its end.
pub fn on_event(app: &AppHandle, event: RunEvent) {
    if let RunEvent::Exit = event {
        if let Some(drives) = app.try_state::<Drives>() {
            drives.stop();
        }
        if let Some(pages) = app.try_state::<PagesService>() {
            pages.stop();
        }
        if let Some(apps) = app.try_state::<AppsService>() {
            apps.stop();
        }
        if let Some(service) = app.try_state::<HostsService>() {
            service.stop();
        }
        if let Some(service) = app.try_state::<LookService>() {
            service.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::net::Shutdown;
    use std::os::unix::net::UnixStream;
    use std::sync::{mpsc, Mutex};
    use std::time::Duration;

    use combine_protocol::{
        daemon_handshake, read_message, write_message, BackendInfo, ClientMessage, DaemonMessage,
        ErrorCode, ErrorMessage, GetKind, HostId, LayoutSnapshot, PluginManagementResult,
        PluginOutcome, RequestId, RequestPage, Terminals,
    };
    use combined::testing::ShortTempDir;
    use serde_json::{json, Value};
    use tauri::ipc::{CallbackFn, InvokeBody};
    use tauri::test::{get_ipc_response, mock_builder, mock_context, noop_assets, INVOKE_KEY};
    use tauri::webview::InvokeRequest;
    use tauri::{Listener, WebviewWindowBuilder};

    use super::*;
    use crate::hosts::link::{
        ticking_reader, ConnectError, Connector, ExitInfo, ExitReport, FailureText, Link,
    };
    use crate::hosts::model::HostsSnapshot;
    use crate::hosts::outbound::{Outgoing, RequestKind};
    use crate::hosts::service::{PluginManagementSink, SnapshotSink, SpaceManagementSink};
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
        let commands = fixture["commands"].as_object().expect("commands");
        if let Some(name) = commands.get("manageHerdrSpaces") {
            assert_eq!(name, "manage_herdr_spaces");
        }
        let named: Vec<&str> = commands
            .values()
            .map(|name| name.as_str().expect("command name"))
            .collect();
        // Tauri names a command after the last segment of its path.
        let registered: Vec<&str> = PATHS
            .iter()
            .map(|path| path.rsplit("::").next().expect("a segment").trim())
            .collect();
        let mut named_set: BTreeSet<&str> = named.iter().copied().collect();
        let registered_set: BTreeSet<&str> = registered.iter().copied().collect();
        assert_eq!(
            named_set.len(),
            named.len(),
            "the fixture repeats a command"
        );
        if !commands.contains_key("manageHerdrSpaces") {
            assert!(
                named_set.insert("manage_herdr_spaces"),
                "only manageHerdrSpaces may name manage_herdr_spaces"
            );
        }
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

    /// A service with one host, connected to a scripted peer that has reported its backend.
    fn connect_peer(
        host: &HostId,
        backend: &str,
        instance: Option<&str>,
        space: Option<Arc<dyn SpaceManagementSink>>,
        plugins: Option<Arc<dyn PluginManagementSink>>,
    ) -> (HostsService, UnixStream, ShortTempDir) {
        struct PeerLink(Mutex<Option<Link>>);
        impl Connector for PeerLink {
            fn connect(&self) -> Result<Link, ConnectError> {
                self.0.lock().unwrap().take().ok_or_else(|| {
                    ConnectError::Permanent(FailureText {
                        text: "no more peer links".into(),
                        detail: None,
                    })
                })
            }
        }

        struct NoExit;
        impl ExitReport for NoExit {
            fn finish(self: Box<Self>) -> Option<ExitInfo> {
                None
            }
        }

        struct Ready(mpsc::Sender<()>);
        impl SnapshotSink for Ready {
            fn publish(&self, snapshot: &HostsSnapshot) {
                if snapshot.hosts[0].spaces_live {
                    let _ = self.0.send(());
                }
            }
        }

        const WAIT: Duration = Duration::from_secs(5);
        let data = ShortTempDir::new();
        std::fs::write(
            data.path().join("hosts.json"),
            r#"{"version":1,"hosts":[{"name":"mac","socket":"/unused/combined.sock"}]}"#,
        )
        .unwrap();
        let (client, mut peer) = UnixStream::pair().unwrap();
        peer.set_read_timeout(Some(WAIT)).unwrap();
        peer.set_write_timeout(Some(WAIT)).unwrap();
        let reader = ticking_reader(client.try_clone().unwrap()).unwrap();
        let close = client.try_clone().unwrap();
        let end = client.try_clone().unwrap();
        let link = Link::new(
            reader,
            Box::new(client),
            Arc::new(move || {
                let _ = close.shutdown(Shutdown::Both);
            }),
            Box::new(NoExit),
        )
        .with_end_writes(Arc::new(move || {
            let _ = end.shutdown(Shutdown::Write);
        }));
        let connector = Arc::new(PeerLink(Mutex::new(Some(link))));
        let mut deps = ServiceDeps::system(
            Arc::new(Ignore),
            Arc::new(Ignore),
            Arc::new(TauriTerminalSink::default()),
        );
        deps.connector_for = Box::new(move |_| connector.clone());
        deps.home = Some(data.path().join("home"));
        let (ready, live) = mpsc::channel();
        let service = HostsService::start_with_management(
            data.path(),
            deps,
            Arc::new(Ready(ready)),
            space,
            plugins,
        );
        daemon_handshake(&mut peer.try_clone().unwrap(), &mut peer, host).unwrap();
        let watch = read_message::<ClientMessage, _>(&mut peer)
            .unwrap()
            .unwrap();
        let ClientMessage::WatchTerminals(watch) = watch else {
            panic!("expected a terminal watch");
        };
        write_message(
            &mut peer,
            &DaemonMessage::Terminals(Terminals {
                request: Some(watch.request),
                spaces: vec![],
                terminals: vec![],
                backend: BackendInfo {
                    id: backend.into(),
                    instance: instance.map(str::to_owned),
                    version: None,
                },
                daemon_version: None,
            }),
        )
        .unwrap();
        live.recv_timeout(WAIT).unwrap();
        (service, peer, data)
    }

    #[test]
    fn the_setup_knows_this_mac_by_its_host() {
        use crate::setup::model::Host;
        use crate::setup::service::ThisMac;

        let id = "0f8c2a6e-4b1d-4c5e-9a7b-3d2e1f0a9b8c";
        let other = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
        let (service, peer, data) = connect_peer(&HostId(id.into()), "fake", None, None, None);
        let app = mock_builder()
            .manage(service)
            .build(mock_context(noop_assets()))
            .unwrap();
        let mac = setup::HostsMac(app.handle().clone());
        assert!(
            !mac.is_connected(None),
            "its socket may lead to another machine"
        );
        assert!(mac.is_connected(Some(id)));
        let own = (data
            .path()
            .join("home/Library/Application Support/com.squashmerge.combined"))
        .join("host.json");
        std::fs::create_dir_all(own.parent().unwrap()).unwrap();
        let installed = |id: &str| {
            std::fs::write(&own, format!(r#"{{"version":1,"host_id":"{id}"}}"#)).unwrap()
        };
        installed(other);
        assert!(!mac.is_connected(None), "another Combine is installed here");
        installed(id);
        assert!(mac.is_connected(None));
        assert_eq!(mac.may_add(), Ok(()));
        let host = |id: &str| Host {
            socket: "/unused/combined.sock".into(),
            id: id.into(),
        };
        let there = mac.add(&host(id)).unwrap();
        assert_eq!((there.name.as_str(), there.already), ("mac", true));
        let conflict = mac.add(&host(other)).unwrap_err();
        assert!(
            conflict.contains("\"mac\"") && conflict.contains(id),
            "{conflict}"
        );

        drop(peer);
        assert!(combined::testing::wait_until(
            Duration::from_secs(10),
            || !mac.is_connected(None) && !mac.is_connected(Some(id))
        ));
        std::fs::write(data.path().join("hosts.json"), "no").unwrap();
        assert!(mac.may_add().unwrap_err().contains("changed on disk"));
        app.state::<HostsService>().stop();
    }

    /// An IPC value as the wire has it: the offer is a number there.
    fn wire(mut value: Value) -> Value {
        if let Some(offer) = value.get_mut("offer").filter(|offer| !offer.is_null()) {
            let number: u64 = offer.as_str().expect("a decimal offer").parse().unwrap();
            *offer = json!(number);
        }
        value
    }

    #[test]
    fn plugin_management_invoke_and_event_match_ipc_contract() {
        let contract = ipc_contract();
        assert_eq!(contract["commands"]["managePlugins"], "manage_plugins");
        assert_eq!(contract["pluginManagementEvent"], "plugin-management");
        let target = &contract["pluginManagementTarget"];
        let host = HostId(target["hostId"].as_str().unwrap().into());
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let (events, received) = mpsc::channel();
        app.listen("plugin-management", move |event| {
            events
                .send(serde_json::from_str::<Value>(event.payload()).unwrap())
                .unwrap();
        });
        let (service, mut peer, _data) = connect_peer(
            &host,
            "fake",
            None,
            None,
            Some(plugin_management::sink(app.handle().clone())),
        );
        app.manage(service);
        let invoke = |op: &Value| {
            let mut args = target.clone();
            args["op"] = op.clone();
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: "manage_plugins".into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.into(),
                },
            )
            .map(|response| response.deserialize::<Value>().unwrap())
        };
        let mut next = || {
            let message = read_message::<ClientMessage, _>(&mut peer)
                .unwrap()
                .unwrap();
            let ClientMessage::PluginManagement(sent) = message else {
                panic!("expected a plugin request, got {message:?}");
            };
            assert_eq!(sent.host_id, host);
            (sent, peer.try_clone().unwrap())
        };

        for bad in [
            json!({"type":"confirm","offer":u64::MAX}),
            json!({"type":"confirm","offer":"01"}),
            json!({"type":"list","offer":"1"}),
            json!({"type":"preview","of":{"type":"folder","folder":"/x","extra":1}}),
        ] {
            assert!(invoke(&bad).is_err(), "{bad}");
        }
        let folder = |path: String| json!({"type":"preview","of":{"type":"folder","folder":path}});
        for long in [
            format!("/{}", "a".repeat(4_096)),
            format!("/{}", "é".repeat(2_048)),
        ] {
            let refused = invoke(&folder(long)).expect_err("a folder over the limit");
            assert_eq!(refused["code"], "invalid_request");
            assert_eq!(refused["effect"], "not_sent");
        }
        // The first message the peer reads is this one, so nothing above was sent.
        let longest = folder(format!("/{}", "a".repeat(4_095)));
        invoke(&longest).expect("a folder at the limit");
        let (sent, _) = next();
        assert_eq!(serde_json::to_value(&sent.op).unwrap(), longest);

        let mut last = None;
        for case in contract["pluginManagementCases"].as_array().unwrap() {
            let ack = invoke(&case["op"]).unwrap();
            let (sent, mut writer) = next();
            assert_eq!(ack, json!(sent.request.0.to_string()));
            assert_eq!(
                serde_json::to_value(&sent.op).unwrap(),
                wire(case["op"].clone())
            );
            let result: PluginOutcome = serde_json::from_value(wire(case["result"].clone()))
                .unwrap_or_else(|error| panic!("{}: {error}", case["result"]));
            write_message(
                &mut writer,
                &DaemonMessage::PluginManagementResult(PluginManagementResult {
                    request: sent.request,
                    result,
                }),
            )
            .unwrap();
            assert_eq!(
                received.recv_timeout(Duration::from_secs(5)).unwrap(),
                json!({
                    "hostId":target["hostId"],"connectionNumber":"1","request":ack,
                    "result":case["result"],
                })
            );
            last = Some(case["op"].clone());
        }

        let ack = invoke(&last.expect("a case")).unwrap();
        let (sent, mut writer) = next();
        write_message(
            &mut writer,
            &DaemonMessage::Error(ErrorMessage {
                code: ErrorCode::Internal,
                message: "The daemon could not reply".into(),
                request: Some(sent.request),
                attachment: None,
            }),
        )
        .unwrap();
        let mut failure = contract["pluginManagementFailure"].clone();
        failure["request"] = ack;
        assert_eq!(
            received.recv_timeout(Duration::from_secs(5)).unwrap(),
            failure
        );
        app.state::<HostsService>().stop();
    }

    #[test]
    fn space_management_invoke_and_event_match_ipc_contract() {
        use combine_protocol::{
            CloseRemainingTerminal, CloseTerminalOutcome, ManagedSpace, SpaceManagement,
            SpaceManagementOp, SpaceManagementOutcome, SpaceManagementResult, TermId,
        };

        const HOST_A: &str = "6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c";
        const WAIT: Duration = Duration::from_secs(5);
        let args = json!({
            "hostId": HOST_A, "expected": {"connectionNumber":"1","instance":"core-a"},
            "op": {"type":"close","space":"sp1","offer":"18446744073709551615"},
        });
        let ack = json!("2");
        let receipt = json!({
            "hostId":HOST_A,"connectionNumber":"1","request":"2",
            "result": {
                "type":"close_incomplete","space":{"id":"sp1","name":"Build","folder":"/work"},
                "ended_count":1,
                "remaining":[{"id":"hc:t2","created_ms":"9007199254740993","name":"Shell","outcome":"unknown"}],
                "message":"One session may remain",
            },
        });
        let failure = json!({
            "hostId":HOST_A,"connectionNumber":"1","request":"2",
            "failure":{"code":"internal","effect":"unknown","message":"The daemon could not reply"},
        });
        let fixture = ipc_contract();
        let samples = [
            ("spaceManagementEvent", json!("herdr-space-management")),
            ("spaceManagementInvoke", json!({"args":args,"ack":ack})),
            ("spaceManagementReceipt", receipt.clone()),
            ("spaceManagementFailure", failure.clone()),
        ];
        if fixture["commands"].get("manageHerdrSpaces").is_some()
            || samples.iter().any(|(key, _)| fixture.get(key).is_some())
        {
            assert_eq!(
                fixture["commands"]["manageHerdrSpaces"],
                "manage_herdr_spaces"
            );
            for (key, sample) in samples {
                assert_eq!(fixture.get(key), Some(&sample), "{key}");
            }
        }

        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .unwrap();
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .unwrap();
        let (events, received) = mpsc::channel();
        app.listen("herdr-space-management", move |event| {
            events
                .send(serde_json::from_str::<Value>(event.payload()).unwrap())
                .unwrap();
        });
        let invoke = |args| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: "manage_herdr_spaces".into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.into(),
                },
            )
            .map(|response| response.deserialize::<Value>().unwrap())
        };
        let host = HostId(HOST_A.into());
        let (service, mut peer, _data) = connect_peer(
            &host,
            "herdr-core",
            Some("core-a"),
            Some(space_management::sink(app.handle().clone())),
            None,
        );
        app.manage(service);
        let next = |peer: &mut UnixStream| read_message::<ClientMessage, _>(peer).unwrap().unwrap();
        let mut writer = peer.try_clone().unwrap();
        let mut send = |message| write_message(&mut writer, &message).unwrap();

        let mut stale = args.clone();
        stale["expected"]["connectionNumber"] = json!("2");
        assert_eq!(
            invoke(stale).unwrap_err(),
            json!({
                "code":"host_changed","effect":"not_sent",
                "message":"the selected host's connection or backend instance changed",
            })
        );
        for invalid in [json!(u64::MAX), json!("01"), json!("18446744073709551616")] {
            let mut bad = args.clone();
            bad["op"]["offer"] = invalid;
            assert!(
                invoke(bad).is_err(),
                "the IPC must require a canonical decimal u64"
            );
        }
        assert_eq!(invoke(args.clone()).unwrap(), ack);
        assert_eq!(
            next(&mut peer),
            ClientMessage::SpaceManagement(SpaceManagement {
                request: RequestId(2),
                host_id: host.clone(),
                instance: "core-a".into(),
                op: SpaceManagementOp::Close {
                    space: "sp1".into(),
                    offer: u64::MAX
                },
            })
        );
        send(DaemonMessage::SpaceManagementResult(
            SpaceManagementResult {
                request: RequestId(2),
                result: SpaceManagementOutcome::CloseIncomplete {
                    space: ManagedSpace {
                        id: "sp1".into(),
                        name: "Build".into(),
                        folder: "/work".into(),
                    },
                    ended_count: 1,
                    remaining: vec![CloseRemainingTerminal {
                        id: TermId("hc:t2".into()),
                        created_ms: 9_007_199_254_740_993,
                        name: "Shell".into(),
                        outcome: CloseTerminalOutcome::Unknown,
                    }],
                    message: "One session may remain".into(),
                },
            },
        ));
        assert_eq!(received.recv_timeout(WAIT).unwrap(), receipt);

        let request = RequestId(3);
        assert_eq!(invoke(args).unwrap(), "3");
        assert!(
            matches!(next(&mut peer), ClientMessage::SpaceManagement(msg) if msg.request == request)
        );
        send(DaemonMessage::Error(ErrorMessage {
            code: ErrorCode::Internal,
            message: "The daemon could not reply".into(),
            request: Some(request),
            attachment: None,
        }));
        let mut expected_failure = failure;
        expected_failure["request"] = json!("3");
        assert_eq!(received.recv_timeout(WAIT).unwrap(), expected_failure);

        assert_eq!(invoke(json!({
            "hostId":HOST_A,"expected":{"connectionNumber":"1","instance":"core-a"},
            "op":{"type":"check_end_recovery","terminal":"hc:t2","created_ms":"9007199254740993"},
        })).unwrap(), "4");
        let request = RequestId(4);
        assert_eq!(
            next(&mut peer),
            ClientMessage::SpaceManagement(SpaceManagement {
                request,
                host_id: host,
                instance: "core-a".into(),
                op: SpaceManagementOp::CheckEndRecovery {
                    terminal: TermId("hc:t2".into()),
                    created_ms: 9_007_199_254_740_993,
                },
            })
        );
        send(DaemonMessage::SpaceManagementResult(
            SpaceManagementResult {
                request,
                result: SpaceManagementOutcome::EndRecovery {
                    terminal: TermId("hc:t2".into()),
                    created_ms: 9_007_199_254_740_993,
                    current: true,
                },
            },
        ));
        assert_eq!(
            received.recv_timeout(WAIT).unwrap(),
            json!({
                "hostId":HOST_A,"connectionNumber":"1","request":"4",
                "result":{"type":"end_recovery","terminal":"hc:t2","created_ms":"9007199254740993","current":true},
            })
        );
        app.state::<HostsService>().stop();
    }

    #[test]
    fn detail_invokes_use_the_registered_commands_and_exact_acknowledgements() {
        use crate::hosts::panels::{SelectionOutcome, SessionPanels};
        use combine_protocol::{
            DetailModalState, DetailModalView, DetailOutcome, PanelKind, PanelState, PluginHome,
            PluginPanel, PluginTarget, SelectionSetOutcome, WireMessage,
        };

        let contract = ipc_contract();
        let host = HostId("host-1".into());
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
        let invoke = |cmd: &str, args| {
            get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: cmd.into(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().unwrap(),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.into(),
                },
            )
            .map(|response| response.deserialize::<Value>().unwrap())
        };
        let queued = || {
            let Outgoing::Message(message) = rx.recv_timeout(Duration::from_secs(1)).unwrap()
            else {
                panic!("expected a single message");
            };
            message
        };
        let token = "0123456789abcdef0123456789abcdef";
        let handle = "@detail/7/0";
        let hash = "ef".repeat(32);
        let manifest = "cd".repeat(32);
        let result = "9007199254740993";
        let generation = "18446744073709551614";
        let mut selection = contract["setSelectionInvoke"]["args"].clone();
        // The row itself says where it was chosen.
        selection.as_object_mut().unwrap().remove("chosenIn");
        selection["detail"] = json!({
            "token": token, "sourcePanel":"issues", "firstResultId":"18446744073709551615",
            "rowResultId":result, "rowIndex":999, "targetGeneration":generation, "layoutTab":"main",
            "shownPanels":["issues"]
        });
        assert!(
            invoke("set_selection", selection.clone()).is_err(),
            "no answered watch"
        );
        assert_eq!(
            invoke("watch_layout", json!({"hostId":host.0,"space":"/work"})).unwrap(),
            "1"
        );
        let ClientMessage::WatchLayout(watch) = queued() else {
            panic!("watch")
        };
        registration.watch_answer(watch.request, &watch.space);
        for (field, bad) in [
            ("firstResultId", json!(1)),
            ("rowResultId", json!("01")),
            ("firstResultId", json!("18446744073709551616")),
            ("targetGeneration", Value::Null),
            ("rowIndex", json!(1000)),
            ("token", json!("0123456789ABCDEF0123456789ABCDEF")),
        ] {
            let mut invalid = selection.clone();
            invalid["detail"][field] = bad;
            assert!(invoke("set_selection", invalid).is_err(), "{field}");
        }
        assert!(rx.try_recv().is_err());
        let ack = invoke("set_selection", selection.clone()).unwrap();
        assert_eq!(ack, "2");
        let ClientMessage::SelectDetailRow(row) = queued() else {
            panic!("row gesture")
        };
        assert_eq!(row.request, RequestId(2));
        assert_eq!(row.source_panel, "issues");
        assert_eq!(row.first_result_id, u64::MAX);
        assert_eq!(row.row_result_id, 9_007_199_254_740_993);
        assert_eq!(row.row_index, 999);
        assert_eq!(row.target_generation, Some(u64::MAX - 1));
        assert_eq!(row.layout_tab.as_deref(), Some("main"));
        assert_eq!(
            row.shown_panels.as_deref(),
            Some(&["issues".to_owned()][..])
        );
        assert_eq!(row.value.as_str(), r#"{"id":18446744073709551615}"#);

        let call_args = |call| {
            json!({
                "hostId":host.0,"nativeSession":"1","space":"/work","token":token,"call":call
            })
        };
        let call = |body| invoke("detail_modal_call", call_args(body));
        let sink = layout::TauriLayoutSink {
            app: app.handle().clone(),
            pages: None,
            ways: None,
        };
        let state = registration
            .detail_state(DetailModalState {
                space: watch.space,
                activation: row.request,
                views: vec![DetailModalView {
                    panel: handle.into(),
                    title: "Issue detail".into(),
                    state: PanelState::Validated,
                    error: None,
                    plugin: PluginPanel {
                        reference: "gh@2/issue-detail".into(),
                        manifest_hash: Some(manifest.clone()),
                        kind: Some(PanelKind {
                            id: "gh/issue-detail".into(),
                            hash: hash.clone(),
                        }),
                        refresh: None,
                        announcement: None,
                        selection_empty: false,
                        failed_generation: None,
                        source_approval: Some(Box::new(PluginTarget {
                            name: "gh".into(),
                            scope: PluginHome::Host {},
                        })),
                        worktree: None,
                        topics: None,
                    },
                }],
            })
            .unwrap();
        sink.session_panels(&host, 1, SessionPanels::Detail(state));
        assert!(call(json!({"type":"get_kind","callId":1,"hash":hash})).is_err());
        let (pending, admission) = registration
            .take_selection_reply(
                row.request,
                Some(("/work", "selected_issue", true)),
                Some(DetailOutcome::Opened),
            )
            .unwrap();
        sink.session_panels(
            &host,
            1,
            SessionPanels::DetailSelection {
                pending,
                admission,
                outcome: SelectionOutcome::Semantic(SelectionSetOutcome::Applied {
                    value: row.value,
                }),
            },
        );

        assert!(call(json!({"type":"adopt","callId":1})).is_err());
        let mut stale = call_args(json!({"type":"adopt"}));
        stale["nativeSession"] = json!("2");
        assert!(invoke("detail_modal_call", stale).is_err());
        let adopt = json!({"type":"adopt"});
        assert_eq!(call(adopt.clone()).unwrap(), Value::Null);
        assert!(
            invoke(
                "get_panel_result",
                json!({
                    "hostId":host.0, "space":"/work", "panel":handle, "resultId":result,
                })
            )
            .is_err(),
            "the ordinary port cannot read a private panel by handle"
        );
        let mut invokes = serde_json::Map::new();
        invokes.insert("adopt".into(), json!({"args":call_args(adopt),"ack":null}));
        assert!(call(json!({"type":"get_kind","callId":0,"hash":hash})).is_err());
        assert!(call(json!({"type":"get_kind","callId":1,"hash":"not offered"})).is_err());
        assert!(call(
            json!({"type":"get_panel_result","callId":1,"panel":"issues","resultId":result})
        )
        .is_err());
        assert!(
            call(json!({"type":"get_panel_result","callId":1,"panel":handle,"resultId":1}))
                .is_err()
        );
        assert!(call(
            json!({"type":"request_panel_refresh","callId":1,"panel":handle,
            "resultId":result,"targetGeneration":"+1","provenance":"gesture"})
        )
        .is_err());
        let calls = [
            (
                "get_panel_result",
                json!({"panel":handle,"resultId":result}),
                json!({"panel":handle,"result_id":9_007_199_254_740_993_u64}),
            ),
            ("get_kind", json!({"hash":hash}), json!({"hash":hash})),
            (
                "get_execution_manifest",
                json!({"panel":handle}),
                json!({"panel":handle}),
            ),
            (
                "approve_panel",
                json!({"panel":handle,"manifestHash":manifest}),
                json!({"panel":handle,"manifest_hash":manifest}),
            ),
            (
                "request_panel_refresh",
                json!({"panel":handle,"resultId":result,"targetGeneration":generation,"provenance":"gesture"}),
                json!({"panel":handle,"result_id":9_007_199_254_740_993_u64,"target_generation":u64::MAX-1,"provenance":"gesture"}),
            ),
            (
                "request_page",
                json!({"panel":handle,"cursor":"next"}),
                json!({"panel":handle,"cursor":"next"}),
            ),
        ];
        for (index, (op, mut body, mut frame)) in calls.into_iter().enumerate() {
            body["type"] = json!(op);
            body["callId"] = json!(index + 1);
            let ack = call(body.clone()).unwrap();
            let request = (1u64 << 63) + 3 + index as u64;
            assert_eq!(ack, request.to_string());
            frame["type"] = json!(op);
            frame["request"] = json!(request);
            if op != "get_kind" {
                frame["space"] = json!("/work");
            }
            let bytes = queued().encode().unwrap();
            assert_eq!(serde_json::from_slice::<Value>(&bytes[5..]).unwrap(), frame);
            assert!(call(body.clone()).is_err(), "callId is single use");
            invokes.insert(op.into(), json!({"args":call_args(body),"ack":ack}));
        }
        // A Retry of a private View with no result (#425) names no result: only a gesture,
        // with no target generation, and no present null.
        for invalid in [
            json!({"type":"request_panel_refresh","callId":20,"panel":handle,
                "targetGeneration":generation,"provenance":"automatic"}),
            // A retry names the failed run's generation.
            json!({"type":"request_panel_refresh","callId":21,"panel":handle,"provenance":"gesture"}),
            json!({"type":"request_panel_refresh","callId":22,"panel":handle,
                "resultId":null,"targetGeneration":generation,"provenance":"gesture"}),
            // A private handle names one target for its life: its retry names no revision.
            json!({"type":"request_panel_refresh","callId":22,"panel":handle,
                "revision":"1","targetGeneration":generation,"provenance":"gesture"}),
        ] {
            assert!(call(invalid.clone()).is_err(), "{invalid}");
        }
        assert!(rx.try_recv().is_err(), "a refused retry never enqueues");
        let retry = (1u64 << 63) + 3 + 6;
        let ack = call(
            json!({"type":"request_panel_refresh","callId":23,"panel":handle,
            "targetGeneration":generation,"provenance":"gesture"}),
        )
        .unwrap();
        assert_eq!(ack, retry.to_string());
        let bytes = queued().encode().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&bytes[5..]).unwrap(),
            json!({"type":"request_panel_refresh","request":retry,"space":"/work","panel":handle,
                "target_generation":u64::MAX-1,"provenance":"gesture"})
        );
        let retire = json!({"type":"retire"});
        assert_eq!(call(retire.clone()).unwrap(), Value::Null);
        assert!(
            matches!(queued(), ClientMessage::RetireDetailModal(m) if m.space == "/work" && m.activation == row.request)
        );
        assert_eq!(call(retire.clone()).unwrap(), Value::Null);
        assert!(rx.try_recv().is_err());
        invokes.insert(
            "retire".into(),
            json!({"args":call_args(retire),"ack":null}),
        );

        let related = json!({
            "hostId":host.0,"nativeSession":"1","space":"/work","mutation":"related","reason":"gesture",
            "detail":{
                "token":token,"sourcePanel":handle,"firstResultId":result,"targetGeneration":generation,
                "layoutTab":"lt-1","shownPanels":["issues","detail"],"related":{"list":"record","index":31,"sourceActivation":"2"}
            }
        });
        for (field, invalid) in [
            ("key", json!("selected_issue")),
            ("key", Value::Null),
            ("valueJson", json!("{}")),
            ("expectedJson", json!("{}")),
            ("destination", json!({})),
            ("reason", json!("restore")),
        ] {
            let mut args = related.clone();
            args[field] = invalid;
            assert!(invoke("set_selection", args).is_err(), "{field}");
        }
        for (field, invalid) in [
            ("list", json!("other")),
            ("index", json!(32)),
            ("index", json!(-1)),
            ("sourceActivation", json!(2)),
            ("sourceActivation", Value::Null),
            ("sourceActivation", json!("02")),
            ("ref", json!({})),
        ] {
            let mut args = related.clone();
            args["detail"]["related"][field] = invalid;
            assert!(invoke("set_selection", args).is_err(), "{field}");
        }
        let mut mixed = related.clone();
        mixed["detail"]["rowResultId"] = json!(result);
        mixed["detail"]["rowIndex"] = json!(0);
        assert!(invoke("set_selection", mixed).is_err());
        let mut tuple = related.clone();
        tuple["detail"]["related"] = json!(["record", 31, "2"]);
        assert!(invoke("set_selection", tuple).is_err());
        assert!(
            rx.try_recv().is_err(),
            "refused related shapes never enqueue"
        );
        // Request 9 went to the private Retry above.
        let ack = invoke("set_selection", related).unwrap();
        assert_eq!(ack, "10");
        let frame = queued().encode().unwrap();
        assert_eq!(
            serde_json::from_slice::<Value>(&frame[5..]).unwrap(),
            json!({
                "type":"select_detail_row","request":10,"space":"/work","source_panel":handle,
                "first_result_id":9_007_199_254_740_993_u64,"target_generation":u64::MAX-1,
                "layout_tab":"lt-1","shown_panels":["issues","detail"],"related":{"list":"record","index":31,"source_activation":2}
            })
        );
        app.state::<HostsService>().stop();

        assert_eq!(contract["commands"]["detailModalCall"], "detail_modal_call");
        assert_eq!(
            contract["detailSelectionInvoke"],
            json!({"args":selection,"ack":"2"})
        );
        assert_eq!(contract["detailModalCallInvokes"], Value::Object(invokes));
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
                let chosen = combine_protocol::ChosenIn {
                    panel: "issues".to_string(),
                    result_id: u64::MAX,
                    row: 999,
                };
                assert_eq!(selection.chosen_in, Some(chosen));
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
    fn panel_thread_invokes_queue_what_the_webview_named() {
        use combine_protocol::{
            PanelThreadAction, SavePanelDraft, SendPanelRequest, TermId, ThreadAction,
        };

        let contract = ipc_contract();
        // A host ID the handshake accepts, in place of the fixtures' short one.
        let host = HostId("6a1d3c9e-2f4b-4e8a-b7c5-1d0e9f8a7b6c".to_string());
        let (service, mut peer, _data) =
            connect_peer(&host, "herdr-core", Some("instance-1"), None, None);
        let app = mock_builder()
            .invoke_handler(with_commands!(generate_handler!))
            .build(mock_context(noop_assets()))
            .expect("a mock app");
        app.manage(service);
        let window = WebviewWindowBuilder::new(&app, "main", Default::default())
            .build()
            .expect("a mock window");
        let mut queued = |command: &str, fixture: &str| {
            let mut args = contract[fixture]["args"].clone();
            args["hostId"] = json!(host.0);
            let ack = get_ipc_response(
                &window,
                InvokeRequest {
                    cmd: contract["commands"][command]
                        .as_str()
                        .expect("command name")
                        .to_string(),
                    callback: CallbackFn(0),
                    error: CallbackFn(1),
                    url: "tauri://localhost".parse().expect("a URL"),
                    body: InvokeBody::Json(args),
                    headers: Default::default(),
                    invoke_key: INVOKE_KEY.to_string(),
                },
            )
            .expect("the command is queued")
            .deserialize::<Value>()
            .expect("JSON ack");
            let message = read_message::<ClientMessage, _>(&mut peer)
                .expect("a readable message")
                .expect("a queued message");
            let request = match &message {
                ClientMessage::SendPanelRequest(sent) => sent.request,
                ClientMessage::PanelThreadAction(sent) => sent.request,
                ClientMessage::SavePanelDraft(sent) => sent.request,
                other => panic!("expected a thread message, got {other:?}"),
            };
            assert_eq!(ack, json!(request.0.to_string()), "{fixture}");
            (request, message)
        };
        let (space, panel) = ("/work".to_string(), "issues".to_string());

        let (request, message) = queued("sendPanelRequest", "sendPanelRequestInvoke");
        assert_eq!(
            message,
            ClientMessage::SendPanelRequest(SendPanelRequest {
                request,
                space: space.clone(),
                panel: panel.clone(),
                text: "Rerun\nthe tests".to_string(),
                terminal: Some(TermId("hc:t8".to_string())),
                reply_to: None,
                key: Some("0123456789abcdef0123456789abcdef".to_string()),
                worktree: Some("/tmp/fix-login".to_string()),
            })
        );
        let (request, message) = queued("sendPanelRequest", "answerPanelRequestInvoke");
        assert_eq!(
            message,
            ClientMessage::SendPanelRequest(SendPanelRequest {
                request,
                space: space.clone(),
                panel: panel.clone(),
                text: "All of them".to_string(),
                terminal: None,
                reply_to: Some(9_007_199_254_740_993),
                key: None,
                worktree: None,
            })
        );
        let (request, message) = queued("actOnPanelThread", "sendPanelThreadInvoke");
        assert_eq!(
            message,
            ClientMessage::PanelThreadAction(PanelThreadAction {
                request,
                space: space.clone(),
                panel: panel.clone(),
                action: ThreadAction::Send {
                    requests: vec![9_007_199_254_740_993],
                    terminal: TermId("hc:t8".to_string()),
                },
            })
        );
        let anchor = |fixture: &str| {
            serde_json::from_value(contract[fixture]["args"]["anchor"].clone()).expect("an anchor")
        };
        let (request, message) = queued("savePanelDraft", "savePanelDraftInvoke");
        assert_eq!(
            message,
            ClientMessage::SavePanelDraft(SavePanelDraft {
                request,
                space: space.clone(),
                panel: panel.clone(),
                id: None,
                anchor: anchor("savePanelDraftInvoke"),
                text: "Return early\nonly when max is set.".to_string(),
                key: Some("0123456789abcdef0123456789abcdef".to_string()),
            })
        );
        let (request, message) = queued("savePanelDraft", "editPanelDraftInvoke");
        assert_eq!(
            message,
            ClientMessage::SavePanelDraft(SavePanelDraft {
                request,
                space: space.clone(),
                panel: panel.clone(),
                id: Some(9_007_199_254_740_995),
                anchor: None,
                text: "Return early.".to_string(),
                key: None,
            })
        );
        let (request, message) = queued("actOnPanelThread", "closePanelRequestInvoke");
        assert_eq!(
            message,
            ClientMessage::PanelThreadAction(PanelThreadAction {
                request,
                space,
                panel,
                action: ThreadAction::Close {
                    id: 9_007_199_254_740_993
                },
            })
        );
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
                result_id: Some(9_007_199_254_740_993),
                revision: None,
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

        // A Retry of a panel with no result (#425): no `resultId`, a gesture, no generation.
        let retry = &contract["requestPanelRefreshRetryInvoke"];
        let mut retry_args = retry["args"].clone();
        retry_args["nativeSession"] = json!(current.generation().to_string());
        // As for `targetGeneration`, a null `resultId` argument is an absent one; the checks
        // still refuse an automatic Retry or one that names no failed run.
        for (key, invalid) in [
            ("provenance", json!("automatic")),
            ("targetGeneration", Value::Null),
            // Only a retry names a revision.
            ("resultId", json!("9007199254740993")),
            ("revision", json!("01")),
        ] {
            let mut bad = retry_args.clone();
            bad[key] = invalid;
            assert!(invoke(bad).is_err(), "retry {key}");
            assert!(new_rx.try_recv().is_err(), "retry {key} enqueued a frame");
        }
        let queued = invoke(retry_args).unwrap().deserialize::<Value>().unwrap();
        assert_eq!(queued, retry["ack"]);
        let Outgoing::Message(message) = new_rx.try_recv().unwrap() else {
            panic!("expected a retry frame");
        };
        assert_eq!(
            message,
            ClientMessage::RequestPanelRefresh(RequestPanelRefresh {
                request: RequestId(3),
                space: "/work".to_owned(),
                panel: "issues".to_owned(),
                result_id: None,
                revision: Some(9_007_199_254_740_997),
                target_generation: Some(9_007_199_254_740_995),
                provenance: PanelRefreshProvenance::Gesture,
            })
        );
        assert_eq!(
            &message.encode().unwrap()[5..],
            br#"{"type":"request_panel_refresh","request":3,"space":"/work","panel":"issues","revision":9007199254740997,"target_generation":9007199254740995,"provenance":"gesture"}"#
        );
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

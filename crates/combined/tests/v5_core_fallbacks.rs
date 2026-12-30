//! Core's fallbacks for messages the server handles: `list_templates` and `spawn_terminal`, and
//! the version 5 messages `mcp_open` and `mcp`, `get_panel`, `close_panel`, `pin_panel` and
//! `report_render`, version 8's `reopen_panel`, and version 10's `end_terminal` and
//! `remove_terminal`, version 11's `get_panel_result`, `get_execution_manifest` and
//! `approve_panel`, and `space_management` and `plugin_management`. A real connection never reaches
//! them.

use combine_protocol as wire;
use combined::core::{Core, CoreConfig};
use combined::model::Millis;
use combined::ports::Capabilities;

const PANEL: &str = "panel requests are answered by the server, not by core";
const TERMINAL_ACTION: &str =
    "end, remove and rename requests are answered by the server, not by core";

fn core() -> Core {
    let capabilities = Capabilities {
        ordered_attach: true,
        byte_credit: false,
        initial_credit: 0,
        display_queries: true,
        automatic_replies: true,
        resync_signal: true,
        agent_state: false,
        prompt_delivery: false,
        submit_guard: false,
        file_put: false,
    };
    Core::new(CoreConfig::default(), capabilities).unwrap()
}

fn error(message: &str, request: u64) -> wire::DaemonMessage {
    wire::DaemonMessage::Error(wire::ErrorMessage {
        code: wire::ErrorCode::InvalidRequest,
        message: message.to_string(),
        request: Some(wire::RequestId(request)),
        attachment: None,
    })
}

fn panel_request(request: u64) -> (wire::GetPanel, wire::ClosePanel, wire::PinPanel) {
    let space = "/work/repo".to_string();
    let panel = "classes".to_string();
    (
        wire::GetPanel {
            request: wire::RequestId(request),
            space: space.clone(),
            panel: panel.clone(),
            from: None,
        },
        wire::ClosePanel {
            request: wire::RequestId(request + 1),
            space: space.clone(),
            panel: panel.clone(),
            revision: 7,
        },
        wire::PinPanel {
            request: wire::RequestId(request + 2),
            space,
            panel,
        },
    )
}

#[test]
fn v5_requests_get_invalid_request_and_v5_frames_get_nothing() {
    let (get, close, pin) = panel_request(12);
    let requests = [
        (wire::ClientMessage::GetPanel(get), error(PANEL, 12)),
        (wire::ClientMessage::ClosePanel(close), error(PANEL, 13)),
        (wire::ClientMessage::PinPanel(pin), error(PANEL, 14)),
    ];
    for (message, reply) in requests {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert_eq!(core.pull(connection, usize::MAX, Millis(0)), vec![reply]);
        assert!(core.take_effects().is_empty());
    }

    let silent = [wire::ClientMessage::ReportRender(wire::ReportRender {
        space: "/work/repo".to_string(),
        panel: "classes".to_string(),
        revision: 7,
        status: wire::RenderStatus::Rendered,
        error: None,
    })];
    for message in silent {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert!(core.pull(connection, usize::MAX, Millis(0)).is_empty());
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn reopen_panel_reaching_core_gets_invalid_request_and_does_nothing() {
    let reopen = wire::ClientMessage::ReopenPanel(wire::ReopenPanel {
        request: wire::RequestId(15),
        space: "/work/repo".to_string(),
        panel: "classes".to_string(),
        tile: Some("main".to_string()),
    });
    let mut core = core();
    let connection = core.connect();
    core.client_message(connection, reopen, Millis(0));
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![error(PANEL, 15)]
    );
    assert!(core.take_effects().is_empty());
}

#[test]
fn spawn_requests_reaching_core_get_invalid_request_and_start_nothing() {
    const SPAWN: &str = "unexpected spawn message";
    let requests = [
        (
            wire::ClientMessage::ListTemplates(wire::ListTemplates {
                request: wire::RequestId(21),
                space: "/work/repo".to_string(),
            }),
            error(SPAWN, 21),
        ),
        (
            wire::ClientMessage::SpawnTerminal(wire::SpawnTerminal {
                request: wire::RequestId(22),
                space: "/work/repo".to_string(),
                source: wire::SpawnSource::Shell,
            }),
            error(SPAWN, 22),
        ),
        (
            wire::ClientMessage::SpawnTerminal(wire::SpawnTerminal {
                request: wire::RequestId(23),
                space: "/work/repo".to_string(),
                source: wire::SpawnSource::Template {
                    panel: "claude".to_string(),
                    hash: "0".repeat(64),
                },
            }),
            error(SPAWN, 23),
        ),
    ];
    for (message, reply) in requests {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert_eq!(core.pull(connection, usize::MAX, Millis(0)), vec![reply]);
        assert!(core.take_effects().is_empty(), "core never spawns");
    }
}

#[test]
fn space_management_reaching_core_is_correlated_and_effect_free() {
    let mut core = core();
    let connection = core.connect();
    for (i, op) in [
        wire::SpaceManagementOp::Inventory {},
        wire::SpaceManagementOp::Create {
            folder: "/work/repo".into(),
            name: "Project".into(),
        },
        wire::SpaceManagementOp::StartShell {
            space: "sp1".into(),
            offer: 1,
        },
        wire::SpaceManagementOp::Close {
            space: "sp1".into(),
            offer: 2,
        },
    ]
    .into_iter()
    .enumerate()
    {
        let request = wire::RequestId(i as u64 + 1);
        core.client_message(
            connection,
            wire::ClientMessage::SpaceManagement(wire::SpaceManagement {
                request,
                host_id: wire::HostId("host".into()),
                instance: "core".into(),
                op,
            }),
            Millis(0),
        );
        let replies = core.pull(connection, usize::MAX, Millis(0));
        assert!(
            matches!(
                replies.as_slice(),
                [wire::DaemonMessage::SpaceManagementResult(wire::SpaceManagementResult {
                    request: received,
                    result: wire::SpaceManagementOutcome::Refused {
                        code: wire::SpaceManagementRefusalCode::Unavailable,
                        ..
                    },
                })] if *received == request
            ),
            "{replies:?}"
        );
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn plugin_management_reaching_core_is_correlated_and_effect_free() {
    let mut core = core();
    let connection = core.connect();
    for (i, op) in [
        wire::PluginOp::List {},
        wire::PluginOp::Preview {
            of: wire::PluginPreview::Folder {
                folder: "/work/plugin".into(),
            },
        },
        wire::PluginOp::Confirm { offer: 1 },
    ]
    .into_iter()
    .enumerate()
    {
        let request = wire::RequestId(i as u64 + 1);
        core.client_message(
            connection,
            wire::ClientMessage::PluginManagement(wire::PluginManagement {
                request,
                host_id: wire::HostId("host".into()),
                op,
            }),
            Millis(0),
        );
        assert_eq!(
            core.pull(connection, usize::MAX, Millis(0)),
            vec![wire::DaemonMessage::PluginManagementResult(
                wire::PluginManagementResult {
                    request,
                    result: wire::PluginOutcome::Refused {
                        code: wire::PluginRefusalCode::Unavailable,
                        message: None,
                    },
                }
            )]
        );
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn core_leaves_the_mcp_channel_to_the_server() {
    let messages = [
        wire::ClientMessage::McpOpen(wire::McpOpen {
            request: wire::RequestId(1),
            caller: wire::McpCaller {
                terminal_id: Some("t8".to_string()),
                terminal_socket: None,
                cwd: None,
                agent_socket: None,
                agent_program: None,
            },
        }),
        wire::ClientMessage::Mcp(wire::Mcp {
            message: wire::JsonRpcMessage::new(r#"{"jsonrpc":"2.0","id":1}"#.to_string()).unwrap(),
        }),
    ];
    for message in messages {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert!(core.pull(connection, usize::MAX, Millis(0)).is_empty());
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn end_remove_and_rename_get_invalid_request_from_core() {
    let end = wire::ClientMessage::EndTerminal(wire::EndTerminal {
        request: wire::RequestId(17),
        space: "/work/repo".to_string(),
        terminal: wire::TermId("fake:t1".to_string()),
    });
    let remove = wire::ClientMessage::RemoveTerminal(wire::RemoveTerminal {
        request: wire::RequestId(18),
        space: "/work/repo".to_string(),
        terminal: wire::TermId("fake:t1".to_string()),
    });
    let rename = wire::ClientMessage::RenameTerminal(wire::RenameTerminal {
        request: wire::RequestId(52),
        space: "/work/repo".to_string(),
        terminal: wire::TermId("fake:t1".to_string()),
        name: "Build".to_string(),
    });
    let mut core = core();
    let connection = core.connect();
    core.client_message(connection, end, Millis(0));
    core.client_message(connection, remove, Millis(0));
    core.client_message(connection, rename, Millis(0));
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![
            error(TERMINAL_ACTION, 17),
            error(TERMINAL_ACTION, 18),
            error(TERMINAL_ACTION, 52)
        ]
    );
    assert!(core.take_effects().is_empty());
}

#[test]
fn v13_send_prompt_gets_invalid_request_from_core() {
    let prompt = wire::ClientMessage::SendPrompt(wire::SendPrompt {
        request: wire::RequestId(41),
        terminal: wire::TermId("fake:t1".to_string()),
        text: "hello".to_string(),
    });
    let mut core = core();
    let connection = core.connect();
    core.client_message(connection, prompt, Millis(0));
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![error(
            "send_prompt is answered by the server, not by core",
            41
        )]
    );
    assert!(core.take_effects().is_empty());
}

#[test]
fn v15_end_subscription_gets_invalid_request_from_core() {
    let end = wire::ClientMessage::EndSubscription(wire::EndSubscription {
        request: wire::RequestId(51),
        space: "/work/repo".to_string(),
        terminal: Some(wire::TermId("fake:t1".to_string())),
        session: None,
    });
    let mut core = core();
    let connection = core.connect();
    core.client_message(connection, end, Millis(0));
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![error(
            "end_subscription is answered by the server, not by core",
            51
        )]
    );
    assert!(core.take_effects().is_empty());
}

#[test]
fn v11_result_manifest_and_approval_requests_get_invalid_request_from_core() {
    let requests = [
        (
            wire::ClientMessage::GetPanelResult(wire::GetPanelResult {
                request: wire::RequestId(31),
                space: "/work/repo".to_string(),
                panel: "issues".to_string(),
                result_id: 7,
            }),
            error(PANEL, 31),
        ),
        (
            wire::ClientMessage::GetExecutionManifest(wire::GetExecutionManifest {
                request: wire::RequestId(32),
                space: "/work/repo".to_string(),
                panel: "issues".to_string(),
            }),
            error(PANEL, 32),
        ),
        (
            wire::ClientMessage::ApprovePanel(wire::ApprovePanel {
                request: wire::RequestId(33),
                space: "/work/repo".to_string(),
                panel: "issues".to_string(),
                manifest_hash: "0".repeat(64),
            }),
            error(PANEL, 33),
        ),
    ];
    for (message, reply) in requests {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert_eq!(core.pull(connection, usize::MAX, Millis(0)), vec![reply]);
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn create_open_list_and_save_requests_get_invalid_request_from_core() {
    let requests = [
        (
            wire::ClientMessage::CreateAndPlace(wire::CreateAndPlace {
                request: wire::RequestId(41),
                space: "/work/repo".to_string(),
                plugin: "issues@1/list".to_string(),
                params: wire::CreateParams::default(),
                title: None,
                tile: None,
            }),
            error(PANEL, 41),
        ),
        (
            wire::ClientMessage::SaveSetting(wire::SaveSetting {
                request: wire::RequestId(42),
                space: "/work/repo".to_string(),
                key: "issues.repo".to_string(),
                value: wire::ScalarValue::String("combine".to_string()),
                expected: None,
            }),
            error(PANEL, 42),
        ),
        (
            wire::ClientMessage::OpenFile(wire::OpenFile {
                request: wire::RequestId(43),
                space: "/work/repo".to_string(),
                path: "docs/plan.md".to_string(),
                tile: None,
            }),
            error(PANEL, 43),
        ),
        (
            wire::ClientMessage::GetFileBase(wire::GetFileBase {
                request: wire::RequestId(45),
                space: "/work/repo".to_string(),
                panel: "plan".to_string(),
                known: None,
                from: None,
            }),
            error(PANEL, 45),
        ),
        (
            wire::ClientMessage::ListFiles(wire::ListFiles {
                request: wire::RequestId(44),
                space: "/work/repo".to_string(),
            }),
            error(PANEL, 44),
        ),
    ];
    for (message, reply) in requests {
        let mut core = core();
        let connection = core.connect();
        core.client_message(connection, message, Millis(0));
        assert_eq!(core.pull(connection, usize::MAX, Millis(0)), vec![reply]);
        assert!(core.take_effects().is_empty());
    }
}

#[test]
fn request_page_is_not_available_in_core() {
    let mut core = core();
    let connection = core.connect();
    core.client_message(
        connection,
        wire::ClientMessage::RequestPage(wire::RequestPage {
            request: wire::RequestId(12),
            space: "/work/repo".to_string(),
            panel: "issues".to_string(),
            cursor: "c2".to_string(),
        }),
        Millis(0),
    );
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![error("paging is not available", 12)]
    );
    assert!(core.take_effects().is_empty());
}

#[test]
fn view_refresh_without_panel_wiring_gets_a_correlated_refusal() {
    let mut core = core();
    let connection = core.connect();
    core.client_message(
        connection,
        wire::ClientMessage::RequestPanelRefresh(wire::RequestPanelRefresh {
            request: wire::RequestId(42),
            space: "/work/repo".to_owned(),
            panel: "issues".to_owned(),
            result_id: Some(7),
            revision: None,
            target_generation: None,
            provenance: wire::PanelRefreshProvenance::Gesture,
        }),
        Millis(0),
    );
    assert_eq!(
        core.pull(connection, usize::MAX, Millis(0)),
        vec![error("panel refresh is not available", 42)]
    );
    assert!(core.take_effects().is_empty());
}
